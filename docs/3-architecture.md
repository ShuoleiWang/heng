# Architecture

[简体中文](zh-CN/3-architecture.md)

For anyone who wants to understand or change the compiler. The whole toolchain is one Rust program without third-party dependencies, about 21,000 lines (compiler, debugger, package manager, language server), plus about 7200 lines of standard library written in Heng and 580 lines of runtime in C.

**Contents**: [Overview](#1-overview) · [Front end](#2-front-end) · [Intermediate representation](#3-intermediate-representation) · [Borrow checking](#4-borrow-checking) · [Code generation](#5-code-generation) · [Standard library and runtime](#6-standard-library-and-runtime) · [Tools](#7-tools) · [Tests](#8-tests) · [Trade-offs](#9-trade-offs) · [Where to start changing it](#10-where-to-start-changing-it)

---

## 1. Overview

```text
source ─lexer→ tokens ─parser→ syntax tree ─collect→ all definitions ─check→ typed function bodies
                                                                                   │
          ┌────────────────────────────────────────────────────────────────────────┘
          ↓
        MIR ─→ borrow check ─→ drop elaboration ─→ monomorphization + LLVM IR ─clang→ executable
```

| Directory | Contents |
|---|---|
| `src/lexer.rs` `parser.rs` `ast.rs` | Lexing and parsing |
| `src/sema/` | Name resolution, type inference, trait solving, exhaustiveness |
| `src/mir/` | Intermediate representation, borrow checking, drop elaboration |
| `src/codegen/` `driver.rs` | LLVM IR, DWARF, build cache |
| `src/debug/` | The debugger: command line and DAP |
| `src/pkg/` | The package manager and registry |
| `src/lsp/` | The language server |
| `src/cost.rs` `fmt.rs` `doc.rs` | `heng cost`, `fmt`, `doc` |
| `std/` `rt/` | The standard library (Heng) and the runtime (C) |
| `editors/vscode/` | The VS Code extension |
| `tests/` `bench/` `examples/` | Tests, benchmarks, examples |

All tools share one front end. The language server has no analysis of its own, so the editor and the command line always agree.

## 2. Front end

The **lexer** (`lexer.rs`) takes care of indentation: it emits “newline”, “indent” and “dedent” tokens, and the parser never has to think about spaces. Three rules that make indentation pleasant to use live here as well: line breaks mean nothing inside brackets, but a line break after `=>` opens a new block even there; a line that starts with `.method` continues the previous one; and a binary operator at the end of a line continues on the next.

The **parser** (`parser.rs`) is a hand-written recursive descent parser. After an error it skips to the next statement and carries on, so it can report several errors at once, and half-written code in an editor still gets a syntax tree. Common spellings from other languages (`def`, `&&`, `x++`, `List<int>`, `c ? a : b`, `try:`...) are recognized specially: it reports one error, shows how Heng writes it, and continues as if that had been written, so there is no trail of follow-up errors.

**Collecting** (`sema/collect.rs`) loads all modules, registers names, resolves signatures, and generates printing, comparison, hashing and copying for each type. What it generates is ordinary Heng code that takes the same path as code written by hand. Which types can be derived is a greatest fixed point: assume that all of them can, then keep removing those whose fields do not qualify. Mutually recursive types come out right this way.

**Checking** (`sema/check*.rs`, `infer.rs`) is bidirectional inference with unification: expected types flow down, actual types flow up, and variables stand for what is not known yet. Inference happens within function bodies only. Signatures must be complete, so every function can be checked on its own and an error never spreads elsewhere. Trait constraints are noted down and solved once the types are clear. The results go into side tables; the syntax tree is never changed.

A generic function is checked once, **where it is defined**, and can only use what its bounds promise. No instance can cause a type error later.

Exhaustiveness of `match` uses Maranget's usefulness algorithm. Integer ranges are cut into segments at their boundaries, so the compiler can say exactly what is missing, for example `case Some(5..)`.

**Diagnostics** (`base.rs`): every message exists in English and Chinese (`tr!("…", "…")`) and can carry a suggestion. Suggestions that can be applied mechanically come with an edit, which both `heng check --fix` and the quick fixes in the editor use.

## 3. Intermediate representation

The syntax tree becomes a control flow graph (`mir/`). This is real output (`heng dump-mir`, without the variable declarations):

```janet file=first_long.heng
fn first_long(words: List[str], n: int) -> ref str?:
    for w in words:
        if w.len() > n: return Some(w)
    None
fn main(): print(first_long(["a", "abc"], 2))
```

```console
$ heng dump-mir first_long.heng | grep -v '^  let' | sed '/^$/q'
fn first_long(_1: ref List[str], _2: ref int) -> ref str?:
  bb0:
    _3 = List.iter[str](&(*_1))
    goto bb1
  bb1:
    _4 = Iterator.next[ListIter[str], ref str](&mut _3)
    _5 = disc(_4)
    switch _5 [1: bb4] else bb2
  bb2:
    dead _3
    _0 = Option#0()
    dead _2
    dead _1
    return
  bb3:
    unreachable
  bb4:
    _6 = &(*(_4 as #1).0)
    _9 = str.len[](&(*_6))
    _8 = _9 > (*_2)
    dead _9
    if _8 then bb7 else bb5
  bb5:
    dead _8
    goto bb6
  bb6:
    dead _7
    dead _6
    dead _5
    dead _4
    goto bb1
  bb7:
    _0 = Option#1(&(*_6))
    dead _8
    dead _6
    dead _5
    dead _4
    dead _3
    dead _2
    dead _1
    return
  bb8:
    unreachable
```

MIR has only three things: **places** (a local variable with a path of fields and dereferences), **operands** (copying, moving or borrowing a place, or a constant), and **statements**. What is implicit in the source is spelled out here: where every value ends (`dead`), and whether each use copies, moves or borrows.

**Drop elaboration** (`mir/drops.rs`) follows the control flow and computes for every place whether it “may be initialized” and “may be moved out”. At the end of a scope, what is certainly still there is destroyed directly, what is certainly gone needs nothing, and only when both are possible does a flag decide at run time.

## 4. Borrow checking

Nobody writes lifetimes, so everything the checker needs comes from function signatures. It works in three steps:

**What a type may carry** (`sema/shape.rs`). For each type it computes which borrows, closures and values of generic parameters it holds directly, which are in places that cannot be seen (`Cell`, `Mutex`, `dyn`), and which are behind a mutable borrow. Recursive types use a fixed point.

**How borrows pass through a call** (`mir/flow.rs`). From the signature alone: can the contents of parameter `j` get into the return value, and can they be stored in the `mut` parameter `k`? The types decide. Contents of type `T` can only go where `T` appears in the signature, and what is marked `ref` can only go where `ref` is written. Bounds and the types of closure parameters count too: `F: Iterator[T]` says that `F` can produce a `T`, and `f: fn(ref str) -> T` says that a borrow can end up in a `T`. Which parameters the return value points to is written as `ref(a, b)`; when it is not, methods borrow from `self`, and other functions from the parameters whose types “could lend such a thing”.

**Function bodies** (`mir/borrowck.rs`):

1. Every borrow creates a **loan**: which place it borrows, and whether it may modify it. Borrows that come in through parameters are loans too.
2. At every point of the program, each local variable holds two sets of loans: what it points to itself, and which borrows are hidden in what it points to. Loans flow along assignments, through calls as the signatures say, and are united where control flow merges.
3. **A loan only counts while the variable that holds it is still going to be used** (liveness analysis), so a borrow ends right after its last use.
4. Every write, move and destruction checks whether a loan that still counts overlaps with the place.
5. At a return, borrows from the parameters may only appear where the signature shows them. Implementations of a trait must also respect the signature in the trait. This way, changing the body of a function can never break its callers.

Two kinds of types do not show what they have borrowed, and need extra rules:

* **Places that cannot be seen** may not hold borrows. Putting a borrow made in this function into a `Cell` or `dyn` is an error on the spot. Generic values and closures from parameters may go in, because the signature shows it and the caller is checked. Only one case is invisible even in the signature: generic contents of `self` packed into a `dyn` and put back into `self`; that requires the bound `Send`. In return, what is already inside a `dyn` never holds a borrow and needs no further tracking.
* The type of a **closure**, `fn(T) -> U`, does not say what it captured. Closures written in the same function are judged by their bodies (does it hand out a captured borrow, does it store into a parameter?). Closures of unknown origin are treated as the worst that their type allows.

The approach is related to Rust's NLL: borrows follow the control flow, different fields are tracked separately, and branches are analyzed one by one. The price is that a few programs that need explicit relations between lifetimes cannot be expressed; they have to use indices or `Shared`.

The same machinery keeps threads safe: `@thread` closures cannot carry borrows, `@parallel` closures can carry read-only ones. What the former capture must be `Send` (no single-threaded types such as `Cell`, and no borrows); for the latter `Share` is enough (borrows are fine). All threads can see global constants, so their types must meet the same condition. The type of a closure in a constant does not show what it captured, so its initial value is checked.

## 5. Code generation

Starting from `main` (or from each test), every combination of a function and type arguments that is used gets its own copy (`codegen/`). The result is LLVM IR as text, which clang optimizes and links.

The **calling convention** is why “borrowed by default” is not slow:

| Case | Passed as |
|---|---|
| Read-only borrow of a plain value of at most 16 bytes | The value itself, without taking its address |
| Read-only borrow of `str` or `List` | Two words, pointer and length, which is why a slice and a whole list have the same type |
| Read-only borrow of a function value or `dyn` | The first two words: code and environment, or data and method table |
| Read-only borrow of anything else | A pointer |
| `mut` | A pointer to the variable itself, marked `noalias`: borrow checking guarantees that there are no aliases, so LLVM can optimize freely |
| `own` | Directly up to two words, otherwise a pointer |

Calls to C functions follow the same convention as far as it applies: numbers and raw pointers are passed by value, `mut` parameters and `@c_layout` structs by address, and other types are rejected during checking.

`T?` avoids extra space where it can: `Box`, `ref`, `str` and `List` represent `None` as a null pointer.

**Bounds and overflow checks** are on in every build mode. Overflow uses LLVM's `with.overflow` instructions. The failing branch sits at the end of the function and calls something marked as cold, so it does not affect the normal path. LLVM can sometimes prove a check in a loop redundant and removes it. For the actual cost, see the [performance report](5-performance.md).

A **panic does not unwind the stack**: it prints the location and exits. No cleanup code is needed for each call, programs are smaller, and the optimizer has more freedom.

**Debug information** is standard DWARF 4. The language is declared as Rust, so that gdb displays enums with data correctly.

The **build cache** (`driver.rs`) is keyed by a hash of the IR, the runtime and the compiler options. Running an unchanged program again only takes a pass through the front end.

## 6. Standard library and runtime

The standard library in `std/` is written in Heng: `str`, `List`, `Map`, iterators, `Box`, `Shared`, `Mutex`, JSON, regular expressions, HTTP... The compiler itself provides only raw pointer operations, atomics and a little introspection (`std/core/intrinsics.heng`). The library is embedded in `heng`, and checked and monomorphized together with user code in every build, so it can be inlined, and you can jump into its source.

The iterator of `List[T]` has two implementations: one gives values, when the elements are plain, and the other gives borrows. When both apply, the solver takes the first, which is why `x` in `for x in [1, 2, 3]` is simply an `int`.

`rt/rt.c` is a thin layer of C: startup, output buffering, converting floats to text, reporting panics, and wrappers for threads and system calls.

## 7. Tools

**`heng cost`** does not guess. It expands all generics just as compiling would, notes what every statement really calls, and follows the calls to find which of them end up allocating memory. Branches that are certain to panic do not count.

The **formatter** only touches white space: indentation, spaces, blank lines and the position of comments. Where lines break is up to the author. Before writing the file it runs the lexer again and compares every token with the original; if anything differs, it leaves the file alone.

The **debugger** (`src/debug/`) does not depend on gdb. It parses ELF and DWARF, interprets `.eh_frame` to walk the stack (it can find the caller even when stopped inside libc), and controls the process and all its threads with `ptrace`. Evaluating an expression only reads memory and never calls a function of the program, so it has no side effects. The command line and the DAP used by editors share the same core.

The **language server** (`src/lsp/`) analyzes the whole package again whenever something changes. The standard library is parsed once, and the syntax trees of unchanged files are reused. Checking a small or medium package takes a few dozen milliseconds, so there is no incremental analysis per function. For completion, it puts a placeholder name at the cursor and completes the unfinished line into something that parses. The type checker then runs as usual and records what is visible when it reaches the placeholder.

The **package manager** (`src/pkg/`) uses minimal version selection, without a solver. Archives are ordinary tar files. The same contents give the same bytes, so checksums are reproducible.

## 8. Tests

```bash
cargo test                              # everything, about half a minute
cargo test --test suite                 # the language and the standard library
ONLY=closures cargo test --test suite   # only the cases whose name contains this
BLESS=1 cargo test --test docs          # write the real output back as the expected one (then read it)
```

| Group | What it does |
|---|---|
| `tests/run/*.heng` | The output must equal `.out`; every program runs in all three build modes with identical results |
| `tests/fail/*.heng` | Must be rejected; `# error: E0402` at the end of a line gives the position and number of an error, no more and no fewer |
| `tests/std/*.heng` | The `test` blocks for each module of the standard library, plus borrow checking of the library itself |
| `tests/debug/` | Debugger sessions: a list of commands and the exact output |
| `tests/tools.rs` `packages.rs` | Language server, debug adapter, test runner, package manager |
| `tests/docs.rs` | Every piece of code and every command-line session in the documentation |

## 9. Trade-offs

| Decision | What it gives | What it costs |
|---|---|---|
| Emit IR as text and call clang instead of linking LLVM | The compiler depends on no LLVM library, is easy to build, and is not picky about versions | Every build writes text and parses it again; users need clang |
| No third-party dependencies | Builds offline; the supply chain is rustc and LLVM | TOML, JSON, SHA-256 and DWARF all had to be written |
| Complete signatures, bodies checked independently | Precise errors, a fast editor | A few more types to write |
| Borrows are decided by signatures alone, without lifetime parameters | Most code never notices the borrow checker | A few safe programs are rejected |
| Monomorphization | Abstraction is free at run time | Compile time and code size grow with the instances |
| The language server analyzes whole packages | Simple, and never at odds with the compiler | Very large packages feel slow |

## 10. Where to start changing it

| To do this | Go here |
|---|---|
| Add a function to the standard library | Write it in `std/`; `cargo test --test suite std` checks it |
| Improve an error message | Search for its number, for example `rg E0402 src`, and add a case in `tests/fail/` |
| Add syntax | `lexer.rs` (tokens) → `ast.rs` → `parser.rs` → `sema/check_expr.rs` → `mir/expr.rs`, plus `fmt.rs` and the grammar of the VS Code extension |
| Add a built-in operation | Declare it in `std/core/intrinsics.heng`, implement it in `intrinsic` in `codegen/func.rs` |
| Support another platform | Code generation has nothing specific to x86; what needs work is `rt/rt.c`, `driver.rs`, and the debugger, which only knows x86-64 |
