//! 包管理器测试：每个用例都在自己的临时目录和自己的缓存里进行。
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};

struct Lab { dir: PathBuf, registry: String, token: String }
struct Out { ok: bool, out: String, err: String }
impl Lab {
    fn new(name: &str) -> Lab {
        let dir = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join(format!("pkg-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("reg")).unwrap();
        let registry = dir.join("reg").to_string_lossy().into_owned();
        Lab { dir, registry, token: String::new() }
    }
    fn cmd(&self, at: &str, args: &[&str]) -> Command {
        let root = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
        let mut c = Command::new(env!("CARGO_BIN_EXE_heng"));
        c.args(args).current_dir(self.dir.join(at)).stdin(Stdio::null()).env("HENG_LANG", "zh").env("HENG_STD", root.join("std")).env("HENG_REGISTRY", &self.registry).env("HENG_CACHE", self.dir.join("cache")).env("HENG_TOKEN", &self.token).env("XDG_CONFIG_HOME", self.dir.join("config"));
        c
    }
    fn run(&self, at: &str, args: &[&str]) -> Out { let o = self.cmd(at, args).output().unwrap(); Out { ok: o.status.success(), out: String::from_utf8_lossy(&o.stdout).into_owned(), err: String::from_utf8_lossy(&o.stderr).into_owned() } }
    #[track_caller]
    fn ok(&self, at: &str, args: &[&str]) -> String { let r = self.run(at, args); assert!(r.ok, "heng {args:?} 失败\n{}{}", r.out, r.err); r.out }
    #[track_caller]
    fn bad(&self, at: &str, args: &[&str], want: &str) { let r = self.run(at, args); assert!(!r.ok, "heng {args:?} 应当失败\n{}{}", r.out, r.err); assert!(r.err.contains(want), "错误信息里应有 {want:?}\n{}", r.err); }
    fn write(&self, p: &str, s: &str) { let p = self.dir.join(p); std::fs::create_dir_all(p.parent().unwrap()).unwrap(); std::fs::write(p, s).unwrap(); }
    fn read(&self, p: &str) -> String { std::fs::read_to_string(self.dir.join(p)).unwrap() }
    /// 建一个库并发布；deps 是 heng.toml 里 [dependencies] 的内容
    #[track_caller]
    fn lib(&self, name: &str, version: &str, deps: &str, code: &str) {
        self.write(&format!("src-{name}/heng.toml"), &format!("[package]\nname = \"{name}\"\nversion = \"{version}\"\ndescription = \"测试用的 {name}\"\nlicense = \"MIT\"\n\n[dependencies]\n{deps}"));
        self.write(&format!("src-{name}/src/lib.heng"), code);
        self.ok(&format!("src-{name}"), &["publish"]);
    }
    fn app(&self, name: &str, deps: &str, code: &str) {
        self.write(&format!("{name}/heng.toml"), &format!("[package]\nname = \"{name}\"\n\n[dependencies]\n{deps}"));
        self.write(&format!("{name}/src/main.heng"), code);
    }
}
impl Drop for Lab { fn drop(&mut self) { if !std::thread::panicking() { let _ = std::fs::remove_dir_all(&self.dir); } } }

#[test]
fn create_and_layout() {
    let l = Lab::new("new");
    l.ok(".", &["new", "hello"]);
    assert_eq!(l.ok("hello", &["run"]), "你好，世界\n");
    l.bad(".", &["new", "hello"], "不是空的");
    l.bad(".", &["new", "Bad-Name!"], "不能用作包名");
    l.bad(".", &["new", "match"], "保留名字");
    l.ok(".", &["new", "tool", "--lib"]);
    assert!(l.run("tool", &["test"]).err.contains("通过 1"));
    // 程序和库可以在同一个包里；tests/ 用包名引用自己的库
    l.write("tool/src/main.heng", "import tool\nimport helper\nfn main(): print(tool.add(1, helper.two()))\n");
    l.write("tool/src/helper.heng", "fn two() -> int: 2\ntest \"没有被 import 的模块也会测试\": assert two() == 2\n");
    l.write("tool/tests/api.heng", "import tool\nfrom tool import add\nfrom tool.helper import two\ntest \"从外面使用\":\n    assert add(two(), 3) == 5 and tool.add(1, 1) == 2\n");
    assert_eq!(l.ok("tool", &["run"]), "3\n");
    let r = l.run("tool", &["test"]);
    assert!(r.ok && r.err.contains("通过 3"), "{}", r.err);
    l.ok("tool", &["build"]);
    assert!(l.dir.join("tool/target/debug/tool").exists());
    // 清单写错时指出行号
    l.write("tool/heng.toml", "[package]\nname = \"tool\"\nverson = \"1\"\n");
    l.bad("tool", &["check"], "heng.toml:3: 未知的键 `verson`；是不是想写 `version`");
}

#[test]
fn minimal_version_selection() {
    let l = Lab::new("mvs");
    for v in ["1.0.0", "1.1.0", "1.2.0", "1.3.0"] { l.lib("base", v, "", &format!("fn version() -> str: \"{v}\"\n")); }
    l.lib("base", "2.0.0", "", "fn version() -> str: \"2.0.0\"\nfn extra() -> int: 2\n");
    l.lib("left", "1.0.0", "base = \"1.1\"\n", "import base\nfn show() -> str: f\"left+{base.version()}\"\n");
    l.lib("right", "1.0.0", "base = \"1.2.0\"\n", "import base\nfn show() -> str: f\"right+{base.version()}\"\n");
    l.app("app", "left = \"1.0\"\nright = \"1.0\"\nbase = \"1.0\"\nnewer = { package = \"base\", version = \"2.0\" }\n", "import left\nimport right\nimport base\nimport newer\nfn main(): print(left.show(), right.show(), base.version(), newer.version(), newer.extra())\n");
    // 同一族取要求中的最大值（1.2.0），而不是最新的 1.3.0；不兼容的大版本可以并存
    assert_eq!(l.ok("app", &["run"]), "left+1.2.0 right+1.2.0 1.2.0 2.0.0 2\n");
    let lock = l.read("app/heng.lock");
    assert!(lock.contains("version = \"1.2.0\"") && lock.contains("version = \"2.0.0\"") && !lock.contains("1.3.0") && !lock.contains("1.1.0"), "{lock}");
    let tree = l.ok("app", &["tree"]);
    assert!(tree.contains("newer = base 2.0.0") && tree.contains("│  └─ base 1.2.0"), "{tree}");
    // 有了锁文件和缓存，不需要包仓库也能构建
    std::fs::rename(l.dir.join("reg"), l.dir.join("gone")).unwrap();
    assert_eq!(l.ok("app", &["run"]), "left+1.2.0 right+1.2.0 1.2.0 2.0.0 2\n");
    std::fs::rename(l.dir.join("gone"), l.dir.join("reg")).unwrap();
    // update 改的是 heng.toml
    let r = l.run("app", &["update"]);
    assert!(r.err.contains("base 1.0.0 → 1.3.0") && r.err.contains("不兼容的新版本 2.0.0"), "{}", r.err);
    assert!(l.read("app/heng.toml").contains("base = \"1.3.0\""));
    assert_eq!(l.ok("app", &["run"]), "left+1.3.0 right+1.3.0 1.3.0 2.0.0 2\n");
    // 撤回的版本不再被新的依赖选中
    l.ok(".", &["yank", "base@1.3.0"]);
    l.ok(".", &["new", "fresh"]);
    l.ok("fresh", &["add", "base@1.0"]);
    l.ok("fresh", &["update"]);
    assert!(l.read("fresh/heng.toml").contains("base = \"1.2.0\""), "{}", l.read("fresh/heng.toml"));
    l.bad("fresh", &["add", "base@1.9"], "没有与 1.9.0 兼容的版本");
    assert!(l.read("fresh/heng.toml").contains("base = \"1.2.0\""), "失败时应恢复原样");
    l.bad("fresh", &["add", "nothing"], "没有叫 `nothing` 的包");
    l.ok("fresh", &["remove", "base"]);
    assert!(!l.read("fresh/heng.toml").contains("base") && !l.dir.join("fresh/heng.lock").exists());
}

#[test]
fn integrity() {
    let l = Lab::new("integrity");
    l.lib("dep", "1.0.0", "", "fn f() -> int: 1\n");
    l.app("app", "dep = \"1.0\"\n", "import dep\nfn main(): print(dep.f())\n");
    assert_eq!(l.ok("app", &["run"]), "1\n");
    // 已发布的版本不能重新发布
    l.bad("src-dep", &["publish"], "已经发布过");
    // 归档被改动：校验和不符
    let tar = l.dir.join("reg/packages/dep-1.0.0.tar");
    let mut b = std::fs::read(&tar).unwrap();
    let at = b.windows(6).position(|w| w == b"int: 1").unwrap() + 5;
    b[at] = b'9';
    std::fs::write(&tar, &b).unwrap();
    std::fs::remove_dir_all(l.dir.join("cache")).unwrap();
    l.bad("app", &["run"], "与校验和不符");
    // 连索引一起改：与锁文件不符
    let idx = l.read("reg/index/dep.json");
    let old = idx.split("\"sha256\": \"").nth(1).unwrap()[..64].to_string();
    l.write("reg/index/dep.json", &idx.replace(&old, &"0".repeat(64)));
    l.write("app/heng.toml", &l.read("app/heng.toml").replace("dep = \"1.0\"", "dep = \"1\""));
    l.bad("app", &["run"], "与校验和不符");
    // 归档里不允许有会逃出目录的路径
    l.bad("src-dep", &["publish"], "已经发布过");
}

#[test]
fn local_dependencies() {
    let l = Lab::new("local");
    l.write("shared/heng.toml", "[package]\nname = \"shared\"\nversion = \"0.3.1\"\n");
    l.write("shared/src/lib.heng", "from inner import deep\nfn f() -> int: deep() + 1\n");
    l.write("shared/src/inner.heng", "fn deep() -> int: 41\n");
    l.app("app", "shared = { path = \"../shared\" }\n\n[dev-dependencies]\nchecks = { path = \"../checks\" }\n", "import shared\nfrom shared.inner import deep\nfn main(): print(shared.f(), deep())\n");
    l.write("checks/heng.toml", "[package]\nname = \"checks\"\n[dependencies]\nshared = { path = \"../shared\" }\n");
    l.write("checks/src/lib.heng", "import shared\nfn same() -> bool: shared.f() == 42\n");
    l.write("app/tests/t.heng", "import checks\ntest \"开发依赖\": assert checks.same()\n");
    assert_eq!(l.ok("app", &["run"]), "42 41\n");
    assert!(l.run("app", &["test"]).err.contains("通过 1"));
    // src/ 里不能用开发依赖
    l.write("app/src/main.heng", "import checks\nfn main(): print(checks.same())\n");
    l.bad("app", &["check"], "找不到模块 `checks`");
    // 循环依赖
    l.write("shared/heng.toml", "[package]\nname = \"shared\"\n[dependencies]\nchecks = { path = \"../checks\" }\n");
    l.bad("app", &["check"], "循环依赖");
    // 名字对不上
    l.write("shared/heng.toml", "[package]\nname = \"other\"\n");
    l.bad("app", &["check"], "那里的包叫 `other`");
}

#[test]
fn git_dependency() {
    let l = Lab::new("git");
    let git = |args: &[&str]| { let o = Command::new("git").arg("-C").arg(l.dir.join("repo")).args(["-c", "user.name=t", "-c", "user.email=t@example.com"]).args(args).output().unwrap(); assert!(o.status.success(), "{}", String::from_utf8_lossy(&o.stderr)); String::from_utf8_lossy(&o.stdout).trim().to_string() };
    l.write("repo/pkg/heng.toml", "[package]\nname = \"gg\"\nversion = \"1.0.0\"\n");
    l.write("repo/pkg/src/lib.heng", "fn v() -> int: 1\n");
    git(&["init", "--quiet", "-b", "main"]);
    git(&["add", "."]);
    git(&["commit", "--quiet", "-m", "one"]);
    git(&["tag", "v1"]);
    let first = git(&["rev-parse", "HEAD"]);
    l.app("app", "", "import gg\nfn main(): print(gg.v())\n");
    let url = l.dir.join("repo").to_string_lossy().into_owned();
    l.ok("app", &["add", "gg", "--git", &url, "--branch", "main", "--dir", "pkg"]);
    assert_eq!(l.ok("app", &["run"]), "1\n");
    assert!(l.read("app/heng.lock").contains(&first));
    // 分支前进了，锁文件仍指向原来的提交，直到 update
    l.write("repo/pkg/src/lib.heng", "fn v() -> int: 2\n");
    git(&["commit", "--quiet", "-am", "two"]);
    assert_eq!(l.ok("app", &["run"]), "1\n");
    l.ok("app", &["update"]);
    assert_eq!(l.ok("app", &["run"]), "2\n");
    l.ok("app", &["add", "gg", "--git", &url, "--tag", "v1", "--dir", "pkg"]);
    assert_eq!(l.ok("app", &["run"]), "1\n");
    l.bad("app", &["add", "gg", "--git", &url, "--tag", "v9", "--dir", "pkg"], "没有 tag `v9`");
}

struct Server(Child);
impl Drop for Server { fn drop(&mut self) { let _ = self.0.kill(); let _ = self.0.wait(); } }
#[test]
fn http_registry() {
    use std::io::{BufRead, BufReader, Read, Write};
    let mut l = Lab::new("http");
    let alice = l.ok(".", &["registry", "token", "reg", "alice"]).trim().to_string();
    let bob = l.ok(".", &["registry", "token", "reg", "bob"]).trim().to_string();
    assert!(!l.read("reg/tokens").contains(&alice), "仓库里不能保存令牌原文");
    let mut c = l.cmd(".", &["registry", "serve", "reg", "--address", "127.0.0.1:0"]).stdout(Stdio::piped()).spawn().unwrap();
    let mut line = String::new();
    BufReader::new(c.stdout.take().unwrap()).read_line(&mut line).unwrap();
    let _s = Server(c);
    let addr = line.trim().rsplit("http://").next().unwrap().to_string();
    l.registry = format!("http://{addr}");
    l.write("a/heng.toml", "[package]\nname = \"web\"\nversion = \"0.2.0\"\ndescription = \"网页\"\nlicense = \"MIT\"\n");
    l.write("a/src/lib.heng", "import std.fs\nfn f() -> int: 7\nfn g(p: str) -> str!: fs.read(p)\n");
    l.bad("a", &["publish"], "HENG_TOKEN");
    l.token = "wrong".into();
    l.bad("a", &["publish"], "令牌不对");
    l.token = alice;
    l.ok("a", &["publish"]);
    l.bad("a", &["publish"], "已经发布过");
    assert!(l.ok(".", &["search", "网"]).contains("web 0.2.0  网页"));
    // 名字属于第一位发布者
    l.write("a/heng.toml", &l.read("a/heng.toml").replace("0.2.0", "0.2.1"));
    l.token = bob;
    l.bad("a", &["publish"], "属于另一位发布者");
    l.bad(".", &["yank", "web@0.2.0"], "属于另一位发布者");
    // 使用
    l.ok(".", &["new", "app"]);
    l.ok("app", &["add", "web"]);
    l.write("app/src/main.heng", "import web\nfn main(): print(web.f())\n");
    assert_eq!(l.ok("app", &["run"]), "7\n");
    let a = l.ok("app", &["tree", "--audit"]);
    assert!(a.contains("只做计算") && a.contains("std: fs"), "{a}");
    // 不能借路径读到仓库之外
    for p in ["/index/../tokens", "/packages/..%2ftokens", "/tokens", "/index/.hidden"] {
        let mut s = std::net::TcpStream::connect(&addr).unwrap();
        write!(s, "GET {p} HTTP/1.1\r\nHost: x\r\n\r\n").unwrap();
        let mut r = String::new();
        s.read_to_string(&mut r).unwrap();
        assert!(r.starts_with("HTTP/1.1 404"), "{p}: {r}");
    }
}

#[test]
fn publish_checks() {
    let l = Lab::new("publish");
    l.write("p/heng.toml", "[package]\nname = \"p\"\n");
    l.write("p/src/main.heng", "fn main(): pass\n");
    l.bad("p", &["publish"], "只有库才能发布");
    l.write("p/src/lib.heng", "fn f() -> int: \"x\"\n");
    l.bad("p", &["publish"], "description、license");
    l.write("p/heng.toml", "[package]\nname = \"p\"\ndescription = \"d\"\nlicense = \"MIT\"\n[dependencies]\nq = { path = \"../q\" }\n");
    l.write("q/heng.toml", "[package]\nname = \"q\"\nversion = \"0.1.0\"\ndescription = \"q\"\nlicense = \"MIT\"\n");
    l.write("q/src/lib.heng", "fn g() -> int: 5\n");
    l.bad("p", &["publish"], "需要写明 `version`");
    l.write("p/heng.toml", &l.read("p/heng.toml").replace("path = \"../q\"", "path = \"../q\", version = \"0.1\""));
    l.bad("p", &["publish"], "没有叫 `q` 的包");
    l.ok("q", &["publish"]);
    // 编译不过的包不能发布
    l.bad("p", &["publish"], "E0308");
    l.write("p/src/lib.heng", "import q\nfn f() -> int: q.g()\n");
    l.ok("p", &["publish", "--dry-run"]);
    assert!(!Path::new(&l.dir.join("reg/index/p.json")).exists());
    l.ok("p", &["publish"]);
    // 本机路径不会带进发布的包里
    l.app("app", "p = \"0.1\"\n", "import p\nfn main(): print(p.f())\n");
    std::fs::remove_dir_all(l.dir.join("q")).unwrap();
    assert_eq!(l.ok("app", &["run"]), "5\n");
}
