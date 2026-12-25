//! Checks the code editor in `apps/editor`: what it does with text, and that
//! all of it still compiles.

use std::fs;
use std::path::PathBuf;

use aetherc::interp::{Options, Output};

const HERE: &str = env!("CARGO_MANIFEST_DIR");

/// The modules of the app
fn modules() -> Vec<(String, String)> {
    let dir = PathBuf::from(HERE).join("../apps/editor/src");
    let mut found: Vec<(String, String)> = (fs::read_dir(dir).unwrap())
        .map(|e| e.unwrap().path())
        .map(|p| (format!("editor.{}", p.file_stem().unwrap().to_string_lossy()), fs::read_to_string(&p).unwrap()))
        .collect();
    found.sort();
    found
}

fn with_library(modules: &[(String, String)]) -> Vec<(String, &str)> {
    let mut sources: Vec<(String, &str)> = modules.iter().map(|(name, src)| (name.clone(), src.as_str())).collect();
    let more = aetherc::library_for(&sources);
    sources.extend(more.iter().map(|(module, _, code)| (module.to_string(), *code)));
    sources
}

#[test]
fn app_compiles() {
    let modules = modules();
    let sources = with_library(&modules);
    let files: Vec<String> = sources.iter().map(|(module, _)| module.clone()).collect();
    let (analysis, code) = aetherc::native(&sources, &files);
    let messages: Vec<String> = analysis.errors.iter().map(|(i, e)| format!("{}: {}", files[*i], e.message)).collect();
    assert!(code.is_some(), "{}", messages.join("\n"));
}

#[test]
fn text() {
    let mut modules = modules();
    // Those that don't need a window
    let used = ["cells", "document", "find", "languages", "mistakes", "syntax"];
    modules.retain(|(name, _)| used.contains(&&name["editor.".len()..]));
    modules.push(("editor.main".into(), fs::read_to_string(format!("{HERE}/tests/programs/editor.ae")).unwrap()));
    let sources = with_library(&modules);
    let options = Options { output: Output::Captured, steps: None };
    let (analysis, outcome) = aetherc::run(&sources, vec!["editor".into()], options);
    let messages: Vec<&str> = analysis.errors.iter().map(|(_, e)| e.message.as_str()).collect();
    let outcome = outcome.unwrap_or_else(|| panic!("{}", messages.join("\n")));
    assert!(outcome.trap.is_none(), "{:?}", outcome.trap);
    if std::env::var_os("AETHER_BLESS").is_some() {
        fs::write(format!("{HERE}/tests/programs/editor.txt"), &outcome.stdout).unwrap();
    }
    let wanted = fs::read_to_string(format!("{HERE}/tests/programs/editor.txt")).unwrap();
    assert_eq!(outcome.stdout, wanted);
}
