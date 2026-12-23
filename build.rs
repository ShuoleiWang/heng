//! 把 std/ 下的所有 .heng 文件和 rt/rt.c 嵌入到二进制里，使 `heng` 成为单文件工具链。
use std::{env, fs, path::Path};

fn walk(dir: &Path, root: &Path, out: &mut Vec<(String, String)>) {
    let mut entries: Vec<_> = fs::read_dir(dir).unwrap().map(|e| e.unwrap().path()).collect();
    entries.sort();
    for p in entries {
        if p.is_dir() {
            walk(&p, root, out);
        } else if p.extension().map_or(false, |e| e == "heng") {
            let rel = p.strip_prefix(root).unwrap().to_string_lossy().replace('\\', "/");
            out.push((rel, p.canonicalize().unwrap().to_string_lossy().into_owned()));
        }
    }
}

fn main() {
    println!("cargo:rerun-if-changed=std");
    println!("cargo:rerun-if-changed=rt/rt.c");
    let root = Path::new("std");
    let mut files = Vec::new();
    walk(root, root, &mut files);
    let mut s = String::from("pub static STD_FILES: &[(&str, &str)] = &[\n");
    for (rel, abs) in files {
        s.push_str(&format!("    ({:?}, include_str!({:?})),\n", rel, abs));
    }
    s.push_str("];\n");
    let rt = Path::new("rt/rt.c").canonicalize().unwrap();
    s.push_str(&format!("pub static RT_C: &str = include_str!({:?});\n", rt.to_string_lossy()));
    fs::write(Path::new(&env::var("OUT_DIR").unwrap()).join("embedded.rs"), s).unwrap();
}
