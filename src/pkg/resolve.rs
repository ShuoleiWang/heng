//! 依赖解析：最小版本选择（MVS）。
//!
//! `x = "1.2"` 的意思是“至少 1.2.0，且与它兼容”。整张依赖图里同一族版本取各处要求中的最大值，
//! 不去找更新的版本。所以结果只取决于各个 heng.toml，今天和明天得到的完全相同；
//! 要用新版本，就用 `heng update` 明确地改 heng.toml。
use super::manifest::{Dep, Manifest, Src, Version};
use super::registry::{Registry, Release};
use super::toml::{self, Toml};
use super::{sha256, tar};
use crate::tr;
use std::collections::{BTreeMap, HashMap};
use std::path::{Path, PathBuf};

#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Key { Registry(String, (u64, u64)), Path(PathBuf), Git(String, String) }
#[derive(Clone, Debug)]
pub struct Node { pub name: String, pub version: Version, pub key: Key, /** 含有 heng.toml 的目录 */ pub dir: PathBuf, pub sha256: String, /** import 名 → 节点 */ pub deps: Vec<(String, usize)>, pub dev: bool }
/// 第 0 个是当前包
pub struct Graph { pub nodes: Vec<Node>, pub root: Manifest }

/// 锁文件里的一项
#[derive(Clone, Debug)]
struct Locked { name: String, version: Version, source: String, sha256: String, deps: Vec<(String, String, Version)> }
struct Cx<'a> { reg: Option<Registry>, lock: Vec<Locked>, /** 锁文件与当前的依赖声明一致，可以完全照用 */ fresh: bool, index: HashMap<String, Vec<Release>>, root: &'a Manifest, offline: bool }

pub fn pkg_cache() -> PathBuf { crate::driver::cache_dir().join("pkg") }

fn read_lock(file: &Path) -> Result<(String, Vec<Locked>), String> {
    let Ok(s) = std::fs::read_to_string(file) else { return Ok((String::new(), vec![])) };
    let f = file.display();
    let t = toml::parse(&s).map_err(|(l, m)| format!("{f}:{l}: {m}"))?;
    let bad = || tr!("{f} is damaged; delete it and build again", "{f} 已损坏；删除后重新构建即可");
    let mut v = vec![];
    if let Some(Toml::Arr(a)) = t.get("package") {
        for x in a {
            let Toml::Table(x) = x else { return Err(bad()) };
            let deps = x.strs("deps").iter().map(|d| { let w: Vec<&str> = d.split(' ').collect(); if w.len() != 3 { return None; } Some((w[0].to_string(), w[1].to_string(), Version::parse(w[2])?)) }).collect::<Option<Vec<_>>>().ok_or_else(bad)?;
            v.push(Locked { name: x.str("name").ok_or_else(bad)?.into(), version: x.str("version").and_then(Version::parse).ok_or_else(bad)?, source: x.str("source").ok_or_else(bad)?.into(), sha256: x.str("sha256").unwrap_or("").into(), deps });
        }
    }
    Ok((t.str("inputs").unwrap_or("").to_string(), v))
}
/// 决定依赖图的全部声明：当前包和各个本地路径依赖的 heng.toml
fn inputs(root: &Manifest) -> String {
    let (mut s, mut todo, mut seen) = (String::new(), vec![root.clone()], vec![root.dir().to_path_buf()]);
    while let Some(m) = todo.pop() {
        for d in m.deps.iter().chain(if m.name == root.name { &m.dev[..] } else { &[] }) {
            s.push_str(&format!("{} {} {} {:?} {:?}\n", m.name, d.name, d.package, d.req.as_ref().map(|v| v.to_string()), d.src));
            if let Src::Path(p) = &d.src { let dir = crate::project::absolute(&m.dir().join(p)); if !seen.contains(&dir) { if let Ok(x) = Manifest::load(&dir) { todo.push(x); } seen.push(dir); } }
        }
    }
    let mut l: Vec<&str> = s.lines().collect();
    l.sort();
    sha256::hex(l.join("\n").as_bytes())[..32].to_string()
}

/// 需要的包仓库：环境变量优先，其次是 heng.toml，最后是用户配置
pub fn registry(m: Option<&Manifest>) -> Option<Registry> {
    let user = || { let f = config_file()?; let t = toml::parse(&std::fs::read_to_string(f).ok()?).ok()?; t.table("registry")?.str("url").map(|s| s.to_string()) };
    if let Some(s) = std::env::var("HENG_REGISTRY").ok().filter(|s| !s.is_empty()) { return Some(Registry::open(&s)); }
    if let Some((m, u)) = m.and_then(|m| Some((m, m.registry.as_ref()?))) { return Some(if u.contains("://") { Registry::open(u) } else { Registry::open(&m.dir().join(u).to_string_lossy()) }); }
    user().map(|s| Registry::open(&s))
}
pub fn config_file() -> Option<PathBuf> { std::env::var_os("XDG_CONFIG_HOME").map(PathBuf::from).or_else(|| std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".config"))).map(|d| d.join("heng/config.toml")) }
pub fn no_registry() -> String { tr!("no package registry is configured\n  set the environment variable HENG_REGISTRY to a directory or an http(s) address,\n  or write `[registry] url = \"…\"` in heng.toml;\n  `heng registry serve <dir>` starts your own", "还没有配置包仓库\n  把环境变量 HENG_REGISTRY 设为一个目录或 http(s) 地址，\n  或者在 heng.toml 里写 `[registry] url = \"…\"`；\n  `heng registry serve 目录` 可以启动自己的仓库") }

impl<'a> Cx<'a> {
    fn releases(&mut self, name: &str) -> Result<&Vec<Release>, String> {
        if !self.index.contains_key(name) {
            if self.offline { return Err(tr!("`{name}` is not in heng.lock, and HENG_OFFLINE forbids looking it up", "heng.lock 里没有 `{name}`，而 HENG_OFFLINE 不允许联网查询")); }
            let reg = self.reg.as_ref().ok_or_else(no_registry)?;
            let v = reg.index(name)?.ok_or_else(|| { let r = reg.name(); tr!("no package named `{name}` in the registry {r}", "包仓库 {r} 里没有叫 `{name}` 的包") })?;
            self.index.insert(name.into(), v);
        }
        Ok(&self.index[name])
    }
    /// 满足要求的最小版本
    fn pick(&mut self, name: &str, req: &Version) -> Result<Release, String> {
        let from_lock = |l: &Locked| Release { version: l.version.clone(), sha256: l.sha256.clone(), deps: l.deps.clone(), yanked: false };
        let locked: Vec<Release> = self.lock.iter().filter(|l| l.name == name && l.source == "registry").map(from_lock).collect();
        let fits = |v: &Version| *v >= *req && v.line() == req.line();
        if self.fresh { if let Some(r) = locked.iter().find(|r| fits(&r.version)) { return Ok(r.clone()); } }
        if let Some(r) = locked.iter().find(|r| r.version == *req) { return Ok(r.clone()); }
        let all = self.releases(name)?;
        let found = all.iter().find(|r| fits(&r.version) && !r.yanked).or_else(|| all.iter().find(|r| r.version == *req)).cloned();
        let list: Vec<String> = all.iter().filter(|r| !r.yanked).map(|r| r.version.to_string()).collect();
        let r = found.ok_or_else(|| { let l = if list.is_empty() { "—".to_string() } else { list.join("、") }; tr!("`{name}` has no version compatible with {req}; available: {l}", "`{name}` 没有与 {req} 兼容的版本；现有：{l}") })?;
        // 已锁定的版本内容不允许变化
        if let Some(l) = locked.iter().find(|l| l.version == r.version) { if l.sha256 != r.sha256 { let v = &r.version; return Err(tr!("the registry now offers different content for {name} {v} than heng.lock recorded; refusing to continue", "包仓库里 {name} {v} 的内容与 heng.lock 记录的不同，拒绝继续")); } }
        Ok(r)
    }
}

pub struct Options { pub offline: bool, pub write_lock: bool }
/// 解析并取得全部依赖
pub fn resolve(root_dir: &Path, o: &Options) -> Result<Graph, String> {
    let root = Manifest::load(root_dir)?;
    let lock_file = root_dir.join("heng.lock");
    let (old_inputs, lock) = read_lock(&lock_file)?;
    let now = inputs(&root);
    let mut cx = Cx { reg: registry(Some(&root)), lock, fresh: old_inputs == now, index: HashMap::new(), root: &root, offline: o.offline };
    let m2 = root.clone();
    let mut nodes = vec![Node { name: root.name.clone(), version: root.version.clone(), key: Key::Path(root.dir().to_path_buf()), dir: root.dir().to_path_buf(), sha256: String::new(), deps: vec![], dev: false }];

    // 1. 从当前包出发，访问所有可能用到的版本；每一族记下要求中的最大值
    let mut best: BTreeMap<(String, (u64, u64)), Release> = BTreeMap::new();
    let mut seen: Vec<(String, Version)> = vec![];
    // 本地与 git 依赖：键 → 节点
    let mut fixed: BTreeMap<Key, usize> = BTreeMap::new();
    // 当前包直接指定来源的包，在整张图里都用它
    let mut patched: HashMap<String, Key> = HashMap::new();
    // （谁, import 名, 目标）
    enum To { Key(Key), Reg(String, (u64, u64)) }
    let mut edges: Vec<(Key, String, To, bool)> = vec![];
    let me = nodes[0].key.clone();
    let mut todo: Vec<(Key, PathBuf, Dep, bool)> = root.deps.iter().map(|d| (d, false)).chain(root.dev.iter().map(|d| (d, true))).map(|(d, dev)| (me.clone(), root.dir().to_path_buf(), d.clone(), dev)).collect();
    // 先处理直接指定来源的，这样它们能替换后面的
    todo.sort_by_key(|t| t.2.src != Src::Registry);
    while let Some((from, dir, d, dev)) = todo.pop() {
        let at = |e: String| { let n = &d.name; tr!("dependency `{n}`: {e}", "依赖 `{n}`：{e}") };
        if let (Src::Registry, Some(k)) = (&d.src, patched.get(&d.package)) {
            let n = &nodes[fixed[k]];
            if let Some(r) = &d.req { if n.version < *r || n.version.line() != r.line() { let v = &n.version; return Err(at(tr!("version {r} is required, but heng.toml points it to {v}", "需要 {r}，但 heng.toml 把它指向了 {v}"))); } }
            edges.push((from, d.name.clone(), To::Key(k.clone()), dev));
            continue;
        }
        match &d.src {
            Src::Registry => {
                let req = d.req.clone().unwrap();
                let r = cx.pick(&d.package, &req).map_err(at)?;
                let line = r.version.line();
                edges.push((from, d.name.clone(), To::Reg(d.package.clone(), line), dev));
                let k = (d.package.clone(), line);
                if best.get(&k).map_or(true, |b| b.version < r.version) { best.insert(k, r.clone()); }
                if seen.contains(&(d.package.clone(), r.version.clone())) { continue; }
                seen.push((d.package.clone(), r.version.clone()));
                for (n, p, v) in &r.deps { todo.push((Key::Registry(format!("{}@{}", d.package, r.version), line), PathBuf::new(), Dep { name: n.clone(), package: p.clone(), req: Some(v.clone()), src: Src::Registry, line: 0 }, false)); }
            }
            Src::Path(_) | Src::Git { .. } => {
                let (key, pdir) = match &d.src {
                    Src::Path(p) => { let x = crate::project::absolute(&dir.join(p)); (Key::Path(x.clone()), x) }
                    Src::Git { url, kind, at: r, dir: sub } => {
                        let source = format!("git+{url}?{kind}={r}&dir={sub}");
                        let known = cx.lock.iter().find(|l| l.source == source).map(|l| l.sha256.clone());
                        let (x, rev) = super::git_checkout(url, kind, r, known, cx.offline).map_err(at)?;
                        (Key::Git(source, rev), x.join(sub))
                    }
                    _ => unreachable!(),
                };
                if key == me { return Err(at(tr!("a package cannot depend on itself", "包不能依赖自己"))); }
                edges.push((from.clone(), d.name.clone(), To::Key(key.clone()), dev));
                if fixed.contains_key(&key) { continue; }
                let m = Manifest::load(&pdir).map_err(at)?;
                if m.name != d.package { let (x, y) = (&m.name, &d.package); return Err(at(tr!("the package there is called `{x}`, not `{y}`; write `package = \"{x}\"` to keep the name", "那里的包叫 `{x}`，不是 `{y}`；想保留这个名字请写 `package = \"{x}\"`"))); }
                if let Some(r) = &d.req { if m.version < *r || m.version.line() != r.line() { let v = &m.version; return Err(at(tr!("version {r} is required, but the package there is {v}", "需要 {r}，但那里的包是 {v}"))); } }
                fixed.insert(key.clone(), nodes.len());
                if from == me { patched.insert(m.name.clone(), key.clone()); }
                for x in &m.deps { todo.push((key.clone(), m.dir().to_path_buf(), x.clone(), false)); }
                nodes.push(Node { name: m.name.clone(), version: m.version.clone(), key, dir: pdir, sha256: String::new(), deps: vec![], dev: false });
            }
        }
    }
    // 2. 只保留从当前包走得到的，按最终选中的版本连线
    let mut at: BTreeMap<(String, (u64, u64)), usize> = BTreeMap::new();
    let mut work = vec![0usize];
    let mut done = vec![false; nodes.len()];
    done[0] = true;
    while let Some(i) = work.pop() {
        let my = nodes[i].key.clone();
        let mine: Vec<(String, Result<usize, (String, (u64, u64))>)> = edges.iter().filter(|e| e.0 == my).map(|e| (e.1.clone(), match &e.2 { To::Key(k) => Ok(fixed[k]), To::Reg(n, l) => Err((n.clone(), *l)) })).collect();
        let mut out: Vec<(String, usize)> = vec![];
        for (name, to) in mine {
            if out.iter().any(|o| o.0 == name) { continue; }
            let j = match to {
                Ok(j) => j,
                Err(k) => match at.get(&k) {
                    Some(j) => *j,
                    None => { let r = &best[&k]; nodes.push(Node { name: k.0.clone(), version: r.version.clone(), key: Key::Registry(format!("{}@{}", k.0, r.version), k.1), dir: PathBuf::new(), sha256: r.sha256.clone(), deps: vec![], dev: false }); done.push(false); at.insert(k, nodes.len() - 1); nodes.len() - 1 }
                },
            };
            out.push((name, j));
            if !done[j] { done[j] = true; work.push(j); }
        }
        nodes[i].deps = out;
    }
    cycle(&nodes)?;
    // 3. 取得内容
    for n in &mut nodes { if let Key::Registry(..) = n.key { n.dir = fetch(&cx, n)?; } }
    // 只被开发依赖用到的
    let mut normal = vec![false; nodes.len()];
    let mut work: Vec<usize> = nodes[0].deps.iter().filter(|d| cx.root.deps.iter().any(|x| x.name == d.0)).map(|d| d.1).collect();
    while let Some(i) = work.pop() { if !std::mem::replace(&mut normal[i], true) { work.extend(nodes[i].deps.iter().map(|d| d.1)); } }
    for (i, n) in nodes.iter_mut().enumerate() { n.dev = i > 0 && !normal[i]; }
    let used: Vec<Node> = nodes.iter().zip(&done).filter(|x| *x.1).map(|x| x.0.clone()).collect();
    if o.write_lock && (!cx.fresh || !lock_file.exists()) { write_lock(&lock_file, &now, &used, &nodes)?; }
    Ok(Graph { nodes, root: m2 })
}
fn cycle(nodes: &[Node]) -> Result<(), String> {
    fn go(n: &[Node], i: usize, st: &mut Vec<u8>, path: &mut Vec<usize>) -> Result<(), String> {
        st[i] = 1;
        path.push(i);
        for (_, j) in &n[i].deps {
            if st[*j] == 1 { let k = path.iter().position(|x| x == j).unwrap(); let s = path[k..].iter().chain([j]).map(|x| n[*x].name.as_str()).collect::<Vec<_>>().join(" → "); return Err(tr!("packages depend on each other in a circle: {s}", "包之间循环依赖：{s}")); }
            if st[*j] == 0 { go(n, *j, st, path)?; }
        }
        path.pop();
        st[i] = 2;
        Ok(())
    }
    go(nodes, 0, &mut vec![0; nodes.len()], &mut vec![])
}
/// 下载、核对校验和、解开到缓存；解开后的目录名含有校验和，所以内容不会变
fn fetch(cx: &Cx, n: &Node) -> Result<PathBuf, String> {
    let (name, v) = (&n.name, &n.version);
    let dir = pkg_cache().join(format!("{name}-{v}-{}", n.sha256.get(..16).unwrap_or("")));
    if dir.join("heng.toml").is_file() { return Ok(dir); }
    if cx.offline { return Err(tr!("{name} {v} has not been downloaded, and HENG_OFFLINE forbids it", "{name} {v} 还没有下载，而 HENG_OFFLINE 不允许联网")); }
    let reg = cx.reg.as_ref().ok_or_else(no_registry)?;
    eprintln!("  {} {name} {v}", crate::cli::paint("1;32", &tr!("fetching", "下载")));
    let data = reg.download(name, v)?;
    let got = sha256::hex(&data);
    if got != n.sha256 { let want = &n.sha256; return Err(tr!("the content of {name} {v} does not match its checksum; refusing to use it\n  expected {want}\n  received {got}", "{name} {v} 的内容与校验和不符，拒绝使用\n  应为 {want}\n  实际 {got}")); }
    super::unpack_into(&tar::unpack(&data)?, &dir)?;
    Ok(dir)
}
fn write_lock(file: &Path, inputs: &str, used: &[Node], all: &[Node]) -> Result<(), String> {
    let mut v: Vec<(String, String)> = vec![];
    for n in &used[1..] {
        let (source, sum) = match &n.key { Key::Registry(..) => ("registry".to_string(), n.sha256.clone()), Key::Git(s, rev) => (s.clone(), rev.clone()), Key::Path(_) => continue };
        let mut deps: Vec<String> = n.deps.iter().map(|d| format!("{} {} {}", d.0, all[d.1].name, all[d.1].version)).collect();
        deps.sort();
        let mut s = format!("\n[[package]]\nname = {}\nversion = \"{}\"\nsource = {}\nsha256 = \"{sum}\"\n", toml::quote(&n.name), n.version, toml::quote(&source));
        if !deps.is_empty() { s.push_str(&format!("deps = [{}]\n", deps.iter().map(|d| toml::quote(d)).collect::<Vec<_>>().join(", "))); }
        v.push((format!("{} {}", n.name, n.version), s));
    }
    // 没有需要锁定的内容：不生成文件
    if v.is_empty() { if file.exists() { let _ = std::fs::remove_file(file); } return Ok(()); }
    v.sort();
    let s = format!("# {}\nversion = 1\ninputs = \"{inputs}\"\n{}", tr!("generated by heng; commit this file, do not edit it", "由 heng 生成；应当提交到版本库，不要手工修改"), v.into_iter().map(|x| x.1).collect::<String>());
    super::write_atomic(file, s.as_bytes())
}
