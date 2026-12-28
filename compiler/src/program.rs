//! Loads modules and resolves every name that appears in a declaration.

use std::collections::HashMap;
use std::rc::Rc;

use crate::ast::*;
use crate::syntax::Diagnostic;
use crate::types::*;

pub type Names<T> = HashMap<Rc<str>, T>;

/// Interfaces of the standard library, compiled in.
const STD: &[(&str, &str)] = &[
    ("core.prelude", include_str!("../std/core/prelude.ae")),
    ("core.mem", include_str!("../std/core/mem.ae")),
    ("core.ptr", include_str!("../std/core/ptr.ae")),
    ("core.sync", include_str!("../std/core/sync.ae")),
    ("core.arch", include_str!("../std/core/arch.ae")),
    ("core.simd", include_str!("../std/core/simd.ae")),
    ("alloc.collections", include_str!("../std/alloc/collections.ae")),
    ("alloc.string", include_str!("../std/alloc/string.ae")),
    ("alloc.region", include_str!("../std/alloc/region.ae")),
    ("std.io", include_str!("../std/std/io.ae")),
    ("std.fs", include_str!("../std/std/fs.ae")),
    ("std.net", include_str!("../std/std/net.ae")),
    ("std.time", include_str!("../std/std/time.ae")),
    ("std.rt", include_str!("../std/std/rt.ae")),
    ("std.task", include_str!("../std/std/task.ae")),
    ("std.thread", include_str!("../std/std/thread.ae")),
    ("std.sync", include_str!("../std/std/sync.ae")),
    ("std.env", include_str!("../std/std/env.ae")),
    ("std.log", include_str!("../std/std/log.ae")),
    ("std.os.posix", include_str!("../std/std/os/posix.ae")),
];

/// Modules whose names need no import, plus single names from others.
const PRELUDE_MODULES: [&str; 4] = ["core.prelude", "alloc.collections", "alloc.string", "alloc.region"];
const PRELUDE_NAMES: [(&str, &str); 1] = [("core.sync", "Atomic")];
const ROOTS: [&str; 3] = ["core", "alloc", "std"];

#[derive(Clone, Debug, PartialEq)]
pub enum Def {
    /// Part of a module path that is no module itself, such as `std.os`
    Namespace(Rc<str>),
    Module(ModId),
    Type(TypeId),
    Ability(AbilityId),
    Fn(FnId),
    Const(ConstId),
    Builtin(Ty),
}

pub struct ModuleInfo {
    pub path: Rc<str>,
    pub interface: bool,
    pub ast: Rc<Module>,
    /// Definitions, with whether they are exported
    pub names: Names<(Def, bool)>,
    /// The same in the order of the source, so that all numbers given out
    /// later are the same each time
    pub order: Vec<(Rc<str>, Def)>,
    pub imports: Names<Def>,
    pub variants: Names<Vec<(TypeId, usize)>>,
}

/// Where a type or expression is written: what its names can refer to.
#[derive(Clone)]
pub struct Env {
    pub module: ModId,
    pub params: Rc<[ParamId]>,
    pub self_ty: Option<Ty>,
    /// Inside this ability, `Self.Item` is one of its types.
    pub ability: Option<AbilityId>,
    /// Inside this `has` or `can` block; its types can be named directly.
    pub block: Option<ImplId>,
}

#[derive(Clone, Debug, PartialEq)]
pub enum ParamKind {
    Type,
    Value(Ty),
    /// `e` in `uses e`
    Effect,
}

pub struct ParamInfo {
    pub name: Rc<str>,
    pub kind: ParamKind,
    pub bounds: Vec<Bound>,
}

#[derive(Clone, Debug)]
pub struct FieldInfo {
    pub name: Rc<str>,
    pub ty: Ty,
    pub exported: bool,
    pub has_default: bool,
}

pub struct VariantInfo {
    pub name: Rc<str>,
    pub fields: Rc<[FieldInfo]>,
}

#[derive(Clone)]
pub enum Shape {
    Pending,
    Busy,
    Record(Rc<[FieldInfo]>),
    Variants(Rc<[VariantInfo]>),
    Alias(Ty),
    Distinct(Ty),
    Opaque,
}

pub struct TypeInfo {
    pub name: Rc<str>,
    pub decl: Rc<TypeDecl>,
    pub env: Env,
    pub shape: Shape,
}

pub struct ParamSig {
    pub convention: Convention,
    pub label: Option<Rc<str>>,
    pub name: Rc<str>,
    pub ty: Ty,
    pub has_default: bool,
}

#[derive(Clone, Copy, PartialEq)]
pub enum Owner {
    None,
    Impl(ImplId),
    Ability(AbilityId),
}

pub struct FnSig {
    pub name: Rc<str>,
    pub owner: Owner,
    /// Parameters of the enclosing block first, then the function's own
    pub generics: Rc<[ParamId]>,
    pub outer: usize,
    pub self_convention: Option<Convention>,
    /// Without `self`
    pub params: Vec<ParamSig>,
    /// None when it is inferred from the body
    pub ret: Option<Ty>,
    /// None when inferred; `never` when the function can't fail
    pub errors: Option<Ty>,
    pub uses_trust: bool,
    /// Arguments may be passed as `edit` to get mutable projections
    pub projects: bool,
    pub exported: bool,
}

#[derive(Clone, Copy, PartialEq)]
pub enum Inferred {
    Todo,
    Busy,
    /// Result and error type
    Done(Ty, Ty),
}

pub struct FnInfo {
    pub sig: Rc<FnSig>,
    pub decl: Rc<FnDecl>,
    pub env: Env,
    pub inferred: Inferred,
}

pub struct ImplInfo {
    pub env: Env,
    pub ty: Ty,
    pub ability: Option<Bound>,
    pub fns: Names<FnId>,
    pub types: Names<Ty>,
    pub consts: Names<ConstId>,
    pub span: Span,
    pub derived: bool,
}

pub struct AbilityInfo {
    pub name: Rc<str>,
    pub decl: Rc<AbilityDecl>,
    pub env: Env,
    pub self_param: ParamId,
    pub params: Rc<[ParamId]>,
    pub supers: Vec<Bound>,
    pub fns: Names<FnId>,
    pub consts: Names<Ty>,
}

pub struct ConstInfo {
    pub decl: Rc<ConstDecl>,
    pub env: Env,
    /// None until known, or while being inferred
    pub ty: Option<Ty>,
    pub busy: bool,
}

/// Everything known about the program.
#[derive(Default)]
pub struct Program {
    pub types: Types,
    pub modules: Vec<ModuleInfo>,
    pub module_ids: Names<ModId>,
    pub prelude: Names<Def>,
    pub adts: Vec<TypeInfo>,
    pub abilities: Vec<AbilityInfo>,
    pub fns: Vec<FnInfo>,
    pub impls: Vec<ImplInfo>,
    pub consts: Vec<ConstInfo>,
    pub params: Vec<ParamInfo>,
    /// Methods from `has` blocks, by name
    pub methods: Names<Vec<(ImplId, FnId)>>,
    pub method_consts: Names<Vec<(ImplId, ConstId)>>,
    /// Methods that abilities require or provide, by name
    pub ability_methods: Names<Vec<(AbilityId, FnId)>>,
    pub impls_of: HashMap<AbilityId, Vec<ImplId>>,
    /// Written types whose arguments must have the abilities that the type
    /// asks for. This can only be checked once everything is known.
    pub applied: Vec<(Env, TypeId, Rc<[Ty]>, Span)>,
    /// What the type checker learned, for the ownership checker
    pub facts: HashMap<ModId, crate::facts::Facts>,
    pub errors: Vec<(ModId, Diagnostic)>,
}

impl Program {
    /// Takes parsed modules with their dotted paths. Returns their ids.
    pub fn load(modules: Vec<(String, Module)>) -> (Program, Vec<ModId>) {
        let mut p = Program::default();
        for (path, src) in STD {
            let parsed = crate::parser::parse_interface(src);
            assert!(parsed.errors.is_empty(), "{path}: {:#?}", parsed.errors);
            p.add_module(path, crate::lower::lower(src, &parsed.tree), true);
        }
        let users = modules.into_iter().map(|(path, ast)| p.add_module(&path, ast, false)).collect();

        let all: Vec<ModId> = (0..p.modules.len() as u32).map(ModId).collect();
        for m in &all {
            p.declare(*m);
        }
        p.build_prelude();
        for m in &all {
            p.imports(*m);
        }
        p.type_headers();
        for i in 0..p.adts.len() {
            p.shape(TypeId(i as u32));
        }
        for m in &all {
            p.signatures(*m);
        }
        (p, users)
    }

    fn add_module(&mut self, path: &str, ast: Module, interface: bool) -> ModId {
        let id = ModId(self.modules.len() as u32);
        self.modules.push(ModuleInfo {
            path: path.into(),
            interface,
            ast: Rc::new(ast),
            names: Names::new(),
            order: Vec::new(),
            imports: Names::new(),
            variants: Names::new(),
        });
        self.module_ids.insert(path.into(), id);
        id
    }

    pub fn error(&mut self, module: ModId, span: Span, message: impl Into<String>, help: Option<String>) {
        let d = Diagnostic { start: span.start, end: span.end, message: message.into(), help, notes: Vec::new() };
        self.report(module, d);
    }

    pub fn report(&mut self, module: ModId, d: Diagnostic) {
        if !self.errors.iter().any(|(m, e)| *m == module && *e == d) {
            self.errors.push((module, d));
        }
    }

    pub fn module(&self, m: ModId) -> &ModuleInfo {
        &self.modules[m.0 as usize]
    }

    pub fn adt(&self, t: TypeId) -> &TypeInfo {
        &self.adts[t.0 as usize]
    }

    pub fn ability(&self, a: AbilityId) -> &AbilityInfo {
        &self.abilities[a.0 as usize]
    }

    pub fn func(&self, f: FnId) -> &FnInfo {
        &self.fns[f.0 as usize]
    }

    pub fn impl_(&self, i: ImplId) -> &ImplInfo {
        &self.impls[i.0 as usize]
    }

    pub fn param(&self, p: ParamId) -> &ParamInfo {
        &self.params[p.0 as usize]
    }

    /// An ability or type of the standard library.
    pub fn lang_ability(&self, name: &str) -> AbilityId {
        match self.prelude.get(name) {
            Some(Def::Ability(a)) => *a,
            other => panic!("the prelude has no ability {name}: {other:?}"),
        }
    }

    pub fn lang_type(&self, module: &str, name: &str) -> TypeId {
        match self.modules[self.module_ids[module].0 as usize].names.get(name) {
            Some((Def::Type(t), _)) => *t,
            other => panic!("{module} has no type {name}: {other:?}"),
        }
    }

    // ---- Declarations -----------------------------------------------------

    fn define(&mut self, m: ModId, name: &Name, def: Def, exported: bool) {
        let module = &mut self.modules[m.0 as usize];
        let exported = exported || module.interface;
        module.order.push((name.text.clone(), def.clone()));
        if module.names.insert(name.text.clone(), (def, exported)).is_some() {
            self.error(m, name.span, format!("`{}` is defined twice in this module", name.text), None);
        } else if self.builtin_type(&name.text).is_some() {
            self.error(m, name.span, format!("`{}` is the name of a built-in type", name.text), None);
        }
    }

    fn empty_env(&self, module: ModId) -> Env {
        Env { module, params: Rc::new([]), self_ty: None, ability: None, block: None }
    }

    fn declare(&mut self, m: ModId) {
        if &*self.module(m).path == "core.simd" {
            for (name, elem, lanes) in [("f32x4", 32, 4), ("f32x8", 32, 8), ("f64x4", 64, 4)] {
                let elem = self.types.make(TyKind::Float(elem));
                let ty = self.types.make(TyKind::Simd(elem, lanes));
                self.modules[m.0 as usize].names.insert(name.into(), (Def::Builtin(ty), true));
            }
            for (name, lanes) in [("mask4", 4), ("mask8", 8)] {
                let ty = self.types.make(TyKind::Mask(lanes));
                self.modules[m.0 as usize].names.insert(name.into(), (Def::Builtin(ty), true));
            }
        }
        let ast = self.module(m).ast.clone();
        let env = self.empty_env(m);
        for item in &ast.items {
            match item {
                Item::Type(decl) => {
                    let id = TypeId(self.adts.len() as u32);
                    self.adts.push(TypeInfo {
                        name: decl.name.text.clone(),
                        decl: decl.clone(),
                        env: env.clone(),
                        shape: Shape::Pending,
                    });
                    self.define(m, &decl.name, Def::Type(id), decl.exported);
                    if let TypeDef::Variants(vs) = &decl.def {
                        for (i, v) in vs.iter().enumerate() {
                            let known = self.modules[m.0 as usize].variants.entry(v.name.text.clone()).or_default();
                            if known.iter().any(|(t, _)| *t == id) {
                                let message = format!("the variant `{}` is listed twice", v.name.text);
                                self.error(m, v.name.span, message, None);
                            } else {
                                known.push((id, i));
                            }
                        }
                    }
                }
                Item::Ability(decl) => {
                    let id = AbilityId(self.abilities.len() as u32);
                    let self_param = self.new_param("Self".into(), ParamKind::Type);
                    self.abilities.push(AbilityInfo {
                        name: decl.name.text.clone(),
                        decl: decl.clone(),
                        env: env.clone(),
                        self_param,
                        params: Rc::new([]),
                        supers: Vec::new(),
                        fns: Names::new(),
                        consts: Names::new(),
                    });
                    self.define(m, &decl.name, Def::Ability(id), decl.exported);
                }
                Item::Fn(decl) => {
                    // The signature is filled in once all types are known.
                    let id = self.add_fn(decl.clone(), env.clone(), Owner::None);
                    self.define(m, &decl.name, Def::Fn(id), decl.exported);
                }
                Item::Const(decl) => {
                    let id = self.add_const(decl.clone(), env.clone());
                    self.define(m, &decl.name, Def::Const(id), decl.exported);
                }
                Item::Has(_) | Item::Can(_) => {}
            }
        }
    }

    fn add_fn(&mut self, decl: Rc<FnDecl>, env: Env, owner: Owner) -> FnId {
        let sig = FnSig {
            name: decl.name.text.clone(),
            owner,
            generics: Rc::new([]),
            outer: 0,
            self_convention: None,
            params: Vec::new(),
            ret: None,
            errors: None,
            uses_trust: false,
            projects: false,
            exported: false,
        };
        self.fns.push(FnInfo { sig: Rc::new(sig), decl, env, inferred: Inferred::Todo });
        FnId(self.fns.len() as u32 - 1)
    }

    fn add_const(&mut self, decl: Rc<ConstDecl>, env: Env) -> ConstId {
        self.consts.push(ConstInfo { decl, env, ty: None, busy: false });
        ConstId(self.consts.len() as u32 - 1)
    }

    pub fn new_param(&mut self, name: Rc<str>, kind: ParamKind) -> ParamId {
        self.params.push(ParamInfo { name, kind, bounds: Vec::new() });
        ParamId(self.params.len() as u32 - 1)
    }

    fn build_prelude(&mut self) {
        for path in PRELUDE_MODULES {
            for (name, (def, _)) in &self.modules[self.module_ids[path].0 as usize].names {
                self.prelude.insert(name.clone(), def.clone());
            }
        }
        for (path, name) in PRELUDE_NAMES {
            let def = self.modules[self.module_ids[path].0 as usize].names[name].0.clone();
            self.prelude.insert(name.into(), def);
        }
    }

    fn imports(&mut self, m: ModId) {
        let ast = self.module(m).ast.clone();
        for import in &ast.imports {
            if import.c_header {
                self.error(m, import.span, "importing C headers isn't supported yet", None);
                continue;
            }
            let Some(base) = self.import_path(m, None, &import.path) else { continue };
            let mut found = Vec::new();
            match &import.list {
                None => found.push((import.alias.clone().or(import.path.last().cloned()), base)),
                Some(list) => {
                    for path in list {
                        if let Some(def) = self.import_path(m, Some(base.clone()), path) {
                            found.push((path.last().cloned(), def));
                        }
                    }
                }
            }
            for (name, def) in found {
                let Some(name) = name else { continue };
                let module = &mut self.modules[m.0 as usize];
                if module.names.contains_key(&name.text) {
                    let message = format!("`{}` is imported and also defined in this module", name.text);
                    self.error(m, name.span, message, Some("import it under another name: `import other = path`".into()));
                } else if let Some(old) = module.imports.insert(name.text.clone(), def.clone())
                    && old != def
                {
                    self.error(m, name.span, format!("`{}` is imported twice with different meanings", name.text), None);
                }
            }
        }
    }

    fn import_path(&mut self, m: ModId, base: Option<Def>, path: &[Name]) -> Option<Def> {
        let mut current = base;
        for (i, name) in path.iter().enumerate() {
            let next = match &current {
                None => self.root(&name.text),
                Some(def) => self.member(m, def, &name.text),
            };
            match next {
                Some(def) => current = Some(def),
                None => {
                    let outer: Vec<&str> = path[..i].iter().map(|n| &*n.text).collect();
                    let message = if outer.is_empty() {
                        format!("there is no module or package named `{}`", name.text)
                    } else {
                        format!("`{}` has no public item named `{}`", outer.join("."), name.text)
                    };
                    self.error(m, name.span, message, None);
                    return None;
                }
            }
        }
        current
    }

    /// The first name of a module path.
    fn root(&self, name: &str) -> Option<Def> {
        self.submodule("", name)
    }

    fn submodule(&self, prefix: &str, name: &str) -> Option<Def> {
        let path = if prefix.is_empty() { name.to_string() } else { format!("{prefix}.{name}") };
        if let Some(m) = self.module_ids.get(&*path) {
            return Some(Def::Module(*m));
        }
        let start = format!("{path}.");
        self.module_ids.keys().any(|k| k.starts_with(&start)).then(|| Def::Namespace(path.into()))
    }

    /// `def.name`, as seen from module `from`.
    pub fn member(&self, from: ModId, def: &Def, name: &str) -> Option<Def> {
        match def {
            Def::Namespace(path) => self.submodule(path, name),
            Def::Module(m) => match self.module(*m).names.get(name) {
                Some((def, exported)) if *exported || *m == from => Some(def.clone()),
                _ => self.submodule(&self.module(*m).path, name),
            },
            _ => None,
        }
    }

    /// A single name, looked up from inside a module.
    pub fn lookup(&self, m: ModId, name: &str) -> Option<Def> {
        let module = self.module(m);
        if let Some((def, _)) = module.names.get(name) {
            return Some(def.clone());
        }
        if let Some(def) = module.imports.get(name).or(self.prelude.get(name)) {
            return Some(def.clone());
        }
        if ROOTS.contains(&name) { self.root(name) } else { None }
    }

    /// Bare variant names visible in a module: its own, then the prelude's.
    pub fn variants_named(&self, m: ModId, name: &str) -> Vec<(TypeId, usize)> {
        let own = self.module(m).variants.get(name);
        let prelude = || self.module(self.module_ids["core.prelude"]).variants.get(name);
        own.or_else(prelude).cloned().unwrap_or_default()
    }

    /// A similar name, for "did you mean".
    pub fn suggest<'a>(name: &str, known: impl Iterator<Item = &'a Rc<str>>) -> Option<String> {
        let limit = if name.len() <= 4 { 1 } else { 2 };
        known
            .map(|k| (distance(name, k), k))
            .filter(|(d, k)| *d <= limit && *d < k.len())
            .min_by(|a, b| a.cmp(b))
            .map(|(_, k)| format!("did you mean `{k}`?"))
    }

    pub fn suggest_name(&self, m: ModId, name: &str) -> Option<String> {
        let module = self.module(m);
        Self::suggest(name, module.names.keys().chain(module.imports.keys()).chain(self.prelude.keys()))
    }

    // ---- Headers ----------------------------------------------------------

    /// Creates generic parameters. Bounds are resolved afterwards, because
    /// they may mention other parameters.
    fn generics(&mut self, env: &Env, generics: &[Generic]) -> Env {
        let mut params: Vec<ParamId> = env.params.to_vec();
        let first = params.len();
        for g in generics {
            if params[first..].iter().any(|p| self.param(*p).name == g.name.text) {
                self.error(env.module, g.name.span, format!("the parameter `{}` is listed twice", g.name.text), None);
            }
            let lower = g.name.text.starts_with(char::is_lowercase);
            let kind = if lower { ParamKind::Effect } else { ParamKind::Type };
            params.push(self.new_param(g.name.text.clone(), kind));
        }
        let env = Env { params: params.into(), ..env.clone() };
        for (i, g) in generics.iter().enumerate() {
            let id = env.params[first + i];
            if let Some(t) = &g.comptime {
                let ty = self.resolve_type(&env, t);
                self.params[id.0 as usize].kind = ParamKind::Value(ty);
            }
            let bounds = self.bounds(&env, &g.bounds);
            self.params[id.0 as usize].bounds = bounds;
        }
        env
    }

    fn bounds(&mut self, env: &Env, bounds: &[TypeExpr]) -> Vec<Bound> {
        bounds.iter().filter_map(|b| self.bound(env, b)).collect()
    }

    fn bound(&mut self, env: &Env, t: &TypeExpr) -> Option<Bound> {
        let TypeExprKind::Path(path, args) = &t.kind else {
            self.error(env.module, t.span, "expected an ability", None);
            return None;
        };
        let builtin = if path.len() == 1 { self.builtin_type(&path[0].text) } else { None };
        let def = match builtin {
            Some(t) => Def::Builtin(t),
            None => self.resolve_path(env, path)?,
        };
        let Def::Ability(id) = def else {
            let name = &path.last().unwrap().text;
            let help = "a parameter that stands for a value is written `[comptime N: usize]`".to_string();
            let help = matches!(def, Def::Builtin(_)).then_some(help);
            self.error(env.module, t.span, format!("`{name}` isn't an ability"), help);
            return None;
        };
        let expected = self.ability(id).decl.generics.len();
        let args: Rc<[Ty]> = args.iter().map(|a| self.resolve_type(env, a)).collect();
        if args.len() != expected {
            let message = format!("`{}` takes {}, found {}", self.ability(id).name, arguments(expected), args.len());
            self.error(env.module, t.span, message, None);
            return None;
        }
        Some((id, args))
    }

    fn type_headers(&mut self) {
        // Ability arities come from the syntax, so the order doesn't matter.
        for i in 0..self.abilities.len() {
            let id = AbilityId(i as u32);
            let info = self.ability(id);
            let (decl, mut env, self_param) = (info.decl.clone(), info.env.clone(), info.self_param);
            env.self_ty = Some(self.types.make(TyKind::Param(self_param)));
            env.ability = Some(id);
            let env = self.generics(&env, &decl.generics);
            let args: Rc<[Ty]> = env.params.iter().map(|p| self.types.make(TyKind::Param(*p))).collect();
            self.params[self_param.0 as usize].bounds = vec![(id, args)];
            let supers = self.bounds(&env, &decl.supers);
            let info = &mut self.abilities[i];
            info.params = env.params.clone();
            info.supers = supers;
            info.env = env;
        }
        for i in 0..self.adts.len() {
            let (decl, env) = (self.adts[i].decl.clone(), self.adts[i].env.clone());
            self.adts[i].env = self.generics(&env, &decl.generics);
        }
    }

    pub fn shape(&mut self, id: TypeId) -> Shape {
        let info = self.adt(id);
        match info.shape {
            Shape::Pending => {}
            Shape::Busy => {
                let (module, name) = (info.env.module, info.decl.name.clone());
                self.error(module, name.span, format!("`{}` is defined in terms of itself", name.text), None);
                self.adts[id.0 as usize].shape = Shape::Alias(Ty::ERROR);
                return Shape::Alias(Ty::ERROR);
            }
            _ => return info.shape.clone(),
        }
        let (decl, mut env) = (info.decl.clone(), info.env.clone());
        self.adts[id.0 as usize].shape = Shape::Busy;
        if !matches!(decl.def, TypeDef::Alias(_)) {
            // Only an alias has to know what is inside right away.
            self.adts[id.0 as usize].shape = Shape::Opaque;
            env.self_ty = Some(self.self_type(id));
        }
        let interface = self.module(env.module).interface;
        let shape = match &decl.def {
            TypeDef::Record(fields) => {
                let mut out: Vec<FieldInfo> = Vec::new();
                for f in fields {
                    if out.iter().any(|o| o.name == f.name.text) {
                        self.error(env.module, f.name.span, format!("the field `{}` is listed twice", f.name.text), None);
                    }
                    let ty = self.resolve_type(&env, &f.ty);
                    out.push(FieldInfo {
                        name: f.name.text.clone(),
                        ty,
                        exported: f.exported,
                        has_default: f.default.is_some(),
                    });
                }
                Shape::Record(out.into())
            }
            TypeDef::Tuple(types) => {
                let fields = types.iter().enumerate();
                Shape::Record(fields.map(|(i, t)| self.positional(&env, i, t, !interface)).collect())
            }
            TypeDef::Variants(variants) => {
                let mut out = Vec::new();
                for v in variants {
                    let mut fields: Vec<FieldInfo> = Vec::new();
                    for (i, (name, t)) in v.fields.iter().enumerate() {
                        let mut field = self.positional(&env, i, t, true);
                        if let Some(n) = name {
                            field.name = n.text.clone();
                            if fields.iter().any(|f| f.name == n.text) {
                                self.error(env.module, n.span, format!("the field `{}` is listed twice", n.text), None);
                            }
                        }
                        fields.push(field);
                    }
                    out.push(VariantInfo { name: v.name.text.clone(), fields: fields.into() });
                }
                Shape::Variants(out.into())
            }
            TypeDef::Alias(t) => Shape::Alias(self.resolve_type(&env, t)),
            TypeDef::Distinct(t) => Shape::Distinct(self.resolve_type(&env, t)),
            TypeDef::Opaque => Shape::Opaque,
        };
        if let Some(tag) = &decl.tag {
            self.resolve_type(&env, tag);
        }
        self.adts[id.0 as usize].shape = shape.clone();
        shape
    }

    fn positional(&mut self, env: &Env, i: usize, t: &TypeExpr, exported: bool) -> FieldInfo {
        FieldInfo { name: i.to_string().into(), ty: self.resolve_type(env, t), exported, has_default: false }
    }

    /// `Vec[T]` inside the declaration of `Vec`
    pub fn self_type(&mut self, id: TypeId) -> Ty {
        let params = self.adt(id).env.params.clone();
        let args = params.iter().map(|p| self.types.make(TyKind::Param(*p))).collect();
        self.types.make(TyKind::Adt(id, args))
    }

    fn signatures(&mut self, m: ModId) {
        let ast = self.module(m).ast.clone();
        let module_env = self.empty_env(m);
        for (name, def) in self.module(m).order.clone() {
            // Of two with the same name, only the last one counts.
            if self.module(m).names[&name].0 != def {
                continue;
            }
            match def {
                Def::Fn(f) => self.signature(f),
                Def::Const(c) => self.const_header(c),
                Def::Ability(a) => self.ability_members(a),
                Def::Type(t) => self.derives(t),
                _ => {}
            }
        }
        for item in &ast.items {
            let (Item::Has(block) | Item::Can(block)) = item else { continue };
            let env = self.generics(&module_env, &block.generics);
            let ty = self.resolve_type(&env, &block.ty);
            let env = Env { self_ty: Some(ty), ..env };
            if matches!(item, Item::Has(_)) {
                self.add_impl(env, None, block.members.as_ref(), block.span);
            } else {
                for a in &block.abilities {
                    if let Some(bound) = self.bound(&env, a) {
                        self.add_impl(env.clone(), Some(bound), block.members.as_ref(), a.span);
                    }
                }
            }
        }
    }

    fn const_header(&mut self, c: ConstId) {
        let info = &self.consts[c.0 as usize];
        let (decl, env) = (info.decl.clone(), info.env.clone());
        if let Some(t) = &decl.ty {
            let ty = self.resolve_type(&env, t);
            self.consts[c.0 as usize].ty = Some(ty);
        }
    }

    /// `type T { } can A, B`: one implementation each. Type parameters must
    /// have the ability too.
    fn derives(&mut self, t: TypeId) {
        let decl = self.adt(t).decl.clone();
        for a in &decl.can {
            let env = self.adt(t).env.clone();
            let Some(bound) = self.bound(&env, a) else { continue };
            let mut params = Vec::new();
            for p in env.params.iter() {
                let (name, kind) = (self.param(*p).name.clone(), self.param(*p).kind.clone());
                let is_type = kind == ParamKind::Type;
                let id = self.new_param(name, kind);
                if is_type {
                    self.params[id.0 as usize].bounds = vec![bound.clone()];
                }
                params.push(id);
            }
            let args = params.iter().map(|p| self.types.make(TyKind::Param(*p))).collect();
            let ty = self.types.make(TyKind::Adt(t, args));
            self.add_impl(Env { params: params.into(), self_ty: Some(ty), ..env }, Some(bound), None, a.span);
        }
    }

    fn add_impl(&mut self, env: Env, ability: Option<Bound>, members: Option<&Members>, span: Span) {
        let id = ImplId(self.impls.len() as u32);
        let env = Env { block: Some(id), ..env };
        let ty = env.self_ty.unwrap();
        self.impls.push(ImplInfo {
            env: env.clone(),
            ty,
            ability: ability.clone(),
            fns: Names::new(),
            types: Names::new(),
            consts: Names::new(),
            span,
            derived: members.is_none(),
        });
        if let Some((a, _)) = &ability {
            self.impls_of.entry(*a).or_default().push(id);
        }
        let Some(members) = members else { return };
        for (name, t) in &members.types {
            match t {
                Some(t) => {
                    let ty = self.resolve_type(&env, t);
                    self.impls[id.0 as usize].types.insert(name.text.clone(), ty);
                }
                None => self.error(env.module, name.span, format!("`{}` needs a type: `type {0} = ...`", name.text), None),
            }
        }
        for decl in &members.consts {
            let c = self.add_const(decl.clone(), env.clone());
            self.const_header(c);
            self.impls[id.0 as usize].consts.insert(decl.name.text.clone(), c);
            if ability.is_none() {
                self.method_consts.entry(decl.name.text.clone()).or_default().push((id, c));
            }
        }
        for decl in &members.fns {
            let f = self.add_fn(decl.clone(), env.clone(), Owner::Impl(id));
            self.signature(f);
            if self.impls[id.0 as usize].fns.insert(decl.name.text.clone(), f).is_some() {
                self.error(env.module, decl.name.span, format!("`{}` is defined twice in this block", decl.name.text), None);
            }
            if ability.is_none() {
                self.methods.entry(decl.name.text.clone()).or_default().push((id, f));
            }
        }
    }

    fn ability_members(&mut self, a: AbilityId) {
        let (decl, env) = (self.ability(a).decl.clone(), self.ability(a).env.clone());
        for c in &decl.members.consts {
            let ty = c.ty.as_ref().map_or(Ty::ERROR, |t| self.resolve_type(&env, t));
            self.abilities[a.0 as usize].consts.insert(c.name.text.clone(), ty);
        }
        for f in &decl.members.fns {
            let id = self.add_fn(f.clone(), env.clone(), Owner::Ability(a));
            self.signature(id);
            if self.abilities[a.0 as usize].fns.insert(f.name.text.clone(), id).is_some() {
                self.error(env.module, f.name.span, format!("`{}` is defined twice in this ability", f.name.text), None);
            }
            self.ability_methods.entry(f.name.text.clone()).or_default().push((a, id));
        }
    }

    fn signature(&mut self, f: FnId) {
        let info = self.func(f);
        let (decl, outer_env, owner) = (info.decl.clone(), info.env.clone(), info.sig.owner);
        let m = outer_env.module;
        let mut env = self.generics(&outer_env, &decl.generics);
        let mut outer: Vec<ParamId> = outer_env.params.to_vec();
        if let Owner::Ability(a) = owner {
            outer.insert(0, self.ability(a).self_param);
        }

        let mut self_convention = None;
        let mut params: Vec<ParamSig> = Vec::new();
        let mut opaque = Vec::new();
        for (i, p) in decl.params.iter().enumerate() {
            if p.ty.is_none() {
                if i > 0 {
                    self.error(m, p.name.span, "`self` must be the first parameter", None);
                } else if env.self_ty.is_none() {
                    let help = "write the function inside `Type has { ... }`";
                    self.error(m, p.name.span, "`self` is only allowed in methods", Some(help.into()));
                }
                self_convention = Some(p.convention);
                continue;
            }
            if params.iter().any(|q| q.name == p.name.text) {
                self.error(m, p.name.span, format!("the parameter `{}` is listed twice", p.name.text), None);
            }
            let t = p.ty.as_ref().unwrap();
            // `s: some Shape` is short for a type parameter with that bound.
            let ty = if let TypeExprKind::SomeOf(ability) = &t.kind {
                let bounds = self.bounds(&env, std::slice::from_ref(ability));
                let id = self.new_param(p.name.text.clone(), ParamKind::Type);
                self.params[id.0 as usize].bounds = bounds;
                opaque.push(id);
                self.types.make(TyKind::Param(id))
            } else {
                self.resolve_type(&env, t)
            };
            params.push(ParamSig {
                convention: p.convention,
                label: p.label.as_ref().map(|l| l.text.clone()),
                name: p.name.text.clone(),
                ty,
                has_default: p.default.is_some(),
            });
        }
        if decl.subscript {
            self_convention = Some(Convention::Read);
        }

        let interface = self.module(m).interface;
        let ret = match (&decl.ret, &decl.body) {
            (Some(t), _) => Some(self.resolve_type(&env, t)),
            // `f() = expr` takes the type of the expression.
            (None, Some(Body::Expr(_))) if !interface => None,
            _ => Some(Ty::UNIT),
        };
        let errors = match &decl.errors {
            ErrorSpec::None => Some(Ty::NEVER),
            ErrorSpec::Inferred => None,
            ErrorSpec::Types(types) => {
                let types: Vec<Ty> = types.iter().map(|t| self.resolve_type(&env, t)).collect();
                Some(self.types.error_set(types))
            }
        };

        let own = env.params[outer_env.params.len()..].iter().copied().chain(opaque);
        let generics: Rc<[ParamId]> = outer.iter().copied().chain(own).collect();
        env.params = generics.clone();
        let sig = FnSig {
            name: decl.name.text.clone(),
            owner,
            generics,
            outer: outer.len(),
            self_convention,
            params,
            ret,
            errors,
            uses_trust: decl.uses_trust || decl.foreign.is_some() && decl.body.is_none(),
            projects: decl.attributes.iter().any(|a| &*a.text == "projects"),
            exported: decl.exported || interface || matches!(owner, Owner::Ability(_)),
        };
        let info = &mut self.fns[f.0 as usize];
        info.sig = Rc::new(sig);
        info.env = env;
    }

    // ---- Types ------------------------------------------------------------

    fn resolve_path(&mut self, env: &Env, path: &[Name]) -> Option<Def> {
        let first = path.first()?;
        let mut def = match self.lookup(env.module, &first.text) {
            Some(d) => d,
            None => {
                let short = first.text.len() <= 2 && first.text.starts_with(|c: char| c.is_ascii_uppercase());
                let help = if short {
                    let n = &first.text;
                    Some(format!("if `{n}` is a type parameter, declare it first: `[{n}] Pair[{n}] has ...` or `f[{n}](...)`"))
                } else {
                    self.suggest_name(env.module, &first.text)
                };
                self.error(env.module, first.span, format!("unknown name `{}`", first.text), help);
                return None;
            }
        };
        for name in &path[1..] {
            def = match self.member(env.module, &def, &name.text) {
                Some(d) => d,
                None => {
                    let message = format!("there is no public item named `{}` here", name.text);
                    self.error(env.module, name.span, message, None);
                    return None;
                }
            };
        }
        Some(def)
    }

    pub fn param_named(&self, env: &Env, name: &str) -> Option<ParamId> {
        env.params.iter().rev().copied().find(|p| &*self.param(*p).name == name)
    }

    /// `u8`, `f64`, `bool`, ...
    pub fn builtin_type(&mut self, name: &str) -> Option<Ty> {
        Some(match name {
            "bool" => Ty::BOOL,
            "char" => Ty::CHAR,
            "str" => Ty::STR,
            "never" => Ty::NEVER,
            "byte" => Ty::U8,
            "usize" => Ty::USIZE,
            "isize" => self.types.make(int(true, 0)),
            "f16" => self.types.make(TyKind::Float(16)),
            "f32" => self.types.make(TyKind::Float(32)),
            "f64" => Ty::F64,
            _ => {
                let signed = name.starts_with('i');
                let digits = name.strip_prefix(['i', 'u'])?;
                if digits.starts_with('0') || !digits.bytes().all(|b| b.is_ascii_digit()) {
                    return None;
                }
                let bits: u8 = digits.parse().ok().filter(|b| (1..=128).contains(b))?;
                self.types.make(int(signed, bits))
            }
        })
    }

    pub fn resolve_type(&mut self, env: &Env, t: &TypeExpr) -> Ty {
        let m = env.module;
        let kind = match &t.kind {
            TypeExprKind::Error => return Ty::ERROR,
            TypeExprKind::Path(path, args) => return self.path_type(env, path, args, t.span),
            TypeExprKind::Optional(of) => {
                let of = self.resolve_type(env, of);
                TyKind::Adt(self.lang_type("core.prelude", "Option"), Rc::new([of]))
            }
            TypeExprKind::Slice(of) => TyKind::Slice(self.resolve_type(env, of)),
            TypeExprKind::Array(of, len) => {
                let of = self.resolve_type(env, of);
                TyKind::Array(of, self.const_value(env, len))
            }
            TypeExprKind::Tuple(parts) => match parts.as_slice() {
                [one] => return self.resolve_type(env, one),
                _ => TyKind::Tuple(parts.iter().map(|p| self.resolve_type(env, p)).collect()),
            },
            TypeExprKind::Fn { params, ret, errors, .. } => {
                let params = params.iter().map(|(c, p)| (*c, self.resolve_type(env, p))).collect();
                let ret = self.fallible(env, ret, errors);
                TyKind::Fn(params, ret)
            }
            TypeExprKind::Fallible(of, errors) => return self.fallible(env, of, errors),
            TypeExprKind::RegionPtr(to) => TyKind::RegionPtr(self.resolve_type(env, to)),
            TypeExprKind::RawPtr { mutable, to } => TyKind::RawPtr(*mutable, self.resolve_type(env, to)),
            TypeExprKind::Any(ability) => match self.bound(env, ability) {
                Some((a, args)) => TyKind::Any(a, args),
                None => return Ty::ERROR,
            },
            TypeExprKind::SomeOf(_) => {
                self.error(m, t.span, "`some` is only supported directly as a parameter type so far", None);
                return Ty::ERROR;
            }
            TypeExprKind::Overflow { saturating, of } => {
                let of = self.resolve_type(env, of);
                match *self.types.kind(of) {
                    TyKind::Int(i) => {
                        let overflow = if *saturating { Overflow::Saturate } else { Overflow::Wrap };
                        TyKind::Int(IntTy { overflow, ..i })
                    }
                    TyKind::Error => return of,
                    _ => {
                        self.error(m, t.span, "`wrap` and `sat` only apply to integer types", None);
                        return Ty::ERROR;
                    }
                }
            }
            TypeExprKind::Range(of, range) => {
                let of = self.resolve_type(env, of);
                return self.refined(env, of, range);
            }
            TypeExprKind::Value(e) => return self.const_value(env, e),
        };
        self.types.make(kind)
    }

    fn fallible(&mut self, env: &Env, of: &TypeExpr, errors: &[TypeExpr]) -> Ty {
        let of = self.resolve_type(env, of);
        if errors.is_empty() {
            return of;
        }
        let errors: Vec<Ty> = errors.iter().map(|e| self.resolve_type(env, e)).collect();
        let errors = self.types.error_set(errors);
        self.types.make(TyKind::Fallible(of, errors))
    }

    fn refined(&mut self, env: &Env, of: Ty, range: &Expr) -> Ty {
        let TyKind::Int(i) = *self.types.kind(of) else {
            if of != Ty::ERROR {
                self.error(env.module, range.span, "only integer types can be limited to a range", None);
            }
            return Ty::ERROR;
        };
        let ExprKind::Range { start, end, inclusive } = &range.kind else {
            self.error(env.module, range.span, "expected a range such as `0..=100`", None);
            return Ty::ERROR;
        };
        let mut bound = |e: &Option<Box<Expr>>, default: i128| match e {
            None => Some(default),
            Some(e) => match *{
                let v = self.const_value(env, e);
                self.types.kind(v)
            } {
                TyKind::ConstInt(v) => Some(v),
                _ => None,
            },
        };
        // Bounds that aren't constants (`0..<xs.len`) are left to the prover.
        let (Some(lo), Some(hi)) = (bound(start, i.min()), bound(end, i.max())) else { return of };
        let hi = if *inclusive || end.is_none() { hi } else { hi - 1 };
        if lo > hi || lo < i.min() || hi > i.max() {
            self.error(env.module, range.span, "this range is empty or doesn't fit the type", None);
            return Ty::ERROR;
        }
        self.types.make(TyKind::Refined(of, lo, hi))
    }

    fn path_type(&mut self, env: &Env, path: &[Name], args: &[TypeExpr], span: Span) -> Ty {
        let m = env.module;
        let first = &path[0];
        let base = if &*first.text == "Self" {
            if env.self_ty.is_none() {
                self.error(m, first.span, "`Self` is only known inside `has`, `can` and `ability` blocks", None);
                return Ty::ERROR;
            }
            env.self_ty
        } else {
            self.param_named(env, &first.text).map(|p| self.types.make(TyKind::Param(p)))
        };
        if let Some(base) = base {
            return match &path[1..] {
                [] => base,
                [name] => self.projection(env, base, name),
                _ => {
                    self.error(m, span, "this path is too long", None);
                    Ty::ERROR
                }
            };
        }
        if path.len() == 1
            && let Some(t) = self.builtin_type(&first.text)
        {
            return t;
        }
        // `Item` is short for `Self.Item`.
        if path.len() == 1
            && let Some(self_ty) = env.self_ty
            && let Some(t) = self.member_type(env, self_ty, &first.text)
        {
            return t;
        }
        let Some(def) = self.resolve_path(env, path) else { return Ty::ERROR };
        let args: Vec<Ty> = args.iter().map(|a| self.resolve_type(env, a)).collect();
        match def {
            Def::Type(id) => {
                self.applied.push((env.clone(), id, args.clone().into(), span));
                self.apply(m, id, args, span)
            }
            Def::Builtin(t) => t,
            // `Ring[u8, SIZE]` with a constant
            Def::Const(c) => self.const_item_value(c, 0),
            Def::Ability(a) => {
                let name = self.ability(a).name.clone();
                let help = format!("write `any {name}`, or a type parameter `[T: {name}]`");
                self.error(m, span, format!("`{name}` is an ability, not a type"), Some(help));
                Ty::ERROR
            }
            _ => {
                self.error(m, span, format!("`{}` isn't a type", path.last().unwrap().text), None);
                Ty::ERROR
            }
        }
    }

    /// A named type with its arguments; aliases are replaced.
    pub fn apply(&mut self, m: ModId, id: TypeId, args: Vec<Ty>, span: Span) -> Ty {
        let params = self.adt(id).env.params.clone();
        if params.len() != args.len() {
            let name = self.adt(id).name.clone();
            let message = format!("`{name}` takes {}, found {}", arguments(params.len()), args.len());
            self.error(m, span, message, None);
            return Ty::ERROR;
        }
        if matches!(self.adt(id).decl.def, TypeDef::Alias(_)) {
            let Shape::Alias(t) = self.shape(id) else { return Ty::ERROR };
            let map = params.iter().copied().zip(args).collect();
            return self.types.subst(t, &map);
        }
        self.types.make(TyKind::Adt(id, args.into()))
    }

    /// A type that belongs to the ability or block around this place.
    fn member_type(&mut self, env: &Env, self_ty: Ty, name: &str) -> Option<Ty> {
        if let Some(i) = env.block {
            return self.impl_(i).types.get(name).copied();
        }
        let a = env.ability?;
        let known = self.ability(a).decl.members.types.iter().any(|(n, _)| &*n.text == name);
        known.then(|| self.types.make(TyKind::Proj(self_ty, a, name.into())))
    }

    /// `T.Item`
    fn projection(&mut self, env: &Env, base: Ty, name: &Name) -> Ty {
        if Some(base) == env.self_ty
            && let Some(t) = self.member_type(env, base, &name.text)
        {
            return t;
        }
        let bounds = match self.types.kind(base) {
            TyKind::Param(p) => self.param(*p).bounds.clone(),
            _ => Vec::new(),
        };
        for (a, _) in self.with_supers(&bounds) {
            if self.ability(a).decl.members.types.iter().any(|(n, _)| n.text == name.text) {
                return self.types.make(TyKind::Proj(base, a, name.text.clone()));
            }
        }
        self.error(env.module, name.span, format!("no associated type `{}` is known here", name.text), None);
        Ty::ERROR
    }

    /// The bounds together with everything they imply.
    pub fn with_supers(&mut self, bounds: &[Bound]) -> Vec<Bound> {
        let mut out: Vec<Bound> = Vec::new();
        let mut queue = bounds.to_vec();
        while let Some(b) = queue.pop() {
            if out.contains(&b) {
                continue;
            }
            let info = self.ability(b.0);
            let map = info.params.iter().copied().zip(b.1.iter().copied()).collect();
            for (a, args) in info.supers.clone() {
                let args = args.iter().map(|t| self.types.subst(*t, &map)).collect();
                queue.push((a, args));
            }
            out.push(b);
        }
        out
    }

    // ---- Compile-time integers --------------------------------------------

    /// Evaluates a constant used in a type. Anything beyond integer
    /// arithmetic becomes `ConstUnknown`, which matches every value.
    pub fn const_value(&mut self, env: &Env, e: &Expr) -> Ty {
        self.const_expr(env, e, 0)
    }

    fn const_item_value(&mut self, c: ConstId, depth: u32) -> Ty {
        let info = &self.consts[c.0 as usize];
        let (decl, env) = (info.decl.clone(), info.env.clone());
        match &decl.value {
            Some(v) if depth < 50 && !decl.is_static => self.const_expr(&env, v, depth + 1),
            _ => Ty::CONST_UNKNOWN,
        }
    }

    fn const_expr(&mut self, env: &Env, e: &Expr, depth: u32) -> Ty {
        let value = match &e.kind {
            ExprKind::Int(v, _) => i128::try_from(*v).ok(),
            ExprKind::Name(name) => {
                if let Some(p) = self.param_named(env, name) {
                    return self.types.make(TyKind::Param(p));
                }
                return match self.lookup(env.module, name) {
                    Some(Def::Const(c)) => self.const_item_value(c, depth),
                    _ => Ty::CONST_UNKNOWN,
                };
            }
            ExprKind::Unary(UnaryOp::Neg, a) => self.const_int(env, a, depth).and_then(i128::checked_neg),
            ExprKind::Binary(op, a, b) => {
                match (self.const_int(env, a, depth), self.const_int(env, b, depth)) {
                    (Some(a), Some(b)) => match op {
                        BinaryOp::Add => a.checked_add(b),
                        BinaryOp::Sub => a.checked_sub(b),
                        BinaryOp::Mul => a.checked_mul(b),
                        BinaryOp::Div => a.checked_div(b),
                        BinaryOp::Rem => a.checked_rem(b),
                        BinaryOp::Shl => u32::try_from(b).ok().filter(|b| *b < 127).and_then(|b| a.checked_mul(1 << b)),
                        BinaryOp::Shr => u32::try_from(b).ok().and_then(|b| a.checked_shr(b)),
                        _ => None,
                    },
                    _ => None,
                }
            }
            _ => None,
        };
        match value {
            Some(v) => self.types.make(TyKind::ConstInt(v)),
            None => Ty::CONST_UNKNOWN,
        }
    }

    fn const_int(&mut self, env: &Env, e: &Expr, depth: u32) -> Option<i128> {
        let t = self.const_expr(env, e, depth);
        if let TyKind::ConstInt(v) = self.types.kind(t) { Some(*v) } else { None }
    }

    // ---- Printing ---------------------------------------------------------

    pub fn show(&self, t: Ty) -> String {
        let list = |ts: &[Ty]| ts.iter().map(|t| self.show(*t)).collect::<Vec<_>>().join(", ");
        let with_args = |name: &str, ts: &[Ty]| {
            if ts.is_empty() { name.to_string() } else { format!("{name}[{}]", list(ts)) }
        };
        match self.types.kind(t) {
            TyKind::Error => "?".into(),
            TyKind::Never => "never".into(),
            TyKind::Bool => "bool".into(),
            TyKind::Char => "char".into(),
            TyKind::Str => "str".into(),
            TyKind::Int(i) => {
                let mode = match i.overflow {
                    Overflow::Trap => "",
                    Overflow::Wrap => "wrap ",
                    Overflow::Saturate => "sat ",
                };
                let sign = if i.signed { "i" } else { "u" };
                if i.bits == 0 { format!("{mode}{sign}size") } else { format!("{mode}{sign}{}", i.bits) }
            }
            TyKind::Float(bits) => format!("f{bits}"),
            TyKind::Refined(b, lo, hi) => format!("{} in {lo}..={hi}", self.show(*b)),
            TyKind::Simd(e, n) => format!("{}x{n}", self.show(*e)),
            TyKind::Mask(n) => format!("mask{n}"),
            TyKind::Tuple(ts) => format!("({})", list(ts)),
            TyKind::Adt(id, ts) => {
                let info = self.adt(*id);
                match &*info.name {
                    "Option" if self.module(info.env.module).interface => {
                        let inner = self.show(ts[0]);
                        if inner.contains("->") { format!("({inner})?") } else { format!("{inner}?") }
                    }
                    // `Error` alone doesn't say which one it is.
                    "Error" if self.module(info.env.module).interface => {
                        let path = &self.module(info.env.module).path;
                        format!("{}.Error", path.rsplit('.').next().unwrap())
                    }
                    name => with_args(name, ts),
                }
            }
            TyKind::Slice(e) => format!("[{}]", self.show(*e)),
            TyKind::Array(e, n) => format!("[{}; {}]", self.show(*e), self.show(*n)),
            TyKind::Fn(ps, r) => {
                let ps = ps.iter().map(|(c, t)| match c {
                    Convention::Edit => format!("edit {}", self.show(*t)),
                    Convention::Move => format!("move {}", self.show(*t)),
                    _ => self.show(*t),
                });
                format!("({}) -> {}", ps.collect::<Vec<_>>().join(", "), self.show(*r))
            }
            TyKind::RegionPtr(e) => format!("^{}", self.show(*e)),
            TyKind::RawPtr(m, e) => format!("*{}{}", if *m { "var " } else { "" }, self.show(*e)),
            TyKind::Any(a, ts) => format!("any {}", with_args(&self.ability(*a).name, ts)),
            TyKind::Param(p) => self.param(*p).name.to_string(),
            TyKind::Proj(b, _, n) => format!("{}.{n}", self.show(*b)),
            TyKind::Infer(_) | TyKind::ConstUnknown => "_".into(),
            TyKind::ConstInt(v) => v.to_string(),
            TyKind::Fallible(t, e) => format!("{} ! {}", self.show(*t), self.show(*e)),
            TyKind::ErrorSet(ts) => {
                format!("({})", ts.iter().map(|t| self.show(*t)).collect::<Vec<_>>().join(" | "))
            }
        }
    }
}

/// Edit distance between two names.
fn distance(a: &str, b: &str) -> usize {
    let b: Vec<char> = b.chars().collect();
    let mut row: Vec<usize> = (0..=b.len()).collect();
    for (i, ca) in a.chars().enumerate() {
        let mut previous = row[0];
        row[0] = i + 1;
        for (j, cb) in b.iter().enumerate() {
            let cost = previous + (ca != *cb) as usize;
            previous = row[j + 1];
            row[j + 1] = cost.min(previous + 1).min(row[j] + 1);
        }
    }
    row[b.len()]
}

fn arguments(n: usize) -> String {
    format!("{n} type argument{}", if n == 1 { "" } else { "s" })
}
