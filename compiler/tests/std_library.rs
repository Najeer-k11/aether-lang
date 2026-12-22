//! The standard library interfaces must resolve without errors.

use aetherc::program::Program;

#[test]
fn interfaces_resolve() {
    let (program, _) = Program::load(Vec::new());
    let errors: Vec<String> = program
        .errors
        .iter()
        .map(|(m, e)| format!("{}:{}: {} ({:?})", program.module(*m).path, e.start, e.message, e.help))
        .collect();
    assert!(errors.is_empty(), "{}", errors.join("\n"));
}
