//! 函数体类型检查（四）：分支、闭包、模式。
use super::check::*;
use super::check_expr::PathRes;
use super::collect::similar;
use super::infer::Var;
use super::*;
use crate::tr;

impl<'p> Checker<'p> {
    // ------------------------------------------------------------ 控制流与闭包
    pub(super) fn branch(&mut self, b: &Block, exp: Expect, join: &mut Option<Ty>) {
        let ex = match (exp, *join) { (Expect::No, Some(t)) => Expect::Has(t), (x, _) => x };
        let t = self.block(b, ex);
        let s = self.sh(t);
        if s.is_never() { return; }
        match ex {
            Expect::Discard => *join = Some(Ty::unit()),
            Expect::Has(w) => {
                if !self.has_tail(b) && !self.inf.unify(w, Ty::unit()) && !self.p.as_result(self.sh(w)).map_or(false, |(x, _)| self.inf.unify(x, Ty::unit())) {
                    let ws = self.show(w);
                    let sp = b.stmts.last().map_or(b.span, |s| s.span);
                    self.err(Diag::error("E0308", sp, tr!("this branch must produce `{ws}`, but it ends without a value", "这个分支应得到 `{ws}`，但它没有值")));
                }
                *join = Some(w);
            }
            Expect::No => *join = Some(t),
        }
    }
    pub(super) fn if_(&mut self, i: &IfExpr, exp: Expect) -> Ty {
        self.scopes.push(vec![]);
        self.cond(&i.cond);
        let Some(els) = &i.els else {
            let t = self.block(&i.then, Expect::Discard);
            let _ = t;
            self.scopes.pop();
            return Ty::unit();
        };
        let mut join = None;
        self.branch(&i.then, exp, &mut join);
        self.scopes.pop();
        if i.let_else {
            let t = self.block(els, Expect::Discard);
            if !self.sh(t).is_never() && !self.sh(t).is_error() {
                self.err(Diag::error("E0357", els.span, tr!("the `else` of a `let` must leave: `return`, `raise`, `break`, `continue` or panic", "`let` 的 `else` 部分必须离开这里：`return`、`raise`、`break`、`continue` 或 panic"))
                    .note(tr!("otherwise the names in the pattern would have no value", "否则模式里的名字就没有值")));
            }
            return join.unwrap_or(Ty::never());
        }
        self.branch(els, exp, &mut join);
        join.unwrap_or(Ty::never())
    }
    pub(super) fn match_(&mut self, m: &MatchExpr, exp: Expect) -> Ty {
        let (mode, scrut) = m.scrut.strip_mode();
        let t = self.expr(scrut, Expect::No);
        if mode.is_some() { self.out.types.insert(m.scrut.id, t); }
        if mode == Some(Mode::Mut) { self.need_mut(scrut); }
        let kind = if mode == Some(Mode::Mut) { VarKind::PatMut } else { VarKind::Let };
        let mut join = None;
        for a in &m.arms {
            self.scopes.push(vec![]);
            self.pat(&a.pat, t, kind);
            if let Some(g) = &a.guard { self.check_cond(g); }
            self.branch(&a.body, exp, &mut join);
            self.scopes.pop();
        }
        if !self.sh(t).is_error() { self.matches.push(MatchCheck { ty: t, arms: m.arms.iter().map(|a| (a.pat.clone(), a.guard.is_some())).collect(), span: scrut.span, kind: MatchKind::Match }); }
        join.unwrap_or(Ty::never())
    }
    pub(super) fn lambda(&mut self, e: &Expr, l: &Rc<Lambda>, exp: Expect) -> Ty {
        let at_once = std::mem::take(&mut self.once);
        let once = at_once && l.own;
        let want = match exp { Expect::Has(t) => { let t = self.peel_opt(t); if let TyKind::Fn(p, r) = t.kind() { Some((p.clone(), *r)) } else { None } } _ => None };
        // `(k, v) => …` 用在需要一个元组参数的地方：自动拆开
        if let Some((p, _)) = &want { if p.len() == 1 && l.params.len() > 1 && l.params.iter().all(|q| q.mode.is_none() && q.ty.is_none()) {
            let mut t = self.sh(p[0].1);
            while let TyKind::Ref(_, i) = t.kind() { t = self.sh(*i); }
            if matches!(t.kind(), TyKind::Tuple(v) if v.len() == l.params.len()) {
                let span = l.params[0].pat.span.to(l.params.last().unwrap().pat.span);
                let pat = Pat { id: crate::parser::fresh_id(), span, kind: PatKind::Tuple(l.params.iter().map(|q| q.pat.clone()).collect()) };
                let one = Lambda { params: vec![LParam { mode: None, pat, ty: None }], ..(**l).clone() };
                let x = Expr { id: crate::parser::fresh_id(), span: e.span, kind: ExprKind::Lambda(Rc::new(one)) };
                self.once = at_once;
                let t = self.expr(&x, exp);
                self.out.eta.insert(e.id, Rc::new(x));
                return t;
            }
        } }
        if let Some((p, _)) = &want { if p.len() != l.params.len() { let (a, b) = (p.len(), l.params.len()); let mut d = Diag::error("E0336", e.span, { let w = crate::base::many(a, "parameter"); tr!("this closure should take {w}, but takes {b}", "这个闭包应接受 {a} 个参数，却写了 {b} 个") });
            // `(_, own v) => v`：想拆开元组，并拿走其中一部分
            if let (1, TyKind::Tuple(v), Some(q)) = (a, p.first().map_or(TyKind::Error, |x| self.sh(x.1).kind().clone()), l.params.iter().find_map(|q| q.mode)) { if v.len() == b { let m = q.prefix().trim(); d = d.help(tr!("to take the tuple apart, put the mode in front: `{m} (a, b) => …`", "要拆开元组，把约定写在最前面：`{m} (a, b) => …`")); } }
            self.err(d); return Ty::error(); } }
        let own_ret = l.ret.as_ref().map(|t| self.resolve_ty(t));
        let ret = own_ret.or(want.as_ref().map(|w| w.1)).unwrap_or_else(|| self.inf.fresh());
        self.lambdas.push(LambdaCx { captures: vec![], ret: self.ret, free: self.inf.var_kind(ret) == Some(Var::Any), once, could_own: at_once && !l.own, span: e.span });
        let old_loops = std::mem::take(&mut self.loops);
        self.ret = ret;
        self.scopes.push(vec![]);
        let mut params = vec![];
        let mut owned = vec![];
        for (i, q) in l.params.iter().enumerate() {
            let w = want.as_ref().map(|w| w.0[i]);
            // `iter_mut()` 交出的是 `mut T`，写 `(mut x) => …` 与直接写 `x => …` 相同
            let lent = q.mode == Some(Mode::Mut) && w.map_or(false, |w| w.0 == Mode::Own && matches!(self.sh(w.1).kind(), TyKind::Ref(true, _)));
            let said = if lent { None } else { q.mode };
            let mode = said.or(w.map(|w| w.0)).unwrap_or(Mode::Ref);
            let ty = match (&q.ty, w) {
                (Some(t), w) => { let t = self.resolve_ty(t); if let Some(w) = w { if !self.inf.unify(t, w.1) { let (a, b) = (self.show(w.1), self.show(t)); self.err(Diag::error("E0308", q.pat.span, tr!("this parameter will receive `{a}`, not `{b}`", "这个参数收到的是 `{a}`，不是 `{b}`"))); } } t }
                (None, Some(w)) => w.1,
                (None, None) => self.inf.fresh(),
            };
            if let (Some(m), Some(w)) = (said, w) { if m != w.0 { let (a, b) = (w.0.prefix().trim(), m.prefix().trim()); let (a, b) = (if a.is_empty() { "look" } else { a }, if b.is_empty() { "look" } else { b }); self.err(Diag::error("E0338", q.pat.span, tr!("parameter convention must be `{a}`, not `{b}`", "参数约定应为 `{a}`，而不是 `{b}`"))); } }
            let kind = match mode { Mode::Mut => VarKind::PatMut, Mode::Own if matches!(q.pat.kind, PatKind::Bind(_)) => VarKind::ParamOwn, _ => VarKind::Let };
            self.pat(&q.pat, ty, kind);
            if mode == Mode::Own { self.owned_vars(&q.pat, &mut owned); }
            self.matches.push(MatchCheck { ty, arms: vec![(q.pat.clone(), false)], span: q.pat.span, kind: MatchKind::Bind });
            params.push((mode, ty));
        }
        if l.inline {
            // 单行 lambda：尾表达式就是值；若期望 ()，值被丢弃
            if self.sh(ret).is_unit() { self.block(&l.body, Expect::Discard); }
            else if let (Some(Var::Any), [Stmt { kind: StmtKind::Expr(x), .. }]) = (self.inf.var_kind(ret), &l.body.stmts[..]) {
                // `p => p.name`：结果是已有的位置，返回借用而不是把内容搬走
                let t = self.expr(x, Expect::No);
                let s = self.sh(t);
                if once { owned.extend(self.lambdas.last().unwrap().captures.iter().filter(|v| matches!(self.out.vars[v.i()].kind, VarKind::Let | VarKind::Var | VarKind::ParamOwn))); }
                let lend = self.is_place(x) && !matches!(s.kind(), TyKind::Ref(..) | TyKind::Infer(_) | TyKind::Error) && !self.inf.is_plain(s) && !self.owned_path(x, &owned);
                if lend { self.push_adj(x, Adjust::AutoRef(false, t)); self.coerce(x, Ty::mk_ref(false, t), ret, false); }
                else if !self.coerce(x, t, ret, false) { self.mismatch(x, t, ret); }
                self.flush(false);
            }
            else {
                let t = self.block(&l.body, Expect::Has(ret));
                if !self.has_tail(&l.body) && !self.sh(t).is_never() { let ok = self.p.as_result(self.sh(ret)).map_or(ret, |x| x.0); self.inf.unify(ok, Ty::unit()); }
            }
        } else { self.fn_body(&l.body, ret, e.span); }
        if let TyKind::Infer(_) = self.sh(ret).kind() { if self.inf.var_kind(ret) == Some(Var::Any) { self.inf.unify(ret, Ty::unit()); } }
        self.scopes.pop();
        self.loops = old_loops;
        let cx = self.lambdas.pop().unwrap();
        self.ret = cx.ret;
        let t = Ty::func(params.clone(), ret);
        self.out.lambdas.insert(e.id, LambdaInfo { params, ret, captures: cx.captures, once: at_once });
        t
    }

    /// 模式按值拿到的变量（没有经过借用）
    fn owned_vars(&self, p: &Pat, out: &mut Vec<VarId>) {
        if self.out.pat_derefs.contains_key(&p.id) { return; }
        match &p.kind {
            PatKind::Bind(_) => if let Some(PatRes::Bind(v)) = self.out.pats.get(&p.id) { out.push(*v); },
            PatKind::Tuple(v) => for q in v { self.owned_vars(q, out); },
            PatKind::Path(_, Some(a)) => for q in a { self.owned_vars(&q.1, out); },
            PatKind::Or(v) => self.owned_vars(&v[0], out),
            _ => {}
        }
    }
    fn owned_path(&self, e: &Expr, owned: &[VarId]) -> bool {
        if self.out.derefs.contains_key(&e.id) || self.out.adjusts.get(&e.id).map_or(false, |a| !a.is_empty()) { return false; }
        match &e.kind {
            ExprKind::Name(_) => matches!(self.out.res.get(&e.id), Some(Res::Local(v)) if owned.contains(v)),
            ExprKind::Field(b, _) | ExprKind::Moded(_, b) | ExprKind::Deref(b) => self.owned_path(b, owned),
            _ => false,
        }
    }

    // ------------------------------------------------------------ 模式
    pub(super) fn pat(&mut self, p: &Pat, ty: Ty, kind: VarKind) {
        let mut t = self.sh(ty);
        let mut kind = kind;
        let mut layers = vec![];
        while let TyKind::Ref(m, i) = t.kind() { layers.push(*m); t = self.sh(*i); }
        let k = layers.iter().take_while(|m| **m).count();
        if matches!(p.kind, PatKind::Bind(_)) && k < layers.len() && (kind == VarKind::PatMut || k > 0 && kind != VarKind::Var) {
            // 可以改的位置里放着一个借用：名字代表这个位置，给它赋值就是指向别处
            t = layers.split_off(k).iter().rev().fold(t, |t, m| Ty::mk_ref(*m, t));
        }
        if !layers.is_empty() {
            // 隔着借用只能看（或改），拿不到所有权；`var` 仍然要求一份自己的值
            if kind != VarKind::Var { kind = if layers.iter().all(|m| *m) { VarKind::PatMut } else { VarKind::Let }; }
            self.out.pat_derefs.insert(p.id, layers);
        }
        self.out.pat_tys.insert(p.id, t);
        match &p.kind {
            PatKind::Wild => {}
            PatKind::Bind(id) if id.name.as_str() == PROBE => { let t = self.inf.zonk(t); self.p.see(Seen::Pattern(t, self.module)); }
            PatKind::Bind(id) => {
                let n = id.name;
                if crate::parser::is_upper(&n) && self.p.lookup(self.module, n).is_some() {
                    self.err(Diag::error("E0354", id.span, tr!("`{n}` is already the name of a type, variant or constant", "`{n}` 已经是类型、变体或常量的名字")).help(tr!("give the variable another name", "变量请换一个名字")));
                }
                let v = self.declare(*id, t, kind); self.out.pats.insert(p.id, PatRes::Bind(v)); }
            PatKind::Lit(e) => { let g = self.expr(e, Expect::Has(t)); if !self.inf.unify(g, t) { self.lit_err(p, Some(e), g, t); } }
            PatKind::Range(a, b, inc) => {
                if let (Some(Some(x)), Some(Some(y))) = (a.as_ref().map(|a| super::pattern::lit_int(a)), b.as_ref().map(|b| super::pattern::lit_int(b))) { if x > y || x == y && !inc { self.err(Diag::error("E0350", p.span, tr!("this range is empty and never matches", "这个区间是空的，永远匹配不到"))); } }
                for e in [a, b].into_iter().flatten() { let g = self.expr(e, Expect::Has(t)); if !self.inf.unify(g, t) { self.lit_err(p, Some(e), g, t); return; } }
                let s = self.sh(t);
                if !(self.numeric(s) || matches!(s.kind(), TyKind::Char | TyKind::Error)) { let ts = self.show(t); self.err(Diag::error("E0350", p.span, tr!("range patterns work on numbers and characters, not `{ts}`", "区间模式只能用于数字和字符，不能用于 `{ts}`"))); }
            }
            PatKind::Tuple(v) => {
                let ts = match t.kind() {
                    TyKind::Tuple(w) if w.len() == v.len() => w.clone(),
                    TyKind::Error => vec![Ty::error(); v.len()],
                    TyKind::Infer(_) => { let w = self.inf.instantiate(v.len()); self.inf.unify(t, Ty::tuple(w.clone())); w }
                    _ => {
                        let (n, ts) = (v.len(), self.show(t));
                        self.err(Diag::error("E0351", p.span, tr!("this pattern has {n} parts, but the value is `{ts}`", "这个模式有 {n} 个部分，而值的类型是 `{ts}`")));
                        vec![Ty::error(); v.len()]
                    }
                };
                for (x, t) in v.iter().zip(ts) { self.pat(x, t, kind); }
            }
            PatKind::Or(v) => {
                let n0 = self.scopes.last().unwrap().len();
                self.pat(&v[0], t, kind);
                let binds: Vec<(Sym, VarId)> = self.scopes.last().unwrap()[n0..].to_vec();
                for alt in &v[1..] {
                    let old = self.or_binds.replace(binds.clone());
                    let n1 = self.out.vars.len();
                    let r0 = self.var_refs.len();
                    self.pat(alt, t, kind);
                    self.or_binds = old;
                    let new = self.out.vars.len() > n1;
                    let missing = binds.iter().find(|b| !self.var_refs[r0..].iter().any(|r| r.1 == b.1)).map(|b| b.0);
                    if new || missing.is_some() {
                        let n = missing.unwrap_or_else(|| self.out.vars[n1].name);
                        self.err(Diag::error("E0352", alt.span, tr!("every alternative must bind the same names; `{n}` is not in all of them", "每个分支必须绑定同样的名字；`{n}` 没有出现在所有分支里")));
                    }
                }
            }
            PatKind::Path(path, args) => self.pat_path(p, path, args.as_deref(), t, kind),
        }
    }
    pub(super) fn pat_err(&mut self, p: &Pat, g: Ty, w: Ty) { self.lit_err(p, None, g, w) }
    fn lit_err(&mut self, p: &Pat, e: Option<&Expr>, g: Ty, want: Ty) {
        let lit = e.and_then(|e| Some((e.span, self.requote(e, self.sh(want))?)));
        let (g, w) = (self.show(g), self.show(want));
        let d = Diag::error("E0353", p.span, tr!("this pattern is `{g}`, but the value is `{w}`", "这个模式是 `{g}`，而值的类型是 `{w}`"));
        self.err(match lit { Some((sp, l)) => d.fix(tr!("write `{l}`", "写成 `{l}`"), sp, l), None => d });
    }
    pub(super) fn pat_path(&mut self, p: &Pat, path: &[Ident], args: Option<&[(Option<Ident>, Pat)]>, t: Ty, kind: VarKind) {
        let last = *path.last().unwrap();
        // 先按被匹配值的类型找变体
        let mut target: Option<(AdtId, u32, Vec<Ty>)> = None;
        if let TyKind::Adt(a, s) = t.kind() {
            let d = self.p.adt(*a);
            if d.is_enum && (path.len() == 1 || path[path.len() - 2].name == d.name || path[path.len() - 2].name.as_str() == "Self") {
                if let Some(i) = d.variants.iter().position(|v| v.name == last.name) { target = Some((*a, i as u32, s.clone())); }
            }
            if target.is_none() && d.is_enum && path.len() == 1 && self.p.lookup(self.module, last.name).is_none() {
                let (n, en) = (last.name, d.name);
                let mut e = Diag::error("E0354", p.span, tr!("enum `{en}` has no variant `{n}`", "枚举 `{en}` 没有变体 `{n}`"));
                if let Some(s) = similar(&n, d.variants.iter().map(|v| v.name)) { e = e.maybe(tr!("did you mean `{s}`?", "是不是想写 `{s}`？"), last.span, s.as_str()); }
                self.err(e);
                self.pat_poison(args);
                return;
            }
        }
        if target.is_none() {
            // 按名字解析
            if path.len() == 1 && args.is_none() {
                let n = last.name;
                if self.find_var(n).is_some() {
                    self.err(Diag::error("E0354", p.span, tr!("a pattern cannot refer to the variable `{n}`", "模式里不能引用变量 `{n}`")).help(tr!("compare in a condition: `case x if x == {n}`", "要比较请写条件：`case x if x == {n}`")));
                    return;
                }
                if n.as_str() != "Self" && self.p.lookup(self.module, n).is_none() && !self.p.is_lost(self.module, n) && !self.inf.env.iter().any(|g| g.name == n) {
                    let d = self.unknown(n, p.span).help(tr!("a capitalized name in a pattern means an existing variant or constant; variables start with a lowercase letter", "模式里大写开头的名字指已有的变体或常量，新变量要用小写字母开头"));
                    self.err(d);
                    return;
                }
            }
            let mut ex = Expr { id: crate::parser::fresh_id(), span: path[0].span, kind: ExprKind::Name(path[0].name) };
            for id in &path[1..] { ex = Expr { id: crate::parser::fresh_id(), span: ex.span.to(id.span), kind: ExprKind::Field(Box::new(ex), *id) }; }
            match self.try_path(&ex, true) {
                Some(PathRes::Variant(a, v, s)) => { let n = self.p.adt(a).generics.len(); let s = s.unwrap_or_else(|| self.inf.instantiate(n)); target = Some((a, v, s)); }
                Some(PathRes::Ty(ty, _)) if matches!(ty.kind(), TyKind::Adt(a, _) if !self.p.adt(*a).is_enum) => { let TyKind::Adt(a, s) = ty.kind() else { unreachable!() }; target = Some((*a, 0, s.clone())); }
                Some(PathRes::Def(Def::Const(c))) => {
                    let ct = self.p.consts[c.i()].ty;
                    if !self.inf.unify(ct, t) { self.pat_err(p, ct, t); }
                    self.out.pats.insert(p.id, PatRes::Const(c));
                    return;
                }
                Some(PathRes::Error) | None => { self.pat_poison(args); return; }
                _ => { let n = last.name; self.err(Diag::error("E0354", p.span, tr!("`{n}` cannot be used as a pattern", "`{n}` 不能用作模式"))); self.pat_poison(args); return; }
            }
        }
        let (a, v, s) = target.unwrap();
        let d = self.p.adt(a);
        let vt = Ty::adt(a, s.clone());
        if !self.inf.unify(vt, t) { self.pat_err(p, vt, t); self.pat_poison(args); return; }
        self.p.record(last.span, Target::Def(if d.is_enum { Def::Variant(a, v) } else { Def::Adt(a) }));
        self.out.pats.insert(p.id, if d.is_enum { PatRes::Variant(a, v) } else { PatRes::Struct(a) });
        let fs = &d.variants[v as usize].fields;
        let n = last.name;
        let Some(args) = args else {
            if !fs.is_empty() {
                let u = vec!["_"; fs.len()].join(", ");
                self.err(Diag::error("E0355", p.span, tr!("variant `{n}` carries data", "变体 `{n}` 带有数据")).fix(tr!("write `{n}({u})` to ignore it", "要忽略数据请写 `{n}({u})`"), p.span.end(), format!("({})", u)));
            }
            return;
        };
        let any_named = args.iter().any(|a| a.0.is_some());
        if !any_named && args.len() != fs.len() {
            let (g, w) = (args.len(), fs.len());
            let names: Vec<_> = fs.iter().map(|f| f.name.to_string()).collect();
            let names = names.join(", ");
            self.err(Diag::error("E0355", p.span, { let fs = crate::base::many(w, "field"); tr!("`{n}` has {fs}, but the pattern has {g}", "`{n}` 有 {w} 个字段，模式里写了 {g} 个") }).help(tr!("fields: {names}", "字段：{names}")));
        }
        for (i, (nm, q)) in args.iter().enumerate() {
            let idx = match nm { Some(id) => fs.iter().position(|f| f.name == id.name), None => Some(i) };
            match idx.and_then(|i| fs.get(i)) {
                Some(f) => { if let Some(id) = nm { self.p.record(id.span, Target::Field(a, v, idx.unwrap() as u32)); } self.pat(q, f.ty.subst(&s), kind) }
                None => { if let Some(id) = nm { let x = id.name; self.err(Diag::error("E0330", id.span, tr!("`{n}` has no field `{x}`", "`{n}` 没有字段 `{x}`"))); } self.pat(q, Ty::error(), kind) }
            }
        }
    }
    pub(super) fn pat_poison(&mut self, args: Option<&[(Option<Ident>, Pat)]>) { for (_, q) in args.into_iter().flatten() { self.pat(q, Ty::error(), VarKind::Let); } }
}
