//! Checks the compiler in `aetherc`, which is written in AETHER: it has to
//! say exactly the same as this one, also about code that is broken.

use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicUsize, Ordering};

#[allow(dead_code)]
mod shared;
use aetherc::syntax::Kind;
use shared::{Rng, change, number, tokens};

const HERE: &str = env!("CARGO_MANIFEST_DIR");

/// All files below a directory that end with `.ae`
fn find(dir: &Path, found: &mut Vec<PathBuf>) {
    for entry in fs::read_dir(dir).unwrap() {
        let path = entry.unwrap().path();
        if path.is_dir() {
            find(&path, found);
        } else if path.extension().is_some_and(|e| e == "ae") {
            found.push(path);
        }
    }
    found.sort();
}

fn below(dir: &str) -> Vec<PathBuf> {
    let mut found = Vec::new();
    find(&Path::new(HERE).join(dir), &mut found);
    found
}

/// Builds the compiler, if there is a C compiler.
fn built(place: &Path) -> Option<PathBuf> {
    // To start the C compiler, it asks Linux for more than the library does.
    if !cfg!(target_os = "linux") {
        return None;
    }
    let files = below("../aetherc/src");
    let name = |p: &PathBuf| format!("aetherc.{}", p.file_stem().unwrap().to_string_lossy());
    let texts: Vec<(String, String)> = files.iter().map(|p| (name(p), fs::read_to_string(p).unwrap())).collect();
    let mut sources: Vec<(String, &str)> = texts.iter().map(|(name, src)| (name.clone(), src.as_str())).collect();
    let more = aetherc::library_for(&sources);
    sources.extend(more.iter().map(|(module, _, code)| (module.to_string(), *code)));
    let names: Vec<String> = sources.iter().map(|(module, _)| module.clone()).collect();
    let (analysis, code) = aetherc::native(&sources, &names);
    let messages: Vec<String> = analysis.errors.iter().map(|(i, e)| format!("{}: {}", names[*i], e.message)).collect();
    let code = code.unwrap_or_else(|| panic!("{}", messages.join("\n")));

    let to = place.join("aetherc");
    let mut command = Command::new("clang");
    command.args(aetherc::native::FLAGS).arg("-O1");
    if std::env::var_os("AETHER_SANITIZE").is_some() {
        command.args(["-g", "-fsanitize=address,undefined", "-fno-sanitize=alignment,function", "-fno-sanitize-recover=undefined"]);
    }
    command.arg("-o").arg(&to).args(["-x", "c", "-", "-lm"]).args(code.links());
    let mut child = command.stdin(Stdio::piped()).spawn().ok()?;
    child.stdin.take().unwrap().write_all(code.code.as_bytes()).unwrap();
    assert!(child.wait().unwrap().success());
    Some(to)
}

/// What a compiler writes, as output and as errors, and its status
fn say(program: &Path, command: &str, files: &[PathBuf]) -> (String, String, Option<i32>) {
    // The one in AETHER reads the library, the other one contains it.
    let library = Path::new(HERE).join("std");
    let done = Command::new(program).arg(command).args(files).env("AETHER_LIBRARY", library).output().unwrap();
    let text = |b: Vec<u8>| String::from_utf8(b).unwrap();
    // What `AETHER_SANITIZE` says each time
    let general = |l: &&str| !l.contains("ASan doesn't fully support makecontext");
    (text(done.stdout), text(done.stderr).split_inclusive('\n').filter(general).collect(), done.status.code())
}

/// Finds a file about which the two don't agree.
fn compare(own: &Path, command: &str, files: &[PathBuf]) {
    let some: Vec<&[PathBuf]> = files.chunks(25).collect();
    let next = AtomicUsize::new(0);
    std::thread::scope(|s| {
        for _ in 0..8 {
            s.spawn(|| {
                while let Some(files) = some.get(next.fetch_add(1, Ordering::Relaxed)) {
                    compare_some(own, command, files);
                }
            });
        }
    });
}

fn compare_some(own: &Path, command: &str, files: &[PathBuf]) {
    let rust = Path::new(env!("CARGO_BIN_EXE_aetherc"));
    if say(rust, command, files) == say(own, command, files) {
        return;
    }
    for file in files {
        let one = std::slice::from_ref(file);
        let (wanted, got) = (say(rust, command, one), say(own, command, one));
        assert!(wanted == got, "{command} {}\n--- wanted\n{wanted:?}\n--- got\n{got:?}", file.display());
    }
    panic!("{command}: they only differ when they get several files");
}

/// Compares the C code of each program, and returns how many there was code
/// for.
fn compare_code(own: &Path, files: &[PathBuf]) -> usize {
    let rust = Path::new(env!("CARGO_BIN_EXE_aetherc"));
    let (next, written) = (AtomicUsize::new(0), AtomicUsize::new(0));
    std::thread::scope(|s| {
        for _ in 0..8 {
            s.spawn(|| {
                while let Some(file) = files.get(next.fetch_add(1, Ordering::Relaxed)) {
                    let words: Vec<PathBuf> = vec![file.clone(), "--emit-c".into(), "-o".into(), "/dev/stdout".into()];
                    let (wanted, got) = (say(rust, "build", &words), say(own, "build", &words));
                    if wanted != got {
                        let line = wanted.0.lines().zip(got.0.lines()).find(|(a, b)| a != b);
                        panic!("the code of {} differs: {line:?}\n{}\n{}", file.display(), wanted.1, got.1);
                    }
                    written.fetch_add(!wanted.0.is_empty() as usize, Ordering::Relaxed);
                }
            });
        }
    });
    written.into_inner()
}

/// Pieces that tend to upset a parser
const PIECES: [&str; 72] = [
    "{", "}", "(", ")", "[", "]", "\"", "\"\"\"", "'", "\\", "\n", "\r\n", "\r", "|", "->", "=>", "=", ":", ",", ";", "..",
    "..<", "?", "?.", "@", "/*", "*/", "//", "r#\"", "b\"", "b'", "0x", "0b12", "1e", "2.5u8", "1_0zz", "é", "😀", "\u{301}",
    "\0", "&&", "::", "#", "\\x4", "\\u{D800}", "''", "'ab'", "{{", " if ", " else ", " when ", " let ", " type ", " has ",
    " can ", " try ", " catch ", " region ", " trust ", " import ", " export ", " par ", " select ", " edit ", " is ",
    " comptime ", " extern ", " ability ", " fn ", " some ", " break ", " : for ",
];

fn damaged(place: &Path, sources: &[PathBuf]) -> Vec<PathBuf> {
    let texts: Vec<String> = sources.iter().map(|p| fs::read_to_string(p).unwrap()).collect();
    let mut rng = Rng(0x9E37_79B9_7F4A_7C15 ^ number("FUZZ_SEED", 0));
    let mut files = Vec::new();
    for i in 0..number("FUZZ_ROUNDS", 3_000) {
        let lines: Vec<&str> = texts[rng.below(texts.len())].split_inclusive('\n').collect();
        let from = rng.below(lines.len());
        let to = (from + 5 + rng.below(60)).min(lines.len());
        let mut chars: Vec<char> = lines[from..to].concat().chars().collect();
        for _ in 0..1 + rng.below(6) {
            let at = rng.below(chars.len());
            let len = rng.below(30).min(chars.len() - at);
            if rng.below(4) == 0 {
                chars.drain(at..at + len);
            } else {
                chars.splice(at..at, PIECES[rng.below(PIECES.len())].chars());
            }
        }
        let file = place.join(format!("{i}.ae"));
        fs::write(&file, chars.into_iter().collect::<String>()).unwrap();
        files.push(file);
    }
    files
}

/// Programs with a few other words, so that many of them are still right
fn changed(place: &Path, sources: &[PathBuf]) -> Vec<PathBuf> {
    let mut rng = Rng(0xD1B5_4A32_D192_ED03 ^ number("FUZZ_SEED", 0));
    let mut files = Vec::new();
    let texts: Vec<String> = sources.iter().map(|p| fs::read_to_string(p).unwrap()).collect();
    let short: Vec<&String> = texts.iter().filter(|t| t.len() < 20_000).collect();
    for i in 0..number("FUZZ_ROUNDS", 3_000) / 5 {
        let mut words = tokens(short[rng.below(short.len())]);
        for _ in 0..rng.below(4) {
            change(&mut words, &mut rng);
        }
        let file = place.join(format!("changed-{i}.ae"));
        fs::write(&file, words.into_iter().map(|(_, text)| text).collect::<String>()).unwrap();
        files.push(file);
    }
    files
}

/// Each program of some test files, in a file of its own
fn parts(place: &Path, sources: &[&str]) -> Vec<PathBuf> {
    let mut files = Vec::new();
    for from in sources {
        let all = fs::read_to_string(Path::new(HERE).join(format!("tests/{from}.ae"))).unwrap();
        let from = from.replace('/', "-");
        for (i, part) in format!("\n{all}").split("\n//// ").skip(1).enumerate() {
            let (_, program) = part.split_once('\n').unwrap();
            let file = place.join(format!("{from}-{i}.ae"));
            fs::write(&file, program).unwrap();
            files.push(file);
        }
    }
    files
}

/// Programs in which lines have moved, and words such as `move` and `copy`
/// have come or gone. The types often stay right, but ownership doesn't.
fn upset(place: &Path, sources: &[PathBuf]) -> Vec<PathBuf> {
    let mut rng = Rng(0x8EBC_6AF0_9C88_C6E3 ^ number("FUZZ_SEED", 0));
    let mut files = Vec::new();
    for i in 0..number("FUZZ_ROUNDS", 3_000) {
        let text = fs::read_to_string(&sources[rng.below(sources.len())]).unwrap();
        let mut lines: Vec<String> = text.lines().map(String::from).collect();
        for _ in 0..1 + rng.below(3) {
            let at = rng.below(lines.len());
            let other = (at + rng.below(9)).min(lines.len() - 1);
            match rng.below(5) {
                0 => lines.swap(at, other),
                1 => lines.insert(other, lines[at].clone()),
                2 if lines.len() > 1 => drop(lines.remove(at)),
                _ => {
                    let mut words: Vec<String> = tokens(&lines[at]).into_iter().map(|(_, word)| word).collect();
                    let word = ["move", "edit", "copy"][rng.below(3)];
                    let known: Vec<usize> =
                        (0..words.len()).filter(|i| ["move", "edit", "copy"].contains(&words[*i].trim())).collect();
                    let names: Vec<usize> =
                        (0..words.len()).filter(|i| words[*i].starts_with(|c: char| c.is_ascii_lowercase())).collect();
                    if !known.is_empty() && rng.below(2) == 0 {
                        words[known[rng.below(known.len())]] = if rng.below(2) == 0 { String::new() } else { word.into() };
                    } else if !names.is_empty() {
                        words.insert(names[rng.below(names.len())], format!("{word} "));
                    }
                    lines[at] = words.concat();
                }
            }
        }
        let file = place.join(format!("upset-{i}.ae"));
        fs::write(&file, lines.join("\n") + "\n").unwrap();
        files.push(file);
    }
    files
}

/// Declarations from everywhere, in which some names are exchanged. Most of
/// them can be read, but mean something else or nothing.
fn renamed(place: &Path, sources: &[PathBuf]) -> Vec<PathBuf> {
    let mut rng = Rng(0xA076_1D64_78BD_642F ^ number("FUZZ_SEED", 0));
    let is_name = |k: Kind| matches!(k, Kind::LIdent | Kind::UIdent);
    let mut items = Vec::new();
    for file in sources {
        let src = fs::read_to_string(file).unwrap();
        for item in src.replace("\r\n", "\n").split("\n\n") {
            if item.len() < 3_000 && item.contains(['{', '=']) && !item.starts_with([' ', '\t']) {
                items.push(tokens(item));
            }
        }
    }
    // Some are only comments.
    items.retain(|i| !i.is_empty());
    let mut files = Vec::new();
    for i in 0..number("FUZZ_ROUNDS", 3_000) / 3 {
        let mut text = String::new();
        for _ in 0..2 + rng.below(6) {
            let mut words = items[rng.below(items.len())].clone();
            for _ in 0..rng.below(3) {
                let (a, b) = (rng.below(words.len()), rng.below(words.len()));
                if is_name(words[a].0) && words[a].0 == words[b].0 {
                    words[a] = words[b].clone();
                }
            }
            text.extend(words.into_iter().map(|(_, word)| word));
            text.push('\n');
        }
        let file = place.join(format!("renamed-{i}.ae"));
        fs::write(&file, text).unwrap();
        files.push(file);
    }
    files
}

/// Whole packages, each with a few other words in one of its files. Nearly
/// all of it still makes sense, so that the types are really looked at.
fn changed_packages(place: &Path, packages: &[PathBuf]) -> Vec<PathBuf> {
    let mut rng = Rng(0xE703_7ED1_A0B4_28DB ^ number("FUZZ_SEED", 0));
    let mut copies = Vec::new();
    for i in 0..number("FUZZ_ROUNDS", 3_000) / 20 {
        let package = &packages[rng.below(packages.len())];
        let to = place.join(format!("package-{i}"));
        fs::create_dir_all(to.join("src")).unwrap();
        fs::copy(package.join("aether.toml"), to.join("aether.toml")).unwrap();
        let mut files = Vec::new();
        find(&package.join("src"), &mut files);
        let chosen = rng.below(files.len());
        for (k, file) in files.iter().enumerate() {
            let mut text = fs::read_to_string(file).unwrap();
            if k == chosen {
                let mut words = tokens(&text);
                (0..1 + rng.below(3)).for_each(|_| change(&mut words, &mut rng));
                text = words.into_iter().map(|(_, word)| word).collect();
            }
            let file = to.join("src").join(file.strip_prefix(package.join("src")).unwrap());
            fs::create_dir_all(file.parent().unwrap()).unwrap();
            fs::write(file, text).unwrap();
        }
        copies.push(to);
    }
    copies
}

/// Very deep, very long and very short files
fn hard(place: &Path) -> Vec<PathBuf> {
    let mut texts: Vec<String> = Vec::new();
    for open in ["(", "[", "{", "-", "not ", "x => ", "f(", "a[", "if ", "\"{", "when a { b -> ", "^", "a + (", "par "] {
        texts.push(format!("main() {{ {} }}", open.repeat(5_000)));
    }
    for open in ["^", "[", "(", "any ", "Vec[", "() -> ", "*var "] {
        texts.push(format!("f(x: {}) {{ }}", open.repeat(5_000)));
    }
    texts.push(format!("f() {{ when x {{ {} }} }}", "A(".repeat(5_000)));
    texts.push(format!("f() {{ x = {}1 }}", "1 + ".repeat(1_000)));
    texts.push(format!("f() {{ if a {{ }}{} }}", " else if b { }".repeat(1_000)));
    for text in ["", "\n", "\0", "'", "\"", "b'", "b\"", "r#", "\\", "\r", "\"\\", "0x", "//", "/", "\"{", "\"\\u{", "\u{feff}"] {
        texts.push(text.to_string());
    }
    let save = |(i, text): (usize, &String)| {
        let file = place.join(format!("hard-{i}.ae"));
        fs::write(&file, text).unwrap();
        file
    };
    texts.iter().enumerate().map(save).collect()
}

#[test]
fn reads_like_the_other_one() {
    let place = Path::new(env!("CARGO_TARGET_TMPDIR")).join(format!("own-{}", std::process::id()));
    fs::create_dir_all(&place).unwrap();
    let Some(own) = built(&place) else {
        eprintln!("skipped: this needs clang, and Linux");
        return fs::remove_dir_all(place).unwrap();
    };
    let files: Vec<PathBuf> =
        ["../aetherc", "../apps", "../examples", "std", "tests"].iter().flat_map(|d| below(d)).collect();
    assert!(files.len() > 90);
    compare(&own, "tokens", &files);
    compare(&own, "tree", &files);
    compare(&own, "tree", &hard(&place));
    compare(&own, "tree", &damaged(&place, &files));

    let changed = changed(&place, &files);
    let rust = Path::new(env!("CARGO_BIN_EXE_aetherc"));
    let whole = say(rust, "ast", &changed).0.lines().filter(|l| l.ends_with(" expressions")).count();
    assert!(whole * 4 > changed.len(), "only {whole} of {} programs can be read", changed.len());
    compare(&own, "ast", &files);
    compare(&own, "ast", &changed);

    let rejected = parts(&place, &["programs/rejected", "programs/ownership_rejected"]);
    let right = parts(&place, &["run/language", "run/tasks", "run/jobs", "run/traps", "run/programs", "run/files", "run/json"]);
    let renamed = renamed(&place, &files);
    let whole = say(rust, "names", &renamed).0.lines().filter(|l| l.ends_with(" blocks")).count();
    assert!(whole * 3 > renamed.len(), "only {whole} of {} programs can be read", renamed.len());
    compare(&own, "names", &files);
    compare(&own, "names", &hard(&place));
    compare(&own, "names", &rejected);
    compare(&own, "names", &renamed);
    // Whole packages, with all of the library
    let packages = ["../aetherc", "../apps/editor", "../apps/terminal", "../examples/web_api"].map(|dir| Path::new(HERE).join(dir));
    compare(&own, "names", &[&["--all".into()], &packages[..]].concat());

    for some in [&files, &hard(&place), &rejected, &renamed, &changed, &packages.to_vec()] {
        compare(&own, "types", some);
    }
    // Ownership: `mir` also shows its errors.
    for some in [&files, &hard(&place), &rejected, &right, &changed, &packages.to_vec()] {
        compare(&own, "mir", some);
    }
    compare(&own, "check", &[&files[..], &right, &packages].concat());
    // The C code. That of the compiler itself is the same, so it can build
    // itself, and the result is the same program again.
    assert_eq!(compare_code(&own, &packages), packages.len());
    let count = compare_code(&own, &right);
    assert!(count * 10 > right.len() * 9, "only {count} of {} programs have code", right.len());
    compare_code(&own, &[&files[..], &hard(&place), &rejected, &changed].concat());
    let hello = place.join("hello");
    let words = [Path::new(HERE).join("../examples/01_hello.ae"), "-o".into(), hello.clone()];
    assert_eq!(say(&own, "build", &words), (String::new(), String::new(), Some(0)));
    assert!(Command::new(hello).output().unwrap().stdout.starts_with(b"Hello"));
    let wrong = parts(&place, &["programs/ownership_rejected"]);
    let sources = [right, wrong, below("../examples")].concat();
    let upset = upset(&place, &sources);
    let mut count = [0, 0];
    for file in upset.iter().take(1000) {
        let (graphs, errors, _) = say(rust, "mir", std::slice::from_ref(file));
        count[errors.is_empty() as usize] += !graphs.is_empty() as usize;
    }
    assert!(count[0] >= 5 && count[1] >= 20, "only {count:?} programs with wrong and right ownership");
    compare(&own, "mir", &upset);
    compare_code(&own, &upset);

    let packages = changed_packages(&place, &packages);
    let whole = packages.iter().filter(|p| !say(rust, "types", std::slice::from_ref(p)).0.is_empty()).count();
    assert!(whole * 2 > packages.len(), "only {whole} of {} packages can be read", packages.len());
    compare(&own, "types", &packages);
    compare(&own, "mir", &packages);
    compare_code(&own, &packages);

    // The library, where functions may have no bodies
    for file in below("std") {
        let src = fs::read_to_string(&file).unwrap();
        let parsed = aetherc::parser::parse_interface(&src);
        let (tree, errors, _) = say(&own, "tree", &["--interface".into(), file.clone()]);
        assert_eq!((parsed.errors.len(), errors.as_str()), (0, ""), "{}", file.display());
        assert!(parsed.tree.dump(&src, false) == tree, "{}", file.display());

        let module = aetherc::lower::lower(&src, &parsed.tree);
        let imports = module.imports.iter().map(|i| format!("{i:?}\n"));
        let items = module.items.iter().map(|i| format!("{i:?}\n"));
        let wanted: String = imports.chain(items).chain([format!("{} expressions\n", module.expr_count)]).collect();
        assert!(say(&own, "ast", &["--interface".into(), file.clone()]).0 == wanted, "{}", file.display());
    }
    fs::remove_dir_all(place).unwrap();
}
