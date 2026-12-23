//! 按衡的写法显示被调试程序里的值。
use super::dwarf::*;
use super::elf::Elf;
use super::unwind::Memory;
use std::rc::Rc;

#[derive(Clone, Debug)]
pub struct Value { pub ty: Rc<Type>, /** 在内存里的位置；计算得到的值没有 */ pub addr: Option<u64>, pub data: Vec<u8> }

/// 读取值所需要的一切
pub struct Cx<'a> { pub info: &'a Info, pub mem: &'a dyn Memory, pub elf: &'a Elf, pub bias: u64 }

/// 值的结构，已经去掉借用、Box 等中间层
pub enum View {
    Text(String),
    Str(String),
    /// 连续存放的元素：（首地址, 个数, 元素类型）
    Items(u64, usize, u64),
    /// 任意次序的元素（集合、双端队列）
    List(&'static str, Vec<Value>, &'static str),
    Entries(Vec<(Value, Value)>),
    Fields(String, Vec<(String, Value)>),
    /// 内容不可读
    Bad,
}

pub fn quote(s: &str) -> String { let mut o = String::from("\""); for c in s.chars() { match c { '"' => o.push_str("\\\""), '\\' => o.push_str("\\\\"), '\n' => o.push_str("\\n"), '\t' => o.push_str("\\t"), '\r' => o.push_str("\\r"), c if (c as u32) < 32 => o.push_str(&format!("\\u{{{:x}}}", c as u32)), c => o.push(c) } } o.push('"'); o }

impl Value {
    pub fn new(ty: Rc<Type>, data: Vec<u8>) -> Value { Value { ty, addr: None, data } }
    pub fn basic(name: &str, kind: Kind, data: Vec<u8>) -> Value { Value::new(Rc::new(Type { name: name.into(), size: data.len() as u64, kind }), data) }
    pub fn int(v: i64) -> Value { Value::basic("int", Kind::Int { signed: true }, v.to_le_bytes().to_vec()) }
    pub fn float(v: f64) -> Value { Value::basic("float", Kind::Float, v.to_le_bytes().to_vec()) }
    pub fn bool(v: bool) -> Value { Value::basic("bool", Kind::Bool, vec![v as u8]) }
    pub fn str(s: &str) -> Value { Value::basic("text", Kind::Unknown, s.as_bytes().to_vec()) }
    pub fn uint_at(&self, off: usize, n: usize) -> u64 { let mut v = 0; for (i, b) in self.data.iter().skip(off).take(n).enumerate() { v |= (*b as u64) << (8 * i); } v }
    pub fn as_int(&self) -> Option<i128> {
        let n = self.data.len();
        let v = self.uint_at(0, n.min(8));
        match self.ty.kind {
            Kind::Int { signed: true } => { let s = 64 - 8 * n.min(8) as u32; Some((((v << s) as i64) >> s) as i128) }
            Kind::Int { .. } | Kind::Char | Kind::Bool | Kind::Ptr(_) => Some(v as i128),
            _ => None,
        }
    }
    pub fn as_float(&self) -> Option<f64> { match self.ty.kind { Kind::Float if self.data.len() == 4 => Some(f32::from_bits(self.uint_at(0, 4) as u32) as f64), Kind::Float => Some(f64::from_bits(self.uint_at(0, 8))), _ => self.as_int().map(|v| v as f64) } }
}

fn generic(n: &str, base: &str) -> bool { n.starts_with(base) && n[base.len()..].starts_with('[') }
/// 用户眼里的类型名：看不到 `ref`
pub fn plain_name(n: &str) -> &str { let n = n.strip_prefix("ref ").or_else(|| n.strip_prefix("mut ")).unwrap_or(n); if n == "text" { "str" } else { n } }

impl<'a> Cx<'a> {
    pub fn at(&self, ty: u64, a: u64) -> Option<Value> { let t = self.info.ty(ty); let data = self.mem.read(a, t.size as usize)?; Some(Value { ty: t, addr: Some(a), data }) }
    fn part(&self, v: &Value, f: &Field) -> Option<Value> {
        let t = self.info.ty(f.ty);
        let d = v.data.get(f.off as usize..(f.off + t.size) as usize)?.to_vec();
        Some(Value { ty: t, addr: v.addr.map(|a| a + f.off), data: d })
    }
    /// 结构体的原始字段
    pub fn raw_field(&self, v: &Value, n: &str) -> Option<Value> { if let Kind::Struct(fs) = &v.ty.kind { let f = fs.iter().find(|f| f.name == n || f.name.strip_prefix("__") == Some(n))?; self.part(v, f) } else { None } }
    fn num(&self, v: &Value, n: &str) -> Option<i64> { self.raw_field(v, n)?.as_int().map(|x| x as i64) }
    /// 当前的变体
    pub fn variant(&self, v: &Value) -> Option<(String, Value)> {
        let Kind::Enum(disc, vs) = &v.ty.kind else { return None };
        let d = disc.map(|(o, n)| v.uint_at(o as usize, n as usize));
        let f = vs.iter().find(|x| x.0.is_some() && x.0 == d).or_else(|| vs.iter().find(|x| x.0.is_none()))?;
        Some((f.1.name.clone(), self.part(v, &f.1)?))
    }
    pub fn symbol(&self, a: u64) -> Option<String> {
        let a = a.checked_sub(self.bias)?;
        self.info.func_at(a).map(|i| self.info.funcs[i].name.clone()).or_else(|| self.elf.symbol_at(a).map(|s| s.name.clone()))
    }
    /// 透过借用、Box、Shared 等看到的值
    pub fn peel(&self, v: Value) -> Value {
        let mut v = v;
        for _ in 0..16 {
            let n = v.ty.name.clone();
            let next = match v.ty.kind {
                Kind::Ptr(t) if t != 0 && !n.starts_with("ptr[") => self.at(t, v.uint_at(0, 8)),
                Kind::Struct(_) if generic(&n, "Box") => self.raw_field(&v, "_p").and_then(|p| if let Kind::Ptr(t) = p.ty.kind { self.at(t, p.uint_at(0, 8)) } else { None }),
                Kind::Struct(_) if generic(&n, "Shared") => self.raw_field(&v, "_p").and_then(|p| if let Kind::Ptr(t) = p.ty.kind { self.at(t, p.uint_at(0, 8)) } else { None }).and_then(|c| self.raw_field(&c, "value")),
                Kind::Struct(_) if n.starts_with("dyn ") || n.starts_with("ref dyn ") || n.starts_with("mut dyn ") => {
                    // 方法表的符号名里写着具体类型
                    let (d, t) = (v.uint_at(0, 8), v.uint_at(8, 8));
                    self.elf.symbol_at(t.wrapping_sub(self.bias)).and_then(|s| s.name.strip_prefix("vtable.").map(|x| x.to_string())).and_then(|x| self.info.ty_offset(x.rsplit_once(" as ").map_or(x.as_str(), |p| p.0))).and_then(|o| self.at(o, d))
                }
                _ => None,
            };
            match next { Some(x) => v = x, None => break }
        }
        v
    }
    fn text(&self, p: u64, n: i64) -> Option<String> {
        if !(0..=1 << 40).contains(&n) { return None; }
        let cut = (n as usize).min(4096);
        let mut s = if cut == 0 { String::new() } else { String::from_utf8_lossy(&self.mem.read(p, cut)?).into_owned() };
        if cut < n as usize { while s.ends_with('\u{FFFD}') { s.pop(); } s.push('…'); }
        Some(s)
    }
    /// 文本内容（不加引号）
    pub fn as_text(&self, v: &Value) -> Option<String> {
        if v.ty.name == "text" { return Some(String::from_utf8_lossy(&v.data).into_owned()); }
        let v = self.peel(v.clone());
        if plain_name(&v.ty.name) == "str" { return self.text(self.num(&v, "_ptr")? as u64, self.num(&v, "_len")?); }
        None
    }
    pub fn view(&self, v: &Value) -> View {
        let v = self.peel(v.clone());
        let n = plain_name(&v.ty.name).to_string();
        self.view_opt(&v, &n).unwrap_or(View::Bad)
    }
    fn view_opt(&self, v: &Value, n: &str) -> Option<View> {
        if v.ty.name == "text" { return Some(View::Str(self.as_text(v)?)); }
        Some(match &v.ty.kind {
            Kind::Bool => match v.data.first()? { 0 => View::Text("false".into()), 1 => View::Text("true".into()), b => View::Text(format!("<bool {b}>")) },
            Kind::Int { .. } => View::Text(v.as_int()?.to_string()),
            Kind::Float => { let f = v.as_float()?; View::Text(if v.data.len() == 4 { let f = f as f32; if f.fract() == 0.0 && f.abs() < 1e16 { format!("{f:.1}") } else { format!("{f}") } } else if f.fract() == 0.0 && f.abs() < 1e16 { format!("{f:.1}") } else { format!("{f:?}") }) }
            Kind::Char => View::Text(char::from_u32(v.uint_at(0, 4) as u32).map_or("<char ?>".into(), |c| if c == '\'' { "'\\''".into() } else if (c as u32) < 32 { format!("'\\u{{{:x}}}'", c as u32) } else { format!("'{c}'") })),
            Kind::Ptr(_) => { let a = v.uint_at(0, 8); View::Text(if a == 0 { "null".into() } else { match self.symbol(a) { Some(s) if n == "ptr" => format!("0x{a:x} <{s}>"), _ => format!("0x{a:x}") } }) }
            Kind::Plain(vs) => { let d = v.uint_at(0, v.data.len()); View::Text(vs.iter().find(|x| x.0 == d).map_or(format!("<{d}>"), |x| x.1.clone())) }
            Kind::Array(e, c) => View::Items(v.addr?, *c as usize, *e),
            Kind::Enum(..) => {
                let (name, x) = self.variant(v)?;
                let mut fs = self.fields(&x);
                // Option 与 Result 的字段名没有意义
                if n.ends_with('?') || generic(n, "Option") || generic(n, "Result") || n.ends_with('!') { for f in &mut fs { f.0 = "0".into(); } }
                if fs.is_empty() { View::Text(name) } else { View::Fields(name, fs) }
            }
            Kind::Struct(_) if n == "str" => View::Str(self.text(self.num(v, "_ptr")? as u64, self.num(v, "_len")?)?),
            Kind::Struct(_) if generic(n, "List") => {
                let p = self.raw_field(v, "_ptr")?;
                let len = self.num(v, "_len")?;
                let Kind::Ptr(e) = p.ty.kind else { return None };
                if !(0..=1 << 40).contains(&len) { return None; }
                View::Items(p.uint_at(0, 8), len as usize, e)
            }
            Kind::Struct(_) if generic(n, "Map") => View::Entries(self.entries(v)?),
            Kind::Struct(_) if generic(n, "Set") => { let m = self.raw_field(v, "_m")?; View::List("{", self.entries(&m)?.into_iter().map(|e| e.0).collect(), "}") }
            Kind::Struct(_) if generic(n, "Deque") => {
                let p = self.raw_field(v, "_ptr")?;
                let Kind::Ptr(e) = p.ty.kind else { return None };
                let (cap, head, len) = (self.num(v, "_cap")?, self.num(v, "_head")?, self.num(v, "_len")?);
                let sz = self.info.ty(e).size;
                View::List("[", (0..len.clamp(0, 1000)).filter_map(|i| self.at(e, p.uint_at(0, 8) + ((head + i) % cap.max(1)) as u64 * sz)).collect(), "]")
            }
            Kind::Struct(_) if generic(n, "Cell") || generic(n, "Mutex") => return Some(View::Fields(n.split('[').next()?.into(), vec![("0".into(), self.raw_field(v, "_value")?)])),
            Kind::Struct(_) if n == "Error" => View::Fields("Error".into(), vec![("0".into(), self.raw_field(v, "_message")?)]),
            Kind::Struct(_) if n == "Range" => View::Text(format!("{}..{}", self.num(v, "start")?, self.num(v, "end")?)),
            Kind::Struct(fs) if fs.first().map_or(false, |f| f.name == "code") => { let c = v.uint_at(0, 8); View::Text(format!("<{}>", self.symbol(c).unwrap_or("fn".into()))) }
            Kind::Struct(_) if n.starts_with('(') => View::Fields("(".into(), self.fields(v)),
            Kind::Struct(_) => View::Fields(n.split('[').next()?.into(), self.fields(v)),
            Kind::Unknown => View::Text(format!("<{n}>")),
        })
    }
    pub fn fields(&self, v: &Value) -> Vec<(String, Value)> { if let Kind::Struct(fs) = &v.ty.kind { fs.iter().filter_map(|f| Some((f.name.strip_prefix("__").unwrap_or(&f.name).to_string(), self.part(v, f)?))).collect() } else { vec![] } }
    pub fn entries(&self, m: &Value) -> Option<Vec<(Value, Value)>> {
        let p = self.raw_field(m, "_ents")?;
        let Kind::Ptr(e) = p.ty.kind else { return None };
        let used = self.num(m, "_used")?;
        let sz = self.info.ty(e).size;
        if !(0..=1 << 40).contains(&used) { return None; }
        let mut out = vec![];
        for i in 0..used.min(5000) as u64 {
            let x = self.at(e, p.uint_at(0, 8) + i * sz)?;
            if self.num(&x, "hash")? != 0 { out.push((self.raw_field(&x, "key")?, self.raw_field(&x, "value")?)); }
        }
        Some(out)
    }
    /// 一行文字；max 是大致的长度上限
    pub fn show(&self, v: &Value, max: usize) -> String { let mut s = String::new(); self.show_into(v, &mut s, max, 0); s }
    fn show_into(&self, v: &Value, o: &mut String, max: usize, depth: usize) {
        if depth > 12 { o.push('…'); return; }
        // 逐个写出，超出长度就省略剩下的
        macro_rules! list { ($more:expr, $n:expr, $f:expr) => {{ let n = $n; for i in 0..n { if i > 0 { o.push_str(", "); } if o.len() > max { o.push('…'); if $more { o.push_str(&format!(" +{}", n - i)); } break; } $f(i, &mut *o); } }}; }
        match self.view(v) {
            View::Text(s) => o.push_str(&s),
            View::Str(s) => o.push_str(&quote(&s)),
            View::Bad => o.push_str(&crate::tr!("<unreadable>", "<无法读取>")),
            View::Items(a, n, e) => { let sz = self.info.ty(e).size; o.push('['); list!(true, n, |i: usize, o: &mut String| match self.at(e, a + i as u64 * sz) { Some(x) => self.show_into(&x, o, max, depth + 1), None => o.push('?') }); o.push(']'); }
            View::List(a, v, b) => { o.push_str(a); list!(true, v.len(), |i: usize, o: &mut String| self.show_into(&v[i], o, max, depth + 1)); o.push_str(b); }
            View::Entries(v) => { o.push('{'); list!(true, v.len(), |i: usize, o: &mut String| { self.show_into(&v[i].0, o, max, depth + 1); o.push_str(": "); self.show_into(&v[i].1, o, max, depth + 1); }); o.push('}'); }
            View::Fields(n, v) => {
                if n != "(" { o.push_str(&n); if v.is_empty() { return; } }
                o.push('(');
                list!(false, v.len(), |i: usize, o: &mut String| { if !v[i].0.starts_with(|c: char| c.is_ascii_digit()) { o.push_str(&v[i].0); o.push('='); } self.show_into(&v[i].1, o, max, depth + 1); });
                o.push(')');
            }
        }
    }
    /// 展开一层：供界面里的树状视图使用
    pub fn children(&self, v: &Value, start: usize, count: usize) -> Vec<(String, Value)> {
        match self.view(v) {
            View::Items(a, n, e) => { let sz = self.info.ty(e).size; (start..n.min(start.saturating_add(count))).filter_map(|i| Some((format!("[{i}]"), self.at(e, a + i as u64 * sz)?))).collect() }
            View::List(_, v, _) => v.into_iter().enumerate().skip(start).take(count).map(|(i, x)| (format!("[{i}]"), x)).collect(),
            View::Entries(v) => v.into_iter().skip(start).take(count).map(|(k, x)| (self.show(&k, 60), x)).collect(),
            View::Fields(_, v) => v.into_iter().skip(start).take(count).collect(),
            _ => vec![],
        }
    }
    /// 展开后的个数；第二个值表示是否是带下标的元素
    pub fn size(&self, v: &Value) -> (usize, bool) { match self.view(v) { View::Items(_, n, _) => (n, true), View::List(_, v, _) => (v.len(), true), View::Entries(v) => (v.len(), false), View::Fields(_, v) => (v.len(), false), _ => (0, false) } }
}
