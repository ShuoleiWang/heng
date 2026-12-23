//! 借用检查。
//!
//! 每个局部变量在每个程序点带着两组"借款"：它自己的借用指向哪里（addr），以及它所指内容里又藏着
//! 哪些借用（inner）。借款沿赋值与调用流动；只要持有某笔借款的变量以后还会用到，被借的位置就不能
//! 被修改、移走或释放。
//!
//! 参数带进来的借用也用借款表示（`Origin`、`Carried`），用来检查函数体没有让它们流到签名看不出的地方。
//! 调用时借用怎么流动只看签名，见 `flow.rs`。
use super::drops::{Bits, Moves, State as Init};
use super::flow::Flow;
use super::*;
use crate::sema::infer::Infer;
use crate::sema::shape::{bit, Hold};
use crate::tr;
use std::cell::{Cell, RefCell};

#[derive(Clone, Copy, PartialEq, Debug)]
enum LK {
    Real,
    /// 参数 j 本身
    Origin(usize),
    /// 参数 j 的内容里带着的
    Carried(usize),
    /// 下面三种只是记号：值里有本函数写的第 c 个闭包、有来历不明的闭包、是全局常量
    Closure(usize),
    AnyFn,
    Global(ConstId),
}
struct Loan { place: Place, mutable: bool, span: Span, kind: LK }
#[derive(Clone, Copy, PartialEq, Debug)]
enum Acc { Read, Borrow(bool), Write, Move, Drop, Dead }

type Sets = (Bits, Bits);
#[derive(Clone, PartialEq)]
struct St2 {
    addr: Vec<Bits>,
    inner: Vec<Bits>,
    /// 已经放进 `Cell`、`Mutex` 之类地方的：同一处可能有许多入口，从哪个都能取出来
    pool: Bits,
}

/// 从闭包的内容看出来的，比它的类型更准确
#[derive(Clone, Copy, Default)]
pub struct Info {
    /// 返回的借用指向它自己的参数，或者它自己拥有的值
    pub lends: bool,
    /// 返回了捕获的借用
    pub gives: bool,
    /// 往参数里存了借用
    pub stores: bool,
    /// 往捕获的 `Cell`、`Mutex` 里放了泛型参数的值
    pub hides: bool,
    /// 把泛型参数的值装进了 `dyn` 或闭包
    pub packs: bool,
}
/// 参数的内容
struct Par {
    /// 里面可能有哪些泛型参数的值
    gens: u64,
    /// 能从里面得到借用、闭包、可变的借用
    refs: bool,
    fns: bool,
    muts: bool,
    /// 其中有从泛型参数的值里得到的可变借用：类型看不出它指向什么
    masked: bool,
    /// 里面有泛型参数的值，而闭包或特征的方法能把写明的借用装进去
    deep: bool,
    /// 里面有能装进 `dyn` 或闭包、又可能带着借用的
    loose: bool,
    /// 函数能经由它往调用者的变量里存东西
    sink: bool,
}

struct Ck<'a> {
    p: &'a Program,
    b: &'a Body,
    m: Moves,
    loans: Vec<Loan>,
    ids: Map<(B, usize, usize), usize>,
    /// 每个局部变量的借款在第几行；后面接着各参数"所指的、属于调用者的内容"
    row: Vec<Option<usize>>,
    infos: Vec<Info>,
    closure_of: Map<L, Option<usize>>,
    quiet: Vec<bool>,
    /// 存着普通函数（没有捕获）的临时值
    plain_fns: Map<L, FnId>,
    preds: Vec<Vec<B>>,
    fl: Rc<Flow>,
    /// 实现特征的方法还要服从特征里的签名
    tr: Option<Rc<Flow>>,
    par: Vec<Par>,
    marks: Map<ConstId, usize>,
    any: usize,
    report: bool,
    /// 结果已经稳定，正在走最后一遍
    last: Cell<bool>,
    now: Cell<Span>,
    said: RefCell<Set<(usize, u32)>>,
    info: Cell<Info>,
    /// 这些参数里泛型部分的内容在函数里被装进了 `dyn` 或闭包，之后从类型看不出来
    packed: Cell<u64>,
}

fn derefs(p: &Place) -> usize { p.proj.iter().filter(|x| **x == Proj::Deref).count() }

/// 检查一个函数体（以及其中的闭包）；report=false 时只计算闭包信息
pub fn check(p: &Program, b: &Body, report: bool) -> Info {
    let infos: Vec<Info> = b.closures.iter().map(|c| check(p, c, report)).collect();
    let packed = Cell::new(if infos.iter().any(|i| i.packs) { !0 } else { 0 });
    let m = Moves::new(p, b);
    let mut preds = vec![vec![]; b.blocks.len()];
    for i in &m.order { for s in succs(&b.blocks[*i as usize].term) { preds[s as usize].push(*i); } }
    let d = p.func(b.f);
    let fl = p.flow_of(b.f);
    let closure = b.kind == BodyKind::Closure;
    let tr = match d.container { Container::Impl(i) if !closure => p.imp(i).trait_ref.as_ref().and_then(|t| p.tr(t.id).methods.iter().find(|m| p.func(**m).name == d.name)).map(|m| p.flow_of(*m)), _ => None };
    let l = &fl.links;
    let par: Vec<Par> = b.sig.iter().enumerate().map(|(j, (mode, t))| {
        let h = p.look(*t).open;
        let gens = l.spread((h.gens | h.calls) & !l.free);
        let masked = gens & l.yields_mut != 0;
        let muts = h.muts || h.call_refs || h.dyns || masked;
        let deep = gens & (l.accepts | l.accepts_fns) != 0;
        let refs = h.refs || h.call_refs || h.dyns || gens & l.yields != 0;
        Par { gens, refs, fns: h.fns || refs, muts, masked, deep, loose: gens != 0 || h.fns || h.views, sink: *mode == Mode::Mut && !(closure && j == 0) || *mode != Mode::Ref && (muts || deep) }
    }).collect();
    let mut n = 0;
    let mut one = |yes: bool| yes.then(|| { n += 1; n - 1 });
    let holds = |t: Ty| { let h = p.look(t).all(); h.explicit() || (h.gens | h.calls) & !l.free != 0 };
    let row: Vec<Option<usize>> = b.locals.iter().map(|l| holds(l.ty)).chain(b.sig.iter().zip(&par).map(|(s, q)| q.sink && holds(s.1))).map(|y| one(y)).collect();
    let c = Ck { p, b, m, loans: vec![], ids: Map::default(), row, infos, closure_of: Map::default(), quiet: vec![], plain_fns: Map::default(), preds, fl: fl.clone(), tr, par, marks: Map::default(), any: 0, report,
        last: Cell::new(false), now: Cell::new(b.span), said: Default::default(), info: Default::default(), packed };
    if report { c.caged(); c.moves(); if d.kind == FnKind::Const && !closure && p.look(b.ret).all().fns { c.const_fns(b); } }
    c.run(n)
}

impl<'a> Ck<'a> {
    fn pty(&self, p: &Place) -> Ty { self.b.place_ty(self.p, p) }
    fn implements(&self, t: &str, ty: Ty) -> bool { Infer::new(self.p, (*self.b.env).clone()).implements(t, ty) }
    fn closure(&self) -> bool { self.b.kind == BodyKind::Closure }

    // ------------------------------------------------------------ 位置的名字
    /// 用源码里的写法描述位置；临时值返回 None
    fn name(&self, pl: &Place) -> Option<String> {
        let l = &self.b.locals[pl.local as usize];
        let mut t = l.ty;
        let mut k = 0;
        let mut s;
        if self.b.kind == BodyKind::Closure && pl.local == self.b.params[0] {
            // 捕获的变量
            let Some(Proj::Field(i)) = pl.proj.get(1) else { return None };
            let (n, cap) = self.b.captures.get(*i as usize)?;
            s = n.to_string();
            k = if *cap == Cap::Ref && pl.proj.len() > 2 { 3 } else { 2 };
            t = proj_ty(self.p, t, &pl.proj[..k]);
        } else {
            s = l.name?.to_string();
            if l.alias && !pl.proj.is_empty() { k = 1; t = proj_ty(self.p, t, &pl.proj[..1]); }
        }
        let mut variant = 0;
        for x in &pl.proj[k..] {
            match x {
                Proj::Deref => if let TyKind::Ref(_, i) = t.kind() { t = *i; },
                Proj::Variant(v) => { variant = *v; continue; }
                Proj::Field(i) => {
                    match t.kind() {
                        // 枚举载荷用不出名字：停在外层
                        TyKind::Adt(a, _) if self.p.adt(*a).is_enum => return Some(s),
                        TyKind::Adt(a, _) => { s.push('.'); s.push_str(&self.p.adt(*a).variants[0].fields.get(*i as usize)?.name); }
                        _ => { s.push('.'); s.push_str(&i.to_string()); }
                    }
                    t = *self.p.field_tys(t, variant).get(*i as usize)?;
                }
            }
            variant = 0;
        }
        Some(s)
    }
    fn say(&self, pl: &Place, sp: Span) -> String {
        if let Some(n) = self.name(pl) { return format!("`{}`", n); }
        let s = self.p.sm.snippet(if pl.span.hi > 0 { pl.span } else { sp });
        if s.is_empty() || s.len() > 40 || s.contains('\n') { tr!("this value", "这个值") } else { format!("`{}`", s) }
    }
    fn at(&self, pl: &Place, sp: Span) -> Span { if pl.span.hi > pl.span.lo { pl.span } else { sp } }

    // ------------------------------------------------------------ 移动
    fn accesses(&self, k: &SK) -> Vec<(Acc, Place)> {
        let mut v = vec![];
        if let SK::Call(_, FnRef::Value(p), _) = k { v.push((Acc::Borrow(false), p.clone())); }
        for o in k.operands() { match o { Operand::Copy(p) => v.push((Acc::Read, p.clone())), Operand::Move(p) => v.push((Acc::Move, p.clone())), Operand::Ref(m, p) => v.push((Acc::Borrow(*m), p.clone())), Operand::Const(_) => {} } }
        match k {
            SK::Assign(_, Rv::Disc(p)) => v.push((Acc::Read, p.clone())),
            SK::Assign(_, Rv::Closure(_, Some(e), own)) => v.push((if *own { Acc::Move } else { Acc::Borrow(false) }, Place::local(*e))),
            _ => {}
        }
        if let Some(d) = k.dest() { v.push((Acc::Write, d.clone())); }
        v
    }
    fn gone(&self, s: &Init, pl: &Place, whole: bool) -> bool {
        let Some((n, exact)) = self.m.find(pl) else { return false };
        // 自己或任何一级外层已经整个移走
        let mut k = Some(n);
        while let Some(i) = k { if s.gone.get(i) && (i != n || exact || self.m.nodes[i].kids.is_empty() || self.uniform(s, i)) { return true; } k = self.m.nodes[i].parent; }
        let mut r = false;
        if exact && whole { self.m.subtree(n, &mut |i| r |= s.gone.get(i)); }
        r
    }
    fn uniform(&self, s: &Init, n: usize) -> bool { s.gone.get(n) }
    fn moves(&self) {
        for bb in &self.m.order {
            let Some(mut s) = self.m.entry[*bb as usize].clone() else { continue };
            let k = &self.b.blocks[*bb as usize];
            for (i, st) in k.st.iter().enumerate() {
                // 同一条语句里交出去两次：`(s, s)`、`f(p, p.name)`
                let mut given: Vec<Place> = vec![];
                for (a, pl) in self.accesses(&st.kind) {
                    if a == Acc::Move {
                        if let Some(q) = given.iter().find(|q| Self::overlap(q, &pl)) { self.err_twice(q, &pl, st.span); }
                        given.push(pl.clone());
                    }
                    if matches!(a, Acc::Write | Acc::Borrow(true)) && self.through_shared(&pl) { self.err_shared(&pl, st.span); }
                    if a == Acc::Write {
                        // 给已移走的结构体的字段赋值
                        if pl.proj.is_empty() || pl.has_deref() { continue; }
                        if let Some((n, exact)) = self.m.find(&pl) { let up = if exact { self.m.nodes[n].parent } else { Some(n) }; if up.map_or(false, |u| s.gone.get(u)) { self.err_moved(*bb, i, &pl, st.span); } }
                        continue;
                    }
                    if self.gone(&s, &pl, true) { self.err_moved(*bb, i, &pl, st.span); }
                    if a == Acc::Move && !pl.proj.is_empty() { self.err_partial(&pl, st.span, matches!(&st.kind, SK::Assign(_, Rv::Agg(Agg::Tuple, _)))); }
                }
                self.m.apply(&mut s, &st.kind);
            }
            if let Term::If(Operand::Copy(pl) | Operand::Move(pl), ..) | Term::Switch(Operand::Copy(pl) | Operand::Move(pl), ..) = &k.term { if self.gone(&s, pl, true) { self.err_moved(*bb, k.st.len(), pl, k.span); } }
        }
    }
    /// 位置要经过只读借用才能到达
    fn through_shared(&self, pl: &Place) -> bool {
        pl.proj.iter().enumerate().any(|(k, x)| *x == Proj::Deref && matches!(proj_ty(self.p, self.b.locals[pl.local as usize].ty, &pl.proj[..k]).kind(), TyKind::Ref(false, _)))
    }
    fn err_shared(&self, pl: &Place, sp: Span) {
        let n = self.say(pl, sp);
        self.p.err(Diag::error("E0410", self.at(pl, sp), tr!("cannot modify {n}: it is only borrowed for reading", "不能修改 {n}：它只是借来看的")));
    }
    fn overlap(a: &Place, b: &Place) -> bool { a.local == b.local && a.proj.iter().zip(&b.proj).all(|(x, y)| x == y) }
    fn err_moved(&self, bb: B, i: usize, pl: &Place, sp: Span) {
        let at = self.at(pl, sp);
        let n = self.say(pl, sp);
        let mut d = Diag::error("E0400", at, tr!("{n} was given away and can no longer be used", "{n} 已经被拿走，不能再使用")).here(tr!("used here after the move", "拿走之后又在这里使用"));
        if let Some((from, q, again)) = self.find_move(bb, i, pl) {
            let part = q.proj.len() > pl.proj.len();
            let qn = self.say(&q, from);
            let l = match (again, part) {
                (true, _) => tr!("given away here, in the previous iteration of the loop", "在上一轮循环里，从这里被拿走"),
                (_, true) => tr!("{qn} was given away here", "{qn} 在这里被拿走"),
                _ => tr!("given away here", "在这里被拿走"),
            };
            if from == at { d.label = l; } else { d = d.label(from, l); }
            if self.implements("Copy", self.pty(&q)) && q.span.hi > q.span.lo { d = d.maybe(tr!("give away a copy instead: `.copy()`", "改为交出一份拷贝：`.copy()`"), q.span.end(), ".copy()"); }
        }
        self.p.err(d);
    }
    fn err_twice(&self, first: &Place, pl: &Place, sp: Span) {
        let (at, from, n) = (self.at(pl, sp), self.at(first, sp), self.say(pl, sp));
        let mut d = Diag::error("E0400", at, tr!("{n} is given away twice", "{n} 被交出去了两次")).here(tr!("given away again here", "这里又交出一次"));
        if from != at { d = d.label(from, tr!("already given away here", "这里已经交出去了")); }
        if self.implements("Copy", self.pty(first)) && first.span.hi > first.span.lo { d = d.maybe(tr!("give away a copy the first time: `.copy()`", "先交出一份拷贝：`.copy()`"), first.span.end(), ".copy()"); }
        self.p.err(d);
    }
    /// 反向寻找造成移动的语句
    fn find_move(&self, bb: B, i: usize, pl: &Place) -> Option<(Span, Place, bool)> {
        let mut seen = Set::default();
        let mut q = std::collections::VecDeque::from([(bb, i, false)]);
        while let Some((b, end, looped)) = q.pop_front() {
            for k in (0..end).rev() {
                let st = &self.b.blocks[b as usize].st[k];
                for (a, x) in self.accesses(&st.kind) { if a == Acc::Move && Self::overlap(&x, pl) { return Some((self.at(&x, st.span), x, looped && (b, k) >= (bb, i) && b == bb)); } }
            }
            for x in &self.preds[b as usize] { if seen.insert(*x) { q.push_back((*x, self.b.blocks[*x as usize].st.len(), true)); } }
        }
        None
    }
    fn err_partial(&self, pl: &Place, sp: Span, tuple: bool) {
        let at = self.at(pl, sp);
        let n = self.say(pl, sp);
        let t = self.pty(pl);
        let copy = self.implements("Copy", t);
        if pl.has_deref() {
            // `names.iter().map(User)`：参数是编译器补的，按函数名来解释
            if self.b.locals[pl.local as usize].name.map_or(false, |n| n.as_str().starts_with('·')) {
                let f = self.p.sm.snippet(at).to_string();
                let c = if copy { ".copy()" } else { "" };
                let mut d = Diag::error("E0401", at, tr!("`{f}` wants to own its argument, but here it is only lent", "`{f}` 要拿走实参，而这里只是借给它看"));
                if copy { d = d.maybe(tr!("give it a copy: `x => {f}(x{c})`", "给它一份拷贝：`x => {f}(x{c})`"), at, format!("x => {f}(x{c})")); }
                self.p.err(d.help(tr!("or hand the elements over: `.into_iter()` instead of `.iter()`", "或者把元素交给它：用 `.into_iter()` 代替 `.iter()`")));
                return;
            }
            let env = self.b.kind == BodyKind::Closure && pl.local == self.b.params[0];
            let mut d = Diag::error("E0401", at, if env { tr!("cannot give away {n}: this closure only borrows what it captures", "不能拿走 {n}：闭包只是看着它捕获的变量") } else { tr!("cannot take {n}: it is only borrowed", "不能拿走 {n}：它是借来的") });
            if env && self.b.could_own { let s = self.b.span.start(); d = d.maybe(tr!("let the closure take what it captures: write `own` in front of it", "让闭包把捕获的值带走：在它前面写 `own`"), s, "own "); }
            else if env { d = d.note(tr!("a closure may be called many times, so it cannot give a captured value away", "闭包可能被调用多次，所以不能把捕获的值交出去")); }
            if copy { d = d.maybe(tr!("make a copy: `.copy()`", "复制一份：`.copy()`"), at.end(), ".copy()"); }
            else if let TyKind::Ref(true, _) = t.kind() { d = d.help(tr!("lend it instead: `mut x`", "改为借出它：`mut x`")); }
            // `mut self` 的字段：可以换上新值再拿走旧值
            if !env && pl.proj.len() > 1 && (0..pl.proj.len()).all(|k| pl.proj[k] != Proj::Deref || matches!(proj_ty(self.p, self.b.locals[pl.local as usize].ty, &pl.proj[..k]).kind(), TyKind::Ref(true, _))) {
                let x = self.p.sm.snippet(at);
                d = d.help(tr!("or take it and leave a new value behind: `replace(mut {x}, …)`", "或者换上新值、拿走旧值：`replace(mut {x}, 新值)`"));
            }
            // `var cur = head`：多半只是想指着它
            let before = &self.p.sm.files[at.file as usize].text[..at.lo as usize];
            let line = before[before.rfind('\n').map_or(0, |i| i + 1)..].trim_start();
            if let Some(x) = line.strip_prefix("var ").and_then(|l| l.trim_end().strip_suffix('=')).map(str::trim).filter(|x| x.chars().all(|c| c.is_alphanumeric() || c == '_')) {
                d = d.maybe(tr!("or just point at it: `var {x} = ref …`", "或者只是指着它：`var {x} = ref …`"), at.start(), "ref ");
            }
            // `xs.sort_by((w, n) => (-n, w))`：放进元组的可以只是借用
            if tuple && !matches!(t.kind(), TyKind::Ref(..)) { let x = self.p.sm.snippet(at); d = d.maybe(tr!("or put only a borrow in the tuple: `ref {x}`", "或者元组里只放它的借用：`ref {x}`"), at.start(), "ref "); }
            let l = &self.b.locals[pl.local as usize];
            if let (true, Some(x), true) = (self.b.params.contains(&pl.local), l.name, l.alias) { d = d.help(tr!("or take ownership of the parameter: `own {x}`", "或者让参数拿走所有权：`own {x}`")); }
            else if let (false, Some(_), true) = (env, l.name, l.alias) { d = d.help(tr!("to take the contents apart, say so where the name is bound: `if let … = own x`, `match own x`, `for … in own xs`", "想把内容拿走，请在引入这个名字的地方写 `own`：`if let … = own x`、`match own x`、`for … in own xs`")); }
            self.p.err(d);
            return;
        }
        for k in 0..pl.proj.len() {
            if let TyKind::Adt(a, _) = proj_ty(self.p, self.b.locals[pl.local as usize].ty, &pl.proj[..k]).kind() {
                if self.p.adt(*a).has_drop {
                    let an = self.p.adt(*a).name;
                    let mut d = Diag::error("E0405", at, tr!("cannot take {n} out of `{an}`, because `{an}` implements `Drop`", "不能把 {n} 从 `{an}` 里单独拿走，因为 `{an}` 实现了 `Drop`"))
                        .note(tr!("`drop` needs the complete value", "`drop` 需要完整的值"));
                    if copy { d = d.maybe(tr!("make a copy: `.copy()`", "复制一份：`.copy()`"), at.end(), ".copy()"); }
                    self.p.err(d);
                    return;
                }
            }
        }
    }

    // ------------------------------------------------------------ 借款的流动
    fn none(&self) -> Bits { Bits::new(self.loans.len()) }
    /// 类型的值里可能带着什么（保证不带借用的泛型参数不算）
    fn hold(&self, t: Ty) -> Hold { let mut h = self.p.look(t).all(); let f = self.fl.links.free; h.gens &= !f; h.calls &= !f; h }
    fn holds(&self, t: Ty) -> bool { let h = self.hold(t); h.explicit() || h.gens | h.calls != 0 }
    /// t 里有泛型参数的值，来历不明的闭包能把（写明的借用，闭包）装进去
    fn deep(&self, t: Ty) -> (bool, bool) { let (h, l) = (self.hold(t), &self.fl.links); let g = h.gens | h.calls; (g & l.accepts != 0, g & l.accepts_fns != 0) }
    fn hidden(&self, t: Ty) -> bool { let h = self.p.look(t).closed; h.explicit() || (h.gens | h.calls) & !self.fl.links.free != 0 }
    fn sets(&self, s: &St2, l: L) -> Sets {
        let Some(r) = self.row[l as usize] else { return (self.none(), self.none()) };
        let mut i = s.inner[r].clone();
        if self.hidden(self.b.locals[l as usize].ty) { i.union(&s.pool); }
        (s.addr[r].clone(), i)
    }
    fn lent_ty(&self, l: &Loan) -> Ty { match l.kind { LK::Origin(j) => self.b.sig[j].1, _ => self.pty(&l.place) } }
    /// 类型是 t 的值里可能留着 v 中的哪些
    fn fit(&self, t: Ty, v: Bits) -> Bits { self.fit_as(t, self.p.look(t).open.views, v) }
    /// 同上，这个值在借用后面。`ref dyn` 后面可能是任何东西
    fn fit_behind(&self, m: bool, t: Ty, v: Bits) -> Bits { self.fit_as(t, !m && matches!(t.kind(), TyKind::Dyn(..)) || self.p.look(t).open.views, v) }
    /// `lent`：里面有只读地借来的 `dyn`。自己拥有的 `dyn` 不带借用，放进去的时候检查过
    fn fit_as(&self, t: Ty, lent: bool, mut v: Bits) -> Bits {
        if v.is_empty() { return v; }
        let h = self.hold(t);
        let (deep, deep_fns) = self.deep(t);
        let vague = h.fns || lent || deep_fns;
        let to = if vague || !h.refs { None } else { self.p.targets(t) };
        for i in v.iter().collect::<Vec<_>>() {
            let l = &self.loans[i];
            let keep = match l.kind {
                LK::Closure(_) | LK::AnyFn => vague,
                LK::Global(_) => true,
                // 调用者带进来的可以放进 `dyn`，由调用者检查；之后去了哪里，仍要和签名对照
                LK::Carried(j) => h.fns || h.dyns || self.par[j].gens & (h.gens | h.calls) != 0 || (h.refs || deep) && self.par[j].refs || deep_fns && self.par[j].fns || (h.gens | h.calls) & self.fl.links.wraps != 0 && self.par[j].loose,
                // 只有泛型参数的值：借用只可能是调用者带进来的
                LK::Real | LK::Origin(_) => vague || deep || h.refs && to.as_ref().map_or(true, |v| v.iter().any(|x| self.p.owns(self.lent_ty(l), *x))),
            };
            if !keep { v.set(i, false); }
        }
        v
    }
    /// 指向 x 的借用本身可能是哪些
    fn fit_ref(&self, m: bool, x: Ty, mut v: Bits) -> Bits {
        for i in v.iter().collect::<Vec<_>>() {
            let l = &self.loans[i];
            let keep = match l.kind {
                LK::Closure(_) | LK::AnyFn => false,
                LK::Global(_) => true,
                LK::Carried(j) => if m { self.par[j].muts } else { self.par[j].refs },
                LK::Real | LK::Origin(_) => self.p.owns(self.lent_ty(l), x),
            };
            if !keep { v.set(i, false); }
        }
        v
    }
    fn fit_both(&self, t: Ty, v: Sets) -> Sets { if let TyKind::Ref(m, x) = t.kind() { (self.fit_ref(*m, *x, v.0), self.fit_behind(*m, *x, v.1)) } else { (self.fit(t, v.0), self.fit(t, v.1)) } }
    /// 按值取出位置里的内容
    fn value_sets(&self, s: &St2, pl: &Place) -> Sets {
        let t = self.pty(pl);
        if !self.holds(t) { return (self.none(), self.none()); }
        let (a, i) = self.sets(s, pl.local);
        self.fit_both(t, if pl.has_deref() { (i.clone(), i) } else { (a, i) })
    }
    /// 借用一个位置
    fn ref_sets(&self, s: &St2, m: bool, pl: &Place, id: Option<usize>) -> Sets {
        let (a, i) = self.sets(s, pl.local);
        let t = self.pty(pl);
        let mut addr = match derefs(pl) { 0 => self.none(), 1 => self.fit_ref(m, t, a.clone()), _ => self.fit_ref(m, t, i.clone()) };
        if let Some(x) = id { addr.set(x, true); }
        let content = if !self.holds(t) { self.none() } else if pl.has_deref() { i } else { let mut u = a; u.union(&i); u };
        let lent = pl.proj.last() == Some(&Proj::Deref) && matches!(self.pty(&Place { proj: pl.proj[..pl.proj.len() - 1].to_vec(), ..pl.clone() }).kind(), TyKind::Ref(false, _));
        (addr, self.fit_behind(!lent, t, content))
    }
    fn op_sets(&self, s: &St2, o: &Operand, id: Option<usize>) -> Sets {
        match o { Operand::Copy(p) | Operand::Move(p) => self.value_sets(s, p), Operand::Ref(m, p) => self.ref_sets(s, *m, p, id), Operand::Const(_) => (self.none(), self.none()) }
    }
    /// `ref str` 转成 `ref dyn`：数据指针指向存放胖引用的那个局部变量，而不是文本本身
    fn cast_operand(&self, r: &Rv) -> Operand {
        let Rv::Cast(k, o, _) = r else { unreachable!() };
        if let (CastKind::DynRef, Operand::Ref(m, pl)) = (k, o) {
            if pl.proj.last() == Some(&Proj::Deref) {
                let base = Place { proj: pl.proj[..pl.proj.len() - 1].to_vec(), ..pl.clone() };
                if let TyKind::Ref(false, t) = self.pty(&base).kind() { if self.p.is_str(*t) || self.p.is_list(*t) { return Operand::Ref(*m, base); } }
            }
        }
        o.clone()
    }
    /// 往一个位置里写入带着 v 的内容（h 是内容的种类）。经由可变借用写入时，它所指的变量也都带上 v
    fn write(&self, s: &mut St2, d: &Place, v: &Bits, h: Hold) { if !v.is_empty() { self.spill(s, d.local, derefs(d), v, h, &mut vec![]); } }
    fn spill(&self, s: &mut St2, l: L, depth: usize, v: &Bits, h: Hold, seen: &mut Vec<(L, usize)>) {
        let key = (l, depth.min(2));
        if seen.contains(&key) { return; }
        seen.push(key);
        let Some(r) = self.row[l as usize] else { return };
        let u = self.fit(self.b.locals[l as usize].ty, v.clone());
        // 自己拥有的内容：两层都可能；经由借用写入：只影响内容
        if depth == 0 && !matches!(self.b.locals[l as usize].ty.kind(), TyKind::Ref(..)) { s.addr[r].union(&u); }
        s.inner[r].union(&u);
        if depth == 0 { return; }
        let mut to = s.addr[r].clone();
        if depth > 1 { to.union(&s.inner[r]); }
        self.pour(s, &to, v, h, seen);
    }
    /// 往 `to` 这些可变借用所指的地方存入 v
    fn pour(&self, s: &mut St2, to: &Bits, v: &Bits, h: Hold, seen: &mut Vec<(L, usize)>) {
        for i in to.iter() {
            let l = &self.loans[i];
            match l.kind {
                LK::Real if l.mutable => {
                    let c = self.p.look(self.pty(&l.place)).closed;
                    if c.dyns || c.fns && h.fns || c.refs && h.refs || (c.gens | c.calls) & (h.gens | h.calls) != 0 {
                        let (mut a, b) = self.sets(s, l.place.local);
                        a.union(&b);
                        self.hide(s, v, h, &a, self.pty(&l.place));
                    }
                    self.spill(s, l.place.local, derefs(&l.place), v, h, seen);
                }
                LK::Origin(k) | LK::Carried(k) if self.par[k].sink => {
                    let mut v = if self.par[k].masked { v.clone() } else { self.fit(self.b.sig[k].1, v.clone()) };
                    if (h.dyns || h.call_refs && self.p.look(self.b.sig[k].1).closed.dyns) && self.packed.get() & bit(k as u32) != 0 { if let Some(x) = v.iter().find(|x| self.loans[*x].kind == LK::Carried(k)) { self.err_packed(x, k, true); } }
                    if let LK::Carried(_) = l.kind {
                        if !self.par[k].muts {
                            // 只有泛型参数的值：往它带着的可变借用后面存东西的，只能是调用者给的闭包或特征的方法，
                            // 泛型的内容由调用者检查，这里只看写明的借用
                            if !self.par[k].deep { continue; }
                            for x in v.iter().collect::<Vec<_>>() { if let LK::Carried(j) = self.loans[x].kind { if j == k || !self.par[j].fns { v.set(x, false); } } }
                        }
                        // 一个参数的内容存进它自己的可变借用所指的地方
                        if let Some(x) = v.iter().find(|x| self.loans[*x].kind == LK::Carried(k)) {
                            if self.closure() { self.note(|i| i.stores = true); } else if !self.allow(|f| f.self_behind(k)) { self.err_stored(x, k); }
                        }
                    }
                    if self.closure() && k == 0 { if let Some(x) = v.iter().find(|x| self.loan_moves(*x)) { self.err_captured(x); } v = self.none(); }
                    if let Some(r) = self.row[self.b.locals.len() + k] { s.inner[r].union(&v); }
                }
                _ => {}
            }
        }
    }
    fn loan_moves(&self, x: usize) -> bool { matches!(self.loans[x].kind, LK::Real | LK::Origin(_) | LK::Carried(_)) }
    /// 特征里的签名和自己的签名都允许
    fn allow(&self, f: impl Fn(&Flow) -> bool) -> bool { f(&self.fl) && self.tr.as_ref().map_or(true, |t| f(t)) }
    fn note(&self, f: impl Fn(&mut Info)) { let mut i = self.info.get(); f(&mut i); self.info.set(i); }
    /// v 被放进了以后看不见的地方：`Cell`、`Mutex`、通道、`dyn`。本函数里的借用不能放进去；
    /// 参数带来的，要从签名看得出来。`to` 是放进去的地方来自哪里，`t` 是它的类型
    fn hide(&self, s: &mut St2, v: &Bits, h: Hold, to: &Bits, t: Ty) {
        self.no_hiding(v.iter(), t);
        for x in v.iter() {
            let LK::Carried(j) = self.loans[x].kind else {
                if let LK::Closure(_) | LK::AnyFn = self.loans[x].kind { s.pool.set(x, true); }
                continue;
            };
            s.pool.set(x, true);
            // 闭包放进 `Cell` 只是挪了个地方，装进 `dyn` 才看不出来
            if h.fns && self.p.look(t).closed.dyns || h.views || h.gens | h.calls != 0 { self.pack(j); }
            for y in to.iter() {
                match self.loans[y].kind {
                    LK::Global(_) => self.err_hidden(x, Some(y), t),
                    // 闭包的类型看不出它捕获了什么。只有泛型参数的值时，外面的函数会当作都放进去了
                    LK::Origin(0) | LK::Carried(0) if self.closure() => if h.explicit() { if self.p.caged(t).is_none() { self.err_captured(x) } } else { self.note(|i| i.hides = true) },
                    LK::Origin(k) | LK::Carried(k) => {
                        if self.closure() { self.note(|i| i.stores = true); }
                        if j == k && (h.fns || h.dyns) && self.packed.get() & bit(k as u32) != 0 && self.hidden(t) { self.err_packed(x, k, h.dyns); continue; }
                        let ok = if j == k { self.tight(self.b.sig[k].1, h) } else if self.closure() { true } else { self.allow(|f| f.to_kept(j, k)) || self.shown(t, k) };
                        if !ok { self.err_hidden(x, Some(y), t); }
                    }
                    _ => {}
                }
            }
        }
    }
    /// t 里只有泛型参数的值：调用者看得到哪些参数直接放着它们，也知道交来的闭包会不会存东西，所以由调用者检查；
    /// k 只是一个会用到它们的闭包，不必再看
    fn shown(&self, t: Ty, k: usize) -> bool {
        let g = self.hold(t).gens;
        let own = |j: usize| self.p.look(self.b.sig[j].1).all().gens & g;
        !self.hidden(t) && own(k) == 0 && (0..self.b.sig.len()).fold(0, |m, j| m | own(j)) == g
    }
    /// 参数的内容放进它自己的 `Cell`：`self.now.set(self.first.copy())`。同一个泛型参数既直接放着又放在 `Cell` 里的类型，
    /// 构造时就不许带借用，所以没有问题
    fn tight(&self, t: Ty, h: Hold) -> bool {
        let s = self.p.look(t);
        let both = (s.open.gens | s.open.calls) & (s.closed.gens | s.closed.calls) != 0;
        !(h.fns && s.open.fns && (s.closed.fns || s.closed.dyns)) && (!both || matches!(t.kind(), TyKind::Adt(_, v) if v.iter().all(|x| matches!(x.kind(), TyKind::Param(..)) || !self.holds(*x))))
    }
    fn pack(&self, j: usize) { self.packed.set(self.packed.get() | bit(j as u32)); }
    fn assign(&self, s: &mut St2, d: &Place, v: Sets) {
        let t = self.pty(d);
        let v = self.fit_both(t, v);
        if d.proj.is_empty() {
            // 重新指向之后，经由旧指针借出的部分不再相关
            for i in 0..self.loans.len() { let q = &self.loans[i].place; if q.local == d.local && q.proj.first() == Some(&Proj::Deref) && self.loans[i].kind == LK::Real { for r in s.addr.iter_mut().chain(s.inner.iter_mut()) { r.set(i, false); } } }
            if let Some(r) = self.row[d.local as usize] { s.addr[r] = v.0; s.inner[r] = v.1; }
            return;
        }
        let mut u = v.0;
        u.union(&v.1);
        self.write(s, d, &u, self.hold(t));
    }
    /// 调用的各实参带来的借款：(address, carried)，按参数约定拆分
    fn call_sets(&self, s: &St2, at: (B, usize), f: &FnRef, args: &[Operand]) -> Vec<Sets> {
        let modes = self.modes(f);
        args.iter().enumerate().map(|(j, o)| {
            let (a, i) = self.op_sets(s, o, self.ids.get(&(at.0, at.1, j)).copied());
            if modes.get(j) == Some(&Mode::Own) { let mut u = a; u.union(&i); (self.none(), u) } else { (a, i) }
        }).collect()
    }
    fn modes(&self, f: &FnRef) -> Vec<Mode> {
        match f { FnRef::Fn(f, _) | FnRef::Trait(f, _) => self.p.func(*f).params.iter().map(|q| q.mode).collect(), FnRef::Value(p) => if let TyKind::Fn(ps, _) = self.pty(p).kind() { ps.iter().map(|x| x.0).collect() } else { vec![] } }
    }
    /// 实参的类型（去掉传递用的那层借用），以及 `mut` 实参所在的位置
    fn arg(&self, o: &Operand, m: Mode) -> (Ty, Option<Place>) {
        match o {
            Operand::Ref(_, p) => (self.pty(p), Some(p.clone())),
            Operand::Copy(p) | Operand::Move(p) => { let t = self.pty(p); match t.kind() { TyKind::Ref(_, x) if m != Mode::Own => (*x, Some(p.deref())), _ => (t, None) } }
            Operand::Const(_) => (Ty::unit(), None),
        }
    }
    /// 值里的闭包会不会：交出（或存出去）它带着的借用、往参数里存东西
    fn fns_in(&self, v: &Sets, t: Ty) -> (bool, bool) {
        if !self.hold(t).fns { return (false, false); }
        let (mut gives, mut stores, mut known) = (false, false, false);
        for x in v.0.iter().chain(v.1.iter()) {
            match self.loans[x].kind {
                LK::Closure(c) => { let i = self.infos[c]; gives |= i.gives || i.stores; stores |= i.stores; known = true; }
                LK::AnyFn => { gives = true; stores |= self.may_store(t); }
                _ => {}
            }
        }
        // 普通函数什么也不带
        if !known && !gives { stores = self.may_store(t); }
        (gives, stores)
    }
    /// 闭包捕获了东西，或者不知道它捕获了什么
    fn keeper(&self, v: &Bits) -> bool { v.iter().any(|x| !matches!(self.loans[x].kind, LK::Closure(_))) }
    /// 从类型看，里面的闭包有没有地方可以存东西
    fn may_store(&self, t: Ty) -> bool {
        let one = |t: &Ty| matches!(t.kind(), TyKind::Fn(ps, _) if ps.iter().any(|(m, t)| *m == Mode::Mut && self.holds(*t) || *m != Mode::Ref && self.p.look(*t).behind.any() || self.hidden(*t) || self.deep(*t) != (false, false)));
        self.p.fns_of(t).map_or(true, |v| v.iter().any(one))
    }
    fn call_fn(&self, s: &mut St2, d: &Place, f: FnId, args: &[Operand], v: &[Sets]) -> Sets {
        let fl = self.p.flow_of(f);
        let (mut ra, mut ri) = (self.none(), self.none());
        if fl.unbound { return (ra, ri); }
        let ps = &self.p.func(f).params;
        let n = args.len().min(ps.len());
        let of: Vec<(Ty, Option<Place>)> = (0..n).map(|j| self.arg(&args[j], ps[j].mode)).collect();
        let fns: Vec<(bool, bool)> = (0..n).map(|j| self.fns_in(&v[j], of[j].0)).collect();
        let kind = |j: usize| { let mut h = self.hold(of[j].0); h.views |= ps[j].mode == Mode::Ref && matches!(of[j].0.kind(), TyKind::Dyn(..)); if fns[j].0 { h.gens |= h.calls; h.refs |= h.call_refs; h.fns |= h.call_refs; } h };
        // 存进别的实参
        let storing = fns.iter().any(|x| x.1);
        for k in 0..n {
            let (t, pl) = &of[k];
            let gulp = self.p.gulped(*t);
            let blind = gulp.is_some() || self.hidden(*t) || self.p.look(*t).open.views || self.hold(*t).gens != 0;
            if ps[k].mode == Mode::Ref && !blind { continue; }
            let mut to = [(self.none(), Hold::default()), (self.none(), Hold::default()), (self.none(), Hold::default()), (self.none(), Hold::default())];
            // 交给闭包之前就已经是 `dyn` 的，不会带着本函数里的借用
            let brought = |v: &Bits| { let mut r = self.none(); for x in v.iter() { if let LK::Carried(_) = self.loans[x].kind { r.set(x, true); } } r };
            let mut put = |i: usize, j: usize| { to[i.min(3)].0.union(&if i == 4 { brought(&v[j].1) } else { v[j].1.clone() }); to[i.min(3)].1.add(kind(j)); };
            for j in (0..n).filter(|j| !v[*j].1.is_empty()) {
                if j == k { if fl.self_behind(k) || storing && ps[k].mode != Mode::Ref { put(1, j); } continue; }
                let c = fns[j].0;
                if fl.to_param(j, k, c) { put(0, j); }
                if fl.to_behind(j, k, c) || storing && ps[k].mode != Mode::Ref { put(1, j); }
                if blind && fl.to_hidden(j, k, c) || self.boxed(*t) && fl.to_dyn(j, k, c) || self.p.look(*t).closed.dyns && fl.param_wrapped(j, k, c) || storing && (self.hidden(*t) || self.deep(*t).1) { put(2, j); }
                let (made, had) = gulp.map_or((false, false), |g| fl.to_closure(j, k, c, g.1));
                if made || had { put(if made { 3 } else { 4 }, j); }
            }
            let [open, behind, hidden, given] = to;
            if let (Mode::Mut, Some(pl)) = (ps[k].mode, pl) { self.write(s, pl, &open.0, open.1); }
            if !behind.0.is_empty() { self.pour(s, &v[k].1, &behind.0, behind.1, &mut vec![]); }
            if !hidden.0.is_empty() {
                let mut a = v[k].0.clone();
                a.union(&v[k].1);
                self.hide(s, &hidden.0, hidden.1, &a, *t);
            }
            // 什么也没有捕获的闭包，拿到了也没有地方留
            if let (Some((t, _)), false, true) = (gulp, given.0.is_empty(), self.keeper(&v[k].1)) { self.hide(s, &given.0, given.1, &v[k].1, t); }
        }
        let t = self.pty(d);
        let (boxed, r) = (self.p.look(t).closed.dyns, self.hold(t));
        for j in 0..n {
            if fl.addr.contains(&j) { ra.union(&v[j].0); }
            if fl.to_ret(j, fns[j].0) {
                ra.union(&v[j].1);
                ri.union(&v[j].1);
                // `self.next.take().map(boxed)`：泛型的值可能在里面装进了 `dyn`；或者装进了闭包，而结果的类型看不出来
                let h = kind(j);
                if boxed && (h.fns || h.views || h.gens | h.calls != 0) || r.fns && (h.views || (h.gens | h.calls) & !(r.gens | r.calls) != 0) { for x in v[j].1.iter() { if let LK::Carried(i) = self.loans[x].kind { self.pack(i); } } }
            }
            if !v[j].1.is_empty() && (fl.to_ret_hidden(j, fns[j].0) || boxed && fl.ret_wrapped(j, fns[j].0)) { self.hide(s, &v[j].1, kind(j), &self.none(), t); }
        }
        if self.hold(t).fns { ra.set(self.any, true); ri.set(self.any, true); }
        (ra, ri)
    }
    /// 调用闭包：只知道它的类型时，假定它把能拿到的借用存进每个能存的地方
    fn call_value(&self, s: &mut St2, p: &Place, id: Option<usize>, args: &[Operand], v: &[Sets]) -> Sets {
        let t = self.pty(p);
        let TyKind::Fn(ps, r) = t.kind() else { return (self.none(), self.none()) };
        // 结果里写明了借用，就可能指向实参本身，或者闭包自己拥有的值
        let explicit = self.p.holds_refs(*r) || self.fl.lending;
        let me = self.ref_sets(s, false, p, id);
        let (gives, stores) = self.fns_in(&me, t);
        let (mut all, mut h) = (self.none(), Hold::default());
        if gives { all.union(&me.1); let x = self.hold(t); h.add(Hold { gens: x.calls, refs: x.call_refs, fns: x.call_refs, dyns: x.call_refs, ..Hold::default() }); }
        for (j, v) in v.iter().enumerate() { all.union(&v.1); if let Some(q) = ps.get(j) { h.add(self.hold(q.1)); } }
        for (k, (m, t)) in ps.iter().enumerate().take(args.len()) {
            // 拿走的 `dyn` 可能被闭包留在它捕获的地方
            if *m != Mode::Ref && self.p.look(*t).closed.dyns && !v[k].1.is_empty() && self.keeper(&me.1) { self.hide(s, &v[k].1, self.hold(*t), &me.1, *t); }
        }
        if stores {
            for (k, (m, t)) in ps.iter().enumerate().take(args.len()) {
                if let (Mode::Mut, (_, Some(pl)), true) = (*m, self.arg(&args[k], *m), self.holds(*t)) { self.write(s, &pl, &all, h); }
                let (deep, deep_fns) = self.deep(*t);
                // 装没装进 `dyn` 由下面的 `hide` 判断，这里的 `h` 只是最坏的估计
                if *m != Mode::Ref && (deep || deep_fns || self.p.look(*t).behind.any()) { self.pour(s, &v[k].1, &all, Hold { dyns: false, ..h }, &mut vec![]); }
                // 拿走的值随后就没有了，往里存东西没有意义，除非存进了它里面的 `Cell`
                if deep_fns || self.hidden(*t) && (*m == Mode::Mut || self.p.look(*t).refill) { let mut a = v[k].0.clone(); a.union(&v[k].1); self.hide(s, &all, h, &a, *t); }
            }
        }
        if self.hidden(*r) { self.hide(s, &all, h, &self.none(), *r); }
        let (mut ra, mut ri) = (all.clone(), all);
        if explicit { ra.union(&me.0); for v in v { ra.union(&v.0); } }
        if self.hold(*r).fns { ra.set(self.any, true); ri.set(self.any, true); }
        (ra, ri)
    }
    fn step(&self, s: &mut St2, at: (B, usize), k: &SK) {
        let id = |j: usize| self.ids.get(&(at.0, at.1, j)).copied();
        match k {
            SK::Assign(d, r) => {
                let v = match r {
                    Rv::Use(o) => self.op_sets(s, o, id(0)),
                    Rv::Cast(k, ..) => {
                        let o = self.cast_operand(r);
                        let v = self.op_sets(s, &o, id(0));
                        if *k == CastKind::DynBox {
                            let t = self.arg(&o, Mode::Own).0;
                            let mut u = v.0.clone();
                            u.union(&v.1);
                            // 类型里写明的借用，换成 `dyn` 之后就看不出来了
                            if self.hold(t).refs { if let Some(x) = u.iter().find(|x| matches!(self.loans[*x].kind, LK::Carried(_))) { self.err_hidden(x, None, self.pty(d)); } }
                            self.hide(s, &u, self.hold(t), &self.none(), self.pty(d));
                        }
                        v
                    }
                    Rv::Agg(a, v) => {
                        let mut u = (self.none(), self.none());
                        for (j, o) in v.iter().enumerate() {
                            let x = self.op_sets(s, o, id(j));
                            if let Agg::Adt(a, w) = a { self.build(&x, *a, *w, j, self.pty(d)); }
                            u.0.union(&x.0);
                            u.1.union(&x.1);
                        }
                        u
                    }
                    Rv::Closure(c, e, _) => {
                        let mut x = e.map_or((self.none(), self.none()), |e| self.sets(s, e));
                        if let Some(e) = e { if self.hold(self.b.locals[*e as usize].ty).gens != 0 { for i in x.0.iter().chain(x.1.iter()) { if let LK::Carried(j) = self.loans[i].kind { self.pack(j); } } } }
                        if let Some(i) = id(0) { x.0.set(i, true); }
                        let mark = self.any + 1 + c;
                        x.0.set(mark, true);
                        x.1.set(mark, true);
                        if self.infos[*c].hides {
                            for i in 0..self.loans.len() { if let LK::Carried(_) = self.loans[i].kind { s.pool.set(i, true); } }
                            if self.closure() { self.note(|i| i.hides = true); }
                        }
                        x
                    }
                    Rv::ConstRef(c) => {
                        let mut x = (self.none(), self.none());
                        x.0.set(self.marks[c], true);
                        if self.hold(self.pty(d)).fns { x.1.set(self.any, true); }
                        x
                    }
                    _ => (self.none(), self.none()),
                };
                if let (Some(Proj::Field(i)), TyKind::Adt(a, _)) = (d.proj.last(), if d.proj.is_empty() { Ty::unit() } else { proj_ty(self.p, self.b.locals[d.local as usize].ty, &d.proj[..d.proj.len() - 1]) }.kind()) {
                    if !self.p.adt(*a).is_enum { self.build(&v, *a, 0, *i as usize, self.pty(d)); }
                }
                self.assign(s, d, v);
            }
            SK::Call(d, f, args) => {
                let v = self.call_sets(s, at, f, args);
                let r = match f {
                    FnRef::Value(p) => self.call_value(s, p, id(1000), args, &v),
                    FnRef::Fn(f, _) | FnRef::Trait(f, _) => self.call_fn(s, d, *f, args, &v),
                };
                self.assign(s, d, r);
            }
            // 变量没有了，借着它的（刚才已经报错）也就不必再管；下一轮循环里的同名变量是新的
            SK::Dead(l) => for i in 0..self.loans.len() {
                let x = &self.loans[i];
                if x.kind == LK::Real && x.place.local == *l && !x.place.has_deref() { for r in s.addr.iter_mut().chain(s.inner.iter_mut()).chain([&mut s.pool]) { r.set(i, false); } }
            },
            _ => {}
        }
    }
    /// 放进字段 j：`Cell` 自己的字段，或者类型里另有 `Cell` 放着同一个泛型参数的，都不能带着本函数里的借用
    fn build(&self, v: &Sets, a: AdtId, variant: u32, j: usize, t: Ty) {
        let d = self.p.adt(a);
        let Some(f) = d.variants[variant as usize].fields.get(j) else { return };
        let h = self.p.look(f.ty).all();
        if d.lent || !d.interior && (h.gens | h.calls) & (d.shape.closed.gens | d.shape.closed.calls) == 0 { return; }
        self.no_hiding(v.0.iter().chain(v.1.iter()), t);
    }

    // ------------------------------------------------------------ 主流程
    fn number(&mut self) {
        let mark = |kind: LK, span: Span| Loan { place: Place::local(0), mutable: false, span, kind };
        self.any = self.loans.len();
        self.loans.push(mark(LK::AnyFn, self.b.span));
        for (c, b) in self.b.closures.iter().enumerate() { self.loans.push(mark(LK::Closure(c), b.span)); }
        for bb in self.m.order.clone() {
            for i in 0..self.b.blocks[bb as usize].st.len() {
                let st = &self.b.blocks[bb as usize].st[i];
                match &st.kind {
                    SK::Assign(d, Rv::Use(Operand::Const(Const::Fn(f, ..)))) if d.proj.is_empty() => { self.plain_fns.insert(d.local, *f); }
                    SK::Assign(_, Rv::ConstRef(c)) if !self.marks.contains_key(c) => { self.marks.insert(*c, self.loans.len()); self.loans.push(mark(LK::Global(*c), st.span)); }
                    _ => {}
                }
                let holds = st.kind.dest().map_or(false, |d| self.holds(self.pty(d)) || self.holds(self.b.locals[d.local as usize].ty)) || matches!(&st.kind, SK::Call(_, _, a) if a.iter().any(|o| matches!(o, Operand::Ref(true, _)) || { let s = self.p.look(self.arg(o, Mode::Own).0); s.behind.any() || s.closed.any() || matches!(o, Operand::Move(p) if matches!(self.pty(p).kind(), TyKind::Ref(true, _))) }));
                // 一个参数拿走、另一个参数借用同一个值：`f(s, s)`
                let mixed = matches!(&st.kind, SK::Call(_, _, a) if a.iter().any(|o| matches!(o, Operand::Move(_))) && a.iter().any(|o| matches!(o, Operand::Ref(..))));
                if !holds && !mixed { continue; }
                let add = |s: &mut Self, j: usize, m: bool, pl: &Place| {
                    // 经过只读借用的位置本来就不会变，不需要单独记录
                    for (k, x) in pl.proj.iter().enumerate() { if *x == Proj::Deref { if let TyKind::Ref(false, _) = proj_ty(s.p, s.b.locals[pl.local as usize].ty, &pl.proj[..k]).kind() { return; } } }
                    s.ids.insert((bb, i, j), s.loans.len());
                    let span = s.at(pl, st.span);
                    s.loans.push(Loan { place: pl.clone(), mutable: m, span, kind: LK::Real });
                };
                match &st.kind {
                    SK::Call(_, f, a) => {
                        if let FnRef::Value(p) = f { add(self, 1000, false, p); }
                        for (j, o) in a.iter().enumerate() { if let Operand::Ref(m, p) = o { add(self, j, *m, p); } }
                    }
                    SK::Assign(d, r) => {
                        let cast = if let Rv::Cast(..) = r { Some(self.cast_operand(r)) } else { None };
                        for (j, o) in cast.iter().chain(if cast.is_some() { vec![] } else { r.operands() }).enumerate() { if let Operand::Ref(m, p) = o { add(self, j, *m, p); } }
                        if let Rv::Closure(c, e, own) = r { if d.proj.is_empty() { let c = Some(*c); self.closure_of.entry(d.local).and_modify(|x| if *x != c { *x = None }).or_insert(c); } if let (Some(e), false) = (e, own) { add(self, 0, false, &Place::local(*e)); } }
                    }
                    _ => {}
                }
            }
        }
    }
    fn run(mut self, rows: usize) -> Info {
        self.number();
        // 参数的伪借款
        let mut init = vec![];
        for (j, l) in self.b.params.iter().enumerate() {
            let Some(r) = self.row[*l as usize] else { continue };
            let lent = matches!(self.b.sig[j].0, Mode::Ref | Mode::Mut);
            let brings = if self.closure() { j == 0 || { let h = self.p.look(self.b.sig[j].1).open; h.any() || h.calls != 0 } } else { self.fl.brings(j) };
            let mut mk = |k: LK| { self.loans.push(Loan { place: Place::local(*l), mutable: false, span: self.b.locals[*l as usize].span, kind: k }); self.loans.len() - 1 };
            let o = if lent { Some(mk(LK::Origin(j))) } else { None };
            let c = if brings { Some(mk(LK::Carried(j))) } else { None };
            init.push((r, o, c, self.hold(self.b.sig[j].1).fns));
        }
        let n = self.loans.len();
        let mut s = St2 { addr: vec![Bits::new(n); rows], inner: vec![Bits::new(n); rows], pool: Bits::new(n) };
        let mut entry: Vec<Option<St2>> = vec![None; self.b.blocks.len()];
        for (r, o, c, f) in init {
            if let Some(x) = o { s.addr[r].set(x, true); }
            if let Some(x) = c { if o.is_none() { s.addr[r].set(x, true); } s.inner[r].set(x, true); }
            if f { s.addr[r].set(self.any, true); s.inner[r].set(self.any, true); }
        }
        entry[0] = Some(s);
        let order = self.m.order.clone();
        loop {
            let mut changed = false;
            for bb in &order {
                let Some(mut s) = entry[*bb as usize].clone() else { continue };
                for (i, st) in self.b.blocks[*bb as usize].st.iter().enumerate() { self.step(&mut s, (*bb, i), &st.kind); }
                for t in succs(&self.b.blocks[*bb as usize].term) {
                    match &mut entry[t as usize] {
                        None => { entry[t as usize] = Some(s.clone()); changed = true; }
                        Some(e) => { for (a, b) in e.addr.iter_mut().zip(&s.addr).chain(e.inner.iter_mut().zip(&s.inner)) { changed |= a.union(b); } changed |= e.pool.union(&s.pool); }
                    }
                }
            }
            if !changed { break; }
        }
        self.quiet = self.quiet();
        self.last.set(true);
        let live = self.liveness(&order);
        let mut ends = vec![];
        let mut bad: Vec<(usize, L)> = vec![];
        for bb in &order {
            let Some(mut s) = entry[*bb as usize].clone() else { continue };
            let k = &self.b.blocks[*bb as usize];
            for (i, st) in k.st.iter().enumerate() {
                let before = s.clone();
                self.now.set(st.span);
                self.step(&mut s, (*bb, i), &st.kind);
                if self.report { self.check_stmt((*bb, i), &st.kind, st.span, &before, &s, &live[*bb as usize][i], &mut bad); }
            }
            if let Term::Return = k.term { ends.push((s, k.span)); }
        }
        for (s, sp) in ends { self.check_return(&s, sp); }
        Info { packs: self.packed.get() != 0, ..self.info.get() }
    }

    // ------------------------------------------------------------ 活跃变量
    fn uses(&self, k: &SK, f: &mut dyn FnMut(L)) {
        for (a, p) in self.accesses(k) { if a != Acc::Write || !p.proj.is_empty() { f(p.local); } }
        if let SK::Drop(p) = k { if self.drop_looks(self.pty(p)) && !(p.proj.is_empty() && self.quiet[p.local as usize]) { f(p.local); } }
    }
    /// 存着闭包、而且析构时肯定不会用到捕获内容的变量
    fn quiet(&self) -> Vec<bool> {
        let mut q: Vec<bool> = self.b.locals.iter().map(|l| matches!(l.ty.kind(), TyKind::Fn(..))).collect();
        for p in &self.b.params { q[*p as usize] = false; }
        loop {
            let mut changed = false;
            for st in self.b.blocks.iter().flat_map(|b| &b.st) {
                let (d, ok) = match &st.kind {
                    SK::Assign(d, Rv::Closure(_, e, own)) => (d, !own || e.map_or(true, |e| !self.drop_looks(self.b.locals[e as usize].ty))),
                    SK::Assign(d, Rv::Use(o)) => (d, o.place().map_or(false, |p| p.proj.is_empty() && q[p.local as usize])),
                    k => match k.dest() { Some(d) => (d, false), None => continue },
                };
                if !ok && q[d.local as usize] { q[d.local as usize] = false; changed = true; }
            }
            if !changed { return q; }
        }
    }
    /// 析构时会不会用到里面的借用：用户写的 Drop、闭包和 dyn 都可能
    fn drop_looks(&self, t: Ty) -> bool {
        match t.kind() {
            TyKind::Fn(..) | TyKind::Dyn(..) => true,
            TyKind::Adt(a, args) => { let d = self.p.adt(*a); d.has_drop && d.is_view && !self.p.is_std_mod(d.module) || args.iter().any(|t| self.drop_looks(*t)) || !self.p.is_std_mod(d.module) && d.is_view && d.variants.iter().any(|v| v.fields.iter().any(|f| self.drop_looks(f.ty.subst(args)))) }
            TyKind::Tuple(v) => v.iter().any(|t| self.drop_looks(*t)),
            _ => false,
        }
    }
    /// 每条语句之后仍然活跃的变量
    fn liveness(&self, order: &[B]) -> Vec<Vec<Bits>> {
        let n = self.row.len();
        // `mut` 参数的内容、以及参数里的可变借用所指的内容属于调用者，返回之后还会用到
        let outlives: Vec<L> = self.b.params.iter().zip(&self.b.sig).filter(|(_, s)| s.0 == Mode::Mut).map(|(x, _)| *x).chain((self.b.locals.len()..n).map(|x| x as L)).collect();
        let mut ins = vec![Bits::new(n); self.b.blocks.len()];
        let mut out: Vec<Vec<Bits>> = vec![vec![]; self.b.blocks.len()];
        loop {
            let mut changed = false;
            for bb in order.iter().rev() {
                let k = &self.b.blocks[*bb as usize];
                let mut l = Bits::new(n);
                match &k.term {
                    Term::Return => { l.set(0, true); for x in &outlives { l.set(*x as usize, true); } }
                    Term::If(o, ..) | Term::Switch(o, ..) => if let Some(p) = o.place() { l.set(p.local as usize, true); },
                    _ => {}
                }
                for t in succs(&k.term) { l.union(&ins[t as usize]); }
                let mut v = vec![Bits::default(); k.st.len()];
                for (i, st) in k.st.iter().enumerate().rev() {
                    v[i] = l.clone();
                    match &st.kind { SK::Dead(x) => if !outlives.contains(x) { l.set(*x as usize, false) }, k => { if let Some(d) = k.dest() { if d.proj.is_empty() { l.set(d.local as usize, false); } } self.uses(k, &mut |x| l.set(x as usize, true)); } }
                }
                out[*bb as usize] = v;
                changed |= ins[*bb as usize].union(&l);
            }
            if !changed { return out; }
        }
    }

    // ------------------------------------------------------------ 冲突
    fn conflicts(a: Acc, pl: &Place, l: &Loan) -> bool {
        if l.kind != LK::Real || l.place.local != pl.local { return false; }
        let n = pl.proj.len().min(l.place.proj.len());
        if pl.proj[..n] != l.place.proj[..n] { return false; }
        if l.place.proj.len() <= pl.proj.len() { return match a { Acc::Read | Acc::Borrow(false) => l.mutable, Acc::Drop | Acc::Dead => !pl.has_deref(), _ => true }; }
        let through = l.place.proj[n..].contains(&Proj::Deref);
        match a { Acc::Read | Acc::Borrow(false) => l.mutable, Acc::Borrow(true) | Acc::Move => true, Acc::Write | Acc::Drop | Acc::Dead => !through }
    }
    fn check_stmt(&self, at: (B, usize), k: &SK, sp: Span, before: &St2, after: &St2, live: &Bits, bad: &mut Vec<(usize, L)>) {
        let holders = |s: &St2, skip: Option<L>, f: &mut dyn FnMut(L, usize) -> bool| {
            for l in live.iter() {
                if Some(l as L) == skip { continue; }
                if let Some(r) = self.row[l] { for x in s.addr[r].iter().chain(s.inner[r].iter()) { if f(l as L, x) { return; } } }
            }
        };
        match k {
            SK::Dead(l) => {
                let pl = Place::local(*l);
                holders(before, Some(*l), &mut |h, x| { if Self::conflicts(Acc::Dead, &pl, &self.loans[x]) { if !bad.contains(&(x, h)) && !self.told(x) { bad.push((x, h)); self.err_dead(at, &self.loans[x], h, sp); } return true; } false });
                return;
            }
            // 覆盖旧值：由随后的写入统一报告
            SK::Drop(p) if self.b.blocks[at.0 as usize].st.get(at.1 + 1).and_then(|n| n.kind.dest()) == Some(p) => return,
            SK::Drop(p) => { holders(after, Some(p.local), &mut |h, x| { if Self::conflicts(Acc::Drop, p, &self.loans[x]) { if !bad.contains(&(x, h)) && !self.told(x) { bad.push((x, h)); if p.proj.is_empty() { self.err_dead(at, &self.loans[x], h, sp); } else { self.err_conflict(at, Acc::Write, p, &self.loans[x], Some(h), sp); } } return true; } false }); return; }
            SK::Forget(_) => return,
            _ => {}
        }
        let whole = k.dest().filter(|d| d.proj.is_empty()).map(|d| d.local);
        // 各操作数带着的借款（同一条语句里也不能互相冲突）
        let args: Vec<&Operand> = k.operands();
        let sets: Vec<Bits> = args.iter().enumerate().map(|(j, o)| { let (mut a, i) = self.op_sets(before, o, self.ids.get(&(at.0, at.1, j)).copied()); a.union(&i); a }).collect();
        // 每次访问来自第几个操作数（常量没有访问）
        let from: Vec<usize> = matches!(k, SK::Call(_, FnRef::Value(_), _)).then_some(usize::MAX).into_iter().chain(args.iter().enumerate().filter(|(_, o)| o.place().is_some()).map(|(i, _)| i)).collect();
        // 已经因为放进了不该放的地方报过错的借款，不再引出别的错误
        let clash = |a: Acc, pl: &Place, x: usize| Self::conflicts(a, pl, &self.loans[x]) && !self.told(x);
        for (j, (a, pl)) in self.accesses(k).into_iter().enumerate() {
            let mut hit = false;
            if a == Acc::Write { holders(after, None, &mut |h, x| { if clash(a, &pl, x) { self.err_conflict(at, a, &pl, &self.loans[x], Some(h), sp); hit = true; } hit }); continue; }
            holders(before, whole, &mut |h, x| { if clash(a, &pl, x) { self.err_conflict(at, a, &pl, &self.loans[x], Some(h), sp); hit = true; } hit });
            if hit || a == Acc::Read { continue; }
            for (i, s) in sets.iter().enumerate() {
                if from.get(j) == Some(&i) { continue; }
                if let Some(x) = s.iter().find(|x| clash(a, &pl, *x)) { self.err_conflict(at, a, &pl, &self.loans[x], None, sp); hit = true; break; }
            }
            // 传给会保存闭包结果的函数时，闭包不能返回自己参数的借用
            if hit { break; }
        }
        if let SK::Call(_, FnRef::Fn(f, _) | FnRef::Trait(f, _), args) = k { let fl = self.p.flow_of(*f); if !fl.lending && !fl.unbound { for (q, o) in self.p.func(*f).params.iter().zip(args) { self.check_lend(q.ty, o, before, sp, &self.p.fn_path(*f)); } } self.check_threads(*f, args, sp); }
        if let SK::Assign(d, r) = k {
            if let Rv::Agg(Agg::Adt(a, w), v) = r { for (f, o) in self.p.adt(*a).variants[*w as usize].fields.iter().zip(v) { self.check_lend(f.ty, o, before, sp, &format!("{}.{}", self.p.adt(*a).name, f.name)); } }
            else if let (Some(Proj::Field(i)), [o]) = (d.proj.last(), &r.operands()[..]) {
                if let TyKind::Adt(a, _) = proj_ty(self.p, self.b.locals[d.local as usize].ty, &d.proj[..d.proj.len() - 1]).kind() { if let (false, Some(f)) = (self.p.adt(*a).is_enum, self.p.adt(*a).variants[0].fields.get(*i as usize)) { self.check_lend(f.ty, o, before, sp, &format!("{}.{}", self.p.adt(*a).name, f.name)); } }
            }
        }
    }
    /// `want` 是声明里的类型：`fn(T) -> U` 看不出结果借自参数，所以会借出自己参数的闭包不能放到这里
    fn check_lend(&self, want: Ty, o: &Operand, s: &St2, sp: Span, who: &str) {
        let blind = |r: Ty| !self.p.holds_refs(r) && { let h = self.p.look(r).all(); h.gens | h.calls != 0 };
        if !want.any(&mut |t| matches!(t.kind(), TyKind::Fn(_, r) if blind(*r))) { return; }
        let Some(pl) = o.place() else { return };
        let (mut a, i) = self.op_sets(s, o, None);
        a.union(&i);
        let mut has = false;
        let mut lender = None;
        for x in a.iter() { match self.loans[x].kind { LK::Closure(c) => { has = true; if self.infos[c].lends { lender = Some(self.b.closures[c].span); } } LK::AnyFn => { has = true; lender = lender.or(self.may_lend(self.arg(o, Mode::Ref).0).then(|| self.at(pl, sp))); } _ => {} } }
        if let (false, Some(f)) = (has, self.plain_fns.get(&pl.local)) { if !self.p.addr_origins(*f).is_empty() && self.may_lend(self.arg(o, Mode::Ref).0) { lender = Some(self.at(pl, sp)); } }
        let Some(at) = lender else { return };
        let mut d = Diag::error("E0408", at, tr!("this closure returns a borrow of its own parameter, but `{who}` keeps the result", "这个闭包返回了自己参数的借用，而 `{who}` 会把结果留下来"))
            .note(tr!("the parameter only lives while the closure runs", "参数只在闭包执行期间有效"));
        d = if a.iter().any(|x| self.loans[x].kind == LK::AnyFn) { d.help(tr!("wrap it in a closure that returns a copy: `x => f(x).copy()`", "用一个返回拷贝的闭包把它包起来：`x => f(x).copy()`")) } else { d.help(tr!("return a copy: `x => x.name.copy()`", "返回一份拷贝：`x => x.name.copy()`")) };
        self.p.err(d);
    }
    /// 从类型看，闭包可能返回自己参数的借用
    fn may_lend(&self, t: Ty) -> bool { t.any(&mut |x| matches!(x.kind(), TyKind::Fn(_, r) if self.p.look(*r).all().refs)) }
    /// 所有线程都能看到常量，里面的闭包不能带着只能在一个线程里用的东西
    fn const_fns(&self, b: &Body) {
        for st in b.blocks.iter().flat_map(|k| &k.st) {
            // 返回闭包的函数：看不到它捕获了什么。标准库里的只会转交收到的
            let hides = match &st.kind {
                SK::Call(_, FnRef::Fn(f, _) | FnRef::Trait(f, _), _) => { let d = self.p.func(*f); !self.p.is_std_mod(d.module) && self.p.look(d.ret).all().fns }
                SK::Call(d, FnRef::Value(_), _) => self.p.look(b.place_ty(self.p, d)).all().fns,
                _ => false,
            };
            if hides {
                self.p.err(Diag::error("E0246", st.span, tr!("every thread can see a constant, and what this function captured is not visible here", "所有线程都能看到常量，而这里看不出得到的函数捕获了什么"))
                    .help(tr!("write the closure right here, or make it an ordinary function", "请把闭包直接写在这里，或者写成普通函数")));
            }
        }
        for c in &b.closures {
            for ((n, cap), t) in c.captures.iter().zip(self.p.field_tys(c.sig[0].1, 0)) {
                let t = match t.kind() { TyKind::Ref(_, x) if *cap == Cap::Ref => *x, _ => t };
                if self.implements("Send", t) { continue; }
                let ts = self.p.show(t);
                self.p.err(Diag::error("E0246", c.span, tr!("every thread can see a constant, but this closure captures `{n}`, and `{ts}` can only be used by one thread", "所有线程都能看到常量，而这个闭包捕获了 `{n}`，`{ts}` 只能在一个线程里使用"))
                    .help(tr!("use `Mutex` for data that changes, or `Atomic` for a number", "会变化的数据用 `Mutex`，单个整数用 `Atomic`")));
                break;
            }
            self.const_fns(c);
        }
    }
    /// `@thread`：闭包交给另一个独立的线程；`@parallel`：多个线程同时调用，但调用返回前全部结束
    fn check_threads(&self, f: FnId, args: &[Operand], sp: Span) {
        let d = self.p.func(f);
        let detached = d.decl.has_attr("thread");
        if !detached && !d.decl.has_attr("parallel") { return; }
        for (q, o) in d.params.iter().zip(args) {
            if !matches!(q.ty.kind(), TyKind::Fn(..)) { continue; }
            let Some(pl) = o.place() else { continue };
            if self.plain_fns.contains_key(&pl.local) { continue; }
            let Some(c) = self.closure_of.get(&pl.local).copied().flatten().map(|c| &self.b.closures[c]) else {
                let me = &self.p.func(self.b.f).decl;
                if self.b.params.contains(&pl.local) && (me.has_attr("thread") || !detached && me.has_attr("parallel")) { continue; }
                self.p.err(Diag::error("E0411", self.at(pl, sp), tr!("write the closure right here", "请把闭包直接写在这里")).note(tr!("the compiler has to see what the closure uses to know that other threads may run it", "编译器要看到闭包用了什么，才能确认其他线程可以运行它"))
                    .help(if detached { tr!("or mark the function that receives it with `@thread`, which moves the check to its callers", "或者给接收它的函数标上 `@thread`，由它的调用者接受检查") } else { tr!("or mark the function that receives it with `@parallel`, which moves the check to its callers", "或者给接收它的函数标上 `@parallel`，由它的调用者接受检查") }));
                continue;
            };
            let tys = self.p.field_tys(c.sig[0].1, 0);
            for ((n, cap), t) in c.captures.iter().zip(tys) {
                if detached && *cap == Cap::Ref {
                    self.p.err(Diag::error("E0411", c.span, tr!("the thread may outlive this function, but the closure only borrows `{n}`", "线程可能比这个函数活得更久，而闭包只是借用了 `{n}`"))
                        .maybe(tr!("let the closure own what it uses: `own ... => ...`", "让闭包自己带走用到的值：在前面加 `own`"), c.span.start(), "own "));
                    return;
                }
                let t = if *cap == Cap::Ref { if let TyKind::Ref(_, i) = t.kind() { *i } else { t } } else { t };
                // 自己也标了 `@thread`/`@parallel`：函数参数已经由调用者检查过
                let me = self.p.func(self.b.f);
                if matches!(t.kind(), TyKind::Fn(..)) && self.b.kind != BodyKind::Closure && (me.decl.has_attr("thread") || !detached && me.decl.has_attr("parallel"))
                    && me.params.iter().any(|q| q.name == *n) && self.b.locals.iter().filter(|l| l.name == Some(*n)).count() == 1 { continue; }
                let mut inf = Infer::new(self.p, (*self.b.env).clone());
                let id = self.p.lang_trait(if detached { "Send" } else { "Share" });
                if !matches!(inf.solve(&TraitRef { id, args: vec![t] }), crate::sema::infer::Solved::Yes(_)) {
                    let ts = self.p.show(t);
                    let mut e = Diag::error("E0411", c.span, tr!("`{n}` cannot be used by another thread", "`{n}` 不能用在另一个线程里")).note(tr!("its type is `{ts}`", "它的类型是 `{ts}`"));
                    if let Some(x) = inf.explain(&TraitRef { id, args: vec![t] }) { e = e.note(x); }
                    self.p.err(e);
                }
            }
        }
    }
    /// 返回时：`_0` 与调用者的变量里只能留下签名允许的借用
    fn check_return(&self, s: &St2, sp: Span) {
        let (a, i) = self.sets(s, 0);
        for x in a.iter().chain(i.iter()).filter(|x| !self.told(*x)) {
            match self.loans[x].kind {
                LK::Origin(j) if self.closure() => self.note(|i| { i.lends = true; i.gives |= j == 0; }),
                LK::Carried(0) if self.closure() => self.note(|i| i.gives = true),
                LK::Origin(j) if !self.closure() => if !self.fl.addr.contains(&j) { self.err_origin(j, true, sp); } else if !self.allow(|f| f.addr.contains(&j)) { self.err_trait(x, None, sp); },
                LK::Carried(j) if !self.closure() => {
                    if !self.fl.to_ret(j, true) && !self.fl.addr.contains(&j) { self.err_origin(j, false, sp); }
                    else if !self.allow(|f| f.to_ret(j, true) || f.addr.contains(&j)) || self.fl.to_ret_hidden(j, true) && !self.allow(|f| f.to_ret_hidden(j, true)) { self.err_trait(x, None, sp); }
                }
                _ => {}
            }
        }
        for (k, l) in self.b.params.iter().enumerate() {
            if !self.par[k].sink { continue; }
            let mut v = if self.b.sig[k].0 == Mode::Mut { self.sets(s, *l).1 } else { self.none() };
            if let Some(r) = self.row[self.b.locals.len() + k] { v.union(&s.inner[r]); }
            for x in v.iter() {
                match self.loans[x].kind {
                    LK::Origin(_) => self.err_stored(x, k),
                    LK::Carried(j) if j != k => if self.closure() { self.note(|i| i.stores = true) } else if !self.allow(|f| f.to_mut(j, k)) { self.err_stored(x, k) },
                    _ => {}
                }
            }
        }
    }

    // ------------------------------------------------------------ 报错
    /// 只在最后一遍报告，同一笔借款的同一种错误只报一次
    fn once(&self, x: usize, code: u32) -> bool { self.report && self.last.get() && self.said.borrow_mut().insert((x, code)) }
    fn told(&self, x: usize) -> bool { self.said.borrow().contains(&(x, 412)) }
    /// `Cell`、`Mutex` 里不能放借用
    fn caged(&self) {
        let mut seen = vec![];
        for l in &self.b.locals {
            // 闭包捕获的变量在外面已经查过
            if self.closure() && l.name.map_or(true, |n| self.b.captures.iter().any(|c| c.0 == n)) { continue; }
            let Some(t) = self.p.caged(l.ty) else { continue };
            if seen.contains(&t) || self.p.caged_fields.contains(&t) { continue; }
            seen.push(t);
            self.p.err(caged_err(self.p, t, l.span));
        }
    }
    fn param(&self, j: usize) -> Sym { if self.closure() { self.b.locals[self.b.params[j] as usize].name.unwrap_or(Sym::new("_")) } else { self.p.func(self.b.f).params[j].name } }
    fn trait_name(&self) -> String { if let Container::Impl(i) = self.p.func(self.b.f).container { if let Some(t) = &self.p.imp(i).trait_ref { return self.p.tr(t.id).name.to_string(); } } String::new() }
    /// 闭包的类型里写着 `ref X`，所以它能把收到的借用留下来
    fn look_help(&self, x: Ty) -> Option<String> {
        let lent = Ty::mk_ref(false, x);
        let keeps = |t: &Ty| matches!(t.kind(), TyKind::Fn(ps, _) if ps.iter().any(|p| p.1 == lent));
        if !self.p.func(self.b.f).params.iter().any(|q| self.p.opaque(q.ty).map_or(false, |v| v.iter().any(keeps))) { return None; }
        let xs = self.p.show(x);
        Some(tr!("write `{xs}` instead of `ref {xs}` in the type of the closure: then it can only look", "把闭包类型里的 `ref {xs}` 写成 `{xs}`：这样它只能看，不能留下来"))
    }
    /// 参数的借用存进了调用者的变量，而签名看不出来
    fn err_stored(&self, x: usize, k: usize) {
        if self.told(x) || !self.once(x, 409) { return; }
        let j = match self.loans[x].kind { LK::Origin(j) | LK::Carried(j) => j, _ => return };
        let (a, b) = (self.param(j), self.param(k));
        if self.closure() && j == 0 {
            self.p.err(Diag::error("E0409", self.now.get(), tr!("this closure stores a borrow of a value it owns in `{b}`, which may outlive the closure", "这个闭包把自己拥有的值的借用存进了 `{b}`，而 `{b}` 可能活得更久")).help(tr!("store a copy", "存一份拷贝")));
            return;
        }
        let e = Diag::error("E0409", self.b.locals[self.b.params[j] as usize].span, if j == k { tr!("a borrow held by `{a}` is stored in a place that another borrow inside `{a}` points to", "`{a}` 带着的借用被存进了 `{a}` 里另一个借用所指的地方") } else { tr!("a borrow of `{a}` is stored in `{b}`, which may outlive it", "`{a}` 的借用被存进了 `{b}`，而 `{b}` 可能活得更久") });
        let inner = matches!(self.loans[x].kind, LK::Carried(_));
        let own = |f: &Flow| if j == k { f.self_behind(k) } else { f.to_mut(j, k) };
        self.p.err(if inner && !self.closure() && own(&self.fl) { let t = self.trait_name(); e.label(self.now.get(), tr!("stored here", "在这里存入")).note(tr!("the signature in trait `{t}` does not show it, and code that calls it through the trait would not know", "特征 `{t}` 里的签名看不出这一点，经由特征调用它的代码会不知道")) }
            else { e.help(self.look_help(self.b.sig[j].1).unwrap_or_else(|| tr!("take ownership (`own {a}`) or store a copy", "改为拿走所有权（`own {a}`），或者存一份拷贝"))) });
    }
    /// 返回了特征签名看不出的借用
    fn err_trait(&self, x: usize, _k: Option<usize>, sp: Span) {
        if !self.once(x, 1404) { return; }
        let j = match self.loans[x].kind { LK::Origin(j) | LK::Carried(j) => j, _ => return };
        let (n, t) = (self.param(j), self.trait_name());
        let m = self.p.func(self.b.f).name;
        self.p.err(Diag::error("E0404", self.origin_span(sp), tr!("this result borrows from `{n}`, but `{m}` in trait `{t}` does not say so", "返回值借自 `{n}`，但特征 `{t}` 里的 `{m}` 没有说明")).label(self.p.func(self.b.f).params[j].span, tr!("borrowed from here", "借自这里"))
            .note(tr!("code that calls it through the trait would not know that the result depends on `{n}`", "经由特征调用它的代码不会知道结果依赖 `{n}`"))
            .help(tr!("return an owned value, e.g. with `.copy()`", "返回拥有的值，例如加上 `.copy()`")));
    }
    /// 闭包把借用存进了它捕获的值里
    fn err_captured(&self, x: usize) {
        if !self.once(x, 1412) { return; }
        let at = self.now.get();
        let mut e = Diag::error("E0412", at, tr!("this closure puts a borrow into a value it captured", "这个闭包把借用放进了它捕获的值里"))
            .note(tr!("whoever calls the closure only sees its type, which does not show this", "调用闭包的代码只看得到它的类型，看不出这件事"));
        if let LK::Carried(j) = self.loans[x].kind { if j > 0 { let n = self.param(j); e = e.label(self.loans[x].span, tr!("`{n}` may carry borrows", "`{n}` 里可能带着借用")); } }
        self.p.err(e.help(tr!("write a function or a method instead, or store a copy", "改写成函数或方法，或者存一份拷贝")));
    }
    /// 本函数里的借用不能放进看不见的地方。同一处只报一条：闭包比它捕获的变量更能说明问题
    fn no_hiding(&self, v: impl Iterator<Item = usize>, t: Ty) {
        if !self.last.get() { return; }
        let bad: Vec<usize> = v.filter(|x| matches!(self.loans[*x].kind, LK::Real | LK::Origin(_))).collect();
        let env = |x: &&usize| self.loans[**x].kind == LK::Real && self.env_of(self.loans[**x].place.local).is_some();
        let Some(x) = bad.iter().find(env).or(bad.first()) else { return };
        self.err_hidden(*x, None, t);
        for x in bad { self.once(x, 412); }
    }
    /// 参数 k 里泛型的内容装进了 `dyn` 或闭包，又放回 k 里看不见的地方
    fn err_packed(&self, x: usize, k: usize, dynamic: bool) {
        if !self.once(x, 412) { return; }
        let n = self.param(k);
        let (code, what) = if dynamic { ("E0406", tr!("a `dyn`", " `dyn` ")) } else { ("E0412", tr!("a closure", "闭包")) };
        self.p.err(Diag::error(code, self.now.get(), tr!("the generic contents of `{n}` may carry borrows, so they cannot be put into {what} and then back into `{n}`", "`{n}` 里泛型的内容可能带着借用，不能装进{what}再放回 `{n}`"))
            .note(tr!("the type of `{n}` does not tell the caller where the borrows went", "调用者从 `{n}` 的类型看不出借用去了哪里"))
            .help(tr!("require that they carry no borrows by adding `Send` to the constraint, e.g. `T: Send`", "要求它不带借用：在约束里加上 `Send`，例如 `T: Send`")));
    }
    /// 借用被放进了以后看不见的地方
    fn err_hidden(&self, x: usize, to: Option<usize>, t: Ty) {
        if !self.once(x, 412) || self.p.caged(t).is_some() { return; }
        let l = &self.loans[x];
        let ts = self.p.show(t);
        let dynamic = self.boxed(t);
        let why = if dynamic { tr!("its type no longer shows what it borrows, so the compiler could not keep it safe", "它的类型看不出借了什么，编译器无法保证安全") }
            else { tr!("what is inside can be taken out at any time and from anywhere, so the compiler could not tell whether the borrow is still valid", "里面的东西随时可能从别处被取出来用，编译器无法知道那时借用是否还有效") };
        let name = if dynamic { "E0406" } else { "E0412" };
        // 闭包只借用了它用到的变量
        if let (LK::Real, Some(c)) = (l.kind, self.env_of(l.place.local)) {
            let n = c.captures.iter().find(|c| c.1 == Cap::Ref).map_or(String::new(), |c| c.0.to_string());
            self.p.err(Diag::error(name, c.span, tr!("this closure only borrows `{n}`, so it cannot be put into `{ts}`", "这个闭包只是借用了 `{n}`，不能放进 `{ts}`")).note(why)
                .maybe(tr!("let the closure own what it uses: `own ... => ...`", "让闭包自己带走用到的值：在前面加 `own`"), c.span.start(), "own "));
            return;
        }
        if let (LK::Carried(j), Some(g)) = (l.kind, to) {
            let n = self.param(j);
            let mut e = match self.loans[g].kind {
                LK::Global(c) => { let g = self.p.consts[c.i()].name; Diag::error(name, self.now.get(), tr!("`{n}` may carry borrows, so it cannot be put into the constant `{g}`, which lives as long as the program", "`{n}` 里可能带着借用，不能放进和程序活得一样久的常量 `{g}`")) }
                LK::Origin(k) | LK::Carried(k) => {
                    let k = self.param(k);
                    if self.fl_hides(j, g) { let t = self.trait_name(); Diag::error(name, self.now.get(), tr!("`{n}` is kept in `{k}`, but the signature in trait `{t}` does not show it", "`{n}` 被留在了 `{k}` 里，但特征 `{t}` 里的签名看不出来")) }
                    else { Diag::error(name, self.now.get(), tr!("`{n}` may carry borrows, and the signature does not show that `{k}` keeps it", "`{n}` 里可能带着借用，而签名看不出 `{k}` 会把它留下来")) }
                }
                _ => return,
            }.label(l.span, tr!("comes from here", "来自这里"));
            let q = &self.p.func(self.b.f).params;
            if q[j].mode != Mode::Own { e = e.help(tr!("take it: `own {n}`", "拿走它：`own {n}`")); }
            else { e = e.help(tr!("require that it carries no borrows by adding `Send` to its constraint, e.g. `T: Send`", "要求它不带借用：在约束里加上 `Send`，例如 `T: Send`")); }
            self.p.err(e);
            return;
        }
        if !dynamic && !self.hidden(t) {
            // 只有泛型参数的值：里面有没有能长久存放东西的地方，由调用者决定
            let (n, x) = (self.say(&l.place, l.span), self.lent_ty(l));
            let mut e = Diag::error(name, self.now.get(), tr!("the borrow of {n} may be kept inside `{ts}`", "{n} 的借用可能被留在 `{ts}` 里"));
            if l.span != self.now.get() { e = e.label(l.span, tr!("borrowed here", "在这里借出")); }
            e = e.note(tr!("the caller chooses what `{ts}` is, and it may live longer than the borrow", "`{ts}` 是什么由调用者决定，它可能比这个借用活得更久"));
            self.p.err(e.help(self.look_help(x).unwrap_or_else(|| tr!("hand over a copy", "交出一份拷贝"))));
            return;
        }
        let e = if dynamic && !matches!(l.kind, LK::Real) || dynamic && !self.closure_ty(t) && self.b.locals[l.place.local as usize].name.is_none() { Diag::error(name, self.now.get(), tr!("a `dyn` value cannot contain borrows", "`dyn` 值里不能带着借用")) }
            else { let n = self.say(&l.place, l.span); let e = Diag::error(name, self.now.get(), tr!("a borrow of {n} cannot be put into `{ts}`", "{n} 的借用不能放进 `{ts}`")); if l.span != self.now.get() { e.label(l.span, tr!("borrowed here", "在这里借出")) } else { e } };
        self.p.err(e.note(why).help(if dynamic { tr!("store owned data, or use a borrowed `ref dyn` instead", "改为存放拥有的数据，或者使用借用形式 `ref dyn`") } else { tr!("store a copy, or an index", "存一份拷贝，或者存下标") }));
    }
    fn closure_ty(&self, t: Ty) -> bool { t.any(&mut |t| matches!(t.kind(), TyKind::Fn(..))) }
    fn fl_hides(&self, j: usize, g: usize) -> bool { match self.loans[g].kind { LK::Origin(k) | LK::Carried(k) => !self.closure() && self.fl.to_hidden(j, k, true), _ => false } }
    /// 看不见内容的地方是 `dyn`，而不是 `Cell` 之类
    fn boxed(&self, t: Ty) -> bool { let c = self.p.look(t).closed; c.dyns && !c.fns && c.gens | c.calls == 0 }
    fn err_origin(&self, j: usize, addr: bool, sp: Span) {
        if !self.once(j, 404 + addr as u32) { return; }
        let d = self.p.func(self.b.f);
        let n = d.params[j].name;
        let ret = d.decl.ret.as_ref();
        let at = self.origin_span(sp);
        let mut names: Vec<String> = d.origins.as_ref().map_or_else(|| self.p.addr_origins(self.b.f).iter().map(|i| d.params[*i].name.to_string()).collect(), |o| o.iter().map(|x| d.params[x.0].name.to_string()).collect());
        if !names.iter().any(|x| *x == n.as_str()) { names.push(n.to_string()); }
        let list = names.join(", ");
        let mut e = Diag::error("E0404", at, tr!("this result borrows from `{n}`, but the signature does not say so", "返回值借自 `{n}`，但函数签名里没有说明")).label(d.params[j].span, tr!("borrowed from here", "借自这里"));
        if let Some(h) = self.look_help(d.params[j].ty) { e = e.help(h); }
        // 返回的只是泛型参数的值，类型里没有地方写来源
        else if !self.p.holds_refs(d.ret) { e = e.help(tr!("take ownership (`own {n}`) or return a copy", "改为拿走所有权（`own {n}`），或者返回一份拷贝")); }
        else if let Some(r) = ret {
            let inner = match &r.kind { TyKindX::Ref(m, _, t) => Some((*m, self.p.sm.snippet(t.span).to_string())), _ => None };
            let (m, t) = inner.unwrap_or((false, self.p.sm.snippet(r.span).to_string()));
            let text = format!("{}({}) {}", if m { "mut" } else { "ref" }, list, t);
            e = e.maybe(tr!("say where the borrow comes from: `{text}`", "写明借用的来源：`{text}`"), r.span, text);
        }
        if !addr && d.origins.is_none() { e = e.note(tr!("callers rely on the signature to know how long the result stays valid", "调用者靠签名判断返回值能用多久")); }
        self.p.err(e);
    }
    /// 写入返回值的位置
    fn origin_span(&self, sp: Span) -> Span {
        for bb in &self.m.order { for st in &self.b.blocks[*bb as usize].st { if let Some(d) = st.kind.dest() { if d.local == 0 { return st.span; } } } }
        sp
    }
    fn next_use(&self, at: (B, usize), l: L) -> Option<Span> {
        let mut seen = Set::default();
        let mut q = std::collections::VecDeque::from([(at.0, at.1 + 1)]);
        while let Some((b, from)) = q.pop_front() {
            let k = &self.b.blocks[b as usize];
            let mut dead = false;
            for st in &k.st[from.min(k.st.len())..] {
                let mut hit = false;
                self.uses(&st.kind, &mut |x| hit |= x == l);
                if hit { return Some(self.accesses(&st.kind).iter().find(|a| a.1.local == l).map_or(st.span, |a| self.at(&a.1, st.span))); }
                if matches!(&st.kind, SK::Dead(x) if *x == l) || st.kind.dest().map_or(false, |d| d.local == l && d.proj.is_empty()) { dead = true; break; }
            }
            if dead { continue; }
            for t in succs(&k.term) { if seen.insert(t) { q.push_back((t, 0)); } }
        }
        None
    }
    /// 持有借款的变量叫什么；参数所指的内容用参数的名字
    fn who(&self, h: L) -> Option<Sym> { let n = self.b.locals.len(); let h = if h as usize >= n { self.b.params[h as usize - n] } else { h }; self.b.locals[h as usize].name }
    fn is_iter(&self, h: L) -> bool { let Some(l) = self.b.locals.get(h as usize) else { return false }; l.name.is_none() && matches!(l.ty.kind(), TyKind::Adt(a, _) if self.p.adt(*a).name.as_str().contains("Iter") || self.p.adt(*a).name.as_str().contains("Chars")) }
    fn err_conflict(&self, at: (B, usize), a: Acc, pl: &Place, l: &Loan, h: Option<L>, sp: Span) {
        let sp = self.at(pl, sp);
        let n = self.say(pl, sp);
        let looping = h.map_or(false, |h| self.is_iter(h));
        let mut d = match a {
            _ if looping && a != Acc::Read && a != Acc::Borrow(false) => Diag::error("E0402", sp, tr!("cannot modify {n} while looping over it", "遍历 {n} 的过程中不能修改它"))
                .help(tr!("collect the changes first and apply them after the loop, or loop over a copy", "先把要做的修改记下来，循环结束后再执行；或者遍历一份拷贝")),
            Acc::Move => Diag::error("E0407", sp, tr!("cannot give away {n} while it is still borrowed", "不能拿走 {n}：它还被借着")),
            Acc::Write | Acc::Borrow(true) => Diag::error("E0402", sp, tr!("cannot modify {n} while it is borrowed", "不能修改 {n}：它正被借用")),
            _ => Diag::error("E0402", sp, tr!("cannot use {n} while it is being modified through another borrow", "不能使用 {n}：别处正在通过借用修改它")),
        };
        if l.span != sp { d = d.label(l.span, if l.mutable { tr!("borrowed for modification here", "在这里借去修改") } else { tr!("borrowed here", "在这里借出") }); }
        match h {
            Some(h) => {
                let who = self.who(h).filter(|_| h != 0);
                if let Some(u) = self.next_use(at, h) { if u != l.span && u != sp { d = d.label(u, match who { Some(w) => tr!("`{w}` still uses the borrow here", "`{w}` 之后还在这里使用这个借用"), None => tr!("the borrow is still used here", "借用之后还在这里使用") }); } else if let Some(w) = who { d = d.note(tr!("`{w}` keeps the borrow alive", "`{w}` 让这个借用一直有效")); } }
            }
            None => d = d.note(tr!("both are used in the same call", "它们用在同一次调用里")),
        }
        // `let old = self.items` 接着 `self.items = []`
        if !l.mutable && a == Acc::Write && !looping && l.place == *pl && h.map_or(false, |h| self.who(h).is_some()) {
            let x = self.p.sm.snippet(sp);
            d = d.help(tr!("to take the old value and put a new one in its place: `let old = replace(mut {x}, …)`", "想拿走旧值、换上新值：`let old = replace(mut {x}, 新值)`"));
        }
        if !l.mutable && matches!(a, Acc::Write | Acc::Borrow(true) | Acc::Move) && !looping && self.implements("Copy", self.pty(&l.place)) && h.map_or(false, |h| self.who(h).is_some()) { d = d.help(tr!("if a snapshot is enough, copy it when it is borrowed: `.copy()`", "如果只需要当时的内容，在借出的地方用 `.copy()` 复制一份")); }
        self.p.err(d);
    }
    /// 这个临时值是不是某个闭包的捕获环境
    fn env_of(&self, l: L) -> Option<&Body> {
        self.b.blocks.iter().flat_map(|b| &b.st).find_map(|s| match &s.kind { SK::Assign(_, Rv::Closure(c, Some(e), false)) if *e == l => Some(&*self.b.closures[*c]), _ => None })
    }
    fn err_dead(&self, at: (B, usize), l: &Loan, h: L, sp: Span) {
        if let Some(c) = self.env_of(l.place.local) {
            let n = c.captures.iter().find(|c| c.1 == Cap::Ref).map_or(String::new(), |c| c.0.to_string());
            let mut d = Diag::error("E0404", c.span, tr!("this closure outlives the variables it uses: it only borrows `{n}`", "这个闭包比它用到的变量活得更久：它只是借用了 `{n}`"))
                .maybe(tr!("let the closure own what it uses: `own ... => ...`", "让闭包自己带走用到的值：在前面加 `own`"), c.span.start(), "own ");
            if h != 0 { if let Some(u) = self.next_use(at, h) { d = d.label(u, tr!("still used here", "之后还在这里使用")); } }
            self.p.err(d);
            return;
        }
        let n = self.say(&l.place, l.span);
        let root = &self.b.locals[l.place.local as usize];
        if h == 0 || self.returned(at, h) {
            let mut d = Diag::error("E0404", l.span, if root.name.is_some() { tr!("this returns a borrow of {n}, which is gone once the function returns", "返回了 {n} 的借用，但函数返回时它就不存在了") } else { tr!("this returns a borrow of a temporary value, which is gone once the function returns", "返回了临时值的借用，但函数返回时它就不存在了") });
            if let Some(h) = self.look_help(self.lent_ty(l)) { d = d.help(h); }
            else if self.b.kind == BodyKind::Fn { if let Some(r) = &self.p.func(self.b.f).decl.ret { if let TyKindX::Ref(_, _, t) = &r.kind { let t = self.p.sm.snippet(t.span).to_string(); d = d.maybe(tr!("return an owned value: `-> {t}`", "改为返回拥有的值：`-> {t}`"), r.span, t); } } }
            else { d = d.help(tr!("return an owned value, e.g. with `.copy()`", "返回拥有的值，例如加上 `.copy()`")); }
            self.p.err(d);
            return;
        }
        let who = self.who(h);
        let mut d = Diag::error("E0403", l.span, if root.name.is_some() { tr!("{n} does not live long enough", "{n} 活得不够久") } else { tr!("this temporary value is gone at the end of the statement", "这个临时值在语句结束时就消失了") }).here(tr!("borrowed here", "在这里借出"));
        if root.name.is_some() && sp != l.span { let e = sp.end(); let e = Span { lo: e.lo.saturating_sub(1), ..e }; d = d.label(e, tr!("{n} is freed here", "{n} 在这里被释放")); }
        if let Some(u) = self.next_use(at, h) { if u != l.span { d = d.label(u, match who { Some(w) => tr!("`{w}` still uses it here", "`{w}` 之后还在这里使用它"), None => tr!("still used here", "之后还在这里使用") }); } }
        else if let (Some(w), true) = (who, self.b.params.contains(&h) || h as usize >= self.b.locals.len()) { d = d.note(tr!("it is stored in `{w}`, which belongs to the caller and is still used after this function returns", "它被存进了 `{w}`，而 `{w}` 属于调用者，函数返回之后还会用到")); }
        if let Some(h) = self.look_help(self.lent_ty(l)) { d = d.help(h); }
        else if root.name.is_none() { d = d.help(tr!("give the value a name first, so that it lives as long as the name", "先用 `let` 给它起个名字，它就会和名字活得一样久")); }
        self.p.err(d);
    }
    /// h 的内容随后只是流向返回值
    fn returned(&self, at: (B, usize), h: L) -> bool {
        let k = &self.b.blocks[at.0 as usize];
        k.st[at.1..].iter().any(|st| matches!(&st.kind, SK::Assign(d, r) if d.local == 0 && r.operands().iter().any(|o| o.place().map_or(false, |p| p.local == h))))
    }
}
/// `Cell[ref str]`：里面随时可能被换掉，不能放借用
pub fn caged_err(p: &Program, t: Ty, at: Span) -> Diag {
    let (n, s) = (if let TyKind::Adt(a, _) = t.kind() { p.adt(*a).name } else { Sym::new("Cell") }, p.show(t));
    Diag::error("E0412", at, tr!("`{n}` cannot hold borrows: `{s}`", "`{n}` 里不能放借用：`{s}`"))
        .note(tr!("what is inside can be replaced through any read-only borrow, so the compiler could not keep track of what it borrows", "里面的内容可以通过任何一个只读借用换掉，编译器无法跟踪它借了谁"))
        .help(tr!("store a copy, an index, or share ownership with `Shared[T]`", "存一份拷贝、一个下标，或者用 `Shared[T]` 共享所有权"))
}
