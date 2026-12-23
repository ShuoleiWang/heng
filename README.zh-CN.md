<div align="center">

<p><img src="docs/images/banner-zh.png" width="100%" alt="衡 Heng：代价可见，仪式隐形的编程语言。静态类型，编译到机器码；没有垃圾回收，也不写生命周期"></p>

[English](README.md) · **简体中文**

[![测试](../../actions/workflows/ci.yml/badge.svg)](../../actions/workflows/ci.yml)
[![平台](https://img.shields.io/badge/%E5%B9%B3%E5%8F%B0-Linux%20x86--64-17130f)](#目前的限制)
[![第三方依赖](https://img.shields.io/badge/%E7%AC%AC%E4%B8%89%E6%96%B9%E4%BE%9D%E8%B5%96-0-d2351d)](Cargo.toml)
[![许可证](https://img.shields.io/badge/%E8%AE%B8%E5%8F%AF%E8%AF%81-MIT-f3b72f)](LICENSE)

[开始](#开始) · [语言哲学](docs/zh-CN/1-design.md) · [学语言](docs/zh-CN/2-language.md) · [性能](#性能) · [工具](#工具) · [参与](CONTRIBUTING.zh-CN.md)

</div>

衡是一门静态类型、编译到机器码的语言：写起来接近 Python，资源管理来自 Rust 的所有权，速度和 C++ 在同一档。没有垃圾回收，没有生命周期标注，没有头文件；下标越界和整数溢出始终检查。

编译器、标准库、调试器、包管理器和编辑器支持都在这个仓库里。

<p><img src="docs/images/demo-zh.gif" width="100%" alt="终端演示：把一段 Python 贴进 .heng 文件，用 heng check --fix 一次改好 13 处并运行；heng check 拦住对正在借用的数据的修改；heng cost 列出每一处分配和复制"></p>

## 看一段代码

```janet
struct Account:
    owner: str
    balance: int = 0

    fn deposit(mut self, amount: int):                  # mut：会修改
        self.balance += amount

    fn withdraw(mut self, amount: int) -> ()!:          # !：可能失败
        if amount > self.balance: raise f"{self.owner}的余额不足，只有 {self.balance}"
        self.balance -= amount

fn transfer(mut src: Account, mut dst: Account, amount: int) -> ()!:
    src.withdraw(amount)?                               # ?：失败就交给调用者
    dst.deposit(amount)

fn richest(all: List[Account]) -> ref Account?:         # ref：返回借用，没有复制
    all.iter().max_by(a => a.balance)

fn main() -> ()!:
    var a = Account("小明", 100)
    var b = Account("小红")
    transfer(mut a, mut b, 70)?                         # 谁会被修改，在调用处就看得见
    if let Err(e) = transfer(mut a, mut b, 70): print("转账失败：", e)

    let all = [a, b]                                    # 移动：没有复制，也没有引用计数
    if let Some(x) = richest(all): print(f"最多的是{x.owner}，有 {x.balance}")
```
```text
转账失败： 小明的余额不足，只有 30
最多的是小红，有 70
```

## 怎么取舍

Python 的易用、Rust 的资源管理、C++ 的性能，冲突的时候听谁的？

先把长处和偶然的包袱分开：Python 的易用不等于动态类型，Rust 的安全不等于满屏的生命周期，C++ 的快不等于未定义行为。丢掉包袱之后仍然冲突的地方，只问两个问题：**编译器自己能确定吗？运行时要花钱吗？** 每个语言特性都落进四格中的一格：

<p><picture>
  <source media="(prefers-color-scheme: dark)" srcset="docs/images/board-zh-dark.png">
  <img src="docs/images/board-zh.png" width="100%" alt="四格图。编译器能确定、运行时不花钱的：隐形，例如借用参数、释放资源、移动、类型推断。编译器能确定、运行时要花钱的：写一个词，例如 .copy()、Box、Shared、dyn。编译器不能确定、运行时不花钱的：在边界上说一次，例如 mut、-> ref(a, b) str、参数类型。编译器不能确定、运行时要花钱的：必须处理，例如 T! 和 ?、T? 和 ??、unsafe:">
</picture></p>

两个问题都答不了的，按“安全 > 可读 > 性能可预测 > 性能峰值 > 简短”排序。例如检查溢出会损失一点峰值性能，但它换来安全，所以始终打开；想要环绕运算，就写出 `+%`。

资源管理只有三个约定，在参数、循环、匹配、闭包里含义都一样：

| | 什么都不写 | `mut` | `own` |
|---|---|---|---|
| **意思** | 借来看 | 借来改，期间只有你能用 | 归你，原来的名字失效 |
| **参数** | `fn total(xs: List[int])` | `fn grow(mut xs: List[int])` | `fn keep(own xs: List[int])` |
| **循环** | `for p in ps:` | `for p in mut ps:` | `for p in own ps:` |
| **匹配** | `match shape:` | `match mut shape:` | `match own shape:` |

完整的推导、逐项取舍表和做完之后的回顾，见[语言哲学](docs/zh-CN/1-design.md)。

## 性能

<p><img src="docs/images/speed-zh.png" width="100%" alt="八个程序里 C++ 和 Rust 的用时与衡之比。行星模拟 1.12 和 0.84，谱范数 0.88 和 0.88，排列 1.05 和 0.98，素数筛 0.86 和 1.03，矩阵乘法 1.02 和 0.98，二叉树 1.28 和 1.02，词频 1.24 和 0.95，排序 1.02 和 0.50。越界和溢出检查全部去掉平均只快 5%；同样的算法比 Python 3.13 快 5 到 67 倍"></p>

<details>
<summary>具体的时间</summary>

取 20 轮里最快的一次。括号里是用时与衡的比，大于 1 表示比衡慢：

| 程序 | 衡 | C++ | Rust | 比 Python 快 |
|---|---|---|---|---|
| 行星模拟：浮点、结构体 | 0.193 s | 0.216 s（1.12×） | 0.163 s（0.84×） | 67 倍 |
| 谱范数：嵌套循环、整除 | 0.210 s | 0.184 s（0.88×） | 0.184 s（0.88×） | 64 倍 |
| 排列：小数组下标 | 0.192 s | 0.202 s（1.05×） | 0.189 s（0.98×） | 20 倍 |
| 素数筛：大数组跳跃写入 | 0.350 s | 0.300 s（0.86×） | 0.361 s（1.03×） | 26 倍 |
| 矩阵乘法：可向量化的循环 | 0.127 s | 0.129 s（1.02×） | 0.125 s（0.98×） | 56 倍 |
| 二叉树：大量小对象 | 0.622 s | 0.797 s（1.28×） | 0.635 s（1.02×） | 12 倍 |
| 词频：切分文本、哈希表 | 0.207 s | 0.256 s（1.24×） | 0.196 s（0.95×） | 5 倍 |
| 排序：整数与结构体 | 0.928 s | 0.942 s（1.02×） | 0.465 s（0.50×） | 11 倍 |

解析并重新写出一个 24 MB 的 JSON 文件，只比 Python 快 2 倍：Python 的 `json` 模块核心是 C 写的。

</details>

测量方法、内存、编译时间和慢在哪里，见[性能报告](docs/zh-CN/5-performance.md)。

## 工具

都在一个可执行文件 `heng` 里：

| 命令 | 做什么 |
|---|---|
| `heng run`、`build`、`check` | 编译、运行、检查。报错说明原因并给出改法，只有一种改法的用 `check --fix` 自动改好 |
| `heng cost` | 列出每一处内存分配、复制和动态分发 |
| `heng test` | 运行 `test` 块，比较失败时打印两边的值 |
| `heng debug` | 断点、单步、调用栈、条件断点、监视点、线程，变量按类型显示 |
| `heng new`、`add`、`publish` | 包管理：语义化版本、锁文件、校验和；依赖来自本地、git 或包仓库；安装时不执行任何脚本 |
| `heng fmt`、`doc` | 格式化、查文档和生成文档 |
| `heng lsp`、`dap` | 供编辑器使用的语言服务器和调试适配器 |

[标准库](docs/zh-CN/6-library.md)用衡自己写成：文本、容器、迭代器、文件、进程、网络、HTTP、JSON、正则、时间、随机数、线程、命令行参数……

[VS Code 扩展](editors/vscode)有补全、跳转、改名、内嵌提示、快速修复、运行、调试和测试：

<p><img src="docs/images/ide-debug-zh.png" width="100%" alt="VS Code 停在一个断点上：左边是按类型展开的变量，中间是代码和内嵌的类型提示，下面的控制台里对表达式求值"></p>

## 开始

需要 Linux x86-64 和 clang 15 或更新版本。Ubuntu 24.04、Debian 13 及以后：`sudo apt install clang`；更早的 Ubuntu、Debian：`sudo apt install clang-15`；Fedora：`sudo dnf install clang`；Arch：`sudo pacman -S clang`。

**从源码构建**，需要 [Rust](https://www.rust-lang.org/) 1.80 或更新版本。得到的是一个独立的文件，标准库和运行时都在里面：

```bash
git clone https://github.com/ShuoleiWang/heng && cd heng && cargo build --release
```

```bash
export PATH="$PWD/target/release:$PATH"
```

```bash
heng run examples/zh-CN/01_hello.heng
```

**现成的安装包**从第一次发布起会放在 [Releases](../../releases) 页面：解压 `heng-linux-x86_64.tar.gz`，把里面的 `heng` 放进 `PATH`，不挑发行版。

**建一个自己的工程**：

```bash
heng new hello && cd hello && heng run
```

* **会 Python**：把代码贴进 `.heng` 文件，运行 `heng check --fix 文件`，能确定的写法会自动改好，其余的有说明。
* **VS Code**：在 [`editors/vscode`](editors/vscode) 里运行 `npm ci && npm run package`（发布之后 Releases 里有打包好的 `heng-lang.vsix`），命令面板 →“从 VSIX 安装……”。
* [`examples/zh-CN/`](examples/zh-CN) 里的程序从易到难，都可以直接运行。

## 文档

| 文档 | 内容 |
|---|---|
| [语言哲学](docs/zh-CN/1-design.md) | 三门语言各取什么、丢什么，逐项取舍表，做完之后的回顾 |
| [语言说明](docs/zh-CN/2-language.md) | 从头到尾学一遍语言；有 Python、Rust、C++ 经验的人可以直接看对照表 |
| [架构](docs/zh-CN/3-architecture.md) | 编译器怎么工作，尤其是借用检查；从哪里改起 |
| [工具](docs/zh-CN/4-tools.md) | 命令行、代价报告、测试、包管理器、调试器、编辑器 |
| [性能报告](docs/zh-CN/5-performance.md) | 与 C++、Rust、Python 的对比，安全检查的代价，慢在哪里 |
| [标准库参考](docs/zh-CN/6-library.md) | 全部公开的类型和函数，由 `heng doc` 生成 |

文档里的代码和命令行会话都由测试运行，输出与文中逐字对照。

## 目前的限制

* 只支持 Linux x86-64，编译时需要 clang。
* 没有异步、宏、固定长度数组、可变切片；C 互操作不支持按值传结构体、可变参数和回调。
* 借用检查只看函数签名，会拒绝少数其实安全的程序，这时要改用下标或多写一个 `.copy()`。它的正确性靠随机测试和反例检验，没有形式化的证明。
* 排序比 Rust 慢一倍。
* HTTP 模块没有 TLS；包管理器访问 https 仓库时借助系统里的 `curl`，git 依赖需要 `git`。
* 调试器里的表达式不能调用程序中的函数，只能给数字、`bool`、`char` 赋值。
* 语言服务器每次修改都会重新分析整个包，很大的单个包会变慢。
* 源码里的注释是中文的。编译器的消息和标准库的说明有中英两种，用环境变量 `HENG_LANG=en` 或 `zh` 选择。

## 参与

想动手改，从[参与指南](CONTRIBUTING.zh-CN.md)开始：怎么构建、怎么测试、改哪个目录。报告问题请到 [Issues](../../issues)；安全问题请按[安全说明](SECURITY.md)私下报告。

```text
src/            编译器、包管理器、调试器、语言服务器（Rust，约 2.1 万行）
std/            标准库（衡，约 7200 行）
rt/rt.c         运行时：启动、输出缓冲、线程和系统调用的包装
editors/vscode/ VS Code 扩展
examples/       示例程序和一个完整的工程
bench/          性能对比：同样的算法写成衡、C++、Rust、Python
tests/          测试
scripts/        打包
docs/           文档
```

## 许可证

[MIT](LICENSE)。
