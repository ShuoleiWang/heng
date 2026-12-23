//! 调试会话：断点、单步、调用栈。命令行界面和 DAP 共用这一层。
use super::dwarf::*;
use super::elf::Elf;
use super::eval::{self, Eval};
use super::sys::{self, ProcMem, UserRegs, Wait};
use super::unwind::{self, Cfi, Memory, Regs, RBP, RIP, RSP};
use super::value::*;
use crate::tr;
use std::collections::{BTreeMap, HashMap};
use std::rc::Rc;

struct Module { path: String, lo: u64, hi: u64, bias: u64, elf: Rc<Elf>, cfi: Rc<Cfi> }
#[derive(Default)]
struct Th { running: bool, /** 恢复时送达的信号 */ sig: i32, /** 我们发出的 SIGSTOP 还没有收到 */ stopping: bool }

#[derive(Clone, Debug, PartialEq)]
pub enum Stop {
    /// 停在用户设的断点上（编号）
    Break(u32),
    Step,
    Pause,
    Panic { msg: String, loc: String },
    Signal(i32, u64),
    Exited(i32),
    Killed(i32),
}
#[derive(Clone, Debug, PartialEq)]
pub enum Spec { Line(String, u32), Func(String) }
#[derive(Clone, Debug)]
pub struct Bp { pub id: u32, pub spec: Spec, pub cond: Option<String>, /** 第几次经过时才停 */ pub after: u64, /** 不停下，只输出文字；`{表达式}` 会被替换 */ pub log: Option<String>, pub hits: u64, /** 相对于程序的地址 */ pub addrs: Vec<u64>, /** 实际所在的位置 */ pub at: Option<(String, u32)>, pub temp: bool }

#[derive(Clone)]
pub struct Frame { pub pc: u64, pub cfa: u64, pub regs: Regs, pub func: Option<usize>, pub name: String, pub file: String, pub line: u32, pub col: u32, /** 用户自己的代码 */ pub user: bool }

enum Ev { Break(i32, u64), Stop(Stop) }

pub struct Session {
    pub exe: String,
    pub info: Rc<Info>,
    pub elf: Rc<Elf>,
    pub bps: Vec<Bp>,
    next_id: u32,
    pub pid: i32,
    threads: BTreeMap<i32, Th>,
    pub cur: i32,
    pub mem: Option<Rc<ProcMem>>,
    pub bias: u64,
    /// 已写入内存的断点：地址 →（原来的字节, 使用者个数）
    planted: HashMap<u64, (u8, u32)>,
    modules: Vec<Module>,
    libs: HashMap<String, (Rc<Elf>, Rc<Cfi>)>,
    frames: Vec<Frame>,
    panic_at: u64,
    pub stop_on_panic: bool,
    pub entry: Option<String>,
    /// 日志断点、条件有误等消息的去处
    pub say: Rc<dyn Fn(&str)>,
    /// 运行途中被外界打断时调用；返回 true 表示要停下
    pub hook: Option<Rc<dyn Fn(&mut Session) -> bool>>,
    pub interrupted: std::sync::Arc<std::sync::atomic::AtomicBool>,
}

impl Session {
    pub fn new(exe: &str) -> Result<Session, String> {
        let elf = Elf::open(exe)?;
        let info = Info::load(&elf)?;
        let panic_at = elf.symbol("rt_panic").unwrap_or(0);
        Ok(Session { exe: exe.into(), info: Rc::new(info), elf: Rc::new(elf), bps: vec![], next_id: 1, pid: 0, threads: BTreeMap::new(), cur: 0, mem: None, bias: 0, planted: HashMap::new(), modules: vec![], libs: HashMap::new(), frames: vec![], panic_at, stop_on_panic: true, entry: None, say: Rc::new(|_| {}), hook: None, interrupted: Default::default() })
    }
    pub fn alive(&self) -> bool { self.pid != 0 }
    /// 程序的入口函数：由编译器生成的 `@heng_main` 调用；调试测试时是那个测试
    pub fn main_func(&self) -> Option<String> {
        if let Some(n) = &self.entry { return Some(n.clone()); }
        self.info.funcs.iter().find(|f| f.name.rsplit('.').next() == Some("main") && !self.info.is_std(f.file)).map(|f| f.link.clone()).or_else(|| self.info.funcs.iter().find(|f| !self.info.is_std(f.file)).map(|f| f.link.clone()))
    }
    pub fn main_file(&self) -> Option<String> { let m = self.main_func()?; self.info.funcs.iter().find(|f| f.link == m || f.name == m).map(|f| self.info.file(f.file).to_string()) }

    // ------------------------------------------------------------ 启动与结束
    pub fn start(&mut self, args: &[String], cwd: Option<&str>, env: &[(String, String)], io: sys::Io) -> Result<Option<(i32, i32)>, String> {
        self.kill();
        let s = sys::spawn(&self.exe, args, cwd, env, io)?;
        self.pid = s.pid;
        self.cur = s.pid;
        self.threads = BTreeMap::from([(s.pid, Th::default())]);
        self.mem = Some(Rc::new(ProcMem::open(s.pid)?));
        self.planted.clear();
        self.modules.clear();
        self.frames.clear();
        for b in &mut self.bps { b.hits = 0; }
        // 实际入口与文件里的入口之差就是加载偏移
        let aux = std::fs::read(format!("/proc/{}/auxv", s.pid)).map_err(|e| e.to_string())?;
        let entry = aux.chunks_exact(16).find(|c| c[0] == 9 && c[1..8].iter().all(|b| *b == 0)).map_or(self.elf.entry, |c| u64::from_le_bytes(c[8..16].try_into().unwrap()));
        self.bias = entry.wrapping_sub(self.elf.entry);
        if self.panic_at != 0 { self.plant(self.panic_at + self.bias); }
        for b in self.bps.clone() { for a in b.addrs { self.plant(a + self.bias); } }
        Ok(s.out)
    }
    pub fn kill(&mut self) {
        if self.pid == 0 { return; }
        sys::kill_all(self.pid);
        while let Some((t, w)) = sys::wait(-1) { if t == self.pid && matches!(w, Wait::Exited(_) | Wait::Killed(_)) { break; } }
        self.gone();
    }
    fn gone(&mut self) { self.pid = 0; self.threads.clear(); self.planted.clear(); self.mem = None; self.frames.clear(); }

    // ------------------------------------------------------------ 断点
    fn plant(&mut self, a: u64) {
        if let Some(p) = self.planted.get_mut(&a) { p.1 += 1; return; }
        let Some(m) = &self.mem else { return };
        if let Some(b) = m.read(a, 1) { if m.write(a, &[0xCC]) { self.planted.insert(a, (b[0], 1)); } }
    }
    fn unplant(&mut self, a: u64) {
        let Some(p) = self.planted.get_mut(&a) else { return };
        p.1 -= 1;
        if p.1 == 0 { let b = p.0; self.planted.remove(&a); if let Some(m) = &self.mem { m.write(a, &[b]); } }
    }
    /// 读取代码，把断点指令还原成原来的字节
    fn code(&self, a: u64, n: usize) -> Vec<u8> {
        let Some(mut v) = self.mem.as_ref().and_then(|m| (1..=n).rev().find_map(|k| m.read(a, k))) else { return vec![] };
        for (i, b) in v.iter_mut().enumerate() { if let Some(p) = self.planted.get(&(a + i as u64)) { *b = p.0; } }
        v
    }
    /// 与用户写的文件名匹配的文件编号
    fn files(&self, name: &str) -> Vec<u32> {
        let full = std::fs::canonicalize(name).map(|p| p.to_string_lossy().into_owned()).unwrap_or_default();
        let same = |f: &str| f == name || !full.is_empty() && (f == full || std::fs::canonicalize(f).map_or(false, |p| p.to_string_lossy() == full.as_str()));
        let all = || (1..self.info.files.len() as u32).filter(|i| !self.info.files[*i as usize].is_empty());
        let v: Vec<u32> = all().filter(|i| same(self.info.file(*i))).collect();
        if !v.is_empty() || name.starts_with('/') { return v; }
        let tail = format!("/{}", name.trim_start_matches("./"));
        all().filter(|i| self.info.file(*i).ends_with(&tail)).collect()
    }
    /// 断点落在哪些地址；没有代码的行顺延到后面第一行有代码的地方
    fn resolve(&self, s: &Spec) -> (Vec<u64>, Option<(String, u32)>) {
        match s {
            Spec::Line(f, l) => {
                let files = self.files(f);
                let rows = || self.info.rows.iter().filter(|r| r.stmt && !r.end && files.contains(&r.file) && r.line >= *l);
                let Some(line) = rows().map(|r| r.line).min() else { return (vec![], None) };
                // 顺延时不跨过函数
                if line != *l { if let Some(f) = self.info.funcs.iter().find(|f| files.contains(&f.file) && f.line == line) { if f.line > *l + 1 && !self.info.funcs.iter().any(|g| files.contains(&g.file) && g.line <= *l && self.last_line(g) >= *l) { return (vec![], None); } } }
                let mut per: BTreeMap<usize, u64> = BTreeMap::new();
                for r in rows().filter(|r| r.line == line) {
                    if let Some(i) = self.info.func_at(r.addr) {
                        // 函数头那一行：停在参数就绪之后
                        let a = if r.addr < self.info.funcs[i].start { self.info.funcs[i].start } else { r.addr };
                        per.entry(i).and_modify(|x| *x = (*x).min(a)).or_insert(a);
                    }
                }
                let at = files.first().map(|f| (self.info.file(*f).to_string(), line));
                (per.into_values().collect(), at)
            }
            Spec::Func(n) => {
                let bare = |x: &str| x.split('[').next().unwrap_or(x).to_string();
                let hit = |f: &&Func| f.name == *n || bare(&f.name) == *n || f.link == *n || bare(&f.name).rsplit('.').next() == Some(n);
                let mut v: Vec<&Func> = self.info.funcs.iter().filter(hit).collect();
                // 自己的代码优先
                if v.iter().any(|f| !self.info.is_std(f.file)) { v.retain(|f| !self.info.is_std(f.file)); }
                let at = v.first().map(|f| (self.info.file(f.file).to_string(), self.info.row_at(f.start).map_or(f.line, |r| r.line)));
                (v.iter().map(|f| f.start).collect(), at)
            }
        }
    }
    fn last_line(&self, f: &Func) -> u32 { let i = self.info.rows.partition_point(|r| r.addr < f.lo); self.info.rows[i..].iter().take_while(|r| r.addr < f.hi).map(|r| r.line).max().unwrap_or(0) }
    /// 某个地址上能看到的变量名
    fn visible(&self, a: u64) -> Vec<&str> {
        let Some(i) = self.info.func_at(a) else { return vec![] };
        let (mut b, mut out) = (&self.info.funcs[i].body, vec![]);
        loop {
            out.extend(b.vars.iter().map(|v| v.name.as_str()));
            match b.kids.iter().find(|k| k.ranges.iter().any(|r| r.0 <= a && a < r.1)) { Some(k) => b = k, None => return out }
        }
    }
    /// 设断点；编号从 1 开始
    pub fn add_bp(&mut self, spec: Spec, cond: Option<String>, after: u64, log: Option<String>, temp: bool) -> Result<Bp, String> {
        let (mut addrs, at) = self.resolve(&spec);
        if addrs.is_empty() { let s = match &spec { Spec::Line(f, l) => format!("{}:{l}", f.rsplit('/').next().unwrap_or(f)), Spec::Func(f) => f.clone() }; return Err(tr!("there is no code at `{s}`", "`{s}` 处没有代码")); }
        // 同一行可能属于几个函数（例如闭包）：只留下能看到这些变量的
        let mut need = vec![];
        if let Some(c) = &cond { eval::names(&eval::parse(c)?, &mut need); }
        if let Some(l) = &log { for x in l.split('{').skip(1).filter_map(|x| x.split_once('}')) { eval::names(&eval::parse(x.0)?, &mut need); } }
        if !need.is_empty() {
            let all = addrs.clone();
            addrs.retain(|a| { let v = self.visible(*a); need.iter().all(|n| v.contains(&n.as_str())) });
            if addrs.is_empty() { let n = need.iter().find(|n| !all.iter().any(|a| self.visible(*a).contains(&n.as_str()))).unwrap_or(&need[0]); return Err(tr!("no variable `{n}` there", "那里没有变量 `{n}`")); }
        }
        for a in &addrs { self.plant(a + self.bias); }
        self.bps.push(Bp { id: self.next_id, spec, cond, after, log, hits: 0, addrs, at, temp });
        self.next_id += 1;
        Ok(self.bps.last().unwrap().clone())
    }
    /// 运行到某处，只用一次
    pub fn run_to(&mut self, spec: &Spec) -> Result<Stop, String> {
        let (addrs, _) = self.resolve(spec);
        if addrs.is_empty() { return Err(tr!("there is no code there", "那里没有代码")); }
        let v: Vec<u64> = addrs.iter().map(|a| a + self.bias).collect();
        Ok(match self.until(&v, None) { Ok(()) => Stop::Step, Err(s) => s })
    }
    pub fn remove_bp(&mut self, id: u32) -> bool {
        let Some(i) = self.bps.iter().position(|b| b.id == id) else { return false };
        let b = self.bps.remove(i);
        for a in b.addrs { self.unplant(a + self.bias); }
        true
    }

    // ------------------------------------------------------------ 运行控制
    /// 单步执行一条指令；其他线程保持不动
    fn step_one(&mut self, tid: i32) -> Result<(), Stop> {
        self.frames.clear();
        for _ in 0..100 {
            let Some(r) = sys::regs(tid) else { return Ok(()) };
            let old = self.planted.get(&r.rip).map(|p| p.0);
            let mem = self.mem.clone().unwrap();
            if let Some(b) = old { mem.write(r.rip, &[b]); }
            sys::step(tid, 0);
            let w = sys::wait(tid);
            if old.is_some() { mem.write(r.rip, &[0xCC]); }
            match w {
                Some((_, Wait::Stopped(sys::SIGTRAP))) => return Ok(()),
                Some((_, Wait::Stopped(sys::SIGSTOP))) => { let t = self.threads.get_mut(&tid).unwrap(); if t.stopping { t.stopping = false; } else { self.interrupted.store(true, std::sync::atomic::Ordering::SeqCst); return Ok(()); } }
                // 信号留到恢复运行时再送达；致命的立即报告
                Some((_, Wait::Stopped(s))) => { if fatal(s) { return Err(self.signal(tid, s)); } self.threads.get_mut(&tid).unwrap().sig = s; }
                Some((_, Wait::Event(_))) => { let n = sys::event_msg(tid) as i32; self.threads.entry(n).or_insert(Th { running: true, sig: 0, stopping: true }); }
                Some((_, w)) => return Err(self.ended(tid, w).unwrap_or(Stop::Exited(0))),
                None => return Err(Stop::Exited(0)),
            }
        }
        Ok(())
    }
    fn signal(&mut self, tid: i32, s: i32) -> Stop { self.cur = tid; self.threads.get_mut(&tid).unwrap().sig = s; Stop::Signal(s, sys::fault_addr(tid)) }
    /// 线程结束；整个进程结束时返回原因
    fn ended(&mut self, tid: i32, w: Wait) -> Option<Stop> {
        self.threads.remove(&tid);
        if tid != self.pid && !self.threads.is_empty() { return None; }
        self.gone();
        Some(match w { Wait::Killed(s) => Stop::Killed(s), Wait::Exited(c) => Stop::Exited(c), _ => Stop::Exited(0) })
    }
    fn resume(&mut self) -> Result<(), Stop> {
        self.frames.clear();
        for t in self.threads.iter().filter(|t| !t.1.running).map(|t| *t.0).collect::<Vec<_>>() {
            if let Some(r) = sys::regs(t) { if self.planted.contains_key(&r.rip) { self.step_one(t)?; } }
        }
        for (t, x) in self.threads.iter_mut().filter(|t| !t.1.running) { sys::cont(*t, x.sig); x.sig = 0; x.running = true; }
        Ok(())
    }
    /// 停下全部线程
    fn halt(&mut self) {
        for (t, x) in self.threads.iter_mut() { if x.running && !x.stopping { sys::tgkill(self.pid, *t, sys::SIGSTOP); x.stopping = true; } }
        while let Some(t) = self.threads.iter().find(|t| t.1.running).map(|t| *t.0) {
            let Some((_, w)) = sys::wait(t) else { self.threads.remove(&t); continue };
            match w {
                Wait::Exited(_) | Wait::Killed(_) => { self.threads.remove(&t); }
                Wait::Event(_) => { let n = sys::event_msg(t) as i32; self.threads.entry(n).or_insert(Th { running: true, sig: 0, stopping: true }); self.threads.get_mut(&t).unwrap().running = false; }
                Wait::Stopped(s) => {
                    let x = self.threads.get_mut(&t).unwrap();
                    x.running = false;
                    if s == sys::SIGSTOP { x.stopping = false; }
                    else if s == sys::SIGTRAP { if let Some(mut r) = sys::regs(t) { if self.planted.contains_key(&(r.rip.wrapping_sub(1))) { r.rip -= 1; sys::set_regs(t, &r); } } }
                    else { x.sig = s; }
                }
            }
        }
    }
    /// 运行到有事发生为止；返回时全部线程都已停下
    fn wait(&mut self) -> Ev {
        use std::sync::atomic::Ordering;
        loop {
            if self.interrupted.swap(false, Ordering::SeqCst) { self.halt(); if self.pause_wanted() { return Ev::Stop(Stop::Pause); } if let Err(s) = self.resume() { return Ev::Stop(s); } }
            let Some((t, w)) = sys::wait(-1) else { self.gone(); return Ev::Stop(Stop::Exited(0)) };
            match w {
                Wait::Exited(_) | Wait::Killed(_) => { if let Some(s) = self.ended(t, w) { return Ev::Stop(s); } }
                Wait::Event(_) => { let n = sys::event_msg(t) as i32; self.threads.entry(n).or_insert(Th { running: true, sig: 0, stopping: true }); sys::cont(t, 0); }
                Wait::Stopped(s) => {
                    let known = self.threads.contains_key(&t);
                    let x = self.threads.entry(t).or_default();
                    x.running = false;
                    match s {
                        sys::SIGSTOP if x.stopping || !known => { x.stopping = false; x.running = true; sys::cont(t, 0); }
                        sys::SIGSTOP | sys::SIGINT => { self.interrupted.store(false, Ordering::SeqCst); self.halt(); if s == sys::SIGINT || self.pause_wanted() { return Ev::Stop(Stop::Pause); } if let Err(s) = self.resume() { return Ev::Stop(s); } }
                        sys::SIGTRAP => {
                            let Some(mut r) = sys::regs(t) else { continue };
                            if self.planted.contains_key(&r.rip.wrapping_sub(1)) { r.rip -= 1; sys::set_regs(t, &r); self.halt(); self.cur = t; return Ev::Break(t, r.rip); }
                            x.running = true;
                            sys::cont(t, 0);
                        }
                        s if fatal(s) => { self.halt(); return Ev::Stop(self.signal(t, s)); }
                        s => { x.running = true; sys::cont(t, s); }
                    }
                }
            }
        }
    }
    fn pause_wanted(&mut self) -> bool { match self.hook.clone() { Some(h) => h(self), None => true } }

    /// 到达某个断点地址：是否真的要停
    fn arrived(&mut self, a: u64) -> Option<Stop> {
        if a == self.panic_at + self.bias && self.stop_on_panic {
            let r = sys::regs(self.cur)?;
            let m = self.mem.clone()?;
            let msg = m.read(r.rdi, (r.rsi as usize).min(4096)).map_or(String::new(), |b| String::from_utf8_lossy(&b).into_owned());
            let mut loc = vec![];
            while let Some(b) = m.read(r.rdx + loc.len() as u64, 1) { if b[0] == 0 || loc.len() > 1000 { break; } loc.push(b[0]); }
            return Some(Stop::Panic { msg, loc: String::from_utf8_lossy(&loc).into_owned() });
        }
        let rel = a - self.bias;
        for i in 0..self.bps.len() {
            if !self.bps[i].addrs.contains(&rel) { continue; }
            if let Some(c) = self.bps[i].cond.clone() {
                match self.eval(&c, 0).and_then(|v| self.with(|cx| Eval { cx, vars: &|_| None }.truth(&v))) {
                    Ok(true) => {}
                    Ok(false) => continue,
                    Err(e) => { let id = self.bps[i].id; (self.say)(&tr!("condition of breakpoint {id}: {e}", "断点 {id} 的条件有误：{e}")); }
                }
            }
            self.bps[i].hits += 1;
            if self.bps[i].hits < self.bps[i].after { continue; }
            if let Some(l) = self.bps[i].log.clone() { let s = self.template(&l); (self.say)(&s); continue; }
            let id = self.bps[i].id;
            if self.bps[i].temp { self.remove_bp(id); }
            return Some(Stop::Break(id));
        }
        None
    }
    /// 替换文字里的 `{表达式}`
    fn template(&mut self, s: &str) -> String {
        let (mut o, mut rest) = (String::new(), s);
        while let Some(i) = rest.find('{') {
            o.push_str(&rest[..i]);
            let Some(j) = rest[i..].find('}') else { break };
            o.push_str(&match self.eval(&rest[i + 1..i + j], 0) { Ok(v) => { let t = self.with(|cx| cx.as_text(&v)); t.unwrap_or_else(|| self.with(|cx| cx.show(&v, 500))) } Err(e) => format!("<{e}>") });
            rest = &rest[i + j + 1..];
        }
        o + rest
    }
    pub fn cont(&mut self) -> Stop {
        if let Err(s) = self.resume() { return s; }
        loop {
            match self.wait() {
                Ev::Stop(s) => return s,
                Ev::Break(_, a) => { if let Some(s) = self.arrived(a) { return s; } if let Err(s) = self.resume() { return s; } }
            }
        }
    }
    /// 运行到其中一个地址：deep 里的在任何深度都算到达，ret 要求栈回到 sp 以上
    fn until(&mut self, deep: &[u64], ret: Option<(u64, u64)>) -> Result<(), Stop> {
        let tid = self.cur;
        let all: Vec<u64> = deep.iter().copied().chain(ret.map(|r| r.0)).collect();
        for a in &all { self.plant(*a); }
        let r = (|| {
            self.resume()?;
            loop {
                match self.wait() {
                    Ev::Stop(s) => return Err(s),
                    Ev::Break(t, a) => {
                        if t == tid && (deep.contains(&a) || ret.map_or(false, |r| r.0 == a && sys::regs(t).map_or(false, |x| x.rsp >= r.1))) { return Ok(()); }
                        if let Some(s) = self.arrived(a) { return Err(s); }
                        self.resume()?;
                    }
                }
            }
        })();
        if self.alive() { for a in &all { self.unplant(*a); } }
        r
    }
    fn regs(&self) -> UserRegs { sys::regs(self.cur).unwrap_or_default() }
    /// 用户函数的开头
    fn user_starts(&self) -> Vec<u64> { self.info.funcs.iter().filter(|f| !self.info.is_std(f.file)).map(|f| f.start + self.bias).collect() }
    fn user_func(&self, pc: u64) -> Option<usize> { self.info.func_at(pc.wrapping_sub(self.bias)).filter(|i| !self.info.is_std(self.info.funcs[*i].file)) }

    /// 执行到下一行；into 时进入被调用的用户函数
    pub fn step(&mut self, into: bool) -> Stop { match self.step_line(into) { Ok(()) => Stop::Step, Err(s) => s } }
    fn step_line(&mut self, into: bool) -> Result<(), Stop> {
        // 停在库代码里（例如暂停时）：先回到用户代码
        if self.user_func(self.regs().rip).is_none() { return self.leave(0); }
        let begin = self.info.row_at(self.regs().rip - self.bias).map_or(0, |r| r.line);
        let func = self.user_func(self.regs().rip);
        loop {
            let r = self.regs();
            match branch(&self.code(r.rip, 15)) {
                Branch::Call => {
                    self.step_one(self.cur)?;
                    let r2 = self.regs();
                    if r2.rsp >= r.rsp { continue; }
                    let ret = self.mem.as_ref().and_then(|m| m.word(r2.rsp)).unwrap_or(0);
                    if into {
                        if let Some(i) = self.user_func(r2.rip) { let a = self.info.funcs[i].start + self.bias; if a != r2.rip { self.until(&[a], None)?; } return Ok(()); }
                        // 库函数可能回调用户的闭包
                        let starts = self.user_starts();
                        self.until(&starts, Some((ret, r2.rsp + 8)))?;
                        if self.regs().rip != ret { return Ok(()); }
                    } else { self.until(&[], Some((ret, r2.rsp + 8)))?; }
                }
                Branch::Ret => {
                    self.step_one(self.cur)?;
                    if self.user_func(self.regs().rip).is_some() { return Ok(()); }
                    return self.leave(0);
                }
                Branch::None => self.step_one(self.cur)?,
            }
            if self.interrupted.swap(false, std::sync::atomic::Ordering::SeqCst) && self.pause_wanted() { return Err(Stop::Pause); }
            let pc = self.regs().rip - self.bias;
            if self.user_func(pc + self.bias) != func { if self.user_func(pc + self.bias).is_some() { return Ok(()); } return self.leave(0); }
            if let Some(row) = self.info.row_at(pc) { if row.stmt && row.addr == pc && row.line != begin && row.line != 0 && !self.info.is_std(row.file) { return Ok(()); } }
        }
    }
    /// 离开第 k 帧，回到它的用户调用者；途中又进入用户函数也停下（k 为 0 且当前在库里时）
    fn leave(&mut self, k: usize) -> Result<(), Stop> {
        let f = self.stack();
        let here = f.get(k).map_or(false, |x| x.user);
        let Some(i) = (k + 1..f.len()).find(|i| f[*i].user) else {
            // 没有用户调用者：从自己的函数返回后就一直运行；在库里则停在下一个用户函数
            let s = if here { vec![] } else { self.user_starts() };
            return self.until(&s, None);
        };
        let to = (f[i].pc, f[i - 1].cfa);
        let starts = if here { vec![] } else { self.user_starts() };
        self.until(&starts, Some(to))
    }
    /// 运行到所选的帧返回
    pub fn finish(&mut self, k: usize) -> Stop {
        let all = self.stack();
        let Some(i) = all.iter().enumerate().filter(|f| f.1.user).nth(k).map(|f| f.0) else { return match self.leave(0) { Ok(()) => Stop::Step, Err(s) => s } };
        match self.leave(i) { Ok(()) => Stop::Step, Err(s) => s }
    }

    // ------------------------------------------------------------ 调用栈
    fn module(&mut self, pc: u64) -> Option<usize> {
        if let Some(i) = self.modules.iter().position(|m| m.lo <= pc && pc < m.hi) { return Some(i); }
        let maps = std::fs::read_to_string(format!("/proc/{}/maps", self.pid)).ok()?;
        let mut first: HashMap<&str, u64> = HashMap::new();
        for l in maps.lines() {
            let mut w = l.split_whitespace();
            let (Some(range), Some(_), Some(_), Some(_), Some(_), Some(path)) = (w.next(), w.next(), w.next(), w.next(), w.next(), w.next()) else { continue };
            let (lo, hi) = range.split_once('-')?;
            let (lo, hi) = (u64::from_str_radix(lo, 16).ok()?, u64::from_str_radix(hi, 16).ok()?);
            let base = *first.entry(path).or_insert(lo);
            if !(lo <= pc && pc < hi) || !path.starts_with('/') { continue; }
            let (elf, cfi) = match self.libs.get(path) {
                Some(x) => x.clone(),
                None => {
                    let e = if path == self.exe { self.elf.clone() } else { Rc::new(Elf::open(path).ok()?) };
                    let c = Rc::new(Cfi::load(&e));
                    self.libs.insert(path.to_string(), (e.clone(), c.clone()));
                    (e, c)
                }
            };
            let bias = base.wrapping_sub(elf.load);
            self.modules.push(Module { path: path.to_string(), lo, hi, bias, elf, cfi });
            return Some(self.modules.len() - 1);
        }
        None
    }
    /// 当前线程的完整调用栈，最内层在前
    pub fn stack(&mut self) -> Vec<Frame> {
        if self.frames.is_empty() && self.alive() { self.frames = self.unwind(self.cur); }
        self.frames.clone()
    }
    /// 只有用户代码的调用栈
    pub fn user_stack(&mut self) -> Vec<Frame> { self.stack().into_iter().filter(|f| f.user).collect() }
    fn unwind(&mut self, tid: i32) -> Vec<Frame> {
        let Some(u) = sys::regs(tid) else { return vec![] };
        let mem = self.mem.clone().unwrap();
        let mut regs = u.dwarf();
        let mut out: Vec<Frame> = vec![];
        let mut exact = true;
        while out.len() < 5000 {
            let Some(pc) = regs[RIP].filter(|p| *p != 0) else { break };
            // 返回地址属于调用指令的下一条，所以减一再查
            let look = if exact { pc } else { pc - 1 };
            let m = self.module(look);
            let rel = look.wrapping_sub(self.bias);
            let func = m.filter(|m| self.modules[*m].path == self.exe).and_then(|_| self.info.func_at(rel));
            let mut f = Frame { pc, cfa: 0, regs, func, name: String::new(), file: String::new(), line: 0, col: 0, user: false };
            if let Some(i) = func {
                let r = self.info.row_at(rel);
                f.name = self.info.funcs[i].name.clone();
                let file = r.map_or(self.info.funcs[i].file, |r| r.file);
                f.file = self.info.file(file).to_string();
                f.line = r.map_or(0, |r| r.line);
                f.col = r.map_or(0, |r| r.col);
                f.user = !self.info.is_std(file);
            } else if let Some(m) = m { let m = &self.modules[m]; f.name = m.elf.symbol_at(look.wrapping_sub(m.bias)).map_or(format!("0x{pc:x}"), |s| s.name.clone()); }
            else { f.name = format!("0x{pc:x}"); }
            let last = f.name == "main" && func.is_none() || f.name == "_start";
            let next = m.and_then(|m| { let m = &self.modules[m]; m.cfi.step(look.wrapping_sub(m.bias), &regs, &*mem) }).or_else(|| {
                // 没有展开信息：假定有帧指针；跳到了空地址时返回地址就在栈顶
                let mut r = regs;
                if m.is_none() { let sp = regs[RSP]?; r[RIP] = mem.word(sp); r[RSP] = Some(sp + 8); return Some((sp + 8, r, false)); }
                let bp = regs[RBP]?;
                r[RIP] = mem.word(bp + 8);
                r[RBP] = mem.word(bp);
                r[RSP] = Some(bp + 16);
                Some((bp + 16, r, false))
            });
            let Some((cfa, r, signal)) = next else { out.push(f); break };
            f.cfa = cfa;
            let stuck = out.last().map_or(false, |p| p.cfa >= cfa && !signal && !exact);
            out.push(f);
            if last || stuck { break; }
            regs = r;
            exact = signal;
        }
        out
    }
    /// 各线程的编号；主线程在最前
    pub fn threads(&self) -> Vec<i32> { let mut v: Vec<i32> = self.threads.keys().copied().collect(); v.sort_by_key(|t| (*t != self.pid, *t)); v }
    pub fn select(&mut self, tid: i32) -> bool { if !self.threads.contains_key(&tid) { return false; } self.cur = tid; self.frames.clear(); true }

    // ------------------------------------------------------------ 变量
    pub fn with<T>(&self, f: impl FnOnce(&Cx) -> T) -> T {
        struct Dead;
        impl Memory for Dead { fn read(&self, _: u64, _: usize) -> Option<Vec<u8>> { None } }
        let mem: &dyn Memory = match &self.mem { Some(m) => &**m, None => &Dead };
        f(&Cx { info: &self.info, mem, elf: &self.elf, bias: self.bias })
    }
    /// 第 k 个用户帧里能看到的变量，内层的在后
    pub fn vars(&mut self, k: usize) -> Vec<(String, Value, bool)> {
        let (st, info) = (self.stack(), self.info.clone());
        let Some((n, f)) = st.iter().enumerate().filter(|f| f.1.user).nth(k) else { return vec![] };
        let Some(i) = f.func else { return vec![] };
        let pc = (if n == 0 { f.pc } else { f.pc - 1 }).wrapping_sub(self.bias);
        let mut out: Vec<(String, Value, bool)> = vec![];
        let mut b = &info.funcs[i].body;
        loop {
            for v in &b.vars {
                let Some(a) = self.with(|cx| unwind::eval(&v.loc, &f.regs, cx.mem, None, f.regs[RBP].unwrap_or(0), self.bias)) else { continue };
                let Some(x) = self.with(|cx| cx.at(v.ty, a)) else { continue };
                // 内层的同名变量遮住外层的
                out.retain(|o| o.0 != v.name);
                out.push((v.name.clone(), x, v.arg));
            }
            match b.kids.iter().find(|k| k.ranges.iter().any(|r| r.0 <= pc && pc < r.1)) { Some(k) => b = k, None => break }
        }
        out
    }
    /// 在第 k 个用户帧里计算表达式
    pub fn eval(&mut self, src: &str, k: usize) -> Result<Value, String> {
        let e = eval::parse(src)?;
        let vars = self.vars(k);
        self.with(|cx| Eval { cx, vars: &|n| vars.iter().find(|v| v.0 == n).map(|v| v.1.clone()) }.expr(&e))
    }
    /// 给数字、bool、char 变量赋值
    pub fn assign(&mut self, target: &str, value: &str, k: usize) -> Result<Value, String> {
        let t = self.eval(target, k)?;
        self.store(t, value, k)
    }
    pub fn store(&mut self, t: Value, value: &str, k: usize) -> Result<Value, String> {
        let t = self.with(|cx| cx.peel(t));
        let v = self.eval(value, k)?;
        let v = self.with(|cx| cx.peel(v));
        let Some(a) = t.addr else { return Err(tr!("this value is not a place in memory", "这个值不在内存里，不能赋值")) };
        let n = t.data.len();
        let bad = || tr!("only numbers, bools and chars can be assigned", "只能给数字、bool 和 char 赋值");
        let b = match (&t.ty.kind, &v.ty.kind) {
            (Kind::Float, _) => { let f = v.as_float().ok_or_else(bad)?; if n == 4 { (f as f32).to_le_bytes().to_vec() } else { f.to_le_bytes().to_vec() } }
            (Kind::Int { signed }, Kind::Int { .. }) => {
                let x = v.as_int().unwrap();
                let bits = 8 * n as u32;
                let (lo, hi) = if *signed { (-(1i128 << (bits - 1)), (1i128 << (bits - 1)) - 1) } else { (0, (1i128 << bits) - 1) };
                if x < lo || x > hi { let ty = &t.ty.name; return Err(tr!("{x} does not fit in `{ty}`", "{x} 超出了 `{ty}` 的范围")); }
                x.to_le_bytes()[..n].to_vec()
            }
            (Kind::Bool, Kind::Bool) | (Kind::Char, Kind::Char) => v.data.clone(),
            _ => return Err(bad()),
        };
        if !self.mem.as_ref().map_or(false, |m| m.write(a, &b)) { return Err(tr!("cannot write to memory", "无法写入内存")); }
        Ok(Value { ty: t.ty, addr: Some(a), data: b })
    }
}
impl Drop for Session { fn drop(&mut self) { self.kill(); } }

/// 默认处理是终止程序的信号
fn fatal(s: i32) -> bool { matches!(s, 3 | 4 | 6 | 7 | 8 | 11 | 31) }
pub fn signal_name(s: i32) -> String {
    match s { 4 => "SIGILL", 6 => "SIGABRT", 7 => "SIGBUS", 8 => "SIGFPE", 9 => "SIGKILL", 11 => "SIGSEGV", 13 => "SIGPIPE", 15 => "SIGTERM", _ => return s.to_string() }.to_string()
}

enum Branch { Call, Ret, None }
/// 只需要认出近调用和返回
fn branch(b: &[u8]) -> Branch {
    let mut i = 0;
    while i < b.len() && matches!(b[i], 0x66 | 0x67 | 0xf2 | 0xf3 | 0x2e | 0x3e | 0x40..=0x4f) { i += 1; }
    match (b.get(i), b.get(i + 1)) {
        (Some(0xe8), _) => Branch::Call,
        (Some(0xff), Some(m)) if (m >> 3) & 7 == 2 => Branch::Call,
        (Some(0xc3 | 0xc2), _) => Branch::Ret,
        _ => Branch::None,
    }
}
