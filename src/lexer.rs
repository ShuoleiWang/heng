//! 词法分析。缩进敏感：输出 Newline / Indent / Dedent。
//!
//! 三条让缩进语法更好用的规则：
//! 1. 括号内换行无意义；但 `=>` 后换行会在括号内重新开启一个代码块（多行 lambda）。
//! 2. 以 `.方法` 开头的行是上一行的延续（链式调用不需要括号）。
//! 3. 行尾是二元运算符、下一行又缩进得更深时自动续行；以 `.`、或以缩进更深的 `elif`/`else`/`and`/`or` 开头的行接在上一行后面。
use crate::base::*;
use crate::tr;
use std::rc::Rc;

#[derive(Clone, Copy, PartialEq, Eq, Debug, Hash)]
pub enum BinOp { Add, Sub, Mul, Div, FloorDiv, Rem, Pow, AddW, SubW, MulW, BitAnd, BitOr, BitXor, Shl, Shr }
impl BinOp {
    pub fn text(self) -> &'static str {
        use BinOp::*;
        match self {
            Add => "+", Sub => "-", Mul => "*", Div => "/", FloorDiv => "//", Rem => "%", Pow => "**",
            AddW => "+%", SubW => "-%", MulW => "*%", BitAnd => "&", BitOr => "|", BitXor => "^", Shl => "<<", Shr => ">>",
        }
    }
}

#[derive(Clone, PartialEq, Debug)]
pub enum FPiece {
    Lit(String),
    /// 源文件中的表达式范围、格式说明、`{x=}` 调试形式
    Expr { lo: usize, hi: usize, spec: Option<String>, debug: bool },
}

#[derive(Clone, PartialEq, Debug)]
pub enum T {
    Name(Sym), Int(u128, Option<Sym>), Float(f64, Option<Sym>), Str(Rc<str>), FStr(Rc<Vec<FPiece>>), Char(char),
    Fn, Let, Var, Const, Struct, Enum, Trait, Impl, Import, As, If, Elif, Else, While, For, In, Match, Case,
    Return, Break, Continue, Pass, And, Or, Not, True, False, Own, Mut, Ref, Unsafe, Extern, Raise, Dyn,
    LParen, RParen, LBracket, RBracket, LBrace, RBrace, Comma, Colon, Dot, DotDot, DotDotEq, Arrow, FatArrow,
    Eq, EqEq, Ne, Lt, Le, Gt, Ge, Op(BinOp), OpEq(BinOp), Tilde, Question, Coalesce, Bang, At,
    Newline, Indent, Dedent, Eof,
}
impl T {
    pub fn describe(&self) -> String {
        match self {
            T::Name(n) => format!("`{}`", n),
            T::Int(..) | T::Float(..) => tr!("number", "数字"),
            T::Str(_) | T::FStr(_) => tr!("string", "字符串"),
            T::Char(_) => tr!("character", "字符"),
            T::Newline => tr!("end of line", "行尾"),
            T::Indent => tr!("indented block", "缩进块"),
            T::Dedent => tr!("end of block", "代码块结束"),
            T::Eof => tr!("end of file", "文件结束"),
            t => format!("`{}`", t.text()),
        }
    }
    pub fn text(&self) -> &'static str {
        match self {
            T::Fn => "fn", T::Let => "let", T::Var => "var", T::Const => "const", T::Struct => "struct", T::Enum => "enum",
            T::Trait => "trait", T::Impl => "impl", T::Import => "import", T::As => "as", T::If => "if", T::Elif => "elif",
            T::Else => "else", T::While => "while", T::For => "for", T::In => "in", T::Match => "match", T::Case => "case",
            T::Return => "return", T::Break => "break", T::Continue => "continue", T::Pass => "pass", T::And => "and",
            T::Or => "or", T::Not => "not", T::True => "true", T::False => "false", T::Own => "own", T::Mut => "mut",
            T::Ref => "ref", T::Unsafe => "unsafe", T::Extern => "extern", T::Raise => "raise", T::Dyn => "dyn",
            T::LParen => "(", T::RParen => ")", T::LBracket => "[", T::RBracket => "]", T::LBrace => "{", T::RBrace => "}",
            T::Comma => ",", T::Colon => ":", T::Dot => ".", T::DotDot => "..", T::DotDotEq => "..=", T::Arrow => "->",
            T::FatArrow => "=>", T::Eq => "=", T::EqEq => "==", T::Ne => "!=", T::Lt => "<", T::Le => "<=", T::Gt => ">",
            T::Ge => ">=", T::Op(b) => b.text(), T::OpEq(_) => "op=", T::Tilde => "~", T::Question => "?",
            T::Coalesce => "??", T::Bang => "!", T::At => "@", _ => "",
        }
    }
}
pub const KEYWORDS: &[(&str, T)] = &[
    ("fn", T::Fn), ("let", T::Let), ("var", T::Var), ("const", T::Const), ("struct", T::Struct), ("enum", T::Enum),
    ("trait", T::Trait), ("impl", T::Impl), ("import", T::Import), ("as", T::As), ("if", T::If), ("elif", T::Elif),
    ("else", T::Else), ("while", T::While), ("for", T::For), ("in", T::In), ("match", T::Match), ("case", T::Case),
    ("return", T::Return), ("break", T::Break), ("continue", T::Continue), ("pass", T::Pass), ("and", T::And), ("or", T::Or),
    ("not", T::Not), ("true", T::True), ("false", T::False), ("own", T::Own), ("mut", T::Mut), ("ref", T::Ref),
    ("unsafe", T::Unsafe), ("extern", T::Extern), ("raise", T::Raise), ("dyn", T::Dyn),
];

#[derive(Clone, Debug)]
pub struct Token {
    pub kind: T,
    pub span: Span,
    /// 直接位于括号内（此时逗号属于外层的列表）
    pub nested: bool,
}

#[derive(Clone, Copy, PartialEq, Debug)]
enum Ctx { Block(usize), Bracket(usize) }

pub struct Lexer<'a> {
    file: u32,
    src: &'a str,
    b: &'a [u8],
    pos: usize,
    end: usize,
    ctx: Vec<Ctx>,
    pub toks: Vec<Token>,
    /// 注释（格式化器与文档使用）
    pub comments: Vec<Span>,
    diags: &'a mut Diags,
    /// `|x, y| …` 里第二条竖线的位置
    bar: usize,
}

pub fn is_ident_start(c: char) -> bool { c == '_' || c.is_alphabetic() }
pub fn is_ident_char(c: char) -> bool { c == '_' || c.is_alphanumeric() }

pub fn lex(file: u32, src: &str, diags: &mut Diags) -> (Vec<Token>, Vec<Span>) {
    let mut lx = Lexer { file, src, b: src.as_bytes(), pos: 0, end: src.len(), ctx: vec![Ctx::Block(0)], toks: vec![], comments: vec![], diags, bar: usize::MAX };
    if src.starts_with("#!") {
        while lx.pos < lx.end && lx.b[lx.pos] != b'\n' { lx.pos += 1; }
        lx.comments.push(Span::new(file, 0, lx.pos));
    }
    lx.line_start(true);
    lx.run();
    lx.finish();
    (lx.toks, lx.comments)
}

/// 单引号里的内容改放进双引号：引号要重新转义。f-string 的 `{…}` 里是代码，原样保留
fn requote(body: &str, is_f: bool) -> Option<String> {
    let (mut out, mut depth) = (String::new(), 0);
    let mut it = body.chars().peekable();
    while let Some(c) = it.next() {
        match c {
            '{' | '}' if is_f && depth == 0 && it.peek() == Some(&c) => { it.next(); out.push(c); out.push(c); }
            '{' if is_f => { depth += 1; out.push(c); }
            '}' if is_f => { depth -= 1; if depth < 0 { return None; } out.push(c); }
            _ if depth > 0 => out.push(c),
            '\\' => match it.next() { Some('\'') => out.push('\''), Some(x) => { out.push('\\'); out.push(x); } None => out.push('\\') },
            '"' => out.push_str("\\\""),
            _ => out.push(c),
        }
    }
    (depth == 0).then_some(out)
}

/// 词法分析源文件中的一段（用于 f-string 里的表达式）。
pub fn lex_range(file: u32, src: &str, lo: usize, hi: usize, diags: &mut Diags) -> Vec<Token> {
    let mut lx = Lexer { file, src, b: src.as_bytes(), pos: lo, end: hi, ctx: vec![Ctx::Bracket(lo)], toks: vec![], comments: vec![], diags, bar: usize::MAX };
    lx.run();
    lx.push(T::Eof, hi, hi);
    lx.toks
}

impl<'a> Lexer<'a> {
    fn push(&mut self, kind: T, lo: usize, hi: usize) {
        let nested = matches!(self.ctx.last(), Some(Ctx::Bracket(_)));
        self.toks.push(Token { kind, span: Span::new(self.file, lo, hi), nested });
    }
    fn err(&mut self, lo: usize, hi: usize, code: &'static str, msg: String) {
        self.diags.push(Diag::error(code, Span::new(self.file, lo, hi), msg));
    }
    fn peek(&self, n: usize) -> u8 {
        if self.pos + n < self.end { self.b[self.pos + n] } else { 0 }
    }
    fn char_at(&self, p: usize) -> Option<char> { if p < self.end { self.src[p..].chars().next() } else { None } }

    /// 上一个记号是否说明语句尚未结束（行尾续行）
    fn wants_continuation(&self) -> bool {
        // `T??` 是类型的写法：紧跟在前一个词后面的 `??` 不是运算符
        if let Some(t) = self.toks.last() { if t.kind == T::Coalesce && t.span.lo > 0 && !self.b[t.span.lo as usize - 1].is_ascii_whitespace() { return false; } }
        matches!(self.toks.last().map(|t| &t.kind), Some(
            T::Op(_) | T::And | T::Or | T::Not | T::Eq | T::OpEq(_) | T::EqEq | T::Ne | T::Lt | T::Le | T::Gt | T::Ge
            | T::Comma | T::Coalesce | T::Dot | T::In))
    }

    /// 下一行缩进得更深，才可能是续行。写到一半的 `a +` 不会把后面的语句吃掉
    fn deeper(&self) -> bool {
        let Some(Ctx::Block(cur)) = self.ctx.last().copied() else { return false };
        let next = self.src[self.pos..self.end].lines().find(|l| !matches!(l.trim_start().bytes().next(), None | Some(b'#')));
        next.map_or(false, |l| l.len() - l.trim_start_matches(' ').len() > cur)
    }
    /// 行尾多余的逗号：语句其实已经结束了
    fn stray_comma(&mut self) -> bool {
        let Some(at) = self.toks.last().filter(|t| t.kind == T::Comma).map(|t| t.span) else { return false };
        if self.deeper() { return false; }
        self.toks.pop();
        self.diags.push(Diag::error("E0125", at, tr!("no comma at the end of the line", "行尾不用写逗号")).fix(tr!("remove the comma", "去掉逗号"), at, ""));
        true
    }

    /// 处于行首：处理空行、注释、缩进。
    fn line_start(&mut self, first: bool) {
        loop {
            let ls = self.pos;
            let mut col = 0;
            while self.pos < self.end {
                match self.b[self.pos] {
                    b' ' => { col += 1; self.pos += 1 }
                    b'\t' => {
                        self.err(self.pos, self.pos + 1, "E0001", tr!("tabs are not allowed in indentation, use 4 spaces", "缩进不能用制表符，请用 4 个空格"));
                        col += 4;
                        self.pos += 1
                    }
                    b'\r' => self.pos += 1,
                    _ => break,
                }
            }
            if self.pos >= self.end { return; }
            match self.b[self.pos] {
                b'\n' => { self.pos += 1; continue; }
                b'#' => { self.comment(); if self.pos < self.end { self.pos += 1; } continue; }
                _ => {}
            }
            let _ = ls;
            // 链式调用续行
            if !first && self.b[self.pos] == b'.' && self.char_at(self.pos + 1).map_or(false, is_ident_start) { return; }
            // 缩进更深的 `elif`、`else`、`and`、`or` 接在上一行后面
            let word = |w: &[u8]| self.b[self.pos..self.end].starts_with(w) && !self.b.get(self.pos + w.len()).map_or(false, |c| c.is_ascii_alphanumeric() || *c == b'_');
            let joins = !first && (word(b"elif") || word(b"else") || word(b"and") || word(b"or"));
            if let (true, Some(Ctx::Block(cur))) = (joins, self.ctx.last().copied()) { if col > cur { return; } }
            let at = self.pos;
            if !first && !matches!(self.toks.last().map(|t| &t.kind), None | Some(T::Newline)) { self.push(T::Newline, at, at); }
            let Some(Ctx::Block(cur)) = self.ctx.last().copied() else { return };
            if col > cur {
                self.ctx.push(Ctx::Block(col));
                self.push(T::Indent, at, at);
            } else {
                while let Some(Ctx::Block(n)) = self.ctx.last().copied() {
                    if col >= n {
                        if col > n && !joins {
                            self.err(at - col.min(at), at, "E0002", tr!("indentation does not match any outer block", "缩进与外层任何代码块都对不上"));
                        }
                        break;
                    }
                    self.ctx.pop();
                    self.push(T::Dedent, at, at);
                }
            }
            return;
        }
    }
    fn comment(&mut self) {
        let lo = self.pos;
        while self.pos < self.end && self.b[self.pos] != b'\n' { self.pos += 1; }
        self.comments.push(Span::new(self.file, lo, self.pos));
    }
    fn finish(&mut self) {
        let e = self.end;
        if !matches!(self.toks.last().map(|t| &t.kind), None | Some(T::Newline) | Some(T::Dedent)) { self.push(T::Newline, e, e); }
        if let Some(&Ctx::Bracket(open)) = self.ctx.iter().find(|c| matches!(c, Ctx::Bracket(_))) {
            self.err(open, open + 1, "E0010", tr!("this bracket is never closed", "这个括号没有闭合"));
        }
        while let Some(c) = self.ctx.pop() {
            match c {
                Ctx::Block(0) => {}
                Ctx::Block(_) => self.push(T::Dedent, e, e),
                Ctx::Bracket(_) => {}
            }
        }
        self.push(T::Eof, e, e);
    }

    fn run(&mut self) {
        while self.pos < self.end {
            let lo = self.pos;
            let c = self.b[self.pos];
            match c {
                b' ' | b'\t' | b'\r' => { self.pos += 1; }
                b'#' => self.comment(),
                b'\\' if self.peek(1) == b'\n' => self.pos += 2,
                b'\n' => {
                    self.pos += 1;
                    match self.ctx.last() {
                        Some(Ctx::Bracket(open)) => {
                            let open = *open;
                            // `=>` 后、或 `match x:` 等语句头后换行：在括号里打开一个代码块
                            if self.opens_block() { self.open_block_in_bracket(); }
                            else if self.looks_unclosed() {
                                self.err(open, open + 1, "E0010", tr!("this bracket is never closed", "这个括号没有闭合"));
                                while let Some(Ctx::Bracket(_)) = self.ctx.last() { self.ctx.pop(); }
                                self.line_start(false);
                            }
                        }
                        _ => if self.stray_comma() || !self.wants_continuation() || !self.deeper() { self.line_start(false) },
                    }
                }
                b'"' => self.string(lo, false, false),
                b'\'' => self.char_lit(),
                b'<' if self.peek(1) == b'\'' && self.lifetimes() => {}
                b'0'..=b'9' => self.number(),
                b'r' | b'f' if matches!(self.peek(1), b'"' | b'\'') => { let p = self.b[lo]; self.pos += 1; self.string(lo, p == b'f', p == b'r') }
                _ => {
                    let ch = self.char_at(self.pos).unwrap();
                    if is_ident_start(ch) {
                        while let Some(c) = self.char_at(self.pos) { if is_ident_char(c) { self.pos += c.len_utf8() } else { break } }
                        let s = &self.src[lo..self.pos];
                        let k = KEYWORDS.iter().find(|k| k.0 == s).map(|k| k.1.clone()).unwrap_or_else(|| T::Name(Sym::new(s)));
                        // `.` 之后的关键字当普通名字用（x.match 之类）
                        let k = if matches!(self.toks.last().map(|t| &t.kind), Some(T::Dot)) { T::Name(Sym::new(s)) } else { k };
                        match k { T::Name(_) => match self.habit_word(lo) { Some(Some(k)) => self.push(k, lo, self.pos), Some(None) => {} None => self.push(k, lo, self.pos) }, k => self.push(k, lo, self.pos) }
                    } else {
                        self.punct(ch);
                    }
                }
            }
        }
    }

    /// 括号内的新行以"只能开始语句"的关键字开头：几乎可以肯定前面的括号忘了闭合。
    fn looks_unclosed(&self) -> bool {
        let mut p = self.pos;
        while p < self.end && self.b[p] == b' ' { p += 1; }
        let col = p - self.pos;
        let rest = &self.src[p..self.end];
        let n = rest.find(|c: char| !is_ident_char(c)).unwrap_or(rest.len());
        let word = &rest[..n];
        let base = self.ctx.iter().rev().find_map(|c| if let Ctx::Block(n) = c { Some(*n) } else { None }).unwrap_or(0);
        matches!(word, "let" | "var" | "struct" | "enum" | "trait" | "impl" | "import" | "const" | "while" | "return" | "pass" | "break" | "continue" | "raise")
            || (col <= base && matches!(word, "fn" | "for" | "if" | "match" | "case" | "elif" | "else"))
    }
    /// 括号里的行尾是 `=>`，或者是 `if`/`match`/`for`… 的冒号
    fn opens_block(&self) -> bool {
        let mut it = self.toks.iter().rev().map(|t| &t.kind);
        match it.next() {
            Some(T::FatArrow) => true,
            Some(T::Colon) => {
                let mut depth = 0;
                for k in it {
                    match k {
                        T::RParen | T::RBracket | T::RBrace => depth += 1,
                        T::LParen | T::LBracket | T::LBrace => { if depth == 0 { return false; } depth -= 1; }
                        T::Comma | T::Colon | T::FatArrow if depth == 0 => return false,
                        T::Match | T::If | T::Elif | T::Else | T::For | T::While | T::Unsafe | T::In if depth == 0 => return true,
                        _ => {}
                    }
                }
                false
            }
            _ => false,
        }
    }
    fn open_block_in_bracket(&mut self) {
        // 向前看下一非空行的缩进
        let mut p = self.pos;
        loop {
            let mut col = 0;
            while p < self.end && (self.b[p] == b' ' || self.b[p] == b'\r') { if self.b[p] == b' ' { col += 1; } p += 1; }
            if p >= self.end { return; }
            if self.b[p] == b'\n' { p += 1; continue; }
            if self.b[p] == b'#' {
                self.pos = p; self.comment(); p = (self.pos + 1).min(self.end); continue;
            }
            self.pos = p;
            self.push(T::Newline, p, p);
            self.push(T::Indent, p, p);
            self.ctx.push(Ctx::Block(col));
            return;
        }
    }

    /// 其他语言的写法：给出衡的写法，然后按它继续
    fn habit(&mut self, lo: usize, hi: usize, msg: String, fix: &str) {
        let sp = Span::new(self.file, lo, hi);
        let d = Diag::error("E0125", sp, msg);
        self.diags.push(if fix.is_empty() { d } else { let f = fix.trim(); d.fix(tr!("write `{f}`", "写成 `{f}`"), sp, fix) });
    }
    /// 行首的 `def f`、`class A`：返回应当使用的记号；`Some(None)` 表示去掉这个词
    fn habit_word(&mut self, lo: usize) -> Option<Option<T>> {
        let s = &self.src[lo..self.pos];
        let first = matches!(self.toks.last().map(|t| &t.kind), None | Some(T::Newline | T::Indent | T::Dedent));
        let rest = &self.src[self.pos..self.end];
        let next = rest.trim_start_matches(' ');
        let word = &next[..next.find(|c| !is_ident_char(c)).unwrap_or(next.len())];
        // 后面紧跟着另一个名字，才不是普通的变量
        if !first || next.len() == rest.len() || !word.starts_with(is_ident_start) || matches!(word, "in" | "and" | "or" | "not" | "as" | "if") { return None; }
        let (k, w) = match s {
            "def" | "func" | "function" | "fun" => (T::Fn, "fn"),
            // Python：`class Color(Enum):`
            "class" if next[word.len()..].strip_prefix('(').and_then(|r| r.split(')').next()).map_or(false, |b| b.split(',').any(|b| matches!(b.trim(), "Enum" | "IntEnum" | "StrEnum" | "enum.Enum"))) => (T::Enum, "enum"),
            "class" => (T::Struct, "struct"),
            "interface" | "protocol" => (T::Trait, "trait"),
            "foreach" => (T::For, "for"),
            "elsif" | "elseif" => (T::Elif, "elif"),
            "switch" => (T::Match, "match"),
            "use" | "using" | "require" => (T::Import, "import"),
            "pub" | "public" | "export" | "private" | "static" | "async" if matches!(word, "fn" | "def" | "func" | "function" | "struct" | "class" | "enum" | "trait" | "const" | "let" | "var" | "type") => {
                let msg = match s {
                    "private" => tr!("private names start with `_`", "只在本文件使用的名字以 `_` 开头，不用写 `private`"),
                    "static" => tr!("a method without `self` is already static", "没有 `self` 参数的方法就是静态方法，不用写 `static`"),
                    "async" => tr!("Heng has no async functions; use threads (`std.thread`)", "衡没有异步函数，并发请用线程（`std.thread`）"),
                    s => tr!("names are public by default, no `{s}` needed", "名字默认就是公开的，不用写 `{s}`"),
                };
                let sp = Span::new(self.file, lo, self.pos + rest.len() - next.len());
                self.diags.push(Diag::error("E0125", sp, msg).fix(tr!("remove `{s}`", "去掉 `{s}`"), sp, ""));
                return Some(None);
            }
            _ => return None,
        };
        let s = s.to_string();
        self.habit(lo, self.pos, tr!("Heng has no `{s}`", "衡没有 `{s}`"), w);
        Some(Some(k))
    }
    /// 其他语言的运算符；处理了就返回 true
    fn habit_op(&mut self, lo: usize) -> bool {
        let (a, b, c) = (self.peek(0), self.peek(1), self.peek(2));
        let last = self.toks.last();
        let start = matches!(last.map(|t| &t.kind), None | Some(T::Newline | T::Indent | T::Dedent));
        // 这里应当开始一个新的表达式：竖线只可能是闭包
        let opens = matches!(last.map(|t| &t.kind), Some(T::LParen | T::LBracket | T::Comma | T::Eq | T::Colon | T::FatArrow | T::Return));
        let value = matches!(last.map(|t| &t.kind), Some(T::Name(_) | T::RParen | T::RBracket | T::RBrace | T::Int(..) | T::Float(..) | T::Str(_) | T::True | T::False | T::Question));
        let name = matches!(last.map(|t| (&t.kind, t.span.hi as usize)), Some((T::Name(_), h)) if h == lo);
        let after = |lx: &Self, n: usize| { let r = lx.src[lx.pos + n..lx.end].trim_start_matches(' '); r.is_empty() || r.starts_with(['\n', '\r', ';', ')', '#', '}']) };
        let ident = |lx: &Self, n: usize| lx.char_at(lx.pos + n).map_or(false, is_ident_start);
        let (toks, n, fix): (Vec<T>, usize, &str) = match (a, b) {
            (b'&', b'&') => (vec![T::And], 2, "and"),
            (b'|', b'|') if opens => (vec![T::LParen, T::RParen, T::FatArrow], 2, "() =>"),
            (b'|', b'|') if !start => (vec![T::Or], 2, "or"),
            (b'+', b'+') if value && after(self, 2) => (vec![T::OpEq(BinOp::Add), T::Int(1, None)], 2, " += 1"),
            (b'-', b'-') if value && after(self, 2) => (vec![T::OpEq(BinOp::Sub), T::Int(1, None)], 2, " -= 1"),
            (b'=', b'=') if c == b'=' => (vec![T::EqEq], 3, "=="),
            (b'!', b'=') if c == b'=' => (vec![T::Ne], 3, "!="),
            (b':', b':') if ident(self, 2) && !matches!(self.toks.last().map(|t| &t.kind), Some(T::LBracket)) => (vec![T::Dot], 2, "."),
            (b'-', b'>') if name && ident(self, 2) => (vec![T::Dot], 2, "."),
            (b'!', b'(' | b'[') if name => {
                self.pos += 1;
                self.diags.push(Diag::error("E0125", Span::new(self.file, lo, lo + 1), tr!("Heng has no macros", "衡没有宏")).fix(tr!("call the function directly: remove `!`", "直接调用函数，去掉 `!`"), Span::new(self.file, lo, lo + 1), ""));
                return true;
            }
            (b'/', b'/' | b'*') if start => {
                let hi = if b == b'/' { self.src[lo..self.end].find('\n').map_or(self.end, |i| lo + i) } else { self.src[lo..self.end].find("*/").map_or(self.end, |i| lo + i + 2) };
                self.pos = hi;
                self.habit(lo, lo + 2, tr!("comments start with `#`", "注释以 `#` 开头，每行都要写"), if b == b'/' { "#" } else { "" });
                self.comments.push(Span::new(self.file, lo, hi));
                return true;
            }
            (b'|', _) if lo == self.bar => { self.bar = usize::MAX; self.pos += 1; self.push(T::RParen, lo, lo + 1); self.push(T::FatArrow, lo, lo + 1); return true; }
            (b'|', _) if opens && b != b'=' => {
                let line = self.src[lo + 1..self.end].split('\n').next().unwrap_or("");
                let Some(end) = line.find('|') else { return false };
                let ps = line[..end].trim().to_string();
                self.bar = lo + 1 + end;
                let sp = Span::new(self.file, lo, self.bar + 1);
                let w = if ps.chars().all(is_ident_char) && !ps.is_empty() { format!("{ps} =>") } else { format!("({ps}) =>") };
                self.diags.push(Diag::error("E0125", sp, tr!("closures are written with `=>`", "闭包用 `=>` 书写")).fix(tr!("write `{w} …`", "写成 `{w} …`"), sp, w));
                self.pos += 1;
                self.push(T::LParen, lo, lo + 1);
                return true;
            }
            _ => return false,
        };
        self.pos += n;
        let s = self.src[lo..self.pos].to_string();
        self.habit(lo, self.pos, tr!("Heng has no `{s}` operator", "衡没有 `{s}` 运算符"), fix);
        for k in toks { self.push(k, lo, self.pos); }
        true
    }

    fn punct(&mut self, ch: char) {
        let lo = self.pos;
        if self.habit_op(lo) { return; }
        let (a, b, c) = (self.peek(0), self.peek(1), self.peek(2));
        use BinOp::*;
        let (k, n) = match (a, b, c) {
            (b'(', ..) => (T::LParen, 1), (b')', ..) => (T::RParen, 1),
            (b'[', ..) => (T::LBracket, 1), (b']', ..) => (T::RBracket, 1),
            (b'{', ..) => (T::LBrace, 1), (b'}', ..) => (T::RBrace, 1),
            (b',', ..) => (T::Comma, 1), (b':', ..) => (T::Colon, 1),
            (b'.', b'.', b'=') => (T::DotDotEq, 3), (b'.', b'.', _) => (T::DotDot, 2), (b'.', ..) => (T::Dot, 1),
            (b'-', b'>', _) => (T::Arrow, 2), (b'=', b'>', _) => (T::FatArrow, 2),
            (b'=', b'=', _) => (T::EqEq, 2), (b'=', ..) => (T::Eq, 1),
            (b'!', b'=', _) => (T::Ne, 2), (b'!', ..) => (T::Bang, 1),
            (b'<', b'<', b'=') => (T::OpEq(Shl), 3), (b'<', b'<', _) => (T::Op(Shl), 2), (b'<', b'=', _) => (T::Le, 2), (b'<', ..) => (T::Lt, 1),
            (b'>', b'>', b'=') => (T::OpEq(Shr), 3), (b'>', b'>', _) => (T::Op(Shr), 2), (b'>', b'=', _) => (T::Ge, 2), (b'>', ..) => (T::Gt, 1),
            (b'+', b'%', b'=') => (T::OpEq(AddW), 3), (b'+', b'%', _) => (T::Op(AddW), 2), (b'+', b'=', _) => (T::OpEq(Add), 2), (b'+', ..) => (T::Op(Add), 1),
            (b'-', b'%', b'=') => (T::OpEq(SubW), 3), (b'-', b'%', _) => (T::Op(SubW), 2), (b'-', b'=', _) => (T::OpEq(Sub), 2), (b'-', ..) => (T::Op(Sub), 1),
            (b'*', b'*', b'=') => (T::OpEq(Pow), 3), (b'*', b'*', _) => (T::Op(Pow), 2),
            (b'*', b'%', b'=') => (T::OpEq(MulW), 3), (b'*', b'%', _) => (T::Op(MulW), 2), (b'*', b'=', _) => (T::OpEq(Mul), 2), (b'*', ..) => (T::Op(Mul), 1),
            (b'/', b'/', b'=') => (T::OpEq(FloorDiv), 3), (b'/', b'/', _) => (T::Op(FloorDiv), 2), (b'/', b'=', _) => (T::OpEq(Div), 2), (b'/', ..) => (T::Op(Div), 1),
            (b'%', b'=', _) => (T::OpEq(Rem), 2), (b'%', ..) => (T::Op(Rem), 1),
            (b'&', b'=', _) => (T::OpEq(BitAnd), 2), (b'&', ..) => (T::Op(BitAnd), 1),
            (b'|', b'=', _) => (T::OpEq(BitOr), 2), (b'|', ..) => (T::Op(BitOr), 1),
            (b'^', b'=', _) => (T::OpEq(BitXor), 2), (b'^', ..) => (T::Op(BitXor), 1),
            (b'~', ..) => (T::Tilde, 1), (b'?', b'?', _) => (T::Coalesce, 2), (b'?', ..) => (T::Question, 1), (b'@', ..) => (T::At, 1),
            _ => {
                self.pos += ch.len_utf8();
                if matches!(ch, ';' | '；') && matches!(self.ctx.last(), Some(Ctx::Bracket(b)) if self.b[*b] == b'[') {
                    self.diags.push(Diag::error("E0125", Span::new(self.file, lo, self.pos), tr!("Heng has no `[value; count]`", "衡没有 `[值; 个数]` 的写法"))
                        .help(tr!("repeat a value with `List.filled(count, value)`; the type of a list is `List[T]`", "重复同一个值写成 `List.filled(个数, 值)`，列表类型写成 `List[T]`")));
                    self.push(T::Comma, lo, self.pos);
                    return;
                }
                let hint = match ch { '，' => ",", '：' => ":", '（' => "(", '）' => ")", '“' | '”' => "\"", '；' => "", '。' => ".", '【' => "[", '】' => "]", _ => "" };
                let mut d = Diag::error("E0003", Span::new(self.file, lo, self.pos), tr!("unexpected character `{ch}`", "意外的字符 `{ch}`"));
                if !hint.is_empty() {
                    d = d.fix(tr!("this is a full-width character; did you mean `{hint}`?", "这是全角字符，是不是想写半角的 `{hint}`？"), Span::new(self.file, lo, self.pos), hint);
                } else if ch == ';' || ch == '；' {
                    let end = self.src[self.pos..self.end].trim_start_matches([' ', '\r']);
                    d = if end.is_empty() || end.starts_with(['\n', '#']) { d.fix(tr!("statements end at the end of the line; no semicolon needed", "语句在行尾结束，不需要分号"), Span::new(self.file, lo, self.pos), "") }
                        else { d.help(tr!("write one statement per line", "每条语句单独写一行")) };
                } else if ch == '$' || ch == '`' {
                    d = d.help(tr!("this character has no meaning in Heng", "这个字符在衡里没有含义"));
                }
                self.diags.push(d);
                return;
            }
        };
        self.pos += n;
        match k {
            T::LParen | T::LBracket | T::LBrace => self.ctx.push(Ctx::Bracket(lo)),
            T::RParen | T::RBracket | T::RBrace => {
                // 关闭括号里打开的代码块
                if self.ctx.iter().any(|c| matches!(c, Ctx::Bracket(_))) {
                    let mut first = true;
                    while let Some(Ctx::Block(_)) = self.ctx.last() {
                        if first && !matches!(self.toks.last().map(|t| &t.kind), Some(T::Newline | T::Dedent)) { self.push(T::Newline, lo, lo); }
                        first = false;
                        self.push(T::Dedent, lo, lo);
                        self.ctx.pop();
                    }
                    self.ctx.pop();
                }
            }
            _ => {}
        }
        self.push(k, lo, self.pos);
    }

    fn number(&mut self) {
        let lo = self.pos;
        // `t.0.1`：点号之后只取整数
        let after_dot = matches!(self.toks.last(), Some(t) if t.kind == T::Dot && t.span.hi as usize == lo);
        let digits = |s: &mut Self, radix: u32| -> (u128, bool) {
            let (mut v, mut ovf) = (0u128, false);
            while s.pos < s.end {
                let c = s.b[s.pos];
                if c == b'_' { s.pos += 1; continue; }
                let Some(d) = (c as char).to_digit(radix) else { break };
                match v.checked_mul(radix as u128).and_then(|x| x.checked_add(d as u128)) { Some(x) => v = x, None => ovf = true }
                s.pos += 1;
            }
            (v, ovf)
        };
        let radix = match (self.peek(0), self.peek(1)) { (b'0', b'x') => 16, (b'0', b'b') => 2, (b'0', b'o') => 8, _ => 10 };
        if radix != 10 && !after_dot {
            self.pos += 2;
            let (v, ovf) = digits(self, radix);
            let suf = self.suffix();
            if ovf || v > u64::MAX as u128 { self.err(lo, self.pos, "E0004", tr!("integer literal is too large", "整数字面量过大")); }
            return self.push(T::Int(v, suf), lo, self.pos);
        }
        let (v, ovf) = digits(self, 10);
        let mut is_float = false;
        if !after_dot {
            if self.peek(0) == b'.' && self.peek(1).is_ascii_digit() {
                is_float = true;
                self.pos += 1;
                digits(self, 10);
            }
            if matches!(self.peek(0), b'e' | b'E') && (self.peek(1).is_ascii_digit() || (matches!(self.peek(1), b'+' | b'-') && self.peek(2).is_ascii_digit())) {
                is_float = true;
                self.pos += 2;
                digits(self, 10);
            }
        }
        let text: String = self.src[lo..self.pos].chars().filter(|c| *c != '_').collect();
        let suf = if after_dot { None } else { self.suffix() };
        if is_float || matches!(suf.map(|s| s.as_str()), Some("f32" | "f64" | "float")) {
            self.push(T::Float(text.parse().unwrap_or(0.0), suf), lo, self.pos);
        } else {
            if ovf || v > u64::MAX as u128 { self.err(lo, self.pos, "E0004", tr!("integer literal is too large", "整数字面量过大")); }
            self.push(T::Int(v, suf), lo, self.pos);
        }
    }
    fn suffix(&mut self) -> Option<Sym> {
        let lo = self.pos;
        while let Some(c) = self.char_at(self.pos) { if is_ident_char(c) { self.pos += c.len_utf8() } else { break } }
        if lo == self.pos { return None; }
        let s = &self.src[lo..self.pos];
        if !matches!(s, "i8" | "i16" | "i32" | "i64" | "u8" | "u16" | "u32" | "u64" | "int" | "f32" | "f64" | "float") {
            self.err(lo, self.pos, "E0005", tr!("unknown number suffix `{s}`", "未知的数字后缀 `{s}`"));
            return None;
        }
        Some(Sym::new(s))
    }

    /// 解析一个转义序列（当前位于 `\` 之后），返回字符。
    fn escape(&mut self) -> Option<char> {
        let lo = self.pos - 1;
        let c = self.char_at(self.pos)?;
        self.pos += c.len_utf8();
        Some(match c {
            'n' => '\n', 't' => '\t', 'r' => '\r', '0' => '\0', '\\' => '\\', '"' => '"', '\'' => '\'', '{' => '{', '}' => '}', 'e' => '\x1b',
            'x' => {
                let h = self.src.get(self.pos..self.pos + 2).and_then(|s| u8::from_str_radix(s, 16).ok());
                match h { Some(v) if v < 128 => { self.pos += 2; v as char }
                    _ => { self.err(lo, self.pos, "E0006", tr!("invalid `\\x` escape", "无效的 `\\x` 转义")); '?' } }
            }
            'u' => {
                let rest = &self.src[self.pos..self.end];
                let v = rest.strip_prefix('{').and_then(|r| r.find('}').map(|e| (e, u32::from_str_radix(&r[..e], 16).ok().and_then(char::from_u32))));
                match v { Some((e, Some(ch))) => { self.pos += e + 2; ch }
                    _ => { self.err(lo, self.pos, "E0006", tr!("invalid unicode escape, expected `\\u{{4f60}}`", "无效的 Unicode 转义，应写成 `\\u{{4f60}}`")); '?' } }
            }
            _ => { self.err(lo, self.pos, "E0006", tr!("unknown escape `\\{c}`", "未知的转义 `\\{c}`")); c }
        })
    }

    /// 位于引号上，`lo` 是前缀（`f`、`r`）的位置。单引号的字符串是其他语言的写法：照样读完，只报一个错误
    fn string(&mut self, lo: usize, is_f: bool, raw: bool) {
        let (start, q) = (self.pos, self.b[self.pos]);
        let mut closed = true;
        let triple = self.peek(1) == q && self.peek(2) == q;
        self.pos += if triple { 3 } else { 1 };
        // 三引号：去掉首个换行，以及各行（包括结束引号所在的行）共有的缩进
        let mut dedent = 0;
        if triple {
            if self.peek(0) == b'\r' { self.pos += 1; }
            if let Some(e) = self.src[self.pos..self.end].find(if q == b'"' { "\"\"\"" } else { "'''" }) {
                let lines: Vec<&str> = self.src[self.pos..self.pos + e].split('\n').skip(1).collect();
                let blank = |l: &str| l.trim_end_matches('\r').chars().all(|c| c == ' ');
                let last = lines.len().wrapping_sub(1);
                dedent = lines.iter().enumerate().filter(|(i, l)| *i == last || !blank(l)).map(|(_, l)| l.len() - l.trim_start_matches(' ').len()).min().unwrap_or(0);
                // 第一行紧跟在引号后面：缩进可能是有意的，只有结束引号独占一行时才去掉
                if self.peek(0) != b'\n' && !lines.last().map_or(false, |l| blank(l)) { dedent = 0; }
            }
            if self.peek(0) == b'\n' { self.pos += 1; self.skip_indent(dedent); }
        }
        let mut pieces: Vec<FPiece> = vec![];
        let mut cur = String::new();
        loop {
            if self.pos >= self.end || (!triple && self.b[self.pos] == b'\n') {
                self.err(lo, self.pos, "E0007", tr!("unterminated string", "字符串没有结束"));
                closed = false;
                break;
            }
            let c = self.b[self.pos];
            if c == q {
                if !triple { self.pos += 1; break; }
                if self.peek(1) == q && self.peek(2) == q { self.pos += 3; break; }
                cur.push(q as char); self.pos += 1;
            } else if c == b'\\' && !raw {
                self.pos += 1;
                if self.peek(0) == b'\n' { self.pos += 1; self.skip_indent(dedent); continue; }
                if let Some(ch) = self.escape() { cur.push(ch); }
            } else if is_f && c == b'{' {
                if self.peek(1) == b'{' { cur.push('{'); self.pos += 2; continue; }
                if !cur.is_empty() { pieces.push(FPiece::Lit(std::mem::take(&mut cur))); }
                self.pos += 1;
                if let Some(p) = self.fstr_expr() { pieces.push(p); }
            } else if is_f && c == b'}' {
                if self.peek(1) == b'}' { self.pos += 2; } else {
                    self.err(self.pos, self.pos + 1, "E0008", tr!("single `}}` in f-string; write `}}}}` for a literal brace", "f-string 里单独的 `}}`；要输出花括号请写 `}}}}`"));
                    self.pos += 1;
                }
                cur.push('}');
            } else {
                let ch = self.char_at(self.pos).unwrap();
                self.pos += ch.len_utf8();
                if ch == '\r' { continue; }
                cur.push(ch);
                if ch == '\n' && triple { self.skip_indent(dedent); }
            }
        }
        if q == b'\'' && closed {
            let n = if triple { 3 } else { 1 };
            let (prefix, body) = (&self.src[lo..start], &self.src[start + n..self.pos - n]);
            let sp = Span::new(self.file, lo, self.pos);
            let d = Diag::error("E0009", sp, tr!("strings use double quotes; single quotes hold one character", "字符串用双引号，单引号里只放一个字符"));
            let quotes = body.contains('"');
            let plain = requote(body, is_f);
            self.diags.push(if plain.is_none() && !(triple || raw && quotes) || body.contains("\"\"\"") || body.ends_with('"') && (triple || raw) { let n = if triple { "\"\"\"" } else { "\"" }; d.help(tr!("write `{prefix}{n}…{n}`", "写成 `{prefix}{n}…{n}`")) } else {
                let new = if triple || raw && quotes { format!("{prefix}\"\"\"{body}\"\"\"") } else { format!("{prefix}\"{}\"", plain.unwrap_or_default()) };
                d.fix(if new.contains('\n') { tr!("use `\"\"\"`", "换成 `\"\"\"`") } else { tr!("write `{new}`", "写成 `{new}`") }, sp, new)
            });
        }
        if is_f {
            if !cur.is_empty() { pieces.push(FPiece::Lit(cur)); }
            self.push(T::FStr(Rc::new(pieces)), lo, self.pos);
        } else {
            self.push(T::Str(cur.into()), lo, self.pos);
        }
    }
    fn skip_indent(&mut self, n: usize) {
        for _ in 0..n { if self.peek(0) == b' ' { self.pos += 1; } else { break; } }
    }
    /// 位于 `{` 之后；扫描到配对的 `}`。
    fn fstr_expr(&mut self) -> Option<FPiece> {
        let lo = self.pos;
        let mut depth = 0;
        let mut spec_at = None;
        let mut slashed = false;
        loop {
            if self.pos >= self.end || self.b[self.pos] == b'\n' {
                self.err(lo - 1, self.pos, "E0008", tr!("unterminated `{{` in f-string", "f-string 里的 `{{` 没有配对"));
                return None;
            }
            match self.b[self.pos] {
                // 别的语言里要转义的引号
                b'\\' if self.peek(1) == b'"' => {
                    if !slashed { self.err(self.pos, self.pos + 2, "E0008", tr!("quotes inside `{{…}}` need no backslash", "`{{…}}` 里的引号不用加反斜杠")); }
                    slashed = true;
                    self.pos += 1;
                }
                b'"' => {
                    self.pos += 1;
                    while self.pos < self.end && self.b[self.pos] != b'"' && self.b[self.pos] != b'\n' { if self.b[self.pos] == b'\\' { self.pos += 1; } self.pos += 1; }
                }
                b'\'' => {
                    // 字符字面量
                    self.pos += 1;
                    if self.peek(0) == b'\\' { self.pos += 1; }
                    while self.pos < self.end && self.b[self.pos] != b'\'' && self.b[self.pos] != b'\n' { self.pos += 1; }
                }
                b'(' | b'[' | b'{' => depth += 1,
                b')' | b']' => depth -= 1,
                b'}' if depth > 0 => depth -= 1,
                b'}' => break,
                b':' if depth == 0 => { spec_at = Some(self.pos); break; }
                _ => {}
            }
            self.pos += 1;
        }
        let mut hi = spec_at.unwrap_or(self.pos);
        let mut spec = None;
        if spec_at.is_some() {
            let s = self.pos + 1;
            while self.pos < self.end && self.b[self.pos] != b'}' && self.b[self.pos] != b'\n' { self.pos += 1; }
            spec = Some(self.src[s..self.pos].to_string());
        }
        self.pos += 1;
        if slashed { return None; }
        let t = self.src[lo..hi].trim_end();
        let mut debug = false;
        if t.ends_with('=') && !t.ends_with("==") && !t.ends_with("!=") && !t.ends_with("<=") && !t.ends_with(">=") {
            debug = true;
            hi = lo + t.len() - 1;
        }
        if self.src[lo..hi].trim().is_empty() {
            self.err(lo - 1, self.pos, "E0008", tr!("empty expression in f-string", "f-string 里的表达式为空"));
            return None;
        }
        Some(FPiece::Expr { lo, hi, spec, debug })
    }

    fn char_lit(&mut self) {
        let lo = self.pos;
        // `&'a str`：声明处已经报过错，这里跳过
        if lo > 0 && self.b[lo - 1] == b'&' { if let Some(e) = self.lifetime(lo) { self.pos = e; return; } }
        self.pos += 1;
        let c = match self.char_at(self.pos) {
            Some('\\') => { self.pos += 1; self.escape() }
            Some('\'') | Some('\n') | None => None,
            Some(c) => { self.pos += c.len_utf8(); Some(c) }
        };
        if self.peek(0) == b'\'' && c.is_some() {
            self.pos += 1;
            self.push(T::Char(c.unwrap()), lo, self.pos);
        } else {
            self.pos = lo;
            self.string(lo, false, false);
        }
    }
    /// `at` 处如果是 Rust 的生命周期 `'a`，返回它结束的位置
    fn lifetime(&self, at: usize) -> Option<usize> {
        let s = self.src[at..self.end].strip_prefix('\'')?;
        let n = s.find(|c: char| !(c.is_alphanumeric() || c == '_')).unwrap_or(s.len());
        (n > 0 && !s[n..].starts_with('\'')).then_some(at + 1 + n)
    }
    /// `<'a, 'b>`、`<'a, T>`：衡没有生命周期标注，跳过它们
    fn lifetimes(&mut self) -> bool {
        let lo = self.pos;
        let Some(mut e) = self.lifetime(lo + 1) else { return false };
        let gap = |p: usize| p + self.src[p..self.end].len() - self.src[p..self.end].trim_start_matches(' ').len();
        let mut more = false;
        while self.b.get(gap(e)) == Some(&b',') {
            let p = gap(gap(e) + 1);
            match self.lifetime(p) { Some(x) => e = x, None => { e = p; more = true; break; } }
        }
        let e = if more { e } else if self.b.get(gap(e)) == Some(&b'>') { gap(e) + 1 } else { return false };
        let at = if more { lo + 1 } else { lo };
        let sp = Span::new(self.file, at, e);
        let text = self.src[at..e].trim_end().to_string();
        self.diags.push(Diag::error("E0125", sp, tr!("Heng has no lifetime annotations", "衡没有生命周期标注"))
            .fix(tr!("remove `{text}`", "去掉 `{text}`"), sp, "")
            .help(tr!("when a function returns a borrow, name the parameter it comes from: `-> ref(a) str`", "函数返回借用时，写明来自哪个参数：`-> ref(a) str`")));
        if more { self.push(T::Lt, lo, lo + 1); }
        self.pos = e;
        true
    }
}
