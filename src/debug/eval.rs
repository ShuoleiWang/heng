//! 在暂停的程序里计算表达式：直接读取内存，不调用程序里的函数，所以不会产生副作用。
use super::value::*;
use crate::ast::*;
use crate::base::Diags;
use crate::tr;

pub type R = Result<Value, String>;
/// 名字 → 变量
pub struct Eval<'a, 'b> { pub cx: &'a Cx<'b>, pub vars: &'a dyn Fn(&str) -> Option<Value> }

pub fn parse(src: &str) -> Result<Expr, String> {
    let mut d = Diags::default();
    let e = crate::parser::parse_expr_text(src, &mut d);
    if let Some(x) = d.list.iter().find(|x| x.level == crate::base::Level::Error) { return Err(x.msg.clone()); }
    e.ok_or_else(|| tr!("this is not an expression", "这不是一个表达式"))
}
/// 表达式里用到的变量名
pub fn names(e: &Expr, out: &mut Vec<String>) {
    match &e.kind {
        ExprKind::Name(n) => out.push(n.to_string()),
        ExprKind::Moded(_, x) | ExprKind::Deref(x) | ExprKind::Field(x, _) | ExprKind::Unary(_, x) | ExprKind::Cast(x, _) => names(x, out),
        ExprKind::Tuple(v) => for x in v { names(x, out); },
        ExprKind::Index(b, i) => { names(b, out); for x in i { names(x, out); } }
        ExprKind::Range(a, b, _) => for x in [a, b].into_iter().flatten() { names(x, out); },
        ExprKind::And(a, b) | ExprKind::Or(a, b) | ExprKind::Binary(_, a, b) => { names(a, out); names(b, out); }
        ExprKind::Compare(a, v) => { names(a, out); for x in v { names(&x.2, out); } }
        ExprKind::Call(f, args) => { if let ExprKind::Field(b, _) = &f.kind { names(b, out); } for a in args { names(&a.value, out); } }
        _ => {}
    }
}
#[derive(Clone, Copy)]
enum N { I(i128), F(f64) }
impl<'a, 'b> Eval<'a, 'b> {
    fn num(&self, v: &Value) -> Result<N, String> {
        let v = self.cx.peel(v.clone());
        if let super::dwarf::Kind::Float = v.ty.kind { return Ok(N::F(v.as_float().unwrap())); }
        v.as_int().map(N::I).ok_or_else(|| { let t = plain_name(&v.ty.name).to_string(); tr!("`{t}` is not a number", "`{t}` 不是数字") })
    }
    pub fn truth(&self, v: &Value) -> Result<bool, String> { let v = self.cx.peel(v.clone()); if let super::dwarf::Kind::Bool = v.ty.kind { Ok(v.data[0] != 0) } else { Err(tr!("the condition is not a bool", "条件的值不是 bool")) } }
    fn eq(&self, a: &Value, b: &Value) -> bool {
        if let (Some(x), Some(y)) = (self.cx.as_text(a), self.cx.as_text(b)) { return x == y; }
        if let (Ok(x), Ok(y)) = (self.num(a), self.num(b)) { return cmp(x, y) == Some(std::cmp::Ordering::Equal); }
        self.cx.show(a, 100_000) == self.cx.show(b, 100_000)
    }
    pub fn expr(&self, e: &Expr) -> R {
        Ok(match &e.kind {
            ExprKind::Int(v, _) => Value::int(*v as i64),
            ExprKind::Float(v, _) => Value::float(*v),
            ExprKind::Bool(b) => Value::bool(*b),
            ExprKind::Str(s) => Value::str(s),
            ExprKind::Char(c) => Value::basic("char", super::dwarf::Kind::Char, (*c as u32).to_le_bytes().to_vec()),
            ExprKind::Name(n) => (self.vars)(n).ok_or_else(|| tr!("no variable `{n}` here", "这里没有变量 `{n}`"))?,
            ExprKind::Moded(_, x) => self.expr(x)?,
            ExprKind::Deref(x) => { let v = self.expr(x)?; if let super::dwarf::Kind::Ptr(t) = v.ty.kind { self.cx.at(t, v.uint_at(0, 8)).ok_or_else(|| tr!("this address cannot be read", "这个地址无法读取"))? } else { self.cx.peel(v) } }
            ExprKind::Tuple(v) if v.len() == 1 => self.expr(&v[0])?,
            ExprKind::Field(b, f) => self.field(self.expr(b)?, &f.name)?,
            ExprKind::Index(b, i) if i.len() == 1 => {
                let v = self.expr(b)?;
                if let ExprKind::Range(a, z, inc) = &i[0].kind { return self.slice(v, a.as_deref(), z.as_deref(), *inc); }
                let k = self.expr(&i[0])?;
                self.index(v, &k)?
            }
            ExprKind::Unary(UnOp::Not, x) => Value::bool(!self.truth(&self.expr(x)?)?),
            ExprKind::Unary(op, x) => match (op, self.num(&self.expr(x)?)?) { (UnOp::Neg, N::I(v)) => Value::int(-v as i64), (UnOp::Neg, N::F(v)) => Value::float(-v), (_, N::I(v)) => Value::int(!v as i64), _ => return Err(tr!("cannot compute this", "无法计算")) },
            ExprKind::And(a, b) => Value::bool(self.truth(&self.expr(a)?)? && self.truth(&self.expr(b)?)?),
            ExprKind::Or(a, b) => Value::bool(self.truth(&self.expr(a)?)? || self.truth(&self.expr(b)?)?),
            ExprKind::Compare(a, v) => {
                let mut l = self.expr(a)?;
                for (op, _, r) in v {
                    let r = self.expr(r)?;
                    let ok = match op {
                        CmpOp::Eq => self.eq(&l, &r),
                        CmpOp::Ne => !self.eq(&l, &r),
                        CmpOp::In | CmpOp::NotIn => self.contains(&r, &l) == (*op == CmpOp::In),
                        _ => {
                            let o = if let (Some(x), Some(y)) = (self.cx.as_text(&l), self.cx.as_text(&r)) { Some(x.cmp(&y)) } else { cmp(self.num(&l)?, self.num(&r)?) };
                            match (op, o) { (_, None) => false, (CmpOp::Lt, Some(o)) => o.is_lt(), (CmpOp::Le, Some(o)) => o.is_le(), (CmpOp::Gt, Some(o)) => o.is_gt(), (_, Some(o)) => o.is_ge() }
                        }
                    };
                    if !ok { return Ok(Value::bool(false)); }
                    l = r;
                }
                Value::bool(true)
            }
            ExprKind::Binary(op, a, b) => {
                let (x, y) = (self.expr(a)?, self.expr(b)?);
                if let (BinOp::Add, Some(p), Some(q)) = (op, self.cx.as_text(&x), self.cx.as_text(&y)) { return Ok(Value::str(&(p + &q))); }
                binary(*op, self.num(&x)?, self.num(&y)?)?
            }
            ExprKind::Call(f, args) => {
                let arg = |i: usize| args.get(i).ok_or_else(|| tr!("missing argument", "缺少实参")).and_then(|a| self.expr(&a.value));
                match &f.kind {
                    ExprKind::Field(b, m) => self.method(self.expr(b)?, &m.name, &arg)?,
                    ExprKind::Name(n) if matches!(&**n, "int" | "float") => match (&**n, self.num(&arg(0)?)?) { ("int", N::F(v)) => Value::int(v as i64), ("int", N::I(v)) => Value::int(v as i64), (_, N::I(v)) => Value::float(v as f64), (_, N::F(v)) => Value::float(v) },
                    _ => return Err(tr!("functions cannot be called while debugging", "调试时不能调用函数")),
                }
            }
            ExprKind::Cast(x, _) => self.expr(x)?,
            _ => return Err(tr!("this kind of expression is not supported while debugging", "调试时不支持这种表达式")),
        })
    }
    pub fn field(&self, v: Value, n: &str) -> R {
        let v = self.cx.peel(v);
        if let Some(x) = self.cx.raw_field(&v, n) { return Ok(x); }
        // Mutex、Cell 里的值
        if let Some(x) = self.cx.raw_field(&v, "_value") { if let Ok(y) = self.field(x, n) { return Ok(y); } }
        if let Some((name, p)) = self.cx.variant(&v) {
            if let Some(x) = self.cx.raw_field(&p, n) { return Ok(x); }
            // 透过 Some(…) 直接访问里面的字段
            if let ("Some" | "Ok", Some(x)) = (name.as_str(), self.cx.fields(&p).pop()) { return self.field(x.1, n); }
            if name == "None" { return Err(tr!("the value is None", "值是 None")); }
        }
        let t = plain_name(&v.ty.name).to_string();
        Err(tr!("`{t}` has no field `{n}`", "`{t}` 没有字段 `{n}`"))
    }
    fn index(&self, v: Value, k: &Value) -> R {
        match self.cx.view(&v) {
            View::Entries(es) => es.into_iter().find(|e| self.eq(&e.0, k)).map(|e| e.1).ok_or_else(|| tr!("no such key", "没有这个键")),
            View::Str(s) => { let i = self.at(k, s.len())?; Ok(Value::basic("u8", super::dwarf::Kind::Int { signed: false }, vec![s.as_bytes()[i]])) }
            _ => { let n = self.cx.size(&v).0; let i = self.at(k, n)?; self.cx.children(&v, i, 1).pop().map(|x| x.1).ok_or_else(|| tr!("this value cannot be indexed", "这个值不能用下标访问")) }
        }
    }
    fn at(&self, k: &Value, n: usize) -> Result<usize, String> { let N::I(i) = self.num(k)? else { return Err(tr!("the index is not an integer", "下标不是整数")) }; let j = if i < 0 { i + n as i128 } else { i }; if j < 0 || j >= n as i128 { return Err(tr!("index {i} is out of range, the length is {n}", "下标 {i} 越界，长度是 {n}")); } Ok(j as usize) }
    fn slice(&self, v: Value, a: Option<&Expr>, z: Option<&Expr>, inc: bool) -> R {
        let int = |e: Option<&Expr>, d: i128| -> Result<i128, String> { match e { None => Ok(d), Some(e) => match self.num(&self.expr(e)?)? { N::I(i) => Ok(i), _ => Err(tr!("the index is not an integer", "下标不是整数")) } } };
        let n = if let Some(s) = self.cx.as_text(&v) { s.len() } else { self.cx.size(&v).0 } as i128;
        let fix = |i: i128| (if i < 0 { i + n } else { i }).clamp(0, n);
        let (lo, hi) = (fix(int(a, 0)?), fix(int(z, n)? + inc as i128));
        if let Some(s) = self.cx.as_text(&v) { return Ok(Value::str(&String::from_utf8_lossy(&s.as_bytes()[lo as usize..hi.max(lo) as usize]))); }
        let View::Items(p, _, e) = self.cx.view(&v) else { return Err(tr!("this value cannot be sliced", "这个值不能切片")) };
        let sz = self.cx.info.ty(e).size;
        let mut d = (p + lo as u64 * sz).to_le_bytes().to_vec();
        d.extend(((hi - lo).max(0) as i64).to_le_bytes());
        // 与 `ref List[T]` 相同的两个字
        let mut t = (*self.cx.peel(v).ty).clone();
        if let super::dwarf::Kind::Struct(fs) = &mut t.kind { for f in fs.iter_mut() { if f.name == "_ptr" { f.off = 0 } else if f.name == "_len" { f.off = 8 } } fs.retain(|f| f.name == "_ptr" || f.name == "_len"); }
        t.size = 16;
        Ok(Value::new(std::rc::Rc::new(t), d))
    }
    fn contains(&self, v: &Value, x: &Value) -> bool {
        if let (Some(a), Some(b)) = (self.cx.as_text(v), self.cx.as_text(x)) { return a.contains(&b); }
        if let View::Entries(es) = self.cx.view(v) { return es.iter().any(|e| self.eq(&e.0, x)); }
        self.cx.children(v, 0, 1_000_000).iter().any(|e| self.eq(&e.1, x))
    }
    fn method(&self, v: Value, m: &str, arg: &dyn Fn(usize) -> R) -> R {
        let len = || if let Some(s) = self.cx.as_text(&v) { s.len() } else { self.cx.size(&v).0 };
        let var = self.cx.variant(&self.cx.peel(v.clone())).map(|x| x.0);
        let some = matches!(var.as_deref(), Some("Some" | "Ok"));
        Ok(match m {
            "len" => Value::int(len() as i64),
            "is_empty" => Value::bool(len() == 0),
            "is_some" | "is_ok" => Value::bool(some),
            "is_none" | "is_err" => Value::bool(!some),
            "unwrap" | "expect" if var.is_some() => { if !some { return Err(tr!("there is no value", "里面没有值")); } let p = self.cx.variant(&self.cx.peel(v)).unwrap().1; self.cx.children(&p, 0, 1).pop().map(|x| x.1).ok_or_else(String::new)? }
            "first" => self.index(v, &Value::int(0))?,
            "last" => self.index(v, &Value::int(-1))?,
            "get" => self.index(v, &arg(0)?)?,
            "contains" => Value::bool(self.contains(&v, &arg(0)?)),
            "abs" => match self.num(&v)? { N::I(x) => Value::int(x.abs() as i64), N::F(x) => Value::float(x.abs()) },
            "copy" | "iter" => v,
            _ => return Err(tr!("`{m}` cannot be called while debugging", "调试时不能调用 `{m}`")),
        })
    }
}
fn cmp(a: N, b: N) -> Option<std::cmp::Ordering> { match (a, b) { (N::I(a), N::I(b)) => Some(a.cmp(&b)), (N::I(a), N::F(b)) => (a as f64).partial_cmp(&b), (N::F(a), N::I(b)) => a.partial_cmp(&(b as f64)), (N::F(a), N::F(b)) => a.partial_cmp(&b) } }
fn binary(op: BinOp, a: N, b: N) -> R {
    let zero = || tr!("division by zero", "除数为零");
    let over = || tr!("the result is too large", "结果太大");
    if let (N::I(a), N::I(b)) = (a, b) {
        let r = match op {
            BinOp::Add | BinOp::AddW => a.checked_add(b), BinOp::Sub | BinOp::SubW => a.checked_sub(b), BinOp::Mul | BinOp::MulW => a.checked_mul(b),
            BinOp::Div => { if b == 0 { return Err(zero()); } return Ok(Value::float(a as f64 / b as f64)); }
            BinOp::FloorDiv => { if b == 0 { return Err(zero()); } let q = a / b; Some(if (a % b != 0) && ((a < 0) != (b < 0)) { q - 1 } else { q }) }
            BinOp::Rem => { if b == 0 { return Err(zero()); } let r = a % b; Some(if r != 0 && ((r < 0) != (b < 0)) { r + b } else { r }) }
            BinOp::Pow => if b < 0 || b > 64 { None } else { a.checked_pow(b as u32) },
            BinOp::BitAnd => Some(a & b), BinOp::BitOr => Some(a | b), BinOp::BitXor => Some(a ^ b),
            BinOp::Shl => if (0..64).contains(&b) { Some(a << b) } else { None }, BinOp::Shr => if (0..64).contains(&b) { Some(a >> b) } else { None },
        };
        return r.and_then(|v| i64::try_from(v).ok()).map(Value::int).ok_or_else(over);
    }
    let f = |n| match n { N::I(v) => v as f64, N::F(v) => v };
    let (a, b) = (f(a), f(b));
    Ok(Value::float(match op { BinOp::Add => a + b, BinOp::Sub => a - b, BinOp::Mul => a * b, BinOp::Div => a / b, BinOp::FloorDiv => (a / b).floor(), BinOp::Rem => a - b * (a / b).floor(), BinOp::Pow => a.powf(b), _ => return Err(tr!("cannot compute this", "无法计算")) }))
}
