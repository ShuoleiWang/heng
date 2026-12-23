//! 函数体类型检查（三）：调用、构造、实参匹配、运算符。
use super::check::*;
use super::check_expr::{expr_to_type, Found, PathRes};
use super::collect::similar;
use super::infer::{Solved, Var};
use super::*;
use crate::tr;

impl<'p> Checker<'p> {
    // ------------------------------------------------------------ 调用
    pub(super) fn call(&mut self, e: &Expr, f: &Expr, args: &[Arg], exp: Expect) -> Ty {
        if self.foreign_call(e, f, args) { return Ty::error(); }
        if let Some(r) = self.try_path(f, matches!(f.kind, ExprKind::Name(_)) || self.path_rooted(f)) {
            return match r {
                PathRes::Error => { for a in args { self.expr(a.value.strip_mode().1, Expect::No); } Ty::error() }
                PathRes::Def(Def::Builtin(b)) => { self.out.builtins.insert(e.id, b); self.print(args) }
                PathRes::Ty(t, raw) => self.construct(e, f, t, raw, args, exp),
                PathRes::Variant(a, v, s) => {
                    let d = self.p.adt(a);
                    let s = s.unwrap_or_else(|| self.inf.instantiate(d.generics.len()));
                    let ret = Ty::adt(a, s.clone());
                    self.hint_ret(ret, exp);
                    let vd = &d.variants[v as usize];
                    let ps: Vec<ParamDef> = vd.fields.iter().map(|x| ParamDef { mode: Mode::Own, name: x.name, span: x.span, ty: x.ty, default: x.default, once: false }).collect();
                    let args = self.args(e, &vd.name, &ps, &s, args, 0);
                    self.out.calls.insert(e.id, CallInfo { callee: Callee::Variant(a, v, s), args, ret });
                    ret
                }
                PathRes::Fn(fid, s) => self.fn_call(e, fid, s, args, exp),
                PathRes::TraitFn(t, fid, me) => {
                    let n = self.p.tr(t).generics.len();
                    let mut s = vec![me];
                    for _ in 1..n { s.push(self.inf.fresh()); }
                    let own = self.p.func(fid).generics.len() - n;
                    s.extend(self.inf.instantiate(own));
                    self.trait_call(e, fid, s, args, exp)
                }
                PathRes::Def(_) => { let t = self.path_value(f, r, Expect::No); self.value_call(e, f, t, args) }
            };
        }
        if let ExprKind::Field(recv, id) = &f.kind { return self.method_call(e, f, recv, *id, args, exp); }
        if let ExprKind::Index(b, targs) = &f.kind {
            // x.method[T](…)
            if let ExprKind::Field(recv, id) = &b.kind {
                let t = self.expr(recv, Expect::No);
                let t = self.inf.force(t);
                if self.field_names(t).iter().all(|n| *n != id.name) {
                    if let Some((mut c, _)) = self.method_info(recv, t, id.name, id.span) {
                        let (fid, s) = match &mut c.callee { Callee::Fn(f, s) | Callee::Trait(f, s) => (*f, s.clone()), _ => unreachable!() };
                        let d = self.p.func(fid);
                        for (i, a) in targs.iter().enumerate() { if let (Some(te), Some(v)) = (expr_to_type(a), s.get(d.parent_count + i)) { let ty = self.resolve_ty(&te); self.inf.unify(*v, ty); } }
                        self.p.record(id.span, Target::Def(Def::Fn(fid)));
                        self.out.types.insert(b.id, Ty::unit());
                        self.out.types.insert(f.id, Ty::unit());
                        return self.finish_method(e, recv, *id, c, fid, s, args, exp);
                    }
                }
            }
        }
        let t = self.expr(f, Expect::No);
        self.value_call(e, f, t, args)
    }
    /// a.b.c 的最左边是不是已知的非局部名字（用于决定是否报"找不到"）
    pub(super) fn path_rooted(&self, e: &Expr) -> bool {
        match &e.kind { ExprKind::Name(n) => self.find_var(*n).is_none(), ExprKind::Field(b, _) | ExprKind::Index(b, _) => self.path_rooted(b), _ => false }
    }
    pub(super) fn hint_ret(&mut self, ret: Ty, exp: Expect) {
        if let Expect::Has(w) = exp {
            let (r, w) = (self.sh(ret), self.sh(w));
            // 裸类型变量不提前绑定到 Option/Result，否则会妨碍自动包装
            if matches!(r.kind(), TyKind::Infer(_)) && (self.p.as_option(w).is_some() || self.p.as_result(w).is_some()) { return; }
            if !self.inf.unify(r, w) {
                if let Some(i) = self.p.as_option(w) { if self.p.as_option(r).is_none() { self.hint_ret(ret, Expect::Has(i)); } }
                else if let Some((i, _)) = self.p.as_result(w) { if self.p.as_result(r).is_none() { self.hint_ret(ret, Expect::Has(i)); } }
            }
        }
    }
    pub(super) fn fn_call(&mut self, e: &Expr, fid: FnId, s: Vec<Ty>, args: &[Arg], exp: Expect) -> Ty {
        let d = self.p.func(fid);
        self.check_unsafe(d, e.span);
        let ret = d.ret.subst(&s);
        self.hint_ret(ret, exp);
        let a = self.args(e, &d.name, &d.params, &s, args, 0);
        self.oblige(&d.generics, &s, e.span, Some(fid));
        self.flush(false);
        self.out.calls.insert(e.id, CallInfo { callee: Callee::Fn(fid, s), args: a, ret });
        ret
    }
    pub(super) fn trait_call(&mut self, e: &Expr, fid: FnId, s: Vec<Ty>, args: &[Arg], exp: Expect) -> Ty {
        let d = self.p.func(fid);
        let ret = d.ret.subst(&s);
        self.hint_ret(ret, exp);
        let a = self.args(e, &d.name, &d.params, &s, args, 0);
        self.oblige(&d.generics, &s, e.span, Some(fid));
        self.flush(false);
        self.out.calls.insert(e.id, CallInfo { callee: Callee::Trait(fid, s), args: a, ret });
        ret
    }
    pub(super) fn check_unsafe(&mut self, d: &FnDef, span: Span) {
        if d.is_unsafe() && !self.in_unsafe {
            let n = d.name;
            self.err(Diag::error("E0333", span, tr!("calling `{n}` is unsafe", "调用 `{n}` 是不安全操作")).help(tr!("wrap it in an `unsafe:` block after checking its requirements by hand", "人工确认它的前提条件后，放进 `unsafe:` 块里")));
        }
    }
    pub(super) fn method_call(&mut self, e: &Expr, f: &Expr, recv: &Expr, id: Ident, args: &[Arg], exp: Expect) -> Ty {
        let t = self.expr(recv, Expect::No);
        let t = self.inf.force(t);
        if id.name.as_str() == PROBE { let v = self.members(t, false); self.p.see(Seen::Member(v)); }
        if t.is_error() || t.is_never() { for a in args { self.expr(a.value.strip_mode().1, Expect::No); } return Ty::error(); }
        if let Some((c, _)) = self.method_info(recv, t, id.name, id.span) {
            let (fid, s) = match &c.callee { Callee::Fn(f, s) | Callee::Trait(f, s) => (*f, s.clone()), _ => unreachable!() };
            self.p.record(id.span, Target::Def(Def::Fn(fid)));
            self.out.types.insert(f.id, Ty::unit());
            return self.finish_method(e, recv, id, c, fid, s, args, exp);
        }
        // 字段里存着函数
        if let Some((i, ft)) = self.find_field(recv, t, id) {
            if let TyKind::Fn(..) = self.sh(ft).kind() {
                self.out.fields.insert(f.id, i);
                self.out.types.insert(f.id, ft);
                return self.value_call(e, f, ft, args);
            }
        }
        for a in args { self.expr(a.value.strip_mode().1, Expect::No); }
        let (ts, n) = (self.show(t), id.name);
        if self.inf.var_kind(t) == Some(Var::Any) {
            self.err(Diag::error("E0301", recv.span, tr!("the type must be known before calling `.{n}`", "调用 `.{n}` 之前必须先知道类型")).help(tr!("add a type annotation", "请添加类型标注")));
            return Ty::error();
        }
        if self.inf.zonk(t).has_error() { return Ty::error(); }
        let mut d = Diag::error("E0327", id.span, tr!("`{ts}` has no method `{n}`", "`{ts}` 没有方法 `{n}`"));
        let names = self.method_names(t);
        if self.p.as_option(t).is_some() && self.p.as_option(t).map_or(false, |i| self.probe_method(i, n).is_some()) { d = d.help(tr!("the value may be missing; unwrap it first with `if let Some(x) = …`, `?` or `??`", "这个值可能不存在，先用 `if let Some(x) = …`、`?` 或 `??` 取出来")); }
        else if self.p.as_result(t).map_or(false, |i| self.probe_method(i.0, n).is_some()) { d = d.maybe(tr!("this may fail; add `?` first", "这个操作可能失败，先加 `?`"), recv.span.end(), "?"); }
        else if let ("unwrap_or" | "value_or" | "getOrElse" | "or", [a], true) = (n.as_str(), args, self.p.as_option(t).is_some() || self.p.as_result(t).is_some()) {
            let v = a.value.span;
            d = d.fix_all(tr!("the value to use instead goes after `??`: `value ?? other`", "没有值时用什么，写在 `??` 后面：`值 ?? 备用`"), vec![(recv.span.start(), "(".into()), (Span { lo: recv.span.hi, ..v.start() }, " ?? ".into()), (Span { hi: e.span.hi, ..v.end() }, ")".into())]);
        }
        else if n.as_str() == "join" && (self.p.is_str(t) || matches!(recv.kind, ExprKind::Char(_))) {
            let why = tr!("the list comes first: `parts.join(separator)`", "列表写在前面：`列表.join(分隔符)`");
            d = match args {
                [Arg { name: None, value: v }] => {
                    let sep = self.p.sm.snippet(recv.span);
                    let sep = if let ExprKind::Char(_) = recv.kind { format!("\"{}\"", sep[1..sep.len() - 1].replace("\\'", "'").replace('"', "\\\"")) } else { sep.to_string() };
                    let simple = matches!(v.kind, ExprKind::Name(_) | ExprKind::Field(..) | ExprKind::Index(..) | ExprKind::Call(..) | ExprKind::List(_) | ExprKind::Comp(..) | ExprKind::Try(_));
                    let (l, r) = if simple { ("", "") } else { ("(", ")") };
                    d.fix_all(why, vec![(Span { hi: v.span.lo, ..recv.span }, l.into()), (Span { lo: v.span.hi, ..e.span }, format!("{r}.join({sep})"))])
                }
                _ => d.help(why),
            };
        }
        else if let Some(c) = elsewhere(&n).iter().find(|c| names.iter().any(|n| n.as_str() == **c)) { d = d.fix(tr!("in Heng this is `{c}`", "衡里对应的是 `{c}`"), id.span, *c); }
        else if names.iter().any(|x| x.as_str() == "iter") && self.p.tr(self.p.lang_trait("Iterator")).methods.iter().any(|m| self.p.func(*m).name == n) {
            d = d.fix(tr!("`{n}` works on iterators: `.iter().{n}(…)`", "`{n}` 是迭代器的方法：`.iter().{n}(…)`"), id.span.start(), "iter().");
        }
        else if self.is_iter(t) && n.as_str() == "len" { d = d.fix(tr!("this is an iterator; count its items with `.count()`", "这是迭代器，数一数有几个用 `.count()`"), id.span, "count"); }
        else if self.is_iter(t) && args.is_empty() && matches!(n.as_str(), "iter" | "into_iter") { d = d.fix(tr!("this is already an iterator; drop `.{n}()`", "这已经是迭代器了，去掉 `.{n}()`"), Span { lo: recv.span.hi, ..e.span }, ""); }
        else if self.is_iter(t) && self.p.inherent.contains_key(&(Head::Adt(self.p.lang_adt("List")), n)) { d = collect_first(d, recv.span); }
        else if let Some(s) = similar(&n, names.into_iter()) { d = d.maybe(tr!("did you mean `{s}`?", "是不是想写 `{s}`？"), id.span, s.as_str()); }
        else if self.field_names(t).contains(&n) { d = d.help(tr!("`{n}` is a field, not a method", "`{n}` 是字段，不是方法")); }
        self.err(d);
        Ty::error()
    }
    pub(super) fn finish_method(&mut self, e: &Expr, recv: &Expr, id: Ident, mut c: CallInfo, fid: FnId, s: Vec<Ty>, args: &[Arg], exp: Expect) -> Ty {
        let d = self.p.func(fid);
        self.check_unsafe(d, e.span);
        self.check_private(id, d.module);
        if !d.has_self {
            let (n, ty) = (d.name, self.show(d.self_ty.unwrap().subst(&s)));
            self.err(Diag::error("E0334", id.span, tr!("`{n}` is called on the type: `{ty}.{n}(…)`", "`{n}` 要用类型来调用：`{ty}.{n}(…)`")));
            return Ty::error();
        }
        if c.args[0].mode == Mode::Mut && self.adj_mut(recv) { self.need_mut(recv); }
        self.hint_ret(c.ret, exp);
        let rest = self.args(e, &d.name, &d.params, &s, args, 1);
        c.args.truncate(1);
        c.args.extend(rest);
        self.flush(false);
        let ret = c.ret;
        self.out.calls.insert(e.id, c);
        ret
    }
    /// 实参 ↔ 形参匹配（skip 个形参已由接收者占用）
    pub(super) fn args(&mut self, e: &Expr, fname: &str, params: &[ParamDef], s: &[Ty], args: &[Arg], skip: usize) -> Vec<CallArg> {
        // `Set(…)` 调用的是 `new`，报错时说用户写的名字
        let fname = if let (true, ExprKind::Call(f, _)) = (fname == "new", &e.kind) { match &f.kind { ExprKind::Name(n) => n.to_string(), _ => fname.to_string() } } else { fname.to_string() };
        let fname = fname.as_str();
        let ps = &params[skip..];
        let mut slots: Vec<Option<usize>> = vec![None; ps.len()];
        let mut named = false;
        let mut bad = false;
        for (i, a) in args.iter().enumerate() {
            match a.name {
                Some(n) => {
                    named = true;
                    match ps.iter().position(|p| p.name == n.name) {
                        Some(k) if slots[k].is_none() => { slots[k] = Some(i); self.p.record(n.span, Target::Param(ps[k].span)); }
                        Some(_) => { let x = n.name; self.err(Diag::error("E0335", n.span, tr!("argument `{x}` is given twice", "参数 `{x}` 给了两次"))); bad = true; }
                        None => {
                            let x = n.name;
                            let mut d = Diag::error("E0335", n.span, tr!("`{fname}` has no parameter `{x}`", "`{fname}` 没有参数 `{x}`"));
                            if let Some(sm) = similar(&x, ps.iter().map(|p| p.name)) { d = d.maybe(tr!("did you mean `{sm}`?", "是不是想写 `{sm}`？"), n.span, sm.as_str()); }
                            self.err(d);
                            bad = true;
                        }
                    }
                }
                None if named => { self.err(Diag::error("E0335", a.value.span, tr!("positional arguments must come before named ones", "位置参数必须写在命名参数前面"))); bad = true; }
                None if i < ps.len() => slots[i] = Some(i),
                None => {}
            }
        }
        if args.iter().any(|a| a.name.is_none() && matches!(a.value.kind, ExprKind::Name(n) if n.as_str() == PROBE)) {
            let at = args.iter().position(|a| matches!(a.value.kind, ExprKind::Name(n) if n.as_str() == PROBE)).unwrap();
            let v = ps.iter().enumerate().filter(|(k, _)| *k >= at && slots[*k].map_or(true, |i| i == at)).map(|(_, p)| (p.name, self.show(p.ty.subst(s)))).collect();
            self.p.see(Seen::Named(v));
        }
        let extra = args.iter().filter(|a| a.name.is_none()).count();
        if extra > ps.len() {
            let want = ps.len();
            let mut d = Diag::error("E0336", args[want].value.span, { let w = crate::base::many(want, "argument"); tr!("`{fname}` takes {w}, got {extra}", "`{fname}` 接受 {want} 个参数，给了 {extra} 个") });
            // Python 的 `m.get(k, 默认值)`
            if fname == "get" && skip == 1 && extra == 2 { let (a, b) = (args[0].value.span, args[1].value.span); d = d.fix_all(tr!("the value to use instead goes after `??`: `m.get(k) ?? other`", "没有时用什么，写在 `??` 后面：`m.get(k) ?? 备用`"), vec![(e.span.start(), "(".into()), (Span { hi: b.lo, ..a.end() }, ") ?? ".into())]); }
            // Python 的 `set(xs)`、`list(r)`、`dict(pairs)`
            if let ("Set" | "List" | "Map", 0, 1) = (fname, want, args.len()) {
                let (x, t) = (&args[0].value, self.expr(&args[0].value, Expect::No));
                let t = self.sh(t);
                let src = self.p.sm.snippet(x.span).to_string();
                let src = if matches!(x.kind, ExprKind::Range(..) | ExprKind::Binary(..)) { format!("({src})") } else { src };
                let to = match fname { "Set" => "to_set", "Map" => "to_map", _ => "collect" };
                let same = matches!(t.kind(), TyKind::Adt(a, _) if self.p.adt(*a).name.as_str() == fname);
                let new = if same { format!("{src}.copy()") } else if self.p.is_str(t) { format!("{src}.chars().{to}()") } else if self.is_iter(t) { format!("{src}.{to}()") } else { format!("{src}.iter().{to}()") };
                if !t.is_error() { d = d.maybe(tr!("write `{new}`", "写成 `{new}`"), e.span, new); }
            }
            self.err(d);
            bad = true;
        }
        let missing: Vec<String> = ps.iter().zip(&slots).filter(|(p, s)| s.is_none() && p.default.is_none()).map(|(p, _)| format!("`{}: {}`", p.name, self.show(p.ty.subst(s)))).collect();
        if !missing.is_empty() && !bad {
            let m = missing.join(", ");
            self.err(Diag::error("E0336", e.span.end(), { let s = if missing.len() == 1 { "" } else { "s" }; tr!("missing argument{s} for `{fname}`: {m}", "调用 `{fname}` 缺少参数：{m}") }));
        }
        // 先检查普通实参，再检查 lambda，让 lambda 的参数类型能被推断出来
        for pass in 0..2 {
            for (k, sl) in slots.iter().enumerate() {
                let Some(i) = sl else { continue };
                let v = &args[*i].value;
                let is_l = matches!(v.strip_mode().1.kind, ExprKind::Lambda(_));
                if is_l != (pass == 1) { continue; }
                self.once = is_l && ps[k].once;
                self.check_arg(v, ps[k].mode, ps[k].ty.subst(s));
            }
            if pass == 0 { self.flush(false); }
        }
        for (i, a) in args.iter().enumerate() { if !slots.contains(&Some(i)) { self.expr(a.value.strip_mode().1, Expect::No); } }
        ps.iter().zip(&slots).map(|(p, s1)| CallArg { mode: p.mode, ty: p.ty.subst(s), src: match (s1, p.default) { (Some(i), _) => ArgSrc::Expr(*i), (None, Some(f)) => ArgSrc::Default(f), _ => ArgSrc::Const(0) } }).collect()
    }
    pub(super) fn check_arg(&mut self, v: &Expr, mode: Mode, ty: Ty) {
        let (m, inner) = v.strip_mode();
        // ref x 作为值传给泛型参数
        if m == Some(Mode::Ref) || (m == Some(Mode::Mut) && mode != Mode::Mut && matches!(self.sh(ty).kind(), TyKind::Infer(_) | TyKind::Ref(true, _))) { self.check(v, ty, false); return; }
        let src = self.p.sm.snippet(inner.span).to_string();
        match (mode, m) {
            (Mode::Mut, None) => {
                let t = self.check(inner, ty, true);
                if self.mut_dyn(inner) { return; }
                if !self.sh(t).is_error() {
                    self.err(Diag::error("E0337", v.span, tr!("this argument will be modified, so the call must say so", "这个实参会被修改，调用处必须写明")).maybe(tr!("write `mut {src}`", "写成 `mut {src}`"), v.span.start(), "mut "));
                }
                return;
            }
            (Mode::Mut, Some(Mode::Own)) => self.err(Diag::error("E0337", v.span, tr!("this parameter is modified in place, not taken", "这个参数是原地修改，不是拿走")).help(tr!("write `mut {src}`", "写成 `mut {src}`"))),
            (Mode::Ref | Mode::Own, Some(Mode::Mut)) => { self.err(Diag::error("E0338", v.span, tr!("this parameter does not modify its argument", "这个参数不会修改实参")).maybe(tr!("remove `mut`", "去掉 `mut`"), v.span, src.clone())); }
            (Mode::Ref, Some(Mode::Own)) => { self.err(Diag::error("E0338", v.span, tr!("this parameter only looks at its argument", "这个参数只是借来看")).maybe(tr!("remove `own`", "去掉 `own`"), v.span, src.clone())); }
            _ => {}
        }
        let t = self.check(inner, ty, mode != Mode::Own);
        if m.is_some() { self.out.types.insert(v.id, t); }
        if mode == Mode::Mut && !self.mut_dyn(inner) && self.adj_mut(inner) { self.need_mut(inner); }
    }
    /// 可变借用指向变量本身，收下它的一方可以换掉整个值；存着具体类型的变量放不下别的类型，所以不能当作 `dyn` 借出去修改
    pub(super) fn mut_dyn(&mut self, e: &Expr) -> bool {
        let Some(Adjust::DynRef(g, w)) = self.out.adjusts.get(&e.id).and_then(|v| v.last()).cloned() else { return false };
        let TyKind::Dyn(t, _) = w.kind() else { unreachable!() };
        let (t, g, w, src) = (self.p.tr(*t).name, self.show(g), self.show(w), self.p.sm.snippet(e.span).to_string());
        self.err(Diag::error("E0308", e.span, tr!("a variable of type `{w}` is needed here, `{src}` is a `{g}`", "这里需要类型就是 `{w}` 的变量，`{src}` 是 `{g}`"))
            .note(tr!("`mut` lends the variable itself, and a `{w}` may be replaced by a value of another type", "`mut` 借出的是变量本身，而 `{w}` 可能被换成另一种类型的值"))
            .help(tr!("make the function generic, `[T: {t}](mut x: T)`: it then takes both; or box the value first: `var d = {src} as {w}`", "把函数写成泛型 `[T: {t}](mut x: T)`，两种都能传；或者先装箱：`var d = {src} as {w}`")));
        true
    }
    pub(super) fn value_call(&mut self, e: &Expr, f: &Expr, t: Ty, args: &[Arg]) -> Ty {
        let t = self.sh(t);
        let TyKind::Fn(ps, ret) = t.kind() else {
            for a in args { self.expr(a.value.strip_mode().1, Expect::No); }
            if !t.is_error() { let ts = self.show(t); self.err(Diag::error("E0339", f.span, tr!("`{ts}` is not a function", "`{ts}` 不是函数，不能调用"))); }
            return Ty::error();
        };
        if ps.len() != args.len() { let (a, b) = (ps.len(), args.len()); self.err(Diag::error("E0336", e.span, { let w = crate::base::many(a, "argument"); tr!("this function takes {w}, got {b}", "这个函数接受 {a} 个参数，给了 {b} 个") })); return *ret; }
        for (a, (m, t)) in args.iter().zip(ps) {
            if let Some(n) = a.name { self.err(Diag::error("E0335", n.span, tr!("function values have no parameter names", "函数值没有参数名，不能用命名参数"))); }
            self.check_arg(&a.value, *m, *t);
        }
        let ca = ps.iter().enumerate().map(|(i, (m, t))| CallArg { mode: *m, ty: *t, src: ArgSrc::Expr(i) }).collect();
        self.out.calls.insert(e.id, CallInfo { callee: Callee::Value, args: ca, ret: *ret });
        *ret
    }
    pub(super) fn print(&mut self, args: &[Arg]) -> Ty {
        for a in args {
            match a.name {
                Some(n) if matches!(n.name.as_str(), "sep" | "end") => { let s = self.p.str_ty(); self.check(&a.value, s, true); }
                Some(n) => self.err(Diag::error("E0335", n.span, tr!("`print` only takes `sep` and `end` by name", "`print` 只有 `sep` 和 `end` 两个命名参数"))),
                None => { let t = self.expr(&a.value, Expect::No); self.need_trait("Show", t, a.value.span); }
            }
        }
        Ty::unit()
    }
    /// Type(args)：数值转换、str(x)、自定义 new、或按字段构造
    pub(super) fn construct(&mut self, e: &Expr, f: &Expr, t: Ty, raw: bool, args: &[Arg], exp: Expect) -> Ty {
        let t = self.sh(t);
        match t.kind() {
            TyKind::Error => { for a in args { self.expr(a.value.strip_mode().1, Expect::No); } return Ty::error(); }
            TyKind::Int(_) | TyKind::Float(_) | TyKind::Char => {
                if args.len() != 1 { self.err(Diag::error("E0336", e.span, tr!("a conversion takes exactly one value", "类型转换需要正好一个值"))); return t; }
                let a = &args[0].value;
                let at = self.expr(a, Expect::No);
                let at = self.inf.force(at);
                let ok = at.is_error() || at.is_never() || at.is_int() || (at.is_float() && !matches!(t.kind(), TyKind::Char)) || matches!(at.kind(), TyKind::Bool) && t.is_int() || matches!(at.kind(), TyKind::Char) && t.is_int();
                if !ok {
                    let (g, w) = (self.show(at), self.show(t));
                    let src = self.p.sm.snippet(a.span).to_string();
                    let mut d = Diag::error("E0340", e.span, tr!("cannot convert `{g}` to `{w}`", "不能把 `{g}` 转换成 `{w}`"));
                    let special = src.trim_matches('"').trim_start_matches('+').to_ascii_lowercase();
                    let special = super::check::limit(&w, match special.strip_prefix('-') { Some("inf" | "infinity") => "neginf", _ => &special }).filter(|_| self.p.is_str(at) && src.starts_with('"'));
                    if let Some(x) = special { d = d.fix(tr!("write `{x}`", "写成 `{x}`"), e.span, x); }
                    else if self.p.is_str(at) { d = d.fix(tr!("parsing can fail, so it is a separate function: `{w}.parse({src})?`", "解析可能失败，所以是单独的函数：`{w}.parse({src})?`"), e.span, format!("{}.parse({})?", w, src)); }
                    self.err(d);
                }
                self.out.calls.insert(e.id, CallInfo { callee: Callee::Convert(t), args: vec![CallArg { mode: Mode::Own, ty: at, src: ArgSrc::Expr(0) }], ret: t });
                return t;
            }
            TyKind::Bool => { for a in args { self.expr(&a.value, Expect::No); } self.err(Diag::error("E0340", e.span, tr!("there is no implicit truthiness", "没有隐式的真假转换")).help(tr!("compare explicitly, e.g. `x != 0` or `not s.is_empty()`", "请明确比较，例如 `x != 0` 或 `not s.is_empty()`"))); return t; }
            _ => {}
        }
        if self.p.is_str(t) && args.len() == 1 && !raw {
            let at = self.expr(&args[0].value, Expect::No);
            self.need_trait("Show", at, args[0].value.span);
            self.out.calls.insert(e.id, CallInfo { callee: Callee::ToStr, args: vec![CallArg { mode: Mode::Ref, ty: at, src: ArgSrc::Expr(0) }], ret: t });
            return t;
        }
        let TyKind::Adt(a, s) = t.kind() else {
            for a in args { self.expr(a.value.strip_mode().1, Expect::No); }
            let n = self.show(t);
            self.err(Diag::error("E0341", f.span, tr!("`{n}` cannot be constructed like this", "`{n}` 不能这样构造")));
            return Ty::error();
        };
        let d = self.p.adt(*a);
        if d.is_enum {
            for a in args { self.expr(a.value.strip_mode().1, Expect::No); }
            let (n, v) = (d.name, d.variants.first().map_or(Sym::new("Variant"), |v| v.name));
            self.err(Diag::error("E0341", f.span, tr!("`{n}` is an enum; construct one of its variants", "`{n}` 是枚举，要构造它的某个变体")).help(tr!("e.g. `{n}.{v}`", "例如 `{n}.{v}`")));
            return Ty::error();
        }
        if !raw {
            if let Some(Found::Inherent(fid, fs)) = self.find_method(t, Sym::new("new")) { if !self.p.func(fid).has_self {
                if fid == self.f {
                    for a in args { self.expr(a.value.strip_mode().1, Expect::No); }
                    let n = d.name;
                    self.err(Diag::error("E0358", f.span, tr!("inside `new`, `{n}(…)` calls `new` again", "在 `new` 里面，`{n}(…)` 是再次调用 `new` 自己")).fix(tr!("to fill in the fields, write `Self(…)`", "要直接给出各个字段，写 `Self(…)`"), f.span, "Self"));
                    return t;
                }
                return self.fn_call(e, fid, fs, args, exp);
            } }
            if let Some(pf) = d.variants[0].fields.iter().find(|x| x.name.starts_with('_') && x.default.is_none()) {
                if d.module != self.module && self.kind != FnKind::Derived && !self.p.is_std_mod(self.module) {
                    let (n, x) = (d.name, pf.name);
                    self.err(Diag::error("E0341", e.span, tr!("`{n}` has private field `{x}` and cannot be constructed directly", "`{n}` 有私有字段 `{x}`，不能直接构造")).help(tr!("use one of its constructor functions", "请使用它提供的构造函数")));
                    for a in args { self.expr(a.value.strip_mode().1, Expect::No); }
                    return t;
                }
            }
        }
        self.hint_ret(t, exp);
        let ps: Vec<ParamDef> = d.variants[0].fields.iter().map(|x| ParamDef { mode: Mode::Own, name: x.name, span: x.span, ty: x.ty, default: x.default, once: false }).collect();
        let ca = self.args(e, &d.name, &ps, s, args, 0);
        self.oblige(&d.generics, s, e.span, None);
        self.out.calls.insert(e.id, CallInfo { callee: Callee::Struct(*a, s.clone()), args: ca, ret: t });
        t
    }

    // ------------------------------------------------------------ 运算符
    pub(super) fn op_call(&mut self, tn: &str, l: &Expr, lt: Ty, r: &Expr) -> Option<(CallInfo, Ty)> {
        let tid = *self.p.lang.traits.get(tn)?;
        let rt = self.out.types.get(&r.id).copied()?;
        let (rv, ov) = (self.inf.fresh(), self.inf.fresh());
        self.inf.unify(rv, rt);
        let mut lt = self.inf.force(lt);
        let mut steps = vec![];
        loop {
            let tr = TraitRef { id: tid, args: vec![lt, rv, ov] };
            if let Solved::Yes(_) = self.inf.solve(&tr) { break; }
            // 右侧字面量：让唯一的实现决定类型
            let rv2 = self.inf.fresh();
            let tr2 = TraitRef { id: tid, args: vec![lt, rv2, ov] };
            if let Solved::Yes(_) = self.inf.solve(&tr2) { if self.coerce(r, rt, rv2, true) { for s in steps { self.push_adj(l, s); } let f = self.p.tr(tid).methods[0]; let a = self.inf.zonk(rv2); return Some((CallInfo { callee: Callee::Trait(f, vec![lt, rv2, ov]), args: vec![CallArg { mode: Mode::Ref, ty: lt, src: ArgSrc::Recv }, CallArg { mode: Mode::Ref, ty: a, src: ArgSrc::Expr(0) }], ret: ov }, ov)); } return None; }
            let (f, fm, s, n) = self.deref_step(lt)?;
            steps.push(Adjust::Deref(f, fm, s, n));
            lt = n;
        }
        for s in steps { self.push_adj(l, s); }
        let f = self.p.tr(tid).methods[0];
        Some((CallInfo { callee: Callee::Trait(f, vec![lt, rv, ov]), args: vec![CallArg { mode: Mode::Ref, ty: lt, src: ArgSrc::Recv }, CallArg { mode: Mode::Ref, ty: rv, src: ArgSrc::Expr(0) }], ret: ov }, ov))
    }
    /// 让两个数值操作数类型一致；返回公共类型
    pub(super) fn num_join(&mut self, a: &Expr, at: Ty, b: &Expr, bt: Ty) -> Option<Ty> {
        if self.inf.unify(at, bt) { return Some(self.sh(at)); }
        let (x, y) = (self.sh(at), self.sh(bt));
        let isf = |s: &Self, t: Ty| t.is_float() || s.inf.var_kind(t) == Some(Var::Float);
        if isf(self, x) && y.is_int() { self.push_adj(b, Adjust::ToFloat(x)); return Some(x); }
        if isf(self, y) && x.is_int() { self.push_adj(a, Adjust::ToFloat(y)); return Some(y); }
        None
    }
    pub(super) fn binary(&mut self, e: &Expr, op: BinOp, a: &Expr, b: &Expr, exp: Expect) -> Ty {
        use BinOp::*;
        let h = match (op, self.hint_num(exp)) { (Div, _) => Expect::No, (_, Some(t)) => Expect::Has(t), _ => Expect::No };
        let at = self.expr(a, h);
        let at = self.sh(at);
        let bh = if self.numeric(at) && !matches!(op, Shl | Shr) && !(op == Div && at.is_int()) { Expect::Has(at) } else if self.p.is_str(at) { Expect::Has(at) } else if matches!(op, Shl | Shr) { Expect::No } else { h };
        let bt = self.expr(b, bh);
        let bt = self.sh(bt);
        if at.is_error() || bt.is_error() || at.is_never() || bt.is_never() { return if at.is_never() { at } else if self.numeric(at) { at } else { Ty::error() }; }
        // 一侧类型未知（如 `x => x + 1` 的参数）：按两侧同类型推断
        let unknown = |s: &Self, t: Ty| s.inf.var_kind(t) == Some(Var::Any);
        if unknown(self, at) != unknown(self, bt) && !matches!(op, Shl | Shr) { self.inf.unify(at, bt); }
        else if unknown(self, at) {
            self.err(Diag::error("E0301", a.span, tr!("the type must be known here", "这里必须先知道类型")).help(tr!("annotate the parameter, e.g. `(x: int) => …`", "请给参数标注类型，例如 `(x: int) => …`")));
            return Ty::error();
        }
        let (at, bt) = (self.sh(at), self.sh(bt));
        if self.numeric(at) && self.numeric(bt) {
            let isf = |s: &Self, t: Ty| t.is_float() || s.inf.var_kind(t) == Some(Var::Float);
            match op {
                Shl | Shr => { self.int_only(e, op, at); self.int_only(e, op, bt); return at; }
                Div => {
                    // `for k in [1, 2]: k / 2`：`/` 得到小数，但 `k` 仍然是整数
                    for (x, t) in [(a, at), (b, bt)] { if self.inf.var_kind(t) == Some(Var::Int) && !Self::number_text(x) { self.inf.unify(t, Ty::int()); } }
                    let (at, bt) = (self.sh(at), self.sh(bt));
                    let f = if at.is_float() { at } else if bt.is_float() { bt } else { Ty::float() };
                    for (x, t) in [(a, at), (b, bt)] { if t == f { continue; } if t.is_int() { self.push_adj(x, Adjust::ToFloat(f)); } else if !self.inf.unify(t, f) { return self.mix_err(e, op, at, bt); } }
                    return f;
                }
                Pow => {
                    if isf(self, at) || isf(self, bt) { return match self.num_join(a, at, b, bt) { Some(t) => t, None => self.mix_err(e, op, at, bt) }; }
                    if !self.inf.unify(bt, Ty::int()) { return self.mix_err(e, op, at, bt); }
                    return at;
                }
                _ => {}
            }
            let Some(t) = self.num_join(a, at, b, bt) else { return self.mix_err(e, op, at, bt) };
            if matches!(op, AddW | SubW | MulW | BitAnd | BitOr | BitXor) { self.int_only(e, op, t); }
            return t;
        }
        if matches!(op, BitAnd | BitOr | BitXor) && matches!(at.kind(), TyKind::Bool) && matches!(bt.kind(), TyKind::Bool) { return Ty::bool(); }
        if matches!(at.kind(), TyKind::Ptr(_)) && matches!(op, Add | Sub) && self.numeric(bt) { self.inf.unify(bt, Ty::int()); return at; }
        if let Some((tn, _)) = op_trait(op) {
            if let Some((c, ret)) = self.op_call(tn, a, at, b) { self.out.calls.insert(e.id, c); return ret; }
        }
        self.mix_err(e, op, at, bt)
    }
    /// 完全由数字写成的式子
    fn number_text(e: &Expr) -> bool {
        match &e.kind { ExprKind::Int(..) | ExprKind::Float(..) => true, ExprKind::Unary(_, a) => Self::number_text(a), ExprKind::Binary(_, a, b) => Self::number_text(a) && Self::number_text(b), _ => false }
    }
    pub(super) fn int_only(&mut self, e: &Expr, op: BinOp, t: Ty) {
        let t = self.sh(t);
        if t.is_float() || self.inf.var_kind(t) == Some(Var::Float) { let o = op.text(); self.err(Diag::error("E0342", e.span, tr!("`{o}` only works on integers", "`{o}` 只能用于整数"))); }
    }
    pub(super) fn mix_err(&mut self, e: &Expr, op: BinOp, a: Ty, b: Ty) -> Ty {
        let (x, y, o) = (self.show(a), self.show(b), op.text());
        let mut d = Diag::error("E0317", e.span, tr!("cannot use `{o}` with `{x}` and `{y}`", "`{x}` 和 `{y}` 不能用 `{o}` 运算"));
        // `"a" + 'b'`、`'=' * 40`：单引号里是字符，字符串才能这样算
        let quoted = match &e.kind {
            ExprKind::Binary(_, l, r) if op == BinOp::Add && self.p.is_str(a) || op == BinOp::Mul => { let s = self.p.str_ty(); self.requote(l, s).map(|t| (l.span, t)).or_else(|| Some((r.span, self.requote(r, s)?))) }
            ExprKind::Binary(_, l, _) if op == BinOp::Add => self.requote(l, b).map(|t| (l.span, t)),
            _ => None,
        };
        // int.max - 5
        let limits = match &e.kind { ExprKind::Binary(_, l, r) => [(&**l, a), (&**r, b)].into_iter().filter(|x| matches!(self.sh(x.1).kind(), TyKind::Fn(..))).find_map(|x| Some((x.0.span, self.limit(x.0)?))), _ => None };
        let quoted = quoted.or(limits);
        if let Some((sp, lit)) = quoted { d = d.fix(tr!("write `{lit}`", "写成 `{lit}`"), sp, lit); }
        else if op == BinOp::Add && (self.p.is_str(a) || self.p.is_str(b)) { d = d.help(tr!("build strings with an f-string: `f\"… {{value}} …\"`", "拼接字符串请用 f-string：`f\"… {{值}} …\"`")); }
        else if self.numeric(a) && self.numeric(b) { d = d.help(tr!("convert one side explicitly, e.g. `{x}(value)`", "请显式转换其中一边，例如 `{x}(值)`")).note(tr!("integers of different sizes are never mixed silently", "不同大小的整数从不会悄悄混用")); }
        else if self.p.as_option(self.sh(a)).is_some() || self.p.as_option(self.sh(b)).is_some() { d = d.help(tr!("the value may be missing; provide a default first: `(x ?? 0)`", "这个值可能不存在，先给出默认值：`(x ?? 0)`")); }
        else if self.is_iter(a) { d = d.help(tr!("this is an iterator; gather its items into a list first: `.collect()`", "左边是迭代器，先用 `.collect()` 收成列表")); }
        else if let TyKind::Param(_, n) = self.sh(a).kind() { if let Some((t, _)) = op_trait(op) { d = d.help(tr!("add a bound: `{n}: {t}`", "加上约束：`{n}: {t}`")); } }
        else if let (Some((t, _)), TyKind::Adt(..)) = (op_trait(op), self.sh(a).kind()) { d = d.help(tr!("implement it with `impl {t} for {x}:`", "可以用 `impl {t} for {x}:` 来实现")); }
        self.err(d);
        Ty::error()
    }
    pub(super) fn unary(&mut self, e: &Expr, op: UnOp, a: &Expr, exp: Expect) -> Ty {
        match op {
            UnOp::Not => { self.check_cond(a); Ty::bool() }
            UnOp::Neg => {
                let t = self.expr(a, exp);
                if let ExprKind::Int(v, _) = a.kind { if let Some(l) = self.lits.last_mut() { if l.0 == a.id { l.2 = true; let _ = v; } } }
                let s = self.sh(t);
                if self.numeric(s) {
                    if let Some(i) = s.as_int() { if !i.signed() { let n = i.name(); self.err(Diag::error("E0343", e.span, tr!("`{n}` is unsigned and cannot be negated", "`{n}` 是无符号整数，不能取负"))); } }
                    return t;
                }
                if s.is_error() || s.is_never() { return t; }
                if let Some(&tid) = self.p.lang.traits.get("Neg") {
                    let o = self.inf.fresh();
                    if let Solved::Yes(_) = self.inf.solve(&TraitRef { id: tid, args: vec![s, o] }) {
                        let f = self.p.tr(tid).methods[0];
                        self.out.calls.insert(e.id, CallInfo { callee: Callee::Trait(f, vec![s, o]), args: vec![CallArg { mode: Mode::Ref, ty: s, src: ArgSrc::Recv }], ret: o });
                        return o;
                    }
                }
                let n = self.show(t);
                self.err(Diag::error("E0343", e.span, tr!("cannot negate `{n}`", "`{n}` 不能取负")));
                Ty::error()
            }
            UnOp::BitNot => { let t = self.expr(a, exp); self.int_only(e, BinOp::BitXor, t); if !self.numeric(t) && !self.sh(t).is_error() { let n = self.show(t); self.err(Diag::error("E0342", e.span, tr!("`~` only works on integers, not `{n}`", "`~` 只能用于整数，不能用于 `{n}`"))); } t }
        }
    }
    pub(super) fn compare(&mut self, a: &Expr, rest: &[(CmpOp, Span, Expr)]) -> Ty {
        let mut prev = a;
        let mut pt = self.expr(a, Expect::No);
        // 链式数值比较：任一侧是浮点则整条链都按浮点比较
        let mut tys = vec![pt];
        for (op, _, b) in rest {
            let h = if matches!(op, CmpOp::In | CmpOp::NotIn) { Expect::No } else { Expect::Has(pt) };
            let bt = self.expr(b, h);
            tys.push(bt);
            pt = bt;
        }
        // 'x' == s[i]：字符字面量在左
        if let (ExprKind::Char(c), true) = (&a.kind, self.sh(tys[1]) == Ty::u8()) { if c.is_ascii() { self.out.types.insert(a.id, Ty::u8()); tys[0] = Ty::u8(); } }
        let all_num = tys.iter().all(|t| self.numeric(*t)) && rest.iter().all(|r| !matches!(r.0, CmpOp::In | CmpOp::NotIn));
        if all_num && rest.len() > 1 {
            let f = tys.iter().map(|t| self.sh(*t)).find(|t| t.is_float() || self.inf.var_kind(*t) == Some(Var::Float));
            if let Some(f) = f {
                let nodes: Vec<&Expr> = std::iter::once(a).chain(rest.iter().map(|r| &r.2)).collect();
                for (n, t) in nodes.iter().zip(&tys) { let t = self.sh(*t); if t.is_int() { self.push_adj(n, Adjust::ToFloat(f)); } else { self.inf.unify(t, f); } }
                for r in rest { self.out.cmps.insert(r.2.id, CmpRes::Prim); }
                return Ty::bool();
            }
        }
        for (i, (op, sp, b)) in rest.iter().enumerate() {
            let (x, y) = (self.sh(tys[i]), self.sh(tys[i + 1]));
            if x.is_error() || y.is_error() || x.is_never() || y.is_never() { prev = b; continue; }
            if matches!(op, CmpOp::In | CmpOp::NotIn) {
                match self.syntax_info(b, y, "contains", *sp) {
                    Some((mut c, _)) => {
                        let (m, t) = (c.args[1].mode, c.args[1].ty);
                        if !self.coerce(prev, x, t, m != Mode::Own) { self.mismatch(prev, x, t); }
                        c.args[1].src = ArgSrc::Expr(0);
                        self.out.cmps.insert(b.id, CmpRes::Call(c));
                    }
                    None => {
                        let t = self.show(y);
                        let mut d = Diag::error("E0344", b.span, tr!("`in` needs a container, not `{t}`", "`in` 右边应是容器，而不是 `{t}`"));
                        if self.is_iter(y) { d = collect_first(d, b.span); } else { d = self.shape_help(d, y, &["contains"]); }
                        self.err(d);
                    }
                }
            } else if self.numeric(x) && self.numeric(y) {
                if self.num_join(prev, x, b, y).is_none() { self.cmp_err(prev, b, *op, x, y); }
                self.out.cmps.insert(b.id, CmpRes::Prim);
            } else if x == y && matches!(x.kind(), TyKind::Char | TyKind::Bool | TyKind::Ptr(_)) {
                self.out.cmps.insert(b.id, CmpRes::Prim);
            } else {
                // 统一两侧（允许一侧是智能指针或 Option 包装）
                if !self.inf.unify(x, y) && !self.coerce(b, y, x, true) && !self.coerce(prev, x, y, true) { self.cmp_err(prev, b, *op, x, y); prev = b; continue; }
                let t = if self.out.adjusts.get(&prev.id).map_or(true, |v| v.is_empty()) { x } else { y };
                let eq = matches!(op, CmpOp::Eq | CmpOp::Ne);
                let tid = self.p.lang_trait(if eq { "Eq" } else { "Ord" });
                let tr = TraitRef { id: tid, args: vec![t] };
                self.pending.push(Oblig { tr, span: prev.span.to(b.span), why: None });
                let f = self.p.tr(tid).methods[0];
                self.out.cmps.insert(b.id, CmpRes::Call(CallInfo { callee: Callee::Trait(f, vec![t]), args: vec![CallArg { mode: Mode::Ref, ty: t, src: ArgSrc::Recv }, CallArg { mode: Mode::Ref, ty: t, src: ArgSrc::Expr(0) }], ret: if eq { Ty::bool() } else { Ty::int() } }));
            }
            prev = b;
        }
        Ty::bool()
    }
    pub(super) fn cmp_err(&mut self, a: &Expr, b: &Expr, op: CmpOp, x: Ty, y: Ty) {
        let (xs, ys, o) = (self.show(x), self.show(y), op.text());
        let mut d = Diag::error("E0345", a.span.to(b.span), tr!("cannot compare `{xs}` {o} `{ys}`", "不能比较 `{xs}` {o} `{ys}`"));
        if self.p.as_option(self.sh(x)).is_some() != self.p.as_option(self.sh(y)).is_some() { d = d.help(tr!("one side may be missing; compare with `Some(…)` or provide a default with `??`", "其中一侧可能不存在：请和 `Some(…)` 比较，或用 `??` 给出默认值")); }
        else if let Some((e, lit)) = [(a, x), (b, y)].into_iter().filter(|x| matches!(self.sh(x.1).kind(), TyKind::Fn(..))).find_map(|x| Some((x.0, self.limit(x.0)?))) { d = d.fix(tr!("write `{lit}`", "写成 `{lit}`"), e.span, lit); }
        else if let Some((e, lit)) = self.requote(b, self.sh(x)).map(|l| (b, l)).or_else(|| Some((a, self.requote(a, self.sh(y))?))) { d = d.fix(tr!("write `{lit}`", "写成 `{lit}`"), e.span, lit); }
        else { for (e, t) in [(a, x), (b, y)] { if self.is_iter(t) { d = collect_first(d, e.span); } } }
        self.err(d);
    }
    /// 找不到的函数：别的语言里的全局函数，在衡里多半是方法或运算符，给出整句的改写。
    /// 返回是否已经报告（实参也检查过了）
    fn foreign_call(&mut self, e: &Expr, f: &Expr, args: &[Arg]) -> bool {
        let known = |s: &Self, n: Sym| s.find_var(n).is_some() || s.p.lookup(s.module, n).is_some() || s.p.is_lost(s.module, n) || s.inf.env.iter().any(|g| g.name == n);
        let (n, module) = match &f.kind {
            ExprKind::Name(n) if !known(self, *n) && !matches!(n.as_str(), PROBE | "Self") => (*n, None),
            // math.max(a, b)
            ExprKind::Field(b, id) if id.name.as_str() != PROBE => match &b.kind {
                ExprKind::Name(m) if self.find_var(*m).is_none() => match self.p.lookup(self.module, *m) {
                    Some(Def::Mod(x)) if !self.p.module(x).scope.contains_key(&id.name) => (id.name, Some((x, *id))),
                    _ => return false,
                },
                _ => return false,
            },
            _ => return false,
        };
        let vals: Vec<&Expr> = args.iter().map(|a| a.value.strip_mode().1).collect();
        let tys: Vec<Ty> = vals.iter().map(|x| if matches!(x.kind, ExprKind::Lambda(_)) { Ty::unit() } else { let t = self.expr(x, Expect::No); self.inf.force(t) }).collect();
        let raw: Vec<&str> = vals.iter().map(|x| self.p.sm.snippet(x.span)).collect();
        // 作为接收者时是否要加括号
        let a: Vec<String> = vals.iter().zip(&raw).map(|(x, s)| if matches!(x.kind, ExprKind::Binary(..) | ExprKind::Unary(..) | ExprKind::And(..) | ExprKind::Or(..) | ExprKind::Compare(..) | ExprKind::Range(..) | ExprKind::Cast(..) | ExprKind::Coalesce(..) | ExprKind::If(_) | ExprKind::Match(_) | ExprKind::Lambda(_)) { format!("({s})") } else { s.to_string() }).collect();
        let nm = n.as_str();
        let has = |mut t: Ty, m: &str| { while let TyKind::Ref(_, x) = t.kind() { t = *x; } self.p.method_names(t, &[]).iter().any(|x| x.as_str() == m) };
        let (new, need) = match (nm, args.len()) {
            ("range", 1) => (format!("0..{}", raw[0]), None),
            ("range", 2) => (format!("{}..{}", raw[0], raw[1]), None),
            ("range", 3) => (format!("({}..{}).step({})", raw[0], raw[1], raw[2]), None),
            ("pow", 2) => (format!("{} ** {}", a[0], a[1]), None),
            ("ord", 1) => (format!("{}.code()", a[0]), None),
            ("chr", 1) => (format!("char({})", raw[0]), None),
            ("reversed", 1) => (format!("{}.rev()", a[0]), None),
            ("sum" | "max" | "min", 1) if has(tys[0], "iter") => (format!("{}.iter().{nm}()", a[0]), None),
            ("any" | "all", 1) if has(tys[0], "iter") => (format!("{}.iter().{nm}(x => x)", a[0]), None),
            ("map" | "filter", 2) => (format!("{}.iter().{nm}({})", a[1], raw[0]), None),
            ("input" | "readline", _) => ("io.read_line()".into(), Some("io")),
            ("open", 1) => (format!("fs.open({})", raw[0]), Some("fs")),
            ("exit" | "quit", _) => (format!("os.exit({})", raw.first().unwrap_or(&"0")), Some("os")),
            ("repr" | "format", 1) if !self.p.is_str(tys[0]) => (format!("str({})", raw[0]), None),
            ("hex", 1) => (format!("f\"0x{{{}:x}}\"", raw[0]), None),
            ("oct", 1) => (format!("f\"0o{{{}:o}}\"", raw[0]), None),
            ("bin", 1) => (format!("f\"0b{{{}:b}}\"", raw[0]), None),
            ("divmod", 2) => (format!("({} // {}, {} % {})", a[0], a[1], a[0], a[1]), None),
            ("type" | "typeof" | "isinstance", 1 | 2) if module.is_none() && !tys[0].has_error() => {
                let (x, t) = (raw[0], self.show(tys[0]));
                let d = self.unknown(n, f.span).help(tr!("types are known when compiling: `{x}` is always a `{t}`; for a value of several kinds, define an `enum` and use `match`", "类型在编译时就确定了：`{x}` 总是 `{t}`；一个值要有几种可能，请定义 `enum`，再用 `match` 区分"));
                self.err(d);
                return true;
            }
            _ if !args.is_empty() && has(tys[0], nm) => (format!("{}.{nm}({})", a[0], raw[1..].join(", ")), None),
            _ => {
                match module { Some((m, id)) => { self.p.member(self.module, m, id); } None => { let d = self.unknown(n, f.span); self.err(d); } }
                return true;
            }
        };
        let mut d = Diag::error("E0230", f.span, tr!("cannot find function `{nm}`", "找不到函数 `{nm}`")).fix(tr!("in Heng this is `{new}`", "衡里写成 `{new}`"), e.span, new.as_str());
        if let Some(m) = need { if self.p.lookup(self.module, Sym::new(m)).is_none() { d = d.help(tr!("and add `import std.{m}`", "并在文件开头写 `import std.{m}`")); } }
        self.err(d);
        true
    }
    pub(super) fn cast(&mut self, e: &Expr, a: &Expr, te: &TypeExpr) -> Ty {
        let t = self.resolve_ty(te);
        // `f(mut n as u8)`：转换得到的是另一个值，改它不会改到 `n`
        if let (Some(Mode::Mut), x) = a.strip_mode() {
            let (src, w) = (self.p.sm.snippet(x.span).to_string(), self.show(t));
            self.expr(x, Expect::No);
            if !t.is_error() { self.err(Diag::error("E0337", e.span, tr!("a conversion makes a new value; changing it does not change `{src}`", "转换得到的是新的值，修改它不会改到 `{src}`")).help(tr!("store the converted value in a variable first: `var x = {src} as {w}`", "先把转换的结果存进变量：`var x = {src} as {w}`"))); }
            return Ty::error();
        }
        if let TyKind::Dyn(tid, targs) = t.kind() {
            let at = self.expr(a, Expect::No);
            let at = self.inf.force(at);
            let mut args = vec![at];
            args.extend(targs.iter().copied());
            self.pending.push(Oblig { tr: TraitRef { id: *tid, args }, span: a.span, why: None });
            return t;
        }
        // 指针也不下传：`addr_of(x) as ptr[u8]` 里的 x 本来就是别的类型
        let h = if t.is_float() || t.is_int() || matches!(t.kind(), TyKind::Ptr(_)) { Expect::No } else { Expect::Has(t) };
        let at = self.expr(a, h);
        // 字面量 as T：直接成为该类型（仍检查范围）
        if self.inf.var_kind(at) == Some(Var::Int) && t.is_int() && matches!(a.kind, ExprKind::Int(..)) { self.inf.unify(at, t); return t; }
        let at = self.inf.force(at);
        let num = |t: Ty| t.is_int() || t.is_float();
        let fieldless = |s: &Self, t: Ty| if let TyKind::Adt(x, _) = t.kind() { let d = s.p.adt(*x); d.is_enum && d.variants.iter().all(|v| v.fields.is_empty()) } else { false };
        let ok = at.is_error() || t.is_error() || at.is_never() || at == t || num(at) && num(t) || t.is_int() && (matches!(at.kind(), TyKind::Bool | TyKind::Char) || fieldless(self, at)) || at == Ty::u8() && matches!(t.kind(), TyKind::Char)
            || matches!((at.kind(), t.kind()), (TyKind::Ptr(_), TyKind::Ptr(_))) || self.in_unsafe && (matches!(at.kind(), TyKind::Ptr(_)) && t.is_int() || at.is_int() && matches!(t.kind(), TyKind::Ptr(_) | TyKind::Char));
        if !ok {
            let (x, y) = (self.show(at), self.show(t));
            let mut d = Diag::error("E0340", e.span, tr!("cannot cast `{x}` as `{y}`", "不能把 `{x}` 转成 `{y}`"));
            if self.p.is_str(t) { d = d.help(tr!("use `str(…)` or an f-string", "请用 `str(…)` 或 f-string")); }
            if matches!(t.kind(), TyKind::Char) { d = d.help(tr!("use `char(n)`, which checks that the code point is valid", "请用 `char(n)`，它会检查码点是否有效")); }
            self.err(d);
        }
        t
    }
    pub(super) fn try_(&mut self, e: &Expr, a: &Expr) -> Ty {
        let t = self.expr(a, Expect::No);
        let s = self.sh(t);
        if self.p.as_option(s).is_some() || self.p.as_result(s).is_some() { self.lambda_fails(self.p.as_option(s).is_some()); }
        let r = self.sh(self.ret);
        if let Some(i) = self.p.as_option(s) {
            if self.p.as_option(r).is_none() {
                let rt = self.show(r);
                let mut d = Diag::error("E0346", e.span.end(), tr!("`?` here would return `None`, but the function returns `{rt}`", "这里的 `?` 会返回 `None`，但函数的返回类型是 `{rt}`"));
                d = if self.p.as_result(r).is_some() { d.help(tr!("turn it into an error: `?? raise \"message\"`", "把它变成错误：`?? raise \"说明\"`")) } else if !self.lambdas.is_empty() { d.help(tr!("handle it here with `?? default`", "用 `?? 默认值` 就地处理")) } else { d.help(tr!("handle it here with `?? default`, or change the return type to `{rt}?`", "用 `?? 默认值` 就地处理，或把返回类型改为 `{rt}?`")) };
                self.err(d);
            }
            self.out.tries.insert(e.id, TryInfo { is_option: true, conv: None, ret: self.ret });
            return i;
        }
        if let Some((i, et)) = self.p.as_result(s) {
            match self.p.as_result(r) {
                Some((_, rt)) => {
                    if !self.inf.unify(et, rt) { self.conv_err(e, a.span, et, rt); }
                    else { self.out.tries.insert(e.id, TryInfo { is_option: false, conv: None, ret: self.ret }); }
                }
                None => {
                    let rt = self.show(r);
                    let fix = if r.is_unit() { "()!".to_string() } else { format!("{}!", rt) };
                    let mut d = Diag::error("E0346", e.span.end(), tr!("`?` passes the error to the caller, but this function cannot fail", "`?` 会把错误交给调用者，但这个函数没有声明可能失败"));
                    d = if self.lambdas.is_empty() { d.help(tr!("change the return type to `{fix}`", "把返回类型改为 `{fix}`")) } else { d.help(self.closure_cannot_fail()) };
                    self.err(d);
                    self.out.tries.insert(e.id, TryInfo { is_option: false, conv: None, ret: self.ret });
                }
            }
            return i;
        }
        if !s.is_error() { let g = self.show(t); self.err(Diag::error("E0346", e.span, tr!("`?` needs a value that may fail or be missing, but this is `{g}`", "`?` 只能用在可能失败或缺失的值上，而这里是 `{g}`"))); }
        Ty::error()
    }
}

/// 别的语言里的习惯叫法 → 衡里可能对应的名字
fn elsewhere(n: &str) -> &'static [&'static str] {
    match n {
        "append" | "push_back" | "add" | "insert" => &["push", "add"],
        "put" | "set" | "emplace" => &["insert", "set_at"],
        "length" | "size" | "count" => &["len"],
        "empty" | "isEmpty" => &["is_empty"],
        "clone" | "deepcopy" | "to_owned" | "to_vec" => &["copy"],
        "strip" => &["trim"], "lstrip" => &["trim_start"], "rstrip" => &["trim_end"],
        "startswith" | "startsWith" => &["starts_with"], "endswith" | "endsWith" => &["ends_with"],
        "lowercase" | "to_lower" | "to_lowercase" | "toLowerCase" => &["lower"], "uppercase" | "to_upper" | "to_uppercase" | "toUpperCase" => &["upper"],
        "has" | "contains_key" | "has_key" | "includes" | "containsKey" => &["contains"],
        "delete" | "erase" | "discard" => &["remove"], "pop_back" => &["pop"], "push_front" | "appendleft" => &["push_front"], "popleft" => &["pop_front"],
        "items" => &["iter"], "index" | "indexOf" | "position" => &["index_of", "find"],
        "sort_by_key" => &["sort_by"], "splitlines" => &["lines"],
        "to_list" | "toList" | "to_array" | "list" => &["collect", "copy"],
        "for_each" | "forEach" | "foreach" => &["each"], "reduce" | "inject" => &["fold"],
        "range" | "randint" | "randrange" | "gen_range" | "next_int" => &["int"], "random" | "uniform" => &["float"],
        "isdigit" | "is_numeric" => &["is_digit"], "isalpha" | "is_alphabetic" => &["is_alpha"], "isalnum" | "is_alphanumeric" => &["is_alnum"], "isspace" | "is_whitespace" => &["is_space"],
        "as_bytes" => &["bytes"], "get_or_insert" | "entry" | "setdefault" => &["get_or", "or_insert"],
        _ => &[],
    }
}
