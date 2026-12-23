//! `heng cost`：列出每一行要付的代价。
//!
//! 不是猜测：先像编译时一样把用到的泛型全部展开，记下每条语句实际调用了什么，
//! 再沿着调用关系找出哪些调用最终会分配内存。之后必然 panic 的分支不计入。
use crate::base::*;
use crate::codegen::{trace, Event, Inst, What};
use crate::sema::*;
use crate::tr;
use crate::ty::*;
use std::collections::BTreeMap;

#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Debug)]
pub enum Kind { Copy, Alloc, Thread, Indirect, Via, Drop, Check }
#[derive(Clone, Debug)]
pub struct Item { pub kind: Kind, pub label: String, pub span: Span, /** 从这里到真正分配内存的地方经过的函数 */ pub path: Vec<String> }
pub struct Group { pub f: FnId, pub items: Vec<Item> }

/// 根包里手写的函数
fn mine(p: &Program, f: FnId) -> bool {
    let d = p.func(f);
    let m = p.module(d.module);
    !m.is_std && m.pkg == 1 && matches!(d.kind, FnKind::Normal | FnKind::Script)
}
/// 实例 → 它是通过调用谁才付出代价的；自己直接付出时为 None
type Hit = Map<Inst, Option<Inst>>;
/// 沿调用关系反向传播：直接或间接做了 base 里的事的全部实例
fn reach(calls: &Map<&Inst, Vec<&Inst>>, base: Set<Inst>) -> Hit {
    let mut hit: Hit = base.into_iter().map(|i| (i, None)).collect();
    let mut back: Map<&Inst, Vec<&Inst>> = Map::default();
    for (a, v) in calls { for b in v { back.entry(b).or_default().push(a); } }
    let mut todo: std::collections::VecDeque<Inst> = hit.keys().cloned().collect();
    while let Some(x) = todo.pop_front() { for a in back.get(&x).into_iter().flatten() { if !hit.contains_key(*a) { hit.insert((*a).clone(), Some(x.clone())); todo.push_back((*a).clone()); } } }
    hit
}

pub fn analyze(p: &Program) -> Vec<Group> {
    let all: Vec<FnId> = (0..p.fns.len() as u32).map(FnId).filter(|f| mine(p, *f)).collect();
    let events = trace(p, all.iter().copied().filter(|f| p.func(*f).generics.is_empty() && p.func(*f).decl.body.is_some()).collect());
    let mut calls: Map<&Inst, Vec<&Inst>> = Map::default();
    let (mut heap, mut threads) = (Set::default(), Set::default());
    let fmt = p.lang_adt("Formatter");
    let of_fmt = |i: &Inst| matches!(i, Inst::Fn(f, _) if p.func(*f).container == Container::Adt(fmt));
    for e in events.iter().filter(|e| !e.cold) {
        // 写入格式化器不算分配，算在建立格式化器的地方；`print` 使用线程里缓存的缓冲区
        if of_fmt(&e.from) || matches!(&e.from, Inst::Fn(f, _) if *f == p.lang_fn("print_begin")) { continue; }
        match &e.what {
            What::Call(i) if of_fmt(i) => if let Inst::Fn(f, _) = i { if p.func(*f).name.as_str() == "new" { heap.insert(e.from.clone()); } },
            What::Call(i) | What::Passed(i) => calls.entry(&e.from).or_default().push(i),
            What::Extern(n) if matches!(n.as_str(), "malloc" | "realloc") => { heap.insert(e.from.clone()); }
            What::Extern(n) if n.as_str() == "rt_thread_start" => { threads.insert(e.from.clone()); }
            What::Boxed(_) | What::Env => { heap.insert(e.from.clone()); }
            _ => {}
        }
    }
    let (heap, threads) = (reach(&calls, heap), reach(&calls, threads));
    let mut out: BTreeMap<u32, Vec<Item>> = all.iter().map(|f| (f.0, vec![])).collect();
    for e in &events {
        let (Inst::Fn(f, _) | Inst::Closure(f, ..)) = &e.from else { continue };
        let Some(v) = out.get_mut(&f.0) else { continue };
        if e.cold || e.span.file != p.func(*f).decl.span.file { continue; }
        let Some((kind, label)) = classify(p, e, &heap, &threads) else { continue };
        // 同一处代码展开成多个实例时只算一次
        if !v.iter().any(|x| x.kind == kind && x.span == e.span && x.label == label) {
            let mut path = vec![];
            if let What::Call(i) | What::Passed(i) = &e.what { let mut c = heap.get(i); while let Some(Some(n)) = c { path.push(inst_name(p, n)); c = heap.get(n); } }
            v.push(Item { kind, label, span: e.span, path });
        }
    }
    out.into_iter().map(|(f, mut items)| { items.sort_by_key(|x| (x.span.lo, x.kind)); Group { f: FnId(f), items } }).collect()
}

fn classify(p: &Program, e: &Event, heap: &Hit, threads: &Hit) -> Option<(Kind, String)> {
    Some(match &e.what {
        What::Call(i) | What::Passed(i) => {
            let Inst::Fn(g, s) = i else { return None };
            let d = p.func(*g);
            let n = d.name;
            // 源码里这一处的开头，用来辨认字面量
            let text = p.sm.files[e.span.file as usize].text.get(e.span.lo as usize..).unwrap_or("");
            if d.container == Container::Adt(p.lang_adt("Formatter")) {
                return match n.as_str() { "new" => Some((Kind::Alloc, if text.starts_with("str(") { "str(…)".into() } else { "f\"…\"".into() })), _ => None };
            }
            if mine(p, *g) { return if heap.contains_key(i) { Some((Kind::Via, format!("{n}()"))) } else { None }; }
            if d.has_self && matches!(n.as_str(), "at" | "at_mut" | "at_end" | "at_end_mut" | "slice" | "slice_end" | "set_at") { return Some((Kind::Check, tr!("bounds", "下标"))); }
            if threads.contains_key(i) { return Some((Kind::Thread, format!("{n}()"))); }
            if !heap.contains_key(i) { return None; }
            let me = d.self_ty.map(|t| t.subst(s));
            if n.as_str() == "copy" { if let Some(t) = me { return Some((Kind::Copy, p.show(t))); } }
            if n.as_str() == "with_capacity" { if text.starts_with('[') { return Some((Kind::Alloc, "[…]".into())); } if text.starts_with('{') { return Some((Kind::Alloc, "{…}".into())); } }
            (Kind::Alloc, label(p, *g, me))
        }
        What::Extern(_) => return None,
        What::Dyn(f, t) => (Kind::Indirect, format!("{}.{}()", p.show(*t), p.func(*f).name)),
        What::Value => (Kind::Indirect, tr!("closure", "闭包")),
        What::Boxed(t) => (Kind::Alloc, { let t = p.show(*t); tr!("boxing `{t}`", "装箱 {t}") }),
        What::Env => (Kind::Alloc, tr!("captures of an `own` closure", "own 闭包带走的值")),
        What::Drop(t, n) => (Kind::Drop, { let t = p.show(*t); match n { Some(n) => format!("{n}: {t}"), None => t } }),
        What::Check(k) => (Kind::Check, if *k == "overflow" { tr!("overflow", "溢出") } else { tr!("range", "范围") }),
    })
}
/// 给人看的名字：运算符写成符号，方法写成 `.名字()`
fn label(p: &Program, f: FnId, me: Option<Ty>) -> String {
    let d = p.func(f);
    if let Container::Trait(t) = d.container {
        let op = match p.tr(t).name.as_str() { "Add" => "+", "Sub" => "-", "Mul" => "*", "Div" => "/", "AddAssign" => "+=", "SubAssign" => "-=", "MulAssign" => "*=", "BitOr" => "|", "BitAnd" => "&", _ => "" };
        if !op.is_empty() { return op.into(); }
    }
    if d.has_self { return format!(".{}()", d.name); }
    match me { Some(t) => format!("{}.{}()", p.show(t).split('[').next().unwrap_or(""), d.name), None => format!("{}()", d.name) }
}

fn inst_name(p: &Program, i: &Inst) -> String {
    match i {
        Inst::Fn(f, _) => owner(p, p.func(*f)) + &p.func(*f).name,
        Inst::Closure(f, ..) => { let n = owner(p, p.func(*f)) + &p.func(*f).name; tr!("closure in {n}", "{n} 里的闭包") }
        _ => "…".into(),
    }
}

pub fn render(p: &Program, groups: &[Group], all: bool, why: bool, paint: &dyn Fn(&str, &str) -> String) -> String {
    let mut out = String::new();
    let mut total: BTreeMap<Kind, usize> = BTreeMap::new();
    let mut free = 0;
    let shown = |k: Kind| all || !matches!(k, Kind::Drop | Kind::Check);
    let mut last = u32::MAX;
    for g in groups {
        let d = p.func(g.f);
        for x in &g.items { *total.entry(x.kind).or_default() += 1; }
        if !g.items.iter().any(|x| shown(x.kind)) { free += 1; continue; }
        let span = d.decl.name.span;
        let file = &p.sm.files[span.file as usize];
        if span.file != last { if last != u32::MAX { out.push('\n'); } last = span.file; out.push_str(&format!("{}\n", paint("1", &file.path))); }
        let count = |k: Kind| g.items.iter().filter(|x| x.kind == k).count();
        let head: Vec<String> = [Kind::Copy, Kind::Alloc, Kind::Thread, Kind::Indirect, Kind::Drop, Kind::Check].iter().filter(|k| count(**k) > 0 && shown(**k)).map(|k| format!("{} {}", name(*k), count(*k))).collect();
        let fname = if d.kind == FnKind::Script { tr!("(script)", "（脚本）") } else { owner(p, d) + &d.name };
        let head = if head.is_empty() { String::new() } else { format!("  {}", paint("2", &head.join(" · "))) };
        out.push_str(&format!("\n  {}{head}\n", paint("1;36", &fname)));
        // 同一行的放在一起；跨多行的表达式记在它开始的那一行
        let mut lines: BTreeMap<usize, Vec<&Item>> = BTreeMap::new();
        for x in g.items.iter().filter(|x| shown(x.kind)) { lines.entry(file.line_col(x.span.lo).0).or_default().push(x); }
        for (l, v) in lines {
            let code = file.line_text(l);
            let code = code.trim_start();
            let indent = file.line_text(l).len() - code.len();
            let code = fit(&format!("{}{}", " ".repeat(indent.saturating_sub(4).min(12)), code), 58);
            let mut notes: BTreeMap<Kind, Vec<(String, usize)>> = BTreeMap::new();
            for x in v { let n = notes.entry(x.kind).or_default(); match n.iter_mut().find(|n| n.0 == x.label) { Some(n) => n.1 += 1, None => n.push((x.label.clone(), 1)) } }
            let notes: Vec<String> = notes.into_iter().map(|(k, v)| {
                let v: Vec<String> = v.into_iter().map(|(s, n)| if n > 1 { format!("{s} ×{n}") } else { s }).collect();
                paint(color(k), &format!("{} {}", name(k), v.join(&tr!(", ", "、"))))
            }).collect();
            out.push_str(&format!("  {} {} {}\n", paint("2", &format!("{:>4}", l + 1)), code, notes.join("  ")));
            if why { for x in g.items.iter().filter(|x| !x.path.is_empty() && file.line_col(x.span.lo).0 == l) { out.push_str(&format!("       {}\n", paint("2", &format!("{} → {}", x.label, x.path.join(" → "))))); } }
        }
    }
    let n = |k: Kind| total.get(&k).copied().unwrap_or(0);
    if !out.is_empty() { out.push('\n'); }
    let (a, c, i, t, dr, ch) = (n(Kind::Alloc), n(Kind::Copy), n(Kind::Indirect), n(Kind::Thread), n(Kind::Drop), n(Kind::Check));
    let threads = if t > 0 { { let w = many(t, "thread"); tr!(", {w}", "，线程 {t} 处") } } else { String::new() };
    let (wa, wc, wi) = (many(a, "allocation"), many(c, "deep copy"), many(i, "indirect call"));
    out.push_str(&tr!("total: {wa}, {wc}, {wi}{threads}", "合计：分配 {a} 处，深拷贝 {c} 处，间接调用 {i} 处{threads}"));
    out.push('\n');
    let (wf, wr, wk) = (many(free, "function"), many(dr, "release"), many(ch, "run-time check"));
    if free > 0 { out.push_str(&paint("2", &tr!("not listed: {wf} with none of these costs", "没有列出的 {free} 个函数不产生以上代价"))); out.push('\n'); }
    if !all && dr + ch > 0 { out.push_str(&paint("2", &tr!("also {wr} at the end of scopes and {wk}; use --all to list them", "另有离开作用域时的释放 {dr} 处、运行时检查 {ch} 处，用 --all 列出"))); out.push('\n'); }
    out
}
fn name(k: Kind) -> String {
    match k { Kind::Copy => tr!("copy", "复制"), Kind::Alloc => tr!("alloc", "分配"), Kind::Thread => tr!("thread", "线程"), Kind::Indirect => tr!("indirect", "间接"), Kind::Via => tr!("see", "见"), Kind::Drop => tr!("release", "释放"), Kind::Check => tr!("check", "检查") }
}
fn color(k: Kind) -> &'static str { match k { Kind::Copy => "31", Kind::Alloc | Kind::Thread => "33", Kind::Indirect => "35", _ => "2" } }
fn owner(p: &Program, d: &FnDef) -> String {
    match d.container { Container::None => String::new(), Container::Adt(a) => format!("{}.", p.adt(a).name), Container::Impl(i) => format!("{}.", p.show(p.imp(i).self_ty).split('[').next().unwrap_or("")), Container::Trait(t) => format!("{}.", p.tr(t).name) }
}
/// 截断或补齐到 w 列
fn fit(s: &str, w: usize) -> String {
    if str_width(s) <= w { return format!("{s}{}", " ".repeat(w - str_width(s))); }
    let mut r = String::new();
    for c in s.chars() { if str_width(&r) + str_width(&c.to_string()) + 1 > w { break; } r.push(c); }
    let pad = w - str_width(&r) - 1;
    format!("{r}…{}", " ".repeat(pad))
}
