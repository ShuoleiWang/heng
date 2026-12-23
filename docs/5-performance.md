# Performance report

[简体中文](zh-CN/5-performance.md)

**In short**: numeric loops, large numbers of small objects and text processing are in the same league as C++ and Rust, sometimes faster and sometimes slower, mostly within 20%. Sorting takes twice as long as in Rust. The same algorithms run 5 to 67 times faster than in Python. The bounds and overflow checks that are always on cost 5% on average.

**Contents**: [How it was measured](#1-how-it-was-measured) · [Compared with C++, Rust and Python](#2-compared-with-c-rust-and-python) · [Memory, compile time, program size](#3-memory-compile-time-program-size) · [What the safety checks cost](#4-what-the-safety-checks-cost) · [The standard library compared with Python](#5-the-standard-library-compared-with-python) · [What abstraction costs](#6-what-abstraction-costs) · [The price of each operation](#7-the-price-of-each-operation) · [How to write fast code](#8-how-to-write-fast-code) · [Where it is slow](#9-where-it-is-slow)

## 1. How it was measured

* The machine is a virtual machine with 4 cores (Intel Xeon, 2.1 GHz) and Ubuntu 24.04.
* Compiler options: `heng build --release` for Heng; `clang++ -O2 -std=c++20` for C++ (clang 18; with `-O3`, every difference is within the noise); `rustc -O` for Rust (1.97). Optimized Rust does not check for integer overflow by default, and Heng always does, so there is a separate column for Rust with overflow checks. Python is 3.13.
* Every program uses the same algorithm and the containers of the respective standard library, and the output must be identical to the letter.
* Virtual machines are noisy: the same program, run 20 times in a row, took 0.132 seconds at best, 0.171 in the median and 0.204 at worst. So the versions in the different languages took turns for 20 rounds, and the fastest run of each counts. Even so, **differences of about 10% mean little**: at another time, `spectral` was 11% faster in Heng than in C++; in the table below it is 12% slower, and the source had not changed.
* The sections were measured at different times. Absolute times can only be compared within one table.

The sources are in `bench/`, a few dozen lines each. To measure again:

```bash
python3 bench/run.py --repeat 20 --markdown
```

## 2. Compared with C++, Rust and Python

In parentheses, time relative to Heng: above 1 is slower than Heng, below 1 is faster. Python ran with smaller inputs, and its factor is for inputs of the same size.

| Program | What it tests | Heng | C++ | Rust | Rust with overflow checks | Python (same size) |
|---|---|---|---|---|---|---|
| nbody | Floats, struct fields | 0.193 s | 0.216 s (1.12×) | 0.163 s (0.84×) | 0.187 s (0.97×) | 67× |
| spectral | Nested loops, integer division | 0.210 s | 0.184 s (0.88×) | 0.184 s (0.88×) | 0.201 s (0.96×) | 64× |
| fannkuch | Indexing small arrays | 0.192 s | 0.202 s (1.05×) | 0.189 s (0.98×) | 0.199 s (1.04×) | 20× |
| sieve | Strided writes to a large array | 0.350 s | 0.300 s (0.86×) | 0.361 s (1.03×) | 0.368 s (1.05×) | 26× |
| matmul | A vectorizable inner loop | 0.127 s | 0.129 s (1.02×) | 0.125 s (0.98×) | 0.127 s (1.00×) | 56× |
| trees | Allocating and freeing many small objects | 0.622 s | 0.797 s (1.28×) | 0.635 s (1.02×) | 0.706 s (1.13×) | 12× |
| sort | Sorting integers and structs | 0.928 s | 0.942 s (1.02×) | 0.465 s (0.50×) | 0.458 s (0.49×) | 11× |
| words | Splitting text, hash map | 0.207 s | 0.256 s (1.24×) | 0.196 s (0.95×) | 0.196 s (0.95×) | 5× |
| json_bench | Parsing and generating JSON | 1.167 s | — | — | — | 2× |

* **nbody, spectral, fannkuch and matmul** are tight numeric loops. All three languages go through LLVM, so there is little between them.
* **sieve** writes to a list of 50 million items in strides, so the time goes into memory. Checking the indices has no measurable cost (see section 4).
* **trees** builds and frees binary trees over and over, and spends nearly all its time allocating memory. Heng uses the allocator of the system too. There is no garbage collection; memory is freed right at the end of the scope.
* **sort**: all of them use a stable sort. Heng has a merge sort, on a par with `std::stable_sort` in C++. The driftsort in Rust's standard library is twice as fast, which is the largest gap at the moment.
* **words** reads a file, splits it into words and counts them in a hash map. `Map` in Heng and `HashMap` in Rust both use open addressing, while `unordered_map` in C++ allocates every entry separately. `Map` also guarantees to iterate in insertion order.
* **json_bench** parses a JSON file of 24 MB and writes it back. The core of Python's `json` module is written in C, so the factor is small. The standard libraries of C++ and Rust have no JSON, so this row compares with Python only.

## 3. Memory, compile time, program size

Peak memory (MB):

| Program | Heng | C++ | Rust | Rust with overflow checks |
|---|---|---|---|---|
| nbody | 2 | 4 | 2 | 2 |
| spectral | 2 | 4 | 2 | 2 |
| fannkuch | 2 | 4 | 2 | 2 |
| sieve | 50 | 51 | 50 | 50 |
| matmul | 13 | 15 | 13 | 13 |
| trees | 34 | 36 | 34 | 34 |
| sort | 155 | 141 | 124 | 124 |
| words | 31 | 32 | 29 | 29 |
| json_bench | 434 | — | — | — |

There is no garbage collection and there are no object headers, so memory use is much the same as in C++ and Rust. What sorting uses in addition is the temporary space for merging.

Time from source to optimized program (seconds, without the cache), and the size of the program (KB):

| Program | Heng | C++ | Rust | Rust with overflow checks |
|---|---|---|---|---|
| nbody | 0.40 s / 60 | 0.42 s / 15 | 0.22 s / 468 | 0.20 s / 468 |
| spectral | 0.45 s / 58 | 0.40 s / 16 | 0.20 s / 466 | 0.20 s / 465 |
| fannkuch | 0.38 s / 58 | 0.39 s / 16 | 0.19 s / 440 | 0.18 s / 441 |
| sieve | 0.35 s / 58 | 0.40 s / 15 | 0.17 s / 439 | 0.17 s / 440 |
| matmul | 0.45 s / 59 | 0.35 s / 16 | 0.25 s / 467 | 0.28 s / 467 |
| trees | 0.34 s / 57 | 0.55 s / 16 | 0.17 s / 441 | 0.17 s / 442 |
| sort | 0.52 s / 63 | 0.68 s / 31 | 0.32 s / 459 | 0.31 s / 460 |
| words | 0.53 s / 64 | 0.81 s / 23 | 0.35 s / 471 | 0.34 s / 472 |
| json_bench | 1.10 s / 101 | — | — | — |

Heng's own front end takes only a few dozen milliseconds of its compile time; the rest is LLVM optimizing. While developing, you do not have to wait for that: `heng check` runs the front end only and takes a few dozen milliseconds for a small program, and so does building a program that has not changed. Programs in Heng and C++ link the C (and C++) library of the system dynamically, whereas Rust links its standard library into the program, so its files are larger.

## 4. What the safety checks cost

Heng checks for out-of-bounds indices and integer overflow in every build mode, and no option turns that off. To find out the cost, we built a separate compiler just for measuring that can leave out either check. The four versions took turns for 16 rounds, and the fastest run counts:

| Program | All checks (normal) | No overflow checks | No bounds checks | No checks |
|---|---|---|---|---|
| nbody | 0.242 s | 1.00× | 1.03× | 1.00× |
| spectral | 0.253 s | 0.89× | 0.99× | 0.89× |
| fannkuch | 0.271 s | 0.99× | 0.93× | 0.91× |
| sieve | 0.317 s | 1.00× | 1.03× | 0.96× |
| matmul | 0.127 s | 0.93× | 1.01× | 1.02× |
| trees | 0.729 s | 0.98× | 1.04× | 0.94× |
| sort | 1.179 s | 1.01× | 1.02× | 1.00× |
| words | 0.207 s | 1.02× | 1.02× | 0.93× |
| json_bench | 1.238 s | 0.93× | 1.04× | 0.90× |
| **Geometric mean** | | **0.97×** | **1.01×** | **0.95×** |

Without either check, programs are only 5% faster on average, and 11% at most. The cost of checking indices drowns in the noise (some programs even get “slower” without it, which is just jitter); what can be seen comes mainly from overflow checks.

There are several reasons why it is so little. The failing branch almost never happens, so the processor predicts it correctly. Iterating with `for x in xs` needs no checks to begin with. LLVM can prove some of the checks redundant. And the code that reports the error sits at the end of the program, out of the instruction cache of hot loops.

There is one case where the cost is noticeable: overflow checks get in the way of automatic vectorization. When all data is in the cache and the loop body is only an addition or multiplication or two, `+%` and `*%` are faster; see [section 8](#8-how-to-write-fast-code).

## 5. The standard library compared with Python

Most of these are written in C in Python. In Heng, the whole standard library is written in Heng. They took turns for 3 rounds, and the fastest run counts:

| Operation | Heng | Python | Python ÷ Heng |
|---|---|---|---|
| Parse JSON | 290.4 ms | 349.9 ms | 1.2× |
| Parse JSON into structs | 475.1 ms | 608.4 ms | 1.3× |
| Write JSON | 74.5 ms | 223.5 ms | 3.0× |
| Write JSON from structs | 71.2 ms | 236.5 ms | 3.3× |
| Regex `u99999@` | 6.3 ms | 18.1 ms | 2.9× |
| Regex `\w+@\w+\.com` | 72.5 ms | 532.1 ms | 7.3× |
| Regex `\d+\.\d+` | 70.0 ms | 361.7 ms | 5.2× |
| Regex `"id":(\d+),"name":"(\w+)` | 82.0 ms | 72.1 ms | 0.9× |
| Sort a million integers | 33.7 ms | 219.2 ms | 6.5× |
| Sort a million strings | 335.5 ms | 553.3 ms | 1.6× |
| Put a million integers in a hash map and look them up | 85.1 ms | 352.7 ms | 4.1× |
| Split text at whitespace | 86.8 ms | 190.8 ms | 2.2× |
| Iterate over the lines of a text | 3.9 ms | 46.0 ms | 11.7× |
| Replace strings | 12.7 ms | 26.1 ms | 2.1× |
| Format a million times | 32.1 ms | 119.5 ms | 3.7× |
| SHA-256 | 153.2 ms | 21.2 ms | 0.1× |

Input: 200,000 records in 24 MB of JSON, and 25 MB of text. To measure again:

```bash
python3 bench/run.py --library
```

## 6. What abstraction costs

Iterators are lazy and expand into loops at compile time. The same computation written with iterators and as a loop by hand, both compiled with `--release`, on 2 million items, fastest of 25 runs:

| Computation | Iterator | Hand-written loop | Iterator ÷ loop |
|---|---|---|---|
| Select, transform, sum: `filter` `map` `sum` | 2.49 ms | 2.42 ms | 1.03 |
| Pair up two lists: `zip` `map` `sum` | 1.53 ms | 1.60 ms | 0.95 |
| Select with an index: `enumerate` `filter` | 1.31 ms | 1.19 ms | 1.10 |
| Maximum: `map` `max` | 2.51 ms | 2.33 ms | 1.08 |
| Over characters: `chars` `filter` `count` | 1.20 ms | 0.99 ms | 1.21 |
| Every n-th: `step` `take_while` | 0.73 ms | 0.92 ms | 0.79 |
| Comprehension: `[x + 1 for x in xs if …]` | 1.35 ms | 1.35 ms | 1.00 |

In five of the seven there is no measurable difference, one is faster, and the one with `chars` and `filter` is 20% slower.

Generics get one copy per type at compile time, without indirect calls. Only `dyn` and closures stored in variables need indirect calls, and both are visible in the code.

## 7. The price of each operation

“Visible costs” also takes knowing roughly how much. These were measured on the same machine and include a fraction of a nanosecond for the loop itself:

| Operation | Each |
|---|---|
| Read an element of a list (random position, in the cache) | 0.5 ns |
| Call a closure through a variable, always the same one | 1.4 ns |
| The same, alternating irregularly between three closures | 11.8 ns |
| Call a method of a `dyn`, always of the same type | 1.7 ns |
| The same, with two types mixed irregularly | 7.2 ns |
| `xs.push(1)` | 2.7 ns |
| Look up an integer key in a hash map of 1024 entries | 7.8 ns |
| Look up an integer key among a million (mostly not in the cache) | 16.5 ns |
| Look up a short string among 1024 | 14.3 ns |
| Add an owner to a `Shared` and remove it | 12.0 ns |
| Lock a `Mutex` without contention | 28.4 ns |
| `Box(x)`: allocate, and free after use | 32.5 ns |
| Copy a short string, and free it after use | 39.5 ns |
| `f"name{k}"`: format into a new string | 59.3 ns |
| Copy a list of 1000 integers | 91.1 ns |
| Start a thread and wait for it to finish | 34.2 µs |

```bash
heng run --release bench/costs.heng
```

`heng cost file.heng` shows where a program allocates, copies and calls indirectly; see [Tools](4-tools.md#3-seeing-the-cost-heng-cost).

## 8. How to write fast code

How much difference it makes to write the same thing another way (also measured by `bench/costs.heng`):

| Code | Time |
|---|---|
| Count words in a `Map[str, int]` with `w.copy()` as the key | 34.0 ms |
| Borrow the keys from the text: `Map[ref str, int]` | 20.1 ms |
| Build a string of 100 KB piece by piece: `s = s + w` | 16.6 ms |
| Append in place: `s += w` | 68.8 µs |
| Look for something in a list of 2000 elements 2000 times: `xs.contains(x)` | 2.0 ms |
| Put them in a set first: `xs.iter().to_set()` | 39.0 µs |
| Sum the areas of a million shapes in a `List[dyn Shape]` | 5.2 ms |
| With a fixed set of kinds, use an enum: `List[Figure]` | 1.2 ms |
| Sum the squares of 1000 integers 1000 times: `s += x * x` | 516.7 µs |
| When overflow does not matter: `s +%= x *% x` | 363.5 µs |
| 64 independent computations: `jobs.iter().map(heavy)` | 17.0 ms |
| Spread over 4 threads: `thread.par_map(jobs, heavy)` | 4.4 ms |

* **Borrow instead of copying.** For keys, words and lines that are only needed for a while, storing a `ref str` is enough, as long as the text is still there.
* **Modify in place instead of making something new each time.** `s = s + w` copies everything so far every time, which grows with the square of the length.
* **Choose the container first.** For repeated lookups, use a `Set` or `Map`.
* **Use an enum when the kinds are fixed.** `dyn` is for kinds that are open and extended by others: its contents are scattered over the heap, and calls cannot be inlined.
* **Use `+%` and `*%` where overflow does not matter**, for example in hashes and checksums. There, wrapping is exactly what you want.
* **Spread independent work over threads**: `thread.par_map`, `par_for` and `par_each` can borrow local variables directly.
* For programs that only run on your own machine, `heng build --release --native` allows all instructions of this machine.

What you need not do: reserving capacity in advance (`List.with_capacity`) makes no measurable difference, and rewriting iterators as loops gains next to nothing (see [section 6](#6-what-abstraction-costs)).

Keeping small values together saves memory too. The compiler reorders struct fields to reduce gaps, and `T?` avoids extra space where it can:

| Type | Size | | Type | Size |
|---|---|---|---|---|
| `int`, `float`, `Box[T]`, `Box[T]?` | 8 bytes | | `str`, `str?`, `List[T]`, `List[T]?` | 24 bytes |
| `bool`, `bool?` | 1 and 2 bytes | | `ref str`, `ref List[T]` | 16 bytes |
| `int?` | 16 bytes | | `Map[K, V]` | 48 bytes |

## 9. Where it is slow

* **Sorting** takes twice as long as in Rust, for the reason given in section 2.
* **Regular expressions with groups** are about as fast as in Python; without groups they are 3 to 7 times faster.
* **SHA-256** is 7 times slower than in Python: Python calls OpenSSL, which uses special instructions of the processor, while Heng has an ordinary loop.
* **Parsing JSON** is only 20 to 30% faster than Python's implementation in C; writing it is 3 times faster.
* **Compiling** always goes through LLVM. An optimized build of a small program takes about 0.4 seconds, larger ones more than a second. There is no incremental compilation, only a cache for whole programs: an unchanged program is not compiled again.
* By default, only the basic instruction set of x86-64 is used. Unlike some C libraries, Heng does not pick an implementation for the processor at run time.
