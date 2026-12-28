//! The library functions of the interpreter. The std library in
//! `compiler/std` has only signatures so far, so these stand in for it.

use std::cell::{Cell, RefCell};
use std::collections::VecDeque;
use std::io::{Read, Write};
use std::rc::Rc;
use std::time::{Duration, Instant};

use crate::interp::{After, Interp, Native, Run, Stop, Wait, trap, wrap};
use crate::types::*;
use crate::value::*;

pub type NativeFn = fn(&mut Interp, &Native, Vec<Value>) -> Run<Value>;

fn shape<T>() -> Run<T> {
    Err(Fault::Shape.into())
}

fn object(o: Object) -> Value {
    Value::Object(Rc::new(o))
}

fn generator(g: Generator) -> Value {
    object(Object::Generator(RefCell::new(g)))
}

fn items(vs: impl IntoIterator<Item = Value>) -> Value {
    generator(Generator::Items(vs.into_iter().collect::<VecDeque<_>>(), None))
}

/// Helpers for arguments
impl Interp {
    fn int(&self, v: &Value) -> Run<i128> {
        match self.heap.look(v)? {
            Value::Int(n) => Ok(*n),
            _ => shape(),
        }
    }

    fn size(&self, v: &Value) -> Run<usize> {
        let n = self.int(v)?;
        usize::try_from(n).or_else(|_| shape())
    }

    fn float(&self, v: &Value) -> Run<f64> {
        match self.heap.look(v)? {
            Value::Float(n) => Ok(*n),
            Value::Int(n) => Ok(*n as f64),
            _ => shape(),
        }
    }

    fn truth(&self, v: &Value) -> Run<bool> {
        match self.heap.look(v)? {
            Value::Bool(b) => Ok(*b),
            _ => shape(),
        }
    }

    fn char(&self, v: &Value) -> Run<char> {
        match self.heap.look(v)? {
            Value::Char(c) => Ok(*c),
            _ => shape(),
        }
    }

    fn object(&self, v: &Value) -> Run<Rc<Object>> {
        match self.heap.look(v)? {
            Value::Object(o) => Ok(o.clone()),
            _ => shape(),
        }
    }

    /// Where a view leads
    fn target_of(&self, v: &Value) -> Run<Ptr> {
        match v {
            Value::Ref(p) => Ok(self.heap.follow(p)?),
            _ => shape(),
        }
    }

    fn list(&mut self, v: &Value) -> Run<&mut Vec<Value>> {
        let p = self.target_of(v)?;
        match self.heap.get_mut(&p)? {
            Value::List(vs) => Ok(vs),
            _ => shape(),
        }
    }

    fn text_mut(&mut self, v: &Value) -> Run<&mut Vec<u8>> {
        let p = self.target_of(v)?;
        match self.heap.get_mut(&p)? {
            Value::Text(b) => Ok(b),
            _ => shape(),
        }
    }

    /// A part of some text or slice
    fn part(&mut self, v: &Value, at: usize, len: usize) -> Run<Value> {
        let (p, start, _) = self.sequence(v)?;
        Ok(Value::Slice(p, start + at, len))
    }

    fn elements(&mut self, v: &Value) -> Run<Vec<Value>> {
        let (p, start, n) = self.sequence(v)?;
        (start..start + n).map(|i| self.view_of(p.part(i))).collect()
    }

    /// A pattern to look for in text: a `char` or text
    fn pattern(&self, v: &Value) -> Run<String> {
        match self.heap.look(v)? {
            Value::Char(c) => Ok(c.to_string()),
            _ => self.string(v),
        }
    }

    /// Something of type `ty` that is gone through
    fn generator_of(&mut self, v: &Value, ty: Ty) -> Run<Rc<Object>> {
        match self.heap.look(v)? {
            Value::Object(o) => Ok(o.clone()),
            Value::Parts(range) => match (&range[0], &range[1]) {
                (Value::Int(a), Value::Int(b)) => {
                    Ok(Rc::new(Object::Generator(RefCell::new(Generator::Range(*a, *b)))))
                }
                // Without an end, it stops after the last number of the type.
                (Value::Int(a), _) => {
                    let a = *a;
                    let item = self.item_type(ty);
                    let end = int_type(self, item)?.max().saturating_add(1);
                    Ok(Rc::new(Object::Generator(RefCell::new(Generator::Range(a, end)))))
                }
                _ => trap("this range has no start"),
            },
            _ => {
                let (p, start, n) = self.sequence(v)?;
                let item = self.item_type(ty);
                let copies = self.is_trivial(item);
                Ok(Rc::new(Object::Generator(RefCell::new(Generator::Elements(p, start, start + n, copies)))))
            }
        }
    }

    fn drain(&mut self, v: &Value, ty: Ty) -> Run<Vec<Value>> {
        let g = self.generator_of(v, ty)?;
        let mut out = Vec::new();
        while let Some(v) = self.next_of(&g)? {
            out.push(v);
        }
        Ok(out)
    }

    pub(crate) fn item_type(&mut self, t: Ty) -> Ty {
        for name in ["Generator", "Stream", "Range"] {
            if let Some(a) = self.std_args(t, name) {
                return a[0];
            }
        }
        self.infer().element(t).unwrap_or(Ty::ERROR)
    }

    /// `types`: that of the result and that of the items
    fn fold(&mut self, items: Vec<Value>, start: Value, f: &Value, types: (Ty, Ty)) -> Run<Value> {
        items.into_iter().try_fold(start, |acc, v| {
            let new = self.invoke(f, vec![acc.clone(), v.clone()])?;
            self.destroy(acc, types.0)?;
            self.destroy(v, types.1)?;
            Ok(new)
        })
    }

    /// The rest of `Option.map` and `Option.and_then`: the value goes in.
    fn with_payload(&mut self, option: &Value, f: &Value, ty: Ty) -> Run<Option<Value>> {
        if !matches!(self.heap.look(option)?, Value::Variant(1, _)) {
            return Ok(None);
        }
        let v = self.child(option, 0)?;
        let new = self.invoke(f, vec![v.clone()])?;
        let inner = self.infer().is_option(ty).unwrap_or(Ty::ERROR);
        self.destroy(v, inner)?;
        Ok(Some(new))
    }

    fn sum(&mut self, items: Vec<Value>, ty: Ty) -> Run<Value> {
        let mut items = items.into_iter();
        let Some(first) = items.next() else {
            return Ok(match self.kind(ty) {
                TyKind::Int(_) => Value::Int(0),
                TyKind::Float(_) => Value::Float(0.0),
                _ => match self.std_args(ty, "Duration") {
                    Some(_) => Value::Int(0),
                    None => return trap("the sum of no elements isn't known for this type"),
                },
            });
        };
        items.try_fold(first, |a, b| {
            let sum = self.binary(crate::ast::BinaryOp::Add, &a, &b, ty, ty, ty)?;
            self.destroy(a, ty)?;
            self.destroy(b, ty)?;
            Ok(sum)
        })
    }

    /// The largest (`sign` 1) or smallest (-1) item
    fn extreme(&mut self, items: Vec<Value>, ty: Ty, largest: bool) -> Run<Value> {
        let mut best: Option<Value> = None;
        for v in items {
            let better = match &best {
                None => true,
                Some(b) => {
                    let o = self.compare(&v, b, ty)?;
                    if largest { o.is_gt() } else { o.is_lt() }
                }
            };
            let loser = if better { best.replace(v) } else { Some(v) };
            if let Some(v) = loser {
                self.destroy(v, ty)?;
            }
        }
        Ok(Value::option(best))
    }

    /// Sorts with a comparison that can stop the program.
    fn sort(&mut self, v: &Value, mut less: impl FnMut(&mut Self, &Value, &Value) -> Run<bool>) -> Run<Value> {
        let (p, start, n) = self.sequence(v)?;
        let mut order: Vec<usize> = (0..n).collect();
        let mut width = 1;
        while width < n {
            let mut next = Vec::with_capacity(n);
            for run in order.chunks(2 * width) {
                let (a, b) = run.split_at(width.min(run.len()));
                let (mut i, mut j) = (0, 0);
                while i < a.len() && j < b.len() {
                    let (x, y) = (self.view_of(p.part(start + b[j]))?, self.view_of(p.part(start + a[i]))?);
                    if less(self, &x, &y)? {
                        next.push(b[j]);
                        j += 1;
                    } else {
                        next.push(a[i]);
                        i += 1;
                    }
                }
                next.extend(&a[i..]);
                next.extend(&b[j..]);
            }
            order = next;
            width *= 2;
        }
        let mut old = Vec::with_capacity(n);
        for i in 0..n {
            old.push(self.take_at(&p.part(start + i))?);
        }
        for (i, from) in order.into_iter().enumerate() {
            let v = std::mem::replace(&mut old[from], Value::Gone);
            self.heap.set(&p.part(start + i), v)?;
        }
        Ok(Value::Unit)
    }

    fn take_at(&mut self, p: &Ptr) -> Run<Value> {
        // Bytes of text can't be taken out, but copying them is the same.
        let v = self.heap.get(p)?;
        if v.is_simple() && !matches!(v, Value::Text(_)) {
            return Ok(v.clone());
        }
        Ok(self.heap.set(p, Value::Gone)?)
    }

    fn default_value(&mut self, ty: Ty) -> Run<Value> {
        Ok(match self.kind(ty).clone() {
            TyKind::Int(_) => Value::Int(0),
            TyKind::Float(_) => Value::Float(0.0),
            TyKind::Bool => Value::Bool(false),
            TyKind::Char => Value::Char('\0'),
            TyKind::Str => self.literal(&"".into()),
            TyKind::Tuple(ts) if ts.is_empty() => Value::Unit,
            TyKind::Tuple(ts) => Value::Parts(ts.iter().map(|t| self.default_value(*t)).collect::<Run<_>>()?),
            TyKind::Array(e, n) => {
                let TyKind::ConstInt(n) = *self.kind(n) else { return shape() };
                Value::List((0..n).map(|_| self.default_value(e)).collect::<Run<_>>()?)
            }
            TyKind::Adt(id, args) => {
                let name = self.p.adt(id).name.clone();
                match &*name {
                    "String" => Value::Text(Vec::new()),
                    "Vec" => Value::List(Vec::new()),
                    "Map" | "Set" => object(Object::Map(RefCell::default())),
                    "Option" => Value::option(None),
                    _ => {
                        let a = self.p.lang_ability("Default");
                        let user = self.infer().find_impl(ty, a, &[]).is_some_and(|(i, _)| {
                            self.p.impl_(i).fns.contains_key("default")
                        });
                        if user {
                            return self.call_ability(a, "default", ty, Vec::new());
                        }
                        // Derived: every field has its default.
                        let parts = self.parts_of(id, &args, None);
                        Value::Parts(parts.into_iter().map(|(_, t)| self.default_value(t)).collect::<Run<_>>()?)
                    }
                }
            }
            _ => return trap("this type has no default value in the interpreter yet"),
        })
    }

    /// Size and alignment in bytes
    fn layout(&mut self, ty: Ty) -> (usize, usize) {
        let record = |parts: Vec<(usize, usize)>| {
            let (mut size, mut align) = (0usize, 1usize);
            for (s, a) in parts {
                size = size.next_multiple_of(a) + s;
                align = align.max(a);
            }
            (size.next_multiple_of(align), align)
        };
        match self.kind(ty).clone() {
            TyKind::Bool => (1, 1),
            TyKind::Char => (4, 4),
            TyKind::Int(i) => {
                let n = if i.bits == 0 { 8 } else { (i.bits as usize).div_ceil(8).next_power_of_two() };
                (n, n)
            }
            TyKind::Float(b) => (b as usize / 8, b as usize / 8),
            TyKind::Refined(t, ..) => self.layout(t),
            TyKind::Str | TyKind::Slice(_) | TyKind::Fn(..) => (16, 8),
            TyKind::Simd(e, n) => (self.layout(e).0 * n as usize, self.layout(e).0 * n as usize),
            TyKind::Tuple(ts) => record(ts.iter().map(|t| self.layout(*t)).collect()),
            TyKind::Array(e, n) => {
                let (s, a) = self.layout(e);
                let n = if let TyKind::ConstInt(n) = *self.kind(n) { n as usize } else { 0 };
                (s * n, a)
            }
            TyKind::Adt(id, args) => match self.p.shape(id) {
                crate::program::Shape::Record(_) => {
                    let parts = self.parts_of(id, &args, None);
                    record(parts.into_iter().map(|(_, t)| self.layout(t)).collect())
                }
                crate::program::Shape::Distinct(t) => self.layout(t),
                crate::program::Shape::Variants(vs) => {
                    let largest = (0..vs.len() as u32)
                        .map(|v| {
                            let parts = self.parts_of(id, &args, Some(v));
                            record(parts.into_iter().map(|(_, t)| self.layout(t)).collect())
                        })
                        .fold((0, 1), |a, b| (a.0.max(b.0), a.1.max(b.1)));
                    record(vec![(1, 1), largest])
                }
                _ => (8, 8),
            },
            _ => (8, 8),
        }
    }

    fn insert(&mut self, o: &Object, key: Value, value: Value, ty: Ty) -> Run<Option<Value>> {
        let Object::Map(m) = o else { return shape() };
        let k = self.key(&key, ty)?;
        let known = m.borrow().index.get(&k).copied();
        if let Some(i) = known {
            let slot = m.borrow().entries[i].clone().ok_or(Fault::Shape)?.1;
            self.destroy(key, ty)?;
            return Ok(Some(self.heap.set(&slot, value)?));
        }
        let entry = (self.heap.put(key), self.heap.put(value));
        let mut m = m.borrow_mut();
        let i = m.entries.len();
        m.index.insert(k, i);
        m.entries.push(Some(entry));
        Ok(None)
    }

    fn find_entry(&mut self, o: &Object, key: &Value, ty: Ty) -> Run<Option<(Ptr, Ptr)>> {
        let k = self.key(key, ty)?;
        let Object::Map(m) = o else { return shape() };
        let m = m.borrow();
        Ok(m.index.get(&k).and_then(|i| m.entries[*i].clone()))
    }

    fn remove_entry(&mut self, o: &Object, key: &Value, ty: Ty) -> Run<Option<Value>> {
        let k = self.key(key, ty)?;
        let Object::Map(m) = o else { return shape() };
        let Some(i) = m.borrow_mut().index.remove(&k) else { return Ok(None) };
        let (k, v) = m.borrow_mut().entries[i].take().ok_or(Fault::Shape)?;
        // Keep the list of entries from growing forever.
        let mut table = m.borrow_mut();
        if table.entries.len() > 32 && table.entries.len() > 2 * table.index.len() {
            let mut moved = Vec::new();
            let mut entries = Vec::new();
            for (i, e) in table.entries.iter_mut().enumerate() {
                moved.push(entries.len());
                if let Some(e) = e.take() {
                    entries.push(Some(e));
                }
                let _ = i;
            }
            table.index.values_mut().for_each(|i| *i = moved[*i]);
            table.entries = entries;
        }
        drop(table);
        let key = self.heap.remove(&k)?;
        self.destroy(key, ty)?;
        Ok(Some(self.heap.remove(&v)?))
    }

    fn pool_slot(&self, o: &Object, handle: &Value) -> Run<Option<Ptr>> {
        let (Object::Pool(p), Value::Parts(h)) = (o, self.heap.look(handle)?) else { return shape() };
        let (Value::Int(i), Value::Int(g)) = (&h[0], &h[1]) else { return shape() };
        let p = p.borrow();
        Ok(p.slots.get(*i as usize).filter(|s| s.0 as i128 == *g).and_then(|s| s.1.clone()))
    }

    fn memory_cell(&mut self, v: &Value) -> Run<Ptr> {
        match self.heap.look(v)?.clone() {
            Value::Ptr(p) => Ok(p),
            Value::Raw(p, at) => self.typed_memory(&p, at),
            Value::Null => trap("this pointer is `null`"),
            _ => shape(),
        }
    }

    fn write_bytes(&mut self, target: &Value, bytes: &[u8], args: &[Value]) -> Run<Result<usize, std::io::Error>> {
        let o = self.object(target)?;
        Ok(match &*o {
            Object::File(f) => f.borrow_mut().write(bytes),
            Object::Stream(s) => match s.borrow_mut().write(bytes) {
                Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                    return Err(Stop::Block(Wait::Retry, args.to_vec()));
                }
                r => r,
            },
            Object::Buffered(.., buffer, _) => {
                buffer.borrow_mut().extend(bytes);
                Ok(bytes.len())
            }
            _ => return shape(),
        })
    }
}

fn io_error(e: &std::io::Error) -> Value {
    use std::io::ErrorKind::*;
    Value::fail(match e.kind() {
        NotFound => Value::case(0),
        PermissionDenied => Value::case(1),
        AlreadyExists => Value::case(2),
        Interrupted => Value::case(3),
        UnexpectedEof => Value::case(4),
        _ => Value::Variant(5, Box::new([Value::Int(e.raw_os_error().unwrap_or(0) as i128)])),
    })
}

fn net_error(e: &std::io::Error) -> Value {
    use std::io::ErrorKind::*;
    Value::fail(match e.kind() {
        ConnectionRefused => Value::case(0),
        ConnectionReset | BrokenPipe => Value::case(1),
        TimedOut => Value::case(2),
        NotConnected | ConnectionAborted => Value::case(3),
        _ => Value::Variant(5, Box::new([Value::Int(e.raw_os_error().unwrap_or(0) as i128)])),
    })
}

/// A socket never blocks, and sends small messages at once.
fn ready_socket(s: std::net::TcpStream) -> std::io::Result<std::net::TcpStream> {
    s.set_nonblocking(true)?;
    s.set_nodelay(true)?;
    Ok(s)
}

fn or_error(r: std::io::Result<()>) -> Run<Value> {
    Ok(r.map_or_else(|e| io_error(&e), |_| Value::Unit))
}

/// Writes out the buffer of a `BufWriter`.
pub fn flush_buffer(m: &mut Interp, inner: &Ptr, ty: Ty, buffer: &RefCell<Vec<u8>>) -> Run<Value> {
    let bytes = std::mem::take(&mut *buffer.borrow_mut());
    if bytes.is_empty() {
        return Ok(Value::Unit);
    }
    let target = Value::Ref(inner.clone());
    if let Ok(o) = m.object(&target)
        && let Object::File(f) = &*o
    {
        return or_error(f.borrow_mut().write_all(&bytes));
    }
    let p = m.heap.put(Value::Text(bytes.clone()));
    let writer = ability(m, "Writer")?;
    let r = m.call_ability(writer, "write_all", ty, vec![target, Value::Slice(p.clone(), 0, bytes.len())])?;
    m.heap.remove(&p)?;
    Ok(r)
}

/// Writes out a buffer that has become large, or else gives `r`.
fn full_buffer(m: &mut Interp, writer: &Value, r: Value) -> Run<Value> {
    if let Object::Buffered(p, t, buffer, _) = &*m.object(writer)?
        && buffer.borrow().len() > 1 << 16
    {
        let failed = flush_buffer(m, p, *t, buffer)?;
        return Ok(if matches!(failed, Value::Fail(_)) { failed } else { r });
    }
    Ok(r)
}

/// An ability of the library that isn't in the prelude
fn ability(m: &Interp, name: &str) -> Run<AbilityId> {
    let found = (0..m.p.abilities.len() as u32).map(AbilityId).find(|a| {
        let info = m.p.ability(*a);
        &*info.name == name && m.p.module(info.env.module).interface
    });
    found.ok_or(Fault::Shape.into())
}

/// The next line of a `BufReader`. It is only valid until the one after it.
pub fn next_line(m: &mut Interp, reader: &Value, line: &mut Option<Ptr>) -> Run<Option<Value>> {
    if let Some(p) = line.take() {
        m.heap.remove(&p)?;
    }
    let o = m.object(reader)?;
    let Object::Buffered(inner, ty, buffer, _) = &*o else { return shape() };
    loop {
        let end = buffer.borrow().iter().position(|b| *b == b'\n');
        let mut found = None;
        if let Some(i) = end {
            found = Some(buffer.borrow_mut().drain(..=i).collect::<Vec<u8>>());
        } else {
            match read_more(m, inner, *ty)? {
                Err(e) => return Ok(Some(e)),
                Ok(more) if more.is_empty() => {
                    let rest = std::mem::take(&mut *buffer.borrow_mut());
                    if rest.is_empty() {
                        return Ok(None);
                    }
                    found = Some(rest);
                }
                Ok(more) => buffer.borrow_mut().extend(more),
            }
        }
        let Some(mut text) = found else { continue };
        if text.last() == Some(&b'\n') {
            text.pop();
            if text.last() == Some(&b'\r') {
                text.pop();
            }
        }
        if std::str::from_utf8(&text).is_err() {
            text = String::from_utf8_lossy(&text).into_owned().into_bytes();
        }
        let n = text.len();
        let p = m.heap.put(Value::Text(text));
        *line = Some(p.clone());
        return Ok(Some(Value::Slice(p, 0, n)));
    }
}

fn read_more(m: &mut Interp, inner: &Ptr, ty: Ty) -> Run<Result<Vec<u8>, Value>> {
    let source = Value::Ref(inner.clone());
    if let Ok(o) = m.object(&source)
        && let Object::File(f) = &*o
    {
        let mut chunk = vec![0; 1 << 16];
        return Ok(match f.borrow_mut().read(&mut chunk) {
            Ok(n) => {
                chunk.truncate(n);
                Ok(chunk)
            }
            Err(e) => Err(io_error(&e)),
        });
    }
    let p = m.heap.put(Value::Text(vec![0; 4096]));
    let a = ability(m, "Reader")?;
    let r = m.call_ability(a, "read", ty, vec![source, Value::Slice(p.clone(), 0, 4096)])?;
    let Value::Text(mut chunk) = m.heap.remove(&p)? else { return shape() };
    Ok(match r {
        Value::Fail(_) => Err(r),
        n => {
            chunk.truncate(m.size(&n)?);
            Ok(chunk)
        }
    })
}

fn new_channel(m: &mut Interp, capacity: usize) -> Rc<Channel> {
    let _ = m;
    Rc::new(Channel { items: RefCell::default(), capacity, closed: Cell::new(false), ends: Cell::new(2) })
}

fn split_text(m: &mut Interp, v: &Value, f: impl Fn(&str) -> Vec<&str>) -> Run<Value> {
    let text = m.string(v)?;
    let (p, start, _) = m.sequence(v)?;
    let base = text.as_ptr() as usize;
    let parts: Vec<Value> =
        f(&text).into_iter().map(|s| Value::Slice(p.clone(), start + (s.as_ptr() as usize - base), s.len())).collect();
    Ok(items(parts))
}

fn trimmed(m: &mut Interp, v: &Value, f: impl Fn(&str) -> &str) -> Run<Value> {
    let text = m.string(v)?;
    let s = f(&text);
    m.part(v, s.as_ptr() as usize - text.as_ptr() as usize, s.len())
}

fn whole_number(m: &Interp, n: &Native, value: Option<i128>, what: String) -> Run<Value> {
    match m.kind(n.params[0]) {
        TyKind::Int(i) => m.fit(*i, value, || what, n.params[0]),
        _ => shape(),
    }
}

pub(crate) fn int_type(m: &Interp, t: Ty) -> Run<IntTy> {
    match m.kind(t) {
        TyKind::Int(i) => Ok(*i),
        TyKind::Refined(t, ..) => int_type(m, *t),
        _ => shape(),
    }
}

fn width(i: IntTy) -> u32 {
    if i.bits == 0 { 64 } else { i.bits as u32 }
}

/// The bits of a number without its sign
fn bits(i: IntTy, n: i128) -> u128 {
    if width(i) == 128 { n as u128 } else { n as u128 & ((1u128 << width(i)) - 1) }
}

fn checked(m: &mut Interp, n: &Native, value: Option<i128>) -> Run<Value> {
    let i = int_type(m, n.params[0])?;
    let value = value.filter(|v| i.min() <= *v && *v <= i.max());
    Ok(Value::option(value.map(Value::Int)))
}

fn saturated(m: &mut Interp, n: &Native, value: i128) -> Run<Value> {
    let i = int_type(m, n.params[0])?;
    Ok(Value::Int(value.clamp(i.min(), i.max())))
}

fn wrapped(m: &mut Interp, t: Ty, value: i128) -> Run<Value> {
    Ok(Value::Int(wrap(int_type(m, t)?, value)))
}

fn float1(m: &mut Interp, n: &Native, a: &[Value], f: fn(f64) -> f64) -> Run<Value> {
    let x = f(m.float(&a[0])?);
    Ok(Value::Float(m.round(x, n.params[0])))
}

fn found_in(m: &mut Interp, a: &[Value], f: impl Fn(&str, &str) -> bool) -> Run<Value> {
    Ok(Value::Bool(f(&m.string(&a[0])?, &m.pattern(&a[1])?)))
}

fn log(m: &mut Interp, level: &str, v: &Value) -> Run<Value> {
    let text = m.string(v)?;
    m.print(&format!("[{level}] {text}\n"), true);
    Ok(Value::Unit)
}

/// A number of nanoseconds since the start, as the arguments of a retry
fn sleep_until(m: &mut Interp, a: Vec<Value>) -> Run<Value> {
    let end = match &a[0] {
        Value::Parts(end) => m.int(&end[0])?,
        n => m.started.elapsed().as_nanos() as i128 + m.int(n)?,
    };
    let at = m.started + Duration::from_nanos(end.max(0) as u64);
    if at <= Instant::now() { Ok(Value::Unit) } else { Err(Stop::Block(Wait::Until(at), vec![Value::tuple([Value::Int(end)])])) }
}

fn locked(m: &mut Interp, a: Vec<Value>) -> Run<Value> {
    let o = m.object(&a[0])?;
    let Object::Lock(p, _, held) = &*o else { return shape() };
    if held.get() {
        return Err(Stop::Block(Wait::Unlocked(o.clone()), a));
    }
    held.set(true);
    Err(Stop::Call(a[1].clone(), vec![Value::Ref(p.clone())], After::Unlock(o.clone())))
}

fn lanes(m: &Interp, t: Ty) -> Run<(Ty, usize)> {
    match m.kind(t) {
        TyKind::Simd(e, n) => Ok((*e, *n as usize)),
        _ => shape(),
    }
}

fn parse(m: &mut Interp, text: &str, ty: Ty) -> Option<Value> {
    let clean = !text.is_empty() && !text.starts_with('+');
    match m.kind(ty).clone() {
        TyKind::Int(i) => {
            let n = text.parse::<i128>().ok().filter(|_| clean)?;
            (i.min() <= n && n <= i.max()).then_some(Value::Int(n))
        }
        TyKind::Refined(t, lo, hi) => match parse(m, text, t)? {
            Value::Int(n) if (lo..=hi).contains(&n) => Some(Value::Int(n)),
            _ => None,
        },
        TyKind::Float(_) => text.parse::<f64>().ok().filter(|_| clean).map(|f| Value::Float(m.round(f, ty))),
        TyKind::Bool => text.parse().ok().map(Value::Bool),
        TyKind::Char => text.parse().ok().map(Value::Char),
        _ => None,
    }
}

/// Methods that abilities promise and that the library or `can` provides
#[rustfmt::skip]
pub fn find_ability(ability: &str, name: &str) -> Option<NativeFn> {
    use crate::ast::BinaryOp::*;
    macro_rules! operator {
        ($op:expr) => { |m, n, a| m.binary($op, &a[0], &a[1], n.params[0], n.params[0], n.params[0]) };
    }
    Some(match (ability, name) {
        ("Eq", "eq") => |m, n, a| Ok(Value::Bool(m.equal(&a[0], &a[1], n.params[0])?)),
        ("Ord", "cmp") => |m, n, a| Ok(Value::case((m.compare(&a[0], &a[1], n.params[0])? as i8 + 1) as u32)),
        ("Ord", "max") => |m, n, a| Ok(a[if m.compare(&a[1], &a[0], n.params[0])?.is_ge() { 1 } else { 0 }].clone()),
        ("Ord", "min") => |m, n, a| Ok(a[if m.compare(&a[1], &a[0], n.params[0])?.is_lt() { 1 } else { 0 }].clone()),
        ("Add", _) => operator!(Add),
        ("Sub", _) => operator!(Sub),
        ("Mul", _) => operator!(Mul),
        ("Div", _) => operator!(Div),
        ("Rem", _) => operator!(Rem),
        ("BitAnd", _) => operator!(BitAnd),
        ("BitOr", _) => |m, n, a| {
            // Sets of flags: which ones are on makes no difference here.
            if let Value::Variant(..) = m.heap.look(&a[0])? { return Ok(a[0].clone()); }
            m.binary(BitOr, &a[0], &a[1], n.params[0], n.params[0], n.params[0])
        },
        ("BitXor", _) => operator!(BitXor),
        ("Neg", _) => |m, n, a| match m.heap.look(&a[0])?.clone() {
            Value::Int(i) => whole_number(m, n, i.checked_neg(), format!("-({i})")),
            Value::Float(f) => Ok(Value::Float(-f)),
            _ => shape(),
        },
        ("Default", _) => |m, n, _| m.default_value(n.result),
        ("Display", "fmt") => |m, n, a| {
            let mut out = String::new();
            m.display(&a[0], n.params[0], &mut out)?;
            m.text_mut(&a[1])?.extend(out.bytes());
            Ok(Value::Unit)
        },
        ("TimeLimit", _) => |_, _, _| Ok(Value::case(2)),
        ("Reader", "read") => |m, _, a| {
            let o = m.object(&a[0])?;
            let (p, start, n) = m.sequence(&a[1])?;
            let mut chunk = vec![0; n];
            let got = match &*o {
                Object::File(f) => f.borrow_mut().read(&mut chunk),
                Object::Buffered(inner, ty, buffer, _) => {
                    if buffer.borrow().is_empty() {
                        match read_more(m, inner, *ty)? {
                            Err(e) => return Ok(e),
                            Ok(more) => buffer.borrow_mut().extend(more),
                        }
                    }
                    let mut b = buffer.borrow_mut();
                    let k = n.min(b.len());
                    chunk.splice(..k, b.drain(..k));
                    Ok(k)
                }
                _ => return shape(),
            };
            match got {
                Ok(k) => {
                    for (i, b) in chunk[..k].iter().enumerate() { m.heap.set(&p.part(start + i), Value::Int(*b as i128))?; }
                    Ok(Value::Int(k as i128))
                }
                Err(e) => Ok(io_error(&e)),
            }
        },
        ("Writer", "write") => |m, _, a| {
            let b = m.bytes(&a[1])?;
            let r = m.write_bytes(&a[0], &b, &a)?.map_or_else(|e| io_error(&e), |n| Value::Int(n as i128));
            full_buffer(m, &a[0], r)
        },
        ("Writer", "write_all") => |m, _, a| {
            let b = m.bytes(&a[1])?;
            let o = m.object(&a[0])?;
            if let Object::File(f) = &*o { return or_error(f.borrow_mut().write_all(&b)); }
            let r = m.write_bytes(&a[0], &b, &a)?.map_or_else(|e| io_error(&e), |_| Value::Unit);
            full_buffer(m, &a[0], r)
        },
        ("Writer", "flush") => |m, _, a| {
            let o = m.object(&a[0])?;
            match &*o {
                Object::Buffered(p, t, b, _) => flush_buffer(m, p, *t, b),
                Object::File(f) => or_error(f.borrow_mut().flush()),
                _ => Ok(Value::Unit),
            }
        },
        _ => return None,
    })
}

#[rustfmt::skip]
pub fn find(owner: &str, name: &str) -> Option<NativeFn> {
    let (owner, name) = (owner.split('[').next().unwrap_or(owner), name);
    Some(match (owner, name) {
        // ---- Plain functions
        ("core.prelude", "print" | "eprint") => |m, n, a| {
            let mut out = String::new();
            m.display(&a[0], n.params[0], &mut out)?;
            out.push('\n');
            m.print(&out, n.name.ends_with("eprint"));
            Ok(Value::Unit)
        },
        ("core.prelude", "assert") => |m, _, a| if m.truth(&a[0])? { Ok(Value::Unit) } else { trap("this assertion doesn't hold") },
        ("core.prelude", "panic") => |m, _, a| { let t = m.string(&a[0])?; trap(t) },
        ("core.prelude", "drop") => |m, n, a| { for v in a { m.destroy(v, n.params[0])?; } Ok(Value::Unit) },
        ("core.prelude", "parse") => |m, n, a| {
            let text = m.string(&a[0])?;
            Ok(parse(m, &text, n.result).unwrap_or(Value::fail(Value::case(0))))
        },
        ("core.prelude", "zip") => |m, n, a| {
            let edits = std::mem::take(&mut m.edits);
            let mut sides = Vec::new();
            for (i, side) in a.iter().take(2).enumerate() {
                let g = m.generator_of(side, n.params[i])?;
                // The elements of an `edit` argument can be changed.
                if let Object::Generator(g) = &*g
                    && let Generator::Elements(.., copies) = &mut *g.borrow_mut()
                {
                    *copies &= edits >> i & 1 == 0;
                }
                sides.push(g);
            }
            let y = sides.pop().ok_or(Fault::Shape)?;
            let x = sides.pop().ok_or(Fault::Shape)?;
            Ok(generator(Generator::Zip(x, y)))
        },
        ("core.arch", _) => |_, _, _| Ok(Value::Unit),
        ("core.mem", "size_of") => |m, n, _| { let t = *n.types.values().next().unwrap(); Ok(Value::Int(m.layout(t).0 as i128)) },
        ("core.mem", "align_of") => |m, n, _| { let t = *n.types.values().next().unwrap(); Ok(Value::Int(m.layout(t).1 as i128)) },
        ("core.mem", "take") => |m, n, a| { let v = m.default_value(n.result)?; let p = m.target_of(&a[0])?; Ok(m.heap.set(&p, v)?) },
        ("core.mem", "replace") => |m, _, a| { let p = m.target_of(&a[0])?; Ok(m.heap.set(&p, a[1].clone())?) },
        ("core.mem", "swap") => |m, _, a| {
            let (p, q) = (m.target_of(&a[0])?, m.target_of(&a[1])?);
            let x = m.heap.set(&p, Value::Gone)?;
            let y = m.heap.set(&q, x)?;
            m.heap.set(&p, y)?;
            Ok(Value::Unit)
        },
        ("core.ptr", "of" | "text") => |_, n, _| trap(format!("`ptr.{}` is for C functions, and those aren't available in the interpreter yet", n.name)),
        ("core.ptr", "from_address") => |_, _, _| trap("the interpreter has no device memory, so an address can't become a pointer"),
        ("std.env", "args") => |m, _, _| {
            let args = m.args.clone();
            Ok(items(args.into_iter().map(|s| m.literal(&s.as_str().into())).collect::<Vec<_>>()))
        },
        ("std.env", "get") => |m, _, a| {
            let v = std::env::var(m.string(&a[0])?).ok();
            Ok(Value::option(v.map(|v| m.literal(&v.as_str().into()))))
        },
        ("std.log", "debug") => |m, _, a| log(m, "debug", &a[0]),
        ("std.log", "info") => |m, _, a| log(m, "info", &a[0]),
        ("std.log", "warn") => |m, _, a| log(m, "warn", &a[0]),
        ("std.log", "error") => |m, _, a| log(m, "error", &a[0]),

        // ---- Numbers
        ("Integer", "truncate" | "wrap") => |m, n, a| { let x = m.int(&a[0])?; wrapped(m, n.result, x) },
        ("Integer", "narrow") => |m, n, a| {
            let (x, i) = (m.int(&a[0])?, int_type(m, n.result)?);
            Ok(if i.min() <= x && x <= i.max() { Value::Int(x) } else { Value::fail(Value::case(0)) })
        },
        ("Integer", "abs") => |m, n, a| { let x = m.int(&a[0])?; whole_number(m, n, x.checked_abs(), format!("abs({x})")) },
        ("Integer", "pow") => |m, n, a| {
            let (x, e) = (m.int(&a[0])?, m.int(&a[1])?);
            whole_number(m, n, x.checked_pow(e as u32), format!("{x} to the power of {e}"))
        },
        ("Integer", "count_ones") => |m, n, a| { let i = int_type(m, n.params[0])?; Ok(Value::Int(bits(i, m.int(&a[0])?).count_ones() as i128)) },
        ("Integer", "leading_zeros") => |m, n, a| {
            let i = int_type(m, n.params[0])?;
            Ok(Value::Int((bits(i, m.int(&a[0])?).leading_zeros() - (128 - width(i))) as i128))
        },
        ("Integer", "trailing_zeros") => |m, n, a| {
            let i = int_type(m, n.params[0])?;
            Ok(Value::Int(bits(i, m.int(&a[0])?).trailing_zeros().min(width(i)) as i128))
        },
        ("Integer", "rotate_left" | "rotate_right") => |m, n, a| {
            let i = int_type(m, n.params[0])?;
            let (w, b) = (width(i), bits(i, m.int(&a[0])?));
            let mut by = m.int(&a[1])? as u32 % w;
            if n.name.ends_with("right") { by = (w - by) % w; }
            let turned = if by == 0 { b } else { b << by | b >> (w - by) };
            Ok(Value::Int(wrap(i, turned as i128)))
        },
        ("Integer", "is_power_of_two") => |m, _, a| { let x = m.int(&a[0])?; Ok(Value::Bool(x > 0 && x & (x - 1) == 0)) },
        ("Integer", "checked_add") => |m, n, a| { let v = m.int(&a[0])?.checked_add(m.int(&a[1])?); checked(m, n, v) },
        ("Integer", "checked_sub") => |m, n, a| { let v = m.int(&a[0])?.checked_sub(m.int(&a[1])?); checked(m, n, v) },
        ("Integer", "checked_mul") => |m, n, a| { let v = m.int(&a[0])?.checked_mul(m.int(&a[1])?); checked(m, n, v) },
        ("Integer", "wrapping_add") => |m, n, a| { let v = m.int(&a[0])?.wrapping_add(m.int(&a[1])?); wrapped(m, n.params[0], v) },
        ("Integer", "wrapping_sub") => |m, n, a| { let v = m.int(&a[0])?.wrapping_sub(m.int(&a[1])?); wrapped(m, n.params[0], v) },
        ("Integer", "wrapping_mul") => |m, n, a| { let v = m.int(&a[0])?.wrapping_mul(m.int(&a[1])?); wrapped(m, n.params[0], v) },
        ("Integer", "saturating_add") => |m, n, a| { let v = m.int(&a[0])?.saturating_add(m.int(&a[1])?); saturated(m, n, v) },
        ("Integer", "saturating_sub") => |m, n, a| { let v = m.int(&a[0])?.saturating_sub(m.int(&a[1])?); saturated(m, n, v) },
        ("Float", "sqrt") => |m, n, a| float1(m, n, &a, f64::sqrt),
        ("Float", "abs") => |m, n, a| float1(m, n, &a, f64::abs),
        ("Float", "floor") => |m, n, a| float1(m, n, &a, f64::floor),
        ("Float", "ceil") => |m, n, a| float1(m, n, &a, f64::ceil),
        ("Float", "round") => |m, n, a| float1(m, n, &a, f64::round),
        ("Float", "sin") => |m, n, a| float1(m, n, &a, f64::sin),
        ("Float", "cos") => |m, n, a| float1(m, n, &a, f64::cos),
        ("Float", "exp") => |m, n, a| float1(m, n, &a, f64::exp),
        ("Float", "ln") => |m, n, a| float1(m, n, &a, f64::ln),
        ("Float", "pow") => |m, n, a| { let x = m.float(&a[0])?.powf(m.float(&a[1])?); Ok(Value::Float(m.round(x, n.params[0]))) },
        ("Float", "mul_add") => |m, n, a| {
            let (x, y, z) = (m.float(&a[0])?, m.float(&a[1])?, m.float(&a[2])?);
            Ok(Value::Float(m.round(x.mul_add(y, z), n.params[0])))
        },
        ("Float", "is_nan") => |m, _, a| Ok(Value::Bool(m.float(&a[0])?.is_nan())),
        ("Float", "max") => |m, _, a| Ok(Value::Float(m.float(&a[0])?.max(m.float(&a[1])?))),
        ("Float", "min") => |m, _, a| Ok(Value::Float(m.float(&a[0])?.min(m.float(&a[1])?))),

        // ---- Characters and text
        ("char", "is_digit") => |m, _, a| Ok(Value::Bool(m.char(&a[0])?.is_ascii_digit())),
        ("char", "is_alphabetic") => |m, _, a| Ok(Value::Bool(m.char(&a[0])?.is_alphabetic())),
        ("char", "is_alphanumeric") => |m, _, a| Ok(Value::Bool(m.char(&a[0])?.is_alphanumeric())),
        ("char", "is_whitespace") => |m, _, a| Ok(Value::Bool(m.char(&a[0])?.is_whitespace())),
        ("char", "is_uppercase") => |m, _, a| Ok(Value::Bool(m.char(&a[0])?.is_uppercase())),
        ("char", "is_lowercase") => |m, _, a| Ok(Value::Bool(m.char(&a[0])?.is_lowercase())),
        ("char", "to_digit") => |m, _, a| {
            let radix = m.int(&a[1])?;
            if !(2..=36).contains(&radix) { return trap(format!("the base must be from 2 to 36, not {radix}")); }
            Ok(Value::option(m.char(&a[0])?.to_digit(radix as u32).map(|d| Value::Int(d as i128))))
        },
        ("char", "len_utf8") => |m, _, a| Ok(Value::Int(m.char(&a[0])?.len_utf8() as i128)),
        ("str", "from_utf8") => |m, _, a| {
            if std::str::from_utf8(&m.bytes(&a[0])?).is_err() { return Ok(Value::fail(Value::Unit)); }
            let (p, s, n) = m.sequence(&a[0])?;
            Ok(Value::Slice(p, s, n))
        },
        ("str" | "slice", "is_empty") => |m, _, a| Ok(Value::Bool(m.sequence(&a[0])?.2 == 0)),
        ("str", "bytes") | ("slice", "as_slice") | ("String" | "FixedString", "as_str") => |m, _, a| {
            let (p, s, n) = m.sequence(&a[0])?;
            Ok(Value::Slice(p, s, n))
        },
        ("str", "chars") => |m, _, a| Ok(items(m.string(&a[0])?.chars().map(Value::Char))),
        ("str", "char_indices") => |m, _, a| {
            Ok(items(m.string(&a[0])?.char_indices().map(|(i, c)| Value::tuple([Value::Int(i as i128), Value::Char(c)]))))
        },
        ("str", "lines") => |m, _, a| split_text(m, &a[0], |s| s.lines().collect()),
        ("str", "split") => |m, _, a| { let p = m.pattern(&a[1])?; split_text(m, &a[0], |s| s.split(p.as_str()).collect()) },
        ("str", "split_whitespace") => |m, _, a| split_text(m, &a[0], |s| s.split_whitespace().collect()),
        ("str", "split_once") => |m, _, a| {
            let (s, p) = (m.string(&a[0])?, m.pattern(&a[1])?);
            let Some(i) = s.find(&p) else { return Ok(Value::option(None)) };
            let parts = [m.part(&a[0], 0, i)?, m.part(&a[0], i + p.len(), s.len() - i - p.len())?];
            Ok(Value::option(Some(Value::tuple(parts))))
        },
        ("str", "find") => |m, _, a| {
            let (s, p) = (m.string(&a[0])?, m.pattern(&a[1])?);
            Ok(Value::option(s.find(&p).map(|i| Value::Int(i as i128))))
        },
        ("str", "contains") => |m, _, a| found_in(m, &a, |s, p| s.contains(p)),
        ("str", "starts_with") => |m, _, a| found_in(m, &a, |s, p| s.starts_with(p)),
        ("str", "ends_with") => |m, _, a| found_in(m, &a, |s, p| s.ends_with(p)),
        ("str", "strip_prefix") => |m, _, a| {
            let (s, p) = (m.string(&a[0])?, m.pattern(&a[1])?);
            if !s.starts_with(&p) { return Ok(Value::option(None)); }
            Ok(Value::option(Some(m.part(&a[0], p.len(), s.len() - p.len())?)))
        },
        ("str", "strip_suffix") => |m, _, a| {
            let (s, p) = (m.string(&a[0])?, m.pattern(&a[1])?);
            if !s.ends_with(&p) { return Ok(Value::option(None)); }
            Ok(Value::option(Some(m.part(&a[0], 0, s.len() - p.len())?)))
        },
        ("str", "trim") => |m, _, a| trimmed(m, &a[0], str::trim),
        ("str", "trim_start") => |m, _, a| trimmed(m, &a[0], str::trim_start),
        ("str", "trim_end") => |m, _, a| trimmed(m, &a[0], str::trim_end),
        ("str", "eq_ignore_case") => |m, _, a| Ok(Value::Bool(m.string(&a[0])?.eq_ignore_ascii_case(&m.string(&a[1])?))),
        ("str", "to_uppercase") => |m, _, a| Ok(Value::text(&m.string(&a[0])?.chars().flat_map(char::to_uppercase).collect::<String>())),
        ("str", "to_lowercase") => |m, _, a| Ok(Value::text(&m.string(&a[0])?.chars().flat_map(char::to_lowercase).collect::<String>())),
        ("str", "repeat") => |m, _, a| {
            let (s, times) = (m.string(&a[0])?, m.size(&a[1])?);
            m.room(s.len().saturating_mul(times))?;
            Ok(Value::text(&s.repeat(times)))
        },
        ("String" | "FixedString", "new" | "with_capacity") => |_, _, _| Ok(Value::Text(Vec::new())),
        ("String", "from") => |m, _, a| Ok(Value::Text(m.bytes(&a[0])?)),
        ("String", "from_utf8") => |m, _, a| {
            let b = m.bytes(&a[0])?;
            Ok(if std::str::from_utf8(&b).is_ok() { Value::Text(b) } else { Value::fail(Value::Unit) })
        },
        ("String", "from_utf8_lossy") => |m, _, a| Ok(Value::text(&m.string(&a[0])?)),
        ("String", "push") => |m, _, a| { let c = m.char(&a[1])?; m.text_mut(&a[0])?.extend(c.to_string().bytes()); Ok(Value::Unit) },
        ("String" | "Formatter", "push_str" | "write_fmt" | "write") => |m, _, a| {
            let b = m.bytes(&a[1])?;
            let size = b.len() + m.text_mut(&a[0])?.len();
            m.room(size)?;
            m.text_mut(&a[0])?.extend(b);
            Ok(Value::Unit)
        },
        ("FixedString", "push_str" | "write_fmt") => |m, n, a| {
            let b = m.bytes(&a[1])?;
            let capacity = m.std_args(n.params[0], "FixedString").map(|a| a[0]);
            let capacity = capacity.and_then(|t| if let TyKind::ConstInt(n) = m.kind(t) { Some(*n as usize) } else { None });
            let text = m.text_mut(&a[0])?;
            if capacity.is_some_and(|c| text.len() + b.len() > c) {
                return trap(format!("{} bytes don't fit in a `FixedString[{}]`", text.len() + b.len(), capacity.unwrap()));
            }
            text.extend(b);
            Ok(Value::Unit)
        },
        ("String" | "FixedString", "clear") => |m, _, a| { m.text_mut(&a[0])?.clear(); Ok(Value::Unit) },

        // ---- Optional values
        ("Option", "is_some") => |m, _, a| Ok(Value::Bool(matches!(m.heap.look(&a[0])?, Value::Variant(1, _)))),
        ("Option", "is_none") => |m, _, a| Ok(Value::Bool(matches!(m.heap.look(&a[0])?, Value::Variant(0, _)))),
        ("Option", "unwrap" | "expect") => |m, _, a| match m.heap.look(&a[0])? {
            Value::Variant(1, inner) => match &a[0] {
                Value::Ref(_) => { let v = m.child(&a[0], 0)?; Ok(v) }
                _ => Ok(inner[0].clone()),
            },
            _ => match a.get(1) {
                Some(message) => { let t = m.string(message)?; trap(t) }
                None => trap("`unwrap` found `None`"),
            },
        },
        ("Option", "map") => |m, n, a| Ok(Value::option(m.with_payload(&a[0], &a[1], n.params[0])?)),
        ("Option", "and_then") => |m, n, a| Ok(m.with_payload(&a[0], &a[1], n.params[0])?.unwrap_or(Value::option(None))),
        ("Option", "take") => |m, _, a| { let p = m.target_of(&a[0])?; Ok(m.heap.set(&p, Value::option(None))?) },

        // ---- Slices
        ("slice", "first") => |m, _, a| Ok(Value::option(m.elements(&a[0])?.into_iter().next())),
        ("slice", "last") => |m, _, a| Ok(Value::option(m.elements(&a[0])?.pop())),
        ("slice", "get") => |m, _, a| {
            let ((p, s, n), i) = (m.sequence(&a[0])?, m.size(&a[1])?);
            if i >= n { return Ok(Value::option(None)); }
            Ok(Value::option(Some(m.view_of(p.part(s + i))?)))
        },
        ("slice", "each") => |m, n, a| Ok(Value::Object(m.generator_of(&a[0], n.params[0])?)),
        ("slice", "indices") => |m, _, a| { let n = m.sequence(&a[0])?.2; Ok(Value::tuple([Value::Int(0), Value::Int(n as i128)])) },
        ("slice", "enumerate") => |m, n, a| { let g = m.generator_of(&a[0], n.params[0])?; Ok(generator(Generator::Enumerate(g, 0))) },
        ("slice", "split_at") => |m, _, a| {
            let (n, i) = (m.sequence(&a[0])?.2, m.size(&a[1])?);
            if i > n { return trap(format!("position {i} is out of bounds: the length is {n}")); }
            Ok(Value::tuple([m.part(&a[0], 0, i)?, m.part(&a[0], i, n - i)?]))
        },
        ("slice", "windows" | "chunks") => |m, f, a| {
            let (n, size) = (m.sequence(&a[0])?.2, m.size(&a[1])?);
            if size == 0 { return trap("the size must be at least 1"); }
            let mut parts = Vec::new();
            if f.name.ends_with("windows") {
                for i in 0..(n + 1).saturating_sub(size) { parts.push(m.part(&a[0], i, size)?); }
            } else {
                for i in (0..n).step_by(size) { parts.push(m.part(&a[0], i, size.min(n - i))?); }
            }
            Ok(items(parts))
        },
        ("slice" | "Generator", "map") => |m, n, a| {
            let (g, t) = (m.generator_of(&a[0], n.params[0])?, m.item_type(n.params[0]));
            Ok(generator(Generator::Map(g, a[1].clone(), t)))
        },
        ("slice" | "Generator", "filter") => |m, n, a| {
            let (g, t) = (m.generator_of(&a[0], n.params[0])?, m.item_type(n.params[0]));
            Ok(generator(Generator::Filter(g, a[1].clone(), t)))
        },
        ("slice" | "Generator", "reduce") => |m, n, a| {
            let t = m.item_type(n.params[0]);
            let mut all = m.drain(&a[0], n.params[0])?.into_iter();
            let Some(first) = all.next() else { return Ok(Value::option(None)) };
            Ok(Value::option(Some(m.fold(all.collect(), first, &a[1], (t, t))?)))
        },
        ("slice" | "Generator", "fold") => |m, n, a| {
            let (all, t) = (m.drain(&a[0], n.params[0])?, m.item_type(n.params[0]));
            m.fold(all, a[1].clone(), &a[2], (n.result, t))
        },
        ("slice" | "Generator", "any") => |m, n, a| {
            let (g, t) = (m.generator_of(&a[0], n.params[0])?, m.item_type(n.params[0]));
            while let Some(v) = m.next_of(&g)? {
                let (yes, v) = m.test(&a[1], v)?;
                m.destroy(v, t)?;
                if yes { return Ok(Value::Bool(true)); }
            }
            Ok(Value::Bool(false))
        },
        ("slice" | "Generator", "all") => |m, n, a| {
            let (g, t) = (m.generator_of(&a[0], n.params[0])?, m.item_type(n.params[0]));
            while let Some(v) = m.next_of(&g)? {
                let (yes, v) = m.test(&a[1], v)?;
                m.destroy(v, t)?;
                if !yes { return Ok(Value::Bool(false)); }
            }
            Ok(Value::Bool(true))
        },
        ("slice", "count") => |m, _, a| {
            let mut count = 0;
            for v in m.elements(&a[0])? { count += m.test(&a[1], v)?.0 as i128; }
            Ok(Value::Int(count))
        },
        ("slice" | "Generator", "sum") => |m, n, a| { let (all, t) = (m.drain(&a[0], n.params[0])?, m.item_type(n.params[0])); m.sum(all, t) },
        ("slice" | "Generator", "max") => |m, n, a| { let (all, t) = (m.drain(&a[0], n.params[0])?, m.item_type(n.params[0])); m.extreme(all, t, true) },
        ("slice" | "Generator", "min") => |m, n, a| { let (all, t) = (m.drain(&a[0], n.params[0])?, m.item_type(n.params[0])); m.extreme(all, t, false) },
        ("slice", "swap") => |m, _, a| {
            let ((p, s, n), i, j) = (m.sequence(&a[0])?, m.size(&a[1])?, m.size(&a[2])?);
            if i.max(j) >= n { return trap(format!("index {} is out of bounds: the length is {n}", i.max(j))); }
            let (x, y) = (m.take_at(&p.part(s + i))?, m.take_at(&p.part(s + j))?);
            if i == j { m.heap.set(&p.part(s + i), x)?; return Ok(Value::Unit); }
            m.heap.set(&p.part(s + i), y)?;
            m.heap.set(&p.part(s + j), x)?;
            Ok(Value::Unit)
        },
        ("slice", "fill") => |m, n, a| {
            let ((p, s, len), t) = (m.sequence(&a[0])?, n.params[1]);
            for i in 0..len {
                let v = m.duplicate(&a[1])?;
                let old = m.heap.set(&p.part(s + i), v)?;
                m.destroy(old, t)?;
            }
            Ok(Value::Unit)
        },
        ("slice", "reverse") => |m, _, a| {
            let (p, s, n) = m.sequence(&a[0])?;
            for i in 0..n / 2 {
                let (x, y) = (m.take_at(&p.part(s + i))?, m.take_at(&p.part(s + n - 1 - i))?);
                m.heap.set(&p.part(s + i), y)?;
                m.heap.set(&p.part(s + n - 1 - i), x)?;
            }
            Ok(Value::Unit)
        },
        ("slice", "sort_by") => |m, _, a| {
            let f = a[1].clone();
            m.sort(&a[0], |m, x, y| Ok(matches!(m.invoke(&f, vec![x.clone(), y.clone()])?, Value::Variant(0, _))))
        },
        ("slice", "sort") => |m, n, a| { let t = m.item_type(n.params[0]); m.sort(&a[0], |m, x, y| Ok(m.compare(x, y, t)?.is_lt())) },
        ("slice", "contains") => |m, n, a| {
            for v in m.elements(&a[0])? { if m.equal(&v, &a[1], n.params[1])? { return Ok(Value::Bool(true)); } }
            Ok(Value::Bool(false))
        },
        ("slice", "find") => |m, n, a| {
            let t = m.item_type(n.params[0]);
            if let (Ok(x), Ok(y)) = (m.bytes(&a[0]), m.bytes(&a[1])) {
                let at = if y.is_empty() { Some(0) } else { x.windows(y.len()).position(|w| w == y) };
                return Ok(Value::option(at.map(|i| Value::Int(i as i128))));
            }
            let (x, y) = (m.elements(&a[0])?, m.elements(&a[1])?);
            'at: for i in 0..(x.len() + 1).saturating_sub(y.len()) {
                for (j, v) in y.iter().enumerate() { if !m.equal(&x[i + j], v, t)? { continue 'at; } }
                return Ok(Value::option(Some(Value::Int(i as i128))));
            }
            Ok(Value::option(None))
        },
        ("slice", "starts_with") => |m, n, a| {
            let t = m.item_type(n.params[0]);
            let (x, y) = (m.elements(&a[0])?, m.elements(&a[1])?);
            if y.len() > x.len() { return Ok(Value::Bool(false)); }
            for (x, y) in x.iter().zip(&y) { if !m.equal(x, y, t)? { return Ok(Value::Bool(false)); } }
            Ok(Value::Bool(true))
        },
        ("slice", "binary_search") => |m, n, a| {
            let all = m.elements(&a[0])?;
            let (mut lo, mut hi) = (0, all.len());
            while lo < hi {
                let mid = (lo + hi) / 2;
                match m.compare(&all[mid], &a[1], n.params[1])? {
                    std::cmp::Ordering::Equal => return Ok(Value::option(Some(Value::Int(mid as i128)))),
                    std::cmp::Ordering::Less => lo = mid + 1,
                    std::cmp::Ordering::Greater => hi = mid,
                }
            }
            Ok(Value::option(None))
        },
        ("slice", "copy_within") => |m, _, a| {
            let ((p, s, n), to) = (m.sequence(&a[0])?, m.size(&a[2])?);
            let Value::Parts(r) = m.heap.look(&a[1])?.clone() else { return shape() };
            let from = if let Value::Int(i) = r[0] { i } else { 0 };
            let end = if let Value::Int(i) = r[1] { i } else { n as i128 };
            if from < 0 || from > end || end > n as i128 || to as i128 + end - from > n as i128 {
                return trap(format!("copying {from}..<{end} to {to} goes out of bounds: the length is {n}"));
            }
            let all: Vec<Value> = (from as usize..end as usize).map(|i| Ok(m.heap.get(&p.part(s + i))?.clone())).collect::<Run<_>>()?;
            for (i, v) in all.into_iter().enumerate() { m.heap.set(&p.part(s + to + i), v)?; }
            Ok(Value::Unit)
        },
        ("slice", "copy_from") => |m, _, a| {
            let ((p, s, n), all) = (m.sequence(&a[0])?, m.elements(&a[1])?);
            if all.len() != n { return trap(format!("the lengths differ: {n} and {}", all.len())); }
            for (i, v) in all.into_iter().enumerate() { let v = m.owned(v)?; m.heap.set(&p.part(s + i), v)?; }
            Ok(Value::Unit)
        },

        // ---- Generators
        ("Generator" | "Stream", "next") => |m, n, a| { let g = m.generator_of(&a[0], n.params[0])?; Ok(Value::option(m.next_of(&g)?)) },
        ("Generator", "nth") => |m, n, a| {
            let (g, t) = (m.generator_of(&a[0], n.params[0])?, m.item_type(n.params[0]));
            for _ in 0..m.size(&a[1])? {
                let Some(v) = m.next_of(&g)? else { return Ok(Value::option(None)) };
                m.destroy(v, t)?;
            }
            Ok(Value::option(m.next_of(&g)?))
        },
        ("Generator", "last" | "count") => |m, n, a| {
            let (g, t) = (m.generator_of(&a[0], n.params[0])?, m.item_type(n.params[0]));
            let (mut last, mut count) = (None, 0);
            while let Some(v) = m.next_of(&g)? {
                count += 1;
                if let Some(old) = last.replace(v) { m.destroy(old, t)?; }
            }
            if n.name.ends_with("last") { return Ok(Value::option(last)); }
            if let Some(v) = last { m.destroy(v, t)?; }
            Ok(Value::Int(count))
        },
        ("Generator", "enumerate") => |m, n, a| { let g = m.generator_of(&a[0], n.params[0])?; Ok(generator(Generator::Enumerate(g, 0))) },
        ("Generator", "take") => |m, n, a| { let g = m.generator_of(&a[0], n.params[0])?; Ok(generator(Generator::Take(g, m.size(&a[1])?))) },
        ("Generator", "skip") => |m, n, a| {
            let (g, t) = (m.generator_of(&a[0], n.params[0])?, m.item_type(n.params[0]));
            Ok(generator(Generator::Skip(g, m.size(&a[1])?, t)))
        },
        ("Generator", "step_by") => |m, n, a| {
            let (g, step) = (m.generator_of(&a[0], n.params[0])?, m.size(&a[1])?);
            if step == 0 { return trap("the step must be at least 1"); }
            Ok(generator(Generator::StepBy(g, step, true, m.item_type(n.params[0]))))
        },
        ("Generator", "rev") => |m, n, a| {
            if let Value::Parts(r) = m.heap.look(&a[0])? && !matches!((&r[0], &r[1]), (Value::Int(_), Value::Int(_))) {
                return trap("a range without an end can't be reversed");
            }
            let mut all = m.drain(&a[0], n.params[0])?;
            all.reverse();
            let t = m.item_type(n.params[0]);
            Ok(generator(Generator::Items(all.into(), Some(t))))
        },
        ("Generator", "collect") => |m, n, a| Ok(Value::List(m.drain(&a[0], n.params[0])?)),

        // ---- Collections
        ("Own", "new") => |m, _, a| Ok(Value::Own(m.heap.put(a[0].clone()))),
        ("Vec", "new" | "with_capacity") => |_, _, _| Ok(Value::List(Vec::new())),
        ("Vec", "push") => |m, _, a| { let v = a[1].clone(); m.list(&a[0])?.push(v); Ok(Value::Unit) },
        ("Vec", "pop") => |m, _, a| Ok(Value::option(m.list(&a[0])?.pop())),
        ("Vec", "insert") => |m, _, a| {
            let (i, v) = (m.size(&a[1])?, a[2].clone());
            let list = m.list(&a[0])?;
            if i > list.len() { return trap(format!("index {i} is out of bounds: the length is {}", list.len())); }
            list.insert(i, v);
            Ok(Value::Unit)
        },
        ("Vec", "remove") => |m, _, a| {
            let i = m.size(&a[1])?;
            let list = m.list(&a[0])?;
            if i >= list.len() { return trap(format!("index {i} is out of bounds: the length is {}", list.len())); }
            Ok(list.remove(i))
        },
        ("Vec", "clear" | "truncate") => |m, n, a| {
            let keep = match a.get(1) { Some(k) => m.size(k)?, None => 0 };
            let list = m.list(&a[0])?;
            let old = if keep < list.len() { list.split_off(keep) } else { Vec::new() };
            let t = m.item_type(n.params[0]);
            for v in old { m.destroy(v, t)?; }
            Ok(Value::Unit)
        },
        ("Vec", "reserve") => |_, _, _| Ok(Value::Unit),
        ("Vec", "filled") => |m, _, a| {
            let count = m.size(&a[1])?;
            m.room(count)?;
            let v = m.duplicate(&a[0])?;
            if v.is_simple() { return Ok(Value::List(vec![v; count])); }
            Ok(Value::List((0..count).map(|_| m.duplicate(&v)).collect::<Run<_>>()?))
        },
        ("Vec", "from") => |m, _, a| Ok(Value::List(m.elements(&a[0])?.iter().map(|v| m.duplicate(v)).collect::<Run<_>>()?)),
        ("Vec", "extend_from") => |m, _, a| {
            let more = m.elements(&a[1])?.iter().map(|v| m.duplicate(v)).collect::<Run<Vec<_>>>()?;
            let size = more.len() + m.list(&a[0])?.len();
            m.room(size)?;
            m.list(&a[0])?.extend(more);
            Ok(Value::Unit)
        },
        ("Map" | "Set", "new") => |_, _, _| Ok(object(Object::Map(RefCell::default()))),
        ("Map", "insert") => |m, n, a| { let o = m.object(&a[0])?; Ok(Value::option(m.insert(&o, a[1].clone(), a[2].clone(), n.params[1])?)) },
        ("Map", "get") => |m, n, a| {
            let o = m.object(&a[0])?;
            let found = match m.find_entry(&o, &a[1], n.params[1])? { Some((_, v)) => Some(m.view_of(v)?), None => None };
            Ok(Value::option(found))
        },
        ("Map", "subscript") => |m, n, a| {
            let o = m.object(&a[0])?;
            match m.find_entry(&o, &a[1], n.params[1])? {
                Some((_, v)) => Ok(Value::Ref(v)),
                None => { let mut k = String::new(); m.debug(&a[1], n.params[1], &mut k)?; trap(format!("the map has no key {k}")) }
            }
        },
        ("Map", "remove") => |m, n, a| { let o = m.object(&a[0])?; Ok(Value::option(m.remove_entry(&o, &a[1], n.params[1])?)) },
        ("Map" | "Set", "contains") => |m, n, a| { let o = m.object(&a[0])?; Ok(Value::Bool(m.find_entry(&o, &a[1], n.params[1])?.is_some())) },
        ("Map" | "Set", "keys" | "values" | "each") => |m, n, a| {
            let o = m.object(&a[0])?;
            let Object::Map(t) = &*o else { return shape() };
            let entries: Vec<(Ptr, Ptr)> = t.borrow().entries.iter().flatten().cloned().collect();
            let mut all = Vec::new();
            for (k, v) in entries {
                all.push(match &*n.name {
                    s if s.ends_with("keys") || s.starts_with("Set") => m.view_of(k)?,
                    s if s.ends_with("values") => m.view_of(v)?,
                    _ => Value::tuple([m.view_of(k)?, m.view_of(v)?]),
                });
            }
            Ok(items(all))
        },
        ("Set", "insert") => |m, n, a| {
            let o = m.object(&a[0])?;
            if m.find_entry(&o, &a[1], n.params[1])?.is_some() { m.destroy(a[1].clone(), n.params[1])?; return Ok(Value::Bool(false)); }
            m.insert(&o, a[1].clone(), Value::Unit, n.params[1])?;
            Ok(Value::Bool(true))
        },
        ("Set", "remove") => |m, n, a| { let o = m.object(&a[0])?; Ok(Value::Bool(m.remove_entry(&o, &a[1], n.params[1])?.is_some())) },
        ("Pool", "new") => |_, _, _| Ok(object(Object::Pool(RefCell::default()))),
        ("Pool", "insert") => |m, _, a| {
            let o = m.object(&a[0])?;
            let Object::Pool(p) = &*o else { return shape() };
            let slot = m.heap.put(a[1].clone());
            let mut p = p.borrow_mut();
            p.len += 1;
            let i = match p.free.pop() { Some(i) => i, None => { p.slots.push((0, None)); p.slots.len() - 1 } };
            p.slots[i].1 = Some(slot);
            Ok(Value::tuple([Value::Int(i as i128), Value::Int(p.slots[i].0 as i128)]))
        },
        ("Pool", "get") => |m, _, a| {
            let o = m.object(&a[0])?;
            let found = match m.pool_slot(&o, &a[1])? { Some(p) => Some(m.view_of(p)?), None => None };
            Ok(Value::option(found))
        },
        ("Pool", "subscript") => |m, _, a| {
            let o = m.object(&a[0])?;
            match m.pool_slot(&o, &a[1])? { Some(p) => Ok(Value::Ref(p)), None => trap("this handle is stale: its value was removed from the pool") }
        },
        ("Pool", "remove") => |m, _, a| {
            let o = m.object(&a[0])?;
            let Some(slot) = m.pool_slot(&o, &a[1])? else { return Ok(Value::option(None)) };
            let (Object::Pool(p), Value::Parts(h)) = (&*o, m.heap.look(&a[1])?) else { return shape() };
            let Value::Int(i) = h[0] else { return shape() };
            let mut p = p.borrow_mut();
            p.slots[i as usize].0 += 1;
            p.slots[i as usize].1 = None;
            p.free.push(i as usize);
            p.len -= 1;
            Ok(Value::option(Some(m.heap.remove(&slot)?)))
        },

        // ---- Regions, cells and pointers
        ("Region", "new" | "over") => |m, _, _| Ok(object(Object::Region(m.new_region()))),
        ("RegionCell" | "Atomic" | "Volatile", "new") => |m, _, a| Ok(object(Object::Cell(m.heap.put(a[0].clone())))),
        ("RegionCell" | "Atomic" | "Volatile", "get" | "load" | "read") => |m, _, a| {
            let o = m.object(&a[0])?;
            let Object::Cell(p) = &*o else { return shape() };
            Ok(m.heap.get(p)?.clone())
        },
        ("RegionCell" | "Atomic" | "Volatile", "set" | "store" | "write" | "swap") => |m, n, a| {
            let o = m.object(&a[0])?;
            let Object::Cell(p) = &*o else { return shape() };
            let old = m.heap.set(p, a[1].clone())?;
            Ok(if n.name.ends_with("swap") { old } else { Value::Unit })
        },
        ("Atomic", "fetch_add" | "fetch_sub") => |m, n, a| {
            let o = m.object(&a[0])?;
            let Object::Cell(p) = &*o else { return shape() };
            let (old, by) = (m.int(m.heap.get(p)?)?, m.int(&a[1])?);
            let new = if n.name.ends_with("add") { old.wrapping_add(by) } else { old.wrapping_sub(by) };
            let new = wrapped(m, n.params[1], new)?;
            m.heap.set(p, new)?;
            Ok(Value::Int(old))
        },
        ("Atomic", "compare_exchange") => |m, n, a| {
            let o = m.object(&a[0])?;
            let Object::Cell(p) = &*o else { return shape() };
            let old = m.heap.get(p)?.clone();
            if !m.equal(&old, &a[1], n.params[1])? { return Ok(Value::fail(old)); }
            m.heap.set(p, a[2].clone())?;
            Ok(old)
        },
        ("pointer", "read") => |m, _, a| {
            let p = m.memory_cell(&a[0])?;
            match m.heap.get(&p)? { Value::Gone => trap("nothing was written to this memory"), v => Ok(v.clone()) }
        },
        ("pointer", "write") => |m, _, a| { let p = m.memory_cell(&a[0])?; m.heap.set(&p, a[1].clone())?; Ok(Value::Unit) },
        ("pointer", "offset") => |m, n, a| {
            let by = m.int(&a[1])? as i64;
            let TyKind::RawPtr(_, t) = *m.kind(n.params[0]) else { return shape() };
            let size = m.layout(t).0 as i64;
            match m.heap.look(&a[0])?.clone() {
                Value::Raw(p, at) => Ok(Value::Raw(p, at + by * size)),
                v if by == 0 => Ok(v),
                _ => trap("moving a pointer to a variable isn't possible in the interpreter"),
            }
        },
        ("pointer", "cast") => |m, _, a| Ok(m.heap.look(&a[0])?.clone()),
        ("pointer", "is_null") => |m, _, a| Ok(Value::Bool(matches!(m.heap.look(&a[0])?, Value::Null))),
        ("pointer", "address") => |m, _, a| Ok(Value::Int(match m.heap.look(&a[0])? {
            Value::Null => 0,
            Value::Ptr(p) => (p.slot as i128 + 1) << 32,
            Value::Raw(p, at) => ((p.slot as i128 + 1) << 32) + *at as i128,
            _ => return shape(),
        })),
        ("std.os.posix", "mmap") => |m, _, _| Ok(Value::Raw(m.heap.put(Value::Memory(Vec::new())), 0)),
        ("std.os.posix", "munmap") => |m, _, a| match m.heap.look(&a[0])?.clone() {
            Value::Raw(p, _) => { m.heap.remove(&p)?; Ok(Value::Unit) }
            _ => shape(),
        },

        // Only native code can open files that this could wait for.
        ("std.os.posix", "wait_readable") => |m, _, a| {
            let wait = match &a[1] {
                Value::Int(n) => Value::Int(*n * 1_000_000),
                end => end.clone(),
            };
            match sleep_until(m, vec![wait]) {
                Ok(_) => Ok(Value::Bool(false)),
                Err(Stop::Block(w, mut end)) => Err(Stop::Block(w, vec![a[0].clone(), end.remove(0)])),
                Err(e) => Err(e),
            }
        },

        // ---- Vectors
        ("simd", "zero") => |m, n, _| { let (_, k) = lanes(m, n.result)?; Ok(Value::List(vec![Value::Float(0.0); k])) },
        ("simd", "splat") => |m, n, a| { let (_, k) = lanes(m, n.result)?; Ok(Value::List(vec![a[0].clone(); k])) },
        ("simd", "load") => |m, n, a| {
            let ((_, k), all) = (lanes(m, n.result)?, m.elements(&a[0])?);
            if all.len() < k { return trap(format!("a vector needs {k} elements, but there are only {}", all.len())); }
            m.owned(Value::List(all[..k].to_vec()))
        },
        ("simd", "store") => |m, _, a| {
            let (all, (p, s, n)) = (m.elements(&a[0])?, m.sequence(&a[1])?);
            if n < all.len() { return trap(format!("there is no room for {} elements in {n}", all.len())); }
            for (i, v) in all.into_iter().enumerate() { let v = m.owned(v)?; m.heap.set(&p.part(s + i), v)?; }
            Ok(Value::Unit)
        },
        ("simd", "mul_add") => |m, n, a| {
            let (e, _) = lanes(m, n.params[0])?;
            let (x, y, z) = (m.elements(&a[0])?, m.elements(&a[1])?, m.elements(&a[2])?);
            let mut out = Vec::new();
            for i in 0..x.len() {
                let v = m.float(&x[i])?.mul_add(m.float(&y[i])?, m.float(&z[i])?);
                out.push(Value::Float(m.round(v, e)));
            }
            Ok(Value::List(out))
        },
        ("simd", "reduce_add") => |m, n, a| { let (all, (e, _)) = (m.elements(&a[0])?, lanes(m, n.params[0])?); m.sum(all, e) },
        ("mask", "select") => |m, _, a| {
            let (mask, on, off) = (m.elements(&a[0])?, m.elements(&a[1])?, m.elements(&a[2])?);
            let mut out = Vec::new();
            for i in 0..mask.len() { out.push(if m.truth(&mask[i])? { on[i].clone() } else { off[i].clone() }); }
            m.owned(Value::List(out))
        },
        ("mask", "any" | "all") => |m, n, a| {
            let mut on = 0;
            let all = m.elements(&a[0])?;
            for v in &all { on += m.truth(v)? as usize; }
            Ok(Value::Bool(if n.name.ends_with("any") { on > 0 } else { on == all.len() }))
        },

        // ---- Tasks
        ("Mutex" | "RwLock", "new") => |m, n, a| Ok(object(Object::Lock(m.heap.put(a[0].clone()), n.params[0], Cell::new(false)))),
        ("Mutex", "with") | ("RwLock", "read" | "write") => |m, _, a| locked(m, a),
        ("Channel", "bounded" | "unbounded") => |m, _, a| {
            let capacity = match a.first() { Some(c) => m.size(c)?.max(1), None => usize::MAX };
            let c = new_channel(m, capacity);
            Ok(Value::tuple([object(Object::Sender(c.clone())), object(Object::Receiver(c))]))
        },
        ("Sender", "send") => |m, n, a| {
            let o = m.object(&a[0])?;
            let Object::Sender(c) = &*o else { return shape() };
            if c.closed.get() {
                m.destroy(a[1].clone(), n.params[1])?;
                return Ok(Value::fail(Value::case(0)));
            }
            if c.items.borrow().len() >= c.capacity { return Err(Stop::Block(Wait::Room(c.clone()), a)); }
            c.items.borrow_mut().push_back(a[1].clone());
            Ok(Value::Unit)
        },
        ("Sender", "close") => |m, _, a| {
            let o = m.object(&a[0])?;
            let Object::Sender(c) = &*o else { return shape() };
            c.closed.set(true);
            Ok(Value::Unit)
        },
        ("Receiver", "recv" | "try_recv") => |m, n, a| {
            let o = m.object(&a[0])?;
            let Object::Receiver(c) = &*o else { return shape() };
            let v = c.items.borrow_mut().pop_front();
            if v.is_none() && !c.closed.get() && !n.name.contains("try") { return Err(Stop::Block(Wait::Item(c.clone()), a)); }
            Ok(Value::option(v))
        },
        ("SpscRing", "new") => |m, n, _| {
            let capacity = m.std_args(n.result, "SpscRing").map(|a| a[1]);
            let capacity = capacity.and_then(|t| if let TyKind::ConstInt(n) = m.kind(t) { Some(*n as usize) } else { None });
            let c = new_channel(m, capacity.unwrap_or(1));
            c.ends.set(1);
            Ok(object(Object::Receiver(c)))
        },
        ("SpscRing", "push_or_drop") => |m, n, a| {
            let o = m.object(&a[0])?;
            let Object::Receiver(c) = &*o else { return shape() };
            if c.items.borrow().len() < c.capacity {
                c.items.borrow_mut().push_back(a[1].clone());
            } else {
                m.destroy(a[1].clone(), n.params[1])?;
            }
            Ok(Value::Unit)
        },
        ("SpscRing", "pop") => |m, _, a| {
            let o = m.object(&a[0])?;
            let Object::Receiver(c) = &*o else { return shape() };
            Ok(Value::option(c.items.borrow_mut().pop_front()))
        },
        ("SpscRing", "is_empty") => |m, _, a| {
            let o = m.object(&a[0])?;
            let Object::Receiver(c) = &*o else { return shape() };
            Ok(Value::Bool(c.items.borrow().is_empty()))
        },
        ("Task", "join") => |m, _, a| {
            let o = m.object(&a[0])?;
            let Object::Task(t) = &*o else { return shape() };
            if !t.done.get() { return Err(Stop::Block(Wait::Tasks(vec![t.clone()]), a)); }
            match t.value.borrow_mut().take() { Some(v) => Ok(v), None => trap("this task was cancelled, so it has no result") }
        },
        ("Task", "cancel") => |m, _, a| {
            let o = m.object(&a[0])?;
            let Object::Task(t) = &*o else { return shape() };
            if !t.done.get() { t.cancelled.set(true); }
            Ok(Value::Unit)
        },
        // There is only one thread here, so a job is a task.
        ("std.thread", "run") => |m, _, a| {
            let job = m.spawn(&a[1], None)?;
            if let Value::Object(o) = &job && let Object::Task(t) = &**o { t.job.set(true); t.thread.set(t.id); }
            Ok(job)
        },
        // A task that is cancelled stops by itself.
        ("std.thread", "stopped") => |_, _, _| Ok(Value::Bool(false)),
        ("Job", "take") => |m, _, a| {
            let o = m.object(&a[0])?;
            let Object::Task(t) = &*o else { return shape() };
            let v = t.value.borrow_mut().take();
            Ok(Value::option(v))
        },
        ("Job", "join") => |m, _, a| {
            let o = m.object(&a[0])?;
            let Object::Task(t) = &*o else { return shape() };
            if !t.done.get() { return Err(Stop::Block(Wait::Tasks(vec![t.clone()]), a)); }
            match t.value.borrow_mut().take() {
                Some(v) => Ok(v),
                None => trap("this job was cancelled or its result was taken, so there is nothing to join"),
            }
        },
        ("Job", "cancel") => |m, _, a| {
            let o = m.object(&a[0])?;
            let Object::Task(t) = &*o else { return shape() };
            if !t.done.get() { t.cancelled.set(true); }
            Ok(Value::Unit)
        },
        ("std.task", "join_all") => |m, _, a| {
            let mut tasks = Vec::new();
            for v in m.elements(&a[0])? {
                let o = m.object(&v)?;
                let Object::Task(t) = &*o else { return shape() };
                tasks.push(t.clone());
            }
            let failed = tasks.iter().any(|t| t.failed());
            if tasks.iter().any(|t| !t.done.get()) {
                if !failed { return Err(Stop::Block(Wait::Settled(tasks), a)); }
                // The first error stops the others.
                for t in tasks.iter().filter(|t| !t.done.get()) { t.cancelled.set(true); }
                return Err(Stop::Block(Wait::Tasks(tasks), a));
            }
            let (mut all, mut error) = (Vec::new(), None);
            for t in tasks {
                let TyKind::Fallible(ty, e) = *m.kind(t.ty) else { return shape() };
                match t.value.borrow_mut().take() {
                    Some(Value::Fail(v)) if error.is_some() => m.destroy(*v, e)?,
                    Some(v @ Value::Fail(_)) => error = Some(v),
                    Some(v) if failed => m.destroy(v, ty)?,
                    Some(v) => all.push(v),
                    None if failed => {}
                    None => return trap("one of these tasks was cancelled, so it has no result"),
                }
            }
            if let Some(e) = error { return Ok(e); }
            Ok(Value::List(all))
        },
        ("ThreadPerCore" | "WorkStealing", "run") => |_, _, a| Err(Stop::Call(a[1].clone(), Vec::new(), After::Nothing)),
        ("Local", "run") => |_, _, a| Err(Stop::Call(a[0].clone(), Vec::new(), After::Nothing)),

        // ---- Time
        ("Duration", "as_millis") => |m, _, a| Ok(Value::Int(m.int(&a[0])? / 1_000_000)),
        ("Duration", "as_secs_f64") => |m, _, a| Ok(Value::Float(m.int(&a[0])? as f64 / 1e9)),
        ("Instant", "now") => |m, _, _| Ok(Value::Int(m.started.elapsed().as_nanos() as i128)),
        ("Instant", "elapsed") => |m, _, a| Ok(Value::Int(m.started.elapsed().as_nanos() as i128 - m.int(&a[0])?)),
        ("std.time", "sleep") => |m, _, a| sleep_until(m, a),
        ("std.time", "with_timeout") => |m, n, a| {
            let TyKind::Fn(_, r) = *m.kind(n.params[1]) else { return shape() };
            let TyKind::Fallible(_, e) = *m.kind(r) else { return shape() };
            let end = Instant::now() + Duration::from_nanos(m.int(&a[0])?.max(0) as u64);
            Err(Stop::Call(a[1].clone(), Vec::new(), After::Limit(end, e)))
        },

        // ---- Files
        ("File", "open") => |m, _, a| {
            let Value::Variant(mode, _) = *m.heap.look(&a[1])? else { return shape() };
            let mut o = std::fs::OpenOptions::new();
            match mode {
                0 => o.read(true),
                1 => o.write(true).create(true).truncate(true),
                2 => o.append(true).create(true),
                _ => o.read(true).write(true),
            };
            Ok(o.open(m.string(&a[0])?).map_or_else(|e| io_error(&e), |f| object(Object::File(RefCell::new(f)))))
        },
        ("File", "create") => |m, _, a| {
            Ok(std::fs::File::create(m.string(&a[0])?).map_or_else(|e| io_error(&e), |f| object(Object::File(RefCell::new(f)))))
        },
        ("std.fs", "read") => |m, _, a| {
            Ok(std::fs::read(m.string(&a[0])?).map_or_else(|e| io_error(&e), |b| Value::List(b.into_iter().map(|b| Value::Int(b as i128)).collect())))
        },
        ("std.fs", "read_text") => |m, _, a| Ok(std::fs::read_to_string(m.string(&a[0])?).map_or_else(|e| io_error(&e), |s| Value::text(&s))),
        ("std.fs", "write") => |m, _, a| { let b = m.bytes(&a[1])?; or_error(std::fs::write(m.string(&a[0])?, b)) },
        ("std.fs", "write_atomic") => |m, _, a| {
            let (path, b) = (m.string(&a[0])?, m.bytes(&a[1])?);
            let part = format!("{path}.{}.part", std::process::id());
            or_error(std::fs::write(&part, b).and_then(|_| std::fs::rename(&part, path)))
        },
        ("std.fs", "remove") => |m, _, a| or_error(std::fs::remove_file(m.string(&a[0])?)),
        ("std.fs", "exists") => |m, _, a| Ok(Value::Bool(std::path::Path::new(&m.string(&a[0])?).exists())),
        ("BufReader" | "BufWriter", "new") => |m, n, a| Ok(object(Object::Buffered(m.heap.put(a[0].clone()), n.params[0], RefCell::default(), n.name.starts_with("BufWriter")))),
        ("BufReader", "lines") => |_, _, a| Ok(generator(Generator::Lines(a[0].clone(), None))),
        ("BufWriter", "write_fmt") => |m, _, a| {
            let (o, b) = (m.object(&a[0])?, m.bytes(&a[1])?);
            let Object::Buffered(p, t, buffer, _) = &*o else { return shape() };
            buffer.borrow_mut().extend(b);
            if buffer.borrow().len() > 1 << 16 { return flush_buffer(m, p, *t, buffer); }
            Ok(Value::Unit)
        },

        // ---- Network. A socket never blocks; its task tries again later.
        ("SocketAddr", "parse") => |m, _, a| {
            let addr = m.string(&a[0])?.parse::<std::net::SocketAddr>();
            Ok(addr.map_or(Value::fail(Value::case(4)), |a| Value::text(&a.to_string())))
        },
        ("TcpStream", "connect") => |m, _, a| {
            let job = match a.get(1) {
                Some(job) => m.object(job)?,
                None => {
                    let Ok(addr) = m.string(&a[0])?.parse::<std::net::SocketAddr>() else { return shape() };
                    Rc::new(Object::Connecting(RefCell::new(Some(std::thread::spawn(move || std::net::TcpStream::connect(addr))))))
                }
            };
            let Object::Connecting(thread) = &*job else { return shape() };
            if !thread.borrow().as_ref().is_some_and(|t| t.is_finished()) {
                return Err(Stop::Block(Wait::Retry, vec![a[0].clone(), Value::Object(job.clone())]));
            }
            let Some(Ok(result)) = thread.borrow_mut().take().map(|t| t.join()) else { return shape() };
            Ok(match result.and_then(ready_socket) {
                Ok(s) => object(Object::Stream(RefCell::new(s))),
                Err(e) => net_error(&e),
            })
        },
        ("TcpStream", "read") => |m, _, a| {
            let o = m.object(&a[0])?;
            let Object::Stream(s) = &*o else { return shape() };
            let (p, start, n) = m.sequence(&a[1])?;
            let mut chunk = vec![0; n];
            let got = s.borrow_mut().read(&mut chunk);
            match got {
                Ok(k) => {
                    for (i, b) in chunk[..k].iter().enumerate() { m.heap.set(&p.part(start + i), Value::Int(*b as i128))?; }
                    Ok(Value::Int(k as i128))
                }
                Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => Err(Stop::Block(Wait::Retry, a)),
                Err(e) => Ok(net_error(&e)),
            }
        },
        ("TcpStream", "write" | "write_all" | "write_vectored") => |m, n, a| {
            // What is left to write is in the last argument after a retry.
            let bytes = match a.get(2) {
                Some(Value::Text(rest)) => rest.clone(),
                _ if n.name.ends_with("vectored") => {
                    let mut all = Vec::new();
                    for part in m.elements(&a[1])? { all.extend(m.bytes(&part)?); }
                    all
                }
                _ => m.bytes(&a[1])?,
            };
            let o = m.object(&a[0])?;
            let Object::Stream(s) = &*o else { return shape() };
            let mut done = 0;
            while done < bytes.len() {
                let wrote = s.borrow_mut().write(&bytes[done..]);
                match wrote {
                    Ok(k) if n.name.ends_with(".write") => return Ok(Value::Int(k as i128)),
                    Ok(k) => done += k,
                    Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                        let rest = Value::Text(bytes[done..].to_vec());
                        return Err(Stop::Block(Wait::Retry, vec![a[0].clone(), a[1].clone(), rest]));
                    }
                    Err(e) => return Ok(net_error(&e)),
                }
            }
            Ok(if n.name.ends_with(".write") { Value::Int(0) } else { Value::Unit })
        },
        ("TcpStream", "shutdown") => |m, _, a| {
            let o = m.object(&a[0])?;
            let (Object::Stream(s), Value::Variant(half, _)) = (&*o, m.heap.look(&a[1])?) else { return shape() };
            let half = [std::net::Shutdown::Read, std::net::Shutdown::Write, std::net::Shutdown::Both][*half as usize];
            Ok(s.borrow().shutdown(half).map_or_else(|e| net_error(&e), |_| Value::Unit))
        },
        ("TcpListener", "bind") => |m, _, a| {
            Ok(match std::net::TcpListener::bind(m.string(&a[0])?).and_then(|l| l.set_nonblocking(true).map(|_| l)) {
                Ok(l) => object(Object::Listener(l)),
                Err(e) => net_error(&e),
            })
        },
        ("TcpListener", "accept") => |m, _, a| {
            let o = m.object(&a[0])?;
            let Object::Listener(l) = &*o else { return shape() };
            match l.accept().and_then(|(s, _)| ready_socket(s)) {
                Ok(s) => Ok(object(Object::Stream(RefCell::new(s)))),
                Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => Err(Stop::Block(Wait::Retry, a)),
                Err(e) => Ok(net_error(&e)),
            }
        },
        _ => return None,
    })
}
