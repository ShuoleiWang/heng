//! 与操作系统打交道的部分：ptrace、进程和信号（Linux x86-64）。
use super::unwind::{Memory, Regs};
use std::ffi::CString;
use std::os::unix::fs::FileExt;

pub mod c {
    extern "C" {
        pub fn ptrace(req: i64, pid: i32, addr: usize, data: usize) -> i64;
        pub fn fork() -> i32;
        pub fn waitpid(pid: i32, st: *mut i32, opt: i32) -> i32;
        pub fn execve(p: *const i8, argv: *const *const i8, env: *const *const i8) -> i32;
        pub fn kill(pid: i32, sig: i32) -> i32;
        pub fn syscall(n: i64, ...) -> i64;
        pub fn personality(p: u64) -> i32;
        pub fn pipe(fd: *mut i32) -> i32;
        pub fn dup2(a: i32, b: i32) -> i32;
        pub fn close(fd: i32) -> i32;
        pub fn open(p: *const i8, flags: i32, ...) -> i32;
        pub fn chdir(p: *const i8) -> i32;
        pub fn signal(n: i32, h: usize) -> usize;
        pub fn _exit(c: i32) -> !;
    }
}
pub const SIGTRAP: i32 = 5; pub const SIGSTOP: i32 = 19; pub const SIGKILL: i32 = 9; pub const SIGINT: i32 = 2;
const TRACEME: i64 = 0; const CONT: i64 = 7; const KILL: i64 = 8; const STEP: i64 = 9; const GETREGS: i64 = 12; const SETREGS: i64 = 13; const SETOPTIONS: i64 = 0x4200; const GETEVENTMSG: i64 = 0x4201; const GETSIGINFO: i64 = 0x4202;
/// 所有线程都要等待，不只是普通子进程
const WALL: i32 = 0x4000_0000;

#[repr(C)]
#[derive(Clone, Copy, Default, Debug)]
pub struct UserRegs { pub r15: u64, pub r14: u64, pub r13: u64, pub r12: u64, pub rbp: u64, pub rbx: u64, pub r11: u64, pub r10: u64, pub r9: u64, pub r8: u64, pub rax: u64, pub rcx: u64, pub rdx: u64, pub rsi: u64, pub rdi: u64, pub orig_rax: u64, pub rip: u64, pub cs: u64, pub eflags: u64, pub rsp: u64, pub ss: u64, pub fs_base: u64, pub gs_base: u64, pub ds: u64, pub es: u64, pub fs: u64, pub gs: u64 }
impl UserRegs {
    pub fn dwarf(&self) -> Regs { [self.rax, self.rdx, self.rcx, self.rbx, self.rsi, self.rdi, self.rbp, self.rsp, self.r8, self.r9, self.r10, self.r11, self.r12, self.r13, self.r14, self.r15, self.rip].map(Some) }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Wait { Exited(i32), Killed(i32), Stopped(i32), /** 新线程诞生等 ptrace 事件 */ Event(i32) }
fn decode(st: i32) -> Wait {
    if st & 0x7f == 0 { return Wait::Exited((st >> 8) & 0xff); }
    if st & 0xff != 0x7f { return Wait::Killed(st & 0x7f); }
    let ev = (st >> 16) & 0xff;
    if ev != 0 { Wait::Event(ev) } else { Wait::Stopped((st >> 8) & 0xff) }
}
/// 等待任意（或指定）线程的状态变化
pub fn wait(tid: i32) -> Option<(i32, Wait)> {
    let mut st = 0;
    let r = unsafe { c::waitpid(tid, &mut st, WALL) };
    if r <= 0 { None } else { Some((r, decode(st))) }
}
pub fn cont(tid: i32, sig: i32) -> bool { unsafe { c::ptrace(CONT, tid, 0, sig as usize) == 0 } }
pub fn step(tid: i32, sig: i32) -> bool { unsafe { c::ptrace(STEP, tid, 0, sig as usize) == 0 } }
pub fn regs(tid: i32) -> Option<UserRegs> { let mut r = UserRegs::default(); if unsafe { c::ptrace(GETREGS, tid, 0, &mut r as *mut _ as usize) } == 0 { Some(r) } else { None } }
pub fn set_regs(tid: i32, r: &UserRegs) { unsafe { c::ptrace(SETREGS, tid, 0, r as *const _ as usize); } }
pub fn event_msg(tid: i32) -> u64 { let mut v = 0u64; unsafe { c::ptrace(GETEVENTMSG, tid, 0, &mut v as *mut _ as usize); } v }
/// 引发 SIGSEGV 等信号的地址
pub fn fault_addr(tid: i32) -> u64 { let mut b = [0u64; 16]; unsafe { c::ptrace(GETSIGINFO, tid, 0, b.as_mut_ptr() as usize); } b[2] }
pub fn tgkill(pid: i32, tid: i32, sig: i32) { unsafe { c::syscall(234, pid as i64, tid as i64, sig as i64); } }
pub fn kill_all(pid: i32) { unsafe { c::kill(pid, SIGKILL); c::ptrace(KILL, pid, 0, 0); } }

/// 被调试程序的标准输入输出
pub enum Io { Inherit, /** 输入来自文件（或空），输出通过管道交给调试器 */ Pipes { input: Option<String> }, Input(String), NoInput }
pub struct Spawned { pub pid: i32, pub out: Option<(i32, i32)> }

/// 启动程序并停在第一条指令
pub fn spawn(exe: &str, args: &[String], cwd: Option<&str>, env: &[(String, String)], io: Io) -> Result<Spawned, String> {
    let cs = |s: &str| CString::new(s).map_err(|e| e.to_string());
    let argv: Vec<CString> = std::iter::once(Ok(cs(exe)?)).chain(args.iter().map(|a| cs(a))).collect::<Result<_, _>>()?;
    let mut vars: Vec<(String, String)> = std::env::vars().filter(|(k, _)| k != "HENG_LINE_BUFFERED" && !env.iter().any(|e| e.0 == *k)).collect();
    vars.push(("HENG_LINE_BUFFERED".into(), "1".into()));
    vars.extend(env.iter().cloned());
    let envs: Vec<CString> = vars.iter().filter_map(|(k, v)| CString::new(format!("{k}={v}")).ok()).collect();
    let ptrs = |v: &[CString]| -> Vec<*const i8> { v.iter().map(|s| s.as_ptr() as *const i8).chain([std::ptr::null()]).collect() };
    let (ap, ep) = (ptrs(&argv), ptrs(&envs));
    let dir = cwd.map(cs).transpose()?;
    let null = cs("/dev/null")?;
    let (input, piped) = match &io { Io::Inherit => (None, false), Io::NoInput => (Some(null.clone()), false), Io::Input(f) => (Some(cs(f)?), false), Io::Pipes { input } => (Some(match input { Some(f) => cs(f)?, None => null.clone() }), true) };
    let (mut o, mut e) = ([0i32; 2], [0i32; 2]);
    if piped { unsafe { c::pipe(o.as_mut_ptr()); c::pipe(e.as_mut_ptr()); } }
    let pid = unsafe { c::fork() };
    if pid < 0 { return Err(std::io::Error::last_os_error().to_string()); }
    if pid == 0 {
        unsafe {
            // 子进程：只调用异步信号安全的函数
            if let Some(f) = &input { let fd = c::open(f.as_ptr() as *const i8, 0); if fd >= 0 { c::dup2(fd, 0); if fd > 2 { c::close(fd); } } }
            if piped { c::dup2(o[1], 1); c::dup2(e[1], 2); for f in [o[0], o[1], e[0], e[1]] { c::close(f); } }
            if let Some(d) = &dir { c::chdir(d.as_ptr() as *const i8); }
            for s in [SIGINT, 13] { c::signal(s, 0); }
            // 固定地址，每次运行的结果都一样
            c::personality(0x0040000);
            c::ptrace(TRACEME, 0, 0, 0);
            c::execve(ap[0], ap.as_ptr(), ep.as_ptr());
            c::_exit(127);
        }
    }
    if piped { unsafe { c::close(o[1]); c::close(e[1]); } }
    match wait(pid) {
        Some((_, Wait::Stopped(_))) => {}
        _ => return Err(crate::tr!("cannot start `{exe}`", "无法启动 `{exe}`")),
    }
    // 跟踪新线程；调试器退出时一并结束
    unsafe { c::ptrace(SETOPTIONS, pid, 0, 0x8 | 0x10_0000); }
    Ok(Spawned { pid, out: piped.then_some((o[0], e[0])) })
}

/// 通过 /proc 读写内存
pub struct ProcMem { file: std::fs::File }
impl ProcMem {
    pub fn open(pid: i32) -> Result<ProcMem, String> { std::fs::OpenOptions::new().read(true).write(true).open(format!("/proc/{pid}/mem")).map(|file| ProcMem { file }).map_err(|e| e.to_string()) }
    pub fn write(&self, a: u64, b: &[u8]) -> bool { self.file.write_all_at(b, a).is_ok() }
}
impl Memory for ProcMem { fn read(&self, a: u64, n: usize) -> Option<Vec<u8>> { if n > 64 << 20 { return None; } let mut b = vec![0; n]; self.file.read_exact_at(&mut b, a).ok().map(|_| b) } }
