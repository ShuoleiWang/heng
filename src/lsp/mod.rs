//! 语言服务器：`heng lsp`，在标准输入输出上使用 LSP。
//!
//! 编译器检查一个包只要几十毫秒，所以这里没有另写一套“增量分析”：
//! 内容一变就重新分析整个包，诊断、悬停、跳转、补全看到的与 `heng check` 完全相同。
mod complete;
mod features;
pub mod index;

use crate::base::*;
use crate::json::{read_message, write_message, Json};
use crate::obj;
use crate::project::{absolute, find_root, walk, Unit};
use crate::sema::collect::{self, Root};
use crate::sema::*;
use crate::tr;
use crate::ty::FnId;
use index::{offset, path as from_uri, range, std_dir, uri, Analysis};
use std::cell::RefCell;
use std::collections::{BTreeMap, HashMap, VecDeque};
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::mpsc::{channel, Receiver, RecvTimeoutError, Sender};
use std::time::Duration;

/// 一次分析的范围
#[derive(Clone, PartialEq, Eq, PartialOrd, Ord, Debug)]
pub enum Key {
    /// 包的 src/ 目录，合在一起分析
    Pkg(PathBuf),
    /// 单个入口：独立的文件，或包里 tests/、examples/ 下的文件
    File(PathBuf),
    /// 标准库的源码
    Std(PathBuf),
}
enum Event { Msg(Json), /** 后台下载依赖结束 */ Fetched(PathBuf, Result<(), String>), Eof }

struct Doc { text: String, version: Option<i64> }
/// 分析失败（例如 heng.toml 有误）时：哪个文件、哪一行、什么问题
#[derive(Clone)]
pub struct Broken { file: PathBuf, line: usize, msg: String }

pub struct Server {
    docs: HashMap<PathBuf, Doc>,
    /// 内容每变一次加一；分析结果带着它，过期就重做
    gen: u64,
    cache: BTreeMap<Key, (u64, Result<Rc<Analysis>, Broken>)>,
    parsed: Rc<RefCell<Parsed>>,
    /// 当前显示着的诊断
    shown: HashMap<PathBuf, String>,
    /// 工作区里的包
    folders: Vec<PathBuf>,
    std_cache: PathBuf,
    std_names: Vec<(String, String, i64, String)>,
    snippets: bool,
    hints: Hints,
    watch: bool,
    /// 已经尝试过下载依赖的包：heng.toml 当时的内容、结果（None 表示还在下载）
    fetched: HashMap<PathBuf, (String, Option<String>)>,
    tx: Sender<Event>,
    seq: i64,
    down: bool,
}
#[derive(Clone, Copy)]
pub struct Hints { types: bool, moves: bool, params: bool }

const CANCELLED: i64 = -32800;
const MODIFIED: i64 = -32801;

pub fn run() -> i32 {
    // 不在后台悄悄联网：缺少依赖时另起一个 `heng fetch`，并让用户看见
    let offline = std::env::var_os("HENG_OFFLINE").is_some();
    std::env::set_var("HENG_OFFLINE", "1");
    let (tx, rx) = channel();
    let send = tx.clone();
    std::thread::spawn(move || {
        let mut r = std::io::stdin().lock();
        while let Some(m) = read_message(&mut r) { if send.send(Event::Msg(m)).is_err() { return; } }
        let _ = send.send(Event::Eof);
    });
    let mut s = Server {
        docs: HashMap::new(), gen: 1, cache: BTreeMap::new(), parsed: Default::default(), shown: HashMap::new(), folders: vec![], std_cache: std_dir(), std_names: vec![],
        snippets: false, hints: Hints { types: true, moves: true, params: true }, watch: false, fetched: HashMap::new(), tx, seq: 0, down: false,
    };
    s.serve(rx, offline)
}

impl Server {
    fn serve(&mut self, rx: Receiver<Event>, offline: bool) -> i32 {
        let mut queue: VecDeque<Event> = VecDeque::new();
        let mut done = 0;
        loop {
            if queue.is_empty() {
                // 停止输入片刻后再更新诊断
                let e = if done == self.gen { rx.recv().unwrap_or(Event::Eof) } else {
                    match rx.recv_timeout(Duration::from_millis(80)) { Ok(e) => e, Err(RecvTimeoutError::Disconnected) => Event::Eof, Err(RecvTimeoutError::Timeout) => { done = self.gen; self.publish(offline); continue; } }
                };
                queue.push_back(e);
            }
            queue.extend(rx.try_iter());
            match queue.pop_front().unwrap() {
                Event::Eof => return if self.down { 0 } else { 1 },
                Event::Fetched(root, r) => { match (r, self.fetched.get_mut(&root)) { (Err(e), Some(f)) => f.1 = Some(e), _ => { self.fetched.remove(&root); } } self.touch(); }
                Event::Msg(m) => {
                    let method = m.get("method").str().to_string();
                    if method == "exit" { return if self.down { 0 } else { 1 }; }
                    let id = m.get("id").clone();
                    if id.is_null() { self.notify(&method, m.get("params")); continue; }
                    if method.is_empty() { continue; } // 对我们发出的请求的回应
                    if let Some(code) = obsolete(&queue, &id, &method, m.get("params")) { self.fail(id, code, "cancelled"); continue; }
                    match std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| self.request(&method, m.get("params")))) {
                        Ok(Ok(v)) => self.send(obj! { "jsonrpc": "2.0", "id": id, "result": v }),
                        Ok(Err((code, e))) => self.fail(id, code, &e),
                        Err(_) => self.fail(id, -32603, "internal error"),
                    }
                }
            }
        }
    }
    fn send(&self, j: Json) { write_message(&mut std::io::stdout().lock(), &j); }
    fn fail(&self, id: Json, code: i64, msg: &str) { self.send(obj! { "jsonrpc": "2.0", "id": id, "error": obj! { "code": code, "message": msg } }); }
    fn event(&self, method: &str, params: Json) { self.send(obj! { "jsonrpc": "2.0", "method": method, "params": params }); }
    fn ask(&mut self, method: &str, params: Json) { self.seq += 1; self.send(obj! { "jsonrpc": "2.0", "id": self.seq, "method": method, "params": params }); }
    /// 内容有变化
    fn touch(&mut self) { self.gen += 1; }

    fn notify(&mut self, method: &str, p: &Json) {
        let path = from_uri(p.at("textDocument/uri").str());
        match (method, path) {
            ("initialized", _) => {
                if self.watch {
                    let w = ["**/*.heng", "**/heng.toml", "**/heng.lock"].map(|g| obj! { "globPattern": g }).to_vec();
                    self.ask("client/registerCapability", obj! { "registrations": vec![obj! { "id": "watch", "method": "workspace/didChangeWatchedFiles", "registerOptions": obj! { "watchers": w } }] });
                }
                self.touch();
            }
            ("textDocument/didOpen", Some(f)) => { let d = p.get("textDocument"); self.docs.insert(f, Doc { text: d.get("text").str().into(), version: d.get("version").num().map(|n| n as i64) }); self.touch(); }
            ("textDocument/didChange", Some(f)) => {
                let Some(d) = self.docs.get_mut(&f) else { return };
                d.version = p.at("textDocument/version").num().map(|n| n as i64);
                for c in p.get("contentChanges").arr() {
                    let t = c.get("text").str();
                    if c.get("range").is_null() { d.text = t.into(); continue; }
                    let s = SourceFile::new(String::new(), &d.text, false);
                    let (lo, hi) = (offset(&s, c.at("range/start")) as usize, offset(&s, c.at("range/end")) as usize);
                    d.text.replace_range(lo..hi.max(lo), t);
                }
                self.touch();
            }
            ("textDocument/didClose", Some(f)) => { self.docs.remove(&f); self.touch(); }
            ("textDocument/didSave", _) | ("workspace/didChangeWatchedFiles", _) => { self.fetched.clear(); self.touch(); }
            ("workspace/didChangeConfiguration", _) => self.options(p.at("settings/heng")),
            ("workspace/didChangeWorkspaceFolders", _) => {
                for f in p.at("event/removed").arr() { if let Some(f) = from_uri(f.get("uri").str()) { self.folders.retain(|x| *x != f); } }
                for f in p.at("event/added").arr() { self.folders.extend(from_uri(f.get("uri").str())); }
                self.touch();
            }
            _ => {}
        }
    }
    fn options(&mut self, o: &Json) {
        let on = |k: &str| o.at(k) != &Json::Bool(false);
        self.hints = Hints { types: on("inlayHints/types"), moves: on("inlayHints/moves"), params: on("inlayHints/parameters") };
        match o.get("language").str() { "zh" => set_lang_zh(true), "en" => set_lang_zh(false), _ => {} }
    }
    fn request(&mut self, method: &str, p: &Json) -> Result<Json, (i64, String)> {
        if method == "initialize" { return Ok(self.initialize(p)); }
        if method == "shutdown" { self.down = true; return Ok(Json::Null); }
        if method == "workspace/symbol" { return Ok(self.workspace_symbols(p.get("query").str())); }
        if method == "completionItem/resolve" { return Ok(p.clone()); }
        let Some(f) = from_uri(p.at("textDocument/uri").str()) else { return Err((-32601, format!("unknown request: {method}"))) };
        let at = p.get("position");
        Ok(match method {
            "textDocument/completion" => self.completion(&f, at).unwrap_or(Json::Null),
            "textDocument/signatureHelp" => self.signature(&f, at).unwrap_or(Json::Null),
            "textDocument/hover" => self.hover(&f, at).unwrap_or(Json::Null),
            "textDocument/definition" | "textDocument/declaration" => self.definition(&f, at).unwrap_or(Json::Null),
            "textDocument/typeDefinition" => self.type_definition(&f, at).unwrap_or(Json::Null),
            "textDocument/implementation" => self.implementation(&f, at).unwrap_or(Json::Null),
            "textDocument/references" => self.references(&f, at, p.at("context/includeDeclaration").bool()).unwrap_or(Json::Null),
            "textDocument/documentHighlight" => self.highlight(&f, at).unwrap_or(Json::Null),
            "textDocument/prepareRename" => self.prepare_rename(&f, at).map_err(|e| (-32602, e))?,
            "textDocument/rename" => self.rename(&f, at, p.get("newName").str()).map_err(|e| (-32602, e))?,
            "textDocument/documentSymbol" => self.symbols(&f).unwrap_or(Json::Null),
            "textDocument/semanticTokens/full" => self.semantic_tokens(&f).unwrap_or(Json::Null),
            "textDocument/inlayHint" => self.inlay_hints(&f, p.get("range")).unwrap_or(Json::Null),
            "textDocument/codeAction" => self.code_actions(&f, p.get("range")).unwrap_or(Json::Null),
            "textDocument/formatting" => self.formatting(&f).unwrap_or(Json::Null),
            "textDocument/codeLens" => self.code_lens(&f).unwrap_or(Json::Null),
            _ => return Err((-32601, format!("unknown request: {method}"))),
        })
    }
    fn initialize(&mut self, p: &Json) -> Json {
        if std::env::var_os("HENG_LANG").is_none() { if let Some(l) = p.get("locale").opt_str() { set_lang_zh(l.to_lowercase().starts_with("zh")); } }
        self.options(p.get("initializationOptions"));
        self.snippets = p.at("capabilities/textDocument/completion/completionItem/snippetSupport").bool();
        self.watch = p.at("capabilities/workspace/didChangeWatchedFiles/dynamicRegistration").bool();
        self.folders = p.get("workspaceFolders").arr().iter().filter_map(|f| from_uri(f.get("uri").str())).collect();
        if self.folders.is_empty() { self.folders.extend(from_uri(p.get("rootUri").str())); }
        let list = |v: &[&str]| Json::Arr(v.iter().map(|s| (*s).into()).collect());
        obj! {
            "capabilities": obj! {
                "textDocumentSync": obj! { "openClose": true, "change": 2, "save": true },
                "completionProvider": obj! { "triggerCharacters": list(&[".", "@"]) },
                "signatureHelpProvider": obj! { "triggerCharacters": list(&["(", ","]) },
                "hoverProvider": true, "definitionProvider": true, "typeDefinitionProvider": true, "implementationProvider": true,
                "referencesProvider": true, "documentHighlightProvider": true, "documentSymbolProvider": true, "workspaceSymbolProvider": true,
                "renameProvider": obj! { "prepareProvider": true },
                "codeActionProvider": obj! { "codeActionKinds": list(&["quickfix"]) },
                "documentFormattingProvider": true, "inlayHintProvider": true,
                "codeLensProvider": obj! { "resolveProvider": false },
                "semanticTokensProvider": obj! { "legend": obj! { "tokenTypes": list(features::TOKEN_TYPES), "tokenModifiers": list(features::TOKEN_MODS) }, "full": true },
                "workspace": obj! { "workspaceFolders": obj! { "supported": true, "changeNotifications": true } },
            },
            "serverInfo": obj! { "name": "heng", "version": env!("CARGO_PKG_VERSION") },
        }
    }

    // ------------------------------------------------------------ 分析

    /// 文件现在的内容：编辑器里的优先
    pub fn text(&self, f: &Path) -> Option<String> { self.docs.get(f).map(|d| d.text.clone()).or_else(|| std::fs::read_to_string(f).ok()) }
    pub fn key(&self, f: &Path) -> Key {
        if f.starts_with(&self.std_cache) || std::env::var_os("HENG_STD").filter(|d| !d.is_empty()).map_or(false, |d| f.starts_with(absolute(Path::new(&d)))) { return Key::Std(f.into()); }
        match find_root(f) { Some(r) if f.starts_with(r.join("src")) => Key::Pkg(r), _ => Key::File(f.into()) }
    }
    fn unit(&self, key: &Key, probe: Option<(&Path, &str)>) -> Result<Unit, Broken> {
        let mut overlay: HashMap<PathBuf, String> = self.docs.iter().map(|(p, d)| (p.clone(), d.text.clone())).collect();
        if let Some((p, t)) = probe { overlay.insert(p.into(), t.into()); }
        let open = |f: &Path| Unit::open(Some(&f.to_string_lossy()), overlay.clone()).map_err(|e| broken(f, e));
        let mut u = match key {
            Key::Pkg(r) => open(r)?.whole(),
            Key::File(f) => open(f)?,
            Key::Std(f) => {
                let dir = if f.starts_with(&self.std_cache) { self.std_cache.clone() } else { absolute(Path::new(&std::env::var_os("HENG_STD").unwrap_or_default())) };
                let m = f.strip_prefix(&dir).unwrap_or(f).with_extension("");
                let mut loader = Loader::new();
                loader.overlay = overlay;
                loader.index_std = true;
                Unit { loader, roots: vec![Root { pkg: 0, path: m.components().map(|c| Sym::new(&c.as_os_str().to_string_lossy())).collect(), is_main: false }], name: String::new(), has_main: false, root: None }
            }
        };
        u.loader.display_base = None;
        u.loader.parsed = Some(self.parsed.clone());
        Ok(u)
    }
    /// probe：（文件, 换上的内容, 光标位置）。补全时只检查光标所在的函数
    pub fn analyze(&mut self, key: &Key, probe: Option<(&Path, String, usize)>) -> Result<Rc<Analysis>, Broken> {
        if let (None, Some((g, a))) = (&probe, self.cache.get(key)) { if *g == self.gen { return a.clone(); } }
        if crate::parser::ids_used() > 1 << 31 { self.parsed.borrow_mut().clear(); self.cache.clear(); crate::parser::reset_ids(); }
        let r = self.unit(key, probe.as_ref().map(|p| (p.0, p.1.as_str()))).and_then(|u| {
            let std_file = if let Key::Std(f) = key { Some(f.clone()) } else { None };
            let cache = self.std_cache.clone();
            std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                let p = collect::analyze(u.loader, &u.roots);
                let mut a = Analysis::new(p, vec![], &cache);
                let mut fns: Vec<FnId> = if let Some(f) = &std_file { let id = a.file(f); (0..a.p.fns.len() as u32).map(FnId).filter(|f| Some(a.p.func(*f).decl.span.file) == id).collect() } else { crate::cli::user_fns(&a.p) };
                if let Some((f, _, at)) = &probe {
                    let id = a.file(f);
                    fns.retain(|f| { let s = a.p.func(*f).decl.span; Some(s.file) == id && s.contains(*at as u32) });
                    for f in &fns { check::body_of(&a.p, *f); }
                } else { crate::cli::check_each(&a.p, &fns); }
                a.finish(fns);
                Rc::new(a)
            })).map_err(|_| Broken { file: match key { Key::Pkg(r) => r.join("heng.toml"), Key::File(f) | Key::Std(f) => f.clone() }, line: 0, msg: tr!("the compiler crashed while analyzing this code; please report it", "编译器分析这段代码时崩溃了，请报告这个问题") })
        });
        if probe.is_none() { self.cache.insert(key.clone(), (self.gen, r.clone())); }
        r
    }
    pub fn analysis(&mut self, f: &Path) -> Option<(Rc<Analysis>, u32)> { let a = self.analyze(&self.key(f), None).ok()?; let id = a.file(f)?; Some((a, id)) }
    /// 与 f 有关的全部分析：包本身，以及 tests/、examples/ 里的每个入口
    pub fn everything(&mut self, f: &Path) -> Vec<Rc<Analysis>> {
        let me = self.key(f);
        let mut keys = vec![me.clone()];
        if !matches!(me, Key::Std(_)) { if let Some(r) = find_root(f) {
            let src = r.join("src");
            let mut v = vec![];
            walk(&r, &mut v);
            keys.push(Key::Pkg(r.clone()));
            keys.extend(v.into_iter().filter(|f| !f.starts_with(&src) && find_root(f).as_ref() == Some(&r)).map(Key::File));
        } }
        let mut out = vec![];
        let mut seen = std::collections::BTreeSet::new();
        for k in keys { if seen.insert(k.clone()) { out.extend(self.analyze(&k, None).ok()); } }
        out
    }

    // ------------------------------------------------------------ 诊断

    fn publish(&mut self, offline: bool) {
        let mut keys: Vec<Key> = self.docs.keys().filter(|f| f.extension().map_or(false, |e| e == "heng")).map(|f| self.key(f)).collect();
        for f in self.folders.clone().iter().chain(self.docs.keys().filter(|f| f.ends_with("heng.toml")).filter_map(|f| f.parent().map(|p| p.to_path_buf())).collect::<Vec<_>>().iter()) { if f.join("heng.toml").is_file() && f.join("src").is_dir() { keys.push(Key::Pkg(f.clone())); } }
        keys.sort();
        keys.dedup();
        self.cache.retain(|k, v| v.0 == self.gen || keys.contains(k));
        let mut out: BTreeMap<PathBuf, Vec<Json>> = BTreeMap::new();
        for f in self.docs.keys() { out.insert(f.clone(), vec![]); }
        for k in &keys {
            match self.analyze(k, None) {
                Ok(a) => {
                    let list = a.p.diags.borrow();
                    for d in &list.list {
                        let Some(f) = a.paths.get(d.span.file as usize) else { continue };
                        // 每个文件的诊断以它自己所在的分析为准；没有单独分析的文件（被 import 的）也要显示
                        let own = self.key(f);
                        if own != *k && (keys.contains(&own) || matches!(own, Key::Std(_))) { continue; }
                        out.entry(f.clone()).or_default().push(features::diagnostic(&a, d));
                    }
                }
                Err(mut b) => {
                    if let Key::Pkg(_) | Key::File(_) = k { self.fetch(&mut b, offline); }
                    let text = self.text(&b.file).unwrap_or_default();
                    let s = SourceFile::new(String::new(), &text, false);
                    let lo = s.lines.get(b.line).copied().unwrap_or(0);
                    let sp = Span { file: 0, lo, hi: lo + s.line_text(b.line.min(s.lines.len() - 1)).len() as u32 };
                    let d = obj! { "range": range(&s, sp), "severity": 1, "source": "heng", "message": b.msg.clone() };
                    let v = out.entry(b.file.clone()).or_default();
                    if !v.contains(&d) { v.push(d); }
                }
            }
        }
        let gone: Vec<PathBuf> = self.shown.keys().filter(|f| !out.contains_key(*f)).cloned().collect();
        for f in gone { self.shown.remove(&f); self.event("textDocument/publishDiagnostics", obj! { "uri": uri(&f), "diagnostics": Json::Arr(vec![]) }); }
        for (f, v) in out {
            let ver = self.docs.get(&f).and_then(|d| d.version);
            let j = obj! { "uri": uri(&f), "version": ver, "diagnostics": v };
            let s = j.to_string();
            if self.shown.get(&f) != Some(&s) { self.event("textDocument/publishDiagnostics", j); self.shown.insert(f, s); }
        }
    }
    /// 依赖还没有下载：在后台运行一次 `heng fetch`
    fn fetch(&mut self, b: &mut Broken, offline: bool) {
        let Some(root) = b.file.parent().map(|p| p.to_path_buf()).filter(|_| !offline && b.file.ends_with("heng.toml") && b.msg.contains("HENG_OFFLINE")) else { return };
        let toml = std::fs::read_to_string(&b.file).unwrap_or_default();
        let old = self.fetched.get(&root).filter(|f| f.0 == toml).map(|f| f.1.clone());
        b.msg = match &old { Some(Some(e)) => e.clone(), _ => { let e = b.msg.split(['：', ':']).next().unwrap_or(""); tr!("{e}: downloading…", "{e}：正在下载……") } };
        if old.is_some() { return; }
        self.fetched.insert(root.clone(), (toml, None));
        let Ok(exe) = std::env::current_exe() else { return };
        let tx = self.tx.clone();
        std::thread::spawn(move || {
            let r = std::process::Command::new(exe).arg("fetch").current_dir(&root).env_remove("HENG_OFFLINE").stdin(std::process::Stdio::null()).output();
            let r = match r { Ok(o) if o.status.success() => Ok(()), Ok(o) => { let s = String::from_utf8_lossy(&o.stderr); let s = s.trim(); Err(s.strip_prefix("错误：").or(s.strip_prefix("error: ")).unwrap_or(s).to_string()) }, Err(e) => Err(e.to_string()) };
            let _ = tx.send(Event::Fetched(root, r));
        });
    }
}

/// 后面的消息已经取消了这个请求，或者又改动了同一个文件
fn obsolete(queue: &VecDeque<Event>, id: &Json, method: &str, p: &Json) -> Option<i64> {
    let doc = p.at("textDocument/uri").str();
    let passive = matches!(method, "textDocument/semanticTokens/full" | "textDocument/inlayHint" | "textDocument/codeLens" | "textDocument/documentHighlight" | "textDocument/codeAction");
    queue.iter().find_map(|e| {
        let Event::Msg(m) = e else { return None };
        match m.get("method").str() {
            "$/cancelRequest" if m.at("params/id") == id => Some(CANCELLED),
            "textDocument/didChange" if passive && m.at("params/textDocument/uri").str() == doc => Some(MODIFIED),
            _ => None,
        }
    })
}
/// `heng.toml:3: 说明` → 位置和说明
fn broken(target: &Path, e: String) -> Broken {
    let file = find_root(target).map_or(target.to_path_buf(), |r| r.join("heng.toml"));
    if let Some((head, msg)) = e.split_once(": ") {
        let mut it = head.rsplitn(2, ':');
        if let (Some(n), Some(f)) = (it.next().and_then(|n| n.parse::<usize>().ok()), it.next()) { return Broken { file: absolute(Path::new(f)), line: n.saturating_sub(1), msg: msg.to_string() }; }
    }
    // 说到了哪个依赖，就标在它那一行
    let name = e.split('`').nth(1).unwrap_or("");
    let line = std::fs::read_to_string(&file).unwrap_or_default().lines().position(|l| l.trim_start().strip_prefix(name).map_or(false, |r| !name.is_empty() && r.trim_start().starts_with('='))).unwrap_or(0);
    Broken { file, line, msg: e }
}
