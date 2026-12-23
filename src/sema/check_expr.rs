//! 函数体类型检查（二）：表达式、名字与路径、字段与方法查找。
use super::check::*;
use super::collect::similar;
use super::infer::{Solved, Var};
use super::*;
use crate::tr;

pub(super) enum PathRes { Def(Def), Ty(Ty, bool), Variant(AdtId, u32, Option<Vec<Ty>>), Fn(FnId, Vec<Ty>), TraitFn(TraitId, FnId, Ty), Error }
pub(super) enum Found { Inherent(FnId, Vec<Ty>), Trait(TraitRef, FnId) }

impl<'p> Checker<'p> {
    // ------------------------------------------------------------ 表达式
    pub(super) fn expr(&mut self, e: &Expr, exp: Expect) -> Ty {
        let t = self.expr_inner(e, exp);
        let mut t = self.sh(t);
        // 引用值自动解引用（显式 ref/mut 除外）
        if !matches!(e.kind, ExprKind::Moded(..)) {
            let mut layers = vec![];
            while let TyKind::Ref(m, i) = t.kind() { layers.push(*m); t = self.sh(*i); }
            if !layers.is_empty() { self.out.derefs.insert(e.id, layers); }
        }
        self.out.types.insert(e.id, t);
        t
    }
    pub(super) fn hint_num(&self, exp: Expect) -> Option<Ty> {
        let Expect::Has(mut t) = exp else { return None };
        for _ in 0..4 {
            t = self.sh(t);
            if let Some(i) = self.p.as_option(t) { t = i } else if let Some((i, _)) = self.p.as_result(t) { t = i } else if let TyKind::Ref(_, i) = t.kind() { t = *i } else { break }
        }
        if self.numeric(t) { Some(t) } else { None }
    }
    pub(super) fn expr_inner(&mut self, e: &Expr, exp: Expect) -> Ty {
        match &e.kind {
            ExprKind::Int(v, suf) => {
                self.lits.push((e.id, *v, false, e.span));
                if let Some(s) = suf { let Some(Def::Prim(k)) = self.p.lookup(self.module, *s) else { return Ty::int() }; return self.p.apply_ty(Def::Prim(k), vec![], e.span, &mut || None); }
                self.hint_num(exp).unwrap_or_else(|| self.inf.fresh_kind(Var::Int))
            }
            ExprKind::Float(_, suf) => {
                if let Some(s) = suf { return if s.as_str() == "f32" { Ty::new(TyKind::Float(32)) } else { Ty::float() }; }
                match self.hint_num(exp) { Some(t) if t.is_float() || self.inf.var_kind(t) == Some(Var::Float) => t, _ => self.inf.fresh_kind(Var::Float) }
            }
            ExprKind::Bool(_) => Ty::bool(),
            ExprKind::Char(c) => {
                // ASCII 字符字面量可以当 u8 用：s[i] == '('
                if let Expect::Has(t) = exp { if self.sh(t) == Ty::u8() && c.is_ascii() { return Ty::u8(); } }
                Ty::char()
            }
            ExprKind::Str(_) => self.p.str_ty(),
            ExprKind::FStr(parts) => {
                for x in parts { if let FPart::Expr(x, _) = x { let t = self.expr(x, Expect::No); self.need_trait("Show", t, x.span); } }
                self.p.str_ty()
            }
            ExprKind::Name(n) => self.name(e, *n, exp),
            ExprKind::Field(b, id) => self.field(e, b, *id, exp),
            ExprKind::Index(b, args) => self.index(e, b, args, exp),
            ExprKind::Call(f, args) => self.call(e, f, args, exp),
            ExprKind::Binary(op, a, b) => self.binary(e, *op, a, b, exp),
            ExprKind::Unary(op, a) => self.unary(e, *op, a, exp),
            ExprKind::And(a, b) | ExprKind::Or(a, b) => { self.check_cond(a); self.check_cond(b); Ty::bool() }
            ExprKind::Compare(a, rest) => self.compare(a, rest),
            ExprKind::Range(a, b, _) => {
                for x in [a, b].into_iter().flatten() { self.check(x, Ty::int(), false); }
                if a.is_none() || b.is_none() { self.err(Diag::error("E0319", e.span, tr!("open ranges can only be used for slicing, like `xs[1..]`", "开放区间只能用于切片，例如 `xs[1..]`"))); return Ty::error(); }
                Ty::adt(self.p.lang_adt("Range"), vec![])
            }
            ExprKind::Cast(a, te) => self.cast(e, a, te),
            ExprKind::Try(a) => self.try_(e, a),
            ExprKind::Coalesce(a, b) => {
                let t = self.expr(a, match exp { Expect::Has(t) => Expect::Has(self.p.option(t)), x => x });
                let s = self.sh(t);
                let inner = match (self.p.as_option(s), self.p.as_result(s)) {
                    (Some(i), _) | (None, Some((i, _))) => i,
                    _ => {
                        if !s.is_error() { let g = self.show(t); self.err(Diag::error("E0320", a.span, tr!("`??` needs an optional value, but this is `{g}`", "`??` 左边必须是可能缺失的值，而这里是 `{g}`")).help(tr!("this value is always present; remove `??`", "这个值一定存在，去掉 `??` 即可"))); }
                        self.expr(b, Expect::No);
                        return Ty::error();
                    }
                };
                let i = self.sh(inner);
                if let TyKind::Ref(_, u) = i.kind() { self.check(b, *u, true); } else { self.check(b, inner, false); }
                inner
            }
            ExprKind::Tuple(v) => {
                let hints: Vec<Option<Ty>> = match exp { Expect::Has(t) => match self.sh(t).kind() { TyKind::Tuple(w) if w.len() == v.len() => w.iter().map(|t| Some(*t)).collect(), _ => vec![None; v.len()] }, _ => vec![None; v.len()] };
                let ts = v.iter().zip(hints).map(|(x, h)| self.elem(x, h)).collect();
                Ty::tuple(ts)
            }
            ExprKind::List(v) => {
                let h = match exp { Expect::Has(t) => { let t = self.peel_opt(t); if let TyKind::Adt(a, w) = t.kind() { if *a == self.p.lang_adt("List") { Some(w[0]) } else { None } } else { None } } _ => None };
                let t = h.unwrap_or_else(|| self.inf.fresh());
                for x in v { self.elem_into(x, t); }
                self.p.list(t)
            }
            ExprKind::MapLit(v) => {
                let (map, set) = (self.p.lang_adt("Map"), self.p.lang_adt("Set"));
                let h = match exp { Expect::Has(t) => { let t = self.peel_opt(t); if let TyKind::Adt(a, w) = t.kind() { if *a == map { Some((w[0], w[1])) } else if *a == set && v.is_empty() { return t; } else { None } } else { None } } _ => None };
                let (k, vt) = h.unwrap_or_else(|| (self.inf.fresh(), self.inf.fresh()));
                for (a, b) in v { self.elem_into(a, k); self.elem_into(b, vt); }
                let g = self.p.adt(map).generics.clone();
                self.oblige(&g, &[k, vt], e.span, None);
                Ty::adt(map, vec![k, vt])
            }
            ExprKind::SetLit(v) => {
                let set = self.p.lang_adt("Set");
                let t = match exp { Expect::Has(t) => { let t = self.peel_opt(t); if let TyKind::Adt(a, w) = t.kind() { if *a == set { w[0] } else { self.inf.fresh() } } else { self.inf.fresh() } } _ => self.inf.fresh() };
                for x in v { self.elem_into(x, t); }
                let g = self.p.adt(set).generics.clone();
                self.oblige(&g, &[t], e.span, None);
                Ty::adt(set, vec![t])
            }
            ExprKind::Comp(kind, clauses) => self.scoped(|s| {
                for c in clauses { match c { CompClause::For(p, it) => { let id = p.id; s.for_head(p, it, id); } CompClause::If(c) => s.check_cond(c) } }
                let hint = |s: &Self, n: &str| match exp { Expect::Has(t) => { let t = s.peel_opt(t); if let TyKind::Adt(a, w) = t.kind() { if *a == s.p.lang_adt(n) { Some(w.clone()) } else { None } } else { None } } _ => None };
                match kind {
                    CompKind::List(x) => { let h = hint(s, "List").map(|w| w[0]); let t = s.elem(x, h); s.p.list(t) }
                    CompKind::Set(x) => { let h = hint(s, "Set").map(|w| w[0]); let t = s.elem(x, h); let a = s.p.lang_adt("Set"); let g = s.p.adt(a).generics.clone(); s.oblige(&g, &[t], e.span, None); Ty::adt(a, vec![t]) }
                    CompKind::Map(k, v) => { let h = hint(s, "Map"); let a = s.elem(k, h.as_ref().map(|w| w[0])); let b = s.elem(v, h.as_ref().map(|w| w[1])); let m = s.p.lang_adt("Map"); let g = s.p.adt(m).generics.clone(); s.oblige(&g, &[a, b], e.span, None); Ty::adt(m, vec![a, b]) }
                }
            }),
            ExprKind::Error => Ty::error(),
            ExprKind::Lambda(l) => self.lambda(e, l, exp),
            ExprKind::If(i) => self.if_(i, exp),
            ExprKind::Match(m) => self.match_(m, exp),
            ExprKind::Unsafe(b) => { let old = std::mem::replace(&mut self.in_unsafe, true); let t = self.block(b, exp); self.in_unsafe = old; t }
            ExprKind::Moded(m, a) => {
                let h = match exp {
                    Expect::Has(t) => match self.sh(t).kind() {
                        // `ref id(ref s)`：结果可能本来就是借用，不能按里面的值去推断泛型参数
                        TyKind::Ref(..) if matches!(a.kind, ExprKind::Call(..)) => Expect::No,
                        TyKind::Ref(_, i) => Expect::Has(*i),
                        // 还不知道要什么类型：它会是借用，而不是里面的值
                        TyKind::Infer(_) if *m != Mode::Own => Expect::No,
                        _ => exp,
                    },
                    _ => exp,
                };
                let t = self.expr(a, h);
                match m { Mode::Own => t, Mode::Ref => Ty::mk_ref(false, t), Mode::Mut => { self.need_mut(a); Ty::mk_ref(true, t) } }
            }
            ExprKind::Deref(b) => {
                let h = match exp { Expect::Has(_) => Expect::No, x => x };
                let t = self.expr(b, h);
                if let Some((f, fm, s, n)) = self.deref_step(t) { self.push_adj(b, Adjust::Deref(f, fm, s, n)); return n; }
                let t = self.sh(t);
                if t.is_error() || t.is_never() { return t; }
                let ts = self.show(t);
                let star = Span { file: e.span.file, lo: e.span.lo, hi: e.span.lo + 1 };
                let raw = matches!(t.kind(), TyKind::Ptr(_));
                let d = Diag::error("E0356", e.span, if raw { tr!("`*` cannot be used on a raw pointer", "裸指针不能用 `*`") } else { tr!("`{ts}` is not a pointer, so `*` cannot be used", "`{ts}` 不是指针，不能用 `*`") });
                self.err(if self.out.derefs.contains_key(&b.id) { d.fix(tr!("borrowed values are used directly; remove the `*`", "借来的值可以直接使用，去掉 `*` 即可"), star, "") }
                    else if raw { d.help(tr!("use `p.get()`, `p.read()` or `p.write(v)`", "请用 `p.get()`、`p.read()` 或 `p.write(v)`")) }
                    else { d });
                Ty::error()
            }
            ExprKind::Return(v) => {
                let ret = self.ret;
                match v {
                    Some(v) => { let in_ref = matches!(self.sh(ret).kind(), TyKind::Ref(..)); if self.sh(ret).is_unit() { let t = self.expr(v, Expect::Discard); if !self.sh(t).is_unit() && !self.sh(t).is_never() { self.err(Diag::error("E0321", v.span, tr!("this function does not return a value", "这个函数没有返回值")).help(tr!("declare a return type: `-> Type`", "请声明返回类型：`-> 类型`"))); } } else { self.check(v, ret, in_ref); } }
                    None => {
                        let r = self.sh(ret);
                        let ok = self.inf.unify(ret, Ty::unit()) || self.p.as_result(r).map_or(false, |(t, _)| self.inf.unify(t, Ty::unit()));
                        if !ok { let t = self.show(ret); self.err(Diag::error("E0321", e.span, tr!("`return` needs a value of type `{t}`", "`return` 需要一个 `{t}` 类型的值"))); }
                    }
                }
                Ty::never()
            }
            ExprKind::Raise(v) => {
                self.lambda_fails(false);
                let r = self.sh(self.ret);
                let Some((_, et)) = self.p.as_result(r) else {
                    self.expr(v, Expect::No);
                    let t = self.show(self.ret);
                    let fix = if r.is_unit() { "()!".to_string() } else { format!("{}!", t) };
                    let d = Diag::error("E0322", e.span, tr!("`raise` can only be used in a function that may fail", "`raise` 只能用在声明了可能失败的函数里"));
                    self.err(if self.lambdas.is_empty() { d.help(tr!("change the return type to `{fix}`", "把返回类型改成 `{fix}`")) } else { d.help(self.closure_cannot_fail()) });
                    return Ty::never();
                };
                let t = self.expr(v, Expect::Has(et));
                if self.inf.unify(t, et) { return Ty::never(); }
                self.conv_err(e, v.span, t, et);
                Ty::never()
            }
            ExprKind::Break | ExprKind::Continue => {
                match self.loops.last_mut() {
                    Some(l) => if matches!(e.kind, ExprKind::Break) { *l = true; },
                    None => self.err(Diag::error("E0323", e.span, tr!("this is only allowed inside a loop", "这个只能写在循环里"))),
                }
                Ty::never()
            }
            ExprKind::Assert(c, m) => {
                self.check_cond(c);
                if let ExprKind::Compare(a, r) = &c.kind { if r.len() == 1 { let _ = a; } }
                if let Some(m) = m { let s = self.p.str_ty(); self.check(m, s, true); }
                Ty::unit()
            }
            ExprKind::TypeLit(t) => { self.err(Diag::error("E0324", t.span, tr!("a type cannot be used as a value", "类型不能当作值使用"))); Ty::error() }
        }
    }
    /// 闭包没写返回类型时，里面的 `?` 和 `raise` 说明它可能失败（对 Option 用 `?` 则说明结果可能不存在）
    pub(super) fn lambda_fails(&mut self, opt: bool) {
        if self.lambdas.is_empty() || self.inf.var_kind(self.ret) != Some(Var::Any) { return; }
        let v = self.inf.fresh();
        let t = if opt { self.p.option(v) } else { self.p.result(v, self.p.error_ty()) };
        self.inf.unify(self.ret, t);
    }
    pub(super) fn closure_cannot_fail(&self) -> String {
        if self.lambdas.last().map_or(false, |l| l.free) {
            let t = self.show(self.ret);
            return tr!("an earlier `return` made the result `{t}`; write a local function with its type instead: `fn name(…) -> {t}!:`", "前面的 `return` 已经让结果类型成为 `{t}`；请改成写明类型的局部函数：`fn 名字(…) -> {t}!:`");
        }
        tr!("whoever calls this closure does not expect it to fail; use a `for` loop, or handle the error here", "调用这个闭包的一方不接受失败：改用 `for` 循环，或就在这里处理错误")
    }
    pub(super) fn peel_opt(&self, t: Ty) -> Ty { let t = self.sh(t); if let Some(i) = self.p.as_option(t) { return self.sh(i); } if let Some((i, _)) = self.p.as_result(t) { return self.sh(i); } t }
    /// 容器元素：类型已知
    pub(super) fn elem_into(&mut self, x: &Expr, t: Ty) {
        let got = self.expr(x, Expect::Has(t));
        if self.coerce(x, got, t, false) { return; }
        // 整数与浮点混写：[1, 2.5]
        let (g, w) = (self.sh(got), self.sh(t));
        if self.numeric(g) && self.numeric(w) && w.is_float() && g.is_int() { self.push_adj(x, Adjust::ToFloat(w)); return; }
        self.mismatch(x, got, t);
    }
    pub(super) fn elem(&mut self, x: &Expr, hint: Option<Ty>) -> Ty {
        match hint { Some(h) => { self.elem_into(x, h); h } None => { let t = self.expr(x, Expect::No); if self.sh(t).is_never() { self.inf.fresh() } else { t } } }
    }
    pub(super) fn conv_err(&mut self, e: &Expr, span: Span, from: Ty, to: Ty) -> bool {
        // 任何可显示的错误都能转成标准 Error
        let ts = self.sh(to);
        if ts == self.p.error_ty() {
            let f = self.p.lang_fn("error_from");
            self.need_trait("Show", from, span);
            self.out.tries.insert(e.id, TryInfo { is_option: false, conv: Some((f, vec![from])), ret: self.ret });
            return true;
        }
        let (a, b) = (self.show(from), self.show(to));
        self.err(Diag::error("E0325", span, tr!("this error has type `{a}`, but the function fails with `{b}`", "这里的错误类型是 `{a}`，而函数声明的错误类型是 `{b}`")).help(tr!("convert it, or use the general `T!` return type", "请转换一下，或把返回类型改为通用的 `T!`")));
        false
    }

    // ------------------------------------------------------------ 名字与路径
    pub(super) fn use_var(&mut self, e: &Expr, v: VarId) -> Ty {
        self.out.res.insert(e.id, Res::Local(v));
        self.out.vars[v.i()].used = true;
        let d = self.out.vars[v.i()].depth;
        for l in &mut self.lambdas[d..] { if !l.captures.contains(&v) { l.captures.push(v); } }
        self.var_refs.push((e.span, v));
        self.out.vars[v.i()].ty
    }
    pub(super) fn name(&mut self, e: &Expr, n: Sym, exp: Expect) -> Ty {
        if let Some(v) = self.find_var(n) { return self.use_var(e, v); }
        if n.as_str() == PROBE { self.probe_value(exp); return Ty::error(); }
        match self.try_path(e, true) { Some(r) => self.path_value(e, r, exp), None => Ty::error() }
    }
    /// 找不到这个名字：带上最可能的更正
    pub(super) fn unknown(&self, n: Sym, at: Span) -> Diag {
        let locals: Vec<Sym> = self.scopes.iter().flatten().map(|x| x.0).collect();
        let mut d = self.p.unknown_name(self.module, Ident { name: n, span: at }, locals.into_iter());
        if self.self_ty.is_some() { if let Some(TyKind::Adt(a, _)) = self.self_ty.map(|t| t.kind()) { if self.p.adt(*a).variants.iter().any(|v| v.fields.iter().any(|f| f.name == n)) { let nm = n; d = d.fix(tr!("fields need `self.`: `self.{nm}`", "访问字段要写 `self.{nm}`"), at, format!("self.{}", nm)); } } }
        d
    }
    /// 尝试把表达式当作路径（模块、类型、变体、函数）解析；局部变量优先
    pub(super) fn try_path(&mut self, e: &Expr, report: bool) -> Option<PathRes> {
        match &e.kind {
            ExprKind::Name(n) => {
                if self.find_var(*n).is_some() { return None; }
                if n.as_str() == "Self" { return self.self_ty.map(|t| PathRes::Ty(t, true)); }
                if let Some(i) = self.inf.env.iter().rposition(|g| g.name == *n) { return Some(PathRes::Ty(Ty::new(TyKind::Param(i as u32, *n)), false)); }
                match self.p.lookup(self.module, *n) {
                    Some(d) => { self.p.record(e.span, Target::Def(d)); Some(self.def_path(d)) }
                    None => {
                        if report && self.p.is_lost(self.module, *n) { return Some(PathRes::Error); }
                        if report {
                            let d = self.unknown(*n, e.span);
                            self.err(d);
                            return Some(PathRes::Error);
                        }
                        None
                    }
                }
            }
            ExprKind::Field(b, id) => {
                let r = self.try_path(b, false)?;
                if let PathRes::Def(Def::Const(_)) = r { return None; }
                Some(self.path_member(r, *id))
            }
            ExprKind::Index(b, args) => {
                let r = self.try_path(b, false)?;
                if let PathRes::Def(Def::Const(_)) = r { return None; }
                let mut targs = vec![];
                for a in args { match expr_to_type(a) { Some(t) => targs.push(self.resolve_ty(&t)), None => { self.err(Diag::error("E0326", a.span, tr!("expected a type argument", "此处应为类型实参"))); return Some(PathRes::Error); } } }
                Some(match r {
                    PathRes::Ty(t, false) => match t.kind() { TyKind::Adt(a, _) => PathRes::Ty(self.p.apply_ty(Def::Adt(*a), targs, e.span, &mut || None), false), TyKind::Ptr(_) => PathRes::Ty(self.p.apply_ty(Def::Prim(PrimName::Ptr), targs, e.span, &mut || None), false), _ => PathRes::Error },
                    PathRes::Def(d @ (Def::Adt(_) | Def::Alias(_))) => PathRes::Ty(self.p.apply_ty(d, targs, e.span, &mut || None), false),
                    PathRes::Fn(f, mut s) => {
                        let fd = self.p.func(f);
                        let own = fd.generics.len() - fd.parent_count;
                        if own != targs.len() { let (n, k) = (self.p.fn_path(f), targs.len()); self.err(Diag::error("E0233", e.span, { let (own, w) = (own, crate::base::many(own, "type argument")); tr!("`{n}` takes {w}, got {k}", "`{n}` 需要 {own} 个类型实参，给了 {k} 个") })); return Some(PathRes::Error); }
                        s.truncate(fd.parent_count);
                        s.extend(targs);
                        PathRes::Fn(f, s)
                    }
                    PathRes::Error => PathRes::Error,
                    _ => { self.err(Diag::error("E0326", e.span, tr!("this does not take type arguments", "这里不接受类型实参"))); PathRes::Error }
                })
            }
            _ => None,
        }
    }
    pub(super) fn def_path(&mut self, d: Def) -> PathRes {
        match d {
            Def::Adt(a) => { let n = self.p.adt(a).generics.len(); let s = self.inf.instantiate(n); PathRes::Ty(Ty::adt(a, s), false) }
            Def::Alias(_) | Def::Prim(_) => { let p = self.p; let inf = &mut self.inf; PathRes::Ty(p.apply_ty(d, vec![], Span::default(), &mut || Some(inf.fresh())), false) }
            Def::Fn(f) => { let n = self.p.func(f).generics.len(); PathRes::Fn(f, self.inf.instantiate(n)) }
            Def::Variant(a, v) => PathRes::Variant(a, v, None),
            d => PathRes::Def(d),
        }
    }
    pub(super) fn path_member(&mut self, r: PathRes, id: Ident) -> PathRes {
        match r {
            PathRes::Error => PathRes::Error,
            PathRes::Def(Def::Mod(m)) => match self.p.member(self.module, m, id) { Some(d) => self.def_path(d), None => PathRes::Error },
            PathRes::Def(Def::Trait(t)) => match self.p.tr(t).methods.iter().find(|m| self.p.func(**m).name == id.name) {
                Some(&f) => { self.p.record(id.span, Target::Def(Def::Fn(f))); let me = self.inf.fresh(); PathRes::TraitFn(t, f, me) }
                None => { let (n, tn) = (id.name, self.p.tr(t).name); self.err(Diag::error("E0327", id.span, tr!("trait `{tn}` has no method `{n}`", "trait `{tn}` 没有方法 `{n}`"))); PathRes::Error }
            },
            PathRes::Ty(t, _) => {
                let t = self.sh(t);
                if t.is_error() { return PathRes::Error; }
                if id.name.as_str() == PROBE { let v = self.members(t, true); let t = self.inf.zonk(t); self.p.see(Seen::Type(t, v)); return PathRes::Error; }
                if let TyKind::Adt(a, args) = t.kind() {
                    let d = self.p.adt(*a);
                    if d.is_enum { if let Some(i) = d.variants.iter().position(|v| v.name == id.name) { self.p.record(id.span, Target::Def(Def::Variant(*a, i as u32))); return PathRes::Variant(*a, i as u32, Some(args.clone())); } }
                }
                match self.find_method(t, id.name) {
                    Some(Found::Inherent(f, s)) => { self.p.record(id.span, Target::Def(Def::Fn(f))); self.check_private(id, self.p.func(f).module); PathRes::Fn(f, s) }
                    Some(Found::Trait(tr, f)) => { self.p.record(id.span, Target::Def(Def::Fn(f))); PathRes::TraitFn(tr.id, f, t) }
                    None => {
                        let (ts, n) = (self.show(t), id.name);
                        let mut d = Diag::error("E0327", id.span, tr!("`{ts}` has no function `{n}`", "`{ts}` 没有名为 `{n}` 的函数"));
                        let mut names = self.method_names(t);
                        if let TyKind::Adt(a, _) = t.kind() { if self.p.adt(*a).is_enum { names.extend(self.p.adt(*a).variants.iter().map(|v| v.name)); d = Diag::error("E0327", id.span, tr!("enum `{ts}` has no variant or function `{n}`", "枚举 `{ts}` 没有变体或函数 `{n}`")); } }
                        // int.MAX、float.inf
                        let before = self.p.sm.files[id.span.file as usize].text[..id.span.lo as usize].strip_suffix('.');
                        let from = before.map(|s| s.trim_end_matches(|c: char| c.is_ascii_alphanumeric()).len() as u32);
                        if let (Some(x), Some(lo)) = (super::check::limit(&ts, &n), from) {
                            let whole = Span { lo, ..id.span };
                            let called = self.p.sm.files[whole.file as usize].text[whole.hi as usize..].starts_with('(');
                            d = d.fix(tr!("write `{x}`", "写成 `{x}`"), whole, if called { x.trim_end_matches("()") } else { &x });
                        } else if let Some(s) = similar(&n, names.into_iter()) { d = d.maybe(tr!("did you mean `{s}`?", "是不是想写 `{s}`？"), id.span, s.as_str()); }
                        self.err(d);
                        PathRes::Error
                    }
                }
            }
            _ => { let n = id.name; self.err(Diag::error("E0231", id.span, tr!("`{n}` cannot be accessed here", "这里不能访问 `{n}`"))); PathRes::Error }
        }
    }
    /// 剥去引用后有没有可能是同一类值；用来决定值不值得补一个闭包
    fn alike(&self, a: Ty, b: Ty) -> bool {
        let peel = |mut t: Ty| { t = self.sh(t); while let TyKind::Ref(_, i) = t.kind() { t = self.sh(*i); } t };
        let (a, b) = (peel(a), peel(b));
        // 整数字面量的类型还没定，但只可能是数
        let num = |t: Ty| matches!(self.inf.var_kind(t), Some(Var::Int | Var::Float));
        let open = |t: Ty| matches!(t.kind(), TyKind::Infer(_) | TyKind::Error | TyKind::Param(..));
        if num(a) && !open(b) || num(b) && !open(a) { return self.numeric(a) && self.numeric(b); }
        match (a.kind(), b.kind()) {
            (TyKind::Infer(_) | TyKind::Error | TyKind::Param(..), _) | (_, TyKind::Infer(_) | TyKind::Error | TyKind::Param(..)) => true,
            (TyKind::Int(_), TyKind::Float(_)) => true,
            (TyKind::Adt(x, _), TyKind::Adt(y, _)) => x == y,
            (TyKind::Tuple(x), TyKind::Tuple(y)) => x.len() == y.len(),
            (x, y) => x == y || std::mem::discriminant(x) == std::mem::discriminant(y) && !matches!(x, TyKind::Int(_) | TyKind::Float(_)),
        }
    }
    /// 期望一个函数，而名字指的函数（类型、变体）不能原样传过去时，实参该怎样写；None 表示不需要补闭包
    fn needs_eta(&self, r: &PathRes, want: &[(Mode, Ty)]) -> Option<Vec<Mode>> {
        let n = want.len();
        let own = || Some(vec![Mode::Own; n]);
        let (d, s) = match r {
            PathRes::Fn(f, s) => (self.p.func(*f), s.clone()),
            PathRes::TraitFn(t, f, me) => {
                let d = self.p.func(*f);
                let _ = t;
                (d, std::iter::once(*me).chain(std::iter::repeat(Ty::error()).take(d.generics.len().saturating_sub(1))).collect())
            }
            PathRes::Variant(a, v, _) => return if n > 0 && self.p.adt(*a).variants[*v as usize].fields.len() >= n { own() } else { None },
            PathRes::Ty(..) | PathRes::Def(Def::Builtin(_)) => return if n > 0 { own() } else { None },
            _ => return None,
        };
        if d.is_unsafe() || n == 0 || n > d.params.len() || d.params[n..].iter().any(|p| p.default.is_none()) { return None; }
        let ps: Vec<(Mode, Ty)> = d.params.iter().map(|p| (p.mode, p.ty.subst(&s))).collect();
        let deep = |t: Ty| { let (mut v, mut t) = (vec![], self.sh(t)); while let TyKind::Ref(m, i) = t.kind() { v.push(*m); t = self.sh(*i); } (v, matches!(t.kind(), TyKind::Infer(_) | TyKind::Error)) };
        let same = |a: Ty, b: Ty| { let ((x, i), (y, j)) = (deep(a), deep(b)); x == y || (i && x.is_empty()) || (j && y.is_empty()) };
        let num = |a: Ty, b: Ty| !matches!((self.sh(a).kind(), self.sh(b).kind()), (TyKind::Int(_), TyKind::Float(_)));
        let direct = d.kind != FnKind::Intrinsic && n == d.params.len() && ps.iter().zip(want).all(|(p, w)| p.0 == w.0 && same(p.1, w.1) && num(w.1, p.1));
        if direct || !ps.iter().zip(want).all(|(p, w)| self.alike(w.1, p.1)) { return None; }
        Some(ps[..n].iter().map(|p| p.0).collect())
    }
    /// 把 `f` 补成 `(a, b) => f(a, b)`
    fn eta(&mut self, e: &Expr, modes: Vec<Mode>, exp: Expect) -> Ty {
        fn renew(e: &Expr) -> Expr {
            let kind = match &e.kind { ExprKind::Field(b, id) => ExprKind::Field(Box::new(renew(b)), *id), ExprKind::Index(b, a) => ExprKind::Index(Box::new(renew(b)), a.iter().map(renew).collect()), k => k.clone() };
            Expr { id: crate::parser::fresh_id(), span: e.span, kind }
        }
        let span = e.span;
        let mk = |kind| Expr { id: crate::parser::fresh_id(), span, kind };
        // 这样的名字在源码里写不出来，不会与别的变量混淆
        let names: Vec<Sym> = (0..modes.len()).map(|i| Sym::new(&format!("·{}", i + 1))).collect();
        let args = names.iter().zip(&modes).map(|(n, m)| { let x = mk(ExprKind::Name(*n)); Arg { name: None, value: if *m == Mode::Mut { mk(ExprKind::Moded(Mode::Mut, Box::new(x))) } else { x } } }).collect();
        let call = mk(ExprKind::Call(Box::new(renew(e)), args));
        let params = names.iter().map(|n| LParam { mode: None, pat: Pat { id: crate::parser::fresh_id(), span, kind: PatKind::Bind(Ident { name: *n, span }) }, ty: None }).collect();
        let x = mk(ExprKind::Lambda(Rc::new(Lambda { own: false, params, ret: None, body: Block { stmts: vec![Stmt { span, kind: StmtKind::Expr(call) }], span }, inline: true })));
        let t = self.expr(&x, exp);
        self.out.eta.insert(e.id, Rc::new(x));
        t
    }
    /// 路径作为值使用
    pub(super) fn path_value(&mut self, e: &Expr, r: PathRes, exp: Expect) -> Ty {
        if let Expect::Has(t) = exp {
            let t = self.peel_opt(t);
            if let TyKind::Fn(want, _) = t.kind() { let want = want.clone(); if let Some(m) = self.needs_eta(&r, &want) { return self.eta(e, m, Expect::Has(t)); } }
        }
        match r {
            PathRes::Error => Ty::error(),
            PathRes::Def(Def::Const(c)) => { self.out.res.insert(e.id, Res::Const(c)); self.p.consts[c.i()].ty }
            PathRes::Variant(a, v, args) => {
                let d = self.p.adt(a);
                let s = args.unwrap_or_else(|| self.inf.instantiate(d.generics.len()));
                self.out.res.insert(e.id, Res::Variant(a, v, s.clone()));
                let fs = &d.variants[v as usize].fields;
                if fs.is_empty() { return Ty::adt(a, s); }
                let n = d.variants[v as usize].name;
                let ps: Vec<_> = fs.iter().map(|f| f.name.to_string()).collect();
                let ps = ps.join(", ");
                self.err(Diag::error("E0328", e.span, tr!("variant `{n}` carries data", "变体 `{n}` 带有数据")).help(tr!("construct it with `{n}({ps})`", "请写成 `{n}({ps})`")));
                Ty::error()
            }
            PathRes::Fn(f, s) => {
                let d = self.p.func(f);
                if d.is_unsafe() || d.kind == FnKind::Intrinsic { let n = d.name; self.err(Diag::error("E0329", e.span, tr!("`{n}` cannot be used as a function value", "`{n}` 不能当作函数值使用"))); return Ty::error(); }
                let g = d.generics.clone();
                self.oblige(&g, &s, e.span, Some(f));
                let t = d.fn_ty().subst(&s);
                self.out.res.insert(e.id, Res::Fn(f, s));
                t
            }
            PathRes::TraitFn(t, f, me) => {
                let n = self.p.tr(t).generics.len();
                let mut args = vec![me];
                for _ in 1..n { args.push(self.inf.fresh()); }
                let own = self.p.func(f).generics.len() - n;
                let mut s = args.clone();
                s.extend(self.inf.instantiate(own));
                self.pending.push(Oblig { tr: TraitRef { id: t, args: args.clone() }, span: e.span, why: Some(f) });
                let ty = self.p.func(f).fn_ty().subst(&s);
                self.out.res.insert(e.id, Res::TraitFn(TraitRef { id: t, args }, f, s));
                ty
            }
            PathRes::Ty(t, _) => { let n = self.show(t); self.err(Diag::error("E0324", e.span, tr!("`{n}` is a type, not a value", "`{n}` 是类型，不是值")).help(tr!("to create one, call it: `{n}(…)`", "要创建一个值，请调用它：`{n}(…)`"))); Ty::error() }
            PathRes::Def(Def::Mod(m)) => { let n = &self.p.module(m).name; self.err(Diag::error("E0324", e.span, tr!("`{n}` is a module, not a value", "`{n}` 是模块，不是值"))); Ty::error() }
            PathRes::Def(Def::Builtin(_)) => { self.err(Diag::error("E0329", e.span, tr!("this built-in must be called directly", "这个内建函数必须直接调用"))); Ty::error() }
            PathRes::Def(_) => { self.err(Diag::error("E0324", e.span, tr!("this is not a value", "这不是一个值"))); Ty::error() }
        }
    }
    pub(super) fn check_private(&mut self, id: Ident, owner: ModId) {
        if id.name.starts_with('_') && owner != self.module && self.kind != FnKind::Derived && !self.p.is_std_mod(self.module) {
            let n = id.name;
            self.err(Diag::error("E0203", id.span, tr!("`{n}` is private to its file", "`{n}` 是它所在文件的私有名字")).note(tr!("names starting with `_` are private", "以 `_` 开头的名字是私有的")));
        }
    }

    // ------------------------------------------------------------ 方法查找
    pub(super) fn find_method(&mut self, t: Ty, name: Sym) -> Option<Found> {
        let t = self.sh(t);
        let p = self.p;
        if let Some(h) = Head::of(t) {
            let mut fallback = None;
            for &f in p.inherent.get(&(h, name)).into_iter().flatten() {
                let d = p.func(f);
                let s = self.inf.instantiate(d.generics.len());
                let snap = self.inf.snapshot();
                if self.inf.unify(d.self_ty.unwrap().subst(&s), t) {
                    // 有多个候选（不同约束的 impl）时，选约束成立的
                    let ok = d.generics[..d.parent_count].iter().all(|g| g.bounds.iter().all(|b| !matches!(self.inf.solve(&b.subst(&s)), Solved::No)));
                    if ok { return Some(Found::Inherent(f, s)); }
                    fallback = Some((f, s));
                }
                self.inf.rollback(snap);
            }
            if let Some((f, s)) = fallback { self.inf.unify(p.func(f).self_ty.unwrap().subst(&s), t); return Some(Found::Inherent(f, s)); }
        }
        let mut found: Vec<(TraitRef, FnId)> = vec![];
        for &(tid, f) in p.trait_methods.get(&name).into_iter().flatten() {
            let mut args = vec![t];
            args.extend(self.inf.instantiate(p.tr(tid).generics.len() - 1));
            let tr = TraitRef { id: tid, args };
            if let Solved::Yes(_) | Solved::Maybe = { let s = self.inf.snapshot(); let r = self.inf.solve(&tr); if matches!(r, Solved::No) { self.inf.rollback(s); } r } { found.push((tr, f)); }
        }
        if found.len() > 1 {
            // 约束里直接写明的优先
            let env = self.inf.env_bounds().to_vec();
            if let Some(i) = found.iter().position(|x| env.iter().any(|b| b.id == x.0.id)) { let (tr, f) = found.swap_remove(i); return Some(Found::Trait(tr, f)); }
        }
        found.into_iter().next().map(|(tr, f)| Found::Trait(tr, f))
    }
    pub(super) fn method_names(&mut self, t: Ty) -> Vec<Sym> { let t = self.sh(t); let env: Vec<TraitId> = self.inf.env_bounds().iter().map(|b| b.id).collect(); self.p.method_names(t, &env) }

    /// 在 t（必要时穿过智能指针）上找方法，返回调用信息和返回类型；找不到返回 None
    pub(super) fn method_info(&mut self, recv: &Expr, t: Ty, name: Sym, span: Span) -> Option<(CallInfo, Ty)> {
        let mut cur = self.inf.force(t);
        let mut steps = vec![];
        for _ in 0..6 {
            if let Some(f) = self.find_method(cur, name) {
                for s in steps { self.push_adj(recv, s); }
                return Some(self.found_info(f, cur, span));
            }
            let (f, fm, s, n) = self.deref_step(cur)?;
            steps.push(Adjust::Deref(f, fm, s, n));
            cur = n;
        }
        None
    }
    /// 语法会调用的方法：`x[i]` 用 `at`，`for` 用 `iter`，`in` 用 `contains`……
    /// 形状对得上才算；对不上的只是一个同名的普通方法
    pub(super) fn syntax_info(&mut self, recv: &Expr, t: Ty, name: &str, span: Span) -> Option<(CallInfo, Ty)> {
        let keep = self.out.adjusts.get(&recv.id).cloned();
        let snap = self.inf.snapshot();
        let (c, ret) = self.method_info(recv, t, Sym::new(name), span)?;
        let (Callee::Fn(f, _) | Callee::Trait(f, _)) = c.callee else { return Some((c, ret)) };
        if fits(self.p.func(f), name) { return Some((c, ret)); }
        self.inf.rollback(snap);
        match keep { Some(k) => { self.out.adjusts.insert(recv.id, k); } None => { self.out.adjusts.remove(&recv.id); } }
        None
    }
    /// 类型里有同名的方法但形状不对，或者干脆没有：说明应该怎么写。标准库的类型改不了，不说
    pub(super) fn shape_help(&mut self, mut d: Diag, t: Ty, names: &[&str]) -> Diag {
        let t = self.inf.force(t);
        let TyKind::Adt(id, _) = t.kind() else { return d };
        if self.p.is_std_mod(self.p.adt(*id).module) { return d; }
        for n in names {
            let s = SHAPES.iter().find(|s| s.0 == *n).unwrap().3;
            d = d.help(if self.find_method(t, Sym::new(n)).is_some() { tr!("`{n}` must look like this: `{s}`", "`{n}` 要写成这样：`{s}`") } else { tr!("add a method: `{s}`", "加一个方法：`{s}`") });
        }
        d
    }
    pub(super) fn found_info(&mut self, f: Found, recv: Ty, span: Span) -> (CallInfo, Ty) {
        let (callee, fid, s) = match f {
            Found::Inherent(f, s) => (Callee::Fn(f, s.clone()), f, s),
            Found::Trait(tr, f) => {
                let own = self.p.func(f).generics.len() - tr.args.len();
                let mut s = tr.args.clone();
                s.extend(self.inf.instantiate(own));
                (Callee::Trait(f, s.clone()), f, s)
            }
        };
        let d = self.p.func(fid);
        let g = d.generics.clone();
        // 接收者类型自身的约束也要检查（如 List[T].sort 需要 T: Ord）
        self.oblige(&g, &s, span, Some(fid));
        let _ = recv;
        let args = d.params.iter().enumerate().map(|(i, q)| CallArg { mode: q.mode, ty: q.ty.subst(&s), src: if i == 0 && d.has_self { ArgSrc::Recv } else { ArgSrc::Expr(i - d.has_self as usize) } }).collect();
        let ret = d.ret.subst(&s);
        (CallInfo { callee, args, ret }, ret)
    }

    // ------------------------------------------------------------ 字段与索引
    pub(super) fn field(&mut self, e: &Expr, b: &Expr, id: Ident, exp: Expect) -> Ty {
        if let Some(r) = self.try_path(e, true) { return self.path_value(e, r, exp); }
        let t = self.expr(b, Expect::No);
        if id.name.is_empty() { return Ty::error(); }
        let t0 = self.inf.force(t);
        if id.name.as_str() == PROBE { let v = self.members(t0, false); self.p.see(Seen::Member(v)); return Ty::error(); }
        match self.find_field(b, t0, id) {
            Some((idx, ty)) => { self.out.fields.insert(e.id, idx); ty }
            None => {
                if t0.is_error() || t0.is_never() { return Ty::error(); }
                let (ts, n) = (self.show(t0), id.name);
                let mut d = Diag::error("E0330", id.span, tr!("`{ts}` has no field `{n}`", "`{ts}` 没有字段 `{n}`"));
                if self.inf.var_kind(t0) == Some(Var::Any) { d = Diag::error("E0301", b.span, tr!("the type must be known here", "这里必须先知道类型")).help(tr!("add a type annotation", "请添加类型标注")); }
                else if let Some(_) = self.probe_method(t0, n) { d = d.fix(tr!("`{n}` is a method; call it with `()`", "`{n}` 是方法，调用时要加 `()`"), id.span.end(), "()"); }
                else if self.p.as_option(t0).is_some() { d = d.help(tr!("the value may be missing; unwrap it first with `if let Some(x) = …` or `??`", "这个值可能不存在，先用 `if let Some(x) = …` 或 `??` 取出来")); }
                else if let Some(s) = similar(&n, self.field_names(t0).into_iter()) { d = d.maybe(tr!("did you mean `{s}`?", "是不是想写 `{s}`？"), id.span, s.as_str()); }
                self.err(d);
                Ty::error()
            }
        }
    }
    fn probe_value(&mut self, exp: Expect) {
        let mut locals: Vec<(Sym, String, VarKind)> = vec![];
        for (n, v) in self.scopes.iter().rev().flat_map(|s| s.iter().rev()) { if !locals.iter().any(|l| l.0 == *n) { let i = &self.out.vars[v.i()]; locals.push((*n, self.show(i.ty), i.kind)); } }
        let want = match exp { Expect::Has(t) => { let t = self.sh(t); if matches!(t.kind(), TyKind::Infer(_)) { None } else { Some(self.show(t)) } } _ => None };
        self.p.see(Seen::Value { locals, want, module: self.module, generics: self.inf.env.iter().map(|g| g.name).collect() });
    }
    /// `x.` 或 `类型.` 后面能写什么
    pub(super) fn members(&mut self, t: Ty, of_type: bool) -> Vec<Member> {
        let mut out: Vec<Member> = vec![];
        let mut cur = self.inf.force(t);
        for depth in 0..6 {
            match cur.kind() {
                TyKind::Adt(a, args) if !of_type && !self.p.adt(*a).is_enum => {
                    let d = self.p.adt(*a);
                    for f in &d.variants[0].fields {
                        if f.name.starts_with('_') && d.module != self.module || out.iter().any(|m| m.name == f.name) { continue; }
                        let ty = self.show(f.ty.subst(args));
                        out.push(Member { name: f.name, f: None, detail: format!(": {ty}"), doc: f.doc.clone(), depth, params: vec![] });
                    }
                }
                TyKind::Tuple(v) if !of_type => for (i, x) in v.iter().enumerate() { let ty = self.show(*x); out.push(Member { name: Sym::new(&i.to_string()), f: None, detail: format!(": {ty}"), doc: None, depth, params: vec![] }); },
                _ => {}
            }
            let env: Vec<TraitId> = self.inf.env_bounds().iter().filter(|b| self.sh(b.args[0]) == cur).map(|b| b.id).collect();
            for f in self.p.methods_of(cur, &env) {
                let d = self.p.func(f);
                if out.iter().any(|m| m.name == d.name) || d.name.starts_with('_') && d.module != self.module || !of_type && !d.has_self { continue; }
                let snap = self.inf.snapshot();
                let s = match self.find_method(cur, d.name) {
                    Some(Found::Inherent(g, s)) if g == f => Some(s),
                    Some(Found::Trait(tr, g)) if g == f => { let mut s = tr.args.clone(); let n = d.generics.len() - s.len().min(d.generics.len()); s.extend(self.inf.instantiate(n)); Some(s) }
                    _ => None,
                };
                if let Some(s) = s {
                    // 没有推断出来的泛型参数仍显示原来的名字
                    for (i, g) in d.generics.iter().enumerate() { if let Some(x) = s.get(i) { if matches!(self.sh(*x).kind(), TyKind::Infer(_)) { let p = Ty::new(TyKind::Param(i as u32, g.name)); self.inf.unify(*x, p); } } }
                    let skip = (d.has_self && !of_type) as usize;
                    let ps: Vec<String> = (skip..d.params.len()).map(|i| if i == 0 && d.has_self { "self".into() } else { let z: Vec<Ty> = s.iter().map(|t| self.settled(*t)).collect(); self.p.show_param(d, i, &z) }).collect();
                    let ty = self.show(d.ret.subst(&s));
                    let ret = if d.ret.is_unit() { String::new() } else { format!(" -> {ty}") };
                    out.push(Member { name: d.name, f: Some(f), detail: format!("({}){ret}", ps.join(", ")), doc: d.decl.doc.clone(), depth, params: d.params[skip..].iter().filter(|p| p.default.is_none()).map(|p| p.name.to_string()).collect() });
                }
                self.inf.rollback(snap);
            }
            if of_type { break; }
            let Some((_, _, _, n)) = self.deref_step(cur) else { break };
            cur = self.sh(n);
        }
        out
    }
    pub(super) fn probe_method(&mut self, t: Ty, n: Sym) -> Option<()> { let s = self.inf.snapshot(); let r = self.find_method(t, n).map(|_| ()); self.inf.rollback(s); r }
    pub(super) fn field_names(&self, t: Ty) -> Vec<Sym> { if let TyKind::Adt(a, _) = t.kind() { if !self.p.adt(*a).is_enum { return self.p.adt(*a).variants[0].fields.iter().map(|f| f.name).collect(); } } vec![] }
    pub(super) fn find_field(&mut self, b: &Expr, t: Ty, id: Ident) -> Option<(u32, Ty)> {
        let mut cur = t;
        let mut steps = vec![];
        for _ in 0..6 {
            match cur.kind() {
                TyKind::Adt(a, args) if !self.p.adt(*a).is_enum => {
                    let d = self.p.adt(*a);
                    if let Some(i) = d.variants[0].fields.iter().position(|f| f.name == id.name) {
                        // 智能指针自身的私有字段不应遮住目标类型的字段
                        if !(id.name.starts_with('_') && d.module != self.module && self.kind != FnKind::Derived && !self.p.is_std_mod(self.module) && !steps.is_empty()) {
                            self.check_private(id, d.module);
                            self.p.record(id.span, Target::Field(*a, 0, i as u32));
                            for s in steps { self.push_adj(b, s); }
                            return Some((i as u32, d.variants[0].fields[i].ty.subst(args)));
                        }
                    }
                }
                TyKind::Tuple(v) => { if let Ok(i) = id.name.parse::<usize>() { if i < v.len() { for s in steps { self.push_adj(b, s); } return Some((i as u32, v[i])); } } return None; }
                _ => {}
            }
            let (f, fm, s, n) = self.deref_step(cur)?;
            steps.push(Adjust::Deref(f, fm, s, n));
            cur = self.sh(n);
        }
        None
    }
    pub(super) fn index(&mut self, e: &Expr, b: &Expr, args: &[Expr], exp: Expect) -> Ty {
        if let Some(r) = self.try_path(e, true) { return self.path_value(e, r, exp); }
        let t = self.expr(b, Expect::No);
        let t = self.inf.force(t);
        if t.is_error() { return self.after_error(args); }
        if args.len() != 1 {
            for a in args { self.expr(a, Expect::No); }
            self.err(Diag::error("E0331", e.span, tr!("indexing takes exactly one value", "索引只能有一个值")).help(tr!("for a grid, use `grid[y][x]` or a tuple key `grid[(x, y)]`", "二维数据用 `grid[y][x]`，或用元组作键 `grid[(x, y)]`")));
            return Ty::error();
        }
        let ix = &args[0];
        if let ExprKind::Range(a, z, inc) = &ix.kind {
            // xs[-2..]、xs[..-1]：写成负数字面量的一头从末尾数起
            let (from, to) = (a.as_deref().and_then(neg_lit), z.as_deref().and_then(neg_lit).filter(|_| !inc));
            let back = from.is_some() as i64 | (to.is_some() as i64) << 1;
            let found = if back != 0 { self.syntax_info(b, t, "slice_end", e.span) } else { None };
            let (from, to) = if found.is_some() { (from, to) } else { (None, None) };
            let Some((mut c, ret)) = found.or_else(|| self.syntax_info(b, t, "slice", e.span)) else { return self.no_index(b, t, true) };
            for x in [a, z].into_iter().flatten() { self.check(x, Ty::int(), false); }
            c.args[1].src = match (from, a) { (Some(k), _) => ArgSrc::Const(k), (_, Some(_)) => ArgSrc::Expr(0), _ => ArgSrc::Const(0) };
            c.args[2].src = match (to, z) { (Some(k), _) => ArgSrc::Const(k), (_, Some(_)) => ArgSrc::Expr(1), _ => ArgSrc::Const(i64::MAX) };
            if c.args.len() == 4 { c.args[3].src = ArgSrc::Const(back); }
            self.out.types.insert(ix.id, Ty::unit());
            self.out.calls.insert(e.id, c);
            return ret;
        }
        // xs[-1]：编译期改写成"从末尾数"，运行时没有额外代价
        if let Some(k) = neg_lit(ix) {
            if let Some((mut c, ret)) = self.syntax_info(b, t, "at_end", e.span) {
                c.args[1].src = ArgSrc::Const(k);
                let keep = self.out.adjusts.get(&b.id).cloned();
                if let Some((mut m, _)) = self.syntax_info(b, t, "at_end_mut", e.span) { m.args[1].src = ArgSrc::Const(k); self.out.calls_mut.insert(e.id, m); }
                match keep { Some(k) => { self.out.adjusts.insert(b.id, k); } None => { self.out.adjusts.remove(&b.id); } }
                self.out.types.insert(ix.id, Ty::int());
                self.out.calls.insert(e.id, c);
                return ret;
            }
        }
        let Some((c, ret)) = self.syntax_info(b, t, "at", e.span) else { self.expr(ix, Expect::No); return self.no_index(b, t, false) };
        self.check_arg(ix, c.args[1].mode, c.args[1].ty);
        let keep = self.out.adjusts.get(&b.id).cloned();
        // 下标只算一次，两个方法拿到的必须是同一个值
        if let Some((m, _)) = self.syntax_info(b, t, "at_mut", e.span) {
            if m.args[1].mode == c.args[1].mode && self.inf.unify(m.args[1].ty, c.args[1].ty) { self.out.calls_mut.insert(e.id, m); }
        }
        match keep { Some(k) => { self.out.adjusts.insert(b.id, k); } None => { self.out.adjusts.remove(&b.id); } }
        self.out.calls.insert(e.id, c);
        ret
    }
    pub(super) fn no_index(&mut self, b: &Expr, t: Ty, slice: bool) -> Ty {
        let ts = self.show(t);
        let mut d = if slice { Diag::error("E0332", b.span, tr!("`{ts}` cannot be sliced", "`{ts}` 不能切片")) } else { Diag::error("E0332", b.span, tr!("`{ts}` cannot be indexed", "`{ts}` 不能用下标访问")) };
        if let TyKind::Tuple(_) = t.kind() { d = d.help(tr!("tuple elements are accessed as `t.0`, `t.1`", "元组元素用 `t.0`、`t.1` 访问")); }
        else if let TyKind::Ptr(_) = t.kind() { d = d.help(tr!("move the pointer instead: `(p + i).get()`", "请移动指针：`(p + i).get()`")); }
        else if self.is_iter(t) { d = collect_first(d, b.span); }
        else { d = self.shape_help(d, t, if slice { &["slice"] } else { &["at"] }); }
        self.err(d);
        Ty::error()
    }
    /// 前面的部分已经报过错了：方括号里只检查值，`没找到的名字[int]()` 里的类型不再另外报错
    fn after_error(&mut self, args: &[Expr]) -> Ty {
        for a in args { if !self.names_type(a) { self.expr(a, Expect::No); } }
        Ty::error()
    }
    /// 写在表达式位置的 `List[int]?` 之类
    fn names_type(&mut self, e: &Expr) -> bool {
        match &e.kind {
            ExprKind::Name(_) | ExprKind::Field(..) => matches!(self.try_path(e, false), Some(PathRes::Ty(..))),
            ExprKind::Index(b, _) | ExprKind::Try(b) | ExprKind::Moded(_, b) => self.names_type(b),
            ExprKind::Tuple(v) => v.iter().any(|x| self.names_type(x)),
            ExprKind::TypeLit(_) => true,
            _ => false,
        }
    }
}

/// `List[int?]` 里的方括号内容按表达式解析，这里转换回类型
pub fn expr_to_type(e: &Expr) -> Option<TypeExpr> {
    let kind = match &e.kind {
        ExprKind::Name(n) => TyKindX::Path(vec![Ident { name: *n, span: e.span }], vec![]),
        ExprKind::Field(b, id) => { let TyKindX::Path(mut p, a) = expr_to_type(b)?.kind else { return None }; if !a.is_empty() { return None; } p.push(*id); TyKindX::Path(p, vec![]) }
        ExprKind::Index(b, args) => { let TyKindX::Path(p, a) = expr_to_type(b)?.kind else { return None }; if !a.is_empty() { return None; } TyKindX::Path(p, args.iter().map(expr_to_type).collect::<Option<_>>()?) }
        ExprKind::Try(b) => TyKindX::Option(Box::new(expr_to_type(b)?)),
        ExprKind::Tuple(v) => TyKindX::Tuple(v.iter().map(expr_to_type).collect::<Option<_>>()?),
        ExprKind::Moded(Mode::Ref, b) => TyKindX::Ref(false, None, Box::new(expr_to_type(b)?)),
        ExprKind::Moded(Mode::Mut, b) => TyKindX::Ref(true, None, Box::new(expr_to_type(b)?)),
        ExprKind::TypeLit(t) => return Some(t.clone()),
        _ => return None,
    };
    // ref T? 的结合顺序：(ref T)?
    if let ExprKind::Moded(m, b) = &e.kind { if let ExprKind::Try(i) = &b.kind { return Some(TypeExpr { span: e.span, kind: TyKindX::Option(Box::new(TypeExpr { span: e.span, kind: TyKindX::Ref(*m == Mode::Mut, None, Box::new(expr_to_type(i)?)) })) }); } }
    Some(TypeExpr { span: e.span, kind })
}
/// `-3` 这样的负数字面量，返回 3
fn neg_lit(e: &Expr) -> Option<i64> {
    if let ExprKind::Unary(UnOp::Neg, x) = &e.kind { if let ExprKind::Int(n, None) = x.kind { return i64::try_from(n).ok().filter(|n| *n > 0); } }
    None
}
/// 语法会调用的方法：名字、接收者、参数个数（负数表示都是 int）、写法
const SHAPES: &[(&str, Mode, i32, &str)] = &[
    ("at", Mode::Ref, 1, "fn at(self, i: K) -> ref V"),
    ("at_mut", Mode::Mut, 1, "fn at_mut(mut self, i: K) -> mut V"),
    ("set_at", Mode::Mut, 2, "fn set_at(mut self, own i: K, own v: V)"),
    ("at_end", Mode::Ref, -1, "fn at_end(self, k: int) -> ref V"),
    ("at_end_mut", Mode::Mut, -1, "fn at_end_mut(mut self, k: int) -> mut V"),
    ("slice", Mode::Ref, -2, "fn slice(self, lo: int, hi: int) -> ref Self"),
    ("slice_end", Mode::Ref, -3, "fn slice_end(self, lo: int, hi: int, back: int) -> ref Self"),
    ("iter", Mode::Ref, 0, "fn iter(self) -> I"),
    ("iter_mut", Mode::Mut, 0, "fn iter_mut(mut self) -> I"),
    ("into_iter", Mode::Own, 0, "fn into_iter(own self) -> I"),
    ("contains", Mode::Ref, 1, "fn contains(self, x: T) -> bool"),
];
fn fits(d: &FnDef, name: &str) -> bool {
    let Some((_, recv, n, _)) = SHAPES.iter().find(|s| s.0 == name) else { return true };
    d.has_self && d.params[0].mode == *recv && d.params.len() == n.unsigned_abs() as usize + 1
        && d.params[1..].iter().all(|p| p.mode != Mode::Mut && (*n >= 0 || p.ty == Ty::int()))
        && match name { "at_mut" | "at_end_mut" => matches!(d.ret.kind(), TyKind::Ref(true, _)), "contains" => d.ret == Ty::bool(), _ => true }
}
