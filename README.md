<div align="center">

<p><img src="docs/images/banner-en.png" width="100%" alt="Heng 衡: a programming language with visible costs and invisible ceremony. Statically typed, compiled to machine code, no garbage collector, no lifetime annotations"></p>

**English** · [简体中文](README.zh-CN.md)

[![tests](../../actions/workflows/ci.yml/badge.svg)](../../actions/workflows/ci.yml)
[![platform](https://img.shields.io/badge/platform-Linux%20x86--64-17130f)](#current-limits)
[![third-party dependencies](https://img.shields.io/badge/third--party%20dependencies-0-d2351d)](Cargo.toml)
[![license](https://img.shields.io/badge/license-MIT-f3b72f)](LICENSE)

[Get started](#get-started) · [Design](#how-the-trade-offs-are-made) · [Performance](#performance) · [Tools](#tools) · [Current limits](#current-limits)

</div>

Heng (衡, *to weigh*) is a statically typed language that compiles to machine code. It reads much like Python, manages resources through ownership like Rust, and runs in the same league as C++. There is no garbage collector, there are no lifetime annotations and no header files, and array bounds and integer overflow are always checked.

The compiler, standard library, debugger, package manager and editor support all live in this repository.

<p><img src="docs/images/demo-en.gif" width="100%" alt="Terminal demo: Python code is pasted into a .heng file, heng check --fix corrects 13 places and the program runs; heng check rejects a change to data that is still borrowed; heng cost lists every allocation and copy"></p>

## A look at the code

```janet
struct Account:
    owner: str
    balance: int = 0

    fn deposit(mut self, amount: int):                  # mut: will be modified
        self.balance += amount

    fn withdraw(mut self, amount: int) -> ()!:          # !: may fail
        if amount > self.balance: raise f"{self.owner} has only {self.balance}"
        self.balance -= amount

fn transfer(mut src: Account, mut dst: Account, amount: int) -> ()!:
    src.withdraw(amount)?                               # ?: on failure, hand it to the caller
    dst.deposit(amount)

fn richest(all: List[Account]) -> ref Account?:         # ref: returns a borrow, no copy
    all.iter().max_by(a => a.balance)

fn main() -> ()!:
    var a = Account("Ada", 100)
    var b = Account("Grace")
    transfer(mut a, mut b, 70)?                         # what gets modified shows at the call
    if let Err(e) = transfer(mut a, mut b, 70): print("transfer failed:", e)

    let all = [a, b]                                    # moved: no copy, no reference count
    if let Some(x) = richest(all): print(f"{x.owner} has the most: {x.balance}")
```
```text
transfer failed: Ada has only 30
Grace has the most: 70
```

## How the trade-offs are made

Python's ease of use, Rust's resource management, C++'s performance: which one wins when they conflict?

First separate each strength from its baggage. Python is easy, but not because it is dynamically typed. Rust is safe, but not because of lifetime syntax. C++ is fast, but not because of undefined behavior. Where a real conflict remains, Heng asks two questions: **can the compiler tell by itself, and does it cost anything at run time?** Every language feature falls into one of four boxes:

<p><picture>
  <source media="(prefers-color-scheme: dark)" srcset="docs/images/board-en-dark.png">
  <img src="docs/images/board-en.png" width="100%" alt="Four boxes. The compiler can tell and it is free: invisible, such as borrowed arguments, freeing resources, moves and type inference. The compiler can tell and it costs something: one word, such as .copy(), Box, Shared and dyn. The compiler cannot tell and it is free: say it once in the function signature, such as mut, -> ref(a, b) str and parameter types. The compiler cannot tell and it costs something: must be handled, such as T! with ?, T? with ?? and unsafe:">
</picture></p>

When the two questions do not settle it, the order is safety, readability, predictable performance, peak performance, brevity. Overflow checks cost a little peak performance but buy safety, so they are always on; write `+%` when you want wrapping arithmetic.

Three conventions cover all resource management, and they mean the same thing in parameters, loops, matches and closures:

| | nothing | `mut` | `own` |
|---|---|---|---|
| **meaning** | borrowed, look only | borrowed, yours alone while you modify it | yours now, the old name is gone |
| **parameter** | `fn total(xs: List[int])` | `fn grow(mut xs: List[int])` | `fn keep(own xs: List[int])` |
| **loop** | `for p in ps:` | `for p in mut ps:` | `for p in own ps:` |
| **match** | `match shape:` | `match mut shape:` | `match own shape:` |

A returned borrow names its source: `fn longer(a: str, b: str) -> ref(a, b) str`. With a single candidate even that can be left out, and only 31 of the 1330 functions in the standard library need it.

## Performance

<p><img src="docs/images/speed-en.png" width="100%" alt="Running time of C++ and Rust relative to Heng in eight programs. n-body 1.12 and 0.84, spectral norm 0.88 and 0.88, fannkuch 1.05 and 0.98, sieve 0.86 and 1.03, matrix product 1.02 and 0.98, binary trees 1.28 and 1.02, word count 1.24 and 0.95, sorting 1.02 and 0.50. Removing every bounds and overflow check gains 5% on average; the same algorithms run 5 to 67 times faster than in Python 3.13"></p>

<details>
<summary>The actual times</summary>

Best of 20 runs. In parentheses, time relative to Heng; above 1 is slower than Heng:

| Program | Heng | C++ | Rust | Faster than Python |
|---|---|---|---|---|
| n-body: floats, structs | 0.193 s | 0.216 s (1.12×) | 0.163 s (0.84×) | 67× |
| spectral norm: nested loops, division | 0.210 s | 0.184 s (0.88×) | 0.184 s (0.88×) | 64× |
| fannkuch: small arrays | 0.192 s | 0.202 s (1.05×) | 0.189 s (0.98×) | 20× |
| sieve: strided writes to a big array | 0.350 s | 0.300 s (0.86×) | 0.361 s (1.03×) | 26× |
| matrix product: vectorizable loop | 0.127 s | 0.129 s (1.02×) | 0.125 s (0.98×) | 56× |
| binary trees: many small objects | 0.622 s | 0.797 s (1.28×) | 0.635 s (1.02×) | 12× |
| word count: splitting text, hash map | 0.207 s | 0.256 s (1.24×) | 0.196 s (0.95×) | 5× |
| sorting: integers, structs | 0.928 s | 0.942 s (1.02×) | 0.465 s (0.50×) | 11× |

Parsing a 24 MB JSON file and writing it back is only 2× faster than in Python, whose `json` module is written in C at its core.

</details>

To measure it yourself: `python3 bench/run.py --repeat 20 --markdown`.

## Tools

Everything is in one executable, `heng`:

| Command | What it does |
|---|---|
| `heng run`, `build`, `check` | Compile, run, check. Errors say why and suggest a fix; `check --fix` applies the ones that leave no choice |
| `heng cost` | Lists every allocation, copy and dynamic dispatch |
| `heng test` | Runs `test` blocks; a failed comparison prints both sides |
| `heng debug` | Breakpoints, stepping, call stack, conditional breakpoints, watchpoints, threads, variables shown by type |
| `heng new`, `add`, `publish` | Packages: semantic versions, lock file, checksums; dependencies from a local path, git or a registry; installing never runs a script |
| `heng fmt`, `doc` | Formatting, looking up and generating documentation |
| `heng lsp`, `dap` | Language server and debug adapter for editors |

The standard library is written in Heng: text, containers, iterators, files, processes, networking, HTTP, JSON, regular expressions, time, random numbers, threads, command-line arguments and more.

The [VS Code extension](editors/vscode) offers completion, navigation, rename, inlay hints, quick fixes, running, debugging and tests:

<p><img src="docs/images/ide-debug-en.png" width="100%" alt="VS Code stopped at a breakpoint: variables expanded by type on the left, code with inlay type hints in the middle, expressions evaluated in the console below"></p>

## Get started

You need Linux x86-64 and clang 15 or newer. Ubuntu 24.04, Debian 13 and later: `sudo apt install clang`; older Ubuntu and Debian: `sudo apt install clang-15`; Fedora: `sudo dnf install clang`; Arch: `sudo pacman -S clang`.

**Build from source** with [Rust](https://www.rust-lang.org/) 1.80 or newer. The result is a single self-contained file, standard library and runtime included:

```bash
git clone https://github.com/ShuoleiWang/heng && cd heng && cargo build --release
```

```bash
export PATH="$PWD/target/release:$PATH"
```

```bash
heng run examples/01_hello.heng
```

**Ready-made packages** will be on the [Releases](../../releases) page from the first release on: unpack `heng-linux-x86_64.tar.gz` and put `heng` in your `PATH`. It does not depend on the distribution.

**Create a package of your own**:

```bash
heng new hello && cd hello && heng run
```

* **Coming from Python**: paste your code into a `.heng` file and run `heng check --fix file`. Whatever is unambiguous is rewritten; the rest is explained.
* **VS Code**: run `npm ci && npm run package` in [`editors/vscode`](editors/vscode) (Releases will have the finished `heng-lang.vsix`), then choose “Install from VSIX...” in the command palette.
* The programs in [`examples/`](examples) go from simple to involved, and each can be run as it is.
* The messages of the compiler follow your locale; `HENG_LANG=en` or `HENG_LANG=zh` overrides it.

## Documentation

| Document | What it covers |
|---|---|
| [Design](docs/1-design.md) | What was taken from each of the three languages and what was dropped, every trade-off in a table, and a look back |
| [Language guide](docs/2-language.md) | The whole language from start to finish, with comparison tables for Python, Rust and C++ |
| [Architecture](docs/3-architecture.md) | How the compiler works, the borrow checker in particular, and where to start changing it |
| [Tools](docs/4-tools.md) | Command line, cost report, tests, packages, debugger, editors |
| [Performance](docs/5-performance.md) | Comparison with C++, Rust and Python, what the checks cost, where it is slow |
| [Standard library](docs/6-library.md) | Every public type and function, generated by `heng doc` |

The tests run all the code and the command-line sessions in the documentation and compare the output to the letter.

## Current limits

* Linux x86-64 only, and compiling needs clang.
* No async, macros, fixed-size arrays or mutable slices. C interoperability does not cover structs passed by value, variadic functions or callbacks.
* The borrow checker looks at signatures only and rejects a few programs that are in fact safe; use indices or one more `.copy()` there. Its correctness is tested with random programs and counterexamples, not formally proved.
* Sorting takes twice as long as in Rust.
* The HTTP module has no TLS. The package manager uses the system's `curl` for https registries and `git` for git dependencies.
* Expressions in the debugger cannot call functions of the program, and only numbers, `bool` and `char` can be assigned.
* The language server analyzes the whole package again on every change, so a very large package will feel slow.

## Contributing

[CONTRIBUTING.md](CONTRIBUTING.md) covers building, testing and which directory does what. Please report problems in [Issues](../../issues), and security problems privately as described in [SECURITY.md](SECURITY.md).

## License

[MIT](LICENSE).
