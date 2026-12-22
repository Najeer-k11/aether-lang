//! Tests the ownership checker with the interpreter.
//!
//! Programs are changed at random. Whatever the checker still accepts must
//! run without using data that is freed, moved away or of another shape. The
//! interpreter notices each of these.

use std::collections::BTreeMap;
use std::fs;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::sync::Mutex;

use aetherc::interp::{Options, Output};

mod shared;
use shared::{Rng, change, number, tokens};

#[test]
fn accepted_programs_have_no_memory_errors() {
    let dir = env!("CARGO_MANIFEST_DIR");
    let mut sources = Vec::new();
    for name in ["ownership", "ownership2", "accepted", "abilities"] {
        sources.push(tokens(&fs::read_to_string(format!("{dir}/tests/programs/{name}.ae")).unwrap()));
    }
    for file in ["language", "tasks"] {
        let text = fs::read_to_string(format!("{dir}/tests/run/{file}.ae")).unwrap();
        sources.extend(text.split("//// ").skip(1).map(|case| tokens(case.split_once('\n').unwrap().1)));
    }
    for name in ["03_functions", "04_types", "05_generics", "07_patterns", "08_ownership", "12_simd"] {
        sources.push(tokens(&fs::read_to_string(format!("{dir}/../examples/{name}.ae")).unwrap()));
    }
    let (rounds, seed) = (number("ORACLE_ROUNDS", 1_000), number("FUZZ_SEED", 0));
    // How many ran, and one program for each kind of problem
    let found = Mutex::new((0, BTreeMap::<String, String>::new()));
    std::panic::set_hook(Box::new(|_| {}));
    std::thread::scope(|s| {
        for worker in 0..8u64 {
            let (sources, found) = (&sources, &found);
            s.spawn(move || {
                let mut rng = Rng(0xA076_1D64_78BD_642F ^ (seed * 8 + worker + 1));
                for _ in 0..rounds {
                    let mut t = sources[rng.below(sources.len())].clone();
                    for _ in 0..1 + rng.below(2) {
                        change(&mut t, &mut rng);
                    }
                    let src: String = t.into_iter().map(|t| t.1).collect();
                    let options = Options { output: Output::Captured, steps: Some(200_000) };
                    if let Ok(dir) = std::env::var("ORACLE_SAVE") {
                        fs::write(format!("{dir}/worker{worker}.txt"), &src).unwrap();
                    }
                    let run = || aetherc::run(&[("main".to_string(), &src)], vec!["main".to_string()], options);
                    let problem = match catch_unwind(AssertUnwindSafe(run)) {
                        Err(p) => {
                            let text = p.downcast_ref::<String>().cloned();
                            Some(format!("panic: {}", text.or(p.downcast_ref::<&str>().map(|s| s.to_string())).unwrap_or_default()))
                        }
                        Ok((_, None)) => continue,
                        Ok((_, Some(o))) => o.trap.filter(|t| t.internal).map(|t| {
                            let at = t.stack.first().map_or(0, |s| s.2.start as usize);
                            let line = src[..at].matches('\n').count();
                            format!("{} | {}", t.message, src.lines().nth(line).unwrap_or("").trim())
                        }),
                    };
                    let mut found = found.lock().unwrap();
                    found.0 += 1;
                    if let Some(p) = problem {
                        found.1.entry(p).or_insert(src);
                    }
                }
            });
        }
    });
    let _ = std::panic::take_hook();
    let (ran, problems) = found.into_inner().unwrap();
    println!("{ran} changed programs were accepted and ran");
    if let Ok(dir) = std::env::var("ORACLE_SAVE") {
        for (i, (p, src)) in problems.iter().enumerate() {
            fs::write(format!("{dir}/{i}.ae"), format!("// {p}\n{src}")).unwrap();
        }
    }
    let list: Vec<&str> = problems.keys().map(String::as_str).collect();
    assert!(list.is_empty(), "{} problems:\n{}", list.len(), list.join("\n"));
    assert!(ran as u64 > rounds / 4, "too few programs were accepted: {ran}");
}
