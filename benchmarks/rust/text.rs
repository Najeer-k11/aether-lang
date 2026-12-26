// Reads a log: takes each line apart, counts words without regard to case,
// and replaces a part of the text.
use std::collections::HashMap;
use std::fmt::Write;

const SYLLABLES: [&str; 12] = ["ba", "Ko", "ri", "te", "mu", "La", "so", "ne", "vi", "Da", "pe", "gu"];
const LEVELS: [&str; 4] = ["INFO", "WARN", "ERROR", "DEBUG"];

fn main() {
    let mut x: i64 = 42;
    let mut log = String::new();
    for _ in 0..120_000 {
        x = (x * 1103515245 + 12345) % 2147483648;
        write!(log, "2026-12-{:02} {} worker-{}: ", x / 64 % 28 + 1, LEVELS[(x / 4096 % 4) as usize], x / 64 % 16).unwrap();
        for w in 0..8 {
            x = (x * 1103515245 + 12345) % 2147483648;
            if w > 0 { log.push(' '); }
            for s in 0..x / 65536 % 3 + 1 { log.push_str(SYLLABLES[((x / 64 >> (s * 5)) % 12) as usize]); }
            if x / 1024 % 9 == 0 { log.push(','); }
        }
        log.push_str(".\n");
    }

    let mut counts: HashMap<String, i32> = HashMap::new();
    let (mut lines, mut errors) = (0, 0);
    for line in log.lines() {
        lines += 1;
        let Some((head, message)) = line.split_once(": ") else { continue };
        if head.contains("ERROR") { errors += 1; }
        for part in message.split(' ') {
            let word = part.strip_suffix('.').unwrap_or(part.strip_suffix(',').unwrap_or(part));
            if word.is_empty() { continue; }
            *counts.entry(word.to_lowercase()).or_insert(0) += 1;
        }
    }
    let mut all: Vec<(String, i32)> = counts.into_iter().collect();
    all.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.cmp(&b.0)));
    for (word, times) in &all[..5] { println!("{word} {times}"); }

    // `ERROR` becomes `FAILURE`.
    let mut changed = String::new();
    let mut rest = log.as_str();
    while let Some(i) = rest.find("ERROR") {
        changed.push_str(&rest[..i]);
        changed.push_str("FAILURE");
        rest = &rest[i + 5..];
    }
    changed.push_str(rest);
    println!("{lines} {errors} {} {} {}", all.len(), log.len(), changed.len());
}
