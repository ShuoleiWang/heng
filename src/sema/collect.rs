//! 收集阶段：加载模块、声明名字、解析签名、自动派生 trait。
use super::infer::{Infer, Solved};
use super::*;
use crate::parser::{fresh_id, parse_block_text};
use crate::tr;

pub struct TyCx<'a> { pub module: ModId, pub generics: &'a [GenericDef], pub self_ty: Option<Ty> }

struct PendingImport { module: ModId, span: Span, name: Ident, local: Sym, from: Option<ModId>, sub: Option<ModId>, path: String }
enum AdtAst { Struct(Rc<StructDecl>), Enum(Rc<EnumDecl>) }

struct Collector {
    p: Program,
    loader: Loader,
    keys: std::collections::HashMap<(usize, Vec<Sym>), Option<ModId>>,
    imports: Vec<PendingImport>,
    adt_ast: Vec<AdtAst>,
    trait_ast: Vec<Rc<TraitDecl>>,
    impl_ast: Vec<(ModId, Rc<ImplDecl>)>,
    script_ok: Vec<ModId>,
    /// 直接要编译的模块：只有它们的测试会运行
    root_mods: Vec<ModId>,
    /// `ref(self.text) T` 里写到的字段类型，等视图信息算好后再检查
    origin_paths: Vec<(Span, Ty, bool)>,
}

/// 要编译的根模块
#[derive(Clone, Debug)]
pub struct Root { pub pkg: usize, pub path: Vec<Sym>, pub is_main: bool }

pub fn analyze(loader: Loader, roots: &[Root]) -> Program {
    let mut c = Collector { p: Program::default(), loader, keys: Default::default(), imports: vec![], adt_ast: vec![], trait_ast: vec![], impl_ast: vec![], script_ok: vec![], root_mods: vec![], origin_paths: vec![] };
    c.p.index_std = c.loader.index_std;
    let pre = c.load(0, &[Sym::new("prelude")]);
    c.p.prelude = pre;
    let mut main_mod = None;
    for r in roots {
        match c.load(r.pkg, &r.path) {
            Some(m) => { c.root_mods.push(m); if r.is_main { c.script_ok.push(m); main_mod = Some(m); } }
            None => {
                let name = if r.path.is_empty() { c.loader.pkgs[r.pkg].entry.display().to_string() } else { r.path.iter().map(|s| s.as_str()).collect::<Vec<_>>().join(".") };
                c.p.err(Diag::error("E0200", Span { file: u32::MAX, lo: 0, hi: 0 }, tr!("cannot read `{name}`", "无法读取 `{name}`")));
            }
        }
    }
    c.declare_all();
    c.resolve_imports();
    c.signatures();
    c.check_sizes();
    c.check_c_types();
    for (span, t, whole) in std::mem::take(&mut c.origin_paths) {
        if whole || t.is_error() || t.has_param() || c.p.holds_refs(t) { continue; }
        let ts = c.p.show(t);
        c.p.err(Diag::error("E0241", span, tr!("this field is an owned `{ts}`, so there is no borrow inside it", "这个字段是拥有的 `{ts}`，里面没有借用"))
            .help(tr!("borrow from the parameter itself: `ref(self) T`", "直接借自参数本身：`ref(self) T`")));
    }
    c.derive();
    c.impl_by_fields();
    c.check_impls();
    c.find_main(main_mod);
    c.p
}

pub fn edit_distance(a: &str, b: &str) -> usize {
    let (a, b): (Vec<char>, Vec<char>) = (a.chars().collect(), b.chars().collect());
    let mut d: Vec<usize> = (0..=b.len()).collect();
    for i in 1..=a.len() {
        let mut prev = d[0];
        d[0] = i;
        for j in 1..=b.len() {
            let t = d[j];
            d[j] = (d[j] + 1).min(d[j - 1] + 1).min(prev + (a[i - 1] != b[j - 1]) as usize);
            prev = t;
        }
    }
    d[b.len()]
}
/// 其他语言（多是 Python）的模块在衡里叫什么；空字符串表示不需要
fn std_for(n: &str) -> Option<&str> {
    let has = |n: &str| STD_FILES.iter().any(|f| f.0.strip_suffix(".heng") == Some(n));
    Some(match n.split('.').next().unwrap_or(n) {
        n if has(n) && !matches!(n, "prelude" | "mem") => n,
        "re" => "regex", "sys" => "os", "datetime" | "calendar" => "time", "threading" | "multiprocessing" | "concurrent" | "queue" => "thread",
        "subprocess" => "process", "socket" => "net", "hashlib" | "zlib" => "hash", "argparse" => "args", "pathlib" => "path", "shutil" | "glob" => "fs",
        "requests" | "urllib" | "httpx" => "http", "base64" | "binascii" => "encoding", "heapq" => "collections", "statistics" => "math",
        "typing" | "dataclasses" | "enum" | "abc" | "functools" | "itertools" | "operator" | "copy" | "__future__" => "",
        _ => return None,
    })
}
/// 标准库的哪个模块里有这个名字的公开条目（包括还没有导入的模块）
fn std_home(n: &str) -> Option<String> {
    STD_FILES.iter().filter(|f| !f.0.starts_with("core/") && f.0 != "prelude.heng").find(|f| f.1.lines().any(|l| {
        let w = ["fn ", "struct ", "enum ", "trait ", "const ", "type "].iter().find_map(|k| l.strip_prefix(k));
        w.map_or(false, |w| w.strip_prefix(n).map_or(false, |r| !r.starts_with(|c: char| c.is_alphanumeric() || c == '_')))
    })).map(|f| format!("std.{}", f.0.trim_end_matches(".heng").replace('/', ".")))
}
pub fn similar<'a>(want: &str, names: impl Iterator<Item = Sym>) -> Option<Sym> {
    let n = want.chars().count();
    // 单个字母之间谈不上拼错，只看大小写
    let lim = if n < 2 { 0 } else { (n / 3).clamp(1, 3) };
    names.filter(|n| n.as_str() != want).map(|n| (edit_distance(&want.to_lowercase(), &n.to_lowercase()), n)).filter(|x| x.0 <= lim).min_by_key(|x| x.0).map(|x| x.1)
}

impl Collector {
    // ------------------------------------------------------------ 模块加载
    fn load(&mut self, pkg: usize, path: &[Sym]) -> Option<ModId> {
        // 入口文件不论怎样被引用都是同一个模块
        let pk = &self.loader.pkgs[pkg];
        let path = if pkg > 0 && path.len() == 1 && pk.entry == pk.root.join(format!("{}.heng", path[0])) { &[][..] } else { path };
        let key = (pkg, path.to_vec());
        if let Some(m) = self.keys.get(&key) { return *m; }
        self.keys.insert(key.clone(), None);
        let (file, text) = self.loader.find(pkg, path)?;
        let disp = self.loader.display(&file);
        let fid = self.p.sm.add(disp, &text, pkg == 0);
        let shown = self.p.sm.files[fid as usize].path.clone();
        let ast = self.loader.parse(fid, &shown, &text, &mut self.p.diags.borrow_mut());
        let id = ModId(self.p.mods.len() as u32);
        let mut name: Vec<&str> = vec![];
        let pn = self.loader.pkgs[pkg].name.clone();
        if pkg == 0 || pkg > 1 { name.push(&pn); }
        name.extend(path.iter().map(|s| s.as_str()));
        let name = name.join(".");
        self.p.mods.push(ModuleInfo { name, pkg, file: fid, scope: Map::default(), lost: vec![], imported: Map::default(), ast: ast.clone(), is_std: pkg == 0, is_core: pkg == 0 && path.first().map_or(false, |s| s.as_str() == "core"), items: vec![] });
        self.keys.insert(key, Some(id));
        for it in &ast.items { if let Item::Import(i) = it { self.load_import(id, pkg, i); } }
        Some(id)
    }
    fn locate(&self, pkg: usize, path: &[Ident]) -> (usize, Vec<Sym>) {
        let first = path[0].name;
        let rest: Vec<Sym> = path[1..].iter().map(|i| i.name).collect();
        if first.as_str() == "std" { return (0, rest); }
        let pk = &self.loader.pkgs[pkg];
        if let Some(&d) = pk.deps.get(&first) { return (d, rest); }
        // 本包的名字：指本包的库
        if pkg > 0 && first.as_str() == pk.name && self.loader.find(pkg, &[first]).is_none() {
            if !rest.is_empty() { return (pkg, rest); }
            if self.loader.read(&pk.root.join("lib.heng")).is_some() { return (pkg, vec![Sym::new("lib")]); }
        }
        (pkg, path.iter().map(|i| i.name).collect())
    }
    fn load_import(&mut self, id: ModId, pkg: usize, i: &ImportDecl) {
        let (tp, tpath) = self.locate(pkg, &i.path);
        let disp = i.path.iter().map(|s| s.name.as_str()).collect::<Vec<_>>().join(".");
        let is_dep = tp != pkg || tp == 0;
        let missing = |c: &Collector, sp: Span, disp: &str| {
            let mut d = Diag::error("E0201", sp, tr!("cannot find module `{disp}`", "找不到模块 `{disp}`"));
            if let (false, Some(s)) = (is_dep, std_for(disp)) {
                d = if s.is_empty() { d.help(tr!("not needed: types, enums, data classes and iterators are part of the language", "不需要它：类型、枚举、数据类、迭代器都是语言自带的")) }
                    else { d.fix(tr!("in Heng this is `std.{s}`", "衡里对应的是 `std.{s}`"), i.path[0].span.to(i.path.last().unwrap().span), format!("std.{s}")) };
            } else if !is_dep {
                let rel = disp.replace('.', "/");
                let root = c.loader.display(&c.loader.pkgs[pkg].root);
                let root = if root.is_empty() { ".".to_string() } else { root };
                d = d.help(tr!("expected a file `{root}/{rel}.heng`, or a dependency declared in heng.toml", "需要有文件 `{root}/{rel}.heng`，或者在 heng.toml 里声明依赖"));
            } else if tp == 0 {
                let want = disp.strip_prefix("std.").unwrap_or(disp);
                if let Some(s) = similar(want, STD_FILES.iter().filter(|f| !f.0.starts_with("core/")).map(|f| Sym::new(f.0.trim_end_matches(".heng")))) { d = d.help(tr!("did you mean `std.{s}`?", "是不是想写 `std.{s}`？")); }
            }
            c.p.err(d);
        };
        match &i.kind {
            ImportKind::Module(alias) => {
                let last = *i.path.last().unwrap();
                match self.load(tp, &tpath) {
                    Some(m) => {
                        if alias.is_some() { self.p.record(last.span, Target::Def(Def::Mod(m))); }
                        let local = alias.unwrap_or(last);
                        self.imports.push(PendingImport { module: id, span: i.span, name: local, local: local.name, from: None, sub: Some(m), path: disp });
                    }
                    None => {
                        self.p.mods[id.i()].lost.push(alias.unwrap_or(last).name);
                        // `import std.http.Request`：模块里确实有这个名字，只是写法不对
                        if let (Some((n, up)), Some((base, _))) = (tpath.split_last(), disp.rsplit_once('.')) {
                            if let Some(b) = self.load(tp, up) { if self.declares(b, *n) {
                                let right = match alias { Some(a) => format!("from {base} import {n} as {}", a.name), None => format!("from {base} import {n}") };
                                self.p.err(Diag::error("E0201", last.span, tr!("`{n}` is not a module but something defined in `{base}`", "`{n}` 不是模块，而是 `{base}` 里定义的名字"))
                                    .fix(tr!("write `{right}`", "写成 `{right}`"), i.span, &right));
                                return;
                            } }
                        }
                        missing(self, last.span, &disp)
                    }
                }
            }
            ImportKind::Names(names) => {
                let base = self.load(tp, &tpath);
                if let Some(b) = base { self.p.record(i.path.last().unwrap().span, Target::Def(Def::Mod(b))); }
                for (n, alias) in names {
                    let declared = base.map_or(false, |b| self.declares(b, n.name));
                    let mut sub = None;
                    if !declared { let mut sp = tpath.clone(); sp.push(n.name); sub = self.load(tp, &sp); }
                    if base.is_none() && sub.is_none() {
                        missing(self, i.path.last().unwrap().span, &disp);
                        self.p.mods[id.i()].lost.extend(names.iter().map(|(n, a)| a.unwrap_or(*n).name));
                        return;
                    }
                    self.imports.push(PendingImport { module: id, span: i.span, name: *n, local: alias.unwrap_or(*n).name, from: base, sub, path: disp.clone() });
                }
            }
        }
    }
    fn declares(&self, m: ModId, n: Sym) -> bool {
        self.p.mods[m.i()].ast.items.iter().any(|it| match it {
            Item::Fn(d) => d.name.name == n, Item::Struct(d) => d.name.name == n, Item::Enum(d) => d.name.name == n, Item::Trait(d) => d.name.name == n,
            Item::Const(d) => d.name.name == n, Item::Alias(d) => d.name.name == n, Item::Impl(_) | Item::Test(..) => false,
            Item::Import(i) => match &i.kind { ImportKind::Module(a) => a.unwrap_or(*i.path.last().unwrap()).name == n, ImportKind::Names(v) => v.iter().any(|(x, a)| a.unwrap_or(*x).name == n) },
        })
    }

    // ------------------------------------------------------------ 声明
    fn define(&mut self, m: ModId, name: Ident, d: Def) {
        let mi = &mut self.p.mods[m.i()];
        if let Some(old) = mi.scope.insert(name.name, d) {
            let n = name.name;
            let mut e = Diag::error("E0202", name.span, tr!("`{n}` is defined twice in this file", "`{n}` 在本文件里定义了两次"));
            if let Some(s) = self.p.def_span(old) { e = e.label(s, tr!("first defined here", "第一次定义在这里")); }
            self.p.err(e);
        }
        self.p.mods[m.i()].items.push(d);
    }
    fn declare_all(&mut self) {
        for mi in 0..self.p.mods.len() {
            let m = ModId(mi as u32);
            let ast = self.p.mods[mi].ast.clone();
            let is_core = self.p.mods[mi].is_core;
            for it in &ast.items {
                let fns = |c: &Self, v: &[Rc<FnDecl>]| for f in v { c.check_attrs(m, &f.attrs, Some(f)); };
                match it {
                    Item::Struct(d) => { self.check_attrs(m, &d.attrs, None); fns(self, &d.methods); }
                    Item::Enum(d) => { self.check_attrs(m, &d.attrs, None); fns(self, &d.methods); }
                    Item::Trait(d) => { self.check_attrs(m, &d.attrs, None); fns(self, &d.methods); }
                    Item::Impl(d) => fns(self, &d.methods),
                    Item::Fn(d) => self.check_attrs(m, &d.attrs, Some(d)),
                    _ => {}
                }
                match it {
                    Item::Struct(d) => self.declare_adt(m, d.name, false, d.doc.clone(), AdtAst::Struct(d.clone()), is_core),
                    Item::Enum(d) => self.declare_adt(m, d.name, true, d.doc.clone(), AdtAst::Enum(d.clone()), is_core),
                    Item::Trait(d) => {
                        let id = TraitId(self.p.traits.len() as u32);
                        self.p.traits.push(TraitDef { name: d.name.name, module: m, span: d.name.span, generics: vec![], defaults: vec![], supers: vec![], methods: vec![], doc: d.doc.clone() });
                        self.trait_ast.push(d.clone());
                        if is_core { self.p.lang.traits.insert(d.name.name.as_str(), id); }
                        self.define(m, d.name, Def::Trait(id));
                    }
                    Item::Alias(d) => {
                        let id = AliasId(self.p.aliases.len() as u32);
                        self.p.aliases.push(AliasDef { name: d.name.name, module: m, decl: d.clone() });
                        self.define(m, d.name, Def::Alias(id));
                    }
                    Item::Impl(d) => self.impl_ast.push((m, d.clone())),
                    _ => {}
                }
            }
            if !ast.script.stmts.is_empty() && !self.script_ok.contains(&m) && !matches!(ast.script.stmts[0].kind, StmtKind::Error) {
                self.p.err(Diag::error("E0204", ast.script.stmts[0].span, tr!("statements are only allowed at the top level of the main file", "只有主文件的顶层可以直接写语句"))
                    .help(tr!("move this into a function", "请把它放进函数里")));
            }
        }
        // 内建名字
        if let Some(pre) = self.p.prelude {
            let mut add = |n: &str, d: Def| { self.p.mods[pre.i()].scope.insert(Sym::new(n), d); };
            for t in IntTy::ALL { add(t.name(), Def::Prim(PrimName::Int(t))); }
            add("i64", Def::Prim(PrimName::Int(IntTy::I64)));
            add("float", Def::Prim(PrimName::Float(64)));
            add("f64", Def::Prim(PrimName::Float(64)));
            add("f32", Def::Prim(PrimName::Float(32)));
            add("bool", Def::Prim(PrimName::Bool));
            add("char", Def::Prim(PrimName::Char));
            add("never", Def::Prim(PrimName::Never));
            add("ptr", Def::Prim(PrimName::Ptr));
            add("print", Def::Builtin(Builtin::Print));
            add("eprint", Def::Builtin(Builtin::Eprint));
            // Some/None/Ok/Err 可以直接使用
            for (i, a) in self.adt_ast.iter().enumerate() {
                let n = self.p.adts[i].name;
                if !self.p.mods[self.p.adts[i].module.i()].is_core || !matches!(n.as_str(), "Option" | "Result") { continue; }
                if let AdtAst::Enum(d) = a { for (k, v) in d.variants.iter().enumerate() { self.p.mods[pre.i()].scope.insert(v.name.name, Def::Variant(AdtId(i as u32), k as u32)); } }
            }
        }
    }
    /// 属性只有固定的几种；会影响安全性的只允许标准库使用
    fn check_attrs(&self, m: ModId, attrs: &[Attr], f: Option<&FnDecl>) {
        const FNS: &[&str] = &["track_caller", "thread", "parallel"];
        const EXTERN: &[&str] = &["link", "symbol"];
        const TYPES: &[&str] = &["unique", "view", "single_thread", "interior", "c_layout"];
        const STD: &[&str] = &["intrinsic", "nonnull", "unbound", "lending", "once"];
        let std = self.p.mods[m.i()].is_std;
        let ext = f.map_or(false, |f| f.is_extern);
        for a in attrs {
            let n = a.name.name;
            let is = |l: &[&str]| l.contains(&n.as_str());
            if std && is(STD) { continue; }
            if is(EXTERN) && ext {
                // 会原样写进链接命令和目标文件
                let lib = n.as_str() == "link";
                let good = |b: u8| b.is_ascii_alphanumeric() || b == b'_' || lib && b"+-.".contains(&b) || !lib && b"$.".contains(&b);
                if a.arg.as_ref().map_or(false, |s| !s.is_empty() && !s.starts_with('-') && s.bytes().all(good)) { continue; }
                self.p.err(Diag::error("E0244", a.name.span, if lib { tr!("`@link` needs the name of a C library, e.g. `@link(\"z\")` for libz", "`@link` 要写明 C 库的名字，例如 `@link(\"z\")` 表示 libz") } else { tr!("`@symbol` needs the name of a C function, e.g. `@symbol(\"crc32\")`", "`@symbol` 要写明 C 函数的名字，例如 `@symbol(\"crc32\")`") }));
                continue;
            }
            if is(FNS) && f.is_some() && !ext || is(TYPES) && f.is_none() || is(&["unbound"]) && f.map_or(false, |f| f.is_unsafe) { continue; }
            let mut d = Diag::error("E0242", a.name.span, if is(EXTERN) { tr!("`@{n}` only applies to `extern fn`", "`@{n}` 只能用在 `extern fn` 上") }
                else if is(FNS) { tr!("`@{n}` only applies to functions", "`@{n}` 只能用在函数上") }
                else if is(TYPES) { tr!("`@{n}` only applies to structs and enums", "`@{n}` 只能用在结构体和枚举上") }
                else if is(STD) { tr!("`@{n}` can only be used inside the standard library", "`@{n}` 只能在标准库里使用") } else { tr!("unknown attribute `@{n}`", "未知属性 `@{n}`") });
            if !is(EXTERN) && !is(FNS) && !is(TYPES) { if let Some(s) = similar(&n, FNS.iter().chain(EXTERN).chain(TYPES).map(|k| Sym::new(k))) { d = d.maybe(tr!("did you mean `@{s}`?", "是不是想写 `@{s}`？"), a.name.span, s.as_str()); } }
            // 其他语言的标注：意思是语言自带的，或者不用写
            let why = match n.as_str() {
                "dataclass" => tr!("structs already have a constructor, comparison, hashing and printing", "结构体自带构造、比较、哈希和显示"),
                "property" => tr!("methods are called with parentheses", "方法调用时总是写括号"),
                "staticmethod" | "classmethod" => tr!("a method without `self` is static", "不写 `self` 的方法就是静态方法"),
                "override" | "Override" | "abstractmethod" => tr!("the trait already says so", "特征里已经写明了"),
                "inline" => tr!("the optimizer decides", "是否内联由优化器决定"),
                _ => String::new(),
            };
            if !why.is_empty() { d = d.fix(tr!("remove it: {why}", "去掉它：{why}"), Span { lo: a.name.span.lo - 1, ..a.name.span }, ""); }
            self.p.err(d);
        }
    }
    fn declare_adt(&mut self, m: ModId, name: Ident, is_enum: bool, doc: Option<Rc<str>>, ast: AdtAst, is_core: bool) {
        let attrs = match &ast { AdtAst::Struct(d) => &d.attrs, AdtAst::Enum(d) => &d.attrs };
        let has = |n: &str| attrs.iter().any(|a| a.name.name.as_str() == n);
        let (is_view, single_thread) = (has("view"), has("single_thread"));
        // 内部可变的类型必须有固定的身份，不能隐式复制
        let interior = single_thread || has("interior");
        let (unique, nonnull) = (has("unique") || interior, has("nonnull"));
        let id = AdtId(self.p.adts.len() as u32);
        self.p.adts.push(AdtDef { name: name.name, module: m, span: name.span, is_enum, generics: vec![], variants: vec![], methods: vec![], is_view, lent: is_view, shape: Shape::default(), unique, single_thread, interior, nonnull, c_layout: has("c_layout"), has_drop: false, doc });
        self.adt_ast.push(ast);
        if is_core { self.p.lang.adts.insert(name.name.as_str(), id); }
        self.define(m, name, Def::Adt(id));
    }

    fn resolve_imports(&mut self) {
        // 先声明函数与常量的名字（签名稍后解析），这样 from-import 能找到它们
        for mi in 0..self.p.mods.len() {
            let m = ModId(mi as u32);
            let ast = self.p.mods[mi].ast.clone();
            for it in &ast.items {
                match it {
                    Item::Fn(d) => { let f = self.new_fn(d.clone(), m, Container::None, FnKind::Normal); self.define(m, d.name, Def::Fn(f)); }
                    Item::Const(d) => {
                        let body = Block { span: d.value.span, stmts: vec![Stmt { span: d.value.span, kind: StmtKind::Expr(d.value.clone()) }] };
                        let fd = FnDecl { name: d.name, span: d.span, generics: vec![], self_param: None, params: vec![], ret: None, body: Some(body), attrs: vec![], is_unsafe: false, is_extern: false, wheres: vec![], doc: d.doc.clone() };
                        let func = self.new_fn(Rc::new(fd), m, Container::None, FnKind::Const);
                        let id = ConstId(self.p.consts.len() as u32);
                        self.p.consts.push(ConstDef { name: d.name.name, module: m, decl: d.clone(), ty: Ty::error(), func });
                        self.define(m, d.name, Def::Const(id));
                    }
                    _ => {}
                }
            }
        }
        for m in &self.p.mods { if m.is_core { for (n, d) in &m.scope { self.p.core_scope.insert(*n, *d); } } }
        let mut pending = std::mem::take(&mut self.imports);
        loop {
            let before = pending.len();
            let mut next = vec![];
            for i in pending {
                let def = match (i.sub, i.from) { (Some(m), _) => Some(Def::Mod(m)), (None, Some(b)) => self.p.mods[b.i()].scope.get(&i.name.name).copied(), _ => None };
                match def {
                    Some(d) => {
                        if i.sub.is_none() && i.name.name.starts_with('_') && !self.p.mods[i.module.i()].is_std {
                            let n = i.name.name;
                            self.p.err(Diag::error("E0203", i.name.span, tr!("`{n}` is private to its file", "`{n}` 是它所在文件的私有名字"))
                                .note(tr!("names starting with `_` are private", "以 `_` 开头的名字是私有的")));
                        }
                        self.p.refs.borrow_mut().push(RefInfo { span: i.name.span, target: Target::Def(d) });
                        let mi = &mut self.p.mods[i.module.i()];
                        if let Some(old) = mi.scope.get(&i.local) { if *old != d {
                            let n = i.local;
                            self.p.err(Diag::error("E0202", i.name.span, tr!("`{n}` is already defined in this file", "`{n}` 在本文件里已经有定义")).help(tr!("rename it: `import … as other_name`", "可以改名：`import … as 别名`")));
                            continue;
                        } }
                        mi.scope.insert(i.local, d);
                        mi.imported.insert(i.local, i.span);
                    }
                    None => next.push(i),
                }
            }
            pending = next;
            if pending.is_empty() || pending.len() == before { break; }
        }
        for i in pending {
            let (n, path) = (i.name.name, &i.path);
            if let (PROBE, Some(b)) = (n.as_str(), i.from) { self.p.see(Seen::Module(b, i.module)); continue; }
            self.p.mods[i.module.i()].lost.push(i.local);
            let mut d = Diag::error("E0205", i.name.span, tr!("module `{path}` has no `{n}`", "模块 `{path}` 里没有 `{n}`"));
            if let Some(b) = i.from { if let Some(s) = similar(&n, self.p.mods[b.i()].scope.keys().copied()) { d = d.maybe(tr!("did you mean `{s}`?", "是不是想写 `{s}`？"), i.name.span, s.as_str()); } }
            self.p.err(d);
        }
    }

    fn new_fn(&mut self, decl: Rc<FnDecl>, module: ModId, container: Container, kind: FnKind) -> FnId {
        let id = FnId(self.p.fns.len() as u32);
        let kind = if decl.is_extern { FnKind::Extern } else if decl.has_attr("intrinsic") { FnKind::Intrinsic } else { kind };
        let track_caller = decl.has_attr("track_caller");
        let is_core = self.p.mods[module.i()].is_core;
        if is_core && container == Container::None { self.p.lang.fns.insert(decl.name.name.as_str(), id); }
        self.p.fns.push(FnDef { name: decl.name.name, module, decl, generics: vec![], parent_count: 0, container, self_ty: None, has_self: false, params: vec![], ret: Ty::unit(), origins: None, kind, track_caller });
        id
    }

    // ------------------------------------------------------------ 签名
    fn generic_defs(&mut self, m: ModId, base: &[GenericDef], g: &[GenericParam], self_ty: Option<Ty>) -> Vec<GenericDef> {
        let mut out = base.to_vec();
        for x in g {
            if out.iter().any(|o| o.name == x.name.name) {
                let n = x.name.name;
                self.p.err(Diag::error("E0202", x.name.span, tr!("generic parameter `{n}` is already defined", "泛型参数 `{n}` 已经定义过")));
            }
            out.push(GenericDef { name: x.name.name, span: x.name.span, bounds: vec![] });
        }
        for (i, x) in g.iter().enumerate() {
            let idx = base.len() + i;
            let me = Ty::new(TyKind::Param(idx as u32, x.name.name));
            for b in &x.bounds {
                if let Some(tr) = self.p.resolve_trait(&TyCx { module: m, generics: &out, self_ty }, b, me) { out[idx].bounds.push(tr); }
            }
        }
        out
    }
    fn signatures(&mut self) {
        // 1. ADT 泛型
        for i in 0..self.p.adts.len() {
            let m = self.p.adts[i].module;
            let g = match &self.adt_ast[i] { AdtAst::Struct(d) => d.generics.clone(), AdtAst::Enum(d) => d.generics.clone() };
            // 先放占位，保证互相引用时参数个数已知
            self.p.adts[i].generics = g.iter().map(|x| GenericDef { name: x.name.name, span: x.name.span, bounds: vec![] }).collect();
            let _ = m;
        }
        // 2. trait 头
        for i in 0..self.p.traits.len() {
            let d = self.trait_ast[i].clone();
            let mut g = vec![GenericDef { name: Sym::new("Self"), span: d.name.span, bounds: vec![] }];
            g.extend(d.generics.iter().map(|x| GenericDef { name: x.name.name, span: x.name.span, bounds: vec![] }));
            self.p.traits[i].generics = g;
        }
        for i in 0..self.p.traits.len() {
            let d = self.trait_ast[i].clone();
            let m = self.p.traits[i].module;
            let me = Ty::new(TyKind::Param(0, Sym::new("Self")));
            let g = self.p.traits[i].generics.clone();
            let cx = TyCx { module: m, generics: &g, self_ty: Some(me) };
            let defaults = d.defaults.iter().map(|t| t.as_ref().map(|t| self.p.resolve_ty(&cx, t))).collect();
            self.p.traits[i].defaults = defaults;
        }
        for i in 0..self.p.traits.len() {
            let d = self.trait_ast[i].clone();
            let m = self.p.traits[i].module;
            let me = Ty::new(TyKind::Param(0, Sym::new("Self")));
            let g = self.p.traits[i].generics.clone();
            let cx = TyCx { module: m, generics: &g, self_ty: Some(me) };
            self.p.traits[i].supers = d.supers.iter().filter_map(|t| self.p.resolve_trait(&cx, t, me)).collect();
            let args = (0..g.len()).map(|k| Ty::new(TyKind::Param(k as u32, g[k].name))).collect();
            self.p.traits[i].generics[0].bounds = vec![TraitRef { id: TraitId(i as u32), args }];
        }
        // 3. ADT 约束与字段
        for i in 0..self.p.adts.len() {
            let m = self.p.adts[i].module;
            let gp = match &self.adt_ast[i] { AdtAst::Struct(d) => d.generics.clone(), AdtAst::Enum(d) => d.generics.clone() };
            let g = self.generic_defs(m, &[], &gp, None);
            self.p.adts[i].generics = g;
        }
        for i in 0..self.p.adts.len() { self.adt_fields(AdtId(i as u32)); }
        self.find_views();
        for i in 0..self.p.adts.len() { self.adt_methods(AdtId(i as u32)); }
        // 4. trait 方法
        for i in 0..self.p.traits.len() {
            let d = self.trait_ast[i].clone();
            let id = TraitId(i as u32);
            let (m, g) = (self.p.traits[i].module, self.p.traits[i].generics.clone());
            let me = Ty::new(TyKind::Param(0, Sym::new("Self")));
            for md in &d.methods {
                let f = self.new_fn(md.clone(), m, Container::Trait(id), FnKind::Normal);
                self.fn_sig(f, &g, Some(me));
                self.p.traits[i].methods.push(f);
                self.p.trait_methods.entry(md.name.name).or_default().push((id, f));
            }
        }
        // 5. 普通函数、常量、测试、脚本
        for i in 0..self.p.fns.len() {
            if self.p.fns[i].container == Container::None && self.p.fns[i].kind != FnKind::Const && self.p.fns[i].kind != FnKind::Default { self.fn_sig(FnId(i as u32), &[], None); }
        }
        for i in 0..self.p.consts.len() {
            let ty = self.const_ty(ConstId(i as u32), 0);
            self.p.consts[i].ty = ty;
            let f = self.p.consts[i].func;
            self.p.fns[f.i()].ret = ty;
        }
        for mi in 0..self.p.mods.len() {
            let ast = self.p.mods[mi].ast.clone();
            for it in &ast.items { if let Item::Test(d, name) = it { let f = self.new_fn(d.clone(), ModId(mi as u32), Container::None, FnKind::Test); self.fn_sig(f, &[], None); self.p.fns[f.i()].ret = self.p.result(Ty::unit(), self.p.error_ty()); if self.root_mods.contains(&ModId(mi as u32)) { self.p.tests.push((f, name.clone())); } } }
        }
        // 6. impl
        let impls = std::mem::take(&mut self.impl_ast);
        for (m, d) in &impls { self.impl_header(*m, d); }
    }

    fn adt_fields(&mut self, id: AdtId) {
        let i = id.i();
        let (m, g) = (self.p.adts[i].module, self.p.adts[i].generics.clone());
        let me = Ty::adt(id, (0..g.len()).map(|k| Ty::new(TyKind::Param(k as u32, g[k].name))).collect());
        let variants: Vec<(Ident, Vec<FieldDecl>, Option<Rc<str>>)> = match &self.adt_ast[i] {
            AdtAst::Struct(d) => vec![(d.name, d.fields.clone(), None)],
            AdtAst::Enum(d) => d.variants.iter().map(|v| (v.name, v.fields.clone(), v.doc.clone())).collect(),
        };
        let mut vs: Vec<VariantDef> = vec![];
        for (name, fields, doc) in variants {
            if vs.iter().any(|v| v.name == name.name) { let n = name.name; self.p.err(Diag::error("E0202", name.span, tr!("variant `{n}` is defined twice", "变体 `{n}` 定义了两次"))); }
            let mut fs: Vec<FieldDef> = vec![];
            for f in &fields {
                if fs.iter().any(|x| x.name == f.name.name) { let n = f.name.name; self.p.err(Diag::error("E0202", f.name.span, tr!("field `{n}` is defined twice", "字段 `{n}` 定义了两次"))); }
                let ty = self.p.resolve_ty(&TyCx { module: m, generics: &g, self_ty: Some(me) }, &f.ty);
                let default = f.default.as_ref().map(|e| self.default_fn(m, e, ty, &g, Some(me), f.name));
                fs.push(FieldDef { name: f.name.name, span: f.name.span, ty, default, doc: f.doc.clone() });
            }
            vs.push(VariantDef { name: name.name, span: name.span, fields: fs, doc });
        }
        self.p.adts[i].variants = vs;
    }
    fn adt_methods(&mut self, id: AdtId) {
        let i = id.i();
        let (m, g) = (self.p.adts[i].module, self.p.adts[i].generics.clone());
        let me = Ty::adt(id, (0..g.len()).map(|k| Ty::new(TyKind::Param(k as u32, g[k].name))).collect());
        let methods = match &self.adt_ast[i] { AdtAst::Struct(d) => d.methods.clone(), AdtAst::Enum(d) => d.methods.clone() };
        for md in methods {
            let f = self.new_fn(md.clone(), m, Container::Adt(id), FnKind::Normal);
            self.fn_sig(f, &g, Some(me));
            if self.p.adts[i].methods.iter().any(|o| self.p.fns[o.i()].name == md.name.name) { let n = md.name.name; self.p.err(Diag::error("E0202", md.name.span, tr!("method `{n}` is defined twice", "方法 `{n}` 定义了两次"))); }
            self.p.adts[i].methods.push(f);
            self.p.inherent.entry((Head::Adt(id), md.name.name)).or_default().push(f);
        }
    }
    fn default_fn(&mut self, m: ModId, e: &Expr, ty: Ty, g: &[GenericDef], self_ty: Option<Ty>, name: Ident) -> FnId {
        let body = Block { span: e.span, stmts: vec![Stmt { span: e.span, kind: StmtKind::Expr(e.clone()) }] };
        let d = FnDecl { name: Ident { name: Sym::new(&format!("{}$default", name.name)), span: name.span }, span: e.span, generics: vec![], self_param: None, params: vec![], ret: None, body: Some(body), attrs: vec![], is_unsafe: false, is_extern: false, wheres: vec![], doc: None };
        let f = self.new_fn(Rc::new(d), m, Container::None, FnKind::Default);
        let fd = &mut self.p.fns[f.i()];
        fd.generics = g.to_vec();
        fd.parent_count = g.len();
        fd.self_ty = self_ty;
        fd.ret = ty;
        f
    }
    fn fn_sig(&mut self, f: FnId, parent: &[GenericDef], self_ty: Option<Ty>) {
        let d = self.p.fns[f.i()].decl.clone();
        let m = self.p.fns[f.i()].module;
        let mut g = self.generic_defs(m, parent, &d.generics, self_ty);
        for (t, bounds) in &d.wheres {
            let cx = TyCx { module: m, generics: &g, self_ty };
            let t = self.p.resolve_ty(&cx, t);
            let b: Vec<TraitRef> = bounds.iter().filter_map(|b| self.p.resolve_trait(&cx, b, t)).collect();
            match g.last_mut() { Some(l) => l.bounds.extend(b), None => self.p.err(Diag::error("E0240", d.name.span, tr!("`where` needs a generic parameter to constrain", "`where` 只能用在有泛型参数的地方"))) }
        }
        let mut params = vec![];
        if let Some((mode, span)) = d.self_param {
            match self_ty {
                Some(t) => params.push(ParamDef { mode, name: Sym::new("self"), span, ty: t, default: None, once: false }),
                None => self.p.err(Diag::error("E0206", span, tr!("`self` is only allowed in methods", "`self` 只能用在方法里"))),
            }
        }
        for q in &d.params {
            let cx = TyCx { module: m, generics: &g, self_ty };
            let ty = self.p.resolve_ty(&cx, &q.ty);
            if let TyKind::Ref(mt, inner) = ty.kind() {
                if !self.p.mods[m.i()].is_std {
                    let (n, it) = (q.name.name, self.p.show(*inner));
                    let better = if *mt { format!("mut {}: {}", n, it) } else { format!("{}: {}", n, it) };
                    self.p.err(Diag::error("E0207", q.ty.span, tr!("parameters are already borrowed; write `{better}`", "参数本来就是借用，写成 `{better}`")));
                }
            }
            if params.iter().any(|p: &ParamDef| p.name == q.name.name) { let n = q.name.name; self.p.err(Diag::error("E0202", q.name.span, tr!("parameter `{n}` is defined twice", "参数 `{n}` 定义了两次"))); }
            let default = q.default.as_ref().map(|e| self.default_fn(m, e, ty, &g, self_ty, q.name));
            let once = matches!(ty.kind(), TyKind::Fn(..)) && (d.has_attr("thread") || d.has_attr("once"));
            params.push(ParamDef { mode: q.mode, name: q.name.name, span: q.name.span, ty, default, once });
        }
        let cx = TyCx { module: m, generics: &g, self_ty };
        let ret = d.ret.as_ref().map_or(Ty::unit(), |t| self.p.resolve_ty(&cx, t));
        // ref(a, b) T 中的参数名
        fn find_origins(t: &TypeExpr) -> Option<&Vec<Ident>> {
            match &t.kind {
                TyKindX::Ref(_, Some(v), _) => Some(v),
                TyKindX::Ref(_, None, t) | TyKindX::Option(t) | TyKindX::Dyn(t) => find_origins(t),
                TyKindX::Result(a, b) => find_origins(a).or_else(|| b.as_ref().and_then(|b| find_origins(b))),
                TyKindX::Path(_, v) | TyKindX::Tuple(v) => v.iter().find_map(find_origins),
                _ => None,
            }
        }
        let mut origins = None;
        if let Some(names) = d.ret.as_ref().and_then(find_origins) {
            let mut v = vec![];
            for n in names {
                let mut path = n.name.as_str().split('.');
                let root = Sym::new(path.next().unwrap());
                match params.iter().position(|p| p.name == root) {
                    Some(i) => {
                        let (mut t, mut whole) = (params[i].ty, true);
                        for x in path {
                            whole = false;
                            let fs = if let TyKind::Adt(a, args) = t.kind() { self.p.adt(*a).variants.first().and_then(|v| v.fields.iter().find(|f| f.name.as_str() == x)).map(|f| f.ty.subst(args)) } else { None };
                            match fs { Some(f) => t = f, None => { let ts = self.p.show(t); self.p.err(Diag::error("E0208", n.span, tr!("`{ts}` has no field `{x}`", "`{ts}` 没有字段 `{x}`"))); t = Ty::error(); break; } }
                        }
                        self.origin_paths.push((n.span, t, whole));
                        v.push((i, whole));
                    }
                    None => { let x = n.name; self.p.err(Diag::error("E0208", n.span, tr!("`{x}` is not a parameter of this function", "`{x}` 不是这个函数的参数")).note(tr!("`ref(a) T` means the result borrows from parameter `a`", "`ref(a) T` 的意思是返回值借自参数 `a`"))); }
                }
            }
            origins = Some(v);
        }
        let fd = &mut self.p.fns[f.i()];
        fd.parent_count = parent.len();
        fd.generics = g;
        fd.self_ty = self_ty;
        fd.has_self = d.self_param.is_some() && self_ty.is_some();
        fd.params = params;
        fd.ret = ret;
        fd.origins = origins;
        if d.body.is_none() && fd.kind == FnKind::Normal && !matches!(fd.container, Container::Trait(_)) {
            let n = d.name.name;
            self.p.err(Diag::error("E0210", d.name.span, tr!("function `{n}` has no body", "函数 `{n}` 没有函数体")));
        }
    }
    /// 与 C 交换的内容只能是两边都认识的：数字、bool、char、裸指针；`@c_layout` 结构体传地址
    fn check_c_types(&mut self) {
        let scalar = |t: Ty| matches!(t.kind(), TyKind::Int(_) | TyKind::Float(_) | TyKind::Bool | TyKind::Char | TyKind::Ptr(_)) || t.is_error();
        let mut bad = vec![];
        let p = &self.p;
        let is_c = |t: Ty| scalar(t) || matches!(t.kind(), TyKind::Adt(a, _) if p.adt(*a).c_layout);
        let user = |m: ModId| !p.mods[m.i()].is_std;
        for f in p.fns.iter().filter(|f| f.kind == FnKind::Extern && user(f.module)) {
            for (q, d) in f.params.iter().zip(&f.decl.params) {
                if if q.mode == Mode::Own { scalar(q.ty) } else { is_c(q.ty) } { continue; }
                let ts = p.show(q.ty);
                let e = Diag::error("E0245", d.ty.span, tr!("`{ts}` cannot be passed to C", "`{ts}` 不能传给 C 函数"));
                bad.push(match q.ty.kind() {
                    TyKind::Adt(a, v) if p.lang.adts.get("List") == Some(a) => { let t = p.show(v[0]); e.help(tr!("declare it as `ptr[{t}]` and pass `xs.ptr()` or `xs.ptr_mut()`; the length needs its own parameter", "声明成 `ptr[{t}]`，调用时传 `xs.ptr()` 或 `xs.ptr_mut()`；长度要另外传")) }
                    TyKind::Adt(a, _) if p.lang.adts.get("str") == Some(a) => e.help(tr!("declare it as `ptr[u8]` and pass `s.c_str()?.ptr()`, which ends with a zero byte", "声明成 `ptr[u8]`，调用时传 `s.c_str()?.ptr()`，它以 0 结尾")),
                    TyKind::Adt(a, _) if p.adt(*a).c_layout => e.help(tr!("structs are passed by address: remove `own`", "结构体只能传地址：去掉 `own`")),
                    TyKind::Adt(a, _) if !p.adt(*a).is_enum && user(p.adt(*a).module) => e.help(tr!("mark the struct with `@c_layout` so that its fields are laid out as in C; it is then passed by address", "给这个结构体标上 `@c_layout`，字段才会像 C 那样排列；调用时传的是它的地址")),
                    _ => e.help(tr!("only numbers, `bool`, `char`, raw pointers and `@c_layout` structs have the same meaning on both sides", "两边含义相同的只有数字、`bool`、`char`、裸指针和 `@c_layout` 结构体")),
                });
            }
            if scalar(f.ret) || f.ret.is_unit() || f.ret.is_never() { continue; }
            let (ts, sp) = (p.show(f.ret), f.decl.ret.as_ref().map_or(f.decl.name.span, |t| t.span));
            let e = Diag::error("E0245", sp, tr!("a C function cannot return `{ts}`", "C 函数不能返回 `{ts}`"));
            bad.push(if p.lang.adts.get("str").map_or(false, |a| matches!(f.ret.kind(), TyKind::Adt(b, _) if a == b)) { e.help(tr!("return `ptr[u8]` and copy it with `str.from_c(p)`", "声明成返回 `ptr[u8]`，再用 `str.from_c(p)` 复制出来")) }
                else if matches!(f.ret.kind(), TyKind::Adt(a, _) if p.adt(*a).c_layout) { e.help(tr!("returning a struct by value is not supported; let C fill in a `mut` parameter", "不支持直接返回结构体；请让 C 函数填写一个 `mut` 参数")) }
                else { e.help(tr!("only numbers, `bool`, `char` and raw pointers can be returned", "只能返回数字、`bool`、`char` 和裸指针")) });
        }
        for a in p.adts.iter().filter(|a| a.c_layout) {
            if a.is_enum { bad.push(Diag::error("E0242", a.span, tr!("`@c_layout` only applies to structs", "`@c_layout` 只能用在结构体上"))); continue; }
            for f in a.variants.iter().flat_map(|v| &v.fields) {
                if is_c(f.ty) { continue; }
                let (n, ts) = (f.name, p.show(f.ty));
                bad.push(Diag::error("E0245", f.span, tr!("field `{n}` has type `{ts}`, which C does not know", "字段 `{n}` 的类型 `{ts}` 在 C 里没有对应")).help(tr!("a `@c_layout` struct can only contain numbers, `bool`, `char`, raw pointers and other `@c_layout` structs", "`@c_layout` 结构体里只能有数字、`bool`、`char`、裸指针和其他 `@c_layout` 结构体")));
            }
        }
        for d in bad { self.p.err(d); }
    }
    fn const_ty(&mut self, c: ConstId, depth: usize) -> Ty {
        let d = self.p.consts[c.i()].decl.clone();
        let m = self.p.consts[c.i()].module;
        if let Some(t) = &d.ty { return self.p.resolve_ty(&TyCx { module: m, generics: &[], self_ty: None }, t); }
        fn go(c: &mut Collector, m: ModId, e: &Expr, depth: usize) -> Option<Ty> {
            if depth > 20 { return None; }
            Some(match &e.kind {
                ExprKind::Int(..) => Ty::int(), ExprKind::Float(..) => Ty::float(), ExprKind::Bool(_) => Ty::bool(), ExprKind::Char(_) => Ty::char(), ExprKind::Str(_) => c.p.str_ty(),
                ExprKind::Unary(_, x) => go(c, m, x, depth)?,
                ExprKind::Binary(BinOp::Div, a, _) => { let _ = go(c, m, a, depth)?; Ty::float() }
                ExprKind::Binary(_, a, b) => { let (x, y) = (go(c, m, a, depth)?, go(c, m, b, depth)?); if y.is_float() { y } else { x } }
                ExprKind::Cast(_, t) => c.p.resolve_ty(&TyCx { module: m, generics: &[], self_ty: None }, t),
                ExprKind::Name(n) => match c.p.lookup(m, *n)? { Def::Const(k) => c.const_ty(k, depth + 1), _ => return None },
                ExprKind::Tuple(v) => { let mut o = vec![]; for x in v { o.push(go(c, m, x, depth)?); } Ty::tuple(o) }
                _ => return None,
            })
        }
        match go(self, m, &d.value, depth) {
            Some(t) => t,
            None => {
                let n = d.name.name;
                self.p.err(Diag::error("E0211", d.name.span, tr!("constant `{n}` needs a type annotation", "常量 `{n}` 需要标注类型")).help(tr!("write `const {n}: Type = …`", "写成 `const {n}: 类型 = …`")));
                Ty::error()
            }
        }
    }

    fn impl_header(&mut self, m: ModId, d: &Rc<ImplDecl>) {
        let g = self.generic_defs(m, &[], &d.generics, None);
        let cx = TyCx { module: m, generics: &g, self_ty: None };
        let self_ty = self.p.resolve_ty(&cx, &d.target);
        let id = ImplId(self.p.impls.len() as u32);
        let mut trait_ref = None;
        if let Some(t) = &d.trait_ {
            match self.p.resolve_trait(&TyCx { module: m, generics: &g, self_ty: Some(self_ty) }, t, self_ty) { Some(t) => trait_ref = Some(t), None => return }
        }
        if self_ty.is_error() { return; }
        let head = Head::of(self_ty);
        let pkg = self.p.mods[m.i()].pkg;
        let owns_ty = match self_ty.kind() { TyKind::Adt(a, _) => self.p.mods[self.p.adt(*a).module.i()].pkg == pkg, _ => pkg == 0 };
        if let Some(t) = &trait_ref {
            let owns_trait = self.p.mods[self.p.tr(t.id).module.i()].pkg == pkg;
            if !owns_ty && !owns_trait {
                let (a, b) = (self.p.tr(t.id).name, self.p.show(self_ty));
                self.p.err(Diag::error("E0212", d.span.start().to(d.target.span), tr!("cannot implement `{a}` for `{b}`: neither is defined in this package", "不能为 `{b}` 实现 `{a}`：两者都不是本包定义的"))
                    .help(tr!("wrap the type in your own struct", "可以用自己的结构体把它包一层")));
                return;
            }
        } else if !owns_ty {
            let b = self.p.show(self_ty);
            self.p.err(Diag::error("E0213", d.target.span, tr!("cannot add methods to `{b}`, which is defined in another package", "不能给别的包定义的 `{b}` 添加方法"))
                .help(tr!("write a free function, or define a trait and implement it", "可以写普通函数，或者定义自己的 trait 再实现它")));
        }
        let mut methods = Map::default();
        self.p.impls.push(ImplDef { generics: g.clone(), trait_ref: trait_ref.clone(), self_ty, methods: Map::default(), span: d.span, derived: false, dead: false });
        for md in &d.methods {
            let f = self.new_fn(md.clone(), m, Container::Impl(id), FnKind::Normal);
            self.fn_sig(f, &g, Some(self_ty));
            if methods.insert(md.name.name, f).is_some() { let n = md.name.name; self.p.err(Diag::error("E0202", md.name.span, tr!("method `{n}` is defined twice", "方法 `{n}` 定义了两次"))); }
            if trait_ref.is_none() {
                if let Some(h) = head {
                    let e = self.p.inherent.entry((h, md.name.name)).or_default();
                    e.push(f);
                }
            }
        }
        self.p.impls[id.i()].methods = methods;
        if let Some(t) = trait_ref {
            // Drop 只标记类型
            if self.p.lang.traits.get("Drop") == Some(&t.id) { if let TyKind::Adt(a, _) = self_ty.kind() { self.p.adts[a.i()].has_drop = true; } }
            self.p.trait_impls.entry(t.id).or_default().push(id);
        }
    }

    // ------------------------------------------------------------ 视图、大小、派生
    fn find_views(&mut self) {
        loop {
            let mut changed = false;
            for i in 0..self.p.adts.len() {
                let s = self.p.adt_shape(AdtId(i as u32));
                let d = &mut self.p.adts[i];
                changed |= s != d.shape;
                d.shape = s;
            }
            if !changed { break; }
        }
        for d in &mut self.p.adts { let h = d.shape.all(); d.is_view |= h.refs || h.fns; }
    }
    fn check_sizes(&mut self) {
        fn visit(p: &Program, t: Ty, stack: &mut Vec<Ty>) -> bool {
            match t.kind() {
                TyKind::Adt(a, args) => {
                    if stack.contains(&t) || stack.len() > 48 { return true; }
                    stack.push(t);
                    let r = p.adt(*a).variants.iter().any(|v| v.fields.iter().any(|f| visit(p, f.ty.subst(args), stack)));
                    stack.pop();
                    r
                }
                TyKind::Tuple(v) => v.iter().any(|t| visit(p, *t, stack)),
                _ => false,
            }
        }
        let (mut bad, mut caged) = (vec![], vec![]);
        for i in 0..self.p.adts.len() {
            let d = &self.p.adts[i];
            let me = Ty::adt(AdtId(i as u32), (0..d.generics.len()).map(|k| Ty::new(TyKind::Param(k as u32, d.generics[k].name))).collect());
            for (vi, v) in d.variants.iter().enumerate() { for (fi, f) in v.fields.iter().enumerate() {
                if visit(&self.p, f.ty, &mut vec![me]) {
                    let (n, ft) = (d.name, self.p.show(f.ty));
                    self.p.err(Diag::error("E0214", f.span, tr!("type `{n}` contains itself, so it would have infinite size", "类型 `{n}` 直接包含自己，大小会变成无穷大"))
                        .help(tr!("put the recursive part on the heap: `Box[{ft}]`", "把递归的部分放到堆上：`Box[{ft}]`"))
                        .note(tr!("heap allocation is a cost, so Heng asks you to write it", "堆分配是有代价的，所以衡要求你把它写出来")));
                    bad.push((i, vi, fi));
                } else if let Some(t) = self.p.caged(f.ty) {
                    self.p.err(crate::mir::borrowck::caged_err(&self.p, t, f.span));
                    caged.push(t);
                }
            } }
        }
        self.p.caged_fields = caged;
        // 后面的检查可以放心地逐层展开类型
        for (i, v, f) in bad { self.p.adts[i].variants[v].fields[f].ty = Ty::error(); }
    }

    fn derive(&mut self) {
        let traits: Vec<&'static str> = vec!["Show", "Eq", "Ord", "Hash", "Copy"];
        let mut made: Vec<(ImplId, AdtId, &'static str)> = vec![];
        for tn in traits {
            let Some(&tid) = self.p.lang.traits.get(tn) else { continue };
            let have: Set<AdtId> = self.p.trait_impls.get(&tid).into_iter().flatten().filter_map(|i| if let TyKind::Adt(a, _) = self.p.imp(*i).self_ty.kind() { Some(*a) } else { None }).collect();
            for i in 0..self.p.adts.len() {
                let a = AdtId(i as u32);
                if have.contains(&a) || (tn == "Copy" && self.p.adts[i].has_drop) { continue; }
                let mut g = self.p.adts[i].generics.clone();
                let args: Vec<Ty> = (0..g.len()).map(|k| Ty::new(TyKind::Param(k as u32, g[k].name))).collect();
                for k in 0..g.len() { let b = TraitRef { id: tid, args: vec![args[k]] }; if !g[k].bounds.contains(&b) { g[k].bounds.push(b); } }
                let me = Ty::adt(a, args);
                let id = ImplId(self.p.impls.len() as u32);
                let span = self.p.adts[i].span;
                self.p.impls.push(ImplDef { generics: g, trait_ref: Some(TraitRef { id: tid, args: vec![me] }), self_ty: me, methods: Map::default(), span, derived: true, dead: false });
                self.p.trait_impls.entry(tid).or_default().push(id);
                made.push((id, a, tn));
            }
        }
        // 最大不动点：先假设都能派生，再反复剔除字段不满足的
        loop {
            let mut dead = vec![];
            for &(id, a, _) in &made {
                let im = self.p.imp(id);
                if im.dead { continue; }
                let tid = im.trait_ref.as_ref().unwrap().id;
                let mut inf = Infer::new(&self.p, im.generics.clone());
                let ok = self.p.adt(a).variants.iter().all(|v| v.fields.iter().all(|f| matches!(inf.solve(&TraitRef { id: tid, args: vec![f.ty] }), Solved::Yes(_))));
                if !ok { dead.push(id); }
            }
            if dead.is_empty() { break; }
            for d in dead { self.p.impls[d.i()].dead = true; }
        }
        let pre = self.p.prelude.unwrap();
        for (id, a, tn) in made {
            if self.p.imp(id).dead { continue; }
            let text = self.derive_text(a, tn);
            let file = self.p.sm.files.len() as u32;
            let mut dg = Diags::default();
            let body = parse_block_text(file, &text, &mut dg);
            // 类型本身写错了（例如用关键字当名字）：前面已经报告过
            if dg.has_errors() && self.p.diags.borrow().has_errors() { self.p.impls[id.i()].dead = true; continue; }
            if dg.has_errors() { panic!("派生代码语法错误：{}\n{:?}", text, dg.list); }
            let tid = self.p.imp(id).trait_ref.as_ref().unwrap().id;
            let tf = self.p.tr(tid).methods[0];
            let span = self.p.adt(a).span;
            let td = self.p.func(tf).decl.clone();
            let decl = FnDecl { name: Ident { name: td.name.name, span }, span, generics: vec![], self_param: td.self_param, params: td.params.clone(), ret: td.ret.clone(), body: Some(body), attrs: vec![], is_unsafe: false, is_extern: false, wheres: vec![], doc: None };
            let f = self.new_fn(Rc::new(decl), pre, Container::Impl(id), FnKind::Derived);
            let (g, me) = (self.p.imp(id).generics.clone(), self.p.imp(id).self_ty);
            self.fn_sig(f, &g, Some(me));
            self.p.impls[id.i()].methods.insert(td.name.name, f);
        }
    }
    fn derive_text(&self, a: AdtId, tn: &str) -> String {
        use std::fmt::Write;
        let d = self.p.adt(a);
        let mut s = String::new();
        let named = |n: Sym| !n.chars().next().unwrap().is_ascii_digit();
        // 借用字段复制的是借用本身，不是它指向的内容
        let copy = |t: Ty, e: String| if let TyKind::Ref(false, _) = t.kind() { format!("ref {e}") } else { format!("{e}.copy()") };
        let show = |s: &mut String, ind: &str, name: Sym, fields: &[(Sym, String)]| {
            if fields.is_empty() && d.is_enum { let _ = writeln!(s, "{ind}f.write(\"{name}\")"); return; }
            let _ = writeln!(s, "{ind}f.write(\"{name}(\")");
            for (i, (n, e)) in fields.iter().enumerate() {
                let sep = if i > 0 { ", " } else { "" };
                if named(*n) { let _ = writeln!(s, "{ind}f.write(\"{sep}{n}=\")"); } else if i > 0 { let _ = writeln!(s, "{ind}f.write(\", \")"); }
                let _ = writeln!(s, "{ind}f.nested({e})");
            }
            let _ = writeln!(s, "{ind}f.write(\")\")");
        };
        if !d.is_enum {
            let f = &d.variants[0].fields;
            let fe: Vec<(Sym, String)> = f.iter().map(|f| (f.name, format!("self.{}", f.name))).collect();
            match tn {
                "Show" => show(&mut s, "", d.name, &fe),
                "Eq" => { let v: Vec<_> = f.iter().map(|f| format!("self.{0} == other.{0}", f.name)).collect(); s = if v.is_empty() { "true".into() } else { v.join(" and ") }; }
                "Ord" => { for (i, f) in f.iter().enumerate() { let _ = write!(s, "let c{i} = self.{0}.cmp(other.{0})\nif c{i} != 0: return c{i}\n", f.name); } s.push_str("0"); }
                "Hash" => { for f in f { let _ = writeln!(s, "self.{}.hash(mut h)", f.name); } s.push_str("pass"); }
                _ => { let v: Vec<_> = f.iter().map(|f| format!("{}={}", f.name, copy(f.ty, format!("self.{}", f.name)))).collect(); s = format!("Self({})", v.join(", ")); }
            }
            return s;
        }
        let pat = |v: &VariantDef, p: &str| if v.fields.is_empty() { v.name.to_string() } else { format!("{}({})", v.name, (0..v.fields.len()).map(|i| format!("{p}{i}")).collect::<Vec<_>>().join(", ")) };
        if d.variants.is_empty() { return "unreachable()".into(); }
        let multi = d.variants.len() > 1;
        match tn {
            "Show" => { s.push_str("match self:\n"); for v in &d.variants { let _ = writeln!(s, "    case {}:", pat(v, "a")); let fe: Vec<_> = v.fields.iter().enumerate().map(|(i, f)| (f.name, format!("a{i}"))).collect(); show(&mut s, "        ", v.name, &fe); } }
            "Eq" => {
                if d.variants.iter().all(|v| v.fields.is_empty()) { return "discriminant(self) == discriminant(other)".into(); }
                s.push_str("match self:\n");
                for v in &d.variants {
                    let c: Vec<_> = (0..v.fields.len()).map(|i| format!("a{i} == b{i}")).collect();
                    let _ = write!(s, "    case {}:\n        match other:\n            case {}: {}\n", pat(v, "a"), pat(v, "b"), if c.is_empty() { "true".into() } else { c.join(" and ") });
                    if multi { s.push_str("            case _: false\n"); }
                }
            }
            "Ord" => {
                if d.variants.iter().any(|v| !v.fields.is_empty()) {
                    s.push_str("match self:\n");
                    for v in &d.variants {
                        let _ = write!(s, "    case {}:\n        match other:\n            case {}:\n", pat(v, "a"), pat(v, "b"));
                        for i in 0..v.fields.len() { let _ = write!(s, "                let c{i} = a{i}.cmp(b{i})\n                if c{i} != 0: return c{i}\n"); }
                        s.push_str("                return 0\n");
                        if multi { s.push_str("            case _: pass\n"); }
                    }
                }
                s.push_str("discriminant(self).cmp(discriminant(other))");
            }
            "Hash" => {
                s.push_str("discriminant(self).hash(mut h)\nmatch self:\n");
                for v in &d.variants { let _ = writeln!(s, "    case {}:", pat(v, "a")); for i in 0..v.fields.len() { let _ = writeln!(s, "        a{i}.hash(mut h)"); } s.push_str("        pass\n"); }
            }
            _ => {
                s.push_str("match self:\n");
                for v in &d.variants {
                    let c: Vec<_> = v.fields.iter().enumerate().map(|(i, f)| copy(f.ty, format!("a{i}"))).collect();
                    let _ = writeln!(s, "    case {}: Self.{}{}", pat(v, "a"), v.name, if c.is_empty() { String::new() } else { format!("({})", c.join(", ")) });
                }
            }
        }
        s
    }

    /// `impl ToJson for 类型` / `impl FromJson for 类型` 没有方法体时，按字段生成
    fn impl_by_fields(&mut self) {
        for ii in 0..self.p.impls.len() {
            let im = &self.p.impls[ii];
            let Some(tr) = im.trait_ref.clone() else { continue };
            let td = self.p.tr(tr.id);
            let (tn, jm) = (td.name, td.module);
            if im.derived || !im.methods.is_empty() || self.p.module(jm).name != "std.json" || !matches!(tn.as_str(), "ToJson" | "FromJson") { continue; }
            let TyKind::Adt(a, args) = im.self_ty.kind() else { continue };
            let (g, me, span) = (im.generics.clone(), im.self_ty, im.span);
            // 每个字段的类型也要支持
            let mut inf = Infer::new(&self.p, g.clone());
            let mut bad = vec![];
            for v in &self.p.adt(*a).variants {
                for f in &v.fields {
                    if f.name.starts_with('_') && (tn.as_str() == "ToJson" || f.default.is_some()) { continue; }
                    if f.ty.is_error() || matches!(inf.solve(&TraitRef { id: tr.id, args: vec![f.ty.subst(args)] }), Solved::Yes(_)) { continue; }
                    let (n, t) = (f.name, self.p.show(f.ty));
                    bad.push(Diag::error("E0243", f.span, tr!("field `{n}` has type `{t}`, which does not implement `{tn}`", "字段 `{n}` 的类型 `{t}` 没有实现 `{tn}`")).label(span.start(), tr!("needed by this impl", "这个实现需要它")).help(tr!("add `impl {tn} for {t}`", "补上 `impl {tn} for {t}`")));
                }
            }
            if !bad.is_empty() { for d in bad { self.p.err(d); } self.p.impls[ii].derived = true; continue; }
            let text = self.json_text(*a, tn.as_str() == "ToJson", jm);
            let file = self.p.sm.files.len() as u32;
            let mut dg = Diags::default();
            let body = parse_block_text(file, &text, &mut dg);
            if dg.has_errors() && self.p.diags.borrow().has_errors() { self.p.impls[ii].derived = true; continue; }
            if dg.has_errors() { panic!("派生代码语法错误：{}\n{:?}", text, dg.list); }
            let tf = self.p.tr(tr.id).methods[0];
            let td = self.p.func(tf).decl.clone();
            let span = self.p.adt(*a).span;
            let decl = FnDecl { name: Ident { name: td.name.name, span }, span, generics: vec![], self_param: td.self_param, params: td.params.clone(), ret: td.ret.clone(), body: Some(body), attrs: vec![], is_unsafe: false, is_extern: false, wheres: vec![], doc: None };
            let f = self.new_fn(Rc::new(decl), jm, Container::Impl(ImplId(ii as u32)), FnKind::Derived);
            self.fn_sig(f, &g, Some(me));
            self.p.impls[ii].methods.insert(td.name.name, f);
        }
    }
    fn json_text(&mut self, a: AdtId, to: bool, jm: ModId) -> String {
        use std::fmt::Write;
        let key = |n: Sym| n.trim_end_matches('_').to_string();
        let mut s = String::new();
        let mut dflt = |n: String, f: FnId| { let id = Sym::new(&n); self.p.mods[jm.i()].scope.insert(id, Def::Fn(f)); n };
        let vs = self.p.adts[a.i()].variants.clone();
        if !self.p.adts[a.i()].is_enum {
            let fs = &vs[0].fields;
            if to {
                s.push_str("w.begin_object()\n");
                for f in fs.iter().filter(|f| !f.name.starts_with('_')) { let _ = writeln!(s, "w.field(\"{}\", self.{})", key(f.name), f.name); }
                s.push_str("w.end_object()");
                return s;
            }
            let v: Vec<String> = fs.iter().enumerate().map(|(i, f)| match f.default {
                Some(d) => { let d = dflt(format!("_default_{}_{}", a.0, i), d); if f.name.starts_with('_') { format!("{}={}()", f.name, d) } else { format!("{}=_object_field_or(j, \"{}\", () => {}())?", f.name, key(f.name), d) } }
                None => format!("{}=_object_field(j, \"{}\")?", f.name, key(f.name)),
            }).collect();
            return format!("_need_object(j)?\nOk(Self({}))", v.join(", "));
        }
        let named = |v: &VariantDef| v.fields.iter().all(|f| !f.name.starts_with(|c: char| c.is_ascii_digit()));
        if to {
            s.push_str("match self:\n");
            for v in &vs {
                let (n, k) = (v.name, v.fields.len());
                if k == 0 { let _ = writeln!(s, "    case {n}: w.text(\"{n}\")"); continue; }
                let _ = writeln!(s, "    case {n}({}):\n        w.begin_object()", (0..k).map(|i| format!("a{i}")).collect::<Vec<_>>().join(", "));
                if k == 1 { let _ = writeln!(s, "        w.field(\"{n}\", a0)"); }
                else if named(v) {
                    let _ = writeln!(s, "        w.key(\"{n}\")\n        w.begin_object()");
                    for (i, f) in v.fields.iter().enumerate() { let _ = writeln!(s, "        w.field(\"{}\", a{i})", key(f.name)); }
                    s.push_str("        w.end_object()\n");
                } else {
                    let _ = writeln!(s, "        w.key(\"{n}\")\n        w.begin_list()");
                    for i in 0..k { let _ = writeln!(s, "        w.item()\n        a{i}.write_json(mut w)"); }
                    s.push_str("        w.end_list()\n");
                }
                s.push_str("        w.end_object()\n");
            }
            return s;
        }
        s.push_str("let (name, v) = _enum_parts(j)?\n");
        for v in &vs {
            let (n, k) = (v.name, v.fields.len());
            let _ = match k {
                0 => writeln!(s, "if name == \"{n}\": return Ok(Self.{n})"),
                1 => writeln!(s, "if name == \"{n}\": return Ok(Self.{n}(_value_of(v).context(name)?))"),
                _ if named(v) => writeln!(s, "if name == \"{n}\": return Ok(Self.{n}({}))", v.fields.iter().map(|f| format!("_object_field(v, \"{}\")?", key(f.name))).collect::<Vec<_>>().join(", ")),
                _ => writeln!(s, "if name == \"{n}\": return Ok(Self.{n}({}))", (0..k).map(|i| format!("_list_item(v, {i})?")).collect::<Vec<_>>().join(", ")),
            };
        }
        s.push_str("_unknown_variant(name)");
        s
    }

    // ------------------------------------------------------------ impl 校验
    fn check_impls(&mut self) {
        let p = &self.p;
        for (ii, im) in p.impls.iter().enumerate() {
            let Some(tr) = &im.trait_ref else { continue };
            if im.derived || im.self_ty.is_error() { continue; }
            let td = p.tr(tr.id);
            let tname = td.name;
            for &tm in &td.methods {
                let t = p.func(tm);
                let name = t.name;
                let Some(&f) = im.methods.get(&name) else {
                    if t.decl.body.is_none() {
                        let sig = p.show_sig(tm);
                        p.err(Diag::error("E0215", im.span.start().to(im.span.start()), tr!("this impl of `{tname}` is missing method `{name}`", "这个 `{tname}` 的实现缺少方法 `{name}`")).help(tr!("add `{sig}`", "请补上 `{sig}`")));
                    }
                    continue;
                };
                let fd = p.func(f);
                // 把 trait 签名换成 impl 的视角
                let mut s = tr.args.clone();
                let own = t.generics.len() - t.parent_count;
                for k in 0..own { let g = fd.generics.get(fd.parent_count + k); s.push(g.map_or(Ty::error(), |g| Ty::new(TyKind::Param((fd.parent_count + k) as u32, g.name)))); }
                let want: Vec<_> = t.params.iter().map(|q| (q.mode, q.ty.subst(&s))).collect();
                let got: Vec<_> = fd.params.iter().map(|q| (q.mode, q.ty)).collect();
                let wret = t.ret.subst(&s);
                let bad = own != fd.generics.len() - fd.parent_count || want.len() != got.len() || want.iter().zip(&got).any(|(a, b)| a.0 != b.0 || (a.1 != b.1 && !a.1.has_error() && !b.1.has_error())) || (wret != fd.ret && !wret.has_error() && !fd.ret.has_error());
                if bad {
                    let w = p.show(Ty::func(want, wret));
                    let g = p.show(fd.fn_ty());
                    p.err(Diag::error("E0216", fd.decl.name.span, tr!("method `{name}` does not match the signature required by trait `{tname}`", "方法 `{name}` 的签名与 trait `{tname}` 的要求不一致"))
                        .label(t.decl.name.span, tr!("declared here", "trait 中的声明"))
                        .note(tr!("expected {w}", "要求 {w}")).note(tr!("   found {g}", "实际 {g}")));
                }
            }
            for (n, f) in &im.methods {
                if !td.methods.iter().any(|m| p.func(*m).name == *n) {
                    p.err(Diag::error("E0217", p.func(*f).decl.name.span, tr!("`{n}` is not a method of trait `{tname}`", "`{n}` 不是 trait `{tname}` 的方法"))
                        .help(tr!("put it in the type itself or in a separate `impl Type:` block", "请放到类型定义里，或单独的 `impl 类型:` 块中")));
                }
            }
            // 父 trait 必须也实现
            let mut inf = Infer::new(p, im.generics.clone());
            for sup in &td.supers {
                let s = sup.subst(&tr.args);
                if let Solved::No = inf.solve(&s) {
                    let (a, b, c) = (tname, p.show_trait(&s), p.show(im.self_ty));
                    let e = Diag::error("E0218", im.span.start(), tr!("`{a}` requires `{b}`, which `{c}` does not implement", "`{a}` 要求先实现 `{b}`，而 `{c}` 没有实现"));
                    p.err(match inf.explain(&s) { Some(x) => e.note(x), None => e });
                }
            }
            // 重叠
            for &oj in &p.trait_impls[&tr.id] {
                if oj.i() >= ii { continue; }
                let o = p.imp(oj);
                if o.dead || o.derived || Head::of(o.self_ty) != Head::of(im.self_ty) { continue; }
                let mut inf = Infer::new(p, vec![]);
                let (s1, s2) = (inf.instantiate(im.generics.len()), inf.instantiate(o.generics.len()));
                let a1: Vec<Ty> = tr.args.iter().map(|t| t.subst(&s1)).collect();
                let a2: Vec<Ty> = o.trait_ref.as_ref().unwrap().args.iter().map(|t| t.subst(&s2)).collect();
                if inf.unify_all(&a1, &a2) {
                    let (a, c) = (tname, p.show(im.self_ty));
                    p.err(Diag::error("E0219", im.span.start(), tr!("conflicting implementations of `{a}` for `{c}`", "`{c}` 的 `{a}` 实现有冲突")).label(o.span.start(), tr!("other implementation here", "另一个实现在这里")));
                }
            }
        }
        // 固有方法重名
        for ((_, n), v) in &p.inherent {
            for i in 0..v.len() { for j in 0..i {
                let (a, b) = (p.func(v[i]), p.func(v[j]));
                let mut inf = Infer::new(p, vec![]);
                let (s1, s2) = (inf.instantiate(a.generics.len()), inf.instantiate(b.generics.len()));
                if inf.unify(a.self_ty.unwrap().subst(&s1), b.self_ty.unwrap().subst(&s2)) {
                    p.err(Diag::error("E0202", a.decl.name.span, tr!("method `{n}` is defined twice", "方法 `{n}` 定义了两次")).label(b.decl.name.span, tr!("first defined here", "第一次定义在这里")));
                }
            } }
        }
    }

    fn find_main(&mut self, m: Option<ModId>) {
        let Some(m) = m else { return };
        let ast = self.p.mods[m.i()].ast.clone();
        let main = self.p.mods[m.i()].scope.get(&Sym::new("main")).copied();
        if !ast.script.stmts.is_empty() {
            if let Some(Def::Fn(f)) = main {
                self.p.err(Diag::error("E0220", ast.script.stmts[0].span, tr!("a file with `fn main` cannot also have top-level statements", "有 `fn main` 的文件不能再有顶层语句")).label(self.p.func(f).decl.name.span, tr!("`main` is here", "`main` 在这里")));
                self.p.main = Some(f);
                return;
            }
            let sp = ast.script.span;
            let d = FnDecl { name: Ident { name: Sym::new("main"), span: sp.start() }, span: sp, generics: vec![], self_param: None, params: vec![], ret: None, body: Some(ast.script.clone()), attrs: vec![], is_unsafe: false, is_extern: false, wheres: vec![], doc: None };
            let f = self.new_fn(Rc::new(d), m, Container::None, FnKind::Script);
            self.p.fns[f.i()].ret = self.p.result(Ty::unit(), self.p.error_ty());
            self.p.main = Some(f);
        } else if let Some(Def::Fn(f)) = main {
            let d = self.p.func(f);
            let ok_ret = d.ret.is_unit() || d.ret.is_never() || self.p.as_result(d.ret).map_or(false, |(t, _)| t.is_unit());
            if !d.params.is_empty() || !d.generics.is_empty() || !ok_ret {
                self.p.err(Diag::error("E0221", d.decl.name.span, tr!("`main` must be `fn main()` or `fn main() -> ()!`", "`main` 必须写成 `fn main()` 或 `fn main() -> ()!`"))
                    .help(tr!("command-line arguments come from `std.os.args()`", "命令行参数用 `std.os.args()` 获取")));
            }
            self.p.main = Some(f);
        }
    }
}

// ---------------------------------------------------------------- 名字与类型解析（函数体内也会用到）

impl Program {
    pub fn lookup(&self, m: ModId, name: Sym) -> Option<Def> {
        let mi = self.module(m);
        if let Some(d) = mi.scope.get(&name) {
            if mi.imported.contains_key(&name) { self.used_imports.borrow_mut().insert((m, name)); }
            return Some(*d);
        }
        if mi.is_core { if let Some(d) = self.core_scope.get(&name) { return Some(*d); } }
        self.prelude.filter(|_| !name.starts_with('_')).and_then(|p| self.module(p).scope.get(&name).copied())
    }
    pub fn record(&self, span: Span, target: Target) {
        if self.index_std || self.sm.files.get(span.file as usize).map_or(false, |f| !f.is_std) { self.refs.borrow_mut().push(RefInfo { span, target }); }
    }
    pub fn unknown_name(&self, m: ModId, id: Ident, extra: impl Iterator<Item = Sym>) -> Diag {
        let n = id.name;
        let mut d = Diag::error("E0230", id.span, tr!("cannot find `{n}`", "找不到 `{n}`"));
        let hint = match n.as_str() {
            "string" | "String" => Some("str"), "integer" | "i128" | "usize" | "isize" | "long" => Some("int"), "double" => Some("float"), "boolean" => Some("bool"),
            "list" | "Vec" | "vector" | "Array" => Some("List"), "dict" | "HashMap" | "Dict" => Some("Map"), "set" | "HashSet" => Some("Set"), "Rc" | "Arc" => Some("Shared"),
            "null" | "nil" | "nullptr" => Some("None"), "True" => Some("true"), "False" => Some("false"), "println" | "printf" => Some("print"), "this" => Some("self"), "void" => Some("()"),
            _ => None,
        };
        if n.as_str() == "__name__" { return d.help(tr!("a program starts at `fn main()` or at the top-level statements; this check is not needed", "程序从 `fn main()` 或文件里的顶层语句开始运行，不需要这个判断")); }
        if let Some(h) = hint { return d.fix(tr!("in Heng this is `{h}`", "衡里对应的是 `{h}`"), id.span, h); }
        // 枚举的变体要写上枚举名
        for x in self.module(m).scope.values() {
            if let Def::Adt(a) = x { let e = self.adt(*a); if e.is_enum && e.variants.iter().any(|v| v.name == n) { let en = e.name; return d.fix(tr!("variants are written with the enum name: `{en}.{n}`", "变体前面要写枚举名：`{en}.{n}`"), id.span.start(), format!("{en}.")); } }
        }
        let pre = self.prelude.map(|p| self.module(p).scope.keys().copied().filter(|n| !n.starts_with('_')).collect::<Vec<_>>()).unwrap_or_default();
        let names: Vec<Sym> = extra.chain(self.module(m).scope.keys().copied()).chain(pre).collect();
        // 标准库里有没有同名的公开条目
        if let Some(mn) = std_home(&n).filter(|_| !n.starts_with('_')) { d = d.help(tr!("add `from {mn} import {n}`", "需要先写 `from {mn} import {n}`")); }
        else if let Some(s) = similar(&n, names.into_iter()) { d = d.maybe(tr!("did you mean `{s}`?", "是不是想写 `{s}`？"), id.span, s.as_str()); }
        else {
            if STD_FILES.iter().any(|f| f.0 == format!("{}.heng", n)) { d = d.help(tr!("add `import std.{n}`", "需要先写 `import std.{n}`")); }
        }
        d
    }
    /// 在模块 `tm` 中查找成员，检查私有性
    pub fn member(&self, from: ModId, tm: ModId, id: Ident) -> Option<Def> {
        let d = self.module(tm).scope.get(&id.name).copied();
        let n = id.name;
        if n.as_str() == PROBE { self.see(Seen::Module(tm, from)); return None; }
        if d.is_none() {
            let mn = self.module(tm).name.clone();
            let mut e = Diag::error("E0205", id.span, tr!("module `{mn}` has no `{n}`", "模块 `{mn}` 里没有 `{n}`"));
            if let Some(s) = similar(&n, self.module(tm).scope.keys().copied().filter(|x| from == tm || !x.starts_with('_'))) { e = e.maybe(tr!("did you mean `{s}`?", "是不是想写 `{s}`？"), id.span, s.as_str()); }
            self.err(e);
        } else if n.starts_with('_') && from != tm {
            self.err(Diag::error("E0203", id.span, tr!("`{n}` is private to its file", "`{n}` 是它所在文件的私有名字")).note(tr!("names starting with `_` are private", "以 `_` 开头的名字是私有的")));
        }
        if let Some(d) = d { self.record(id.span, Target::Def(d)); }
        d
    }
    pub fn resolve_path(&self, cx: &TyCx, path: &[Ident]) -> Option<Def> {
        if path[0].name.as_str() == PROBE { self.see(Seen::TypeName { module: cx.module, generics: cx.generics.iter().map(|g| g.name).collect() }); return None; }
        let Some(mut d) = self.lookup(cx.module, path[0].name) else {
            if !self.is_lost(cx.module, path[0].name) { self.err(self.unknown_name(cx.module, path[0], cx.generics.iter().map(|g| g.name))); }
            return None;
        };
        self.record(path[0].span, Target::Def(d));
        for id in &path[1..] {
            match d {
                Def::Mod(m) => d = self.member(cx.module, m, *id)?,
                _ => { let n = id.name; self.err(Diag::error("E0231", id.span, tr!("`{n}` cannot be accessed here", "这里不能访问 `{n}`"))); return None; }
            }
        }
        Some(d)
    }
    pub fn resolve_trait(&self, cx: &TyCx, te: &TypeExpr, self_ty: Ty) -> Option<TraitRef> {
        let TyKindX::Path(path, args) = &te.kind else {
            if !matches!(te.kind, TyKindX::Error) { self.err(Diag::error("E0232", te.span, tr!("expected a trait", "此处应为 trait"))); }
            return None;
        };
        let d = self.resolve_path(cx, path)?;
        let Def::Trait(t) = d else {
            let n = path.last().unwrap().name;
            self.err(Diag::error("E0232", te.span, tr!("`{n}` is not a trait", "`{n}` 不是 trait")));
            return None;
        };
        let td = self.tr(t);
        let mut out = vec![self_ty];
        for a in args { out.push(self.resolve_ty(cx, a)); }
        let want = td.generics.len() - 1;
        for i in args.len()..want {
            match td.defaults.get(i).copied().flatten() { Some(t) => { let t = t.subst(&out); out.push(t) } None => break }
        }
        if out.len() - 1 != want {
            let (n, got) = (td.name, args.len());
            self.err(Diag::error("E0233", te.span, { let w = crate::base::many(want, "type argument"); tr!("trait `{n}` takes {w}, got {got}", "trait `{n}` 需要 {want} 个类型实参，给了 {got} 个") }));
            return None;
        }
        Some(TraitRef { id: t, args: out })
    }
    pub fn resolve_ty(&self, cx: &TyCx, te: &TypeExpr) -> Ty { self.resolve_ty_with(cx, te, &mut || None) }
    /// `fresh` 在允许推断的地方为 `_` 和省略的类型实参提供变量
    pub fn resolve_ty_with(&self, cx: &TyCx, te: &TypeExpr, fresh: &mut dyn FnMut() -> Option<Ty>) -> Ty {
        match &te.kind {
            TyKindX::Error => Ty::error(),
            TyKindX::Infer => fresh().unwrap_or_else(|| { self.err(Diag::error("E0234", te.span, tr!("types must be written out in signatures", "签名里的类型必须写明"))); Ty::error() }),
            TyKindX::Tuple(v) => Ty::tuple(v.iter().map(|t| self.resolve_ty_with(cx, t, fresh)).collect()),
            TyKindX::Fn(p, r) => {
                let ps = p.iter().map(|(m, t)| (*m, self.resolve_ty_with(cx, t, fresh))).collect();
                Ty::func(ps, r.as_ref().map_or(Ty::unit(), |r| self.resolve_ty_with(cx, r, fresh)))
            }
            TyKindX::Ref(m, o, t) => {
                let t = self.resolve_ty_with(cx, t, fresh);
                // 视图类型本身就是借用：`ref(a, b) View` 只标注来源
                if o.is_some() && self.view_like(t) { return t; }
                Ty::mk_ref(*m, t)
            }
            TyKindX::Option(t) => self.option(self.resolve_ty_with(cx, t, fresh)),
            TyKindX::Result(t, e) => { let t = self.resolve_ty_with(cx, t, fresh); let e = e.as_ref().map_or_else(|| self.error_ty(), |e| self.resolve_ty_with(cx, e, fresh)); self.result(t, e) }
            TyKindX::Dyn(t) => match self.resolve_trait(cx, t, Ty::error()) {
                Some(tr) => { self.check_dyn_safe(tr.id, t.span); Ty::new(TyKind::Dyn(tr.id, tr.args[1..].to_vec())) }
                None => Ty::error(),
            },
            TyKindX::Path(path, args) => {
                if path.len() == 1 {
                    let n = path[0].name;
                    if let Some(i) = cx.generics.iter().rposition(|g| g.name == n) {
                        self.record(path[0].span, Target::Param(cx.generics[i].span));
                        return Ty::new(TyKind::Param(i as u32, n));
                    }
                    if n.as_str() == "Self" { return cx.self_ty.unwrap_or_else(|| { self.err(Diag::error("E0235", te.span, tr!("`Self` is only available inside a type, trait or impl", "`Self` 只能在类型、trait 或 impl 里使用"))); Ty::error() }); }
                }
                // 函数可以和内建类型同名（如 `random.int`）；在类型的位置上仍然指类型
                let hidden = path.len() == 1 && matches!(self.lookup(cx.module, path[0].name), Some(Def::Fn(_) | Def::Const(_)));
                if let (true, Some(d @ (Def::Prim(_) | Def::Adt(_)))) = (hidden, self.prelude.and_then(|p| self.module(p).scope.get(&path[0].name).copied())) {
                    let targs: Vec<Ty> = args.iter().map(|t| self.resolve_ty_with(cx, t, fresh)).collect();
                    return self.apply_ty(d, targs, te.span, fresh);
                }
                let Some(d) = self.resolve_path(cx, path) else { for a in args { self.resolve_ty_with(cx, a, fresh); } return Ty::error() };
                let targs: Vec<Ty> = args.iter().map(|t| self.resolve_ty_with(cx, t, fresh)).collect();
                self.apply_ty(d, targs, te.span, fresh)
            }
        }
    }
    /// 类型构造器作用于实参
    pub fn apply_ty(&self, d: Def, mut targs: Vec<Ty>, span: Span, fresh: &mut dyn FnMut() -> Option<Ty>) -> Ty {
        let arity = |want: usize, name: Sym, targs: &mut Vec<Ty>, fresh: &mut dyn FnMut() -> Option<Ty>| -> bool {
            if targs.is_empty() && want > 0 { while targs.len() < want { match fresh() { Some(t) => targs.push(t), None => break } } }
            let got = targs.len();
            if got != want {
                self.err(Diag::error("E0233", span, { let w = crate::base::many(want, "type argument"); tr!("`{name}` takes {w}, got {got}", "`{name}` 需要 {want} 个类型实参，给了 {got} 个") }));
                return false;
            }
            true
        };
        match d {
            Def::Prim(k) => match k {
                PrimName::Int(i) => Ty::int_ty(i), PrimName::Float(b) => Ty::new(TyKind::Float(b)), PrimName::Bool => Ty::bool(), PrimName::Char => Ty::char(), PrimName::Never => Ty::never(),
                PrimName::Ptr => if arity(1, Sym::new("ptr"), &mut targs, fresh) { Ty::ptr(targs[0]) } else { Ty::error() },
            },
            Def::Adt(a) => { let ad = self.adt(a); if arity(ad.generics.len(), ad.name, &mut targs, fresh) { Ty::adt(a, targs) } else { Ty::error() } }
            Def::Alias(al) => {
                let ad = &self.aliases[al.i()];
                if !arity(ad.decl.generics.len(), ad.name, &mut targs, fresh) { return Ty::error(); }
                let g: Vec<GenericDef> = ad.decl.generics.iter().map(|g| GenericDef { name: g.name.name, span: g.name.span, bounds: vec![] }).collect();
                thread_local! { static DEPTH: std::cell::Cell<u32> = const { std::cell::Cell::new(0) }; }
                let dp = DEPTH.with(|d| { d.set(d.get() + 1); d.get() });
                let t = if dp > 32 { self.err(Diag::error("E0236", ad.decl.span, tr!("type alias refers to itself", "类型别名引用了自己"))); Ty::error() } else { self.resolve_ty(&TyCx { module: ad.module, generics: &g, self_ty: None }, &ad.decl.ty) };
                DEPTH.with(|d| d.set(d.get() - 1));
                t.subst(&targs)
            }
            Def::Trait(t) => { let n = self.tr(t).name; self.err(Diag::error("E0237", span, tr!("`{n}` is a trait, not a type", "`{n}` 是 trait，不是类型")).help(tr!("use `dyn {n}` for dynamic dispatch, or a generic parameter `[T: {n}]`", "动态分发写 `dyn {n}`，静态分发用泛型参数 `[T: {n}]`"))); Ty::error() }
            _ => { self.err(Diag::error("E0238", span, tr!("expected a type here", "此处应为类型"))); Ty::error() }
        }
    }
    fn check_dyn_safe(&self, t: TraitId, span: Span) {
        let me = Ty::new(TyKind::Param(0, Sym::new("Self")));
        for &m in &self.tr(t).methods {
            let f = self.func(m);
            let own_generic = f.generics.len() > f.parent_count;
            let bad = !f.has_self || own_generic || f.params.first().map_or(true, |p| p.mode == Mode::Own) || f.params.iter().skip(1).any(|p| p.ty.any(&mut |t| t == me)) || f.ret.any(&mut |t| t == me);
            if bad && f.decl.body.is_none() {
                let (n, mn) = (self.tr(t).name, f.name);
                self.err(Diag::error("E0239", span, tr!("trait `{n}` cannot be used as `dyn`: method `{mn}` needs the concrete type", "trait `{n}` 不能用作 `dyn`：方法 `{mn}` 需要知道具体类型"))
                    .label(f.decl.name.span, tr!("this method", "就是这个方法")).help(tr!("use a generic parameter `[T: {n}]` instead", "请改用泛型参数 `[T: {n}]`")));
                return;
            }
        }
    }
    #[allow(dead_code)]
    pub fn new_node(&self) -> NodeId { fresh_id() }
}
