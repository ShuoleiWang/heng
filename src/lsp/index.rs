//! 一次分析的结果，以及“这个位置是什么”的查询。
use crate::ast::*;
use crate::base::*;
use crate::obj;
use crate::json::Json;
use crate::sema::*;
use crate::tr;
use crate::ty::*;
use std::path::{Path, PathBuf};
use std::rc::Rc;

pub struct Analysis {
    pub p: Program,
    /// 文件编号 → 磁盘上的路径
    pub paths: Vec<PathBuf>,
    refs: Vec<(Span, Target)>,
    decls: Vec<(Span, Target)>,
    vars: Map<(u32, u32), VarInfo>,
    pub fns: Vec<FnId>,
    std_cache: PathBuf,
}

/// 位置换算：编辑器用“行 + UTF-16 单位”，编译器用字节偏移
pub fn pos(f: &SourceFile, off: u32) -> Json { let (l, c) = f.line_col(off.min(f.text.len() as u32)); obj! { "line": l, "character": f.text[f.lines[l] as usize..].get(..c).unwrap_or("").encode_utf16().count() } }
pub fn range(f: &SourceFile, s: Span) -> Json { obj! { "start": pos(f, s.lo), "end": pos(f, s.hi) } }
pub fn offset(f: &SourceFile, p: &Json) -> u32 {
    let (l, c) = (p.get("line").int().max(0) as usize, p.get("character").int().max(0) as usize);
    let Some(&lo) = f.lines.get(l) else { return f.text.len() as u32 };
    let mut n = 0;
    for (i, ch) in f.text[lo as usize..].char_indices() { if n >= c || ch == '\n' { return lo + i as u32; } n += ch.len_utf16(); }
    f.text.len() as u32
}
pub fn uri(p: &Path) -> String {
    let mut s = String::from("file://");
    for b in p.to_string_lossy().bytes() { if b.is_ascii_alphanumeric() || b"/-_.~".contains(&b) { s.push(b as char) } else { s.push_str(&format!("%{b:02X}")) } }
    s
}
pub fn path(u: &str) -> Option<PathBuf> {
    let s = u.strip_prefix("file://")?;
    let (b, mut o, mut i) = (s.as_bytes(), vec![], 0);
    while i < b.len() { if b[i] == b'%' { if let Some(x) = s.get(i + 1..i + 3).and_then(|h| u8::from_str_radix(h, 16).ok()) { o.push(x); i += 3; continue; } } o.push(b[i]); i += 1; }
    Some(PathBuf::from(String::from_utf8_lossy(&o).into_owned()))
}

/// 标准库源码在磁盘上的位置，编辑器才能打开它。开发标准库时就是 HENG_STD，否则是缓存里的一份只读副本
pub fn std_dir() -> PathBuf {
    let l = Loader::new();
    let files: Vec<(String, String)> = Loader::std_modules().into_iter().chain(["core/tuple".to_string()]).filter_map(|m| { let v: Vec<Sym> = m.split('/').map(Sym::new).collect(); l.find(0, &v).map(|f| (m, f.1)) }).collect();
    let all: String = files.iter().flat_map(|f| [f.0.as_str(), "\0", f.1.as_str(), "\0"]).collect();
    let dir = crate::driver::cache_dir().join(format!("std-{}", &crate::pkg::sha256::hex(all.as_bytes())[..16]));
    if !dir.is_dir() {
        let tmp = dir.with_extension(format!("tmp{}", std::process::id()));
        for (m, s) in &files {
            let p = tmp.join(format!("{m}.heng"));
            let _ = std::fs::create_dir_all(p.parent().unwrap()).and_then(|_| std::fs::write(&p, s));
            if let Ok(x) = std::fs::metadata(&p) { let mut x = x.permissions(); x.set_readonly(true); let _ = std::fs::set_permissions(&p, x); }
        }
        let _ = std::fs::rename(&tmp, &dir);
    }
    dir
}
/// `<std>/core/list.heng` → 磁盘路径
fn std_path(show: &str, cache: &Path) -> PathBuf {
    let rel = show.strip_prefix("<std>/").unwrap_or(show);
    if let Some(p) = std::env::var_os("HENG_STD").filter(|d| !d.is_empty()).map(|d| crate::project::absolute(&PathBuf::from(d).join(rel))) { if std::fs::read_to_string(&p).map_or(false, |s| !s.contains("\n#@expand")) { return p; } }
    cache.join(rel)
}

impl Analysis {
    pub fn new(p: Program, fns: Vec<FnId>, std_cache: &Path) -> Analysis {
        let paths: Vec<PathBuf> = p.sm.files.iter().map(|f| if f.is_std { std_path(&f.path, std_cache) } else { PathBuf::from(&f.path) }).collect();
        Analysis { p, paths, refs: vec![], decls: vec![], vars: Map::default(), fns, std_cache: std_cache.into() }
    }
    /// 函数体检查完以后，整理出索引
    pub fn finish(&mut self, fns: Vec<FnId>) {
        let p = &self.p;
        self.paths = p.sm.files.iter().map(|f| if f.is_std { std_path(&f.path, &self.std_cache) } else { PathBuf::from(&f.path) }).collect();
        let mut refs: Vec<(Span, Target)> = p.refs.borrow().iter().map(|r| (r.span, r.target)).collect();
        refs.sort_by_key(|r| (r.0.file, r.0.lo, r.0.hi));
        refs.dedup_by(|a, b| a.0 == b.0);
        let mut vars = Map::default();
        for f in &fns { if let Some(Some(b)) = p.bodies.borrow().get(f) { for v in &b.vars { vars.insert((v.span.file, v.span.lo), v.clone()); } } }
        let mut decls: Vec<(Span, Target)> = vec![];
        let shown = |s: Span| p.index_std || p.sm.files.get(s.file as usize).map_or(false, |f| !f.is_std);
        for (i, a) in p.adts.iter().enumerate().filter(|a| shown(a.1.span)) {
            let id = AdtId(i as u32);
            decls.push((a.span, Target::Def(Def::Adt(id))));
            for g in &a.generics { decls.push((g.span, Target::Param(g.span))); }
            for (k, v) in a.variants.iter().enumerate() {
                if a.is_enum { decls.push((v.span, Target::Def(Def::Variant(id, k as u32)))); }
                for (j, f) in v.fields.iter().enumerate() { decls.push((f.span, Target::Field(id, k as u32, j as u32))); }
            }
        }
        for (i, t) in p.traits.iter().enumerate().filter(|t| shown(t.1.span)) { decls.push((t.span, Target::Def(Def::Trait(TraitId(i as u32))))); }
        for (i, c) in p.consts.iter().enumerate() { let s = c.decl.name.span; if shown(s) { decls.push((s, Target::Def(Def::Const(ConstId(i as u32))))); } }
        for (i, c) in p.aliases.iter().enumerate() { let s = c.decl.name.span; if shown(s) { decls.push((s, Target::Def(Def::Alias(AliasId(i as u32))))); } }
        for (i, f) in p.fns.iter().enumerate() {
            let s = f.decl.name.span;
            if !shown(s) || !matches!(f.kind, FnKind::Normal | FnKind::Extern | FnKind::Intrinsic) { continue; }
            decls.push((s, Target::Def(Def::Fn(FnId(i as u32)))));
            for g in &f.generics[f.parent_count.min(f.generics.len())..] { decls.push((g.span, Target::Param(g.span))); }
            for q in &f.params { decls.push((q.span, Target::Var(q.span, q.ty, q.mode == Mode::Mut))); }
        }
        for v in vars.values() { decls.push((v.span, Target::Var(v.span, v.ty, v.mutable()))); }
        decls.sort_by_key(|r| (r.0.file, r.0.lo, r.0.hi));
        decls.dedup_by(|a, b| a.0 == b.0);
        (self.refs, self.decls, self.vars, self.fns) = (refs, decls, vars, fns);
    }
    pub fn file(&self, p: &Path) -> Option<u32> { self.paths.iter().position(|x| x == p).map(|i| i as u32) }
    pub fn src(&self, f: u32) -> &Rc<SourceFile> { &self.p.sm.files[f as usize] }
    /// 光标处的名字
    pub fn target_at(&self, file: u32, off: u32) -> Option<(Span, Target)> {
        let hit = |v: &[(Span, Target)]| v.iter().filter(|r| r.0.file == file && r.0.lo <= off && off <= r.0.hi && r.0.hi > r.0.lo).min_by_key(|r| (r.0.hi == off, r.0.hi - r.0.lo)).copied();
        hit(&self.refs).or_else(|| hit(&self.decls))
    }
    pub fn refs_in(&self, file: u32) -> impl Iterator<Item = &(Span, Target)> { self.refs.iter().filter(move |r| r.0.file == file) }
    pub fn decls_in(&self, file: u32) -> impl Iterator<Item = &(Span, Target)> { self.decls.iter().filter(move |r| r.0.file == file) }
    /// 定义所在的位置，也用来判断两处引用是不是同一个东西
    pub fn decl(&self, t: Target) -> Option<Span> {
        match t {
            Target::Def(d) => self.p.def_span(d),
            Target::Field(a, v, i) => self.p.adt(a).variants.get(v as usize)?.fields.get(i as usize).map(|f| f.span),
            Target::Var(s, ..) | Target::Param(s) => Some(s),
        }
    }
    /// trait 方法与各个实现是同一个名字，要一起找、一起改
    pub fn family(&self, t: Target) -> Vec<Span> {
        let Some(s) = self.decl(t) else { return vec![] };
        let mut v = vec![s];
        if let Target::Def(Def::Fn(f)) = t {
            let d = self.p.func(f);
            let tr = match d.container { Container::Trait(t) => Some(t), Container::Impl(i) => self.p.imp(i).trait_ref.as_ref().map(|t| t.id), _ => None };
            if let Some(tr) = tr {
                for m in &self.p.tr(tr).methods { if self.p.func(*m).name == d.name { v.push(self.p.func(*m).decl.name.span); } }
                for i in self.p.trait_impls.get(&tr).into_iter().flatten() { let i = self.p.imp(*i); if !i.derived { if let Some(m) = i.methods.get(&d.name) { v.push(self.p.func(*m).decl.name.span); } } }
            }
        }
        v.sort();
        v.dedup();
        v
    }
    /// 全部引用；decl：是否包括定义本身
    pub fn references(&self, family: &[Span], decl: bool) -> Vec<Span> {
        let mut v: Vec<Span> = self.refs.iter().filter(|r| self.decl(r.1).map_or(false, |s| family.contains(&s))).map(|r| r.0).collect();
        // 模块名没有“定义”的名字可以选中
        if decl { v.extend(family.iter().filter(|s| s.hi > s.lo)); }
        v.sort();
        v.dedup();
        v
    }
    pub fn var(&self, s: Span) -> Option<&VarInfo> { self.vars.get(&(s.file, s.lo)) }

    // ------------------------------------------------------------ 说明文字

    pub fn origin(&self, m: ModId) -> String { self.p.module(m).name.clone() }
    /// 代码形式的说明、文档、来自哪里
    pub fn describe(&self, t: Target) -> Option<(String, String, String)> {
        let p = &self.p;
        let doc = |d: &Option<Rc<str>>| d.as_ref().map_or(String::new(), |d| d.to_string());
        Some(match t {
            Target::Def(Def::Fn(f)) => {
                let d = p.func(f);
                let pre = if d.decl.is_extern { "extern " } else if d.decl.is_unsafe { "unsafe " } else { "" };
                let mut text = doc(&d.decl.doc);
                // 实现没有写说明时用 trait 里的
                if let (true, Container::Impl(i)) = (text.is_empty(), d.container) { if let Some(tr) = &p.imp(i).trait_ref { if let Some(m) = p.tr(tr.id).methods.iter().find(|m| p.func(**m).name == d.name) { text = doc(&p.func(*m).decl.doc); } } }
                (format!("{pre}{}", p.show_sig(f)), text, self.origin(d.module))
            }
            Target::Def(Def::Adt(a)) => {
                let d = p.adt(a);
                let mut s = format!("{} {}{}", if d.is_enum { "enum" } else { "struct" }, d.name, p.show_generics(&d.generics));
                let fields = |v: &VariantDef| v.fields.iter().filter(|f| !f.name.starts_with('_')).map(|f| format!("{}: {}", f.name, p.show(f.ty))).collect::<Vec<_>>();
                let rows: Vec<String> = if d.is_enum { d.variants.iter().map(|v| { let f = fields(v); if f.is_empty() { v.name.to_string() } else { format!("{}({})", v.name, f.join(", ")) } }).collect() } else { fields(&d.variants[0]) };
                if !rows.is_empty() { s.push(':'); for r in rows.iter().take(12) { s.push_str(&format!("\n    {r}")); } if rows.len() > 12 { s.push_str("\n    …"); } }
                let mut text = doc(&d.doc);
                if !text.is_empty() { text.push_str("\n\n"); }
                text.push_str(&kind_of(p, a));
                (s, text, self.origin(d.module))
            }
            Target::Def(Def::Variant(a, v)) => {
                let d = p.adt(a);
                let v = &d.variants[v as usize];
                let f: Vec<String> = v.fields.iter().map(|f| format!("{}: {}", f.name, p.show(f.ty))).collect();
                (format!("{}{}.{}{}", d.name, p.show_generics(&d.generics), v.name, if f.is_empty() { String::new() } else { format!("({})", f.join(", ")) }), doc(&v.doc), self.origin(d.module))
            }
            Target::Def(Def::Trait(t)) => {
                let d = p.tr(t);
                let mut s = format!("trait {}{}", d.name, p.show_generics(&d.generics[1..]));
                let rows: Vec<String> = d.methods.iter().filter(|m| !p.func(**m).name.starts_with('_')).map(|m| p.show_sig(*m).replacen(&format!("{}.", d.name), "", 1)).collect();
                if !rows.is_empty() { s.push(':'); for r in rows.iter().take(12) { s.push_str(&format!("\n    {r}")); } if rows.len() > 12 { s.push_str("\n    …"); } }
                (s, doc(&d.doc), self.origin(d.module))
            }
            Target::Def(Def::Const(c)) => { let d = &p.consts[c.i()]; let v = p.sm.snippet(d.decl.value.span); (format!("const {}: {} = {}", d.name, p.show(d.ty), if v.len() > 80 || v.contains('\n') { "…" } else { v }), doc(&d.decl.doc), self.origin(d.module)) }
            Target::Def(Def::Alias(a)) => { let d = &p.aliases[a.i()]; (format!("type {} = {}", d.name, p.sm.snippet(d.decl.ty.span)), String::new(), self.origin(d.module)) }
            Target::Def(Def::Mod(m)) => { let d = p.module(m); (format!("import {}", if d.name.is_empty() { "main" } else { &d.name }), doc(&d.ast.doc), String::new()) }
            Target::Def(Def::Prim(k)) => {
                let (n, d) = match k {
                    PrimName::Int(i) => (i.name().to_string(), { let (b, s) = (i.bits(), i.signed()); if s { tr!("{b}-bit signed integer; overflow stops the program", "{b} 位有符号整数，溢出时程序停止") } else { tr!("{b}-bit unsigned integer; overflow stops the program", "{b} 位无符号整数，溢出时程序停止") } }),
                    PrimName::Float(64) => ("float".into(), tr!("64-bit floating point number", "64 位浮点数")),
                    PrimName::Float(_) => ("f32".into(), tr!("32-bit floating point number", "32 位浮点数")),
                    PrimName::Bool => ("bool".into(), tr!("`true` or `false`", "`true` 或 `false`")),
                    PrimName::Char => ("char".into(), tr!("one Unicode character", "一个 Unicode 字符")),
                    PrimName::Never => ("never".into(), tr!("the type of code that never returns", "永远不会返回的代码的类型")),
                    PrimName::Ptr => ("ptr[T]".into(), tr!("raw pointer, only usable in `unsafe`", "裸指针，只能在 `unsafe` 里使用")),
                };
                (n, d, String::new())
            }
            Target::Def(Def::Builtin(b)) => (format!("fn {}(…, sep: str = \" \", end: str = \"\\n\")", if b == Builtin::Print { "print" } else { "eprint" }), if b == Builtin::Print { tr!("Prints any number of values.", "打印任意多个值。") } else { tr!("Prints to standard error.", "打印到标准错误。") }, String::new()),
            Target::Field(a, v, i) => { let d = p.adt(a); let f = &d.variants[v as usize].fields[i as usize]; (format!("{}.{}: {}", d.name, f.name, p.show(f.ty)), doc(&f.doc), String::new()) }
            Target::Var(s, t, _) => {
                let v = self.var(s);
                let n = p.sm.snippet(s);
                let pre = match v.map(|v| v.kind) { Some(VarKind::Let) => "let ", Some(VarKind::Var) => "var ", Some(VarKind::ParamMut | VarKind::PatMut) => "mut ", Some(VarKind::ParamOwn) => "own ", _ => "" };
                (format!("{pre}{n}: {}", p.show(v.map_or(t, |v| v.ty))), String::new(), String::new())
            }
            Target::Param(s) => {
                for (i, a) in p.adts.iter().enumerate() { for (k, v) in a.variants.iter().enumerate() { if let Some(j) = v.fields.iter().position(|f| f.span == s) { return self.describe(Target::Field(AdtId(i as u32), k as u32, j as u32)); } } }
                for f in &p.fns { if let Some(q) = f.params.iter().find(|q| q.span == s) { return Some((format!("{}{}: {}", q.mode.prefix(), q.name, p.show(q.ty)), String::new(), String::new())); } }
                (p.sm.snippet(s).to_string(), tr!("type parameter", "类型参数"), String::new())
            }
        })
    }
    /// 悬停内容（Markdown）
    pub fn hover(&self, t: Target) -> Option<String> {
        let (code, doc, from) = self.describe(t)?;
        let mut s = format!("```heng\n{code}\n```");
        if !doc.is_empty() { s.push_str("\n---\n"); s.push_str(&doc); }
        if !from.is_empty() { s.push_str(&format!("\n\n*{}*", tr!("from `{from}`", "来自 `{from}`"))); }
        Some(s)
    }
}

/// 这个类型赋值时会怎样
pub fn kind_of(p: &Program, a: AdtId) -> String {
    let d = p.adt(a);
    let me = Ty::adt(a, d.generics.iter().enumerate().map(|(i, g)| Ty::new(TyKind::Param(i as u32, g.name))).collect());
    let plain = |of: &dyn Fn(&Ty) -> Ty| { let mut g = d.generics.clone(); for (i, x) in g.iter_mut().enumerate() { let t = of(&Ty::new(TyKind::Param(i as u32, x.name))); x.bounds.push(TraitRef { id: p.lang_trait("Plain"), args: vec![t] }); } crate::sema::infer::Infer::new(p, g).is_plain(me) };
    let refs = d.variants.iter().flat_map(|v| &v.fields).any(|f| f.ty.any(&mut |t| match t.kind() { TyKind::Ref(..) => true, TyKind::Adt(b, _) => *b != a && p.adt(*b).is_view, _ => false }));
    let how = if d.is_view && !refs && d.variants.iter().flat_map(|v| &v.fields).any(|f| matches!(f.ty.kind(), TyKind::Fn(..))) { tr!("holds a closure: it lives no longer than what the closure borrows", "里面存着闭包：不能比闭包借用的东西活得更久") }
        else if d.is_view { tr!("a view: it borrows from something else", "视图：里面借用了别处的内容") }
        else if crate::sema::infer::Infer::new(p, d.generics.clone()).is_plain(me) { tr!("plain data: copied implicitly", "朴素类型：赋值时隐式复制") }
        else if !d.generics.is_empty() && plain(&|t| *t) { tr!("like its contents: plain contents are copied implicitly, others are moved", "随内容而定：内容朴素时隐式复制，否则赋值是移动") }
        else { tr!("owns resources: moved, copied only with `.copy()`", "拥有资源：赋值是移动，复制要写 `.copy()`") };
    format!("*{how}*")
}
/// 关键字的一句话说明
pub fn keyword(k: &str) -> Option<String> {
    Some(match k {
        "own" => tr!("**own**: takes ownership. The value moves here, and the caller can no longer use it.", "**own**：拿走。值移动到这里，原来的地方不能再用。"),
        "mut" => tr!("**mut**: may modify the value in place. The call site must say `mut` too.", "**mut**：可以原地修改。调用处也必须写 `mut`。"),
        "ref" => tr!("**ref**: a read-only borrow that is kept as a value.", "**ref**：作为值保存下来的只读借用。"),
        "let" => tr!("**let**: gives a value a name; the name cannot be changed.", "**let**：给值起个名字，不能修改。"),
        "var" => tr!("**var**: a variable that owns its value and can be changed.", "**var**：拥有自己的值、可以修改的变量。"),
        "raise" => tr!("**raise**: returns an error from this function.", "**raise**：让当前函数返回一个错误。"),
        "dyn" => tr!("**dyn Trait**: a boxed value whose type is only known at run time. Calls go through a table; creating one allocates.", "**dyn Trait**：装箱的值，运行时才知道具体类型。调用要查表，创建时分配内存。"),
        "unsafe" => tr!("**unsafe**: the compiler cannot check this block; you have to.", "**unsafe**：这一段编译器检查不了，要由人来保证。"),
        "pass" => tr!("**pass**: does nothing.", "**pass**：什么也不做。"),
        _ => return None,
    })
}
