//! 文档测试：README 和 docs/ 里的每段代码都要能编译运行，写在后面的输出要和真实输出一致。
//!
//! 代码块写作 ```janet：GitHub 不认识衡，在它支持的语言里，Janet 的着色规则最接近
//! （用 Python 会把 `->` 和 `?` 标成错误）。后面可以跟：
//!   （不写）      用 `heng run` 运行，必须成功；紧跟着的 ```text 是期望的输出
//!   exit=N        运行后退出码必须是 N；```text 是标准输出加标准错误
//!   fail=E0402    必须编译失败，并且报告这个错误码；```text 是完整的诊断
//!   check         只检查，不运行
//!   test          用 `heng test` 运行
//!   skip          示意用的片段，不检查
//!
//! ```console 是命令行会话：同一篇文档里的依次在同一个目录里执行。`$ ` 开头的是命令，后面是它的输出；
//! `> ` 开头的是在调试器里输入的。说明里写了 `file=路径` 的代码块会先存成文件，供后面的会话使用。
//!
//! `BLESS=1 cargo test --test docs` 把输出换成真实的内容（之后要人工看一遍）。
use std::io::{BufRead, BufReader, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Mutex;

fn root() -> PathBuf { PathBuf::from(env!("CARGO_MANIFEST_DIR")) }
fn heng() -> Command {
    let mut c = Command::new(env!("CARGO_BIN_EXE_heng"));
    c.env("HENG_LANG", "zh").env("HENG_STD", root().join("std"));
    c
}
struct Block { path: PathBuf, file: String, line: usize, info: String, text: String, want: Option<(String, usize)> }

/// 文档里的全部代码块：说明、内容、内容第一行的行号（从 0 数）
fn fences(s: &str) -> Vec<(String, String, usize)> {
    let mut out = vec![];
    let mut l = s.lines().enumerate();
    while let Some((i, x)) = l.next() {
        let Some(info) = x.trim_start().strip_prefix("```") else { continue };
        let text: String = l.by_ref().map(|x| x.1).take_while(|x| x.trim() != "```").flat_map(|x| [x, "\n"]).collect();
        out.push((info.to_string(), text, i + 1));
    }
    out
}
fn blocks(path: &Path) -> Vec<Block> {
    let s = std::fs::read_to_string(path).unwrap();
    let lines: Vec<&str> = s.lines().collect();
    // 从第 i 行的 ``` 开始：说明、内容、结束之后的行号
    let read = |i: usize| {
        let pad = lines[i].len() - lines[i].trim_start().len();
        let info = lines[i].trim_start().trim_start_matches('`').to_string();
        let mut text = String::new();
        let mut k = i + 1;
        while k < lines.len() && lines[k].trim() != "```" { text.push_str(lines[k].get(pad..).unwrap_or("")); text.push('\n'); k += 1; }
        (info, text, k + 1)
    };
    let mut out = vec![];
    let mut i = 0;
    while i < lines.len() {
        if !lines[i].trim_start().starts_with("```") { i += 1; continue; }
        let (info, text, next) = read(i);
        if info.split(' ').next() == Some("janet") {
            let j = (next..lines.len()).find(|j| !lines[*j].trim().is_empty());
            let want = j.filter(|j| lines[*j].trim() == "```text").map(|j| (read(j).1, j + 1));
            out.push(Block { path: path.into(), file: short(path), line: i + 1, info, text, want });
        }
        i = next;
    }
    out
}

/// 输出与写着的不同时，错误的第二项是真实输出
fn try_block(b: &Block, dir: &Path) -> Result<(), (String, Option<String>)> {
    let how = b.info.strip_prefix("janet").unwrap().trim();
    // `file=` 的由命令行会话使用
    if how == "skip" || how.starts_with("file=") { return Ok(()); }
    std::fs::create_dir_all(dir).unwrap();
    let file = if lang(&b.path) == "zh" { "例子.heng" } else { "example.heng" };
    std::fs::write(dir.join(file), &b.text).unwrap();
    let (cmd, code) = match how.split_once('=') { None if how.is_empty() => ("run", 0), None => (how, 0), Some(("fail", _)) => ("check", 1), Some((_, n)) => ("run", n.parse().unwrap()) };
    let o = heng().env("HENG_LANG", lang(&b.path)).args([cmd, file]).current_dir(dir).output().unwrap();
    let mut out = String::from_utf8_lossy(&o.stdout).into_owned();
    let err = String::from_utf8_lossy(&o.stderr).into_owned();
    if how.contains('=') || cmd == "test" { out.push_str(&err); }
    if o.status.code() != Some(code) { return Err((format!("退出码 {:?}，应为 {code}\n{out}{}", o.status.code(), if how.contains('=') { "" } else { &err }), None)); }
    if (err.contains("警告[") || err.contains("warning[")) && !how.contains('=') { return Err((format!("有警告：\n{err}"), None)); }
    if let Some(e) = how.strip_prefix("fail=") { if !out.contains(&format!("[{e}]")) { return Err((format!("没有报告 {e}：\n{out}"), None)); } }
    // 用时每次都不同
    if cmd == "test" { if let Some(i) = out.rfind(" (") { out.truncate(i); } }
    match &b.want { Some((w, _)) if w.trim_end() != out.trim_end() => Err((format!("输出不同\n期望：\n{w}\n实际：\n{out}"), Some(out))), _ => Ok(()) }
}

fn documents() -> Vec<PathBuf> {
    let mut files: Vec<PathBuf> = ["docs", "docs/zh-CN"].iter().flat_map(|d| std::fs::read_dir(root().join(d)).unwrap()).map(|e| e.unwrap().path()).filter(|p| p.extension().map_or(false, |x| x == "md") && !p.ends_with("6-library.md")).collect();
    files.extend(["README.md", "README.zh-CN.md", "CONTRIBUTING.md", "CONTRIBUTING.zh-CN.md"].map(|f| root().join(f)));
    files.sort();
    files
}
/// 中文的文档里编译器说中文，其余的说英文
fn lang(file: &Path) -> &'static str { if file.to_string_lossy().contains("zh-CN") { "zh" } else { "en" } }
/// 相对于工程目录的路径，用来称呼一篇文档
fn short(file: &Path) -> String { file.strip_prefix(root()).unwrap_or(file).display().to_string() }

/// 改写文档时一个一个来，行号才不会错位
static EDIT: Mutex<()> = Mutex::new(());
fn edit() -> Option<std::sync::MutexGuard<'static, ()>> { std::env::var("BLESS").is_ok().then(|| EDIT.lock().unwrap_or_else(|e| e.into_inner())) }

#[test]
fn code_in_documents() {
    let _one = edit();
    let mut v: Vec<Block> = documents().iter().flat_map(|p| blocks(p)).collect();
    if let Ok(f) = std::env::var("ONLY") { v.retain(|b| format!("{}:{}", b.file, b.line).contains(&f)); }
    let tmp = std::env::temp_dir().join(format!("heng-docs-{}", std::process::id()));
    let (next, bad) = (AtomicUsize::new(0), Mutex::new(vec![]));
    std::thread::scope(|s| {
        for _ in 0..std::thread::available_parallelism().map_or(2, |n| n.get()) {
            s.spawn(|| loop {
                let i = next.fetch_add(1, Ordering::Relaxed);
                let Some(b) = v.get(i) else { break };
                if let Err((e, real)) = try_block(b, &tmp.join(i.to_string())) { bad.lock().unwrap().push((i, format!("{}:{}  {e}", b.file, b.line), real)); }
            });
        }
    });
    let _ = std::fs::remove_dir_all(&tmp);
    let mut bad = bad.into_inner().unwrap();
    bad.sort();
    if std::env::var("BLESS").is_ok() {
        // 从后往前替换，前面的行号不受影响
        for (i, _, real) in bad.iter().rev() {
            let (Some(real), Some((old, line))) = (real, &v[*i].want) else { continue };
            let s = std::fs::read_to_string(&v[*i].path).unwrap();
            let mut l: Vec<&str> = s.lines().collect();
            l.splice(*line..*line + old.lines().count(), real.trim_end().lines());
            std::fs::write(&v[*i].path, l.join("\n") + "\n").unwrap();
        }
        bad.retain(|b| b.2.is_none());
    }
    assert!(bad.is_empty(), "{} 段代码里有 {} 段不对：\n\n{}", v.len(), bad.len(), bad.into_iter().map(|b| b.1).collect::<Vec<_>>().join("\n\n"));
}

/// 用时每次都不同，换成固定的写法再比较
fn no_times(s: &str) -> String {
    let c: Vec<char> = s.chars().collect();
    let mut out = String::new();
    let mut i = 0;
    while i < c.len() {
        let n = c[i..].iter().take_while(|c| c.is_ascii_digit() || **c == '.').count();
        let unit = c.get(i + n) == Some(&' ') && (c.get(i + n + 1) == Some(&'s') || c.get(i + n + 1) == Some(&'m') && c.get(i + n + 2) == Some(&'s'));
        if n > 0 && unit { out.push('N'); } else { out.extend(&c[i..i + n.max(1)]); }
        i += n.max(1);
    }
    out
}
fn session(path: &Path, dir: &Path, wrong: &mut Vec<String>) {
    let home = dir.join("home");
    std::fs::create_dir_all(&home).unwrap();
    let s = std::fs::read_to_string(path).unwrap();
    let name = short(path);
    let bin = Path::new(env!("CARGO_BIN_EXE_heng")).parent().unwrap().display().to_string();
    let mut sh = Command::new("sh").current_dir(&home).stdin(Stdio::piped()).stdout(Stdio::piped()).env("PATH", format!("{bin}:{}", std::env::var("PATH").unwrap()))
        .env("HENG_LANG", lang(path)).env("HENG_STD", root().join("std")).env("HENG_CACHE", dir.join("cache")).env("HOME", &home).env_remove("HENG_REGISTRY").env_remove("LIBRARY_PATH").spawn().unwrap();
    let (mut to, mut from) = (sh.stdin.take().unwrap(), BufReader::new(sh.stdout.take().unwrap()));
    writeln!(to, "exec 2>&1").unwrap();
    let mut edits = vec![];
    for (info, text, line) in fences(&s) {
        if let Some(f) = info.split(' ').find_map(|w| w.strip_prefix("file=")) {
            let f = home.join(f);
            std::fs::create_dir_all(f.parent().unwrap()).unwrap();
            std::fs::write(f, &text).unwrap();
        }
        if info != "console" { continue; }
        let mut real = String::new();
        for part in ("\n".to_string() + &text).split("\n$ ").skip(1) {
            let cmd = part.lines().next().unwrap();
            // 调试器的命令从标准输入送进去，它会原样显示出来
            let input: String = part.lines().skip(1).filter_map(|l| l.strip_prefix("> ")).flat_map(|l| [l, "\n"]).collect();
            if input.is_empty() { writeln!(to, "{{ {cmd}\n}} </dev/null; printf '\\001\\n'").unwrap(); } else { writeln!(to, "{cmd} <<'__END__'\n{input}__END__\nprintf '\\001\\n'").unwrap(); }
            real += &format!("$ {cmd}\n");
            loop {
                let mut l = String::new();
                if from.read_line(&mut l).unwrap() == 0 { panic!("{name}:{line} 会话中断：{cmd}\n{real}"); }
                if let Some(rest) = l.strip_suffix("\u{1}\n") { if !rest.is_empty() { real += rest; real.push('\n'); } break; }
                real += &l;
            }
        }
        let real = real.replace(&home.display().to_string(), "~");
        if no_times(real.trim_end()) != no_times(text.trim_end()) {
            wrong.push(format!("{name}:{line}  输出不同\n期望：\n{text}\n实际：\n{real}"));
            edits.push((line, text.lines().count(), real));
        }
    }
    drop(to);
    let _ = sh.wait();
    if std::env::var("BLESS").is_ok() && !edits.is_empty() {
        let mut l: Vec<&str> = s.lines().collect();
        for (at, n, real) in edits.iter().rev() { l.splice(*at..at + n, real.trim_end().lines()); }
        std::fs::write(path, l.join("\n") + "\n").unwrap();
        wrong.clear();
    }
}
#[test]
fn sessions_in_documents() {
    let _one = edit();
    let tmp = std::env::temp_dir().join(format!("heng-sessions-{}", std::process::id()));
    let bad: Vec<String> = std::thread::scope(|s| {
        let v: Vec<_> = documents().into_iter().enumerate().map(|(i, p)| { let dir = tmp.join(i.to_string()); s.spawn(move || { let mut w = vec![]; session(&p, &dir, &mut w); w }) }).collect();
        v.into_iter().flat_map(|h| h.join().unwrap()).collect()
    });
    let _ = std::fs::remove_dir_all(&tmp);
    assert!(bad.is_empty(), "{} 段会话不对：\n\n{}", bad.len(), bad.join("\n\n"));
}

/// 文档里的链接、图片和锚点都要指向真实存在的东西。`../../` 开头的是 GitHub 的页面，不检查
#[test]
fn links_in_documents() {
    // GitHub 给标题起的锚点：小写，空格换成 `-`，去掉标点
    let slug = |h: &str| h.trim().chars().filter_map(|c| match c { ' ' => Some('-'), '-' | '_' => Some(c), c if c.is_alphanumeric() => Some(c.to_ascii_lowercase()), _ => None }).collect::<String>();
    let anchors = |s: &str| {
        let mut code = false;
        s.lines().filter(|l| { if l.trim_start().starts_with("```") { code = !code; } !code && l.starts_with('#') }).map(|l| slug(&l.trim_start_matches('#').replace('`', ""))).collect::<Vec<_>>()
    };
    let mut bad = vec![];
    let mut files = documents();
    files.extend(["docs/6-library.md", "docs/zh-CN/6-library.md", "SECURITY.md", "CHANGELOG.md", "editors/vscode/README.md"].map(|f| root().join(f)));
    for f in &files {
        let s = std::fs::read_to_string(f).unwrap_or_else(|e| panic!("{}：{e}", f.display()));
        let mut code = false;
        for (n, l) in s.lines().enumerate() {
            if l.trim_start().starts_with("```") { code = !code; }
            if code || l.starts_with("    ") { continue; }
            for (open, close) in [("](", ')'), ("src=\"", '"'), ("srcset=\"", '"'), ("href=\"", '"')] {
                for (i, _) in l.match_indices(open) {
                    // 行内代码里的不是链接
                    if l[..i].matches('`').count() % 2 == 1 { continue; }
                    let to = l[i + open.len()..].split(close).next().unwrap();
                    if to.starts_with("http") || to.contains("../../") { continue; }
                    let (path, at) = to.split_once('#').map_or((to, None), |(p, a)| (p, Some(a)));
                    let target = if path.is_empty() { f.clone() } else { f.parent().unwrap().join(path) };
                    let ok = target.exists() && at.map_or(true, |a| anchors(&std::fs::read_to_string(&target).unwrap_or_default()).iter().any(|x| x == a));
                    if !ok { bad.push(format!("{}:{} → {to}", f.strip_prefix(root()).unwrap().display(), n + 1)); }
                }
            }
        }
    }
    assert!(bad.is_empty(), "{} 个链接无效：\n{}", bad.len(), bad.join("\n"));
}

/// 标准库参考由 `heng doc --markdown` 生成。改了标准库之后用 `BLESS=1 cargo test --test docs` 更新
#[test]
fn reference_is_current() {
    for (lang, name) in [("en", "docs/6-library.md"), ("zh", "docs/zh-CN/6-library.md")] {
        let o = heng().env("HENG_LANG", lang).args(["doc", "--markdown"]).current_dir(root()).output().unwrap();
        // 标题下面加上另一种语言的链接
        let other = if lang == "en" { "[简体中文](zh-CN/6-library.md)" } else { "[English](../6-library.md)" };
        let out = String::from_utf8_lossy(&o.stdout).replacen("\n\n", &format!("\n\n{other}\n\n"), 1);
        let file = root().join(name);
        if std::env::var("BLESS").is_ok() { std::fs::write(&file, &out).unwrap(); continue; }
        assert!(std::fs::read_to_string(&file).unwrap_or_default() == out, "{name} 已过时：请运行 BLESS=1 cargo test --test docs");
    }
}
fn chinese(s: &str) -> bool { s.chars().any(|c| matches!(c, '\u{3000}'..='\u{303f}' | '\u{4e00}'..='\u{9fff}' | '\u{ff00}'..='\u{ffef}')) }

/// 标准库的每一处 `##` 说明都有两种语言：先是英文，再从 `zh: ` 开头的一行起是中文
#[test]
fn library_in_two_languages() {
    let mut bad = vec![];
    for dir in ["std", "std/core"] {
        for e in std::fs::read_dir(root().join(dir)).unwrap() {
            let f = e.unwrap().path();
            if f.extension().map_or(true, |x| x != "heng") { continue; }
            let s = std::fs::read_to_string(&f).unwrap();
            let lines: Vec<&str> = s.lines().map(|l| l.trim()).collect();
            let mut i = 0;
            while i < lines.len() {
                let n = lines[i..].iter().take_while(|l| l.starts_with("##")).count();
                if n > 0 {
                    let doc = &lines[i..i + n];
                    let zh = doc.iter().position(|l| l.starts_with("## zh: ")).unwrap_or(n);
                    if zh == 0 || zh == n || doc[..zh].iter().any(|l| chinese(l)) { bad.push(format!("{}:{}  {}", short(&f), i + 1, doc[0])); }
                }
                i += n.max(1);
            }
        }
    }
    assert!(bad.is_empty(), "{} 处说明缺少一种语言：\n{}", bad.len(), bad.join("\n"));
}

/// 每一篇文档都有两种语言，标题和代码块的数目一样，英文的那篇里没有漏译的地方
#[test]
fn documents_in_two_languages() {
    let shape = |s: &str| {
        let mut code = false;
        let heads = s.lines().filter(|l| { if l.trim_start().starts_with("```") { code = !code; } !code && l.starts_with('#') }).count();
        (heads, fences(s).iter().map(|f| f.0.clone()).collect::<Vec<_>>())
    };
    let mut bad = vec![];
    for e in std::fs::read_dir(root().join("docs/zh-CN")).unwrap() {
        let zh = e.unwrap().path();
        let en = root().join("docs").join(zh.file_name().unwrap());
        let Ok(e) = std::fs::read_to_string(&en) else { bad.push(format!("缺少 {}", short(&en))); continue };
        let z = std::fs::read_to_string(&zh).unwrap();
        if shape(&e) != shape(&z) { bad.push(format!("{} 和中文版的标题或代码块对不上：{:?} {:?}", short(&en), shape(&e), shape(&z))); }
        for (n, l) in e.lines().enumerate() { if chinese(l) && !l.contains("衡") && !l.contains("简体中文") { bad.push(format!("{}:{} 没有翻译：{l}", short(&en), n + 1)); } }
    }
    assert!(bad.is_empty(), "{}", bad.join("\n"));
}

#[test]
fn doc_command() {
    let run = |a: &[&str]| { let o = heng().arg("doc").args(a).current_dir(std::env::temp_dir()).output().unwrap(); (o.status.success(), String::from_utf8_lossy(&o.stdout).into_owned() + &String::from_utf8_lossy(&o.stderr)) };
    assert!(run(&[]).1.contains("文件系统"));
    assert!(run(&["fs.read"]).1.starts_with("read(path: str) -> str!\n"));
    assert!(run(&["List.sort_by"]).1.contains("按键排序"));
    // 说明按用户的语言显示，另一种语言的不出现
    let o = heng().env("HENG_LANG", "en").args(["doc", "List.sort_by"]).current_dir(std::env::temp_dir()).output().unwrap();
    let en = String::from_utf8_lossy(&o.stdout).into_owned();
    assert!(en.contains("Sorts by a key") && !chinese(&en) && !en.contains("zh:"), "{en}");
    assert!(run(&["Regex"]).1.contains("find_all(self, s: str) -> ref(s) List[Match]"), "{}", run(&["Regex"]).1);
    let (ok, s) = run(&["Lisst"]);
    assert!(!ok && s.contains("是不是想查 `List`"), "{s}");
}
