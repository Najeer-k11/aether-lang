//! Checks the compiler in `aetherc`, which is written in AETHER: it has to
//! say exactly the same as this one, also about code that is broken.

use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

#[allow(dead_code)]
mod shared;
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
    let done = Command::new(program).arg(command).args(files).output().unwrap();
    let text = |b: Vec<u8>| String::from_utf8(b).unwrap();
    // What `AETHER_SANITIZE` says each time
    let general = |l: &&str| !l.contains("ASan doesn't fully support makecontext");
    (text(done.stdout), text(done.stderr).split_inclusive('\n').filter(general).collect(), done.status.code())
}

/// Finds the first file about which the two don't agree.
fn compare(own: &Path, command: &str, files: &[PathBuf]) {
    let rust = Path::new(env!("CARGO_BIN_EXE_aetherc"));
    for some in files.chunks(200) {
        if say(rust, command, some) == say(own, command, some) {
            continue;
        }
        for file in some {
            let one = std::slice::from_ref(file);
            let (wanted, got) = (say(rust, command, one), say(own, command, one));
            assert!(wanted == got, "{command} {}\n--- wanted\n{wanted:?}\n--- got\n{got:?}", file.display());
        }
        panic!("{command}: they only differ when they get several files");
    }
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
        eprintln!("skipped: there is no clang");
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
