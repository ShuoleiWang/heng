//! 递归下降语法分析，带语句级错误恢复（IDE 需要在代码不完整时也能给出树）。
use crate::ast::*;
use crate::base::*;
use crate::lexer::{lex_range, FPiece, Token, T};
use crate::tr;
use std::cell::Cell;
use std::rc::Rc;

thread_local! { static NEXT_ID: Cell<NodeId> = const { Cell::new(1) }; }
/// 语言服务器长时间运行时，编号快用完就从头再来
pub fn ids_used() -> NodeId { NEXT_ID.with(|c| c.get()) }
pub fn reset_ids() { NEXT_ID.with(|c| c.set(1)); }
pub fn fresh_id() -> NodeId { NEXT_ID.with(|c| { let v = c.get(); c.set(v + 1); v }) }
fn fresh_ids(n: usize) -> Vec<NodeId> { (0..n).map(|_| fresh_id()).collect() }

type P<X> = Result<X, ()>;

pub struct Parser<'a> {
    toks: Vec<Token>,
    pos: usize,
    /// 这个位置前面有一个虚拟的行尾
    virt: usize,
    /// 当前语句的第一个记号
    begin: usize,
    /// 这条语句剩下的部分已经报过错，直接跳过
    skip: bool,
    /// 正在解析 `as` 后面的类型
    cast: bool,
    /// 正在解析 `let`、`for`、闭包参数里的模式：单个名字都是新变量，大写开头的也是
    binding: bool,
    file: u32,
    src: &'a str,
    diags: &'a mut Diags,
}

pub fn parse(file: u32, src: &str, diags: &mut Diags) -> Module {
    let (toks, _) = crate::lexer::lex(file, src, diags);
    Parser { toks, pos: 0, virt: usize::MAX, begin: 0, skip: false, cast: false, binding: false, file, src, diags }.module()
}
/// 解析一段函数体（自动派生用）
pub fn parse_block_text(file: u32, src: &str, diags: &mut Diags) -> Block {
    let (toks, _) = crate::lexer::lex(file, src, diags);
    let mut p = Parser { toks, pos: 0, virt: usize::MAX, begin: 0, skip: false, cast: false, binding: false, file, src, diags };
    let mut stmts = vec![];
    while !p.at(&T::Eof) { p.stmt_into(&mut stmts); }
    Block { stmts, span: Span::default() }
}
/// 解析单独一个表达式（调试器、交互式求值）
pub fn parse_expr_text(src: &str, diags: &mut Diags) -> Option<Expr> {
    let (toks, _) = crate::lexer::lex(0, src, diags);
    let mut p = Parser { toks, pos: 0, virt: usize::MAX, begin: 0, skip: false, cast: false, binding: false, file: 0, src, diags };
    let e = p.expr().ok()?;
    while p.eat(&T::Newline) {}
    if !p.at(&T::Eof) { let _: P<()> = p.unexpected(tr!("the end of the expression", "表达式到此结束")); return None; }
    Some(e)
}

fn mk(span: Span, kind: ExprKind) -> Expr { Expr { id: fresh_id(), span, kind } }
pub fn is_upper(s: &str) -> bool { s.trim_start_matches('_').chars().next().map_or(false, |c| c.is_uppercase()) }

/// 说明可以写两种语言：以 `zh: ` 或 `en: ` 开头的一行起是那种语言的，前面的是默认的。没有用户要的语言时给默认的
fn in_language(doc: &[&str]) -> Option<Rc<str>> {
    let marked = |l: &str| l.starts_with("zh: ") || l.starts_with("en: ");
    let want = if crate::base::lang_zh() { "zh: " } else { "en: " };
    let from = doc.iter().position(|l| l.starts_with(want)).unwrap_or(0);
    let to = (from + 1..doc.len()).find(|i| marked(doc[*i])).unwrap_or(doc.len());
    let mut v = doc.get(from..to)?.to_vec();
    if marked(v.first()?) { v[0] = &v[0][4..]; }
    let s = v.join("\n");
    (!s.trim().is_empty()).then(|| s.trim_end().into())
}

impl<'a> Parser<'a> {
    fn peek(&self) -> &T { if self.virt == self.pos { &T::Newline } else { &self.toks[self.pos].kind } }
    fn peek_at(&self, n: usize) -> &T { &self.toks[(self.pos + n).min(self.toks.len() - 1)].kind }
    fn span(&self) -> Span { self.toks[self.pos].span }
    fn prev_span(&self) -> Span { if self.pos == 0 { self.span() } else { self.toks[self.pos - 1].span } }
    fn at(&self, t: &T) -> bool { self.peek() == t }
    /// 当前记号是否直接在括号里：是的话，逗号属于外层列表
    fn nested(&self) -> bool { self.toks[self.pos].nested }
    fn bump(&mut self) -> Token {
        if self.virt == self.pos { self.virt = usize::MAX; return Token { kind: T::Newline, ..self.toks[self.pos].clone() }; }
        let t = self.toks[self.pos].clone(); if self.pos + 1 < self.toks.len() { self.pos += 1; }
        t
    }
    /// 缩进的代码块刚结束：语句到此为止，下一行的 `(`、`-` 等不会接上来
    fn end_block(&mut self) {
        if self.pos > 0 && self.toks[self.pos - 1].kind == T::Dedent && !matches!(self.toks[self.pos].kind, T::RParen | T::RBracket | T::RBrace | T::Comma | T::Newline | T::Eof | T::Dedent | T::Else | T::Elif) { self.virt = self.pos; }
    }
    fn eat(&mut self, t: &T) -> bool { if self.at(t) { self.bump(); true } else { false } }
    fn at_word(&self, w: &str) -> bool { matches!(self.peek(), T::Name(n) if n.as_str() == w) }

    /// 看起来像其他语言的写法时，给出衡的写法
    fn habit(&self) -> Option<Diag> {
        let sp = self.span();
        let e = |sp: Span, msg: String| Diag::error("E0125", sp, msg);
        let cond = || tr!("write `if condition: a else: b`", "写成 `if 条件: 甲 else: 乙`");
        let line = &self.toks[self.begin.min(self.pos)..self.pos];
        let prev = line.last()?;
        let header = matches!(line[0].kind, T::Fn | T::If | T::Elif | T::Else | T::While | T::For | T::Match | T::Struct | T::Enum | T::Trait | T::Impl | T::Unsafe) && !line.iter().any(|t| t.kind == T::Colon && !t.nested);
        Some(match (&prev.kind, self.peek()) {
            (T::Question, _) if self.starts_expr() => e(prev.span, tr!("Heng has no `? :` operator", "衡没有 `? :` 运算符")).help(cond()),
            (_, T::If) => e(sp, tr!("the condition comes first", "条件要写在前面")).help(cond()),
            (_, T::LBrace) if header => Diag::error("E0101", sp, tr!("blocks are written with `:` and indentation, not braces", "代码块用 `:` 加缩进书写，不用花括号")),
            (T::Name(n), T::LBrace) if is_upper(n) => e(sp, tr!("a struct is created like a function call", "创建结构体就像调用函数")).help(tr!("write `{n}(field=value)`", "写成 `{n}(字段=值)`")),
            (T::Name(n), T::Name(_)) if n.as_str() == "new" => e(prev.span, tr!("Heng has no `new`", "衡没有 `new`")).fix(tr!("call the type directly", "直接调用类型"), Span { hi: sp.lo, ..prev.span }, ""),
            (T::Name(n), T::Name(p)) if n.as_str() == "lambda" => e(prev.span, tr!("Heng has no `lambda`", "衡没有 `lambda`")).help(tr!("write `{p} => …`", "写成 `{p} => …`")),
            (T::Name(n), T::Colon) if self.toks[self.pos].nested && line.len() > 1 && matches!(line[line.len() - 2].kind, T::LParen | T::Comma) => e(sp, tr!("named arguments are written with `=`", "具名参数用 `=` 书写")).fix(tr!("write `{n}=…`", "写成 `{n}=…`"), Span { hi: self.toks[self.pos + 1].span.lo, ..sp }, "="),
            (T::Name(n), T::Str(_) | T::FStr(_)) if line.len() == 1 => e(prev.span, tr!("calls need parentheses", "调用函数要写括号")).help(tr!("write `{n}(…)`", "写成 `{n}(…)`")),
            (_, T::Name(n)) if n.as_str() == "then" => { let hi = if self.peek_at(1) == &T::Colon { self.toks[self.pos + 1].span.hi } else { sp.hi }; e(sp, tr!("Heng has no `then`", "衡没有 `then`")).fix(tr!("write `:`", "写成 `:`"), Span { lo: prev.span.hi, hi, ..sp }, ":") }
            _ => return None,
        })
    }
    fn unexpected<X>(&mut self, what: String) -> P<X> {
        if let Some(d) = self.habit() { self.diags.push(d); return Err(()); }
        let got = self.peek().describe();
        // 行尾错误指向上一个记号的末尾更直观
        let sp = if matches!(self.peek(), T::Newline | T::Eof | T::Dedent) { let p = self.prev_span(); Span { lo: p.hi, hi: p.hi, ..p } } else { self.span() };
        self.diags.push(Diag::error("E0100", sp, tr!("expected {what}, found {got}", "此处应为{what}，却遇到{got}")));
        Err(())
    }
    fn expect(&mut self, t: T) -> P<Span> {
        if self.at(&t) { return Ok(self.bump().span); }
        // 常见笔误：漏写冒号
        if t == T::Colon && matches!(self.peek(), T::Newline) {
            let p = self.prev_span().end();
            self.diags.push(Diag::error("E0101", p, tr!("missing `:` before the block", "代码块前缺少 `:`")).fix(tr!("add `:`", "补上 `:`"), p, ":"));
            return Ok(p);
        }
        if t == T::Colon && self.at_word("then") {
            let d = self.habit().unwrap_or_else(|| Diag::error("E0101", self.span(), tr!("missing `:` before the block", "代码块前缺少 `:`")));
            self.diags.push(d);
            let sp = self.bump().span;
            self.eat(&T::Colon);
            return Ok(sp);
        }
        if t == T::Colon && self.at(&T::LBrace) {
            self.diags.push(Diag::error("E0101", self.span(), tr!("blocks are written with `:` and indentation, not braces", "代码块用 `:` 加缩进书写，不用花括号")));
            return Err(());
        }
        // 已经说过这个括号没有闭合了
        if matches!(t, T::RParen | T::RBracket | T::RBrace) {
            let (lo, hi) = (self.toks[self.begin.min(self.pos)].span.lo, self.span().lo);
            if self.diags.list.iter().any(|d| d.code == "E0010" && d.span.file == self.file && d.span.lo >= lo && d.span.lo <= hi) { return Err(()); }
        }
        self.unexpected(format!("`{}`", t.text()))
    }
    fn ident(&mut self) -> P<Ident> {
        if let T::Name(n) = *self.peek() { let span = self.bump().span; return Ok(Ident { name: n, span }); }
        if crate::lexer::KEYWORDS.iter().any(|k| &k.1 == self.peek()) {
            let k = self.peek().text();
            self.diags.push(Diag::error("E0102", self.span(), tr!("`{k}` is a keyword and cannot be used as a name", "`{k}` 是关键字，不能用作名字")));
            let span = self.bump().span;
            return Ok(Ident { name: Sym::new(k), span });
        }
        self.unexpected(tr!("a name", "名字"))
    }
    fn newline(&mut self) -> P<()> {
        if self.eat(&T::Newline) || self.at(&T::Eof) || self.at(&T::Dedent) { return Ok(()); }
        if self.pos > 0 && matches!(self.toks[self.pos - 1].kind, T::Dedent | T::Newline) { return Ok(()); }
        self.unexpected(tr!("end of line", "行尾"))
    }
    /// 出错后跳到下一条语句
    fn sync(&mut self) {
        let mut depth = 0;
        loop {
            match self.peek() {
                T::Eof => return,
                T::Indent => { depth += 1; self.bump(); }
                T::Dedent => { if depth == 0 { return; } depth -= 1; self.bump(); if depth == 0 { return; } }
                T::Newline => { self.bump(); if depth == 0 && !self.at(&T::Indent) { return; } }
                _ => { self.bump(); }
            }
        }
    }
    fn doc_above(&self, off: u32) -> Option<Rc<str>> {
        let head = &self.src[..off as usize];
        let head = &head[..head.rfind('\n').map_or(0, |i| i + 1)];
        let mut out: Vec<&str> = vec![];
        for l in head.lines().rev() {
            let t = l.trim();
            if let Some(d) = t.strip_prefix("##") { out.push(d.strip_prefix(' ').unwrap_or(d)); }
            else if t.starts_with('@') { continue }
            else { break }
        }
        out.reverse();
        in_language(&out)
    }

    // ------------------------------------------------------------ 模块与条目

    fn module(&mut self) -> Module {
        let mut m = Module::default();
        // 文件开头的 `##` 说明整个模块；紧挨着某个声明时则属于那个声明
        let mut doc = vec![];
        let mut next = "";
        for l in self.src.lines() {
            if let Some(d) = l.strip_prefix("##") { doc.push(d.strip_prefix(' ').unwrap_or(d)); }
            else if doc.is_empty() && (l.trim().is_empty() || l.starts_with("#!/")) { continue }
            else { next = l; break }
        }
        let item = ["fn ", "struct ", "enum ", "trait ", "const ", "type ", "extern ", "unsafe ", "impl", "test ", "@"].iter().any(|k| next.starts_with(k));
        if !item { m.doc = in_language(&doc); }
        while !self.at(&T::Eof) {
            let start = self.pos;
            self.begin = start;
            match self.item() {
                Ok(Some(it)) => m.items.push(it),
                Ok(None) => {
                    if self.at(&T::Indent) {
                        self.diags.push(Diag::error("E0103", self.span(), tr!("unexpected indentation", "意外的缩进")));
                        self.bump();
                        continue;
                    }
                    if self.eat(&T::Dedent) || self.eat(&T::Newline) { continue; }
                    self.stmt_into(&mut m.script.stmts);
                }
                Err(()) => { let lo = self.toks[start].span; self.give_up(lo); }
            }
            if self.pos == start { self.bump(); }
        }
        if let (Some(a), Some(b)) = (m.script.stmts.first(), m.script.stmts.last()) { m.script.span = a.span.to(b.span); }
        nest_let_else(&mut m.script.stmts);
        m
    }

    fn item(&mut self) -> P<Option<Item>> {
        let lo = self.span();
        let mut attrs = vec![];
        while self.at(&T::At) {
            self.bump();
            let name = self.ident()?;
            let mut arg = None;
            if self.eat(&T::LParen) {
                if let T::Str(s) = self.peek().clone() { self.bump(); arg = Some(s); }
                self.expect(T::RParen)?;
            }
            attrs.push(Attr { name, arg });
            self.eat(&T::Newline);
        }
        let doc = self.doc_above(lo.lo);
        Ok(Some(match self.peek().clone() {
            // `fn(` 是函数类型/表达式，不是条目
            T::Fn | T::Extern | T::Unsafe if !matches!(self.peek_at(1), T::Colon | T::LParen) => Item::Fn(Rc::new(self.fn_decl(attrs, doc)?)),
            T::Struct => Item::Struct(Rc::new(self.struct_decl(attrs, doc)?)),
            T::Enum => Item::Enum(Rc::new(self.enum_decl(attrs, doc)?)),
            T::Trait => Item::Trait(Rc::new(self.trait_decl(attrs, doc)?)),
            T::Impl => Item::Impl(Rc::new(self.impl_decl()?)),
            T::Const => {
                self.bump();
                let name = self.ident()?;
                let ty = if self.eat(&T::Colon) { Some(self.ty()?) } else { None };
                self.expect(T::Eq)?;
                let value = self.expr()?;
                let span = lo.to(self.prev_span());
                self.newline()?;
                Item::Const(Rc::new(ConstDecl { name, span, ty, value, doc }))
            }
            T::Import => {
                self.bump();
                let path = self.module_path()?;
                let alias = if self.eat(&T::As) { Some(self.ident()?) } else { None };
                let span = lo.to(self.prev_span());
                if self.at(&T::Comma) {
                    // `import a, b`：把逗号当成下一行的 `import`
                    let sp = Span { hi: self.toks[self.pos + 1].span.lo, ..self.span() };
                    self.diags.push(Diag::error("E0125", sp, tr!("import one module per line", "一行只导入一个模块")).fix(tr!("split into two lines", "分成两行"), sp, "\nimport "));
                    self.toks[self.pos].kind = T::Import;
                } else { self.newline()?; }
                Item::Import(ImportDecl { span, path, kind: ImportKind::Module(alias) })
            }
            T::Name(n) if n.as_str() == "from" && matches!(self.peek_at(1), T::Name(_) | T::Enum) => {
                self.bump();
                let path = self.module_path()?;
                self.expect(T::Import)?;
                let paren = self.eat(&T::LParen);
                let mut names = vec![];
                loop {
                    if paren && self.at(&T::RParen) { break; }
                    let n = self.ident()?;
                    let a = if self.eat(&T::As) { Some(self.ident()?) } else { None };
                    names.push((n, a));
                    if !self.eat(&T::Comma) { break; }
                }
                if paren { self.expect(T::RParen)?; }
                let span = lo.to(self.prev_span());
                self.newline()?;
                Item::Import(ImportDecl { span, path, kind: ImportKind::Names(names) })
            }
            T::Name(n) if n.as_str() == "type" && matches!(self.peek_at(1), T::Name(_)) => {
                self.bump();
                let name = self.ident()?;
                let generics = self.generics()?;
                self.expect(T::Eq)?;
                let ty = self.ty()?;
                let span = lo.to(self.prev_span());
                self.newline()?;
                Item::Alias(Rc::new(AliasDecl { name, span, generics, ty }))
            }
            T::Name(n) if n.as_str() == "test" && matches!(self.peek_at(1), T::Str(_)) => {
                let kw = self.bump().span;
                let T::Str(name) = self.bump().kind else { unreachable!() };
                let body = self.block()?;
                let span = lo.to(self.prev_span());
                let id = Ident { name: Sym::new(&format!("test {:?}", &*name)), span: kw };
                Item::Test(Rc::new(FnDecl { name: id, span, generics: vec![], self_param: None, params: vec![], ret: None, body: Some(body), attrs, is_unsafe: false, is_extern: false, wheres: vec![], doc: None }), name)
            }
            _ => {
                if let Some(a) = attrs.first() {
                    self.diags.push(Diag::error("E0104", a.name.span, tr!("attribute must be followed by a declaration", "属性后面必须跟一个声明")));
                }
                return Ok(None);
            }
        }))
    }

    fn dotted(&mut self) -> P<Vec<Ident>> {
        let mut v = vec![self.ident()?];
        while self.eat(&T::Dot) { v.push(self.ident()?); }
        Ok(v)
    }
    /// Python 有叫 `enum` 的模块；它在衡里是关键字，当作名字读进来，后面会说明不需要它
    fn module_path(&mut self) -> P<Vec<Ident>> {
        if self.at(&T::Enum) { let span = self.bump().span; return Ok(vec![Ident { name: Sym::new("enum"), span }]); }
        self.dotted()
    }
    fn generics(&mut self) -> P<Vec<GenericParam>> {
        let mut v = vec![];
        self.generic_list(|p| {
            let name = p.ident()?;
            let mut bounds = vec![];
            if p.eat(&T::Colon) {
                loop { bounds.push(p.ty()?); if !p.eat(&T::Op(BinOp::Add)) { break; } }
            }
            v.push(GenericParam { name, bounds });
            Ok(())
        })?;
        Ok(v)
    }
    /// 方括号里的类型参数。其他语言的 `<…>` 也认得，报一个错误后照常解析
    fn generic_list(&mut self, mut each: impl FnMut(&mut Self) -> P<()>) -> P<()> {
        let (lo, angle) = (self.span(), self.at(&T::Lt));
        if !self.eat(&T::LBracket) && !self.eat(&T::Lt) { return Ok(()); }
        while !self.at(&T::RBracket) && !self.at(&T::Gt) { each(self)?; if !self.eat(&T::Comma) { break; } }
        let hi = self.span();
        self.expect(if angle { T::Gt } else { T::RBracket })?;
        if angle {
            let text = self.src[lo.hi as usize..hi.lo as usize].to_string();
            self.diags.push(Diag::error("E0125", lo.to(hi), tr!("type parameters go in square brackets", "类型参数写在方括号里")).fix_all(tr!("write `[{text}]`", "写成 `[{text}]`"), vec![(lo, "[".into()), (hi, "]".into())]));
        }
        Ok(())
    }

    fn fn_decl(&mut self, mut attrs: Vec<Attr>, doc: Option<Rc<str>>) -> P<FnDecl> {
        let lo = self.span();
        while self.at(&T::At) {
            self.bump();
            let name = self.ident()?;
            let mut arg = None;
            if self.eat(&T::LParen) { if let T::Str(s) = self.peek().clone() { self.bump(); arg = Some(s); } self.expect(T::RParen)?; }
            attrs.push(Attr { name, arg });
            self.eat(&T::Newline);
        }
        let is_unsafe = self.eat(&T::Unsafe);
        let is_extern = self.eat(&T::Extern);
        self.expect(T::Fn)?;
        let name = self.ident()?;
        let special = Self::dunder(&name.name);
        if let Some(h) = &special {
            let n = name.name;
            self.diags.push(Diag::error("E0125", name.span, tr!("Heng has no special methods like `{n}`", "衡没有 `{n}` 这样的特殊方法")).help(h.clone()));
        }
        let generics = self.generics()?;
        self.expect(T::LParen)?;
        let mut self_param = None;
        let mut params: Vec<Param> = vec![];
        while !self.at(&T::RParen) {
            let ps = self.span();
            let mut mode = if self.eat(&T::Mut) { Mode::Mut } else if self.eat(&T::Own) { Mode::Own } else { Mode::Ref };
            if self.at(&T::Ref) || self.at(&T::Op(BinOp::BitAnd)) {
                let sp = self.bump().span;
                self.diags.push(Diag::error("E0105", sp, tr!("parameters are borrowed by default", "参数默认就是借用")).fix(tr!("just write the name", "直接写名字"), Span { hi: self.span().lo, ..sp }, ""));
                if self.eat(&T::Mut) { mode = Mode::Mut; }
            }
            let mut name = self.ident()?;
            if let (T::Name(_), T::Comma | T::RParen | T::Eq) = (self.peek(), self.peek_at(1)) {
                let ty;
                (name, ty) = self.two_words(name)?;
                let default = if self.eat(&T::Eq) { Some(self.expr()?) } else { None };
                params.push(Param { mode, name, ty, default });
                if !self.eat(&T::Comma) { break; }
                continue;
            }
            if name.name.as_str() == "self" && params.is_empty() && self_param.is_none() && !self.at(&T::Colon) {
                self_param = Some((mode, ps.to(name.span)));
            } else {
                if !self.at(&T::Colon) {
                    let n = name.name;
                    if special.is_none() { self.diags.push(Diag::error("E0106", name.span, tr!("parameter `{n}` needs a type", "参数 `{n}` 需要写类型"))
                        .help(tr!("function signatures are contracts: write `{n}: Type`", "函数签名是契约，要写成 `{n}: 类型`"))); }
                    let ty = TypeExpr { span: name.span, kind: TyKindX::Error };
                    let default = if self.eat(&T::Eq) { Some(self.expr()?) } else { None };
                    params.push(Param { mode, name, ty, default });
                } else {
                    self.bump();
                    // 其他语言的写法：`x: &T`、`x: &mut T`
                    if self.at(&T::Op(BinOp::BitAnd)) {
                        let amp = self.bump().span;
                        let change = self.eat(&T::Mut);
                        let amp = Span { hi: self.span().lo, ..amp };
                        let n = name.name;
                        let d = Diag::error("E0105", amp, tr!("parameters are borrowed by default", "参数默认就是借用"));
                        self.diags.push(if change { mode = Mode::Mut; d.fix_all(tr!("write `mut {n}: …`", "写成 `mut {n}: …`"), vec![(ps.start(), "mut ".into()), (amp, String::new())]) } else { d.fix(tr!("remove `&`", "去掉 `&`"), amp, "") });
                    }
                    let ty = self.ty()?;
                    let default = if self.eat(&T::Eq) { Some(self.expr()?) } else { None };
                    params.push(Param { mode, name, ty, default });
                }
            }
            if !self.eat(&T::Comma) { break; }
        }
        self.expect(T::RParen)?;
        let ret = if self.eat(&T::Arrow) { Some(self.ty()?) } else { None };
        let mut wheres = vec![];
        if self.at_word("where") {
            self.bump();
            loop {
                let t = self.ty()?;
                self.expect(T::Colon)?;
                let mut b = vec![];
                loop { b.push(self.ty()?); if !self.eat(&T::Op(BinOp::Add)) { break; } }
                wheres.push((t, b));
                if !self.eat(&T::Comma) { break; }
            }
        }
        let sig_end = self.prev_span();
        let body = if self.at(&T::Colon) { Some(self.block()?) }
            else if self.at(&T::Newline) && self.peek_at(1) == &T::Indent { let _ = self.expect(T::Colon); Some(self.block_body()?) }
            else { self.newline()?; None };
        let span = if body.is_some() { lo.to(self.prev_span()) } else { lo.to(sig_end) };
        // 已经说明了该怎么写，里面的内容不再逐条报错
        if special.is_some() { self.diags.mark_broken(span); }
        Ok(FnDecl { name, span, generics, self_param, params, ret, body, attrs, is_unsafe, is_extern, wheres, doc })
    }

    /// 解析 `: 换行 缩进 成员* 回退`，对每个成员调用 f
    fn members(&mut self, mut f: impl FnMut(&mut Self) -> P<()>) -> P<()> {
        self.expect(T::Colon)?;
        if !self.at(&T::Newline) {
            if self.eat(&T::Pass) { return self.newline(); }
            f(self)?;
            return self.newline();
        }
        self.bump();
        if !self.eat(&T::Indent) { return self.unexpected(tr!("an indented block", "缩进的代码块")); }
        while !self.at(&T::Dedent) && !self.at(&T::Eof) {
            let start = self.pos;
            if self.eat(&T::Pass) { let _ = self.newline(); continue; }
            if self.eat(&T::Newline) { continue; }
            if let T::Str(_) = self.peek() { self.bump(); let _ = self.newline(); continue; }
            if f(self).is_err() { self.sync(); }
            if self.pos == start { self.bump(); }
        }
        self.eat(&T::Dedent);
        Ok(())
    }
    /// `int x` 或 `x int`：`first` 后面紧跟着另一个名字
    fn two_words(&mut self, first: Ident) -> P<(Ident, TypeExpr)> {
        let second = self.ident()?;
        let is_type = |i: &Ident| is_upper(&i.name) || matches!(i.name.as_str(), "int" | "float" | "str" | "bool" | "char" | "u8" | "u16" | "u32" | "u64" | "i8" | "i16" | "i32" | "i64" | "f32" | "f64" | "string" | "double" | "long" | "byte" | "usize");
        let colon = is_type(&second) && !is_type(&first);
        let (name, ty) = if colon { (first, second) } else { (second, first) };
        let (n, t, sp) = (name.name, ty.name, first.span.to(second.span));
        let what = if colon { tr!("write a colon between the name and the type", "名字和类型之间写冒号") } else { tr!("the type comes after the name", "类型写在名字后面") };
        self.diags.push(Diag::error("E0125", sp, what).fix(tr!("write `{n}: {t}`", "写成 `{n}: {t}`"), sp, format!("{n}: {t}")));
        Ok((name, TypeExpr { span: ty.span, kind: TyKindX::Path(vec![ty], vec![]) }))
    }
    fn field(&mut self) -> P<FieldDecl> {
        let doc = self.doc_above(self.span().lo);
        let name = self.ident()?;
        // 其他语言的写法：`int x`
        if let (T::Name(_), T::Newline | T::Eq | T::Comma | T::Dedent) = (self.peek(), self.peek_at(1)) {
            let (name, ty) = self.two_words(name)?;
            let default = if self.eat(&T::Eq) { Some(self.expr()?) } else { None };
            return Ok(FieldDecl { name, ty, default, doc });
        }
        self.expect(T::Colon)?;
        let ty = self.ty()?;
        let default = if self.eat(&T::Eq) { Some(self.expr()?) } else { None };
        Ok(FieldDecl { name, ty, default, doc })
    }
    fn at_fn(&self) -> bool { matches!(self.peek(), T::Fn | T::At | T::Unsafe | T::Extern) }

    fn struct_decl(&mut self, attrs: Vec<Attr>, doc: Option<Rc<str>>) -> P<StructDecl> {
        let lo = self.bump().span;
        let name = self.ident()?;
        let generics = self.generics()?;
        self.bases(false)?;
        let (mut fields, mut methods) = (vec![], vec![]);
        if !self.at(&T::Newline) && !self.at(&T::Eof) {
            self.members(|p| {
                if p.at_fn() { let d = p.doc_above(p.span().lo); methods.push(Rc::new(p.fn_decl(vec![], d)?)); return Ok(()); }
                if p.at(&T::Let) || p.at(&T::Var) {
                    p.diags.push(Diag::error("E0107", p.span(), tr!("fields are written as `name: Type`", "字段直接写成 `名字: 类型`")));
                    p.bump();
                }
                loop { fields.push(p.field()?); if !p.eat(&T::Comma) { break; } }
                p.newline()
            })?;
        } else { self.newline()?; }
        Ok(StructDecl { name, span: lo.to(self.prev_span()), generics, fields, methods, attrs, doc })
    }
    /// 其他语言的写法：`class Dog(Animal):`
    fn bases(&mut self, is_enum: bool) -> P<()> {
        if !self.at(&T::LParen) { return Ok(()); }
        let lo = self.bump().span;
        let mut names = vec![];
        while !self.at(&T::RParen) { if let TyKindX::Path(p, _) = self.ty()?.kind { names.push(p[p.len() - 1].name); } if !self.eat(&T::Comma) { break; } }
        self.expect(T::RParen)?;
        let d = Diag::error("E0125", lo.to(self.prev_span()), tr!("Heng has no inheritance", "衡没有继承"));
        self.diags.push(match names.first().map_or("", |n| n.as_str()) {
            n if is_enum || matches!(n, "" | "object") => d.fix(tr!("remove it", "去掉它"), lo.to(self.prev_span()), ""),
            "Enum" | "IntEnum" | "StrEnum" => d.help(tr!("write an enum as `enum Name:`, one variant per line", "枚举写成 `enum 名字:`，每行一个变体")),
            "Exception" | "Error" | "ValueError" | "RuntimeError" => d.help(tr!("any type can be an error: return `T!Name` and `raise` a value of it", "任何类型都能当错误：函数返回 `T!类型名`，用 `raise` 抛出它的值")),
            _ => d.help(tr!("shared behavior goes in a trait (`trait …`, `impl Trait for Type`), shared data in a field", "共同的行为写成特征（`trait …`、`impl 特征 for 类型`），共同的数据放进字段")),
        });
        Ok(())
    }
    /// Python 的特殊方法在衡里对应什么
    fn dunder(n: &str) -> Option<String> {
        if n.len() < 5 || !n.starts_with("__") || !n.ends_with("__") { return None; }
        Some(match n {
            "__init__" | "__new__" | "__post_init__" => tr!("list the fields (`x: int`) and create values with `Type(…)`; write `fn new(…) -> Self` when values must be computed first", "把字段列在结构体里（`x: int`），用 `类型(…)` 创建；要先计算时写 `fn new(…) -> Self`"),
            "__str__" | "__repr__" | "__format__" => tr!("implement `Show`: `impl Show for Type:`", "实现 `Show`：`impl Show for 类型:`"),
            "__eq__" | "__ne__" | "__hash__" | "__lt__" | "__le__" | "__gt__" | "__ge__" => tr!("comparison and hashing are derived from the fields; implement `Eq`, `Ord` or `Hash` to change them", "比较和哈希按字段自动具备；要改变时实现 `Eq`、`Ord` 或 `Hash`"),
            "__len__" => tr!("write a method: `fn len(self) -> int`", "写成普通方法：`fn len(self) -> int`"),
            "__iter__" | "__next__" => tr!("write `fn iter(self)`, or implement `Iterator`", "写成 `fn iter(self)`，或实现 `Iterator`"),
            "__getitem__" => tr!("write a method: `fn at(self, i: int)`", "写成普通方法：`fn at(self, i: int)`"),
            "__setitem__" => tr!("write a method: `fn at_mut(mut self, i: int)`", "写成普通方法：`fn at_mut(mut self, i: int)`"),
            "__del__" | "__enter__" | "__exit__" => tr!("implement `Drop`; it runs when the value goes out of scope", "实现 `Drop`，值离开作用域时会运行"),
            "__add__" | "__sub__" | "__mul__" | "__truediv__" | "__mod__" | "__neg__" => tr!("implement the operator's trait: `Add`, `Sub`, `Mul`, `Div`, `Rem` or `Neg`", "实现运算符对应的特征：`Add`、`Sub`、`Mul`、`Div`、`Rem`、`Neg`"),
            _ => tr!("write an ordinary method", "写成普通方法"),
        })
    }
    fn enum_decl(&mut self, attrs: Vec<Attr>, doc: Option<Rc<str>>) -> P<EnumDecl> {
        let lo = self.bump().span;
        let name = self.ident()?;
        let generics = self.generics()?;
        self.bases(true)?;
        let (mut variants, mut methods) = (vec![], vec![]);
        self.members(|p| {
            if p.at_fn() { let d = p.doc_above(p.span().lo); methods.push(Rc::new(p.fn_decl(vec![], d)?)); return Ok(()); }
            p.eat(&T::Case);
            loop {
                let doc = p.doc_above(p.span().lo);
                let name = p.ident()?;
                let mut fields = vec![];
                // 其他语言的写法：`Move { x: int }`
                let open = p.span();
                let brace = p.at(&T::LBrace);
                if p.eat(&T::LParen) || p.eat(&T::LBrace) {
                    while !p.at(&T::RParen) && !p.at(&T::RBrace) {
                        if matches!(p.peek(), T::Name(_)) && p.peek_at(1) == &T::Colon {
                            fields.push(p.field()?);
                        } else {
                            let ty = p.ty()?;
                            fields.push(FieldDecl { name: Ident { name: Sym::new(&fields.len().to_string()), span: ty.span }, ty, default: None, doc: None });
                        }
                        if !p.eat(&T::Comma) { break; }
                    }
                    let end = p.span();
                    p.expect(if brace { T::RBrace } else { T::RParen })?;
                    if brace {
                        let n = name.name;
                        p.diags.push(Diag::error("E0125", open.to(end), tr!("a variant's data goes in parentheses", "变体的数据写在圆括号里")).fix_all(tr!("write `{n}(…)`", "写成 `{n}(…)`"), vec![(Span { lo: name.span.hi, ..open }, "(".into()), (end, ")".into())]));
                    }
                }
                if p.at(&T::Eq) {
                    let eq = p.bump().span;
                    let e = p.expr()?;
                    p.diags.push(Diag::error("E0125", eq.to(e.span), tr!("variants have no number of their own", "变体不带编号")).help(tr!("to map variants to numbers, write a method with a `match`", "需要对应的数字时，写一个方法，用 `match` 给出")));
                }
                variants.push(VariantDecl { name, fields, doc });
                if !p.eat(&T::Comma) { break; }
            }
            p.newline()
        })?;
        Ok(EnumDecl { name, span: lo.to(self.prev_span()), generics, variants, methods, attrs, doc })
    }
    fn trait_decl(&mut self, attrs: Vec<Attr>, doc: Option<Rc<str>>) -> P<TraitDecl> {
        let lo = self.bump().span;
        let name = self.ident()?;
        let (mut generics, mut defaults) = (vec![], vec![]);
        self.generic_list(|p| {
            let name = p.ident()?;
            generics.push(GenericParam { name, bounds: vec![] });
            defaults.push(if p.eat(&T::Eq) { Some(p.ty()?) } else { None });
            Ok(())
        })?;
        let mut supers = vec![];
        if self.eat(&T::LParen) {
            while !self.at(&T::RParen) { supers.push(self.ty()?); if !self.eat(&T::Comma) { break; } }
            self.expect(T::RParen)?;
        }
        let mut methods = vec![];
        if !self.at(&T::Newline) {
            self.members(|p| { let d = p.doc_above(p.span().lo); methods.push(Rc::new(p.fn_decl(vec![], d)?)); Ok(()) })?;
        } else { self.newline()?; }
        Ok(TraitDecl { name, span: lo.to(self.prev_span()), generics, defaults, supers, methods, attrs, doc })
    }
    fn impl_decl(&mut self) -> P<ImplDecl> {
        let lo = self.bump().span;
        let generics = self.generics()?;
        let first = self.ty()?;
        let (trait_, target) = if self.eat(&T::For) { (Some(first), self.ty()?) } else { (None, first) };
        let mut methods = vec![];
        if !self.at(&T::Newline) && !self.at(&T::Eof) {
            self.members(|p| { let d = p.doc_above(p.span().lo); methods.push(Rc::new(p.fn_decl(vec![], d)?)); Ok(()) })?;
        } else { self.newline()?; }
        Ok(ImplDecl { span: lo.to(self.prev_span()), generics, trait_, target, methods })
    }

    // ------------------------------------------------------------ 类型

    pub fn ty(&mut self) -> P<TypeExpr> {
        let lo = self.span();
        let kind = match self.peek().clone() {
            T::Ref | T::Mut => {
                let m = self.bump().kind == T::Mut;
                let mut origins = None;
                // ref(a, b) T
                if self.at(&T::LParen) {
                    let save = self.pos;
                    self.bump();
                    let mut names = vec![];
                    let ok = 'names: loop {
                        if let T::Name(n) = *self.peek() {
                            let mut span = self.bump().span;
                            let mut n = n;
                            // ref(self.text) T：借自这个字段所指的内容，而不是 self 本身
                            while self.eat(&T::Dot) { if let T::Name(x) = *self.peek() { span = span.to(self.bump().span); n = Sym::new(&format!("{n}.{x}")); } else { break 'names false; } }
                            names.push(Ident { name: n, span });
                        } else { break false; }
                        if !self.eat(&T::Comma) { break self.eat(&T::RParen); }
                    };
                    if ok && matches!(self.peek(), T::Name(_) | T::LParen | T::Fn | T::Dyn) { origins = Some(names); } else { self.pos = save; }
                }
                let inner = self.ty_atom()?;
                TyKindX::Ref(m, origins, Box::new(inner))
            }
            _ => self.ty_atom()?.kind,
        };
        let mut t = TypeExpr { span: lo.to(self.prev_span()), kind };
        loop {
            if self.eat(&T::Question) {
                t = TypeExpr { span: lo.to(self.prev_span()), kind: TyKindX::Option(Box::new(t)) };
            } else if self.eat(&T::Coalesce) {
                for _ in 0..2 { t = TypeExpr { span: lo.to(self.prev_span()), kind: TyKindX::Option(Box::new(t)) }; }
            } else if self.eat(&T::Bang) {
                let e = if matches!(self.peek(), T::Name(_) | T::LParen) && !self.at_word("where") { Some(Box::new(self.ty_atom()?)) } else { None };
                t = TypeExpr { span: lo.to(self.prev_span()), kind: TyKindX::Result(Box::new(t), e) };
            } else { break; }
        }
        Ok(t)
    }
    fn ty_atom(&mut self) -> P<TypeExpr> {
        let lo = self.span();
        let kind = match self.peek().clone() {
            T::Name(n) if n.as_str() == "_" => { self.bump(); TyKindX::Infer }
            T::Name(_) => {
                let path = self.dotted()?;
                let mut args = vec![];
                let sp = self.span();
                let text = |a: u32, b: u32| self.src[a as usize..b as usize].replace('<', "[").replace('>', "]");
                let whole = text(lo.lo, sp.lo);
                // `x as T < y` 是比较
                if self.at(&T::Lt) && !self.cast && sp.lo == self.prev_span().hi && is_upper(path[path.len() - 1].name.as_str()) {
                    self.bump();
                    loop { args.push(self.ty()?); if !self.eat(&T::Comma) { break; } }
                    // `>>` 一次关闭两层
                    let end = self.span();
                    let end = Span { hi: end.lo + 1, ..end };
                    if self.at(&T::Op(BinOp::Shr)) { let t = &mut self.toks[self.pos]; t.kind = T::Gt; t.span.lo += 1; } else { self.expect(T::Gt)?; }
                    self.diags.push(Diag::error("E0125", sp, tr!("type arguments go in square brackets", "类型实参写在方括号里")).fix_all({ let t = self.src[lo.lo as usize..end.hi as usize].replace('<', "[").replace('>', "]"); tr!("write `{t}`", "写成 `{t}`") }, vec![(sp, "[".into()), (end, "]".into())]));
                } else if self.at(&T::LBracket) && self.peek_at(1) == &T::RBracket {
                    let end = self.toks[self.pos + 1].span;
                    let t = TypeExpr { span: lo.to(self.prev_span()), kind: TyKindX::Path(path, vec![]) };
                    self.bump();
                    self.bump();
                    self.diags.push(Diag::error("E0125", lo.to(end), tr!("a list type starts with `List`", "列表类型以 `List` 开头")).fix_all(tr!("write `List[{whole}]`", "写成 `List[{whole}]`"), vec![(lo.start(), "List[".into()), (sp.to(end), "]".into())]));
                    let name = Ident { name: Sym::new("List"), span: end };
                    return Ok(TypeExpr { span: lo.to(end), kind: TyKindX::Path(vec![name], vec![t]) });
                } else if self.eat(&T::LBracket) {
                    while !self.at(&T::RBracket) { args.push(self.ty()?); if !self.eat(&T::Comma) { break; } }
                    self.expect(T::RBracket)?;
                }
                TyKindX::Path(path, args)
            }
            T::LParen => {
                self.bump();
                let mut v = vec![];
                let mut trailing = true;
                while !self.at(&T::RParen) { v.push(self.ty()?); trailing = self.eat(&T::Comma); if !trailing { break; } }
                self.expect(T::RParen)?;
                if v.len() == 1 && !trailing { return Ok(v.pop().unwrap()); }
                TyKindX::Tuple(v)
            }
            T::LBracket => {
                self.bump();
                let t = self.ty()?;
                // 其他语言的写法：`[T]`、`[T; N]`（分号由词法分析报过错，换成了逗号）
                let sized = self.eat(&T::Comma);
                if sized && matches!(self.peek(), T::Int(..)) { self.bump(); }
                self.expect(T::RBracket)?;
                let whole = lo.to(self.prev_span());
                if !sized {
                    let n = self.src[t.span.lo as usize..t.span.hi as usize].to_string();
                    self.diags.push(Diag::error("E0125", whole, tr!("a list type starts with `List`", "列表类型以 `List` 开头")).fix(tr!("write `List[{n}]`", "写成 `List[{n}]`"), lo.start(), "List"));
                }
                TyKindX::Path(vec![Ident { name: Sym::new("List"), span: whole }], vec![t])
            }
            T::Fn => {
                self.bump();
                self.expect(T::LParen)?;
                let mut v = vec![];
                while !self.at(&T::RParen) {
                    let mode = if self.eat(&T::Mut) { Mode::Mut } else if self.eat(&T::Own) { Mode::Own } else { Mode::Ref };
                    v.push((mode, self.ty()?));
                    if !self.eat(&T::Comma) { break; }
                }
                self.expect(T::RParen)?;
                let ret = if self.eat(&T::Arrow) { Some(Box::new(self.ty()?)) } else { None };
                TyKindX::Fn(v, ret)
            }
            T::Dyn => { self.bump(); TyKindX::Dyn(Box::new(self.ty_atom()?)) }
            T::Ref | T::Mut => return self.ty(),
            T::Bang => { self.bump(); self.pos -= 1; TyKindX::Tuple(vec![]) }
            T::Op(BinOp::BitAnd) => {
                let amp = self.bump().span;
                let change = self.eat(&T::Mut);
                let word = if change { "mut" } else { "ref" };
                self.diags.push(Diag::error("E0108", amp, tr!("Heng has no `&` reference syntax", "衡没有 `&` 引用语法"))
                    .fix(tr!("write `{word} T` for a returned or stored borrow", "返回或保存借用时写 `{word} T`"), Span { hi: self.span().lo, ..amp }, format!("{word} ")));
                TyKindX::Ref(change, None, Box::new(self.ty_atom()?))
            }
            _ => return self.unexpected(tr!("a type", "类型")),
        };
        Ok(TypeExpr { span: lo.to(self.prev_span()), kind })
    }

    // ------------------------------------------------------------ 代码块与语句

    /// `:` 之后的代码块；可以写在同一行。
    fn block(&mut self) -> P<Block> {
        self.expect(T::Colon)?;
        self.block_body()
    }
    fn block_body(&mut self) -> P<Block> {
        let lo = self.span();
        let mut stmts = vec![];
        if self.eat(&T::Newline) {
            if !self.eat(&T::Indent) {
                return self.unexpected(tr!("an indented block (write `pass` for an empty one)", "缩进的代码块（空代码块请写 `pass`）"));
            }
            while !self.at(&T::Dedent) && !self.at(&T::Eof) { self.stmt_into(&mut stmts); }
            self.eat(&T::Dedent);
            nest_let_else(&mut stmts);
        } else {
            let inside = self.nested();
            match if matches!(self.peek(), T::For | T::While) { self.stmt() } else { self.simple_stmt() } {
                Ok(s) => stmts.push(s),
                Err(()) if inside => return Err(()),
                Err(()) => { self.skip = true; stmts.push(Stmt { span: lo, kind: StmtKind::Error }); }
            }
            if std::mem::take(&mut self.skip) { self.skip_line(lo); }
        }
        let span = match (stmts.first(), stmts.last()) { (Some(a), Some(b)) => a.span.to(b.span), _ => lo };
        Ok(Block { stmts, span })
    }
    fn stmt_into(&mut self, out: &mut Vec<Stmt>) {
        let start = self.pos;
        if self.eat(&T::Newline) { return; }
        if self.at(&T::Indent) {
            self.diags.push(Diag::error("E0103", self.span(), tr!("unexpected indentation", "意外的缩进")));
            self.bump();
            while !self.at(&T::Dedent) && !self.at(&T::Eof) { self.stmt_into(out); }
            self.eat(&T::Dedent);
            return;
        }
        let lo = self.span();
        let old = std::mem::replace(&mut self.begin, start);
        let r = self.stmt();
        match r {
            Ok(s) => { out.push(s); if std::mem::take(&mut self.skip) || self.newline().is_err() { self.give_up(lo); } }
            Err(()) => { self.give_up(lo); out.push(Stmt { span: lo, kind: StmtKind::Error }); }
        }
        self.begin = old;
        if self.pos == start { self.bump(); }
    }
    /// 语法错误之后：跳到下一条语句，并记下没有解析完整的范围
    fn give_up(&mut self, lo: Span) {
        self.sync();
        let hi = if self.pos == 0 { lo.hi } else { self.toks[self.pos - 1].span.lo };
        self.diags.mark_broken(Span { hi: hi.max(lo.hi), ..lo });
    }
    /// 一行的代码块写错了：跳到行尾（或同一行的 `else`），前面的函数声明、条件仍然有效
    fn skip_line(&mut self, lo: Span) {
        while !matches!(self.peek(), T::Newline | T::Eof | T::Indent | T::Dedent) && !(matches!(self.peek(), T::Else | T::Elif) && !self.nested()) { self.bump(); }
        if self.at(&T::Newline) && self.peek_at(1) == &T::Indent || self.at(&T::Indent) { self.sync(); }
        let hi = self.prev_span().hi;
        self.diags.mark_broken(Span { hi: hi.max(lo.hi), ..lo });
    }
    /// 衡没有对应语法的语句：说明应该怎么做
    fn habit_stmt(&mut self) -> Option<P<StmtKind>> {
        let T::Name(n) = *self.peek() else { return None };
        let (sp, next) = (self.span(), self.peek_at(1).clone());
        let block = matches!(next, T::Colon | T::LBrace);
        if let (T::Name(x), T::Eq) = (&next, self.peek_at(2)) {
            let (x, at) = (*x, self.toks[self.pos + 1].span);
            if matches!(n.as_str(), "type" | "assert") { return None; }
            self.diags.push(Diag::error("E0125", sp.to(at), tr!("declare variables with `let` or `var`", "声明变量要用 `let` 或 `var`")).fix(tr!("write `let {x}: {n} = …`", "写成 `let {x}: {n} = …`"), sp.to(at), format!("let {x}: {n}")));
            for _ in 0..3 { self.bump(); }
            let init = match self.expr() { Ok(e) => e, Err(()) => return Some(Err(())) };
            let ty = TypeExpr { span: sp, kind: TyKindX::Path(vec![Ident { name: n, span: sp }], vec![]) };
            return Some(Ok(StmtKind::Let { is_var: true, pat: Pat { id: fresh_id(), span: at, kind: PatKind::Bind(Ident { name: x, span: at }) }, ty: Some(ty), init }));
        }
        let (msg, help) = match n.as_str() {
            "loop" if next == T::Colon => {
                self.diags.push(Diag::error("E0125", sp, tr!("Heng has no `loop`", "衡没有 `loop`")).fix(tr!("write `while true`", "写成 `while true`"), sp, "while true"));
                self.bump();
                let cond = vec![CondPart::Expr(mk(sp, ExprKind::Bool(true)))];
                return Some(self.block().map(|body| StmtKind::While { cond, body }));
            }
            "try" if block => (tr!("Heng has no exceptions", "衡没有异常"), tr!("a function that can fail returns `T!`: pass errors on with `?`, or handle them with `match` or `??`", "可能失败的函数返回 `T!`：用 `?` 向外传递，用 `match` 或 `??` 处理")),
            "except" | "catch" | "finally" if block || matches!(next, T::Name(_) | T::LParen) => return Some(Err(())),
            "do" if block => (tr!("Heng has no `do`", "衡没有 `do`"), tr!("write `while true:` and leave with `if …: break`", "写成 `while true:`，在末尾用 `if …: break` 离开")),
            "with" if matches!(next, T::Name(_)) => (tr!("Heng has no `with`", "衡没有 `with`"), tr!("files, locks and connections close by themselves at the end of the scope: `let f = …`", "文件、锁、连接在离开作用域时自动关闭，直接写 `let f = …`")),
            "global" | "nonlocal" if matches!(next, T::Name(_)) => (tr!("there are no global variables", "衡没有全局变量"), tr!("pass the variable as a `mut` parameter, or return the new value", "把变量作为 `mut` 参数传进来，或者返回新的值")),
            "yield" if self.next_is_expr() => (tr!("Heng has no `yield`", "衡没有 `yield`"), tr!("return a list, or implement `Iterator` for a type", "返回列表，或者给一个类型实现 `Iterator`")),
            "await" if self.next_is_expr() => (tr!("Heng has no `await`", "衡没有 `await`"), tr!("calls wait for their result; use `std.thread` to run things at the same time", "调用会直接等到结果；要同时做几件事，用 `std.thread`")),
            "del" | "delete" if matches!(next, T::Name(_)) => (tr!("memory is released automatically", "内存会自动释放，不用写 `{n}`"), tr!("a value is released at the end of its scope; to release it earlier, write `drop(x)`", "值在离开作用域时释放；要提前释放，写 `drop(x)`")),
            _ => return None,
        };
        self.diags.push(Diag::error("E0125", sp, msg).help(help));
        Some(Err(()))
    }
    fn next_is_expr(&self) -> bool { matches!(self.peek_at(1), T::Name(_) | T::Int(..) | T::Float(..) | T::Str(_) | T::FStr(_) | T::True | T::False) }
    fn stmt(&mut self) -> P<Stmt> {
        let lo = self.span();
        if let Some(k) = self.habit_stmt() { let kind = k?; return Ok(Stmt { span: lo.to(self.prev_span()), kind }); }
        let kind = match self.peek().clone() {
            T::While => {
                self.bump();
                let cond = self.cond()?;
                StmtKind::While { cond, body: self.block()? }
            }
            T::For => {
                self.bump();
                let pat = self.bind_with(Self::pat_list)?;
                self.expect(T::In)?;
                let iter = self.expr()?;
                StmtKind::For { pat, iter, body: self.block()?, id: fresh_id() }
            }
            T::Fn | T::At if !matches!(self.peek_at(1), T::LParen) => {
                let d = self.fn_decl(vec![], None)?;
                if !d.generics.is_empty() || d.self_param.is_some() || d.is_extern {
                    self.diags.push(Diag::error("E0121", d.name.span, tr!("nested functions cannot be generic", "嵌套函数不能带泛型参数")).help(tr!("move it to the top level of the file", "请把它移到文件顶层")));
                    return Err(());
                }
                let n = d.name.name;
                let Some(body) = d.body else { self.diags.push(Diag::error("E0210", d.name.span, tr!("function `{n}` has no body", "函数 `{n}` 没有函数体"))); return Err(()) };
                let unit = TypeExpr { span: d.name.span, kind: TyKindX::Tuple(vec![]) };
                let params = d.params.into_iter().map(|p| LParam { mode: Some(p.mode), pat: Pat { id: fresh_id(), span: p.name.span, kind: PatKind::Bind(p.name) }, ty: Some(p.ty) }).collect();
                let init = mk(d.span, ExprKind::Lambda(Rc::new(Lambda { own: false, params, ret: Some(d.ret.unwrap_or(unit)), body, inline: false })));
                StmtKind::Let { is_var: false, pat: Pat { id: fresh_id(), span: d.name.span, kind: PatKind::Bind(d.name) }, ty: None, init }
            }
            T::Struct | T::Enum | T::Trait | T::Impl => {
                self.diags.push(Diag::error("E0109", lo, tr!("types must be declared at the top level of a file", "类型必须声明在文件顶层")));
                return Err(());
            }
            T::Import => { self.diags.push(Diag::error("E0110", lo, tr!("imports go at the top level of a file", "import 要写在文件顶层"))); return Err(()); }
            _ => return self.simple_stmt(),
        };
        Ok(Stmt { span: lo.to(self.prev_span()), kind })
    }
    fn simple_stmt(&mut self) -> P<Stmt> {
        let lo = self.span();
        let kind = match self.peek().clone() {
            T::Pass => { self.bump(); StmtKind::Pass }
            T::Let | T::Var | T::Const => {
                if self.at(&T::Const) { self.diags.push(Diag::error("E0125", lo, tr!("`const` belongs at the top level of a file", "`const` 要写在文件顶层")).fix(tr!("inside a function, write `let`", "函数里用 `let`"), lo, "let")); }
                let is_var = self.bump().kind == T::Var;
                if self.at(&T::Mut) {
                    self.diags.push(Diag::error("E0111", self.span(), tr!("write `var` for a mutable variable", "可变变量请写 `var`")).fix(tr!("replace `let mut` with `var`", "把 `let mut` 换成 `var`"), lo.to(self.span()), "var"));
                    self.bump();
                }
                let pat = self.bind_with(Self::pat_list)?;
                let bad = |me: &mut Self| mk(me.span(), ExprKind::Error);
                let ty = if self.eat(&T::Colon) {
                    match self.ty() { Ok(t) => Some(t), Err(()) => { self.skip = true; let init = bad(self); return Ok(Stmt { span: lo, kind: StmtKind::Let { is_var, pat, ty: None, init } }); } }
                } else { None };
                if !self.at(&T::Eq) {
                    self.diags.push(Diag::error("E0112", self.prev_span().end(), tr!("variables must be initialized", "变量必须有初始值"))
                        .help(tr!("Heng has no uninitialized variables; give it a value", "衡没有未初始化的变量，请给它一个值")));
                    return Err(());
                }
                self.bump();
                // 右边有语法错误时，名字仍然算声明过，后面用到它不再报错
                let mut init = match self.expr() { Ok(e) => e, Err(()) => { self.skip = true; bad(self) } };
                if self.at(&T::Comma) && !self.nested() && !self.skip {
                    let mut v = vec![init];
                    while self.eat(&T::Comma) { if matches!(self.peek(), T::Newline) { break; } v.push(self.expr()?); }
                    let sp = v[0].span.to(self.prev_span());
                    init = mk(sp, ExprKind::Tuple(v));
                }
                if self.eat(&T::Else) {
                    if let Some(t) = &ty { self.diags.push(Diag::error("E0123", t.span, tr!("`let … else` takes the type from the value", "`let … else` 的类型由值决定，不用写"))); }
                    if is_var { self.diags.push(Diag::error("E0123", lo, tr!("`var` cannot be combined with `else`", "`var` 不能和 `else` 一起用")).help(tr!("bind with `let … else`, then copy it into a `var`", "先用 `let … else` 取出，再放进一个 `var`"))); }
                    let els = self.block()?;
                    let span = lo.to(self.prev_span());
                    let i = IfExpr { cond: vec![CondPart::Let(pat, init)], then: Block { stmts: vec![], span }, els: Some(els), let_else: true };
                    return Ok(Stmt { span, kind: StmtKind::Expr(mk(span, ExprKind::If(Box::new(i)))) });
                }
                StmtKind::Let { is_var, pat, ty, init }
            }
            T::Name(n) if n.as_str() == "assert" && !matches!(self.peek_at(1), T::Eq | T::Dot | T::Newline) => {
                self.bump();
                let c = self.expr()?;
                let (c, msg) = match c.kind {
                    ExprKind::Tuple(mut v) if v.len() == 2 => { let m = v.pop().unwrap(); (v.pop().unwrap(), Some(Box::new(m))) }
                    k => { let c = Expr { kind: k, ..c }; let m = if !self.nested() && self.eat(&T::Comma) { Some(Box::new(self.expr()?)) } else { None }; (c, m) }
                };
                StmtKind::Expr(mk(lo.to(self.prev_span()), ExprKind::Assert(Box::new(c), msg)))
            }
            _ => {
                let e = self.expr()?;
                match self.peek().clone() {
                    T::Eq => {
                        self.bump();
                        let value = self.expr()?;
                        match (e.kind, value.kind) {
                            (ExprKind::Tuple(targets), ExprKind::Tuple(values)) => StmtKind::MultiAssign { ids: fresh_ids(targets.len()), targets, values },
                            (ExprKind::Tuple(targets), k) => StmtKind::MultiAssign { ids: fresh_ids(targets.len()), targets, values: vec![Expr { kind: k, ..value }] },
                            (a, b) => StmtKind::Assign { target: Expr { kind: a, ..e }, op: None, op_id: fresh_id(), value: Expr { kind: b, ..value } },
                        }
                    }
                    T::OpEq(op) => { self.bump(); let value = self.expr()?; StmtKind::Assign { target: e, op: Some(op), op_id: fresh_id(), value } }
                    T::Comma if !self.nested() => {
                        let mut targets = vec![e];
                        while self.eat(&T::Comma) { targets.push(self.expr()?); }
                        if !self.at(&T::Eq) {
                            // return a, b 之类的裸元组由 expr 处理；这里只剩语句级元组
                            let sp = targets[0].span.to(self.prev_span());
                            return Ok(Stmt { span: sp, kind: StmtKind::Expr(mk(sp, ExprKind::Tuple(targets))) });
                        }
                        self.bump();
                        let mut values = vec![self.expr()?];
                        while self.eat(&T::Comma) { values.push(self.expr()?); }
                        StmtKind::MultiAssign { ids: fresh_ids(targets.len()), targets, values }
                    }
                    T::Colon if matches!(e.kind, ExprKind::Name(_)) && self.peek_at(1) == &T::Eq => {
                        let (ExprKind::Name(n), sp) = (&e.kind, self.span().to(self.toks[self.pos + 1].span)) else { unreachable!() };
                        self.diags.push(Diag::error("E0113", e.span, tr!("declare variables with `let` or `var`", "声明变量要用 `let` 或 `var`")).fix_all(tr!("write `let {n} = …`", "写成 `let {n} = …`"), vec![(e.span.start(), "let ".into()), (sp, "=".into())]));
                        let name = Ident { name: *n, span: e.span };
                        self.bump();
                        self.bump();
                        StmtKind::Let { is_var: true, pat: Pat { id: fresh_id(), span: e.span, kind: PatKind::Bind(name) }, ty: None, init: self.expr()? }
                    }
                    T::Colon if matches!(e.kind, ExprKind::Name(_)) => {
                        let ExprKind::Name(n) = e.kind else { unreachable!() };
                        self.diags.push(Diag::error("E0113", e.span, tr!("declare variables with `let` or `var`", "声明变量要用 `let` 或 `var`"))
                            .fix(tr!("write `var {n}: …`", "写成 `var {n}: …`"), e.span.start(), "var "));
                        self.bump();
                        if !matches!(self.peek(), T::Name(_) | T::LParen | T::LBracket | T::Fn | T::Ref) { return Err(()); }
                        let ty = self.ty()?;
                        self.expect(T::Eq)?;
                        let pat = Pat { id: fresh_id(), span: e.span, kind: PatKind::Bind(Ident { name: n, span: e.span }) };
                        StmtKind::Let { is_var: true, pat, ty: Some(ty), init: self.expr()? }
                    }
                    _ => StmtKind::Expr(e),
                }
            }
        };
        Ok(Stmt { span: lo.to(self.prev_span()), kind })
    }

    fn cond(&mut self) -> P<Cond> {
        let mut parts = vec![];
        loop {
            if self.eat(&T::Let) {
                let pat = self.pat()?;
                self.expect(T::Eq)?;
                let e = self.not_expr()?;
                parts.push(CondPart::Let(pat, e));
            } else if parts.is_empty() && !self.cond_has_let() {
                parts.push(CondPart::Expr(self.expr()?));
                break;
            } else {
                parts.push(CondPart::Expr(self.not_expr()?));
            }
            if !self.eat(&T::And) { break; }
        }
        Ok(parts)
    }
    /// 条件里（冒号之前、括号之外）是否出现 let
    fn cond_has_let(&self) -> bool {
        let (mut i, mut d) = (self.pos, 0);
        loop {
            match &self.toks[i].kind {
                T::LParen | T::LBracket | T::LBrace => d += 1,
                T::RParen | T::RBracket | T::RBrace => d -= 1,
                T::Let if d == 0 => return true,
                T::Colon | T::Newline if d <= 0 => return false,
                T::Eof => return false,
                _ => {}
            }
            i += 1;
        }
    }

    // ------------------------------------------------------------ 模式

    /// 总能匹配的位置：`let`、`for`、闭包参数
    fn bind_with(&mut self, f: impl FnOnce(&mut Self) -> P<Pat>) -> P<Pat> {
        let old = std::mem::replace(&mut self.binding, true);
        let r = f(self);
        self.binding = old;
        r
    }
    fn pat_list(&mut self) -> P<Pat> {
        let p = self.pat()?;
        if !self.at(&T::Comma) { return Ok(p); }
        let lo = p.span;
        let mut v = vec![p];
        while self.eat(&T::Comma) { if matches!(self.peek(), T::In | T::Eq) { break; } v.push(self.pat()?); }
        Ok(Pat { id: fresh_id(), span: lo.to(self.prev_span()), kind: PatKind::Tuple(v) })
    }
    fn pat(&mut self) -> P<Pat> {
        let first = self.pat_atom()?;
        if !self.at(&T::Op(BinOp::BitOr)) { return Ok(first); }
        let lo = first.span;
        let mut v = vec![first];
        while self.eat(&T::Op(BinOp::BitOr)) { v.push(self.pat_atom()?); }
        Ok(Pat { id: fresh_id(), span: lo.to(self.prev_span()), kind: PatKind::Or(v) })
    }
    fn pat_atom(&mut self) -> P<Pat> {
        let lo = self.span();
        let kind = match self.peek().clone() {
            T::Name(n) if n.as_str() == "_" => { self.bump(); PatKind::Wild }
            T::Name(n) => {
                if self.peek_at(1) != &T::Dot && self.peek_at(1) != &T::LParen && (self.binding || !is_upper(&n)) {
                    let id = self.ident()?;
                    PatKind::Bind(id)
                } else {
                    let path = self.dotted()?;
                    let mut args = None;
                    if self.eat(&T::LParen) {
                        let mut v = vec![];
                        while !self.at(&T::RParen) {
                            let name = if matches!(self.peek(), T::Name(_)) && self.peek_at(1) == &T::Eq { let n = self.ident()?; self.bump(); Some(n) } else { None };
                            v.push((name, self.pat()?));
                            if !self.eat(&T::Comma) { break; }
                        }
                        self.expect(T::RParen)?;
                        args = Some(v);
                    }
                    PatKind::Path(path, args)
                }
            }
            T::Mut | T::Ref | T::Own => {
                let k = self.bump().kind.text();
                self.diags.push(Diag::error("E0114", lo, tr!("write `{k}` in front of the value being matched, not inside the pattern", "`{k}` 要写在被匹配的值前面，而不是模式里"))
                    .help(tr!("e.g. `match {k} value:` or `for x in {k} items:`", "例如 `match {k} value:` 或 `for x in {k} items:`")));
                return self.pat_atom();
            }
            T::LParen => {
                self.bump();
                let mut v = vec![];
                let mut trailing = true;
                while !self.at(&T::RParen) { v.push(self.pat()?); trailing = self.eat(&T::Comma); if !trailing { break; } }
                self.expect(T::RParen)?;
                if v.len() == 1 && !trailing { return Ok(v.pop().unwrap()); }
                PatKind::Tuple(v)
            }
            T::Int(..) | T::Float(..) | T::Str(_) | T::Char(_) | T::True | T::False | T::Op(BinOp::Sub) => {
                let a = self.pat_lit()?;
                if self.at(&T::DotDot) || self.at(&T::DotDotEq) {
                    self.pat_range(Some(a))?
                } else { PatKind::Lit(Box::new(a)) }
            }
            T::DotDot | T::DotDotEq => self.pat_range(None)?,
            T::LBracket => {
                self.diags.push(Diag::error("E0100", lo, tr!("a list cannot be taken apart by a pattern", "模式里不能拆开列表")).help(tr!("check the length, then index: `if xs.len() == 2: … xs[0] … xs[1]`", "先看长度，再按下标取：`if xs.len() == 2: … xs[0] … xs[1]`")));
                return Err(());
            }
            t if crate::lexer::KEYWORDS.iter().any(|k| k.1 == t) => PatKind::Bind(self.ident()?),
            _ => return self.unexpected(tr!("a pattern", "模式")),
        };
        Ok(Pat { id: fresh_id(), span: lo.to(self.prev_span()), kind })
    }
    /// `..` 或 `..=` 之后；没有上界表示一直到最大值
    fn pat_range(&mut self, a: Option<Expr>) -> P<PatKind> {
        let incl = self.bump().kind == T::DotDotEq;
        let b = if incl || a.is_none() || matches!(self.peek(), T::Int(..) | T::Float(..) | T::Str(_) | T::Char(_) | T::Op(BinOp::Sub)) { Some(Box::new(self.pat_lit()?)) } else { None };
        Ok(PatKind::Range(a.map(Box::new), b, incl))
    }
    fn pat_lit(&mut self) -> P<Expr> {
        let lo = self.span();
        if self.eat(&T::Op(BinOp::Sub)) {
            let e = self.primary()?;
            return Ok(mk(lo.to(e.span), ExprKind::Unary(UnOp::Neg, Box::new(e))));
        }
        self.primary()
    }

    // ------------------------------------------------------------ 表达式

    fn is_lambda(&self) -> bool {
        match self.peek() {
            T::Name(_) => matches!(self.peek_at(1), T::FatArrow | T::Arrow),
            T::LParen => {
                let (mut i, mut d) = (self.pos, 0);
                loop {
                    match &self.toks[i].kind {
                        T::LParen | T::LBracket | T::LBrace => d += 1,
                        T::RParen | T::RBracket | T::RBrace => { d -= 1; if d == 0 { break; } }
                        T::Eof | T::Newline => return false,
                        _ => {}
                    }
                    i += 1;
                }
                match self.toks[(i + 1).min(self.toks.len() - 1)].kind {
                    T::FatArrow | T::Arrow => true,
                    // TypeScript 的 `(n: int): int => …`
                    T::Colon => matches!((self.peek_at(1), self.peek_at(2)), (T::Name(_), T::Colon)) && self.arrow_after(i + 2),
                    _ => false,
                }
            }
            _ => false,
        }
    }
    /// 从第 i 个记号开始，这一行、这一层括号里还有没有 `=>`
    fn arrow_after(&self, mut i: usize) -> bool {
        let mut d = 0;
        loop {
            match &self.toks[i].kind {
                T::FatArrow if d == 0 => return true,
                T::LParen | T::LBracket | T::LBrace => d += 1,
                T::RParen | T::RBracket | T::RBrace if d == 0 => return false,
                T::RParen | T::RBracket | T::RBrace => d -= 1,
                T::Comma if d == 0 => return false,
                T::Eof | T::Newline => return false,
                _ => {}
            }
            i += 1;
        }
    }
    pub fn expr(&mut self) -> P<Expr> {
        let lo = self.span();
        if self.at(&T::Own) {
            self.bump();
            if self.is_lambda() { return self.lambda(lo, true); }
            self.pos -= 1;
        } else if self.is_lambda() { return self.lambda(lo, false); }
        self.or_expr()
    }
    fn lambda(&mut self, lo: Span, own: bool) -> P<Expr> {
        let mut params = vec![];
        let mut ret = None;
        if self.eat(&T::LParen) {
            while !self.at(&T::RParen) {
                let mode = if self.eat(&T::Mut) { Some(Mode::Mut) } else if self.eat(&T::Own) { Some(Mode::Own) } else { None };
                let pat = self.bind_with(Self::pat)?;
                let ty = if self.eat(&T::Colon) { Some(self.ty()?) } else { None };
                params.push(LParam { mode, pat, ty });
                if !self.eat(&T::Comma) { break; }
            }
            self.expect(T::RParen)?;
            // `(n: int) -> int! => …`：返回类型通常能推断，也可以写出来
            if self.at(&T::Colon) {
                self.diags.push(Diag::error("E0125", self.span(), tr!("the return type goes after `->`", "返回类型写在 `->` 后面")).fix(tr!("write `(…) -> type => …`", "写成 `(…) -> 类型 => …`"), self.span(), " ->"));
                self.bump();
                ret = Some(self.ty()?);
            } else if self.at(&T::Arrow) && self.arrow_after(self.pos + 1) { self.bump(); ret = Some(self.ty()?); }
        } else { let pat = self.bind_with(Self::pat)?; params.push(LParam { mode: None, pat, ty: None }); }
        if self.at(&T::Arrow) {
            self.diags.push(Diag::error("E0125", self.span(), tr!("closures are written with `=>`", "闭包用 `=>` 书写")).fix(tr!("replace `->` with `=>`", "把 `->` 换成 `=>`"), self.span(), "=>"));
            self.bump();
        } else { self.expect(T::FatArrow)?; }
        let inline = !self.at(&T::Newline);
        let body = if inline {
            let e = if matches!(self.peek(), T::For | T::While) { self.stmt()? } else { self.simple_stmt()? };
            Block { span: e.span, stmts: vec![e] }
        } else { self.block_body()? };
        let span = lo.to(self.prev_span());
        Ok(mk(span, ExprKind::Lambda(Rc::new(Lambda { own, params, ret, body, inline }))))
    }
    fn or_expr(&mut self) -> P<Expr> {
        let mut l = self.and_expr()?;
        while self.eat(&T::Or) { let r = self.and_expr()?; l = mk(l.span.to(r.span), ExprKind::Or(Box::new(l), Box::new(r))); }
        Ok(l)
    }
    fn and_expr(&mut self) -> P<Expr> {
        let mut l = self.not_expr()?;
        while self.eat(&T::And) { let r = self.not_expr()?; l = mk(l.span.to(r.span), ExprKind::And(Box::new(l), Box::new(r))); }
        Ok(l)
    }
    fn not_expr(&mut self) -> P<Expr> {
        let lo = self.span();
        if self.at(&T::Bang) {
            self.diags.push(Diag::error("E0115", lo, tr!("use `not` for logical negation", "逻辑非请写 `not`")).fix(tr!("replace `!` with `not `", "把 `!` 换成 `not `"), lo, "not "));
            self.bump();
            let e = self.not_expr()?;
            return Ok(mk(lo.to(e.span), ExprKind::Unary(UnOp::Not, Box::new(e))));
        }
        if self.eat(&T::Not) { let e = self.not_expr()?; return Ok(mk(lo.to(e.span), ExprKind::Unary(UnOp::Not, Box::new(e)))); }
        self.cmp_expr()
    }
    fn cmp_expr(&mut self) -> P<Expr> {
        let l = self.coalesce_expr()?;
        let mut rest = vec![];
        loop {
            let sp = self.span();
            let op = match self.peek() {
                T::EqEq => CmpOp::Eq, T::Ne => CmpOp::Ne, T::Lt => CmpOp::Lt, T::Le => CmpOp::Le, T::Gt => CmpOp::Gt, T::Ge => CmpOp::Ge, T::In => CmpOp::In,
                T::Not if self.peek_at(1) == &T::In => { self.bump(); CmpOp::NotIn }
                T::Name(n) if n.as_str() == "is" => {
                    let not = self.peek_at(1) == &T::Not;
                    let at = if not { self.bump(); sp.to(self.span()) } else { sp };
                    let shape = matches!(self.peek_at(1), T::Name(n) if n.as_str().starts_with(|c: char| c.is_uppercase())) && self.peek_at(2) == &T::LParen;
                    let d = Diag::error("E0125", at, tr!("Heng has no `is` operator", "衡没有 `is` 运算符"));
                    let op = if not { "!=" } else { "==" };
                    if shape { self.diags.push(d.help(tr!("to test the shape of a value, write `if let Some(v) = x`", "判断一个值的形状，写 `if let Some(v) = x`"))); return Err(()); }
                    self.diags.push(d.fix(tr!("compare with `{op}`", "用 `{op}` 比较"), at, op));
                    if not { CmpOp::Ne } else { CmpOp::Eq }
                }
                _ => break,
            };
            self.bump();
            let r = self.coalesce_expr()?;
            rest.push((op, sp, r));
        }
        if rest.is_empty() { return Ok(l); }
        let sp = l.span.to(rest.last().unwrap().2.span);
        Ok(mk(sp, ExprKind::Compare(Box::new(l), rest)))
    }
    fn coalesce_expr(&mut self) -> P<Expr> {
        let l = self.range_expr()?;
        if !self.at(&T::Coalesce) { return Ok(l); }
        self.bump();
        let paren = self.at(&T::LParen);
        let r = self.coalesce_expr()?;
        if let (ExprKind::Binary(..), false) = (&r.kind, paren) {
            self.diags.push(Diag::warning("W0101", r.span, tr!("`a ?? b + c` means `a ?? (b + c)`", "`a ?? b + c` 的含义是 `a ?? (b + c)`"))
                .help(tr!("add parentheses to make the intent explicit", "请加括号写明意图")));
        }
        Ok(mk(l.span.to(r.span), ExprKind::Coalesce(Box::new(l), Box::new(r))))
    }
    fn starts_expr(&self) -> bool {
        matches!(self.peek(), T::Name(_) | T::Int(..) | T::Float(..) | T::Str(_) | T::FStr(_) | T::Char(_) | T::True | T::False | T::LParen | T::LBracket | T::LBrace
            | T::Op(BinOp::Sub | BinOp::Mul) | T::Tilde | T::Not | T::If | T::Match | T::Own | T::Mut | T::Ref | T::Return | T::Raise | T::Break | T::Continue | T::Unsafe | T::Fn | T::Dyn | T::Bang)
    }
    fn range_expr(&mut self) -> P<Expr> {
        let lo = self.span();
        if self.at(&T::DotDot) || self.at(&T::DotDotEq) {
            let inc = self.bump().kind == T::DotDotEq;
            let hi = if self.starts_expr() { Some(Box::new(self.bin(0)?)) } else { None };
            return Ok(mk(lo.to(self.prev_span()), ExprKind::Range(None, hi, inc)));
        }
        let l = self.bin(0)?;
        if self.at(&T::DotDot) || self.at(&T::DotDotEq) {
            let inc = self.bump().kind == T::DotDotEq;
            let hi = if self.starts_expr() { Some(Box::new(self.bin(0)?)) } else { None };
            return Ok(mk(l.span.to(self.prev_span()), ExprKind::Range(Some(Box::new(l)), hi, inc)));
        }
        Ok(l)
    }
    fn prec(op: BinOp) -> u8 {
        use BinOp::*;
        match op { BitOr => 1, BitXor => 2, BitAnd => 3, Shl | Shr => 4, Add | Sub | AddW | SubW => 5, Mul | Div | FloorDiv | Rem | MulW => 6, Pow => 9 }
    }
    fn bin(&mut self, min: u8) -> P<Expr> {
        let mut l = self.cast()?;
        while let T::Op(op) = *self.peek() {
            let p = Self::prec(op);
            if p < min || op == BinOp::Pow { break; }
            self.bump();
            let r = self.bin(p + 1)?;
            l = mk(l.span.to(r.span), ExprKind::Binary(op, Box::new(l), Box::new(r)));
        }
        Ok(l)
    }
    fn cast(&mut self) -> P<Expr> {
        let mut e = self.unary()?;
        while self.eat(&T::As) {
            let t = { let old = std::mem::replace(&mut self.cast, true); let t = self.ty(); self.cast = old; t? };
            e = mk(e.span.to(t.span), ExprKind::Cast(Box::new(e), t));
        }
        Ok(e)
    }
    fn unary(&mut self) -> P<Expr> {
        let lo = self.span();
        match self.peek().clone() {
            T::Op(BinOp::Sub) => { self.bump(); let e = self.unary()?; Ok(mk(lo.to(e.span), ExprKind::Unary(UnOp::Neg, Box::new(e)))) }
            T::Op(BinOp::Add) => { self.bump(); self.unary() }
            T::Tilde => { self.bump(); let e = self.unary()?; Ok(mk(lo.to(e.span), ExprKind::Unary(UnOp::BitNot, Box::new(e)))) }
            T::Op(BinOp::Mul) => {
                self.bump();
                let mut n = 1;
                while self.eat(&T::Op(BinOp::Mul)) { n += 1; }
                let mut e = self.postfix()?;
                for _ in 0..n { e = mk(lo.to(e.span), ExprKind::Deref(Box::new(e))); }
                self.pow(e)
            }
            T::Own | T::Mut | T::Ref => {
                let m = match self.bump().kind { T::Own => Mode::Own, T::Mut => Mode::Mut, _ => Mode::Ref };
                if m == Mode::Own && self.is_lambda() { return self.lambda(lo, true); }
                if m == Mode::Mut && self.is_lambda() && !self.at(&T::LParen) {
                    let n = self.span();
                    let src = match self.peek() { T::Name(n) => *n, _ => unreachable!() };
                    self.diags.push(Diag::error("E0122", lo.to(n), tr!("a closure parameter with `mut` needs parentheses", "带 `mut` 的闭包参数要写括号")).fix(tr!("write `(mut {src}) => …`", "写成 `(mut {src}) => …`"), lo.to(n), format!("(mut {})", src)));
                    return self.lambda(lo, false);
                }
                let e = self.unary()?;
                Ok(mk(lo.to(e.span), ExprKind::Moded(m, Box::new(e))))
            }
            T::Op(BinOp::BitAnd) => {
                self.diags.push(Diag::error("E0108", lo, tr!("Heng has no `&` reference syntax", "衡没有 `&` 引用语法"))
                    .fix(tr!("arguments are borrowed automatically; remove `&` (write `mut x` to allow modification)", "实参会自动借用，去掉 `&` 即可（要允许修改请写 `mut x`）"), lo, ""));
                self.bump();
                self.unary()
            }
            _ => {
                let b = self.postfix()?;
                self.pow(b)
            }
        }
    }
    fn pow(&mut self, b: Expr) -> P<Expr> {
        if !self.eat(&T::Op(BinOp::Pow)) { return Ok(b); }
        let r = self.unary()?;
        Ok(mk(b.span.to(r.span), ExprKind::Binary(BinOp::Pow, Box::new(b), Box::new(r))))
    }
    fn postfix(&mut self) -> P<Expr> {
        let mut e = self.primary()?;
        loop {
            match self.peek().clone() {
                T::Dot => {
                    self.bump();
                    let id = match self.peek().clone() {
                        T::Int(n, None) => { let span = self.bump().span; Ident { name: Sym::new(&n.to_string()), span } }
                        T::Name(n) => { let span = self.bump().span; Ident { name: n, span } }
                        _ => {
                            // `x.` 不完整：给 IDE 留下可补全的节点
                            let p = self.prev_span().end();
                            self.diags.push(Diag::error("E0116", p, tr!("expected a field or method name after `.`", "`.` 后面应为字段名或方法名")));
                            Ident { name: Sym::new(""), span: p }
                        }
                    };
                    e = mk(e.span.to(id.span), ExprKind::Field(Box::new(e), id));
                }
                T::LParen => {
                    self.bump();
                    let mut args = vec![];
                    while !self.at(&T::RParen) {
                        let name = if matches!(self.peek(), T::Name(_)) && self.peek_at(1) == &T::Eq { let n = self.ident()?; self.bump(); Some(n) } else { None };
                        args.push(Arg { name, value: self.expr()? });
                        if self.at(&T::For) && args.len() == 1 {
                            // f(x for x in xs) 不支持生成器，提示用列表
                            self.diags.push(Diag::error("E0117", self.span(), tr!("comprehensions need brackets: `[x for x in xs]`", "推导式要写方括号：`[x for x in xs]`")));
                            return Err(());
                        }
                        if !self.eat(&T::Comma) { break; }
                    }
                    self.expect(T::RParen)?;
                    e = mk(e.span.to(self.prev_span()), ExprKind::Call(Box::new(e), args));
                }
                T::LBracket => {
                    self.bump();
                    let mut args = vec![];
                    while !self.at(&T::RBracket) { args.push(self.index_arg()?); if !self.eat(&T::Comma) { break; } }
                    self.expect(T::RBracket)?;
                    e = mk(e.span.to(self.prev_span()), ExprKind::Index(Box::new(e), args));
                }
                T::Question => { self.bump(); e = mk(e.span.to(self.prev_span()), ExprKind::Try(Box::new(e))); }
                _ => return Ok(e),
            }
        }
    }

    /// 方括号里的一项。Python 的切片 `a:b` 当作 `a..b`
    fn index_arg(&mut self) -> P<Expr> {
        let lo = self.span();
        let a = if self.at(&T::Colon) { None } else { Some(self.expr()?) };
        if !self.at(&T::Colon) { return Ok(a.unwrap()); }
        let colon = self.bump().span;
        let end = |p: &Self| matches!(p.peek(), T::RBracket | T::Colon | T::Comma);
        let z = if end(self) { None } else { Some(Box::new(self.expr()?)) };
        if self.eat(&T::Colon) {
            let step = if end(self) { None } else { Some(self.expr()?) };
            let d = Diag::error("E0125", lo.to(self.prev_span()), tr!("slices have no step", "切片没有步长"));
            let back = matches!(step, Some(Expr { kind: ExprKind::Unary(UnOp::Neg, _), .. }));
            self.diags.push(d.help(if back { tr!("go backwards with `.iter().rev()`", "倒着取用 `.iter().rev()`") } else { tr!("take every n-th item with `.iter().step(n)`", "每 n 个取一个用 `.iter().step(n)`") }));
        } else {
            self.diags.push(Diag::error("E0125", colon, tr!("slices are written with `..`", "切片用 `..` 书写")).fix(tr!("write `a..b`", "写成 `a..b`"), colon, ".."));
        }
        Ok(mk(lo.to(self.prev_span()), ExprKind::Range(a.map(Box::new), z, false)))
    }
    fn comp_clauses(&mut self) -> P<Vec<CompClause>> {
        let mut v = vec![];
        loop {
            if self.eat(&T::For) {
                let p = self.bind_with(Self::pat_list)?;
                self.expect(T::In)?;
                v.push(CompClause::For(p, self.or_expr()?));
            } else if self.eat(&T::If) { v.push(CompClause::If(self.or_expr()?)); } else { return Ok(v); }
        }
    }

    fn primary(&mut self) -> P<Expr> {
        let lo = self.span();
        let kind = match self.peek().clone() {
            T::Int(n, s) => { self.bump(); ExprKind::Int(n, s) }
            T::Float(f, s) => { self.bump(); ExprKind::Float(f, s) }
            T::Str(s) => {
                self.bump();
                // 相邻字符串字面量拼接
                let mut acc = s.to_string();
                while let T::Str(s2) = self.peek().clone() { self.bump(); acc.push_str(&s2); }
                ExprKind::Str(acc.into())
            }
            T::FStr(p) => { self.bump(); self.fstr(&p)? }
            T::Char(c) => { self.bump(); ExprKind::Char(c) }
            T::True => { self.bump(); ExprKind::Bool(true) }
            T::False => { self.bump(); ExprKind::Bool(false) }
            T::Name(n) => { self.bump(); ExprKind::Name(n) }
            T::LParen => {
                self.bump();
                let mut v = vec![];
                let mut trailing = true;
                while !self.at(&T::RParen) { v.push(self.expr()?); trailing = self.eat(&T::Comma); if !trailing { break; } }
                self.expect(T::RParen)?;
                if v.len() == 1 && !trailing {
                    let mut e = v.pop().unwrap();
                    e.span = lo.to(self.prev_span());
                    return Ok(e);
                }
                ExprKind::Tuple(v)
            }
            T::LBracket => {
                self.bump();
                if self.eat(&T::RBracket) { ExprKind::List(vec![]) } else {
                    let first = self.expr()?;
                    if self.at(&T::For) {
                        let c = self.comp_clauses()?;
                        self.expect(T::RBracket)?;
                        ExprKind::Comp(CompKind::List(Box::new(first)), c)
                    } else {
                        let mut v = vec![first];
                        while self.eat(&T::Comma) { if self.at(&T::RBracket) { break; } v.push(self.expr()?); }
                        self.expect(T::RBracket)?;
                        ExprKind::List(v)
                    }
                }
            }
            T::LBrace => {
                self.bump();
                if self.eat(&T::RBrace) { ExprKind::MapLit(vec![]) } else {
                    let k = self.expr()?;
                    if self.eat(&T::Colon) {
                        let v = self.expr()?;
                        if self.at(&T::For) {
                            let c = self.comp_clauses()?;
                            self.expect(T::RBrace)?;
                            ExprKind::Comp(CompKind::Map(Box::new(k), Box::new(v)), c)
                        } else {
                            let mut items = vec![(k, v)];
                            while self.eat(&T::Comma) { if self.at(&T::RBrace) { break; } let k = self.expr()?; self.expect(T::Colon)?; items.push((k, self.expr()?)); }
                            self.expect(T::RBrace)?;
                            ExprKind::MapLit(items)
                        }
                    } else if self.at(&T::For) {
                        let c = self.comp_clauses()?;
                        self.expect(T::RBrace)?;
                        ExprKind::Comp(CompKind::Set(Box::new(k)), c)
                    } else {
                        let mut v = vec![k];
                        while self.eat(&T::Comma) { if self.at(&T::RBrace) { break; } v.push(self.expr()?); }
                        self.expect(T::RBrace)?;
                        ExprKind::SetLit(v)
                    }
                }
            }
            T::If => { self.bump(); let e = self.if_tail(lo)?; self.end_block(); return Ok(e); }
            T::Match => {
                self.bump();
                let scrut = self.expr()?;
                let mut arms = vec![];
                self.expect(T::Colon)?;
                if !self.eat(&T::Newline) || !self.eat(&T::Indent) { return self.unexpected(tr!("indented `case` arms", "缩进的 `case` 分支")); }
                while !self.at(&T::Dedent) && !self.at(&T::Eof) {
                    if self.eat(&T::Newline) { continue; }
                    let alo = self.span();
                    let arm = (|| {
                        self.begin = self.pos;
                        let pat = if self.at_word("default") && self.peek_at(1) == &T::Colon {
                            self.diags.push(Diag::error("E0125", alo, tr!("Heng has no `default`", "衡没有 `default`")).fix(tr!("write `case _`", "写成 `case _`"), alo, "case _"));
                            self.bump();
                            Pat { id: fresh_id(), span: alo, kind: PatKind::Wild }
                        } else { self.expect(T::Case)?; self.pat_list()? };
                        let guard = if self.eat(&T::If) { Some(self.expr()?) } else { None };
                        let body = self.block()?;
                        self.newline()?;
                        Ok(Arm { pat, guard, body, span: alo.to(self.prev_span()) })
                    })();
                    match arm { Ok(a) => arms.push(a), Err(()) => self.sync() }
                }
                self.eat(&T::Dedent);
                self.end_block();
                ExprKind::Match(Box::new(MatchExpr { scrut, arms }))
            }
            T::Unsafe => { self.bump(); let b = self.block()?; self.end_block(); ExprKind::Unsafe(b) }
            T::Return => {
                self.bump();
                let v = if self.starts_expr() {
                    let e = self.expr()?;
                    if self.at(&T::Comma) && !self.nested() {
                        let mut v = vec![e];
                        while self.eat(&T::Comma) { v.push(self.expr()?); }
                        let sp = v[0].span.to(self.prev_span());
                        Some(Box::new(mk(sp, ExprKind::Tuple(v))))
                    } else { Some(Box::new(e)) }
                } else { None };
                ExprKind::Return(v)
            }
            T::Raise => { self.bump(); let e = self.expr()?; ExprKind::Raise(Box::new(e)) }
            T::Break => { self.bump(); ExprKind::Break }
            T::Continue => { self.bump(); ExprKind::Continue }
            T::Fn if matches!(self.toks.get(self.pos + 1).map(|t| &t.kind), Some(T::Name(_))) => {
                self.diags.push(Diag::error("E0118", lo, tr!("a declaration cannot be used as an expression", "声明不能当作表达式使用")).help(tr!("write a closure: `(x: int) => x + 1`", "写成闭包：`(x: int) => x + 1`")));
                return Err(());
            }
            T::Fn | T::Dyn => { let t = self.ty()?; ExprKind::TypeLit(t) }
            T::Let | T::Var => {
                self.diags.push(Diag::error("E0118", lo, tr!("a declaration cannot be used as an expression", "声明不能当作表达式使用")));
                return Err(());
            }
            _ => return self.unexpected(tr!("an expression", "表达式")),
        };
        Ok(mk(lo.to(self.prev_span()), kind))
    }
    fn if_tail(&mut self, lo: Span) -> P<Expr> {
        let cond = self.cond()?;
        let then = self.block()?;
        // 单行 then 之后，允许下一行的 else
        if self.at(&T::Newline) && matches!(self.peek_at(1), T::Else | T::Elif) { self.bump(); }
        let els = if self.at(&T::Elif) {
            let elo = self.bump().span;
            let e = self.if_tail(elo)?;
            Some(Block { span: e.span, stmts: vec![Stmt { span: e.span, kind: StmtKind::Expr(e) }] })
        } else if self.at(&T::Else) {
            self.bump();
            if self.at(&T::If) {
                self.diags.push(Diag::error("E0119", self.prev_span().to(self.span()), tr!("write `elif` instead of `else if`", "`else if` 请写成 `elif`")).fix("elif", self.prev_span().to(self.span()), "elif"));
                let elo = self.bump().span;
                let e = self.if_tail(elo)?;
                Some(Block { span: e.span, stmts: vec![Stmt { span: e.span, kind: StmtKind::Expr(e) }] })
            } else { Some(self.block()?) }
        } else { None };
        Ok(mk(lo.to(self.prev_span()), ExprKind::If(Box::new(IfExpr { cond, then, els, let_else: false }))))
    }

    fn fstr(&mut self, pieces: &[FPiece]) -> P<ExprKind> {
        let mut out = vec![];
        for p in pieces {
            match p {
                FPiece::Lit(s) => out.push(FPart::Lit(s.as_str().into())),
                FPiece::Expr { lo, hi, spec, debug } => {
                    let toks = lex_range(self.file, self.src, *lo, *hi, self.diags);
                    let mut sub = Parser { toks, pos: 0, virt: usize::MAX, begin: 0, skip: false, cast: false, binding: false, file: self.file, src: self.src, diags: self.diags };
                    if spec.is_some() && matches!(sub.peek(), T::If | T::Match) {
                        let sp = sub.span();
                        sub.diags.push(Diag::error("E0124", sp, tr!("put this expression in parentheses", "这个表达式要放进括号")).note(tr!("inside `{{…}}` the first `:` starts the format spec", "在 `{{…}}` 里，第一个 `:` 后面是格式说明")).help(tr!("write `{{(if a: b else: c)}}`", "写成 `{{(if a: b else: c)}}`")));
                        return Err(());
                    }
                    let e = sub.expr()?;
                    // Python 的 `{x!r}`
                    if sub.at(&T::Bang) && matches!(sub.peek_at(1), T::Name(n) if matches!(n.as_str(), "r" | "s" | "a")) && sub.peek_at(2) == &T::Eof {
                        let sp = sub.span().to(sub.toks[sub.pos + 1].span);
                        sub.diags.push(Diag::error("E0125", sp, tr!("Heng has no conversion flags", "衡没有 `!r` 这样的转换标记")).fix(tr!("remove it", "去掉它"), sp, ""));
                    } else if !sub.at(&T::Eof) { return sub.unexpected("`}`".into()); }
                    if *debug { out.push(FPart::Lit(format!("{}=", self.src[*lo..*hi].trim()).into())); }
                    let spec = match spec {
                        Some(s) => match parse_spec(s) {
                            Some(s) => Some(s),
                            None => {
                                self.diags.push(Diag::error("E0120", Span::new(self.file, *hi, *hi + s.len() + 1), tr!("invalid format spec `{s}`", "无效的格式说明 `{s}`"))
                                    .help(tr!("format: [[fill]align][sign][0][width][,][.precision][type], e.g. `{{x:>8.2f}}`", "格式：[[填充]对齐][符号][0][宽度][,][.精度][类型]，例如 `{{x:>8.2f}}`")));
                                None
                            }
                        },
                        None => None,
                    };
                    out.push(FPart::Expr(Box::new(e), spec));
                }
            }
        }
        Ok(ExprKind::FStr(out))
    }
}

/// `let 模式 = 值 else: …` 之后的语句都放进成功分支
fn nest_let_else(v: &mut Vec<Stmt>) {
    for i in (0..v.len()).rev() {
        let is = matches!(&v[i].kind, StmtKind::Expr(Expr { kind: ExprKind::If(x), .. }) if x.let_else && x.then.stmts.is_empty());
        if !is { continue; }
        let rest = v.split_off(i + 1);
        let St(span, x) = match v.pop() { Some(Stmt { span, kind: StmtKind::Expr(e) }) => St(span, e), _ => unreachable!() };
        let ExprKind::If(mut f) = x.kind else { unreachable!() };
        if let (Some(a), Some(b)) = (rest.first(), rest.last()) { f.then.span = a.span.to(b.span); }
        f.then.stmts = rest;
        v.push(Stmt { span, kind: StmtKind::Expr(Expr { id: x.id, span: x.span, kind: ExprKind::If(f) }) });
    }
}
struct St(Span, Expr);

pub fn parse_spec(s: &str) -> Option<FSpec> {
    let c: Vec<char> = s.trim_end().chars().collect();
    let mut f = FSpec { fill: ' ', prec: -1, ..Default::default() };
    let al = |c: char| match c { '<' => Some(-1), '>' => Some(1), '^' => Some(2), _ => None };
    let mut i = 0;
    if c.len() >= 2 && al(c[1]).is_some() { f.fill = c[0]; f.align = al(c[1]).unwrap(); i = 2; }
    else if !c.is_empty() && al(c[0]).is_some() { f.align = al(c[0]).unwrap(); i = 1; }
    if i < c.len() && c[i] == '+' { f.sign = true; i += 1; }
    if i < c.len() && c[i] == '#' { f.alt = true; i += 1; }
    if i < c.len() && c[i] == '0' { f.zero = true; i += 1; }
    while i < c.len() && c[i].is_ascii_digit() { f.width = f.width * 10 + c[i].to_digit(10)? as i64; i += 1; }
    if i < c.len() && c[i] == ',' { f.comma = true; i += 1; }
    if i < c.len() && c[i] == '.' {
        i += 1;
        f.prec = 0;
        let s = i;
        while i < c.len() && c[i].is_ascii_digit() { f.prec = f.prec * 10 + c[i].to_digit(10)? as i64; i += 1; }
        if s == i { return None; }
    }
    if i < c.len() { if !"dxXbofeg%sr?".contains(c[i]) { return None; } f.ty = c[i]; i += 1; }
    if i == c.len() { Some(f) } else { None }
}
