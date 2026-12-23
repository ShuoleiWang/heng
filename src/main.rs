#![allow(clippy::all)]
mod ast;
mod base;
mod cli;
mod codegen;
mod cost;
mod debug;
mod doc;
mod driver;
mod fmt;
mod json;
mod lexer;
mod lsp;
mod mir;
mod parser;
mod pkg;
mod project;
mod sema;
mod ty;

fn main() {
    // 深层嵌套的表达式需要较大的栈
    let r = std::thread::Builder::new().stack_size(256 << 20).spawn(cli::main).unwrap().join();
    std::process::exit(r.unwrap_or(70));
}
