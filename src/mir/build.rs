//! AST → MIR（一）：函数体、作用域、语句、控制流。
use super::*;
use crate::sema::check::body_of;
use crate::tr;

#[derive(Default)]
pub(super) struct Scope { pub locals: Vec<L> }
pub(super) struct LoopCx { pub brk: B, pub cont: B, pub depth: usize }

pub struct Bx<'p> {
    pub(super) p: &'p Program,
    pub(super) info: Rc<BodyInfo>,
    pub(super) f: FnId,
    pub(super) env: Rc<Vec<GenericDef>>,
    pub(super) locals: Vec<Local>,
    pub(super) blocks: Vec<BB>,
    pub(super) cur: B,
    pub(super) span: Span,
    /// 变量当前所在的位置（别名变量已经包含一层解引用）
    pub(super) vars: Map<VarId, Place>,
    pub(super) scopes: Vec<Scope>,
    /// 临时值登记在哪个作用域
    pub(super) tmp_scope: usize,
    pub(super) loops: Vec<LoopCx>,
    /// 正在生成的列表推导：迭代器一建好就按元素个数预留空间
    pub(super) grow: Option<(L, Vec<Ty>)>,
    pub(super) closures: Vec<Rc<Body>>,
    /// 提前求值的下标 / 基址（保证求值顺序，同时推迟可变借用）
    pub(super) pre: Map<NodeId, Operand>,
    pub(super) pre_place: Map<NodeId, Place>,
    /// 当前匹配对象的变体序号，避免重复读取
    pub(super) discs: Vec<(Place, L)>,
    pub(super) lexical: Span,
    pub(super) ret: Ty,
    pub(super) nclosure: Rc<std::cell::Cell<usize>>,
}

/// 构建函数的 MIR；没有函数体（extern / intrinsic）时返回 None
pub fn build(p: &Program, f: FnId) -> Option<Body> {
    let info = body_of(p, f)?;
    let d = p.func(f);
    // 标准库的函数用到时才检查。正常情况下不会有错（测试会检查全部），有的话说清楚，而不是在后面的阶段崩溃
    if p.is_std_mod(d.module) && p.diags.borrow().list.iter().any(|x| x.level == Level::Error && p.sm.files.get(x.span.file as usize).map_or(false, |s| s.is_std)) {
        crate::cli::report(p, false, true);
        eprintln!("{}", tr!("the errors above are in the standard library itself", "上面的错误出在标准库自己的代码里"));
        std::process::exit(1);
    }
    let block = d.decl.body.as_ref()?;
    let mut b = Bx::new(p, info.clone(), f, d.ret);
    let mut params = vec![];
    let mut sig = vec![];
    b.lexical = block.span;
    for (i, q) in d.params.iter().enumerate() {
        let v = info.params[i];
        let (ty, alias) = match q.mode { Mode::Ref => (Ty::mk_ref(false, q.ty), true), Mode::Mut => (Ty::mk_ref(true, q.ty), true), Mode::Own => (q.ty, false) };
        let l = b.new_local(ty, Some(q.name), q.span);
        b.locals[l as usize].alias = alias;
        b.locals[l as usize].mutable = q.mode != Mode::Ref;
        b.locals[l as usize].scope = d.decl.span.to(block.span);
        b.scopes[0].locals.push(l);
        b.vars.insert(v, if alias { Place::local(l).deref() } else { Place::local(l) });
        params.push(l);
        sig.push((q.mode, q.ty));
    }
    b.body(block, d.ret);
    Some(b.finish(BodyKind::Fn, p.fn_path(f), d.decl.span, params, sig))
}

impl<'p> Bx<'p> {
    pub(super) fn new(p: &'p Program, info: Rc<BodyInfo>, f: FnId, ret: Ty) -> Bx<'p> {
        let mut b = Bx {
            p, info, f, env: Rc::new(p.func(f).generics.clone()), locals: vec![], blocks: vec![], cur: 0, span: p.func(f).decl.span, vars: Map::default(),
            scopes: vec![Scope::default()], tmp_scope: 0, loops: vec![], grow: None, closures: vec![], pre: Map::default(), pre_place: Map::default(), discs: vec![],
            lexical: Span::default(), ret, nclosure: Rc::new(std::cell::Cell::new(0)),
        };
        b.new_local(ret, None, b.span);
        b.cur = b.new_block();
        b
    }
    pub(super) fn finish(mut self, kind: BodyKind, name: String, span: Span, params: Vec<L>, sig: Vec<(Mode, Ty)>) -> Body {
        // 走到末尾
        if let Some(b) = self.blocks.get_mut(self.cur as usize) { b.span = span.end(); }
        self.pop_scope();
        self.term(Term::Return);
        Body { f: self.f, kind, name, span, locals: self.locals, params, sig, ret: self.ret, blocks: self.blocks, closures: self.closures, env: self.env.clone(), track_caller: self.p.func(self.f).track_caller && kind == BodyKind::Fn, captures: vec![], once: false, could_own: false }
    }

    // ------------------------------------------------------------ 基本操作
    pub(super) fn new_local(&mut self, ty: Ty, name: Option<Sym>, span: Span) -> L {
        self.locals.push(Local { ty, name, span, alias: false, mutable: false, scope: self.lexical });
        self.locals.len() as L - 1
    }
    /// 临时值：在 tmp_scope 结束时释放
    pub(super) fn temp(&mut self, ty: Ty) -> L {
        let l = self.new_local(ty, None, self.span);
        let s = self.tmp_scope;
        self.scopes[s].locals.push(l);
        l
    }
    /// 求值完成后才登记的临时值：它比自己用到的其他临时值先释放
    pub(super) fn temp_from(&mut self, ty: Ty, f: impl FnOnce(&mut Self, &Place)) -> Place {
        let l = self.new_local(ty, None, self.span);
        let s = self.tmp_scope;
        let p = Place::local(l);
        f(self, &p);
        self.scopes[s].locals.push(l);
        p
    }
    pub(super) fn new_block(&mut self) -> B { self.blocks.push(BB { st: vec![], term: Term::Unreachable, span: self.span }); self.blocks.len() as B - 1 }
    pub(super) fn push(&mut self, kind: SK) { let span = self.span; self.blocks[self.cur as usize].st.push(St { kind, span }); }
    pub(super) fn term(&mut self, t: Term) { let b = &mut self.blocks[self.cur as usize]; b.term = t; b.span = self.span; }
    pub(super) fn goto(&mut self, b: B) { self.term(Term::Goto(b)); }
    /// 结束当前块并转到新块；之前的代码不会落到这里
    pub(super) fn dead(&mut self) { self.cur = self.new_block(); }
    pub(super) fn assign(&mut self, d: &Place, r: Rv) { self.push(SK::Assign(d.clone(), r)); }
    pub(super) fn plain(&self, t: Ty) -> bool { self.p.is_plain(t, &self.env) }
    pub(super) fn var_ty(&self, v: VarId) -> Ty { self.info.vars[v.i()].ty }
    pub(super) fn place_ty(&self, p: &Place) -> Ty { proj_ty(self.p, self.locals[p.local as usize].ty, &p.proj) }
    pub(super) fn use_place(&self, p: Place, ty: Ty) -> Operand { if self.plain(ty) { Operand::Copy(p) } else { Operand::Move(p) } }
    /// 本语句产生的、归自己所有的临时值
    pub(super) fn temp_rooted(&self, p: &Place) -> bool { p.local != 0 && self.locals[p.local as usize].name.is_none() && !p.has_deref() }

    // ------------------------------------------------------------ 作用域
    pub(super) fn push_scope(&mut self) -> usize { let old = self.tmp_scope; self.scopes.push(Scope::default()); self.tmp_scope = self.scopes.len() - 1; old }
    pub(super) fn emit_drops(&mut self, i: usize) {
        for k in (0..self.scopes[i].locals.len()).rev() {
            let l = self.scopes[i].locals[k];
            if self.p.needs_drop(self.locals[l as usize].ty) { self.push(SK::Drop(Place::local(l))); }
            self.push(SK::Dead(l));
        }
    }
    pub(super) fn pop_scope(&mut self) { let i = self.scopes.len() - 1; self.emit_drops(i); self.scopes.pop(); }
    pub(super) fn scoped<R>(&mut self, f: impl FnOnce(&mut Self) -> R) -> R {
        let old = self.push_scope();
        let r = f(self);
        self.pop_scope();
        self.tmp_scope = old;
        r
    }
    pub(super) fn exit_to(&mut self, depth: usize) { for i in (depth..self.scopes.len()).rev() { self.emit_drops(i); } }

    /// 声明变量的存储；alias=Some(可变) 表示变量是指向原值的借用
    pub(super) fn declare(&mut self, v: VarId, alias: Option<bool>) -> L {
        let i = self.info.vars[v.i()].clone();
        let ty = match alias { Some(m) => Ty::mk_ref(m, i.ty), None => i.ty };
        let l = self.new_local(ty, Some(i.name), i.span);
        self.locals[l as usize].alias = alias.is_some();
        self.locals[l as usize].mutable = i.mutable();
        self.scopes.last_mut().unwrap().locals.push(l);
        self.vars.insert(v, if alias.is_some() { Place::local(l).deref() } else { Place::local(l) });
        l
    }

    // ------------------------------------------------------------ 函数体与块
    pub(super) fn body(&mut self, b: &Block, ret: Ty) {
        let dest = Place::local(0);
        if ret.is_unit() { self.scoped(|s| s.stmts(b, None)); return; }
        self.scoped(|s| s.stmts(b, Some(&dest)));
    }
    /// 没有值时的隐式结果：`()!` 等于成功
    pub(super) fn unit_into(&mut self, dest: &Place) {
        let t = self.place_ty(dest);
        if let Some((ok, _)) = self.p.as_result(t) {
            if ok.is_unit() { let TyKind::Adt(a, _) = t.kind() else { return }; self.assign(dest, Rv::Agg(Agg::Adt(*a, 0), vec![Operand::unit()])); }
        }
    }
    pub(super) fn block(&mut self, b: &Block, dest: Option<&Place>) {
        let old = self.lexical;
        if b.span.hi > b.span.lo { self.lexical = b.span; }
        self.scoped(|s| s.stmts(b, dest));
        self.lexical = old;
    }
    fn stmts(&mut self, b: &Block, dest: Option<&Place>) {
        let n = b.stmts.len();
        for (i, st) in b.stmts.iter().enumerate() {
            if let (true, StmtKind::Expr(e), Some(d)) = (i + 1 == n, &st.kind, dest) {
                self.span = st.span;
                self.scoped(|s| s.into(d, e));
                return;
            }
            self.stmt(st);
        }
        if let (Some(d), false) = (dest, matches!(b.stmts.last(), Some(Stmt { kind: StmtKind::Expr(_), .. }))) { self.unit_into(d); }
    }
    pub(super) fn stmt(&mut self, st: &Stmt) {
        self.span = st.span;
        match &st.kind {
            StmtKind::Pass | StmtKind::Error => {}
            StmtKind::Expr(e) => self.scoped(|s| s.discard(e)),
            StmtKind::Let { is_var, pat, init, .. } => {
                let old = self.narrow(st.span.hi);
                self.let_(*is_var, pat, init);
                self.lexical = old;
            }
            StmtKind::Assign { target, op, op_id, value } => self.scoped(|s| s.assign_stmt(target, *op, *op_id, value)),
            // 先算出全部的值，再依次放进各个目标
            StmtKind::MultiAssign { targets, values, ids } => self.scoped(|s| {
                let ops: Vec<Option<Operand>> = if targets.len() == values.len() {
                    targets.iter().zip(ids).zip(values).map(|((t, id), v)| {
                        if is_blank(t) { s.drop_value(v); return None; }
                        let o = match s.info.calls.get(id).map(|c| (c.args[2].mode, c.args[2].ty)) { Some((m, ty)) => s.arg(v, m, ty), None => s.value(v) };
                        Some(s.spill(o))
                    }).collect()
                } else {
                    let ty = s.ty(&values[0]);
                    let l = s.temp(ty);
                    s.into(&Place::local(l), &values[0]);
                    let TyKind::Tuple(w) = ty.kind() else { return };
                    targets.iter().zip(ids).zip(w).enumerate().map(|(i, ((t, id), ty))| {
                        let p = Place::local(l).field(i as u32);
                        if is_blank(t) { return None; }
                        Some(if s.info.calls.get(id).map_or(false, |c| c.args[2].mode == Mode::Ref) { Operand::Ref(false, p) } else { s.use_place(p, *ty) })
                    }).collect()
                };
                for ((t, id), o) in targets.iter().zip(ids).zip(ops) { if let Some(o) = o { s.assign_to(t, *id, o); } }
            }),
            StmtKind::While { cond, body } => {
                let (head, exit) = (self.new_block(), self.new_block());
                self.goto(head);
                self.cur = head;
                let old = self.push_scope();
                let depth = self.scopes.len() - 1;
                self.loops.push(LoopCx { brk: exit, cont: head, depth });
                let fail = self.new_block();
                let out = std::mem::replace(&mut self.lexical, st.span);
                self.cond(cond, fail);
                self.block(body, None);
                self.lexical = out;
                self.span = st.span;
                self.emit_drops(depth);
                self.goto(head);
                self.cur = fail;
                self.emit_drops(depth);
                self.goto(exit);
                self.loops.pop();
                self.scopes.pop();
                self.tmp_scope = old;
                self.cur = exit;
            }
            StmtKind::For { pat, iter, body, id } => {
                let out = std::mem::replace(&mut self.lexical, Span { lo: iter.span.hi, ..st.span });
                self.for_(pat, iter, *id, &mut |s| s.block(body, None));
                self.lexical = out;
            }
        }
    }
    /// 之后声明的变量从 lo 处才开始可见；返回原来的范围
    pub(super) fn narrow(&mut self, lo: u32) -> Span {
        let old = self.lexical;
        if lo < old.hi { self.lexical.lo = lo; } else { self.lexical.lo = old.hi; }
        old
    }
    /// 语句位置的表达式：丢弃结果
    pub(super) fn discard(&mut self, e: &Expr) {
        let t = self.ty(e);
        if t.is_unit() || t.is_never() { self.temp_from(t, |s, d| s.into(d, e)); }
        else if self.is_place(e) { self.place(e, false); }
        else { self.temp_from(self.raw_ty(e), |s, d| s.into_raw(d, e)); }
    }

    fn let_(&mut self, is_var: bool, pat: &Pat, init: &Expr) {
        let (mode, e) = init.strip_mode();
        let ty = self.ty(e);
        if let PatKind::Bind(_) = &pat.kind {
            let Some(PatRes::Bind(v)) = self.info.pats.get(&pat.id).cloned() else { return };
            let vt = self.var_ty(v);
            // var cur = ref node：保存借用本身
            if let TyKind::Ref(m, _) = vt.kind() {
                let p = self.place(e, *m);
                let l = self.declare(v, None);
                self.assign(&Place::local(l), Rv::Use(Operand::Ref(*m, p)));
                return;
            }
            let plain = self.plain(vt);
            let alias = match mode { Some(Mode::Mut) => Some(true), Some(Mode::Own) => None, _ if is_var || plain => None, _ if self.is_place(e) || mode == Some(Mode::Ref) => Some(false), _ => None };
            if let Some(m) = alias {
                // 被借用的临时值延长到块尾
                let p = self.place(e, m);
                if self.temp_rooted(&p) && !m && mode.is_none() {
                    let l = self.declare(v, None);
                    self.assign(&Place::local(l), Rv::Use(Operand::Move(p)));
                } else {
                    let l = self.declare(v, Some(m));
                    self.assign(&Place::local(l), Rv::Use(Operand::Ref(m, p)));
                }
                return;
            }
            // 先登记存储，再求值（求值期间旧的同名变量仍然可见）
            let i = self.info.vars[v.i()].clone();
            let l = self.new_local(vt, Some(i.name), i.span);
            self.locals[l as usize].mutable = i.mutable();
            let d = Place::local(l);
            if self.p.holds_refs(vt) { self.into(&d, e); } else { self.scoped(|s| s.into(&d, e)); }
            self.scopes.last_mut().unwrap().locals.push(l);
            self.vars.insert(v, d);
            return;
        }
        if let PatKind::Wild = &pat.kind { self.scoped(|s| s.discard(e)); return; }
        let _ = ty;
        // 解构
        if let (ExprKind::Tuple(xs), PatKind::Tuple(ps), None) = (&e.kind, &pat.kind, mode) {
            // let (a, b) = (x, y)：不必真的构造元组
            if xs.len() == ps.len() && self.info.adjusts.get(&e.id).is_none() && ps.iter().all(|p| matches!(p.kind, PatKind::Bind(_) | PatKind::Wild)) {
                let mut vals = vec![];
                for x in xs {
                    let t = self.fty(x);
                    vals.push(self.temp_from(t, |s, d| s.into(d, x)));
                }
                for (q, l) in ps.iter().zip(vals) { self.bind_all(q, &l, true); }
                return;
            }
        }
        let (p, by_move) = self.scrut_place(init);
        self.bind_all(pat, &p, by_move);
    }

    // ------------------------------------------------------------ 赋值
    /// 覆盖一个已有的位置：先析构旧值
    pub(super) fn store(&mut self, p: &Place, ty: Ty, v: Operand) {
        if self.p.needs_drop(ty) { self.push(SK::Drop(p.clone())); }
        self.assign(p, Rv::Use(v));
    }
    /// 目标存放的是借用，赋值会让它指向别处：返回要穿过几层
    fn repoints(&self, target: &Expr) -> Option<usize> {
        let layers = self.info.target_layers(target.id);
        let k = layers.iter().take_while(|m| **m).count();
        if k < layers.len() { Some(k) } else { None }
    }
    /// 把已经算好的值放进目标
    fn assign_to(&mut self, target: &Expr, op_id: NodeId, v: Operand) {
        if let Some(c) = self.info.calls.get(&op_id).cloned() {
            // m[k] = v
            let ExprKind::Index(b, idx) = &target.kind else { unreachable!() };
            let f = self.fn_ref(&c.callee);
            self.prep(b, true);
            let k = self.arg(&idx[0], c.args[1].mode, c.args[1].ty);
            let recv = Operand::Ref(true, self.place(b, true));
            self.call_unit(f, vec![recv, k, v]);
        } else if let Some(k) = self.repoints(target) {
            let mut p = self.place_raw(target, true);
            for _ in 0..k { p = p.deref(); }
            self.assign(&p, Rv::Use(v));
        } else {
            let p = self.place(target, true);
            self.store(&p, self.ty(target), v);
        }
    }
    fn assign_stmt(&mut self, target: &Expr, op: Option<BinOp>, op_id: NodeId, value: &Expr) {
        if op.is_none() && is_blank(target) { self.drop_value(value); return; }
        if let Some(c) = self.info.calls.get(&op_id).cloned() {
            let f = self.fn_ref(&c.callee);
            if op.is_none() {
                let v = self.arg(value, c.args[2].mode, c.args[2].ty);
                let v = self.spill(v);
                self.assign_to(target, op_id, v);
            } else if c.args[0].mode == Mode::Mut {
                if let (Some(BinOp::Add), ExprKind::FStr(parts), true) = (op, &value.kind, self.p.is_str(self.ty(target))) { if self.info.adjusts.get(&value.id).is_none() { self.append_fstr(target, parts); return; } }
                let v = self.arg(value, c.args[1].mode, c.args[1].ty);
                let recv = Operand::Ref(true, self.place(target, true));
                self.call_unit(f, vec![recv, v]);
            } else {
                let v = self.arg(value, c.args[1].mode, c.args[1].ty);
                self.prep(target, true);
                let recv = Operand::Ref(false, self.place_again(target));
                let t = self.temp(c.ret);
                self.push(SK::Call(Place::local(t), f, vec![recv, v]));
                let p = self.place(target, true);
                self.store(&p, c.ret, Operand::Move(Place::local(t)));
            }
            return;
        }
        if op.is_none() && self.repoints(target).is_some() {
            let v = self.value(value);
            let v = self.spill(v);
            return self.assign_to(target, op_id, v);
        }
        let ty = self.ty(target);
        match op {
            None => {
                if ty.is_scalar() && self.info.adjusts.get(&value.id).is_none() && matches!(target.kind, ExprKind::Name(_)) {
                    let p = self.place(target, true);
                    if !matches!(value.kind, ExprKind::If(_) | ExprKind::Match(_) | ExprKind::Unsafe(_) | ExprKind::Coalesce(..) | ExprKind::Try(_)) { self.into(&p, value); return; }
                }
                let v = self.value(value);
                if self.ty(value).is_never() { return; }
                let v = if matches!(target.kind, ExprKind::Name(_)) { v } else { self.spill(v) };
                self.assign_to(target, op_id, v);
            }
            Some(op) => {
                let v = self.value(value);
                let v = if matches!(target.kind, ExprKind::Name(_)) { v } else { self.spill(v) };
                let p = self.place(target, true);
                self.assign(&p, Rv::Bin(op, Operand::Copy(p.clone()), v));
            }
        }
    }
    /// `_ = e`：立即释放
    pub(super) fn drop_value(&mut self, e: &Expr) {
        let (_, e) = e.strip_mode();
        if self.is_place(e) && !self.plain(self.ty(e)) {
            let p = self.place(e, false);
            if !p.has_deref() { let t = self.temp(self.ty(e)); self.assign(&Place::local(t), Rv::Use(Operand::Move(p))); }
            return;
        }
        self.discard(e);
    }

    // ------------------------------------------------------------ 条件与分支
    /// 条件成立时继续在当前块执行，否则跳到 fail
    pub(super) fn cond(&mut self, c: &Cond, fail: B) {
        for part in c {
            match part {
                CondPart::Expr(e) => { let ok = self.new_block(); self.branch(e, ok, fail); self.cur = ok; }
                CondPart::Let(pat, e) => {
                    self.span = e.span;
                    let s = self.scrut(e, &[pat]);
                    let alts = self.expand(pat);
                    let ok = self.new_block();
                    let n = alts.len();
                    let old = self.narrow(e.span.hi);
                    self.pat_vars_s(pat, &s, true);
                    self.lexical = old;
                    for (i, a) in alts.iter().enumerate() {
                        let next = if i + 1 == n { fail } else { self.new_block() };
                        self.test_s(a, &s, next);
                        self.bind_s(a, &s, true);
                        self.goto(ok);
                        self.cur = next;
                    }
                    self.cur = ok;
                    self.clear_discs();
                }
            }
        }
    }
    pub(super) fn branch(&mut self, e: &Expr, yes: B, no: B) {
        self.span = e.span;
        if self.info.derefs.contains_key(&e.id) || self.info.adjusts.contains_key(&e.id) { return self.branch_value(e, yes, no); }
        match &e.kind {
            ExprKind::And(a, b) => { let m = self.new_block(); self.branch(a, m, no); self.cur = m; self.branch(b, yes, no); }
            ExprKind::Or(a, b) => { let m = self.new_block(); self.branch(a, yes, m); self.cur = m; self.branch(b, yes, no); }
            ExprKind::Unary(UnOp::Not, a) => self.branch(a, no, yes),
            ExprKind::Bool(b) => self.goto(if *b { yes } else { no }),
            _ => self.branch_value(e, yes, no),
        }
    }
    fn branch_value(&mut self, e: &Expr, yes: B, no: B) {
        let r = self.temp(Ty::bool());
        self.scoped(|s| s.into(&Place::local(r), e));
        self.term(Term::If(Operand::Copy(Place::local(r)), yes, no));
    }
    pub(super) fn if_(&mut self, i: &IfExpr, arm: &mut dyn FnMut(&mut Self, Option<&Block>)) {
        let old = self.push_scope();
        let depth = self.scopes.len() - 1;
        let (els, join) = (self.new_block(), self.new_block());
        let at = match i.cond.first() { Some(CondPart::Expr(e) | CondPart::Let(_, e)) => e.span, None => self.span };
        let out = self.lexical;
        if i.then.span.hi > 0 { self.lexical.hi = i.then.span.hi; }
        self.cond(&i.cond, els);
        arm(self, Some(&i.then));
        self.lexical = out;
        self.emit_drops(depth);
        self.goto(join);
        self.cur = els;
        // 条件不成立时走的路属于条件那一行，不属于没有执行的分支
        self.span = at;
        self.emit_drops(depth);
        self.scopes.pop();
        self.tmp_scope = old;
        arm(self, i.els.as_ref());
        self.goto(join);
        self.cur = join;
        // 汇合之后不知道走的是哪条路：收尾的代码算在开头那一行，单步时才不会“路过”没有执行的分支
        self.span = at;
    }
    pub(super) fn match_(&mut self, m: &MatchExpr, arm: &mut dyn FnMut(&mut Self, Option<&Block>)) {
        let old = self.push_scope();
        let depth = self.scopes.len() - 1;
        let join = self.new_block();
        let pats: Vec<&Pat> = m.arms.iter().map(|a| &a.pat).collect();
        let s = self.scrut(&m.scrut, &pats);
        self.cache_disc(&s);
        let saved = std::mem::take(&mut self.discs);
        for a in &m.arms {
            self.discs = saved.clone();
            self.span = a.span;
            let next = self.new_block();
            let armed = self.push_scope();
            let out = std::mem::replace(&mut self.lexical, Span { lo: a.pat.span.hi, ..a.span.to(a.body.span) });
            let alts = self.expand(&a.pat);
            let body = self.new_block();
            let n = alts.len();
            self.pat_vars_s(&a.pat, &s, true);
            let vars: Vec<(VarId, Place)> = self.pat_ids(&a.pat).into_iter().map(|v| (v, self.vars[&v].clone())).collect();
            for (i, alt) in alts.iter().enumerate() {
                self.span = a.span;
                let fail = if i + 1 == n { next } else { self.new_block() };
                self.test_s(alt, &s, fail);
                match &a.guard {
                    Some(g) if s.by_move() => {
                        // 守卫只看不拿：先按借用绑定，成立后再搬走
                        let mark = self.scopes.last().unwrap().locals.len();
                        self.pat_vars_s(&a.pat, &s, false);
                        self.bind_s(alt, &s, false);
                        let ok = self.new_block();
                        self.branch(g, ok, fail);
                        self.cur = ok;
                        let extra = self.scopes.last_mut().unwrap().locals.split_off(mark);
                        for l in extra.into_iter().rev() { self.push(SK::Dead(l)); }
                        for (v, p) in &vars { self.vars.insert(*v, p.clone()); }
                        self.bind_s(alt, &s, true);
                    }
                    Some(g) => {
                        self.bind_s(alt, &s, false);
                        let ok = self.new_block();
                        self.branch(g, ok, fail);
                        self.cur = ok;
                    }
                    None => self.bind_s(alt, &s, true),
                }
                self.goto(body);
                self.cur = fail;
            }
            self.cur = body;
            self.discs.clear();
            arm(self, Some(&a.body));
            self.lexical = out;
            self.pop_scope();
            self.tmp_scope = armed;
            self.emit_drops(depth);
            self.goto(join);
            self.cur = next;
        }
        // 已检查过穷尽性：不可能到这里
        self.discs.clear();
        self.term(Term::Unreachable);
        self.scopes.pop();
        self.tmp_scope = old;
        self.cur = join;
        self.span = m.scrut.span;
    }

    // ------------------------------------------------------------ for
    fn expect(&mut self, (l, s): (L, Vec<Ty>), n: L) {
        let f = FnRef::Fn(self.method("List", "_expect"), s);
        self.call_unit(f, vec![Operand::Ref(true, Place::local(l)), Operand::Copy(Place::local(n))]);
    }
    pub(super) fn for_(&mut self, pat: &Pat, iter: &Expr, id: NodeId, body: &mut dyn FnMut(&mut Self)) {
        let kind = match self.info.fors.get(&id) { Some(k) => k.clone(), None => return };
        let span = self.span;
        let (mode, e) = iter.strip_mode();
        let outer = self.push_scope();
        let grow = self.grow.take();
        let (head, exit, step) = (self.new_block(), self.new_block(), self.new_block());
        match kind {
            ForKind::Range(t) => {
                let ExprKind::Range(Some(a), Some(b), inc) = &e.kind else { unreachable!() };
                let i = self.temp(t);
                let end = self.temp(t);
                self.scoped(|s| { s.into(&Place::local(i), a); s.into(&Place::local(end), b); });
                self.span = iter.span;
                if let Some(g) = grow {
                    let v = [i, end].map(|l| if t == Ty::int() { Operand::Copy(Place::local(l)) } else {
                        let w = self.temp(Ty::int());
                        self.assign(&Place::local(w), Rv::Cast(CastKind::Raw, Operand::Copy(Place::local(l)), Ty::int()));
                        Operand::Copy(Place::local(w))
                    });
                    let n = self.temp(Ty::int());
                    let [a, b] = v;
                    self.assign(&Place::local(n), Rv::Bin(BinOp::SubW, b, a));
                    self.expect(g, n);
                }
                self.goto(head);
                self.cur = head;
                let c = self.temp(Ty::bool());
                self.assign(&Place::local(c), Rv::Cmp(if *inc { CmpOp::Le } else { CmpOp::Lt }, Operand::Copy(Place::local(i)), Operand::Copy(Place::local(end))));
                let go = self.new_block();
                self.term(Term::If(Operand::Copy(Place::local(c)), go, exit));
                self.cur = go;
                let old = self.push_scope();
                let depth = self.scopes.len() - 1;
                self.loops.push(LoopCx { brk: exit, cont: step, depth });
                self.pat_vars(pat, true);
                self.bind(pat, &Place::local(i), true, false);
                body(self);
                self.span = iter.span;
                self.pop_scope();
                self.tmp_scope = old;
                self.goto(step);
                self.cur = step;
                if *inc {
                    // 上界可能是最大值：先判断是否到头再加一
                    let c = self.temp(Ty::bool());
                    self.assign(&Place::local(c), Rv::Cmp(CmpOp::Eq, Operand::Copy(Place::local(i)), Operand::Copy(Place::local(end))));
                    let more = self.new_block();
                    self.term(Term::If(Operand::Copy(Place::local(c)), exit, more));
                    self.cur = more;
                }
                self.assign(&Place::local(i), Rv::Inc(Operand::Copy(Place::local(i))));
                self.goto(head);
            }
            ForKind::Iter { make, iter_ty, next, item } => {
                let it = match make {
                    Some((c, m)) => {
                        let it = self.temp(iter_ty);
                        let recv = match m { Mode::Ref => Operand::Ref(false, self.place(e, false)), Mode::Mut => Operand::Ref(true, self.place(e, true)), Mode::Own => self.value(e) };
                        let f = self.fn_ref(&c.callee);
                        self.push(SK::Call(Place::local(it), f, vec![recv]));
                        Place::local(it)
                    }
                    None if mode == Some(Mode::Mut) => {
                        let it = self.temp(Ty::mk_ref(true, iter_ty));
                        let p = self.place(e, true);
                        self.assign(&Place::local(it), Rv::Use(Operand::Ref(true, p)));
                        Place::local(it).deref()
                    }
                    None => self.temp_from(iter_ty, |s, d| s.into(d, e)),
                };
                if let Some(g) = grow {
                    let tr = self.p.tr(self.p.lang_trait("Iterator"));
                    let f = tr.methods.iter().copied().find(|f| self.p.func(*f).name.as_str() == "size_hint").expect("Iterator.size_hint");
                    let n = self.temp(Ty::int());
                    self.push(SK::Call(Place::local(n), FnRef::Trait(f, vec![iter_ty, item]), vec![Operand::Ref(false, it.clone())]));
                    self.expect(g, n);
                }
                self.goto(head);
                self.cur = head;
                self.span = iter.span;
                let old = self.push_scope();
                let depth = self.scopes.len() - 1;
                let opt = self.p.option(item);
                let nx = self.temp(opt);
                let f = self.fn_ref(&next.callee);
                self.push(SK::Call(Place::local(nx), f, vec![Operand::Ref(true, it)]));
                let d = self.temp(Ty::int());
                self.assign(&Place::local(d), Rv::Disc(Place::local(nx)));
                let go = self.new_block();
                self.term(Term::Switch(Operand::Copy(Place::local(d)), vec![(1, go)], exit));
                self.cur = go;
                self.loops.push(LoopCx { brk: exit, cont: head, depth });
                self.pat_vars(pat, true);
                let payload = Place::local(nx).variant(1, 0);
                self.bind_all_at(pat, &payload, &Place::local(nx), true);
                body(self);
                self.span = iter.span;
                self.pop_scope();
                self.tmp_scope = old;
                self.goto(head);
                self.cur = step;
                self.term(Term::Unreachable);
            }
        }
        self.loops.pop();
        self.cur = exit;
        self.span = span;
        self.pop_scope();
        self.tmp_scope = outer;
    }
}
/// `_ = …`：丢弃
fn is_blank(e: &Expr) -> bool { matches!(&e.kind, ExprKind::Name(n) if n.as_str() == "_") }
