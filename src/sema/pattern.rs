//! 模式的穷尽性与可达性（Maranget 的有用性算法，整数区间按边界切分）。
use super::*;

#[derive(Clone, Debug, PartialEq)]
enum Con { Variant(u32), Single, Bool(bool), Range(i128, i128), Lit(String) }
#[derive(Clone, Debug)]
enum P { Wild, Con(Con, Vec<P>), Or(Vec<P>) }

struct Cx<'a> { p: &'a Program, body: &'a BodyInfo }

fn strip(mut t: Ty) -> Ty { while let TyKind::Ref(_, i) = t.kind() { t = *i; } t }

/// 返回一个没有被覆盖的例子
pub fn missing(p: &Program, body: &BodyInfo, ty: Ty, arms: &[(Pat, bool)]) -> Option<String> {
    let cx = Cx { p, body };
    let t = strip(ty);
    if t.has_error() || t.has_infer() || arms.iter().any(|a| cx.broken(&a.0)) { return None; }
    let rows: Vec<Vec<P>> = arms.iter().filter(|a| !a.1).map(|a| vec![cx.lower(&a.0, t)]).collect();
    cx.witness(&rows, &[t]).map(|v| v.join(", "))
}
/// 返回永远不会匹配到的分支下标
pub fn unreachable(p: &Program, body: &BodyInfo, ty: Ty, arms: &[(Pat, bool)]) -> Vec<usize> {
    let cx = Cx { p, body };
    let t = strip(ty);
    if t.has_error() || t.has_infer() { return vec![]; }
    let mut rows: Vec<Vec<P>> = vec![];
    let mut out = vec![];
    for (i, (pat, guard)) in arms.iter().enumerate() {
        if cx.broken(pat) { continue; }
        let r = vec![cx.lower(pat, t)];
        if !cx.useful(&rows, &r, &[t]) { out.push(i); }
        if !guard { rows.push(r); }
    }
    out
}

pub(super) fn lit_int(e: &Expr) -> Option<i128> {
    match &e.kind {
        ExprKind::Int(v, _) => Some(*v as i128),
        ExprKind::Char(c) => Some(*c as i128),
        ExprKind::Unary(UnOp::Neg, x) => lit_int(x).map(|v| -v),
        _ => None,
    }
}
fn head(p: &P) -> Option<&Con> { if let P::Con(c, _) = p { Some(c) } else { None } }

impl<'a> Cx<'a> {
    /// 模式本身有错（已经报告过），不知道它会匹配什么
    fn broken(&self, p: &Pat) -> bool {
        match &p.kind {
            PatKind::Path(_, args) => self.body.pats.get(&p.id).is_none() || args.iter().flatten().any(|a| self.broken(&a.1)),
            PatKind::Tuple(v) | PatKind::Or(v) => v.iter().any(|q| self.broken(q)),
            _ => false,
        }
    }
    fn lower(&self, p: &Pat, t: Ty) -> P {
        let t = strip(t);
        match &p.kind {
            PatKind::Wild | PatKind::Bind(_) => P::Wild,
            PatKind::Lit(e) => match &e.kind {
                ExprKind::Bool(b) => P::Con(Con::Bool(*b), vec![]),
                ExprKind::Str(s) => P::Con(Con::Lit(format!("{:?}", s)), vec![]),
                _ => match lit_int(e) { Some(v) if !t.is_float() => P::Con(Con::Range(v, v), vec![]), _ => P::Con(Con::Lit(format!("#{}", p.id)), vec![]) },
            },
            PatKind::Range(a, b, inc) => {
                let (lo, hi) = match t.kind() { TyKind::Int(i) => (i.min(), i.max()), _ => (0, 0x10FFFF) };
                let (a, b) = (a.as_ref().map_or(Some(lo), |a| lit_int(a)), b.as_ref().map_or(Some(hi), |b| lit_int(b).map(|v| if *inc { v } else { v - 1 })));
                match (a, b) { (Some(a), Some(b)) if !t.is_float() => P::Con(Con::Range(a, b), vec![]), _ => P::Con(Con::Lit(format!("#{}", p.id)), vec![]) }
            }
            PatKind::Tuple(v) => { let ts = self.p.field_tys(t, 0); P::Con(Con::Single, v.iter().enumerate().map(|(i, x)| self.lower(x, ts.get(i).copied().unwrap_or(Ty::error()))).collect()) }
            PatKind::Or(v) => P::Or(v.iter().map(|x| self.lower(x, t)).collect()),
            PatKind::Path(_, args) => {
                let (con, a, vi) = match self.body.pats.get(&p.id) {
                    Some(PatRes::Variant(a, v)) => (Con::Variant(*v), *a, *v),
                    Some(PatRes::Struct(a)) => (Con::Single, *a, 0),
                    Some(PatRes::Const(_)) => return P::Con(Con::Lit(format!("#{}", p.id)), vec![]),
                    _ => return P::Wild,
                };
                let ts = self.p.field_tys(t, vi);
                let fs = &self.p.adt(a).variants[vi as usize].fields;
                let mut sub = vec![P::Wild; ts.len()];
                for (i, (nm, q)) in args.iter().flatten().enumerate() {
                    let k = match nm { Some(id) => fs.iter().position(|f| f.name == id.name), None => Some(i) };
                    if let Some(k) = k.filter(|k| *k < sub.len()) { sub[k] = self.lower(q, ts[k]); }
                }
                P::Con(con, sub)
            }
        }
    }
    fn uninhabited(&self, t: Ty, depth: usize) -> bool {
        match t.kind() {
            TyKind::Never => true,
            TyKind::Tuple(v) => v.iter().any(|t| self.uninhabited(*t, depth)),
            TyKind::Adt(a, args) if depth < 4 => { let d = self.p.adt(*a); !d.has_drop && d.variants.iter().all(|v| v.fields.iter().any(|f| self.uninhabited(f.ty.subst(args), depth + 1))) }
            _ => false,
        }
    }
    /// 该类型的全部构造子；None 表示无法枚举（字符串、浮点）
    fn all_cons(&self, t: Ty, heads: &[Con]) -> Option<Vec<Con>> {
        let split = |lo: i128, hi: i128| {
            let mut cut = vec![lo];
            for c in heads { if let Con::Range(a, b) = c { if *a > lo && *a <= hi { cut.push(*a); } if *b >= lo && *b < hi { cut.push(*b + 1); } } }
            cut.sort();
            cut.dedup();
            (0..cut.len()).map(|i| Con::Range(cut[i], cut.get(i + 1).map_or(hi, |n| n - 1))).collect()
        };
        match t.kind() {
            TyKind::Bool => Some(vec![Con::Bool(true), Con::Bool(false)]),
            TyKind::Tuple(_) => Some(vec![Con::Single]),
            TyKind::Int(i) => Some(split(i.min(), i.max())),
            TyKind::Char => Some(split(0, 0x10FFFF)),
            TyKind::Never => Some(vec![]),
            TyKind::Adt(a, args) => {
                let d = self.p.adt(*a);
                if !d.is_enum { return if self.p.is_str(t) { None } else { Some(vec![Con::Single]) }; }
                Some((0..d.variants.len()).filter(|i| !d.variants[*i].fields.iter().any(|f| self.uninhabited(f.ty.subst(args), 0))).map(|i| Con::Variant(i as u32)).collect())
            }
            _ => None,
        }
    }
    fn sub_tys(&self, c: &Con, t: Ty) -> Vec<Ty> { match c { Con::Variant(v) => self.p.field_tys(t, *v), Con::Single => self.p.field_tys(t, 0), _ => vec![] }.into_iter().map(strip).collect() }
    fn expand(rows: &[Vec<P>]) -> Vec<Vec<P>> {
        let mut out = vec![];
        for r in rows {
            if let P::Or(v) = &r[0] { let e: Vec<Vec<P>> = v.iter().map(|x| { let mut n = vec![x.clone()]; n.extend_from_slice(&r[1..]); n }).collect(); out.extend(Self::expand(&e)); } else { out.push(r.clone()); }
        }
        out
    }
    /// 只保留能匹配构造子 c 的行，并展开其字段
    fn specialize(rows: &[Vec<P>], c: &Con, arity: usize) -> Vec<Vec<P>> {
        let mut out = vec![];
        for r in rows {
            let mut n = match &r[0] {
                P::Wild => vec![P::Wild; arity],
                P::Con(d, args) => {
                    let hit = match (c, d) { (Con::Range(a, b), Con::Range(x, y)) => x <= a && b <= y, _ => c == d };
                    if !hit { continue; }
                    let mut a = args.clone();
                    a.resize(arity, P::Wild);
                    a
                }
                P::Or(_) => unreachable!(),
            };
            n.extend_from_slice(&r[1..]);
            out.push(n);
        }
        out
    }
    fn default(rows: &[Vec<P>]) -> Vec<Vec<P>> { rows.iter().filter(|r| matches!(r[0], P::Wild)).map(|r| r[1..].to_vec()).collect() }

    fn witness(&self, rows: &[Vec<P>], tys: &[Ty]) -> Option<Vec<String>> {
        if tys.is_empty() { return if rows.is_empty() { Some(vec![]) } else { None }; }
        let rows = Self::expand(rows);
        let heads: Vec<Con> = rows.iter().filter_map(|r| head(&r[0]).cloned()).collect();
        let cons = self.all_cons(tys[0], &heads);
        // 没有任何行检查这一列：直接看其余列
        if heads.is_empty() && !matches!(&cons, Some(v) if v.is_empty()) {
            let d = Self::default(&rows);
            return self.witness(&d, &tys[1..]).map(|mut w| { w.insert(0, "_".into()); w });
        }
        let Some(cons) = cons else {
            let d = Self::default(&rows);
            return self.witness(&d, &tys[1..]).map(|mut w| { w.insert(0, "_".into()); w });
        };
        for c in cons {
            let st = self.sub_tys(&c, tys[0]);
            let n = st.len();
            let sp = Self::specialize(&rows, &c, n);
            let mut all = st;
            all.extend_from_slice(&tys[1..]);
            if let Some(w) = self.witness(&sp, &all) {
                let mut out = vec![self.show(&c, tys[0], &w[..n])];
                out.extend_from_slice(&w[n..]);
                return Some(out);
            }
        }
        None
    }
    fn show(&self, c: &Con, t: Ty, args: &[String]) -> String {
        let list = |n: &str| if args.is_empty() { n.to_string() } else { format!("{}({})", n, args.join(", ")) };
        match (c, t.kind()) {
            (Con::Variant(v), TyKind::Adt(a, _)) => list(&self.p.adt(*a).variants[*v as usize].name),
            (Con::Single, TyKind::Adt(a, _)) => list(&self.p.adt(*a).name),
            (Con::Single, _) => if args.len() == 1 { format!("({},)", args[0]) } else { format!("({})", args.join(", ")) },
            (Con::Bool(b), _) => b.to_string(),
            (Con::Range(a, b), k) => {
                let ch = |v: i128| match k { TyKind::Char => char::from_u32(v as u32).map_or("_".into(), |c| format!("{:?}", c)), _ => v.to_string() };
                let (lo, hi) = match k { TyKind::Int(i) => (i.min(), i.max()), _ => (0, 0x10FFFF) };
                if a == b { ch(*a) } else if *a == lo && *b == hi { "_".into() } else if *a == lo { format!("..={}", ch(*b)) } else if *b == hi { format!("{}..", ch(*a)) } else { format!("{}..={}", ch(*a), ch(*b)) }
            }
            _ => "_".into(),
        }
    }
    /// q 能否匹配到 rows 都匹配不到的值
    fn useful(&self, rows: &[Vec<P>], q: &[P], tys: &[Ty]) -> bool {
        if q.is_empty() { return rows.is_empty(); }
        let rows = Self::expand(rows);
        let rest = |a: Vec<P>| { let mut v = a; v.extend_from_slice(&q[1..]); v };
        match &q[0] {
            P::Or(v) => v.iter().any(|x| self.useful(&rows, &rest(vec![x.clone()]), tys)),
            P::Con(c, args) => {
                let st = self.sub_tys(c, tys[0]);
                let n = st.len();
                let mut all = st;
                all.extend_from_slice(&tys[1..]);
                let mut a = args.clone();
                a.resize(n, P::Wild);
                if let Con::Range(lo, hi) = c {
                    let mut heads: Vec<Con> = rows.iter().filter_map(|r| head(&r[0]).cloned()).collect();
                    heads.push(c.clone());
                    return match self.all_cons(tys[0], &heads) {
                        Some(cs) => cs.iter().any(|x| matches!(x, Con::Range(a, b) if lo <= a && b <= hi) && self.useful(&Self::specialize(&rows, x, 0), &q[1..], &tys[1..])),
                        None => true,
                    };
                }
                self.useful(&Self::specialize(&rows, c, n), &rest(a), &all)
            }
            P::Wild => {
                let heads: Vec<Con> = rows.iter().filter_map(|r| head(&r[0]).cloned()).collect();
                if heads.is_empty() { return self.useful(&Self::default(&rows), &q[1..], &tys[1..]); }
                match self.all_cons(tys[0], &heads) {
                    Some(cs) => cs.iter().any(|c| {
                        let st = self.sub_tys(c, tys[0]);
                        let n = st.len();
                        let mut all = st;
                        all.extend_from_slice(&tys[1..]);
                        self.useful(&Self::specialize(&rows, c, n), &rest(vec![P::Wild; n]), &all)
                    }),
                    None => self.useful(&Self::default(&rows), &q[1..], &tys[1..]),
                }
            }
        }
    }
}
