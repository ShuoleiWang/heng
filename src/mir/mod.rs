//! 中间表示：以"位置"和"操作数"描述的控制流图。借用检查和析构展开都在这一层做。
pub mod borrowck;
pub mod build;
pub mod drops;
pub mod expr;
pub mod flow;
pub mod pat;

use crate::ast::*;
use crate::base::*;
use crate::sema::*;
use crate::ty::*;
use std::fmt::Write;
use std::rc::Rc;

pub type L = u32;
pub type B = u32;

#[derive(Clone, Copy, PartialEq, Eq, Debug, Hash)]
pub enum Proj { Deref, Field(u32), Variant(u32) }
/// 位置。span 是源码里写出它的地方，只用于报错，不参与比较。
#[derive(Clone, Debug)]
pub struct Place { pub local: L, pub proj: Vec<Proj>, pub span: Span }
impl PartialEq for Place { fn eq(&self, o: &Place) -> bool { self.local == o.local && self.proj == o.proj } }
impl Eq for Place {}
impl Place {
    pub fn local(l: L) -> Place { Place { local: l, proj: vec![], span: Span::default() } }
    pub fn at(mut self, s: Span) -> Place { self.span = s; self }
    pub fn with(&self, p: Proj) -> Place { let mut r = self.clone(); r.proj.push(p); r }
    pub fn deref(&self) -> Place { self.with(Proj::Deref) }
    pub fn field(&self, i: u32) -> Place { self.with(Proj::Field(i)) }
    pub fn variant(&self, v: u32, i: u32) -> Place { self.with(Proj::Variant(v)).field(i) }
    pub fn has_deref(&self) -> bool { self.proj.contains(&Proj::Deref) }
}

#[derive(Clone, Debug)]
pub enum Const {
    /// 整数、bool、char
    Int(i128, Ty),
    Float(f64, Ty),
    Str(Rc<str>),
    /// 字面量的借用（类型 ref str）
    StrRef(Rc<str>),
    Unit,
    /// 函数当作值；bool 表示是 trait 方法
    Fn(FnId, Vec<Ty>, bool),
}
#[derive(Clone, Debug)]
pub enum Operand { Copy(Place), Move(Place), Const(Const), Ref(bool, Place) }
impl Operand {
    pub fn int(v: i64) -> Operand { Operand::Const(Const::Int(v as i128, Ty::int())) }
    pub fn bool(v: bool) -> Operand { Operand::Const(Const::Int(v as i128, Ty::bool())) }
    pub fn unit() -> Operand { Operand::Const(Const::Unit) }
    pub fn place(&self) -> Option<&Place> { match self { Operand::Copy(p) | Operand::Move(p) | Operand::Ref(_, p) => Some(p), _ => None } }
}

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum CastKind {
    /// 带范围检查的数值转换：int(x)
    Checked,
    /// 截断/重新解释：x as T
    Raw,
    /// 具体类型的借用 → dyn 借用
    DynRef,
    /// 具体值 → 堆上的 dyn
    DynBox,
    /// n 个同类型元素的元组的借用 → `ref List[T]`
    ListRef(u32),
}
#[derive(Clone, Debug)]
pub enum Agg { Tuple, Adt(AdtId, u32) }
#[derive(Clone, Debug)]
pub enum Rv {
    Use(Operand),
    Bin(BinOp, Operand, Operand),
    Cmp(CmpOp, Operand, Operand),
    Neg(Operand),
    Not(Operand),
    Cast(CastKind, Operand, Ty),
    Agg(Agg, Vec<Operand>),
    Disc(Place),
    /// 循环计数器加一：已知不会溢出
    Inc(Operand),
    /// 闭包：(本函数内的闭包下标, 捕获值所在的局部变量, 是否拥有捕获)
    Closure(usize, Option<L>, bool),
    /// 惰性求值的全局常量的借用
    ConstRef(ConstId),
}
#[derive(Clone, Debug)]
pub enum FnRef {
    Fn(FnId, Vec<Ty>),
    Trait(FnId, Vec<Ty>),
    /// 闭包值所在的位置
    Value(Place),
}
#[derive(Clone, Debug)]
pub enum SK {
    Assign(Place, Rv),
    Call(Place, FnRef, Vec<Operand>),
    Drop(Place),
    /// 其余部分已被逐个移走或释放：整体视为已移动
    Forget(Place),
    Dead(L),
}
#[derive(Clone, Debug)]
pub struct St { pub kind: SK, pub span: Span }
#[derive(Clone, Debug)]
pub enum Term {
    Goto(B),
    If(Operand, B, B),
    Switch(Operand, Vec<(i128, B)>, B),
    Return,
    Unreachable,
}
#[derive(Clone, Debug)]
pub struct BB { pub st: Vec<St>, pub term: Term, pub span: Span }

#[derive(Clone, Debug)]
pub struct Local {
    pub ty: Ty,
    pub name: Option<Sym>,
    pub span: Span,
    /// 变量是指向实际值的借用（调试器需要多解一层）
    pub alias: bool,
    pub mutable: bool,
    /// 源码里能看到这个变量的范围（调试信息用）
    pub scope: Span,
}
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum BodyKind { Fn, Closure }
pub struct Body {
    pub f: FnId,
    pub kind: BodyKind,
    pub name: String,
    pub span: Span,
    pub locals: Vec<Local>,
    /// 按顺序的参数；闭包的第 0 个是环境
    pub params: Vec<L>,
    /// 每个参数的（约定, 类型）
    pub sig: Vec<(Mode, Ty)>,
    pub ret: Ty,
    pub blocks: Vec<BB>,
    pub closures: Vec<Rc<Body>>,
    pub env: Rc<Vec<GenericDef>>,
    pub track_caller: bool,
    /// 闭包捕获的变量，依次放在环境里
    pub captures: Vec<(Sym, Cap)>,
    /// 只运行一次的闭包：环境的最后一项记着有没有运行过
    pub once: bool,
    /// 接收它的函数只调用一次，写上 `own` 就能拥有捕获的值
    pub could_own: bool,
}
/// 捕获的方式
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Cap {
    Ref,
    /// 带走，留在环境里
    Val,
    /// 带走，开始运行时搬进闭包自己的局部变量
    Own,
}

impl Body {
    pub fn place_ty(&self, p: &Program, pl: &Place) -> Ty { proj_ty(p, self.locals[pl.local as usize].ty, &pl.proj) }
}
pub fn proj_ty(p: &Program, mut t: Ty, proj: &[Proj]) -> Ty {
    let mut variant = 0;
    for x in proj {
        match x {
            Proj::Deref => match t.kind() { TyKind::Ref(_, i) => t = *i, _ => return Ty::error() },
            Proj::Variant(v) => { variant = *v; continue; }
            Proj::Field(i) => match p.field_tys(t, variant).get(*i as usize) { Some(x) => t = *x, None => return Ty::error() },
        }
        variant = 0;
    }
    t
}
pub fn succs(t: &Term) -> Vec<B> {
    match t {
        Term::Goto(b) => vec![*b],
        Term::If(_, a, b) => vec![*a, *b],
        Term::Switch(_, v, d) => v.iter().map(|x| x.1).chain([*d]).collect(),
        Term::Return | Term::Unreachable => vec![],
    }
}
impl SK {
    /// 语句里的全部操作数（按求值顺序）
    pub fn operands(&self) -> Vec<&Operand> {
        match self {
            SK::Assign(_, r) => r.operands(),
            SK::Call(_, _, v) => v.iter().collect(),
            _ => vec![],
        }
    }
    pub fn dest(&self) -> Option<&Place> { match self { SK::Assign(d, _) | SK::Call(d, _, _) => Some(d), _ => None } }
}
impl Rv {
    pub fn operands(&self) -> Vec<&Operand> {
        match self {
            Rv::Use(a) | Rv::Neg(a) | Rv::Not(a) | Rv::Cast(_, a, _) | Rv::Inc(a) => vec![a],
            Rv::Bin(_, a, b) | Rv::Cmp(_, a, b) => vec![a, b],
            Rv::Agg(_, v) => v.iter().collect(),
            Rv::Disc(_) | Rv::Closure(..) | Rv::ConstRef(_) => vec![],
        }
    }
}
/// 逆后序
pub fn rpo(blocks: &[BB]) -> Vec<B> {
    let mut seen = vec![false; blocks.len()];
    let mut out = vec![];
    let mut stack = vec![(0u32, 0usize)];
    if blocks.is_empty() { return out; }
    seen[0] = true;
    while let Some((b, i)) = stack.pop() {
        let s = succs(&blocks[b as usize].term);
        if i < s.len() {
            stack.push((b, i + 1));
            if !seen[s[i] as usize] { seen[s[i] as usize] = true; stack.push((s[i], 0)); }
        } else { out.push(b); }
    }
    out.reverse();
    out
}

// ---------------------------------------------------------------- 供调试编译器用的文本形式

impl Body {
    pub fn dump(&self, p: &Program) -> String {
        let mut s = String::new();
        let _ = writeln!(s, "fn {}({}) -> {}:", self.name, self.params.iter().map(|l| format!("_{}: {}", l, p.show(self.locals[*l as usize].ty))).collect::<Vec<_>>().join(", "), p.show(self.ret));
        for (i, l) in self.locals.iter().enumerate() { let _ = writeln!(s, "  let _{}: {}{}", i, p.show(l.ty), l.name.map_or(String::new(), |n| format!("  // {}{}", n, if l.alias { " (alias)" } else { "" }))); }
        for (i, b) in self.blocks.iter().enumerate() {
            let _ = writeln!(s, "  bb{}:", i);
            for st in &b.st { let _ = writeln!(s, "    {}", show_st(p, &st.kind)); }
            let _ = writeln!(s, "    {}", match &b.term {
                Term::Goto(b) => format!("goto bb{}", b),
                Term::If(c, a, b) => format!("if {} then bb{} else bb{}", show_op(p, c), a, b),
                Term::Switch(c, v, d) => format!("switch {} [{}] else bb{}", show_op(p, c), v.iter().map(|(k, b)| format!("{}: bb{}", k, b)).collect::<Vec<_>>().join(", "), d),
                Term::Return => "return".into(),
                Term::Unreachable => "unreachable".into(),
            });
        }
        for c in &self.closures { s.push_str(&c.dump(p)); }
        s
    }
}
pub fn show_place(p: &Place) -> String {
    let mut s = format!("_{}", p.local);
    for x in &p.proj { match x { Proj::Deref => s = format!("(*{})", s), Proj::Field(i) => { let _ = write!(s, ".{}", i); } Proj::Variant(v) => s = format!("({} as #{})", s, v) } }
    s
}
pub fn show_op(p: &Program, o: &Operand) -> String {
    match o {
        Operand::Copy(x) => show_place(x),
        Operand::Move(x) => format!("move {}", show_place(x)),
        Operand::Ref(m, x) => format!("&{}{}", if *m { "mut " } else { "" }, show_place(x)),
        Operand::Const(c) => match c { Const::Int(v, t) => format!("{}:{}", v, p.show(*t)), Const::Float(v, _) => format!("{:?}", v), Const::Str(s) => format!("{:?}", s), Const::StrRef(s) => format!("&{:?}", s), Const::Unit => "()".into(), Const::Fn(f, s, _) => format!("{}{:?}", p.fn_path(*f), s.iter().map(|t| p.show(*t)).collect::<Vec<_>>()) },
    }
}
fn show_st(p: &Program, k: &SK) -> String {
    let ops = |v: &[Operand]| v.iter().map(|o| show_op(p, o)).collect::<Vec<_>>().join(", ");
    match k {
        SK::Assign(d, r) => format!("{} = {}", show_place(d), match r {
            Rv::Use(o) => show_op(p, o),
            Rv::Bin(o, a, b) => format!("{} {} {}", show_op(p, a), o.text(), show_op(p, b)),
            Rv::Cmp(o, a, b) => format!("{} {} {}", show_op(p, a), o.text(), show_op(p, b)),
            Rv::Neg(a) => format!("-{}", show_op(p, a)),
            Rv::Not(a) => format!("not {}", show_op(p, a)),
            Rv::Cast(k, a, t) => format!("{} as({:?}) {}", show_op(p, a), k, p.show(*t)),
            Rv::Agg(Agg::Tuple, v) => format!("({})", ops(v)),
            Rv::Agg(Agg::Adt(a, i), v) => format!("{}#{}({})", p.adt(*a).name, i, ops(v)),
            Rv::Disc(x) => format!("disc({})", show_place(x)),
            Rv::Inc(x) => format!("{} + 1", show_op(p, x)),
            Rv::Closure(i, e, own) => format!("closure#{}({:?}, own={})", i, e, own),
            Rv::ConstRef(c) => format!("&const {}", p.consts[c.i()].name),
        }),
        SK::Call(d, f, a) => format!("{} = {}({})", show_place(d), match f { FnRef::Fn(f, s) | FnRef::Trait(f, s) => format!("{}[{}]", p.fn_path(*f), s.iter().map(|t| p.show(*t)).collect::<Vec<_>>().join(", ")), FnRef::Value(x) => format!("call {}", show_place(x)) }, ops(a)),
        SK::Drop(x) => format!("drop {}", show_place(x)),
        SK::Forget(x) => format!("forget {}", show_place(x)),
        SK::Dead(l) => format!("dead _{}", l),
    }
}
