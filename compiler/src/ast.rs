//! The abstract syntax tree: what the program says, without layout or trivia.

use std::rc::Rc;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Default)]
pub struct Span {
    pub start: u32,
    pub end: u32,
}

#[derive(Clone, Debug)]
pub struct Name {
    pub text: Rc<str>,
    pub span: Span,
}

/// Unique within one module.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct ExprId(pub u32);

/// How a value is passed (spec 03 §3.1).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum Convention {
    Read,
    Edit,
    Move,
    Out,
}

#[derive(Debug, Default)]
pub struct Module {
    pub imports: Vec<Import>,
    pub items: Vec<Item>,
    pub expr_count: u32,
}

#[derive(Debug)]
pub struct Import {
    pub alias: Option<Name>,
    pub path: Vec<Name>,
    /// `import a.{b, c.d}`
    pub list: Option<Vec<Vec<Name>>>,
    pub c_header: bool,
    pub span: Span,
}

#[derive(Debug)]
pub enum Item {
    Fn(Rc<FnDecl>),
    Type(Rc<TypeDecl>),
    Ability(Rc<AbilityDecl>),
    Has(Rc<ImplBlock>),
    Can(Rc<ImplBlock>),
    Const(Rc<ConstDecl>),
}

#[derive(Debug)]
pub struct FnDecl {
    pub name: Name,
    pub exported: bool,
    pub attributes: Vec<Name>,
    pub generics: Vec<Generic>,
    pub params: Vec<Param>,
    pub ret: Option<TypeExpr>,
    /// `from a, b.c`: what a returned view depends on
    pub from: Option<Vec<Vec<Name>>>,
    pub errors: ErrorSpec,
    pub uses_trust: bool,
    pub body: Option<Body>,
    pub subscript: bool,
    /// Declared in `extern "c"`
    pub foreign: Option<Rc<Foreign>>,
}

/// `extern "c" from "SDL3"`
#[derive(Debug)]
pub struct Foreign {
    pub abi: String,
    pub library: Option<Name>,
    /// What C calls the function, if it has another name here:
    /// `init() = "SDL_Init"`
    pub symbol: Option<Name>,
    pub span: Span,
}

#[derive(Debug)]
pub enum ErrorSpec {
    None,
    Inferred,
    Types(Vec<TypeExpr>),
}

#[derive(Debug)]
pub enum Body {
    Block(Block),
    Expr(Expr),
}

#[derive(Debug)]
pub struct Generic {
    pub name: Name,
    /// `comptime N: usize`
    pub comptime: Option<TypeExpr>,
    pub bounds: Vec<TypeExpr>,
}

#[derive(Debug)]
pub struct Param {
    pub convention: Convention,
    pub label: Option<Name>,
    pub name: Name,
    /// None for `self`.
    pub ty: Option<TypeExpr>,
    pub default: Option<Expr>,
}

#[derive(Debug)]
pub struct TypeDecl {
    pub name: Name,
    pub exported: bool,
    pub view: bool,
    pub generics: Vec<Generic>,
    pub tag: Option<TypeExpr>,
    pub def: TypeDef,
    pub can: Vec<TypeExpr>,
    /// `@repr(C)`, or declared in `extern "c"`
    pub like_c: bool,
}

#[derive(Debug)]
pub enum TypeDef {
    Record(Vec<Field>),
    Tuple(Vec<TypeExpr>),
    Variants(Vec<Variant>),
    Alias(TypeExpr),
    Distinct(TypeExpr),
    /// Only in interfaces.
    Opaque,
}

#[derive(Debug)]
pub struct Field {
    pub name: Name,
    pub exported: bool,
    pub ty: TypeExpr,
    pub default: Option<Expr>,
}

#[derive(Debug)]
pub struct Variant {
    pub name: Name,
    pub fields: Vec<(Option<Name>, TypeExpr)>,
}

#[derive(Debug)]
pub struct AbilityDecl {
    pub name: Name,
    pub exported: bool,
    pub generics: Vec<Generic>,
    pub supers: Vec<TypeExpr>,
    pub members: Members,
}

#[derive(Debug, Default)]
pub struct Members {
    pub fns: Vec<Rc<FnDecl>>,
    pub consts: Vec<Rc<ConstDecl>>,
    pub types: Vec<(Name, Option<TypeExpr>)>,
}

/// `T has { }` or `T can A, B { }`
#[derive(Debug)]
pub struct ImplBlock {
    pub generics: Vec<Generic>,
    pub ty: TypeExpr,
    pub abilities: Vec<TypeExpr>,
    /// None for `T can A` without a body.
    pub members: Option<Members>,
    pub span: Span,
}

#[derive(Debug)]
pub struct ConstDecl {
    pub name: Name,
    pub exported: bool,
    pub ty: Option<TypeExpr>,
    pub value: Option<Expr>,
    pub is_static: bool,
    pub mutable: bool,
}

#[derive(Clone, Debug)]
pub struct TypeExpr {
    pub kind: TypeExprKind,
    pub span: Span,
}

#[derive(Clone, Debug)]
pub enum TypeExprKind {
    Path(Vec<Name>, Vec<TypeExpr>),
    Optional(Box<TypeExpr>),
    Slice(Box<TypeExpr>),
    Array(Box<TypeExpr>, Rc<Expr>),
    Tuple(Vec<TypeExpr>),
    Fn { params: Vec<(Convention, TypeExpr)>, ret: Box<TypeExpr>, errors: Vec<TypeExpr>, escaping: bool },
    RegionPtr(Box<TypeExpr>),
    RawPtr { mutable: bool, to: Box<TypeExpr> },
    Any(Box<TypeExpr>),
    SomeOf(Box<TypeExpr>),
    Overflow { saturating: bool, of: Box<TypeExpr> },
    Range(Box<TypeExpr>, Rc<Expr>),
    /// `T ! E` as a type argument
    Fallible(Box<TypeExpr>, Vec<TypeExpr>),
    /// A compile-time value used as an argument, as in `Ring[u8, 256]`.
    Value(Rc<Expr>),
    Error,
}

#[derive(Debug)]
pub struct Block {
    pub stmts: Vec<Stmt>,
    pub span: Span,
}

#[derive(Debug)]
pub enum Stmt {
    Let(Let),
    Const(Rc<ConstDecl>),
    Expr(Expr),
}

#[derive(Debug)]
pub struct Let {
    pub mutable: bool,
    pub pattern: Pattern,
    pub ty: Option<TypeExpr>,
    pub init: Expr,
    pub otherwise: Option<Block>,
    pub span: Span,
}

#[derive(Debug)]
pub struct Expr {
    pub id: ExprId,
    pub kind: ExprKind,
    pub span: Span,
}

#[derive(Debug)]
pub enum ExprKind {
    Int(u128, Option<Rc<str>>),
    Float(Rc<str>, Option<Rc<str>>),
    Char(char),
    Byte(u8),
    Bool(bool),
    Null,
    Str(Rc<str>),
    ByteStr(Rc<str>),
    Interpolated(Vec<StrPart>),
    Name(Rc<str>),
    Field { base: Box<Expr>, name: Name, optional: bool },
    Call { callee: Box<Expr>, args: Vec<Arg> },
    /// An index or type arguments; resolution decides.
    Index { base: Box<Expr>, args: Vec<IndexArg> },
    Unary(UnaryOp, Box<Expr>),
    Binary(BinaryOp, Box<Expr>, Box<Expr>),
    Range { start: Option<Box<Expr>>, end: Option<Box<Expr>>, inclusive: bool },
    Copy(Box<Expr>),
    Move(Box<Expr>),
    At(Box<Expr>, Vec<Name>),
    Is(Box<Expr>, Pattern),
    Try(Box<Expr>),
    Fail(Box<Expr>),
    Else(Box<Expr>, Box<Expr>),
    Catch(Box<Expr>, Handler),
    Pipe(Box<Expr>, Box<Expr>),
    If { cond: Box<Expr>, then: Block, otherwise: Option<Box<Expr>> },
    When { value: Box<Expr>, arms: Vec<Arm> },
    For { label: Option<Name>, edit: bool, pattern: Pattern, iter: Box<Expr>, body: Block, mode: LoopMode },
    While { label: Option<Name>, cond: Box<Expr>, body: Block },
    Repeat { label: Option<Name>, body: Block },
    Break(Option<Name>, Option<Box<Expr>>),
    Continue(Option<Name>),
    Return(Option<Box<Expr>>),
    Yield(Option<Box<Expr>>),
    Scope(Block),
    Spawn(Box<Expr>),
    Select(Vec<SelectArm>),
    Trust(Block),
    Region { name: Name, backing: Option<Box<Expr>>, body: Block },
    Comptime(Box<Expr>),
    Lambda { params: Vec<LambdaParam>, body: Box<Expr> },
    Tuple(Vec<Expr>),
    Array(Vec<Expr>),
    ArrayRepeat(Box<Expr>, Rc<Expr>),
    Block(Block),
    Assign { op: Option<BinaryOp>, place: Box<Expr>, value: Box<Expr> },
    Error,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LoopMode {
    Plain,
    Parallel,
    Simd,
}

#[derive(Debug)]
pub enum StrPart {
    Text(Rc<str>),
    Value(Expr, Rc<str>),
}

#[derive(Debug)]
pub enum IndexArg {
    Expr(Rc<Expr>),
    Type(TypeExpr),
}

#[derive(Debug)]
pub struct Arg {
    pub label: Option<Name>,
    pub convention: Convention,
    /// `..base` in a construction
    pub spread: bool,
    /// The block after the argument list
    pub trailing: bool,
    pub value: Expr,
}

#[derive(Debug)]
pub enum Handler {
    Arms(Vec<Arm>),
    Block(Block),
}

#[derive(Debug)]
pub struct Arm {
    /// None for `else ->`
    pub pattern: Option<Pattern>,
    pub guard: Option<Expr>,
    pub body: Expr,
    pub span: Span,
}

#[derive(Debug)]
pub struct SelectArm {
    pub pattern: Pattern,
    pub source: Expr,
    pub body: Expr,
}

#[derive(Debug)]
pub struct LambdaParam {
    pub convention: Convention,
    pub pattern: Pattern,
    pub ty: Option<TypeExpr>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum UnaryOp {
    Neg,
    BitNot,
    Not,
    /// `^x`: allocate in the current region
    Alloc,
    Deref,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[rustfmt::skip]
pub enum BinaryOp {
    Add, Sub, Mul, Div, Rem,
    Shl, Shr, BitAnd, BitOr, BitXor,
    Eq, Ne, Lt, Le, Gt, Ge,
    And, Or,
}

impl BinaryOp {
    #[rustfmt::skip]
    pub fn symbol(self) -> &'static str {
        use BinaryOp::*;
        match self {
            Add => "+", Sub => "-", Mul => "*", Div => "/", Rem => "%",
            Shl => "<<", Shr => ">>", BitAnd => "&", BitOr => "|", BitXor => "^",
            Eq => "==", Ne => "!=", Lt => "<", Le => "<=", Gt => ">", Ge => ">=",
            And => "and", Or => "or",
        }
    }

    pub fn is_comparison(self) -> bool {
        use BinaryOp::*;
        matches!(self, Eq | Ne | Lt | Le | Gt | Ge)
    }
}

#[derive(Debug)]
pub struct Pattern {
    pub kind: PatternKind,
    pub span: Span,
}

#[derive(Debug)]
pub enum PatternKind {
    Wildcard,
    Bind { name: Name, edit: bool },
    /// An int, float, char, byte, bool or string, possibly negated
    Literal(Box<Expr>),
    /// Bounds and whether the end is included
    Range(Box<Expr>, Box<Expr>, bool),
    /// A variant, record or constant
    Path { path: Vec<Name>, args: Option<Vec<PatArg>> },
    Tuple(Vec<PatArg>),
    Slice(Vec<PatArg>),
    Or(Vec<Pattern>),
    As(Box<Pattern>, Name),
    Error,
}

#[derive(Debug)]
pub enum PatArg {
    Pattern(Option<Name>, Pattern),
    /// `..` or `..name`
    Rest(Option<Name>, Span),
}
