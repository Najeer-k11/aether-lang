//! Runs whole programs and compares what they print.
//!
//! In `tests/run`, `//> text` is a line of output, `//! text` is part of the
//! message that stops the program, and `//? n` is its exit status.

use std::fs;
use std::sync::Mutex;
use std::sync::atomic::{AtomicUsize, Ordering};

use aetherc::interp::{Options, Output};

/// A new file name for a program that writes files
fn scratch() -> String {
    static COUNT: AtomicUsize = AtomicUsize::new(0);
    let name = format!("{}-{}.txt", std::process::id(), COUNT.fetch_add(1, Ordering::Relaxed));
    std::path::Path::new(env!("CARGO_TARGET_TMPDIR")).join(name).display().to_string()
}

/// Returns what is wrong, if anything.
fn run(name: &str, src: &str) -> Option<String> {
    let mut wanted = String::new();
    let (mut stop, mut status) = (None, 0);
    for line in src.lines() {
        if let Some(text) = line.strip_prefix("//>") {
            wanted += text.strip_prefix(' ').unwrap_or(text);
            wanted.push('\n');
        } else if let Some(text) = line.strip_prefix("//! ") {
            stop = Some(text);
        } else if let Some(n) = line.strip_prefix("//? ") {
            status = n.parse().unwrap();
        }
    }
    let options = Options { output: Output::Captured, steps: None };
    let mut sources = vec![(name.to_string(), src)];
    let more = aetherc::library_for(&sources);
    sources.extend(more.iter().map(|(module, _, code)| (module.to_string(), *code)));
    let (analysis, outcome) = aetherc::run(&sources, vec![name.to_string(), scratch()], options);
    let Some(outcome) = outcome else {
        let at = |start: u32| src[..start as usize].matches('\n').count() + 1;
        let errors: Vec<String> =
            analysis.errors.iter().map(|(_, e)| format!("line {}: {}", at(e.start), e.message)).collect();
        return Some(format!("doesn't compile:\n{}", errors.join("\n")));
    };
    let trap = outcome.trap.as_ref().map(|t| t.message.as_str());
    let stopped_right = match (stop, trap) {
        (None, None) => outcome.status == status,
        (Some(part), Some(message)) => message.contains(part) && !outcome.trap.as_ref().unwrap().internal,
        _ => false,
    };
    if stopped_right && outcome.stdout == wanted {
        return None;
    }
    let mut out = format!("status {}, stopped by {:?}\n", outcome.status, outcome.trap);
    let (got, want): (Vec<&str>, Vec<&str>) = (outcome.stdout.lines().collect(), wanted.lines().collect());
    for i in 0..got.len().max(want.len()) {
        let (g, w) = (got.get(i).copied().unwrap_or("<nothing>"), want.get(i).copied().unwrap_or("<nothing>"));
        if g != w {
            out += &format!("output line {}\n  got    {g}\n  wanted {w}\n", i + 1);
        }
    }
    Some(out + &outcome.stderr)
}

/// Runs the cases of a file at the same time.
fn run_all(file: &str) {
    let text = fs::read_to_string(format!("{}/tests/run/{file}", env!("CARGO_MANIFEST_DIR"))).unwrap();
    let wrong = Mutex::new(Vec::new());
    std::thread::scope(|s| {
        for case in text.split("//// ").skip(1) {
            let wrong = &wrong;
            let (name, src) = case.split_once('\n').unwrap();
            // Other systems give other numbers for the same mistake.
            if name.ends_with("on Linux") && !cfg!(target_os = "linux") {
                continue;
            }
            s.spawn(move || {
                if let Some(problem) = run("test", src) {
                    wrong.lock().unwrap().push(format!("==== {name}\n{problem}"));
                }
            });
        }
    });
    let wrong = wrong.into_inner().unwrap();
    assert!(wrong.is_empty(), "\n{}", wrong.join("\n"));
}

#[test]
fn language() {
    run_all("language.ae");
}

#[test]
fn programs_that_stop() {
    run_all("traps.ae");
}

#[test]
fn tasks() {
    run_all("tasks.ae");
    run_all("jobs.ae");
}

#[test]
fn programs() {
    run_all("programs.ae");
}

#[test]
fn files() {
    run_all("files.ae");
}

#[test]
fn json() {
    run_all("json.ae");
}

#[test]
fn ownership_programs() {
    for name in ["ownership", "ownership2"] {
        let src = fs::read_to_string(format!("{}/tests/programs/{name}.ae", env!("CARGO_MANIFEST_DIR"))).unwrap();
        assert_eq!(run(name, &src), None, "{name}");
    }
}

/// The examples that need no input and no network
#[test]
fn examples() {
    let expected = [
        ("01_hello", "Hello, world!\n"),
        ("02_variables", "Ada: 15, 0.75, 1920x1080, 15, 25, 65536\n"),
        ("03_functions", "5\nababab\n15\n[0.125, 0.375, 0.5]\n"),
        ("04_types", "5\nPoint(x: 4.0, y: 4.0) shape with area 12.57\n"),
        ("05_generics", "9 7.14159\nSome(2) 32\n"),
        ("06_errors", "cannot read app.conf: not found\n"),
        ("07_patterns", "-10\nB\n1, then 2 more\n"),
        ("08_ownership", "archived Final\nFinal: 1 page\nb\ngone\n"),
        ("10_threads", "primes: 9592\nsum of squares: 338350\n"),
        ("12_simd", "4137.375\n0\n"),
        ("15_allocator", "0.5\n1\n"),
    ];
    std::thread::scope(|s| {
        for (name, output) in expected {
            s.spawn(move || {
                let path = format!("{}/../examples/{name}.ae", env!("CARGO_MANIFEST_DIR"));
                let wanted: String = output.lines().map(|l| format!("//> {l}\n")).collect();
                assert_eq!(run(name, &(fs::read_to_string(path).unwrap() + "\n" + &wanted)), None, "{name}");
            });
        }
    });
}
