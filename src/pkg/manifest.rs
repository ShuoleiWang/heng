//! `heng.toml`：读取、检查和小范围改写（保留用户的注释与排版）。
use super::toml::{self, Table, Toml};
use crate::tr;
use std::path::{Path, PathBuf};

#[derive(Clone, PartialEq, Eq, Debug, Hash)]
pub struct Version { pub major: u64, pub minor: u64, pub patch: u64, pub pre: String }
impl Version {
    pub fn parse(s: &str) -> Option<Version> {
        let (n, pre) = match s.trim().split_once('-') { Some((n, p)) if !p.is_empty() && p.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'.' || b == b'-') => (n, p.to_string()), Some(_) => return None, None => (s.trim(), String::new()) };
        let v: Vec<u64> = n.split('.').map(|x| if x.is_empty() || !x.bytes().all(|b| b.is_ascii_digit()) { None } else { x.parse().ok() }).collect::<Option<_>>()?;
        if v.is_empty() || v.len() > 3 { return None; }
        Some(Version { major: v[0], minor: v.get(1).copied().unwrap_or(0), patch: v.get(2).copied().unwrap_or(0), pre })
    }
    /// 互相兼容的一族：1.x 是一族；0.x 的每个次版本各是一族
    pub fn line(&self) -> (u64, u64) { if self.major > 0 { (self.major, 0) } else { (0, self.minor) } }
}
impl std::fmt::Display for Version { fn fmt(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result { write!(f, "{}.{}.{}", self.major, self.minor, self.patch)?; if !self.pre.is_empty() { write!(f, "-{}", self.pre)?; } Ok(()) } }
impl Ord for Version {
    fn cmp(&self, o: &Version) -> std::cmp::Ordering {
        use std::cmp::Ordering::*;
        // 预发布版本小于正式版本；各段按数字或文字比较
        let pre = |a: &str, b: &str| match (a.is_empty(), b.is_empty()) {
            (true, true) => Equal, (true, false) => Greater, (false, true) => Less,
            _ => { for (x, y) in a.split('.').zip(b.split('.')) { let r = match (x.parse::<u64>(), y.parse::<u64>()) { (Ok(p), Ok(q)) => p.cmp(&q), (Ok(_), _) => Less, (_, Ok(_)) => Greater, _ => x.cmp(y) }; if r != Equal { return r; } } a.split('.').count().cmp(&b.split('.').count()) }
        };
        (self.major, self.minor, self.patch).cmp(&(o.major, o.minor, o.patch)).then_with(|| pre(&self.pre, &o.pre))
    }
}
impl PartialOrd for Version { fn partial_cmp(&self, o: &Version) -> Option<std::cmp::Ordering> { Some(self.cmp(o)) } }

#[derive(Clone, Debug, PartialEq)]
pub enum Src { Registry, Path(String), Git { url: String, kind: &'static str, at: String, dir: String } }
#[derive(Clone, Debug)]
pub struct Dep { /** 代码里 import 用的名字 */ pub name: String, /** 包的真实名字 */ pub package: String, pub req: Option<Version>, pub src: Src, pub line: usize }
#[derive(Clone, Debug)]
pub struct Manifest { pub file: PathBuf, pub name: String, pub version: Version, pub description: String, pub license: String, pub deps: Vec<Dep>, pub dev: Vec<Dep>, pub registry: Option<String> }

const RESERVED: &[&str] = &["std", "core", "main", "lib", "test", "tests", "self", "heng", "target", "src"];
pub fn check_name(n: &str) -> Result<(), String> {
    let ok = n.len() <= 64 && n.starts_with(|c: char| c.is_ascii_lowercase()) && n.bytes().all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'_');
    if !ok { return Err(tr!("`{n}` cannot be a package name: use lower-case letters, digits and `_`, starting with a letter", "`{n}` 不能用作包名：只能用小写字母、数字和 `_`，并以字母开头")); }
    if RESERVED.contains(&n) || crate::lexer::KEYWORDS.iter().any(|k| k.0 == n) { return Err(tr!("`{n}` is reserved and cannot be a package name", "`{n}` 是保留名字，不能用作包名")); }
    Ok(())
}

impl Manifest {
    pub fn load(dir: &Path) -> Result<Manifest, String> {
        let file = dir.join("heng.toml");
        let s = std::fs::read_to_string(&file).map_err(|e| { let f = file.display(); tr!("cannot read `{f}`: {e}", "无法读取 `{f}`：{e}") })?;
        Manifest::parse(&s, file)
    }
    pub fn parse(s: &str, file: PathBuf) -> Result<Manifest, String> {
        let shown = std::env::current_dir().ok().and_then(|d| file.strip_prefix(d).ok().map(|p| p.display().to_string())).unwrap_or_else(|| file.display().to_string());
        let at = |l: usize, m: String| if l > 0 { format!("{shown}:{l}: {m}") } else { format!("{shown}: {m}") };
        let t = toml::parse(s).map_err(|(l, m)| at(l, m))?;
        known(&t, &["package", "dependencies", "dev-dependencies", "registry"]).map_err(|(l, m)| at(l, m))?;
        let p = t.table("package").ok_or_else(|| at(0, tr!("the `[package]` section is missing", "缺少 `[package]` 一节")))?;
        known(p, &["name", "version", "description", "license", "authors", "heng", "repository"]).map_err(|(l, m)| at(l, m))?;
        let name = p.str("name").ok_or_else(|| at(t.line("package"), tr!("the package needs a `name`", "缺少包名 `name`")))?.to_string();
        check_name(&name).map_err(|m| at(p.line("name"), m))?;
        let ver = |k: &str| -> Result<Option<Version>, String> { match p.get(k) { None => Ok(None), Some(Toml::Str(s)) => Version::parse(s).map(Some).ok_or_else(|| at(p.line(k), tr!("`{s}` is not a version; write it like `1.2.3`", "`{s}` 不是版本号；应写成 `1.2.3` 这样"))), Some(_) => Err(at(p.line(k), tr!("a version must be in quotes", "版本号要加引号"))) } };
        let version = ver("version")?.unwrap_or(Version { major: 0, minor: 1, patch: 0, pre: String::new() });
        let heng = ver("heng")?;
        if let Some(v) = &heng { let me = Version::parse(env!("CARGO_PKG_VERSION")).unwrap(); if *v > me { return Err(at(p.line("heng"), tr!("this package needs Heng {v} or newer; this is {me}", "这个包需要衡 {v} 或更新的版本，当前是 {me}"))); } }
        let deps = |k: &str| -> Result<Vec<Dep>, String> { t.table(k).map_or(Ok(vec![]), |d| d.items.iter().map(|(n, v, l)| dep(n, v, *l).map_err(|m| at(*l, m))).collect()) };
        let (d, dev) = (deps("dependencies")?, deps("dev-dependencies")?);
        for x in &dev { if d.iter().any(|y| y.name == x.name) { let n = &x.name; return Err(at(x.line, tr!("`{n}` is listed in both `dependencies` and `dev-dependencies`", "`{n}` 同时出现在 `dependencies` 和 `dev-dependencies` 里"))); } }
        for x in d.iter().chain(&dev) { if x.name == name { let n = &x.name; return Err(at(x.line, tr!("a package cannot depend on itself (`{n}`)", "包不能依赖自己（`{n}`）"))); } }
        Ok(Manifest { name, version, description: p.str("description").unwrap_or("").into(), license: p.str("license").unwrap_or("").into(), deps: d, dev, registry: t.table("registry").and_then(|r| r.str("url")).map(|s| s.to_string()), file })
    }
    pub fn dir(&self) -> &Path { self.file.parent().unwrap() }
}
fn known(t: &Table, keys: &[&str]) -> Result<(), (usize, String)> {
    for (k, _, l) in &t.items {
        if !keys.contains(&k.as_str()) {
            let mut m = tr!("unknown key `{k}`", "未知的键 `{k}`");
            if let Some(s) = crate::sema::collect::similar(k, keys.iter().map(|k| crate::base::Sym::new(k))) { m += &tr!("; did you mean `{s}`?", "；是不是想写 `{s}`？"); }
            return Err((*l, m));
        }
    }
    Ok(())
}
fn dep(n: &str, v: &Toml, line: usize) -> Result<Dep, String> {
    check_name(n)?;
    let ver = |s: &str| Version::parse(s).ok_or_else(|| tr!("`{s}` is not a version; write the lowest version you need, like `1.2`", "`{s}` 不是版本号；写出需要的最低版本即可，例如 `1.2`"));
    let t = match v {
        Toml::Str(s) => return Ok(Dep { name: n.into(), package: n.into(), req: Some(ver(s)?), src: Src::Registry, line }),
        Toml::Table(t) => t,
        _ => return Err(tr!("write a version in quotes, or `{{ path = \"…\" }}`", "应写带引号的版本号，或 `{{ path = \"…\" }}`")),
    };
    known(t, &["version", "path", "git", "tag", "rev", "branch", "dir", "package"]).map_err(|e| e.1)?;
    let req = t.str("version").map(ver).transpose()?;
    let package = t.str("package").unwrap_or(n).to_string();
    check_name(&package)?;
    let src = if let Some(p) = t.str("path") { Src::Path(p.into()) }
    else if let Some(u) = t.str("git") {
        let r: Vec<(&'static str, String)> = ["tag", "rev", "branch"].iter().filter_map(|k| t.str(k).map(|v| (*k, v.to_string()))).collect();
        if r.len() != 1 { return Err(tr!("a git dependency needs exactly one of `tag`, `rev` or `branch`", "git 依赖需要写明 `tag`、`rev`、`branch` 中的一个")); }
        if u.starts_with('-') || r[0].1.starts_with('-') { return Err(tr!("invalid git address", "无效的 git 地址")); }
        Src::Git { url: u.into(), kind: r[0].0, at: r[0].1.clone(), dir: t.str("dir").unwrap_or("").into() }
    } else if req.is_some() { Src::Registry } else { return Err(tr!("`{n}` needs a `version`, `path` or `git`", "`{n}` 需要写明 `version`、`path` 或 `git`")) };
    Ok(Dep { name: n.into(), package, req, src, line })
}

/// 在 `[section]` 里写入 `name = value`；已有则替换，没有这一节则在末尾新建
pub fn set_dep(text: &str, section: &str, name: &str, value: Option<&str>) -> String {
    let mut out: Vec<String> = text.lines().map(|l| l.to_string()).collect();
    let head = format!("[{section}]");
    let start = out.iter().position(|l| l.trim().split('#').next().unwrap_or("").trim() == head);
    let key = |l: &str| l.split(['=', '.']).next().map(|k| k.trim().trim_matches('"').to_string());
    if let Some(s) = start {
        let end = out[s + 1..].iter().position(|l| l.trim_start().starts_with('[')).map_or(out.len(), |i| s + 1 + i);
        if let Some(i) = (s + 1..end).find(|i| key(&out[*i]).as_deref() == Some(name) && out[*i].contains('=')) {
            match value { Some(v) => { let tail = out[i].split_once(" #").map(|x| format!("  #{}", x.1)).unwrap_or_default(); out[i] = format!("{name} = {v}{tail}"); } None => { out.remove(i); } }
        } else if let Some(v) = value {
            // 按名字顺序插入；放在这一节最后的空行之前
            let mut at = end;
            while at > s + 1 && out[at - 1].trim().is_empty() { at -= 1; }
            if let Some(i) = (s + 1..at).find(|i| out[*i].contains('=') && !out[*i].trim_start().starts_with('#') && key(&out[*i]).map_or(false, |k| k.as_str() > name)) { at = i; }
            out.insert(at, format!("{name} = {v}"));
        }
    } else if let Some(v) = value {
        while out.last().map_or(false, |l| l.trim().is_empty()) { out.pop(); }
        out.push(String::new());
        out.push(head);
        out.push(format!("{name} = {v}"));
    }
    let mut s = out.join("\n");
    s.push('\n');
    s
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn versions() {
        let v = |s: &str| Version::parse(s).unwrap();
        assert!(v("1.2") < v("1.2.1") && v("1.0.0-beta.2") < v("1.0.0-beta.10") && v("1.0.0-rc.1") < v("1.0.0") && v("0.9") < v("1"));
        assert_eq!((v("1.2").line(), v("0.3.1").line()), ((1, 0), (0, 3)));
        for s in ["", "1.", "a", "1.2.3.4", "1.2-", "-1", "1.+2"] { assert!(Version::parse(s).is_none(), "{s}"); }
    }
    #[test]
    fn editing() {
        let t = "[package]\nname = \"a\"\n\n[dependencies]\n# 说明\nb = \"1.0\" # 重要\nz = \"2\"\n\n[registry]\nurl = \"x\"\n";
        let u = set_dep(t, "dependencies", "m", Some("\"1.1\""));
        assert!(u.contains("# 重要\nm = \"1.1\"\nz = \"2\"\n\n[registry]"), "{u}");
        assert!(set_dep(&u, "dependencies", "b", Some("\"3\"")).contains("b = \"3\"  # 重要\n"));
        assert!(!set_dep(&u, "dependencies", "m", None).contains("m ="));
        assert!(set_dep("[package]\nname = \"a\"\n", "dependencies", "x", Some("\"1\"")).ends_with("\n\n[dependencies]\nx = \"1\"\n"));
    }
    #[test]
    fn errors() {
        let e = |s: &str| Manifest::parse(s, PathBuf::from("/x/heng.toml")).unwrap_err();
        assert!(e("[package]\nnam = \"a\"").contains(":2:"));
        assert!(e("[package]\nname = \"A\"").contains(":2:"));
        assert!(e("[package]\nname = \"a\"\n[dependencies]\nb = \"^1\"").contains(":4:"));
        assert!(e("[package]\nname = \"a\"\n[dependencies]\nb = { git = \"u\" }").contains(":4:"));
        assert!(e("[package]\nname = \"a\"\n[dependencies]\na = \"1\"").contains(":4:"));
    }
}
