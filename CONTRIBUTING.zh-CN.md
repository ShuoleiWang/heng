# 参与衡的开发

[English](CONTRIBUTING.md)

谢谢你愿意花时间。报告问题、改进文档、修一个报错的措辞，都很有用。Issue 和 PR 用中文或英文都可以。

## 准备

需要 Linux x86-64、[Rust](https://www.rust-lang.org/) 1.80 或更新版本、clang 15 或更新版本。

```bash
cargo build --release
```

```bash
cargo test
```

编译器没有第三方依赖，也请不要添加：需要的东西都自己写在仓库里。

## 从哪里改起

| 想改什么 | 去哪里 |
|---|---|
| 语法 | `src/lexer.rs`、`src/parser.rs` |
| 类型检查、报错和建议 | `src/sema/` |
| 借用检查 | `src/mir/borrowck.rs`、`src/mir/flow.rs` |
| 生成代码、调试信息 | `src/codegen/` |
| 标准库 | `std/`，用衡写 |
| 运行时 | `rt/rt.c` |
| 调试器 | `src/debug/` |
| 包管理器 | `src/pkg/` |
| 语言服务器 | `src/lsp/` |
| VS Code 扩展 | `editors/vscode/` |

[架构](docs/zh-CN/3-architecture.md)说明了各部分怎样配合。[目前的限制](README.zh-CN.md#目前的限制)里的每一条都可以认领，动手之前请先开一个 Issue 说说打算怎么做。

## 语言的改动

给语言加东西之前，先用[语言哲学](docs/zh-CN/1-design.md)里的两个问题检验：编译器自己能确定吗？运行时要花钱吗？能确定的不让人写，要花钱的必须看得见。请在 Issue 里写清楚它落在哪一格、付出了什么。

## 测试

改动要带测试。常用的几种都只需要加一个文件：

| 位置 | 内容 |
|---|---|
| `tests/run/名字.heng` 和 `.out` | 应当成功运行的程序和它的输出，三种构建方式的结果必须一致 |
| `tests/fail/名字.heng` | 应当被拒绝的程序，在出错的那一行写 `# error: E0402` |
| `tests/std/` | 标准库的单元测试 |
| `tests/debug/名字.cmd` | 调试器会话 |

修 bug 时，先写一个会失败的测试。

只跑一组，或者只跑名字里含有某个词的：

```bash
cargo test --test suite
```

```bash
ONLY=borrow cargo test --test suite
```

有意改变了报错或输出时，用 `BLESS=1` 更新期望的结果，然后**逐条看一遍**改动对不对：

```bash
BLESS=1 cargo test
```

改标准库时可以让 `HENG_STD` 指向 `std/`，不用重新构建编译器。用别的 clang 测试，设置 `HENG_CLANG=clang-15`。

文档里的代码块写作 `janet`：GitHub 还不认识衡，在它支持的语言里 Janet 的着色最接近。这些代码都会被测试运行。

## 提交

* 一个提交只做一件事，说明里写清楚**为什么**。
* `.heng` 文件用 `heng fmt` 格式化。
* 报错要让初学者看得懂：发生了什么、为什么、怎么改；中英两种文字都要写。

提出的贡献默认采用与本仓库相同的许可证。

## 发布（维护者）

1. 改 `Cargo.toml` 和 `editors/vscode/package.json` 里的版本号，在 `CHANGELOG.md` 里写上这个版本的说明，推送。
2. 等自动测试通过，在 **Actions → Release** 页面点 **Run workflow**。它会重新构建和测试，打上版本标签，并把安装包和扩展放到 Releases。
