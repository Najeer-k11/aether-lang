//! Checks declarations: implementations, type layouts, stored views.

use std::rc::Rc;

use crate::ast::*;
use crate::infer::*;
use crate::program::*;
use crate::types::*;

pub fn check_items(p: &mut Program, modules: &[ModId]) {
    for t in 0..p.adts.len() as u32 {
        if modules.contains(&p.adt(TypeId(t)).env.module) {
            check_type(p, TypeId(t));
        }
    }
    for i in 0..p.impls.len() as u32 {
        if modules.contains(&p.impl_(ImplId(i)).env.module) {
            check_impl(p, ImplId(i));
        }
    }
    for f in (0..p.fns.len() as u32).map(FnId) {
        if modules.contains(&p.func(f).env.module) {
            check_foreign(p, f);
        }
    }
}

/// A function in `extern "c"` can only use what C knows as well.
fn check_foreign(p: &mut Program, f: FnId) {
    let info = p.func(f);
    let (sig, decl, m) = (info.sig.clone(), info.decl.clone(), info.env.module);
    let Some(foreign) = &decl.foreign else { return };
    let name = &decl.name.text;
    if foreign.abi != "c" {
        let help = "write `extern \"c\"`".to_string();
        p.error(m, foreign.span, format!("there is no ABI named `{}`", foreign.abi), Some(help));
        return;
    }
    if let Some(l) = &foreign.library {
        let good = |c: char| c.is_ascii_alphanumeric() || "_+-.".contains(c);
        if l.text.is_empty() || l.text.starts_with('-') || !l.text.chars().all(good) {
            let help = "write only its name: `\"SDL3\"` for `libSDL3.so`".to_string();
            p.error(m, l.span, format!("`{}` isn't the name of a library", l.text), Some(help));
            return;
        }
    }
    if let Some(s) = &foreign.symbol {
        let good = |c: char| c.is_ascii_alphanumeric() || c == '_';
        if s.text.is_empty() || s.text.starts_with(|c: char| c.is_ascii_digit()) || !s.text.chars().all(good) {
            p.error(m, s.span, format!("`{}` can't be the name of a C function", s.text), None);
            return;
        }
    }
    if decl.body.is_some() {
        let help = "remove `extern \"c\"`".to_string();
        p.error(m, decl.name.span, "functions that C can call aren't available yet", Some(help));
        return;
    }
    if !decl.generics.is_empty() || !matches!(decl.errors, ErrorSpec::None) || sig.self_convention.is_some() {
        let what = if !decl.generics.is_empty() {
            "type parameters"
        } else if sig.self_convention.is_some() {
            "`self`"
        } else {
            "errors"
        };
        p.error(m, decl.name.span, format!("C has no {what}, so `{name}` can't have them"), None);
        return;
    }
    for (param, written) in sig.params.iter().zip(&decl.params) {
        let edits = matches!(param.convention, Convention::Edit | Convention::Out);
        if let Some(d) = &written.default {
            p.error(m, d.span, format!("a parameter of the C function `{name}` can't have a default value"), None);
        }
        if param.convention == Convention::Move {
            let help = format!("write `{}` without `move`", param.name);
            p.error(m, written.name.span, "a C function can't take over a value", Some(help));
            continue;
        }
        let ty = match *p.types.kind(param.ty) {
            // Text gets a zero at the end; a slice is a pointer to its first element.
            TyKind::Str if !edits => continue,
            TyKind::Slice(e) => e,
            _ => param.ty,
        };
        let span = written.ty.as_ref().map_or(written.name.span, |t| t.span);
        not_in_c(p, m, span, ty, name);
    }
    if let (Some(t), Some(written)) = (sig.ret, &decl.ret)
        && t != Ty::UNIT
        && t != Ty::NEVER
    {
        not_in_c(p, m, written.span, t, name);
    }
}

/// Reports a type that C doesn't know.
fn not_in_c(p: &mut Program, m: ModId, span: Span, t: Ty, name: &str) {
    let Some((t, help)) = foreign_part(p, t, 0) else { return };
    let message = format!("the C function `{name}` can't use the type `{}`", p.show(t));
    p.error(m, span, message, help);
}

/// The part of a type that C doesn't know, if there is one
fn foreign_part(p: &mut Program, t: Ty, depth: u32) -> Option<(Ty, Option<String>)> {
    let help = |s: &str| Some((t, Some(s.to_string())));
    match p.types.kind(t).clone() {
        TyKind::Error | TyKind::Bool | TyKind::RawPtr(..) => None,
        TyKind::Int(i) if matches!(i.bits, 0 | 8 | 16 | 32 | 64) => None,
        TyKind::Float(32 | 64) => None,
        TyKind::Int(_) | TyKind::Float(_) => help("C has integers of 8, 16, 32 and 64 bits, `f32` and `f64`"),
        TyKind::Char => help("C's `char` is `u8`"),
        TyKind::Str | TyKind::Slice(_) => help("use a pointer such as `*u8`; `ptr.text` turns C text into a `String`"),
        TyKind::Fn(..) => help("functions that C can call aren't available yet"),
        TyKind::Refined(..) => help("nothing makes sure that C keeps to this range"),
        TyKind::Array(e, _) if depth > 0 => foreign_part(p, e, depth + 1),
        TyKind::Array(..) => help("C can't pass a list like this; use a slice or put it into a record"),
        TyKind::Adt(id, args) => {
            if Infer::new(p, p.adt(id).env.clone()).is_option(t).is_some() {
                return help("a raw pointer can be `null`, so it needs no `?`");
            }
            if p.module(p.adt(id).env.module).interface {
                return help("C doesn't know the types of AETHER's library; `str` and slices can be passed to C");
            }
            match p.shape(id) {
                Shape::Distinct(t) => foreign_part(p, t, depth),
                Shape::Record(_) if !p.adt(id).decl.like_c => help("write `@repr(C)` before the type to lay it out as C does"),
                Shape::Record(fs) if fs.is_empty() => Some((t, None)),
                Shape::Record(_) if depth > 20 => None,
                Shape::Record(_) => {
                    let map: Map = p.adt(id).env.params.iter().copied().zip(args.iter().copied()).collect();
                    let fields = field_types(p, id);
                    fields.into_iter().find_map(|f| {
                        let f = p.types.subst(f, &map);
                        foreign_part(p, f, depth + 1)
                    })
                }
                Shape::Variants(_) => help("use an integer such as `i32` for a C `enum`"),
                _ => Some((t, None)),
            }
        }
        _ => Some((t, None)),
    }
}

/// `Sorted[T]` needs `T` to have the abilities that `Sorted` asks for.
pub fn check_arguments(p: &mut Program, modules: &[ModId]) {
    for (env, id, args, span) in std::mem::take(&mut p.applied) {
        let params = p.adt(id).env.params.clone();
        if !modules.contains(&env.module) || params.len() != args.len() {
            continue;
        }
        let map: Map = params.iter().copied().zip(args.iter().copied()).collect();
        for param in params.iter() {
            for (a, bound) in p.param(*param).bounds.clone() {
                let bound: Vec<Ty> = bound.iter().map(|t| p.types.subst(*t, &map)).collect();
                if !Infer::new(p, env.clone()).implements(map[param], a, &bound) {
                    let (shown, ability, name) = (p.show(map[param]), p.ability(a).name.clone(), p.adt(id).name.clone());
                    let message = format!("`{name}` needs a type with the ability `{ability}`, but `{shown}` doesn't have it");
                    p.error(env.module, span, message, None);
                }
            }
        }
    }
}

fn field_types(p: &mut Program, id: TypeId) -> Vec<Ty> {
    match p.shape(id) {
        Shape::Record(fs) => fs.iter().map(|f| f.ty).collect(),
        Shape::Variants(vs) => vs.iter().flat_map(|v| v.fields.iter().map(|f| f.ty)).collect(),
        Shape::Distinct(t) => vec![t],
        _ => Vec::new(),
    }
}

fn check_type(p: &mut Program, id: TypeId) {
    let (decl, env) = (p.adt(id).decl.clone(), p.adt(id).env.clone());
    let written: Vec<&TypeExpr> = match &decl.def {
        TypeDef::Record(fs) => fs.iter().map(|f| &f.ty).collect(),
        TypeDef::Tuple(ts) => ts.iter().collect(),
        TypeDef::Variants(vs) => vs.iter().flat_map(|v| v.fields.iter().map(|(_, t)| t)).collect(),
        TypeDef::Distinct(t) => vec![t],
        _ => Vec::new(),
    };
    let types = field_types(p, id);
    for (t, written) in types.iter().zip(&written) {
        if !decl.view
            && let Some(view) = stored_view(p, *t, 0)
        {
            let shown = p.show(view);
            let owned = match p.types.kind(view) {
                TyKind::Str => "store a `String`",
                TyKind::Slice(_) => "store a `Vec`",
                _ => "store an owned value",
            };
            let help = format!("{owned}, or declare a `view type`, which can't outlive what it looks at");
            p.error(env.module, written.span, format!("a field can't hold a view (`{shown}`)"), Some(help));
        }
        if !decl.view
            && let Some(span) = not_escaping(written)
        {
            let help = "write `escaping` before the function type".to_string();
            p.error(env.module, span, "a stored closure must be `escaping`", Some(help));
        }
    }
    if contains_itself(p, id, id, &mut Vec::new()) {
        let message = format!("`{}` contains itself, so it would be infinitely large", decl.name.text);
        let help = "put the inner value behind `Own[...]`, `^` or a `Vec[...]`".to_string();
        p.error(env.module, decl.name.span, message, Some(help));
    }
}

/// A function type that is stored as a part of this one, but isn't marked
fn not_escaping(t: &TypeExpr) -> Option<Span> {
    use TypeExprKind::*;
    match &t.kind {
        Fn { escaping, .. } => (!escaping).then_some(t.span),
        Path(_, args) | Tuple(args) => args.iter().find_map(not_escaping),
        Fallible(t, errors) => not_escaping(t).or_else(|| errors.iter().find_map(not_escaping)),
        Optional(t) | Slice(t) | Array(t, _) | RegionPtr(t) => not_escaping(t),
        _ => None,
    }
}

/// A view inside `t` that isn't behind a `^`. Closures are checked by how
/// they are written.
fn stored_view(p: &mut Program, t: Ty, depth: u32) -> Option<Ty> {
    if depth > 20 {
        return None;
    }
    match p.types.kind(t).clone() {
        TyKind::Str | TyKind::Slice(_) => Some(t),
        TyKind::Tuple(ts) => ts.iter().find_map(|t| stored_view(p, *t, depth + 1)),
        TyKind::Array(e, _) => stored_view(p, e, depth + 1),
        TyKind::Adt(id, args) => {
            if p.adt(id).decl.view {
                return Some(t);
            }
            args.iter().find_map(|t| stored_view(p, *t, depth + 1))
        }
        _ => None,
    }
}

fn contains_itself(p: &mut Program, target: TypeId, at: TypeId, seen: &mut Vec<TypeId>) -> bool {
    fn within(p: &mut Program, target: TypeId, t: Ty, seen: &mut Vec<TypeId>) -> bool {
        match p.types.kind(t).clone() {
            TyKind::Tuple(ts) => ts.iter().any(|t| within(p, target, *t, seen)),
            TyKind::Array(e, _) => within(p, target, e, seen),
            TyKind::Adt(id, args) => {
                if id == target || contains_itself(p, target, id, seen) {
                    return true;
                }
                // `T?` holds its value inline.
                let option = p.lang_type("core.prelude", "Option");
                id == option && within(p, target, args[0], seen)
            }
            _ => false,
        }
    }
    if seen.contains(&at) {
        return false;
    }
    seen.push(at);
    field_types(p, at).into_iter().any(|t| within(p, target, t, seen))
}

fn check_impl(p: &mut Program, id: ImplId) {
    let info = p.impl_(id);
    let (env, ty, span, derived) = (info.env.clone(), info.ty, info.span, info.derived);
    let Some((ability, args)) = info.ability.clone() else { return };
    let m = env.module;
    if ty == Ty::ERROR {
        return;
    }
    let shown = p.show(ty);
    let name = p.ability(ability).name.clone();
    let interface = p.module(p.ability(ability).env.module).interface;

    // Superabilities
    let map: Map = p.ability(ability).params.iter().copied().zip(args.iter().copied()).collect();
    for (a, sargs) in p.ability(ability).supers.clone() {
        let sargs: Vec<Ty> = sargs.iter().map(|t| p.types.subst(*t, &map)).collect();
        if !Infer::new(p, env.clone()).implements(ty, a, &sargs) {
            let needed = p.ability(a).name.clone();
            let help = format!("add `{needed}` to the list after `can`");
            p.error(m, span, format!("`{shown} can {name}` also needs `{shown} can {needed}`"), Some(help));
        }
    }

    // The same ability twice
    for other in p.impls_of[&ability].clone() {
        if other >= id {
            break;
        }
        let (theirs, params) = (p.impl_(other).ty, p.impl_(other).env.params.clone());
        let mine = env.params.clone();
        let mut i = Infer::new(p, env.clone());
        let a = i.instantiate(&params, Span::default());
        let b = i.instantiate(&mine, Span::default());
        let theirs = i.p.types.subst(theirs, &a);
        let ours = i.p.types.subst(ty, &b);
        if i.unify(theirs, ours) && i.bounds_hold(&params, &a) && i.bounds_hold(&mine, &b) {
            p.error(m, span, format!("`{shown}` already has the ability `{name}`"), None);
            break;
        }
    }

    let required: Vec<(Rc<str>, FnId)> = p.ability(ability).fns.iter().map(|(n, f)| (n.clone(), *f)).collect();
    if derived {
        check_derive(p, id, ability, interface, &required);
        return;
    }

    let mut missing: Vec<String> = Vec::new();
    let mut required = required;
    required.sort();
    for (n, f) in &required {
        match p.impl_(id).fns.get(n).copied() {
            Some(own) => compare(p, id, own, *f, ability, &args),
            None if p.func(*f).decl.body.is_none() => missing.push(format!("`{n}`")),
            None => {}
        }
    }
    for (t, _) in &p.ability(ability).decl.clone().members.types {
        if !p.impl_(id).types.contains_key(&t.text) {
            missing.push(format!("`type {}`", t.text));
        }
    }
    let mut consts: Vec<(Rc<str>, Ty)> = p.ability(ability).consts.iter().map(|(n, t)| (n.clone(), *t)).collect();
    consts.sort();
    for (c, expected) in consts {
        let Some(own) = p.impl_(id).consts.get(&c).copied() else {
            missing.push(format!("`const {c}`"));
            continue;
        };
        let mut map = map.clone();
        map.insert(p.ability(ability).self_param, ty);
        let expected = p.types.subst(expected, &map);
        if let Some(found) = p.consts[own.0 as usize].ty
            && !Infer::new(p, env.clone()).unify(found, expected)
        {
            let (a, b) = (p.show(expected), p.show(found));
            let span = p.consts[own.0 as usize].decl.name.span;
            p.error(m, span, format!("`{name}` needs `{c}` to be `{a}`, found `{b}`"), None);
        }
    }
    if !missing.is_empty() {
        p.error(m, span, format!("`{shown} can {name}` is missing {}", missing.join(", ")), None);
    }
    for (n, f) in p.impl_(id).fns.clone() {
        if !required.iter().any(|(r, _)| *r == n) {
            let span = p.func(f).decl.name.span;
            let help = format!("put it in `{shown} has {{ ... }}`");
            p.error(m, span, format!("the ability `{name}` has no function `{n}`"), Some(help));
        }
    }
}

/// `T can A` without a body: allowed for abilities that the compiler can
/// derive, and for those that need nothing.
fn check_derive(p: &mut Program, id: ImplId, ability: AbilityId, interface: bool, required: &[(Rc<str>, FnId)]) {
    let info = p.impl_(id);
    let (env, ty, span) = (info.env.clone(), info.ty, info.span);
    let name = p.ability(ability).name.clone();
    let shown = p.show(ty);
    let derivable = interface && matches!(&*name, "Eq" | "Ord" | "Hash" | "Debug" | "Copy" | "Trivial" | "Default");
    if !derivable {
        let needs_body = required.iter().any(|(_, f)| p.func(*f).decl.body.is_none())
            || !p.ability(ability).consts.is_empty()
            || !p.ability(ability).decl.members.types.is_empty();
        if needs_body {
            let help = format!("write `{shown} can {name} {{ ... }}`");
            p.error(env.module, span, format!("`{name}` can't be derived"), Some(help));
        }
        return;
    }
    let TyKind::Adt(adt, args) = p.types.kind(ty).clone() else { return };
    let map: Map = p.adt(adt).env.params.iter().copied().zip(args.iter().copied()).collect();
    for f in field_types(p, adt) {
        let f = p.types.subst(f, &map);
        if !Infer::new(p, env.clone()).implements(f, ability, &[]) {
            let field = p.show(f);
            let message = format!("`{shown}` can't derive `{name}`, because `{field}` doesn't have it");
            p.error(env.module, span, message, None);
            return;
        }
    }
}

/// A method must have the signature that the ability asks for.
fn compare(p: &mut Program, id: ImplId, own: FnId, required: FnId, ability: AbilityId, args: &[Ty]) {
    let env = p.func(own).env.clone();
    let (a, b) = (p.func(own).sig.clone(), p.func(required).sig.clone());
    let self_ty = p.impl_(id).ty;
    let mut map: Map = p.ability(ability).params.iter().copied().zip(args.iter().copied()).collect();
    map.insert(p.ability(ability).self_param, self_ty);
    for (mine, theirs) in a.generics[a.outer..].iter().zip(&b.generics[b.outer..]) {
        let t = p.types.make(TyKind::Param(*mine));
        map.insert(*theirs, t);
    }
    let name_span = p.func(own).decl.name.span;
    let name = a.name.clone();
    let mut problem = None;
    if a.generics.len() - a.outer != b.generics.len() - b.outer {
        problem = Some(format!("`{name}` needs {} type parameters here", b.generics.len() - b.outer));
    } else if a.self_convention != b.self_convention {
        let needed = match b.self_convention {
            None => "no `self`",
            Some(Convention::Read) => "`self`",
            Some(Convention::Edit) => "`edit self`",
            Some(_) => "`move self`",
        };
        problem = Some(format!("`{name}` must take {needed} here"));
    } else if a.params.len() != b.params.len() {
        problem = Some(format!("`{name}` must take {} parameters here, found {}", b.params.len(), a.params.len()));
    } else {
        for (x, y) in a.params.iter().zip(&b.params) {
            let expected = p.types.subst(y.ty, &map);
            let mut i = Infer::new(p, env.clone());
            if x.convention != y.convention || !i.unify(x.ty, expected) {
                let word = |c| match c {
                    Convention::Read => "",
                    Convention::Edit => "edit ",
                    Convention::Move => "move ",
                    Convention::Out => "out ",
                };
                let (e, f) = (i.show(expected), i.show(x.ty));
                let (c, d) = (word(y.convention), word(x.convention));
                problem = Some(format!("the parameter `{}` must be `{c}{e}` here, found `{d}{f}`", x.name));
                break;
            }
        }
    }
    let results = [(b.ret, a.ret, "return"), (b.errors, a.errors, "fail with")];
    for (theirs, mine, verb) in results {
        if let (None, Some(theirs), Some(mine)) = (&problem, theirs, mine) {
            let expected = p.types.subst(theirs, &map);
            let mut i = Infer::new(p, env.clone());
            let fits = if verb == "return" { i.unify(mine, expected) } else { i.errors_fit(mine, expected) };
            if !fits {
                let (e, f) = (i.show(expected), i.show(mine));
                problem = Some(format!("`{name}` must {verb} `{e}` here, found `{f}`"));
            }
        }
    }
    if let Some(message) = problem {
        p.error(env.module, name_span, message, None);
    }
    // `fmt(self, edit w: Formatter) = ...` takes its result type from the ability.
    if let (None, Some(ret)) = (a.ret, b.ret) {
        drop(a);
        let ret = p.types.subst(ret, &map);
        if let Some(sig) = Rc::get_mut(&mut p.fns[own.0 as usize].sig) {
            sig.ret = Some(ret);
        }
    }
}
