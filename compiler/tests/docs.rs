//! Runs the programs in the README and in `docs/`, and checks that they print
//! what is shown below them.

use std::fs;
use std::path::PathBuf;

use aetherc::interp::{Options, Output};

/// The programs of a page: the line, the code, and what it prints
fn programs(page: &str) -> Vec<(usize, String, Option<String>)> {
    let mut found: Vec<(usize, String, Option<String>)> = Vec::new();
    let mut lines = page.lines().enumerate();
    while let Some((n, line)) = lines.next() {
        let Some(kind) = line.strip_prefix("```") else { continue };
        let block: String = lines.by_ref().map(|(_, l)| l).take_while(|l| *l != "```").flat_map(|l| [l, "\n"]).collect();
        match kind {
            "aether" => found.push((n + 1, block, None)),
            "text" => {
                if let Some((_, _, output @ None)) = found.last_mut() {
                    *output = Some(block);
                }
            }
            _ => {}
        }
    }
    found
}

#[test]
fn programs_in_the_docs() {
    let root = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("..");
    let mut pages = vec![root.join("README.md")];
    pages.extend(fs::read_dir(root.join("docs")).unwrap().map(|e| e.unwrap().path()).filter(|p| p.extension().is_some_and(|e| e == "md")));
    let mut count = 0;
    for page in pages {
        for (line, code, wanted) in programs(&fs::read_to_string(&page).unwrap()) {
            let place = format!("{}:{line}", page.display());
            let mut sources = vec![("page".to_string(), code.as_str())];
            let more = aetherc::library_for(&sources);
            sources.extend(more.iter().map(|(module, _, code)| (module.to_string(), *code)));
            // Programs with windows are only checked.
            if !more.is_empty() {
                let analysis = aetherc::analyze(&sources);
                let messages: Vec<&str> = analysis.errors.iter().map(|(_, e)| e.message.as_str()).collect();
                assert!(messages.is_empty(), "{place}: {messages:?}");
                continue;
            }
            count += 1;
            let options = Options { output: Output::Captured, steps: None };
            let (analysis, outcome) = aetherc::run(&sources, vec!["page".into()], options);
            let messages: Vec<&str> = analysis.errors.iter().map(|(_, e)| e.message.as_str()).collect();
            // Programs with C functions can only be compiled.
            if code.contains("extern \"c\"") && messages.is_empty() {
                continue;
            }
            let outcome = outcome.unwrap_or_else(|| panic!("{place}: {messages:?}"));
            assert!(outcome.trap.is_none(), "{place}: {:?}", outcome.trap);
            assert_eq!(Some(outcome.stdout), wanted, "{place}");
        }
    }
    assert!(count > 12, "only {count} programs were found");
}
