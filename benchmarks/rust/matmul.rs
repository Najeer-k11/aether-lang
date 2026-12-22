fn main() {
    let n = 700;
    let (mut a, mut b, mut c) = (vec![0.0; n * n], vec![0.0; n * n], vec![0.0; n * n]);
    for i in 0..n {
        for j in 0..n {
            a[i * n + j] = (i * j % 7 + 1) as f64;
            b[i * n + j] = ((i + j) % 5 + 1) as f64;
        }
    }
    for i in 0..n {
        for k in 0..n {
            let x = a[i * n + k];
            for j in 0..n {
                c[i * n + j] += x * b[k * n + j];
            }
        }
    }
    println!("{:.0}", c.iter().sum::<f64>());
}
