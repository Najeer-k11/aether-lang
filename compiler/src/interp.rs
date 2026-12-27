//! Runs a checked program by following its control-flow graphs.
//!
//! This is the reference for what a program means, and an independent check
//! of the ownership checker: every access goes through checked pointers, so
//! a view that outlived its data stops the program with an internal error.

use std::cell::{Cell, RefCell};
use std::collections::{HashMap, VecDeque};
use std::rc::Rc;
use std::time::{Duration, Instant};

use crate::ast::{BinaryOp, Span, UnaryOp};
use crate::exhaust::Pat;
use crate::facts::*;
use crate::infer::Infer;
use crate::mir::*;
use crate::natives;
use crate::ownership::Code;
use crate::program::*;
use crate::types::*;
use crate::value::*;

/// Where `print` writes to
#[derive(Clone, Copy, PartialEq)]
pub enum Output {
    Direct,
    /// Returned in the `Outcome`, for tests
    Captured,
}

#[derive(Clone, Copy)]
pub struct Options {
    pub output: Output,
    /// For programs that nobody has read: a limit of about this many jumps
    /// and calls, little memory, no long waits, and no files or network.
    pub steps: Option<u64>,
}

#[derive(Clone, Debug, Default)]
pub struct Outcome {
    pub status: i32,
    pub stdout: String,
    pub stderr: String,
    pub trap: Option<Trap>,
}

#[derive(Clone, Debug)]
pub struct Trap {
    pub message: String,
    /// Function, module path and position, the innermost first
    pub stack: Vec<(String, String, Span)>,
    /// The program did something that the ownership checker should have ruled out.
    pub internal: bool,
}

/// Why a statement didn't finish
pub enum Stop {
    Trap(Box<Trap>),
    /// The task has to wait. The arguments are for the next attempt.
    Block(Wait, Vec<Value>),
    /// Call this function, then finish as `After` says.
    Call(Value, Vec<Value>, After),
    Exit(i32),
}

impl From<Fault> for Stop {
    fn from(f: Fault) -> Stop {
        let message = match f {
            Fault::Freed => "this uses data that was already freed",
            Fault::Gone => "this uses a value that was moved away or never set",
            Fault::Shape => "this looks for a part that the value doesn't have",
        };
        Stop::Trap(Box::new(Trap { message: message.into(), stack: Vec::new(), internal: true }))
    }
}

pub type Run<T> = Result<T, Stop>;

pub fn trap<T>(message: impl Into<String>) -> Run<T> {
    Err(Stop::Trap(Box::new(Trap { message: message.into(), stack: Vec::new(), internal: false })))
}

#[derive(Clone)]
pub enum Wait {
    Tasks(Vec<Rc<TaskResult>>),
    /// Until all of them are done, or one has failed
    Settled(Vec<Rc<TaskResult>>),
    /// Until there is room, or it is closed
    Room(Rc<Channel>),
    /// Until there is an item, or it is closed
    Item(Rc<Channel>),
    Unlocked(Rc<Object>),
    Until(Instant),
    /// Tries the operation again after a moment.
    Retry,
}

/// What happens to the result of a call before the caller gets it
#[derive(Clone)]
pub enum After {
    Nothing,
    /// `x?.f()`
    Some,
    Unlock(Rc<Object>),
    /// Fails with this value, whose type has the ability `TimeLimit`, when
    /// the time is up.
    Limit(Instant, Ty),
}

#[derive(Clone)]
enum Dest {
    Local(Local, After),
    /// The run loop ends and returns the value.
    Stop,
}

pub struct Frame {
    inst: Rc<Inst>,
    base: u32,
    block: usize,
    at: usize,
    dest: Dest,
    ambient: u32,
    regions: Vec<(u32, u32)>,
    /// The closure that runs here. What it captured has to outlive the frame.
    closure: Option<Rc<Function>>,
    pending: Option<(Rc<Native>, Vec<Value>, Local, After)>,
}

enum Source {
    Fn(Rc<Body>),
    Closure(Rc<ClosureCode>),
}

struct LocalInfo {
    ty: Ty,
    trivial: bool,
    view: bool,
    borrowed: bool,
    writes_through: bool,
}

/// A body with known type arguments
pub struct Inst {
    source: Source,
    map: HashMap<ParamId, Ty>,
    locals: Vec<LocalInfo>,
    name: Rc<str>,
    module: ModId,
    /// The `drop` of a type: its parameter isn't dropped a second time.
    is_drop: bool,
    types: RefCell<HashMap<Ty, Ty>>,
    closures: RefCell<HashMap<usize, Rc<Inst>>>,
    calls: RefCell<HashMap<usize, Target>>,
}

impl Inst {
    fn body(&self) -> &Body {
        match &self.source {
            Source::Fn(b) => b,
            Source::Closure(c) => &c.body,
        }
    }
}

/// A library function with known type arguments
pub struct Native {
    pub f: natives::NativeFn,
    pub name: String,
    pub types: HashMap<ParamId, Ty>,
    pub params: Vec<Ty>,
    pub result: Ty,
}

#[derive(Clone)]
enum Target {
    Body(Rc<Inst>),
    Native(Rc<Native>),
}

/// What a place turns out to be
pub enum Loc {
    Cell(Ptr),
    Span(Ptr, usize, usize),
    /// Computed, such as a length
    Value(Value),
}

enum Step {
    Next,
    /// Another frame is on top now.
    Switch,
    Yield(Value),
}

enum Flow {
    Done(Value),
    Yield(Value),
    /// The task has run for a while; others get their turn.
    Pause,
}

struct Task {
    frames: Vec<Frame>,
    wait: Option<Wait>,
    result: Rc<TaskResult>,
    /// The frames from this one on will be taken down as soon as the tasks
    /// that they started are done.
    stopping: Option<usize>,
}

pub struct Interp {
    pub p: Program,
    pub heap: Heap,
    pub args: Vec<String>,
    pub started: Instant,
    options: Options,
    steps: u64,
    stack: usize,
    stdout: String,
    stderr: String,
    fns: HashMap<FnId, Rc<Body>>,
    values: HashMap<ConstId, Rc<Body>>,
    fields: HashMap<(TypeId, u32), Rc<Body>>,
    params: HashMap<(FnId, u32), Rc<Body>>,
    frames: Vec<Frame>,
    span: Span,
    nested: usize,
    fuel: u32,
    /// With the thread, for each `static var`
    statics: HashMap<(ConstId, TypeArgs, usize), Ptr>,
    /// The job that runs now, or 0. Each one counts as a thread.
    thread: usize,
    literals: HashMap<Rc<str>, Ptr>,
    byte_literals: HashMap<Rc<[u8]>, Ptr>,
    insts: HashMap<(FnId, TypeArgs), Target>,
    trivial: HashMap<Ty, bool>,
    drops: HashMap<Ty, bool>,
    /// Contents of the regions, in order. Region 0 is the heap.
    regions: Vec<Option<Vec<(Ptr, Ty)>>>,
    spawned: Vec<Task>,
    next_task: usize,
    /// Which arguments of the current call of `zip` are marked `edit`
    pub edits: u32,
}

const SLICE: u32 = 20_000;
/// Variables of all calls that haven't returned: about half a gigabyte
const MAX_STACK: usize = 8_000_000;
const MAX_NESTED: usize = 4_000;

pub fn run(p: Program, code: Code, args: Vec<String>, options: Options) -> Outcome {
    fn shared<K: std::hash::Hash + Eq>(m: HashMap<K, Body>) -> HashMap<K, Rc<Body>> {
        m.into_iter().map(|(k, b)| (k, Rc::new(b))).collect()
    }
    let mut m = Interp {
        p,
        heap: Heap::default(),
        args,
        started: Instant::now(),
        options,
        steps: 0,
        stack: 0,
        stdout: String::new(),
        stderr: String::new(),
        fns: shared(code.fns),
        values: shared(code.consts),
        fields: shared(code.fields),
        params: shared(code.params),
        frames: Vec::new(),
        span: Span::default(),
        nested: 0,
        fuel: SLICE,
        statics: HashMap::new(),
        thread: 0,
        literals: HashMap::new(),
        byte_literals: HashMap::new(),
        insts: HashMap::new(),
        trivial: HashMap::new(),
        drops: HashMap::new(),
        regions: vec![Some(Vec::new())],
        spawned: Vec::new(),
        next_task: 0,
        edits: 0,
    };
    let result = m.main();
    let mut outcome = Outcome::default();
    match result {
        Ok(()) => {}
        Err(Stop::Exit(status)) => outcome.status = status,
        Err(Stop::Trap(t)) => {
            outcome.status = 101;
            outcome.trap = Some(*t);
        }
        Err(Stop::Block(..) | Stop::Call(..)) => unreachable!("only library functions stop like this"),
    }
    m.flush();
    outcome.stdout = std::mem::take(&mut m.stdout);
    outcome.stderr = std::mem::take(&mut m.stderr);
    if options.output == Output::Direct {
        // The process ends now, so taking everything apart is wasted time.
        std::mem::forget(m);
    }
    outcome
}

impl Interp {
    fn main(&mut self) -> Run<()> {
        let found = (0..self.p.fns.len() as u32).map(FnId).find(|f| {
            let info = self.p.func(*f);
            &*info.sig.name == "main"
                && info.sig.owner == Owner::None
                && info.sig.params.is_empty()
                && !self.p.module(info.env.module).interface
        });
        let Some(f) = found else { return trap("the program has no function `main`") };
        let Target::Body(inst) = self.target(f, &[].into())? else { return trap("`main` has no body") };
        let errors = match self.p.func(f).inferred {
            Inferred::Done(_, e) => e,
            _ => self.p.func(f).sig.errors.unwrap_or(Ty::NEVER),
        };
        self.push(inst, Vec::new(), Dest::Stop, 0, Vec::new())?;
        let result = self.schedule();
        let v = self.traced(result)?;
        if let Value::Fail(e) = v {
            let mut text = String::new();
            self.debug(&e, errors, &mut text)?;
            self.print(&format!("error: {text}\n"), true);
            return Err(Stop::Exit(1));
        }
        Ok(())
    }

    /// Adds the call stack to a trap.
    fn traced<T>(&mut self, r: Run<T>) -> Run<T> {
        r.map_err(|e| match e {
            Stop::Trap(mut t) => {
                if t.stack.is_empty() {
                    for (i, f) in self.frames.iter().rev().take(20).enumerate() {
                        let span = if i == 0 { self.span } else { f.span_before() };
                        t.stack.push((f.inst.name.to_string(), self.p.module(f.inst.module).path.to_string(), span));
                    }
                }
                Stop::Trap(t)
            }
            e => e,
        })
    }

    pub fn print(&mut self, text: &str, error: bool) {
        let buffer = if error { &mut self.stderr } else { &mut self.stdout };
        buffer.push_str(text);
        if self.options.output == Output::Direct && (error || buffer.len() > 1 << 16) {
            self.flush();
        }
    }

    pub fn flush(&mut self) {
        use std::io::Write;
        if self.options.output == Output::Direct {
            // A closed pipe isn't the program's fault.
            let _ = std::io::stdout().write_all(std::mem::take(&mut self.stdout).as_bytes());
            let _ = std::io::stdout().flush();
            let _ = std::io::stderr().write_all(std::mem::take(&mut self.stderr).as_bytes());
        }
    }

    fn count_steps(&mut self, n: u64) -> Run<()> {
        self.steps += n;
        match self.options.steps {
            Some(limit) if self.steps > limit => trap("the limit of steps is reached"),
            _ => Ok(()),
        }
    }

    /// Stops the program before it asks for absurd amounts of memory. With a
    /// limit of steps, many large blocks count as well.
    pub fn room(&mut self, count: usize) -> Run<()> {
        let most = if self.options.steps.is_some() { 1 << 16 } else { 1 << 32 };
        if count > most {
            return trap(format!("there is no memory for {count} elements"));
        }
        self.count_steps(count as u64 / 16)
    }

    // ---- Types ------------------------------------------------------------

    pub fn infer(&mut self) -> Infer<'_> {
        let env = Env { module: ModId(0), params: Rc::new([]), self_ty: None, ability: None, block: None };
        Infer::new(&mut self.p, env)
    }

    pub fn kind(&self, t: Ty) -> &TyKind {
        self.p.types.kind(t)
    }

    pub fn std_args(&mut self, t: Ty, name: &str) -> Option<Rc<[Ty]>> {
        self.infer().is_std(t, name)
    }

    pub fn subst(&mut self, t: Ty, map: &HashMap<ParamId, Ty>) -> Ty {
        let t = self.p.types.subst(t, map);
        self.infer().full(t)
    }

    fn ty(&mut self, inst: &Inst, t: Ty) -> Ty {
        if inst.map.is_empty() {
            return t;
        }
        if let Some(t) = inst.types.borrow().get(&t) {
            return *t;
        }
        let new = self.subst(t, &inst.map);
        inst.types.borrow_mut().insert(t, new);
        new
    }

    pub fn is_trivial(&mut self, t: Ty) -> bool {
        if let Some(b) = self.trivial.get(&t) {
            return *b;
        }
        let b = match self.kind(t).clone() {
            TyKind::Fallible(a, b) => self.is_trivial(a) && self.is_trivial(b),
            TyKind::ErrorSet(ts) => ts.iter().all(|t| self.is_trivial(*t)),
            TyKind::Fn(..) => true,
            _ => self.infer().is_trivial(t),
        };
        self.trivial.insert(t, b);
        b
    }

    fn instance(&mut self, source: Source, map: HashMap<ParamId, Ty>, name: Rc<str>, module: ModId, is_drop: bool) -> Rc<Inst> {
        let mut inst = Inst {
            source,
            map,
            locals: Vec::new(),
            name,
            module,
            is_drop,
            types: RefCell::default(),
            closures: RefCell::default(),
            calls: RefCell::default(),
        };
        let decls: Vec<(Ty, bool, LocalKind)> =
            inst.body().locals.iter().map(|l| (l.ty, l.view.is_some(), l.kind)).collect();
        for (ty, view, kind) in decls {
            let ty = self.ty(&inst, ty);
            let borrowed = matches!(kind, LocalKind::Borrowed(_));
            let generator = self.std_args(ty, "Generator").is_some() || self.std_args(ty, "Stream").is_some();
            inst.locals.push(LocalInfo {
                ty,
                trivial: self.is_trivial(ty),
                view: view && !generator,
                borrowed,
                writes_through: borrowed && !view,
            });
        }
        Rc::new(inst)
    }

    /// The body or library function that runs for `f` with these types.
    fn target(&mut self, f: FnId, types: &TypeArgs) -> Run<Target> {
        let key = (f, types.clone());
        if let Some(t) = self.insts.get(&key) {
            return Ok(t.clone());
        }
        let map: HashMap<ParamId, Ty> = types.iter().copied().collect();
        let info = self.p.func(f);
        let (sig, module) = (info.sig.clone(), info.env.module);
        let target = if let Owner::Ability(a) = sig.owner {
            let self_ty = map.get(&self.p.ability(a).self_param).copied().unwrap_or(Ty::ERROR);
            let params = self.p.ability(a).params.clone();
            let args: Vec<Ty> = params.iter().map(|p| map.get(p).copied().unwrap_or(Ty::ERROR)).collect();
            let found = self.infer().known_impl(self_ty, a, &args);
            let method = found.and_then(|(i, types)| Some((*self.p.impl_(i).fns.get(&sig.name)?, types)));
            if let Some((g, types)) = method {
                let mut types: HashMap<ParamId, Ty> = types.into_iter().collect();
                // The method's own parameters are the same, in this order.
                let other = self.p.func(g).sig.clone();
                for (a, b) in sig.generics[sig.outer..].iter().zip(&other.generics[other.outer..]) {
                    types.insert(*b, map.get(a).copied().unwrap_or(Ty::ERROR));
                }
                let mut list: Vec<(ParamId, Ty)> = types.into_iter().collect();
                list.sort_unstable();
                self.target(g, &list.into())?
            } else if let Some(b) = self.fns.get(&f).cloned() {
                Target::Body(self.instance(Source::Fn(b), map, sig.name.clone(), module, false))
            } else {
                let ability = self.p.ability(a).name.clone();
                self.native(f, natives::find_ability(&ability, &sig.name), format!("{ability}.{}", sig.name), map)?
            }
        } else if let Some(b) = self.fns.get(&f).cloned() {
            let is_drop = matches!(sig.owner, Owner::Impl(i)
                if self.p.impl_(i).ability.as_ref().is_some_and(|(a, _)| *a == self.p.lang_ability("Drop")));
            Target::Body(self.instance(Source::Fn(b), map, sig.name.clone(), module, is_drop))
        } else {
            let owner = match sig.owner {
                Owner::Impl(i) => self.p.impl_(i).ty,
                _ => Ty::ERROR,
            };
            let owner = match self.kind(owner).clone() {
                TyKind::Error => self.p.module(module).path.to_string(),
                TyKind::Adt(id, _) => {
                    let name = self.p.adt(id).name.to_string();
                    let path = self.p.module(self.p.adt(id).env.module).path.to_string();
                    // `Error` and the like exist in several modules.
                    if &*name == "Error" { format!("{path}.{name}") } else { name }
                }
                TyKind::Param(p) => {
                    let bound = self.p.param(p).bounds.first().map(|b| b.0);
                    bound.map_or(String::new(), |b| self.p.ability(b).name.to_string())
                }
                TyKind::Slice(_) => "slice".into(),
                TyKind::RawPtr(..) => "pointer".into(),
                TyKind::Simd(..) => "simd".into(),
                TyKind::Mask(_) => "mask".into(),
                _ => self.p.show(owner),
            };
            self.native(f, natives::find(&owner, &sig.name), format!("{owner}.{}", sig.name), map)?
        };
        self.insts.insert(key, target.clone());
        Ok(target)
    }

    fn native(&mut self, f: FnId, found: Option<natives::NativeFn>, name: String, map: HashMap<ParamId, Ty>) -> Run<Target> {
        let outside = ["std.fs", "std.env", "File.", "Tcp"].iter().any(|o| name.starts_with(o));
        if self.options.steps.is_some() && outside {
            return trap(format!("`{name}` isn't allowed here"));
        }
        if self.p.func(f).decl.foreign.is_some() {
            return trap(format!("`{name}` is a C function, and calling those isn't available in the interpreter yet"));
        }
        let Some(found) = found else {
            return trap(format!("the library function `{name}` isn't available in the interpreter yet"));
        };
        let info = self.p.func(f);
        let (sig, self_ty) = (info.sig.clone(), info.env.self_ty);
        let mut params: Vec<Ty> = Vec::new();
        if sig.self_convention.is_some() {
            params.push(self_ty.unwrap_or(Ty::ERROR));
        }
        params.extend(sig.params.iter().map(|p| p.ty));
        let params = params.into_iter().map(|t| self.subst(t, &map)).collect();
        let result = self.subst(sig.ret.unwrap_or(Ty::UNIT), &map);
        Ok(Target::Native(Rc::new(Native { f: found, name, types: map, params, result })))
    }

    // ---- Frames and the run loop ------------------------------------------

    fn f(&mut self) -> &mut Frame {
        self.frames.last_mut().unwrap()
    }

    fn push(&mut self, inst: Rc<Inst>, args: Vec<Value>, dest: Dest, ambient: u32, regions: Vec<(u32, u32)>) -> Run<()> {
        self.stack += inst.locals.len() + 8;
        let most = if self.options.steps.is_some() { MAX_STACK / 100 } else { MAX_STACK };
        if self.stack > most {
            return trap("the stack is full: the calls are nested too deeply");
        }
        let base = self.heap.reserve(inst.locals.len());
        for (i, a) in args.into_iter().enumerate() {
            *self.heap.slot_mut(base + 1 + i as u32) = a;
        }
        self.frames.push(Frame { inst, base, block: 0, at: 0, dest, ambient, regions, closure: None, pending: None });
        Ok(())
    }

    fn leave(&mut self, f: &Frame) {
        self.stack -= f.inst.locals.len() + 8;
        self.heap.release(f.base, f.inst.locals.len());
    }

    /// Calls a function value and waits for its result.
    pub fn invoke(&mut self, f: &Value, args: Vec<Value>) -> Run<Value> {
        match self.heap.look(f)?.clone() {
            Value::Fn(f) => match &*f {
                Function::Item(f, types) => self.call(*f, types, args),
                Function::Closure { .. } => {
                    self.enter_closure(&f, args, Dest::Stop)?;
                    self.finish()
                }
            },
            _ => Err(Fault::Shape.into()),
        }
    }

    pub fn call(&mut self, f: FnId, types: &TypeArgs, args: Vec<Value>) -> Run<Value> {
        match self.target(f, types)? {
            Target::Body(inst) => {
                let ambient = self.frames.last().map_or(0, |f| f.ambient);
                self.push(inst, args, Dest::Stop, ambient, Vec::new())?;
                self.finish()
            }
            Target::Native(n) => match (n.f)(self, &n, args) {
                Err(Stop::Call(f, args, after @ (After::Nothing | After::Unlock(_)))) => {
                    let v = self.invoke(&f, args);
                    if let After::Unlock(o) = after
                        && let Object::Lock(.., held) = &*o
                    {
                        held.set(false);
                    }
                    v
                }
                Err(Stop::Block(..) | Stop::Call(..)) => Self::cannot_wait(),
                other => other,
            },
        }
    }

    /// The method of an ability, for a type that has it.
    pub fn call_ability(&mut self, ability: AbilityId, name: &str, ty: Ty, args: Vec<Value>) -> Run<Value> {
        let info = self.p.ability(ability);
        let (Some(f), param) = (info.fns.get(name).copied(), info.self_param) else { return Err(Fault::Shape.into()) };
        self.call(f, &[(param, ty)].into(), args)
    }

    fn cannot_wait<T>() -> Run<T> {
        trap("waiting inside a function that the library calls isn't possible in the interpreter yet")
    }

    /// Runs the frame on top to its end.
    fn finish(&mut self) -> Run<Value> {
        if self.nested >= MAX_NESTED {
            return trap("the stack is full: the calls are nested too deeply");
        }
        self.nested += 1;
        let r = self.run();
        self.nested -= 1;
        match r {
            Ok(Flow::Done(v) | Flow::Yield(v)) => Ok(v),
            Ok(Flow::Pause) => unreachable!("only the outermost loop pauses"),
            Err(Stop::Block(..)) => {
                let r = Self::cannot_wait();
                self.traced(r)
            }
            Err(e) => self.traced(Err(e)),
        }
    }

    fn enter_closure(&mut self, f: &Rc<Function>, args: Vec<Value>, dest: Dest) -> Run<()> {
        let Function::Closure { inst, captures, ambient, regions, .. } = &**f else { return Err(Fault::Shape.into()) };
        self.push(inst.clone(), args, dest, *ambient, regions.clone())?;
        self.f().closure = Some(f.clone());
        let base = self.f().base;
        for (local, v) in captures {
            *self.heap.slot_mut(base + local) = v.clone();
        }
        Ok(())
    }

    fn run(&mut self) -> Run<Flow> {
        loop {
            let inst = self.f().inst.clone();
            let body = inst.body();
            if let Some((n, args, out, after)) = self.f().pending.take()
                && let Step::Switch = self.call_native(&n, args, out, after)?
            {
                continue;
            }
            let (mut block, mut at, base) = (self.f().block, self.f().at, self.f().base);
            'frame: loop {
                let b = &body.blocks[block];
                while let Some(s) = b.stmts.get(at) {
                    self.span = s.span;
                    at += 1;
                    self.f().at = at;
                    match self.step(&inst, base, s)? {
                        Step::Next => {}
                        Step::Switch => break 'frame,
                        Step::Yield(v) => return Ok(Flow::Yield(v)),
                    }
                }
                if b.returns {
                    let mut v = std::mem::replace(self.heap.slot_mut(base), Value::Gone);
                    // Nothing assigns the result of a function that has none.
                    if matches!(v, Value::Gone) && self.is_unit(inst.locals[0].ty) {
                        v = Value::Unit;
                    }
                    if let Some(v) = self.pop(v)? {
                        return Ok(Flow::Done(v));
                    }
                    break 'frame;
                }
                block = self.choose(&inst, base, b)?;
                at = 0;
                let f = self.frames.last_mut().unwrap();
                f.block = block;
                f.at = 0;
                if self.fuel == 0 {
                    self.fuel = SLICE;
                    self.count_steps(SLICE as u64)?;
                    if self.nested == 0 {
                        return Ok(Flow::Pause);
                    }
                } else {
                    self.fuel -= 1;
                }
            }
        }
    }

    fn is_unit(&self, ty: Ty) -> bool {
        match *self.kind(ty) {
            TyKind::Fallible(t, _) => self.is_unit(t),
            _ => ty == Ty::UNIT,
        }
    }

    /// Ends the frame on top. Returns the value if nobody below waits for it.
    fn pop(&mut self, v: Value) -> Run<Option<Value>> {
        let f = self.frames.pop().unwrap();
        self.leave(&f);
        if let Some(c) = f.closure {
            self.free(Value::Fn(c))?;
        }
        match f.dest {
            Dest::Stop => Ok(Some(v)),
            Dest::Local(l, after) => {
                self.deliver(l, after, v)?;
                Ok(None)
            }
        }
    }

    fn deliver(&mut self, out: Local, after: After, v: Value) -> Run<()> {
        let v = match after {
            After::Nothing | After::Limit(..) => v,
            After::Some => match v {
                Value::Fail(_) => v,
                v => Value::option(Some(v)),
            },
            After::Unlock(o) => {
                if let Object::Lock(.., held) = &*o {
                    held.set(false);
                }
                v
            }
        };
        let (inst, base) = (self.f().inst.clone(), self.f().base);
        self.set_local(&inst, base, out, v)
    }

    // ---- Tasks ------------------------------------------------------------

    /// Runs the tasks in turn until the first one is done.
    fn schedule(&mut self) -> Run<Value> {
        let result = Rc::new(TaskResult {
            id: 0,
            value: RefCell::new(None),
            done: Cell::new(false),
            cancelled: Cell::new(false),
            job: Cell::new(false),
            thread: Cell::new(0),
            ty: Ty::UNIT,
        });
        let mut tasks = vec![Task { frames: std::mem::take(&mut self.frames), wait: None, result, stopping: None }];
        loop {
            let mut progress = false;
            let mut i = 0;
            while i < tasks.len() {
                let expired = self.expired(&tasks[i]);
                let ready = tasks[i].wait.as_ref().is_none_or(|w| self.ready(w));
                let retry = matches!(tasks[i].wait, Some(Wait::Retry));
                let stop = match tasks[i].stopping {
                    _ if tasks[i].result.cancelled.get() => Some(0),
                    Some(depth) => Some(depth),
                    None if !ready || retry => expired,
                    None => None,
                };
                if !ready && stop.is_none() {
                    i += 1;
                    continue;
                }
                if let Some(depth) = stop {
                    tasks[i].stopping = stop;
                    let children = self.children(&tasks[i].frames[depth..]);
                    if !children.is_empty() {
                        for c in children {
                            progress |= !c.cancelled.replace(true);
                        }
                        i += 1;
                        continue;
                    }
                }
                tasks[i].stopping = None;
                self.frames = std::mem::take(&mut tasks[i].frames);
                self.thread = tasks[i].result.thread.get();
                if tasks[i].result.cancelled.get() {
                    while let Some(f) = self.frames.pop() {
                        self.unwind(f)?;
                    }
                    tasks[i].result.done.set(true);
                    let task = tasks.remove(i);
                    Self::end_loose(&task.result, &tasks);
                    progress = true;
                    continue;
                }
                if let Some(depth) = stop {
                    self.time_out(depth)?;
                }
                let r = self.run();
                match r {
                    Ok(Flow::Done(v)) => {
                        let task = tasks.remove(i);
                        task.result.done.set(true);
                        progress = true;
                        if task.result.id == 0 {
                            return Ok(v);
                        }
                        *task.result.value.borrow_mut() = Some(v);
                        tasks.append(&mut self.spawned);
                        Self::end_loose(&task.result, &tasks);
                        if Rc::strong_count(&task.result) == 1 {
                            let r = self.forget(&task.result, task.result.job.get());
                            self.traced(r)?;
                        }
                        tasks.append(&mut self.spawned);
                        continue;
                    }
                    Ok(Flow::Yield(_)) => return Err(Fault::Shape.into()),
                    Ok(Flow::Pause) => {
                        tasks[i].wait = None;
                        progress = true;
                    }
                    Err(Stop::Block(w, _)) => {
                        progress |= !(retry && matches!(w, Wait::Retry));
                        tasks[i].wait = Some(w);
                    }
                    Err(e) => return self.traced(Err(e)),
                }
                tasks[i].frames = std::mem::take(&mut self.frames);
                tasks.append(&mut self.spawned);
                i += 1;
            }
            if progress {
                continue;
            }
            // Nobody could go on: wait for time to pass or for the network.
            self.flush();
            let polls = tasks.iter().any(|t| matches!(t.wait, Some(Wait::Retry)));
            let times = tasks.iter().filter_map(|t| {
                let limit = t.frames.iter().filter_map(Frame::limit).min();
                match t.wait {
                    Some(Wait::Until(w)) => Some(limit.map_or(w, |l| l.min(w))),
                    _ => limit,
                }
            });
            let left = times.min().map(|t| t.saturating_duration_since(Instant::now()));
            if self.options.steps.is_some() && left.is_some_and(|l| l > Duration::from_millis(100)) {
                return trap("waiting this long isn't allowed here");
            }
            match (polls, left) {
                (true, left) => std::thread::sleep(left.unwrap_or(Duration::MAX).min(Duration::from_millis(1))),
                (false, Some(left)) => std::thread::sleep(left),
                (false, None) => {
                    self.frames = std::mem::take(&mut tasks[0].frames);
                    return trap("every task is waiting for another one, so none can go on");
                }
            }
        }
    }

    /// The tasks that a job has started end with it.
    fn end_loose(job: &TaskResult, tasks: &[Task]) {
        for t in tasks.iter().filter(|t| job.job.get() && t.result.thread.get() == job.id) {
            t.result.cancelled.set(true);
        }
    }

    fn ready(&self, w: &Wait) -> bool {
        match w {
            Wait::Tasks(ts) => ts.iter().all(|t| t.done.get()),
            Wait::Settled(ts) => ts.iter().all(|t| t.done.get()) || ts.iter().any(|t| t.failed()),
            Wait::Room(c) => c.closed.get() || c.items.borrow().len() < c.capacity,
            Wait::Item(c) => c.closed.get() || !c.items.borrow().is_empty(),
            Wait::Unlocked(o) => !matches!(&**o, Object::Lock(.., held) if held.get()),
            Wait::Until(t) => *t <= Instant::now(),
            Wait::Retry => true,
        }
    }

    /// The outermost call whose time is up
    fn expired(&self, t: &Task) -> Option<usize> {
        let now = Instant::now();
        t.frames.iter().position(|f| f.limit().is_some_and(|l| l <= now))
    }

    /// Takes down the frames of a call whose time is up. Its result is an error.
    fn time_out(&mut self, depth: usize) -> Run<()> {
        let mut dest = None;
        while self.frames.len() > depth {
            let f = self.frames.pop().unwrap();
            dest = Some(f.dest.clone());
            self.unwind(f)?;
        }
        let Some(Dest::Local(out, After::Limit(_, error))) = dest else { return Err(Fault::Shape.into()) };
        self.f().pending = None;
        let limit = (0..self.p.abilities.len() as u32).map(AbilityId).find(|a| {
            let info = self.p.ability(*a);
            &*info.name == "TimeLimit" && self.p.module(info.env.module).interface
        });
        let e = self.call_ability(limit.ok_or(Fault::Shape)?, "timed_out", error, Vec::new())?;
        self.deliver(out, After::Nothing, Value::fail(e))
    }

    /// The tasks that these frames started and that aren't done
    fn children(&self, frames: &[Frame]) -> Vec<Rc<TaskResult>> {
        let mut all = Vec::new();
        for f in frames {
            for (i, l) in f.inst.body().locals.iter().enumerate().filter(|(_, l)| l.kind == LocalKind::Tasks) {
                let _ = l;
                all.extend(Self::tasks_in(self.heap.slot(f.base + i as u32)).into_iter().filter(|t| !t.done.get()));
            }
        }
        all
    }

    fn tasks_in(list: &Value) -> Vec<Rc<TaskResult>> {
        let Value::List(list) = list else { return Vec::new() };
        let task = |v: &Value| match v {
            Value::Object(o) => match &**o {
                Object::Task(t) => Some(t.clone()),
                _ => None,
            },
            _ => None,
        };
        list.iter().filter_map(task).collect()
    }

    /// Nobody can get the result of this task any more.
    fn forget(&mut self, t: &TaskResult, quiet: bool) -> Run<()> {
        let v = t.value.borrow_mut().take();
        if let (false, Some(Value::Fail(e)), TyKind::Fallible(_, error)) = (quiet, &v, self.kind(t.ty)) {
            let (e, error) = (e.clone(), *error);
            let mut text = String::new();
            self.debug(&e, error, &mut text)?;
            return trap(format!("a task failed, but nobody joined it: {text}"));
        }
        v.map_or(Ok(()), |v| self.destroy(v, t.ty))
    }

    /// Lets go of the tasks of a `scope`, which are all done.
    fn release(&mut self, slot: u32, quiet: bool) -> Run<()> {
        let list = std::mem::replace(self.heap.slot_mut(slot), Value::List(Vec::new()));
        for t in Self::tasks_in(&list) {
            // One for the task, one here, and one in the list
            let Value::List(all) = &list else { continue };
            let last = all.iter().any(|v| matches!(v, Value::Object(o) if Rc::strong_count(o) == 1
                && matches!(&**o, Object::Task(x) if Rc::ptr_eq(x, &t))));
            if last {
                self.forget(&t, quiet)?;
            }
        }
        Ok(())
    }

    fn unwind(&mut self, mut f: Frame) -> Run<()> {
        if let Some((n, args, ..)) = f.pending.take()
            && n.name.starts_with("Sender")
            && let [_, v] = &args[..]
        {
            self.destroy(v.clone(), n.params[1])?;
        }
        for (i, l) in f.inst.locals.iter().enumerate().rev() {
            if f.inst.body().locals[i].kind == LocalKind::Tasks {
                self.release(f.base + i as u32, true)?;
            }
            if !l.view && !l.borrowed {
                let v = self.heap.end(f.base + i as u32);
                self.destroy(v, l.ty)?;
            }
        }
        for (id, region) in f.regions.iter().rev() {
            if f.inst.body().blocks.iter().flat_map(|b| &b.stmts).any(|s| matches!(s.kind, StmtKind::RegionEnd(r) if r == *id)) {
                self.end_region(*region)?;
            }
        }
        self.leave(&f);
        if let Some(c) = f.closure {
            self.free(Value::Fn(c))?;
        }
        Ok(())
    }

    pub fn spawn(&mut self, f: &Value, tasks: Option<Ptr>) -> Run<Value> {
        let Value::Fn(f) = self.heap.look(f)?.clone() else { return Err(Fault::Shape.into()) };
        let current = std::mem::take(&mut self.frames);
        let entered = self.enter_closure(&f, Vec::new(), Dest::Stop);
        let ty = self.frames.last().map_or(Ty::ERROR, |f| f.inst.locals[0].ty);
        let frames = std::mem::replace(&mut self.frames, current);
        entered?;
        self.next_task += 1;
        let result = Rc::new(TaskResult {
            id: self.next_task,
            value: RefCell::new(None),
            done: Cell::new(false),
            cancelled: Cell::new(false),
            job: Cell::new(false),
            thread: Cell::new(self.thread),
            ty,
        });
        self.spawned.push(Task { frames, wait: None, result: result.clone(), stopping: None });
        let task = Value::Object(Rc::new(Object::Task(result)));
        if let Some(p) = tasks
            && let Value::List(list) = self.heap.get_mut(&p)?
        {
            list.push(task.clone());
        }
        Ok(task)
    }

    // ---- Regions and drops ------------------------------------------------

    pub fn new_region(&mut self) -> u32 {
        self.regions.push(Some(Vec::new()));
        self.regions.len() as u32 - 1
    }

    /// Drops the contents in reverse order, then frees the memory.
    pub fn end_region(&mut self, id: u32) -> Run<()> {
        let Some(contents) = self.regions[id as usize].take() else { return Ok(()) };
        for (p, ty) in contents.iter().rev() {
            if self.needs_drop(*ty) {
                let v = std::mem::replace(self.heap.get_mut(p)?, Value::Gone);
                self.destroy(v, *ty)?;
            }
        }
        for (p, _) in contents {
            let v = self.heap.remove(&p)?;
            self.free(v)?;
        }
        Ok(())
    }

    fn region(&mut self, inst: &Inst, o: Origin) -> Run<u32> {
        Ok(match o {
            Origin::Heap => 0,
            Origin::Region(id) => {
                let found = self.f().regions.iter().rev().find(|(r, _)| *r == id).map(|r| r.1);
                found.ok_or(Fault::Shape)?
            }
            Origin::Loan(l) => {
                let place = &inst.body().loans[l as usize].place;
                let base = self.f().base;
                let v = self.load(inst, base, place)?;
                match v {
                    Value::Object(o) => match &*o {
                        Object::Region(id) => *id,
                        _ => return Err(Fault::Shape.into()),
                    },
                    _ => return Err(Fault::Shape.into()),
                }
            }
            _ => self.f().ambient,
        })
    }

    /// Whether dropping a value of this type calls a `drop` of the program.
    pub fn needs_drop(&mut self, t: Ty) -> bool {
        if let Some(b) = self.drops.get(&t) {
            return *b;
        }
        self.drops.insert(t, false);
        let b = match self.kind(t).clone() {
            TyKind::Tuple(ts) | TyKind::ErrorSet(ts) => ts.iter().any(|t| self.needs_drop(*t)),
            TyKind::Array(e, _) => self.needs_drop(e),
            TyKind::Fallible(a, b) => self.needs_drop(a) || self.needs_drop(b),
            TyKind::Any(..) => true,
            TyKind::Adt(id, args) => {
                self.drop_method(t).is_some()
                    // These cancel a job or close a channel.
                    || ["Job", "Sender", "Receiver"].iter().any(|n| self.infer().is_std(t, n).is_some())
                    || args.iter().any(|t| self.needs_drop(*t))
                    || self.parts_of(id, &args, None).into_iter().any(|(_, t)| self.needs_drop(t))
                    || matches!(self.p.shape(id), Shape::Variants(vs)
                        if (0..vs.len()).any(|v| self.parts_of(id, &args, Some(v as u32)).into_iter().any(|(_, t)| self.needs_drop(t))))
            }
            _ => false,
        };
        self.drops.insert(t, b);
        b
    }

    fn drop_method(&mut self, t: Ty) -> Option<AbilityId> {
        let a = self.p.lang_ability("Drop");
        let (i, _) = self.infer().find_impl(t, a, &[])?;
        let f = *self.p.impl_(i).fns.get("drop")?;
        self.fns.contains_key(&f).then_some(a)
    }

    /// Names and types of the fields of a record or variant
    pub fn parts_of(&mut self, id: TypeId, args: &[Ty], variant: Option<u32>) -> Vec<(Rc<str>, Ty)> {
        let map: HashMap<ParamId, Ty> = self.p.adt(id).env.params.iter().copied().zip(args.iter().copied()).collect();
        let fields: Vec<(Rc<str>, Ty)> = match (self.p.shape(id), variant) {
            (Shape::Record(fs), _) => fs.iter().map(|f| (f.name.clone(), f.ty)).collect(),
            (Shape::Variants(vs), Some(v)) => vs[v as usize].fields.iter().map(|f| (f.name.clone(), f.ty)).collect(),
            _ => Vec::new(),
        };
        fields.into_iter().map(|(n, t)| (n, self.subst(t, &map))).collect()
    }

    /// Ends the life of a value.
    pub fn destroy(&mut self, v: Value, ty: Ty) -> Run<()> {
        if v.is_simple() {
            return Ok(());
        }
        if !self.needs_drop(ty) {
            return self.free(v);
        }
        if self.drop_method(ty).is_some() {
            let a = self.p.lang_ability("Drop");
            self.call_ability(a, "drop", ty, vec![v])?;
            return Ok(());
        }
        self.destroy_parts(v, ty)
    }

    fn destroy_parts(&mut self, v: Value, ty: Ty) -> Run<()> {
        match (v, self.kind(ty).clone()) {
            (Value::Fail(v), TyKind::Fallible(_, e)) => self.destroy(*v, e),
            (v, TyKind::Fallible(t, _)) => self.destroy(v, t),
            (Value::Member(t, v), _) | (Value::Any(t, v), _) => match *v {
                Value::Own(p) => {
                    let v = self.heap.remove(&p)?;
                    self.destroy(v, t)
                }
                v => self.destroy(v, t),
            },
            (Value::Parts(vs), TyKind::Tuple(ts)) => {
                vs.into_vec().into_iter().zip(ts.iter()).try_for_each(|(v, t)| self.destroy(v, *t))
            }
            (Value::List(vs), TyKind::Array(e, _)) => vs.into_iter().try_for_each(|v| self.destroy(v, e)),
            (Value::List(vs), TyKind::Adt(_, args)) if !args.is_empty() => {
                vs.into_iter().try_for_each(|v| self.destroy(v, args[0]))
            }
            (Value::Own(p), TyKind::Adt(_, args)) => {
                let v = self.heap.remove(&p)?;
                self.destroy(v, args[0])
            }
            (Value::Parts(vs), TyKind::Adt(id, args)) => {
                let types = self.parts_of(id, &args, None);
                vs.into_vec().into_iter().zip(types).try_for_each(|(v, (_, t))| self.destroy(v, t))
            }
            (Value::Variant(tag, vs), TyKind::Adt(id, args)) => {
                let types = self.parts_of(id, &args, Some(tag));
                vs.into_vec().into_iter().zip(types).try_for_each(|(v, (_, t))| self.destroy(v, t))
            }
            (Value::Object(o), TyKind::Adt(_, args)) => {
                // Contents of library types, if this was the last owner
                if Rc::strong_count(&o) == 1 && !matches!(&*o, Object::Generator(_)) {
                    let mut parts = Vec::new();
                    match &*o {
                        Object::Map(m) => {
                            for (k, v) in m.borrow_mut().entries.drain(..).flatten() {
                                parts.push((k, args[0]));
                                parts.push((v, args.get(1).copied().unwrap_or(Ty::UNIT)));
                            }
                        }
                        Object::Pool(p) => {
                            parts.extend(p.borrow_mut().slots.drain(..).filter_map(|s| s.1).map(|p| (p, args[0])));
                        }
                        Object::Task(t) if t.done.get() => self.forget(t, t.job.get())?,
                        Object::Task(t) if t.job.get() => t.cancelled.set(true),
                        Object::Lock(p, t, _) => parts.push((p.clone(), *t)),
                        Object::Buffered(p, t, b, writer) => {
                            if *writer {
                                natives::flush_buffer(self, p, *t, b)?;
                            }
                            parts.push((p.clone(), *t));
                        }
                        Object::Sender(c) | Object::Receiver(c) => {
                            // Nobody has to wait at the other end any more.
                            c.closed.set(true);
                            c.ends.set(c.ends.get().saturating_sub(1));
                            let left = if c.ends.get() == 0 { std::mem::take(&mut *c.items.borrow_mut()) } else { VecDeque::new() };
                            for v in left {
                                self.destroy(v, args[0])?;
                            }
                        }
                        _ => {}
                    }
                    for (p, t) in parts {
                        let v = self.heap.remove(&p)?;
                        self.destroy(v, t)?;
                    }
                    return Ok(());
                }
                self.free(Value::Object(o))
            }
            (v, _) => self.free(v),
        }
    }

    /// Frees the slots that a value owns, without calling any `drop`.
    fn free(&mut self, v: Value) -> Run<()> {
        match v {
            Value::Own(p) => {
                let v = self.heap.remove(&p)?;
                self.free(v)
            }
            Value::Parts(vs) | Value::Variant(_, vs) => vs.into_vec().into_iter().try_for_each(|v| self.free(v)),
            Value::List(vs) => {
                if vs.first().is_none_or(Value::is_simple) {
                    return Ok(());
                }
                vs.into_iter().try_for_each(|v| self.free(v))
            }
            Value::Fail(v) | Value::Member(_, v) | Value::Any(_, v) => self.free(*v),
            Value::Fn(f) if Rc::strong_count(&f) == 1 => {
                if let Function::Closure { owned, .. } = &*f {
                    for (p, t) in owned.clone() {
                        let v = self.heap.remove(&p)?;
                        self.destroy(v, t)?;
                    }
                }
                Ok(())
            }
            Value::Object(o) if Rc::strong_count(&o) == 1 => {
                let mut slots = Vec::new();
                match &*o {
                    Object::Map(m) => slots.extend(m.borrow_mut().entries.drain(..).flatten().flat_map(|(k, v)| [k, v])),
                    Object::Pool(p) => slots.extend(p.borrow_mut().slots.drain(..).filter_map(|s| s.1)),
                    Object::Lock(p, ..) | Object::Cell(p) => slots.push(p.clone()),
                    Object::Region(id) => return self.end_region(*id),
                    Object::Buffered(p, t, b, writer) => {
                        // Whoever cares about errors calls `flush`.
                        if *writer {
                            natives::flush_buffer(self, p, *t, b)?;
                        }
                        slots.push(p.clone());
                    }
                    Object::Generator(g) => match std::mem::replace(&mut *g.borrow_mut(), Generator::Done) {
                        Generator::Items(items, None) => items.into_iter().try_for_each(|v| self.free(v))?,
                        Generator::Items(items, Some(t)) => items.into_iter().try_for_each(|v| self.destroy(v, t))?,
                        Generator::Lines(_, Some(p)) => slots.push(p),
                        Generator::Map(g, f, _) | Generator::Filter(g, f, _) => {
                            self.free(f)?;
                            self.free(Value::Object(g))?;
                        }
                        Generator::Enumerate(g, _)
                        | Generator::Take(g, _)
                        | Generator::Skip(g, ..)
                        | Generator::StepBy(g, ..) => self.free(Value::Object(g))?,
                        Generator::Zip(a, b) => {
                            self.free(Value::Object(a))?;
                            self.free(Value::Object(b))?;
                        }
                        _ => {}
                    },
                    _ => {}
                }
                for p in slots {
                    let v = self.heap.remove(&p)?;
                    self.free(v)?;
                }
                Ok(())
            }
            _ => Ok(()),
        }
    }

    // ---- Places -----------------------------------------------------------

    fn resolve(&mut self, inst: &Inst, base: u32, place: &Place) -> Run<Loc> {
        let slot = base + place.local;
        let mut steps = &place.proj[..];
        let mut p = self.heap.root(slot);
        if let Value::Ref(q) = self.heap.slot(slot) {
            // A variable that is a view: the first step only says so.
            p = q.clone();
            if inst.locals[place.local as usize].view && steps.first() == Some(&Proj::Deref(Pointer::View)) {
                steps = &steps[1..];
            }
        }
        let mut loc = Loc::Cell(p);
        for s in steps {
            loc = self.enter(base, loc, *s)?;
        }
        Ok(match loc {
            Loc::Cell(p) => Loc::Cell(self.heap.follow(&p)?),
            loc => loc,
        })
    }

    /// Goes from a value to a part of it.
    fn enter(&mut self, base: u32, loc: Loc, step: Proj) -> Run<Loc> {
        let mut p = match loc {
            Loc::Cell(p) => p,
            Loc::Span(p, start, len) => {
                return match step {
                    Proj::Index(k) => self.element(base, p, start, len, k),
                    Proj::Len | Proj::Field(0) => Ok(Loc::Value(Value::Int(len as i128))),
                    _ => Ok(Loc::Span(p, start, len)),
                };
            }
            Loc::Value(v) => Loc::Value(v).into_cell(&mut self.heap),
        };
        loop {
            match self.heap.get(&p)? {
                Value::Ref(q) => p = q.clone(),
                Value::Fail(_) | Value::Member(..) => p = p.part(0),
                _ => break,
            }
        }
        let length = |n: usize| Ok(Loc::Value(Value::Int(n as i128)));
        match (step, self.heap.get(&p)?) {
            (_, Value::Gone) => Err(Fault::Gone.into()),
            (Proj::Field(i), Value::Parts(_)) => Ok(Loc::Cell(p.part(i as usize))),
            (Proj::Field(0) | Proj::Len, Value::List(vs)) => length(vs.len()),
            (Proj::Field(0) | Proj::Len, Value::Text(b)) => length(b.len()),
            (Proj::Field(0) | Proj::Len, Value::Slice(.., n)) => length(*n),
            (Proj::Field(0) | Proj::Len, Value::Object(o)) => length(match &**o {
                Object::Map(m) => m.borrow().index.len(),
                Object::Pool(p) => p.borrow().len,
                _ => return Err(Fault::Shape.into()),
            }),
            (Proj::Variant(v, i), Value::Variant(tag, _)) if v == *tag => Ok(Loc::Cell(p.part(i as usize))),
            (Proj::Member(_), _) => Ok(Loc::Cell(p)),
            (Proj::Deref(_), Value::Ptr(q) | Value::Own(q)) => Ok(Loc::Cell(q.clone())),
            (Proj::Deref(_), Value::Any(t, v)) => match &**v {
                Value::Ptr(q) | Value::Own(q) => Ok(Loc::Value(Value::Any(*t, Box::new(Value::Ref(q.clone()))))),
                _ => Ok(Loc::Cell(p)),
            },
            (Proj::Deref(_), Value::Slice(q, start, len)) => Ok(Loc::Span(q.clone(), *start, *len)),
            (Proj::Deref(_), Value::Null) => trap("this pointer is `null`"),
            (Proj::Deref(_), Value::Raw(q, at)) => {
                let (q, at) = (q.clone(), *at);
                Ok(Loc::Cell(self.typed_memory(&q, at)?))
            }
            (Proj::Deref(_), _) => Ok(Loc::Cell(p)),
            (Proj::Index(k), Value::Slice(q, start, len)) => {
                let (q, start, len) = (q.clone(), *start, *len);
                self.element(base, q, start, len, k)
            }
            (Proj::Index(k), v) => {
                let len = match v {
                    Value::List(vs) => vs.len(),
                    Value::Text(b) => b.len(),
                    _ => 0,
                };
                self.element(base, p, 0, len, k)
            }
            _ => Err(Fault::Shape.into()),
        }
    }

    /// The value at a position of memory without a type
    pub fn typed_memory(&mut self, base: &Ptr, at: i64) -> Run<Ptr> {
        let Value::Memory(parts) = self.heap.get_mut(base)? else { return Err(Fault::Shape.into()) };
        let i = parts.iter().position(|(a, _)| *a == at).unwrap_or_else(|| {
            parts.push((at, Value::Gone));
            parts.len() - 1
        });
        Ok(base.part(i))
    }

    fn element(&mut self, base: u32, p: Ptr, start: usize, len: usize, k: Key) -> Run<Loc> {
        let index = match k {
            Key::Const(n) => n as i128,
            Key::Back(n) => len as i128 - n as i128,
            Key::Rest(a, b) => {
                let (a, b) = (a as usize, b as usize);
                return Ok(Loc::Span(p, start + a, len.saturating_sub(a + b)));
            }
            Key::At(l) | Key::Var(l) => {
                let v = self.heap.slot(base + l);
                // `subscript` found the element itself.
                if let (Key::At(_), Value::Ref(q)) = (k, v) {
                    return Ok(Loc::Cell(q.clone()));
                }
                match self.heap.look(v)? {
                    Value::Int(i) => *i,
                    Value::Parts(range) => {
                        let bound = |v: &Value| match v {
                            Value::Int(i) => Some(*i),
                            _ => None,
                        };
                        let from = bound(&range[0]).unwrap_or(0);
                        let to = bound(&range[1]).unwrap_or(len as i128);
                        if from < 0 || to > len as i128 {
                            let far = if from < 0 { from } else { to };
                            return trap(format!("position {far} is out of bounds: the length is {len}"));
                        }
                        if from > to {
                            return trap(format!("the range starts at {from} but ends at {to}"));
                        }
                        return Ok(Loc::Span(p, start + from as usize, (to - from) as usize));
                    }
                    _ => return Err(Fault::Shape.into()),
                }
            }
        };
        if index < 0 || index >= len as i128 {
            return trap(format!("index {index} is out of bounds: the length is {len}"));
        }
        Ok(Loc::Cell(p.part(start + index as usize)))
    }

    /// The value of a place that is copied
    fn load(&mut self, inst: &Inst, base: u32, place: &Place) -> Run<Value> {
        if place.proj.is_empty()
            && let v @ (Value::Int(_) | Value::Float(_) | Value::Bool(_) | Value::Char(_)) = self.heap.slot(base + place.local)
        {
            return Ok(v.clone());
        }
        match self.resolve(inst, base, place)? {
            Loc::Cell(p) => match self.heap.get(&p)? {
                Value::Gone => Err(Fault::Gone.into()),
                v => Ok(v.clone()),
            },
            Loc::Span(p, start, len) => Ok(Value::Slice(p, start, len)),
            Loc::Value(v) => Ok(v),
        }
    }

    /// A view as a value: what is in the place stays there.
    fn view(&mut self, inst: &Inst, base: u32, place: &Place) -> Run<Value> {
        if place.proj.is_empty()
            && let v @ (Value::Int(_) | Value::Float(_) | Value::Bool(_) | Value::Char(_)) = self.heap.slot(base + place.local)
        {
            return Ok(v.clone());
        }
        Ok(match self.resolve(inst, base, place)? {
            Loc::Cell(p) => match self.heap.get(&p)? {
                Value::Gone => return Err(Fault::Gone.into()),
                v if v.is_simple() && !matches!(v, Value::Text(_)) => v.clone(),
                _ => Value::Ref(p),
            },
            Loc::Span(p, start, len) => Value::Slice(p, start, len),
            Loc::Value(v) => v,
        })
    }

    fn operand(&mut self, inst: &Inst, base: u32, o: &Operand) -> Run<Value> {
        match o {
            Operand::Const => Ok(Value::Unit),
            Operand::Copy(p) if p.proj.is_empty() => {
                let info = &inst.locals[p.local as usize];
                match self.heap.slot(base + p.local) {
                    Value::Gone => Err(Fault::Gone.into()),
                    Value::Ref(_) if !info.view && (info.borrowed || info.trivial) => self.load(inst, base, p),
                    v => Ok(v.clone()),
                }
            }
            Operand::Copy(p) => self.load(inst, base, p),
            Operand::Move(p) => {
                let info = &inst.locals[p.local as usize];
                let slot = base + p.local;
                let v = if p.proj.is_empty() && !(info.borrowed && matches!(self.heap.slot(slot), Value::Ref(_))) {
                    std::mem::replace(self.heap.slot_mut(slot), Value::Gone)
                } else {
                    // Stops at the part itself, even if that is a view.
                    let loc = match p.proj.split_last() {
                        None => self.resolve(inst, base, p)?,
                        Some((last, rest)) => {
                            let outer = Place { local: p.local, proj: rest.to_vec() };
                            let outer = self.resolve(inst, base, &outer)?;
                            self.enter(base, outer, *last)?
                        }
                    };
                    match loc {
                        Loc::Cell(p) => self.heap.set(&p, Value::Gone)?,
                        Loc::Span(p, start, len) => Value::Slice(p, start, len),
                        Loc::Value(v) => v,
                    }
                };
                if matches!(v, Value::Gone) { Err(Fault::Gone.into()) } else { Ok(v) }
            }
        }
    }

    /// Replaces the views inside a value by copies of what they show.
    pub fn owned(&mut self, v: Value) -> Run<Value> {
        if !v.has_view() {
            return Ok(v);
        }
        Ok(match v {
            Value::Ref(_) => {
                let v = self.heap.look(&v)?.clone();
                self.owned(v)?
            }
            Value::Parts(vs) => Value::Parts(vs.into_vec().into_iter().map(|v| self.owned(v)).collect::<Run<_>>()?),
            Value::Variant(t, vs) => {
                Value::Variant(t, vs.into_vec().into_iter().map(|v| self.owned(v)).collect::<Run<_>>()?)
            }
            Value::List(vs) => Value::List(vs.into_iter().map(|v| self.owned(v)).collect::<Run<_>>()?),
            Value::Fail(v) => Value::fail(self.owned(*v)?),
            Value::Member(t, v) => Value::Member(t, Box::new(self.owned(*v)?)),
            v => v,
        })
    }

    fn set_local(&mut self, inst: &Inst, base: u32, l: Local, v: Value) -> Run<()> {
        let info = &inst.locals[l as usize];
        let v = if info.trivial && !info.view { self.owned(v)? } else { v };
        let slot = base + l;
        if info.writes_through && matches!(self.heap.slot(slot), Value::Ref(_)) {
            let Value::Ref(p) = self.heap.slot(slot).clone() else { unreachable!() };
            let p = self.heap.follow(&p)?;
            let old = self.heap.set(&p, v)?;
            return self.destroy(old, info.ty);
        }
        let old = std::mem::replace(self.heap.slot_mut(slot), v);
        if old.is_simple() || info.view { Ok(()) } else { self.destroy(old, info.ty) }
    }

    fn store(&mut self, inst: &Inst, base: u32, place: &Place, v: Value, ty: Ty) -> Run<()> {
        if place.proj.is_empty() {
            return self.set_local(inst, base, place.local, v);
        }
        match self.resolve(inst, base, place)? {
            Loc::Cell(p) => {
                let v = if self.is_trivial(ty) { self.owned(v)? } else { v };
                let old = self.heap.set(&p, v)?;
                self.destroy(old, ty)
            }
            _ => Err(Fault::Shape.into()),
        }
    }

    // ---- Statements -------------------------------------------------------

    fn step(&mut self, inst: &Rc<Inst>, base: u32, s: &Stmt) -> Run<Step> {
        match &s.kind {
            StmtKind::Assign(place, rv) => match rv {
                Rvalue::Make { op: Op::Skip, .. } | Rvalue::Borrow { how: How::Skip, .. } => {}
                Rvalue::Make { from, region, op } => {
                    let to = if place.proj.is_empty() { inst.locals[place.local as usize].ty } else { self.assigned_type(inst, op) };
                    let v = match op {
                        Op::Compound { op, right, types: (a, b) } => {
                            let (a, b) = (self.ty(inst, *a), self.ty(inst, *b));
                            let left = self.view(inst, base, place)?;
                            let right = self.view(inst, base, right)?;
                            self.binary(*op, &left, &right, a, b, a)?
                        }
                        _ => self.make(inst, base, op, from, *region, to)?,
                    };
                    if let Op::Next(_) = op {
                        // The loop variables decide what is copied out of it.
                        *self.heap.slot_mut(base + place.local) = v;
                    } else {
                        self.store(inst, base, place, v, to)?;
                    }
                }
                Rvalue::Borrow { place: from, how, edit, .. } => {
                    let to = inst.locals[place.local as usize].ty;
                    let v = self.borrow(inst, base, from, *edit, *how, to)?;
                    self.store(inst, base, place, v, to)?;
                }
                Rvalue::Call { args, region, info, .. } => {
                    let region = self.region(inst, *region)?;
                    return self.call_statement(inst, base, place.local, args, info, region);
                }
            },
            StmtKind::Dead(l) => {
                let v = self.heap.end(base + l);
                if !v.is_simple() {
                    let info = &inst.locals[*l as usize];
                    if inst.is_drop && *l == 1 {
                        self.destroy_parts(v, info.ty)?;
                    } else if !info.view && !info.borrowed {
                        self.destroy(v, info.ty)?;
                    }
                }
            }
            // The end of a `scope` waits for its tasks.
            StmtKind::Read(p) if inst.body().locals[p.local as usize].kind == LocalKind::Tasks => {
                let mut tasks = Self::tasks_in(self.heap.slot(base + p.local));
                tasks.retain(|t| !t.done.get());
                if !tasks.is_empty() {
                    self.f().at -= 1;
                    return Err(Stop::Block(Wait::Tasks(tasks), Vec::new()));
                }
                self.release(base + p.local, false)?;
            }
            StmtKind::RegionEnd(id) => {
                let found = self.f().regions.iter().rposition(|r| r.0 == *id);
                let (_, region) = self.f().regions.remove(found.ok_or(Fault::Shape)?);
                self.end_region(region)?;
            }
            StmtKind::Run(r) => return self.run_statement(inst, base, r),
            StmtKind::Read(_) | StmtKind::Flow { .. } | StmtKind::MustOwn(..) | StmtKind::Send(_) => {}
        }
        Ok(Step::Next)
    }

    fn assigned_type(&mut self, inst: &Inst, op: &Op) -> Ty {
        match op {
            Op::Use { to, .. } => self.ty(inst, *to),
            Op::Compound { types, .. } => self.ty(inst, types.0),
            _ => Ty::ERROR,
        }
    }

    fn run_statement(&mut self, inst: &Rc<Inst>, base: u32, r: &crate::mir::Run) -> Run<Step> {
        use crate::mir::Run::*;
        match r {
            Cancel(l) => {
                for t in Self::tasks_in(self.heap.slot(base + l)) {
                    if t.done.get() {
                        self.forget(&t, true)?;
                    } else {
                        t.cancelled.set(true);
                    }
                }
            }
            Set(l, b) => *self.heap.slot_mut(base + l) = Value::Bool(*b),
            Load { to, from } => {
                let v = self.load(inst, base, from)?;
                *self.heap.slot_mut(base + to) = v;
            }
            Subscript { to, base: object, args, info } => {
                let object = self.view(inst, base, object)?;
                let mut values = vec![object];
                for a in args {
                    values.push(self.view(inst, base, a)?);
                }
                let Callee::Fn(f) = info.callee else { return Err(Fault::Shape.into()) };
                let types = self.type_args(inst, &info.types);
                let v = self.call(f, &types, values)?;
                let v = match v {
                    Value::Ref(p) => Value::Ref(self.heap.follow(&p)?),
                    v => Value::Ref(self.heap.put(v)),
                };
                *self.heap.slot_mut(base + to) = v;
            }
            Count { state, range, ty } => {
                let Value::Parts(range) = self.load(inst, base, range)? else { return Err(Fault::Shape.into()) };
                let (Value::Int(from), to) = (&range[0], &range[1]) else {
                    return trap("this range has no start");
                };
                let from = *from;
                // Without an end, it stops after the last number of the type.
                let to = if let Value::Int(to) = to {
                    *to
                } else {
                    let ty = self.ty(inst, *ty);
                    let item = self.item_type(ty);
                    natives::int_type(self, item)?.max().saturating_add(1)
                };
                *self.heap.slot_mut(base + state) = Value::tuple([Value::Int(from), Value::Int(to)]);
            }
            Start { index } => *self.heap.slot_mut(base + index) = Value::Int(-1),
            Fail { value, from, to } => {
                let (from, to) = (self.ty(inst, *from), self.ty(inst, *to));
                let slot = base + value;
                let v = match self.heap.slot(slot) {
                    Value::Ref(_) => self.heap.look(self.heap.slot(slot))?.clone(),
                    _ => std::mem::replace(self.heap.slot_mut(slot), Value::Gone),
                };
                let v = if let Value::Fail(e) = v { *e } else { v };
                let v = self.convert(v, from, to)?;
                *self.heap.slot_mut(base) = Value::fail(v);
            }
            EnterRegion { id, object } => {
                let region = match object {
                    None => self.new_region(),
                    Some(l) => match self.heap.look(self.heap.slot(base + l))? {
                        Value::Object(o) => match &**o {
                            Object::Region(id) => *id,
                            _ => return Err(Fault::Shape.into()),
                        },
                        _ => return Err(Fault::Shape.into()),
                    },
                };
                self.f().regions.push((*id, region));
            }
            Yield(place) => {
                let v = match place {
                    Some(p) => match self.resolve(inst, base, p)? {
                        Loc::Cell(p) => Value::Ref(p),
                        Loc::Span(p, start, len) => Value::Slice(p, start, len),
                        Loc::Value(v) => v,
                    },
                    None => std::mem::replace(self.heap.slot_mut(base), Value::Gone),
                };
                if place.is_some() {
                    // What follows the `yield` of a `subscript` doesn't run.
                    let f = self.frames.pop().unwrap();
                    self.leave(&f);
                }
                return Ok(Step::Yield(v));
            }
        }
        Ok(Step::Next)
    }

    fn choose(&mut self, inst: &Rc<Inst>, base: u32, b: &Block) -> Run<usize> {
        let Some(test) = &b.test else {
            return match b.next.first() {
                Some(n) => Ok(*n),
                None => trap("this code can't be reached"),
            };
        };
        let yes = match test {
            Test::Bool(p) => match self.load(inst, base, p)? {
                Value::Bool(b) => b,
                _ => return Err(Fault::Shape.into()),
            },
            Test::Match { place, pat, ty } => match &**pat {
                Pat::Wild => true,
                pat => {
                    let ty = self.ty(inst, *ty);
                    let v = self.view(inst, base, place)?;
                    self.matches(pat, &v, ty)?
                }
            },
            Test::Failed { value, option } => match self.heap.look(self.heap.slot(base + value))? {
                Value::Fail(_) => true,
                Value::Variant(tag, _) => *option && *tag == 0,
                _ => false,
            },
            Test::Number { state, item } => {
                let Value::Parts(s) = self.heap.slot_mut(base + state) else { return Err(Fault::Shape.into()) };
                let (Value::Int(next), Value::Int(end)) = (&s[0], &s[1]) else { return Err(Fault::Shape.into()) };
                let (next, end) = (*next, *end);
                let more = next < end;
                if more {
                    s[0] = Value::Int(next + 1);
                    *self.heap.slot_mut(base + item) = Value::Int(next);
                }
                more
            }
            Test::Element { sequence, index } => {
                let len = match self.resolve(inst, base, sequence)? {
                    Loc::Span(.., n) => n,
                    Loc::Cell(p) => match self.heap.get(&p)? {
                        Value::List(vs) => vs.len(),
                        Value::Text(b) => b.len(),
                        Value::Slice(.., n) => *n,
                        _ => return Err(Fault::Shape.into()),
                    },
                    Loc::Value(_) => return Err(Fault::Shape.into()),
                };
                let Value::Int(i) = self.heap.slot_mut(base + index) else { return Err(Fault::Shape.into()) };
                *i += 1;
                *i < len as i128
            }
            Test::Has(l) => !matches!(self.heap.slot(base + l), Value::Gone),
            Test::Choice { place, pats, ty } => {
                let ty = self.ty(inst, *ty);
                let v = self.view(inst, base, place)?;
                for (i, pat) in pats.iter().enumerate() {
                    if self.matches(pat, &v, ty)? {
                        return Ok(b.next[i]);
                    }
                }
                return Err(Fault::Shape.into());
            }
            Test::Unsupported(what, span) => {
                self.span = *span;
                return trap(format!("{what} isn't available in the interpreter yet"));
            }
        };
        Ok(b.next[if yes { 0 } else { 1 }])
    }

    fn matches(&mut self, pat: &Pat, v: &Value, ty: Ty) -> Run<bool> {
        if let Pat::Wild = pat {
            return Ok(true);
        }
        if let Pat::Or(ps) = pat {
            for p in ps {
                if self.matches(p, v, ty)? {
                    return Ok(true);
                }
            }
            return Ok(false);
        }
        // Patterns look through pointers.
        let (v, ty) = self.peel(v, ty)?;
        let seen = self.heap.look(&v)?;
        match (pat, seen) {
            (Pat::Case(i, inner), Value::Member(t, _)) => {
                let TyKind::ErrorSet(ts) = self.kind(ty) else { return Err(Fault::Shape.into()) };
                if ts.get(*i) != Some(t) {
                    return Ok(false);
                }
                let t = *t;
                let v = self.child(&v, 0)?;
                self.matches(&inner[0], &v, t)
            }
            (Pat::Case(i, _), Value::Variant(tag, _)) if *i as u32 != *tag => Ok(false),
            (Pat::Case(_, inner), Value::Variant(..) | Value::Parts(_)) => {
                let tag = if let Value::Variant(t, _) = seen { Some(*t) } else { None };
                let types = self.child_types(ty, tag);
                for (i, p) in inner.iter().enumerate() {
                    if matches!(p, Pat::Wild) {
                        continue;
                    }
                    let v = self.child(&v, i)?;
                    if !self.matches(p, &v, types.get(i).copied().unwrap_or(Ty::ERROR))? {
                        return Ok(false);
                    }
                }
                Ok(true)
            }
            (Pat::Case(..), Value::Unit) => Ok(true),
            (Pat::Range(lo, hi), v) => {
                let n = match v {
                    Value::Int(i) => *i,
                    Value::Char(c) => *c as i128,
                    Value::Bool(b) => *b as i128,
                    _ => return Err(Fault::Shape.into()),
                };
                Ok(*lo <= n && n <= *hi)
            }
            (Pat::Exact(text), v) => match v {
                Value::Float(f) => {
                    let x: f64 = text.replace('_', "").parse().unwrap_or(f64::NAN);
                    Ok(*f == self.round(x, ty))
                }
                Value::Null => Ok(&**text == "null"),
                Value::Ptr(_) | Value::Raw(..) => Ok(false),
                Value::Slice(..) | Value::Text(_) if !text.starts_with("const ") => {
                    Ok(self.bytes(&v.clone())? == text.as_bytes())
                }
                _ => trap("matching with this constant isn't available in the interpreter yet"),
            },
            (Pat::Slice(before, after), _) => {
                let (p, start, len) = self.sequence(&v)?;
                let rest = after.as_ref().map_or(0, Vec::len);
                if len < before.len() + rest || after.is_none() && len != before.len() {
                    return Ok(false);
                }
                let elem = self.infer().element(ty).unwrap_or(Ty::ERROR);
                let last = after.iter().flatten().enumerate().map(|(i, q)| (len - rest + i, q));
                for (i, q) in before.iter().enumerate().chain(last) {
                    if !self.matches(q, &Value::Ref(p.part(start + i)), elem)? {
                        return Ok(false);
                    }
                }
                Ok(true)
            }
            _ => Err(Fault::Shape.into()),
        }
    }

    /// Follows views and pointers to the value itself.
    pub fn peel(&mut self, v: &Value, ty: Ty) -> Run<(Value, Ty)> {
        let (v, ty) = self.peel_place(v, ty)?;
        Ok(match &v {
            Value::Ref(p) => match self.heap.get(p)? {
                c if c.is_simple() && !matches!(c, Value::Text(_)) => (c.clone(), ty),
                _ => (v, ty),
            },
            _ => (v, ty),
        })
    }

    /// The same, but the result is always a view if it can be one.
    fn peel_place(&mut self, v: &Value, mut ty: Ty) -> Run<(Value, Ty)> {
        let mut v = v.clone();
        loop {
            if let Value::Ref(p) = &v {
                let p = self.heap.follow(p)?;
                v = match self.heap.get(&p)? {
                    Value::Gone => return Err(Fault::Gone.into()),
                    _ => Value::Ref(p),
                };
            }
            match (self.kind(ty).clone(), self.heap.look(&v)?) {
                (TyKind::Refined(t, ..), _) => ty = t,
                (TyKind::RegionPtr(t), Value::Ptr(p)) => (v, ty) = (Value::Ref(p.clone()), t),
                (TyKind::RegionPtr(_) | TyKind::Any(..), Value::Any(t, inner)) => {
                    (v, ty) = match &**inner {
                        Value::Ptr(p) | Value::Own(p) => (Value::Ref(p.clone()), *t),
                        inner => (inner.clone(), *t),
                    }
                }
                (TyKind::RegionPtr(t), _) => ty = t,
                (TyKind::Adt(_, args), Value::Own(p)) => (v, ty) = (Value::Ref(p.clone()), args[0]),
                (TyKind::Adt(..), Value::Any(t, inner)) => {
                    (v, ty) = match &**inner {
                        Value::Own(p) => (Value::Ref(p.clone()), *t),
                        inner => (inner.clone(), *t),
                    }
                }
                (TyKind::Fallible(_, e), Value::Fail(_)) => (v, ty) = (self.child(&v, 0)?, e),
                (TyKind::Fallible(t, _), _) => ty = t,
                (k, Value::Fail(_)) if !matches!(k, TyKind::Fallible(..)) => v = self.child(&v, 0)?,
                (k, Value::Member(t, _)) if !matches!(k, TyKind::ErrorSet(_)) => {
                    let t = *t;
                    (v, ty) = (self.child(&v, 0)?, t);
                }
                _ => return Ok((v, ty)),
            }
        }
    }

    /// Part `i` of a value, as a view if the value is one
    pub fn child(&mut self, v: &Value, i: usize) -> Run<Value> {
        match v {
            Value::Ref(p) => {
                let p = self.heap.follow(p)?.part(i);
                Ok(Value::Ref(p))
            }
            Value::Parts(vs) | Value::Variant(_, vs) => Ok(vs.get(i).ok_or(Fault::Shape)?.clone()),
            Value::List(vs) => Ok(vs.get(i).ok_or(Fault::Shape)?.clone()),
            Value::Fail(v) | Value::Member(_, v) => Ok((**v).clone()),
            _ => Err(Fault::Shape.into()),
        }
    }

    /// The types of the parts of a value of this type
    fn child_types(&mut self, ty: Ty, tag: Option<u32>) -> Vec<Ty> {
        match self.kind(ty).clone() {
            TyKind::Tuple(ts) => ts.to_vec(),
            TyKind::Adt(id, args) => self.parts_of(id, &args, tag).into_iter().map(|p| p.1).collect(),
            _ => Vec::new(),
        }
    }

    /// The sequence behind a view, list or text
    pub fn sequence(&mut self, v: &Value) -> Run<(Ptr, usize, usize)> {
        match v {
            Value::Slice(p, start, len) => Ok((p.clone(), *start, *len)),
            Value::Ref(p) => {
                let p = self.heap.follow(p)?;
                match self.heap.get(&p)? {
                    Value::Slice(p, start, len) => Ok((p.clone(), *start, *len)),
                    Value::List(vs) => {
                        let n = vs.len();
                        Ok((p, 0, n))
                    }
                    Value::Text(b) => {
                        let n = b.len();
                        Ok((p, 0, n))
                    }
                    Value::Own(q) => {
                        let q = Value::Ref(q.clone());
                        self.sequence(&q)
                    }
                    _ => Err(Fault::Shape.into()),
                }
            }
            Value::List(_) | Value::Text(_) => {
                // A value on its way: it stays in memory from now on.
                let p = self.heap.put(v.clone());
                self.sequence(&Value::Ref(p))
            }
            _ => Err(Fault::Shape.into()),
        }
    }

    /// The bytes of text or of a sequence of `u8`
    pub fn bytes(&self, v: &Value) -> Run<Vec<u8>> {
        let part = |v: &Value, start: usize, len: Option<usize>| -> Run<Vec<u8>> {
            match v {
                Value::Text(b) => {
                    let end = len.map_or(b.len(), |n| start + n);
                    Ok(b.get(start..end).ok_or(Fault::Shape)?.to_vec())
                }
                Value::List(vs) => {
                    let end = len.map_or(vs.len(), |n| start + n);
                    let vs = vs.get(start..end).ok_or(Fault::Shape)?;
                    vs.iter()
                        .map(|v| match v {
                            Value::Int(b) => Ok(*b as u8),
                            _ => Err(Fault::Shape.into()),
                        })
                        .collect()
                }
                _ => Err(Fault::Shape.into()),
            }
        };
        match self.heap.look(v)? {
            Value::Slice(p, start, len) => part(self.heap.look(self.heap.get(p)?)?, *start, Some(*len)),
            v => part(v, 0, None),
        }
    }

    pub fn string(&self, v: &Value) -> Run<String> {
        Ok(String::from_utf8_lossy(&self.bytes(v)?).into_owned())
    }

    // ---- Values -----------------------------------------------------------

    fn borrow(&mut self, inst: &Inst, base: u32, place: &Place, edit: bool, how: How, to: Ty) -> Run<Value> {
        let from = match how {
            How::Plain(t) => self.ty(inst, t),
            How::OptField(step) => {
                let v = self.view(inst, base, place)?;
                return self.optional_field(base, v, step, to);
            }
            How::Next => {
                let v = self.view(inst, base, place)?;
                return Ok(self.next(&v)?.unwrap_or(Value::Gone));
            }
            How::Skip => return Ok(Value::Gone),
        };
        // Who may edit a variable that is a view itself may also replace it.
        if edit && from == to && matches!(self.kind(to), TyKind::Str | TyKind::Slice(_)) {
            let mut place = place.clone();
            if place.proj.last() == Some(&Proj::Deref(Pointer::View)) {
                place.proj.pop();
            }
            if let Loc::Cell(p) = self.resolve(inst, base, &place)?
                && !matches!(self.heap.get(&p)?, Value::Gone)
            {
                return Ok(Value::Ref(p));
            }
        }
        let mut loc = self.resolve(inst, base, place)?;
        // `e` in `catch { e -> ... }` is the error alone.
        if let Loc::Cell(p) = &loc
            && matches!(self.heap.get(p)?, Value::Fail(_))
            && !matches!(self.kind(to), TyKind::Fallible(..))
        {
            loc = Loc::Cell(p.part(0));
        }
        if let Loc::Cell(p) = &loc
            && matches!(self.heap.get(p)?, Value::Member(..))
            && !matches!(self.kind(to), TyKind::ErrorSet(_) | TyKind::Fallible(..) | TyKind::Any(..))
        {
            loc = Loc::Cell(p.part(0));
        }
        let text = to == Ty::STR;
        let sequence = text || matches!(self.kind(to), TyKind::Slice(_));
        let format = self.std_args(to, "Format").is_some();
        Ok(match loc {
            Loc::Span(p, start, len) => {
                if text {
                    self.whole_chars(&p, start, len)?;
                }
                Value::Slice(p, start, len)
            }
            Loc::Value(v) => v,
            Loc::Cell(p) => match self.heap.get(&p)? {
                Value::Gone => return Err(Fault::Gone.into()),
                Value::List(vs) if sequence => {
                    let n = vs.len();
                    Value::Slice(p, 0, n)
                }
                Value::Text(b) if sequence => {
                    let n = b.len();
                    Value::Slice(p, 0, n)
                }
                v @ (Value::Slice(..) | Value::Any(..)) => {
                    if matches!(v, Value::Slice(..)) && !sequence { Value::Ref(p) } else { v.clone() }
                }
                _ if matches!(self.kind(to), TyKind::Any(..)) && !matches!(self.kind(from), TyKind::Any(..)) => {
                    Value::Any(from, Box::new(Value::Ref(p)))
                }
                _ if format => {
                    let mut out = String::new();
                    self.display(&Value::Ref(p), from, &mut out)?;
                    Value::text(&out)
                }
                _ => Value::Ref(p),
            },
        })
    }

    /// Text can only be cut between characters.
    fn whole_chars(&self, p: &Ptr, start: usize, len: usize) -> Run<()> {
        let Value::Text(b) = self.heap.look(self.heap.get(p)?)? else { return Ok(()) };
        for at in [start, start + len] {
            if b.get(at).is_some_and(|b| b & 0xC0 == 0x80) {
                return trap(format!("position {at} is inside a character"));
            }
        }
        Ok(())
    }

    fn optional_field(&mut self, base: u32, v: Value, step: Proj, to: Ty) -> Run<Value> {
        let seen = self.heap.look(&v)?.clone();
        let Value::Variant(tag, _) = &seen else { return Err(Fault::Shape.into()) };
        if *tag == 0 {
            return Ok(Value::option(None));
        }
        let inner = self.child(&v, 0)?;
        let cell = Loc::Value(inner).into_cell(&mut self.heap);
        // The pointers in front of the record
        let mut loc = Loc::Cell(cell);
        while let Loc::Cell(p) = &loc {
            let p = self.heap.follow(p)?;
            if !matches!(self.heap.get(&p)?, Value::Ptr(_) | Value::Own(_)) {
                break;
            }
            loc = self.enter(base, Loc::Cell(p), Proj::Deref(Pointer::View))?;
        }
        let part = match self.enter(base, loc, step)? {
            Loc::Cell(p) => Value::Ref(self.heap.follow(&p)?),
            Loc::Span(p, start, len) => Value::Slice(p, start, len),
            Loc::Value(v) => v,
        };
        // An optional field gives no second layer.
        let nested = matches!(self.heap.look(&part)?, Value::Variant(..)) && {
            let of = self.infer().is_option(to);
            of.is_some_and(|t| self.infer().is_option(t).is_none()) && {
                let of = of.unwrap();
                let Value::Variant(..) = self.heap.look(&part)? else { unreachable!() };
                !matches!(self.kind(of), TyKind::Adt(id, _) if matches!(self.p.adt(*id).shape, Shape::Variants(_)))
            }
        };
        Ok(if nested { part } else { Value::option(Some(part)) })
    }

    fn type_args(&mut self, inst: &Inst, types: &TypeArgs) -> TypeArgs {
        if inst.map.is_empty() {
            return types.clone();
        }
        types.iter().map(|(p, t)| (*p, self.ty(inst, *t))).collect()
    }

    /// The slot of some text that lives as long as the program
    pub fn literal(&mut self, s: &Rc<str>) -> Value {
        if !self.literals.contains_key(s) {
            let p = self.heap.put(Value::text(s));
            self.literals.insert(s.clone(), p);
        }
        Value::Slice(self.literals[s].clone(), 0, s.len())
    }

    fn make(&mut self, inst: &Rc<Inst>, base: u32, op: &Op, from: &[Operand], region: Option<Origin>, to: Ty) -> Run<Value> {
        Ok(match op {
            Op::Use { from: a, to: b } => {
                let v = self.operand(inst, base, &from[0])?;
                if a == b && !matches!(v, Value::Fail(_) | Value::Member(..)) {
                    return Ok(v);
                }
                let (a, b) = (self.ty(inst, *a), self.ty(inst, *b));
                self.convert(v, a, b)?
            }
            Op::Lit(l) => match l {
                Lit::Unit => Value::Unit,
                Lit::Int(n) => match self.kind(to) {
                    TyKind::Float(_) => Value::Float(*n as f64),
                    _ => match i128::try_from(*n) {
                        Ok(n) => Value::Int(n),
                        Err(_) => return trap("integers above `i128.MAX` aren't available in the interpreter yet"),
                    },
                },
                Lit::Neg(n) => match self.kind(to) {
                    TyKind::Float(_) => Value::Float(-(*n as f64)),
                    _ => Value::Int((*n as i128).wrapping_neg()),
                },
                Lit::Float(f) => Value::Float(self.round(*f, to)),
                Lit::Bool(b) => Value::Bool(*b),
                Lit::Char(c) => Value::Char(*c),
                Lit::Str(s) => self.literal(s),
                Lit::Bytes(b) => {
                    if !self.byte_literals.contains_key(b) {
                        let p = self.heap.put(Value::Text(b.to_vec()));
                        self.byte_literals.insert(b.clone(), p);
                    }
                    Value::Slice(self.byte_literals[b].clone(), 0, b.len())
                }
                Lit::Null => Value::Null,
            },
            Op::Copy(_) => {
                let Operand::Copy(p) = &from[0] else { return Err(Fault::Shape.into()) };
                let v = self.view(inst, base, p)?;
                self.duplicate(&v)?
            }
            Op::Alloc => {
                let v = self.operand(inst, base, &from[0])?;
                let ty = match self.kind(to) {
                    TyKind::RegionPtr(t) => *t,
                    _ => Ty::ERROR,
                };
                let region = self.region(inst, region.unwrap_or(Origin::Ambient))?;
                let p = self.heap.put(v);
                let Some(contents) = &mut self.regions[region as usize] else { return Err(Fault::Freed.into()) };
                if region != 0 {
                    contents.push((p.clone(), ty));
                }
                Value::Ptr(p)
            }
            Op::Format(pieces) => {
                let mut out = String::new();
                let mut values = from.iter();
                for p in pieces.iter() {
                    match p {
                        Piece::Text(t) => out.push_str(t),
                        Piece::Value(ty, spec) => {
                            let ty = self.ty(inst, *ty);
                            let v = self.operand(inst, base, values.next().ok_or(Fault::Shape)?)?;
                            self.format(&v, ty, spec, &mut out)?;
                        }
                    }
                }
                Value::Text(out.into_bytes())
            }
            Op::Binary { op, left, right, ty } => {
                let a = self.operand(inst, base, &from[0])?;
                let b = self.operand(inst, base, &from[1])?;
                let (left, right, ty) = (self.ty(inst, *left), self.ty(inst, *right), self.ty(inst, *ty));
                self.binary(*op, &a, &b, left, right, ty)?
            }
            Op::Unary { op, place, ty } => {
                let v = self.view(inst, base, place)?;
                let ty = self.ty(inst, *ty);
                self.unary(*op, &v, ty)?
            }
            Op::Range { start, end, inclusive } => {
                let elem = self.std_args(to, "Range").map_or(Ty::USIZE, |a| a[0]);
                let bound = |m: &mut Self, p: &Option<Place>| -> Run<Value> {
                    let Some(p) = p else { return Ok(Value::Unit) };
                    let v = m.view(inst, base, p)?;
                    let v = m.peel(&v, elem)?.0;
                    Ok(m.heap.look(&v)?.clone())
                };
                let (a, mut b) = (bound(self, start)?, bound(self, end)?);
                if let (true, Value::Int(n)) = (*inclusive, &mut b) {
                    *n += 1;
                }
                Value::tuple([a, b])
            }
            Op::Payload { option } => {
                let v = self.operand(inst, base, &from[0])?;
                if !option {
                    return Ok(v);
                }
                match v {
                    Value::Variant(1, inner) => inner.into_vec().remove(0),
                    v @ Value::Ref(_) => self.child(&v, 0)?,
                    _ => return Err(Fault::Shape.into()),
                }
            }
            Op::Pack { pack, parts, count } => return self.pack(inst, base, *pack, parts, *count, from, to),
            Op::Repeat(ty) => {
                let ty = self.ty(inst, *ty);
                let v = self.operand(inst, base, &from[0])?;
                let (elem, count) = match self.kind(ty) {
                    TyKind::Array(e, n) => (*e, *n),
                    _ => return trap("the length of this list isn't known"),
                };
                let TyKind::ConstInt(n) = *self.kind(count) else { return trap("the length of this array isn't known") };
                self.room(n.max(0) as usize)?;
                let v = self.convert_number(v, elem);
                if v.is_simple() {
                    Value::List(vec![v; n as usize])
                } else {
                    let mut list = Vec::new();
                    for _ in 1..n {
                        list.push(self.duplicate(&v)?);
                    }
                    if n > 0 {
                        list.push(v);
                    }
                    Value::List(list)
                }
            }
            Op::Convert { from: a, to: b } => {
                let v = self.operand(inst, base, &from[0])?;
                let (a, b) = (self.ty(inst, *a), self.ty(inst, *b));
                if let TyKind::Adt(..) = self.kind(b) {
                    return Ok(v); // a distinct type has the same value
                }
                let (v, _) = self.peel(&v, a)?;
                self.convert_checked(&v, b)?
            }
            Op::OptField(step) => {
                let Operand::Copy(p) = &from[0] else { return Err(Fault::Shape.into()) };
                let v = self.view(inst, base, p)?;
                self.optional_field(base, v, *step, to)?
            }
            Op::Duration(p, unit) => match self.load(inst, base, p)? {
                Value::Int(n) => Value::Int(n * *unit as i128),
                _ => return Err(Fault::Shape.into()),
            },
            Op::Global(g) => self.global(inst, g, to)?,
            Op::Closure(code) => self.closure(inst, base, code)?,
            Op::Spawn { closure, tasks } => {
                let f = self.heap.slot(base + closure).clone();
                let tasks = match tasks {
                    Some(l) => match self.resolve(inst, base, &Place::of(*l))? {
                        Loc::Cell(p) => Some(p),
                        _ => None,
                    },
                    None => None,
                };
                self.spawn(&f, tasks)?
            }
            Op::Default(f, i) => match self.params.get(&(*f, *i)).cloned() {
                Some(body) => self.evaluate(body, inst.map.clone(), inst.module)?,
                None => {
                    // Library functions have plain literals as defaults.
                    let decl = self.p.func(*f).decl.clone();
                    let default = decl.params.iter().filter(|p| p.ty.is_some()).nth(*i as usize).and_then(|p| p.default.as_ref());
                    match default.map(|d| &d.kind) {
                        Some(crate::ast::ExprKind::Int(n, _)) => Value::Int(*n as i128),
                        Some(crate::ast::ExprKind::Bool(b)) => Value::Bool(*b),
                        _ => return Err(Fault::Shape.into()),
                    }
                }
            },
            Op::Next(g) => {
                let v = self.view(inst, base, &Place::of(*g))?;
                self.next(&v)?.unwrap_or(Value::Gone)
            }
            Op::Compound { .. } | Op::Skip => return Err(Fault::Shape.into()),
        })
    }

    #[allow(clippy::too_many_arguments)]
    fn pack(
        &mut self,
        inst: &Rc<Inst>,
        base: u32,
        pack: Pack,
        parts: &[(Option<usize>, Ty, Ty)],
        count: usize,
        from: &[Operand],
        to: Ty,
    ) -> Run<Value> {
        let mut values = vec![Value::Gone; count];
        let mut rest = None;
        for (o, (slot, a, b)) in from.iter().zip(parts) {
            let v = self.operand(inst, base, o)?;
            let v = if a == b && !matches!(v, Value::Fail(_) | Value::Member(..)) {
                v
            } else {
                let (a, b) = (self.ty(inst, *a), self.ty(inst, *b));
                self.convert(v, a, b)?
            };
            match slot {
                Some(i) => values[*i] = v,
                None => rest = Some(v),
            }
        }
        if let Some(rest) = rest {
            let TyKind::Adt(id, args) = self.kind(to).clone() else { return Err(Fault::Shape.into()) };
            let types = self.parts_of(id, &args, None);
            let Value::Parts(old) = self.heap.look(&rest)?.clone() else { return Err(Fault::Shape.into()) };
            for (i, v) in old.into_vec().into_iter().enumerate() {
                if matches!(values[i], Value::Gone) {
                    values[i] = v;
                } else {
                    self.destroy(v, types[i].1)?;
                }
            }
        }
        if let Pack::Record(id) = pack {
            for (i, v) in values.iter_mut().enumerate().filter(|(_, v)| matches!(v, Value::Gone)) {
                let body = self.fields.get(&(id, i as u32)).cloned().ok_or(Fault::Shape)?;
                let module = self.p.adt(id).env.module;
                *v = self.evaluate(body, HashMap::new(), module)?;
            }
        }
        Ok(match pack {
            Pack::Tuple | Pack::Record(_) if count == 0 => Value::Unit,
            Pack::Tuple | Pack::Record(_) => Value::Parts(values.into()),
            Pack::Variant(_, v) => Value::Variant(v, values.into()),
            Pack::List => Value::List(values),
        })
    }

    /// Runs a constant or default.
    fn evaluate(&mut self, body: Rc<Body>, map: HashMap<ParamId, Ty>, module: ModId) -> Run<Value> {
        let inst = self.instance(Source::Fn(body), map, "constant".into(), module, false);
        self.push(inst, Vec::new(), Dest::Stop, 0, Vec::new())?;
        self.finish()
    }

    fn global(&mut self, inst: &Rc<Inst>, g: &Global, ty: Ty) -> Run<Value> {
        Ok(match g {
            Global::Variant(i) => Value::case(*i),
            Global::Fn(f, types) => Value::Fn(Rc::new(Function::Item(*f, self.type_args(inst, types)))),
            Global::Param(p) => {
                let t = inst.map.get(p).copied().unwrap_or(Ty::ERROR);
                match *self.kind(t) {
                    TyKind::ConstInt(n) => match self.kind(ty) {
                        TyKind::Bool => Value::Bool(n != 0),
                        TyKind::Char => Value::Char(char::from_u32(n as u32).unwrap_or('\0')),
                        _ => Value::Int(n),
                    },
                    _ => return trap("the value of this compile-time parameter isn't known"),
                }
            }
            Global::Limit { max } => match *self.kind(ty) {
                TyKind::Int(i) if *max && i.is_huge() => {
                    return trap("integers above `i128.MAX` aren't available in the interpreter yet");
                }
                TyKind::Int(i) => Value::Int(if *max { i.max() } else { i.min() }),
                TyKind::Float(32) => Value::Float(if *max { f32::MAX } else { f32::MIN } as f64),
                _ => Value::Float(if *max { f64::MAX } else { f64::MIN }),
            },
            Global::Const(c, types) => {
                let types = self.type_args(inst, types);
                Value::Ref(self.constant(*c, types)?)
            }
            Global::AbilityConst(a, name, t) => {
                let t = self.ty(inst, *t);
                match self.infer().known_impl(t, *a, &[]) {
                    Some((i, types)) if self.p.impl_(i).consts.contains_key(name) => {
                        let c = self.p.impl_(i).consts[name];
                        Value::Ref(self.constant(c, types.into())?)
                    }
                    _ => match self.kind(t) {
                        TyKind::Int(_) => Value::Int(0),
                        TyKind::Float(_) => Value::Float(0.0),
                        _ => return trap(format!("`{name}` of this type isn't available in the interpreter yet")),
                    },
                }
            }
        })
    }

    fn constant(&mut self, c: ConstId, types: TypeArgs) -> Run<Ptr> {
        let thread = if self.p.consts[c.0 as usize].decl.mutable { self.thread } else { 0 };
        let key = (c, types.clone(), thread);
        if let Some(p) = self.statics.get(&key) {
            return Ok(p.clone());
        }
        let Some(body) = self.values.get(&c).cloned() else {
            return trap("this library constant isn't available in the interpreter yet");
        };
        let module = self.p.consts[c.0 as usize].env.module;
        let v = self.evaluate(body.clone(), types.iter().copied().collect(), module)?;
        let from = body.locals[RETURN as usize].ty;
        let to = self.p.consts[c.0 as usize].ty.unwrap_or(from);
        let v = self.convert(v, from, to)?;
        let p = self.heap.put(v);
        self.statics.insert(key, p.clone());
        Ok(p)
    }

    fn closure(&mut self, inst: &Rc<Inst>, base: u32, code: &Rc<ClosureCode>) -> Run<Value> {
        let key = Rc::as_ptr(code) as usize;
        let known = inst.closures.borrow().get(&key).cloned();
        let body = match known {
            Some(i) => i,
            None => {
                let source = Source::Closure(code.clone());
                let new = self.instance(source, inst.map.clone(), inst.name.clone(), inst.module, false);
                inst.closures.borrow_mut().insert(key, new.clone());
                new
            }
        };
        let mut captures = Vec::new();
        let mut owned = Vec::new();
        for c in &code.captures {
            let slot = base + c.outer;
            let v = match &c.how {
                CaptureHow::Copy => match self.heap.slot(slot) {
                    Value::Gone => return Err(Fault::Gone.into()),
                    v => v.clone(),
                },
                CaptureHow::Share => match self.heap.slot(slot) {
                    Value::Ref(p) => Value::Ref(p.clone()),
                    _ => Value::Ref(self.heap.root(slot)),
                },
                CaptureHow::Take(paths) => {
                    let ty = inst.locals[c.outer as usize].ty;
                    let from = match self.heap.slot(slot) {
                        Value::Ref(p) => p.clone(),
                        _ => self.heap.root(slot),
                    };
                    let v = self.take_parts(from, paths)?;
                    let p = self.heap.put(v);
                    owned.push((p.clone(), ty));
                    Value::Ref(p)
                }
            };
            captures.push((c.inner, v));
        }
        let (ambient, regions) = (self.f().ambient, self.f().regions.clone());
        Ok(Value::Fn(Rc::new(Function::Closure { inst: body, captures, owned, ambient, regions })))
    }

    /// Moves some parts of a value out. In their new home, views take the
    /// place of the other parts.
    fn take_parts(&mut self, from: Ptr, paths: &[Vec<Proj>]) -> Run<Value> {
        if paths.iter().any(Vec::is_empty) {
            let v = self.heap.set(&from, Value::Gone)?;
            return if matches!(v, Value::Gone) { Err(Fault::Gone.into()) } else { Ok(v) };
        }
        let count = match self.heap.get(&from)? {
            Value::Parts(vs) => vs.len(),
            Value::Own(p) => {
                // Behind `Own`, the whole contents have to stay together.
                return Ok(Value::Ref(p.clone()));
            }
            _ => return Err(Fault::Shape.into()),
        };
        let mut parts = Vec::new();
        for i in 0..count {
            let inner: Vec<Vec<Proj>> = paths
                .iter()
                .filter(|p| p[0] == Proj::Field(i as u32))
                .map(|p| p[1..].to_vec())
                .collect();
            let part = from.part(i);
            parts.push(if inner.is_empty() { Value::Ref(part) } else { self.take_parts(part, &inner)? });
        }
        Ok(Value::Parts(parts.into()))
    }

    // ---- Calls ------------------------------------------------------------

    fn call_statement(&mut self, inst: &Rc<Inst>, base: u32, out: Local, args: &[CallArg], info: &Rc<CallInfo>, region: u32) -> Run<Step> {
        let mut values = Vec::with_capacity(args.len());
        for (i, a) in args.iter().enumerate() {
            let v = std::mem::replace(self.heap.slot_mut(base + a.local), Value::Gone);
            if matches!(v, Value::Gone) {
                // Only an `out` parameter may be without a value; it is a view.
                return Err(Fault::Gone.into());
            }
            let v = match info.params.get(i) {
                Some(p) if !matches!(v, Value::Ref(_) | Value::Int(_)) => {
                    let (from, to) = (inst.locals[a.local as usize].ty, self.ty(inst, *p));
                    if from == to { v } else { self.convert(v, from, to)? }
                }
                _ => v,
            };
            values.push(v);
        }
        if inst.body().locals[out as usize].view == Some(View::Edit) {
            let edited = args.iter().map(|a| inst.body().locals[a.local as usize].view == Some(View::Edit));
            self.edits = edited.enumerate().map(|(i, e)| (e as u32) << i).sum();
        }
        let mut after = After::Nothing;
        if info.optional {
            let first = values[0].clone();
            let Value::Variant(tag, _) = self.heap.look(&first)? else { return Err(Fault::Shape.into()) };
            if *tag == 0 {
                self.deliver(out, After::Nothing, Value::option(None))?;
                return Ok(Step::Next);
            }
            values[0] = self.child(&first, 0)?;
            let result = self.ty(inst, info.result);
            let _ = result;
            after = After::Some;
        }
        let target = match info.callee {
            Callee::Fn(f) => {
                let key = Rc::as_ptr(info) as usize;
                let known = inst.calls.borrow().get(&key).cloned();
                match known {
                    Some(t) => t,
                    None => {
                        let types = self.type_args(inst, &info.types);
                        let dynamic = self.dynamic(f, &types);
                        if let Some(param) = dynamic {
                            return self.call_dynamic(f, &types, param, values, out, after, region);
                        }
                        let t = self.target(f, &types)?;
                        inst.calls.borrow_mut().insert(key, t.clone());
                        t
                    }
                }
            }
            Callee::Value => {
                let f = values.pop().ok_or(Fault::Shape)?;
                let Value::Fn(f) = self.heap.look(&f)?.clone() else { return Err(Fault::Shape.into()) };
                match &*f {
                    Function::Item(f, types) => self.target(*f, types)?,
                    Function::Closure { .. } => {
                        self.enter_closure(&f, values, Dest::Local(out, after))?;
                        return Ok(Step::Switch);
                    }
                }
            }
            _ => return Err(Fault::Shape.into()),
        };
        self.enter_target(target, values, out, after, region)
    }

    fn enter_target(&mut self, target: Target, mut args: Vec<Value>, out: Local, mut after: After, region: u32) -> Run<Step> {
        match target {
            Target::Body(inst) => {
                // `x?.f()` where `f` gives an optional value itself
                if let After::Some = after {
                    let result = inst.locals[0].ty;
                    if self.infer().is_option(result).is_some() {
                        after = After::Nothing;
                    }
                }
                self.push(inst, args, Dest::Local(out, after), region, Vec::new())?;
                Ok(Step::Switch)
            }
            Target::Native(n) => {
                if let After::Some = after
                    && self.infer().is_option(n.result).is_some()
                {
                    after = After::Nothing;
                }
                args.shrink_to_fit();
                self.call_native(&n, args, out, after)
            }
        }
    }

    fn call_native(&mut self, n: &Rc<Native>, args: Vec<Value>, out: Local, after: After) -> Run<Step> {
        let closures: Vec<Value> = args.iter().filter(|a| matches!(a, Value::Fn(_))).cloned().collect();
        match (n.f)(self, n, args) {
            Ok(v) => {
                for c in closures {
                    self.free(c)?;
                }
                self.deliver(out, after, v)?;
                Ok(Step::Next)
            }
            Err(Stop::Block(w, args)) => {
                self.f().pending = Some((n.clone(), args, out, after));
                Err(Stop::Block(w, Vec::new()))
            }
            Err(Stop::Call(f, args, then)) => {
                let Value::Fn(f) = self.heap.look(&f)?.clone() else { return Err(Fault::Shape.into()) };
                match &*f {
                    Function::Closure { .. } => {
                        self.enter_closure(&f, args, Dest::Local(out, then))?;
                        Ok(Step::Switch)
                    }
                    Function::Item(f, types) => {
                        let t = self.target(*f, types)?;
                        self.enter_target(t, args, out, then, 0)
                    }
                }
            }
            Err(e) => Err(e),
        }
    }

    /// Whether the ability's method depends on what is behind an `any`, a
    /// pointer, or `Own`.
    fn dynamic(&mut self, f: FnId, types: &TypeArgs) -> Option<ParamId> {
        let Owner::Ability(a) = self.p.func(f).sig.owner else { return None };
        let param = self.p.ability(a).self_param;
        let ty = types.iter().find(|(p, _)| *p == param)?.1;
        let through = match self.kind(ty) {
            TyKind::Any(..) | TyKind::RegionPtr(_) => true,
            TyKind::Adt(id, _) => &*self.p.adt(*id).name == "Own",
            _ => false,
        };
        through.then_some(param)
    }

    #[allow(clippy::too_many_arguments)]
    fn call_dynamic(
        &mut self,
        f: FnId,
        types: &TypeArgs,
        param: ParamId,
        mut args: Vec<Value>,
        out: Local,
        after: After,
        region: u32,
    ) -> Run<Step> {
        let ty = types.iter().find(|(p, _)| *p == param).map_or(Ty::ERROR, |t| t.1);
        let first = args.first().cloned().ok_or(Fault::Shape)?;
        let edits = self.p.func(f).sig.self_convention == Some(crate::ast::Convention::Edit);
        let (v, actual) = if edits { self.peel_place(&first, ty)? } else { self.peel(&first, ty)? };
        args[0] = v;
        let types: TypeArgs = types.iter().map(|(p, t)| (*p, if *p == param { actual } else { *t })).collect();
        let target = self.target(f, &types)?;
        self.enter_target(target, args, out, after, region)
    }

    // ---- Generators -------------------------------------------------------

    /// The next item of a generator, or None at the end
    pub fn next(&mut self, g: &Value) -> Run<Option<Value>> {
        let Value::Object(o) = self.heap.look(g)?.clone() else { return Err(Fault::Shape.into()) };
        self.next_of(&o)
    }

    pub fn next_of(&mut self, o: &Rc<Object>) -> Run<Option<Value>> {
        self.count_steps(1)?;
        let Object::Generator(cell) = &**o else { return Err(Fault::Shape.into()) };
        let Ok(mut slot) = cell.try_borrow_mut() else { return trap("this generator is already running") };
        let mut g = std::mem::replace(&mut *slot, Generator::Done);
        drop(slot);
        let r = self.advance(&mut g);
        if !matches!(r, Ok(None)) {
            *cell.borrow_mut() = g;
        }
        r
    }

    fn advance(&mut self, g: &mut Generator) -> Run<Option<Value>> {
        Ok(match g {
            Generator::Done => None,
            Generator::Range(next, end) => {
                if next >= end {
                    return Ok(None);
                }
                *next += 1;
                Some(Value::Int(*next - 1))
            }
            Generator::Items(items, _) => items.pop_front(),
            Generator::Elements(p, at, end, copies) => {
                if at >= end {
                    return Ok(None);
                }
                *at += 1;
                let v = self.view_of(p.part(*at - 1))?;
                Some(if *copies { self.owned(v)? } else { v })
            }
            Generator::Map(inner, f, ty) => match self.next_of(inner)? {
                Some(v) => {
                    let new = self.invoke(&f.clone(), vec![v.clone()])?;
                    self.destroy(v, *ty)?;
                    Some(new)
                }
                None => None,
            },
            Generator::Filter(inner, f, ty) => loop {
                let Some(v) = self.next_of(inner)? else { return Ok(None) };
                let (keep, v) = self.test(&f.clone(), v)?;
                if keep {
                    break Some(v);
                }
                self.destroy(v, *ty)?;
            },
            Generator::Enumerate(inner, n) => match self.next_of(inner)? {
                Some(v) => {
                    *n += 1;
                    Some(Value::tuple([Value::Int(*n - 1), v]))
                }
                None => None,
            },
            Generator::Take(inner, left) => {
                if *left == 0 {
                    return Ok(None);
                }
                *left -= 1;
                self.next_of(inner)?
            }
            Generator::Skip(inner, count, ty) => {
                for _ in 0..std::mem::take(count) {
                    let Some(v) = self.next_of(inner)? else { return Ok(None) };
                    self.destroy(v, *ty)?;
                }
                self.next_of(inner)?
            }
            Generator::StepBy(inner, step, first, ty) => {
                if !std::mem::replace(first, false) {
                    for _ in 1..*step {
                        let Some(v) = self.next_of(inner)? else { return Ok(None) };
                        self.destroy(v, *ty)?;
                    }
                }
                self.next_of(inner)?
            }
            Generator::Zip(a, b) => match (self.next_of(a)?, self.next_of(b)?) {
                (Some(a), Some(b)) => Some(Value::tuple([a, b])),
                _ => None,
            },
            Generator::Lines(reader, line) => natives::next_line(self, reader, line)?,
        })
    }

    /// A view of a part of memory. It is never a copy, because an `edit`
    /// view has to reach the original.
    pub fn view_of(&mut self, p: Ptr) -> Run<Value> {
        let p = self.heap.follow(&p)?;
        match self.heap.get(&p)? {
            Value::Gone => Err(Fault::Gone.into()),
            _ => Ok(Value::Ref(p)),
        }
    }

    /// Shows a value to a function that answers yes or no.
    pub fn test(&mut self, f: &Value, v: Value) -> Run<(bool, Value)> {
        let (shown, slot) = if v.is_simple() && !matches!(v, Value::Text(_)) {
            (v.clone(), None)
        } else {
            let p = self.heap.put(v.clone());
            (Value::Ref(p.clone()), Some(p))
        };
        let answer = self.invoke(f, vec![shown])?;
        if let Some(p) = slot {
            self.heap.remove(&p)?;
        }
        match answer {
            Value::Bool(b) => Ok((b, v)),
            _ => Err(Fault::Shape.into()),
        }
    }

    // ---- Conversions and operators ----------------------------------------

    pub fn round(&self, f: f64, ty: Ty) -> f64 {
        if let TyKind::Float(32) = self.kind(ty) { f as f32 as f64 } else { f }
    }

    fn convert_number(&self, v: Value, to: Ty) -> Value {
        match (&v, self.kind(to)) {
            (Value::Int(n), TyKind::Float(_)) => Value::Float(*n as f64),
            _ => v,
        }
    }

    /// Conversions that happen by themselves
    pub fn convert(&mut self, v: Value, from: Ty, to: Ty) -> Run<Value> {
        let (a, b) = (self.kind(from).clone(), self.kind(to).clone());
        if let TyKind::Fallible(ok, error) = b {
            let (from_ok, from_error) = match a {
                TyKind::Fallible(t, e) => (t, e),
                _ => (from, Ty::NEVER),
            };
            return match v {
                Value::Fail(e) => Ok(Value::fail(self.convert(*e, from_error, error)?)),
                v => self.convert(v, from_ok, ok),
            };
        }
        if let Value::Fail(e) = v {
            let from = if let TyKind::Fallible(_, e) = a { e } else { from };
            return self.convert(*e, from, to);
        }
        if let TyKind::Fallible(t, _) = a {
            return self.convert(v, t, to);
        }
        if let TyKind::ErrorSet(_) = b {
            return Ok(match v {
                Value::Member(..) | Value::Ref(_) => v,
                v => Value::Member(from, Box::new(v)),
            });
        }
        if let (Value::Member(t, inner), false) = (&v, matches!(b, TyKind::Any(..) | TyKind::Param(_))) {
            let _ = t;
            return Ok((**inner).clone());
        }
        if from == to {
            return Ok(v);
        }
        Ok(match (a, b) {
            (TyKind::Any(..), TyKind::Any(..)) => v,
            (_, TyKind::Any(..)) => Value::Any(from, Box::new(v)),
            (TyKind::RegionPtr(a), TyKind::RegionPtr(b)) if a != b && !matches!(v, Value::Any(..)) => match self.kind(b) {
                TyKind::Any(..) => Value::Any(a, Box::new(v)),
                _ => v,
            },
            (_, TyKind::Refined(base, lo, hi)) => {
                let v = self.convert(v, from, base)?;
                if let Value::Int(n) = &v
                    && !(lo..=hi).contains(n)
                {
                    return trap(format!("{n} is outside the range {lo}..={hi}"));
                }
                v
            }
            (TyKind::Tuple(a), TyKind::Tuple(b)) => match v {
                Value::Parts(vs) => {
                    let vs = vs.into_vec().into_iter().zip(a.iter().zip(b.iter()));
                    Value::Parts(vs.map(|(v, (a, b))| self.convert(v, *a, *b)).collect::<Run<_>>()?)
                }
                v => v,
            },
            (TyKind::Adt(x, a), TyKind::Adt(y, b)) if x == y && !a.is_empty() => {
                let name = self.p.adt(x).name.clone();
                match (&*name, v) {
                    ("Own", v) if !matches!(v, Value::Any(..)) && matches!(self.kind(b[0]), TyKind::Any(..)) => {
                        Value::Any(a[0], Box::new(v))
                    }
                    ("Option", Value::Variant(1, inner)) => {
                        let v = self.convert(inner.into_vec().remove(0), a[0], b[0])?;
                        Value::option(Some(v))
                    }
                    (_, v) => v,
                }
            }
            (_, TyKind::Float(_)) => self.convert_number(v, to),
            _ => v,
        })
    }

    /// `u8(x)`: traps if the value doesn't fit.
    fn convert_checked(&mut self, v: &Value, to: Ty) -> Run<Value> {
        let v = self.heap.look(v)?.clone();
        let shown = |m: &Self| m.p.show(to);
        let (base, limits) = match *self.kind(to) {
            TyKind::Refined(t, lo, hi) => (t, Some((lo, hi))),
            _ => (to, None),
        };
        match self.kind(base) {
            TyKind::Int(i) => {
                let n = match v {
                    Value::Int(n) => n,
                    Value::Char(c) => c as i128,
                    Value::Bool(b) => b as i128,
                    Value::Float(f) => {
                        let whole = f.trunc();
                        if !whole.is_finite() || whole.abs() > 1e37 {
                            return trap(format!("{f} doesn't fit in `{}`", shown(self)));
                        }
                        whole as i128
                    }
                    _ => return Err(Fault::Shape.into()),
                };
                let (lo, hi) = limits.unwrap_or((i.min(), i.max()));
                if n < lo || n > hi {
                    return trap(format!("{n} doesn't fit in `{}`, which holds {lo}..={hi}", shown(self)));
                }
                Ok(Value::Int(n))
            }
            TyKind::Float(_) => Ok(Value::Float(match v {
                Value::Int(n) => self.round(n as f64, base),
                Value::Float(f) => self.round(f, base),
                _ => return Err(Fault::Shape.into()),
            })),
            TyKind::Char => match v {
                Value::Int(n) => match u32::try_from(n).ok().and_then(char::from_u32) {
                    Some(c) => Ok(Value::Char(c)),
                    None => trap(format!("{n} isn't the number of a character")),
                },
                v => Ok(v),
            },
            _ => Ok(v),
        }
    }

    pub fn fit(&self, i: IntTy, n: Option<i128>, what: impl FnOnce() -> String, ty: Ty) -> Run<Value> {
        if let Some(n) = n
            && i.min() <= n
            && n <= i.max()
        {
            return Ok(Value::Int(n));
        }
        match (i.overflow, n) {
            (Overflow::Wrap, Some(n)) => Ok(Value::Int(wrap(i, n))),
            (Overflow::Saturate, Some(n)) => Ok(Value::Int(n.clamp(i.min(), i.max()))),
            _ => trap(format!("{} doesn't fit in `{}`", what(), self.p.show(ty))),
        }
    }

    pub fn binary(&mut self, op: BinaryOp, a: &Value, b: &Value, left: Ty, right: Ty, ty: Ty) -> Run<Value> {
        use BinaryOp::*;
        // The common case first: numbers
        if let (Value::Int(x), Value::Int(y)) = (a, b) {
            let (x, y) = (*x, *y);
            let answer = match op {
                Eq => x == y,
                Ne => x != y,
                Lt => x < y,
                Le => x <= y,
                Gt => x > y,
                Ge => x >= y,
                _ => return self.int_operation(op, x, y, ty),
            };
            return Ok(Value::Bool(answer));
        }
        let ((a, left), (b, right)) = (self.peel(a, left)?, self.peel(b, right)?);
        match (&a, &b) {
            (Value::Int(_), Value::Int(_)) => {
                let ty = self.plain_type(ty);
                return self.binary(op, &a, &b, left, right, ty);
            }
            (Value::Float(x), Value::Float(y)) => {
                let (x, y) = (*x, *y);
                return Ok(match op {
                    Add => Value::Float(self.round(x + y, ty)),
                    Sub => Value::Float(self.round(x - y, ty)),
                    Mul => Value::Float(self.round(x * y, ty)),
                    Div => Value::Float(self.round(x / y, ty)),
                    Rem => Value::Float(self.round(x % y, ty)),
                    Eq => Value::Bool(x == y),
                    Ne => Value::Bool(x != y),
                    Lt => Value::Bool(x < y),
                    Le => Value::Bool(x <= y),
                    Gt => Value::Bool(x > y),
                    Ge => Value::Bool(x >= y),
                    _ => return Err(Fault::Shape.into()),
                });
            }
            (Value::Bool(x), Value::Bool(y)) if matches!(op, BitAnd | BitOr | BitXor) => {
                return Ok(Value::Bool(match op {
                    BitAnd => x & y,
                    BitOr => x | y,
                    _ => x ^ y,
                }));
            }
            _ => {}
        }
        // Each lane of a vector or mask
        if let TyKind::Simd(e, _) = *self.kind(left) {
            let (xs, ys) = (self.heap.look(&a)?.clone(), self.heap.look(&b)?.clone());
            let (Value::List(xs), Value::List(ys)) = (xs, ys) else { return Err(Fault::Shape.into()) };
            let lanes = xs.iter().zip(&ys).map(|(x, y)| self.binary(op, x, y, e, e, e));
            return Ok(Value::List(lanes.collect::<Run<_>>()?));
        }
        if let TyKind::Mask(_) = self.kind(left) {
            let (xs, ys) = (self.heap.look(&a)?.clone(), self.heap.look(&b)?.clone());
            let (Value::List(xs), Value::List(ys)) = (xs, ys) else { return Err(Fault::Shape.into()) };
            let lanes = xs.iter().zip(&ys).map(|(x, y)| self.binary(op, x, y, Ty::BOOL, Ty::BOOL, Ty::BOOL));
            return Ok(Value::List(lanes.collect::<Run<_>>()?));
        }
        let (ability, method) = match op {
            Eq | Ne => return Ok(Value::Bool(self.equal(&a, &b, left)? == (op == Eq))),
            Lt | Le | Gt | Ge => {
                let o = self.compare(&a, &b, left)?;
                return Ok(Value::Bool(match op {
                    Lt => o.is_lt(),
                    Le => o.is_le(),
                    Gt => o.is_gt(),
                    _ => o.is_ge(),
                }));
            }
            Add => ("Add", "add"),
            Sub => ("Sub", "sub"),
            Mul => ("Mul", "mul"),
            Div => ("Div", "div"),
            Rem => ("Rem", "rem"),
            BitAnd => ("BitAnd", "bit_and"),
            BitOr => ("BitOr", "bit_or"),
            _ => ("BitXor", "bit_xor"),
        };
        let ability = self.p.lang_ability(ability);
        self.call_ability(ability, method, left, vec![a, b])
    }

    fn plain_type(&mut self, mut ty: Ty) -> Ty {
        loop {
            ty = match *self.kind(ty) {
                TyKind::Refined(t, ..) | TyKind::RegionPtr(t) => t,
                _ => return ty,
            }
        }
    }

    fn int_operation(&mut self, op: BinaryOp, x: i128, y: i128, ty: Ty) -> Run<Value> {
        use BinaryOp::*;
        let ty = self.plain_type(ty);
        // Library types such as `Duration` are numbers inside.
        let i = match self.kind(ty) {
            TyKind::Int(i) => *i,
            _ => IntTy { signed: true, bits: 128, overflow: Overflow::Trap },
        };
        let show = || format!("{x} {} {y}", op.symbol());
        let width = if i.bits == 0 { 64 } else { i.bits as i128 };
        let n = match op {
            Add => x.checked_add(y),
            Sub => x.checked_sub(y),
            Mul => match x.checked_mul(y) {
                None if i.overflow == Overflow::Wrap => Some(x.wrapping_mul(y)),
                n => n,
            },
            Div | Rem if y == 0 => return trap(format!("{} divides by zero", show())),
            Div => x.checked_div(y),
            Rem => x.checked_rem(y),
            BitAnd => Some(x & y),
            BitOr => Some(x | y),
            BitXor => Some(x ^ y),
            Shl | Shr if y < 0 || y >= width => {
                return trap(format!("{} shifts by more than the {width} bits of `{}`", show(), self.p.show(ty)));
            }
            Shl => return Ok(Value::Int(wrap(i, x.wrapping_shl(y as u32)))),
            Shr => Some(x >> y),
            _ => return Err(Fault::Shape.into()),
        };
        self.fit(i, n, show, ty)
    }

    fn unary(&mut self, op: UnaryOp, v: &Value, ty: Ty) -> Run<Value> {
        let (v, of) = self.peel(v, ty)?;
        match (op, &v) {
            (UnaryOp::Neg, Value::Int(n)) => {
                let n = *n;
                match *self.kind(of) {
                    TyKind::Int(i) => self.fit(i, n.checked_neg(), || format!("-({n})"), of),
                    _ => Ok(Value::Int(-n)),
                }
            }
            (UnaryOp::Neg, Value::Float(f)) => Ok(Value::Float(-f)),
            (UnaryOp::BitNot, Value::Int(n)) => match *self.kind(of) {
                TyKind::Int(i) => Ok(Value::Int(wrap(i, !n))),
                _ => Err(Fault::Shape.into()),
            },
            (UnaryOp::Neg, _) => {
                if let Value::List(vs) = self.heap.look(&v)? {
                    let lanes = vs.iter().map(|v| if let Value::Float(f) = v { Value::Float(-f) } else { v.clone() });
                    return Ok(Value::List(lanes.collect()));
                }
                let ability = self.p.lang_ability("Neg");
                self.call_ability(ability, "neg", of, vec![v])
            }
            (UnaryOp::BitNot, _) => match self.heap.look(&v)? {
                Value::List(vs) => {
                    let lanes = vs.iter().map(|v| if let Value::Bool(b) = v { Value::Bool(!b) } else { v.clone() });
                    Ok(Value::List(lanes.collect()))
                }
                _ => Err(Fault::Shape.into()),
            },
            _ => Err(Fault::Shape.into()),
        }
    }
}

impl Loc {
    fn into_cell(self, heap: &mut Heap) -> Ptr {
        match self {
            Loc::Cell(p) | Loc::Value(Value::Ref(p)) => p,
            Loc::Value(v) => heap.put(v),
            Loc::Span(p, start, len) => heap.put(Value::Slice(p, start, len)),
        }
    }
}

impl Frame {
    fn limit(&self) -> Option<Instant> {
        match self.dest {
            Dest::Local(_, After::Limit(t, _)) => Some(t),
            _ => None,
        }
    }

    fn span_before(&self) -> Span {
        let stmts = &self.inst.body().blocks[self.block].stmts;
        self.at.checked_sub(1).and_then(|i| stmts.get(i)).map_or(Span::default(), |s| s.span)
    }

}

/// The value that is left when only the bits of the type are kept
pub fn wrap(i: IntTy, n: i128) -> i128 {
    let bits = if i.bits == 0 { 64 } else { i.bits as u32 };
    if bits >= 128 {
        return n;
    }
    let low = n & ((1i128 << bits) - 1);
    if i.signed && low >> (bits - 1) & 1 == 1 { low - (1i128 << bits) } else { low }
}
