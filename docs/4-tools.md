# Tools

[简体中文](zh-CN/4-tools.md)

All tools are in one command, `heng`: compiling, testing, formatting, documentation, debugging, packages, language server. They share one compiler front end, so the errors in the editor are exactly those on the command line.

The command-line sessions in this document are really run by `cargo test --test docs`, and the output is genuine.

**Contents**: [Installation](#1-installation) · [Run, check, build](#2-run-check-build) · [Seeing the cost: heng cost](#3-seeing-the-cost-heng-cost) · [Tests](#4-tests) · [Formatting and documentation](#5-formatting-and-documentation) · [Debugger](#6-debugger) · [Package manager](#7-package-manager) · [Editors](#8-editors) · [Environment variables](#9-environment-variables)

---

## 1. Installation

You need Linux x86-64, Rust (to build the compiler) and clang 15 or newer (`heng` uses it to produce machine code; when lld is installed, it is used for linking, which is faster).

```bash
cargo build --release
```

The result, `target/release/heng`, is a single self-contained file with the standard library and the runtime inside. Put it in your `PATH` and it works. The compiler has no third-party dependencies.

## 2. Run, check, build

```janet file=stats.heng
struct Sample:
    name: str
    values: List[float]

fn average(xs: List[float]) -> float: xs.iter().sum() / xs.len()

fn main():
    let all = [Sample("A", [1.0, 2.0, 4.5]), Sample("B", [3.0, 5.0])]
    for s in all:
        let avg = average(s.values)
        print(f"{s.name}: {avg:.2f}")
```

```console
$ heng stats.heng
A: 2.50
B: 4.00
$ heng check stats.heng
no errors
$ heng build --release stats.heng
built stats
$ ./stats
A: 2.50
B: 4.00
```

* `heng run file` compiles and runs; `run` can be left out. In the directory of a package, `heng run` is enough. Arguments for the program come after the file name, or after `--`.
* Results are cached by content in `~/.cache/heng`, so running unchanged code again involves almost no waiting. When the cache exceeds 1 GB, what has not been used for the longest time is removed.

The three build modes have **exactly the same semantics**; overflow and bounds are checked in each of them:

| Option | Optimization | For |
|---|---|---|
| (none) | Moderate | Everyday use: compiles fast and does not run slowly |
| `--release`, `-r` | Full | Releases and measuring performance |
| `--debug`, `-g` | None, with debug information | External tools such as gdb and lldb; `heng debug` picks it by itself |

`--native` uses all instructions of this machine (the program may not run on others), and `--emit-ir file` writes the LLVM IR.

Errors come with suggestions. Code written as in Python, C++ or Rust gets an error that shows how to write it in Heng, and whatever can be changed automatically can be fixed all at once:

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
error[E0125]: Heng has no `def`
  --> fixme.heng:1:1
  |
1 | def total(xs: List<int>) -> int:
  | ^^^
  = help: write `fn`
error[E0125]: type arguments go in square brackets
  --> fixme.heng:1:19
  |
1 | def total(xs: List<int>) -> int:
  |                   ^
  = help: write `List[int]`
error[E0230]: cannot find function `len`
  --> fixme.heng:7:4
  |
7 | if len(xs) > 2 && total(xs) != 0: print(xs.iter().map(x => x * 2))
  |    ^^^
  = help: in Heng this is `xs.len()`
error[E0125]: Heng has no `&&` operator
  --> fixme.heng:7:16
  |
7 | if len(xs) > 2 && total(xs) != 0: print(xs.iter().map(x => x * 2))
  |                ^^
  = help: write `and`
error[E0305]: `MapIter[ListIter[int], int, int]` is an iterator; its items have not been taken out yet
  --> fixme.heng:7:41
  |
7 | if len(xs) > 2 && total(xs) != 0: print(xs.iter().map(x => x * 2))
  |                                         ^^^^^^^^^^^^^^^^^^^^^^^^^
  = help: this is an iterator; gather its items into a list first: `.collect()`
5 errors found
$ heng check --fix -q fixme.heng
applied 5 fixes
$ cat fixme.heng
fn total(xs: List[int]) -> int:
    var sum = 0
    for x in xs: sum += x
    sum

let xs = [3, 1, 2]
if xs.len() > 2 and total(xs) != 0: print(xs.iter().map(x => x * 2).collect())
```

`--fix` only applies fixes that leave no choice. Whether to copy, allocate or change a signature, or whether a name is misspelled, is listed as a suggestion for you to decide (in an editor you can pick one).

`heng check --json` writes one line of JSON per diagnostic for other tools.

## 3. Seeing the cost: heng cost

The language promises visible costs. `heng cost` lists every allocation, deep copy and indirect call:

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

  initials  copy 1 · alloc 2
     4     let upper = n.copy().upper()                           copy str  alloc .upper()
     5     out += upper[0..1]                                     alloc .add_assign()

  (script)
     7 print(initials(["ada", "grace"]))                          see initials()

total: 2 allocations, 1 deep copy, 0 indirect calls
also 4 releases at the end of scopes and 1 run-time check; use --all to list them
```

One look shows that the `n.copy()` in line 4 is not needed. `--why` shows through which calls each allocation happens, and `--all` also lists what is freed at the end of scopes and the run-time checks.

## 4. Tests

Tests are written next to the code, or in the `tests/` directory of a package:

```janet file=parse.heng
fn parse_point(s: str) -> (int, int)!:
    let parts = s.split(",").collect()
    if parts.len() != 2: raise "expected x,y"
    Ok((int.parse(parts[0])?, int.parse(parts[1])?))

test "normal":
    assert parse_point("1, 2")? == (1, 2)

test "half is missing":
    assert parse_point("1").is_err()

test "wrong on purpose":
    assert parse_point("3,4")?.0 == 4
```

```console
$ heng test parse.heng
parse
  ✓ normal
  ✓ half is missing
  ✗ wrong on purpose  parse.heng:12:1
      panic: assertion failed: parse_point("3,4")?.0 == 4
         left: 3
        right: 4
        --> parse.heng:13:5
2 passed, 1 failed (0.29 s)
$ heng test parse.heng --filter normal
parse
  ✓ normal
1 passed, 0 failed, 2 filtered out (0.03 s)
```

Every test is a process of its own, so they do not affect each other, and they run at the same time. `--list` only lists them, `--json` is for editors, and `--release` tests the optimized code.

## 5. Formatting and documentation

`heng fmt` has one style and no options. Without arguments it formats the whole package; `heng fmt --check` is for continuous integration.

`heng doc` looks things up in the standard library from the terminal, and in the modules of the current package too (what is written in `##` comments):

```console
$ heng doc fs.read_lines
read_lines(path: str) -> List[str]!
    Reads all lines, without the line breaks
$ heng doc List.sort_by
List[T].sort_by[K: Ord](mut self, own key: fn(T) -> K)
    Sorts by a key: `people.sort_by(p => p.age)`; use `p => -p.age` for descending order
```

Such a comment can be written in two languages: from a line starting with `zh: ` on it is Chinese, and `en: ` starts the English part. `heng doc` and the editor show the language of the user. The whole manual is the [standard library reference](6-library.md).

## 6. Debugger

`heng debug` is a source-level debugger of its own. It works directly with `ptrace` on Linux and the DWARF information written by the compiler, and does not need gdb. It knows the types of Heng: lists, maps, enums and `T?` are shown the way they look in the source.

```console
$ heng debug stats.heng
main  stats.heng:8
    5 │ fn average(xs: List[float]) -> float: xs.iter().sum() / xs.len()
    6 │ 
    7 │ fn main():
→   8 │     let all = [Sample("A", [1.0, 2.0, 4.5]), Sample("B", [3.0, 5.0])]
    9 │     for s in all:
   10 │         let avg = average(s.values)
   11 │         print(f"{s.name}: {avg:.2f}")
> b average
breakpoint 1 at stats.heng:5
> c
breakpoint 1, average  stats.heng:5
    2 │     name: str
    3 │     values: List[float]
    4 │ 
→   5 │ fn average(xs: List[float]) -> float: xs.iter().sum() / xs.len()
    6 │ 
    7 │ fn main():
    8 │     let all = [Sample("A", [1.0, 2.0, 4.5]), Sample("B", [3.0, 5.0])]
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
"A"
> d
all breakpoints deleted
> b 11 if avg > 3.0
breakpoint 2 at stats.heng:11
> c
A: 2.50
breakpoint 2, main  stats.heng:11
    8 │     let all = [Sample("A", [1.0, 2.0, 4.5]), Sample("B", [3.0, 5.0])]
    9 │     for s in all:
   10 │         let avg = average(s.values)
→  11 │         print(f"{s.name}: {avg:.2f}")
> locals
  all = [Sample(name="A", values=[1.0, 2.0, 4.5]), Sample(name="B", values=[3.0, 5.0])]
  s = Sample(name="B", values=[3.0, 5.0])
  avg = 4.0
> q
```

| Command | What it does |
|---|---|
| `b line`, `b file:line`, `b function` | Breakpoint; `if condition` can follow |
| `tb …` | A breakpoint that stops only once |
| `log place text {expression}` | Prints a line when passing, without stopping |
| `c` `n` `s` `finish` `until place` | Continue, next line, step in, run until the return, run to a place |
| `p expression` `t expression` `locals` | The value, the type, all local variables |
| `set place = value` | Changes numbers, `bool` and `char` |
| `bt` `up` `down` `frame n` | The call stack; frames inside the standard library are hidden unless you use `bt all` |
| `threads` `thread n` | Several threads |
| `run` `q` | Start over, quit |

Pressing Enter repeats the last command. When the program panics or receives a fatal signal, the debugger stops where it happened. `heng debug --test name` debugs a test, and `--input file` provides standard input.

Limits: Linux x86-64 only. Expressions can access fields, index, dereference, calculate and compare, but not call functions of the program. After a value has been taken away, its variable still shows the old contents.

Programs built with `--debug` carry standard DWARF information, so gdb, lldb, valgrind and perf work as well.

## 7. Package manager

### Making and publishing a library

A registry can simply be a directory (a shared disk or a git repository will do), or an HTTP service provided by `heng registry serve`:

```console
$ mkdir registry && export HENG_REGISTRY=$PWD/registry
$ heng new textkit --lib
  created textkit
  cd textkit && heng test
$ cat textkit/src/lib.heng
## The sum of two numbers
fn add(a: int, b: int) -> int: a + b

test "add":
    assert add(1, 2) == 3
```

```toml file=textkit/heng.toml
[package]
name = "textkit"
version = "1.2.0"
description = "Small tools for text"
license = "MIT"
```

```janet file=textkit/src/lib.heng
## Capitalizes every word
fn title(s: str) -> str:
    var out = ""
    for w in s.words():
        if out != "": out += " "
        out += w[0..1].upper() + w[1..]
    out

test "capitalizes": assert title("hello heng") == "Hello Heng"
```

```console
$ cd textkit
$ heng test
textkit
  ✓ capitalizes
1 passed, 0 failed (0.24 s)
$ heng publish
  checking textkit 1.2.0
         98  heng.toml
        237  src/lib.heng
    sha256 d6bc700fe46b03e3ff094be7d6f8ef0530628bb8d09822777f52369448bacc0c
  published textkit 1.2.0 → ~/registry
$ cd ..
```

A published version can be neither changed nor deleted. If there is a problem with it, `heng yank textkit@1.2.0` keeps new dependents from choosing it; those that have it locked are not affected.

### Using a dependency

```console
$ heng new report
  created report
  cd report && heng run
$ cd report
$ heng add textkit
  fetching textkit 1.2.0
  added textkit 1.2.0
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
report 0.1.0    2 lines  pure computation
textkit 1.2.0   7 lines  pure computation
$ cat heng.lock
# generated by heng; commit this file, do not edit it
version = 1
inputs = "fb3a2d3f2af2fa2650f8b5cad69b1a8b"

[[package]]
name = "textkit"
version = "1.2.0"
source = "registry"
sha256 = "d6bc700fe46b03e3ff094be7d6f8ef0530628bb8d09822777f52369448bacc0c"
```

Other sources:

```toml
[dependencies]
textkit = "1.2"                                               # 1.2.0 or later, below 2.0
shared = { path = "../shared" }                               # a directory on this machine
drawing = { git = "https://example.com/drawing.git", tag = "v3" }
old = { package = "textkit", version = "0.9" }                # under another name, so that two major versions can coexist

[dev-dependencies]                                            # only for tests and examples
checker = "0.3"
```

### Trade-offs

* **It picks the lowest version that satisfies the requirements** (like Go), not the newest. There is no solver, and the result depends only on the `heng.toml` files; upgrading always takes an explicit `heng update`.
* **There are no install scripts.** Installing a package only downloads its source and never runs any of its code. What is downloaded must match the SHA-256 in `heng.lock`.
* **Capabilities are visible.** `heng tree --audit` lists the dangerous capabilities each dependency uses: `unsafe`, C functions, files, network, processes. When a library for “handling strings” suddenly needs the network, you see it at a glance.
* Every minor version of 0.x is incompatible with the others; semantic versioning applies from 1.0 on.

### Your own registry

```bash
heng registry token ./packages ada         # creates a token for publishing (shown only once; the registry stores a digest)
heng registry serve ./packages --address 0.0.0.0:7117
```

Users set `HENG_REGISTRY=http://host:7117`; publishers also set `HENG_TOKEN`. The service itself has no TLS, so put it behind a reverse proxy when you open it to the outside. The address can also go into `[registry] url = "…"` in `heng.toml`, or into `~/.config/heng/config.toml`.

Registries at `https://` need `curl` on the system, and git dependencies need `git`.

## 8. Editors

### VS Code

Download `heng-lang.vsix` from [Releases](../../../releases/latest) and install it (command palette → “Install from VSIX...”), or package it yourself with `npm ci && npm run package` in `editors/vscode`. `heng` has to be in your `PATH`. It offers:

* errors while you type, the same as `heng check`, with quick fixes;
* completion (picking a name that is not imported yet adds the import), documentation on hover, parameter hints;
* going to definitions, types and implementations, finding references, an outline, symbol search across the workspace, all of it into the source of the standard library too;
* renaming across files, which refuses and says why when there would be a conflict;
* inlay hints: inferred types, and where a value is taken away;
* formatting on save, folding, semantic highlighting;
* “Run” and “Debug” buttons above the code, the Testing view, breakpoints, conditional breakpoints, logpoints, watches, and call stacks for several threads.

### Other editors

`heng lsp` is a standard language server and `heng dap` a standard debug adapter; both use standard input and output. For example, in Neovim 0.11:

```lua
vim.filetype.add({ extension = { heng = "heng" } })
vim.lsp.config("heng", { cmd = { "heng", "lsp" }, filetypes = { "heng" }, root_markers = { "heng.toml" } })
vim.lsp.enable("heng")
```

`languages.toml` for Helix:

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

(These two follow the documentation of the editors. We have not installed the editors to try them.)

The language server analyzes the whole package again after every change, which takes milliseconds for small and medium packages. There is no incremental analysis per function.

## 9. Environment variables

| Variable | What it does |
|---|---|
| `HENG_LANG` | Language of the messages: `zh` or `en`; follows the system when not set |
| `HENG_CACHE` | Cache directory for build results and dependencies, `~/.cache/heng` by default |
| `HENG_CLANG` | Which clang to use. By default, `clang` in the `PATH`; when that is missing or older than 15, the newest of `clang-15`, `clang-16` and so on that can be found |
| `HENG_REGISTRY` | The registry: a directory or an `http(s)://` address |
| `HENG_TOKEN` | The token for publishing |
| `HENG_OFFLINE` | When set, does not use the network |
| `HENG_STD` | Uses the standard library source in this directory instead of the built-in one (for working on the standard library) |
| `LIBRARY_PATH` | Where the C libraries of `@link` are |
| `NO_COLOR` | When set, no colors in the output |
