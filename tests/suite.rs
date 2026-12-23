//! 端到端测试：
//! - `tests/run/*.heng`   编译并运行，标准输出必须与同名 `.out` 一致；`.code` 给出期望的退出码
//! - `tests/fail/*.heng`  必须报错，且错误恰好出现在 `# error: E0400` 所标的行（多个用逗号隔开）；
//!   文件里标了 `# warning: W0201` 的，警告也要逐一对上
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Mutex;

fn root() -> PathBuf { PathBuf::from(env!("CARGO_MANIFEST_DIR")) }
fn heng() -> Command {
    let mut c = Command::new(env!("CARGO_BIN_EXE_heng"));
    c.env("HENG_LANG", "zh").env("HENG_STD", root().join("std")).current_dir(root().join("tests"));
    c
}
fn files(dir: &str) -> Vec<PathBuf> {
    let mut v: Vec<PathBuf> = std::fs::read_dir(root().join("tests").join(dir)).map(|d| d.flatten().map(|e| e.path()).filter(|p| p.extension().map_or(false, |x| x == "heng")).collect()).unwrap_or_default();
    v.sort();
    if let Ok(f) = std::env::var("ONLY") { v.retain(|p| p.to_string_lossy().contains(&f)); }
    v
}
/// 并行执行，收集失败信息
fn each(dir: &str, f: impl Fn(&Path) -> Result<(), String> + Sync) {
    let list = files(dir);
    let (next, bad) = (AtomicUsize::new(0), Mutex::new(vec![]));
    std::thread::scope(|s| {
        for _ in 0..std::thread::available_parallelism().map_or(2, |n| n.get()) {
            s.spawn(|| loop {
                let Some(p) = list.get(next.fetch_add(1, Ordering::Relaxed)) else { break };
                if let Err(e) = f(p) { bad.lock().unwrap().push(format!("--- {}\n{}", p.file_name().unwrap().to_string_lossy(), e)); }
            });
        }
    });
    let mut bad = bad.into_inner().unwrap();
    bad.sort();
    assert!(bad.is_empty(), "{}/{} 个用例失败\n{}", bad.len(), list.len(), bad.join("\n"));
}
fn rel(p: &Path) -> String { p.strip_prefix(root().join("tests")).unwrap().to_string_lossy().into_owned() }

#[test]
fn run() {
    each("run", |p| {
        let mut modes = vec![vec!["run"], vec!["run", "--release"], vec!["run", "--debug"]];
        if p.with_extension("debug").exists() { modes = vec![vec!["run"]]; }
        for m in modes {
            let mut c = heng();
            c.args(&m).arg(rel(p));
            if let Ok(a) = std::fs::read_to_string(p.with_extension("args")) { c.arg("--"); c.args(a.lines()); }
            if let Ok(f) = std::fs::File::open(p.with_extension("in")) { c.stdin(f); } else { c.stdin(std::process::Stdio::null()); }
            let o = c.output().map_err(|e| e.to_string())?;
            let (out, err) = (String::from_utf8_lossy(&o.stdout), String::from_utf8_lossy(&o.stderr));
            let want = std::fs::read_to_string(p.with_extension("out")).unwrap_or_default();
            let code: i32 = std::fs::read_to_string(p.with_extension("code")).ok().and_then(|s| s.trim().parse().ok()).unwrap_or(0);
            if std::env::var("BLESS").is_ok() { std::fs::write(p.with_extension("out"), out.as_bytes()).unwrap(); continue; }
            if o.status.code() != Some(code) { return Err(format!("{:?}: 退出码 {:?}，期望 {}\n{}{}", m, o.status.code(), code, out, err)); }
            if out != want { return Err(format!("{:?}: 输出不同\n期望：\n{}\n实际：\n{}{}", m, want, out, err)); }
            if let Ok(w) = std::fs::read_to_string(p.with_extension("err")) { for l in w.lines() { if !err.contains(l) { return Err(format!("{:?}: 标准错误里没有 {:?}\n{}", m, l, err)); } } }
        }
        Ok(())
    });
}

#[test]
fn fail() {
    each("fail", |p| {
        let src = std::fs::read_to_string(p).unwrap();
        let warnings = src.contains("# warning: ");
        let mut want: Vec<(usize, String)> = src.lines().enumerate().filter_map(|(i, l)| Some((i + 1, l.split("# error: ").nth(1).or(l.split("# warning: ").nth(1))?))).flat_map(|(i, c)| c.split(',').map(move |c| (i, c.trim().to_string()))).collect();
        let o = heng().args(["check", "--json"]).arg(rel(p)).output().map_err(|e| e.to_string())?;
        let out = String::from_utf8_lossy(&o.stdout).into_owned();
        if o.status.code() != Some(1) { return Err(format!("应当报错并返回 1，实际 {:?}\n{}{}", o.status.code(), out, String::from_utf8_lossy(&o.stderr))); }
        // 每行一个 JSON 对象：{"severity":"error","code":"E0400","file":…,"line":…,…}
        let field = |l: &str, k: &str| l.split(&format!("\"{}\":", k)).nth(1).map(|s| s.trim_start_matches('"').split(|c| c == '"' || c == ',' || c == '}').next().unwrap_or("").to_string()).unwrap_or_default();
        let mut got: Vec<(usize, String)> = out.lines().filter(|l| l.contains("\"severity\":\"error\"") || warnings && l.contains("\"severity\":\"warning\"")).map(|l| (field(l, "line").parse().unwrap_or(0), field(l, "code"))).collect();
        want.sort();
        got.sort();
        got.dedup();
        want.dedup();
        if want != got { return Err(format!("期望 {:?}\n实际 {:?}\n{}", want, got, out)); }
        Ok(())
    });
}

/// 标准库：`tests/std/*.heng` 里的每个 `test` 都必须通过
#[test]
fn std_lib() {
    each("std", |p| {
        let o = heng().arg("test").arg(rel(p)).stdin(std::process::Stdio::null()).output().map_err(|e| e.to_string())?;
        if o.status.code() != Some(0) { return Err(format!("退出码 {:?}\n{}{}", o.status.code(), String::from_utf8_lossy(&o.stdout), String::from_utf8_lossy(&o.stderr))); }
        Ok(())
    });
}

/// 示例：没有任何警告，自带的测试通过；能直接运行的正常结束
#[test]
fn examples() {
    for dir in ["../examples", "../examples/zh-CN"] {
        each(dir, |p| {
            let run = |a: &[&str]| { let o = heng().args(a).arg(p).stdin(std::process::Stdio::null()).output().unwrap(); (o.status.code(), format!("{}{}", String::from_utf8_lossy(&o.stdout), String::from_utf8_lossy(&o.stderr))) };
            let (code, out) = run(&["check"]);
            if code != Some(0) || out.contains("警告") { return Err(out); }
            let (code, out) = run(&["test"]);
            if code != Some(0) { return Err(out); }
            // 会一直运行的服务只检查和测试
            if p.ends_with("07_server.heng") { return Ok(()); }
            let (code, out) = run(&["run"]);
            if code != Some(0) { return Err(format!("退出码 {code:?}\n{out}")); }
            Ok(())
        });
        let o = heng().args(["test", &format!("{dir}/todo")]).output().unwrap();
        assert!(o.status.success() && String::from_utf8_lossy(&o.stderr).contains("通过 4，失败 0"), "{}{}", String::from_utf8_lossy(&o.stdout), String::from_utf8_lossy(&o.stderr));
    }
}

/// 标准库自己的代码也要通过借用检查
#[test]
fn std_borrows() {
    let dir = root().join("std");
    let mods: Vec<String> = std::fs::read_dir(&dir).unwrap().flatten().map(|e| e.file_name().to_string_lossy().into_owned()).filter(|n| n.ends_with(".heng") && n != "prelude.heng").map(|n| n.trim_end_matches(".heng").to_string()).collect();
    let src: String = mods.iter().map(|m| format!("import std.{m} as _{m}\n")).collect::<String>() + "fn main(): pass\n";
    let f = std::env::temp_dir().join(format!("heng_std_{}.heng", std::process::id()));
    std::fs::write(&f, src).unwrap();
    let o = heng().env("HENG_CHECK_STD", "1").arg("check").arg(&f).output().unwrap();
    let _ = std::fs::remove_file(&f);
    assert!(o.status.success(), "{}{}", String::from_utf8_lossy(&o.stdout), String::from_utf8_lossy(&o.stderr));
}
