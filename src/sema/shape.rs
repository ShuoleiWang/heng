//! 一个类型的值里可能带着什么、放在哪里。借用检查靠它判断借用能不能流到某处。
use super::*;

/// 泛型参数用一位表示；第 63 个以后的共用最后一位
pub fn bit(i: u32) -> u64 { 1 << i.min(63) }

#[derive(Clone, Copy, Default, PartialEq, Eq, Debug)]
pub struct Hold {
    /// 这些泛型参数的值
    pub gens: u64,
    /// 只出现在闭包的参数或返回值里的泛型参数
    pub calls: u64,
    pub refs: bool,
    /// 其中有能用来修改的借用
    pub muts: bool,
    pub fns: bool,
    /// 闭包的参数或返回值里写明了借用、闭包或 `dyn`
    pub call_refs: bool,
    pub dyns: bool,
    /// 其中有只读地借来的 `dyn`。自己拥有的 `dyn` 不带借用（放进去的时候检查），借来的后面却可能是任何东西
    pub views: bool,
}
impl Hold {
    pub fn add(&mut self, o: Hold) {
        self.gens |= o.gens; self.calls |= o.calls; self.refs |= o.refs; self.muts |= o.muts; self.fns |= o.fns; self.call_refs |= o.call_refs; self.dyns |= o.dyns; self.views |= o.views;
    }
    pub fn and(self, o: Hold) -> Hold {
        Hold { gens: self.gens & o.gens, calls: self.calls & o.calls, refs: self.refs && o.refs, muts: self.muts && o.muts, fns: self.fns && o.fns, call_refs: self.call_refs && o.call_refs, dyns: self.dyns && o.dyns, views: self.views && o.views }
    }
    pub fn any(&self) -> bool { self.gens != 0 || self.explicit() }
    /// 除了泛型参数之外还写明了别的
    pub fn explicit(&self) -> bool { self.refs || self.fns || self.dyns }
    /// 出现在闭包的参数或返回值里
    fn called(self) -> Hold { Hold { calls: self.gens | self.calls, call_refs: self.explicit() || self.call_refs, ..Hold::default() } }
}
/// 三种位置：直接放着的；放在"通过只读借用也能换掉"的地方（`Cell`、`Mutex`）或看不见内容的地方（`dyn`）的；
/// 放在可变借用所指的地方、可以往里存的。`mixed` 是 `behind` 里不算 `@view` 类型的：那些类型的方法不会把借用存回自己
#[derive(Clone, Copy, Default, PartialEq, Eq, Debug)]
pub struct Shape {
    pub open: Hold,
    pub closed: Hold,
    pub behind: Hold,
    pub mixed: Hold,
    /// 有 `Cell` 之类放着 `dyn` 或闭包：通过只读借用就能换上新的
    pub refill: bool,
}
impl Shape {
    pub fn add(&mut self, o: Shape) { self.open.add(o.open); self.closed.add(o.closed); self.behind.add(o.behind); self.mixed.add(o.mixed); self.refill |= o.refill; }
    pub fn all(&self) -> Hold { let mut h = self.open; h.add(self.closed); h }
}

impl Program {
    pub fn shape(&self, t: Ty) -> Shape {
        let mut r = Shape::default();
        match t.kind() {
            TyKind::Param(i, _) => r.open.gens = bit(*i),
            TyKind::Ref(m, x) => {
                r = self.shape(*x);
                if *m { r.behind.add(r.open); r.mixed.add(r.open); r.open.muts = true; }
                // 只读借用后面的 `dyn` 换不掉
                else if r.closed.dyns { r.closed.dyns = false; r.open.dyns = true; r.open.views |= matches!(x.kind(), TyKind::Dyn(..)); }
                r.open.refs = true;
            }
            TyKind::Ptr(x) => return self.shape(*x),
            TyKind::Tuple(v) => for x in v { r.add(self.shape(*x)); },
            TyKind::Fn(ps, x) => {
                for t in ps.iter().map(|p| &p.1).chain([x]) { r.open.add(self.shape(*t).all().called()); }
                r.open.fns = true;
            }
            TyKind::Dyn(_, v) => { for x in v { r.open.add(self.shape(*x).all()); } r.closed.dyns = true; }
            TyKind::Adt(a, v) => {
                let s = self.adt(*a).shape;
                let base = |h: Hold| Hold { gens: 0, calls: 0, ..h };
                r = Shape { open: base(s.open), closed: base(s.closed), behind: base(s.behind), mixed: base(s.mixed), refill: s.refill };
                for (i, x) in v.iter().enumerate() {
                    let b = bit(i as u32);
                    let x = self.shape(*x);
                    if s.open.gens & b != 0 { r.add(x); }
                    if s.closed.gens & b != 0 { let h = x.all(); r.closed.add(h); r.refill |= h.dyns || h.fns; }
                    if s.behind.gens & b != 0 { r.behind.add(x.open); }
                    if s.mixed.gens & b != 0 { r.mixed.add(x.open); }
                    if s.open.calls & b != 0 { r.open.add(x.all().called()); }
                    if s.closed.calls & b != 0 { r.closed.add(x.all().called()); }
                }
            }
            _ => {}
        }
        r
    }
    /// 由字段算出类型自己的形状；`lent` = 标着 `@view`，借用藏在裸指针里
    pub(super) fn adt_shape(&self, a: AdtId) -> Shape {
        let d = self.adt(a);
        let mut s = Shape::default();
        for f in d.variants.iter().flat_map(|v| &v.fields) { s.add(self.shape(f.ty)); }
        if d.interior { s.closed.add(s.open); s = Shape { closed: s.closed, refill: s.closed.dyns || s.closed.fns, ..Shape::default() }; }
        if d.lent { if !d.interior { s.behind.add(s.open); } s.open.refs = true; s.open.muts = true; }
        s
    }
    /// 放在 `Cell`、`Mutex` 之类里面的借用：返回写明了这件事的那一层类型
    pub fn caged(&self, t: Ty) -> Option<Ty> {
        let mut r = None;
        t.any(&mut |x| {
            let TyKind::Adt(a, v) = x.kind() else { return false };
            let s = self.adt(*a).shape;
            let hit = v.iter().enumerate().any(|(i, y)| s.closed.gens & bit(i as u32) != 0 && self.shape(*y).all().refs);
            if hit { r = Some(x); }
            hit
        });
        r
    }
}
