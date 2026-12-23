//! 语义分析：程序的全部定义、模块加载、名字解析。
pub mod check;
pub mod check_call;
pub mod check_expr;
pub mod check_pat;
pub mod collect;
pub mod infer;
pub mod pattern;
pub mod shape;
pub mod template;

use crate::ast::*;
use crate::base::*;
use crate::ty::*;
pub use shape::Shape;
use std::cell::RefCell;
use std::path::{Path, PathBuf};
use std::rc::Rc;

#[derive(Clone, Copy, PartialEq, Eq, Debug, Hash)]
pub enum Def { Mod(ModId), Adt(AdtId), Variant(AdtId, u32), Trait(TraitId), Fn(FnId), Const(ConstId), Alias(AliasId), Prim(PrimName), Builtin(Builtin) }
#[derive(Clone, Copy, PartialEq, Eq, Debug, Hash)]
pub enum PrimName { Int(IntTy), Float(u8), Bool, Char, Never, Ptr }
#[derive(Clone, Copy, PartialEq, Eq, Debug, Hash)]
pub enum Builtin { Print, Eprint }

pub struct ModuleInfo {
    pub name: String,
    pub pkg: usize,
    pub file: u32,
    pub scope: Map<Sym, Def>,
    /// import 失败的名字：错误已经报告过，之后用到时不再重复
    pub lost: Vec<Sym>,
    /// 名字是 import 进来的（值为 import 语句位置，用于"未使用的导入"）
    pub imported: Map<Sym, Span>,
    pub ast: Rc<Module>,
    pub is_std: bool,
    pub is_core: bool,
    pub items: Vec<Def>,
}

#[derive(Clone, Debug)]
pub struct GenericDef { pub name: Sym, pub span: Span, pub bounds: Vec<TraitRef> }

#[derive(Clone, Debug)]
pub struct FieldDef { pub name: Sym, pub span: Span, pub ty: Ty, pub default: Option<FnId>, pub doc: Option<Rc<str>> }
#[derive(Clone, Debug)]
pub struct VariantDef { pub name: Sym, pub span: Span, pub fields: Vec<FieldDef>, pub doc: Option<Rc<str>> }
pub struct AdtDef {
    pub name: Sym,
    pub module: ModId,
    pub span: Span,
    pub is_enum: bool,
    pub generics: Vec<GenericDef>,
    /// 结构体只有一个变体
    pub variants: Vec<VariantDef>,
    pub methods: Vec<FnId>,
    /// 字段里直接或间接含有引用：视图类型
    pub is_view: bool,
    /// `@view`：借用藏在裸指针里，从字段看不出来
    pub lent: bool,
    pub shape: Shape,
    pub has_drop: bool,
    /// `@unique`：即使字段都是朴素类型也不能隐式复制（迭代器等）
    pub unique: bool,
    /// `@single_thread`：不能交给其他线程
    pub single_thread: bool,
    /// `@interior`：内容可以通过只读借用修改（Cell、Mutex、原子量）
    pub interior: bool,
    /// `@nonnull`：第一个字段是永不为空的指针，`T?` 因此不占额外空间
    pub nonnull: bool,
    /// `@c_layout`：字段按声明的顺序排列，与 C 的结构体相同
    pub c_layout: bool,
    pub doc: Option<Rc<str>>,
}
pub struct TraitDef {
    pub name: Sym,
    pub module: ModId,
    pub span: Span,
    /// generics[0] 是 Self
    pub generics: Vec<GenericDef>,
    pub defaults: Vec<Option<Ty>>,
    pub supers: Vec<TraitRef>,
    pub methods: Vec<FnId>,
    pub doc: Option<Rc<str>>,
}
pub struct ImplDef {
    pub generics: Vec<GenericDef>,
    pub trait_ref: Option<TraitRef>,
    pub self_ty: Ty,
    pub methods: Map<Sym, FnId>,
    pub span: Span,
    pub derived: bool,
    pub dead: bool,
}
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Container { None, Adt(AdtId), Impl(ImplId), Trait(TraitId) }
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum FnKind { Normal, Extern, Intrinsic, Derived, Default, Test, Script, Const }
#[derive(Clone, Debug)]
pub struct ParamDef { pub mode: Mode, pub name: Sym, pub span: Span, pub ty: Ty, pub default: Option<FnId>, /** 函数类型的参数：最多调用一次 */ pub once: bool }
pub struct FnDef {
    pub name: Sym,
    pub module: ModId,
    pub decl: Rc<FnDecl>,
    pub generics: Vec<GenericDef>,
    pub parent_count: usize,
    pub container: Container,
    pub self_ty: Option<Ty>,
    pub has_self: bool,
    pub params: Vec<ParamDef>,
    pub ret: Ty,
    /// `ref(a, b.f) T`：返回的借用来自哪些参数，true 表示参数本身，false 表示它内容里带着的借用；None = 默认规则
    pub origins: Option<Vec<(usize, bool)>>,
    pub kind: FnKind,
    pub track_caller: bool,
}
impl FnDef {
    pub fn fn_ty(&self) -> Ty { Ty::func(self.params.iter().map(|p| (p.mode, p.ty)).collect(), self.ret) }
    pub fn is_unsafe(&self) -> bool { self.decl.is_unsafe || self.decl.is_extern }
}
pub struct ConstDef { pub name: Sym, pub module: ModId, pub decl: Rc<ConstDecl>, pub ty: Ty, pub func: FnId }
pub struct AliasDef { pub name: Sym, pub module: ModId, pub decl: Rc<AliasDecl> }

/// 语言服务器补全时，在光标处放一个这个名字；检查到它就记下当时的上下文
pub const PROBE: &str = "heng__cursor";
#[derive(Clone, Debug)]
pub struct Member { pub name: Sym, pub f: Option<FnId>, /** 类型，或代入具体类型后的参数表 */ pub detail: String, pub doc: Option<Rc<str>>, /** 经过几层智能指针 */ pub depth: usize, pub params: Vec<String> }
#[derive(Clone, Debug)]
pub enum Seen {
    /// `x.|`
    Member(Vec<Member>),
    /// `类型.|`：变体与静态函数
    Type(Ty, Vec<Member>),
    /// `模块.|`、`from 模块 import |`；后面是写着这段代码的模块
    Module(ModId, ModId),
    /// 表达式的位置：局部变量（名字、类型、种类）、期望的类型
    Value { locals: Vec<(Sym, String, VarKind)>, want: Option<String>, module: ModId, generics: Vec<Sym> },
    /// 类型的位置
    TypeName { module: ModId, generics: Vec<Sym> },
    /// 模式的位置
    Pattern(Ty, ModId),
    /// 还没有给出的参数：名字、类型
    Named(Vec<(Sym, String)>),
}

/// 供 IDE 使用的引用索引
#[derive(Clone, Debug)]
pub struct RefInfo { pub span: Span, pub target: Target }
#[derive(Clone, Copy, PartialEq, Eq, Debug, Hash)]
pub enum Target { Def(Def), Field(AdtId, u32, u32), Var(Span, Ty, bool), Param(Span) }

#[derive(Default)]
pub struct Lang { pub adts: Map<&'static str, AdtId>, pub traits: Map<&'static str, TraitId>, pub fns: Map<&'static str, FnId> }

#[derive(Default)]
pub struct Program {
    pub sm: SourceMap,
    pub diags: RefCell<Diags>,
    pub mods: Vec<ModuleInfo>,
    pub adts: Vec<AdtDef>,
    pub traits: Vec<TraitDef>,
    pub impls: Vec<ImplDef>,
    pub fns: Vec<FnDef>,
    pub consts: Vec<ConstDef>,
    pub aliases: Vec<AliasDef>,
    pub lang: Lang,
    /// (类型头, 方法名) → 固有方法
    pub inherent: Map<(Head, Sym), Vec<FnId>>,
    pub trait_impls: Map<TraitId, Vec<ImplId>>,
    pub trait_methods: Map<Sym, Vec<(TraitId, FnId)>>,
    pub refs: RefCell<Vec<RefInfo>>,
    /// 补全用：在光标处的占位名字 `PROBE` 上能看到什么
    pub probe: RefCell<Vec<Seen>>,
    /// 标准库里的引用也要记录（在编辑器里打开标准库源码时）
    pub index_std: bool,
    pub used_imports: RefCell<Set<(ModId, Sym)>>,
    pub bodies: RefCell<Map<FnId, Option<Rc<BodyInfo>>>>,
    pub tests: Vec<(FnId, Rc<str>)>,
    pub main: Option<FnId>,
    pub prelude: Option<ModId>,
    /// std.core 各模块共享的名字
    pub core_scope: Map<Sym, Def>,
    /// 字段里写着 `Cell[借用]` 之类的类型，已经在字段处报过错
    pub caged_fields: Vec<Ty>,
    /// 借用检查推算借用流向时的缓存
    pub flow: crate::mir::flow::Cache,
}

#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub enum Head { Adt(AdtId), Int(IntTy), Float(u8), Bool, Char, Ptr, Tuple, Fn, Ref, Dyn(TraitId) }
impl Head {
    pub fn of(t: Ty) -> Option<Head> {
        Some(match t.kind() {
            TyKind::Adt(a, _) => Head::Adt(*a), TyKind::Int(i) => Head::Int(*i), TyKind::Float(f) => Head::Float(*f), TyKind::Bool => Head::Bool,
            TyKind::Char => Head::Char, TyKind::Ptr(_) => Head::Ptr, TyKind::Tuple(_) => Head::Tuple, TyKind::Fn(..) => Head::Fn,
            TyKind::Ref(..) => Head::Ref, TyKind::Dyn(t, _) => Head::Dyn(*t), _ => return None,
        })
    }
}

// ---------------------------------------------------------------- 函数体的类型信息

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum VarKind { Let, Var, ParamRef, ParamMut, ParamOwn, PatMut }
#[derive(Clone, Debug)]
pub struct VarInfo { pub name: Sym, pub span: Span, pub ty: Ty, pub kind: VarKind, pub depth: usize, pub used: bool, pub mutated: bool }
impl VarInfo { pub fn mutable(&self) -> bool { !matches!(self.kind, VarKind::Let | VarKind::ParamRef) } }

#[derive(Clone, Debug)]
pub enum Res { Local(VarId), Const(ConstId), Fn(FnId, Vec<Ty>), TraitFn(TraitRef, FnId, Vec<Ty>), Variant(AdtId, u32, Vec<Ty>) }

#[derive(Clone, Debug)]
pub enum Callee {
    Fn(FnId, Vec<Ty>),
    /// trait 方法：substs = [Self, trait 参数..., 方法自己的泛型...]
    Trait(FnId, Vec<Ty>),
    /// 调用闭包值：被调表达式本身
    Value,
    Struct(AdtId, Vec<Ty>),
    Variant(AdtId, u32, Vec<Ty>),
    /// int(x) / float(x) / u8(x)：带检查的数值转换
    Convert(Ty),
    /// str(x)
    ToStr,
}
#[derive(Clone, Copy, Debug)]
pub enum ArgSrc { Recv, Expr(usize), Default(FnId), Const(i64) }
#[derive(Clone, Debug)]
pub struct CallArg { pub mode: Mode, pub ty: Ty, pub src: ArgSrc }
#[derive(Clone, Debug)]
pub struct CallInfo { pub callee: Callee, pub args: Vec<CallArg>, pub ret: Ty }

#[derive(Clone, Debug)]
pub enum Adjust {
    /// 通过 deref/deref_mut 方法穿过智能指针；目标类型
    Deref(FnId, Option<FnId>, Vec<Ty>, Ty),
    WrapSome(Ty),
    WrapOk(Ty),
    /// 位置 → 引用值
    AutoRef(bool, Ty),
    ToFloat(Ty),
    /// `ref T?` → `T?`，T 是朴素类型
    Copied(Ty),
    /// `()!` 函数最后一句的值被丢弃，结果是成功
    Done(Ty),
    /// 具体类型的借用 → dyn 借用
    DynRef(Ty, Ty),
}

#[derive(Clone, Debug)]
pub enum PatRes { Bind(VarId), Variant(AdtId, u32), Struct(AdtId), Const(ConstId) }
#[derive(Clone, Debug)]
pub struct LambdaInfo { pub params: Vec<(Mode, Ty)>, pub ret: Ty, pub captures: Vec<VarId>, /** 接收它的函数最多调用一次 */ pub once: bool }
#[derive(Clone, Debug)]
pub enum ForKind {
    /// a..b 整数区间，直接编译成计数循环
    Range(Ty),
    /// 通用迭代：iter 方法（若需要）、next 的 callee、元素类型
    Iter { make: Option<(CallInfo, Mode)>, iter_ty: Ty, next: CallInfo, item: Ty },
}

#[derive(Clone, Debug)]
pub enum CmpRes { Prim, Call(CallInfo) }
#[derive(Clone, Debug)]
pub struct TryInfo { pub is_option: bool, /** 错误类型转换 */ pub conv: Option<(FnId, Vec<Ty>)>, pub ret: Ty }

#[derive(Default, Debug)]
pub struct BodyInfo {
    /// 表达式的类型（已剥去引用层）
    pub types: Map<NodeId, Ty>,
    /// 表达式原始值是引用时，自动解引用的各层是否可变
    pub derefs: Map<NodeId, Vec<bool>>,
    /// 索引表达式在可变上下文中使用的方法
    pub calls_mut: Map<NodeId, CallInfo>,
    /// 比较：以右操作数 id 为键
    pub cmps: Map<NodeId, CmpRes>,
    pub tries: Map<NodeId, TryInfo>,
    /// print / eprint 调用
    pub builtins: Map<NodeId, Builtin>,
    pub pat_derefs: Map<NodeId, Vec<bool>>,
    pub adjusts: Map<NodeId, Vec<Adjust>>,
    pub res: Map<NodeId, Res>,
    pub calls: Map<NodeId, CallInfo>,
    pub fields: Map<NodeId, u32>,
    pub pats: Map<NodeId, PatRes>,
    /// 模式节点匹配的类型（已剥去引用）
    pub pat_tys: Map<NodeId, Ty>,
    pub vars: Vec<VarInfo>,
    pub lambdas: Map<NodeId, LambdaInfo>,
    pub fors: Map<NodeId, ForKind>,
    /// 函数名当作实参、而参数约定与要求的不同：由编译器补成闭包 `x => 函数(x)`
    pub eta: Map<NodeId, Rc<Expr>>,
    /// 参数变量，按顺序
    pub params: Vec<VarId>,
}

impl BodyInfo {
    /// 赋值目标外面的借用层；下标赋值以 `at_mut` 的返回类型为准
    pub fn target_layers(&self, id: NodeId) -> Vec<bool> {
        let Some(c) = self.calls_mut.get(&id) else { return self.derefs.get(&id).cloned().unwrap_or_default() };
        let (mut v, mut t) = (vec![], c.ret);
        while let TyKind::Ref(m, i) = t.kind() { v.push(*m); t = *i; }
        v
    }
}

// ---------------------------------------------------------------- 包与模块加载

#[derive(Clone, Debug)]
pub struct PkgSource { pub name: String, pub root: PathBuf, pub entry: PathBuf, pub deps: Map<Sym, usize> }
#[derive(Default, Clone)]
pub struct Loader {
    /// 第 0 个总是 std
    pub pkgs: Vec<PkgSource>,
    pub overlay: std::collections::HashMap<PathBuf, String>,
    pub display_base: Option<PathBuf>,
    /// 语言服务器反复分析同一批文件：内容没变的不再重新解析
    pub parsed: Option<Rc<RefCell<Parsed>>>,
    pub index_std: bool,
}
/// （文件编号, 路径）→ 内容、语法树、诊断。语法树里的位置带有文件编号，所以编号也要相同
pub type Parsed = std::collections::HashMap<(u32, String), (String, Rc<Module>, Vec<Diag>)>;
include!(concat!(env!("OUT_DIR"), "/embedded.rs"));

impl Loader {
    pub fn parse(&self, file: u32, path: &str, text: &str, d: &mut Diags) -> Rc<Module> {
        let Some(c) = &self.parsed else { return Rc::new(crate::parser::parse(file, text, d)) };
        let key = (file, path.to_string());
        if let Some((t, m, ds)) = c.borrow().get(&key) { if t == text { for x in ds { d.push(x.clone()); } return m.clone(); } }
        let mut own = Diags::default();
        let m = Rc::new(crate::parser::parse(file, text, &mut own));
        for x in &own.list { d.push(x.clone()); }
        c.borrow_mut().insert(key, (text.to_string(), m.clone(), own.list));
        m
    }
    /// 标准库的全部模块：`core/list`、`fs`…
    pub fn std_modules() -> Vec<String> { STD_FILES.iter().map(|f| f.0.trim_end_matches(".heng").to_string()).collect() }
    pub fn new() -> Loader {
        Loader { pkgs: vec![PkgSource { name: "std".into(), root: PathBuf::new(), entry: PathBuf::new(), deps: Map::default() }], ..Default::default() }
    }
    pub fn read(&self, p: &Path) -> Option<String> {
        if let Some(s) = self.overlay.get(p) { return Some(s.clone()); }
        std::fs::read_to_string(p).ok()
    }
    /// 模块路径 → (源文件路径, 内容)
    pub fn find(&self, pkg: usize, path: &[Sym]) -> Option<(PathBuf, String)> {
        let rel = path.iter().map(|s| s.as_str()).collect::<Vec<_>>().join("/");
        if pkg == 0 {
            // 开发标准库时可以用 HENG_STD 指向磁盘上的副本
            if let Some(dir) = std::env::var("HENG_STD").ok().filter(|d| !d.is_empty()) {
                let p = Path::new(&dir).join(format!("{}.heng", rel));
                if rel != "core/tuple" { return self.read(&p).map(|s| (PathBuf::from(format!("<std>/{}.heng", rel)), template::expand(&s))); }
            }
            let key = format!("{}.heng", rel);
            let show = PathBuf::from(format!("<std>/{}", key));
            if rel == "core/tuple" { return Some((show, template::tuples())); }
            return STD_FILES.iter().find(|f| f.0 == key).map(|f| (show, template::expand(f.1)));
        }
        let pk = &self.pkgs[pkg];
        if path.is_empty() { return self.read(&pk.entry).map(|s| (pk.entry.clone(), s)); }
        let p = pk.root.join(format!("{}.heng", rel));
        self.read(&p).map(|s| (p, s))
    }
    pub fn display(&self, p: &Path) -> String {
        if let Some(b) = &self.display_base { if let Ok(r) = p.strip_prefix(b) { return r.to_string_lossy().into_owned(); } }
        p.to_string_lossy().into_owned()
    }
}

// ---------------------------------------------------------------- 查询

impl Program {
    pub fn adt(&self, a: AdtId) -> &AdtDef { &self.adts[a.i()] }
    pub fn tr(&self, t: TraitId) -> &TraitDef { &self.traits[t.i()] }
    pub fn func(&self, f: FnId) -> &FnDef { &self.fns[f.i()] }
    pub fn imp(&self, i: ImplId) -> &ImplDef { &self.impls[i.i()] }
    pub fn module(&self, m: ModId) -> &ModuleInfo { &self.mods[m.i()] }
    pub fn is_lost(&self, m: ModId, n: Sym) -> bool { self.mods[m.i()].lost.contains(&n) }
    pub fn err(&self, d: Diag) { self.diags.borrow_mut().push(d) }
    pub fn lang_adt(&self, n: &str) -> AdtId { *self.lang.adts.get(n).unwrap_or_else(|| panic!("缺少语言条目 {}", n)) }
    pub fn lang_trait(&self, n: &str) -> TraitId { *self.lang.traits.get(n).unwrap_or_else(|| panic!("缺少语言 trait {}", n)) }
    pub fn lang_fn(&self, n: &str) -> FnId { *self.lang.fns.get(n).unwrap_or_else(|| panic!("缺少语言函数 {}", n)) }
    pub fn str_ty(&self) -> Ty { Ty::adt(self.lang_adt("str"), vec![]) }
    pub fn error_ty(&self) -> Ty { Ty::adt(self.lang_adt("Error"), vec![]) }
    pub fn option(&self, t: Ty) -> Ty { Ty::adt(self.lang_adt("Option"), vec![t]) }
    pub fn result(&self, t: Ty, e: Ty) -> Ty { Ty::adt(self.lang_adt("Result"), vec![t, e]) }
    pub fn list(&self, t: Ty) -> Ty { Ty::adt(self.lang_adt("List"), vec![t]) }
    fn as_lang(&self, t: Ty, n: &str) -> Option<&'static [Ty]> {
        if let TyKind::Adt(a, v) = t.kind() { if self.lang.adts.get(n) == Some(a) { return Some(v); } }
        None
    }
    pub fn as_option(&self, t: Ty) -> Option<Ty> { self.as_lang(t, "Option").map(|v| v[0]) }
    pub fn as_result(&self, t: Ty) -> Option<(Ty, Ty)> { self.as_lang(t, "Result").map(|v| (v[0], v[1])) }
    pub fn is_str(&self, t: Ty) -> bool { self.as_lang(t, "str").is_some() }

    pub fn field_tys(&self, t: Ty, variant: u32) -> Vec<Ty> {
        match t.kind() {
            TyKind::Adt(a, args) => self.adt(*a).variants[variant as usize].fields.iter().map(|f| f.ty.subst(args)).collect(),
            TyKind::Tuple(v) => v.clone(),
            _ => vec![],
        }
    }
    /// 朴素类型：按位复制就是正确的拷贝。
    pub fn is_plain(&self, t: Ty, env: &[GenericDef]) -> bool {
        match t.kind() {
            TyKind::Int(_) | TyKind::Float(_) | TyKind::Bool | TyKind::Char | TyKind::Never | TyKind::Ptr(_) | TyKind::Error => true,
            TyKind::Ref(m, _) => !m,
            TyKind::Tuple(v) => v.iter().all(|t| self.is_plain(*t, env)),
            TyKind::Adt(a, args) => {
                let d = self.adt(*a);
                if d.has_drop || d.unique { return false; }
                // 递归类型必经 Box/List（含 Drop），所以这里会终止
                d.variants.iter().all(|v| v.fields.iter().all(|f| self.is_plain(f.ty.subst(args), env)))
            }
            TyKind::Param(i, _) => {
                let Some(&pl) = self.lang.traits.get("Plain") else { return false };
                { let _ = i; env.iter().any(|g| g.bounds.iter().any(|b| b.args[0] == t && (b.id == pl || self.supers_contain(b.id, pl)))) }
            }
            // 未定的整数/浮点变量会落到标量上；一般变量保守处理
            TyKind::Infer(_) => false,
            TyKind::Fn(..) | TyKind::Dyn(..) => false,
        }
    }
    /// 类型 a 的值里能不能借出一个 r
    fn can_lend(&self, a: Ty, r: Ty, seen: &mut Vec<Ty>) -> bool {
        if a == r { return true; }
        if matches!(r.kind(), TyKind::Dyn(..)) { return !a.is_scalar(); }
        match a.kind() {
            TyKind::Ref(_, i) | TyKind::Ptr(i) => self.can_lend(*i, r, seen),
            TyKind::Tuple(v) => v.iter().any(|t| self.can_lend(*t, r, seen)),
            TyKind::Dyn(..) | TyKind::Fn(..) => true,
            TyKind::Adt(d, args) => {
                if seen.contains(&a) { return false; }
                seen.push(a);
                args.iter().any(|t| self.can_lend(*t, r, seen)) || self.adt(*d).variants.iter().any(|v| v.fields.iter().any(|f| self.can_lend(f.ty.subst(args), r, seen)))
            }
            _ => false,
        }
    }
    /// 返回值可能借用哪些参数本身（而不只是参数内容里带着的借用）
    pub fn addr_origins(&self, f: FnId) -> Vec<usize> {
        let d = self.func(f);
        if let Some(o) = &d.origins { return o.iter().filter(|o| o.1).map(|o| o.0).collect(); }
        if !self.holds_refs(d.ret) { return vec![]; }
        let mut refs = vec![];
        d.ret.any(&mut |t| { if let TyKind::Ref(_, i) = t.kind() { refs.push(*i); } false });
        if d.has_self && d.params[0].mode != Mode::Own { return if !refs.is_empty() || !self.holds_refs(d.params[0].ty) { vec![0] } else { vec![] }; }
        // 普通函数：只考虑里面可能找得到返回类型的参数，例如 `fn pick(xs: List[str], i: int) -> ref str` 不会借用 i；
        // 从视图得到的视图，借的是它所看的内容；简单值会被复制进视图或闭包
        (0..d.params.len()).filter(|i| {
            let q = &d.params[*i];
            q.mode != Mode::Own && if refs.is_empty() { !self.holds_refs(q.ty) && !self.is_plain(q.ty, &d.generics) } else { refs.iter().any(|r| self.can_lend(q.ty, *r, &mut vec![])) }
        }).collect()
    }
    /// 展开后的标量个数；None 表示不能展开
    pub fn scalar_count(&self, t: Ty) -> Option<usize> {
        match t.kind() {
            TyKind::Tuple(v) => v.iter().map(|t| self.scalar_count(*t)).sum(),
            TyKind::Adt(a, args) => { let d = self.adt(*a); if d.is_enum || d.interior { return None; } d.variants[0].fields.iter().map(|f| self.scalar_count(f.ty.subst(args))).sum() }
            TyKind::Ref(..) | TyKind::Fn(..) | TyKind::Dyn(..) | TyKind::Param(..) => None,
            _ => Some(1),
        }
    }
    pub fn supers_contain(&self, t: TraitId, want: TraitId) -> bool {
        self.tr(t).supers.iter().any(|s| s.id == want || self.supers_contain(s.id, want))
    }
    /// 是否需要运行析构
    pub fn needs_drop(&self, t: Ty) -> bool {
        match t.kind() {
            TyKind::Adt(a, args) => {
                let d = self.adt(*a);
                d.has_drop || d.variants.iter().any(|v| v.fields.iter().any(|f| self.needs_drop(f.ty.subst(args))))
            }
            TyKind::Tuple(v) => v.iter().any(|t| self.needs_drop(*t)),
            TyKind::Fn(..) | TyKind::Dyn(..) | TyKind::Param(..) => true,
            _ => false,
        }
    }
    /// 值里面可能藏着借用（引用、视图结构体、闭包）
    pub fn holds_refs(&self, t: Ty) -> bool {
        t.any(&mut |t| match t.kind() { TyKind::Ref(..) | TyKind::Fn(..) => true, TyKind::Adt(a, _) => self.adt(*a).is_view, _ => false })
    }

    /// 按值使用的借用：视图、由视图组合成的迭代器、闭包
    pub fn view_like(&self, t: Ty) -> bool {
        match t.kind() { TyKind::Fn(..) => true, TyKind::Adt(a, args) => self.adt(*a).is_view || args.iter().any(|t| self.view_like(*t)), _ => false }
    }
    pub fn is_list(&self, t: Ty) -> bool { matches!(t.kind(), TyKind::Adt(a, _) if self.lang.adts.get("List") == Some(a)) }

    // ------------------------------------------------------------ 类型的显示
    pub fn show(&self, t: Ty) -> String { let mut s = String::new(); self.show_into(t, &mut s); s }
    fn show_list(&self, v: &[Ty], s: &mut String) { for (i, t) in v.iter().enumerate() { if i > 0 { s.push_str(", "); } self.show_into(*t, s); } }
    fn show_into(&self, t: Ty, s: &mut String) {
        match t.kind() {
            TyKind::Int(i) => s.push_str(i.name()),
            TyKind::Float(64) => s.push_str("float"),
            TyKind::Float(_) => s.push_str("f32"),
            TyKind::Bool => s.push_str("bool"),
            TyKind::Char => s.push_str("char"),
            TyKind::Never => s.push_str("never"),
            TyKind::Error => s.push('?'),
            TyKind::Infer(_) => s.push('_'),
            TyKind::Param(_, n) => s.push_str(n),
            TyKind::Tuple(v) => { s.push('('); self.show_list(v, s); if v.len() == 1 { s.push(','); } s.push(')'); }
            TyKind::Adt(a, v) => {
                if self.lang.adts.get("Option") == Some(a) && !matches!(v[0].kind(), TyKind::Fn(..)) { self.show_into(v[0], s); s.push('?'); return; }
                if self.lang.adts.get("Result") == Some(a) {
                    self.show_into(v[0], s); s.push('!');
                    if self.lang.adts.get("Error").map_or(true, |e| v[1] != Ty::adt(*e, vec![])) { self.show_into(v[1], s); }
                    return;
                }
                s.push_str(&self.adt(*a).name);
                if !v.is_empty() { s.push('['); self.show_list(v, s); s.push(']'); }
            }
            TyKind::Fn(p, r) => {
                s.push_str("fn(");
                for (i, (m, t)) in p.iter().enumerate() { if i > 0 { s.push_str(", "); } s.push_str(m.prefix()); self.show_into(*t, s); }
                s.push(')');
                if !r.is_unit() { s.push_str(" -> "); self.show_into(*r, s); }
            }
            TyKind::Ref(m, t) => { s.push_str(if *m { "mut " } else { "ref " }); self.show_into(*t, s); }
            TyKind::Ptr(t) => { s.push_str("ptr["); self.show_into(*t, s); s.push(']'); }
            TyKind::Dyn(d, v) => { s.push_str("dyn "); s.push_str(&self.tr(*d).name); if !v.is_empty() { s.push('['); self.show_list(v, s); s.push(']'); } }
        }
    }
    pub fn show_trait(&self, t: &TraitRef) -> String {
        let mut s = self.tr(t.id).name.to_string();
        let d = self.tr(t.id);
        // 与默认值相同的参数不显示
        let mut n = t.args.len();
        while n > 1 && d.defaults.get(n - 2).copied().flatten().map_or(false, |x| x.subst(&t.args) == t.args[n - 1]) { n -= 1; }
        if n > 1 { s.push('['); self.show_list(&t.args[1..n], &mut s); s.push(']'); }
        s
    }
    pub fn show_generics(&self, g: &[GenericDef]) -> String {
        if g.is_empty() { return String::new(); }
        let v: Vec<String> = g.iter().map(|g| {
            let b: Vec<_> = g.bounds.iter().filter(|b| matches!(b.args[0].kind(), TyKind::Param(_, n) if *n == g.name)).map(|b| self.show_trait(b)).collect();
            if b.is_empty() { g.name.to_string() } else { format!("{}: {}", g.name, b.join(" + ")) }
        }).collect();
        format!("[{}]", v.join(", "))
    }
    /// `mut 名字: 类型 = 默认值`
    pub fn show_param(&self, d: &FnDef, i: usize, s: &[Ty]) -> String {
        let p = &d.params[i];
        let mut o = format!("{}{}: {}", p.mode.prefix(), p.name, self.show(if s.is_empty() { p.ty } else { p.ty.subst(s) }));
        if p.default.is_some() {
            let e = d.decl.params.iter().find(|q| q.name.name == p.name).and_then(|q| q.default.as_ref()).map_or("", |e| self.sm.snippet(e.span));
            o.push_str(" = ");
            o.push_str(if e.is_empty() || e.len() > 24 || e.contains('\n') { "…" } else { e });
        }
        o
    }
    /// 函数签名（悬停、报错用）
    pub fn show_sig(&self, f: FnId) -> String {
        let d = self.func(f);
        let mut s = format!("fn {}{}(", self.fn_path(f), self.show_generics(&d.generics[d.parent_count.min(d.generics.len())..]));
        for (i, p) in d.params.iter().enumerate() {
            if i > 0 { s.push_str(", "); }
            if i == 0 && d.has_self { s.push_str(p.mode.prefix()); s.push_str(&p.name); } else { s.push_str(&self.show_param(d, i, &[])); }
        }
        s.push(')');
        if !d.ret.is_unit() {
            s.push_str(" -> ");
            // 写明了借自哪些参数时照原样显示；方法借自 self 是默认，不必重复
            match (&d.origins, &d.decl.ret) {
                (Some(o), Some(r)) if !(d.has_self && **o == [(0, true)]) => s.push_str(self.sm.snippet(r.span)),
                _ => self.show_into(d.ret, &mut s),
            }
        }
        let own = d.parent_count.min(d.generics.len());
        let mut wh = vec![];
        if !d.decl.wheres.is_empty() {
            for (i, g) in d.generics.iter().enumerate() {
                for b in g.bounds.iter().filter(|b| !self.tr(b.id).name.starts_with('_')) {
                    let me = matches!(b.args[0].kind(), TyKind::Param(_, n) if *n == g.name);
                    if !me || (i + 1 == own && own == d.generics.len()) { wh.push(format!("{}: {}", self.show(b.args[0]), self.show_trait(b))); }
                }
            }
        }
        if !wh.is_empty() { s.push_str(" where "); s.push_str(&wh.join(", ")); }
        s
    }
    pub fn fn_path(&self, f: FnId) -> String {
        let d = self.func(f);
        match d.container {
            Container::None => d.name.to_string(),
            Container::Adt(a) => format!("{}.{}", self.adt(a).name, d.name),
            Container::Impl(i) => format!("{}.{}", self.show(self.imp(i).self_ty), d.name),
            Container::Trait(t) => format!("{}.{}", self.tr(t).name, d.name),
        }
    }
    pub fn def_span(&self, d: Def) -> Option<Span> {
        Some(match d {
            Def::Mod(m) => Span { file: self.module(m).file, lo: 0, hi: 0 },
            Def::Adt(a) => self.adt(a).span,
            Def::Variant(a, v) => self.adt(a).variants[v as usize].span,
            Def::Trait(t) => self.tr(t).span,
            Def::Fn(f) => self.func(f).decl.name.span,
            Def::Const(c) => self.consts[c.i()].decl.name.span,
            Def::Alias(a) => self.aliases[a.i()].decl.name.span,
            Def::Prim(_) | Def::Builtin(_) => return None,
        })
    }
    pub fn is_std_mod(&self, m: ModId) -> bool { self.mods[m.i()].is_std }
}

impl Program {
    /// 某类型上可用的全部方法（补全与拼写建议用）
    pub fn method_names(&self, t: Ty, env: &[TraitId]) -> Vec<Sym> { self.methods_of(t, env).into_iter().map(|f| self.func(f).name).collect() }
    pub fn methods_of(&self, t: Ty, env: &[TraitId]) -> Vec<FnId> {
        let mut out = vec![];
        let h = Head::of(t);
        if let Some(h) = h { for ((hh, _), v) in &self.inherent { if *hh == h { out.extend(v.iter().copied()); } } }
        for (tid, impls) in &self.trait_impls {
            if impls.iter().any(|i| { let i = self.imp(*i); !i.dead && Head::of(i.self_ty) == h && h.is_some() }) { out.extend(self.tr(*tid).methods.iter().copied()); }
        }
        for e in env { out.extend(self.tr(*e).methods.iter().copied()); }
        out.sort();
        out.dedup();
        out
    }
    pub fn see(&self, s: Seen) { self.probe.borrow_mut().push(s); }
}

// ---------------------------------------------------------------- AST 遍历

pub fn walk_cond(c: &Cond, f: &mut dyn FnMut(&Expr)) { for p in c { match p { CondPart::Expr(e) | CondPart::Let(_, e) => f(e) } } }
pub fn walk_block(b: &Block, f: &mut dyn FnMut(&Expr)) {
    for s in &b.stmts {
        match &s.kind {
            StmtKind::Let { init, .. } => f(init),
            StmtKind::Assign { target, value, .. } => { f(target); f(value) }
            StmtKind::MultiAssign { targets, values, .. } => { for e in targets.iter().chain(values) { f(e) } }
            StmtKind::Expr(e) => f(e),
            StmtKind::While { cond, body } => { walk_cond(cond, f); walk_block(body, f) }
            StmtKind::For { iter, body, .. } => { f(iter); walk_block(body, f) }
            StmtKind::Pass | StmtKind::Error => {}
        }
    }
}
/// 对直接子表达式调用 f
pub fn walk_expr(e: &Expr, f: &mut dyn FnMut(&Expr)) {
    use ExprKind::*;
    match &e.kind {
        Error | Int(..) | Float(..) | Str(_) | Char(_) | Bool(_) | Name(_) | Break | Continue | TypeLit(_) => {}
        FStr(v) => for p in v { if let FPart::Expr(e, _) = p { f(e) } },
        Field(b, _) | Unary(_, b) | Cast(b, _) | Try(b) | Moded(_, b) | Deref(b) | Raise(b) => f(b),
        Index(b, v) => { f(b); for x in v { f(x) } }
        Call(b, v) => { f(b); for x in v { f(&x.value) } }
        Binary(_, a, b) | And(a, b) | Or(a, b) | Coalesce(a, b) => { f(a); f(b) }
        Compare(a, v) => { f(a); for x in v { f(&x.2) } }
        Range(a, b, _) => { for x in [a, b].into_iter().flatten() { f(x) } }
        Tuple(v) | List(v) | SetLit(v) => for x in v { f(x) },
        MapLit(v) => for (a, b) in v { f(a); f(b) },
        Comp(k, c) => {
            for c in c { match c { CompClause::For(_, e) | CompClause::If(e) => f(e) } }
            match k { CompKind::List(a) | CompKind::Set(a) => f(a), CompKind::Map(a, b) => { f(a); f(b) } }
        }
        Lambda(l) => walk_block(&l.body, f),
        If(i) => { walk_cond(&i.cond, f); walk_block(&i.then, f); if let Some(b) = &i.els { walk_block(b, f) } }
        Match(m) => { f(&m.scrut); for a in &m.arms { if let Some(g) = &a.guard { f(g) } walk_block(&a.body, f) } }
        Unsafe(b) => walk_block(b, f),
        Return(v) => if let Some(v) = v { f(v) },
        Assert(a, b) => { f(a); if let Some(b) = b { f(b) } }
    }
}
