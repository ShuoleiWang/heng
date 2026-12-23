//! 调试信息（DWARF 4，经由 LLVM 元数据）。
//!
//! - 语言标为 Rust：gdb 因此能直接显示带数据的枚举；
//! - 每个变量按"从哪里开始可见"得到自己的词法块，同名变量不会混在一起；
//! - 标准库的文件名写作 `<std>/…`，调试器据此默认跳过它们。
use super::*;
use crate::tr;

#[derive(Default)]
pub struct Dbg {
    nodes: Vec<String>,
    files: Map<u32, u32>,
    types: Map<Ty, u32>,
    locs: Map<(u32, u32, u32), u32>,
    basic: Map<&'static str, u32>,
}
/// 一个函数里的可见范围：从 lo 到 hi，对应的作用域节点
struct Range { lo: u32, hi: u32, node: u32 }
pub struct FnDbg { pub sp: u32, file: u32, line: u32, ranges: Vec<Range> }

const CU: u32 = 0;
fn quote(s: &str) -> String {
    let mut t = String::with_capacity(s.len() + 2);
    t.push('"');
    for b in s.bytes() { if (32..127).contains(&b) && b != b'"' && b != b'\\' { t.push(b as char) } else { let _ = write!(t, "\\{:02X}", b); } }
    t.push('"');
    t
}
impl Dbg {
    pub fn new() -> Dbg {
        let mut d = Dbg::default();
        for s in ["", "!{i32 7, !\"Dwarf Version\", i32 4}", "!{i32 2, !\"Debug Info Version\", i32 3}", "!DISubroutineType(types: !{null})"] { d.nodes.push(s.into()); }
        d
    }
    fn add(&mut self, s: String) -> u32 { self.nodes.push(s); self.nodes.len() as u32 - 1 }
    fn reserve(&mut self) -> u32 { self.add(String::new()) }
    fn file(&mut self, p: &Program, f: u32) -> u32 {
        if let Some(n) = self.files.get(&f) { return *n; }
        let s = &p.sm.files[f as usize];
        let dir = if s.is_std { "/".to_string() } else { std::env::current_dir().map(|d| d.to_string_lossy().into_owned()).unwrap_or_else(|_| "/".into()) };
        let n = self.add(format!("!DIFile(filename: {}, directory: {})", quote(&s.path), quote(&dir)));
        self.files.insert(f, n);
        n
    }
    pub fn finish(mut self) -> String {
        let main = self.files.values().copied().min().unwrap_or(CU);
        if main == CU { return String::new(); }
        self.nodes[CU as usize] = format!("distinct !DICompileUnit(language: DW_LANG_Rust, file: !{main}, producer: \"heng {}\", isOptimized: false, runtimeVersion: 0, emissionKind: FullDebug, splitDebugInlining: false, nameTableKind: None)", env!("CARGO_PKG_VERSION"));
        let mut s = String::from("\ndeclare void @llvm.dbg.declare(metadata, metadata, metadata)\n!llvm.dbg.cu = !{!0}\n!llvm.module.flags = !{!1, !2}\n");
        for (i, n) in self.nodes.iter().enumerate() { let _ = writeln!(s, "!{} = {}", i, n); }
        s
    }
    /// 源码位置对应的调试位置
    pub fn loc(&mut self, p: &Program, d: &FnDbg, sp: Span) -> u32 {
        let (line, col) = if sp.file == d.file && sp.hi > 0 { let (l, c) = p.sm.files[sp.file as usize].line_col(sp.lo); (l as u32 + 1, c as u32 + 1) } else { (d.line, 0) };
        // 范围要么嵌套要么不相交：起点最靠后的就是最内层
        let scope = if sp.file == d.file { d.ranges.iter().filter(|r| r.lo <= sp.lo && sp.lo < r.hi).max_by_key(|r| (r.lo, std::cmp::Reverse(r.hi))).map_or(d.sp, |r| r.node) } else { d.sp };
        self.at(line, col, scope)
    }
    fn at(&mut self, line: u32, col: u32, scope: u32) -> u32 {
        if let Some(n) = self.locs.get(&(line, col, scope)) { return *n; }
        let n = self.add(format!("!DILocation(line: {line}, column: {}, scope: !{scope})", col.min(65535)));
        self.locs.insert((line, col, scope), n);
        n
    }
    fn basic(&mut self, name: &'static str, bits: u64, enc: &str) -> u32 {
        if let Some(n) = self.basic.get(name) { return *n; }
        let n = self.add(format!("!DIBasicType(name: \"{name}\", size: {bits}, encoding: {enc})"));
        self.basic.insert(name, n);
        n
    }
}

/// 字段列表：（名字, 类型节点, 字节偏移, 字节大小, 对齐）
type Fields = Vec<(String, u32, u64, u64, u64)>;
fn members(d: &mut Dbg, scope: u32, v: &Fields) -> String {
    let ids: Vec<String> = v.iter().map(|(n, t, off, size, al)| format!("!{}", d.add(format!("!DIDerivedType(tag: DW_TAG_member, name: {}, scope: !{scope}, baseType: !{t}, size: {}, align: {}, offset: {})", quote(n), size * 8, al * 8, off * 8)))).collect();
    format!("!{{{}}}", ids.join(", "))
}
fn ty(cg: &mut Cg, t: Ty) -> u32 {
    if let Some(n) = cg.dbg.as_ref().unwrap().types.get(&t) { return *n; }
    let name = cg.p.show(t);
    let l = cg.layout(t);
    macro_rules! d { () => { cg.dbg.as_mut().unwrap() } }
    let n = match t.kind() {
        TyKind::Int(i) => d!().basic(i.name(), i.bits() as u64, if i.signed() { "DW_ATE_signed" } else { "DW_ATE_unsigned" }),
        TyKind::Float(32) => d!().basic("f32", 32, "DW_ATE_float"),
        TyKind::Float(_) => d!().basic("float", 64, "DW_ATE_float"),
        TyKind::Bool => d!().basic("bool", 8, "DW_ATE_boolean"),
        TyKind::Char => d!().basic("char", 32, "DW_ATE_UTF"),
        _ => { let id = d!().reserve(); id }
    };
    d!().types.insert(t, n);
    let raw = d!().basic("u8", 8, "DW_ATE_unsigned");
    let word = |cg: &mut Cg| cg.dbg.as_mut().unwrap().basic("int", 64, "DW_ATE_signed");
    let addr = |cg: &mut Cg| { let d = cg.dbg.as_mut().unwrap(); if let Some(n) = d.basic.get("ptr") { return *n; } let n = d.add(format!("!DIDerivedType(tag: DW_TAG_pointer_type, name: \"ptr\", baseType: !{raw}, size: 64)")); d.basic.insert("ptr", n); n };
    let record = |cg: &mut Cg, fs: &[(&str, u32)]| -> String {
        let v: Fields = fs.iter().enumerate().map(|(i, (n, t))| (n.to_string(), *t, i as u64 * 8, 8, 8)).collect();
        let m = members(cg.dbg.as_mut().unwrap(), n, &v);
        format!("distinct !DICompositeType(tag: DW_TAG_structure_type, name: {}, size: {}, align: 64, elements: {m})", quote(&name), fs.len() * 64)
    };
    // 一个变体（或结构体、元组）的字段
    let fields = |cg: &mut Cg, names: Vec<String>, tys: Vec<Ty>, offs: &[u64]| -> Fields { names.into_iter().zip(tys).zip(offs).map(|((n, t), o)| { let x = cg.layout(t); (n, ty(cg, t), *o, x.size, x.align) }).collect() };
    let text = match t.kind() {
        TyKind::Int(_) | TyKind::Float(_) | TyKind::Bool | TyKind::Char => return n,
        TyKind::Ptr(x) => { let e = ty(cg, *x); format!("!DIDerivedType(tag: DW_TAG_pointer_type, name: {}, baseType: !{e}, size: 64)", quote(&name)) }
        TyKind::Ref(m, x) => match x.kind() {
            _ if !is_fat(cg.p, *m, *x) => { let e = ty(cg, *x); format!("!DIDerivedType(tag: DW_TAG_pointer_type, name: {}, baseType: !{e}, size: 64)", quote(&name)) }
            TyKind::Fn(..) => { let a = addr(cg); record(cg, &[("code", a), ("env", a)]) }
            TyKind::Dyn(..) => { let a = addr(cg); record(cg, &[("data", a), ("vtable", a)]) }
            _ => {
                let e = match x.kind() { TyKind::Adt(_, a) if !a.is_empty() => a[0], _ => Ty::u8() };
                let (q, i) = (ty(cg, Ty::ptr(e)), word(cg));
                record(cg, &[("_ptr", q), ("_len", i)])
            }
        },
        TyKind::Fn(..) => { let a = addr(cg); record(cg, &[("code", a), ("env", a), ("drop", a)]) }
        TyKind::Dyn(..) => { let a = addr(cg); record(cg, &[("data", a), ("vtable", a)]) }
        TyKind::Tuple(v) => {
            let f = fields(cg, (0..v.len()).map(|i| format!("__{i}")).collect(), v.clone(), &l.fields[0]);
            let m = members(d!(), n, &f);
            format!("distinct !DICompositeType(tag: DW_TAG_structure_type, name: {}, size: {}, align: {}, elements: {m})", quote(&name), l.size * 8, l.align * 8)
        }
        TyKind::Adt(a, _) => {
            let p = cg.p;
            let def = p.adt(*a);
            let place = if def.span.hi > 0 { let f = d!().file(p, def.span.file); format!(", file: !{f}, line: {}", p.sm.files[def.span.file as usize].line_col(def.span.lo).0 + 1) } else { String::new() };
            let head = |tag: &str| format!("distinct !DICompositeType(tag: {tag}, name: {}{place}, size: {}, align: {}", quote(&name), l.size * 8, l.align * 8);
            let mut vs = vec![];
            for (i, v) in def.variants.iter().enumerate() {
                let names = v.fields.iter().enumerate().map(|(k, f)| if f.name.is_empty() || f.name.starts_with(|c: char| c.is_ascii_digit()) { format!("__{k}") } else { f.name.to_string() }).collect();
                vs.push((v.name, fields(cg, names, p.field_tys(t, i as u32), &l.fields[i])));
            }
            if !def.is_enum { let m = vs.first().map_or("!{}".into(), |v| members(d!(), n, &v.1)); format!("{}, elements: {m})", head("DW_TAG_structure_type")) }
            else if vs.iter().all(|v| v.1.is_empty()) && l.tag != Tag::None {
                let e: Vec<String> = vs.iter().enumerate().map(|(i, v)| format!("!DIEnumerator(name: {}, value: {i}, isUnsigned: true)", quote(&v.0))).collect();
                let base = if l.tag == Tag::Int(Sc::I8) { raw } else { d!().basic("u16", 16, "DW_ATE_unsigned") };
                format!("{}, baseType: !{base}, elements: !{{{}}})", head("DW_TAG_enumeration_type"), e.join(", "))
            } else {
                let part = d!().reserve();
                let disc = match &l.tag {
                    Tag::None => String::new(),
                    Tag::Int(s) => { let b = if *s == Sc::I8 { raw } else { d!().basic("u16", 16, "DW_ATE_unsigned") }; format!(", discriminator: !{}", d!().add(format!("!DIDerivedType(tag: DW_TAG_member, scope: !{n}, baseType: !{b}, size: {}, align: {}, flags: DIFlagArtificial)", s.size() * 8, s.size() * 8))) }
                    Tag::Null { off, .. } => { let b = d!().basic("u64", 64, "DW_ATE_unsigned"); format!(", discriminator: !{}", d!().add(format!("!DIDerivedType(tag: DW_TAG_member, scope: !{n}, baseType: !{b}, size: 64, align: 64, offset: {}, flags: DIFlagArtificial)", off * 8))) }
                };
                let mut ids = vec![];
                for (i, (vn, f)) in vs.iter().enumerate() {
                    let st = d!().reserve();
                    let m = members(d!(), st, f);
                    d!().nodes[st as usize] = format!("distinct !DICompositeType(tag: DW_TAG_structure_type, name: {}, scope: !{n}, size: {}, align: {}, elements: {m})", quote(vn), l.size * 8, l.align * 8);
                    let val = match &l.tag { Tag::Int(_) => format!(", extraData: i64 {i}"), Tag::Null { null, .. } if *null as usize == i => ", extraData: i64 0".into(), _ => String::new() };
                    ids.push(format!("!{}", d!().add(format!("!DIDerivedType(tag: DW_TAG_member, name: {}, scope: !{part}, baseType: !{st}, size: {}, align: {}{val})", quote(vn), l.size * 8, l.align * 8))));
                }
                d!().nodes[part as usize] = format!("distinct !DICompositeType(tag: DW_TAG_variant_part, scope: !{n}, size: {}, align: {}, elements: !{{{}}}{disc})", l.size * 8, l.align * 8, ids.join(", "));
                format!("{}, elements: !{{!{part}}})", head("DW_TAG_structure_type"))
            }
        }
        _ => format!("!DICompositeType(tag: DW_TAG_structure_type, name: {}, size: 0, align: 8, elements: !{{}})", quote(&name)),
    };
    d!().nodes[n as usize] = text;
    n
}

pub fn begin_fn(cg: &mut Cg, b: &Body, s: &[Ty], sym: &str, f: FnId, path: &[usize]) -> FnDbg {
    let p = cg.p;
    let mut name = cg.fn_name(f, s);
    if !path.is_empty() { let k = path.iter().map(|x| (x + 1).to_string()).collect::<Vec<_>>().join("."); name.push_str(&tr!(".<closure {k}>", ".<闭包 {k}>")); }
    let file = b.span.file;
    let line = p.sm.files[file as usize].line_col(b.span.lo).0 as u32 + 1;
    let d = cg.dbg.as_mut().unwrap();
    let fl = d.file(p, file);
    let sp = d.add(format!("distinct !DISubprogram(name: {}, linkageName: {}, scope: !{fl}, file: !{fl}, line: {line}, type: !3, scopeLine: {line}, spFlags: DISPFlagLocalToUnit | DISPFlagDefinition, unit: !{CU})", quote(&name), sym[1..].replace("\\22", "'")));
    // 变量的可见范围组成一棵树
    let mut v: Vec<(u32, u32)> = b.locals.iter().filter(|l| l.name.is_some() && l.scope.file == file && l.scope.hi > l.scope.lo).map(|l| (l.scope.lo, l.scope.hi)).collect();
    v.sort_by_key(|x| (x.0, std::cmp::Reverse(x.1)));
    v.dedup();
    let mut ranges: Vec<Range> = vec![];
    for (lo, hi) in v {
        let up = ranges.iter().rev().find(|r| r.lo <= lo && hi <= r.hi).map_or(sp, |r| r.node);
        let (l, c) = p.sm.files[file as usize].line_col(lo);
        let node = d.add(format!("distinct !DILexicalBlock(scope: !{up}, file: !{fl}, line: {}, column: {})", l + 1, (c + 1).min(65535)));
        ranges.push(Range { lo, hi, node });
    }
    FnDbg { sp, file, line, ranges }
}
/// 一个变量：addr 是栈上的地址，ops 说明如何由它得到变量的地址
pub fn variable(cg: &mut Cg, f: &FnDbg, name: &str, span: Span, scope: Span, arg: Option<usize>, t: Ty, addr: &str, ops: &str) -> String {
    let t = ty(cg, t);
    let p = cg.p;
    let d = cg.dbg.as_mut().unwrap();
    let node = f.ranges.iter().find(|r| (r.lo, r.hi) == (scope.lo, scope.hi)).map_or(f.sp, |r| r.node);
    let line = if span.file == f.file { p.sm.files[span.file as usize].line_col(span.lo).0 as u32 + 1 } else { f.line };
    let fl = d.file(p, f.file);
    let arg = arg.map_or(String::new(), |a| format!(", arg: {a}"));
    // 参数属于函数本身
    let node = if arg.is_empty() { node } else { f.sp };
    let v = d.add(format!("!DILocalVariable(name: {}{arg}, scope: !{node}, file: !{fl}, line: {line}, type: !{t})", quote(name)));
    let at = d.at(line, 1, node);
    format!("  call void @llvm.dbg.declare(metadata ptr {addr}, metadata !{v}, metadata !DIExpression({ops})), !dbg !{at}\n")
}
