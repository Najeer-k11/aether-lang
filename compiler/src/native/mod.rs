//! Generates C code for a checked program.
//!
//! Every function is written out once for each set of types that it is used
//! with. The C compiler then turns the result, together with `runtime.h`,
//! into a program. What each construct means is defined by the interpreter:
//! both must print the same.
//!
//! How values look in C:
//! - A variable that is a view, or a parameter that is only borrowed, is a
//!   pointer. Small values without parts are passed as they are.
//! - A view inside another value, such as in the `String?` that `get` gives,
//!   is a copy of the bits that nobody cleans up. The checker makes sure that
//!   it is only read, and only while the original is there.
//! - A variable that needs cleaning up has a flag that says whether it holds
//!   a value.

mod body;
mod glue;
mod library;
mod steady;

use std::collections::{BTreeMap, HashMap, HashSet, VecDeque};
use std::fmt::Write;
use std::rc::Rc;

use crate::ast::{Convention, Span};
use crate::facts::TypeArgs;
use crate::infer::Infer;
use crate::mir::Body;
use crate::System;
use crate::ownership::Code;
use crate::program::*;
use crate::types::*;

pub const RUNTIME: &str = include_str!("../../std/runtime.h");

/// What the C compiler has to be told: signed numbers wrap around where the
/// generated code doesn't check, and memory may be seen as other types.
pub const FLAGS: &[&str] = &["-std=gnu2x", "-O3", "-fwrapv", "-fno-strict-aliasing", "-w"];

/// Something that can't be compiled yet, and where it is
pub struct Problem {
    pub module: ModId,
    pub span: Span,
    pub message: String,
}

/// The C code of a program, and the libraries that it needs
pub struct Compiled {
    pub code: String,
    pub libraries: Vec<String>,
}

impl Compiled {
    /// What the C compiler needs to know about the libraries
    pub fn links(&self) -> impl Iterator<Item = String> {
        self.links_on(System::this())
    }

    /// The same for a program that is for a certain system
    pub fn links_on(&self, system: System) -> impl Iterator<Item = String> {
        let windows = system == System::Windows;
        // On Windows, sockets are in a library of their own.
        let sockets = windows.then(|| "-lws2_32".to_string());
        // A program with a window gets no console.
        let window = (windows && self.libraries.iter().any(|l| l == "SDL3")).then(|| "-Wl,--subsystem,windows".to_string());
        self.libraries.iter().map(|l| format!("-l{l}")).chain(sockets).chain(window)
    }
}

/// Where the modules are, to say where a program stopped
pub struct Source<'a> {
    pub module: ModId,
    pub file: String,
    pub text: &'a str,
}

type Map = HashMap<ParamId, Ty>;

/// Functions that exist for each type that needs them
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
enum Glue {
    Drop,
    /// Drops the parts, but doesn't call the type's own `drop`
    Parts,
    Copy,
    Equal,
    Compare,
    Hash,
    Display,
    Debug,
    Default,
}

#[derive(Clone)]
struct Sig {
    params: Vec<(Convention, Ty)>,
    result: Ty,
}

/// A C function that can be called
#[derive(Clone)]
struct Func {
    name: String,
    sig: Sig,
    /// It also gets the position of the call.
    library: bool,
}

#[derive(Clone, PartialEq, Eq, Hash)]
enum Key {
    Fn(FnId, TypeArgs),
    /// A library function, whether its first argument belongs to the call,
    /// and whether its result is a view
    Library(FnId, TypeArgs, bool, bool),
    /// The method behind an `any`
    Dynamic(FnId, TypeArgs),
    Const(ConstId, TypeArgs),
    Field(TypeId, u32),
    Param(FnId, u32, TypeArgs),
    /// A function as a value
    Value(FnId, TypeArgs),
    Convert(Ty, Ty),
    Checked(Ty, Ty),
}

enum Job {
    Body { name: String, body: Rc<Body>, map: Rc<Map>, title: Rc<str>, module: ModId, sig: Sig, is_drop: bool },
    Closure(body::ClosureJob),
}

struct Dynamic {
    name: String,
    f: FnId,
    /// The types apart from that of `self`
    types: TypeArgs,
    param: ParamId,
    done: usize,
}

struct Gen<'a> {
    p: Program,
    fns: HashMap<FnId, Rc<Body>>,
    consts: HashMap<ConstId, Rc<Body>>,
    fields: HashMap<(TypeId, u32), Rc<Body>>,
    params: HashMap<(FnId, u32), Rc<Body>>,
    sources: &'a [Source<'a>],

    types: String,
    heads: String,
    code: String,
    names: HashMap<Ty, String>,
    glue: HashMap<(Glue, Ty), String>,
    funcs: HashMap<Key, Func>,
    jobs: VecDeque<Job>,
    /// Types that are used behind `any`
    anys: Vec<Ty>,
    any_done: usize,
    dynamics: Vec<Dynamic>,
    needs_drop: HashMap<Ty, bool>,
    tables: HashSet<&'static str>,
    wrapped: HashSet<String>,
    count: usize,
    /// Whether tasks can be stopped, so that every function on the way has
    /// to clean up and return
    stops: bool,
    /// Functions that may wait for something
    waits: HashSet<FnId>,

    module: ModId,
    span: Span,
    title: Rc<str>,
    problems: Vec<Problem>,
    seen: HashSet<(ModId, u32, String)>,
    /// From `extern "c" from "..."`, for the functions that are used
    libraries: Vec<String>,
}

/// The C code of a program, or what stands in the way
pub fn generate(p: Program, code: Code, sources: &[Source]) -> Result<Compiled, Vec<Problem>> {
    fn shared<K: std::hash::Hash + Eq>(m: HashMap<K, Body>) -> HashMap<K, Rc<Body>> {
        m.into_iter().map(|(k, b)| (k, Rc::new(b))).collect()
    }
    let mut g = Gen {
        p,
        fns: shared(code.fns),
        consts: shared(code.consts),
        fields: shared(code.fields),
        params: shared(code.params),
        sources,
        types: String::new(),
        heads: String::new(),
        code: String::new(),
        names: HashMap::new(),
        glue: HashMap::new(),
        funcs: HashMap::new(),
        jobs: VecDeque::new(),
        anys: Vec::new(),
        any_done: 0,
        dynamics: Vec::new(),
        needs_drop: HashMap::new(),
        tables: HashSet::new(),
        wrapped: HashSet::new(),
        count: 0,
        stops: false,
        waits: HashSet::new(),
        module: sources.first().map_or(ModId(0), |s| s.module),
        span: Span::default(),
        title: "main".into(),
        problems: Vec::new(),
        seen: HashSet::new(),
        libraries: Vec::new(),
    };
    g.find_waits();
    g.program();
    if !g.problems.is_empty() {
        return Err(g.problems);
    }
    let links: String = g.libraries.iter().map(|l| format!(" -l{l}")).collect();
    let note = if links.is_empty() { String::new() } else { format!("/* Needs{links} */\n") };
    let (more, code) = steady::second_versions(g.code);
    Ok(Compiled { code: format!("{note}{RUNTIME}\n{}\n{}{more}\n{code}", g.types, g.heads), libraries: g.libraries })
}

/// A string literal of C
fn literal(bytes: &[u8]) -> String {
    let mut out = String::from("\"");
    for b in bytes {
        match b {
            b'"' | b'\\' => {
                out.push('\\');
                out.push(*b as char);
            }
            b'?' => out.push_str("\\?"),
            32..=126 => out.push(*b as char),
            // Always three digits, so that it can't run into what follows
            _ => {
                let _ = write!(out, "\\{b:03o}");
            }
        }
    }
    out.push('"');
    out
}

fn wide(n: i128) -> String {
    match n {
        i128::MIN => "(-(i128)1 << 126) * 2".into(),
        _ if i64::try_from(n).is_ok_and(|n| n > i64::MIN) => format!("{n}ll"),
        _ if n < 0 => format!("(-(i128){})", wide(-n)),
        _ if n <= u64::MAX as i128 => format!("{n}ull"),
        _ => format!("(((i128){}ull << 64) | {}ull)", (n >> 64) as u64, n as u64),
    }
}

/// How C rounds the number of bits up
fn stored_bits(i: IntTy) -> u32 {
    if i.bits == 0 { 64 } else { (i.bits as u32).next_power_of_two().max(8) }
}

impl Gen<'_> {
    // ---- The program ------------------------------------------------------

    fn program(&mut self) {
        let found = (0..self.p.fns.len() as u32).map(FnId).find(|f| {
            let info = self.p.func(*f);
            &*info.sig.name == "main"
                && info.sig.owner == Owner::None
                && info.sig.params.is_empty()
                && !self.p.module(info.env.module).interface
        });
        let Some(f) = found else {
            self.problem("the program has no function `main`");
            return;
        };
        let main = self.function(f, &[].into());
        let mut start = format!("static void ae_program(void) {{\n    {} r = {}(0);\n", self.c(main.sig.result), main.name);
        if let TyKind::Fallible(_, e) = *self.kind(main.sig.result) {
            let debug = self.glue(Glue::Debug, e);
            let _ = write!(
                start,
                "    if (r.failed) {{\n        ae_vec text = {{0}};\n        ae_put(&text, \"error: \", 7);\n        \
                 {debug}(&r.u.error, &text);\n        ae_print_error(ae_text(&text));\n        ae_status = 1;\n    }}\n"
            );
        }
        start += "}\nint main(int argc, char** argv) { return ae_start(argc, argv, ae_program); }\n";
        loop {
            if let Some(job) = self.jobs.pop_front() {
                match job {
                    Job::Body { name, body, map, title, module, sig, is_drop } => {
                        self.body(name, body, map, title, module, sig, is_drop)
                    }
                    Job::Closure(c) => self.closure_body(c),
                }
            } else if !self.behind_any() {
                break;
            }
            if self.count > 200_000 {
                self.problem("this program needs too many copies of its generic functions");
                break;
            }
        }
        self.any_tables();
        self.code += &start;
    }

    /// Functions for the types that turned up behind `any` since the last
    /// time. Returns whether there were any.
    fn behind_any(&mut self) -> bool {
        let mut more = false;
        while self.any_done < self.anys.len() {
            let t = self.anys[self.any_done];
            self.any_done += 1;
            more = true;
            for g in [Glue::Drop, Glue::Copy, Glue::Display, Glue::Debug] {
                if self.has_glue(g, t) {
                    self.glue(g, t);
                }
            }
        }
        for d in 0..self.dynamics.len() {
            while self.dynamics[d].done < self.anys.len() {
                let t = self.anys[self.dynamics[d].done];
                self.dynamics[d].done += 1;
                more = true;
                self.method_behind(d, t);
            }
        }
        more
    }

    /// The function that `any` calls for this type. It takes a pointer.
    fn method_behind(&mut self, d: usize, t: Ty) -> Option<String> {
        let (f, param) = (self.dynamics[d].f, self.dynamics[d].param);
        let Owner::Ability(a) = self.p.func(f).sig.owner else { return None };
        let params = self.p.ability(a).params.clone();
        let mut types: Vec<(ParamId, Ty)> = self.dynamics[d].types.to_vec();
        let args: Vec<Ty> = params.iter().filter_map(|p| types.iter().find(|(q, _)| q == p).map(|t| t.1)).collect();
        if !self.infer().implements(t, a, &args) {
            return None;
        }
        types.push((param, t));
        types.sort_unstable();
        let func = self.function(f, &types.into());
        let sig = &func.sig;
        if !func.library && sig.params.first().is_none_or(|(c, t)| *c != Convention::Read || !self.is_small(*t)) {
            return Some(func.name);
        }
        let name = format!("{}_by_pointer", func.name);
        if self.wrapped.insert(name.clone()) {
            let (result, c) = (self.c(sig.result), self.c(t));
            let first = if sig.params.first().is_some_and(|(c, t)| *c == Convention::Read && self.is_small(*t)) {
                format!("*({c}*)a0")
            } else {
                "a0".into()
            };
            let (mut head, mut args) = (String::from("ae_region* amb, void* a0"), format!("{}, {first}", self.ambient(&func, "amb")));
            for (i, (c, t)) in func.sig.params.iter().enumerate().skip(1) {
                let _ = write!(head, ", {} a{i}", self.param_type(*c, *t));
                let _ = write!(args, ", a{i}");
            }
            let _ = writeln!(self.heads, "static {result} {name}({head});");
            let _ = writeln!(self.code, "static {result} {name}({head}) {{ return {}({args}); }}", func.name);
        }
        Some(name)
    }

    fn any_tables(&mut self) {
        if self.anys.is_empty() {
            return;
        }
        let mut out = String::from("const ae_kind ae_kinds[] = {\n");
        for t in self.anys.clone() {
            let c = self.c(t);
            let mut names = Vec::new();
            for g in [Glue::Drop, Glue::Copy, Glue::Display, Glue::Debug] {
                names.push(match self.has_glue(g, t) {
                    true => format!("(void*){}", self.glue(g, t)),
                    false => "0".into(),
                });
            }
            let _ = writeln!(out, "    {{sizeof({c}), {}}},", names.join(", "));
        }
        out += "};\n";
        for d in 0..self.dynamics.len() {
            let mut names = Vec::new();
            for t in self.anys.clone() {
                names.push(self.method_behind(d, t).map_or("0".to_string(), |f| format!("(void*){f}")));
            }
            let _ = writeln!(out, "void* const {}_table[] = {{{}}};", self.dynamics[d].name, names.join(", "));
        }
        self.code += &out;
    }

    // ---- Helpers ----------------------------------------------------------

    fn problem(&mut self, message: impl Into<String>) {
        let message = message.into();
        if self.seen.insert((self.module, self.span.start, message.clone())) {
            self.problems.push(Problem { module: self.module, span: self.span, message });
        }
    }

    fn missing(&mut self, what: impl std::fmt::Display) {
        self.problem(format!("{what} isn't available in native code yet"));
    }

    fn fresh(&mut self, prefix: &str) -> String {
        self.count += 1;
        format!("{prefix}{}", self.count)
    }

    /// The current position as a C string
    fn at(&self) -> String {
        let place = self.sources.iter().find(|s| s.module == self.module).map(|s| {
            let start = (self.span.start as usize).min(s.text.len());
            let line = s.text[..start].matches('\n').count() + 1;
            let from = s.text[..start].rfind('\n').map_or(0, |i| i + 1);
            format!("{}:{line}:{}", s.file, s.text[from..start].chars().count() + 1)
        });
        let place = place.unwrap_or_else(|| self.p.module(self.module).path.to_string());
        literal(format!("{place} in `{}`", self.title).as_bytes())
    }

    fn infer(&mut self) -> Infer<'_> {
        let env = Env { module: ModId(0), params: Rc::new([]), self_ty: None, ability: None, block: None };
        Infer::new(&mut self.p, env)
    }

    fn kind(&self, t: Ty) -> &TyKind {
        self.p.types.kind(t)
    }

    fn std_args(&mut self, t: Ty, name: &str) -> Option<Rc<[Ty]>> {
        self.infer().is_std(t, name)
    }

    /// The name of a type of the library
    fn std_name(&self, t: Ty) -> Option<Rc<str>> {
        let TyKind::Adt(id, _) = self.kind(t) else { return None };
        let info = self.p.adt(*id);
        self.p.module(info.env.module).interface.then(|| info.name.clone())
    }

    fn subst(&mut self, t: Ty, map: &Map) -> Ty {
        let t = self.p.types.subst(t, map);
        self.infer().full(t)
    }

    fn is_generator(&self, t: Ty) -> bool {
        matches!(self.std_name(t).as_deref(), Some("Generator" | "Stream"))
    }

    fn is_unit(&self, t: Ty) -> bool {
        t == Ty::UNIT || t == Ty::NEVER || t == Ty::ERROR
    }

    fn const_int(&mut self, t: Ty) -> i128 {
        match *self.kind(t) {
            TyKind::ConstInt(n) => n,
            _ => {
                self.problem("the size of this array isn't known");
                0
            }
        }
    }

    /// The names and types of the fields of a record or variant
    fn parts_of(&mut self, id: TypeId, args: &[Ty], variant: Option<u32>) -> Vec<(Rc<str>, Ty)> {
        let map: Map = self.p.adt(id).env.params.iter().copied().zip(args.iter().copied()).collect();
        let fields: Vec<(Rc<str>, Ty)> = match (self.p.shape(id), variant) {
            (Shape::Record(fs), _) => fs.iter().map(|f| (f.name.clone(), f.ty)).collect(),
            (Shape::Variants(vs), Some(v)) => vs[v as usize].fields.iter().map(|f| (f.name.clone(), f.ty)).collect(),
            _ => Vec::new(),
        };
        fields.into_iter().map(|(n, t)| (n, self.subst(t, &map))).collect()
    }

    fn variants(&mut self, id: TypeId) -> Option<Rc<[VariantInfo]>> {
        match self.p.shape(id) {
            Shape::Variants(vs) => Some(vs),
            _ => None,
        }
    }

    fn distinct(&mut self, t: Ty) -> Option<Ty> {
        let TyKind::Adt(id, args) = self.kind(t).clone() else { return None };
        let Shape::Distinct(base) = self.p.shape(id) else { return None };
        let map: Map = self.p.adt(id).env.params.iter().copied().zip(args.iter().copied()).collect();
        Some(self.subst(base, &map))
    }

    /// The type that is left without limits and new names
    fn base(&mut self, mut t: Ty) -> Ty {
        loop {
            t = match *self.kind(t) {
                TyKind::Refined(b, ..) => b,
                _ => match self.distinct(t) {
                    Some(b) => b,
                    None => return t,
                },
            }
        }
    }

    /// Elements of a sequence, and whether it is text
    fn element(&mut self, t: Ty) -> Option<Ty> {
        match *self.kind(t) {
            TyKind::Slice(e) | TyKind::Array(e, _) => Some(e),
            TyKind::Str => Some(Ty::U8),
            _ => match self.std_name(t).as_deref() {
                Some("Vec") => self.std_args(t, "Vec").map(|a| a[0]),
                Some("String" | "FixedString" | "Format" | "SocketAddr") => Some(Ty::U8),
                _ => None,
            },
        }
    }

    fn is_text(&self, t: Ty) -> bool {
        t == Ty::STR || matches!(self.std_name(t).as_deref(), Some("String" | "FixedString" | "Format" | "SocketAddr"))
    }

    /// A sequence as an `ae_slice`
    fn slice_of(&mut self, e: &str, t: Ty) -> Option<String> {
        Some(match *self.kind(t) {
            TyKind::Str | TyKind::Slice(_) => e.to_string(),
            TyKind::Array(_, n) => format!("(ae_slice){{(void*)({e}).a, {}}}", self.const_int(n)),
            _ => match self.std_name(t).as_deref()? {
                "Vec" | "String" | "Format" => format!("(ae_slice){{({e}).data, ({e}).len}}"),
                "FixedString" | "SocketAddr" => format!("(ae_slice){{(void*)({e}).a, ({e}).len}}"),
                _ => return None,
            },
        })
    }

    /// Follows the pointers in front of a value.
    fn peel(&mut self, mut e: String, mut t: Ty) -> (String, Ty) {
        loop {
            let to = match *self.kind(t) {
                TyKind::Refined(b, ..) => {
                    t = b;
                    continue;
                }
                TyKind::RegionPtr(to) => to,
                _ => match self.std_args(t, "Own") {
                    Some(a) => a[0],
                    None => return (e, t),
                },
            };
            if !matches!(self.kind(to), TyKind::Any(..)) {
                let c = self.c(to);
                e = format!("(*({c}*){e})");
            }
            t = to;
        }
    }

    // ---- Types ------------------------------------------------------------

    /// Small values that are passed as they are instead of by a pointer
    fn is_small(&self, t: Ty) -> bool {
        use TyKind::*;
        self.is_unit(t)
            || matches!(self.kind(t), Bool | Char | Int(_) | Float(_) | Refined(..) | RawPtr(..) | RegionPtr(_) | Str | Slice(_) | Fn(..) | Any(..))
    }

    fn param_type(&mut self, c: Convention, t: Ty) -> String {
        let name = self.c(t);
        let by_value = c == Convention::Move || c == Convention::Read && self.is_small(t);
        if by_value { name } else { format!("{name}*") }
    }

    fn int(&self, t: Ty) -> Option<IntTy> {
        match self.kind(t) {
            TyKind::Int(i) => Some(*i),
            TyKind::Refined(t, ..) => self.int(*t),
            _ => None,
        }
    }

    /// The C type of a type. Its definition is written when it is first used.
    fn c(&mut self, t: Ty) -> String {
        if let Some(n) = self.names.get(&t) {
            return n.clone();
        }
        let name = self.new_type(t);
        self.names.insert(t, name.clone());
        name
    }

    /// Whether this is an optional pointer that is never null. It needs no tag:
    /// in C, `tag` is the pointer itself, and 0 is `None`.
    fn is_bare(&mut self, t: Ty) -> bool {
        let Some(inner) = self.infer().is_option(t) else { return false };
        let to = match self.kind(inner) {
            TyKind::RegionPtr(to) => *to,
            _ => match self.std_args(inner, "Own") {
                Some(a) => a[0],
                None => return false,
            },
        };
        !matches!(self.kind(to), TyKind::Any(..))
    }

    /// The number of the variant that `e` has
    fn tag(&mut self, e: &str, t: Ty) -> String {
        if self.is_bare(t) { format!("({e}.tag != 0)") } else { format!("{e}.tag") }
    }

    fn record(&mut self, parts: &[Ty], prefix: &str) -> String {
        let mut out = String::from("struct { ");
        for (i, t) in parts.iter().enumerate() {
            let c = self.c(*t);
            let _ = write!(out, "{c} {prefix}{i}; ");
        }
        out + "}"
    }

    fn define(&mut self, t: Ty, definition: String) -> String {
        let name = format!("T{}", t.0);
        let shown = self.p.show(t).replace("*/", "* /").replace('\n', " ");
        let _ = writeln!(self.types, "typedef {definition} {name}; /* {shown} */");
        name
    }

    fn new_type(&mut self, t: Ty) -> String {
        match self.kind(t).clone() {
            TyKind::Error | TyKind::Never => "ae_unit".into(),
            TyKind::Bool => "bool".into(),
            TyKind::Char => "uint32_t".into(),
            TyKind::Str | TyKind::Slice(_) => "ae_slice".into(),
            TyKind::Int(i) => match (stored_bits(i), i.signed) {
                (128, true) => "i128".into(),
                (128, false) => "u128".into(),
                (n, true) => format!("int{n}_t"),
                (n, false) => format!("uint{n}_t"),
            },
            TyKind::Float(16) => "_Float16".into(),
            TyKind::Float(32) => "float".into(),
            TyKind::Float(_) => "double".into(),
            TyKind::Refined(b, ..) => self.c(b),
            TyKind::Simd(e, n) => {
                let c = self.c(e);
                self.define(t, format!("struct {{ {c} a[{n}]; }}"))
            }
            TyKind::Mask(n) => self.define(t, format!("struct {{ bool a[{n}]; }}")),
            TyKind::Tuple(ts) if ts.is_empty() => "ae_unit".into(),
            TyKind::Tuple(ts) => {
                let r = self.record(&ts, "f");
                self.define(t, r)
            }
            TyKind::Array(e, n) => {
                let (c, n) = (self.c(e), self.const_int(n));
                self.define(t, format!("struct {{ {c} a[{n}]; }}"))
            }
            TyKind::Fn(..) => "ae_fn".into(),
            TyKind::RegionPtr(to) | TyKind::RawPtr(_, to) => {
                if matches!(self.kind(to), TyKind::Any(..)) { "ae_any".into() } else { "void*".into() }
            }
            TyKind::Any(..) => "ae_any".into(),
            TyKind::Fallible(ok, error) => {
                let (ok, error) = (self.c(ok), self.c(error));
                self.define(t, format!("struct {{ bool failed; union {{ {ok} ok; {error} error; }} u; }}"))
            }
            TyKind::ErrorSet(ts) => {
                let mut r = String::from("struct { uint8_t tag; union { ");
                for (i, m) in ts.iter().enumerate() {
                    let c = self.c(*m);
                    let _ = write!(r, "{c} m{i}; ");
                }
                self.define(t, r + "} u; }")
            }
            TyKind::Adt(id, args) => {
                if let Some(name) = self.std_name(t)
                    && let Some(c) = self.library_type(t, &name, &args)
                {
                    return c;
                }
                match self.p.shape(id) {
                    Shape::Distinct(_) => {
                        let base = self.distinct(t).unwrap();
                        self.c(base)
                    }
                    Shape::Record(_) => {
                        let parts: Vec<Ty> = self.parts_of(id, &args, None).into_iter().map(|p| p.1).collect();
                        if parts.is_empty() {
                            return "ae_unit".into();
                        }
                        let r = self.record(&parts, "f");
                        self.define(t, r)
                    }
                    Shape::Variants(_) if self.is_bare(t) => {
                        self.define(t, "union { uintptr_t tag; union { struct { void* f0; } v1; } u; }".into())
                    }
                    Shape::Variants(vs) => {
                        let tag = if vs.len() > 256 { "uint32_t" } else { "uint8_t" };
                        let mut r = format!("struct {{ {tag} tag; union {{ ");
                        for v in 0..vs.len() as u32 {
                            let parts: Vec<Ty> = self.parts_of(id, &args, Some(v)).into_iter().map(|p| p.1).collect();
                            if !parts.is_empty() {
                                r += &self.record(&parts, "f");
                                let _ = write!(r, " v{v}; ");
                            }
                        }
                        self.define(t, r + "} u; }")
                    }
                    _ if self.p.adt(id).decl.like_c => {
                        let shown = self.p.show(t);
                        self.problem(format!("only C knows what is in a `{shown}`, so it can only be used through a pointer"));
                        "ae_unit".into()
                    }
                    _ => {
                        let shown = self.p.show(t);
                        self.missing(format!("the type `{shown}`"));
                        "ae_unit".into()
                    }
                }
            }
            _ => {
                let shown = self.p.show(t);
                self.problem(format!("the size of `{shown}` isn't known"));
                "ae_unit".into()
            }
        }
    }

    fn any_id(&mut self, t: Ty) -> usize {
        if let Some(i) = self.anys.iter().position(|x| *x == t) {
            return i;
        }
        self.need_kinds();
        self.anys.push(t);
        self.anys.len() - 1
    }

    fn need_kinds(&mut self) {
        if self.tables.insert("kinds") {
            self.types += "typedef struct { size_t size; void (*drop)(void*); void (*copy)(void*, const void*); \
                           void (*display)(const void*, ae_vec*); void (*debug)(const void*, ae_vec*); } ae_kind;\n\
                           extern const ae_kind ae_kinds[];\n";
        }
    }

    // ---- Which function a call reaches ------------------------------------

    fn signature(&mut self, f: FnId, map: &Map) -> Sig {
        let info = self.p.func(f);
        let (sig, self_ty, subscript) = (info.sig.clone(), info.env.self_ty, info.decl.subscript);
        let (ret, errors) = match info.inferred {
            Inferred::Done(ret, errors) => (ret, errors),
            _ => (sig.ret.unwrap_or(Ty::UNIT), sig.errors.unwrap_or(Ty::NEVER)),
        };
        let mut params = Vec::new();
        if let Some(c) = sig.self_convention {
            let c = if subscript { Convention::Edit } else { c };
            params.push((c, self_ty.unwrap_or(Ty::ERROR)));
        }
        params.extend(sig.params.iter().map(|p| (p.convention, p.ty)));
        let params = params.into_iter().map(|(c, t)| (c, self.subst(t, map))).collect();
        let (mut result, errors) = (self.subst(ret, map), self.subst(errors, map));
        if errors != Ty::NEVER && !matches!(self.kind(result), TyKind::Fallible(..)) {
            result = self.p.types.make(TyKind::Fallible(result, errors));
        }
        Sig { params, result }
    }

    /// The implementation of an ability's method for a type
    fn method(&mut self, f: FnId, a: AbilityId, map: &Map) -> Option<(FnId, TypeArgs)> {
        let sig = self.p.func(f).sig.clone();
        let self_ty = map.get(&self.p.ability(a).self_param).copied()?;
        let params = self.p.ability(a).params.clone();
        let args: Vec<Ty> = params.iter().map(|p| map.get(p).copied().unwrap_or(Ty::ERROR)).collect();
        let (i, types) = self.infer().known_impl(self_ty, a, &args)?;
        let g = *self.p.impl_(i).fns.get(&sig.name)?;
        let mut types: Map = types.into_iter().collect();
        // The method's own parameters are the same, in this order.
        let other = self.p.func(g).sig.clone();
        for (a, b) in sig.generics[sig.outer..].iter().zip(&other.generics[other.outer..]) {
            types.insert(*b, map.get(a).copied().unwrap_or(Ty::ERROR));
        }
        let mut list: Vec<(ParamId, Ty)> = types.into_iter().collect();
        list.sort_unstable();
        Some((g, list.into()))
    }

    fn function(&mut self, f: FnId, types: &TypeArgs) -> Func {
        self.function_for(f, types, false, true)
    }

    /// `owned`: the first argument belongs to the call. `view`: nobody
    /// cleans up the result.
    fn function_for(&mut self, f: FnId, types: &TypeArgs, owned: bool, view: bool) -> Func {
        let key = Key::Fn(f, types.clone());
        if let Some(found) = self.funcs.get(&key) {
            return found.clone();
        }
        let map: Map = types.iter().copied().collect();
        let info = self.p.func(f);
        let (sig, module) = (info.sig.clone(), info.env.module);
        if let Owner::Ability(a) = sig.owner
            && let Some((g, types)) = self.method(f, a, &map)
        {
            return self.function_for(g, &types, owned, view);
        }
        let Some(body) = self.fns.get(&f).cloned() else {
            let key = Key::Library(f, types.clone(), owned, view);
            if let Some(found) = self.funcs.get(&key) {
                return found.clone();
            }
            return self.library(key, f, map, owned, view);
        };
        let is_drop = matches!(sig.owner, Owner::Impl(i)
            if self.p.impl_(i).ability.as_ref().is_some_and(|(a, _)| *a == self.p.lang_ability("Drop")));
        let clean: String = sig.name.chars().filter(char::is_ascii_alphanumeric).collect();
        let name = self.fresh(&format!("f_{clean}_"));
        let signature = self.signature(f, &map);
        let func = Func { name: name.clone(), sig: signature.clone(), library: false };
        self.funcs.insert(key, func.clone());
        self.declare(&name, &signature, self.p.func(f).decl.subscript);
        self.jobs.push_back(Job::Body { name, body, map: Rc::new(map), title: sig.name.clone(), module, sig: signature, is_drop });
        func
    }

    /// Calls the method that belongs to what is behind an `any`.
    fn dynamic(&mut self, f: FnId, types: &TypeArgs, param: ParamId) -> Func {
        let others: TypeArgs = types.iter().copied().filter(|(p, _)| *p != param).collect();
        let key = Key::Dynamic(f, others.clone());
        if let Some(found) = self.funcs.get(&key) {
            return found.clone();
        }
        let map: Map = types.iter().copied().collect();
        let sig = self.signature(f, &map);
        let name = self.fresh("dyn");
        self.need_kinds();
        let result = self.c(sig.result);
        let (mut head, mut list, mut args) = (String::from("ae_region* amb"), String::from("ae_region*"), String::from("amb"));
        for (i, (c, t)) in sig.params.iter().enumerate() {
            let p = self.param_type(*c, *t);
            let _ = write!(head, ", {p} a{i}");
            if i == 0 {
                list += ", void*";
                args += if *c == Convention::Read { ", a0.ptr" } else { ", a0->ptr" };
            } else {
                let _ = write!(list, ", {p}");
                let _ = write!(args, ", a{i}");
            }
        }
        // A small value is passed as it is, so it is unpacked in between.
        let kind = if sig.params.first().is_some_and(|p| p.0 == Convention::Read) { "a0.type" } else { "a0->type" };
        let _ = writeln!(self.heads, "extern void* const {name}_table[];\nstatic {result} {name}({head});");
        let _ = writeln!(
            self.code,
            "static {result} {name}({head}) {{ return (({result}(*)({list})){name}_table[{kind}])({args}); }}"
        );
        let func = Func { name: name.clone(), sig: sig.clone(), library: false };
        self.funcs.insert(key, func.clone());
        if sig.params.first().is_none_or(|p| p.0 == Convention::Move) {
            self.missing("a method that takes over an `any` value");
        }
        self.dynamics.push(Dynamic { name, f, types: others, param, done: 0 });
        func
    }

    /// A function as a value: it takes an environment that it ignores.
    fn function_value(&mut self, f: FnId, types: &TypeArgs) -> String {
        let key = Key::Value(f, types.clone());
        if let Some(found) = self.funcs.get(&key) {
            return found.name.clone();
        }
        let target = self.function(f, types);
        let name = self.fresh("value");
        let result = self.c(target.sig.result);
        let (mut head, mut args) = (String::from("ae_env* env, ae_region* amb"), self.ambient(&target, "amb"));
        for (i, (c, t)) in target.sig.params.iter().enumerate() {
            let p = self.param_type(*c, *t);
            let _ = write!(head, ", {p} a{i}");
            let _ = write!(args, ", a{i}");
        }
        let _ = writeln!(self.heads, "static {result} {name}({head});");
        let _ = writeln!(self.code, "static {result} {name}({head}) {{ (void)env; return {}({args}); }}", target.name);
        self.funcs.insert(key, Func { name: name.clone(), sig: target.sig, library: false });
        name
    }

    /// The memory of a constant or static, which gets its value when it is
    /// first used
    fn constant(&mut self, c: ConstId, types: &TypeArgs) -> (String, Ty) {
        let key = Key::Const(c, types.clone());
        if let Some(found) = self.funcs.get(&key) {
            return (format!("(*{}())", found.name), found.sig.result);
        }
        let map: Map = types.iter().copied().collect();
        let Some(body) = self.consts.get(&c).cloned() else {
            self.missing("this constant of the library");
            return ("(*(ae_unit*)0)".into(), Ty::UNIT);
        };
        let info = &self.p.consts[c.0 as usize];
        let (module, declared, is_own) = (info.env.module, info.ty, info.decl.mutable);
        let from = body.locals[0].ty;
        let from = self.subst(from, &map);
        let to = match declared {
            Some(t) => self.subst(t, &map),
            None => from,
        };
        let name = self.fresh("const");
        let ctype = self.c(to);
        self.funcs.insert(key, Func { name: name.clone(), sig: Sig { params: Vec::new(), result: to }, library: false });
        let _ = writeln!(self.heads, "static {ctype}* {name}(void);");
        // Each thread has its own of a `static var`.
        let own = if is_own { "AE_LOCAL " } else { "" };
        if let Some(simple) = self.simple_constant(&body, to) {
            let _ = writeln!(self.code, "static inline {ctype}* {name}(void) {{ static {own}{ctype} v = {simple}; return &v; }}");
            return (format!("(*{name}())"), to);
        }
        let init = self.initializer(body, map, module, from);
        let value = self.convert(format!("{init}(0)"), from, to);
        let (asks, after) = if is_own {
            ("AE_UNLIKELY(!done)", "done = true;")
        } else {
            ("AE_UNLIKELY(!ae_is_made(&done)) && ae_make(&done)", "ae_made(&done);")
        };
        let _ = writeln!(
            self.code,
            "static inline {ctype}* {name}(void) {{\n    static {own}{ctype} v;\n    static {own}bool done;\n    \
             if ({asks}) {{ v = {value}; {after} }}\n    return &v;\n}}"
        );
        (format!("(*{name}())"), to)
    }

    /// The function that computes a constant or default
    fn initializer(&mut self, body: Rc<Body>, map: Map, module: ModId, result: Ty) -> String {
        let name = self.fresh("init");
        let sig = Sig { params: Vec::new(), result };
        self.declare(&name, &sig, false);
        self.jobs.push_back(Job::Body { name: name.clone(), body, map: Rc::new(map), title: "constant".into(), module, sig, is_drop: false });
        name
    }

    /// The first line of a function. A `subscript` gives a pointer.
    fn head(&mut self, name: &str, sig: &Sig, subscript: bool) -> String {
        let result = if subscript { "void*".into() } else { self.c(sig.result) };
        let mut out = format!("static {result} {name}(ae_region* amb");
        for (i, (c, t)) in sig.params.iter().enumerate() {
            let _ = write!(out, ", {} l{}", self.param_type(*c, *t), i + 1);
        }
        out + ")"
    }

    fn declare(&mut self, name: &str, sig: &Sig, subscript: bool) {
        let head = self.head(name, sig, subscript);
        let _ = writeln!(self.heads, "{head};");
    }

    /// The type of a function with the environment in front
    fn code_type(&mut self, f: Ty) -> (String, Sig) {
        let TyKind::Fn(params, result) = self.kind(f).clone() else {
            self.problem("this isn't a function");
            return ("ae_unit(*)(void)".into(), Sig { params: Vec::new(), result: Ty::UNIT });
        };
        let mut out = format!("{}(*)(ae_env*, ae_region*", self.c(result));
        for (c, t) in params.iter() {
            out += ", ";
            out += &self.param_type(*c, *t);
        }
        (out + ")", Sig { params: params.to_vec(), result })
    }

    /// Calls a function value from inside the library, which can't be
    /// stopped halfway.
    fn call_value(&mut self, f: &str, ty: Ty, args: &[&str]) -> String {
        let call = self.call_directly(f, ty, args);
        if !self.stops {
            return call;
        }
        let r = match *self.kind(ty) {
            TyKind::Fn(_, r) => self.c(r),
            _ => return call,
        };
        format!("({{ ae_current->shield++; {r} o__ = {call}; ae_current->shield--; o__; }})")
    }

    /// Calls a function value. The arguments are places.
    fn call_directly(&mut self, f: &str, ty: Ty, args: &[&str]) -> String {
        let (cast, sig) = self.code_type(ty);
        let mut out = format!("(({cast})({f}).code)(({f}).env, amb");
        for ((c, t), a) in sig.params.iter().zip(args) {
            let by_value = *c == Convention::Move || *c == Convention::Read && self.is_small(*t);
            let _ = if by_value { write!(out, ", {a}") } else { write!(out, ", &{a}") };
        }
        out + ")"
    }
}

/// Files in the order in which the program needs them, for messages
pub fn describe(problems: &[Problem]) -> BTreeMap<ModId, Vec<(Span, String)>> {
    let mut out: BTreeMap<ModId, Vec<(Span, String)>> = BTreeMap::new();
    for p in problems {
        out.entry(p.module).or_default().push((p.span, p.message.clone()));
    }
    out
}
