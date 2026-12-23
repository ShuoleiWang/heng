//! 类型在内存中的布局。
use crate::base::*;
use crate::sema::*;
use crate::ty::*;
use std::cell::RefCell;
use std::rc::Rc;

/// 机器标量
#[derive(Clone, Copy, PartialEq, Eq, Debug, Hash)]
pub enum Sc { B1, I8, I16, I32, I64, F32, F64, P }
impl Sc {
    /// 寄存器里的类型
    pub fn ty(self) -> &'static str { match self { Sc::B1 => "i1", Sc::I8 => "i8", Sc::I16 => "i16", Sc::I32 => "i32", Sc::I64 => "i64", Sc::F32 => "float", Sc::F64 => "double", Sc::P => "ptr" } }
    pub fn size(self) -> u64 { match self { Sc::B1 | Sc::I8 => 1, Sc::I16 => 2, Sc::I32 | Sc::F32 => 4, _ => 8 } }
    fn int_of(size: u64) -> Sc { match size { 1 => Sc::I8, 2 => Sc::I16, 4 => Sc::I32, _ => Sc::I64 } }
    pub fn of_int(i: IntTy) -> Sc { match i.bits() { 8 => Sc::I8, 16 => Sc::I16, 32 => Sc::I32, _ => Sc::I64 } }
}

#[derive(Clone, Debug, PartialEq)]
pub enum Tag {
    /// 结构体，或只有一个变体
    None,
    /// 偏移 0 处的整数
    Int(Sc),
    /// 用"指针为空"表示没有内容的那个变体，不占额外空间
    Null { off: u64, null: u32, some: u32 },
}
#[derive(Debug)]
pub struct Layout {
    pub size: u64,
    pub align: u64,
    /// 每个变体各字段的偏移
    pub fields: Vec<Vec<u64>>,
    pub tag: Tag,
    /// 最多两个标量时的展开形式：可以放进寄存器
    pub flat: Option<Vec<(u64, Sc)>>,
    /// 一个永不为空的指针的偏移
    pub niche: Option<u64>,
}
impl Layout {
    pub fn is_zst(&self) -> bool { self.size == 0 }
    fn scalar(s: Sc) -> Layout { Layout { size: s.size(), align: s.size(), fields: vec![vec![]], tag: Tag::None, flat: Some(vec![(0, s)]), niche: None } }
}

#[derive(Default)]
pub struct Layouts { cache: RefCell<Map<Ty, Rc<Layout>>>, frozen: RefCell<Map<Ty, bool>> }

/// 只读借用是否带着内容的前两个字（指针+长度、代码+环境、数据+方法表）。
/// 可变借用总是指向变量本身：经过它可以换掉整个值
pub fn is_fat(p: &Program, m: bool, t: Ty) -> bool {
    !m && match t.kind() {
        TyKind::Fn(..) | TyKind::Dyn(..) => true,
        TyKind::Adt(a, _) => p.lang.adts.get("str") == Some(a) || p.lang.adts.get("List") == Some(a),
        _ => false,
    }
}

/// 胖借用的第二个字
pub fn fat_word(t: Ty) -> Sc { if matches!(t.kind(), TyKind::Fn(..) | TyKind::Dyn(..)) { Sc::P } else { Sc::I64 } }

impl Layouts {
    pub fn of(&self, p: &Program, t: Ty) -> Rc<Layout> {
        if let Some(l) = self.cache.borrow().get(&t) { return l.clone(); }
        let l = Rc::new(self.compute(p, t));
        self.cache.borrow_mut().insert(t, l.clone());
        l
    }
    fn compute(&self, p: &Program, t: Ty) -> Layout {
        let two = |a: Sc, b: Sc| Layout { size: 16, align: 8, fields: vec![vec![0, 8]], tag: Tag::None, flat: Some(vec![(0, a), (8, b)]), niche: Some(0) };
        match t.kind() {
            TyKind::Int(i) => Layout::scalar(Sc::of_int(*i)),
            TyKind::Float(32) => Layout::scalar(Sc::F32),
            TyKind::Float(_) => Layout::scalar(Sc::F64),
            TyKind::Bool => Layout::scalar(Sc::B1),
            TyKind::Char => Layout::scalar(Sc::I32),
            TyKind::Ptr(_) => Layout::scalar(Sc::P),
            TyKind::Ref(m, x) if is_fat(p, *m, *x) => two(Sc::P, fat_word(*x)),
            TyKind::Ref(..) => Layout { niche: Some(0), ..Layout::scalar(Sc::P) },
            TyKind::Dyn(..) => two(Sc::P, Sc::P),
            TyKind::Fn(..) => Layout { size: 24, align: 8, fields: vec![vec![0, 8, 16]], tag: Tag::None, flat: None, niche: Some(0) },
            TyKind::Tuple(v) => self.record(p, &[v.clone()], false, false),
            TyKind::Adt(a, _) => {
                let d = p.adt(*a);
                let vs: Vec<Vec<Ty>> = (0..d.variants.len()).map(|v| p.field_tys(t, v as u32)).collect();
                let mut l = self.record(p, &vs, d.is_enum, d.c_layout);
                if d.nonnull { l.niche = Some(l.fields[0][0]); }
                l
            }
            _ => Layout { size: 0, align: 1, fields: vec![vec![]], tag: Tag::None, flat: Some(vec![]), niche: None },
        }
    }
    fn record(&self, p: &Program, vs: &[Vec<Ty>], is_enum: bool, in_order: bool) -> Layout {
        if vs.is_empty() { return Layout { size: 0, align: 1, fields: vec![], tag: Tag::None, flat: Some(vec![]), niche: None }; }
        // 依次放置字段；start 之前留给标签
        let place = |ts: &[Ty], start: u64| -> (Vec<u64>, u64, u64, Option<Vec<(u64, Sc)>>, Option<u64>) {
            let ls: Vec<Rc<Layout>> = ts.iter().map(|t| self.of(p, *t)).collect();
            let mut order: Vec<usize> = (0..ts.len()).collect();
            // 对齐大的在前（有标签时小的在前），填充最少
            if in_order {} else if start == 0 { order.sort_by_key(|i| std::cmp::Reverse(ls[*i].align)); } else { order.sort_by_key(|i| ls[*i].align); }
            let (mut at, mut al) = (start, 1);
            let mut offs = vec![0; ts.len()];
            for i in order { let l = &ls[i]; at = (at + l.align - 1) / l.align * l.align; offs[i] = at; at += l.size; al = al.max(l.align); }
            let mut flat = Some(vec![]);
            for (l, o) in ls.iter().zip(&offs) { flat = match (flat, &l.flat) { (Some(mut f), Some(x)) => { f.extend(x.iter().map(|(a, s)| (a + o, *s))); if f.len() <= 2 { Some(f) } else { None } } _ => None }; }
            if let Some(f) = &mut flat { f.sort_by_key(|x| x.0); }
            let niche = ls.iter().zip(&offs).find_map(|(l, o)| l.niche.map(|n| n + o));
            (offs, at, al, flat, niche)
        };
        let round = |s: u64, a: u64| (s + a - 1) / a * a;
        if !is_enum || vs.len() == 1 {
            let (o, s, a, flat, niche) = place(&vs[0], 0);
            return Layout { size: round(s, a), align: a, fields: vec![o], tag: Tag::None, flat, niche };
        }
        if vs.len() == 2 {
            let empty = |v: &Vec<Ty>| v.iter().all(|t| self.of(p, *t).is_zst());
            for (null, some) in [(0usize, 1usize), (1, 0)] {
                if !empty(&vs[null]) { continue; }
                let (o, s, a, flat, niche) = place(&vs[some], 0);
                if let Some(off) = niche {
                    let mut fields = vec![vec![0; vs[null].len()], o];
                    if some == 0 { fields.swap(0, 1); }
                    return Layout { size: round(s, a), align: a, fields, tag: Tag::Null { off, null: null as u32, some: some as u32 }, flat, niche: None };
                }
            }
        }
        let tag = if vs.len() <= 256 { Sc::I8 } else { Sc::I16 };
        let (mut size, mut align) = (tag.size(), tag.size());
        let mut fields = vec![];
        let mut pay: Option<Option<(u64, Sc)>> = Some(None);
        for v in vs {
            let (o, s, a, flat, _) = place(v, tag.size());
            size = size.max(s);
            align = align.max(a);
            fields.push(o);
            pay = match (pay, flat.as_deref()) {
                (Some(x), Some([])) => Some(x),
                (Some(None), Some([x])) => Some(Some(*x)),
                (Some(Some((o, s))), Some([(q, r)])) if o == *q && s.size() == r.size() => Some(Some((o, if s == *r { s } else { Sc::int_of(s.size()) }))),
                _ => None,
            };
        }
        let flat = pay.map(|x| std::iter::once((0, tag)).chain(x).collect());
        Layout { size: round(size, align), align, fields, tag: Tag::Int(tag), flat, niche: None }
    }
    /// 通过只读借用看到的内容是否真的不会变
    pub fn frozen(&self, p: &Program, t: Ty) -> bool {
        if let Some(b) = self.frozen.borrow().get(&t) { return *b; }
        let r = match t.kind() {
            TyKind::Adt(a, _) => { let d = p.adt(*a); !d.interior && (0..d.variants.len()).all(|v| p.field_tys(t, v as u32).iter().all(|t| self.frozen(p, *t))) }
            TyKind::Tuple(v) => v.iter().all(|t| self.frozen(p, *t)),
            _ => true,
        };
        self.frozen.borrow_mut().insert(t, r);
        r
    }
}
