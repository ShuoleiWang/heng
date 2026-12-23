//! 读取 ELF 可执行文件与动态库。
pub struct Sec { pub name: String, pub addr: u64, pub off: usize, pub size: usize }
pub struct Symbol { pub name: String, pub addr: u64, pub size: u64 }
pub struct Elf { pub data: Vec<u8>, pub secs: Vec<Sec>, pub entry: u64, /** 按地址排序的函数和变量 */ pub syms: Vec<Symbol>, pub load: u64 }

/// 小端数据的游标
#[derive(Clone, Copy)]
pub struct Rd<'a> { pub d: &'a [u8], pub p: usize }
impl<'a> Rd<'a> {
    pub fn new(d: &'a [u8], p: usize) -> Rd<'a> { Rd { d, p } }
    pub fn bytes(&mut self, n: usize) -> &'a [u8] { let s = self.d.get(self.p..self.p.saturating_add(n)).unwrap_or(&[]); self.p = self.p.saturating_add(n); s }
    pub fn uint(&mut self, n: usize) -> u64 { let mut v = 0; for (i, b) in self.bytes(n).iter().enumerate() { v |= (*b as u64) << (8 * i); } v }
    pub fn u8(&mut self) -> u8 { self.uint(1) as u8 }
    pub fn u16(&mut self) -> u16 { self.uint(2) as u16 }
    pub fn u32(&mut self) -> u32 { self.uint(4) as u32 }
    pub fn u64(&mut self) -> u64 { self.uint(8) }
    pub fn sint(&mut self, n: usize) -> i64 { let v = self.uint(n); let s = 64 - 8 * n as u32; ((v << s) as i64) >> s }
    pub fn uleb(&mut self) -> u64 { let (mut v, mut s) = (0u64, 0); loop { let b = self.u8(); if s < 64 { v |= ((b & 0x7f) as u64) << s; } s += 7; if b & 0x80 == 0 || self.p > self.d.len() { return v; } } }
    pub fn sleb(&mut self) -> i64 { let (mut v, mut s) = (0i64, 0); loop { let b = self.u8(); if s < 64 { v |= ((b & 0x7f) as i64) << s; } s += 7; if b & 0x80 == 0 || self.p > self.d.len() { if s < 64 && b & 0x40 != 0 { v |= -1 << s; } return v; } } }
    pub fn cstr(&mut self) -> &'a str { let r = self.d.get(self.p..).unwrap_or(&[]); let n = r.iter().position(|b| *b == 0).unwrap_or(r.len()); self.p += n + 1; std::str::from_utf8(&r[..n]).unwrap_or("") }
    pub fn end(&self) -> bool { self.p >= self.d.len() }
}

impl Elf {
    pub fn open(path: &str) -> Result<Elf, String> {
        let data = std::fs::read(path).map_err(|e| format!("{path}: {e}"))?;
        if data.len() < 64 || &data[..4] != b"\x7fELF" || data[4] != 2 { return Err(format!("{path}: not a 64-bit ELF file")); }
        let mut r = Rd::new(&data, 24);
        let entry = r.u64();
        let (phoff, shoff) = (r.u64() as usize, r.u64() as usize);
        r.p = 54;
        let (phsize, phnum, shsize, shnum, shstr) = (r.u16() as usize, r.u16() as usize, r.u16() as usize, r.u16() as usize, r.u16() as usize);
        // 第一个可加载段的地址
        let mut load = u64::MAX;
        for i in 0..phnum { let mut r = Rd::new(&data, phoff + i * phsize); if r.u32() == 1 { r.p += 12; load = load.min(r.u64() & !0xfff); } }
        let mut secs = vec![];
        for i in 0..shnum {
            let mut r = Rd::new(&data, shoff + i * shsize);
            let (name, ty) = (r.u32(), r.u32());
            r.p += 8;
            let (addr, off, size) = (r.u64(), r.u64() as usize, r.u64() as usize);
            secs.push((name as usize, Sec { name: String::new(), addr, off, size: if ty == 8 { 0 } else { size } }));
        }
        let base = secs.get(shstr).map_or(0, |s| s.1.off);
        let secs: Vec<Sec> = secs.into_iter().map(|(n, mut s)| { s.name = Rd::new(&data, base + n).cstr().to_string(); s }).collect();
        let mut e = Elf { data, secs, entry, syms: vec![], load: if load == u64::MAX { 0 } else { load } };
        let mut syms = vec![];
        for (tab, strs) in [(".symtab", ".strtab"), (".dynsym", ".dynstr")] {
            let (t, s) = (e.sec(tab), e.sec(strs));
            for i in 0..t.len() / 24 {
                let mut r = Rd::new(t, i * 24);
                let (n, info) = (r.u32() as usize, r.u8());
                r.p += 1;
                let (sec, addr, size) = (r.u16(), r.u64(), r.u64());
                if sec == 0 || !matches!(info & 15, 0..=2) || n == 0 { continue; }
                syms.push(Symbol { name: Rd::new(s, n).cstr().to_string(), addr, size });
            }
            if !syms.is_empty() { break; }
        }
        syms.sort_by_key(|s| s.addr);
        e.syms = syms;
        Ok(e)
    }
    pub fn sec(&self, n: &str) -> &[u8] { self.secs.iter().find(|s| s.name == n).and_then(|s| self.data.get(s.off..s.off + s.size)).unwrap_or(&[]) }
    pub fn sec_addr(&self, n: &str) -> u64 { self.secs.iter().find(|s| s.name == n).map_or(0, |s| s.addr) }
    pub fn symbol(&self, n: &str) -> Option<u64> { self.syms.iter().find(|s| s.name == n).map(|s| s.addr) }
    /// 覆盖这个地址的符号
    pub fn symbol_at(&self, a: u64) -> Option<&Symbol> {
        let i = self.syms.partition_point(|s| s.addr <= a);
        self.syms[..i].iter().rev().take(4).find(|s| !s.name.is_empty() && (a < s.addr + s.size || s.size == 0))
    }
}
