# The design of Heng

[简体中文](zh-CN/1-design.md)

> Visible costs, invisible ceremony.

衡 (*héng*) means to weigh, to balance. This language does not try to prove that trade-offs do not exist. It tries to make every one of them in the open.

---

## 1. Separate what is essential from what is accidental

“The ease of Python, the resource management of Rust and the performance of C++” sounds contradictory. Most of the contradiction comes from the **accidental** parts of the three languages, not from their **essence**.

| | What people take for the essence | The actual essence | Accidental, and free to drop |
|---|---|---|---|
| The ease of **Python** | Dynamic types, garbage collection | What you write is close to what you think; one kind of string, one kind of list; edit and run | Type errors that only show up at run time; everything is a shared reference; the GIL |
| The resource management of **Rust** | Lifetime annotations `'a` | Every value has one owner and is freed at the end of its scope; never mutable and shared at the same time | The **syntax** of lifetimes; `String`/`&str` and `Vec`/`&[T]` coming in pairs; the `derive` ceremony |
| The performance of **C++** | Manual management, undefined behavior | Value semantics and control over memory layout; specialization at compile time; no hidden runtime | Undefined behavior; header files; implicit copies; implicit conversions |

A few things follow:

* Dynamic typing is only one way to avoid writing types. **Type inference** is another, and it costs nothing at run time.
* Lifetime annotations are not the price of ownership. They are the price of **storing references anywhere you like**. Give up the latter and you no longer need the former.
* Undefined behavior was never what makes C++ fast. Checking every index and every integer operation costs a few percent on average (see the [performance report](5-performance.md#4-what-the-safety-checks-cost)).

## 2. The rule: two questions

With the accidental parts gone, real conflicts remain. When there is one, Heng asks only two questions:

1. **Can the compiler tell by itself?** Then nobody should have to write it. (Having to write it is ceremony.)
2. **Does it cost anything at run time?** (Time, memory, a jump in control flow.) Then whoever reads the code has to see it. (Not seeing it is a hidden cost.)

The two questions make four boxes, and every feature of the language falls into one of them:

| | **Free at run time** | **Costs something at run time** |
|---|---|---|
| **The compiler can tell** | **Invisible**: borrowed arguments, moves, freeing at the end of the scope, local type inference, deriving `Show/Eq/Hash/Ord/Copy` | **One word**: `.copy()`, `dyn`, `Box`, `Shared`, `own x => …` |
| **The compiler cannot tell** | **Say it once, at the boundary**: the types and conventions of a function signature, `-> ref(a, b) T` | **Must be handled**: `T!` and `?`, `T?` and `??`, `unsafe:` |

This table is the constitution of Heng. Every decision below can be checked against it.

When the two questions do not settle a case, this order does:

> **safety > readability > predictable performance > peak performance > brevity**

Predictable performance comes before peak performance because most performance accidents are not “it was not fast enough” but “nobody expected this to be slow”.

## 3. The core mechanism: three words

All of resource management uses three conventions, and they mean the same thing **everywhere** in the language:

| Convention | Written | Meaning | Like |
|---|---|---|---|
| **look** | (nothing) | Borrowed to look at: not modified, not taken | Borrowing a book |
| **modify** | `mut` | Borrowed to modify, exclusively for the time being | Borrowing your draft to make changes |
| **take** | `own` | Ownership moves; the old name can no longer be used | It is yours now |

```janet skip
fn total(xs: List[int]) -> int:              # look
fn double_all(mut xs: List[int]):            # modify
fn archive(own xs: List[int]) -> Archive:    # take

for p in particles:                          # look at each element
for p in mut particles:                      # modify each element
for p in own particles:                      # take each element away

match shape:        ...                      # look at what is inside
match mut shape:    ...                      # modify what is inside
match own shape:    ...                      # take apart what is inside
```

**Looking is the default**, because looking is all that most functions do. Rust has it the other way around (it takes by default, and borrowing needs `&`), and so does C++ (it copies by default, and borrowing needs `const &`). The most common case should be the shortest to write.

A call has to say `mut` (`double_all(mut xs)`), because “my variable will be changed” is something the reader has to see. It does not have to say `own`: using a value that is gone is always a compile error, so writing it would be mere ceremony.

### 3.1 One `str`, one `List`

In Rust, `String`/`&str` and `Vec<T>`/`&[T]` come in pairs because owning and borrowing are **types**. In Heng they are **conventions**:

```janet
fn shout(s: str) -> str:        # borrows a str, be it a whole string, a slice or a literal
    s.upper() + "!"

let line = "hello world"
let name = "heng".repeat(2)
print(shout("hi"))              # a literal: no copy
print(shout(line[0..5]))        # a slice: a view without a copy, still of type str
print(shout(name))              # a string on the heap: only a pointer is passed
```

One type, three origins, no conversion functions.

### 3.2 `let` is a name, `var` is a box

* `let x = some place` only gives it **a name** (an alias, at no cost); `let x = some temporary value` owns the value.
* `var x = …` is a **box** of its own that can be modified, so the value has to be moved in.

```janet fail=E0402
struct User:
    name: str
var user = User("Ada")
let name = user.name        # an alias: neither a copy nor a move
print(user.name)            # so this still works
user.name = "Grace"         # compile error: name still borrows it, and the next line needs it
print(name)
```

### 3.3 Name the parameter, not a lifetime

When a function returns a borrow, Rust introduces a lifetime parameter. Heng simply says **who it is borrowed from**:

```janet
fn longer(a: str, b: str) -> ref(a, b) str:      # Rust: fn longer<'a>(a: &'a str, b: &'a str) -> &'a str
    if a.len() >= b.len(): a else: b
print(longer("heng", "ab"))
```

Without the parentheses there is a default: methods borrow from `self`, other functions from the parameters that could contain what is returned (for a `ref str`, an `int` parameter clearly does not count).

### 3.4 What we gave up

A struct that contains references is called a **view** in Heng. It can live in a local variable, be passed as an argument, and be returned when the signature allows it. It cannot outlive what it borrows from, go into a `dyn`, or be handed to a thread that may live longer. Because nobody writes lifetimes, the compiler can only judge **conservatively**, by signatures, and so it rejects a few programs that Rust could prove safe.

Structures that are shared by nature, such as graphs, doubly linked lists and observers, need an explicit choice: indices (a `List` and integer ids, the fastest) or `Shared[T]` (reference counting, the least trouble).

We think this is a good deal: a little code has to be written differently, and the rest never sees a lifetime. How little is in [section 7](#7-looking-back).

## 4. The trade-offs, one by one

| Conflict | Choice | Who won | The price | Way out |
|---|---|---|---|---|
| Dynamic or static types | Static; signatures have types, function bodies are inferred | C++/Rust | No monkey patching, no duck typing | `dyn Trait`, enums |
| Garbage collection, manual, or ownership | Ownership, freed at the end of the scope | Rust | Structures with cycles need an explicit design | `Shared[T]` + `Weak[T]` |
| How arguments are passed by default | Read-only borrow | A compromise (written as in Python, at the cost of `const&` in C++) | Keeping a value needs `own` or `.copy()` | — |
| Can references be stored anywhere | Only in views | The simplicity of Python | A few valid programs are rejected | Indices, `Shared` |
| Implicit deep copies | Never; only plain data (`Plain`) is copied, bit by bit | Predictable performance | Seven more characters: `.copy()` | — |
| Integer overflow | Checked in **every** build mode | Safety | Tight integer loops are a little slower, and some sums cannot be vectorized | Wrapping `+%` `-%` `*%` |
| Out-of-bounds indices | Always checked | Safety | A few branches | `get_unchecked` in `unsafe` |
| Semantics of debug and release | Identical; only the speed differs | Safety | No free speedup from “release turns checks off” | The same |
| Exceptions or error codes | Errors are values; `raise` and `?` are syntax | The semantics of Rust, the vocabulary of Python | Signatures need a `!` | `panic`, for bugs |
| Can a panic be caught | No; a panic is a bug and ends the process | Simplicity and performance | No fault isolation within a process | Several processes, as `heng test` does |
| Generics: templates or erasure | Monomorphized, but checked **where they are defined** | The speed of C++, the errors of Rust | Code size, compile time | `dyn` |
| Boilerplate | Derived automatically, generated when used | The convenience of Python | A new field can quietly change whether a type is `Plain` | An explicit `impl` |
| What `/` means | True division; integer division is `//` | Python | Not what C programmers expect | — |
| `s.len()` | Bytes, in O(1) | Predictable performance | `"é".len() == 2` | `s.chars().len()` |
| Braces or indentation | Indentation | Python | Care when pasting | `heng fmt` |
| Can closures modify captured variables | No | Safe parallelism | Accumulating takes a loop | `for`, `Cell`, `Mutex` |
| Macros | None | Good tools | One means of abstraction less | Generics and deriving |
| Scripts that run when a package is installed | Never | A safe supply chain | Native libraries must be installed beforehand | `extern fn` |

## 5. What it does not do

The character of a language comes more from what it does not do:

* **No null pointers**, only `T?`.
* **No hidden allocations**: whatever allocates in the standard library either says so in its name (`copy`, `push`, `Box`) or is common knowledge (`+` on strings). `heng cost file.heng` lists every place.
* **No inheritance**. Composition and traits.
* **No mutable global variables**.
* **No two ways to do it**: one kind of string, one dynamic array, one conditional expression, one way to format.

## 6. How this design is put to the test

Slogans are cheap. These can be proved wrong, and the repository has something for each of them:

1. **The standard library is written in Heng** (`std/`). If the language falls short, it shows here first.
2. **Programs that must not compile** (`tests/fail/`): every safety promise has a program that must be rejected.
3. **Benchmarks** (`bench/`): the same algorithms as in C++, Rust and Python, with the good and the bad both in the performance report.
4. **`heng cost`** turns “visible costs” into a tool instead of a matter of style.

## 7. Looking back

The choices above were made before any of it was built. With the compiler and the standard library written, they can be held against real code. The figures come from the standard library: 30 files, about 7200 lines, 1330 functions.

**What we got right**

* **Looking is the default.** Not counting `self`, there are 1200 parameters. 1016 of them (85%) need nothing at all, 99 are `own` and 85 are `mut`. The most common case really is the shortest.
* **No lifetimes.** 113 functions return a borrow. For 82 of them the default rule is enough, and only 31, or 2% of all functions, say where it comes from. In the examples and benchmarks there is not a single one.
* **Checks are always on.** Removing every bounds and overflow check gains 5% on average; see the [performance report](5-performance.md#4-what-the-safety-checks-cost).

**Where we changed our minds**

* **Iterating over plain elements gives values.** At first `xs.iter()` gave borrows for every kind of element. That was the most uniform rule, but collecting from a `List[int]` then gave a `List[ref int]`, which can be neither returned nor stored, and we kept tripping over it while writing the standard library. Now plain elements such as integers and coordinates come as values. The meaning is the same: for an integer, looking at it and noting it down are the same thing, and both are free.
* **Structs exchanged with C need `@c_layout`.** The compiler reorders fields to save memory. It can tell that by itself, so it is invisible. Once a struct crosses the boundary to C, its layout becomes a contract and has to be stated once.
* **Recognizing other languages.** “Expected `:`” does not help somebody who has just come from Python or Rust. Now `def`, `&&` or `List<int>` get an error that shows how to write it in Heng, and most of them can be fixed automatically.

**What we are still not happy with**

* There are no mutable slices: a `mut` parameter is always the whole list, and working on part of it in place means passing indices.
* The borrow checker looks at signatures only and now and then rejects a safe program. That takes one more `.copy()`, or indices.
* There is no formal proof that the borrow checker is correct. We attack it with random programs and purpose-built counterexamples. Every hole we found is fixed and has a test, but we cannot claim that there are no others.
* Every build goes through LLVM: checking a small program takes a few dozen milliseconds, an optimized build about half a second.
* There is no async, so a large number of simultaneous connections takes threads for now.
