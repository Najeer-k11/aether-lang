//! Error-tolerant recursive descent, with precedence climbing for expressions.
//!
//! Every function leaves a well-formed tree behind, whatever the input. Errors
//! are recorded and the offending tokens are kept in `Error` nodes.

use crate::lexer::lex;
use crate::syntax::{Diagnostic, Element, Kind, Node, NodeId, Token, Tree};

pub struct Parse {
    pub tree: Tree,
    /// Lexer and parser errors, in source order.
    pub errors: Vec<Diagnostic>,
}

pub fn parse(src: &str) -> Parse {
    parse_with(src, false)
}

/// Parses a library interface, where bodies and definitions may be left out.
pub fn parse_interface(src: &str) -> Parse {
    parse_with(src, true)
}

fn parse_with(src: &str, interface: bool) -> Parse {
    let (tokens, errors) = lex(src);
    let mut p = Parser::new(src, tokens, errors);
    p.interface = interface;
    p.file();
    p.finish_tree()
}

/// Deeper nesting than this is reported instead of overflowing the stack.
const MAX_DEPTH: u32 = 200;

/// Binding strength, weakest first (spec 02 §5.6).
mod bp {
    pub const PIPE: u8 = 1;
    pub const ELSE: u8 = 2;
    pub const TRY: u8 = 3;
    pub const OR: u8 = 4;
    pub const AND: u8 = 5;
    pub const NOT: u8 = 6;
    pub const COMPARE: u8 = 7;
    pub const AT: u8 = 8;
    pub const RANGE: u8 = 9;
    pub const BIT_OR: u8 = 10;
    pub const XOR: u8 = 11;
    pub const BIT_AND: u8 = 12;
    pub const SHIFT: u8 = 13;
    pub const ADD: u8 = 14;
    pub const MUL: u8 = 15;
    pub const UNARY: u8 = 16;
}

/// A token that isn't trivia.
struct Sig {
    kind: Kind,
    /// Index into the full token list.
    index: u32,
    /// There is a line break between the previous token and this one.
    newline: bool,
    /// For an opening bracket: position of its partner, if it has one.
    close: Option<usize>,
}

/// Context that decides how newlines and `{` are read.
#[derive(Clone, Copy)]
struct Context {
    /// Newlines end statements. False inside `( )` and `[ ]`.
    newlines: bool,
    /// In the head of `if`, `for`, ...: a `{` opens the body.
    head: bool,
    /// In the initializer of `let Pattern = ... else { }`.
    stop_at_else: bool,
}

struct Parser<'s> {
    src: &'s str,
    tokens: Vec<Token>,
    sig: Vec<Sig>,
    pos: usize,
    /// Next token to put in the tree; may be trivia before `sig[pos]`.
    flushed: usize,
    pending: Vec<Element>,
    open: Vec<(Kind, usize)>,
    nodes: Vec<Node>,
    errors: Vec<Diagnostic>,
    last_error: Option<usize>,
    cx: Context,
    depth: u32,
    labels: Vec<&'s str>,
    interface: bool,
    /// Inside `extern "c" { ... }`
    foreign: bool,
}

fn is_open(k: Kind) -> bool {
    matches!(k, Kind::LParen | Kind::LBracket | Kind::LBrace | Kind::InterpOpen)
}

fn partner(k: Kind) -> Option<Kind> {
    Some(match k {
        Kind::RParen => Kind::LParen,
        Kind::RBracket => Kind::LBracket,
        Kind::RBrace => Kind::LBrace,
        Kind::InterpClose => Kind::InterpOpen,
        _ => return None,
    })
}

fn is_assign_op(k: Kind) -> bool {
    use Kind::*;
    matches!(
        k,
        Eq | PlusEq | MinusEq | StarEq | SlashEq | PercentEq | AmpEq | PipeEq | CaretEq | ShlEq | ShrEq
    )
}

/// After a `.`, keywords are ordinary names: `core.simd`, `mask.select(a, b)`.
fn is_member_name(k: Kind) -> bool {
    matches!(k, Kind::LIdent | Kind::UIdent) || k.is_keyword()
}

/// Keywords that only ever start an item.
fn is_item_keyword(k: Kind) -> bool {
    matches!(k, Kind::Import | Kind::Export | Kind::Type | Kind::Ability | Kind::Static | Kind::Extern | Kind::View)
}

impl<'s> Parser<'s> {
    fn new(src: &'s str, tokens: Vec<Token>, errors: Vec<Diagnostic>) -> Self {
        let mut sig: Vec<Sig> = Vec::with_capacity(tokens.len() / 2 + 1);
        let mut newline = false;
        for (i, t) in tokens.iter().enumerate() {
            if t.kind.is_trivia() {
                newline |= t.kind == Kind::Newline
                    || t.kind == Kind::BlockComment && src[t.start as usize..t.end as usize].contains('\n');
            } else {
                sig.push(Sig { kind: t.kind, index: i as u32, newline, close: None });
                newline = false;
            }
        }
        sig.push(Sig { kind: Kind::Eof, index: tokens.len() as u32, newline: true, close: None });

        // Pair up brackets. A closer that doesn't fit the innermost opener
        // closes the nearest one that it does fit.
        let mut stack: Vec<usize> = Vec::new();
        let mut counts = std::collections::HashMap::<Kind, usize>::new();
        for i in 0..sig.len() {
            let kind = sig[i].kind;
            if is_open(kind) {
                stack.push(i);
                *counts.entry(kind).or_default() += 1;
            } else if let Some(opener) = partner(kind)
                && counts.get(&opener).is_some_and(|n| *n > 0)
            {
                while let Some(top) = stack.pop() {
                    *counts.get_mut(&sig[top].kind).unwrap() -= 1;
                    if sig[top].kind == opener {
                        sig[top].close = Some(i);
                        break;
                    }
                }
            }
        }

        Parser {
            src,
            tokens,
            sig,
            pos: 0,
            flushed: 0,
            pending: Vec::new(),
            open: Vec::new(),
            nodes: Vec::new(),
            errors,
            last_error: None,
            cx: Context { newlines: true, head: false, stop_at_else: false },
            depth: 0,
            labels: Vec::new(),
            interface: false,
            foreign: false,
        }
    }

    fn finish_tree(mut self) -> Parse {
        debug_assert!(self.open.is_empty() && self.pending.len() == 1);
        let Some(Element::Node(root)) = self.pending.pop() else { unreachable!("file() builds one node") };
        self.errors.sort_by_key(|e| e.start);
        Parse { tree: Tree { tokens: self.tokens, nodes: self.nodes, root }, errors: self.errors }
    }

    // ---- Tokens -----------------------------------------------------------

    fn nth(&self, n: usize) -> Kind {
        self.sig.get(self.pos + n).map_or(Kind::Eof, |s| s.kind)
    }

    fn cur(&self) -> Kind {
        self.nth(0)
    }

    fn at(&self, k: Kind) -> bool {
        self.cur() == k
    }

    fn text_at(&self, pos: usize) -> &'s str {
        match self.sig.get(pos).and_then(|s| self.tokens.get(s.index as usize)) {
            Some(t) => &self.src[t.start as usize..t.end as usize],
            None => "",
        }
    }

    /// The current token is this contextual word.
    fn at_word(&self, word: &str) -> bool {
        self.at(Kind::LIdent) && self.text_at(self.pos) == word
    }

    /// A significant line break comes before the current token.
    fn nl(&self) -> bool {
        self.cx.newlines && self.sig[self.pos].newline
    }

    /// The current token is `k`, on the same line.
    fn here(&self, k: Kind) -> bool {
        self.at(k) && !self.nl()
    }

    fn word_here(&self, word: &str) -> bool {
        self.at_word(word) && !self.nl()
    }

    /// Kind of the token after the bracket pair that opens at `pos`.
    fn after_group(&self, pos: usize) -> Option<usize> {
        self.sig[pos].close.map(|c| c + 1)
    }

    fn bump(&mut self) {
        if self.at(Kind::Eof) {
            return;
        }
        self.flush_trivia();
        self.pending.push(Element::Token(self.flushed as u32));
        self.flushed += 1;
        self.pos += 1;
    }

    fn eat(&mut self, k: Kind) -> bool {
        let found = self.at(k);
        if found {
            self.bump();
        }
        found
    }

    fn expect(&mut self, k: Kind, what: &str) -> bool {
        let found = self.eat(k);
        if !found {
            self.error(format!("expected {what}"));
        }
        found
    }

    // ---- Tree building ----------------------------------------------------

    fn flush_trivia(&mut self) {
        let end = self.sig[self.pos].index as usize;
        while self.flushed < end {
            self.pending.push(Element::Token(self.flushed as u32));
            self.flushed += 1;
        }
    }

    /// Marks a place where a node may later begin.
    fn mark(&mut self) -> usize {
        self.flush_trivia();
        self.pending.len()
    }

    fn start(&mut self, kind: Kind) {
        let mark = self.mark();
        self.open.push((kind, mark));
    }

    fn start_at(&mut self, mark: usize, kind: Kind) {
        self.open.push((kind, mark));
    }

    fn finish(&mut self) {
        let (kind, mark) = self.open.pop().expect("finish without start");
        let children = self.pending.split_off(mark);
        self.nodes.push(Node { kind, children });
        self.pending.push(Element::Node(NodeId(self.nodes.len() as u32 - 1)));
    }

    /// Bumps the current token as a node of its own.
    fn leaf(&mut self, kind: Kind) {
        self.start(kind);
        self.bump();
        self.finish();
    }

    // ---- Errors -----------------------------------------------------------

    fn error(&mut self, message: impl Into<String>) {
        self.error_help(message, None);
    }

    fn error_help(&mut self, message: impl Into<String>, help: Option<&str>) {
        let message = message.into();
        // Something is missing at the end of the previous line.
        let missing = message.starts_with("expected") && self.sig[self.pos].newline;
        self.report(message, help, missing);
    }

    /// The current token can't start whatever belongs here.
    fn error_unexpected(&mut self, message: &str) {
        self.report(message.to_string(), None, self.at(Kind::Eof));
    }

    fn report(&mut self, mut message: String, help: Option<&str>, after_previous: bool) {
        // One error per place; later ones are consequences.
        if self.last_error == Some(self.pos) {
            return;
        }
        self.last_error = Some(self.pos);
        let s = &self.sig[self.pos];
        let previous = self.pos.checked_sub(1).map(|p| self.tokens[self.sig[p].index as usize]);
        let (start, end) = match previous {
            Some(t) if after_previous => (t.end, t.end),
            _ => self.tokens.get(s.index as usize).map_or((0, 0), |t| (t.start, t.end)),
        };
        if message.starts_with("expected") && !after_previous && s.kind != Kind::Eof {
            if s.kind.is_keyword() {
                message += &format!(", found the keyword `{}`", self.text_at(self.pos));
            } else if matches!(s.kind, Kind::StrStart | Kind::StrText) {
                message += ", found a string";
            } else {
                message += &format!(", found `{}`", self.text_at(self.pos));
            }
        }
        self.errors.push(Diagnostic { start, end, message, help: help.map(str::to_string), notes: Vec::new() });
    }

    /// Bumps one token, or a whole bracket group.
    fn skip_one(&mut self) {
        let end = match self.sig[self.pos].close {
            Some(c) => c + 1,
            None => self.pos + 1,
        };
        while self.pos < end && !self.at(Kind::Eof) {
            self.bump();
        }
    }

    /// Puts tokens into an `Error` node until `stop` says so.
    fn skip_until(&mut self, stop: impl Fn(&Self) -> bool) {
        if self.at(Kind::Eof) || stop(self) {
            return;
        }
        self.start(Kind::Error);
        while !self.at(Kind::Eof) && !stop(self) {
            self.skip_one();
        }
        self.finish();
    }

    /// Skips the rest of the line, staying inside the current block.
    fn skip_line(&mut self) {
        self.skip_until(|p| p.nl() || p.at(Kind::RBrace) || p.at(Kind::Semi));
    }

    /// Runs `f` one nesting level down, or gives up on the file.
    fn nested(&mut self, f: impl FnOnce(&mut Self)) {
        if self.depth >= MAX_DEPTH {
            self.error("this code is nested too deeply");
            self.skip_until(|_| false);
            return;
        }
        self.depth += 1;
        f(self);
        self.depth -= 1;
    }

    fn with(&mut self, cx: Context, f: impl FnOnce(&mut Self)) {
        let saved = std::mem::replace(&mut self.cx, cx);
        f(self);
        self.cx = saved;
    }

    /// Parses an expression whose following `{` opens a body.
    fn head_expr(&mut self) {
        let cx = Context { head: true, stop_at_else: false, ..self.cx };
        self.with(cx, |p| p.expr());
    }

    /// `open item, item, ... close`, with an optional trailing comma.
    fn group(&mut self, close: Kind, separator: Kind, mut item: impl FnMut(&mut Self)) {
        let end = self.sig[self.pos].close;
        // Without a closing bracket, let newlines limit the damage.
        let cx = Context { newlines: end.is_none(), head: false, stop_at_else: false };
        self.with(cx, |p| {
            p.bump();
            while !p.at(close) && !p.at(Kind::Eof) {
                let before = p.pos;
                item(p);
                if p.eat(separator) {
                    continue;
                }
                if p.at(close) {
                    break;
                }
                p.error(format!("expected `{}` or `{}`", symbol(separator), symbol(close)));
                if end.is_none() {
                    break;
                }
                p.skip_until(|p| p.at(separator) || Some(p.pos) >= end);
                if !p.eat(separator) && p.pos == before {
                    break;
                }
            }
        });
        if !self.eat(close) {
            self.error(format!("expected `{}`", symbol(close)));
        }
    }

    /// `{ item sep item ... }` where a separator is a newline or a comma.
    fn braced(&mut self, mut item: impl FnMut(&mut Self)) {
        if !self.at(Kind::LBrace) {
            return self.error("expected `{`");
        }
        let closed = self.sig[self.pos].close.is_some();
        let cx = Context { newlines: true, head: false, stop_at_else: false };
        self.with(cx, |p| {
            p.bump();
            while !p.at(Kind::RBrace) && !p.at(Kind::Eof) {
                if !closed && is_item_keyword(p.cur()) && p.sig[p.pos].newline {
                    break;
                }
                let before = p.pos;
                item(p);
                if p.eat(Kind::Comma) || p.eat(Kind::Semi) || p.at(Kind::RBrace) {
                    continue;
                }
                if !p.nl() || p.pos == before {
                    p.error("expected a new line or `,`");
                    let from = p.pos;
                    p.skip_until(|p| p.pos > from && p.nl() || p.at(Kind::RBrace));
                }
            }
        });
        self.expect(Kind::RBrace, "`}`");
    }

    // ---- Names ------------------------------------------------------------

    fn lower_name(&mut self, what: &str) {
        self.name(Kind::LIdent, Kind::UIdent, what, "a lowercase")
    }

    fn upper_name(&mut self, what: &str) {
        self.name(Kind::UIdent, Kind::LIdent, what, "an uppercase")
    }

    fn name(&mut self, wanted: Kind, wrong_case: Kind, what: &str, case: &str) {
        if self.at(wanted) {
            self.leaf(Kind::Name);
        } else if self.at(wrong_case) {
            let named = format!("give it another name: `init() = \"{}\"`", self.text_at(self.pos));
            let help = (self.foreign && what == "function").then_some(named.as_str());
            self.error_help(format!("{what} names start with {case} letter"), help);
            self.leaf(Kind::Name);
        } else if self.cur().is_keyword() && !self.nl() && !is_open(self.nth(1)) {
            let text = self.text_at(self.pos);
            self.error(format!("`{text}` is a keyword and can't be used as a {what} name"));
            self.leaf(Kind::Name);
        } else {
            self.error(format!("expected a {what} name"));
        }
    }

    /// `a.b.C`
    fn path(&mut self) {
        self.start(Kind::Path);
        self.path_segment();
        while self.at(Kind::Dot) && is_member_name(self.nth(1)) {
            self.bump();
            self.bump();
        }
        self.finish();
    }

    fn path_segment(&mut self) {
        if !self.eat(Kind::LIdent) && !self.eat(Kind::UIdent) {
            self.error("expected a name");
        }
    }

    // ---- Items ------------------------------------------------------------

    fn file(&mut self) {
        // Leading and trailing trivia belong to the file.
        self.open.push((Kind::File, 0));
        while !self.at(Kind::Eof) {
            if self.eat(Kind::Semi) {
                continue;
            }
            let before = self.pos;
            self.item();
            if self.at(Kind::Eof) || self.at(Kind::Semi) {
                continue;
            }
            if self.pos == before || !self.nl() {
                if self.at(Kind::LParen) {
                    self.error_help(
                        "expected a new line after this declaration",
                        Some("a type with a single variant starts with `|`, as in `type Id = | Id(u32)`"),
                    );
                } else {
                    self.error("expected a new line after this declaration");
                }
                let from = self.pos;
                self.skip_until(|p| p.pos > from && p.nl());
            }
        }
        self.flush_trivia();
        self.finish();
    }

    fn attributes(&mut self) {
        while self.at(Kind::At) {
            self.start(Kind::Attribute);
            self.bump();
            self.path();
            if self.here(Kind::LParen) {
                self.arg_list();
            }
            self.finish();
        }
    }

    fn visibility(&mut self) {
        if self.at(Kind::Export) {
            self.start(Kind::Visibility);
            self.bump();
            if self.here(Kind::LParen) {
                self.bump();
                if self.at_word("pkg") {
                    self.bump();
                } else {
                    self.error("expected `pkg`");
                }
                self.expect(Kind::RParen, "`)`");
            }
            self.finish();
        }
    }

    fn item(&mut self) {
        let mark = self.mark();
        self.attributes();
        self.visibility();
        match self.cur() {
            Kind::Import => self.import(mark),
            Kind::Const => self.const_decl(mark),
            Kind::Static => self.static_decl(mark),
            Kind::Extern => self.extern_decl(mark),
            Kind::Type | Kind::View => self.type_decl(mark),
            Kind::Ability => self.ability_decl(mark),
            Kind::Trust if self.nth(1) == Kind::Ability => self.ability_decl(mark),
            Kind::Comptime => self.fn_decl(mark, true),
            Kind::LIdent if matches!(self.nth(1), Kind::LParen | Kind::LBracket) => self.fn_decl(mark, true),
            Kind::LIdent | Kind::UIdent if matches!(self.nth(1), Kind::LIdent | Kind::UIdent) && self.foreign_item() => {}
            Kind::UIdent if self.nth(1) == Kind::LParen => {
                self.error("function names start with a lowercase letter");
                self.fn_decl(mark, true);
            }
            Kind::LIdent | Kind::UIdent | Kind::LBracket | Kind::LParen => self.has_or_can_block(mark),
            Kind::Let | Kind::Var => {
                self.error_help(
                    "`let` and `var` aren't allowed outside a function",
                    Some("use `const NAME = ...` or `static NAME: Type = ...`"),
                );
                self.skip_line();
            }
            _ => {
                self.error_unexpected("expected a declaration");
                let from = self.pos;
                self.skip_until(|p| p.pos > from && p.nl());
            }
        }
    }

    /// Recognizes declarations written the way other languages do.
    fn foreign_item(&mut self) -> bool {
        let help = match self.text_at(self.pos) {
            "fn" | "func" | "fun" | "def" => "functions need no keyword: `add(a: i32, b: i32): i32 = a + b`",
            "struct" | "class" | "enum" => "use `type Point { x: f64 }` or `type Shape = Circle(f64) | Empty`",
            "trait" | "interface" => "use `ability Name { ... }`",
            "impl" => "use `Point has { ... }` for methods and `Point can Display { ... }` for abilities",
            "pub" | "public" => "use `export`",
            _ => return false,
        };
        let word = self.text_at(self.pos);
        self.error_help(format!("`{word}` isn't an AETHER keyword"), Some(help));
        let from = self.pos;
        self.skip_until(|p| p.pos > from && p.nl());
        true
    }

    fn import(&mut self, mark: usize) {
        self.start_at(mark, Kind::ImportDecl);
        self.bump();
        if self.at_word("c") && self.nth(1) == Kind::StrStart {
            self.bump();
            self.string();
            return self.finish();
        }
        if self.at(Kind::LIdent) && self.nth(1) == Kind::Eq {
            self.leaf(Kind::Name);
            self.bump();
        }
        self.path();
        if self.at(Kind::Dot) && self.nth(1) == Kind::LBrace {
            self.bump();
            self.start(Kind::ImportList);
            self.group(Kind::RBrace, Kind::Comma, |p| p.path());
            self.finish();
        }
        self.finish();
    }

    fn const_decl(&mut self, mark: usize) {
        self.start_at(mark, Kind::ConstDecl);
        self.bump();
        self.upper_name("constant");
        if self.eat(Kind::Colon) {
            self.ty();
        }
        // In an ability, the value may be left out.
        if self.here(Kind::Eq) {
            self.bump();
            self.expr();
        }
        self.finish();
    }

    fn static_decl(&mut self, mark: usize) {
        self.start_at(mark, Kind::StaticDecl);
        self.bump();
        self.eat(Kind::Var);
        self.upper_name("static");
        if self.expect(Kind::Colon, "`:` and the type of this static") {
            self.ty();
        }
        if self.expect(Kind::Eq, "`=` and a value") {
            self.expr();
        }
        self.finish();
    }

    fn extern_decl(&mut self, mark: usize) {
        self.start_at(mark, Kind::ExternDecl);
        self.bump();
        if self.at(Kind::StrStart) {
            self.string();
        } else {
            self.error("expected the name of an ABI, such as `\"c\"`");
        }
        // The library that has the functions: `extern "c" from "SDL3" { ... }`
        if self.word_here("from") {
            self.start(Kind::FromClause);
            self.bump();
            if self.at(Kind::StrStart) {
                self.string();
            } else {
                self.error("expected the name of a library, such as `\"SDL3\"`");
            }
            self.finish();
        }
        if self.at(Kind::LBrace) {
            self.start(Kind::MemberList);
            let outer = std::mem::replace(&mut self.foreign, true);
            self.braced(|p| {
                let mark = p.mark();
                p.attributes();
                p.visibility();
                if p.at(Kind::Type) { p.type_decl(mark) } else { p.fn_decl(mark, false) }
            });
            self.foreign = outer;
            self.finish();
        } else {
            let mark = self.mark();
            self.fn_decl(mark, true);
        }
        self.finish();
    }

    fn fn_decl(&mut self, mark: usize, needs_body: bool) {
        self.start_at(mark, Kind::FnDecl);
        self.eat(Kind::Comptime);
        // Item-level functions can be called without a `.`, so only members
        // may be named after keywords.
        let member = self.open.iter().rev().nth(1).is_some_and(|(k, _)| *k == Kind::MemberList);
        if member && self.cur().is_keyword() && matches!(self.nth(1), Kind::LParen | Kind::LBracket) {
            self.leaf(Kind::Name);
        } else {
            self.lower_name("function");
        }
        if self.here(Kind::LBracket) {
            self.generics();
        }
        if self.here(Kind::LParen) {
            self.start(Kind::ParamList);
            self.group(Kind::RParen, Kind::Comma, |p| p.param());
            self.finish();
        } else {
            self.error("expected `(` and the parameters");
        }
        if self.here(Kind::Arrow) {
            self.error_help("a return type is written with `:`", Some("for example `area(s: Shape): f64`"));
            self.start(Kind::ReturnType);
            self.bump();
            self.ty();
            self.finish();
        } else if self.here(Kind::Colon) {
            self.start(Kind::ReturnType);
            self.bump();
            self.head_type();
            self.finish();
        }
        if self.word_here("from") {
            self.start(Kind::FromClause);
            self.bump();
            self.comma_names();
            self.finish();
        }
        self.error_clause();
        self.effect_clauses();
        self.where_clause();

        if self.here(Kind::Eq) {
            self.bump();
            self.expr();
        } else if self.here(Kind::LBrace) {
            self.block();
        } else if needs_body && !self.interface {
            self.error("expected `=` or `{` and the function body");
        }
        self.finish();
    }

    /// A type directly before a body, so that `in 0..=9 {` isn't misread.
    fn head_type(&mut self) {
        let cx = Context { head: true, ..self.cx };
        self.with(cx, |p| p.ty());
    }

    fn comma_names(&mut self) {
        loop {
            self.path();
            if !self.eat(Kind::Comma) {
                break;
            }
        }
    }

    fn error_clause(&mut self) {
        if !self.here(Kind::Bang) {
            return;
        }
        self.start(Kind::ErrorClause);
        self.bump();
        if self.at(Kind::LParen) {
            self.group(Kind::RParen, Kind::Pipe, |p| p.ty());
        } else if !self.eat(Kind::Underscore) {
            self.head_type();
        }
        self.finish();
    }

    fn effect_clauses(&mut self) {
        if self.word_here("pure") {
            self.leaf(Kind::EffectClause);
        }
        while self.word_here("uses") || self.word_here("forbids") {
            self.start(Kind::EffectClause);
            self.bump();
            loop {
                // `trust` is an effect name as well as a keyword.
                if !self.eat(Kind::Trust) {
                    self.path();
                }
                if !self.eat(Kind::Comma) {
                    break;
                }
            }
            self.finish();
        }
    }

    fn where_clause(&mut self) {
        if !self.word_here("where") {
            return;
        }
        self.start(Kind::WhereClause);
        self.bump();
        loop {
            self.start(Kind::Constraint);
            self.head_expr();
            if self.here(Kind::Colon) {
                self.bump();
                self.bounds();
            }
            self.finish();
            if !self.eat(Kind::Comma) {
                break;
            }
        }
        self.finish();
    }

    fn bounds(&mut self) {
        self.start(Kind::Bounds);
        loop {
            self.ty();
            if !self.eat(Kind::Plus) {
                break;
            }
        }
        self.finish();
    }

    fn generics(&mut self) {
        self.start(Kind::GenericList);
        self.group(Kind::RBracket, Kind::Comma, |p| {
            p.start(Kind::Generic);
            if p.eat(Kind::Comptime) {
                p.upper_name("compile-time parameter");
                if p.expect(Kind::Colon, "`:` and a type") {
                    p.ty();
                }
            } else {
                if matches!(p.cur(), Kind::LIdent | Kind::UIdent) {
                    p.leaf(Kind::Name);
                } else {
                    p.error("expected a type parameter");
                }
                if p.eat(Kind::Colon) {
                    p.bounds();
                }
            }
            p.finish();
        });
        self.finish();
    }

    fn param(&mut self) {
        self.start(Kind::Param);
        if matches!(self.cur(), Kind::Edit | Kind::Move | Kind::Out | Kind::Comptime) {
            self.bump();
        }
        if self.at_word("self") && self.nth(1) != Kind::Colon {
            self.leaf(Kind::Name);
            return self.finish();
        }
        // `by k: f32`: an external label, then the name.
        if matches!(self.cur(), Kind::LIdent) && matches!(self.nth(1), Kind::LIdent | Kind::UIdent) {
            self.leaf(Kind::Label);
        }
        self.lower_name("parameter");
        if self.expect(Kind::Colon, "`:` and the parameter's type") {
            if matches!(self.cur(), Kind::Edit | Kind::Move | Kind::Out) {
                let word = self.text_at(self.pos);
                self.error(format!("`{word}` goes before the parameter name, as in `{word} x: T`"));
                self.bump();
            }
            self.ty();
        }
        if self.eat(Kind::Eq) {
            self.expr();
        }
        self.finish();
    }

    fn type_decl(&mut self, mark: usize) {
        self.start_at(mark, Kind::TypeDecl);
        self.eat(Kind::View);
        self.expect(Kind::Type, "`type`");
        self.upper_name("type");
        if self.here(Kind::LBracket) {
            self.generics();
        }
        if self.here(Kind::Colon) {
            self.bump();
            self.ty();
        }
        if self.here(Kind::LBrace) {
            self.start(Kind::FieldList);
            self.braced(|p| p.field());
            self.finish();
        } else if self.here(Kind::LParen) {
            self.start(Kind::TupleFields);
            self.group(Kind::RParen, Kind::Comma, |p| p.ty());
            self.finish();
        } else if self.here(Kind::Eq) {
            self.bump();
            if self.at_word("distinct") {
                self.bump();
                self.ty();
            } else if self.at(Kind::Pipe) || self.starts_variants() {
                self.variants();
            } else {
                self.ty();
            }
        } else if !self.interface && !self.foreign {
            self.error("expected `{`, `(` or `=` and the definition of this type");
        }
        self.can_clause();
        self.finish();
    }

    /// `Name |` or `Name(...) |`
    fn starts_variants(&self) -> bool {
        self.at(Kind::UIdent)
            && match self.nth(1) {
                Kind::Pipe => true,
                Kind::LParen => self.after_group(self.pos + 1).is_some_and(|i| self.sig[i].kind == Kind::Pipe),
                _ => false,
            }
    }

    fn variants(&mut self) {
        self.start(Kind::VariantList);
        self.eat(Kind::Pipe);
        loop {
            self.start(Kind::Variant);
            self.upper_name("variant");
            if self.here(Kind::LParen) {
                self.group(Kind::RParen, Kind::Comma, |p| {
                    p.start(Kind::VariantField);
                    if p.at(Kind::LIdent) && p.nth(1) == Kind::Colon {
                        p.leaf(Kind::Name);
                        p.bump();
                    }
                    p.ty();
                    p.finish();
                });
            }
            self.finish();
            // A leading `|` continues the list on the next line.
            if !self.eat(Kind::Pipe) {
                break;
            }
        }
        self.finish();
    }

    fn field(&mut self) {
        self.start(Kind::Field);
        self.attributes();
        self.visibility();
        self.lower_name("field");
        if self.expect(Kind::Colon, "`:` and the field's type") {
            self.ty();
        }
        if self.here(Kind::Eq) {
            self.bump();
            self.expr();
        }
        self.finish();
    }

    fn can_clause(&mut self) {
        if !self.word_here("can") {
            return;
        }
        self.start(Kind::CanClause);
        self.bump();
        loop {
            self.ty();
            if !self.eat(Kind::Comma) {
                break;
            }
        }
        self.finish();
    }

    fn ability_decl(&mut self, mark: usize) {
        self.start_at(mark, Kind::AbilityDecl);
        self.eat(Kind::Trust);
        self.bump();
        self.upper_name("ability");
        if self.here(Kind::LBracket) {
            self.generics();
        }
        if self.here(Kind::Colon) {
            self.bump();
            self.bounds();
        }
        if !self.interface || self.here(Kind::LBrace) {
            self.members(false);
        }
        self.finish();
    }

    fn has_or_can_block(&mut self, mark: usize) {
        // `[T] Vec[T] has` introduces parameters; `[T] has` is about slices.
        let leading_generics = self.at(Kind::LBracket)
            && !self.after_group(self.pos).is_some_and(|i| matches!(self.text_at(i), "has" | "can"));
        if leading_generics {
            self.generics();
        }
        self.ty();
        if self.word_here("has") {
            self.start_at(mark, Kind::HasBlock);
            self.bump();
            self.where_clause();
            self.members(true);
        } else if self.word_here("can") {
            self.start_at(mark, Kind::CanBlock);
            self.can_clause();
            self.where_clause();
            if self.here(Kind::LBrace) {
                self.members(true);
            }
        } else {
            self.start_at(mark, Kind::Error);
            self.error_help(
                "expected `has` or `can` after this type",
                Some("`Point has { ... }` adds methods, `Point can Display { ... }` adds an ability"),
            );
        }
        self.finish();
    }

    fn members(&mut self, needs_body: bool) {
        self.start(Kind::MemberList);
        self.braced(|p| p.member(needs_body));
        self.finish();
    }

    fn member(&mut self, needs_body: bool) {
        let mark = self.mark();
        self.attributes();
        self.visibility();
        match self.cur() {
            Kind::Const => self.const_decl(mark),
            Kind::Type => {
                self.start_at(mark, Kind::AssocType);
                self.bump();
                self.upper_name("type");
                if self.here(Kind::Colon) {
                    self.bump();
                    self.bounds();
                }
                if self.here(Kind::Eq) {
                    self.bump();
                    self.ty();
                }
                self.finish();
            }
            Kind::LIdent if self.at_word("subscript") => {
                self.start_at(mark, Kind::Subscript);
                self.bump();
                if self.at(Kind::LParen) {
                    self.start(Kind::ParamList);
                    self.group(Kind::RParen, Kind::Comma, |p| p.param());
                    self.finish();
                } else {
                    self.error("expected `(` and the parameters");
                }
                if self.expect(Kind::Colon, "`:` and the element type") {
                    self.head_type();
                }
                if self.here(Kind::LBrace) {
                    self.block();
                } else if needs_body && !self.interface {
                    self.error("expected `{`");
                }
                self.finish();
            }
            // Methods are called with a `.`, so they may be named after keywords.
            k if is_member_name(k) => self.fn_decl(mark, needs_body),
            _ => {
                self.error_unexpected("expected a method, `const` or `type`");
                let from = self.pos;
                self.skip_until(|p| p.pos > from && p.nl() || p.at(Kind::RBrace));
            }
        }
    }

    // ---- Types ------------------------------------------------------------

    fn ty(&mut self) {
        self.nested(|p| {
            let mark = p.mark();
            p.type_prefix();
            loop {
                if p.here(Kind::Question) {
                    p.start_at(mark, Kind::OptionalType);
                    p.bump();
                } else if p.word_here("at") {
                    p.start_at(mark, Kind::PlacedType);
                    p.bump();
                    p.path();
                } else if p.here(Kind::In) {
                    p.start_at(mark, Kind::RangeType);
                    p.bump();
                    p.expr_bp(bp::RANGE);
                } else {
                    break;
                }
                p.finish();
            }
        });
    }

    /// Prefixes bind tighter than `?`: `^Node?` is an optional `^Node`.
    fn type_prefix(&mut self) {
        let kind = match self.cur() {
            Kind::Caret => Kind::RegionPtrType,
            Kind::Star => Kind::RawPtrType,
            Kind::Any => Kind::AnyType,
            Kind::SomeKw => Kind::SomeType,
            Kind::LIdent if self.at_word("escaping") && self.nth(1) == Kind::LParen => Kind::EscapingType,
            Kind::LIdent
                if (self.at_word("wrap") || self.at_word("sat"))
                    && matches!(self.nth(1), Kind::LIdent | Kind::UIdent)
                    && !self.sig[self.pos + 1].newline
                    && !matches!(self.text_at(self.pos + 1), "at" | "can" | "has") =>
            {
                Kind::OverflowType
            }
            _ => return self.type_atom(),
        };
        self.nested(|p| {
            p.start(kind);
            p.bump();
            if kind == Kind::RawPtrType {
                p.eat(Kind::Var);
            }
            p.type_prefix();
            p.finish();
        });
    }

    fn type_atom(&mut self) {
        match self.cur() {
            Kind::LIdent | Kind::UIdent => {
                self.start(Kind::PathType);
                self.path();
                if self.here(Kind::LBracket) {
                    self.start(Kind::TypeArgs);
                    self.group(Kind::RBracket, Kind::Comma, |p| p.type_arg());
                    self.finish();
                }
                self.finish();
            }
            Kind::LBracket => {
                let mark = self.mark();
                let mut array = false;
                self.group(Kind::RBracket, Kind::Comma, |p| {
                    p.ty();
                    if p.eat(Kind::Semi) {
                        array = true;
                        p.expr();
                    }
                });
                self.start_at(mark, if array { Kind::ArrayType } else { Kind::SliceType });
                self.finish();
            }
            Kind::LParen => {
                let mark = self.mark();
                let mut convention = false;
                self.group(Kind::RParen, Kind::Comma, |p| {
                    // `(edit T) -> R`: how the function takes its argument.
                    if matches!(p.cur(), Kind::Edit | Kind::Move) {
                        convention = true;
                        p.bump();
                    }
                    p.ty();
                });
                if convention && !self.here(Kind::Arrow) {
                    self.error("expected `->`, because `edit` and `move` only fit in a function type");
                }
                if self.here(Kind::Arrow) {
                    self.start_at(mark, Kind::FnType);
                    self.bump();
                    self.ty();
                    self.error_clause();
                    self.effect_clauses();
                } else {
                    self.start_at(mark, Kind::TupleType);
                }
                self.finish();
            }
            Kind::Amp => {
                self.error_help("AETHER has no `&T` types", Some("parameters are read-only views already; use `edit x: T` to change one"));
                self.bump();
            }
            _ => self.error("expected a type"),
        }
    }

    /// A type or a compile-time value.
    fn type_arg(&mut self) {
        match self.cur() {
            Kind::Int | Kind::Float | Kind::Char | Kind::Byte | Kind::True | Kind::False | Kind::Minus | Kind::StrStart | Kind::LBrace => {
                self.expr()
            }
            _ => {
                let mark = self.mark();
                self.ty();
                // `Generator[str ! io.Error]`: each element may be an error.
                if self.here(Kind::Bang) {
                    self.start_at(mark, Kind::FallibleType);
                    self.error_clause();
                    self.finish();
                }
            }
        }
    }

    // ---- Statements -------------------------------------------------------

    fn block(&mut self) {
        self.block_with(false);
    }

    /// With `closure`, the block may start with parameters: `{ i => print(i) }`.
    fn block_with(&mut self, closure: bool) {
        if !self.at(Kind::LBrace) {
            return self.error("expected `{`");
        }
        self.nested(|p| {
            p.start(Kind::Block);
            let closed = p.sig[p.pos].close.is_some();
            let cx = Context { newlines: true, head: false, stop_at_else: false };
            p.with(cx, |p| {
                p.bump();
                if closure && p.at_lambda() {
                    p.lambda_params();
                }
                while !p.at(Kind::RBrace) && !p.at(Kind::Eof) {
                    if p.eat(Kind::Semi) {
                        continue;
                    }
                    if !closed && is_item_keyword(p.cur()) && p.sig[p.pos].newline {
                        break;
                    }
                    let before = p.pos;
                    p.stmt();
                    if p.at(Kind::RBrace) || p.at(Kind::Semi) || p.at(Kind::Eof) {
                        continue;
                    }
                    if p.pos == before || !p.nl() {
                        p.error("expected a new line or `;` after this statement");
                        if p.pos == before {
                            p.start(Kind::Error);
                            p.skip_one();
                            p.finish();
                        }
                        p.skip_line();
                    }
                }
            });
            p.expect(Kind::RBrace, "`}` to close this block");
            p.finish();
        });
    }

    fn stmt(&mut self) {
        let mark = self.mark();
        self.attributes();
        match self.cur() {
            Kind::Let | Kind::Var => self.let_stmt(mark),
            Kind::Const => self.const_decl(mark),
            Kind::Else => {
                self.error_help("`else` must be on the same line as the `}` before it", Some("write `} else {`"));
                self.skip_line();
            }
            _ => self.expr_or_assign(Kind::ExprStmt, mark),
        }
    }

    fn let_stmt(&mut self, mark: usize) {
        self.start_at(mark, Kind::LetStmt);
        self.bump();
        let first = self.pos;
        self.pattern();
        // An uppercase name or a literal can fail to match, so `else` then
        // belongs to the `let` and not to the initializer (spec 02 §5.3).
        let refutable = self.sig[first..self.pos].iter().any(|s| {
            matches!(s.kind, Kind::UIdent | Kind::Int | Kind::Float | Kind::Char | Kind::Byte | Kind::StrStart)
                || matches!(s.kind, Kind::True | Kind::False | Kind::LBracket)
        });
        if self.eat(Kind::Colon) {
            self.ty();
        }
        if self.expect(Kind::Eq, "`=` and a value") {
            let cx = Context { stop_at_else: refutable, ..self.cx };
            self.with(cx, |p| p.expr());
        }
        if refutable && self.here(Kind::Else) {
            self.start(Kind::LetElse);
            self.bump();
            self.block();
            self.finish();
        }
        self.finish();
    }

    /// `place = value`, `place += value` or an expression. `wrap` is the node
    /// for a plain expression; `Eof` means none.
    fn expr_or_assign(&mut self, wrap: Kind, mark: usize) {
        self.expr();
        if is_assign_op(self.cur()) && !self.nl() {
            self.start_at(mark, Kind::AssignStmt);
            self.bump();
            self.expr();
            self.finish();
        } else if wrap != Kind::Eof && self.pending.len() > mark {
            self.start_at(mark, wrap);
            self.finish();
        }
    }

    /// The body of a closure or an arm, where assignment is allowed.
    fn body_expr(&mut self) {
        let mark = self.mark();
        self.expr_or_assign(Kind::Eof, mark);
    }

    // ---- Expressions ------------------------------------------------------

    fn expr(&mut self) {
        self.expr_bp(0)
    }

    fn starts_expr(&self) -> bool {
        use Kind::*;
        match self.cur() {
            LBrace => !self.cx.head,
            LIdent | UIdent | Underscore | Int | Float | Char | Byte | ByteStr | RawStr | True | False | Null
            | StrStart | LParen | LBracket | Minus | Tilde | Caret | Star | Bang | DotDotLt | DotDotEq | If | When
            | For | While | Repeat | Break | Continue | Return | Yield | Not | Try | Fail | Edit | Move | Copy
            | Region | Scope | Spawn | Select | Par | Simd | Trust | Comptime => true,
            _ => false,
        }
    }

    fn expr_bp(&mut self, min: u8) {
        self.nested(|p| p.expr_inner(min));
    }

    fn expr_inner(&mut self, min: u8) {
        use Kind::*;
        let mark = self.mark();
        self.prefix();
        loop {
            // Only `|` and `|>` may continue an expression from the next line.
            if self.nl() && !matches!(self.cur(), Pipe | PipeGt) {
                break;
            }
            let (level, node) = match self.cur() {
                Star | Slash | Percent => (bp::MUL, BinaryExpr),
                Plus | Minus => (bp::ADD, BinaryExpr),
                Shl | Shr => (bp::SHIFT, BinaryExpr),
                Amp => (bp::BIT_AND, BinaryExpr),
                Caret => (bp::XOR, BinaryExpr),
                Pipe => (bp::BIT_OR, BinaryExpr),
                DotDotLt | DotDotEq | DotDot => (bp::RANGE, RangeExpr),
                LIdent if self.at_word("at") => (bp::AT, AtExpr),
                EqEq | BangEq | Lt | LtEq | Gt | GtEq => (bp::COMPARE, BinaryExpr),
                Is => (bp::COMPARE, IsExpr),
                And => (bp::AND, BinaryExpr),
                Or => (bp::OR, BinaryExpr),
                Else if !self.cx.stop_at_else => (bp::ELSE, ElseExpr),
                Catch => (bp::ELSE, CatchExpr),
                PipeGt => (bp::PIPE, PipeExpr),
                _ => break,
            };
            if level < min {
                break;
            }
            self.start_at(mark, node);
            let op = self.cur();
            self.bump();
            match op {
                LIdent => self.path(),
                Is => self.pattern(),
                Catch => self.catch_body(),
                Else => self.expr_bp(level),
                DotDot => {
                    // `a..` is open-ended; `a..b` doesn't exist.
                    if !self.nl() && self.starts_expr() {
                        self.error_help("a range needs `..<` or `..=`", Some("`0..<n` leaves `n` out, `0..=n` includes it"));
                        self.expr_bp(level + 1);
                    }
                }
                _ => self.expr_bp(level + 1),
            }
            self.finish();

            if level == bp::COMPARE && !self.nl() && matches!(self.cur(), EqEq | BangEq | Lt | LtEq | Gt | GtEq | Is) {
                self.error_help("comparisons can't be chained", Some("write `a < b and b < c`"));
            }
            if level == bp::RANGE && !self.nl() && matches!(self.cur(), DotDotLt | DotDotEq | DotDot) {
                self.error("ranges can't be chained");
            }
        }
    }

    fn catch_body(&mut self) {
        if !self.at(Kind::LBrace) {
            self.error_help("expected `{` after `catch`", Some("use `else` for a fallback value"));
        } else if self.brace_has_arms() {
            self.arms();
        } else {
            self.block();
        }
    }

    /// Tells `{ Pattern -> ... }` from `{ statements }`.
    fn brace_has_arms(&self) -> bool {
        let mut i = self.pos + 1;
        loop {
            let s = &self.sig[i];
            match s.kind {
                Kind::Arrow => return true,
                Kind::Eof | Kind::RBrace | Kind::LBrace | Kind::Semi | Kind::FatArrow => return false,
                k if is_assign_op(k) => return false,
                // `A` newline `| B -> ...` is still one pattern.
                k if s.newline && i > self.pos + 1 && k != Kind::Pipe && self.sig[i - 1].kind != Kind::Pipe => {
                    return false;
                }
                _ => {}
            }
            i = s.close.unwrap_or(i) + 1;
        }
    }

    fn unary(&mut self, node: Kind, operand: u8) {
        self.start(node);
        self.bump();
        self.expr_bp(operand);
        self.finish();
    }

    /// Bumps a keyword, then an expression if one follows on this line.
    fn jump(&mut self, node: Kind) {
        self.start(node);
        self.bump();
        if !self.nl() && self.starts_expr() {
            self.expr();
        }
        self.finish();
    }

    fn at_lambda(&self) -> bool {
        match self.cur() {
            Kind::LIdent | Kind::Underscore => self.nth(1) == Kind::FatArrow,
            Kind::Edit | Kind::Move => self.nth(1) == Kind::LIdent && self.nth(2) == Kind::FatArrow,
            Kind::LParen => self.after_group(self.pos).is_some_and(|i| self.sig[i].kind == Kind::FatArrow),
            _ => false,
        }
    }

    fn prefix(&mut self) {
        use Kind::*;
        if self.at_lambda() {
            return self.lambda();
        }
        match self.cur() {
            Minus | Tilde | Caret | Star => self.unary(PrefixExpr, bp::UNARY),
            Copy => self.unary(CopyExpr, bp::UNARY),
            Move => self.unary(MoveExpr, bp::UNARY),
            Not => self.unary(NotExpr, bp::NOT),
            Bang => {
                self.error("`!` isn't an operator here; use `not`");
                self.unary(NotExpr, bp::NOT);
            }
            Amp => {
                self.error_help("AETHER has no reference operator", Some("use `edit x` to let a function change `x`"));
                self.unary(Error, bp::UNARY);
            }
            Try => self.unary(TryExpr, bp::TRY),
            Spawn => self.unary(SpawnExpr, bp::TRY),
            Comptime => self.unary(ComptimeExpr, bp::TRY),
            DotDotLt | DotDotEq => self.unary(RangeExpr, bp::BIT_OR),
            Fail => self.unary(FailExpr, 0),
            Return => self.jump(ReturnExpr),
            Yield => self.jump(YieldExpr),
            Break => {
                self.start(BreakExpr);
                self.bump();
                if !self.nl() && self.at_known_label() {
                    self.leaf(Label);
                }
                if !self.nl() && self.starts_expr() {
                    self.expr();
                }
                self.finish();
            }
            Continue => {
                self.start(ContinueExpr);
                self.bump();
                if self.here(LIdent) {
                    if !self.at_known_label() {
                        let name = self.text_at(self.pos);
                        self.error(format!("no enclosing loop is labeled `{name}`"));
                    }
                    self.leaf(Label);
                }
                self.finish();
            }
            Edit | Out => {
                let word = self.text_at(self.pos);
                self.error(format!("`{word}` is only allowed directly before a call argument"));
                self.unary(Error, bp::UNARY);
            }
            _ => self.postfix(),
        }
    }

    fn at_known_label(&self) -> bool {
        self.at(Kind::LIdent) && self.labels.contains(&self.text_at(self.pos))
    }

    fn lambda(&mut self) {
        self.start(Kind::LambdaExpr);
        self.lambda_params();
        // A closure can't jump to a loop outside it.
        let labels = std::mem::take(&mut self.labels);
        self.body_expr();
        self.labels = labels;
        self.finish();
    }

    /// The parameters of a closure and the arrow after them.
    fn lambda_params(&mut self) {
        self.start(Kind::LambdaParams);
        if self.at(Kind::LParen) {
            self.group(Kind::RParen, Kind::Comma, |p| p.lambda_param());
        } else {
            self.lambda_param();
        }
        self.finish();
        self.expect(Kind::FatArrow, "`=>`");
    }

    fn lambda_param(&mut self) {
        self.start(Kind::LambdaParam);
        if matches!(self.cur(), Kind::Edit | Kind::Move) {
            self.bump();
        }
        self.pattern();
        if self.eat(Kind::Colon) {
            self.ty();
        }
        self.finish();
    }

    fn postfix(&mut self) {
        let mark = self.mark();
        let before = self.pos;
        self.primary();
        if self.pos == before {
            return;
        }
        loop {
            match self.cur() {
                // A leading `.` continues the expression on the next line.
                Kind::Dot | Kind::QuestionDot => {
                    self.start_at(mark, Kind::FieldExpr);
                    self.bump();
                    match self.cur() {
                        Kind::Int => self.leaf(Kind::Name),
                        k if is_member_name(k) && !self.nl() => self.leaf(Kind::Name),
                        _ => self.error("expected a field or method name"),
                    }
                    self.finish();
                }
                Kind::LParen if !self.nl() => {
                    self.start_at(mark, Kind::CallExpr);
                    self.arg_list();
                    if self.here(Kind::LBrace) && !self.cx.head {
                        self.block_with(true);
                    }
                    self.finish();
                }
                // `column { ... }`: a call with nothing but a block
                Kind::LBrace if !self.nl() && !self.cx.head && self.sig[self.pos - 1].kind == Kind::LIdent => {
                    self.start_at(mark, Kind::CallExpr);
                    self.block_with(true);
                    self.finish();
                }
                Kind::LBracket if !self.nl() => {
                    self.start_at(mark, Kind::IndexExpr);
                    self.start(Kind::IndexArgs);
                    self.group(Kind::RBracket, Kind::Comma, |p| p.index_arg());
                    self.finish();
                    self.finish();
                }
                _ => break,
            }
        }
    }

    fn arg_list(&mut self) {
        self.start(Kind::ArgList);
        self.group(Kind::RParen, Kind::Comma, |p| {
            p.start(Kind::Arg);
            if p.eat(Kind::DotDot) {
                p.expr();
                return p.finish();
            }
            if matches!(p.cur(), Kind::LIdent | Kind::UIdent) && p.nth(1) == Kind::Colon {
                p.leaf(Kind::Label);
                p.bump();
            }
            if matches!(p.cur(), Kind::Edit | Kind::Move | Kind::Out) && !p.at_lambda() {
                p.bump();
            }
            p.expr();
            p.finish();
        });
        self.finish();
    }

    /// `name[...]` holds indexes or type arguments; name resolution decides
    /// which. Only syntax that can't be an expression is parsed as a type.
    fn index_arg(&mut self) {
        if self.at(Kind::DotDot) {
            self.leaf(Kind::RangeExpr);
        } else if self.looks_like_type(self.pos) {
            self.type_arg();
        } else {
            self.expr();
        }
    }

    fn looks_like_type(&self, mut i: usize) -> bool {
        // `[[T?]]`: look inside the brackets.
        while self.sig[i].kind == Kind::LBracket {
            i += 1;
        }
        match self.sig[i].kind {
            Kind::Any | Kind::SomeKw => return true,
            Kind::Star if self.sig[i + 1].kind == Kind::Var => return true,
            Kind::LIdent if self.text_at(i) == "escaping" && self.sig[i + 1].kind == Kind::LParen => return true,
            _ => {}
        }
        loop {
            match self.sig[i].kind {
                Kind::Question | Kind::Arrow | Kind::In | Kind::Bang => return true,
                Kind::LIdent | Kind::UIdent | Kind::Dot | Kind::Caret | Kind::Star => {}
                Kind::LParen | Kind::LBracket if self.sig[i].close.is_some() => {}
                _ => return false,
            }
            i = self.sig[i].close.unwrap_or(i) + 1;
        }
    }

    fn primary(&mut self) {
        use Kind::*;
        match self.cur() {
            LIdent if self.nth(1) == Colon && matches!(self.nth(2), For | While | Repeat | Par | Simd) => {
                let name = self.text_at(self.pos);
                let mark = self.mark();
                self.leaf(Label);
                self.bump();
                self.labels.push(name);
                self.primary_loop(mark);
                self.labels.pop();
            }
            LIdent | UIdent => self.leaf(NameExpr),
            Underscore => {
                if self.nth(1) != Dot {
                    self.error_help("`_` isn't a value", Some("`_.name` is short for `x => x.name`"));
                }
                self.leaf(PlaceholderExpr);
            }
            Int | Float | Char | Byte | ByteStr | RawStr | True | False | Null => self.leaf(LiteralExpr),
            StrStart => self.string(),
            LParen => {
                let mark = self.mark();
                let mut count = 0;
                let mut trailing = false;
                self.group(RParen, Comma, |p| {
                    count += 1;
                    p.expr();
                    trailing = p.at(Comma);
                });
                self.start_at(mark, if count == 1 && !trailing { ParenExpr } else { TupleExpr });
                self.finish();
            }
            LBracket => {
                let mark = self.mark();
                let mut kind = ArrayExpr;
                self.group(RBracket, Comma, |p| {
                    p.expr();
                    if p.eat(Semi) {
                        kind = RepeatArrayExpr;
                        p.expr();
                    }
                });
                self.start_at(mark, kind);
                self.finish();
            }
            LBrace if !self.cx.head => self.block(),
            If => self.if_expr(),
            When => {
                self.start(WhenExpr);
                self.bump();
                self.head_expr();
                self.arms();
                self.finish();
            }
            For | While | Repeat | Par | Simd => {
                let mark = self.mark();
                self.primary_loop(mark);
            }
            Scope => {
                self.start(ScopeExpr);
                self.bump();
                self.block();
                self.finish();
            }
            Select => {
                self.start(SelectExpr);
                self.bump();
                self.braced(|p| {
                    p.start(SelectArm);
                    p.pattern();
                    if p.expect(Eq, "`=` and what to wait for") {
                        p.expr();
                    }
                    p.arm_body();
                    p.finish();
                });
                self.finish();
            }
            Trust => {
                self.start(TrustExpr);
                self.bump();
                if matches!(self.cur(), StrStart | RawStr) {
                    self.primary();
                } else {
                    self.error_help("expected the reason why this is safe", Some("`trust \"reason\" { ... }`"));
                }
                self.block();
                self.finish();
            }
            Region => {
                self.start(RegionExpr);
                self.bump();
                self.lower_name("region");
                if self.eat(Eq) {
                    self.head_expr();
                }
                self.block();
                self.finish();
            }
            _ => self.error("expected an expression"),
        }
    }

    fn primary_loop(&mut self, mark: usize) {
        use Kind::*;
        match self.cur() {
            For => {
                self.start_at(mark, ForExpr);
                self.bump();
                self.eat(Edit);
                self.pattern();
                if self.expect(In, "`in`") {
                    self.head_expr();
                }
                self.block();
            }
            While => {
                self.start_at(mark, WhileExpr);
                self.bump();
                self.head_expr();
                self.block();
            }
            Repeat => {
                self.start_at(mark, RepeatExpr);
                self.bump();
                self.block();
            }
            // `par for`, `par(chunk: 64) for`, `par join(a, b)`, `simd for`
            _ => {
                let par = self.at(Par);
                self.start_at(mark, if par { ParExpr } else { SimdExpr });
                self.bump();
                if par && self.here(LParen) {
                    self.arg_list();
                }
                if par && matches!(self.cur(), LIdent | UIdent) {
                    self.nested(|p| p.postfix());
                } else if self.at(For) {
                    let inner = self.mark();
                    self.primary_loop(inner);
                } else {
                    self.error("expected `for`");
                }
            }
        }
        self.finish();
    }

    fn if_expr(&mut self) {
        // `else if` chains nest to the right. Collect the open nodes in a
        // loop, so that a long chain doesn't recurse.
        let mut open = 0;
        loop {
            self.start(Kind::IfExpr);
            open += 1;
            self.bump();
            self.eat(Kind::Comptime);
            self.head_expr();
            self.block();
            if !self.here(Kind::Else) {
                break;
            }
            self.bump();
            if !self.at(Kind::If) {
                self.block();
                break;
            }
        }
        for _ in 0..open {
            self.finish();
        }
    }

    fn arms(&mut self) {
        self.start(Kind::ArmList);
        self.braced(|p| {
            p.start(Kind::Arm);
            if !p.eat(Kind::Else) {
                p.pattern();
                if p.at(Kind::If) {
                    p.start(Kind::Guard);
                    p.bump();
                    p.expr();
                    p.finish();
                }
            }
            p.arm_body();
            p.finish();
        });
        self.finish();
    }

    fn arm_body(&mut self) {
        if self.at(Kind::FatArrow) {
            self.error("an arm uses `->`; `=>` makes a closure");
            self.bump();
            self.body_expr();
        } else if self.expect(Kind::Arrow, "`->`") {
            self.body_expr();
        }
    }

    fn string(&mut self) {
        self.start(Kind::StringExpr);
        self.bump();
        loop {
            match self.cur() {
                Kind::StrText => self.bump(),
                Kind::StrEnd => {
                    self.bump();
                    break;
                }
                Kind::InterpOpen => {
                    self.start(Kind::Interpolation);
                    let closed = self.sig[self.pos].close.is_some();
                    let cx = Context { newlines: !closed, head: false, stop_at_else: false };
                    self.with(cx, |p| {
                        p.bump();
                        p.expr();
                        p.eat(Kind::FmtSpec);
                        if !p.at(Kind::InterpClose) && closed {
                            p.error("expected `}` to end the interpolated value");
                            p.skip_until(|p| p.at(Kind::InterpClose));
                        }
                    });
                    self.eat(Kind::InterpClose);
                    self.finish();
                }
                // Unclosed; the lexer has reported it.
                _ => break,
            }
        }
        self.finish();
    }

    // ---- Patterns ---------------------------------------------------------

    fn pattern(&mut self) {
        self.nested(|p| {
            let mark = p.mark();
            p.pattern_atom();
            if p.at(Kind::Pipe) {
                p.start_at(mark, Kind::OrPat);
                while p.eat(Kind::Pipe) {
                    p.pattern_atom();
                }
                p.finish();
            }
            if p.word_here("as") {
                p.start_at(mark, Kind::AsPat);
                p.bump();
                p.lower_name("variable");
                p.finish();
            }
        });
    }

    fn pattern_atom(&mut self) {
        use Kind::*;
        match self.cur() {
            Underscore => self.leaf(WildcardPat),
            Int | Float | Char | Byte | Minus | True | False | Null | ByteStr | RawStr | StrStart => {
                let mark = self.mark();
                self.literal();
                let range = matches!(self.cur(), DotDotEq | DotDotLt);
                self.start_at(mark, if range { RangePat } else { LiteralPat });
                if range {
                    self.bump();
                    self.literal();
                }
                self.finish();
            }
            Edit => {
                self.start(BindPat);
                self.bump();
                self.lower_name("variable");
                self.finish();
            }
            LIdent if self.nth(1) != Dot => self.leaf(BindPat),
            LIdent | UIdent => {
                self.start(PathPat);
                let last = {
                    self.path();
                    self.pos - 1
                };
                if self.sig[last].kind == LIdent {
                    self.error("a pattern can't use a field; name a variant or constant here");
                }
                if self.here(LParen) {
                    self.start(PatArgs);
                    self.group(RParen, Comma, |p| p.pattern_arg());
                    self.finish();
                }
                self.finish();
            }
            LParen => {
                self.start(TuplePat);
                self.group(RParen, Comma, |p| p.pattern_arg());
                self.finish();
            }
            LBracket => {
                self.start(SlicePat);
                self.group(RBracket, Comma, |p| p.pattern_arg());
                self.finish();
            }
            _ => self.error("expected a pattern"),
        }
    }

    fn pattern_arg(&mut self) {
        if self.at(Kind::DotDot) {
            self.start(Kind::RestPat);
            self.bump();
            if self.at(Kind::LIdent) {
                self.leaf(Kind::Name);
            }
            return self.finish();
        }
        self.start(Kind::PatArg);
        if self.at(Kind::LIdent) && self.nth(1) == Kind::Colon {
            self.leaf(Kind::Label);
            self.bump();
        }
        self.pattern();
        self.finish();
    }

    fn literal(&mut self) {
        use Kind::*;
        if self.eat(Minus) && !matches!(self.cur(), Int | Float) {
            return self.error("expected a number after `-`");
        }
        match self.cur() {
            Int | Float | Char | Byte | True | False | Null | ByteStr | RawStr => self.bump(),
            StrStart => {
                let first = self.pos;
                self.string();
                if self.sig[first..self.pos].iter().any(|s| s.kind == InterpOpen) {
                    self.error("a string pattern can't contain `{ }` values");
                }
            }
            _ => self.error("expected a literal"),
        }
    }
}

fn symbol(k: Kind) -> &'static str {
    match k {
        Kind::RParen => ")",
        Kind::RBracket => "]",
        Kind::RBrace => "}",
        Kind::Comma => ",",
        Kind::Pipe => "|",
        _ => "?",
    }
}
