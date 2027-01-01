//! Front end of the AETHER compiler: source text → tokens → lossless syntax
//! tree → names and types → control-flow graphs → ownership.

pub mod ast;
pub mod build;
pub mod check;
pub mod exhaust;
pub mod facts;
pub mod infer;
pub mod interp;
pub mod items;
pub mod lexer;
pub mod lower;
pub mod mir;
pub mod mir_text;
pub mod names;
pub mod native;
pub mod natives;
pub mod ownership;
pub mod parser;
pub mod program;
pub mod show;
pub mod syntax;
pub mod types;
pub mod value;

pub use parser::{Parse, parse};

use check::LocalInfo;
use syntax::Diagnostic;

/// The result of checking one package.
pub struct Analysis {
    /// Errors with the index of the file they are in
    pub errors: Vec<(usize, Diagnostic)>,
    /// Whether the types are right, so that ownership was checked too
    pub well_typed: bool,
    /// Every variable with its type, by file
    pub locals: Vec<(usize, LocalInfo)>,
}

/// Parses and checks modules that belong together. Each source comes with
/// its dotted module path. Types are only checked if everything parses.
pub fn analyze(sources: &[(String, &str)]) -> Analysis {
    // The checker follows the structure of the code recursively. With this
    // stack it can do so for everything that `MAX_DEPTH` lets through.
    with_stack(|| analyze_here(sources, None).0)
}

/// Like `analyze`, and also returns the control-flow graphs of all functions
/// and values as text.
pub fn mir(sources: &[(String, &str)]) -> (Analysis, String) {
    with_stack(|| {
        let mut code = ownership::Code::default();
        let (analysis, program) = analyze_here(sources, Some(&mut code));
        let text = program.filter(|_| analysis.well_typed).map(|p| mir_text::dump(&p, &code));
        (analysis, text.unwrap_or_default())
    })
}

/// Checks everything but ownership, for looking at the types of a program.
pub fn types(sources: &[(String, &str)]) -> Analysis {
    with_stack(|| {
        let (parsed, errors) = parse_all(sources);
        if !errors.is_empty() {
            return Analysis { errors, well_typed: false, locals: Vec::new() };
        }
        typed(sources, &parsed).0
    })
}

/// Finds what all names in declarations mean, and returns it as text. With
/// `all`, the library is in it as well.
pub fn names(sources: &[(String, &str)], all: bool) -> (Vec<(usize, Diagnostic)>, String) {
    with_stack(|| {
        let (parsed, errors) = parse_all(sources);
        if !errors.is_empty() {
            return (errors, String::new());
        }
        let (program, ids) = load(sources, &parsed);
        (errors_by_file(&program, &ids), names::dump(&program, if all { None } else { Some(&ids) }))
    })
}

/// Runs the function `main` if the program has no errors. Returns the exit
/// status as well.
pub fn run(sources: &[(String, &str)], args: Vec<String>, options: interp::Options) -> (Analysis, Option<interp::Outcome>) {
    with_stack(move || {
        let mut code = ownership::Code::default();
        let (analysis, program) = analyze_here(sources, Some(&mut code));
        let outcome = match program {
            Some(p) if analysis.errors.is_empty() => Some(interp::run(p, code, args, options)),
            _ => None,
        };
        (analysis, outcome)
    })
}

/// Turns a program without errors into C code. `files` are the names that
/// messages of the program use for its files. What can't be compiled yet is
/// reported like any other error.
pub fn native(sources: &[(String, &str)], files: &[String]) -> (Analysis, Option<native::Compiled>) {
    with_stack(|| {
        let mut code = ownership::Code::default();
        let (mut analysis, program) = analyze_here(sources, Some(&mut code));
        let Some(p) = program.filter(|_| analysis.errors.is_empty()) else { return (analysis, None) };
        let places: Vec<native::Source> = (sources.iter().zip(files))
            .map(|((module, text), file)| native::Source { module: p.module_ids[module.as_str()], file: file.clone(), text })
            .collect();
        let modules: Vec<types::ModId> = places.iter().map(|s| s.module).collect();
        match native::generate(p, code, &places) {
            Ok(c) => (analysis, Some(c)),
            Err(problems) => {
                for p in problems {
                    let file = modules.iter().position(|m| *m == p.module).unwrap_or(0);
                    let d = Diagnostic { start: p.span.start, end: p.span.end, message: p.message, help: None, notes: Vec::new() };
                    analysis.errors.push((file, d));
                }
                (analysis, None)
            }
        }
    })
}

/// Modules of the library that are written in AETHER: path, file, code. They
/// are compiled together with the programs that import them.
const WRITTEN: [(&str, &str, &str); 10] = [
    ("std.ser.json", "std/ser/json.ae", include_str!("../std/std/ser/json.ae")),
    ("std.ui", "std/ui.ae", include_str!("../std/std/ui.ae")),
    ("std.ui.editing", "std/ui/editing.ae", include_str!("../std/std/ui/editing.ae")),
    ("std.ui.fonts", "std/ui/fonts.ae", include_str!("../std/std/ui/fonts.ae")),
    ("std.ui.glyphs", "std/ui/glyphs.ae", include_str!("../std/std/ui/glyphs.ae")),
    ("std.ui.gpu", "std/ui/gpu.ae", include_str!("../std/std/ui/gpu.ae")),
    ("std.ui.layout", "std/ui/layout.ae", include_str!("../std/std/ui/layout.ae")),
    ("std.ui.platform", "std/ui/platform.ae", include_str!("../std/std/ui/platform.ae")),
    ("std.ui.shaders", "std/ui/shaders.ae", include_str!("../std/std/ui/shaders.ae")),
    ("std.ui.widths", "std/ui/widths.ae", include_str!("../std/std/ui/widths.ae")),
];

/// What they belong to: a program that imports something of `std.ui` gets all
/// of it.
const PARTS: [&str; 2] = ["ser", "ui"];

/// Those that are others on Windows
const FOR_WINDOWS: [(&str, &str, &str); 3] = [
    ("std.ui.fonts", "std/ui/fonts.windows.ae", include_str!("../std/std/ui/fonts.windows.ae")),
    ("std.ui.platform", "std/ui/platform.windows.ae", include_str!("../std/std/ui/platform.windows.ae")),
    ("std.ui.shaders", "std/ui/shaders.windows.ae", include_str!("../std/std/ui/shaders.windows.ae")),
];

/// The system that a program is for. A file `x.windows.ae` takes the place of
/// `x.ae` in programs for Windows, and `x.linux.ae` does so for Linux.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum System {
    Linux,
    Windows,
}

impl System {
    /// The one that the compiler runs on
    pub fn this() -> System {
        if cfg!(windows) { System::Windows } else { System::Linux }
    }

    pub fn named(name: &str) -> Option<System> {
        match name {
            "linux" => Some(System::Linux),
            "windows" => Some(System::Windows),
            _ => None,
        }
    }

    pub fn ending(self) -> &'static str {
        if self == System::Windows { ".windows" } else { ".linux" }
    }

    /// `files.windows` is `files` and its system, and `files` is for every one.
    pub fn split_name(name: &str) -> (&str, Option<System>) {
        for system in [System::Linux, System::Windows] {
            if let Some(first) = name.strip_suffix(system.ending()).filter(|f| !f.is_empty()) {
                return (first, Some(system));
            }
        }
        (name, None)
    }
}

/// The modules of the library that have to be added to a program: path, file
/// and code.
pub fn library_for(sources: &[(String, &str)]) -> Vec<(&'static str, &'static str, &'static str)> {
    library_on(System::this(), sources)
}

/// The same for a program that is for a certain system
pub fn library_on(system: System, sources: &[(String, &str)]) -> Vec<(&'static str, &'static str, &'static str)> {
    let used = |src: &str, part: &str| {
        let parsed = parse(src);
        // Only a tree without errors has all its parts. With errors, nothing
        // else is looked at anyway.
        if !parsed.errors.is_empty() {
            return false;
        }
        let imports = lower::lower(src, &parsed.tree).imports;
        imports.iter().any(|i| i.path.len() >= 2 && &*i.path[0].text == "std" && &*i.path[1].text == part)
            || imports.iter().any(|i| {
                let path = i.path.len() == 1 && &*i.path[0].text == "std";
                path && i.list.iter().flatten().any(|l| l.first().is_some_and(|n| &*n.text == part))
            })
    };
    let needs = |part: &str| sources.iter().any(|(_, src)| src.contains(part) && used(src, part));
    let found: Vec<&str> = with_stack(|| PARTS.into_iter().filter(|part| needs(part)).collect());
    let own = |m: &(&'static str, &'static str, &'static str)| FOR_WINDOWS.into_iter().find(|w| system == System::Windows && w.0 == m.0);
    let wanted = WRITTEN.iter().filter(|m| m.0.split('.').nth(1).is_some_and(|part| found.contains(&part)));
    wanted.map(|m| own(m).unwrap_or(*m)).collect()
}

/// Whether a program calls C functions, which only native code can
pub fn uses_c(sources: &[(String, &str)]) -> bool {
    let is_extern = |t: &syntax::Tree| (0..t.nodes.len()).any(|n| t.nodes[n].kind == syntax::Kind::ExternDecl);
    with_stack(|| sources.iter().any(|(_, src)| src.contains("extern") && is_extern(&parse(src).tree)))
}

fn with_stack<T: Send>(f: impl FnOnce() -> T + Send) -> T {
    std::thread::scope(|s| {
        let worker = std::thread::Builder::new().stack_size(1 << 30).spawn_scoped(s, f);
        match worker.expect("the system can start a thread").join() {
            Ok(result) => result,
            Err(panic) => std::panic::resume_unwind(panic),
        }
    })
}

/// How many levels of syntax may be inside each other. Each term of a long
/// sum is one level.
const MAX_DEPTH: usize = 4000;

/// Finds the start of code that is nested deeper than `MAX_DEPTH`.
fn too_deep(tree: &syntax::Tree) -> Option<u32> {
    let mut found = None;
    tree.walk(|depth, e| {
        if let syntax::Element::Token(t) = e
            && depth > MAX_DEPTH
            && found.is_none()
        {
            found = Some(tree.tokens[t as usize].start);
        }
    });
    found
}

/// Also finds what is too deep for the next steps.
fn parse_all(sources: &[(String, &str)]) -> (Vec<Parse>, Vec<(usize, Diagnostic)>) {
    let parsed: Vec<Parse> = sources.iter().map(|(_, src)| parse(src)).collect();
    let mut errors: Vec<(usize, Diagnostic)> = Vec::new();
    for (i, p) in parsed.iter().enumerate() {
        errors.extend(p.errors.iter().map(|e| (i, e.clone())));
        if let Some(start) = too_deep(&p.tree) {
            let message = "this expression is too long to check".to_string();
            let help = Some("split it up with `let`".to_string());
            errors.push((i, Diagnostic { start, end: start, message, help, notes: Vec::new() }));
        }
    }
    (parsed, errors)
}

fn load(sources: &[(String, &str)], parsed: &[Parse]) -> (program::Program, Vec<types::ModId>) {
    let modules = sources.iter().zip(parsed).map(|((path, src), p)| (path.clone(), lower::lower(src, &p.tree)));
    program::Program::load(modules.collect())
}

/// Sorted, with the index of the file each error is in
fn errors_by_file(p: &program::Program, ids: &[types::ModId]) -> Vec<(usize, Diagnostic)> {
    // A library module can only be at fault through a bug in its interface.
    let file = |m: types::ModId| ids.iter().position(|i| *i == m).unwrap_or(0);
    let mut errors: Vec<(usize, Diagnostic)> = p.errors.iter().map(|(m, e)| (file(*m), e.clone())).collect();
    errors.sort_by_key(|(i, e)| (*i, e.start));
    errors
}

fn analyze_here(sources: &[(String, &str)], code: Option<&mut ownership::Code>) -> (Analysis, Option<program::Program>) {
    let (parsed, errors) = parse_all(sources);
    if !errors.is_empty() {
        return (Analysis { errors, well_typed: false, locals: Vec::new() }, None);
    }
    let (mut analysis, mut program, ids) = typed(sources, &parsed);
    // Ownership only makes sense for a program whose types are right.
    if analysis.well_typed {
        ownership::check(&mut program, &ids, code);
        analysis.errors = errors_by_file(&program, &ids);
    }
    (analysis, Some(program))
}

fn typed(sources: &[(String, &str)], parsed: &[Parse]) -> (Analysis, program::Program, Vec<types::ModId>) {
    let (mut program, ids) = load(sources, parsed);
    let locals = check::check(&mut program, &ids);
    let file = |m: types::ModId| ids.iter().position(|i| *i == m);
    let locals = locals.into_iter().filter_map(|l| Some((file(l.module)?, l))).collect();
    let analysis = Analysis { errors: errors_by_file(&program, &ids), well_typed: program.errors.is_empty(), locals };
    (analysis, program, ids)
}
