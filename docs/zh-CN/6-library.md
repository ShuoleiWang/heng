# 标准库参考

[English](../6-library.md)

<!-- 由 `heng doc --markdown` 生成；要修改内容，请改源码里 `##` 开头的说明 -->

在终端里可以随时查：`heng doc fs`、`heng doc List.sort_by`、`heng doc Regex`。

签名里 `mut` 表示会修改，`own` 表示拿走，什么都不写表示只是看；`-> T!` 表示可能失败，`-> T?` 表示可能没有。

## 不需要导入

### 内建函数

- `print(…, sep: str = " ", end: str = "\n")`：打印任意多个值
- `eprint(…, sep: str = " ", end: str = "\n")`：打印到标准错误
- `panic(msg: str) -> never`：报告程序缺陷并结束进程（退出码 101）。
- `todo() -> never`：占位：运行到这里就报告“尚未实现”并结束
- `drop[T](own x: T)`：立即析构一个值，不必等到作用域结束
- `replace[T](mut x: T, own value: T) -> T`：放进新值，取走旧值：`let old = replace(mut self.items, [])`
- `swap[T](mut a: T, mut b: T)`：交换两处的值；交换列表里的两项用 `xs.swap(i, j)`
- `discriminant[T](x: T) -> int`：枚举的变体序号

### 数字、布尔与字符

#### `int`

64 位有符号整数。`i8`…`i64`、`u8`…`u64` 有同样的方法。

- `min_value() -> int`：最小值与最大值
- `max_value() -> int`
- `parse(s: str) -> int!`：从文本解析，允许首尾空白、正负号和下划线
- `parse_base(s: str, base: int) -> int!`：按进制解析（2 到 36），不带前缀
- `abs(self) -> int`
- `min(self, other: int) -> int`
- `max(self, other: int) -> int`
- `clamp(self, lo: int, hi: int) -> int`：限制在 lo..=hi 之内
- `sign(self) -> int`：-1、0 或 1
- `is_even(self) -> bool`
- `pow(self, exp: int) -> int`：整数次幂，溢出时 panic
- `count_ones(self) -> int`：二进制中 1 的个数
- `leading_zeros(self) -> int`
- `trailing_zeros(self) -> int`
- `isqrt(self) -> int`：整数平方根
- `checked_add(self, other: int) -> int?`：溢出时返回 None 而不是 panic
- `checked_sub(self, other: int) -> int?`
- `checked_mul(self, other: int) -> int?`
- `saturating_add(self, other: int) -> int`：溢出时停在边界上
- `saturating_sub(self, other: int) -> int`
- `rotate_left(self, n: int) -> int`：循环移位

实现了：`Add, Copy, Eq, FromJson, Hash, Key, Mul, Number, Ord, Rem, Show, Sub, Sum[int], ToJson`

#### `float`

64 位浮点数。`f32` 有同样的方法。

- `parse(s: str) -> float!`
- `infinity() -> float`
- `nan() -> float`
- `max_value() -> float`
- `epsilon() -> float`：1.0 与下一个可表示的数之差
- `is_nan(self) -> bool`
- `is_finite(self) -> bool`
- `abs(self) -> float`
- `sqrt(self) -> float`
- `floor(self) -> float`：向下 / 向上 / 向零 / 四舍六入五成双取整，结果仍是 float；转整数请用 `int(x)`
- `ceil(self) -> float`
- `trunc(self) -> float`
- `round(self) -> float`
- `min(self, other: float) -> float`
- `max(self, other: float) -> float`
- `clamp(self, lo: float, hi: float) -> float`
- `sign(self) -> int`
- `bits(self) -> u64`：位模式
- `from_bits(b: u64) -> float`

实现了：`Add, Copy, Div, Eq, FromJson, Hash, Mul, Number, Ord, Show, Sub, Sum[float], ToJson`

#### `bool`

`true` 或 `false`

实现了：`Copy, Eq, FromJson, Hash, Ord, Show, ToJson`

#### `char`

一个 Unicode 字符

- `code(self) -> int`：Unicode 码点
- `len_utf8(self) -> int`
- `is_ascii(self) -> bool`
- `is_digit(self) -> bool`
- `is_alpha(self) -> bool`
- `is_alnum(self) -> bool`
- `is_space(self) -> bool`
- `is_upper(self) -> bool`
- `is_lower(self) -> bool`
- `upper(self) -> char`
- `lower(self) -> char`
- `to_digit(self, base: int = 10) -> int?`：作为某进制的数字，例如 `'f'.to_digit(16) == Some(15)`

实现了：`Copy, Eq, Hash, Ord, Pattern, Show, ToJson`

### 文本

#### `str`

字符串：总是有效的 UTF-8。字面量、切片、堆上的字符串都是同一个类型。

*拥有资源：赋值是移动，复制要写 `.copy()`*

- `new() -> str`
- `with_capacity(n: int) -> str`
- `from_utf8(own bytes: List[u8]) -> str!`：由字节构造；不是有效 UTF-8 时返回错误
- `from_utf8_lossy(own bytes: List[u8]) -> str`：由字节构造，无效的部分替换成 �
- `unsafe from_utf8_unchecked(own bytes: List[u8]) -> str`
- `len(self) -> int`：字节数（O(1)）。字符数用 `s.chars().len()`。
- `is_empty(self) -> bool`
- `ptr(self) -> ptr[u8]`：第一个字节的地址，交给 C 函数读取。末尾没有 `\0`：长度要一起传，或者改用 `c_str`
- `c_str(self) -> List[u8]!`：复制成 C 的字符串（以 `\0` 结尾）；C 函数用完之前要留着它：`let p = path.c_str()?`，再传 `p.ptr()`
- `unsafe from_c(p: ptr[u8]) -> str!`：复制 C 函数返回的、以 `\0` 结尾的字符串；不是有效 UTF-8 时返回错误
- `bytes(self) -> ref List[u8]`：借用为字节列表（零拷贝）
- `into_bytes(own self) -> List[u8]`：转为拥有的字节列表（不拷贝）
- `at(self, i: int) -> u8`
- `at_end(self, k: int) -> u8`
- `slice(self, lo: int, hi: int) -> ref str`：按字节位置切片（零拷贝）；必须落在字符边界上
- `slice_end(self, lo: int, hi: int, back: int) -> ref str`：`s[-2..]`、`s[..-1]`：`back` 说明哪一头从末尾数起，1 是左边，2 是右边
- `is_boundary(self, i: int) -> bool`：位置 i 是否是字符边界
- `chars(self) -> Chars`：按字符遍历；`for c in s` 与之相同
- `iter(self) -> Chars`
- `char_indices(self) -> CharIndices`：同时给出每个字符的字节位置
- `reserve(mut self, n: int)`
- `push(mut self, c: char)`：在末尾加一个字符
- `push_str(mut self, s: str)`：在末尾加一段字符串；与 `s += t` 相同
- `pop(mut self) -> char?`：取走最后一个字符
- `clear(mut self)`
- `truncate(mut self, n: int)`
- `insert(mut self, i: int, s: str)`
- `contains[P: Pattern](self, p: P) -> bool`
- `find[P: Pattern](self, p: P) -> int?`：第一次出现的字节位置
- `rfind[P: Pattern](self, p: P) -> int?`：最后一次出现的字节位置
- `count[P: Pattern](self, p: P) -> int`
- `starts_with[P: Pattern](self, p: P) -> bool`
- `ends_with[P: Pattern](self, p: P) -> bool`
- `strip_prefix[P: Pattern](self, p: P) -> ref str?`：去掉前缀；没有这个前缀时返回 None
- `strip_suffix[P: Pattern](self, p: P) -> ref str?`
- `trim(self) -> ref str`：去掉首尾空白（零拷贝）
- `trim_start(self) -> ref str`
- `trim_end(self) -> ref str`
- `trim_chars(self, set: str) -> ref str`：去掉首尾指定的字符
- `split[P: Pattern](self, sep: P) -> ref(self, sep) Split[P]`：按分隔符切开，每一段都是零拷贝的切片
- `split_once[P: Pattern](self, sep: P) -> (ref str, ref str)?`：在第一个分隔符处切成两半
- `words(self) -> Words`：按空白切开，忽略连续空白
- `lines(self) -> Lines`：按行切开，不含换行符
- `replace[P: Pattern](self, from: P, to: str) -> str`
- `upper(self) -> str`
- `lower(self) -> str`
- `repeat(self, n: int) -> str`
- `reversed(self) -> str`

实现了：`Add, AddAssign, Copy, Drop, Eq, FromJson, Hash, Key, Mul[int], Ord, Pattern, Show, ToJson`

### 容器

#### `List[T]`

动态数组。切片 `xs[a..b]` 是零拷贝的只读视图，类型同样是 `List[T]`。

*拥有资源：赋值是移动，复制要写 `.copy()`*

- `List[str].concat(self) -> str`：直接拼接
- `new() -> List[T]`
- `with_capacity(n: int) -> List[T]`：预留 n 个元素的空间
- `len(self) -> int`
- `is_empty(self) -> bool`
- `ptr(self) -> ptr[T]`：第一个元素的地址，交给 C 函数读取。列表增减之后，这个地址就不能再用
- `ptr_mut(mut self) -> ptr[T]`：同上，C 函数可以改写里面的元素（不能超出 `len()`）
- `reserve(mut self, n: int)`：保证还能放下 n 个元素而不再分配
- `push(mut self, own v: T)`：在末尾加入一个元素
- `pop(mut self) -> T?`：取走最后一个元素
- `insert(mut self, i: int, own v: T)`：在位置 i 插入，后面的元素后移
- `remove(mut self, i: int) -> T`：取走位置 i 的元素，后面的元素前移
- `swap_remove(mut self, i: int) -> T`：取走位置 i 的元素，用最后一个元素填补（不保持顺序，但很快）
- `clear(mut self)`
- `truncate(mut self, n: int)`：只保留前 n 个元素
- `retain(mut self, keep: fn(T) -> bool)`：只保留满足条件的元素
- `append(mut self, own other: List[T])`：把另一个列表的元素全部搬到末尾
- `extend[I: Iterator[T]](mut self, own it: I)`：依次加入迭代器产生的元素
- `swap(mut self, i: int, j: int)`
- `reverse(mut self)`
- `first(self) -> ref T?`：第一个元素
- `last(self) -> ref T?`
- `get(self, i: int) -> ref T?`：越界时返回 None 而不是 panic
- `get_mut(mut self, i: int) -> mut T?`
- `unsafe get_unchecked(self, i: int) -> ref T`：不检查边界。调用者必须保证 0 <= i < len。
- `unsafe get_unchecked_mut(mut self, i: int) -> mut T`
- `at(self, i: int) -> ref T`
- `at_mut(mut self, i: int) -> mut T`
- `at_end(self, k: int) -> ref T`
- `at_end_mut(mut self, k: int) -> mut T`
- `slice(self, lo: int, hi: int) -> ref List[T]`：`xs[lo..hi]`：零拷贝切片
- `slice_end(self, lo: int, hi: int, back: int) -> ref List[T]`：`xs[-2..]`、`xs[..-1]`：`back` 说明哪一头从末尾数起，1 是左边，2 是右边
- `iter(self) -> ListIter[T]`
- `iter_mut(mut self) -> ListIterMut[T]`
- `into_iter(own self) -> ListIntoIter[T]`
- `chunks(self, n: int) -> Chunks[T]`：每次给出 n 个元素的切片，最后一块可能更短
- `windows(self, n: int) -> Windows[T]`：所有长度为 n 的连续切片
- `filled(n: int, x: T) -> List[T]`：n 个相同的元素。也可以写 `[x] * n`。
- `resize(mut self, n: int, x: T)`：改变长度，用 x 填充新增的位置
- `extend_from(mut self, other: List[T])`：加入另一个列表各元素的拷贝
- `sorted(self) -> List[T] where T: Copy, T: Ord`：排好序的新列表
- `reversed(self) -> List[T]`：倒序的新列表
- `contains(self, x: T) -> bool`
- `index_of(self, x: T) -> int?`：第一个等于 x 的元素的位置
- `dedup(mut self)`：去掉相邻的重复元素（先 `sort` 就能去掉全部重复）
- `starts_with(self, other: List[T]) -> bool`
- `join(self, sep: str) -> str`：用分隔符连接成字符串：`["a", "b"].join(", ")`
- `sort(mut self) where T: Ord`：从小到大排序（稳定）
- `sort_by[K: Ord](mut self, own key: fn(T) -> K)`：按键排序：`people.sort_by(p => p.age)`；降序可以写 `p => -p.age`
- `sort_with(mut self, own compare: fn(T, T) -> int)`：用比较函数排序，返回负数表示 a 在前
- `lower_bound(self, x: T) -> int where T: Ord`：在有序列表里找到第一个不小于 x 的位置
- `binary_search(self, x: T) -> int? where T: Ord`：在有序列表里二分查找
- `enumerate(self) -> EnumerateIter[ListIter[T]]`：`for i, x in xs.enumerate():`
- `rev(self) -> ListRev[T]`：`for x in xs.rev():`
- `zip[U](self, other: List[U]) -> ref(self, other) ZipIter[ListIter[T], ListIter[U]]`：`for a, b in xs.zip(ys):`

实现了：`Add, AddAssign, Copy, Drop, Eq, FromJson, Hash, Mul[int], Ord, Show, ToJson`

#### `Map[K: Hash, V]`

键值映射。`{"a": 1}` 创建，`m[k]` 读取（没有则 panic），`m.get(k)` 返回可选值。

*拥有资源：赋值是移动，复制要写 `.copy()`*

- `new() -> Map[K, V]`
- `with_capacity(n: int) -> Map[K, V]`
- `len(self) -> int`
- `is_empty(self) -> bool`
- `at(self, k: K) -> ref V`：键对应的值；没有这个键时 panic
- `at_mut(mut self, k: K) -> mut V`
- `set_at(mut self, own k: K, own v: V)`：`m[k] = v`
- `insert(mut self, own k: K, own v: V) -> V?`：放入键值，返回被替换的旧值
- `get(self, k: K) -> ref V?`：键对应的值；没有则返回 None。常配合 `??`：`m.get(k) ?? 0`
- `get_mut(mut self, k: K) -> mut V?`
- `entry(mut self, own k: K, own init: V) -> mut V`：取得键对应的值；没有就先放入 `init`。计数：`m.entry(w, 0) += 1`
- `entry_with(mut self, own k: K, init: fn() -> V) -> mut V`：与 `entry` 相同，但只在需要时才计算初值：`groups.entry_with(k, () => []).push(x)`
- `contains(self, k: K) -> bool`
- `remove(mut self, k: K) -> V?`：删除键，返回它的值
- `clear(mut self)`
- `retain(mut self, keep: fn(K, V) -> bool)`：只保留满足条件的条目
- `iter(self) -> MapEntries[K, V]`：遍历 (键, 值)：`for k, v in m:`
- `iter_mut(mut self) -> MapEntriesMut[K, V]`：遍历时可以修改值：`for k, v in mut m:`
- `into_iter(own self) -> MapIntoIter[K, V]`
- `keys(self) -> MapKeys[K, V]`
- `values(self) -> MapValues[K, V]`
- `values_mut(mut self) -> MapValuesMut[K, V]`
- `extend(mut self, own other: Map[K, V])`：加入另一个映射的全部条目，重复的键以后者为准

实现了：`Copy, Drop, Eq, FromJson, Show, ToJson`

#### `Set[T: Hash]`

不重复元素的集合，遍历顺序是加入的顺序。`{1, 2, 3}` 创建。

*拥有资源：赋值是移动，复制要写 `.copy()`*

- `new() -> Set[T]`
- `len(self) -> int`
- `is_empty(self) -> bool`
- `contains(self, x: T) -> bool`
- `add(mut self, own x: T) -> bool`：加入元素；原本没有才返回 true
- `remove(mut self, x: T) -> bool`：删除元素；原本有才返回 true
- `clear(mut self)`
- `iter(self) -> MapKeys[T, ()]`
- `into_iter(own self) -> SetIntoIter[T]`
- `is_subset(self, other: Set[T]) -> bool`
- `union(self, other: Set[T]) -> Set[T]`：并集 `a | b`、交集 `a & b`、差集 `a - b` 也可以用运算符
- `intersect(self, other: Set[T]) -> Set[T]`
- `difference(self, other: Set[T]) -> Set[T]`

实现了：`BitAnd, BitOr, Eq, Show, Sub`

### 可能没有的值与错误

#### `Option[T]`

```heng
enum Option[T]:
    None
    Some(value: T)
```

可能没有的值，写作 `T?`。

*随内容而定：内容朴素时隐式复制，否则赋值是移动*

- `is_some(self) -> bool`
- `is_none(self) -> bool`
- `unwrap(own self) -> T`：取出值；没有值时 panic。能说清理由时请用 `expect`。
- `expect(own self, why: str) -> T`：取出值；没有值时带着说明 panic。
- `map[U](own self, f: fn(own T) -> U) -> U?`：变换里面的值
- `and_then[U](own self, f: fn(own T) -> U?) -> U?`：用一个可能失败的步骤继续
- `or_else(own self, f: fn() -> T?) -> T?`
- `filter(own self, f: fn(T) -> bool) -> T?`
- `ok_or(own self, own why: str) -> T!`：没有值时变成错误
- `take(mut self) -> T?`：取走值，原处留下 None
- `replace(mut self, own v: T) -> T?`：放入新值，返回旧值
- `as_ref(self) -> ref T?`：借用里面的值
- `as_mut(mut self) -> mut T?`
- `ref T?.copy(own self) -> T?`：借用变成自己的一份：`xs.first().copy()` 的类型是 `T?`

实现了：`FromJson, Show, ToJson`

#### `Result[T, E]`

```heng
enum Result[T, E]:
    Ok(value: T)
    Err(error: E)
```

可能失败的结果，写作 `T!`（错误类型默认为 `Error`）或 `T!E`。

*随内容而定：内容朴素时隐式复制，否则赋值是移动*

- `is_ok(self) -> bool`
- `is_err(self) -> bool`
- `ok(own self) -> T?`
- `err(own self) -> E?`
- `map[U](own self, f: fn(own T) -> U) -> U!E`
- `unwrap_err(own self) -> E`：取出错误；成功时 panic。多用在测试里。
- `map_err[F](own self, f: fn(own E) -> F) -> T!F`
- `unwrap(own self) -> T`：取出值；失败时带着错误信息 panic。
- `expect(own self, why: str) -> T`
- `context(own self, what: str) -> T!`：失败时补充一句上下文：`read(path).context("loading config")?`

实现了：`Show`

#### `Error`

通用错误。`raise "说明"` 会自动创建它。

*拥有资源：赋值是移动，复制要写 `.copy()`*

- `new(own message: str) -> Error`
- `message(self) -> ref str`

实现了：`Show`

### 迭代

#### `Iterator[Item]`

迭代器：惰性、零分配、编译后与手写循环相同。

- `next(mut self) -> Item?`：给出下一个元素；结束后返回 None
- `size_hint(self) -> int`：剩余元素的大致个数，用来预先分配空间
- `map[U](own self, own f: fn(own Item) -> U) -> MapIter[Self, Item, U]`：逐个变换
- `filter(own self, own f: fn(Item) -> bool) -> FilterIter[Self, Item]`：只留下满足条件的
- `filter_map[U](own self, own f: fn(own Item) -> U?) -> FilterMapIter[Self, Item, U]`：变换并丢掉 None
- `enumerate(own self) -> EnumerateIter[Self]`：配上从 0 开始的序号
- `zip[J: Iterator[B], B](own self, own other: J) -> ZipIter[Self, J]`：与另一个迭代器配对，短的先结束
- `chain[J: Iterator[Item]](own self, own other: J) -> ChainIter[Self, J]`
- `take(own self, n: int) -> TakeIter[Self]`
- `skip(own self, n: int) -> SkipIter[Self]`
- `take_while(own self, own f: fn(Item) -> bool) -> TakeWhileIter[Self, Item]`
- `skip_while(own self, own f: fn(Item) -> bool) -> SkipWhileIter[Self, Item]`
- `step(own self, n: int) -> StepIter[Self]`：每隔 n 个取一个
- `collect(own self) -> List[Item]`：收集成列表
- `to_set(own self) -> Set[Item] where Item: Hash`
- `to_map[K: Hash, V](own self) -> Map[K, V]`：由 (键, 值) 序列得到映射
- `each(own self, f: fn(own Item))`
- `fold[A](own self, own init: A, f: fn(own A, own Item) -> A) -> A`：从初值开始逐个合并
- `count(own self) -> int`
- `sum[N](own self) -> N where Item: Sum[N]`
- `min(own self) -> Item? where Item: Ord`
- `max(own self) -> Item? where Item: Ord`
- `min_by[K: Ord](own self, f: fn(Item) -> K) -> Item?`：键最小的元素：`people.iter().min_by(p => p.age)`
- `max_by[K: Ord](own self, f: fn(Item) -> K) -> Item?`
- `any(own self, f: fn(Item) -> bool) -> bool`
- `all(own self, f: fn(Item) -> bool) -> bool`
- `find(own self, f: fn(Item) -> bool) -> Item?`
- `position(own self, f: fn(Item) -> bool) -> int?`：第一个满足条件的元素的序号
- `nth(own self, n: int) -> Item?`
- `last(own self) -> Item?`
- `join(own self, sep: str) -> str where Item: Show`

#### `Range`

```heng
struct Range:
    start: int
    end: int
```

整数区间 `a..b`（不含 b）或 `a..=b`（含 b）

*朴素类型：赋值时隐式复制*

- `len(self) -> int`
- `is_empty(self) -> bool`
- `contains(self, x: int) -> bool`
- `iter(self) -> RangeIter`
- `rev(self) -> RangeRev`：倒着数
- `step(self, n: int) -> RangeStep`：每次前进 n

实现了：`Show`

### 堆与共享

#### `Box[T]`

放在堆上的单个值。用于递归类型和很大的值。

*拥有资源：赋值是移动，复制要写 `.copy()`*

- `new(own v: T) -> Box[T]`
- `into(own self) -> T`：把值搬回来，释放盒子

实现了：`Copy, DerefMut[T], Deref[T], Drop, Eq, FromJson, Hash, Ord, Show, ToJson`

#### `Shared[T]`

引用计数的共享所有权。`copy()` 只增加计数；最后一个持有者离开时释放。
计数是原子的，所以可以跨线程共享。内容默认只读：要修改请放进 `Cell` 或 `Mutex`。

*拥有资源：赋值是移动，复制要写 `.copy()`*

- `new(own v: T) -> Shared[T]`
- `count(self) -> int`：当前有多少个强引用
- `same(self, other: Shared[T]) -> bool`：是否指向同一个对象
- `weak(self) -> Weak[T]`：不阻止释放的弱引用，用来打破环
- `get_mut(mut self) -> mut T?`：只有唯一持有者时才能直接修改

实现了：`Copy, Deref[T], Drop, Eq, Hash, Ord, Show`

#### `Weak[T]`

`Shared` 的弱引用。

*拥有资源：赋值是移动，复制要写 `.copy()`*

- `get(self) -> Shared[T]?`：对象还活着时取得强引用

实现了：`Copy, Drop, Show`

#### `Cell[T]`

可以通过共享引用修改的格子，只能在单个线程里使用。
典型用法是 `Shared[Cell[T]]`。跨线程请用 `std.thread` 的 `Mutex`。

*拥有资源：赋值是移动，复制要写 `.copy()`*

- `new(own v: T) -> Cell[T]`
- `replace(self, own v: T) -> T`：放入新值，返回旧值
- `set(self, own v: T)`
- `with[R](self, f: fn(mut T) -> R) -> R`：在闭包执行期间独占地修改内容
- `into(own self) -> T`
- `get(self) -> T`：取得内容的一份拷贝

实现了：`Copy, Show`

### 格式化

#### `Formatter`

收集文本的缓冲区。实现 `Show` 时往里写。

*拥有资源：赋值是移动，复制要写 `.copy()`*

- `new() -> Formatter`
- `write(mut self, s: str)`：写入一段文本
- `push(mut self, c: char)`：写入一个字符
- `nested[T: Show](mut self, x: T)`：写入容器中的一个元素：字符串会带引号
- `precision(self) -> int?`：小数位数要求，例如 `f"{x:.2f}"` 是 2；没有要求时为 None
- `finish(own self) -> str`：取出结果

### 特征

#### `Show`

把值写成文本。`print`、`str(x)` 和 f-string 都靠它。自动派生。

- `show(self, mut f: Formatter)`

#### `Eq`

相等比较，对应 `==` 和 `!=`。自动派生。

- `eq(self, other: Self) -> bool`

#### `Ord`

全序比较，对应 `<` `<=` `>` `>=`。返回负数、0 或正数。自动派生。

- `cmp(self, other: Self) -> int`

#### `Hash`

可以作为 Map 的键、Set 的元素。自动派生。

- `hash(self, mut h: Hasher)`

#### `Copy`

深拷贝。拷贝有代价，所以必须写出来：`x.copy()`。自动派生。

- `copy(self) -> Self`

#### `Plain`

朴素数据：按位复制就是正确的拷贝，因此赋值、传参时自动复制。由编译器判断。

#### `Drop`

离开作用域时要做的清理（关文件、放锁……）。

- `drop(mut self)`

#### `Send`

可以交给另一个线程的值：里面没有只能在一个线程里用的东西，也不带借用。由编译器判断。

#### `Share`

可以让几个线程同时看的值：和 `Send` 一样，但可以带着借用，因为 `thread.par_map` 之类的函数会等全部线程结束。由编译器判断。

#### `Deref[T]`

智能指针：`.` 和下标会自动穿过它。

- `deref(self) -> ref T`

#### `DerefMut[T]`

- `deref_mut(mut self) -> mut T`

#### `Number`

数值类型的共同能力，用来写泛型算法。

- `zero() -> Self`
- `one() -> Self`
- `to_float(self) -> float`

#### `Sum[Out]`

能被累加成 Out。`sum()` 用它同时支持 `int` 和 `ref int` 元素。

- `sum_into(self, acc: Out) -> Out`
- `sum_zero() -> Out`

#### `Add[Rhs, Out]`

- `add(self, other: Rhs) -> Out`

#### `Sub[Rhs, Out]`

- `sub(self, other: Rhs) -> Out`

#### `Mul[Rhs, Out]`

- `mul(self, other: Rhs) -> Out`

#### `Div[Rhs, Out]`

- `div(self, other: Rhs) -> Out`

#### `Rem[Rhs, Out]`

- `rem(self, other: Rhs) -> Out`

#### `Neg[Out]`

- `neg(self) -> Out`

#### `BitAnd[Rhs, Out]`

- `bitand(self, other: Rhs) -> Out`

#### `BitOr[Rhs, Out]`

- `bitor(self, other: Rhs) -> Out`

#### `BitXor[Rhs, Out]`

- `bitxor(self, other: Rhs) -> Out`

#### `AddAssign[Rhs]`

- `add_assign(mut self, other: Rhs)`

#### `SubAssign[Rhs]`

- `sub_assign(mut self, other: Rhs)`

#### `MulAssign[Rhs]`

- `mul_assign(mut self, other: Rhs)`

#### `DivAssign[Rhs]`

- `div_assign(mut self, other: Rhs)`

## std.args

命令行参数解析，自动生成 `--help`。

    let a = args.Spec("greet", "向人问好")
        .option("name", "n", "向谁问好", default="世界")
        .flag("loud", "l", "大声一点")
        .rest("words", "要说的话")
        .parse()
    print(a.get("name"), a.flag("loud"), a.rest())

### `Spec`

描述程序接受哪些参数

*拥有资源：赋值是移动，复制要写 `.copy()`*

- `new(name: str, about: str = "") -> Spec`
- `flag(own self, name: str, short: str, help: str) -> Spec`：开关：`--loud` 或 `-l`。`short` 可以是空串
- `option(own self, name: str, short: str, help: str, own default: str? = None) -> Spec`：带值的选项：`--name 值`、`--name=值`、`-n 值`
- `positional(own self, name: str, help: str, own default: str? = None) -> Spec`：按位置给出的参数；没有默认值时必须提供
- `rest(own self, name: str, help: str) -> Spec`：接收剩下的全部参数
- `parse(self) -> Args`：解析本程序的命令行。有误时打印说明并以退出码 2 结束；`--help` 打印帮助后结束
- `parse_from(self, argv: List[str]) -> Args!`：解析给定的参数，不会结束程序
- `help(self) -> str`：帮助文本

### `Args`

解析的结果

*拥有资源：赋值是移动，复制要写 `.copy()`*

- `flag(self, name: str) -> bool`
- `opt(self, name: str) -> ref str?`：选项或位置参数的值；没有给出、也没有默认值时为 None
- `get(self, name: str) -> ref str`：必定有值的参数（必填，或者有默认值）
- `int(self, name: str) -> int!`：当作整数读取
- `rest(self) -> ref List[str]`

## std.collections

更多容器：双端队列、优先队列、计数器。

- `count[T: Hash, I: Iterator[T]](own it: I) -> Map[T, int]`：统计每个元素出现的次数
- `most_common[T: Hash + Copy](m: Map[T, int], n: int) -> List[(T, int)]`：出现次数最多的 n 个，按次数从多到少
- `group_by[T: Copy, K: Hash](xs: List[T], key: fn(T) -> K) -> Map[K, List[T]]`：按键分组：`group_by(words, w => w.len())`

### `Deque[T]`

双端队列：两端都能 O(1) 加入和取出。

*拥有资源：赋值是移动，复制要写 `.copy()`*

- `new() -> Deque[T]`
- `from_list(own xs: List[T]) -> Deque[T]`：由列表得到队列，列表的开头就是队首
- `len(self) -> int`
- `is_empty(self) -> bool`
- `push(mut self, own v: T)`：加到队尾
- `push_front(mut self, own v: T)`：加到队首
- `pop(mut self) -> T?`：取出队尾
- `pop_front(mut self) -> T?`：取出队首
- `first(self) -> ref T?`
- `last(self) -> ref T?`
- `clear(mut self)`
- `at(self, i: int) -> ref T`
- `at_mut(mut self, i: int) -> mut T`
- `at_end(self, i: int) -> ref T`
- `at_end_mut(mut self, i: int) -> mut T`
- `iter(self) -> DequeIter[T]`
- `into_iter(own self) -> DequeIntoIter[T]`

实现了：`Copy, Drop, Eq, Show`

### `Heap[T]`

优先队列：`pop()` 总是取出最小的元素。

想先取最大的，可以存入负数，或者用 `Heap.by` 指定比较方式。

*里面存着闭包：不能比闭包借用的东西活得更久*

- `new() -> Heap[T] where T: Ord`
- `by(own compare: fn(T, T) -> int) -> Heap[T]`：自己指定次序：负数表示 a 先出来
- `from_list(own xs: List[T]) -> Heap[T] where T: Ord`：由列表建堆，O(n)
- `len(self) -> int`
- `is_empty(self) -> bool`
- `peek(self) -> ref T?`：看一眼最小的元素
- `push(mut self, own v: T)`
- `pop(mut self) -> T?`
- `into_sorted(own self) -> List[T]`：按次序取出全部元素

## std.encoding

二进制与文本之间的编码：十六进制、Base64、URL 百分号编码。

- `hex(data: List[u8]) -> str`
- `from_hex(s: str) -> List[u8]!`
- `base64(data: List[u8]) -> str`
- `from_base64(s: str) -> List[u8]!`：解码 Base64；忽略空白，也接受 URL 用的 `-` `_` 和省略的 `=`
- `url_encode(s: str) -> str`：把文本变成可以放进网址的形式
- `url_decode(s: str) -> str`：还原网址里的文本；`+` 视为空格

## std.fs

文件系统：读写文件、目录操作。

    let text = fs.read("notes.txt")?
    fs.write("copy.txt", text)?

- `open(path: str) -> Reader!`：打开文件用于读取
- `create(path: str) -> Writer!`：创建文件用于写入；已有的内容会被清空
- `open_append(path: str) -> Writer!`：打开文件，在末尾追加
- `create_new(path: str) -> Writer!`：创建新文件；文件已经存在时出错
- `read(path: str) -> str!`：读取整个文本文件；内容不是 UTF-8 时出错
- `read_bytes(path: str) -> List[u8]!`
- `read_lines(path: str) -> List[str]!`：读取全部行，不含换行符
- `write(path: str, text: str) -> ()!`：写入整个文件，覆盖原有内容
- `write_bytes(path: str, data: List[u8]) -> ()!`
- `append(path: str, text: str) -> ()!`：在文件末尾追加文本
- `info(path: str) -> Info!`
- `exists(path: str) -> bool`
- `is_file(path: str) -> bool`
- `is_dir(path: str) -> bool`
- `list_dir(path: str) -> List[str]!`：目录里的名字，按字母顺序排列，不含 `.` 和 `..`
- `walk(path: str) -> List[str]!`：目录下的全部文件（包括各级子目录里的），返回以 path 开头的路径
- `make_dir(path: str) -> ()!`：创建目录，上级目录必须存在
- `make_dirs(path: str) -> ()!`：创建目录以及缺少的上级目录；已经存在也不算错
- `remove(path: str) -> ()!`：删除文件或空目录
- `remove_all(path: str) -> ()!`：删除文件，或者整个目录连同里面的全部内容。不会跟随符号链接
- `rename(from: str, to: str) -> ()!`：重命名或移动；目标已存在时覆盖它
- `copy(from: str, to: str) -> ()!`：复制文件内容
- `temp_dir() -> str`：系统的临时目录
- `make_temp_dir(prefix: str = "heng") -> str!`：创建一个新的空临时目录，返回它的路径。用完后请 `remove_all`

### `Kind`

```heng
enum Kind:
    File
    Dir
    Link
    Other
```

目录项的种类

*朴素类型：赋值时隐式复制*

### `Info`

```heng
struct Info:
    kind: Kind
    size: int
    modified: DateTime
    mode: int  # Unix 权限位
```

文件的基本信息

*朴素类型：赋值时隐式复制*

## std.hash

摘要算法：SHA-256、CRC-32。

- `sha256(data: List[u8]) -> List[u8]`
- `sha256_hex(text: str) -> str`：文本的 SHA-256，十六进制形式
- `crc32(data: List[u8]) -> u32`

### `Sha256`

可以分多次喂数据的 SHA-256

*拥有资源：赋值是移动，复制要写 `.copy()`*

- `new() -> Sha256`
- `update(mut self, data: List[u8])`
- `finish(own self) -> List[u8]`：32 字节的摘要

## std.http

HTTP/1.1：简单的客户端与多线程服务器。

    let r = http.get("http://localhost:8080/hello")?
    print(r.status, r.text())

    http.serve("127.0.0.1:8080", req => match req.path:
        case "/": Response.plain("你好")
        case _: Response.not_found()
    )?

还没有 TLS，所以不支持 `https://`。面向公网时请放在 nginx 之类的反向代理后面。

- `request(method: str, url: str, body: List[u8] = [], headers: Headers = Headers(), timeout: Duration = …) -> Response!`：发送请求。GET 与 HEAD 会跟随重定向；`timeout` 是建立连接和每次等待数据的最长时间
- `get(url: str) -> Response!`
- `post(url: str, body: str, kind: str = …) -> Response!`
- `post_json[T: ToJson](url: str, x: T) -> Response!`
- `serve(addr: str, handler: fn(Request) -> Response, threads: int = 32) -> ()!`：在地址上提供服务，一直运行。`threads` 个线程同时处理请求。

  `handler` 里 panic 会结束整个程序，所以请求内容引起的问题请用 `Result` 处理，回答 400
- `serve_on(l: Listener, handler: fn(Request) -> Response, threads: int = 32, limit: int = 0)`：与 `serve` 相同，但使用已经建立的监听；`limit` 大于 0 时处理这么多条连接后返回

### `Headers`

头部：名字不区分大小写，统一存成小写。同一个名字可以有几个值，例如 `Set-Cookie`

*拥有资源：赋值是移动，复制要写 `.copy()`*

- `new() -> Headers`
- `get(self, name: str) -> ref str?`：这个名字的（第一个）值
- `all(self, name: str) -> List[str]`：这个名字的全部值
- `set(mut self, name: str, value: str)`：设成这一个值，替换已有的
- `add(mut self, name: str, value: str)`：再加一个值，保留已有的。值里的换行会换成空格，所以不会多出别的头部
- `remove(mut self, name: str)`
- `len(self) -> int`
- `is_empty(self) -> bool`
- `iter(self) -> _HeaderIter`

### `Request`

```heng
struct Request:
    method: str
    path: str  # 路径，已解码，不含 `?` 之后的部分
    query: Map[str, str]
    headers: Headers
    body: List[u8]
    peer: str  # 对方地址
```

*拥有资源：赋值是移动，复制要写 `.copy()`*

- `text(self) -> str`
- `json[T: FromJson](self) -> T!`：把内容按 JSON 解析成指定类型

### `Response`

```heng
struct Response:
    status: int
    headers: Headers
    body: List[u8]
```

*拥有资源：赋值是移动，复制要写 `.copy()`*

- `text(self) -> str`
- `ok(self) -> bool`
- `read_json[T: FromJson](self) -> T!`
- `of(status: int, kind: str, own body: List[u8]) -> Response`
- `plain(body: str, status: int = 200) -> Response`
- `html(body: str, status: int = 200) -> Response`
- `json[T: ToJson](x: T, status: int = 200) -> Response`
- `not_found() -> Response`
- `redirect(to: str) -> Response`
- `with_header(own self, name: str, value: str) -> Response`：再加一个头部

### `Url`

```heng
struct Url:
    host: str
    port: str
    path: str  # 路径和查询，请求里就写成这样
```

`http://` 地址拆成的几部分

*拥有资源：赋值是移动，复制要写 `.copy()`*

- `parse(url: str) -> Url!`
- `join(self, to: str) -> Url!`：从这个地址出发，`Location` 之类的地址指向哪里

## std.io

输入与输出：标准输入、带缓冲的读取器和写入器。

逐行处理标准输入：

    for line in io.lines(): print(line.upper())

- `read_line() -> str?`：读标准输入的一行，不含换行符；到末尾返回 None
- `input(prompt: str = "") -> str?`：显示提示，然后读一行：`let name = io.input("名字：") ?? ""`
- `read_all() -> str!`：读完标准输入的全部内容
- `lines() -> StdinLines`：逐行读标准输入
- `flush()`：立即输出 `print` 缓冲的内容
- `is_terminal() -> bool`：标准输出是否是终端（而不是文件或管道）
- `stdout() -> Writer`：标准输出的写入器，用于大量输出二进制数据
- `stderr() -> Writer`

### `Reader`

带缓冲的读取器，来自文件、管道、网络连接或标准输入

*拥有资源：赋值是移动，复制要写 `.copy()`*

- `from_fd(fd: int, own name: str, owned: bool = true) -> Reader`：接管一个文件描述符
- `at_end(mut self) -> bool!`：是否没有更多内容了；需要时会等待新的数据到来
- `read_line(mut self, limit: int = int.max_value()) -> str?!`：读一行，不含换行符；到末尾返回 None。一行超过 `limit` 个字节时出错：读取不可信的来源时用它限制内存
- `read(mut self, n: int) -> List[u8]!`：读最多 n 个字节；返回空列表表示到了末尾
- `read_exact(mut self, n: int) -> List[u8]!`：恰好读 n 个字节，不够则出错
- `read_bytes(mut self) -> List[u8]!`：读到末尾
- `read_all(mut self) -> str!`：读到末尾，得到文本；内容不是 UTF-8 时出错
- `lines(own self) -> ReaderLines`：逐行迭代；读取失败会 panic，需要处理错误时请用 `read_line`

实现了：`Drop`

### `Writer`

带缓冲的写入器；离开作用域时自动写完并关闭

*拥有资源：赋值是移动，复制要写 `.copy()`*

- `from_fd(fd: int, own name: str, owned: bool = true) -> Writer`
- `write(mut self, s: str) -> ()!`
- `write_line(mut self, s: str) -> ()!`：写一段文本，再加上换行
- `write_bytes(mut self, data: List[u8]) -> ()!`
- `flush(mut self) -> ()!`：把缓冲的内容真正写出去
- `close(own self) -> ()!`：写完并关闭；与直接丢弃相比，可以得知最后一次写入是否成功

实现了：`Drop`

## std.json

JSON：解析、生成，以及与自己的类型互相转换。

    struct User:
        name: str
        age: int
    impl ToJson for User      # 没有方法体：按字段自动实现
    impl FromJson for User

    let u = json.decode[User](text)?
    print(json.encode(u))

不想定义类型时，用 `json.parse` 得到 `Json` 值：`j["user"]["name"].as_str() ?? "?"`。

- `parse(text: str) -> Json!`：解析 JSON 文本
- `encode[T: ToJson](x: T) -> str`：转换成 JSON 文本
- `encode_pretty[T: ToJson](x: T, indent: int = 2) -> str`：带缩进的 JSON 文本
- `decode[T: FromJson](text: str) -> T!`：从 JSON 文本得到指定类型的值
- `of[T: ToJson](x: T) -> Json`：把任何能写成 JSON 的值变成 `Json`

### `Json`

```heng
enum Json:
    Null
    Bool(value: bool)
    Int(value: int)
    Float(value: float)
    Text(value: str)
    List(items: List[Json])
    Object(fields: Map[str, Json])
```

任意 JSON 值

*拥有资源：赋值是移动，复制要写 `.copy()`*

- `is_null(self) -> bool`
- `as_bool(self) -> bool?`
- `as_int(self) -> int?`：整数；值不是整数时返回 None
- `as_float(self) -> float?`：数字，整数也可以
- `as_str(self) -> ref str?`
- `as_list(self) -> ref List[Json]?`
- `as_object(self) -> ref Map[str, Json]?`
- `get[K: Key](self, k: K) -> ref Json?`：按键名或序号取值；不存在时返回 None
- `at[K: Key](self, k: K) -> ref Json`：`j["a"][0]`：不存在时得到 `Null`，所以可以放心地一路写下去
- `at_mut[K: Key](mut self, k: K) -> mut Json`：对象的字段或列表的元素：字段不存在时先放入 Null；序号越界、或者这个值不是对象（列表）时 panic
- `pretty(self, indent: int = 2) -> str`：带缩进的文本

实现了：`FromJson, Show, ToJson`

### `Key`

可以放进 `j[…]` 的东西：键名或序号

- `find(self, j: Json) -> ref(j) Json?`
- `find_mut(self, mut j: Json) -> mut(j) Json`

### `JsonWriter`

逐步写出 JSON 文本；手写 `ToJson` 时使用

*拥有资源：赋值是移动，复制要写 `.copy()`*

- `new(indent: int = 0) -> JsonWriter`
- `finish(own self) -> str`
- `item(mut self)`：列表里的下一个元素之前调用
- `begin_list(mut self)`
- `end_list(mut self)`
- `begin_object(mut self)`
- `end_object(mut self)`
- `key(mut self, name: str)`：写字段名，接着应该写它的值
- `field[T: ToJson](mut self, name: str, value: T)`：写一个字段
- `raw(mut self, s: str)`：原样写出一段 JSON
- `number[T: Show](mut self, x: T)`：写出数字：直接写进结果，不经过临时字符串
- `text(mut self, s: str)`：写出文本：加引号，需要时转义

### `ToJson`

可以写成 JSON 的类型。`impl ToJson for 类型` 不写方法体时按字段自动实现

- `write_json(self, mut w: JsonWriter)`

### `FromJson`

可以从 JSON 得到的类型。`impl FromJson for 类型` 不写方法体时按字段自动实现

- `from_json(j: Json) -> Self!`
- `from_missing(name: str) -> Self!`：对象里没有这个字段时的值；`T?` 会得到 None，其他类型是错误

## std.math

数学函数与常数。

`sqrt`、`floor`、`abs` 等最常用的也可以直接写成方法：`x.sqrt()`。

- `PI: float = 3.141592653589793`
- `TAU: float = 6.283185307179586`
- `E: float = 2.718281828459045`
- `INF: float = 1.0 / 0.0`
- `NAN: float = 0.0 / 0.0`

- `sqrt(x: float) -> float`
- `cbrt(x: float) -> float`
- `hypot(x: float, y: float) -> float`：直角边为 x、y 时斜边的长度
- `sin(x: float) -> float`
- `cos(x: float) -> float`
- `tan(x: float) -> float`
- `asin(x: float) -> float`
- `acos(x: float) -> float`
- `atan(x: float) -> float`
- `atan2(y: float, x: float) -> float`：点 (x, y) 的方位角；注意参数顺序是先 y 后 x
- `sinh(x: float) -> float`
- `cosh(x: float) -> float`
- `tanh(x: float) -> float`
- `radians(deg: float) -> float`：角度转弧度
- `degrees(rad: float) -> float`：弧度转角度
- `exp(x: float) -> float`：e 的 x 次方
- `expm1(x: float) -> float`：`exp(x) - 1`，x 很小时更精确
- `ln(x: float) -> float`：自然对数
- `ln1p(x: float) -> float`：`ln(1 + x)`，x 很小时更精确
- `log2(x: float) -> float`
- `log10(x: float) -> float`
- `log(x: float, base: float) -> float`：以 base 为底的对数
- `pow(x: float, y: float) -> float`
- `gamma(x: float) -> float`：伽马函数：`gamma(n + 1)` 是 n 的阶乘
- `mul_add(a: float, b: float, c: float) -> float`：`a * b + c`，只舍入一次
- `copysign(x: float, sign: float) -> float`
- `lerp(a: float, b: float, t: float) -> float`：a 到 b 之间按比例 t 插值
- `is_close(a: float, b: float, rel: float = 1e-9, tol: float = 0.0) -> bool`：两数是否足够接近
- `gcd(a: int, b: int) -> int`：最大公约数
- `lcm(a: int, b: int) -> int`：最小公倍数
- `isqrt(n: int) -> int`：整数平方根：满足 r * r <= n 的最大整数 r
- `factorial(n: int) -> int`：n 的阶乘，n 不能超过 20
- `comb(n: int, k: int) -> int`：从 n 个里取 k 个的组合数
- `pow_mod(base: int, exp: int, m: int) -> int`：模意义下的幂：base ** exp % m；m 不超过 2 ** 31 时不会溢出
- `mean(xs: List[float]) -> float?`：算术平均数；空列表为 None
- `median(xs: List[float]) -> float?`：中位数
- `stddev(xs: List[float]) -> float?`：总体标准差

## std.mem

手工管理内存：实现自己的容器、和 C 交换数据时使用。

平时用不到它：`List`、`Box`、`Shared` 已经够用，而且不需要 `unsafe`。

- `size_of[T]() -> int`：一个 `T` 占多少字节
- `alloc[T](n: int) -> ptr[T]`：申请能放下 `n` 个 `T` 的内存，里面还没有值；用 `free` 归还
- `unsafe resize[T](p: ptr[T], n: int) -> ptr[T]`：改变 `alloc` 得到的内存的大小，内容原样搬过去；原来的指针不能再用
- `unsafe free[T](p: ptr[T])`：归还 `alloc` 得到的内存；里面的值要先用 `drop_at` 析构
- `unsafe copy[T](to: ptr[T], from: ptr[T], n: int)`：按位搬动 `n` 个值，两段可以重叠
- `unsafe drop_at[T](p: ptr[T])`：析构 `p` 处的值，不归还内存
- `forget[T](own x: T)`：放弃一个值而不析构它
- `addr_of[T](mut x: T) -> ptr[T]`：一个变量或字段的地址，例如传给 C 函数的输出参数

## std.net

网络：TCP 连接与监听。地址写作 `"主机:端口"`。

    var c = net.connect("example.com:80")?
    c.write("GET / HTTP/1.0\r\n\r\n")?
    print(c.read_all()?)

- `split_address(addr: str) -> (str, str)!`：拆分 `主机:端口`，支持 `[::1]:80`
- `connect(addr: str, timeout: Duration = …) -> Stream!`：建立连接；超时默认 30 秒
- `listen(addr: str) -> Listener!`：开始监听，例如 `net.listen("127.0.0.1:8080")?`

### `Stream`

一条 TCP 连接。写入有缓冲，读取之前会自动把缓冲的内容发出去

*拥有资源：赋值是移动，复制要写 `.copy()`*

- `write(mut self, s: str) -> ()!`
- `write_bytes(mut self, b: List[u8]) -> ()!`
- `flush(mut self) -> ()!`
- `at_end(mut self) -> bool!`：对方是否已经关闭连接；没有读到的内容时会等待
- `read_line(mut self, limit: int = int.max_value()) -> str?!`：读一行，不含换行符；对方关闭连接时返回 None。一行超过 `limit` 个字节时出错
- `read(mut self, n: int) -> List[u8]!`：读最多 n 个字节；空列表表示对方已关闭
- `read_exact(mut self, n: int) -> List[u8]!`
- `read_all(mut self) -> str!`：读到对方关闭连接
- `read_bytes(mut self) -> List[u8]!`
- `set_timeout(mut self, d: Duration)`：读写超过这么久没有进展就出错
- `peer(self) -> str`：对方的地址
- `local(self) -> str`

### `Listener`

等待别人连接的端口

*拥有资源：赋值是移动，复制要写 `.copy()`*

- `accept(self) -> Stream!`：等待下一条连接
- `address(self) -> str`：实际监听的地址；端口写 0 时由系统分配，用它得知结果

实现了：`Drop`

## std.os

操作系统：命令行参数、环境变量、当前目录和系统错误。

- `unsafe from_c(p: ptr[u8]) -> str`：复制一段以 0 结尾的 C 文本
- `errno() -> int`：最近一次失败的系统调用的错误码
- `error_text(code: int) -> str`：把错误码翻译成说明
- `last_error(what: str) -> Error`：用最近的系统错误构造 Error：`无法打开 a.txt：文件或目录不存在`
- `args() -> List[str]`：命令行参数，不含程序名
- `program() -> str`：程序自己的路径
- `exit(code: int) -> never`：立即结束程序；0 表示成功。不会运行析构
- `env(name: str) -> str?`：读环境变量
- `set_env(name: str, value: str)`：修改环境变量，影响本进程和之后启动的子进程。名字不能为空，也不能含 `=`
- `unset_env(name: str)`
- `cwd() -> str!`：当前工作目录
- `set_cwd(path: str) -> ()!`
- `pid() -> int`
- `cpu_count() -> int`：可以同时运行的线程数

## std.path

文件路径：拼接、拆分与规范化。路径就是普通文本，分隔符是 `/`。

- `join(a: str, b: str) -> str`：拼接路径；后面的部分是绝对路径时直接采用它：`join("a", "b.txt")` 是 `a/b.txt`
- `is_absolute(p: str) -> bool`
- `name(p: str) -> ref str`：最后一部分：`a/b.txt` → `b.txt`
- `parent(p: str) -> ref str`：所在目录：`a/b.txt` → `a`；没有目录部分时是 `.`
- `extension(p: str) -> ref str`：扩展名，不含点：`a/b.tar.gz` → `gz`；没有则为空
- `stem(p: str) -> ref str`：去掉扩展名的文件名：`a/b.txt` → `b`
- `with_extension(p: str, ext: str) -> str`：换掉扩展名：`with_extension("a/b.txt", "md")` 是 `a/b.md`
- `normalize(p: str) -> str`：消去 `.`、`..` 和重复的 `/`，不访问文件系统
- `absolute(p: str) -> str!`：变成绝对路径

## std.process

运行其他程序。

    let out = process.run(["git", "status", "--short"])?
    if out.ok(): print(out.stdout)

参数按原样传给程序，不经过 shell，所以不用担心引号和空格。

- `run(argv: List[str]) -> Output!`：运行程序并收集输出；第一个元素是程序名
- `shell(line: str) -> Output!`：用 shell 执行一行命令。不要把不可信的内容拼进去

### `Output`

```heng
struct Output:
    code: int  # 退出码；被信号终止时是负的信号编号
    stdout: str
    stderr: str
```

程序运行的结果

*拥有资源：赋值是移动，复制要写 `.copy()`*

- `ok(self) -> bool`
- `check(own self) -> Output!`：退出码不为 0 时变成错误，附上标准错误的内容

### `Command`

逐步描述要运行的程序：`Command("cc").arg("-O2").arg(file).dir("build").run()?`

*拥有资源：赋值是移动，复制要写 `.copy()`*

- `new(program: str) -> Command`
- `arg(own self, a: str) -> Command`
- `args(own self, v: List[str]) -> Command`
- `env(own self, name: str, value: str) -> Command`：设置一个环境变量，其余的从当前进程继承
- `dir(own self, path: str) -> Command`：在哪个目录里运行
- `input(own self, text: str) -> Command`：作为标准输入交给程序的文本
- `run(self) -> Output!`：运行到结束，收集输出
- `status(self) -> int!`：运行到结束，输入输出直接使用当前终端；返回退出码
- `spawn(self) -> Child!`：启动后立即返回，用 `Child` 与它交互

### `Child`

```heng
struct Child:
    pid: int
    stdin: Writer  # 写给子进程标准输入的内容；写完后 `close_stdin`
    stdout: Reader  # 子进程的标准输出
```

正在运行的子进程

*拥有资源：赋值是移动，复制要写 `.copy()`*

- `close_stdin(mut self)`
- `wait(mut self) -> int`：等它结束，返回退出码
- `try_wait(mut self) -> int?`：已经结束时返回退出码，否则返回 None
- `kill(mut self)`：强制结束

实现了：`Drop`

## std.random

随机数。不要用来生成密码或密钥，那种场合请用 `random.secure_bytes`。

    random.int(1..7)          # 掷骰子
    random.choice(names)
    var rng = Rng(42)         # 固定种子，结果可以重现

- `int(r: Range) -> int`
- `float() -> float`
- `chance(p: float) -> bool`
- `bool() -> bool`
- `normal(mean: float = 0.0, stddev: float = 1.0) -> float`
- `choice[T](xs: List[T]) -> ref T`
- `shuffle[T](mut xs: List[T])`
- `sample[T: Copy](xs: List[T], k: int) -> List[T]`
- `secure_bytes(n: int) -> List[u8]`：适合用于密钥的随机字节，直接来自操作系统

### `Rng`

随机数发生器（xoshiro256++）

*拥有资源：赋值是移动，复制要写 `.copy()`*

- `new(seed: int) -> Rng`：同样的种子总是产生同样的序列
- `from_system() -> Rng`：用系统提供的随机种子创建
- `bits(mut self) -> u64`：64 个随机位
- `int(mut self, r: Range) -> int`：范围内的均匀整数，不含上界：`rng.int(0..10)`
- `float(mut self) -> float`：[0, 1) 内的均匀小数
- `chance(mut self, p: float) -> bool`：以概率 p 返回 true
- `bool(mut self) -> bool`
- `normal(mut self, mean: float = 0.0, stddev: float = 1.0) -> float`：正态分布
- `choice[T](mut self, xs: List[T]) -> ref(xs) T`：随机挑一个元素；列表为空时 panic
- `shuffle[T](mut self, mut xs: List[T])`：打乱顺序
- `sample[T: Copy](mut self, xs: List[T], k: int) -> List[T]`：不重复地随机取 k 个

## std.regex

正则表达式。找一处匹配的时间最多与文本长度成正比，不会因为某些写法突然变得极慢。

    let re = Regex(r"(\w+)@(\w+)\.com")?
    if let Some(m) = re.find(text): print(m.group(1))

支持：`.` `[a-z]` `[^…]` `\d \w \s \b`（大写字母取反）`^ $` `* + ? {2,5}`（后加 `?` 为尽量少）
`(…)` `(?:…)` `(?<名字>…)` `|`，以及开头的 `(?i)` 忽略大小写、`(?m)` 多行、`(?s)` 让 `.` 匹配换行。
`\d` 只指 0–9；`\w` 包括各种文字的字母和数字，所以能匹配汉字。

### `Regex`

编译好的正则表达式，可以反复使用，也可以由多个线程同时使用

*拥有资源：赋值是移动，复制要写 `.copy()`*

- `new(pattern: str) -> Regex!`：编译；写法有误时返回错误
- `is_match(self, s: str) -> bool`：文本里有没有匹配的部分
- `full_match(self, s: str) -> ref(s) Match?`：整段文本是否匹配
- `find(self, s: str) -> ref(s) Match?`：最靠左的匹配
- `find_all(self, s: str) -> ref(s) List[Match]`：全部互不重叠的匹配。遇到空的匹配，从下一个字符继续找
- `replace(self, s: str, with: str) -> str`：替换全部匹配。`with` 里 `$1`、`${名字}` 代表分组，`$$` 是美元符号
- `replace_with(self, s: str, f: fn(Match) -> str) -> str`：用闭包计算每处替换成什么
- `split(self, s: str) -> List[str]`：以匹配的部分为分隔符拆开

实现了：`Copy, Eq, Show`

### `Match`

```heng
struct Match:
    start: int
    end: int
```

一处匹配

*视图：里面借用了别处的内容*

- `new(s: str, start: int, end: int, own caps: List[int], names: Shared[Map[str, int]]) -> ref(s) Self`
- `text(self) -> ref(self._s) str`：匹配到的文本
- `group(self, n: int) -> ref(self._s) str?`：第 n 个分组；没有参与匹配时为 None
- `name(self, n: str) -> ref(self._s) str?`：按名字取分组
- `expand(self, t: str) -> str`：展开 `$1`、`${name}`

实现了：`Show`

## std.thread

线程：启动与等待、并行循环、互斥锁、原子整数和通道。

编译器会检查交给线程的闭包：它用到的每个值都必须能安全地被别的线程使用。

    let t = thread.spawn(own () => heavy(data))
    print(t.join())

    let squares = thread.par_map(xs, x => x * x)

- `cpu_count() -> int`：可以同时运行的线程数
- `spawn[T: Send](own f: fn() -> T) -> Thread[T]`：在新线程里运行闭包
- `par_for(n: int, f: fn(int), threads: int = 0)`：把 0..n 分给多个线程，每个下标恰好处理一次；全部完成后才返回
- `par_map[T: Share, U: Share](xs: List[T], f: fn(T) -> U) -> List[U]`：并行版的 `map`，结果保持原来的顺序
- `par_each[T: Share](mut xs: List[T], f: fn(mut T))`：并行地修改每个元素
- `par_fold[A: Send](n: int, zero: fn() -> A, add: fn(mut A, int), merge: fn(mut A, own A)) -> A`：并行求和之类的归约：每段从 `zero()` 开始用 `add` 累加，最后用 `merge` 合并
- `channel[T: Send](cap: int = 0) -> (Sender[T], Receiver[T])`：创建通道，返回发送端和接收端。`cap` 是最多积压多少个，0 表示不限

### `Thread[T]`

正在运行的线程。离开作用域时会等它结束；不想等就调用 `detach()`。

*拥有资源：赋值是移动，复制要写 `.copy()`*

- `join(own self) -> T`：等线程结束，取得它的返回值
- `detach(own self)`：不再等待：线程自己继续运行，直到程序退出

实现了：`Drop`

### `Atomic`

多个线程可以同时读写的整数

*拥有资源：赋值是移动，复制要写 `.copy()`*

- `new(v: int) -> Atomic`
- `get(self) -> int`
- `set(self, v: int)`
- `add(self, n: int) -> int`：加上 n，返回相加之前的值
- `swap(self, v: int) -> int`：换成新值，返回旧值
- `compare_set(self, old: int, new: int) -> bool`：只有当前值等于 old 才换成 new；返回是否换成功

实现了：`Show`

### `Mutex[T]`

保护一个值的锁：先拿到锁才能看到里面的内容，所以不可能忘记加锁。

    let total = Mutex(0)
    *total.lock() += 1

*拥有资源：赋值是移动，复制要写 `.copy()`*

- `new(own v: T) -> Mutex[T]`
- `lock(self) -> Guard[T]`：加锁。返回的守卫离开作用域时自动解锁
- `with[R](self, f: fn(mut T) -> R) -> R`：在持有锁的情况下运行闭包
- `into(own self) -> T`：取出内容；不再需要锁

实现了：`Show`

### `Guard[T]`

持有锁的凭证，用起来就像里面的值本身

*视图：里面借用了别处的内容*

实现了：`DerefMut[T], Deref[T], Drop`

### `Condition`

条件变量：持有锁时等待某件事发生

*拥有资源：赋值是移动，复制要写 `.copy()`*

- `new() -> Condition`
- `wait[T](self, mut g: Guard[T])`：暂时放开锁并等待通知，返回前重新持有锁。可能提前醒来，所以要放在循环里检查条件
- `notify_one(self)`
- `notify_all(self)`

### `Sender[T]`

通道的发送端。`copy()` 可以得到更多发送端；全部离开后通道关闭

*拥有资源：赋值是移动，复制要写 `.copy()`*

- `send(self, own v: T) -> bool`：发送一个值，通道满时等待。接收端都不在了就返回 false

实现了：`Copy, Drop`

### `Receiver[T]`

通道的接收端。`for x in rx:` 会一直取到通道关闭

*拥有资源：赋值是移动，复制要写 `.copy()`*

- `recv(self) -> T?`：取一个值，没有时等待。发送端都不在了、也没有剩余的值时返回 None
- `try_recv(self) -> T?`：不等待：现在没有值就返回 None

实现了：`Copy, Drop, Iterator[T]`

## std.time

时间：时长、计时、日期与时间。

    let t = time.start()
    work()
    print(f"用了 {t.elapsed()}")

- `seconds(x: float) -> Duration`
- `millis(x: float) -> Duration`
- `micros(x: float) -> Duration`
- `nanos(x: int) -> Duration`
- `minutes(x: float) -> Duration`
- `hours(x: float) -> Duration`
- `days(x: float) -> Duration`
- `sleep(d: Duration)`：程序停在这里一段时间：`time.sleep(time.millis(100))`
- `start() -> Instant`：开始计时
- `measure[T](f: fn() -> T) -> (T, Duration)`：运行闭包，返回它的结果和用时
- `now() -> DateTime`：现在的本地时间
- `utc_now() -> DateTime`
- `unix() -> float`：现在的 Unix 时间，单位秒
- `is_leap(y: int) -> bool`
- `days_in_month(y: int, m: int) -> int`

### `Duration`

一段时间，精确到纳秒。用 `time.seconds(1.5)`、`time.millis(20)` 创建，单位总是写明的

*朴素类型：赋值时隐式复制*

- `of_nanos(ns: int) -> Duration`
- `seconds(self) -> float`
- `millis(self) -> float`
- `micros(self) -> float`
- `nanos(self) -> int`

实现了：`Add, Mul[int], Show, Sub`

### `Instant`

单调时钟上的一个时刻，只用来计算时长

*朴素类型：赋值时隐式复制*

- `now() -> Instant`
- `elapsed(self) -> Duration`：从这个时刻到现在
- `since(self, earlier: Instant) -> Duration`：从 earlier 到这个时刻

### `DateTime`

```heng
struct DateTime:
    year: int
    month: int
    day: int
    hour: int
    minute: int
    second: int
    nanos: int
    offset: int  # 比 UTC 快多少秒
```

日期和时间，带有与 UTC 的时差

*朴素类型：赋值时隐式复制*

- `from_unix(s: int, offset: int = 0) -> DateTime`：Unix 时间（秒）对应的 UTC 时间
- `from_unix_nanos(ns: int, offset: int = 0) -> DateTime`：Unix 时间（纳秒）对应的 UTC 时间
- `unix(self) -> int`：Unix 时间，单位秒
- `unix_nanos(self) -> int`：Unix 时间，单位纳秒。只能表示 1677 年到 2262 年之间的时间，超出时 panic
- `to_utc(self) -> DateTime`：同一时刻的 UTC 表示
- `to_local(self) -> DateTime`：同一时刻的本地时间表示
- `weekday(self) -> int`：星期几，1 是星期一，7 是星期日
- `day_of_year(self) -> int`：一年中的第几天，从 1 开始
- `add(self, d: Duration) -> DateTime`：过了 d 之后的时间；d 可以是负的
- `since(self, earlier: DateTime) -> Duration`：从 earlier 到这个时刻经过了多久。相差超过 292 年时 panic：`Duration` 放不下
- `format(self, spec: str) -> str`：按格式输出。支持 %Y %m %d %H %M %S %f(微秒) %z %a %b %j %y %e %F %T %%
- `parse(s: str) -> DateTime!`：解析 ISO 8601：`2025-01-31`、`2025-01-31T08:30:00Z`、`2025-01-31 08:30:00.5+08:00`

实现了：`Eq, Hash, Ord, Show`
