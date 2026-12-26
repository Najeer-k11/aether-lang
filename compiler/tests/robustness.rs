//! The parser must accept any input without panicking, looping or losing text.

use std::fs;
use std::time::Instant;

use aetherc::parse;

fn check(src: &str) {
    let parsed = parse(src);
    assert_eq!(parsed.tree.text(src), src);
    for e in &parsed.errors {
        assert!(e.start <= e.end && src.get(e.start as usize..e.end as usize).is_some(), "bad range {e:?}");
    }
}

fn examples() -> Vec<String> {
    let mut paths: Vec<_> = fs::read_dir(concat!(env!("CARGO_MANIFEST_DIR"), "/../examples"))
        .unwrap()
        .map(|e| e.unwrap().path())
        // A project with several files is a directory.
        .filter(|p| p.extension().is_some_and(|e| e == "ae"))
        .collect();
    paths.sort();
    paths.iter().map(|p| fs::read_to_string(p).unwrap()).collect()
}

struct Rng(u64);

impl Rng {
    fn below(&mut self, n: usize) -> usize {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        (self.0 % n.max(1) as u64) as usize
    }
}

#[test]
fn every_truncation_of_an_example() {
    for src in examples() {
        for (i, _) in src.char_indices() {
            check(&src[..i]);
        }
    }
}

#[test]
fn mutated_examples() {
    let rounds: usize = std::env::var("FUZZ_ROUNDS").ok().and_then(|s| s.parse().ok()).unwrap_or(20_000);
    let sources = examples();
    let seed: u64 = std::env::var("FUZZ_SEED").ok().and_then(|s| s.parse().ok()).unwrap_or(0);
    let mut rng = Rng(0x9E37_79B9_7F4A_7C15 ^ seed);
    // Whole tokens and stray bytes that tend to upset parsers.
    let pieces = [
        "{", "}", "(", ")", "[", "]", "\"", "\"\"\"", "'", "\\", "\n", "\r\n", "|", "->", "=>", "=", ":", ",", ";",
        "..", "..<", ".", "?", "@", "/*", "*/", "//", "r#\"", "b\"", "b'", "0x", "1e", "é", "😀", "\0", " if ",
        " else ", " when ", " let ", " type ", " has ", " can ", " try ", " catch ", " region ", " trust ", " import ",
        " export ", " par ", " select ", " edit ", " is ", " in ", " comptime ", " extern ", " ability ",
    ];
    for _ in 0..rounds {
        let mut chars: Vec<char> = sources[rng.below(sources.len())].chars().collect();
        for _ in 0..1 + rng.below(6) {
            let at = rng.below(chars.len());
            let len = rng.below(30).min(chars.len() - at);
            match rng.below(4) {
                0 => {
                    chars.drain(at..at + len);
                }
                1 => {
                    let copy: Vec<char> = chars[at..at + len].to_vec();
                    let to = rng.below(chars.len());
                    chars.splice(to..to, copy);
                }
                _ => {
                    chars.splice(at..at, pieces[rng.below(pieces.len())].chars());
                }
            }
        }
        check(&chars.into_iter().collect::<String>());
    }
}

#[test]
fn random_token_soup() {
    let mut rng = Rng(42);
    let words = [
        "a", "B", "1", "2.5", "\"s\"", "\"{", "}\"", "(", ")", "[", "]", "{", "}", ",", ";", ":", "=", "==", "=>", "->",
        "|", "|>", ".", "..", "..<", "?", "?.", "!", "^", "*", "-", "@", "\n", "if", "else", "when", "for", "in", "let",
        "type", "ability", "has", "can", "export", "trust", "select", "par", "region", "catch", "try", "not", "is",
        "fail", "edit", "comptime", "extern", "static", "const", "view", "import", "where", "uses", "from", "at",
    ];
    for _ in 0..20_000 {
        let n = rng.below(60);
        let src: Vec<&str> = (0..n).map(|_| words[rng.below(words.len())]).collect();
        check(&src.join(" "));
    }
}

#[test]
fn deep_nesting_is_reported_and_does_not_overflow() {
    for open in ["(", "[", "{", "-", "not ", "x => ", "f(", "a[", "if ", "\"{", "try ", "when a { b -> ", "{ if a ", "^", "a + (", "par "] {
        let src = format!("main() {{ {} }}", open.repeat(50_000));
        check(&src);
        assert!(!parse(&src).errors.is_empty());
    }
    for open in ["^", "[", "(", "any ", "Vec[", "() -> ", "*var "] {
        check(&format!("f(x: {}) {{ }}", open.repeat(50_000)));
        check(&format!("f() {{ g[{}] }}", open.repeat(50_000)));
    }
    check(&format!("f() {{ when x {{ {} }} }}", "A(".repeat(50_000)));
}

#[test]
fn long_flat_code_is_fast() {
    // Each of these is quadratic in a careless parser.
    let cases = [
        format!("f() {{ x = {}1 }}", "1 + ".repeat(100_000)),
        format!("f() {{ x{} }}", ".y()".repeat(100_000)),
        format!("f() {{ x = [{}] }}", "1, ".repeat(100_000)),
        format!("f() {{ if a {{ }}{} }}", " else if b { }".repeat(50_000)),
        "g(x: i32): i32 = x\n".repeat(50_000),
        "}".repeat(100_000),
        "(".repeat(100_000),
        ") ]".repeat(100_000),
        "/*".repeat(100_000),
        "f() {\n".repeat(50_000),
        format!("f() {{ {} }}", "a catch { ".repeat(50_000)),
    ];
    for src in &cases {
        let start = Instant::now();
        check(src);
        let time = start.elapsed();
        assert!(time.as_secs() < 5, "{:?} for {}...", time, &src[..20]);
    }
}

#[test]
fn checker_handles_long_and_deep_code() {
    let accepted = [
        format!("main() {{ print(1{}) }}", " + 1".repeat(1_000)),
        format!("f(x: str): usize = x{}.len", ".trim()".repeat(1_000)),
        format!("f(x: i32): i32 = if x == 0 {{ 1 }}{} else {{ 2 }}", " else if x == 1 { 3 }".repeat(1_000)),
        format!("f(x: {}i32{}) {{ }}", "Vec[".repeat(100), "]".repeat(100)),
        "g(x: i32): i32 { let y = x * 2\n if y > 3 { y } else { g(y) } }\n".replace('g', "g0") + &(1..20_000)
            .map(|i| format!("g{i}(x: i32): i32 {{ let y = x * 2\n if y > 3 {{ y }} else {{ g{}(y) }} }}\n", i - 1))
            .collect::<String>(),
        // Each function calls the next one, so summaries travel upwards.
        (0..5_000).map(|i| format!("g{i}(s: str): str = g{}(s)\n", i + 1)).collect::<String>() + "g5000(s: str): str = s",
        // One long function with loops, views and moves
        format!(
            "main() {{ var v = Vec[String].new()\n{} }}",
            (0..1_000)
                .map(|i| format!("let a{i} = String.new()\nif v.len > {i} {{ v.push(move a{i}) }}\nfor x in v {{ print(x) }}\n"))
                .collect::<String>()
        ),
        format!("f(x: i32) {{ let g = {}x\n }}", "(y: i32) => ".repeat(50)),
    ];
    for src in &accepted {
        let start = Instant::now();
        let a = aetherc::analyze(&[("main".to_string(), src)]);
        assert!(a.errors.is_empty(), "{:?} for {}...", a.errors[0], &src[..40]);
        assert!(start.elapsed().as_secs() < 5, "{:?} for {}...", start.elapsed(), &src[..40]);
    }
    let too_long = format!("main() {{ print(1{}) }}", " + 1".repeat(50_000));
    let a = aetherc::analyze(&[("main".to_string(), &too_long)]);
    assert_eq!(a.errors.len(), 1);
    assert_eq!(a.errors[0].1.message, "this expression is too long to check");
}

/// The checker must survive any program that parses. Programs are made by
/// exchanging, removing and repeating whole tokens of the examples.
#[test]
fn checker_survives_mutations() {
    use aetherc::syntax::Kind;
    let rounds: usize = std::env::var("CHECK_ROUNDS").ok().and_then(|s| s.parse().ok()).unwrap_or(10_000);
    let seed: u64 = std::env::var("FUZZ_SEED").ok().and_then(|s| s.parse().ok()).unwrap_or(0);
    let mut sources = examples();
    for name in ["accepted", "tasks", "abilities", "rejected", "ownership", "ownership_rejected"] {
        let path = format!("{}/tests/programs/{name}.ae", env!("CARGO_MANIFEST_DIR"));
        let text = fs::read_to_string(path).unwrap();
        sources.extend(text.split("//// ").map(str::to_string));
    }
    let tokens: Vec<Vec<(Kind, String)>> = sources
        .iter()
        .map(|src| {
            let all = parse(src).tree.tokens;
            let kept = all.iter().filter(|t| t.kind != Kind::Eof);
            kept.map(|t| (t.kind, src[t.start as usize..t.end as usize].to_string())).collect()
        })
        .collect();
    std::thread::scope(|s| {
        for worker in 0..4u64 {
            let tokens = &tokens;
            s.spawn(move || {
                let mut rng = Rng(0xD1B5_4A32_D192_ED03 ^ (seed * 4 + worker + 1));
                let mut checked = 0;
                for _ in 0..rounds {
                    let mut t = tokens[rng.below(tokens.len())].clone();
                    if t.is_empty() {
                        continue;
                    }
                    for _ in 0..1 + rng.below(3) {
                        let (a, b) = (rng.below(t.len()), rng.below(t.len()));
                        // Tokens of the same kind usually leave the syntax valid.
                        let other = &tokens[rng.below(tokens.len())];
                        let from = if rng.below(2) == 0 { &t } else { other };
                        let same: Vec<usize> = (0..from.len()).filter(|i| from[*i].0 == t[a].0).collect();
                        match rng.below(10) {
                            4.. if !same.is_empty() => t[a] = from[same[rng.below(same.len())]].clone(),
                            0 => t.swap(a, b),
                            1 => t[a] = t[b].clone(),
                            2 => {
                                if !other.is_empty() {
                                    t[a] = other[rng.below(other.len())].clone();
                                }
                            }
                            _ => {
                                t.remove(a);
                                if t.is_empty() {
                                    break;
                                }
                            }
                        }
                    }
                    let src: String = t.iter().map(|(_, text)| text.as_str()).collect();
                    if !parse(&src).errors.is_empty() {
                        continue;
                    }
                    checked += 1;
                    let start = Instant::now();
                    let result = std::panic::catch_unwind(|| aetherc::analyze(&[("main".to_string(), &src)]));
                    let Ok(result) = result else {
                        let file = std::env::temp_dir().join(format!("aether-crash-{worker}.ae"));
                        fs::write(&file, &src).unwrap();
                        panic!("the checker crashed on {}", file.display());
                    };
                    assert!(start.elapsed().as_secs() < 5, "too slow:\n{src}");
                    for (_, e) in &result.errors {
                        assert!(src.get(e.start as usize..e.end as usize).is_some(), "bad range {e:?}\n{src}");
                    }
                }
                assert!(checked > rounds / 20, "only {checked} programs parsed");
            });
        }
    });
}

/// Edits that mostly keep the types right, so that they reach the ownership
/// checker.
#[test]
fn ownership_checker_survives_edits() {
    let rounds: usize = std::env::var("CHECK_ROUNDS").ok().and_then(|s| s.parse().ok()).unwrap_or(3_000);
    let seed: u64 = std::env::var("FUZZ_SEED").ok().and_then(|s| s.parse().ok()).unwrap_or(0);
    let mut sources = examples();
    for name in ["accepted", "ownership", "ownership_rejected"] {
        let path = format!("{}/tests/programs/{name}.ae", env!("CARGO_MANIFEST_DIR"));
        let text = fs::read_to_string(path).unwrap();
        sources.extend(text.split("//// ").map(|c| if c.starts_with("//") { c.into() } else { format!("// {c}") }));
    }
    std::thread::scope(|s| {
        for worker in 0..4u64 {
            let sources = &sources;
            s.spawn(move || {
                let mut rng = Rng(0x9E37_79B9_7F4A_7C15 ^ (seed * 4 + worker + 1));
                let mut reached = 0;
                for _ in 0..rounds {
                    let source = &sources[rng.below(sources.len())];
                    let mut lines: Vec<String> = source.lines().map(str::to_string).collect();
                    for _ in 0..1 + rng.below(3) {
                        let a = rng.below(lines.len());
                        match rng.below(5) {
                            0 => {
                                let b = (a + 1).min(lines.len() - 1);
                                lines.swap(a, b);
                            }
                            1 => lines.insert(a, lines[a].clone()),
                            2 => {
                                lines.remove(a);
                            }
                            _ => {
                                let word = ["copy ", "move ", "edit ", "spawn "][rng.below(4)];
                                let at: Vec<usize> = (0..lines.len()).filter(|i| lines[*i].contains(word)).collect();
                                if !at.is_empty() {
                                    let i = at[rng.below(at.len())];
                                    lines[i] = lines[i].replacen(word, "", 1);
                                }
                            }
                        }
                        if lines.is_empty() {
                            break;
                        }
                    }
                    let src = lines.join("\n");
                    let start = Instant::now();
                    let result = std::panic::catch_unwind(|| aetherc::analyze(&[("main".to_string(), &src)]));
                    let Ok(result) = result else {
                        let file = std::env::temp_dir().join(format!("aether-crash-{worker}.ae"));
                        fs::write(&file, &src).unwrap();
                        panic!("the checker crashed on {}", file.display());
                    };
                    assert!(start.elapsed().as_secs() < 5, "too slow:\n{src}");
                    reached += result.well_typed as usize;
                    for (_, e) in &result.errors {
                        let notes = e.notes.iter().map(|n| (n.start, n.end));
                        for (a, b) in notes.chain([(e.start, e.end)]) {
                            assert!(src.get(a as usize..b as usize).is_some(), "bad range {e:?}\n{src}");
                        }
                    }
                }
                assert!(reached > rounds / 10, "only {reached} programs were well typed");
            });
        }
    });
}
