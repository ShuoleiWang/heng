# 工具

[English](../4-tools.md)

所有工具都在一个 `heng` 命令里：编译、测试、格式化、文档、调试、包管理、语言服务器。它们用的是同一个编译器前端，所以编辑器里看到的报错和命令行完全一致。

本文的命令行会话由 `cargo test --test docs` 实际执行，输出都是真实的。

**目录**：[安装](#1-安装) · [运行、检查、构建](#2-运行检查构建) · [看见代价：heng cost](#3-看见代价heng-cost) · [测试](#4-测试) · [格式化与文档](#5-格式化与文档) · [调试器](#6-调试器) · [包管理器](#7-包管理器) · [编辑器](#8-编辑器) · [环境变量](#9-环境变量)

---

## 1. 安装

需要 Linux x86-64、Rust（构建编译器）和 clang 15 或更新版本（`heng` 用它生成机器码；装了 lld 会用它来链接，更快）。

```bash
cargo build --release
```

得到的 `target/release/heng` 是一个独立的文件，标准库和运行时都在里面，放进 `PATH` 就能用。编译器没有任何第三方依赖。

## 2. 运行、检查、构建

```janet file=stats.heng
struct Sample:
    name: str
    values: List[float]

fn average(xs: List[float]) -> float: xs.iter().sum() / xs.len()

fn main():
    let all = [Sample("甲", [1.0, 2.0, 4.5]), Sample("乙", [3.0, 5.0])]
    for s in all:
        let avg = average(s.values)
        print(f"{s.name}: {avg:.2f}")
```

```console
$ heng stats.heng
甲: 2.50
乙: 4.00
$ heng check stats.heng
没有错误
$ heng build --release stats.heng
已生成 stats
$ ./stats
甲: 2.50
乙: 4.00
```

* `heng run 文件` 编译并运行，`run` 可以省略；在包目录里直接 `heng run`。程序的参数写在文件名后面，或者 `--` 后面。
* 编译结果按内容缓存在 `~/.cache/heng`：代码没变时再次运行几乎没有等待。缓存超过 1 GB 会自动清理最久不用的。

三种构建方式的**语义完全相同**，溢出和越界在每一种里都会检查：

| 选项 | 优化 | 用途 |
|---|---|---|
| （不写） | 适度 | 平时运行：编译快，跑得也不慢 |
| `--release`，`-r` | 全力 | 正式发布、测性能 |
| `--debug`，`-g` | 不优化，带调试信息 | 给 gdb、lldb 等外部工具用；`heng debug` 会自动选它 |

`--native` 使用本机 CPU 的全部指令（得到的程序不一定能在别的机器上运行），`--emit-ir 文件` 输出 LLVM IR。

报错带有建议。写成 Python、C++、Rust 的样子时，会直接给出衡的写法，其中能自动改的可以一次改好：

```janet file=fixme.heng
def total(xs: List<int>) -> int:
    var sum = 0
    for x in xs: sum += x
    sum

let xs = [3, 1, 2]
if len(xs) > 2 && total(xs) != 0: print(xs.iter().map(x => x * 2))
```

```console
$ heng check fixme.heng
错误[E0125]: 衡没有 `def`
  --> fixme.heng:1:1
  |
1 | def total(xs: List<int>) -> int:
  | ^^^
  = 建议：写成 `fn`
错误[E0125]: 类型实参写在方括号里
  --> fixme.heng:1:19
  |
1 | def total(xs: List<int>) -> int:
  |                   ^
  = 建议：写成 `List[int]`
错误[E0230]: 找不到函数 `len`
  --> fixme.heng:7:4
  |
7 | if len(xs) > 2 && total(xs) != 0: print(xs.iter().map(x => x * 2))
  |    ^^^
  = 建议：衡里写成 `xs.len()`
错误[E0125]: 衡没有 `&&` 运算符
  --> fixme.heng:7:16
  |
7 | if len(xs) > 2 && total(xs) != 0: print(xs.iter().map(x => x * 2))
  |                ^^
  = 建议：写成 `and`
错误[E0305]: `MapIter[ListIter[int], int, int]` 是迭代器，里面的值还没有取出来
  --> fixme.heng:7:41
  |
7 | if len(xs) > 2 && total(xs) != 0: print(xs.iter().map(x => x * 2))
  |                                         ^^^^^^^^^^^^^^^^^^^^^^^^^
  = 建议：这是迭代器，先用 `.collect()` 收成列表
发现 5 个错误
$ heng check --fix -q fixme.heng
应用了 5 处修复
$ cat fixme.heng
fn total(xs: List[int]) -> int:
    var sum = 0
    for x in xs: sum += x
    sum

let xs = [3, 1, 2]
if xs.len() > 2 and total(xs) != 0: print(xs.iter().map(x => x * 2).collect())
```

`--fix` 只应用“只有一种合理改法”的修复。要不要复制、分配内存、改动函数签名，名字是不是拼错了，这些会列为建议，由人决定（编辑器里可以点选）。

`heng check --json` 把每条诊断写成一行 JSON，供其他工具使用。

## 3. 看见代价：heng cost

语言的承诺是"代价可见"。`heng cost` 列出每一处分配、深拷贝和间接调用：

```janet file=names.heng
fn initials(names: List[str]) -> str:
    var out = ""
    for n in names:
        let upper = n.copy().upper()
        out += upper[0..1]
    out
print(initials(["ada", "grace"]))
```

```console
$ heng cost names.heng
names.heng

  initials  复制 1 · 分配 2
     4     let upper = n.copy().upper()                           复制 str  分配 .upper()
     5     out += upper[0..1]                                     分配 .add_assign()

  （脚本）
     7 print(initials(["ada", "grace"]))                          见 initials()

合计：分配 2 处，深拷贝 1 处，间接调用 0 处
另有离开作用域时的释放 4 处、运行时检查 1 处，用 --all 列出
```

一眼就能看出第 4 行的 `n.copy()` 是多余的。`--why` 显示每处分配是经过哪些调用发生的，`--all` 连同离开作用域时的释放和运行时检查一起列出。

## 4. 测试

测试写在代码旁边，或者包的 `tests/` 目录里：

```janet file=parse.heng
fn parse_point(s: str) -> (int, int)!:
    let parts = s.split(",").collect()
    if parts.len() != 2: raise "应为 x,y"
    Ok((int.parse(parts[0])?, int.parse(parts[1])?))

test "正常":
    assert parse_point("1, 2")? == (1, 2)

test "缺一半":
    assert parse_point("1").is_err()

test "故意写错":
    assert parse_point("3,4")?.0 == 4
```

```console
$ heng test parse.heng
parse
  ✓ 正常
  ✓ 缺一半
  ✗ 故意写错  parse.heng:12:1
      panic: 断言失败：parse_point("3,4")?.0 == 4
        左边：3
        右边：4
        --> parse.heng:13:5
通过 2，失败 1 (0.28 s)
$ heng test parse.heng --filter 正常
parse
  ✓ 正常
通过 1，失败 0，跳过 2 (0.03 s)
```

每个测试是一个单独的进程，互不影响，并且同时运行。`--list` 只列出，`--json` 供编辑器使用，`--release` 用优化后的代码测试。

## 5. 格式化与文档

`heng fmt` 只有一种格式，没有选项；不带参数时格式化整个包，`heng fmt --check` 用在持续集成里。

`heng doc` 在终端里查标准库，也能查当前包自己的模块（写在 `##` 里的说明）：

```console
$ heng doc fs.read_lines
read_lines(path: str) -> List[str]!
    读取全部行，不含换行符
$ heng doc List.sort_by
List[T].sort_by[K: Ord](mut self, own key: fn(T) -> K)
    按键排序：`people.sort_by(p => p.age)`；降序可以写 `p => -p.age`
```

这样的说明可以写两种语言：以 `zh: ` 开头的一行起是中文，以 `en: ` 开头的一行起是英文，`heng doc` 和编辑器按用户的语言显示。完整的手册在[标准库参考](6-library.md)。

## 6. 调试器

`heng debug` 是自己实现的源码级调试器，直接使用 Linux 的 `ptrace` 和编译器写出的 DWARF 调试信息，不需要安装 gdb。它认识衡的类型：列表、映射、枚举、`T?` 都按源码里的样子显示。

```console
$ heng debug stats.heng
main  stats.heng:8
    5 │ fn average(xs: List[float]) -> float: xs.iter().sum() / xs.len()
    6 │ 
    7 │ fn main():
→   8 │     let all = [Sample("甲", [1.0, 2.0, 4.5]), Sample("乙", [3.0, 5.0])]
    9 │     for s in all:
   10 │         let avg = average(s.values)
   11 │         print(f"{s.name}: {avg:.2f}")
> b average
断点 1：stats.heng:5
> c
断点 1，average  stats.heng:5
    2 │     name: str
    3 │     values: List[float]
    4 │ 
→   5 │ fn average(xs: List[float]) -> float: xs.iter().sum() / xs.len()
    6 │ 
    7 │ fn main():
    8 │     let all = [Sample("甲", [1.0, 2.0, 4.5]), Sample("乙", [3.0, 5.0])]
> p xs
[1.0, 2.0, 4.5]
> p xs[2] * 2.0
9.0
> bt
→  0  average  stats.heng:5
   1  main  stats.heng:10
> up
main  stats.heng:10
    9 │     for s in all:
→  10 │         let avg = average(s.values)
   11 │         print(f"{s.name}: {avg:.2f}")
> p s.name
"甲"
> d
已删除全部断点
> b 11 if avg > 3.0
断点 2：stats.heng:11
> c
甲: 2.50
断点 2，main  stats.heng:11
    8 │     let all = [Sample("甲", [1.0, 2.0, 4.5]), Sample("乙", [3.0, 5.0])]
    9 │     for s in all:
   10 │         let avg = average(s.values)
→  11 │         print(f"{s.name}: {avg:.2f}")
> locals
  all = [Sample(name="甲", values=[1.0, 2.0, 4.5]), Sample(name="乙", values=[3.0, 5.0])]
  s = Sample(name="乙", values=[3.0, 5.0])
  avg = 4.0
> q
```

| 命令 | 作用 |
|---|---|
| `b 行号`、`b 文件:行号`、`b 函数名` | 断点；后面可以加 `if 条件` |
| `tb …` | 只停一次的断点 |
| `log 位置 文字 {表达式}` | 经过时输出一行，不停下 |
| `c` `n` `s` `finish` `until 位置` | 继续、下一行、进入、运行到返回、运行到指定位置 |
| `p 表达式` `t 表达式` `locals` | 值、类型、全部局部变量 |
| `set 位置 = 值` | 修改数字、`bool`、`char` |
| `bt` `up` `down` `frame n` | 调用栈；默认隐藏标准库内部的栈帧，`bt all` 全部显示 |
| `threads` `thread n` | 多线程 |
| `run` `q` | 重新开始、退出 |

直接按回车重复上一条命令。程序 panic 或收到致命信号时会停在出错的位置。`heng debug --test 名字` 调试某个测试，`--input 文件` 指定标准输入。

限制：只支持 Linux x86-64；表达式里可以取字段、下标、解引用、做算术和比较，不能调用程序里的函数；一个值被拿走之后，变量里仍会显示旧内容。

`--debug` 构建出的程序带有标准的 DWARF 信息，也可以用 gdb、lldb、valgrind、perf。

## 7. 包管理器

### 建一个库并发布

包仓库可以就是一个目录（共享磁盘、git 仓库都行），也可以是 `heng registry serve` 提供的 HTTP 服务：

```console
$ mkdir registry && export HENG_REGISTRY=$PWD/registry
$ heng new textkit --lib
  已创建 textkit
  cd textkit && heng test
$ cat textkit/src/lib.heng
## 两数之和
fn add(a: int, b: int) -> int: a + b

test "加法":
    assert add(1, 2) == 3
```

```toml file=textkit/heng.toml
[package]
name = "textkit"
version = "1.2.0"
description = "处理文字的小工具"
license = "MIT"
```

```janet file=textkit/src/lib.heng
## 首字母大写
fn title(s: str) -> str:
    var out = ""
    for w in s.words():
        if out != "": out += " "
        out += w[0..1].upper() + w[1..]
    out

test "首字母大写": assert title("hello heng") == "Hello Heng"
```

```console
$ cd textkit
$ heng test
textkit
  ✓ 首字母大写
通过 1，失败 0 (0.30 s)
$ heng publish
  检查 textkit 1.2.0
        102  heng.toml
        234  src/lib.heng
    sha256 1f59b2459ebbc9097041bafa7cf49e5fedfb94546ff3a9147e4590a3c1c30374
  已发布 textkit 1.2.0 → ~/registry
$ cd ..
```

发布后的版本不能修改，也不能删除；有问题时 `heng yank textkit@1.2.0` 让新的依赖不再选它，已经锁定的不受影响。

### 使用依赖

```console
$ heng new report
  已创建 report
  cd report && heng run
$ cd report
$ heng add textkit
  下载 textkit 1.2.0
  已添加 textkit 1.2.0
$ cat heng.toml
[package]
name = "report"
version = "0.1.0"
description = ""

[dependencies]
textkit = "1.2.0"
```

```janet file=report/src/main.heng
import textkit
fn main(): print(textkit.title("quarterly report"))
```

```console
$ heng run
Quarterly Report
$ heng tree
report 0.1.0
└─ textkit 1.2.0
$ heng tree --audit
report 0.1.0        2 行  只做计算
textkit 1.2.0       7 行  只做计算
$ cat heng.lock
# 由 heng 生成；应当提交到版本库，不要手工修改
version = 1
inputs = "fb3a2d3f2af2fa2650f8b5cad69b1a8b"

[[package]]
name = "textkit"
version = "1.2.0"
source = "registry"
sha256 = "1f59b2459ebbc9097041bafa7cf49e5fedfb94546ff3a9147e4590a3c1c30374"
```

其他来源：

```toml
[dependencies]
textkit = "1.2"                                               # 1.2.0 以上、2.0 以下
shared = { path = "../shared" }                               # 本机的目录
drawing = { git = "https://example.com/drawing.git", tag = "v3" }
old = { package = "textkit", version = "0.9" }                # 换个名字，两个大版本可以并存

[dev-dependencies]                                            # 只在测试和示例里使用
checker = "0.3"
```

### 取舍

* **选满足要求的最低版本**（和 Go 相同），不是最新的。不需要求解器，结果只取决于各个 `heng.toml`；升级永远是主动执行 `heng update`。
* **没有安装脚本**。装一个包只是下载源码，永远不会执行它的任何代码；下载的内容要和 `heng.lock` 里的 SHA-256 一致。
* **能力看得见**。`heng tree --audit` 列出每个依赖用到的危险能力：`unsafe`、C 函数、文件、网络、进程。一个"处理字符串"的库突然要联网，一眼就能看到。
* 0.x 的每个次版本互不兼容，1.0 起遵守语义化版本。

### 自己的包仓库

```bash
heng registry token ./packages 小明        # 生成一个发布令牌（只显示一次，仓库里只存它的摘要）
heng registry serve ./packages --address 0.0.0.0:7117
```

使用者设置 `HENG_REGISTRY=http://主机:7117`，发布者再设置 `HENG_TOKEN`。服务本身没有 TLS，对外开放时请放在反向代理后面。也可以写在 `heng.toml` 的 `[registry] url = "…"` 里，或 `~/.config/heng/config.toml`。

访问 `https://` 的包仓库需要系统里有 `curl`，git 依赖需要 `git`。

## 8. 编辑器

### VS Code

从 [Releases](../../../../releases/latest) 下载 `heng-lang.vsix` 并安装（命令面板 →“从 VSIX 安装……”），或者在 `editors/vscode` 里用 `npm ci && npm run package` 自己打包；再让 `heng` 在 `PATH` 里。功能：

* 边写边报错，和 `heng check` 相同，能一键修复；
* 补全（没有 import 的名字选中后自动加上）、悬停说明、参数提示；
* 跳到定义、类型、实现，查找引用，大纲，全工程搜索符号；可以直接跳进标准库源码；
* 跨文件改名，会产生冲突时说明原因并拒绝；
* 内嵌提示：推断出的类型、值在哪里被拿走；
* 保存时格式化，折叠，语义高亮；
* 代码上方的"运行""调试"按钮，测试面板，断点、条件断点、日志断点、监视、多线程调用栈。

### 其他编辑器

`heng lsp` 是标准的语言服务器，`heng dap` 是标准的调试适配器，都通过标准输入输出通信。例如 Neovim 0.11：

```lua
vim.filetype.add({ extension = { heng = "heng" } })
vim.lsp.config("heng", { cmd = { "heng", "lsp" }, filetypes = { "heng" }, root_markers = { "heng.toml" } })
vim.lsp.enable("heng")
```

Helix 的 `languages.toml`：

```toml
[language-server.heng]
command = "heng"
args = ["lsp"]

[[language]]
name = "heng"
scope = "source.heng"
file-types = ["heng"]
roots = ["heng.toml"]
language-servers = ["heng"]
indent = { tab-width = 4, unit = "    " }
```

（这两段配置按各自的文档编写，没有实际安装这两个编辑器验证。）

语言服务器每次修改后重新分析整个包，中小规模的包在毫秒级；没有做函数级的增量分析。

## 9. 环境变量

| 变量 | 作用 |
|---|---|
| `HENG_LANG` | 报错的语言：`zh` 或 `en`；不设置时按系统语言 |
| `HENG_CACHE` | 编译结果和依赖包的缓存目录，默认 `~/.cache/heng` |
| `HENG_CLANG` | 使用哪个 clang。默认是 `PATH` 里的 `clang`，它不存在或早于 15 时，用找得到的最新的 `clang-15`、`clang-16`…… |
| `HENG_REGISTRY` | 包仓库：目录或 `http(s)://` 地址 |
| `HENG_TOKEN` | 发布用的令牌 |
| `HENG_OFFLINE` | 设置后不访问网络 |
| `HENG_STD` | 使用这个目录里的标准库源码，而不是内置的（修改标准库时用） |
| `LIBRARY_PATH` | `@link` 的 C 库所在的目录 |
| `NO_COLOR` | 设置后不输出颜色 |
