use std::path::{Path, PathBuf};
use std::process::ExitCode;

use aetherc::System;
use aetherc::interp::{Options, Output};
use aetherc::syntax::Diagnostic;

const USAGE: &str = "\
usage: aetherc <command> <file.ae | package directory>...
       aetherc run <file.ae | package directory> [arguments]
       aetherc build <file.ae | package directory> [-o <program>] [--emit-c]
       aetherc check --lines <file.ae | package directory> [--unsaved <file.ae>]

  check    report syntax, type and ownership errors; `--target windows` does
           so for Windows; `--lines` is for editors: each error is one line,
           and `--unsaved` reads the text of one file from the input instead
  run      check a program, then run it
  build    compile a program, with the C compiler in $CC, clang or gcc;
           `--emit-c` writes the C code instead, and `--target windows`
           makes a program for Windows
  types    show the inferred type of every variable, and all type errors
  names    print all declarations and what their names mean; with `--all`,
           those of the library too
  mir      print the control-flow graph of every function
  tree     print the syntax tree of a file
  tokens   print the tokens of a file
  ast      print what is left of the tree for the next steps";

fn main() -> ExitCode {
    let mut args: Vec<String> = std::env::args().skip(1).collect();
    // `--target` may be anywhere, but what comes after the name of a program
    // that is run belongs to that.
    let mut system = System::this();
    let own = args.first().is_some_and(|a| a != "run");
    if let Some(i) = args.iter().position(|a| own && a == "--target") {
        let Some(named) = args.get(i + 1).and_then(|n| System::named(n)) else {
            eprintln!("error: `--target` can be `linux` or `windows`");
            return ExitCode::from(2);
        };
        system = named;
        args.drain(i..i + 2);
    }
    let Some((command, paths)) = args.split_first().filter(|(_, paths)| !paths.is_empty()) else {
        eprintln!("{USAGE}");
        return ExitCode::from(2);
    };
    if command == "run" {
        return run(Path::new(&paths[0]), paths[1..].to_vec());
    }
    if command == "build" {
        return build(paths, system);
    }
    if command == "check" && paths[0] == "--lines" {
        return check_for_editor(&paths[1..], system);
    }
    let mut errors = 0;
    let mut files = 0;
    let mut all = false;
    for path in paths {
        if command == "names" && path == "--all" {
            all = true;
            continue;
        }
        let result = match command.as_str() {
            "check" | "types" | "mir" => check(Path::new(path), command, system),
            "names" => names(Path::new(path), all, system),
            "tree" | "tokens" | "ast" => show_syntax(Path::new(path), command),
            _ => {
                eprintln!("{USAGE}");
                return ExitCode::from(2);
            }
        };
        match result {
            Ok((f, e)) => {
                files += f;
                errors += e;
            }
            Err(e) => {
                eprintln!("error: {path}: {e}");
                errors += 1;
            }
        }
    }
    if errors > 0 {
        eprintln!("{errors} error{}", if errors == 1 { "" } else { "s" });
        return ExitCode::FAILURE;
    }
    if command == "check" {
        println!("ok: {files} file{} checked, no errors", if files == 1 { "" } else { "s" });
    }
    ExitCode::SUCCESS
}

type Files = Vec<(String, PathBuf)>;
type Sources = Vec<(String, String)>;

/// Module names with their files, and module names with their text.
fn load(path: &Path, system: System) -> std::io::Result<(Files, Sources)> {
    load_with(path, None, system)
}

/// The same, but one file has a text that isn't saved yet.
fn load_with(path: &Path, unsaved: Option<(&Path, &str)>, system: System) -> std::io::Result<(Files, Sources)> {
    let mut files = if path.is_dir() { package(path, system)? } else { vec![(module_name(path), path.to_path_buf())] };
    let mut sources = Vec::new();
    for (module, file) in &files {
        let text = match unsaved {
            Some((name, text)) if same_file(name, file) => text.to_string(),
            _ => std::fs::read_to_string(file)?,
        };
        sources.push((module.clone(), text));
    }
    let borrowed: Vec<(String, &str)> = sources.iter().map(|(m, s)| (m.clone(), s.as_str())).collect();
    for (module, file, code) in aetherc::library_on(system, &borrowed) {
        files.push((module.into(), file.into()));
        sources.push((module.into(), code.into()));
    }
    Ok((files, sources))
}

/// Ends with the status of the program: 0, 1 if `main` returned an error,
/// or 101 if the program was stopped.
fn run(path: &Path, args: Vec<String>) -> ExitCode {
    let (files, sources) = match load(path, System::this()) {
        Ok(loaded) => loaded,
        Err(e) => {
            eprintln!("error: {}: {e}", path.display());
            return ExitCode::from(2);
        }
    };
    let borrowed: Vec<(String, &str)> = sources.iter().map(|(m, s)| (m.clone(), s.as_str())).collect();
    if aetherc::uses_c(&borrowed) {
        return run_native(path, &args);
    }
    // As for every process, the first argument is the program itself.
    let arguments = std::iter::once(path.display().to_string()).chain(args).collect();
    let options = Options { output: Output::Direct, steps: None };
    let (analysis, outcome) = aetherc::run(&borrowed, arguments, options);
    for (i, d) in &analysis.errors {
        report(&files[*i].1, &sources[*i].1, d);
    }
    let Some(outcome) = outcome else {
        let n = analysis.errors.len();
        eprintln!("{n} error{}; the program didn't run", if n == 1 { "" } else { "s" });
        return ExitCode::from(2);
    };
    if let Some(t) = &outcome.trap {
        eprintln!("{}: {}", if t.internal { "internal error" } else { "stopped" }, t.message);
        for (i, (function, module, span)) in t.stack.iter().enumerate() {
            let Some(k) = files.iter().position(|(m, _)| m == module) else { continue };
            let (line, column) = position(&sources[k].1, span.start as usize);
            eprintln!("  {} {}:{line}:{column} in `{function}`", if i == 0 { "at" } else { "by" }, files[k].1.display());
        }
        if t.internal {
            eprintln!("This is a mistake in aetherc, not in the program.");
        }
    }
    ExitCode::from(outcome.status as u8)
}

/// Only native code can call C functions, so a program that has some is built
/// and then run.
fn run_native(path: &Path, args: &[String]) -> ExitCode {
    let name = format!("aether-run-{}", std::process::id());
    let dir = std::env::temp_dir().join(name);
    if let Err(e) = std::fs::create_dir(&dir) {
        eprintln!("error: {}: {e}", dir.display());
        return ExitCode::from(2);
    }
    // `.` gets its name from the directory that it stands for.
    let mut program = dir.join(module_name(&path.canonicalize().unwrap_or_else(|_| path.into())));
    if cfg!(windows) {
        program.set_extension("exe");
    }
    let mut status = build(&[path.display().to_string(), "-o".into(), program.display().to_string()], System::this());
    if program.exists() {
        status = match std::process::Command::new(&program).args(args).status() {
            Ok(s) => ExitCode::from(s.code().unwrap_or_else(|| 128 + signal(&s)) as u8),
            Err(e) => {
                eprintln!("error: {}: {e}", program.display());
                ExitCode::from(2)
            }
        };
    }
    let _ = std::fs::remove_file(&program);
    let _ = std::fs::remove_dir(&dir);
    status
}

/// The signal that stopped a program, which then has no status of its own.
#[cfg(unix)]
fn signal(status: &std::process::ExitStatus) -> i32 {
    use std::os::unix::process::ExitStatusExt;
    status.signal().unwrap_or(0)
}

/// Only Unix has signals; elsewhere every program ends with a status.
#[cfg(not(unix))]
fn signal(_: &std::process::ExitStatus) -> i32 {
    0
}

fn build(args: &[String], system: System) -> ExitCode {
    let (mut path, mut to, mut emit) = (None, None, false);
    let mut args = args.iter();
    while let Some(a) = args.next() {
        match a.as_str() {
            "-o" => to = args.next().map(PathBuf::from),
            "--emit-c" => emit = true,
            _ if path.is_none() => path = Some(PathBuf::from(a)),
            _ => {
                eprintln!("{USAGE}");
                return ExitCode::from(2);
            }
        }
    }
    let Some(path) = path else {
        eprintln!("{USAGE}");
        return ExitCode::from(2);
    };
    let (files, sources) = match load(&path, system) {
        Ok(loaded) => loaded,
        Err(e) => {
            eprintln!("error: {}: {e}", path.display());
            return ExitCode::from(2);
        }
    };
    let borrowed: Vec<(String, &str)> = sources.iter().map(|(m, s)| (m.clone(), s.as_str())).collect();
    let names: Vec<String> = files.iter().map(|(_, f)| f.display().to_string()).collect();
    let (analysis, code) = aetherc::native(&borrowed, &names);
    for (i, d) in &analysis.errors {
        report(&files[*i].1, &sources[*i].1, d);
    }
    let Some(code) = code else {
        let n = analysis.errors.len();
        eprintln!("{n} error{}; nothing was built", if n == 1 { "" } else { "s" });
        return ExitCode::from(2);
    };
    // `src/hello.ae` becomes `hello` in the current directory.
    let name = path.canonicalize().ok().and_then(|p| p.file_stem().map(PathBuf::from)).unwrap_or("program".into());
    let mut to = to.unwrap_or_else(|| if emit { name.with_extension("c") } else { name });
    // Windows only starts a program if its name ends like this.
    if system == System::Windows && !emit && !to.extension().is_some_and(|e| e.eq_ignore_ascii_case("exe")) {
        to.as_mut_os_string().push(".exe");
    }
    let done = if emit { std::fs::write(&to, &code.code).map_err(|e| e.to_string()) } else { compile(&code, &to, system) };
    match done {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("error: {}: {e}", to.display());
            ExitCode::from(2)
        }
    }
}

/// Runs the first C compiler that exists.
fn compile(native: &aetherc::native::Compiled, to: &Path, system: System) -> Result<(), String> {
    use std::io::Write;
    use std::process::{Command, Stdio};
    let chosen = std::env::var("CC").ok().filter(|c| !c.is_empty());
    let elsewhere = system != System::this();
    if elsewhere && system == System::Linux && chosen.is_none() {
        return Err("set CC to a C compiler that makes programs for Linux".into());
    }
    // Those that make programs for Windows on another system, and the usual ones
    let usual = if elsewhere { ["x86_64-w64-mingw32-clang", "x86_64-w64-mingw32-gcc", "zig"] } else { ["clang", "gcc", "cc"] };
    let compilers = chosen.map_or(usual.map(String::from).to_vec(), |c| vec![c]);
    for c in &compilers {
        let mut command = Command::new(c);
        if c == "zig" {
            command.args(["cc", "-target", "x86_64-windows-gnu"]);
        }
        command.args(aetherc::native::FLAGS).arg("-o").arg(to).args(["-x", "c", "-", "-lm"]).args(native.links_on(system));
        let child = command.stdin(Stdio::piped()).spawn();
        let mut child = match child {
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => continue,
            r => r.map_err(|e| format!("{c}: {e}"))?,
        };
        // If the compiler gives up early, its status says so.
        let _ = child.stdin.take().map(|mut pipe| pipe.write_all(native.code.as_bytes()));
        let status = child.wait().map_err(|e| format!("{c}: {e}"))?;
        let why = match native.libraries.is_empty() {
            // The clang of Visual Studio is found first there, but can't do it.
            true if system == System::Windows => "it has to be gcc or clang of MinGW-w64: set CC to one of them".to_string(),
            true => "this is a mistake in aetherc".to_string(),
            false => format!("check that these libraries are installed: {}", native.libraries.join(", ")),
        };
        return if status.success() { Ok(()) } else { Err(format!("{c} couldn't build the generated code; {why}")) };
    }
    Err(format!("no C compiler was found (tried {})", compilers.join(", ")))
}

/// Returns the number of files and of errors.
fn check(path: &Path, command: &str, system: System) -> std::io::Result<(usize, usize)> {
    let (files, sources) = load(path, system)?;
    let borrowed: Vec<(String, &str)> = sources.iter().map(|(m, s)| (m.clone(), s.as_str())).collect();
    let analysis = if command == "mir" {
        let (analysis, graphs) = aetherc::mir(&borrowed);
        print!("{graphs}");
        analysis
    } else if command == "types" {
        aetherc::types(&borrowed)
    } else {
        aetherc::analyze(&borrowed)
    };
    if command == "types" {
        for (i, l) in &analysis.locals {
            let (line, _) = position(&sources[*i].1, l.span.start as usize);
            println!("{}:{line}: {}: {}", files[*i].1.display(), l.name, l.ty);
        }
    }
    for (i, d) in &analysis.errors {
        report(&files[*i].1, &sources[*i].1, d);
    }
    Ok((files.len(), analysis.errors.len()))
}

fn names(path: &Path, all: bool, system: System) -> std::io::Result<(usize, usize)> {
    let (files, sources) = load(path, system)?;
    let borrowed: Vec<(String, &str)> = sources.iter().map(|(m, s)| (m.clone(), s.as_str())).collect();
    let (errors, text) = aetherc::names(&borrowed, all);
    print!("{text}");
    for (i, d) in &errors {
        report(&files[*i].1, &sources[*i].1, d);
    }
    Ok((files.len(), errors.len()))
}

fn same_file(a: &Path, b: &Path) -> bool {
    a == b || a.canonicalize().is_ok_and(|a| b.canonicalize().is_ok_and(|b| a == b))
}

/// Writes one line for each error, with tabs between its parts: `error`, the
/// file, the line and byte where it starts and those where it ends, all from
/// 1, the message and the help. Lines with `note` belong to the error before.
fn check_for_editor(args: &[String], system: System) -> ExitCode {
    let (path, name) = match args {
        [path] => (path, None),
        [path, option, name] if option == "--unsaved" => (path, Some(name)),
        _ => {
            eprintln!("{USAGE}");
            return ExitCode::from(2);
        }
    };
    let mut text = String::new();
    let read = name.map_or(Ok(0), |_| std::io::Read::read_to_string(&mut std::io::stdin(), &mut text));
    let unsaved = name.map(|n| (Path::new(n), text.as_str()));
    let (files, sources) = match read.and_then(|_| load_with(Path::new(path), unsaved, system)) {
        Ok(loaded) => loaded,
        Err(e) => {
            eprintln!("error: {path}: {e}");
            return ExitCode::from(2);
        }
    };
    let borrowed: Vec<(String, &str)> = sources.iter().map(|(m, s)| (m.clone(), s.as_str())).collect();
    let analysis = aetherc::analyze(&borrowed);
    let mut out = String::new();
    for (i, d) in &analysis.errors {
        let (file, src) = (files[*i].1.display().to_string(), &sources[*i].1);
        let mut line = |kind: &str, start: u32, end: u32, message: &str, help: &str| {
            let place = |offset: u32| {
                let before = &src.as_bytes()[..(offset as usize).min(src.len())];
                let start = before.iter().rposition(|b| *b == b'\n').map_or(0, |i| i + 1);
                format!("{}\t{}", before.iter().filter(|b| **b == b'\n').count() + 1, before.len() - start + 1)
            };
            let clean = |s: &str| s.replace(['\t', '\n', '\r'], " ");
            out += &format!("{kind}\t{}\t{}\t{}\t{}\t{}\n", clean(&file), place(start), place(end.max(start)), clean(message), clean(help));
        };
        line("error", d.start, d.end, &d.message, d.help.as_deref().unwrap_or(""));
        for n in &d.notes {
            line("note", n.start, n.end, &n.message, "");
        }
    }
    print!("{out}");
    if analysis.errors.is_empty() { ExitCode::SUCCESS } else { ExitCode::FAILURE }
}

fn module_name(path: &Path) -> String {
    path.file_stem().map(|s| s.to_string_lossy().into_owned()).unwrap_or_default()
}

/// All modules of a package: `src/net/http.ae` is `name.net.http`.
fn package(dir: &Path, system: System) -> std::io::Result<Vec<(String, PathBuf)>> {
    let manifest = std::fs::read_to_string(dir.join("aether.toml"))?;
    let name = manifest
        .lines()
        .filter_map(|l| l.split_once('='))
        .find(|(key, _)| key.trim() == "name")
        .map(|(_, value)| value.trim().trim_matches('"').replace('-', "_"))
        .ok_or_else(|| std::io::Error::other("aether.toml has no package name"))?;
    let mut out = Vec::new();
    let mut queue = vec![(name, dir.join("src"))];
    while let Some((prefix, dir)) = queue.pop() {
        for entry in std::fs::read_dir(dir)? {
            let path = entry?.path();
            let name = module_name(&path);
            if path.is_dir() {
                queue.push((format!("{prefix}.{name}"), path));
            } else if path.extension().is_some_and(|e| e == "ae") {
                // Leaves out what is for another system, or has a file for this one.
                let (first, only) = System::split_name(&name);
                let replaced = only.is_none() && path.with_file_name(format!("{name}{}.ae", system.ending())).exists();
                if !replaced && only.is_none_or(|s| s == system) {
                    out.push((format!("{prefix}.{first}"), path));
                }
            }
        }
    }
    out.sort();
    Ok(out)
}

fn show_syntax(path: &Path, command: &str) -> std::io::Result<(usize, usize)> {
    let src = std::fs::read_to_string(path)?;
    let parsed = aetherc::parse(&src);
    if command == "tree" {
        print!("{}", parsed.tree.dump(&src, false));
    } else if command == "ast" {
        if parsed.errors.is_empty() {
            let module = aetherc::lower::lower(&src, &parsed.tree);
            module.imports.iter().for_each(|i| println!("{i:?}"));
            module.items.iter().for_each(|i| println!("{i:?}"));
            println!("{} expressions", module.expr_count);
        }
    } else {
        for t in &parsed.tree.tokens {
            println!("{:>6}  {:?} {:?}", t.start, t.kind, &src[t.start as usize..t.end as usize]);
        }
    }
    for d in &parsed.errors {
        report(path, &src, d);
    }
    Ok((1, parsed.errors.len()))
}

/// Line and column, both starting at 1.
fn position(src: &str, offset: usize) -> (usize, usize) {
    let line_start = src[..offset].rfind('\n').map_or(0, |i| i + 1);
    (src[..offset].matches('\n').count() + 1, src[line_start..offset].chars().count() + 1)
}

fn report(file: &Path, src: &str, d: &Diagnostic) {
    let start = d.start as usize;
    let line_start = src[..start].rfind('\n').map_or(0, |i| i + 1);
    let line_end = src[start..].find('\n').map_or(src.len(), |i| start + i);
    let (number, column) = position(src, start);
    let line = src[line_start..line_end].trim_end();
    // Keep tabs, so that the caret lines up.
    let pad: String = src[line_start..start].chars().map(|c| if c == '\t' { c } else { ' ' }).collect();
    let end = (d.end as usize).clamp(start, line_end);
    let carets = "^".repeat(src[start..end].chars().count().max(1));
    let gutter = " ".repeat(number.to_string().len());

    eprintln!("error: {}", d.message);
    eprintln!("{gutter}--> {}:{number}:{column}", file.display());
    eprintln!("{number} | {line}");
    eprintln!("{gutter} | {pad}{carets}");
    for n in &d.notes {
        let (at, _) = position(src, n.start as usize);
        let start = src[..n.start as usize].rfind('\n').map_or(0, |i| i + 1);
        let end = src[start..].find('\n').map_or(src.len(), |i| start + i);
        let pad: String = src[start..n.start as usize].chars().map(|c| if c == '\t' { c } else { ' ' }).collect();
        let marks = "-".repeat(src[n.start as usize..(n.end as usize).clamp(n.start as usize, end)].chars().count().max(1));
        eprintln!("{at:>width$} | {}", src[start..end].trim_end(), width = gutter.len());
        eprintln!("{gutter} | {pad}{marks} {}", n.message);
    }
    if let Some(help) = &d.help {
        eprintln!("{gutter} = help: {help}");
    }
    eprintln!();
}
