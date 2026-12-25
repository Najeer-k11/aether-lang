//! Checks the terminal in `apps/terminal`: what it makes of control codes,
//! and that all of it still compiles.

use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use aetherc::interp::{Options, Output};

const HERE: &str = env!("CARGO_MANIFEST_DIR");

/// The modules of the app
fn modules() -> Vec<(String, String)> {
    let dir = PathBuf::from(HERE).join("../apps/terminal/src");
    let mut found: Vec<(String, String)> = (fs::read_dir(dir).unwrap())
        .map(|e| e.unwrap().path())
        .map(|p| (format!("terminal.{}", p.file_stem().unwrap().to_string_lossy()), fs::read_to_string(&p).unwrap()))
        .collect();
    found.sort();
    found
}

/// The C code of the app
fn app() -> aetherc::native::Compiled {
    let modules = modules();
    let mut sources: Vec<(String, &str)> = modules.iter().map(|(name, src)| (name.clone(), src.as_str())).collect();
    let more = aetherc::library_for(&sources);
    sources.extend(more.iter().map(|(module, _, code)| (module.to_string(), *code)));
    let files: Vec<String> = sources.iter().map(|(module, _)| module.clone()).collect();
    let (analysis, code) = aetherc::native(&sources, &files);
    let messages: Vec<String> = analysis.errors.iter().map(|(i, e)| format!("{}: {}", files[*i], e.message)).collect();
    code.unwrap_or_else(|| panic!("{}", messages.join("\n")))
}

#[test]
fn app_compiles() {
    app();
}

/// Builds the app, if there are a C compiler and all libraries.
fn built() -> Option<PathBuf> {
    // Windows of the desktop only work on Linux so far.
    if !cfg!(target_os = "linux") {
        return None;
    }
    let code = app();
    let to = Path::new(env!("CARGO_TARGET_TMPDIR")).join(format!("terminal-{}", std::process::id()));
    let mut command = Command::new("clang");
    command.args(aetherc::native::FLAGS).arg("-O1");
    if std::env::var_os("AETHER_SANITIZE").is_some() {
        command.args(["-g", "-fsanitize=address,undefined", "-fno-sanitize=alignment,function", "-fno-sanitize-recover=undefined"]);
    }
    command.arg("-o").arg(&to).args(["-x", "c", "-", "-lm"]).args(code.links());
    let mut child = command.stdin(Stdio::piped()).stderr(Stdio::piped()).spawn().ok()?;
    child.stdin.take().unwrap().write_all(code.code.as_bytes()).unwrap();
    let done = child.wait_with_output().unwrap();
    let errors = String::from_utf8_lossy(&done.stderr);
    if !done.status.success() {
        assert!(errors.contains("unable to find library") || errors.contains("cannot find -l"), "{errors}");
        eprintln!("skipped: {errors}");
        return None;
    }
    Some(to)
}

/// Decodes a file as the terminal does it, in a process of its own.
/// Returns the pixels, and what it says when it stops.
fn decode(program: &Path, file: &[u8], order: [usize; 10]) -> (bool, Vec<u8>, String) {
    let place = program.with_extension("picture");
    let result = program.with_extension("pixels");
    fs::write(&place, file).unwrap();
    let done = Command::new(program)
        .arg("--picture")
        .args(order.map(|n| n.to_string()))
        .stdin(fs::File::open(&place).unwrap())
        .stdout(fs::File::options().read(true).write(true).create(true).truncate(true).open(&result).unwrap())
        .output()
        .unwrap();
    (done.status.success(), fs::read(&result).unwrap(), String::from_utf8_lossy(&done.stderr).into_owned())
}

/// Files in `tests/pictures`, with the numbers of their kinds. All have red,
/// green, blue and yellow quarters.
const PICTURES: [(&str, usize); 12] = [
    ("colors.png", 1),
    ("alpha.png", 1),
    ("palette.png", 1),
    ("woven.png", 1),
    ("deep.png", 1),
    ("photo.jpg", 2),
    ("progressive.jpg", 2),
    ("turned.jpg", 2),
    ("colors.webp", 3),
    ("palette.gif", 4),
    ("woven.gif", 4),
    ("colors.six", 5),
];

#[test]
fn pictures() {
    let Some(program) = built() else { return };
    let colors = [[200, 40, 40, 255], [40, 160, 40, 255], [40, 40, 200, 255], [220, 200, 40, 255]];
    let mut seed = 1u32;
    let mut random = |below: usize| {
        seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
        (seed >> 8) as usize % below
    };
    for (name, kind) in PICTURES {
        let file = fs::read(format!("{HERE}/tests/pictures/{name}")).unwrap();
        let turned = if name == "turned.jpg" { 6 } else { 1 };
        let (wide, high) = if turned == 6 { (48, 64) } else { (64, 48) };
        for (across, down) in [(2, 2), (8, 6), (64, 48), (90, 70)] {
            let (good, pixels, said) = decode(&program, &file, [kind, wide, high, turned, 0, 0, wide, high, across, down]);
            assert!(good, "{name}: {said}");
            assert_eq!(pixels.len(), across * down * 4, "{name}");
            // The middle of each quarter
            for (i, color) in colors.iter().enumerate() {
                let (x, y) = ((i % 2 * 2 + 1) * across / 4, (i / 2 * 2 + 1) * down / 4);
                let got = &pixels[(y * across + x) * 4..][..4];
                let near = got.iter().zip(color).all(|(a, b)| a.abs_diff(*b) < 12);
                assert!(near, "{name} at {across}x{down}, {x} {y}: {got:?}, not {color:?}");
            }
        }
        // Damaged files, and orders that don't fit them. Any end is fine but
        // one because of a memory error.
        for _ in 0..if std::env::var_os("AETHER_FUZZ").is_some() { 2000 } else { 40 } {
            let mut bad = file.clone();
            for _ in 0..1 + random(4) {
                let at = random(bad.len());
                bad[at] = random(256) as u8;
            }
            if random(3) == 0 {
                bad.truncate(1 + random(file.len()));
            }
            let size = if random(2) == 0 { [wide, high] } else { [1 + random(100), 1 + random(100)] };
            let (x, y) = (random(size[0]), random(size[1]));
            let (w, h) = (1 + random(size[0] - x), 1 + random(size[1] - y));
            let order = [if random(6) == 0 { 1 + random(9) } else { kind }, size[0], size[1], 1 + random(8), x, y, w, h, 1 + random(80), 1 + random(80)];
            let (_, _, said) = decode(&program, &bad, order);
            assert!(!said.contains("Sanitizer") && !said.contains("runtime error"), "{name} {order:?}\n{said}");
        }
    }
    for more in ["", "picture", "pixels"] {
        let _ = fs::remove_file(program.with_extension(more));
    }
}

#[test]
fn control_codes() {
    let mut sources = modules();
    // Those that don't need a window
    let used = ["art", "decode", "files", "grid", "letters", "pictures", "screen", "search"];
    sources.retain(|(name, _)| used.contains(&&name["terminal.".len()..]));
    sources.push(("terminal.main".into(), fs::read_to_string(format!("{HERE}/tests/programs/terminal.ae")).unwrap()));
    let mut sources: Vec<(String, &str)> = sources.iter().map(|(name, src)| (name.clone(), src.as_str())).collect();
    let more = aetherc::library_for(&sources);
    sources.extend(more.iter().map(|(module, _, code)| (module.to_string(), *code)));
    let options = Options { output: Output::Captured, steps: None };
    let (analysis, outcome) = aetherc::run(&sources, vec!["terminal".into()], options);
    let messages: Vec<&str> = analysis.errors.iter().map(|(_, e)| e.message.as_str()).collect();
    let outcome = outcome.unwrap_or_else(|| panic!("{}", messages.join("\n")));
    assert!(outcome.trap.is_none(), "{:?}", outcome.trap);
    if std::env::var_os("AETHER_BLESS").is_some() {
        fs::write(format!("{HERE}/tests/programs/terminal.txt"), &outcome.stdout).unwrap();
    }
    let wanted = fs::read_to_string(format!("{HERE}/tests/programs/terminal.txt")).unwrap();
    assert_eq!(outcome.stdout, wanted);
}
