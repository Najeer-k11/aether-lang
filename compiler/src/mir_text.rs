//! Prints control-flow graphs with everything that is in them, for looking
//! at them and for comparing compilers.

use std::fmt::Write;
use std::rc::Rc;

use crate::ast::Span;
use crate::exhaust::Pat;
use crate::facts::{Callee, Global, Key, Pointer, Proj, TypeArgs};
use crate::mir::*;
use crate::ownership::Code;
use crate::program::Program;
use crate::types::*;

pub fn dump(p: &Program, code: &Code) -> String {
    let mut t = Text { p, out: String::new() };
    let mut fns: Vec<_> = code.fns.iter().collect();
    fns.sort_by_key(|(f, _)| **f);
    for (f, body) in fns {
        let _ = writeln!(t.out, "fn {} {}", f.0, p.func(*f).sig.name);
        t.body(body, 1);
    }
    let mut consts: Vec<_> = code.consts.iter().collect();
    consts.sort_by_key(|(c, _)| **c);
    for (c, body) in consts.into_iter().filter(|(_, b)| !b.blocks.is_empty()) {
        let _ = writeln!(t.out, "const {}", c.0);
        t.body(body, 1);
    }
    let mut fields: Vec<_> = code.fields.iter().collect();
    fields.sort_by_key(|(f, _)| **f);
    for ((id, i), body) in fields.into_iter().filter(|(_, b)| !b.blocks.is_empty()) {
        let _ = writeln!(t.out, "field {}.{i}", id.0);
        t.body(body, 1);
    }
    let mut params: Vec<_> = code.params.iter().collect();
    params.sort_by_key(|(f, _)| **f);
    for ((id, i), body) in params.into_iter().filter(|(_, b)| !b.blocks.is_empty()) {
        let _ = writeln!(t.out, "param {}.{i}", id.0);
        t.body(body, 1);
    }
    t.out
}

fn place(p: &Place) -> String {
    let mut s = format!("_{}", p.local);
    for step in &p.proj {
        s += &proj(step);
    }
    s
}

fn proj(step: &Proj) -> String {
    match step {
        Proj::Field(i) => format!(".{i}"),
        Proj::Len => ".len".into(),
        Proj::Variant(v, i) => format!(".{v}#{i}"),
        Proj::Member(i) => format!(".error{i}"),
        Proj::Index(Key::Const(k)) => format!("[{k}]"),
        Proj::Index(Key::Var(v)) => format!("[_{v}]"),
        Proj::Index(Key::At(l)) => format!("[_{l}?]"),
        Proj::Index(Key::Back(n)) => format!("[-{n}]"),
        Proj::Index(Key::Rest(a, b)) => format!("[{a}..-{b}]"),
        Proj::Deref(Pointer::Own) => ".own".into(),
        Proj::Deref(Pointer::View) => ".view".into(),
        Proj::Deref(Pointer::Raw) => ".raw".into(),
        Proj::Deref(Pointer::Static) => ".static".into(),
    }
}

fn origin(o: &Origin) -> String {
    match o {
        Origin::Loan(n) => format!("loan {n}"),
        Origin::Storage(n) => format!("storage {n}"),
        Origin::Content(n) => format!("content {n}"),
        Origin::Region(n) => format!("region {n}"),
        Origin::Ambient => "ambient".into(),
        Origin::Heap => "heap".into(),
    }
}

fn summary(s: &Summary) -> String {
    let from: Vec<String> = s.from.iter().map(origin).collect();
    let flows: Vec<String> = s.flows.iter().map(|(o, to)| format!("{} to {to}", origin(o))).collect();
    format!("{}[{}; {}; {}]", if s.view { "view " } else { "" }, s.params, from.join(", "), flows.join(", "))
}

fn pattern(p: &Pat) -> String {
    let list = |ps: &[Pat], between: &str| ps.iter().map(pattern).collect::<Vec<_>>().join(between);
    match p {
        Pat::Wild => "_".into(),
        Pat::Case(i, ps) => format!("#{i}({})", list(ps, ", ")),
        Pat::Range(a, b) => format!("{a}..={b}"),
        Pat::Exact(s) => format!("{s:?}"),
        Pat::Slice(a, None) => format!("[{}]", list(a, ", ")),
        Pat::Slice(a, Some(b)) => format!("[{} .. {}]", list(a, ", "), list(b, ", ")),
        Pat::Or(ps) => format!("({})", list(ps, " | ")),
    }
}

struct Text<'a> {
    p: &'a Program,
    out: String,
}

impl Text<'_> {
    fn ty(&self, t: Ty) -> String {
        self.p.show(t)
    }

    fn body(&mut self, b: &Body, depth: usize) {
        let pad = "  ".repeat(depth);
        let word = |yes: bool, text: &'static str| if yes { text } else { "" };
        let _ = writeln!(self.out, "{pad}{} params{}{}", b.params, word(b.closure, " closure"), word(b.subscript, " subscript"));
        for (i, l) in b.locals.iter().enumerate() {
            let kind = match l.kind {
                LocalKind::Var => "var".to_string(),
                LocalKind::Temp => "temp".to_string(),
                LocalKind::Borrowed(n) => format!("borrowed {n}"),
                LocalKind::Moved(n) => format!("moved {n}"),
                LocalKind::Tasks => "tasks".to_string(),
            };
            let view = match l.view {
                None => "",
                Some(View::Shared) => " view",
                Some(View::Edit) => " edit",
            };
            let (name, ty) = (l.name.as_deref().unwrap_or(""), self.ty(l.ty));
            let marks = format!("{view}{}{}{}", word(l.mutable, " mutable"), word(l.out, " out"), word(l.writes, " writes"));
            let _ = writeln!(self.out, "{pad}_{i} {name}: {ty} {kind}{marks} @{}..{}", l.span.start, l.span.end);
        }
        for (i, l) in b.loans.iter().enumerate() {
            let marks = format!("{}{}", word(l.edit, " edit"), word(l.region, " region"));
            let _ = writeln!(self.out, "{pad}loan {i}: {}{marks} @{}..{}", place(&l.place), l.span.start, l.span.end);
        }
        let mut names: Vec<String> = b.names.iter().map(|(p, text)| format!("{pad}{} is `{text}`\n", place(p))).collect();
        names.sort();
        self.out += &names.concat();
        for p in &b.parallel {
            let index: Vec<String> = p.index.iter().map(|l| format!("_{l}")).collect();
            let _ = writeln!(self.out, "{pad}parallel {}..{} _{} [{}]", p.blocks.start, p.blocks.end, p.first_inner, index.join(", "));
        }
        for (i, block) in b.blocks.iter().enumerate() {
            let next: Vec<String> = block.next.iter().map(|n| format!(" b{n}")).collect();
            let test = block.test.as_ref().map(|t| format!(" if {}", self.test(t))).unwrap_or_default();
            let _ = writeln!(self.out, "{pad}b{i} ->{}{}{test}", next.concat(), word(block.returns, " return"));
            for s in &block.stmts {
                self.stmt(s, depth + 1);
            }
        }
    }

    fn stmt(&mut self, s: &Stmt, depth: usize) {
        let pad = "  ".repeat(depth);
        let locals = |ls: &[Local]| ls.iter().map(|l| format!("_{l}")).collect::<Vec<_>>().join(", ");
        let text = match &s.kind {
            StmtKind::Assign(to, rv) => format!("{} = {}", place(to), self.value(rv)),
            StmtKind::Read(p) => format!("read {}", place(p)),
            StmtKind::Flow { from, origins, to } => {
                let origins: Vec<String> = origins.iter().map(origin).collect();
                format!("flow [{}] [{}] to _{to}", locals(from), origins.join(", "))
            }
            StmtKind::MustOwn(l, message) => format!("must own _{l}: {message}"),
            StmtKind::Send(l) => format!("send _{l}"),
            StmtKind::Dead(l) => format!("dead _{l}"),
            StmtKind::RegionEnd(r) => format!("end region {r}"),
            StmtKind::Run(r) => format!("run {}", self.run(r)),
        };
        let Span { start, end } = s.span;
        let _ = writeln!(self.out, "{pad}{text} @{start}..{end}");
        if let StmtKind::Assign(_, Rvalue::Make { op: Op::Closure(code), .. }) = &s.kind {
            self.closure(code, depth + 1);
        }
    }

    fn closure(&mut self, c: &Rc<ClosureCode>, depth: usize) {
        let pad = "  ".repeat(depth);
        let _ = writeln!(self.out, "{pad}gives {}{}", self.ty(c.result), if c.spawn { " as a task" } else { "" });
        for c in &c.captures {
            let how = match &c.how {
                CaptureHow::Share => "share".to_string(),
                CaptureHow::Copy => "copy".to_string(),
                CaptureHow::Take(parts) => {
                    let parts: Vec<String> = parts.iter().map(|p| format!("self{}", p.iter().map(proj).collect::<String>())).collect();
                    format!("take {}", parts.join(", "))
                }
            };
            let _ = writeln!(self.out, "{pad}uses _{} as _{}: {how}", c.outer, c.inner);
        }
        self.body(&c.body, depth);
    }

    fn value(&self, rv: &Rvalue) -> String {
        match rv {
            Rvalue::Make { from, region, op } => {
                let from: Vec<String> = (from.iter())
                    .map(|o| match o {
                        Operand::Const => "const".to_string(),
                        Operand::Copy(p) => place(p),
                        Operand::Move(p) => format!("move {}", place(p)),
                    })
                    .collect();
                let region = region.map(|r| format!(" at {}", origin(&r))).unwrap_or_default();
                format!("{} ({}){region}", self.op(op), from.join(", "))
            }
            Rvalue::Borrow { place: p, edit, loan, how } => {
                let loan = loan.map(|l| format!(" loan {l}")).unwrap_or_default();
                let how = match how {
                    How::Plain(t) => self.ty(*t),
                    How::OptField(step) => format!("?{}", proj(step)),
                    How::Next => "next".into(),
                    How::Skip => "skip".into(),
                };
                format!("{} {}{loan} {how}", if *edit { "edit" } else { "view" }, place(p))
            }
            Rvalue::Call { args, summary: s, region, copies, info } => {
                let args: Vec<String> = (args.iter())
                    .map(|a| {
                        let loan = a.loan.map(|l| format!(" loan {l}")).unwrap_or_default();
                        let target = a.target.map(|l| format!(" changes _{l}")).unwrap_or_default();
                        format!("_{}{loan}{target}", a.local)
                    })
                    .collect();
                let copies = if *copies { " copies" } else { "" };
                format!("call {} ({}) {} at {}{copies}", self.info(info), args.join(", "), summary(s), origin(region))
            }
        }
    }

    fn types(&self, ts: &TypeArgs) -> String {
        let ts: Vec<String> = ts.iter().map(|(p, t)| format!("{} = {}", p.0, self.ty(*t))).collect();
        format!("[{}]", ts.join(", "))
    }

    fn info(&self, i: &CallInfo) -> String {
        let callee = match i.callee {
            Callee::Fn(f) => format!("{} {}", f.0, self.p.func(f).sig.name),
            Callee::Value => "value".into(),
            Callee::Construct => "construct".into(),
            Callee::Convert => "convert".into(),
        };
        let params: Vec<String> = i.params.iter().map(|t| self.ty(*t)).collect();
        let optional = if i.optional { "?" } else { "" };
        format!("{callee}{optional}{}({}): {}", self.types(&i.types), params.join(", "), self.ty(i.result))
    }

    fn op(&self, op: &Op) -> String {
        let some = |p: &Option<Place>| p.as_ref().map(place).unwrap_or_default();
        match op {
            Op::Skip => "skip".into(),
            Op::Use { from, to } => format!("use {} as {}", self.ty(*from), self.ty(*to)),
            Op::Lit(l) => match l {
                Lit::Unit => "()".into(),
                Lit::Int(n) => n.to_string(),
                Lit::Neg(n) => format!("-{n}"),
                Lit::Float(f) => format!("float {f:?}"),
                Lit::Bool(b) => b.to_string(),
                Lit::Char(c) => format!("{c:?}"),
                Lit::Str(s) => format!("{s:?}"),
                Lit::Bytes(b) => format!("bytes {b:?}"),
                Lit::Null => "null".into(),
            },
            Op::Copy(t) => format!("copy {}", self.ty(*t)),
            Op::Alloc => "alloc".into(),
            Op::Format(pieces) => {
                let pieces: Vec<String> = (pieces.iter())
                    .map(|p| match p {
                        Piece::Text(t) => format!("{t:?}"),
                        Piece::Value(t, format) => format!("{}:{format:?}", self.ty(*t)),
                    })
                    .collect();
                format!("format [{}]", pieces.join(", "))
            }
            Op::Binary { op, left, right, ty } => {
                format!("binary {} {} {}: {}", self.ty(*left), op.symbol(), self.ty(*right), self.ty(*ty))
            }
            Op::Unary { op, place: p, ty } => format!("{op:?} {}: {}", place(p), self.ty(*ty)),
            Op::Compound { op, right, types } => {
                format!("change {} {}= {} {}", self.ty(types.0), op.symbol(), place(right), self.ty(types.1))
            }
            Op::Range { start, end, inclusive } => {
                format!("range {}..{}{}", some(start), if *inclusive { "=" } else { "<" }, some(end))
            }
            Op::Payload { option } => format!("payload{}", if *option { "?" } else { "" }),
            Op::Pack { pack, parts, count } => {
                let pack = match pack {
                    Pack::Tuple => "tuple".to_string(),
                    Pack::List => "list".to_string(),
                    Pack::Record(t) => format!("record {}", t.0),
                    Pack::Variant(t, v) => format!("variant {}.{v}", t.0),
                };
                let parts: Vec<String> = (parts.iter())
                    .map(|(i, a, b)| {
                        format!("{}: {} as {}", i.map_or("..".into(), |i| i.to_string()), self.ty(*a), self.ty(*b))
                    })
                    .collect();
                format!("{pack} [{}] of {count}", parts.join(", "))
            }
            Op::Repeat(t) => format!("repeat {}", self.ty(*t)),
            Op::Convert { from, to } => format!("convert {} to {}", self.ty(*from), self.ty(*to)),
            Op::OptField(step) => format!("part ?{}", proj(step)),
            Op::Duration(p, n) => format!("duration {} {n}", place(p)),
            Op::Global(g) => match g {
                Global::Const(c, ts) => format!("const {}{}", c.0, self.types(ts)),
                Global::Param(p) => format!("parameter {}", p.0),
                Global::Variant(v) => format!("case {v}"),
                Global::Fn(f, ts) => format!("function {} {}{}", f.0, self.p.func(*f).sig.name, self.types(ts)),
                Global::Limit { max } => if *max { "MAX" } else { "MIN" }.into(),
                Global::AbilityConst(a, name, t) => format!("const {}.{name} of {}", a.0, self.ty(*t)),
            },
            Op::Closure(_) => "closure".into(),
            Op::Spawn { closure, tasks } => {
                format!("spawn _{closure}{}", tasks.map(|t| format!(" in _{t}")).unwrap_or_default())
            }
            Op::Default(f, i) => format!("default {}.{i}", f.0),
            Op::Next(g) => format!("next _{g}"),
        }
    }

    fn run(&self, r: &Run) -> String {
        match r {
            Run::Set(l, b) => format!("set _{l} {b}"),
            Run::Load { to, from } => format!("load _{to} from {}", place(from)),
            Run::Subscript { to, base, args, info } => {
                let args: Vec<String> = args.iter().map(place).collect();
                format!("subscript _{to} of {}[{}] {}", place(base), args.join(", "), self.info(info))
            }
            Run::Count { state, range, ty } => format!("count _{state} through {}: {}", place(range), self.ty(*ty)),
            Run::Start { index } => format!("start _{index}"),
            Run::Fail { value, from, to } => format!("fail _{value}: {} as {}", self.ty(*from), self.ty(*to)),
            Run::EnterRegion { id, object } => {
                format!("region {id}{}", object.map(|o| format!(" in _{o}")).unwrap_or_default())
            }
            Run::Yield(p) => format!("yield {}", p.as_ref().map(place).unwrap_or_default()),
            Run::Cancel(t) => format!("cancel _{t}"),
        }
    }

    fn test(&self, t: &Test) -> String {
        match t {
            Test::Bool(p) => place(p),
            Test::Match { place: p, pat, ty } => format!("{} is {}: {}", place(p), pattern(pat), self.ty(*ty)),
            Test::Failed { value, option } => format!("_{value} {}", if *option { "is None" } else { "failed" }),
            Test::Number { state, item } => format!("number _{item} from _{state}"),
            Test::Element { sequence, index } => format!("element _{index} of {}", place(sequence)),
            Test::Has(l) => format!("has _{l}"),
            Test::Choice { place: p, pats, ty } => {
                let pats: Vec<String> = pats.iter().map(pattern).collect();
                format!("{} is one of {}: {}", place(p), pats.join(" | "), self.ty(*ty))
            }
            Test::Unsupported(what, span) => format!("unsupported {what} @{}..{}", span.start, span.end),
        }
    }
}
