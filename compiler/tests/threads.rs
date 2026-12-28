//! Builds `threads.c`, which uses the runtime from 16 threads at once, and
//! runs it: once as it is, and once with the tool that looks for races, if
//! the C compiler has it.
#![cfg(target_os = "linux")]

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::process::Command;

const HERE: &str = env!("CARGO_MANIFEST_DIR");

fn compile(cc: &str, more: &[&str], to: &Path) -> bool {
    let mut command = Command::new(cc);
    command.args(aetherc::native::FLAGS).args(more).arg("-o").arg(to).arg(format!("{HERE}/tests/threads.c")).arg("-lm");
    command.output().is_ok_and(|o| o.status.success())
}

fn run(program: &Path) {
    let done = Command::new(program).output().unwrap();
    let errors = String::from_utf8_lossy(&done.stderr);
    assert!(done.status.success() && errors.is_empty(), "{}: {}\n{errors}", program.display(), done.status);
    // Each thread prints 200 lines, and none may be torn.
    let output = String::from_utf8(done.stdout).unwrap();
    let mut lines: HashMap<&str, usize> = HashMap::new();
    for line in output.lines() {
        *lines.entry(line).or_default() += 1;
    }
    assert_eq!(lines.remove("done"), Some(1));
    assert_eq!(lines.len(), 16, "{:?}", lines.keys());
    for (line, count) in lines {
        assert_eq!(count, 200, "{line}");
    }
}

#[test]
fn many_threads() {
    let place = PathBuf::from(env!("CARGO_TARGET_TMPDIR"));
    let mut built = 0;
    for cc in ["clang", "gcc"] {
        let program = place.join(format!("threads-{cc}"));
        if compile(cc, &["-O2"], &program) {
            built += 1;
            run(&program);
        }
        let watched = place.join(format!("threads-{cc}-watched"));
        if compile(cc, &["-O1", "-g", "-fsanitize=thread"], &watched) {
            run(&watched);
        }
    }
    assert!(built > 0, "no C compiler was found");
}
