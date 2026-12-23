//! 工具链测试：调试器（命令行与 DAP）、语言服务器、格式化器、包管理器。
//! 每个 `tests/debug/名字.cmd` 是一串调试命令，输出必须与同名 `.out` 一致。
#[path = "../src/json.rs"]
#[allow(dead_code)]
mod json;
use json::{read_message, write_message, Json};
use std::io::{BufReader, Write};
use std::path::PathBuf;
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::mpsc::{channel, Receiver};
use std::time::Duration;

fn root() -> PathBuf { PathBuf::from(env!("CARGO_MANIFEST_DIR")) }
fn heng() -> Command {
    let mut c = Command::new(env!("CARGO_BIN_EXE_heng"));
    c.env("HENG_LANG", "zh").env("HENG_STD", root().join("std")).current_dir(root().join("tests"));
    c
}

/// 标准库里的行号换成 `*`：改标准库不该影响这里的期望输出
fn std_lines(s: &str) -> String {
    let mut parts = s.split("<std>/");
    let mut r = parts.next().unwrap().to_string();
    for p in parts {
        let Some(i) = p.find(".heng:") else { r += "<std>/"; r += p; continue };
        r += "<std>/";
        r += &p[..i + 6];
        r += "*";
        r += p[i + 6..].trim_start_matches(|c: char| c.is_ascii_digit());
    }
    r
}

#[test]
fn debugger() {
    let mut bad = vec![];
    for name in ["tour", "values", "branches"] {
        let input = std::fs::read(root().join(format!("tests/debug/{name}.cmd"))).unwrap();
        let mut c = heng().args(["debug", &format!("debug/{name}.heng")]).stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::piped()).spawn().unwrap();
        c.stdin.take().unwrap().write_all(&input).unwrap();
        let o = c.wait_with_output().unwrap();
        let out = std_lines(&String::from_utf8_lossy(&o.stdout));
        let file = root().join(format!("tests/debug/{name}.out"));
        if std::env::var("BLESS").is_ok() { std::fs::write(&file, &out).unwrap(); continue; }
        let want = std::fs::read_to_string(&file).unwrap_or_default();
        if out != want {
            let d = out.lines().zip(want.lines()).position(|(a, b)| a != b).unwrap_or(out.lines().count().min(want.lines().count()));
            bad.push(format!("{name}：第 {} 行起不同\n期望：{}\n实际：{}\n{}", d + 1, want.lines().skip(d).take(8).collect::<Vec<_>>().join("\n"), out.lines().skip(d).take(8).collect::<Vec<_>>().join("\n"), String::from_utf8_lossy(&o.stderr)));
        }
    }
    assert!(bad.is_empty(), "{}", bad.join("\n"));
}

/// 以 Content-Length 分帧的客户端
struct Client { child: Child, w: ChildStdin, rx: Receiver<Json>, seq: i64, seen: Vec<Json> }
impl Client {
    fn new(cmd: &str) -> Client {
        let mut child = heng().arg(cmd).stdin(Stdio::piped()).stdout(Stdio::piped()).spawn().unwrap();
        let (w, r) = (child.stdin.take().unwrap(), child.stdout.take().unwrap());
        let (tx, rx) = channel();
        std::thread::spawn(move || { let mut r = BufReader::new(r); while let Some(m) = read_message(&mut r) { if tx.send(m).is_err() { return; } } });
        Client { child, w, rx, seq: 0, seen: vec![] }
    }
    /// 等到满足条件的消息；途中的其他消息留着以后查找
    fn wait(&mut self, what: &str, f: impl Fn(&Json) -> bool) -> Json {
        if let Some(i) = self.seen.iter().position(|m| f(m)) { return self.seen.remove(i); }
        loop {
            let m = self.rx.recv_timeout(Duration::from_secs(20)).unwrap_or_else(|_| panic!("没有等到 {what}；已收到 {:#?}", self.seen.iter().map(|m| m.to_string()).collect::<Vec<_>>()));
            if f(&m) { return m; }
            self.seen.push(m);
        }
    }
    fn send(&mut self, j: Json) { write_message(&mut self.w, &j); }
    fn dap(&mut self, cmd: &str, args: Json) -> Json {
        self.seq += 1;
        let n = self.seq;
        self.send(obj! { "seq": n, "type": "request", "command": cmd, "arguments": args });
        self.wait(cmd, |m| m.get("type").str() == "response" && m.get("request_seq").int() == n)
    }
    fn event(&mut self, e: &str) -> Json { self.wait(e, |m| m.get("event").str() == e).get("body").clone() }
    fn ok(&mut self, cmd: &str, args: Json) -> Json { let r = self.dap(cmd, args); assert!(r.get("success").bool(), "{cmd} 失败：{r}"); r.get("body").clone() }
    /// 当前位置：函数名与行号
    fn place(&mut self, tid: i64) -> (String, i64, i64) { let s = self.ok("stackTrace", obj! { "threadId": tid }); let f = &s.get("stackFrames").arr()[0]; (f.get("name").str().to_string(), f.get("line").int(), f.get("id").int()) }
    fn vars(&mut self, r: i64) -> Vec<Json> { self.ok("variables", obj! { "variablesReference": r }).get("variables").arr().to_vec() }
}
impl Drop for Client { fn drop(&mut self) { let _ = self.child.kill(); let _ = self.child.wait(); } }

#[test]
fn dap() {
    let mut c = Client::new("dap");
    let file = root().join("tests/debug/tour.heng").to_string_lossy().into_owned();
    let caps = c.ok("initialize", obj! { "adapterID": "heng", "locale": "zh-cn" });
    assert!(caps.get("supportsConditionalBreakpoints").bool());
    c.ok("launch", obj! { "program": file.clone() });
    c.event("initialized");
    let bp = c.ok("setBreakpoints", obj! { "source": obj! { "path": file.clone() }, "breakpoints": vec![obj! { "line": 39 }, obj! { "line": 29, "condition": "n == 1", "hitCondition": "2" }, obj! { "line": 47, "logMessage": "总数 {total}" }, obj! { "line": 9999 }] });
    let v: Vec<bool> = bp.get("breakpoints").arr().iter().map(|b| b.get("verified").bool()).collect();
    assert_eq!(v, [true, true, true, false], "{bp}");
    c.ok("setExceptionBreakpoints", obj! { "filters": vec!["panic"] });
    c.ok("configurationDone", obj! {});
    let e = c.event("stopped");
    let tid = e.get("threadId").int();
    assert_eq!(e.get("reason").str(), "breakpoint");
    let (name, line, frame) = c.place(tid);
    assert_eq!((name.as_str(), line), ("main", 39));
    // 局部变量可以逐层展开
    let scope = c.ok("scopes", obj! { "frameId": frame }).get("scopes").arr()[0].get("variablesReference").int();
    let v = c.vars(scope);
    let zoo = v.iter().find(|x| x.get("name").str() == "zoo").unwrap().clone();
    assert_eq!(zoo.get("value").str(), "[Dog(name=\"旺财\", age=3), Bird(wings=2)]");
    let kids = c.vars(zoo.get("variablesReference").int());
    assert_eq!(kids[0].get("evaluateName").str(), "zoo[0]");
    let dog = c.vars(kids[0].get("variablesReference").int());
    assert_eq!((dog[1].get("name").str(), dog[1].get("value").str(), dog[1].get("type").str()), ("age", "3", "u8"));
    let r = c.ok("setVariable", obj! { "variablesReference": kids[0].get("variablesReference").int(), "name": "age", "value": "7" });
    assert_eq!(r.get("value").str(), "7");
    assert_eq!(c.ok("evaluate", obj! { "expression": "zoo[0].age + 1", "frameId": frame, "context": "watch" }).get("result").str(), "8");
    assert!(!c.dap("evaluate", obj! { "expression": "nope", "frameId": frame }).get("success").bool());
    // 单步：进入 trait 方法再出来
    for (cmd, want) in [("next", ("main", 40)), ("next", ("main", 41)), ("stepIn", ("Dog.legs", 16)), ("stepOut", ("main", 41)), ("next", ("main", 42))] {
        c.ok(cmd, obj! { "threadId": tid });
        assert_eq!(c.event("stopped").get("reason").str(), "step");
        let p = c.place(tid);
        assert_eq!((p.0.as_str(), p.1), want, "{cmd}");
    }
    // 日志断点不停；条件断点第二次命中才停
    c.ok("continue", obj! { "threadId": tid });
    assert_eq!(c.event("stopped").get("reason").str(), "breakpoint");
    assert_eq!(c.place(tid).0, "fib");
    c.wait("日志", |m| m.get("event").str() == "output" && m.at("body/output").str() == "总数 6\n");
    // panic 时停在出错的位置
    c.ok("setBreakpoints", obj! { "source": obj! { "path": file.clone() }, "breakpoints": Json::Arr(vec![]) });
    c.ok("continue", obj! { "threadId": tid });
    let e = c.event("stopped");
    assert_eq!((e.get("reason").str(), e.get("text").str()), ("exception", "panic: 下标 6 越界，长度是 3"));
    assert_eq!(c.place(tid).0, "risky");
    c.ok("continue", obj! { "threadId": tid });
    assert_eq!(c.event("exited").get("exitCode").int(), 101);
    c.event("terminated");
    let out: String = c.seen.iter().filter(|m| m.at("body/category").str() == "stdout").map(|m| m.at("body/output").str()).collect();
    assert!(out.starts_with("旺财: 汪\n叽\n[10, 16] 6\n5\n"), "{out}");
    c.ok("disconnect", obj! {});
}

/// 程序运行期间：暂停、改断点、断开
#[test]
fn dap_running() {
    let mut c = Client::new("dap");
    let file = root().join("tests/debug/busy.heng").to_string_lossy().into_owned();
    c.ok("initialize", obj! { "adapterID": "heng" });
    c.ok("launch", obj! { "program": file.clone(), "stopOnEntry": true, "args": vec!["甲", "乙"] });
    c.event("initialized");
    c.ok("configurationDone", obj! {});
    let e = c.event("stopped");
    assert_eq!(e.get("reason").str(), "entry");
    let tid = e.get("threadId").int();
    c.ok("continue", obj! { "threadId": tid });
    c.wait("输出", |m| m.get("event").str() == "output" && m.at("body/output").str().starts_with("[甲, 乙]"));
    // 运行中设断点，立即生效
    let b = c.ok("setBreakpoints", obj! { "source": obj! { "path": file.clone() }, "breakpoints": vec![obj! { "line": 7 }] });
    assert!(b.get("breakpoints").arr()[0].get("verified").bool());
    assert_eq!(c.event("stopped").get("reason").str(), "breakpoint");
    c.ok("setBreakpoints", obj! { "source": obj! { "path": file.clone() }, "breakpoints": Json::Arr(vec![]) });
    c.ok("continue", obj! { "threadId": tid });
    c.ok("pause", obj! { "threadId": tid });
    assert_eq!(c.event("stopped").get("reason").str(), "pause");
    let t = c.ok("threads", obj! {});
    assert!(t.get("threads").arr().len() >= 1);
    // 让循环结束
    let (_, _, frame) = c.place(tid);
    c.ok("evaluate", obj! { "expression": "stop = true", "frameId": frame, "context": "repl" });
    c.ok("continue", obj! { "threadId": tid });
    assert_eq!(c.event("exited").get("exitCode").int(), 0);
    c.ok("restart", obj! {});
    assert_eq!(c.event("stopped").get("reason").str(), "entry");
    c.ok("disconnect", obj! {});
}

// ---------------------------------------------------------------- 语言服务器

struct Lsp { c: Client, text: String, uri: String, ver: i64 }
fn uri(p: &std::path::Path) -> String { format!("file://{}", p.display()) }
/// `行:列-行:列`，从 1 开始
fn rng(r: &Json) -> String { let p = |k: &str| format!("{}:{}", r.at(&format!("{k}/line")).int() + 1, r.at(&format!("{k}/character")).int() + 1); format!("{}-{}", p("start"), p("end")) }
impl Lsp {
    fn new(folder: Option<&std::path::Path>) -> Lsp {
        let mut l = Lsp { c: Client::new("lsp"), text: String::new(), uri: String::new(), ver: 0 };
        let f: Vec<Json> = folder.iter().map(|p| obj! { "uri": uri(p), "name": "x" }).collect();
        let r = l.req("initialize", obj! { "workspaceFolders": f, "capabilities": Json::parse(r#"{"textDocument":{"completion":{"completionItem":{"snippetSupport":true}}}}"#).unwrap() }).unwrap();
        assert!(r.at("capabilities/hoverProvider").bool());
        l.note("initialized", obj! {});
        l
    }
    fn note(&mut self, m: &str, p: Json) { self.c.send(obj! { "jsonrpc": "2.0", "method": m, "params": p }); }
    fn req(&mut self, m: &str, p: Json) -> Result<Json, String> {
        self.c.seq += 1;
        let n = self.c.seq;
        self.c.send(obj! { "jsonrpc": "2.0", "id": n, "method": m, "params": p });
        let r = self.c.wait(m, |r| r.get("id").int() == n && r.get("method").is_null());
        assert_ne!(r.at("error/code").int(), -32603, "{m} 使服务器内部出错：\n{}", self.text);
        if r.get("error").is_null() { Ok(r.get("result").clone()) } else { Err(r.at("error/message").str().into()) }
    }
    fn open(&mut self, p: &std::path::Path, text: Option<&str>) {
        self.text = text.map_or_else(|| std::fs::read_to_string(p).unwrap(), |t| t.into());
        (self.uri, self.ver) = (uri(p), 1);
        let d = obj! { "uri": self.uri.clone(), "version": 1, "text": self.text.clone() };
        self.note("textDocument/didOpen", obj! { "textDocument": d });
    }
    /// 整个换掉
    fn set(&mut self, t: &str) {
        self.text = t.into();
        self.ver += 1;
        let d = obj! { "uri": self.uri.clone(), "version": self.ver };
        self.note("textDocument/didChange", obj! { "textDocument": d, "contentChanges": vec![obj! { "text": t }] });
    }
    fn place(&self, off: usize) -> Json { let s = &self.text[..off]; let b = s.rfind('\n').map_or(0, |i| i + 1); obj! { "line": s.matches('\n').count(), "character": s[b..].encode_utf16().count() } }
    /// 在 mark 开始之后第 d 个字节处提出请求
    fn at(&mut self, m: &str, mark: &str, d: usize, more: Json) -> Result<Json, String> {
        let off = self.text.find(mark).unwrap_or_else(|| panic!("找不到 {mark}")) + d;
        let mut v = vec![("textDocument".to_string(), obj! { "uri": self.uri.clone() }), ("position".into(), self.place(off))];
        if let Json::Obj(x) = more { v.extend(x); }
        self.req(&format!("textDocument/{m}"), Json::Obj(v))
    }
    fn doc(&mut self, m: &str) -> Json {
        let all = Json::parse(r#"{"start":{"line":0,"character":0},"end":{"line":99999,"character":0}}"#).unwrap();
        self.req(&format!("textDocument/{m}"), obj! { "textDocument": obj! { "uri": self.uri.clone() }, "range": all, "options": obj! {}, "context": obj! { "diagnostics": Json::Arr(vec![]) } }).unwrap()
    }
    /// 某个文件最新的诊断：直到满足条件
    fn diags(&mut self, u: &str, what: &str, f: impl Fn(&[String]) -> bool) -> Vec<String> {
        let list = |m: &Json| -> Vec<String> { m.at("params/diagnostics").arr().iter().map(|d| format!("{} {} {}", rng(d.get("range")), d.get("code").str(), d.get("message").str())).collect() };
        let m = self.c.wait(what, |m| m.get("method").str() == "textDocument/publishDiagnostics" && m.at("params/uri").str() == u && f(&list(m)));
        list(&m)
    }
    /// `|` 处的补全：按显示顺序的标签
    fn complete(&mut self, text: &str) -> Vec<Json> {
        let i = text.find('|').unwrap();
        self.set(&format!("{}{}", &text[..i], &text[i + 1..]));
        let p = self.place(i);
        let u = self.uri.clone();
        let r = self.req("textDocument/completion", obj! { "textDocument": obj! { "uri": u }, "position": p }).unwrap();
        let mut v = r.get("items").arr().to_vec();
        v.sort_by_key(|x| x.get("sortText").str().to_string());
        v
    }
    fn labels(&mut self, text: &str, n: usize) -> Vec<String> { self.complete(text).iter().take(n).map(|x| x.get("label").str().to_string()).collect() }
}
/// 改名的结果：文件名:位置
fn changes(r: &Json) -> Vec<String> {
    let Json::Obj(v) = r.get("changes") else { panic!("{r}") };
    v.iter().flat_map(|(f, e)| { let f = f.rsplit('/').next().unwrap().to_string(); e.arr().iter().map(move |e| format!("{f}:{}", rng(e.get("range")))) }).collect()
}

/// `heng cost`：报告与记录的一致；借用的列表字面量、纯计算不出现在里面
#[test]
fn cost() {
    let o = heng().args(["cost", "tools/cost.heng"]).output().unwrap();
    let out = String::from_utf8_lossy(&o.stdout).into_owned();
    let file = root().join("tests/tools/cost.out");
    if std::env::var("BLESS").is_ok() { std::fs::write(&file, &out).unwrap(); }
    assert_eq!(out, std::fs::read_to_string(file).unwrap());
    let why = heng().args(["cost", "--why", "tools/cost.heng"]).output().unwrap();
    assert!(String::from_utf8_lossy(&why.stdout).contains(".push() → List._grow → "));
}

/// `heng test`：退出码、筛选、给编辑器用的 JSON
/// `@link` 链接 C 库；缺库、缺函数时说清楚原因
#[test]
fn c_library() {
    let dir = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join(format!("clib-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("fast.c"), "long fast_sum(const long *p, long n) { long s = 0; for (long i = 0; i < n; i++) s += p[i]; return s; }\ndouble half(int x) { return x / 2.0; }\n").unwrap();
    // 结构体：字段的排列要与 C 相同；只读借用传地址，`mut` 让 C 填写
    std::fs::write(dir.join("shape.c"), "#include <stdint.h>\n#include <stdbool.h>\n#include <uchar.h>\n#include <string.h>\nstruct Inner { uint8_t tag; uint16_t w; };\nstruct Shape { uint8_t kind; double area; int32_t n; bool on; int64_t id; struct Inner in; char32_t c; };\nint64_t shape_size(void) { return sizeof(struct Shape); }\ndouble shape_sum(const struct Shape *s) { return s->kind + s->area + s->n + s->on + s->id + s->in.tag + s->in.w + s->c; }\nbool shape_fill(struct Shape *s, uint8_t k) { memset(s, 0, sizeof *s); s->kind = k; s->area = 2.5; s->n = -3; s->on = true; s->id = 1LL << 40; s->in.tag = 7; s->in.w = 65535; s->c = U'衡'; return k > 100; }\nvoid divide(int32_t a, int32_t b, int32_t *q, int32_t *r) { *q = a / b; *r = a % b; }\nint8_t negate(int8_t x) { return -x; }\n").unwrap();
    let sh = Command::new("sh").arg("-c").arg("clang -c -O2 fast.c shape.c && ar rcs libfast.a fast.o shape.o").current_dir(&dir).status().unwrap();
    assert!(sh.success());
    let code = "@link(\"fast\")\nextern fn fast_sum(p: ptr[int], n: int) -> int\n@link(\"fast\")\n@symbol(\"half\")\nextern fn c_half(x: i32) -> float\nlet xs = [1, 2, 3]\nprint(unsafe: fast_sum(xs.ptr(), xs.len()), unsafe: c_half(7))\n";
    std::fs::write(dir.join("use.heng"), code).unwrap();
    let shape = "import std.mem\n@c_layout\nstruct Inner:\n    tag: u8\n    w: u16\n@c_layout\nstruct Shape:\n    kind: u8\n    area: float\n    n: i32\n    on: bool\n    id: int\n    inner: Inner\n    c: char\n@link(\"fast\")\nextern fn shape_size() -> int\nextern fn shape_sum(s: Shape) -> float\nextern fn shape_fill(mut s: Shape, k: u8) -> bool\nextern fn divide(a: i32, b: i32, mut q: i32, mut r: i32)\nextern fn negate(x: i8) -> i8\nfn main():\n    var s = Shape(1, 0.5, 2, true, 4, Inner(8, 16), 'A')\n    unsafe:\n        print(shape_size() == mem.size_of[Shape](), shape_sum(s), shape_sum(Shape(0, 0.0, 0, false, 0, Inner(0, 0), '\\0')))\n        print(shape_fill(mut s, 200), shape_fill(mut s, 9))\n        print(s)\n        var (q, r) = (0i32, 0i32)\n        divide(17, 5, mut q, mut r)\n        print(q, r, negate(-128), negate(5))\n";
    std::fs::write(dir.join("shape.heng"), shape).unwrap();
    std::fs::write(dir.join("bad.heng"), "extern fn no_such_thing(n: int) -> int\nprint(unsafe: no_such_thing(3))\n").unwrap();
    let run = |f: &str, path: Option<&PathBuf>| {
        let mut c = heng();
        c.args(["run", f]).current_dir(&dir).env("HENG_CACHE", dir.join("cache")).env_remove("LIBRARY_PATH");
        if let Some(p) = path { c.env("LIBRARY_PATH", p); }
        let o = c.output().unwrap();
        (o.status.code(), String::from_utf8_lossy(&o.stdout).into_owned() + &String::from_utf8_lossy(&o.stderr))
    };
    let (c, s) = run("use.heng", None);
    assert!(c == Some(2) && s.contains("找不到 C 库 `fast`"), "{c:?} {s}");
    assert_eq!(run("use.heng", Some(&dir)), (Some(0), "6 3.5\n".into()));
    assert_eq!(run("shape.heng", Some(&dir)), (Some(0), "true 97.5 0.0\ntrue false\nShape(kind=9, area=2.5, n=-3, on=true, id=1099511627776, inner=Inner(tag=7, w=65535), c='衡')\n3 2 -128 -5\n".into()));
    let (c, s) = run("bad.heng", None);
    assert!(c == Some(2) && s.contains("找不到 C 函数 `no_such_thing`"), "{c:?} {s}");
    std::fs::remove_dir_all(dir).unwrap();
}

/// `--fix` 只改没有争议的地方：猜名字、加拷贝、改签名留给人决定
/// clang 太旧时说清楚该装什么，而不是“编译器内部错误”
#[test]
fn old_clang() {
    let dir = std::env::temp_dir().join(format!("heng-old-clang-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let (sh, a) = (dir.join("clang"), dir.join("a.heng"));
    let real = std::env::var("HENG_CLANG").unwrap_or("clang".into());
    std::fs::write(&sh, format!("#!/bin/sh\ncase \" $* \" in *\" --version \"*) echo 'Ubuntu clang version 14.0.6';; *\" -x ir \"*) echo 'error: expected type' >&2; exit 1;; *) exec {real} \"$@\";; esac\n")).unwrap();
    std::fs::set_permissions(&sh, std::os::unix::fs::PermissionsExt::from_mode(0o755)).unwrap();
    std::fs::write(&a, "print(1)\n").unwrap();
    let o = heng().arg("run").arg(&a).env("HENG_CLANG", &sh).env("HENG_CACHE", dir.join("cache")).output().unwrap();
    let err = String::from_utf8_lossy(&o.stderr).into_owned();
    let _ = std::fs::remove_dir_all(&dir);
    assert!(!o.status.success() && err.contains("的版本是 14") && err.contains("clang-15") && !err.contains("内部错误"), "{err}");
}

#[test]
fn check_fix() {
    let dir = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join(format!("fix-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let f = dir.join("a.heng");
    let fix = |before: &str| {
        std::fs::write(&f, before).unwrap();
        let o = heng().args(["check", "--fix", "-q", "a.heng"]).current_dir(&dir).output().unwrap();
        (std::fs::read_to_string(&f).unwrap(), o.status.code(), String::from_utf8_lossy(&o.stderr).into_owned())
    };
    let before = "use std::math\npub def area(r: float, unit: List<str>) -> float: math.PI * r ** 2\nlet us: str[] = [\"m\"];\nforeach r in [1.0, 2.0]:\n    if len(us) > 0 && !(r == 1.0) then print(area(r, us))\n";
    let after = "import std.math\nfn area(r: float, unit: List[str]) -> float: math.PI * r ** 2\nlet us: List[str] = [\"m\"]\nfor r in [1.0, 2.0]:\n    if us.len() > 0 and not (r == 1.0): print(area(r, us))\n";
    assert_eq!(fix(before), (after.into(), Some(0), "应用了 12 处修复\n".into()));
    // 从 Rust、Python 搬过来的写法
    let before = "import json, math\nstruct Pair<T>:\n    a: T,\n    b: T,\nfn first<'a>(p: &'a Pair<str>) -> &'a str: p.a\nfn grow(xs: &mut List<int>): xs.push(1)\nfn main():\n    x: int = 3\n    var xs = [x, 2]\n    grow(mut xs)\n    print(first(Pair('it', 'b')), f'{xs[1:]!r}', r'\\d', json.of(1), math.PI > 3.0)\n";
    let after = "import std.json\nimport std.math\nstruct Pair[T]:\n    a: T\n    b: T\nfn first(p: Pair[str]) -> ref str: p.a\nfn grow(mut xs: List[int]): xs.push(1)\nfn main():\n    let x: int = 3\n    var xs = [x, 2]\n    grow(mut xs)\n    print(first(Pair(\"it\", \"b\")), f\"{xs[1..]}\", r\"\\d\", json.of(1), math.PI > 3.0)\n";
    let (s, code, err) = fix(before);
    assert_eq!((s.as_str(), code), (after, Some(0)), "{err}");
    let (s, code, err) = fix("fn main():\n    let a = [int.MAX, int.max - 1, i64.MAX]\n    print(a, [float('-inf'), float.INFINITY], a[0] < int.MIN_VALUE)\n");
    assert_eq!((s.as_str(), code), ("fn main():\n    let a = [int.max_value(), int.max_value() - 1, int.max_value()]\n    print(a, [-float.infinity(), float.infinity()], a[0] < int.min_value())\n", Some(0)), "{err}");
    let (s, code, err) = fix("fn main():\n    let m = {\"a\": 1}\n    print(m.get(\"b\", 5) + 1, int.parse(\"x\").unwrap_or(3), [1].iter().map(x -> x + m.get(\"a\", 0)).collect())\n    let f = (n: int): int => n + 1\n    print(f(2))\n");
    assert_eq!((s.as_str(), code), ("fn main():\n    let m = {\"a\": 1}\n    print((m.get(\"b\") ?? 5) + 1, (int.parse(\"x\") ?? 3), [1].iter().map(x => x + (m.get(\"a\") ?? 0)).collect())\n    let f = (n: int) -> int => n + 1\n    print(f(2))\n", Some(0)), "{err}");
    let choice = "fn add(xs: List[str], s: str): xs.push(s)\nfn main():\n    let total = 1\n    print(totl)\n    var xs: List[str] = []\n    add(mut xs, \"a\")\n";
    // 补上的 `:` 落在没写完的字符串里，不起作用：退回去，不能一遍遍地加。同一个文件里别的照样改好
    let (s, code, _) = fix("def f() -> int: 1\ntest \"没写完':\n    assert f() == 1\n");
    assert_eq!((s.as_str(), code), ("fn f() -> int: 1\ntest \"没写完':\n    assert f() == 1\n", Some(1)));
    // 整段 Python：声明先补成 `var`，从未修改的再换成 `let`
    let (s, code, err) = fix("def shout(words: list[str]) -> str:\n    loud = []\n    for w in words:\n        if len(w) > 3:\n            loud.append(w.upper())\n    return ' '.join(loud)\n\ndef main():\n    names = ['hey', 'hello']\n    print(shout(names), '\\''.join([n.upper() for n in names]), \"-\".join(if true: names else: names))\n");
    assert_eq!((s.as_str(), code), ("fn shout(words: List[str]) -> str:\n    var loud = []\n    for w in words:\n        if w.len() > 3:\n            loud.push(w.upper())\n    return loud.join(\" \")\n\nfn main():\n    let names = [\"hey\", \"hello\"]\n    print(shout(names), [n.upper() for n in names].join(\"'\"), (if true: names else: names).join(\"-\"))\n", Some(0)), "{err}");
    // f-string 的花括号里是代码，里面的引号原样保留。剩下的一处要复制才行，那得由人决定
    let (s, code, err) = fix("def shout(words: list[str]) -> str:\n    result = ''\n    for w in words:\n        if len(w) > 2 && w != 'the':\n            result += w.upper() + ' '\n    return result.strip()\nprint(f'{shout([\"hello\", \"the\"])} \"!\"')\n");
    assert_eq!((s.as_str(), code), ("fn shout(words: List[str]) -> str:\n    var result = \"\"\n    for w in words:\n        if w.len() > 2 and w != \"the\":\n            result += w.upper() + \" \"\n    return result.trim()\nprint(f\"{shout([\"hello\", \"the\"])} \\\"!\\\"\")\n", Some(1)), "{err}");
    // 要让变量指向借来的值，改的是声明的那一行
    let (s, code, _) = fix("fn main():\n    let words = [\"a\", \"bbb\"]\n    var best = \"\"\n    for w in words:\n        if w.len() > best.len(): best = ref w\n    print(best)\n");
    assert_eq!((s.lines().nth(2), code), (Some("    var best = ref \"\""), Some(0)));
    let (s, code, err) = fix(choice);
    assert!(s == choice && code == Some(1) && !err.contains("应用了"), "{code:?} {err}\n{s}");
    std::fs::remove_dir_all(dir).unwrap();
}

/// 同一个名字到处都找不到时，命令行里只详细说第一处；`--json` 给编辑器用，每处都有
#[test]
fn unknown_name_once() {
    let f = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join(format!("unknown-{}.heng", std::process::id()));
    std::fs::write(&f, "fn main():\n    print(sleep(1), sleep(2))\n    sleep(3)\n    print(other)\n").unwrap();
    let run = |a: &[&str]| { let o = heng().arg("check").args(a).arg(&f).output().unwrap(); (String::from_utf8_lossy(&o.stdout).into_owned(), String::from_utf8_lossy(&o.stderr).into_owned()) };
    let err = run(&[]).1;
    assert!(err.matches("找不到 `sleep`").count() == 1 && err.contains("第 3 行也是这样") && err.contains("from std.time import sleep") && err.contains("找不到 `other`") && err.contains("发现 4 个错误"), "{err}");
    assert_eq!(run(&["--json"]).0.matches("找不到 `sleep`").count(), 3);
    std::fs::remove_file(f).unwrap();
}

#[test]
fn test_runner() {
    let run = |a: &[&str]| { let o = heng().arg("test").args(a).arg("tools/tests.heng").output().unwrap(); (o.status.code(), String::from_utf8_lossy(&o.stdout).into_owned(), String::from_utf8_lossy(&o.stderr).into_owned()) };
    let (code, out, _) = run(&["--json"]);
    assert_eq!(code, Some(1));
    let mut got: Vec<(i64, String, bool)> = out.lines().map(|l| Json::parse(l).unwrap()).filter(|j| j.get("event").str() == "result").map(|j| {
        assert!(j.get("file").str().ends_with("tests/tools/tests.heng"));
        (j.get("line").int(), j.get("name").str().to_string(), j.get("ok").bool())
    }).collect();
    got.sort();
    let want = [(4, "通过", true), (8, "断言失败", false), (12, "返回错误", false), (15, "崩溃", false), (19, "只有这一个叫别的名字", true)];
    assert_eq!(got, want.map(|(l, n, k)| (l, n.to_string(), k)));
    let text = |name: &str| out.lines().map(|l| Json::parse(l).unwrap()).find(|j| j.get("name").str() == name).unwrap().get("output").str().to_string();
    assert_eq!(text("断言失败"), "panic: 断言失败：a.len() == 3\n  左边：2\n  右边：3\n  说明：长度不对\n  --> tools/tests.heng:10:5\n");
    assert_eq!(text("返回错误"), "错误: 3 是奇数\n");
    assert!(text("崩溃").contains("tools/tests.heng:17:11"));
    assert_eq!(run(&["--exact", "通过"]).0, Some(0));
    let (code, _, err) = run(&["--filter", "失败"]);
    assert!(code == Some(1) && err.contains("通过 0，失败 1，跳过 4"), "{err}");
    let (code, list, _) = run(&["--list"]);
    assert_eq!((code, list.lines().count()), (Some(0), 5));
}

/// 输出写不出去时：读的一方不要了就安静地结束，写满了要报错
#[test]
fn output_errors() {
    use std::io::Read;
    use std::os::unix::process::ExitStatusExt;
    let exe = std::env::temp_dir().join(format!("heng_out_{}", std::process::id()));
    let o = heng().args(["build", "-q", "tools/output.heng", "-o"]).arg(&exe).output().unwrap();
    assert!(o.status.success(), "{}", String::from_utf8_lossy(&o.stderr));
    // 程序 | head -1
    let mut c = Command::new(&exe).arg("many").stdout(Stdio::piped()).stderr(Stdio::piped()).spawn().unwrap();
    let mut first = [0; 4];
    c.stdout.take().unwrap().read_exact(&mut first).unwrap();
    let o = c.wait_with_output().unwrap();
    assert_eq!((&first, o.status.signal(), o.stderr.len()), (b"0\n1\n", Some(13), 0));
    // 程序 > /dev/full；一行也好，很多行也好，都不能悄悄丢掉
    for n in ["one", "many"] {
        let full = std::fs::OpenOptions::new().write(true).open("/dev/full").unwrap();
        let o = Command::new(&exe).env("HENG_LANG", "zh").arg(n).stdout(full).stderr(Stdio::piped()).output().unwrap();
        assert_eq!((o.status.code(), String::from_utf8_lossy(&o.stderr).as_ref()), (Some(101), "无法写入标准输出：磁盘空间不足\n"), "{n}");
    }
    std::fs::remove_file(exe).unwrap();
}

/// 标准库、测试和示例都是格式化过的
#[test]
fn formatted() {
    let o = heng().args(["fmt", "--check"]).args(["std", "tests/run", "tests/std", "tests/debug", "tests/lsp", "tests/tools", "bench", "examples"].map(|d| root().join(d)).iter().filter(|p| p.exists())).output().unwrap();
    assert!(o.status.success(), "{}{}", String::from_utf8_lossy(&o.stdout), String::from_utf8_lossy(&o.stderr));
    // 标准输入 → 标准输出
    let mut c = heng().args(["fmt", "-"]).stdin(Stdio::piped()).stdout(Stdio::piped()).spawn().unwrap();
    c.stdin.take().unwrap().write_all(b"fn main( ):\n  let x=[1,2 ]\n  print( x )").unwrap();
    assert_eq!(String::from_utf8_lossy(&c.wait_with_output().unwrap().stdout), "fn main():\n    let x = [1, 2]\n    print(x)\n");
}

#[test]
fn lsp_single_file() {
    let mut l = Lsp::new(None);
    let file = root().join("tests/lsp/shapes.heng");
    l.open(&file, None);
    let u = l.uri.clone();
    assert_eq!(l.diags(&u, "诊断", |d| !d.is_empty()), ["38:30-38:34 W0201 变量 `loud` 没有被使用\n建议：如果是有意为之，改名为 `_loud`"]);
    let hover = |l: &mut Lsp, m: &str, d: usize| l.at("hover", m, d, obj! {}).unwrap().at("contents/value").str().to_string();
    assert_eq!(hover(&mut l, "length(), total", 1), "```heng\nfn Point.length(self) -> float\n```\n---\n到原点的距离");
    assert_eq!(hover(&mut l, "lens = ", 1), "```heng\nlet lens: List[int]\n```");
    assert!(hover(&mut l, "push(", 1).contains("fn List.push(mut self, own v: T)"));
    assert!(hover(&mut l, "own names", 1).starts_with("**own**"));
    // 跳转：自己的代码、标准库、类型、实现
    let place = |r: Json| { let r = if let Json::Arr(v) = r { v[0].clone() } else { r }; format!("{}:{}", r.get("uri").str().rsplit('/').next().unwrap(), rng(r.get("range"))) };
    assert_eq!(place(l.at("definition", "total(shapes, scale=", 1, obj! {}).unwrap()), "shapes.heng:32:4-32:9");
    assert!(place(l.at("definition", "push(", 1, obj! {}).unwrap()).starts_with("list.heng:"));
    assert_eq!(place(l.at("typeDefinition", "shapes, scale=2", 1, obj! {}).unwrap()), "shapes.heng:15:6-15:11");
    assert_eq!(place(l.at("implementation", "area(self) -> float\n\nimpl", 1, obj! {}).unwrap()), "shapes.heng:26:8-26:12");
    // trait 方法、它的实现和调用是同一个名字
    let refs = l.at("references", "area() ==", 1, obj! { "context": obj! { "includeDeclaration": true } }).unwrap();
    assert_eq!(refs.arr().iter().map(|r| rng(r.get("range"))).collect::<Vec<_>>(), ["23:8-23:12", "26:8-26:12", "35:18-35:22", "51:30-51:34"]);
    assert_eq!(changes(&l.at("rename", "area() ==", 1, obj! { "newName": "面积" }).unwrap()).len(), 4);
    // 具名实参跟着参数一起改
    assert_eq!(changes(&l.at("rename", "scale=2.0", 1, obj! { "newName": "factor" }).unwrap()), ["shapes.heng:32:31-32:36", "shapes.heng:35:27-35:32", "shapes.heng:44:37-44:42"]);
    for (mark, new, why) in [("p = Point", "shapes", "会产生错误"), ("p = Point", "if", "是关键字"), ("push(", "add", "标准库"), ("side: float", "2x", "不能用作名字")] {
        let e = l.at("rename", mark, 0, obj! { "newName": new }).unwrap_err();
        assert!(e.contains(why), "{mark} → {new}：{e}");
    }
    // 会悄悄指向别处的改名也要拒绝
    l.set("fn f(a: int) -> int:\n    let b = 1\n    let c = b\n    a + c\nprint(f(1))\n");
    assert!(l.at("rename", "b = 1", 0, obj! { "newName": "a" }).unwrap_err().contains("`a`"));
    assert_eq!(changes(&l.at("rename", "c = b", 0, obj! { "newName": "d" }).unwrap()).len(), 2);
}

#[test]
fn lsp_completion() {
    let mut l = Lsp::new(None);
    let file = root().join("tests/lsp/shapes.heng");
    l.open(&file, None);
    let base = l.text.clone();
    let with = |s: &str| base.replacen("    let p = Point(3.0, 4.0)\n", &format!("    let p = Point(3.0, 4.0)\n{s}\n"), 1);
    assert_eq!(l.labels(&with("    p.|"), 4), ["x", "y", "copy", "length"]);
    assert_eq!(l.labels(&with("    print(p.|"), 2), ["x", "y"]);
    assert_eq!(l.labels(&with("    let s = f\"{p.|}\""), 2), ["x", "y"]);
    assert_eq!(l.labels(&with("    let s = Shape.|"), 3), ["Circle", "Empty", "Square"]);
    assert_eq!(l.labels(&with("    let s = total(|)"), 4), ["scale=", "shapes=", "p", "Point"]);
    assert_eq!(l.labels(&with("    let q = [p].iter().map(q => q.|)"), 2), ["x", "y"]);
    assert_eq!(l.labels(&with("    if p.|"), 2), ["x", "y"]);
    assert_eq!(l.labels(&with("    let z = Box(p)\n    z.|"), 40).iter().filter(|s| matches!(s.as_str(), "into" | "length")).count(), 2);
    assert_eq!(l.labels(&base.replacen("case Empty: 0.0", "case |", 1), 4), ["Circle", "Empty", "Square", "_"]);
    assert_eq!(l.labels(&base.replacen("scale: float = 1.0", "scale: |", 1), 2), ["Point", "Shape"]);
    assert_eq!(l.labels(&with("    let d: dyn |"), 1), ["Area"]);
    assert!(l.labels(&format!("import std.|\n{base}"), 99).contains(&"json".to_string()));
    assert!(l.labels(&format!("from std.fs import |\n{base}"), 99).contains(&"read".to_string()));
    assert!(l.labels(&format!("@|\n{base}"), 99).contains(&"track_caller".to_string()));
    for s in ["    let s = \"p.|\"", "    # p.|"] { assert!(l.labels(&with(s), 9).is_empty(), "{s}"); }
    // 没有 import 的标准库名字：选中后自动加上 import
    let v = l.complete(&with("    fs|"));
    let fs = v.iter().find(|x| x.get("label").str() == "fs").unwrap();
    assert_eq!(fs.get("additionalTextEdits").arr()[0].get("newText").str(), "import std.fs\n");
    // 参数提示
    let mut sig = |s: &str| { let t = with(s); let i = t.find('|').unwrap(); l.set(&t.replacen('|', "", 1)); let p = l.place(i); let u = l.uri.clone(); l.req("textDocument/signatureHelp", obj! { "textDocument": obj! { "uri": u }, "position": p }).unwrap() };
    let r = sig("    let s = total([], |");
    assert_eq!((r.get("signatures").arr()[0].get("label").str(), r.get("activeParameter").int()), ("total(shapes: List[Shape], scale: float = 1.0) -> float", 1));
    assert_eq!(sig("    let s = Shape.Circle(p, |)").get("signatures").arr()[0].get("label").str(), "Circle(center: Point, r: float)");
}

#[test]
fn lsp_editing() {
    let mut l = Lsp::new(None);
    let file = root().join("tests/lsp/shapes.heng");
    l.open(&file, None);
    let base = l.text.clone();
    // 内嵌提示：类型、隐含的移动、参数名
    let mut lines: Vec<Vec<u16>> = base.lines().map(|s| s.encode_utf16().collect()).collect();
    for h in l.doc("inlayHint").arr().iter().rev() {
        let (n, c) = (h.at("position/line").int() as usize, h.at("position/character").int() as usize);
        lines[n].splice(c..c, format!("«{}»", h.get("label").str()).encode_utf16());
    }
    let shown: Vec<String> = lines.iter().map(|l| String::from_utf16_lossy(l).trim().to_string()).filter(|l| l.contains('«')).collect();
    assert_eq!(shown[2..], ["var names«: List[str]» = [\"甲\", \"乙\"]", "let lens«: List[int]» = names.iter().map(x«: str» => x.len()).collect()", "print(eat(«own »names, «loud=»true), lens)"]);
    // 大纲
    let s = l.doc("documentSymbol");
    let names: Vec<String> = s.arr().iter().map(|x| format!("{}{}", x.get("name").str(), x.get("detail").str())).collect();
    assert_eq!(names, ["Point", "Shape", "Area", "impl Area for Shape", "total(shapes, scale) -> float", "eat(own names, loud) -> int", "main()", "test \"面积\""]);
    let lens: Vec<String> = l.doc("codeLens").arr().iter().map(|x| format!("{} {}", x.at("command/command").str(), x.at("command/arguments").arr()[0].get("test").str())).collect();
    assert_eq!(lens, ["heng.run ", "heng.debug ", "heng.test 面积", "heng.debug 面积"]);
    // 着色：每个记号都落在一个完整的名字上
    let t = l.doc("semanticTokens/full");
    let (mut line, mut col, mut n) = (0, 0, 0);
    let src: Vec<Vec<u16>> = base.lines().map(|s| s.encode_utf16().collect()).collect();
    for k in t.get("data").arr().chunks(5) {
        let (dl, dc, len) = (k[0].int() as usize, k[1].int() as usize, k[2].int() as usize);
        col = if dl == 0 { col + dc } else { dc };
        line += dl;
        let w = String::from_utf16(&src[line][col..col + len]).unwrap();
        assert!(w.chars().all(|c| c.is_alphanumeric() || c == '_'), "{w}");
        n += 1;
    }
    assert!(n > 90, "{n}");
    // 增量修改（UTF-16 坐标）
    let (a, b) = (l.place(base.find("乙").unwrap()), l.place(base.find("乙").unwrap() + "乙".len()));
    l.text = base.replacen("乙", "😀丁", 1);
    let u = l.uri.clone();
    l.note("textDocument/didChange", obj! { "textDocument": obj! { "uri": u.clone(), "version": 7 }, "contentChanges": vec![obj! { "range": obj! { "start": a, "end": b }, "text": "😀丁" }] });
    assert_eq!(l.at("hover", "names.push", 1, obj! {}).unwrap().at("contents/value").str(), "```heng\nvar names: List[str]\n```");
    // 快速修复与格式化
    l.set(&base.replacen("print(p.length()", "print( p.lenght()", 1).replacen("import std.math\n", "", 1));
    let fixes: Vec<String> = l.doc("codeAction").arr().iter().map(|a| { let Json::Obj(c) = a.at("edit/changes") else { panic!() }; let e = &c[0].1.arr()[0]; format!("{}|{}|{}", a.get("title").str(), rng(e.get("range")), e.get("newText").str()) }).collect();
    assert_eq!(fixes, ["加上 `import std.math`|3:1-3:1|import std.math\n", "如果是有意为之，改名为 `_loud`|37:30-37:34|_loud", "是不是想写 `length`？|43:14-43:20|length"]);
    let e = l.doc("formatting");
    assert_eq!(e.arr().iter().map(|e| rng(e.get("range"))).collect::<Vec<_>>(), ["43:1-44:1"]);
    l.set(&base);
    assert!(l.doc("formatting").arr().is_empty());
}

#[test]
fn lsp_package() {
    let dir = std::env::temp_dir().join(format!("heng-lsp-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    let put = |p: &str, s: &str| { let f = dir.join(p); std::fs::create_dir_all(f.parent().unwrap()).unwrap(); std::fs::write(&f, s).unwrap(); f };
    let toml = "[package]\nname = \"demo\"\nversion = \"0.1.0\"\n\n[dependencies]\nhelper = { path = \"dep\" }\n";
    let manifest = put("heng.toml", toml);
    put("dep/heng.toml", "[package]\nname = \"helper\"\nversion = \"0.1.0\"\n");
    put("dep/src/lib.heng", "fn twice(x: int) -> int: x * 2\n");
    let main = put("src/main.heng", "import helper\nimport util\n\nfn main():\n    print(helper.twice(4), util.half(9))\n");
    put("src/lib.heng", "import util\nfn quarter(x: int) -> int: util.half(util.half(x))\n");
    let util = put("src/util.heng", "fn half(x: int) -> int: x // 2\n");
    let orphan = put("src/orphan.heng", "fn orphan() -> int: \"x\"\n");
    put("tests/api.heng", "import demo\nimport demo.util\ntest \"t\":\n    assert demo.quarter(8) == util.half(4)\n");
    let mut l = Lsp::new(Some(&dir));
    // 没有打开的文件也有诊断
    assert!(l.diags(&uri(&orphan), "未打开文件的诊断", |d| !d.is_empty())[0].contains("E0308"));
    l.open(&main, None);
    assert_eq!(changes(&l.at("rename", "half(9)", 1, obj! { "newName": "halve" }).unwrap()), ["lib.heng:2:33-2:37", "lib.heng:2:43-2:47", "main.heng:5:33-5:37", "util.heng:1:4-1:8", "api.heng:4:36-4:40"]);
    assert_eq!(changes(&l.at("rename", "twice(4)", 1, obj! { "newName": "dbl" }).unwrap()), ["lib.heng:1:4-1:9", "main.heng:5:18-5:23"]);
    let base = l.text.clone();
    assert_eq!(l.labels(&format!("import |\n{base}"), 3), ["helper", "orphan", "util"]);
    l.set(&base);
    // 编辑器里还没保存的修改马上影响别的文件
    l.open(&util, Some("fn half(x: int, y: int) -> int: x // y\n"));
    assert!(l.diags(&uri(&main), "main.heng 的诊断", |d| !d.is_empty())[0].contains("缺少参数：`y: int`"));
    let u = l.uri.clone();
    l.note("textDocument/didClose", obj! { "textDocument": obj! { "uri": u } });
    l.diags(&uri(&main), "错误消失", |d| d.is_empty());
    // heng.toml 的错误标在对应的行上
    std::fs::write(&manifest, format!("{toml}missing = \"1.0\"\n")).unwrap();
    l.note("workspace/didChangeWatchedFiles", obj! { "changes": Json::Arr(vec![]) });
    assert!(l.diags(&uri(&manifest), "缺少依赖", |d| d.iter().any(|d| d.contains("还没有配置包仓库")))[0].starts_with("7:1-7:16"));
    std::fs::write(&manifest, toml).unwrap();
    l.note("workspace/didChangeWatchedFiles", obj! { "changes": Json::Arr(vec![]) });
    l.diags(&uri(&manifest), "恢复正常", |d| d.is_empty());
    assert_eq!(l.req("workspace/symbol", obj! { "query": "qrt" }).unwrap().arr()[0].get("name").str(), "quarter");
    drop(l);
    std::fs::remove_dir_all(&dir).unwrap();
}

/// 写到一半的代码：在各个位置截断，服务器都不能出错
#[test]
fn lsp_robust() {
    let mut files: Vec<PathBuf> = ["tests/run", "tests/fail", "std"].iter().flat_map(|d| std::fs::read_dir(root().join(d)).unwrap().map(|e| e.unwrap().path())).filter(|p| p.extension().map_or(false, |e| e == "heng")).collect();
    files.sort();
    let mut l = Lsp::new(None);
    let tmp = std::env::temp_dir().join("heng-lsp-robust.heng");
    l.open(&tmp, Some(""));
    let mut seed = 12345u64;
    let mut rand = |n: usize| { seed = seed.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407); (seed >> 33) as usize % n.max(1) };
    for f in files {
        let s = std::fs::read_to_string(&f).unwrap();
        for k in 0..3 {
            let mut i = rand(s.len());
            while !s.is_char_boundary(i) { i -= 1; }
            let t = match k { 0 => s[..i].to_string(), 1 => format!("{}{}{}", &s[..i], [".", "(", ")", "case ", "=> ", "\"", "??", "import ", "{", "own "][rand(10)], &s[i..]), _ => { let mut j = (i + rand(60)).min(s.len()); while !s.is_char_boundary(j) { j -= 1; } format!("{}{}", &s[..i], &s[j..]) } };
            l.set(&t);
            let p = l.place(i.min(t.len()));
            for m in ["completion", "signatureHelp", "hover"] { let u = l.uri.clone(); let _ = l.req(&format!("textDocument/{m}"), obj! { "textDocument": obj! { "uri": u }, "position": p.clone() }); }
            for m in ["inlayHint", "semanticTokens/full", "codeAction", "documentSymbol", "formatting"] { l.doc(m); }
        }
    }
}
