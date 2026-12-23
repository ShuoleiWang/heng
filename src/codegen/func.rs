//! 单个函数的代码生成。
use super::*;
use crate::ast::{BinOp, CmpOp};

/// LLVM IR 文本的拼装器
#[derive(Default)]
pub struct Bld { pub head: String, pub out: String, pub tail: String, pub n: u32, pub dbg: String }
impl Bld {
    pub fn ins(&mut self, s: &str) { self.out.push_str("  "); self.out.push_str(s); self.out.push_str(&self.dbg); self.out.push('\n'); }
    pub fn val(&mut self, s: &str) -> String { self.n += 1; let v = format!("%t{}", self.n); self.out.push_str("  "); self.out.push_str(&v); self.out.push_str(" = "); self.out.push_str(s); self.out.push_str(&self.dbg); self.out.push('\n'); v }
    pub fn label(&mut self, l: &str) { self.out.push_str(l); self.out.push_str(":\n"); }
    pub fn fresh(&mut self, p: &str) -> String { self.n += 1; format!("{}{}", p, self.n) }
    pub fn gep(&mut self, p: &str, off: u64) -> String { if off == 0 { p.to_string() } else { self.val(&format!("getelementptr inbounds i8, ptr {}, i64 {}", p, off)) } }
    pub fn load(&mut self, s: Sc, p: &str) -> String {
        if s == Sc::B1 { let v = self.val(&format!("load i8, ptr {}, align 1", p)); return self.val(&format!("trunc i8 {} to i1", v)); }
        self.val(&format!("load {}, ptr {}, align {}", s.ty(), p, s.size()))
    }
    pub fn store(&mut self, s: Sc, v: &str, p: &str) {
        if s == Sc::B1 { let v = match v { "true" => "1".to_string(), "false" => "0".to_string(), _ => self.val(&format!("zext i1 {} to i8", v)) }; self.ins(&format!("store i8 {}, ptr {}, align 1", v, p)); return; }
        self.ins(&format!("store {} {}, ptr {}, align {}", s.ty(), v, p, s.size()));
    }
    pub fn copy(&mut self, d: &str, s: &str, size: u64, align: u64) { if size > 0 && d != s { self.ins(&format!("call void @llvm.memcpy.p0.p0.i64(ptr align {} {}, ptr align {} {}, i64 {}, i1 false)", align, d, align, s, size)); } }
    pub fn alloca(&mut self, size: u64, align: u64) -> String { self.n += 1; let _ = writeln!(self.head, "  %t{} = alloca [{} x i8], align {}", self.n, size.max(1), align); format!("%t{}", self.n) }
    /// 枚举的变体序号（i64）
    pub fn disc(&mut self, l: &Layout, p: &str) -> String {
        match &l.tag {
            Tag::None => "0".into(),
            Tag::Int(s) => { let v = self.val(&format!("load {}, ptr {}, align {}, !range !{{{} 0, {} {}}}", s.ty(), p, s.size(), s.ty(), s.ty(), l.fields.len().min(255))); self.val(&format!("zext {} {} to i64", s.ty(), v)) }
            Tag::Null { off, null, .. } => {
                let a = self.gep(p, *off);
                let v = self.load(Sc::P, &a);
                let c = self.val(&format!("icmp {} ptr {}, null", if *null == 0 { "ne" } else { "eq" }, v));
                self.val(&format!("zext i1 {} to i64", c))
            }
        }
    }
}

#[derive(Clone)]
enum Slot { Mem(String), Val(String) }

/// 走到之后必然以 panic 结束的块
fn doomed(b: &[BB]) -> Vec<bool> {
    let mut v = vec![false; b.len()];
    loop {
        let mut go = false;
        for (i, x) in b.iter().enumerate() {
            let c = match &x.term { Term::Unreachable => true, Term::Return => false, t => succs(t).iter().all(|s| v[*s as usize]) };
            if c && !v[i] { v[i] = true; go = true; }
        }
        if !go { return v; }
    }
}

pub struct Fx<'a, 'p> {
    cg: &'a mut Cg<'p>,
    b: Rc<Body>,
    s: Vec<Ty>,
    tys: Vec<Ty>,
    slots: Vec<Slot>,
    ssa: Vec<bool>,
    x: Bld,
    span: Span,
    f: FnId,
    path: Vec<usize>,
    dfn: Option<debug::FnDbg>,
    /// 正在生成的块之后必然 panic
    cold: bool,
    one_ret: bool,
}

fn prim(p: &Program, t: Ty) -> bool { match t.kind() { TyKind::Int(_) | TyKind::Float(_) | TyKind::Bool | TyKind::Char | TyKind::Ptr(_) => true, TyKind::Ref(m, x) => !is_fat(p, *m, *x), _ => false } }

impl<'a, 'p> Fx<'a, 'p> {
    pub fn run(cg: &'a mut Cg<'p>, b: Rc<Body>, s: Vec<Ty>, sym: String, sig: Sig, f: FnId, path: Vec<usize>) {
        let tys: Vec<Ty> = b.locals.iter().map(|l| l.ty.subst(&s)).collect();
        let order = rpo(&b.blocks);
        let abi = cg.abi(&sig);
        let dfn = if cg.dbg.is_some() { Some(debug::begin_fn(cg, &b, &s, &sym, f, &path)) } else { None };
        let ssa = Self::analyze(cg.p, &b, &tys, &order, dfn.is_some());
        let n = tys.len();
        // 多处返回时共用一个返回块：结果各部分分别合并，内联之后 LLVM 才看得穿（zip 的循环因此能向量化）。
        // 调试构建不优化，保留各自的返回，单步时位置更准
        let one_ret = dfn.is_none() && order.iter().filter(|x| matches!(b.blocks[**x as usize].term, Term::Return)).count() > 1;
        let mut fx = Fx { cg, s, tys, slots: vec![Slot::Mem("@zst".into()); n], ssa, x: Bld::default(), span: b.span, f, path, dfn, cold: false, one_ret, b };
        // 保存参数的指令不带位置：断点因此落在它们之后，参数已经可读
        let params = fx.prologue(&abi);
        fx.set_span(fx.b.span, true);
        let entry = std::mem::take(&mut fx.x.out);
        let cold = if fx.cg.log.is_some() { doomed(&fx.b.blocks) } else { vec![] };
        for bb in &order { fx.cold = cold.get(*bb as usize).copied().unwrap_or(false); fx.block(*bb, &abi); }
        if fx.one_ret { fx.x.label("done"); fx.ret(&abi); }
        fx.debug_vars();
        let body = std::mem::take(&mut fx.x);
        let d = fx.dfn.as_ref().map_or(String::new(), |d| format!(" !dbg !{}", d.sp));
        let cold = if sig.ret.is_never() { "#1" } else { "#0" };
        let _ = write!(fx.cg.funcs, "define internal {} {}({}) {}{} {{\n{}{}  br label %bb0\n{}{}}}\n\n", Cg::ret_ty(&abi.ret), sym, params, cold, d, body.head, entry, body.out, body.tail);
    }

    /// 哪些局部变量可以直接用 SSA 值表示：标量、只赋值一次、没有取过地址
    fn analyze(p: &Program, b: &Body, tys: &[Ty], order: &[B], debug: bool) -> Vec<bool> {
        let n = tys.len();
        let mut ok: Vec<bool> = (0..n).map(|i| prim(p, tys[i]) && !(debug && b.locals[i].name.is_some())).collect();
        let mut defs = vec![0; n];
        for l in &b.params { defs[*l as usize] += 1; }
        for bb in order {
            for st in &b.blocks[*bb as usize].st {
                if let Some(d) = st.kind.dest() { if d.proj.is_empty() { defs[d.local as usize] += 1; } else if d.proj[0] != Proj::Deref { ok[d.local as usize] = false; } }
                for o in st.kind.operands() { if let Operand::Ref(_, q) = o { if q.proj.is_empty() { ok[q.local as usize] = false; } } }
                match &st.kind { SK::Assign(_, Rv::Closure(_, Some(e), _)) => ok[*e as usize] = false, SK::Assign(_, Rv::Disc(q)) if q.proj.is_empty() => ok[q.local as usize] = false, _ => {} }
            }
        }
        (0..n).map(|i| ok[i] && defs[i] <= 1).collect()
    }
    fn layout(&self, t: Ty) -> Rc<Layout> { self.cg.layout(t) }
    fn flat(&self, t: Ty) -> Option<Vec<(u64, Sc)>> { self.layout(t).flat.clone() }

    fn prologue(&mut self, abi: &Abi) -> String {
        let mut ps = vec![];
        let b = self.b.clone();
        let ret = self.tys[0];
        // 局部变量的存储
        for i in 0..self.tys.len() {
            if self.ssa[i] || b.params.contains(&(i as L)) { continue; }
            if i == 0 { if let Ret::Mem = abi.ret { continue; } }
            let l = self.layout(self.tys[i]);
            if l.is_zst() { continue; }
            let _ = writeln!(self.x.head, "  %l{} = alloca [{} x i8], align {}", i, l.size, l.align);
            self.slots[i] = Slot::Mem(format!("%l{}", i));
        }
        if let Ret::Mem = abi.ret { let l = self.layout(ret); ps.push(format!("ptr noalias noundef align {} dereferenceable({}) %ret", l.align, l.size)); self.slots[0] = Slot::Mem("%ret".into()); }
        for (i, a) in abi.args.iter().enumerate() {
            let l = b.params[i] as usize;
            let t = self.tys[l];
            let mem = |fx: &mut Self| { let y = fx.layout(t); let _ = writeln!(fx.x.head, "  %l{} = alloca [{} x i8], align {}", l, y.size.max(1), y.align); fx.slots[l] = Slot::Mem(format!("%l{}", l)); format!("%l{}", l) };
            match a {
                Arg::None => if let TyKind::Ref(..) = t.kind() { if self.ssa[l] { self.slots[l] = Slot::Val("@zst".into()); } else { let m = mem(self); self.x.store(Sc::P, "@zst", &m); } },
                Arg::Val(f) => {
                    for (k, (_, s)) in f.iter().enumerate() { ps.push(format!("{} %a{}.{}", s.ty(), i, k)); }
                    if self.ssa[l] { self.slots[l] = Slot::Val(format!("%a{}.0", i)); }
                    else { let m = mem(self); for (k, (o, s)) in f.iter().enumerate() { let q = self.x.gep(&m, *o); self.x.store(*s, &format!("%a{}.{}", i, k), &q); } }
                }
                Arg::RefVal(f) => {
                    let TyKind::Ref(_, x) = t.kind() else { unreachable!() };
                    let y = self.layout(*x);
                    let v = format!("%v{}", i);
                    let _ = writeln!(self.x.head, "  {} = alloca [{} x i8], align {}", v, y.size, y.align);
                    for (k, (o, s)) in f.iter().enumerate() { ps.push(format!("{} %a{}.{}", s.ty(), i, k)); let q = self.x.gep(&v, *o); self.x.store(*s, &format!("%a{}.{}", i, k), &q); }
                    if self.ssa[l] { self.slots[l] = Slot::Val(v); } else { let m = mem(self); self.x.store(Sc::P, &v, &m); }
                }
                Arg::Fat(s) => {
                    ps.push(format!("ptr %a{}.0", i));
                    ps.push(format!("{} %a{}.1", s.ty(), i));
                    let m = mem(self);
                    self.x.store(Sc::P, &format!("%a{}.0", i), &m);
                    let q = self.x.gep(&m, 8);
                    self.x.store(*s, &format!("%a{}.1", i), &q);
                }
                Arg::Ptr(at) => {
                    ps.push(format!("ptr {}%a{}", at, i));
                    // dyn 数据指针指向真实的值；其余是普通的细指针
                    let direct = !matches!(t.kind(), TyKind::Ref(..)) || !prim(self.cg.p, t);
                    if direct { self.slots[l] = Slot::Mem(format!("%a{}", i)); }
                    else if self.ssa[l] { self.slots[l] = Slot::Val(format!("%a{}", i)); }
                    else { let m = mem(self); self.x.store(Sc::P, &format!("%a{}", i), &m); }
                }
                Arg::Own(at) => { ps.push(format!("ptr {}%a{}", at, i)); self.slots[l] = Slot::Mem(format!("%a{}", i)); }
            }
        }
        if abi.track { ps.push("ptr %loc".into()); }
        ps.join(", ")
    }

    fn note(&mut self, what: What) {
        if let (Some(l), Some(i)) = (&mut self.cg.log, &self.cg.now) { l.push(Event { from: i.clone(), span: self.span, cold: self.cold, what }); }
    }
    fn set_span(&mut self, sp: Span, force: bool) {
        if !force && sp == self.span { return; }
        self.span = sp;
        if let Some(d) = &mut self.dfn { self.x.dbg = format!(", !dbg !{}", self.cg.dbg.as_mut().unwrap().loc(self.cg.p, d, sp)); }
    }
    fn ret(&mut self, abi: &Abi) {
        if self.tys[0].is_never() { self.x.ins("unreachable"); return; }
        match &abi.ret {
            Ret::Val(f) => {
                let vs = match &self.slots[0].clone() { Slot::Val(v) => vec![v.clone()], Slot::Mem(m) => f.iter().map(|(o, s)| { let a = self.x.gep(m, *o); self.x.load(*s, &a) }).collect::<Vec<_>>() };
                let t = Cg::ret_ty(&abi.ret);
                if f.len() == 1 { self.x.ins(&format!("ret {} {}", t, vs[0])); }
                else {
                    let a = self.x.val(&format!("insertvalue {} poison, {} {}, 0", t, f[0].1.ty(), vs[0]));
                    let a = self.x.val(&format!("insertvalue {} {}, {} {}, 1", t, a, f[1].1.ty(), vs[1]));
                    self.x.ins(&format!("ret {} {}", t, a));
                }
            }
            _ => self.x.ins("ret void"),
        }
    }
    fn block(&mut self, bb: B, abi: &Abi) {
        let b = self.b.clone();
        let k = &b.blocks[bb as usize];
        self.x.label(&format!("bb{}", bb));
        for st in &k.st { self.set_span(st.span, false); self.stmt(&st.kind); }
        self.set_span(k.span, false);
        match &k.term {
            Term::Goto(t) => self.x.ins(&format!("br label %bb{}", t)),
            Term::If(c, x, y) => { let v = self.one(c); self.x.ins(&format!("br i1 {}, label %bb{}, label %bb{}", v, x, y)); }
            Term::Switch(c, v, d) => { let t = self.op_ty(c); let x = self.one(c); let s = self.flat(t).unwrap()[0].1.ty(); self.x.ins(&format!("switch {} {}, label %bb{} [ {} ]", s, x, d, v.iter().map(|(k, b)| format!("{} {}, label %bb{}", s, k, b)).collect::<Vec<_>>().join(" "))); }
            Term::Unreachable => self.x.ins("unreachable"),
            Term::Return => if self.one_ret { self.x.ins("br label %done") } else { self.ret(abi) },
        }
    }

    // ------------------------------------------------------------ 位置与操作数
    fn pty(&self, p: &Place) -> Ty { proj_ty(self.cg.p, self.tys[p.local as usize], &p.proj) }
    fn op_ty(&self, o: &Operand) -> Ty {
        match o {
            Operand::Copy(p) | Operand::Move(p) => self.pty(p),
            Operand::Ref(m, p) => Ty::mk_ref(*m, self.pty(p)),
            Operand::Const(c) => match c {
                Const::Int(_, t) | Const::Float(_, t) => t.subst(&self.s),
                Const::Str(_) => self.cg.p.str_ty(),
                Const::StrRef(_) => Ty::mk_ref(false, self.cg.p.str_ty()),
                Const::Unit => Ty::unit(),
                Const::Fn(f, s, _) => self.cg.p.func(*f).fn_ty().subst(&s.iter().map(|t| t.subst(&self.s)).collect::<Vec<_>>()),
            },
        }
    }
    /// 位置的地址
    fn place(&mut self, p: &Place) -> String {
        let mut t = self.tys[p.local as usize];
        let (mut off, mut k, mut variant) = (0, 0, 0);
        let mut base = match self.slots[p.local as usize].clone() {
            Slot::Mem(a) => a,
            Slot::Val(v) => match (t.kind(), p.proj.first()) {
                (TyKind::Ref(_, x), Some(Proj::Deref)) => { t = *x; k = 1; v }
                _ => { let a = self.x.alloca(8, 8); let s = self.flat(t).unwrap()[0].1; self.x.store(s, &v, &a); a }
            },
        };
        while k < p.proj.len() {
            match p.proj[k] {
                Proj::Deref => {
                    let TyKind::Ref(m, x) = t.kind() else { panic!("解引用了 {}：{} 的 {}", self.cg.p.show(t), self.b.name, show_place(p)) };
                    if !is_fat(self.cg.p, *m, *x) { let a = self.x.gep(&base, off); base = self.x.load(Sc::P, &a); off = 0; }
                    t = *x;
                }
                Proj::Variant(v) => variant = v,
                Proj::Field(i) => { off += self.layout(t).fields[variant as usize][i as usize]; t = self.cg.p.field_tys(t, variant)[i as usize]; variant = 0; }
            }
            k += 1;
        }
        self.x.gep(&base, off)
    }
    /// 指向 addr 处 t 类型值的借用，拆成标量
    fn ref_of(&mut self, m: bool, t: Ty, addr: String) -> Vec<String> {
        if !is_fat(self.cg.p, m, t) { return vec![addr]; }
        let a = self.x.load(Sc::P, &addr);
        let q = self.x.gep(&addr, 8);
        vec![a, self.x.load(fat_word(t), &q)]
    }
    fn load_flat(&mut self, f: &[(u64, Sc)], a: &str) -> Vec<String> { f.iter().map(|(o, s)| { let q = self.x.gep(a, *o); self.x.load(*s, &q) }).collect() }
    /// 能放进寄存器的操作数 → 标量
    fn scalars(&mut self, o: &Operand) -> Vec<String> {
        match o {
            Operand::Copy(p) | Operand::Move(p) => {
                if let (true, Slot::Val(v)) = (p.proj.is_empty(), &self.slots[p.local as usize]) { return vec![v.clone()]; }
                let t = self.pty(p);
                let f = self.flat(t).unwrap_or_else(|| panic!("{} 不是标量", self.cg.p.show(t)));
                if f.is_empty() { return vec![]; }
                let a = self.place(p);
                self.load_flat(&f, &a)
            }
            Operand::Ref(m, p) => { let t = self.pty(p); let a = self.place(p); self.ref_of(*m, t, a) }
            Operand::Const(c) => match c {
                Const::Int(v, t) => vec![if t.kind() == &TyKind::Bool { if *v != 0 { "true".into() } else { "false".into() } } else { v.to_string() }],
                Const::Float(v, t) => vec![float_lit(*v, t.subst(&self.s) == Ty::new(TyKind::Float(32)))],
                Const::StrRef(s) => vec![self.cg.str(s), s.len().to_string()],
                Const::Unit => vec![],
                Const::Str(_) | Const::Fn(..) => unreachable!(),
            },
        }
    }
    fn one(&mut self, o: &Operand) -> String { self.scalars(o).into_iter().next().unwrap_or("poison".into()) }
    /// 把操作数写到内存
    fn store_op(&mut self, o: &Operand, a: &str) {
        let t = self.op_ty(o);
        let l = self.layout(t);
        if l.is_zst() { return; }
        match o {
            Operand::Const(Const::Str(s)) => { let p = self.cg.str(s); self.store_words(a, &[(Sc::P, p), (Sc::I64, s.len().to_string()), (Sc::I64, "0".into())]); }
            Operand::Const(Const::Fn(f, s, is_trait)) => { let c = self.fn_value(*f, s, *is_trait); self.store_words(a, &[(Sc::P, c), (Sc::P, "null".into()), (Sc::P, "null".into())]); }
            _ => match (&l.flat, o) {
                (Some(f), _) => { let v = self.scalars(o); self.store_flat(f, &v, a); }
                (None, Operand::Copy(p) | Operand::Move(p)) => { let s = self.place(p); self.x.copy(a, &s, l.size, l.align); }
                _ => unreachable!(),
            },
        }
    }
    fn store_words(&mut self, a: &str, w: &[(Sc, String)]) { for (i, (s, v)) in w.iter().enumerate() { let q = self.x.gep(a, i as u64 * 8); self.x.store(*s, v, &q); } }
    fn store_flat(&mut self, f: &[(u64, Sc)], v: &[String], a: &str) { for ((o, s), v) in f.iter().zip(v) { let q = self.x.gep(a, *o); self.x.store(*s, v, &q); } }
    fn fn_value(&mut self, f: FnId, s: &[Ty], is_trait: bool) -> String {
        let s: Vec<Ty> = s.iter().map(|t| t.subst(&self.s)).collect();
        let (f, s) = if is_trait { match self.cg.resolve(f, &s) { Target::Fn(f, s) => (f, s), _ => (f, s) } } else { (f, s) };
        if self.cg.log.is_some() { self.note(What::Passed(Inst::Fn(f, s.clone()))); }
        self.cg.sym(Inst::Shim(f, s))
    }
    /// 结果写入目标：能放进寄存器的值
    fn put(&mut self, d: &Place, v: Vec<String>) {
        if v.is_empty() { return; }
        if d.proj.is_empty() && self.ssa[d.local as usize] { self.slots[d.local as usize] = Slot::Val(v.into_iter().next().unwrap()); return; }
        let f = self.flat(self.pty(d)).unwrap();
        let a = self.place(d);
        self.store_flat(&f, &v, &a);
    }
    fn const_int(o: &Operand) -> Option<i128> { if let Operand::Const(Const::Int(v, _)) = o { Some(*v) } else { None } }

    // ------------------------------------------------------------ 语句
    fn stmt(&mut self, k: &SK) {
        match k {
            SK::Assign(d, r) => self.assign(d, r),
            SK::Call(d, f, a) => self.call(d, f, a),
            SK::Drop(p) => { let t = self.pty(p); if self.cg.p.needs_drop(t) {
                if self.cg.log.is_some() { let n = if p.proj.is_empty() { self.b.locals[p.local as usize].name } else { None }; self.note(What::Drop(t, n)); } let a = self.place(p); self.cg.drop_at(&mut self.x, t, &a); } }
            SK::Forget(_) | SK::Dead(_) => {}
        }
    }
    fn assign(&mut self, d: &Place, r: &Rv) {
        let t = self.pty(d);
        match r {
            Rv::Use(o) => {
                if self.layout(t).is_zst() { return; }
                if d.proj.is_empty() && self.ssa[d.local as usize] { let v = self.one(o); return self.put(d, vec![v]); }
                // 右侧若是标量，先读后写
                if let (Some(_), false) = (self.flat(t), matches!(o, Operand::Const(Const::Str(_) | Const::Fn(..)))) { let v = self.scalars(o); return self.put(d, v); }
                let a = self.place(d);
                self.store_op(o, &a);
            }
            Rv::Bin(op, a, b) => { let v = self.bin(*op, a, b); self.put(d, vec![v]); }
            Rv::Inc(a) => { let t = self.op_ty(a); let s = self.flat(t).unwrap()[0].1.ty(); let x = self.one(a); let v = self.x.val(&format!("add {} {} {}, 1", if t.as_int().map_or(false, |i| i.signed()) { "nsw" } else { "nuw" }, s, x)); self.put(d, vec![v]); }
            Rv::Cmp(op, a, b) => { let v = self.cmp(*op, a, b); self.put(d, vec![v]); }
            Rv::Neg(a) => {
                let ty = self.op_ty(a);
                let x = self.one(a);
                let v = if ty.is_float() { let s = self.flat(ty).unwrap()[0].1.ty(); self.x.val(&format!("fneg {} {}", s, x)) } else { let i = ty.as_int().unwrap_or(IntTy::I64); self.overflow("sub", "-", "0", &x, i) };
                self.put(d, vec![v]);
            }
            Rv::Not(a) => { let x = self.one(a); let v = self.x.val(&format!("xor i1 {}, true", x)); self.put(d, vec![v]); }
            Rv::Cast(k, a, to) => self.cast(d, *k, a, to.subst(&self.s)),
            Rv::Agg(k, ops) => {
                let l = self.layout(t);
                if l.is_zst() { return; }
                let v = match k { Agg::Tuple => 0, Agg::Adt(_, v) => *v as usize };
                // 先读出全部标量，再写入
                let vals: Vec<Option<Vec<String>>> = ops.iter().map(|o| { let t = self.op_ty(o); if self.flat(t).is_some() && !self.layout(t).is_zst() { Some(self.scalars(o)) } else { None } }).collect();
                let a = self.place(d);
                match &l.tag {
                    Tag::Int(s) => self.x.store(*s, &v.to_string(), &a),
                    Tag::Null { off, null, .. } if *null as usize == v => { let q = self.x.gep(&a, *off); self.x.store(Sc::P, "null", &q); }
                    _ => {}
                }
                for (i, (o, sv)) in ops.iter().zip(vals).enumerate() {
                    let ty = self.op_ty(o);
                    if self.layout(ty).is_zst() { continue; }
                    let q = self.x.gep(&a, l.fields[v][i]);
                    match sv { Some(x) => { let f = self.flat(ty).unwrap(); self.store_flat(&f, &x, &q); } None => self.store_op(o, &q) }
                }
            }
            Rv::Disc(p) => { let l = self.layout(self.pty(p)); let v = if let Tag::None = l.tag { "0".into() } else { let a = self.place(p); self.x.disc(&l, &a) }; self.put(d, vec![v]); }
            Rv::Closure(i, env, own) => {
                let mut path = self.path.clone();
                path.push(*i);
                if self.cg.log.is_some() { self.note(What::Passed(Inst::Closure(self.f, self.s.clone(), path.clone()))); }
                let code = self.cg.sym(Inst::Closure(self.f, self.s.clone(), path));
                let (mut e, mut drop) = ("null".to_string(), "null".to_string());
                if let Some(l) = env {
                    let t = self.tys[*l as usize];
                    let y = self.layout(t);
                    let a = self.place(&Place::local(*l));
                    if *own && !y.is_zst() {
                        self.note(What::Env);
                        self.cg.declare("malloc", "noalias ptr @malloc(i64)");
                        e = self.x.val(&format!("call ptr @malloc(i64 {})", y.size));
                        self.x.copy(&e, &a, y.size, y.align);
                        drop = self.cg.sym(Inst::EnvDrop(t, self.b.closures[*i].once));
                    } else if !y.is_zst() { e = a; }
                }
                let a = self.place(d);
                self.store_words(&a, &[(Sc::P, code), (Sc::P, e), (Sc::P, drop)]);
            }
            Rv::ConstRef(c) => {
                let g = self.cg.sym(Inst::Const(*c));
                let a = self.x.val(&format!("call ptr {}()", g));
                let TyKind::Ref(_, x) = t.kind() else { unreachable!() };
                let v = self.ref_of(false, *x, a);
                self.put(d, v);
            }
        }
    }

    // ------------------------------------------------------------ 运算
    /// bad 成立时调用标准库里的 panic 函数
    fn guard(&mut self, bad: &str, func: &str, arg: Option<&str>) {
        self.note(What::Check(if func == "overflow_panic" { "overflow" } else { "range" }));
        let (p, c) = (self.x.fresh("panic"), self.x.fresh("ok"));
        self.x.ins(&format!("br i1 {}, label %{}, label %{}", bad, p, c));
        let main = std::mem::take(&mut self.x.out);
        self.x.label(&p);
        self.panic_call(func, arg);
        let cold = std::mem::replace(&mut self.x.out, main);
        self.x.tail.push_str(&cold);
        self.x.label(&c);
    }
    fn panic_call(&mut self, func: &str, arg: Option<&str>) {
        let f = self.cg.p.lang_fn(func);
        let s = self.cg.sym(Inst::Fn(f, vec![]));
        let mut a = vec![];
        if let Some(x) = arg { let g = self.cg.str(x); a.push(format!("ptr {}", g)); a.push(format!("i64 {}", x.len())); }
        if self.cg.p.func(f).track_caller { let l = self.cur_loc(); a.push(format!("ptr {}", l)); }
        self.x.ins(&format!("call void {}({}) #1", s, a.join(", ")));
        self.x.ins("unreachable");
    }
    fn cur_loc(&mut self) -> String { if self.b.track_caller { "%loc".into() } else { self.cg.loc(self.span) } }
    fn overflow(&mut self, op: &str, text: &str, a: &str, b: &str, i: IntTy) -> String {
        let t = Sc::of_int(i).ty();
        let r = self.x.val(&format!("call {{ {t}, i1 }} @llvm.{}{}.with.overflow.{t}({t} {}, {t} {})", if i.signed() { "s" } else { "u" }, op, a, b));
        let v = self.x.val(&format!("extractvalue {{ {t}, i1 }} {}, 0", r));
        let o = self.x.val(&format!("extractvalue {{ {t}, i1 }} {}, 1", r));
        self.guard(&o, "overflow_panic", Some(text));
        v
    }
    fn bin(&mut self, op: BinOp, a: &Operand, b: &Operand) -> String {
        let t = self.op_ty(a);
        let Some(s) = self.flat(t).and_then(|f| f.first().copied()).map(|s| s.1) else { return "poison".into() };
        let (x, y) = (self.one(a), self.one(b));
        let ty = s.ty();
        if t.is_float() {
            let n = if s == Sc::F32 { "f32" } else { "f64" };
            return match op {
                BinOp::Add => self.x.val(&format!("fadd {ty} {x}, {y}")),
                BinOp::Sub => self.x.val(&format!("fsub {ty} {x}, {y}")),
                BinOp::Mul => self.x.val(&format!("fmul {ty} {x}, {y}")),
                BinOp::Div => self.x.val(&format!("fdiv {ty} {x}, {y}")),
                BinOp::FloorDiv => { let v = self.x.val(&format!("fdiv {ty} {x}, {y}")); self.x.val(&format!("call {ty} @llvm.floor.{n}({ty} {v})")) }
                BinOp::Pow => match b {
                    Operand::Const(Const::Float(k, _)) if *k == 2.0 => self.x.val(&format!("fmul {ty} {x}, {x}")),
                    Operand::Const(Const::Float(k, _)) if *k == 0.5 => self.x.val(&format!("call {ty} @llvm.sqrt.{n}({ty} {x})")),
                    _ => self.x.val(&format!("call {ty} @llvm.pow.{n}({ty} {x}, {ty} {y})")),
                },
                _ => {
                    // 余数与除数同号
                    let r = self.x.val(&format!("frem {ty} {x}, {y}"));
                    let nz = self.x.val(&format!("fcmp one {ty} {r}, 0.0"));
                    let (rn, yn) = (self.x.val(&format!("fcmp olt {ty} {r}, 0.0")), self.x.val(&format!("fcmp olt {ty} {y}, 0.0")));
                    let d = self.x.val(&format!("xor i1 {rn}, {yn}"));
                    let c = self.x.val(&format!("and i1 {nz}, {d}"));
                    let q = self.x.val(&format!("fadd {ty} {r}, {y}"));
                    self.x.val(&format!("select i1 {c}, {ty} {q}, {ty} {r}"))
                }
            };
        }
        if let TyKind::Ptr(e) = t.kind() {
            let size = self.layout(*e).size;
            if let TyKind::Ptr(_) = self.op_ty(b).kind() {
                let (p, q) = (self.x.val(&format!("ptrtoint ptr {x} to i64")), self.x.val(&format!("ptrtoint ptr {y} to i64")));
                let d = self.x.val(&format!("sub i64 {p}, {q}"));
                return self.x.val(&format!("sdiv exact i64 {d}, {}", size.max(1)));
            }
            let y = if op == BinOp::Sub { self.x.val(&format!("sub i64 0, {y}")) } else { y };
            return self.x.val(&format!("getelementptr inbounds [{size} x i8], ptr {x}, i64 {y}"));
        }
        if t.kind() == &TyKind::Bool { return self.x.val(&format!("{} i1 {x}, {y}", match op { BinOp::BitAnd => "and", BinOp::BitOr => "or", _ => "xor" })); }
        let i = t.as_int().unwrap_or(IntTy::U32);
        let k = Self::const_int(b);
        match op {
            BinOp::Add => self.overflow("add", "+", &x, &y, i),
            BinOp::Sub => self.overflow("sub", "-", &x, &y, i),
            BinOp::Mul => self.overflow("mul", "*", &x, &y, i),
            BinOp::AddW => self.x.val(&format!("add {ty} {x}, {y}")),
            BinOp::SubW => self.x.val(&format!("sub {ty} {x}, {y}")),
            BinOp::MulW => self.x.val(&format!("mul {ty} {x}, {y}")),
            BinOp::BitAnd => self.x.val(&format!("and {ty} {x}, {y}")),
            BinOp::BitOr => self.x.val(&format!("or {ty} {x}, {y}")),
            BinOp::BitXor => self.x.val(&format!("xor {ty} {x}, {y}")),
            BinOp::Div => {
                let c = if i.signed() { "sitofp" } else { "uitofp" };
                let (p, q) = (self.x.val(&format!("{c} {ty} {x} to double")), self.x.val(&format!("{c} {ty} {y} to double")));
                self.x.val(&format!("fdiv double {p}, {q}"))
            }
            BinOp::FloorDiv | BinOp::Rem => {
                let div = op == BinOp::FloorDiv;
                if k.map_or(true, |k| k == 0) { let z = self.x.val(&format!("icmp eq {ty} {y}, 0")); self.guard(&z, "divide_by_zero", None); }
                if !i.signed() { return self.x.val(&format!("{} {ty} {x}, {y}", if div { "udiv" } else { "urem" })); }
                match k {
                    // 除以 2 的幂：算术右移和按位与正好就是向下取整的语义
                    Some(k) if k > 0 && k & (k - 1) == 0 => return if div { self.x.val(&format!("ashr {ty} {x}, {}", k.trailing_zeros())) } else { self.x.val(&format!("and {ty} {x}, {}", k - 1)) },
                    Some(k) if k > 0 => {}
                    _ => {
                        // MIN // -1 会溢出；MIN % -1 是 0，但硬件指令会出错
                        let m = self.x.val(&format!("icmp eq {ty} {y}, -1"));
                        let n = self.x.val(&format!("icmp eq {ty} {x}, {}", i.min()));
                        let c = self.x.val(&format!("and i1 {m}, {n}"));
                        if div { self.guard(&c, "overflow_panic", Some("//")); }
                        else {
                            let y2 = self.x.val(&format!("select i1 {m}, {ty} 1, {ty} {y}"));
                            return self.floor_rem(ty, &x, &y2);
                        }
                    }
                }
                if !div { return self.floor_rem(ty, &x, &y); }
                let q = self.x.val(&format!("sdiv {ty} {x}, {y}"));
                let r = self.x.val(&format!("srem {ty} {x}, {y}"));
                let c = self.floor_fix(ty, &r, &y);
                let c = self.x.val(&format!("sext i1 {c} to {ty}"));
                self.x.val(&format!("add {ty} {q}, {c}"))
            }
            BinOp::Shl | BinOp::Shr => {
                let bt = self.op_ty(b);
                let bs = self.flat(bt).unwrap()[0].1.ty();
                let mut y = y;
                if k.map_or(true, |k| k < 0 || k >= i.bits() as i128) { let c = self.x.val(&format!("icmp uge {bs} {y}, {}", i.bits())); self.guard(&c, "shift_panic", None); }
                if k.is_none() && bs != ty { let (f, to) = (bt.as_int().map_or(32, |i| i.bits()), i.bits()); y = self.x.val(&format!("{} {bs} {y} to {ty}", if f > to { "trunc" } else { "zext" })); }
                self.x.val(&format!("{} {ty} {x}, {y}", if op == BinOp::Shl { "shl" } else if i.signed() { "ashr" } else { "lshr" }))
            }
            BinOp::Pow => unreachable!(),
        }
    }
    /// 截断除法的结果是否需要向下修正
    fn floor_fix(&mut self, ty: &str, r: &str, y: &str) -> String {
        let nz = self.x.val(&format!("icmp ne {ty} {r}, 0"));
        let s = self.x.val(&format!("xor {ty} {r}, {y}"));
        let n = self.x.val(&format!("icmp slt {ty} {s}, 0"));
        self.x.val(&format!("and i1 {nz}, {n}"))
    }
    fn floor_rem(&mut self, ty: &str, x: &str, y: &str) -> String {
        let r = self.x.val(&format!("srem {ty} {x}, {y}"));
        let c = self.floor_fix(ty, &r, y);
        let f = self.x.val(&format!("select i1 {c}, {ty} {y}, {ty} 0"));
        self.x.val(&format!("add {ty} {r}, {f}"))
    }
    fn cmp(&mut self, op: CmpOp, a: &Operand, b: &Operand) -> String {
        let t = self.op_ty(a);
        let Some(s) = self.flat(t).and_then(|f| f.first().copied()).map(|s| s.1) else { return if matches!(op, CmpOp::Eq | CmpOp::Le | CmpOp::Ge) { "true".into() } else { "false".into() } };
        let (x, y) = (self.one(a), self.one(b));
        let i = if t.is_float() { format!("fcmp {}", match op { CmpOp::Eq => "oeq", CmpOp::Ne => "une", CmpOp::Lt => "olt", CmpOp::Le => "ole", CmpOp::Gt => "ogt", _ => "oge" }) } else {
            let u = if t.as_int().map_or(false, |i| i.signed()) { "s" } else { "u" };
            format!("icmp {}", match op { CmpOp::Eq => "eq".to_string(), CmpOp::Ne => "ne".to_string(), CmpOp::Lt => format!("{u}lt"), CmpOp::Le => format!("{u}le"), CmpOp::Gt => format!("{u}gt"), _ => format!("{u}ge") })
        };
        self.x.val(&format!("{} {} {}, {}", i, s.ty(), x, y))
    }

    // ------------------------------------------------------------ 转换
    fn cast(&mut self, d: &Place, k: CastKind, a: &Operand, to: Ty) {
        let from = self.op_ty(a);
        match k {
            CastKind::DynRef => {
                let TyKind::Ref(_, dy) = to.kind() else { unreachable!() };
                let TyKind::Ref(_, x) = from.kind() else { unreachable!() };
                let data = self.target_addr(a);
                let vt = self.cg.vtable(*x, *dy);
                self.put(d, vec![data, vt]);
            }
            CastKind::ListRef(n) => { let data = self.target_addr(a); self.put(d, vec![data, n.to_string()]); }
            CastKind::DynBox => {
                let l = self.layout(from);
                if !l.is_zst() { self.note(What::Boxed(from)); }
                let vt = self.cg.vtable(from, to);
                let p = if l.is_zst() { "@zst".to_string() } else { self.cg.declare("malloc", "noalias ptr @malloc(i64)"); self.x.val(&format!("call ptr @malloc(i64 {})", l.size)) };
                self.store_op(a, &p);
                self.put(d, vec![p, vt]);
            }
            _ => { if self.flat(to).map_or(true, |f| f.is_empty()) { return; } let x = self.one(a); let v = self.num_cast(&x, from, to, k == CastKind::Checked); self.put(d, vec![v]); }
        }
    }
    /// 借用操作数指向的值的地址（胖借用则是存放两个字的地址）
    fn target_addr(&mut self, a: &Operand) -> String {
        match a {
            Operand::Ref(_, p) => self.place(p),
            Operand::Copy(p) | Operand::Move(p) => { let t = self.pty(p); if prim(self.cg.p, t) { self.one(a) } else { self.place(p) } }
            Operand::Const(_) => { let m = self.x.alloca(24, 8); let v = self.scalars(a); let t = self.op_ty(a); let f = self.flat(t).unwrap(); self.store_flat(&f, &v, &m); m }
        }
    }
    fn num_cast(&mut self, x: &str, from: Ty, to: Ty, checked: bool) -> String {
        if from == to { return x.to_string(); }
        let (a, b) = (self.flat(from).unwrap()[0].1, self.flat(to).unwrap()[0].1);
        let (at, bt) = (a.ty(), b.ty());
        let int = |t: Ty| match t.kind() { TyKind::Int(i) => Some(*i), TyKind::Char => Some(IntTy::U32), TyKind::Bool => Some(IntTy::U8), _ => None };
        match (from.kind(), to.kind()) {
            (TyKind::Ptr(_), TyKind::Ptr(_)) => return x.to_string(),
            (TyKind::Ptr(_), _) => return self.x.val(&format!("ptrtoint ptr {x} to {bt}")),
            (_, TyKind::Ptr(_)) => return self.x.val(&format!("inttoptr {at} {x} to ptr")),
            (TyKind::Float(_), TyKind::Float(_)) => return self.x.val(&format!("{} {at} {x} to {bt}", if a == Sc::F64 { "fptrunc" } else { "fpext" })),
            (TyKind::Float(_), _) => {
                let i = int(to).unwrap();
                let s = if i.signed() { "s" } else { "u" };
                if !checked { return self.x.val(&format!("call {bt} @llvm.fpto{s}i.sat.{bt}.{}({at} {x})", if a == Sc::F32 { "f32" } else { "f64" })); }
                // 先截断再比较，NaN 会落到失败一侧
                let hi = float_lit(2f64.powi(i.bits() as i32 - i.signed() as i32), false);
                let v = if a == Sc::F32 { self.x.val(&format!("fpext float {x} to double")) } else { x.to_string() };
                let v = self.x.val(&format!("call double @llvm.trunc.f64(double {v})"));
                let l = self.x.val(&format!("fcmp oge double {v}, {}", float_lit(i.min() as f64, false)));
                let h = self.x.val(&format!("fcmp olt double {v}, {hi}"));
                let ok = self.x.val(&format!("and i1 {l}, {h}"));
                let bad = self.x.val(&format!("xor i1 {ok}, true"));
                self.guard(&bad, "convert_panic", Some(&self.cg.p.show(to)));
                return self.x.val(&format!("fpto{s}i double {v} to {bt}"));
            }
            (_, TyKind::Float(_)) => { let s = int(from).map_or(false, |i| i.signed()); return self.x.val(&format!("{} {at} {x} to {bt}", if s { "sitofp" } else { "uitofp" })); }
            _ => {}
        }
        let (Some(i), Some(j)) = (int(from), int(to)) else { return x.to_string() };
        if b == Sc::B1 { return self.x.val(&format!("icmp ne {at} {x}, 0")); }
        if checked {
            let u = if i.signed() { "s" } else { "u" };
            let name = self.cg.p.show(to);
            if to.kind() == &TyKind::Char {
                // 有效的 Unicode 标量值：0..=0x10FFFF，去掉代理区
                let w = if a.size() < 8 { self.x.val(&format!("{} {at} {x} to i64", if i.signed() { "sext" } else { "zext" })) } else { x.to_string() };
                let big = self.x.val(&format!("icmp ugt i64 {w}, 1114111"));
                let s = self.x.val(&format!("and i64 {w}, -2048"));
                let sur = self.x.val(&format!("icmp eq i64 {s}, 55296"));
                let bad = self.x.val(&format!("or i1 {big}, {sur}"));
                self.guard(&bad, "convert_panic", Some(&name));
            } else {
                if i.min() < j.min() { let c = self.x.val(&format!("icmp {u}lt {at} {x}, {}", j.min())); self.guard(&c, "convert_panic", Some(&name)); }
                if i.max() > j.max() { let c = self.x.val(&format!("icmp {u}gt {at} {x}, {}", j.max())); self.guard(&c, "convert_panic", Some(&name)); }
            }
        }
        if a.size() == b.size() && a != Sc::B1 { return x.to_string(); }
        self.x.val(&format!("{} {at} {x} to {bt}", if a.size() > b.size() { "trunc" } else if i.signed() && a != Sc::B1 { "sext" } else { "zext" }))
    }

    // ------------------------------------------------------------ 调用
    fn call(&mut self, d: &Place, f: &FnRef, args: &[Operand]) {
        let (id, s, tr) = match f {
            FnRef::Value(p) => {
                let t = self.pty(p);
                let TyKind::Fn(ps, r) = t.kind() else { panic!("调用了 {}", self.cg.p.show(t)) };
                let a = self.place(p);
                let code = self.x.load(Sc::P, &a);
                let e = self.x.gep(&a, 8);
                let env = self.x.load(Sc::P, &e);
                let mut params = vec![(Mode::Ref, Ty::unit())];
                params.extend(ps.iter().copied());
                let sig = Sig { params, ret: *r, track: false, env: true, origins: None };
                self.note(What::Value);
                return self.invoke(d, &code, &sig, Some(env), args);
            }
            FnRef::Fn(f, s) => (*f, s, false),
            FnRef::Trait(f, s) => (*f, s, true),
        };
        let s: Vec<Ty> = s.iter().map(|t| t.subst(&self.s)).collect();
        let (id, s) = match if tr { self.cg.resolve(id, &s) } else { Target::Fn(id, s.clone()) } {
            Target::Fn(f, s) => (f, s),
            Target::Never => return,
            Target::Dyn(slot) => {
                self.note(What::Dyn(id, s[0]));
                let mut sig = self.cg.sig_of(id, &s);
                sig.env = true;
                let v = { let a = self.addr_for(&args[0], s[0]); let q = self.x.gep(&a, 8); let data = self.x.load(Sc::P, &a); (data, self.x.load(Sc::P, &q)) };
                let q = self.x.gep(&v.1, 24 + slot as u64 * 8);
                let code = self.x.load(Sc::P, &q);
                return self.invoke(d, &code, &sig, Some(v.0), &args[1..]);
            }
        };
        match self.cg.p.func(id).kind {
            FnKind::Intrinsic => self.intrinsic(d, id, &s, args),
            FnKind::Extern => { let n = self.cg.p.func(id).name; self.note(What::Extern(n)); self.extern_call(d, id, args) }
            _ => { if self.cg.log.is_some() { self.note(What::Call(Inst::Fn(id, s.clone()))); } let sig = self.cg.sig_of(id, &s); let c = self.cg.sym(Inst::Fn(id, s)); self.invoke(d, &c, &sig, None, args) }
        }
    }
    fn invoke(&mut self, d: &Place, callee: &str, sig: &Sig, env: Option<String>, args: &[Operand]) {
        let abi = self.cg.abi(sig);
        let mut out: Vec<String> = vec![];
        let skip = env.is_some() as usize;
        if let Some(e) = env { out.push(format!("ptr {}", e)); }
        for ((a, (_, t)), o) in abi.args[skip..].iter().zip(&sig.params[skip..]).zip(args) {
            match a {
                Arg::None => {}
                Arg::Val(f) => { let v = self.scalars(o); for ((_, s), v) in f.iter().zip(v) { out.push(format!("{} {}", s.ty(), v)); } }
                Arg::RefVal(f) => { let v = self.ref_scalars(o, *t, f); for ((_, s), v) in f.iter().zip(v) { out.push(format!("{} {}", s.ty(), v)); } }
                Arg::Fat(s) => { let v = if self.op_ty(o) == *t { let a = self.addr_for(o, *t); self.ref_of(false, *t, a) } else { self.scalars(o) }; if v.len() != 2 { panic!("胖引用实参不对：{} 里调用 {}，参数类型 {}，操作数类型 {}，{:?}", self.b.name, callee, self.cg.p.show(*t), self.cg.p.show(self.op_ty(o)), o) } out.push(format!("ptr {}", v[0])); out.push(format!("{} {}", s.ty(), v[1])); }
                Arg::Ptr(at) => { let v = self.addr_for(o, *t); out.push(format!("ptr {}{}", at, v)); }
                Arg::Own(at) => {
                    // 移动的局部变量可以直接交出内存；其余复制一份
                    let direct = matches!(o, Operand::Move(p) if !p.has_deref() && p.local != d.local);
                    let v = if direct { let Operand::Move(p) = o else { unreachable!() }; self.place(p) } else { let l = self.layout(*t); let m = self.x.alloca(l.size, l.align); self.store_op(o, &m); m };
                    out.push(format!("ptr {}{}", at, v));
                }
            }
        }
        if abi.track { let l = self.cur_loc(); out.push(format!("ptr {}", l)); }
        let rt = Cg::ret_ty(&abi.ret);
        let at = if sig.ret.is_never() { " #1" } else { "" };
        match &abi.ret {
            Ret::Void => self.x.ins(&format!("call void {}({}){}", callee, out.join(", "), at)),
            Ret::Val(f) => {
                let r = self.x.val(&format!("call {} {}({})", rt, callee, out.join(", ")));
                let v = if f.len() == 1 { vec![r] } else { (0..2).map(|i| self.x.val(&format!("extractvalue {} {}, {}", rt, r, i))).collect() };
                self.put(d, v);
            }
            Ret::Mem => {
                let l = self.layout(sig.ret);
                let direct = !d.has_deref();
                let a = if direct { self.place(d) } else { self.x.alloca(l.size, l.align) };
                out.insert(0, format!("ptr {}", a));
                self.x.ins(&format!("call void {}({})", callee, out.join(", ")));
                if !direct { let q = self.place(d); self.x.copy(&q, &a, l.size, l.align); }
            }
        }
    }
    /// 只读借用的操作数按值传递时：读出它指向的标量
    fn ref_scalars(&mut self, o: &Operand, t: Ty, f: &[(u64, Sc)]) -> Vec<String> {
        if self.op_ty(o) == t { return self.scalars(o); }
        if let Operand::Ref(_, p) = o { if p.proj.is_empty() { if let Slot::Val(v) = &self.slots[p.local as usize] { return vec![v.clone()]; } } }
        let a = self.target_addr(o);
        self.load_flat(f, &a)
    }
    /// 只读借用参数的地址；操作数也可以直接是值（下标等）
    fn addr_for(&mut self, o: &Operand, t: Ty) -> String {
        if self.op_ty(o) != t { return self.target_addr(o); }
        if let Operand::Copy(p) | Operand::Move(p) = o { return self.place(p); }
        let l = self.layout(t);
        let m = self.x.alloca(l.size, l.align);
        self.store_op(o, &m);
        m
    }
    /// 不论约定是什么，取得参数的标量值
    fn arg(&mut self, m: Mode, t: Ty, o: &Operand) -> String {
        let v = if m == Mode::Own { self.scalars(o) } else { let Some(f) = self.flat(t) else { return self.target_addr(o) }; self.ref_scalars(o, t, &f) };
        v.into_iter().next().unwrap_or("poison".into())
    }
    fn extern_call(&mut self, d: &Place, f: FnId, args: &[Operand]) {
        let sig = self.cg.sig_of(f, &[]);
        let decl = &self.cg.p.func(f).decl;
        let name = decl.attr("symbol").unwrap_or_else(|| decl.name.name.as_str().into());
        if let Some(l) = decl.attr("link") { self.cg.libs.insert(l); }
        let ext = |t: Ty| match t.kind() { TyKind::Bool => "zeroext ", TyKind::Int(i) if i.bits() < 32 => if i.signed() { "signext " } else { "zeroext " }, _ => "" };
        let (mut a, mut ds) = (vec![], vec![]);
        for ((m, t), o) in sig.params.iter().zip(args) {
            // `mut` 参数和结构体传地址，其余传值
            if *m == Mode::Mut || matches!(t.kind(), TyKind::Adt(..)) { let v = self.addr_for(o, *t); a.push(format!("ptr {v}")); ds.push("ptr".into()); continue; }
            let Some(s) = self.flat(*t).and_then(|f| f.first().copied()) else { continue };
            let v = self.arg(*m, *t, o);
            a.push(format!("{} {}{}", s.1.ty(), ext(*t), v));
            ds.push(format!("{} {}", s.1.ty(), ext(*t)).trim().to_string());
        }
        let rt = self.flat(sig.ret).and_then(|f| f.first().copied()).map(|s| s.1);
        let rs = rt.map_or("void", |s| s.ty());
        let e = ext(sig.ret);
        self.cg.declare(&name, &format!("{}{} @{}({})", e, rs, name, ds.join(", ")));
        let c = format!("call {}{} @{}({})", e, rs, name, a.join(", "));
        if rt.is_some() { let v = self.x.val(&c); self.put(d, vec![v]); } else { self.x.ins(&c); }
    }

    // ------------------------------------------------------------ 内建操作
    fn intrinsic(&mut self, d: &Place, id: FnId, s: &[Ty], args: &[Operand]) {
        let sig = self.cg.sig_of(id, s);
        let name = self.cg.p.func(id).name;
        let t = s.first().copied().unwrap_or(Ty::unit());
        let l = self.layout(t);
        let bit = |b: bool| vec![if b { "true".to_string() } else { "false".into() }];
        macro_rules! a { ($i:expr) => { self.arg(sig.params[$i].0, sig.params[$i].1, &args[$i]) } }
        let f1 = |fx: &mut Self, n: &str| { let v = fx.arg(sig.params[0].0, sig.params[0].1, &args[0]); let r = fx.x.val(&format!("call double @llvm.{}.f64(double {})", n, v)); fx.put(d, vec![r]); };
        let sc = l.flat.as_ref().and_then(|f| f.first().copied()).map(|s| s.1);
        match name.as_str() {
            "size_of" => self.put(d, vec![l.size.to_string()]),
            "needs_drop" => self.put(d, bit(self.cg.p.needs_drop(t))),
            "is_plain" => self.put(d, bit(self.cg.p.is_plain(t, &[]))),
            "is_number" => self.put(d, bit(t.is_int() || t.is_float())),
            "ptr_read" | "read_unaligned" => {
                if l.is_zst() { return; }
                let p = a!(0);
                let al = if name.as_str() == "ptr_read" { l.align } else { 1 };
                match &l.flat {
                    Some(f) => { let v = f.iter().map(|(o, s)| { let q = self.x.gep(&p, *o); if al == 1 && *s != Sc::B1 { self.x.val(&format!("load {}, ptr {}, align 1", s.ty(), q)) } else { self.x.load(*s, &q) } }).collect(); self.put(d, v); }
                    None => { let q = self.place(d); self.x.copy(&q, &p, l.size, al); }
                }
            }
            "ptr_write" => { let p = a!(0); self.store_op(&args[1], &p); }
            "ptr_ref" | "ptr_mut" => { let p = a!(0); let v = self.ref_of(name.as_str() == "ptr_mut", t, p); self.put(d, v); }
            "addr_of" | "ref_addr" => { let v = self.target_addr(&args[0]); self.put(d, vec![v]); }
            "drop_at" => { let p = a!(0); self.cg.drop_at(&mut self.x, t, &p); }
            "forget" => {}
            "copy_mem" | "move_mem" => {
                let (p, q, n) = (a!(0), a!(1), a!(2));
                let n = self.x.val(&format!("mul nuw i64 {}, {}", n, l.size));
                let k = if name.as_str() == "copy_mem" { "memcpy" } else { "memmove" };
                self.x.ins(&format!("call void @llvm.{k}.p0.p0.i64(ptr align {} {p}, ptr align {} {q}, i64 {n}, i1 false)", l.align, l.align));
            }
            "zero_mem" => { let (p, n) = (a!(0), a!(1)); let n = self.x.val(&format!("mul nuw i64 {}, {}", n, l.size)); self.x.ins(&format!("call void @llvm.memset.p0.i64(ptr align {} {p}, i8 0, i64 {n}, i1 false)", l.align)); }
            "list_view" | "str_view" => { let v = vec![a!(0), a!(1)]; self.put(d, v); }
            "discriminant" => { let v = if let Tag::None = l.tag { "0".into() } else { let p = self.target_addr(&args[0]); self.x.disc(&l, &p) }; self.put(d, vec![v]); }
            "mul_hi" => {
                let (x, y) = (a!(0), a!(1));
                let (x, y) = (self.x.val(&format!("zext i64 {x} to i128")), self.x.val(&format!("zext i64 {y} to i128")));
                let m = self.x.val(&format!("mul nuw i128 {x}, {y}"));
                let h = self.x.val(&format!("lshr i128 {m}, 64"));
                let v = self.x.val(&format!("trunc i128 {h} to i64"));
                self.put(d, vec![v]);
            }
            "count_ones" | "leading_zeros" | "trailing_zeros" => {
                let x = a!(0);
                let s = sc.unwrap().ty();
                let v = match name.as_str() { "count_ones" => self.x.val(&format!("call {s} @llvm.ctpop.{s}({s} {x})")), "leading_zeros" => self.x.val(&format!("call {s} @llvm.ctlz.{s}({s} {x}, i1 false)")), _ => self.x.val(&format!("call {s} @llvm.cttz.{s}({s} {x}, i1 false)")) };
                let v = if s == "i64" { v } else { self.x.val(&format!("zext {s} {v} to i64")) };
                self.put(d, vec![v]);
            }
            "add_overflow" | "sub_overflow" | "mul_overflow" => {
                let (x, y) = (a!(0), a!(1));
                let i = t.as_int().unwrap();
                let s = sc.unwrap().ty();
                let r = self.x.val(&format!("call {{ {s}, i1 }} @llvm.{}{}.with.overflow.{s}({s} {x}, {s} {y})", if i.signed() { "s" } else { "u" }, &name.as_str()[..3]));
                let v = self.x.val(&format!("extractvalue {{ {s}, i1 }} {r}, 0"));
                let o = self.x.val(&format!("extractvalue {{ {s}, i1 }} {r}, 1"));
                let rl = self.layout(sig.ret);
                let q = self.place(d);
                let (p0, p1) = (self.x.gep(&q, rl.fields[0][0]), self.x.gep(&q, rl.fields[0][1]));
                self.x.store(sc.unwrap(), &v, &p0);
                self.x.store(Sc::B1, &o, &p1);
            }
            "float_bits" => { let x = a!(0); let v = self.x.val(&format!("bitcast double {x} to i64")); self.put(d, vec![v]); }
            "float_from_bits" => { let x = a!(0); let v = self.x.val(&format!("bitcast i64 {x} to double")); self.put(d, vec![v]); }
            "sqrt" => f1(self, "sqrt"),
            "floor" => f1(self, "floor"),
            "ceil" => f1(self, "ceil"),
            "trunc" => f1(self, "trunc"),
            "round_even" => f1(self, "roundeven"),
            "fabs" => f1(self, "fabs"),
            "copysign" => { let (x, y) = (a!(0), a!(1)); let v = self.x.val(&format!("call double @llvm.copysign.f64(double {x}, double {y})")); self.put(d, vec![v]); }
            "fma" => { let (x, y, z) = (a!(0), a!(1), a!(2)); let v = self.x.val(&format!("call double @llvm.fma.f64(double {x}, double {y}, double {z})")); self.put(d, vec![v]); }
            "atomic_load" => { let p = a!(0); let s = sc.unwrap(); let m = if s == Sc::B1 { Sc::I8 } else { s }; let v = self.x.val(&format!("load atomic {}, ptr {p} seq_cst, align {}", m.ty(), m.size())); let v = if s == Sc::B1 { self.x.val(&format!("trunc i8 {v} to i1")) } else { v }; self.put(d, vec![v]); }
            "atomic_store" => { let (p, v) = (a!(0), a!(1)); let s = sc.unwrap(); let (m, v) = if s == Sc::B1 { (Sc::I8, self.x.val(&format!("zext i1 {v} to i8"))) } else { (s, v) }; self.x.ins(&format!("store atomic {} {v}, ptr {p} seq_cst, align {}", m.ty(), m.size())); }
            "atomic_add" | "atomic_swap" => {
                let (p, v) = (a!(0), a!(1));
                let s = sc.unwrap();
                let (m, v) = if s == Sc::B1 { (Sc::I8, self.x.val(&format!("zext i1 {v} to i8"))) } else { (s, v) };
                let r = self.x.val(&format!("atomicrmw {} ptr {p}, {} {v} seq_cst", if name.as_str() == "atomic_add" { "add" } else { "xchg" }, m.ty()));
                let r = if s == Sc::B1 { self.x.val(&format!("trunc i8 {r} to i1")) } else { r };
                self.put(d, vec![r]);
            }
            "atomic_cas" => {
                let (p, o, n) = (a!(0), a!(1), a!(2));
                let s = sc.unwrap();
                let (m, o, n) = if s == Sc::B1 { (Sc::I8, self.x.val(&format!("zext i1 {o} to i8")), self.x.val(&format!("zext i1 {n} to i8"))) } else { (s, o, n) };
                let r = self.x.val(&format!("cmpxchg ptr {p}, {} {o}, {} {n} seq_cst seq_cst", m.ty(), m.ty()));
                let r = self.x.val(&format!("extractvalue {{ {}, i1 }} {r}, 0", m.ty()));
                let r = if s == Sc::B1 { self.x.val(&format!("trunc i8 {r} to i1")) } else { r };
                self.put(d, vec![r]);
            }
            "cold" => { let x = a!(0); let v = self.x.val(&format!("call i1 @llvm.expect.i1(i1 {x}, i1 false)")); self.put(d, vec![v]); }
            "caller_location" => { let v = self.cur_loc(); self.put(d, vec![v]); }
            "unreachable_unchecked" => {}
            n => panic!("未实现的内建操作 {}", n),
        }
    }

    fn debug_vars(&mut self) {
        let Some(d) = self.dfn.take() else { return };
        let b = self.b.clone();
        // 参数里的指针先存进栈上，整个函数期间都能找到
        let spill = |x: &mut Bld, a: &str| { x.n += 1; let n = x.n; let _ = write!(x.head, "  %d{n} = alloca ptr, align 8\n  store ptr {a}, ptr %d{n}, align 8\n"); format!("%d{n}") };
        let mut out = String::new();
        for i in 0..self.tys.len() {
            let l = &b.locals[i];
            let (Some(name), Slot::Mem(a)) = (l.name, self.slots[i].clone()) else { continue };
            if !a.starts_with('%') { continue; }
            let (mut t, mut ops) = (self.tys[i], vec![]);
            let a = if a.starts_with("%l") { a } else { ops.push("DW_OP_deref"); spill(&mut self.x, &a) };
            if let (true, TyKind::Ref(m, x)) = (l.alias, t.kind()) { if !is_fat(self.cg.p, *m, *x) { t = *x; ops.push("DW_OP_deref"); } }
            let arg = b.params.iter().position(|q| *q as usize == i).map(|k| k + 1);
            out.push_str(&debug::variable(self.cg, &d, &name, l.span, l.scope, arg, t, &a, &ops.join(", ")));
        }
        // 闭包捕获的变量：在环境里
        if let (BodyKind::Closure, false) = (b.kind, b.captures.is_empty()) {
            let e = b.params[0] as usize;
            if let (TyKind::Ref(_, env), Some(a)) = (self.tys[e].kind(), match &self.slots[e] { Slot::Val(v) if v.starts_with('%') => Some(v.clone()), _ => None }) {
                let (TyKind::Tuple(ts), lay) = (env.kind(), self.layout(*env)) else { unreachable!() };
                let a = spill(&mut self.x, &a);
                for (k, (name, cap)) in b.captures.iter().enumerate() {
                    if *cap == Cap::Own { continue; }
                    let mut t = ts[k];
                    let mut ops = format!("DW_OP_deref, DW_OP_plus_uconst, {}", lay.fields[0][k]);
                    if let (Cap::Ref, TyKind::Ref(m, x)) = (*cap, t.kind()) { if !is_fat(self.cg.p, *m, *x) { t = *x; ops.push_str(", DW_OP_deref"); } }
                    out.push_str(&debug::variable(self.cg, &d, name, b.span, Span::default(), None, t, &a, &ops));
                }
            }
        }
        self.x.head.push_str(&out);
        self.dfn = Some(d);
    }
}

fn float_lit(v: f64, single: bool) -> String { let v = if single { v as f32 as f64 } else { v }; format!("0x{:016X}", v.to_bits()) }
