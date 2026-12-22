//! Token and node kinds, and the lossless syntax tree.

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
#[rustfmt::skip]
pub enum Kind {
    // Trivia
    Whitespace, Newline, LineComment, DocComment, BlockComment,
    // Names and literals
    LIdent, UIdent, Underscore,
    Int, Float, Char, Byte, ByteStr, RawStr,
    True, False, Null,
    // Interpolated strings: StrStart (StrText | InterpOpen .. FmtSpec? InterpClose)* StrEnd
    StrStart, StrText, InterpOpen, FmtSpec, InterpClose, StrEnd,
    // Keywords
    Let, Var, Const, Static, Comptime, Type, Ability,
    If, Else, When, For, In, While, Repeat, Break, Continue, Return, Yield, Is,
    And, Or, Not, Try, Catch, Fail,
    Edit, Move, Out, Copy,
    Region, Scope, Spawn, Select, Par, Simd, View,
    Trust, Extern, Any, SomeKw, Import, Export,
    // Punctuation
    LParen, RParen, LBracket, RBracket, LBrace, RBrace,
    Comma, Semi, Colon, At, Dot, DotDot, DotDotLt, DotDotEq, Question, QuestionDot,
    Arrow, FatArrow, PipeGt, Bang,
    Eq, EqEq, BangEq, Lt, LtEq, Gt, GtEq,
    Plus, Minus, Star, Slash, Percent, Amp, Pipe, Caret, Tilde, Shl, Shr,
    PlusEq, MinusEq, StarEq, SlashEq, PercentEq, AmpEq, PipeEq, CaretEq, ShlEq, ShrEq,
    Unknown, Eof,

    // Nodes: items
    File, Error, Name, Path,
    ImportDecl, ImportList, Attribute, Visibility,
    FnDecl, ParamList, Param, GenericList, Generic, Bounds,
    ReturnType, FromClause, ErrorClause, EffectClause, WhereClause, Constraint,
    TypeDecl, FieldList, Field, TupleFields, VariantList, Variant, VariantField, CanClause,
    AbilityDecl, AssocType, HasBlock, CanBlock, MemberList, Subscript,
    ConstDecl, StaticDecl, ExternDecl,
    // Nodes: types
    PathType, TypeArgs, OptionalType, SliceType, ArrayType, TupleType, FnType,
    RegionPtrType, RawPtrType, AnyType, SomeType, EscapingType, OverflowType,
    PlacedType, RangeType, FallibleType,
    // Nodes: statements
    Block, LetStmt, LetElse, AssignStmt, ExprStmt,
    // Nodes: expressions
    NameExpr, PlaceholderExpr, LiteralExpr, StringExpr, Interpolation,
    ParenExpr, TupleExpr, ArrayExpr, RepeatArrayExpr,
    FieldExpr, CallExpr, ArgList, Arg, IndexExpr, IndexArgs,
    PrefixExpr, CopyExpr, MoveExpr, BinaryExpr, RangeExpr, AtExpr, IsExpr, NotExpr,
    TryExpr, FailExpr, ElseExpr, CatchExpr, PipeExpr,
    IfExpr, WhenExpr, ArmList, Arm, Guard, SelectArm,
    Label, ForExpr, WhileExpr, RepeatExpr, BreakExpr, ContinueExpr, ReturnExpr, YieldExpr,
    ScopeExpr, SpawnExpr, ParExpr, SimdExpr, SelectExpr, TrustExpr, RegionExpr,
    ComptimeExpr, LambdaExpr, LambdaParams, LambdaParam,
    // Nodes: patterns
    WildcardPat, LiteralPat, RangePat, BindPat, PathPat, PatArgs, PatArg, RestPat,
    TuplePat, SlicePat, OrPat, AsPat,
}

impl Kind {
    pub fn is_trivia(self) -> bool {
        use Kind::*;
        matches!(self, Whitespace | Newline | LineComment | DocComment | BlockComment)
    }

    pub fn keyword(text: &str) -> Option<Kind> {
        use Kind::*;
        Some(match text {
            "true" => True, "false" => False, "null" => Null,
            "let" => Let, "var" => Var, "const" => Const, "static" => Static,
            "comptime" => Comptime, "type" => Type, "ability" => Ability,
            "if" => If, "else" => Else, "when" => When, "for" => For, "in" => In,
            "while" => While, "repeat" => Repeat, "break" => Break, "continue" => Continue,
            "return" => Return, "yield" => Yield, "is" => Is,
            "and" => And, "or" => Or, "not" => Not,
            "try" => Try, "catch" => Catch, "fail" => Fail,
            "edit" => Edit, "move" => Move, "out" => Out, "copy" => Copy,
            "region" => Region, "scope" => Scope, "spawn" => Spawn, "select" => Select,
            "par" => Par, "simd" => Simd, "view" => View,
            "trust" => Trust, "extern" => Extern, "any" => Any, "some" => SomeKw,
            "import" => Import, "export" => Export,
            _ => return None,
        })
    }

    /// Keywords proper; `true`, `false` and `null` are literals.
    pub fn is_keyword(self) -> bool {
        (self as u16) >= (Kind::Let as u16) && (self as u16) <= (Kind::Export as u16)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Token {
    pub kind: Kind,
    pub start: u32,
    pub end: u32,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Diagnostic {
    pub start: u32,
    pub end: u32,
    pub message: String,
    pub help: Option<String>,
    /// Other places that explain the error
    pub notes: Vec<Note>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Note {
    pub start: u32,
    pub end: u32,
    pub message: String,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct NodeId(pub u32);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Element {
    Node(NodeId),
    /// Index into `Tree::tokens`.
    Token(u32),
}

#[derive(Clone, Debug)]
pub struct Node {
    pub kind: Kind,
    pub children: Vec<Element>,
}

/// A lossless tree. Every token of the source, trivia included, appears
/// exactly once. Nodes live in a flat arena, so dropping or walking a very
/// deep tree doesn't use the call stack.
#[derive(Clone, Debug)]
pub struct Tree {
    pub tokens: Vec<Token>,
    pub nodes: Vec<Node>,
    pub root: NodeId,
}

impl Tree {
    pub fn node(&self, id: NodeId) -> &Node {
        &self.nodes[id.0 as usize]
    }

    pub fn token_text<'s>(&self, src: &'s str, index: u32) -> &'s str {
        let t = self.tokens[index as usize];
        &src[t.start as usize..t.end as usize]
    }

    /// Visits every element in source order with its depth.
    pub fn walk(&self, mut visit: impl FnMut(usize, Element)) {
        let mut stack = vec![(0, Element::Node(self.root))];
        while let Some((depth, element)) = stack.pop() {
            visit(depth, element);
            if let Element::Node(id) = element {
                stack.extend(self.node(id).children.iter().rev().map(|c| (depth + 1, *c)));
            }
        }
    }

    /// Rebuilds the source from the tree.
    pub fn text(&self, src: &str) -> String {
        let mut out = String::with_capacity(src.len());
        self.walk(|_, e| {
            if let Element::Token(i) = e {
                out.push_str(self.token_text(src, i));
            }
        });
        out
    }

    /// One line per node or token. Trivia is left out unless asked for.
    pub fn dump(&self, src: &str, trivia: bool) -> String {
        use std::fmt::Write;
        let mut out = String::new();
        self.walk(|depth, e| match e {
            Element::Node(id) => {
                let _ = writeln!(out, "{:w$}{:?}", "", self.node(id).kind, w = depth * 2);
            }
            Element::Token(i) => {
                let kind = self.tokens[i as usize].kind;
                if trivia || !kind.is_trivia() {
                    let text = self.token_text(src, i);
                    let _ = writeln!(out, "{:w$}{:?} {:?}", "", kind, text, w = depth * 2);
                }
            }
        });
        out
    }

    /// A compact S-expression of the first node of `kind`, for tests.
    pub fn sexpr(&self, src: &str, kind: Kind) -> Option<String> {
        let mut found = None;
        self.walk(|_, e| {
            if let Element::Node(id) = e
                && found.is_none()
                && self.node(id).kind == kind
            {
                found = Some(id);
            }
        });
        found.map(|id| self.sexpr_of(src, id))
    }

    fn sexpr_of(&self, src: &str, id: NodeId) -> String {
        let mut out = format!("({:?}", self.node(id).kind);
        for child in &self.node(id).children {
            match *child {
                Element::Node(n) => {
                    out.push(' ');
                    out.push_str(&self.sexpr_of(src, n));
                }
                Element::Token(t) if !self.tokens[t as usize].kind.is_trivia() => {
                    out.push(' ');
                    out.push_str(self.token_text(src, t));
                }
                Element::Token(_) => {}
            }
        }
        out.push(')');
        out
    }
}
