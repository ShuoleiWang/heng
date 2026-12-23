//! 函数体类型检查（一）：语句、约束、隐式转换、可变性。
//! 双向推断，结果写入 BodyInfo 旁路表。
use super::collect::TyCx;
use super::infer::{Infer, Solved, Source, Var};
use super::*;
use crate::tr;

#[derive(Clone, Copy, Debug)]
pub enum Expect { No, Has(Ty), Discard }
/// 赋值的右边：一个表达式，或者拆开的元组里的一份
#[derive(Clone, Copy)]
enum Val<'e> { Expr(&'e Expr), Part(Ty) }

pub(super) struct Oblig { pub tr: TraitRef, pub span: Span, pub why: Option<FnId> }
pub(super) struct LambdaCx { pub captures: Vec<VarId>, pub ret: Ty, /** 返回类型由函数体推断 */ pub free: bool, /** 只运行一次，拥有带走的值 */ pub once: bool, /** 只运行一次，但没有写 `own` */ pub could_own: bool, pub span: Span }
pub(super) struct MatchCheck { pub ty: Ty, pub arms: Vec<(Pat, bool)>, pub span: Span, pub kind: MatchKind }
#[derive(Clone, Copy, PartialEq)]
pub(super) enum MatchKind { Match, Bind }

pub struct Checker<'p> {
    pub(super) p: &'p Program,
    pub(super) inf: Infer<'p>,
    pub(super) module: ModId,
    pub(super) self_ty: Option<Ty>,
    pub(super) out: BodyInfo,
    pub(super) scopes: Vec<Vec<(Sym, VarId)>>,
    pub(super) ret: Ty,
    pub(super) loops: Vec<bool>,
    pub(super) in_unsafe: bool,
    pub(super) lambdas: Vec<LambdaCx>,
    /// 接下来的闭包交给最多调用它一次的函数
    pub(super) once: bool,
    pub(super) pending: Vec<Oblig>,
    pub(super) matches: Vec<MatchCheck>,
    /// 整数字面量：(节点, 值, 是否取负, 位置)，最后检查范围
    pub(super) lits: Vec<(NodeId, u128, bool, Span)>,
    pub(super) var_refs: Vec<(Span, VarId)>,
    pub(super) or_binds: Option<Vec<(Sym, VarId)>>,
    /// 标准库与派生代码不报警告
    pub(super) quiet: bool,
    pub(super) kind: FnKind,
    pub(super) f: FnId,
    from_place: Set<u32>,
    /// 声明时可以改成借用的 `var`，和它的初值的位置
    from_lent: Map<u32, Span>,
}

/// 检查函数体（带缓存）
pub fn body_of(p: &Program, f: FnId) -> Option<Rc<BodyInfo>> {
    if let Some(b) = p.bodies.borrow().get(&f) { return b.clone(); }
    let d = p.func(f);
    let r = d.decl.body.as_ref().map(|b| Rc::new(Checker::new(p, f).run(f, b)));
    p.bodies.borrow_mut().insert(f, r.clone());
    r
}

/// 运算符 → (普通 trait, 复合赋值 trait)
pub(super) fn op_trait(op: BinOp) -> Option<(&'static str, &'static str)> {
    use BinOp::*;
    Some(match op {
        Add => ("Add", "AddAssign"), Sub => ("Sub", "SubAssign"), Mul => ("Mul", "MulAssign"), Div => ("Div", "DivAssign"),
        Rem => ("Rem", ""), BitOr => ("BitOr", ""), BitAnd => ("BitAnd", ""), BitXor => ("BitXor", ""), _ => return None,
    })
}

/// 数值类型的极限：各种语言里的名字 → 衡的写法
pub(super) fn limit(ty: &str, name: &str) -> Option<String> {
    let float = matches!(ty, "float" | "f32");
    if !float && !IntTy::ALL.iter().any(|t| t.name() == ty) { return None; }
    let f = match name.replace('_', "").to_ascii_lowercase().as_str() {
        "max" | "maxvalue" | "maxsize" => "max_value",
        "min" | "minvalue" if !float => "min_value",
        "inf" | "infinity" | "posinfinity" | "positiveinfinity" if float => "infinity",
        "neginf" | "neginfinity" | "negativeinfinity" if float => return Some(format!("-{ty}.infinity()")),
        "nan" if float => "nan",
        "eps" | "epsilon" if float => "epsilon",
        _ => return None,
    };
    Some(format!("{ty}.{f}()"))
}

impl<'p> Checker<'p> {
    fn new(p: &'p Program, f: FnId) -> Checker<'p> {
        let d = p.func(f);
        Checker {
            p, inf: Infer::new(p, d.generics.clone()), module: d.module, self_ty: d.self_ty, out: BodyInfo::default(), scopes: vec![vec![]], ret: d.ret,
            loops: vec![], in_unsafe: d.decl.is_unsafe, lambdas: vec![], once: false, pending: vec![], matches: vec![], lits: vec![], var_refs: vec![], or_binds: None,
            quiet: p.is_std_mod(d.module) || d.kind == FnKind::Derived, kind: d.kind, f, from_place: Set::default(), from_lent: Map::default(),
        }
    }
    pub(super) fn err(&self, d: Diag) { self.p.err(d) }
    pub(super) fn sh(&self, t: Ty) -> Ty { self.inf.shallow(t) }
    pub(super) fn show(&self, t: Ty) -> String {
        self.p.show(self.settled(t))
    }
    /// 未定的字面量按默认类型算
    pub(super) fn settled(&self, t: Ty) -> Ty { self.inf.zonk(t).fold(&mut |x| match self.inf.var_kind(x) { Some(Var::Int) => Ty::int(), Some(Var::Float) => Ty::float(), _ => x }) }

    fn run(mut self, f: FnId, body: &Block) -> BodyInfo {
        let d = self.p.func(f);
        for q in &d.params {
            let kind = match q.mode { Mode::Ref => VarKind::ParamRef, Mode::Mut => VarKind::ParamMut, Mode::Own => VarKind::ParamOwn };
            let v = self.declare(Ident { name: q.name, span: q.span }, q.ty, kind);
            self.out.params.push(v);
            if q.name.as_str() == "self" { self.out.vars[v.i()].used = true; }
        }
        self.fn_body(body, d.ret, d.decl.name.span);
        self.flush(false);
        self.inf.default_literals();
        self.flush(true);
        self.finish(d);
        self.out
    }
    /// 函数体 / 多行 lambda：最后一个表达式是返回值
    pub(super) fn fn_body(&mut self, body: &Block, ret: Ty, name: Span) {
        if self.sh(ret).is_unit() { self.block(body, Expect::Discard); return; }
        let t = self.block(body, Expect::Has(ret));
        let r = self.sh(ret);
        if self.sh(t).is_never() || self.sh(t).is_error() || self.has_tail(body) { return; }
        // 没有尾表达式：返回 `()!` 的函数走到末尾等于成功
        if let Some((ok, _)) = self.p.as_result(r) { if self.inf.unify(ok, Ty::unit()) { return; } }
        if self.inf.unify(ret, Ty::unit()) { return; }
        let rt = self.show(ret);
        let end = body.stmts.last().map_or(name, |s| s.span.end());
        self.err(Diag::error("E0300", end, tr!("this function must return `{rt}`, but execution can reach the end without a value", "这个函数应返回 `{rt}`，但执行可能走到末尾却没有返回值"))
            .label(name, tr!("return type declared here", "返回类型在这里声明"))
            .help(tr!("end the body with an expression, or use `return`", "在末尾写一个表达式，或使用 `return`")));
    }
    pub(super) fn has_tail(&self, b: &Block) -> bool { matches!(b.stmts.last(), Some(Stmt { kind: StmtKind::Expr(_), .. })) }

    /// 常量能被所有线程看到，里面不能有只能在一个线程里用的东西
    fn shared_const(&self, d: &FnDef) {
        let Some(bad) = self.inf.unshared(d.ret) else { return };
        let at = d.decl.ret.as_ref().map_or(d.decl.name.span, |t| t.span);
        let (t, b) = (self.show(d.ret), self.show(bad));
        let mut e = Diag::error("E0246", at, tr!("every thread can see a constant, but `{b}` can only be used by one thread", "所有线程都能看到常量，而 `{b}` 只能在一个线程里使用"));
        if bad != self.inf.zonk(d.ret) { e = e.note(tr!("it is part of `{t}`", "它是 `{t}` 的一部分")); }
        self.err(e.help(match bad.kind() {
            TyKind::Dyn(..) => tr!("`{b}` may contain anything; make `Send` a parent of the trait: `trait Name(Send)`", "`{b}` 里可能是任何东西；让特征继承 `Send`：`trait 名字(Send)`"),
            TyKind::Fn(..) => tr!("a stored function may have captured anything; use a trait that has `Send` as its parent, and keep the data in a struct", "存起来的函数可能捕获了任何东西；改用继承 `Send` 的特征，把要用的数据放进结构体"),
            _ => tr!("use `Mutex` for data that changes, or `Atomic` for a number", "会变化的数据用 `Mutex`，单个整数用 `Atomic`"),
        }));
    }
    // ------------------------------------------------------------ 收尾：归一化、延后检查、警告
    fn finish(&mut self, d: &FnDef) {
        if d.kind == FnKind::Const { self.shared_const(d); }
        let inf = &self.inf;
        let z = |t: &mut Ty| *t = inf.zonk(*t);
        let zv = |v: &mut Vec<Ty>| for t in v.iter_mut() { *t = inf.zonk(*t); };
        let zc = |c: &mut CallInfo| {
            match &mut c.callee {
                Callee::Fn(_, v) | Callee::Trait(_, v) | Callee::Struct(_, v) | Callee::Variant(_, _, v) => zv(v),
                Callee::Convert(t) => z(t),
                Callee::Value | Callee::ToStr => {}
            }
            for a in &mut c.args { z(&mut a.ty); }
            z(&mut c.ret);
        };
        let o = &mut self.out;
        for t in o.types.values_mut() { z(t); }
        for t in o.pat_tys.values_mut() { z(t); }
        for v in &mut o.vars { z(&mut v.ty); }
        for c in o.calls.values_mut() { zc(c); }
        for c in o.calls_mut.values_mut() { zc(c); }
        for c in o.cmps.values_mut() { if let CmpRes::Call(c) = c { zc(c); } }
        for t in o.tries.values_mut() { z(&mut t.ret); if let Some((_, v)) = &mut t.conv { zv(v); } }
        for a in o.adjusts.values_mut().flatten() {
            match a {
                Adjust::Deref(_, _, v, t) => { zv(v); z(t) }
                Adjust::WrapSome(t) | Adjust::WrapOk(t) | Adjust::AutoRef(_, t) | Adjust::ToFloat(t) | Adjust::Copied(t) | Adjust::Done(t) => z(t),
                Adjust::DynRef(a, b) => { z(a); z(b) }
            }
        }
        for r in o.res.values_mut() { match r { Res::Fn(_, v) | Res::Variant(_, _, v) => zv(v), Res::TraitFn(t, _, v) => { zv(&mut t.args); zv(v) } _ => {} } }
        for l in o.lambdas.values_mut() { for (_, t) in &mut l.params { z(t); } z(&mut l.ret); }
        for k in o.fors.values_mut() {
            match k { ForKind::Range(t) => z(t), ForKind::Iter { make, iter_ty, next, item } => { if let Some((c, _)) = make { zc(c); } z(iter_ty); zc(next); z(item); } }
        }
        let had_err = self.p.diags.borrow().has_errors();
        if !had_err { self.report_uninferred(d); }
        for (id, v, neg, sp) in std::mem::take(&mut self.lits) {
            if let Some(TyKind::Int(i)) = self.out.types.get(&id).map(|t| t.kind()) {
                let n = if neg { -(v as i128) } else { v as i128 };
                if n > i.max() || n < i.min() {
                    let (tn, lo, hi) = (i.name(), i.min(), i.max());
                    self.err(Diag::error("E0302", sp, tr!("`{n}` does not fit in `{tn}` (range {lo} to {hi})", "`{n}` 超出 `{tn}` 的范围（{lo} 到 {hi}）")));
                }
            }
        }
        for m in std::mem::take(&mut self.matches) {
            let ty = self.inf.zonk(m.ty);
            if let Some(w) = pattern::missing(self.p, &self.out, ty, &m.arms) {
                self.err(if m.kind == MatchKind::Match {
                    Diag::error("E0303", m.span, tr!("this match does not cover every case: `{w}` is missing", "这个 match 没有覆盖所有情况：缺少 `{w}`"))
                        .help(tr!("add `case {w}:` or a catch-all `case _:`", "补上 `case {w}:`，或用 `case _:` 兜底"))
                } else {
                    Diag::error("E0304", m.span, tr!("this pattern may not match: `{w}` is not covered", "这个模式可能匹配失败：没有覆盖 `{w}`"))
                        .help(tr!("use `if let … = …:` or `match`", "请使用 `if let … = …:` 或 `match`"))
                });
            }
            if m.kind == MatchKind::Match && !self.quiet {
                for i in pattern::unreachable(self.p, &self.out, ty, &m.arms) {
                    self.err(Diag::warning("W0204", m.arms[i].0.span, tr!("this case can never be reached", "这个分支永远不会执行到")));
                }
            }
        }
        for (sp, v) in std::mem::take(&mut self.var_refs) {
            let i = &self.out.vars[v.i()];
            self.p.record(sp, Target::Var(i.span, i.ty, i.mutable()));
        }
        if !self.quiet && !had_err { self.warn_vars(d); }
    }
    fn report_uninferred(&mut self, d: &FnDef) {
        for v in &self.out.vars {
            if !v.ty.has_infer() { continue; }
            let n = v.name;
            let t = self.p.show(v.ty);
            let mut e = Diag::error("E0301", v.span, tr!("cannot infer the type of `{n}`", "无法推断 `{n}` 的类型"));
            if t != "_" { e = e.note(tr!("known so far: `{t}`", "目前只知道是 `{t}`")); }
            self.err(e.help(tr!("add an annotation: `{n}: Type`", "请加上类型标注：`{n}: 类型`")));
        }
        if self.p.diags.borrow().has_errors() { return; }
        for (id, c) in &self.out.calls {
            let (what, v) = match &c.callee {
                Callee::Fn(f, v) | Callee::Trait(f, v) => (self.p.fn_path(*f), v),
                Callee::Struct(a, v) | Callee::Variant(a, _, v) => (self.p.adt(*a).name.to_string(), v),
                _ => continue,
            };
            if v.iter().any(|t| t.has_infer()) {
                let sp = find_span(d, *id);
                self.err(Diag::error("E0301", sp, tr!("cannot infer the type parameters of `{what}`", "无法推断 `{what}` 的类型参数"))
                    .help(tr!("write them explicitly: `{what}[Type](…)`", "请显式写出：`{what}[类型](…)`")));
                return;
            }
        }
    }
    fn warn_vars(&mut self, d: &FnDef) {
        let trait_shaped = matches!(d.container, Container::Trait(_)) || matches!(d.container, Container::Impl(i) if self.p.imp(i).trait_ref.is_some());
        for (i, v) in self.out.vars.iter().enumerate() {
            let n = v.name;
            if n.starts_with('_') { continue; }
            if !v.used {
                // 实现 trait 时参数由签名规定，没用到很正常
                if trait_shaped && self.out.params.contains(&VarId(i as u32)) { continue; }
                self.err(Diag::warning("W0201", v.span, tr!("unused variable `{n}`", "变量 `{n}` 没有被使用"))
                    .maybe(tr!("rename it to `_{n}` if this is intentional", "如果是有意为之，改名为 `_{n}`"), v.span, format!("_{}", n)));
            } else if v.kind == VarKind::Var && !v.mutated && !self.from_place.contains(&(i as u32)) {
                let w = Diag::warning("W0202", v.span, tr!("`{n}` is never modified", "`{n}` 从未被修改"));
                let why = tr!("use `let` instead of `var`", "可以把 `var` 换成 `let`");
                // `var (a, b) = …` 里别的名字也许要修改，不能替人换掉
                let before = self.p.sm.files[v.span.file as usize].text[..v.span.lo as usize].trim_end();
                self.err(match before.strip_suffix("var") {
                    Some(b) if !b.ends_with(|c: char| c.is_alphanumeric() || c == '_') => w.fix(why, Span { lo: b.len() as u32, hi: before.len() as u32, ..v.span }, "let"),
                    _ => w.help(why),
                });
            }
        }
    }

    // ------------------------------------------------------------ 约束
    pub(super) fn oblige(&mut self, generics: &[GenericDef], substs: &[Ty], span: Span, why: Option<FnId>) {
        for g in generics { for b in &g.bounds { self.pending.push(Oblig { tr: b.subst(substs), span, why }); } }
    }
    pub(super) fn flush(&mut self, last: bool) {
        loop {
            let list = std::mem::take(&mut self.pending);
            let n = list.len();
            for o in list {
                match self.inf.solve(&o.tr) {
                    // 标准库的迭代器：打印、比较的只会是它内部的指针
                    Solved::Yes(Source::Impl(i, _)) if !self.quiet && o.why.is_none() && self.p.imp(i).derived && self.p.sm.files[self.p.imp(i).span.file as usize].is_std && self.is_iter(o.tr.args[0]) => self.report_unsat(&o),
                    Solved::Yes(_) => {}
                    Solved::Maybe if !last => self.pending.push(o),
                    Solved::Maybe => {}
                    Solved::No => self.report_unsat(&o),
                }
            }
            if self.pending.is_empty() || self.pending.len() == n { break; }
        }
    }
    fn report_unsat(&mut self, o: &Oblig) {
        let tr = TraitRef { id: o.tr.id, args: o.tr.args.iter().map(|t| self.settled(*t)).collect() };
        let (t, n) = (self.show(tr.args[0]), self.p.show_trait(&tr));
        if o.why.is_none() && self.is_iter(tr.args[0]) {
            let mut d = Diag::error("E0305", o.span, tr!("`{t}` is an iterator; its items have not been taken out yet", "`{t}` 是迭代器，里面的值还没有取出来"));
            if n == "Show" { d = collect_first(d, o.span); } else { d = d.help(tr!("compare the lists made by `.collect()`", "先用 `.collect()` 收成列表，再比较")); }
            self.err(d);
            return;
        }
        // `to_map` 对元素的要求，在标准库里是一个内部的特征
        if self.p.tr(tr.id).name.as_str() == "_Pair" {
            let d = Diag::error("E0305", o.span, tr!("a map is made of `(key, value)` pairs, but the items are `{t}`", "映射由 `(键, 值)` 组成，而这里的元素是 `{t}`"));
            let lent = matches!(tr.args[0].kind(), TyKind::Ref(_, x) if matches!(x.kind(), TyKind::Tuple(v) if v.len() == 2));
            self.err(d.help(if lent { tr!("the pairs are borrowed: hand them over with `.into_iter()`, or copy each one with `.map(x => x.copy())`", "这些元组是借来的：用 `.into_iter()` 交出它们，或者逐个复制 `.map(x => x.copy())`") }
                else { tr!("make pairs first: `.map(x => (key, value))`", "先变成元组：`.map(x => (键, 值))`") }));
            return;
        }
        let mut d = Diag::error("E0305", o.span, tr!("`{t}` does not implement `{n}`", "`{t}` 没有实现 `{n}`"));
        if let Some(f) = o.why { let s = self.p.show_sig(f); d = d.note(tr!("required by `{s}`", "这是 `{s}` 的要求")); }
        if tr.id == self.p.lang_trait("Iterator") {
            // 给了容器而不是迭代器，或者迭代器给出的是借用
            let peel = match tr.args[0].kind() { TyKind::Ref(_, i) => *i, _ => tr.args[0] };
            let list = matches!(peel.kind(), TyKind::Adt(a, _) if *a == self.p.lang_adt("List"));
            if list && o.why.map_or(false, |f| self.p.func(f).name.as_str() == "extend") { d = d.help(tr!("to add the items of another list, write `xs += ys` (copies) or `xs.append(ys)` (moves)", "加入另一个列表的元素：`xs += ys`（复制）或 `xs.append(ys)`（整个搬过来）")); }
            else if self.method_names(peel).iter().any(|n| n.as_str() == "iter") { d = d.help(tr!("ask the container for an iterator: `.iter()`, or `.into_iter()` to take the items out", "这里要的是迭代器：容器后面加 `.iter()`；要把元素拿走用 `.into_iter()`")); }
            else {
                let item = self.inf.fresh();
                if let Solved::Yes(_) = self.inf.solve(&TraitRef { id: tr.id, args: vec![tr.args[0], item] }) {
                    let item = self.inf.zonk(item);
                    let (g, w) = (self.show(item), self.show(tr.args[1]));
                    d = d.note(tr!("its items are `{g}`, but `{w}` is needed", "它给出的是 `{g}`，这里要的是 `{w}`"));
                    if matches!(item.kind(), TyKind::Ref(_, i) if *i == tr.args[1]) { d = d.help(tr!("copy each item: `.map(x => x.copy())`", "逐个复制：`.map(x => x.copy())`")); }
                }
            }
        } else if let Some(x) = self.inf.explain(&tr) { d = d.note(x); }
        if let TyKind::Adt(a, v) = tr.args[0].kind() {
            if self.p.lang.adts.get("Box") == Some(a) {
                let mut args = tr.args.clone();
                args[0] = v[0];
                let inner = TraitRef { id: tr.id, args };
                if let Solved::Yes(_) = self.inf.solve(&inner) { d = d.help(tr!("a `dyn {n}` value already lives on the heap; drop the `Box(…)` around it", "`dyn {n}` 本身就放在堆上，去掉外面的 `Box(…)`")); }
            }
        }
        self.err(d);
    }
    /// 拿到的是迭代器，用的时候却当成了现成的列表
    pub(super) fn is_iter(&mut self, t: Ty) -> bool {
        let t = self.sh(t);
        let id = self.p.lang_trait("Iterator");
        matches!(t.kind(), TyKind::Adt(..)) && { let item = self.inf.fresh(); matches!(self.inf.solve(&TraitRef { id, args: vec![t, item] }), Solved::Yes(_)) }
    }
    pub(super) fn need_trait(&mut self, n: &str, t: Ty, span: Span) {
        let id = self.p.lang_trait(n);
        self.pending.push(Oblig { tr: TraitRef { id, args: vec![t] }, span, why: None });
    }

    // ------------------------------------------------------------ 变量与作用域
    pub(super) fn declare(&mut self, id: Ident, ty: Ty, kind: VarKind) -> VarId {
        if let Some(v) = self.or_binds.as_ref().and_then(|b| b.iter().find(|x| x.0 == id.name).map(|x| x.1)) {
            let t = self.out.vars[v.i()].ty;
            if !self.inf.unify(t, ty) {
                let (a, b, n) = (self.show(t), self.show(ty), id.name);
                self.err(Diag::error("E0306", id.span, tr!("`{n}` has type `{b}` here but `{a}` in the first alternative", "`{n}` 在这里的类型是 `{b}`，而在第一个分支里是 `{a}`")));
            }
            self.var_refs.push((id.span, v));
            return v;
        }
        let v = VarId(self.out.vars.len() as u32);
        self.out.vars.push(VarInfo { name: id.name, span: id.span, ty, kind, depth: self.lambdas.len(), used: false, mutated: false });
        self.scopes.last_mut().unwrap().push((id.name, v));
        self.var_refs.push((id.span, v));
        v
    }
    pub(super) fn find_var(&self, n: Sym) -> Option<VarId> { self.scopes.iter().rev().find_map(|s| s.iter().rev().find(|x| x.0 == n).map(|x| x.1)) }
    pub(super) fn scoped<R>(&mut self, f: impl FnOnce(&mut Self) -> R) -> R { self.scopes.push(vec![]); let r = f(self); self.scopes.pop(); r }

    // ------------------------------------------------------------ 语句
    pub(super) fn block(&mut self, b: &Block, exp: Expect) -> Ty { self.scoped(|s| s.block_inner(b, exp)) }
    fn block_inner(&mut self, b: &Block, exp: Expect) -> Ty {
        let mut never = false;
        let mut warned = false;
        let n = b.stmts.len();
        for (i, st) in b.stmts.iter().enumerate() {
            if never && !warned && !self.quiet {
                warned = true;
                self.err(Diag::warning("W0205", st.span, tr!("unreachable code", "这段代码永远不会执行")));
            }
            if i + 1 == n {
                if let StmtKind::Expr(e) = &st.kind {
                    let t = match exp { Expect::Discard => self.discard(e), Expect::Has(w) => self.tail(e, w), Expect::No => self.expr(e, Expect::No) };
                    self.flush(false);
                    return if never { Ty::never() } else { t };
                }
                // 最后一句没有写完：不知道会得到什么，不再说它“没有返回值”
                if let StmtKind::Error = &st.kind { return Ty::error(); }
            }
            never |= self.stmt(st);
            self.flush(false);
        }
        if never { Ty::never() } else { Ty::unit() }
    }
    fn tail(&mut self, e: &Expr, w: Ty) -> Ty {
        let t = self.expr(e, Expect::Has(w));
        if self.sh(t).is_never() { return Ty::never(); }
        let borrow = matches!(self.sh(w).kind(), TyKind::Ref(..));
        if self.coerce(e, t, w, borrow) { return w; }
        // `()!` 函数的最后一句和 `()` 函数一样，可以是一个不需要结果的调用
        let s = self.sh(t);
        if self.p.as_result(s).is_none() && !s.is_error() && self.p.as_result(self.sh(w)).map_or(false, |x| self.sh(x.0).is_unit()) {
            self.unused(e, s);
            self.push_adj(e, Adjust::Done(w));
        } else { self.mismatch(e, t, w); }
        w
    }
    /// 引号用错了：`'a'` 是字符，`"a"` 是字符串。返回换好引号的写法
    pub(super) fn requote(&self, e: &Expr, want: Ty) -> Option<String> {
        let src = self.p.sm.snippet(e.span);
        let inner = src.get(1..src.len().checked_sub(1)?)?;
        // 字节可以直接和字符字面量比较
        let ch = matches!(want.kind(), TyKind::Char) || want.as_int() == Some(IntTy::U8);
        match (&e.kind, ch) {
            (ExprKind::Char(_), _) if self.p.is_str(want) => Some(format!("\"{}\"", match inner { "\"" => "\\\"", "\\'" => "'", s => s })),
            (ExprKind::Str(s), true) if s.chars().count() == 1 && src.starts_with('"') && !inner.starts_with('"') => Some(format!("'{}'", match inner { "'" => "\\'", "\\\"" => "\"", s => s })),
            _ => None,
        }
    }
    /// `int.max`、`i32.MAX`、`float.INF`：数值类型的极限在衡里是函数，写成调用
    pub(super) fn limit(&self, e: &Expr) -> Option<String> {
        let (t, n) = self.p.sm.snippet(e.span).split_once('.')?;
        limit(t, n)
    }
    /// 算出来却没有用到的值
    fn unused(&mut self, e: &Expr, s: Ty) {
        if self.quiet || s.is_never() || s.is_error() || s.is_unit() { return; }
        if matches!(e.kind, ExprKind::Compare(..) | ExprKind::Binary(..) | ExprKind::Name(_) | ExprKind::Int(..) | ExprKind::Float(..) | ExprKind::Bool(_) | ExprKind::Field(..) | ExprKind::Index(..)) {
            let mut d = Diag::warning("W0203", e.span, tr!("this value is not used", "这个值没有被使用"));
            if let ExprKind::Compare(_, v) = &e.kind { if v[0].0 == CmpOp::Eq { d = d.help(tr!("did you mean `=`?", "是不是想写 `=`？")); } }
            self.err(d);
        }
    }
    /// 语句位置的表达式：值被丢弃
    fn discard(&mut self, e: &Expr) -> Ty {
        let t = self.expr(e, Expect::Discard);
        let s = self.sh(t);
        if self.p.as_result(s).is_some() {
            self.err(Diag::error("E0307", e.span, tr!("this may fail, and the error is being ignored", "这个操作可能失败，而错误被忽略了"))
                .maybe(tr!("add `?` to pass the error to the caller", "加上 `?` 把错误交给调用者"), e.span.end(), "?")
                .help(tr!("or handle it: `match`, `?? default`, or explicitly discard with `_ = …`", "或者处理它：`match`、`?? 默认值`，或用 `_ = …` 明确丢弃")));
        } else { self.unused(e, s); }
        if s.is_never() { s } else { Ty::unit() }
    }
    /// 返回：这条语句之后是否不可达
    fn stmt(&mut self, st: &Stmt) -> bool {
        match &st.kind {
            StmtKind::Pass | StmtKind::Error => false,
            StmtKind::Expr(e) => { let t = self.discard(e); self.sh(t).is_never() }
            StmtKind::Let { is_var, pat, ty, init } => self.let_(*is_var, pat, ty.as_ref(), init),
            StmtKind::Assign { target, op, op_id, value } => { self.assign(target, *op, *op_id, Val::Expr(value)); false }
            StmtKind::MultiAssign { targets, values, ids } => {
                // 名字都还没有声明过：意思是 `var a, b = …`
                let fresh: Vec<Ident> = targets.iter().filter_map(|t| self.missing(t)).collect();
                if fresh.len() == targets.len() && (values.len() == 1 || values.len() == targets.len()) {
                    let names = fresh.iter().map(|i| i.name.as_str()).collect::<Vec<_>>().join(", ");
                    let at = fresh[0].span;
                    self.err(Diag::error("E0230", at.to(fresh[fresh.len() - 1].span), tr!("cannot find variables `{names}`", "找不到变量 `{names}`")).maybe(tr!("declare them first: `var {names} = …`", "请先声明：`var {names} = …`"), at.start(), "var "));
                    let tys: Vec<Ty> = values.iter().map(|v| self.expr(v, Expect::No)).collect();
                    let tys = if values.len() == targets.len() { tys } else { match self.sh(tys[0]).kind() { TyKind::Tuple(w) if w.len() == fresh.len() => w.clone(), _ => vec![Ty::error(); fresh.len()] } };
                    for ((id, t), e) in fresh.into_iter().zip(tys).zip(targets) { self.assume(id, t); self.out.types.insert(e.id, t); }
                    return false;
                }
                if targets.len() == values.len() {
                    for ((t, v), id) in targets.iter().zip(values).zip(ids) { self.assign_part(t, *id, Val::Expr(v)); }
                    return false;
                }
                let (a, b) = (targets.len(), values.len());
                if b != 1 { self.err(Diag::error("E0312", st.span, tr!("{a} targets but {b} values", "左边有 {a} 个目标，右边有 {b} 个值"))); return false; }
                let t = self.expr(&values[0], Expect::No);
                let t = self.inf.force(t);
                let parts = match t.kind() {
                    TyKind::Tuple(w) if w.len() == a => w.clone(),
                    k => {
                        let ts = self.show(t);
                        let msg = if let TyKind::Tuple(w) = k { let b = w.len(); tr!("{a} targets, but the tuple has {b} values", "左边有 {a} 个目标，元组里有 {b} 个值") } else { tr!("`{ts}` is not a tuple and cannot be split into {a} parts", "`{ts}` 不是元组，不能拆成 {a} 份") };
                        if !t.is_error() { self.err(Diag::error("E0312", values[0].span, msg)); }
                        vec![Ty::error(); a]
                    }
                };
                for ((x, w), id) in targets.iter().zip(parts).zip(ids) { self.assign_part(x, *id, Val::Part(w)); }
                false
            }
            StmtKind::While { cond, body } => {
                self.scopes.push(vec![]);
                self.cond(cond);
                self.loops.push(false);
                self.block(body, Expect::Discard);
                let brk = self.loops.pop().unwrap();
                self.scopes.pop();
                !brk && cond.len() == 1 && matches!(&cond[0], CondPart::Expr(Expr { kind: ExprKind::Bool(true), .. }))
            }
            StmtKind::For { pat, iter, body, id } => {
                self.scoped(|s| {
                    s.for_head(pat, iter, *id);
                    s.loops.push(false);
                    s.block(body, Expect::Discard);
                    s.loops.pop();
                });
                false
            }
        }
    }
    fn let_(&mut self, is_var: bool, pat: &Pat, ty: Option<&TypeExpr>, init: &Expr) -> bool {
        let (mut mode, e) = init.strip_mode();
        let t = match ty {
            Some(te) => {
                let w = self.resolve_ty(te);
                let w = if let TyKind::Ref(m, i) = w.kind() { if mode.is_none() { mode = Some(if *m { Mode::Mut } else { Mode::Ref }); } *i } else { w };
                self.check(e, w, !is_var || mode == Some(Mode::Ref));
                if mode == Some(Mode::Mut) { self.mut_dyn(e); }
                w
            }
            None => {
                let t = self.expr(e, Expect::No);
                // `let a = xs.first()`：朴素的内容抄一份，`a` 就不再借着 `xs`
                match self.p.as_option(self.sh(t)).map(|x| self.sh(x).kind()) {
                    Some(TyKind::Ref(false, i)) if mode.is_none() && self.inf.is_plain(*i) => { let w = self.p.option(*i); self.push_adj(e, Adjust::Copied(w)); w }
                    _ => t,
                }
            }
        };
        let ts = self.sh(t);
        // `var cur = ref node`：可以重新指向别处的借用
        if let (true, Some(Mode::Ref), PatKind::Bind(id)) = (is_var, mode, &pat.kind) {
            let r = Ty::mk_ref(false, t);
            let v = self.declare(*id, r, VarKind::Var);
            self.out.pats.insert(pat.id, PatRes::Bind(v));
            self.out.pat_tys.insert(pat.id, r);
            self.out.types.insert(init.id, if init.id == e.id { t } else { r });
            return ts.is_never();
        }
        if ts.is_unit() && !self.quiet && matches!(pat.kind, PatKind::Bind(_)) {
            self.err(Diag::warning("W0206", init.span, tr!("this expression has no value", "这个表达式没有值")));
        }
        if mode == Some(Mode::Mut) {
            self.need_mut(e);
            if is_var { self.err(Diag::error("E0311", init.span, tr!("`mut` creates an alias; bind it with `let`", "`mut` 得到的是别名，请用 `let` 绑定"))); }
        }
        let kind = if mode == Some(Mode::Mut) { VarKind::PatMut } else if is_var { VarKind::Var } else { VarKind::Let };
        let place = self.is_place(e);
        let n0 = self.out.vars.len();
        self.pat(pat, t, kind);
        if place { for i in n0..self.out.vars.len() { self.from_place.insert(i as u32); } }
        // 这些值换成借用也说得通，之后写 `x = ref …` 时可以给出建议
        if is_var && mode.is_none() && matches!(pat.kind, PatKind::Bind(_)) && (place || matches!(e.kind, ExprKind::Str(_)) || self.out.derefs.contains_key(&e.id)) { self.from_lent.insert(n0 as u32, init.span); }
        if !matches!(pat.kind, PatKind::Bind(_) | PatKind::Wild) { self.matches.push(MatchCheck { ty: t, arms: vec![(pat.clone(), false)], span: pat.span, kind: MatchKind::Bind }); }
        if mode.is_some() { self.out.types.insert(init.id, t); }
        ts.is_never()
    }
    pub(super) fn cond(&mut self, c: &Cond) {
        for part in c {
            match part {
                CondPart::Expr(e) => self.check_cond(e),
                CondPart::Let(p, e) => {
                    let (m, inner) = e.strip_mode();
                    let t = self.expr(inner, Expect::No);
                    if m.is_some() { self.out.types.insert(e.id, t); }
                    if m == Some(Mode::Mut) { self.need_mut(inner); }
                    self.pat(p, t, if m == Some(Mode::Mut) { VarKind::PatMut } else { VarKind::Let });
                }
            }
        }
    }
    pub(super) fn check_cond(&mut self, e: &Expr) {
        let t = self.expr(e, Expect::Has(Ty::bool()));
        let s = self.sh(t);
        if self.inf.unify(t, Ty::bool()) || s.is_never() { return; }
        let ts = self.show(t);
        let src = self.p.sm.snippet(e.span).to_string();
        let mut d = Diag::error("E0313", e.span, tr!("condition must be `bool`, found `{ts}`", "条件必须是 `bool`，这里是 `{ts}`"));
        if self.p.as_option(s).is_some() {
            d = d.help(tr!("test it with `if let Some(x) = {src}:` or `{src}.is_some()`", "可以写 `if let Some(x) = {src}:` 或 `{src}.is_some()`"));
        } else if s.is_int() || self.inf.var_kind(s) == Some(Var::Int) {
            d = d.fix(tr!("compare explicitly: `{src} != 0`", "请明确比较：`{src} != 0`"), e.span.end(), " != 0");
        } else if matches!(s.kind(), TyKind::Adt(..)) {
            d = d.help(tr!("there is no implicit truthiness; test for emptiness with `not {src}.is_empty()`", "没有隐式的真假值；判断是否非空用 `not {src}.is_empty()`"));
        }
        self.err(d);
    }
    pub(super) fn for_head(&mut self, pat: &Pat, iter: &Expr, id: NodeId) {
        let (mode, e) = iter.strip_mode();
        if let ExprKind::Range(Some(a), Some(b), _) = &e.kind {
            let t = self.expr(a, Expect::No);
            let tb = self.expr(b, Expect::Has(t));
            if !self.inf.unify(t, tb) { self.mismatch(b, tb, t); }
            let s = self.sh(t);
            if !(s.is_int() || self.inf.var_kind(s) == Some(Var::Int) || s.is_error()) {
                let ts = self.show(t);
                self.err(Diag::error("E0314", e.span, tr!("ranges are made of integers, not `{ts}`", "区间只能由整数组成，不能是 `{ts}`")));
            }
            self.out.types.insert(e.id, Ty::unit());
            self.out.fors.insert(id, ForKind::Range(t));
            self.pat(pat, t, VarKind::Let);
            return;
        }
        let t = self.expr(e, Expect::No);
        if mode.is_some() { self.out.types.insert(iter.id, t); }
        let t = self.inf.force(t);
        if t.is_error() { self.pat(pat, Ty::error(), VarKind::Let); return; }
        let itr = self.p.lang_trait("Iterator");
        let next = self.p.tr(itr).methods[0];
        let item = self.inf.fresh();
        let (mut make, mut iter_ty) = (None, t);
        if !matches!(self.inf.solve(&TraitRef { id: itr, args: vec![t, item] }), Solved::Yes(_)) {
            let names: &[&str] = match mode { Some(Mode::Mut) => &["iter_mut"], Some(Mode::Own) => &["into_iter"], _ if self.is_place(e) => &["iter"],
                // 朴素元素的列表字面量：借用它就够了，元素可以留在栈上
                _ if matches!(e.kind, ExprKind::List(_)) && matches!(t.kind(), TyKind::Adt(_, s) if self.inf.is_plain(s[0])) => &["iter"],
                _ => &["into_iter", "iter"] };
            for n in names {
                if let Some((c, ret)) = self.syntax_info(e, t, n, iter.span) {
                    if mode == Some(Mode::Mut) { self.need_mut(e); }
                    let m = c.args[0].mode;
                    make = Some((c, m));
                    iter_ty = ret;
                    break;
                }
            }
            if make.is_none() || !matches!(self.inf.solve(&TraitRef { id: itr, args: vec![iter_ty, item] }), Solved::Yes(_)) {
                let ts = self.show(t);
                let mut d = Diag::error("E0315", iter.span, tr!("cannot loop over `{ts}`", "不能遍历 `{ts}`"));
                if t.is_int() { let src = self.p.sm.snippet(e.span).to_string(); d = d.fix(tr!("loop over a range: `0..{src}`", "请遍历一个区间：`0..{src}`"), e.span.start(), "0.."); }
                else if make.is_some() { let r = self.show(iter_ty); d = d.help(tr!("its `iter` returns `{r}`, which does not implement `Iterator`", "它的 `iter` 返回 `{r}`，而这个类型没有实现 `Iterator`")); }
                else {
                    d = d.help(if mode == Some(Mode::Mut) { tr!("this type has no `iter_mut` method", "这个类型没有 `iter_mut` 方法") } else { tr!("a type is iterable if it has an `iter()` method or implements `Iterator`", "类型要有 `iter()` 方法或实现 `Iterator` 才能遍历") });
                    d = self.shape_help(d, t, match mode { Some(Mode::Mut) => &["iter_mut"], Some(Mode::Own) => &["into_iter"], _ => &["iter"] });
                }
                self.err(d);
                self.pat(pat, Ty::error(), VarKind::Let);
                return;
            }
        }
        let next = CallInfo { callee: Callee::Trait(next, vec![iter_ty, item]), args: vec![CallArg { mode: Mode::Mut, ty: iter_ty, src: ArgSrc::Recv }], ret: self.p.option(item) };
        self.out.fors.insert(id, ForKind::Iter { make, iter_ty, next, item });
        self.pat(pat, item, if mode == Some(Mode::Mut) { VarKind::PatMut } else { VarKind::Let });
        if !matches!(pat.kind, PatKind::Bind(_) | PatKind::Wild) { self.matches.push(MatchCheck { ty: item, arms: vec![(pat.clone(), false)], span: pat.span, kind: MatchKind::Bind }); }
    }

    /// 没有声明就赋值的变量：报错之后当作已经声明过，后面用到它的地方不再报错
    fn assume(&mut self, id: Ident, t: Ty) {
        let v = self.declare(id, t, VarKind::Var);
        // 当作声明在最外层：闭包里赋值、闭包外使用时都找得到
        self.out.vars[v.i()].depth = 0;
        (self.out.vars[v.i()].used, self.out.vars[v.i()].mutated) = (true, true);
        let entry = self.scopes.last_mut().unwrap().pop().unwrap();
        self.scopes[0].push(entry);
    }
    /// 把值交给目标：值是表达式时可以做隐式转换，是元组的一部分时类型必须一致
    fn put(&mut self, target: &Expr, v: Val, want: Ty) {
        match v {
            Val::Expr(e) => { self.check(e, want, false); }
            Val::Part(t) => {
                let (g, w) = (self.sh(t), self.sh(want));
                if g.is_error() || w.is_error() || self.inf.unify(g, w) { return; }
                let (g, w) = (self.show(g), self.show(w));
                self.err(Diag::error("E0308", target.span, tr!("this is `{w}`, but the value for it is `{g}`", "它的类型是 `{w}`，要放进来的值是 `{g}`")).help(tr!("take the tuple apart with `let` first, then convert", "先用 `let (…) = …` 拆开元组，再转换")));
            }
        }
    }
    /// 赋值的目标是还没有声明过的名字
    fn missing(&self, t: &Expr) -> Option<Ident> {
        match &t.kind { ExprKind::Name(n) if n.as_str() != "_" && self.find_var(*n).is_none() && self.p.lookup(self.module, *n).is_none() => Some(Ident { name: *n, span: t.span }), _ => None }
    }
    /// `a, b = …` 里的一项
    fn assign_part(&mut self, target: &Expr, op_id: NodeId, value: Val) {
        let Some(id) = self.missing(target) else { return self.assign(target, None, op_id, value) };
        let n = id.name;
        self.err(Diag::error("E0230", id.span, tr!("cannot find variable `{n}`", "找不到变量 `{n}`")).help(tr!("declare it on a line above: `var {n} = …`", "请在前面声明：`var {n} = …`")));
        let t = match value { Val::Expr(v) => self.expr(v, Expect::No), Val::Part(t) => t };
        self.assume(id, t);
        self.out.types.insert(target.id, t);
    }
    fn assign(&mut self, target: &Expr, op: Option<BinOp>, op_id: NodeId, value: Val) {
        if let (ExprKind::Name(n), None) = (&target.kind, op) {
            if n.as_str() == "_" { if let Val::Expr(v) = value { self.expr(v, Expect::No); } self.out.types.insert(target.id, Ty::unit()); return; }
            if self.missing(target).is_some() {
                let nm = *n;
                let locals: Vec<Sym> = self.scopes.iter().flatten().map(|x| x.0).collect();
                let d = Diag::error("E0230", target.span, tr!("cannot find variable `{nm}`", "找不到变量 `{nm}`"));
                let title = tr!("declare it first: `var {nm} = …`", "请先声明：`var {nm} = …`");
                // 没有相近的名字，就不是拼错，只能是忘了声明
                self.err(match super::collect::similar(&nm, locals.into_iter()) {
                    Some(s) => d.maybe(title, target.span.start(), "var ").maybe(tr!("did you mean `{s}`?", "是不是想写 `{s}`？"), target.span, s.as_str()),
                    None => d.fix(title, target.span.start(), "var "),
                });
                // 当作已经声明过，后面用到它的地方不再报错
                let t = match value { Val::Expr(v) => self.expr(v, Expect::No), Val::Part(t) => t };
                self.assume(Ident { name: nm, span: target.span }, t);
                self.out.types.insert(target.id, t);
                return;
            }
        }
        // m[k] = v
        if let (ExprKind::Index(b, idx), None) = (&target.kind, op) {
            if idx.len() == 1 && !matches!(idx[0].kind, ExprKind::Range(..)) && self.try_path(b, false).is_none() {
                let bt = self.expr(b, Expect::No);
                let bt = self.inf.force(bt);
                if let Some((c, _)) = self.syntax_info(b, bt, "set_at", target.span) {
                    self.need_mut(b);
                    self.check_arg(&idx[0], c.args[1].mode, c.args[1].ty);
                    self.put(target, value, c.args[2].ty);
                    self.out.types.insert(target.id, c.args[2].ty);
                    self.out.calls.insert(op_id, c);
                    return;
                }
            }
        }
        let t = self.expr(target, Expect::No);
        // 下标赋值走 `at_mut`，它的返回类型决定能不能改
        let layers = match self.out.calls_mut.get(&target.id).map(|c| c.ret) {
            Some(r) => { let (mut v, mut t) = (vec![], self.sh(r)); while let TyKind::Ref(m, i) = t.kind() { v.push(*m); t = self.sh(*i); } v }
            None => self.out.derefs.get(&target.id).cloned().unwrap_or_default(),
        };
        let k = layers.iter().take_while(|m| **m).count();
        let fixed = matches!(target.kind, ExprKind::Index(..)) && !self.out.calls_mut.contains_key(&target.id);
        if op.is_none() && k < layers.len() && !fixed {
            // 目标存放的是借用：重新指向，而不是修改它指向的内容
            let want = layers[k..].iter().rev().fold(t, |t, m| Ty::mk_ref(*m, t));
            match &target.kind {
                ExprKind::Name(_) => if let Some(Res::Local(v)) = self.out.res.get(&target.id).cloned() { self.need_mut_var(target, v); },
                ExprKind::Field(b, _) | ExprKind::Index(b, _) | ExprKind::Deref(b) => { let _ = self.adj_mut(b) && self.need_mut(b); }
                _ => { self.need_mut(target); }
            }
            self.put(target, value, want);
            return;
        }
        let ok = self.need_mut(target);
        // `var w = first(xs)` 要的是自己的一份；想让它能指向别处，声明时就得写 `ref`
        if let (None, Some(Res::Local(v)), Val::Expr(e)) = (op, self.out.res.get(&target.id), &value) {
            if let (Some(&at), ExprKind::Moded(Mode::Ref, x), false) = (self.from_lent.get(&v.0), &e.kind, self.inf.is_plain(t)) {
                let n = self.out.vars[v.i()].name;
                self.expr(x, Expect::No);
                self.err(Diag::error("E0308", e.span, tr!("`{n}` owns its value, so it cannot point somewhere else", "`{n}` 拥有自己的值，不能指向别处"))
                    .label(at, tr!("this is declared without `ref`", "这里声明时没有写 `ref`"))
                    .fix(tr!("to let `{n}` point at borrowed values, declare it as `var {n} = ref …`", "要让 `{n}` 指向借来的值，声明时写 `var {n} = ref …`"), at.start(), "ref "));
                return;
            }
        }
        let (Some(op), Val::Expr(value)) = (op, value) else {
            match value {
                // 不能修改的多半是个别名，类型对不上只是连带的
                Val::Expr(v) if !ok => { self.expr(v, Expect::Has(t)); }
                v => self.put(target, v, t),
            }
            return;
        };
        let ts = self.sh(t);
        let v = self.expr(value, if matches!(op, BinOp::Shl | BinOp::Shr) { Expect::No } else { Expect::Has(t) });
        let vs = self.sh(v);
        if ts.is_error() || vs.is_error() || vs.is_never() { return; }
        if self.numeric(ts) && self.numeric(vs) {
            if op == BinOp::Div && !(ts.is_float() || self.inf.var_kind(ts) == Some(Var::Float)) {
                let tn = self.show(t);
                self.err(Diag::error("E0316", target.span.to(value.span), tr!("`/` produces a float, which cannot be stored in `{tn}`", "`/` 的结果是小数，不能存进 `{tn}`")).help(tr!("use `//=` for integer division", "整除请用 `//=`")));
            } else if matches!(op, BinOp::Shl | BinOp::Shr) && (vs.is_int() || self.inf.var_kind(vs) == Some(Var::Int)) || self.inf.unify(t, v) {
            } else if ts.is_float() && vs.is_int() { self.push_adj(value, Adjust::ToFloat(ts)); }
            else { self.mismatch(value, v, t); }
            return;
        }
        if let Some((tn, ta)) = op_trait(op) {
            if let Some(&tid) = self.p.lang.traits.get(ta) {
                let r = self.inf.fresh();
                self.inf.unify(r, v);
                if let Solved::Yes(_) = self.inf.solve(&TraitRef { id: tid, args: vec![t, r] }) {
                    let f = self.p.tr(tid).methods[0];
                    self.out.calls.insert(op_id, CallInfo { callee: Callee::Trait(f, vec![t, r]), args: vec![CallArg { mode: Mode::Mut, ty: t, src: ArgSrc::Recv }, CallArg { mode: Mode::Ref, ty: r, src: ArgSrc::Expr(0) }], ret: Ty::unit() });
                    return;
                }
            }
            if let Some((c, ret)) = self.op_call(tn, target, t, value) {
                if self.inf.unify(ret, t) { self.out.calls.insert(op_id, c); return; }
            }
        }
        let (a, b, o) = (self.show(t), self.show(v), op.text());
        let mut d = Diag::error("E0317", target.span.to(value.span), tr!("cannot use `{o}=` with `{a}` and `{b}`", "`{a}` 和 `{b}` 不能用 `{o}=`"));
        if self.p.is_str(ts) { d = d.help(tr!("convert the value first: `str(…)` or an f-string", "先转换成字符串：`str(…)` 或 f-string")); }
        self.err(d);
    }

    // ------------------------------------------------------------ 类型匹配与隐式转换
    pub(super) fn resolve_ty(&mut self, te: &TypeExpr) -> Ty {
        let env = self.inf.env.clone();
        let p = self.p;
        let cx = TyCx { module: self.module, generics: &env, self_ty: self.self_ty };
        let inf = &mut self.inf;
        p.resolve_ty_with(&cx, te, &mut || Some(inf.fresh()))
    }
    pub(super) fn push_adj(&mut self, e: &Expr, a: Adjust) { self.out.adjusts.entry(e.id).or_default().push(a); }
    pub(super) fn numeric(&self, t: Ty) -> bool { let t = self.sh(t); t.is_int() || t.is_float() || matches!(self.inf.var_kind(t), Some(Var::Int | Var::Float)) }

    /// 智能指针解引用一层：(deref, deref_mut, substs, 目标类型)
    pub(super) fn deref_step(&mut self, t: Ty) -> Option<(FnId, Option<FnId>, Vec<Ty>, Ty)> {
        let t = self.sh(t);
        if !matches!(t.kind(), TyKind::Adt(..)) { return None; }
        let d = *self.p.lang.traits.get("Deref")?;
        let target = self.inf.fresh();
        if !matches!(self.inf.solve(&TraitRef { id: d, args: vec![t, target] }), Solved::Yes(_)) { return None; }
        let dm = self.p.lang_trait("DerefMut");
        let m = matches!(self.inf.solve(&TraitRef { id: dm, args: vec![t, target] }), Solved::Yes(_));
        Some((self.p.tr(d).methods[0], if m { Some(self.p.tr(dm).methods[0]) } else { None }, vec![t, target], self.inf.zonk(target)))
    }
    /// 让 `e`（类型 got）适配 want；必要时记录调整。borrow：这里只需要借用。
    pub(super) fn coerce(&mut self, e: &Expr, got: Ty, want: Ty, borrow: bool) -> bool {
        let (g, w) = (self.sh(got), self.sh(want));
        // 出错的值：类型跟着变成“错误”，后面不再重复报错
        if g.is_error() { self.inf.unify(w, g); return true; }
        if g.is_never() || w.is_error() { return true; }
        if let TyKind::Ref(gm, gi) = g.kind() {
            // 显式的 `ref x` / `mut x` 值
            if self.inf.unify(g, w) { return true; }
            if let TyKind::Ref(wm, wi) = w.kind() {
                if *wm && !*gm { return false; }
                if self.inf.unify(*gi, *wi) { return true; }
                // ref boxed：穿过智能指针
                if let ExprKind::Moded(_, inner) = &e.kind { if self.deref_coerce(inner, *gi, *wi) { return true; } }
            }
        } else if let TyKind::Ref(m, inner) = w.kind() {
            if self.inf.unify(g, *inner) || self.deref_coerce(e, g, *inner) {
                if *m { self.need_mut(e); }
                self.push_adj(e, Adjust::AutoRef(*m, *inner));
                return true;
            }
            return false;
        }
        if self.inf.unify(g, w) { return true; }
        if let Some(inner) = self.p.as_option(w) {
            // `xs.get(i)` 用在需要 `int?` 的地方：里面是朴素值，抄一份没有代价
            if let Some(TyKind::Ref(false, x)) = self.p.as_option(g).map(|t| self.sh(t).kind()) { if self.inf.is_plain(*x) && self.inf.unify(*x, inner) { self.push_adj(e, Adjust::Copied(w)); return true; } }
            if self.p.as_option(g).is_none() && self.coerce(e, g, inner, false) { self.push_adj(e, Adjust::WrapSome(w)); return true; }
        }
        if let Some((ok, _)) = self.p.as_result(w) {
            // `m.get(k).ok_or("…")` 用在需要 `float!` 的地方，同上
            if let Some((r, e2)) = self.p.as_result(g) { if let TyKind::Ref(false, x) = self.sh(r).kind() { if self.inf.is_plain(*x) && self.inf.unify(*x, ok) && self.inf.unify(e2, self.p.as_result(w).unwrap().1) { self.push_adj(e, Adjust::Copied(w)); return true; } } }
            if self.p.as_result(g).is_none() && self.coerce(e, g, ok, false) { self.push_adj(e, Adjust::WrapOk(w)); return true; }
        }
        if borrow {
            if let TyKind::Dyn(t, args) = w.kind() {
                if !matches!(g.kind(), TyKind::Dyn(..)) {
                    let mut a = vec![g];
                    a.extend(args.iter().copied());
                    if let Solved::Yes(_) = self.inf.solve(&TraitRef { id: *t, args: a }) { self.push_adj(e, Adjust::DynRef(g, w)); return true; }
                }
            }
            return self.deref_coerce(e, g, w);
        }
        false
    }
    fn deref_coerce(&mut self, e: &Expr, g: Ty, w: Ty) -> bool {
        let mut cur = g;
        let mut steps = vec![];
        for _ in 0..4 {
            let Some((f, fm, s, t)) = self.deref_step(cur) else { return false };
            steps.push(Adjust::Deref(f, fm, s, t));
            if self.inf.unify(t, w) { for s in steps { self.push_adj(e, s); } return true; }
            cur = t;
        }
        false
    }
    pub(super) fn check(&mut self, e: &Expr, want: Ty, borrow: bool) -> Ty {
        let t = self.expr(e, Expect::Has(want));
        if !self.coerce(e, t, want, borrow) { self.mismatch(e, t, want); }
        t
    }
    pub(super) fn mismatch(&mut self, e: &Expr, got: Ty, want: Ty) {
        let (gs, ws) = (self.sh(got), self.sh(want));
        let (g, w) = (self.show(got), self.show(want));
        let src = self.p.sm.snippet(e.span).to_string();
        let short = src.len() < 40 && !src.contains('\n');
        let mut d = Diag::error("E0308", e.span, tr!("expected `{w}`, found `{g}`", "此处应为 `{w}`，实际是 `{g}`"));
        if let (true, ExprKind::If(i)) = (gs.is_unit(), &e.kind) {
            if i.els.is_none() { self.err(d.help(tr!("an `if` without `else` has no value; add `else: …`", "没有 `else` 的 `if` 没有值，请补上 `else: …`"))); return; }
        }
        let int_g = gs.is_int() || self.inf.var_kind(gs) == Some(Var::Int);
        let flt_g = gs.is_float() || self.inf.var_kind(gs) == Some(Var::Float);
        // 迭代器收集出来的是借用
        if let (TyKind::Adt(a, x), TyKind::Adt(b, y)) = (gs.kind(), ws.kind()) {
            if a == b && x.len() == 1 && matches!(self.sh(x[0]).kind(), TyKind::Ref(_, i) if self.inf.unify(*i, y[0])) && src.contains(".collect()") {
                let i = self.show(y[0]);
                self.err(d.note(tr!("the items are borrowed", "里面的元素是借来的")).help(tr!("copy each one before collecting: `.map(x => x.copy()).collect()`; or keep the borrows: `List[ref {i}]`", "收集之前逐个复制：`.map(x => x.copy()).collect()`；只是看的话，类型写成 `List[ref {i}]`")));
                return;
            }
        }
        let peeled = if let (ExprKind::Moded(_, x), TyKind::Ref(_, i)) = (&e.kind, gs.kind()) { if self.inf.unify(*i, want) { Some(x.span) } else { None } } else { None };
        if let Some(x) = peeled {
            d = d.fix(tr!("the mode is not needed here; use the value directly", "这里不需要写 `ref`/`mut`，直接用这个值"), Span { hi: x.lo, ..e.span }, "");
        } else if let (Some(TyKind::Ref(false, x)), Some(y), true) = (self.p.as_option(gs).map(|t| self.sh(t).kind()), self.p.as_option(ws), short) {
            if self.inf.unify(*x, y) { d = d.maybe(tr!("copy what is inside: `.copy()`", "把里面的值复制一份：`.copy()`"), e.span.end(), ".copy()"); }
        } else if self.p.as_option(gs).map_or(false, |x| self.inf.unify(x, want)) {
            d = d.help(tr!("the value may be missing; provide a default with `?? value`, or test it with `if let Some(x) = …`", "这个值可能不存在：用 `?? 默认值` 给出默认值，或用 `if let Some(x) = …` 判断"));
        } else if self.p.as_result(gs).map_or(false, |x| self.inf.unify(x.0, want)) {
            d = d.maybe(tr!("this may fail; add `?` to pass the error on", "这个操作可能失败；加 `?` 把错误往上传"), e.span.end(), "?");
        } else if self.p.as_result(gs).is_some() && self.p.as_result(ws).map_or(false, |x| self.sh(x.0).is_unit()) {
            d = d.maybe(tr!("add `?`: errors are passed on, the value is dropped", "加 `?`：错误往上传，值被丢弃"), e.span.end(), "?");
        } else if int_g && matches!(ws.kind(), TyKind::Adt(a, _) if *a == self.p.lang_adt("Range")) {
            d = d.help(tr!("give a range: `low..high`", "这里需要一个区间，写作 `下限..上限`"));
        } else if let (TyKind::Adt(a, _), true) = (ws.kind(), self.is_iter(gs)) {
            let to = |n: &str| self.p.lang.adts.get(n) == Some(a);
            let m = if to("Set") { "to_set" } else if to("Map") { "to_map" } else { "collect" };
            if m != "collect" || to("List") { d = d.fix(tr!("this is an iterator; gather its items with `.{m}()`", "这是迭代器，用 `.{m}()` 把里面的值收起来"), e.span.end(), format!(".{m}()")); }
        } else if let (Some(at), true) = (self.p.sm.files[e.span.file as usize].text[..e.span.lo as usize].trim_end().strip_suffix(".append("), matches!(ws.kind(), TyKind::Adt(a, v) if *a == self.p.lang_adt("List") && self.inf.unify(v[0], gs))) {
            let at = at.len() + 1;
            d = d.fix(tr!("`append` takes a whole list; add one item with `push`", "`append` 加入的是另一个列表；加入一个元素用 `push`"), Span::new(e.span.file, at, at + "append".len()), "push");
        } else if let Some(lit) = self.requote(e, ws).or_else(|| self.limit(e).filter(|_| matches!(gs.kind(), TyKind::Fn(..)))) {
            d = d.fix(tr!("write `{lit}`", "写成 `{lit}`"), e.span, lit);
        } else if self.p.is_str(ws) && short {
            d = d.maybe(tr!("convert it: `str({src})` or `f\"{{{src}}}\"`", "转换成字符串：`str({src})` 或 `f\"{{{src}}}\"`"), e.span, format!("str({})", src));
        } else if ws.is_float() && int_g && short {
            d = d.maybe(tr!("convert it: `float({src})`", "转换：`float({src})`"), e.span, format!("float({})", src));
        } else if let (true, true, ExprKind::Binary(BinOp::Div, a, b)) = (ws.is_int(), flt_g, &e.kind) {
            let (a, b) = (self.p.sm.snippet(a.span).to_string(), self.p.sm.snippet(b.span).to_string());
            d = d.maybe(tr!("`/` gives a fraction; for whole numbers write `{a} // {b}`", "`/` 得到小数；整数除法写作 `{a} // {b}`"), e.span, format!("{a} // {b}"));
        } else if ws.is_int() && (flt_g || int_g) && short {
            let t = ws.as_int().unwrap().name();
            d = d.maybe(tr!("convert it: `{t}({src})`", "转换：`{t}({src})`"), e.span, format!("{}({})", t, src));
        } else if ws.is_int() && self.p.is_str(gs) && short {
            d = d.help(tr!("parse it: `int.parse({src})?`", "解析：`int.parse({src})?`"));
        } else if let (TyKind::Fn(a, _), TyKind::Fn(b, _)) = (gs.kind(), ws.kind()) {
            if a.len() != b.len() { let (x, y) = (b.len(), a.len()); d = d.note({ let w = crate::base::many(x, "parameter"); tr!("the function should take {w}, this one takes {y}", "函数应接受 {x} 个参数，这个接受 {y} 个") }); }
        } else if let TyKind::Dyn(t, args) = ws.kind() {
            let n = self.p.tr(*t).name;
            if let Solved::Yes(_) = self.inf.solve(&TraitRef { id: *t, args: std::iter::once(gs).chain(args.iter().copied()).collect() }) { d = d.maybe(tr!("box it explicitly (this allocates): `… as {w}`", "需要显式装箱（会分配内存）：`… as {w}`"), e.span.end(), format!(" as {}", w)); }
            else { d = d.note(tr!("`{g}` does not implement `{n}`", "`{g}` 没有实现 `{n}`")); }
        } else if ws.is_unit() {
            d = d.note(tr!("no value is expected here", "这里不需要值"));
        } else if let TyKind::Adt(a, v) = ws.kind() {
            if self.p.lang.adts.get("Box") == Some(a) && matches!(gs.kind(), TyKind::Dyn(..)) && self.sh(v[0]) == gs {
                d = d.help(tr!("`{g}` already lives on the heap; write `{g}` instead of `{w}`", "`{g}` 本身就放在堆上，类型直接写 `{g}` 即可，不需要 `{w}`"));
            } else if self.p.lang.adts.get("Box") == Some(a) && v.len() == 1 && self.inf.unify(v[0], got) && short { d = d.maybe(tr!("move it to the heap: `Box({src})`", "放到堆上：`Box({src})`"), e.span, format!("Box({})", src)); }
        }
        self.err(d);
    }

    // ------------------------------------------------------------ 可变性
    pub(super) fn is_place(&self, e: &Expr) -> bool {
        if self.out.derefs.contains_key(&e.id) { return true; }
        match &e.kind {
            ExprKind::Name(_) => matches!(self.out.res.get(&e.id), Some(Res::Local(_))),
            ExprKind::Field(..) => self.out.fields.contains_key(&e.id),
            ExprKind::Moded(_, e) => self.is_place(e),
            ExprKind::Deref(_) => true,
            _ => false,
        }
    }
    /// 要求 e 是可修改的位置；不是则报错
    pub(super) fn need_mut(&mut self, e: &Expr) -> bool {
        match &e.kind {
            ExprKind::Moded(_, e) => return self.need_mut(e),
            ExprKind::Name(_) => {
                let Some(Res::Local(v)) = self.out.res.get(&e.id).cloned() else {
                    if self.out.types.get(&e.id).map_or(true, |t| t.is_error()) { return true; }
                    self.err(Diag::error("E0310", e.span, tr!("constants cannot be modified", "常量不能被修改")));
                    return false;
                };
                if self.out.derefs.get(&e.id).map_or(false, |l| l.iter().any(|m| !m)) {
                    self.err(Diag::error("E0310", e.span, tr!("cannot modify this: it is a read-only borrow", "不能修改：这是只读的借用")));
                    return false;
                }
                return self.need_mut_var(e, v);
            }
            _ => {}
        }
        if !matches!(e.kind, ExprKind::Index(..)) && self.out.derefs.get(&e.id).map_or(false, |l| l.iter().any(|m| !m)) {
            self.err(Diag::error("E0310", e.span, tr!("cannot modify this: it is a read-only borrow", "不能修改：这是只读的借用")));
            return false;
        }
        match &e.kind {
            ExprKind::Field(b, _) | ExprKind::Deref(b) => self.adj_mut(b) && self.need_mut(b),
            ExprKind::Index(b, _) => {
                if !self.out.calls_mut.contains_key(&e.id) && self.out.calls.contains_key(&e.id) {
                    let bt = self.out.types[&b.id];
                    let t = self.show(bt);
                    let d = Diag::error("E0310", e.span, tr!("elements of `{t}` cannot be modified in place", "`{t}` 的元素不能原地修改"));
                    let d = self.shape_help(d, bt, &["at_mut"]);
                    self.err(d);
                    return false;
                }
                self.adj_mut(b) && self.need_mut(b)
            }
            _ => true,
        }
    }
    fn need_mut_var(&mut self, e: &Expr, v: VarId) -> bool {
        self.out.vars[v.i()].mutated = true;
        let i = self.out.vars[v.i()].clone();
        let n = i.name;
        if i.depth < self.lambdas.len() {
            // 只运行一次的 `own` 闭包拥有它带走的值。整数之类是各有一份，改了外面也看不到
            let (cx, t) = (&self.lambdas[i.depth], self.sh(i.ty));
            let mine = i.depth + 1 == self.lambdas.len() && matches!(i.kind, VarKind::Var | VarKind::ParamOwn | VarKind::Let);
            let (own, could, span) = (mine && cx.once, mine && cx.could_own && i.mutable(), cx.span);
            let whole = !matches!(t.kind(), TyKind::Infer(_)) && !self.inf.is_plain(t);
            if own && whole { return i.mutable() || self.not_mutable(e, v, &i); }
            if own {
                self.err(Diag::error("E0318", e.span, tr!("this closure has its own copy of `{n}`; changing it would not change the variable outside", "闭包带走的是 `{n}` 的一份拷贝，改了它，外面的变量也不会变"))
                    .label(i.span, tr!("captured from here", "从这里捕获"))
                    .help(tr!("make a new variable inside the closure, or return the new value", "在闭包里另建一个变量，或者返回新值")));
                return false;
            }
            let d = Diag::error("E0318", e.span, tr!("a closure can only look at `{n}`, not modify it", "闭包只能看捕获的变量 `{n}`，不能修改它")).label(i.span, tr!("captured from here", "从这里捕获"));
            self.err(if could && whole { d.maybe(tr!("let the closure take what it captures: write `own` in front of it", "让闭包把捕获的值带走：在它前面写 `own`"), span.start(), "own ") }
                else { d.help(tr!("use a `for` loop, or return the new value from the closure", "请改用 `for` 循环，或让闭包返回新值")) });
            return false;
        }
        i.mutable() || self.not_mutable(e, v, &i)
    }
    /// 报告不能修改的变量；总是返回 false
    fn not_mutable(&mut self, e: &Expr, v: VarId, i: &VarInfo) -> bool {
        let n = i.name;
        let mut d = Diag::error("E0310", e.span, tr!("cannot modify `{n}`", "不能修改 `{n}`"));
        match i.kind {
            VarKind::ParamRef if n.as_str() == "self" => d = d.label(i.span, tr!("`self` is borrowed for looking only", "这里的 `self` 只是借来看")).maybe(tr!("write `mut self` to allow modification", "要修改请写 `mut self`"), i.span, "mut self"),
            VarKind::ParamRef => d = d.label(i.span, tr!("parameters are borrowed for looking only", "参数默认只是借来看")).maybe(tr!("write `mut {n}` in the signature to modify the caller's value", "要修改调用者的值，请在签名里写 `mut {n}`"), i.span, format!("mut {}", n)),
            _ => {
                // 根据声明所在行给出建议：let → var；for / match → mut
                let f = &self.p.sm.files[i.span.file as usize];
                let (l, _) = f.line_col(i.span.lo);
                let text = f.line_text(l);
                let line = text.trim_start();
                d = d.label(i.span, tr!("`{n}` is introduced here", "`{n}` 在这里引入"));
                if line.starts_with("let ") && self.from_place.contains(&(v.0)) {
                    let src = self.p.sm.snippet(i.span).to_string();
                    d = d.note(tr!("`{src}` is another name for an existing value", "`{src}` 是一个已有的值的别名"))
                        .help(tr!("to modify the original: `let {n} = mut …`; to modify your own copy: `var {n} = ….copy()`", "要修改原来的值：`let {n} = mut …`；要修改自己的副本：`var {n} = ….copy()`"));
                } else if line.starts_with("let ") {
                    let lo = f.lines[l] + (text.len() - line.len()) as u32;
                    d = d.fix(tr!("declare it with `var`", "用 `var` 声明"), Span { file: i.span.file, lo, hi: lo + 3 }, "var");
                } else if line.starts_with("for ") { d = d.help(tr!("to modify the elements, loop with `for {n} in mut …:`", "要修改元素，请写 `for {n} in mut …:`")); }
                else { d = d.help(tr!("to modify the contents, match with `match mut …:`", "要修改内容，请写 `match mut …:`")); }
            }
        }
        self.err(d);
        false
    }
    pub(super) fn adj_mut(&mut self, b: &Expr) -> bool {
        let Some(a) = self.out.adjusts.get(&b.id) else { return true };
        for x in a {
            if let Adjust::Deref(_, None, v, _) = x {
                let t = self.show(v[0]);
                self.err(Diag::error("E0310", b.span, tr!("cannot modify the contents of `{t}`: it is shared", "不能修改 `{t}` 的内容：它是共享的"))
                    .help(tr!("put a `Cell` (single thread) or `Mutex` (threads) inside, e.g. `Shared[Cell[T]]`", "在里面放 `Cell`（单线程）或 `Mutex`（多线程），例如 `Shared[Cell[T]]`")));
                return false;
            }
        }
        true
    }
}

/// 仅用于报错：在函数体里找节点的位置
fn find_span(d: &FnDef, id: NodeId) -> Span {
    fn ex(e: &Expr, id: NodeId, out: &mut Option<Span>) { if e.id == id { *out = Some(e.span); } walk_expr(e, &mut |x| ex(x, id, out)); }
    let mut out = None;
    if let Some(b) = &d.decl.body { walk_block(b, &mut |x| ex(x, id, &mut out)); }
    out.unwrap_or(d.decl.name.span)
}
/// 提示先把迭代器收成列表；at 是迭代器那个表达式的位置
pub(super) fn collect_first(d: Diag, at: Span) -> Diag { d.fix(tr!("this is an iterator; gather its items into a list first: `.collect()`", "这是迭代器，先用 `.collect()` 收成列表"), at.end(), ".collect()") }
