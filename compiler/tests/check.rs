//! Name resolution and type checking of whole programs.

use std::fs;

use aetherc::{Analysis, analyze};

fn read(path: &str) -> String {
    fs::read_to_string(format!("{}/{path}", env!("CARGO_MANIFEST_DIR"))).unwrap()
}

fn line(src: &str, offset: u32) -> usize {
    src[..offset as usize].matches('\n').count() + 1
}

fn messages(src: &str, a: &Analysis) -> Vec<String> {
    a.errors
        .iter()
        .map(|(_, e)| {
            let help = e.help.as_ref().map(|h| format!(" [{h}]")).unwrap_or_default();
            format!("// error {}: {}{help}", line(src, e.start), e.message)
        })
        .collect()
}

fn accept(name: &str, src: &str) -> Analysis {
    let mut sources = vec![(name.to_string(), src)];
    let more = aetherc::library_for(&sources);
    sources.extend(more.iter().map(|(module, _, code)| (module.to_string(), *code)));
    let a = analyze(&sources);
    assert!(a.errors.is_empty(), "{name}:\n{}", messages(src, &a).join("\n"));
    a
}

#[test]
fn examples_are_accepted() {
    let mut count = 0;
    for entry in fs::read_dir(concat!(env!("CARGO_MANIFEST_DIR"), "/../examples")).unwrap() {
        let path = entry.unwrap().path();
        if path.extension().is_some_and(|e| e == "ae") {
            accept(path.file_stem().unwrap().to_str().unwrap(), &fs::read_to_string(&path).unwrap());
            count += 1;
        }
    }
    assert!(count >= 15);
}

#[test]
fn valid_programs_are_accepted() {
    accept("accepted", &read("tests/programs/accepted.ae"));
    accept("tasks", &read("tests/programs/tasks.ae"));
    accept("abilities", &read("tests/programs/abilities.ae"));
    accept("ownership", &read("tests/programs/ownership.ae"));
    accept("ownership2", &read("tests/programs/ownership2.ae"));
}

/// All ways to import something of a library module that is written in AETHER
#[test]
fn library_imports() {
    for import in ["std.ui.Image", "std.{ui.Image}", "std.ui.{Image}"] {
        accept(import, &format!("import {import}\nwide(i: Image): i32 = i32(i.width)\nmain() {{}}\n"));
    }
    for import in ["std.ser.json.Value", "std.ser.{json.Value}", "std.{ser.json.Value}", "std.ser.json.{Value}"] {
        accept(import, &format!("import {import}\nlong(v: Value): usize = v.count()\nmain() {{}}\n"));
    }
    for import in ["std.ser.json", "std.ser.{json}", "std.{ser.json}"] {
        accept(import, &format!("import {import}\nlong(v: json.Value): usize = v.count()\nmain() {{}}\n"));
    }
}

#[test]
fn invalid_programs_are_rejected() {
    reject_all("tests/programs/rejected.ae");
}

#[test]
fn ownership_mistakes_are_rejected() {
    reject_all("tests/programs/ownership_rejected.ae");
}

/// Every case must be rejected with exactly the messages listed after it,
/// and every line marked with `✗` must be among them.
fn reject_all(path: &str) {
    let text = read(path);
    let mut parts = text.split("//// ");
    let mut updated = parts.next().unwrap().to_string();
    let mut wrong = Vec::new();
    for case in parts {
        let (name, body) = case.split_once('\n').unwrap();
        let src: String = body.lines().filter(|l| !l.starts_with("// error ")).map(|l| format!("{l}\n")).collect();
        let src = src.trim_end().to_string() + "\n";
        let expected: Vec<&str> = body.lines().filter(|l| l.starts_with("// error ")).collect();
        let found = messages(&src, &analyze(&[(name.to_string(), &src)]));
        assert!(!found.is_empty(), "`{name}` was accepted");
        for (i, _) in src.lines().enumerate().filter(|(_, l)| l.contains('✗')) {
            let reported = found.iter().any(|f| f.starts_with(&format!("// error {}:", i + 1)));
            assert!(reported, "`{name}`: line {} wasn't reported", i + 1);
        }
        if found != expected {
            wrong.push(format!("{name}:\n  expected {expected:#?}\n  found {found:#?}"));
        }
        updated += &format!("//// {name}\n{src}{}\n\n", found.join("\n"));
    }
    if std::env::var("UPDATE").is_ok() {
        let file = format!("{}/{path}", env!("CARGO_MANIFEST_DIR"));
        fs::write(file, updated.trim_end().to_string() + "\n").unwrap();
    } else {
        assert!(wrong.is_empty(), "{}", wrong.join("\n"));
    }
}

/// The types of the variables in `main`, in order.
fn types(body: &str) -> Vec<String> {
    let src = format!("main() {{\n{body}\n}}");
    accept("main", &src).locals.iter().map(|(_, l)| format!("{}: {}", l.name, l.ty)).collect()
}

#[test]
fn inferred_types() {
    assert_eq!(types("let a = 1; let b: u8 = 2; let c = b"), ["a: i64", "b: u8", "c: u8"]);
    // A later use decides the type of a literal.
    assert_eq!(types("let a = 1; let b: i32 = a"), ["a: i32", "b: i32"]);
    assert_eq!(types("let a = 1.5; let b = a * 2"), ["a: f64", "b: f64"]);
    assert_eq!(types("var v = Vec.new(); v.push(1u16)"), ["v: Vec[u16]"]);
    assert_eq!(types("let f = (a, b) => a + b; print(f(1u8, 2))"), ["f: (u8, u8) -> u8", "a: u8", "b: u8"]);
    assert_eq!(types("let x = if true { Some(1) } else { None }"), ["x: i64?"]);
    assert_eq!(types("let x: i64 = 1i32"), ["x: i64"]);
    assert_eq!(types("let (a, b) = (1, \"x\"); let c = [a; 4]"), ["a: i64", "b: str", "c: [i64; 4]"]);
    assert_eq!(types("let n = parse[u16](\"1\") else 0"), ["n: u16"]);
}

#[test]
fn modules_of_a_package_see_each_other() {
    let shapes = "export type Square { export side: f64 }\nexport area(s: Square): f64 = s.side * s.side\nsecret() { }\n";
    let main = "import app.shapes\nmain() { print(shapes.area(shapes.Square(2.0))) }\n";
    let a = analyze(&[("app.shapes".into(), shapes), ("app.main".into(), main)]);
    assert!(a.errors.is_empty(), "{:?}", a.errors);

    let main = "import app.shapes\nmain() { shapes.secret() }\n";
    let a = analyze(&[("app.shapes".into(), shapes), ("app.main".into(), main)]);
    assert_eq!(a.errors.len(), 1);
    assert_eq!(a.errors[0].0, 1, "the error is in the second file");
}
