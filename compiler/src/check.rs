//! The type checker: bidirectional inference inside each body.
//!
//! Ownership, view liveness, regions, effects and range proofs are checked
//! later, on MIR (spec 04 §9).

use std::rc::Rc;

use crate::ast::*;
use crate::exhaust::{self, Pat};
use crate::facts::*;
use crate::infer::*;
use crate::program::*;
use crate::types::*;

/// A variable and its inferred type, for tools and tests.
#[derive(Clone, Debug)]
pub struct LocalInfo {
    pub module: ModId,
    pub name: String,
    pub span: Span,
    pub ty: String,
}

/// Checks the given modules. Problems are added to `program.errors`.
pub fn check(p: &mut Program, modules: &[ModId]) -> Vec<LocalInfo> {
    let mut locals = Vec::new();
    crate::items::check_items(p, modules);
    for f in 0..p.fns.len() as u32 {
        let info = p.func(FnId(f));
        if modules.contains(&info.env.module) && info.inferred == Inferred::Todo {
            check_fn(p, FnId(f), &mut locals);
        }
    }
    for t in 0..p.adts.len() as u32 {
        let info = p.adt(TypeId(t));
        let (decl, env) = (info.decl.clone(), info.env.clone());
        let (TypeDef::Record(fields), true) = (&decl.def, modules.contains(&env.module)) else { continue };
        let Shape::Record(types) = p.shape(TypeId(t)) else { continue };
        for (field, info) in fields.iter().zip(types.iter()) {
            if let Some(default) = &field.default {
                let errors_before = p.errors.len();
                let mut c = Checker::new(p, env.clone(), &mut locals, errors_before);
                c.check_to(default, info.ty, false);
                c.finish();
            }
        }
    }
    for c in 0..p.consts.len() as u32 {
        if modules.contains(&p.consts[c as usize].env.module) {
            check_const(p, ConstId(c), &mut locals);
        }
    }
    crate::items::check_arguments(p, modules);
    locals.sort_by_key(|l| (l.module, l.span.start));
    locals.dedup_by_key(|l| (l.module, l.span));
    locals
}

/// Checks one function and returns its result and error types.
fn check_fn(p: &mut Program, f: FnId, locals: &mut Vec<LocalInfo>) -> (Ty, Ty) {
    let info = p.func(f);
    let (sig, decl, env) = (info.sig.clone(), info.decl.clone(), info.env.clone());
    match info.inferred {
        Inferred::Done(ret, errors) => return (ret, errors),
        Inferred::Busy => {
            let help = "write the result type, as in `f(n: i64): i64`, and the error type if it can fail";
            let message = format!("`{}` calls itself, so its type can't be inferred", sig.name);
            p.error(env.module, decl.name.span, message, Some(help.into()));
            return (Ty::ERROR, Ty::NEVER);
        }
        Inferred::Todo => {}
    }
    p.fns[f.0 as usize].inferred = Inferred::Busy;
    let errors_before = p.errors.len();
    let mut c = Checker::new(p, env.clone(), locals, errors_before);
    let result = c.function(&sig, &decl);
    p.fns[f.0 as usize].inferred = Inferred::Done(result.0, result.1);
    result
}

fn check_const(p: &mut Program, id: ConstId, locals: &mut Vec<LocalInfo>) -> Ty {
    let info = &p.consts[id.0 as usize];
    let (decl, env, known) = (info.decl.clone(), info.env.clone(), info.ty);
    if info.busy {
        let message = format!("the value of `{}` depends on itself", decl.name.text);
        p.error(env.module, decl.name.span, message, None);
        return Ty::ERROR;
    }
    let Some(value) = &decl.value else {
        return known.unwrap_or(Ty::ERROR);
    };
    p.consts[id.0 as usize].busy = true;
    let errors_before = p.errors.len();
    let mut c = Checker::new(p, env, locals, errors_before);
    let ty = match known {
        Some(t) => {
            c.check_to(value, t, false);
            t
        }
        None => {
            let t = c.check(value, Want::Any);
            c.handled(t, value.span);
            t
        }
    };
    c.finish();
    let ty = c.i.full(ty);
    p.consts[id.0 as usize].busy = false;
    p.consts[id.0 as usize].ty = Some(ty);
    ty
}

/// What the surroundings of an expression ask for.
#[derive(Clone, Copy, Debug)]
enum Want {
    Any,
    /// The value is dropped.
    Discard,
    /// Preferably this type; the caller still converts and checks.
    Type(Ty),
}

struct Local {
    name: Rc<str>,
    ty: Ty,
    mutable: bool,
    /// How to make it mutable
    fix: &'static str,
}

struct Loop {
    label: Option<Rc<str>>,
    /// Only `repeat` can return a value.
    repeat: bool,
    broken: bool,
    value: Join,
}

enum Errors {
    /// `never` when nothing may fail
    Declared(Ty),
    Collected(Vec<Ty>),
}

/// A function, closure or task: what `return`, `try` and `break` refer to.
struct Frame {
    /// None while it is being inferred
    ret: Option<Ty>,
    returned: Join,
    errors: Errors,
    loops: Vec<Loop>,
    trust: bool,
    subscript: bool,
}

/// Combines the types of several branches.
#[derive(Clone, Copy, Default)]
struct Join(Option<Ty>);

/// What an expression in assignment or `edit` position refers to.
enum Place {
    Temporary,
    Mutable,
    /// With the reason
    Fixed(String, Option<String>),
}

/// A name or path that isn't a plain value.
enum Res {
    Space(Def),
    Type(Ty),
    /// A generic type without its arguments
    Generic(TypeId),
    Fn(FnId, Map, Vec<Ty>),
    Const(ConstId),
    Value(Ty, Global),
    Variant(Ty, usize),
    /// Already reported
    Error,
}

struct Slot {
    name: Rc<str>,
    label: Option<Rc<str>>,
    ty: Ty,
    convention: Convention,
    optional: bool,
}

struct Literal {
    span: Span,
    value: u128,
    negative: bool,
    ty: Ty,
}

pub struct Checker<'p, 'l> {
    pub i: Infer<'p>,
    scopes: Vec<Vec<Local>>,
    regions: Vec<Rc<str>>,
    frames: Vec<Frame>,
    types: std::collections::HashMap<ExprId, Ty>,
    literals: Vec<Literal>,
    /// Methods of numbers such as `2`, which may turn out to be whole or not
    number_calls: Vec<(ExprId, Name, Ty)>,
    /// Abilities that types must have, checked once everything is inferred
    needs: Vec<(Ty, AbilityId, Vec<Ty>, Span)>,
    found: Vec<(Rc<str>, Span, Ty)>,
    locals: &'l mut Vec<LocalInfo>,
    errors_before: usize,
    /// Names bound so far in the current pattern
    bound: Vec<Rc<str>>,
    /// The way from the matched value to the current part of the pattern
    path: Vec<Proj>,
    in_drop: bool,
    facts: Facts,
}

impl<'p, 'l> Checker<'p, 'l> {
    fn new(p: &'p mut Program, env: Env, locals: &'l mut Vec<LocalInfo>, errors_before: usize) -> Self {
        Checker {
            i: Infer::new(p, env),
            scopes: vec![Vec::new()],
            regions: Vec::new(),
            frames: vec![Frame::new(None, Errors::Declared(Ty::NEVER), false)],
            types: Default::default(),
            literals: Vec::new(),
            number_calls: Vec::new(),
            needs: Vec::new(),
            found: Vec::new(),
            locals,
            errors_before,
            bound: Vec::new(),
            path: Vec::new(),
            in_drop: false,
            facts: Facts::default(),
        }
    }

    // ---- Errors -----------------------------------------------------------

    fn error(&mut self, span: Span, message: impl Into<String>) {
        let module = self.i.env.module;
        self.i.p.error(module, span, message, None);
    }

    fn error_help(&mut self, span: Span, message: impl Into<String>, help: impl Into<String>) {
        let module = self.i.env.module;
        self.i.p.error(module, span, message, Some(help.into()));
    }

    fn frame(&mut self) -> &mut Frame {
        self.frames.last_mut().unwrap()
    }

    // ---- Bodies -----------------------------------------------------------

    fn function(&mut self, sig: &FnSig, decl: &FnDecl) -> (Ty, Ty) {
        let errors = match sig.errors {
            Some(e) => Errors::Declared(e),
            None => Errors::Collected(Vec::new()),
        };
        let mut frame = Frame::new(sig.ret, errors, sig.uses_trust);
        frame.subscript = decl.subscript;
        self.frames.push(frame);

        if let (Some(convention), Some(ty)) = (sig.self_convention, self.i.env.self_ty) {
            let fix = "declare it as `edit self` to change it";
            self.add_local("self".into(), None, ty, convention != Convention::Read || decl.subscript, fix);
        }
        let written = decl.params.iter().filter(|p| p.ty.is_some());
        for (param, p) in written.zip(&sig.params) {
            if let Some(default) = &param.default {
                self.check_to(default, p.ty, true);
            }
            let mutable = p.convention != Convention::Read;
            self.add_local(p.name.clone(), Some(param.name.span), p.ty, mutable, "declare the parameter with `edit` to change it");
        }

        let mut result = sig.ret.unwrap_or(Ty::UNIT);
        match &decl.body {
            None => {}
            Some(Body::Block(b)) if result == Ty::UNIT || decl.subscript => {
                self.block(b, Want::Discard);
            }
            Some(Body::Block(b)) => {
                let t = self.block(b, Want::Type(result));
                self.block_result(b, t, result);
            }
            Some(Body::Expr(e)) => match sig.ret {
                Some(ret) => self.check_to(e, ret, false),
                None => {
                    let t = self.check(e, Want::Any);
                    self.handled(t, e.span);
                    let mut join = self.frame().returned;
                    self.join(&mut join, t, e.span, Want::Any);
                    result = join.0.unwrap_or(Ty::NEVER);
                }
            },
        }
        self.finish();
        let errors = match self.frames.pop().unwrap().errors {
            Errors::Declared(e) => e,
            Errors::Collected(list) => {
                let list: Vec<Ty> = list.into_iter().map(|t| self.i.full(t)).collect();
                self.i.p.types.error_set(list)
            }
        };
        (self.i.full(result), errors)
    }

    /// Converts the value of a function body, with a clearer message when
    /// there is no value at all.
    fn block_result(&mut self, b: &Block, t: Ty, expected: Ty) {
        let tail = matches!(b.stmts.last(), Some(Stmt::Expr(e)) if !matches!(e.kind, ExprKind::Assign { .. }));
        let span = match b.stmts.last() {
            Some(Stmt::Expr(e)) if tail => e.span,
            _ => Span { start: b.span.end - 1, end: b.span.end },
        };
        if !tail && self.i.shallow(t) != Ty::NEVER && self.i.shallow(expected) != Ty::UNIT {
            let expected = self.i.show(expected);
            self.error_help(
                span,
                format!("this body must end with a value of type `{expected}`"),
                "the last expression of a block is its value",
            );
            return;
        }
        self.convert(span, t, expected, false);
    }

    /// Fills in defaults and checks everything that had to wait for them.
    fn finish(&mut self) {
        for v in 0..self.i.vars.len() {
            let var = self.i.vars[v];
            if var.to.is_none() {
                match var.kind {
                    VarKind::Int => self.i.bind(v as u32, Ty::I64),
                    VarKind::Float => self.i.bind(v as u32, Ty::F64),
                    VarKind::General => {}
                }
            }
        }
        for (id, name, ty) in std::mem::take(&mut self.number_calls) {
            self.choose_again(id, &name, ty);
        }
        for (ty, ability, args, span) in std::mem::take(&mut self.needs) {
            if !self.i.implements(ty, ability, &args) {
                self.lacks_ability(ty, ability, span);
            }
        }
        for l in std::mem::take(&mut self.literals) {
            let (lo, hi) = match self.i.shape_of(l.ty) {
                TyKind::Int(i) if !i.signed && i.bits == 128 && !l.negative => continue,
                TyKind::Int(i) => (i.min(), i.max()),
                TyKind::Refined(_, lo, hi) => (lo, hi),
                _ => continue,
            };
            let value = i128::try_from(l.value).ok().map(|v| if l.negative { -v } else { v });
            if !value.is_some_and(|v| lo <= v && v <= hi) {
                let sign = if l.negative { "-" } else { "" };
                let ty = self.i.show(l.ty);
                self.error(l.span, format!("`{sign}{}` doesn't fit in `{ty}`, which holds {lo}..={hi}", l.value));
            }
        }
        if self.i.p.errors.len() == self.errors_before {
            for v in 0..self.i.vars.len() {
                let var = self.i.vars[v];
                if var.to.is_none() && var.span != Span::default() {
                    self.error_help(
                        var.span,
                        "the type of this can't be inferred",
                        "write the type, as in `Vec[u8].new()` or `let x: T = ...`",
                    );
                    break;
                }
            }
        }
        self.store_facts();
        for (name, span, ty) in std::mem::take(&mut self.found) {
            let ty = self.i.show(ty);
            self.locals.push(LocalInfo { module: self.i.env.module, name: name.to_string(), span, ty });
        }
    }

    /// `100.min(x)` was a method of some kind of number when it was checked.
    /// Takes the one that belongs to the type that `x` gave it.
    fn choose_again(&mut self, id: ExprId, name: &Name, ty: Ty) {
        let Some(Callee::Fn(old)) = self.facts.calls.get(&id).map(|c| c.callee) else { return };
        let shown = self.i.show(ty);
        let Some((f, map)) = self.i.function_of(ty, &name.text, true) else {
            // Functions that aren't methods can be called like one.
            if self.i.p.func(old).sig.self_convention.is_some() {
                self.error_help(name.span, format!("`{shown}` has no method `{}`", name.text), "write the number with a point, as in `2.0`");
            }
            return;
        };
        if f == old || self.i.p.func(old).sig.self_convention.is_none() {
            return;
        }
        let sig = self.i.p.func(f).sig.clone();
        let own = sig.self_convention.zip(self.i.p.func(f).env.self_ty);
        let all: Vec<(Convention, Ty)> = own.into_iter().chain(sig.params.iter().map(|p| (p.convention, p.ty))).collect();
        let mut params = Vec::new();
        for (convention, declared) in all {
            let t = self.i.p.types.subst(declared, &map);
            params.push(ParamFact { convention, ty: self.i.full(t), declared });
        }
        let Some(call) = self.facts.calls.get(&id) else { return };
        let before: Vec<Ty> = call.params.iter().map(|p| p.ty).collect();
        let same = before.len() == params.len() && before.iter().zip(&params).all(|(a, b)| self.i.full(*a) == b.ty);
        if !same {
            return self.error_help(name.span, format!("it isn't clear which `{}` this is", name.text), format!("write the type of the number, as in `{shown}(2)`"));
        }
        if let Some(call) = self.facts.calls.get_mut(&id) {
            call.callee = Callee::Fn(f);
            call.params = params;
            call.types = type_args(&map);
        }
    }

    /// Keeps what later passes need, now that every type is known.
    fn store_facts(&mut self) {
        let mut facts = std::mem::take(&mut self.facts);
        // In a fixed order, because this can give numbers to new types.
        let mut types: Vec<(ExprId, Ty)> = std::mem::take(&mut self.types).into_iter().collect();
        types.sort_unstable();
        for (id, ty) in types {
            facts.types.insert(id, self.i.full(ty));
        }
        for call in in_order(&mut facts.calls, |id| *id) {
            for p in &mut call.params {
                p.ty = self.i.full(p.ty);
            }
            call.types = self.known(&call.types);
        }
        for (_, types) in in_order(&mut facts.each, |id| *id) {
            *types = self.known(types);
        }
        for (_, t, _) in in_order(&mut facts.choices, |s| (s.start, s.end)) {
            *t = self.i.full(*t);
        }
        for g in in_order(&mut facts.resolved, |id| *id) {
            match g {
                Global::Const(_, types) | Global::Fn(_, types) => *types = self.known(types),
                Global::AbilityConst(_, _, t) => *t = self.i.full(*t),
                _ => {}
            }
        }
        for b in in_order(&mut facts.bindings, |s| (s.start, s.end)) {
            b.ty = self.i.full(b.ty);
        }
        let all = self.i.p.facts.entry(self.i.env.module).or_default();
        all.types.extend(facts.types);
        all.globals.extend(facts.globals);
        all.statics.extend(facts.statics);
        all.functions.extend(facts.functions);
        all.calls.extend(facts.calls);
        all.bindings.extend(facts.bindings);
        all.each.extend(facts.each);
        all.resolved.extend(facts.resolved);
        all.pats.extend(facts.pats);
        all.choices.extend(facts.choices);
    }

    fn known(&mut self, types: &TypeArgs) -> TypeArgs {
        types.iter().map(|(p, t)| (*p, self.i.full(*t))).collect()
    }

    fn lacks_ability(&mut self, ty: Ty, ability: AbilityId, span: Span) {
        let shown = self.i.show(ty);
        let name = self.i.p.ability(ability).name.clone();
        let help = match self.i.shape_of(ty) {
            TyKind::Param(_) => format!("add the bound: `[{shown}: {name}]`"),
            TyKind::Adt(id, _) if !self.i.p.module(self.i.p.adt(id).env.module).interface => {
                let own = &self.i.p.adt(id).name;
                match &*name {
                    "Display" => format!("write `{own} can Display {{ ... }}`, or print it with `{{x:?}}` if it can Debug"),
                    _ => format!("add `can {name}` to the declaration of `{own}`"),
                }
            }
            _ if &*name == "Display" && self.i.has_ability(ty, "Debug") => "use `{x:?}` to print it for debugging".into(),
            _ => return self.error(span, format!("`{shown}` doesn't have the ability `{name}`")),
        };
        self.error_help(span, format!("`{shown}` doesn't have the ability `{name}`"), help);
    }

    fn need(&mut self, ty: Ty, ability: &str, span: Span) {
        let a = self.i.p.lang_ability(ability);
        self.needs.push((ty, a, Vec::new(), span));
    }

    // ---- Scopes -----------------------------------------------------------

    fn scoped<T>(&mut self, f: impl FnOnce(&mut Self) -> T) -> T {
        self.scopes.push(Vec::new());
        let result = f(self);
        self.scopes.pop();
        result
    }

    fn add_local(&mut self, name: Rc<str>, span: Option<Span>, ty: Ty, mutable: bool, fix: &'static str) {
        if let Some(span) = span {
            self.found.push((name.clone(), span, ty));
        }
        self.scopes.last_mut().unwrap().push(Local { name, ty, mutable, fix });
    }

    fn local(&self, name: &str) -> Option<&Local> {
        self.scopes.iter().rev().find_map(|s| s.iter().rev().find(|l| &*l.name == name))
    }

    // ---- Conversions ------------------------------------------------------

    fn check(&mut self, e: &Expr, want: Want) -> Ty {
        let t = self.expr(e, want);
        self.types.insert(e.id, t);
        t
    }

    /// Checks `e` and converts it to `ty`. `view`: it is only read in place.
    fn check_to(&mut self, e: &Expr, ty: Ty, view: bool) {
        let mut t = self.check(e, Want::Type(ty));
        if let (TyKind::Fallible(of, _), TyKind::Infer(_)) = (self.i.shape_of(t), self.i.shape_of(ty)) {
            self.handled(t, e.span);
            t = of;
        }
        if self.converts_or_reports(e, t, ty, view) {
            return;
        }
        if let ExprKind::Block(b) = &e.kind {
            return self.block_result(b, t, ty);
        }
        self.convert(e.span, t, ty, view);
    }

    /// Handles mismatches that depend on how the expression is written.
    fn converts_or_reports(&mut self, e: &Expr, from: Ty, to: Ty, view: bool) -> bool {
        if self.i.converts(from, to, view) {
            return true;
        }
        if matches!(e.kind, ExprKind::Str(_)) && self.i.is_std(to, "String").is_some() {
            self.error_help(
                e.span,
                "expected an owned `String`, found a string literal, which is a `str`",
                "write `String.from(\"...\")`",
            );
            return true;
        }
        false
    }

    fn convert(&mut self, span: Span, from: Ty, to: Ty, view: bool) {
        if self.i.converts(from, to, view) {
            return;
        }
        let (a, b) = (self.i.show(from), self.i.show(to));
        let message = format!("expected `{b}`, found `{a}`");
        let (from_kind, to_kind) = (self.i.shape_of(from), self.i.shape_of(to));
        if let TyKind::Fallible(_, e) = from_kind {
            let e = self.i.show(e);
            return self.error_help(
                span,
                format!("this can fail with `{e}`, and the error isn't handled"),
                "use `try` to pass the error on, `else` for a fallback, or `catch { ... }`",
            );
        }
        if let Some(inner) = self.i.is_option(to)
            && self.i.converts(from, inner, view)
        {
            return self.error_help(span, message, "wrap the value in `Some(...)`");
        }
        if let Some(inner) = self.i.is_option(from)
            && self.i.converts(inner, to, view)
        {
            return self.error_help(span, message, "the value may be `None`; use `else` or `is Some(x)`");
        }
        if let TyKind::Adt(id, _) = to_kind
            && let Shape::Distinct(base) = self.i.p.shape(id)
            && self.i.converts(from, base, view)
        {
            return self.error_help(span, message, format!("write `{b}(...)`"));
        }
        let numeric = |k: &TyKind| matches!(k, TyKind::Int(_) | TyKind::Float(_));
        if numeric(&from_kind) && numeric(&to_kind) {
            return self.error_help(span, message, format!("convert it with `{b}(...)`, which traps if the value doesn't fit"));
        }
        if to_kind == TyKind::Str && self.i.is_std(from, "Format").is_some() {
            return self.error_help(span, message, "an interpolated string becomes a `String` by itself where one is expected: leave out `String.from(...)`, or write `let s: String = \"...\"`");
        }
        if self.i.is_std(to, "String").is_some() && from_kind == TyKind::Str {
            return self.error_help(span, message, "copy the text with `String.from(...)`");
        }
        if matches!(from_kind, TyKind::RegionPtr(t) if self.i.converts(t, to, view)) {
            return self.error_help(span, message, "a `^` pointer is read-only; use `copy` to get a value of your own");
        }
        self.error(span, message);
    }

    /// Reports an error value that nothing deals with.
    fn handled(&mut self, t: Ty, span: Span) {
        if let TyKind::Fallible(_, e) = self.i.shape_of(t) {
            let e = self.i.show(e);
            self.error_help(
                span,
                format!("this can fail with `{e}`, and the error isn't handled"),
                "use `try` to pass the error on, `else` for a fallback, or `catch { ... }`",
            );
        }
    }

    fn join(&mut self, j: &mut Join, t: Ty, span: Span, want: Want) {
        let t = self.i.shallow(t);
        if t == Ty::NEVER {
            return;
        }
        match want {
            Want::Discard => {
                self.handled(t, span);
                j.0 = Some(Ty::UNIT);
            }
            Want::Type(w) if !matches!(self.i.shape_of(w), TyKind::Infer(_)) => {
                // Errors may still pass through to whoever handles them.
                if let (TyKind::Fallible(..), false) = (self.i.shape_of(t), matches!(self.i.shape_of(w), TyKind::Fallible(..))) {
                    self.handled(t, span);
                } else {
                    self.convert(span, t, w, true);
                }
                j.0 = Some(w);
            }
            _ => match j.0 {
                None => j.0 = Some(t),
                Some(old) if self.i.converts(t, old, true) => {}
                Some(old) if self.i.converts(old, t, true) => j.0 = Some(t),
                Some(old) => {
                    let (a, b) = (self.i.show(old), self.i.show(t));
                    self.error(span, format!("these values must have the same type: `{a}` before, `{b}` here"));
                    j.0 = Some(Ty::ERROR);
                }
            },
        }
    }

    // ---- Statements -------------------------------------------------------

    fn block(&mut self, b: &Block, want: Want) -> Ty {
        self.scoped(|c| {
            let mut diverges = false;
            for (i, stmt) in b.stmts.iter().enumerate() {
                let last = i + 1 == b.stmts.len();
                match stmt {
                    Stmt::Let(l) => diverges |= c.let_stmt(l),
                    Stmt::Const(d) => {
                        let ty = match &d.ty {
                            Some(t) => {
                                let env = c.i.env.clone();
                                c.i.p.resolve_type(&env, t)
                            }
                            None => c.i.fresh(VarKind::General, d.name.span),
                        };
                        if let Some(v) = &d.value {
                            c.check_to(v, ty, false);
                        }
                        c.add_local(d.name.text.clone(), Some(d.name.span), ty, false, "constants never change");
                    }
                    Stmt::Expr(e) if last && !matches!(want, Want::Discard) => {
                        // Bindings made by `is` end with the statement.
                        let t = c.scoped(|c| c.check(e, want));
                        return if diverges { Ty::NEVER } else { t };
                    }
                    Stmt::Expr(e) => {
                        let t = c.scoped(|c| c.check(e, Want::Discard));
                        c.handled(t, e.span);
                        let t = c.i.shallow(t);
                        diverges |= t == Ty::NEVER;
                        if t != Ty::NEVER && t != Ty::ERROR && is_pure(e) {
                            c.error(e.span, "this value isn't used");
                        }
                    }
                }
            }
            if diverges { Ty::NEVER } else { Ty::UNIT }
        })
    }

    /// Returns whether the initializer never finishes.
    fn let_stmt(&mut self, l: &Let) -> bool {
        let written = l.ty.as_ref().map(|t| {
            let env = self.i.env.clone();
            self.i.p.resolve_type(&env, t)
        });
        let ty = self.scoped(|c| match written {
            Some(t) => {
                c.check_to(&l.init, t, false);
                t
            }
            None => {
                let t = c.check(&l.init, Want::Any);
                c.handled(t, l.init.span);
                match c.i.shape_of(t) {
                    TyKind::Fallible(t, _) => t,
                    _ => t,
                }
            }
        });
        let diverges = self.i.shallow(ty) == Ty::NEVER;
        if let Some(b) = &l.otherwise {
            // The names aren't bound if the pattern didn't match.
            let t = self.block(b, Want::Discard);
            if self.i.shallow(t) != Ty::NEVER {
                let span = Span { start: b.span.end - 1, end: b.span.end };
                self.error_help(
                    span,
                    "this `else` block must leave the function or loop",
                    "end it with `return`, `fail`, `break` or `continue`",
                );
            }
        }
        let pat = self.pattern(&l.pattern, ty, l.mutable);
        if l.otherwise.is_none() {
            self.must_match(&l.pattern, ty, pat, "add `else { ... }` for the other cases");
        }
        diverges
    }

    /// Reports a pattern that can fail in a place where it must not.
    fn must_match(&mut self, p: &Pattern, ty: Ty, pat: Pat, help: &str) {
        let ty = self.i.full(ty);
        if let Some(example) = exhaust::missing(self.i.p, ty, &[pat]) {
            self.error_help(p.span, format!("this pattern doesn't match every value, for example `{example}`"), help);
        }
    }

    // ---- Patterns ---------------------------------------------------------

    /// Looks through pointers, which patterns ignore.
    fn pointee(&mut self, t: Ty) -> Ty {
        let mut t = self.i.shallow(t);
        loop {
            t = match self.i.kind(t) {
                TyKind::RegionPtr(to) => self.i.shallow(to),
                TyKind::RawPtr(_, to) if self.frame().trust => self.i.shallow(to),
                _ => match self.i.is_std(t, "Own") {
                    Some(a) => self.i.shallow(a[0]),
                    None => return t,
                },
            };
        }
    }

    /// Like `pointee`, inside a pattern: also remembers the way.
    fn open(&mut self, t: Ty) -> Ty {
        let mut t = self.i.shallow(t);
        loop {
            let (to, pointer) = match self.i.kind(t) {
                TyKind::RegionPtr(to) => (to, Pointer::View),
                TyKind::RawPtr(_, to) if self.frame().trust => (to, Pointer::Raw),
                _ => match self.i.is_std(t, "Own") {
                    Some(a) => (a[0], Pointer::Own),
                    None => return t,
                },
            };
            self.path.push(Proj::Deref(pointer));
            t = self.i.shallow(to);
        }
    }

    fn bind(&mut self, name: &Name, ty: Ty, mutable: bool) {
        self.facts.bindings.insert(name.span, Binding { path: self.path.clone(), ty, in_drop: self.in_drop });
        if self.bound.contains(&name.text) {
            self.error(name.span, format!("`{}` is bound twice in this pattern", name.text));
        }
        self.bound.push(name.text.clone());
        self.add_local(name.text.clone(), Some(name.span), ty, mutable, "declare it with `var` to change it");
    }

    /// Checks a pattern against a type and binds its names in this scope.
    fn pattern(&mut self, p: &Pattern, ty: Ty, mutable: bool) -> Pat {
        let outer = (std::mem::take(&mut self.bound), std::mem::take(&mut self.path));
        let pat = self.pattern_inner(p, ty, mutable);
        (self.bound, self.path) = outer;
        self.facts.pats.insert(p.span, Rc::new(pat.clone()));
        pat
    }

    fn pattern_inner(&mut self, p: &Pattern, ty: Ty, mutable: bool) -> Pat {
        let depth = self.path.len();
        let pat = self.pattern_here(p, ty, mutable);
        self.path.truncate(depth);
        pat
    }

    /// A pattern for the part that `self.path` leads to.
    fn pattern_at(&mut self, step: Proj, p: &Pattern, ty: Ty, mutable: bool) -> Pat {
        self.path.push(step);
        let pat = self.pattern_inner(p, ty, mutable);
        self.path.pop();
        pat
    }

    fn pattern_here(&mut self, p: &Pattern, ty: Ty, mutable: bool) -> Pat {
        match &p.kind {
            PatternKind::Error | PatternKind::Wildcard => Pat::Wild,
            PatternKind::Bind { name, edit } => {
                self.bind(name, ty, mutable || *edit);
                Pat::Wild
            }
            PatternKind::As(inner, name) => {
                self.bind(name, ty, mutable);
                self.pattern_inner(inner, ty, mutable)
            }
            PatternKind::Literal(e) => self.literal_pattern(e, ty),
            PatternKind::Range(a, b, inclusive) => {
                match (self.literal_pattern(a, ty), self.literal_pattern(b, ty)) {
                    (Pat::Range(lo, _), Pat::Range(hi, _)) => {
                        let hi = if *inclusive { hi } else { hi - 1 };
                        if lo > hi {
                            self.error(p.span, "this range is empty");
                        }
                        Pat::Range(lo, hi)
                    }
                    _ => {
                        self.error(p.span, "only integers and characters can be matched with a range");
                        Pat::Wild
                    }
                }
            }
            PatternKind::Or(options) => {
                let before = self.bound.len();
                let mut pats = vec![self.pattern_inner(&options[0], ty, mutable)];
                let first: Vec<Rc<str>> = self.bound[before..].to_vec();
                for o in &options[1..] {
                    let outer = std::mem::take(&mut self.bound);
                    self.scopes.push(Vec::new());
                    pats.push(self.pattern_inner(o, ty, mutable));
                    let scope = self.scopes.pop().unwrap();
                    let names = std::mem::replace(&mut self.bound, outer);
                    let same = names.len() == first.len() && first.iter().all(|n| names.contains(n));
                    if !same {
                        self.error(o.span, "every alternative of a pattern must bind the same names");
                        continue;
                    }
                    for l in scope {
                        let other = self.local(&l.name).unwrap().ty;
                        if !self.i.unify(other, l.ty) {
                            let (a, b) = (self.i.show(other), self.i.show(l.ty));
                            self.error(o.span, format!("`{}` is `{a}` in one alternative and `{b}` in another", l.name));
                        }
                    }
                }
                self.facts.choices.insert(p.span, (self.path.clone(), ty, pats.clone()));
                Pat::Or(pats)
            }
            PatternKind::Tuple(args) => {
                let t = self.open(ty);
                let parts = match self.i.kind(t) {
                    TyKind::Tuple(ts) => ts,
                    TyKind::Infer(_) if !args.iter().any(|a| matches!(a, PatArg::Rest(..))) => {
                        let parts: Rc<[Ty]> = args.iter().map(|_| self.i.fresh(VarKind::General, p.span)).collect();
                        let tuple = self.i.make(TyKind::Tuple(parts.clone()));
                        self.i.unify(t, tuple);
                        parts
                    }
                    TyKind::Error => return self.error_pattern(args),
                    _ => {
                        let shown = self.i.show(t);
                        self.error(p.span, format!("a tuple pattern can't match `{shown}`"));
                        return self.error_pattern(args);
                    }
                };
                let fields: Vec<(Rc<str>, Ty)> = parts.iter().enumerate().map(|(i, t)| (i.to_string().into(), *t)).collect();
                Pat::Case(0, self.field_patterns(args, &fields, None, p.span, "this tuple", mutable))
            }
            PatternKind::Slice(args) => {
                let t = self.open(ty);
                let Some(elem) = self.i.element(t) else {
                    if t != Ty::ERROR {
                        let shown = self.i.show(t);
                        self.error(p.span, format!("a `[...]` pattern can't match `{shown}`"));
                    }
                    return self.error_pattern(args);
                };
                if matches!(self.i.kind(t), TyKind::Slice(_)) {
                    self.path.push(Proj::Deref(Pointer::View));
                }
                let start = args.iter().position(|a| matches!(a, PatArg::Rest(..))).unwrap_or(args.len());
                let (mut before, mut after) = (Vec::new(), None);
                for (i, a) in args.iter().enumerate() {
                    let left = (args.len() - i) as u32;
                    match a {
                        PatArg::Rest(name, span) => {
                            if after.is_some() {
                                self.error(*span, "`..` can appear only once here");
                            }
                            after = Some(Vec::new());
                            if let Some(n) = name {
                                let rest = self.i.make(TyKind::Slice(elem));
                                self.path.push(Proj::Index(Key::Rest(start as u32, left - 1)));
                                self.bind(n, rest, mutable);
                                self.path.pop();
                            }
                        }
                        PatArg::Pattern(_, q) => {
                            let key = if after.is_some() { Key::Back(left) } else { Key::Const(before.len() as u64) };
                            let pat = self.pattern_at(Proj::Index(key), q, elem, mutable);
                            after.as_mut().unwrap_or(&mut before).push(pat);
                        }
                    }
                }
                Pat::Slice(before, after)
            }
            PatternKind::Path { path, args } => self.path_pattern(p, path, args.as_deref(), ty, mutable),
        }
    }

    /// Still binds the names, so that they don't cause more errors.
    fn error_pattern(&mut self, args: &[PatArg]) -> Pat {
        for a in args {
            match a {
                PatArg::Pattern(_, q) => {
                    self.pattern_inner(q, Ty::ERROR, false);
                }
                PatArg::Rest(Some(n), _) => self.bind(n, Ty::ERROR, false),
                PatArg::Rest(None, _) => {}
            }
        }
        Pat::Wild
    }

    fn literal_pattern(&mut self, e: &Expr, ty: Ty) -> Pat {
        let t = self.pointee(ty);
        let found = self.check(e, Want::Type(t));
        if !self.i.unify(found, t) && !self.i.converts(t, found, true) && !self.i.converts(found, t, true) {
            let (a, b) = (self.i.show(t), self.i.show(found));
            self.error(e.span, format!("a value of type `{a}` can't be compared with `{b}`"));
            return Pat::Wild;
        }
        if let ExprKind::Int(n, _) = e.kind
            && n > i128::MAX as u128
            && matches!(self.i.shape_of(t), TyKind::Int(i) if i.is_huge())
        {
            self.error_help(e.span, "numbers above `i128.MAX` can't be matched yet", "compare with `==` instead");
        }
        // `2` stands for the same as `2.0`, and other numbers lie between
        // it and `3`.
        match (self.i.is_float(t), literal_value(e)) {
            (true, Pat::Range(n, _)) => Pat::Exact(n.to_string().into()),
            (_, pat) => pat,
        }
    }

    fn path_pattern(&mut self, p: &Pattern, path: &[Name], args: Option<&[PatArg]>, ty: Ty, mutable: bool) -> Pat {
        let t = self.open(ty);
        let name = path.last().unwrap();
        let members = self.i.error_members(t);

        // Which type does the pattern name? With a prefix, look it up.
        let mut wanted = None;
        if path.len() > 1 {
            match self.type_at(&path[..path.len() - 1]) {
                Some(id) => wanted = Some(id),
                None => return self.error_pattern(args.unwrap_or(&[])),
            }
        }
        let depth = self.path.len();
        for (i, m) in members.iter().enumerate() {
            self.path.truncate(depth);
            let m = self.open(*m);
            let TyKind::Adt(id, targs) = self.i.kind(m) else { continue };
            if wanted.is_some_and(|w| w != id) {
                continue;
            }
            let info = self.i.p.adt(id);
            let map: Map = info.env.params.iter().copied().zip(targs.iter().copied()).collect();
            let type_name = info.name.clone();
            let is_record = matches!(self.i.p.shape(id), Shape::Record(_));
            let (case, fields) = match self.i.p.shape(id) {
                Shape::Variants(vs) => match vs.iter().position(|v| v.name == name.text) {
                    Some(v) => (v, vs[v].fields.clone()),
                    None => continue,
                },
                Shape::Record(fs) if type_name == name.text => (0, fs),
                _ => continue,
            };
            let fields: Vec<(Rc<str>, Ty)> =
                fields.iter().map(|f| (f.name.clone(), self.i.p.types.subst(f.ty, &map))).collect();
            let what = format!("`{}`", name.text);
            let in_set = matches!(self.i.kind(t), TyKind::ErrorSet(_));
            if in_set {
                self.path.push(Proj::Member(i as u32));
            }
            let inner = match args {
                Some(args) => {
                    let variant = (!is_record).then_some(case as u32);
                    let outer = self.in_drop;
                    self.in_drop |= self.i.has_ability(m, "Drop");
                    let pats = self.field_patterns(args, &fields, variant, p.span, &what, mutable);
                    self.in_drop = outer;
                    pats
                }
                None => {
                    if !fields.is_empty() {
                        self.error_help(p.span, format!("{what} has fields"), format!("write `{}(..)` to ignore them", name.text));
                    }
                    fields.iter().map(|_| Pat::Wild).collect()
                }
            };
            self.path.truncate(depth);
            let pat = Pat::Case(case, inner);
            return if in_set { Pat::Case(i, vec![pat]) } else { pat };
        }

        if args.is_none()
            && path.len() == 1
            && let Some(Def::Const(c)) = self.i.p.lookup(self.i.env.module, &name.text)
        {
            let found = self.const_type(c);
            self.convert(p.span, found, t, true);
            let value = Expr { id: ExprId(u32::MAX), kind: ExprKind::Name(name.text.clone()), span: p.span };
            let env = self.i.env.clone();
            let value = self.i.p.const_value(&env, &value);
            return match *self.i.p.types.kind(value) {
                TyKind::ConstInt(v) => Pat::Range(v, v),
                _ => Pat::Exact(format!("const {}", name.text).into()),
            };
        }
        if t != Ty::ERROR {
            let shown = self.i.show(t);
            let mut known: Vec<Rc<str>> = Vec::new();
            for m in members {
                if let TyKind::Adt(id, _) = self.i.shape_of(m)
                    && let Shape::Variants(vs) = self.i.p.shape(id)
                {
                    known.extend(vs.iter().map(|v| v.name.clone()));
                }
            }
            let message = format!("`{shown}` has no variant `{}`", name.text);
            match Program::suggest(&name.text, known.iter()) {
                Some(help) => self.error_help(name.span, message, help),
                None => self.error(name.span, message),
            }
        }
        self.error_pattern(args.unwrap_or(&[]))
    }

    /// The type that a path such as `Shape` or `net.Error` names.
    fn type_at(&mut self, path: &[Name]) -> Option<TypeId> {
        let m = self.i.env.module;
        let mut def = self.i.p.lookup(m, &path[0].text);
        for n in &path[1..] {
            def = def.and_then(|d| self.i.p.member(m, &d, &n.text));
        }
        match def {
            Some(Def::Type(id)) => match self.i.p.shape(id) {
                Shape::Alias(t) => match self.i.shape_of(t) {
                    TyKind::Adt(id, _) => Some(id),
                    _ => None,
                },
                _ => Some(id),
            },
            _ => {
                let last = path.last().unwrap();
                self.error(last.span, format!("`{}` isn't a type", last.text));
                None
            }
        }
    }

    fn field_patterns(
        &mut self,
        args: &[PatArg],
        fields: &[(Rc<str>, Ty)],
        variant: Option<u32>,
        span: Span,
        what: &str,
        mutable: bool,
    ) -> Vec<Pat> {
        let mut out = vec![None; fields.len()];
        let (mut next, mut rest, mut extra) = (0, false, false);
        for a in args {
            match a {
                PatArg::Rest(name, _) => {
                    rest = true;
                    if let Some(n) = name {
                        self.error(n.span, "`..name` is only possible in a `[...]` pattern");
                    }
                }
                PatArg::Pattern(label, q) => {
                    let i = match label {
                        Some(l) => match fields.iter().position(|(n, _)| *n == l.text) {
                            Some(i) => i,
                            None => {
                                self.error(l.span, format!("{what} has no field `{}`", l.text));
                                self.pattern_inner(q, Ty::ERROR, mutable);
                                continue;
                            }
                        },
                        None => {
                            next += 1;
                            next - 1
                        }
                    };
                    if i >= fields.len() {
                        extra = true;
                        self.pattern_inner(q, Ty::ERROR, mutable);
                    } else if out[i].is_some() {
                        self.error(q.span, format!("the field `{}` is matched twice", fields[i].0));
                    } else {
                        let step = match variant {
                            Some(v) => Proj::Variant(v, i as u32),
                            None => Proj::Field(i as u32),
                        };
                        out[i] = Some(self.pattern_at(step, q, fields[i].1, mutable));
                    }
                }
            }
        }
        let missing = out.iter().filter(|p| p.is_none()).count();
        if extra || missing > 0 && !rest {
            let count = args.iter().filter(|a| matches!(a, PatArg::Pattern(..))).count();
            let message = format!("{what} has {}, but this pattern has {count}", plural(fields.len(), "field"));
            if extra {
                self.error(span, message);
            } else {
                self.error_help(span, message, "add `..` to ignore the others");
            }
        }
        out.into_iter().map(|p| p.unwrap_or(Pat::Wild)).collect()
    }

    fn arms(&mut self, arms: &[Arm], ty: Ty, span: Span, want: Want, what: &str, join: &mut Join) {
        let ty = self.i.full(ty);
        let mut rows: Vec<Pat> = Vec::new();
        let errors = self.i.p.errors.len();
        for arm in arms {
            self.scoped(|c| {
                // In the last arm of a `catch`, a name stands only for the
                // errors that are left.
                let mut arm_ty = ty;
                if let (Some(Pattern { kind: PatternKind::Bind { .. }, .. }), TyKind::ErrorSet(ts)) = (&arm.pattern, c.i.kind(ty)) {
                    let mut left = Vec::new();
                    for (i, t) in ts.iter().enumerate() {
                        if exhaust::reachable(c.i.p, ty, &rows, &Pat::Case(i, vec![Pat::Wild])) {
                            left.push(*t);
                        }
                    }
                    arm_ty = c.i.p.types.error_set(left);
                }
                let pat = match &arm.pattern {
                    Some(p) => c.pattern(p, arm_ty, false),
                    None => Pat::Wild,
                };
                if c.i.p.errors.len() == errors && !exhaust::reachable(c.i.p, ty, &rows, &pat) {
                    let span = arm.pattern.as_ref().map_or(arm.span, |p| p.span);
                    c.error(span, "this case can never be reached, because earlier ones cover it");
                }
                if let Some(g) = &arm.guard {
                    c.condition(g);
                }
                let t = c.check(&arm.body, want);
                c.join(join, t, arm.body.span, want);
                if arm.guard.is_none() {
                    rows.push(pat);
                }
            });
        }
        // Broken patterns would only lead to confusing examples.
        if self.i.p.errors.len() == errors
            && let Some(example) = exhaust::missing(self.i.p, ty, &rows)
        {
            let span = Span { start: span.start, end: span.end };
            self.error_help(
                span,
                format!("this `{what}` doesn't cover every case: `{example}` is missing"),
                format!("add an arm `{example} -> ...`, or `else -> ...` for everything else"),
            );
        }
    }

    // ---- Expressions ------------------------------------------------------

    /// A condition. Names bound by `is` stay in the current scope.
    fn condition(&mut self, e: &Expr) {
        match &e.kind {
            ExprKind::Binary(BinaryOp::And, a, b) => {
                self.condition(a);
                self.condition(b);
                self.types.insert(e.id, Ty::BOOL);
            }
            ExprKind::Binary(BinaryOp::Or, a, b) => {
                self.scoped(|c| c.condition(a));
                self.scoped(|c| c.condition(b));
                self.types.insert(e.id, Ty::BOOL);
            }
            ExprKind::Unary(UnaryOp::Not, a) => {
                self.scoped(|c| c.condition(a));
                self.types.insert(e.id, Ty::BOOL);
            }
            ExprKind::Is(value, pattern) => {
                let t = self.check(value, Want::Any);
                self.handled(t, value.span);
                self.pattern(pattern, t, false);
                self.types.insert(e.id, Ty::BOOL);
            }
            _ => self.check_to(e, Ty::BOOL, true),
        }
    }

    /// The type to aim for, if it is known.
    fn hint(&mut self, want: Want) -> Option<Ty> {
        match want {
            Want::Type(t) => {
                let t = self.i.shallow(t);
                match self.i.kind(t) {
                    TyKind::Infer(_) | TyKind::Error => None,
                    TyKind::Fallible(of, _) => Some(self.i.shallow(of)),
                    _ => Some(t),
                }
            }
            _ => None,
        }
    }

    fn env_type(&mut self, t: &TypeExpr) -> Ty {
        let env = self.i.env.clone();
        self.i.p.resolve_type(&env, t)
    }

    fn expr(&mut self, e: &Expr, want: Want) -> Ty {
        match &e.kind {
            ExprKind::Error => Ty::ERROR,
            ExprKind::Int(value, suffix) => {
                let ty = match (suffix, self.hint(want)) {
                    (Some(s), _) => self.i.p.builtin_type(s).unwrap_or(Ty::ERROR),
                    (None, Some(t)) if matches!(self.i.kind(t), TyKind::Refined(..)) => t,
                    _ => self.i.fresh(VarKind::Int, e.span),
                };
                self.literals.push(Literal { span: e.span, value: *value, negative: false, ty });
                ty
            }
            ExprKind::Float(_, suffix) => match suffix {
                Some(s) => self.i.p.builtin_type(s).unwrap_or(Ty::ERROR),
                None => self.i.fresh(VarKind::Float, e.span),
            },
            ExprKind::Char(_) => Ty::CHAR,
            ExprKind::Byte(_) => Ty::U8,
            ExprKind::Bool(_) => Ty::BOOL,
            ExprKind::Str(_) => Ty::STR,
            ExprKind::ByteStr(_) => self.i.make(TyKind::Slice(Ty::U8)),
            ExprKind::Null => match self.hint(want) {
                Some(t) if matches!(self.i.kind(t), TyKind::RawPtr(..)) => t,
                _ => {
                    self.error_help(e.span, "`null` is only for raw pointers", "use `T?` and `None` for a value that may be absent");
                    Ty::ERROR
                }
            },
            ExprKind::Interpolated(parts) => {
                for part in parts {
                    let StrPart::Value(v, spec) = part else { continue };
                    let t = self.check(v, Want::Any);
                    self.handled(t, v.span);
                    self.need(t, if spec.ends_with('?') { "Debug" } else { "Display" }, v.span);
                }
                match self.hint(want) {
                    Some(t) if self.i.is_std(t, "String").is_some() => t,
                    // The text is built, and what expects a `str` sees it.
                    Some(Ty::STR) => self.i.std_type("alloc.string", "String", &[]),
                    _ => self.i.std_type("core.prelude", "Format", &[]),
                }
            }
            ExprKind::Name(_) | ExprKind::Field { .. } | ExprKind::Index { .. } => self.path_or_value(e, want),
            ExprKind::Call { callee, args } => self.call(e, callee, args, want),
            ExprKind::Unary(op, a) => self.unary(e, *op, a, want),
            ExprKind::Binary(BinaryOp::And | BinaryOp::Or, ..) | ExprKind::Is(..) => {
                self.condition(e);
                Ty::BOOL
            }
            ExprKind::Binary(op, a, b) => self.binary(e.span, *op, a, b, want),
            ExprKind::Range { start, end, .. } => {
                let hint = self.hint(want).and_then(|t| self.i.is_std(t, "Range")).map(|a| a[0]);
                let mut elem: Option<Ty> = None;
                for bound in [start, end].into_iter().flatten() {
                    let want = elem.or(hint).map_or(Want::Any, Want::Type);
                    let t = self.check(bound, want);
                    self.handled(t, bound.span);
                    let t = self.plain(t);
                    elem = Some(match elem {
                        None => t,
                        Some(old) => self.same_number(old, t).unwrap_or_else(|| {
                            let (a, b) = (self.i.show(old), self.i.show(t));
                            self.error(e.span, format!("the ends of this range have different types, `{a}` and `{b}`"));
                            Ty::ERROR
                        }),
                    });
                }
                let elem = elem.or(hint).unwrap_or(Ty::USIZE);
                self.i.std_type("core.prelude", "Range", &[elem])
            }
            ExprKind::Copy(a) => {
                let t = self.check(a, want);
                self.handled(t, a.span);
                // `copy x` through a pointer copies what it points to.
                let t = self.pointee(t);
                self.need(t, "Copy", a.span);
                t
            }
            ExprKind::Move(a) => {
                let t = self.check(a, want);
                self.handled(t, a.span);
                if matches!(self.place(a), Place::Temporary) {
                    self.error(e.span, "this value isn't stored anywhere, so `move` isn't needed");
                }
                t
            }
            ExprKind::At(a, region) => {
                let name = &region[0];
                let known = &*name.text == "heap"
                    || self.regions.contains(&name.text)
                    || self.local(&name.text).is_some_and(|l| {
                        matches!(self.i.p.types.kind(l.ty), TyKind::Adt(id, _) if &*self.i.p.adt(*id).name == "Region")
                    });
                if !known {
                    self.error(name.span, format!("there is no region named `{}` here", name.text));
                }
                self.check(a, want)
            }
            ExprKind::Try(a) => {
                let t = self.check(a, want);
                match self.i.shape_of(t) {
                    TyKind::Fallible(of, errors) => {
                        self.raise(errors, e.span);
                        of
                    }
                    TyKind::Error => t,
                    _ if self.i.is_option(t).is_some() => {
                        self.error_help(e.span, "`try` passes on errors, but this is an optional value", "use `else { return None }`");
                        Ty::ERROR
                    }
                    _ => {
                        self.error(e.span, "this can't fail, so `try` isn't needed");
                        t
                    }
                }
            }
            ExprKind::Fail(a) => {
                let hint = match &self.frame().errors {
                    Errors::Declared(t) if *t != Ty::NEVER => Want::Type(*t),
                    _ => Want::Any,
                };
                let t = self.check(a, hint);
                self.raise(t, e.span);
                Ty::NEVER
            }
            ExprKind::Else(a, b) => {
                let t = self.check(a, if matches!(want, Want::Discard) { Want::Any } else { want });
                let value = match self.i.shape_of(t) {
                    TyKind::Fallible(of, _) => of,
                    TyKind::Error => t,
                    _ => match self.i.is_option(t) {
                        Some(of) => of,
                        None => {
                            let shown = self.i.show(t);
                            self.error(a.span, format!("`else` needs an optional value or one that can fail, found `{shown}`"));
                            Ty::ERROR
                        }
                    },
                };
                if matches!(want, Want::Discard) {
                    let t = self.check(b, Want::Discard);
                    self.handled(t, b.span);
                    return Ty::UNIT;
                }
                let fallback = self.check(b, Want::Type(value));
                let mut join = Join(Some(value));
                self.join(&mut join, fallback, b.span, Want::Any);
                join.0.unwrap()
            }
            ExprKind::Catch(a, handler) => {
                let t = self.check(a, if matches!(want, Want::Discard) { Want::Any } else { want });
                let (value, errors) = match self.i.shape_of(t) {
                    TyKind::Fallible(of, errors) => (of, errors),
                    TyKind::Error => (t, Ty::ERROR),
                    _ => {
                        self.error(a.span, "this can't fail, so there is nothing to catch");
                        (t, Ty::ERROR)
                    }
                };
                let discard = matches!(want, Want::Discard);
                let mut join = if discard { Join(Some(Ty::UNIT)) } else { Join(Some(value)) };
                let want = if discard { want } else { Want::Type(value) };
                match handler {
                    Handler::Arms(arms) => self.arms(arms, errors, a.span, want, "catch", &mut join),
                    Handler::Block(b) => {
                        let t = self.block(b, want);
                        self.join(&mut join, t, b.span, want);
                    }
                }
                join.0.unwrap()
            }
            ExprKind::Pipe(a, b) => {
                // `x |> f` is `f(x)`
                let t = self.check(a, Want::Any);
                self.handled(t, a.span);
                let f = self.check(b, Want::Any);
                match self.i.shape_of(f) {
                    TyKind::Fn(params, ret) if params.len() == 1 => {
                        self.convert(a.span, t, params[0].1, true);
                        ret
                    }
                    TyKind::Error => f,
                    _ => {
                        let shown = self.i.show(f);
                        self.error(b.span, format!("`|>` needs a function of one parameter, found `{shown}`"));
                        Ty::ERROR
                    }
                }
            }
            ExprKind::If { cond, then, otherwise } => {
                let mut join = Join::default();
                let want = if otherwise.is_none() { Want::Discard } else { want };
                self.scoped(|c| {
                    c.condition(cond);
                    let t = c.block(then, want);
                    let span = tail_span(then);
                    c.join(&mut join, t, span, want);
                });
                match otherwise {
                    Some(other) => {
                        let t = self.check(other, want);
                        let span = if let ExprKind::Block(b) = &other.kind { tail_span(b) } else { other.span };
                        self.join(&mut join, t, span, want);
                        join.0.unwrap_or(Ty::NEVER)
                    }
                    None => Ty::UNIT,
                }
            }
            ExprKind::When { value, arms } => {
                let t = self.check(value, Want::Any);
                self.handled(t, value.span);
                let mut join = Join::default();
                let head = Span { start: e.span.start, end: value.span.end };
                self.arms(arms, t, head, want, "when", &mut join);
                join.0.unwrap_or(Ty::NEVER)
            }
            ExprKind::For { label, edit, pattern, iter, body, .. } => {
                let t = self.check(iter, Want::Any);
                self.handled(t, iter.span);
                let elem = self.iterated(t, iter);
                if *edit {
                    self.must_be_mutable(iter);
                }
                self.scoped(|c| {
                    let pat = c.pattern(pattern, elem, *edit);
                    c.must_match(pattern, elem, pat, "use a plain name here and match inside the loop");
                    c.loop_body(label, false, |c| c.block(body, Want::Discard));
                });
                Ty::UNIT
            }
            ExprKind::While { label, cond, body } => {
                self.scoped(|c| {
                    c.condition(cond);
                    c.loop_body(label, false, |c| c.block(body, Want::Discard));
                });
                Ty::UNIT
            }
            ExprKind::Repeat { label, body } => {
                let done = self.loop_body(label, true, |c| c.block(body, Want::Discard));
                match (done.broken, done.value.0) {
                    (false, _) => Ty::NEVER,
                    (true, Some(t)) => t,
                    (true, None) => Ty::UNIT,
                }
            }
            ExprKind::Break(label, value) => {
                let Some(target) = self.target(label, "break", e.span) else { return Ty::NEVER };
                self.frame().loops[target].broken = true;
                if let Some(v) = value {
                    let t = self.check(v, Want::Any);
                    self.handled(t, v.span);
                    if !self.frame().loops[target].repeat {
                        self.error(v.span, "only a `repeat` loop can end with a value");
                        return Ty::NEVER;
                    }
                    let mut join = self.frame().loops[target].value;
                    self.join(&mut join, t, v.span, Want::Any);
                    self.frame().loops[target].value = join;
                }
                Ty::NEVER
            }
            ExprKind::Continue(label) => {
                self.target(label, "continue", e.span);
                Ty::NEVER
            }
            ExprKind::Return(value) => {
                let ret = self.frame().ret;
                match (value, ret) {
                    (Some(v), Some(ret)) => self.check_to(v, ret, false),
                    (None, Some(ret)) => {
                        if self.i.shallow(ret) != Ty::UNIT {
                            let shown = self.i.show(ret);
                            self.error(e.span, format!("`return` needs a value of type `{shown}` here"));
                        }
                    }
                    (value, None) => {
                        let (t, span) = match value {
                            Some(v) => (self.check(v, Want::Any), v.span),
                            None => (Ty::UNIT, e.span),
                        };
                        let mut join = self.frame().returned;
                        self.join(&mut join, t, span, Want::Any);
                        self.frame().returned = join;
                    }
                }
                Ty::NEVER
            }
            ExprKind::Yield(value) => {
                let ret = self.frame().ret.unwrap_or(Ty::ERROR);
                if !self.frame().subscript {
                    self.error(e.span, "`yield` is only allowed in a `subscript`");
                }
                if let Some(v) = value {
                    self.check_to(v, ret, true);
                }
                Ty::UNIT
            }
            ExprKind::Scope(b) | ExprKind::Block(b) => self.block(b, want),
            ExprKind::Trust(b) => {
                let outer = std::mem::replace(&mut self.frame().trust, true);
                let t = self.block(b, want);
                self.frame().trust = outer;
                t
            }
            ExprKind::Spawn(a) => {
                let trust = self.frame().trust;
                self.frames.push(Frame::new(None, Errors::Collected(Vec::new()), trust));
                let t = self.check(a, Want::Any);
                let result = self.close_frame(t, a.span);
                self.i.std_type("std.task", "Task", &[result])
            }
            ExprKind::Select(arms) => {
                let mut join = Join::default();
                for arm in arms {
                    self.scoped(|c| {
                        let t = c.check(&arm.source, Want::Any);
                        c.pattern(&arm.pattern, t, false);
                        let t = c.check(&arm.body, want);
                        c.join(&mut join, t, arm.body.span, want);
                    });
                }
                join.0.unwrap_or(Ty::NEVER)
            }
            ExprKind::Region { name, backing, body } => {
                if let Some(b) = backing {
                    let region = self.i.std_type("alloc.region", "Region", &[]);
                    self.check_to(b, region, false);
                }
                self.regions.push(name.text.clone());
                let t = self.block(body, want);
                self.regions.pop();
                t
            }
            ExprKind::Comptime(a) => self.check(a, want),
            ExprKind::Lambda { params, body } => self.lambda(e, params, body, want),
            ExprKind::Tuple(parts) => {
                let hint = match self.hint(want).map(|t| self.i.kind(t)) {
                    Some(TyKind::Tuple(ts)) if ts.len() == parts.len() => Some(ts),
                    _ => None,
                };
                let mut types = Vec::new();
                for (i, part) in parts.iter().enumerate() {
                    let t = self.check(part, hint.as_ref().map_or(Want::Any, |h| Want::Type(h[i])));
                    self.handled(t, part.span);
                    types.push(t);
                }
                self.i.make(TyKind::Tuple(types.into()))
            }
            ExprKind::Array(items) => {
                let hint = self.hint(want);
                let elem = hint.and_then(|t| self.i.element(t));
                let owned = hint.filter(|t| self.i.is_std(*t, "Vec").is_some());
                let elem = match elem {
                    Some(elem) => {
                        items.iter().for_each(|i| self.check_to(i, elem, false));
                        elem
                    }
                    None => {
                        let mut join = Join::default();
                        for item in items {
                            let t = self.check(item, join.0.map_or(Want::Any, Want::Type));
                            self.handled(t, item.span);
                            self.join(&mut join, t, item.span, Want::Any);
                        }
                        join.0.unwrap_or_else(|| self.i.fresh(VarKind::General, e.span))
                    }
                };
                // A literal can directly become the contents of a `Vec`.
                match owned {
                    Some(t) => t,
                    None => {
                        let len = self.i.make(TyKind::ConstInt(items.len() as i128));
                        self.i.make(TyKind::Array(elem, len))
                    }
                }
            }
            ExprKind::ArrayRepeat(value, count) => {
                let elem = self.hint(want).and_then(|t| self.i.element(t));
                let elem = match elem {
                    Some(t) => {
                        self.check_to(value, t, false);
                        t
                    }
                    None => self.check(value, Want::Any),
                };
                self.check_to(count, Ty::USIZE, false);
                let env = self.i.env.clone();
                let len = self.i.p.const_value(&env, count);
                self.i.make(TyKind::Array(elem, len))
            }
            ExprKind::Assign { op, place, value } => {
                let t = self.check(place, Want::Any);
                self.must_be_mutable(place);
                match op {
                    None => self.check_to(value, t, false),
                    Some(op) => {
                        let result = self.operate(e.span, *op, t, place.span, value, Want::Type(t));
                        self.convert(value.span, result, t, false);
                    }
                }
                Ty::UNIT
            }
        }
    }

    /// Passes errors on to the function, closure or task around this code.
    fn raise(&mut self, errors: Ty, span: Span) {
        let declared = match &mut self.frame().errors {
            Errors::Collected(list) => return list.push(errors),
            Errors::Declared(t) => *t,
        };
        if self.i.errors_fit(errors, declared) || self.i.shallow(errors) == Ty::ERROR {
            return;
        }
        let shown = self.i.show(errors);
        if self.i.shallow(declared) == Ty::NEVER {
            self.error_help(
                span,
                format!("this function doesn't say that it can fail with `{shown}`"),
                format!("add `! {shown}` after its result type, or handle the error with `catch`"),
            );
        } else {
            let allowed = self.i.show(declared);
            self.error_help(
                span,
                format!("this can fail with `{shown}`, but the function only allows `{allowed}`"),
                "add the error type to the signature, or convert it with `catch`",
            );
        }
    }

    /// Ends a closure or task and combines its value, returns and errors.
    fn close_frame(&mut self, t: Ty, span: Span) -> Ty {
        let frame = self.frames.pop().unwrap();
        let mut errors = match frame.errors {
            Errors::Collected(list) => list,
            Errors::Declared(_) => Vec::new(),
        };
        let mut value = self.i.shallow(t);
        // The last expression may pass its error straight on.
        if let TyKind::Fallible(of, e) = self.i.kind(value) {
            value = of;
            errors.push(e);
        }
        let mut join = frame.returned;
        self.join(&mut join, value, span, Want::Any);
        let value = join.0.unwrap_or(Ty::NEVER);
        if errors.is_empty() {
            return value;
        }
        let errors = if let [one] = errors[..] {
            one
        } else {
            let list: Vec<Ty> = errors.into_iter().map(|t| self.i.full(t)).collect();
            self.i.p.types.error_set(list)
        };
        self.i.make(TyKind::Fallible(value, errors))
    }

    fn loop_body(&mut self, label: &Option<Name>, repeat: bool, body: impl FnOnce(&mut Self) -> Ty) -> Loop {
        let label = label.as_ref().map(|l| l.text.clone());
        self.frame().loops.push(Loop { label, repeat, broken: false, value: Join::default() });
        body(self);
        self.frame().loops.pop().unwrap()
    }

    fn target(&mut self, label: &Option<Name>, word: &str, span: Span) -> Option<usize> {
        let loops = &self.frame().loops;
        let found = match label {
            Some(l) => loops.iter().rposition(|x| x.label.as_ref() == Some(&l.text)),
            None => loops.len().checked_sub(1),
        };
        if found.is_none() {
            self.error(span, format!("`{word}` isn't inside a loop of this function, closure or task"));
        }
        found
    }

    /// What `for` yields for each step over a value of type `t`.
    fn iterated(&mut self, t: Ty, iter: &Expr) -> Ty {
        let span = iter.span;
        if self.i.shallow(t) == Ty::ERROR {
            return Ty::ERROR;
        }
        for step in self.i.steps(t) {
            if let Some(e) = self.i.element(step.ty) {
                return e;
            }
            for name in ["Range", "Generator", "Stream"] {
                if let Some(a) = self.i.is_std(step.ty, name) {
                    return a[0];
                }
            }
        }
        if let Some(m) = self.i.find_method(t, "each") {
            self.facts.each.insert(iter.id, (m.f, type_args(&m.map)));
            let ret = self.i.p.func(m.f).sig.ret.unwrap_or(Ty::ERROR);
            let ret = self.i.p.types.subst(ret, &m.map);
            if let Some(a) = self.i.is_std(ret, "Generator") {
                return a[0];
            }
        }
        let shown = self.i.show(t);
        let message = format!("`for` can't go through a value of type `{shown}`");
        let is_text = self.i.shallow(t) == Ty::STR || self.i.is_std(t, "String").is_some();
        if is_text {
            self.error_help(span, message, "choose what to visit: `.chars()`, `.bytes()` or `.lines()`");
        } else if matches!(self.i.shape_of(t), TyKind::Infer(_) | TyKind::Int(_)) {
            self.error_help(span, message, "write a range, as in `0..<n`");
        } else {
            self.error(span, message);
        }
        Ty::ERROR
    }

    fn lambda(&mut self, e: &Expr, params: &[LambdaParam], body: &Expr, want: Want) -> Ty {
        let expected = match self.hint(want).map(|t| self.i.kind(t)) {
            Some(TyKind::Fn(ps, r)) => Some((ps, r)),
            _ => None,
        };
        if let Some((ps, _)) = &expected
            && ps.len() != params.len()
        {
            let (a, b) = (plural(ps.len(), "parameter"), params.len());
            self.error(e.span, format!("this closure must take {a}, but it takes {b}"));
            return Ty::ERROR;
        }
        self.scoped(|c| {
            let mut types = Vec::new();
            for (i, p) in params.iter().enumerate() {
                let (mut convention, mut ty) = match &expected {
                    Some((ps, _)) => ps[i],
                    None => (p.convention, Ty::ERROR),
                };
                if let Some(t) = &p.ty {
                    let written = c.env_type(t);
                    if expected.is_some() {
                        c.convert(p.pattern.span, ty, written, true);
                    }
                    ty = written;
                } else if expected.is_none() {
                    ty = c.i.fresh(VarKind::General, p.pattern.span);
                }
                if p.convention != Convention::Read && p.convention != convention {
                    c.error(p.pattern.span, "this closure isn't given a value that it may change or keep");
                    convention = p.convention;
                }
                let pat = c.pattern(&p.pattern, ty, p.convention != Convention::Read);
                c.must_match(&p.pattern, ty, pat, "use a plain name and match inside the closure");
                types.push((convention, ty));
            }
            let trust = c.frame().trust;
            c.frames.push(Frame::new(None, Errors::Collected(Vec::new()), trust));
            let ret = expected.as_ref().map(|(_, r)| *r);
            let result = c.check(body, ret.map_or(Want::Any, Want::Type));
            let mut result = c.close_frame(result, body.span);
            if let Some(ret) = ret {
                let value = match c.i.shape_of(ret) {
                    TyKind::Fallible(of, errors) => {
                        // A closure that can't fail fits where failing is allowed.
                        if !matches!(c.i.shape_of(result), TyKind::Fallible(..)) {
                            c.i.unify(errors, Ty::NEVER);
                        }
                        of
                    }
                    _ => ret,
                };
                let inner = match c.i.shape_of(result) {
                    TyKind::Fallible(of, _) => of,
                    _ => result,
                };
                if c.i.shallow(inner) == Ty::NEVER && matches!(c.i.shape_of(value), TyKind::Infer(_)) {
                    c.i.unify(value, Ty::NEVER);
                }
                if c.i.shallow(value) == Ty::UNIT && !matches!(c.i.shape_of(result), TyKind::Fallible(..)) {
                    result = Ty::UNIT; // the value isn't wanted
                }
                c.convert(tail_of(body), result, ret, false);
                result = ret;
            }
            c.i.make(TyKind::Fn(types.into(), result))
        })
    }

    // ---- Operators --------------------------------------------------------

    /// Without refinements and pointers: what arithmetic works on.
    fn plain(&mut self, t: Ty) -> Ty {
        let t = self.pointee(t);
        if let TyKind::Refined(base, ..) = self.i.kind(t) { base } else { t }
    }

    /// The wider of two number types, or None if neither fits in the other.
    fn same_number(&mut self, a: Ty, b: Ty) -> Option<Ty> {
        if self.i.unify(a, b) || self.i.converts(b, a, false) {
            Some(a)
        } else if self.i.converts(a, b, false) {
            Some(b)
        } else {
            None
        }
    }

    fn unary(&mut self, e: &Expr, op: UnaryOp, a: &Expr, want: Want) -> Ty {
        match op {
            UnaryOp::Not => {
                self.condition(e);
                Ty::BOOL
            }
            UnaryOp::Alloc => {
                let hint = match self.hint(want).map(|t| self.i.kind(t)) {
                    Some(TyKind::RegionPtr(t)) => Want::Type(t),
                    _ => Want::Any,
                };
                let t = self.check(a, hint);
                self.handled(t, a.span);
                self.i.make(TyKind::RegionPtr(t))
            }
            UnaryOp::Deref => {
                let t = self.check(a, Want::Any);
                match self.i.shape_of(t) {
                    TyKind::RawPtr(_, to) => {
                        self.needs_trust(e.span, "reading a raw pointer");
                        if let TyKind::Adt(id, _) = self.i.shape_of(to)
                            && self.i.p.adt(id).decl.like_c
                            && matches!(self.i.p.shape(id), Shape::Opaque)
                        {
                            let shown = self.i.show(to);
                            self.error(e.span, format!("only C knows what is in a `{shown}`, so it can't be read here"));
                            return Ty::ERROR;
                        }
                        to
                    }
                    TyKind::RegionPtr(to) => to,
                    TyKind::Error => t,
                    _ => {
                        let shown = self.i.show(t);
                        self.error(e.span, format!("`*` needs a pointer, found `{shown}`"));
                        Ty::ERROR
                    }
                }
            }
            UnaryOp::Neg => {
                let count = self.literals.len();
                let t = self.check(a, want);
                if matches!(a.kind, ExprKind::Int(..)) && self.literals.len() > count {
                    let l = self.literals.last_mut().unwrap();
                    l.negative = true;
                    l.span = e.span;
                }
                let t = self.plain(t);
                if let TyKind::Int(i) = self.i.kind(t)
                    && !i.signed
                {
                    let shown = self.i.show(t);
                    // A literal is reported by the check of its range.
                    if !matches!(a.kind, ExprKind::Int(..)) {
                        self.error(e.span, format!("`{shown}` has no negative values"));
                    }
                } else if !matches!(a.kind, ExprKind::Int(..)) {
                    self.need_operator(t, "Neg", e.span);
                }
                t
            }
            UnaryOp::BitNot => {
                let t = self.check(a, want);
                let t = self.plain(t);
                self.need(t, "BitXor", e.span);
                t
            }
        }
    }

    fn need_operator(&mut self, t: Ty, ability: &str, span: Span) {
        self.need(t, ability, span)
    }

    fn binary(&mut self, span: Span, op: BinaryOp, a: &Expr, b: &Expr, want: Want) -> Ty {
        // For `a < b` the wanted type is that of the result, not the operands.
        let operand = if op.is_comparison() || matches!(want, Want::Discard) { Want::Any } else { want };
        let left = self.check(a, operand);
        self.handled(left, a.span);
        self.operate(span, op, left, a.span, b, operand)
    }

    fn operate(&mut self, span: Span, op: BinaryOp, left: Ty, left_span: Span, b: &Expr, want: Want) -> Ty {
        use BinaryOp::*;
        let l = self.plain(left);
        if matches!(op, Shl | Shr) {
            // The amount can have any integer type.
            let r = self.check(b, Want::Any);
            let r = self.plain(r);
            self.need(l, "Integer", left_span);
            self.need(r, "Integer", b.span);
            return l;
        }
        let hint = match self.i.kind(l) {
            TyKind::Infer(_) => want,
            _ => Want::Type(l),
        };
        let r = self.check(b, hint);
        self.handled(r, b.span);
        let r = self.plain(r);
        if l == Ty::ERROR || r == Ty::ERROR {
            return if op.is_comparison() { Ty::BOOL } else { Ty::ERROR };
        }
        let Some(t) = self.same_number(l, r) else {
            let (x, y) = (self.i.show(l), self.i.show(r));
            let message = format!("`{}` can't combine `{x}` and `{y}`", op.symbol());
            if matches!(self.i.kind(l), TyKind::Int(_) | TyKind::Float(_)) && matches!(self.i.kind(r), TyKind::Int(_) | TyKind::Float(_)) {
                self.error_help(span, message, format!("convert one of them, as in `{x}(...)`"));
            } else if self.i.is_option(l).is_some() || self.i.is_option(r).is_some() {
                self.error_help(span, message, "the value may be `None`; take it out first, as in `value else 0`");
            } else {
                self.error(span, message);
            }
            return if op.is_comparison() { Ty::BOOL } else { Ty::ERROR };
        };
        if op.is_comparison() {
            if let TyKind::Simd(_, lanes) = self.i.shape_of(t) {
                return self.i.make(TyKind::Mask(lanes));
            }
            let float = matches!(self.i.shape_of(t), TyKind::Float(_));
            if matches!(op, Eq | Ne) {
                self.need(t, "Eq", span);
            } else if !float && !matches!(self.i.shape_of(t), TyKind::Infer(_)) {
                self.need(t, "Ord", span);
            } else if !float {
                self.need(t, "Eq", span);
            }
            return Ty::BOOL;
        }
        let ability = match op {
            Add => "Add",
            Sub => "Sub",
            Mul => "Mul",
            Div => "Div",
            Rem => "Rem",
            BitAnd => "BitAnd",
            BitOr => "BitOr",
            _ => "BitXor",
        };
        let is_text = t == Ty::STR || self.i.is_std(t, "String").is_some();
        if op == Add && is_text {
            self.error_help(span, "text can't be joined with `+`", "use `\"{a}{b}\"`, or `push_str` on a `String`");
            return Ty::ERROR;
        }
        self.need_operator(t, ability, span);
        t
    }

    fn needs_trust(&mut self, span: Span, what: &str) {
        if !self.frame().trust {
            self.error_help(
                span,
                format!("{what} is only allowed inside `trust`"),
                "write `trust \"why this is safe\" { ... }`",
            );
        }
    }

    // ---- Places -----------------------------------------------------------

    fn place(&mut self, e: &Expr) -> Place {
        match &e.kind {
            ExprKind::Name(name) => {
                if let Some(l) = self.local(name) {
                    if l.mutable {
                        return Place::Mutable;
                    }
                    return Place::Fixed(format!("`{name}` can't be changed"), Some(l.fix.into()));
                }
                match self.i.p.lookup(self.i.env.module, name) {
                    Some(Def::Const(c)) => {
                        let d = self.i.p.consts[c.0 as usize].decl.clone();
                        // Using a `static var` at all already needs `trust`.
                        if d.mutable {
                            return Place::Mutable;
                        }
                        let help = "use an `Atomic` or a `Mutex` for shared data that changes";
                        Place::Fixed(format!("`{name}` can't be changed"), Some(help.into()))
                    }
                    _ => Place::Temporary,
                }
            }
            ExprKind::Field { base, .. } | ExprKind::Index { base, .. } | ExprKind::Unary(UnaryOp::Deref, base) => {
                let base_ty = self.types.get(&base.id).copied().unwrap_or(Ty::ERROR);
                match self.i.shape_of(base_ty) {
                    TyKind::RegionPtr(_) => Place::Fixed(
                        "data behind a `^` pointer can't be changed".into(),
                        Some("put a `RegionCell` in the part that has to change".into()),
                    ),
                    TyKind::RawPtr(true, _) => Place::Mutable,
                    TyKind::RawPtr(false, _) => {
                        Place::Fixed("data behind a `*T` pointer can't be changed".into(), Some("use `*var T`".into()))
                    }
                    _ => self.place(base),
                }
            }
            _ => Place::Temporary,
        }
    }

    fn must_be_mutable(&mut self, e: &Expr) {
        if let ExprKind::Tuple(parts) = &e.kind {
            return parts.iter().for_each(|p| self.must_be_mutable(p));
        }
        let place = self.place(e);
        self.report_fixed(place, e.span);
    }

    fn report_fixed(&mut self, place: Place, span: Span) {
        if let Place::Fixed(message, help) = place {
            match help {
                Some(help) => self.error_help(span, message, help),
                None => self.error(span, message),
            }
        }
    }

    // ---- Names and paths --------------------------------------------------

    fn const_type(&mut self, c: ConstId) -> Ty {
        match self.i.p.consts[c.0 as usize].ty {
            Some(t) => t,
            None => check_const(self.i.p, c, self.locals),
        }
    }

    /// Result and error type of a function, inferring them if needed.
    fn result_of(&mut self, f: FnId) -> (Ty, Ty) {
        let sig = self.i.p.func(f).sig.clone();
        match (sig.ret, sig.errors) {
            (Some(ret), Some(errors)) => (ret, errors),
            _ => check_fn(self.i.p, f, self.locals),
        }
    }

    /// A variant of the type that is expected here.
    fn expected_variant(&mut self, name: &str, want: Want) -> Option<(Ty, usize)> {
        let Want::Type(t) = want else { return None };
        let mut t = self.i.shallow(t);
        if let TyKind::Fallible(of, _) = self.i.kind(t) {
            t = self.i.shallow(of);
        }
        for m in self.i.error_members(t) {
            let m = self.pointee(m);
            if let TyKind::Adt(id, _) = self.i.kind(m)
                && let Shape::Variants(vs) = self.i.p.shape(id)
                && let Some(i) = vs.iter().position(|v| &*v.name == name)
            {
                return Some((m, i));
            }
        }
        None
    }

    fn fresh_type(&mut self, id: TypeId, span: Span) -> Ty {
        let params = self.i.p.adt(id).env.params.clone();
        let args: Vec<Ty> = params.iter().map(|_| self.i.fresh(VarKind::General, span)).collect();
        let map: Map = params.iter().copied().zip(args.iter().copied()).collect();
        for p in params.iter() {
            for (a, bound) in self.i.p.param(*p).bounds.clone() {
                let bound = bound.iter().map(|t| self.i.p.types.subst(*t, &map)).collect();
                self.needs.push((map[p], a, bound, span));
            }
        }
        let module = self.i.env.module;
        self.i.p.apply(module, id, args, span)
    }

    fn def_res(&mut self, def: Def) -> Res {
        match def {
            Def::Namespace(_) | Def::Module(_) | Def::Ability(_) => Res::Space(def),
            Def::Type(id) if self.i.p.adt(id).env.params.is_empty() => {
                let module = self.i.env.module;
                Res::Type(self.i.p.apply(module, id, Vec::new(), Span::default()))
            }
            Def::Type(id) => Res::Generic(id),
            Def::Fn(f) => Res::Fn(f, Map::new(), Vec::new()),
            Def::Const(c) => Res::Const(c),
            Def::Builtin(t) => Res::Type(t),
        }
    }

    /// Resolves names, module members, types and associated functions.
    /// None means that `e` is an ordinary value.
    fn resolve(&mut self, e: &Expr, want: Want) -> Option<Res> {
        match &e.kind {
            ExprKind::Name(name) => {
                if self.local(name).is_some() {
                    return None;
                }
                if let Some((t, i)) = self.expected_variant(name, want) {
                    return Some(Res::Variant(t, i));
                }
                if &**name == "Self"
                    && let Some(t) = self.i.env.self_ty
                {
                    return Some(Res::Type(t));
                }
                let env = self.i.env.clone();
                if let Some(p) = self.i.p.param_named(&env, name) {
                    return Some(match self.i.p.param(p).kind {
                        ParamKind::Value(t) => Res::Value(t, Global::Param(p)),
                        _ => Res::Type(self.i.make(TyKind::Param(p))),
                    });
                }
                if let Some(t) = self.i.p.builtin_type(name) {
                    return Some(Res::Type(t));
                }
                let variants = self.i.p.variants_named(env.module, name);
                // The module's own variants come before the prelude's names.
                let module = self.i.p.module(env.module);
                let explicit = module.names.contains_key(name) || module.imports.contains_key(name);
                let def = if explicit || !module.variants.contains_key(name) {
                    self.i.p.lookup(env.module, name)
                } else {
                    None
                };
                // A record type and a variant may share a name; the type wins
                // unless it can't be built itself.
                match def {
                    Some(d) if variants.is_empty() || !matches!(d, Def::Type(id) if matches!(self.i.p.shape(id), Shape::Variants(_))) => {
                        return Some(self.def_res(d));
                    }
                    _ => {}
                }
                match variants.as_slice() {
                    [(id, i)] => Some(Res::Variant(self.fresh_type(*id, e.span), *i)),
                    [] => {
                        let help = self.scoped_suggestion(name);
                        let message = format!("unknown name `{name}`");
                        match help {
                            Some(h) => self.error_help(e.span, message, h),
                            None => self.error(e.span, message),
                        }
                        Some(Res::Error)
                    }
                    [(first, _), ..] => {
                        let owner = self.i.p.adt(*first).name.clone();
                        self.error_help(
                            e.span,
                            format!("several types have a variant `{name}`"),
                            format!("say which one, as in `{owner}.{name}`"),
                        );
                        Some(Res::Error)
                    }
                }
            }
            ExprKind::Field { base, name, optional: false } => match self.resolve(base, Want::Any)? {
                Res::Space(def) => {
                    let module = self.i.env.module;
                    match self.i.p.member(module, &def, &name.text) {
                        Some(d) => Some(self.def_res(d)),
                        None => {
                            let message = format!("there is no public item named `{}` here", name.text);
                            let names = match &def {
                                Def::Module(m) => self.i.p.module(*m).names.keys().cloned().collect(),
                                _ => Vec::new(),
                            };
                            match Program::suggest(&name.text, names.iter()) {
                                Some(h) => self.error_help(name.span, message, h),
                                None => self.error(name.span, message),
                            }
                            Some(Res::Error)
                        }
                    }
                }
                Res::Type(t) => Some(self.associated(t, name)),
                Res::Generic(id) => {
                    let t = self.fresh_type(id, base.span);
                    Some(self.associated(t, name))
                }
                Res::Error => Some(Res::Error),
                // A field or method of a value
                Res::Const(_) | Res::Value(..) | Res::Fn(..) | Res::Variant(..) => None,
            },
            ExprKind::Index { base, args } => match self.resolve(base, Want::Any)? {
                Res::Generic(id) => {
                    let args: Vec<Ty> = args.iter().map(|a| self.type_argument(a)).collect();
                    let module = self.i.env.module;
                    Some(Res::Type(self.i.p.apply(module, id, args, e.span)))
                }
                Res::Fn(f, map, _) => {
                    let args = args.iter().map(|a| self.type_argument(a)).collect();
                    Some(Res::Fn(f, map, args))
                }
                Res::Type(t) => {
                    let shown = self.i.show(t);
                    self.error(e.span, format!("`{shown}` takes no type arguments"));
                    Some(Res::Error)
                }
                Res::Error => Some(Res::Error),
                _ => None,
            },
            _ => None,
        }
    }

    fn scoped_suggestion(&self, name: &str) -> Option<String> {
        let locals: Vec<Rc<str>> = self.scopes.iter().flatten().map(|l| l.name.clone()).collect();
        Program::suggest(name, locals.iter()).or_else(|| self.i.p.suggest_name(self.i.env.module, name))
    }

    /// `T.name`
    fn associated(&mut self, t: Ty, name: &Name) -> Res {
        let t = self.i.shallow(t);
        if t == Ty::ERROR {
            return Res::Error;
        }
        if let TyKind::Adt(id, _) = self.i.kind(t)
            && let Shape::Variants(vs) = self.i.p.shape(id)
            && let Some(i) = vs.iter().position(|v| v.name == name.text)
        {
            return Res::Variant(t, i);
        }
        if let Some((f, map)) = self.i.function_of(t, &name.text, false) {
            return Res::Fn(f, map, Vec::new());
        }
        if matches!(self.i.kind(t), TyKind::Int(_) | TyKind::Float(_)) && matches!(&*name.text, "MAX" | "MIN") {
            return Res::Value(t, Global::Limit { max: &*name.text == "MAX" });
        }
        for (i, c) in self.i.p.method_consts.get(&name.text).cloned().unwrap_or_default() {
            let pattern = self.i.p.impl_(i).ty;
            let params = self.i.p.impl_(i).env.params.clone();
            let ty = self.const_type(c);
            let map = self.i.instantiate(&params, Span::default());
            let pattern = self.i.p.types.subst(pattern, &map);
            if self.i.unify(pattern, t) && self.i.bounds_hold(&params, &map) {
                return Res::Value(self.i.p.types.subst(ty, &map), Global::Const(c, type_args(&map)));
            }
        }
        for a in 0..self.i.p.abilities.len() as u32 {
            let info = self.i.p.ability(AbilityId(a));
            let (Some(ty), self_param) = (info.consts.get(&name.text).copied(), info.self_param) else { continue };
            if let Some(mut map) = self.i.ability_arguments(t, AbilityId(a)) {
                map.insert(self_param, t);
                return Res::Value(self.i.p.types.subst(ty, &map), Global::AbilityConst(AbilityId(a), name.text.clone(), t));
            }
        }
        let shown = self.i.show(t);
        if &*name.text == "info" && matches!(self.i.kind(t), TyKind::Param(_)) {
            self.error(name.span, "compile-time reflection (`T.info`) isn't supported yet");
            return Res::Error;
        }
        let mut known: Vec<Rc<str>> = self.i.p.methods.keys().cloned().collect();
        if let TyKind::Adt(id, _) = self.i.kind(t)
            && let Shape::Variants(vs) = self.i.p.shape(id)
        {
            known.extend(vs.iter().map(|v| v.name.clone()));
        }
        let message = format!("`{shown}` has nothing named `{}`", name.text);
        match Program::suggest(&name.text, known.iter()) {
            Some(h) => self.error_help(name.span, message, h),
            None => self.error(name.span, message),
        }
        Res::Error
    }

    fn type_argument(&mut self, a: &IndexArg) -> Ty {
        match a {
            IndexArg::Type(t) => self.env_type(t),
            IndexArg::Expr(e) => match as_type(e) {
                Some(t) => self.env_type(&t),
                None => {
                    self.error(e.span, "expected a type here");
                    Ty::ERROR
                }
            },
        }
    }

    fn path_or_value(&mut self, e: &Expr, want: Want) -> Ty {
        let found = self.resolve(e, want);
        if found.is_some() {
            self.facts.globals.insert(e.id);
        }
        match &found {
            Some(Res::Const(_) | Res::Value(..)) => {
                self.facts.statics.insert(e.id);
            }
            Some(Res::Fn(f, ..)) => {
                self.facts.functions.insert(e.id, *f);
            }
            _ => {}
        }
        let global = match &found {
            Some(Res::Const(c)) => Some(Global::Const(*c, Rc::new([]))),
            Some(Res::Value(_, g)) => Some(g.clone()),
            Some(Res::Variant(_, i)) => Some(Global::Variant(*i as u32)),
            _ => None,
        };
        if let Some(g) = global {
            self.facts.resolved.insert(e.id, g);
        }
        match found {
            Some(Res::Error) => Ty::ERROR,
            Some(Res::Const(c)) => {
                if self.i.p.consts[c.0 as usize].decl.mutable {
                    self.needs_trust(e.span, "using a `static var`");
                }
                self.const_type(c)
            }
            Some(Res::Value(t, _)) => t,
            Some(Res::Variant(t, i)) => {
                let fields = self.variant_fields(t, i);
                self.prefer(t, want);
                if !fields.is_empty() {
                    let names: Vec<String> = fields.iter().map(|f| f.name.to_string()).collect();
                    self.error(e.span, format!("this variant needs its fields: `({})`", names.join(", ")));
                }
                t
            }
            Some(Res::Fn(f, map, explicit)) => self.function_value(f, map, &explicit, e),
            Some(Res::Type(_) | Res::Generic(_)) => {
                self.error(e.span, "this is a type, but a value is needed here");
                Ty::ERROR
            }
            Some(Res::Space(def)) => {
                let what = if matches!(def, Def::Ability(_)) { "an ability" } else { "a module" };
                self.error(e.span, format!("this is {what}, but a value is needed here"));
                Ty::ERROR
            }
            None => match &e.kind {
                ExprKind::Name(name) => self.local(name).map_or(Ty::ERROR, |l| l.ty),
                ExprKind::Field { base, name, optional } => {
                    let t = self.check(base, Want::Any);
                    self.field(t, base, name, *optional)
                }
                ExprKind::Index { base, args } => self.index(e, base, args),
                _ => unreachable!("resolve only returns None for these"),
            },
        }
    }

    /// `x.subscript(i)` isn't a way to write `x[i]`.
    fn not_by_name(&mut self, f: FnId, span: Span) {
        if self.i.p.func(f).decl.subscript {
            self.error_help(span, "a `subscript` can't be called by its name", "write `x[...]`");
        }
    }

    /// A function used as a value.
    fn function_value(&mut self, f: FnId, mut map: Map, explicit: &[Ty], e: &Expr) -> Ty {
        let sig = self.i.p.func(f).sig.clone();
        self.not_by_name(f, e.span);
        if sig.uses_trust {
            // Whoever calls it later doesn't know that it is unsafe.
            self.needs_trust(e.span, &format!("using `{}` as a value", sig.name));
        }
        self.generic_arguments(&sig, &mut map, explicit, e.span);
        self.facts.resolved.insert(e.id, Global::Fn(f, type_args(&map)));
        let (ret, errors) = self.result_of(f);
        let mut params: Vec<(Convention, Ty)> = Vec::new();
        if let (Some(c), Some(t)) = (sig.self_convention, self.i.p.func(f).env.self_ty) {
            params.push((c, t));
        }
        params.extend(sig.params.iter().map(|p| (p.convention, p.ty)));
        let ret = if errors == Ty::NEVER { ret } else { self.i.make(TyKind::Fallible(ret, errors)) };
        let ty = self.i.make(TyKind::Fn(params.into(), ret));
        self.i.p.types.subst(ty, &map)
    }

    fn generic_arguments(&mut self, sig: &FnSig, map: &mut Map, explicit: &[Ty], span: Span) {
        let own: Vec<ParamId> = sig.generics[sig.outer..].iter().copied().filter(|p| self.i.p.param(*p).kind != ParamKind::Effect).collect();
        if explicit.len() > own.len() {
            let (a, b) = (plural(own.len(), "type argument"), explicit.len());
            self.error(span, format!("`{}` takes {a}, found {b}", sig.name));
        }
        for (i, p) in own.iter().enumerate() {
            let t = match explicit.get(i) {
                Some(t) => *t,
                None => self.i.fresh(VarKind::General, span),
            };
            map.insert(*p, t);
        }
        for p in sig.generics.iter() {
            if self.i.p.param(*p).kind == ParamKind::Effect {
                map.insert(*p, Ty::ERROR);
                continue;
            }
            let t = *map.entry(*p).or_insert(Ty::ERROR);
            // Those of the block around it already hold.
            if own.contains(p) {
                for (a, args) in self.i.p.param(*p).bounds.clone() {
                    let args = args.iter().map(|t| self.i.p.types.subst(*t, map)).collect();
                    self.needs.push((t, a, args, span));
                }
            }
        }
    }

    // ---- Fields and indexes -----------------------------------------------

    fn field(&mut self, t: Ty, base: &Expr, name: &Name, optional: bool) -> Ty {
        self.handled(t, base.span);
        if optional {
            let Some(inner) = self.i.is_option(t) else {
                if self.i.shallow(t) != Ty::ERROR {
                    self.error(base.span, "`?.` needs an optional value on its left");
                }
                return Ty::ERROR;
            };
            let t = self.field(inner, base, name, false);
            return if self.i.is_option(t).is_some() { t } else { self.i.option(t) };
        }
        let mut hidden = false;
        for step in self.i.steps(t) {
            let found = match self.i.kind(step.ty) {
                TyKind::Error => return Ty::ERROR,
                TyKind::Infer(v) if self.i.vars[v as usize].kind == VarKind::General => {
                    self.error_help(base.span, "the type of this must be known here", "write it, as in `(x: T) => ...`");
                    return Ty::ERROR;
                }
                // `5.s`, `200.ms`
                TyKind::Int(_) | TyKind::Infer(_) if matches!(&*name.text, "s" | "ms" | "us" | "ns") => {
                    Some(self.i.std_type("std.time", "Duration", &[]))
                }
                TyKind::Slice(_) | TyKind::Array(..) | TyKind::Str if &*name.text == "len" => Some(Ty::USIZE),
                TyKind::Tuple(ts) => name.text.parse::<usize>().ok().and_then(|i| ts.get(i).copied()),
                TyKind::Adt(id, args) => match self.i.p.shape(id) {
                    Shape::Record(fields) => {
                        let env = &self.i.p.adt(id).env;
                        let (params, foreign) = (env.params.clone(), env.module != self.i.env.module);
                        let field = fields.iter().find(|f| f.name == name.text);
                        hidden |= foreign && field.is_some_and(|f| !f.exported);
                        field.filter(|f| f.exported || !foreign).map(|f| {
                            let map = params.iter().copied().zip(args.iter().copied()).collect();
                            self.i.p.types.subst(f.ty, &map)
                        })
                    }
                    _ => None,
                },
                _ => None,
            };
            if let Some(t) = found {
                if step.raw {
                    self.needs_trust(name.span, "reading through a raw pointer");
                }
                return t;
            }
        }
        let shown = self.i.show(t);
        if hidden {
            self.error(name.span, format!("the field `{}` of `{shown}` is private", name.text));
        } else if self.i.find_method(t, &name.text).is_some() {
            self.error_help(name.span, format!("`{}` is a method", name.text), format!("call it: `.{}(...)`", name.text));
        } else if let Some(of) = self.i.is_option(t) {
            let of = self.i.show(of);
            let help = format!("the value may be `None`; use `?.{}` or take the `{of}` out first", name.text);
            self.error_help(name.span, format!("`{shown}` has no field `{}`", name.text), help);
        } else {
            let mut known: Vec<Rc<str>> = Vec::new();
            for step in self.i.steps(t) {
                if let TyKind::Adt(id, _) = self.i.kind(step.ty)
                    && let Shape::Record(fields) = self.i.p.shape(id)
                {
                    known.extend(fields.iter().map(|f| f.name.clone()));
                }
            }
            let message = format!("`{shown}` has no field `{}`", name.text);
            match Program::suggest(&name.text, known.iter()) {
                Some(h) => self.error_help(name.span, message, h),
                None => self.error(name.span, message),
            }
        }
        Ty::ERROR
    }

    fn index(&mut self, e: &Expr, base: &Expr, args: &[IndexArg]) -> Ty {
        let t = self.check(base, Want::Any);
        self.handled(t, base.span);
        let mut values = Vec::new();
        for a in args {
            match a {
                IndexArg::Expr(e) => values.push(e.clone()),
                IndexArg::Type(t) => {
                    self.error(t.span, "expected an index, found a type");
                    return Ty::ERROR;
                }
            }
        }
        for step in self.i.steps(t) {
            if step.ty == Ty::ERROR {
                return Ty::ERROR;
            }
            let elem = self.i.element(step.ty);
            let is_text = step.ty == Ty::STR;
            if elem.is_some() || is_text {
                let [index] = values.as_slice() else {
                    self.error(e.span, "exactly one index is needed here");
                    return Ty::ERROR;
                };
                if step.raw {
                    self.needs_trust(e.span, "reading through a raw pointer");
                }
                if matches!(index.kind, ExprKind::Range { .. }) {
                    let range = self.i.std_type("core.prelude", "Range", &[Ty::USIZE]);
                    self.check_to(index, range, false);
                    return match elem {
                        Some(e) => self.i.make(TyKind::Slice(e)),
                        None => Ty::STR,
                    };
                }
                let found = self.check(index, Want::Type(Ty::USIZE));
                if self.i.is_std(found, "Range").is_some() {
                    return elem.map_or(Ty::STR, |e| self.i.make(TyKind::Slice(e)));
                }
                if is_text {
                    self.error_help(e.span, "text can't be indexed by one position", "use a range such as `s[0..<1]`, or `.chars()`");
                    return Ty::ERROR;
                }
                if !self.i.converts(found, Ty::USIZE, false) {
                    let shown = self.i.show(found);
                    self.error_help(index.span, format!("an index must be a `usize`, found `{shown}`"), "convert it with `usize(...)`");
                }
                return elem.unwrap();
            }
            if let Some((f, map)) = self.i.function_of(step.ty, "subscript", true) {
                let sig = self.i.p.func(f).sig.clone();
                if sig.params.len() != values.len() {
                    let message = format!("this needs {}, found {}", plural(sig.params.len(), "index"), values.len());
                    self.error(e.span, message);
                    return Ty::ERROR;
                }
                let mut params = vec![ParamFact { convention: Convention::Read, ty: step.ty, declared: step.ty }];
                for (p, v) in sig.params.iter().zip(&values) {
                    let ty = self.i.p.types.subst(p.ty, &map);
                    self.check_to(v, ty, true);
                    params.push(ParamFact { convention: p.convention, ty, declared: p.ty });
                }
                let args = (1..params.len()).map(Some).collect();
                self.facts.calls.insert(e.id, CallFact { callee: Callee::Fn(f), params, receiver: true, args, types: type_args(&map), variant: None, optional: false });
                return self.i.p.types.subst(sig.ret.unwrap_or(Ty::ERROR), &map);
            }
        }
        let shown = self.i.show(t);
        self.error(e.span, format!("a value of type `{shown}` can't be indexed"));
        Ty::ERROR
    }

    // ---- Calls ------------------------------------------------------------

    /// Uses the expected type to fill in type arguments, when it fits.
    fn prefer(&mut self, ty: Ty, want: Want) {
        if let Some(hint) = self.hint(want) {
            // `Own[Circle]` still has to become `Own[any Shape]` afterwards.
            let full = self.i.full(hint);
            if !self.i.p.types.contains(full, &|k| matches!(k, TyKind::Any(..))) {
                self.i.unify(ty, hint);
            }
        }
    }

    fn call(&mut self, e: &Expr, callee: &Expr, args: &[Arg], want: Want) -> Ty {
        match self.resolve(callee, want) {
            Some(Res::Error) => {
                for a in args {
                    self.check(&a.value, Want::Any);
                }
                Ty::ERROR
            }
            Some(Res::Fn(f, map, explicit)) => self.call_function(e, f, map, &explicit, None, args, want),
            Some(Res::Variant(t, i)) => {
                let fields = self.variant_fields(t, i);
                self.prefer(t, want);
                if fields.is_empty() {
                    self.error_help(e.span, "this variant has no fields", "write it without `( )`");
                    return t;
                }
                let declared = self.declared_fields(t, Some(i));
                self.construct(e, t, &fields, &declared, args, Some(i as u32))
            }
            Some(Res::Type(t)) => self.call_type(e, t, args, want),
            Some(Res::Generic(id)) => {
                let t = self.fresh_type(id, callee.span);
                self.call_type(e, t, args, want)
            }
            Some(Res::Const(_) | Res::Value(..)) => {
                let t = self.check(callee, Want::Any);
                self.call_value(e, t, args)
            }
            Some(Res::Space(_)) => {
                self.error(callee.span, "this isn't a function");
                Ty::ERROR
            }
            None => {
                // `x.f(...)` or `x.f[T](...)`
                let (target, explicit) = match &callee.kind {
                    ExprKind::Index { base, args } if matches!(base.kind, ExprKind::Field { .. }) => (&**base, Some(args)),
                    _ => (callee, None),
                };
                if let ExprKind::Field { base, name, optional } = &target.kind {
                    return self.call_method(e, callee, base, name, *optional, explicit, args, want);
                }
                let t = self.check(callee, Want::Any);
                self.call_value(e, t, args)
            }
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn call_method(
        &mut self,
        e: &Expr,
        callee: &Expr,
        base: &Expr,
        name: &Name,
        optional: bool,
        explicit: Option<&Vec<IndexArg>>,
        args: &[Arg],
        want: Want,
    ) -> Ty {
        let base_ty = self.check(base, Want::Any);
        self.handled(base_ty, base.span);
        let mut t = match self.i.shape_of(base_ty) {
            TyKind::Error | TyKind::Fallible(..) => {
                for a in args {
                    self.check(&a.value, Want::Any);
                }
                return Ty::ERROR;
            }
            _ => base_ty,
        };
        if optional {
            match self.i.is_option(t) {
                Some(of) => t = of,
                None => {
                    self.error(base.span, "`?.` needs an optional value on its left");
                    return Ty::ERROR;
                }
            }
        }
        if let TyKind::Infer(v) = self.i.shape_of(t)
            && self.i.vars[v as usize].kind == VarKind::General
        {
            self.error_help(base.span, "the type of this must be known here", "write it, as in `(x: T) => ...`");
            return Ty::ERROR;
        }
        if matches!(self.i.shape_of(t), TyKind::Infer(_)) {
            self.number_calls.push((e.id, name.clone(), t));
        }
        let result = if let Some(m) = self.i.find_method(t, &name.text) {
            if m.step.raw {
                self.needs_trust(name.span, "reading through a raw pointer");
            }
            let explicit: Vec<Ty> = explicit.into_iter().flatten().map(|a| self.type_argument(a)).collect();
            self.call_function(e, m.f, m.map, &explicit, Some((base, m.step)), args, want)
        } else if self.has_field(t, &name.text) {
            let t = self.check(callee, Want::Any);
            self.call_value(e, t, args)
        } else if let Some(Def::Fn(f)) = self.i.p.lookup(self.i.env.module, &name.text)
            && self.i.p.func(f).sig.params.len() > args.len()
        {
            // `x.f(y)` is `f(x, y)` for any function in scope.
            let explicit: Vec<Ty> = explicit.into_iter().flatten().map(|a| self.type_argument(a)).collect();
            let step = Step { ty: t, through: Through::Direct, raw: false };
            self.call_function(e, f, Map::new(), &explicit, Some((base, step)), args, want)
        } else {
            let shown = self.i.show(t);
            let mut known: Vec<Rc<str>> = Vec::new();
            for n in self.i.p.methods.keys().chain(self.i.p.ability_methods.keys()).cloned().collect::<Vec<_>>() {
                if self.i.probe(|i| i.find_method(t, &n).is_some()) {
                    known.push(n);
                }
            }
            known.sort();
            let message = format!("`{shown}` has no method `{}`", name.text);
            let help = if self.i.probe(|i| i.function_of(t, &name.text, false).is_some()) {
                Some(format!("it has no `self`, so it belongs to the type: `{shown}.{}(...)`", name.text))
            } else if let Some(of) = self.i.is_option(t)
                && self.i.probe(|i| i.find_method(of, &name.text).is_some())
            {
                Some(format!("the value may be `None`; use `?.{}(...)` or take it out first", name.text))
            } else {
                Program::suggest(&name.text, known.iter())
            };
            match help {
                Some(h) => self.error_help(name.span, message, h),
                None => self.error(name.span, message),
            }
            for a in args {
                self.check(&a.value, Want::Any);
            }
            return Ty::ERROR;
        };
        if optional && let Some(c) = self.facts.calls.get_mut(&e.id) {
            c.optional = true;
        }
        if !optional || self.i.is_option(result).is_some() { result } else { self.i.option(result) }
    }

    fn has_field(&mut self, t: Ty, name: &str) -> bool {
        self.i.steps(t).into_iter().any(|s| match self.i.kind(s.ty) {
            TyKind::Adt(id, _) => matches!(self.i.p.shape(id), Shape::Record(fs) if fs.iter().any(|f| &*f.name == name)),
            TyKind::Tuple(ts) => name.parse::<usize>().is_ok_and(|i| i < ts.len()),
            _ => false,
        })
    }

    /// Calls a closure or another function value.
    fn call_value(&mut self, e: &Expr, t: Ty, args: &[Arg]) -> Ty {
        match self.i.shape_of(t) {
            TyKind::Fn(params, ret) => {
                let slots: Vec<Slot> = params
                    .iter()
                    .enumerate()
                    .map(|(i, (c, t))| Slot { name: i.to_string().into(), label: None, ty: *t, convention: *c, optional: false })
                    .collect();
                let args = self.arguments(e.span, &slots, args, false, "this function");
                let params = slots.iter().map(|s| ParamFact { convention: s.convention, ty: s.ty, declared: s.ty }).collect();
                self.facts.calls.insert(e.id, CallFact { callee: Callee::Value, params, receiver: false, args, types: Rc::new([]), variant: None, optional: false });
                ret
            }
            TyKind::Error => Ty::ERROR,
            _ => {
                let shown = self.i.show(t);
                self.error(e.span, format!("a value of type `{shown}` can't be called"));
                Ty::ERROR
            }
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn call_function(
        &mut self,
        e: &Expr,
        f: FnId,
        mut map: Map,
        explicit: &[Ty],
        receiver: Option<(&Expr, Step)>,
        args: &[Arg],
        want: Want,
    ) -> Ty {
        let sig = self.i.p.func(f).sig.clone();
        self.not_by_name(f, e.span);
        let (ret, errors) = self.result_of(f);
        self.generic_arguments(&sig, &mut map, explicit, e.span);
        if sig.uses_trust {
            self.needs_trust(e.span, &format!("calling `{}`", sig.name));
        }
        let ret = self.i.p.types.subst(ret, &map);
        self.prefer(ret, want);

        let mut slots: Vec<Slot> = Vec::new();
        if let (Some(convention), Some(ty)) = (sig.self_convention, self.i.p.func(f).env.self_ty) {
            slots.push(Slot { name: "self".into(), label: None, ty, convention, optional: false });
        }
        slots.extend(sig.params.iter().map(|p| Slot {
            name: p.name.clone(),
            label: p.label.clone(),
            ty: p.ty,
            convention: p.convention,
            optional: p.has_default,
        }));
        let mut params = Vec::new();
        for s in &mut slots {
            let declared = s.ty;
            s.ty = self.i.p.types.subst(s.ty, &map);
            params.push(ParamFact { convention: s.convention, ty: s.ty, declared });
        }
        let has_receiver = receiver.is_some();
        if let Some((base, step)) = receiver {
            let first = slots.remove(0);
            self.convert(base.span, step.ty, first.ty, true);
            if first.convention == Convention::Edit {
                match step.through {
                    Through::Direct => self.must_be_mutable(base),
                    Through::RawMutable => {}
                    Through::ReadOnly => {
                        self.error(base.span, format!("`{}` changes its value, but this pointer is read-only", sig.name));
                    }
                }
            }
        }
        let mut args = self.arguments(e.span, &slots, args, sig.projects, &format!("`{}`", sig.name));
        args.iter_mut().flatten().for_each(|i| *i += has_receiver as usize);
        self.facts.calls.insert(e.id, CallFact { callee: Callee::Fn(f), params, receiver: has_receiver, args, types: type_args(&map), variant: None, optional: false });
        let errors = self.i.p.types.subst(errors, &map);
        if self.i.shallow(errors) == Ty::NEVER { ret } else { self.i.make(TyKind::Fallible(ret, errors)) }
    }

    /// Pairs arguments with parameters and checks each one.
    /// Returns the slot of each argument.
    fn arguments(&mut self, span: Span, slots: &[Slot], args: &[Arg], projects: bool, what: &str) -> Vec<Option<usize>> {
        let mut taken = vec![None; args.len()];
        let mut given: Vec<Option<&Arg>> = vec![None; slots.len()];
        let mut extra = 0;
        for (n, a) in args.iter().enumerate() {
            if a.spread {
                self.error(a.value.span, "`..` is only possible when building a record");
                self.check(&a.value, Want::Any);
                continue;
            }
            let i = match &a.label {
                Some(l) => {
                    let found = slots.iter().position(|s| *s.label.as_ref().unwrap_or(&s.name) == l.text);
                    if found.is_none() {
                        let message = format!("{what} has no parameter `{}`", l.text);
                        let outside = slots.iter().find(|s| s.name == l.text).and_then(|s| s.label.clone());
                        let known: Vec<Rc<str>> = slots.iter().map(|s| s.label.clone().unwrap_or(s.name.clone())).collect();
                        match outside.map(|o| format!("callers write `{o}:`")).or_else(|| Program::suggest(&l.text, known.iter())) {
                            Some(h) => self.error_help(l.span, message, h),
                            None => self.error(l.span, message),
                        }
                        self.check(&a.value, Want::Any);
                        continue;
                    }
                    found
                }
                // The block after a call is always the last parameter.
                None if a.trailing => slots.len().checked_sub(1),
                None => given.iter().position(Option::is_none),
            };
            match i {
                Some(i) if given[i].is_some() => {
                    self.error(a.value.span, format!("`{}` is given twice", slots[i].name));
                }
                Some(i) => {
                    if let (Some(l), None, false) = (&slots[i].label, &a.label, a.trailing) {
                        self.error_help(a.value.span, "this argument needs its label", format!("write `{l}: ...`"));
                    }
                    given[i] = Some(a);
                    taken[n] = Some(i);
                }
                None => {
                    extra += 1;
                    self.check(&a.value, Want::Any);
                }
            }
        }
        let missing: Vec<String> = slots
            .iter()
            .zip(&given)
            .filter(|(s, g)| g.is_none() && !s.optional)
            .map(|(s, _)| format!("`{}`", s.label.as_ref().unwrap_or(&s.name)))
            .collect();
        if extra > 0 {
            self.error(span, format!("{what} takes {}, found {}", plural(slots.len(), "argument"), args.len()));
        } else if !missing.is_empty() {
            let named = slots.iter().all(|s| s.name.parse::<u32>().is_err());
            if named {
                self.error(span, format!("{what} also needs a value for {}", missing.join(", ")));
            } else {
                self.error(span, format!("{what} takes {}, found {}", plural(slots.len(), "argument"), args.len()));
            }
        }
        // Closures last: by then the other arguments have fixed the types of
        // their parameters.
        let pairs: Vec<(&Slot, &Arg)> = slots.iter().zip(given).filter_map(|(s, g)| g.map(|g| (s, g))).collect();
        for closures in [false, true] {
            for (slot, arg) in &pairs {
                if matches!(arg.value.kind, ExprKind::Lambda { .. }) == closures {
                    self.argument(slot, arg, projects);
                }
            }
        }
        taken
    }

    fn argument(&mut self, slot: &Slot, arg: &Arg, projects: bool) {
        let span = arg.value.span;
        if matches!(slot.convention, Convention::Edit | Convention::Out) {
            // The callee writes into the caller's variable, so a number must
            // have exactly this type.
            let found = self.check(&arg.value, Want::Type(slot.ty));
            let from = self.pointee(found);
            let number = |k: TyKind| matches!(k, TyKind::Int(_) | TyKind::Float(_) | TyKind::Refined(..));
            if number(self.i.shape_of(slot.ty)) && number(self.i.shape_of(from)) && !self.i.unify(from, slot.ty) {
                let (a, b) = (self.i.show(slot.ty), self.i.show(from));
                let message = format!("expected a variable of type `{a}`, found `{b}`");
                self.error_help(span, message, "a call that changes a number needs exactly this type");
            } else {
                self.convert(span, found, slot.ty, true);
            }
        } else {
            self.check_to(&arg.value, slot.ty, true);
        }
        match (slot.convention, arg.convention) {
            (Convention::Edit | Convention::Out, Convention::Edit | Convention::Out) => self.must_be_mutable(&arg.value),
            (Convention::Edit | Convention::Out, _) => {
                self.error_help(span, format!("`{}` is changed by this call", slot.name), "write `edit` before the argument");
            }
            (Convention::Read, Convention::Edit) if projects => self.must_be_mutable(&arg.value),
            (Convention::Read | Convention::Move, Convention::Edit | Convention::Out) => {
                self.error_help(span, format!("`{}` isn't changed by this call", slot.name), "remove `edit`");
            }
            (Convention::Read, Convention::Move) => {
                self.error_help(span, format!("`{}` is only read by this call", slot.name), "remove `move`");
            }
            // Whether `move` or `copy` is missing depends on who owns the value,
            // which the ownership checker knows.
            (Convention::Read, Convention::Read) | (Convention::Move, Convention::Read | Convention::Move) => {}
        }
    }

    // ---- Construction and conversion --------------------------------------

    fn variant_fields(&mut self, t: Ty, i: usize) -> Vec<FieldInfo> {
        let TyKind::Adt(id, args) = self.i.shape_of(t) else { return Vec::new() };
        let Shape::Variants(vs) = self.i.p.shape(id) else { return Vec::new() };
        self.instantiate_fields(id, &args, &vs[i].fields)
    }

    fn instantiate_fields(&mut self, id: TypeId, args: &[Ty], fields: &[FieldInfo]) -> Vec<FieldInfo> {
        let map: Map = self.i.p.adt(id).env.params.iter().copied().zip(args.iter().copied()).collect();
        fields.iter().map(|f| FieldInfo { ty: self.i.p.types.subst(f.ty, &map), ..f.clone() }).collect()
    }

    fn declared_fields(&mut self, t: Ty, variant: Option<usize>) -> Vec<Ty> {
        let TyKind::Adt(id, _) = self.i.shape_of(t) else { return Vec::new() };
        match (self.i.p.shape(id), variant) {
            (Shape::Record(fs), _) => fs.iter().map(|f| f.ty).collect(),
            (Shape::Variants(vs), Some(i)) => vs[i].fields.iter().map(|f| f.ty).collect(),
            _ => Vec::new(),
        }
    }

    /// `T(...)`: builds a record or converts a value.
    fn call_type(&mut self, e: &Expr, t: Ty, args: &[Arg], want: Want) -> Ty {
        let t = self.i.shallow(t);
        match self.i.kind(t) {
            TyKind::Error => {
                for a in args {
                    self.check(&a.value, Want::Any);
                }
                Ty::ERROR
            }
            TyKind::Adt(id, targs) => {
                let name = self.i.p.adt(id).name.clone();
                match self.i.p.shape(id) {
                    Shape::Record(fields) => {
                        let foreign = self.i.p.adt(id).env.module != self.i.env.module;
                        if foreign && let Some(f) = fields.iter().find(|f| !f.exported) {
                            let message = format!("`{name}` can't be built here, because its field `{}` is private", f.name);
                            self.error_help(e.span, message, format!("use one of its functions, such as `{name}.new(...)`"));
                            return t;
                        }
                        self.prefer(t, want);
                        let fields = self.instantiate_fields(id, &targs, &fields);
                        let declared = self.declared_fields(t, None);
                        self.construct(e, t, &fields, &declared, args, None)
                    }
                    Shape::Distinct(base) => {
                        if let Some(a) = self.one_argument(e, args) {
                            self.check_to(&a.value, base, false);
                        }
                        t
                    }
                    Shape::Variants(vs) => {
                        let first = vs.first().map_or("Variant".into(), |v| v.name.clone());
                        self.error_help(e.span, format!("`{name}` has several variants"), format!("choose one, as in `{name}.{first}`"));
                        t
                    }
                    _ => {
                        let help = format!("use one of its functions, such as `{name}.new(...)`");
                        self.error_help(e.span, format!("`{name}` can't be built directly"), help);
                        t
                    }
                }
            }
            TyKind::Int(_) | TyKind::Float(_) | TyKind::Char | TyKind::Refined(..) => {
                let Some(a) = self.one_argument(e, args) else { return t };
                let literal = matches!(a.value.kind, ExprKind::Int(..) | ExprKind::Float(..));
                let from = self.check(&a.value, if literal { Want::Type(t) } else { Want::Any });
                self.handled(from, a.value.span);
                if literal && self.i.converts(from, t, false) {
                    return t;
                }
                let mut from = self.plain(from);
                if let TyKind::Adt(id, _) = self.i.kind(from)
                    && let Shape::Distinct(base) = self.i.p.shape(id)
                {
                    from = base;
                }
                let ok = matches!(
                    (self.i.shape_of(from), self.i.kind(t)),
                    (TyKind::Error | TyKind::Never | TyKind::Int(_) | TyKind::Infer(_), _)
                        | (TyKind::Float(_), TyKind::Int(_) | TyKind::Float(_) | TyKind::Refined(..))
                        | (TyKind::Char | TyKind::Bool, TyKind::Int(_) | TyKind::Refined(..))
                );
                if !ok {
                    let (x, y) = (self.i.show(from), self.i.show(t));
                    self.error(e.span, format!("`{x}` can't be converted to `{y}`"));
                }
                t
            }
            _ => {
                let shown = self.i.show(t);
                self.error(e.span, format!("`{shown}` can't be used like a function"));
                Ty::ERROR
            }
        }
    }

    fn one_argument<'a>(&mut self, e: &Expr, args: &'a [Arg]) -> Option<&'a Arg> {
        self.facts.calls.insert(e.id, CallFact { callee: Callee::Convert, params: Vec::new(), receiver: false, args: vec![None], types: Rc::new([]), variant: None, optional: false });
        if let [a] = args { return Some(a) }
        self.error(e.span, format!("a conversion takes 1 argument, found {}", args.len()));
        None
    }

    fn construct(&mut self, e: &Expr, t: Ty, fields: &[FieldInfo], declared: &[Ty], args: &[Arg], variant: Option<u32>) -> Ty {
        let spread = args.iter().any(|a| a.spread);
        let slots: Vec<Slot> = fields
            .iter()
            .map(|f| Slot {
                name: f.name.clone(),
                label: None,
                ty: f.ty,
                convention: Convention::Move,
                optional: f.has_default || spread,
            })
            .collect();
        // `Point(..p, y: 0)`: the other fields come from `p`.
        let mut rest = Vec::new();
        for a in args {
            if a.spread {
                self.check_to(&a.value, t, true);
            } else {
                rest.push(a);
            }
        }
        let shown = self.i.show(t);
        let what = match &e.kind {
            ExprKind::Call { callee, .. } => match &callee.kind {
                ExprKind::Name(n) => format!("`{n}`"),
                ExprKind::Field { name, .. } => format!("`{}`", name.text),
                _ => format!("`{shown}`"),
            },
            _ => format!("`{shown}`"),
        };
        let mut taken = self.arguments_of(e.span, &slots, &rest, &what).into_iter();
        let args = args.iter().map(|a| if a.spread { None } else { taken.next().flatten() }).collect();
        let params = slots.iter().zip(declared);
        let params = params.map(|(s, d)| ParamFact { convention: Convention::Move, ty: s.ty, declared: *d }).collect();
        self.facts.calls.insert(e.id, CallFact { callee: Callee::Construct, params, receiver: false, args, types: Rc::new([]), variant, optional: false });
        t
    }

    fn arguments_of(&mut self, span: Span, slots: &[Slot], args: &[&Arg], what: &str) -> Vec<Option<usize>> {
        let mut taken = Vec::new();
        // The same rules as for calls, on a list without the `..base` part.
        let mut given = vec![false; slots.len()];
        for a in args {
            let i = match &a.label {
                Some(l) => slots.iter().position(|s| s.name == l.text),
                None => given.iter().position(|g| !g),
            };
            taken.push(i);
            match (i, &a.label) {
                (Some(i), _) if !given[i] => {
                    given[i] = true;
                    self.argument(&slots[i], a, false);
                }
                (Some(i), _) => self.error(a.value.span, format!("the field `{}` is given twice", slots[i].name)),
                (None, Some(l)) => {
                    let known: Vec<Rc<str>> = slots.iter().map(|s| s.name.clone()).collect();
                    let message = format!("{what} has no field `{}`", l.text);
                    match Program::suggest(&l.text, known.iter()) {
                        Some(h) => self.error_help(l.span, message, h),
                        None => self.error(l.span, message),
                    }
                    self.check(&a.value, Want::Any);
                }
                (None, None) => {
                    self.error(a.value.span, format!("{what} has only {}", plural(slots.len(), "field")));
                    self.check(&a.value, Want::Any);
                }
            }
        }
        let missing: Vec<String> =
            slots.iter().zip(&given).filter(|(s, g)| !**g && !s.optional).map(|(s, _)| format!("`{}`", s.name)).collect();
        if !missing.is_empty() {
            self.error(span, format!("missing fields of {what}: {}", missing.join(", ")));
        }
        taken
    }
}

impl Frame {
    fn new(ret: Option<Ty>, errors: Errors, trust: bool) -> Frame {
        Frame { ret, returned: Join::default(), errors, loops: Vec::new(), trust, subscript: false }
    }
}

/// In a fixed order, so that equal arguments are equal lists
fn type_args(map: &Map) -> TypeArgs {
    let mut list: Vec<(ParamId, Ty)> = map.iter().map(|(p, t)| (*p, *t)).collect();
    list.sort_unstable();
    list.into()
}

fn plural(n: usize, what: &str) -> String {
    let end = match (n, what.ends_with('x')) {
        (1, _) => "",
        (_, true) => "es",
        _ => "s",
    };
    format!("{n} {what}{end}")
}

/// Evaluating this can't have any effect, so dropping the value is a mistake.
fn is_pure(e: &Expr) -> bool {
    use ExprKind::*;
    match &e.kind {
        Int(..) | Float(..) | Char(_) | Byte(_) | Bool(_) | Null | Str(_) | ByteStr(_) | Interpolated(_) | Name(_)
        | Lambda { .. } | Copy(_) | Is(..) | Range { .. } => true,
        Tuple(parts) => !parts.is_empty(),
        Field { base, .. } | Index { base, .. } => is_pure(base),
        Unary(..) | Binary(..) | Array(_) | ArrayRepeat(..) => true,
        _ => false,
    }
}

/// Where the value of a block comes from.
fn tail_span(b: &Block) -> Span {
    match b.stmts.last() {
        Some(Stmt::Expr(e)) => tail_of(e),
        _ => Span { start: b.span.end.saturating_sub(1), end: b.span.end },
    }
}

fn tail_of(e: &Expr) -> Span {
    if let ExprKind::Block(b) = &e.kind { tail_span(b) } else { e.span }
}

/// The values of a map, sorted by something that all keys have
fn in_order<K, V, O: Ord>(map: &mut std::collections::HashMap<K, V>, by: impl Fn(&K) -> O) -> impl Iterator<Item = &mut V> {
    let mut all: Vec<(&K, &mut V)> = map.iter_mut().collect();
    all.sort_by_key(|(k, _)| by(k));
    all.into_iter().map(|(_, v)| v)
}

fn literal_value(e: &Expr) -> Pat {
    let integer = |v: u128| i128::try_from(v).unwrap_or(i128::MAX);
    match &e.kind {
        ExprKind::Int(v, _) => Pat::Range(integer(*v), integer(*v)),
        ExprKind::Char(c) => Pat::Range(*c as i128, *c as i128),
        ExprKind::Byte(b) => Pat::Range(*b as i128, *b as i128),
        ExprKind::Bool(b) => Pat::Range(*b as i128, *b as i128),
        ExprKind::Str(s) => Pat::Exact(s.clone()),
        ExprKind::ByteStr(s) => Pat::Slice(s.chars().map(|c| Pat::Range(c as i128, c as i128)).collect(), None),
        ExprKind::Float(f, _) => Pat::Exact(f.clone()),
        ExprKind::Unary(UnaryOp::Neg, a) => match literal_value(a) {
            Pat::Range(v, _) => Pat::Range(-v, -v),
            Pat::Exact(f) => Pat::Exact(format!("-{f}").into()),
            p => p,
        },
        _ => Pat::Exact("null".into()),
    }
}

/// Reads an expression in `name[...]` as the type it may stand for.
fn as_type(e: &Rc<Expr>) -> Option<TypeExpr> {
    fn convert(e: &Expr) -> Option<TypeExpr> {
        let boxed = |e: &Expr| convert(e).map(Box::new);
        let kind = match &e.kind {
            ExprKind::Name(n) => TypeExprKind::Path(vec![Name { text: n.clone(), span: e.span }], Vec::new()),
            ExprKind::Field { base, name, optional: false } => match convert(base)?.kind {
                TypeExprKind::Path(mut path, args) if args.is_empty() => {
                    path.push(name.clone());
                    TypeExprKind::Path(path, args)
                }
                _ => return None,
            },
            ExprKind::Index { base, args } => match convert(base)?.kind {
                TypeExprKind::Path(path, old) if old.is_empty() => {
                    let args = args.iter().map(|a| match a {
                        IndexArg::Type(t) => Some(t.clone()),
                        IndexArg::Expr(e) => as_type(e),
                    });
                    TypeExprKind::Path(path, args.collect::<Option<_>>()?)
                }
                _ => return None,
            },
            ExprKind::Unary(UnaryOp::Alloc, a) => TypeExprKind::RegionPtr(boxed(a)?),
            ExprKind::Unary(UnaryOp::Deref, a) => TypeExprKind::RawPtr { mutable: false, to: boxed(a)? },
            ExprKind::Tuple(parts) => TypeExprKind::Tuple(parts.iter().map(convert).collect::<Option<_>>()?),
            ExprKind::Array(items) => match items.as_slice() {
                [one] => TypeExprKind::Slice(boxed(one)?),
                _ => return None,
            },
            ExprKind::ArrayRepeat(of, count) => TypeExprKind::Array(boxed(of)?, count.clone()),
            _ => return None,
        };
        Some(TypeExpr { kind, span: e.span })
    }
    convert(e).or_else(|| {
        // `Ring[u8, 256]`
        let value = matches!(e.kind, ExprKind::Int(..) | ExprKind::Binary(..) | ExprKind::Bool(_) | ExprKind::Block(_));
        value.then(|| TypeExpr { kind: TypeExprKind::Value(e.clone()), span: e.span })
    })
}
