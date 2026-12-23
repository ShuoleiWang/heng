//! AST → MIR（三）：模式测试与绑定。
use super::build::*;
use super::*;

/// 被匹配的对象
pub(super) enum Scrut {
    Place(Place, bool),
    /// `match (a, b)`：元组字面量逐个借用，不必真的搬进元组
    Tuple(Vec<(Place, bool)>),
}
impl Scrut {
    pub(super) fn by_move(&self) -> bool { match self { Scrut::Place(_, m) => *m, Scrut::Tuple(v) => v.iter().any(|x| x.1) } }
}

impl<'p> Bx<'p> {
    fn layers(&self, p: &Pat) -> usize { self.info.pat_derefs.get(&p.id).map_or(0, |v| v.len()) }
    /// (位置, 是否可以搬走内容)
    pub(super) fn scrut_place(&mut self, e: &Expr) -> (Place, bool) {
        let (mode, x) = e.strip_mode();
        match mode {
            Some(Mode::Mut) => (self.place(x, true), false),
            Some(Mode::Ref) => (self.place(x, false), false),
            Some(Mode::Own) => (self.place(x, false), true),
            None => { let p = self.place(x, false); let m = self.temp_rooted(&p); (p, m) }
        }
    }
    pub(super) fn scrut(&mut self, e: &Expr, pats: &[&Pat]) -> Scrut {
        if let ExprKind::Tuple(v) = &e.kind {
            fn whole(p: &Pat) -> bool { match &p.kind { PatKind::Bind(_) => true, PatKind::Or(v) => v.iter().any(whole), _ => false } }
            if self.info.adjusts.get(&e.id).is_none() && !pats.iter().any(|p| whole(p)) { return Scrut::Tuple(v.iter().map(|x| match x.strip_mode().0 {
                // 元组里的 `ref x` 是一个引用值，模式的类型也带着这一层
                Some(Mode::Ref | Mode::Mut) => (self.place(x, false), true),
                _ => self.scrut_place(x),
            }).collect()); }
        }
        let (p, m) = self.scrut_place(e);
        Scrut::Place(p, m)
    }
    pub(super) fn cache_disc(&mut self, s: &Scrut) {
        let places: Vec<Place> = match s { Scrut::Place(p, _) => vec![p.clone()], Scrut::Tuple(v) => v.iter().map(|x| x.0.clone()).collect() };
        for p in places {
            if let TyKind::Adt(a, _) = self.place_ty(&p).kind() {
                if self.p.adt(*a).is_enum {
                    let d = self.temp(Ty::int());
                    self.assign(&Place::local(d), Rv::Disc(p.clone()));
                    self.discs.push((p, d));
                }
            }
        }
    }
    pub(super) fn clear_discs(&mut self) { self.discs.clear(); }

    /// 含绑定的或模式展开成多个备选
    pub(super) fn expand(&self, p: &Pat) -> Vec<Pat> {
        fn binds(p: &Pat) -> bool { match &p.kind { PatKind::Bind(_) => true, PatKind::Or(v) | PatKind::Tuple(v) => v.iter().any(binds), PatKind::Path(_, Some(a)) => a.iter().any(|x| binds(&x.1)), _ => false } }
        if !binds(p) { return vec![p.clone()]; }
        fn product(lists: Vec<Vec<Pat>>) -> Vec<Vec<Pat>> {
            lists.into_iter().fold(vec![vec![]], |acc, l| acc.iter().flat_map(|a| l.iter().map(move |x| { let mut a = a.clone(); a.push(x.clone()); a })).collect())
        }
        match &p.kind {
            PatKind::Or(v) => v.iter().flat_map(|x| self.expand(x)).collect(),
            PatKind::Tuple(v) => product(v.iter().map(|x| self.expand(x)).collect()).into_iter().map(|v| Pat { kind: PatKind::Tuple(v), ..*p }).collect(),
            PatKind::Path(n, Some(a)) => product(a.iter().map(|x| self.expand(&x.1)).collect()).into_iter().map(|v| Pat { kind: PatKind::Path(n.clone(), Some(a.iter().zip(v).map(|(x, q)| (x.0, q)).collect())), ..*p }).collect(),
            _ => vec![p.clone()],
        }
    }

    // ------------------------------------------------------------ 测试
    pub(super) fn test_s(&mut self, p: &Pat, s: &Scrut, fail: B) {
        match (s, &p.kind) {
            (Scrut::Place(pl, _), _) => self.test(p, pl, fail),
            (Scrut::Tuple(v), PatKind::Tuple(ps)) => for (q, (pl, _)) in ps.iter().zip(v) { self.test(q, pl, fail) },
            (Scrut::Tuple(_), PatKind::Or(ps)) => self.any_of(ps, fail, &mut |b, q, f| b.test_s(q, s, f)),
            _ => {}
        }
    }
    fn any_of(&mut self, ps: &[Pat], fail: B, f: &mut dyn FnMut(&mut Self, &Pat, B)) {
        let ok = self.new_block();
        for (i, q) in ps.iter().enumerate() {
            let next = if i + 1 == ps.len() { fail } else { self.new_block() };
            f(self, q, next);
            self.goto(ok);
            self.cur = next;
        }
        self.cur = ok;
    }
    fn check(&mut self, r: Rv, fail: B) {
        let c = self.temp(Ty::bool());
        self.assign(&Place::local(c), r);
        let ok = self.new_block();
        self.term(Term::If(Operand::Copy(Place::local(c)), ok, fail));
        self.cur = ok;
    }
    /// 位置里的值与表达式/常量相等
    fn check_eq(&mut self, pl: &Place, ty: Ty, rhs: Operand, fail: B) {
        if ty.is_scalar() { return self.check(Rv::Cmp(CmpOp::Eq, Operand::Copy(pl.clone()), rhs), fail); }
        let c = self.temp(Ty::bool());
        let rhs = match rhs {
            Operand::Const(Const::Str(s)) => Operand::Const(Const::StrRef(s)),
            Operand::Copy(p) | Operand::Move(p) => Operand::Ref(false, p),
            o => { let t = self.temp(ty); self.assign(&Place::local(t), Rv::Use(o)); Operand::Ref(false, Place::local(t)) }
        };
        let eq = self.p.tr(self.p.lang_trait("Eq")).methods[0];
        self.push(SK::Call(Place::local(c), FnRef::Trait(eq, vec![ty]), vec![Operand::Ref(false, pl.clone()), rhs]));
        let ok = self.new_block();
        self.term(Term::If(Operand::Copy(Place::local(c)), ok, fail));
        self.cur = ok;
    }
    pub(super) fn field_pats<'a>(&self, a: AdtId, v: u32, args: Option<&'a [(Option<Ident>, Pat)]>) -> Vec<(u32, &'a Pat)> {
        let fs = &self.p.adt(a).variants[v as usize].fields;
        args.into_iter().flatten().enumerate().map(|(i, (n, q))| (n.and_then(|n| fs.iter().position(|f| f.name == n.name)).unwrap_or(i) as u32, q)).collect()
    }
    pub(super) fn test(&mut self, p: &Pat, pl: &Place, fail: B) {
        let mut pl = pl.clone();
        for _ in 0..self.layers(p) { pl = pl.deref(); }
        let ty = self.info.pat_tys.get(&p.id).copied().unwrap_or(Ty::error());
        match &p.kind {
            PatKind::Wild | PatKind::Bind(_) => {}
            PatKind::Lit(e) => { let v = self.value(e); self.check_eq(&pl, ty, v, fail); }
            PatKind::Range(a, b, inc) => {
                if let Some(a) = a { let x = self.value(a); self.check(Rv::Cmp(CmpOp::Ge, Operand::Copy(pl.clone()), x), fail); }
                if let Some(b) = b { let y = self.value(b); self.check(Rv::Cmp(if *inc { CmpOp::Le } else { CmpOp::Lt }, Operand::Copy(pl), y), fail); }
            }
            PatKind::Tuple(v) => for (i, q) in v.iter().enumerate() { self.test(q, &pl.field(i as u32), fail) },
            PatKind::Or(v) => { let pl2 = pl; self.any_of(v, fail, &mut |b, q, f| b.test(q, &pl2, f)) }
            PatKind::Path(_, args) => match self.info.pats.get(&p.id).cloned() {
                Some(PatRes::Variant(a, v)) => {
                    if self.p.adt(a).variants.len() > 1 {
                        let d = match self.discs.iter().find(|x| x.0 == pl) { Some(x) => x.1, None => { let d = self.temp(Ty::int()); self.assign(&Place::local(d), Rv::Disc(pl.clone())); d } };
                        self.check(Rv::Cmp(CmpOp::Eq, Operand::Copy(Place::local(d)), Operand::int(v as i64)), fail);
                    }
                    for (i, q) in self.field_pats(a, v, args.as_deref()) { self.test(q, &pl.variant(v, i), fail); }
                }
                Some(PatRes::Struct(a)) => for (i, q) in self.field_pats(a, 0, args.as_deref()) { self.test(q, &pl.field(i), fail); },
                Some(PatRes::Const(c)) => { let f = self.p.consts[c.i()].func; let t = self.temp(ty); self.push(SK::Call(Place::local(t), FnRef::Fn(f, vec![]), vec![])); self.check_eq(&pl, ty, Operand::Copy(Place::local(t)), fail); }
                _ => {}
            },
        }
    }

    // ------------------------------------------------------------ 绑定
    fn alias_of(&self, v: VarId, by_move: bool) -> Option<bool> {
        let i = &self.info.vars[v.i()];
        match i.kind {
            VarKind::PatMut => Some(true),
            _ if self.plain(i.ty) => None,
            VarKind::Var | VarKind::ParamOwn => None,
            _ if by_move => None,
            _ => Some(false),
        }
    }
    /// 为模式里的变量准备存储（或模式的各个备选共用）
    pub(super) fn pat_vars(&mut self, p: &Pat, by_move: bool) {
        let by_move = by_move && self.layers(p) == 0;
        match &p.kind {
            PatKind::Bind(_) => if let Some(PatRes::Bind(v)) = self.info.pats.get(&p.id).cloned() { let a = self.alias_of(v, by_move); self.declare(v, a); },
            PatKind::Tuple(v) => for q in v { self.pat_vars(q, by_move) },
            PatKind::Or(v) => self.pat_vars(&v[0], by_move),
            PatKind::Path(_, Some(a)) => for q in a { self.pat_vars(&q.1, by_move) },
            _ => {}
        }
    }
    pub(super) fn pat_vars_s(&mut self, p: &Pat, s: &Scrut, moves: bool) {
        match (s, &p.kind) {
            (Scrut::Place(_, m), _) => self.pat_vars(p, *m && moves),
            (Scrut::Tuple(v), PatKind::Tuple(ps)) => for (q, (_, m)) in ps.iter().zip(v) { self.pat_vars(q, *m && moves) },
            (Scrut::Tuple(_), PatKind::Or(ps)) => self.pat_vars_s(&ps[0], s, moves),
            _ => {}
        }
    }
    /// 模式里绑定的全部变量
    pub(super) fn pat_ids(&self, p: &Pat) -> Vec<VarId> {
        match &p.kind {
            PatKind::Bind(_) => match self.info.pats.get(&p.id) { Some(PatRes::Bind(v)) => vec![*v], _ => vec![] },
            PatKind::Tuple(v) => v.iter().flat_map(|q| self.pat_ids(q)).collect(),
            PatKind::Or(v) => self.pat_ids(&v[0]),
            PatKind::Path(_, Some(a)) => a.iter().flat_map(|q| self.pat_ids(&q.1)).collect(),
            _ => vec![],
        }
    }
    /// 是否有绑定会搬走内容
    fn takes(&self, p: &Pat, by_move: bool) -> bool {
        if !by_move || self.layers(p) > 0 { return false; }
        match &p.kind {
            PatKind::Bind(_) => match self.info.pats.get(&p.id) { Some(PatRes::Bind(v)) => { let i = &self.info.vars[v.i()]; i.kind != VarKind::PatMut && !self.plain(i.ty) } _ => false },
            PatKind::Tuple(v) => v.iter().any(|q| self.takes(q, true)),
            PatKind::Path(_, Some(a)) => a.iter().any(|q| self.takes(&q.1, true)),
            _ => false,
        }
    }
    /// 声明变量并绑定
    pub(super) fn bind_all(&mut self, p: &Pat, pl: &Place, by_move: bool) { self.pat_vars(p, by_move); self.bind_all_at(p, pl, pl, by_move); }
    /// 绑定；若搬走了部分内容，其余部分立即释放，root 整体视为已移走
    pub(super) fn bind_all_at(&mut self, p: &Pat, pl: &Place, root: &Place, by_move: bool) {
        let t = self.takes(p, by_move);
        self.bind(p, pl, by_move, t);
        if t && !matches!(p.kind, PatKind::Bind(_)) || t && pl != root { self.push(SK::Forget(root.clone())); }
    }
    pub(super) fn bind_s(&mut self, p: &Pat, s: &Scrut, moves: bool) {
        match (s, &p.kind) {
            (Scrut::Place(pl, m), _) => self.bind_all_at(p, pl, pl, *m && moves),
            (Scrut::Tuple(v), PatKind::Tuple(ps)) => for (q, (pl, m)) in ps.iter().zip(v) { self.bind_all_at(q, pl, pl, *m && moves) },
            _ => {}
        }
    }
    /// 位置要经过只读借用才能到达
    fn only_look(&self, pl: &Place) -> bool {
        let t = self.locals[pl.local as usize].ty;
        pl.proj.iter().enumerate().any(|(k, x)| *x == Proj::Deref && matches!(proj_ty(self.p, t, &pl.proj[..k]).kind(), TyKind::Ref(false, _)))
    }
    /// clean：未绑定的部分需要就地释放
    pub(super) fn bind(&mut self, p: &Pat, pl: &Place, by_move: bool, clean: bool) {
        let n = self.layers(p);
        let mut pl = pl.clone();
        for _ in 0..n { pl = pl.deref(); }
        let (by_move, clean) = (by_move && n == 0, clean && n == 0);
        let rest = |s: &mut Self, pl: &Place| if clean && s.p.needs_drop(s.place_ty(pl)) { s.push(SK::Drop(pl.clone())); };
        match &p.kind {
            PatKind::Bind(_) => {
                let Some(PatRes::Bind(v)) = self.info.pats.get(&p.id).cloned() else { return };
                self.span = p.span;
                let l = self.vars[&v].local;
                let own = !self.locals[l as usize].alias;
                let d = Place::local(l);
                if own { let t = self.var_ty(v); let o = self.use_place(pl, t); self.assign(&d, Rv::Use(o)); }
                else {
                    let mut m = matches!(self.locals[l as usize].ty.kind(), TyKind::Ref(true, _));
                    // `xs.iter_mut().filter(p => p.age > 1)`：里面虽然是 `mut P`，外面却只是借来看的，得到的也就只能看
                    if let (true, TyKind::Ref(_, t)) = (m && self.only_look(&pl), self.locals[l as usize].ty.kind()) {
                        self.locals[l as usize].ty = Ty::mk_ref(false, *t);
                        m = false;
                    }
                    self.assign(&d, Rv::Use(Operand::Ref(m, pl)));
                }
            }
            PatKind::Tuple(v) => for (i, q) in v.iter().enumerate() { self.bind(q, &pl.field(i as u32), by_move, clean) },
            PatKind::Path(_, args) => match self.info.pats.get(&p.id).cloned() {
                Some(PatRes::Variant(a, v)) => {
                    let fs = self.field_pats(a, v, args.as_deref());
                    for i in 0..self.p.adt(a).variants[v as usize].fields.len() as u32 {
                        let f = pl.variant(v, i);
                        match fs.iter().find(|x| x.0 == i) { Some((_, q)) => self.bind(q, &f, by_move, clean), None => rest(self, &f) }
                    }
                }
                Some(PatRes::Struct(a)) => {
                    let fs = self.field_pats(a, 0, args.as_deref());
                    for i in 0..self.p.adt(a).variants[0].fields.len() as u32 {
                        let f = pl.field(i);
                        match fs.iter().find(|x| x.0 == i) { Some((_, q)) => self.bind(q, &f, by_move, clean), None => rest(self, &f) }
                    }
                }
                _ => rest(self, &pl),
            },
            PatKind::Wild | PatKind::Lit(_) | PatKind::Range(..) | PatKind::Or(_) => rest(self, &pl),
        }
    }
}
