# Contributing to Heng

[简体中文](CONTRIBUTING.zh-CN.md)

Thank you for taking the time. Reporting a problem, improving the documentation and rewording an error message all help. Issues and pull requests are welcome in English or Chinese.

## Getting ready

You need Linux x86-64, [Rust](https://www.rust-lang.org/) 1.80 or newer and clang 15 or newer.

```bash
cargo build --release
```

```bash
cargo test
```

The compiler has no third-party dependencies, and it should stay that way: whatever it needs is written in this repository.

## Where to start

| To change | Look in |
|---|---|
| Syntax | `src/lexer.rs`, `src/parser.rs` |
| Type checking, error messages and suggestions | `src/sema/` |
| Borrow checking | `src/mir/borrowck.rs`, `src/mir/flow.rs` |
| Code generation, debug information | `src/codegen/` |
| Standard library | `std/`, written in Heng |
| Runtime | `rt/rt.c` |
| Debugger | `src/debug/` |
| Package manager | `src/pkg/` |
| Language server | `src/lsp/` |
| VS Code extension | `editors/vscode/` |

[Architecture](docs/3-architecture.md) explains how the parts work together. Every item under [Current limits](README.md#current-limits) is up for grabs; please open an issue about your plan before you start.

Comments in the source code are in Chinese. Comments in English are fine too.

## Changes to the language

Before adding something to the language, hold it against the two questions Heng is built on: can the compiler tell by itself, and does it cost anything at run time? What the compiler can tell, nobody should have to write; what costs something must be visible. Please say in the issue which of the four boxes it falls into and what it costs.

## Tests

Changes come with tests. For the common kinds, one more file is enough:

| Where | What |
|---|---|
| `tests/run/name.heng` and `.out` | A program that must run, and its output. All three build modes must agree |
| `tests/fail/name.heng` | A program that must be rejected, with `# error: E0402` on the offending line |
| `tests/std/` | Unit tests of the standard library |
| `tests/debug/name.cmd` | A debugger session |

When you fix a bug, write the failing test first.

To run one group, or only the tests whose name contains a word:

```bash
cargo test --test suite
```

```bash
ONLY=borrow cargo test --test suite
```

When you change a message or an output on purpose, `BLESS=1` updates the expected results. **Read every change** before you commit it:

```bash
BLESS=1 cargo test
```

Point `HENG_STD` at `std/` to work on the standard library without rebuilding the compiler. Set `HENG_CLANG=clang-15` to test with another clang.

Code blocks in the documentation are marked `janet`: GitHub does not know Heng yet, and of the languages it knows, Janet's highlighting comes closest. The tests run all of that code.

## Commits

* One commit does one thing, and its message says **why**.
* Format `.heng` files with `heng fmt`.
* Error messages are for beginners: what happened, why, and how to fix it. They are written in both English and Chinese; if you only know one of them, say so in the pull request.

Contributions are accepted under the license of this repository.

## Releasing (maintainers)

1. Change the version in `Cargo.toml` and `editors/vscode/package.json`, describe the version in `CHANGELOG.md`, and push.
2. When the tests have passed, press **Run workflow** under **Actions → Release**. It builds and tests once more, tags the version, and uploads the package and the extension to Releases.
