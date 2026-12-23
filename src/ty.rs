//! 类型表示：驻留的不可变节点，按指针比较。
use crate::ast::Mode;
use crate::base::*;
use std::cell::RefCell;
use std::hash::{Hash, Hasher};

macro_rules! ids { ($($n:ident),*) => { $(#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug, PartialOrd, Ord)] pub struct $n(pub u32);
    impl $n { #[inline] pub fn i(self) -> usize { self.0 as usize } })* } }
ids!(AdtId, TraitId, ImplId, FnId, ConstId, ModId, AliasId, VarId);

#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub enum IntTy { I8, I16, I32, I64, U8, U16, U32, U64 }
impl IntTy {
    pub const ALL: [IntTy; 8] = [IntTy::I8, IntTy::I16, IntTy::I32, IntTy::I64, IntTy::U8, IntTy::U16, IntTy::U32, IntTy::U64];
    pub fn bits(self) -> u32 { match self { IntTy::I8 | IntTy::U8 => 8, IntTy::I16 | IntTy::U16 => 16, IntTy::I32 | IntTy::U32 => 32, _ => 64 } }
    pub fn signed(self) -> bool { matches!(self, IntTy::I8 | IntTy::I16 | IntTy::I32 | IntTy::I64) }
    pub fn name(self) -> &'static str {
        match self { IntTy::I8 => "i8", IntTy::I16 => "i16", IntTy::I32 => "i32", IntTy::I64 => "int", IntTy::U8 => "u8", IntTy::U16 => "u16", IntTy::U32 => "u32", IntTy::U64 => "u64" }
    }
    pub fn max(self) -> i128 { if self.signed() { (1i128 << (self.bits() - 1)) - 1 } else { (1i128 << self.bits()) - 1 } }
    pub fn min(self) -> i128 { if self.signed() { -(1i128 << (self.bits() - 1)) } else { 0 } }
}

#[derive(PartialEq, Eq, Hash, Debug, Clone)]
pub enum TyKind {
    Int(IntTy),
    Float(u8),
    Bool,
    Char,
    Never,
    Adt(AdtId, Vec<Ty>),
    Tuple(Vec<Ty>),
    Fn(Vec<(Mode, Ty)>, Ty),
    Ref(bool, Ty),
    Ptr(Ty),
    Param(u32, Sym),
    Dyn(TraitId, Vec<Ty>),
    Infer(u32),
    Error,
}

#[derive(Clone, Copy)]
pub struct Ty(&'static TyKind);
impl PartialEq for Ty { fn eq(&self, o: &Ty) -> bool { std::ptr::eq(self.0, o.0) } }
impl Eq for Ty {}
impl Hash for Ty { fn hash<H: Hasher>(&self, h: &mut H) { (self.0 as *const TyKind as usize).hash(h) } }
impl std::ops::Deref for Ty { type Target = TyKind; fn deref(&self) -> &TyKind { self.0 } }
impl std::fmt::Debug for Ty { fn fmt(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result { write!(f, "{:?}", self.0) } }

thread_local! { static TYS: RefCell<Set<&'static TyKind>> = RefCell::new(Set::default()); }

macro_rules! prim { ($($f:ident = $k:expr;)*) => { $(pub fn $f() -> Ty { thread_local! { static T: Ty = Ty::new($k); } T.with(|t| *t) })* } }
impl Ty {
    pub fn new(k: TyKind) -> Ty {
        TYS.with(|s| {
            let mut s = s.borrow_mut();
            if let Some(&t) = s.get(&k) { return Ty(t); }
            let l: &'static TyKind = Box::leak(Box::new(k));
            s.insert(l);
            Ty(l)
        })
    }
    prim! {
        int = TyKind::Int(IntTy::I64); u8 = TyKind::Int(IntTy::U8); float = TyKind::Float(64); bool = TyKind::Bool; char = TyKind::Char;
        never = TyKind::Never; unit = TyKind::Tuple(vec![]); error = TyKind::Error;
    }
    pub fn kind(&self) -> &'static TyKind { self.0 }
    pub fn int_ty(t: IntTy) -> Ty { Ty::new(TyKind::Int(t)) }
    pub fn adt(a: AdtId, args: Vec<Ty>) -> Ty { Ty::new(TyKind::Adt(a, args)) }
    pub fn tuple(v: Vec<Ty>) -> Ty { Ty::new(TyKind::Tuple(v)) }
    pub fn mk_ref(m: bool, t: Ty) -> Ty { Ty::new(TyKind::Ref(m, t)) }
    pub fn ptr(t: Ty) -> Ty { Ty::new(TyKind::Ptr(t)) }
    pub fn func(p: Vec<(Mode, Ty)>, r: Ty) -> Ty { Ty::new(TyKind::Fn(p, r)) }
    pub fn is_unit(&self) -> bool { matches!(self.kind(), TyKind::Tuple(v) if v.is_empty()) }
    pub fn is_never(&self) -> bool { matches!(self.kind(), TyKind::Never) }
    pub fn is_error(&self) -> bool { matches!(self.kind(), TyKind::Error) }
    pub fn is_int(&self) -> bool { matches!(self.kind(), TyKind::Int(_)) }
    pub fn is_float(&self) -> bool { matches!(self.kind(), TyKind::Float(_)) }
    pub fn as_int(&self) -> Option<IntTy> { if let TyKind::Int(i) = self.kind() { Some(*i) } else { None } }
    /// 按值传递也不亏的标量
    pub fn is_scalar(&self) -> bool { matches!(self.kind(), TyKind::Int(_) | TyKind::Float(_) | TyKind::Bool | TyKind::Char | TyKind::Ptr(_) | TyKind::Ref(false, _)) || self.is_unit() }

    /// 自底向上重写
    pub fn fold(self, f: &mut dyn FnMut(Ty) -> Ty) -> Ty {
        let t = match self.kind() {
            TyKind::Adt(a, v) if !v.is_empty() => Ty::adt(*a, v.iter().map(|t| t.fold(f)).collect()),
            TyKind::Tuple(v) if !v.is_empty() => Ty::tuple(v.iter().map(|t| t.fold(f)).collect()),
            TyKind::Fn(p, r) => Ty::func(p.iter().map(|(m, t)| (*m, t.fold(f))).collect(), r.fold(f)),
            TyKind::Ref(m, t) => Ty::mk_ref(*m, t.fold(f)),
            TyKind::Ptr(t) => Ty::ptr(t.fold(f)),
            TyKind::Dyn(d, v) if !v.is_empty() => Ty::new(TyKind::Dyn(*d, v.iter().map(|t| t.fold(f)).collect())),
            _ => self,
        };
        f(t)
    }
    pub fn any(self, f: &mut dyn FnMut(Ty) -> bool) -> bool {
        if f(self) { return true; }
        match self.kind() {
            TyKind::Adt(_, v) | TyKind::Tuple(v) | TyKind::Dyn(_, v) => v.iter().any(|t| t.any(f)),
            TyKind::Fn(p, r) => p.iter().any(|(_, t)| t.any(f)) || r.any(f),
            TyKind::Ref(_, t) | TyKind::Ptr(t) => t.any(f),
            _ => false,
        }
    }
    pub fn has_param(self) -> bool { self.any(&mut |t| matches!(t.kind(), TyKind::Param(..))) }
    pub fn has_infer(self) -> bool { self.any(&mut |t| matches!(t.kind(), TyKind::Infer(_))) }
    pub fn has_error(self) -> bool { self.any(&mut |t| t.is_error()) }
    /// 用实参替换泛型参数
    pub fn subst(self, s: &[Ty]) -> Ty {
        if s.is_empty() || !self.has_param() { return self; }
        self.fold(&mut |t| if let TyKind::Param(i, _) = t.kind() { s.get(*i as usize).copied().unwrap_or(t) } else { t })
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct TraitRef { pub id: TraitId, pub args: Vec<Ty> }
impl TraitRef {
    pub fn subst(&self, s: &[Ty]) -> TraitRef { TraitRef { id: self.id, args: self.args.iter().map(|t| t.subst(s)).collect() } }
}
