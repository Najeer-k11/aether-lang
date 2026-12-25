//! Prints what `program.rs` finds out: every declaration, and what the names
//! in it mean. The compiler in `aetherc` prints the same, so that the two can
//! be compared.

use std::fmt::Write;
use std::rc::Rc;

use crate::program::*;
use crate::types::*;

/// Only the declarations of some modules, or all.
pub fn dump(p: &Program, only: Option<&[ModId]>) -> String {
    let mut d = Dump { p, out: String::new() };
    let shown = |m: ModId| only.is_none_or(|ms| ms.contains(&m));
    for (i, m) in p.modules.iter().enumerate().filter(|(i, _)| shown(ModId(*i as u32))) {
        d.module(i, m);
    }
    for (i, t) in p.adts.iter().enumerate().filter(|(_, t)| shown(t.env.module)) {
        d.type_info(i, t);
    }
    for (i, a) in p.abilities.iter().enumerate().filter(|(_, a)| shown(a.env.module)) {
        d.ability(i, a);
    }
    for (i, f) in p.fns.iter().enumerate().filter(|(_, f)| shown(f.env.module)) {
        d.function(i, f);
    }
    for (i, c) in p.consts.iter().enumerate().filter(|(_, c)| shown(c.env.module)) {
        let ty = c.ty.map_or("?".into(), |t| d.ty(t));
        d.line(format!("const {i} {}: {ty} {}", c.decl.name.text, d.env(&c.env)));
    }
    for (i, b) in p.impls.iter().enumerate().filter(|(_, b)| shown(b.env.module)) {
        d.block(i, b);
    }
    for (env, id, args, span) in p.applied.iter().filter(|(env, ..)| shown(env.module)) {
        d.line(format!("applied type {}[{}] at {}..{} {}", id.0, d.types(args), span.start, span.end, d.env(env)));
    }
    if only.is_none() {
        for (name, def) in sorted(&p.prelude) {
            d.line(format!("prelude {name} = {}", d.def(def)));
        }
        for (name, all) in sorted(&p.methods) {
            d.line(format!("methods {name}:{}", all.iter().map(|(i, f)| format!(" {}.{}", i.0, f.0)).collect::<String>()));
        }
        for (name, all) in sorted(&p.method_consts) {
            d.line(format!("constants {name}:{}", all.iter().map(|(i, c)| format!(" {}.{}", i.0, c.0)).collect::<String>()));
        }
        for (name, all) in sorted(&p.ability_methods) {
            d.line(format!("required {name}:{}", all.iter().map(|(a, f)| format!(" {}.{}", a.0, f.0)).collect::<String>()));
        }
        for a in 0..p.abilities.len() as u32 {
            let all = p.impls_of.get(&AbilityId(a)).into_iter().flatten();
            d.line(format!("blocks of {}:{}", p.ability(AbilityId(a)).name, all.map(|i| format!(" {}", i.0)).collect::<String>()));
        }
    }
    let t = p.types.count();
    d.line(format!("{t} types, {} parameters, {} functions, {} blocks", p.params.len(), p.fns.len(), p.impls.len()));
    d.out
}

fn sorted<T>(names: &Names<T>) -> Vec<(&Rc<str>, &T)> {
    let mut all: Vec<_> = names.iter().collect();
    all.sort_by_key(|(n, _)| *n);
    all
}

struct Dump<'p> {
    p: &'p Program,
    out: String,
}

impl Dump<'_> {
    fn line(&mut self, text: String) {
        let _ = writeln!(self.out, "{text}");
    }

    /// The number shows whether two types with the same name are the same.
    fn ty(&self, t: Ty) -> String {
        format!("{}#{}", self.p.show(t), t.0)
    }

    fn types(&self, ts: &[Ty]) -> String {
        ts.iter().map(|t| self.ty(*t)).collect::<Vec<_>>().join(", ")
    }

    fn def(&self, d: &Def) -> String {
        match d {
            Def::Namespace(path) => format!("namespace {path}"),
            Def::Module(m) => format!("module {}", self.p.module(*m).path),
            Def::Type(t) => format!("type {}", t.0),
            Def::Ability(a) => format!("ability {}", a.0),
            Def::Fn(f) => format!("function {}", f.0),
            Def::Const(c) => format!("const {}", c.0),
            Def::Builtin(t) => format!("built-in {}", self.ty(*t)),
        }
    }

    fn bounds(&self, bounds: &[Bound]) -> String {
        bounds.iter().map(|(a, args)| format!("{}.{}[{}]", self.p.ability(*a).name, a.0, self.types(args))).collect::<Vec<_>>().join(" + ")
    }

    fn params(&self, ps: &[ParamId]) -> String {
        let one = |p: &ParamId| {
            let info = self.p.param(*p);
            let kind = match info.kind {
                ParamKind::Type => "type".into(),
                ParamKind::Value(t) => format!("value {}", self.ty(t)),
                ParamKind::Effect => "effect".into(),
            };
            format!("{}.{} {kind}: {}", info.name, p.0, self.bounds(&info.bounds))
        };
        format!("[{}]", ps.iter().map(one).collect::<Vec<_>>().join(", "))
    }

    fn env(&self, e: &Env) -> String {
        let mut out = format!("in {} {}", self.p.module(e.module).path, self.params(&e.params));
        if let Some(t) = e.self_ty {
            out += &format!(" self {}", self.ty(t));
        }
        if let Some(a) = e.ability {
            out += &format!(" ability {}", a.0);
        }
        if let Some(b) = e.block {
            out += &format!(" block {}", b.0);
        }
        out
    }

    fn module(&mut self, i: usize, m: &ModuleInfo) {
        self.line(format!("module {i} {} interface: {}", m.path, m.interface));
        for (name, (def, exported)) in sorted(&m.names) {
            self.line(format!("  {}{name} = {}", if *exported { "export " } else { "" }, self.def(def)));
        }
        for (name, def) in sorted(&m.imports) {
            self.line(format!("  import {name} = {}", self.def(def)));
        }
        for (name, all) in sorted(&m.variants) {
            self.line(format!("  variant {name}:{}", all.iter().map(|(t, i)| format!(" {}.{i}", t.0)).collect::<String>()));
        }
    }

    fn fields(&self, fields: &[FieldInfo]) -> String {
        let one = |f: &FieldInfo| {
            let (before, after) = (if f.exported { "export " } else { "" }, if f.has_default { " = ..." } else { "" });
            format!("{before}{}: {}{after}", f.name, self.ty(f.ty))
        };
        fields.iter().map(one).collect::<Vec<_>>().join(", ")
    }

    fn type_info(&mut self, i: usize, t: &TypeInfo) {
        let shape = match &t.shape {
            Shape::Pending => "pending".into(),
            Shape::Busy => "busy".into(),
            Shape::Record(fs) => format!("record({})", self.fields(fs)),
            Shape::Variants(vs) => {
                vs.iter().map(|v| format!("| {}({})", v.name, self.fields(&v.fields))).collect::<Vec<_>>().join(" ")
            }
            Shape::Alias(t) => format!("alias {}", self.ty(*t)),
            Shape::Distinct(t) => format!("distinct {}", self.ty(*t)),
            Shape::Opaque => "opaque".into(),
        };
        self.line(format!("type {i} {} {} = {shape}", t.name, self.env(&t.env)));
    }

    fn ability(&mut self, i: usize, a: &AbilityInfo) {
        let head = format!("ability {i} {} {} {} of ", a.name, self.env(&a.env), self.params(&[a.self_param]));
        self.line(format!("{head}{} needs {}", self.params(&a.params), self.bounds(&a.supers)));
        for (name, f) in sorted(&a.fns) {
            self.line(format!("  {name} = function {}", f.0));
        }
        for (name, t) in sorted(&a.consts) {
            self.line(format!("  const {name}: {}", self.ty(*t)));
        }
    }

    fn function(&mut self, i: usize, f: &FnInfo) {
        let s = &f.sig;
        let owner = match s.owner {
            Owner::None => String::new(),
            Owner::Impl(i) => format!(" of block {}", i.0),
            Owner::Ability(a) => format!(" of ability {}", a.0),
        };
        let given = |t: Option<Ty>| t.map_or("?".into(), |t| self.ty(t));
        let mut line = format!("function {i} {}{owner} {} {}(", s.name, self.env(&f.env), self.params(&s.generics));
        if let Some(c) = s.self_convention {
            line += &format!("{c:?} self; ");
        }
        for p in &s.params {
            let label = p.label.as_ref().map_or(String::new(), |l| format!("{l} "));
            line += &format!("{:?} {label}{}: {}{}; ", p.convention, p.name, self.ty(p.ty), if p.has_default { " = ..." } else { "" });
        }
        line += &format!("): {} ! {} outer: {}", given(s.ret), given(s.errors), s.outer);
        for (word, set) in [("trust", s.uses_trust), ("projects", s.projects), ("export", s.exported)] {
            if set {
                line += &format!(" {word}");
            }
        }
        self.line(line);
    }

    fn block(&mut self, i: usize, b: &ImplInfo) {
        let ability = b.ability.as_ref().map_or("has".into(), |a| format!("can {}", self.bounds(std::slice::from_ref(a))));
        let derived = if b.derived { " derived" } else { "" };
        self.line(format!("block {i} {} {ability}{derived} at {}..{} {}", self.ty(b.ty), b.span.start, b.span.end, self.env(&b.env)));
        for (name, f) in sorted(&b.fns) {
            self.line(format!("  {name} = function {}", f.0));
        }
        for (name, t) in sorted(&b.types) {
            self.line(format!("  type {name} = {}", self.ty(*t)));
        }
        for (name, c) in sorted(&b.consts) {
            self.line(format!("  const {name} = const {}", c.0));
        }
    }
}
