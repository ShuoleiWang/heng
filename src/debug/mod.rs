//! 衡的调试器。不依赖 gdb 或 lldb：自己读 DWARF，自己用 ptrace 控制程序。
//!
//! `session` 是与界面无关的核心，`cli` 是命令行界面，`dap` 供编辑器使用。
#[cfg(all(target_os = "linux", target_arch = "x86_64"))]
mod cli;
#[cfg(all(target_os = "linux", target_arch = "x86_64"))]
mod dap;
#[cfg(all(target_os = "linux", target_arch = "x86_64"))]
mod dwarf;
#[cfg(all(target_os = "linux", target_arch = "x86_64"))]
mod elf;
#[cfg(all(target_os = "linux", target_arch = "x86_64"))]
mod eval;
#[cfg(all(target_os = "linux", target_arch = "x86_64"))]
mod session;
#[cfg(all(target_os = "linux", target_arch = "x86_64"))]
mod sys;
#[cfg(all(target_os = "linux", target_arch = "x86_64"))]
mod unwind;
#[cfg(all(target_os = "linux", target_arch = "x86_64"))]
mod value;

#[cfg(all(target_os = "linux", target_arch = "x86_64"))]
pub use {cli::main as cli, dap::main as dap};

#[cfg(not(all(target_os = "linux", target_arch = "x86_64")))]
fn unsupported() -> i32 { crate::cli::fail(crate::tr!("the debugger supports only Linux on x86-64; build with `heng build -g` and use lldb instead", "调试器目前只支持 x86-64 的 Linux；请用 `heng build -g` 生成程序，再用 lldb 调试")) }
#[cfg(not(all(target_os = "linux", target_arch = "x86_64")))]
pub fn cli(_: &crate::cli::DebugExe, _: &[String], _: Option<&str>) -> i32 { unsupported() }
#[cfg(not(all(target_os = "linux", target_arch = "x86_64")))]
pub fn dap() -> i32 { unsupported() }
