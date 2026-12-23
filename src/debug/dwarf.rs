//! 读取编译器写下的 DWARF 4：函数、变量、类型和行号表。
use super::elf::{Elf, Rd};
use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::Rc;

#[derive(Debug, Clone)]
pub struct Field { pub name: String, pub ty: u64, pub off: u64 }
#[derive(Debug, Clone)]
pub enum Kind {
    Int { signed: bool },
    Float,
    Bool,
    Char,
    /// 指向的类型；0 表示不知道
    Ptr(u64),
    Struct(Vec<Field>),
    /// 带数据的枚举：判别值的（偏移, 字节数），每个变体的（判别值, 内容）
    Enum(Option<(u64, u64)>, Vec<(Option<u64>, Field)>),
    /// 不带数据的枚举
    Plain(Vec<(u64, String)>),
    Array(u64, u64),
    Unknown,
}
#[derive(Debug, Clone)]
pub struct Type { pub name: String, pub size: u64, pub kind: Kind }

pub struct Var { pub name: String, pub ty: u64, pub loc: Vec<u8>, pub arg: bool }
#[derive(Default)]
pub struct Block { pub ranges: Vec<(u64, u64)>, pub vars: Vec<Var>, pub kids: Vec<Block> }
pub struct Func { pub name: String, pub link: String, pub lo: u64, pub hi: u64, pub file: u32, pub line: u32, pub body: Block, /** 断点应当落在的地址：参数已经保存好 */ pub start: u64 }
#[derive(Clone, Copy, Debug)]
pub struct Row { pub addr: u64, pub file: u32, pub line: u32, pub col: u32, pub stmt: bool, pub prologue_end: bool, pub end: bool }

pub struct Info {
    pub funcs: Vec<Func>,
    pub rows: Vec<Row>,
    /// 文件名；下标从 1 开始
    pub files: Vec<String>,
    abbrev: HashMap<u64, Abbrev>,
    info: Vec<u8>,
    strs: Vec<u8>,
    types: RefCell<HashMap<u64, Rc<Type>>>,
    names: RefCell<HashMap<String, u64>>,
    unit: u64,
}
#[derive(Clone)]
struct Abbrev { tag: u64, kids: bool, attrs: Vec<(u64, u64)> }
#[derive(Clone, Debug)]
enum Val { U(u64), S(i64), Str(String), Block(Vec<u8>) }
struct Die { tag: u64, kids: bool, attrs: Vec<(u64, Val)> }
impl Die {
    fn get(&self, a: u64) -> Option<&Val> { self.attrs.iter().find(|x| x.0 == a).map(|x| &x.1) }
    fn uint(&self, a: u64) -> Option<u64> { match self.get(a) { Some(Val::U(v)) => Some(*v), Some(Val::S(v)) => Some(*v as u64), _ => None } }
    fn str(&self, a: u64) -> String { if let Some(Val::Str(s)) = self.get(a) { s.clone() } else { String::new() } }
}
// 属性编号
const NAME: u64 = 0x03; const SIZE: u64 = 0x0b; const STMT: u64 = 0x10; const LOW: u64 = 0x11; const HIGH: u64 = 0x12; const DISCR: u64 = 0x15; const DISCR_VALUE: u64 = 0x16;
const COUNT: u64 = 0x37; const MEMBER_LOC: u64 = 0x38; const DECL_FILE: u64 = 0x3a; const DECL_LINE: u64 = 0x3b; const ENC: u64 = 0x3e; const TYPE: u64 = 0x49; const RANGES: u64 = 0x55; const LINK: u64 = 0x6e;
const LOCATION: u64 = 0x02; const CONST_VALUE: u64 = 0x1c; const LANG: u64 = 0x13;

fn form(r: &mut Rd, f: u64, unit: u64, strs: &[u8]) -> Val {
    match f {
        0x01 => Val::U(r.u64()),
        0x03 => { let n = r.u16() as usize; Val::Block(r.bytes(n).to_vec()) }
        0x04 => { let n = r.u32() as usize; Val::Block(r.bytes(n).to_vec()) }
        0x05 => Val::U(r.u16() as u64),
        0x06 => Val::U(r.u32() as u64),
        0x07 => Val::U(r.u64()),
        0x08 => Val::Str(r.cstr().to_string()),
        0x09 | 0x18 => { let n = r.uleb() as usize; Val::Block(r.bytes(n).to_vec()) }
        0x0a => { let n = r.u8() as usize; Val::Block(r.bytes(n).to_vec()) }
        0x0b | 0x0c => Val::U(r.u8() as u64),
        0x0d => Val::S(r.sleb()),
        0x0e => { let o = r.u32() as usize; Val::Str(Rd::new(strs, o).cstr().to_string()) }
        0x0f => Val::U(r.uleb()),
        0x11 => Val::U(unit + r.u8() as u64),
        0x12 => Val::U(unit + r.u16() as u64),
        0x13 => Val::U(unit + r.u32() as u64),
        0x14 => Val::U(unit + r.u64()),
        0x15 => Val::U(unit + r.uleb()),
        0x10 | 0x17 => Val::U(r.u32() as u64),
        0x19 => Val::U(1),
        0x20 => Val::U(r.u64()),
        _ => Val::U(0),
    }
}

impl Info {
    pub fn load(e: &Elf) -> Result<Info, String> {
        let info = e.sec(".debug_info").to_vec();
        let strs = e.sec(".debug_str").to_vec();
        let mut p = 0;
        while p + 11 < info.len() {
            let mut r = Rd::new(&info, p);
            let len = r.u32() as usize;
            let ver = r.u16();
            let next = p + 4 + len;
            if ver != 4 { p = next; continue; }
            let ab = r.u32() as usize;
            r.p += 1;
            let mut me = Info { funcs: vec![], rows: vec![], files: vec![String::new()], abbrev: abbrevs(e.sec(".debug_abbrev"), ab), info: vec![], strs: vec![], types: Default::default(), names: Default::default(), unit: p as u64 };
            let at = r.p;
            let cu = { let ab = &me.abbrev; read_die(&mut r, ab, p as u64, &strs) };
            let Some(cu) = cu else { p = next; continue };
            // 运行时是 C 写的，不看
            if cu.uint(LANG) != Some(0x1c) { p = next; continue; }
            me.info = info[..next].to_vec();
            me.strs = strs;
            me.lines(e.sec(".debug_line"), cu.uint(STMT).unwrap_or(0) as usize);
            me.walk(at, e.sec(".debug_ranges"));
            return Ok(me);
        }
        Err(crate::tr!("this program has no debug information; build it with `heng build -g`", "这个程序没有调试信息；请用 `heng build -g` 生成"))
    }
    fn die(&self, r: &mut Rd) -> Option<Die> { read_die(r, &self.abbrev, self.unit, &self.strs) }
    /// 跳过一个 DIE 的全部子节点
    fn skip(&self, r: &mut Rd) { let mut depth = 1; while depth > 0 && !r.end() { match self.die(r) { Some(d) => if d.kids { depth += 1; }, None => depth -= 1 } } }
    fn walk(&mut self, at: usize, ranges: &[u8]) {
        let data = std::mem::take(&mut self.info);
        let mut r = Rd::new(&data, at);
        self.die(&mut r);
        let mut funcs = vec![];
        while !r.end() {
            let off = r.p as u64;
            let Some(d) = self.die(&mut r) else { break };
            match (d.tag, d.uint(LOW)) {
                (0x2e, Some(lo)) => {
                    let hi = lo + d.uint(HIGH).unwrap_or(0);
                    let mut b = Block { ranges: vec![(lo, hi)], ..Default::default() };
                    if d.kids { self.block(&mut r, &mut b, ranges); }
                    funcs.push(Func { name: d.str(NAME), link: d.str(LINK), lo, hi, file: d.uint(DECL_FILE).unwrap_or(0) as u32, line: d.uint(DECL_LINE).unwrap_or(0) as u32, body: b, start: lo });
                }
                _ => {
                    let n = d.str(NAME);
                    if !n.is_empty() && matches!(d.tag, 0x13 | 0x04 | 0x24 | 0x0f) { self.names.borrow_mut().entry(n).or_insert(off); }
                    if d.kids { self.skip(&mut r); }
                }
            }
        }
        funcs.sort_by_key(|f| f.lo);
        for f in &mut funcs {
            // 第一条语句：标记了 prologue_end 的那一行
            let i = self.rows.partition_point(|x| x.addr < f.lo);
            if let Some(x) = self.rows[i..].iter().take_while(|x| x.addr < f.hi).find(|x| x.prologue_end) { f.start = x.addr; }
        }
        self.funcs = funcs;
        self.info = data;
    }
    fn block(&self, r: &mut Rd, b: &mut Block, ranges: &[u8]) {
        while !r.end() {
            let Some(d) = self.die(r) else { return };
            match d.tag {
                0x05 | 0x34 => {
                    let loc = if let Some(Val::Block(v)) = d.get(LOCATION) { v.clone() } else { vec![] };
                    b.vars.push(Var { name: d.str(NAME), ty: d.uint(TYPE).unwrap_or(0), loc, arg: d.tag == 5 });
                    if d.kids { self.skip(r); }
                }
                0x0b => {
                    let mut k = Block::default();
                    if let Some(o) = d.uint(RANGES) {
                        let mut q = Rd::new(ranges, o as usize);
                        loop { let (a, z) = (q.u64(), q.u64()); if a == 0 && z == 0 || q.p > ranges.len() { break; } k.ranges.push((a, z)); }
                    } else if let Some(lo) = d.uint(LOW) { k.ranges.push((lo, lo + d.uint(HIGH).unwrap_or(0))); }
                    if d.kids { self.block(r, &mut k, ranges); }
                    b.kids.push(k);
                }
                _ => if d.kids { self.skip(r); },
            }
        }
    }
    /// 行号表。程序以地址 0 为基准时，相对值直接来自可重定位段的链接结果
    fn lines(&mut self, sec: &[u8], at: usize) {
        let mut r = Rd::new(sec, at);
        let len = r.u32() as usize;
        let end = r.p + len;
        let ver = r.u16();
        if ver != 4 { return; }
        let hl = r.u32() as usize;
        let prog = r.p + hl;
        let min = r.u8() as u64;
        r.u8();
        let dflt = r.u8() != 0;
        let base = r.u8() as i8 as i64;
        let range = r.u8() as u64;
        let opbase = r.u8();
        let lens: Vec<u8> = (1..opbase).map(|_| r.u8()).collect();
        let mut dirs = vec![String::new()];
        loop { let d = r.cstr(); if d.is_empty() { break; } dirs.push(d.to_string()); }
        loop {
            let f = r.cstr().to_string();
            if f.is_empty() { break; }
            let d = r.uleb() as usize;
            r.uleb();
            r.uleb();
            let dir = dirs.get(d).cloned().unwrap_or_default();
            // 标准库的虚拟路径不接在目录后面
            self.files.push(if f.starts_with('/') || f.starts_with('<') || dir.is_empty() { f } else if dir.starts_with("/<std>") { format!("{}/{}", &dir[1..], f) } else { format!("{}/{}", dir.trim_end_matches('/'), f) });
        }
        r.p = prog;
        let zero = Row { addr: 0, file: 1, line: 1, col: 0, stmt: dflt, prologue_end: false, end: false };
        let mut s = zero;
        let mut rows = vec![];
        while r.p < end {
            let op = r.u8();
            if op >= opbase {
                let a = (op - opbase) as u64;
                s.addr += a / range * min;
                s.line = (s.line as i64 + base + (a % range) as i64) as u32;
                rows.push(s);
                s.prologue_end = false;
                continue;
            }
            match op {
                0 => {
                    let n = r.uleb() as usize;
                    let e = r.p + n;
                    match r.u8() { 1 => { s.end = true; rows.push(s); s = zero; } 2 => s.addr = r.u64(), _ => {} }
                    r.p = e;
                }
                1 => { rows.push(s); s.prologue_end = false; }
                2 => s.addr += r.uleb() * min,
                3 => s.line = (s.line as i64 + r.sleb()) as u32,
                4 => s.file = r.uleb() as u32,
                5 => s.col = r.uleb() as u32,
                6 => s.stmt = !s.stmt,
                8 => s.addr += (255 - opbase) as u64 / range * min,
                9 => s.addr += r.u16() as u64,
                10 => s.prologue_end = true,
                n => for _ in 0..lens.get(n as usize - 1).copied().unwrap_or(0) { r.uleb(); },
            }
        }
        rows.sort_by_key(|x| (x.addr, !x.end));
        self.rows = rows;
    }

    // ------------------------------------------------------------ 查询
    pub fn func_at(&self, a: u64) -> Option<usize> { let i = self.funcs.partition_point(|f| f.lo <= a); if i > 0 && a < self.funcs[i - 1].hi { Some(i - 1) } else { None } }
    pub fn row_at(&self, a: u64) -> Option<Row> {
        let i = self.rows.partition_point(|x| x.addr <= a);
        self.rows[..i].last().copied().filter(|r| !r.end)
    }
    pub fn file(&self, i: u32) -> &str { self.files.get(i as usize).map_or("", |s| s) }
    pub fn is_std(&self, i: u32) -> bool { self.file(i).starts_with("<std>") }
    pub fn ty(&self, off: u64) -> Rc<Type> {
        if let Some(t) = self.types.borrow().get(&off) { return t.clone(); }
        let t = Rc::new(self.read_ty(off));
        self.types.borrow_mut().insert(off, t.clone());
        t
    }
    pub fn ty_offset(&self, n: &str) -> Option<u64> { self.names.borrow().get(n).copied() }
    fn read_ty(&self, off: u64) -> Type {
        let unknown = Type { name: "?".into(), size: 0, kind: Kind::Unknown };
        if off == 0 { return unknown; }
        let mut r = Rd::new(&self.info, off as usize);
        let Some(d) = self.die(&mut r) else { return unknown };
        let (name, size) = (d.str(NAME), d.uint(SIZE).unwrap_or(0));
        let field = |m: &Die| Field { name: m.str(NAME), ty: m.uint(TYPE).unwrap_or(0), off: m.uint(MEMBER_LOC).unwrap_or(0) };
        let mut kids = |f: &mut dyn FnMut(&mut Rd, u64, &Die)| { if d.kids { while !r.end() { let o = r.p as u64; let Some(m) = self.die(&mut r) else { break }; let k = m.kids; let before = r.p; f(&mut r, o, &m); if k && r.p == before { self.skip(&mut r); } } } };
        let kind = match d.tag {
            0x24 => match d.uint(ENC) { Some(2) => Kind::Bool, Some(4) => Kind::Float, Some(0x10) => Kind::Char, Some(5 | 6) => Kind::Int { signed: true }, _ => Kind::Int { signed: false } },
            0x0f => return Type { name, size: 8, kind: Kind::Ptr(d.uint(TYPE).unwrap_or(0)) },
            0x04 => { let mut v = vec![]; kids(&mut |_, _, m| if m.tag == 0x28 { v.push((m.uint(CONST_VALUE).unwrap_or(0), m.str(NAME))) }); Kind::Plain(v) }
            0x01 => { let mut n = 0; kids(&mut |_, _, m| if m.tag == 0x21 { n = m.uint(COUNT).unwrap_or(0) }); let e = d.uint(TYPE).unwrap_or(0); let sz = self.ty(e).size * n; return Type { name: format!("[{}; {}]", self.ty(e).name, n), size: sz, kind: Kind::Array(e, n) }; }
            0x13 => {
                let mut fields = vec![];
                let mut en = None;
                kids(&mut |r, _, m| match m.tag {
                    0x0d => fields.push(field(m)),
                    0x33 => {
                        // 变体部分：判别成员 + 每个变体
                        let want = m.uint(DISCR);
                        let (mut disc, mut vs) = (None, vec![]);
                        while !r.end() {
                            let o = r.p as u64;
                            let Some(x) = self.die(r) else { break };
                            match x.tag {
                                0x0d if Some(o) == want => disc = Some((x.uint(MEMBER_LOC).unwrap_or(0), self.ty(x.uint(TYPE).unwrap_or(0)).size)),
                                0x19 if x.kids => { while !r.end() { let Some(y) = self.die(r) else { break }; if y.tag == 0x0d { vs.push((x.uint(DISCR_VALUE), field(&y))); } if y.kids { self.skip(r); } } }
                                _ => if x.kids { self.skip(r) },
                            }
                        }
                        en = Some(Kind::Enum(disc, vs));
                    }
                    _ => {}
                });
                en.unwrap_or(Kind::Struct(fields))
            }
            _ => Kind::Unknown,
        };
        Type { name, size, kind }
    }
}
fn read_die(r: &mut Rd, ab: &HashMap<u64, Abbrev>, unit: u64, strs: &[u8]) -> Option<Die> {
    let c = r.uleb();
    if c == 0 { return None; }
    let a = ab.get(&c)?;
    Some(Die { tag: a.tag, kids: a.kids, attrs: a.attrs.iter().map(|(n, f)| (*n, form(r, *f, unit, strs))).collect() })
}
fn abbrevs(d: &[u8], at: usize) -> HashMap<u64, Abbrev> {
    let mut r = Rd::new(d, at);
    let mut m = HashMap::new();
    loop {
        let c = r.uleb();
        if c == 0 || r.end() { return m; }
        let (tag, kids) = (r.uleb(), r.u8() != 0);
        let mut attrs = vec![];
        loop { let (a, f) = (r.uleb(), r.uleb()); if a == 0 && f == 0 { break; } attrs.push((a, f)); }
        m.insert(c, Abbrev { tag, kids, attrs });
    }
}
