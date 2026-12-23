//! 包仓库：一个目录，或者提供同样内容的 HTTP 服务。
//!
//! ```text
//! index/<包名>.json            每个版本的校验和与依赖
//! packages/<包名>-<版本>.tar
//! tokens                       能发布的人：每行 “令牌的 SHA-256 名字”
//! ```
//! 已发布的版本不能修改也不能删除，只能标记为 yanked：新的依赖不再选它，已经锁定的不受影响。
use super::manifest::{Manifest, Src, Version};
use super::{sha256, tar};
use crate::json::Json;
use crate::{obj, tr};
use std::io::{BufRead, BufReader, Read, Write};
use std::net::{TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::time::Duration;

const MAX: usize = 64 << 20;
#[derive(Clone, Debug, PartialEq)]
pub enum Registry { Dir(PathBuf), Http(String) }
#[derive(Clone, Debug)]
pub struct Release { pub version: Version, pub sha256: String, /** （import 名, 包名, 最低版本） */ pub deps: Vec<(String, String, Version)>, pub yanked: bool }

impl Registry {
    pub fn open(s: &str) -> Registry { if s.starts_with("http://") || s.starts_with("https://") { Registry::Http(s.trim_end_matches('/').to_string()) } else { Registry::Dir(crate::project::absolute(Path::new(s.strip_prefix("file://").unwrap_or(s)))) } }
    pub fn name(&self) -> String { match self { Registry::Dir(d) => d.display().to_string(), Registry::Http(u) => u.clone() } }
    fn get(&self, path: &str) -> Result<Option<Vec<u8>>, String> {
        match self {
            Registry::Dir(d) => match std::fs::read(d.join(path)) {
                Ok(b) => Ok(Some(b)),
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => { if d.is_dir() { Ok(None) } else { let d = d.display(); Err(tr!("the registry directory `{d}` does not exist", "包仓库目录 `{d}` 不存在")) } }
                Err(e) => Err(e.to_string()),
            },
            Registry::Http(u) => match request("GET", &format!("{u}/{path}"), None, &[])? { (200, b) => Ok(Some(b)), (404, _) => Ok(None), (c, b) => Err(answer(c, &b)) },
        }
    }
    /// 一个包的全部版本，从旧到新
    pub fn index(&self, name: &str) -> Result<Option<Vec<Release>>, String> {
        let Some(b) = self.get(&format!("index/{name}.json"))? else { return Ok(None) };
        let j = Json::parse(&String::from_utf8_lossy(&b))?;
        let mut v: Vec<Release> = j.get("versions").arr().iter().filter_map(|r| Some(Release {
            version: Version::parse(r.get("version").str())?, sha256: r.get("sha256").str().into(), yanked: r.get("yanked").bool(),
            deps: r.get("deps").arr().iter().filter_map(|d| Some((d.get("name").str().into(), d.get("package").str().into(), Version::parse(d.get("version").str())?))).collect(),
        })).collect();
        v.sort_by(|a, b| a.version.cmp(&b.version));
        Ok(Some(v))
    }
    pub fn download(&self, name: &str, v: &Version) -> Result<Vec<u8>, String> { self.get(&format!("packages/{name}-{v}.tar"))?.ok_or_else(|| { let r = self.name(); tr!("`{name}` {v} is not in the registry {r}", "包仓库 {r} 里没有 `{name}` {v}") }) }
    pub fn publish(&self, data: &[u8], token: &str) -> Result<(), String> {
        match self {
            Registry::Dir(d) => { std::fs::create_dir_all(d).map_err(|e| e.to_string())?; accept(d, data, None).map(|_| ()) }
            Registry::Http(u) => match request("PUT", &format!("{u}/publish"), Some(token), data)? { (200, _) => Ok(()), (c, b) => Err(answer(c, &b)) },
        }
    }
    pub fn yank(&self, name: &str, v: &Version, undo: bool, token: &str) -> Result<(), String> {
        match self {
            Registry::Dir(d) => set_yanked(d, name, v, undo, None),
            Registry::Http(u) => match request("PUT", &format!("{u}/yank/{name}/{v}{}", if undo { "/undo" } else { "" }), Some(token), &[])? { (200, _) => Ok(()), (c, b) => Err(answer(c, &b)) },
        }
    }
    /// 名字或说明里含有某个词的包：（名字, 最新版本, 说明）
    pub fn search(&self, word: &str) -> Result<Vec<(String, String, String)>, String> {
        let j = match self { Registry::Dir(d) => listing(d, word), Registry::Http(u) => match request("GET", &format!("{u}/search?q={}", encode(word)), None, &[])? { (200, b) => Json::parse(&String::from_utf8_lossy(&b))?, (c, b) => return Err(answer(c, &b)) } };
        Ok(j.arr().iter().map(|x| (x.get("name").str().into(), x.get("version").str().into(), x.get("description").str().into())).collect())
    }
}
fn answer(c: u16, b: &[u8]) -> String { let s = String::from_utf8_lossy(b); let s = s.trim(); if s.is_empty() || s.starts_with('<') { tr!("the registry answered {c}", "包仓库返回了 {c}") } else { s.to_string() } }
fn encode(s: &str) -> String { s.bytes().map(|b| if b.is_ascii_alphanumeric() || b"-_.".contains(&b) { (b as char).to_string() } else { format!("%{b:02X}") }).collect() }
fn decode(s: &str) -> String { let b = s.as_bytes(); let (mut o, mut i) = (vec![], 0); while i < b.len() { if b[i] == b'%' { if let Some(x) = s.get(i + 1..i + 3).and_then(|h| u8::from_str_radix(h, 16).ok()) { o.push(x); i += 3; continue; } } o.push(if b[i] == b'+' { b' ' } else { b[i] }); i += 1; } String::from_utf8_lossy(&o).into_owned() }

// ---------------------------------------------------------------- 客户端

/// HTTP 自己实现；HTTPS 交给 curl，不在工具链里塞一份 TLS
fn request(method: &str, url: &str, token: Option<&str>, body: &[u8]) -> Result<(u16, Vec<u8>), String> {
    let down = |e: String| tr!("cannot reach the registry ({url}): {e}", "无法连接包仓库（{url}）：{e}");
    if url.starts_with("https://") {
        let mut c = std::process::Command::new("curl");
        c.args(["-sS", "-X", method, "-w", "%{stderr}\n%{http_code}", "--max-time", "120", "--max-filesize", &MAX.to_string()]);
        // 令牌从标准输入传入，不出现在进程列表里
        if method == "PUT" { c.args(["-H", "Expect:", "--data-binary", "@/dev/fd/3"]); }
        c.args(["-K", "-", "--", url]);
        return super::curl(c, token, body).map_err(down);
    }
    let rest = url.strip_prefix("http://").ok_or_else(|| down(tr!("unsupported address", "不支持的地址")))?;
    let (host, path) = rest.split_once('/').map_or((rest, String::from("/")), |(h, p)| (h, format!("/{p}")));
    let addr = if host.rsplit(']').next().unwrap_or(host).contains(':') { host.to_string() } else { format!("{host}:80") };
    let mut s = TcpStream::connect(&addr).map_err(|e| down(e.to_string()))?;
    let _ = s.set_read_timeout(Some(Duration::from_secs(60)));
    let auth = token.map_or(String::new(), |t| format!("Authorization: Bearer {t}\r\n"));
    let head = format!("{method} {path} HTTP/1.1\r\nHost: {host}\r\nUser-Agent: heng\r\nConnection: close\r\nContent-Length: {}\r\n{auth}\r\n", body.len());
    s.write_all(head.as_bytes()).and_then(|_| s.write_all(body)).map_err(|e| down(e.to_string()))?;
    let mut r = BufReader::new(s);
    let (line, headers) = head_of(&mut r).ok_or_else(|| down(tr!("the answer was cut short", "回应不完整")))?;
    let code = line.split(' ').nth(1).and_then(|c| c.parse().ok()).ok_or_else(|| down(tr!("not an HTTP answer", "不是 HTTP 回应")))?;
    let find = |k: &str| headers.iter().find(|h| h.0 == k).map(|h| h.1.as_str());
    let mut b = vec![];
    if find("transfer-encoding").map_or(false, |v| v.eq_ignore_ascii_case("chunked")) {
        loop {
            let mut l = String::new();
            r.read_line(&mut l).map_err(|e| down(e.to_string()))?;
            let n = usize::from_str_radix(l.trim().split(';').next().unwrap_or(""), 16).map_err(|e| down(e.to_string()))?;
            if n == 0 || b.len() + n > MAX { break; }
            let at = b.len();
            b.resize(at + n, 0);
            r.read_exact(&mut b[at..]).map_err(|e| down(e.to_string()))?;
            r.read_line(&mut l).map_err(|e| down(e.to_string()))?;
        }
    } else if let Some(n) = find("content-length").and_then(|n| n.parse::<usize>().ok()) { if n > MAX { return Err(down(tr!("the answer is too large", "回应太大"))); } b.resize(n, 0); r.read_exact(&mut b).map_err(|e| down(e.to_string()))?; }
    else { r.take(MAX as u64).read_to_end(&mut b).map_err(|e| down(e.to_string()))?; }
    Ok((code, b))
}
fn head_of(r: &mut impl BufRead) -> Option<(String, Vec<(String, String)>)> {
    let mut lines = vec![];
    let mut total = 0;
    loop {
        let mut l = String::new();
        if r.by_ref().take(16384).read_line(&mut l).ok()? == 0 { return None; }
        total += l.len();
        if total > 65536 { return None; }
        let l = l.trim_end();
        if l.is_empty() { break; }
        lines.push(l.to_string());
    }
    let first = if lines.is_empty() { return None } else { lines.remove(0) };
    Some((first, lines.iter().filter_map(|l| l.split_once(':')).map(|(k, v)| (k.trim().to_ascii_lowercase(), v.trim().to_string())).collect()))
}

// ---------------------------------------------------------------- 仓库目录

/// 检查并收下一个包；user 是经过验证的发布者
fn accept(dir: &Path, data: &[u8], user: Option<&str>) -> Result<(String, Version), String> {
    let files = tar::unpack(data)?;
    let toml = files.iter().find(|f| f.0 == "heng.toml").ok_or_else(|| tr!("the package has no heng.toml", "包里没有 heng.toml"))?;
    let m = Manifest::parse(&String::from_utf8_lossy(&toml.1), PathBuf::from("heng.toml"))?;
    if !files.iter().any(|f| f.0 == "src/lib.heng") { return Err(tr!("only libraries can be published: `src/lib.heng` is missing", "只有库才能发布：缺少 `src/lib.heng`")); }
    let mut deps = vec![];
    for d in &m.deps {
        let n = &d.name;
        let (Some(v), Src::Registry | Src::Path(_)) = (&d.req, &d.src) else { return Err(tr!("dependency `{n}` must name a version from the registry", "依赖 `{n}` 必须写明包仓库里的版本")) };
        deps.push(obj! { "name": n.clone(), "package": d.package.clone(), "version": v.to_string() });
    }
    // 同一时间只有一个写入者
    static LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());
    let _l = LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let (name, v) = (&m.name, &m.version);
    let idx = dir.join("index").join(format!("{name}.json"));
    let old = std::fs::read_to_string(&idx).ok().map(|s| Json::parse(&s)).transpose()?.unwrap_or(obj! { "name": name.clone(), "owner": user.unwrap_or(""), "versions": Json::Arr(vec![]) });
    let owner = old.get("owner").str();
    if let Some(u) = user { if owner != u { return Err(tr!("`{name}` belongs to someone else", "`{name}` 属于另一位发布者")); } }
    if old.get("versions").arr().iter().any(|r| r.get("version").str() == v.to_string()) { return Err(tr!("{name} {v} has already been published; published versions never change", "{name} {v} 已经发布过；发布过的版本不能再改")); }
    let mut list = old.get("versions").arr().to_vec();
    let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_secs()) as i64;
    list.push(obj! { "version": v.to_string(), "sha256": sha256::hex(data), "deps": deps, "yanked": false, "published": now });
    let new = obj! { "name": name.clone(), "description": m.description.clone(), "license": m.license.clone(), "owner": owner, "versions": list };
    let pk = dir.join("packages");
    std::fs::create_dir_all(&pk).and_then(|_| std::fs::create_dir_all(dir.join("index"))).map_err(|e| e.to_string())?;
    super::write_atomic(&pk.join(format!("{name}-{v}.tar")), data)?;
    super::write_atomic(&idx, new.pretty().as_bytes())?;
    Ok((name.clone(), v.clone()))
}
fn set_yanked(dir: &Path, name: &str, v: &Version, undo: bool, user: Option<&str>) -> Result<(), String> {
    super::manifest::check_name(name)?;
    let idx = dir.join("index").join(format!("{name}.json"));
    let missing = || tr!("the registry has no {name} {v}", "包仓库里没有 {name} {v}");
    let mut j = Json::parse(&std::fs::read_to_string(&idx).map_err(|_| missing())?)?;
    if let Some(u) = user { if j.get("owner").str() != u { return Err(tr!("`{name}` belongs to someone else", "`{name}` 属于另一位发布者")); } }
    let mut hit = false;
    if let Json::Obj(o) = &mut j { for (k, x) in o { if let ("versions", Json::Arr(l)) = (k.as_str(), x) { for r in l { if r.get("version").str() == v.to_string() { hit = true; if let Json::Obj(f) = r { for y in f { if y.0 == "yanked" { y.1 = Json::Bool(!undo); } } } } } } } }
    if !hit { return Err(missing()); }
    super::write_atomic(&idx, j.pretty().as_bytes())
}
fn listing(dir: &Path, word: &str) -> Json {
    let mut v = vec![];
    let w = word.to_lowercase();
    let mut files: Vec<PathBuf> = std::fs::read_dir(dir.join("index")).map(|d| d.flatten().map(|e| e.path()).collect()).unwrap_or_default();
    files.sort();
    for p in files {
        let Some(j) = std::fs::read_to_string(&p).ok().and_then(|s| Json::parse(&s).ok()) else { continue };
        let (n, d) = (j.get("name").str(), j.get("description").str());
        if !n.contains(&w) && !d.to_lowercase().contains(&w) { continue; }
        let last = j.get("versions").arr().iter().filter(|r| !r.get("yanked").bool()).filter_map(|r| Version::parse(r.get("version").str())).max();
        if let Some(l) = last { v.push(obj! { "name": n, "version": l.to_string(), "description": d }); }
    }
    Json::Arr(v)
}
/// 新建一个发布令牌；仓库里只保存它的哈希
pub fn new_token(dir: &Path, user: &str) -> Result<String, String> {
    let mut b = [0u8; 24];
    std::fs::File::open("/dev/urandom").and_then(|mut f| f.read_exact(&mut b)).map_err(|e| e.to_string())?;
    let t: String = b.iter().map(|x| format!("{x:02x}")).collect();
    std::fs::create_dir_all(dir).map_err(|e| e.to_string())?;
    let mut s = std::fs::read_to_string(dir.join("tokens")).unwrap_or_default();
    s.push_str(&format!("{} {user}\n", sha256::hex(t.as_bytes())));
    super::write_atomic(&dir.join("tokens"), s.as_bytes())?;
    Ok(t)
}

// ---------------------------------------------------------------- 服务器

fn log(s: String) { let mut o = std::io::stdout(); let _ = writeln!(o, "{s}"); let _ = o.flush(); }
pub fn serve(dir: &Path, addr: &str) -> Result<(), String> {
    // 对方断开连接或日志管道关闭时，服务要继续运行
    extern "C" { fn signal(n: i32, h: usize) -> usize; }
    unsafe { signal(13, 1); }
    std::fs::create_dir_all(dir.join("index")).and_then(|_| std::fs::create_dir_all(dir.join("packages"))).map_err(|e| e.to_string())?;
    let l = TcpListener::bind(addr).map_err(|e| format!("{addr}: {e}"))?;
    let (at, d) = (l.local_addr().map_err(|e| e.to_string())?, dir.display());
    log(tr!("serving {d} at http://{at}", "包仓库 {d} 已启动：http://{at}"));
    let busy = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
    for s in l.incoming().flatten() {
        // 连接太多时直接拒绝，不排队
        if busy.load(std::sync::atomic::Ordering::SeqCst) >= 64 { continue; }
        let (dir, busy) = (dir.to_path_buf(), busy.clone());
        busy.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        std::thread::spawn(move || {
            struct Done(std::sync::Arc<std::sync::atomic::AtomicUsize>);
            impl Drop for Done { fn drop(&mut self) { self.0.fetch_sub(1, std::sync::atomic::Ordering::SeqCst); } }
            let _d = Done(busy);
            let _ = s.set_read_timeout(Some(Duration::from_secs(30)));
            let _ = s.set_write_timeout(Some(Duration::from_secs(60)));
            let Ok(c) = s.try_clone() else { return };
            let mut r = BufReader::new(c);
            let Some((line, headers)) = head_of(&mut r) else { return };
            let (code, body, ty) = handle(&dir, &line, &headers, &mut r);
            let text = match code { 200 => "OK", 400 => "Bad Request", 401 => "Unauthorized", 404 => "Not Found", 409 => "Conflict", 413 => "Payload Too Large", _ => "Error" };
            let mut s = s;
            let _ = s.write_all(format!("HTTP/1.1 {code} {text}\r\nContent-Type: {ty}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n", body.len()).as_bytes()).and_then(|_| s.write_all(&body));
        });
    }
    Ok(())
}
fn handle(dir: &Path, line: &str, headers: &[(String, String)], r: &mut impl BufRead) -> (u16, Vec<u8>, &'static str) {
    let (json, text) = ("application/json", "text/plain; charset=utf-8");
    let mut w = line.split(' ');
    let (method, target) = (w.next().unwrap_or(""), w.next().unwrap_or(""));
    let (path, query) = target.split_once('?').unwrap_or((target, ""));
    let find = |k: &str| headers.iter().find(|h| h.0 == k).map(|h| h.1.as_str());
    let parts: Vec<&str> = path.trim_start_matches('/').split('/').collect();
    // 文件名只能由包名和版本组成，不会逃出仓库目录
    let safe = |s: &str| !s.is_empty() && !s.starts_with('.') && s.bytes().all(|b| b.is_ascii_alphanumeric() || b"._-".contains(&b));
    match (method, parts.as_slice()) {
        ("GET", ["index", f]) if safe(f) => std::fs::read(dir.join("index").join(f)).map_or((404, vec![], text), |b| (200, b, json)),
        ("GET", ["packages", f]) if safe(f) => std::fs::read(dir.join("packages").join(f)).map_or((404, vec![], text), |b| (200, b, "application/x-tar")),
        ("GET", ["search"]) => (200, listing(dir, &decode(query.strip_prefix("q=").unwrap_or(""))).to_string().into_bytes(), json),
        ("GET", [""]) => (200, tr!("Heng package registry\n", "衡的包仓库\n").into_bytes(), text),
        ("PUT", p) => {
            let n: usize = find("content-length").and_then(|n| n.parse().ok()).unwrap_or(0);
            if n > MAX { return (413, vec![], text); }
            let mut body = vec![0; n];
            if r.read_exact(&mut body).is_err() { return (400, vec![], text); }
            let hash = find("authorization").and_then(|a| a.strip_prefix("Bearer ")).map(|t| sha256::hex(t.trim().as_bytes()));
            let tokens = std::fs::read_to_string(dir.join("tokens")).unwrap_or_default();
            let user = hash.and_then(|h| tokens.lines().filter_map(|l| l.split_once(' ')).find(|x| x.0 == h).map(|x| x.1.to_string()));
            let Some(user) = user else { return (401, tr!("the publishing token is missing or wrong", "没有提供发布令牌，或令牌不对").into_bytes(), text) };
            let done = match p {
                ["publish"] => accept(dir, &body, Some(&user)).map(|(n, v)| log(tr!("{user} published {n} {v}", "{user} 发布了 {n} {v}"))),
                ["yank", n, v] | ["yank", n, v, "undo"] => Version::parse(v).ok_or_else(|| tr!("not a version", "不是版本号")).and_then(|v| set_yanked(dir, n, &v, p.len() == 4, Some(&user))),
                _ => return (404, vec![], text),
            };
            match done { Ok(()) => (200, b"ok".to_vec(), text), Err(e) => (409, e.into_bytes(), text) }
        }
        _ => (404, vec![], text),
    }
}
