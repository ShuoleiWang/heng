//! 补全与参数提示。
//!
//! 光标处的代码往往不完整。做法是在光标处放一个占位名字，把这一行补成能解析的样子，
//! 再让类型检查器照常工作；检查到占位名字时，它会记下当时看得见的东西。
use super::index::*;
use super::{Key, Server};
use crate::base::*;
use crate::json::Json;
use crate::lexer::{is_ident_char, lex, FPiece, T};
use crate::obj;
use crate::sema::*;
use crate::tr;
use crate::ty::ModId;
use std::path::Path;

struct Item { label: String, kind: i64, detail: String, from: String, doc: String, sort: String, insert: Option<String>, edit: Option<Json> }
impl Item {
    fn new(label: &str, kind: i64, sort: &str) -> Item { Item { label: label.into(), kind, detail: String::new(), from: String::new(), doc: String::new(), sort: format!("{sort}{label}"), insert: None, edit: None } }
    fn detail(mut self, s: impl Into<String>) -> Item { self.detail = s.into(); self }
    fn from(mut self, s: impl Into<String>) -> Item { self.from = s.into(); self }
    fn doc(mut self, s: impl Into<String>) -> Item { self.doc = s.into(); self }
    fn insert(mut self, s: impl Into<String>) -> Item { self.insert = Some(s.into()); self }
}
/// 光标处需要哪一类名字
#[derive(Clone, Copy, PartialEq)]
enum Want { Any, Type, Trait, Pattern }
const KIND_METHOD: i64 = 2;
const KIND_FN: i64 = 3;
const KIND_FIELD: i64 = 5;
const KIND_VAR: i64 = 6;
const KIND_TRAIT: i64 = 8;
const KIND_MOD: i64 = 9;
const KIND_ENUM: i64 = 13;
const KIND_KEYWORD: i64 = 14;
const KIND_SNIPPET: i64 = 15;
const KIND_VARIANT: i64 = 20;
const KIND_CONST: i64 = 21;
const KIND_STRUCT: i64 = 22;
const KIND_TYPARAM: i64 = 25;

/// 光标所在的名字的起止位置
pub fn word(s: &str, at: usize) -> (usize, usize) {
    let lo = s[..at].char_indices().rev().take_while(|c| is_ident_char(c.1)).last().map_or(at, |c| c.0);
    let hi = at + s[at..].char_indices().find(|c| !is_ident_char(c.1)).map_or(s.len() - at, |c| c.0);
    (lo, hi)
}
/// 注释、字符串里不补全；f-string 的 `{…}` 里可以
fn in_text(s: &str, at: usize) -> bool {
    let (toks, comments) = lex(0, s, &mut Diags::default());
    let at = at as u32;
    if comments.iter().any(|c| c.lo < at && at <= c.hi) { return true; }
    toks.iter().any(|t| t.span.lo < at && at < t.span.hi && match &t.kind { T::Str(_) | T::Char(_) => true, T::FStr(v) => !v.iter().any(|p| matches!(p, FPiece::Expr { lo, hi, .. } if *lo as u32 <= at && at <= *hi as u32)), _ => false })
}
/// 在光标处放占位名字，并补上这一行缺少的部分；返回新的内容和占位名字的位置
pub fn patch(s: &str, at: usize) -> (String, usize) {
    let (lo, hi) = word(s, at);
    let end = hi + s[hi..].find('\n').unwrap_or(s.len() - hi);
    let start = s[..lo].rfind('\n').map_or(0, |i| i + 1);
    let mut o = String::from(&s[..lo]);
    o.push_str(PROBE);
    let mut tail = s[hi..end].trim_end().to_string();
    // 全文里多出来的左括号，多半就在这一行
    let depth = |t: &str| { let (toks, _) = lex(0, t, &mut Diags::default()); let mut v = vec![]; for t in &toks { match t.kind { T::LParen => v.push(')'), T::LBracket => v.push(']'), T::LBrace => v.push('}'), T::RParen | T::RBracket | T::RBrace => { v.pop(); } _ => {} } } v };
    if !depth(s).is_empty() { let line = format!("{}{PROBE}{tail}", &s[start..lo]); for c in depth(&line).into_iter().rev() { tail.push(c); } }
    let line = s[start..lo].trim_start();
    let first = line.split(|c: char| !is_ident_char(c)).next().unwrap_or("");
    let first = if first.is_empty() && !line.is_empty() { "" } else { first };
    let indent = |l: &str| l.len() - l.trim_start().len();
    let deeper = s[end..].split('\n').skip(1).find(|l| !l.trim().is_empty()).map_or(false, |l| indent(l) > indent(&s[start..end]));
    let closed = tail.contains(':') || line.contains(": ") || line.ends_with(':');
    if matches!(first, "for" | "while" | "if" | "elif" | "case" | "fn" | "impl" | "struct" | "enum" | "trait") && !(closed && first != "fn") && !tail.trim_end().ends_with(':') { tail.push_str(if deeper { ":" } else { ": pass" }); }
    if first == "match" && !tail.ends_with(':') { tail.push_str(if deeper { ":" } else { ":\n" }); if !deeper { tail.push_str(&" ".repeat(indent(&s[start..end]) + 4)); tail.push_str("case _: pass"); } }
    if matches!(first, "let" | "var" | "const") && !line.contains('=') && line.contains(':') && !tail.contains('=') { tail.push_str(" = 0"); }
    o.push_str(&tail);
    o.push_str(&s[end..]);
    (o, lo)
}

impl Server {
    pub fn completion(&mut self, path: &Path, at: &Json) -> Option<Json> {
        let text = self.text(path)?;
        let f = SourceFile::new(String::new(), &text, false);
        let at = offset(&f, at) as usize;
        if in_text(&text, at) { return None; }
        let (lo, hi) = word(&text, at);
        let line = &text[text[..lo].rfind('\n').map_or(0, |i| i + 1)..lo];
        let call = text[hi..].starts_with('(');
        let call = call || line.starts_with("from ") && line.contains(" import");
        let mut items: Vec<Item> = vec![];
        if line.trim_start() == "@" { for (n, d) in ATTRS { items.push(Item::new(n, KIND_KEYWORD, "0").doc(tr_doc(d))); } return Some(self.items(items, &f, lo, hi, call)); }
        // import 后面的模块路径
        let t = line.trim_start();
        if let Some(p) = t.strip_prefix("import ").or_else(|| t.strip_prefix("from ")).filter(|p| !p.contains(' ')) { self.modules(path, p, &mut items); return Some(self.items(items, &f, lo, hi, true)); }
        if t.starts_with("from ") && !t.contains(" import") { items.push(Item::new("import", KIND_KEYWORD, "0")); return Some(self.items(items, &f, lo, hi, true)); }
        let (new, at) = patch(&text, at);
        let key = self.key(path);
        let a = self.analyze(&key, Some((path, new, at))).ok()?;
        let seen = a.p.probe.take();
        let stmt = line.trim().is_empty();
        let has = |f: fn(&Seen) -> bool| seen.iter().any(f);
        if has(|s| matches!(s, Seen::Member(_) | Seen::Type(..) | Seen::Module(..))) {
            for s in &seen {
                match s {
                    Seen::Member(v) => for m in v { items.push(self.member(&a, m)); },
                    Seen::Type(t, v) => {
                        if let crate::ty::TyKind::Adt(ad, args) = t.kind() { let d = a.p.adt(*ad); if d.is_enum { for v in &d.variants { items.push(variant(&a.p, v, args, "0")); } } }
                        for m in v { let mut i = self.member(&a, m); if m.f.map_or(false, |f| a.p.func(f).has_self) { i.sort = format!("5{}", i.sort); } items.push(i); }
                    }
                    Seen::Module(m, from) => self.scope(&a, *m, *from, &mut items, "1", Want::Any),
                    _ => {}
                }
            }
        } else {
            for s in &seen {
                match s {
                    Seen::Named(v) => for (n, t) in v { items.push(Item::new(&format!("{n}="), KIND_FIELD, "00").detail(format!(": {t}")).insert(format!("{n}="))); },
                    Seen::Value { locals, want, module, generics } => {
                        for (n, t, k) in locals {
                            if n.starts_with('·') { continue; }
                            let good = want.as_ref().map_or(false, |w| w == t);
                            items.push(Item::new(n, KIND_VAR, if good { "0" } else { "1" }).detail(format!(": {t}")).from(match k { VarKind::Var | VarKind::PatMut | VarKind::ParamMut => tr!("can be changed", "可修改"), _ => String::new() }));
                        }
                        for g in generics { items.push(Item::new(g, KIND_TYPARAM, "2")); }
                        self.scope(&a, *module, *module, &mut items, "2", Want::Any);
                        for k in ["true", "false", "not", "match", "if", "own", "mut", "ref", "unsafe"] { items.push(Item::new(k, KIND_KEYWORD, "4")); }
                        if stmt { statements(&mut items); }
                        self.importable(path, &a, *module, &f, &mut items);
                    }
                    Seen::TypeName { module, generics } => {
                        // `dyn |` 和 `impl |` 后面是 trait
                        if line.trim_end().ends_with("dyn") || line.trim_start().starts_with("impl") && !line.contains(" for ") { self.scope(&a, *module, *module, &mut items, "1", Want::Trait); continue; }
                        for g in generics { items.push(Item::new(g, KIND_TYPARAM, "0")); }
                        for k in ["ref", "mut", "own", "fn", "dyn", "Self"] { items.push(Item::new(k, KIND_KEYWORD, "4")); }
                        self.scope(&a, *module, *module, &mut items, "1", Want::Type);
                    }
                    Seen::Pattern(t, module) => {
                        let mut t = *t;
                        while let crate::ty::TyKind::Ref(_, i) = t.kind() { t = *i; }
                        if let crate::ty::TyKind::Adt(ad, args) = t.kind() { let d = a.p.adt(*ad); if d.is_enum { for v in &d.variants { items.push(variant(&a.p, v, args, "0")); } } }
                        if t == crate::ty::Ty::bool() { for k in ["true", "false"] { items.push(Item::new(k, KIND_KEYWORD, "0")); } }
                        items.push(Item::new("_", KIND_KEYWORD, "1").doc(tr!("everything else", "其他所有情况")));
                        self.scope(&a, *module, *module, &mut items, "3", Want::Pattern);
                    }
                    _ => {}
                }
            }
            // 占位名字没有被检查到：只给出关键字
            if seen.is_empty() && stmt { statements(&mut items); toplevel(&mut items); }
            else if stmt && line.is_empty() { toplevel(&mut items); }
        }
        Some(self.items(items, &f, lo, hi, call))
    }
    /// 去掉重复，转换成协议的格式
    fn items(&self, v: Vec<Item>, f: &SourceFile, lo: usize, hi: usize, call: bool) -> Json {
        let mut seen = std::collections::HashSet::new();
        let r = range(f, Span::new(0, lo, hi));
        let out: Vec<Json> = v.into_iter().filter(|i| i.label != PROBE && seen.insert((i.label.clone(), i.from.starts_with("import ") || i.from.starts_with("from ")))).map(|i| {
            let plain = i.label.clone();
            let ins = i.insert.filter(|s| self.snippets || !s.contains('$'));
            // 后面已经有括号：只补名字
            let ins = match ins { Some(s) if call && s.starts_with(&format!("{plain}(")) => None, x => x };
            let snip = ins.as_ref().map_or(false, |s| s.contains('$'));
            let mut j = vec![("label".to_string(), Json::from(i.label)), ("kind".into(), i.kind.into()), ("sortText".into(), i.sort.into()),
                ("textEdit".into(), obj! { "range": r.clone(), "newText": ins.unwrap_or(plain) })];
            if snip { j.push(("insertTextFormat".into(), 2.into())); }
            if !i.detail.is_empty() || !i.from.is_empty() { j.push(("labelDetails".into(), obj! { "detail": i.detail.clone(), "description": i.from.clone() })); j.push(("detail".into(), (if i.detail.is_empty() { i.from } else { i.detail }).trim_start_matches(": ").into())); }
            if !i.doc.is_empty() { j.push(("documentation".into(), obj! { "kind": "markdown", "value": i.doc })); }
            if let Some(e) = i.edit { j.push(("additionalTextEdits".into(), Json::Arr(vec![e]))); }
            Json::Obj(j)
        }).collect();
        obj! { "isIncomplete": false, "items": out }
    }
    fn member(&self, a: &Analysis, m: &Member) -> Item {
        let doc = m.doc.as_ref().map_or(String::new(), |d| d.to_string());
        let Some(f) = m.f else { return Item::new(&m.name, KIND_FIELD, &format!("{}0", m.depth)).detail(m.detail.clone()).doc(doc) };
        let d = a.p.func(f);
        // 每个类型都有的方法排在后面
        let common = matches!(d.name.as_str(), "eq" | "cmp" | "hash" | "show" | "lt" | "le" | "gt" | "ge" | "ne" | "deref" | "deref_mut" | "at" | "at_mut" | "at_end" | "at_end_mut" | "slice_end" | "set_at" | "drop")
            // 有对应运算符的方法：平时写的是 `a + b`
            || matches!(d.container, Container::Trait(t) if a.p.module(a.p.tr(t).module).is_core && matches!(a.p.tr(t).name.as_str(), "Add" | "Sub" | "Mul" | "Div" | "Rem" | "BitOr" | "BitAnd" | "BitXor" | "Neg" | "AddAssign" | "SubAssign" | "MulAssign" | "DivAssign"));
        let from = match d.container { Container::Trait(t) => a.p.tr(t).name.to_string(), _ if m.depth > 0 => a.origin(d.module), _ => String::new() };
        Item::new(&m.name, KIND_METHOD, &format!("{}{}", m.depth, if common { "9" } else { "1" })).detail(m.detail.clone()).from(from).doc(doc).insert(if m.params.is_empty() { format!("{}()", m.name) } else { format!("{}($0)", m.name) })
    }
    /// 模块 m 里能用的名字
    fn scope(&self, a: &Analysis, m: ModId, from: ModId, out: &mut Vec<Item>, sort: &str, want: Want) {
        let p = &a.p;
        let whole = m == from;
        let mut list: Vec<(Sym, Def, bool)> = p.module(m).scope.iter().filter(|(n, _)| whole || !n.starts_with('_') && !p.module(m).imported.contains_key(n)).map(|(n, d)| (*n, *d, false)).collect();
        if whole { if let Some(q) = p.prelude { list.extend(p.module(q).scope.iter().map(|(n, d)| (*n, *d, true))); } }
        list.sort_by_key(|x| (x.2, x.0.as_str()));
        for (n, d, pre) in list {
            // 最可能需要的排在前面；None 表示这里用不上
            let rank = match (want, d) {
                (_, Def::Fn(f)) if !whole && p.func(f).decl.is_extern => None,
                (Want::Any, Def::Trait(_)) => Some(6), (Want::Any, Def::Mod(_)) => Some(2), (Want::Any, _) => Some(0),
                (Want::Trait, Def::Trait(_)) => Some(0), (Want::Trait, Def::Mod(_)) => Some(3), (Want::Trait, _) => None,
                (Want::Type, Def::Adt(_) | Def::Alias(_) | Def::Prim(_)) => Some(0), (Want::Type, Def::Mod(_)) => Some(3), (Want::Type, Def::Trait(_)) => Some(6), (Want::Type, _) => None,
                (Want::Pattern, Def::Adt(_) | Def::Variant(..) | Def::Const(_)) => Some(0), (Want::Pattern, Def::Mod(_)) => Some(3), (Want::Pattern, _) => None,
            };
            let Some(rank) = rank else { continue };
            let s = format!("{sort}{}", rank + pre as i32);
            let (_, doc, _) = a.describe(Target::Def(d)).unwrap_or_default();
            let i = match d {
                Def::Fn(f) => { let fd = p.func(f); let ps: Vec<String> = (0..fd.params.len()).map(|i| p.show_param(fd, i, &[])).collect(); Item::new(&n, KIND_FN, &s).detail(format!("({}){}", ps.join(", "), if fd.ret.is_unit() { String::new() } else { format!(" -> {}", p.show(fd.ret)) })).insert(if ps.is_empty() { format!("{n}()") } else { format!("{n}($0)") }) }
                Def::Builtin(_) => Item::new(&n, KIND_FN, &s).detail("(…)").insert(format!("{n}($0)")),
                Def::Adt(x) => { let k = p.adt(x); Item::new(&n, if k.is_enum { KIND_ENUM } else { KIND_STRUCT }, &s).detail(p.show_generics(&k.generics)) }
                Def::Variant(x, v) => { let k = &p.adt(x).variants[v as usize]; let args: Vec<_> = p.adt(x).generics.iter().enumerate().map(|(i, g)| crate::ty::Ty::new(crate::ty::TyKind::Param(i as u32, g.name))).collect(); variant(p, k, &args, &s) }
                Def::Trait(_) => Item::new(&n, KIND_TRAIT, &s),
                Def::Const(c) => Item::new(&n, KIND_CONST, &s).detail(format!(": {}", p.show(p.consts[c.i()].ty))),
                Def::Alias(_) | Def::Prim(_) => Item::new(&n, KIND_STRUCT, &s),
                Def::Mod(_) => Item::new(&n, KIND_MOD, &s),
            };
            out.push(i.doc(doc));
        }
    }
    /// 还没有 import 的标准库名字；选中后自动加上 import
    fn importable(&mut self, path: &Path, a: &Analysis, m: ModId, f: &SourceFile, out: &mut Vec<Item>) {
        self.load_std_names();
        if matches!(self.key(path), Key::Std(_)) { return; }
        let has = |n: &str| a.p.module(m).scope.contains_key(&Sym::new(n)) || a.p.prelude.map_or(false, |q| a.p.module(q).scope.contains_key(&Sym::new(n)));
        let (at, nl) = self.import_line(f);
        for (md, n, k, doc) in &self.std_names {
            let name = if n.is_empty() { md } else { n };
            if has(name) { continue; }
            let what = if n.is_empty() { format!("import std.{md}") } else { format!("from std.{md} import {n}") };
            let mut i = Item::new(name, *k, "9").from(what.clone()).doc(doc.clone());
            i.edit = Some(obj! { "range": range(f, Span { file: 0, lo: at, hi: at }), "newText": format!("{nl}{what}\n") });
            out.push(i);
        }
    }
    /// 标准库里全部公开的名字（第一次用到时才读取）
    pub fn load_std_names(&mut self) {
        if self.std_names.is_empty() {
            let l = Loader::new();
            for name in Loader::std_modules().into_iter().filter(|m| !m.starts_with("core/") && m != "prelude") {
                let Some((_, s)) = l.find(0, &[Sym::new(&name)]) else { continue };
                let md = crate::parser::parse(0, &s, &mut Diags::default());
                self.std_names.push((name.clone(), String::new(), KIND_MOD, md.doc.as_ref().map_or(String::new(), |d| d.to_string())));
                for it in &md.items {
                    use crate::ast::Item::*;
                    let (n, k, d) = match it { Fn(d) if !d.is_extern => (d.name, KIND_FN, &d.doc), Struct(d) => (d.name, KIND_STRUCT, &d.doc), Enum(d) => (d.name, KIND_ENUM, &d.doc), Trait(d) => (d.name, KIND_TRAIT, &d.doc), Const(d) => (d.name, KIND_CONST, &d.doc), _ => continue };
                    if !n.name.starts_with('_') { self.std_names.push((name.clone(), n.name.to_string(), k, d.as_ref().map_or(String::new(), |d| d.to_string()))); }
                }
            }
        }
    }
    /// `import a.b.|`：可以写的下一段
    fn modules(&self, path: &Path, typed: &str, out: &mut Vec<Item>) {
        let base: Vec<&str> = typed.split('.').collect();
        let base = &base[..base.len() - 1];
        if base.first() == Some(&"std") {
            for m in Loader::std_modules() { if !m.starts_with("core/") && m != "prelude" { let doc = self.std_names.iter().find(|x| x.0 == m && x.1.is_empty()).map_or("", |x| &x.3); out.push(Item::new(&m, KIND_MOD, "0").doc(doc)); } }
            return;
        }
        if base.is_empty() { out.push(Item::new("std", KIND_MOD, "1").doc(tr!("the standard library", "标准库"))); }
        let root = crate::project::find_root(path);
        let mut dir = match &root { Some(r) => r.join("src"), None => path.parent().unwrap_or(Path::new("/")).to_path_buf() };
        let top = base.is_empty();
        let mut base = base;
        if let (Some(first), Some(_)) = (base.first(), &root) {
            // 依赖的包，或者测试里引用自己所在的包
            if let Ok(u) = self.unit(&self.key(path), None) {
                let pk = &u.loader.pkgs[1];
                let to = pk.deps.get(&Sym::new(first)).map(|i| u.loader.pkgs[*i].root.clone()).or_else(|| (pk.name == *first && !path.starts_with(&dir)).then(|| dir.clone()));
                if let Some(d) = to { dir = d; base = &base[1..]; }
            }
        }
        if let (Some(r), true) = (&root, top) { if let Ok(m) = crate::pkg::manifest::Manifest::load(r) { for d in m.deps.iter().chain(&m.dev) { out.push(Item::new(&d.name, KIND_MOD, "0").from("heng.toml")); } if r.join("src/lib.heng").exists() && !path.starts_with(&dir) { out.push(Item::new(&m.name, KIND_MOD, "0")); } } }
        for e in std::fs::read_dir(base.iter().fold(dir, |d, b| d.join(b))).into_iter().flatten().flatten() {
            let n = e.file_name().to_string_lossy().into_owned();
            if e.path() == path || n.starts_with('.') { continue; }
            if let Some(m) = n.strip_suffix(".heng") { if m != "main" && m != "lib" { out.push(Item::new(m, KIND_MOD, "0")); } } else if e.path().is_dir() && root.is_some() { out.push(Item::new(&n, KIND_MOD, "0")); }
        }
    }

    /// 参数提示
    pub fn signature(&mut self, path: &Path, at: &Json) -> Option<Json> {
        let text = self.text(path)?;
        let f = SourceFile::new(String::new(), &text, false);
        let at = offset(&f, at) as usize;
        if in_text(&text, at) && !text[..at].ends_with('"') { let (toks, _) = lex(0, &text, &mut Diags::default()); if !toks.iter().any(|t| (t.span.lo as usize) < at && at < t.span.hi as usize && matches!(t.kind, T::Str(_) | T::FStr(_))) { return None; } }
        // 找到光标外面最近的、没有闭合的左括号
        let (toks, _) = lex(0, &text, &mut Diags::default());
        let n = toks.iter().position(|t| t.span.lo as usize >= at).unwrap_or(toks.len());
        let (mut depth, mut commas, mut open, mut named) = (0, 0, None, None);
        for k in (0..n).rev() {
            match &toks[k].kind {
                T::RParen | T::RBracket | T::RBrace => depth += 1,
                T::LParen if depth == 0 && k > 0 && matches!(toks[k - 1].kind, T::Name(_) | T::RBracket) => { open = Some(k); break; }
                // 元组、列表字面量里面：提示外层的调用
                T::LParen | T::LBracket | T::LBrace if depth == 0 => { commas = 0; named = None; }
                T::LParen | T::LBracket | T::LBrace => depth -= 1,
                T::Comma if depth == 0 => commas += 1,
                T::Eq if depth == 0 && commas == 0 && k > 0 => if let T::Name(x) = &toks[k - 1].kind { named = Some(*x); },
                _ => {}
            }
        }
        let open = open?;
        let name = if let T::RBracket = toks[open - 1].kind { let mut d = 0; let mut k = open - 1; loop { match toks[k].kind { T::RBracket => d += 1, T::LBracket => { d -= 1; if d == 0 { break; } } _ => {} } if k == 0 { return None; } k -= 1; } k.checked_sub(1)? } else { open - 1 };
        let lp = toks[open].span.hi as usize;
        // 去掉实参再分析，这样写了一半的实参不会影响结果
        let mut depth = 0;
        let mut close = None;
        for t in &toks[open..] { match t.kind { T::LParen | T::LBracket | T::LBrace => depth += 1, T::RParen | T::RBracket | T::RBrace => { depth -= 1; if depth == 0 { close = Some(t.span.lo as usize); break; } } T::Newline if depth == 1 && close.is_none() => break, _ => {} } }
        let rest = match close { Some(c) => text[c..].to_string(), None => format!("){}", &text[at + text[at..].find('\n').unwrap_or(text.len() - at)..]) };
        let new = format!("{}{rest}", &text[..lp]);
        let key = self.key(path);
        let a = self.analyze(&key, Some((path, new, lp - 1))).ok()?;
        let file = a.file(path)?;
        let (_, t) = a.target_at(file, toks[name].span.lo)?;
        let p = &a.p;
        let field = |f: &FieldDef| (format!("{}: {}{}", f.name, p.show(f.ty), if f.default.is_some() { " = …" } else { "" }), f.name, f.doc.clone());
        let func = |f: crate::ty::FnId, skip: bool| { let d = p.func(f); (((skip && d.has_self) as usize..d.params.len()).map(|i| (p.show_param(d, i, &[]), d.params[i].name, None)).collect::<Vec<_>>(), d.decl.doc.clone(), if d.ret.is_unit() { String::new() } else { format!(" -> {}", p.show(d.ret)) }) };
        let (title, (params, doc, ret)) = match t {
            Target::Def(Def::Fn(f)) => (p.fn_path(f), func(f, !matches!(toks.get(name.wrapping_sub(2)).map(|t| &t.kind), Some(T::Name(n)) if n.starts_with(|c: char| c.is_uppercase())))),
            Target::Def(Def::Adt(x)) => match p.adt(x).methods.iter().find(|m| p.func(**m).name.as_str() == "new" && !p.func(**m).has_self) { Some(f) => (p.adt(x).name.to_string(), func(*f, false)), None => (p.adt(x).name.to_string(), (p.adt(x).variants[0].fields.iter().filter(|f| !f.name.starts_with('_')).map(field).collect(), p.adt(x).doc.clone(), String::new())) },
            Target::Def(Def::Variant(x, v)) => { let v = &p.adt(x).variants[v as usize]; (v.name.to_string(), (v.fields.iter().map(field).collect(), v.doc.clone(), String::new())) }
            Target::Def(Def::Builtin(_)) => (tr!("print", "print"), (vec![("…".to_string(), Sym::new("…"), None), ("sep: str = \" \"".into(), Sym::new("sep"), None), ("end: str = \"\\n\"".into(), Sym::new("end"), None)], None, String::new())),
            Target::Var(s, t, _) => { let crate::ty::TyKind::Fn(ps, r) = a.var(s).map_or(t, |v| v.ty).kind() else { return None }; (p.sm.snippet(s).to_string(), (ps.iter().map(|(m, t)| (format!("{}{}", m.prefix(), p.show(*t)), Sym::new(""), None)).collect(), None, if r.is_unit() { String::new() } else { format!(" -> {}", p.show(*r)) })) }
            _ => return None,
        };
        let mut label = format!("{title}(");
        let mut out = vec![];
        let units = |s: &str| s.encode_utf16().count();
        for (i, (s, _, d)) in params.iter().enumerate() {
            if i > 0 { label.push_str(", "); }
            let lo = units(&label);
            label.push_str(s);
            out.push(obj! { "label": Json::Arr(vec![lo.into(), units(&label).into()]), "documentation": d.as_ref().map(|d| d.to_string()) });
        }
        label.push(')');
        label.push_str(&ret);
        let active = named.and_then(|n| params.iter().position(|p| p.1 == n)).unwrap_or(if title == "print" { 0 } else { commas });
        let doc = doc.map(|d| obj! { "kind": "markdown", "value": d.to_string() });
        Some(obj! { "signatures": Json::Arr(vec![obj! { "label": label, "documentation": doc, "parameters": out }]), "activeSignature": 0, "activeParameter": active })
    }
}
fn variant(p: &Program, v: &VariantDef, args: &[crate::ty::Ty], sort: &str) -> Item {
    let f: Vec<String> = v.fields.iter().map(|f| format!("{}: {}", f.name, p.show(f.ty.subst(args)))).collect();
    let i = Item::new(&v.name, KIND_VARIANT, sort).doc(v.doc.as_ref().map_or(String::new(), |d| d.to_string()));
    if f.is_empty() { i } else { i.detail(format!("({})", f.join(", "))).insert(format!("{}({})", v.name, v.fields.iter().enumerate().map(|(i, f)| format!("${{{}:{}}}", i + 1, f.name)).collect::<Vec<_>>().join(", "))) }
}
fn statements(v: &mut Vec<Item>) {
    for (k, s) in [("let", "let ${1:名字} = $0"), ("var", "var ${1:名字} = $0"), ("for", "for ${1:x} in ${2:xs}:\n    $0"), ("while", "while ${1:条件}:\n    $0"), ("if", "if ${1:条件}:\n    $0"), ("if let", "if let Some(${1:x}) = ${2:值}:\n    $0"), ("match", "match ${1:值}:\n    case ${2:模式}: $0"), ("return", "return $0"), ("raise", "raise $0"), ("assert", "assert $0"), ("break", "break"), ("continue", "continue"), ("pass", "pass")] {
        let s = if lang_zh() { s.to_string() } else { s.replace("名字", "name").replace("条件", "condition").replace("值", "value").replace("模式", "pattern") };
        v.push(Item::new(k, if s.contains('$') { KIND_SNIPPET } else { KIND_KEYWORD }, "4").insert(s));
    }
}
fn toplevel(v: &mut Vec<Item>) {
    for (k, s) in [("fn", "fn ${1:名字}($2):\n    $0"), ("fn main", "fn main():\n    $0"), ("struct", "struct ${1:名字}:\n    $0"), ("enum", "enum ${1:名字}:\n    $0"), ("trait", "trait ${1:名字}:\n    $0"), ("impl", "impl ${1:Trait} for ${2:类型}:\n    $0"), ("const", "const ${1:名字}: ${2:int} = $0"), ("import", "import $0"), ("from", "from ${1:std} import $0"), ("test", "test \"${1:名字}\":\n    $0"), ("type", "type ${1:名字} = $0")] {
        let s = if lang_zh() { s.to_string() } else { s.replace("名字", "name").replace("类型", "Type") };
        v.push(Item::new(k, KIND_SNIPPET, "3").insert(s));
    }
}
const ATTRS: &[(&str, (&str, &str))] = &[
    ("track_caller", ("errors report the caller's position", "出错时报告调用者的位置")), ("unique", ("never copied implicitly", "不会被隐式复制")), ("view", ("the type borrows from something else", "这个类型借用了别处的内容")),
    ("single_thread", ("cannot be given to another thread", "不能交给别的线程")), ("interior", ("contents can change through a read-only borrow", "内容可以通过只读借用修改")),
    ("c_layout", ("fields are laid out in order, as in C", "字段按顺序排列，与 C 相同")),
    ("thread", ("the closure runs on its own thread", "闭包会交给独立的线程")), ("parallel", ("the closure runs on several threads before the call returns", "多个线程同时调用闭包，返回前全部结束")), ("link", ("C library that contains the function", "函数所在的 C 库")), ("symbol", ("name of the function in C", "函数在 C 里的名字")),
];
fn tr_doc(d: &(&str, &str)) -> String { if lang_zh() { d.1.into() } else { d.0.into() } }
