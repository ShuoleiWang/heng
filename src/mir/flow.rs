//! 只看签名能知道的数据流：调用一个函数时，实参里带着的借用可能流到返回值、别的实参，或者以后再也看不见的地方。
//!
//! 调用者按它推算，函数体则被检查不超出它，所以两边都不必看对方的代码；特征的实现还要服从特征里写的签名。
use super::*;
use crate::sema::infer::Infer;
use crate::sema::shape::*;
use std::cell::RefCell;

#[derive(Default)]
pub struct Cache {
    shapes: RefCell<Map<Ty, Shape>>,
    targets: RefCell<Map<Ty, Option<Rc<Vec<Ty>>>>>,
    owns: RefCell<Map<(Ty, Ty), bool>>,
    fns: RefCell<Map<Ty, Option<Rc<Vec<Ty>>>>>,
    flows: RefCell<Map<FnId, Rc<Flow>>>,
    ports: RefCell<Map<TraitId, Ports>>,
    opaque: RefCell<Map<Ty, Option<Rc<Vec<Ty>>>>>,
    dups: RefCell<Option<Rc<Vec<Hold>>>>,
}

/// 通过一个特征的方法，东西能进出它的实现者：特征的第 i 个参数用第 i 位表示。`keep` 是 `into` 中拿走的（`own`、`mut`），其余只是看看
#[derive(Clone, Copy, Default)]
struct Ports { into: u64, keep: u64, out: u64, yields: bool, yields_mut: bool, accepts: bool, accepts_fns: bool, /** 交得出闭包或 `dyn` */ boxes: bool }

/// 泛型参数之间的联系，来自约束和闭包的类型
#[derive(Default)]
pub struct Links {
    /// 从一个泛型参数的值里可能得到、或者能把它交给哪些泛型参数的值（至少经过一步）
    hops: Vec<u64>,
    /// 只读地借来一个值，能从它直接得到什么
    soft: Vec<u64>,
    /// 同 `hops`，但不算只是给特征方法看看的
    kept: Vec<u64>,
    /// 从它的值能得到类型里写明的借用 / 可变借用的（经由特征的方法，或者闭包）
    pub yields: u64,
    pub yields_mut: u64,
    /// 反过来，写明的借用能装进它的值的：`fn(mut T, ref str)`、`fn(ref str) -> T`；闭包和 `dyn` 能装进去的
    pub accepts: u64,
    pub accepts_fns: u64,
    /// 这些泛型参数的值来自收下了闭包或 `dyn` 的闭包（特征）：`fn(own dyn Named) -> U`，`U` 里可能就是那个 `dyn`
    pub wraps: u64,
    /// 特征方法会收下别的泛型参数的值的；其中会拿走的
    takes: u64,
    keeps: u64,
    copies: u64,
    /// `Send`：里面不可能带着借用
    pub free: u64,
}
fn gens(p: &Program, t: Ty) -> u64 { let h = p.look(t).all(); h.gens | h.calls }
/// 约束里写着其中某个特征的泛型参数（`where` 里的约束都记在最后一个泛型参数上，所以要看全部）
fn bounded(p: &Program, generics: &[GenericDef], names: &[&str]) -> u64 {
    let is = |t: TraitId| names.iter().any(|n| p.lang.traits.get(n).map_or(false, |x| t == *x || p.supers_contain(t, *x)));
    generics.iter().flat_map(|g| &g.bounds).filter(|b| is(b.id)).fold(0, |m, b| if let TyKind::Param(i, _) = b.args[0].kind() { m | bit(*i) } else { m })
}

impl Links {
    /// 从第 `from` 个起的泛型参数的约束，加上各参数类型里的闭包
    fn new(p: &Program, generics: &[GenericDef], from: usize, params: &[ParamDef]) -> Links {
        let n = generics.len().min(64);
        let mut l = Links { hops: vec![0; n], soft: vec![0; n], kept: vec![0; n], ..Links::default() };
        // 0 = 只是看看，1 = 会拿走，2 = 看看就能得到
        let mut edge = |from: u64, to: u64, k: u8| for i in 0..n {
            if from >> i & 1 == 0 { continue; }
            l.hops[i] |= to;
            if k > 0 { l.kept[i] |= to; }
            if k > 1 { l.soft[i] |= to; }
        };
        let (mut yields, mut yields_mut, mut accepts, mut accepts_fns, mut takes, mut keeps, mut wraps) = (0, 0, 0, 0, 0, 0, 0);
        let mut scan = |t: Ty| {
            let Some(all) = p.opaque(t) else {
                let m = gens(p, t);
                edge(m, m, 2);
                for x in [&mut yields, &mut yields_mut, &mut accepts, &mut accepts_fns, &mut wraps] { *x |= m; }
                return;
            };
            for t in all.iter() {
                // 放得进去的、其中能留下来的、拿得出来的
                let (mut into, mut kept, mut out) = (Hold::default(), Hold::default(), Hold::default());
                match t.kind() {
                    // 闭包的参数会变成它的返回值，也可能被存进它的 `mut` 参数
                    TyKind::Fn(ps, r) => {
                        out = p.look(*r).all();
                        for (m, t) in ps { let h = p.look(*t).all(); into.add(h); if *m != Mode::Ref { kept.add(h); } if *m == Mode::Mut { out.add(h); } }
                        let (i, o) = (into.gens | into.calls, out.gens | out.calls);
                        edge(i, o, 2);
                        if out.explicit() { yields |= i; }
                        if out.muts { yields_mut |= i; }
                        // 泛型参数的值里可能有可变借用、`Cell`，所以不是 `mut` 的参数也收得下
                        if into.refs { accepts |= i | o; }
                        if kept.fns || kept.dyns { accepts_fns |= i | o; }
                        if into.fns || into.dyns || into.call_refs { wraps |= o; }
                    }
                    // `dyn Conv[T, U]`：里面可能放着这些泛型参数的值，经由特征的方法进出
                    TyKind::Dyn(tr, v) => {
                        let s = p.ports(*tr);
                        for (i, x) in v.iter().enumerate() {
                            let (h, b) = (p.look(*x).all(), bit(i as u32 + 1));
                            into.add(h);
                            if s.keep & b != 0 { kept.add(h); }
                            if s.out & b != 0 { out.add(h); }
                        }
                        let (i, o) = (into.gens | into.calls, out.gens | out.calls);
                        edge(i, o, 2);
                        if s.yields || out.explicit() { yields |= i; }
                        if s.yields_mut || out.muts { yields_mut |= i; }
                        if s.accepts || into.refs { accepts |= o; }
                        if s.accepts_fns || kept.fns || kept.dyns { accepts_fns |= o; wraps |= o; }
                    }
                    _ => {}
                }
            }
        };
        for q in params { scan(q.ty); }
        for b in generics[from.min(generics.len())..].iter().flat_map(|g| &g.bounds) { for x in b.args.iter().skip(1) { scan(*x); } }
        for g in &generics[from.min(generics.len())..] {
            for b in &g.bounds {
                let s = p.ports(b.id);
                let me = gens(p, b.args[0]);
                let (mut y, mut ym, mut a, mut af, mut t, mut kt) = (s.yields, s.yields_mut, s.accepts, s.accepts_fns, false, false);
                for (i, x) in b.args.iter().enumerate().skip(1) {
                    let (sh, k) = (p.look(*x), bit(i as u32));
                    let h = sh.all();
                    let into = if s.into & k != 0 { h.gens | h.calls } else { 0 };
                    let mut keep = if s.keep & k != 0 { h.gens | h.calls } else { 0 };
                    if s.out & k != 0 {
                        edge(me, h.gens | h.calls, 2);
                        if s.accepts_fns { wraps |= h.gens | h.calls; }
                        // `Iterator[mut List[T]]`：交出的是可以往里存 T 的地方
                        keep |= sh.behind.gens | sh.closed.gens;
                        y |= h.explicit();
                        ym |= h.muts;
                        a |= sh.behind.refs;
                        af |= sh.behind.fns || sh.behind.dyns;
                    }
                    if s.into & k != 0 { a |= h.refs; af |= h.fns || h.dyns; }
                    if into != 0 { edge(into, me, 0); t = true; }
                    if keep != 0 { edge(keep, me, 1); t = true; kt = true; }
                }
                if y { yields |= me; }
                if ym { yields_mut |= me; }
                if a { accepts |= me; }
                if af { accepts_fns |= me; }
                if t || a || af { takes |= me; }
                if kt || a || af { keeps |= me; }
            }
        }
        l.copies = bounded(p, generics, &["Copy", "Plain"]);
        l.free = bounded(p, generics, &["Send"]);
        for h in [&mut l.hops, &mut l.kept] {
            loop {
                let old = h.clone();
                for i in 0..n { for j in 0..n { if h[i] >> j & 1 == 1 { h[i] |= old[j]; } } }
                if old == *h { break; }
            }
        }
        // 装进一个泛型参数的值之后，还可能跟着它到别的里面去
        let (accepts, accepts_fns, wraps) = (l.spread(accepts), l.spread(accepts_fns), l.spread(wraps));
        Links { yields, yields_mut, accepts, accepts_fns, wraps, takes, keeps, ..l }
    }
    fn step(t: &[u64], m: u64) -> u64 { t.iter().enumerate().fold(0, |r, (i, x)| if m >> i & 1 == 1 { r | x } else { r }) }
    pub fn hop(&self, m: u64) -> u64 { Self::step(&self.hops, m) }
    /// 从 a 出发（`gone` 是能带走的部分），能拿到手、再留下来的有哪些
    fn reach(&self, (a, gone): (Hold, Hold)) -> u64 { let m = gone.gens | Self::step(&self.soft, a.gens); m | Self::step(&self.kept, m) }
    pub fn spread(&self, m: u64) -> u64 { m | self.hop(m) }
}

pub struct Flow {
    modes: Vec<Mode>,
    /// 各参数的内容；第二个是经由里面的闭包得到、存进去的
    give: Vec<(Hold, Hold)>,
    /// 只读地借来，也能另得一份的那部分：`Shared` 指着的，`Cell` 里能换出来的
    dup: Vec<Hold>,
    take: Vec<Shape>,
    ret: Shape,
    pub links: Links,
    /// 返回值可能指向哪些参数本身
    pub addr: Vec<usize>,
    limit: Option<Vec<usize>>,
    pub lending: bool,
    pub unbound: bool,
    /// 特征里没有内容的方法：实现者不能让 `self` 的一部分流到它自己带着的可变借用后面
    bare: bool,
    /// 自己拥有 `dyn` 的参数：可以把它挪走，里面不带借用
    owned: Vec<bool>,
    /// 借来的 `dyn`，它的方法交得出闭包或新的 `dyn`，里面可能带着它自己的借用
    drain: Vec<bool>,
    /// 参数里的闭包会拿走什么：第几个参数（见 `Program::gulps`）、哪些泛型参数的值、有没有 `dyn`。它可能把它们留在自己捕获的地方
    gulp: Vec<Vec<(u64, u64, bool)>>,
}
impl Flow {
    fn of(p: &Program, f: FnId) -> Flow {
        let d = p.func(f);
        let links = Links::new(p, &d.generics, 0, &d.params);
        // 保证不带借用的泛型参数不用考虑
        let clean = |mut h: Hold| { h.gens &= !links.free; h.calls &= !links.free; h };
        let thread = d.decl.has_attr("thread");
        let mut shapes: Vec<Shape> = d.params.iter().map(|q| { let s = p.look(q.ty); Shape { open: clean(s.open), closed: clean(s.closed), behind: clean(s.behind), mixed: clean(s.mixed), ..s } }).collect();
        let lent = |q: &ParamDef| q.mode == Mode::Ref && matches!(q.ty.kind(), TyKind::Dyn(..));
        let give = d.params.iter().zip(&shapes).map(|(q, s)| {
            let h = s.all();
            // 交给线程的闭包已经检查过，不带借用
            if thread && matches!(q.ty.kind(), TyKind::Fn(..)) { return Default::default(); }
            (Hold { calls: 0, call_refs: false, views: h.views || lent(q), ..h }, Hold { gens: h.calls, refs: h.call_refs, fns: h.call_refs, dyns: h.call_refs, ..Hold::default() })
        }).collect();
        let owned = d.params.iter().zip(&shapes).map(|(q, s)| s.closed.dyns && !lent(q) || s.open.dyns && !s.open.views).collect();
        for (q, s) in d.params.iter().zip(&mut shapes) {
            if lent(q) { s.open.dyns = true; s.open.views = true; }
            if !s.open.views && !(q.mode != Mode::Mut && s.closed.dyns) { continue; }
            // 只读地借来的 `dyn` 换不掉，拿走的随后就没有了，除非里面有 `Cell`，或者它的方法收得下东西
            let fill = p.fillable(q.ty);
            if q.mode != Mode::Mut && !s.refill && !fill { s.closed.dyns = false; }
            if s.open.views && fill { s.closed.dyns = true; }
        }
        let drain = d.params.iter().zip(&shapes).map(|(q, s)| s.open.views && p.drains(q.ty)).collect();
        let gulp = d.params.iter().map(|q| p.gulps(q.ty)).collect();
        let s = p.look(d.ret);
        // 返回裸指针的（`fn raw(self) -> ptr[T]`）可以指向任何内容
        let raw = d.ret.any(&mut |t| matches!(t.kind(), TyKind::Ptr(_)));
        let dup = d.params.iter().map(|q| clean(if raw { p.look(q.ty).all() } else { p.dup(q.ty) })).collect();
        Flow {
            modes: d.params.iter().map(|q| q.mode).collect(), give, dup, take: shapes, ret: Shape { open: clean(s.open), closed: clean(p.fresh(d.ret)), behind: clean(s.behind), ..Shape::default() },
            addr: p.addr_origins(f), limit: d.origins.as_ref().map(|o| o.iter().map(|x| x.0).collect()),
            lending: d.decl.has_attr("lending"), unbound: d.kind == FnKind::Intrinsic || d.kind == FnKind::Extern || d.decl.has_attr("unbound"), links,
            bare: matches!(d.container, Container::Trait(_)) && d.decl.body.is_none(), owned, drain, gulp,
        }
    }
    /// 参数 j 的内容：全部，以及其中能带走的（可以整个搬走，或者能另得一份）
    fn from(&self, j: usize, calls: bool) -> [(Hold, Hold); 2] {
        let (a, c) = self.give[j];
        let gone = if self.modes[j] == Mode::Ref { let l = &self.links; let mut d = self.dup[j]; d.gens |= a.gens & (l.copies | l.yields); d } else { a };
        [(a, gone), if calls { (c, c) } else { Default::default() }]
    }
    /// 同上，但不算已经在看不见的地方的：放进去的时候检查过，那里没有借用
    fn from_open(&self, j: usize, calls: bool) -> [(Hold, Hold); 2] {
        let o = self.take[j].open;
        let [(a, g), c] = self.from(j, calls && (o.calls != 0 || o.call_refs));
        [(a.and(o), g.and(o)), c]
    }
    /// a 里的借用能不能到 k 里去；`gone` 是 a 里能带走的部分。k 里有借用时，可以借着它们而不带走
    fn can(&self, (a, gone): (Hold, Hold), k: Hold) -> bool {
        let l = &self.links;
        let gone = if k.refs { a } else { gone };
        (l.spread(gone.gens) | l.hop(a.gens)) & (k.gens | k.calls) != 0
            || (a.refs || a.dyns || l.spread(a.gens) & l.yields != 0) && (k.refs || k.fns)
            || (gone.fns || gone.gens != 0) && (k.fns || k.dyns)
            || a.dyns && k.dyns
            // 只读地借来，也能把里面写明的借用抄一份
            || self.packs((a, gone), k.gens | k.calls)
    }
    /// 类型里写明的借用、闭包能不能装进这些泛型参数的值
    fn packs(&self, (a, gone): (Hold, Hold), g: u64) -> bool { a.refs && g & self.links.accepts != 0 || (gone.fns || gone.dyns) && g & self.links.accepts_fns != 0 }
    /// 同上，k 在看不见的地方。类型里明写的借用不能放进去，所以不用考虑
    fn can_hide(&self, j: usize, a: (Hold, Hold), k: Hold) -> bool {
        self.links.reach(a) & (k.gens | k.calls) != 0 || (k.fns || k.dyns) && self.packable(j, a)
    }
    /// 参数 j 的这部分内容可能带着借用，又能装进 `dyn` 或闭包
    pub fn packable(&self, j: usize, (a, gone): (Hold, Hold)) -> bool { gone.fns || gone.gens != 0 || a.views && self.drain[j] }
    /// 参数 j 的内容里可能带着借用。已经在 `Cell`、`dyn` 里的不算：放进去的时候检查过
    pub fn brings(&self, j: usize) -> bool { self.from_open(j, true).iter().any(|a| a.0.any() || a.0.calls != 0) }
    /// `calls`：参数 j 里的闭包会不会把带着的借用交出来
    pub fn to_ret(&self, j: usize, calls: bool) -> bool {
        let r = self.ret.all();
        self.limit.as_ref().map_or(true, |l| l.contains(&j)) && (self.from(j, calls).iter().any(|a| self.can(*a, r)) || self.wrapped(j, calls, r))
    }
    /// 参数 j 的内容装进 `dyn` 或闭包，经过别的闭包，变成了 k 里泛型参数的值
    fn wrapped(&self, j: usize, calls: bool, k: Hold) -> bool { (k.gens | k.calls) & self.links.wraps != 0 && self.from_open(j, calls).iter().any(|a| self.packable(j, *a)) }
    /// 同上，成了返回值、存进了 `mut` 参数 k。那里的类型实际上是 `dyn` 时，就看不出来了
    pub fn ret_wrapped(&self, j: usize, calls: bool) -> bool { self.limit.as_ref().map_or(true, |l| l.contains(&j)) && self.wrapped(j, calls, self.ret.all()) }
    pub fn param_wrapped(&self, j: usize, k: usize, calls: bool) -> bool { self.modes[k] == Mode::Mut && self.wrapped(j, calls, self.take[k].all()) }
    pub fn to_ret_hidden(&self, j: usize, calls: bool) -> bool {
        self.limit.as_ref().map_or(true, |l| l.contains(&j)) && self.from_open(j, calls).iter().any(|a| self.can_hide(j, *a, self.ret.closed))
    }
    /// 直接存进 `mut` 参数 k
    pub fn to_param(&self, j: usize, k: usize, calls: bool) -> bool {
        self.modes[k] == Mode::Mut && (self.from(j, calls).iter().any(|a| self.can(*a, self.take[k].open)) || self.wrapped(j, calls, self.take[k].open))
    }
    /// 存进参数 k 里的可变借用所指的地方
    pub fn to_behind(&self, j: usize, k: usize, calls: bool) -> bool {
        self.modes[k] != Mode::Ref && self.from(j, calls).iter().any(|a| self.can(*a, self.take[k].behind) || self.within(*a, k))
    }
    /// k 里有泛型参数的值，它自己可能就带着可变借用：a 里的借用能不能存到那里去
    fn within(&self, a: (Hold, Hold), k: usize) -> bool {
        let (g, l) = (self.take[k].open.gens, &self.links);
        l.hop(a.0.gens) & g & l.takes != 0 || self.packs(a, g)
    }
    /// 存进参数 k 里看不见的地方
    pub fn to_hidden(&self, j: usize, k: usize, calls: bool) -> bool {
        let (c, g, l) = (self.take[k].closed, self.take[k].open.gens, &self.links);
        // 已经在 `dyn` 里的可以整个挪走：它不带借用，但函数里要看得出它去了哪里
        self.owned[j] && (c.dyns || g & l.accepts_fns != 0)
            || self.from_open(j, calls).iter().any(|a| self.can_hide(j, *a, c) || l.reach(*a) & g & l.keeps != 0 || a.1.fns && g & l.accepts_fns != 0)
    }
    /// 装进 `dyn` 交给 k 里的闭包，由它留下来。`takes`：那里的闭包实际上有哪些参数是 `dyn`。
    /// 第一个：这个函数自己装的；第二个：泛型参数的值，它在调用者那里就已经是 `dyn`
    pub fn to_closure(&self, j: usize, k: usize, calls: bool, takes: u64) -> (bool, bool) {
        let mut r = (false, false);
        for (_, g, dyns) in self.gulp[k].iter().filter(|x| x.0 & takes != 0) {
            let a = self.from_open(j, calls);
            r.0 |= *dyns && a.iter().any(|a| self.packable(j, *a));
            r.1 |= *dyns && self.owned[j] || a.iter().any(|a| self.links.reach(*a) & g != 0);
        }
        r
    }
    /// 写明的借用装进 k 里泛型参数的值；它其实是 `dyn` 时，类型就看不出来了
    pub fn to_dyn(&self, j: usize, k: usize, calls: bool) -> bool {
        self.modes[k] != Mode::Ref && self.take[k].open.gens & self.links.accepts != 0 && self.from(j, calls).iter().any(|a| a.0.refs)
    }
    /// 从签名看得出参数 j 的内容可能留在调用者的变量 k 里
    pub fn to_mut(&self, j: usize, k: usize) -> bool { self.to_param(j, k, true) || self.to_behind(j, k, true) || self.to_kept(j, k) }
    /// 同上，只看那些类型上看不出来的地方
    pub fn to_kept(&self, j: usize, k: usize) -> bool { let c = self.to_closure(j, k, true, !0); self.to_hidden(j, k, true) || c.0 || c.1 }
    /// 参数 k 的一部分内容存进它自己的可变借用所指的地方：`self.out.push(self.word)`
    pub fn self_behind(&self, k: usize) -> bool { let a = (self.give[k].0, self.give[k].0); self.modes[k] != Mode::Ref && (self.can(a, self.take[k].mixed) || !(self.bare && k == 0) && self.within(a, k)) }
}

impl Program {
    pub fn look(&self, t: Ty) -> Shape {
        if let Some(s) = self.flow.shapes.borrow().get(&t) { return *s; }
        let s = self.shape(t);
        self.flow.shapes.borrow_mut().insert(t, s);
        s
    }
    /// 只读地借来一个 t，能从里面另得一份什么：复制 `Shared` 得到同一份内容；`Cell` 里的可以换出来
    fn dup(&self, t: Ty) -> Hold {
        if self.flow.dups.borrow().is_none() { let d = self.dup_adts(); *self.flow.dups.borrow_mut() = Some(Rc::new(d)); }
        let d = self.flow.dups.borrow().clone().unwrap();
        self.dup_with(&d, t)
    }
    fn dup_with(&self, d: &[Hold], t: Ty) -> Hold {
        let mut r = self.look(t).closed;
        match t.kind() {
            TyKind::Ptr(x) => r.add(self.look(*x).all()),
            TyKind::Tuple(v) => for x in v { r.add(self.dup_with(d, *x)); },
            TyKind::Adt(a, v) => {
                r.add(Hold { gens: 0, calls: 0, ..d[a.i()] });
                for (i, x) in v.iter().enumerate() { r.add(if d[a.i()].gens & bit(i as u32) != 0 { self.look(*x).all() } else { self.dup_with(d, *x) }); }
            }
            _ => {}
        }
        r
    }
    /// 每个类型：哪些泛型参数不要求能复制，类型本身却能复制
    fn dup_adts(&self) -> Vec<Hold> {
        let copy = self.lang_trait("Copy");
        let mut d: Vec<Hold> = self.adts.iter().enumerate().map(|(i, a)| {
            let args: Vec<Ty> = a.generics.iter().enumerate().map(|(k, g)| Ty::new(TyKind::Param(k as u32, g.name))).collect();
            let me = Ty::new(TyKind::Adt(AdtId(i as u32), args.clone()));
            let mut h = Hold::default();
            for k in 0..args.len() {
                let env = a.generics.iter().enumerate().map(|(j, g)| GenericDef { name: g.name, bounds: if j == k { vec![] } else { vec![TraitRef { id: copy, args: vec![args[j]] }] }, ..g.clone() }).collect();
                if Infer::new(self, env).implements("Copy", me) { h.gens |= bit(k as u32); }
            }
            h
        }).collect();
        loop {
            let mut changed = false;
            for i in 0..d.len() {
                let mut h = d[i];
                // 裸指针字段由类型自己的方法管理
                for f in self.adts[i].variants.iter().flat_map(|v| &v.fields) { if !matches!(f.ty.kind(), TyKind::Ptr(_)) { h.add(self.dup_with(&d, f.ty)); } }
                changed |= h != d[i];
                d[i] = h;
            }
            if !changed { return d; }
        }
    }
    /// 返回值里新造出来的、看不见内容的地方：借用后面的是早就有的
    fn fresh(&self, t: Ty) -> Hold {
        let mut r = Hold::default();
        match t.kind() {
            TyKind::Tuple(v) => for x in v { r.add(self.fresh(*x)); },
            TyKind::Dyn(..) => r.dyns = true,
            TyKind::Adt(a, v) => {
                let s = self.adt(*a).shape;
                r = Hold { gens: 0, calls: 0, ..s.closed };
                for (i, x) in v.iter().enumerate() {
                    if s.closed.gens & bit(i as u32) != 0 { r.add(self.look(*x).all()); }
                    if s.open.gens & bit(i as u32) != 0 { r.add(self.fresh(*x)); }
                }
            }
            _ => {}
        }
        r
    }
    pub fn flow_of(&self, f: FnId) -> Rc<Flow> {
        if let Some(x) = self.flow.flows.borrow().get(&f) { return x.clone(); }
        let x = Rc::new(Flow::of(self, f));
        self.flow.flows.borrow_mut().insert(f, x.clone());
        x
    }
    fn ports(&self, t: TraitId) -> Ports {
        if let Some(x) = self.flow.ports.borrow().get(&t) { return *x; }
        // 特征的方法又约束到它自己时，先按最坏的情况算
        self.flow.ports.borrow_mut().insert(t, Ports { into: !0, keep: !0, out: !0, yields: true, yields_mut: true, accepts: true, accepts_fns: true, boxes: true });
        let mut r = Ports::default();
        let d = self.tr(t);
        for f in &d.methods {
            let m = self.func(*f);
            // 有默认内容的方法由别的方法拼成；实现者另写一份时，也要服从同样的签名
            if m.decl.body.is_some() { continue; }
            let skip = m.has_self as usize;
            let l = Links::new(self, &m.generics, m.parent_count, &m.params[skip..]);
            for q in &m.params[skip..] {
                let s = self.look(q.ty);
                let h = s.all();
                let g = l.spread(h.gens | h.calls);
                r.into |= g;
                if q.mode != Mode::Ref { r.keep |= g; }
                if q.mode == Mode::Mut { r.out |= g; r.yields |= h.explicit(); r.boxes |= h.fns || h.dyns; }
                r.accepts |= q.mode == Mode::Own && h.refs || g & l.yields != 0;
                r.accepts_fns |= q.mode == Mode::Own && (h.fns || h.dyns) || g & l.yields != 0;
            }
            let s = self.look(m.ret);
            let h = s.all();
            r.out |= h.gens | h.calls;
            r.into |= s.closed.gens | s.behind.gens;
            r.keep |= s.closed.gens | s.behind.gens;
            r.yields |= h.explicit();
            r.yields_mut |= h.muts;
            r.boxes |= h.fns || h.dyns;
        }
        for s in &d.supers {
            let q = self.ports(s.id);
            r.yields |= q.yields; r.yields_mut |= q.yields_mut; r.accepts |= q.accepts; r.accepts_fns |= q.accepts_fns; r.boxes |= q.boxes;
            for (i, x) in s.args.iter().enumerate().skip(1) {
                let h = self.look(*x).all();
                if q.into & bit(i as u32) != 0 { r.into |= h.gens | h.calls; r.accepts |= h.refs; r.accepts_fns |= h.fns || h.dyns; }
                if q.keep & bit(i as u32) != 0 { r.keep |= h.gens | h.calls; }
                if q.out & bit(i as u32) != 0 { r.out |= h.gens | h.calls; r.yields |= h.explicit(); r.yields_mut |= h.muts; r.boxes |= h.fns || h.dyns; }
            }
        }
        self.flow.ports.borrow_mut().insert(t, r);
        r
    }
    /// 里面的 `dyn` 有没有方法能把闭包、`dyn` 或泛型参数的值收下来
    fn fillable(&self, t: Ty) -> bool {
        let one = |x: &Ty| matches!(x.kind(), TyKind::Dyn(tr, v) if { let s = self.ports(*tr); s.accepts_fns || (0..v.len()).any(|i| s.keep & bit(i as u32 + 1) != 0) });
        self.opaque(t).map_or(true, |v| v.iter().any(one))
    }
    /// 里面的 `dyn` 有没有方法交出闭包或 `dyn`
    fn drains(&self, t: Ty) -> bool {
        let one = |x: &Ty| matches!(x.kind(), TyKind::Dyn(tr, v) if { let s = self.ports(*tr); s.boxes || v.iter().enumerate().any(|(i, x)| { let h = self.look(*x).all(); s.out & bit(i as u32 + 1) != 0 && (h.fns || h.dyns) }) });
        self.opaque(t).map_or(true, |v| v.iter().any(one))
    }
    /// 里面的闭包会拿走（或能改）的参数：是第几个（一位表示一个；藏在字段等处的闭包对不上号，一律算最后一位），
    /// 可能是哪些泛型参数的值，有没有 `dyn`
    fn gulps(&self, t: Ty) -> Vec<(u64, u64, bool)> {
        let Some(v) = self.opaque(t) else { return vec![(!0, gens(self, t), true)] };
        let mut r = vec![];
        for x in v.iter() { if let TyKind::Fn(ps, _) = x.kind() { for (i, (m, a)) in ps.iter().enumerate() {
            if *m == Mode::Ref { continue; }
            let s = self.look(*a);
            let h = s.all();
            r.push((if *x == t { bit(i as u32) } else { 1 << 63 }, h.gens | h.calls, s.closed.dyns));
        } } }
        r
    }
    /// 里面的闭包会拿走的 `dyn`：其中一个的类型，以及是哪些参数
    pub fn gulped(&self, t: Ty) -> Option<(Ty, u64)> {
        let Some(v) = self.opaque(t) else { return Some((t, !0)) };
        let mut r = None;
        for x in v.iter() { if let TyKind::Fn(ps, _) = x.kind() { for (i, (m, a)) in ps.iter().enumerate() {
            if *m != Mode::Ref && self.look(*a).closed.dyns { r.get_or_insert((*a, 0)).1 |= if *x == t { bit(i as u32) } else { 1 << 63 }; }
        } } }
        r
    }
    /// t 的值里（包括各层字段）装着的闭包和 `dyn`；None = 太多了，数不清
    pub fn opaque(&self, t: Ty) -> Option<Rc<Vec<Ty>>> {
        if let Some(x) = self.flow.opaque.borrow().get(&t) { return x.clone(); }
        fn walk(p: &Program, t: Ty, out: &mut Vec<Ty>, seen: &mut Vec<Ty>) -> bool {
            match t.kind() {
                TyKind::Fn(ps, r) => { if out.contains(&t) { return true; } out.push(t); ps.iter().map(|x| x.1).chain([*r]).all(|x| walk(p, x, out, seen)) }
                TyKind::Dyn(_, v) => { if out.contains(&t) { return true; } out.push(t); v.iter().all(|x| walk(p, *x, out, seen)) }
                TyKind::Ref(_, x) | TyKind::Ptr(x) => walk(p, *x, out, seen),
                TyKind::Tuple(v) => v.iter().all(|x| walk(p, *x, out, seen)),
                TyKind::Adt(a, args) => {
                    if seen.contains(&t) { return true; }
                    if seen.len() > 200 { return false; }
                    seen.push(t);
                    p.adt(*a).variants.iter().flat_map(|v| &v.fields).all(|f| walk(p, f.ty.subst(args), out, seen))
                }
                _ => true,
            }
        }
        let mut v = vec![];
        let r = walk(self, t, &mut v, &mut vec![]).then(|| Rc::new(v));
        self.flow.opaque.borrow_mut().insert(t, r.clone());
        r
    }
    /// 类型里写明的借用都指向什么；None = 看不出来（闭包、`dyn`、裸指针做的视图）
    pub fn targets(&self, t: Ty) -> Option<Rc<Vec<Ty>>> {
        if let Some(x) = self.flow.targets.borrow().get(&t) { return x.clone(); }
        fn walk(p: &Program, t: Ty, out: &mut Vec<Ty>, seen: &mut Vec<Ty>) -> bool {
            match t.kind() {
                TyKind::Fn(..) | TyKind::Dyn(..) | TyKind::Error | TyKind::Infer(_) => false,
                TyKind::Ref(_, x) => { if !out.contains(x) { out.push(*x); } walk(p, *x, out, seen) }
                TyKind::Ptr(x) => walk(p, *x, out, seen),
                TyKind::Tuple(v) => v.iter().all(|x| walk(p, *x, out, seen)),
                TyKind::Adt(a, args) => {
                    if seen.contains(&t) { return true; }
                    if p.adt(*a).lent || seen.len() > 200 { return false; }
                    seen.push(t);
                    p.adt(*a).variants.iter().flat_map(|v| &v.fields).all(|f| walk(p, f.ty.subst(args), out, seen))
                }
                _ => true,
            }
        }
        let mut v = vec![];
        let r = walk(self, t, &mut v, &mut vec![]).then(|| Rc::new(v));
        self.flow.targets.borrow_mut().insert(t, r.clone());
        r
    }
    /// t 的值里可能装着哪些类型的闭包；None = 看不出来
    pub fn fns_of(&self, t: Ty) -> Option<Rc<Vec<Ty>>> {
        if let Some(x) = self.flow.fns.borrow().get(&t) { return x.clone(); }
        fn walk(p: &Program, t: Ty, out: &mut Vec<Ty>, seen: &mut Vec<Ty>) -> bool {
            match t.kind() {
                TyKind::Error | TyKind::Infer(_) => false,
                // `dyn` 里的闭包只能经由特征的方法调用
                TyKind::Dyn(..) => true,
                TyKind::Fn(..) => { if !out.contains(&t) { out.push(t); } true }
                TyKind::Ref(_, x) | TyKind::Ptr(x) => walk(p, *x, out, seen),
                TyKind::Tuple(v) => v.iter().all(|x| walk(p, *x, out, seen)),
                TyKind::Adt(a, args) => {
                    if seen.contains(&t) { return true; }
                    if seen.len() > 200 { return false; }
                    seen.push(t);
                    p.adt(*a).variants.iter().flat_map(|v| &v.fields).all(|f| walk(p, f.ty.subst(args), out, seen))
                }
                _ => true,
            }
        }
        let mut v = vec![];
        let r = walk(self, t, &mut v, &mut vec![]).then(|| Rc::new(v));
        self.flow.fns.borrow_mut().insert(t, r.clone());
        r
    }
    /// 能不能从 t 自己拥有的内容（不包括它借来的）里借出一个 x
    pub fn owns(&self, t: Ty, x: Ty) -> bool {
        if t == x || matches!(x.kind(), TyKind::Dyn(..) | TyKind::Error) { return true; }
        if let Some(r) = self.flow.owns.borrow().get(&(t, x)) { return *r; }
        fn walk(p: &Program, t: Ty, want: &[Ty], seen: &mut Vec<Ty>) -> bool {
            if want.contains(&t) { return true; }
            match t.kind() {
                TyKind::Fn(..) | TyKind::Dyn(..) | TyKind::Param(..) | TyKind::Error | TyKind::Infer(_) => true,
                TyKind::Ptr(x) => walk(p, *x, want, seen),
                TyKind::Tuple(v) => v.iter().any(|x| walk(p, *x, want, seen)),
                TyKind::Adt(a, args) => {
                    if seen.contains(&t) { return false; }
                    if seen.len() > 200 { return true; }
                    seen.push(t);
                    p.adt(*a).variants.iter().flat_map(|v| &v.fields).any(|f| walk(p, f.ty.subst(args), want, seen))
                }
                _ => false,
            }
        }
        // 切片和子串指向一段连续的元素
        let mut want = vec![x];
        if let TyKind::Adt(a, v) = x.kind() { if self.lang.adts.get("List") == Some(a) { want.push(v[0]); } }
        if self.is_str(x) { want.push(Ty::u8()); }
        let r = walk(self, t, &want, &mut vec![]);
        self.flow.owns.borrow_mut().insert((t, x), r);
        r
    }
}
