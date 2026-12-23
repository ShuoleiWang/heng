//! 构建流程：源码 → LLVM IR → clang → 可执行文件，带内容寻址缓存。
use crate::base::*;
use crate::codegen;
use crate::sema::*;
use crate::tr;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::SystemTime;

#[derive(Clone, Debug)]
pub struct Build { pub release: bool, pub debug: bool, pub native: bool, pub test: bool, pub emit_ir: Option<PathBuf> }

pub fn cache_dir() -> PathBuf {
    let d = std::env::var_os("HENG_CACHE").map(PathBuf::from).or_else(|| std::env::var_os("XDG_CACHE_HOME").map(|d| PathBuf::from(d).join("heng"))).or_else(|| std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".cache/heng"))).unwrap_or_else(|| std::env::temp_dir().join("heng-cache"));
    let _ = std::fs::create_dir_all(&d);
    d
}
/// 能用的最低版本：更早的 LLVM 不认识这里生成的不带类型的指针
const CLANG_MIN: u32 = 15;
/// 用哪个 clang：先听 `HENG_CLANG` 的；没有设置时用 `PATH` 里的 `clang`，它不存在或者太旧，就找带版本号的
fn clang() -> &'static str {
    static NAME: std::sync::OnceLock<String> = std::sync::OnceLock::new();
    NAME.get_or_init(|| {
        if let Some(c) = std::env::var("HENG_CLANG").ok().filter(|c| !c.is_empty()) { return c; }
        let dirs: Vec<PathBuf> = std::env::var_os("PATH").map(|p| std::env::split_paths(&p).collect()).unwrap_or_default();
        let find = |n: &str| dirs.iter().map(|d| d.join(n)).find(|f| f.is_file());
        match find("clang") {
            Some(c) if clang_major(&c).map_or(true, |v| v >= CLANG_MIN) => "clang".into(),
            _ => (CLANG_MIN..40).rev().map(|v| format!("clang-{v}")).find(|n| find(n).is_some()).unwrap_or_else(|| "clang".into()),
        }
    })
}
/// 从安装的位置看出版本，例如 `/usr/lib/llvm-14/bin/clang`；每次都启动它去问太慢
fn clang_major(f: &Path) -> Option<u32> {
    let s = std::fs::canonicalize(f).ok()?.to_string_lossy().into_owned();
    ["clang-", "llvm-"].iter().find_map(|k| s.rsplit_once(k)?.1.split(|c: char| !c.is_ascii_digit()).next()?.parse().ok())
}
/// clang 的版本太旧时，说清楚该装什么
fn clang_too_old() -> Option<String> {
    let o = Command::new(clang()).arg("--version").output().ok()?;
    let s = String::from_utf8_lossy(&o.stdout).into_owned();
    let v: u32 = s.split("version ").nth(1)?.split('.').next()?.parse().ok()?;
    let (c, min) = (clang(), CLANG_MIN);
    (v < min).then(|| tr!("`{c}` is version {v}, but Heng needs clang {min} or newer\n  on Debian and Ubuntu: sudo apt install clang-{min}", "`{c}` 的版本是 {v}，衡需要 clang {min} 或更新版本\n  Debian、Ubuntu 上：sudo apt install clang-{min}"))
}
fn run(c: &mut Command) -> Result<(), String> {
    let o = c.output().map_err(|e| if e.kind() == std::io::ErrorKind::NotFound { let (n, min) = (c.get_program().to_string_lossy().into_owned(), CLANG_MIN); tr!("cannot find `{n}`; Heng needs clang {min} or newer to produce machine code\n  on Debian and Ubuntu: sudo apt install clang (or clang-{min} on older releases)", "找不到 `{n}`；衡需要 clang {min} 或更新版本来生成机器码\n  Debian、Ubuntu 上：sudo apt install clang（旧的系统上装 clang-{min}）") } else { e.to_string() })?;
    if o.status.success() { Ok(()) } else { Err(String::from_utf8_lossy(&o.stderr).into_owned()) }
}
/// 生成可执行文件，返回它的路径（在缓存里）
pub fn build(p: &Program, b: &Build) -> Result<PathBuf, String> {
    let (ir, libs) = codegen::generate(p, codegen::Opts { debug: b.debug, test: b.test, frames: !b.release });
    if let Some(f) = &b.emit_ir { std::fs::write(f, &ir).map_err(|e| e.to_string())?; }
    let dir = cache_dir();
    let mut flags = vec![if b.release { "-O3" } else if b.debug { "-O0" } else { "-O1" }.to_string()];
    if b.native { flags.push("-march=native".into()); }
    let libs: Vec<String> = libs.iter().map(|l| format!("-l{l}")).collect();
    let key = hash(&[&ir, RT_C, &flags.join(" "), &libs.join(" "), env!("CARGO_PKG_VERSION"), clang()]);
    let exe = dir.join(format!("exe-{key}"));
    if exe.exists() {
        // 更新时间戳，清理时才知道它最近用过
        let _ = std::fs::File::open(&exe).and_then(|f| f.set_modified(SystemTime::now()));
        return Ok(exe);
    }
    let rt = dir.join(format!("rt-{}.o", hash(&[RT_C, clang()])));
    let tmp = |n: &str| dir.join(format!("tmp-{}-{}", std::process::id(), n));
    if !rt.exists() {
        let (c, o) = (tmp("rt.c"), tmp("rt.o"));
        std::fs::write(&c, RT_C).map_err(|e| e.to_string())?;
        run(Command::new(clang()).args(["-O2", "-g1", "-fPIC", "-c", "-o"]).arg(&o).arg(&c)).map_err(|e| if e.contains("file not found") { tr!("the headers of the C library are missing; install libc6-dev (Debian, Ubuntu), glibc-devel (Fedora) or the like\n{e}", "缺少 C 库的头文件，请安装 libc6-dev（Debian、Ubuntu）、glibc-devel（Fedora）之类的包\n{e}") } else { e })?;
        let _ = std::fs::remove_file(c);
        std::fs::rename(o, &rt).map_err(|e| e.to_string())?;
    }
    let (ll, out) = (tmp("a.ll"), tmp("a.out"));
    std::fs::write(&ll, &ir).map_err(|e| e.to_string())?;
    let mut c = Command::new(clang());
    c.args(&flags).args(["-Wno-override-module", "-x", "ir"]).arg(&ll).args(["-x", "none"]).arg(&rt).arg("-o").arg(&out).args(&libs).args(["-lm", "-lpthread"]);
    if has_lld() { c.arg("-fuse-ld=lld"); }
    if b.release { c.args(["-Wl,--gc-sections"]); }
    let r = run(&mut c);
    if r.is_ok() { let _ = std::fs::remove_file(&ll); }
    r.map_err(|e| link_error(&e).or_else(clang_too_old).unwrap_or_else(|| format!("{}\n{}", tr!("internal compiler error: clang rejected the generated code", "编译器内部错误：clang 不接受生成的代码"), e)))?;
    std::fs::rename(&out, &exe).map_err(|e| e.to_string())?;
    prune(&dir, 1 << 30);
    Ok(exe)
}
/// 缓存的程序总量超过上限时，从最久没用的开始删到一半；顺带清掉异常退出留下的临时文件
fn prune(dir: &Path, limit: u64) {
    let mut v = vec![];
    for e in std::fs::read_dir(dir).into_iter().flatten().flatten() {
        let name = e.file_name().to_string_lossy().into_owned();
        let Some((t, n)) = e.metadata().ok().and_then(|m| Some((m.modified().ok()?, m.len()))) else { continue };
        if name.starts_with("exe-") { v.push((t, n, e.path())); }
        else if name.starts_with("tmp-") && t.elapsed().map_or(false, |a| a.as_secs() > 86400) { let _ = std::fs::remove_file(e.path()); }
    }
    let mut total: u64 = v.iter().map(|x| x.1).sum();
    if total <= limit { return; }
    v.sort();
    for (_, n, p) in v {
        if total <= limit / 2 { break; }
        if std::fs::remove_file(p).is_ok() { total -= n; }
    }
}
/// 链接时缺少 C 库或 C 函数：这是 `extern fn` 的声明有问题，不是编译器出错
fn link_error(e: &str) -> Option<String> {
    let name = |marks: &[&str]| -> Vec<String> {
        let mut v: Vec<String> = e.lines().filter_map(|l| marks.iter().find_map(|m| l.split_once(m))).map(|x| x.1.trim_matches(|c: char| !c.is_ascii_alphanumeric() && c != '_').split([' ', '\'', '`', ':']).next().unwrap_or("").to_string()).collect();
        v.sort();
        v.dedup();
        v
    };
    let libs = name(&["unable to find library -l", "cannot find -l"]);
    if !libs.is_empty() { let l = libs.join("`, `"); return Some(tr!("error: cannot find the C library `{l}`; install its development package, or name its directory in LIBRARY_PATH", "错误：找不到 C 库 `{l}`；请安装它的开发包，或者用环境变量 LIBRARY_PATH 指出它所在的目录")); }
    let fns = name(&["undefined symbol: ", "undefined reference to `"]);
    if !fns.is_empty() { let f = fns.join("`, `"); return Some(tr!("error: no library contains the C function `{f}`; check the name, or add `@link(\"library\")` above its declaration", "错误：找不到 C 函数 `{f}`；请检查名字，或者在它的声明上面加 `@link(\"库名\")`")); }
    None
}
fn has_lld() -> bool { std::env::var_os("PATH").map_or(false, |p| std::env::split_paths(&p).any(|d| d.join("ld.lld").exists())) }
pub fn hash(v: &[&str]) -> String {
    use std::hash::Hasher;
    let mut out = String::new();
    for seed in 0..2u64 { let mut h = FxHasher::default(); h.write_u64(seed); for s in v { h.write(s.as_bytes()); h.write_usize(s.len()); } out.push_str(&format!("{:016x}", h.finish())); }
    out
}
pub fn write_exe(from: &Path, to: &Path) -> Result<(), String> { let _ = std::fs::remove_file(to); std::fs::copy(from, to).map(|_| ()).map_err(|e| e.to_string()) }

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn cache_is_bounded() {
        let d = std::env::temp_dir().join(format!("heng-prune-{}", std::process::id()));
        std::fs::create_dir_all(&d).unwrap();
        let old = |n: &str, size: usize, days: u64| {
            std::fs::write(d.join(n), vec![0; size]).unwrap();
            std::fs::File::open(d.join(n)).unwrap().set_modified(SystemTime::now() - std::time::Duration::from_secs(days * 86400)).unwrap();
        };
        for i in 0..10 { old(&format!("exe-{i}"), 100, i); }
        old("tmp-1-a.ll", 5000, 3);
        old("tmp-2-a.ll", 5000, 0);
        old("rt-x.o", 5000, 90);
        let left = || { let mut v: Vec<String> = std::fs::read_dir(&d).unwrap().map(|e| e.unwrap().file_name().into_string().unwrap()).collect(); v.sort(); v };
        prune(&d, 1000);
        assert_eq!(left().len(), 12, "没超过上限时只清理过期的临时文件");
        prune(&d, 999);
        assert_eq!(left(), ["exe-0", "exe-1", "exe-2", "exe-3", "rt-x.o", "tmp-2-a.ll"]);
        std::fs::remove_dir_all(d).unwrap();
    }
}
