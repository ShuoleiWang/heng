//! 抽象语法树。每个表达式/模式/类型节点都有唯一 id，语义信息存在旁路表里。
use crate::base::*;
pub use crate::lexer::BinOp;
use std::rc::Rc;

pub type NodeId = u32;

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Ident { pub name: Sym, pub span: Span }

/// 三个约定：看 / 改 / 拿
#[derive(Clone, Copy, PartialEq, Eq, Debug, Hash)]
pub enum Mode { Ref, Mut, Own }
impl Mode {
    pub fn prefix(self) -> &'static str { match self { Mode::Ref => "", Mode::Mut => "mut ", Mode::Own => "own " } }
}

#[derive(Clone, Debug)]
pub struct TypeExpr { pub span: Span, pub kind: TyKindX }
#[derive(Clone, Debug)]
pub enum TyKindX {
    Path(Vec<Ident>, Vec<TypeExpr>),
    Tuple(Vec<TypeExpr>),
    Fn(Vec<(Mode, TypeExpr)>, Option<Box<TypeExpr>>),
    /// `ref T` / `mut T` / `ref(a, b) T`
    Ref(bool, Option<Vec<Ident>>, Box<TypeExpr>),
    Option(Box<TypeExpr>),
    Result(Box<TypeExpr>, Option<Box<TypeExpr>>),
    Dyn(Box<TypeExpr>),
    Infer,
    Error,
}

#[derive(Clone, Debug)]
pub struct Pat { pub id: NodeId, pub span: Span, pub kind: PatKind }
#[derive(Clone, Debug)]
pub enum PatKind {
    Wild,
    Bind(Ident),
    Lit(Box<Expr>),
    /// `1..5`、`1..=5`、`..5`、`5..`
    Range(Option<Box<Expr>>, Option<Box<Expr>>, bool),
    /// 变体或结构体：路径 + 可选参数
    Path(Vec<Ident>, Option<Vec<(Option<Ident>, Pat)>>),
    Tuple(Vec<Pat>),
    Or(Vec<Pat>),
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum UnOp { Neg, Not, BitNot }
#[derive(Clone, Copy, PartialEq, Eq, Debug, Hash)]
pub enum CmpOp { Eq, Ne, Lt, Le, Gt, Ge, In, NotIn }
impl CmpOp {
    pub fn text(self) -> &'static str {
        match self { CmpOp::Eq => "==", CmpOp::Ne => "!=", CmpOp::Lt => "<", CmpOp::Le => "<=", CmpOp::Gt => ">", CmpOp::Ge => ">=", CmpOp::In => "in", CmpOp::NotIn => "not in" }
    }
}

#[derive(Clone, Debug)]
pub struct Arg { pub name: Option<Ident>, pub value: Expr }

#[derive(Clone, Debug)]
pub enum FPart { Lit(Rc<str>), Expr(Box<Expr>, Option<FSpec>) }
#[derive(Clone, Debug, Default, PartialEq)]
pub struct FSpec { pub fill: char, pub align: i32, pub sign: bool, pub zero: bool, pub width: i64, pub prec: i64, pub ty: char, pub comma: bool, pub alt: bool }

#[derive(Clone, Debug)]
pub struct Expr { pub id: NodeId, pub span: Span, pub kind: ExprKind }
#[derive(Clone, Debug)]
pub enum ExprKind {
    /// 有语法错误，已经报告过
    Error,
    Int(u128, Option<Sym>),
    Float(f64, Option<Sym>),
    Str(Rc<str>),
    FStr(Vec<FPart>),
    Char(char),
    Bool(bool),
    Name(Sym),
    Field(Box<Expr>, Ident),
    Index(Box<Expr>, Vec<Expr>),
    Call(Box<Expr>, Vec<Arg>),
    Binary(BinOp, Box<Expr>, Box<Expr>),
    Unary(UnOp, Box<Expr>),
    And(Box<Expr>, Box<Expr>),
    Or(Box<Expr>, Box<Expr>),
    /// 链式比较：a < b <= c
    Compare(Box<Expr>, Vec<(CmpOp, Span, Expr)>),
    Range(Option<Box<Expr>>, Option<Box<Expr>>, bool),
    Cast(Box<Expr>, TypeExpr),
    Try(Box<Expr>),
    Coalesce(Box<Expr>, Box<Expr>),
    Tuple(Vec<Expr>),
    List(Vec<Expr>),
    MapLit(Vec<(Expr, Expr)>),
    SetLit(Vec<Expr>),
    /// 推导式：kind 决定结果容器
    Comp(CompKind, Vec<CompClause>),
    Lambda(Rc<Lambda>),
    If(Box<IfExpr>),
    Match(Box<MatchExpr>),
    Unsafe(Block),
    Moded(Mode, Box<Expr>),
    /// `*p`：智能指针里的值本身
    Deref(Box<Expr>),
    Return(Option<Box<Expr>>),
    Raise(Box<Expr>),
    /// assert 条件[, 说明]；比较失败时会打印两侧的值
    Assert(Box<Expr>, Option<Box<Expr>>),
    Break,
    Continue,
    TypeLit(TypeExpr),
}
#[derive(Clone, Debug)]
pub enum CompKind { List(Box<Expr>), Set(Box<Expr>), Map(Box<Expr>, Box<Expr>) }
#[derive(Clone, Debug)]
pub enum CompClause { For(Pat, Expr), If(Expr) }

#[derive(Clone, Debug)]
pub struct Lambda { pub own: bool, pub params: Vec<LParam>, pub ret: Option<TypeExpr>, pub body: Block, pub inline: bool }
#[derive(Clone, Debug)]
pub struct LParam { pub mode: Option<Mode>, pub pat: Pat, pub ty: Option<TypeExpr> }

#[derive(Clone, Debug)]
pub struct IfExpr {
    pub cond: Cond,
    pub then: Block,
    pub els: Option<Block>,
    /// 由 `let 模式 = 值 else: …` 展开而来：then 是代码块剩下的部分，else 必须离开
    pub let_else: bool,
}
/// `if let P = e and cond and …`
pub type Cond = Vec<CondPart>;
#[derive(Clone, Debug)]
pub enum CondPart { Expr(Expr), Let(Pat, Expr) }
#[derive(Clone, Debug)]
pub struct MatchExpr { pub scrut: Expr, pub arms: Vec<Arm> }
#[derive(Clone, Debug)]
pub struct Arm { pub pat: Pat, pub guard: Option<Expr>, pub body: Block, pub span: Span }

#[derive(Clone, Debug, Default)]
pub struct Block { pub stmts: Vec<Stmt>, pub span: Span }

#[derive(Clone, Debug)]
pub struct Stmt { pub span: Span, pub kind: StmtKind }
#[derive(Clone, Debug)]
pub enum StmtKind {
    Let { is_var: bool, pat: Pat, ty: Option<TypeExpr>, init: Expr },
    Assign { target: Expr, op: Option<BinOp>, op_id: NodeId, value: Expr },
    /// a, b = b, a
    /// `a, b = b, a`；右边只有一项时，它是一个元组。ids 和目标一一对应，作用同 `op_id`
    MultiAssign { targets: Vec<Expr>, values: Vec<Expr>, ids: Vec<NodeId> },
    Expr(Expr),
    While { cond: Cond, body: Block },
    For { pat: Pat, iter: Expr, body: Block, id: NodeId },
    Pass,
    Error,
}

#[derive(Clone, Debug)]
pub struct Attr { pub name: Ident, pub arg: Option<Rc<str>> }
#[derive(Clone, Debug)]
pub struct GenericParam { pub name: Ident, pub bounds: Vec<TypeExpr> }
#[derive(Clone, Debug)]
pub struct Param { pub mode: Mode, pub name: Ident, pub ty: TypeExpr, pub default: Option<Expr> }
#[derive(Clone, Debug)]
pub struct FnDecl {
    pub name: Ident,
    pub span: Span,
    pub generics: Vec<GenericParam>,
    pub self_param: Option<(Mode, Span)>,
    pub params: Vec<Param>,
    pub ret: Option<TypeExpr>,
    pub body: Option<Block>,
    pub attrs: Vec<Attr>,
    pub is_unsafe: bool,
    pub is_extern: bool,
    /// where 子句：(类型, 约束)
    pub wheres: Vec<(TypeExpr, Vec<TypeExpr>)>,
    pub doc: Option<Rc<str>>,
}
impl FnDecl {
    pub fn has_attr(&self, n: &str) -> bool { self.attrs.iter().any(|a| a.name.name.as_str() == n) }
    /// 属性括号里的文字：`@link("z")` 的 `z`
    pub fn attr(&self, n: &str) -> Option<Rc<str>> { self.attrs.iter().find(|a| a.name.name.as_str() == n).and_then(|a| a.arg.clone()) }
}
#[derive(Clone, Debug)]
pub struct FieldDecl { pub name: Ident, pub ty: TypeExpr, pub default: Option<Expr>, pub doc: Option<Rc<str>> }
#[derive(Clone, Debug)]
pub struct StructDecl { pub name: Ident, pub span: Span, pub generics: Vec<GenericParam>, pub fields: Vec<FieldDecl>, pub methods: Vec<Rc<FnDecl>>, pub attrs: Vec<Attr>, pub doc: Option<Rc<str>> }
#[derive(Clone, Debug)]
pub struct VariantDecl { pub name: Ident, pub fields: Vec<FieldDecl>, pub doc: Option<Rc<str>> }
#[derive(Clone, Debug)]
pub struct EnumDecl { pub name: Ident, pub span: Span, pub generics: Vec<GenericParam>, pub variants: Vec<VariantDecl>, pub methods: Vec<Rc<FnDecl>>, pub attrs: Vec<Attr>, pub doc: Option<Rc<str>> }
#[derive(Clone, Debug)]
pub struct TraitDecl { pub name: Ident, pub span: Span, pub generics: Vec<GenericParam>, pub defaults: Vec<Option<TypeExpr>>, pub supers: Vec<TypeExpr>, pub methods: Vec<Rc<FnDecl>>, pub attrs: Vec<Attr>, pub doc: Option<Rc<str>> }
#[derive(Clone, Debug)]
pub struct ImplDecl { pub span: Span, pub generics: Vec<GenericParam>, pub trait_: Option<TypeExpr>, pub target: TypeExpr, pub methods: Vec<Rc<FnDecl>> }
#[derive(Clone, Debug)]
pub struct ConstDecl { pub name: Ident, pub span: Span, pub ty: Option<TypeExpr>, pub value: Expr, pub doc: Option<Rc<str>> }
#[derive(Clone, Debug)]
pub struct AliasDecl { pub name: Ident, pub span: Span, pub generics: Vec<GenericParam>, pub ty: TypeExpr }
#[derive(Clone, Debug)]
pub struct ImportDecl { pub span: Span, pub path: Vec<Ident>, pub kind: ImportKind }
#[derive(Clone, Debug)]
pub enum ImportKind { Module(Option<Ident>), Names(Vec<(Ident, Option<Ident>)>) }
#[derive(Clone, Debug)]
pub enum Item {
    Fn(Rc<FnDecl>), Struct(Rc<StructDecl>), Enum(Rc<EnumDecl>), Trait(Rc<TraitDecl>), Impl(Rc<ImplDecl>),
    Const(Rc<ConstDecl>), Alias(Rc<AliasDecl>), Import(ImportDecl), Test(Rc<FnDecl>, Rc<str>),
}
#[derive(Clone, Debug, Default)]
pub struct Module { pub items: Vec<Item>, pub script: Block, pub doc: Option<Rc<str>> }

impl Expr {
    /// 去掉 `mut`/`own`/`ref` 前缀
    pub fn strip_mode(&self) -> (Option<Mode>, &Expr) {
        match &self.kind { ExprKind::Moded(m, e) => (Some(*m), e), _ => (None, self) }
    }
}
