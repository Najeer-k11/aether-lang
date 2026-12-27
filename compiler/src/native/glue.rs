//! Functions that every type can have: cleaning up, copying, comparing,
//! hashing, printing and converting.

use std::fmt::Write;

use super::*;
use crate::ast::BinaryOp;

impl Gen<'_> {
    // ---- Which types need what --------------------------------------------

    /// The type's own `drop`
    fn user_drop(&mut self, t: Ty) -> Option<FnId> {
        if !matches!(self.kind(t), TyKind::Adt(..)) {
            return None;
        }
        let a = self.p.lang_ability("Drop");
        let (i, _) = self.infer().find_impl(t, a, &[])?;
        let f = *self.p.impl_(i).fns.get("drop")?;
        self.fns.contains_key(&f).then_some(())?;
        self.p.ability(a).fns.get("drop").copied()
    }

    pub(super) fn drops(&mut self, t: Ty) -> bool {
        if let Some(b) = self.needs_drop.get(&t) {
            return *b;
        }
        self.needs_drop.insert(t, false);
        let b = match self.kind(t).clone() {
            TyKind::Tuple(ts) | TyKind::ErrorSet(ts) => ts.iter().any(|t| self.drops(*t)),
            TyKind::Array(e, _) => self.drops(e),
            TyKind::Fallible(a, b) => self.drops(a) || self.drops(b),
            TyKind::Fn(..) => true,
            TyKind::Adt(id, args) => {
                let library = self.std_name(t);
                #[rustfmt::skip]
                let owner = matches!(library.as_deref(), Some("String" | "Vec" | "Map" | "Set" | "Pool" | "Own" | "Generator"
                    | "Stream" | "Format" | "Formatter" | "RegionCell" | "Atomic" | "Region" | "File" | "BufReader" | "BufWriter"
                    | "Task" | "Job" | "Sender" | "Receiver" | "TcpStream" | "TcpListener"));
                let base = self.distinct(t);
                let holds = matches!(library.as_deref(), Some("Mutex" | "RwLock" | "SpscRing")) && self.drops(args[0]);
                owner
                    || holds
                    || self.user_drop(t).is_some()
                    || base.is_some_and(|b| self.drops(b))
                    || self.parts_of(id, &args, None).into_iter().any(|(_, t)| self.drops(t))
                    || (0..self.variants(id).map_or(0, |v| v.len()))
                        .any(|v| self.parts_of(id, &args, Some(v as u32)).into_iter().any(|(_, t)| self.drops(t)))
            }
            _ => false,
        };
        self.needs_drop.insert(t, b);
        b
    }

    /// Code in which `P` and `Q` stand for the variants of `p` and `q`
    fn tags(&mut self, code: &str, t: Ty) -> String {
        code.replace('P', &self.tag("(*p)", t)).replace('Q', &self.tag("(*q)", t))
    }

    pub(super) fn has_glue(&mut self, g: Glue, t: Ty) -> bool {
        match g {
            Glue::Drop | Glue::Parts => self.drops(t),
            Glue::Copy => self.infer().has_ability(t, "Copy"),
            Glue::Display => self.infer().has_ability(t, "Display"),
            Glue::Debug => self.infer().has_ability(t, "Debug"),
            _ => true,
        }
    }

    /// The name of the function, which is written out if it is new
    pub(super) fn glue(&mut self, g: Glue, t: Ty) -> String {
        if let Some(n) = self.glue.get(&(g, t)) {
            return n.clone();
        }
        let name = format!("{}_{}", format!("{g:?}").to_lowercase(), t.0);
        self.glue.insert((g, t), name.clone());
        let c = self.c(t);
        let head = match g {
            Glue::Drop | Glue::Parts => format!("static void {name}({c}* p)"),
            Glue::Copy => format!("static void {name}({c}* to, {c}* p)"),
            Glue::Default => format!("static void {name}({c}* to)"),
            Glue::Equal => format!("static bool {name}({c}* p, {c}* q)"),
            Glue::Compare => format!("static int {name}({c}* p, {c}* q)"),
            Glue::Hash => format!("static uint64_t {name}({c}* p, uint64_t h)"),
            Glue::Display | Glue::Debug => format!("static void {name}({c}* p, ae_vec* out)"),
        };
        let _ = writeln!(self.heads, "{head};");
        let body = match g {
            Glue::Drop => match self.user_drop(t) {
                Some(f) => self.method_call(f, t, &["(*p)"]) + ";",
                None => self.drop_parts(t),
            },
            Glue::Parts => self.drop_parts(t),
            Glue::Copy => self.copy_body(t),
            Glue::Default => self.default_body(t),
            Glue::Equal => self.equal_body(t),
            Glue::Compare => self.compare_body(t),
            Glue::Hash => self.hash_body(t),
            Glue::Display => self.display_body(t),
            Glue::Debug => self.debug_body(t),
        };
        let _ = writeln!(self.code, "{head} {{\n    {body}\n}}");
        name
    }

    /// Calls the method of an ability for a type. The arguments are places.
    pub(super) fn method_call(&mut self, f: FnId, t: Ty, args: &[&str]) -> String {
        let Owner::Ability(a) = self.p.func(f).sig.owner else { unreachable!("this is a method of an ability") };
        let param = self.p.ability(a).self_param;
        let func = self.function(f, &[(param, t)].into());
        let mut out = format!("{}({}", func.name, self.ambient(&func, "0"));
        for ((c, t), a) in func.sig.params.iter().zip(args) {
            let by_value = *c == Convention::Move || *c == Convention::Read && self.is_small(*t);
            let _ = if by_value { write!(out, ", {a}") } else { write!(out, ", &{a}") };
        }
        out + ")"
    }

    pub(super) fn ability_call(&mut self, ability: &str, method: &str, t: Ty, args: &[&str]) -> String {
        let a = self.p.lang_ability(ability);
        match self.p.ability(a).fns.get(method).copied() {
            Some(f) => self.method_call(f, t, args),
            None => {
                self.missing(format!("`{ability}.{method}`"));
                "0".into()
            }
        }
    }

    /// Whether the program itself says how a method works for this type
    fn written(&mut self, t: Ty, ability: &str, method: &str) -> bool {
        if !matches!(self.kind(t), TyKind::Adt(..)) {
            return false;
        }
        let a = self.p.lang_ability(ability);
        let Some((i, _)) = self.infer().find_impl(t, a, &[]) else { return false };
        let f = self.p.impl_(i).fns.get(method).copied();
        f.is_some_and(|f| self.p.func(f).decl.body.is_some())
    }

    /// Runs `each` for the parts of a record or tuple, or for those of each
    /// variant. It gets the way to the part and its type and name.
    fn parts(&mut self, t: Ty, mut each: impl FnMut(&mut Self, usize, &str, &str, Ty) -> String) -> Option<String> {
        let mut out = String::new();
        match self.kind(t).clone() {
            TyKind::Tuple(ts) => {
                for (i, t) in ts.iter().enumerate() {
                    out += &each(self, i, &format!("f{i}"), "", *t);
                }
            }
            TyKind::Adt(id, args) => match self.p.shape(id) {
                Shape::Record(_) => {
                    for (i, (n, t)) in self.parts_of(id, &args, None).into_iter().enumerate() {
                        out += &each(self, i, &format!("f{i}"), &n, t);
                    }
                }
                Shape::Variants(vs) => {
                    let mut cases = String::new();
                    for v in 0..vs.len() as u32 {
                        let mut one = String::new();
                        for (i, (n, t)) in self.parts_of(id, &args, Some(v)).into_iter().enumerate() {
                            one += &each(self, i, &format!("u.v{v}.f{i}"), &n, t);
                        }
                        if !one.is_empty() {
                            let _ = write!(cases, "case {v}: {one} break; ");
                        }
                    }
                    if !cases.is_empty() {
                        out = format!("switch ({}) {{ {cases}default: break; }}", self.tag("(*p)", t));
                    }
                }
                _ => return None,
            },
            _ => return None,
        }
        Some(out)
    }

    pub(super) fn drop_at(&mut self, e: &str, t: Ty) -> String {
        if !self.drops(t) {
            return String::new();
        }
        format!("{}(&{e}); ", self.glue(Glue::Drop, t))
    }

    fn drop_parts(&mut self, t: Ty) -> String {
        match self.kind(t).clone() {
            TyKind::Array(e, _) => {
                let d = self.drop_at("p->a[i]", e);
                return format!("for (size_t i = 0; i < sizeof p->a / sizeof *p->a; i++) {d}");
            }
            TyKind::Fallible(a, b) => {
                let (a, b) = (self.drop_at("p->u.ok", a), self.drop_at("p->u.error", b));
                return format!("if (p->failed) {{ {b}}} else {{ {a}}}");
            }
            TyKind::ErrorSet(ts) => {
                let mut out = String::from("switch (p->tag) { ");
                for (i, t) in ts.iter().enumerate() {
                    let _ = write!(out, "case {i}: {}break; ", self.drop_at(&format!("p->u.m{i}"), *t));
                }
                return out + "}";
            }
            TyKind::Fn(..) => return "ae_drop_fn(p);".into(),
            _ => {}
        }
        if let Some(name) = self.std_name(t)
            && let Some(body) = self.library_drop(t, &name)
        {
            return body;
        }
        if let Some(b) = self.distinct(t) {
            return self.drop_at("(*p)", b);
        }
        self.parts(t, |g, _, path, _, t| g.drop_at(&format!("p->{path}"), t)).unwrap_or_default()
    }

    /// Copies from one place to another.
    pub(super) fn copy_at(&mut self, to: &str, from: &str, t: Ty) -> String {
        if !self.drops(t) {
            return format!("{to} = {from}; ");
        }
        format!("{}(&{to}, &{from}); ", self.glue(Glue::Copy, t))
    }

    fn copy_body(&mut self, t: Ty) -> String {
        if !self.drops(t) {
            return "*to = *p;".into();
        }
        match self.kind(t).clone() {
            TyKind::Array(e, _) => {
                let c = self.copy_at("to->a[i]", "p->a[i]", e);
                return format!("for (size_t i = 0; i < sizeof p->a / sizeof *p->a; i++) {{ {c}}}");
            }
            TyKind::Fallible(a, b) => {
                let (a, b) = (self.copy_at("to->u.ok", "p->u.ok", a), self.copy_at("to->u.error", "p->u.error", b));
                return format!("to->failed = p->failed; if (p->failed) {{ {b}}} else {{ {a}}}");
            }
            TyKind::ErrorSet(ts) => {
                let mut out = String::from("to->tag = p->tag; switch (p->tag) { ");
                for (i, t) in ts.iter().enumerate() {
                    let c = self.copy_at(&format!("to->u.m{i}"), &format!("p->u.m{i}"), *t);
                    let _ = write!(out, "case {i}: {c}break; ");
                }
                return out + "}";
            }
            TyKind::Fn(..) => return "*to = ae_keep_fn(*p);".into(),
            _ => {}
        }
        if let Some(name) = self.std_name(t)
            && let Some(body) = self.library_copy(t, &name)
        {
            return body;
        }
        if let Some(b) = self.distinct(t) {
            return self.copy_at("(*to)", "(*p)", b);
        }
        let parts = self.parts(t, |g, _, path, _, t| g.copy_at(&format!("to->{path}"), &format!("p->{path}"), t));
        let tag = matches!(self.kind(t), TyKind::Adt(id, _) if matches!(self.p.adt(*id).shape, Shape::Variants(_)));
        format!("{}{}", if tag { "to->tag = p->tag; " } else { "" }, parts.unwrap_or_default())
    }

    fn default_body(&mut self, t: Ty) -> String {
        let zero = "memset(to, 0, sizeof *to);".to_string();
        match self.kind(t).clone() {
            TyKind::Int(_) | TyKind::Float(_) | TyKind::Bool | TyKind::Char | TyKind::Str => zero,
            TyKind::Array(e, _) => {
                let d = self.glue(Glue::Default, e);
                format!("for (size_t i = 0; i < sizeof to->a / sizeof *to->a; i++) {d}(&to->a[i]);")
            }
            TyKind::Tuple(ts) => {
                let mut out = String::new();
                for (i, t) in ts.iter().enumerate() {
                    let _ = write!(out, "{}(&to->f{i}); ", self.glue(Glue::Default, *t));
                }
                out
            }
            TyKind::Adt(id, args) => {
                if matches!(self.std_name(t).as_deref(), Some("String" | "Vec" | "Map" | "Set" | "Option")) {
                    return zero;
                }
                let a = self.p.lang_ability("Default");
                let user = self.infer().find_impl(t, a, &[]).is_some_and(|(i, _)| self.p.impl_(i).fns.contains_key("default"));
                if user {
                    return format!("*to = {};", self.ability_call("Default", "default", t, &[]));
                }
                let mut out = String::new();
                for (i, (_, t)) in self.parts_of(id, &args, None).into_iter().enumerate() {
                    let _ = write!(out, "{}(&to->f{i}); ", self.glue(Glue::Default, t));
                }
                out
            }
            _ => {
                let shown = self.p.show(t);
                self.missing(format!("the default value of `{shown}`"));
                zero
            }
        }
    }

    // ---- Comparing --------------------------------------------------------

    pub(super) fn equal_at(&mut self, a: &str, b: &str, t: Ty) -> String {
        match self.kind(t) {
            TyKind::Int(_) | TyKind::Float(_) | TyKind::Bool | TyKind::Char | TyKind::Refined(..) | TyKind::RawPtr(..) => {
                format!("{a} == {b}")
            }
            TyKind::Str => format!("ae_same({a}, {b})"),
            _ => format!("{}(&{a}, &{b})", self.glue(Glue::Equal, t)),
        }
    }

    fn equal_body(&mut self, t: Ty) -> String {
        let (e, inner) = self.peel("(*p)".into(), t);
        if inner != t {
            let (f, _) = self.peel("(*q)".into(), t);
            return format!("return {};", self.equal_at(&e, &f, inner));
        }
        if self.written(t, "Eq", "eq") {
            return format!("return {};", self.ability_call("Eq", "eq", t, &["(*p)", "(*q)"]));
        }
        if self.is_unit(t) {
            return "return true;".into();
        }
        if self.is_text(t) {
            let (a, b) = (self.slice_of("(*p)", t).unwrap(), self.slice_of("(*q)", t).unwrap());
            return format!("return ae_same({a}, {b});");
        }
        if let Some(elem) = self.element(t) {
            let (a, b) = (self.slice_of("(*p)", t).unwrap(), self.slice_of("(*q)", t).unwrap());
            let (c, one) = (self.c(elem), self.equal_at("x[i]", "y[i]", elem));
            return format!(
                "ae_slice a = {a}, b = {b}; if (a.len != b.len) return false; {c}* x = a.ptr; {c}* y = b.ptr; \
                 for (size_t i = 0; i < a.len; i++) if (!({one})) return false; return true;"
            );
        }
        if let TyKind::ErrorSet(ts) = self.kind(t).clone() {
            let mut out = String::from("if (p->tag != q->tag) return false; switch (p->tag) { ");
            for (i, t) in ts.iter().enumerate() {
                let one = self.equal_at(&format!("p->u.m{i}"), &format!("q->u.m{i}"), *t);
                let _ = write!(out, "case {i}: return {one}; ");
            }
            return out + "} return true;";
        }
        if let Some(b) = self.distinct(t) {
            return format!("return {};", self.equal_at("(*p)", "(*q)", b));
        }
        if let Some(name) = self.std_name(t)
            && let Some(body) = self.library_equal(t, &name)
        {
            return body;
        }
        let parts = self.parts(t, |g, _, path, _, t| {
            format!("if (!({})) return false; ", g.equal_at(&format!("p->{path}"), &format!("q->{path}"), t))
        });
        match parts {
            Some(parts) => {
                let tag = matches!(self.kind(t), TyKind::Adt(id, _) if matches!(self.p.adt(*id).shape, Shape::Variants(_)));
                format!("{}{parts} return true;", if tag { self.tags("if (P != Q) return false; ", t) } else { String::new() })
            }
            None => {
                let shown = self.p.show(t);
                self.missing(format!("comparing `{shown}`"));
                "return false;".into()
            }
        }
    }

    pub(super) fn compare_at(&mut self, a: &str, b: &str, t: Ty) -> String {
        match self.kind(t) {
            TyKind::Int(_) | TyKind::Bool | TyKind::Char => format!("(({a} > {b}) - ({a} < {b}))"),
            TyKind::Str => format!("ae_order({a}, {b})"),
            _ => format!("{}(&{a}, &{b})", self.glue(Glue::Compare, t)),
        }
    }

    fn compare_body(&mut self, t: Ty) -> String {
        let (e, inner) = self.peel("(*p)".into(), t);
        if inner != t {
            let (f, _) = self.peel("(*q)".into(), t);
            return format!("return {};", self.compare_at(&e, &f, inner));
        }
        if self.written(t, "Ord", "cmp") {
            return format!("return (int){}.tag - 1;", self.ability_call("Ord", "cmp", t, &["(*p)", "(*q)"]));
        }
        if self.is_unit(t) {
            return "return 0;".into();
        }
        if let TyKind::Float(_) = self.kind(t) {
            return "double x = *p, y = *q; int64_t a, b; memcpy(&a, &x, 8); memcpy(&b, &y, 8); \
                    if (a < 0) a ^= INT64_MAX; if (b < 0) b ^= INT64_MAX; return (a > b) - (a < b);"
                .into();
        }
        if self.is_text(t) {
            let (a, b) = (self.slice_of("(*p)", t).unwrap(), self.slice_of("(*q)", t).unwrap());
            return format!("return ae_order({a}, {b});");
        }
        if let Some(elem) = self.element(t) {
            let (a, b) = (self.slice_of("(*p)", t).unwrap(), self.slice_of("(*q)", t).unwrap());
            let (c, one) = (self.c(elem), self.compare_at("x[i]", "y[i]", elem));
            return format!(
                "ae_slice a = {a}, b = {b}; {c}* x = a.ptr; {c}* y = b.ptr; \
                 for (size_t i = 0; i < a.len && i < b.len; i++) {{ int o = {one}; if (o) return o; }} \
                 return (a.len > b.len) - (a.len < b.len);"
            );
        }
        if let Some(b) = self.distinct(t) {
            return format!("return {};", self.compare_at("(*p)", "(*q)", b));
        }
        if matches!(self.std_name(t).as_deref(), Some("Duration" | "Instant")) {
            return "return (*p > *q) - (*p < *q);".into();
        }
        let parts = self.parts(t, |g, _, path, _, t| {
            format!("{{ int o = {}; if (o) return o; }} ", g.compare_at(&format!("p->{path}"), &format!("q->{path}"), t))
        });
        match parts {
            Some(parts) => {
                let tag = matches!(self.kind(t), TyKind::Adt(id, _) if matches!(self.p.adt(*id).shape, Shape::Variants(_)));
                let tag = if tag { self.tags("if (P != Q) return P < Q ? -1 : 1; ", t) } else { String::new() };
                format!("{tag}{parts} return 0;")
            }
            None => {
                let shown = self.p.show(t);
                self.missing(format!("ordering `{shown}`"));
                "return 0;".into()
            }
        }
    }

    pub(super) fn hash_at(&mut self, e: &str, t: Ty, h: &str) -> String {
        match self.kind(t) {
            TyKind::Int(i) if i.bits == 128 => format!("ae_mix(ae_mix({h}, (uint64_t){e}), (uint64_t)({e} >> 64))"),
            TyKind::Int(_) | TyKind::Bool | TyKind::Char => format!("ae_mix({h}, (uint64_t){e})"),
            TyKind::Str => format!("ae_mix_bytes({h}, {e})"),
            _ => format!("{}(&{e}, {h})", self.glue(Glue::Hash, t)),
        }
    }

    fn hash_body(&mut self, t: Ty) -> String {
        let (e, inner) = self.peel("(*p)".into(), t);
        if inner != t {
            return format!("return {};", self.hash_at(&e, inner, "h"));
        }
        if self.is_unit(t) {
            return "return h;".into();
        }
        if self.is_text(t) {
            return format!("return ae_mix_bytes(h, {});", self.slice_of("(*p)", t).unwrap());
        }
        if let Some(elem) = self.element(t) {
            let (a, c) = (self.slice_of("(*p)", t).unwrap(), self.c(elem));
            let one = self.hash_at("x[i]", elem, "h");
            return format!("ae_slice a = {a}; {c}* x = a.ptr; h = ae_mix(h, a.len); for (size_t i = 0; i < a.len; i++) h = {one}; return h;");
        }
        if let Some(b) = self.distinct(t) {
            return format!("return {};", self.hash_at("(*p)", b, "h"));
        }
        match self.std_name(t).as_deref() {
            Some("Duration" | "Instant") => return "return ae_mix(h, (uint64_t)*p);".into(),
            Some("Handle") => return "return ae_mix(h, p->index ^ (uint64_t)p->generation << 32);".into(),
            _ => {}
        }
        if let TyKind::RawPtr(..) = self.kind(t) {
            return "return ae_mix(h, (uint64_t)*p);".into();
        }
        let parts = self.parts(t, |g, _, path, _, t| format!("h = {}; ", g.hash_at(&format!("p->{path}"), t, "h")));
        match parts {
            Some(parts) => {
                let tag = matches!(self.kind(t), TyKind::Adt(id, _) if matches!(self.p.adt(*id).shape, Shape::Variants(_)));
                format!("{}{parts} return h;", if tag { self.tags("h = ae_mix(h, P); ", t) } else { String::new() })
            }
            None => {
                let shown = self.p.show(t);
                self.missing(format!("a key of type `{shown}`"));
                "return h;".into()
            }
        }
    }

    // ---- Printing ---------------------------------------------------------

    /// Adds a value to the text that `out` points to.
    pub(super) fn display_at(&mut self, e: &str, t: Ty, out: &str) -> String {
        match *self.kind(t) {
            TyKind::Str => format!("ae_put({out}, ({e}).ptr, ({e}).len); "),
            TyKind::Int(i) if i.bits == 128 && !i.signed => format!("ae_put_big({out}, {e}); "),
            TyKind::Int(_) => format!("ae_put_int({out}, {e}); "),
            TyKind::Refined(b, ..) => self.display_at(e, b, out),
            _ => format!("{}(&{e}, {out}); ", self.glue(Glue::Display, t)),
        }
    }

    pub(super) fn debug_at(&mut self, e: &str, t: Ty, out: &str) -> String {
        match *self.kind(t) {
            TyKind::Int(_) => self.display_at(e, t, out),
            TyKind::Refined(b, ..) => self.debug_at(e, b, out),
            _ => format!("{}(&{e}, {out}); ", self.glue(Glue::Debug, t)),
        }
    }

    fn put(text: &str) -> String {
        if text.is_empty() {
            return String::new();
        }
        format!("ae_put(out, {}, {}); ", literal(text.as_bytes()), text.len())
    }

    fn display_body(&mut self, t: Ty) -> String {
        if matches!(self.kind(t), TyKind::Int(_) | TyKind::Str | TyKind::Refined(..)) {
            return self.display_at("(*p)", t, "out");
        }
        let (e, inner) = self.peel("(*p)".into(), t);
        if inner != t {
            return self.display_at(&e, inner, "out");
        }
        if self.written(t, "Display", "fmt") {
            return self.ability_call("Display", "fmt", t, &["(*p)", "(*out)"]) + ";";
        }
        if self.is_text(t) {
            let s = self.slice_of("(*p)", t).unwrap();
            return format!("ae_slice s = {s}; ae_put(out, s.ptr, s.len);");
        }
        match self.kind(t).clone() {
            TyKind::Any(..) => {
                self.need_kinds();
                return "ae_kinds[p->type].display(p->ptr, out);".into();
            }
            TyKind::Float(bits) => return format!("ae_put_float(out, *p, {}, 0);", bits == 32),
            TyKind::Bool => return "ae_put(out, *p ? \"true\" : \"false\", *p ? 4 : 5);".into(),
            TyKind::Char => return "ae_put_char(out, *p);".into(),
            TyKind::Fallible(a, b) => {
                let (a, b) = (self.display_at("p->u.ok", a, "out"), self.display_at("p->u.error", b, "out"));
                return format!("if (p->failed) {{ {b}}} else {{ {a}}}");
            }
            TyKind::ErrorSet(ts) => {
                let mut out = String::from("switch (p->tag) { ");
                for (i, t) in ts.iter().enumerate() {
                    let _ = write!(out, "case {i}: {}break; ", self.display_at(&format!("p->u.m{i}"), *t, "out"));
                }
                return out + "}";
            }
            TyKind::Adt(id, _) => {
                match self.std_name(t).as_deref() {
                    Some("Duration") => return "ae_put_duration(out, *p);".into(),
                    Some("Errno") => return "ae_put(out, \"system error \", 13); ae_put_int(out, p->f0);".into(),
                    _ => {}
                }
                if let Some(b) = self.distinct(t) {
                    return self.display_at("(*p)", b, "out");
                }
                if let Some(vs) = self.variants(id) {
                    // Errors of the library: the name in words
                    let mut out = String::from("switch (p->tag) { ");
                    for (v, info) in vs.iter().enumerate() {
                        let mut words = String::new();
                        for (i, c) in info.name.chars().enumerate() {
                            if c.is_uppercase() && i > 0 {
                                words.push(' ');
                            }
                            words.extend(c.to_lowercase());
                        }
                        let other = &*info.name == "Other" && info.fields.len() == 1;
                        let one = if other {
                            format!("{}ae_put_int(out, p->u.v{v}.f0); ", Self::put("system error "))
                        } else {
                            Self::put(&words)
                        };
                        let _ = write!(out, "case {v}: {one}break; ");
                    }
                    return out + "}";
                }
            }
            _ => {}
        }
        let shown = self.p.show(t);
        self.missing(format!("printing `{shown}`"));
        String::new()
    }

    /// Which characters `{x:?}` writes as numbers
    pub(super) fn need_hidden(&mut self) {
        if self.tables.insert("hidden") {
            self.ranges("ae_hidden", |c| c >= '\x7f' && c.escape_debug().next() == Some('\\'));
        }
    }

    /// A function that tells whether a character has some property
    pub(super) fn ranges(&mut self, name: &str, test: impl Fn(char) -> bool) {
        let mut ranges: Vec<(u32, u32)> = Vec::new();
        for c in (0..=0x10FFFFu32).filter_map(char::from_u32).filter(|c| test(*c)) {
            match ranges.last_mut() {
                Some((_, last)) if *last + 1 == c as u32 => *last = c as u32,
                _ => ranges.push((c as u32, c as u32)),
            }
        }
        let list: Vec<String> = ranges.iter().map(|(a, b)| format!("{{{a},{b}}}")).collect();
        let _ = writeln!(self.heads, "static bool {name}(uint32_t c);");
        let _ = writeln!(
            self.code,
            "static bool {name}(uint32_t c) {{\n    static const uint32_t ranges[][2] = {{{}}};\n    return ae_in_ranges(c, ranges, {});\n}}",
            list.join(","),
            ranges.len()
        );
    }

    fn debug_body(&mut self, t: Ty) -> String {
        if matches!(self.kind(t), TyKind::Int(_) | TyKind::Refined(..)) {
            return self.debug_at("(*p)", t, "out");
        }
        let (e, inner) = self.peel("(*p)".into(), t);
        if inner != t {
            return self.debug_at(&e, inner, "out");
        }
        let name = match self.kind(t) {
            TyKind::Adt(id, _) => self.p.adt(*id).name.clone(),
            _ => "".into(),
        };
        if let Some(b) = self.distinct(t) {
            return format!("{}{}ae_put_byte(out, ')');", Self::put(&format!("{name}(")), self.debug_at("(*p)", b, "out"));
        }
        if self.is_unit(t) {
            return Self::put("()");
        }
        if self.is_text(t) {
            self.need_hidden();
            return format!("ae_put_quoted(out, {}, ae_hidden);", self.slice_of("(*p)", t).unwrap());
        }
        if let Some(elem) = self.element(t) {
            let (a, c) = (self.slice_of("(*p)", t).unwrap(), self.c(elem));
            let one = self.debug_at("x[i]", elem, "out");
            return format!(
                "ae_slice a = {a}; {c}* x = a.ptr; ae_put_byte(out, '['); for (size_t i = 0; i < a.len; i++) {{ \
                 if (i) ae_put(out, \", \", 2); {one}}} ae_put_byte(out, ']');"
            );
        }
        match self.kind(t).clone() {
            TyKind::Any(..) => {
                self.need_kinds();
                return "ae_kinds[p->type].debug(p->ptr, out);".into();
            }
            TyKind::Bool => return self.display_body(t),
            TyKind::Float(bits) => return format!("ae_put_float(out, *p, {}, 1);", bits == 32),
            TyKind::Char => {
                self.need_hidden();
                return "ae_put_byte(out, '\\''); ae_put_escaped(out, *p, '\\'', ae_hidden); ae_put_byte(out, '\\'');".into();
            }
            TyKind::RawPtr(..) => return "if (*p) ae_put(out, \"<pointer>\", 9); else ae_put(out, \"null\", 4);".into(),
            TyKind::Fn(..) => return Self::put("<function>"),
            TyKind::Simd(e, n) => {
                let one = self.debug_at("p->a[i]", e, "out");
                return format!(
                    "ae_put_byte(out, '['); for (int i = 0; i < {n}; i++) {{ if (i) ae_put(out, \", \", 2); {one}}} ae_put_byte(out, ']');"
                );
            }
            TyKind::Mask(n) => {
                let one = self.debug_at("p->a[i]", Ty::BOOL, "out");
                return format!(
                    "ae_put_byte(out, '['); for (int i = 0; i < {n}; i++) {{ if (i) ae_put(out, \", \", 2); {one}}} ae_put_byte(out, ']');"
                );
            }
            TyKind::Fallible(a, b) => {
                let (a, b) = (self.debug_at("p->u.ok", a, "out"), self.debug_at("p->u.error", b, "out"));
                return format!("if (p->failed) {{ {b}}} else {{ {a}}}");
            }
            TyKind::ErrorSet(ts) => {
                let mut out = String::from("switch (p->tag) { ");
                for (i, t) in ts.iter().enumerate() {
                    let _ = write!(out, "case {i}: {}break; ", self.debug_at(&format!("p->u.m{i}"), *t, "out"));
                }
                return out + "}";
            }
            _ => {}
        }
        if let Some(lib) = self.std_name(t)
            && let Some(body) = self.library_debug(t, &lib)
        {
            return body;
        }
        let TyKind::Adt(id, args) = self.kind(t).clone() else {
            return self.debug_fields(t, "");
        };
        let Some(vs) = self.variants(id) else { return self.debug_fields(t, &name) };
        let mut out = self.tags("switch (P) { ", t);
        for (v, info) in vs.iter().enumerate() {
            let parts = self.parts_of(id, &args, Some(v as u32));
            let one = self.debug_list(&info.name, &format!("p->u.v{v}."), &parts);
            let _ = write!(out, "case {v}: {one}break; ");
        }
        out + "}"
    }

    fn debug_fields(&mut self, t: Ty, name: &str) -> String {
        let parts = match self.kind(t).clone() {
            TyKind::Tuple(ts) => ts.iter().map(|t| ("".into(), *t)).collect(),
            TyKind::Adt(id, args) => match self.p.shape(id) {
                Shape::Record(_) => self.parts_of(id, &args, None),
                _ => return Self::put(&format!("<{name}>")),
            },
            _ => {
                let shown = self.p.show(t);
                self.missing(format!("printing `{shown}`"));
                Vec::new()
            }
        };
        self.debug_list(name, "p->", &parts)
    }

    fn debug_list(&mut self, name: &str, path: &str, parts: &[(Rc<str>, Ty)]) -> String {
        if parts.is_empty() {
            return Self::put(name);
        }
        let mut out = String::new();
        let mut text = format!("{name}(");
        for (i, (n, t)) in parts.iter().enumerate() {
            if i > 0 {
                text += ", ";
            }
            if n.starts_with(|c: char| c.is_alphabetic() || c == '_') {
                text += &format!("{n}: ");
            }
            out += &Self::put(&std::mem::take(&mut text));
            out += &self.debug_at(&format!("{path}f{i}"), *t, "out");
        }
        out + &Self::put(")")
    }

    // ---- Conversions ------------------------------------------------------

    /// Conversions that happen by themselves
    pub(super) fn convert(&mut self, e: String, from: Ty, to: Ty) -> String {
        if from == to {
            return e;
        }
        if from == Ty::NEVER || from == Ty::ERROR || to == Ty::ERROR {
            let c = self.c(to);
            return format!("({{ {e}; {c} nothing; nothing; }})");
        }
        let key = Key::Convert(from, to);
        if let Some(f) = self.funcs.get(&key) {
            return format!("{}({e}, {})", f.name.clone(), self.at());
        }
        let name = self.fresh("conv");
        let (a, b) = (self.c(from), self.c(to));
        let head = format!("static inline {b} {name}({a} v, const char* at)");
        let _ = writeln!(self.heads, "{head};");
        self.funcs.insert(key, Func { name: name.clone(), sig: Sig { params: Vec::new(), result: to }, library: false });
        let body = self.convert_body(from, to);
        let _ = writeln!(self.code, "{head} {{ (void)at; {body} }}");
        format!("{name}({e}, {})", self.at())
    }

    /// The same inside a conversion, where `at` says where it happens
    fn convert_part(&mut self, e: &str, from: Ty, to: Ty) -> String {
        let out = self.convert(e.to_string(), from, to);
        let here = format!(", {})", self.at());
        match out.strip_suffix(&here) {
            Some(start) => format!("{start}, at)"),
            None => out,
        }
    }

    fn convert_body(&mut self, from: Ty, to: Ty) -> String {
        let (a, b) = (self.kind(from).clone(), self.kind(to).clone());
        let (ca, cb) = (self.c(from), self.c(to));
        match (&a, &b) {
            (TyKind::Fallible(ok1, e1), TyKind::Fallible(ok2, e2)) => {
                let ok = self.convert_part("v.u.ok", *ok1, *ok2);
                let error = self.convert_part("v.u.error", *e1, *e2);
                return format!(
                    "{cb} r; r.failed = v.failed; if (v.failed) r.u.error = {error}; else r.u.ok = {ok}; return r;"
                );
            }
            (_, TyKind::Fallible(ok, _)) => {
                let ok = self.convert_part("v", from, *ok);
                return format!("{cb} r; r.failed = false; r.u.ok = {ok}; return r;");
            }
            (TyKind::Fallible(ok, _), _) => return format!("return {};", self.convert_part("v.u.ok", *ok, to)),
            (TyKind::ErrorSet(xs), TyKind::ErrorSet(ys)) => {
                let mut out = format!("{cb} r; switch (v.tag) {{ ");
                for (i, x) in xs.iter().enumerate() {
                    if let Some(j) = ys.iter().position(|y| y == x) {
                        let _ = write!(out, "case {i}: r.tag = {j}; r.u.m{j} = v.u.m{i}; break; ");
                    }
                }
                return out + "default: __builtin_unreachable(); } return r;";
            }
            (_, TyKind::ErrorSet(ys)) => {
                if let Some(j) = ys.iter().position(|y| *y == from) {
                    return format!("{cb} r; r.tag = {j}; r.u.m{j} = v; return r;");
                }
            }
            (TyKind::ErrorSet(xs), _) if !matches!(b, TyKind::Any(..)) => {
                if let Some(i) = xs.iter().position(|x| *x == to) {
                    return format!("return v.u.m{i};");
                }
            }
            (TyKind::RegionPtr(x), TyKind::RegionPtr(y)) if matches!(self.kind(*y), TyKind::Any(..)) => {
                if matches!(self.kind(*x), TyKind::Any(..)) {
                    return "return v;".into();
                }
                return format!("return (ae_any){{v, {}}};", self.any_id(*x));
            }
            (TyKind::Any(..), TyKind::Any(..)) => return "return v;".into(),
            (_, TyKind::Any(..)) => {
                let (e, inner) = self.peel("v".into(), from);
                if matches!(self.kind(inner), TyKind::Any(..)) {
                    return format!("return {e};");
                }
                if inner != from {
                    return format!("return (ae_any){{&{e}, {}}};", self.any_id(inner));
                }
                return format!("return (ae_any){{ae_box(&v, sizeof v), {}}};", self.any_id(from));
            }
            (_, TyKind::Refined(base, lo, hi)) => {
                let inner = self.convert_part("v", from, *base);
                let c = self.c(*base);
                return format!(
                    "{c} n = {inner}; if (AE_UNLIKELY((i128)n < {} || (i128)n > {})) \
                     ae_trap(at, \"%s is outside the range {lo}..={hi}\", AE_SHOW(n, true)); return n;",
                    wide(*lo),
                    wide(*hi)
                );
            }
            (TyKind::Refined(base, ..), _) => return format!("return {};", self.convert_part("v", *base, to)),
            (TyKind::Tuple(xs), TyKind::Tuple(ys)) if xs.len() == ys.len() => {
                let mut out = format!("{cb} r; ");
                for (i, (x, y)) in xs.iter().zip(ys.iter()).enumerate() {
                    let _ = write!(out, "r.f{i} = {}; ", self.convert_part(&format!("v.f{i}"), *x, *y));
                }
                return out + "return r;";
            }
            (TyKind::Adt(x, xs), TyKind::Adt(y, ys)) if x == y => match self.std_name(to).as_deref() {
                Some("Own") if matches!(self.kind(ys[0]), TyKind::Any(..)) => {
                    return format!("return (ae_any){{v, {}}};", self.any_id(xs[0]));
                }
                Some("Option") => {
                    let inner = self.convert_part("v.u.v1.f0", xs[0], ys[0]);
                    return format!("{cb} r; r.tag = v.tag; if (v.tag) r.u.v1.f0 = {inner}; return r;");
                }
                _ => {}
            },
            (TyKind::Int(_), TyKind::Float(_)) | (TyKind::Float(_), TyKind::Float(_)) | (TyKind::Int(_), TyKind::Int(_)) => {
                return format!("return ({cb})v;");
            }
            (_, TyKind::Str | TyKind::Slice(_)) => {
                let (e, inner) = self.peel("v".into(), from);
                if !matches!(self.kind(inner), TyKind::Array(..))
                    && let Some(s) = self.slice_of(&e, inner)
                {
                    return format!("return {s};");
                }
            }
            _ => {}
        }
        if matches!(self.std_name(to).as_deref(), Some("Generator"))
            && let Some(body) = self.generator_from(from)
        {
            return body;
        }
        if self.std_name(to).as_deref() == Some("Format") && self.is_text(from) {
            return format!("ae_slice s = {}; return (ae_vec){{s.len, s.ptr, 0}};", self.slice_of("v", from).unwrap());
        }
        if ca == cb && !ca.starts_with('T') {
            return "return v;".into();
        }
        // A value that nobody uses. A text made of parts still ends where it
        // was made.
        if self.is_unit(to) && (!self.drops(from) || self.std_name(from).as_deref() == Some("Format")) {
            return "return (ae_unit){};".into();
        }
        let (x, y) = (self.p.show(from), self.p.show(to));
        self.missing(format!("turning `{x}` into `{y}`"));
        format!("{cb} r; return r;")
    }

    /// `u8(x)`: stops the program if the value doesn't fit.
    pub(super) fn convert_checked(&mut self, e: String, from: Ty, to: Ty) -> String {
        if matches!(self.kind(to), TyKind::Adt(..)) {
            return e; // a distinct type has the same value
        }
        let key = Key::Checked(from, to);
        if !self.funcs.contains_key(&key) {
            let name = self.fresh("to");
            let (a, b) = (self.c(from), self.c(to));
            self.funcs.insert(key.clone(), Func { name: name.clone(), sig: Sig { params: Vec::new(), result: to }, library: false });
            let head = format!("static inline {b} {name}({a} v, const char* at)");
            let _ = writeln!(self.heads, "{head};");
            let body = self.checked_body(from, to);
            let _ = writeln!(self.code, "{head} {{ (void)at; {body} }}");
        }
        format!("{}({e}, {})", self.funcs[&key].name.clone(), self.at())
    }

    fn checked_body(&mut self, from: Ty, to: Ty) -> String {
        let (e, inner) = self.peel("v".into(), from);
        let source = self.base(inner);
        let (base, limits) = match *self.kind(to) {
            TyKind::Refined(t, lo, hi) => (t, Some((lo, hi))),
            _ => (to, None),
        };
        let (c, shown) = (self.c(to), self.p.show(to));
        match (self.kind(source).clone(), self.kind(base).clone()) {
            (_, TyKind::Int(i)) => {
                let (lo, hi) = limits.unwrap_or((i.min(), i.max()));
                let signed = !matches!(self.kind(source), TyKind::Int(s) if s.bits == 128 && !s.signed);
                if !signed && base == source && limits.is_none() {
                    return format!("return {e};");
                }
                let read = if let TyKind::Float(bits) = *self.kind(source) {
                    let narrow = bits == 32;
                    format!(
                        "double whole = trunc({e}); if (!isfinite(whole) || fabs(whole) > 1e37) {{ ae_vec s = {{0}}; \
                         ae_put_float(&s, {e}, {narrow}, 0); ae_trap(at, \"%.*s doesn't fit in `{shown}`\", (int)s.len, (char*)s.data); }} \
                         i128 n = (i128)whole;"
                    )
                } else if signed {
                    format!("i128 n = {e};")
                } else {
                    // Above the largest signed number, nothing else fits.
                    format!(
                        "if ({e} >> 127) ae_trap(at, \"%s doesn't fit in `{shown}`, which holds {lo}..={hi}\", AE_SHOW({e}, false)); i128 n = {e};"
                    )
                };
                format!(
                    "{read} if (AE_UNLIKELY(n < {} || n > {})) ae_trap(at, \"%s doesn't fit in `{shown}`, which holds {lo}..={hi}\", \
                     AE_SHOW(n, true)); return ({c})n;",
                    wide(lo),
                    wide(hi)
                )
            }
            (_, TyKind::Float(_)) => format!("return ({c}){e};"),
            (TyKind::Int(_), TyKind::Char) => format!(
                "i128 n = {e}; if (n < 0 || n > 0x10FFFF || (n >= 0xD800 && n < 0xE000)) \
                 ae_trap(at, \"%s isn't the number of a character\", AE_SHOW(n, true)); return ({c})n;"
            ),
            _ => format!("return {e};"),
        }
    }

    // ---- Arithmetic -------------------------------------------------------

    fn int_operation(&mut self, op: BinaryOp, a: &str, b: &str, i: IntTy, ty: Ty, right: Ty) -> String {
        use BinaryOp::*;
        let (c, at) = (self.c(ty), self.at());
        let shown = literal(self.p.show(ty).as_bytes());
        let (width, stored) = (if i.bits == 0 { 64 } else { i.bits as u32 }, stored_bits(i));
        let s = i.signed;
        let (min, max) = (wide(i.min()), if i.bits == 128 && !s { "~(u128)0".into() } else { wide(i.max()) });
        // Keeps only the bits that the type has
        let fit = |e: String| match stored - width {
            0 => format!("({c})({e})"),
            n => format!("({c})(({c})(({c})({e}) << {n}) >> {n})"),
        };
        let unsigned = if stored == 128 { "u128" } else { "uint64_t" };
        let symbol = op.symbol();
        let set = format!("{c} x = {a}, y = {b};");
        match op {
            Add | Sub | Mul => {
                let name = match op {
                    Add => "add",
                    Sub => "sub",
                    _ => "mul",
                };
                if i.overflow == Overflow::Wrap {
                    return fit(format!("({unsigned}){a} {symbol} ({unsigned}){b}"));
                }
                let mut test = format!("__builtin_{name}_overflow(x, y, &r)");
                if stored != width {
                    let _ = write!(test, " || r < {min} || r > {max}");
                }
                let otherwise = if i.overflow == Overflow::Saturate {
                    match (op, s) {
                        (Add, true) => format!("r = y > 0 ? {max} : {min}"),
                        (Sub, true) => format!("r = y > 0 ? {min} : {max}"),
                        (_, true) => format!("r = (x < 0) != (y < 0) ? {min} : {max}"),
                        (Sub, false) => "r = 0".to_string(),
                        _ => format!("r = {max}"),
                    }
                } else {
                    format!("ae_overflow(x, \"{symbol}\", y, {s}, {shown}, {at})")
                };
                format!("({{ {set} {c} r; if (AE_UNLIKELY({test})) {otherwise}; r; }})")
            }
            Div | Rem => {
                let zero = format!("if (AE_UNLIKELY(y == 0)) ae_by_zero(x, \"{symbol}\", {s}, {at});");
                let special = match (op, s) {
                    (_, false) => String::new(),
                    (Rem, _) => "if (y == -1) y = 1;".to_string(),
                    _ => {
                        let far = match i.overflow {
                            Overflow::Trap => format!("ae_overflow(x, \"/\", y, true, {shown}, {at})"),
                            Overflow::Wrap => "y = 1".to_string(),
                            Overflow::Saturate => format!("x = -{max}"),
                        };
                        format!("if (AE_UNLIKELY(y == -1 && x == {min})) {far};")
                    }
                };
                format!("({{ {set} {zero} {special} ({c})(x {symbol} y); }})")
            }
            BitAnd | BitOr | BitXor => format!("(({c})({a} {symbol} {b}))"),
            Shl | Shr => {
                let r = self.c(right);
                let result = if op == Shl { fit(format!("({unsigned})x << y")) } else { format!("({c})(x >> y)") };
                format!(
                    "({{ {c} x = {a}; {r} y = {b}; if (AE_UNLIKELY(y < 0 || y >= {width})) \
                     ae_far_shift(x, \"{symbol}\", y, {s}, {width}, {shown}, {at}); {result}; }})"
                )
            }
            _ => unreachable!("comparisons are handled before"),
        }
    }

    /// An operator applied to two places
    pub(super) fn binary(&mut self, op: BinaryOp, a: &str, b: &str, left: Ty, right: Ty, ty: Ty) -> String {
        use BinaryOp::*;
        let ((a, left), (b, right)) = (self.peel(a.into(), left), self.peel(b.into(), right));
        let (x, y) = (self.base(left), self.base(right));
        let symbol = op.symbol();
        let compare = op.is_comparison();
        match (self.kind(x).clone(), self.kind(y).clone()) {
            (TyKind::Int(_), TyKind::Int(_)) if compare => return format!("({a} {symbol} {b})"),
            (TyKind::Int(i), TyKind::Int(_)) => return self.int_operation(op, &a, &b, i, x, y),
            (TyKind::Float(_), TyKind::Float(_)) => {
                let c = self.c(x);
                return match op {
                    Rem => format!("(({c})fmod({a}, {b}))"),
                    _ if compare => format!("({a} {symbol} {b})"),
                    _ => format!("(({c})({a} {symbol} {b}))"),
                };
            }
            (TyKind::Bool, TyKind::Bool) if matches!(op, BitAnd | BitOr | BitXor) => return format!("((bool)({a} {symbol} {b}))"),
            (TyKind::Bool, TyKind::Bool) | (TyKind::Char, TyKind::Char) if compare => return format!("({a} {symbol} {b})"),
            (TyKind::Simd(e, n), _) => {
                let (r, lane) = (self.c(ty), self.binary(op, "x.a[i]", "y.a[i]", e, e, e));
                let c = self.c(x);
                return format!("({{ {c} x = {a}, y = {b}; {r} r; for (int i = 0; i < {n}; i++) r.a[i] = {lane}; r; }})");
            }
            (TyKind::Mask(n), _) => {
                let c = self.c(x);
                return format!("({{ {c} x = {a}, y = {b}, r; for (int i = 0; i < {n}; i++) r.a[i] = x.a[i] {symbol} y.a[i]; r; }})");
            }
            _ => {}
        }
        if matches!(self.std_name(left).as_deref(), Some("Duration" | "Instant")) {
            if compare {
                return format!("({a} {symbol} {b})");
            }
            let IntTy { overflow, .. } = IntTy { signed: true, bits: 64, overflow: Overflow::Trap };
            return self.int_operation(op, &a, &b, IntTy { signed: true, bits: 64, overflow }, Ty::I64, Ty::I64);
        }
        match op {
            Eq | Ne => {
                let not = if op == Ne { "!" } else { "" };
                // A `String` and a `str`, a `Vec` and an array, and so on
                if left != right
                    && let (Some(s), Some(t)) = (self.slice_of(&a, left), self.slice_of(&b, right))
                {
                    let elem = self.element(left).unwrap_or(Ty::U8);
                    let slice = if self.is_text(left) { Ty::STR } else { self.p.types.make(TyKind::Slice(elem)) };
                    let test = self.equal_at("x", "y", slice);
                    return format!("({not}({{ ae_slice x = {s}, y = {t}; {test}; }}))");
                }
                format!("({not}{})", self.equal_at(&a, &b, left))
            }
            Lt | Le | Gt | Ge => {
                if left != right
                    && let (Some(s), Some(t)) = (self.slice_of(&a, left), self.slice_of(&b, right))
                {
                    let elem = self.element(left).unwrap_or(Ty::U8);
                    let slice = if self.is_text(left) { Ty::STR } else { self.p.types.make(TyKind::Slice(elem)) };
                    let test = self.compare_at("x", "y", slice);
                    return format!("(({{ ae_slice x = {s}, y = {t}; {test}; }}) {symbol} 0)");
                }
                format!("({} {symbol} 0)", self.compare_at(&a, &b, left))
            }
            _ => {
                let (ability, method) = match op {
                    Add => ("Add", "add"),
                    Sub => ("Sub", "sub"),
                    Mul => ("Mul", "mul"),
                    Div => ("Div", "div"),
                    Rem => ("Rem", "rem"),
                    BitAnd => ("BitAnd", "bit_and"),
                    BitOr => ("BitOr", "bit_or"),
                    _ => ("BitXor", "bit_xor"),
                };
                self.ability_call(ability, method, left, &[&a, &b])
            }
        }
    }

    pub(super) fn negate(&mut self, e: &str, t: Ty) -> String {
        let (e, t) = self.peel(e.into(), t);
        let base = self.base(t);
        match self.kind(base).clone() {
            TyKind::Int(i) => {
                let (c, at) = (self.c(base), self.at());
                let shown = self.p.show(base);
                let lowest = if i.signed { format!("x == {}", wide(i.min())) } else { "x != 0".into() };
                let far = match i.overflow {
                    Overflow::Trap => format!("ae_trap({at}, \"-(%s) doesn't fit in `{shown}`\", AE_SHOW(x, {}))", i.signed),
                    Overflow::Wrap => "(void)0".into(),
                    Overflow::Saturate => format!("return_ = {}", if i.signed { wide(i.max()) } else { "0".into() }),
                };
                format!("({{ {c} x = {e}; {c} return_ = ({c})-x; if (AE_UNLIKELY({lowest})) {far}; return_; }})")
            }
            TyKind::Float(_) => format!("(-{e})"),
            TyKind::Simd(_, n) => {
                let c = self.c(base);
                format!("({{ {c} x = {e}; for (int i = 0; i < {n}; i++) x.a[i] = -x.a[i]; x; }})")
            }
            _ if self.std_name(t).as_deref() == Some("Duration") => format!("(-{e})"),
            _ => self.ability_call("Neg", "neg", t, &[&e]),
        }
    }

    pub(super) fn invert(&mut self, e: &str, t: Ty) -> String {
        let (e, t) = self.peel(e.into(), t);
        let base = self.base(t);
        let c = self.c(base);
        match self.kind(base).clone() {
            TyKind::Int(i) => match stored_bits(i) - if i.bits == 0 { 64 } else { i.bits as u32 } {
                0 => format!("(({c})~{e})"),
                n => format!("(({c})(({c})(({c})~{e} << {n}) >> {n}))"),
            },
            TyKind::Mask(n) => format!("({{ {c} x = {e}; for (int i = 0; i < {n}; i++) x.a[i] = !x.a[i]; x; }})"),
            _ => {
                self.missing("`~` for this type");
                e
            }
        }
    }
}
