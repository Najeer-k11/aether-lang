//! Turns source text into tokens. Never fails: bad input becomes tokens plus
//! diagnostics, and the tokens always cover the whole source.

use crate::syntax::{Diagnostic, Kind, Token};

enum Mode {
    /// Inside string text. `start` is where the literal began.
    Str { multi: bool, start: usize },
    /// Inside `{ ... }` of a string. `depth` counts open brackets.
    Interp { multi: bool, depth: u32 },
}

pub fn lex(src: &str) -> (Vec<Token>, Vec<Diagnostic>) {
    assert!(src.len() < u32::MAX as usize, "source files are limited to 4 GiB");
    let mut lexer = Lexer { src, pos: 0, tokens: Vec::new(), errors: Vec::new(), modes: Vec::new() };
    lexer.run();
    (lexer.tokens, lexer.errors)
}

struct Lexer<'s> {
    src: &'s str,
    pos: usize,
    tokens: Vec<Token>,
    errors: Vec<Diagnostic>,
    modes: Vec<Mode>,
}

fn ident_start(c: char) -> bool {
    c == '_' || c.is_alphabetic()
}

fn ident_continue(c: char) -> bool {
    c == '_' || c.is_alphanumeric()
}

const SUFFIXES: [&str; 14] = [
    "u8", "u16", "u32", "u64", "u128", "usize", "i8", "i16", "i32", "i64", "i128", "isize", "f32", "f64",
];

/// Longest first, so the first match wins.
#[rustfmt::skip]
const PUNCTUATION: [(&str, Kind); 48] = [
    ("..<", Kind::DotDotLt), ("..=", Kind::DotDotEq), ("<<=", Kind::ShlEq), (">>=", Kind::ShrEq),
    ("..", Kind::DotDot), ("?.", Kind::QuestionDot), ("->", Kind::Arrow), ("=>", Kind::FatArrow),
    ("|>", Kind::PipeGt), ("==", Kind::EqEq), ("!=", Kind::BangEq), ("<=", Kind::LtEq), (">=", Kind::GtEq),
    ("<<", Kind::Shl), (">>", Kind::Shr), ("+=", Kind::PlusEq), ("-=", Kind::MinusEq), ("*=", Kind::StarEq),
    ("/=", Kind::SlashEq), ("%=", Kind::PercentEq), ("&=", Kind::AmpEq), ("|=", Kind::PipeEq), ("^=", Kind::CaretEq),
    ("(", Kind::LParen), (")", Kind::RParen), ("[", Kind::LBracket), ("]", Kind::RBracket),
    ("{", Kind::LBrace), ("}", Kind::RBrace), (",", Kind::Comma), (";", Kind::Semi), (":", Kind::Colon),
    ("@", Kind::At), (".", Kind::Dot), ("?", Kind::Question), ("!", Kind::Bang), ("=", Kind::Eq),
    ("<", Kind::Lt), (">", Kind::Gt), ("+", Kind::Plus), ("-", Kind::Minus), ("*", Kind::Star),
    ("/", Kind::Slash), ("%", Kind::Percent), ("&", Kind::Amp), ("|", Kind::Pipe), ("^", Kind::Caret),
    ("~", Kind::Tilde),
];

impl<'s> Lexer<'s> {
    fn rest(&self) -> &'s str {
        &self.src[self.pos..]
    }

    fn peek(&self) -> Option<char> {
        self.rest().chars().next()
    }

    fn at_newline(&self) -> bool {
        self.rest().starts_with('\n') || self.rest().starts_with("\r\n")
    }

    fn eat_while(&mut self, f: impl Fn(char) -> bool) {
        let rest = self.rest();
        self.pos += rest.find(|c| !f(c)).unwrap_or(rest.len());
    }

    fn emit(&mut self, kind: Kind, start: usize) {
        if self.pos > start {
            self.tokens.push(Token { kind, start: start as u32, end: self.pos as u32 });
        }
    }

    fn error(&mut self, start: usize, end: usize, message: impl Into<String>, help: Option<&str>) {
        self.errors.push(Diagnostic {
            start: start as u32,
            end: end as u32,
            message: message.into(),
            help: help.map(str::to_string),
            notes: Vec::new(),
        });
    }

    fn run(&mut self) {
        while self.pos < self.src.len() {
            match self.modes.last() {
                Some(&Mode::Str { multi, start }) => self.string_part(multi, start),
                _ => self.token(),
            }
        }
        if let Some(Mode::Str { start, .. }) = self.modes.first() {
            let start = *start;
            self.error(start, start + 1, "this string is never closed", None);
        }
    }

    fn token(&mut self) {
        let start = self.pos;
        let rest = self.rest();
        let c = self.peek().unwrap();

        if self.at_newline() {
            self.pos += if c == '\r' { 2 } else { 1 };
            self.emit(Kind::Newline, start);
            self.close_single_line_strings();
        } else if c.is_whitespace() {
            self.eat_while(|c| c.is_whitespace() && c != '\n' && c != '\r');
            if self.pos == start {
                self.pos += 1; // a lone '\r'
            }
            self.emit(Kind::Whitespace, start);
        } else if rest.starts_with("//") {
            let doc = rest.starts_with("///") && !rest.starts_with("////");
            self.pos += rest.find('\n').unwrap_or(rest.len());
            if self.src[start..self.pos].ends_with('\r') {
                self.pos -= 1;
            }
            self.emit(if doc { Kind::DocComment } else { Kind::LineComment }, start);
        } else if rest.starts_with("/*") {
            self.block_comment(start);
        } else if c.is_ascii_digit() {
            self.number(start);
        } else if c == '"' && self.closes_outer_string() {
            // `"{a"`: the `}` is missing. End the string here.
            self.modes.pop();
            if let Some(&Mode::Str { start, .. }) = self.modes.last() {
                self.unclosed_interpolation(start);
            }
        } else if c == '"' {
            let multi = rest.starts_with("\"\"\"");
            self.pos += if multi { 3 } else { 1 };
            self.emit(Kind::StrStart, start);
            self.modes.push(Mode::Str { multi, start });
        } else if c == '\'' {
            self.character(start, 1, Kind::Char);
        } else if rest.starts_with("b'") {
            self.character(start, 2, Kind::Byte);
        } else if rest.starts_with("b\"") {
            self.byte_string(start);
        } else if rest.starts_with("r\"") || rest.starts_with("r#") {
            self.raw_string(start);
        } else if ident_start(c) {
            self.eat_while(ident_continue);
            let text = &self.src[start..self.pos];
            let kind = if text == "_" {
                Kind::Underscore
            } else if let Some(k) = Kind::keyword(text) {
                k
            } else if text.trim_start_matches('_').starts_with(char::is_uppercase) {
                Kind::UIdent
            } else {
                Kind::LIdent
            };
            self.emit(kind, start);
        } else {
            self.punctuation(start, c);
        }
    }

    /// A newline inside `{ }` of a one-line string means the string was never
    /// closed. Stop there, so the damage stays on one line.
    fn close_single_line_strings(&mut self) {
        while let Some(Mode::Interp { multi: false, .. }) = self.modes.last() {
            self.modes.pop();
            if let Some(Mode::Str { start, .. }) = self.modes.pop() {
                self.unclosed_interpolation(start);
            }
        }
    }

    fn unclosed_interpolation(&mut self, string_start: usize) {
        self.error(
            string_start,
            string_start + 1,
            "this string has a `{` that isn't closed on the same line",
            Some("write `{{` for a literal brace, or use a `\"\"\"` string for several lines"),
        );
    }

    /// Inside `{ }` of a one-line string, the last quote on the line can't
    /// open a nested string, so it must close the outer one.
    fn closes_outer_string(&self) -> bool {
        matches!(self.modes.last(), Some(Mode::Interp { multi: false, .. }))
            && !matches!(self.rest()[1..].find(['"', '\n']).map(|i| self.rest().as_bytes()[i + 1]), Some(b'"'))
    }

    fn punctuation(&mut self, start: usize, c: char) {
        let rest = self.rest();
        // Habits from other languages: report them, then carry on as if the
        // right operator had been written.
        for (text, instead, kind) in [("&&", "and", Kind::And), ("||", "or", Kind::Or), ("::", ".", Kind::Dot)] {
            if rest.starts_with(text) {
                self.pos += 2;
                self.error(start, self.pos, format!("`{text}` isn't an operator"), Some(&format!("use `{instead}`")));
                self.emit(kind, start);
                return;
            }
        }
        let Some(&(text, kind)) = PUNCTUATION.iter().find(|(text, _)| rest.starts_with(text)) else {
            self.pos += c.len_utf8();
            self.error(start, self.pos, format!("unexpected character {c:?}"), None);
            self.emit(Kind::Unknown, start);
            return;
        };

        if let Some(Mode::Interp { depth, .. }) = self.modes.last_mut() {
            match kind {
                Kind::LParen | Kind::LBracket | Kind::LBrace => *depth += 1,
                Kind::RBrace if *depth == 0 => {
                    self.modes.pop();
                    self.pos += 1;
                    self.emit(Kind::InterpClose, start);
                    return;
                }
                Kind::Colon if *depth == 0 => {
                    self.eat_while(|c| !matches!(c, '}' | '"' | '\n' | '\r'));
                    self.emit(Kind::FmtSpec, start);
                    return;
                }
                Kind::RParen | Kind::RBracket | Kind::RBrace => *depth = depth.saturating_sub(1),
                _ => {}
            }
        }
        self.pos += text.len();
        self.emit(kind, start);
    }

    fn block_comment(&mut self, start: usize) {
        let mut depth = 0;
        while self.pos < self.src.len() {
            let rest = self.rest();
            if rest.starts_with("/*") {
                depth += 1;
                self.pos += 2;
            } else if rest.starts_with("*/") {
                depth -= 1;
                self.pos += 2;
                if depth == 0 {
                    break;
                }
            } else {
                self.pos += self.peek().unwrap().len_utf8();
            }
        }
        if depth > 0 {
            self.error(start, start + 2, "this comment is never closed", Some("comments nest: each `/*` needs its own `*/`"));
        }
        self.emit(Kind::BlockComment, start);
    }

    fn number(&mut self, start: usize) {
        // In `pair.0.1` the digits are field numbers, not the float 0.1.
        if self.tokens.last().is_some_and(|t| matches!(t.kind, Kind::Dot | Kind::QuestionDot)) {
            self.eat_while(|c| c.is_ascii_digit());
            return self.emit(Kind::Int, start);
        }

        let rest = self.rest();
        let radix = match rest.as_bytes().get(1) {
            Some(b'x') if rest.starts_with('0') => 16,
            Some(b'o') if rest.starts_with('0') => 8,
            Some(b'b') if rest.starts_with('0') => 2,
            _ => 10,
        };
        let mut kind = Kind::Int;
        if radix != 10 {
            self.pos += 2;
            let digits = self.pos;
            // Take all digits, then check them, so that `0b12` is one bad token.
            self.eat_while(|c| c == '_' || c.is_digit(radix.max(10)));
            let text = &self.src[digits..self.pos];
            if !text.contains(|c: char| c != '_') {
                self.error(start, self.pos, "this number has no digits", None);
            } else if let Some(bad) = text.chars().find(|c| *c != '_' && !c.is_digit(radix)) {
                self.error(start, self.pos, format!("`{bad}` isn't a digit in base {radix}"), None);
            }
        } else {
            let digit = |c: char| c == '_' || c.is_ascii_digit();
            self.eat_while(digit);
            let mut next = self.rest().chars();
            if next.next() == Some('.') && next.next().is_some_and(|c| c.is_ascii_digit()) {
                self.pos += 1;
                self.eat_while(digit);
                kind = Kind::Float;
            }
            let rest = self.rest();
            if rest.starts_with(['e', 'E']) {
                let after = rest[1..].strip_prefix(['+', '-']).unwrap_or(&rest[1..]);
                if after.starts_with(|c: char| c.is_ascii_digit()) {
                    self.pos += rest.len() - after.len();
                    self.eat_while(digit);
                    kind = Kind::Float;
                }
            }
        }

        let suffix_start = self.pos;
        if self.peek().is_some_and(ident_start) {
            self.eat_while(ident_continue);
            let suffix = &self.src[suffix_start..self.pos];
            if !SUFFIXES.contains(&suffix) {
                self.error(suffix_start, self.pos, format!("`{suffix}` isn't a number suffix"), Some("suffixes are type names, as in `0u32`"));
            } else if suffix.starts_with('f') {
                kind = Kind::Float;
            } else if kind == Kind::Float {
                self.error(suffix_start, self.pos, format!("a fractional number can't have the integer type `{suffix}`"), None);
            }
        }
        self.emit(kind, start);
    }

    /// Consumes a `\` escape. Returns false at the end of the line or file.
    fn escape(&mut self) -> bool {
        let start = self.pos;
        self.pos += 1;
        if self.at_newline() {
            return false;
        }
        let Some(c) = self.peek() else { return false };
        self.pos += c.len_utf8();
        let ok = match c {
            'n' | 'r' | 't' | '0' | '\\' | '"' | '\'' => true,
            'x' => {
                let digits = self.rest().bytes().take(2).take_while(u8::is_ascii_hexdigit).count();
                self.pos += digits;
                digits == 2
            }
            'u' if self.rest().starts_with('{') => {
                self.pos += 1;
                let digits = self.pos;
                self.eat_while(|c| c.is_ascii_hexdigit());
                let value = u32::from_str_radix(&self.src[digits..self.pos], 16).ok();
                let closed = self.rest().starts_with('}');
                self.pos += closed as usize;
                closed && value.and_then(char::from_u32).is_some()
            }
            _ => false,
        };
        if !ok {
            let text = self.src[start..self.pos].to_string();
            self.error(
                start,
                self.pos,
                format!("`{text}` isn't a valid escape"),
                Some(r#"escapes are \n \r \t \0 \\ \" \' \x41 and \u{1F600}"#),
            );
        }
        true
    }

    fn character(&mut self, start: usize, prefix: usize, kind: Kind) {
        self.pos += prefix;
        let content = self.pos;
        if self.rest().starts_with('\\') {
            self.escape();
        } else if let Some(c) = self.peek()
            && !self.at_newline()
            && c != '\''
        {
            self.pos += c.len_utf8();
        }
        let content_end = self.pos;
        if self.rest().starts_with('\'') {
            self.pos += 1;
            let text = &self.src[content..content_end];
            if text.is_empty() {
                self.error(start, self.pos, "empty character literal", None);
            } else if kind == Kind::Byte && !text.is_ascii() {
                self.error(start, self.pos, "a byte literal must be ASCII", None);
            }
        } else {
            // 'several' on one line: take all of it as one bad token.
            let line = self.rest().split('\n').next().unwrap();
            let help = Some("a character literal holds one character; strings use double quotes");
            if let Some(close) = line.find('\'') {
                self.pos += close + 1;
            }
            self.error(start, self.pos, "malformed character literal", help);
        }
        self.emit(kind, start);
    }

    fn byte_string(&mut self, start: usize) {
        self.pos += 2;
        loop {
            match self.peek() {
                Some('"') => {
                    self.pos += 1;
                    break;
                }
                Some('\\') => {
                    self.escape();
                }
                Some(c) if !self.at_newline() => {
                    if !c.is_ascii() {
                        self.error(self.pos, self.pos + c.len_utf8(), "a byte string must be ASCII", Some("use `\\x` escapes"));
                    }
                    self.pos += c.len_utf8();
                }
                _ => {
                    self.error(start, start + 2, "this byte string is never closed", None);
                    break;
                }
            }
        }
        self.emit(Kind::ByteStr, start);
    }

    fn raw_string(&mut self, start: usize) {
        self.pos += 1;
        self.eat_while(|c| c == '#');
        let hashes = self.pos - start - 1;
        if !self.rest().starts_with('"') {
            self.error(start, self.pos, "expected `\"` after `r#`", None);
            return self.emit(Kind::Unknown, start);
        }
        self.pos += 1;
        let close = format!("\"{}", "#".repeat(hashes));
        match self.rest().find(&close) {
            Some(offset) => self.pos += offset + close.len(),
            None => {
                self.error(start, self.pos, "this raw string is never closed", None);
                self.pos = self.src.len();
            }
        }
        self.emit(Kind::RawStr, start);
    }

    fn string_part(&mut self, multi: bool, literal_start: usize) {
        let start = self.pos;
        let close = if multi { "\"\"\"" } else { "\"" };
        while self.pos < self.src.len() {
            let rest = self.rest();
            if rest.starts_with(close) {
                self.emit(Kind::StrText, start);
                let end = self.pos;
                self.pos += close.len();
                self.emit(Kind::StrEnd, end);
                self.modes.pop();
                return;
            }
            if rest.starts_with("{{") || rest.starts_with("}}") {
                self.pos += 2;
            } else if rest.starts_with('{') {
                self.emit(Kind::StrText, start);
                let open = self.pos;
                self.pos += 1;
                self.emit(Kind::InterpOpen, open);
                self.modes.push(Mode::Interp { multi, depth: 0 });
                return;
            } else if rest.starts_with('}') {
                self.error(self.pos, self.pos + 1, "unmatched `}` in a string", Some("write `}}` for a literal brace"));
                self.pos += 1;
            } else if !multi && self.at_newline() {
                break;
            } else if rest.starts_with('\\') {
                self.escape();
            } else {
                self.pos += self.peek().unwrap().len_utf8();
            }
        }
        self.emit(Kind::StrText, start);
        if self.pos < self.src.len() {
            self.error(literal_start, literal_start + 1, "this string isn't closed on the same line", Some("use a `\"\"\"` string for several lines"));
            self.modes.pop();
        }
    }
}
