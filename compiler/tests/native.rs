//! Compiles programs to native code and checks that they do the same as in
//! the interpreter: what they print, how they end, and why they stop.
//!
//! With `AETHER_SANITIZE=1` the C compiler also looks for memory errors.

use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::Mutex;
use std::sync::atomic::{AtomicUsize, Ordering};

use aetherc::interp::{Options, Output};

mod shared;
use shared::{Rng, change, number, tokens};

const HERE: &str = env!("CARGO_MANIFEST_DIR");

/// The first C compiler that works
fn compiler() -> Option<&'static str> {
    let works = |c: &&str| Command::new(c).arg("--version").output().is_ok_and(|o| o.status.success());
    ["clang", "gcc"].into_iter().find(works)
}

fn compile(cc: &str, native: &aetherc::native::Compiled, to: &Path) -> Result<(), String> {
    let mut command = Command::new(cc);
    command.args(aetherc::native::FLAGS).arg("-O1");
    if std::env::var_os("AETHER_SANITIZE").is_some() {
        // Allocations are aligned to 16 bytes, but fields of `Own` may not be.
        command.args(["-g", "-fsanitize=address,undefined", "-fno-sanitize=alignment", "-fno-sanitize-recover=undefined"]);
        if cc == "clang" {
            command.arg("-fno-sanitize=function");
        }
    }
    command.arg("-o").arg(to).args(["-x", "c", "-", "-lm"]).args(native.links());
    let mut child = command.stdin(Stdio::piped()).stderr(Stdio::piped()).spawn().map_err(|e| e.to_string())?;
    child.stdin.take().unwrap().write_all(native.code.as_bytes()).map_err(|e| e.to_string())?;
    let done = child.wait_with_output().map_err(|e| e.to_string())?;
    if done.status.success() { Ok(()) } else { Err(String::from_utf8_lossy(&done.stderr).into_owned()) }
}

fn native_code(src: &str) -> Result<aetherc::native::Compiled, String> {
    let mut sources = vec![("test".to_string(), src)];
    let more = aetherc::library_for(&sources);
    sources.extend(more.iter().map(|(module, _, code)| (module.to_string(), *code)));
    let files: Vec<String> = sources.iter().map(|(module, _)| module.clone()).collect();
    let (analysis, code) = aetherc::native(&sources, &files);
    let messages: Vec<&str> = analysis.errors.iter().map(|(_, e)| e.message.as_str()).collect();
    code.ok_or(format!("no native code: {}", messages.join("\n")))
}

/// How the interpreter stops a program that takes too long, or that does
/// something which only it can't do
const UNFINISHED: [&str; 5] = ["no function `main`", "steps", "waiting this long", "in the interpreter yet", "memory"];

/// How many programs ran both ways
static RAN: AtomicUsize = AtomicUsize::new(0);

/// Returns what is different, if anything.
fn compare(cc: &str, src: &str, dir: &Path, steps: Option<u64>) -> Option<String> {
    fs::create_dir_all(dir).unwrap();
    let file = dir.join("file.txt").display().to_string();
    let options = Options { output: Output::Captured, steps };
    let (_, outcome) = aetherc::run(&[("test".into(), src)], vec!["test".into(), file.clone()], options);
    let Some(wanted) = outcome else { return steps.is_none().then(|| "doesn't compile".into()) };
    if steps.is_some() && wanted.trap.as_ref().is_some_and(|t| t.internal || UNFINISHED.iter().any(|m| t.message.contains(m))) {
        return None;
    }
    let code = match native_code(src) {
        Ok(code) => code,
        Err(problem) => return Some(problem),
    };
    let program = dir.join("program");
    if let Err(e) = compile(cc, &code, &program) {
        return Some(format!("the C compiler says:\n{e}"));
    }
    let _ = fs::remove_file(&file);
    // A program that goes on forever is a difference, too.
    let endless = wanted.trap.as_ref().is_some_and(|t| t.message.contains("the stack is full"));
    let got = limited(if endless { 3 } else { 20 }, &program, &file, dir);
    RAN.fetch_add(1, Ordering::Relaxed);
    let (stdout, stderr) = (String::from_utf8_lossy(&got.stdout), String::from_utf8_lossy(&got.stderr));
    // The C compiler may turn endless recursion into an endless loop.
    if endless && got.status.code() == Some(124) {
        return None;
    }
    if got.status.code() != Some(wanted.status) {
        return Some(format!("status {:?} instead of {}\n{stderr}", got.status.code(), wanted.status));
    }
    // Tasks that wake up at the same time may do so in any order.
    let lines = |s: &str| {
        let mut lines: Vec<String> = s.lines().map(String::from).collect();
        lines.sort();
        lines
    };
    // If one of them stops the program, others may have done more or less.
    let part_of = |some: &[String], all: &[String]| {
        let mut all = all.iter();
        some.iter().all(|line| all.any(|l| l == line))
    };
    let (x, y) = (lines(&stdout), lines(&wanted.stdout));
    let any_order = steps.is_some()
        && src.contains("sleep")
        && (x == y || wanted.trap.is_some() && (part_of(&x, &y) || part_of(&y, &x)));
    // The stack isn't full at the same depth, so one of them prints more.
    let same_start = endless && (stdout.starts_with(&wanted.stdout) || wanted.stdout.starts_with(&*stdout));
    if stdout != wanted.stdout && !any_order && !same_start {
        let line = stdout.lines().zip(wanted.stdout.lines()).position(|(a, b)| a != b);
        let line = line.unwrap_or(stdout.lines().count().min(wanted.stdout.lines().count()));
        let show = |s: &str| s.lines().nth(line).unwrap_or("<nothing>").to_string();
        return Some(format!("output line {}\n  got    {}\n  wanted {}\n{stderr}", line + 1, show(&stdout), show(&wanted.stdout)));
    }
    match &wanted.trap {
        Some(t) if !stderr.contains(&format!("stopped: {}\n", t.message)) => Some(format!("stops with\n{stderr}instead of {}", t.message)),
        None if !stderr.contains(&wanted.stderr) => Some(format!("prints this as an error:\n{stderr}")),
        _ => None,
    }
}

/// What a program does if it is stopped after some seconds. Its status is 124
/// then.
#[cfg(unix)]
fn limited(seconds: u64, program: &Path, file: &str, dir: &Path) -> std::process::Output {
    Command::new("timeout")
        .arg(seconds.to_string())
        .arg(program)
        .arg(file)
        .current_dir(dir)
        .env("ASAN_OPTIONS", "detect_leaks=0:detect_stack_use_after_return=0")
        .stdin(Stdio::null())
        .output()
        .unwrap()
}

/// Windows has no `timeout` that does this.
#[cfg(windows)]
fn limited(seconds: u64, program: &Path, file: &str, dir: &Path) -> std::process::Output {
    use std::io::Read;
    use std::os::windows::process::ExitStatusExt;
    use std::time::{Duration, Instant};
    let mut command = Command::new(program);
    command.arg(file).current_dir(dir).stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::piped());
    let mut child = command.spawn().unwrap();
    let all = |mut from: Box<dyn Read + Send>| {
        std::thread::spawn(move || {
            let mut bytes = Vec::new();
            let _ = from.read_to_end(&mut bytes);
            bytes
        })
    };
    let (stdout, stderr) = (all(Box::new(child.stdout.take().unwrap())), all(Box::new(child.stderr.take().unwrap())));
    let end = Instant::now() + Duration::from_secs(seconds);
    let status = loop {
        match child.try_wait().unwrap() {
            Some(status) => break status,
            None if Instant::now() < end => std::thread::sleep(Duration::from_millis(2)),
            None => {
                let _ = child.kill();
                let _ = child.wait();
                break std::process::ExitStatus::from_raw(124);
            }
        }
    };
    std::process::Output { status, stdout: stdout.join().unwrap(), stderr: stderr.join().unwrap() }
}

/// Compares many programs, as many at a time as there are processors.
fn compare_all(group: &str, programs: Vec<(String, String)>) {
    let Some(cc) = compiler() else {
        eprintln!("skipped: there is no C compiler");
        return;
    };
    let base: PathBuf = Path::new(env!("CARGO_TARGET_TMPDIR")).join(format!("native-{group}-{}", std::process::id()));
    let (next, wrong) = (AtomicUsize::new(0), Mutex::new(Vec::new()));
    let threads = std::thread::available_parallelism().map_or(2, |n| n.get().div_ceil(2));
    std::thread::scope(|s| {
        for _ in 0..threads {
            s.spawn(|| {
                while let Some((name, src)) = programs.get(next.fetch_add(1, Ordering::Relaxed)) {
                    let dir = base.join(name.replace(|c: char| !c.is_ascii_alphanumeric(), "_"));
                    if let Some(problem) = compare(cc, src, &dir, None) {
                        wrong.lock().unwrap().push(format!("==== {name}\n{problem}"));
                    }
                }
            });
        }
    });
    let _ = fs::remove_dir_all(&base);
    let wrong = wrong.into_inner().unwrap();
    assert!(wrong.is_empty(), "\n{}", wrong.join("\n"));
}

fn cases(file: &str) -> Vec<(String, String)> {
    let text = fs::read_to_string(format!("{HERE}/tests/run/{file}.ae")).unwrap();
    let cases = text.split("//// ").skip(1).map(|c| c.split_once('\n').unwrap());
    // Other systems give other numbers for the same mistake.
    let here = |(name, _): &(&str, &str)| !name.ends_with("on Linux") || cfg!(target_os = "linux");
    cases.filter(here).map(|(name, src)| (name.to_string(), src.to_string())).collect()
}

#[test]
fn language() {
    compare_all("language", cases("language"));
}

#[test]
fn programs_that_stop() {
    compare_all("traps", cases("traps"));
}

#[test]
fn tasks_and_files() {
    compare_all("tasks", [cases("tasks"), cases("files")].concat());
}

#[test]
fn jobs() {
    compare_all("jobs", cases("jobs"));
}

/// The pictures of a window belong to its thread.
#[test]
fn a_job_cannot_have_an_image() {
    let src = "import std.{thread, ui}\nmain() {\n    let i = ui.Image.new(1, 1, [0u8; 4])\n    let j = thread.run { i.width }\n    j.join()\n}\n";
    let problem = native_code(src).err().unwrap();
    assert!(problem.contains("`i` contains a `Image`, which can't go to another thread"), "{problem}");
}

/// Runs a program with a window that nobody sees. `None`: there can't be one.
fn in_a_window(name: &str) -> Option<(String, String)> {
    let cc = compiler()?;
    let src = fs::read_to_string(format!("{HERE}/tests/programs/{name}.ae")).unwrap();
    let to = Path::new(env!("CARGO_TARGET_TMPDIR")).join(format!("{name}-{}", std::process::id()));
    if compile(cc, &native_code(&src).unwrap(), &to).is_err() {
        eprintln!("skipped: the libraries for windows aren't installed");
        return None;
    }
    let got = Command::new("timeout").arg("20").arg(&to).env("SDL_VIDEODRIVER", "offscreen").output().unwrap();
    let _ = fs::remove_file(&to);
    let (out, err) = (String::from_utf8_lossy(&got.stdout).into_owned(), String::from_utf8_lossy(&got.stderr).into_owned());
    if out.starts_with("no graphics") {
        eprintln!("skipped: {out}");
        return None;
    }
    Some((out, err))
}

/// A job that is done wakes a window that rests, and can't draw itself.
#[test]
fn a_window_sees_finished_jobs() {
    let Some((out, err)) = in_a_window("window_jobs") else { return };
    assert_eq!(out, "result 7, few frames: true\n", "{err}");
    assert!(err.contains("stopped: there is no window on this thread"), "{err}");
}

/// So does something that comes through a channel, while the job goes on.
#[test]
fn a_window_sees_what_comes_through_a_channel() {
    let Some((out, err)) = in_a_window("window_channel") else { return };
    assert_eq!(out, "sum 258, few frames: true\n", "{err}");
}

/// Where there is only one thread, as on Windows for now, jobs are tasks. They
/// have to print the same.
#[test]
#[cfg(target_os = "linux")]
fn jobs_on_one_thread() {
    let Some(cc) = compiler() else { return };
    let limited_run = |cc: &str, code: &aetherc::native::Compiled, to: &Path| {
        compile(cc, code, to).unwrap();
        let got = limited(10, to, "", Path::new("."));
        (String::from_utf8_lossy(&got.stdout).into_owned(), got.status.code())
    };
    let to = Path::new(env!("CARGO_TARGET_TMPDIR")).join(format!("one-thread-{}", std::process::id()));
    for (name, src) in cases("jobs") {
        if name.ends_with("on Linux") {
            continue;
        }
        let mut code = native_code(&src).unwrap();
        let usual = limited_run(cc, &code, &to);
        code.code.insert_str(0, "#define AE_ONE_THREAD\n");
        assert_eq!(limited_run(cc, &code, &to), usual, "{name}");
    }
    let _ = fs::remove_file(&to);
}

/// Changes programs with jobs at random. Those that are still accepted must
/// have no races, and the tool that looks for them has to say so. They may
/// stop, or print something else. `JOB_ROUNDS` sets how many each worker tries.
#[test]
#[cfg(target_os = "linux")]
fn changed_jobs_have_no_races() {
    let sources: Vec<_> = cases("jobs").into_iter().map(|(_, src)| tokens(&src)).collect();
    let (rounds, seed) = (number("JOB_ROUNDS", 25), number("FUZZ_SEED", 0));
    let base = Path::new(env!("CARGO_TARGET_TMPDIR")).join(format!("changed-jobs-{}", std::process::id()));
    fs::create_dir_all(&base).unwrap();
    let watched = |src: &str, to: &Path| {
        let Ok(code) = native_code(src) else { return false };
        let mut command = Command::new("gcc");
        command.args(aetherc::native::FLAGS).args(["-O1", "-g", "-fsanitize=thread", "-o"]).arg(to).args(["-x", "c", "-", "-lm"]);
        let Ok(mut child) = command.stdin(Stdio::piped()).stderr(Stdio::null()).spawn() else { return false };
        child.stdin.take().unwrap().write_all(code.code.as_bytes()).unwrap();
        child.wait().unwrap().success()
    };
    if !watched("main() { }", &base.join("empty")) {
        return eprintln!("skipped: gcc with ThreadSanitizer isn't installed");
    }
    let (wrong, ran) = (Mutex::new(Vec::new()), AtomicUsize::new(0));
    std::thread::scope(|s| {
        for worker in 0..8u64 {
            let (sources, base, wrong, ran, watched) = (&sources, &base, &wrong, &ran, &watched);
            s.spawn(move || {
                let mut rng = Rng(0x9E37_79B9_7F4A_7C15 ^ (seed * 8 + worker + 1));
                let program = base.join(worker.to_string());
                for round in 0..rounds {
                    let mut t = sources[rng.below(sources.len())].clone();
                    for _ in 0..rng.below(3) {
                        change(&mut t, &mut rng);
                    }
                    let src: String = t.into_iter().map(|t| t.1).collect();
                    if !watched(&src, &program) {
                        continue;
                    }
                    let got = limited(5, &program, "", base);
                    ran.fetch_add(1, Ordering::Relaxed);
                    let errors = String::from_utf8_lossy(&got.stderr).into_owned();
                    // 0: done, 101: stopped by a mistake, 124: takes too long
                    if errors.contains("ThreadSanitizer") || !matches!(got.status.code(), Some(0 | 101 | 124)) {
                        wrong.lock().unwrap().push(format!("==== {seed}_{worker}_{round} {}\n{src}\n{errors}", got.status));
                    }
                }
            });
        }
    });
    let _ = fs::remove_dir_all(&base);
    let wrong = wrong.into_inner().unwrap();
    assert!(wrong.is_empty(), "{} programs are wrong\n{}", wrong.len(), wrong.join("\n"));
    let ran = ran.into_inner();
    println!("{ran} of {} changed programs ran", rounds * 8);
    assert!(ran as u64 >= rounds, "too few programs were accepted: {ran}");
}

#[test]
fn programs() {
    compare_all("programs", cases("programs"));
}

#[test]
fn examples() {
    let names = ["01_hello", "02_variables", "03_functions", "04_types", "05_generics", "06_errors", "07_patterns", "08_ownership"];
    let more = ["09_files", "10_threads", "12_simd", "15_allocator"];
    let read = |n: &str| (n.to_string(), fs::read_to_string(format!("{HERE}/../examples/{n}.ae")).unwrap());
    compare_all("examples", names.iter().chain(&more).map(|n| read(n)).collect());
}

/// The same program gives the same code each time.
#[test]
fn repeatable() {
    let src = fs::read_to_string(format!("{HERE}/tests/programs/accepted.ae")).unwrap();
    let code = native_code(&src).unwrap().code;
    for _ in 0..3 {
        assert!(native_code(&src).unwrap().code == code);
    }
}

/// The interpreter can't call C, so the output is written here.
#[test]
fn c_functions() {
    let Some(cc) = compiler() else { return };
    // It calls what only the C library of Unix has, such as `setenv`.
    if !cfg!(unix) {
        return eprintln!("skipped: this needs the C library of Unix");
    }
    let src = fs::read_to_string(format!("{HERE}/tests/programs/c_functions.ae")).unwrap();
    let to = Path::new(env!("CARGO_TARGET_TMPDIR")).join(format!("c-functions-{}", std::process::id()));
    compile(cc, &native_code(&src).unwrap(), &to).unwrap();
    let got = Command::new(&to).output().unwrap();
    let _ = fs::remove_file(&to);
    let wanted = "5 6 0 1.5\nQuotient(quot: 3, rem: 2)\n0.625 6\n[7, 7, 7, 1, 1]\n0\n800\nfalse 0\n66\n0 -1\n2 9\nSome(\"it works\") None\n";
    assert_eq!(String::from_utf8_lossy(&got.stdout), wanted);
    let message = String::from_utf8_lossy(&got.stderr).into_owned();
    assert!(message.contains("stopped: text for a C function can't contain a zero byte"), "{message}");
    assert_eq!(got.status.code(), Some(101));
}

/// SDL may not be installed, so this only makes the C code.
#[test]
fn window_example() {
    let src = fs::read_to_string(format!("{HERE}/../examples/16_window.ae")).unwrap();
    assert_eq!(native_code(&src).unwrap().libraries, ["SDL3"]);
}

/// Draws on the graphics card, if there are SDL and a card.
#[test]
fn ui() {
    let Some(cc) = compiler() else { return };
    let src = fs::read_to_string(format!("{HERE}/tests/programs/ui.ae")).unwrap();
    let code = native_code(&src).unwrap();
    let to = Path::new(env!("CARGO_TARGET_TMPDIR")).join(format!("ui-{}", std::process::id()));
    if let Err(e) = compile(cc, &code, &to) {
        let needed = ["SDL3", "freetype", "harfbuzz", "fontconfig", "fribidi"];
        assert!(needed.iter().any(|lib| e.contains(lib)), "{e}");
        return eprintln!("skipped: {} aren't all installed", needed.join(", "));
    }
    let got = Command::new(&to).env("SDL_VIDEODRIVER", "offscreen").output().unwrap();
    let _ = fs::remove_file(&to);
    let (out, err) = (String::from_utf8_lossy(&got.stdout), String::from_utf8_lossy(&got.stderr));
    if out.starts_with("no graphics") {
        return eprintln!("skipped: {out}");
    }
    let wanted = "size 200 160 128000\nfill true true true true\non top true true\ncircle true true true\noutline true true\n\
        line true true\npressed 1 1 true true\nmany true true true\n\
        Color(r: 1.0, g: 0.5019608, b: 0.0, a: 1.0) 0.75 false\n\
        text true true true\nsame width true true true true\nwraps true true true true\n\
        drawn true false false false\nmiddle true false false\nagain true false\n\
        hovered true false\noutside false\ncovered false\nclip true true true true true\n\
        inner true true true true true true\nline true true true true\ncircle true true true\n\
        letters false true false\nafter true true\n\
        image true true true true true\npart true true false\n\
        wheel 100 true true true 4400 0\nat the start 0 50\nelsewhere 0\nflick true true true true\n\
        bounce true 4400\npulled true 0\nshorter 400\nfingers true\nfingers true\nfingers true\n\
        fixed: 10 20 50 20\nfills: 70 10 280 40\nas high as the row: 360 10 30 40\nat the end: 330 55 60 10\n\
        middle: 150 70 100 10\nroom around: 20 92 1 1\nthe rest: 10 105 380 85\nshared: 10 195 380 85\n\
        still fits: 310 285 60 5\nwhat is left: 370 285 20 5\npainted true true true true 3\nwraps true true\n\
        clicks 1 0 0 1\nmoved 2\n\
        list: 0 12 of 100000 true 0\n\
        from the end: 99988 99999 of 100000 true 0\n\
        few rows: 0 16777215 of 3 true 0\n\
        no rows: 16777215 16777215 of 0 true 0\n\
        follows: 100188 100199 of 100200 true 0\n\
        stays: 0 12 of 100200 true 0\n\
        narrower: 99988 99999 of 100000 true 0\n\
        wheel down: 44 55 of 100000 true 0\n\
        to the end: 18 29 of 30 true 0\n\
        wheel up: 99944 99957 of 100000 true 0\n\
        doesn't follow now: 99956 99968 of 100200 true 0\n\
        beside it: 0 12 of 100000 true 0\n\
        End: 99988 99999 of 100000 true 0\n\
        PageDown: 11 23 of 100000 true 0\n\
        Home: 0 12 of 100000 true 0\n\
        moved at once: 99902 99914 of 100000 true 0\n\
        a button inside: 0 12 of 100000 true 1\n\
        typing: \"hey|\" 0\n\
        starts at the end: \"abc|\" 0\n\
        left: \"ab|c\" 0\n\
        backspace: \"a|c\" 0\n\
        delete: \"|bc\" 0\n\
        ends: \"xabc|\" 0\n\
        words: \"one two, |three_4 five\" 0\n\
        words 2: \"one two|, three\" 0\n\
        erase a word: \"one two |\" 0\n\
        replace selected: \"one 2|\" 0\n\
        select all: \"x|\" 0\n\
        selection ends left: \"abcd|ef\" 0\n\
        undo: \"ab|\" 0\n\
        undo twice: \"|\" 0\n\
        redo: \"a d|\" 0\n\
        cut and paste: \"two|one \" 0\n\
        copy: \"abab|\" 0\n\
        enter: \"ab|\" 2\n\
        lines: \"x|ab\\ncd\" 0\n\
        up and down: \"abcdef|\\nx\\nabcdef\" 0\n\
        down: \"abcdef\\nx|\\nabcdef\" 0\n\
        emoji: \"a👨\\u{200d}👩\\u{200d}👧\\u{200d}👦|🇮🇳b\" 0\n\
        emoji 2: \"a|b\" 0\n\
        telugu: \"నమ|స\\u{c4d}క\\u{c3e}రం\" 0\n\
        telugu erase: \"నమస\\u{c4d}|\" 0\n\
        hindi: \"नमस\\u{94d}|त\\u{947}\" 0\n\
        accent: \"caf|e\\u{301}\" 0\n\
        arabic: \"مرحبا|\" 0\n\
        ligature: \"of|fice\" 0\n\
        click start: \"|hello world\" 0\n\
        click after: \"hello world|\" 0\n\
        double click: \"X| world\" 0\n\
        triple click: \"X|\" 0\n\
        drag: \"X|\" 0\n\
        shift click: \"X|\" 0\n\
        line break pasted: \"a b c|\" 0\n\
        composing: \"aక|b\" 0\n\
        fields 3 5 24\n\
        rests true\ngrid true true 0 true 0\n";
    assert_eq!(out, wanted, "{err}");
}

/// These need a network, so they are only compiled.
#[test]
fn network_examples_compile() {
    let Some(cc) = compiler() else { return };
    for name in ["11_async_net", "14_http_server"] {
        let src = fs::read_to_string(format!("{HERE}/../examples/{name}.ae")).unwrap();
        let to = Path::new(env!("CARGO_TARGET_TMPDIR")).join(format!("{name}-{}", std::process::id()));
        compile(cc, &native_code(&src).unwrap(), &to).unwrap();
        let _ = fs::remove_file(to);
    }
}

/// Changes programs at random. Those that are still accepted have to do the
/// same in both. `NATIVE_ROUNDS` sets how many are tried by each worker.
#[test]
fn changed_programs() {
    let Some(cc) = compiler() else { return };
    let sources: Vec<_> = [cases("language"), cases("tasks"), cases("programs"), cases("traps")]
        .concat()
        .into_iter()
        // These use files or the time, or need too long.
        .filter(|(_, src)| !["std.fs", "std.{env, fs", "Instant", "std.{fs"].iter().any(|w| src.contains(w)))
        .map(|(_, src)| tokens(&src))
        .collect();
    let (rounds, seed) = (number("NATIVE_ROUNDS", 25), number("FUZZ_SEED", 0));
    let base = Path::new(env!("CARGO_TARGET_TMPDIR")).join(format!("native-changed-{}", std::process::id()));
    let wrong = Mutex::new(Vec::new());
    let before = RAN.load(Ordering::Relaxed);
    std::thread::scope(|s| {
        for worker in 0..8u64 {
            let (sources, base, wrong) = (&sources, &base, &wrong);
            s.spawn(move || {
                let mut rng = Rng(0xD1B5_4A32_D192_ED03 ^ (seed * 8 + worker + 1));
                for round in 0..rounds {
                    let mut t = sources[rng.below(sources.len())].clone();
                    for _ in 0..1 + rng.below(2) {
                        change(&mut t, &mut rng);
                    }
                    let src: String = t.into_iter().map(|t| t.1).collect();
                    if let Some(problem) = compare(cc, &src, &base.join(worker.to_string()), Some(200_000)) {
                        if let Ok(dir) = std::env::var("NATIVE_SAVE") {
                            fs::write(format!("{dir}/{seed}_{worker}_{round}.ae"), &src).unwrap();
                        }
                        wrong.lock().unwrap().push(format!("==== {seed}_{worker}_{round}\n{problem}"));
                    }
                }
            });
        }
    });
    let _ = fs::remove_dir_all(&base);
    let wrong = wrong.into_inner().unwrap();
    assert!(wrong.is_empty(), "{} programs differ\n{}", wrong.len(), wrong.join("\n"));
    let ran = RAN.load(Ordering::Relaxed) - before;
    println!("{ran} of {} changed programs ran", rounds * 8);
    assert!(ran as u64 >= rounds, "too few programs were accepted: {ran}");
}
