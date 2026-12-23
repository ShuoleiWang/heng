//! `heng doc`：在终端里查标准库（和当前包）的文档；`--markdown` 生成参考手册。
//! 内容全部来自源码里 `##` 开头的说明和真实的签名，所以不会过时。
use crate::base::*;
use crate::cli::{fail, help, paint, Args};
use crate::lsp::index::kind_of;
use crate::project::Unit;
use crate::sema::collect::Root;
use crate::sema::*;
use crate::tr;
use crate::ty::*;

/// 一条：签名和说明
struct Item { sig: String, doc: String }
struct Page { title: String, code: String, doc: String, groups: Vec<(String, Vec<Item>)> }

/// 没有写进任何模块名的部分：按主题排列
const CORE: &[(&str, &str, &[&str])] = &[
    ("Built-in functions", "内建函数", &["print", "eprint", "panic", "todo", "drop", "replace", "swap", "discriminant"]),
    ("Numbers, booleans, characters", "数字、布尔与字符", &["int", "float", "bool", "char"]),
    ("Text", "文本", &["str"]),
    ("Containers", "容器", &["List", "Map", "Set"]),
    ("Values that may be missing, and errors", "可能没有的值与错误", &["Option", "Result", "Error"]),
    ("Iteration", "迭代", &["Iterator", "Range"]),
    ("Heap and sharing", "堆与共享", &["Box", "Shared", "Weak", "Cell"]),
    ("Formatting", "格式化", &["Formatter"]),
    ("Traits", "特征", &["Show", "Eq", "Ord", "Hash", "Copy", "Plain", "Drop", "Send", "Share", "Deref", "DerefMut", "Number", "Sum", "Add", "Sub", "Mul", "Div", "Rem", "Neg", "BitAnd", "BitOr", "BitXor", "AddAssign", "SubAssign", "MulAssign", "DivAssign"]),
];

struct Docs<'a> { p: &'a Program }
impl<'a> Docs<'a> {
    fn text(d: &Option<std::rc::Rc<str>>) -> String { d.as_ref().map_or(String::new(), |d| d.trim_end().to_string()) }
    fn fn_doc(&self, f: FnId) -> String {
        let d = self.p.func(f);
        let s = Self::text(&d.decl.doc);
        if !s.is_empty() { return s; }
        // 实现没有写说明时用 trait 里的
        if let Container::Impl(i) = d.container { if let Some(tr) = &self.p.imp(i).trait_ref { if let Some(m) = self.p.tr(tr.id).methods.iter().find(|m| self.p.func(**m).name == d.name) { return Self::text(&self.p.func(*m).decl.doc); } } }
        s
    }
    /// `read(path: str) -> str!`；针对特定类型的方法保留类型：`List[str].join(…)`
    fn sig(&self, f: FnId) -> String {
        let d = self.p.func(f);
        let s = self.p.show_sig(f);
        let s = s.strip_prefix("fn ").unwrap_or(&s);
        let whole = match d.container { Container::Impl(i) => !generic(self.p.imp(i).self_ty), _ => false };
        let s = if whole { s.to_string() } else { let path = self.p.fn_path(f); let cut = path.len() - d.name.len(); s[cut..].to_string() };
        format!("{}{s}", if d.decl.is_unsafe { "unsafe " } else { "" })
    }
    fn item(&self, f: FnId) -> Item { Item { sig: self.sig(f), doc: self.fn_doc(f) } }
    /// 某类型自己的公开方法，按源码顺序
    fn methods(&self, h: Head) -> Vec<FnId> {
        let mut v: Vec<FnId> = self.p.inherent.iter().filter(|((k, n), _)| *k == h && !n.starts_with('_')).flat_map(|(_, v)| v.iter().copied()).collect();
        v.sort_by_key(|f| { let s = self.p.func(*f).decl.span; (s.file, s.lo) });
        v.dedup();
        v
    }
    fn traits(&self, h: Head) -> String {
        let mut v: Vec<String> = self.p.impls.iter().filter(|i| !i.derived && Head::of(i.self_ty) == Some(h)).filter_map(|i| i.trait_ref.as_ref()).filter(|t| !self.p.tr(t.id).name.starts_with('_')).map(|t| self.p.show_trait(t)).collect();
        v.sort();
        v.dedup();
        v.join(", ")
    }
    fn ty(&self, d: Def) -> Page {
        let p = self.p;
        let (h, title, code, doc) = match d {
            Def::Adt(a) => {
                let x = p.adt(a);
                let g = p.show_generics(&x.generics);
                let mut s = format!("{} {}{g}", if x.is_enum { "enum" } else { "struct" }, x.name);
                let fields = |v: &VariantDef| v.fields.iter().filter(|f| !f.name.starts_with('_')).map(|f| if f.name.starts_with(|c: char| c.is_ascii_digit()) { p.show(f.ty) } else { format!("{}: {}", f.name, p.show(f.ty)) }).collect::<Vec<_>>();
                let rows: Vec<(String, String)> = if x.is_enum { x.variants.iter().map(|v| { let f = fields(v); (if f.is_empty() { v.name.to_string() } else { format!("{}({})", v.name, f.join(", ")) }, Self::text(&v.doc)) }).collect() }
                    else { x.variants[0].fields.iter().filter(|f| !f.name.starts_with('_')).map(|f| (format!("{}: {}", f.name, p.show(f.ty)), Self::text(&f.doc))).collect() };
                if !rows.is_empty() { s.push(':'); }
                for (r, d) in rows { s.push_str(&format!("\n    {r}")); if !d.is_empty() { s.push_str(&format!("  # {}", d.lines().next().unwrap_or(""))); } }
                let mut doc = Self::text(&x.doc);
                if !doc.is_empty() { doc.push_str("\n\n"); }
                doc.push_str(&kind_of(p, a));
                (Head::Adt(a), format!("{}{g}", x.name), s, doc)
            }
            Def::Prim(k) => match k {
                PrimName::Int(i) => (Head::Int(i), i.name().to_string(), String::new(), if i == IntTy::I64 { tr!("64-bit signed integer. `i8`…`i64` and `u8`…`u64` have the same methods.", "64 位有符号整数。`i8`…`i64`、`u8`…`u64` 有同样的方法。") } else { String::new() }),
                PrimName::Float(b) => (Head::Float(b), if b == 64 { "float" } else { "f32" }.into(), String::new(), if b == 64 { tr!("64-bit floating point number. `f32` has the same methods.", "64 位浮点数。`f32` 有同样的方法。") } else { String::new() }),
                PrimName::Bool => (Head::Bool, "bool".into(), String::new(), tr!("`true` or `false`", "`true` 或 `false`")),
                PrimName::Char => (Head::Char, "char".into(), String::new(), tr!("one Unicode character", "一个 Unicode 字符")),
                PrimName::Never => (Head::Fn, "never".into(), String::new(), tr!("the type of code that never returns", "永远不会返回的代码的类型")),
                PrimName::Ptr => (Head::Ptr, "ptr[T]".into(), String::new(), tr!("raw pointer, only usable in `unsafe`", "裸指针，只能在 `unsafe` 里使用")),
            },
            _ => unreachable!(),
        };
        let mut groups = vec![(String::new(), self.methods(h).into_iter().map(|f| self.item(f)).collect::<Vec<_>>())];
        let t = self.traits(h);
        if !t.is_empty() { groups.push((tr!("Implements", "实现了"), vec![Item { sig: t, doc: String::new() }])); }
        groups.retain(|g| !g.1.is_empty());
        Page { title, code, doc, groups }
    }
    fn tr(&self, t: TraitId) -> Page {
        let (p, d) = (self.p, self.p.tr(t));
        let g = p.show_generics(&d.generics[1..]);
        let v = d.methods.iter().filter(|m| !p.func(**m).name.starts_with('_')).map(|m| self.item(*m)).collect::<Vec<_>>();
        Page { title: format!("{}{g}", d.name), code: format!("trait {}{g}", d.name), doc: Self::text(&d.doc), groups: if v.is_empty() { vec![] } else { vec![(String::new(), v)] } }
    }
    fn konst(&self, c: ConstId) -> Item {
        let d = &self.p.consts[c.i()];
        let v = self.p.sm.snippet(d.decl.value.span);
        Item { sig: format!("{}: {} = {}", d.name, self.p.show(d.ty), if v.len() > 60 || v.contains('\n') { "…" } else { v }), doc: Self::text(&d.decl.doc) }
    }
    fn public(&self, d: Def) -> bool {
        let n = match d { Def::Fn(f) => { let x = self.p.func(f); if x.decl.is_extern || x.kind != FnKind::Normal && x.kind != FnKind::Intrinsic { return false; } x.name } Def::Adt(a) => self.p.adt(a).name, Def::Trait(t) => self.p.tr(t).name, Def::Const(c) => self.p.consts[c.i()].name, Def::Alias(a) => self.p.aliases[a.i()].name, _ => return false };
        !n.starts_with('_') && !n.starts_with('<')
    }
    /// 一个模块：函数与常量在前，类型各占一节
    fn module(&self, m: ModId) -> Vec<Page> {
        let x = self.p.module(m);
        let (mut fns, mut consts, mut rest) = (vec![], vec![], vec![]);
        for d in x.items.iter().filter(|d| self.public(**d)) {
            match *d {
                Def::Fn(f) => fns.push(self.item(f)),
                Def::Const(c) => consts.push(self.konst(c)),
                // 迭代器之类只是方法的返回值，自己没有可说的
                Def::Adt(_) => { let p = self.ty(*d); if p.groups.iter().any(|g| g.0.is_empty()) || p.code.contains('\n') || matches!(d, Def::Adt(a) if self.p.adt(*a).doc.is_some()) { rest.push(p); } }
                Def::Trait(t) => rest.push(self.tr(t)),
                Def::Alias(a) => { let a = &self.p.aliases[a.i()]; consts.push(Item { sig: format!("type {} = {}", a.name, self.p.sm.snippet(a.decl.ty.span)), doc: String::new() }); }
                _ => {}
            }
        }
        let mut groups = vec![(String::new(), consts), (String::new(), fns)];
        groups.retain(|g| !g.1.is_empty());
        let mut v = vec![Page { title: if x.name.is_empty() { "main".into() } else { x.name.clone() }, code: String::new(), doc: Self::text(&x.ast.doc), groups }];
        v.append(&mut rest);
        v
    }
    fn builtin(&self, n: &str) -> Option<Page> {
        let d = self.p.prelude.and_then(|m| self.p.module(m).scope.get(&Sym::new(n)).copied());
        self.def(d?)
    }
    fn def(&self, d: Def) -> Option<Page> {
        let one = |i: Item| Page { title: String::new(), code: String::new(), doc: String::new(), groups: vec![(String::new(), vec![i])] };
        Some(match d {
            Def::Adt(_) | Def::Prim(_) => self.ty(d),
            Def::Trait(t) => self.tr(t),
            Def::Fn(f) => one(self.item(f)),
            Def::Const(c) => one(self.konst(c)),
            Def::Builtin(b) => one(Item { sig: format!("{}(…, sep: str = \" \", end: str = \"\\n\")", if b == Builtin::Print { "print" } else { "eprint" }), doc: if b == Builtin::Print { tr!("Prints any number of values.", "打印任意多个值") } else { tr!("Prints to standard error.", "打印到标准错误") } }),
            Def::Alias(_) | Def::Variant(..) | Def::Mod(_) => return None,
        })
    }
    /// `fs`、`fs.read`、`List`、`List.sort_by`、`regex.Regex.find`、`Regex`
    fn find(&self, q: &str) -> Option<Vec<Page>> {
        let path: Vec<&str> = q.trim_start_matches("std.").split('.').collect();
        let p = self.p;
        let member = |d: Def, rest: &[&str]| -> Option<Vec<Page>> {
            let Some(n) = rest.first() else { return Some(vec![self.def(d)?]) };
            let f = match d {
                Def::Trait(t) => p.tr(t).methods.iter().copied().find(|m| p.func(*m).name.as_str() == *n)?,
                Def::Adt(a) => *p.inherent.get(&(Head::Adt(a), Sym::new(n)))?.first()?,
                Def::Prim(PrimName::Int(i)) => *p.inherent.get(&(Head::Int(i), Sym::new(n)))?.first()?,
                Def::Prim(PrimName::Float(b)) => *p.inherent.get(&(Head::Float(b), Sym::new(n)))?.first()?,
                Def::Prim(PrimName::Bool) => *p.inherent.get(&(Head::Bool, Sym::new(n)))?.first()?,
                Def::Prim(PrimName::Char) => *p.inherent.get(&(Head::Char, Sym::new(n)))?.first()?,
                _ => return None,
            };
            let mut i = self.item(f);
            i.sig = p.show_sig(f).trim_start_matches("fn ").to_string();
            Some(vec![Page { title: String::new(), code: String::new(), doc: String::new(), groups: vec![(String::new(), vec![i])] }])
        };
        for (i, m) in p.mods.iter().enumerate() {
            let short = m.name.trim_start_matches("std.");
            if m.is_core || short != path[0] { continue; }
            if path.len() == 1 { return Some(self.module(ModId(i as u32))); }
            return member(*m.scope.get(&Sym::new(path[1]))?, &path[2..]);
        }
        if let Some(d) = p.prelude.and_then(|m| p.module(m).scope.get(&Sym::new(path[0])).copied()) { return member(d, &path[1..]); }
        // 没写模块名：在全部模块里找
        let d = p.mods.iter().filter(|m| !m.is_core).flat_map(|m| m.items.iter().copied()).find(|d| self.public(*d) && self.name(*d) == path[0])?;
        member(d, &path[1..])
    }
    fn name(&self, d: Def) -> String {
        match d { Def::Fn(f) => self.p.func(f).name, Def::Adt(a) => self.p.adt(a).name, Def::Trait(t) => self.p.tr(t).name, Def::Const(c) => self.p.consts[c.i()].name, _ => return String::new() }.to_string()
    }
    fn all_names(&self) -> Vec<Sym> {
        let mut v: Vec<Sym> = self.p.mods.iter().filter(|m| !m.is_core).flat_map(|m| std::iter::once(Sym::new(m.name.trim_start_matches("std."))).chain(m.items.iter().filter(|d| self.public(**d)).map(|d| Sym::new(&self.name(*d))))).collect();
        if let Some(m) = self.p.prelude { v.extend(self.p.module(m).scope.keys().copied()); }
        v
    }
    /// 要写进目录的模块：标准库在前，当前包在后
    fn modules(&self) -> Vec<ModId> {
        let mut v: Vec<ModId> = (0..self.p.mods.len()).map(|i| ModId(i as u32)).filter(|m| { let x = self.p.module(*m); !x.is_core && x.name != "std.prelude" && (x.is_std || x.pkg == 1) }).collect();
        v.sort_by_key(|m| { let x = self.p.module(*m); (!x.is_std, x.name.clone()) });
        v
    }
}
/// `List[T]`、`Map[K, V]`：参数都只是名字
fn generic(t: Ty) -> bool { match t.kind() { TyKind::Adt(_, a) => a.iter().all(|x| matches!(x.kind(), TyKind::Param(..))), TyKind::Ptr(x) => matches!(x.kind(), TyKind::Param(..)), _ => true } }

// ------------------------------------------------------------ 输出

fn show(p: &Page, out: &mut String) {
    if !p.code.is_empty() { for (i, l) in p.code.lines().enumerate() { out.push_str(&if i == 0 { paint("1;36", l) } else { l.to_string() }); out.push('\n'); } }
    else if !p.title.is_empty() { out.push_str(&paint("1;36", &p.title)); out.push('\n'); }
    for l in p.doc.lines() { out.push_str(&format!("    {l}").trim_end().to_string()); out.push('\n'); }
    for (g, v) in &p.groups {
        if !p.title.is_empty() { out.push('\n'); }
        if !g.is_empty() { let c = tr!(": ", "："); out.push_str(&format!("  {g}{c}{}\n", v[0].sig)); continue; }
        for i in v {
            let pad = if p.title.is_empty() { "" } else { "  " };
            out.push_str(&format!("{pad}{}\n", paint("1", &i.sig)));
            for l in i.doc.lines() { out.push_str(format!("{pad}    {l}").trim_end()); out.push('\n'); }
        }
    }
    out.push('\n');
}
fn markdown(p: &Page, level: usize, out: &mut String) {
    if !p.title.is_empty() { out.push_str(&format!("{} {}\n\n", "#".repeat(level), if level > 2 { format!("`{}`", p.title) } else { p.title.clone() })); }
    if p.code.contains('\n') { out.push_str(&format!("```heng\n{}\n```\n\n", p.code)); }
    if !p.doc.is_empty() { out.push_str(&p.doc); out.push_str("\n\n"); }
    let c = tr!(": ", "：");
    for (g, v) in &p.groups {
        if !g.is_empty() { out.push_str(&format!("{g}{c}`{}`\n\n", v[0].sig)); continue; }
        for i in v {
            let mut l = i.doc.lines();
            out.push_str(&match l.next() { Some(d) => format!("- `{}`{c}{d}\n", i.sig), None => format!("- `{}`\n", i.sig) });
            for d in l { out.push_str(format!("  {d}").trim_end()); out.push('\n'); }
        }
        out.push('\n');
    }
}
fn manual(d: &Docs) -> String {
    let mut o = format!("# {}\n\n", tr!("Standard library reference", "标准库参考"));
    o.push_str(&tr!("<!-- Generated by `heng doc --markdown`. Edit the `##` comments in the source instead. -->\n\nLook things up in the terminal with `heng doc fs`, `heng doc List.sort_by` or `heng doc Regex`.\n\nIn a signature, `mut` means that the value is modified, `own` that it is taken, and nothing at all that it is only looked at; `-> T!` may fail, and `-> T?` may have no value.\n\n", "<!-- 由 `heng doc --markdown` 生成；要修改内容，请改源码里 `##` 开头的说明 -->\n\n在终端里可以随时查：`heng doc fs`、`heng doc List.sort_by`、`heng doc Regex`。\n\n签名里 `mut` 表示会修改，`own` 表示拿走，什么都不写表示只是看；`-> T!` 表示可能失败，`-> T?` 表示可能没有。\n\n"));
    o.push_str(&format!("## {}\n\n", tr!("Available without importing", "不需要导入")));
    for (en, zh, names) in CORE {
        o.push_str(&format!("### {}\n\n", if lang_zh() { zh } else { en }));
        let pages: Vec<Page> = names.iter().filter_map(|n| d.builtin(n)).collect();
        let small = pages.iter().all(|p| p.title.is_empty());
        for p in &pages { let mut s = String::new(); markdown(p, 4, &mut s); if small { s = s.trim_end().to_string() + "\n"; } o.push_str(&s); }
        if small { o.push('\n'); }
    }
    for m in d.modules() { for (i, p) in d.module(m).iter().enumerate() { markdown(p, if i == 0 { 2 } else { 3 }, &mut o); } }
    o.trim_end().to_string() + "\n"
}

pub fn run(v: &[String]) -> Result<i32, i32> {
    let a = Args::parse(v, &["--markdown"], &[], false).map_err(fail)?;
    if a.has("--help") { return Ok(help("doc")); }
    // 在包里运行时，也能查这个包自己的模块
    let mut u = match crate::project::find_root(&std::env::current_dir().unwrap_or_default()) {
        Some(_) => Unit::open(None, Default::default()).map_err(fail)?.whole(),
        None => Unit { loader: Loader::new(), roots: vec![], name: String::new(), has_main: false, root: None },
    };
    for m in Loader::std_modules() { if m != "prelude" && !m.starts_with("core/") { u.roots.push(Root { pkg: 0, path: vec![Sym::new(&m)], is_main: false }); } }
    let p = collect::analyze(u.loader, &u.roots);
    let d = Docs { p: &p };
    let mut out = String::new();
    if a.has("--markdown") && a.pos.is_empty() { print!("{}", manual(&d)); return Ok(0); }
    if a.pos.is_empty() {
        out.push_str(&tr!("Modules (`heng doc fs` shows one):\n\n", "模块（用 `heng doc fs` 查看其中一个）：\n\n"));
        for m in d.modules() {
            let x = p.module(m);
            let line = x.ast.doc.as_ref().and_then(|d| d.lines().next().map(|s| s.to_string())).unwrap_or_default();
            out.push_str(&format!("  {}{}\n", paint("1", &format!("{:<14}", x.name.trim_start_matches("std."))), line));
        }
        out.push_str(&tr!("\nAvailable without importing:\n\n", "\n不需要导入：\n\n"));
        for (en, zh, n) in CORE { let t = if lang_zh() { zh } else { en }; let n: Vec<&str> = n.iter().copied().take(10).collect(); out.push_str(&format!("  {t}{}{}\n", tr!(": ", "："), n.join(", "))); }
        print!("{out}");
        return Ok(0);
    }
    for q in &a.pos {
        let Some(v) = d.find(q) else {
            let mut s = tr!("nothing is called `{q}`", "找不到 `{q}`");
            let last = q.rsplit('.').next().unwrap_or(q);
            if let Some(k) = collect::similar(last, d.all_names().into_iter()) { s.push_str(&tr!("; did you mean `{k}`?", "；是不是想查 `{k}`？")); }
            return Err(fail(s));
        };
        for p in &v { if a.has("--markdown") { markdown(p, 2, &mut out); } else { show(p, &mut out); } }
    }
    print!("{}", out.trim_end().to_string() + "\n");
    Ok(0)
}
