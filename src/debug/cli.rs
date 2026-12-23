//! `heng debug`：命令行调试界面。
use super::session::*;
use super::sys::Io;
use super::value::plain_name;
use crate::cli::paint;
use crate::tr;
use std::collections::HashMap;
use std::io::{BufRead, IsTerminal, Write};

struct Ui { s: Session, args: Vec<String>, env: Vec<(String, String)>, input: Option<String>, tty: bool, frame: usize, src: HashMap<String, Vec<String>>, listed: Option<(String, u32)>, done: bool }

/// 源文件的内容；标准库从编译器内置的副本读取
pub fn source(path: &str) -> Option<String> {
    if let Some(m) = path.strip_prefix("<std>/") {
        let p: Vec<crate::base::Sym> = m.trim_end_matches(".heng").split('/').map(crate::base::Sym::new).collect();
        return crate::sema::Loader::new().find(0, &p).map(|x| x.1);
    }
    std::fs::read_to_string(path).ok()
}
/// 相对于当前目录的路径，较短时使用
pub fn short(p: &str) -> String { std::env::current_dir().ok().and_then(|d| std::path::Path::new(p).strip_prefix(&d).ok().map(|x| x.display().to_string())).filter(|x| !x.is_empty()).unwrap_or_else(|| p.to_string()) }

const HELP: &[(&str, &str, &str)] = &[
    ("b <line | file:line | fn> [if cond]", "set a breakpoint", "设断点：行号、文件:行号 或 函数名，可带条件"),
    ("tb …", "breakpoint that is used once", "只停一次的断点"),
    ("log <where> <text {expr}>", "print a message instead of stopping", "经过时输出文字，不停下；{表达式} 会被替换"),
    ("d [number]", "delete a breakpoint, or all", "删除断点；省略编号则删除全部"),
    ("info", "list breakpoints", "列出断点"),
    ("c", "continue", "继续运行"),
    ("n [count]", "next line, stepping over calls", "下一行，不进入被调用的函数"),
    ("s [count]", "next line, stepping into your functions", "下一步，进入自己写的函数和闭包"),
    ("finish", "run until this function returns", "运行到当前函数返回"),
    ("until <where>", "run to a place", "运行到指定位置"),
    ("run", "restart the program", "重新开始运行"),
    ("bt [all]", "call stack; `all` includes library code", "调用栈；all 连同库代码一起显示"),
    ("up / down / frame <n>", "select a stack frame", "切换栈帧"),
    ("p <expr>", "print a value, for example `p xs[0].name`", "显示表达式的值，例如 p xs[0].name"),
    ("t <expr>", "print the type", "显示类型"),
    ("locals", "variables visible here", "当前可见的变量"),
    ("set <place> = <value>", "change a number, bool or char", "修改数字、bool 或 char"),
    ("l [line]", "show source", "显示源码"),
    ("threads / thread <n>", "list or select threads", "列出或切换线程"),
    ("q", "quit", "退出"),
];

pub fn main(exe: &crate::cli::DebugExe, args: &[String], input: Option<&str>) -> i32 {
    let mut s = match Session::new(&exe.path.to_string_lossy()) { Ok(s) => s, Err(e) => return crate::cli::fail(e) };
    s.say = std::rc::Rc::new(|l| println!("{}", paint("35", l)));
    s.entry = exe.entry.clone();
    let tty = std::io::stdin().is_terminal();
    // Ctrl-C 只打断被调试的程序
    unsafe { super::sys::c::signal(super::sys::SIGINT, 1); }
    let mut ui = Ui { s, args: args.to_vec(), env: exe.env.clone(), input: input.map(|s| s.to_string()), tty, frame: 0, src: HashMap::new(), listed: None, done: false };
    if tty { println!("{}", tr!("Heng debugger. Type `help` for commands; press Enter to repeat the last one.", "衡调试器。输入 help 查看命令，直接按回车重复上一条。")); }
    if !ui.launch() { return 1; }
    let mut last = String::new();
    let stdin = std::io::stdin();
    while !ui.done {
        if tty { print!("{}", paint("1;36", tr!("(heng) ", "（衡）").as_str())); let _ = std::io::stdout().flush(); }
        let mut line = String::new();
        if stdin.lock().read_line(&mut line).unwrap_or(0) == 0 { if tty { println!(); } break; }
        let mut l = line.trim().to_string();
        if !tty { if l.is_empty() || l.starts_with('#') { continue; } println!("> {l}"); }
        if l.is_empty() { l = last.clone(); }
        if let Err(e) = ui.command(&l) { println!("{}", paint("31", &e)); }
        last = l;
        let _ = std::io::stdout().flush();
    }
    ui.s.kill();
    0
}

impl Ui {
    /// 启动程序，停在 main 的第一行
    fn launch(&mut self) -> bool {
        let io = match (&self.input, self.tty) { (Some(f), _) => match std::fs::metadata(f) { Ok(_) => Io::Input(f.clone()), Err(e) => { println!("{f}: {e}"); return false; } }, (None, true) => Io::Inherit, _ => Io::NoInput };
        if let Err(e) = self.s.start(&self.args.clone(), None, &self.env.clone(), io) { crate::cli::fail(e); return false; }
        let r = match self.s.main_func() { Some(m) => self.s.run_to(&Spec::Func(m)).unwrap_or(Stop::Step), None => self.s.cont() };
        self.stopped(r, false);
        true
    }
    fn stopped(&mut self, why: Stop, step: bool) {
        self.frame = 0;
        let mut here = true;
        match &why {
            Stop::Exited(0) => { println!("{}", tr!("the program finished", "程序运行结束")); here = false; }
            Stop::Exited(c) => { println!("{}", paint("33", &tr!("the program finished with exit code {c}", "程序结束，退出码 {c}"))); here = false; }
            Stop::Killed(n) => { let n = signal_name(*n); println!("{}", paint("31", &tr!("the program was killed by {n}", "程序被 {n} 终止"))); here = false; }
            Stop::Panic { msg, .. } => println!("{}", paint("1;31", &tr!("panic: {msg}", "panic：{msg}"))),
            Stop::Signal(n, a) => { let name = signal_name(*n); println!("{}", paint("1;31", &if *n == 11 || *n == 7 { tr!("{name} at address 0x{a:x}", "{name}，访问的地址是 0x{a:x}") } else { name })); }
            Stop::Pause => println!("{}", tr!("paused", "已暂停")),
            Stop::Break(_) | Stop::Step => {}
        }
        self.listed = None;
        if here {
            let mut num = if let Stop::Break(n) = why { tr!("breakpoint {n}, ", "断点 {n}，") } else { String::new() };
            let all = self.s.threads();
            if all.len() > 1 { let n = all.iter().position(|t| *t == self.s.cur).map_or(0, |i| i + 1); num += &tr!("thread {n}, ", "线程 {n}，"); }
            self.show_frame(&num, step);
        }
    }
    fn show_frame(&mut self, prefix: &str, brief: bool) {
        let st = self.s.user_stack();
        let Some(f) = st.get(self.frame) else { println!("{}", tr!("stopped outside your code", "停在你的代码之外")); return };
        let (file, line) = (f.file.clone(), f.line);
        println!("{}{}", prefix, paint("1", &format!("{}  {}:{}", f.name, short(&file), line)));
        let around = if brief { 1 } else { 3 };
        self.show_source(&file, line, line.saturating_sub(around).max(1), line + around);
    }
    fn show_source(&mut self, file: &str, mark: u32, lo: u32, hi: u32) {
        let v = self.src.entry(file.to_string()).or_insert_with(|| source(file).map_or(vec![], |s| s.lines().map(|l| l.to_string()).collect()));
        let w = hi.to_string().len().max(3);
        for n in lo..=hi {
            let Some(l) = v.get(n as usize - 1) else { break };
            if n == mark { println!("{}", paint("1;33", &format!("→ {n:>w$} │ {l}"))); } else { println!("  {} {l}", paint("2", &format!("{n:>w$} │"))); }
        }
        self.listed = Some((file.to_string(), hi + 1));
    }
    fn place(&mut self, s: &str) -> Result<Spec, String> {
        if let Some((f, l)) = s.rsplit_once(':') { if let Ok(n) = l.parse() { return Ok(Spec::Line(f.to_string(), n)); } }
        if let Ok(n) = s.parse() {
            let file = self.s.user_stack().get(self.frame).map(|f| f.file.clone()).or_else(|| self.s.main_file()).unwrap_or_default();
            return Ok(Spec::Line(file, n));
        }
        if s.is_empty() { return Err(tr!("give a line, `file:line`, or a function name", "请写行号、文件:行号 或函数名")); }
        Ok(Spec::Func(s.to_string()))
    }
    fn alive(&self) -> Result<(), String> { if self.s.alive() { Ok(()) } else { Err(tr!("the program is not running; use `run` to start it again", "程序没有在运行；用 run 重新开始")) } }
    fn command(&mut self, l: &str) -> Result<(), String> {
        let (c, rest) = l.split_once(char::is_whitespace).unwrap_or((l, ""));
        // 允许 `p` 与参数之间不写空格以外的简写，如 `b12`
        let rest = rest.trim();
        match c {
            "" => {}
            "h" | "help" | "?" => for (c, en, zh) in HELP { println!("  {:<38} {}", c, if crate::base::lang_zh() { zh } else { en }); },
            "q" | "quit" | "exit" => self.done = true,
            "b" | "break" | "tb" => {
                let (w, cond) = match rest.split_once(" if ") { Some((w, c)) => (w.trim(), Some(c.trim().to_string())), None => (rest, None) };
                let spec = self.place(w)?;
                self.add(spec, cond, None, c == "tb")?;
            }
            "log" => { let (w, t) = rest.split_once(char::is_whitespace).ok_or_else(|| tr!("usage: log <where> <text>", "用法：log <位置> <文字>"))?; let spec = self.place(w)?; self.add(spec, None, Some(t.trim().to_string()), false)?; }
            "d" | "delete" => {
                if rest.is_empty() { for b in self.s.bps.clone() { self.s.remove_bp(b.id); } println!("{}", tr!("all breakpoints deleted", "已删除全部断点")); }
                else if rest.parse().map_or(false, |n| self.s.remove_bp(n)) { println!("{}", tr!("breakpoint {rest} deleted", "已删除断点 {rest}")); } else { return Err(tr!("no breakpoint {rest}", "没有断点 {rest}")); }
            }
            "info" | "breakpoints" => {
                if self.s.bps.is_empty() { println!("{}", tr!("no breakpoints", "没有断点")); }
                for b in &self.s.bps {
                    let at = b.at.as_ref().map_or(String::new(), |a| format!("{}:{}", short(&a.0), a.1));
                    let mut x = format!("  {}  {}", b.id, at);
                    if let Spec::Func(f) = &b.spec { x += &format!("  {f}"); }
                    if let Some(c) = &b.cond { x += &format!("  if {c}"); }
                    if let Some(l) = &b.log { x += &format!("  log {l}"); }
                    let n = b.hits;
                    if n > 0 { x += &tr!("  (hit {n})", "（经过 {n} 次）"); }
                    println!("{x}");
                }
            }
            "r" | "run" | "restart" => { println!("{}", tr!("restarting", "重新运行")); self.launch(); }
            "c" | "continue" => { self.alive()?; let r = self.s.cont(); self.stopped(r, false); }
            "n" | "next" | "s" | "step" => {
                self.alive()?;
                let mut r = Stop::Step;
                for _ in 0..rest.parse().unwrap_or(1) { r = self.s.step(c.starts_with('s')); if r != Stop::Step { break; } }
                self.stopped(r, true);
            }
            "finish" | "fin" | "out" => { self.alive()?; let r = self.s.finish(self.frame); self.stopped(r, true); }
            "until" => { self.alive()?; let spec = self.place(rest)?; let r = self.s.run_to(&spec)?; self.stopped(r, true); }
            "bt" | "where" | "backtrace" => {
                self.alive()?;
                let all = rest == "all";
                let st = self.s.stack();
                let mut k = 0;
                for f in st.iter().filter(|f| all || f.user) {
                    let at = if f.file.is_empty() { String::new() } else { format!("  {}:{}", short(&f.file), f.line) };
                    let sel = f.user && k == self.frame;
                    let n = if f.user { k.to_string() } else { "-".into() };
                    let l = format!("{} {:>2}  {}{}", if sel { "→" } else { " " }, n, f.name, at);
                    println!("{}", if sel { paint("1", &l) } else if f.user { l } else { paint("2", &l) });
                    if f.user { k += 1; }
                }
                if k == 0 && !all { println!("{}", tr!("none of your code is on the stack; try `bt all`", "栈上没有你的代码；可以用 bt all 查看全部")); }
            }
            "up" | "down" | "frame" | "f" => {
                self.alive()?;
                let n = self.s.user_stack().len();
                let k: usize = rest.parse().unwrap_or(if c == "up" || c == "down" { 1 } else { self.frame });
                let to = match c { "up" => self.frame + k, "down" => self.frame.checked_sub(k).ok_or_else(|| tr!("already at the innermost frame", "已经是最内层"))?, _ => k };
                if to >= n { return Err(if c == "up" { tr!("already at the outermost frame", "已经是最外层") } else { tr!("no frame {to}", "没有第 {to} 帧") }); }
                self.frame = to;
                self.show_frame("", true);
            }
            "p" | "print" | "t" | "type" => {
                self.alive()?;
                let v = self.s.eval(rest, self.frame)?;
                if c.starts_with('t') { println!("{}", plain_name(&v.ty.name)); return Ok(()); }
                println!("{}", self.s.with(|cx| cx.show(&v, 2000)));
            }
            "locals" | "vars" => {
                self.alive()?;
                let v = self.s.vars(self.frame);
                if v.is_empty() { println!("{}", tr!("no variables here", "这里没有变量")); }
                for (n, x, _) in v { println!("  {} = {}", paint("36", &n), self.s.with(|cx| cx.show(&x, 200))); }
            }
            "set" => { self.alive()?; let (a, b) = rest.split_once('=').ok_or_else(|| tr!("usage: set <place> = <value>", "用法：set <位置> = <值>"))?; let v = self.s.assign(a.trim(), b.trim(), self.frame)?; let a = a.trim(); let t = self.s.with(|cx| cx.show(&v, 200)); println!("{a} = {t}"); }
            "l" | "list" => {
                let cur = self.s.user_stack().get(self.frame).map(|f| (f.file.clone(), f.line)).or_else(|| self.s.main_file().map(|f| (f, 0))).ok_or_else(|| tr!("nothing to show", "没有可以显示的内容"))?;
                let (file, lo) = match (rest.parse::<u32>(), self.listed.clone()) { (Ok(n), _) => (cur.0.clone(), n.saturating_sub(5).max(1)), (_, Some(x)) => x, _ => (cur.0.clone(), cur.1.saturating_sub(5).max(1)) };
                let mark = if file == cur.0 { cur.1 } else { 0 };
                self.show_source(&file, mark, lo, lo + 10);
            }
            "threads" => {
                self.alive()?;
                let cur = self.s.cur;
                for (i, t) in self.s.threads().into_iter().enumerate() {
                    self.s.select(t);
                    let at = self.s.user_stack().first().map_or(String::new(), |f| format!("  {}  {}:{}", f.name, short(&f.file), f.line));
                    println!("{} {}{}{}", if t == cur { "→" } else { " " }, i + 1, if i == 0 { tr!(" (main)", "（主线程）") } else { String::new() }, at);
                }
                self.s.select(cur);
            }
            "thread" => { self.alive()?; let t = rest.parse::<usize>().ok().and_then(|n| self.s.threads().get(n.wrapping_sub(1)).copied()).ok_or_else(|| tr!("no such thread", "没有这个线程"))?; self.s.select(t); self.frame = 0; self.show_frame("", true); }
            _ => {
                // `b12`、`p` 省略：直接写表达式也可以
                if let Ok(v) = if self.s.alive() { self.s.eval(l, self.frame) } else { Err(String::new()) } { println!("{}", self.s.with(|cx| cx.show(&v, 2000))); }
                else { return Err(tr!("unknown command `{c}`; type `help` for the list", "未知命令 `{c}`；输入 help 查看全部命令")); }
            }
        }
        Ok(())
    }
    fn add(&mut self, spec: Spec, cond: Option<String>, log: Option<String>, temp: bool) -> Result<(), String> {
        let b = self.s.add_bp(spec, cond, 0, log, temp)?;
        let (id, at) = (b.id, b.at.map_or(String::new(), |a| format!("{}:{}", short(&a.0), a.1)));
        println!("{}", tr!("breakpoint {id} at {at}", "断点 {id}：{at}"));
        Ok(())
    }
}
