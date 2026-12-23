//! 基础设施：字符串驻留、源文件表、诊断信息。
use std::cell::{Cell, RefCell};
use std::collections::{HashMap, HashSet};
use std::fmt;
use std::hash::{BuildHasherDefault, Hasher};
use std::rc::Rc;

// ---------------------------------------------------------------- 快速哈希

#[derive(Default, Clone, Copy)]
pub struct FxHasher(u64);
impl FxHasher {
    #[inline]
    fn add(&mut self, w: u64) {
        self.0 = (self.0.rotate_left(5) ^ w).wrapping_mul(0x517c_c1b7_2722_0a95);
    }
}
impl Hasher for FxHasher {
    fn write(&mut self, bytes: &[u8]) {
        for c in bytes.chunks(8) {
            let mut b = [0u8; 8];
            b[..c.len()].copy_from_slice(c);
            self.add(u64::from_le_bytes(b) ^ (c.len() as u64) << 56);
        }
    }
    fn write_u8(&mut self, i: u8) { self.add(i as u64) }
    fn write_u32(&mut self, i: u32) { self.add(i as u64) }
    fn write_u64(&mut self, i: u64) { self.add(i) }
    fn write_usize(&mut self, i: usize) { self.add(i as u64) }
    fn finish(&self) -> u64 { self.0 }
}
pub type Map<K, V> = HashMap<K, V, BuildHasherDefault<FxHasher>>;
pub type Set<K> = HashSet<K, BuildHasherDefault<FxHasher>>;

// ---------------------------------------------------------------- 驻留字符串

#[derive(Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct Sym(u32);

#[derive(Default)]
struct Interner {
    map: Map<&'static str, u32>,
    names: Vec<&'static str>,
}
thread_local! {
    static INTERNER: RefCell<Interner> = RefCell::new(Interner::default());
    static LANG_ZH: Cell<Option<bool>> = const { Cell::new(None) };
}
impl Sym {
    pub fn new(s: &str) -> Sym {
        INTERNER.with(|i| {
            let mut i = i.borrow_mut();
            if let Some(&n) = i.map.get(s) {
                return Sym(n);
            }
            let leaked: &'static str = Box::leak(s.to_string().into_boxed_str());
            let n = i.names.len() as u32;
            i.names.push(leaked);
            i.map.insert(leaked, n);
            Sym(n)
        })
    }
    pub fn as_str(self) -> &'static str {
        INTERNER.with(|i| i.borrow().names[self.0 as usize])
    }
}
impl std::ops::Deref for Sym {
    type Target = str;
    fn deref(&self) -> &str { self.as_str() }
}
impl fmt::Display for Sym {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result { f.pad(self.as_str()) }
}
impl fmt::Debug for Sym {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result { f.write_str(self.as_str()) }
}

// ---------------------------------------------------------------- 源文件

#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug, Default, PartialOrd, Ord)]
pub struct Span {
    pub file: u32,
    pub lo: u32,
    pub hi: u32,
}
impl Span {
    pub fn new(file: u32, lo: usize, hi: usize) -> Span { Span { file, lo: lo as u32, hi: hi as u32 } }
    pub fn to(self, o: Span) -> Span {
        if self.file != o.file { return self; }
        Span { file: self.file, lo: self.lo.min(o.lo), hi: self.hi.max(o.hi) }
    }
    pub fn start(self) -> Span { Span { hi: self.lo, ..self } }
    pub fn end(self) -> Span { Span { lo: self.hi, ..self } }
    pub fn contains(self, off: u32) -> bool { self.lo <= off && off <= self.hi }
}

pub struct SourceFile {
    /// 显示给人看的路径
    pub path: String,
    pub text: Rc<str>,
    pub lines: Vec<u32>,
    pub is_std: bool,
}
impl SourceFile {
    pub fn new(path: String, text: &str, is_std: bool) -> SourceFile {
        let mut lines = vec![0];
        for (i, b) in text.bytes().enumerate() {
            if b == b'\n' { lines.push(i as u32 + 1); }
        }
        SourceFile { path, text: text.into(), lines, is_std }
    }
    /// 返回 (行, 字节列)，均从 0 开始。
    pub fn line_col(&self, off: u32) -> (usize, usize) {
        let l = match self.lines.binary_search(&off) { Ok(i) => i, Err(i) => i - 1 };
        (l, (off - self.lines[l]) as usize)
    }
    pub fn line_text(&self, line: usize) -> &str {
        let lo = self.lines[line] as usize;
        let hi = self.lines.get(line + 1).map_or(self.text.len(), |&x| x as usize);
        self.text[lo..hi].trim_end_matches(['\n', '\r'])
    }
}

#[derive(Default, Clone)]
pub struct SourceMap {
    pub files: Vec<Rc<SourceFile>>,
}
impl SourceMap {
    pub fn add(&mut self, path: String, text: &str, is_std: bool) -> u32 {
        self.files.push(Rc::new(SourceFile::new(path, text, is_std)));
        self.files.len() as u32 - 1
    }
    pub fn snippet(&self, sp: Span) -> &str {
        self.files.get(sp.file as usize).and_then(|f| f.text.get(sp.lo as usize..sp.hi as usize)).unwrap_or("")
    }
    pub fn loc(&self, sp: Span) -> String {
        match self.files.get(sp.file as usize) {
            Some(f) => {
                let (l, c) = f.line_col(sp.lo);
                let col = f.line_text(l).get(..c).map_or(c, |s| s.chars().count());
                format!("{}:{}:{}", f.path, l + 1, col + 1)
            }
            None => "<unknown>".into(),
        }
    }
}

// ---------------------------------------------------------------- 诊断

/// 诊断语言：`HENG_LANG` 优先，其次看 LC_ALL / LC_MESSAGES / LANG。
pub fn lang_zh() -> bool {
    LANG_ZH.with(|c| {
        if let Some(b) = c.get() { return b; }
        let v = ["HENG_LANG", "LC_ALL", "LC_MESSAGES", "LANG"]
            .iter()
            .find_map(|k| std::env::var(k).ok().filter(|v| !v.is_empty()))
            .unwrap_or_default();
        let b = v.to_lowercase().starts_with("zh");
        c.set(Some(b));
        b
    })
}
pub fn set_lang_zh(b: bool) { LANG_ZH.with(|c| c.set(Some(b))) }

/// 双语消息：tr!("english {x}", "中文 {x}")
#[macro_export]
macro_rules! tr {
    ($en:literal, $zh:literal $(,)?) => {
        if $crate::base::lang_zh() { format!($zh) } else { format!($en) }
    };
}

/// 英文消息里的数量：`1 fix`、`2 fixes`、`3 deep copies`
pub fn many(n: usize, w: &str) -> String {
    match w.strip_suffix('y') {
        _ if n == 1 => format!("1 {w}"),
        Some(b) => format!("{n} {b}ies"),
        None if w.ends_with(['x', 's']) => format!("{n} {w}es"),
        None => format!("{n} {w}s"),
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Level { Error, Warning }

#[derive(Clone, Debug)]
pub struct Fix {
    pub title: String,
    pub edits: Vec<(Span, String)>,
    /// 只有一种合理的改法，`heng check --fix` 可以直接应用；否则由人在编辑器里选择
    pub sure: bool,
}

#[derive(Clone, Debug)]
pub struct Diag {
    pub level: Level,
    pub code: &'static str,
    pub msg: String,
    pub span: Span,
    /// 主位置下方的短说明
    pub label: String,
    pub labels: Vec<(Span, String)>,
    pub notes: Vec<String>,
    pub helps: Vec<String>,
    pub fixes: Vec<Fix>,
    /// 语法错误让这一段没能完整解析：里面的语义错误多半只是它的后果
    pub broken: Vec<Span>,
}
impl Diag {
    pub fn error(code: &'static str, span: Span, msg: impl Into<String>) -> Diag {
        Diag { level: Level::Error, code, msg: msg.into(), span, label: String::new(), labels: vec![], notes: vec![], helps: vec![], fixes: vec![], broken: vec![] }
    }
    pub fn warning(code: &'static str, span: Span, msg: impl Into<String>) -> Diag {
        Diag { level: Level::Warning, ..Diag::error(code, span, msg) }
    }
    pub fn here(mut self, s: impl Into<String>) -> Diag { self.label = s.into(); self }
    pub fn label(mut self, sp: Span, s: impl Into<String>) -> Diag { self.labels.push((sp, s.into())); self }
    pub fn note(mut self, s: impl Into<String>) -> Diag { self.notes.push(s.into()); self }
    pub fn help(mut self, s: impl Into<String>) -> Diag { self.helps.push(s.into()); self }
    /// 要改动几处的自动修复
    pub fn fix_all(mut self, title: impl Into<String>, edits: Vec<(Span, String)>) -> Diag {
        let title = title.into();
        self.helps.push(title.clone());
        self.fixes.push(Fix { title, edits, sure: true });
        self
    }
    /// 带自动修复的建议（IDE 里变成 quick fix）
    pub fn fix(mut self, title: impl Into<String>, span: Span, text: impl Into<String>) -> Diag {
        let title = title.into();
        self.helps.push(title.clone());
        self.fixes.push(Fix { title, edits: vec![(span, text.into())], sure: true });
        self
    }
    /// 可能的改法之一：猜测名字、增加拷贝或分配、改动签名、决定错误怎么处理，都要由人决定
    pub fn maybe(self, title: impl Into<String>, span: Span, text: impl Into<String>) -> Diag {
        let mut d = self.fix(title, span, text);
        if let Some(f) = d.fixes.last_mut() { f.sure = false; }
        d
    }
}

#[derive(Default)]
pub struct Diags {
    pub list: Vec<Diag>,
    seen: Set<(u32, u32, &'static str)>,
    broken: Vec<Span>,
}
impl Diags {
    pub fn push(&mut self, d: Diag) {
        self.broken.extend(&d.broken);
        if &d.code[1..] >= "0200" && self.broken.iter().any(|b| b.file == d.span.file && b.lo <= d.span.lo && d.span.lo < b.hi) { return; }
        // 同一位置同一错误码只报一次，避免级联噪声
        if self.seen.insert((d.span.file, d.span.lo, d.code)) {
            self.list.push(d);
        }
    }
    pub fn has_errors(&self) -> bool { self.list.iter().any(|d| d.level == Level::Error) }
    /// 最近一个错误使 `b` 这一段没有解析完整
    pub fn mark_broken(&mut self, b: Span) { if let Some(d) = self.list.last_mut() { d.broken.push(b); self.broken.push(b); } }
}

fn char_width(c: char) -> usize {
    let u = c as u32;
    if c == '\t' { return 4; }
    if (0x1100..=0x115f).contains(&u) || (0x2e80..=0xa4cf).contains(&u) || (0xac00..=0xd7a3).contains(&u)
        || (0xf900..=0xfaff).contains(&u) || (0xfe30..=0xfe6f).contains(&u) || (0xff00..=0xff60).contains(&u)
        || (0xffe0..=0xffe6).contains(&u) || (0x1f300..=0x1faff).contains(&u) || (0x20000..=0x3fffd).contains(&u) { 2 } else { 1 }
}
pub fn str_width(s: &str) -> usize { s.chars().map(char_width).sum() }

pub struct Renderer { pub color: bool }
impl Renderer {
    fn c(&self, code: &str, s: &str) -> String {
        if self.color { format!("\x1b[{}m{}\x1b[0m", code, s) } else { s.to_string() }
    }
    pub fn render(&self, sm: &SourceMap, d: &Diag) -> String {
        let (name, col) = match d.level {
            Level::Error => (tr!("error", "错误"), "1;31"),
            Level::Warning => (tr!("warning", "警告"), "1;33"),
        };
        let mut out = format!("{}{} {}\n", self.c(col, &format!("{}[{}]", name, d.code)), self.c("1", ":"), self.c("1", &d.msg));
        let Some(f) = sm.files.get(d.span.file as usize) else { return out };
        // 收集所有标注，按文件、行分组
        let mut marks: Vec<(Span, &str, bool)> = vec![(d.span, &d.label, true)];
        marks.extend(d.labels.iter().map(|(s, l)| (*s, l.as_str(), false)));
        let maxline = marks.iter().filter_map(|m| sm.files.get(m.0.file as usize).map(|f| f.line_col(m.0.lo).0 + 1)).max().unwrap_or(1);
        let w = maxline.to_string().len();
        let pad = " ".repeat(w);
        out.push_str(&format!("{} {} {}\n", pad, self.c("1;34", "-->"), sm.loc(d.span)));
        let mut files: Vec<u32> = vec![d.span.file];
        for m in &marks { if !files.contains(&m.0.file) { files.push(m.0.file); } }
        for fi in files {
            let Some(ff) = sm.files.get(fi as usize) else { continue };
            if fi != d.span.file {
                let first = marks.iter().find(|m| m.0.file == fi).unwrap().0;
                out.push_str(&format!("{} {} {}\n", pad, self.c("1;34", ":::"), sm.loc(first)));
            }
            let mut ms: Vec<_> = marks.iter().filter(|m| m.0.file == fi).map(|m| (ff.line_col(m.0.lo), m)).collect();
            ms.sort_by_key(|m| (m.0 .0, m.0 .1));
            out.push_str(&format!("{} {}\n", pad, self.c("1;34", "|")));
            let mut last: Option<usize> = None;
            let mut i = 0;
            while i < ms.len() {
                let line = ms[i].0 .0;
                if let Some(l) = last {
                    if line > l + 1 {
                        if line == l + 2 {
                            out.push_str(&format!("{} {} {}\n", self.c("1;34", &format!("{:>w$}", l + 2)), self.c("1;34", "|"), ff.line_text(l + 1).replace('\t', "    ")));
                        } else {
                            out.push_str(&format!("{}\n", self.c("1;34", "...")));
                        }
                    }
                }
                let text = ff.line_text(line);
                out.push_str(&format!("{} {} {}\n", self.c("1;34", &format!("{:>w$}", line + 1)), self.c("1;34", "|"), text.replace('\t', "    ")));
                while i < ms.len() && ms[i].0 .0 == line {
                    let ((_, c), (sp, label, prim)) = ms[i];
                    let c = c.min(text.len());
                    let mut end = (c + (sp.hi - sp.lo) as usize).min(text.len()).max(c);
                    while !text.is_char_boundary(end) { end += 1; }
                    let before = str_width(text.get(..c).unwrap_or(""));
                    let width = str_width(text.get(c..end).unwrap_or("")).max(1);
                    let mark = if *prim { "^" } else { "-" }.repeat(width);
                    out.push_str(&format!("{} {} {}{}\n", pad, self.c("1;34", "|"), " ".repeat(before),
                        self.c(if *prim { col } else { "1;34" }, format!("{} {}", mark, label).trim_end())));
                    i += 1;
                }
                last = Some(line);
            }
        }
        let _ = f;
        for n in &d.notes { out.push_str(&format!("{} {} {}\n", pad, self.c("1;34", "="), tr!("note: {n}", "说明：{n}"))); }
        for h in &d.helps { out.push_str(&format!("{} {} {}\n", pad, self.c("1;32", "="), tr!("help: {h}", "建议：{h}"))); }
        out
    }
}
