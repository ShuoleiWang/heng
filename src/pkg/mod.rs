//! 包管理器。
//!
//! 设计取舍：
//! - 版本选择用 MVS：没有求解器，结果只取决于 heng.toml；
//! - 永远不执行包里的安装脚本，下载的只有源码；
//! - `heng tree --audit` 列出每个依赖用到的危险能力：unsafe、外部函数、文件、网络、进程。
pub mod manifest;
pub mod registry;
pub mod resolve;
pub mod sha256;
pub mod tar;
pub mod toml;

use crate::base::*;
use crate::cli::{fail, paint, Args};
use crate::sema::*;
use crate::tr;
use manifest::{Manifest, Src, Version};
use resolve::{Graph, Key, Options};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

/// 读取包和它的依赖，填好模块加载器；返回包名
pub fn load_graph(root: &Path, entry: PathBuf, l: &mut Loader) -> Result<String, String> {
    let g = resolve::resolve(root, &Options { offline: offline(), write_lock: true })?;
    // tests/ 与 examples/ 之外的代码不能使用开发依赖
    let src = root.join("src");
    let inside = entry.starts_with(&src);
    // 第 0 个是标准库，所以整体后移一位
    for (i, n) in g.nodes.iter().enumerate() {
        let s = n.dir.join("src");
        let deps = n.deps.iter().filter(|d| i > 0 || !inside || g.root.deps.iter().any(|x| x.name == d.0)).map(|d| (Sym::new(&d.0), d.1 + 1)).collect();
        l.pkgs.push(PkgSource { name: n.name.clone(), entry: if i == 0 { entry.clone() } else { s.join("lib.heng") }, root: s, deps });
    }
    Ok(g.root.name)
}
fn offline() -> bool { std::env::var_os("HENG_OFFLINE").is_some() }

pub fn write_atomic(p: &Path, data: &[u8]) -> Result<(), String> {
    let tmp = p.with_extension(format!("tmp{}", std::process::id()));
    std::fs::write(&tmp, data).and_then(|_| std::fs::rename(&tmp, p)).map_err(|e| { let _ = std::fs::remove_file(&tmp); format!("{}: {e}", p.display()) })
}
/// 先写到旁边的临时目录，写完再改名，所以不会留下只有一半的包
fn unpack_into(files: &[(String, Vec<u8>)], dir: &Path) -> Result<(), String> {
    let e = |e: std::io::Error| format!("{}: {e}", dir.display());
    let tmp = dir.with_extension(format!("tmp{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&tmp);
    for (n, d) in files { let p = tmp.join(n); std::fs::create_dir_all(p.parent().unwrap()).and_then(|_| std::fs::write(&p, d)).map_err(e)?; }
    if dir.exists() { let _ = std::fs::remove_dir_all(&tmp); return Ok(()); }
    std::fs::rename(&tmp, dir).or_else(|x| { let _ = std::fs::remove_dir_all(&tmp); if dir.exists() { Ok(()) } else { Err(x) } }).map_err(e)
}
fn curl(mut c: Command, token: Option<&str>, body: &[u8]) -> Result<(u16, Vec<u8>), String> {
    use std::io::Write;
    use std::os::unix::process::CommandExt;
    // 正文放在 3 号描述符，配置（含令牌）从标准输入传入
    let tmp = crate::driver::cache_dir().join(format!("tmp-{}-body", std::process::id()));
    std::fs::write(&tmp, body).map_err(|e| e.to_string())?;
    let f = std::fs::File::open(&tmp).map_err(|e| e.to_string())?;
    let _ = std::fs::remove_file(&tmp);
    let fd = std::os::fd::AsRawFd::as_raw_fd(&f);
    extern "C" { fn dup2(a: i32, b: i32) -> i32; }
    unsafe { c.pre_exec(move || { if dup2(fd, 3) < 0 { Err(std::io::Error::last_os_error()) } else { Ok(()) } }); }
    let mut ch = c.stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::piped()).spawn().map_err(|e| if e.kind() == std::io::ErrorKind::NotFound { tr!("an https registry needs the `curl` command", "访问 https 的包仓库需要 `curl` 命令") } else { e.to_string() })?;
    if let Some(mut i) = ch.stdin.take() { if let Some(t) = token { let _ = write!(i, "header = \"Authorization: Bearer {}\"\n", t.replace(['"', '\\', '\n'], "")); } }
    let o = ch.wait_with_output().map_err(|e| e.to_string())?;
    let e = String::from_utf8_lossy(&o.stderr).into_owned();
    let (msg, code) = e.rsplit_once('\n').unwrap_or(("", &e));
    match code.trim().parse::<u16>() { Ok(n) if n > 0 => Ok((n, o.stdout)), _ => Err(msg.trim().to_string()) }
}
/// 取得 git 依赖；返回（目录, 提交）。known 是锁文件记录的提交
fn git_checkout(url: &str, kind: &str, at: &str, known: Option<String>, offline: bool) -> Result<(PathBuf, String), String> {
    let base = resolve::pkg_cache().join("git").join(&sha256::hex(url.as_bytes())[..16]);
    let git = |dir: Option<&Path>, args: &[&str]| -> Result<String, String> {
        let mut c = Command::new("git");
        if let Some(d) = dir { c.arg("-C").arg(d); }
        let o = c.args(args).env("GIT_TERMINAL_PROMPT", "0").stdin(Stdio::null()).output().map_err(|e| if e.kind() == std::io::ErrorKind::NotFound { tr!("a git dependency needs the `git` command", "git 依赖需要 `git` 命令") } else { e.to_string() })?;
        if o.status.success() { Ok(String::from_utf8_lossy(&o.stdout).trim().to_string()) } else { Err(String::from_utf8_lossy(&o.stderr).trim().to_string()) }
    };
    if let Some(r) = &known { let d = base.join(r); if d.is_dir() { return Ok((d, r.clone())); } }
    if offline { return Err(tr!("{url} has not been downloaded, and HENG_OFFLINE forbids it", "{url} 还没有下载，而 HENG_OFFLINE 不允许联网")); }
    eprintln!("  {} {url}", paint("1;32", &tr!("fetching", "下载")));
    std::fs::create_dir_all(&base).map_err(|e| e.to_string())?;
    let repo = base.join("repo");
    if repo.is_dir() { git(Some(&repo), &["fetch", "--quiet", "--tags", "--force", "origin", "+refs/heads/*:refs/remotes/origin/*"])?; } else { git(None, &["clone", "--quiet", "--no-checkout", "--", url, &repo.to_string_lossy()])?; }
    let want = known.unwrap_or_else(|| match kind { "tag" => format!("refs/tags/{at}^{{commit}}"), "branch" => format!("refs/remotes/origin/{at}^{{commit}}"), _ => format!("{at}^{{commit}}") });
    let rev = git(Some(&repo), &["rev-parse", "--verify", "--quiet", &want]).map_err(|_| tr!("the repository has no {kind} `{at}`", "仓库里没有 {kind} `{at}`"))?;
    let dir = base.join(&rev);
    if !dir.is_dir() {
        let tmp = base.join(format!("tmp{}", std::process::id()));
        git(Some(&repo), &["worktree", "prune"])?;
        git(Some(&repo), &["worktree", "add", "--quiet", "--detach", "--force", &tmp.to_string_lossy(), &rev])?;
        std::fs::remove_file(tmp.join(".git")).ok();
        std::fs::rename(&tmp, &dir).map_err(|e| e.to_string())?;
    }
    Ok((dir, rev))
}

// ---------------------------------------------------------------- 命令

fn root() -> Result<PathBuf, i32> { let d = crate::project::absolute(Path::new(".")); crate::project::find_root(&d).ok_or_else(|| fail(tr!("no heng.toml here or in any parent directory", "这里和上级目录都没有 heng.toml"))) }
fn say(verb: String, rest: &str) { eprintln!("  {} {rest}", paint("1;32", &verb)); }

pub fn new(v: &[String], here: bool) -> Result<i32, i32> {
    let a = Args::parse(v, &["--lib"], &["--name"], false).map_err(fail)?;
    if a.has("--help") { return Ok(crate::cli::help(if here { "init" } else { "new" })); }
    let dir = match (here, a.pos.first()) { (true, _) => crate::project::absolute(Path::new(a.pos.first().map_or(".", |s| s))), (false, Some(p)) => crate::project::absolute(Path::new(p)), _ => return Err(fail(tr!("give the new package a name: `heng new hello`", "请给新的包起个名字：`heng new hello`"))) };
    let name = a.get("--name").map(|s| s.to_string()).unwrap_or_else(|| dir.file_name().map_or(String::new(), |n| n.to_string_lossy().to_lowercase().replace('-', "_")));
    manifest::check_name(&name).map_err(fail)?;
    if !here && dir.exists() && std::fs::read_dir(&dir).map_or(true, |mut d| d.next().is_some()) { let d = dir.display(); return Err(fail(tr!("`{d}` already exists and is not empty", "`{d}` 已经存在，而且不是空的"))); }
    if dir.join("heng.toml").exists() { return Err(fail(tr!("there is already a heng.toml", "已经有 heng.toml 了"))); }
    let zh = lang_zh();
    let mut files = vec![("heng.toml", format!("[package]\nname = \"{name}\"\nversion = \"0.1.0\"\ndescription = \"\"\n\n[dependencies]\n"))];
    if a.has("--lib") {
        files.push(("src/lib.heng", if zh { "## 两数之和\nfn add(a: int, b: int) -> int: a + b\n\ntest \"加法\":\n    assert add(1, 2) == 3\n".to_string() } else { "## The sum of two numbers\nfn add(a: int, b: int) -> int: a + b\n\ntest \"add\":\n    assert add(1, 2) == 3\n".into() }));
    } else { files.push(("src/main.heng", format!("fn main():\n    print(\"{}\")\n", if zh { "你好，世界" } else { "Hello, world" }))); }
    files.push((".gitignore", "/target/\n".into()));
    for (f, s) in files {
        let p = dir.join(f);
        if p.exists() { continue; }
        std::fs::create_dir_all(p.parent().unwrap()).and_then(|_| std::fs::write(&p, s)).map_err(|e| fail(format!("{}: {e}", p.display())))?;
    }
    say(tr!("created", "已创建"), &name);
    if !here { let d = a.pos[0].as_str(); eprintln!("{}", if a.has("--lib") { tr!("  cd {d} && heng test", "  cd {d} && heng test") } else { tr!("  cd {d} && heng run", "  cd {d} && heng run") }); }
    Ok(0)
}

/// 改写 heng.toml；解析失败时恢复原样
fn edit(root: &Path, f: impl FnOnce(&str) -> String) -> Result<Graph, i32> {
    let file = root.join("heng.toml");
    let old = std::fs::read_to_string(&file).map_err(|e| fail(e.to_string()))?;
    let new = f(&old);
    write_atomic(&file, new.as_bytes()).map_err(fail)?;
    resolve::resolve(root, &Options { offline: offline(), write_lock: true }).map_err(|e| { let _ = write_atomic(&file, old.as_bytes()); fail(e) })
}
fn latest(reg: &registry::Registry, name: &str, line: Option<(u64, u64)>) -> Result<Option<Version>, String> {
    let r = reg.name();
    let v = reg.index(name)?.ok_or_else(|| tr!("no package named `{name}` in the registry {r}", "包仓库 {r} 里没有叫 `{name}` 的包"))?;
    let ok = |x: &&registry::Release| !x.yanked && line.map_or(true, |l| x.version.line() == l);
    Ok(v.iter().filter(ok).filter(|x| x.version.pre.is_empty()).last().or_else(|| v.iter().filter(ok).last()).map(|x| x.version.clone()))
}
pub fn add(v: &[String]) -> Result<i32, i32> {
    let a = Args::parse(v, &["--dev"], &["--path", "--git", "--tag", "--rev", "--branch", "--dir", "--as"], false).map_err(fail)?;
    if a.has("--help") || a.pos.is_empty() { return Ok(crate::cli::help("add")); }
    let root = root()?;
    let sec = if a.has("--dev") { "dev-dependencies" } else { "dependencies" };
    for spec in &a.pos {
        let (pkg, ver) = spec.split_once('@').map_or((spec.as_str(), None), |(n, v)| (n, Some(v)));
        manifest::check_name(pkg).map_err(fail)?;
        let name = a.get("--as").unwrap_or(pkg);
        let mut f: Vec<(&str, String)> = vec![];
        for k in ["path", "git", "tag", "rev", "branch", "dir"] { if let Some(x) = a.get(&format!("--{k}")) { f.push((k, x.to_string())); } }
        if f.iter().any(|x| x.0 == "path" || x.0 == "git") { if let Some(v) = ver { f.push(("version", v.into())); } }
        else {
            let m = Manifest::load(&root).map_err(fail)?;
            let reg = resolve::registry(Some(&m)).ok_or_else(|| fail(resolve::no_registry()))?;
            let v = match ver { Some(v) => { if Version::parse(v).is_none() { return Err(fail(tr!("`{v}` is not a version", "`{v}` 不是版本号"))); } v.to_string() } None => latest(&reg, pkg, None).map_err(fail)?.ok_or_else(|| fail(tr!("`{pkg}` has no usable version", "`{pkg}` 没有可用的版本")))?.to_string() };
            f.push(("version", v));
        }
        if name != pkg { f.push(("package", pkg.into())); }
        let value = if let [("version", v)] = f.as_slice() { toml::quote(v) } else { format!("{{ {} }}", f.iter().map(|(k, v)| format!("{k} = {}", toml::quote(v))).collect::<Vec<_>>().join(", ")) };
        let g = edit(&root, |t| manifest::set_dep(&manifest::set_dep(t, if a.has("--dev") { "dependencies" } else { "dev-dependencies" }, name, None), sec, name, Some(&value)))?;
        let n = g.nodes[0].deps.iter().find(|d| d.0 == name).map(|d| &g.nodes[d.1]);
        if let Some(n) = n { say(tr!("added", "已添加"), &format!("{} {}", n.name, n.version)); }
    }
    Ok(0)
}
pub fn remove(v: &[String]) -> Result<i32, i32> {
    let a = Args::parse(v, &[], &[], false).map_err(fail)?;
    if a.has("--help") || a.pos.is_empty() { return Ok(crate::cli::help("remove")); }
    let root = root()?;
    for n in &a.pos {
        let m = Manifest::load(&root).map_err(fail)?;
        if !m.deps.iter().chain(&m.dev).any(|d| d.name == *n) { return Err(fail(tr!("`{n}` is not a dependency", "依赖里没有 `{n}`"))); }
        edit(&root, |t| manifest::set_dep(&manifest::set_dep(t, "dependencies", n, None), "dev-dependencies", n, None))?;
        say(tr!("removed", "已移除"), n);
    }
    Ok(0)
}
/// 把要求的最低版本提高到同一族里最新的
pub fn update(v: &[String]) -> Result<i32, i32> {
    let a = Args::parse(v, &["--dry-run"], &[], false).map_err(fail)?;
    if a.has("--help") { return Ok(crate::cli::help("update")); }
    let root = root()?;
    let m = Manifest::load(&root).map_err(fail)?;
    for n in &a.pos { if !m.deps.iter().chain(&m.dev).any(|d| d.name == *n) { return Err(fail(tr!("`{n}` is not a dependency", "依赖里没有 `{n}`"))); } }
    let (mut n, mut newer) = (0, vec![]);
    let mut text: Vec<(&str, String, String, String, String)> = vec![];
    for (d, sec) in m.deps.iter().map(|d| (d, "dependencies")).chain(m.dev.iter().map(|d| (d, "dev-dependencies"))) {
        if !a.pos.is_empty() && !a.pos.contains(&d.name) { continue; }
        let (Src::Registry, Some(req)) = (&d.src, &d.req) else { continue };
        let reg = resolve::registry(Some(&m)).ok_or_else(|| fail(resolve::no_registry()))?;
        if let Some(v) = latest(&reg, &d.package, Some(req.line())).map_err(fail)? {
            if v > *req { let value = if d.package == d.name { toml::quote(&v.to_string()) } else { format!("{{ package = \"{}\", version = \"{v}\" }}", d.package) }; text.push((sec, d.name.clone(), value, req.to_string(), v.to_string())); }
        }
        if let Some(v) = latest(&reg, &d.package, None).map_err(fail)? { if v.line() > req.line() { newer.push((d.name.clone(), v)); } }
    }
    if !text.is_empty() && !a.has("--dry-run") { edit(&root, |t| text.iter().fold(t.to_string(), |t, x| manifest::set_dep(&t, x.0, &x.1, Some(&x.2))))?; }
    for x in &text { n += 1; say(tr!("updated", "已更新"), &format!("{} {} → {}", x.1, x.3, x.4)); }
    // git 依赖：放弃锁定的提交，重新取分支的最新内容
    if m.deps.iter().chain(&m.dev).any(|d| matches!(&d.src, Src::Git { kind: "branch", .. }) && (a.pos.is_empty() || a.pos.contains(&d.name))) && !a.has("--dry-run") { let f = root.join("heng.lock"); let _ = std::fs::remove_file(&f); resolve::resolve(&root, &Options { offline: offline(), write_lock: true }).map_err(fail)?; }
    if n == 0 { eprintln!("{}", tr!("everything is up to date", "已经都是最新的兼容版本")); }
    for (d, v) in newer { eprintln!("  {}", tr!("{d} {v} is available but not compatible; use `heng add {d}@{v}` to switch", "{d} 有不兼容的新版本 {v}，要换用请执行 `heng add {d}@{v}`")); }
    Ok(0)
}
pub fn fetch(v: &[String]) -> Result<i32, i32> {
    let a = Args::parse(v, &[], &[], false).map_err(fail)?;
    if a.has("--help") { return Ok(crate::cli::help("fetch")); }
    let g = resolve::resolve(&root()?, &Options { offline: offline(), write_lock: true }).map_err(fail)?;
    let n = g.nodes.iter().skip(1).filter(|n| !matches!(n.key, Key::Path(_))).count();
    let w = crate::base::many(n, "package");
    eprintln!("{}", tr!("{w} ready", "{n} 个依赖包已就绪"));
    Ok(0)
}

/// 一个包用到的需要留意的能力
struct Audit { lines: usize, unsafes: usize, externs: usize, libs: Vec<String>, uses: Vec<&'static str> }
fn audit(dir: &Path) -> Audit {
    let mut r = Audit { lines: 0, unsafes: 0, externs: 0, libs: vec![], uses: vec![] };
    let mut files = vec![];
    crate::project::walk(&dir.join("src"), &mut files);
    for f in files {
        let Ok(s) = std::fs::read_to_string(&f) else { continue };
        r.lines += s.lines().filter(|l| { let t = l.trim(); !t.is_empty() && !t.starts_with('#') }).count();
        let mut d = Diags::default();
        let (toks, _) = crate::lexer::lex(0, &s, &mut d);
        let count = |k: crate::lexer::T| toks.iter().filter(|t| t.kind == k).count();
        r.unsafes += count(crate::lexer::T::Unsafe);
        r.externs += count(crate::lexer::T::Extern);
        for it in &crate::parser::parse(0, &s, &mut d).items {
            if let crate::ast::Item::Fn(f) = it { if let Some(l) = f.attr("link") { r.libs.push(l.to_string()); } }
            let crate::ast::Item::Import(i) = it else { continue };
            if i.path.first().map_or(true, |p| p.name.as_str() != "std") { continue; }
            let mut mods: Vec<&str> = i.path.get(1).map(|p| p.name.as_str()).into_iter().collect();
            if let (1, crate::ast::ImportKind::Names(n)) = (i.path.len(), &i.kind) { mods.extend(n.iter().map(|x| x.0.name.as_str())); }
            for m in mods { if let Some(k) = ["fs", "net", "http", "process", "os", "thread"].iter().find(|k| **k == m) { if !r.uses.contains(k) { r.uses.push(k); } } }
        }
    }
    r.uses.sort();
    r.libs.sort();
    r.libs.dedup();
    r
}
pub fn tree(v: &[String]) -> Result<i32, i32> {
    let a = Args::parse(v, &["--audit"], &[], false).map_err(fail)?;
    if a.has("--help") { return Ok(crate::cli::help("tree")); }
    let g = resolve::resolve(&root()?, &Options { offline: offline(), write_lock: true }).map_err(fail)?;
    if a.has("--audit") {
        let rows: Vec<(String, Audit, bool)> = g.nodes.iter().map(|n| (format!("{} {}", n.name, n.version), audit(&n.dir), n.dev)).collect();
        let w = rows.iter().map(|r| r.0.len()).max().unwrap_or(0);
        for (n, x, dev) in &rows {
            let mut p = vec![];
            if x.unsafes > 0 { p.push(paint("33", &format!("unsafe×{}", x.unsafes))); }
            if x.externs > 0 { let k = x.externs; p.push(paint("33", &tr!("C functions×{k}", "外部函数×{k}"))); }
            if !x.libs.is_empty() { let l = x.libs.join("、"); p.push(paint("33", &tr!("C libraries: {l}", "C 库：{l}"))); }
            if !x.uses.is_empty() { p.push(format!("std: {}", x.uses.join("、"))); }
            if *dev { p.push(tr!("(development only)", "（仅开发时使用）")); }
            let l = x.lines;
            println!("{n:<w$}  {:>8}  {}", tr!("{l} lines", "{l} 行"), if p.is_empty() { paint("32", &tr!("pure computation", "只做计算")) } else { p.join("  ") });
        }
        return Ok(0);
    }
    fn go(g: &Graph, i: usize, pre: &str, seen: &mut Vec<usize>) {
        let d = &g.nodes[i].deps;
        for (k, (name, j)) in d.iter().enumerate() {
            let (n, last) = (&g.nodes[*j], k + 1 == d.len());
            let src = match &n.key { Key::Path(p) => format!("  ({})", crate::project::relative(p)), Key::Git(s, r) => format!("  ({} {})", s.trim_start_matches("git+").split('?').next().unwrap_or(""), &r[..r.len().min(10)]), _ => String::new() };
            let again = seen.contains(j) && !n.deps.is_empty();
            println!("{pre}{} {}{} {}{}{}", if last { "└─" } else { "├─" }, if *name != n.name { format!("{name} = ") } else { String::new() }, n.name, n.version, src, if again { " …" } else { "" });
            if again { continue; }
            seen.push(*j);
            go(g, *j, &format!("{pre}{}", if last { "   " } else { "│  " }), seen);
        }
    }
    println!("{} {}", g.nodes[0].name, g.nodes[0].version);
    go(&g, 0, "", &mut vec![]);
    Ok(0)
}

fn token() -> Option<String> { std::env::var("HENG_TOKEN").ok().filter(|t| !t.is_empty()).or_else(|| { let t = toml::parse(&std::fs::read_to_string(resolve::config_file()?).ok()?).ok()?; t.table("registry")?.str("token").map(|s| s.to_string()) }) }
pub fn publish(v: &[String]) -> Result<i32, i32> {
    let a = Args::parse(v, &["--dry-run"], &["--output"], false).map_err(fail)?;
    if a.has("--help") { return Ok(crate::cli::help("publish")); }
    let root = root()?;
    let m = Manifest::load(&root).map_err(fail)?;
    if !root.join("src/lib.heng").exists() { return Err(fail(tr!("only libraries can be published: `src/lib.heng` is missing", "只有库才能发布：缺少 `src/lib.heng`"))); }
    let mut miss = vec![];
    if m.description.is_empty() { miss.push("description"); }
    if m.license.is_empty() { miss.push("license"); }
    if !miss.is_empty() { let k = miss.join("、"); return Err(fail(tr!("fill in {k} in heng.toml before publishing", "发布之前请在 heng.toml 里填写 {k}"))); }
    for d in &m.deps { if d.req.is_none() { let n = &d.name; return Err(fail(tr!("dependency `{n}` needs a `version` that others can get from the registry", "依赖 `{n}` 需要写明 `version`，别人才能从包仓库里取得它"))); } if let Src::Git { .. } = d.src { let n = &d.name; return Err(fail(tr!("a published package cannot depend on git (`{n}`)", "发布的包不能依赖 git（`{n}`）"))); } }
    // 内容：清单、说明、许可证、源码
    let mut paths = vec![PathBuf::from("heng.toml")];
    let mut top: Vec<PathBuf> = std::fs::read_dir(&root).map_err(|e| fail(e.to_string()))?.flatten().map(|e| PathBuf::from(e.file_name())).filter(|p| { let n = p.to_string_lossy().to_uppercase(); root.join(p).is_file() && ["README", "LICENSE", "LICENCE", "CHANGELOG", "NOTICE"].iter().any(|k| n.starts_with(k)) }).collect();
    top.sort();
    paths.extend(top);
    let mut src = vec![];
    crate::project::walk(&root.join("src"), &mut src);
    paths.extend(src.into_iter().map(|p| p.strip_prefix(&root).unwrap().to_path_buf()));
    let mut files = paths.iter().map(|p| std::fs::read(root.join(p)).map(|d| (p.to_string_lossy().into_owned(), d)).map_err(|e| fail(format!("{}: {e}", p.display())))).collect::<Result<Vec<_>, _>>()?;
    // 对别人没有意义的内容不放进去：本机路径和开发依赖
    let mut t = String::from_utf8_lossy(&files[0].1).into_owned();
    for d in &m.deps { if let (Src::Path(_), Some(v)) = (&d.src, &d.req) { let v = toml::quote(&v.to_string()); t = manifest::set_dep(&t, "dependencies", &d.name, Some(&if d.package == d.name { v } else { format!("{{ package = \"{}\", version = {v} }}", d.package) })); } }
    for d in &m.dev { t = manifest::set_dep(&t, "dev-dependencies", &d.name, None); }
    files[0].1 = t.into_bytes();
    let data = tar::pack(&files).map_err(fail)?;
    // 用归档里的内容单独编译一次，确认没有漏掉文件
    say(tr!("checking", "检查"), &format!("{} {}", m.name, m.version));
    let tmp = resolve::pkg_cache().join(format!("publish-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&tmp);
    let deps_ok = unpack_into(&files, &tmp).and_then(|_| crate::project::Unit::open(Some(&tmp.to_string_lossy()), Default::default()));
    let bad = match deps_ok { Ok(u) => { let p = crate::cli::analyze(u); crate::cli::report(&p, false, true) } Err(e) => { let _ = std::fs::remove_dir_all(&tmp); return Err(fail(e)); } };
    let _ = std::fs::remove_dir_all(&tmp);
    if bad { return Err(1); }
    if let Some(o) = a.get("--output") { std::fs::write(o, &data).map_err(|e| fail(e.to_string()))?; }
    for f in &files { eprintln!("    {:>7}  {}", f.1.len(), f.0); }
    let sum = sha256::hex(&data);
    eprintln!("    sha256 {sum}");
    if a.has("--dry-run") { eprintln!("{}", tr!("dry run: nothing was published", "演练：没有真正发布")); return Ok(0); }
    let reg = resolve::registry(Some(&m)).ok_or_else(|| fail(resolve::no_registry()))?;
    let t = token();
    if let (registry::Registry::Http(_), None) = (&reg, &t) { return Err(fail(tr!("set HENG_TOKEN to your publishing token", "请把发布令牌放在环境变量 HENG_TOKEN 里"))); }
    reg.publish(&data, t.as_deref().unwrap_or("")).map_err(fail)?;
    say(tr!("published", "已发布"), &format!("{} {} → {}", m.name, m.version, reg.name()));
    Ok(0)
}
pub fn yank(v: &[String]) -> Result<i32, i32> {
    let a = Args::parse(v, &["--undo"], &[], false).map_err(fail)?;
    let Some((n, ver)) = a.pos.first().and_then(|s| s.split_once('@')).and_then(|(n, v)| Some((n, Version::parse(v)?))) else { return Ok(crate::cli::help("yank")) };
    let reg = resolve::registry(None).ok_or_else(|| fail(resolve::no_registry()))?;
    reg.yank(n, &ver, a.has("--undo"), &token().unwrap_or_default()).map_err(fail)?;
    say(if a.has("--undo") { tr!("restored", "已恢复") } else { tr!("yanked", "已撤回") }, &format!("{n} {ver}"));
    Ok(0)
}
pub fn search(v: &[String]) -> Result<i32, i32> {
    let a = Args::parse(v, &[], &[], false).map_err(fail)?;
    if a.has("--help") { return Ok(crate::cli::help("search")); }
    let m = crate::project::find_root(&crate::project::absolute(Path::new("."))).and_then(|r| Manifest::load(&r).ok());
    let reg = resolve::registry(m.as_ref()).ok_or_else(|| fail(resolve::no_registry()))?;
    let r = reg.search(a.pos.first().map_or("", |s| s)).map_err(fail)?;
    if r.is_empty() { eprintln!("{}", tr!("nothing found", "没有找到")); }
    let w = r.iter().map(|x| x.0.len() + x.1.len() + 1).max().unwrap_or(0);
    for (n, v, d) in r { println!("{:<w$}  {d}", format!("{n} {v}")); }
    Ok(0)
}
pub fn registry(v: &[String]) -> Result<i32, i32> {
    let a = Args::parse(v, &[], &["--address"], false).map_err(fail)?;
    match a.pos.iter().map(|s| s.as_str()).collect::<Vec<_>>().as_slice() {
        ["serve", dir] => registry::serve(&crate::project::absolute(Path::new(dir)), a.get("--address").unwrap_or("127.0.0.1:7117")).map_err(fail)?,
        ["token", dir, user] if !user.contains(char::is_whitespace) => { let t = registry::new_token(&crate::project::absolute(Path::new(dir)), user).map_err(fail)?; println!("{t}"); eprintln!("{}", tr!("shown only once; {user} puts it in HENG_TOKEN to publish", "只显示这一次；{user} 把它放进 HENG_TOKEN 就能发布")); }
        _ => return Ok(crate::cli::help("registry")),
    }
    Ok(0)
}
