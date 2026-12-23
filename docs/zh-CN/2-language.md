# 衡语言说明

[English](../2-language.md)

这份文档从头到尾讲完整门语言。为什么这样设计，见[语言哲学](1-design.md)。

文中每段代码都由 `cargo test --test docs` 编译并运行，写在后面的输出和报错都是真实结果。代码块标成 `janet`，是因为 GitHub 不认识衡，而 Janet 的着色规则最接近。

**目录**

1. [上手](#1-上手) · 2. [数与运算](#2-数与运算) · 3. [名字：let、var、const](#3-名字letvarconst) · 4. [控制流](#4-控制流) · 5. [函数](#5-函数) · 6. [文本](#6-文本) · 7. [容器与迭代](#7-容器与迭代) · 8. [结构体](#8-结构体) · 9. [枚举与模式匹配](#9-枚举与模式匹配) · 10. [所有权](#10-所有权) · 11. [可能没有，可能失败](#11-可能没有可能失败) · 12. [闭包](#12-闭包) · 13. [特征与泛型](#13-特征与泛型) · 14. [堆、共享与清理](#14-堆共享与清理) · 15. [并发](#15-并发) · 16. [模块与包](#16-模块与包) · 17. [测试](#17-测试) · 18. [unsafe 与 C](#18-unsafe-与-c) · 19. [附录](#19-附录)

---

## 1. 上手

```janet
print("你好，衡")

let name = "世界"
for i in 1..=3:
    print(f"{i}. 你好，{name}")
```
```text
你好，衡
1. 你好，世界
2. 你好，世界
3. 你好，世界
```

存成 `hello.heng`，运行 `heng hello.heng`（等同于 `heng run hello.heng`）。文件里可以直接写语句，也可以写 `fn main():`；两者选一种。

* 缩进表示层次，一层 4 个空格。冒号后面只有一句时可以写在同一行。
* `#` 是注释；`##` 写在声明上方，是它的文档，编辑器悬停和 `heng doc` 都会显示。
* 语句以换行结束，不写分号。括号里可以随意换行；括号外，下一行缩进得更深时，行尾的二元运算符和行首的 `and`/`or`/`else`/`elif` 会把两行接成一句，行首的 `.方法` 总是接在上一行后面，也可以在行尾写 `\`。
* `heng fmt` 统一格式，没有选项。

## 2. 数与运算

| 类型 | 说明 |
|---|---|
| `int` | 64 位有符号整数，最常用；也叫 `i64` |
| `i8` `i16` `i32` `u8` `u16` `u32` `u64` | 指定宽度的整数 |
| `float` | 64 位浮点数，也叫 `f64`；另有 `f32` |
| `bool` | `true`、`false` |
| `char` | 一个 Unicode 字符，写作 `'中'` |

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

* `/` 总是得到小数；`//` 向下取整；`%` 的结果和除数同号，所以 `-7 % 3` 是 2。
* **溢出会报错**，调试构建和优化构建都一样。需要环绕时写 `+%`、`-%`、`*%`；需要自己处理时用 `checked_add`（得到 `int?`）、`saturating_add`。
* 整数可以直接和小数运算（变成 `float`），其他转换都要写出来：`T(x)` 会检查放不放得下，`x as T` 直接截断。

```janet exit=101
let big = u8(300)
print(big)
```
```text
panic: 数值超出 `u8` 的范围
  --> 例子.heng:1:11
```

* 比较可以连写：`0 <= i < n`。逻辑运算是 `and`、`or`、`not`。
* 条件必须是 `bool`：没有"非零即真"，写 `if xs.len() > 0:` 或 `if not xs.is_empty():`。

## 3. 名字：let、var、const

```janet
const LIMIT: int = 100          # 编译时或第一次使用时算好；除了字面量，类型必须写

let greeting = "你好"           # 名字，不能改
var count = 0                   # 盒子，可以改
count += 1
var (a, b) = (1, 2)             # 拆开元组
a, b = b, a + b                 # 一起赋值：右边先全部算好
var xs: List[int] = []          # 推断不出时写明类型
xs.push(count)
print(greeting, count, a, b, xs, LIMIT)
```
```text
你好 1 2 3 [1] 100
```

* `let` 给一个值起名字。右边已经有主人时（例如 `let n = user.name`），它只是**别名**，不复制也不移动；右边是刚算出来的值时，它就是主人。
* `var` 是自己的盒子，所以必须把值拿进来（朴素的值会复制，见[所有权](#10-所有权)）。
* 声明时必须给初值。同一作用域里可以用新的 `let` 重新使用一个名字。
* 一起赋值时，左边可以是变量、字段、下标，也可以用 `_` 丢掉一项；右边也可以是返回元组的函数：`(self.x, _) = f()`。
* 没有全局可变变量。确实要全局共享的状态用 `const` 加 `Mutex` 或 `Atomic`。所有线程都能看到常量，所以 `Cell` 这类只能在一个线程里用的东西放不进去。

编译器会提醒没有用到的变量、可以改成 `let` 的 `var`。故意不用的名字以 `_` 开头。

## 4. 控制流

```janet
fn sign(n: int) -> str:
    if n < 0: "负"
    elif n == 0: "零"
    else: "正"

let n = 5
let size = if n > 3: "大" else: "小"        # if 是表达式
print(sign(-2), size)

var total = 0
for i in 0..10:                             # 不含 10；0..=10 含 10
    if i % 2 == 0: continue
    if i > 7: break
    total += i
print(total)

var k = 1
while k < 100: k *= 3
print(k, (0..10).step(3).collect(), (0..3).rev().collect())
```
```text
负 大
16
243 [0, 3, 6, 9] [2, 1, 0]
```

一段代码最后一句的值就是这段代码的值，`if`、`match` 和函数体都是这样。提前离开写 `return`。

带模式的形式：

```janet
let ages = {"小明": 12, "小红": 9}

if let Some(a) = ages.get("小明"): print("小明", a)

fn half(s: str) -> int:
    let Ok(n) = int.parse(s) else: return -1     # 不匹配时必须离开
    n // 2
print(half("10"), half("x"))

var stack = [1, 2, 3]
while let Some(top) = stack.pop(): print(top, end=" ")
print()
```
```text
小明 12
5 -1
3 2 1
```

`match` 见[枚举与模式匹配](#9-枚举与模式匹配)。

## 5. 函数

```janet
## 折后价（`##` 写的是文档）
fn price(base: float, discount: float = 0.0, round_up: bool = false) -> float:
    let p = base * (1.0 - discount)
    if round_up: p.ceil() else: p

print(price(80.0), price(80.0, 0.15), price(9.9, round_up=true))

fn show_all(items: List[str]):          # 没有 `->` 就是没有返回值
    fn line(i: int, s: str): print(f"{i}: {s}")     # 函数里可以再写函数
    for i, s in items.enumerate(): line(i, s)
show_all(["甲", "乙"])
```
```text
80.0 68.0 10.0
0: 甲
1: 乙
```

* 签名必须写类型，函数体里全部推断。
* 参数可以有默认值，每次调用时重新计算；实参可以按名字给出，名字之后不能再按位置。
* 参数默认是只读借用；要修改写 `mut`，要拿走写 `own`，见[所有权](#10-所有权)。
* 不会返回的函数标 `-> never`，例如 `panic`、`os.exit`。

## 6. 文本

只有一种字符串 `str`：字面量、切片、运行时拼出来的都是它，内容总是合法的 UTF-8。

```janet
let s = "衡 Heng"
print(s.len(), s.chars().len())         # 字节数、字符数
print(s[0..3], s[4..], s.upper(), s.contains("eng"))
for c in "你好": print(c, c.code(), end="; ")
print()
print("a,b,,c".split(",").collect(), "  x ".trim(), ["甲", "乙"].join("、"))
print("第一行\n第二行".lines().map(l => l.len()).collect())
```
```text
8 6
衡 Heng 衡 HENG true
你 20320; 好 22909; 
["a", "b", "", "c"] x 甲、乙
[9, 9]
```

`s.len()` 是字节数，切片位置也按字节算（都是 O(1)）；切到字符中间会 panic。按字符处理请用 `chars()`、`char_indices()`。`s[i]` 得到一个字节（`u8`），可以直接和字符字面量比较：`s[0] == 'H'`。

**f 字符串**把表达式嵌进文本：

```janet
let (name, x) = ("π", 3.14159265)
print(f"{name} = {x:.3f}，占 {0.256:.1%}，{x=:.2}")
print(f"[{42:>6}] [{42:<6}] [{42:^6}] [{42:06}] [{name:*^5}]")
print(f"{255:x} {255:#b} {1234567:,} {-5:+} {{花括号}}")
```
```text
π = 3.142，占 25.6%，x=3.14
[    42] [42    ] [  42  ] [000042] [**π**]
ff 0b11111111 1,234,567 -5 {花括号}
```

冒号后的格式是 `[[填充]对齐][+][0][宽度][,][.精度][类型]`，对齐用 `<` `^` `>`，类型有 `x X b o e f g %`。`print` 在值之间加空格、最后换行，可以改：`print(a, b, sep="", end="")`。

其他写法：`r"\d+"` 不处理转义；三引号可以跨行，公共缩进会去掉；两者可以合用，写成 `r"""…"""`，里面能直接写 `"`：

```janet
let text = """
    第一行
      缩进两格
    最后一行"""
print(text)
print(r"C:\new", "制表\t符", "\u{4f60}", r"""id="\d+" class""")
```
```text
第一行
  缩进两格
最后一行
C:\new 制表	符 你 id="\d+" class
```

## 7. 容器与迭代

```janet
var xs = [3, 1, 2]
xs.push(5)
xs.sort()
print(xs, xs[0], xs[-1], xs[1..3], xs.len(), 5 in xs)

var ages = {"小明": 12, "小红": 9}
ages["小刚"] = 10
ages["小明"] += 1
print(ages, ages["小明"], ages.get("小李") ?? 0, "小红" in ages)
for name, age in ages: print(name, age, end="; ")
print()

let seen = {1, 2, 3}
print(seen | {9}, seen - {1}, (1, "元组", true).1)
```
```text
[1, 2, 3, 5] 1 5 [2, 3] 4 true
{"小明": 13, "小红": 9, "小刚": 10} 13 0 true
小明 13; 小红 9; 小刚 10; 
{1, 2, 3, 9} {2, 3} 元组
```

* `List`、`Map`、`Set` 的字面量分别是 `[…]`、`{键: 值}`、`{…}`；空的 `Map` 写 `{}`（类型要能推断出来），空的 `Set` 写 `Set()`。
* 下标越界、键不存在都会 panic；不确定时用 `get`，它返回 `T?`。`xs[-1]` 是最后一个。
* `xs[a..b]` 是**切片**：不复制，类型仍然是 `List`，借用原来的列表。`xs[1..]`、`xs[..2]` 省略一头；写成负数字面量的一头从末尾数，`xs[-2..]` 是最后两个，`xs[..-1]` 去掉最后一个。
* `Map`、`Set` 按加入的顺序遍历。
* 双端队列、优先队列、计数在 [`std.collections`](6-library.md)。

**推导式**：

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

**迭代器**是惰性的：编译时展开成循环，和手写的差不多快，中间不会产生列表。最后用 `.collect()`、`.to_set()`、`.to_map()` 收起来，或者用 `sum`、`count`、`any` 这类方法直接得出结果：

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

排序是稳定的。`sort_by` 用键排序，键可以是元组，也可以只是借用（不复制）：

```janet
struct Person:
    name: str
    age: int
var people = [Person("王五", 30), Person("张三", 25), Person("李四", 30)]
people.sort_by(p => (-p.age, ref p.name))       # 先按年龄从大到小，再按名字
for p in people: print(p.name, p.age)
```
```text
李四 30
王五 30
张三 25
```

`for` 遍历一个容器时只是**看**里面的元素：数字之类的朴素值直接得到值，其他的得到借用。要改写 `mut`，要拿走写 `own`：

```janet
var xs = [1, 2, 3]
for x in mut xs: x *= 10
print(xs)
var out: List[str] = []
for s in own ["甲", "乙"]: out.push(s + "！")
print(out)
```
```text
[10, 20, 30]
["甲！", "乙！"]
```

## 8. 结构体

```janet
struct Point:
    x: float
    y: float = 0.0          # 默认值

    fn origin() -> Self: Self(0.0)                          # 没有 self：用类型名调用
    fn length(self) -> float: (self.x ** 2 + self.y ** 2).sqrt()
    fn shift(mut self, dx: float): self.x += dx             # 会修改自己

var p = Point(3.0, y=4.0)
p.shift(dx=1.0)
print(p, p.length(), Point.origin() == Point(0.0))
```
```text
Point(x=4.0, y=4.0) 5.656854249492381 true
```

* 用类型名加字段值构造，可以按位置也可以按名字。
* 打印、比较（`==`、`<`）、哈希、`.copy()` 都是自动的，不需要声明。想自己定义时写 `impl Show for Point: …` 覆盖。
* 名字以 `_` 开头的字段和方法只在定义它的文件里可见。
* 方法也可以写在 `impl Point:` 里，和结构体分开。只能给自己包里的类型加方法。

需要在构造时做检查或计算，就定义静态方法 `new`，`类型名(…)` 会调用它；`Self(…)` 永远是按字段构造：

```janet
struct Temperature:
    _kelvin: float
    fn new(celsius: float) -> Self:
        assert celsius >= -273.15, "低于绝对零度"
        Self(celsius + 273.15)
    fn celsius(self) -> float: self._kelvin - 273.15

print(f"{Temperature(25.0).celsius():.1f}")
```
```text
25.0
```

## 9. 枚举与模式匹配

枚举的每个变体可以带自己的数据：

```janet
enum Shape:
    Circle(r: float)
    Rect(w: float, h: float)
    Empty

fn area(s: Shape) -> float:
    match s:
        case Circle(r): 3.14 * r * r
        case Rect(w, h) if w == h: w * w        # 附加条件
        case Rect(w, h): w * h
        case Empty: 0.0

print(area(Shape.Circle(1.0)), area(Shape.Rect(2.0, 3.0)), Shape.Rect(1.0, h=2.0))
```
```text
3.14 6.0 Rect(w=1.0, h=2.0)
```

构造时写全名 `Shape.Circle(…)`，模式里直接写变体名。`match` 里大写开头的名字指已有的变体或常量，小写开头的名字是新变量。`match` 必须覆盖所有情况，漏了会指出是哪一种：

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
错误[E0303]: 这个 match 没有覆盖所有情况：缺少 `Yellow`
  --> 例子.heng:6:11
  |
6 |     match l:
  |           ^
  = 建议：补上 `case Yellow:`，或用 `case _:` 兜底
发现 1 个错误
```

模式的全部写法：

```janet
fn kind(x: (int, char)) -> str:
    match x:
        case (0, _): "零"                               # 字面量、任意值
        case (1 | 2 | 3, _): "一到三"                    # 几种之一
        case (..0, _): "负数"                            # 区间：..0、4..=9、100..
        case (100.., c) if c.is_upper(): f"大数 {c}"      # 起名字、附加条件
        case (n, 'a'..='z'): f"{n} 和小写字母"
        case _: "其他"
for x in [(0, 'x'), (2, 'x'), (-5, 'x'), (200, 'Q'), (50, 'k'), (50, '?')]: print(kind(x), end="; ")
print()

struct User:
    name: str
    age: int
let u = User("小明", 12)
match u:
    case User(name, age=0..18): print(name, "未成年")     # 结构体按字段
    case User(name, _): print(name)
match "停止":
    case "开始" | "继续": print("走")
    case other: print("收到", other)
```
```text
零; 一到三; 负数; 大数 Q; 50 和小写字母; 其他; 
小明 未成年
收到 停止
```

匹配时得到的名字只是**看**里面的内容；要改写 `match mut x:`，要把内容拿出来写 `match own x:`。`if let`、`while let` 同样可以加：`if let Some(v) = own x:`。

## 10. 所有权

每个值有唯一的主人，主人离开作用域时，值就释放（内存、文件、锁都是如此）。不需要垃圾回收，也不需要手动释放。

### 10.1 看、改、拿

参数有三种约定，`for`、`match`、闭包参数用的也是同样三个词：

```janet
fn total(xs: List[int]) -> int: xs.iter().sum()         # 看：借来读，不能改
fn double(mut xs: List[int]): for x in mut xs: x *= 2   # 改：借来改
fn seal(own xs: List[int]) -> List[int]: xs + [0]       # 拿：从此归函数所有

var a = [1, 2]
print(total(a))
double(mut a)               # 会被修改，所以调用处也要写 mut
print(a)
print(seal(a))              # a 交出去了
```
```text
3
[2, 4]
[2, 4, 0]
```

交出去的值不能再用：

```janet fail=E0400
let a = [1, 2]
let b = [a]                 # 放进另一个列表：拿走
print(a, b)
```
```text
错误[E0400]: `a` 已经被拿走，不能再使用
  --> 例子.heng:3:7
  |
2 | let b = [a]                 # 放进另一个列表：拿走
  |          - 在这里被拿走
3 | print(a, b)
  |       ^ 拿走之后又在这里使用
  = 建议：改为交出一份拷贝：`.copy()`
发现 1 个错误
```

什么时候算"拿"：传给 `own` 参数、放进容器或字段、从函数返回、`var x = 某个名字`。其他用法都是看。

### 10.2 复制

* **朴素**的类型（数字、`bool`、`char`，以及只含有它们的元组、结构体、枚举）赋值时自动复制，代价只是几个字节。
* 其他类型从不悄悄复制。需要另一份时写 `.copy()`。

```janet
let p = (1, 2.5)
var q = p                   # 朴素：自动复制
q.0 = 9
let names = ["甲", "乙"]
var more = names.copy()     # 深拷贝：看得见
more.push("丙")
print(p, q, names, more)
```
```text
(1, 2.5) (9, 2.5) ["甲", "乙"] ["甲", "乙", "丙"]
```

`heng cost 文件.heng` 会列出程序里每一处分配和深拷贝。

### 10.3 借用的规则

只有一条：**有人在看的时候不能改，有人在改的时候别人不能看**。大多数时候感觉不到它，因为借用在最后一次使用之后就结束了：

```janet
var xs = [1, 2, 3]
let first = xs[0]           # 朴素的值：复制，不是借用
let view = xs[1..]          # 借用 xs
print(first, view)          # 最后一次使用 view
xs.push(4)                  # 所以这里可以改
print(xs)
```
```text
1 [2, 3]
[1, 2, 3, 4]
```

```janet fail=E0402
var names = ["甲", "乙"]
let first = names[0]        # 借用 names 的第一个元素
names.push("丙")            # 列表可能搬家，first 就悬空了
print(first)
```
```text
错误[E0402]: 不能修改 `names`：它正被借用
  --> 例子.heng:3:1
  |
2 | let first = names[0]        # 借用 names 的第一个元素
  |             ----- 在这里借出
3 | names.push("丙")            # 列表可能搬家，first 就悬空了
  | ^^^^^
4 | print(first)
  |       ----- `first` 之后还在这里使用这个借用
  = 建议：如果只需要当时的内容，在借出的地方用 `.copy()` 复制一份
发现 1 个错误
```

```janet fail=E0402
var xs = [1, 2, 3]
for x in xs:
    if x == 2: xs.push(20)
```
```text
错误[E0402]: 遍历 `xs` 的过程中不能修改它
  --> 例子.heng:3:16
  |
2 | for x in xs:
  |          -- 在这里借出
3 |     if x == 2: xs.push(20)
  |                ^^
  = 建议：先把要做的修改记下来，循环结束后再执行；或者遍历一份拷贝
发现 1 个错误
```

不同字段可以同时借用；同一次调用里，一个值不能既传给 `mut` 参数又传给别的参数，也不能交出去两次。

### 10.4 返回借用

函数可以返回借来的东西，不必复制。编译器需要知道它借自哪个参数：

```janet
fn first_word(s: str) -> ref str: s.split(" ").next() ?? ""

fn longer(a: str, b: str) -> ref(a, b) str: if a.len() >= b.len(): a else: b

struct Config:
    items: Map[str, str]
    fn get(self, key: str) -> ref(self) str: self.items.get(key) ?? "无"

let line = "hello world"
print(first_word(line), longer("abc", "de"))
let c = Config({"颜色": "红"})
print(c.get("颜色"), c.get("大小"))
```
```text
hello abc
红 无
```

`ref T` 是"借来的 T"，只用在返回类型、局部变量和视图的字段里。`ref(a, b) T` 写明来源；不写时的规则是：方法借自 `self`，普通函数借自那些可能含有返回内容的参数。写了 `ref(a)` 而函数体返回了 `b` 里的东西，编译器会指出来。

返回可以修改的借用写 `mut T`：

```janet
struct Grid:
    width: int
    cells: List[int]
    fn at(self, p: (int, int)) -> ref int: self.cells[p.1 * self.width + p.0]
    fn at_mut(mut self, p: (int, int)) -> mut int: self.cells[p.1 * self.width + p.0]

var g = Grid(3, [0] * 6)
g[(1, 1)] = 7               # 定义了 at / at_mut，就能用下标
g[(1, 1)] += 1
print(g[(1, 1)], g.cells)
```
```text
8 [0, 0, 0, 0, 8, 0]
```

**借用怎么流动只看签名。** 调用者不必读函数体就知道结果借着谁，函数体也不能做签名里看不出来的事，例如把一个参数的借用存进另一个参数：

```janet fail=E0409
struct Index:
    words: List[ref str]
fn add(mut ix: Index, s: str): ix.words.push(ref s)
```
```text
错误[E0409]: `s` 的借用被存进了 `ix`，而 `ix` 可能活得更久
  --> 例子.heng:3:23
  |
3 | fn add(mut ix: Index, s: str): ix.words.push(ref s)
  |                       ^
  = 建议：改为拿走所有权（`own s`），或者存一份拷贝
发现 1 个错误
```

特征的实现也一样：经由特征调用的代码只看得到特征里的签名，所以实现返回的借用必须是特征里写明的。

局部变量也可以是借用，并且能重新指向别处：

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

列表里存着借用时也一样：

```janet
let text = "the cat sat"
var words = [ref w for w in text.words()]
for w in mut words: w = ref w[1..]
print(words)
```
```text
["he", "at", "at"]
```

### 10.5 拿走里面的一部分

自己拥有的结构体可以拆开。借来的不行，因为主人那里会缺一块；这时用 `replace` 换上新值、拿走旧值，或者用 `Option` 的 `take()`：

```janet
struct Inbox:
    messages: List[str]
    draft: str?
    fn drain(mut self) -> List[str]: replace(mut self.messages, [])
    fn send(mut self) -> str?: self.draft.take()

var box = Inbox(["一", "二"], Some("草稿"))
print(box.drain(), box.send(), box)

let whole = Inbox(["三"], None)
let msgs = own whole.messages        # 拆开自己拥有的值
print(msgs)
```
```text
["一", "二"] Some("草稿") Inbox(messages=[], draft=None)
["三"]
```

### 10.6 视图

含有借用的结构体叫**视图**。它可以当局部变量、当参数、按签名返回，但不能活得比借来的东西久，也不能交给 `thread.spawn` 的线程或装进 `dyn`：

```janet
struct Parser:
    text: ref str
    at: int
    fn next_char(mut self) -> char?:
        let c = self.text[self.at..].chars().next()?
        self.at += c.len_utf8()
        Some(c)

let source = "a中"
var p = Parser(source, 0)
while let Some(c) = p.next_char(): print(c, p.at)
```
```text
a 1
中 4
```

**`Cell`、`Mutex`、通道和全局常量里不能放借用**：里面的东西随时可能从别处被取出来用，编译器无法知道那时借用是否还有效。`dyn` 也不能，因为它的类型看不出里面借了什么。把泛型的值或闭包放进去时，由交来它的调用者检查；如果报错说泛型的内容“可能带着借用”，给约束加上 `Send` 就是要求它不带。

```janet fail=E0412
struct Cache:
    last: Cell[ref str]
```
```text
错误[E0412]: `Cell` 里不能放借用：`Cell[ref str]`
  --> 例子.heng:2:5
  |
2 |     last: Cell[ref str]
  |     ^^^^
  = 说明：里面的内容可以通过任何一个只读借用换掉，编译器无法跟踪它借了谁
  = 建议：存一份拷贝、一个下标，或者用 `Shared[T]` 共享所有权
发现 1 个错误
```

图、双向链表这类互相引用的结构，用下标（`List` 加整数编号）或 `Shared` 表示，见[第 14 节](#14-堆共享与清理)。

## 11. 可能没有，可能失败

### 11.1 `T?`

```janet
let xs = [10, 20]
let a = xs.get(5)                           # 可能没有
print(a, a ?? 0, xs.get(1) ?? 0)
let name: str? = None
print(name.is_none(), name.map(n => n.len()) ?? -1)

fn middle(xs: List[int]) -> int?:
    let a = xs.first()?                     # 没有就直接返回 None
    let b = xs.last()?
    Some((a + b) // 2)
print(middle([2, 4, 8]), middle([]))
```
```text
None 0 20
true -1
Some(5) None
```

没有空指针，`T?` 必须先处理才能用。处理方式：`??` 给默认值，`?` 向上传递，`if let`/`match`/`let … else` 分情况，`unwrap()` 断言一定有（没有则 panic）。

### 11.2 `T!`

可能失败的函数返回 `T!`。`raise` 报告失败，`?` 把失败交给调用者：

```janet
fn parse_age(s: str) -> int!:
    let n = int.parse(s.trim())?
    if n < 0 or n > 150: raise f"年龄不合理：{n}"
    n                                       # 成功时直接写值

fn describe(s: str) -> str:
    match parse_age(s):
        case Ok(n): f"{n} 岁"
        case Err(e): f"出错了：{e}"

print(describe(" 12 "), describe("abc"), describe("200"), sep="\n")
print(parse_age("x") ?? 18, parse_age("7").is_ok())
```
```text
12 岁
出错了：`abc` 不是整数
出错了：年龄不合理：200
18 true
```

* `T!` 就是 `Result[T, Error]`；没有返回值时写 `()!`。脚本的顶层和 `fn main() -> ()!` 里都可以用 `?`，失败时打印错误并以退出码 1 结束。
* 可能失败的调用不能忽略：`_ = f()` 表示有意丢弃。
* `.context("读取配置")` 补充一层说明。`T?` 变成错误：`x ?? raise "没有找到"`。
* 需要让调用者区分错误种类时，用自己的类型：`T!E`。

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
        case Ok(n): print("好", n)
        case Err(Missing(_)): print("缺少文件")
        case Err(Broken(line)): print("第", line, "行有误")
```
```text
缺少文件
好 5
第 3 行有误
```

### 11.3 panic

程序本身写错了（下标越界、溢出、断言失败）用 panic 表示：打印位置，进程以退出码 101 结束。它不能被捕获，因为出了 bug 之后的状态不可信。

```janet exit=101
fn average(xs: List[int]) -> float:
    assert xs.len() > 0, "空列表没有平均值"
    xs.iter().sum() / xs.len()
print(average([]))
```
```text
panic: 断言失败：xs.len() > 0
  左边：0
  右边：0
  说明：空列表没有平均值
  --> 例子.heng:2:5
```

**怎么选**：调用者可能想处理的用 `T!`；"不可能发生"的用 panic。

## 12. 闭包

```janet
let k = 3
let scale = (x: int) => x * k
print(scale(5), [1, 2].iter().map(x => x + k).collect())

fn twice(f: fn(int) -> int, x: int) -> int: f(f(x))
print(twice(scale, 1), twice(x => x - 1, 10))
print(["b", "a"].iter().map(str.upper).collect(), ["1", "2"].iter().map(int.parse).collect())

print(twice(x =>
    let y = x * 2           # 多行闭包：`=>` 后换行
    y + 1
, 1))
```
```text
15 [4, 5]
9 8
["B", "A"] [Ok(1), Ok(2)]
7
```

* 参数类型通常能推断；`(k, v) => …` 会自动拆开元组。返回类型也能推断，需要时写在箭头前面：`(s: str) -> int! => Ok(int.parse(s)? + 1)`。
* 普通函数、方法、类型名、枚举变体都能直接当函数值用。
* 闭包**只能看**捕获的变量，不能修改，因为它可能运行很多次。累加请用 `for`，或者 `sum`、`fold`。
* 默认借用捕获的变量，所以不能活得比它们久。`own x => …` 把用到的值带走，用于返回闭包、存起来或交给线程：

```janet
fn adder(n: int) -> fn(int) -> int: own x => x + n
let add5 = adder(5)
print(add5(1), add5(10))
```
```text
6 15
```

* 有些函数最多只运行一次交来的闭包，例如 `thread.spawn`、`time.measure`、`Option.map`。直接写给它们的 `own` 闭包真正拥有它带走的值：可以修改，也可以再交出去：

```janet
import std.time
var names = ["甲"]
let (all, _) = time.measure(own () =>
    names.push("乙")
    names
)
print(all)
```
```text
["甲", "乙"]
```

## 13. 特征与泛型

特征描述一种能力，可以带默认实现：

```janet
trait Animal:
    fn name(self) -> str
    fn greet(self) -> str: f"我是{self.name()}"

struct Dog:
    age: int
struct Cat

impl Animal for Dog:
    fn name(self) -> str: "狗"
impl Animal for Cat:
    fn name(self) -> str: "猫"
    fn greet(self) -> str: "喵"

fn meet[T: Animal](a: T): print(a.greet())      # 泛型：每个类型生成一份代码，没有间接调用
meet(Dog(3))
meet(Cat())

let zoo: List[dyn Animal] = [Dog(1) as dyn Animal, Cat() as dyn Animal]
for a in zoo: print(a.name(), end=" ")
print()
```
```text
我是狗
喵
狗 猫
```

* 泛型在定义处检查：函数体只能使用约束里写明的能力，所以报错指向写错的地方，而不是调用处。
* 需要把不同类型放在一起时用 `dyn Trait`：它在堆上，调用要查表，所以转换要写出来（`as dyn Animal`）。只读参数写 `a: dyn Animal` 时可以直接传 `Dog`；`mut a: dyn Animal` 借的是变量本身，函数可以把它整个换掉，所以变量的类型必须就是 `dyn Animal`。两种都想收下，就写成泛型 `[T: Animal](mut a: T)`。
* 多个约束写 `T: Show + Ord`；约束复杂时写在后面：`fn f[T](x: T) where T: Show:`。

运算符对应特征：

```janet
struct Vec2:
    x: float
    y: float
impl Add for Vec2:
    fn add(self, o: Vec2) -> Vec2: Vec2(self.x + o.x, self.y + o.y)
impl Mul[float, Vec2] for Vec2:                 # 右边和结果的类型不同时写出来
    fn mul(self, k: float) -> Vec2: Vec2(self.x * k, self.y * k)
impl Show for Vec2:
    fn show(self, mut f: Formatter): f.write(f"<{self.x}, {self.y}>")
print(Vec2(1.0, 2.0) + Vec2(0.5, 0.5) * 2.0)
```
```text
<2.0, 3.0>
```

实现 `Iterator` 就能用 `for` 和全部迭代方法：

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

下标、切片、`in` 和 `for` 调用的是有约定名字的方法，写上它们，自己的类型就能用这些语法：

| 写法 | 方法 |
|---|---|
| `x[i]` | `fn at(self, i: K) -> ref V`，也可以按值返回 |
| `x[i] = v`、`x[i] += v`、`mut x[i]` | `fn at_mut(mut self, i: K) -> mut V`，`K` 和 `at` 的一样 |
| `x[i] = v`（像 `Map` 那样可以加入新的键） | `fn set_at(mut self, own i: K, own v: V)`，有它就优先用它 |
| `x[-1]` | `fn at_end(self, k: int) -> ref V`、`at_end_mut`；没有时把 -1 交给 `at` |
| `x[a..b]` | `fn slice(self, lo: int, hi: int) -> ref Self`；省略右边时 `hi` 是最大的整数 |
| `x[-2..]`、`x[..-1]` | `fn slice_end(self, lo: int, hi: int, back: int) -> ref Self`；`back` 为 1、2、3 分别表示左、右、两头从末尾数；没有时把负数交给 `slice` |
| `v in x` | `fn contains(self, v: T) -> bool` |
| `for e in x`、`in mut x`、`in own x` | `fn iter(self)`、`fn iter_mut(mut self)`、`fn into_iter(own self)`，返回一个迭代器 |

参数的个数或约定对不上时，它只是一个同名的普通方法，例如 `board.at(x, y)`。

泛型的结构体和约束：

```janet
struct Stack[T]:
    _items: List[T] = []
    fn push(mut self, own x: T): self._items.push(x)
    fn pop(mut self) -> T?: self._items.pop()
    fn biggest(self) -> ref T? where T: Ord: self._items.iter().max()       # 只在 T 能比较时可用
var s = Stack[str]()
s.push("b")
s.push("c")
print(s.biggest(), s.pop(), s)
```
```text
Some("c") Some("c") Stack(_items=["b"])
```

## 14. 堆、共享与清理

局部变量在栈上，`List`、`str`、`Map` 的内容在堆上。另外几种：

| 类型 | 用途 | 代价 |
|---|---|---|
| `Box[T]` | 递归类型、很大的值 | 一次分配 |
| `Shared[T]` | 多个主人，最后一个离开时释放 | 分配 + 原子计数 |
| `Weak[T]` | 不阻止释放的引用，用来打破环 | 同上 |
| `Cell[T]` | 通过只读借用修改内容，限单线程 | 运行时检查重入 |
| `Mutex[T]` `Atomic` | 多线程下的同一件事 | 锁、原子指令 |

```janet
struct Folder:
    name: str
    parent: Weak[Folder]?
    size: Cell[int]
let root = Shared(Folder("根", None, Cell(0)))
let sub = Shared(Folder("子", Some(root.weak()), Cell(5)))
root.size.set(root.size.get() + sub.size.get())
let up = sub.parent.as_ref().unwrap().get().unwrap()
print(up.name, up.size.get(), root.count())
```
```text
根 5 2
```

`.` 和下标会自动穿过这些类型；`*p` 取出里面的值，也可以赋值：`*total.lock() += 1`。

离开作用域时要做的事写在 `Drop` 里，按声明的相反顺序执行：

```janet
struct Step:
    name: str
impl Drop for Step:
    fn drop(mut self): print("结束", self.name)
let a = Step("外层")
if true:
    let b = Step("内层")
    print("进行中", a.name, b.name)
drop(a)                     # 也可以提前结束
print("完")
```
```text
进行中 外层 内层
结束 内层
结束 外层
完
```

## 15. 并发

```janet
import std.thread
from std.thread import Atomic, Mutex

let data = [i for i in 0..1000]
print(thread.par_map(data, x => x * x).iter().sum())      # 并行，结果保持顺序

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

编译器检查交给线程的闭包：它用到的值必须能安全地跨线程使用，否则不能通过编译；对全局常量的类型也有同样的要求。因此没有数据竞争：

```janet fail=E0318
import std.thread
var total = 0
thread.par_for(10, i => total += i)
```
```text
错误[E0318]: 闭包只能看捕获的变量 `total`，不能修改它
  --> 例子.heng:3:25
  |
2 | var total = 0
  |     ----- 从这里捕获
3 | thread.par_for(10, i => total += i)
  |                         ^^^^^
  = 建议：请改用 `for` 循环，或让闭包返回新值
发现 1 个错误
```

`thread.spawn` 的线程可能比当前函数活得久，所以要用 `own` 闭包把值带走；它只运行一次，所以线程可以改这些值、把它们交给别的函数，例如 `thread.spawn(own () => serve(conn))`。`par_for`、`par_map` 返回前会等全部完成，可以直接借用局部变量。

自己写的函数要把闭包交给线程时，给它标上 `@thread`，编译器就会对每个调用者做同样的检查。泛型的值要交给线程时，写上约束 `T: Send`（不带借用，也没有 `Cell` 之类只能在一个线程里用的东西）；会等线程全部结束的并行函数用 `T: Share`，它允许带着借用。

## 16. 模块与包

一个文件是一个模块。`import` 引入模块，`from … import` 引入名字：

```janet
import std.fs
import std.math as m
from std.path import join, extension

print(join("a", "b.txt"), extension("b.txt"), m.gcd(12, 18), fs.exists("没有这个文件"))
```
```text
a/b.txt txt 6 false
```

包是一个带 `heng.toml` 的目录，`src/` 里的 `store.heng` 就是模块 `store`；依赖的包按名字引入。命令见[工具](4-tools.md)。名字以 `_` 开头就只在本文件可见，其他都是公开的。

## 17. 测试

测试和代码写在一起，用 `heng test` 运行。每个测试在单独的进程里，所以一个测试崩溃不影响其他：

```janet test
fn reverse(s: str) -> str: s.chars().collect().reversed().iter().join("")

test "反转":
    assert reverse("abc") == "cba"
    assert reverse("你好") == "好你", "按字符，不是按字节"

test "可以用 ?":
    assert int.parse("12")? == 12
```
```text
例子
  ✓ 反转
  ✓ 可以用 ?
通过 2，失败 0
```

`assert` 失败时会显示比较两边的值：

```janet exit=101
let xs = [1, 2, 3]
assert xs.len() == 4, "少了一个"
```
```text
panic: 断言失败：xs.len() == 4
  左边：3
  右边：4
  说明：少了一个
  --> 例子.heng:2:1
```

## 18. unsafe 与 C

`unsafe:` 里可以使用裸指针、不检查边界的方法和 C 函数。编译器在这里不再保证安全，由写的人负责。普通代码几乎用不到它：越界检查的代价通常量不出来，见[性能报告](5-performance.md)。

**调用 C**：用 `extern fn` 声明。`@link("z")` 说明函数在哪个 C 库里（C 标准库不用写），`@symbol("名字")` 在两边名字不同时使用：

```janet
extern fn strlen(s: ptr[u8]) -> int
@link("m")
extern fn frexp(x: float, mut exp: i32) -> float
@symbol("getenv")
extern fn c_getenv(name: ptr[u8]) -> ptr[u8]

## 不安全的部分关在里面，外面看到的是普通函数
fn env(name: str) -> str!:
    let c = name.c_str()?                  # 末尾补上 0；里面已经有 0 时失败
    unsafe: str.from_c(c_getenv(c.ptr()))  # 复制成 str；空指针或不是 UTF-8 时失败

print(unsafe: strlen("你好".c_str()?.ptr()))
var e = 0i32
let m = unsafe: frexp(40.0, mut e)      # 由 C 填写的参数写 `mut`
print(m, e, env("HENG_没有这个").is_err())
```
```text
6
0.625 6 true
```

两边的写法对应如下，写了别的类型会报错：

| C | 衡 |
|---|---|
| `long` `int` `uint8_t` `double` `float` `bool` | `int` `i32` `u8` `float` `f32` `bool` |
| `int *out`（由 C 填写） | `mut out: i32` |
| `const char *s`，以 0 结尾 | `s: ptr[u8]`，传 `text.c_str()?.ptr()` |
| `const T *p, size_t n` | `p: ptr[T], n: int`，传 `xs.ptr(), xs.len()` |
| `const struct S *s`、`struct S *s` | `s: S`、`mut s: S`，`S` 要标 `@c_layout` |

`@c_layout` 让结构体的字段按顺序排列，和 C 一样；不标时编译器会调整顺序来减少空隙。不支持按值传递结构体、可变参数，也不能把衡的函数当回调交给 C。

**裸指针** `ptr[T]` 没有 `*` 和下标，每个动作都写明：`(p + i).read()` 按位取出，`.write(v)` 写入，`.get()`、`.get_mut()` 变成借用。配合 [`std.mem`](6-library.md) 可以写自己的容器，标准库里的 `List`、`Map` 就是这样写成的：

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
for w in ["不", "需", "要", "手", "动", "释", "放"]: s.push(w.copy())
print(s.pop(), s.pop())
```
```text
Some("放") Some("释")
```

以 `_` 开头的字段在别的文件里不可见，所以外面的代码无法破坏它的内部状态。

## 19. 附录

### 19.1 运算符优先级

从高到低，同一行优先级相同：

| 运算符 | 说明 |
|---|---|
| `x.f` `x[i]` `f(x)` `x?` | 访问、调用、传递失败 |
| `**` | 乘方，右结合；`-2 ** 2` 是 -4 |
| `-x` `~x` `*x` `mut x` `own x` `ref x` | 单目 |
| `as` | 原始转换 |
| `*` `/` `//` `%` `*%` | |
| `+` `-` `+%` `-%` | |
| `<<` `>>` | |
| `&` | |
| `^` | |
| `\|` | |
| `..` `..=` | 区间 |
| `??` | 默认值，右结合 |
| `==` `!=` `<` `<=` `>` `>=` `in` `not in` | 可以连写 |
| `not` | |
| `and` | |
| `or` | |

位运算比比较紧，所以 `x & 1 == 0` 就是 `(x & 1) == 0`。

### 19.2 关键字

`and as break case const continue dyn elif else enum extern false fn for if impl import in let match mut not or own pass raise ref return struct trait true unsafe var while`

`from`、`test`、`where`、`assert`、`type` 只在特定位置有特殊含义，仍可以当名字用。

### 19.3 属性

| 属性 | 用在 | 含义 |
|---|---|---|
| `@unique` | 结构体 | 即使字段都是朴素的，也不自动复制（例如编号、句柄） |
| `@track_caller` | 函数 | 里面的 panic 报告调用处的位置 |
| `@view` | 结构体 | 当作借用了别处的内容（内部用裸指针时） |
| `@interior` | 结构体 | 内容可以通过只读借用修改 |
| `@c_layout` | 结构体 | 字段的排列与 C 相同 |
| `@single_thread` | 结构体 | 不能交给别的线程 |
| `@thread` | 函数 | 闭包参数会交给别的线程，只运行一次 |
| `@parallel` | 函数 | 闭包参数会在多个线程里同时运行，返回前全部结束 |
| `@link("z")` | `extern fn` | 函数在哪个 C 库里 |
| `@symbol("名字")` | `extern fn` | C 里的名字与这里不同 |

### 19.4 对照表

| 想写 | Python | Rust | 衡 |
|---|---|---|---|
| 只读参数 | `def f(x)` | `fn f(x: &T)` | `fn f(x: T)` |
| 会修改的参数 | `def f(x)` | `fn f(x: &mut T)`，`f(&mut x)` | `fn f(mut x: T)`，`f(mut x)` |
| 拿走参数 | — | `fn f(x: T)` | `fn f(own x: T)` |
| 字符串 | `str` | `String`、`&str` | `str` |
| 长度 | `len(xs)` | `xs.len()` | `xs.len()` |
| 遍历并修改 | `for i in range(len(xs))` | `for x in &mut xs` | `for x in mut xs` |
| 可能没有 | `None` | `Option<T>` | `T?` |
| 可能失败 | `raise` / `try` | `Result<T, E>` | `T!`，`raise`，`?` |
| 默认值 | `x or 0` | `x.unwrap_or(0)` | `x ?? 0` |
| 条件表达式 | `a if c else b` | `if c { a } else { b }` | `if c: a else: b` |
| 计数 | `d[k] = d.get(k, 0) + 1` | `*m.entry(k).or_insert(0) += 1` | `m.entry(k, 0) += 1` |
| 返回借用 | — | `fn f<'a>(x: &'a str) -> &'a str` | `fn f(x: str) -> ref str` |
| 命令行提问 | `input("? ")` | `stdin().read_line(…)` | `io.input("? ")` |

写成别的语言的样子时，报错会直接给出衡的写法。

### 19.5 目前的限制

* 只支持 Linux x86-64。
* 没有固定长度的数组类型；小的列表字面量（不离开当前语句时）会自动放在栈上。
* 没有可变切片：`mut` 参数总是整个列表。对一段区间原地操作时传下标。
* 不写生命周期意味着少数安全的程序会被拒绝，例如把两个来源不同的借用分别存进同一个视图再分别返回。
* 模式可以拆开元组、结构体和枚举，不能拆开列表；先看长度，再用下标。
* 没有异步语法；并发用线程。
* 没有宏和编译期反射。JSON 互转是编译器支持的特例（`impl ToJson for 类型`）。
