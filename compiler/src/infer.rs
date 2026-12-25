//! Type variables, unification, conversions and ability lookup.

use std::collections::HashMap;
use std::rc::Rc;

use crate::ast::*;
use crate::program::*;
use crate::types::*;

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum VarKind {
    General,
    /// From an integer literal: any integer or float type
    Int,
    /// From a float literal
    Float,
}

#[derive(Clone, Copy)]
pub struct Var {
    pub kind: VarKind,
    pub to: Option<Ty>,
    pub span: Span,
}

pub type Map = HashMap<ParamId, Ty>;

/// Inference state for one body, on top of the whole program.
pub struct Infer<'p> {
    pub p: &'p mut Program,
    pub env: Env,
    pub vars: Vec<Var>,
    log: Vec<(u32, Var)>,
    depth: u32,
}

/// How a method receiver was reached.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Through {
    /// The value itself, or something it owns
    Direct,
    /// `^T` or `*T`: read-only
    ReadOnly,
    /// `*var T`
    RawMutable,
}

#[derive(Clone, Copy)]
pub struct Step {
    pub ty: Ty,
    pub through: Through,
    pub raw: bool,
}

pub struct Method {
    pub f: FnId,
    pub map: Map,
    pub step: Step,
}

impl<'p> Infer<'p> {
    pub fn new(p: &'p mut Program, env: Env) -> Self {
        Infer { p, env, vars: Vec::new(), log: Vec::new(), depth: 0 }
    }

    pub fn kind(&self, t: Ty) -> TyKind {
        self.p.types.kind(t).clone()
    }

    pub fn make(&mut self, k: TyKind) -> Ty {
        self.p.types.make(k)
    }

    // ---- Variables --------------------------------------------------------

    pub fn fresh(&mut self, kind: VarKind, span: Span) -> Ty {
        self.vars.push(Var { kind, to: None, span });
        self.make(TyKind::Infer(self.vars.len() as u32 - 1))
    }

    fn set(&mut self, v: u32, new: Var) {
        self.log.push((v, self.vars[v as usize]));
        self.vars[v as usize] = new;
    }

    pub fn bind(&mut self, v: u32, to: Ty) {
        let var = self.vars[v as usize];
        self.set(v, Var { to: Some(to), ..var });
    }

    /// Runs `f`; if it fails, nothing it inferred remains.
    pub fn attempt<T>(&mut self, f: impl FnOnce(&mut Self) -> Option<T>) -> Option<T> {
        let (log, vars) = (self.log.len(), self.vars.len());
        let result = f(self);
        if result.is_none() {
            self.rollback(log, vars);
        }
        result
    }

    /// Answers a question without inferring anything.
    pub fn probe<T>(&mut self, f: impl FnOnce(&mut Self) -> T) -> T {
        let (log, vars) = (self.log.len(), self.vars.len());
        let result = f(self);
        self.rollback(log, vars);
        result
    }

    fn rollback(&mut self, log: usize, vars: usize) {
        while self.log.len() > log {
            let (v, old) = self.log.pop().unwrap();
            self.vars[v as usize] = old;
        }
        self.vars.truncate(vars);
    }

    /// The type with its outermost layer known, as far as possible.
    pub fn shallow(&mut self, mut t: Ty) -> Ty {
        loop {
            t = match *self.p.types.kind(t) {
                TyKind::Infer(v) => match self.vars[v as usize].to {
                    Some(to) => to,
                    None => return t,
                },
                TyKind::Fallible(of, e) => {
                    if self.shallow(e) != Ty::NEVER {
                        return t;
                    }
                    of
                }
                TyKind::Proj(..) => {
                    let TyKind::Proj(base, ability, name) = self.kind(t) else { unreachable!() };
                    match self.associated(base, ability, &name) {
                        Some(to) => to,
                        None => return t,
                    }
                }
                _ => return t,
            };
        }
    }

    pub fn shape_of(&mut self, t: Ty) -> TyKind {
        let t = self.shallow(t);
        self.kind(t)
    }

    /// Whether it is, or will be, a type for numbers such as 2.5
    pub fn is_float(&mut self, t: Ty) -> bool {
        match self.shape_of(t) {
            TyKind::Float(_) => true,
            TyKind::Infer(v) => self.vars[v as usize].kind == VarKind::Float,
            _ => false,
        }
    }

    /// The type with everything known filled in.
    pub fn full(&mut self, t: Ty) -> Ty {
        let t = self.shallow(t);
        let mut parts = Vec::new();
        self.p.types.map_parts(t, |_, part| {
            parts.push(part);
            part
        });
        if parts.is_empty() {
            return t;
        }
        let new: Vec<Ty> = parts.into_iter().map(|part| self.full(part)).collect();
        let mut new = new.into_iter();
        self.p.types.map_parts(t, |_, _| new.next().unwrap())
    }

    pub fn show(&mut self, t: Ty) -> String {
        let t = self.full(t);
        match *self.p.types.kind(t) {
            TyKind::Infer(v) => match self.vars[v as usize].kind {
                VarKind::General => "_".into(),
                VarKind::Int => "integer".into(),
                VarKind::Float => "float".into(),
            },
            _ => self.p.show(t),
        }
    }

    pub fn instantiate(&mut self, params: &[ParamId], span: Span) -> Map {
        params.iter().map(|p| (*p, self.fresh(VarKind::General, span))).collect()
    }

    fn occurs(&mut self, v: u32, t: Ty) -> bool {
        let t = self.full(t);
        self.p.types.contains(t, &|k| *k == TyKind::Infer(v))
    }

    // ---- Unification ------------------------------------------------------

    pub fn unify(&mut self, a: Ty, b: Ty) -> bool {
        self.attempt(|s| s.unify_inner(a, b).then_some(())).is_some()
    }

    fn unify_inner(&mut self, a: Ty, b: Ty) -> bool {
        use TyKind::*;
        let (a, b) = (self.shallow(a), self.shallow(b));
        if a == b {
            return true;
        }
        if a == Ty::ERROR || b == Ty::ERROR {
            // Whatever depends on this is unknown because of an error that
            // has already been reported.
            if let (Infer(v), _) | (_, Infer(v)) = (self.kind(a), self.kind(b)) {
                self.bind(v, Ty::ERROR);
            }
            return true;
        }
        match (self.kind(a), self.kind(b)) {
            (Infer(x), Infer(y)) => {
                let (kx, ky) = (self.vars[x as usize].kind, self.vars[y as usize].kind);
                // Keep the more specific of the two.
                let (from, to) = match (kx, ky) {
                    (VarKind::General, _) | (VarKind::Int, VarKind::Float) => (x, b),
                    _ => (y, a),
                };
                self.bind(from, to);
                true
            }
            (Infer(v), other) | (other, Infer(v)) => {
                let t = if matches!(self.kind(a), Infer(_)) { b } else { a };
                let ok = match self.vars[v as usize].kind {
                    VarKind::General => !self.occurs(v, t),
                    VarKind::Int => matches!(other, Int(_) | Float(_) | Refined(..)),
                    VarKind::Float => matches!(other, Float(_)),
                };
                if ok {
                    self.bind(v, t);
                }
                ok
            }
            (ConstUnknown, ConstInt(_) | Param(_)) | (ConstInt(_) | Param(_), ConstUnknown) => true,
            (Simd(x, n), Simd(y, m)) => n == m && self.unify_inner(x, y),
            (Tuple(x), Tuple(y)) => self.unify_all(&x, &y),
            (Adt(i, x), Adt(j, y)) => i == j && self.unify_all(&x, &y),
            (Any(i, x), Any(j, y)) => i == j && self.unify_all(&x, &y),
            (Slice(x), Slice(y)) | (RegionPtr(x), RegionPtr(y)) => self.unify_inner(x, y),
            (RawPtr(m, x), RawPtr(n, y)) => m == n && self.unify_inner(x, y),
            (Array(x, n), Array(y, m)) => self.unify_inner(x, y) && self.unify_inner(n, m),
            (Fallible(x, e), Fallible(y, f)) => self.unify_inner(x, y) && self.unify_inner(e, f),
            (Fn(x, r), Fn(y, s)) => {
                x.len() == y.len()
                    && x.iter().zip(y.iter()).all(|((c, t), (d, u))| c == d && self.unify_inner(*t, *u))
                    && self.unify_inner(r, s)
            }
            (Proj(x, i, n), Proj(y, j, m)) => i == j && n == m && self.unify_inner(x, y),
            (ErrorSet(_), ErrorSet(_)) => self.full(a) == self.full(b),
            _ => false,
        }
    }

    fn unify_all(&mut self, a: &[Ty], b: &[Ty]) -> bool {
        a.len() == b.len() && a.iter().zip(b).all(|(a, b)| self.unify_inner(*a, *b))
    }

    // ---- Well-known types -------------------------------------------------

    pub fn std_type(&mut self, module: &str, name: &str, args: &[Ty]) -> Ty {
        let id = self.p.lang_type(module, name);
        self.make(TyKind::Adt(id, args.into()))
    }

    pub fn option(&mut self, of: Ty) -> Ty {
        self.std_type("core.prelude", "Option", &[of])
    }

    /// The arguments of `t` if it is this library type.
    pub fn is_std(&mut self, t: Ty, name: &str) -> Option<Rc<[Ty]>> {
        match self.shape_of(t) {
            TyKind::Adt(id, args) => {
                let info = self.p.adt(id);
                (&*info.name == name && self.p.module(info.env.module).interface).then_some(args)
            }
            _ => None,
        }
    }

    pub fn is_option(&mut self, t: Ty) -> Option<Ty> {
        self.is_std(t, "Option").map(|a| a[0])
    }

    /// Element type of anything stored as a sequence.
    pub fn element(&mut self, t: Ty) -> Option<Ty> {
        match self.shape_of(t) {
            TyKind::Slice(e) | TyKind::Array(e, _) => Some(e),
            _ => self.is_std(t, "Vec").map(|a| a[0]),
        }
    }

    // ---- Conversions ------------------------------------------------------

    /// Whether a value of type `from` can be used where `to` is expected.
    /// `view` allows conversions that only make sense for reading in place.
    pub fn converts(&mut self, from: Ty, to: Ty, view: bool) -> bool {
        self.attempt(|s| s.converts_inner(from, to, view).then_some(())).is_some()
    }

    fn converts_inner(&mut self, from: Ty, to: Ty, view: bool) -> bool {
        use TyKind::*;
        let (from, to) = (self.shallow(from), self.shallow(to));
        if from == Ty::NEVER {
            return true;
        }
        if let (Refined(base, ..), Infer(_)) = (self.kind(from), self.kind(to)) {
            return self.unify(base, to);
        }
        if self.unify(from, to) {
            return true;
        }
        match (self.kind(from), self.kind(to)) {
            (Int(a), Int(b)) => a.widens_to(b),
            (Float(a), Float(b)) => a < b,
            // Values outside the range are for the range prover to find.
            (_, Refined(base, ..)) => self.converts_inner(from, base, view),
            (Refined(base, ..), _) => self.converts_inner(base, to, view),
            (RawPtr(true, a), RawPtr(false, b)) => self.unify(a, b),
            (Fallible(a, e), Fallible(b, f)) => self.converts_inner(a, b, view) && self.errors_fit(e, f),
            (_, Fallible(b, _)) => self.converts_inner(from, b, view),
            (_, ErrorSet(_)) => self.errors_fit(from, to),
            (Fn(a, r), Fn(b, s)) => {
                a.len() == b.len()
                    && a.iter().zip(b.iter()).all(|((c, t), (d, u))| c == d && self.unify(*t, *u))
                    && self.converts_inner(r, s, false)
            }
            (Tuple(a), Tuple(b)) => {
                a.len() == b.len() && a.iter().zip(b.iter()).all(|(a, b)| self.converts_inner(*a, *b, false))
            }
            (RegionPtr(a), RegionPtr(b)) => self.becomes_any(a, b),
            _ => {
                if self.is_std(from, "String").is_some() || self.is_std(from, "FixedString").is_some() {
                    return to == Ty::STR || self.is_std(to, "Format").is_some();
                }
                if from == Ty::STR {
                    return self.is_std(to, "Format").is_some();
                }
                if let (Some(a), Some(b)) = (self.is_option(from), self.is_option(to)) {
                    return self.converts_inner(a, b, view);
                }
                if let (Some(a), Some(b)) = (self.is_std(from, "Own"), self.is_std(to, "Own")) {
                    return self.becomes_any(a[0], b[0]);
                }
                if let (Some(a), Slice(b)) = (self.element(from), self.kind(to)) {
                    return self.unify(a, b);
                }
                // Reading through a pointer.
                let inner = match self.kind(from) {
                    RegionPtr(t) => Some(t),
                    _ => self.is_std(from, "Own").map(|a| a[0]),
                };
                if let Some(t) = inner {
                    return (view || self.is_trivial(t)) && self.converts_inner(t, to, view);
                }
                view && self.becomes_any(from, to)
            }
        }
    }

    fn becomes_any(&mut self, from: Ty, to: Ty) -> bool {
        match self.shape_of(to) {
            TyKind::Any(a, args) => self.implements(from, a, &args),
            _ => false,
        }
    }

    pub fn error_members(&mut self, t: Ty) -> Vec<Ty> {
        match self.shape_of(t) {
            TyKind::ErrorSet(ts) => ts.to_vec(),
            TyKind::Never => Vec::new(),
            _ => vec![t],
        }
    }

    /// Every error in `from` is also in `to`.
    pub fn errors_fit(&mut self, from: Ty, to: Ty) -> bool {
        let to = self.shallow(to);
        if matches!(self.kind(to), TyKind::Infer(_)) {
            return self.unify(from, to);
        }
        let allowed = self.error_members(to);
        self.error_members(from).into_iter().all(|e| allowed.iter().any(|a| self.unify(e, *a)))
    }

    // ---- Abilities --------------------------------------------------------

    pub fn is_trivial(&mut self, t: Ty) -> bool {
        let trivial = self.p.lang_ability("Trivial");
        self.implements(t, trivial, &[])
    }

    pub fn has_ability(&mut self, t: Ty, name: &str) -> bool {
        let a = self.p.lang_ability(name);
        self.implements(t, a, &[])
    }

    pub fn implements(&mut self, t: Ty, a: AbilityId, args: &[Ty]) -> bool {
        // Deeper than any sensible type: a cycle such as `A` needs `A`.
        if self.depth > 40 {
            return true;
        }
        self.depth += 1;
        let result = self.probe(|s| s.implements_inner(t, a, args));
        self.depth -= 1;
        result
    }

    fn implements_inner(&mut self, t: Ty, a: AbilityId, args: &[Ty]) -> bool {
        use TyKind::*;
        let t = self.shallow(t);
        let core = self.p.ability(a).env.module == self.p.module_ids["core.prelude"];
        let name = self.p.ability(a).name.clone();
        let name = if core { &*name } else { "" };
        let each = |s: &mut Self, ts: &[Ty]| ts.iter().all(|t| s.implements(*t, a, args));
        match self.kind(t) {
            Error | Never => return true,
            Infer(v) => {
                return match self.vars[v as usize].kind {
                    VarKind::General => true,
                    VarKind::Int => self.implements(Ty::I64, a, args) || self.implements(Ty::F64, a, args),
                    VarKind::Float => self.implements(Ty::F64, a, args),
                };
            }
            Param(p) => {
                let bounds = self.p.param(p).bounds.clone();
                let bounds = self.p.with_supers(&bounds);
                if bounds.iter().any(|(b, bargs)| *b == a && self.unify_all(bargs, args)) {
                    return true;
                }
            }
            Any(b, bargs) => {
                let bounds = self.p.with_supers(&[(b, bargs)]);
                return bounds.iter().any(|(b, bargs)| *b == a && self.unify_all(bargs, args));
            }
            Int(i) => {
                #[rustfmt::skip]
                let known = matches!(name, "Eq" | "Ord" | "Hash" | "Debug" | "Display" | "Copy" | "Trivial" | "Default"
                    | "Zero" | "Add" | "Sub" | "Mul" | "Div" | "Rem" | "BitAnd" | "BitOr" | "BitXor" | "Number"
                    | "Integer" | "Parse");
                if known || name == "Neg" && i.signed {
                    return true;
                }
            }
            Float(_) => {
                #[rustfmt::skip]
                let known = matches!(name, "Eq" | "Debug" | "Display" | "Copy" | "Trivial" | "Default" | "Zero" | "Add"
                    | "Sub" | "Mul" | "Div" | "Rem" | "Neg" | "Number" | "Float" | "Parse");
                if known {
                    return true;
                }
            }
            Refined(base, ..) if !matches!(name, "Default" | "Zero") => return self.implements(base, a, args),
            Bool | Char => {
                #[rustfmt::skip]
                let known = matches!(name, "Eq" | "Ord" | "Hash" | "Debug" | "Display" | "Copy" | "Trivial" | "Default" | "Parse");
                if known {
                    return true;
                }
            }
            Str => {
                if matches!(name, "Eq" | "Ord" | "Hash" | "Debug" | "Display" | "Copy" | "Trivial" | "Default") {
                    return true;
                }
            }
            Simd(..) => {
                if matches!(name, "Add" | "Sub" | "Mul" | "Div" | "Neg" | "Copy" | "Trivial" | "Debug") {
                    return true;
                }
            }
            Mask(_) if matches!(name, "Copy" | "Trivial" | "Debug" | "BitAnd" | "BitOr" | "BitXor") => return true,
            Tuple(ts) if matches!(name, "Eq" | "Ord" | "Hash" | "Debug" | "Copy" | "Trivial" | "Default") => {
                return each(self, &ts);
            }
            Array(e, _) if matches!(name, "Eq" | "Ord" | "Hash" | "Debug" | "Copy" | "Trivial" | "Default") => {
                return self.implements(e, a, args);
            }
            Slice(e) => match name {
                "Eq" | "Ord" | "Hash" | "Debug" => return self.implements(e, a, args),
                // A view; copying it doesn't copy the elements.
                "Copy" | "Trivial" => return true,
                _ => {}
            },
            RawPtr(..) if matches!(name, "Eq" | "Hash" | "Debug" | "Copy" | "Trivial") => return true,
            RegionPtr(e) => match name {
                "Copy" | "Trivial" => return true,
                "Drop" => return false,
                _ => return self.implements(e, a, args),
            },
            ErrorSet(ts) => return each(self, &ts),
            Fallible(of, e) if name == "Debug" => return each(self, &[of, e]),
            _ => {}
        }
        if self.is_std(t, "Own").is_some() && !matches!(name, "Trivial" | "Drop") {
            let inner = self.is_std(t, "Own").unwrap()[0];
            return self.implements(inner, a, args);
        }
        if self.find_impl(t, a, args).is_some() {
            return true;
        }
        match name {
            // Structural: no cleanup and no owned heap data anywhere inside.
            "Trivial" => self.structurally_trivial(t),
            "Copy" => self.is_trivial(t),
            _ => false,
        }
    }

    fn structurally_trivial(&mut self, t: Ty) -> bool {
        let TyKind::Adt(id, args) = self.shape_of(t) else { return false };
        if self.has_ability(t, "Drop") || self.is_std(t, "Own").is_some() {
            return false;
        }
        let map: Map = self.p.adt(id).env.params.iter().copied().zip(args.iter().copied()).collect();
        let fields: Vec<Ty> = match self.p.shape(id) {
            Shape::Record(fs) => fs.iter().map(|f| f.ty).collect(),
            Shape::Variants(vs) => vs.iter().flat_map(|v| v.fields.iter().map(|f| f.ty)).collect(),
            Shape::Distinct(t) => vec![t],
            Shape::Opaque => return self.p.adt(id).decl.view,
            _ => return false,
        };
        fields.into_iter().all(|f| {
            let f = self.p.types.subst(f, &map);
            self.is_trivial(f)
        })
    }

    /// The implementation that applies, with its parameters filled in.
    pub fn find_impl(&mut self, t: Ty, a: AbilityId, args: &[Ty]) -> Option<(ImplId, Map)> {
        for i in self.p.impls_of.get(&a).cloned().unwrap_or_default() {
            let found = self.attempt(|s| {
                let map = s.match_impl(i, t)?;
                let (_, iargs) = s.p.impl_(i).ability.clone().unwrap();
                let iargs: Vec<Ty> = iargs.iter().map(|x| s.p.types.subst(*x, &map)).collect();
                s.unify_all(&iargs, args).then_some(map)
            });
            if let Some(map) = found {
                return Some((i, map));
            }
        }
        None
    }

    /// The same for a type without anything unknown. The parameters of the
    /// block are in a fixed order, with the types that they stand for.
    pub fn known_impl(&mut self, t: Ty, a: AbilityId, args: &[Ty]) -> Option<(ImplId, Vec<(ParamId, Ty)>)> {
        let (i, map) = self.find_impl(t, a, args)?;
        let mut types: Vec<(ParamId, Ty)> = map.into_iter().collect();
        types.sort_unstable();
        for (_, t) in &mut types {
            *t = self.full(*t);
        }
        Some((i, types))
    }

    /// Matches `t` against the type of a `has` or `can` block.
    pub fn match_impl(&mut self, i: ImplId, t: Ty) -> Option<Map> {
        let info = self.p.impl_(i);
        let (params, pattern) = (info.env.params.clone(), info.ty);
        let map = self.instantiate(&params, Span::default());
        let pattern = self.p.types.subst(pattern, &map);
        (self.unify_inner(pattern, t) && self.bounds_hold(&params, &map)).then_some(map)
    }

    pub fn bounds_hold(&mut self, params: &[ParamId], map: &Map) -> bool {
        params.iter().all(|p| {
            self.p.param(*p).bounds.clone().iter().all(|(a, args)| {
                let args: Vec<Ty> = args.iter().map(|t| self.p.types.subst(*t, map)).collect();
                self.implements(map[p], *a, &args)
            })
        })
    }

    fn associated(&mut self, base: Ty, a: AbilityId, name: &str) -> Option<Ty> {
        let base = self.shallow(base);
        if matches!(self.kind(base), TyKind::Infer(_) | TyKind::Param(_)) {
            return None;
        }
        let args: Vec<Ty> = (0..self.p.ability(a).params.len()).map(|_| self.fresh(VarKind::General, Span::default())).collect();
        let (i, map) = self.find_impl(base, a, &args)?;
        let t = *self.p.impl_(i).types.get(name)?;
        Some(self.p.types.subst(t, &map))
    }

    // ---- Methods ----------------------------------------------------------

    /// Types to search for a method or field: the type itself, then what it
    /// points to, then what it can be viewed as.
    pub fn steps(&mut self, t: Ty) -> Vec<Step> {
        let mut out = Vec::new();
        let mut step = Step { ty: self.shallow(t), through: Through::Direct, raw: false };
        for _ in 0..16 {
            out.push(step);
            let (to, through, raw) = match self.kind(step.ty) {
                TyKind::RegionPtr(t) => (t, Through::ReadOnly, step.raw),
                TyKind::RawPtr(true, t) => (t, Through::RawMutable, true),
                TyKind::RawPtr(false, t) => (t, Through::ReadOnly, true),
                TyKind::Refined(t, ..) => (t, step.through, step.raw),
                _ => match self.is_std(step.ty, "Own") {
                    Some(a) => (a[0], step.through, step.raw),
                    None => break,
                },
            };
            step = Step { ty: self.shallow(to), through, raw };
        }
        let viewed = if let (Some(e), false) = (self.element(step.ty), matches!(self.kind(step.ty), TyKind::Slice(_))) {
            Some(self.make(TyKind::Slice(e)))
        } else if self.is_std(step.ty, "String").is_some() || self.is_std(step.ty, "FixedString").is_some() {
            Some(Ty::STR)
        } else {
            let range = self.is_std(step.ty, "Range");
            range.map(|a| self.std_type("core.prelude", "Generator", &a))
        };
        if let Some(ty) = viewed {
            out.push(Step { ty, ..step });
        }
        out
    }

    /// Finds a method that takes `self`.
    pub fn find_method(&mut self, t: Ty, name: &str) -> Option<Method> {
        for step in self.steps(t) {
            if let Some((f, map)) = self.function_of(step.ty, name, true) {
                return Some(Method { f, map, step });
            }
        }
        None
    }

    /// `ty.name`, from a `has` block or an ability.
    pub fn function_of(&mut self, t: Ty, name: &str, method: bool) -> Option<(FnId, Map)> {
        let fits = |s: &Self, f: FnId| !method || s.p.func(f).sig.self_convention.is_some();
        for (i, f) in self.p.methods.get(name).cloned().unwrap_or_default() {
            if !fits(self, f) || !self.p.func(f).sig.exported && self.p.func(f).env.module != self.env.module {
                continue;
            }
            if let Some(map) = self.attempt(|s| s.match_impl(i, t)) {
                return Some((f, map));
            }
        }
        for (a, f) in self.p.ability_methods.get(name).cloned().unwrap_or_default() {
            if !fits(self, f) {
                continue;
            }
            let found = self.attempt(|s| {
                let mut map = s.ability_arguments(t, a)?;
                map.insert(s.p.ability(a).self_param, t);
                Some(map)
            });
            if let Some(map) = found {
                return Some((f, map));
            }
        }
        None
    }

    /// Arguments of ability `a` for `t`, or None if `t` doesn't have it.
    pub fn ability_arguments(&mut self, t: Ty, a: AbilityId) -> Option<Map> {
        let params = self.p.ability(a).params.clone();
        let t = self.shallow(t);
        let bounds = match self.kind(t) {
            TyKind::Param(p) => self.p.param(p).bounds.clone(),
            TyKind::Any(b, args) => vec![(b, args)],
            _ => Vec::new(),
        };
        for (b, args) in self.p.with_supers(&bounds) {
            if a == b {
                return Some(params.iter().copied().zip(args.iter().copied()).collect());
            }
        }
        let map = self.instantiate(&params, Span::default());
        let args: Vec<Ty> = params.iter().map(|p| map[p]).collect();
        if !params.is_empty() {
            return self.find_impl(t, a, &args).map(|_| map);
        }
        self.implements(t, a, &args).then_some(map)
    }
}
