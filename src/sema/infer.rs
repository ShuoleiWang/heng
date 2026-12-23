//! 类型推断变量、合一与 trait 求解。
use super::*;
use crate::tr;

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Var { Any, Int, Float, Bound(Ty) }

pub enum Solved { Yes(Source), No, Maybe }
#[derive(Clone, Debug)]
pub enum Source { Env, Builtin, Dyn, Impl(ImplId, Vec<Ty>) }

pub struct Infer<'p> {
    pub p: &'p Program,
    vars: Vec<Var>,
    undo: Vec<(u32, Var)>,
    /// 当前函数的泛型参数及约束
    pub env: Rc<Vec<GenericDef>>,
    env_bounds: Vec<TraitRef>,
}

impl<'p> Infer<'p> {
    pub fn new(p: &'p Program, env: Vec<GenericDef>) -> Infer<'p> {
        let mut env_bounds = vec![];
        fn add(p: &Program, b: &TraitRef, out: &mut Vec<TraitRef>) {
            if out.contains(b) { return; }
            out.push(b.clone());
            for s in &p.tr(b.id).supers { add(p, &s.subst(&b.args), out); }
        }
        for g in &env { for b in &g.bounds { add(p, b, &mut env_bounds); } }
        Infer { p, vars: vec![], undo: vec![], env: Rc::new(env), env_bounds }
    }
    pub fn env_bounds(&self) -> &[TraitRef] { &self.env_bounds }
    pub fn fresh_kind(&mut self, k: Var) -> Ty { self.vars.push(k); Ty::new(TyKind::Infer(self.vars.len() as u32 - 1)) }
    pub fn fresh(&mut self) -> Ty { self.fresh_kind(Var::Any) }
    pub fn instantiate(&mut self, n: usize) -> Vec<Ty> { (0..n).map(|_| self.fresh()).collect() }
    pub fn var_kind(&self, t: Ty) -> Option<Var> { if let TyKind::Infer(v) = self.shallow(t).kind() { Some(self.vars[*v as usize]) } else { None } }

    pub fn shallow(&self, mut t: Ty) -> Ty {
        while let TyKind::Infer(v) = t.kind() { match self.vars[*v as usize] { Var::Bound(b) => t = b, _ => break } }
        t
    }
    pub fn zonk(&self, t: Ty) -> Ty {
        if !t.has_infer() { return t; }
        t.fold(&mut |t| { let s = self.shallow(t); if s != t && s.has_infer() { self.zonk(s) } else { s } })
    }
    pub fn snapshot(&self) -> usize { self.undo.len() }
    pub fn rollback(&mut self, s: usize) { while self.undo.len() > s { let (v, old) = self.undo.pop().unwrap(); self.vars[v as usize] = old; } }
    fn bind(&mut self, v: u32, t: Ty) { self.undo.push((v, self.vars[v as usize])); self.vars[v as usize] = Var::Bound(t); }

    pub fn unify(&mut self, a: Ty, b: Ty) -> bool {
        let s = self.snapshot();
        if self.unify_inner(a, b) { true } else { self.rollback(s); false }
    }
    fn unify_inner(&mut self, a: Ty, b: Ty) -> bool {
        let (a, b) = (self.shallow(a), self.shallow(b));
        if a == b { return true; }
        match (a.kind(), b.kind()) {
            (TyKind::Error, TyKind::Infer(v)) => { self.bind(*v, a); true }
            (TyKind::Infer(v), TyKind::Error) => { self.bind(*v, b); true }
            (TyKind::Error, _) | (_, TyKind::Error) => true,
            (TyKind::Infer(x), TyKind::Infer(y)) => {
                match (self.vars[*x as usize], self.vars[*y as usize]) {
                    (Var::Any, _) => self.bind(*x, b),
                    (_, Var::Any) => self.bind(*y, a),
                    // 整数字面量遇到浮点变量：变成浮点
                    (Var::Int, Var::Float) => self.bind(*x, b),
                    _ => self.bind(*y, a),
                }
                true
            }
            (TyKind::Infer(x), _) => self.bind_checked(*x, b),
            (_, TyKind::Infer(y)) => self.bind_checked(*y, a),
            (TyKind::Adt(i, v), TyKind::Adt(j, w)) => i == j && v.len() == w.len() && v.iter().zip(w).all(|(x, y)| self.unify_inner(*x, *y)),
            (TyKind::Tuple(v), TyKind::Tuple(w)) => v.len() == w.len() && v.iter().zip(w).all(|(x, y)| self.unify_inner(*x, *y)),
            (TyKind::Dyn(i, v), TyKind::Dyn(j, w)) => i == j && v.iter().zip(w).all(|(x, y)| self.unify_inner(*x, *y)),
            (TyKind::Fn(p, r), TyKind::Fn(q, s)) => p.len() == q.len() && p.iter().zip(q).all(|(x, y)| x.0 == y.0 && self.unify_inner(x.1, y.1)) && self.unify_inner(*r, *s),
            (TyKind::Ref(m, x), TyKind::Ref(n, y)) => m == n && self.unify_inner(*x, *y),
            (TyKind::Ptr(x), TyKind::Ptr(y)) => self.unify_inner(*x, *y),
            _ => false,
        }
    }
    fn bind_checked(&mut self, v: u32, t: Ty) -> bool {
        match self.vars[v as usize] {
            Var::Int if !(t.is_int() || t.is_float()) => return false,
            Var::Float if !t.is_float() => return false,
            _ => {}
        }
        // occurs check
        let me = Ty::new(TyKind::Infer(v));
        if t.has_infer() && self.zonk(t).any(&mut |x| x == me) { return false; }
        self.bind(v, t);
        true
    }
    pub fn unify_all(&mut self, a: &[Ty], b: &[Ty]) -> bool {
        let s = self.snapshot();
        if a.len() == b.len() && a.iter().zip(b).all(|(x, y)| self.unify_inner(*x, *y)) { true } else { self.rollback(s); false }
    }
    /// 把尚未确定的字面量变量落到默认类型
    pub fn default_literals(&mut self) {
        for i in 0..self.vars.len() {
            match self.vars[i] { Var::Int => self.vars[i] = Var::Bound(Ty::int()), Var::Float => self.vars[i] = Var::Bound(Ty::float()), _ => {} }
        }
    }
    /// 需要立即知道具体类型时（方法调用的接收者等）
    pub fn force(&mut self, t: Ty) -> Ty {
        let t = self.shallow(t);
        if let TyKind::Infer(v) = t.kind() {
            match self.vars[*v as usize] { Var::Int => { self.bind(*v, Ty::int()); return Ty::int(); } Var::Float => { self.bind(*v, Ty::float()); return Ty::float(); } _ => {} }
        }
        t
    }

    pub fn is_plain(&self, t: Ty) -> bool {
        let t = self.zonk(t);
        if let Some(Var::Int | Var::Float) = self.var_kind(t) { return true; }
        // 把未定的字面量变量当作标量
        let t = t.fold(&mut |x| match self.var_kind(x) { Some(Var::Int) => Ty::int(), Some(Var::Float) => Ty::float(), _ => x });
        self.p.is_plain(t, &self.env)
    }

    pub fn implements(&mut self, trait_: &str, t: Ty) -> bool {
        let id = self.p.lang_trait(trait_);
        let s = self.snapshot();
        let mut args = vec![t];
        for d in &self.p.tr(id).defaults { args.push(d.map_or(Ty::error(), |d| d.subst(&[t]))); }
        let r = matches!(self.solve(&TraitRef { id, args }), Solved::Yes(_));
        self.rollback(s);
        r
    }
    /// 是不是 `Send`（false）、`Share`（true）
    fn threads(&self, id: TraitId) -> Option<bool> { if self.p.lang.traits.get("Send") == Some(&id) { Some(false) } else if self.p.lang.traits.get("Share") == Some(&id) { Some(true) } else { None } }
    /// 能否安全地用在另一个线程里；lent = 那个线程先结束，所以可以带着借用。
    /// Some(None) = 可以；Some(Some(t)) = 不行，t 是罪魁祸首；None = 类型未定
    /// `fixed`：全局常量。`dyn` 仍要求 `Send`；不在 `Mutex` 之类里面的闭包换不掉，另外检查它的初值
    fn send(&self, t: Ty, lent: bool, fixed: bool, seen: &mut Vec<Ty>) -> Option<Option<Ty>> {
        let safe = |id: TraitId| ["Send", "Share"][..1 + (lent && !fixed) as usize].iter().any(|n| self.p.lang.traits.get(*n).map_or(false, |x| *x == id || self.p.supers_contain(id, *x)));
        let t = self.zonk(t);
        let parts = match t.kind() {
            TyKind::Infer(_) => return if matches!(self.var_kind(t), Some(Var::Int | Var::Float)) { Some(None) } else { None },
            TyKind::Param(..) => return Some(if self.env_bounds.iter().any(|b| b.args[0] == t && safe(b.id)) { None } else { Some(t) }),
            TyKind::Ref(_, x) if lent => vec![*x],
            TyKind::Fn(..) if fixed => return Some(None),
            TyKind::Ref(..) | TyKind::Fn(..) => return Some(Some(t)),
            TyKind::Dyn(tr, _) => return Some(if safe(*tr) { None } else { Some(t) }),
            TyKind::Adt(a, args) => {
                let d = self.p.adt(*a);
                if d.single_thread || d.is_view && !lent { return Some(Some(t)); }
                if seen.contains(&t) { return Some(None); }
                seen.push(t);
                if d.interior && fixed { for x in args { match self.send(*x, false, false, seen) { Some(None) => {} r => return r } } }
                d.variants.iter().flat_map(|v| v.fields.iter().map(|f| f.ty.subst(args))).collect()
            }
            TyKind::Tuple(v) => v.clone(),
            TyKind::Ptr(i) => vec![*i],
            _ => vec![],
        };
        for x in parts { match self.send(x, lent, fixed, seen) { Some(None) => {} r => return r } }
        Some(None)
    }
    /// 全局常量能被所有线程看到：返回类型里不能这样用的部分
    pub fn unshared(&self, t: Ty) -> Option<Ty> { self.send(t, true, true, &mut vec![]).flatten() }
    pub fn solve(&mut self, tr: &TraitRef) -> Solved { self.solve_at(tr, 0) }
    fn solve_at(&mut self, tr: &TraitRef, depth: usize) -> Solved {
        if depth > 24 { return Solved::No; }
        let me = self.shallow(tr.args[0]);
        match me.kind() {
            TyKind::Error | TyKind::Never => return Solved::Yes(Source::Builtin),
            // `[0] * 6`：字面量的宽度还没定，但任何一种整数（小数）都满足这些基本特征
            TyKind::Infer(_) if depth > 0 && matches!(self.var_kind(me), Some(Var::Int | Var::Float))
                && ["Show", "Eq", "Ord", "Hash", "Copy", "Plain", "Number", "Send", "Share"].iter().any(|n| self.p.lang.traits.get(*n) == Some(&tr.id)) => return Solved::Yes(Source::Builtin),
            TyKind::Infer(_) => return Solved::Maybe,
            _ => {}
        }
        let p = self.p;
        if p.lang.traits.get("Plain") == Some(&tr.id) {
            return if self.is_plain(me) { Solved::Yes(Source::Builtin) } else { Solved::No };
        }
        if let Some(lent) = self.threads(tr.id) { return self.send(me, lent, false, &mut vec![]).map_or(Solved::Maybe, |r| if r.is_none() { Solved::Yes(Source::Builtin) } else { Solved::No }); }
        for i in 0..self.env_bounds.len() {
            if self.env_bounds[i].id == tr.id {
                let b = self.env_bounds[i].clone();
                if self.unify_all(&b.args, &tr.args) { return Solved::Yes(Source::Env); }
            }
        }
        if let TyKind::Dyn(d, args) = me.kind() {
            let mut full = vec![me];
            full.extend(args.iter().copied());
            let mut all = vec![];
            fn supers(p: &Program, b: TraitRef, out: &mut Vec<TraitRef>) { for s in &p.tr(b.id).supers { supers(p, s.subst(&b.args), out); } out.push(b); }
            supers(p, TraitRef { id: *d, args: full }, &mut all);
            for b in all { if b.id == tr.id && self.unify_all(&b.args, &tr.args) { return Solved::Yes(Source::Dyn); } }
        }
        let head = Head::of(me);
        let empty = vec![];
        let cands = p.trait_impls.get(&tr.id).unwrap_or(&empty);
        let mut found: Option<ImplId> = None;
        let mut multi = false;
        // 一个迭代器只有一种元素类型：标准库的几个实现都适用时，用最先写的那个
        let first = p.lang.traits.get("Iterator") == Some(&tr.id);
        for &id in cands {
            let im = p.imp(id);
            if im.dead { continue; }
            if let (Some(a), Some(b)) = (head, Head::of(im.self_ty)) { if a != b { continue; } }
            let s = self.snapshot();
            let ok = self.try_impl(id, tr, depth).map(|r| r.1);
            self.rollback(s);
            let Some(sure) = ok else { continue };
            if first && sure { found = Some(id); multi = false; break; }
            if found.is_some() { multi = true; if !first { break; } }
            found = Some(id);
        }
        if multi { return Solved::Maybe; }
        let Some(id) = found else { return Solved::No };
        match self.try_impl(id, tr, depth) { Some((substs, true)) => Solved::Yes(Source::Impl(id, substs)), Some((_, false)) => Solved::Maybe, None => Solved::No }
    }
    /// 返回 (impl 泛型实参, 所有嵌套约束是否都已确定)
    fn try_impl(&mut self, id: ImplId, tr: &TraitRef, depth: usize) -> Option<(Vec<Ty>, bool)> {
        let im = self.p.imp(id);
        let substs = self.instantiate(im.generics.len());
        let head: Vec<Ty> = im.trait_ref.as_ref().unwrap().args.iter().map(|t| t.subst(&substs)).collect();
        if !self.unify_all(&head, &tr.args) { return None; }
        let mut sure = true;
        for g in &im.generics {
            for b in &g.bounds {
                match self.solve_at(&b.subst(&substs), depth + 1) { Solved::Yes(_) => {} Solved::No => return None, Solved::Maybe => sure = false }
            }
        }
        Some((substs, sure))
    }
    /// trait 不满足时，解释是哪一层不满足
    pub fn explain(&mut self, tr: &TraitRef) -> Option<String> {
        let me = self.zonk(tr.args[0]);
        let p = self.p;
        let tn = p.tr(tr.id).name;
        let n = p.show(me);
        if let Some(lent) = self.threads(tr.id) {
            let bad = self.send(me, lent, false, &mut vec![]).flatten()?;
            let b = p.show(bad);
            return Some(match bad.kind() {
                TyKind::Param(..) => tr!("add a bound to the generic parameter: `{b}: {tn}`", "给泛型参数加上约束：`{b}: {tn}`"),
                TyKind::Dyn(..) => tr!("`{b}` may contain anything; make `{tn}` a parent of the trait: `trait Name({tn})`", "`{b}` 里可能是任何东西；让特征继承 `{tn}`：`trait 名字({tn})`"),
                TyKind::Fn(..) => tr!("a stored function may have captured anything, so it stays on its own thread", "存起来的函数可能捕获了任何东西，只能留在原来的线程里"),
                TyKind::Ref(..) => tr!("`{b}` is a borrow, and the value may be gone before the thread ends", "`{b}` 是借用，线程结束之前原来的值可能已经消失"),
                TyKind::Adt(a, _) if p.adt(*a).is_view => tr!("`{b}` contains borrows, and the values may be gone before the thread ends", "`{b}` 里有借用，线程结束之前原来的值可能已经消失"),
                _ => tr!("`{b}` can only be used by one thread; use `Mutex` or an atomic to share changing data", "`{b}` 只能在一个线程里使用；要在线程间共享会变化的数据，请用 `Mutex` 或原子类型"),
            });
        }
        if let TyKind::Fn(..) = me.kind() { return Some(tr!("functions do not implement `{tn}`", "函数类型没有实现 `{tn}`")); }
        if let TyKind::Param(_, name) = me.kind() { return Some(tr!("add a bound to the generic parameter: `{name}: {tn}`", "给泛型参数加上约束：`{name}: {tn}`")); }
        for id in p.trait_impls.get(&tr.id).into_iter().flatten() {
            let im = p.imp(*id);
            if Head::of(im.self_ty) != Head::of(me) || im.dead { continue; }
            let s = self.snapshot();
            let substs = self.instantiate(im.generics.len());
            let head: Vec<Ty> = im.trait_ref.as_ref().unwrap().args.iter().map(|t| t.subst(&substs)).collect();
            if self.unify_all(&head, &tr.args) {
                for g in &im.generics { for b in &g.bounds {
                    let b = b.subst(&substs);
                    if let Solved::No = self.solve(&b) {
                        let inner = p.show(self.zonk(b.args[0]));
                        let bn = p.show_trait(&b);
                        let deeper = self.explain(&b);
                        self.rollback(s);
                        let base = tr!("`{n}` needs `{inner}` to implement `{bn}`", "`{n}` 要求 `{inner}` 实现 `{bn}`");
                        return Some(match deeper { Some(d) => format!("{}; {}", base, d), None => base });
                    }
                } }
            }
            self.rollback(s);
        }
        // 只有能自动派生的 trait 才与字段有关
        let derived = matches!(tn.as_str(), "Show" | "Eq" | "Ord" | "Hash" | "Copy") && p.lang.traits.get(tn.as_str()) == Some(&tr.id);
        if let (TyKind::Adt(a, args), true) = (me.kind(), derived) {
            let d = p.adt(*a);
            for v in &d.variants { for f in &v.fields {
                let ft = f.ty.subst(args);
                if !self.implements(&tn, ft) {
                    let (fname, ft) = (f.name, p.show(self.zonk(ft)));
                    return Some(tr!("`{tn}` cannot be derived for `{n}` because field `{fname}: {ft}` does not implement it", "`{n}` 不能自动派生 `{tn}`，因为字段 `{fname}: {ft}` 没有实现它"));
                }
            } }
        }
        None
    }
}
