//! AST → MIR（二）：表达式。三个入口：
//! `place` 求出位置（只借用），`value` 得到拥有的值，`into` 直接写进目标。
use super::build::*;
use super::*;
use crate::sema::infer::Infer;

/// 分支表达式的尾部
enum Tail<'a> { Expr(&'a Expr), Block(&'a Block) }

impl<'p> Bx<'p> {
    // ------------------------------------------------------------ 类型
    pub(super) fn ty(&self, e: &Expr) -> Ty { self.info.types.get(&e.id).copied().unwrap_or(Ty::unit()) }
    pub(super) fn raw_ty(&self, e: &Expr) -> Ty { self.info.derefs.get(&e.id).into_iter().flatten().rev().fold(self.ty(e), |t, m| Ty::mk_ref(*m, t)) }
    fn adjs(&self, e: &Expr) -> usize { self.info.adjusts.get(&e.id).map_or(0, |v| v.len()) }
    fn adj_ty(&self, e: &Expr, n: usize) -> Ty {
        if n == 0 { return self.ty(e); }
        match &self.info.adjusts[&e.id][n - 1] { Adjust::Deref(_, _, _, t) | Adjust::WrapSome(t) | Adjust::WrapOk(t) | Adjust::ToFloat(t) | Adjust::Copied(t) | Adjust::Done(t) | Adjust::DynRef(_, t) => *t, Adjust::AutoRef(m, t) => Ty::mk_ref(*m, *t) }
    }
    /// 所有隐式转换之后的类型
    pub(super) fn fty(&self, e: &Expr) -> Ty { self.adj_ty(e, self.adjs(e)) }
    fn simple_const(&self, c: ConstId) -> bool {
        fn simple(e: &Expr) -> bool {
            match &e.kind {
                ExprKind::Int(..) | ExprKind::Float(..) | ExprKind::Str(_) | ExprKind::Char(_) | ExprKind::Bool(_) | ExprKind::Name(_) => true,
                ExprKind::Field(b, _) | ExprKind::Unary(_, b) | ExprKind::Cast(b, _) => simple(b),
                ExprKind::Binary(_, a, b) | ExprKind::And(a, b) | ExprKind::Or(a, b) => simple(a) && simple(b),
                ExprKind::Tuple(v) => v.iter().all(simple),
                ExprKind::Call(f, a) => matches!(&f.kind, ExprKind::Name(n) if n.chars().next().map_or(false, |c| c.is_uppercase()) || matches!(n.as_str(), "int" | "float" | "u8" | "u64" | "u32" | "i32")) && a.iter().all(|a| simple(&a.value)),
                _ => false,
            }
        }
        simple(&self.p.consts[c.i()].decl.value)
    }
    /// 位置的根是否稳定（不是本语句的临时值）
    fn stable(&self, e: &Expr) -> bool {
        if self.info.derefs.contains_key(&e.id) { return true; }
        match &e.kind {
            ExprKind::Name(_) => matches!(self.info.res.get(&e.id), Some(Res::Local(_))),
            ExprKind::Field(b, _) => self.info.fields.contains_key(&e.id) && (self.stable(b) || self.adjs(b) > 0),
            ExprKind::Moded(_, b) | ExprKind::Deref(b) => self.stable(b),
            _ => false,
        }
    }
    /// 表达式指的是已有的位置，而不是新产生的值
    pub(super) fn is_place(&self, e: &Expr) -> bool {
        if let Some(a) = self.info.adjusts.get(&e.id).and_then(|v| v.last()) { return matches!(a, Adjust::Deref(..) | Adjust::DynRef(..)); }
        self.base_is_place(e)
    }
    fn base_is_place(&self, e: &Expr) -> bool {
        if self.info.derefs.contains_key(&e.id) { return true; }
        match &e.kind {
            ExprKind::Name(_) | ExprKind::Field(..) | ExprKind::Index(..) => match self.info.res.get(&e.id) {
                Some(Res::Local(_)) => true,
                Some(Res::Const(c)) => !self.simple_const(*c),
                Some(_) => false,
                None => self.info.fields.contains_key(&e.id) || self.info.calls.contains_key(&e.id),
            },
            ExprKind::Moded(_, x) => self.is_place(x),
            ExprKind::Deref(_) => true,
            ExprKind::Try(a) => self.info.tries.get(&e.id).map_or(false, |t| t.is_option) && self.stable(a) && !self.plain(self.ty(e)),
            ExprKind::If(_) | ExprKind::Match(_) | ExprKind::Unsafe(_) | ExprKind::Coalesce(..) => {
                let t = self.ty(e);
                !t.is_unit() && !t.is_never() && !self.plain(t) && self.tails(e).iter().any(|t| self.is_place(t))
            }
            _ => false,
        }
    }
    /// 分支表达式的各个结果表达式
    fn tails<'a>(&self, e: &'a Expr) -> Vec<&'a Expr> {
        fn blk(b: &Block) -> Option<&Expr> { match b.stmts.last() { Some(Stmt { kind: StmtKind::Expr(e), .. }) => Some(e), _ => None } }
        match &e.kind {
            ExprKind::If(i) => std::iter::once(&i.then).chain(&i.els).filter_map(blk).collect(),
            ExprKind::Match(m) => m.arms.iter().filter_map(|a| blk(&a.body)).collect(),
            ExprKind::Unsafe(b) => blk(b).into_iter().collect(),
            ExprKind::Coalesce(a, _) => if self.stable(a) { vec![a] } else { vec![] },
            _ => vec![],
        }
    }

    // ------------------------------------------------------------ 位置
    pub(super) fn place(&mut self, e: &Expr, m: bool) -> Place { let n = self.adjs(e); self.place_n(e, n, m) }
    fn place_n(&mut self, e: &Expr, n: usize, m: bool) -> Place {
        if n == 0 { return self.place_base(e, m); }
        let a = self.info.adjusts[&e.id][n - 1].clone();
        match a {
            Adjust::Deref(f, fm, s, t) => {
                let base = self.place_n(e, n - 1, m);
                let (f, mm) = match (m, fm) { (true, Some(g)) => (g, true), _ => (f, false) };
                let r = self.temp(Ty::mk_ref(mm, t));
                self.span = e.span;
                self.push(SK::Call(Place::local(r), FnRef::Trait(f, s), vec![Operand::Ref(mm, base)]));
                Place::local(r).deref()
            }
            Adjust::DynRef(_, to) => {
                let base = self.place_n(e, n - 1, m);
                let t = Ty::mk_ref(m, to);
                let r = self.temp(t);
                self.assign(&Place::local(r), Rv::Cast(CastKind::DynRef, Operand::Ref(m, base), t));
                Place::local(r).deref()
            }
            _ => { let t = self.adj_ty(e, n); let o = self.value_n(e, n); self.operand_place(o, t) }
        }
    }
    pub(super) fn operand_place(&mut self, o: Operand, t: Ty) -> Place {
        if let Operand::Copy(p) | Operand::Move(p) = &o { if self.temp_rooted(p) { return p.clone(); } }
        let l = self.temp(t);
        self.assign(&Place::local(l), Rv::Use(o));
        Place::local(l)
    }
    fn place_base(&mut self, e: &Expr, m: bool) -> Place {
        if let Some(p) = self.pre_place.remove(&e.id) { return p; }
        let mut p = self.place_raw(e, m);
        for _ in self.info.derefs.get(&e.id).into_iter().flatten() { p = p.deref(); }
        p.at(e.span)
    }
    /// 复合赋值里读旧值用：不消耗提前求值的结果
    pub(super) fn place_again(&mut self, e: &Expr) -> Place {
        let (a, b) = (self.pre.clone(), self.pre_place.clone());
        let p = self.place(e, false);
        self.pre = a;
        self.pre_place = b;
        p
    }
    /// 自动解引用之前的位置
    pub(super) fn place_raw(&mut self, e: &Expr, m: bool) -> Place {
        self.span = e.span;
        match &e.kind {
            ExprKind::Moded(_, x) if !self.info.derefs.contains_key(&e.id) && !matches!(self.ty(e).kind(), TyKind::Ref(..)) => return self.place(x, m),
            ExprKind::Name(_) | ExprKind::Field(..) | ExprKind::Index(..) => {
                match self.info.res.get(&e.id).cloned() {
                    Some(Res::Local(v)) => return self.vars[&v].clone(),
                    Some(Res::Const(c)) if !self.simple_const(c) || !m && !self.ty(e).is_scalar() && !self.p.is_str(self.ty(e)) => {
                        let r = self.temp(Ty::mk_ref(false, self.raw_ty(e)));
                        self.assign(&Place::local(r), Rv::ConstRef(c));
                        return Place::local(r).deref();
                    }
                    Some(_) => {}
                    None => {
                        if let (ExprKind::Field(b, _), Some(i)) = (&e.kind, self.info.fields.get(&e.id).copied()) { return self.place(b, m).field(i); }
                        if let ExprKind::Index(b, ix) = &e.kind { return self.index(e, b, &ix[0], m); }
                    }
                }
            }
            ExprKind::Deref(x) => return self.place(x, m),
            ExprKind::Try(a) if self.base_is_place(e) && !self.info.derefs.contains_key(&e.id) => {
                let p = self.place(a, m);
                self.try_branch(e, &p, true);
                return p.variant(1, 0);
            }
            ExprKind::If(_) | ExprKind::Match(_) | ExprKind::Unsafe(_) | ExprKind::Coalesce(..) if !self.info.derefs.contains_key(&e.id) && self.base_is_place(e) => {
                let t = Ty::mk_ref(m, self.ty(e));
                let r = self.temp(t);
                let outer = self.tmp_scope;
                self.borrow_tails(e, &Place::local(r), outer, m);
                return Place::local(r).deref();
            }
            _ => {}
        }
        let t = self.raw_ty(e);
        // 文本字面量一直存在，借用它不需要临时变量
        if let (ExprKind::Str(s), false, true) = (&e.kind, m, self.p.is_str(t)) {
            let r = self.temp(Ty::mk_ref(false, t));
            self.assign(&Place::local(r), Rv::Use(Operand::Const(Const::StrRef(s.clone()))));
            return Place::local(r).deref();
        }
        // 只借用一下的列表字面量：元素放在栈上，不分配内存
        if let (ExprKind::List(v), false, TyKind::Adt(_, s)) = (&e.kind, m, t.kind()) {
            if !v.is_empty() && v.len() <= if self.plain(s[0]) { 64 } else { 16 } {
                let items: Vec<(&Expr, Mode, Ty)> = v.iter().map(|x| (x, Mode::Own, s[0])).collect();
                let ops = self.operands(&items);
                let l = self.temp(Ty::tuple(vec![s[0]; v.len()]));
                self.assign(&Place::local(l), Rv::Agg(Agg::Tuple, ops));
                let rt = Ty::mk_ref(false, t);
                let r = self.temp(rt);
                self.assign(&Place::local(r), Rv::Cast(CastKind::ListRef(v.len() as u32), Operand::Ref(false, Place::local(l)), rt));
                return Place::local(r).deref();
            }
        }
        self.temp_from(t, |s, d| s.into_raw(d, e))
    }
    /// 分支表达式的结果只被借用：各分支存入引用，值分支的临时值提升到外层
    fn borrow_tails(&mut self, e: &Expr, dest: &Place, outer: usize, m: bool) {
        match &e.kind {
            ExprKind::If(i) => self.if_(i, &mut |s, b| if let Some(b) = b { s.borrow_tail(Tail::Block(b), dest, outer, m) }),
            ExprKind::Match(x) => self.match_(x, &mut |s, b| if let Some(b) = b { s.borrow_tail(Tail::Block(b), dest, outer, m) }),
            ExprKind::Unsafe(b) => self.borrow_tail(Tail::Block(b), dest, outer, m),
            ExprKind::Coalesce(a, b) => {
                let p = self.place(a, m);
                let v = if self.p.as_option(self.fty(a)).is_some() { 1 } else { 0 };
                let (yes, no, join) = (self.new_block(), self.new_block(), self.new_block());
                self.disc_is(&p, v, yes, no);
                self.cur = yes;
                self.assign(dest, Rv::Use(Operand::Ref(m, p.variant(v, 0))));
                self.goto(join);
                self.cur = no;
                self.borrow_tail(Tail::Expr(b), dest, outer, m);
                self.goto(join);
                self.cur = join;
            }
            _ => unreachable!(),
        }
    }
    fn borrow_tail(&mut self, t: Tail, dest: &Place, outer: usize, m: bool) {
        match t {
            Tail::Block(b) => {
                let old = self.push_scope();
                let n = b.stmts.len();
                for (i, st) in b.stmts.iter().enumerate() {
                    if let (true, StmtKind::Expr(e)) = (i + 1 == n, &st.kind) { self.borrow_tail(Tail::Expr(e), dest, outer, m); } else { self.stmt(st); }
                }
                self.pop_scope();
                self.tmp_scope = old;
            }
            Tail::Expr(e) => {
                self.span = e.span;
                if self.ty(e).is_never() { self.discard(e); return; }
                let old = std::mem::replace(&mut self.tmp_scope, outer);
                let mut p = self.place(e, m);
                // 分支内部拥有的变量：搬到外层临时值
                let l = p.local;
                let inner = !p.has_deref() && self.scopes[outer + 1..].iter().any(|s| s.locals.contains(&l));
                if inner { let ty = self.fty(e); let t = self.temp(ty); let o = self.use_place(p, ty); self.assign(&Place::local(t), Rv::Use(o)); p = Place::local(t); }
                self.assign(dest, Rv::Use(Operand::Ref(m, p)));
                self.tmp_scope = old;
            }
        }
    }
    /// 提前求值下标与基址，之后 `place` 会直接使用
    pub(super) fn prep(&mut self, e: &Expr, m: bool) {
        if self.pre_place.contains_key(&e.id) { return; }
        match &e.kind {
            ExprKind::Moded(_, x) => self.prep(x, m),
            ExprKind::Deref(x) if matches!(x.kind, ExprKind::Name(_)) => {}
            ExprKind::Name(_) => {}
            ExprKind::Field(b, _) if self.info.fields.contains_key(&e.id) => self.prep(b, m),
            ExprKind::Index(b, ix) if self.info.calls.contains_key(&e.id) => {
                self.prep(b, m);
                let c = self.info.calls[&e.id].clone();
                if !matches!(ix[0].kind, ExprKind::Range(..)) && matches!(c.args[1].src, ArgSrc::Expr(_)) && !self.pre.contains_key(&e.id) {
                    let o = self.arg(&ix[0], c.args[1].mode, c.args[1].ty);
                    let o = if matches!(&o, Operand::Copy(p) if self.temp_rooted(p)) || self.quiet_index(&ix[0]) { o } else { self.spill(o) };
                    self.pre.insert(e.id, o);
                }
            }
            ExprKind::Str(_) | ExprKind::Int(..) => {}
            _ => { let p = self.place_base(e, m); self.pre_place.insert(e.id, p); }
        }
    }
    fn quiet_index(&self, e: &Expr) -> bool { matches!(e.kind, ExprKind::Int(..) | ExprKind::Str(_) | ExprKind::Char(_)) }
    /// xs[i] / xs[a..b]：调用 at / slice，结果是引用
    fn index(&mut self, e: &Expr, b: &Expr, ix: &Expr, m: bool) -> Place {
        let c = match (m, self.info.calls_mut.get(&e.id)) { (true, Some(c)) => c.clone(), _ => self.info.calls[&e.id].clone() };
        self.prep(b, m);
        let mut args = vec![];
        if let ExprKind::Range(a, z, inc) = &ix.kind {
            let ps = [a, z];
            for q in &c.args[1..] {
                let o = match q.src {
                    ArgSrc::Expr(i) => { let o = self.value(ps[i].as_ref().unwrap()); if i == 1 && *inc { let t = self.temp(Ty::int()); self.assign(&Place::local(t), Rv::Bin(BinOp::Add, o, Operand::int(1))); Operand::Copy(Place::local(t)) } else { o } }
                    ArgSrc::Const(n) => Operand::int(n),
                    _ => unreachable!(),
                };
                args.push(o);
            }
        } else {
            args.push(match c.args[1].src { ArgSrc::Const(n) => Operand::int(n), _ => match self.pre.remove(&e.id) { Some(o) => o, None => self.arg(ix, c.args[1].mode, c.args[1].ty) } });
        }
        let base = self.place(b, m);
        let recv = match c.args[0].mode { Mode::Mut => Operand::Ref(true, base), Mode::Ref => Operand::Ref(false, base), Mode::Own => { let t = c.args[0].ty; self.use_place(base, t) } };
        args.insert(0, recv);
        let t = self.temp(c.ret);
        self.span = e.span;
        let f = self.fn_ref(&c.callee);
        self.push(SK::Call(Place::local(t), f, args));
        Place::local(t)
    }

    // ------------------------------------------------------------ 值
    pub(super) fn value(&mut self, e: &Expr) -> Operand { let n = self.adjs(e); self.value_n(e, n) }
    fn value_n(&mut self, e: &Expr, n: usize) -> Operand {
        if n == 0 { return self.value_base(e); }
        let a = self.info.adjusts[&e.id][n - 1].clone();
        match a {
            Adjust::AutoRef(m, _) => {
                if let (1, ExprKind::Str(s), false) = (n, &e.kind, m) { return Operand::Const(Const::StrRef(s.clone())); }
                Operand::Ref(m, self.place_n(e, n - 1, m))
            }
            Adjust::Deref(_, _, _, t) | Adjust::DynRef(_, t) => { let p = self.place_n(e, n, false).at(e.span); self.use_place(p, t) }
            Adjust::WrapSome(t) | Adjust::WrapOk(t) | Adjust::ToFloat(t) | Adjust::Copied(t) | Adjust::Done(t) => {
                if let (Adjust::ToFloat(_), ExprKind::Int(v, _), 1) = (&a, &e.kind, n) { return Operand::Const(Const::Float(*v as f64, t)); }
                let l = self.temp_from(t, |s, d| s.into_n(d, e, n));
                self.use_place(l, t)
            }
        }
    }
    fn literal(&self, e: &Expr) -> Option<Operand> {
        let t = self.ty(e);
        Some(Operand::Const(match &e.kind {
            ExprKind::Int(v, _) => if t.is_float() { Const::Float(*v as f64, t) } else { Const::Int(*v as i128, t) },
            ExprKind::Float(v, _) => Const::Float(*v, t),
            ExprKind::Bool(b) => Const::Int(*b as i128, Ty::bool()),
            ExprKind::Char(c) => Const::Int(*c as i128, t),
            ExprKind::Str(s) => Const::Str(s.clone()),
            ExprKind::Unary(UnOp::Neg, x) if self.adjs(x) == 0 => match &x.kind { ExprKind::Int(v, _) => if t.is_float() { Const::Float(-(*v as f64), t) } else { Const::Int(-(*v as i128), t) }, ExprKind::Float(v, _) => Const::Float(-v, t), _ => return None },
            ExprKind::Tuple(v) if v.is_empty() => Const::Unit,
            ExprKind::Name(_) | ExprKind::Field(..) | ExprKind::Index(..) => match self.info.res.get(&e.id) { Some(Res::Fn(f, s)) => Const::Fn(*f, s.clone(), false), Some(Res::TraitFn(_, f, s)) => Const::Fn(*f, s.clone(), true), _ => return None },
            _ => return None,
        }))
    }
    fn value_base(&mut self, e: &Expr) -> Operand {
        if let Some(o) = self.literal(e) { return o; }
        let t = self.ty(e);
        if let ExprKind::Moded(m, x) = &e.kind {
            // `ref x` / `mut x` 作为值
            if let TyKind::Ref(..) = t.kind() { return Operand::Ref(*m == Mode::Mut, self.place(x, *m == Mode::Mut)); }
            return self.value(x);
        }
        let place = self.info.derefs.contains_key(&e.id) || match &e.kind {
            ExprKind::Name(_) | ExprKind::Field(..) | ExprKind::Index(..) | ExprKind::Deref(_) => self.base_is_place(e),
            _ => false,
        };
        if place { let p = self.place_base(e, false); return self.use_place(p, t); }
        let l = self.temp_from(t, |s, d| s.into_raw(d, e));
        self.use_place(l, t)
    }
    pub(super) fn into(&mut self, dest: &Place, e: &Expr) { let n = self.adjs(e); self.into_n(dest, e, n) }
    fn into_n(&mut self, dest: &Place, e: &Expr, n: usize) {
        if n == 0 {
            if self.info.derefs.contains_key(&e.id) { let o = self.value_base(e); self.assign(dest, Rv::Use(o)); return; }
            return self.into_raw(dest, e);
        }
        let a = self.info.adjusts[&e.id][n - 1].clone();
        let wrap = |t: Ty, v: u32| { let TyKind::Adt(a, _) = t.kind() else { unreachable!() }; Agg::Adt(*a, v) };
        match a {
            Adjust::WrapSome(t) => { let o = self.value_n(e, n - 1); if self.adj_ty(e, n - 1).is_never() { return; } self.assign(dest, Rv::Agg(wrap(t, 1), vec![o])); }
            Adjust::WrapOk(t) => { let o = self.value_n(e, n - 1); if self.adj_ty(e, n - 1).is_never() { return; } self.assign(dest, Rv::Agg(wrap(t, 0), vec![o])); }
            Adjust::ToFloat(t) => { let o = self.value_n(e, n - 1); self.assign(dest, Rv::Cast(CastKind::Raw, o, t)); }
            Adjust::Done(_) => { if self.base_is_place(e) { self.place_base(e, false); } else { self.temp_from(self.raw_ty(e), |s, d| s.into_raw(d, e)); } self.unit_into(dest); }
            Adjust::Copied(t) => { let o = self.value_n(e, n - 1); let TyKind::Adt(_, s) = t.kind() else { unreachable!() }; self.push(SK::Call(dest.clone(), FnRef::Fn(self.p.lang_fn(if s.len() == 1 { "option_plain" } else { "result_plain" }), s.clone()), vec![o])); }
            _ => { let o = self.value_n(e, n); self.assign(dest, Rv::Use(o)); }
        }
    }
    /// 求值（自动解引用之前的原始值）并写入 dest
    pub(super) fn into_raw(&mut self, dest: &Place, e: &Expr) {
        self.span = e.span;
        if let Some(o) = self.literal(e) { self.assign(dest, Rv::Use(o)); return; }
        if let Some(x) = self.info.eta.get(&e.id).cloned() { return self.into(dest, &x); }
        let t = self.ty(e);
        let valued = !(t.is_unit() || t.is_never());
        let blk = if valued { Some(dest) } else { None };
        match &e.kind {
            ExprKind::Error | ExprKind::Int(..) | ExprKind::Float(..) | ExprKind::Bool(_) | ExprKind::Char(_) | ExprKind::Str(_) | ExprKind::TypeLit(_) => {}
            ExprKind::FStr(parts) => self.fstr(dest, parts),
            ExprKind::Name(_) | ExprKind::Field(..) | ExprKind::Index(..) => match self.info.res.get(&e.id).cloned() {
                Some(Res::Variant(a, v, _)) => self.assign(dest, Rv::Agg(Agg::Adt(a, v), vec![])),
                Some(Res::Const(c)) if self.simple_const(c) => { let f = self.p.consts[c.i()].func; self.push(SK::Call(dest.clone(), FnRef::Fn(f, vec![]), vec![])); }
                _ => { let p = self.place_raw(e, false).at(e.span); let t = self.raw_ty(e); let o = self.use_place(p, t); self.span = e.span; self.assign(dest, Rv::Use(o)); }
            },
            ExprKind::Deref(_) => { let p = self.place_raw(e, false).at(e.span); let t = self.raw_ty(e); let o = self.use_place(p, t); self.span = e.span; self.assign(dest, Rv::Use(o)); }
            ExprKind::Call(f, args) => self.call(dest, e, f, args),
            ExprKind::Binary(op, a, b) => {
                if let Some(c) = self.info.calls.get(&e.id).cloned() {
                    let ops = self.operands(&[(a, c.args[0].mode, c.args[0].ty), (b, c.args[1].mode, c.args[1].ty)]);
                    let f = self.fn_ref(&c.callee);
                    self.span = e.span;
                    self.push(SK::Call(dest.clone(), f, ops));
                    return;
                }
                if *op == BinOp::Pow && !t.is_float() { return self.int_pow(dest, e, a, b, t); }
                let mut ops = self.operands(&[(a, Mode::Own, t), (b, Mode::Own, t)]);
                self.span = e.span;
                let y = ops.pop().unwrap();
                self.assign(dest, Rv::Bin(*op, ops.pop().unwrap(), y));
            }
            ExprKind::Unary(op, a) => {
                if let Some(c) = self.info.calls.get(&e.id).cloned() {
                    let o = self.arg(a, c.args[0].mode, c.args[0].ty);
                    let f = self.fn_ref(&c.callee);
                    self.push(SK::Call(dest.clone(), f, vec![o]));
                    return;
                }
                let o = self.value(a);
                self.span = e.span;
                self.assign(dest, match op { UnOp::Neg => Rv::Neg(o), UnOp::Not => Rv::Not(o), UnOp::BitNot => Rv::Bin(BinOp::BitXor, o, Operand::Const(Const::Int(if t.as_int().map_or(true, |i| i.signed()) { -1 } else { t.as_int().unwrap().max() }, t))) });
            }
            ExprKind::And(..) | ExprKind::Or(..) => {
                let (yes, no, join) = (self.new_block(), self.new_block(), self.new_block());
                self.branch(e, yes, no);
                self.cur = yes;
                self.assign(dest, Rv::Use(Operand::bool(true)));
                self.goto(join);
                self.cur = no;
                self.assign(dest, Rv::Use(Operand::bool(false)));
                self.goto(join);
                self.cur = join;
            }
            ExprKind::Compare(a, rest) => self.compare(dest, a, rest),
            ExprKind::Range(a, b, inc) => {
                let (Some(a), Some(b)) = (a, b) else { return };
                let mut ops = self.operands(&[(a, Mode::Own, Ty::int()), (b, Mode::Own, Ty::int())]);
                if *inc { let t = self.temp(Ty::int()); let o = ops.pop().unwrap(); self.assign(&Place::local(t), Rv::Bin(BinOp::Add, o, Operand::int(1))); ops.push(Operand::Copy(Place::local(t))); }
                self.assign(dest, Rv::Agg(Agg::Adt(self.p.lang_adt("Range"), 0), ops));
            }
            ExprKind::Cast(a, _) => {
                let at = self.fty(a);
                if at == t { return self.into(dest, a); }
                if let TyKind::Dyn(..) = t.kind() { let o = self.value(a); self.span = e.span; self.assign(dest, Rv::Cast(CastKind::DynBox, o, t)); return; }
                if let TyKind::Adt(..) = at.kind() {
                    let p = self.place(a, false);
                    let d = self.temp(Ty::int());
                    self.assign(&Place::local(d), Rv::Disc(p));
                    self.assign(dest, Rv::Cast(CastKind::Raw, Operand::Copy(Place::local(d)), t));
                    return;
                }
                let o = self.value(a);
                self.assign(dest, Rv::Cast(CastKind::Raw, o, t));
            }
            ExprKind::Try(a) => {
                let ta = self.fty(a);
                let l = self.temp(ta);
                self.into(&Place::local(l), a);
                self.span = e.span;
                let p = Place::local(l);
                self.try_branch(e, &p, false);
                let v = if self.info.tries[&e.id].is_option { 1 } else { 0 };
                let rt = self.raw_ty(e);
                let o = self.use_place(p.variant(v, 0), rt);
                self.assign(dest, Rv::Use(o));
                self.push(SK::Forget(p));
            }
            ExprKind::Coalesce(a, b) => {
                let ta = self.fty(a);
                let l = self.temp(ta);
                let p = Place::local(l);
                self.into(&p, a);
                let v = if self.p.as_option(ta).is_some() { 1 } else { 0 };
                let (yes, no, join) = (self.new_block(), self.new_block(), self.new_block());
                self.disc_is(&p, v, yes, no);
                self.cur = yes;
                let rt = self.raw_ty(e);
                if valued { let o = self.use_place(p.variant(v, 0), rt); self.assign(dest, Rv::Use(o)); self.push(SK::Forget(p.clone())); }
                self.goto(join);
                self.cur = no;
                if self.p.needs_drop(ta) { self.push(SK::Drop(p)); }
                if self.fty(b).is_never() { self.discard(b); }
                else if let TyKind::Ref(m, _) = rt.kind() { if self.info.derefs.contains_key(&e.id) { let q = self.place(b, *m); self.assign(dest, Rv::Use(Operand::Ref(*m, q))); } else { self.into(dest, b); } }
                else { self.into(dest, b); }
                self.goto(join);
                self.cur = join;
            }
            ExprKind::Tuple(v) => {
                let TyKind::Tuple(ts) = t.kind() else { return };
                let items: Vec<(&Expr, Mode, Ty)> = v.iter().zip(ts).map(|(x, t)| (x, Mode::Own, *t)).collect();
                let ops = self.operands(&items);
                self.assign(dest, Rv::Agg(Agg::Tuple, ops));
            }
            ExprKind::List(v) => {
                let l = self.temp(t);
                let TyKind::Adt(_, s) = t.kind() else { return };
                if v.is_empty() { self.push(SK::Call(dest.clone(), FnRef::Fn(self.method("List", "new"), s.clone()), vec![])); return; }
                self.push(SK::Call(Place::local(l), FnRef::Fn(self.method("List", "with_capacity"), s.clone()), vec![Operand::int(v.len() as i64)]));
                for x in v { let o = self.value(x); self.call_unit(FnRef::Fn(self.method("List", "_push_within"), s.clone()), vec![Operand::Ref(true, Place::local(l)), o]); }
                self.assign(dest, Rv::Use(Operand::Move(Place::local(l))));
            }
            ExprKind::MapLit(v) => {
                let l = self.temp(t);
                let TyKind::Adt(a, s) = t.kind() else { return };
                let name = if *a == self.p.lang_adt("Set") { "Set" } else { "Map" };
                if v.is_empty() { self.push(SK::Call(dest.clone(), FnRef::Fn(self.method(name, "new"), s.clone()), vec![])); return; }
                self.push(SK::Call(Place::local(l), FnRef::Fn(self.method("Map", "with_capacity"), s.clone()), vec![Operand::int(v.len() as i64)]));
                for (a, b) in v {
                    let mut ops = self.operands(&[(a, Mode::Own, s[0]), (b, Mode::Own, s[1])]);
                    ops.insert(0, Operand::Ref(true, Place::local(l)));
                    self.call_unit(FnRef::Fn(self.method("Map", "set_at"), s.clone()), ops);
                }
                self.assign(dest, Rv::Use(Operand::Move(Place::local(l))));
            }
            ExprKind::SetLit(v) => {
                let l = self.temp(t);
                let TyKind::Adt(_, s) = t.kind() else { return };
                self.push(SK::Call(Place::local(l), FnRef::Fn(self.method("Set", "new"), s.clone()), vec![]));
                for x in v { let o = self.value(x); self.set_add(l, s, o); }
                self.assign(dest, Rv::Use(Operand::Move(Place::local(l))));
            }
            ExprKind::Comp(kind, clauses) => {
                let l = self.temp(t);
                let TyKind::Adt(_, s) = t.kind() else { return };
                let name = match kind { CompKind::List(_) => "List", CompKind::Set(_) => "Set", CompKind::Map(..) => "Map" };
                self.push(SK::Call(Place::local(l), FnRef::Fn(self.method(name, "new"), s.clone()), vec![]));
                // 有筛选条件或多重循环时元素个数未知，不预留
                if let (CompKind::List(_), [CompClause::For(..)]) = (kind, &clauses[..]) { self.grow = Some((l, s.clone())); }
                self.clauses(clauses, &mut |b| match kind {
                    CompKind::List(x) => { let o = b.value(x); b.call_unit(FnRef::Fn(b.method("List", "push"), s.clone()), vec![Operand::Ref(true, Place::local(l)), o]); }
                    CompKind::Set(x) => { let o = b.value(x); b.set_add(l, s, o); }
                    CompKind::Map(k, v) => {
                        let mut ops = b.operands(&[(k, Mode::Own, s[0]), (v, Mode::Own, s[1])]);
                        ops.insert(0, Operand::Ref(true, Place::local(l)));
                        b.call_unit(FnRef::Fn(b.method("Map", "set_at"), s.clone()), ops);
                    }
                });
                self.assign(dest, Rv::Use(Operand::Move(Place::local(l))));
            }
            ExprKind::Lambda(l) => self.closure(dest, e, l),
            ExprKind::If(i) => self.if_(i, &mut |s, b| if let Some(b) = b { s.block(b, blk) }),
            ExprKind::Match(m) => self.match_(m, &mut |s, b| if let Some(b) = b { s.block(b, blk) }),
            ExprKind::Unsafe(b) => self.block(b, blk),
            ExprKind::Moded(m, x) => {
                if let TyKind::Ref(..) = t.kind() { let p = self.place(x, *m == Mode::Mut); self.assign(dest, Rv::Use(Operand::Ref(*m == Mode::Mut, p))); }
                else { self.into(dest, x); }
            }
            ExprKind::Return(v) => {
                let d = Place::local(0);
                match v {
                    Some(v) if self.ret.is_unit() => self.scoped(|s| s.discard(v)),
                    Some(v) => self.scoped(|s| s.into(&d, v)),
                    None => self.unit_into(&d),
                }
                self.span = e.span;
                self.do_return();
            }
            ExprKind::Raise(v) => {
                // 借来的文本要复制一份才能放进错误里
                let borrowed = self.p.is_str(self.fty(v)) && self.is_place(v) && { let p = self.place(v, false); self.pre_place.insert(v.id, p.clone()); p.has_deref() };
                let o = if borrowed {
                    let (p, t) = (self.pre_place.remove(&v.id).unwrap(), self.fty(v));
                    let (l, f) = (self.temp(t), self.p.tr(self.p.lang_trait("Copy")).methods[0]);
                    self.push(SK::Call(Place::local(l), FnRef::Trait(f, vec![t]), vec![Operand::Ref(false, p)]));
                    Operand::Move(Place::local(l))
                } else if let Some(p) = self.pre_place.remove(&v.id) { let t = self.fty(v); self.use_place(p, t) } else { self.value(v) };
                self.span = e.span;
                self.fail_with(e, o);
            }
            ExprKind::Break | ExprKind::Continue => {
                let Some(l) = self.loops.last() else { return };
                let (d, b) = (l.depth, if matches!(e.kind, ExprKind::Break) { l.brk } else { l.cont });
                self.exit_to(d);
                self.goto(b);
                self.dead();
            }
            ExprKind::Assert(c, m) => self.assert_(e, c, m.as_deref()),
        }
    }
    fn set_add(&mut self, l: L, s: &[Ty], o: Operand) {
        let b = self.temp(Ty::bool());
        self.push(SK::Call(Place::local(b), FnRef::Fn(self.method("Set", "add"), s.to_vec()), vec![Operand::Ref(true, Place::local(l)), o]));
    }
    fn clauses(&mut self, c: &[CompClause], f: &mut dyn FnMut(&mut Self)) {
        match c.first() {
            None => self.scoped(|s| f(s)),
            Some(CompClause::For(p, it)) => self.for_(p, it, p.id, &mut |s| s.clauses(&c[1..], f)),
            Some(CompClause::If(e)) => {
                let (yes, no) = (self.new_block(), self.new_block());
                self.branch(e, yes, no);
                self.cur = yes;
                self.clauses(&c[1..], f);
                self.goto(no);
                self.cur = no;
            }
        }
    }
    fn int_pow(&mut self, dest: &Place, e: &Expr, a: &Expr, b: &Expr, t: Ty) {
        // 小的常数次幂直接展开成乘法
        if let (ExprKind::Int(k @ 1..=4, _), 0) = (&b.kind, self.adjs(b)) {
            let x = self.value(a);
            let x = self.spill(x);
            self.span = e.span;
            let mut acc = x.clone();
            for i in 1..*k { let l = self.temp(t); let d = if i + 1 == *k { dest.clone() } else { Place::local(l) }; self.assign(&d, Rv::Bin(BinOp::Mul, acc, x.clone())); acc = Operand::Copy(d); }
            if *k == 1 { self.assign(dest, Rv::Use(acc)); }
            return;
        }
        let ops = self.operands(&[(a, Mode::Own, t), (b, Mode::Own, Ty::int())]);
        self.span = e.span;
        let f = self.p.inherent[&(Head::of(t).unwrap(), Sym::new("pow"))][0];
        self.push(SK::Call(dest.clone(), FnRef::Fn(f, vec![]), ops));
    }

    // ------------------------------------------------------------ 失败传播与返回
    pub(super) fn disc_is(&mut self, p: &Place, v: u32, yes: B, no: B) {
        let d = self.temp(Ty::int());
        self.assign(&Place::local(d), Rv::Disc(p.clone()));
        self.term(Term::Switch(Operand::Copy(Place::local(d)), vec![(v as i128, yes)], no));
    }
    pub(super) fn do_return(&mut self) { self.exit_to(0); self.term(Term::Return); self.dead(); }
    /// 设置失败的返回值并返回
    fn fail_with(&mut self, e: &Expr, o: Operand) {
        let ti = self.info.tries.get(&e.id).cloned();
        let TyKind::Adt(a, _) = self.ret.kind() else { return };
        let o = match ti.and_then(|t| t.conv) {
            Some((f, fs)) => { let et = self.p.error_ty(); let t = self.temp(et); self.push(SK::Call(Place::local(t), FnRef::Fn(f, fs), vec![o])); Operand::Move(Place::local(t)) }
            None => o,
        };
        self.assign(&Place::local(0), Rv::Agg(Agg::Adt(*a, 1), vec![o]));
        self.do_return();
    }
    /// `?`：成功时继续，失败时返回。p 是被检查的 Option/Result。
    fn try_branch(&mut self, e: &Expr, p: &Place, borrowed: bool) {
        let ti = self.info.tries[&e.id].clone();
        let (yes, no) = (self.new_block(), self.new_block());
        self.disc_is(p, if ti.is_option { 1 } else { 0 }, yes, no);
        self.cur = no;
        if ti.is_option {
            let TyKind::Adt(a, _) = self.ret.kind() else { return };
            self.assign(&Place::local(0), Rv::Agg(Agg::Adt(*a, 0), vec![]));
            self.do_return();
        } else {
            let et = self.place_ty(&p.variant(1, 0));
            let t = self.temp(et);
            let o = self.use_place(p.variant(1, 0), et);
            self.assign(&Place::local(t), Rv::Use(o));
            if !borrowed { self.push(SK::Forget(p.clone())); }
            self.fail_with(e, Operand::Move(Place::local(t)));
        }
        self.cur = yes;
    }
    fn assert_(&mut self, e: &Expr, c: &Expr, m: Option<&Expr>) {
        let (ok, bad) = (self.new_block(), self.new_block());
        let what: Rc<str> = self.p.sm.snippet(c.span).into();
        let what = Operand::Const(Const::StrRef(what));
        let mut cmp = None;
        if let (ExprKind::Compare(a, r), 0) = (&c.kind, self.adjs(c)) {
            if r.len() == 1 && !matches!(r[0].0, CmpOp::In | CmpOp::NotIn) && self.shows(self.fty(a)) && self.shows(self.fty(&r[0].2)) {
                // 保留两侧的值，失败时打印
                let (x, y) = (self.place(a, false), self.place(&r[0].2, false));
                let t = self.temp(Ty::bool());
                self.link(&Place::local(t), &r[0], &x, &y);
                self.term(Term::If(Operand::Copy(Place::local(t)), ok, bad));
                cmp = Some((x, y, self.fty(a), self.fty(&r[0].2)));
            }
        }
        if cmp.is_none() { self.branch(c, ok, bad); }
        self.cur = bad;
        let note = match m { Some(m) => { let s = self.p.str_ty(); self.arg(m, Mode::Ref, s) } None => Operand::Const(Const::StrRef("".into())) };
        self.span = e.span;
        let u = self.temp(Ty::never());
        match cmp {
            Some((x, y, tx, ty)) => self.push(SK::Call(Place::local(u), FnRef::Fn(self.p.lang_fn("assert_compare_failed"), vec![tx, ty]), vec![what, Operand::Ref(false, x), Operand::Ref(false, y), note])),
            None => self.push(SK::Call(Place::local(u), FnRef::Fn(self.p.lang_fn("assert_failed"), vec![]), vec![what, note])),
        }
        self.term(Term::Unreachable);
        self.cur = ok;
    }
    fn shows(&self, t: Ty) -> bool { Infer::new(self.p, (*self.env).clone()).implements("Show", t) }

    // ------------------------------------------------------------ 比较
    fn compare(&mut self, dest: &Place, a: &Expr, rest: &[(CmpOp, Span, Expr)]) {
        if rest.len() == 1 && matches!(self.info.cmps.get(&rest[0].2.id), Some(CmpRes::Prim)) {
            let t = self.fty(a);
            let mut ops = self.operands(&[(a, Mode::Own, t), (&rest[0].2, Mode::Own, t)]);
            let y = ops.pop().unwrap();
            self.span = rest[0].1;
            self.assign(dest, Rv::Cmp(rest[0].0, ops.pop().unwrap(), y));
            return;
        }
        let mut l = self.stable_place(a);
        let join = self.new_block();
        for (i, r) in rest.iter().enumerate() {
            let y = self.stable_place(&r.2);
            self.link(dest, r, &l, &y);
            if i + 1 < rest.len() { let next = self.new_block(); self.term(Term::If(Operand::Copy(dest.clone()), next, join)); self.cur = next; } else { self.goto(join); }
            l = y;
        }
        self.cur = join;
    }
    /// 标量先读出来，之后的求值不会影响它
    fn stable_place(&mut self, e: &Expr) -> Place {
        let t = self.fty(e);
        if t.is_scalar() { let o = self.value(e); let l = self.temp(t); self.assign(&Place::local(l), Rv::Use(o)); return Place::local(l); }
        self.place(e, false)
    }
    fn link(&mut self, dest: &Place, r: &(CmpOp, Span, Expr), x: &Place, y: &Place) {
        self.span = r.1;
        match self.info.cmps.get(&r.2.id).cloned() {
            Some(CmpRes::Prim) => self.assign(dest, Rv::Cmp(r.0, Operand::Copy(x.clone()), Operand::Copy(y.clone()))),
            Some(CmpRes::Call(c)) => {
                let f = self.fn_ref(&c.callee);
                let neg = |s: &mut Self, f: FnRef, args: Vec<Operand>| { let t = s.temp(Ty::bool()); s.push(SK::Call(Place::local(t), f, args)); s.assign(dest, Rv::Not(Operand::Copy(Place::local(t)))); };
                match r.0 {
                    CmpOp::In | CmpOp::NotIn => {
                        let item = match c.args[1].mode { Mode::Own => { let t = c.args[1].ty; self.use_place(x.clone(), t) } m => Operand::Ref(m == Mode::Mut, x.clone()) };
                        let args = vec![Operand::Ref(false, y.clone()), item];
                        if r.0 == CmpOp::In { self.push(SK::Call(dest.clone(), f, args)); } else { neg(self, f, args); }
                    }
                    CmpOp::Eq => self.push(SK::Call(dest.clone(), f, vec![Operand::Ref(false, x.clone()), Operand::Ref(false, y.clone())])),
                    CmpOp::Ne => neg(self, f, vec![Operand::Ref(false, x.clone()), Operand::Ref(false, y.clone())]),
                    op => {
                        let t = self.temp(Ty::int());
                        self.push(SK::Call(Place::local(t), f, vec![Operand::Ref(false, x.clone()), Operand::Ref(false, y.clone())]));
                        self.assign(dest, Rv::Cmp(op, Operand::Copy(Place::local(t)), Operand::int(0)));
                    }
                }
            }
            None => {}
        }
    }

    // ------------------------------------------------------------ 调用
    pub(super) fn fn_ref(&self, c: &Callee) -> FnRef { match c { Callee::Fn(f, s) => FnRef::Fn(*f, s.clone()), Callee::Trait(f, s) => FnRef::Trait(*f, s.clone()), _ => unreachable!() } }
    pub(super) fn method(&self, adt: &str, name: &str) -> FnId {
        let a = self.p.lang_adt(adt);
        self.p.inherent.get(&(Head::Adt(a), Sym::new(name))).and_then(|v| v.first().copied()).unwrap_or_else(|| panic!("标准库缺少 {}.{}", adt, name))
    }
    pub(super) fn call_unit(&mut self, f: FnRef, args: Vec<Operand>) { let u = self.temp(Ty::unit()); self.push(SK::Call(Place::local(u), f, args)); }
    /// 把操作数固定下来：之后的求值不会改变它
    pub(super) fn spill(&mut self, o: Operand) -> Operand {
        match o {
            Operand::Const(_) => o,
            Operand::Copy(p) => { if self.temp_rooted(&p) { return Operand::Copy(p); } let t = self.place_ty(&p); let l = self.temp(t); self.assign(&Place::local(l), Rv::Use(Operand::Copy(p))); Operand::Copy(Place::local(l)) }
            Operand::Move(p) => { if self.temp_rooted(&p) { return Operand::Move(p); } let t = self.place_ty(&p); let l = self.temp(t); self.assign(&Place::local(l), Rv::Use(Operand::Move(p))); Operand::Move(Place::local(l)) }
            Operand::Ref(m, p) => { let t = Ty::mk_ref(m, self.place_ty(&p)); let l = self.temp(t); self.assign(&Place::local(l), Rv::Use(Operand::Ref(m, p))); if m { Operand::Move(Place::local(l)) } else { Operand::Copy(Place::local(l)) } }
        }
    }
    /// 求值这个表达式是否可能修改已有的变量
    fn effects(&self, e: &Expr) -> bool {
        match &e.kind {
            ExprKind::Lambda(_) => return false,
            ExprKind::Call(..) => if self.info.calls.get(&e.id).map_or(false, |c| c.args.iter().any(|a| a.mode == Mode::Mut)) { return true; },
            ExprKind::Unsafe(b) => if b.stmts.len() > 1 || b.stmts.iter().any(|s| !matches!(s.kind, StmtKind::Expr(_))) { return true; },
            ExprKind::If(i) => for b in std::iter::once(&i.then).chain(&i.els) { if b.stmts.iter().any(|s| !matches!(s.kind, StmtKind::Expr(_))) { return true; } },
            ExprKind::Match(m) => for a in &m.arms { if a.body.stmts.iter().any(|s| !matches!(s.kind, StmtKind::Expr(_))) { return true; } },
            _ => {}
        }
        let mut r = false;
        walk_expr(e, &mut |x| r |= self.effects(x));
        r
    }
    /// 按顺序求值一组实参
    pub(super) fn operands(&mut self, items: &[(&Expr, Mode, Ty)]) -> Vec<Operand> {
        let mut out = vec![];
        for (i, (e, m, t)) in items.iter().enumerate() {
            let o = self.arg(e, *m, *t);
            out.push(if items[i + 1..].iter().any(|x| self.effects(x.0)) { self.spill(o) } else { o });
        }
        out
    }
    pub(super) fn arg(&mut self, v: &Expr, mode: Mode, ty: Ty) -> Operand { self.arg_in(v, mode, ty, false) }
    /// pinned：返回值可能借用这个参数，必须传真正的地址
    fn arg_in(&mut self, v: &Expr, mode: Mode, ty: Ty, pinned: bool) -> Operand {
        let (m, inner) = v.strip_mode();
        let whole = m == Some(Mode::Ref) && matches!(self.info.types.get(&v.id).map(|t| t.kind()), Some(TyKind::Ref(..))) || m == Some(Mode::Mut) && mode != Mode::Mut && matches!(ty.kind(), TyKind::Ref(true, _));
        let e = if whole { v } else { inner };
        match mode {
            Mode::Own => self.value(e),
            Mode::Ref => {
                if let (ExprKind::Str(s), 0) = (&e.kind, self.adjs(e)) { return Operand::Const(Const::StrRef(s.clone())); }
                // 标量字面量直接传值，不必先放进临时变量
                let lit = match self.info.adjusts.get(&e.id).map_or(&[][..], |v| &v[..]) { [] => self.literal(e).is_some(), [Adjust::ToFloat(_)] => matches!(e.kind, ExprKind::Int(..)), _ => false };
                if lit && self.fty(e).is_scalar() { return self.value(e); }
                // 很小的简单值按值传递：`self.grow(self.len)` 里两个参数互不影响
                if !pinned && self.fty(e) == ty && self.plain(ty) && self.p.scalar_count(ty).map_or(false, |n| n <= 2) { return self.value(e); }
                Operand::Ref(false, self.place(e, false))
            }
            Mode::Mut => Operand::Ref(true, self.place(e, true)),
        }
    }
    fn call(&mut self, dest: &Place, e: &Expr, f: &Expr, args: &[Arg]) {
        if let Some(b) = self.info.builtins.get(&e.id).copied() { return self.print(e, b == Builtin::Eprint, args); }
        let Some(c) = self.info.calls.get(&e.id).cloned() else { return };
        if let Callee::ToStr = c.callee { return self.to_str(dest, &args[0].value); }
        // f.write(f"…")：直接写进目标，省掉中间字符串
        if let (Callee::Fn(fid, _), [a]) = (&c.callee, args) {
            if let (ExprKind::FStr(parts), ExprKind::Field(recv, _), 0) = (&a.value.kind, &f.kind, self.adjs(&a.value)) {
                if self.p.func(*fid).name.as_str() == "write" && *fid == self.method("Formatter", "write") && !parts.is_empty() { return self.write_fstr(recv, parts); }
            }
        }
        let recv = c.args.first().filter(|a| matches!(a.src, ArgSrc::Recv)).cloned();
        let rexpr = match &f.kind { ExprKind::Field(r, _) => Some(&**r), ExprKind::Index(b, _) => if let ExprKind::Field(r, _) = &b.kind { Some(&**r) } else { None }, _ => None };
        let later = |s: &Self, i: usize| args[i..].iter().any(|a| s.effects(&a.value));
        let mut ops: Vec<Option<Operand>> = vec![None; c.args.len()];
        let pins = match &c.callee { Callee::Fn(f, _) if self.p.func(*f).kind == FnKind::Intrinsic && self.p.func(*f).name.as_str() == "ref_addr" => vec![0], Callee::Fn(f, _) | Callee::Trait(f, _) => self.p.addr_origins(*f), Callee::Value => (0..c.args.len()).collect(), _ => vec![] };
        let mut callee = None;
        if let Callee::Value = c.callee {
            let p = self.place(f, false);
            callee = Some(FnRef::Value(p));
        }
        if let (Some(r), Some(re)) = (&recv, rexpr) {
            if r.mode == Mode::Mut { self.prep(re, true); }
            else { let o = self.arg_in(re, r.mode, r.ty, pins.contains(&0)); ops[0] = Some(if later(self, 0) { self.spill(o) } else { o }); }
        }
        for (i, a) in args.iter().enumerate() {
            let Some(k) = c.args.iter().position(|x| matches!(x.src, ArgSrc::Expr(j) if j == i)) else { continue };
            let o = self.arg_in(&a.value, c.args[k].mode, c.args[k].ty, pins.contains(&k));
            ops[k] = Some(if later(self, i + 1) { self.spill(o) } else { o });
        }
        for (k, a) in c.args.iter().enumerate() {
            match a.src {
                ArgSrc::Default(d) => {
                    let t = self.temp(a.ty);
                    self.span = e.span;
                    let own: Vec<Ty> = match &c.callee { Callee::Fn(_, s) | Callee::Trait(_, s) | Callee::Struct(_, s) | Callee::Variant(_, _, s) => s[..self.p.func(d).generics.len().min(s.len())].to_vec(), _ => vec![] };
                    self.push(SK::Call(Place::local(t), FnRef::Fn(d, own), vec![]));
                    ops[k] = Some(match a.mode { Mode::Own => self.use_place(Place::local(t), a.ty), m => Operand::Ref(m == Mode::Mut, Place::local(t)) });
                }
                ArgSrc::Const(n) => ops[k] = Some(Operand::int(n)),
                _ => {}
            }
        }
        if let (Some(r), Some(re), true) = (&recv, rexpr, ops.first().map_or(false, |o| o.is_none())) { let _ = r; ops[0] = Some(Operand::Ref(true, self.place(re, true))); }
        self.span = e.span;
        let ops: Vec<Operand> = ops.into_iter().map(|o| o.unwrap_or(Operand::unit())).collect();
        match c.callee {
            Callee::Struct(a, _) => self.assign(dest, Rv::Agg(Agg::Adt(a, 0), ops)),
            Callee::Variant(a, v, _) => self.assign(dest, Rv::Agg(Agg::Adt(a, v), ops)),
            Callee::Convert(t) => { let o = ops.into_iter().next().unwrap(); self.assign(dest, if self.fty(&args[0].value) == t { Rv::Use(o) } else { Rv::Cast(CastKind::Checked, o, t) }); }
            Callee::Value => { self.push(SK::Call(dest.clone(), callee.unwrap(), ops)); if c.ret.is_never() { self.term(Term::Unreachable); self.dead(); } }
            c2 => { let f = self.fn_ref(&c2); self.push(SK::Call(dest.clone(), f, ops)); if c.ret.is_never() { self.term(Term::Unreachable); self.dead(); } }
        }
    }

    // ------------------------------------------------------------ 文本
    fn to_str(&mut self, dest: &Place, x: &Expr) {
        let t = self.fty(x);
        if self.p.is_str(t) {
            let o = self.arg(x, Mode::Ref, t);
            let f = self.p.tr(self.p.lang_trait("Copy")).methods[0];
            self.push(SK::Call(dest.clone(), FnRef::Trait(f, vec![t]), vec![o]));
            return;
        }
        let f = self.formatter("new", vec![]);
        self.show_expr(f, x, None, &mut String::new());
        self.push(SK::Call(dest.clone(), FnRef::Fn(self.method("Formatter", "finish"), vec![]), vec![Operand::Move(Place::local(f))]));
    }
    fn formatter(&mut self, _how: &str, args: Vec<Operand>) -> L {
        let f = self.temp(Ty::adt(self.p.lang_adt("Formatter"), vec![]));
        self.push(SK::Call(Place::local(f), FnRef::Fn(self.method("Formatter", "new"), vec![]), args));
        f
    }
    fn fstr(&mut self, dest: &Place, parts: &[FPart]) {
        if parts.iter().all(|p| matches!(p, FPart::Lit(_))) {
            let s: String = parts.iter().map(|p| if let FPart::Lit(s) = p { &**s } else { "" }).collect();
            self.assign(dest, Rv::Use(Operand::Const(Const::Str(s.as_str().into()))));
            return;
        }
        let f = self.formatter("new", vec![]);
        let mut lit = String::new();
        self.parts(&Place::local(f), parts, &mut lit);
        self.flush_lit(&Place::local(f), &mut lit);
        self.push(SK::Call(dest.clone(), FnRef::Fn(self.method("Formatter", "finish"), vec![]), vec![Operand::Move(Place::local(f))]));
    }
    fn flush_lit(&mut self, f: &Place, lit: &mut String) {
        if lit.is_empty() { return; }
        let s: Rc<str> = std::mem::take(lit).into();
        self.call_unit(FnRef::Fn(self.method("Formatter", "write"), vec![]), vec![Operand::Ref(true, f.clone()), Operand::Const(Const::StrRef(s))]);
    }
    fn parts(&mut self, f: &Place, parts: &[FPart], lit: &mut String) {
        for p in parts { match p { FPart::Lit(s) => lit.push_str(s), FPart::Expr(e, spec) => self.show_at(f, e, spec.as_ref(), lit) } }
    }
    fn show_expr(&mut self, f: L, e: &Expr, spec: Option<&FSpec>, lit: &mut String) { self.show_at(&Place::local(f), e, spec, lit) }
    fn show_at(&mut self, f: &Place, e: &Expr, spec: Option<&FSpec>, lit: &mut String) {
        let (_, e) = e.strip_mode();
        if spec.is_none() && self.adjs(e) == 0 {
            match &e.kind { ExprKind::Str(s) => { lit.push_str(s); return; } ExprKind::FStr(p) => return self.parts(f, p, lit), _ => {} }
        }
        self.span = e.span;
        let t = self.fty(e);
        // 先求值再输出前面的文字：求值失败时不会留下半行
        let o = self.arg(e, Mode::Ref, t);
        self.flush_lit(f, lit);
        let me = Operand::Ref(true, f.clone());
        match spec {
            None if self.p.is_str(t) => self.call_unit(FnRef::Fn(self.method("Formatter", "write"), vec![]), vec![me, o]),
            None => { let s = self.p.tr(self.p.lang_trait("Show")).methods[0]; self.call_unit(FnRef::Trait(s, vec![t]), vec![o, me]); }
            Some(s) => {
                let ch = |c: char| Operand::Const(Const::Int(c as i128, Ty::char()));
                let args = vec![me, o, ch(s.fill), Operand::int(s.align as i64), Operand::bool(s.sign), Operand::bool(s.zero), Operand::int(s.width), Operand::int(s.prec), ch(s.ty), Operand::bool(s.comma), Operand::bool(s.alt)];
                self.call_unit(FnRef::Fn(self.method("Formatter", "_with"), vec![t]), args);
            }
        }
    }
    /// s += f"…"：直接追加
    pub(super) fn append_fstr(&mut self, target: &Expr, parts: &[FPart]) {
        self.prep(target, true);
        let f = self.temp(Ty::adt(self.p.lang_adt("Formatter"), vec![]));
        // 不能直接写进 s：各部分里可能还要读它。借用 print 的缓冲区，省去一次分配
        self.push(SK::Call(Place::local(f), FnRef::Fn(self.p.lang_fn("print_begin"), vec![]), vec![]));
        let mut lit = String::new();
        self.parts(&Place::local(f), parts, &mut lit);
        self.flush_lit(&Place::local(f), &mut lit);
        let p = self.place(target, true);
        self.call_unit(FnRef::Fn(self.method("Formatter", "_append_to"), vec![]), vec![Operand::Move(Place::local(f)), Operand::Ref(true, p)]);
    }
    fn write_fstr(&mut self, recv: &Expr, parts: &[FPart]) {
        let p = self.place(recv, true);
        let old = self.temp(self.p.func(self.method("Formatter", "_enter")).ret);
        self.push(SK::Call(Place::local(old), FnRef::Fn(self.method("Formatter", "_enter"), vec![]), vec![Operand::Ref(true, p.clone())]));
        let mut lit = String::new();
        self.parts(&p, parts, &mut lit);
        self.flush_lit(&p, &mut lit);
        self.call_unit(FnRef::Fn(self.method("Formatter", "_leave"), vec![]), vec![Operand::Ref(true, p), Operand::Move(Place::local(old))]);
    }
    fn print(&mut self, e: &Expr, err: bool, args: &[Arg]) {
        let named = |n: &str| args.iter().find(|a| a.name.map_or(false, |x| x.name.as_str() == n)).map(|a| &a.value);
        let st = self.p.str_ty();
        // 分隔符是字面量时直接并入文本
        let text = |s: &mut Self, n: &str, d: &str| -> (Option<String>, Option<Operand>) {
            match named(n) { None => (Some(d.to_string()), None), Some(Expr { kind: ExprKind::Str(x), .. }) => (Some(x.to_string()), None), Some(x) => { let o = s.arg(x, Mode::Ref, st); (None, Some(s.spill(o))) } }
        };
        let sep = text(self, "sep", " ");
        let end = text(self, "end", "\n");
        let pos: Vec<&Expr> = args.iter().filter(|a| a.name.is_none()).map(|a| &a.value).collect();
        // 只有字面量：直接输出，不需要格式化器
        let f = self.temp(Ty::adt(self.p.lang_adt("Formatter"), vec![]));
        let fp = Place::local(f);
        self.span = e.span;
        self.push(SK::Call(fp.clone(), FnRef::Fn(self.p.lang_fn("print_begin"), vec![]), vec![]));
        let mut lit = String::new();
        let put = |s: &mut Self, lit: &mut String, x: &(Option<String>, Option<Operand>)| match x {
            (Some(t), _) => lit.push_str(t),
            (_, Some(o)) => { s.flush_lit(&Place::local(f), lit); s.call_unit(FnRef::Fn(s.method("Formatter", "write"), vec![]), vec![Operand::Ref(true, Place::local(f)), o.clone()]); }
            _ => {}
        };
        for (i, x) in pos.iter().enumerate() { if i > 0 { put(self, &mut lit, &sep); } self.show_at(&fp, x, None, &mut lit); }
        put(self, &mut lit, &end);
        self.span = e.span;
        self.flush_lit(&fp, &mut lit);
        self.call_unit(FnRef::Fn(self.p.lang_fn("print_end"), vec![]), vec![Operand::Move(fp), Operand::bool(err)]);
    }

    // ------------------------------------------------------------ 闭包
    fn closure(&mut self, dest: &Place, e: &Expr, l: &Rc<Lambda>) {
        let li = self.info.lambdas[&e.id].clone();
        let (mut tys, mut ops, mut caps) = (vec![], vec![], vec![]);
        for v in &li.captures {
            let (pl, t) = (self.vars[v].clone(), self.var_ty(*v));
            if l.own && self.plain(t) { ops.push(Operand::Copy(pl)); tys.push(t); caps.push(Cap::Val); }
            else if l.own && !pl.has_deref() { ops.push(Operand::Move(pl)); tys.push(t); caps.push(if li.once { Cap::Own } else { Cap::Val }); }
            else { ops.push(Operand::Ref(false, pl)); tys.push(Ty::mk_ref(false, t)); caps.push(Cap::Ref); }
        }
        // 只运行一次、又带走了值的闭包：值归它自己，可以交出去，也可以修改
        let once = caps.contains(&Cap::Own);
        if once { tys.push(Ty::bool()); ops.push(Operand::bool(false)); }
        let env_ty = Ty::tuple(tys);
        let env = if li.captures.is_empty() { None } else { let t = self.temp(env_ty); self.assign(&Place::local(t), Rv::Agg(Agg::Tuple, ops)); Some(t) };
        let mut c = Bx::new(self.p, self.info.clone(), self.f, li.ret);
        c.nclosure = self.nclosure.clone();
        c.span = e.span;
        c.lexical = l.body.span;
        let env_l = c.new_local(Ty::mk_ref(once, env_ty), None, e.span);
        c.scopes[0].locals.push(env_l);
        let slot = |i: usize| Place::local(env_l).deref().field(i as u32);
        if once { c.call_unit(FnRef::Fn(self.p.lang_fn("closure_enter"), vec![]), vec![Operand::Ref(true, slot(caps.len()))]); }
        for (i, v) in li.captures.iter().enumerate() {
            let at = match caps[i] {
                Cap::Ref => slot(i).deref(),
                Cap::Val => slot(i),
                Cap::Own => {
                    let x = c.new_local(self.var_ty(*v), Some(self.info.vars[v.i()].name), self.info.vars[v.i()].span);
                    c.scopes[0].locals.push(x);
                    c.assign(&Place::local(x), Rv::Use(Operand::Copy(slot(i))));
                    Place::local(x)
                }
            };
            c.vars.insert(*v, at);
        }
        let mut params = vec![env_l];
        for (q, (m, t)) in l.params.iter().zip(&li.params) {
            let ty = match m { Mode::Ref => Ty::mk_ref(false, *t), Mode::Mut => Ty::mk_ref(true, *t), Mode::Own => *t };
            let name = if let (PatKind::Bind(id), 0) = (&q.pat.kind, self.info.pat_derefs.get(&q.pat.id).map_or(0, |v| v.len())) { Some(id.name) } else { None };
            let x = c.new_local(ty, name, q.pat.span);
            c.scopes[0].locals.push(x);
            params.push(x);
            // 简单参数直接使用存储，不再复制一份
            if let (Some(_), Some(PatRes::Bind(v))) = (name, self.info.pats.get(&q.pat.id).cloned()) {
                let r = *m != Mode::Own;
                c.locals[x as usize].alias = r;
                c.vars.insert(v, if r { Place::local(x).deref() } else { Place::local(x) });
            }
        }
        for ((q, (m, _)), x) in l.params.iter().zip(&li.params).zip(&params[1..]) {
            if c.locals[*x as usize].name.is_some() { continue; }
            let p = if *m == Mode::Own { Place::local(*x) } else { Place::local(*x).deref() };
            c.bind_all(&q.pat, &p, *m == Mode::Own);
        }
        c.body(&l.body, li.ret);
        let n = self.nclosure.get();
        self.nclosure.set(n + 1);
        let name = format!("{}.<closure {}>", self.p.fn_path(self.f), n + 1);
        let mut sig = vec![(if once { Mode::Mut } else { Mode::Ref }, env_ty)];
        sig.extend(li.params.iter().copied());
        let mut body = c.finish(BodyKind::Closure, name, e.span, params, sig);
        body.captures = li.captures.iter().zip(&caps).map(|(v, c)| (self.info.vars[v.i()].name, *c)).collect();
        body.once = once;
        body.could_own = li.once && !l.own;
        self.closures.push(Rc::new(body));
        self.span = e.span;
        self.assign(dest, Rv::Closure(self.closures.len() - 1, env, l.own));
    }
}
