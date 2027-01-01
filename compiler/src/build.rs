//! Builds the MIR of a body from its syntax tree and the type checker's facts.

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::rc::Rc;

use crate::ast::{self, Stmt, *};
use crate::exhaust::Pat;
use crate::facts::*;
use crate::infer::Infer;
use crate::mir::{self, Block, Body, *};
use crate::program::*;
use crate::syntax::{Diagnostic, Note};
use crate::types::*;

/// What is needed while a function and the closures inside it are checked.
pub struct Cx<'p> {
    pub i: Infer<'p>,
    pub facts: Rc<Facts>,
    pub summaries: &'p HashMap<FnId, Rc<Summary>>,
    pub used: BTreeSet<FnId>,
    pub errors: Vec<Diagnostic>,
    pub regions: Vec<Rc<str>>,
    memo: HashMap<(Ty, u8), bool>,
}

impl<'p> Cx<'p> {
    pub fn new(p: &'p mut Program, env: Env, facts: Rc<Facts>, summaries: &'p HashMap<FnId, Rc<Summary>>) -> Self {
        Cx {
            i: Infer::new(p, env),
            facts,
            summaries,
            used: BTreeSet::new(),
            errors: Vec::new(),
            regions: Vec::new(),
            memo: HashMap::new(),
        }
    }

    pub fn error(&mut self, span: Span, message: impl Into<String>, help: Option<&str>, notes: Vec<(Span, String)>) {
        let notes = notes.into_iter().map(|(s, message)| Note { start: s.start, end: s.end, message }).collect();
        let d = Diagnostic {
            start: span.start,
            end: span.end,
            message: message.into(),
            help: help.map(str::to_string),
            notes,
        };
        // One mistake is often visible on several paths.
        if !self.errors.iter().any(|e| e.start == d.start) {
            self.errors.push(d);
        }
    }

    fn remember(&mut self, t: Ty, what: u8, f: impl FnOnce(&mut Self) -> bool) -> bool {
        if let Some(b) = self.memo.get(&(t, what)) {
            return *b;
        }
        // The answer for a type that contains itself.
        self.memo.insert((t, what), false);
        let b = f(self);
        self.memo.insert((t, what), b);
        b
    }

    pub fn trivial(&mut self, t: Ty) -> bool {
        self.remember(t, 0, |c| match c.i.kind(t) {
            TyKind::Fallible(a, b) => c.trivial(a) && c.trivial(b),
            TyKind::ErrorSet(ts) => ts.iter().all(|t| c.trivial(*t)),
            TyKind::Fn(..) => true,
            _ => c.i.is_trivial(t),
        })
    }

    fn std_name(&mut self, id: TypeId) -> Option<Rc<str>> {
        let info = self.i.p.adt(id);
        self.i.p.module(info.env.module).interface.then(|| info.name.clone())
    }

    /// Whether a value of this type can contain a view without being one
    /// itself. Heap containers can't: nothing would check how long they live.
    pub fn can_view(&mut self, t: Ty) -> bool {
        self.remember(t, 1, |c| match c.i.kind(t) {
            TyKind::Str | TyKind::Slice(_) | TyKind::Fn(..) | TyKind::RegionPtr(_) => true,
            TyKind::Param(_) | TyKind::Proj(..) | TyKind::Any(..) => true,
            TyKind::Tuple(ts) | TyKind::ErrorSet(ts) => ts.iter().any(|t| c.can_view(*t)),
            TyKind::Array(e, _) => c.can_view(e),
            TyKind::Fallible(a, b) => c.can_view(a) || c.can_view(b),
            TyKind::Adt(id, args) => {
                if c.i.p.adt(id).decl.view {
                    return true;
                }
                match c.std_name(id).as_deref() {
                    Some("Region") => true, // it may use the caller's memory
                    None | Some("Option" | "Range" | "Task" | "RegionCell") => args.iter().any(|t| c.can_view(*t)),
                    Some(_) => false,
                }
            }
            _ => false,
        })
    }

    /// Whether a view is written somewhere in the type.
    pub fn mentions_view(&mut self, t: Ty) -> bool {
        self.remember(t, 2, |c| match c.i.kind(t) {
            TyKind::Str | TyKind::Slice(_) | TyKind::Fn(..) => true,
            TyKind::Tuple(ts) | TyKind::ErrorSet(ts) => ts.iter().any(|t| c.mentions_view(*t)),
            TyKind::Array(e, _) => c.mentions_view(e),
            TyKind::Fallible(a, b) => c.mentions_view(a) || c.mentions_view(b),
            TyKind::Adt(id, args) => c.i.p.adt(id).decl.view || args.iter().any(|t| c.mentions_view(*t)),
            _ => false,
        })
    }

    /// Whether a function can be stored somewhere in the value, or in what
    /// it leads to.
    pub fn can_store_function(&mut self, t: Ty, seen: &mut Vec<Ty>) -> bool {
        if seen.contains(&t) {
            return false;
        }
        seen.push(t);
        match self.i.kind(t) {
            TyKind::Fn(..) | TyKind::Param(_) | TyKind::Proj(..) | TyKind::Any(..) => true,
            TyKind::Tuple(ts) | TyKind::ErrorSet(ts) => ts.iter().any(|t| self.can_store_function(*t, seen)),
            TyKind::Array(e, _) | TyKind::Slice(e) | TyKind::RegionPtr(e) | TyKind::RawPtr(_, e) => {
                self.can_store_function(e, seen)
            }
            TyKind::Fallible(a, b) => self.can_store_function(a, seen) || self.can_store_function(b, seen),
            TyKind::Adt(id, args) => match self.std_name(id).as_deref() {
                Some("String" | "Vec" | "Map" | "Set" | "Pool" | "Own" | "Option" | "Range" | "RegionCell") => {
                    args.iter().any(|t| self.can_store_function(*t, seen))
                }
                // A generator, for example, keeps the closures it works with.
                Some(_) => true,
                None => self.fields_of(t).into_iter().any(|t| self.can_store_function(t, seen)),
            },
            _ => false,
        }
    }

    fn fields_of(&mut self, t: Ty) -> Vec<Ty> {
        let TyKind::Adt(id, args) = self.i.kind(t) else { return Vec::new() };
        let map = self.i.p.adt(id).env.params.iter().copied().zip(args.iter().copied()).collect();
        let types: Vec<Ty> = match self.i.p.shape(id) {
            Shape::Record(fs) => fs.iter().map(|f| f.ty).collect(),
            Shape::Variants(vs) => vs.iter().flat_map(|v| v.fields.iter().map(|f| f.ty)).collect(),
            Shape::Alias(t) | Shape::Distinct(t) => vec![t],
            _ => Vec::new(),
        };
        types.into_iter().map(|t| self.i.p.types.subst(t, &map)).collect()
    }

    /// Whether the type can own memory from a region or point into one.
    pub fn can_allocate(&mut self, t: Ty) -> bool {
        self.remember(t, 3, |c| match c.i.kind(t) {
            TyKind::Str | TyKind::Slice(_) | TyKind::Fn(..) | TyKind::RegionPtr(_) => true,
            TyKind::Param(_) | TyKind::Proj(..) | TyKind::Any(..) => true,
            TyKind::Tuple(ts) | TyKind::ErrorSet(ts) => ts.iter().any(|t| c.can_allocate(*t)),
            TyKind::Array(e, _) => c.can_allocate(e),
            TyKind::Fallible(a, b) => c.can_allocate(a) || c.can_allocate(b),
            TyKind::Adt(id, args) => {
                if c.i.p.adt(id).decl.view {
                    return true;
                }
                match c.std_name(id).as_deref() {
                    Some("String" | "Vec" | "Map" | "Set" | "Pool" | "Own" | "BufReader" | "BufWriter") => true,
                    Some(_) => args.iter().any(|t| c.can_allocate(*t)),
                    None => c.fields_of(t).into_iter().any(|t| c.can_allocate(t)),
                }
            }
            _ => false,
        })
    }

    /// Whether it only looks at data that owns no memory, such as text. Then a
    /// value that can't hold views keeps nothing of it.
    pub fn only_looks(&mut self, t: Ty) -> bool {
        match self.i.kind(t) {
            TyKind::Str => true,
            TyKind::Slice(e) => !self.can_allocate(e),
            _ => false,
        }
    }

    /// Whether dropping the value can touch the memory it refers to.
    pub fn drops(&mut self, t: Ty) -> bool {
        if self.trivial(t) || self.is_generator(t) {
            return false;
        }
        self.i.is_std(t, "Format").is_none() && self.i.is_std(t, "Task").is_none()
    }

    pub fn is_generator(&mut self, t: Ty) -> bool {
        self.i.is_std(t, "Generator").is_some() || self.i.is_std(t, "Stream").is_some()
    }

    fn is_pointer(&mut self, t: Ty) -> bool {
        matches!(self.i.kind(t), TyKind::Str | TyKind::Slice(_))
            || self.i.is_std(t, "Format").is_some()
            || matches!(self.i.kind(t), TyKind::RegionPtr(_))
            || self.is_generator(t)
    }

    /// The first type inside that must stay on its task.
    fn not_sendable(&mut self, t: Ty, seen: &mut Vec<Ty>) -> Option<Ty> {
        if seen.contains(&t) {
            return None;
        }
        seen.push(t);
        match self.i.kind(t) {
            TyKind::RegionPtr(_) | TyKind::RawPtr(..) => Some(t),
            TyKind::Tuple(ts) => ts.iter().find_map(|t| self.not_sendable(*t, seen)),
            TyKind::Array(e, _) | TyKind::Slice(e) => self.not_sendable(e, seen),
            TyKind::Fallible(a, _) => self.not_sendable(a, seen),
            TyKind::Adt(_, args) => {
                if self.i.is_std(t, "RegionCell").is_some() {
                    return Some(t);
                }
                if let Some(found) = args.iter().find_map(|t| self.not_sendable(*t, seen)) {
                    return Some(found);
                }
                // Library types answer for their own pointers.
                let TyKind::Adt(id, _) = self.i.kind(t) else { return None };
                if self.std_name(id).is_some() {
                    return None;
                }
                self.fields_of(t).into_iter().find_map(|t| self.not_sendable(t, seen))
            }
            _ => None,
        }
    }

    /// The first type inside that a rule for threads is about
    pub(crate) fn stays_here(&mut self, t: Ty, rule: Rule, seen: &mut Vec<Ty>) -> Option<Ty> {
        if seen.contains(&t) {
            return None;
        }
        seen.push(t);
        let parts = match self.i.kind(t) {
            // Nobody knows what is in these.
            TyKind::Fn(..) | TyKind::Any(..) | TyKind::Param(_) | TyKind::Proj(..) => return (rule != Rule::Shares).then_some(t),
            TyKind::RegionPtr(_) | TyKind::RawPtr(..) => return (rule == Rule::Crosses).then_some(t),
            TyKind::Tuple(ts) | TyKind::ErrorSet(ts) => ts.to_vec(),
            TyKind::Array(e, _) | TyKind::Slice(e) => vec![e],
            TyKind::Fallible(a, b) => vec![a, b],
            TyKind::Adt(id, args) => {
                if rule != Rule::HasFunction && self.of_thread(id) {
                    return Some(t);
                }
                // What is in these goes from one thread to another.
                if rule == Rule::Shares && self.hands_over(id) {
                    let mut seen = Vec::new();
                    return args.iter().find_map(|t| self.stays_here(*t, Rule::Crosses, &mut seen));
                }
                if let Some(found) = args.iter().find_map(|t| self.stays_here(*t, rule, seen)) {
                    return Some(found);
                }
                if self.std_name(id).is_some() {
                    return None;
                }
                self.fields_of(t)
            }
            _ => return None,
        };
        parts.into_iter().find_map(|t| self.stays_here(t, rule, seen))
    }

    /// Types of the library that belong to the thread they were made on
    fn of_thread(&self, id: TypeId) -> bool {
        let info = self.i.p.adt(id);
        let module = self.i.p.module(info.env.module);
        if !module.interface {
            return &*info.name == "Image" && &*module.path == "std.ui";
        }
        #[rustfmt::skip]
        let found = matches!(&*info.name, "Task" | "Job" | "Generator" | "Stream" | "Region" | "RegionCell");
        found
    }

    /// Types through which threads that share a value can hand something over
    fn hands_over(&mut self, id: TypeId) -> bool {
        matches!(self.std_name(id).as_deref(), Some("Sender" | "Receiver" | "Mutex" | "RwLock" | "SpscRing"))
    }
}

/// What a type is looked at for: whether it may go to another thread, whether
/// several may look at it, or whether it holds a function
#[derive(Clone, Copy, PartialEq)]
pub(crate) enum Rule {
    Crosses,
    Shares,
    HasFunction,
}

#[derive(Clone, Copy, PartialEq)]
enum Mode {
    /// Only to look at: a place gives a view
    Look,
    /// For a `let`: a whole variable moves, a part of one gives a view
    Bind,
    /// The value is taken over if it can be
    Own,
}

enum End {
    Plain,
    Region(u32),
    Tasks(Local),
}

struct Scope {
    names: Vec<(Rc<str>, Local)>,
    locals: Vec<Local>,
    end: End,
}

struct Loop {
    label: Option<Rc<str>>,
    depth: usize,
    breaks: BlockId,
    continues: BlockId,
    value: Option<Join>,
}

/// Where several branches put their result.
struct Join {
    into: Local,
    depth: usize,
    end: BlockId,
    /// Branches that give a value of their own: statement and source
    owned: Vec<(BlockId, usize, Local, Span)>,
    view: Option<View>,
    /// So far, only values without parts, such as `None`
    empty: bool,
}

#[derive(Clone)]
struct Closure {
    summary: Rc<Summary>,
    /// The captured variables, in the function that made the closure
    captures: Vec<Local>,
    /// It stores a view of an argument in a captured variable.
    keeps_view: bool,
    span: Span,
}

impl Closure {
    /// Whether its result or a parameter may lead to captured data after a call.
    fn gives_away(&self) -> bool {
        let params = self.summary.params;
        let captured = |o: &Origin| match o {
            Origin::Storage(i) | Origin::Content(i) => *i >= params,
            Origin::Loan(_) | Origin::Region(_) => true,
            Origin::Ambient | Origin::Heap => false,
        };
        self.summary.from.iter().any(captured) || self.summary.flows.iter().any(|(o, to)| *to < params && captured(o))
    }
}

struct Frame {
    body: Body,
    cur: BlockId,
    scopes: Vec<Scope>,
    loops: Vec<Loop>,
    /// Variable of the surrounding frame, and its stand-in here
    captures: Vec<(Local, Local)>,
    closures: HashMap<Local, Closure>,
    empty: HashSet<Local>,
    /// Stand for a `static var`. They look like views, but own what is inside.
    statics: HashSet<Local>,
    region: Origin,
    result: Ty,
    /// The type of its errors
    fails: Ty,
    returns: Vec<(BlockId, usize, Local, Span)>,
    returns_view: bool,
    spawn: bool,
}

struct Matched {
    place: Place,
    /// Its parts may be moved out.
    owned: bool,
}

/// An argument between its evaluation and the call
enum Pending {
    Ready(Local),
    Borrow { place: Place, edit: bool, ty: Ty, from: Ty, by_ref: bool, span: Span },
}

pub struct Builder<'a, 'p> {
    pub cx: &'a mut Cx<'p>,
    frames: Vec<Frame>,
    /// Names of a `static var` stand for the memory itself, not its value.
    writing: bool,
}

/// A part of a new value
struct Part {
    value: Local,
    /// None for `..base`
    slot: Option<usize>,
    ty: Ty,
    span: Span,
}

fn no_items() -> Op {
    Op::Pack { pack: Pack::List, parts: Rc::new([]), count: 0 }
}

const TASKS: &str = "<tasks>";

impl<'a, 'p> Builder<'a, 'p> {
    pub fn new(cx: &'a mut Cx<'p>) -> Self {
        Builder { cx, frames: Vec::new(), writing: false }
    }

    // ---- Functions --------------------------------------------------------

    pub fn function(mut self, sig: &FnSig, decl: &FnDecl, result: Ty, fails: Ty, end: Span) -> Body {
        let count = sig.self_convention.is_some() as u32 + sig.params.len() as u32;
        self.open_frame(count, result, fails, end, Origin::Ambient, false);
        self.f().body.subscript = decl.subscript;
        let mut index = 0;
        if let (Some(convention), Some(ty)) = (sig.self_convention, self.cx.i.env.self_ty) {
            let convention = if decl.subscript { Convention::Edit } else { convention };
            self.parameter(index, "self".into(), convention, ty, decl.name.span);
            index += 1;
        }
        let spans = decl.params.iter().filter(|p| p.ty.is_some()).map(|p| p.name.span);
        for (p, span) in sig.params.iter().zip(spans) {
            self.parameter(index, p.name.clone(), p.convention, p.ty, span);
            index += 1;
        }
        match &decl.body {
            Some(ast::Body::Block(b)) if result == Ty::UNIT || decl.subscript => {
                self.block(b, Mode::Own, None);
            }
            Some(ast::Body::Block(b)) => {
                let v = self.block(b, Mode::Own, Some(result));
                self.set_return(v, tail_span(b));
            }
            Some(ast::Body::Expr(e)) => {
                let v = self.value_as(e, result, Mode::Own);
                self.set_return(v, e.span);
            }
            None => {}
        }
        self.close_frame(Span { start: end.end.saturating_sub(1), end: end.end }).body
    }

    pub fn initializer(mut self, value: &Expr) -> Body {
        let ty = self.ty(value);
        self.open_frame(0, ty, Ty::NEVER, value.span, Origin::Heap, false);
        let v = self.value(value, Mode::Own);
        self.set_return(v, value.span);
        self.close_frame(value.span).body
    }

    fn open_frame(&mut self, params: u32, result: Ty, fails: Ty, span: Span, region: Origin, spawn: bool) {
        let mut body = Body { params, ..Body::default() };
        body.locals.push(LocalDecl {
            name: None,
            ty: result,
            view: None,
            kind: LocalKind::Temp,
            mutable: true,
            span,
            out: false,
            writes: false,
        });
        body.blocks.push(Block::default());
        self.frames.push(Frame {
            body,
            cur: 0,
            scopes: vec![Scope { names: Vec::new(), locals: Vec::new(), end: End::Plain }],
            loops: Vec::new(),
            captures: Vec::new(),
            closures: HashMap::new(),
            empty: HashSet::new(),
            statics: HashSet::new(),
            region,
            result,
            fails,
            returns: Vec::new(),
            returns_view: false,
            spawn,
        });
    }

    fn close_frame(&mut self, end: Span) -> Frame {
        self.leave(0, end);
        let cur = self.f().cur;
        self.f().body.blocks[cur].returns = true;
        let mut frame = self.frames.pop().unwrap();
        if frame.returns_view {
            frame.body.locals[RETURN as usize].view = Some(View::Shared);
            for (.., local, span) in std::mem::take(&mut frame.returns) {
                let l = &frame.body.locals[local as usize];
                let own = l.view.is_none() && !frame.empty.contains(&local);
                if own && !self.cx.trivial(l.ty) {
                    self.cx.error(
                        span,
                        "this result is a new value, but elsewhere the function returns a view",
                        Some("write `copy` where it returns a part of something else"),
                        Vec::new(),
                    );
                }
            }
        }
        frame
    }

    fn parameter(&mut self, index: u32, name: Rc<str>, convention: Convention, ty: Ty, span: Span) -> Local {
        let kind = if convention == Convention::Move { LocalKind::Moved(index) } else { LocalKind::Borrowed(index) };
        let local = self.declare(Some(name.clone()), ty, kind, convention != Convention::Read, span);
        self.decl(local).out = convention == Convention::Out;
        self.decl(local).writes = matches!(convention, Convention::Edit | Convention::Out);
        self.f().scopes.last_mut().unwrap().names.push((name, local));
        local
    }

    // ---- Small helpers ----------------------------------------------------

    fn f(&mut self) -> &mut Frame {
        self.frames.last_mut().unwrap()
    }

    fn ty(&self, e: &Expr) -> Ty {
        self.cx.facts.types.get(&e.id).copied().unwrap_or(Ty::ERROR)
    }

    fn decl(&mut self, l: Local) -> &mut LocalDecl {
        &mut self.f().body.locals[l as usize]
    }

    fn declare_at(
        &mut self,
        depth: usize,
        name: Option<Rc<str>>,
        ty: Ty,
        kind: LocalKind,
        mutable: bool,
        span: Span,
    ) -> Local {
        let f = self.f();
        let local = f.body.locals.len() as Local;
        f.body.locals.push(LocalDecl { name, ty, view: None, kind, mutable, span, out: false, writes: false });
        f.scopes[depth].locals.push(local);
        local
    }

    fn declare(&mut self, name: Option<Rc<str>>, ty: Ty, kind: LocalKind, mutable: bool, span: Span) -> Local {
        let depth = self.f().scopes.len() - 1;
        self.declare_at(depth, name, ty, kind, mutable, span)
    }

    fn temp(&mut self, ty: Ty, span: Span) -> Local {
        self.declare(None, ty, LocalKind::Temp, false, span)
    }

    fn emit(&mut self, kind: StmtKind, span: Span) -> (BlockId, usize) {
        let f = self.f();
        let block = &mut f.body.blocks[f.cur];
        block.stmts.push(mir::Stmt { kind, span });
        (f.cur, block.stmts.len() - 1)
    }

    fn make(&mut self, ty: Ty, from: Vec<Operand>, region: Option<Origin>, op: Op, span: Span) -> Local {
        let t = self.temp(ty, span);
        self.emit(StmtKind::Assign(Place::of(t), Rvalue::Make { from, region, op }), span);
        t
    }

    fn constant(&mut self, ty: Ty, span: Span) -> Local {
        self.make(ty, Vec::new(), None, Op::Lit(Lit::Unit), span)
    }

    fn run(&mut self, r: Run, span: Span) {
        self.emit(StmtKind::Run(r), span);
    }

    fn loan(&mut self, place: Place, edit: bool, span: Span) -> Option<LoanId> {
        if place.proj.contains(&Proj::Deref(Pointer::Raw)) {
            return None; // `trust` vouches for it
        }
        let loans = &mut self.f().body.loans;
        loans.push(Loan { place, edit, span, region: false });
        Some(loans.len() as LoanId - 1)
    }

    /// A view of type `ty` of a value of type `from`
    fn borrow(&mut self, place: Place, edit: bool, ty: Ty, from: Ty, span: Span) -> (Local, Option<LoanId>) {
        self.borrow_how(place, edit, ty, How::Plain(from), span)
    }

    fn borrow_how(&mut self, place: Place, edit: bool, ty: Ty, how: How, span: Span) -> (Local, Option<LoanId>) {
        if edit {
            self.must_be_writable(&place, span);
        }
        let t = self.temp(ty, span);
        self.decl(t).view = Some(if edit { View::Edit } else { View::Shared });
        let loan = self.loan(place.clone(), edit, span);
        self.emit(StmtKind::Assign(Place::of(t), Rvalue::Borrow { place, edit, loan, how }), span);
        (t, loan)
    }

    /// Views are for reading, unless they were made with `edit`.
    fn must_be_writable(&mut self, p: &Place, span: Span) {
        let Some(at) = p.proj.iter().position(|s| *s == Proj::Deref(Pointer::View)) else { return };
        let more = p.proj[at + 1..].contains(&Proj::Deref(Pointer::View));
        let d = self.decl(p.local);
        if at == 0 && !more && (d.view == Some(View::Edit) || d.view.is_none() && d.writes) {
            return;
        }
        let name = self.f().body.describe(p);
        self.cx.error(
            span,
            format!("{name} is reached through a view that is only for reading"),
            Some("change the data through its owner, or pass it on with `edit`"),
            Vec::new(),
        );
    }

    fn block_id(&mut self) -> BlockId {
        let blocks = &mut self.f().body.blocks;
        blocks.push(Block::default());
        blocks.len() - 1
    }

    fn goto(&mut self, to: BlockId) {
        let f = self.f();
        f.body.blocks[f.cur].next.push(to);
    }

    /// Continues in a new block that follows the current one.
    fn next_block(&mut self) -> BlockId {
        let b = self.block_id();
        self.goto(b);
        self.f().cur = b;
        b
    }

    /// After `return` and the like: code that can't be reached.
    fn unreachable(&mut self) {
        let b = self.block_id();
        self.f().cur = b;
    }

    fn push_scope(&mut self, end: End) {
        self.f().scopes.push(Scope { names: Vec::new(), locals: Vec::new(), end });
    }

    fn pop_scope(&mut self, span: Span) {
        let depth = self.f().scopes.len() - 1;
        self.leave(depth, span);
        self.f().scopes.pop();
    }

    /// An error is about to leave the function.
    fn cancel_scopes(&mut self, span: Span) {
        for i in (0..self.f().scopes.len()).rev() {
            if let End::Tasks(t) = self.f().scopes[i].end {
                self.run(Run::Cancel(t), span);
            }
        }
    }

    /// Emits what happens when control leaves all scopes from `depth` on.
    fn leave(&mut self, depth: usize, span: Span) {
        for i in (depth..self.f().scopes.len()).rev() {
            let scope = &self.f().scopes[i];
            let locals = scope.locals.clone();
            let (mut tasks, mut region) = (None, None);
            match scope.end {
                End::Tasks(t) => tasks = Some(t),
                End::Region(r) => region = Some(r),
                End::Plain => {}
            }
            if let Some(t) = tasks {
                self.emit(StmtKind::Read(Place::of(t)), span);
            }
            for l in locals.into_iter().rev() {
                if !matches!(self.decl(l).kind, LocalKind::Borrowed(_)) {
                    self.emit(StmtKind::Dead(l), span);
                }
            }
            if let Some(r) = region {
                self.emit(StmtKind::RegionEnd(r), span);
            }
        }
    }

    fn is_empty(&mut self, l: Local) -> bool {
        self.f().empty.contains(&l)
    }

    /// Hands the value of a temporary over to another local.
    fn give(&mut self, from: Local, to: Local, span: Span) -> (BlockId, usize) {
        let view = self.decl(from).view;
        let ty = self.decl(from).ty;
        self.decl(to).view = view;
        if self.is_empty(from) {
            self.f().empty.insert(to);
        }
        if let Some(c) = self.f().closures.get(&from).cloned() {
            self.f().closures.insert(to, c);
        }
        let copy = view.is_some() || self.cx.trivial(ty);
        let from = self.operand(from, copy);
        let op = Op::Use { from: ty, to: self.decl(to).ty };
        self.emit(StmtKind::Assign(Place::of(to), Rvalue::Make { from: vec![from], region: None, op }), span)
    }

    fn operand(&mut self, l: Local, copy: bool) -> Operand {
        if copy { Operand::Copy(Place::of(l)) } else { Operand::Move(Place::of(l)) }
    }

    /// The whole of a temporary as an operand
    fn whole(&mut self, l: Local) -> Operand {
        let (view, ty) = (self.decl(l).view, self.decl(l).ty);
        let copy = view.is_some() || self.cx.trivial(ty);
        self.operand(l, copy)
    }

    // ---- Names and places -------------------------------------------------

    fn find(&self, frame: usize, name: &str) -> Option<Local> {
        self.frames[frame].scopes.iter().rev().flat_map(|s| s.names.iter().rev()).find(|(n, _)| **n == *name).map(|n| n.1)
    }

    /// The variable `name` in the current frame. One of an outer function
    /// becomes a capture in every closure on the way.
    fn variable(&mut self, name: &str) -> Option<Local> {
        let frame = (0..self.frames.len()).rev().find(|i| self.find(*i, name).is_some())?;
        let mut local = self.find(frame, name).unwrap();
        for i in frame + 1..self.frames.len() {
            let decl = self.frames[i - 1].body.locals[local as usize].clone();
            let closure = self.frames[i - 1].closures.get(&local).cloned();
            let f = &mut self.frames[i];
            local = match f.captures.iter().find(|(outer, _)| *outer == local) {
                Some((_, inner)) => *inner,
                None => {
                    let inner = f.body.locals.len() as Local;
                    let index = f.body.params + f.captures.len() as u32;
                    f.body.locals.push(LocalDecl { kind: LocalKind::Borrowed(index), out: false, ..decl });
                    f.captures.push((local, inner));
                    if let Some(c) = closure {
                        // Its captures belong to the outer function.
                        f.closures.insert(inner, Closure { captures: Vec::new(), ..c });
                    }
                    inner
                }
            };
        }
        Some(local)
    }

    /// The memory that a local stands for: its own, or what it is a view of.
    fn place_of(&mut self, l: Local) -> Place {
        let ty = self.decl(l).ty;
        let pointer = self.decl(l).view.is_some() && !self.cx.is_generator(ty);
        let proj = if pointer { vec![Proj::Deref(Pointer::View)] } else { Vec::new() };
        Place { local: l, proj }
    }

    /// Follows the pointers in front of a value.
    fn through(&mut self, mut place: Place, ty: Ty) -> (Place, Ty) {
        let mut ty = ty;
        loop {
            let (to, pointer) = match self.cx.i.kind(ty) {
                TyKind::RegionPtr(to) => (to, Pointer::View),
                TyKind::RawPtr(_, to) => (to, Pointer::Raw),
                _ => match self.cx.i.is_std(ty, "Own") {
                    Some(a) => (a[0], Pointer::Own),
                    None => return (place, ty),
                },
            };
            place.proj.push(Proj::Deref(pointer));
            ty = to;
        }
    }

    fn is_global(&self, e: &Expr) -> bool {
        self.cx.facts.globals.contains(&e.id)
    }

    fn is_slicing(&self, e: &Expr) -> bool {
        let ExprKind::Index { args, .. } = &e.kind else { return false };
        !self.cx.facts.calls.contains_key(&e.id)
            && matches!(&args[..], [IndexArg::Expr(i)] if self.is_range(i))
    }

    fn is_range(&self, e: &Expr) -> bool {
        match self.cx.i.p.types.kind(self.ty(e)) {
            TyKind::Adt(id, _) => &*self.cx.i.p.adt(*id).name == "Range",
            _ => false,
        }
    }

    /// `2.s`, `n.ms`: how many nanoseconds one unit has
    fn duration(&self, e: &Expr) -> Option<u64> {
        let ExprKind::Field { base, name, .. } = &e.kind else { return None };
        if !matches!(self.cx.i.p.types.kind(self.ty(base)), TyKind::Int(_)) {
            return None;
        }
        match &*name.text {
            "s" => Some(1_000_000_000),
            "ms" => Some(1_000_000),
            "us" => Some(1_000),
            "ns" => Some(1),
            _ => None,
        }
    }

    fn is_place(&self, e: &Expr) -> bool {
        if self.is_global(e) || self.duration(e).is_some() {
            return false;
        }
        match &e.kind {
            ExprKind::Name(_) | ExprKind::Unary(UnaryOp::Deref, _) => true,
            ExprKind::Field { optional, .. } => !optional,
            ExprKind::Index { .. } => !self.is_slicing(e),
            _ => false,
        }
    }

    /// The place that an expression names. Parts of temporaries count too.
    fn place(&mut self, e: &Expr) -> Option<Place> {
        if !self.is_place(e) {
            return None;
        }
        let place = match &e.kind {
            ExprKind::Name(n) => {
                let l = self.variable(n)?;
                self.place_of(l)
            }
            ExprKind::Field { base, name, .. } => {
                let b = self.inspect(base);
                let (mut b, ty) = self.through(b, self.ty(base));
                b.proj.push(self.field_step(ty, &name.text)?);
                b
            }
            ExprKind::Index { base, args } => {
                let b = self.inspect(base);
                if self.is_table(base) {
                    self.decl(b.local).view = Some(View::Shared);
                }
                self.element_place(b, e, base, args)
            }
            ExprKind::Unary(_, a) => {
                let mut b = self.inspect(a);
                let pointer = match self.cx.i.kind(self.ty(a)) {
                    TyKind::RawPtr(..) => Pointer::Raw,
                    TyKind::RegionPtr(_) => Pointer::View,
                    _ => Pointer::Own,
                };
                b.proj.push(Proj::Deref(pointer));
                b
            }
            _ => return None,
        };
        if let Some(text) = text_of(e) {
            self.f().body.names.entry(place.clone()).or_insert(text);
        }
        Some(place)
    }

    fn element_place(&mut self, b: Place, e: &Expr, base: &Expr, args: &[IndexArg]) -> Place {
        let (mut b, ty) = self.through(b, self.ty(base));
        let object = b.clone();
        if matches!(self.cx.i.kind(ty), TyKind::Slice(_) | TyKind::Str) {
            b.proj.push(Proj::Deref(Pointer::View));
        }
        let mut key = None;
        let mut places = Vec::new();
        for a in args {
            let IndexArg::Expr(i) = a else { continue };
            let p = self.only_looking(|b| b.inspect(i));
            self.emit(StmtKind::Read(p.clone()), i.span);
            key = match &i.kind {
                ExprKind::Int(n, _) => Some(Key::Const(*n as u64)),
                ExprKind::Name(_) if p.proj.is_empty() && !self.decl(p.local).mutable => Some(Key::Var(p.local)),
                _ => None,
            };
            places.push(p);
        }
        // Where a `subscript` leads isn't known, whatever its arguments are.
        let call = self.cx.facts.calls.get(&e.id).cloned();
        let key = match (call, key) {
            (None, Some(key)) => key,
            (call, _) => {
                let to = self.temp(Ty::USIZE, e.span);
                match call {
                    Some(fact) => {
                        let info = Rc::new(self.call_info(&fact, self.ty(e)));
                        self.run(Run::Subscript { to, base: object, args: places, info }, e.span);
                    }
                    None => {
                        if let Some(from) = places.pop() {
                            self.run(Run::Load { to, from }, e.span);
                        }
                    }
                }
                Key::At(to)
            }
        };
        b.proj.push(Proj::Index(key));
        b
    }

    fn field_step(&mut self, ty: Ty, name: &str) -> Option<Proj> {
        match self.cx.i.kind(ty) {
            TyKind::Tuple(_) => name.parse().ok().map(Proj::Field),
            TyKind::Str | TyKind::Slice(_) | TyKind::Array(..) => Some(Proj::Len),
            TyKind::Adt(id, _) => match self.cx.i.p.shape(id) {
                Shape::Record(fs) => {
                    fs.iter().position(|f| *f.name == *name).map(|i| Proj::Field(i as u32))
                }
                _ => Some(Proj::Len),
            },
            _ => Some(Proj::Len),
        }
    }

    /// Evaluates without taking anything over. The result is only looked at.
    fn inspect(&mut self, e: &Expr) -> Place {
        if let Some(p) = self.place(e) {
            return p;
        }
        let v = self.value(e, Mode::Look);
        self.place_of(v)
    }

    fn read(&mut self, e: &Expr) -> Place {
        let p = self.inspect(e);
        self.emit(StmtKind::Read(p.clone()), e.span);
        p
    }

    fn call_info(&self, fact: &CallFact, result: Ty) -> CallInfo {
        let params = fact.params.iter().map(|p| p.ty).collect();
        CallInfo { callee: fact.callee, types: fact.types.clone(), params, result, optional: fact.optional }
    }

    /// Whether the memory belongs to a variable of this body.
    fn is_owned(&mut self, p: &Place) -> bool {
        let d = self.decl(p.local);
        d.view.is_none() && !matches!(d.kind, LocalKind::Borrowed(_)) && !p.through_pointer()
    }

    /// A type on the way to this part cleans up after itself, so the part
    /// can't be taken away.
    fn inside_drop(&mut self, e: &Expr) -> Option<Ty> {
        let ExprKind::Field { base, .. } = &e.kind else { return None };
        let ty = self.ty(base);
        if self.cx.i.has_ability(ty, "Drop") && !self.cx.trivial(ty) {
            return Some(ty);
        }
        self.inside_drop(base)
    }

    fn copy_of(&mut self, ty: Ty, place: Place, from: Ty, span: Span) -> Local {
        let closure = if place.proj.is_empty() { self.f().closures.get(&place.local).cloned() } else { None };
        let t = self.make(ty, vec![Operand::Copy(place)], None, Op::Use { from, to: ty }, span);
        if let Some(c) = closure {
            self.f().closures.insert(t, c);
        }
        t
    }

    /// From here on nothing is known about a function value but its type,
    /// and the type promises a result of its own.
    fn settle(&mut self, v: Local) {
        let Some(c) = self.f().closures.remove(&v) else { return };
        self.promise(&c);
    }

    fn promise(&mut self, c: &Closure) {
        let own = |o: &Origin| matches!(o, Origin::Storage(i) | Origin::Content(i) if *i < c.summary.params);
        if c.summary.view || c.summary.from.iter().any(|o| own(o) && matches!(o, Origin::Storage(_))) {
            return self.closure_returns_view(c);
        }
        if c.keeps_view {
            self.cx.error(
                c.span,
                "this closure keeps a view of its parameter, which may end with the call",
                Some("keep a `copy`"),
                Vec::new(),
            );
        }
    }

    fn take(&mut self, e: &Expr, place: Place, mode: Mode, explicit: bool) -> Local {
        let (ty, span) = (self.ty(e), e.span);
        if self.cx.trivial(ty) {
            return self.copy_of(ty, place, ty, span);
        }
        let indexed = place.proj.iter().any(|p| matches!(p, Proj::Index(_)));
        // Inside a task or closure, captured variables look borrowed.
        let params = self.f().body.params;
        let captured = matches!(self.decl(place.local).kind, LocalKind::Borrowed(i) if i >= params)
            && self.decl(place.local).view.is_none()
            && !place.through_pointer();
        let owned = self.is_owned(&place) || captured && self.f().spawn;
        let wanted = explicit || mode == Mode::Own && !captured || mode == Mode::Bind && place.proj.is_empty() && !captured;
        if wanted && owned && !indexed {
            match self.inside_drop(e) {
                Some(t) => {
                    let shown = self.cx.i.show(t);
                    if explicit || mode == Mode::Own {
                        self.cx.error(
                            span,
                            format!("this can't be moved out, because `{shown}` cleans up after itself (`Drop`)"),
                            Some("write `copy` to take a copy"),
                            Vec::new(),
                        );
                    }
                }
                None => return self.make(ty, vec![Operand::Move(place)], None, Op::Use { from: ty, to: ty }, span),
            }
        } else if explicit {
            let name = self.f().body.describe(&place);
            let (message, help) = if indexed {
                (format!("{name} can't be moved out of its container"), "use a method such as `remove`, or write `copy`")
            } else if captured {
                (format!("{name} belongs to the function around this closure, which may run more than once"), "write `copy` to take a copy")
            } else {
                (format!("{name} belongs to someone else, so it can't be moved"), "write `copy` to take a copy")
            };
            self.cx.error(span, message, Some(help), Vec::new());
        }
        self.borrow(place, false, ty, ty, span).0
    }

    // ---- Values -----------------------------------------------------------

    /// Evaluates for a place of a certain type. Turns text and lists into
    /// views of themselves where a view is expected.
    fn value_as(&mut self, e: &Expr, want: Ty, mode: Mode) -> Local {
        let found = self.ty(e);
        let plain = match self.cx.i.kind(want) {
            TyKind::Fallible(t, _) if !matches!(self.cx.i.kind(found), TyKind::Fallible(..)) => t,
            _ => want,
        };
        if self.becomes_view(found, plain) {
            let p = self.inspect(e);
            let (p, inner) = self.through(p, found);
            let (t, _) = self.borrow(p, false, plain, inner, e.span);
            self.decl(t).view = None; // a `str` is a value that points
            return t;
        }
        let read_through = !self.cx.is_pointer(plain)
            && self.cx.i.is_std(plain, "Own").is_none()
            && (matches!(self.cx.i.kind(found), TyKind::RegionPtr(_)) || self.cx.i.is_std(found, "Own").is_some());
        if read_through {
            let p = self.inspect(e);
            let (p, inner) = self.through(p, found);
            if self.cx.trivial(inner) {
                return self.make(plain, vec![Operand::Copy(p)], None, Op::Use { from: inner, to: plain }, e.span);
            }
            return self.borrow(p, false, plain, inner, e.span).0;
        }
        self.value(e, mode)
    }

    fn becomes_view(&mut self, from: Ty, to: Ty) -> bool {
        if !matches!(self.cx.i.kind(to), TyKind::Str | TyKind::Slice(_)) && self.cx.i.is_std(to, "Format").is_none() {
            return false;
        }
        let owner = match self.cx.i.kind(from) {
            TyKind::RegionPtr(t) => t,
            _ => from,
        };
        if matches!(self.cx.i.kind(owner), TyKind::Array(..)) {
            return true;
        }
        ["String", "FixedString", "Vec", "Own"].iter().any(|n| self.cx.i.is_std(owner, n).is_some())
    }

    /// For places that keep the value. Reports a value that belongs to
    /// someone else.
    fn own(&mut self, e: &Expr, want: Ty, needs_word: bool) -> Local {
        self.own_or_view(e, want, needs_word, false)
    }

    fn own_or_view(&mut self, e: &Expr, want: Ty, needs_word: bool, view_ok: bool) -> Local {
        let v = self.value_as(e, want, Mode::Own);
        let view = self.decl(v).view.is_some();
        let trivial = self.cx.trivial(self.frames.last().unwrap().body.locals[v as usize].ty);
        if view && !view_ok {
            self.not_owned(e);
        } else if !view && needs_word && self.is_place(e) && !trivial {
            let what = text_of(e).unwrap_or("x".into());
            self.cx.error(
                e.span,
                format!("this takes over `{what}`"),
                Some(&format!("write `move {what}`, or `copy {what}` to keep it")),
                Vec::new(),
            );
        }
        v
    }

    fn not_owned(&mut self, e: &Expr) {
        let help = match text_of(e) {
            Some(t) if self.is_place(e) => format!("write `copy {t}` to take a copy"),
            _ => "write `copy` before it to take a copy".to_string(),
        };
        self.cx.error(e.span, "this value belongs to someone else, so it can't be kept here", Some(&help), Vec::new());
    }

    fn value(&mut self, e: &Expr, mode: Mode) -> Local {
        let names_place = matches!(
            e.kind,
            ExprKind::Name(_) | ExprKind::Field { .. } | ExprKind::Index { .. } | ExprKind::Unary(UnaryOp::Deref, _)
        );
        if names_place { self.value_here(e, mode) } else { self.only_looking(|b| b.value_here(e, mode)) }
    }

    /// For what is only read, inside of a place that is about to change
    fn only_looking<T>(&mut self, f: impl FnOnce(&mut Self) -> T) -> T {
        let outer = std::mem::replace(&mut self.writing, false);
        let result = f(self);
        self.writing = outer;
        result
    }

    fn value_here(&mut self, e: &Expr, mode: Mode) -> Local {
        let (ty, span) = (self.ty(e), e.span);
        if let (Some(unit), ExprKind::Field { base, .. }) = (self.duration(e), &e.kind) {
            let count = self.read(base);
            return self.make(ty, Vec::new(), None, Op::Duration(count, unit), span);
        }
        match &e.kind {
            ExprKind::Name(_) | ExprKind::Field { .. } | ExprKind::Index { .. } | ExprKind::Unary(UnaryOp::Deref, _) => {
                if self.is_global(e) {
                    return self.global(e);
                }
                if self.is_slicing(e) {
                    let p = self.slice_place(e);
                    let (t, _) = self.borrow(p, false, ty, ty, span);
                    self.decl(t).view = None;
                    return t;
                }
                if let ExprKind::Field { base, name, optional: true } = &e.kind {
                    let p = self.inspect(base);
                    let of = self.ty(base);
                    let of = self.cx.i.is_option(of).unwrap_or(of);
                    let step = self.field_step(of, &name.text).unwrap_or(Proj::Len);
                    if self.cx.trivial(ty) {
                        return self.make(ty, vec![Operand::Copy(p)], None, Op::OptField(step), span);
                    }
                    return self.borrow_how(p, false, ty, How::OptField(step), span).0;
                }
                match self.place(e) {
                    Some(p) => self.take(e, p, mode, false),
                    None => self.constant(ty, span),
                }
            }
            ExprKind::Error => self.constant(ty, span),
            ExprKind::Int(..)
            | ExprKind::Float(..)
            | ExprKind::Char(_)
            | ExprKind::Byte(_)
            | ExprKind::Bool(_)
            | ExprKind::Null
            | ExprKind::Str(_)
            | ExprKind::ByteStr(_) => {
                let lit = match &e.kind {
                    ExprKind::Int(v, _) => Lit::Int(*v),
                    ExprKind::Float(f, _) => Lit::Float(f.replace('_', "").parse().unwrap_or(0.0)),
                    ExprKind::Char(c) => Lit::Char(*c),
                    ExprKind::Byte(b) => Lit::Int(*b as u128),
                    ExprKind::Bool(b) => Lit::Bool(*b),
                    ExprKind::Str(s) => Lit::Str(s.clone()),
                    ExprKind::ByteStr(s) => Lit::Bytes(s.chars().map(|c| c as u8).collect()),
                    _ => Lit::Null,
                };
                self.make(ty, Vec::new(), None, Op::Lit(lit), span)
            }
            ExprKind::Interpolated(parts) => {
                let mut from = Vec::new();
                let mut pieces = Vec::new();
                for part in parts {
                    let (v, format) = match part {
                        StrPart::Value(v, format) => (v, format),
                        StrPart::Text(t) => {
                            pieces.push(Piece::Text(t.clone()));
                            continue;
                        }
                    };
                    let p = self.inspect(v);
                    let t = self.ty(v);
                    pieces.push(Piece::Value(t, format.clone()));
                    let t = if self.cx.trivial(t) {
                        self.make(t, vec![Operand::Copy(p)], None, Op::Use { from: t, to: t }, v.span)
                    } else {
                        self.borrow(p, false, t, t, v.span).0
                    };
                    from.push(Operand::Copy(Place::of(t)));
                }
                let region = self.cx.i.is_std(ty, "String").map(|_| self.f().region);
                self.make(ty, from, region, Op::Format(pieces.into()), span)
            }
            ExprKind::Copy(a) => {
                let p = self.inspect(a);
                let (p, _) = self.through(p, self.ty(a));
                self.emit(StmtKind::Read(p.clone()), a.span);
                let region = self.cx.can_allocate(ty).then_some(self.f().region);
                self.make(ty, vec![Operand::Copy(p)], region, Op::Copy(ty), span)
            }
            ExprKind::Move(a) => match self.place(a) {
                Some(p) => self.take(a, p, Mode::Own, true),
                None => {
                    let v = self.value(a, mode);
                    if self.decl(v).view.is_some() {
                        self.not_owned(a);
                    }
                    v
                }
            },
            ExprKind::At(a, path) => {
                let region = self.named_region(&path[0]);
                let outer = std::mem::replace(&mut self.f().region, region);
                let v = self.value(a, mode);
                self.f().region = outer;
                v
            }
            ExprKind::Unary(UnaryOp::Alloc, a) => {
                let v = self.own(a, self.ty(a), true);
                let v = self.whole(v);
                let region = Some(self.f().region);
                self.make(ty, vec![v], region, Op::Alloc, span)
            }
            ExprKind::Unary(UnaryOp::Not, _) | ExprKind::Binary(BinaryOp::And | BinaryOp::Or, ..) | ExprKind::Is(..) => {
                let out = self.temp(ty, span);
                self.push_scope(End::Plain);
                let (yes, no) = self.condition(e);
                let end = self.block_id();
                for (b, value) in [(yes, true), (no, false)] {
                    self.f().cur = b;
                    self.run(Run::Set(out, value), span);
                    let depth = self.f().scopes.len() - 1;
                    self.leave(depth, span);
                    self.goto(end);
                }
                self.f().scopes.pop();
                self.f().cur = end;
                let rv = Rvalue::Make { from: Vec::new(), region: None, op: Op::Skip };
                self.emit(StmtKind::Assign(Place::of(out), rv), span);
                out
            }
            ExprKind::Unary(UnaryOp::Neg, a) if matches!(a.kind, ExprKind::Int(..)) => {
                let ExprKind::Int(v, _) = a.kind else { unreachable!() };
                self.make(ty, Vec::new(), None, Op::Lit(Lit::Neg(v)), span)
            }
            ExprKind::Unary(op, a) => {
                let place = self.read(a);
                self.make(ty, Vec::new(), None, Op::Unary { op: *op, place, ty }, span)
            }
            ExprKind::Binary(op, a, b) => {
                let mut from = Vec::new();
                for x in [a, b] {
                    let p = self.inspect(x);
                    let t = self.ty(x);
                    let t = if self.cx.trivial(t) {
                        self.make(t, vec![Operand::Copy(p)], None, Op::Use { from: t, to: t }, x.span)
                    } else {
                        self.borrow(p, false, t, t, x.span).0
                    };
                    from.push(Operand::Copy(Place::of(t)));
                }
                let region = self.cx.can_allocate(ty).then_some(self.f().region);
                let op = Op::Binary { op: *op, left: self.ty(a), right: self.ty(b), ty };
                self.make(ty, from, region, op, span)
            }
            ExprKind::Range { start, end, inclusive } => {
                let start = start.as_ref().map(|x| self.read(x));
                let end = end.as_ref().map(|x| self.read(x));
                self.make(ty, Vec::new(), None, Op::Range { start, end, inclusive: *inclusive }, span)
            }
            ExprKind::Try(a) => {
                let v = self.value(a, mode);
                let ok = self.block_id();
                let failed = self.block_id();
                self.goto(failed);
                self.goto(ok);
                self.test(Test::Failed { value: v, option: false });
                self.f().cur = failed;
                self.fail_with(a, v, span);
                self.cancel_scopes(span);
                self.leave(0, span);
                self.f().body.blocks[failed].returns = true;
                self.f().cur = ok;
                self.payload(v, false, ty, span)
            }
            ExprKind::Fail(a) => {
                let ty = self.ty(a);
                let v = self.own(a, ty, false);
                self.fail_with(a, v, span);
                self.cancel_scopes(span);
                self.leave(0, span);
                let cur = self.f().cur;
                self.f().body.blocks[cur].returns = true;
                self.unreachable();
                self.constant(Ty::NEVER, span)
            }
            ExprKind::Else(a, b) => {
                let v = self.value(a, mode);
                let other = self.block_id();
                self.goto(other);
                let option = self.ty(a);
                let option = self.cx.i.is_option(option).is_some();
                self.test(Test::Failed { value: v, option });
                self.next_block();
                let mut join = self.join(ty, span);
                let v = self.payload(v, option, ty, span);
                self.arm(&mut join, v, a.span);
                self.f().cur = other;
                let v = self.value_as(b, ty, mode);
                self.arm(&mut join, v, b.span);
                self.finish_join(join, span)
            }
            ExprKind::Catch(a, handler) => {
                let v = self.value(a, mode);
                let failed = self.block_id();
                self.goto(failed);
                self.test(Test::Failed { value: v, option: false });
                self.next_block();
                let mut join = self.join(ty, span);
                let ok = self.payload(v, false, ty, span);
                self.arm(&mut join, ok, a.span);
                self.f().cur = failed;
                match handler {
                    Handler::Block(b) => {
                        let v = self.block(b, mode, Some(ty));
                        self.arm(&mut join, v, b.span);
                    }
                    Handler::Arms(arms) => {
                        let owned = self.decl(v).view.is_none();
                        let place = self.place_of(v);
                        let error = match self.cx.i.kind(self.ty(a)) {
                            TyKind::Fallible(_, e) => e,
                            _ => Ty::ERROR,
                        };
                        self.arms(arms, &Matched { place, owned }, error, mode, ty, &mut join);
                    }
                }
                self.finish_join(join, span)
            }
            ExprKind::Pipe(a, b) => {
                let x = self.value(a, Mode::Look);
                let f = self.value(b, Mode::Look);
                let closure = self.f().closures.get(&f).cloned();
                let summary = match closure {
                    Some(c) => c.summary,
                    None => Rc::new(unknown_call(1)),
                };
                let args = vec![CallArg { local: x, loan: None, target: None }, CallArg { local: f, loan: None, target: None }];
                let info = CallInfo {
                    callee: Callee::Value,
                    types: Rc::new([]),
                    params: vec![self.ty(a)],
                    result: ty,
                    optional: false,
                };
                self.finish_call(ty, args, summary, false, info, span)
            }
            ExprKind::If { cond, then, otherwise } => {
                let mut join = self.join(ty, span);
                self.push_scope(End::Plain);
                let (yes, no) = self.condition(cond);
                self.f().cur = yes;
                let v = self.block(then, mode, otherwise.is_some().then_some(ty));
                self.arm(&mut join, v, tail_span(then));
                self.f().cur = no;
                self.pop_scope(span);
                let v = match otherwise {
                    Some(other) => self.value_as(other, ty, mode),
                    None => self.constant(Ty::UNIT, span),
                };
                self.arm(&mut join, v, otherwise.as_ref().map_or(span, |o| o.span));
                self.finish_join(join, span)
            }
            ExprKind::When { value, arms } => {
                let m = self.matched(value);
                let mut join = self.join(ty, span);
                self.arms(arms, &m, self.ty(value), mode, ty, &mut join);
                self.finish_join(join, span)
            }
            ExprKind::For { label, edit, pattern, iter, body, mode } => {
                self.for_loop(e, label, *edit, pattern, iter, body, *mode);
                self.constant(ty, span)
            }
            ExprKind::While { label, cond, body } => {
                let end = self.block_id();
                let head = self.next_block();
                self.enter_loop(label, end, head, None);
                self.push_scope(End::Plain);
                let (yes, no) = self.condition(cond);
                self.f().cur = yes;
                self.block(body, Mode::Own, None);
                let depth = self.f().scopes.len() - 1;
                self.leave(depth, span);
                self.goto(head);
                self.f().cur = no;
                self.pop_scope(span);
                self.goto(end);
                self.f().loops.pop();
                self.f().cur = end;
                self.constant(ty, span)
            }
            ExprKind::Repeat { label, body } => {
                let join = self.join(ty, span);
                let end = join.end;
                let head = self.next_block();
                self.enter_loop(label, end, head, Some(join));
                self.block(body, Mode::Own, None);
                self.goto(head);
                let join = self.f().loops.pop().unwrap().value.unwrap();
                self.finish_join(join, span)
            }
            ExprKind::Break(label, value) => {
                let Some(i) = self.target(label) else { return self.constant(Ty::NEVER, span) };
                if let Some(v) = value {
                    let v = self.value(v, Mode::Own);
                    if let Some(mut join) = self.f().loops[i].value.take() {
                        let depth = self.f().loops[i].depth;
                        self.arm_leaving(&mut join, v, span, Some(depth));
                        self.f().loops[i].value = Some(join);
                    }
                } else {
                    let (depth, to) = (self.f().loops[i].depth, self.f().loops[i].breaks);
                    self.leave(depth, span);
                    self.goto(to);
                }
                self.unreachable();
                self.constant(Ty::NEVER, span)
            }
            ExprKind::Continue(label) => {
                let Some(i) = self.target(label) else { return self.constant(Ty::NEVER, span) };
                let (depth, to) = (self.f().loops[i].depth, self.f().loops[i].continues);
                self.leave(depth, span);
                self.goto(to);
                self.unreachable();
                self.constant(Ty::NEVER, span)
            }
            ExprKind::Return(value) => {
                if let Some(v) = value {
                    let result = self.f().result;
                    let l = self.value_as(v, result, Mode::Own);
                    self.set_return(l, v.span);
                }
                self.leave(0, span);
                let cur = self.f().cur;
                self.f().body.blocks[cur].returns = true;
                self.unreachable();
                self.constant(Ty::NEVER, span)
            }
            ExprKind::Yield(value) => {
                let subscript = self.f().body.subscript;
                let mut place = None;
                if let Some(v) = value {
                    if subscript {
                        place = Some(self.inspect(v));
                    }
                    let v = self.value(v, Mode::Look);
                    let result = self.f().result;
                    let item = match self.cx.i.kind(result) {
                        TyKind::Adt(_, args) if self.cx.is_generator(result) => args[0],
                        _ => result,
                    };
                    self.f().result = item;
                    self.set_return(v, span);
                    self.f().result = result;
                }
                self.run(Run::Yield(place), span);
                self.constant(Ty::UNIT, span)
            }
            ExprKind::Scope(b) => {
                let out = self.temp(ty, span);
                let tasks = self.temp(Ty::UNIT, span);
                self.decl(tasks).kind = LocalKind::Tasks;
                self.emit(StmtKind::Assign(Place::of(tasks), Rvalue::Make { from: Vec::new(), region: None, op: no_items() }), span);
                self.push_scope(End::Tasks(tasks));
                self.f().scopes.last_mut().unwrap().names.push((TASKS.into(), tasks));
                let v = self.block(b, mode, Some(ty));
                self.give(v, out, tail_span(b));
                self.pop_scope(closing(b));
                out
            }
            ExprKind::Block(b) | ExprKind::Trust(b) => self.block(b, mode, Some(ty)),
            ExprKind::Region { name, backing, body } => {
                let out = self.temp(ty, span);
                let object = backing.as_ref().map(|b| {
                    let v = self.own(b, self.ty(b), true);
                    (v, b.span)
                });
                let id = self.cx.regions.len() as u32;
                self.cx.regions.push(name.text.clone());
                self.push_scope(End::Region(id));
                self.f().scopes.last_mut().unwrap().names.push((format!("region {}", name.text).into(), id));
                self.run(Run::EnterRegion { id, object: object.map(|o| o.0) }, span);
                let outer = std::mem::replace(&mut self.f().region, Origin::Region(id));
                let v = self.block(body, mode, Some(ty));
                self.f().region = outer;
                self.give(v, out, tail_span(body));
                self.pop_scope(closing(body));
                if let Some((o, span)) = object {
                    self.emit(StmtKind::Read(Place::of(o)), span);
                }
                out
            }
            ExprKind::Comptime(a) => self.value(a, mode),
            // One that is returned or stored takes over what it uses.
            ExprKind::Lambda { params, body } => self.lambda(e, params, body, mode == Mode::Own),
            ExprKind::Spawn(a) => self.spawn(e, a),
            ExprKind::Select(arms) => {
                let mut join = self.join(ty, span);
                let start = self.f().cur;
                self.test(Test::Unsupported("`select`", span));
                for arm in arms {
                    self.f().cur = start;
                    self.next_block();
                    self.push_scope(End::Plain);
                    let m = self.matched(&arm.source);
                    self.bind(&arm.pattern, &m, false);
                    let v = self.value_as(&arm.body, ty, mode);
                    let depth = join.depth + 1;
                    self.arm_leaving(&mut join, v, arm.body.span, Some(depth));
                    self.f().scopes.pop();
                }
                self.finish_join(join, span)
            }
            ExprKind::Tuple(parts) => {
                let types = match self.cx.i.kind(ty) {
                    TyKind::Tuple(ts) => ts.to_vec(),
                    _ => vec![Ty::ERROR; parts.len()],
                };
                let mut values = Vec::new();
                for (i, (p, t)) in parts.iter().zip(types).enumerate() {
                    let v = self.value_as(p, t, if mode == Mode::Look { mode } else { Mode::Own });
                    values.push(Part { value: v, slot: Some(i), ty: t, span: p.span });
                }
                self.assemble(ty, values, None, Pack::Tuple, parts.len(), span)
            }
            ExprKind::Array(items) => {
                let elem = self.cx.i.element(ty).unwrap_or(Ty::ERROR);
                let heap = self.cx.i.is_std(ty, "Vec").is_some();
                let mut values = Vec::new();
                for (n, i) in items.iter().enumerate() {
                    let v = self.own_or_view(i, elem, false, !heap);
                    values.push(Part { value: v, slot: Some(n), ty: elem, span: i.span });
                }
                let region = heap.then_some(self.f().region);
                self.assemble(ty, values, region, Pack::List, items.len(), span)
            }
            ExprKind::ArrayRepeat(value, _) => {
                let elem = self.cx.i.element(ty).unwrap_or(Ty::ERROR);
                let v = self.own(value, elem, false);
                let v = self.whole(v);
                self.make(ty, vec![v], None, Op::Repeat(ty), span)
            }
            ExprKind::Assign { op, place, value } => {
                self.assignment(e, *op, place, value);
                self.constant(Ty::UNIT, span)
            }
            ExprKind::Call { callee, args } => self.call(e, callee, args),
        }
    }

    /// Puts parts together. If one of them is a view, so is the result; then
    /// parts of its own stay where they are and are viewed too.
    fn assemble(&mut self, ty: Ty, parts: Vec<Part>, region: Option<Origin>, pack: Pack, count: usize, span: Span) -> Local {
        let mut view = None;
        let mut slots = Vec::new();
        for p in &parts {
            self.settle(p.value);
            view = view.or(self.decl(p.value).view);
            slots.push((p.slot, self.decl(p.value).ty, p.ty));
        }
        let mut from = Vec::new();
        for Part { value: p, span: at, .. } in parts {
            let t = self.decl(p).ty;
            let own = self.decl(p).view.is_none() && !self.is_empty(p) && !self.cx.trivial(t);
            from.push(if view.is_some() && own {
                let (t, _) = self.borrow(Place::of(p), false, t, t, at);
                Operand::Copy(Place::of(t))
            } else {
                self.whole(p)
            });
        }
        let out = self.make(ty, from, region, Op::Pack { pack, parts: slots.into(), count }, span);
        self.decl(out).view = view;
        out
    }

    /// The value inside an optional or fallible one
    fn payload(&mut self, v: Local, option: bool, ty: Ty, span: Span) -> Local {
        // If nobody uses it, it is cleaned up together with what it is in.
        let whole = self.decl(v).ty;
        let inside = match self.cx.i.kind(whole) {
            TyKind::Fallible(ok, _) => ok,
            _ if option => self.cx.i.is_option(whole).unwrap_or(ty),
            _ => ty,
        };
        if ty == Ty::UNIT && !self.cx.trivial(inside) {
            return self.constant(ty, span);
        }
        let from = self.whole(v);
        let out = self.make(ty, vec![from], None, Op::Payload { option }, span);
        if !self.cx.trivial(ty) {
            self.decl(out).view = self.decl(v).view;
        }
        out
    }

    fn global(&mut self, e: &Expr) -> Local {
        let ty = self.ty(e);
        let op = self.cx.facts.resolved.get(&e.id).cloned().map_or(Op::Lit(Lit::Unit), Op::Global);
        let t = self.make(ty, Vec::new(), None, op, e.span);
        if let Some(f) = self.cx.facts.functions.get(&e.id).copied() {
            let params = match self.cx.i.kind(ty) {
                TyKind::Fn(ps, _) => ps.len() as u32,
                _ => 0,
            };
            let summary = self.known_summary(f).unwrap_or_else(|| Rc::new(unknown_call(params)));
            self.f().closures.insert(t, Closure { summary, captures: Vec::new(), keeps_view: false, span: e.span });
        } else if self.cx.facts.statics.contains(&e.id) {
            if self.writing {
                self.decl(t).view = Some(View::Edit);
                self.f().statics.insert(t);
            } else if !self.cx.trivial(ty) {
                self.decl(t).view = Some(View::Shared);
            }
        } else {
            self.f().empty.insert(t);
        }
        t
    }

    /// An array that never changes. It isn't copied to look at one element.
    fn is_table(&self, e: &Expr) -> bool {
        let Some(Global::Const(c, _)) = self.cx.facts.resolved.get(&e.id) else { return false };
        self.is_global(e) && matches!(self.cx.i.kind(self.ty(e)), TyKind::Array(..)) && !self.cx.i.p.consts[c.0 as usize].decl.mutable
    }

    fn named_region(&mut self, name: &Name) -> Origin {
        if &*name.text == "heap" {
            return Origin::Heap;
        }
        let key = format!("region {}", name.text);
        for frame in (0..self.frames.len()).rev() {
            if let Some(id) = self.find(frame, &key) {
                return Origin::Region(id);
            }
        }
        // A `Region` object: the value is a view of it.
        let Some(l) = self.variable(&name.text) else { return Origin::Ambient };
        let place = self.place_of(l);
        self.f().body.loans.push(Loan { place, edit: false, span: name.span, region: true });
        Origin::Loan(self.f().body.loans.len() as LoanId - 1)
    }

    /// An error that can hold views leaves the function like a result does.
    fn fail_with(&mut self, e: &Expr, v: Local, span: Span) {
        let error = match self.cx.i.kind(self.ty(e)) {
            TyKind::Fallible(_, error) => error,
            _ => self.ty(e),
        };
        let to = self.f().fails;
        self.run(Run::Fail { value: v, from: error, to }, span);
        if self.cx.can_view(error) {
            let rv = Rvalue::Make { from: vec![Operand::Copy(Place::of(v))], region: None, op: Op::Skip };
            self.emit(StmtKind::Assign(Place::of(RETURN), rv), span);
        }
    }

    fn slice_place(&mut self, e: &Expr) -> Place {
        let ExprKind::Index { base, args } = &e.kind else { unreachable!() };
        let b = self.inspect(base);
        self.element_place(b, e, base, args)
    }

    fn set_return(&mut self, v: Local, span: Span) {
        if self.f().result == Ty::UNIT {
            return;
        }
        self.settle(v);
        let ty = self.decl(v).ty;
        let view = self.decl(v).view.is_some();
        if view && !self.cx.trivial(ty) {
            self.f().returns_view = true;
        }
        let from = self.whole(v);
        let op = Op::Use { from: ty, to: self.f().result };
        let rv = Rvalue::Make { from: vec![from], region: None, op };
        let (b, i) = self.emit(StmtKind::Assign(Place::of(RETURN), rv), span);
        self.f().returns.push((b, i, v, span));
    }

    // ---- Joins, conditions and patterns -----------------------------------

    fn join(&mut self, ty: Ty, span: Span) -> Join {
        let into = self.temp(ty, span);
        let end = self.block_id();
        let depth = self.f().scopes.len() - 1;
        Join { into, depth, end, owned: Vec::new(), view: None, empty: true }
    }

    fn arm(&mut self, j: &mut Join, v: Local, span: Span) {
        let depth = self.f().scopes.len();
        let leave = (depth > j.depth + 1).then_some(j.depth + 1);
        self.arm_leaving(j, v, span, leave);
    }

    fn arm_leaving(&mut self, j: &mut Join, v: Local, span: Span, leave: Option<usize>) {
        let ty = self.decl(j.into).ty;
        // A value that nobody uses isn't given away, so that it is cleaned up
        // at the end of the branch.
        let given = self.decl(v).ty;
        let unused = ty == Ty::UNIT && !self.cx.trivial(given);
        let v = if unused { self.constant(ty, span) } else { v };
        let kept = self.declare_at(j.depth, None, ty, LocalKind::Temp, false, span);
        self.give(v, kept, span);
        self.settle(kept);
        let view = self.decl(kept).view;
        let empty = self.is_empty(kept);
        let from = self.whole(kept);
        let rv = Rvalue::Make { from: vec![from], region: None, op: Op::Use { from: ty, to: ty } };
        let (b, i) = self.emit(StmtKind::Assign(Place::of(j.into), rv), span);
        if view.is_none() && !empty && !self.cx.trivial(ty) {
            j.owned.push((b, i, kept, span));
        }
        j.view = j.view.or(view);
        j.empty &= empty;
        if let Some(depth) = leave {
            self.leave(depth, span);
        }
        self.goto(j.end);
        self.unreachable();
    }

    fn finish_join(&mut self, j: Join, span: Span) -> Local {
        if j.view.is_some() {
            self.decl(j.into).view = j.view;
            for (b, i, from, span) in j.owned {
                let loan = self.loan(Place::of(from), false, span);
                let how = How::Plain(self.decl(from).ty);
                let rv = Rvalue::Borrow { place: Place::of(from), edit: false, loan, how };
                self.f().body.blocks[b].stmts[i].kind = StmtKind::Assign(Place::of(j.into), rv);
            }
        }
        if j.empty {
            self.f().empty.insert(j.into);
        }
        self.f().cur = j.end;
        let _ = span;
        j.into
    }

    /// Branches on a condition. Names it binds belong to the current scope
    /// and have values where the condition holds.
    fn condition(&mut self, e: &Expr) -> (BlockId, BlockId) {
        match &e.kind {
            ExprKind::Binary(op @ (BinaryOp::And | BinaryOp::Or), a, b) => {
                let (yes, no) = self.condition(a);
                let and = *op == BinaryOp::And;
                self.f().cur = if and { yes } else { no };
                let (yes2, no2) = self.condition(b);
                let (first, second) = if and { (no, no2) } else { (yes, yes2) };
                let both = self.block_id();
                for b in [first, second] {
                    self.f().cur = b;
                    self.goto(both);
                }
                if and { (yes2, both) } else { (both, no2) }
            }
            ExprKind::Unary(UnaryOp::Not, a) => {
                let (yes, no) = self.condition(a);
                (no, yes)
            }
            ExprKind::Is(value, pattern) => {
                let m = self.matched(value);
                self.emit(StmtKind::Read(m.place.clone()), value.span);
                let test = self.matches(pattern, &m, self.ty(value));
                let (yes, no) = self.branch(test);
                self.f().cur = yes;
                self.bind(pattern, &m, false);
                (self.f().cur, no)
            }
            _ => {
                let p = self.read(e);
                self.branch(Test::Bool(p))
            }
        }
    }

    fn matches(&mut self, p: &Pattern, m: &Matched, ty: Ty) -> Test {
        let pat = self.cx.facts.pats.get(&p.span).cloned().unwrap_or(Rc::new(Pat::Wild));
        Test::Match { place: m.place.clone(), pat, ty }
    }

    /// Sets what decides which of the following blocks comes next.
    fn test(&mut self, t: Test) {
        let f = self.f();
        f.body.blocks[f.cur].test = Some(t);
    }

    fn branch(&mut self, t: Test) -> (BlockId, BlockId) {
        self.test(t);
        let (yes, no) = (self.block_id(), self.block_id());
        self.goto(yes);
        self.goto(no);
        (yes, no)
    }

    fn matched(&mut self, e: &Expr) -> Matched {
        if let Some(place) = self.place(e) {
            return Matched { place, owned: false };
        }
        let v = self.value(e, Mode::Look);
        let owned = self.decl(v).view.is_none();
        Matched { place: self.place_of(v), owned }
    }

    fn arms(&mut self, arms: &[Arm], m: &Matched, of: Ty, mode: Mode, ty: Ty, join: &mut Join) {
        let span = arms.first().map_or(Span { start: 0, end: 0 }, |a| a.span);
        self.emit(StmtKind::Read(m.place.clone()), span);
        for arm in arms {
            let test = match &arm.pattern {
                Some(p) => self.matches(p, m, of),
                None => Test::Match { place: m.place.clone(), pat: Rc::new(Pat::Wild), ty: of },
            };
            let (this, next) = self.branch(test);
            self.f().cur = this;
            self.push_scope(End::Plain);
            let depth = self.f().scopes.len() - 1;
            if let Some(g) = &arm.guard {
                // The guard only looks, in case the next arm is needed.
                if let Some(p) = &arm.pattern {
                    self.bind(p, &Matched { place: m.place.clone(), owned: false }, false);
                }
                let (yes, no) = self.condition(g);
                self.f().cur = no;
                self.leave(depth, g.span);
                self.goto(next);
                self.f().cur = yes;
                self.push_scope(End::Plain);
            }
            if let Some(p) = &arm.pattern {
                self.bind(p, m, false);
            }
            let v = self.value_as(&arm.body, ty, mode);
            self.arm(join, v, arm.body.span);
            self.f().scopes.truncate(depth);
            self.f().cur = next;
        }
        // The patterns cover every value, so nothing comes here.
        self.unreachable();
    }

    /// Gives the names of a pattern their values.
    fn bind(&mut self, p: &Pattern, m: &Matched, edit: bool) {
        let mut names = Vec::new();
        names_of(p, edit, &mut names);
        for (name, _) in &names {
            let f = self.frames.last().unwrap();
            let known = f.scopes.last().unwrap().names.iter().any(|(n, l)| {
                *n == name.text && f.body.locals[*l as usize].span == name.span
            });
            if !known {
                let ty = self.cx.facts.bindings.get(&name.span).map_or(Ty::ERROR, |b| b.ty);
                let l = self.declare(Some(name.text.clone()), ty, LocalKind::Var, false, name.span);
                self.f().scopes.last_mut().unwrap().names.push((name.text.clone(), l));
            }
        }
        self.bind_values(p, m, edit);
    }

    fn bind_values(&mut self, p: &Pattern, m: &Matched, edit: bool) {
        match &p.kind {
            PatternKind::Bind { name, edit: e } => self.bind_name(name, m, edit || *e),
            PatternKind::As(inner, name) => {
                self.bind_name(name, m, edit);
                self.bind_values(inner, m, edit);
            }
            PatternKind::Path { args: Some(args), .. } | PatternKind::Tuple(args) | PatternKind::Slice(args) => {
                for a in args {
                    match a {
                        PatArg::Pattern(_, q) => self.bind_values(q, m, edit),
                        PatArg::Rest(Some(n), _) => self.bind_name(n, m, edit),
                        PatArg::Rest(None, _) => {}
                    }
                }
            }
            PatternKind::Or(options) => {
                let mut names = Vec::new();
                names_of(p, edit, &mut names);
                if names.is_empty() {
                    return;
                }
                let end = self.block_id();
                let start = self.f().cur;
                if let Some((path, ty, pats)) = self.cx.facts.choices.get(&p.span).cloned() {
                    let mut place = m.place.clone();
                    place.proj.extend(path);
                    self.test(Test::Choice { place, pats: pats.into(), ty });
                }
                for o in options {
                    self.f().cur = start;
                    self.next_block();
                    self.bind_values(o, m, edit);
                    self.goto(end);
                }
                self.f().cur = end;
            }
            _ => {}
        }
    }

    fn bind_name(&mut self, name: &Name, m: &Matched, edit: bool) {
        let Some(b) = self.cx.facts.bindings.get(&name.span).cloned() else { return };
        let frame = self.frames.len() - 1;
        let Some(local) = self.find(frame, &name.text) else { return };
        let mut place = m.place.clone();
        place.proj.extend(b.path);
        let span = name.span;
        let rest = matches!(place.proj.last(), Some(Proj::Index(Key::Rest(..))));
        if edit || rest {
            let loan = self.loan(place.clone(), edit, span);
            self.decl(local).view = (edit && !rest).then_some(View::Edit);
            self.decl(local).mutable = edit;
            self.decl(local).writes = edit;
            if edit {
                self.must_be_writable(&place, span);
            }
            let how = How::Plain(b.ty);
            self.emit(StmtKind::Assign(Place::of(local), Rvalue::Borrow { place, edit, loan, how }), span);
        } else if self.cx.trivial(b.ty) {
            let from = vec![Operand::Copy(place)];
            let op = Op::Use { from: b.ty, to: b.ty };
            self.emit(StmtKind::Assign(Place::of(local), Rvalue::Make { from, region: None, op }), span);
        } else if m.owned && !b.in_drop && !place.through_pointer() && !place.proj.iter().any(|p| matches!(p, Proj::Index(_))) {
            let from = vec![Operand::Move(place)];
            let op = Op::Use { from: b.ty, to: b.ty };
            self.emit(StmtKind::Assign(Place::of(local), Rvalue::Make { from, region: None, op }), span);
        } else {
            let loan = self.loan(place.clone(), false, span);
            self.decl(local).view = Some(View::Shared);
            let how = How::Plain(b.ty);
            self.emit(StmtKind::Assign(Place::of(local), Rvalue::Borrow { place, edit, loan, how }), span);
        }
    }

    // ---- Statements -------------------------------------------------------

    /// Runs a block in its own scope. The result outlives that scope.
    fn block(&mut self, b: &ast::Block, mode: Mode, want: Option<Ty>) -> Local {
        let out = self.temp(want.unwrap_or(Ty::UNIT), b.span);
        self.push_scope(End::Plain);
        let count = b.stmts.len();
        let mut done = false;
        for (n, s) in b.stmts.iter().enumerate() {
            match s {
                Stmt::Let(l) => self.let_stmt(l),
                Stmt::Const(d) => self.local_const(d),
                Stmt::Expr(e) if n + 1 == count && want.is_some_and(|t| t != Ty::UNIT) => {
                    let v = self.value_as(e, want.unwrap(), mode);
                    self.give(v, out, e.span);
                    done = true;
                }
                // What nobody uses is freed right away.
                Stmt::Expr(e) => {
                    self.push_scope(End::Plain);
                    self.value(e, Mode::Look);
                    self.pop_scope(e.span);
                }
            }
        }
        if !done {
            let rv = Rvalue::Make { from: Vec::new(), region: None, op: Op::Lit(Lit::Unit) };
            self.emit(StmtKind::Assign(Place::of(out), rv), b.span);
        }
        self.pop_scope(closing(b));
        out
    }

    fn local_const(&mut self, d: &ConstDecl) {
        let Some(init) = &d.value else { return };
        let v = self.value(init, Mode::Own);
        let ty = self.decl(v).ty;
        let local = self.declare(Some(d.name.text.clone()), ty, LocalKind::Var, false, d.name.span);
        self.give(v, local, init.span);
        self.f().scopes.last_mut().unwrap().names.push((d.name.text.clone(), local));
    }

    fn let_stmt(&mut self, l: &Let) {
        if let PatternKind::Bind { name, .. } = &l.pattern.kind {
            let ty = self.cx.facts.bindings.get(&name.span).map_or(Ty::ERROR, |b| b.ty);
            let v = self.value_as(&l.init, ty, Mode::Bind);
            if l.mutable && self.decl(v).view.is_some() && !self.cx.is_generator(ty) {
                let help = match text_of(&l.init) {
                    Some(t) if self.is_place(&l.init) => format!("write `copy {t}`, or use `let` to only look at it"),
                    _ => "write `copy` before the value, or use `let` to only look at it".to_string(),
                };
                let message = "a `var` needs a value of its own, but this belongs to someone else";
                self.cx.error(l.init.span, message, Some(&help), Vec::new());
            }
            let local = self.declare(Some(name.text.clone()), ty, LocalKind::Var, l.mutable, name.span);
            self.give(v, local, l.init.span);
            if l.mutable {
                self.settle(local); // it may be given another function
            }
            self.f().scopes.last_mut().unwrap().names.push((name.text.clone(), local));
            return;
        }
        let m = self.matched(&l.init);
        self.emit(StmtKind::Read(m.place.clone()), l.init.span);
        if let Some(b) = &l.otherwise {
            let test = self.matches(&l.pattern, &m, self.ty(&l.init));
            let (yes, no) = self.branch(test);
            self.f().cur = no;
            self.block(b, Mode::Own, None);
            self.f().cur = yes;
        }
        self.bind(&l.pattern, &m, false);
        if l.mutable {
            let mut names = Vec::new();
            names_of(&l.pattern, false, &mut names);
            let frame = self.frames.len() - 1;
            for (n, _) in names {
                if let Some(l) = self.find(frame, &n.text) {
                    self.decl(l).mutable = true;
                }
            }
        }
    }

    fn assignment(&mut self, e: &Expr, op: Option<BinaryOp>, place: &Expr, value: &Expr) {
        let ty = self.ty(place);
        if let Some(op) = op {
            let p = self.assigned(place);
            self.must_be_writable(&p, place.span);
            let right = self.read(value);
            self.emit(StmtKind::Read(p.clone()), place.span);
            let op = Op::Compound { op, right, types: (ty, self.ty(value)) };
            self.emit(StmtKind::Assign(p, Rvalue::Make { from: Vec::new(), region: None, op }), e.span);
            return;
        }
        let v = self.own(value, ty, false);
        self.settle(v);
        if let ExprKind::Tuple(parts) = &place.kind {
            self.assign_parts(e, parts, Place::of(v));
            return;
        }
        let p = self.assigned(place);
        self.must_be_writable(&p, place.span);
        let op = Op::Use { from: self.decl(v).ty, to: ty };
        let from = self.whole(v);
        if p.proj.is_empty() {
            self.f().closures.remove(&p.local);
        }
        self.emit(StmtKind::Assign(p, Rvalue::Make { from: vec![from], region: None, op }), e.span);
    }

    /// `(a, b) = (b, a)`: the new value is complete before the first part of it
    /// is stored.
    fn assign_parts(&mut self, e: &Expr, parts: &[Expr], from: Place) {
        for (i, part) in parts.iter().enumerate() {
            let mut from = from.clone();
            from.proj.push(Proj::Field(i as u32));
            if let ExprKind::Tuple(inner) = &part.kind {
                self.assign_parts(e, inner, from);
                continue;
            }
            let ty = self.ty(part);
            let p = self.assigned(part);
            self.must_be_writable(&p, part.span);
            if p.proj.is_empty() {
                self.f().closures.remove(&p.local);
            }
            let from = vec![if self.cx.trivial(ty) { Operand::Copy(from) } else { Operand::Move(from) }];
            self.emit(StmtKind::Assign(p, Rvalue::Make { from, region: None, op: Op::Use { from: ty, to: ty } }), e.span);
        }
    }

    fn assigned(&mut self, e: &Expr) -> Place {
        let mut p = self.changed(e);
        if self.is_global(e) {
            p.proj = vec![Proj::Deref(Pointer::Static)];
        }
        p
    }

    /// A place that is about to change
    fn changed(&mut self, e: &Expr) -> Place {
        let outer = std::mem::replace(&mut self.writing, true);
        let p = self.inspect(e);
        self.writing = outer;
        p
    }

    // ---- Loops ------------------------------------------------------------

    fn enter_loop(&mut self, label: &Option<Name>, breaks: BlockId, continues: BlockId, value: Option<Join>) {
        let depth = self.f().scopes.len();
        let label = label.as_ref().map(|l| l.text.clone());
        self.f().loops.push(Loop { label, depth, breaks, continues, value });
    }

    fn target(&mut self, label: &Option<Name>) -> Option<usize> {
        let loops = &self.f().loops;
        match label {
            None => loops.len().checked_sub(1),
            Some(l) => loops.iter().rposition(|x| x.label.as_ref() == Some(&l.text)),
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn for_loop(
        &mut self,
        e: &Expr,
        label: &Option<Name>,
        edit: bool,
        pattern: &Pattern,
        iter: &Expr,
        body: &ast::Block,
        mode: LoopMode,
    ) {
        let (ty, span) = (self.ty(iter), iter.span);
        // What the loop goes through, and how each round gets its item
        enum Items {
            Numbers(Local),
            Elements(Place, Local),
            Next(Local, bool),
        }
        let items = if let Some((f, types)) = self.cx.facts.each.get(&iter.id).cloned() {
            let p = self.inspect(iter);
            let (p, inner) = self.through(p, ty);
            let (t, loan) = self.borrow(p.clone(), edit, inner, inner, span);
            let args = vec![CallArg { local: t, loan, target: edit.then_some(p.local) }];
            let result = self.cx.i.p.func(f).sig.ret.unwrap_or(Ty::ERROR);
            let result = self.cx.i.p.types.subst(result, &types.iter().copied().collect());
            let info = CallInfo { callee: Callee::Fn(f), types, params: vec![inner], result, optional: false };
            let summary = self.known_summary(f).unwrap_or_else(|| self.declared_summary(f, &args, &[], false, result, span));
            let g = self.finish_call(result, args, summary, false, info, span);
            Items::Next(g, false)
        } else {
            let p = self.inspect(iter);
            let (mut p, inner) = self.through(p, ty);
            if self.cx.i.element(inner).is_some() {
                if matches!(self.cx.i.kind(inner), TyKind::Slice(_)) {
                    p.proj.push(Proj::Deref(Pointer::View));
                }
                let (g, _) = self.borrow(p, edit, inner, inner, span);
                let index = self.temp(Ty::USIZE, span);
                self.run(Run::Start { index }, span);
                let mut place = self.place_of(g);
                place.proj.push(Proj::Index(Key::At(index)));
                Items::Elements(place, index)
            } else if self.cx.is_generator(inner) {
                let reuse = self.cx.i.is_std(inner, "Stream").is_some();
                let g = if self.decl(p.local).kind == LocalKind::Temp && p.proj.is_empty() {
                    p.local
                } else if self.is_owned(&p) {
                    let g = self.make(inner, vec![Operand::Move(p.clone())], None, Op::Use { from: inner, to: inner }, span);
                    self.decl(g).view = self.decl(p.local).view;
                    g
                } else if p.proj.is_empty() && self.decl(p.local).view.is_some() {
                    // A generator of views
                    let g = self.make(inner, vec![Operand::Move(p.clone())], None, Op::Use { from: inner, to: inner }, span);
                    self.decl(g).view = Some(View::Shared);
                    g
                } else {
                    self.borrow(p, true, inner, inner, span).0
                };
                Items::Next(g, reuse)
            } else {
                self.emit(StmtKind::Read(p.clone()), span);
                let state = self.temp(Ty::USIZE, span);
                self.run(Run::Count { state, range: p, ty: inner }, span);
                Items::Numbers(state)
            }
        };
        let end = self.block_id();
        let first_inner = self.f().body.locals.len() as Local;
        let head = self.next_block();
        // Asking for the next item happens before the loop can end.
        let item = match &items {
            Items::Next(g, reuse) => Some({
                let generator = self.decl(*g).ty;
                let elem = match self.cx.i.kind(generator) {
                    TyKind::Adt(_, args) => args.first().copied().unwrap_or(Ty::ERROR),
                    _ => Ty::ERROR,
                };
                let item = self.temp(elem, pattern.span);
                let source = Place::of(*g);
                if *reuse {
                    // The next item may overwrite this one.
                    let loan = self.loan(source.clone(), true, span);
                    self.emit(StmtKind::Assign(Place::of(item), Rvalue::Borrow { place: source, edit: true, loan, how: How::Next }), span);
                } else {
                    let rv = Rvalue::Make { from: vec![Operand::Copy(source)], region: None, op: Op::Next(*g) };
                    self.emit(StmtKind::Assign(Place::of(item), rv), span);
                }
                (item, elem)
            }),
            _ => None,
        };
        match &items {
            Items::Elements(p, index) => {
                let mut sequence = p.clone();
                sequence.proj.pop();
                self.test(Test::Element { sequence, index: *index });
            }
            Items::Next(..) => self.test(Test::Has(item.unwrap().0)),
            Items::Numbers(_) => {}
        }
        let start = self.next_block();
        self.f().body.blocks[head].next.push(end);
        self.enter_loop(label, end, head, None);
        self.push_scope(End::Plain);
        let m = match &items {
            Items::Numbers(state) => {
                let ty = self.cx.i.is_std(ty, "Range").map_or(Ty::USIZE, |a| a[0]);
                let t = self.make(ty, Vec::new(), None, Op::Skip, span);
                self.f().body.blocks[head].test = Some(Test::Number { state: *state, item: t });
                Matched { place: Place::of(t), owned: true }
            }
            Items::Elements(p, _) => Matched { place: p.clone(), owned: false },
            Items::Next(g, _) => {
                let (item, elem) = item.unwrap();
                let view = if self.cx.trivial(elem) { None } else { self.decl(*g).view };
                self.decl(item).view = view;
                Matched { place: self.place_of(item), owned: view.is_none() }
            }
        };
        self.bind(pattern, &m, edit);
        let inner = self.f().body.locals.len() as Local;
        self.block(body, Mode::Own, None);
        let depth = self.f().scopes.len() - 1;
        self.leave(depth, closing(body));
        self.f().scopes.pop();
        self.goto(head);
        self.f().loops.pop();
        let last = self.f().body.blocks.len();
        if mode == LoopMode::Parallel {
            let index = if matches!(items, Items::Numbers(_)) { (first_inner..inner).collect() } else { Vec::new() };
            self.f().body.parallel.push(Parallel { blocks: start..last, first_inner, index });
        }
        self.f().cur = end;
        let _ = e;
    }

    // ---- Closures and tasks -----------------------------------------------

    fn lambda(&mut self, e: &Expr, params: &[LambdaParam], body: &Expr, escapes: bool) -> Local {
        let ty = self.ty(e);
        let TyKind::Fn(types, result) = self.cx.i.kind(ty) else { return self.constant(ty, e.span) };
        let region = self.f().region;
        let fails = match self.cx.i.kind(result) {
            TyKind::Fallible(_, errors) => errors,
            _ => Ty::NEVER,
        };
        self.open_frame(params.len() as u32, result, fails, e.span, region, false);
        let mut later = Vec::new();
        for (i, (p, (convention, ty))) in params.iter().zip(types.iter()).enumerate() {
            match &p.pattern.kind {
                PatternKind::Bind { name, .. } => {
                    self.parameter(i as u32, name.text.clone(), *convention, *ty, name.span);
                }
                _ => {
                    let l = self.parameter(i as u32, "".into(), *convention, *ty, p.pattern.span);
                    later.push((l, p, *convention));
                }
            }
        }
        for (l, p, convention) in later {
            let owned = convention == Convention::Move;
            let m = Matched { place: Place::of(l), owned };
            self.bind(&p.pattern, &m, convention == Convention::Edit);
        }
        let v = self.value_as(body, result, Mode::Own);
        self.set_return(v, body.span);
        self.close_closure(ty, e.span, escapes)
    }

    fn spawn(&mut self, e: &Expr, a: &Expr) -> Local {
        let ty = self.ty(e);
        let result = self.cx.i.is_std(ty, "Task").map_or(Ty::ERROR, |a| a[0]);
        // A region has no lock, so a task allocates on the heap.
        let fails = match self.cx.i.kind(result) {
            TyKind::Fallible(_, errors) => errors,
            _ => Ty::NEVER,
        };
        self.open_frame(0, result, fails, e.span, Origin::Heap, true);
        let v = self.value_as(a, result, Mode::Own);
        self.set_return(v, a.span);
        // Any function type will do: the value is only tracked, never called.
        let function = self.cx.i.make(TyKind::Fn(Rc::new([]), Ty::UNIT));
        let closure = self.close_closure(function, e.span, false);
        if self.f().closures.get(&closure).is_some_and(|c| c.summary.view) {
            let message = "the result of a task must be a value of its own, but this belongs to someone else";
            self.cx.error(a.span, message, Some("return a `copy`"), Vec::new());
        }
        let tasks = self.variable(TASKS);
        match tasks {
            Some(tasks) => {
                self.emit(StmtKind::Flow { from: vec![closure], origins: Vec::new(), to: tasks }, e.span);
            }
            None => {
                self.emit(StmtKind::MustOwn(closure, "this task may outlive the data it uses"), e.span);
            }
        }
        if let Some(t) = self.cx.not_sendable(result, &mut Vec::new()) {
            let shown = self.cx.i.show(t);
            self.cx.error(e.span, format!("the result contains a `{shown}`, which can't leave its task"), None, Vec::new());
        }
        self.make(ty, vec![Operand::Copy(Place::of(closure))], None, Op::Spawn { closure, tasks }, e.span)
    }

    /// The block of `thread.run`. It owns all that it uses, and runs only once.
    fn job(&mut self, e: &Expr, body: &Expr) -> Local {
        let (ty, span) = (self.ty(e), e.span);
        let TyKind::Fn(_, result) = self.cx.i.kind(ty) else { return self.constant(ty, span) };
        let fails = match self.cx.i.kind(result) {
            TyKind::Fallible(_, errors) => errors,
            _ => Ty::NEVER,
        };
        self.open_frame(0, result, fails, span, Origin::Heap, true);
        let v = self.value_as(body, result, Mode::Own);
        self.set_return(v, body.span);
        let closure = self.close_closure(ty, span, true);
        if self.f().closures.get(&closure).is_some_and(|c| c.summary.view) {
            let message = "the result of a job must be a value of its own, but this belongs to someone else";
            self.cx.error(body.span, message, Some("return a `copy`"), Vec::new());
        }
        self.emit(StmtKind::MustOwn(closure, "this job may outlive the data it uses"), span);
        if let Some(t) = self.cx.stays_here(result, Rule::Crosses, &mut Vec::new()) {
            let shown = self.cx.i.show(t);
            self.cx.error(span, format!("the result contains a `{shown}`, which can't go to another thread"), None, Vec::new());
        }
        closure
    }

    fn is_run(&self, callee: &Callee) -> bool {
        let Callee::Fn(f) = callee else { return false };
        let info = self.cx.i.p.func(*f);
        let module = self.cx.i.p.module(info.env.module);
        module.interface && &*info.sig.name == "run" && &*module.path == "std.thread"
    }

    /// Checks the finished closure body and captures what it uses.
    fn close_closure(&mut self, ty: Ty, span: Span, escapes: bool) -> Local {
        let Frame { mut body, captures, spawn, result, .. } = self.close_frame(Span { start: span.end.saturating_sub(1), end: span.end });
        body.closure = true;
        let params: Vec<Ty> = body.locals.iter().skip(1).take(body.params as usize).map(|l| l.ty).collect();
        let summary = crate::ownership::analyze(self.cx, &body);
        let uses = uses_of(&body);
        let mut from = Vec::new();
        let mut taken = Vec::new();
        for (outer, inner) in &captures {
            let decl = self.decl(*outer).clone();
            taken.push(Capture { outer: *outer, inner: *inner, how: CaptureHow::Share });
            if decl.kind == LocalKind::Tasks || &**decl.name.as_ref().unwrap_or(&"".into()) == TASKS {
                continue;
            }
            let how = &mut taken.last_mut().unwrap().how;
            let trivial = self.cx.trivial(decl.ty) && decl.view.is_none();
            let borrowed = matches!(decl.kind, LocalKind::Borrowed(_));
            if spawn && escapes {
                // It can't use what is borrowed anyway, which `MustOwn` reports.
                if (!borrowed || trivial) && let Some(t) = self.cx.stays_here(decl.ty, Rule::Crosses, &mut Vec::new()) {
                    let (name, shown) = (decl.name.clone().unwrap_or_default(), self.cx.i.show(t));
                    let message = format!("`{name}` contains a `{shown}`, which can't go to another thread");
                    self.cx.error(span, message, None, Vec::new());
                }
            } else if spawn && let Some(t) = self.cx.not_sendable(decl.ty, &mut Vec::new()) {
                let (name, shown) = (decl.name.clone().unwrap_or_default(), self.cx.i.show(t));
                let message = format!("`{name}` contains a `{shown}`, which can't be used by another task");
                self.cx.error(span, message, None, Vec::new());
            }
            let owned = decl.view.is_none() && !borrowed;
            if decl.view.is_some() || trivial && (!decl.mutable || escapes) {
                *how = CaptureHow::Copy;
            } else if escapes && owned {
                *how = CaptureHow::Take(vec![Vec::new()]);
            } else {
                let parts = uses.iter().filter(|(p, u)| p.local == *inner && *u == Use::Move);
                let parts: Vec<Vec<Proj>> = parts.map(|(p, _)| p.proj.clone()).collect();
                if !parts.is_empty() {
                    *how = CaptureHow::Take(parts);
                }
            }
            for (path, used) in uses.iter().filter(|(p, _)| p.local == *inner) {
                let place = Place { local: *outer, proj: path.proj.clone() };
                if trivial && (!decl.mutable || escapes) {
                    from.push(Operand::Copy(Place::of(*outer)));
                    break;
                }
                if escapes && owned {
                    let t = self.make(decl.ty, vec![Operand::Move(Place::of(*outer))], None, Op::Skip, span);
                    from.push(Operand::Copy(Place::of(t)));
                    break;
                }
                if *used == Use::Move {
                    let t = self.make(decl.ty, vec![Operand::Move(place)], None, Op::Skip, span);
                    if spawn {
                        self.emit(StmtKind::Send(t), span);
                    }
                    from.push(Operand::Copy(Place::of(t)));
                } else if decl.view.is_some() && *used == Use::Read {
                    from.push(Operand::Copy(Place::of(*outer)));
                } else {
                    let (t, _) = self.borrow_how(place, *used == Use::Edit, decl.ty, How::Skip, span);
                    from.push(Operand::Copy(Place::of(t)));
                }
            }
        }
        let code = ClosureCode { body, captures: taken, result, spawn };
        let f = self.make(ty, from, None, Op::Closure(Rc::new(code)), span);
        let outer: Vec<Local> = captures.iter().map(|c| c.0).collect();
        // What it stores in captured variables apart from its arguments
        let mut keeps_view = false;
        for (o, to) in &summary.flows {
            let Some(to) = to.checked_sub(summary.params).map(|i| outer[i as usize]) else { continue };
            let decl = self.decl(to).clone();
            let can_view = decl.kind != LocalKind::Tasks && self.cx.can_view(decl.ty);
            match o {
                Origin::Storage(i) if *i < summary.params => keeps_view |= can_view,
                Origin::Content(i) if *i < summary.params => {
                    let from = params.get(*i as usize).copied().unwrap_or(Ty::ERROR);
                    keeps_view |= can_view && self.cx.can_view(from);
                }
                Origin::Storage(_) | Origin::Content(_) | Origin::Loan(_) => {
                    self.emit(StmtKind::Flow { from: vec![f], origins: Vec::new(), to }, span);
                }
                region => {
                    self.emit(StmtKind::Flow { from: Vec::new(), origins: vec![*region], to }, span);
                }
            }
        }
        self.f().closures.insert(f, Closure { summary: Rc::new(summary), captures: outer, keeps_view, span });
        f
    }

    // ---- Calls ------------------------------------------------------------

    /// The summary of a function whose body is known.
    fn known_summary(&mut self, f: FnId) -> Option<Rc<Summary>> {
        let info = self.cx.i.p.func(f);
        if info.decl.body.is_none() || matches!(info.sig.owner, Owner::Ability(_)) {
            return None;
        }
        self.cx.used.insert(f);
        Some(self.cx.summaries.get(&f).cloned().unwrap_or_default())
    }

    /// What the signature alone promises, for library functions and abilities.
    /// `of_view`: the receiver is a view, or gives out views.
    fn declared_summary(&mut self, f: FnId, args: &[CallArg], params: &[ParamFact], of_view: bool, ty: Ty, span: Span) -> Rc<Summary> {
        let info = self.cx.i.p.func(f);
        let (sig, decl, info_module) = (info.sig.clone(), info.decl.clone(), info.env.module);
        let ret = sig.ret.unwrap_or(Ty::UNIT);
        let own = sig.self_convention.is_some() as usize;
        let named = |n: &str| match n {
            "self" if own == 1 => Some(0),
            _ => sig.params.iter().position(|p| *p.name == *n).map(|i| i + own),
        };
        let mut s = Summary { params: args.len() as u32, ..Summary::default() };
        s.from.insert(Origin::Ambient);
        let mentions = |b: &Builder, t: Ty, p: ParamId| b.cx.i.p.types.contains(t, &|k| *k == TyKind::Param(p));

        for i in 0..args.len() {
            s.from.insert(Origin::Content(i as u32));
        }
        if let Some(from) = &decl.from {
            s.view = true;
            for path in from {
                let Some(i) = named(&path[0].text) else { continue };
                let ty = params.get(i).map_or(Ty::ERROR, |p| p.declared);
                if !self.cx.is_pointer(ty) || self.cx.i.is_std(ret, "Stream").is_some() {
                    s.from.insert(Origin::Storage(i as u32));
                }
            }
        }
        // `next` on a generator of views gives a view, and so does `unwrap`
        // on an optional view: whatever comes out of the receiver.
        if own == 1
            && let TyKind::Adt(_, targs) = self.cx.i.kind(params.first().map_or(Ty::ERROR, |p| p.declared))
        {
            // The result of a job is always a value of its own.
            let job = params.first().is_some_and(|p| self.cx.i.is_std(p.declared, "Job").is_some());
            let inherits = of_view
                && !job
                && sig.self_convention != Some(Convention::Read)
                && targs.iter().any(|t| matches!(self.cx.i.kind(*t), TyKind::Param(p) if mentions(self, ret, p)));
            s.view |= inherits;
            if inherits && !self.cx.can_view(ret) {
                let shown = self.cx.i.show(ty);
                self.cx.error(
                    span,
                    format!("these are views of data that belongs to someone else, which a `{shown}` can't keep"),
                    Some("take copies first, with `.map(x => copy x)`"),
                    Vec::new(),
                );
                s.view = false;
            }
        }
        // The result of a closure argument decides if it is what comes out.
        for (i, a) in args.iter().enumerate() {
            let declared = params.get(i).map_or(Ty::ERROR, |p| p.declared);
            let TyKind::Fn(_, result) = self.cx.i.kind(declared) else { continue };
            let Some(c) = self.f().closures.get(&a.local).cloned() else { continue };
            let inside = match self.cx.i.kind(result) {
                TyKind::Fallible(t, _) => t,
                _ => result,
            };
            let inside = self.cx.i.is_option(inside).unwrap_or(inside);
            let TyKind::Param(p) = self.cx.i.kind(inside) else { continue };
            if !mentions(self, ret, p) {
                continue;
            }
            // The closure's argument is a part of the receiver. A view of it
            // may leave the call only if the receiver's parts outlive it.
            let of_param = c.summary.from.iter().any(|o| matches!(o, Origin::Storage(i) if *i < c.summary.params));
            let receiver_ty = params.first().map_or(Ty::ERROR, |p| p.declared);
            let parts_stay = decl.from.is_some()
                || of_view && (self.cx.is_generator(receiver_ty) || self.cx.i.is_option(receiver_ty).is_some());
            if of_param && !parts_stay {
                self.closure_returns_view(&c);
            }
            let from_self = params.first().is_some_and(|q| mentions(self, q.declared, p));
            if !from_self {
                s.view = c.summary.view;
            } else if s.view && !c.summary.view && !self.cx.trivial(ty) {
                self.cx.error(
                    c.span,
                    "this closure must return one of its parameters, not a new value",
                    Some("use `fold` to build up a new value"),
                    Vec::new(),
                );
            }
        }
        if matches!(sig.owner, Owner::Ability(_)) && !self.cx.i.p.module(info_module).interface {
            for (k, p) in params.iter().enumerate() {
                if p.convention == Convention::Edit && self.cx.can_allocate(p.ty) {
                    s.flows.insert((Origin::Ambient, k as u32));
                }
            }
        }
        // Taking a value over may mean keeping it.
        let keepers: Vec<u32> = {
            let edits: Vec<u32> =
                (0..params.len()).filter(|i| params[*i].convention == Convention::Edit).map(|i| i as u32).collect();
            if edits.is_empty() && own == 1 { vec![0] } else { edits }
        };
        for (i, p) in params.iter().enumerate() {
            for k in &keepers {
                let same = p.convention == Convention::Edit && params[*k as usize].declared == p.declared;
                if (p.convention == Convention::Move || same) && *k != i as u32 {
                    s.flows.insert((Origin::Content(i as u32), *k));
                }
            }
        }
        Rc::new(s)
    }

    fn unknown_summary(&mut self, params: &[ParamFact]) -> Summary {
        let mut s = unknown_call(params.len() as u32);
        for (k, p) in params.iter().enumerate().filter(|(_, p)| p.convention == Convention::Edit) {
            let holds = self.cx.can_view(p.ty);
            if self.cx.can_allocate(p.ty) {
                s.flows.insert((Origin::Ambient, k as u32));
            }
            for i in 0..=params.len() {
                let moved = params.get(i).is_some_and(|p| p.convention == Convention::Move);
                if i != k && (holds || moved) {
                    s.flows.insert((Origin::Content(i as u32), k as u32));
                    if holds {
                        s.flows.insert((Origin::Storage(i as u32), k as u32));
                    }
                }
            }
        }
        s
    }

    fn closure_returns_view(&mut self, c: &Closure) {
        self.cx.error(
            c.span,
            "this closure returns a view of its parameter, which ends with the call",
            Some("return a `copy`, or do the work inside the closure"),
            Vec::new(),
        );
    }

    fn call(&mut self, e: &Expr, callee: &Expr, args: &[Arg]) -> Local {
        let (ty, span) = (self.ty(e), e.span);
        let Some(fact) = self.cx.facts.calls.get(&e.id).cloned() else {
            for a in args {
                self.read(&a.value);
            }
            return self.constant(ty, span);
        };
        match fact.callee {
            Callee::Construct => return self.construct(e, &fact, args),
            Callee::Convert => {
                let v = self.own(&args[0].value, self.ty(&args[0].value), true);
                let from = self.decl(v).ty;
                let v = self.whole(v);
                return self.make(ty, vec![v], None, Op::Convert { from, to: ty }, span);
            }
            _ => {}
        }
        let known = match fact.callee {
            Callee::Fn(f) => self.known_summary(f),
            _ => None,
        };
        let count = fact.params.len();
        let mut slots: Vec<Option<Pending>> = (0..count).map(|_| None).collect();
        if fact.receiver {
            let base = match &callee.kind {
                ExprKind::Field { base, .. } => &**base,
                ExprKind::Index { base, .. } => match &base.kind {
                    ExprKind::Field { base, .. } => &**base,
                    _ => &**base,
                },
                _ => callee,
            };
            let storage = known.as_ref().is_some_and(|s| s.from.contains(&Origin::Storage(0)));
            let p = fact.params[0];
            slots[0] = Some(self.argument(base, p.convention, p, storage, false));
        }
        // The function value itself comes after its arguments.
        let function = (fact.callee == Callee::Value).then(|| {
            let v = self.value(callee, Mode::Look);
            (v, self.f().closures.get(&v).cloned())
        });
        let runs = self.is_run(&fact.callee);
        for (a, slot) in args.iter().zip(&fact.args) {
            let Some(i) = *slot else {
                self.read(&a.value);
                continue;
            };
            if runs && matches!(self.cx.i.kind(fact.params[i].ty), TyKind::Fn(..)) {
                if let ExprKind::Lambda { body, .. } = &a.value.kind {
                    slots[i] = Some(Pending::Ready(self.job(&a.value, body)));
                    continue;
                }
                let help = Some("write `thread.run { ... }`, and call the function there");
                self.cx.error(a.value.span, "the work of a job has to be a block", help, Vec::new());
            }
            let storage = known.as_ref().is_some_and(|s| s.from.contains(&Origin::Storage(i as u32)));
            let p = fact.params[i];
            slots[i] = Some(self.argument(&a.value, a.convention, p, storage, true));
        }
        let of_view = match slots.first() {
            Some(Some(Pending::Ready(l))) => self.decl(*l).view.is_some(),
            Some(Some(Pending::Borrow { place, .. })) => {
                self.decl(place.local).view.is_some() && !self.f().statics.contains(&place.local)
            }
            _ => false,
        };
        let mut given = Vec::new();
        for (i, s) in slots.into_iter().enumerate() {
            given.push(match s {
                None => {
                    let region = self.cx.can_allocate(fact.params[i].ty).then_some(self.f().region);
                    let op = match fact.callee {
                        Callee::Fn(f) => {
                            let own = self.cx.i.p.func(f).sig.self_convention.is_some() as usize;
                            Op::Default(f, (i - own) as u32)
                        }
                        _ => Op::Skip,
                    };
                    let local = self.make(fact.params[i].ty, Vec::new(), region, op, span);
                    CallArg { local, loan: None, target: None }
                }
                Some(Pending::Ready(local)) => CallArg { local, loan: None, target: None },
                Some(Pending::Borrow { place, edit, ty, from, by_ref, span }) => {
                    let target = Some(place.local);
                    let (local, loan) = self.borrow(place, edit, ty, from, span);
                    CallArg { local, loan: loan.filter(|_| by_ref), target }
                }
            });
        }
        let summary = match (&fact.callee, &function) {
            (Callee::Value, Some((f, closure))) => {
                given.push(CallArg { local: *f, loan: None, target: None });
                match closure {
                    Some(c) => c.summary.clone(),
                    None => Rc::new(self.unknown_summary(&fact.params)),
                }
            }
            (Callee::Fn(f), _) => match known {
                Some(s) => s,
                None => self.declared_summary(*f, &given, &fact.params, of_view, ty, span),
            },
            _ => Rc::default(),
        };
        // A closure may store its arguments in variables it captured.
        let mut closures: Vec<(Local, Closure)> = Vec::new();
        for g in &given {
            if let Some(c) = self.f().closures.get(&g.local).cloned() {
                closures.push((g.local, c));
            }
        }
        let user = matches!(fact.callee, Callee::Fn(f) if self.cx.i.p.func(f).decl.body.is_some());
        for (l, c) in closures {
            let called_here = function.as_ref().is_some_and(|(f, _)| *f == l);
            if user && !called_here {
                self.promise(&c);
            }
            for (o, to) in &c.summary.flows {
                let (Origin::Storage(i) | Origin::Content(i)) = o else { continue };
                if *i >= c.summary.params || *to < c.summary.params {
                    continue;
                }
                // A closure of an outer function leads to its captures itself.
                let to = c.captures.get((*to - c.summary.params) as usize).copied().unwrap_or(l);
                let from = given.iter().map(|g| g.local).filter(|g| *g != l).collect();
                self.emit(StmtKind::Flow { from, origins: Vec::new(), to }, span);
            }
        }
        let summary = self.without_closures(summary, &given, &fact.params);
        let copies = match fact.callee {
            Callee::Fn(f) => {
                let info = self.cx.i.p.func(f);
                let declared = match info.inferred {
                    Inferred::Done(ret, _) => ret,
                    _ => info.sig.ret.unwrap_or(Ty::UNIT),
                };
                self.cx.trivial(ty)
                    && !self.cx.mentions_view(declared)
                    && !matches!(self.cx.i.kind(declared), TyKind::RegionPtr(_))
            }
            _ => false,
        };
        if let (Callee::Fn(f), false) = (fact.callee, user) {
            let projects = self.cx.i.p.func(f).sig.projects && args.iter().any(|a| a.convention == Convention::Edit);
            let info = self.call_info(&fact, ty);
            let t = self.finish_call(ty, given, summary, copies, info, span);
            if projects {
                self.decl(t).view = Some(View::Edit);
            }
            return t;
        }
        let info = self.call_info(&fact, ty);
        self.finish_call(ty, given, summary, copies, info, span)
    }

    /// A function that calls an unknown closure must expect that data of the
    /// closure ends up in its `edit` parameters. Here the closure is known, and
    /// perhaps it doesn't do that.
    fn without_closures(&mut self, mut summary: Rc<Summary>, given: &[CallArg], params: &[ParamFact]) -> Rc<Summary> {
        for (n, g) in given.iter().enumerate() {
            let Some(c) = self.f().closures.get(&g.local) else { continue };
            if c.gives_away() {
                continue;
            }
            let from_it = |o: &Origin| matches!(o, Origin::Storage(i) | Origin::Content(i) if *i as usize == n);
            for (k, p) in params.iter().enumerate() {
                let gone = |(o, to): &(Origin, u32)| from_it(o) && *to as usize == k;
                // Otherwise the closure itself may be what is stored.
                if summary.flows.iter().any(gone) && !self.cx.can_store_function(p.ty, &mut Vec::new()) {
                    Rc::make_mut(&mut summary).flows.retain(|flow| !gone(flow));
                }
            }
        }
        summary
    }

    fn finish_call(
        &mut self,
        ty: Ty,
        args: Vec<CallArg>,
        summary: Rc<Summary>,
        copies: bool,
        info: CallInfo,
        span: Span,
    ) -> Local {
        let info = Rc::new(info);
        let out = self.temp(ty, span);
        let items = match self.cx.i.kind(ty) {
            TyKind::Adt(_, args) if self.cx.is_generator(ty) => args[0],
            _ => ty,
        };
        if summary.view && !self.cx.trivial(items) {
            self.decl(out).view = Some(View::Shared);
        }
        let region = self.f().region;
        self.emit(StmtKind::Assign(Place::of(out), Rvalue::Call { args, summary, region, copies, info }), span);
        if self.cx.i.shallow(ty) == Ty::NEVER {
            self.unreachable();
        }
        out
    }

    fn argument(&mut self, e: &Expr, written: Convention, p: ParamFact, storage: bool, needs_word: bool) -> Pending {
        let (ty, span) = (self.ty(e), e.span);
        // `f(edit ys)` to a function that hands out parts of its arguments
        let edit = matches!(p.convention, Convention::Edit | Convention::Out)
            || p.convention == Convention::Read && written == Convention::Edit;
        if edit {
            if self.is_slicing(e) {
                let place = self.slice_place(e);
                return Pending::Borrow { place, edit, ty: p.ty, from: p.ty, by_ref: false, span };
            }
            let place = self.changed(e);
            let (mut place, from) = self.adjust(place, ty, p.ty);
            let slice = matches!(self.cx.i.kind(ty), TyKind::Slice(_));
            if slice {
                place.proj.push(Proj::Deref(Pointer::View));
            }
            let by_ref = !slice && !self.becomes_view(ty, p.ty);
            return Pending::Borrow { place, edit, ty: p.ty, from, by_ref, span };
        }
        if p.convention == Convention::Move {
            // `users.get(a).unwrap()`: the optional value is a temporary, what
            // it leads to may be a view.
            let view_ok = !needs_word && (self.cx.is_generator(p.ty) || self.cx.i.is_option(p.ty).is_some());
            let explicit = written == Convention::Move;
            return Pending::Ready(self.own_or_view_word(e, p.ty, needs_word && !explicit, view_ok, explicit));
        }
        if let ExprKind::Lambda { params, body } = &e.kind {
            return Pending::Ready(self.lambda(e, params, body, false));
        }
        if self.becomes_view(ty, p.ty) {
            let place = self.inspect(e);
            let (place, from) = self.through(place, ty);
            return Pending::Borrow { place, edit, ty: p.ty, from, by_ref: false, span };
        }
        let trivial = self.cx.trivial(p.ty);
        if let Some(place) = self.place(e) {
            let (place, from) = self.adjust(place, ty, p.ty);
            if trivial && !storage {
                return Pending::Ready(self.copy_of(p.ty, place, from, span));
            }
            return Pending::Borrow { place, edit, ty: p.ty, from, by_ref: true, span };
        }
        let v = self.value(e, Mode::Look);
        let same = !matches!(self.cx.i.kind(ty), TyKind::RegionPtr(_)) && self.cx.i.is_std(ty, "Own").is_none();
        if (self.decl(v).view.is_some() || trivial && !storage) && same {
            return Pending::Ready(v);
        }
        let place = self.place_of(v);
        let (place, from) = self.adjust(place, ty, p.ty);
        Pending::Borrow { place, edit, ty: p.ty, from, by_ref: true, span }
    }

    /// Follows pointers if the parameter isn't one.
    fn adjust(&mut self, place: Place, from: Ty, to: Ty) -> (Place, Ty) {
        let pointer = |b: &mut Self, t: Ty| {
            matches!(b.cx.i.kind(t), TyKind::RegionPtr(_) | TyKind::RawPtr(..)) || b.cx.i.is_std(t, "Own").is_some()
        };
        if pointer(self, from) && !pointer(self, to) { self.through(place, from) } else { (place, from) }
    }

    fn construct(&mut self, e: &Expr, fact: &CallFact, args: &[Arg]) -> Local {
        let (ty, span) = (self.ty(e), e.span);
        let view_ok = self.cx.i.is_option(ty).is_some()
            || matches!(self.cx.i.kind(ty), TyKind::Adt(id, _) if self.cx.i.p.adt(id).decl.view);
        let mut parts = Vec::new();
        for (a, slot) in args.iter().zip(&fact.args) {
            let (want, declared) = match slot {
                Some(i) => (fact.params[*i].ty, fact.params[*i].declared),
                None => (ty, ty),
            };
            let word = a.convention != Convention::Move;
            let v = match &a.value.kind {
                ExprKind::Lambda { params, body } => self.lambda(&a.value, params, body, true),
                _ => self.own_or_view_word(&a.value, want, word, view_ok, a.convention == Convention::Move),
            };
            let stored = matches!(self.cx.i.kind(declared), TyKind::Fn(..)) && !view_ok;
            if stored {
                self.emit(StmtKind::MustOwn(v, "a stored closure can only use data that it owns"), a.value.span);
            }
            parts.push(Part { value: v, slot: *slot, ty: want, span: a.value.span });
        }
        let pack = match (self.cx.i.kind(ty), fact.variant) {
            (TyKind::Adt(id, _), Some(v)) => Pack::Variant(id, v),
            (TyKind::Adt(id, _), None) => Pack::Record(id),
            _ => Pack::Tuple,
        };
        self.assemble(ty, parts, None, pack, fact.params.len(), span)
    }

    fn own_or_view_word(&mut self, e: &Expr, want: Ty, needs_word: bool, view_ok: bool, explicit: bool) -> Local {
        if explicit && let Some(p) = self.place(e) {
            return self.take(e, p, Mode::Own, true);
        }
        self.own_or_view(e, want, needs_word, view_ok)
    }
}

/// A call of a function value that nothing is known about
fn unknown_call(params: u32) -> Summary {
    let mut s = Summary { params, ..Summary::default() };
    s.from.insert(Origin::Ambient);
    s.from.extend((0..=params).map(Origin::Content));
    s
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) enum Use {
    Read,
    Edit,
    Move,
}

/// Which parts of the captured variables a closure uses, and how.
pub(crate) fn uses_of(body: &Body) -> Vec<(Place, Use)> {
    let mut found: BTreeMap<(Local, Vec<Proj>), Use> = BTreeMap::new();
    let mut add = |p: &Place, u: Use| {
        let LocalKind::Borrowed(i) = body.locals[p.local as usize].kind else { return };
        if i < body.params {
            return;
        }
        let mut path = Vec::new();
        for step in &p.proj {
            match step {
                Proj::Index(_) | Proj::Variant(..) | Proj::Member(_) => break,
                Proj::Deref(Pointer::View | Pointer::Raw) => {
                    if u != Use::Read {
                        path.push(*step);
                    }
                    break;
                }
                _ => path.push(*step),
            }
        }
        let e = found.entry((p.local, path)).or_insert(u);
        *e = (*e).max(u);
    };
    for b in &body.blocks {
        for s in &b.stmts {
            match &s.kind {
                StmtKind::Assign(p, rv) => {
                    if !p.proj.is_empty() || matches!(body.locals[p.local as usize].kind, LocalKind::Borrowed(_)) {
                        add(p, Use::Edit);
                    }
                    match rv {
                        Rvalue::Make { from, .. } => {
                            for o in from {
                                match o {
                                    Operand::Copy(p) => add(p, Use::Read),
                                    Operand::Move(p) => add(p, Use::Move),
                                    Operand::Const => {}
                                }
                            }
                        }
                        Rvalue::Borrow { place, edit, .. } => add(place, if *edit { Use::Edit } else { Use::Read }),
                        Rvalue::Call { .. } => {}
                    }
                }
                StmtKind::Read(p) => add(p, Use::Read),
                _ => {}
            }
        }
    }
    // A part of something that is captured as a whole needs nothing more.
    let all: Vec<(Place, Use)> = found.into_iter().map(|((local, proj), u)| (Place { local, proj }, u)).collect();
    let mut out: Vec<(Place, Use)> = Vec::new();
    for (p, u) in all {
        match out.iter_mut().find(|(q, _)| q.local == p.local && p.proj.starts_with(&q.proj)) {
            Some((_, v)) => *v = (*v).max(u),
            None => out.push((p, u)),
        }
    }
    out
}

fn names_of(p: &Pattern, edit: bool, out: &mut Vec<(Name, bool)>) {
    match &p.kind {
        PatternKind::Bind { name, edit: e } => out.push((name.clone(), edit || *e)),
        PatternKind::As(inner, name) => {
            out.push((name.clone(), edit));
            names_of(inner, edit, out);
        }
        PatternKind::Path { args: Some(args), .. } | PatternKind::Tuple(args) | PatternKind::Slice(args) => {
            for a in args {
                match a {
                    PatArg::Pattern(_, q) => names_of(q, edit, out),
                    PatArg::Rest(Some(n), _) => out.push((n.clone(), edit)),
                    PatArg::Rest(None, _) => {}
                }
            }
        }
        // Every alternative binds the same names.
        PatternKind::Or(options) => names_of(&options[0], edit, out),
        _ => {}
    }
}

fn text_of(e: &Expr) -> Option<String> {
    match &e.kind {
        ExprKind::Name(n) => Some(n.to_string()),
        ExprKind::Field { base, name, optional: false } => Some(format!("{}.{}", text_of(base)?, name.text)),
        ExprKind::Index { base, args } => {
            let index = match &args[..] {
                [IndexArg::Expr(i)] => match &i.kind {
                    ExprKind::Int(n, _) => n.to_string(),
                    _ => text_of(i).unwrap_or("..".into()),
                },
                _ => "..".into(),
            };
            Some(format!("{}[{index}]", text_of(base)?))
        }
        _ => None,
    }
}

fn tail_span(b: &ast::Block) -> Span {
    match b.stmts.last() {
        Some(Stmt::Expr(e)) => e.span,
        _ => b.span,
    }
}

fn closing(b: &ast::Block) -> Span {
    Span { start: b.span.end.saturating_sub(1), end: b.span.end }
}
