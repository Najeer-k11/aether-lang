//! Types, interned so that they are cheap to copy and compare.

use std::collections::HashMap;
use std::rc::Rc;

use crate::ast::Convention;

macro_rules! ids {
    ($($(#[$doc:meta])* $name:ident),* $(,)?) => {
        $($(#[$doc])* #[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)] pub struct $name(pub u32);)*
    };
}
ids!(Ty, ModId, TypeId, AbilityId, FnId, ImplId, ConstId, ParamId);

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Overflow {
    Trap,
    Wrap,
    Saturate,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct IntTy {
    pub signed: bool,
    /// 0 means pointer-sized.
    pub bits: u8,
    pub overflow: Overflow,
}

impl IntTy {
    fn width(self) -> u32 {
        if self.bits == 0 { 64 } else { self.bits as u32 }
    }

    pub fn min(self) -> i128 {
        if self.signed { -1i128 << (self.width() - 1) } else { 0 }
    }

    /// Clamped to what fits in an `i128`; only `u128` is affected.
    pub fn max(self) -> i128 {
        match self.width() - self.signed as u32 {
            127.. => i128::MAX,
            n => (1i128 << n) - 1,
        }
    }

    /// `u128` has values above what `max` can say.
    pub fn is_huge(self) -> bool {
        !self.signed && self.bits == 128
    }

    /// Every value of `self` is a value of `to`, on every target.
    pub fn widens_to(self, to: IntTy) -> bool {
        if self.overflow != Overflow::Trap || to.overflow != Overflow::Trap || self.signed && !to.signed {
            return false;
        }
        let gap = (to.signed && !self.signed) as u8;
        match (self.bits, to.bits) {
            (0, 0) => gap == 0,
            (0, _) => false,
            (from, 0) => from + gap <= 16, // the smallest pointer width
            (from, to) => from.saturating_add(gap) <= to,
        }
    }
}

pub type Bound = (AbilityId, Rc<[Ty]>);

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub enum TyKind {
    /// Already reported; compatible with everything.
    Error,
    Never,
    Bool,
    Char,
    Str,
    Int(IntTy),
    Float(u8),
    /// An integer limited to an inclusive range
    Refined(Ty, i128, i128),
    Simd(Ty, u8),
    Mask(u8),
    Tuple(Rc<[Ty]>),
    Adt(TypeId, Rc<[Ty]>),
    Slice(Ty),
    Array(Ty, Ty),
    Fn(Rc<[(Convention, Ty)]>, Ty),
    RegionPtr(Ty),
    RawPtr(bool, Ty),
    Any(AbilityId, Rc<[Ty]>),
    Param(ParamId),
    /// `T.Item`, where `T` isn't known yet
    Proj(Ty, AbilityId, Rc<str>),
    Infer(u32),
    /// Compile-time values used as type arguments
    ConstInt(i128),
    ConstUnknown,
    /// `T ! E`
    Fallible(Ty, Ty),
    ErrorSet(Rc<[Ty]>),
}

pub struct Types {
    kinds: Vec<TyKind>,
    map: HashMap<TyKind, Ty>,
}

/// Types the checker needs all the time, at fixed positions.
impl Ty {
    pub const ERROR: Ty = Ty(0);
    pub const NEVER: Ty = Ty(1);
    pub const UNIT: Ty = Ty(2);
    pub const BOOL: Ty = Ty(3);
    pub const CHAR: Ty = Ty(4);
    pub const STR: Ty = Ty(5);
    pub const I64: Ty = Ty(6);
    pub const F64: Ty = Ty(7);
    pub const USIZE: Ty = Ty(8);
    pub const U8: Ty = Ty(9);
    pub const CONST_UNKNOWN: Ty = Ty(10);
}

pub fn int(signed: bool, bits: u8) -> TyKind {
    TyKind::Int(IntTy { signed, bits, overflow: Overflow::Trap })
}

impl Default for Types {
    fn default() -> Self {
        let mut types = Types { kinds: Vec::new(), map: HashMap::new() };
        for kind in [
            TyKind::Error,
            TyKind::Never,
            TyKind::Tuple(Rc::new([])),
            TyKind::Bool,
            TyKind::Char,
            TyKind::Str,
            int(true, 64),
            TyKind::Float(64),
            int(false, 0),
            int(false, 8),
            TyKind::ConstUnknown,
        ] {
            types.make(kind);
        }
        types
    }
}

impl Types {
    pub fn make(&mut self, kind: TyKind) -> Ty {
        if let Some(t) = self.map.get(&kind) {
            return *t;
        }
        let t = Ty(self.kinds.len() as u32);
        self.kinds.push(kind.clone());
        self.map.insert(kind, t);
        t
    }

    /// How many types there are so far
    pub fn count(&self) -> usize {
        self.kinds.len()
    }

    pub fn kind(&self, t: Ty) -> &TyKind {
        &self.kinds[t.0 as usize]
    }

    /// Rebuilds a type with `f` applied to each direct part.
    pub fn map_parts(&mut self, t: Ty, mut f: impl FnMut(&mut Self, Ty) -> Ty) -> Ty {
        use TyKind::*;
        let kind = self.kind(t).clone();
        let new = match kind {
            Error | Never | Bool | Char | Str | Int(_) | Float(_) | Mask(_) | Param(_) | Infer(_) | ConstInt(_)
            | ConstUnknown => return t,
            Refined(b, lo, hi) => Refined(f(self, b), lo, hi),
            Simd(e, n) => Simd(f(self, e), n),
            Tuple(ts) => Tuple(ts.iter().map(|t| f(self, *t)).collect()),
            Adt(id, ts) => Adt(id, ts.iter().map(|t| f(self, *t)).collect()),
            Any(id, ts) => Any(id, ts.iter().map(|t| f(self, *t)).collect()),
            Slice(e) => Slice(f(self, e)),
            Array(e, n) => Array(f(self, e), f(self, n)),
            Fn(ps, r) => {
                let ps = ps.iter().map(|(c, t)| (*c, f(self, *t))).collect();
                Fn(ps, f(self, r))
            }
            RegionPtr(e) => RegionPtr(f(self, e)),
            RawPtr(m, e) => RawPtr(m, f(self, e)),
            Proj(b, a, n) => Proj(f(self, b), a, n),
            Fallible(a, b) => Fallible(f(self, a), f(self, b)),
            ErrorSet(ts) => {
                let ts: Vec<Ty> = ts.iter().map(|t| f(self, *t)).collect();
                return self.error_set(ts);
            }
        };
        self.make(new)
    }

    pub fn subst(&mut self, t: Ty, map: &HashMap<ParamId, Ty>) -> Ty {
        if map.is_empty() {
            return t;
        }
        if let TyKind::Param(p) = self.kind(t) {
            return map.get(p).copied().unwrap_or(t);
        }
        self.map_parts(t, |types, part| types.subst(part, map))
    }

    /// Flattens and sorts, so that equal sets are the same type.
    pub fn error_set(&mut self, members: impl IntoIterator<Item = Ty>) -> Ty {
        let mut flat = Vec::new();
        for m in members {
            match self.kind(m) {
                TyKind::ErrorSet(inner) => flat.extend(inner.iter().copied()),
                TyKind::Never => {}
                _ => flat.push(m),
            }
        }
        flat.sort();
        flat.dedup();
        match flat.as_slice() {
            [] => Ty::NEVER,
            [one] => *one,
            _ => self.make(TyKind::ErrorSet(flat.into())),
        }
    }

    pub fn contains(&self, t: Ty, test: &impl Fn(&TyKind) -> bool) -> bool {
        use TyKind::*;
        let kind = self.kind(t);
        if test(kind) {
            return true;
        }
        match kind {
            Refined(e, ..) | Simd(e, _) | Slice(e) | RegionPtr(e) | RawPtr(_, e) | Proj(e, ..) => self.contains(*e, test),
            Tuple(ts) | Adt(_, ts) | Any(_, ts) | ErrorSet(ts) => ts.iter().any(|t| self.contains(*t, test)),
            Array(a, b) | Fallible(a, b) => self.contains(*a, test) || self.contains(*b, test),
            Fn(ps, r) => ps.iter().any(|(_, t)| self.contains(*t, test)) || self.contains(*r, test),
            _ => false,
        }
    }
}
