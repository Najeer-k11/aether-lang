//! Runs the parser over every example program and every code block in the spec.

use std::fs;
use std::path::PathBuf;

use aetherc::parse;

fn project(dir: &str) -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("..").join(dir)
}

fn files(dir: &str, extension: &str) -> Vec<(String, String)> {
    let mut out: Vec<_> = fs::read_dir(project(dir))
        .unwrap()
        .map(|e| e.unwrap().path())
        .filter(|p| p.extension().is_some_and(|e| e == extension))
        .map(|p| (p.file_name().unwrap().to_string_lossy().into_owned(), fs::read_to_string(&p).unwrap()))
        .collect();
    out.sort();
    out
}

#[test]
fn examples_parse() {
    let examples = files("examples", "ae");
    assert_eq!(examples.len(), 19);
    for (name, src) in examples {
        let parsed = parse(&src);
        assert!(parsed.errors.is_empty(), "{name}: {:#?}", parsed.errors);
        assert_eq!(parsed.tree.text(&src), src, "{name} isn't reproduced exactly");
    }
}

/// True if the code is valid as items or as statements.
fn valid(code: &str) -> bool {
    parse(code).errors.is_empty() || parse(&format!("f() {{\n{code}\n}}\n")).errors.is_empty()
}

/// Splits a fragment into the statements and items at its top level.
fn chunks(code: &str) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for line in code.lines() {
        let continues = line.starts_with([' ', '}', ')', ']', '|']);
        match out.last_mut() {
            Some(last) if continues => {
                last.push('\n');
                last.push_str(line);
            }
            _ => out.push(line.to_string()),
        }
    }
    out
}

#[test]
fn spec_code_blocks_parse() {
    let mut checked = 0;
    let mut failures = Vec::new();
    for (name, text) in files("spec", "md") {
        let mut rest = text.as_str();
        while let Some(at) = rest.find("```aether\n") {
            rest = &rest[at + "```aether\n".len()..];
            let end = rest.find("```").unwrap();
            // The chapters write `...` for code that was left out.
            let code = rest[..end].replace("{ ... }", "{ }").replace("...", "omitted()");
            rest = &rest[end + 3..];
            checked += 1;
            // `var a` followed by an item is fine in a fragment, so mixed
            // blocks are checked piece by piece.
            if !valid(&code) {
                failures.extend(chunks(&code).into_iter().filter(|c| !valid(c)).map(|c| format!("--- {name}\n{c}")));
            }
        }
    }
    assert!(checked >= 40, "only {checked} blocks found");
    assert!(failures.is_empty(), "{} fragments failed:\n{}", failures.len(), failures.join("\n"));
}
