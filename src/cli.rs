//! 命令行。
use crate::base::*;
use crate::driver;
use crate::obj;
use crate::project::Unit;
use crate::sema::*;
use crate::tr;
use crate::ty::FnId;
use std::io::{IsTerminal, Write};
use std::path::{Path, PathBuf};

pub struct Args { pub flags: Vec<(String, Option<String>)>, pub pos: Vec<String>, pub rest: Vec<String> }
impl Args {
    /// valued：带值的选项
    pub fn parse(v: &[String], known: &[&str], valued: &[&str], stop_at_first: bool) -> Result<Args, String> {
        let mut a = Args { flags: vec![], pos: vec![], rest: vec![] };
        let mut i = 0;
        while i < v.len() {
            let x = &v[i];
            if x == "--" { a.rest = v[i + 1..].to_vec(); break; }
            if x.starts_with('-') && x.len() > 1 {
                let (n, val) = match x.split_once('=') { Some((n, v)) if x.starts_with("--") => (n.to_string(), Some(v.to_string())), _ => (x.clone(), None) };
                let n = match n.as_str() { "-r" => "--release", "-g" => "--debug", "-o" => "--output", "-q" => "--quiet", "-h" => "--help", s => s }.to_string();
                if valued.contains(&n.as_str()) {
                    let val = match val { Some(v) => v, None => { i += 1; v.get(i).cloned().ok_or_else(|| tr!("option `{n}` needs a value", "选项 `{n}` 需要一个值"))? } };
                    a.flags.push((n, Some(val)));
                } else if known.contains(&n.as_str()) || n == "--help" { a.flags.push((n, None)); }
                else {
                    let mut s = tr!("unknown option `{n}`", "未知选项 `{n}`");
                    if let Some(k) = collect::similar(&n, known.iter().chain(valued).map(|k| Sym::new(k))) { s.push_str(&tr!("; did you mean `{k}`?", "；是不是想写 `{k}`？")); }
                    return Err(s);
                }
            } else {
                a.pos.push(x.clone());
                if stop_at_first && a.pos.len() == 1 { a.rest = v[i + 1..].iter().skip_while(|x| *x == "--").cloned().collect(); break; }
            }
            i += 1;
        }
        Ok(a)
    }
    pub fn has(&self, n: &str) -> bool { self.flags.iter().any(|f| f.0 == n) }
    pub fn get(&self, n: &str) -> Option<&str> { self.flags.iter().rev().find(|f| f.0 == n).and_then(|f| f.1.as_deref()) }
}

pub fn color() -> bool { std::io::stderr().is_terminal() && std::env::var_os("NO_COLOR").is_none() }
pub fn paint(code: &str, s: &str) -> String { if color() { format!("\x1b[{code}m{s}\x1b[0m") } else { s.to_string() } }

/// 完整检查：名字、类型、借用。返回 false 表示有错误
pub fn analyze(u: Unit) -> Program {
    let p = collect::analyze(u.loader, &u.roots);
    check_all(&p);
    p
}
pub fn check_all(p: &Program) {
    if p.diags.borrow().has_errors() { check_bodies(p); return; }
    check_bodies(p);
    if p.diags.borrow().has_errors() { return; }
    for f in user_fns(p) { if let Some(b) = crate::mir::build::build(p, f) { crate::mir::borrowck::check(p, &b, true); } }
}
/// 编辑器用：某个函数有错时，其他函数仍然做借用检查
pub fn check_each(p: &Program, fns: &[FnId]) {
    for f in fns { check::body_of(p, *f); }
    let bad: Vec<Span> = p.diags.borrow().list.iter().filter(|d| d.level == Level::Error).map(|d| d.span).collect();
    for f in fns {
        let d = p.func(*f);
        let sp = d.decl.span;
        if bad.iter().any(|b| b.file == sp.file && b.lo >= sp.lo && b.lo <= sp.hi) || d.ret.has_error() || d.params.iter().any(|q| q.ty.has_error()) { continue; }
        let Some(b) = check::body_of(p, *f) else { continue };
        if b.types.values().any(|t| t.has_error() || t.has_infer()) || b.vars.iter().any(|v| v.ty.has_error() || v.ty.has_infer()) { continue; }
        let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| if let Some(b) = crate::mir::build::build(p, *f) { crate::mir::borrowck::check(p, &b, true); }));
    }
}
fn check_bodies(p: &Program) { for f in user_fns(p) { check::body_of(p, f); } }
pub fn user_fns(p: &Program) -> Vec<FnId> { let all = std::env::var_os("HENG_CHECK_STD").is_some(); (0..p.fns.len()).map(|i| FnId(i as u32)).filter(|f| all || !p.is_std_mod(p.func(*f).module)).collect() }

pub use crate::json::json_str;
fn diag_json(sm: &SourceMap, d: &Diag) -> String {
    let pos = |s: Span| sm.files.get(s.file as usize).map(|f| { let (l, c) = f.line_col(s.lo); let (l2, c2) = f.line_col(s.hi); format!("\"file\":{},\"line\":{},\"column\":{},\"end_line\":{},\"end_column\":{}", json_str(&f.path), l + 1, c + 1, l2 + 1, c2 + 1) }).unwrap_or("\"file\":\"\",\"line\":0".into());
    let list = |v: &[String]| v.iter().map(|s| json_str(s)).collect::<Vec<_>>().join(",");
    format!("{{\"severity\":\"{}\",\"code\":\"{}\",{},\"message\":{},\"label\":{},\"related\":[{}],\"notes\":[{}],\"help\":[{}]}}", if d.level == Level::Error { "error" } else { "warning" }, d.code, pos(d.span), json_str(&d.msg), json_str(&d.label),
        d.labels.iter().map(|(s, l)| format!("{{{},\"message\":{}}}", pos(*s), json_str(l))).collect::<Vec<_>>().join(","), list(&d.notes), list(&d.helps))
}
/// 打印诊断；返回是否有错误
pub fn report(p: &Program, json: bool, quiet: bool) -> bool {
    let d = p.diags.borrow();
    let mut list: Vec<&Diag> = d.list.iter().collect();
    list.sort_by_key(|d| (d.level == Level::Error, d.span.file, d.span.lo));
    let r = Renderer { color: color() };
    let mut out = String::new();
    // 同一个文件里找不到同一个名字：只详细说第一处
    let same = |a: &Diag, b: &Diag| a.code == "E0230" && a.code == b.code && a.span.file == b.span.file && a.msg == b.msg;
    for (i, x) in list.iter().enumerate() {
        if json { out.push_str(&diag_json(&p.sm, x)); out.push('\n'); continue; }
        if quiet && x.level == Level::Warning || list[..i].iter().any(|y| same(x, y)) { continue; }
        let mut lines: Vec<usize> = list[i + 1..].iter().filter(|y| same(x, y)).map(|y| p.sm.files[y.span.file as usize].line_col(y.span.lo).0 + 1).collect();
        let own = p.sm.files.get(x.span.file as usize).map_or(0, |f| f.line_col(x.span.lo).0 + 1);
        lines.dedup();
        lines.retain(|l| *l != own);
        if lines.is_empty() { out.push_str(&r.render(&p.sm, x)); continue; }
        let (n, at) = (lines.len(), lines.iter().take(6).map(|l| l.to_string()).collect::<Vec<_>>().join(", "));
        let (more, w) = (if n > 6 { "…" } else { "" }, if n > 1 { "lines" } else { "line" });
        out.push_str(&r.render(&p.sm, &(*x).clone().note(tr!("the same on {w} {at}{more}", "第 {at}{more} 行也是这样"))));
    }
    if json { print!("{out}"); let _ = std::io::stdout().flush(); return d.has_errors(); }
    eprint!("{out}");
    let n = list.iter().filter(|d| d.level == Level::Error).count();
    let w = many(n, "error");
    if n > 0 { eprintln!("{}", paint("1;31", &tr!("{w} found", "发现 {n} 个错误"))); }
    n > 0
}

const BUILD_FLAGS: &[&str] = &["--release", "--debug", "--native", "--quiet"];
fn options(a: &Args) -> driver::Build { driver::Build { release: a.has("--release"), debug: a.has("--debug"), native: a.has("--native"), test: false, emit_ir: a.get("--emit-ir").map(PathBuf::from) } }

fn compile(u: Unit, b: &driver::Build, quiet: bool) -> Result<PathBuf, i32> {
    let has_main = u.has_main;
    let p = analyze(u);
    if report(&p, false, quiet) { return Err(1); }
    if !b.test && (p.main.is_none() || !has_main) { return Err(fail(no_main())); }
    driver::build(&p, b).map_err(|e| { eprintln!("{e}"); 2 })
}
fn open(t: Option<&str>) -> Result<Unit, i32> { Unit::open(t, Default::default()).map_err(fail) }
pub fn fail(e: String) -> i32 { eprintln!("{}{e}", paint("1;31", &tr!("error: ", "错误："))); 1 }

/// 用生成的程序替换当前进程
fn exec(exe: &Path, args: &[String]) -> i32 {
    use std::os::unix::process::CommandExt;
    let e = std::process::Command::new(exe).args(args).exec();
    fail(e.to_string())
}

fn run(v: &[String]) -> Result<i32, i32> {
    let a = Args::parse(v, BUILD_FLAGS, &["--emit-ir"], true).map_err(fail)?;
    if a.has("--help") { return Ok(help("run")); }
    // `heng run -- 参数`：运行当前包
    let exe = compile(open(a.pos.first().map(|s| s.as_str()))?, &options(&a), a.has("--quiet"))?;
    Ok(exec(&exe, &a.rest))
}
fn build(v: &[String]) -> Result<i32, i32> {
    let a = Args::parse(v, BUILD_FLAGS, &["--emit-ir", "--output"], false).map_err(fail)?;
    if a.has("--help") { return Ok(help("build")); }
    let u = open(a.pos.first().map(|s| s.as_str()))?;
    let out = match a.get("--output") {
        Some(o) => PathBuf::from(o),
        None => match &u.root { Some(r) => { let d = r.join("target").join(if a.has("--release") { "release" } else { "debug" }); std::fs::create_dir_all(&d).map_err(|e| fail(e.to_string()))?; d.join(&u.name) } None => PathBuf::from(&u.name) },
    };
    let exe = compile(u, &options(&a), a.has("--quiet"))?;
    driver::write_exe(&exe, &out).map_err(fail)?;
    if !a.has("--quiet") { let o = crate::project::relative(&crate::project::absolute(&out)); eprintln!("{}", tr!("built {o}", "已生成 {o}")); }
    Ok(0)
}
fn fmt(v: &[String]) -> Result<i32, i32> {
    use std::io::Read;
    let a = Args::parse(v, &["--check", "--quiet"], &[], false).map_err(fail)?;
    if a.has("--help") { return Ok(help("fmt")); }
    let show = |path: &str, src: &str, d: &Diags| { let mut sm = SourceMap::default(); sm.add(path.to_string(), src, false); let r = Renderer { color: color() }; for x in d.list.iter().filter(|x| x.level == Level::Error) { eprint!("{}", r.render(&sm, x)); } };
    if a.pos == ["-"] {
        let mut s = String::new();
        std::io::stdin().read_to_string(&mut s).map_err(|e| fail(e.to_string()))?;
        return match crate::fmt::format(&s) { Ok(o) => { print!("{o}"); Ok(if a.has("--check") && o != s { 1 } else { 0 }) } Err(d) => { show("<stdin>", &s, &d); Err(1) } };
    }
    let mut files = vec![];
    let targets = if a.pos.is_empty() { vec![crate::project::find_root(&crate::project::absolute(Path::new("."))).unwrap_or_else(|| PathBuf::from(".")).to_string_lossy().into_owned()] } else { a.pos.clone() };
    for t in &targets {
        let p = crate::project::absolute(Path::new(t));
        if p.is_dir() { crate::project::walk(&p, &mut files); } else if p.exists() { files.push(p); } else { return Err(fail(tr!("cannot read `{t}`", "无法读取 `{t}`"))); }
    }
    let (mut changed, mut bad) = (0, false);
    for f in &files {
        let name = crate::project::relative(f);
        let s = std::fs::read_to_string(f).map_err(|e| fail(format!("{name}: {e}")))?;
        match crate::fmt::format(&s) {
            Ok(o) if o == s => {}
            Ok(o) => { changed += 1; println!("{name}"); if !a.has("--check") { crate::pkg::write_atomic(f, o.as_bytes()).map_err(fail)?; } }
            Err(d) => { show(&name, &s, &d); bad = true; }
        }
    }
    let n = files.len();
    let w = many(n, "file");
    if !a.has("--quiet") { eprintln!("{}", if a.has("--check") { tr!("to be formatted: {changed} of {w}", "{n} 个文件中有 {changed} 个需要格式化") } else { tr!("formatted {changed} of {w}", "共 {n} 个文件，格式化了 {changed} 个") }); }
    Ok(if bad || a.has("--check") && changed > 0 { 1 } else { 0 })
}
fn cost(v: &[String]) -> Result<i32, i32> {
    let a = Args::parse(v, &["--all", "--why"], &[], false).map_err(fail)?;
    if a.has("--help") { return Ok(help("cost")); }
    let p = analyze(open(a.pos.first().map(|s| s.as_str()))?);
    if report(&p, false, true) { return Err(1); }
    print!("{}", crate::cost::render(&p, &crate::cost::analyze(&p), a.has("--all"), a.has("--why"), &paint));
    Ok(0)
}
fn check(v: &[String]) -> Result<i32, i32> {
    let a = Args::parse(v, &["--json", "--quiet", "--fix"], &[], false).map_err(fail)?;
    if a.has("--help") { return Ok(help("check")); }
    let mut bad = false;
    let targets: Vec<Option<&str>> = if a.pos.is_empty() { vec![None] } else { a.pos.iter().map(|s| Some(s.as_str())).collect() };
    for t in targets {
        let mut u = open(t)?;
        if a.has("--fix") {
            let n = fix_all(&mut u, || open(t))?;
            let w = many(n, "fix");
            if n > 0 { eprintln!("{}", tr!("applied {w}", "应用了 {n} 处修复")); }
        }
        let p = analyze(u);
        let e = report(&p, a.has("--json"), a.has("--quiet"));
        if !e && !a.has("--json") && !a.has("--quiet") { eprintln!("{}", paint("32", &tr!("no errors", "没有错误"))); }
        bad |= e;
    }
    Ok(bad as i32)
}
/// 一处修复：文件、行号、错误码、改法
type FixKey = (u32, usize, &'static str, String);
/// 反复应用可自动修复的建议，直到没有新的修复。返回改了几处
fn fix_all(u: &mut Unit, open: impl Fn() -> Result<Unit, i32>) -> Result<usize, i32> {
    let mut useless: std::collections::HashSet<FixKey> = Default::default();
    let (mut n, mut last, mut before) = (0, vec![], vec![]);
    let mut first: std::collections::BTreeMap<String, String> = Default::default();
    let back = |v: &[(String, String)]| for (f, s) in v { let _ = std::fs::write(f, s); };
    for _ in 0..40 {
        let p = analyze(std::mem::replace(u, open()?));
        // 改过之后，同一行还是同样的错误：这一轮退回去，那几处不再尝试
        let still: Vec<FixKey> = p.diags.borrow().list.iter().filter_map(|d| fix_key(&p, d)).filter(|k| last.contains(k)).collect();
        if still.is_empty() { (last, before) = apply_fixes(&p, &useless); } else { back(&before); n -= last.len(); useless.extend(still); last = vec![]; before = vec![]; *u = open()?; continue; }
        if last.is_empty() { *u = open()?; return Ok(n); }
        for (f, s) in &before { first.entry(f.clone()).or_insert_with(|| s.clone()); }
        n += last.len();
        *u = open()?;
    }
    // 一直停不下来：什么都不改
    back(&first.into_iter().collect::<Vec<_>>());
    *u = open()?;
    Ok(0)
}
fn fix_key(p: &Program, d: &Diag) -> Option<FixKey> {
    let f = d.fixes.first().filter(|f| f.sure)?;
    Some((d.span.file, p.sm.files.get(d.span.file as usize)?.line_col(d.span.lo).0, d.code, f.title.clone()))
}
/// 应用每条诊断里确定的修复。一处修复要么完整应用，要么不动；互相重叠的留到下一轮。返回改了哪些，和文件原来的内容
fn apply_fixes(p: &Program, useless: &std::collections::HashSet<FixKey>) -> (Vec<FixKey>, Vec<(String, String)>) {
    let mut by_file: std::collections::BTreeMap<u32, Vec<(Span, String)>> = Default::default();
    let (mut done, mut before) = (vec![], vec![]);
    let own = |f: u32| p.sm.files.get(f as usize).map_or(false, |f| !f.is_std && !Path::new(&f.path).starts_with(crate::driver::cache_dir()));
    for d in &p.diags.borrow().list {
        let Some(f) = d.fixes.first().filter(|f| f.sure && f.edits.iter().all(|e| own(e.0.file))) else { continue };
        let clash = |(s, _): &(Span, String)| by_file.get(&s.file).map_or(false, |v| v.iter().any(|(o, _)| s.lo < o.hi && o.lo < s.hi || s.lo == o.lo));
        let Some(key) = fix_key(p, d).filter(|k| !useless.contains(k)) else { continue };
        if f.edits.iter().any(clash) { continue; }
        for (s, t) in &f.edits { by_file.entry(s.file).or_default().push((*s, t.clone())); }
        done.push(key);
    }
    for (f, mut v) in by_file {
        let sf = &p.sm.files[f as usize];
        v.sort_by_key(|e| (e.0.lo, e.0.hi));
        let mut text = String::new();
        let mut at = 0usize;
        for (s, t) in v { text.push_str(&sf.text[at..s.lo as usize]); text.push_str(&t); at = s.hi as usize; }
        text.push_str(&sf.text[at..]);
        if std::fs::write(&sf.path, text).is_err() { return (vec![], vec![]); }
        before.push((sf.path.clone(), sf.text.to_string()));
    }
    (done, before)
}
fn test(v: &[String]) -> Result<i32, i32> {
    let a = Args::parse(v, &[BUILD_FLAGS, &["--json", "--list", "--exact"]].concat(), &["--filter", "--jobs"], false).map_err(fail)?;
    if a.has("--help") { return Ok(help("test")); }
    let (mut target, mut filter) = (None, a.get("--filter").map(|s| s.to_string()));
    for x in &a.pos { if target.is_none() && (x.ends_with(".heng") || Path::new(x).exists()) { target = Some(x.as_str()); } else { filter = Some(x.clone()); } }
    let (json, exact) = (a.has("--json"), a.has("--exact"));
    let broken = |e: String| if json { println!("{}", obj! { "event": "error", "message": e }); 1 } else { fail(e) };
    let units = Unit::tests(target).map_err(broken)?;
    let jobs = a.get("--jobs").and_then(|j| j.parse().ok()).unwrap_or_else(|| std::thread::available_parallelism().map_or(2, |n| n.get()));
    let (mut ok, mut bad, mut skipped) = (0, 0, 0);
    let t0 = std::time::Instant::now();
    for u in units {
        let name = u.name.clone();
        let p = analyze(u);
        if json && p.diags.borrow().has_errors() {
            let r = Renderer { color: false };
            let e: String = p.diags.borrow().list.iter().filter(|d| d.level == Level::Error).map(|d| r.render(&p.sm, d)).collect();
            broken(e);
            bad += 1;
            continue;
        }
        if report(&p, false, json || a.has("--quiet")) { return Err(1); }
        struct Case { index: usize, name: String, loc: String, file: String, line: usize }
        let list: Vec<Case> = p.tests.iter().enumerate().map(|(i, t)| {
            let sp = p.func(t.0).decl.name.span;
            let f = &p.sm.files[sp.file as usize];
            Case { index: i, name: t.1.to_string(), loc: p.sm.loc(sp), file: crate::project::absolute(Path::new(&f.path)).display().to_string(), line: f.line_col(sp.lo).0 + 1 }
        }).collect();
        let pick: Vec<_> = list.iter().filter(|t| filter.as_ref().map_or(true, |f| if exact { t.name == *f } else { t.name.contains(f.as_str()) })).collect();
        skipped += list.len() - pick.len();
        if pick.is_empty() { continue; }
        if a.has("--list") {
            for t in pick { if json { println!("{}", obj! { "event": "test", "name": t.name.clone(), "file": t.file.clone(), "line": t.line, "unit": name.clone() }); } else { println!("{}  {}", t.name, paint("2", &t.loc)); } }
            continue;
        }
        let b = driver::Build { test: true, ..options(&a) };
        let exe = driver::build(&p, &b).map_err(|e| { if json { broken(e); } else { eprintln!("{e}"); } 2 })?;
        if !json { eprintln!("{}", paint("1", &name)); }
        let next = std::sync::atomic::AtomicUsize::new(0);
        let results = std::sync::Mutex::new(std::collections::BTreeMap::new());
        std::thread::scope(|s| {
            for _ in 0..jobs.min(pick.len()).max(1) {
                s.spawn(|| loop {
                    let k = next.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                    let Some(t) = pick.get(k) else { break };
                    let t0 = std::time::Instant::now();
                    let o = std::process::Command::new(&exe).env("HENG_TEST_INDEX", t.index.to_string()).stdin(std::process::Stdio::null()).output();
                    let ms = t0.elapsed().as_secs_f64() * 1000.0;
                    let (good, out) = match o {
                        Ok(o) => {
                            use std::os::unix::process::ExitStatusExt;
                            let mut s = String::from_utf8_lossy(&o.stdout).into_owned();
                            s.push_str(&String::from_utf8_lossy(&o.stderr));
                            if let Some(g) = o.status.signal() { s.push_str(&tr!("killed by signal {g}\n", "被信号 {g} 终止\n")); }
                            (o.status.success(), s)
                        }
                        Err(e) => (false, e.to_string()),
                    };
                    let mut r = results.lock().unwrap();
                    // 结束一个报告一个，编辑器里可以看到进度
                    if json { println!("{}", obj! { "event": "result", "name": t.name.clone(), "file": t.file.clone(), "line": t.line, "ok": good, "ms": ms as i64, "output": out.clone() }); }
                    r.insert(k, (good, out, ms));
                });
            }
        });
        for (k, (good, out, ms)) in results.into_inner().unwrap() {
            if good { ok += 1; } else { bad += 1; }
            if json { continue; }
            let time = if ms >= 100.0 { format!(" ({:.0} ms)", ms) } else { String::new() };
            if good { eprintln!("  {} {}{}", paint("32", "✓"), pick[k].name, time); }
            else {
                eprintln!("  {} {}{}  {}", paint("1;31", "✗"), pick[k].name, time, paint("2", &pick[k].loc));
                for l in out.lines() { eprintln!("      {l}"); }
            }
        }
    }
    if json || a.has("--list") { return Ok((bad > 0) as i32); }
    let s = t0.elapsed().as_secs_f64();
    let mut line = tr!("{ok} passed, {bad} failed", "通过 {ok}，失败 {bad}");
    if skipped > 0 { line.push_str(&tr!(", {skipped} filtered out", "，跳过 {skipped}")); }
    eprintln!("{} ({s:.2} s)", paint(if bad > 0 { "1;31" } else { "1;32" }, &line));
    Ok((bad > 0) as i32)
}

/// 供调试使用的程序
pub struct DebugExe { pub path: PathBuf, /** 要停下的入口函数 */ pub entry: Option<String>, pub env: Vec<(String, String)> }
/// 编译供调试使用的可执行文件；test 给出时只运行名字里含有它的第一个测试。出错时返回全部诊断的文字
pub fn debug_exe(target: Option<&str>, test: Option<&str>) -> Result<DebugExe, String> {
    let units = if test.is_some() { Unit::tests(target)? } else { vec![Unit::open(target, Default::default())?] };
    for u in units {
        let has_main = u.has_main;
        let p = analyze(u);
        if p.diags.borrow().has_errors() {
            let r = Renderer { color: false };
            return Err(p.diags.borrow().list.iter().filter(|d| d.level == Level::Error).map(|d| r.render(&p.sm, d)).collect());
        }
        let b = driver::Build { release: false, debug: true, native: false, test: test.is_some(), emit_ir: None };
        if let Some(n) = test {
            let Some(i) = p.tests.iter().position(|t| *t.1 == *n).or_else(|| p.tests.iter().position(|t| t.1.contains(n))) else { continue };
            return Ok(DebugExe { path: driver::build(&p, &b)?, entry: Some(p.fn_path(p.tests[i].0)), env: vec![("HENG_TEST_INDEX".into(), i.to_string())] });
        }
        if p.main.is_none() || !has_main { return Err(no_main()); }
        return Ok(DebugExe { path: driver::build(&p, &b)?, entry: None, env: vec![] });
    }
    let n = test.unwrap_or("");
    Err(tr!("no test matches `{n}`", "没有名字里含有 `{n}` 的测试"))
}
fn no_main() -> String { tr!("nothing to run: there is no `fn main()` and there are no top-level statements", "没有可以运行的内容：既没有 `fn main()`，也没有顶层语句") }
fn debug(v: &[String]) -> Result<i32, i32> {
    let a = Args::parse(v, &[], &["--input", "--test"], true).map_err(fail)?;
    if a.has("--help") { return Ok(help("debug")); }
    let exe = debug_exe(a.pos.first().map(|s| s.as_str()), a.get("--test")).map_err(|e| { eprintln!("{}", e.trim_end()); 1 })?;
    Ok(crate::debug::cli(&exe, &a.rest, a.get("--input")))
}

const COMMANDS: &[(&str, &str, &str, &str)] = &[
    ("run", "[file|dir] [-- args]", "build and run", "编译并运行"),
    ("build", "[file|dir] [-o out]", "build an executable", "生成可执行文件"),
    ("check", "[file|dir]", "report errors without building", "只检查，不生成代码"),
    ("test", "[file|dir] [filter]", "run `test` blocks", "运行 `test` 测试"),
    ("debug", "[file|dir] [-- args]", "run under the debugger", "在调试器里运行"),
    ("cost", "[file|dir] [--all]", "list what each line costs: allocations, deep copies, indirect calls", "列出每一行的代价：分配、深拷贝、间接调用"),
    ("fmt", "[file|dir]…", "format source files", "格式化源文件"),
    ("doc", "[name]…", "look up the standard library, or this package", "查标准库（和当前包）的文档"),
    ("new", "<name> [--lib]", "create a package", "新建一个包"),
    ("init", "[dir] [--lib]", "turn a directory into a package", "把已有目录变成包"),
    ("add", "<name>[@version]…", "add a dependency", "添加依赖"),
    ("remove", "<name>…", "remove a dependency", "移除依赖"),
    ("update", "[name]…", "raise dependencies to the newest compatible version", "把依赖更新到最新的兼容版本"),
    ("tree", "[--audit]", "show the dependency tree", "显示依赖树"),
    ("fetch", "", "download dependencies", "下载全部依赖"),
    ("search", "<word>", "search the registry", "在包仓库里搜索"),
    ("publish", "[--dry-run]", "publish this package", "发布当前包"),
    ("yank", "<name>@<version>", "withdraw a published version", "撤回已发布的版本"),
    ("registry", "serve <dir> | token <dir> <user>", "run your own registry", "运行自己的包仓库"),
    ("lsp", "", "language server for editors", "语言服务器（由编辑器启动）"),
    ("dap", "", "debug adapter for editors", "调试适配器（由编辑器启动）"),
];
fn usage() -> String {
    let mut s = format!("{} {}\n\n{}\n  heng <{}> […]\n  heng {} […]\n\n{}\n", tr!("Heng", "衡（Heng）"), env!("CARGO_PKG_VERSION"), tr!("Usage:", "用法："), tr!("command", "命令"), tr!("file.heng", "文件.heng"), tr!("Commands:", "命令："));
    for (c, a, en, zh) in COMMANDS { s.push_str(&format!("  {:<10} {:<34} {}\n", c, a, if lang_zh() { zh } else { en })); }
    s.push_str(&tr!("\nRun `heng <command> --help` for details.\n", "\n`heng <命令> --help` 查看详细说明。\n"));
    s
}
pub fn help(c: &str) -> i32 {
    let Some((n, a, en, zh)) = COMMANDS.iter().find(|x| x.0 == c) else { print!("{}", usage()); return 0 };
    println!("heng {n} {a}\n  {}\n", if lang_zh() { zh } else { en });
    let opts: &[(&str, &str, &str)] = match c {
        "run" | "build" => &[("-r, --release", "optimize for speed (same semantics)", "全力优化（语义不变，只是更快）"), ("-g, --debug", "no optimization, with debug information", "不优化，带调试信息"), ("--native", "use every instruction of this CPU", "使用本机 CPU 的全部指令"), ("--emit-ir <file>", "also write LLVM IR", "同时输出 LLVM IR"), ("-q, --quiet", "hide warnings", "不显示警告")],
        "test" => &[("--filter <text>", "only tests whose name contains this", "只运行名字里含有它的测试"), ("--exact", "the filter must be the whole name", "名字必须完全相同"), ("--jobs <n>", "tests to run at the same time", "同时运行的测试个数"), ("--list", "list the tests without running them", "只列出，不运行"), ("--json", "one JSON object per line, for tools", "每行输出一个 JSON 对象，供工具使用"), ("-r, --release", "optimize for speed (same semantics)", "全力优化（语义不变，只是更快）"), ("-g, --debug", "no optimization, with debug information", "不优化，带调试信息"), ("--native", "use every instruction of this CPU", "使用本机 CPU 的全部指令"), ("--emit-ir <file>", "also write LLVM IR", "同时输出 LLVM IR"), ("-q, --quiet", "hide warnings", "不显示警告")],
        "debug" => &[("--test <name>", "debug this test instead of the program", "调试名字里含有它的测试"), ("--input <file>", "standard input for the program", "程序的标准输入来自这个文件")],
        "fmt" => &[("--check", "only report files that are not formatted", "只报告没有格式化的文件，不改动"), ("-q, --quiet", "do not print the summary", "不显示统计"), ("-", "read from standard input, write to standard output", "从标准输入读取，写到标准输出")],
        "doc" => &[("--markdown", "print Markdown; without a name, the whole reference", "输出 Markdown；不写名字时是整本参考手册")],
        "new" | "init" => &[("--lib", "a library instead of a program", "建一个库，而不是程序"), ("--name <name>", "package name, if it differs from the directory", "包名（与目录名不同时使用）")],
        "add" => &[("--dev", "only for tests and examples", "只在测试和示例里使用"), ("--path <dir>", "a package on this computer", "本机上的包"), ("--git <url>", "a git repository, with --tag, --rev or --branch", "git 仓库，配合 --tag、--rev 或 --branch"), ("--dir <dir>", "the package's directory inside the git repository", "包在 git 仓库里的子目录"), ("--as <name>", "import it under another name", "用另一个名字 import")],
        "update" => &[("--dry-run", "only show what would change", "只显示会发生的变化")],
        "tree" => &[("--audit", "list what each package can do: unsafe code, files, network, processes", "列出每个包用到的能力：unsafe、文件、网络、进程等")],
        "publish" => &[("--dry-run", "check and pack, but do not publish", "只检查和打包，不发布"), ("--output <file>", "also write the archive to a file", "同时把归档写到文件")],
        "yank" => &[("--undo", "make the version available again", "恢复已撤回的版本")],
        "registry" => &[("--address <addr>", "listen here (default 127.0.0.1:7117)", "监听地址（默认 127.0.0.1:7117）")],
        "cost" => &[("--all", "also list releases at the end of scopes and run-time checks", "同时列出离开作用域时的释放和运行时检查"), ("--why", "show the calls that lead to each allocation", "显示每处分配是经过哪些调用发生的")],
        "check" => &[("--json", "one JSON object per diagnostic", "每条诊断输出一个 JSON 对象"), ("--fix", "apply the fixes that leave no choice", "自动改好只有一种改法的错误"), ("-q, --quiet", "hide warnings", "不显示警告")],
        _ => &[],
    };
    for (o, en, zh) in opts { println!("  {:<18} {}", o, if lang_zh() { zh } else { en }); }
    0
}

pub fn main() -> i32 {
    // 输出到已关闭的管道时安静退出
    extern "C" { fn signal(n: i32, h: usize) -> usize; }
    unsafe { signal(13, 0); }
    let v: Vec<String> = std::env::args().skip(1).collect();
    let Some(c) = v.first() else { print!("{}", usage()); return 0 };
    let r = match c.as_str() {
        "run" => run(&v[1..]),
        "build" => build(&v[1..]),
        "check" => check(&v[1..]),
        "cost" => cost(&v[1..]),
        "test" => test(&v[1..]),
        "debug" => debug(&v[1..]),
        "dap" => Ok(crate::debug::dap()),
        "lsp" => Ok(crate::lsp::run()),
        "fmt" => fmt(&v[1..]),
        "doc" => crate::doc::run(&v[1..]),
        "new" => crate::pkg::new(&v[1..], false),
        "init" => crate::pkg::new(&v[1..], true),
        "add" => crate::pkg::add(&v[1..]),
        "remove" => crate::pkg::remove(&v[1..]),
        "update" => crate::pkg::update(&v[1..]),
        "tree" => crate::pkg::tree(&v[1..]),
        "fetch" => crate::pkg::fetch(&v[1..]),
        "search" => crate::pkg::search(&v[1..]),
        "publish" => crate::pkg::publish(&v[1..]),
        "yank" => crate::pkg::yank(&v[1..]),
        "registry" => crate::pkg::registry(&v[1..]),
        "dump-mir" => dump_mir(&v[1..]),
        "version" | "--version" | "-V" => { println!("heng {}", env!("CARGO_PKG_VERSION")); Ok(0) }
        "help" | "--help" | "-h" => Ok(match v.get(1) { Some(c) => help(c), None => { print!("{}", usage()); 0 } }),
        // heng 文件.heng 参数…
        f if f.ends_with(".heng") || Path::new(f).is_file() || f.starts_with('-') && v.iter().any(|x| x.ends_with(".heng")) => run(&v),
        c => { let mut s = tr!("unknown command `{c}`", "未知命令 `{c}`"); if let Some(k) = collect::similar(c, COMMANDS.iter().map(|k| Sym::new(k.0))) { s.push_str(&tr!("; did you mean `{k}`?", "；是不是想写 `{k}`？")); } eprintln!("{s}\n"); eprint!("{}", usage()); Ok(2) }
    };
    r.unwrap_or_else(|c| c)
}
/// 开发用：打印中间表示
fn dump_mir(v: &[String]) -> Result<i32, i32> {
    let p = analyze(open(v.first().map(|s| s.as_str()))?);
    report(&p, false, true);
    for k in 0..p.fns.len() {
        let f = FnId(k as u32);
        let want = match v.get(1) { Some(n) => p.fn_path(f).contains(n.as_str()), None => !p.is_std_mod(p.func(f).module) };
        if !want { continue; }
        if let Some(mut b) = crate::mir::build::build(&p, f) { if !v.iter().any(|x| x == "--raw") { crate::mir::drops::elaborate(&p, &mut b); } println!("{}", b.dump(&p)); }
    }
    Ok(0)
}
