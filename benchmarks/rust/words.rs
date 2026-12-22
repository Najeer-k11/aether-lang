use std::collections::HashMap;

fn main() {
    let mut x: i64 = 42;
    let mut m: HashMap<String, i32> = HashMap::new();
    for _ in 0..2_000_000 {
        x = (x * 1103515245 + 12345) % 2147483648;
        *m.entry(format!("word{}", x / 64 % 100_000)).or_insert(0) += 1;
    }
    let length: usize = m.keys().map(|w| w.len()).sum();
    let most = m.values().max().unwrap();
    println!("{} {length} {most}", m.len());
}
