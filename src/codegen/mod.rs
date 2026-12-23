//! 代码生成：把 MIR 单态化后写成 LLVM IR 文本，交给 clang 优化和链接。
pub mod debug;
pub mod func;
pub mod layout;

use crate::ast::Mode;
use crate::base::*;
use crate::mir::*;
use crate::sema::infer::{Infer, Solved, Source};
use crate::sema::*;
use crate::ty::*;
use func::{Bld, Fx};
use layout::*;
use std::collections::{BTreeMap, BTreeSet};
use std::fmt::Write;
use std::rc::Rc;

/// 需要生成代码的一个实例
#[derive(Clone, PartialEq, Eq, Hash, Debug)]
pub enum Inst {
    Fn(FnId, Vec<Ty>),
    Closure(FnId, Vec<Ty>, Vec<usize>),
    /// 普通函数当作闭包值时的外壳：多一个用不到的环境参数
    Shim(FnId, Vec<Ty>),
    /// 方法表里的方法：第一个参数总是数据指针
    DynShim(FnId, Vec<Ty>, bool, Option<Vec<usize>>),
    Drop(Ty),
    /// 释放闭包环境
    /// 释放闭包的环境；只运行一次的闭包运行过之后，里面的值已经归它自己
    EnvDrop(Ty, bool),
    Const(ConstId),
}
#[derive(Clone, Debug)]
pub enum Target { Fn(FnId, Vec<Ty>), Dyn(usize), Never }

pub struct Sig { pub params: Vec<(Mode, Ty)>, pub ret: Ty, pub track: bool, /** 第一个参数是闭包环境或 dyn 数据指针 */ pub env: bool, /** 返回的借用可能来自哪些参数；None 表示全部 */ pub origins: Option<Vec<usize>> }
pub enum Arg {
    None,
    /// 值，拆成标量
    Val(Vec<(u64, Sc)>),
    /// 只读借用的朴素小值：直接传值
    RefVal(Vec<(u64, Sc)>),
    /// 两个字的胖借用
    Fat(Sc),
    /// 指针
    Ptr(String),
    /// 值太大，传指针，被调函数拥有它
    Own(String),
}
pub enum Ret { Void, Val(Vec<(u64, Sc)>), Mem }
pub struct Abi { pub args: Vec<Arg>, pub ret: Ret, pub track: bool }

#[derive(Clone, Copy, Default)]
pub struct Opts { pub debug: bool, pub test: bool, pub frames: bool }

pub struct Cg<'p> {
    pub p: &'p Program,
    pub opts: Opts,
    pub lay: Layouts,
    bodies: Map<FnId, Rc<Body>>,
    names: Map<Inst, String>,
    used: Set<String>,
    queue: Vec<Inst>,
    pub funcs: String,
    pub globals: String,
    decls: BTreeMap<String, String>,
    /// 用到的 C 库
    pub libs: BTreeSet<Rc<str>>,
    strs: Map<Rc<[u8]>, usize>,
    vtables: Map<(Ty, Ty), usize>,
    resolved: Map<(FnId, Vec<Ty>), Target>,
    pub dbg: Option<debug::Dbg>,
    /// `heng cost` 用：记下每条语句真正做了什么
    pub log: Option<Vec<Event>>,
    now: Option<Inst>,
}

/// 生成代码时发生的一件要付代价的事
pub struct Event { pub from: Inst, pub span: Span, /** 之后必然 panic */ pub cold: bool, pub what: What }
pub enum What {
    Call(Inst),
    /// 函数当作值交给别人调用
    Passed(Inst),
    Extern(Sym),
    /// 通过方法表调用
    Dyn(FnId, Ty),
    /// 调用闭包值
    Value,
    /// 装箱成 dyn
    Boxed(Ty),
    /// `own` 闭包把捕获的值放到堆上
    Env,
    Drop(Ty, Option<Sym>),
    Check(&'static str),
}

/// 生成整个程序的 LLVM IR
/// 返回 LLVM IR 和要链接的 C 库
pub fn generate(p: &Program, opts: Opts) -> (String, BTreeSet<Rc<str>>) {
    let mut c = Cg {
        p, opts, lay: Layouts::default(), bodies: Map::default(), names: Map::default(), used: Set::default(), queue: vec![], funcs: String::new(), globals: String::new(),
        decls: BTreeMap::new(), libs: BTreeSet::new(), strs: Map::default(), vtables: Map::default(), resolved: Map::default(), dbg: if opts.debug { Some(debug::Dbg::new()) } else { None }, log: None, now: None,
    };
    c.entry();
    while let Some(i) = c.queue.pop() { c.emit(i); }
    let mut out = String::with_capacity(c.funcs.len() + c.globals.len() + 4096);
    out.push_str("; 由衡编译器生成\n@zst = external global i8, align 16\n");
    out.push_str(&c.globals);
    out.push('\n');
    out.push_str(&c.funcs);
    for d in c.decls.values() { out.push_str(d); out.push('\n'); }
    out.push_str(&intrinsics(&c.funcs));
    let fp = if opts.frames { " \"frame-pointer\"=\"all\"" } else { "" };
    let _ = write!(out, "\nattributes #0 = {{ nounwind \"probe-stack\"=\"inline-asm\"{fp} }}\nattributes #1 = {{ nounwind noreturn cold noinline \"probe-stack\"=\"inline-asm\"{fp} }}\nattributes #2 = {{ nounwind }}\n");
    if let Some(d) = c.dbg.take() { out.push_str(&d.finish()); }
    (out, c.libs)
}

/// 生成 roots 用到的全部代码，只留下记录
pub fn trace(p: &Program, roots: Vec<FnId>) -> Vec<Event> {
    let mut c = Cg {
        p, opts: Opts::default(), lay: Layouts::default(), bodies: Map::default(), names: Map::default(), used: Set::default(), queue: vec![], funcs: String::new(), globals: String::new(),
        decls: BTreeMap::new(), libs: BTreeSet::new(), strs: Map::default(), vtables: Map::default(), resolved: Map::default(), dbg: None, log: Some(vec![]), now: None,
    };
    for f in roots { c.sym(Inst::Fn(f, vec![])); }
    while let Some(i) = c.queue.pop() { c.emit(i); c.funcs.clear(); }
    c.log.take().unwrap()
}

/// 写出用到的 LLVM 内建函数的声明，参数类型从调用处抄来。LLVM 18 起可以省略，更早的版本必须有
fn intrinsics(code: &str) -> String {
    let mut found: BTreeMap<&str, String> = BTreeMap::new();
    for (i, _) in code.match_indices(" @llvm.") {
        let rest = &code[i + 1..];
        let Some(open) = rest.find('(') else { continue };
        let line = &code[code[..i].rfind('\n').map_or(0, |x| x + 1)..i];
        let (name, Some(ret)) = (&rest[..open], line.rfind("call ").map(|c| &line[c + 5..])) else { continue };
        if found.contains_key(name) || name.starts_with("@llvm.dbg.") { continue; }
        let args = rest[open + 1..].split(')').next().unwrap_or("");
        let types: Vec<&str> = args.split(", ").map(|a| a.split(' ').next().unwrap_or("")).collect();
        found.insert(name, format!("declare {ret} {name}({})\n", types.join(", ")));
    }
    found.into_values().collect()
}

impl<'p> Cg<'p> {
    // ------------------------------------------------------------ 名字与常量
    pub fn sym(&mut self, i: Inst) -> String {
        if let Some(n) = self.names.get(&i) { return n.clone(); }
        let base = self.inst_name(&i);
        let mut n = base.clone();
        let mut k = 1;
        while !self.used.insert(n.clone()) { k += 1; n = format!("{}${}", base, k); }
        let s = format!("@\"{}\"", n.replace('\\', "\\5C").replace('"', "\\22"));
        self.names.insert(i.clone(), s.clone());
        self.queue.push(i);
        s
    }
    pub fn fn_name(&self, f: FnId, s: &[Ty]) -> String {
        let d = self.p.func(f);
        let args = |s: &[Ty]| if s.is_empty() { String::new() } else { format!("[{}]", s.iter().map(|t| self.p.show(*t)).collect::<Vec<_>>().join(", ")) };
        let (own, rest) = s.split_at(d.parent_count.min(s.len()));
        match d.container {
            Container::None => format!("{}{}", d.name, args(s)),
            Container::Adt(a) => format!("{}{}.{}{}", self.p.adt(a).name, args(own), d.name, args(rest)),
            Container::Impl(i) => format!("{}.{}{}", self.p.show(self.p.imp(i).self_ty.subst(own)), d.name, args(rest)),
            Container::Trait(_) => format!("{}.{}{}", self.p.show(s[0]), d.name, args(rest)),
        }
    }
    fn inst_name(&self, i: &Inst) -> String {
        let md = |f: FnId| { let m = self.p.module(self.p.func(f).module); if m.name.is_empty() { "main".to_string() } else { m.name.clone() } };
        match i {
            Inst::Fn(f, s) => format!("{}.{}", md(*f), self.fn_name(*f, s)),
            Inst::Closure(f, s, p) => format!("{}.{}.closure{}", md(*f), self.fn_name(*f, s), p.iter().map(|x| (x + 1).to_string()).collect::<Vec<_>>().join(".")),
            Inst::Shim(f, s) => format!("{}.{}.as_value", md(*f), self.fn_name(*f, s)),
            Inst::DynShim(f, s, ..) => format!("{}.{}.as_dyn", md(*f), self.fn_name(*f, s)),
            Inst::Drop(t) => format!("drop.{}", self.p.show(*t)),
            Inst::EnvDrop(t, once) => format!("drop_env{}.{}", if *once { "_once" } else { "" }, self.p.show(*t)),
            Inst::Const(c) => format!("const.{}.{}", self.p.module(self.p.consts[c.i()].module).name, self.p.consts[c.i()].name),
        }
    }
    pub fn bytes(&mut self, b: &[u8]) -> String {
        if let Some(n) = self.strs.get(b) { return format!("@s.{}", n); }
        let n = self.strs.len();
        self.strs.insert(b.into(), n);
        let mut t = String::with_capacity(b.len() + 8);
        for c in b { if (32..127).contains(c) && *c != b'"' && *c != b'\\' { t.push(*c as char) } else { let _ = write!(t, "\\{:02X}", c); } }
        let _ = writeln!(self.globals, "@s.{} = private unnamed_addr constant [{} x i8] c\"{}\"", n, b.len(), t);
        format!("@s.{}", n)
    }
    /// 字符串字面量：末尾多放一个 0，方便传给 C
    pub fn str(&mut self, s: &str) -> String { let mut b = s.as_bytes().to_vec(); b.push(0); self.bytes(&b) }
    pub fn loc(&mut self, sp: Span) -> String { let l = self.p.sm.loc(sp); self.str(&l) }
    pub fn declare(&mut self, name: &str, text: &str) { if !self.decls.contains_key(name) { self.decls.insert(name.into(), format!("declare {} #2", text)); } }
    pub fn layout(&self, t: Ty) -> Rc<Layout> { self.lay.of(self.p, t) }

    pub fn body(&mut self, f: FnId) -> Rc<Body> {
        if let Some(b) = self.bodies.get(&f) { return b.clone(); }
        let mut b = build::build(self.p, f).unwrap_or_else(|| panic!("函数 {} 没有函数体", self.p.fn_path(f)));
        // 用户代码在此之前已经检查完毕；这里只可能是标准库自己的错误
        if self.p.diags.borrow().has_errors() { crate::cli::report(self.p, false, true); std::process::exit(70); }
        drops::elaborate(self.p, &mut b);
        let b = Rc::new(b);
        self.bodies.insert(f, b.clone());
        b
    }

    // ------------------------------------------------------------ 调用约定
    pub fn sig_of(&self, f: FnId, s: &[Ty]) -> Sig {
        let d = self.p.func(f);
        Sig { params: d.params.iter().map(|q| (q.mode, q.ty.subst(s))).collect(), ret: d.ret.subst(s), track: d.track_caller, env: false, origins: Some(self.p.addr_origins(f)) }
    }
    pub fn abi(&self, sig: &Sig) -> Abi {
        let p = self.p;
        // 小的朴素值直接传值；但如果返回的借用可能来自这个参数，就必须传地址
        let refs = p.holds_refs(sig.ret);
        let by_val = |i: usize| !refs || sig.origins.as_ref().map_or(false, |o| !o.contains(&i));
        let args = sig.params.iter().enumerate().map(|(i, (m, t))| {
            if i == 0 && sig.env { return Arg::Ptr("noundef nonnull ".into()); }
            let l = self.layout(*t);
            let mem = format!("noundef align {} dereferenceable({}) ", l.align, l.size.max(1));
            match m {
                Mode::Own => match &l.flat { Some(f) if f.is_empty() => Arg::None, Some(f) => Arg::Val(f.clone()), None => Arg::Own(format!("noalias {}", mem)) },
                _ if l.is_zst() => Arg::None,
                _ if is_fat(p, *m == Mode::Mut, *t) => Arg::Fat(fat_word(*t)),
                Mode::Ref if by_val(i) && l.size <= 16 && l.flat.is_some() && p.is_plain(*t, &[]) => Arg::RefVal(l.flat.clone().unwrap()),
                Mode::Ref => Arg::Ptr(if self.lay.frozen(p, *t) { format!("noalias readonly {}", mem) } else { mem }),
                _ => Arg::Ptr(format!("noalias {}", mem)),
            }
        }).collect();
        let l = self.layout(sig.ret);
        let ret = match &l.flat { Some(f) if f.is_empty() => Ret::Void, Some(f) => Ret::Val(f.clone()), None => Ret::Mem };
        Abi { args, ret, track: sig.track }
    }
    pub fn ret_ty(r: &Ret) -> String { match r { Ret::Val(v) if v.len() == 1 => v[0].1.ty().into(), Ret::Val(v) => format!("{{ {}, {} }}", v[0].1.ty(), v[1].1.ty()), _ => "void".into() } }

    // ------------------------------------------------------------ trait 方法的静态解析
    pub fn resolve(&mut self, f: FnId, s: &[Ty]) -> Target {
        let key = (f, s.to_vec());
        if let Some(t) = self.resolved.get(&key) { return t.clone(); }
        let d = self.p.func(f);
        let Container::Trait(tid) = d.container else { return Target::Fn(f, s.to_vec()) };
        let n = self.p.tr(tid).generics.len();
        let mut inf = Infer::new(self.p, vec![]);
        let r = match inf.solve(&TraitRef { id: tid, args: s[..n].to_vec() }) {
            Solved::Yes(Source::Impl(id, is)) => match self.p.imp(id).methods.get(&d.name) {
                Some(m) => Target::Fn(*m, is.iter().map(|t| inf.zonk(*t)).chain(s[n..].iter().copied()).collect()),
                None => Target::Fn(f, s.to_vec()),
            },
            Solved::Yes(Source::Dyn) => {
                let TyKind::Dyn(t, args) = s[0].kind() else { unreachable!() };
                let ms = dyn_methods(self.p, *t, s[0], args);
                Target::Dyn(ms.iter().position(|(m, a)| *m == f && a[..] == s[..n]).unwrap_or_else(|| panic!("{} 不在方法表里", self.p.fn_path(f))))
            }
            _ if s[0].is_never() => Target::Never,
            _ => panic!("无法解析 {}[{}]", self.p.fn_path(f), s.iter().map(|t| self.p.show(*t)).collect::<Vec<_>>().join(", ")),
        };
        self.resolved.insert(key, r.clone());
        r
    }
    /// 具体类型 t 作为 d（dyn Trait）使用时的方法表
    pub fn vtable(&mut self, t: Ty, d: Ty) -> String {
        // 名字里写着具体类型：调试器靠它看到 dyn 值的内容
        let name = |c: &Self, n: usize| format!("@\"vtable.{} as {}${}\"", c.p.show(t), c.p.show(d), n).replace('\\', "\\5C");
        if let Some(n) = self.vtables.get(&(t, d)) { return name(self, *n); }
        let n = self.vtables.len();
        self.vtables.insert((t, d), n);
        let TyKind::Dyn(tid, args) = d.kind() else { unreachable!() };
        let ms = dyn_methods(self.p, *tid, t, args);
        let mut fs = vec![];
        for (m, a) in &ms {
            let track = self.p.func(*m).track_caller;
            let want = self.sig_of(*m, a);
            let Target::Fn(g, gs) = self.resolve(*m, a) else { fs.push("null".to_string()); continue };
            let sig = self.sig_of(g, &gs);
            let abi = self.abi(&sig);
            fs.push(if matches!(abi.args[0], Arg::Ptr(_)) && sig.track == track && sig.origins == want.origins { self.sym(Inst::Fn(g, gs)) } else { self.sym(Inst::DynShim(g, gs, track, want.origins)) });
        }
        let drop = if self.p.needs_drop(t) { self.sym(Inst::Drop(t)) } else { "null".into() };
        let l = self.layout(t);
        let items = fs.iter().map(|f| format!("ptr {}", f)).collect::<Vec<_>>().join(", ");
        let me = name(self, n);
        let _ = writeln!(self.globals, "{} = internal unnamed_addr constant {{ ptr, i64, i64, [{} x ptr] }} {{ ptr {}, i64 {}, i64 {}, [{} x ptr] [{}] }}", me, fs.len(), drop, l.size, l.align, fs.len(), items);
        me
    }

    // ------------------------------------------------------------ 实例
    fn emit(&mut self, i: Inst) {
        let sym = self.names[&i].clone();
        if self.log.is_some() { self.now = Some(i.clone()); }
        match i {
            Inst::Fn(f, s) => {
                let b = self.body(f);
                let sig = self.sig_of(f, &s);
                Fx::run(self, b, s, sym, sig, f, vec![]);
            }
            Inst::Closure(f, s, path) => {
                let mut b = self.body(f);
                for k in &path { let c = b.closures[*k].clone(); b = c; }
                let sig = Sig { params: b.sig.iter().map(|(m, t)| (*m, t.subst(&s))).collect(), ret: b.ret.subst(&s), track: false, env: true, origins: None };
                Fx::run(self, b, s, sym, sig, f, path);
            }
            Inst::Shim(f, s) => {
                let mut sig = self.sig_of(f, &s);
                sig.params.insert(0, (Mode::Ref, Ty::unit()));
                (sig.env, sig.track, sig.origins) = (true, false, None);
                let b = self.forward(f, &s, &sig, 1, None);
                // 转接函数没有对应的源码
                let dbg = self.dbg.take();
                Fx::run(self, Rc::new(b), vec![], sym, sig, f, vec![]);
                self.dbg = dbg;
            }
            Inst::DynShim(f, s, track, origins) => {
                let mut sig = self.sig_of(f, &s);
                (sig.env, sig.track, sig.origins) = (true, track, origins);
                let free = if sig.params[0].0 == Mode::Own && self.layout(sig.params[0].1).size > 0 { Some(sig.params[0].1) } else { None };
                let b = self.forward(f, &s, &sig, 0, free);
                // 转接函数没有对应的源码
                let dbg = self.dbg.take();
                Fx::run(self, Rc::new(b), vec![], sym, sig, f, vec![]);
                self.dbg = dbg;
            }
            Inst::Drop(t) => self.drop_glue(&sym, t),
            Inst::EnvDrop(t, once) => {
                let mut b = Bld::default();
                let TyKind::Tuple(ts) = t.kind() else { unreachable!() };
                let l = self.layout(t);
                if once {
                    let a = b.gep("%p", l.fields[0][ts.len() - 1]);
                    let v = b.val(&format!("load i8, ptr {a}, align 1"));
                    let c = b.val(&format!("icmp eq i8 {v}, 0"));
                    b.ins(&format!("br i1 {c}, label %own, label %mem"));
                    b.label("own");
                }
                for (i, x) in ts.iter().enumerate() { let a = b.gep("%p", l.fields[0][i]); self.drop_at(&mut b, *x, &a); }
                if once { b.ins("br label %mem"); b.label("mem"); }
                self.declare("free", "void @free(ptr)");
                b.ins("call void @free(ptr %p)");
                b.ins("ret void");
                let _ = writeln!(self.funcs, "define internal void {}(ptr %p) #0 {{\n{}{}}}\n", sym, b.head, b.out);
            }
            Inst::Const(c) => self.const_getter(&sym, c),
        }
    }
    /// 只转发一次调用的函数体；skip 是额外参数的个数
    fn forward(&mut self, f: FnId, s: &[Ty], sig: &Sig, skip: usize, free: Option<Ty>) -> Body {
        let d = self.p.func(f);
        let span = d.decl.span;
        let local = |ty: Ty| Local { ty, name: None, span, alias: false, mutable: false, scope: span };
        let mut locals = vec![local(sig.ret)];
        for (m, t) in &sig.params { locals.push(local(match m { Mode::Own => *t, m => Ty::mk_ref(*m == Mode::Mut, *t) })); }
        let n = locals.len() as L;
        let args = (1 + skip as L..n).map(|l| { let p = Place::local(l); if self.p.is_plain(locals[l as usize].ty, &[]) { Operand::Copy(p) } else { Operand::Move(p) } }).collect();
        let mut st = vec![];
        if let Some(t) = free {
            locals.push(local(Ty::ptr(t)));
            st.push(St { kind: SK::Call(Place::local(n), FnRef::Fn(self.p.lang_fn("addr_of"), vec![t]), vec![Operand::Ref(true, Place::local(1))]), span });
        }
        st.push(St { kind: SK::Call(Place::local(0), FnRef::Fn(f, s.to_vec()), args), span });
        if let Some(t) = free {
            locals.push(local(Ty::unit()));
            st.push(St { kind: SK::Call(Place::local(n + 1), FnRef::Fn(self.p.lang_fn("dealloc"), vec![t]), vec![Operand::Copy(Place::local(n))]), span });
        }
        let term = if sig.ret.is_never() { Term::Unreachable } else { Term::Return };
        Body { f, kind: BodyKind::Closure, name: d.name.to_string(), span, locals, params: (1..n).collect(), sig: sig.params.clone(), ret: sig.ret, blocks: vec![BB { st, term, span }], closures: vec![], env: Rc::new(vec![]), track_caller: sig.track, captures: vec![], once: false, could_own: false }
    }
    fn const_getter(&mut self, sym: &str, c: ConstId) {
        let d = &self.p.consts[c.i()];
        let (t, f) = (d.ty, d.func);
        let l = self.layout(t);
        let g = format!("@\"data.{}", &sym[2..]);
        let o = format!("@\"once.{}", &sym[2..]);
        let _ = writeln!(self.globals, "{} = internal global [{} x i8] zeroinitializer, align {}\n{} = internal global i32 0", g, l.size.max(1), l.align.max(8), o);
        self.declare("rt_once_begin", "i32 @rt_once_begin(ptr)");
        self.declare("rt_once_end", "void @rt_once_end(ptr)");
        let init = self.sym(Inst::Fn(f, vec![]));
        let abi = self.abi(&self.sig_of(f, &[]));
        let mut b = Bld::default();
        let s = b.val(&format!("load atomic i32, ptr {} acquire, align 4", o));
        let r = b.val(&format!("icmp eq i32 {}, 2", s));
        b.ins(&format!("br i1 {}, label %ok, label %init", r));
        b.label("init");
        let s = b.val(&format!("call i32 @rt_once_begin(ptr {})", o));
        let r = b.val(&format!("icmp ne i32 {}, 0", s));
        b.ins(&format!("br i1 {}, label %run, label %ok", r));
        b.label("run");
        match &abi.ret {
            Ret::Mem => b.ins(&format!("call void {}(ptr {})", init, g)),
            Ret::Void => b.ins(&format!("call void {}()", init)),
            Ret::Val(v) => {
                let r = b.val(&format!("call {} {}()", Cg::ret_ty(&abi.ret), init));
                for (i, (o, s)) in v.iter().enumerate() { let x = if v.len() == 1 { r.clone() } else { b.val(&format!("extractvalue {} {}, {}", Cg::ret_ty(&abi.ret), r, i)) }; let a = b.gep(&g, *o); b.store(*s, &x, &a); }
            }
        }
        b.ins(&format!("call void @rt_once_end(ptr {})", o));
        b.ins("br label %ok");
        b.label("ok");
        b.ins(&format!("ret ptr {}", g));
        let _ = writeln!(self.funcs, "define internal ptr {}() #0 {{\n{}}}\n", sym, b.out);
    }

    // ------------------------------------------------------------ 析构
    /// 析构 addr 处的 t 类型值
    pub fn drop_at(&mut self, b: &mut Bld, t: Ty, addr: &str) {
        if !self.p.needs_drop(t) { return; }
        let s = self.sym(Inst::Drop(t));
        b.ins(&format!("call void {}(ptr {})", s, addr));
    }
    fn drop_glue(&mut self, sym: &str, t: Ty) {
        let mut b = Bld::default();
        let l = self.layout(t);
        match t.kind() {
            TyKind::Fn(..) => {
                let e = b.gep("%p", 8);
                let env = b.load(Sc::P, &e);
                let d = b.gep("%p", 16);
                let d = b.load(Sc::P, &d);
                let c = b.val(&format!("icmp eq ptr {}, null", d));
                b.ins(&format!("br i1 {}, label %end, label %go", c));
                b.label("go");
                b.ins(&format!("call void {}(ptr {})", d, env));
                b.ins("br label %end");
                b.label("end");
            }
            TyKind::Dyn(..) => {
                self.declare("free", "void @free(ptr)");
                let data = b.load(Sc::P, "%p");
                let v = b.gep("%p", 8);
                let v = b.load(Sc::P, &v);
                let d = b.load(Sc::P, &v);
                let c = b.val(&format!("icmp eq ptr {}, null", d));
                b.ins(&format!("br i1 {}, label %mem, label %go", c));
                b.label("go");
                b.ins(&format!("call void {}(ptr {})", d, data));
                b.ins("br label %mem");
                b.label("mem");
                let s = b.gep(&v, 8);
                let s = b.load(Sc::I64, &s);
                let c = b.val(&format!("icmp eq i64 {}, 0", s));
                b.ins(&format!("br i1 {}, label %end, label %free", c));
                b.label("free");
                b.ins(&format!("call void @free(ptr {})", data));
                b.ins("br label %end");
                b.label("end");
            }
            TyKind::Adt(a, _) => {
                let d = self.p.adt(*a);
                if d.has_drop {
                    let m = self.p.tr(self.p.lang_trait("Drop")).methods[0];
                    if let Target::Fn(f, s) = self.resolve(m, &[t]) { let s = self.sym(Inst::Fn(f, s)); b.ins(&format!("call void {}(ptr %p)", s)); }
                }
                let need: Vec<usize> = (0..d.variants.len()).filter(|v| self.p.field_tys(t, *v as u32).iter().any(|f| self.p.needs_drop(*f))).collect();
                let fields = |c: &mut Self, b: &mut Bld, v: usize| for (i, f) in c.p.field_tys(t, v as u32).into_iter().enumerate() { if c.p.needs_drop(f) { let a = b.gep("%p", l.fields[v][i]); c.drop_at(b, f, &a); } };
                if !need.is_empty() {
                    if let Tag::None = l.tag { fields(self, &mut b, 0); }
                    else {
                        let v = b.disc(&l, "%p");
                        b.ins(&format!("switch i64 {}, label %end [ {} ]", v, need.iter().map(|v| format!("i64 {}, label %v{}", v, v)).collect::<Vec<_>>().join(" ")));
                        for v in need { b.label(&format!("v{}", v)); fields(self, &mut b, v); b.ins("br label %end"); }
                        b.label("end");
                    }
                }
            }
            TyKind::Tuple(ts) => for (i, x) in ts.iter().enumerate() { if self.p.needs_drop(*x) { let a = b.gep("%p", l.fields[0][i]); self.drop_at(&mut b, *x, &a); } },
            _ => {}
        }
        b.ins("ret void");
        let _ = writeln!(self.funcs, "define internal void {}(ptr noundef align {} dereferenceable({}) %p) #0 {{\nentry:\n{}{}}}\n", sym, l.align, l.size.max(1), b.head, b.out);
    }

    // ------------------------------------------------------------ 程序入口
    /// 调用一个入口函数；它返回 `T!` 时，失败会打印错误并以状态 1 退出
    fn entry_block(&mut self, f: FnId, locals: &mut Vec<Local>, blocks: &mut Vec<BB>, end: B) -> B {
        let span = self.p.func(f).decl.span;
        let mut local = |ty: Ty| { locals.push(Local { ty, name: None, span, alias: false, mutable: false, scope: span }); locals.len() as L - 1 };
        let ret = self.p.func(f).ret;
        let r = local(ret);
        let call = St { kind: SK::Call(Place::local(r), FnRef::Fn(f, vec![]), vec![]), span };
        let b = blocks.len() as B;
        if let Some((_, e)) = self.p.as_result(ret) {
            let (d, u) = (local(Ty::int()), local(Ty::never()));
            blocks.push(BB { st: vec![call, St { kind: SK::Assign(Place::local(d), Rv::Disc(Place::local(r))), span }], term: Term::Switch(Operand::Copy(Place::local(d)), vec![(1, b + 1)], end), span });
            blocks.push(BB { st: vec![St { kind: SK::Call(Place::local(u), FnRef::Fn(self.p.lang_fn("main_failed"), vec![e]), vec![Operand::Move(Place::local(r).variant(1, 0))]), span }], term: Term::Unreachable, span });
        } else { blocks.push(BB { st: vec![call], term: Term::Goto(end), span }); }
        b
    }
    fn entry(&mut self) {
        let span = self.p.main.map_or(Span::default(), |f| self.p.func(f).decl.span);
        let mut locals = vec![Local { ty: Ty::unit(), name: None, span, alias: false, mutable: false, scope: span }];
        let mut blocks = vec![BB { st: vec![], term: Term::Goto(1), span }, BB { st: vec![], term: Term::Return, span }];
        if self.opts.test {
            // 每个测试在单独的进程里运行：由运行时给出要运行的序号
            locals.push(Local { ty: Ty::int(), ..locals[0].clone() });
            blocks[0].st.push(St { kind: SK::Call(Place::local(1), FnRef::Fn(self.p.lang_fn("rt_test_index"), vec![]), vec![]), span });
            let mut cases = vec![];
            for (i, (f, _)) in self.p.tests.clone().into_iter().enumerate() { let b = self.entry_block(f, &mut locals, &mut blocks, 1); cases.push((i as i128, b)); }
            blocks[0].term = Term::Switch(Operand::Copy(Place::local(1)), cases, 1);
        } else if let Some(f) = self.p.main { let b = self.entry_block(f, &mut locals, &mut blocks, 1); blocks[0].term = Term::Goto(b); }
        let f = self.p.main.or(self.p.tests.first().map(|t| t.0)).unwrap_or(FnId(0));
        let b = Body { f, kind: BodyKind::Fn, name: "heng_main".into(), span, locals, params: vec![], sig: vec![], ret: Ty::unit(), blocks, closures: vec![], env: Rc::new(vec![]), track_caller: false, captures: vec![], once: false, could_own: false };
        let d = self.dbg.take();
        Fx::run(self, Rc::new(b), vec![], "@heng_main".into(), Sig { params: vec![], ret: Ty::unit(), track: false, env: false, origins: None }, f, vec![]);
        self.dbg = d;
        self.declare("rt_start", "void @rt_start(i32, ptr)");
        self.declare("rt_finish", "void @rt_finish()");
        self.funcs.push_str("define i32 @main(i32 %argc, ptr %argv) #0 {\n  call void @rt_start(i32 %argc, ptr %argv)\n  call void @heng_main()\n  call void @rt_finish()\n  ret i32 0\n}\n\n");
    }
}

/// dyn Trait 可以调用的方法，顺序固定（先父 trait）
pub fn dyn_methods(p: &Program, t: TraitId, me: Ty, args: &[Ty]) -> Vec<(FnId, Vec<Ty>)> {
    fn go(p: &Program, b: TraitRef, seen: &mut Vec<TraitRef>, out: &mut Vec<(FnId, Vec<Ty>)>) {
        if seen.contains(&b) { return; }
        seen.push(b.clone());
        for s in &p.tr(b.id).supers { go(p, s.subst(&b.args), seen, out); }
        for m in &p.tr(b.id).methods { let d = p.func(*m); if d.has_self && d.generics.len() == d.parent_count { out.push((*m, b.args.clone())); } }
    }
    let mut out = vec![];
    go(p, TraitRef { id: t, args: std::iter::once(me).chain(args.iter().copied()).collect() }, &mut vec![], &mut out);
    out
}
