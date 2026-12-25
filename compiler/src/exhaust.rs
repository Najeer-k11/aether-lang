//! Finds values that no pattern covers, and patterns that can never match.
//!
//! This is the usual matrix algorithm: take the first column, split its type
//! into the cases the patterns tell apart, and recurse into each.

use std::rc::Rc;

use crate::program::{Program, Shape};
use crate::types::*;

#[derive(Clone, Debug)]
pub enum Pat {
    Wild,
    /// A variant, a member of an error set, or the only shape of a type
    Case(usize, Vec<Pat>),
    /// Integers, characters and booleans
    Range(i128, i128),
    /// Values that can only be compared for equality
    Exact(Rc<str>),
    /// Elements before and, if there is a `..`, after it
    Slice(Vec<Pat>, Option<Vec<Pat>>),
    Or(Vec<Pat>),
}

enum Space {
    Cases(Vec<(String, Vec<Ty>)>),
    Range(i128, i128),
    /// `u128`: what fits in an `i128`, and more that patterns can't name
    Huge,
    Slice(Ty, Option<usize>),
    /// Too many values to list
    Open,
}

/// One case of the first column.
enum Head {
    Case(usize, String, Vec<Ty>),
    Range(i128, i128),
    Exact(Rc<str>),
    Len(usize, Ty),
    /// Any value that isn't mentioned
    Other,
}

/// Gives up on absurdly large matches instead of taking forever.
const FUEL: u32 = 200_000;

/// An example of a value that no row matches.
pub fn missing(p: &mut Program, ty: Ty, rows: &[Pat]) -> Option<String> {
    let rows: Vec<Vec<Pat>> = rows.iter().map(|r| vec![r.clone()]).collect();
    useful(p, &rows, &[Pat::Wild], &[ty], &mut FUEL.clone()).map(|mut w| w.remove(0))
}

/// Whether `pat` matches something that the rows before it don't.
pub fn reachable(p: &mut Program, ty: Ty, rows: &[Pat], pat: &Pat) -> bool {
    let rows: Vec<Vec<Pat>> = rows.iter().map(|r| vec![r.clone()]).collect();
    let mut fuel = FUEL;
    useful(p, &rows, std::slice::from_ref(pat), &[ty], &mut fuel).is_some() || fuel == 0
}

fn space(p: &mut Program, ty: Ty) -> Space {
    match p.types.kind(ty).clone() {
        TyKind::Bool => Space::Range(0, 1),
        TyKind::Char => Space::Range(0, 0x10FFFF),
        TyKind::Int(i) if i.is_huge() => Space::Huge,
        TyKind::Int(i) => Space::Range(i.min(), i.max()),
        TyKind::Refined(_, lo, hi) => Space::Range(lo, hi),
        TyKind::RegionPtr(t) | TyKind::RawPtr(_, t) => space(p, t),
        TyKind::Tuple(ts) => Space::Cases(vec![(String::new(), ts.to_vec())]),
        TyKind::Slice(t) => Space::Slice(t, None),
        TyKind::Array(t, n) => match *p.types.kind(n) {
            TyKind::ConstInt(n) => Space::Slice(t, usize::try_from(n).ok()),
            _ => Space::Slice(t, None),
        },
        TyKind::ErrorSet(ts) => Space::Cases(ts.iter().map(|t| (String::new(), vec![*t])).collect()),
        TyKind::Adt(id, args) => {
            let info = p.adt(id);
            let (name, module) = (info.name.clone(), info.env.module);
            if p.module(module).interface && &*name == "Own" {
                return space(p, args[0]);
            }
            if p.module(module).interface && &*name == "Vec" {
                return Space::Slice(args[0], None);
            }
            let map = info.env.params.iter().copied().zip(args.iter().copied()).collect();
            match p.shape(id) {
                Shape::Variants(vs) => {
                    let mut cases = Vec::new();
                    for v in vs.iter() {
                        cases.push((v.name.to_string(), v.fields.iter().map(|f| p.types.subst(f.ty, &map)).collect()));
                    }
                    Space::Cases(cases)
                }
                Shape::Record(fs) => {
                    let fields = fs.iter().map(|f| p.types.subst(f.ty, &map)).collect();
                    Space::Cases(vec![(name.to_string(), fields)])
                }
                _ => Space::Open,
            }
        }
        _ => Space::Open,
    }
}

fn flatten(pat: &Pat, out: &mut Vec<Pat>) {
    match pat {
        Pat::Or(ps) => ps.iter().for_each(|p| flatten(p, out)),
        p => out.push(p.clone()),
    }
}

/// Splits the first column so that every row matches each head fully or not
/// at all.
fn heads(space: Space, firsts: &[Pat], query: &Pat) -> Vec<Head> {
    match space {
        Space::Cases(cases) => {
            let cases = cases.into_iter().enumerate();
            cases.map(|(i, (name, tys))| Head::Case(i, name, tys)).collect()
        }
        Space::Range(lo, hi) => {
            let mut starts = vec![lo];
            for f in firsts.iter().chain([query]) {
                if let Pat::Range(a, b) = f {
                    starts.push(*a);
                    starts.push(b.saturating_add(1));
                }
            }
            starts.retain(|s| *s >= lo && *s <= hi);
            starts.sort();
            starts.dedup();
            let ends: Vec<i128> = starts[1..].iter().map(|s| s - 1).chain([hi]).collect();
            starts.into_iter().zip(ends).map(|(a, b)| Head::Range(a, b)).collect()
        }
        Space::Huge => {
            let mut all = heads(Space::Range(0, i128::MAX), firsts, query);
            all.push(Head::Other);
            all
        }
        Space::Slice(elem, Some(len)) => vec![Head::Len(len, elem)],
        Space::Slice(elem, None) => {
            // All lengths past the longest pattern behave the same.
            let longest = firsts.iter().chain([query]).map(|f| match f {
                Pat::Slice(a, b) => a.len() + b.as_ref().map_or(0, Vec::len),
                _ => 0,
            });
            (0..=longest.max().unwrap_or(0) + 1).map(|n| Head::Len(n, elem)).collect()
        }
        Space::Open => {
            let mut seen: Vec<Rc<str>> = Vec::new();
            for f in firsts.iter().chain([query]) {
                if let Pat::Exact(t) = f
                    && !seen.contains(t)
                {
                    seen.push(t.clone());
                }
            }
            seen.into_iter().map(Head::Exact).chain([Head::Other]).collect()
        }
    }
}

fn arity(head: &Head) -> usize {
    match head {
        Head::Case(_, _, tys) => tys.len(),
        Head::Len(n, _) => *n,
        _ => 0,
    }
}

/// What is left to match inside `head`, or None if `pat` rejects it.
fn enter(pat: &Pat, head: &Head) -> Option<Vec<Pat>> {
    match (pat, head) {
        (Pat::Wild, _) => Some(vec![Pat::Wild; arity(head)]),
        (Pat::Case(i, args), Head::Case(j, ..)) if i == j => Some(args.clone()),
        (Pat::Range(a, b), Head::Range(x, y)) if a <= x && y <= b => Some(Vec::new()),
        (Pat::Exact(a), Head::Exact(b)) if a == b => Some(Vec::new()),
        (Pat::Slice(before, None), Head::Len(n, _)) if before.len() == *n => Some(before.clone()),
        (Pat::Slice(before, Some(after)), Head::Len(n, _)) if before.len() + after.len() <= *n => {
            let gap = n - before.len() - after.len();
            Some(before.iter().cloned().chain(vec![Pat::Wild; gap]).chain(after.iter().cloned()).collect())
        }
        _ => None,
    }
}

fn describe(p: &Program, ty: Ty, head: &Head, inner: Vec<String>) -> String {
    match head {
        Head::Case(_, name, _) if name.is_empty() && !matches!(p.types.kind(ty), TyKind::Tuple(_)) => {
            inner.into_iter().next().unwrap_or_default()
        }
        Head::Case(_, name, tys) if tys.is_empty() && !name.is_empty() => name.clone(),
        Head::Case(_, name, _) => format!("{name}({})", inner.join(", ")),
        Head::Range(..) if matches!(p.types.kind(ty), TyKind::Infer(_)) => "_".into(),
        Head::Range(a, b) => {
            let show = |v: i128| match p.types.kind(ty) {
                TyKind::Bool => (v == 1).to_string(),
                TyKind::Char => match u32::try_from(v).ok().and_then(char::from_u32) {
                    Some(c) => format!("{c:?}"),
                    None => format!("'\\u{{{v:x}}}'"),
                },
                _ => v.to_string(),
            };
            if a == b { show(*a) } else { format!("{}..={}", show(*a), show(*b)) }
        }
        Head::Exact(t) => format!("{t:?}"),
        Head::Len(..) => format!("[{}]", inner.join(", ")),
        Head::Other => "_".into(),
    }
}

/// An example matched by `query` and by none of the rows, one string per
/// column.
fn useful(p: &mut Program, rows: &[Vec<Pat>], query: &[Pat], tys: &[Ty], fuel: &mut u32) -> Option<Vec<String>> {
    let Some((first, rest)) = query.split_first() else {
        return rows.is_empty().then(Vec::new);
    };
    if *fuel == 0 {
        return None;
    }
    *fuel -= 1;

    let mut expanded: Vec<Vec<Pat>> = Vec::new();
    for row in rows {
        let mut firsts = Vec::new();
        flatten(&row[0], &mut firsts);
        for f in firsts {
            expanded.push([f].into_iter().chain(row[1..].iter().cloned()).collect());
        }
    }
    let mut queries = Vec::new();
    flatten(first, &mut queries);

    for q in queries {
        // Nothing looks at this column, so there is no need to split it.
        if matches!(q, Pat::Wild) && expanded.iter().all(|r| matches!(r[0], Pat::Wild)) {
            let rows: Vec<Vec<Pat>> = expanded.iter().map(|r| r[1..].to_vec()).collect();
            if let Some(mut w) = useful(p, &rows, rest, &tys[1..], fuel) {
                w.insert(0, "_".into());
                return Some(w);
            }
            continue;
        }
        let firsts: Vec<Pat> = expanded.iter().map(|r| r[0].clone()).collect();
        let space = match space(p, tys[0]) {
            // An integer whose type isn't known yet, as after `let n = 7`
            Space::Open if firsts.iter().chain([&q]).any(|f| matches!(f, Pat::Range(..))) => Space::Range(i128::MIN, i128::MAX),
            s => s,
        };
        for head in heads(space, &firsts, &q) {
            let Some(mut inner) = enter(&q, &head) else { continue };
            inner.extend_from_slice(rest);
            let rows: Vec<Vec<Pat>> = expanded
                .iter()
                .filter_map(|r| enter(&r[0], &head).map(|mut i| { i.extend_from_slice(&r[1..]); i }))
                .collect();
            let mut inner_tys = match &head {
                Head::Case(_, _, tys) => tys.clone(),
                Head::Len(n, t) => vec![*t; *n],
                _ => Vec::new(),
            };
            inner_tys.extend_from_slice(&tys[1..]);
            if let Some(mut w) = useful(p, &rows, &inner, &inner_tys, fuel) {
                let after = w.split_off(arity(&head));
                let mut out = vec![describe(p, tys[0], &head, w)];
                out.extend(after);
                return Some(out);
            }
        }
    }
    None
}
