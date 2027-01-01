//! The ownership checker. It follows where every value and view goes, and
//! reports values used after a move, conflicting accesses, views that
//! outlive their data, and data that escapes its region.
//!
//! Each body is checked on its own. Calls are described by a `Summary`,
//! which is inferred from the callee's body or, for library functions and
//! abilities, taken from the signature.

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet, VecDeque};
use std::rc::Rc;

use crate::ast::*;
use crate::build::{Builder, Cx, Rule};
use crate::facts::*;
use crate::mir::{Body, Stmt, *};
use crate::program::*;
use crate::syntax::Diagnostic;
use crate::types::*;

type Origins = Rc<BTreeSet<Origin>>;

/// The graphs of a checked program
#[derive(Default)]
pub struct Code {
    pub fns: HashMap<FnId, Body>,
    pub consts: HashMap<ConstId, Body>,
    /// Defaults of record fields and parameters
    pub fields: HashMap<(TypeId, u32), Body>,
    pub params: HashMap<(FnId, u32), Body>,
}

/// Checks all functions of the given modules, and keeps their graphs in
/// `code` if there is one.
pub fn check(p: &mut Program, modules: &[ModId], mut code: Option<&mut Code>) {
    let facts: HashMap<ModId, Rc<Facts>> =
        std::mem::take(&mut p.facts).into_iter().map(|(m, f)| (m, Rc::new(f))).collect();
    let mut summaries: HashMap<FnId, Rc<Summary>> = HashMap::new();
    let mut errors = BTreeMap::new();
    let mut callers: HashMap<FnId, BTreeSet<FnId>> = HashMap::new();
    let functions: Vec<FnId> = (0..p.fns.len() as u32)
        .map(FnId)
        .filter(|f| modules.contains(&p.func(*f).env.module) && p.func(*f).decl.body.is_some())
        .collect();
    let mut queue: VecDeque<FnId> = functions.iter().copied().collect();
    let mut queued: HashSet<FnId> = functions.iter().copied().collect();

    // Summaries only grow, so this ends, for recursive functions as well.
    while let Some(f) = queue.pop_front() {
        queued.remove(&f);
        let info = p.func(f);
        let (sig, decl, env) = (info.sig.clone(), info.decl.clone(), info.env.clone());
        let Some(facts) = facts.get(&env.module) else { continue };
        let result = match info.inferred {
            Inferred::Done(ret, _) => ret,
            _ => sig.ret.unwrap_or(Ty::UNIT),
        };
        let fails = match info.inferred {
            Inferred::Done(_, errors) => errors,
            _ => sig.errors.unwrap_or(Ty::NEVER),
        };
        let end = match decl.body.as_ref().unwrap() {
            crate::ast::Body::Block(b) => b.span,
            crate::ast::Body::Expr(e) => e.span,
        };
        let mut cx = Cx::new(p, env, facts.clone(), &summaries);
        let body = Builder::new(&mut cx).function(&sig, &decl, result, fails, end);
        let mut summary = analyze(&mut cx, &body);
        let (used, mut found) = (cx.used, cx.errors);
        if decl.subscript && !always_yields(&body) {
            found.push(Diagnostic {
                start: decl.name.span.start,
                end: decl.name.span.end,
                message: "not every way through this `subscript` comes to a `yield`".into(),
                help: Some("`yield` the place that `x[...]` stands for, or call `panic` if there is none".into()),
                notes: Vec::new(),
            });
        }
        errors.insert(f, found);
        for g in used {
            callers.entry(g).or_default().insert(f);
        }
        let old = summaries.get(&f).cloned().unwrap_or_default();
        summary.view |= old.view;
        summary.from.extend(old.from.iter().copied());
        summary.flows.extend(old.flows.iter().copied());
        if summary != *old {
            for g in callers.get(&f).into_iter().flatten() {
                if queued.insert(*g) {
                    queue.push_back(*g);
                }
            }
            summaries.insert(f, Rc::new(summary));
        }
        if let Some(code) = &mut code {
            // The last one of a recursive function is the final one.
            code.fns.insert(f, body);
        }
    }
    for (f, found) in errors {
        let m = p.func(f).env.module;
        found.into_iter().for_each(|d| p.report(m, d));
    }
    for f in functions.iter().copied() {
        if let Some(s) = summaries.get(&f).cloned() {
            check_promise(p, f, &s);
        }
    }
    // Values outside functions: constants and defaults
    let check_value = |p: &mut Program, env: Env, value: &Expr, shared: Option<(&ConstDecl, Option<Ty>)>| {
        let (true, Some(facts)) = (modules.contains(&env.module), facts.get(&env.module)) else { return Body::default() };
        let module = env.module;
        let mut cx = Cx::new(p, env, facts.clone(), &summaries);
        let body = Builder::new(&mut cx).initializer(value);
        analyze(&mut cx, &body);
        if let Some((decl, Some(ty))) = shared
            && !decl.mutable
        {
            check_shared(&mut cx, decl, ty, &body);
        }
        let found = cx.errors;
        found.into_iter().for_each(|d| p.report(module, d));
        body
    };
    let mut unused = Code::default();
    let code = code.unwrap_or(&mut unused);
    for c in 0..p.consts.len() {
        let (decl, env) = (p.consts[c].decl.clone(), p.consts[c].env.clone());
        if let Some(value) = &decl.value {
            let body = check_value(p, env, value, Some((&decl, p.consts[c].ty)));
            code.consts.insert(ConstId(c as u32), body);
        }
    }
    for t in 0..p.adts.len() as u32 {
        let (decl, env) = (p.adt(TypeId(t)).decl.clone(), p.adt(TypeId(t)).env.clone());
        if let TypeDef::Record(fields) = &decl.def {
            for (i, f) in fields.iter().enumerate() {
                if let Some(v) = &f.default {
                    let body = check_value(p, env.clone(), v, None);
                    code.fields.insert((TypeId(t), i as u32), body);
                }
            }
        }
    }
    for f in functions {
        let (decl, env) = (p.func(f).decl.clone(), p.func(f).env.clone());
        for (i, q) in decl.params.iter().filter(|q| q.ty.is_some()).enumerate() {
            if let Some(v) = &q.default {
                let body = check_value(p, env.clone(), v, None);
                code.params.insert((f, i as u32), body);
            }
        }
    }
}

/// Whether a `subscript` can't end without giving a place
fn always_yields(body: &Body) -> bool {
    let mut seen = vec![false; body.blocks.len()];
    let mut waiting = vec![0];
    while let Some(b) = waiting.pop() {
        if std::mem::replace(&mut seen[b], true) {
            continue;
        }
        let block = &body.blocks[b];
        // What follows a `yield` doesn't run.
        if block.stmts.iter().any(|s| matches!(s.kind, StmtKind::Run(Run::Yield(_)))) {
            continue;
        }
        if block.returns {
            return false;
        }
        waiting.extend(&block.next);
    }
    true
}

/// Compares what a function returns with what its signature, or the ability
/// that it implements, tells callers.
fn check_promise(p: &mut Program, f: FnId, s: &Summary) {
    let info = p.func(f);
    let (sig, decl, env) = (info.sig.clone(), info.decl.clone(), info.env.clone());
    let own = sig.self_convention.is_some() as u32;
    let name = |i: u32| match i.checked_sub(own) {
        None => "self".to_string(),
        Some(i) => sig.params.get(i as usize).map_or(String::new(), |p| p.name.to_string()),
    };
    let sources: BTreeSet<u32> = s
        .from
        .iter()
        .filter_map(|o| match o {
            Origin::Storage(i) | Origin::Content(i) => Some(*i),
            _ => None,
        })
        .collect();
    let span = decl.name.span;
    if let Some(from) = &decl.from {
        let written: Vec<&str> = from.iter().map(|path| &*path[0].text).collect();
        if let Some(i) = sources.iter().find(|i| !written.contains(&name(**i).as_str())) {
            let message = format!("the result also depends on `{}`, which `from` doesn't list", name(*i));
            p.error(env.module, span, message, None);
        }
        for path in from {
            let known = (0..own + sig.params.len() as u32).any(|i| name(i) == *path[0].text);
            if !known {
                p.error(env.module, path[0].span, format!("there is no parameter `{}`", path[0].text), None);
            }
        }
    }
    if decl.subscript && sources.iter().any(|i| *i != 0) {
        p.error(env.module, span, "a subscript can only give a part of `self`", None);
    }
    let Owner::Impl(i) = sig.owner else { return };
    let Some(ability) = p.impl_(i).ability.as_ref().map(|a| a.0) else { return };
    let promised = p.ability(ability).fns.get(&sig.name).copied();
    let Some(promised) = promised else { return };
    // Callers don't expect that a method keeps what it is only shown.
    for (o, to) in &s.flows {
        let (Origin::Storage(i) | Origin::Content(i)) = o else { continue };
        let Some(q) = i.checked_sub(own).and_then(|i| sig.params.get(i as usize)) else { continue };
        let ty = q.ty;
        let holds = matches!(o, Origin::Storage(_))
            || p.types.contains(ty, &|k| {
                matches!(k, TyKind::Str | TyKind::Slice(_) | TyKind::Fn(..) | TyKind::RegionPtr(_) | TyKind::Param(_))
            });
        if q.convention == Convention::Read && holds {
            let ability = p.ability(ability).name.clone();
            let message = format!("this keeps a view of `{}` in `{}`, which `{ability}` doesn't announce", name(*i), name(*to));
            let help = "keep a `copy`, or take the value with `move` in the ability";
            p.error(env.module, span, message, Some(help.into()));
            break;
        }
    }
    if p.func(promised).decl.from.is_some() || !s.view && !s.from.iter().any(|o| matches!(o, Origin::Storage(_))) {
        return;
    }
    let source = sources.first().map_or("self".to_string(), |i| name(*i));
    let ability = p.ability(ability).name.clone();
    p.error(
        env.module,
        span,
        format!("this returns a view of `{source}`, but `{ability}` promises a value of its own"),
        Some(format!("return a `copy`, or declare the method in `{ability}` with `from {source}`")),
    );
}

// ---- Liveness -------------------------------------------------------------

#[derive(Clone, PartialEq)]
struct Bits(Vec<u64>);

impl Bits {
    fn new(n: usize) -> Bits {
        Bits(vec![0; n.div_ceil(64)])
    }

    fn has(&self, l: Local) -> bool {
        self.0[l as usize / 64] >> (l % 64) & 1 == 1
    }

    fn set(&mut self, l: Local, on: bool) {
        let bit = 1 << (l % 64);
        if on { self.0[l as usize / 64] |= bit } else { self.0[l as usize / 64] &= !bit }
    }

    /// Returns whether anything was added.
    fn add(&mut self, other: &Bits) -> bool {
        let mut changed = false;
        for (a, b) in self.0.iter_mut().zip(&other.0) {
            changed |= *b & !*a != 0;
            *a |= b;
        }
        changed
    }
}

/// Calls `f` for every local whose value a statement needs.
fn uses(s: &StmtKind, drops: &[bool], mut f: impl FnMut(Local)) {
    match s {
        StmtKind::Assign(p, rv) => {
            if !p.proj.is_empty() {
                f(p.local);
            }
            match rv {
                Rvalue::Make { from, .. } => from.iter().filter_map(Operand::place).for_each(|p| f(p.local)),
                Rvalue::Borrow { place, .. } => f(place.local),
                Rvalue::Call { args, .. } => args.iter().for_each(|a| f(a.local)),
            }
        }
        StmtKind::Read(p) => f(p.local),
        StmtKind::Flow { from, to, .. } => {
            from.iter().for_each(|l| f(*l));
            f(*to);
        }
        StmtKind::MustOwn(l, _) | StmtKind::Send(l) => f(*l),
        StmtKind::Dead(l) if drops[*l as usize] => f(*l),
        StmtKind::Dead(_) | StmtKind::RegionEnd(_) | StmtKind::Run(_) => {}
    }
}

/// The local that a statement gives a new value or ends.
fn defines(s: &StmtKind) -> Option<Local> {
    match s {
        StmtKind::Assign(p, _) if p.proj.is_empty() => Some(p.local),
        StmtKind::Dead(l) => Some(*l),
        _ => None,
    }
}

// ---- The analysis ---------------------------------------------------------

#[derive(Clone, Debug, PartialEq)]
struct Gone {
    span: Span,
    /// Never had a value, as opposed to moved
    unset: bool,
}

#[derive(Clone, Default, PartialEq)]
struct State {
    gone: BTreeMap<(Local, Vec<Proj>), Gone>,
    holds: BTreeMap<Local, Origins>,
}

impl State {
    /// Returns whether `self` changed.
    fn merge(&mut self, other: &State) -> bool {
        let mut changed = false;
        for (k, v) in &other.gone {
            if !self.gone.contains_key(k) {
                self.gone.insert(k.clone(), v.clone());
                changed = true;
            }
        }
        for (l, o) in &other.holds {
            match self.holds.get_mut(l) {
                None => {
                    self.holds.insert(*l, o.clone());
                    changed = true;
                }
                Some(mine) if Rc::ptr_eq(mine, o) || o.is_subset(mine) => {}
                Some(mine) => {
                    Rc::make_mut(mine).extend(o.iter().copied());
                    changed = true;
                }
            }
        }
        changed
    }

    fn of(&self, l: Local) -> impl Iterator<Item = Origin> + '_ {
        self.holds.get(&l).into_iter().flat_map(|o| o.iter().copied())
    }

    fn add(&mut self, l: Local, o: impl IntoIterator<Item = Origin>) {
        Rc::make_mut(self.holds.entry(l).or_default()).extend(o);
    }
}

#[derive(Clone, Copy, PartialEq)]
enum Access {
    Read,
    View,
    Edit,
    Write,
    Move,
    End,
}

struct Checker<'a, 'c> {
    cx: &'a mut Cx<'c>,
    body: &'a Body,
    drops: Vec<bool>,
    can_view: Vec<bool>,
    can_allocate: Vec<bool>,
    /// Whether nothing in it can be a view
    owns: Vec<bool>,
    /// Parameters and captured variables that only look at data without memory of its own
    looks: Vec<u32>,
    /// Loans by the local they borrow from
    loans: HashMap<Local, Vec<LoanId>>,
    /// Locals of parameters and captured variables
    borrowed: Vec<Local>,
    summary: Summary,
    report: bool,
    live: Bits,
    at: (BlockId, usize),
}

/// Checks one body and says what its callers must know.
pub fn analyze(cx: &mut Cx<'_>, body: &Body) -> Summary {
    let n = body.locals.len();
    let (mut drops, mut can_view, mut can_allocate) = (Vec::new(), Vec::new(), Vec::new());
    let (mut owns, mut looks) = (Vec::new(), Vec::new());
    for l in &body.locals {
        let special = l.view.is_some() || l.kind == LocalKind::Tasks;
        drops.push(!special && cx.drops(l.ty));
        can_view.push(special || cx.can_view(l.ty));
        can_allocate.push(special || cx.can_allocate(l.ty));
        // A function in it could still look at what it captured.
        owns.push(!special && !cx.can_view(l.ty) && !cx.mentions_view(l.ty) && !cx.can_store_function(l.ty, &mut Vec::new()));
        if let LocalKind::Borrowed(i) | LocalKind::Moved(i) = l.kind
            && cx.only_looks(l.ty)
        {
            looks.push(i);
        }
    }
    let mut loans: HashMap<Local, Vec<LoanId>> = HashMap::new();
    for (i, l) in body.loans.iter().enumerate() {
        loans.entry(l.place.local).or_default().push(i as LoanId);
    }
    let borrowed: Vec<Local> =
        (0..n as Local).filter(|l| matches!(body.locals[*l as usize].kind, LocalKind::Borrowed(_))).collect();

    // Which blocks can be reached, in an order that suits the analysis
    let order = reverse_postorder(body);
    let live_in = liveness(body, &order, &drops, &borrowed);

    let view = body.locals[RETURN as usize].view.is_some();
    let mut c = Checker {
        cx,
        body,
        drops,
        can_view,
        can_allocate,
        owns,
        looks,
        loans,
        borrowed,
        summary: Summary { view, params: body.params, ..Summary::default() },
        report: false,
        live: Bits::new(n),
        at: (0, 0),
    };
    let mut states: Vec<Option<State>> = vec![None; body.blocks.len()];
    states[0] = Some(c.entry());
    let mut position = vec![usize::MAX; body.blocks.len()];
    order.iter().enumerate().for_each(|(i, b)| position[*b] = i);
    let mut work: BTreeSet<usize> = BTreeSet::from([0]);
    while let Some(i) = work.pop_first() {
        let b = order[i];
        let mut state = states[b].clone().unwrap();
        for s in &body.blocks[b].stmts {
            c.step(&mut state, s);
        }
        let count = body.blocks[b].next.len();
        for (n, next) in body.blocks[b].next.iter().enumerate() {
            // What is never used again needs no tracking.
            let mut out = if n + 1 == count { std::mem::take(&mut state) } else { state.clone() };
            out.holds.retain(|l, _| live_in[*next].has(*l));
            out.gone.retain(|(l, _), _| live_in[*next].has(*l));
            let changed = match &mut states[*next] {
                Some(s) => s.merge(&out),
                empty => {
                    *empty = Some(out);
                    true
                }
            };
            if changed {
                work.insert(position[*next]);
            }
        }
    }

    c.report = true;
    for b in &order {
        let Some(mut state) = states[*b].clone() else { continue };
        let block = &body.blocks[*b];
        let live_out = live_out(body, *b, &live_in, &c.borrowed);
        // The live locals after each statement, from the last one back
        let mut after = vec![(Vec::new(), Vec::new()); block.stmts.len()];
        let mut live = live_out;
        for (i, s) in block.stmts.iter().enumerate().rev() {
            let (mut ends, mut starts) = (Vec::new(), Vec::new());
            if let Some(d) = defines(&s.kind)
                && live.has(d)
            {
                starts.push(d);
                live.set(d, false);
            }
            uses(&s.kind, &c.drops, |l| {
                if !live.has(l) {
                    ends.push(l);
                    live.set(l, true);
                }
            });
            after[i] = (ends, starts);
        }
        c.live = live;
        for (i, s) in block.stmts.iter().enumerate() {
            c.at = (*b, i);
            for l in &after[i].0 {
                c.live.set(*l, false);
            }
            for l in &after[i].1 {
                c.live.set(*l, true);
            }
            c.step(&mut state, s);
        }
        if block.returns {
            c.finish(&state);
        }
    }
    for p in &body.parallel {
        c.parallel(p);
    }
    c.summary
}

fn reverse_postorder(body: &Body) -> Vec<BlockId> {
    let mut seen = vec![false; body.blocks.len()];
    let mut order = Vec::new();
    let mut stack = vec![(0, 0)];
    seen[0] = true;
    while let Some((b, i)) = stack.pop() {
        match body.blocks[b].next.get(i) {
            Some(n) => {
                stack.push((b, i + 1));
                if !seen[*n] {
                    seen[*n] = true;
                    stack.push((*n, 0));
                }
            }
            None => order.push(b),
        }
    }
    order.reverse();
    order
}

fn live_out(body: &Body, b: BlockId, live_in: &[Bits], borrowed: &[Local]) -> Bits {
    let mut live = Bits::new(body.locals.len());
    for n in &body.blocks[b].next {
        live.add(&live_in[*n]);
    }
    if body.blocks[b].returns {
        live.set(RETURN, true);
        borrowed.iter().for_each(|l| live.set(*l, true));
    }
    live
}

fn liveness(body: &Body, order: &[BlockId], drops: &[bool], borrowed: &[Local]) -> Vec<Bits> {
    let mut live_in = vec![Bits::new(body.locals.len()); body.blocks.len()];
    let mut before: Vec<Vec<usize>> = vec![Vec::new(); body.blocks.len()];
    for (i, b) in order.iter().enumerate() {
        body.blocks[*b].next.iter().for_each(|n| before[*n].push(i));
    }
    let mut work: BTreeSet<usize> = (0..order.len()).collect();
    while let Some(i) = work.pop_last() {
        let b = order[i];
        let mut live = live_out(body, b, &live_in, borrowed);
        for s in body.blocks[b].stmts.iter().rev() {
            if let Some(d) = defines(&s.kind) {
                live.set(d, false);
            }
            uses(&s.kind, drops, |l| live.set(l, true));
        }
        if live_in[b].add(&live) {
            work.extend(&before[b]);
        }
    }
    live_in
}

fn step_key(p: &Place) -> (Local, Vec<Proj>) {
    (p.local, p.proj.clone())
}

impl Checker<'_, '_> {
    fn entry(&mut self) -> State {
        let mut s = State::default();
        for (l, d) in self.body.locals.iter().enumerate() {
            let l = l as Local;
            if let LocalKind::Borrowed(i) | LocalKind::Moved(i) = d.kind
                && (self.can_view[l as usize] || self.can_allocate[l as usize])
            {
                s.add(l, [Origin::Content(i)]);
            }
            if d.out {
                s.gone.insert((l, Vec::new()), Gone { span: d.span, unset: true });
            }
        }
        s
    }

    fn decl(&self, l: Local) -> &LocalDecl {
        &self.body.locals[l as usize]
    }

    /// The origins that a value stored in `l` can really have.
    fn keep(&self, l: Local, from: impl IntoIterator<Item = Origin>) -> BTreeSet<Origin> {
        let (view, allocate) = (self.can_view[l as usize], self.can_allocate[l as usize]);
        from.into_iter()
            .filter(|o| match o {
                o if self.is_region(*o) => allocate,
                // A copy of text, for example, has nothing to do with it any more.
                Origin::Content(i) if self.owns[l as usize] && self.looks.contains(i) => false,
                // A parameter's contents can be both.
                Origin::Content(_) => view || allocate,
                _ => view,
            })
            .collect()
    }

    /// Whether an origin stands for a view of someone's data. The contents
    /// of a parameter only do if its type can hold views.
    fn is_view(&self, o: Origin) -> bool {
        match o {
            Origin::Content(i) => self.body.locals.iter().enumerate().any(|(l, d)| {
                matches!(d.kind, LocalKind::Borrowed(j) | LocalKind::Moved(j) if i == j) && self.can_view[l]
            }),
            o => !self.is_region(o),
        }
    }

    fn step(&mut self, s: &mut State, stmt: &Stmt) {
        let span = stmt.span;
        match &stmt.kind {
            StmtKind::Assign(to, rv) => {
                let mut origins = BTreeSet::new();
                match rv {
                    Rvalue::Make { from, region, .. } => {
                        for o in from {
                            match o {
                                Operand::Const => {}
                                Operand::Copy(p) => {
                                    self.access(s, p, Access::Read, span, None);
                                    if !p.proj.contains(&Proj::Deref(Pointer::Raw)) {
                                        origins.extend(s.of(p.local));
                                    }
                                }
                                Operand::Move(p) => {
                                    self.access(s, p, Access::Move, span, None);
                                    origins.extend(s.of(p.local));
                                    s.gone.insert(step_key(p), Gone { span, unset: false });
                                    if p.proj.is_empty() {
                                        s.holds.remove(&p.local);
                                    }
                                }
                            }
                        }
                        if let Some(r) = region {
                            // New memory. Only `^x` also keeps what `x` had.
                            let ty = self.decl(to.local).ty;
                            if !matches!(self.cx.i.kind(ty), TyKind::RegionPtr(_)) {
                                origins.retain(|o| !self.is_region(*o));
                                if !self.can_view[to.local as usize] {
                                    origins.clear();
                                }
                            }
                            origins.insert(*r);
                        }
                    }
                    Rvalue::Borrow { place, edit, loan, .. } => {
                        let kind = if *edit { Access::Edit } else { Access::View };
                        self.access(s, place, kind, span, Some(to.local));
                        if let Some(l) = loan {
                            origins.insert(Origin::Loan(*l));
                            origins.extend(s.of(place.local));
                            let d = self.decl(place.local);
                            if let LocalKind::Borrowed(i) = d.kind
                                && d.view.is_none()
                                && !place.through_pointer()
                            {
                                origins.insert(Origin::Storage(i));
                            }
                        }
                    }
                    Rvalue::Call { args, summary, region, copies, .. } => {
                        for a in args {
                            self.access(s, &Place::of(a.local), Access::Read, span, None);
                        }
                        for (o, to) in &summary.flows {
                            if *to >= summary.params {
                                continue; // a captured variable, see `Flow`
                            }
                            let Some(a) = args.get(*to as usize) else { continue };
                            let from = self.translate(s, *o, args, summary, *region, false);
                            self.flow(s, a.local, a.target, from, span);
                        }
                        for o in &summary.from {
                            origins.extend(self.translate(s, *o, args, summary, *region, *copies));
                        }
                    }
                }
                self.assign(s, to, origins, span);
            }
            StmtKind::Read(p) => self.access(s, p, Access::Read, span, None),
            StmtKind::Flow { from, origins, to } => {
                let mut all: BTreeSet<Origin> = origins.iter().copied().collect();
                from.iter().for_each(|l| all.extend(s.of(*l)));
                self.flow(s, *to, Some(*to), all, span);
            }
            StmtKind::MustOwn(l, message) => self.must_own(s, *l, message, span),
            StmtKind::Send(l) => {
                if self.report
                    && let Some(Origin::Region(r)) = s.of(*l).find(|o| matches!(o, Origin::Region(_)))
                {
                    let message = format!("this value lives in region `{}`, so it can't move to another task", self.cx.regions[r as usize]);
                    self.cx.error(span, message, Some("write `copy x at heap` to take a copy"), Vec::new());
                }
            }
            StmtKind::Dead(l) => {
                self.access(s, &Place::of(*l), Access::End, span, None);
                s.holds.remove(l);
                s.gone.retain(|(g, _), _| g != l);
                // Views of it were reported above; there are none left.
                if let Some(loans) = self.loans.get(l) {
                    let ended = |o: &Origin| {
                        matches!(o, Origin::Loan(n) if loans.contains(n) && !self.body.loans[*n as usize].place.through_pointer())
                    };
                    for held in s.holds.values_mut() {
                        if held.iter().any(ended) {
                            Rc::make_mut(held).retain(|o| !ended(o));
                        }
                    }
                }
            }
            StmtKind::RegionEnd(r) => self.region_end(s, *r, span),
            StmtKind::Run(_) => {}
        }
    }

    fn assign(&mut self, s: &mut State, to: &Place, origins: BTreeSet<Origin>, span: Span) {
        if to.proj.is_empty() {
            let origins = self.keep(to.local, origins);
            // A view of a container was checked when the container was filled.
            let whole = self.decl(to.local).view.is_none();
            if self.report && whole && origins.iter().any(|o| !self.is_region(*o)) {
                self.contains_view(to.local, &origins, span);
            }
            s.gone.retain(|(l, _), _| *l != to.local);
            // The old value goes away, and views of it with it.
            let old = s.holds.insert(to.local, Rc::new(origins));
            self.access(s, to, Access::Write, span, None);
            if s.holds[&to.local].is_empty() {
                s.holds.remove(&to.local);
            }
            // The caller sees what ends up in its variable.
            if let LocalKind::Borrowed(i) = self.decl(to.local).kind {
                let new: Vec<Origin> = s.of(to.local).collect();
                self.leaves(s, i, &new);
                if let Some(old) = old {
                    s.add(to.local, old.iter().copied());
                }
            }
            return;
        }
        if let Some((_, g)) = s.gone.iter().find(|((l, p), _)| *l == to.local && to.proj.starts_with(p) && p.len() < to.proj.len())
            && self.report
        {
            let whole = self.body.describe(&Place::of(to.local));
            let notes = vec![(g.span, "moved here".to_string())];
            self.cx.error(span, format!("{whole} was moved, so its parts can't be set one by one"), Some("give the whole variable a new value"), notes);
        }
        s.gone.retain(|(l, p), _| *l != to.local || !p.starts_with(&to.proj));
        self.access(s, to, Access::Write, span, None);
        let origins = origins.into_iter().collect();
        self.flow(s, to.local, Some(to.local), origins, span);
    }

    /// What an origin inside the callee means here.
    fn translate(
        &self,
        s: &State,
        o: Origin,
        args: &[CallArg],
        summary: &Summary,
        region: Origin,
        copies: bool,
    ) -> BTreeSet<Origin> {
        let find = |i: u32| {
            let i = i as usize;
            if i < summary.params as usize { args.get(i) } else { args.last() }
        };
        match o {
            Origin::Ambient => [region].into(),
            Origin::Storage(i) if copies => {
                self.translate(s, Origin::Content(i), args, summary, region, copies)
            }
            Origin::Storage(i) => find(i).map(|a| s.of(a.local).collect()).unwrap_or_default(),
            Origin::Content(i) => {
                let Some(a) = find(i) else { return BTreeSet::new() };
                let own = a.loan.map(Origin::Loan);
                let mut found: BTreeSet<Origin> = s.of(a.local).filter(|o| Some(*o) != own).collect();
                if own.is_some()
                    && let Some(l) = a.loan
                    && let LocalKind::Borrowed(i) = self.decl(self.body.loans[l as usize].place.local).kind
                {
                    found.remove(&Origin::Storage(i));
                }
                found
            }
            Origin::Loan(_) => BTreeSet::new(),
            region => [region].into(),
        }
    }

    /// Whether an origin says where memory comes from, not what is viewed.
    fn is_region(&self, o: Origin) -> bool {
        o.is_region() || matches!(o, Origin::Loan(l) if self.body.loans[l as usize].region)
    }

    /// `origins` may now be reached from `to`, or from what `to` views.
    fn flow(&mut self, s: &mut State, to: Local, target: Option<Local>, origins: BTreeSet<Origin>, span: Span) {
        if origins.is_empty() {
            return;
        }
        let kept: BTreeSet<Origin> = if self.decl(to).view.is_some() {
            let ty = self.decl(to).ty;
            let (view, allocate) = (self.cx.can_view(ty) || self.cx.mentions_view(ty), self.cx.can_allocate(ty));
            origins.into_iter().filter(|o| if self.is_region(*o) { allocate } else { view || allocate && matches!(o, Origin::Content(_)) }).collect()
        } else {
            origins
        };
        if self.report {
            self.contains_view(to, &kept, span);
        }
        let mut kept = kept;
        if self.region_mismatch(s, to, &kept, span) {
            kept.retain(|o| !o.is_region()); // one error is enough
        }
        let mut seen = BTreeSet::new();
        let mut queue = vec![to];
        queue.extend(target);
        while let Some(l) = queue.pop() {
            if !seen.insert(l) {
                continue;
            }
            let reached: Vec<Origin> = s.of(l).collect();
            let decl = self.decl(l).clone();
            let all: Vec<Origin> = kept.iter().copied().collect();
            // A view leads to its data, a closure to what it captured.
            let leads = decl.view.is_some() || matches!(self.cx.i.kind(decl.ty), TyKind::Fn(..));
            for o in &reached {
                match o {
                    Origin::Loan(n) if decl.view.is_some() || self.can_view[l as usize] => {
                        queue.push(self.body.loans[*n as usize].place.local);
                    }
                    Origin::Storage(i) | Origin::Content(i) if leads => self.leaves(s, *i, &all),
                    _ => {}
                }
            }
            if let LocalKind::Borrowed(i) = decl.kind {
                self.leaves(s, i, &all);
            }
            let kept = self.keep(l, kept.iter().copied());
            if !kept.is_empty() {
                s.add(l, kept);
            }
        }
    }

    /// The caller can find `origins` in its argument `i` afterwards.
    fn leaves(&mut self, s: &mut State, i: u32, origins: &[Origin]) {
        for o in origins {
            match o {
                Origin::Loan(_) => {}
                Origin::Storage(j) | Origin::Content(j) if *j == i => {}
                o => {
                    self.summary.flows.insert((*o, i));
                }
            }
        }
        // Views of local data would dangle: the parameter lives on.
        let param = self.borrowed.iter().copied().find(|l| self.decl(*l).kind == LocalKind::Borrowed(i));
        if let Some(l) = param {
            let kept = self.keep(l, origins.iter().copied());
            if !kept.is_empty() {
                s.add(l, kept);
            }
        }
    }

    fn finish(&mut self, s: &State) {
        for o in s.of(RETURN) {
            if !matches!(o, Origin::Loan(_) | Origin::Region(_)) {
                self.summary.from.insert(o);
            }
        }
        if self.body.closure {
            let regions: Vec<Origin> = s.of(RETURN).filter(|o| matches!(o, Origin::Region(_))).collect();
            self.summary.from.extend(regions);
        }
        for l in self.borrowed.clone() {
            if self.decl(l).out
                && let Some(g) = s.gone.get(&(l, Vec::new()))
            {
                let name = self.decl(l).name.clone().unwrap_or_default();
                self.cx.error(g.span, format!("`{name}` is an `out` parameter, but not every path gives it a value"), None, Vec::new());
            }
        }
    }

    // ---- Checks -----------------------------------------------------------

    fn access(&mut self, s: &State, p: &Place, kind: Access, span: Span, holder: Option<Local>) {
        if !self.report {
            return;
        }
        if !matches!(kind, Access::End | Access::Write) || kind == Access::Write && p.through_pointer() {
            let gone = s.gone.iter().find(|((l, path), _)| {
                *l == p.local && (p.proj.starts_with(path) || path.starts_with(&p.proj))
            });
            if let Some(((l, path), g)) = gone {
                return self.use_after_move(&Place { local: *l, proj: path.clone() }, g.clone(), span);
            }
        }
        if !self.loans.contains_key(&p.local) {
            return;
        }
        for (l, held) in &s.holds {
            if Some(*l) == holder || !self.live.has(*l) {
                continue;
            }
            let conflict = held.iter().find_map(|o| match o {
                Origin::Loan(n) if self.conflicts(p, kind, *n) => Some(*n),
                _ => None,
            });
            if let Some(loan) = conflict {
                return self.conflict(p, kind, loan, *l, span);
            }
        }
    }

    fn conflicts(&self, p: &Place, kind: Access, loan: LoanId) -> bool {
        let loan = &self.body.loans[loan as usize];
        let changes = loan.edit || !matches!(kind, Access::Read | Access::View);
        if !changes || !loan.place.overlaps(p) {
            return false;
        }
        // A write to a pointer doesn't touch what it points to.
        let shallow = matches!(kind, Access::Write | Access::End | Access::Move);
        let rest = loan.place.proj.get(p.proj.len()..).unwrap_or_default();
        !shallow || !rest.iter().any(|s| matches!(s, Proj::Deref(Pointer::View | Pointer::Raw)))
    }

    fn use_after_move(&mut self, moved: &Place, g: Gone, span: Span) {
        let name = self.body.describe(moved);
        if g.unset {
            return self.cx.error(span, format!("{name} has no value yet"), Some("an `out` parameter must be set first"), Vec::new());
        }
        if g.span == span {
            let message = format!("{name} is moved again in the next round of the loop");
            return self.cx.error(span, message, Some("write `copy`, or give it a new value in each round"), Vec::new());
        }
        let message = format!("{name} was moved and can't be used any more");
        self.cx.error(span, message, Some("write `copy` where it is moved to keep it"), vec![(g.span, "moved here".into())]);
    }

    fn conflict(&mut self, p: &Place, kind: Access, loan: LoanId, holder: Local, span: Span) {
        let l = self.body.loans[loan as usize].clone();
        let name = self.body.describe(p);
        let viewed = self.body.describe(&l.place);
        let mut notes = Vec::new();
        if kind == Access::End {
            let returned = self.is_returned(holder);
            let (message, help) = if returned {
                (format!("this returns a view of {viewed}, which ends with the function"), "return a value of its own, for example with `copy`")
            } else if self.decl(holder).kind == LocalKind::Tasks {
                (format!("a task may still use {viewed} after it ends here"), "`move` it into the task, or declare it before the `scope`")
            } else {
                (format!("{viewed} ends while a view of it is still in use"), "declare it further out, or `copy` the part you need")
            };
            if let Some(at) = self.next_use(holder)
                && !returned
                && at != l.span
            {
                notes.push((at, "the view is used here".into()));
            }
            return self.cx.error(l.span, message, Some(help), notes);
        }
        if l.span != span {
            notes.push((l.span, if l.edit { "it can change from here on".into() } else { "the view starts here".to_string() }));
        }
        let tasks = self.decl(holder).kind == LocalKind::Tasks || &**self.decl(holder).name.as_ref().unwrap_or(&"".into()) == "<tasks>";
        if tasks {
            let message = if l.span == span {
                format!("{name} is changed by several tasks at once")
            } else {
                format!("{name} is in use by a task until the `scope` ends")
            };
            return self.cx.error(span, message, Some("share it through a `Mutex` or a `Channel`"), notes);
        }
        if let Some(at) = self.next_use(holder)
            && at != span
            && at != l.span
            // Later in the source, or else it is confusing
            && at.start > span.start
        {
            notes.push((at, "the view is used here".into()));
        }
        let message = match kind {
            Access::Move => format!("{name} is moved while a view of {viewed} is still in use"),
            Access::Write => format!("{name} is changed while a view of {viewed} is still in use"),
            Access::Edit if l.edit => format!("{name} would be changed through two paths at once"),
            Access::Edit => format!("{name} is changed while a view of {viewed} is still in use"),
            _ => format!("{name} is read while something else may change it"),
        };
        let help = match kind {
            Access::Edit if l.edit => "use one after the other, or a method that does both, such as `swap`",
            _ if l.edit => "finish the change first",
            _ => "use the view before this, or `copy` what you still need",
        };
        self.cx.error(span, message, Some(help), notes);
    }

    /// Whether the value is on its way out of the function.
    fn is_returned(&self, mut holder: Local) -> bool {
        for _ in 0..20 {
            if holder == RETURN {
                return true;
            }
            let next = self.body.blocks.iter().flat_map(|b| &b.stmts).find_map(|s| match &s.kind {
                StmtKind::Assign(to, Rvalue::Make { from, .. }) if to.proj.is_empty() && to.local != holder && self.can_view[to.local as usize] =>
                {
                    from.iter().filter_map(Operand::place).any(|p| p.local == holder).then_some(to.local)
                }
                _ => None,
            });
            match next {
                Some(n) if self.decl(n).name.is_none() => holder = n,
                _ => return false,
            }
        }
        false
    }

    /// Where a local is used next, after the current statement.
    fn next_use(&self, l: Local) -> Option<Span> {
        let mut queue = VecDeque::from([(self.at.0, self.at.1 + 1)]);
        let mut seen = HashSet::new();
        while let Some((b, from)) = queue.pop_front() {
            let mut dead = false;
            for s in self.body.blocks[b].stmts.iter().skip(from) {
                let mut found = false;
                uses(&s.kind, &self.drops, |u| found |= u == l);
                if found {
                    return Some(s.span);
                }
                if defines(&s.kind) == Some(l) {
                    dead = true;
                    break;
                }
            }
            if !dead {
                for n in &self.body.blocks[b].next {
                    if seen.insert(*n) {
                        queue.push_back((*n, 0));
                    }
                }
            }
        }
        None
    }

    /// Heap containers can't keep views: the checker would lose sight of
    /// them (rule V1).
    fn contains_view(&mut self, to: Local, origins: &BTreeSet<Origin>, span: Span) {
        let ty = self.decl(to).ty;
        let outside = origins.iter().any(|o| self.is_view(*o));
        if !outside || !self.cx.mentions_view(ty) || self.cx.can_view(ty) {
            return;
        }
        let shown = self.cx.i.show(ty);
        self.cx.error(
            span,
            format!("a `{shown}` can't keep views of other data"),
            Some("store values that own their data, such as `String`"),
            Vec::new(),
        );
    }

    /// A container frees its contents, so both must be in the same region.
    fn region_mismatch(&mut self, s: &State, to: Local, origins: &BTreeSet<Origin>, span: Span) -> bool {
        let ty = self.decl(to).ty;
        if !self.cx.can_allocate(ty) || self.decl(to).kind == LocalKind::Tasks {
            return false;
        }
        let named = |o: &Origin| matches!(o, Origin::Region(_));
        let here: BTreeSet<Origin> = s.of(to).filter(|o| o.is_region()).collect();
        let captured = s.of(to).any(|o| matches!(o, Origin::Content(i) if i >= self.body.params));
        if captured {
            return false; // compared where the closure is made
        }
        let new: Vec<Origin> = origins.iter().copied().filter(|o| o.is_region()).collect();
        let bad = new.iter().find(|o| (named(o) || here.iter().any(named)) && !here.contains(o));
        let Some(bad) = bad else { return false };
        if !self.report {
            return true;
        }
        let (message, help) = match bad {
            Origin::Region(r) => (
                format!("this value lives in region `{}`, but the place that takes it over doesn't", self.cx.regions[*r as usize]),
                "write `copy x at heap`, or create it with `at heap`",
            ),
            _ => ("this value lives outside the region that takes it over".to_string(), "`copy` it, so that the region owns it"),
        };
        self.cx.error(span, message, Some(help), Vec::new());
        true
    }

    fn region_end(&mut self, s: &State, r: u32, span: Span) {
        if !self.report {
            return;
        }
        let held = s.holds.iter().find(|(l, o)| self.live.has(**l) && o.contains(&Origin::Region(r)));
        let Some((l, _)) = held else { return };
        let region = self.cx.regions[r as usize].clone();
        let d = self.decl(*l);
        let notes = vec![(span, format!("region `{region}` ends here"))];
        let (at, message) = match &d.name {
            Some(n) => (d.span, format!("`{n}` still holds data from region `{region}` after the region ends")),
            None => (d.span, format!("this value lives in region `{region}`, so it can't leave the region")),
        };
        self.cx.error(at, message, Some("write `at heap` where it is created, or `copy x at heap`"), notes);
    }

    fn must_own(&mut self, s: &State, l: Local, message: &'static str, span: Span) {
        if !self.report {
            return;
        }
        let notes = s.of(l).find_map(|o| match o {
            Origin::Loan(n) => {
                let loan = &self.body.loans[n as usize];
                Some(vec![(loan.span, format!("it uses {}", self.body.describe(&loan.place)))])
            }
            Origin::Storage(_) | Origin::Content(_) if self.is_view(o) => Some(Vec::new()),
            _ => None,
        });
        if let Some(notes) = notes {
            self.cx.error(span, message, None, notes);
        }
    }

    /// Each round of a `par for` may change only its own part of outer data.
    fn parallel(&mut self, p: &Parallel) {
        let mut accesses: Vec<(Place, bool, Span)> = Vec::new();
        for b in p.blocks.clone() {
            for s in &self.body.blocks[b].stmts {
                let mut add = |q: &Place, edit: bool| {
                    if q.local < p.first_inner && q.local != RETURN {
                        accesses.push((q.clone(), edit, s.span));
                    }
                };
                match &s.kind {
                    StmtKind::Assign(to, rv) => {
                        add(to, true);
                        match rv {
                            Rvalue::Make { from, .. } => from.iter().for_each(|o| {
                                if let Some(q) = o.place() {
                                    add(q, matches!(o, Operand::Move(_)));
                                }
                            }),
                            Rvalue::Borrow { place, edit, .. } => add(place, *edit),
                            Rvalue::Call { .. } => {}
                        }
                    }
                    StmtKind::Read(q) => add(q, false),
                    _ => {}
                }
            }
        }
        let own_part = |q: &Place| q.proj.iter().any(|s| matches!(s, Proj::Index(Key::Var(v)) if p.index.contains(v)));
        let (changes, reads): (Vec<_>, Vec<_>) = accesses.iter().partition(|a| a.1);
        for (q, edit, span) in changes.into_iter().chain(reads) {
            if own_part(q) {
                continue;
            }
            let shared = *edit || accesses.iter().any(|(r, changed, _)| *changed && r.overlaps(q));
            if shared {
                let name = self.body.describe(q);
                let message = if *edit {
                    format!("several rounds of this `par for` may change {name} at once")
                } else {
                    format!("{name} is read here while other rounds of this `par for` may change it")
                };
                let help = "use only the element at the loop variable, as in `xs[i]`, or a `Mutex`";
                self.cx.error(*span, message, Some(help), Vec::new());
            }
        }
    }
}

/// All threads look at the same `const` and `static`.
fn check_shared(cx: &mut Cx, decl: &ConstDecl, ty: Ty, body: &Body) {
    let (name, span) = (&decl.name.text, decl.name.span);
    if let Some(t) = cx.stays_here(ty, Rule::Shares, &mut Vec::new()) {
        let shown = cx.i.show(t);
        let message = format!("`{name}` contains a `{shown}`, which belongs to one thread, but all threads share `{name}`");
        cx.error(span, message, Some("keep it in a variable, and pass it to where it is used"), Vec::new());
    }
    if cx.stays_here(ty, Rule::HasFunction, &mut Vec::new()).is_some() && may_change(cx, body) {
        let message = format!("a function in `{name}` may change what it has captured, but all threads share `{name}`");
        cx.error(span, message, Some("write the function in place, without variables from around it"), Vec::new());
    }
}

/// Whether a function that comes from this code may have captured something
fn may_change(cx: &mut Cx, body: &Body) -> bool {
    body.blocks.iter().flat_map(|b| &b.stmts).any(|s| match &s.kind {
        StmtKind::Assign(_, Rvalue::Make { op: Op::Closure(code), .. }) => !code.captures.is_empty(),
        StmtKind::Assign(_, Rvalue::Call { info, .. }) => {
            let user = !matches!(info.callee, Callee::Fn(f) if cx.i.p.func(f).decl.body.is_none());
            user && cx.stays_here(info.result, Rule::HasFunction, &mut Vec::new()).is_some()
        }
        _ => false,
    })
}
