//! 栈回溯：解释 .eh_frame 里的 CFA 指令，所以即使停在 libc 内部也能找到调用者。
use super::elf::{Elf, Rd};

/// x86-64 的 DWARF 寄存器：0–15 是通用寄存器，16 是返回地址
pub type Regs = [Option<u64>; 17];
pub const RBP: usize = 6;
pub const RSP: usize = 7;
pub const RIP: usize = 16;

pub trait Memory {
    fn read(&self, a: u64, n: usize) -> Option<Vec<u8>>;
    fn word(&self, a: u64) -> Option<u64> { self.read(a, 8).map(|b| u64::from_le_bytes(b.try_into().unwrap())) }
}

struct Fde { lo: u64, hi: u64, cie: usize, ins: (usize, usize) }
struct Cie { code: u64, data: i64, ra: u64, ins: (usize, usize), signal: bool }
#[derive(Default)]
pub struct Cfi { fdes: Vec<Fde>, cies: Vec<Cie>, data: Vec<u8> }

#[derive(Clone, Copy, Debug)]
enum Rule { Same, Undef, At(i64), Val(i64), Reg(u64), ExprAt(usize, usize), ExprVal(usize, usize) }
#[derive(Clone)]
struct Row { cfa: Cfa, rules: Vec<Rule> }
#[derive(Clone, Copy)]
enum Cfa { Reg(u64, i64), Expr(usize, usize) }

impl Cfi {
    pub fn load(e: &Elf) -> Cfi {
        let data = e.sec(".eh_frame").to_vec();
        let base = e.sec_addr(".eh_frame");
        let mut c = Cfi::default();
        let mut cie_at = std::collections::HashMap::new();
        // 指针编码：低 4 位是格式，0x10 表示相对于自身位置
        let ptr = |r: &mut Rd, enc: u8| -> u64 {
            let here = base + r.p as u64;
            let v = match enc & 0x0f { 0x00 | 0x04 | 0x0c => r.u64(), 0x01 => r.uleb(), 0x02 => r.u16() as u64, 0x03 => r.u32() as u64, 0x09 => r.sleb() as u64, 0x0a => r.sint(2) as u64, _ => r.sint(4) as u64 };
            if enc & 0x70 == 0x10 { here.wrapping_add(v) } else { v }
        };
        let mut encs = vec![];
        let mut p = 0;
        while p + 8 <= data.len() {
            let mut r = Rd::new(&data, p);
            let mut len = r.u32() as usize;
            if len == 0 { break; }
            if len == 0xffff_ffff { len = r.u64() as usize; }
            let at = r.p;
            let end = at + len;
            let id = r.u32() as usize;
            if id == 0 {
                r.u8();
                let aug = r.cstr().to_string();
                let (code, dat, ra) = (r.uleb(), r.sleb(), r.uleb());
                let (mut enc, mut signal) = (0u8, false);
                if aug.starts_with('z') {
                    let n = r.uleb() as usize;
                    let stop = r.p + n;
                    for a in aug.bytes().skip(1) { match a { b'R' => enc = r.u8(), b'P' => { let e = r.u8(); ptr(&mut r, e); } b'L' => { r.u8(); } b'S' => signal = true, _ => {} } }
                    r.p = stop;
                }
                cie_at.insert(p, c.cies.len());
                c.cies.push(Cie { code, data: dat, ra, ins: (r.p, end), signal });
                encs.push((enc, aug.starts_with('z')));
            } else if let Some(k) = at.checked_sub(id).and_then(|a| cie_at.get(&a)) {
                let (enc, z) = encs[*k];
                let lo = ptr(&mut r, enc);
                let n = ptr(&mut r, enc & 0x0f);
                if z { let k = r.uleb() as usize; r.p += k; }
                c.fdes.push(Fde { lo, hi: lo + n, cie: *k, ins: (r.p, end) });
            }
            p = end;
        }
        c.fdes.sort_by_key(|f| f.lo);
        c.data = data;
        c
    }
    /// 由一帧的寄存器得到调用者的寄存器；返回（CFA, 调用者, 当前是否是信号帧）。pc 相对于模块
    pub fn step(&self, pc: u64, regs: &Regs, mem: &dyn Memory) -> Option<(u64, Regs, bool)> {
        let i = self.fdes.partition_point(|f| f.lo <= pc);
        let f = self.fdes.get(i.checked_sub(1)?).filter(|f| pc < f.hi)?;
        let cie = &self.cies[f.cie];
        let mut row = Row { cfa: Cfa::Reg(RSP as u64, 8), rules: vec![Rule::Same; 17] };
        let mut stack = vec![];
        let init = row.clone();
        self.exec(cie, cie.ins, u64::MAX, &mut 0, &mut row, &init, &mut stack);
        let init = row.clone();
        let mut at = f.lo;
        self.exec(cie, f.ins, pc, &mut at, &mut row, &init, &mut stack);
        let cfa = match row.cfa { Cfa::Reg(r, o) => regs[r as usize]?.wrapping_add(o as u64), Cfa::Expr(a, b) => self.expr(a, b, regs, mem, None)? };
        let mut out: Regs = [None; 17];
        for k in 0..17 {
            out[k] = match row.rules[k] {
                Rule::Same => if k == RIP { None } else { regs[k] },
                Rule::Undef => None,
                Rule::At(o) => mem.word(cfa.wrapping_add(o as u64)),
                Rule::Val(o) => Some(cfa.wrapping_add(o as u64)),
                Rule::Reg(r) => regs[r as usize],
                Rule::ExprAt(a, b) => self.expr(a, b, regs, mem, Some(cfa)).and_then(|a| mem.word(a)),
                Rule::ExprVal(a, b) => self.expr(a, b, regs, mem, Some(cfa)),
            };
        }
        if let Rule::Same = row.rules[RSP] { out[RSP] = Some(cfa); }
        out[RIP] = out[cie.ra as usize];
        Some((cfa, out, cie.signal))
    }
    fn exec(&self, c: &Cie, ins: (usize, usize), pc: u64, at: &mut u64, row: &mut Row, init: &Row, stack: &mut Vec<Row>) {
        let mut r = Rd::new(&self.data[..ins.1], ins.0);
        while r.p < ins.1 {
            let op = r.u8();
            let low = (op & 0x3f) as u64;
            let mut adv = None;
            match op >> 6 {
                1 => adv = Some(low),
                2 => { let o = r.uleb() as i64 * c.data; if low < 17 { row.rules[low as usize] = Rule::At(o); } }
                3 => if low < 17 { row.rules[low as usize] = init.rules[low as usize]; },
                _ => {
                    macro_rules! set { ($v:expr) => {{ let k = r.uleb() as usize; let v = $v; if k < 17 { row.rules[k] = v; } }}; }
                    match op {
                        0x02 => adv = Some(r.u8() as u64),
                        0x03 => adv = Some(r.u16() as u64),
                        0x04 => adv = Some(r.u32() as u64),
                        0x05 => set!(Rule::At(r.uleb() as i64 * c.data)),
                        0x06 => { let k = r.uleb() as usize; if k < 17 { row.rules[k] = init.rules[k]; } }
                        0x07 => set!(Rule::Undef),
                        0x08 => set!(Rule::Same),
                        0x09 => set!(Rule::Reg(r.uleb())),
                        0x0a => stack.push(row.clone()),
                        0x0b => if let Some(x) = stack.pop() { *row = x; },
                        0x0c => row.cfa = Cfa::Reg(r.uleb(), r.uleb() as i64),
                        0x0d => { let k = r.uleb(); if let Cfa::Reg(_, o) = row.cfa { row.cfa = Cfa::Reg(k, o); } }
                        0x0e => { let o = r.uleb() as i64; if let Cfa::Reg(k, _) = row.cfa { row.cfa = Cfa::Reg(k, o); } }
                        0x0f => { let n = r.uleb() as usize; row.cfa = Cfa::Expr(r.p, r.p + n); r.p += n; }
                        0x10 => set!({ let n = r.uleb() as usize; let e = Rule::ExprAt(r.p, r.p + n); r.p += n; e }),
                        0x11 => set!(Rule::At(r.sleb() * c.data)),
                        0x12 => row.cfa = Cfa::Reg(r.uleb(), r.sleb() * c.data),
                        0x13 => { let o = r.sleb() * c.data; if let Cfa::Reg(k, _) = row.cfa { row.cfa = Cfa::Reg(k, o); } }
                        0x14 => set!(Rule::Val(r.uleb() as i64 * c.data)),
                        0x15 => set!(Rule::Val(r.sleb() * c.data)),
                        0x16 => set!({ let n = r.uleb() as usize; let e = Rule::ExprVal(r.p, r.p + n); r.p += n; e }),
                        0x2e => { r.uleb(); }
                        _ => {}
                    }
                }
            }
            if let Some(n) = adv { *at += n * c.code; if *at > pc { return; } }
        }
    }
    fn expr(&self, a: usize, b: usize, regs: &Regs, mem: &dyn Memory, init: Option<u64>) -> Option<u64> { eval(&self.data[a..b], regs, mem, init, 0, 0) }
}

/// 计算 DWARF 位置表达式；frame 是 fbreg 的基址，bias 是模块的加载偏移
pub fn eval(e: &[u8], regs: &Regs, mem: &dyn Memory, init: Option<u64>, frame: u64, bias: u64) -> Option<u64> {
    let mut r = Rd::new(e, 0);
    let mut s: Vec<u64> = init.into_iter().collect();
    while !r.end() {
        let op = r.u8();
        match op {
            0x03 => s.push(r.u64().wrapping_add(bias)),
            0x06 => { let a = s.pop()?; s.push(mem.word(a)?); }
            0x08 => s.push(r.u8() as u64),
            0x09 => s.push(r.sint(1) as u64),
            0x0a => s.push(r.u16() as u64),
            0x0b => s.push(r.sint(2) as u64),
            0x0c => s.push(r.u32() as u64),
            0x0d => s.push(r.sint(4) as u64),
            0x10 => s.push(r.uleb()),
            0x11 => s.push(r.sleb() as u64),
            0x12 => { let a = *s.last()?; s.push(a); }
            0x13 => { s.pop()?; }
            0x23 => { let n = r.uleb(); let a = s.pop()?; s.push(a.wrapping_add(n)); }
            0x1a | 0x1c | 0x1e | 0x21 | 0x22 | 0x24 | 0x25 | 0x26 | 0x27 | 0x29..=0x2e => {
                let (b, a) = (s.pop()?, s.pop()?);
                s.push(match op {
                    0x1a => a & b, 0x1c => a.wrapping_sub(b), 0x1e => a.wrapping_mul(b), 0x21 => a | b, 0x22 => a.wrapping_add(b), 0x24 => a.wrapping_shl(b as u32), 0x25 => a.wrapping_shr(b as u32),
                    0x26 => ((a as i64) >> (b & 63)) as u64, 0x27 => a ^ b,
                    0x29 => (a == b) as u64, 0x2a => (a as i64 >= b as i64) as u64, 0x2b => (a as i64 > b as i64) as u64, 0x2c => (a as i64 <= b as i64) as u64, 0x2d => ((a as i64) < b as i64) as u64, _ => (a != b) as u64,
                });
            }
            0x30..=0x4f => s.push((op - 0x30) as u64),
            0x70..=0x8f => { let o = r.sleb(); s.push(regs.get((op - 0x70) as usize).copied()??.wrapping_add(o as u64)); }
            0x91 => { let o = r.sleb(); s.push(frame.wrapping_add(o as u64)); }
            0x96 => {}
            _ => return None,
        }
    }
    s.pop()
}
