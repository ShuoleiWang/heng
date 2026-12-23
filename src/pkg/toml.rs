//! TOML 的常用子集：表、表数组、行内表、字符串、数字、布尔、数组、注释。
#[derive(Clone, Debug, PartialEq)]
pub enum Toml { Str(String), Int(i64), Float(f64), Bool(bool), Arr(Vec<Toml>), Table(Table) }
#[derive(Clone, Debug, PartialEq, Default)]
pub struct Table { pub items: Vec<(String, Toml, usize)> }
impl Table {
    pub fn get(&self, k: &str) -> Option<&Toml> { self.items.iter().find(|x| x.0 == k).map(|x| &x.1) }
    pub fn line(&self, k: &str) -> usize { self.items.iter().find(|x| x.0 == k).map_or(0, |x| x.2) }
    pub fn str(&self, k: &str) -> Option<&str> { if let Some(Toml::Str(s)) = self.get(k) { Some(s) } else { None } }
    pub fn table(&self, k: &str) -> Option<&Table> { if let Some(Toml::Table(t)) = self.get(k) { Some(t) } else { None } }
    pub fn strs(&self, k: &str) -> Vec<String> { if let Some(Toml::Arr(v)) = self.get(k) { v.iter().filter_map(|x| if let Toml::Str(s) = x { Some(s.clone()) } else { None }).collect() } else { vec![] } }
    fn sub(&mut self, k: &str, line: usize) -> Option<&mut Table> {
        if self.get(k).is_none() { self.items.push((k.into(), Toml::Table(Table::default()), line)); }
        match &mut self.items.iter_mut().find(|x| x.0 == k).unwrap().1 { Toml::Table(t) => Some(t), Toml::Arr(v) => if let Some(Toml::Table(t)) = v.last_mut() { Some(t) } else { None }, _ => None }
    }
}
pub fn quote(s: &str) -> String { crate::json::json_str(s) }

struct P<'a> { b: &'a [u8], i: usize, line: usize }
type R<T> = Result<T, (usize, String)>;
impl<'a> P<'a> {
    fn err<T>(&self, en: &str, zh: &str) -> R<T> { Err((self.line, if crate::base::lang_zh() { zh } else { en }.to_string())) }
    fn peek(&self) -> u8 { self.b.get(self.i).copied().unwrap_or(0) }
    fn sp(&mut self) { while matches!(self.peek(), b' ' | b'\t') { self.i += 1; } }
    /// 空白、注释与换行
    fn ws(&mut self) { loop { self.sp(); match self.peek() { b'#' => while self.i < self.b.len() && self.peek() != b'\n' { self.i += 1; }, b'\r' => self.i += 1, b'\n' => { self.i += 1; self.line += 1; } _ => return } } }
    fn eol(&mut self) -> R<()> { self.sp(); if self.peek() == b'#' { while self.i < self.b.len() && self.peek() != b'\n' { self.i += 1; } } if self.peek() == b'\r' { self.i += 1; } if self.i < self.b.len() && self.peek() != b'\n' { return self.err("unexpected text at the end of the line", "行尾有多余的内容"); } Ok(()) }
    fn key(&mut self) -> R<Vec<String>> {
        let mut v = vec![];
        loop {
            self.sp();
            v.push(match self.peek() {
                b'"' | b'\'' => self.string()?,
                _ => { let s = self.i; while self.peek().is_ascii_alphanumeric() || matches!(self.peek(), b'_' | b'-') || self.peek() >= 0x80 { self.i += 1; } if s == self.i { return self.err("expected a key", "此处应为键名"); } String::from_utf8_lossy(&self.b[s..self.i]).into_owned() }
            });
            self.sp();
            if self.peek() != b'.' { return Ok(v); }
            self.i += 1;
        }
    }
    fn string(&mut self) -> R<String> {
        let q = self.peek();
        self.i += 1;
        let mut o = vec![];
        loop {
            let c = self.peek();
            if self.i >= self.b.len() || c == b'\n' { return self.err("the string is not closed", "字符串没有结束"); }
            self.i += 1;
            if c == q { return String::from_utf8(o).or_else(|_| self.err("invalid UTF-8", "不是有效的 UTF-8")); }
            if c != b'\\' || q == b'\'' { o.push(c); continue; }
            let e = self.peek();
            self.i += 1;
            match e {
                b'n' => o.push(b'\n'), b't' => o.push(b'\t'), b'r' => o.push(b'\r'), b'"' | b'\\' => o.push(e),
                b'u' | b'U' => {
                    let n = if e == b'u' { 4 } else { 8 };
                    let c = self.b.get(self.i..self.i + n).and_then(|h| std::str::from_utf8(h).ok()).and_then(|h| u32::from_str_radix(h, 16).ok()).and_then(char::from_u32);
                    let Some(c) = c else { return self.err("invalid escape", "无效的转义") };
                    self.i += n;
                    o.extend_from_slice(c.to_string().as_bytes());
                }
                _ => return self.err("invalid escape", "无效的转义"),
            }
        }
    }
    fn value(&mut self) -> R<Toml> {
        self.sp();
        match self.peek() {
            b'"' | b'\'' => Ok(Toml::Str(self.string()?)),
            b'[' => {
                self.i += 1;
                let mut v = vec![];
                loop {
                    self.ws();
                    if self.peek() == b']' { self.i += 1; return Ok(Toml::Arr(v)); }
                    v.push(self.value()?);
                    self.ws();
                    match self.peek() { b',' => self.i += 1, b']' => {} _ => return self.err("expected `,` or `]`", "此处应为 `,` 或 `]`") }
                }
            }
            b'{' => {
                self.i += 1;
                let mut t = Table::default();
                loop {
                    self.ws();
                    if self.peek() == b'}' { self.i += 1; return Ok(Toml::Table(t)); }
                    self.pair(&mut t)?;
                    self.ws();
                    match self.peek() { b',' => self.i += 1, b'}' => {} _ => return self.err("expected `,` or `}`", "此处应为 `,` 或 `}`") }
                }
            }
            _ => {
                let s = self.i;
                while self.peek().is_ascii_alphanumeric() || matches!(self.peek(), b'_' | b'-' | b'+' | b'.' | b':') { self.i += 1; }
                let w = String::from_utf8_lossy(&self.b[s..self.i]).replace('_', "");
                match w.as_str() { "true" => return Ok(Toml::Bool(true)), "false" => return Ok(Toml::Bool(false)), _ => {} }
                if let Ok(n) = w.parse() { return Ok(Toml::Int(n)); }
                if let Ok(n) = w.parse() { return Ok(Toml::Float(n)); }
                self.err("expected a value; text needs quotes", "此处应为一个值；文字需要加引号")
            }
        }
    }
    fn pair(&mut self, t: &mut Table) -> R<()> {
        let line = self.line;
        let mut k = self.key()?;
        self.sp();
        if self.peek() != b'=' { return self.err("expected `=`", "此处应为 `=`"); }
        self.i += 1;
        let v = self.value()?;
        let last = k.pop().unwrap();
        let mut t = t;
        for p in &k { t = match t.sub(p, line) { Some(x) => x, None => return Err((line, crate::tr!("`{p}` is not a table", "`{p}` 不是一个表"))) }; }
        if t.get(&last).is_some() { return Err((line, crate::tr!("`{last}` is defined twice", "`{last}` 定义了两次"))); }
        t.items.push((last, v, line));
        Ok(())
    }
}
/// 出错时返回（行号, 说明）
pub fn parse(s: &str) -> Result<Table, (usize, String)> {
    let mut p = P { b: s.as_bytes(), i: 0, line: 1 };
    let mut root = Table::default();
    let mut path: Vec<String> = vec![];
    loop {
        p.ws();
        if p.i >= p.b.len() { return Ok(root); }
        if p.peek() == b'[' {
            let line = p.line;
            p.i += 1;
            let arr = p.peek() == b'[';
            if arr { p.i += 1; }
            path = p.key()?;
            for _ in 0..1 + arr as usize { if p.peek() != b']' { return p.err("expected `]`", "此处应为 `]`"); } p.i += 1; }
            p.eol()?;
            let mut t = &mut root;
            for k in &path[..path.len() - 1] { t = match t.sub(k, line) { Some(x) => x, None => return Err((line, crate::tr!("`{k}` is not a table", "`{k}` 不是一个表"))) }; }
            let last = &path[path.len() - 1];
            if arr {
                if t.get(last).is_none() { t.items.push((last.clone(), Toml::Arr(vec![]), line)); }
                if let Some((_, Toml::Arr(v), _)) = t.items.iter_mut().find(|x| x.0 == *last) { v.push(Toml::Table(Table::default())); } else { return Err((line, crate::tr!("`{last}` is defined twice", "`{last}` 定义了两次"))); }
            } else if t.sub(last, line).is_none() { return Err((line, crate::tr!("`{last}` is defined twice", "`{last}` 定义了两次"))); }
            continue;
        }
        let mut t = &mut root;
        for k in &path { t = t.sub(k, 0).unwrap(); }
        p.pair(t)?;
        p.eol()?;
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn basics() {
        let t = parse("# 注释\n[package]\nname = \"a\"  # 尾注\nn = 1_000\nf = 1.5\nxs = [1, 2,\n  3]\n[deps]\nb = { path = '../b', version = \"1.0\" }\nc.git = \"x\"\n[[p]]\na = 1\n[[p]]\na = 2\n").unwrap();
        assert_eq!(t.table("package").unwrap().str("name"), Some("a"));
        assert_eq!(t.table("package").unwrap().get("n"), Some(&Toml::Int(1000)));
        assert_eq!(t.table("deps").unwrap().table("b").unwrap().str("path"), Some("../b"));
        assert_eq!(t.table("deps").unwrap().table("c").unwrap().str("git"), Some("x"));
        assert_eq!(t.table("deps").unwrap().line("b"), 9);
        assert!(matches!(t.get("p"), Some(Toml::Arr(v)) if v.len() == 2));
        assert_eq!(parse("a = 1\na = 2").unwrap_err().0, 2);
        assert_eq!(parse("a = x").unwrap_err().0, 1);
    }
}
