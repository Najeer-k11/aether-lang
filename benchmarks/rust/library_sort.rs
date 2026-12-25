fn main() {
    let mut x: i64 = 42;
    let mut v: Vec<i32> = Vec::new();
    for _ in 0..2_000_000 {
        x = (x * 1103515245 + 12345) % 2147483648;
        v.push(x as i32);
    }
    v.sort();
    let mut h: i64 = 0;
    for n in v {
        h = (h * 31 + n as i64) % 1_000_000_007;
    }
    println!("{h}");
}
