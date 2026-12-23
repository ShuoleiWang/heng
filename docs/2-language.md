# The Heng language

[简体中文](zh-CN/2-language.md)

This document covers the whole language from beginning to end. For the reasons behind it, see [the design of Heng](1-design.md).

Every piece of code here is compiled and run by `cargo test --test docs`, and the output and errors after it are real. The code blocks are marked `janet` because GitHub does not know Heng and the highlighting of Janet comes closest.

**Contents**

1. [Getting started](#1-getting-started) · 2. [Numbers and arithmetic](#2-numbers-and-arithmetic) · 3. [Names: let, var, const](#3-names-let-var-const) · 4. [Control flow](#4-control-flow) · 5. [Functions](#5-functions) · 6. [Text](#6-text) · 7. [Containers and iteration](#7-containers-and-iteration) · 8. [Structs](#8-structs) · 9. [Enums and pattern matching](#9-enums-and-pattern-matching) · 10. [Ownership](#10-ownership) · 11. [May be missing, may fail](#11-may-be-missing-may-fail) · 12. [Closures](#12-closures) · 13. [Traits and generics](#13-traits-and-generics) · 14. [Heap, sharing and cleanup](#14-heap-sharing-and-cleanup) · 15. [Concurrency](#15-concurrency) · 16. [Modules and packages](#16-modules-and-packages) · 17. [Tests](#17-tests) · 18. [unsafe and C](#18-unsafe-and-c) · 19. [Appendix](#19-appendix)

---

## 1. Getting started

```janet
print("Hello, Heng")

let name = "world"
for i in 1..=3:
    print(f"{i}. Hello, {name}")
```
```text
Hello, Heng
1. Hello, world
2. Hello, world
3. Hello, world
```

Save it as `hello.heng` and run `heng hello.heng` (the same as `heng run hello.heng`). A file can contain statements directly, or a `fn main():`; choose one of the two.

* Indentation shows the structure, 4 spaces per level. A single statement can follow the colon on the same line.
* `#` starts a comment. `##` above a declaration is its documentation, shown by the editor on hover and by `heng doc`.
* A statement ends with the line; there are no semicolons. Inside brackets, lines can break anywhere. Outside of them, when the next line is indented further, a binary operator at the end of a line or `and`/`or`/`else`/`elif` at the beginning of the next joins the two. A `.method` at the beginning of a line always continues the previous one, and so does a `\` at the end.
* `heng fmt` formats the code. It has no options.

## 2. Numbers and arithmetic

| Type | |
|---|---|
| `int` | 64-bit signed integer, the usual choice; also called `i64` |
| `i8` `i16` `i32` `u8` `u16` `u32` `u64` | Integers of a given width |
| `float` | 64-bit floating point, also called `f64`; there is `f32` too |
| `bool` | `true` and `false` |
| `char` | One Unicode character, written `'é'` |

```janet
print(7 / 2, 7 // 2, -7 // 2, -7 % 3, 2 ** 10)
print(1_000_000, 0xFF, 0b1010, 6.02e23, 200u8)
print(1 + 0.5, int(3.9), float(3), int.parse("42")?)
print(0b1100 & 0b1010, 0b1100 | 0b1010, 0b1100 ^ 0b1010, ~0, 1 << 10)
let x = 7
print(0 < x < 10, x > 5 and not x == 6, x.max(9), (-x).abs())
```
```text
3.5 3 -4 2 1024
1000000 255 10 6.02e23 200
1.5 3 3.0 42
8 14 6 -1 1024
true true 9 7
```

* `/` always gives a fraction; `//` rounds down; the result of `%` has the sign of the divisor, so `-7 % 3` is 2.
* **Overflow is an error**, in debug builds and optimized builds alike. For wrapping, write `+%`, `-%`, `*%`; to handle it yourself, use `checked_add` (which gives an `int?`) or `saturating_add`.
* Integers mix directly with floats (giving a `float`). All other conversions have to be written: `T(x)` checks whether the value fits, and `x as T` simply cuts it off.

```janet exit=101
let big = u8(300)
print(big)
```
```text
panic: value does not fit in `u8`
  --> example.heng:1:11
```

* Comparisons can be chained: `0 <= i < n`. The logical operators are `and`, `or` and `not`.
* A condition must be a `bool`. Nothing counts as true just because it is not zero: write `if xs.len() > 0:` or `if not xs.is_empty():`.

## 3. Names: let, var, const

```janet
const LIMIT: int = 100          # computed at compile time or on first use; needs a type unless it is a literal

let greeting = "hello"          # a name that cannot be changed
var count = 0                   # a box that can
count += 1
var (a, b) = (1, 2)             # takes a tuple apart
a, b = b, a + b                 # assigns together: the right side is computed first
var xs: List[int] = []          # state the type where it cannot be inferred
xs.push(count)
print(greeting, count, a, b, xs, LIMIT)
```
```text
hello 1 2 3 [1] 100
```

* `let` gives a value a name. When the right side already has an owner (as in `let n = user.name`), the name is only an **alias**, and nothing is copied or moved. When the right side has just been computed, the name is the owner.
* `var` is a box of its own, so the value has to be moved in (plain values are copied, see [Ownership](#10-ownership)).
* A declaration needs an initial value. A new `let` can reuse a name within the same scope.
* When assigning together, the left side can contain variables, fields and indices, and `_` drops an item. The right side can also be a function that returns a tuple: `(self.x, _) = f()`.
* There are no mutable global variables. For state that really has to be shared globally, use `const` with a `Mutex` or `Atomic`. All threads can see constants, so what is limited to one thread, such as `Cell`, cannot go in there.

The compiler points out unused variables, and any `var` that could be a `let`. Start a name with `_` when it is unused on purpose.

## 4. Control flow

```janet
fn sign(n: int) -> str:
    if n < 0: "negative"
    elif n == 0: "zero"
    else: "positive"

let n = 5
let size = if n > 3: "big" else: "small"    # if is an expression
print(sign(-2), size)

var total = 0
for i in 0..10:                             # without 10; 0..=10 includes it
    if i % 2 == 0: continue
    if i > 7: break
    total += i
print(total)

var k = 1
while k < 100: k *= 3
print(k, (0..10).step(3).collect(), (0..3).rev().collect())
```
```text
negative big
16
243 [0, 3, 6, 9] [2, 1, 0]
```

The value of a block is the value of its last statement; this holds for `if`, `match` and function bodies. To leave early, write `return`.

The forms with patterns:

```janet
let ages = {"Ada": 12, "Grace": 9}

if let Some(a) = ages.get("Ada"): print("Ada", a)

fn half(s: str) -> int:
    let Ok(n) = int.parse(s) else: return -1     # has to leave when it does not match
    n // 2
print(half("10"), half("x"))

var stack = [1, 2, 3]
while let Some(top) = stack.pop(): print(top, end=" ")
print()
```
```text
Ada 12
5 -1
3 2 1
```

For `match`, see [Enums and pattern matching](#9-enums-and-pattern-matching).

## 5. Functions

```janet
## The discounted price (`##` is documentation)
fn price(base: float, discount: float = 0.0, round_up: bool = false) -> float:
    let p = base * (1.0 - discount)
    if round_up: p.ceil() else: p

print(price(80.0), price(80.0, 0.15), price(9.9, round_up=true))

fn show_all(items: List[str]):          # no `->`: returns nothing
    fn line(i: int, s: str): print(f"{i}: {s}")     # functions can contain functions
    for i, s in items.enumerate(): line(i, s)
show_all(["one", "two"])
```
```text
80.0 68.0 10.0
0: one
1: two
```

* Signatures must have types; everything in the body is inferred.
* Parameters can have default values, which are computed anew for each call. Arguments can be given by name, and no positional argument may follow a named one.
* Parameters are read-only borrows by default. Write `mut` to modify and `own` to take; see [Ownership](#10-ownership).
* Functions that never return are marked `-> never`, such as `panic` and `os.exit`.

## 6. Text

There is one kind of string, `str`: for literals, slices, and what is put together at run time. Its contents are always valid UTF-8.

```janet
let s = "Héng"
print(s.len(), s.chars().len())         # bytes, characters
print(s[0..3], s[3..], s.upper(), s.contains("ng"))
for c in "né": print(c, c.code(), end="; ")
print()
print("a,b,,c".split(",").collect(), "  x ".trim(), ["one", "two"].join(", "))
print("first line\nsecond line".lines().map(l => l.len()).collect())
```
```text
5 4
Hé ng HÉNG true
n 110; é 233; 
["a", "b", "", "c"] x one, two
[10, 11]
```

`s.len()` is the number of bytes, and slices use byte positions too (both are O(1)). Cutting through the middle of a character panics. To work with characters, use `chars()` and `char_indices()`. `s[i]` is a single byte (`u8`), which can be compared with a character literal directly: `s[0] == 'H'`.

**f-strings** put expressions into text:

```janet
let (name, x) = ("π", 3.14159265)
print(f"{name} = {x:.3f}, that is {0.256:.1%}, {x=:.2}")
print(f"[{42:>6}] [{42:<6}] [{42:^6}] [{42:06}] [{name:*^5}]")
print(f"{255:x} {255:#b} {1234567:,} {-5:+} {{braces}}")
```
```text
π = 3.142, that is 25.6%, x=3.14
[    42] [42    ] [  42  ] [000042] [**π**]
ff 0b11111111 1,234,567 -5 {braces}
```

The format after the colon is `[[fill]align][+][0][width][,][.precision][type]`, with `<` `^` `>` for the alignment and `x X b o e f g %` as types. `print` puts a space between the values and a line break at the end; both can be changed: `print(a, b, sep="", end="")`.

Other forms: `r"\d+"` does not process escapes. Triple quotes can span lines, and their common indentation is removed. The two can be combined as `r"""…"""`, which can contain `"` directly:

```janet
let text = """
    first line
      indented by two
    last line"""
print(text)
print(r"C:\new", "a tab\there", "\u{e9}", r"""id="\d+" class""")
```
```text
first line
  indented by two
last line
C:\new a tab	here é id="\d+" class
```

## 7. Containers and iteration

```janet
var xs = [3, 1, 2]
xs.push(5)
xs.sort()
print(xs, xs[0], xs[-1], xs[1..3], xs.len(), 5 in xs)

var ages = {"Ada": 12, "Grace": 9}
ages["Alan"] = 10
ages["Ada"] += 1
print(ages, ages["Ada"], ages.get("Linus") ?? 0, "Grace" in ages)
for name, age in ages: print(name, age, end="; ")
print()

let seen = {1, 2, 3}
print(seen | {9}, seen - {1}, (1, "a tuple", true).1)
```
```text
[1, 2, 3, 5] 1 5 [2, 3] 4 true
{"Ada": 13, "Grace": 9, "Alan": 10} 13 0 true
Ada 13; Grace 9; Alan 10; 
{1, 2, 3, 9} {2, 3} a tuple
```

* The literals for `List`, `Map` and `Set` are `[…]`, `{key: value}` and `{…}`. An empty `Map` is `{}` (its type must be inferable), and an empty `Set` is `Set()`.
* An index out of bounds and a missing key panic. When you are not sure, use `get`, which returns a `T?`. `xs[-1]` is the last element.
* `xs[a..b]` is a **slice**: nothing is copied, its type is still `List`, and it borrows the original list. `xs[1..]` and `xs[..2]` leave out one end. An end written as a negative literal counts from the back: `xs[-2..]` is the last two, and `xs[..-1]` is everything but the last.
* `Map` and `Set` iterate in insertion order.
* Double-ended queues, priority queues and counting are in [`std.collections`](6-library.md).

**Comprehensions**:

```janet
let squares = [x * x for x in 0..5]
let odd = [x for x in squares if x % 2 == 1]
let pairs = [(a, b) for a in 0..3 for b in 0..a]
print(squares, odd, pairs)
print({w: w.len() for w in ["ab", "c"]}, {x % 3 for x in 0..10})
```
```text
[0, 1, 4, 9, 16] [1, 9] [(1, 0), (2, 0), (2, 1)]
{"ab": 2, "c": 1} {0, 1, 2}
```

**Iterators** are lazy. They expand into loops at compile time, are about as fast as loops written by hand, and create no lists along the way. At the end, gather the items with `.collect()`, `.to_set()` or `.to_map()`, or get a result directly with methods such as `sum`, `count` and `any`:

```janet
let words = ["apple", "fig", "banana", "kiwi"]
let long = words.iter().filter(w => w.len() > 3).map(w => w.upper()).collect()
print(long)
print(words.iter().map(w => w.len()).sum(), words.iter().any(w => w == "fig"))
for i, w in words.enumerate(): if i < 2: print(i, w)
for a, b in words.zip([1, 2]): print(a, b)
print(words.iter().max_by(w => w.len()), (1..=4).iter().fold(1, (a, b) => a * b))
```
```text
["APPLE", "BANANA", "KIWI"]
18 true
0 apple
1 fig
apple 1
fig 2
Some("banana") 24
```

Sorting is stable. `sort_by` sorts by a key, which can be a tuple, and can be a mere borrow (without a copy):

```janet
struct Person:
    name: str
    age: int
var people = [Person("Carol", 30), Person("Alice", 25), Person("Bob", 30)]
people.sort_by(p => (-p.age, ref p.name))       # oldest first, then by name
for p in people: print(p.name, p.age)
```
```text
Bob 30
Carol 30
Alice 25
```

A `for` over a container only **looks** at the elements: plain values such as numbers come as values, others as borrows. Write `mut` to modify them and `own` to take them:

```janet
var xs = [1, 2, 3]
for x in mut xs: x *= 10
print(xs)
var out: List[str] = []
for s in own ["one", "two"]: out.push(s + "!")
print(out)
```
```text
[10, 20, 30]
["one!", "two!"]
```

## 8. Structs

```janet
struct Point:
    x: float
    y: float = 0.0          # a default value

    fn origin() -> Self: Self(0.0)                          # without self: called on the type
    fn length(self) -> float: (self.x ** 2 + self.y ** 2).sqrt()
    fn shift(mut self, dx: float): self.x += dx             # modifies itself

var p = Point(3.0, y=4.0)
p.shift(dx=1.0)
print(p, p.length(), Point.origin() == Point(0.0))
```
```text
Point(x=4.0, y=4.0) 5.656854249492381 true
```

* The name of the type with the values of the fields makes a value, by position or by name.
* Printing, comparison (`==`, `<`), hashing and `.copy()` are automatic and need no declaration. To define your own, write `impl Show for Point: …`.
* Fields and methods whose names start with `_` are visible only in the file that defines them.
* Methods can also go into `impl Point:`, apart from the struct. Only types of your own package can get methods.

When construction needs a check or a computation, define a static method `new`, and `Type(…)` calls it. `Self(…)` always constructs from the fields:

```janet
struct Temperature:
    _kelvin: float
    fn new(celsius: float) -> Self:
        assert celsius >= -273.15, "below absolute zero"
        Self(celsius + 273.15)
    fn celsius(self) -> float: self._kelvin - 273.15

print(f"{Temperature(25.0).celsius():.1f}")
```
```text
25.0
```

## 9. Enums and pattern matching

Every variant of an enum can carry data of its own:

```janet
enum Shape:
    Circle(r: float)
    Rect(w: float, h: float)
    Empty

fn area(s: Shape) -> float:
    match s:
        case Circle(r): 3.14 * r * r
        case Rect(w, h) if w == h: w * w        # with a condition
        case Rect(w, h): w * h
        case Empty: 0.0

print(area(Shape.Circle(1.0)), area(Shape.Rect(2.0, 3.0)), Shape.Rect(1.0, h=2.0))
```
```text
3.14 6.0 Rect(w=1.0, h=2.0)
```

To construct one, write its full name, `Shape.Circle(…)`; in a pattern, just the name of the variant. In a `match`, a capitalized name refers to an existing variant or constant, and a lower-case name is a new variable. A `match` has to cover all cases, and the compiler says which one is missing:

```janet fail=E0303
enum Light:
    Red
    Yellow
    Green
fn next(l: Light) -> Light:
    match l:
        case Red: Light.Green
        case Green: Light.Yellow
```
```text
error[E0303]: this match does not cover every case: `Yellow` is missing
  --> example.heng:6:11
  |
6 |     match l:
  |           ^
  = help: add `case Yellow:` or a catch-all `case _:`
1 error found
```

Everything a pattern can be:

```janet
fn kind(x: (int, char)) -> str:
    match x:
        case (0, _): "zero"                             # a literal, anything
        case (1 | 2 | 3, _): "one to three"             # one of several
        case (..0, _): "negative"                       # ranges: ..0, 4..=9, 100..
        case (100.., c) if c.is_upper(): f"large, {c}"  # names a part, with a condition
        case (n, 'a'..='z'): f"{n} and a lower-case letter"
        case _: "something else"
for x in [(0, 'x'), (2, 'x'), (-5, 'x'), (200, 'Q'), (50, 'k'), (50, '?')]: print(kind(x), end="; ")
print()

struct User:
    name: str
    age: int
let u = User("Ada", 12)
match u:
    case User(name, age=0..18): print(name, "is a minor")     # structs by their fields
    case User(name, _): print(name)
match "stop":
    case "start" | "continue": print("go")
    case other: print("received", other)
```
```text
zero; one to three; negative; large, Q; 50 and a lower-case letter; something else; 
Ada is a minor
received stop
```

The names in a match only **look** at the contents. Write `match mut x:` to modify them and `match own x:` to take them out. `if let` and `while let` can do the same: `if let Some(v) = own x:`.

## 10. Ownership

Every value has exactly one owner. When the owner goes out of scope, the value is freed, be it memory, a file or a lock. No garbage collection is needed, and nothing has to be freed by hand.

### 10.1 Look, modify, take

Parameters have three conventions, and `for`, `match` and closure parameters use the same three words:

```janet
fn total(xs: List[int]) -> int: xs.iter().sum()         # look: borrowed to read, cannot be modified
fn double(mut xs: List[int]): for x in mut xs: x *= 2   # modify: borrowed to modify
fn seal(own xs: List[int]) -> List[int]: xs + [0]       # take: belongs to the function from now on

var a = [1, 2]
print(total(a))
double(mut a)               # it will be modified, so the call says mut as well
print(a)
print(seal(a))              # a is handed over
```
```text
3
[2, 4]
[2, 4, 0]
```

What has been handed over can no longer be used:

```janet fail=E0400
let a = [1, 2]
let b = [a]                 # into another list: taken
print(a, b)
```
```text
error[E0400]: `a` was given away and can no longer be used
  --> example.heng:3:7
  |
2 | let b = [a]                 # into another list: taken
  |          - given away here
3 | print(a, b)
  |       ^ used here after the move
  = help: give away a copy instead: `.copy()`
1 error found
```

These count as taking: passing to an `own` parameter, putting into a container or field, returning from a function, and `var x = some_name`. Every other use is looking.

### 10.2 Copying

* **Plain** types (numbers, `bool`, `char`, and tuples, structs and enums made only of them) are copied automatically on assignment, which costs a few bytes.
* Nothing else is ever copied quietly. When you need another one, write `.copy()`.

```janet
let p = (1, 2.5)
var q = p                   # plain: copied automatically
q.0 = 9
let names = ["one", "two"]
var more = names.copy()     # a deep copy, and you can see it
more.push("three")
print(p, q, names, more)
```
```text
(1, 2.5) (9, 2.5) ["one", "two"] ["one", "two", "three"]
```

`heng cost file.heng` lists every allocation and deep copy in a program.

### 10.3 The rule of borrowing

There is just one: **nobody may modify while somebody is looking, and nobody else may look while somebody is modifying**. Most of the time you do not notice it, because a borrow ends after its last use:

```janet
var xs = [1, 2, 3]
let first = xs[0]           # a plain value: a copy, not a borrow
let view = xs[1..]          # borrows xs
print(first, view)          # the last use of view
xs.push(4)                  # so modifying it is fine here
print(xs)
```
```text
1 [2, 3]
[1, 2, 3, 4]
```

```janet fail=E0402
var names = ["one", "two"]
let first = names[0]        # borrows the first element of names
names.push("three")         # the list may move, and first would dangle
print(first)
```
```text
error[E0402]: cannot modify `names` while it is borrowed
  --> example.heng:3:1
  |
2 | let first = names[0]        # borrows the first element of names
  |             ----- borrowed here
3 | names.push("three")         # the list may move, and first would dangle
  | ^^^^^
4 | print(first)
  |       ----- `first` still uses the borrow here
  = help: if a snapshot is enough, copy it when it is borrowed: `.copy()`
1 error found
```

```janet fail=E0402
var xs = [1, 2, 3]
for x in xs:
    if x == 2: xs.push(20)
```
```text
error[E0402]: cannot modify `xs` while looping over it
  --> example.heng:3:16
  |
2 | for x in xs:
  |          -- borrowed here
3 |     if x == 2: xs.push(20)
  |                ^^
  = help: collect the changes first and apply them after the loop, or loop over a copy
1 error found
```

Different fields can be borrowed at the same time. Within one call, a value cannot be passed to a `mut` parameter and to another one as well, nor handed over twice.

### 10.4 Returning a borrow

A function can return something borrowed without copying it. The compiler has to know which parameter it comes from:

```janet
fn first_word(s: str) -> ref str: s.split(" ").next() ?? ""

fn longer(a: str, b: str) -> ref(a, b) str: if a.len() >= b.len(): a else: b

struct Config:
    items: Map[str, str]
    fn get(self, key: str) -> ref(self) str: self.items.get(key) ?? "none"

let line = "hello world"
print(first_word(line), longer("abc", "de"))
let c = Config({"color": "red"})
print(c.get("color"), c.get("size"))
```
```text
hello abc
red none
```

`ref T` is “a borrowed T”, used only for return types, local variables and the fields of views. `ref(a, b) T` states where it comes from. Without that, methods borrow from `self`, and other functions from the parameters that could contain what is returned. When a function says `ref(a)` and its body returns something from `b`, the compiler points it out.

A borrow that can be modified is returned as `mut T`:

```janet
struct Grid:
    width: int
    cells: List[int]
    fn at(self, p: (int, int)) -> ref int: self.cells[p.1 * self.width + p.0]
    fn at_mut(mut self, p: (int, int)) -> mut int: self.cells[p.1 * self.width + p.0]

var g = Grid(3, [0] * 6)
g[(1, 1)] = 7               # with at / at_mut defined, indexing works
g[(1, 1)] += 1
print(g[(1, 1)], g.cells)
```
```text
8 [0, 0, 0, 0, 8, 0]
```

**Only the signature decides how borrows flow.** A caller knows what the result borrows from without reading the body, and the body cannot do what the signature does not show, such as storing a borrow of one parameter in another:

```janet fail=E0409
struct Index:
    words: List[ref str]
fn add(mut ix: Index, s: str): ix.words.push(ref s)
```
```text
error[E0409]: a borrow of `s` is stored in `ix`, which may outlive it
  --> example.heng:3:23
  |
3 | fn add(mut ix: Index, s: str): ix.words.push(ref s)
  |                       ^
  = help: take ownership (`own s`) or store a copy
1 error found
```

The same goes for implementations of a trait. Code that calls through the trait sees only the signature in the trait, so an implementation may only return borrows that the trait mentions.

A local variable can be a borrow too, and can be pointed at something else:

```janet
struct Node:
    value: int
    next: Box[Node]?
fn last(head: Node) -> ref Node:
    var cur = ref head
    while let Some(n) = cur.next: cur = ref *n
    cur
print(last(Node(1, Some(Box(Node(2, None))))).value)
```
```text
2
```

It works the same way for a list of borrows:

```janet
let text = "the cat sat"
var words = [ref w for w in text.words()]
for w in mut words: w = ref w[1..]
print(words)
```
```text
["he", "at", "at"]
```

### 10.5 Taking a part

A struct that you own can be taken apart. A borrowed one cannot, because its owner would be left with a hole. In that case, `replace` puts in a new value and takes the old one, or use `take()` of `Option`:

```janet
struct Inbox:
    messages: List[str]
    draft: str?
    fn drain(mut self) -> List[str]: replace(mut self.messages, [])
    fn send(mut self) -> str?: self.draft.take()

var box = Inbox(["one", "two"], Some("a draft"))
print(box.drain(), box.send(), box)

let whole = Inbox(["three"], None)
let msgs = own whole.messages        # takes apart a value you own
print(msgs)
```
```text
["one", "two"] Some("a draft") Inbox(messages=[], draft=None)
["three"]
```

### 10.6 Views

A struct that contains borrows is called a **view**. It can be a local variable, a parameter, and be returned as the signature allows. It cannot live longer than what it borrows from, and it cannot be given to a thread of `thread.spawn` or packed into a `dyn`:

```janet
struct Parser:
    text: ref str
    at: int
    fn next_char(mut self) -> char?:
        let c = self.text[self.at..].chars().next()?
        self.at += c.len_utf8()
        Some(c)

let source = "né"
var p = Parser(source, 0)
while let Some(c) = p.next_char(): print(c, p.at)
```
```text
n 1
é 3
```

**`Cell`, `Mutex`, channels and global constants cannot hold borrows**: what is inside may be taken out and used from elsewhere at any time, and the compiler has no way to know whether the borrow is still valid then. Neither can `dyn`, because its type does not show what is borrowed inside. When generic values or closures go in, the caller who provides them is checked. If an error says that generic contents “may hold borrows”, adding `Send` to the bound requires that they do not.

```janet fail=E0412
struct Cache:
    last: Cell[ref str]
```
```text
error[E0412]: `Cell` cannot hold borrows: `Cell[ref str]`
  --> example.heng:2:5
  |
2 |     last: Cell[ref str]
  |     ^^^^
  = note: what is inside can be replaced through any read-only borrow, so the compiler could not keep track of what it borrows
  = help: store a copy, an index, or share ownership with `Shared[T]`
1 error found
```

Structures that refer to each other, such as graphs and doubly linked lists, use indices (a `List` and integer ids) or `Shared`; see [section 14](#14-heap-sharing-and-cleanup).

## 11. May be missing, may fail

### 11.1 `T?`

```janet
let xs = [10, 20]
let a = xs.get(5)                           # may be missing
print(a, a ?? 0, xs.get(1) ?? 0)
let name: str? = None
print(name.is_none(), name.map(n => n.len()) ?? -1)

fn middle(xs: List[int]) -> int?:
    let a = xs.first()?                     # returns None right away when there is none
    let b = xs.last()?
    Some((a + b) // 2)
print(middle([2, 4, 8]), middle([]))
```
```text
None 0 20
true -1
Some(5) None
```

There are no null pointers, and a `T?` has to be dealt with before it can be used: `??` gives a default, `?` passes it on to the caller, `if let`, `match` and `let … else` tell the cases apart, and `unwrap()` asserts that there is a value (and panics when there is none).

### 11.2 `T!`

A function that may fail returns `T!`. `raise` reports a failure, and `?` hands it to the caller:

```janet
fn parse_age(s: str) -> int!:
    let n = int.parse(s.trim())?
    if n < 0 or n > 150: raise f"unlikely age: {n}"
    n                                       # on success, simply the value

fn describe(s: str) -> str:
    match parse_age(s):
        case Ok(n): f"{n} years old"
        case Err(e): f"something is wrong: {e}"

print(describe(" 12 "), describe("abc"), describe("200"), sep="\n")
print(parse_age("x") ?? 18, parse_age("7").is_ok())
```
```text
12 years old
something is wrong: `abc` is not an integer
something is wrong: unlikely age: 200
18 true
```

* `T!` is `Result[T, Error]`; without a return value it is `()!`. The top level of a script and `fn main() -> ()!` can use `?` too: a failure prints the error and exits with code 1.
* A call that may fail cannot be ignored; `_ = f()` drops the result on purpose.
* `.context("reading the configuration")` adds a line of explanation. To turn a `T?` into an error: `x ?? raise "not found"`.
* When callers need to tell kinds of errors apart, use a type of your own: `T!E`.

```janet
enum LoadError:
    Missing(path: str)
    Broken(line: int)
fn load(path: str) -> int!LoadError:
    if path == "": raise LoadError.Missing(path.copy())
    if path.len() > 5: raise LoadError.Broken(3)
    path.len()
for p in ["", "a.txt", "long.txt"]:
    match load(p):
        case Ok(n): print("fine", n)
        case Err(Missing(_)): print("the file is missing")
        case Err(Broken(line)): print("line", line, "is broken")
```
```text
the file is missing
fine 5
line 3 is broken
```

### 11.3 panic

When the program itself is wrong (an index out of bounds, overflow, a failed assertion), it panics: it prints the location, and the process ends with exit code 101. A panic cannot be caught, because after a bug the state can no longer be trusted.

```janet exit=101
fn average(xs: List[int]) -> float:
    assert xs.len() > 0, "an empty list has no average"
    xs.iter().sum() / xs.len()
print(average([]))
```
```text
panic: assertion failed: xs.len() > 0
   left: 0
  right: 0
  note: an empty list has no average
  --> example.heng:2:5
```

**Which one to use**: `T!` for what a caller may want to handle, a panic for what “cannot happen”.

## 12. Closures

```janet
let k = 3
let scale = (x: int) => x * k
print(scale(5), [1, 2].iter().map(x => x + k).collect())

fn twice(f: fn(int) -> int, x: int) -> int: f(f(x))
print(twice(scale, 1), twice(x => x - 1, 10))
print(["b", "a"].iter().map(str.upper).collect(), ["1", "2"].iter().map(int.parse).collect())

print(twice(x =>
    let y = x * 2           # a closure of several lines: a line break after `=>`
    y + 1
, 1))
```
```text
15 [4, 5]
9 8
["B", "A"] [Ok(1), Ok(2)]
7
```

* The types of the parameters can usually be inferred, and `(k, v) => …` takes a tuple apart by itself. So can the return type; when it is needed, it goes before the arrow: `(s: str) -> int! => Ok(int.parse(s)? + 1)`.
* Functions, methods, type names and enum variants can all be used as function values.
* A closure can **only look** at the variables it captures, not modify them, because it may run many times. To accumulate, use a `for`, or `sum` and `fold`.
* Captured variables are borrowed by default, so the closure cannot live longer than they do. `own x => …` takes what it uses along, for returning a closure, storing it or giving it to a thread:

```janet
fn adder(n: int) -> fn(int) -> int: own x => x + n
let add5 = adder(5)
print(add5(1), add5(10))
```
```text
6 15
```

* Some functions run the closure they are given at most once, such as `thread.spawn`, `time.measure` and `Option.map`. An `own` closure written directly in such a call really owns what it takes along: it can modify it and hand it on:

```janet
import std.time
var names = ["one"]
let (all, _) = time.measure(own () =>
    names.push("two")
    names
)
print(all)
```
```text
["one", "two"]
```

## 13. Traits and generics

A trait describes a capability and can have default implementations:

```janet
trait Animal:
    fn name(self) -> str
    fn greet(self) -> str: f"I am a {self.name()}"

struct Dog:
    age: int
struct Cat

impl Animal for Dog:
    fn name(self) -> str: "dog"
impl Animal for Cat:
    fn name(self) -> str: "cat"
    fn greet(self) -> str: "meow"

fn meet[T: Animal](a: T): print(a.greet())      # generic: one copy of the code per type, no indirect calls
meet(Dog(3))
meet(Cat())

let zoo: List[dyn Animal] = [Dog(1) as dyn Animal, Cat() as dyn Animal]
for a in zoo: print(a.name(), end=" ")
print()
```
```text
I am a dog
meow
dog cat
```

* Generic functions are checked where they are defined: the body can only use what its bounds state, so errors point at the mistake and not at a call.
* To keep different types together, use `dyn Trait`. It lives on the heap and its calls go through a table, so the conversion has to be written (`as dyn Animal`). A read-only parameter `a: dyn Animal` accepts a `Dog` directly. `mut a: dyn Animal` borrows the variable itself, and the function may replace it as a whole, so the variable must have exactly the type `dyn Animal`. To accept both, make it generic: `[T: Animal](mut a: T)`.
* Several bounds are written `T: Show + Ord`. Complicated ones can go to the end: `fn f[T](x: T) where T: Show:`.

Operators correspond to traits:

```janet
struct Vec2:
    x: float
    y: float
impl Add for Vec2:
    fn add(self, o: Vec2) -> Vec2: Vec2(self.x + o.x, self.y + o.y)
impl Mul[float, Vec2] for Vec2:                 # states the types of the right side and the result when they differ
    fn mul(self, k: float) -> Vec2: Vec2(self.x * k, self.y * k)
impl Show for Vec2:
    fn show(self, mut f: Formatter): f.write(f"<{self.x}, {self.y}>")
print(Vec2(1.0, 2.0) + Vec2(0.5, 0.5) * 2.0)
```
```text
<2.0, 3.0>
```

Implementing `Iterator` gives you `for` and all the iterator methods:

```janet
struct Fib:
    a: int
    b: int
impl Iterator[int] for Fib:
    fn next(mut self) -> int?:
        let r = self.a
        (self.a, self.b) = (self.b, self.a + self.b)
        Some(r)
print(Fib(0, 1).take_while(x => x < 50).collect(), Fib(0, 1).filter(x => x.is_even()).take(4).sum())
```
```text
[0, 1, 1, 2, 3, 5, 8, 13, 21, 34] 44
```

Indexing, slicing, `in` and `for` call methods with agreed names. With these methods, your own types can use the syntax:

| Written | Method |
|---|---|
| `x[i]` | `fn at(self, i: K) -> ref V`, or returning a value |
| `x[i] = v`, `x[i] += v`, `mut x[i]` | `fn at_mut(mut self, i: K) -> mut V`, with the same `K` as `at` |
| `x[i] = v` (when it can add new keys, as in `Map`) | `fn set_at(mut self, own i: K, own v: V)`, preferred when it exists |
| `x[-1]` | `fn at_end(self, k: int) -> ref V` and `at_end_mut`; without them, `at` gets -1 |
| `x[a..b]` | `fn slice(self, lo: int, hi: int) -> ref Self`; without the right end, `hi` is the largest integer |
| `x[-2..]`, `x[..-1]` | `fn slice_end(self, lo: int, hi: int, back: int) -> ref Self`; `back` is 1, 2 or 3 when the left, the right or both ends count from the back; without it, `slice` gets the negative numbers |
| `v in x` | `fn contains(self, v: T) -> bool` |
| `for e in x`, `in mut x`, `in own x` | `fn iter(self)`, `fn iter_mut(mut self)` and `fn into_iter(own self)`, returning an iterator |

When the number of parameters or the conventions do not match, it is just an ordinary method with that name, such as `board.at(x, y)`.

Generic structs and bounds:

```janet
struct Stack[T]:
    _items: List[T] = []
    fn push(mut self, own x: T): self._items.push(x)
    fn pop(mut self) -> T?: self._items.pop()
    fn biggest(self) -> ref T? where T: Ord: self._items.iter().max()       # only available when T can be compared
var s = Stack[str]()
s.push("b")
s.push("c")
print(s.biggest(), s.pop(), s)
```
```text
Some("c") Some("c") Stack(_items=["b"])
```

## 14. Heap, sharing and cleanup

Local variables live on the stack, and the contents of `List`, `str` and `Map` on the heap. There are a few more:

| Type | For | Costs |
|---|---|---|
| `Box[T]` | Recursive types, very large values | One allocation |
| `Shared[T]` | Several owners; freed when the last one goes away | An allocation and atomic counting |
| `Weak[T]` | References that do not keep the object alive, to break cycles | The same |
| `Cell[T]` | Modifying contents through a read-only borrow, within one thread | A check for reentrancy at run time |
| `Mutex[T]` `Atomic` | The same for several threads | A lock, atomic instructions |

```janet
struct Folder:
    name: str
    parent: Weak[Folder]?
    size: Cell[int]
let root = Shared(Folder("root", None, Cell(0)))
let sub = Shared(Folder("sub", Some(root.weak()), Cell(5)))
root.size.set(root.size.get() + sub.size.get())
let up = sub.parent.as_ref().unwrap().get().unwrap()
print(up.name, up.size.get(), root.count())
```
```text
root 5 2
```

`.` and indexing go through these types automatically. `*p` is the value inside, and you can assign to it: `*total.lock() += 1`.

What has to happen at the end of a scope goes into `Drop`. It runs in the reverse order of the declarations:

```janet
struct Step:
    name: str
impl Drop for Step:
    fn drop(mut self): print("end of", self.name)
let a = Step("outer")
if true:
    let b = Step("inner")
    print("running", a.name, b.name)
drop(a)                     # it can also end early
print("done")
```
```text
running outer inner
end of inner
end of outer
done
```

## 15. Concurrency

```janet
import std.thread
from std.thread import Atomic, Mutex

let data = [i for i in 0..1000]
print(thread.par_map(data, x => x * x).iter().sum())      # in parallel, and the results keep their order

let hits = Atomic(0)
let log = Mutex([0])
thread.par_for(100, i =>
    hits.add(1)
    if i % 50 == 0: log.lock().push(i)
)
print(hits, log.lock().len())

let (tx, rx) = thread.channel[int]()
let worker = thread.spawn(own () =>
    for i in 0..3: tx.send(i * 10)
)
print(rx.collect())
worker.join()
```
```text
332833500
100 3
[0, 10, 20]
```

The compiler checks the closures given to threads: everything they use must be safe to use across threads, or the program does not compile. The types of global constants have to meet the same condition. This rules out data races:

```janet fail=E0318
import std.thread
var total = 0
thread.par_for(10, i => total += i)
```
```text
error[E0318]: a closure can only look at `total`, not modify it
  --> example.heng:3:25
  |
2 | var total = 0
  |     ----- captured from here
3 | thread.par_for(10, i => total += i)
  |                         ^^^^^
  = help: use a `for` loop, or return the new value from the closure
1 error found
```

A thread of `thread.spawn` may outlive the current function, so it needs an `own` closure to take the values along. That closure runs only once, so the thread can modify these values and hand them to other functions, as in `thread.spawn(own () => serve(conn))`. `par_for` and `par_map` wait for everything to finish before they return, so they can borrow local variables directly.

When a function of your own hands a closure to a thread, mark it `@thread`, and the compiler applies the same checks to every caller. For generic values that go to a thread, write the bound `T: Send` (no borrows, and nothing that is limited to one thread, such as `Cell`). Parallel functions that wait for all their threads use `T: Share`, which allows borrows.

## 16. Modules and packages

A file is a module. `import` brings in a module, and `from … import` brings in names:

```janet
import std.fs
import std.math as m
from std.path import join, extension

print(join("a", "b.txt"), extension("b.txt"), m.gcd(12, 18), fs.exists("no such file"))
```
```text
a/b.txt txt 6 false
```

A package is a directory with a `heng.toml`. `store.heng` in its `src/` is the module `store`, and packages it depends on are imported by name. The commands are in [Tools](4-tools.md). Names that start with `_` are visible only in their own file; everything else is public.

## 17. Tests

Tests are written next to the code and run with `heng test`. Each test has a process of its own, so one that crashes does not affect the others:

```janet test
fn reverse(s: str) -> str: s.chars().collect().reversed().iter().join("")

test "reverses":
    assert reverse("abc") == "cba"
    assert reverse("né") == "én", "by characters, not by bytes"

test "can use ?":
    assert int.parse("12")? == 12
```
```text
example
  ✓ reverses
  ✓ can use ?
2 passed, 0 failed
```

A failed `assert` shows the values on both sides of the comparison:

```janet exit=101
let xs = [1, 2, 3]
assert xs.len() == 4, "one is missing"
```
```text
panic: assertion failed: xs.len() == 4
   left: 3
  right: 4
  note: one is missing
  --> example.heng:2:1
```

## 18. unsafe and C

Inside `unsafe:` you can use raw pointers, methods that do not check bounds, and C functions. The compiler no longer guarantees safety there; whoever writes it is responsible. Ordinary code hardly ever needs it: the cost of bounds checks usually cannot be measured, see the [performance report](5-performance.md).

**Calling C**: declare functions with `extern fn`. `@link("z")` says which C library a function is in (not needed for the C standard library), and `@symbol("name")` is for when the names on the two sides differ:

```janet
extern fn strlen(s: ptr[u8]) -> int
@link("m")
extern fn frexp(x: float, mut exp: i32) -> float
@symbol("getenv")
extern fn c_getenv(name: ptr[u8]) -> ptr[u8]

## Keeps the unsafe part inside; from the outside it is an ordinary function
fn env(name: str) -> str!:
    let c = name.c_str()?                  # adds a 0 at the end; fails when there already is one inside
    unsafe: str.from_c(c_getenv(c.ptr()))  # copies into a str; fails for a null pointer or invalid UTF-8

print(unsafe: strlen("héllo".c_str()?.ptr()))
var e = 0i32
let m = unsafe: frexp(40.0, mut e)      # `mut` for parameters that C fills in
print(m, e, env("HENG_NO_SUCH_THING").is_err())
```
```text
6
0.625 6 true
```

This is how the two sides correspond; other types are an error:

| C | Heng |
|---|---|
| `long` `int` `uint8_t` `double` `float` `bool` | `int` `i32` `u8` `float` `f32` `bool` |
| `int *out` (filled in by C) | `mut out: i32` |
| `const char *s`, ending in 0 | `s: ptr[u8]`, passing `text.c_str()?.ptr()` |
| `const T *p, size_t n` | `p: ptr[T], n: int`, passing `xs.ptr(), xs.len()` |
| `const struct S *s`, `struct S *s` | `s: S`, `mut s: S`, where `S` is marked `@c_layout` |

`@c_layout` keeps the fields of a struct in order, as in C; without it, the compiler reorders them to reduce gaps. Passing structs by value and variadic functions are not supported, and a Heng function cannot be given to C as a callback.

**Raw pointers** `ptr[T]` have no `*` and no indexing; every action is written out: `(p + i).read()` takes the bits out, `.write(v)` puts them in, and `.get()` and `.get_mut()` turn it into a borrow. Together with [`std.mem`](6-library.md) you can write containers of your own, which is how `List` and `Map` in the standard library are made:

```janet
import std.mem

struct Stack[T]:
    _p: ptr[T]
    _len: int
    _cap: int

    fn new() -> Self: Self(mem.alloc[T](4), 0, 4)
    fn push(mut self, own v: T):
        if self._len == self._cap:
            self._cap *= 2
            self._p = unsafe: mem.resize(self._p, self._cap)
        unsafe: (self._p + self._len).write(v)
        self._len += 1
    fn pop(mut self) -> T?:
        if self._len == 0: return None
        self._len -= 1
        unsafe: Some((self._p + self._len).read())

impl[T] Drop for Stack[T]:
    fn drop(mut self):
        for i in 0..self._len: unsafe: mem.drop_at(self._p + i)
        unsafe: mem.free(self._p)

var s: Stack[str] = Stack()
for w in ["nothing", "has", "to", "be", "freed", "by", "hand"]: s.push(w.copy())
print(s.pop(), s.pop())
```
```text
Some("hand") Some("by")
```

Fields that start with `_` cannot be seen from other files, so code outside cannot break the internal state.

## 19. Appendix

### 19.1 Operator precedence

From high to low; operators in the same row have the same precedence:

| Operators | |
|---|---|
| `x.f` `x[i]` `f(x)` `x?` | Access, call, passing on a failure |
| `**` | Power, right-associative; `-2 ** 2` is -4 |
| `-x` `~x` `*x` `mut x` `own x` `ref x` | Unary |
| `as` | Raw conversion |
| `*` `/` `//` `%` `*%` | |
| `+` `-` `+%` `-%` | |
| `<<` `>>` | |
| `&` | |
| `^` | |
| `\|` | |
| `..` `..=` | Ranges |
| `??` | Default value, right-associative |
| `==` `!=` `<` `<=` `>` `>=` `in` `not in` | Can be chained |
| `not` | |
| `and` | |
| `or` | |

Bit operations bind tighter than comparisons, so `x & 1 == 0` is `(x & 1) == 0`.

### 19.2 Keywords

`and as break case const continue dyn elif else enum extern false fn for if impl import in let match mut not or own pass raise ref return struct trait true unsafe var while`

`from`, `test`, `where`, `assert` and `type` are special only in certain places and can still be used as names.

### 19.3 Attributes

| Attribute | On | Meaning |
|---|---|---|
| `@unique` | Structs | Not copied automatically even when all fields are plain (for ids and handles, for example) |
| `@track_caller` | Functions | A panic inside reports the location of the call |
| `@view` | Structs | Treated as borrowing from elsewhere (when it uses raw pointers inside) |
| `@interior` | Structs | The contents can be modified through a read-only borrow |
| `@c_layout` | Structs | The fields are laid out as in C |
| `@single_thread` | Structs | Cannot be given to another thread |
| `@thread` | Functions | The closure parameter goes to another thread and runs only once |
| `@parallel` | Functions | The closure parameter runs in several threads at the same time, and all of them finish before the function returns |
| `@link("z")` | `extern fn` | Which C library the function is in |
| `@symbol("name")` | `extern fn` | Its name in C is a different one |

### 19.4 Coming from another language

| To write | Python | Rust | Heng |
|---|---|---|---|
| A read-only parameter | `def f(x)` | `fn f(x: &T)` | `fn f(x: T)` |
| A parameter that gets modified | `def f(x)` | `fn f(x: &mut T)`, `f(&mut x)` | `fn f(mut x: T)`, `f(mut x)` |
| Taking a parameter | — | `fn f(x: T)` | `fn f(own x: T)` |
| Strings | `str` | `String`, `&str` | `str` |
| Length | `len(xs)` | `xs.len()` | `xs.len()` |
| Iterating and modifying | `for i in range(len(xs))` | `for x in &mut xs` | `for x in mut xs` |
| May be missing | `None` | `Option<T>` | `T?` |
| May fail | `raise` / `try` | `Result<T, E>` | `T!`, `raise`, `?` |
| A default | `x or 0` | `x.unwrap_or(0)` | `x ?? 0` |
| Conditional expression | `a if c else b` | `if c { a } else { b }` | `if c: a else: b` |
| Counting | `d[k] = d.get(k, 0) + 1` | `*m.entry(k).or_insert(0) += 1` | `m.entry(k, 0) += 1` |
| Returning a borrow | — | `fn f<'a>(x: &'a str) -> &'a str` | `fn f(x: str) -> ref str` |
| Asking on the command line | `input("? ")` | `stdin().read_line(…)` | `io.input("? ")` |

When you write it as in another language, the error shows how Heng writes it.

### 19.5 Current limits

* Linux x86-64 only.
* There is no array type of fixed length. Small list literals that do not leave the current statement are put on the stack automatically.
* There are no mutable slices: a `mut` parameter is always the whole list. To work on a range in place, pass indices.
* Not writing lifetimes means that a few safe programs are rejected, for example storing two borrows of different origin in one view and then returning them separately.
* Patterns can take tuples, structs and enums apart, but not lists; check the length and use indices.
* There is no async syntax; use threads for concurrency.
* There are no macros and no reflection at compile time. Converting to and from JSON is a special case supported by the compiler (`impl ToJson for Type`).
