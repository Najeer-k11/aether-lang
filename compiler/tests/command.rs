//! Checks the output of the compiler that is made for editors.

use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

fn check(args: &[&str], input: &str) -> (Option<i32>, String) {
    let mut command = Command::new(env!("CARGO_BIN_EXE_aetherc"));
    let mut child = command.arg("check").arg("--lines").args(args).stdin(Stdio::piped()).stdout(Stdio::piped()).spawn().unwrap();
    let _ = child.stdin.take().unwrap().write_all(input.as_bytes());
    let done = child.wait_with_output().unwrap();
    (done.status.code(), String::from_utf8(done.stdout).unwrap())
}

/// A package with two modules
fn package(name: &str) -> PathBuf {
    let dir = Path::new(env!("CARGO_TARGET_TMPDIR")).join(format!("{name}-{}", std::process::id()));
    std::fs::create_dir_all(dir.join("src")).unwrap();
    std::fs::write(dir.join("aether.toml"), "name = \"shop\"\n").unwrap();
    std::fs::write(dir.join("src/main.ae"), "import shop.price.price\n\nmain() {\n    print(price(2))\n}\n").unwrap();
    std::fs::write(dir.join("src/price.ae"), "export price(n: i32): i32 = n * 3\n").unwrap();
    dir
}

#[test]
fn errors_as_lines() {
    let dir = package("lines");
    // The compiler names the files as the system does, with `\` on Windows.
    let (root, src) = (dir.to_str().unwrap(), dir.join("src"));
    let (main, price) = (src.join("main.ae"), src.join("price.ae"));
    let (main, price) = (main.to_str().unwrap(), price.to_str().unwrap());
    assert_eq!(check(&[root], ""), (Some(0), String::new()));

    // The text that isn't saved counts. Places are bytes, also after `é`.
    let (status, lines) = check(&[root, "--unsaved", price], "// é\nexport price(n: i32): i32 = \"é\" + m\n");
    assert_eq!(status, Some(1));
    assert!(lines.starts_with("error\t"), "{lines}");
    let unknown = lines.lines().find(|l| l.contains("unknown name `m`")).unwrap_or_else(|| panic!("{lines}"));
    let parts: Vec<&str> = unknown.split('\t').collect();
    assert_eq!(parts[1..6], [price, "2", "36", "2", "37"]);
    assert_eq!(parts.len(), 8);

    // An error in the other file, because of this one
    let (_, lines) = check(&[root, "--unsaved", price], "export cost(n: i32): i32 = n\n");
    assert!(lines.lines().any(|l| l.starts_with(&format!("error\t{main}\t1\t"))), "{lines}");

    // An ownership error says where the other places are.
    let text = "main() {\n    let a = String.new()\n    let b = move a\n    print(a)\n    print(b)\n}\n";
    let (_, lines) = check(&[main, "--unsaved", main], text);
    assert!(lines.lines().any(|l| l.starts_with("note\t")), "{lines}");

    // Half of an `if`, in a program that needs a part of the library
    let (status, lines) = check(&[main, "--unsaved", main], "import std.ui\nmain() { if ui }\n");
    assert_eq!((status, lines.lines().count()), (Some(1), 1), "{lines}");

    assert_eq!(check(&["/no/such/file.ae"], ""), (Some(2), String::new()));
    std::fs::remove_dir_all(dir).unwrap();
}
