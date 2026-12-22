//! Comparing, copying and formatting values in the interpreter.

use std::cell::RefCell;
use std::cmp::Ordering;
use std::fmt::Write;
use std::rc::Rc;

use crate::interp::{Interp, Run, trap};
use crate::program::Shape;
use crate::types::*;
use crate::value::*;

impl Interp {
    /// Whether the program itself says how `method` works for this type.
    fn written(&mut self, ty: Ty, ability: &str, method: &str) -> Option<AbilityId> {
        if !matches!(self.kind(ty), TyKind::Adt(..)) {
            return None;
        }
        let a = self.p.lang_ability(ability);
        let (i, _) = self.infer().find_impl(ty, a, &[])?;
        let f = *self.p.impl_(i).fns.get(method)?;
        self.p.func(f).decl.body.is_some().then_some(a)
    }

    fn type_name(&self, ty: Ty) -> Rc<str> {
        match self.kind(ty) {
            TyKind::Adt(id, _) => self.p.adt(*id).name.clone(),
            _ => "".into(),
        }
    }

    /// The types of the parts of a record, tuple or variant
    fn part_types(&mut self, ty: Ty, tag: Option<u32>) -> Vec<(Rc<str>, Ty)> {
        match self.kind(ty).clone() {
            TyKind::Tuple(ts) => ts.iter().map(|t| ("".into(), *t)).collect(),
            TyKind::Adt(id, args) => self.parts_of(id, &args, tag),
            _ => Vec::new(),
        }
    }

    /// The type of a value once distinct types are looked through
    fn inner_type(&mut self, ty: Ty) -> Ty {
        if let TyKind::Adt(id, _) = *self.kind(ty)
            && let Shape::Distinct(base) = self.p.shape(id)
        {
            return self.inner_type(base);
        }
        ty
    }

    fn element_type(&mut self, ty: Ty) -> Ty {
        self.infer().element(ty).unwrap_or(Ty::ERROR)
    }

    pub fn equal(&mut self, a: &Value, b: &Value, ty: Ty) -> Run<bool> {
        let ((a, ta), (b, tb)) = (self.peel(a, ty)?, self.peel(b, ty)?);
        if let Some(ability) = self.written(ta, "Eq", "eq") {
            return match self.call_ability(ability, "eq", ta, vec![a, b])? {
                Value::Bool(b) => Ok(b),
                _ => Err(Fault::Shape.into()),
            };
        }
        let ty = self.inner_type(ta);
        let (x, y) = (self.heap.look(&a)?.clone(), self.heap.look(&b)?.clone());
        Ok(match (&x, &y) {
            (Value::Member(s, _), Value::Member(t, _)) => s == t && {
                let (a, b) = (self.child(&a, 0)?, self.child(&b, 0)?);
                self.equal(&a, &b, *s)?
            },
            (Value::Unit, Value::Unit) | (Value::Null, Value::Null) => true,
            (Value::Null, _) | (_, Value::Null) => false,
            (Value::Int(x), Value::Int(y)) => x == y,
            (Value::Float(x), Value::Float(y)) => x == y,
            (Value::Bool(x), Value::Bool(y)) => x == y,
            (Value::Char(x), Value::Char(y)) => x == y,
            (Value::Ptr(x), Value::Ptr(y)) => x == y,
            (Value::Raw(x, i), Value::Raw(y, j)) => x == y && i == j,
            (Value::Text(x), Value::Text(y)) => x == y,
            (Value::Variant(s, xs), Value::Variant(t, _)) => {
                s == t && {
                    let types = self.part_types(ty, Some(*s));
                    self.equal_parts(&a, &b, xs.len(), &types)?
                }
            }
            (Value::Parts(xs), Value::Parts(_)) => {
                let types = self.part_types(ty, None);
                self.equal_parts(&a, &b, xs.len(), &types)?
            }
            (Value::Object(x), Value::Object(_)) if matches!(**x, Object::Map(_)) => {
                self.key(&a, ty)? == self.key(&b, tb)?
            }
            (Value::Object(x), Value::Object(y)) => Rc::ptr_eq(x, y),
            _ if ty == Ty::STR || self.bytes(&a).is_ok() && self.bytes(&b).is_ok() => self.bytes(&a)? == self.bytes(&b)?,
            _ => {
                let ((p, i, n), (q, j, m)) = (self.sequence(&a)?, self.sequence(&b)?);
                if n != m {
                    return Ok(false);
                }
                let elem = self.element_type(ty);
                for k in 0..n {
                    if !self.equal(&Value::Ref(p.part(i + k)), &Value::Ref(q.part(j + k)), elem)? {
                        return Ok(false);
                    }
                }
                true
            }
        })
    }

    fn equal_parts(&mut self, a: &Value, b: &Value, count: usize, types: &[(Rc<str>, Ty)]) -> Run<bool> {
        for i in 0..count {
            let t = types.get(i).map_or(Ty::ERROR, |t| t.1);
            let (x, y) = (self.child(a, i)?, self.child(b, i)?);
            if !self.equal(&x, &y, t)? {
                return Ok(false);
            }
        }
        Ok(true)
    }

    pub fn compare(&mut self, a: &Value, b: &Value, ty: Ty) -> Run<Ordering> {
        let ((a, ta), (b, _)) = (self.peel(a, ty)?, self.peel(b, ty)?);
        if let Some(ability) = self.written(ta, "Ord", "cmp") {
            return match self.call_ability(ability, "cmp", ta, vec![a, b])? {
                Value::Variant(0, _) => Ok(Ordering::Less),
                Value::Variant(1, _) => Ok(Ordering::Equal),
                Value::Variant(..) => Ok(Ordering::Greater),
                _ => Err(Fault::Shape.into()),
            };
        }
        let ty = self.inner_type(ta);
        let (x, y) = (self.heap.look(&a)?.clone(), self.heap.look(&b)?.clone());
        let count = match (&x, &y) {
            (Value::Int(x), Value::Int(y)) => return Ok(x.cmp(y)),
            (Value::Float(x), Value::Float(y)) => return Ok(x.total_cmp(y)),
            (Value::Bool(x), Value::Bool(y)) => return Ok(x.cmp(y)),
            (Value::Char(x), Value::Char(y)) => return Ok(x.cmp(y)),
            (Value::Unit, Value::Unit) => return Ok(Ordering::Equal),
            (Value::Variant(s, _), Value::Variant(t, _)) if s != t => return Ok(s.cmp(t)),
            (Value::Variant(s, xs), _) => Some((xs.len(), Some(*s))),
            (Value::Parts(xs), _) => Some((xs.len(), None)),
            _ => None,
        };
        if let Some((count, tag)) = count {
            let types = self.part_types(ty, tag);
            for i in 0..count {
                let (x, y) = (self.child(&a, i)?, self.child(&b, i)?);
                let o = self.compare(&x, &y, types.get(i).map_or(Ty::ERROR, |t| t.1))?;
                if o.is_ne() {
                    return Ok(o);
                }
            }
            return Ok(Ordering::Equal);
        }
        if let (Ok(x), Ok(y)) = (self.bytes(&a), self.bytes(&b)) {
            return Ok(x.cmp(&y));
        }
        let ((p, i, n), (q, j, m)) = (self.sequence(&a)?, self.sequence(&b)?);
        let elem = self.element_type(ty);
        for k in 0..n.min(m) {
            let o = self.compare(&Value::Ref(p.part(i + k)), &Value::Ref(q.part(j + k)), elem)?;
            if o.is_ne() {
                return Ok(o);
            }
        }
        Ok(n.cmp(&m))
    }

    /// Bytes that are equal exactly for equal values, for hash tables
    pub fn key(&mut self, v: &Value, ty: Ty) -> Run<Vec<u8>> {
        let mut out = Vec::new();
        self.write_key(v, ty, &mut out)?;
        Ok(out)
    }

    fn write_key(&mut self, v: &Value, ty: Ty, out: &mut Vec<u8>) -> Run<()> {
        let (v, ty) = self.peel(v, ty)?;
        let seen = self.heap.look(&v)?.clone();
        let (count, tag) = match &seen {
            Value::Unit => return Ok(()),
            Value::Int(n) => {
                out.extend(n.to_le_bytes());
                return Ok(());
            }
            Value::Bool(b) => {
                out.push(*b as u8);
                return Ok(());
            }
            Value::Char(c) => {
                out.extend((*c as u32).to_le_bytes());
                return Ok(());
            }
            Value::Float(f) => {
                out.extend(f.to_bits().to_le_bytes());
                return Ok(());
            }
            Value::Ptr(p) | Value::Raw(p, _) => {
                out.extend(p.slot.to_le_bytes());
                return Ok(());
            }
            Value::Variant(t, vs) => {
                out.extend(t.to_le_bytes());
                (vs.len(), Some(*t))
            }
            Value::Parts(vs) => (vs.len(), None),
            Value::Object(o) => {
                let Object::Map(m) = &**o else { return trap("this value can't be a key") };
                // The order of the entries doesn't matter.
                let mut keys: Vec<Vec<u8>> = Vec::new();
                let entries: Vec<(Ptr, Ptr)> = m.borrow().entries.iter().flatten().cloned().collect();
                let TyKind::Adt(_, args) = self.kind(ty).clone() else { return Err(Fault::Shape.into()) };
                for (k, v) in entries {
                    let mut entry = Vec::new();
                    self.write_key(&Value::Ref(k), args[0], &mut entry)?;
                    if let Some(t) = args.get(1) {
                        self.write_key(&Value::Ref(v), *t, &mut entry)?;
                    }
                    keys.push(entry);
                }
                keys.sort();
                for k in keys {
                    out.extend((k.len() as u64).to_le_bytes());
                    out.extend(k);
                }
                return Ok(());
            }
            _ => {
                if let Ok(b) = self.bytes(&v) {
                    out.extend((b.len() as u64).to_le_bytes());
                    out.extend(b);
                    return Ok(());
                }
                let (p, start, n) = self.sequence(&v)?;
                let elem = self.element_type(ty);
                out.extend((n as u64).to_le_bytes());
                for i in 0..n {
                    self.write_key(&Value::Ref(p.part(start + i)), elem, out)?;
                }
                return Ok(());
            }
        };
        let ty = self.inner_type(ty);
        let types = self.part_types(ty, tag);
        for i in 0..count {
            let part = self.child(&v, i)?;
            self.write_key(&part, types.get(i).map_or(Ty::ERROR, |t| t.1), out)?;
        }
        Ok(())
    }

    /// `copy x`: a value of its own, with everything that it owns
    pub fn duplicate(&mut self, v: &Value) -> Run<Value> {
        let seen = self.heap.look(v)?.clone();
        Ok(match seen {
            Value::Own(p) => {
                let inner = self.duplicate(&Value::Ref(p))?;
                Value::Own(self.heap.put(inner))
            }
            Value::Parts(vs) => Value::Parts(vs.iter().map(|v| self.duplicate(v)).collect::<Run<_>>()?),
            Value::Variant(t, vs) => Value::Variant(t, vs.iter().map(|v| self.duplicate(v)).collect::<Run<_>>()?),
            Value::List(vs) => Value::List(vs.iter().map(|v| self.duplicate(v)).collect::<Run<_>>()?),
            Value::Fail(v) => Value::fail(self.duplicate(&v)?),
            Value::Member(t, v) => Value::Member(t, Box::new(self.duplicate(&v)?)),
            Value::Any(t, v) => match *v {
                Value::Own(_) => Value::Any(t, Box::new(self.duplicate(&v)?)),
                v => Value::Any(t, Box::new(v)),
            },
            Value::Object(o) => match &*o {
                Object::Map(m) => {
                    let (index, entries) = {
                        let m = m.borrow();
                        (m.index.clone(), m.entries.clone())
                    };
                    let mut copies = Vec::new();
                    for e in entries {
                        copies.push(match e {
                            Some((k, v)) => {
                                let (k, v) = (self.duplicate(&Value::Ref(k))?, self.duplicate(&Value::Ref(v))?);
                                Some((self.heap.put(k), self.heap.put(v)))
                            }
                            None => None,
                        });
                    }
                    Value::Object(Rc::new(Object::Map(RefCell::new(Table { index, entries: copies }))))
                }
                Object::Cell(p) => {
                    let v = self.heap.get(p)?.clone();
                    Value::Object(Rc::new(Object::Cell(self.heap.put(v))))
                }
                _ => Value::Object(o),
            },
            v => v,
        })
    }

    // ---- Text -------------------------------------------------------------

    /// `{value:spec}`
    pub fn format(&mut self, v: &Value, ty: Ty, spec: &str, out: &mut String) -> Run<()> {
        if spec.is_empty() {
            return self.display(v, ty, out);
        }
        let Some(s) = Spec::parse(spec) else { return trap(format!("`{spec}` isn't a format")) };
        let (v, ty) = self.peel(v, ty)?;
        let mut text = String::new();
        let mut number = false;
        match (self.heap.look(&v)?.clone(), s.kind) {
            (Value::Int(n), Some(c @ ('x' | 'X' | 'b' | 'o'))) => {
                let bits = match self.kind(ty) {
                    TyKind::Int(i) if i.bits > 0 => i.bits as u32,
                    _ => 64,
                };
                let n = if n < 0 && bits < 128 { n & ((1i128 << bits) - 1) } else { n };
                number = true;
                let _ = match c {
                    'x' => write!(text, "{n:x}"),
                    'X' => write!(text, "{n:X}"),
                    'b' => write!(text, "{n:b}"),
                    _ => write!(text, "{n:o}"),
                };
            }
            (Value::Float(f), Some('e')) => {
                number = true;
                let _ = write!(text, "{f:e}");
            }
            (Value::Float(f), _) if s.precision.is_some() => {
                number = true;
                let _ = write!(text, "{f:.*}", s.precision.unwrap());
            }
            (seen, kind) => {
                number |= matches!(seen, Value::Int(_) | Value::Float(_));
                if kind == Some('?') { self.debug(&v, ty, &mut text)? } else { self.display(&v, ty, &mut text)? }
                if let (Some(n), false) = (s.precision, number) {
                    text = text.chars().take(n).collect();
                }
            }
        }
        if s.plus && number && !text.starts_with('-') {
            text.insert(0, '+');
        }
        let missing = s.width.saturating_sub(text.chars().count());
        if s.zero && number {
            let sign = text.starts_with(['-', '+']) as usize;
            text.insert_str(sign, &"0".repeat(missing));
            out.push_str(&text);
            return Ok(());
        }
        let before = match s.align.unwrap_or(if number { '>' } else { '<' }) {
            '<' => 0,
            '>' => missing,
            _ => missing / 2,
        };
        out.extend(std::iter::repeat_n(s.fill, before));
        out.push_str(&text);
        out.extend(std::iter::repeat_n(s.fill, missing - before));
        Ok(())
    }

    pub fn display(&mut self, v: &Value, ty: Ty, out: &mut String) -> Run<()> {
        let (v, ty) = self.peel(v, ty)?;
        if let Some(ability) = self.written(ty, "Display", "fmt") {
            let text = self.heap.put(Value::Text(Vec::new()));
            self.call_ability(ability, "fmt", ty, vec![v, Value::Ref(text.clone())])?;
            let text = self.heap.remove(&text)?;
            out.push_str(&self.string(&text)?);
            return Ok(());
        }
        let seen = self.heap.look(&v)?.clone();
        let name = self.type_name(ty);
        match &seen {
            Value::Member(t, _) => {
                let inner = self.child(&v, 0)?;
                return self.display(&inner, *t, out);
            }
            Value::Int(n) if &*name == "Duration" => write_duration(*n, out),
            Value::Int(n) => {
                let _ = write!(out, "{n}");
            }
            Value::Float(f) => {
                let _ = match self.kind(ty) {
                    TyKind::Float(32) => write!(out, "{}", *f as f32),
                    _ => write!(out, "{f}"),
                };
            }
            Value::Bool(b) => {
                let _ = write!(out, "{b}");
            }
            Value::Char(c) => out.push(*c),
            Value::Variant(tag, parts) => {
                // Errors of the library: the name in words
                let TyKind::Adt(id, _) = *self.kind(ty) else { return Err(Fault::Shape.into()) };
                let Shape::Variants(vs) = self.p.shape(id) else { return Err(Fault::Shape.into()) };
                if let ("Other", Some(Value::Int(code))) = (&*vs[*tag as usize].name, parts.first()) {
                    let _ = write!(out, "system error {code}");
                    return Ok(());
                }
                for (i, c) in vs[*tag as usize].name.chars().enumerate() {
                    if c.is_uppercase() && i > 0 {
                        out.push(' ');
                    }
                    out.extend(c.to_lowercase());
                }
            }
            Value::Parts(vs) if &*name == "Errno" => {
                if let Some(Value::Int(code)) = vs.first() {
                    let _ = write!(out, "system error {code}");
                }
            }
            _ => out.push_str(&self.string(&v)?),
        }
        Ok(())
    }

    pub fn debug(&mut self, v: &Value, ty: Ty, out: &mut String) -> Run<()> {
        let (v, ty) = self.peel(v, ty)?;
        let seen = self.heap.look(&v)?.clone();
        let name = self.type_name(ty);
        let inner = self.inner_type(ty);
        if inner != ty && !matches!(seen, Value::Gone) {
            out.push_str(&name);
            out.push('(');
            self.debug(&v, inner, out)?;
            out.push(')');
            return Ok(());
        }
        match &seen {
            Value::Unit if name.is_empty() => out.push_str("()"),
            Value::Unit => out.push_str(&name),
            Value::Null => out.push_str("null"),
            Value::Member(t, _) => {
                let inner = self.child(&v, 0)?;
                return self.debug(&inner, *t, out);
            }
            Value::Float(f) => {
                let _ = match self.kind(ty) {
                    TyKind::Float(32) => write!(out, "{:?}", *f as f32),
                    _ => write!(out, "{f:?}"),
                };
            }
            Value::Char(c) => {
                let _ = write!(out, "{c:?}");
            }
            Value::Int(_) | Value::Bool(_) => return self.display(&v, ty, out),
            Value::Parts(vs) if &*name == "Range" => {
                for (i, v) in vs[..2].iter().enumerate() {
                    if i == 1 {
                        out.push_str("..<");
                    }
                    if !matches!(v, Value::Unit) {
                        self.display(v, Ty::I64, out)?;
                    }
                }
            }
            Value::Parts(vs) if &*name == "Handle" => {
                let _ = match &vs[0] {
                    Value::Int(i) => write!(out, "Handle({i})"),
                    _ => Ok(()),
                };
            }
            Value::Parts(vs) => {
                let types = self.part_types(ty, None);
                out.push_str(&name);
                self.debug_parts(&v, vs.len(), &types, out)?;
            }
            Value::Variant(tag, vs) => {
                let TyKind::Adt(id, _) = *self.kind(ty) else { return Err(Fault::Shape.into()) };
                let Shape::Variants(all) = self.p.shape(id) else { return Err(Fault::Shape.into()) };
                out.push_str(&all[*tag as usize].name);
                if !vs.is_empty() {
                    let types = self.part_types(ty, Some(*tag));
                    self.debug_parts(&v, vs.len(), &types, out)?;
                }
            }
            Value::Ptr(_) | Value::Raw(..) => out.push_str("<pointer>"),
            Value::Fn(_) => out.push_str("<function>"),
            Value::Object(o) => match &**o {
                Object::Map(m) => {
                    let entries: Vec<(Ptr, Ptr)> = m.borrow().entries.iter().flatten().cloned().collect();
                    let TyKind::Adt(_, args) = self.kind(ty).clone() else { return Err(Fault::Shape.into()) };
                    out.push('{');
                    for (i, (k, v)) in entries.into_iter().enumerate() {
                        if i > 0 {
                            out.push_str(", ");
                        }
                        self.debug(&Value::Ref(k), args[0], out)?;
                        if let Some(t) = args.get(1) {
                            out.push_str(": ");
                            self.debug(&Value::Ref(v), *t, out)?;
                        }
                    }
                    out.push('}');
                }
                _ => {
                    let _ = write!(out, "<{name}>");
                }
            },
            _ => {
                let elem = self.element_type(ty);
                let text = ty == Ty::STR || matches!(&*name, "String" | "FixedString" | "Format" | "SocketAddr");
                if text {
                    let _ = write!(out, "{:?}", self.string(&v)?);
                    return Ok(());
                }
                let elem = match *self.kind(ty) {
                    TyKind::Simd(e, _) => e,
                    TyKind::Mask(_) => Ty::BOOL,
                    _ => elem,
                };
                let (p, start, n) = self.sequence(&v)?;
                out.push('[');
                for i in 0..n {
                    if i > 0 {
                        out.push_str(", ");
                    }
                    self.debug(&Value::Ref(p.part(start + i)), elem, out)?;
                }
                out.push(']');
            }
        }
        Ok(())
    }

    fn debug_parts(&mut self, v: &Value, count: usize, types: &[(Rc<str>, Ty)], out: &mut String) -> Run<()> {
        out.push('(');
        for i in 0..count {
            if i > 0 {
                out.push_str(", ");
            }
            let (name, ty) = types.get(i).cloned().unwrap_or(("".into(), Ty::ERROR));
            if name.starts_with(|c: char| c.is_alphabetic() || c == '_') {
                let _ = write!(out, "{name}: ");
            }
            let part = self.child(v, i)?;
            self.debug(&part, ty, out)?;
        }
        out.push(')');
        Ok(())
    }
}

fn write_duration(n: i128, out: &mut String) {
    let (unit, size) = match n.abs() {
        1_000_000_000.. => ("s", 1e9),
        1_000_000.. => ("ms", 1e6),
        1_000.. => ("us", 1e3),
        _ => ("ns", 1.0),
    };
    let _ = write!(out, "{}{unit}", n as f64 / size);
}

/// What is written after `:` in an interpolation:
/// `[[fill]align][+][0][width][.precision][kind]`
pub struct Spec {
    pub fill: char,
    pub align: Option<char>,
    pub plus: bool,
    pub zero: bool,
    pub width: usize,
    pub precision: Option<usize>,
    pub kind: Option<char>,
}

impl Spec {
    pub fn parse(s: &str) -> Option<Spec> {
        let mut cs: Vec<char> = s.trim().chars().collect();
        cs.reverse();
        let is_align = |c: Option<&char>| matches!(c, Some('<' | '>' | '^'));
        let mut spec =
            Spec { fill: ' ', align: None, plus: false, zero: false, width: 0, precision: None, kind: None };
        if cs.len() >= 2 && is_align(cs.get(cs.len() - 2)) {
            spec.fill = cs.pop()?;
        }
        if is_align(cs.last()) {
            spec.align = cs.pop();
        }
        if cs.last() == Some(&'+') {
            spec.plus = true;
            cs.pop();
        }
        if cs.last() == Some(&'0') {
            spec.zero = true;
            cs.pop();
        }
        let digits = |cs: &mut Vec<char>| {
            let mut n = None;
            while let Some(d) = cs.last().and_then(|c| c.to_digit(10)) {
                n = Some((n.unwrap_or(0) * 10 + d as usize).min(10_000));
                cs.pop();
            }
            n
        };
        spec.width = digits(&mut cs).unwrap_or(0);
        if cs.last() == Some(&'.') {
            cs.pop();
            spec.precision = Some(digits(&mut cs)?);
        }
        spec.kind = cs.pop();
        (cs.is_empty() && spec.kind.is_none_or(|k| "?xXboe".contains(k))).then_some(spec)
    }
}
