//! The mid-level representation of a body: a graph of basic blocks whose
//! statements say exactly what is read, borrowed, moved and dropped.
//!
//! The ownership checker reads only operands, loans and scopes. `Op`, `How`,
//! `Run` and `Test` say what happens when the program runs.

use std::collections::{BTreeSet, HashMap};
use std::fmt::Write;
use std::rc::Rc;

use crate::ast::{BinaryOp, Span, UnaryOp};
use crate::exhaust::Pat;
use crate::facts::{Callee, Global, Key, Pointer, Proj, TypeArgs};
use crate::types::*;

pub type Local = u32;
pub type BlockId = usize;
pub type LoanId = u32;

/// The local that holds the result of a body
pub const RETURN: Local = 0;

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct Place {
    pub local: Local,
    pub proj: Vec<Proj>,
}

impl Place {
    pub fn of(local: Local) -> Place {
        Place { local, proj: Vec::new() }
    }

    /// Whether the way leads through something that only points at the data.
    pub fn through_pointer(&self) -> bool {
        self.proj.iter().any(|p| matches!(p, Proj::Deref(Pointer::View | Pointer::Raw)))
    }

    /// Whether both places can share memory.
    pub fn overlaps(&self, other: &Place) -> bool {
        self.local == other.local
            && self.proj.iter().zip(&other.proj).all(|(a, b)| match (a, b) {
                (Proj::Index(Key::Const(x)), Proj::Index(Key::Const(y))) => x == y,
                (Proj::Index(_), Proj::Index(_)) => true,
                (Proj::Deref(_), Proj::Deref(_)) => true,
                // Two variants never exist at once, but the tag is shared.
                _ => a == b,
            })
    }
}

/// How a value refers to data that it doesn't own.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum View {
    Shared,
    Edit,
}

/// What a value may point into.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum Origin {
    Loan(LoanId),
    /// The memory of a parameter or captured variable itself
    Storage(u32),
    /// Whatever a parameter or captured variable points into
    Content(u32),
    Region(u32),
    /// The region that the caller allocates in
    Ambient,
    Heap,
}

impl Origin {
    pub fn is_region(self) -> bool {
        matches!(self, Origin::Region(_) | Origin::Ambient | Origin::Heap)
    }
}

/// What callers must know about a function.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Summary {
    /// The result is a view of data that someone else owns.
    pub view: bool,
    pub from: BTreeSet<Origin>,
    /// What ends up inside an `edit` parameter
    pub flows: BTreeSet<(Origin, u32)>,
    /// Number of parameters; captured variables are counted after them
    pub params: u32,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LocalKind {
    Var,
    Temp,
    /// Memory that belongs to the caller, or for a closure, to the
    /// surrounding function
    Borrowed(u32),
    /// A `move` parameter
    Moved(u32),
    /// What the tasks of a `scope` use
    Tasks,
}

#[derive(Clone, Debug)]
pub struct LocalDecl {
    pub name: Option<Rc<str>>,
    pub ty: Ty,
    pub view: Option<View>,
    pub kind: LocalKind,
    pub mutable: bool,
    pub span: Span,
    /// An `out` parameter, which starts without a value
    pub out: bool,
    /// A slice whose elements may be changed
    pub writes: bool,
}

#[derive(Clone, Debug)]
pub struct Loan {
    pub place: Place,
    pub edit: bool,
    pub span: Span,
    /// Data that lives in a region object
    pub region: bool,
}

#[derive(Clone, Debug)]
pub enum Operand {
    Const,
    Copy(Place),
    Move(Place),
}

impl Operand {
    pub fn place(&self) -> Option<&Place> {
        match self {
            Operand::Const => None,
            Operand::Copy(p) | Operand::Move(p) => Some(p),
        }
    }
}

#[derive(Clone, Debug)]
pub struct CallArg {
    pub local: Local,
    /// The loan made for this argument
    pub loan: Option<LoanId>,
    /// The variable that the argument lets the callee change
    pub target: Option<Local>,
}

#[derive(Clone, Debug)]
pub enum Rvalue {
    /// Built from these values, and allocated in `region` if there is one
    Make { from: Vec<Operand>, region: Option<Origin>, op: Op },
    Borrow { place: Place, edit: bool, loan: Option<LoanId>, how: How },
    /// `copies`: a view of a parameter is really a copy of it, because its
    /// type turned out to be trivial.
    Call { args: Vec<CallArg>, summary: Rc<Summary>, region: Origin, copies: bool, info: Rc<CallInfo> },
}

/// Which function a call runs, and with which types
#[derive(Clone, Debug)]
pub struct CallInfo {
    pub callee: Callee,
    pub types: TypeArgs,
    pub params: Vec<Ty>,
    pub result: Ty,
    /// `x?.f()`: nothing happens if `x` is `None`.
    pub optional: bool,
}

#[derive(Clone, Debug)]
pub enum Lit {
    Unit,
    Int(u128),
    /// A number with `-` before it, such as `-128i8`, whose `128` alone
    /// doesn't fit
    Neg(u128),
    Float(f64),
    Bool(bool),
    Char(char),
    Str(Rc<str>),
    Bytes(Rc<[u8]>),
    Null,
}

#[derive(Clone, Debug)]
pub enum Piece {
    Text(Rc<str>),
    /// The next operand, with its type and what is written after `:`
    Value(Ty, Rc<str>),
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Pack {
    Tuple,
    List,
    Record(TypeId),
    Variant(TypeId, u32),
}

/// How a value is computed from the operands.
#[derive(Clone, Debug)]
pub enum Op {
    /// Nothing happens: the statement only tells the checker something.
    Skip,
    /// The operand itself, converted from one type to another
    Use { from: Ty, to: Ty },
    Lit(Lit),
    /// `copy x`
    Copy(Ty),
    /// `^x`
    Alloc,
    Format(Rc<[Piece]>),
    Binary { op: BinaryOp, left: Ty, right: Ty, ty: Ty },
    Unary { op: UnaryOp, place: Place, ty: Ty },
    /// `x += y`: the assigned place is the left operand.
    Compound { op: BinaryOp, right: Place, types: (Ty, Ty) },
    Range { start: Option<Place>, end: Option<Place>, inclusive: bool },
    /// What an optional or fallible value contains
    Payload { option: bool },
    /// For each operand, its field and types. One without a field is the
    /// `..base` that the fields left out come from.
    Pack { pack: Pack, parts: Rc<[(Option<usize>, Ty, Ty)]>, count: usize },
    /// `[x; n]`
    Repeat(Ty),
    Convert { from: Ty, to: Ty },
    /// `x?.field`
    OptField(Proj),
    /// `2.s`: a number of these nanoseconds
    Duration(Place, u64),
    Global(Global),
    Closure(Rc<ClosureCode>),
    Spawn { closure: Local, tasks: Option<Local> },
    /// The default of this parameter
    Default(FnId, u32),
    /// The next item of a generator
    Next(Local),
}

#[derive(Clone, Copy, Debug)]
pub enum How {
    /// A view of a value of this type
    Plain(Ty),
    OptField(Proj),
    /// The next item of a stream
    Next,
    Skip,
}

pub struct ClosureCode {
    pub body: Body,
    pub captures: Vec<Capture>,
    pub result: Ty,
    /// It is what a task does.
    pub spawn: bool,
}

impl std::fmt::Debug for ClosureCode {
    fn fmt(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
        write!(f, "{:?}", self.captures)
    }
}

#[derive(Clone, Debug)]
pub struct Capture {
    pub outer: Local,
    pub inner: Local,
    pub how: CaptureHow,
}

#[derive(Clone, Debug, PartialEq)]
pub enum CaptureHow {
    /// The variable itself is used.
    Share,
    /// A copy of the trivial value or view
    Copy,
    /// These parts are taken over; the others are shared.
    Take(Vec<Vec<Proj>>),
}

/// What only happens when the program runs
#[derive(Clone, Debug)]
pub enum Run {
    Set(Local, bool),
    /// Keeps the value of an index expression.
    Load { to: Local, from: Place },
    /// Finds the element that a `subscript` gives.
    Subscript { to: Local, base: Place, args: Vec<Place>, info: Rc<CallInfo> },
    /// Starts to count through a range of type `ty`.
    Count { state: Local, range: Place, ty: Ty },
    /// Starts before the first element.
    Start { index: Local },
    /// The error of a fallible value, or this value itself, is the result.
    Fail { value: Local, from: Ty, to: Ty },
    EnterRegion { id: u32, object: Option<Local> },
    /// Hands out the result, or this place.
    Yield(Option<Place>),
    /// An error leaves this `scope`, so its tasks have to stop.
    Cancel(Local),
}

/// What decides between the two blocks that follow
#[derive(Clone, Debug)]
pub enum Test {
    Bool(Place),
    Match { place: Place, pat: Rc<Pat>, ty: Ty },
    /// The value is an error or `None`.
    Failed { value: Local, option: bool },
    /// Moves on to the next number and stores it.
    Number { state: Local, item: Local },
    /// Moves on to the next element.
    Element { sequence: Place, index: Local },
    /// The generator had another item.
    Has(Local),
    /// One block for each alternative
    Choice { place: Place, pats: Rc<[Pat]>, ty: Ty },
    Unsupported(&'static str, Span),
}

#[derive(Clone, Debug)]
pub enum StmtKind {
    Assign(Place, Rvalue),
    Read(Place),
    /// What `from` points into may now also be reached from `to`.
    Flow { from: Vec<Local>, origins: Vec<Origin>, to: Local },
    /// The value leaves the function's control, so it can't hold views.
    MustOwn(Local, &'static str),
    /// The value goes to another task.
    Send(Local),
    /// The end of a variable's scope
    Dead(Local),
    RegionEnd(u32),
    Run(Run),
}

#[derive(Clone, Debug)]
pub struct Stmt {
    pub kind: StmtKind,
    pub span: Span,
}

#[derive(Clone, Debug, Default)]
pub struct Block {
    pub stmts: Vec<Stmt>,
    pub next: Vec<BlockId>,
    pub test: Option<Test>,
    /// Leaves the body
    pub returns: bool,
}

/// A `par for`: which blocks and variables belong to one iteration.
#[derive(Clone, Debug)]
pub struct Parallel {
    pub blocks: std::ops::Range<BlockId>,
    pub first_inner: Local,
    pub index: Vec<Local>,
}

#[derive(Default)]
pub struct Body {
    pub locals: Vec<LocalDecl>,
    pub blocks: Vec<Block>,
    pub loans: Vec<Loan>,
    pub parallel: Vec<Parallel>,
    /// Places as the program writes them
    pub names: HashMap<Place, String>,
    pub params: u32,
    pub regions: Vec<Rc<str>>,
    pub closure: bool,
    pub subscript: bool,
}

impl Body {
    pub fn describe(&self, p: &Place) -> String {
        for n in (0..=p.proj.len()).rev() {
            let part = Place { local: p.local, proj: p.proj[..n].to_vec() };
            if let Some(name) = self.names.get(&part) {
                return format!("`{name}`");
            }
        }
        match &self.locals[p.local as usize].name {
            Some(n) => format!("`{n}`"),
            None => "this value".into(),
        }
    }

    pub fn dump(&self) -> String {
        let mut out = String::new();
        let place = |p: &Place| {
            let mut s = format!("_{}", p.local);
            for step in &p.proj {
                let _ = match step {
                    Proj::Field(i) => write!(s, ".{i}"),
                    Proj::Len => write!(s, ".len"),
                    Proj::Variant(v, i) => write!(s, ".{v}#{i}"),
                    Proj::Member(i) => write!(s, ".error{i}"),
                    Proj::Index(Key::Const(k)) => write!(s, "[{k}]"),
                    Proj::Index(Key::Var(v)) => write!(s, "[_{v}]"),
                    Proj::Index(Key::At(l)) => write!(s, "[_{l}?]"),
                    Proj::Index(Key::Back(n)) => write!(s, "[len - {n}]"),
                    Proj::Index(Key::Rest(a, b)) => write!(s, "[{a}..len - {b}]"),
                    Proj::Deref(Pointer::Own) => write!(s, ".own"),
                    Proj::Deref(_) => write!(s, ".*"),
                };
            }
            s
        };
        let operand = |o: &Operand| match o {
            Operand::Const => "const".to_string(),
            Operand::Copy(p) => place(p),
            Operand::Move(p) => format!("move {}", place(p)),
        };
        for (i, l) in self.locals.iter().enumerate() {
            let name = l.name.as_deref().unwrap_or("");
            let _ = writeln!(out, "  _{i} {name} {:?} {:?}", l.kind, l.view);
        }
        for (i, b) in self.blocks.iter().enumerate() {
            let test = b.test.as_ref().map(|t| format!(" if {t:?}")).unwrap_or_default();
            let _ = writeln!(out, "  b{i} -> {:?}{}{test}", b.next, if b.returns { " return" } else { "" });
            for s in &b.stmts {
                let _ = match &s.kind {
                    StmtKind::Assign(p, Rvalue::Make { from, region, op }) => {
                        let from: Vec<String> = from.iter().map(operand).collect();
                        let region = region.map(|r| format!(" at {r:?}")).unwrap_or_default();
                        writeln!(out, "    {} = {op:?} ({}){region}", place(p), from.join(", "))
                    }
                    StmtKind::Assign(p, Rvalue::Borrow { place: q, edit, loan, .. }) => {
                        let loan = loan.map(|l| format!(" loan {l}")).unwrap_or_default();
                        writeln!(out, "    {} = {} {}{loan}", place(p), if *edit { "edit" } else { "view" }, place(q))
                    }
                    StmtKind::Assign(p, Rvalue::Call { args, summary, .. }) => {
                        let args: Vec<String> = args.iter().map(|a| format!("_{}", a.local)).collect();
                        writeln!(out, "    {} = call({}) from {:?} view {}", place(p), args.join(", "), summary.from, summary.view)
                    }
                    other => writeln!(out, "    {other:?}"),
                };
            }
        }
        out
    }
}
