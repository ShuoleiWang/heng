//! 悬停、跳转、引用、改名、大纲、着色、内嵌提示、快速修复……
use super::index::*;
use super::{Key, Server};
use crate::ast::*;
use crate::base::*;
use crate::json::Json;
use crate::obj;
use crate::sema::infer::Infer;
use crate::sema::*;
use crate::tr;
use crate::ty::*;
use std::collections::{BTreeMap, HashMap};
use std::path::{Path, PathBuf};
use std::rc::Rc;

pub const TOKEN_TYPES: &[&str] = &["namespace", "type", "struct", "enum", "interface", "typeParameter", "parameter", "variable", "property", "enumMember", "function", "method"];
pub const TOKEN_MODS: &[&str] = &["declaration", "readonly", "defaultLibrary", "mutable"];

/// 编译器的诊断 → LSP
pub fn diagnostic(a: &Analysis, d: &Diag) -> Json {
    let f = a.src(d.span.file);
    let mut msg = d.msg.clone();
    if !d.label.is_empty() { msg.push_str(&format!("\n{}", d.label)); }
    for n in &d.notes { msg.push_str(&format!("\n{}{n}", tr!("note: ", "说明："))); }
    for h in &d.helps { msg.push_str(&format!("\n{}{h}", tr!("help: ", "建议："))); }
    for x in &d.fixes { if !d.helps.contains(&x.title) { msg.push_str(&format!("\n{}{}", tr!("help: ", "建议："), x.title)); } }
    let related: Vec<Json> = d.labels.iter().filter(|l| (l.0.file as usize) < a.paths.len()).map(|(s, m)| obj! { "location": location(a, *s), "message": m.clone() }).collect();
    // 1 = 不需要的代码，编辑器会显示成灰色
    let tags: Vec<Json> = if matches!(d.code, "W0201" | "W0204" | "W0205") { vec![1.into()] } else { vec![] };
    let mut sp = d.span;
    // 跨很多行的位置只标出第一行
    let (l, _) = f.line_col(sp.lo);
    if f.line_col(sp.hi).0 > l && tags.is_empty() { sp.hi = f.lines[l] + f.line_text(l).len() as u32; }
    obj! { "range": range(f, sp), "severity": if d.level == Level::Error { 1 } else { 2 }, "code": d.code, "source": "heng", "message": msg, "relatedInformation": related, "tags": tags }
}
fn location(a: &Analysis, s: Span) -> Json { obj! { "uri": uri(&a.paths[s.file as usize]), "range": range(a.src(s.file), s) } }
/// 几次分析里可能有同一个位置：去掉重复
fn unique(v: Vec<Json>) -> Json { let mut seen = std::collections::HashSet::new(); Json::Arr(v.into_iter().filter(|j| seen.insert(j.to_string())).collect()) }
fn adts(t: Ty, out: &mut Vec<AdtId>) {
    match t.kind() {
        TyKind::Adt(a, v) => { out.push(*a); for t in v { adts(*t, out); } }
        TyKind::Ref(_, t) | TyKind::Ptr(t) => adts(*t, out),
        TyKind::Tuple(v) => for t in v { adts(*t, out); },
        _ => {}
    }
}

impl Server {
    fn at(&mut self, f: &Path, at: &Json) -> Option<(Rc<Analysis>, u32, Span, Target)> {
        let (a, id) = self.analysis(f)?;
        let (s, t) = a.target_at(id, offset(a.src(id), at))?;
        Some((a, id, s, t))
    }
    pub fn hover(&mut self, f: &Path, at: &Json) -> Option<Json> {
        let (a, id) = self.analysis(f)?;
        let src = a.src(id).clone();
        let off = offset(&src, at);
        let (sp, text) = match a.target_at(id, off) {
            Some((s, t)) => (s, a.hover(t)?),
            None => { let (lo, hi) = super::complete::word(&src.text, off as usize); (Span::new(id, lo, hi), super::index::keyword(&src.text[lo..hi])?) }
        };
        Some(obj! { "contents": obj! { "kind": "markdown", "value": text }, "range": range(&src, sp) })
    }
    pub fn definition(&mut self, f: &Path, at: &Json) -> Option<Json> {
        let (a, _, _, t) = self.at(f, at)?;
        Some(location(&a, a.decl(t)?))
    }
    pub fn type_definition(&mut self, f: &Path, at: &Json) -> Option<Json> {
        let (a, _, _, t) = self.at(f, at)?;
        let ty = match t {
            Target::Var(s, t, _) => a.var(s).map_or(t, |v| v.ty),
            Target::Field(x, v, i) => a.p.adt(x).variants[v as usize].fields[i as usize].ty,
            Target::Def(Def::Fn(f)) => a.p.func(f).ret,
            Target::Def(Def::Const(c)) => a.p.consts[c.i()].ty,
            Target::Def(Def::Variant(x, _)) => return Some(location(&a, a.p.adt(x).span)),
            Target::Param(s) => a.p.fns.iter().flat_map(|f| &f.params).find(|q| q.span == s)?.ty,
            t => return Some(location(&a, a.decl(t)?)),
        };
        let mut v = vec![];
        adts(ty, &mut v);
        let user: Vec<AdtId> = v.iter().copied().filter(|x| !a.p.is_std_mod(a.p.adt(*x).module)).collect();
        Some(unique(if user.is_empty() { v.truncate(1); v } else { user }.into_iter().map(|x| location(&a, a.p.adt(x).span)).collect()))
    }
    pub fn implementation(&mut self, f: &Path, at: &Json) -> Option<Json> {
        let (a, _, _, t) = self.at(f, at)?;
        let mut fam = a.family(t);
        let mut out: Vec<Span> = vec![];
        match t {
            Target::Def(Def::Trait(t)) => out.extend(a.p.trait_impls.get(&t).into_iter().flatten().map(|i| a.p.imp(*i)).filter(|i| !i.derived && !i.dead).map(|i| i.span)),
            Target::Def(Def::Adt(x)) => out.extend(a.p.impls.iter().filter(|i| !i.derived && !i.dead && i.trait_ref.is_some() && matches!(i.self_ty.kind(), TyKind::Adt(y, _) if *y == x)).map(|i| i.span)),
            Target::Def(Def::Fn(f)) => { if fam.len() > 1 { if let Container::Impl(_) = a.p.func(f).container { let me = a.decl(t)?; if let Some(tr) = a.p.trait_methods.get(&a.p.func(f).name) { fam.retain(|s| *s == me || !tr.iter().any(|x| a.p.func(x.1).decl.name.span == *s)); } } else { let me = a.decl(t)?; fam.retain(|s| *s != me); } } out = fam; }
            t => out.extend(a.decl(t)),
        }
        // impl 块只标出第一行
        Some(unique(out.into_iter().map(|s| { let f = a.src(s.file); let l = f.line_col(s.lo).0; let end = f.lines[l] + f.line_text(l).len() as u32; location(&a, Span { hi: s.hi.min(end), ..s }) }).collect()))
    }
    /// 光标处名字的全部引用：（文件, 位置），含定义
    fn occurrences(&mut self, f: &Path, at: &Json) -> Option<(Rc<Analysis>, Target, Vec<(PathBuf, Rc<SourceFile>, Span, bool)>)> {
        let (a, _, _, t) = self.at(f, at)?;
        let fam: Vec<(PathBuf, Span)> = a.family(t).into_iter().map(|s| (a.paths[s.file as usize].clone(), s)).collect();
        // 局部变量不会出现在别处
        let local = match t { Target::Var(..) => true, Target::Param(s) => !a.p.fns.iter().any(|f| f.params.iter().any(|q| q.span == s)), _ => false };
        let all = if local { vec![a.clone()] } else { self.everything(f) };
        let mut out: Vec<(PathBuf, Rc<SourceFile>, Span, bool)> = vec![];
        for x in all {
            let mine: Vec<Span> = fam.iter().filter_map(|(p, s)| x.file(p).map(|id| Span { file: id, ..*s })).collect();
            for s in x.references(&mine, true) {
                let p = &x.paths[s.file as usize];
                if !out.iter().any(|o| o.2.lo == s.lo && o.0 == *p) { out.push((p.clone(), x.src(s.file).clone(), s, mine.contains(&s))); }
            }
        }
        out.sort_by(|a, b| (&a.0, a.2.lo).cmp(&(&b.0, b.2.lo)));
        Some((a, t, out))
    }
    pub fn references(&mut self, f: &Path, at: &Json, decl: bool) -> Option<Json> {
        let (_, _, v) = self.occurrences(f, at)?;
        Some(Json::Arr(v.into_iter().filter(|o| decl || !o.3).map(|(p, s, sp, _)| obj! { "uri": uri(&p), "range": range(&s, sp) }).collect()))
    }
    pub fn highlight(&mut self, f: &Path, at: &Json) -> Option<Json> {
        let (a, id, _, t) = self.at(f, at)?;
        Some(Json::Arr(a.references(&a.family(t), true).into_iter().filter(|s| s.file == id).map(|s| obj! { "range": range(a.src(id), s), "kind": if Some(s) == a.decl(t) { 3 } else { 2 } }).collect()))
    }

    // ------------------------------------------------------------ 改名

    pub fn prepare_rename(&mut self, f: &Path, at: &Json) -> Result<Json, String> {
        let (a, id, s, t) = self.at(f, at).ok_or_else(|| tr!("nothing here can be renamed", "这里没有可以改名的东西"))?;
        self.renamable(&a, t)?;
        Ok(obj! { "range": range(a.src(id), s), "placeholder": a.p.sm.snippet(s) })
    }
    fn renamable(&self, a: &Analysis, t: Target) -> Result<Vec<Span>, String> {
        let bad = |s: String| Err(s);
        if let Target::Def(Def::Mod(_)) = t { return bad(tr!("rename the file to rename a module", "模块的名字就是文件名，请直接给文件改名")); }
        let fam = a.family(t);
        if fam.is_empty() { return bad(tr!("built-in names cannot be renamed", "内建名字不能改")); }
        for s in &fam {
            let p = &a.paths[s.file as usize];
            if a.src(s.file).is_std || matches!(self.key(p), Key::Std(_)) { return bad(tr!("this name belongs to the standard library", "这是标准库里的名字，不能改")); }
            if p.starts_with(crate::driver::cache_dir()) { return bad(tr!("this name belongs to a downloaded package", "这是下载来的包里的名字，不能改")); }
            if a.p.sm.snippet(*s) == "self" { return bad(tr!("`self` cannot be renamed", "`self` 不能改名")); }
        }
        Ok(fam)
    }
    pub fn rename(&mut self, f: &Path, at: &Json, new: &str) -> Result<Json, String> {
        let nothing = || tr!("nothing here can be renamed", "这里没有可以改名的东西");
        let (a, _, s, t) = self.at(f, at).ok_or_else(nothing)?;
        self.renamable(&a, t)?;
        let old = a.p.sm.snippet(s).to_string();
        let ok = new.chars().enumerate().all(|(i, c)| crate::lexer::is_ident_char(c) && (i > 0 || !c.is_ascii_digit())) && !new.is_empty() && new != "_" && !matches!(new, "self" | "Self");
        if !ok { return Err(tr!("`{new}` is not a valid name", "`{new}` 不能用作名字")); }
        if crate::lexer::KEYWORDS.iter().any(|k| k.0 == new) { return Err(tr!("`{new}` is a keyword", "`{new}` 是关键字")); }
        let (_, _, v) = self.occurrences(f, at).ok_or_else(nothing)?;
        // import … as 别名：用别名的地方不用动
        let name = a.decl(t).map_or(old.clone(), |s| a.p.sm.snippet(s).to_string());
        let mut edits: BTreeMap<PathBuf, (Rc<SourceFile>, Vec<Span>)> = BTreeMap::new();
        for (p, src, sp, _) in v { if src.text.get(sp.lo as usize..sp.hi as usize) == Some(&name) { edits.entry(p).or_insert_with(|| (src, vec![])).1.push(sp); } }
        if new != name { self.try_rename(f, &a, t, &edits, new)?; }
        let ch: Vec<(String, Json)> = edits.into_iter().map(|(p, (src, v))| (uri(&p), Json::Arr(v.into_iter().map(|s| obj! { "range": range(&src, s), "newText": new }).collect()))).collect();
        Ok(obj! { "changes": Json::Obj(ch) })
    }
    /// 先在内存里改一遍再检查：不能出现新的错误，改过的每一处也必须仍然指向原来的定义
    fn try_rename(&mut self, f: &Path, a: &Rc<Analysis>, t: Target, edits: &BTreeMap<PathBuf, (Rc<SourceFile>, Vec<Span>)>, new: &str) -> Result<(), String> {
        // 旧位置 → 新位置
        let moved = |p: &Path, off: u32| -> u32 { edits.get(p).map_or(off, |(_, v)| (off as i64 + v.iter().filter(|s| s.lo < off).map(|s| new.len() as i64 - (s.hi - s.lo) as i64).sum::<i64>()) as u32) };
        let errors = |a: &Analysis| a.p.diags.borrow().list.iter().filter(|d| d.level == Level::Error).count();
        let before = self.everything(f);
        let saved: HashMap<PathBuf, super::Doc> = std::mem::take(&mut self.docs);
        for (p, d) in &saved { self.docs.insert(p.clone(), super::Doc { text: d.text.clone(), version: d.version }); }
        for (p, (src, v)) in edits {
            let mut s = src.text.to_string();
            for sp in v.iter().rev() { s.replace_range(sp.lo as usize..sp.hi as usize, new); }
            self.docs.insert(p.clone(), super::Doc { text: s, version: None });
        }
        self.gen += 1;
        let cache = std::mem::take(&mut self.cache);
        let after = self.everything(f);
        self.docs = saved;
        self.cache = cache;
        self.gen -= 1;
        let fam: Vec<(PathBuf, u32)> = a.family(t).iter().map(|s| { let p = &a.paths[s.file as usize]; (p.clone(), moved(p, s.lo)) }).collect();
        for (x, y) in before.iter().zip(&after) {
            if errors(y) > errors(x) {
                let list = y.p.diags.borrow();
                let why = list.list.iter().find(|d| d.level == Level::Error).map_or(String::new(), |d| format!("{}：{}", y.p.sm.loc(d.span), d.msg));
                return Err(tr!("renaming to `{new}` would cause an error: {why}", "改成 `{new}` 会产生错误：{why}"));
            }
            for (p, (_, v)) in edits {
                let Some(id) = y.file(p) else { continue };
                for s in v {
                    let hit = y.target_at(id, moved(p, s.lo)).and_then(|(_, t)| y.decl(t)).map(|d| (y.paths[d.file as usize].clone(), d.lo));
                    let Some(hit) = hit else { continue };
                    if !fam.contains(&hit) { return Err(tr!("`{new}` already means something else there", "那里已经有别的 `{new}` 了，改名后会指错对象")); }
                }
            }
            // 原来指向别处的 `new`，改名后不能变成指向这里
            let mine: Vec<Span> = fam.iter().filter_map(|(p, lo)| y.file(p).map(|id| Span { file: id, lo: *lo, hi: *lo + new.len() as u32 })).collect();
            let was: usize = edits.iter().filter(|(p, _)| y.file(p).is_some()).map(|(_, (_, v))| v.len()).sum();
            if y.references(&mine, true).iter().filter(|s| y.p.sm.snippet(**s) == new).count() > was { return Err(tr!("`{new}` is already used there", "那里已经用了 `{new}` 这个名字")); }
        }
        Ok(())
    }

    // ------------------------------------------------------------ 大纲与搜索

    pub fn symbols(&mut self, f: &Path) -> Option<Json> {
        let text = self.text(f)?;
        let src = SourceFile::new(String::new(), &text, false);
        let m = crate::parser::parse(0, &text, &mut Diags::default());
        let sym = |n: &Ident, name: &str, kind: i64, span: Span, detail: &str, kids: Vec<Json>| {
            let whole = trim(&src, span).to(n.span);
            obj! { "name": if name.is_empty() { "?" } else { name }, "detail": detail, "kind": kind, "range": range(&src, whole), "selectionRange": range(&src, n.span), "children": kids }
        };
        let one = |s: Span| text.get(s.lo as usize..s.hi as usize).unwrap_or("").split_whitespace().collect::<Vec<_>>().join(" ");
        let func = |d: &FnDecl, kind: i64| {
            let ps: Vec<String> = d.self_param.iter().map(|s| format!("{}self", s.0.prefix())).chain(d.params.iter().map(|p| format!("{}{}", p.mode.prefix(), p.name.name))).collect();
            sym(&d.name, &d.name.name, kind, d.span, &format!("({}){}", ps.join(", "), d.ret.as_ref().map_or(String::new(), |r| format!(" -> {}", one(r.span)))), vec![])
        };
        let fields = |v: &[FieldDecl], kind: i64| v.iter().map(|x| sym(&x.name, &x.name.name, kind, x.name.span.to(x.ty.span), &one(x.ty.span), vec![])).collect::<Vec<_>>();
        let out: Vec<Json> = m.items.iter().filter_map(|i| Some(match i {
            Item::Fn(d) => func(d, 12),
            Item::Struct(d) => sym(&d.name, &d.name.name, 23, d.span, "", fields(&d.fields, 8).into_iter().chain(d.methods.iter().map(|m| func(m, 6))).collect()),
            Item::Enum(d) => sym(&d.name, &d.name.name, 10, d.span, "", d.variants.iter().map(|v| { let end = v.fields.last().map_or(v.name.span, |f| f.ty.span); sym(&v.name, &v.name.name, 22, v.name.span.to(end), "", vec![]) }).chain(d.methods.iter().map(|m| func(m, 6))).collect()),
            Item::Trait(d) => sym(&d.name, &d.name.name, 11, d.span, "", d.methods.iter().map(|m| func(m, 6)).collect()),
            Item::Impl(d) => { let t = one(d.target.span); let n = d.trait_.as_ref().map_or(format!("impl {t}"), |x| format!("impl {} for {t}", one(x.span))); sym(&Ident { name: Sym::new("impl"), span: d.target.span }, &n, 3, d.span, "", d.methods.iter().map(|m| func(m, 6)).collect()) }
            Item::Const(d) => sym(&d.name, &d.name.name, 14, d.span, &d.ty.as_ref().map_or(String::new(), |t| one(t.span)), vec![]),
            Item::Alias(d) => sym(&d.name, &d.name.name, 5, d.span, &one(d.ty.span), vec![]),
            Item::Test(d, n) => sym(&d.name, &format!("test \"{n}\""), 24, d.span, "", vec![]),
            Item::Import(_) => return None,
        })).collect();
        Some(Json::Arr(out))
    }
    pub fn workspace_symbols(&mut self, q: &str) -> Json {
        let q: Vec<char> = q.to_lowercase().chars().collect();
        let keys: Vec<Key> = self.folders.clone().into_iter().filter(|f| f.join("heng.toml").is_file()).map(Key::Pkg).chain(self.docs.keys().cloned().collect::<Vec<_>>().iter().map(|f| self.key(f))).collect::<std::collections::BTreeSet<_>>().into_iter().collect();
        let mut out = vec![];
        for k in keys {
            let Ok(a) = self.analyze(&k, None) else { continue };
            for id in 0..a.paths.len() as u32 {
                if a.src(id).is_std && !matches!(k, Key::Std(_)) { continue; }
                for (s, t) in a.decls_in(id) {
                    let kind = match t {
                        Target::Def(Def::Fn(f)) => if a.p.func(*f).has_self { 6 } else { 12 },
                        Target::Def(Def::Adt(x)) => if a.p.adt(*x).is_enum { 10 } else { 23 },
                        Target::Def(Def::Trait(_)) => 11, Target::Def(Def::Const(_)) => 14, Target::Def(Def::Alias(_)) => 5, Target::Def(Def::Variant(..)) => 22, _ => continue,
                    };
                    let name = a.p.sm.snippet(*s);
                    let lower = name.to_lowercase();
                    let mut it = lower.chars();
                    if !q.iter().all(|c| it.any(|x| x == *c)) { continue; }
                    let owner = match t { Target::Def(Def::Fn(f)) => a.p.fn_path(*f).rsplit_once('.').map_or(String::new(), |x| x.0.to_string()), Target::Def(Def::Variant(x, _)) => a.p.adt(*x).name.to_string(), _ => String::new() };
                    out.push(obj! { "name": name, "kind": kind, "location": location(&a, *s), "containerName": owner });
                    if out.len() >= 500 { return unique(out); }
                }
            }
        }
        unique(out)
    }

    // ------------------------------------------------------------ 着色

    pub fn semantic_tokens(&mut self, f: &Path) -> Option<Json> {
        let (a, id) = self.analysis(f)?;
        let src = a.src(id).clone();
        // 具名实参记录的是位置，要看那里声明的是什么
        let params: Set<Span> = a.p.fns.iter().flat_map(|f| f.params.iter().map(|q| q.span)).collect();
        let fields: Set<Span> = a.p.adts.iter().flat_map(|x| x.variants.iter().flat_map(|v| v.fields.iter().map(|f| f.span))).collect();
        let kind = |t: Target| -> (usize, usize) {
            let lib = |m: ModId| if a.p.is_std_mod(m) { 4 } else { 0 };
            match t {
                Target::Def(Def::Mod(m)) => (0, lib(m)),
                Target::Def(Def::Prim(_)) => (1, 4),
                Target::Def(Def::Alias(x)) => (1, lib(a.p.aliases[x.i()].module)),
                Target::Def(Def::Adt(x)) => { let d = a.p.adt(x); (if d.is_enum { 3 } else { 2 }, lib(d.module)) }
                Target::Def(Def::Trait(t)) => (4, lib(a.p.tr(t).module)),
                Target::Def(Def::Variant(x, _)) => (9, lib(a.p.adt(x).module)),
                Target::Def(Def::Const(c)) => (7, 2 | lib(a.p.consts[c.i()].module)),
                Target::Def(Def::Fn(f)) => { let d = a.p.func(f); (if matches!(d.container, Container::None) { 10 } else { 11 }, lib(d.module)) }
                Target::Def(Def::Builtin(_)) => (10, 4),
                Target::Field(..) => (8, 0),
                Target::Var(s, _, m) => (if params.contains(&s) { 6 } else { 7 }, if m && a.var(s).map_or(true, |v| v.kind != VarKind::ParamOwn) { 8 } else { 0 }),
                Target::Param(s) => (if params.contains(&s) { 6 } else if fields.contains(&s) { 8 } else { 5 }, 0),
            }
        };
        let mut v: Vec<(Span, usize, usize)> = a.refs_in(id).map(|(s, t)| (*s, *t, 0)).chain(a.decls_in(id).map(|(s, t)| (*s, *t, 1))).map(|(s, t, d)| { let (k, m) = kind(t); (s, k, m | d) }).collect();
        v.sort_by_key(|x| (x.0.lo, x.0.hi, x.2 & 1));
        let mut out: Vec<Json> = vec![];
        let (mut line, mut col, mut end) = (0, 0, 0);
        for (s, k, m) in v {
            // `self` 和脚本里隐含的 main 不着色
            let text = src.text.get(s.lo as usize..s.hi as usize).unwrap_or("");
            if s.lo < end || text.is_empty() || !text.chars().all(crate::lexer::is_ident_char) || text == "self" || text == "test" { continue; }
            end = s.hi;
            let p = pos(&src, s.lo);
            let (l, c) = (p.get("line").int(), p.get("character").int());
            out.extend([l - line, if l == line { c - col } else { c }, text.encode_utf16().count() as i64, k as i64, m as i64].map(Json::from));
            (line, col) = (l, c);
        }
        Some(obj! { "data": out })
    }

    // ------------------------------------------------------------ 内嵌提示

    /// 把省略了的东西显示出来：推断出的类型、隐含的移动、字面量对应的参数名
    pub fn inlay_hints(&mut self, f: &Path, r: &Json) -> Option<Json> {
        let (a, id) = self.analysis(f)?;
        let src = a.src(id).clone();
        let (lo, hi) = if r.is_null() { (0, u32::MAX) } else { (offset(&src, r.get("start")), offset(&src, r.get("end"))) };
        let h = self.hints;
        let mut out: Vec<(u32, Json)> = vec![];
        for f in &a.fns {
            let d = a.p.func(*f);
            if d.decl.span.file != id || d.decl.span.hi < lo || d.decl.span.lo > hi || matches!(d.kind, FnKind::Derived | FnKind::Default) { continue; }
            let (Some(body), Some(Some(info))) = (&d.decl.body, a.p.bodies.borrow().get(f).cloned()) else { continue };
            let inf = Infer::new(&a.p, d.generics.clone());
            let mut w = Hinter { a: &a, info: &info, inf, h, out: &mut out };
            w.block(body);
        }
        out.retain(|x| lo <= x.0 && x.0 <= hi);
        out.sort_by_key(|x| x.0);
        out.dedup_by(|a, b| a.0 == b.0 && a.1 == b.1);
        Some(Json::Arr(out.into_iter().map(|x| x.1).collect()))
    }

    // ------------------------------------------------------------ 快速修复与格式化

    pub fn code_actions(&mut self, f: &Path, r: &Json) -> Option<Json> {
        let (a, id) = self.analysis(f)?;
        let src = a.src(id).clone();
        let (lo, hi) = (offset(&src, r.get("start")), offset(&src, r.get("end")));
        let mut out = vec![];
        let edit = |edits: &[(Span, String)]| {
            let mut m: BTreeMap<String, Vec<Json>> = BTreeMap::new();
            for (s, t) in edits { m.entry(uri(&a.paths[s.file as usize])).or_default().push(obj! { "range": range(a.src(s.file), *s), "newText": t.clone() }); }
            obj! { "changes": Json::Obj(m.into_iter().map(|(k, v)| (k, Json::Arr(v))).collect()) }
        };
        let mut diags = a.p.diags.borrow().list.clone();
        diags.sort_by_key(|d| d.span.lo);
        for d in diags.iter().filter(|d| d.span.file == id && d.span.lo <= hi && lo <= d.span.hi) {
            for (i, x) in d.fixes.iter().enumerate() {
                if x.edits.iter().any(|e| a.src(e.0.file).is_std) { continue; }
                out.push(obj! { "title": x.title.clone(), "kind": "quickfix", "diagnostics": vec![diagnostic(&a, d)], "isPreferred": x.sure && i == 0, "edit": edit(&x.edits) });
            }
            // 找不到的名字：可能只是没有 import
            if d.code == "E0230" {
                let n = a.p.sm.snippet(d.span).to_string();
                let at = self.import_line(&src);
                for line in self.imports_for(&a, id, &n) { out.push(obj! { "title": tr!("add `{line}`", "加上 `{line}`"), "kind": "quickfix", "diagnostics": vec![diagnostic(&a, d)], "edit": edit(&[(Span { file: id, lo: at.0, hi: at.0 }, format!("{}{line}\n", at.1))]) }); }
            }
        }
        Some(Json::Arr(out))
    }
    /// 新的 import 加在哪里：最后一条 import 后面；没有时加在开头的注释后面
    pub fn import_line(&self, f: &SourceFile) -> (u32, &'static str) {
        let mut line = 0;
        for (i, l) in f.text.lines().enumerate() { if l.starts_with("import ") || l.starts_with("from ") && l.contains(" import ") { line = i + 1; } }
        if line == 0 { line = f.text.lines().take_while(|l| l.starts_with('#')).count(); }
        let at = f.lines.get(line).copied().unwrap_or(f.text.len() as u32);
        (at, if at as usize == f.text.len() && !f.text.is_empty() && !f.text.ends_with('\n') { "\n" } else { "" })
    }
    fn imports_for(&mut self, a: &Analysis, id: u32, n: &str) -> Vec<String> {
        self.load_std_names();
        let mut v: Vec<String> = self.std_names.iter().filter(|x| if x.1.is_empty() { x.0 == n } else { x.1 == n }).map(|x| if x.1.is_empty() { format!("import std.{}", x.0) } else { format!("from std.{} import {n}", x.0) }).collect();
        let Some(me) = a.p.mods.iter().find(|m| m.file == id) else { return v };
        for m in a.p.mods.iter().filter(|m| m.pkg == me.pkg && m.file != id && !m.name.is_empty()) {
            if m.name.rsplit('.').next() == Some(n) { v.push(format!("import {}", m.name)); }
            if !n.starts_with('_') && m.scope.contains_key(&Sym::new(n)) && !m.imported.contains_key(&Sym::new(n)) { v.push(format!("from {} import {n}", m.name)); }
        }
        v
    }
    pub fn formatting(&mut self, f: &Path) -> Option<Json> {
        let old = self.text(f)?;
        let new = crate::fmt::format(&old).ok()?;
        let src = SourceFile::new(String::new(), &old, false);
        Some(Json::Arr(line_edits(&old, &new).into_iter().map(|(lo, hi, s)| obj! { "range": range(&src, Span::new(0, lo, hi)), "newText": s }).collect()))
    }
    /// `main` 和每个测试上方的“运行 / 调试”
    pub fn code_lens(&mut self, f: &Path) -> Option<Json> {
        let key = self.key(f);
        if let Key::Std(_) = key { return Some(Json::Arr(vec![])); }
        let text = self.text(f)?;
        let src = SourceFile::new(String::new(), &text, false);
        let m = crate::parser::parse(0, &text, &mut Diags::default());
        let target = match &key { Key::Pkg(r) => r.clone(), _ => f.to_path_buf() };
        let root = crate::project::find_root(f).unwrap_or_else(|| f.parent().unwrap_or(Path::new("/")).to_path_buf());
        let mut out = vec![];
        let mut lens = |s: Span, title: String, cmd: &str, test: Option<&str>| out.push(obj! { "range": range(&src, s), "command": obj! { "title": title, "command": cmd, "arguments": vec![obj! { "target": target.display().to_string(), "root": root.display().to_string(), "test": test }] } });
        let runs = match &key { Key::Pkg(r) => f == r.join("src/main.heng"), _ => true };
        for i in &m.items {
            match i {
                Item::Fn(d) if d.name.name.as_str() == "main" && runs => { lens(d.name.span, tr!("▶ Run", "▶ 运行"), "heng.run", None); lens(d.name.span, tr!("Debug", "调试"), "heng.debug", None); }
                Item::Test(d, n) => { lens(d.name.span, tr!("▶ Run test", "▶ 运行测试"), "heng.test", Some(n)); lens(d.name.span, tr!("Debug", "调试"), "heng.debug", Some(n)); }
                _ => {}
            }
        }
        if let (Some(s), true) = (m.script.stmts.first(), runs) { let s = Span { hi: s.span.lo, ..s.span }; lens(s, tr!("▶ Run", "▶ 运行"), "heng.run", None); lens(s, tr!("Debug", "调试"), "heng.debug", None); }
        Some(Json::Arr(out))
    }
}

struct Hinter<'a> { a: &'a Analysis, info: &'a BodyInfo, inf: Infer<'a>, h: super::Hints, out: &'a mut Vec<(u32, Json)> }
impl<'a> Hinter<'a> {
    fn put(&mut self, at: Span, text: String, kind: i64) {
        let f = self.a.src(at.file);
        let j = obj! { "position": pos(f, at.lo), "label": text, "kind": kind, "paddingLeft": false, "paddingRight": false };
        self.out.push((at.lo, j));
    }
    fn block(&mut self, b: &Block) { for s in &b.stmts { self.stmt(s); } }
    fn stmt(&mut self, s: &Stmt) {
        match &s.kind {
            StmtKind::Let { pat, ty, init, is_var } => {
                if ty.is_none() && !self.obvious(init) { self.types(pat); }
                if *is_var { self.moved(init); }
                self.expr(init);
            }
            StmtKind::Assign { target, value, op, .. } => { if op.is_none() { self.moved(value); } self.expr(target); self.expr(value); }
            StmtKind::MultiAssign { targets, values, .. } => for e in targets.iter().chain(values) { self.expr(e); },
            StmtKind::Expr(e) => self.expr(e),
            StmtKind::While { cond, body } => { self.cond(cond); self.block(body); }
            StmtKind::For { pat, iter, body, id } => { if !matches!(self.info.fors.get(id), Some(ForKind::Range(_))) { self.types(pat); } self.expr(iter); self.block(body); }
            StmtKind::Pass | StmtKind::Error => {}
        }
    }
    fn cond(&mut self, c: &Cond) { for p in c { match p { CondPart::Expr(e) | CondPart::Let(_, e) => self.expr(e) } } }
    /// 类型已经写在右边了，不用再显示
    fn obvious(&self, e: &Expr) -> bool {
        match &e.kind {
            ExprKind::Int(..) | ExprKind::Float(..) | ExprKind::Str(_) | ExprKind::FStr(_) | ExprKind::Char(_) | ExprKind::Bool(_) | ExprKind::Cast(..) => true,
            ExprKind::Unary(_, e) => self.obvious(e),
            ExprKind::Call(..) => match self.info.calls.get(&e.id).map(|c| &c.callee) { Some(Callee::Struct(_, v)) => v.is_empty(), Some(Callee::Convert(_) | Callee::ToStr) => true, Some(Callee::Fn(f, v)) => self.a.p.func(*f).name.as_str() == "new" && v.is_empty(), _ => false },
            _ => false,
        }
    }
    fn types(&mut self, p: &Pat) {
        if !self.h.types { return; }
        match &p.kind {
            PatKind::Bind(id) => {
                let Some(v) = self.a.var(id.span) else { return };
                if v.ty.has_error() || v.ty.has_infer() || id.name.starts_with('_') { return; }
                let mut s = self.a.p.show(v.ty);
                if s.chars().count() > 40 { s = s.chars().take(38).chain(['…']).collect(); }
                self.put(id.span.end(), format!(": {s}"), 1);
            }
            PatKind::Tuple(v) => for p in v { self.types(p); },
            PatKind::Path(_, Some(v)) => for (_, p) in v { self.types(p); },
            _ => {}
        }
    }
    /// 没有写 `own`、但值会被移走的地方
    fn moved(&mut self, e: &Expr) {
        if !self.h.moves { return; }
        let mut x = e;
        while let ExprKind::Field(i, _) = &x.kind { x = i; }
        let ExprKind::Name(_) = &x.kind else { return };
        if !matches!(self.info.res.get(&x.id), Some(Res::Local(_))) { return; }
        let Some(t) = self.info.types.get(&e.id) else { return };
        if t.has_error() || t.has_infer() || matches!(t.kind(), TyKind::Ref(..)) || self.info.derefs.contains_key(&e.id) || self.inf.is_plain(*t) { return; }
        self.put(e.span.start(), "own ".into(), 2);
    }
    fn expr(&mut self, e: &Expr) {
        if let (ExprKind::Call(_, args), Some(c)) = (&e.kind, self.info.calls.get(&e.id)) {
            let p = &self.a.p;
            // 第 k 个参数的名字
            let names: Vec<Sym> = match &c.callee { Callee::Fn(f, _) | Callee::Trait(f, _) => p.func(*f).params.iter().map(|q| q.name).collect(), Callee::Struct(x, _) => p.adt(*x).variants[0].fields.iter().map(|f| f.name).collect(), Callee::Variant(x, v, _) => p.adt(*x).variants[*v as usize].fields.iter().map(|f| f.name).collect(), _ => vec![] };
            let count = c.args.iter().filter(|a| matches!(a.src, ArgSrc::Expr(_))).count();
            for (k, x) in c.args.iter().enumerate() {
                let ArgSrc::Expr(i) = x.src else { continue };
                let Some(g) = args.get(i) else { continue };
                if x.mode == Mode::Own { self.moved(&g.value); }
                let n = names.get(k).map_or("", |n| n.as_str());
                let mut v = &g.value;
                while let ExprKind::Unary(_, i) = &v.kind { v = i; }
                let lit = matches!(v.kind, ExprKind::Int(..) | ExprKind::Float(..) | ExprKind::Bool(_) | ExprKind::Str(_)) || matches!(&v.kind, ExprKind::Name(n) if n.as_str() == "None");
                if self.h.params && g.name.is_none() && lit && n.chars().count() > 1 && !n.starts_with('_') && !matches!(n, "self" | "other") && (count > 1 || matches!(v.kind, ExprKind::Bool(_))) { self.put(g.value.span.start(), format!("{n}="), 2); }
            }
        }
        match &e.kind {
            ExprKind::Lambda(l) => { for q in &l.params { if q.ty.is_none() { self.types(&q.pat); } } self.block(&l.body); }
            ExprKind::If(i) => { self.cond(&i.cond); self.block(&i.then); if let Some(b) = &i.els { self.block(b); } }
            ExprKind::Match(m) => { self.expr(&m.scrut); for a in &m.arms { if let Some(g) = &a.guard { self.expr(g); } self.block(&a.body); } }
            ExprKind::Unsafe(b) => self.block(b),
            _ => { let mut kids = vec![]; children(e, &mut kids); for k in kids { self.expr(k); } }
        }
    }
}
/// 声明的范围一直延伸到下一个声明；去掉末尾的空行和属于下一个声明的注释
fn trim(f: &SourceFile, s: Span) -> Span {
    let (first, col) = f.line_col(s.lo);
    let mut hi = s.hi.min(f.text.len() as u32);
    loop {
        let t = f.text[s.lo as usize..hi as usize].trim_end();
        hi = s.lo + t.len() as u32;
        let l = f.line_col(hi).0;
        let line = f.line_text(l);
        if l == first || !line.trim_start().starts_with('#') || line.len() - line.trim_start().len() > col { return Span { hi, ..s }; }
        hi = f.lines[l];
    }
}
/// 直接的子表达式
fn children<'a>(e: &'a Expr, v: &mut Vec<&'a Expr>) {
    match &e.kind {
        ExprKind::FStr(p) => for x in p { if let FPart::Expr(e, _) = x { v.push(e); } },
        ExprKind::Field(a, _) | ExprKind::Unary(_, a) | ExprKind::Cast(a, _) | ExprKind::Try(a) | ExprKind::Moded(_, a) | ExprKind::Deref(a) | ExprKind::Raise(a) => v.push(a),
        ExprKind::Index(a, x) => { v.push(a); v.extend(x); }
        ExprKind::Call(f, args) => { v.push(f); v.extend(args.iter().map(|a| &a.value)); }
        ExprKind::Binary(_, a, b) | ExprKind::And(a, b) | ExprKind::Or(a, b) | ExprKind::Coalesce(a, b) => { v.push(a); v.push(b); }
        ExprKind::Compare(a, x) => { v.push(a); v.extend(x.iter().map(|c| &c.2)); }
        ExprKind::Range(a, b, _) => v.extend(a.iter().chain(b).map(|x| &**x)),
        ExprKind::Tuple(x) | ExprKind::List(x) | ExprKind::SetLit(x) => v.extend(x),
        ExprKind::MapLit(x) => for (a, b) in x { v.push(a); v.push(b); },
        ExprKind::Comp(k, c) => { match k { CompKind::List(a) | CompKind::Set(a) => v.push(a), CompKind::Map(a, b) => { v.push(a); v.push(b); } } for x in c { match x { CompClause::For(_, e) | CompClause::If(e) => v.push(e) } } }
        ExprKind::Return(a) => v.extend(a.iter().map(|x| &**x)),
        ExprKind::Assert(a, b) => { v.push(a); v.extend(b.iter().map(|x| &**x)); }
        _ => {}
    }
}

/// 格式化只改空白，所以非空行一一对应：只替换变了的行，光标和断点不会乱跳
fn line_edits(old: &str, new: &str) -> Vec<(usize, usize, String)> {
    let split = |s: &str| -> Vec<(usize, usize)> { let mut v = vec![]; let mut at = 0; for l in s.split_inclusive('\n') { v.push((at, at + l.len())); at += l.len(); } v };
    let (a, b) = (split(old), split(new));
    let blank = |s: &str, r: (usize, usize)| s[r.0..r.1].trim().is_empty();
    let (mut i, mut j) = (0, 0);
    let mut out: Vec<(usize, usize, String)> = vec![];
    let whole = || if old == new { vec![] } else { vec![(0, old.len(), new.to_string())] };
    while i < a.len() || j < b.len() {
        let (i0, j0) = (i, j);
        while i < a.len() && blank(old, a[i]) { i += 1; }
        while j < b.len() && blank(new, b[j]) { j += 1; }
        let at = a.get(i0).map_or(old.len(), |r| r.0);
        let (x, y) = (&old[at..a.get(i).map_or(old.len(), |r| r.0)], &new[b.get(j0).map_or(new.len(), |r| r.0)..b.get(j).map_or(new.len(), |r| r.0)]);
        if x != y { out.push((at, at + x.len(), y.to_string())); }
        match (a.get(i), b.get(j)) {
            (Some(x), Some(y)) => { if old[x.0..x.1] != new[y.0..y.1] { out.push((x.0, x.1, new[y.0..y.1].to_string())); } i += 1; j += 1; }
            (None, None) => {}
            _ => return whole(),
        }
    }
    let mut s = old.to_string();
    for e in out.iter().rev() { s.replace_range(e.0..e.1, &e.2); }
    if s == new { out } else { whole() }
}

#[test]
fn edits_are_small() {
    let old = "fn main():\n  let x=1\n\n\n\n\n  print(x)\n\n\n";
    let new = crate::fmt::format(old).unwrap_or_default();
    let v = line_edits(old, &new);
    let mut s = old.to_string();
    for e in v.iter().rev() { s.replace_range(e.0..e.1, &e.2); }
    assert_eq!(s, new);
    assert!(v.len() > 1 && v.iter().all(|e| e.1 - e.0 < 20), "{v:?}");
    assert!(line_edits(&new, &new).is_empty());
}
