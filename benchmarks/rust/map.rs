use std::collections::HashMap;

fn main() {
    let mut x: i64 = 42;
    let mut m: HashMap<i32, i32> = HashMap::new();
    for _ in 0..5_000_000 {
        x = (x * 1103515245 + 12345) % 2147483648;
        *m.entry((x / 64 % 500_000) as i32).or_insert(0) += 1;
    }
    let mut h: i64 = 0;
    for key in 0..500_000 {
        h = (h * 31 + m.get(&key).copied().unwrap_or(0) as i64) % 1_000_000_007;
    }
    println!("{} {h}", m.len());
}
