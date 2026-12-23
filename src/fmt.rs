//! 格式化器。
//!
//! 只处理空白：缩进、空格、空行和注释的位置。换行由作者决定，记号永远不增不减。
//! 结果会重新做一次词法分析，与原文逐个记号比较；对不上就不动文件。
use crate::base::*;
use crate::lexer::{lex, BinOp, FPiece, Token, T};
use crate::tr;

#[derive(Clone, Copy, Debug)]
enum Ctx {
    /// 原文的缩进、新的缩进
    Block { orig: usize, ind: usize },
    /// 左括号所在行的新缩进；是不是圆括号
    Bracket { ind: usize, paren: bool },
}
struct Line { ind: usize, code: String, comment: Option<(String, usize)>, blank: usize }

pub fn format(src: &str) -> Result<String, Diags> {
    // 标准库里按类型展开的模板不是完整的源文件
    if src.contains("\n#@expand") { return Ok(src.to_string()); }
    let mut d = Diags::default();
    crate::parser::parse(0, src, &mut d);
    if d.has_errors() { return Err(d); }
    let (toks, comments) = lex(0, src, &mut d);
    let out = Fmt { src, file: SourceFile::new(String::new(), src, false), toks: &toks, lines: vec![], ctx: vec![Ctx::Block { orig: 0, ind: 0 }], real: vec![], inds: vec![0; toks.len()], indent: 0 }.run(&comments);
    let mut d2 = Diags::default();
    let (t2, c2) = lex(0, &out, &mut d2);
    let same = toks.len() == t2.len() && comments.len() == c2.len() && toks.iter().zip(&t2).all(|(a, b)| same(src, &a.kind, &out, &b.kind));
    if !same {
        let at = toks.iter().zip(&t2).find(|(a, b)| !self::same(src, &a.kind, &out, &b.kind)).map_or(Span::default(), |x| x.0.span);
        d2.push(Diag::error("E0000", at, tr!("internal error: formatting would change the meaning here; the file was left alone", "内部错误：格式化会改变这里的含义，文件没有改动")));
        return Err(d2);
    }
    Ok(out)
}
fn same(sa: &str, a: &T, sb: &str, b: &T) -> bool {
    let (T::FStr(x), T::FStr(y)) = (a, b) else { return a == b };
    x.len() == y.len() && x.iter().zip(y.iter()).all(|p| match p {
        (FPiece::Expr { lo, hi, spec, debug }, FPiece::Expr { lo: l2, hi: h2, spec: s2, debug: d2 }) => sa[*lo..*hi] == sb[*l2..*h2] && spec == s2 && debug == d2,
        (x, y) => x == y,
    })
}

struct Fmt<'a> {
    src: &'a str,
    file: SourceFile,
    toks: &'a [Token],
    lines: Vec<Line>,
    ctx: Vec<Ctx>,
    /// 已输出的真实记号（下标）和它是不是语句的第一个记号
    real: Vec<(usize, bool)>,
    /// 每个已输出的记号所在行的缩进
    inds: Vec<usize>,
    /// 当前这一行的缩进
    indent: usize,
}
fn ends_value(t: &T) -> bool { matches!(t, T::Name(_) | T::Int(..) | T::Float(..) | T::Str(_) | T::FStr(_) | T::Char(_) | T::True | T::False | T::RParen | T::RBracket | T::RBrace | T::Question | T::Bang) }
fn is_virtual(t: &T) -> bool { matches!(t, T::Newline | T::Indent | T::Dedent) }

impl<'a> Fmt<'a> {
    fn line_of(&self, off: u32) -> usize { self.file.line_col(off).0 }
    fn col_of(&self, off: u32) -> usize { let (l, c) = self.file.line_col(off); str_width(&self.file.line_text(l)[..c]) }
    fn text(&self, s: Span) -> &'a str { &self.src[s.lo as usize..s.hi as usize] }

    fn run(mut self, comments: &[Span]) -> String {
        let (mut i, mut c, mut prev_end) = (0, 0, 0u32);
        let mut started = false;
        while i < self.toks.len() {
            let from = i;
            while is_virtual(&self.toks[i].kind) { i += 1; }
            let t = &self.toks[i];
            let eof = t.kind == T::Eof;
            let old = self.ctx.clone();
            let (mut opened, mut left, mut stmt) = (false, false, !started);
            for v in &self.toks[from..i] {
                match v.kind {
                    T::Indent => { opened = true; let ind = self.inds[self.header_word(from)] + 4; self.ctx.push(Ctx::Block { orig: self.col_of(t.span.lo), ind }); }
                    T::Dedent => { left = true; self.ctx.pop(); }
                    _ => stmt = true,
                }
            }
            let first = !started || self.line_of(t.span.lo) > self.line_of(prev_end);
            // 这一行的缩进
            let closer = matches!(t.kind, T::RParen | T::RBracket | T::RBrace);
            let mut ind = match *self.ctx.last().unwrap_or(&Ctx::Block { orig: 0, ind: 0 }) {
                Ctx::Block { ind, orig } => {
                    // 比所在代码块更深的 `elif`、`else`：上一行的延续
                    let joined = matches!(t.kind, T::Elif | T::Else) && self.col_of(t.span.lo) > orig;
                    if (stmt || eof) && !joined { ind } else if joined { ind + 4 } else { self.over_block(i).map_or(ind + 4, |w| w + 8) }
                }
                Ctx::Bracket { ind, .. } => if closer || left { ind } else { ind + 4 },
            };
            if eof { ind = 0; }
            while c < comments.len() && comments[c].lo < t.span.lo || eof && c < comments.len() {
                let s = comments[c];
                c += 1;
                let text = tidy(self.text(s));
                if started && self.line_of(s.lo) == self.line_of(prev_end) && !self.lines.is_empty() {
                    let col = self.col_of(s.lo);
                    self.lines.last_mut().unwrap().comment = Some((text, col));
                } else {
                    let blank = self.gap_lines(prev_end, s.lo, started);
                    let col = self.col_of(s.lo);
                    let at = if opened { ind } else if !(stmt || eof) { if closer { ind + 4 } else { ind } } else {
                        // 属于哪一层代码块：看注释原来的缩进
                        let keep = self.ctx.iter().filter(|c| matches!(c, Ctx::Block { .. })).count().max(1);
                        let blocks: Vec<(usize, usize)> = old.iter().filter_map(|c| if let Ctx::Block { orig, ind } = c { Some((*orig, *ind)) } else { None }).collect();
                        blocks.iter().enumerate().rev().find(|(k, b)| k + 1 <= keep || b.0 <= col).map_or(0, |b| b.1 .1)
                    };
                    self.lines.push(Line { ind: at, code: text, comment: None, blank });
                    started = true;
                }
                prev_end = s.hi;
            }
            if eof { break; }
            if first {
                let mut blank = self.gap_lines(prev_end, t.span.lo, started);
                if opened && self.lines.last().map_or(false, |l| !l.code.starts_with('#')) || closer { blank = 0; }
                if !self.lines.is_empty() && !stmt {
                    // 用反斜杠续的行
                    let gap = &self.src[self.last_end()..t.span.lo as usize];
                    if gap.contains("\\\n") || gap.contains("\\\r\n") { self.lines.last_mut().unwrap().code.push_str(" \\"); }
                }
                self.lines.push(Line { ind, code: String::new(), comment: None, blank });
                self.indent = ind;
            }
            self.real.push((i, stmt));
            self.inds[i] = self.indent;
            let sp = !first && self.space();
            let text = self.token_text(t);
            let l = self.lines.last_mut().unwrap();
            if sp { l.code.push(' '); }
            l.code.push_str(&text);
            match t.kind {
                T::LParen | T::LBracket | T::LBrace => self.ctx.push(Ctx::Bracket { ind: self.indent, paren: t.kind == T::LParen }),
                T::RParen | T::RBracket | T::RBrace => { if let Some(Ctx::Bracket { .. }) = self.ctx.last() { self.ctx.pop(); } }
                _ => {}
            }
            prev_end = t.span.hi;
            started = true;
            i += 1;
        }
        self.print()
    }
    fn last_end(&self) -> usize { self.real.last().map_or(0, |r| self.toks[r.0].span.hi as usize) }
    fn gap_lines(&self, a: u32, b: u32, started: bool) -> usize { if !started { 0 } else { (self.line_of(b) - self.line_of(a)).saturating_sub(1) } }
    /// 在第 end 个记号之前结束的语句头，它的关键字是哪个记号；代码块比关键字所在的行深一层
    fn header_word(&self, end: usize) -> usize {
        let mut depth = 0i32;
        for k in (0..end).rev() {
            match self.toks[k].kind {
                T::RParen | T::RBracket | T::RBrace => depth += 1,
                T::LParen | T::LBracket | T::LBrace => { if depth == 0 { return k + 1; } depth -= 1; }
                T::FatArrow | T::Match | T::Case | T::If | T::Elif | T::Else | T::For | T::While | T::Unsafe | T::Fn | T::Struct | T::Enum | T::Trait | T::Impl | T::Extern if depth == 0 => return k,
                T::Newline | T::Indent | T::Dedent if depth == 0 => return k + 1,
                _ => {}
            }
        }
        0
    }
    /// 续行属于一个从前面的行开始、后面带代码块的语句头：要比代码块更深，才不会混在一起
    fn over_block(&self, i: usize) -> Option<usize> {
        let mut depth = 0i32;
        for (k, t) in self.toks[i..].iter().enumerate() {
            match t.kind {
                T::LParen | T::LBracket | T::LBrace => depth += 1,
                T::RParen | T::RBracket | T::RBrace => depth -= 1,
                T::Newline if depth <= 0 => {
                    if !matches!(self.toks.get(i + k + 1).map(|t| &t.kind), Some(T::Indent)) { return None; }
                    let w = self.header_word(i + k);
                    return if w < i { Some(self.inds[w]) } else { None };
                }
                _ => {}
            }
        }
        None
    }
    /// 三引号字符串随所在的行一起移动
    fn token_text(&self, t: &Token) -> String {
        let s = self.text(t.span);
        if !matches!(t.kind, T::Str(_) | T::FStr(_)) || !s.contains('\n') { return s.to_string(); }
        let last = s.rfind('\n').unwrap();
        let tail = &s[last + 1..];
        if tail.trim_start_matches(' ') != "\"\"\"" { return s.to_string(); }
        let old = tail.len() - 3;
        let line = self.file.line_text(self.line_of(t.span.lo));
        let before = line.len() - line.trim_start_matches(' ').len();
        let new = (old + self.indent).saturating_sub(before);
        let mut out = String::new();
        for (k, l) in s.split('\n').enumerate() {
            if k == 0 { out.push_str(l); continue; }
            out.push('\n');
            let lead = l.len() - l.trim_start_matches(' ').len();
            let rest = &l[lead.min(old)..];
            if !rest.trim_end_matches('\r').is_empty() { out.push_str(&" ".repeat(new)); out.push_str(rest); }
        }
        out
    }

    fn kind(&self, back: usize) -> &T { let n = self.real.len(); if back < n { &self.toks[self.real[n - 1 - back].0].kind } else { &T::Eof } }
    /// 倒数第 back 个记号是语句开头的 `assert`、`from`、`test`、`type`
    fn word(&self, back: usize) -> bool {
        let n = self.real.len();
        if back >= n { return false; }
        let (i, stmt) = self.real[n - 1 - back];
        let T::Name(s) = self.toks[i].kind else { return false };
        stmt && matches!(s.as_str(), "assert" | "from" | "test" | "type") && self.toks.get(i + 1).map_or(false, |t| t.span.lo > self.toks[i].span.hi)
    }
    fn value(&self, back: usize) -> bool { ends_value(self.kind(back)) && !self.word(back) }
    /// 倒数第 back 个记号是一元运算符
    fn unary(&self, back: usize) -> bool {
        let n = self.real.len();
        matches!(self.kind(back), T::Op(BinOp::Sub | BinOp::Add | BinOp::Mul) | T::Tilde) && (back + 1 >= n || self.real[n - 1 - back].1 || !self.value(back + 1))
    }
    /// 倒数第 back 个记号是具名实参的 `=`
    fn named(&self, back: usize) -> bool { matches!(self.ctx.last(), Some(Ctx::Bracket { paren: true, .. })) && matches!(self.kind(back + 1), T::Name(_)) && matches!(self.kind(back + 2), T::LParen | T::Comma) }
    /// 最后两个记号之间要不要空格
    fn space(&self) -> bool {
        let n = self.real.len();
        if n < 2 { return false; }
        let (a, b) = (self.kind(1), self.kind(0));
        let had = self.toks[self.real[n - 1].0].span.lo > self.toks[self.real[n - 2].0].span.hi;
        // `* *p` 不能合成 `**`，`T? ?` 不能合成 `??`
        if self.unary(1) { return matches!((a, b), (T::Op(BinOp::Mul), T::Op(BinOp::Mul))); }
        match (a, b) {
            (T::Question, T::Question) => true,
            // `int??` 是类型；后面还有表达式时才是运算符
            (_, T::Coalesce) if !had && self.toks.get(self.real[n - 1].0 + 1).map_or(true, |t| matches!(t.kind, T::Newline | T::Eof | T::Eq | T::RParen | T::RBracket | T::RBrace | T::Comma | T::Colon | T::Dedent)) => false,
            (T::LParen | T::LBracket | T::LBrace | T::Dot | T::At, _) => false,
            (_, T::RParen | T::RBracket | T::RBrace | T::Comma | T::Colon | T::Question | T::Bang | T::Dot) => false,
            (T::DotDot | T::DotDotEq, _) => false,
            (_, T::Eq) => !self.named(0),
            (T::Eq, _) => !self.named(1),
            (_, T::DotDot | T::DotDotEq) => !self.value(1),
            (T::Bang, T::Name(_) | T::LParen) => false,
            (T::Ref | T::Mut, T::LParen) => had,
            (T::Fn, T::LParen) | (T::Fn | T::Impl, T::LBracket) => false,
            (_, T::LParen) => !(self.value(1) && !matches!(a, T::Int(..) | T::Float(..))),
            (_, T::LBracket) => !self.value(1),
            _ => true,
        }
    }

    fn print(self) -> String {
        let mut out = String::with_capacity(self.src.len() + 64);
        let v = &self.lines;
        let width = |l: &Line| l.ind + str_width(l.code.rsplit('\n').next().unwrap());
        // 相邻几行的行尾注释原来对齐的，仍然对齐
        let mut col = vec![0; v.len()];
        let mut i = 0;
        while i < v.len() {
            let mut j = i + 1;
            if let Some((_, c)) = &v[i].comment {
                while j < v.len() && v[j].blank == 0 && v[j].comment.as_ref().map_or(false, |x| x.1 == *c) { j += 1; }
                let w = v[i..j].iter().map(width).max().unwrap() + 2;
                for x in &mut col[i..j] { *x = w; }
            }
            i = j;
        }
        for (i, l) in v.iter().enumerate() {
            for _ in 0..l.blank.min(if l.ind == 0 { 2 } else { 1 }) { out.push('\n'); }
            out.push_str(&" ".repeat(l.ind));
            out.push_str(&l.code);
            if let Some((c, _)) = &l.comment { out.push_str(&" ".repeat(col[i] - width(l))); out.push_str(c); }
            while out.ends_with(' ') { out.pop(); }
            out.push('\n');
        }
        out
    }
}
/// `#说明` → `# 说明`；`#!`、`##`、`#@` 等有特殊含义的不变
fn tidy(s: &str) -> String {
    let s = s.trim_end();
    let n = s.len() - s.trim_start_matches('#').len();
    match s[n..].chars().next() { Some(c) if c.is_alphanumeric() => format!("{} {}", &s[..n], &s[n..]), _ => s.to_string() }
}

#[cfg(test)]
mod tests {
    use super::format;
    #[track_caller]
    fn check(a: &str, b: &str) {
        let r = match format(a) { Ok(r) => r, Err(d) => panic!("{:?}", d.list.iter().map(|d| (&d.msg, d.span)).collect::<Vec<_>>()) };
        assert_eq!(r, b, "\n--- 实际 ---\n{r}\n--- 应为 ---\n{b}");
        assert_eq!(format(&r).ok().unwrap(), r, "再格式化一次结果不同");
    }
    #[test]
    fn spaces() {
        check("fn  f [T:Show] (x:int=1,mut y :T)->int!:\n  return  x+ -1*2 ** 3\n", "fn f[T: Show](x: int = 1, mut y: T) -> int!:\n    return x + -1 * 2 ** 3\n");
        check("let a=[1,2 , 3];".trim_end_matches(';'), "let a = [1, 2, 3]\n");
        check("let b = f( x = 1,y=-2, z = [1] ) [0] . g ?? {\"a\":1}\n", "let b = f(x=1, y=-2, z=[1])[0].g ?? {\"a\": 1}\n");
        check("for i in 0 .. n: xs [ i ]+=*p\n", "for i in 0..n: xs[i] += *p\n");
        check("assert (a,b)==(1,2)\nassert -x>0,\"m\"\n", "assert (a, b) == (1, 2)\nassert -x > 0, \"m\"\n");
        check("let f:fn (int,mut  T)->ref(a) str = own ( a,b )=>a\n", "let f: fn(int, mut T) -> ref(a) str = own (a, b) => a\n");
        check("match x:\n case ..=3|-1: a\n case Some( (a,b) ) if not a: b\n", "match x:\n    case ..=3 | -1: a\n    case Some((a, b)) if not a: b\n");
        check("let x: int?? = * *p\n".replace("??", "? ?").as_str(), "let x: int? ? = * *p\n");
        check("let x: int??=a??b\nstruct A:\n  x: List[int??]\n  y: int??\n  z: int\n", "let x: int?? = a ?? b\nstruct A:\n    x: List[int??]\n    y: int??\n    z: int\n");
    }
    #[test]
    fn layout() {
        check("fn f():\n  # 说明\n\n\n  a\n\n\n\n  b   # 甲\n  cc  # 乙\n#尾\n\n\n\n\ng()", "fn f():\n    # 说明\n\n    a\n\n    b   # 甲\n    cc  # 乙\n# 尾\n\n\ng()\n");
        check("if a:\n   b\n   # 里\n# 外\nelse:\n   c\n   # 末\n", "if a:\n    b\n    # 里\n# 外\nelse:\n    c\n    # 末\n");
        check("foo(a,\n  b,\n    c\n  )\nxs.iter()\n .map(x=>\n   y\n   z)\n .collect()\n", "foo(a,\n    b,\n    c\n)\nxs.iter()\n    .map(x =>\n        y\n        z)\n    .collect()\n");
        check("if a and\n  b:\n  c\nlet s = \"\"\"\n  x\n    y\n  \"\"\"\n", "if a and\n        b:\n    c\nlet s = \"\"\"\n  x\n    y\n  \"\"\"\n");
        check("fn f():\n  let s = \"\"\"\n    x\n\n      y\n    \"\"\"\n  s\n", "fn f():\n    let s = \"\"\"\n      x\n\n        y\n      \"\"\"\n    s\n");
        check("let b = if a: 1\n  elif let Some(n) = c:\n     n\n     m\n  else: 2\nlet c =\n  if a:\n   1\n  else:\n   2\nlet d = 1 +\n  match x:\n   case _: 3\n", "let b = if a: 1\n    elif let Some(n) = c:\n        n\n        m\n    else: 2\nlet c =\n    if a:\n        1\n    else:\n        2\nlet d = 1 +\n    match x:\n        case _: 3\n");
        check("t(x =>\n  a\n , 3)\nr(own () => if a:\n  b)\nfn f(\n  a: int,\n  ) -> int:\n  a\n", "t(x =>\n    a\n, 3)\nr(own () => if a:\n    b)\nfn f(\n    a: int,\n) -> int:\n    a\n");
        check("let x = 1 + \\\n 2\n", "let x = 1 + \\\n    2\n");
    }
}
