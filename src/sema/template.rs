//! 标准库源码的小型模板：每种整数类型、每种元组长度各生成一份实现。
use crate::ty::IntTy;
use std::fmt::Write;

/// 展开 `#@expand … #@end` 之间的文本
pub fn expand(src: &str) -> String {
    let Some(a) = src.find("#@expand\n") else { return src.to_string() };
    let b = src.find("#@end\n").expect("缺少 #@end");
    let (head, body, tail) = (&src[..a], &src[a + 9..b], &src[b + 6..]);
    let mut out = String::with_capacity(src.len() * 8);
    out.push_str(head);
    for t in IntTy::ALL {
        let s = t.signed();
        let u = format!("u{}", t.bits());
        let min = t.min().to_string();
        let max = t.max().to_string();
        let (abs, uabs, neg) = if s { ("if self < 0: -self else: self", "(if self < 0: 0 -% (self as int) else: self as int) as u64", "self < 0") } else { ("self", "self as u64", "false") };
        let parse = if t == IntTy::U64 { "parse_u64" } else { "parse_int" };
        let mut x = body.replace("$ABSV", abs).replace("$ABS", uabs).replace("$NEG", neg).replace("$PARSE", parse).replace("$MIN", &min).replace("$MAX", &max).replace("$B", &t.bits().to_string()).replace("$U", &u).replace("$T", t.name());
        if t == IntTy::U64 { x = x.replace("#@range", "false"); } else { x = x.replace("#@range", &format!("v < {} or v > {}", min, max)); }
        out.push_str(&x);
    }
    out.push_str(tail);
    out
}

/// 2 到 8 元组的 Show/Eq/Ord/Hash/Copy
pub fn tuples() -> String {
    let mut s = String::from("## 元组的核心 trait 实现（由编译器生成）。\n");
    for n in 1..=8usize {
        let names: Vec<char> = "ABCDEFGH".chars().take(n).collect();
        let ty = if n == 1 { "(A,)".to_string() } else { format!("({})", names.iter().map(|c| c.to_string()).collect::<Vec<_>>().join(", ")) };
        let g = |b: &str| names.iter().map(|c| format!("{}: {}", c, b)).collect::<Vec<_>>().join(", ");
        let _ = writeln!(s, "impl[{}] Show for {}:\n    fn show(self, mut f: Formatter):\n        f.write(\"(\")", g("Show"), ty);
        for i in 0..n { if i > 0 { s.push_str("        f.write(\", \")\n"); } let _ = writeln!(s, "        f.nested(self.{})", i); }
        let _ = writeln!(s, "        f.write(\"{}\")", if n == 1 { ",)" } else { ")" });
        let _ = writeln!(s, "impl[{}] Eq for {}:\n    fn eq(self, other: Self) -> bool: {}", g("Eq"), ty, (0..n).map(|i| format!("self.{0} == other.{0}", i)).collect::<Vec<_>>().join(" and "));
        let _ = writeln!(s, "impl[{}] Ord for {}:\n    fn cmp(self, other: Self) -> int:", g("Ord"), ty);
        for i in 0..n - 1 { let _ = writeln!(s, "        let c{0} = self.{0}.cmp(other.{0})\n        if c{0} != 0: return c{0}", i); }
        let _ = writeln!(s, "        self.{0}.cmp(other.{0})", n - 1);
        let _ = writeln!(s, "impl[{}] Hash for {}:\n    fn hash(self, mut h: Hasher):", g("Hash"), ty);
        for i in 0..n { let _ = writeln!(s, "        self.{}.hash(mut h)", i); }
        let _ = writeln!(s, "impl[{}] Copy for {}:\n    fn copy(self) -> Self: ({}{})", g("Copy"), ty, (0..n).map(|i| format!("self.{}.copy()", i)).collect::<Vec<_>>().join(", "), if n == 1 { "," } else { "" });
    }
    s.push_str("impl Show for ():\n    fn show(self, mut f: Formatter): f.write(\"()\")\nimpl Eq for ():\n    fn eq(self, other: Self) -> bool: true\nimpl Ord for ():\n    fn cmp(self, other: Self) -> int: 0\nimpl Hash for ():\n    fn hash(self, mut h: Hasher): pass\nimpl Copy for ():\n    fn copy(self) -> Self: ()\n");
    s
}
