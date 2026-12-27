//! Function bodies: every block becomes a label, every statement a C block.

use std::collections::HashSet;
use std::fmt::Write;

use super::*;
use crate::ast::{ExprKind, UnaryOp};
use crate::exhaust::Pat;
use crate::facts::{Callee, Global, Key as At, Pointer, Proj};
use crate::mir::*;
use crate::show::Spec;

pub(super) struct ClosureJob {
    name: String,
    code: Rc<ClosureCode>,
    map: Rc<Map>,
    title: Rc<str>,
    module: ModId,
    sig: Sig,
    env: Option<String>,
    fields: Vec<Field>,
    regions: Vec<u32>,
}

/// A variable in the environment of a closure
#[derive(Clone, Copy)]
struct Field {
    inner: Local,
    held: Held,
    /// The closure owns it, but gives it or a part of it away.
    given: bool,
    /// It is where a `scope` keeps its tasks.
    tasks: bool,
}

/// How the environment of a closure holds a variable
#[derive(Clone, Copy, PartialEq)]
enum Held {
    /// The variable itself, which outlives the closure
    Pointer,
    /// A view. It may have been in the memory of the variable.
    View,
    /// A copy that each call starts with
    Copy,
    /// The closure owns it now.
    Own,
}

/// Temporaries whose type in the graph is only a placeholder
#[derive(Clone, Copy, PartialEq)]
enum Special {
    No,
    /// The value of an index expression
    Index(Ty),
    /// What a `subscript` gave
    Element(Ty),
    /// Counts through a range of these numbers. `true` if it ends before the
    /// last number of the type.
    Count(Ty, bool),
    /// Counts elements.
    Start,
    Tasks,
}

struct Slot {
    ty: Ty,
    c: String,
    pointer: bool,
    /// A view that can hold the bits of a value itself
    storage: bool,
    view: bool,
    /// Whether the graph calls it a view, even if it is a generator
    of_views: bool,
    /// It is cleaned up here if it has a value.
    flag: bool,
    /// The caller tells whether there is an old value.
    out: bool,
    param: bool,
    /// An `edit` slice of which the function uses a copy of its own, so that
    /// the C compiler knows that writing an element doesn't change its length
    near: bool,
    /// Whether a generator had another item
    has: bool,
    special: Special,
    /// Parts that are moved out on their own
    moved: Vec<Vec<Proj>>,
}

enum Source {
    Fn(Rc<Body>),
    Closure(Rc<ClosureCode>),
}

impl Source {
    fn body(&self) -> &Body {
        match self {
            Source::Fn(b) => b,
            Source::Closure(c) => &c.body,
        }
    }
}

struct Frame {
    source: Rc<Source>,
    map: Rc<Map>,
    slots: Vec<Slot>,
    out: String,
    is_drop: bool,
    /// The result can lead to other data, so it must not lead into this frame.
    gives_views: bool,
    /// Something that is called here may be stopped.
    stops: bool,
    /// What happens right before the function returns
    ends: String,
    /// Temporaries with a range `a..<b`
    plain: HashSet<Local>,
}

#[derive(Clone, Copy, PartialEq, Debug)]
enum Kind {
    /// Something with an address
    Cell,
    Value,
}

#[derive(Clone)]
struct Loc {
    e: String,
    ty: Ty,
    kind: Kind,
    /// It may be a part of this local's own memory.
    root: Option<Local>,
}

impl Loc {
    fn address(&self) -> String {
        match self.e.strip_prefix("(*").and_then(|e| e.strip_suffix(')')) {
            Some(p) if p.chars().all(|c| c.is_alphanumeric() || c == '_') => p.to_string(),
            _ => format!("&{}", self.e),
        }
    }
}

fn reachable(body: &Body) -> Vec<bool> {
    let mut seen = vec![false; body.blocks.len()];
    let mut queue = vec![0];
    while let Some(b) = queue.pop() {
        if !std::mem::replace(&mut seen[b], true) && !body.blocks[b].returns {
            queue.extend(&body.blocks[b].next);
        }
    }
    seen
}

/// Library functions that wait, and so can be stopped
fn library_waits(owner: &str, name: &str) -> bool {
    match owner {
        "Task" | "Job" => name == "join",
        "Sender" => name == "send",
        "Receiver" => name == "recv",
        "Mutex" => name == "with",
        "RwLock" => name != "new",
        "ThreadPerCore" | "WorkStealing" | "Local" => name == "run",
        "TcpStream" => name != "shutdown",
        "TcpListener" => name == "accept",
        "std.time" => name == "sleep" || name == "with_timeout",
        "std.task" => name == "join_all",
        "std.os.posix" => name == "wait_readable",
        "core.arch" => name == "spin_hint",
        _ => false,
    }
}

/// Regions that a closure uses but doesn't start, and whether it allocates
fn regions_of(body: &Body, used: &mut Vec<u32>) -> bool {
    let mut allocates = false;
    let mut own = Vec::new();
    let mut found = Vec::new();
    for s in body.blocks.iter().flat_map(|b| &b.stmts) {
        let origin = match &s.kind {
            StmtKind::Assign(_, Rvalue::Make { op: Op::Closure(c), .. }) => {
                allocates = true;
                regions_of(&c.body, &mut found);
                None
            }
            StmtKind::Assign(_, Rvalue::Make { region, .. }) => *region,
            StmtKind::Assign(_, Rvalue::Call { region, .. }) => Some(*region),
            StmtKind::Run(Run::EnterRegion { id, .. }) => {
                own.push(*id);
                None
            }
            StmtKind::Run(Run::Subscript { .. }) => Some(Origin::Ambient),
            _ => None,
        };
        allocates |= origin.is_some_and(|o| o != Origin::Heap);
        if let Some(Origin::Region(id)) = origin {
            found.push(id);
        }
    }
    for id in found {
        if !own.contains(&id) && !used.contains(&id) {
            used.push(id);
        }
    }
    allocates
}

impl Gen<'_> {
    // ---- Waiting ----------------------------------------------------------

    /// Finds the functions that may wait, and whether anything can be stopped
    /// while it does.
    pub(super) fn find_waits(&mut self) {
        fn starts(body: &Body) -> bool {
            body.blocks.iter().flat_map(|b| &b.stmts).any(|s| match &s.kind {
                StmtKind::Assign(_, Rvalue::Make { op: Op::Spawn { .. }, .. }) => true,
                StmtKind::Assign(_, Rvalue::Make { op: Op::Closure(c), .. }) => starts(&c.body),
                _ => false,
            })
        }
        for f in (0..self.p.fns.len() as u32).map(FnId) {
            if self.p.func(f).decl.body.is_none() {
                let (owner, name) = self.library_name(f);
                if library_waits(&owner, &name) {
                    self.waits.insert(f);
                    self.stops |= (name == "with_timeout" || owner == "std.thread") && self.p.module(self.p.func(f).env.module).interface;
                }
            }
        }
        self.stops |= self.fns.values().any(|b| starts(b));
        loop {
            let found = self.fns.iter().filter(|(f, b)| !self.waits.contains(f) && self.body_waits(b));
            let mut more: Vec<FnId> = found.map(|(f, _)| *f).collect();
            // A method of an ability waits if one of its implementations does.
            for f in (0..self.p.fns.len() as u32).map(FnId).filter(|f| !self.waits.contains(f)) {
                let sig = &self.p.func(f).sig;
                let Owner::Ability(a) = sig.owner else { continue };
                let all = self.p.impls_of.get(&a).into_iter().flatten();
                if all.filter_map(|i| self.p.impl_(*i).fns.get(&sig.name)).any(|g| self.waits.contains(g)) {
                    more.push(f);
                }
            }
            if more.is_empty() {
                break;
            }
            self.waits.extend(more);
        }
    }

    fn body_waits(&self, body: &Body) -> bool {
        body.blocks.iter().flat_map(|b| &b.stmts).any(|s| match &s.kind {
            StmtKind::Read(p) => body.locals[p.local as usize].kind == LocalKind::Tasks,
            StmtKind::Assign(_, Rvalue::Call { info, .. }) | StmtKind::Run(Run::Subscript { info, .. }) => self.call_waits(info),
            _ => false,
        })
    }

    fn call_waits(&self, info: &CallInfo) -> bool {
        match info.callee {
            Callee::Fn(f) => self.waits.contains(&f),
            _ => true,
        }
    }

    /// After a call that may have been stopped
    fn check_stop(&mut self, f: &mut Frame, info: &CallInfo) {
        if f.stops && self.call_waits(info) {
            f.out += "if (AE_UNLIKELY(ae_unwinding)) goto stop; ";
        }
    }

    // ---- Functions --------------------------------------------------------

    #[allow(clippy::too_many_arguments)]
    pub(super) fn body(&mut self, name: String, body: Rc<Body>, map: Rc<Map>, title: Rc<str>, module: ModId, sig: Sig, is_drop: bool) {
        (self.module, self.title) = (module, title);
        let subscript = body.subscript;
        let head = self.head(&name, &sig, subscript);
        let mut f = self.frame(Source::Fn(body), map, &sig, &[], is_drop);
        self.blocks(&mut f);
        let before = self.code.len();
        self.finish(f, head.clone(), String::new());
        self.unroll(&name, &head, before);
    }

    /// A small function that calls itself more than once gets copies of itself
    /// put into it, so that there are fewer calls. C compilers do that for
    /// other functions only. The function starts at `before` in the code.
    fn unroll(&mut self, name: &str, head: &str, before: usize) {
        // Statements in all copies together
        const MOST: usize = 900;
        let call = format!("{name}(");
        let text = &self.code[before + head.len()..];
        let calls = text.matches(&call).count();
        let size = text.lines().filter(|l| l.starts_with("    {")).count();
        if calls < 2 {
            return;
        }
        let (mut levels, mut copies, mut all) = (0, 1, size);
        while levels < 4 && all + copies * calls * size <= MOST {
            copies *= calls;
            all += copies * size;
            levels += 1;
        }
        let text = text.to_string();
        self.code.truncate(before);
        for level in (0..=levels).rev() {
            // The innermost copy calls the function itself.
            let own = if level == 0 { call.clone() } else { format!("{name}_{level}(") };
            let next = if level == levels { call.clone() } else { format!("{name}_{}(", level + 1) };
            if level > 0 {
                self.code += "__attribute__((always_inline)) inline ";
            }
            self.code += &head.replace(&call, &own);
            self.code += &text.replace(&call, &next);
        }
    }

    pub(super) fn closure_body(&mut self, job: ClosureJob) {
        (self.module, self.title) = (job.module, job.title);
        let head = self.closure_head(&job.name, &job.sig);
        let mut f = self.frame(Source::Closure(job.code), job.map, &job.sig, &job.fields, false);
        let mut start = String::new();
        if let Some(env) = &job.env {
            let _ = writeln!(start, "    struct {env}* e = (void*)env;\n    amb = e->amb;");
            for r in &job.regions {
                let _ = writeln!(start, "    ae_region* r{r} = e->r{r};");
            }
            for (i, Field { inner: l, held, given, .. }) in job.fields.iter().enumerate() {
                if *given {
                    let _ = writeln!(start, "    a{l} = e->h{i};");
                    let slot = &f.slots[*l as usize];
                    let ty = slot.ty;
                    if !slot.moved.is_empty() {
                        let any: Vec<String> = (0..slot.moved.len()).map(|k| format!("m{l}_{k}")).collect();
                        let rest = self.drop_rest(&f, *l, &format!("(*l{l})"), ty, &[]);
                        let _ = write!(f.ends, "if (a{l} && ({})) {{ {rest}a{l} = false; }} ", any.join(" || "));
                    }
                    let _ = write!(f.ends, "e->h{i} = a{l}; ");
                }
                let _ = match held {
                    Held::Pointer | Held::Copy => writeln!(start, "    l{l} = e->c{i};"),
                    Held::Own => writeln!(start, "    l{l} = &e->c{i};"),
                    Held::View => writeln!(start, "    l{l} = e->c{i}; if (l{l} == &e->s{i}) {{ s{l} = e->s{i}; l{l} = &s{l}; }}"),
                };
            }
        }
        self.blocks(&mut f);
        self.finish(f, head, start);
    }

    fn closure_head(&mut self, name: &str, sig: &Sig) -> String {
        let mut out = format!("static {} {name}(ae_env* env, ae_region* amb", self.c(sig.result));
        for (i, (c, t)) in sig.params.iter().enumerate() {
            let _ = write!(out, ", {} l{}", self.param_type(*c, *t), i + 1);
        }
        out + ")"
    }

    fn frame(&mut self, source: Source, map: Rc<Map>, sig: &Sig, held: &[Field], is_drop: bool) -> Frame {
        let source = Rc::new(source);
        let body = source.body();
        let stops = self.stops && !is_drop && self.body_waits(body);
        let params = sig.params.len();
        let mut slots = Vec::new();
        let mut moved: HashMap<Local, Vec<Vec<Proj>>> = HashMap::new();
        let mut dead = HashSet::new();
        for s in body.blocks.iter().flat_map(|b| &b.stmts) {
            match &s.kind {
                StmtKind::Assign(_, Rvalue::Make { from, .. }) => {
                    for o in from {
                        if let Operand::Move(p) = o
                            && !p.proj.is_empty()
                        {
                            let list = moved.entry(p.local).or_default();
                            if !list.contains(&p.proj) {
                                list.push(p.proj.clone());
                            }
                        }
                    }
                }
                StmtKind::Dead(l) => drop(dead.insert(*l)),
                _ => {}
            }
        }
        for (i, l) in body.locals.iter().enumerate() {
            let param = i > 0 && i <= params;
            let ty = match i {
                0 => sig.result,
                _ if param => sig.params[i - 1].1,
                _ => self.subst(l.ty, &map),
            };
            let of_views = l.view.is_some();
            let view = of_views && !self.is_generator(ty);
            let field = held.iter().find(|h| h.inner as usize == i);
            let captured = field.map(|h| h.held);
            let by_value = param && matches!(sig.params[i - 1].0, Convention::Read | Convention::Move)
                && (sig.params[i - 1].0 == Convention::Move || self.is_small(ty));
            let pointer = match captured {
                Some(h) => h != Held::Copy,
                None if param => !by_value,
                None => view && i != 0,
            };
            let owned = !view && !pointer && captured.is_none() && i != 0 && matches!(l.kind, LocalKind::Var | LocalKind::Temp | LocalKind::Moved(_));
            let flag = owned && self.drops(ty) && dead.contains(&(i as Local))
                || i == 0 && stops && !view && self.drops(ty)
                || field.is_some_and(|h| h.given);
            let tasks = l.kind == LocalKind::Tasks || field.is_some_and(|h| h.tasks);
            slots.push(Slot {
                ty,
                c: if tasks { "ae_scope".into() } else { self.c(ty) },
                pointer,
                storage: view && pointer && !param && matches!(captured, None | Some(Held::View)),
                view,
                of_views,
                flag,
                out: param && sig.params[i - 1].0 == Convention::Out && self.drops(ty),
                param,
                near: false,
                has: false,
                special: if tasks { Special::Tasks } else { Special::No },
                moved: if flag { moved.remove(&(i as Local)).unwrap_or_default() } else { Vec::new() },
            });
        }
        let result = slots[0].ty;
        let views = |k: &TyKind| matches!(k, TyKind::Str | TyKind::Slice(_) | TyKind::RegionPtr(_));
        let gives_views = slots[0].view || body.subscript || self.p.types.contains(result, &views);
        let mut ends = String::new();
        if held.is_empty() && !gives_views && !self.drops(result) {
            for i in self.near_slices(sig) {
                slots[i].near = true;
                let _ = write!(ends, "*from{i} = near{i}; ");
            }
        }
        Frame { source, map, slots, out: String::new(), is_drop, gives_views, stops, ends, plain: HashSet::new() }
    }

    /// The `edit` parameters that are slices, if nothing that the function can
    /// reach is able to keep a pointer to one of them. Such things, closures
    /// and generators, have to be cleaned up.
    fn near_slices(&mut self, sig: &Sig) -> Vec<usize> {
        let mut found = Vec::new();
        for (i, (c, ty)) in sig.params.iter().enumerate() {
            if !matches!(c, Convention::Edit | Convention::Out) {
                continue;
            }
            let element = match self.kind(*ty) {
                TyKind::Slice(e) if *c == Convention::Edit => Some(*e),
                _ => None,
            };
            if self.drops(element.unwrap_or(*ty)) {
                return Vec::new();
            }
            found.extend(element.map(|_| i + 1));
        }
        found
    }

    fn finish(&mut self, f: Frame, head: String, start: String) {
        let mut out = format!("{head} {{\n");
        for (i, l) in f.slots.iter().enumerate() {
            let c = match l.special {
                Special::No => l.c.clone(),
                Special::Index(t) => self.c(t),
                Special::Element(_) => "void*".into(),
                Special::Count(t, true) => format!("struct {{ {} next, end; }}", self.c(t)),
                Special::Count(t, false) => format!("struct {{ {} next, end; bool more; }}", self.c(t)),
                Special::Start => "size_t".into(),
                Special::Tasks => "ae_scope".into(),
            };
            if i == 0 {
                let zero = if c.starts_with('T') || c.starts_with("ae_") { "{}" } else { "0" };
                let _ = writeln!(out, "    {c} l0 = {zero};");
            } else if !l.param {
                let _ = writeln!(out, "    {c}{} l{i};", if l.pointer { "*" } else { "" });
            }
            if l.near {
                let _ = writeln!(out, "    {c} near{i} = *l{i}; {c}* from{i} = l{i}; l{i} = &near{i};");
            }
            if l.storage {
                let _ = writeln!(out, "    {c} s{i};");
            }
            if l.flag {
                let _ = writeln!(out, "    bool a{i} = {};", l.param);
            }
            if l.out {
                let _ = writeln!(out, "    bool o{i} = !(ae_without >> {i} & 1);");
            }
            if l.has {
                let _ = writeln!(out, "    bool h{i} = false; ae_gen* n{i} = 0;");
            }
            for k in 0..l.moved.len() {
                let _ = writeln!(out, "    bool m{i}_{k} = false;");
            }
        }
        if f.slots.iter().any(|l| l.out) {
            out += "    ae_without = 0;\n";
        }
        out += &start;
        out += &f.out;
        out += "}\n\n";
        self.code += &out;
    }

    fn blocks(&mut self, f: &mut Frame) {
        let source = f.source.clone();
        let body = source.body();
        let seen = reachable(body);
        for (i, b) in body.blocks.iter().enumerate().filter(|(i, _)| seen[*i]) {
            let _ = writeln!(f.out, "b{i}:;");
            for s in &b.stmts {
                self.span = s.span;
                let before = f.out.len();
                f.out += "    { ";
                let start = f.out.len();
                self.statement(f, &s.kind);
                if f.out.len() == start {
                    f.out.truncate(before);
                } else {
                    f.out += "}\n";
                }
            }
            if b.returns {
                let _ = writeln!(f.out, "    {}return {};", f.ends, if body.subscript { "0" } else { "l0" });
                continue;
            }
            f.out += "    { ";
            self.choose(f, b);
            f.out += "}\n";
        }
        if f.stops {
            self.stopped(f);
        }
    }

    /// Cleans up everything when something that was called here had to stop.
    fn stopped(&mut self, f: &mut Frame) {
        f.out += "stop:;\n    ae_unwinding = false; ae_current->shield++;\n";
        let source = f.source.clone();
        let body = source.body();
        for l in (0..body.locals.len() as Local).rev() {
            let before = f.out.len();
            f.out += "    { ";
            let start = f.out.len();
            if body.locals[l as usize].kind == LocalKind::Tasks {
                let at = self.at();
                let _ = write!(f.out, "if (ae_current->scopes == &l{l}) ae_let_go(&l{l}, {at}, true); ");
            } else if !f.slots[l as usize].pointer {
                self.statement(f, &StmtKind::Dead(l));
            }
            if f.out.len() == start {
                f.out.truncate(before);
            } else {
                f.out += "}\n";
            }
        }
        let regions = body.blocks.iter().flat_map(|b| &b.stmts).filter_map(|s| match &s.kind {
            StmtKind::Run(Run::EnterRegion { id, object: None }) => Some(*id),
            _ => None,
        });
        for id in regions.collect::<Vec<_>>().into_iter().rev() {
            let _ = writeln!(f.out, "    ae_region_end(r{id});");
        }
        let nothing = match () {
            _ if body.subscript => "0".to_string(),
            _ => format!("({}){{0}}", f.slots[0].c),
        };
        let nothing = if self.is_unit(f.slots[0].ty) { "(ae_unit){}".to_string() } else { nothing };
        let _ = writeln!(f.out, "    {}ae_current->shield--; ae_unwinding = true;\n    return {nothing};", f.ends);
    }

    fn ty(&mut self, f: &Frame, t: Ty) -> Ty {
        if f.map.is_empty() { t } else { self.subst(t, &f.map.clone()) }
    }

    // ---- Places -----------------------------------------------------------

    fn local(&self, f: &Frame, l: Local) -> Loc {
        let s = &f.slots[l as usize];
        let e = if s.pointer { format!("(*l{l})") } else { format!("l{l}") };
        Loc { e, ty: s.ty, kind: Kind::Cell, root: Some(l) }
    }

    fn place(&mut self, f: &mut Frame, p: &Place) -> Loc {
        let mut loc = self.local(f, p.local);
        let mut steps = &p.proj[..];
        if f.slots[p.local as usize].view && steps.first() == Some(&Proj::Deref(Pointer::View)) {
            steps = &steps[1..];
        }
        for s in steps {
            loc = self.enter(f, loc, *s);
        }
        loc
    }

    /// Gives a value an address.
    fn cell(&mut self, f: &mut Frame, loc: Loc) -> Loc {
        if loc.kind == Kind::Cell {
            return loc;
        }
        let (t, c) = (self.fresh("t"), self.c(loc.ty));
        let _ = write!(f.out, "{c} {t} = {}; ", loc.e);
        Loc { e: t, kind: Kind::Cell, root: None, ..loc }
    }

    fn enter(&mut self, f: &mut Frame, loc: Loc, step: Proj) -> Loc {
        let Loc { mut e, mut ty, root, kind } = loc;
        // A pattern looks at the error alone.
        if let (TyKind::Fallible(_, error), Proj::Field(_) | Proj::Variant(..) | Proj::Member(_)) = (self.kind(ty), step) {
            (e, ty) = (format!("{e}.u.error"), *error);
        }
        if let TyKind::Refined(b, ..) = *self.kind(ty) {
            ty = b;
        }
        let part = |e: String, ty: Ty| Loc { e, ty, kind, root };
        match step {
            Proj::Member(i) => match self.kind(ty) {
                TyKind::ErrorSet(ts) => {
                    let ty = ts[i as usize];
                    part(format!("{e}.u.m{i}"), ty)
                }
                _ => part(e, ty),
            },
            Proj::Len | Proj::Field(0) if self.has_length(ty) => {
                if let TyKind::Array(_, n) = *self.kind(ty) {
                    let n = self.const_int(n);
                    return Loc { e: format!("((size_t){n})"), ty: Ty::USIZE, kind: Kind::Value, root: None };
                }
                part(format!("{e}.len"), Ty::USIZE)
            }
            Proj::Field(i) => {
                let ty = match self.kind(ty).clone() {
                    TyKind::Tuple(ts) => ts.get(i as usize).copied(),
                    TyKind::Adt(id, args) => self.parts_of(id, &args, None).get(i as usize).map(|p| p.1),
                    _ => None,
                };
                part(format!("{e}.f{i}"), ty.unwrap_or(Ty::ERROR))
            }
            Proj::Variant(v, i) => {
                let ty = match self.kind(ty).clone() {
                    TyKind::Adt(id, args) => self.parts_of(id, &args, Some(v)).get(i as usize).map(|p| p.1),
                    _ => None,
                };
                part(format!("{e}.u.v{v}.f{i}"), ty.unwrap_or(Ty::ERROR))
            }
            Proj::Deref(_) => {
                let to = match *self.kind(ty) {
                    TyKind::RegionPtr(to) | TyKind::RawPtr(_, to) => Some(to),
                    _ => self.std_args(ty, "Own").map(|a| a[0]),
                };
                let Some(to) = to else { return part(e, ty) };
                if matches!(self.kind(to), TyKind::Any(..)) {
                    return part(e, to);
                }
                if step == Proj::Deref(Pointer::Raw) {
                    e = format!("ae_not_null({e}, {})", self.at());
                }
                let (p, c) = (self.fresh("p"), self.c(to));
                let _ = write!(f.out, "{c}* {p} = {e}; ");
                Loc { e: format!("(*{p})"), ty: to, kind: Kind::Cell, root: None }
            }
            Proj::Index(k) => self.index(f, Loc { e, ty, root, kind }, k),
            Proj::Len => part(format!("{e}.len"), Ty::USIZE),
        }
    }

    fn has_length(&self, t: Ty) -> bool {
        matches!(self.kind(t), TyKind::Str | TyKind::Slice(_) | TyKind::Array(..))
            || matches!(
                self.std_name(t).as_deref(),
                Some("Vec" | "String" | "FixedString" | "Format" | "Map" | "Set" | "Pool")
            )
    }

    fn index(&mut self, f: &mut Frame, loc: Loc, k: At) -> Loc {
        if let At::At(l) = k
            && let Special::Element(t) = f.slots[l as usize].special
        {
            let (p, c) = (self.fresh("p"), self.c(t));
            let _ = write!(f.out, "{c}* {p} = l{l}; ");
            return Loc { e: format!("(*{p})"), ty: t, kind: Kind::Cell, root: None };
        }
        let (e, ty) = self.peel(loc.e.clone(), loc.ty);
        let root = if ty == loc.ty { loc.root } else { None };
        let loc = self.cell(f, Loc { e, ty, kind: loc.kind, root });
        let Some(elem) = self.element(ty) else {
            let shown = self.p.show(ty);
            self.missing(format!("an element of `{shown}`"));
            return loc;
        };
        let (e, c, at) = (loc.e.clone(), self.c(elem), self.at());
        let mut root = None;
        let mut fixed = None;
        let (data, len) = match self.kind(ty) {
            TyKind::Array(_, n) => {
                let n = self.const_int(*n);
                (root, fixed) = (loc.root, Some(n));
                (format!("{e}.a"), format!("(size_t){n}"))
            }
            TyKind::Str | TyKind::Slice(_) => (format!("(({c}*){e}.ptr)"), format!("{e}.len")),
            _ if self.std_name(ty).as_deref() == Some("FixedString") => {
                root = loc.root;
                (format!("(({c}*){e}.a)"), format!("{e}.len"))
            }
            _ => (format!("(({c}*){e}.data)"), format!("{e}.len")),
        };
        // Bits of a view that came from elsewhere are gone with this frame.
        let data = match root {
            Some(r) if f.gives_views && f.slots[r as usize].storage => format!("(l{r} == &s{r} ? ae_box({data}, sizeof {data}) : {data})"),
            _ => data,
        };
        let element = |f: &mut Frame, g: &mut Self, i: String| {
            let p = g.fresh("p");
            let _ = write!(f.out, "{c}* {p} = &(({c}*){data})[{i}]; ");
            Loc { e: format!("(*{p})"), ty: elem, kind: Kind::Cell, root }
        };
        let (index, kind) = match k {
            At::Const(n) if fixed.is_some_and(|len| (n as i128) < len) => return element(f, self, n.to_string()),
            At::Const(n) => return element(f, self, format!("ae_at({n}u, {len}, {at})")),
            At::Back(n) => return element(f, self, format!("{len} - {n}")),
            At::Rest(a, b) => {
                let ty = self.p.types.make(TyKind::Slice(elem));
                let e = format!("(ae_slice){{(void*)(({c}*){data} + {a}), {len} - {}}}", a + b);
                return Loc { e, ty, kind: Kind::Value, root: None };
            }
            At::At(l) | At::Var(l) => match f.slots[l as usize].special {
                Special::Start => return element(f, self, format!("l{l}")),
                Special::Index(t) => (format!("l{l}"), t),
                _ => {
                    let loc = self.local(f, l);
                    (loc.e, loc.ty)
                }
            },
        };
        let (index, kind) = self.peel(index, kind);
        if self.std_name(kind).as_deref() == Some("Range") {
            let s = format!("(ae_slice){{(void*){data}, {len}}}");
            let (lo, hi) = (format!("({index}.has_lo ? {index}.lo : 0)"), format!("({index}.has_hi ? {index}.hi : (i128)({len}))"));
            if self.is_text(ty) {
                return Loc { e: format!("ae_cut_text({s}, {lo}, {hi}, {at})"), ty: Ty::STR, kind: Kind::Value, root: None };
            }
            let ty = self.p.types.make(TyKind::Slice(elem));
            return Loc { e: format!("ae_cut({s}, {lo}, {hi}, sizeof({c}), {at})"), ty, kind: Kind::Value, root: None };
        }
        let check = match self.int(kind) {
            Some(i) if i.bits == 128 => "ae_at_wide",
            Some(i) if i.signed => "ae_at_signed",
            _ => "ae_at",
        };
        element(f, self, format!("{check}({index}, {len}, {at})"))
    }

    /// Looks at a value as a certain type: an error alone, or one of a set.
    fn coerce(&mut self, loc: Loc, want: Ty) -> Loc {
        if loc.ty == want {
            return loc;
        }
        match (self.kind(loc.ty).clone(), self.kind(want).clone()) {
            (_, TyKind::Fallible(..)) => loc,
            (TyKind::Fallible(ok, _), _) if ok == want => Loc { e: format!("{}.u.ok", loc.e), ty: ok, ..loc },
            (TyKind::Fallible(_, error), _) => {
                let loc = Loc { e: format!("{}.u.error", loc.e), ty: error, ..loc };
                self.coerce(loc, want)
            }
            (TyKind::ErrorSet(ts), _) => match ts.iter().position(|t| *t == want) {
                Some(i) => Loc { e: format!("{}.u.m{i}", loc.e), ty: want, ..loc },
                None => loc,
            },
            _ => loc,
        }
    }

    // ---- Values -----------------------------------------------------------

    /// The value of an operand. `view`: nobody cleans up what is made of it.
    fn operand(&mut self, f: &mut Frame, o: &Operand, want: Option<Ty>, view: bool) -> (String, Ty) {
        let (p, take) = match o {
            Operand::Const => return ("(ae_unit){}".into(), Ty::UNIT),
            Operand::Copy(p) => (p, false),
            Operand::Move(p) => (p, true),
        };
        let mut loc = self.place(f, p);
        if let Some(t) = want {
            loc = self.coerce(loc, t);
        }
        let slot = &f.slots[p.local as usize];
        let flag = match slot.moved.iter().position(|m| *m == p.proj) {
            Some(k) => Some(format!("m{}_{k} = true; ", p.local)),
            None if p.proj.is_empty() && slot.flag => Some(format!("a{} = false; ", p.local)),
            None => None,
        };
        if let (true, Some(flag)) = (take, flag) {
            let (t, c) = (self.fresh("t"), self.c(loc.ty));
            let _ = write!(f.out, "{c} {t} = {}; {flag}", loc.e);
            return (t, loc.ty);
        }
        let borrowed = !take || slot.pointer || !p.proj.is_empty() || slot.param;
        if !view && borrowed && loc.kind == Kind::Cell && self.drops(loc.ty) {
            return (self.duplicate(f, &loc), loc.ty);
        }
        (loc.e, loc.ty)
    }

    fn duplicate(&mut self, f: &mut Frame, loc: &Loc) -> String {
        let (t, c) = (self.fresh("t"), self.c(loc.ty));
        let copy = self.copy_at(&t, &loc.e, loc.ty);
        let _ = write!(f.out, "{c} {t}; {copy}");
        t
    }

    /// Cleans up what is left at `path` of a local.
    fn drop_rest(&mut self, f: &Frame, l: Local, e: &str, ty: Ty, path: &[Proj]) -> String {
        if !self.drops(ty) {
            return String::new();
        }
        let moved = &f.slots[l as usize].moved;
        let here = moved.iter().position(|m| m == path);
        let inside = moved.iter().any(|m| m.len() > path.len() && m.starts_with(path));
        let deeper = |s: Proj| [path, &[s]].concat();
        let all = if !inside {
            self.drop_at(e, ty)
        } else {
            match self.kind(ty).clone() {
                TyKind::Tuple(ts) => {
                    let parts = ts.iter().enumerate();
                    parts.map(|(i, t)| self.drop_rest(f, l, &format!("{e}.f{i}"), *t, &deeper(Proj::Field(i as u32)))).collect()
                }
                TyKind::Fallible(ok, error) => {
                    let (a, b) = (self.drop_at(&format!("{e}.u.ok"), ok), self.drop_rest(f, l, &format!("{e}.u.error"), error, path));
                    format!("if ({e}.failed) {{ {b}}} else {{ {a}}} ")
                }
                TyKind::ErrorSet(ts) => {
                    let mut out = format!("switch ({e}.tag) {{ ");
                    for (i, t) in ts.iter().enumerate() {
                        let one = self.drop_rest(f, l, &format!("{e}.u.m{i}"), *t, &deeper(Proj::Member(i as u32)));
                        let _ = write!(out, "case {i}: {one}break; ");
                    }
                    out + "} "
                }
                TyKind::Adt(id, args) => {
                    if let Some(to) = self.std_args(ty, "Own").map(|a| a[0]) {
                        let c = self.c(to);
                        let one = self.drop_rest(f, l, &format!("(*({c}*){e})"), to, &deeper(Proj::Deref(Pointer::Own)));
                        format!("{one}ae_free({e}); ")
                    } else if let Some(vs) = self.variants(id) {
                        let mut out = format!("switch ({}) {{ ", self.tag(e, ty));
                        for v in 0..vs.len() as u32 {
                            let _ = write!(out, "case {v}: ");
                            for (i, (_, t)) in self.parts_of(id, &args, Some(v)).into_iter().enumerate() {
                                out += &self.drop_rest(f, l, &format!("{e}.u.v{v}.f{i}"), t, &deeper(Proj::Variant(v, i as u32)));
                            }
                            out += "break; ";
                        }
                        out + "} "
                    } else {
                        let parts = self.parts_of(id, &args, None).into_iter().enumerate();
                        parts.map(|(i, (_, t))| self.drop_rest(f, l, &format!("{e}.f{i}"), t, &deeper(Proj::Field(i as u32)))).collect()
                    }
                }
                _ => self.drop_at(e, ty),
            }
        };
        match here {
            Some(k) => format!("if (!m{l}_{k}) {{ {all}}} "),
            None => all,
        }
    }

    /// Everything at `path` has a value again.
    fn whole_again(&self, f: &Frame, l: Local, path: &[Proj]) -> String {
        let moved = f.slots[l as usize].moved.iter().enumerate();
        moved.filter(|(_, m)| m.starts_with(path)).map(|(k, _)| format!("m{l}_{k} = false; ")).collect()
    }

    /// Gives a whole local a new value.
    fn set(&mut self, f: &mut Frame, l: Local, v: &str) {
        let s = &f.slots[l as usize];
        let (c, ty) = (s.c.clone(), s.ty);
        if s.view && s.pointer {
            if s.storage {
                let _ = write!(f.out, "s{l} = {v}; l{l} = &s{l}; ");
            } else {
                let _ = write!(f.out, "*l{l} = {v}; ");
            }
        } else if s.pointer && s.flag {
            let (t, old) = (self.fresh("t"), self.drop_rest(f, l, &format!("(*l{l})"), ty, &[]));
            let again = self.whole_again(f, l, &[]);
            let _ = write!(f.out, "{c} {t} = {v}; if (a{l}) {{ {old}}} *l{l} = {t}; a{l} = true; {again}");
        } else if s.pointer {
            let out = s.out;
            let (t, old) = (self.fresh("t"), self.drop_at(&format!("(*l{l})"), ty));
            let _ = match (old.is_empty(), out) {
                (true, _) => write!(f.out, "*l{l} = {v}; "),
                (_, true) => write!(f.out, "{c} {t} = {v}; if (o{l}) {{ {old}}} *l{l} = {t}; o{l} = true; "),
                _ => write!(f.out, "{c} {t} = {v}; {old}*l{l} = {t}; "),
            };
        } else if s.flag {
            let (t, old) = (self.fresh("t"), self.drop_rest(f, l, &format!("l{l}"), ty, &[]));
            let again = self.whole_again(f, l, &[]);
            let _ = write!(f.out, "{c} {t} = {v}; if (a{l}) {{ {old}}} l{l} = {t}; a{l} = true; {again}");
        } else {
            let _ = write!(f.out, "l{l} = {v}; ");
        }
    }

    /// Stores a value of type `from`.
    fn assign(&mut self, f: &mut Frame, p: &Place, v: String, from: Ty) {
        if p.proj.is_empty() {
            let v = self.convert(v, from, f.slots[p.local as usize].ty);
            return self.set(f, p.local, &v);
        }
        let (t, c) = (self.fresh("t"), self.c(from));
        let _ = write!(f.out, "{c} {t} = {v}; ");
        let loc = self.place(f, p);
        let v = self.convert(t, from, loc.ty);
        let old = self.drop_rest(f, p.local, &loc.e, loc.ty, &p.proj);
        let again = self.whole_again(f, p.local, &p.proj);
        if old.is_empty() {
            let _ = write!(f.out, "{} = {v}; {again}", loc.e);
        } else {
            let (t, c) = (self.fresh("t"), self.c(loc.ty));
            let _ = write!(f.out, "{c} {t} = {v}; {old}{} = {t}; {again}", loc.e);
        }
    }

    /// Makes a view lead to a place. Bits that another view holds itself
    /// are copied, since that view may get other ones.
    fn point(&mut self, f: &mut Frame, l: Local, loc: &Loc) {
        let at = loc.address();
        let _ = match loc.root {
            Some(r) if f.slots[r as usize].storage => {
                write!(f.out, "if (l{r} == &s{r}) {{ s{l} = {}; l{l} = &s{l}; }} else l{l} = {at}; ", loc.e)
            }
            Some(r) if !f.slots[r as usize].pointer => write!(f.out, "s{l} = {}; l{l} = &s{l}; ", loc.e),
            _ => write!(f.out, "l{l} = {at}; "),
        };
    }

    // ---- Statements -------------------------------------------------------

    fn statement(&mut self, f: &mut Frame, s: &StmtKind) {
        match s {
            StmtKind::Assign(p, rv) => match rv {
                Rvalue::Make { op: Op::Skip, .. } | Rvalue::Borrow { how: How::Skip, .. } => {}
                Rvalue::Make { .. } if f.slots[p.local as usize].special == Special::Tasks => {
                    let _ = write!(f.out, "ae_open_scope({}); ", self.local(f, p.local).address());
                }
                Rvalue::Make { from, region, op } => self.make(f, p, from, *region, op),
                Rvalue::Borrow { place, edit: true, how: How::Plain(_), .. } if self.element_of(f, p.local, place) => {}
                Rvalue::Borrow { place, how, .. } => self.borrow(f, p.local, place, *how),
                Rvalue::Call { args, region, info, .. } => {
                    let region = self.region(f, *region);
                    self.call(f, p.local, args, info, &region);
                }
            },
            StmtKind::Dead(l) if f.is_drop && *l == 1 => {
                let ty = f.slots[1].ty;
                if self.drops(ty) {
                    let parts = self.glue(Glue::Parts, ty);
                    let _ = write!(f.out, "if (a1) {{ a1 = false; {parts}(&l1); }} ");
                }
            }
            StmtKind::Dead(l) => {
                if f.slots[*l as usize].flag {
                    let old = self.drop_rest(f, *l, &format!("l{l}"), f.slots[*l as usize].ty, &[]);
                    let again = self.whole_again(f, *l, &[]);
                    let _ = write!(f.out, "if (a{l}) {{ a{l} = false; {old}{again}}} ");
                }
            }
            StmtKind::RegionEnd(id) => {
                let _ = write!(f.out, "ae_region_end(r{id}); ");
            }
            StmtKind::Run(r) => self.run(f, r),
            // The end of a `scope`
            StmtKind::Read(p) if f.source.body().locals[p.local as usize].kind == LocalKind::Tasks => {
                let (at, l) = (self.at(), p.local);
                let _ = match f.stops {
                    true => write!(f.out, "if (!ae_close_scope(&l{l}, {at})) goto stop; "),
                    false => write!(f.out, "ae_close_scope(&l{l}, {at}); "),
                };
            }
            StmtKind::Read(_) | StmtKind::Flow { .. } | StmtKind::MustOwn(..) | StmtKind::Send(_) => {}
        }
    }

    fn region(&mut self, f: &mut Frame, o: Origin) -> String {
        match o {
            Origin::Heap => "0".into(),
            Origin::Region(id) => format!("r{id}"),
            Origin::Loan(l) => {
                let place = f.source.clone().body().loans[l as usize].place.clone();
                self.place(f, &place).e
            }
            _ => "amb".into(),
        }
    }

    fn run(&mut self, f: &mut Frame, r: &Run) {
        match r {
            Run::Set(l, b) => {
                let _ = write!(f.out, "l{l} = {b}; ");
            }
            Run::Load { to, from } => {
                let loc = self.place(f, from);
                f.slots[*to as usize].special = Special::Index(loc.ty);
                let _ = write!(f.out, "l{to} = {}; ", loc.e);
            }
            Run::Subscript { to, base, args, info } => {
                let Callee::Fn(id) = info.callee else { return };
                let types = self.type_args(f, &info.types);
                let func = self.function(id, &types);
                let object = self.place(f, base);
                let mut call = format!("{}({}, {}", func.name, self.ambient(&func, "amb"), object.address());
                for (a, (c, t)) in args.iter().zip(&func.sig.params[1..]) {
                    let loc = self.place(f, a);
                    let loc = self.coerce(loc, *t);
                    call += ", ";
                    call += &self.pass(f, loc, *c, *t);
                }
                let of = self.ty(f, info.result);
                f.slots[*to as usize].special = Special::Element(of);
                let _ = write!(f.out, "l{to} = {call}); ");
                self.check_stop(f, info);
            }
            Run::Count { state, range, .. } => {
                let loc = self.place(f, range);
                let (e, ty) = self.peel(loc.e, loc.ty);
                let Some(elem) = self.std_args(ty, "Range").map(|a| a[0]) else {
                    let shown = self.p.show(ty);
                    return self.missing(format!("a loop over `{shown}`"));
                };
                let plain = range.proj.is_empty() && f.plain.contains(&range.local);
                f.slots[*state as usize].special = Special::Count(elem, plain);
                if plain {
                    let c = self.c(elem);
                    let _ = write!(f.out, "l{state}.next = ({c}){e}.lo; l{state}.end = ({c}){e}.hi; ");
                    return;
                }
                let (c, most) = (self.c(elem), self.int(elem).map_or(i128::MAX, IntTy::max));
                let at = self.at();
                let _ = write!(
                    f.out,
                    "if (!{e}.has_lo) ae_trap({at}, \"this range has no start\"); i128 hi = {e}.has_hi ? {e}.hi : (i128){0} + 1; \
                     l{state}.next = ({c}){e}.lo; l{state}.more = {e}.lo < hi && hi > {0}; \
                     l{state}.end = l{state}.more ? ({c}){0} : {e}.lo < hi ? ({c})hi : l{state}.next; ",
                    wide(most.min(i128::MAX - 1))
                );
            }
            Run::Start { index } => {
                f.slots[*index as usize].special = Special::Start;
                let _ = write!(f.out, "l{index} = (size_t)-1; ");
            }
            Run::Fail { value, from, to } => {
                let (from, to) = (self.ty(f, *from), self.ty(f, *to));
                let view = f.slots[*value as usize].view;
                let o = if view { Operand::Copy(Place::of(*value)) } else { Operand::Move(Place::of(*value)) };
                let (e, t) = self.operand(f, &o, Some(from), f.slots[0].view);
                let e = self.convert(e, t, to);
                let result = f.slots[0].ty;
                let TyKind::Fallible(_, error) = *self.kind(result) else { return };
                let e = self.convert(e, to, error);
                let _ = write!(f.out, "l0.failed = true; l0.u.error = {e}; ");
                if f.slots[0].flag {
                    f.out += "a0 = true; ";
                }
            }
            Run::EnterRegion { id, object } => match object {
                // The region outlives this C block, but not the function.
                None => {
                    f.out.insert_str(0, &format!("    ae_region R{id} = {{}}; ae_region* r{id} = &R{id};\n"));
                }
                Some(l) => {
                    f.out.insert_str(0, &format!("    ae_region* r{id} = 0;\n"));
                    let e = self.local(f, *l).e;
                    let _ = write!(f.out, "r{id} = {e}; ");
                }
            },
            Run::Yield(Some(p)) if f.source.body().subscript => {
                let loc = self.place(f, p);
                let loc = self.cell(f, loc);
                let _ = write!(f.out, "return (void*){}; ", loc.address());
            }
            Run::Yield(_) => self.missing("a function with `yield`"),
            Run::Cancel(l) => {
                let _ = write!(f.out, "ae_cancel_scope({}); ", self.local(f, *l).address());
            }
        }
    }

    fn type_args(&mut self, f: &Frame, types: &TypeArgs) -> TypeArgs {
        types.iter().map(|(p, t)| (*p, self.ty(f, *t))).collect()
    }

    fn borrow(&mut self, f: &mut Frame, l: Local, place: &Place, how: How) {
        let (to, view) = (f.slots[l as usize].ty, f.slots[l as usize].view);
        let from = match how {
            How::Plain(t) => self.ty(f, t),
            How::OptField(step) => {
                let v = self.optional_field(f, place, step, to);
                return self.set(f, l, &v);
            }
            How::Next => return self.next(f, l, place),
            How::Skip => return,
        };
        let mut loc = self.place(f, place);
        if from != loc.ty {
            loc = self.coerce(loc, from);
        }
        if !matches!(self.kind(to), TyKind::ErrorSet(_) | TyKind::Any(..)) {
            loc = self.coerce(loc, to);
        }
        if view && loc.kind == Kind::Cell && loc.ty == to {
            let _ = write!(f.out, "l{l} = {}; ", loc.address());
            return;
        }
        if let TyKind::Any(..) = self.kind(to)
            && !matches!(self.kind(loc.ty), TyKind::Any(..))
        {
            let loc = self.cell(f, loc);
            let (e, t) = self.peel(loc.e.clone(), loc.ty);
            let v = match self.kind(t) {
                TyKind::Any(..) => e,
                _ => format!("(ae_any){{&{e}, {}}}", self.any_id(t)),
            };
            return self.set(f, l, &v);
        }
        if self.std_name(to).as_deref() == Some("Format") {
            let v = match self.slice_of(&loc.e, loc.ty) {
                Some(s) if self.is_text(loc.ty) => {
                    let t = self.fresh("t");
                    let _ = write!(f.out, "ae_slice {t} = {s}; ");
                    format!("(ae_vec){{{t}.len, {t}.ptr, 0}}")
                }
                _ => {
                    let loc = self.cell(f, loc);
                    let t = self.fresh("t");
                    let put = self.display_at(&loc.e, loc.ty, &format!("&{t}"));
                    let _ = write!(f.out, "ae_vec {t} = {{}}; {put}");
                    t
                }
            };
            return self.set(f, l, &v);
        }
        if matches!(self.kind(to), TyKind::Str | TyKind::Slice(_)) {
            let (e, t) = self.peel(loc.e.clone(), loc.ty);
            if let Some(s) = self.slice_of(&e, t) {
                return self.set(f, l, &s);
            }
        }
        if loc.ty == to && loc.kind == Kind::Cell && self.is_generator(to) {
            // Generators are shared, and the last owner cleans up.
            let v = self.duplicate(f, &loc);
            return self.set(f, l, &v);
        }
        let v = self.convert(loc.e, loc.ty, to);
        self.set(f, l, &v);
    }

    /// Lets a view lead to the element that a generator gave a copy of.
    fn element_of(&mut self, f: &mut Frame, l: Local, place: &Place) -> bool {
        let steps: Vec<u32> = (place.proj.iter())
            .skip_while(|p| **p == Proj::Deref(Pointer::View))
            .map_while(|p| if let Proj::Field(i) = p { Some(*i) } else { None })
            .collect();
        let slot = &f.slots[place.local as usize];
        if !slot.has || !f.slots[l as usize].storage || steps.is_empty() {
            return false;
        }
        let own = self.place(f, place);
        if own.ty != f.slots[l as usize].ty {
            return false;
        }
        let start = place.proj.len() - place.proj.iter().skip_while(|p| **p == Proj::Deref(Pointer::View)).count();
        let path: Vec<String> = steps.iter().map(u32::to_string).collect();
        let _ = write!(
            f.out,
            "l{l} = {}; static const uint8_t path[] = {{{}}}; int used = 0; void* w = ae_where(n{}, path, {}, &used); ",
            own.address(),
            path.join(", "),
            place.local,
            path.len()
        );
        for n in 1..=steps.len() {
            let to = Place { local: place.local, proj: place.proj[..start + n].to_vec() };
            let ty = self.place(f, &to).ty;
            let c = self.c(ty);
            let _ = write!(f.out, "if (used == {n}) {{ {c}* e = w; ");
            let mut loc = Loc { e: "(*e)".into(), ty, kind: Kind::Cell, root: None };
            for s in &place.proj[start + n..] {
                loc = self.enter(f, loc, *s);
            }
            let _ = write!(f.out, "l{l} = {}; }} ", loc.address());
        }
        true
    }

    /// Asks a generator for its next item.
    fn next(&mut self, f: &mut Frame, l: Local, generator: &Place) {
        let loc = self.place(f, generator);
        let s = &mut f.slots[l as usize];
        s.has = true;
        let (view, flag, ty) = (s.view, s.flag, s.ty);
        let g = loc.e;
        let _ = write!(f.out, "n{l} = {g}; ");
        let _ = if view {
            write!(f.out, "h{l} = ae_next({g}, &s{l}); l{l} = &s{l}; ")
        } else if flag {
            let old = self.drop_at(&format!("l{l}"), ty);
            write!(f.out, "if (a{l}) {{ {old}}} h{l} = ae_next({g}, &l{l}); a{l} = h{l} && {g}->owned; ")
        } else {
            write!(f.out, "h{l} = ae_next({g}, &l{l}); ")
        };
    }

    fn optional_field(&mut self, f: &mut Frame, place: &Place, step: Proj, to: Ty) -> String {
        let loc = self.place(f, place);
        let loc = self.cell(f, loc);
        let (e, ty) = self.peel(loc.e.clone(), loc.ty);
        let (r, c) = (self.fresh("t"), self.c(to));
        let Some(inner) = self.infer().is_option(ty) else {
            self.missing("this use of `?.`");
            return "0".into();
        };
        let _ = write!(f.out, "{c} {r} = {{}}; if ({e}.tag) {{ ");
        let (e, ty) = self.peel(format!("{e}.u.v1.f0"), inner);
        let part = self.enter(f, Loc { e, ty, kind: Kind::Cell, root: None }, step);
        // An optional field gives no second layer.
        let _ = if part.ty == to {
            write!(f.out, "{r} = {}; }} ", part.e)
        } else {
            let of = self.infer().is_option(to).unwrap_or(part.ty);
            let v = self.convert(part.e, part.ty, of);
            write!(f.out, "{r}.tag = 1; {r}.u.v1.f0 = {v}; }} ")
        };
        r
    }

    fn literal_of(&mut self, l: &Lit, to: Ty) -> String {
        let c = self.c(to);
        match l {
            Lit::Unit => format!("({c}){}", if c.starts_with('T') || c.starts_with("ae_") { "{}" } else { "0" }),
            Lit::Int(n) => match self.kind(to) {
                TyKind::Float(_) => format!("({c}){n}.0"),
                _ if *n > i128::MAX as u128 => format!("(((u128){}ull << 64) | {}ull)", (n >> 64) as u64, *n as u64),
                _ => format!("({c}){}", wide(*n as i128)),
            },
            Lit::Neg(n) => match self.kind(to) {
                TyKind::Float(_) => format!("({c})-{n}.0"),
                _ => format!("({c}){}", wide((*n as i128).wrapping_neg())),
            },
            Lit::Float(x) => match self.kind(to) {
                TyKind::Float(32) => format!("(float){:?}", *x as f32),
                _ if x.is_infinite() => "(1.0 / 0.0)".into(),
                _ => format!("({c}){x:?}"),
            },
            Lit::Bool(b) => b.to_string(),
            Lit::Char(ch) => format!("(uint32_t){}", *ch as u32),
            Lit::Str(s) => format!("(ae_slice){{(void*){}, {}}}", literal(s.as_bytes()), s.len()),
            Lit::Bytes(s) => format!("(ae_slice){{(void*){}, {}}}", literal(s), s.len()),
            Lit::Null => format!("({c})0"),
        }
    }

    /// A constant that C can compute itself
    pub(super) fn simple_constant(&mut self, body: &Body, to: Ty) -> Option<String> {
        // Only one literal, which is then moved into the result
        let [b] = &body.blocks[..] else { return None };
        let mut found = None;
        for s in &b.stmts {
            match &s.kind {
                StmtKind::Assign(p, Rvalue::Make { op: Op::Lit(l), .. }) if found.is_none() && p.proj.is_empty() => found = Some(l),
                StmtKind::Assign(p, Rvalue::Make { op: Op::Use { .. }, .. }) if p.local == RETURN => {}
                StmtKind::Dead(_) | StmtKind::Read(_) => {}
                _ => return None,
            }
        }
        let l = found?;
        let plain = match (self.kind(to), l) {
            (TyKind::Str, Lit::Str(s)) => return Some(format!("{{(void*){}, {}}}", literal(s.as_bytes()), s.len())),
            (TyKind::Int(i), Lit::Int(n)) => *n <= i.max() as u128,
            (TyKind::Int(i), Lit::Neg(n)) => (*n as i128).wrapping_neg() >= i.min(),
            (TyKind::Float(_), Lit::Int(_) | Lit::Neg(_) | Lit::Float(_)) | (TyKind::Bool, Lit::Bool(_)) | (TyKind::Char, Lit::Char(_)) => true,
            _ => false,
        };
        plain.then(|| self.literal_of(l, to))
    }

    fn make(&mut self, f: &mut Frame, p: &Place, from: &[Operand], region: Option<Origin>, op: &Op) {
        let whole = p.proj.is_empty();
        let slot = &f.slots[p.local as usize];
        let (to, view, points) = (slot.ty, whole && slot.view, whole && slot.view && slot.storage);
        let v = match op {
            Op::Use { from: a, to: b } => {
                let (a, b) = (self.ty(f, *a), self.ty(f, *b));
                if let (true, Operand::Copy(q)) = (points, &from[0]) {
                    let loc = self.place(f, q);
                    let loc = self.coerce(loc, a);
                    if loc.kind == Kind::Cell && loc.ty == to {
                        return self.point(f, p.local, &loc);
                    }
                    let v = self.convert(loc.e, loc.ty, to);
                    return self.set(f, p.local, &v);
                }
                // What becomes a view, like `str` from `String`, isn't copied.
                let view = view || !self.drops(b);
                let (v, t) = self.operand(f, &from[0], Some(a), view);
                let v = self.convert(v, t, b);
                return self.assign(f, p, v, b);
            }
            Op::Compound { op, right, types: (a, b) } => {
                let (a, b) = (self.ty(f, *a), self.ty(f, *b));
                let left = self.place(f, p);
                let right = self.place(f, right);
                let right = self.cell(f, right);
                let v = self.binary(*op, &left.e, &right.e, a, b, a);
                if !self.drops(left.ty) && left.kind == Kind::Cell {
                    let _ = write!(f.out, "{} = {v}; ", left.e);
                    return;
                }
                return self.assign(f, p, v, a);
            }
            Op::Lit(l) => self.literal_of(l, to),
            Op::Copy(_) => {
                let Operand::Copy(q) = &from[0] else { return };
                let loc = self.place(f, q);
                let loc = self.cell(f, loc);
                let (e, t) = (self.duplicate(f, &loc), loc.ty);
                return self.assign(f, p, e, t);
            }
            Op::Alloc => {
                let TyKind::RegionPtr(of) = *self.kind(to) else { return };
                let (v, t) = self.operand(f, &from[0], Some(of), false);
                let v = self.convert(v, t, of);
                let r = self.region(f, region.unwrap_or(Origin::Ambient));
                if matches!(self.kind(of), TyKind::Any(..)) {
                    return self.missing("`^` with an `any` value");
                }
                let (c, q) = (self.c(of), self.fresh("p"));
                let new = if self.drops(of) {
                    format!("ae_region_alloc_late({r}, sizeof({c}), (void*){})", self.glue(Glue::Drop, of))
                } else {
                    format!("ae_region_alloc({r}, sizeof({c}))")
                };
                let _ = write!(f.out, "{c}* {q} = {new}; *{q} = {v}; ");
                q
            }
            Op::Format(pieces) => self.format(f, from, pieces),
            Op::Binary { op, left, right, ty } => {
                let mut sides = Vec::new();
                for (o, t) in from.iter().zip([left, right]) {
                    let t = self.ty(f, *t);
                    let Some(q) = o.place() else { return };
                    let loc = self.place(f, q);
                    let loc = self.coerce(loc, t);
                    sides.push(loc);
                }
                let ty = self.ty(f, *ty);
                self.binary(*op, &sides[0].e, &sides[1].e, sides[0].ty, sides[1].ty, ty)
            }
            Op::Unary { op, place, .. } => {
                let loc = self.place(f, place);
                let loc = self.cell(f, loc);
                match op {
                    UnaryOp::Neg => self.negate(&loc.e, loc.ty),
                    UnaryOp::BitNot => self.invert(&loc.e, loc.ty),
                    _ => return self.missing("this operator"),
                }
            }
            Op::Range { start, end, inclusive } => {
                let r = self.fresh("t");
                if whole && start.is_some() && end.is_some() && !inclusive && f.source.body().locals[p.local as usize].kind == LocalKind::Temp {
                    f.plain.insert(p.local);
                }
                let _ = write!(f.out, "ae_range {r} = {{}}; ");
                for (p, name) in [(start, "lo"), (end, "hi")] {
                    let Some(p) = p else { continue };
                    let loc = self.place(f, p);
                    let (e, _) = self.peel(loc.e, loc.ty);
                    let more = if *inclusive && name == "hi" { " + 1" } else { "" };
                    let _ = write!(f.out, "{r}.{name} = (i128){e}{more}; {r}.has_{name} = true; ");
                }
                r
            }
            Op::Payload { option } => {
                let Some(q) = from[0].place() else { return };
                let mut of = self.place(f, q);
                match self.kind(of.ty) {
                    TyKind::Fallible(ok, _) => (of.e, of.ty) = (format!("{}.u.ok", of.e), *ok),
                    _ if *option => {
                        let inner = self.infer().is_option(of.ty).unwrap_or(Ty::ERROR);
                        (of.e, of.ty) = (format!("{}.u.v1.f0", of.e), inner);
                    }
                    _ => {}
                }
                if let Operand::Copy(_) = from[0] {
                    if points && of.ty == to && of.kind == Kind::Cell {
                        return self.point(f, p.local, &of);
                    }
                    let v = if !view && self.drops(to) && self.drops(of.ty) { self.duplicate(f, &of) } else { of.e };
                    return self.assign(f, p, v, of.ty);
                }
                let (t, c) = (self.fresh("t"), self.c(of.ty));
                let _ = write!(f.out, "{c} {t} = {}; ", of.e);
                if f.slots[q.local as usize].flag {
                    let _ = write!(f.out, "a{} = false; ", q.local);
                }
                return self.assign(f, p, t, of.ty);
            }
            Op::Pack { pack, parts, count } => match self.pack(f, *pack, parts, *count, from, to, view) {
                Some(v) => v,
                None => return,
            },
            Op::Repeat(ty) => {
                let ty = self.ty(f, *ty);
                let TyKind::Array(elem, n) = *self.kind(ty) else {
                    return self.missing("a repeated list of this type");
                };
                let n = self.const_int(n);
                let (v, t) = self.operand(f, &from[0], Some(elem), view);
                let v = self.convert(v, t, elem);
                let (c, e, r) = (self.c(ty), self.c(elem), self.fresh("t"));
                let _ = write!(f.out, "{c} {r}; {e} v = {v}; ");
                if self.drops(elem) && !view {
                    let copy = self.copy_at(&format!("{r}.a[i]"), "v", elem);
                    let _ = write!(f.out, "for (size_t i = 1; i < {n}; i++) {{ {copy}}} if ({n}) {r}.a[0] = v; ");
                } else {
                    let _ = write!(f.out, "for (size_t i = 0; i < {n}; i++) {r}.a[i] = v; ");
                }
                return self.assign(f, p, r, ty);
            }
            Op::Convert { from: a, to: b } => {
                let (a, b) = (self.ty(f, *a), self.ty(f, *b));
                let (v, t) = self.operand(f, &from[0], Some(a), view);
                self.convert_checked(v, t, b)
            }
            Op::OptField(step) => {
                let Some(q) = from[0].place() else { return };
                self.optional_field(f, q, *step, to)
            }
            Op::Duration(p, unit) => {
                let loc = self.place(f, p);
                format!("(int64_t)((i128){} * {unit}ll)", loc.e)
            }
            Op::Global(g) => {
                if let Global::Const(c, types) = g {
                    let types = self.type_args(f, types);
                    let (e, t) = self.constant(*c, &types);
                    let loc = Loc { e, ty: t, kind: Kind::Cell, root: None };
                    if points && t == to {
                        let _ = write!(f.out, "l{} = &{}; ", p.local, loc.e);
                        return;
                    }
                    let v = if self.drops(t) && !view { self.duplicate(f, &loc) } else { loc.e };
                    return self.assign(f, p, v, t);
                }
                self.global(f, g, to)
            }
            Op::Closure(code) => self.closure(f, code, to),
            Op::Spawn { closure, tasks } => {
                let Some(of) = self.std_args(to, "Task").map(|a| a[0]) else { return };
                let (kind, code) = (self.task_kind(of), self.local(f, *closure).e);
                let scope = tasks.map_or("0".to_string(), |t| self.local(f, t).address());
                format!("ae_spawn(&{kind}, {code}, {scope}, {})", self.at())
            }
            Op::Default(id, i) => self.default_argument(f, *id, *i, to),
            Op::Next(g) => return self.next(f, p.local, &Place::of(*g)),
            Op::Skip => return,
        };
        self.assign(f, p, v, to);
    }

    fn default_argument(&mut self, f: &Frame, id: FnId, i: u32, to: Ty) -> String {
        if let Some(body) = self.params.get(&(id, i)).cloned() {
            let map: Vec<(ParamId, Ty)> = {
                let mut m: Vec<_> = f.map.iter().map(|(p, t)| (*p, *t)).collect();
                m.sort_unstable();
                m
            };
            let key = Key::Param(id, i, map.into());
            let from = self.ty(f, body.locals[0].ty);
            let name = match self.funcs.get(&key) {
                Some(found) => found.name.clone(),
                None => {
                    let module = self.p.func(id).env.module;
                    let name = self.initializer(body, (*f.map).clone(), module, from);
                    self.funcs.insert(key, Func { name: name.clone(), sig: Sig { params: Vec::new(), result: from }, library: false });
                    name
                }
            };
            return self.convert(format!("{name}(0)"), from, to);
        }
        // Library functions have plain literals as defaults.
        let decl = self.p.func(id).decl.clone();
        let default = decl.params.iter().filter(|p| p.ty.is_some()).nth(i as usize).and_then(|p| p.default.as_ref());
        match default.map(|d| &d.kind) {
            Some(ExprKind::Int(n, _)) => n.to_string(),
            Some(ExprKind::Bool(b)) => b.to_string(),
            _ => {
                self.missing("the default of this parameter");
                "0".into()
            }
        }
    }

    fn global(&mut self, f: &Frame, g: &Global, to: Ty) -> String {
        let c = self.c(to);
        match g {
            Global::Variant(i) => format!("({c}){{.tag = {i}}}"),
            Global::Fn(id, types) => {
                let types = self.type_args(f, types);
                let env = if self.returns_view(*id, &types) { "&ae_only_views" } else { "0" };
                format!("(ae_fn){{(void*){}, {env}}}", self.function_value(*id, &types))
            }
            Global::Param(p) => match f.map.get(p).map(|t| self.kind(*t)) {
                Some(TyKind::ConstInt(n)) => format!("({c}){}", wide(*n)),
                _ => {
                    self.problem("the value of this compile-time parameter isn't known");
                    "0".into()
                }
            },
            Global::Limit { max } => match *self.kind(to) {
                TyKind::Int(i) if *max && i.is_huge() => "(~(u128)0)".into(),
                TyKind::Int(i) => format!("({c}){}", wide(if *max { i.max() } else { i.min() })),
                TyKind::Float(32) => format!("({}0x1.fffffep127f)", if *max { "" } else { "-" }),
                _ => format!("({}0x1.fffffffffffffp1023)", if *max { "" } else { "-" }),
            },
            Global::AbilityConst(a, name, t) => {
                let t = self.ty(f, *t);
                match self.infer().known_impl(t, *a, &[]) {
                    Some((i, types)) if self.p.impl_(i).consts.contains_key(name) => {
                        let id = self.p.impl_(i).consts[name];
                        let (e, from) = self.constant(id, &types.into());
                        self.convert(e, from, to)
                    }
                    _ if matches!(self.kind(t), TyKind::Int(_) | TyKind::Float(_)) => "0".into(),
                    _ => {
                        self.missing(format!("`{name}` of this type"));
                        "0".into()
                    }
                }
            }
            Global::Const(..) => unreachable!("constants are handled before"),
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn pack(
        &mut self,
        f: &mut Frame,
        pack: Pack,
        parts: &[(Option<usize>, Ty, Ty)],
        count: usize,
        from: &[Operand],
        to: Ty,
        view: bool,
    ) -> Option<String> {
        let (c, r) = (self.c(to), self.fresh("t"));
        let list = if pack == Pack::List { self.element(to) } else { None };
        let fields: Vec<Ty> = match (pack, self.kind(to).clone()) {
            (Pack::Tuple, TyKind::Tuple(ts)) => ts.to_vec(),
            (Pack::Record(_), TyKind::Adt(id, args)) => self.parts_of(id, &args, None).into_iter().map(|p| p.1).collect(),
            (Pack::Variant(_, v), TyKind::Adt(id, args)) => self.parts_of(id, &args, Some(v)).into_iter().map(|p| p.1).collect(),
            _ => Vec::new(),
        };
        let heap = list.is_some() && self.std_name(to).as_deref() == Some("Vec");
        let field = |i: usize| match pack {
            Pack::List if heap => format!("d[{i}]"),
            Pack::List => format!("{r}.a[{i}]"),
            Pack::Variant(_, v) => format!("{r}.u.v{v}.f{i}"),
            _ => format!("{r}.f{i}"),
        };
        if list.is_some() && !heap && !matches!(self.kind(to), TyKind::Array(..)) {
            let shown = self.p.show(to);
            self.missing(format!("a list of type `{shown}`"));
            return None;
        }
        let _ = write!(f.out, "{c} {r} = {{}}; ");
        if let Pack::Variant(_, v) = pack {
            let _ = write!(f.out, "{r}.tag = {v}; ");
        }
        if heap && count > 0 {
            let e = self.c(list.unwrap());
            let _ = write!(f.out, "{e}* d = ae_alloc({count} * sizeof({e})); {r} = (ae_vec){{{count}, d, {count}}}; ");
        }
        let mut set = vec![false; count];
        let mut rest = None;
        for (o, (slot, a, b)) in from.iter().zip(parts) {
            let (a, b) = (self.ty(f, *a), self.ty(f, *b));
            let (v, t) = self.operand(f, o, Some(a), view);
            match slot {
                Some(i) => {
                    let want = list.or(fields.get(*i).copied()).unwrap_or(b);
                    let v = self.convert(v, t, want);
                    let _ = write!(f.out, "{} = {v}; ", field(*i));
                    set[*i] = true;
                }
                None => {
                    let (n, tc) = (self.fresh("t"), self.c(t));
                    let _ = write!(f.out, "{tc} {n} = {v}; ");
                    rest = Some((n, matches!(o, Operand::Move(_))));
                }
            }
        }
        if let Some((n, owned)) = rest {
            for (i, t) in fields.iter().enumerate() {
                if !std::mem::replace(&mut set[i], true) {
                    let _ = write!(f.out, "{} = {n}.f{i}; ", field(i));
                } else if owned {
                    let old = self.drop_at(&format!("{n}.f{i}"), *t);
                    f.out += &old;
                }
            }
        }
        if let Pack::Record(id) = pack {
            for (i, want) in fields.iter().enumerate().filter(|(i, _)| !set[*i]) {
                let key = Key::Field(id, i as u32);
                let Some(body) = self.fields.get(&(id, i as u32)).cloned() else {
                    self.missing("the default of this field");
                    continue;
                };
                let from = body.locals[0].ty;
                let name = match self.funcs.get(&key) {
                    Some(found) => found.name.clone(),
                    None => {
                        let module = self.p.adt(id).env.module;
                        let name = self.initializer(body, Map::new(), module, from);
                        self.funcs.insert(key, Func { name: name.clone(), sig: Sig { params: Vec::new(), result: from }, library: false });
                        name
                    }
                };
                let v = self.convert(format!("{name}(0)"), from, *want);
                let _ = write!(f.out, "{} = {v}; ", field(i));
            }
        }
        Some(r)
    }

    fn format(&mut self, f: &mut Frame, from: &[Operand], pieces: &[Piece]) -> String {
        let out = self.fresh("t");
        let _ = write!(f.out, "ae_vec {out} = {{}}; ");
        let to = format!("&{out}");
        // Most of the time, one block is enough.
        let guess = pieces.iter().map(|p| if let Piece::Text(t) = p { t.len() } else { 8 }).sum::<usize>();
        let _ = write!(f.out, "ae_reserve({to}, {}, 1); ", guess.next_multiple_of(16));
        let mut values = from.iter();
        for p in pieces {
            let (ty, spec) = match p {
                Piece::Text(t) => {
                    let _ = write!(f.out, "ae_put({to}, {}, {}); ", literal(t.as_bytes()), t.len());
                    continue;
                }
                Piece::Value(ty, spec) => (self.ty(f, *ty), spec),
            };
            let Some(q) = values.next().and_then(Operand::place) else { continue };
            let loc = self.place(f, q);
            let loc = self.coerce(loc, ty);
            let (e, ty) = self.peel(loc.e, loc.ty);
            if spec.is_empty() {
                let put = self.display_at(&e, ty, &to);
                f.out += &put;
                continue;
            }
            let Some(s) = Spec::parse(spec) else {
                let message = literal(format!("`{spec}` isn't a format").as_bytes());
                let _ = write!(f.out, "ae_trap({}, \"%s\", {message}); ", self.at());
                continue;
            };
            let base = self.base(ty);
            let int = match self.kind(base) {
                TyKind::Int(i) => Some(*i),
                _ => None,
            };
            let float = matches!(self.kind(base), TyKind::Float(_));
            let time = matches!(self.std_name(ty).as_deref(), Some("Duration" | "Instant"));
            let number = int.is_some() || float || time;
            let mut put = match (s.kind, int) {
                (Some(k @ ('x' | 'X' | 'b' | 'o')), Some(i)) => {
                    let bits = if i.bits == 0 { 64 } else { i.bits as u32 };
                    let mask = if bits < 128 { format!(" & (((u128)1 << {bits}) - 1)") } else { String::new() };
                    let base = match k {
                        'b' => 2,
                        'o' => 8,
                        _ => 16,
                    };
                    format!("ae_put_base({to}, (u128){e}{mask}, {base}, {}); ", k == 'X')
                }
                (Some('e'), _) if float => format!("ae_put_float({to}, {e}, false, 2); "),
                _ if float && s.precision.is_some() => format!("ae_put_fixed({to}, {e}, {}); ", s.precision.unwrap()),
                (Some('?'), _) => self.debug_at(&e, ty, &to),
                _ => self.display_at(&e, ty, &to),
            };
            if let (Some(n), false) = (s.precision, number) {
                let _ = write!(put, "ae_shorten({to}, n, {n}); ");
            }
            let align = s.align.unwrap_or(if number { '>' } else { '<' });
            let _ = write!(
                f.out,
                "{{ size_t n = {out}.len; {put}ae_pad({to}, n, {}, '{align}', {}, {}, {}, {number}); }} ",
                s.fill as u32, s.width, s.plus, s.zero
            );
        }
        out
    }

    // ---- Closures ---------------------------------------------------------

    fn closure(&mut self, f: &mut Frame, code: &Rc<ClosureCode>, ty: Ty) -> String {
        let (params, result) = match self.kind(ty).clone() {
            TyKind::Fn(params, result) if !code.spawn => (params.to_vec(), result),
            _ => (Vec::new(), self.ty(f, code.result)),
        };
        let sig = Sig { params, result };
        let name = self.fresh("closure");
        let head = self.closure_head(&name, &sig);
        let _ = writeln!(self.heads, "{head};");
        let mut regions = Vec::new();
        let allocates = regions_of(&code.body, &mut regions);
        let mut fields: Vec<Field> = Vec::new();
        let gone: Vec<Local> = crate::build::uses_of(&code.body)
            .into_iter()
            .filter(|(_, u)| *u == crate::build::Use::Move)
            .map(|(p, _)| p.local)
            .collect();
        let mut env = None;
        let views = code.body.locals[0].view.is_some();
        let mut value = format!("(ae_fn){{(void*){name}, {}}}", if views { "&ae_only_views" } else { "0" });
        if allocates || !code.captures.is_empty() {
            let e = self.fresh("Env");
            let mut def = format!("struct {e} {{ ae_env head; ae_region* amb;");
            // A task allocates on the heap.
            let ambient = if code.spawn { "0" } else { "amb" };
            let mut fill = format!("struct {e}* e = ae_alloc(sizeof *e); e->amb = {ambient}; ");
            let mut drops = String::new();
            for r in &regions {
                let _ = write!(def, " ae_region* r{r};");
                let _ = write!(fill, "e->r{r} = r{r}; ");
            }
            for (i, c) in code.captures.iter().enumerate() {
                let l = c.outer;
                let s = &f.slots[l as usize];
                let (cty, t, pointer, storage, view, flag) = (s.c.clone(), s.ty, s.pointer, s.storage, s.view, s.flag);
                let tasks = s.special == Special::Tasks;
                let own = self.local(f, l).e;
                let given = matches!(c.how, CaptureHow::Take(_)) && gone.contains(&c.inner) && self.drops(t);
                let held = match &c.how {
                    CaptureHow::Share => Held::Pointer,
                    CaptureHow::Copy if view => Held::View,
                    CaptureHow::Copy => Held::Copy,
                    CaptureHow::Take(paths) if paths.iter().any(Vec::is_empty) => Held::Own,
                    CaptureHow::Take(_) => {
                        self.missing("a closure that takes over only a part of a variable");
                        Held::Pointer
                    }
                };
                let _ = match held {
                    Held::Pointer => write!(def, " {cty}* c{i};"),
                    Held::View => write!(def, " {cty}* c{i}; {cty} s{i};"),
                    _ => write!(def, " {cty} c{i};"),
                };
                match held {
                    Held::Pointer => {
                        let _ = write!(fill, "e->c{i} = {}; ", if pointer { format!("l{l}") } else { format!("&l{l}") });
                    }
                    Held::View if storage => {
                        let _ = write!(fill, "if (l{l} == &s{l}) {{ e->s{i} = s{l}; e->c{i} = &e->s{i}; }} else e->c{i} = l{l}; ");
                    }
                    Held::View => {
                        let _ = write!(fill, "e->c{i} = l{l}; ");
                    }
                    Held::Copy => {
                        fill += &self.copy_at(&format!("e->c{i}"), &own, t);
                        drops += &self.drop_at(&format!("e->c{i}"), t);
                    }
                    Held::Own => {
                        let _ = write!(fill, "e->c{i} = {own}; ");
                        if flag {
                            let _ = write!(fill, "a{l} = false; ");
                        }
                        let one = self.drop_at(&format!("e->c{i}"), t);
                        if given {
                            let _ = write!(def, " bool h{i};");
                            let _ = write!(fill, "e->h{i} = true; ");
                            let _ = write!(drops, "if (e->h{i}) {{ {one}}} ");
                        } else {
                            drops += &one;
                        }
                    }
                }
                fields.push(Field { inner: c.inner, held, given: given && held == Held::Own, tasks });
            }
            let _ = writeln!(self.types, "{def} }};");
            let clean = if drops.is_empty() {
                "0".to_string()
            } else {
                let _ = writeln!(self.heads, "static void drop_{e}(ae_env* env);");
                let _ = writeln!(self.code, "static void drop_{e}(ae_env* env) {{ struct {e}* e = (void*)env; {drops}}}");
                format!("drop_{e}")
            };
            let _ = write!(f.out, "{fill}e->head = (ae_env){{1, {clean}, {views}}}; ");
            value = format!("(ae_fn){{(void*){name}, &e->head}}");
            env = Some(e);
        }
        self.jobs.push_back(Job::Closure(ClosureJob {
            name,
            code: code.clone(),
            map: f.map.clone(),
            title: self.title.clone(),
            module: self.module,
            sig,
            env,
            fields,
            regions,
        }));
        value
    }

    /// What the scheduler has to know about tasks with this result
    pub(super) fn task_kind(&mut self, of: Ty) -> String {
        let name = format!("task_{}", of.0);
        if self.wrapped.insert(name.clone()) {
            let c = self.c(of);
            let drop = if self.drops(of) { format!("(void*){}", self.glue(Glue::Drop, of)) } else { "0".into() };
            let mut show = "0".to_string();
            let fallible = matches!(self.kind(of), TyKind::Fallible(..));
            if let TyKind::Fallible(_, error) = *self.kind(of)
                && self.has_glue(Glue::Debug, error)
            {
                let (put, e) = (self.glue(Glue::Debug, error), self.c(error));
                show = format!("show_{name}");
                let _ = writeln!(self.heads, "static void {show}(const void* r, ae_vec* out);");
                let _ = writeln!(self.code, "static void {show}(const void* r, ae_vec* out) {{ {put}(({e}*)&(({c}*)r)->u.error, out); }}");
            }
            let _ = writeln!(self.heads, "static void run_{name}(ae_task* t);");
            let _ = writeln!(
                self.code,
                "static void run_{name}(ae_task* t) {{ {c} r = (({c}(*)(ae_env*, ae_region*))t->f.code)(t->f.env, 0); \
                 if (ae_unwinding) return; memcpy(t->result, &r, sizeof r); t->has = true; }}"
            );
            let _ = writeln!(self.heads, "static const ae_task_kind {name} = {{sizeof({c}), run_{name}, {drop}, {show}, {fallible}}};");
        }
        name
    }

    // ---- Calls ------------------------------------------------------------

    /// An argument as the callee wants it
    fn pass(&mut self, f: &mut Frame, loc: Loc, c: Convention, want: Ty) -> String {
        let mut loc = loc;
        if loc.ty != want {
            let e = self.convert(loc.e.clone(), loc.ty, want);
            loc = Loc { e, ty: want, kind: Kind::Value, root: None };
        }
        if c == Convention::Move || c == Convention::Read && self.is_small(want) {
            return loc.e;
        }
        self.cell(f, loc).address()
    }

    fn call(&mut self, f: &mut Frame, out: Local, args: &[CallArg], info: &CallInfo, region: &str) {
        let (to, dest_view) = (f.slots[out as usize].ty, f.slots[out as usize].view);
        let mut args = args.to_vec();
        let function = if info.callee == Callee::Value { args.pop() } else { None };
        let mut given: Vec<Loc> = args.iter().map(|a| self.local(f, a.local)).collect();

        // `x?.f()`: only if there is something
        let mut end = String::new();
        if info.optional {
            let first = given[0].clone();
            let (e, ty) = self.peel(first.e, first.ty);
            let inner = self.infer().is_option(ty).unwrap_or(Ty::ERROR);
            let none = self.none_of(to);
            let _ = write!(f.out, "if ({e}.tag == 0) {{ ");
            self.set(f, out, &none);
            f.out += "} else { ";
            end += "} ";
            given[0] = Loc { e: format!("{e}.u.v1.f0"), ty: inner, kind: Kind::Cell, root: None };
        }

        let mut returns_view = false;
        let mut may_view = None;
        let (call, sig, library) = match (info.callee, &function) {
            (Callee::Fn(id), _) => {
                let mut types = self.type_args(f, &info.types);
                let mut dynamic = None;
                if let Owner::Ability(a) = self.p.func(id).sig.owner {
                    let param = self.p.ability(a).self_param;
                    let this = types.iter().find(|(p, _)| *p == param).map(|t| t.1);
                    let through = this.is_some_and(|t| {
                        matches!(self.kind(t), TyKind::Any(..) | TyKind::RegionPtr(_)) || self.std_name(t).as_deref() == Some("Own")
                    });
                    if through && !given.is_empty() {
                        let (e, t) = self.peel(given[0].e.clone(), given[0].ty);
                        given[0] = Loc { e, ty: t, kind: Kind::Cell, root: None };
                        types = types.iter().map(|(p, u)| (*p, if *p == param { t } else { *u })).collect();
                        if matches!(self.kind(t), TyKind::Any(..)) {
                            dynamic = Some(param);
                        }
                    }
                }
                let func = match dynamic {
                    Some(param) => self.dynamic(id, &types, param),
                    None => {
                        let owned = args.first().is_none_or(|a| !f.slots[a.local as usize].view);
                        self.function_for(id, &types, owned, f.slots[out as usize].of_views)
                    }
                };
                returns_view = !func.library && dynamic.is_none() && self.returns_view(id, &types);
                (format!("{}({}", func.name, self.ambient(&func, region)), func.sig, func.library)
            }
            (Callee::Value, Some(v)) => {
                let loc = self.local(f, v.local);
                let (cast, sig) = self.code_type(loc.ty);
                may_view = Some(format!("ae_views({})", loc.e));
                (format!("(({cast})({}).code)(({}).env, {region}", loc.e, loc.e), sig, false)
            }
            _ => return,
        };

        let mut call = call;
        let mut later = String::new();
        let mut without = 0u64;
        for (i, (loc, (c, want))) in given.into_iter().zip(&sig.params).enumerate() {
            let slot = &f.slots[args[i].local as usize];
            let mut loc = loc;
            if *c == Convention::Move {
                if slot.flag {
                    let (t, tc) = (self.fresh("t"), self.c(loc.ty));
                    let _ = write!(f.out, "{tc} {t} = {}; a{} = false; ", loc.e, args[i].local);
                    loc = Loc { e: t, kind: Kind::Value, root: None, ..loc };
                } else if slot.view && !(library && i == 0) && self.drops(loc.ty) {
                    let e = self.duplicate(f, &loc);
                    loc = Loc { e, kind: Kind::Value, root: None, ..loc };
                }
            }
            if *c == Convention::Out
                && let Some(l) = args[i].loan
            {
                // It has a value afterwards, whether it had one before or not.
                let place = f.source.clone().body().loans[l as usize].place.clone();
                let slot = &f.slots[place.local as usize];
                let known = match slot.moved.iter().position(|m| *m == place.proj) {
                    Some(k) => Some(format!("m{}_{k}", place.local)),
                    None if place.proj.is_empty() && slot.flag => Some(format!("!a{}", place.local)),
                    None => None,
                };
                if let Some(gone) = known {
                    let _ = write!(f.out, "ae_without |= (uint64_t)({gone}) << {}; ", i + 1);
                    let now = match gone.strip_prefix('!') {
                        Some(flag) => format!("{flag} = true; "),
                        None => format!("{gone} = false; "),
                    };
                    later += &now;
                    without |= 1;
                }
            }
            call += ", ";
            call += &self.pass(f, loc, *c, *want);
        }
        let _ = without;
        call += ")";

        let result = sig.result;
        if self.is_unit(result) && self.is_unit(to) {
            let _ = write!(f.out, "{call}; ");
            self.check_stop(f, info);
            let _ = write!(f.out, "{later}{end}");
            return;
        }
        let rc = self.c(result);
        let r = self.fresh("t");
        let _ = write!(f.out, "{rc} {r} = {call}; ");
        self.check_stop(f, info);
        f.out += &later;
        let source = f.source.clone();
        let locals = &source.body().locals;
        if library && self.is_generator(result) && locals[out as usize].view == Some(View::Edit) {
            let edited = args.iter().map(|a| locals[a.local as usize].view == Some(View::Edit));
            let edits: u32 = edited.enumerate().map(|(i, e)| (e as u32) << i).sum();
            let _ = write!(f.out, "{r}->edits = {edits}; ");
        }
        let mut value = Loc { e: r, ty: result, kind: Kind::Cell, root: None };
        if returns_view && !dest_view && self.drops(result) {
            value.e = self.duplicate(f, &value);
        }
        if let Some(test) = may_view
            && !dest_view
            && self.drops(result)
        {
            let (t, copy) = (self.fresh("t"), self.fresh("t"));
            let one = self.copy_at(&copy, &value.e, result);
            let _ = write!(f.out, "{rc} {t} = {}; if ({test}) {{ {rc} {copy}; {one}{t} = {copy}; }} ", value.e);
            value.e = t;
        }
        let v = if info.optional { self.some_of(f, value, to) } else { self.convert(value.e, result, to) };
        self.set(f, out, &v);
        f.out += &end;
    }

    /// Whether nobody cleans up what the function returns
    fn returns_view(&mut self, id: FnId, types: &TypeArgs) -> bool {
        let mut id = id;
        if let Owner::Ability(a) = self.p.func(id).sig.owner {
            let map: Map = types.iter().copied().collect();
            if let Some((g, _)) = self.method(id, a, &map) {
                id = g;
            }
        }
        self.fns.get(&id).is_some_and(|b| b.locals[0].view.is_some())
    }

    fn none_of(&mut self, to: Ty) -> String {
        let c = self.c(to);
        format!("({c}){{}}")
    }

    /// The result of `x?.f()`, which has at most one layer of `?`
    fn some_of(&mut self, f: &mut Frame, v: Loc, to: Ty) -> String {
        if v.ty == to {
            return v.e;
        }
        let (r, c) = (self.fresh("t"), self.c(to));
        let _ = write!(f.out, "{c} {r} = {{}}; ");
        match (self.kind(v.ty).clone(), self.kind(to).clone()) {
            (TyKind::Fallible(ok, error), TyKind::Fallible(want, all)) => {
                let e = self.convert(format!("{}.u.error", v.e), error, all);
                let _ = write!(f.out, "{r}.failed = {}.failed; if ({r}.failed) {r}.u.error = {e}; else {{ ", v.e);
                let ok = Loc { e: format!("{}.u.ok", v.e), ty: ok, ..v };
                let some = self.some_of(f, ok, want);
                let _ = write!(f.out, "{r}.u.ok = {some}; }} ");
            }
            _ => {
                let of = self.infer().is_option(to).unwrap_or(v.ty);
                let e = self.convert(v.e, v.ty, of);
                let _ = write!(f.out, "{r}.tag = 1; ");
                if !self.is_unit(of) {
                    let _ = write!(f.out, "{r}.u.v1.f0 = {e}; ");
                }
            }
        }
        r
    }

    // ---- Decisions --------------------------------------------------------

    fn choose(&mut self, f: &mut Frame, b: &Block) {
        let Some(test) = &b.test else {
            let _ = match b.next.first() {
                Some(n) => write!(f.out, "goto b{n}; "),
                None => write!(f.out, "ae_trap({}, \"this code can't be reached\"); ", self.at()),
            };
            return;
        };
        let yes = match test {
            Test::Bool(p) => self.place(f, p).e,
            Test::Match { pat, .. } if matches!(**pat, Pat::Wild) => "true".into(),
            Test::Match { place, pat, ty } => {
                let ty = self.ty(f, *ty);
                let loc = self.place(f, place);
                let loc = self.cell(f, loc);
                let loc = self.coerce(loc, ty);
                self.matches(pat, &loc.e, loc.ty)
            }
            Test::Failed { value, option } => {
                let loc = self.local(f, *value);
                match self.kind(loc.ty) {
                    TyKind::Fallible(..) => format!("{}.failed", loc.e),
                    _ if *option => format!("{}.tag == 0", loc.e),
                    _ => "false".into(),
                }
            }
            Test::Number { state, item } => {
                if let Special::Count(_, true) = f.slots[*state as usize].special {
                    let _ = write!(f.out, "if (l{state}.next < l{state}.end) l{item} = l{state}.next++; else goto b{}; ", b.next[1]);
                    let _ = write!(f.out, "goto b{}; ", b.next[0]);
                    return;
                }
                let _ = write!(
                    f.out,
                    "if (l{state}.next < l{state}.end) l{item} = l{state}.next++; \
                     else if (l{state}.more) {{ l{state}.more = false; l{item} = l{state}.end; }} else goto b{}; ",
                    b.next[1]
                );
                "true".into()
            }
            Test::Element { sequence, index } => {
                let loc = self.place(f, sequence);
                let (e, ty) = self.peel(loc.e, loc.ty);
                let len = self.enter(f, Loc { e, ty, kind: Kind::Value, root: None }, Proj::Len);
                format!("++l{index} < {}", len.e)
            }
            Test::Has(l) => format!("h{l}"),
            Test::Choice { place, pats, ty } => {
                let ty = self.ty(f, *ty);
                let loc = self.place(f, place);
                let loc = self.cell(f, loc);
                let loc = self.coerce(loc, ty);
                for (i, pat) in pats.iter().enumerate() {
                    let yes = self.matches(pat, &loc.e, loc.ty);
                    let _ = write!(f.out, "if ({yes}) goto b{}; ", b.next[i]);
                }
                f.out += "__builtin_unreachable(); ";
                return;
            }
            Test::Unsupported(what, span) => {
                self.span = *span;
                return self.missing(what);
            }
        };
        let _ = write!(f.out, "if ({yes}) goto b{}; ", b.next[0]);
        if let Some(n) = b.next.get(1) {
            let _ = write!(f.out, "goto b{n}; ");
        }
    }

    fn matches(&mut self, pat: &Pat, e: &str, ty: Ty) -> String {
        let (e, ty) = match pat {
            Pat::Wild => return "true".into(),
            Pat::Or(ps) => {
                let all: Vec<String> = ps.iter().map(|p| self.matches(p, e, ty)).collect();
                return format!("({})", all.join(" || "));
            }
            _ => self.peel(e.into(), ty),
        };
        match pat {
            Pat::Case(i, inner) => {
                let mut all = Vec::new();
                let mut part = |g: &mut Self, p: &Pat, e: String, t: Ty| {
                    let one = g.matches(p, &e, t);
                    if one != "true" {
                        all.push(one);
                    }
                };
                let mut tag = None;
                match self.kind(ty).clone() {
                    TyKind::ErrorSet(ts) => {
                        tag = Some(*i);
                        part(self, &inner[0], format!("{e}.u.m{i}"), ts[*i]);
                    }
                    TyKind::Tuple(ts) => {
                        for (k, (p, t)) in inner.iter().zip(ts.iter()).enumerate() {
                            part(self, p, format!("{e}.f{k}"), *t);
                        }
                    }
                    TyKind::Adt(id, args) => {
                        let variants = self.variants(id).is_some();
                        tag = variants.then_some(*i);
                        let types = self.parts_of(id, &args, variants.then_some(*i as u32));
                        for (k, (p, (_, t))) in inner.iter().zip(types).enumerate() {
                            let field = if variants { format!("{e}.u.v{i}.f{k}") } else { format!("{e}.f{k}") };
                            part(self, p, field, t);
                        }
                    }
                    _ => {}
                }
                if let Some(i) = tag {
                    let tag = self.tag(&e, ty);
                    all.insert(0, format!("{tag} == {i}"));
                }
                if all.is_empty() { "true".into() } else { format!("({})", all.join(" && ")) }
            }
            Pat::Range(lo, hi) => {
                let c = self.c(ty);
                let limits = self.int(ty).map(|i| (i.min(), i.max()));
                let huge = self.int(ty).is_some_and(|i| i.is_huge());
                match (lo == hi, limits) {
                    (true, _) => format!("{e} == ({c}){}", wide(*lo)),
                    (_, Some((min, max))) if *lo <= min && *hi >= max && !huge => "true".into(),
                    (_, Some((min, _))) if *lo <= min => format!("{e} <= ({c}){}", wide(*hi)),
                    (_, Some((_, max))) if *hi >= max && !huge => format!("{e} >= ({c}){}", wide(*lo)),
                    _ => format!("({e} >= ({c}){} && {e} <= ({c}){})", wide(*lo), wide(*hi)),
                }
            }
            Pat::Exact(text) => {
                if let TyKind::Float(_) = self.kind(ty) {
                    let x: f64 = text.replace('_', "").parse().unwrap_or(f64::NAN);
                    return if x.is_nan() { "false".into() } else { format!("{e} == ({}){x:?}", self.c(ty)) };
                }
                if let TyKind::RawPtr(..) = self.kind(ty) {
                    return if &**text == "null" { format!("!{e}") } else { "false".into() };
                }
                if self.element(ty) == Some(Ty::U8) && !text.starts_with("const ") {
                    let s = self.slice_of(&e, ty).unwrap();
                    return format!("ae_same({s}, (ae_slice){{(void*){}, {}}})", literal(text.as_bytes()), text.len());
                }
                self.missing("matching with this constant");
                "false".into()
            }
            Pat::Slice(before, after) => {
                let (Some(elem), Some(s)) = (self.element(ty), self.slice_of(&e, ty)) else {
                    self.missing("this pattern");
                    return "false".into();
                };
                let c = self.c(elem);
                let count = before.len() + after.as_ref().map_or(0, Vec::len);
                let mut all = vec![format!("({s}).len {} {count}", if after.is_some() { ">=" } else { "==" })];
                for (i, p) in before.iter().enumerate() {
                    all.push(self.matches(p, &format!("(({c}*)({s}).ptr)[{i}]"), elem));
                }
                let rest = after.as_ref().map_or(0, Vec::len);
                for (i, p) in after.iter().flatten().enumerate() {
                    all.push(self.matches(p, &format!("(({c}*)({s}).ptr)[({s}).len - {}]", rest - i), elem));
                }
                all.retain(|t| t != "true");
                format!("({})", all.join(" && "))
            }
            Pat::Wild | Pat::Or(_) => unreachable!("these are handled before"),
        }
    }
}
