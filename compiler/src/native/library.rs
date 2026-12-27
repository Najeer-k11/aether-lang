//! The standard library in C. `compiler/std` has only signatures so far, so
//! each function is written here, for the types that it is used with.
//!
//! In the code below, `$0`, `$1` and so on are the arguments, `$R` is the
//! type of the result, and `at` is where the program calls the function.

use std::fmt::Write;

use super::*;
use crate::ast::{BinaryOp, Foreign};

/// A call of a library function
struct Call {
    a: Vec<String>,
    t: Vec<Ty>,
    r: Ty,
    /// The first argument belongs to the call.
    owned: bool,
    /// Nobody cleans up the result.
    view: bool,
}

/// What a function goes through: a slice or a generator
struct Items {
    ty: Ty,
    c: String,
    start: String,
    head: &'static str,
    /// The current item
    v: &'static str,
    /// Whether the item belongs to whoever gets it
    owned: &'static str,
}

const NONE: &str = "return ($R){};";

fn some(e: &str) -> String {
    format!("{{ $R r_ = {{}}; r_.tag = 1; r_.u.v1.f0 = {e}; return r_; }}")
}

fn good(e: &str) -> String {
    format!("{{ $R r_ = {{}}; r_.u.ok = {e}; return r_; }}")
}

const FAIL: &str = "return ($R){.failed = true};";

impl Gen<'_> {
    /// What a call passes besides the arguments: where new `^` values go,
    /// and for library functions the position
    pub(super) fn ambient(&self, f: &Func, region: &str) -> String {
        if f.library { format!("{region}, {}", self.at()) } else { region.to_string() }
    }

    pub(super) fn library(&mut self, key: Key, f: FnId, map: Map, owned: bool, view: bool) -> Func {
        let sig = self.signature(f, &map);
        let (owner, name) = self.library_name(f);
        let clean: String = name.chars().filter(char::is_ascii_alphanumeric).collect();
        let c_name = self.fresh(&format!("lib_{clean}_"));
        let func = Func { name: c_name.clone(), sig: sig.clone(), library: true };
        self.funcs.insert(key, func.clone());

        let result = if self.p.func(f).decl.subscript { "void*".to_string() } else { self.c(sig.result) };
        let mut head = format!("static {result} {c_name}(ae_region* amb, const char* at");
        let mut call = Call { a: Vec::new(), t: Vec::new(), r: sig.result, owned, view };
        for (i, (c, t)) in sig.params.iter().enumerate() {
            let _ = write!(head, ", {} a{i}", self.param_type(*c, *t));
            let by_value = *c == Convention::Move || *c == Convention::Read && self.is_small(*t);
            call.a.push(if by_value { format!("a{i}") } else { format!("(*a{i})") });
            call.t.push(*t);
        }
        head.push(')');
        let ability = matches!(self.p.func(f).sig.owner, Owner::Ability(_));
        let here = self.at();
        let body = if let Some(foreign) = self.p.func(f).decl.foreign.clone() {
            Some(self.foreign(&name, &foreign, &sig, &call))
        } else if ability { self.of_ability(&owner, &name, &call) } else { self.function_body(&owner, &name, &call, &map) };
        let Some(mut body) = body else {
            self.missing(format!("`{owner}.{name}`"));
            return func;
        };
        // From the last on, so that `$1` isn't found in `$10`
        for (i, a) in call.a.iter().enumerate().rev() {
            body = body.replace(&format!("${i}"), a);
        }
        body = body.replace("$R", &result).replace(&here, "at");
        let _ = writeln!(self.heads, "{head};");
        let _ = writeln!(self.code, "{head} {{\n    {body}\n}}");
        func
    }

    /// Calls a C function. It gets a name of its own here, because the runtime
    /// may already know it with other types.
    fn foreign(&mut self, name: &str, foreign: &Foreign, sig: &Sig, call: &Call) -> String {
        if let Some(l) = &foreign.library
            && !self.libraries.iter().any(|k| **k == *l.text)
        {
            self.libraries.push(l.text.to_string());
        }
        let (mut types, mut args) = (Vec::new(), Vec::new());
        let (mut before, mut after) = (String::new(), String::new());
        for (i, (c, t)) in sig.params.iter().enumerate() {
            let a = &call.a[i];
            let edits = matches!(c, Convention::Edit | Convention::Out);
            match self.kind(*t) {
                TyKind::Str => {
                    let _ = write!(before, "char s{i}[256]; char* c{i} = ae_c_text({a}, s{i}, sizeof s{i}, at); ");
                    let _ = write!(after, "if (c{i} != s{i}) ae_free(c{i}); ");
                    types.push("const char*".into());
                    args.push(format!("c{i}"));
                }
                TyKind::Slice(_) => {
                    types.push("void*".into());
                    args.push(format!("{a}.ptr"));
                }
                _ => {
                    let c = self.c(*t);
                    types.push(if edits { format!("{c}*") } else { c });
                    args.push(if edits { format!("&{a}") } else { a.clone() });
                }
            }
        }
        let nothing = self.is_unit(sig.result) || sig.result == Ty::NEVER;
        let result = if nothing { "void".to_string() } else { self.c(sig.result) };
        let own = self.fresh("c_");
        let symbol = foreign.symbol.as_ref().map_or(name, |s| &*s.text);
        let types = if types.is_empty() { "void".to_string() } else { types.join(", ") };
        let _ = writeln!(self.heads, "extern {result} {own}({types}) __asm__(\"{symbol}\");");
        let args = args.join(", ");
        if nothing {
            format!("{before}{own}({args}); {after}return ($R){{}};")
        } else {
            format!("{before}{result} r_ = {own}({args}); {after}return r_;")
        }
    }

    /// The type or module that a function belongs to, and its name
    pub(super) fn library_name(&mut self, f: FnId) -> (String, String) {
        let info = self.p.func(f);
        let (module, name) = (info.env.module, info.sig.name.to_string());
        let owner = match info.sig.owner {
            Owner::Ability(a) => return (self.p.ability(a).name.to_string(), name),
            Owner::Impl(i) => self.p.impl_(i).ty,
            _ => Ty::ERROR,
        };
        let owner = match self.kind(owner) {
            TyKind::Error => self.p.module(module).path.to_string(),
            TyKind::Adt(id, _) => self.p.adt(*id).name.to_string(),
            TyKind::Param(p) => {
                let bound = self.p.param(*p).bounds.first().map(|b| b.0);
                bound.map_or(String::new(), |b| self.p.ability(b).name.to_string())
            }
            TyKind::Slice(_) => "slice".into(),
            TyKind::RawPtr(..) => "pointer".into(),
            TyKind::Simd(..) => "simd".into(),
            TyKind::Mask(_) => "mask".into(),
            _ => self.p.show(owner),
        };
        (owner, name)
    }

    // ---- Types ------------------------------------------------------------

    pub(super) fn library_type(&mut self, t: Ty, name: &str, args: &[Ty]) -> Option<String> {
        Some(match name {
            "String" | "Vec" | "Format" | "Formatter" => "ae_vec".into(),
            "FixedString" => {
                let n = self.const_int(args[0]);
                self.define(t, format!("struct {{ size_t len; uint8_t a[{n}]; }}"))
            }
            "Own" if matches!(self.kind(args[0]), TyKind::Any(..)) => "ae_any".into(),
            "Own" | "RegionCell" | "Atomic" => "void*".into(),
            "Range" => "ae_range".into(),
            "Handle" => "ae_handle".into(),
            "Duration" | "Instant" => "int64_t".into(),
            "Generator" | "Stream" => "ae_gen*".into(),
            "Map" | "Set" => "ae_map".into(),
            "Pool" => "ae_pool".into(),
            "Region" => "ae_region*".into(),
            "Volatile" => self.c(args[0]),
            "Utf8Error" => "ae_unit".into(),
            "File" | "TcpStream" | "TcpListener" => "int".into(),
            "Task" => "ae_task*".into(),
            "Job" => "ae_job*".into(),
            "Sender" | "Receiver" => "ae_channel*".into(),
            "Mutex" | "RwLock" => {
                let inner = self.c(args[0]);
                self.define(t, format!("struct {{ {inner} v; uint32_t held; ae_queue waiting; }}"))
            }
            "SpscRing" => {
                let (inner, n) = (self.c(args[0]), self.const_int(args[1]));
                self.define(t, format!("struct {{ ae_lock busy; size_t from, len; {inner} a[{n}]; }}"))
            }
            "SocketAddr" => "ae_address".into(),
            "BufReader" | "BufWriter" => {
                let inner = self.c(args[0]);
                self.define(t, format!("struct {{ {inner} to; ae_vec buffer; size_t from; }}"))
            }
            _ => return None,
        })
    }

    pub(super) fn library_drop(&mut self, t: Ty, name: &str) -> Option<String> {
        Some(match name {
            "String" | "Format" | "Formatter" => "ae_free_vec(p);".into(),
            "Vec" => {
                let e = self.element(t)?;
                let (c, d) = (self.c(e), self.drop_at("x[i]", e));
                if d.is_empty() {
                    return Some("ae_free_vec(p);".into());
                }
                format!("if (p->cap) {{ {c}* x = p->data; for (size_t i = 0; i < p->len; i++) {d} ae_free(x); }}")
            }
            "Own" => {
                let of = self.std_args(t, "Own")?[0];
                if matches!(self.kind(of), TyKind::Any(..)) {
                    self.need_kinds();
                    return Some("if (ae_kinds[p->type].drop) ae_kinds[p->type].drop(p->ptr); ae_free(p->ptr);".into());
                }
                let c = self.c(of);
                format!("{}ae_free(*p);", self.drop_at(&format!("(*({c}*)*p)"), of))
            }
            "RegionCell" | "Atomic" => "ae_free(*p);".into(),
            "File" | "TcpStream" | "TcpListener" => "close(*p);".into(),
            "Task" => "ae_release(*p, (*p)->at, false);".into(),
            "Job" => "ae_leave_job(*p);".into(),
            "Sender" | "Receiver" => {
                let TyKind::Adt(_, args) = self.kind(t).clone() else { return None };
                let (c, one) = (self.c(args[0]), self.drop_at("x[i]", args[0]));
                let all = if one.is_empty() {
                    String::new()
                } else {
                    format!("{c}* x = (*p)->items.data; for (size_t i = (*p)->first; i < (*p)->items.len; i++) {{ {one}}} ")
                };
                format!("if (--(*p)->count) return; {all}ae_free_vec(&(*p)->items); ae_free(*p);")
            }
            "Mutex" | "RwLock" => {
                let TyKind::Adt(_, args) = self.kind(t).clone() else { return None };
                self.drop_at("p->v", args[0])
            }
            "SpscRing" => {
                let TyKind::Adt(_, args) = self.kind(t).clone() else { return None };
                let one = self.drop_at("p->a[(p->from + i) % (sizeof p->a / sizeof *p->a)]", args[0]);
                if one.is_empty() { one } else { format!("for (size_t i = 0; i < p->len; i++) {{ {one}}}") }
            }
            "BufReader" | "BufWriter" => {
                let TyKind::Adt(_, args) = self.kind(t).clone() else { return None };
                let last = match name {
                    "BufWriter" => {
                        let (write, error) = (self.buffer_out(t)?, self.io_error()?);
                        format!("{} e_; {write}(0, {}, p, &e_); ", self.c(error), self.at())
                    }
                    _ => String::new(),
                };
                format!("{last}{}ae_free_vec(&p->buffer);", self.drop_at("p->to", args[0]))
            }
            "Generator" | "Stream" => "ae_drop_gen(p);".into(),
            "Region" => "ae_region_end(*p); ae_free(*p);".into(),
            "Map" | "Set" => {
                let (e, k, v) = self.entry(t)?;
                let one = self.drop_at("e->k", k) + &self.drop_at("e->v", v);
                let each = if one.is_empty() { String::new() } else { format!("AE_ENTRIES({e}, p, e) {{ {one}}} ") };
                format!("{each}ae_free_table(p->table);")
            }
            "Pool" => {
                let (s, of) = self.slot(t)?;
                let one = self.drop_at("x[i].v", of);
                let each = match one.is_empty() {
                    true => String::new(),
                    false => format!("struct {s}* x = p->slots.data; for (size_t i = 0; i < p->slots.len; i++) if (x[i].live) {{ {one}}} "),
                };
                format!("{each}ae_free_vec(&p->slots); ae_free_vec(&p->free);")
            }
            _ => return None,
        })
    }

    pub(super) fn library_copy(&mut self, t: Ty, name: &str) -> Option<String> {
        Some(match name {
            "String" | "Format" | "Formatter" => "*to = ae_owned_text(ae_text(p));".into(),
            "Vec" => {
                let e = self.element(t)?;
                let c = self.c(e);
                let start = format!("*to = (ae_vec){{0}}; if (!p->len) return; ae_reserve(to, p->len, sizeof({c})); to->len = p->len;");
                if !self.drops(e) {
                    return Some(format!("{start} memcpy(to->data, p->data, p->len * sizeof({c}));"));
                }
                let one = self.copy_at("x[i]", "y[i]", e);
                format!("{start} {c} *x = to->data, *y = p->data; for (size_t i = 0; i < p->len; i++) {{ {one}}}")
            }
            "Own" => {
                let of = self.std_args(t, "Own")?[0];
                if matches!(self.kind(of), TyKind::Any(..)) {
                    self.need_kinds();
                    return Some(
                        "const ae_kind* k = &ae_kinds[p->type]; to->type = p->type; to->ptr = ae_alloc(k->size); \
                         k->copy(to->ptr, p->ptr);"
                            .into(),
                    );
                }
                let c = self.c(of);
                let one = self.copy_at("(*x)", &format!("(*({c}*)*p)"), of);
                format!("{c}* x = ae_alloc(sizeof *x); {one}*to = x;")
            }
            "RegionCell" | "Atomic" => {
                let TyKind::Adt(_, args) = self.kind(t).clone() else { return None };
                let copy = if name == "Atomic" { "ae_box_cell" } else { "ae_box" };
                format!("*to = {copy}(*p, sizeof({}));", self.c(args[0]))
            }
            "Generator" | "Stream" => "*to = ae_keep_gen(*p);".into(),
            "Map" | "Set" => {
                let (e, k, v) = self.entry(t)?;
                let one = self.copy_at("n->k", "e->k", k) + &self.copy_at("n->v", "e->v", v);
                let rehash = self.rehash(&e, k);
                let hash = if self.plain_key(k) { format!("{rehash}(e)") } else { "e->hash".into() };
                format!("*to = (ae_map){{0}}; AE_ENTRIES({e}, p, e) {{ struct {e}* n = ae_add_entry(to, {hash}, sizeof *n, {rehash}); {one}}}")
            }
            _ => return None,
        })
    }

    pub(super) fn library_equal(&mut self, _: Ty, name: &str) -> Option<String> {
        Some(match name {
            "Duration" | "Instant" => "return *p == *q;".into(),
            "Handle" => "return p->index == q->index && p->generation == q->generation;".into(),
            "Range" => "return p->has_lo == q->has_lo && p->has_hi == q->has_hi && (!p->has_lo || p->lo == q->lo) \
                        && (!p->has_hi || p->hi == q->hi);"
                .into(),
            _ => return None,
        })
    }

    pub(super) fn library_debug(&mut self, t: Ty, name: &str) -> Option<String> {
        Some(match name {
            "Duration" => "ae_put_duration(out, *p);".into(),
            "Instant" => "ae_put_int(out, *p);".into(),
            "Handle" => "ae_put(out, \"Handle(\", 7); ae_put_int(out, p->index); ae_put_byte(out, ')');".into(),
            "Range" => "if (p->has_lo) ae_put_int(out, p->lo); ae_put(out, \"..<\", 3); if (p->has_hi) ae_put_int(out, p->hi);".into(),
            "Map" | "Set" => {
                let (e, k, v) = self.entry(t)?;
                let mut one = self.debug_at("e->k", k, "out");
                if name == "Map" {
                    one += "ae_put(out, \": \", 2); ";
                    one += &self.debug_at("e->v", v, "out");
                }
                format!(
                    "bool more = false; ae_put_byte(out, '{{'); AE_ENTRIES({e}, p, e) {{ if (more) ae_put(out, \", \", 2); more = true; {one}}} \
                     ae_put_byte(out, '}}');"
                )
            }
            "Pool" | "Region" | "RegionCell" | "Atomic" | "Volatile" | "Generator" | "Stream" | "Formatter" => {
                let shown = format!("<{name}>");
                format!("ae_put(out, \"{shown}\", {});", shown.len())
            }
            _ => return None,
        })
    }

    /// The entries of a map or set: the name of the struct, and the types
    fn entry(&mut self, t: Ty) -> Option<(String, Ty, Ty)> {
        let TyKind::Adt(_, args) = self.kind(t).clone() else { return None };
        let (k, v) = (args[0], args.get(1).copied().unwrap_or(Ty::UNIT));
        let name = format!("Entry{}_{}", k.0, v.0);
        if self.wrapped.insert(name.clone()) {
            let (ck, cv) = (self.c(k), self.c(v));
            let hash = if self.plain_key(k) { "" } else { "uint64_t hash; " };
            let _ = writeln!(self.types, "struct {name} {{ {hash}{ck} k; {cv} v; }};");
        }
        Some((name, k, v))
    }

    /// Whether hashing a key is as cheap as reading its hash from memory
    fn plain_key(&self, k: Ty) -> bool {
        matches!(self.kind(k), TyKind::Int(_) | TyKind::Bool | TyKind::Char)
    }

    /// The function that hashes the key of an entry again, if entries don't
    /// have their hash
    fn rehash(&mut self, e: &str, k: Ty) -> String {
        if !self.plain_key(k) {
            return "0".into();
        }
        let name = format!("hash_{e}");
        if self.wrapped.insert(name.clone()) {
            let hash = self.hash_at(&format!("((const struct {e}*)e)->k"), k, "ae_seed[0]");
            let _ = writeln!(self.heads, "static uint64_t {name}(const void* e);");
            let _ = writeln!(self.code, "static uint64_t {name}(const void* e) {{ return {hash}; }}");
        }
        name
    }

    fn slot(&mut self, t: Ty) -> Option<(String, Ty)> {
        let of = self.std_args(t, "Pool")?[0];
        let name = format!("Slot{}", of.0);
        if self.wrapped.insert(name.clone()) {
            let c = self.c(of);
            let _ = writeln!(self.types, "struct {name} {{ uint32_t generation; bool live; {c} v; }};");
        }
        Some((name, of))
    }

    /// The function that looks for a key: it gives the entry or null.
    fn finder(&mut self, t: Ty) -> Option<(String, String, Ty, Ty)> {
        let (e, k, v) = self.entry(t)?;
        let name = format!("find_{e}");
        if self.wrapped.insert(name.clone()) {
            let (c, equal) = (self.c(k), self.equal_at("e->k", "(*k)", k));
            let hash = self.hash_at("(*k)", k, "ae_seed[0]");
            let head = format!("static struct {e}* {name}(ae_map* m, {c}* k, uint64_t* hash)");
            let same = if self.plain_key(k) { "" } else { "e->hash == h && " };
            let _ = writeln!(self.heads, "{head};");
            let _ = writeln!(
                self.code,
                "{head} {{\n    uint64_t h = {hash};\n    *hash = h;\n    ae_table* t = m->table;\n    if (!t) return 0;\n    \
                 for (size_t i = (h >> 7) & t->mask;; i = (i + 1) & t->mask) {{\n        uint32_t n = t->index[i];\n        \
                 if (!n) return 0;\n        if ((n ^ (uint32_t)(h >> 32)) & ~(uint32_t)t->mask) continue;\n        n &= (uint32_t)t->mask;\n        struct {e}* e = (struct {e}*)t->entries + (n - 1);\n        \
                 if ({same}!ae_gone(t, n - 1) && {equal}) return e;\n    }}\n}}"
            );
        }
        Some((name, e, k, v))
    }

    // ---- Generators -------------------------------------------------------

    /// Creates a generator that has some fields. `next` stores an item in
    /// `out`; both see the fields as `g->name`.
    fn new_generator(&mut self, fields: &str, start: &str, next: &str, end: &str, owned: &str) -> String {
        let g = self.fresh("Gen");
        let _ = writeln!(self.types, "struct {g} {{ ae_gen head; ae_region* amb; const char* at; {fields} }};");
        let _ = writeln!(self.heads, "static bool next_{g}(ae_gen* head, void* out);");
        let here = self.at();
        let next = next.replace(&here, "at");
        let _ = writeln!(
            self.code,
            "static bool next_{g}(ae_gen* head, void* out) {{\n    struct {g}* g = (void*)head;\n    \
             ae_region* amb = g->amb; const char* at = g->at; (void)amb; (void)at;\n    {next}\n}}"
        );
        let end = if end.is_empty() {
            "0".to_string()
        } else {
            let _ = writeln!(self.heads, "static void end_{g}(ae_gen* head);");
            let _ = writeln!(self.code, "static void end_{g}(ae_gen* head) {{ struct {g}* g = (void*)head; {end} }}");
            format!("end_{g}")
        };
        format!(
            "struct {g}* g = ae_new_gen(sizeof *g, next_{g}, {end}, {owned}); g->amb = amb; g->at = at; {start} return (ae_gen*)g;"
        )
    }

    fn elements(&mut self, slice: &str, elem: Ty) -> String {
        let c = self.c(elem);
        self.new_generator(
            "ae_slice s; size_t i;",
            &format!("g->s = {slice};"),
            &format!("if (g->i >= g->s.len) return false; *({c}*)out = (({c}*)g->s.ptr)[g->i++]; return true;"),
            "",
            "false",
        )
    }

    /// Turns a range or a sequence into a generator.
    pub(super) fn generator_from(&mut self, from: Ty) -> Option<String> {
        let (e, t) = self.peel("v".into(), from);
        if let Some(a) = self.std_args(t, "Range") {
            let c = self.c(a[0]);
            let most = wide(self.int(a[0]).map_or(i128::MAX, IntTy::max));
            return Some(format!("return ae_count_up({e}, sizeof({c}), {most}, at);"));
        }
        if matches!(self.kind(t), TyKind::Array(..)) {
            return None;
        }
        let (slice, elem) = (self.slice_of(&e, t)?, self.element(t)?);
        Some(format!("ae_region* amb = 0; {}", self.elements(&slice, elem)))
    }

    fn items(&mut self, e: &str, t: Ty) -> Option<Items> {
        if let TyKind::Adt(_, args) = self.kind(t).clone()
            && self.is_generator(t)
        {
            let c = self.c(args[0]);
            let start = format!("ae_gen* g = {e}; {c} v_; ");
            return Some(Items { ty: args[0], c, start, head: "while (ae_next(g, &v_))", v: "v_", owned: "g->owned" });
        }
        let ty = self.element(t)?;
        let (c, s) = (self.c(ty), self.slice_of(e, t)?);
        let start = format!("ae_slice s = {s}; {c} *p_ = s.ptr, *end_ = p_ + s.len; ");
        Some(Items { ty, c, start, head: "for (; p_ < end_; p_++)", v: "(*p_)", owned: "false" })
    }

    /// Stores something that is only looked at. It is copied if someone will
    /// clean up the new one but not the old one.
    fn keep(&mut self, to: &str, e: &str, t: Ty, owned: &str, view: bool) -> String {
        if view || owned == "true" || !self.drops(t) {
            return format!("{to} = {e}; ");
        }
        let copy = self.copy_at(to, e, t);
        if owned == "false" { copy } else { format!("if ({owned}) {to} = {e}; else {{ {copy}}} ") }
    }

    /// Cleans up an item that nobody wants.
    fn discard(&mut self, e: &str, t: Ty, owned: &str) -> String {
        let drop = self.drop_at(e, t);
        match owned {
            _ if drop.is_empty() || owned == "false" => String::new(),
            "true" => drop,
            _ => format!("if ({owned}) {{ {drop}}} "),
        }
    }

    // ---- Files ------------------------------------------------------------

    /// An ability of the library that isn't in the prelude
    fn std_ability(&self, name: &str) -> Option<AbilityId> {
        (0..self.p.abilities.len() as u32).map(AbilityId).find(|a| {
            let info = self.p.ability(*a);
            &*info.name == name && self.p.module(info.env.module).interface
        })
    }

    fn io_error(&mut self) -> Option<Ty> {
        let f = *self.p.ability(self.std_ability("Reader")?).fns.get("read")?;
        self.p.func(f).sig.errors
    }

    /// Calls a method of `Reader` or `Writer`. It gives the code and the
    /// type of the result, which can fail with an `io.Error`.
    fn io_call(&mut self, ability: &str, name: &str, t: Ty, ok: Ty, args: &[&str]) -> Option<(String, String)> {
        let a = self.std_ability(ability)?;
        let f = *self.p.ability(a).fns.get(name)?;
        let from = self.function(f, &[(self.p.ability(a).self_param, t)].into()).sig.result;
        let error = self.io_error()?;
        let to = self.p.types.make(TyKind::Fallible(ok, error));
        let call = self.method_call(f, t, args);
        Some((self.convert(call, from, to), self.c(to)))
    }

    /// Returns the error that `errno` stands for.
    fn system_error(kind: &str) -> String {
        format!(
            "{{ int e_ = errno; $R r_ = {{}}; r_.failed = true; r_.u.error.tag = {kind}(e_); \
             if (r_.u.error.tag == 5) r_.u.error.u.v5.f0 = e_; return r_; }}"
        )
    }

    /// The function that writes out the buffer of a `BufWriter`. It returns
    /// false after storing an error.
    fn buffer_out(&mut self, t: Ty) -> Option<String> {
        let TyKind::Adt(_, args) = self.kind(t).clone() else { return None };
        let name = format!("write_out_{}", t.0);
        if self.wrapped.insert(name.clone()) {
            let error = self.io_error()?;
            let (c, e) = (self.c(t), self.c(error));
            let head = format!("static bool {name}(ae_region* amb, const char* at, {c}* b, {e}* error)");
            let _ = writeln!(self.heads, "{head};");
            let body = if self.std_name(args[0]).as_deref() == Some("File") {
                "bool good = ae_write_file(b->to, ae_text(&b->buffer)); int e = errno; b->buffer.len = 0; \
                 if (!good) { error->tag = ae_io_kind(e); if (error->tag == 5) error->u.v5.f0 = e; } return good;"
                    .to_string()
            } else {
                let (call, r) = self.io_call("Writer", "write_all", args[0], Ty::UNIT, &["b->to", "s"])?;
                let call = call.replace(&self.at(), "at");
                format!(
                    "ae_vec all = b->buffer; b->buffer = (ae_vec){{0}}; ae_slice s = ae_text(&all); {r} r = {call}; \
                     ae_free_vec(&all); if (r.failed) *error = r.u.error; return !r.failed;"
                )
            };
            let _ = writeln!(self.code, "{head} {{\n    if (!b->buffer.len) return true;\n    {body}\n}}");
        }
        Some(name)
    }

    /// The function that reads more into the buffer of a `BufReader`. It
    /// tells how many bytes there were, or returns false after an error.
    fn buffer_in(&mut self, t: Ty) -> Option<String> {
        let TyKind::Adt(_, args) = self.kind(t).clone() else { return None };
        let name = format!("read_in_{}", t.0);
        if self.wrapped.insert(name.clone()) {
            let error = self.io_error()?;
            let (c, e) = (self.c(t), self.c(error));
            let head = format!("static bool {name}(ae_region* amb, const char* at, {c}* b, {e}* error, size_t* more)");
            let _ = writeln!(self.heads, "{head};");
            let start = "ae_vec* v = &b->buffer; if (b->from) { memmove(v->data, (char*)v->data + b->from, v->len - b->from); \
                         v->len -= b->from; b->from = 0; } ";
            let body = if self.std_name(args[0]).as_deref() == Some("File") {
                "ae_reserve(v, 1 << 16, 1); ssize_t n = read(b->to, (char*)v->data + v->len, 1 << 16); \
                 if (n < 0) { int e = errno; error->tag = ae_io_kind(e); if (error->tag == 5) error->u.v5.f0 = e; return false; } \
                 *more = (size_t)n; v->len += *more; return true;"
                    .to_string()
            } else {
                let size = self.p.types.make(TyKind::Int(IntTy { bits: 0, signed: false, overflow: Overflow::Trap }));
                let (call, r) = self.io_call("Reader", "read", args[0], size, &["b->to", "s"])?;
                let call = call.replace(&self.at(), "at");
                format!(
                    "ae_reserve(v, 4096, 1); ae_slice s = {{(char*)v->data + v->len, 4096}}; memset(s.ptr, 0, 4096); {r} r = {call}; \
                     if (r.failed) {{ *error = r.u.error; return false; }} \
                     *more = r.u.ok < 4096 ? r.u.ok : 4096; v->len += *more; return true;"
                )
            };
            let _ = writeln!(self.code, "{head} {{\n    {start}{body}\n}}");
        }
        Some(name)
    }

    fn file(&mut self, owner: &str, name: &str, call: &Call) -> Option<String> {
        let bad = Self::system_error("ae_io_kind");
        let done = |test: &str| format!("if (!{test}) {bad} return ($R){{}};");
        Some(match (owner, name) {
            ("File", "open") => format!("int fd = ae_open($0, ae_modes[$1.tag]); if (fd < 0) {bad} {}", good("fd")),
            ("File", "create") => format!("int fd = ae_open($0, ae_modes[1]); if (fd < 0) {bad} {}", good("fd")),
            (_, "read") => format!("ae_vec all = {{0}}; if (!ae_read_path($0, &all)) {bad} {}", good("all")),
            (_, "read_text") => format!(
                "ae_vec all = {{0}}; if (!ae_read_path($0, &all)) {bad} \
                 if (!ae_is_text(ae_text(&all))) {{ ae_free_vec(&all); errno = 0; {bad} }} {}",
                good("all")
            ),
            (_, "write") => done("ae_write_path($0, $1)"),
            (_, "write_atomic") => done("ae_write_atomic($0, $1)"),
            (_, "remove") => done("ae_unlink($0)"),
            (_, "exists") => "return ae_exists($0);".into(),
            ("BufReader" | "BufWriter", "new") => "$R r_ = {}; r_.to = $0; return r_;".into(),
            ("BufReader", "lines") => {
                let TyKind::Adt(_, item) = self.kind(call.r).clone() else { return None };
                let (c, r, read) = (self.c(call.t[0]), self.c(item[0]), self.buffer_in(call.t[0])?);
                self.new_generator(
                    &format!("{c}* b; ae_vec fixed;"),
                    "g->b = &$0;",
                    &format!(
                        "{r}* o = out; *o = ({r}){{}}; ae_vec* v = &g->b->buffer; size_t seen = 0, end; while (true) {{ \
                         ae_slice s = ae_part(ae_text(v), g->b->from, v->len); end = ae_find(s, (ae_slice){{\"\\n\", 1}}, seen); \
                         if (end != AE_NONE) break; seen = s.len; size_t more; \
                         if (!{read}(amb, at, g->b, &o->u.error, &more)) {{ o->failed = true; return true; }} if (!more) break; }} \
                         ae_slice s = ae_part(ae_text(v), g->b->from, v->len); if (end == AE_NONE && !s.len) return false; \
                         g->b->from += end == AE_NONE ? s.len : end + 1; if (end != AE_NONE) {{ s.len = end; \
                         if (end && ((char*)s.ptr)[end - 1] == '\\r') s.len--; }} \
                         if (!ae_is_text(s)) {{ ae_free_vec(&g->fixed); g->fixed = ae_lossy(s); s = ae_text(&g->fixed); }} \
                         o->u.ok = s; return true;"
                    ),
                    "ae_free_vec(&g->fixed);",
                    "false",
                )
            }
            ("BufWriter", "write_fmt") => {
                let (s, full) = (self.slice_of("$1", call.t[1])?, self.buffer_full(call.t[0])?);
                format!("ae_slice s = {s}; ae_put(&$0.buffer, s.ptr, s.len); {full}return ($R){{}};")
            }
            _ => return None,
        })
    }

    /// Writes out a buffer that has become large.
    fn buffer_full(&mut self, t: Ty) -> Option<String> {
        let write = self.buffer_out(t)?;
        Some(format!("if ($0.buffer.len > 1 << 16) {{ $R r_ = {{}}; if (!{write}(amb, at, &$0, &r_.u.error)) {{ r_.failed = true; return r_; }} }} "))
    }

    fn reader_or_writer(&mut self, name: &str, call: &Call) -> Option<String> {
        let t = call.t[0];
        let bad = Self::system_error("ae_io_kind");
        let file = match self.std_name(t).as_deref() {
            Some("File") => true,
            Some("BufReader" | "BufWriter") => false,
            _ => return None,
        };
        Some(match name {
            "read" if file => format!("ssize_t n = read($0, $1.ptr, $1.len); if (n < 0) {bad} {}", good("(size_t)n")),
            "read" => {
                let read = self.buffer_in(t)?;
                format!(
                    "size_t more; if ($0.from == $0.buffer.len) {{ $R r_ = {{}}; \
                     if (!{read}(amb, at, &$0, &r_.u.error, &more)) {{ r_.failed = true; return r_; }} }} \
                     size_t n = $0.buffer.len - $0.from; if (n > $1.len) n = $1.len; \
                     if (n) memcpy($1.ptr, (char*)$0.buffer.data + $0.from, n); $0.from += n; {}",
                    good("n")
                )
            }
            "write" if file => format!("ssize_t n = write($0, $1.ptr, $1.len); if (n < 0) {bad} {}", good("(size_t)n")),
            "write_all" if file => format!("if (!ae_write_file($0, $1)) {bad} return ($R){{}};"),
            "flush" if file => "return ($R){};".into(),
            "write" => format!("ae_put(&$0.buffer, $1.ptr, $1.len); {}{}", self.buffer_full(t)?, good("$1.len")),
            "write_all" => format!("ae_put(&$0.buffer, $1.ptr, $1.len); {}return ($R){{}};", self.buffer_full(t)?),
            "flush" => {
                let write = self.buffer_out(t)?;
                format!("$R r_ = {{}}; if (!{write}(amb, at, &$0, &r_.u.error)) r_.failed = true; return r_;")
            }
            _ => return None,
        })
    }

    // ---- Tasks ------------------------------------------------------------

    fn task(&mut self, owner: &str, name: &str, call: &Call) -> Option<String> {
        // Of something with a type inside: the first one
        let inner = |g: &Self, t: Ty| match g.kind(t) {
            TyKind::Adt(_, args) => args.first().copied(),
            _ => None,
        };
        let first = call.t.first().and_then(|t| inner(self, *t));
        let item = first.map(|t| self.c(t)).unwrap_or_default();
        let gone = first.map(|t| self.drop_at("$1", t)).unwrap_or_default();
        Some(match (owner, name) {
            ("Task", "join") => "while (!$0->done) if (!ae_wait(&$0->finished, AE_NEVER, at)) { ae_release($0, at, true); return ($R){}; } \
                 if (!$0->has) ae_trap(at, \"this task was cancelled, so it has no result\"); \
                 $R r_ = {}; memcpy(&r_, $0->result, sizeof r_); $0->has = false; ae_release($0, at, true); return r_;"
                .into(),
            ("Task", "cancel") => "ae_cancel($0); return ($R){};".into(),
            ("std.thread", "run") => {
                let kind = self.task_kind(inner(self, call.r)?);
                format!("return ae_run_job(&{kind}, $1, $0, at);")
            }
            ("std.thread", _) => "return ae_job_is_cancelled();".into(),
            ("Job", "take") => "$R r_ = {}; if (ae_take_result($0, &r_.u.v1.f0)) r_.tag = 1; return r_;".into(),
            ("Job", "join") => "if (!ae_join_job($0, at)) { ae_leave_job($0); return ($R){}; } \
                 $R r_ = {}; bool there = ae_take_result($0, &r_); ae_leave_job($0); \
                 if (!there) ae_trap(at, \"this job was cancelled or its result was taken, so there is nothing to join\"); return r_;"
                .into(),
            ("Job", "cancel") => "ae_cancel_job($0); return ($R){};".into(),
            ("std.task", _) => {
                let of = inner(self, first?)?;
                let TyKind::Fallible(ok, _) = *self.kind(of) else { return None };
                let (c, v) = (self.c(of), self.c(ok));
                let (all, one) = (self.drop_at("x_", of), self.drop_at("y_[i]", ok));
                let clean = if one.is_empty() { one } else { format!("{v}* y_ = all.data; for (size_t i = 0; i < all.len; i++) {{ {one}}} ") };
                format!(
                    "ae_task** x = $0.data; bool failed; $R r_ = {{}}; ae_vec all = {{0}}; \
                     bool good = ae_wait_for(x, $0.len, &failed, at); ae_reserve(&all, $0.len, sizeof({v})); \
                     for (size_t i = 0; good && i < $0.len; i++) {{ \
                     if (!x[i]->has) {{ if (failed) continue; ae_trap(at, \"one of these tasks was cancelled, so it has no result\"); }} \
                     {c} x_; memcpy(&x_, x[i]->result, sizeof x_); x[i]->has = false; \
                     if (x_.failed && !r_.failed) {{ r_.failed = true; r_.u.error = x_.u.error; }} \
                     else if (failed) {{ {all}}} else (({v}*)all.data)[all.len++] = x_.u.ok; }} \
                     for (size_t i = 0; i < $0.len; i++) ae_release(x[i], at, true); ae_free_vec(&$0); \
                     if (good && !r_.failed) r_.u.ok = all; else {{ {clean}ae_free_vec(&all); }} return r_;"
                )
            }
            ("Mutex" | "RwLock", "new") => "$R r_ = {}; r_.v = $0; return r_;".into(),
            ("Mutex" | "RwLock", _) => {
                let TyKind::Fn(_, to) = *self.kind(call.t[1]) else { return None };
                let value = self.call_directly("$1", call.t[1], &["$0.v"]);
                let copy = self.keep("n_", "o_", to, "!ae_views($1)", call.view);
                format!(
                    "if (!ae_hold(&$0.held, &$0.waiting, at)) return ($R){{}}; \
                     $R o_ = {value}, n_ = o_; ae_let_loose(&$0.held, &$0.waiting); \
                     if (ae_unwinding) return o_; {copy}return n_;"
                )
            }
            ("Channel", _) => {
                let room = if name == "bounded" { "$0" } else { "SIZE_MAX" };
                format!("ae_channel* c = ae_new_channel({room}); return ($R){{c, c}};")
            }
            ("Sender", "send") => format!(
                "while (!$0->closed && ae_waiting($0) >= $0->room) \
                 if (!ae_wait(&$0->senders, AE_NEVER, at)) {{ {gone}return ($R){{}}; }} \
                 if ($0->closed) {{ {gone}{FAIL} }} *({item}*)ae_put_item($0, sizeof({item})) = $1; return ($R){{}};"
            ),
            ("Sender", "close") => "ae_close_channel($0); return ($R){};".into(),
            ("Receiver", _) => {
                let wait = match name {
                    "recv" => format!("while (!$0->closed && !ae_waiting($0)) if (!ae_wait(&$0->receivers, AE_NEVER, at)) {NONE} "),
                    _ => String::new(),
                };
                format!("{wait}if (!ae_waiting($0)) {NONE} {}", some(&format!("*({item}*)ae_take_item($0, sizeof({item}))")))
            }
            ("SpscRing", "new") => "$R r_; r_.busy = (ae_lock){0}; r_.from = r_.len = 0; return r_;".into(),
            ("SpscRing", "push_or_drop") => {
                let n = "(sizeof $0.a / sizeof *$0.a)";
                format!(
                    "ae_take_lock(&$0.busy); if ($0.len < {n}) {{ $0.a[($0.from + $0.len++) % {n}] = $1; ae_give_lock(&$0.busy); }} \
                     else {{ ae_give_lock(&$0.busy); {gone}}} return ($R){{}};"
                )
            }
            ("SpscRing", "pop") => format!(
                "ae_take_lock(&$0.busy); if (!$0.len) {{ ae_give_lock(&$0.busy); {NONE} }} {item} x_ = $0.a[$0.from]; \
                 $0.from = ($0.from + 1) % (sizeof $0.a / sizeof *$0.a); $0.len--; ae_give_lock(&$0.busy); {}",
                some("x_")
            ),
            ("SpscRing", "is_empty") => "ae_take_lock(&$0.busy); bool r_ = $0.len == 0; ae_give_lock(&$0.busy); return r_;".into(),
            ("ThreadPerCore" | "WorkStealing", _) => format!("return {};", self.call_directly("$1", call.t[1], &[])),
            ("Local", _) => format!("return {};", self.call_directly("$0", call.t[0], &[])),
            _ => return None,
        })
    }

    /// `with_timeout`: the call and everything in it stops when the time is
    /// up, and an error is the result.
    fn limited(&mut self, call: &Call) -> Option<String> {
        let TyKind::Fallible(_, e) = *self.kind(call.r) else { return None };
        let a = self.std_ability("TimeLimit")?;
        let f = *self.p.ability(a).fns.get("timed_out")?;
        let error = self.method_call(f, e, &[]);
        let value = self.call_directly("$1", call.t[1], &[]);
        Some(format!(
            "int64_t now = ae_now(), end; if (__builtin_add_overflow(now, $0 < 0 ? 0 : $0, &end)) end = AE_NEVER - 1; \
             ae_limit limit = {{end, ae_current->limits, ae_current->scopes}}; ae_current->limits = &limit; \
             $R r_ = {value}; ae_current->limits = limit.outer; \
             if (ae_unwinding && ae_current->stop_at == &limit) {{ ae_unwinding = false; r_ = ($R){{}}; r_.failed = true; r_.u.error = {error}; }} \
             return r_;"
        ))
    }

    fn network(&mut self, owner: &str, name: &str, call: &Call) -> Option<String> {
        let bad = Self::system_error("ae_net_kind");
        let stop = "if (ae_unwinding) return ($R){};";
        Some(match (owner, name) {
            ("SocketAddr", "parse") => {
                format!("ae_address a_; if (!ae_parse_address($0, &a_)) {{ $R r_ = {{}}; r_.failed = true; r_.u.error.tag = 4; return r_; }} {}", good("a_"))
            }
            ("TcpStream", "connect") => {
                format!("int s = ae_connect((ae_slice){{$0.a, $0.len}}, at); {stop} if (s < 0) {bad} {}", good("s"))
            }
            ("TcpStream", "read") => format!("ssize_t n = ae_receive($0, $1, at); {stop} if (n < 0) {bad} {}", good("(size_t)n")),
            ("TcpStream", "write") => format!("ssize_t n = ae_send($0, $1, at); {stop} if (n < 0) {bad} {}", good("(size_t)n")),
            ("TcpStream", "write_all") => format!("bool good = ae_send_all($0, &$1, 1, at); {stop} if (!good) {bad} return ($R){{}};"),
            ("TcpStream", "write_vectored") => {
                format!("bool good = ae_send_all($0, $1.ptr, $1.len, at); {stop} if (!good) {bad} return ($R){{}};")
            }
            // The three ways are in the same order in C.
            ("TcpStream", "shutdown") => format!("if (shutdown($0, $1.tag)) {bad} return ($R){{}};"),
            ("TcpListener", "bind") => {
                let _ = call;
                format!("int s = ae_listen((ae_slice){{$0.a, $0.len}}, $1); if (s < 0) {bad} {}", good("s"))
            }
            ("TcpListener", "accept") => format!("int s = ae_accept($0, at); {stop} if (s < 0) {bad} {}", good("s")),
            _ => return None,
        })
    }

    // ---- Abilities --------------------------------------------------------

    fn of_ability(&mut self, ability: &str, name: &str, call: &Call) -> Option<String> {
        use BinaryOp::*;
        let t = *call.t.first().unwrap_or(&call.r);
        let op = match (ability, name) {
            ("Reader" | "Writer", _) => return self.reader_or_writer(name, call),
            // Of the errors in the library, only `net.Error` has it.
            ("TimeLimit", _) => return Some("return ($R){.tag = 2};".into()),
            ("Eq", "eq") => return Some(format!("return {};", self.equal_at("$0", "$1", t))),
            ("Ord", "cmp") => return Some(format!("return ($R){{.tag = {} + 1}};", self.compare_at("$0", "$1", t))),
            ("Ord", "max" | "min") => {
                let compare = self.compare_at("$1", "$0", t);
                let test = if name == "max" { ">=" } else { "<" };
                let (a, b) = (self.keep("r_", "$1", t, "false", call.view), self.keep("r_", "$0", t, "false", call.view));
                return Some(format!("$R r_; if ({compare} {test} 0) {{ {a}}} else {{ {b}}} return r_;"));
            }
            ("Add", _) => Add,
            ("Sub", _) => Sub,
            ("Mul", _) => Mul,
            ("Div", _) => Div,
            ("Rem", _) => Rem,
            ("BitAnd", _) => BitAnd,
            ("BitOr", _) if matches!(self.kind(t), TyKind::Adt(..)) && self.distinct(t).is_none() => {
                // Sets of flags: the upper bit says that the others are one.
                return Some("return ($R){.tag = 128 | ae_flags($0.tag) | ae_flags($1.tag)};".into());
            }
            ("BitOr", _) => BitOr,
            ("BitXor", _) => BitXor,
            ("Neg", _) => return Some(format!("return {};", self.negate("$0", t))),
            ("Default", _) => return Some(format!("$R r_; {}(&r_); return r_;", self.glue(Glue::Default, call.r))),
            ("Display", "fmt") => return Some(format!("{}return ($R){{}};", self.display_at("$0", t, "a1"))),
            _ => return None,
        };
        Some(format!("return {};", self.binary(op, "$0", "$1", t, t, t)))
    }

    // ---- Functions and methods --------------------------------------------

    fn function_body(&mut self, owner: &str, name: &str, call: &Call, map: &Map) -> Option<String> {
        match owner {
            "core.prelude" | "core.arch" | "core.mem" | "core.ptr" | "std.env" | "std.log" | "std.time" | "std.os.posix" => {
                self.plain(owner, name, call, map)
            }
            "std.task" | "std.thread" | "Task" | "Job" | "Channel" | "Sender" | "Receiver" | "Mutex" | "RwLock" | "SpscRing"
            | "ThreadPerCore" | "WorkStealing" | "Local" => self.task(owner, name, call),
            "SocketAddr" | "TcpStream" | "TcpListener" => self.network(owner, name, call),
            "std.fs" | "File" | "BufReader" | "BufWriter" => self.file(owner, name, call),
            "Integer" => self.integer(name, call),
            "Float" => self.float(name, call),
            "char" | "str" | "String" | "FixedString" | "Formatter" => self.text(owner, name, call),
            "Option" => self.optional(name, call),
            "slice" => self.slice(name, call),
            "Generator" | "Stream" => self.generator(name, call),
            "Vec" => self.vector(name, call),
            "Map" | "Set" => self.map(owner, name, call),
            "Pool" => self.pool(name, call),
            "simd" | "mask" => self.lanes(name, call),
            "Own" | "Region" | "RegionCell" | "Atomic" | "Volatile" | "pointer" => self.memory(owner, name, call),
            "Duration" | "Instant" => Some(
                match (owner, name) {
                    ("Duration", "as_millis") => "return (uint64_t)($0 / 1000000);",
                    ("Duration", "as_secs_f64") => "return (double)$0 / 1e9;",
                    ("Instant", "now") => "return ae_now();",
                    ("Instant", "elapsed") => "return ae_now() - $0;",
                    _ => return None,
                }
                .into(),
            ),
            _ => None,
        }
    }

    fn plain(&mut self, owner: &str, name: &str, call: &Call, map: &Map) -> Option<String> {
        let t = call.t.first().copied();
        // The type that a function such as `size_of` is about
        let mut of = || map.values().next().map(|t| self.c(*t));
        Some(match (owner, name) {
            ("core.prelude", "print" | "eprint") => {
                let to = if name == "print" { "ae_print" } else { "ae_print_error" };
                if t? == Ty::STR {
                    return Some(format!("{to}($0); return ($R){{}};"));
                }
                let put = self.display_at("$0", t?, "&b_");
                format!("ae_vec b_ = {{0}}; {put}{to}(ae_text(&b_)); ae_free_vec(&b_); return ($R){{}};")
            }
            ("core.prelude", "assert") => "if (AE_UNLIKELY(!$0)) ae_trap(at, \"this assertion doesn't hold\"); return ($R){};".into(),
            ("core.prelude", "panic") => "ae_trap(at, \"%.*s\", (int)$0.len, (char*)$0.data);".into(),
            ("core.prelude", "drop") => format!("{}return ($R){{}};", self.drop_at("$0", t?)),
            ("core.prelude", "parse") => {
                let TyKind::Fallible(to, _) = *self.kind(call.r) else { return None };
                self.parse(to)?
            }
            ("core.prelude", "zip") => {
                let (x, y) = (self.items("$0", call.t[0])?, self.items("$1", call.t[1])?);
                let TyKind::Adt(_, pair) = self.kind(call.r).clone() else { return None };
                let (c, a, b) = (self.c(pair[0]), x.c, y.c);
                let next = self.fresh("next_zip");
                let _ = writeln!(self.heads, "static bool {next}(ae_gen* head, void* out);");
                let _ = writeln!(
                    self.code,
                    "static bool {next}(ae_gen* head, void* out) {{\n    ae_zip* g = (void*)head; \
                     if (g->i >= g->part[0].len || g->i >= g->part[1].len) return false; {c}* o = out; \
                     o->f0 = (({a}*)g->part[0].ptr)[g->i]; o->f1 = (({b}*)g->part[1].ptr)[g->i++]; return true;\n}}"
                );
                format!("return ae_new_zip($0, $1, sizeof({a}), sizeof({b}), {next});")
            }
            ("core.arch", "spin_hint") => "ae_yield(at); return ($R){};".into(),
            ("core.mem", "size_of") => format!("return sizeof({});", of()?),
            ("core.mem", "align_of") => format!("return _Alignof({});", of()?),
            ("core.mem", "take") => format!("$R r_ = $0; {}(&$0); return r_;", self.glue(Glue::Default, t?)),
            ("core.mem", "replace") => "$R r_ = $0; $0 = $1; return r_;".into(),
            ("core.mem", "swap") => format!("{} t_ = $0; $0 = $1; $1 = t_; return ($R){{}};", self.c(t?)),
            ("core.ptr", "from_address") => "return (void*)$0;".into(),
            ("core.ptr", "of") => "return (void*)&$0;".into(),
            ("core.ptr", "text") => {
                "char* p_ = ae_not_null($0, at); return ae_lossy((ae_slice){p_, strlen(p_)});".into()
            }
            ("std.env", "args") => self.new_generator(
                "int i;",
                "",
                "if (g->i >= ae_argc) return false; char* s = ae_argv[g->i++]; *(ae_slice*)out = (ae_slice){s, strlen(s)}; return true;",
                "",
                "false",
            ),
            ("std.env", "get") => format!(
                "char* n = strndup($0.ptr, $0.len); char* v = getenv(n); ae_free(n); if (!v) {NONE} {}",
                some("((ae_slice){v, strlen(v)})")
            ),
            ("std.log", _) => format!(
                "ae_vec b_ = {{0}}; ae_put(&b_, \"[{name}] \", {}); ae_put(&b_, $0.data, $0.len); ae_print_error(ae_text(&b_)); \
                 ae_free_vec(&b_); return ($R){{}};",
                name.len() + 3
            ),
            ("std.time", "sleep") => "ae_sleep($0, at); return ($R){};".into(),
            ("std.time", "with_timeout") => self.limited(call)?,
            ("std.os.posix", "mmap") => format!(
                "static const int how[] = {{PROT_NONE, PROT_READ, PROT_READ | PROT_WRITE, PROT_READ | PROT_EXEC}}; \
                 void* p = mmap($0, $1, how[$2.tag], ae_map_flags(ae_flags($3.tag)), -1, 0); \
                 if (p == MAP_FAILED) {{ $R r_ = {{.failed = true}}; int e = errno; memcpy(&r_.u.error, &e, sizeof e); return r_; }} {}",
                good("p")
            ),
            ("std.os.posix", "wait_readable") => "return ae_wait_files($0, $1, at);".into(),
            ("std.os.posix", "munmap") => {
                "if (munmap($0, $1)) { $R r_ = {.failed = true}; int e = errno; memcpy(&r_.u.error, &e, sizeof e); return r_; } return ($R){};"
                    .into()
            }
            _ => return None,
        })
    }

    fn parse(&mut self, to: Ty) -> Option<String> {
        let c = self.c(to);
        let (base, limits) = match *self.kind(to) {
            TyKind::Refined(b, lo, hi) => (b, Some((lo, hi))),
            _ => (to, None),
        };
        Some(match *self.kind(base) {
            TyKind::Int(i) => {
                let most = if i.bits == 128 && !i.signed { "~(u128)0".into() } else { format!("(u128){}", wide(i.max())) };
                let least = if i.bits == 128 { "(u128)1 << 127".into() } else { format!("(u128){}", wide(-i.min())) };
                let test = limits.map_or(String::new(), |(lo, hi)| format!(" || n < {} || n > {}", wide(lo), wide(hi)));
                format!("i128 n; if (!ae_parse_int($0, {}, {most}, {least}, &n){test}) {FAIL} {}", i.signed, good(&format!("({c})n")))
            }
            TyKind::Float(bits) => format!("double x; if (!ae_parse_float($0, &x, {})) {FAIL} {}", bits == 32, good(&format!("({c})x"))),
            TyKind::Bool => format!(
                "bool yes = ae_same($0, (ae_slice){{\"true\", 4}}); if (!yes && !ae_same($0, (ae_slice){{\"false\", 5}})) {FAIL} {}",
                good("yes")
            ),
            TyKind::Char => format!("size_t i = 0; uint32_t c = $0.len ? ae_decode($0.ptr, &i) : 0; if (!i || i != $0.len) {FAIL} {}", good("c")),
            _ => return None,
        })
    }

    // ---- Numbers ----------------------------------------------------------

    /// Keeps the bits that fit in the type.
    fn wrapped(&mut self, e: &str, t: Ty) -> Option<String> {
        let (i, c) = (self.int(t)?, self.c(t));
        let width = if i.bits == 0 { 64 } else { i.bits as u32 };
        Some(match stored_bits(i) - width {
            0 => format!("(({c})({e}))"),
            n => format!("(({c})(({c})(({c})({e}) << {n}) >> {n}))"),
        })
    }

    fn integer(&mut self, name: &str, call: &Call) -> Option<String> {
        let t = call.t[0];
        let (i, c) = (self.int(t)?, self.c(t));
        let width = if i.bits == 0 { 64 } else { i.bits as u32 };
        let unsigned = i.bits == 128 && !i.signed;
        // A type that has room for all results, except those of 128 bits
        let v = if unsigned { "u128" } else { "i128" };
        let (min, max) = (wide(i.min()), if unsigned { "~(u128)0".into() } else { wide(i.max()) });
        let outside = if unsigned { "false".to_string() } else { format!("v < {min} || v > {max}") };
        let bits = if width == 128 { "(u128)$0".to_string() } else { format!("((u128)$0 & (((u128)1 << {width}) - 1))") };
        let shown = self.p.show(t);
        let fitted = |g: &mut Self, what: &str, args: &str| -> Option<String> {
            let far = match i.overflow {
                Overflow::Trap => format!("ae_trap(at, \"{what} doesn't fit in `{shown}`\", {args})"),
                Overflow::Wrap => format!("return {}", g.wrapped("v", t)?),
                Overflow::Saturate => format!("return v < {min} ? {min} : {max}"),
            };
            Some(format!("if (AE_UNLIKELY({outside})) {far}; return ({c})v;"))
        };
        let (verb, op) = name.split_once('_').unwrap_or((name, ""));
        let sum = |bad: &str| format!("{v} v; bool bad = __builtin_{op}_overflow($0, $1, &v); {bad}");
        Some(match (verb, name) {
            ("truncate" | "wrap", _) => format!("return {};", self.wrapped("$0", call.r)?),
            ("narrow", _) => {
                let TyKind::Fallible(to, _) = *self.kind(call.r) else { return None };
                let (j, d) = (self.int(to)?, self.c(to));
                // Both limits are compared as the wider signed type.
                let above = if unsigned { "($0 >> 127) || " } else { "" };
                format!("i128 v = (i128)$0; if ({above}v < {} || v > {}) {FAIL} {}", wide(j.min()), wide(j.max()), good(&format!("({d})v")))
            }
            ("abs", _) if !i.signed => "return $0;".into(),
            ("abs", _) => {
                let rest = fitted(self, "abs(%s)", "AE_SHOW($0, true)")?;
                let low = if width == 128 {
                    format!("if (AE_UNLIKELY($0 == {min})) ae_trap(at, \"abs(%s) doesn't fit in `{shown}`\", AE_SHOW($0, true)); ")
                } else {
                    String::new()
                };
                format!("{low}i128 v = $0 < 0 ? -(i128)$0 : (i128)$0; {rest}")
            }
            ("pow", _) => {
                let args = format!("AE_SHOW($0, {}), (unsigned)$1", i.signed);
                let rest = fitted(self, "%s to the power of %u", &args)?;
                format!(
                    "i128 v; if (AE_UNLIKELY(!ae_power($0, $1, &v))) ae_trap(at, \"%s to the power of %u doesn't fit in `{shown}`\", {args}); {rest}"
                )
            }
            (_, "count_ones") => format!("return ae_ones({bits});"),
            (_, "leading_zeros") => format!("return ae_leading({bits}) - {};", 128 - width),
            (_, "trailing_zeros") => format!("uint32_t n = ae_trailing({bits}); return n < {width} ? n : {width};"),
            (_, "rotate_left" | "rotate_right") => {
                let by = if op == "left" { format!("$1 % {width}") } else { format!("({width} - $1 % {width}) % {width}") };
                let turned = self.wrapped(&format!("n ? b << n | b >> ({width} - n) : b"), t)?;
                format!("u128 b = {bits}; uint32_t n = {by}; return {turned};")
            }
            (_, "is_power_of_two") => "return $0 > 0 && ($0 & ($0 - 1)) == 0;".into(),
            ("checked", _) => sum(&format!("if (bad || {outside}) {NONE} {}", some(&format!("({c})v")))),
            ("wrapping", _) => {
                let symbol = match op {
                    "add" => "+",
                    "sub" => "-",
                    _ => "*",
                };
                format!("return {};", self.wrapped(&format!("(u128)$0 {symbol} (u128)$1"), t)?)
            }
            ("saturating", _) => {
                let far = match (op, i.signed) {
                    ("add", true) => format!("$1 < 0 ? {min} : {max}"),
                    (_, true) => format!("$1 < 0 ? {max} : {min}"),
                    ("add", _) => max.clone(),
                    _ => "0".into(),
                };
                sum(&format!("if (bad || {outside}) return {far}; return ({c})v;"))
            }
            _ => return None,
        })
    }

    fn float(&mut self, name: &str, _: &Call) -> Option<String> {
        let f = match name {
            "abs" => "fabs",
            "ln" => "log",
            "sqrt" | "floor" | "ceil" | "round" | "sin" | "cos" | "exp" => name,
            "pow" => return Some("return ($R)pow($0, $1);".into()),
            "mul_add" => return Some("return ($R)fma($0, $1, $2);".into()),
            "is_nan" => return Some("return $0 != $0;".into()),
            "max" => return Some("return ($R)fmax($0, $1);".into()),
            "min" => return Some("return ($R)fmin($0, $1);".into()),
            _ => return None,
        };
        Some(format!("return ($R){f}((double)$0);"))
    }

    // ---- Text -------------------------------------------------------------

    /// Makes `name` the text that an argument stands for.
    fn searched(&mut self, name: &str, call: &Call) -> Option<String> {
        if call.t[1] == Ty::CHAR {
            return Some(format!("char c_[4]; ae_slice {name} = {{c_, (size_t)ae_encode($1, c_)}}; "));
        }
        let (e, t) = self.peel("$1".into(), call.t[1]);
        Some(format!("ae_slice {name} = {}; ", self.slice_of(&e, t)?))
    }

    fn change_case(&mut self, upper: bool) -> &'static str {
        let name = if upper { "ae_upper" } else { "ae_lower" };
        if self.tables.insert(name) {
            let mut list = String::new();
            let mut count = 0;
            for c in (0..=0x10FFFFu32).filter_map(char::from_u32) {
                let to: Vec<char> = if upper { c.to_uppercase().collect() } else { c.to_lowercase().collect() };
                if to != [c] {
                    let to: Vec<String> = to.iter().map(|c| (*c as u32).to_string()).collect();
                    let _ = write!(list, "{{{},{}}},", c as u32, to.join(","));
                    count += 1;
                }
            }
            let _ = writeln!(self.types, "static const uint32_t {name}[{count}][4] = {{{list}}};");
        }
        name
    }

    fn text(&mut self, owner: &str, name: &str, call: &Call) -> Option<String> {
        if owner == "char" {
            #[rustfmt::skip]
            let (table, test): (&'static str, fn(char) -> bool) = match name {
                "is_digit" => return Some("return $0 >= '0' && $0 <= '9';".into()),
                "is_whitespace" => return Some("return ae_is_space($0);".into()),
                "len_utf8" => return Some("char b[4]; return (size_t)ae_encode($0, b);".into()),
                "to_digit" => return Some(format!(
                    "if ($1 < 2 || $1 > 36) ae_trap(at, \"the base must be from 2 to 36, not %u\", (unsigned)$1); \
                     uint32_t d = $0 >= '0' && $0 <= '9' ? $0 - '0' : ($0 | 32) >= 'a' && ($0 | 32) <= 'z' ? ($0 | 32) - 'a' + 10 : 99; \
                     if (d >= $1) {NONE} {}", some("d"))),
                "is_alphabetic" => ("ae_alphabetic", char::is_alphabetic),
                "is_alphanumeric" => ("ae_alphanumeric", char::is_alphanumeric),
                "is_uppercase" => ("ae_uppercase", char::is_uppercase),
                "is_lowercase" => ("ae_lowercase", char::is_lowercase),
                _ => return None,
            };
            if self.tables.insert(table) {
                self.ranges(table, test);
            }
            return Some(format!("return {table}($0);"));
        }
        // Of methods that only look at the text
        let s = call.t.first().and_then(|t| self.slice_of("$0", *t));
        let s = s.map(|s| format!("ae_slice s = {s}; ")).unwrap_or_default();
        let item = match self.kind(call.r).clone() {
            TyKind::Adt(_, args) if self.is_generator(call.r) => self.c(args[0]),
            _ => String::new(),
        };
        Some(match (owner, name) {
            ("str", "from_utf8") => format!("if (!ae_is_text($0)) {FAIL} {}", good("$0")),
            ("str", "is_empty") => "return $0.len == 0;".into(),
            ("str", "bytes") | (_, "as_str") => format!("{s}return s;"),
            ("str", "chars") => self.new_generator(
                "ae_slice s; size_t i;",
                "g->s = $0;",
                "if (g->i >= g->s.len) return false; *(uint32_t*)out = ae_decode(g->s.ptr, &g->i); return true;",
                "",
                "false",
            ),
            ("str", "char_indices") => self.new_generator(
                "ae_slice s; size_t i;",
                "g->s = $0;",
                &format!("if (g->i >= g->s.len) return false; {item}* o = out; o->f0 = g->i; o->f1 = ae_decode(g->s.ptr, &g->i); return true;"),
                "",
                "false",
            ),
            ("str", "lines") => self.new_generator(
                "ae_slice s; size_t i;",
                "g->s = $0;",
                "if (g->i >= g->s.len) return false; size_t from = g->i, end = ae_find(g->s, (ae_slice){\"\\n\", 1}, from); \
                 g->i = end == AE_NONE ? g->s.len : end + 1; if (end == AE_NONE) end = g->s.len; \
                 else if (end > from && ((char*)g->s.ptr)[end - 1] == '\\r') end--; \
                 *(ae_slice*)out = ae_part(g->s, from, end); return true;",
                "",
                "false",
            ),
            ("str", "split_whitespace") => self.new_generator(
                "ae_slice s; size_t i;",
                "g->s = $0;",
                "g->s = ae_trim(ae_part(g->s, g->i, g->s.len), true, false); g->i = 0; if (!g->s.len) return false; \
                 size_t end = 0; while (g->i < g->s.len) { end = g->i; if (ae_is_space(ae_decode(g->s.ptr, &g->i))) break; end = g->i; } \
                 *(ae_slice*)out = ae_part(g->s, 0, end); return true;",
                "",
                "false",
            ),
            ("str", "split") => {
                let pattern = self.searched("p", call)?;
                // The pattern may be gone before the last part is asked for.
                pattern
                    + &self.new_generator(
                        "ae_slice s; ae_vec p; size_t start, from; bool last;",
                        "g->s = $0; g->p = ae_owned_text(p);",
                        "if (g->last) return false; size_t at_ = ae_find(g->s, ae_text(&g->p), g->from); \
                         if (at_ == AE_NONE) { g->last = true; *(ae_slice*)out = ae_part(g->s, g->start, g->s.len); return true; } \
                         *(ae_slice*)out = ae_part(g->s, g->start, at_); g->start = g->from = at_ + g->p.len; \
                         if (!g->p.len) { if (at_ < g->s.len) ae_decode(g->s.ptr, &g->from); else g->from++; } return true;",
                        "ae_free_vec(&g->p);",
                        "false",
                    )
            }
            ("str", "split_once") => format!(
                "{}size_t i = ae_find($0, p, 0); if (i == AE_NONE) {NONE} $R r_ = {{}}; r_.tag = 1; \
                 r_.u.v1.f0.f0 = ae_part($0, 0, i); r_.u.v1.f0.f1 = ae_part($0, i + p.len, $0.len); return r_;",
                self.searched("p", call)?
            ),
            ("str", "find") => format!("{}size_t i = ae_find($0, p, 0); if (i == AE_NONE) {NONE} {}", self.searched("p", call)?, some("i")),
            ("str", "contains") => format!("{}return ae_find($0, p, 0) != AE_NONE;", self.searched("p", call)?),
            ("str", "starts_with") => format!("{}return ae_starts($0, p);", self.searched("p", call)?),
            ("str", "ends_with") => format!("{}return ae_ends($0, p);", self.searched("p", call)?),
            ("str", "strip_prefix") => {
                format!("{}if (!ae_starts($0, p)) {NONE} {}", self.searched("p", call)?, some("ae_part($0, p.len, $0.len)"))
            }
            ("str", "strip_suffix") => {
                format!("{}if (!ae_ends($0, p)) {NONE} {}", self.searched("p", call)?, some("ae_part($0, 0, $0.len - p.len)"))
            }
            ("str", "trim") => "return ae_trim($0, true, true);".into(),
            ("str", "trim_start") => "return ae_trim($0, true, false);".into(),
            ("str", "trim_end") => "return ae_trim($0, false, true);".into(),
            ("str", "eq_ignore_case") => "return ae_same_ignoring_case($0, $1);".into(),
            ("str", "to_uppercase" | "to_lowercase") => {
                let table = self.change_case(name == "to_uppercase");
                format!("return ae_change_case($0, {table}, sizeof {table} / sizeof *{table});")
            }
            ("str", "repeat") => {
                "size_t n; if (__builtin_mul_overflow($0.len, $1, &n)) n = SIZE_MAX / 2; ae_vec r_ = {0}; ae_reserve(&r_, n, 1); \
                 if ($0.len) for (size_t i = 0; i < $1; i++) ae_put(&r_, $0.ptr, $0.len); return r_;"
                    .into()
            }
            ("String", "new" | "with_capacity") | ("FixedString", "new") => {
                let room = if name == "with_capacity" { "ae_reserve(&r_, $0, 1); " } else { "" };
                format!("$R r_; r_.len = 0; {}{room}return r_;", if owner == "String" { "r_ = ($R){0}; " } else { "" })
            }
            ("String", "from") => "return ae_owned_text($0);".into(),
            ("String", "from_utf8") => format!("if (!ae_is_text(ae_text(&$0))) {{ ae_free_vec(&$0); {FAIL} }} {}", good("$0")),
            ("String", "from_utf8_lossy") => "return ae_lossy($0);".into(),
            ("String", "push") => "ae_put_char(&$0, $1); return ($R){};".into(),
            ("String" | "Formatter", "push_str" | "write_fmt" | "write") => {
                format!("ae_slice s = {}; ae_put(&$0, s.ptr, s.len); return ($R){{}};", self.slice_of("$1", call.t[1])?)
            }
            ("FixedString", "push_str" | "write_fmt") => format!(
                "ae_slice s = {}; if (AE_UNLIKELY(s.len > sizeof $0.a - $0.len)) \
                 ae_trap(at, \"%zu bytes don't fit in a `FixedString[%zu]`\", s.len + $0.len, sizeof $0.a); \
                 if (s.len) memcpy($0.a + $0.len, s.ptr, s.len); $0.len += s.len; return ($R){{}};",
                self.slice_of("$1", call.t[1])?
            ),
            (_, "clear") => "$0.len = 0; return ($R){};".into(),
            _ => return None,
        })
    }

    // ---- Optional values --------------------------------------------------

    fn optional(&mut self, name: &str, call: &Call) -> Option<String> {
        let inner = self.infer().is_option(call.t[0])?;
        let owned = if call.owned { "true" } else { "false" };
        let payload = "$0.u.v1.f0";
        Some(match name {
            "is_some" => "return $0.tag != 0;".into(),
            "is_none" => "return $0.tag == 0;".into(),
            "take" => "$R r_ = $0; $0 = ($R){}; return r_;".into(),
            "unwrap" | "expect" => {
                let trap = match name {
                    "unwrap" => "ae_trap(at, \"`unwrap` found `None`\")",
                    _ => "ae_trap(at, \"%.*s\", (int)$1.len, (char*)$1.ptr)",
                };
                let get = self.keep("r_", payload, inner, owned, call.view);
                format!("if (AE_UNLIKELY($0.tag == 0)) {trap}; $R r_; {get}return r_;")
            }
            "map" | "and_then" => {
                let value = self.call_value("$1", call.t[1], &[payload]);
                let TyKind::Fn(_, to) = *self.kind(call.t[1]) else { return None };
                let c = self.c(to);
                // Something that is a view of the payload keeps it alive.
                let done = self.discard(payload, inner, if call.owned { "!ae_views($1)" } else { "false" });
                let copy = self.keep("n_", "o_", to, "!ae_views($1)", call.view);
                let give = if name == "map" { some("n_") } else { "return n_;".into() };
                format!("if ($0.tag == 0) {NONE} {c} o_ = {value}, n_; {copy}{done}{give}")
            }
            _ => return None,
        })
    }

    // ---- Slices and generators --------------------------------------------

    /// What slices and generators have in common
    fn sequence(&mut self, name: &str, call: &Call) -> Option<String> {
        let it = self.items("$0", call.t[0])?;
        let Items { ty, ref c, ref start, head, v, owned } = it;
        let drop = self.discard(v, ty, owned);
        Some(match name {
            "any" | "all" => {
                let test = self.call_value("$1", call.t[1], &[v]);
                let (not, answer) = if name == "any" { ("", "true") } else { ("!", "false") };
                format!("{start}{head} {{ bool yes = {test}; {drop}if ({not}yes) return {answer}; }} return {};", name == "all")
            }
            "count" => {
                let one = match call.t.get(1) {
                    Some(f) => format!("n += {}; ", self.call_value("$1", *f, &[v])),
                    None => "n++; ".into(),
                };
                format!("size_t n = 0; {start}{head} {{ {one}{drop}}} return n;")
            }
            "fold" => {
                let next = self.call_value("$2", call.t[2], &["acc_", v]);
                let old = self.drop_at("acc_", call.r);
                format!("{start}$R acc_ = $1; {head} {{ $R n_ = {next}; {old}{drop}acc_ = n_; }} return acc_;")
            }
            "reduce" => {
                let next = self.call_value("$1", call.t[1], &["acc_", v]);
                let first = self.keep("acc_", v, ty, owned, call.view);
                // The result may be one of the two, or a view of them.
                let new = self.keep("n_", "o_", ty, "!ae_views($1)", call.view);
                let old = if call.view { String::new() } else { self.drop_at("acc_", ty) };
                let drop = if call.view { String::new() } else { drop };
                format!(
                    "{start}{c} acc_; bool any = false; {head} {{ if (!any) {{ any = true; {first}continue; }} \
                     {c} o_ = {next}, n_; {new}{old}{drop}acc_ = n_; }} if (!any) {NONE} {}",
                    some("acc_")
                )
            }
            "sum" => {
                let next = self.binary(BinaryOp::Add, "acc_", v, ty, ty, ty);
                let (first, old) = (self.keep("acc_", v, ty, owned, false), self.drop_at("acc_", ty));
                let zero = matches!(self.kind(ty), TyKind::Int(_) | TyKind::Float(_)) || self.std_name(ty).as_deref() == Some("Duration");
                let nothing = if zero { "return 0;" } else { "ae_trap(at, \"the sum of no elements isn't known for this type\");" };
                format!(
                    "{start}$R acc_; bool any = false; {head} {{ if (!any) {{ any = true; {first}continue; }} \
                     $R n_ = {next}; {old}{drop}acc_ = n_; }} if (!any) {nothing} return acc_;"
                )
            }
            "max" | "min" => {
                let test = if name == "max" { ">" } else { "<" };
                let compare = self.compare_at(v, "best_", ty);
                let loser = self.discard("best_", ty, owned);
                let last = self.keep("n_", "best_", ty, owned, call.view);
                format!(
                    "{start}{c} best_; bool any = false; {head} {{ if (!any || {compare} {test} 0) {{ if (any) {{ {loser}}} \
                     best_ = {v}; any = true; }} else {{ {drop}}} }} if (!any) {NONE} {c} n_; {last}{}",
                    some("n_")
                )
            }
            _ => return None,
        })
    }

    /// A generator that gets its items from another one
    fn adapter(&mut self, name: &str, call: &Call, from: &str, ty: Ty) -> Option<String> {
        let c = self.c(ty);
        let start = format!("ae_gen* from = {from}; ");
        let TyKind::Adt(_, to) = self.kind(call.r).clone() else { return None };
        let o = self.c(to[0]);
        let drop = self.discard("v_", ty, "g->from->owned");
        let end = "ae_drop_gen(&g->from);";
        let made = match name {
            "map" => {
                let value = self.call_value("g->f", call.t[1], &["v_"]);
                let drop = self.discard("v_", ty, "g->from->owned && !ae_views(g->f)");
                self.new_generator(
                    "ae_gen* from; ae_fn f;",
                    "g->from = from; g->f = ae_keep_fn($1);",
                    &format!("{c} v_; if (!ae_next(g->from, &v_)) return false; *({o}*)out = {value}; {drop}return true;"),
                    &format!("{end} ae_drop_fn(&g->f);"),
                    "!ae_views($1)",
                )
            }
            "filter" => {
                let test = self.call_value("g->f", call.t[1], &["v_"]);
                self.new_generator(
                    "ae_gen* from; ae_fn f;",
                    "g->from = g->head.from = from; g->head.kind = AE_SAME; g->f = ae_keep_fn($1);",
                    &format!("{c} v_; while (ae_next(g->from, &v_)) {{ if ({test}) {{ *({o}*)out = v_; return true; }} {drop}}} return false;"),
                    &format!("{end} ae_drop_fn(&g->f);"),
                    "from->owned",
                )
            }
            "enumerate" => self.new_generator(
                "ae_gen* from; size_t i;",
                "g->from = g->head.from = from; g->head.kind = AE_SECOND;",
                &format!("{c} v_; if (!ae_next(g->from, &v_)) return false; {o}* o = out; o->f0 = g->i++; o->f1 = v_; return true;"),
                end,
                "from->owned",
            ),
            "take" => self.new_generator(
                "ae_gen* from; size_t left;",
                "g->from = g->head.from = from; g->head.kind = AE_SAME; g->left = $1;",
                "if (!g->left) return false; g->left--; return ae_next(g->from, out);",
                end,
                "from->owned",
            ),
            "skip" => self.new_generator(
                "ae_gen* from; size_t left;",
                "g->from = g->head.from = from; g->head.kind = AE_SAME; g->left = $1;",
                &format!(
                    "for (; g->left; g->left--) {{ {c} v_; if (!ae_next(g->from, &v_)) return false; {drop}}} return ae_next(g->from, out);"
                ),
                end,
                "from->owned",
            ),
            "step_by" => {
                let made = self.new_generator(
                    "ae_gen* from; size_t step; bool more;",
                    "g->from = g->head.from = from; g->head.kind = AE_SAME; g->step = $1;",
                    &format!(
                        "if (g->more) for (size_t i = 1; i < g->step; i++) {{ {c} v_; if (!ae_next(g->from, &v_)) return false; {drop}}} \
                         g->more = true; return ae_next(g->from, out);"
                    ),
                    end,
                    "from->owned",
                );
                format!("if ($1 == 0) ae_trap(at, \"the step must be at least 1\"); {made}")
            }
            "rev" => {
                let left = self.discard("(*v_)", ty, "g->head.owned");
                let clean = match left.is_empty() {
                    true => String::new(),
                    false => format!("while (g->all.len) {{ {c}* v_ = ({c}*)g->all.data + --g->all.len; {left}}} "),
                };
                let made = self.new_generator(
                    "ae_vec all;",
                    &format!(
                        "{c} v_; while (ae_next(from, &v_)) {{ ae_reserve(&g->all, 1, sizeof({c})); (({c}*)g->all.data)[g->all.len++] = v_; }} \
                         ae_drop_gen(&from);"
                    ),
                    &format!("if (!g->all.len) return false; *({c}*)out = (({c}*)g->all.data)[--g->all.len]; return true;"),
                    &format!("{clean}ae_free_vec(&g->all);"),
                    "from->owned",
                );
                format!(
                    "if (ae_turn(from, at)) return from; \
                     if (ae_can_edit(from)) ae_trap(at, \"changing elements from the last to the first isn't available in native code yet\"); {made}"
                )
            }
            _ => return None,
        };
        Some(start + &made)
    }

    fn generator(&mut self, name: &str, call: &Call) -> Option<String> {
        let it = self.items("$0", call.t[0])?;
        if call.owned && matches!(name, "map" | "filter" | "enumerate" | "take" | "skip" | "step_by" | "rev") {
            return self.adapter(name, call, "$0", it.ty);
        }
        let Items { ty, ref c, ref start, .. } = it;
        let drop = self.discard("v_", ty, "g->owned");
        let give = self.keep("n_", "v_", ty, "g->owned", call.view);
        let next = format!("if (!ae_next(g, &v_)) {NONE} {c} n_; {give}{}", some("n_"));
        Some(match name {
            "next" => format!("{start}{next}"),
            "nth" => format!("{start}for (size_t i = 0; i < $1; i++) {{ if (!ae_next(g, &v_)) {NONE} {drop}}} {next}"),
            "last" => {
                let old = self.discard("last_", ty, "g->owned");
                let give = self.keep("n_", "last_", ty, "g->owned", call.view);
                format!(
                    "{start}{c} last_, n_; bool any = false; while (ae_next(g, &v_)) {{ if (any) {{ {old}}} last_ = v_; any = true; }} \
                     if (!any) {NONE} {give}{}",
                    some("n_")
                )
            }
            "collect" => {
                let one = self.keep("(*n_)", "v_", ty, "g->owned", call.view);
                format!(
                    "{start}ae_vec all = {{0}}; while (ae_next(g, &v_)) {{ ae_reserve(&all, 1, sizeof({c})); \
                     {c}* n_ = ({c}*)all.data + all.len++; {one}}} return all;"
                )
            }
            _ => return self.sequence(name, call),
        })
    }

    fn slice(&mut self, name: &str, call: &Call) -> Option<String> {
        let ty = self.element(call.t[0])?;
        let c = self.c(ty);
        let x = format!("{c}* x = $0.ptr; ");
        let view = call.view;
        Some(match name {
            "is_empty" => "return $0.len == 0;".into(),
            "as_slice" => "return $0;".into(),
            "first" | "last" | "get" => {
                let (test, i) = match name {
                    "first" => ("!$0.len", "0"),
                    "last" => ("!$0.len", "$0.len - 1"),
                    _ => ("$1 >= $0.len", "$1"),
                };
                let give = self.keep("n_", &format!("x[{i}]"), ty, "false", view);
                format!("if ({test}) {NONE} {x}{c} n_; {give}{}", some("n_"))
            }
            "each" => self.elements("$0", ty),
            "indices" => "return ($R){0, (i128)$0.len, true, true};".into(),
            "enumerate" | "map" | "filter" => {
                let f = self.fresh("each");
                let made = self.elements("s", ty);
                let _ = writeln!(self.heads, "static ae_gen* {f}(ae_region* amb, const char* at, ae_slice s);");
                let _ = writeln!(self.code, "static ae_gen* {f}(ae_region* amb, const char* at, ae_slice s) {{ {made} }}");
                self.adapter(name, call, &format!("{f}(amb, at, $0)"), ty)?
            }
            "split_at" => format!(
                "if (AE_UNLIKELY($1 > $0.len)) ae_trap(at, \"position %zu is out of bounds: the length is %zu\", $1, $0.len); \
                 return ($R){{{{$0.ptr, $1}}, {{({c}*)$0.ptr + $1, $0.len - $1}}}};"
            ),
            "windows" | "chunks" => {
                let next = if name == "windows" {
                    format!("if (g->s.len < g->n || g->i > g->s.len - g->n) return false; *(ae_slice*)out = (ae_slice){{({c}*)g->s.ptr + g->i++, g->n}}; return true;")
                } else {
                    format!(
                        "size_t left = g->s.len - g->i; if (!left) return false; if (left > g->n) left = g->n; \
                         *(ae_slice*)out = (ae_slice){{({c}*)g->s.ptr + g->i, left}}; g->i += left; return true;"
                    )
                };
                let made = self.new_generator("ae_slice s; size_t n, i;", "g->s = $0; g->n = $1;", &next, "", "false");
                format!("if (AE_UNLIKELY($1 == 0)) ae_trap(at, \"the size must be at least 1\"); {made}")
            }
            "swap" => format!(
                "size_t far = $1 > $2 ? $1 : $2; if (AE_UNLIKELY(far >= $0.len)) \
                 ae_trap(at, \"index %zu is out of bounds: the length is %zu\", far, $0.len); \
                 {x}{c} t_ = x[$1]; x[$1] = x[$2]; x[$2] = t_; return ($R){{}};"
            ),
            "reverse" => format!(
                "{x}for (size_t i = 0; i < $0.len / 2; i++) {{ {c} t_ = x[i]; x[i] = x[$0.len - 1 - i]; x[$0.len - 1 - i] = t_; }} return ($R){{}};"
            ),
            "fill" => {
                let (copy, old) = (self.copy_at("n_", "$1", ty), self.drop_at("x[i]", ty));
                format!("{x}for (size_t i = 0; i < $0.len; i++) {{ {c} n_; {copy}{old}x[i] = n_; }} return ($R){{}};")
            }
            "sort" if self.int(ty).is_some_and(|i| i.bits <= 64) || ty == Ty::CHAR => {
                let i = self.int(ty).unwrap_or(IntTy { signed: false, bits: 32, overflow: Overflow::Trap });
                let bits = if i.bits == 0 { 64 } else { i.bits as u32 };
                let sign = if i.signed { 1u64 << (bits - 1) } else { 0 };
                format!("ae_sort_{bits}($0.ptr, $0.len, {sign}u); return ($R){{}};")
            }
            "sort" | "sort_by" => {
                let mut less = |a: &str, b: &str| match name {
                    "sort" => format!("{} < 0", self.compare_at(a, b, ty)),
                    _ => format!("{}.tag == 0", self.call_value("$1", call.t[1], &[a, b])),
                };
                let (small, next, less) = (less("t_", "x[j - 1]"), less("from[mid]", "from[mid - 1]"), less("from[j]", "from[i]"));
                // Runs of 8 are sorted by moving each item to its place. Then
                // pairs of runs are merged until there is only one.
                format!(
                    "{x}size_t n = $0.len; if (n < 2) return ($R){{}}; \
                     for (size_t i = 1; i < n; i++) {{ {c} t_ = x[i]; size_t j = i; \
                     for (; j > (i & ~(size_t)7) && {small}; j--) x[j] = x[j - 1]; x[j] = t_; }} \
                     if (n <= 8) return ($R){{}}; {c}* from = x; {c}* other = ae_alloc(n * sizeof *x); {c}* to = other; \
                     for (size_t w = 8; w < n; w = w > n / 2 ? n : w * 2) {{ for (size_t a = 0; a < n;) {{ \
                     size_t mid = n - a < w ? n : a + w, end = n - mid < w ? n : mid + w, i = a, j = mid, k = a; \
                     if (mid == end || !({next})) {{ memcpy(to + a, from + a, (end - a) * sizeof *x); a = end; continue; }} \
                     while (i < mid && j < end) {{ if ({less}) to[k++] = from[j++]; else to[k++] = from[i++]; }} \
                     if (i < mid) memcpy(to + k, from + i, (mid - i) * sizeof *x); \
                     if (j < end) memcpy(to + k, from + j, (end - j) * sizeof *x); a = end; }} \
                     {c}* t_ = from; from = to; to = t_; }} \
                     if (from != x) memcpy(x, from, n * sizeof *x); ae_free(other); return ($R){{}};"
                )
            }
            "contains" => {
                let same = self.equal_at("x[i]", "$1", ty);
                format!("{x}for (size_t i = 0; i < $0.len; i++) if ({same}) return true; return false;")
            }
            "find" if ty == Ty::U8 => format!("size_t i = ae_find($0, $1, 0); if (i == AE_NONE) {NONE} {}", some("i")),
            "find" => {
                let same = self.equal_at("x[i + j]", "y_[j]", ty);
                format!(
                    "{x}{c}* y_ = $1.ptr; for (size_t i = 0; $1.len <= $0.len && i <= $0.len - $1.len; i++) {{ size_t j = 0; \
                     while (j < $1.len && {same}) j++; if (j == $1.len) {} }} {NONE}",
                    some("i")
                )
            }
            "starts_with" => {
                let same = self.equal_at("x[i]", "y_[i]", ty);
                format!(
                    "{x}{c}* y_ = $1.ptr; if ($1.len > $0.len) return false; for (size_t i = 0; i < $1.len; i++) if (!({same})) return false; return true;"
                )
            }
            "binary_search" => {
                let compare = self.compare_at("x[mid]", "$1", ty);
                format!(
                    "{x}size_t lo = 0, hi = $0.len; while (lo < hi) {{ size_t mid = (lo + hi) / 2; int o = {compare}; \
                     if (!o) {} if (o < 0) lo = mid + 1; else hi = mid; }} {NONE}",
                    some("mid")
                )
            }
            "copy_within" => format!(
                "i128 from = $1.has_lo ? $1.lo : 0, end = $1.has_hi ? $1.hi : (i128)$0.len, n = $0.len; \
                 if (AE_UNLIKELY(from < 0 || from > end || end > n || (i128)$2 + end - from > n)) \
                 ae_trap(at, \"copying %s..<%s to %zu goes out of bounds: the length is %zu\", AE_SHOW(from, true), AE_SHOW(end, true), $2, $0.len); \
                 {x}memmove(x + $2, x + from, (size_t)(end - from) * sizeof *x); return ($R){{}};"
            ),
            "copy_from" => format!(
                "if (AE_UNLIKELY($0.len != $1.len)) ae_trap(at, \"the lengths differ: %zu and %zu\", $0.len, $1.len); \
                 if ($0.len) memmove($0.ptr, $1.ptr, $0.len * sizeof({c})); return ($R){{}};"
            ),
            _ => return self.sequence(name, call),
        })
    }

    // ---- Collections ------------------------------------------------------

    fn vector(&mut self, name: &str, call: &Call) -> Option<String> {
        let ty = match self.std_args(*call.t.first().unwrap_or(&call.r), "Vec") {
            Some(a) => a[0],
            None => self.std_args(call.r, "Vec")?[0],
        };
        let c = self.c(ty);
        let x = format!("{c}* x = $0.data; ");
        let bounds = |test: &str| {
            format!("if (AE_UNLIKELY($1 {test} $0.len)) ae_trap(at, \"index %zu is out of bounds: the length is %zu\", $1, $0.len); ")
        };
        // Copies of the elements of the slice `s` go to the end of `to`.
        let more = |g: &mut Self, to: &str| {
            let copy = g.copy_at("n_[i]", "f_[i]", ty);
            format!(
                "ae_reserve(&{to}, s.len, sizeof({c})); {c} *n_ = ({c}*){to}.data + {to}.len, *f_ = s.ptr; \
                 for (size_t i = 0; i < s.len; i++) {{ {copy}}} {to}.len += s.len; "
            )
        };
        Some(match name {
            "new" => "return ($R){0};".into(),
            "with_capacity" => format!("$R r_ = {{0}}; ae_reserve(&r_, $0, sizeof({c})); return r_;"),
            "reserve" => format!("ae_reserve(&$0, $1, sizeof({c})); return ($R){{}};"),
            "push" => format!("ae_reserve(&$0, 1, sizeof({c})); (({c}*)$0.data)[$0.len++] = $1; return ($R){{}};"),
            "pop" => format!("if (!$0.len) {NONE} {x}{}", some("x[--$0.len]")),
            "insert" => format!(
                "{}ae_reserve(&$0, 1, sizeof({c})); {x}memmove(x + $1 + 1, x + $1, ($0.len - $1) * sizeof *x); x[$1] = $2; $0.len++; return ($R){{}};",
                bounds(">")
            ),
            "remove" => {
                format!("{}{x}{c} r_ = x[$1]; memmove(x + $1, x + $1 + 1, ($0.len - $1 - 1) * sizeof *x); $0.len--; return r_;", bounds(">="))
            }
            "clear" | "truncate" => {
                let keep = if name == "clear" { "0" } else { "$1" };
                let old = self.drop_at("x[i]", ty);
                let clean = if old.is_empty() { String::new() } else { format!("{x}for (size_t i = {keep}; i < n; i++) {{ {old}}} ") };
                format!("size_t n = $0.len; if ({keep} < n) {{ $0.len = {keep}; {clean}}} return ($R){{}};")
            }
            "filled" => {
                let copy = self.copy_at("x[i]", "$0", ty);
                format!(
                    "$R r_ = {{0}}; ae_reserve(&r_, $1, sizeof({c})); {c}* x = r_.data; for (size_t i = 0; i < $1; i++) {{ {copy}}} r_.len = $1; return r_;"
                )
            }
            "from" => format!("$R r_ = {{0}}; ae_slice s = $0; {}return r_;", more(self, "r_")),
            "extend_from" => format!("ae_slice s = $1; {}return ($R){{}};", more(self, "$0")),
            _ => return None,
        })
    }

    fn map(&mut self, owner: &str, name: &str, call: &Call) -> Option<String> {
        if name == "new" {
            return Some("return ($R){0};".into());
        }
        let (find, e, k, v) = self.finder(call.t[0])?;
        let look = format!("uint64_t h; struct {e}* e = {find}(&$0, &$1, &h); ");
        let (cv, same) = (self.c(v), self.drop_at("$1", k));
        // `m.get(k)` before `m.insert(k, ...)` has already found the entry.
        let last = if self.plain_key(k) || self.is_text(k) {
            let equal = self.equal_at("e->k", "$1", k);
            format!("uint64_t h; struct {e}* e = $0.table ? $0.table->last : 0; if (!e || !({equal})) e = {find}(&$0, &$1, &h); ")
        } else {
            look.clone()
        };
        let add = if name == "insert" { format!("e = ae_add_entry(&$0, h, sizeof *e, {});", self.rehash(&e, k)) } else { String::new() };
        Some(match (owner, name) {
            (_, "contains") => format!("{look}return e != 0;"),
            (_, "get") => {
                let give = self.keep("n_", "e->v", v, "false", call.view);
                format!("{look}if (!e) {NONE} $0.table->last = e; {cv} n_; {give}{}", some("n_"))
            }
            (_, "subscript") => {
                let put = self.debug_at("$1", k, "&b_");
                format!(
                    "{look}if (AE_UNLIKELY(!e)) {{ ae_vec b_ = {{0}}; {put}ae_trap(at, \"the map has no key %.*s\", (int)b_.len, (char*)b_.data); }} return &e->v;"
                )
            }
            ("Map", "insert") => format!(
                "{last}if (e) {{ $R r_ = {{}}; r_.tag = 1; r_.u.v1.f0 = e->v; e->v = $2; {same}return r_; }} \
                 {add} e->k = $1; e->v = $2; {NONE}"
            ),
            (_, "insert") => {
                format!("{last}if (e) {{ {same}return false; }} {add} e->k = $1; return true;")
            }
            (_, "remove") => {
                let key = self.drop_at("k_", k);
                let ck = self.c(k);
                let (nothing, give) = match owner {
                    "Map" => (NONE, some("v_")),
                    _ => ("return false;", "return true;".into()),
                };
                format!("{look}if (!e) {nothing} {ck} k_ = e->k; {cv} v_ = e->v; (void)v_; ae_remove_entry(&$0, e, sizeof *e); {key}{give}")
            }
            (_, "keys" | "values" | "each") => {
                let TyKind::Adt(_, item) = self.kind(call.r).clone() else { return None };
                let c = self.c(item[0]);
                let store = match (owner, name) {
                    ("Set", _) | (_, "keys") => format!("*({c}*)out = e->k;"),
                    (_, "values") => format!("*({c}*)out = e->v;"),
                    _ => format!("(({c}*)out)->f0 = e->k; (({c}*)out)->f1 = e->v;"),
                };
                self.new_generator(
                    "ae_table* t; size_t i;",
                    "g->t = $0.table;",
                    &format!(
                        "while (g->t && g->i < g->t->used) {{ struct {e}* e = (struct {e}*)g->t->entries + g->i; if (ae_gone(g->t, g->i++)) continue; {store} return true; }} \
                         return false;"
                    ),
                    "",
                    "false",
                )
            }
            _ => return None,
        })
    }

    fn pool(&mut self, name: &str, call: &Call) -> Option<String> {
        if name == "new" {
            return Some("return ($R){0};".into());
        }
        let (s, of) = self.slot(call.t[0])?;
        let look = format!(
            "struct {s}* e = $1.index < $0.slots.len ? (struct {s}*)$0.slots.data + $1.index : 0; \
             if (e && (!e->live || e->generation != $1.generation)) e = 0; "
        );
        // `insert` has a value where the others have a handle.
        Some(match name {
            "insert" => format!(
                "uint32_t i; if ($0.free.len) i = ((uint32_t*)$0.free.data)[--$0.free.len]; else {{ ae_reserve(&$0.slots, 1, sizeof(struct {s})); \
                 i = (uint32_t)$0.slots.len++; ((struct {s}*)$0.slots.data)[i].generation = 0; }} \
                 struct {s}* e = (struct {s}*)$0.slots.data + i; e->live = true; e->v = $1; $0.len++; return ($R){{i, e->generation}};"
            ),
            "get" => {
                let (c, give) = (self.c(of), self.keep("n_", "e->v", of, "false", call.view));
                format!("{look}if (!e) {NONE} {c} n_; {give}{}", some("n_"))
            }
            "subscript" => format!(
                "{look}if (AE_UNLIKELY(!e)) ae_trap(at, \"this handle is stale: its value was removed from the pool\"); return &e->v;"
            ),
            "remove" => format!(
                "{look}if (!e) {NONE} e->live = false; e->generation++; $0.len--; ae_reserve(&$0.free, 1, 4); \
                 ((uint32_t*)$0.free.data)[$0.free.len++] = $1.index; {}",
                some("e->v")
            ),
            _ => return None,
        })
    }

    // ---- Vectors of the processor -----------------------------------------

    fn lanes(&mut self, name: &str, call: &Call) -> Option<String> {
        let of = |g: &Self, t: Ty| match *g.kind(t) {
            TyKind::Simd(e, n) => Some((e, n)),
            TyKind::Mask(n) => Some((Ty::BOOL, n)),
            _ => None,
        };
        let (e, n) = call.t.first().and_then(|t| of(self, *t)).or_else(|| of(self, call.r))?;
        let c = self.c(e);
        let each = format!("for (int i = 0; i < {n}; i++) ");
        Some(match name {
            "zero" => "return ($R){0};".into(),
            "splat" => format!("$R r_; {each}r_.a[i] = $0; return r_;"),
            "load" => format!(
                "if (AE_UNLIKELY($0.len < {n})) ae_trap(at, \"a vector needs {n} elements, but there are only %zu\", $0.len); \
                 $R r_; memcpy(&r_, $0.ptr, sizeof r_); return r_;"
            ),
            "store" => format!(
                "if (AE_UNLIKELY($1.len < {n})) ae_trap(at, \"there is no room for {n} elements in %zu\", $1.len); \
                 memcpy($1.ptr, &$0, sizeof $0); return ($R){{}};"
            ),
            "mul_add" => format!("$R r_; {each}r_.a[i] = ({c})fma($0.a[i], $1.a[i], $2.a[i]); return r_;"),
            "reduce_add" => format!("{c} r_ = $0.a[0]; for (int i = 1; i < {n}; i++) r_ += $0.a[i]; return r_;"),
            "select" => format!("$R r_; {each}r_.a[i] = $0.a[i] ? $1.a[i] : $2.a[i]; return r_;"),
            "any" => format!("bool r_ = false; {each}r_ |= $0.a[i]; return r_;"),
            "all" => format!("bool r_ = true; {each}r_ &= $0.a[i]; return r_;"),
            _ => return None,
        })
    }

    // ---- Memory -----------------------------------------------------------

    fn memory(&mut self, owner: &str, name: &str, call: &Call) -> Option<String> {
        if owner == "Region" {
            return (name != "drop").then(|| "return ae_zeroed(sizeof(ae_region));".into());
        }
        if owner == "pointer" {
            let to = match (self.kind(call.t[0]), name) {
                (TyKind::RawPtr(_, to), "read" | "write" | "offset") => *to,
                _ => Ty::UNIT,
            };
            let c = self.c(to);
            return Some(match name {
                "read" => format!("return *({c}*)ae_not_null($0, at);"),
                "write" => format!("*({c}*)ae_not_null($0, at) = $1; return ($R){{}};"),
                "offset" => format!("return ({c}*)$0 + (ptrdiff_t)$1;"),
                "cast" => "return $0;".into(),
                "is_null" => "return !$0;".into(),
                "address" => "return (size_t)$0;".into(),
                _ => return None,
            });
        }
        if name == "new" {
            return Some("return ae_box(&$0, sizeof $0);".into());
        }
        let TyKind::Adt(_, args) = self.kind(call.t[0]).clone() else { return None };
        let c = self.c(args[0]);
        if owner == "Atomic" {
            return self.atomic(name, args[0], &c);
        }
        let cell = if owner == "Volatile" { format!("(*(volatile {c}*)&$0)") } else { format!("(*({c}*)$0)") };
        Some(match name {
            "get" | "read" => format!("return {cell};"),
            "set" | "write" => format!("{cell} = $1; return ($R){{}};"),
            _ => return None,
        })
    }

    /// Other threads may use it at the same time.
    fn atomic(&mut self, name: &str, of: Ty, c: &str) -> Option<String> {
        Some(match name {
            "load" => "$R r_; ae_load($0, &r_, sizeof r_); return r_;".into(),
            "store" => format!("{c} old_; ae_swap($0, &$1, &old_, sizeof old_); return ($R){{}};"),
            "swap" => "$R r_; ae_swap($0, &$1, &r_, sizeof r_); return r_;".into(),
            "fetch_add" | "fetch_sub" => {
                let symbol = if name == "fetch_add" { "+" } else { "-" };
                let new = self.wrapped(&format!("(u128)r_ {symbol} (u128)$1"), of)?;
                format!(
                    "$R r_; {c} n_; ae_load($0, &r_, sizeof r_); \
                     do n_ = {new}; while (!ae_replace($0, &r_, &n_, sizeof r_)); return r_;"
                )
            }
            "compare_exchange" => {
                let same = self.equal_at("old_", "$1", of);
                format!(
                    "{c} old_; ae_load($0, &old_, sizeof old_); \
                     do if (!({same})) {{ $R r_ = {{.failed = true}}; r_.u.error = old_; return r_; }} \
                     while (!ae_replace($0, &old_, &$2, sizeof old_)); {}",
                    good("old_")
                )
            }
            _ => return None,
        })
    }
}
