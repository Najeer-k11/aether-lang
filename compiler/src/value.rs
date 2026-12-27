//! Values and memory of the interpreter.
//!
//! Every variable and every heap value lives in a slot. A pointer names a
//! slot, its generation, and a path to a part of the value. When a slot is
//! freed its generation changes, so a pointer that outlived its data is
//! noticed instead of followed.

use std::cell::{Cell, RefCell};
use std::collections::{HashMap, VecDeque};
use std::rc::Rc;

use crate::facts::TypeArgs;
use crate::interp::Inst;
use crate::types::*;

#[derive(Clone, Debug, PartialEq)]
pub enum Path {
    Root,
    One(u32),
    Two(u32, u32),
    More(Rc<[u32]>),
}

#[derive(Clone, Debug, PartialEq)]
pub struct Ptr {
    pub slot: u32,
    pub generation: u32,
    pub path: Path,
}

impl Ptr {
    /// A pointer to part `i` of what this one points to
    pub fn part(&self, i: usize) -> Ptr {
        let i = i as u32;
        let path = match &self.path {
            Path::Root => Path::One(i),
            Path::One(a) => Path::Two(*a, i),
            Path::Two(a, b) => Path::More(Rc::new([*a, *b, i])),
            Path::More(p) => Path::More(p.iter().copied().chain([i]).collect()),
        };
        Ptr { slot: self.slot, generation: self.generation, path }
    }
}

#[derive(Clone, Debug)]
pub enum Value {
    /// Not there: never set, or moved away
    Gone,
    Unit,
    Int(i128),
    Float(f64),
    Bool(bool),
    Char(char),
    /// A view. It stands for the value that it points to.
    Ref(Ptr),
    /// `^T` or a raw pointer: a value of its own
    Ptr(Ptr),
    Null,
    /// A raw pointer into memory without a type, with a distance in bytes
    Raw(Ptr, i64),
    /// `[T]` or `str`: the sequence, the first element and the length
    Slice(Ptr, usize, usize),
    /// A record, tuple, or range
    Parts(Box<[Value]>),
    Variant(u32, Box<[Value]>),
    /// An array, `Vec` or SIMD vector
    List(Vec<Value>),
    /// The bytes of a `String`, `FixedString` or `Format`
    Text(Vec<u8>),
    Own(Ptr),
    /// A pointer or view, with the type behind `any`
    Any(Ty, Box<Value>),
    /// A fallible value that failed. One that didn't is just the value.
    Fail(Box<Value>),
    /// A member of an error set, with its type
    Member(Ty, Box<Value>),
    Fn(Rc<Function>),
    Object(Rc<Object>),
    /// Memory without a type: the values written so far, by position
    Memory(Vec<(i64, Value)>),
}

pub enum Function {
    /// A named function
    Item(crate::types::FnId, TypeArgs),
    Closure {
        inst: Rc<Inst>,
        /// Variables of the closure, and what they stand for
        captures: Vec<(u32, Value)>,
        /// Slots that belong to the closure
        owned: Vec<(Ptr, Ty)>,
        ambient: u32,
        regions: Vec<(u32, u32)>,
    },
}

impl std::fmt::Debug for Function {
    fn fmt(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
        write!(f, "function")
    }
}

/// Values of library types that have an identity
pub enum Object {
    Generator(RefCell<Generator>),
    Map(RefCell<Table>),
    Pool(RefCell<Pool>),
    /// `RegionCell`, `Atomic`, `Volatile`
    Cell(Ptr),
    /// The value, its type, and whether it is in use
    Lock(Ptr, Ty, Cell<bool>),
    Sender(Rc<Channel>),
    Receiver(Rc<Channel>),
    Task(Rc<TaskResult>),
    File(RefCell<std::fs::File>),
    Listener(std::net::TcpListener),
    Stream(RefCell<std::net::TcpStream>),
    /// A connection that another thread is setting up
    Connecting(RefCell<Option<std::thread::JoinHandle<std::io::Result<std::net::TcpStream>>>>),
    /// A `BufReader` or `BufWriter`: the inner value, its type, a buffer
    Buffered(Ptr, Ty, RefCell<Vec<u8>>, bool),
    Region(u32),
}

impl std::fmt::Debug for Object {
    fn fmt(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
        write!(f, "object")
    }
}

pub enum Generator {
    Range(i128, i128),
    /// Items that are there already, and their type if they need cleaning up
    Items(VecDeque<Value>, Option<Ty>),
    /// Views of the elements of a sequence from the first position on, or
    /// copies of them
    Elements(Ptr, usize, usize, bool),
    /// With the type of the items that go in, here and below
    Map(Rc<Object>, Value, Ty),
    Filter(Rc<Object>, Value, Ty),
    Enumerate(Rc<Object>, i128),
    Take(Rc<Object>, usize),
    Skip(Rc<Object>, usize, Ty),
    StepBy(Rc<Object>, usize, bool, Ty),
    Zip(Rc<Object>, Rc<Object>),
    /// Lines of a reader, with the slot that the current line is in
    Lines(Value, Option<Ptr>),
    Done,
}

#[derive(Default)]
pub struct Table {
    pub index: HashMap<Vec<u8>, usize>,
    /// Keys and values in the order in which they were added
    pub entries: Vec<Option<(Ptr, Ptr)>>,
}

#[derive(Default)]
pub struct Pool {
    /// Generation and value
    pub slots: Vec<(u32, Option<Ptr>)>,
    pub free: Vec<usize>,
    pub len: usize,
}

pub struct Channel {
    pub items: RefCell<VecDeque<Value>>,
    pub capacity: usize,
    pub closed: Cell<bool>,
    /// How many of its two ends are still there
    pub ends: Cell<u8>,
}

pub struct TaskResult {
    pub id: usize,
    pub value: RefCell<Option<Value>>,
    pub done: Cell<bool>,
    pub cancelled: Cell<bool>,
    /// Whether `thread.run` started it. Then nobody has to care about errors.
    pub job: Cell<bool>,
    /// The job that it belongs to, or 0
    pub thread: Cell<usize>,
    /// The type of the value
    pub ty: Ty,
}

impl TaskResult {
    /// Whether it ended with an error that nobody has seen yet
    pub fn failed(&self) -> bool {
        matches!(&*self.value.borrow(), Some(Value::Fail(_)))
    }
}

struct Slot {
    generation: u32,
    value: Value,
}

/// What went wrong with a pointer. The ownership checker rules these out in
/// code without `trust`.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Fault {
    /// The data was freed.
    Freed,
    /// The value was moved away or never set.
    Gone,
    /// The path doesn't fit the value.
    Shape,
}

pub struct Heap {
    slots: Vec<Slot>,
    /// Free runs of slots, by length
    free: Vec<Vec<u32>>,
    /// Text consists of bytes, so its elements are views of these.
    bytes: Vec<Value>,
}

impl Default for Heap {
    fn default() -> Self {
        Heap { slots: Vec::new(), free: Vec::new(), bytes: (0..256).map(Value::Int).collect() }
    }
}

impl Heap {
    /// Slots next to each other, without values
    pub fn reserve(&mut self, count: usize) -> u32 {
        if let Some(first) = self.free.get_mut(count).and_then(Vec::pop) {
            return first;
        }
        let first = self.slots.len();
        self.slots.extend((0..count).map(|_| Slot { generation: 0, value: Value::Gone }));
        first as u32
    }

    pub fn release(&mut self, first: u32, count: usize) {
        for s in &mut self.slots[first as usize..first as usize + count] {
            s.generation = s.generation.wrapping_add(1);
            s.value = Value::Gone;
        }
        if self.free.len() <= count {
            self.free.resize_with(count + 1, Vec::new);
        }
        self.free[count].push(first);
    }

    pub fn put(&mut self, v: Value) -> Ptr {
        let slot = self.reserve(1);
        self.slots[slot as usize].value = v;
        self.root(slot)
    }

    /// Frees a slot and returns what was in it.
    pub fn remove(&mut self, p: &Ptr) -> Result<Value, Fault> {
        self.check(p)?;
        let v = std::mem::replace(&mut self.slots[p.slot as usize].value, Value::Gone);
        self.release(p.slot, 1);
        Ok(v)
    }

    pub fn root(&self, slot: u32) -> Ptr {
        Ptr { slot, generation: self.slots[slot as usize].generation, path: Path::Root }
    }

    pub fn slot(&self, slot: u32) -> &Value {
        &self.slots[slot as usize].value
    }

    pub fn slot_mut(&mut self, slot: u32) -> &mut Value {
        &mut self.slots[slot as usize].value
    }

    /// Ends the life of a variable: views of it become invalid.
    pub fn end(&mut self, slot: u32) -> Value {
        let s = &mut self.slots[slot as usize];
        s.generation = s.generation.wrapping_add(1);
        std::mem::replace(&mut s.value, Value::Gone)
    }

    fn check(&self, p: &Ptr) -> Result<(), Fault> {
        if self.slots[p.slot as usize].generation == p.generation { Ok(()) } else { Err(Fault::Freed) }
    }

    pub fn get(&self, p: &Ptr) -> Result<&Value, Fault> {
        self.check(p)?;
        let mut v = &self.slots[p.slot as usize].value;
        let mut step = |i: u32| -> Result<(), Fault> {
            let i = i as usize;
            v = match v {
                Value::Parts(vs) | Value::Variant(_, vs) => vs.get(i),
                Value::List(vs) => vs.get(i),
                Value::Text(bytes) => bytes.get(i).map(|b| &self.bytes[*b as usize]),
                Value::Fail(inner) | Value::Member(_, inner) => Some(&**inner),
                Value::Memory(parts) => parts.get(i).map(|p| &p.1),
                Value::Gone => return Err(Fault::Gone),
                _ => None,
            }
            .ok_or(Fault::Shape)?;
            Ok(())
        };
        match &p.path {
            Path::Root => {}
            Path::One(a) => step(*a)?,
            Path::Two(a, b) => {
                step(*a)?;
                step(*b)?;
            }
            Path::More(path) => path.iter().try_for_each(|i| step(*i))?,
        }
        Ok(v)
    }

    fn walk<'a>(mut v: &'a mut Value, path: &[u32]) -> Result<&'a mut Value, Fault> {
        for i in path {
            let i = *i as usize;
            v = match v {
                Value::Parts(vs) | Value::Variant(_, vs) => vs.get_mut(i),
                Value::List(vs) => vs.get_mut(i),
                Value::Fail(inner) | Value::Member(_, inner) => Some(&mut **inner),
                Value::Memory(parts) => parts.get_mut(i).map(|p| &mut p.1),
                Value::Gone => return Err(Fault::Gone),
                _ => None,
            }
            .ok_or(Fault::Shape)?;
        }
        Ok(v)
    }

    /// The value itself, to change it in place. Not for bytes of text.
    pub fn get_mut(&mut self, p: &Ptr) -> Result<&mut Value, Fault> {
        self.check(p)?;
        let v = &mut self.slots[p.slot as usize].value;
        match &p.path {
            Path::Root => Ok(v),
            Path::One(a) => Self::walk(v, &[*a]),
            Path::Two(a, b) => Self::walk(v, &[*a, *b]),
            Path::More(path) => Self::walk(v, path),
        }
    }

    /// Stores a value and returns the old one.
    pub fn set(&mut self, p: &Ptr, new: Value) -> Result<Value, Fault> {
        if let Some((base, last)) = Self::parent(p)
            && let Value::Text(bytes) = self.get_mut(&base)?
        {
            let Value::Int(b) = new else { return Err(Fault::Shape) };
            let old = std::mem::replace(bytes.get_mut(last).ok_or(Fault::Shape)?, b as u8);
            return Ok(Value::Int(old as i128));
        }
        Ok(std::mem::replace(self.get_mut(p)?, new))
    }

    fn parent(p: &Ptr) -> Option<(Ptr, usize)> {
        let (path, last) = match &p.path {
            Path::Root => return None,
            Path::One(a) => (Path::Root, *a),
            Path::Two(a, b) => (Path::One(*a), *b),
            Path::More(path) => {
                let (last, rest) = path.split_last()?;
                (if let [a, b] = rest { Path::Two(*a, *b) } else { Path::More(rest.into()) }, *last)
            }
        };
        Some((Ptr { slot: p.slot, generation: p.generation, path }, last as usize))
    }

    /// Follows views to the value that they stand for.
    pub fn follow(&self, p: &Ptr) -> Result<Ptr, Fault> {
        let mut p = p.clone();
        while let Value::Ref(q) = self.get(&p)? {
            p = q.clone();
        }
        Ok(p)
    }

    /// The value that `v` stands for.
    pub fn look<'a>(&'a self, v: &'a Value) -> Result<&'a Value, Fault> {
        let mut v = v;
        while let Value::Ref(p) = v {
            v = self.get(p)?;
        }
        if matches!(v, Value::Gone) { Err(Fault::Gone) } else { Ok(v) }
    }
}

impl Value {
    pub fn option(v: Option<Value>) -> Value {
        match v {
            Some(v) => Value::Variant(1, Box::new([v])),
            None => Value::Variant(0, Box::new([])),
        }
    }

    pub fn tuple(parts: impl IntoIterator<Item = Value>) -> Value {
        Value::Parts(parts.into_iter().collect())
    }

    pub fn case(tag: u32) -> Value {
        Value::Variant(tag, Box::new([]))
    }

    pub fn text(s: &str) -> Value {
        Value::Text(s.as_bytes().to_vec())
    }

    pub fn fail(v: Value) -> Value {
        Value::Fail(Box::new(v))
    }

    /// Whether a view is somewhere inside.
    pub fn has_view(&self) -> bool {
        match self {
            Value::Ref(_) => true,
            Value::Parts(vs) | Value::Variant(_, vs) => vs.iter().any(Value::has_view),
            Value::List(vs) => vs.iter().any(Value::has_view),
            Value::Fail(v) | Value::Member(_, v) => v.has_view(),
            _ => false,
        }
    }

    /// Whether dropping the value has no effect.
    pub fn is_simple(&self) -> bool {
        use Value::*;
        matches!(self, Gone | Unit | Int(_) | Float(_) | Bool(_) | Char(_) | Ref(_) | Ptr(_) | Null | Raw(..) | Slice(..) | Text(_))
    }
}
