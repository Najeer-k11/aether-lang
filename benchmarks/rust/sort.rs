// Quicksort, written the same way in each language: the middle one of three
// as pivot, and insertion sort for short pieces.
fn sort(v: &mut [i32]) {
    let (mut low, mut high) = (0, v.len());
    while high - low > 16 {
        let middle = low + (high - low) / 2;
        let (a, b, c) = (v[low], v[middle], v[high - 1]);
        let pivot = a.min(b).max(a.max(b).min(c));
        let (mut i, mut j) = (low, high - 1);
        loop {
            while v[i] < pivot { i += 1; }
            while v[j] > pivot { j -= 1; }
            if i >= j { break; }
            v.swap(i, j);
            i += 1;
            j -= 1;
        }
        // The shorter piece is sorted by a call, the longer one by this loop.
        if i - low < high - i {
            sort(&mut v[low..i]);
            low = i;
        } else {
            sort(&mut v[i..high]);
            high = i;
        }
    }
    for k in low + 1..high {
        let x = v[k];
        let mut j = k;
        while j > low && v[j - 1] > x {
            v[j] = v[j - 1];
            j -= 1;
        }
        v[j] = x;
    }
}

fn main() {
    let mut x: i64 = 42;
    let mut v: Vec<i32> = Vec::new();
    for _ in 0..2_000_000 {
        x = (x * 1103515245 + 12345) % 2147483648;
        v.push(x as i32);
    }
    sort(&mut v);
    let mut h: i64 = 0;
    for n in v {
        h = (h * 31 + n as i64) % 1_000_000_007;
    }
    println!("{h}");
}
