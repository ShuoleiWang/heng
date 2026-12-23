//! 从命令行目标（文件、目录或省略）找到要编译的模块。
use crate::base::*;
use crate::sema::collect::Root;
use crate::sema::*;
use crate::tr;
use std::path::{Path, PathBuf};

/// 一次编译的输入
pub struct Unit { pub loader: Loader, pub roots: Vec<Root>, pub name: String, pub has_main: bool, pub root: Option<PathBuf> }

pub fn find_root(from: &Path) -> Option<PathBuf> { from.ancestors().find(|d| d.join("heng.toml").is_file()).map(|d| d.to_path_buf()) }
fn stem(p: &Path) -> String { p.file_stem().map_or(String::new(), |s| s.to_string_lossy().into_owned()) }
pub fn absolute(p: &Path) -> PathBuf {
    let p = if p.is_absolute() { p.to_path_buf() } else { std::env::current_dir().unwrap_or_default().join(p) };
    let mut out = PathBuf::new();
    for c in p.components() { match c { std::path::Component::ParentDir => { out.pop(); } std::path::Component::CurDir => {} c => out.push(c) } }
    out
}
/// 相对于当前目录的写法，较短时使用
pub fn relative(p: &Path) -> String {
    let Ok(cwd) = std::env::current_dir() else { return p.display().to_string() };
    let n = cwd.components().zip(p.components()).take_while(|(a, b)| a == b).count();
    let up = cwd.components().count() - n;
    if up > 3 { return p.display().to_string(); }
    let mut o = PathBuf::new();
    for _ in 0..up { o.push(".."); }
    for c in p.components().skip(n) { o.push(c); }
    if o.as_os_str().is_empty() { ".".into() } else { o.display().to_string() }
}
/// 目录下的全部 .heng 文件（按名字排序，跳过隐藏目录）
pub fn walk(dir: &Path, out: &mut Vec<PathBuf>) {
    let Ok(rd) = std::fs::read_dir(dir) else { return };
    let mut v: Vec<PathBuf> = rd.flatten().map(|e| e.path()).collect();
    v.sort();
    for p in v {
        let n = p.file_name().map_or(String::new(), |n| n.to_string_lossy().into_owned());
        if p.is_dir() { if !n.starts_with('.') && n != "target" { walk(&p, out); } } else if n.ends_with(".heng") { out.push(p); }
    }
}
/// 源文件相对于包源码根的模块路径
fn module_path(src: &Path, file: &Path) -> Option<Vec<Sym>> { Some(file.with_extension("").strip_prefix(src).ok()?.components().map(|c| Sym::new(&c.as_os_str().to_string_lossy())).collect()) }

impl Unit {
    /// target 省略时使用当前目录所在的包
    pub fn open(target: Option<&str>, overlay: std::collections::HashMap<PathBuf, String>) -> Result<Unit, String> {
        let path = absolute(Path::new(target.unwrap_or(".")));
        if path.is_dir() {
            let Some(root) = find_root(&path) else { let d = path.display(); return Err(tr!("no heng.toml in `{d}` or any parent directory; pass a file, or create a package with `heng new`", "`{d}` 及其上级目录里都没有 heng.toml；请指定一个文件，或用 `heng new` 新建一个包")) };
            let src = root.join("src");
            let (main, lib) = (src.join("main.heng"), src.join("lib.heng"));
            let has_main = main.exists() || overlay.contains_key(&main);
            if !has_main && !lib.exists() { let d = src.display(); return Err(tr!("expected `{d}/main.heng` or `{d}/lib.heng`", "需要有 `{d}/main.heng` 或 `{d}/lib.heng`")); }
            let entry = if has_main { main } else { lib.clone() };
            let mut u = Unit::package(&root, entry, overlay, has_main)?;
            if has_main && lib.exists() { u.roots.push(Root { pkg: 1, path: vec![Sym::new("lib")], is_main: false }); }
            return Ok(u);
        }
        if !path.exists() && !overlay.contains_key(&path) { let d = path.display(); return Err(tr!("cannot read `{d}`", "无法读取 `{d}`")); }
        if let Some(root) = find_root(&path) {
            let src = root.join("src");
            let main = src.join("main.heng");
            if let (Some(m), false) = (module_path(&src, &path), path == main) {
                // 包里的普通模块：以它的模块身份编译
                let lib = src.join("lib.heng");
                let entry = if path == lib { lib } else if main.exists() { main } else { lib };
                let is_entry = path == entry;
                let mut u = Unit::package(&root, entry, overlay, false)?;
                u.roots = vec![Root { pkg: 1, path: if is_entry { vec![] } else { m }, is_main: true }];
                u.name = stem(&path);
                return Ok(u);
            }
            let name = stem(&path);
            let is_main = path == main;
            let mut u = Unit::package(&root, path, overlay, true)?;
            if !is_main { u.name = name; }
            return Ok(u);
        }
        let mut l = Loader::new();
        l.overlay = overlay;
        l.display_base = std::env::current_dir().ok();
        l.pkgs.push(PkgSource { name: "main".into(), root: path.parent().unwrap_or(Path::new(".")).to_path_buf(), entry: path.clone(), deps: Map::default() });
        Ok(Unit { loader: l, roots: vec![Root { pkg: 1, path: vec![], is_main: true }], name: stem(&path), has_main: true, root: None })
    }
    fn package(root: &Path, entry: PathBuf, overlay: std::collections::HashMap<PathBuf, String>, has_main: bool) -> Result<Unit, String> {
        let mut l = Loader::new();
        l.overlay = overlay;
        l.display_base = std::env::current_dir().ok();
        let name = crate::pkg::load_graph(root, entry, &mut l)?;
        Ok(Unit { loader: l, roots: vec![Root { pkg: 1, path: vec![], is_main: true }], name, has_main, root: Some(root.to_path_buf()) })
    }
    /// 把 src/ 里没有被 import 到的模块也算进来
    pub fn whole(mut self) -> Unit {
        let Some(root) = &self.root else { return self };
        let src = root.join("src");
        let mut files = vec![];
        walk(&src, &mut files);
        files.extend(self.loader.overlay.keys().filter(|p| p.starts_with(&src) && !p.exists()).cloned());
        for f in files {
            if f == self.loader.pkgs[1].entry { continue; }
            if let Some(m) = module_path(&src, &f) { if !self.roots.iter().any(|r| r.path == m) { self.roots.push(Root { pkg: 1, path: m, is_main: false }); } }
        }
        self
    }
    /// 包里所有带测试的入口：源码模块合为一个，tests/ 下每个文件各一个
    pub fn tests(target: Option<&str>) -> Result<Vec<Unit>, String> {
        let first = Unit::open(target, Default::default())?;
        let whole = target.map_or(true, |t| absolute(Path::new(t)).is_dir());
        let Some(root) = first.root.clone().filter(|_| whole) else { return Ok(vec![first]) };
        // 没有被 import 到的模块也要测试
        let mut out = vec![first.whole()];
        let mut files = vec![];
        walk(&root.join("tests"), &mut files);
        for f in files { let mut u = Unit::open(Some(&f.to_string_lossy()), Default::default())?; u.name = format!("tests/{}", stem(&f)); out.push(u); }
        Ok(out)
    }
}
