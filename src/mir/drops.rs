//! 初始化/移动数据流，以及据此展开析构（静态能确定的不产生运行时标志）。
use super::*;

#[derive(Clone, PartialEq, Debug, Default)]
pub struct Bits(pub Vec<u64>);
impl Bits {
    pub fn new(n: usize) -> Bits { Bits(vec![0; (n + 63) / 64]) }
    #[inline] pub fn get(&self, i: usize) -> bool { self.0[i / 64] >> (i % 64) & 1 == 1 }
    #[inline] pub fn set(&mut self, i: usize, v: bool) { if v { self.0[i / 64] |= 1 << (i % 64) } else { self.0[i / 64] &= !(1 << (i % 64)) } }
    pub fn union(&mut self, o: &Bits) -> bool { let mut c = false; for (a, b) in self.0.iter_mut().zip(&o.0) { let n = *a | b; c |= n != *a; *a = n; } c }
    pub fn iter(&self) -> impl Iterator<Item = usize> + '_ { self.0.iter().enumerate().flat_map(|(i, w)| { let mut w = *w; std::iter::from_fn(move || if w == 0 { None } else { let b = w.trailing_zeros() as usize; w &= w - 1; Some(i * 64 + b) }) }) }
    pub fn is_empty(&self) -> bool { self.0.iter().all(|w| *w == 0) }
}

/// 移动路径：每个可能被单独移走的位置一个节点
pub struct Node { pub place: Place, pub parent: Option<usize>, pub kids: Vec<usize>, pub ty: Ty }
#[derive(Clone, PartialEq)]
pub struct State { /** 可能已初始化 */ pub init: Bits, /** 可能未初始化或已移走 */ pub gone: Bits }
pub struct Moves { pub nodes: Vec<Node>, pub root: Vec<Option<usize>>, pub entry: Vec<Option<State>>, pub order: Vec<B> }

impl Moves {
    pub fn new(p: &Program, b: &Body) -> Moves {
        let mut m = Moves { nodes: vec![], root: vec![None; b.locals.len()], entry: vec![None; b.blocks.len()], order: rpo(&b.blocks) };
        for (i, l) in b.locals.iter().enumerate() {
            if !p.is_plain(l.ty, &b.env) { m.root[i] = Some(m.nodes.len()); m.nodes.push(Node { place: Place::local(i as L), parent: None, kids: vec![], ty: l.ty }); }
        }
        // 没有要析构的局部变量时也要算出每个块的状态：移动检查靠它判断哪些块能到达
        for bi in 0..m.order.len() {
            let bb = m.order[bi];
            for st in &b.blocks[bb as usize].st {
                for o in st.kind.operands() { if let Operand::Move(pl) = o { m.add(p, b, pl); } }
                if let SK::Drop(pl) | SK::Forget(pl) = &st.kind { m.add(p, b, pl); }
            }
        }
        m.solve(b);
        m
    }
    fn add(&mut self, p: &Program, b: &Body, pl: &Place) {
        if pl.has_deref() { return; }
        let Some(mut n) = self.root[pl.local as usize] else { return };
        let mut k = 0;
        while k < pl.proj.len() {
            // Variant + Field 作为一步
            let step = if matches!(pl.proj[k], Proj::Variant(_)) { 2 } else { 1 };
            let next = Place { local: pl.local, proj: pl.proj[..k + step].to_vec(), span: pl.span };
            n = match self.nodes[n].kids.iter().find(|c| self.nodes[**c].place == next) {
                Some(c) => *c,
                None => {
                    let ty = b.place_ty(p, &next);
                    let c = self.nodes.len();
                    self.nodes.push(Node { place: next, parent: Some(n), kids: vec![], ty });
                    self.nodes[n].kids.push(c);
                    c
                }
            };
            k += step;
        }
    }
    /// 最深的、是 pl 前缀的节点；第二个返回值表示是否正好相等
    pub fn find(&self, pl: &Place) -> Option<(usize, bool)> {
        let mut n = self.root[pl.local as usize]?;
        'a: loop {
            let len = self.nodes[n].place.proj.len();
            if len == pl.proj.len() { return Some((n, true)); }
            for c in &self.nodes[n].kids { let q = &self.nodes[*c].place.proj; if q.len() <= pl.proj.len() && pl.proj[..q.len()] == q[..] { n = *c; continue 'a; } }
            return Some((n, false));
        }
    }
    pub fn subtree(&self, n: usize, f: &mut dyn FnMut(usize)) { f(n); for c in &self.nodes[n].kids { self.subtree(*c, f); } }
    fn mark(&self, s: &mut State, pl: &Place, init: bool) {
        if pl.has_deref() { return; }
        if let Some((n, true)) = self.find(pl) { self.subtree(n, &mut |i| { s.init.set(i, init); s.gone.set(i, !init); }); }
    }
    pub fn apply(&self, s: &mut State, k: &SK) {
        for o in k.operands() { if let Operand::Move(p) = o { self.mark(s, p, false); } }
        match k {
            SK::Assign(d, r) => { if let Rv::Closure(_, Some(e), true) = r { self.mark(s, &Place::local(*e), false); } self.mark(s, d, true) }
            SK::Call(d, _, _) => self.mark(s, d, true),
            SK::Drop(p) | SK::Forget(p) => self.mark(s, p, false),
            SK::Dead(l) => self.mark(s, &Place::local(*l), false),
        }
    }
    fn solve(&mut self, b: &Body) {
        let n = self.nodes.len();
        let mut s = State { init: Bits::new(n), gone: Bits::new(n) };
        for i in 0..n { s.gone.set(i, true); }
        for l in &b.params { self.mark(&mut s, &Place::local(*l), true); }
        self.entry[0] = Some(s);
        loop {
            let mut changed = false;
            for i in 0..self.order.len() {
                let bb = self.order[i] as usize;
                let Some(mut s) = self.entry[bb].clone() else { continue };
                for st in &b.blocks[bb].st { self.apply(&mut s, &st.kind); }
                for t in succs(&b.blocks[bb].term) {
                    match &mut self.entry[t as usize] {
                        None => { self.entry[t as usize] = Some(s.clone()); changed = true; }
                        Some(e) => { changed |= e.init.union(&s.init); changed |= e.gone.union(&s.gone); }
                    }
                }
            }
            if !changed { break; }
        }
    }
}

struct Elab<'a> { p: &'a Program, m: &'a Moves, b: &'a mut Body, flags: Map<usize, L>, out: Vec<BB>, cur: usize }

/// 展开析构：去掉已移走的，给不确定的加标志
pub fn elaborate(p: &Program, b: &mut Body) {
    for i in 0..b.closures.len() { let mut c = std::mem::replace(&mut b.closures[i], Rc::new(empty())); elaborate(p, Rc::get_mut(&mut c).unwrap()); b.closures[i] = c; }
    let m = Moves::new(p, b);
    if m.nodes.is_empty() { return; }
    let old = std::mem::take(&mut b.blocks);
    let n = old.len();
    let mut e = Elab { p, m: &m, b, flags: Map::default(), out: (0..n).map(|_| BB { st: vec![], term: Term::Unreachable, span: Span::default() }).collect(), cur: 0 };
    for bb in &m.order {
        e.cur = *bb as usize;
        let src = &old[*bb as usize];
        let mut s = m.entry[*bb as usize].clone().unwrap();
        for st in &src.st {
            if let SK::Drop(pl) = &st.kind { e.drop(pl, &s, st.span); } else { e.out[e.cur].st.push(st.clone()); }
            m.apply(&mut s, &st.kind);
        }
        let c = e.cur;
        e.out[c].term = src.term.clone();
        e.out[c].span = src.span;
    }
    let (flags, mut out) = (e.flags, e.out);
    if !flags.is_empty() {
        // 维护标志：初始化后置真，移走后置假
        for bb in &mut out {
            let mut v = vec![];
            for st in std::mem::take(&mut bb.st) {
                let mut sets: Vec<(L, bool)> = vec![];
                {
                    let mut touch = |pl: &Place, on: bool| if !pl.has_deref() { if let Some((n, true)) = m.find(pl) { m.subtree(n, &mut |i| if let Some(f) = flags.get(&i) { sets.push((*f, on)); }); } };
                    for o in st.kind.operands() { if let Operand::Move(p) = o { touch(p, false); } }
                    match &st.kind {
                        SK::Assign(d, r) => { if let Rv::Closure(_, Some(e), true) = r { touch(&Place::local(*e), false); } touch(d, true) }
                        SK::Call(d, _, _) => touch(d, true),
                        SK::Drop(p) | SK::Forget(p) => touch(p, false),
                        _ => {}
                    }
                }
                let sp = st.span;
                v.push(st);
                for (f, on) in sets { v.push(St { kind: SK::Assign(Place::local(f), Rv::Use(Operand::bool(on))), span: sp }); }
            }
            bb.st = v;
        }
        let mut init: Vec<St> = flags.iter().map(|(n, f)| { let on = b.params.contains(&m.nodes[*n].place.local); St { kind: SK::Assign(Place::local(*f), Rv::Use(Operand::bool(on))), span: b.span } }).collect();
        init.append(&mut out[0].st);
        out[0].st = init;
    }
    b.blocks = out;
}
fn empty() -> Body { Body { f: FnId(0), kind: BodyKind::Fn, name: String::new(), span: Span::default(), locals: vec![], params: vec![], sig: vec![], ret: Ty::unit(), blocks: vec![], closures: vec![], env: Rc::new(vec![]), track_caller: false, captures: vec![], once: false, could_own: false } }

impl<'a> Elab<'a> {
    fn push(&mut self, k: SK, span: Span) { self.out[self.cur].st.push(St { kind: k, span }); }
    fn flag(&mut self, n: usize) -> L {
        if let Some(f) = self.flags.get(&n) { return *f; }
        self.b.locals.push(Local { ty: Ty::bool(), name: None, span: self.b.span, alias: false, mutable: false, scope: self.b.span });
        let l = self.b.locals.len() as L - 1;
        self.flags.insert(n, l);
        l
    }
    fn emit(&mut self, pl: &Place, n: usize, s: &State, span: Span) {
        if !s.init.get(n) { return; }
        if !s.gone.get(n) { self.push(SK::Drop(pl.clone()), span); return; }
        let f = self.flag(n);
        let d = self.out.len();
        self.out.push(BB { st: vec![St { kind: SK::Drop(pl.clone()), span }], term: Term::Goto(d as B + 1), span });
        self.out.push(BB { st: vec![], term: Term::Unreachable, span });
        let c = self.cur;
        self.out[c].term = Term::If(Operand::Copy(Place::local(f)), d as B, d as B + 1);
        self.out[c].span = span;
        self.cur = d + 1;
    }
    fn drop(&mut self, pl: &Place, s: &State, span: Span) {
        if pl.has_deref() { self.push(SK::Drop(pl.clone()), span); return; }
        let Some((n, exact)) = self.m.find(pl) else { return };
        if !exact { return self.emit(pl, n, s, span); }
        self.node(n, s, span);
    }
    fn node(&mut self, n: usize, s: &State, span: Span) {
        let node = &self.m.nodes[n];
        if !self.p.needs_drop(node.ty) { return; }
        let (mut any_init, mut any_gone) = (false, false);
        self.m.subtree(n, &mut |i| { any_init |= s.init.get(i); any_gone |= s.gone.get(i); });
        if !any_init { return; }
        let variant = node.kids.iter().any(|k| matches!(self.m.nodes[*k].place.proj[node.place.proj.len()], Proj::Variant(_)));
        let uniform = { let (i0, g0) = (s.init.get(n), s.gone.get(n)); let mut u = true; self.m.subtree(n, &mut |i| u &= s.init.get(i) == i0 && s.gone.get(i) == g0); u };
        // 枚举的内容被搬走时总是紧跟一个整体的 Forget，所以这里只需看整体
        if node.kids.is_empty() || variant || !any_gone || uniform && self.same_flag(n) { let pl = node.place.clone(); return self.emit(&pl, n, s, span); }
        // 部分字段被移走：逐个字段处理
        let tys = self.p.field_tys(node.ty, 0);
        for (i, t) in tys.iter().enumerate() {
            let f = node.place.field(i as u32);
            match node.kids.iter().find(|k| self.m.nodes[**k].place == f) {
                Some(k) => self.node(*k, s, span),
                None => if self.p.needs_drop(*t) { self.emit(&f, n, s, span); },
            }
        }
    }
    /// 子节点从不单独移动（只随整体变化）时可以共用标志
    fn same_flag(&self, n: usize) -> bool { self.m.nodes[n].kids.is_empty() }
}
