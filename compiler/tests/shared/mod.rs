//! Programs that are changed at random, for the tests that need many.

use aetherc::syntax::Kind;

pub struct Rng(pub u64);

impl Rng {
    pub fn below(&mut self, n: usize) -> usize {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        (self.0 % n.max(1) as u64) as usize
    }
}

pub fn number(name: &str, default: u64) -> u64 {
    std::env::var(name).ok().and_then(|s| s.parse().ok()).unwrap_or(default)
}

/// Token by token, without the expected output
pub fn tokens(src: &str) -> Vec<(Kind, String)> {
    let src: String = src.lines().filter(|l| !l.starts_with("//")).map(|l| format!("{l}\n")).collect();
    let all = aetherc::parse(&src).tree.tokens;
    let kept = all.iter().filter(|t| t.kind != Kind::Eof);
    kept.map(|t| (t.kind, src[t.start as usize..t.end as usize].to_string())).collect()
}

/// Removes, repeats, moves or replaces something.
pub fn change(t: &mut Vec<(Kind, String)>, rng: &mut Rng) {
    if t.is_empty() {
        return;
    }
    let at = rng.below(t.len());
    match rng.below(6) {
        // Another name, literal or operator from the same program
        0..=2 => {
            let same: Vec<usize> = (0..t.len()).filter(|i| t[*i].0 == t[at].0 && t[*i].1 != t[at].1).collect();
            if !same.is_empty() {
                t[at] = t[same[rng.below(same.len())]].clone();
            }
        }
        3 => {
            t.remove(at);
        }
        // A whole line somewhere else, twice, or not at all
        n => {
            let ends = |t: &Vec<(Kind, String)>, i: usize| t[i].1.contains('\n');
            let line = |t: &Vec<(Kind, String)>, at: usize| {
                let start = (0..at).rev().find(|i| ends(t, *i)).map_or(0, |i| i + 1);
                let end = (at..t.len()).find(|i| ends(t, *i)).map_or(t.len(), |i| i + 1);
                start..end
            };
            let from = line(t, at);
            let piece: Vec<(Kind, String)> = t[from.clone()].to_vec();
            if n == 4 {
                t.drain(from);
                if t.is_empty() {
                    return;
                }
            }
            if rng.below(3) > 0 {
                let near = at.saturating_sub(60) + rng.below(120);
                let to = line(t, near.min(t.len() - 1)).start;
                t.splice(to..to, piece);
            }
        }
    }
}
