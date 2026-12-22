//! What the type checker found out about each body. The MIR builder uses
//! this instead of resolving names and types a second time.

use std::collections::{HashMap, HashSet};
use std::rc::Rc;

use crate::ast::{Convention, ExprId, Span};
use crate::exhaust::Pat;
use crate::types::*;

/// What the type parameters of a function stand for in one use of it
pub type TypeArgs = Rc<[(ParamId, Ty)]>;

/// One step from a value to a part of it.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum Proj {
    /// A record or tuple field
    Field(u32),
    /// The length of a sequence. It is apart from the elements.
    Len,
    /// A field of a variant
    Variant(u32, u32),
    /// The error itself, which is this member of an error set
    Member(u32),
    Index(Key),
    Deref(Pointer),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum Key {
    /// The value of this local when the program runs. Nothing else is known.
    At(u32),
    /// Counted from the end; 1 is the last element.
    Back(u32),
    /// All elements but this many at the start and at the end
    Rest(u32, u32),
    Const(u64),
    /// An immutable variable of the MIR body
    Var(u32),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum Pointer {
    /// `Own[T]`: the contents belong to the value.
    Own,
    /// `^T`, `str`, `[T]`: only for reading
    View,
    /// `*T`: not tracked
    Raw,
    /// A `static var`, which only `trust` can use
    Static,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Callee {
    Fn(FnId),
    /// A closure or another function value
    Value,
    /// A record or variant
    Construct,
    /// `u8(x)`, `Meters(x)`
    Convert,
}

#[derive(Clone, Copy, Debug)]
pub struct ParamFact {
    pub convention: Convention,
    pub ty: Ty,
    /// The type as declared, with its type parameters
    pub declared: Ty,
}

#[derive(Clone, Debug)]
pub struct CallFact {
    pub callee: Callee,
    /// The receiver of a method call comes first.
    pub params: Vec<ParamFact>,
    pub receiver: bool,
    /// For each argument, the parameter it belongs to
    pub args: Vec<Option<usize>>,
    pub types: TypeArgs,
    /// The variant that is constructed
    pub variant: Option<u32>,
    /// `x?.f()`
    pub optional: bool,
}

/// What a name or path that isn't a variable stands for.
#[derive(Clone, Debug)]
pub enum Global {
    Const(ConstId, TypeArgs),
    /// A compile-time parameter
    Param(ParamId),
    Variant(u32),
    Fn(FnId, TypeArgs),
    /// `u8.MAX`, `u8.MIN`
    Limit { max: bool },
    /// `T.ZERO`, for this type
    AbilityConst(AbilityId, Rc<str>, Ty),
}

/// A name in a pattern: which part of the value it stands for.
#[derive(Clone, Debug)]
pub struct Binding {
    pub path: Vec<Proj>,
    pub ty: Ty,
    /// It is inside a value that cleans up after itself.
    pub in_drop: bool,
}

#[derive(Default)]
pub struct Facts {
    pub types: HashMap<ExprId, Ty>,
    /// Constants, functions and variants: values that aren't variables
    pub globals: HashSet<ExprId>,
    /// Those of them that live in static memory
    pub statics: HashSet<ExprId>,
    /// Functions used as values
    pub functions: HashMap<ExprId, FnId>,
    pub calls: HashMap<ExprId, CallFact>,
    pub bindings: HashMap<Span, Binding>,
    /// The `each` method that a `for` loop uses, by the id of its sequence
    pub each: HashMap<ExprId, (FnId, TypeArgs)>,
    pub resolved: HashMap<ExprId, Global>,
    /// Patterns in the form that tells values apart, by their position
    pub pats: HashMap<Span, Rc<Pat>>,
    /// For `a | b` in a pattern: where it applies, and its alternatives
    pub choices: HashMap<Span, (Vec<Proj>, Ty, Vec<Pat>)>,
}
