//! JSON：调试协议、语言服务器和包仓库共用。
use std::fmt::Write;

#[derive(Clone, Debug, PartialEq)]
pub enum Json { Null, Bool(bool), Num(f64), Str(String), Arr(Vec<Json>), Obj(Vec<(String, Json)>) }

pub fn json_str(s: &str) -> String {
    let mut o = String::from("\"");
    for c in s.chars() { match c { '"' => o.push_str("\\\""), '\\' => o.push_str("\\\\"), '\n' => o.push_str("\\n"), '\r' => o.push_str("\\r"), '\t' => o.push_str("\\t"), c if (c as u32) < 32 => o.push_str(&format!("\\u{:04x}", c as u32)), c => o.push(c) } }
    o.push('"');
    o
}
static NULL: Json = Json::Null;
impl Json {
    pub fn get(&self, k: &str) -> &Json { match self { Json::Obj(v) => v.iter().find(|x| x.0 == k).map_or(&NULL, |x| &x.1), _ => &NULL } }
    /// `a/b/c`
    pub fn at(&self, path: &str) -> &Json { path.split('/').fold(self, |j, k| j.get(k)) }
    pub fn str(&self) -> &str { if let Json::Str(s) = self { s } else { "" } }
    pub fn opt_str(&self) -> Option<&str> { if let Json::Str(s) = self { Some(s) } else { None } }
    pub fn num(&self) -> Option<f64> { if let Json::Num(n) = self { Some(*n) } else { None } }
    pub fn int(&self) -> i64 { self.num().unwrap_or(0.0) as i64 }
    pub fn bool(&self) -> bool { matches!(self, Json::Bool(true)) }
    pub fn arr(&self) -> &[Json] { if let Json::Arr(v) = self { v } else { &[] } }
    pub fn is_null(&self) -> bool { matches!(self, Json::Null) }
    pub fn parse(s: &str) -> Result<Json, String> {
        let mut p = P { b: s.as_bytes(), i: 0 };
        let v = p.value(0)?;
        p.ws();
        if p.i < p.b.len() { return Err(format!("JSON: 位置 {} 之后有多余内容", p.i)); }
        Ok(v)
    }
    fn write(&self, o: &mut String) {
        match self {
            Json::Null => o.push_str("null"),
            Json::Bool(b) => o.push_str(if *b { "true" } else { "false" }),
            Json::Num(n) => { if n.fract() == 0.0 && n.abs() < 1e15 { let _ = write!(o, "{}", *n as i64); } else if n.is_finite() { let _ = write!(o, "{}", n); } else { o.push_str("null") } }
            Json::Str(s) => o.push_str(&json_str(s)),
            Json::Arr(v) => { o.push('['); for (i, x) in v.iter().enumerate() { if i > 0 { o.push(','); } x.write(o); } o.push(']'); }
            Json::Obj(v) => { o.push('{'); for (i, (k, x)) in v.iter().enumerate() { if i > 0 { o.push(','); } o.push_str(&json_str(k)); o.push(':'); x.write(o); } o.push('}'); }
        }
    }
    /// 带缩进的形式，用于写入磁盘的文件
    pub fn pretty(&self) -> String { let mut s = String::new(); self.pretty_into(&mut s, 0); s.push('\n'); s }
    fn pretty_into(&self, o: &mut String, d: usize) {
        let pad = |o: &mut String, d: usize| { o.push('\n'); for _ in 0..d { o.push_str("  "); } };
        match self {
            Json::Arr(v) if !v.is_empty() => { o.push('['); for (i, x) in v.iter().enumerate() { if i > 0 { o.push(','); } pad(o, d + 1); x.pretty_into(o, d + 1); } pad(o, d); o.push(']'); }
            Json::Obj(v) if !v.is_empty() => { o.push('{'); for (i, (k, x)) in v.iter().enumerate() { if i > 0 { o.push(','); } pad(o, d + 1); o.push_str(&json_str(k)); o.push_str(": "); x.pretty_into(o, d + 1); } pad(o, d); o.push('}'); }
            x => x.write(o),
        }
    }
}
impl std::fmt::Display for Json { fn fmt(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result { let mut s = String::new(); self.write(&mut s); f.write_str(&s) } }
impl From<&str> for Json { fn from(s: &str) -> Json { Json::Str(s.into()) } }
impl From<String> for Json { fn from(s: String) -> Json { Json::Str(s) } }
impl From<bool> for Json { fn from(b: bool) -> Json { Json::Bool(b) } }
impl From<i64> for Json { fn from(n: i64) -> Json { Json::Num(n as f64) } }
impl From<i32> for Json { fn from(n: i32) -> Json { Json::Num(n as f64) } }
impl From<u32> for Json { fn from(n: u32) -> Json { Json::Num(n as f64) } }
impl From<usize> for Json { fn from(n: usize) -> Json { Json::Num(n as f64) } }
impl<T: Into<Json>> From<Vec<T>> for Json { fn from(v: Vec<T>) -> Json { Json::Arr(v.into_iter().map(|x| x.into()).collect()) } }
impl<T: Into<Json>> From<Option<T>> for Json { fn from(v: Option<T>) -> Json { v.map_or(Json::Null, |x| x.into()) } }

/// `obj! { "a": 1, "b": "x" }`
#[macro_export]
macro_rules! obj { ($($k:literal : $v:expr),* $(,)?) => { $crate::json::Json::Obj(vec![$(($k.to_string(), $crate::json::Json::from($v))),*]) }; }

struct P<'a> { b: &'a [u8], i: usize }
impl<'a> P<'a> {
    fn err<T>(&self) -> Result<T, String> { Err(format!("JSON: 位置 {} 处有误", self.i)) }
    fn ws(&mut self) { while self.i < self.b.len() && matches!(self.b[self.i], b' ' | b'\t' | b'\n' | b'\r') { self.i += 1; } }
    fn lit(&mut self, s: &str, v: Json) -> Result<Json, String> { if self.b[self.i..].starts_with(s.as_bytes()) { self.i += s.len(); Ok(v) } else { self.err() } }
    fn value(&mut self, depth: usize) -> Result<Json, String> {
        if depth > 512 { return self.err(); }
        self.ws();
        match self.b.get(self.i) {
            Some(b'n') => self.lit("null", Json::Null),
            Some(b't') => self.lit("true", Json::Bool(true)),
            Some(b'f') => self.lit("false", Json::Bool(false)),
            Some(b'"') => Ok(Json::Str(self.string()?)),
            Some(b'[') => {
                self.i += 1;
                let mut v = vec![];
                loop {
                    self.ws();
                    if self.b.get(self.i) == Some(&b']') { self.i += 1; return Ok(Json::Arr(v)); }
                    if !v.is_empty() { if self.b.get(self.i) != Some(&b',') { return self.err(); } self.i += 1; }
                    v.push(self.value(depth + 1)?);
                }
            }
            Some(b'{') => {
                self.i += 1;
                let mut v = vec![];
                loop {
                    self.ws();
                    if self.b.get(self.i) == Some(&b'}') { self.i += 1; return Ok(Json::Obj(v)); }
                    if !v.is_empty() { if self.b.get(self.i) != Some(&b',') { return self.err(); } self.i += 1; self.ws(); }
                    if self.b.get(self.i) != Some(&b'"') { return self.err(); }
                    let k = self.string()?;
                    self.ws();
                    if self.b.get(self.i) != Some(&b':') { return self.err(); }
                    self.i += 1;
                    v.push((k, self.value(depth + 1)?));
                }
            }
            Some(c) if *c == b'-' || c.is_ascii_digit() => {
                let s = self.i;
                while self.i < self.b.len() && matches!(self.b[self.i], b'0'..=b'9' | b'-' | b'+' | b'.' | b'e' | b'E') { self.i += 1; }
                std::str::from_utf8(&self.b[s..self.i]).ok().and_then(|t| t.parse().ok()).map_or_else(|| self.err(), |n| Ok(Json::Num(n)))
            }
            _ => self.err(),
        }
    }
    fn hex4(&mut self) -> Result<u32, String> { let r = self.b.get(self.i..self.i + 4).and_then(|h| std::str::from_utf8(h).ok()).and_then(|h| u32::from_str_radix(h, 16).ok()); self.i += 4; r.map_or_else(|| self.err(), Ok) }
    fn string(&mut self) -> Result<String, String> {
        self.i += 1;
        let mut out = vec![];
        loop {
            let Some(&c) = self.b.get(self.i) else { return self.err() };
            self.i += 1;
            match c {
                b'"' => return String::from_utf8(out).map_err(|e| e.to_string()),
                b'\\' => {
                    let Some(&e) = self.b.get(self.i) else { return self.err() };
                    self.i += 1;
                    let c = match e {
                        b'n' => '\n', b't' => '\t', b'r' => '\r', b'b' => '\u{8}', b'f' => '\u{c}', b'"' | b'\\' | b'/' => e as char,
                        b'u' => {
                            let mut u = self.hex4()?;
                            if (0xD800..0xDC00).contains(&u) && self.b[self.i.min(self.b.len())..].starts_with(b"\\u") { self.i += 2; let l = self.hex4()?; u = 0x10000 + ((u - 0xD800) << 10) + (l.wrapping_sub(0xDC00) & 0x3FF); }
                            char::from_u32(u).unwrap_or('\u{FFFD}')
                        }
                        _ => return self.err(),
                    };
                    let mut b = [0; 4];
                    out.extend_from_slice(c.encode_utf8(&mut b).as_bytes());
                }
                c => out.push(c),
            }
        }
    }
}

/// 以 `Content-Length` 分帧的消息（LSP 与 DAP 相同）
pub fn read_message(r: &mut impl std::io::BufRead) -> Option<Json> {
    loop {
        let mut len = None;
        loop {
            let mut line = String::new();
            if r.read_line(&mut line).ok()? == 0 { return None; }
            let line = line.trim_end();
            if line.is_empty() { break; }
            if let Some((k, v)) = line.split_once(':') { if k.eq_ignore_ascii_case("content-length") { len = v.trim().parse::<usize>().ok(); } }
        }
        let mut b = vec![0; len?];
        r.read_exact(&mut b).ok()?;
        if let Ok(j) = Json::parse(&String::from_utf8_lossy(&b)) { return Some(j); }
    }
}
pub fn write_message(w: &mut impl std::io::Write, j: &Json) { let s = j.to_string(); let _ = write!(w, "Content-Length: {}\r\n\r\n{}", s.len(), s); let _ = w.flush(); }
