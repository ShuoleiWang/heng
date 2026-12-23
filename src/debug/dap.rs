//! Debug Adapter Protocol：让 VS Code 等编辑器使用同一个调试核心。
//!
//! 只有启动程序的线程才能控制它，所以主线程既运行程序又处理请求；读线程在程序运行期间
//! 收到请求时发一个 SIGSTOP 把主线程叫醒。
use super::session::*;
use super::sys::{self, Io};
use super::value::{plain_name, Value};
use crate::json::{read_message, write_message, Json};
use crate::{obj, tr};
use std::cell::RefCell;
use std::collections::HashMap;
use std::io::Read;
use std::rc::Rc;
use std::sync::atomic::{AtomicBool, AtomicI32, AtomicI64, Ordering::SeqCst};
use std::sync::mpsc::{channel, Receiver};
use std::sync::{Arc, Mutex};

#[derive(Clone)]
struct Out { w: Arc<Mutex<std::io::Stdout>>, seq: Arc<AtomicI64> }
impl Out {
    fn send(&self, mut j: Json) { if let Json::Obj(v) = &mut j { v.insert(0, ("seq".into(), Json::from(self.seq.fetch_add(1, SeqCst)))); } write_message(&mut *self.w.lock().unwrap(), &j); }
    fn event(&self, e: &str, body: Json) { self.send(obj! { "type": "event", "event": e, "body": body }); }
    fn output(&self, cat: &str, s: &str) { self.event("output", obj! { "category": cat, "output": s }); }
}

/// 界面上可以展开的东西
enum Ref { Scope(usize), Val(Value, String) }
struct State {
    out: Out,
    rx: Receiver<Json>,
    refs: Vec<Ref>,
    /// 帧编号 → （线程, 第几个用户帧）
    frames: Vec<(i32, usize)>,
    launch: Json,
    env: Vec<(String, String)>,
    started: bool,
    pause: bool,
    quit: bool,
    restart: bool,
    last_panic: Option<(String, String)>,
    lines: HashMap<String, Vec<u32>>,
    fns: Vec<u32>,
    pumps: Vec<Receiver<()>>,
}
type St = Rc<RefCell<State>>;

pub fn main() -> i32 {
    unsafe { sys::c::signal(sys::SIGINT, 1); }
    let out = Out { w: Arc::new(Mutex::new(std::io::stdout())), seq: Arc::new(AtomicI64::new(1)) };
    let (tx, rx) = channel();
    let (running, pid) = (Arc::new(AtomicBool::new(false)), Arc::new(AtomicI32::new(0)));
    let (r2, p2) = (running.clone(), pid.clone());
    std::thread::spawn(move || {
        let mut i = std::io::BufReader::new(std::io::stdin());
        loop {
            let m = read_message(&mut i);
            let end = m.is_none();
            // 编辑器退出：当作断开连接
            let _ = tx.send(m.unwrap_or_else(|| obj! { "type": "request", "command": "disconnect", "seq": 0 }));
            if r2.load(SeqCst) { let p = p2.load(SeqCst); if p > 0 { unsafe { sys::c::kill(p, sys::SIGSTOP); } } }
            if end { return; }
        }
    });
    let st = Rc::new(RefCell::new(State { out: out.clone(), rx, refs: vec![], frames: vec![], launch: Json::Null, env: vec![], started: false, pause: false, quit: false, restart: false, last_panic: None, lines: HashMap::new(), fns: vec![], pumps: vec![] }));
    let mut s: Option<Session> = None;
    loop {
        let m = st.borrow().rx.recv();
        let Ok(m) = m else { return 0 };
        if let Some(run) = handle(&mut s, &st, &m) {
            let sess = s.as_mut().unwrap();
            run_program(sess, &st, run, &running, &pid);
        }
        if st.borrow().quit { if let Some(s) = &mut s { s.kill(); } return 0; }
    }
}

/// 让程序跑起来的请求
enum Run { Start, Cont, Next(i32), In(i32), Out(i32) }

fn run_program(s: &mut Session, st: &St, first: Run, running: &AtomicBool, pid: &AtomicI32) {
    let mut run = Some(first);
    while let Some(r) = run.take() {
        { let mut x = st.borrow_mut(); x.refs.clear(); x.frames.clear(); x.pause = false; x.last_panic = None; }
        let out = st.borrow().out.clone();
        let mut entry = false;
        if let Run::Start = r {
            let (args, cwd, mut env, input, stop) = { let x = st.borrow(); let l = &x.launch; (l.get("args").arr().iter().map(|a| a.str().to_string()).collect::<Vec<_>>(), l.get("cwd").opt_str().map(|s| s.to_string()), if let Json::Obj(v) = l.get("env") { v.iter().map(|(k, v)| (k.clone(), v.str().to_string())).collect::<Vec<_>>() } else { vec![] }, l.get("input").opt_str().map(|s| s.to_string()), l.get("stopOnEntry").bool()) };
            env.extend(st.borrow().env.iter().cloned());
            match s.start(&args, cwd.as_deref(), &env, Io::Pipes { input }) {
                Err(e) => { out.output("stderr", &format!("{e}\n")); out.event("terminated", obj! {}); return; }
                Ok(p) => if let Some((o, e)) = p { let v = vec![pump(o, "stdout", &out), pump(e, "stderr", &out)]; st.borrow_mut().pumps = v; }
            }
            st.borrow_mut().started = true;
            entry = stop;
        }
        pid.store(s.pid, SeqCst);
        // 运行期间收到的请求在这里处理；要求停下时返回 true
        let h = st.clone();
        s.hook = Some(Rc::new(move |s: &mut Session| {
            loop {
                let m = match h.borrow().rx.try_recv() { Ok(m) => m, Err(_) => break };
                let mut none: Option<Session> = None;
                // 只有不依赖停止状态的请求才能走到这里
                handle_running(s, &h, &m, &mut none);
            }
            let h = h.borrow();
            h.pause || h.quit || h.restart
        }));
        running.store(true, SeqCst);
        let hook = s.hook.clone().unwrap();
        let why = if hook(s) { Stop::Pause } else {
            match r {
                Run::Start if entry => match s.main_func() { Some(m) => s.run_to(&Spec::Func(m)).unwrap_or(Stop::Step), None => s.cont() },
                Run::Start | Run::Cont => s.cont(),
                Run::Next(t) => { s.select(t); s.step(false) }
                Run::In(t) => { s.select(t); s.step(true) }
                Run::Out(t) => { s.select(t); s.finish(0) }
            }
        };
        running.store(false, SeqCst);
        pid.store(s.pid, SeqCst);
        s.hook = None;
        if st.borrow().quit { return; }
        if std::mem::take(&mut st.borrow_mut().restart) { s.kill(); run = Some(Run::Start); continue; }
        let tid = s.cur;
        let body = |reason: &str, text: Option<String>, extra: Vec<(&str, Json)>| {
            let mut b = obj! { "reason": reason, "threadId": tid, "allThreadsStopped": true };
            if let Json::Obj(v) = &mut b { if let Some(t) = text { v.push(("text".into(), t.clone().into())); v.push(("description".into(), t.into())); } for (k, x) in extra { v.push((k.into(), x)); } }
            out.event("stopped", b);
        };
        match why {
            Stop::Break(n) => body("breakpoint", None, vec![("hitBreakpointIds", vec![n].into())]),
            Stop::Step => body(if entry { "entry" } else { "step" }, None, vec![]),
            Stop::Pause => body("pause", None, vec![]),
            Stop::Panic { msg, loc } => { body("exception", Some(format!("panic: {msg}")), vec![]); st.borrow_mut().last_panic = Some((msg, loc)); }
            Stop::Signal(n, _) => { let n = signal_name(n); body("exception", Some(n.clone()), vec![]); st.borrow_mut().last_panic = Some((n, String::new())); }
            Stop::Exited(_) | Stop::Killed(_) => {
                // 等输出全部送达，再报告结束
                for p in std::mem::take(&mut st.borrow_mut().pumps) { let _ = p.recv_timeout(std::time::Duration::from_millis(1000)); }
                let code = match why { Stop::Exited(c) => c, Stop::Killed(n) => { let n = signal_name(n); out.output("stderr", &format!("{}\n", tr!("the program was killed by {n}", "程序被 {n} 终止"))); 128 } _ => 0 };
                out.event("exited", obj! { "exitCode": code });
                out.event("terminated", obj! {});
            }
        }
    }
}
/// 把程序的输出转成事件
fn pump(fd: i32, cat: &'static str, out: &Out) -> Receiver<()> {
    use std::os::fd::FromRawFd;
    let (tx, rx) = channel();
    let out = out.clone();
    std::thread::spawn(move || {
        let mut f = unsafe { std::fs::File::from_raw_fd(fd) };
        let (mut b, mut keep) = (vec![0u8; 65536], vec![]);
        while let Ok(n) = f.read(&mut b) {
            if n == 0 { break; }
            keep.extend_from_slice(&b[..n]);
            // 不在多字节字符中间切开
            let cut = match std::str::from_utf8(&keep) { Ok(_) => keep.len(), Err(e) => if e.error_len().is_some() { keep.len() } else { e.valid_up_to() } };
            let rest = keep.split_off(cut);
            out.output(cat, &String::from_utf8_lossy(&keep));
            keep = rest;
        }
        if !keep.is_empty() { out.output(cat, &String::from_utf8_lossy(&keep)); }
        let _ = tx.send(());
    });
    rx
}

fn reply(st: &St, m: &Json, r: Result<Json, String>) {
    let out = st.borrow().out.clone();
    let (seq, cmd) = (m.get("seq").int(), m.get("command").str().to_string());
    out.send(match r {
        Ok(b) => obj! { "type": "response", "request_seq": seq, "command": cmd, "success": true, "body": b },
        Err(e) => obj! { "type": "response", "request_seq": seq, "command": cmd, "success": false, "message": e.clone(), "body": obj! { "error": obj! { "id": 1, "format": e } } },
    });
}

/// 程序运行期间也能处理的请求；返回 false 表示不属于这一类
fn common(s: &mut Session, st: &St, m: &Json) -> bool {
    let a = m.get("arguments");
    let r = match m.get("command").str() {
        "setBreakpoints" => {
            let path = a.at("source/path").str().to_string();
            for id in st.borrow_mut().lines.remove(&path).unwrap_or_default() { s.remove_bp(id); }
            let mut ids = vec![];
            let v: Vec<Json> = a.get("breakpoints").arr().iter().map(|b| {
                let opt = |k: &str| b.get(k).opt_str().map(|s| s.trim().to_string()).filter(|s| !s.is_empty());
                set_bp(s, Spec::Line(path.clone(), b.get("line").int() as u32), opt("condition"), opt("hitCondition"), opt("logMessage"), &mut ids)
            }).collect();
            st.borrow_mut().lines.insert(path, ids);
            obj! { "breakpoints": v }
        }
        "setFunctionBreakpoints" => {
            for id in std::mem::take(&mut st.borrow_mut().fns) { s.remove_bp(id); }
            let mut ids = vec![];
            let v: Vec<Json> = a.get("breakpoints").arr().iter().map(|b| { let opt = |k: &str| b.get(k).opt_str().map(|s| s.to_string()).filter(|s| !s.is_empty()); set_bp(s, Spec::Func(b.get("name").str().trim().to_string()), opt("condition"), opt("hitCondition"), None, &mut ids) }).collect();
            st.borrow_mut().fns = ids;
            obj! { "breakpoints": v }
        }
        "setExceptionBreakpoints" => { s.stop_on_panic = a.get("filters").arr().iter().any(|f| f.str() == "panic"); obj! {} }
        "threads" => { let v: Vec<Json> = s.threads().iter().enumerate().map(|(i, t)| obj! { "id": *t, "name": if i == 0 { tr!("main thread", "主线程") } else { let n = i + 1; tr!("thread {n}", "线程 {n}") } }).collect(); obj! { "threads": v } }
        "pause" => { st.borrow_mut().pause = true; obj! {} }
        "disconnect" | "terminate" => { st.borrow_mut().quit = true; obj! {} }
        "restart" => { st.borrow_mut().restart = true; obj! {} }
        _ => return false,
    };
    reply(st, m, Ok(r));
    true
}
fn set_bp(s: &mut Session, spec: Spec, cond: Option<String>, hit: Option<String>, log: Option<String>, ids: &mut Vec<u32>) -> Json {
    let after = hit.map_or(0, |h| h.trim_start_matches(['>', '=', ' ']).parse().unwrap_or(0));
    match s.add_bp(spec, cond, after, log, false) {
        Ok(b) => { ids.push(b.id); obj! { "id": b.id, "verified": true, "line": b.at.map_or(0, |a| a.1) } }
        Err(e) => obj! { "verified": false, "message": e },
    }
}
fn handle_running(s: &mut Session, st: &St, m: &Json, _: &mut Option<Session>) { if m.get("type").str() == "request" && !common(s, st, m) { reply(st, m, Err(tr!("the program is running", "程序正在运行"))); } }

fn handle(s: &mut Option<Session>, st: &St, m: &Json) -> Option<Run> {
    if m.get("type").str() != "request" { return None; }
    let a = m.get("arguments").clone();
    let cmd = m.get("command").str();
    match cmd {
        "initialize" => {
            if std::env::var_os("HENG_LANG").is_none() { if let Some(l) = a.get("locale").opt_str() { crate::base::set_lang_zh(l.to_lowercase().starts_with("zh")); } }
            let mut caps = vec![];
            for k in ["ConfigurationDoneRequest", "FunctionBreakpoints", "ConditionalBreakpoints", "HitConditionalBreakpoints", "LogPoints", "EvaluateForHovers", "SetVariable", "SetExpression", "ExceptionInfoRequest", "TerminateRequest", "RestartRequest", "DelayedStackTraceLoading", "ClipboardContext"] { caps.push((format!("supports{k}"), Json::Bool(true))); }
            caps.push(("exceptionBreakpointFilters".into(), Json::Arr(vec![obj! { "filter": "panic", "label": "panic", "description": tr!("stop where a panic happens", "在发生 panic 的地方停下"), "default": true }])));
            reply(st, m, Ok(Json::Obj(caps)));
            return None;
        }
        "launch" => {
            st.borrow_mut().launch = a.clone();
            let out = st.borrow().out.clone();
            let program = a.get("program").opt_str().or(a.get("cwd").opt_str()).unwrap_or(".").to_string();
            let exe = crate::cli::debug_exe(Some(&program), a.get("test").opt_str().filter(|s| !s.is_empty()));
            match exe.and_then(|e| { let mut s = Session::new(&e.path.to_string_lossy())?; s.entry = e.entry; st.borrow_mut().env = e.env; Ok(s) }) {
                Ok(mut x) => { let o = out.clone(); x.say = Rc::new(move |l| o.output("console", &format!("{l}\n"))); *s = Some(x); reply(st, m, Ok(obj! {})); out.event("initialized", obj! {}); }
                Err(e) => { out.output("stderr", &format!("{e}\n")); reply(st, m, Err(tr!("the program does not compile; see the debug console", "程序没有通过编译，详见调试控制台"))); out.event("terminated", obj! {}); }
            }
            return None;
        }
        "disconnect" | "terminate" if s.is_none() => { st.borrow_mut().quit = true; reply(st, m, Ok(obj! {})); return None; }
        _ => {}
    }
    let Some(sess) = s else { reply(st, m, Err(tr!("nothing has been launched yet", "还没有启动程序"))); return None };
    if common(sess, st, m) { if std::mem::take(&mut st.borrow_mut().restart) { sess.kill(); return Some(Run::Start); } return None; }
    let tid = a.get("threadId").int() as i32;
    let run = match cmd {
        "configurationDone" => { reply(st, m, Ok(obj! {})); return Some(Run::Start); }
        "continue" => { reply(st, m, Ok(obj! { "allThreadsContinued": true })); Some(Run::Cont) }
        "next" => { reply(st, m, Ok(obj! {})); Some(Run::Next(tid)) }
        "stepIn" => { reply(st, m, Ok(obj! {})); Some(Run::In(tid)) }
        "stepOut" => { reply(st, m, Ok(obj! {})); Some(Run::Out(tid)) }
        _ => None,
    };
    if run.is_some() { return run.filter(|_| sess.alive()); }
    let r = stopped(sess, st, cmd, &a);
    reply(st, m, r);
    None
}

/// 程序停住时的查询
fn stopped(s: &mut Session, st: &St, cmd: &str, a: &Json) -> Result<Json, String> {
    /// 切换到某个帧所在的线程，返回它是第几个用户帧
    fn frame(s: &mut Session, st: &St, id: &Json) -> usize {
        let f = id.num().and_then(|n| st.borrow().frames.get((n as usize).wrapping_sub(1)).copied());
        match f { Some((t, k)) => { if s.cur != t { s.select(t); } k } None => 0 }
    }
    fn variable(s: &Session, st: &St, name: &str, v: &Value, path: String) -> Json {
        let (n, indexed) = s.with(|cx| cx.size(v));
        let text = s.with(|cx| cx.show(v, 200));
        let r = if n > 0 { let mut x = st.borrow_mut(); x.refs.push(Ref::Val(v.clone(), path.clone())); x.refs.len() } else { 0 };
        let mut j = obj! { "name": name, "value": text, "type": plain_name(&v.ty.name), "variablesReference": r, "evaluateName": path };
        if let Json::Obj(o) = &mut j { if n > 100 { o.push((if indexed { "indexedVariables" } else { "namedVariables" }.into(), n.into())); } }
        j
    }
    Ok(match cmd {
        "stackTrace" => {
            let t = a.get("threadId").int() as i32;
            if s.cur != t { s.select(t); }
            let all = s.user_stack();
            let (lo, n) = (a.get("startFrame").int() as usize, a.get("levels").num().filter(|n| *n > 0.0).map_or(usize::MAX, |n| n as usize));
            let mut v = vec![];
            for (k, f) in all.iter().enumerate().skip(lo).take(n) {
                let id = { let mut x = st.borrow_mut(); match x.frames.iter().position(|y| *y == (t, k)) { Some(i) => i + 1, None => { x.frames.push((t, k)); x.frames.len() } } };
                v.push(obj! { "id": id, "name": f.name.clone(), "line": f.line, "column": f.col, "source": obj! { "name": f.file.rsplit('/').next().unwrap_or("").to_string(), "path": crate::project::absolute(std::path::Path::new(&f.file)).to_string_lossy().into_owned() } });
            }
            obj! { "stackFrames": v, "totalFrames": all.len() }
        }
        "scopes" => {
            let id = a.get("frameId").int() as usize;
            let r = { let mut x = st.borrow_mut(); x.refs.push(Ref::Scope(id)); x.refs.len() };
            obj! { "scopes": vec![obj! { "name": tr!("Locals", "局部变量"), "presentationHint": "locals", "variablesReference": r, "expensive": false }] }
        }
        "variables" => {
            let r = a.get("variablesReference").int() as usize;
            let (scope, val) = match st.borrow().refs.get(r.wrapping_sub(1)) { Some(Ref::Scope(f)) => (Some(*f), None), Some(Ref::Val(v, p)) => (None, Some((v.clone(), p.clone()))), None => (None, None) };
            let mut out = vec![];
            if let Some(f) = scope { let k = frame(s, st, &Json::from(f)); for (n, v, _) in s.vars(k) { out.push(variable(s, st, &n, &v, n.clone())); } }
            if let Some((v, path)) = val {
                let count = a.get("count").num().filter(|n| *n > 0.0).map_or(1000, |n| n as usize);
                for (n, x) in s.with(|cx| cx.children(&v, a.get("start").int() as usize, count)) {
                    let p = if n.starts_with('[') { format!("{path}{n}") } else if n.starts_with(|c: char| c.is_alphabetic() || c == '_') { format!("{path}.{n}") } else if n.starts_with(|c: char| c.is_ascii_digit()) && !plain_name(&v.ty.name).starts_with("Map[") { format!("{path}.{n}") } else { format!("{path}[{n}]") };
                    out.push(variable(s, st, &n, &x, p));
                }
            }
            obj! { "variables": out }
        }
        "setVariable" => {
            let r = a.get("variablesReference").int() as usize;
            let (scope, val) = match st.borrow().refs.get(r.wrapping_sub(1)) { Some(Ref::Scope(f)) => (Some(*f), None), Some(Ref::Val(v, _)) => (None, Some(v.clone())), None => (None, None) };
            let name = a.get("name").str();
            let k = scope.map_or(0, |f| frame(s, st, &Json::from(f)));
            let target = if let Some(v) = val { s.with(|cx| cx.children(&v, 0, 100_000)).into_iter().find(|x| x.0 == name).map(|x| x.1) } else { s.vars(k).into_iter().find(|x| x.0 == name).map(|x| x.1) };
            let v = s.store(target.ok_or_else(|| tr!("no variable `{name}` here", "这里没有变量 `{name}`"))?, a.get("value").str(), k)?;
            obj! { "value": s.with(|cx| cx.show(&v, 200)), "type": plain_name(&v.ty.name) }
        }
        "setExpression" => { let k = frame(s, st, a.get("frameId")); let v = s.assign(a.get("expression").str(), a.get("value").str(), k)?; obj! { "value": s.with(|cx| cx.show(&v, 200)), "type": plain_name(&v.ty.name) } }
        "evaluate" => {
            if !s.alive() { return Err(tr!("the program is not running", "程序没有在运行")); }
            let k = frame(s, st, a.get("frameId"));
            let e = a.get("expression").str().trim();
            // 控制台里允许 `变量 = 值`
            let set = e.find('=').filter(|i| a.get("context").str() == "repl" && e.as_bytes().get(i + 1) != Some(&b'=') && *i > 0 && !b"=!<>".contains(&e.as_bytes()[i - 1]));
            let v = match set { Some(i) => s.assign(e[..i].trim(), e[i + 1..].trim(), k)?, None => s.eval(e, k)? };
            let j = variable(s, st, "", &v, e.to_string());
            let long = a.get("context").str() == "clipboard" || a.get("context").str() == "repl";
            let text = s.with(|cx| cx.show(&v, if long { 100_000 } else { 200 }));
            obj! { "result": text, "type": j.get("type").clone(), "variablesReference": j.get("variablesReference").clone(), "indexedVariables": j.get("indexedVariables").clone() }
        }
        "exceptionInfo" => { let x = st.borrow(); let (m, l) = x.last_panic.clone().unwrap_or_default(); obj! { "exceptionId": "panic", "description": m.clone(), "breakMode": "always", "details": obj! { "message": m, "stackTrace": l } } }
        _ => return Err(tr!("`{cmd}` is not supported", "不支持 `{cmd}`")),
    })
}
