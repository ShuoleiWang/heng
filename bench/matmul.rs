type Matrix = Vec<Vec<f64>>;

fn matrix(n: i64, seed: i64) -> Matrix { (0..n).map(|i| (0..n).map(|j| ((i * j + seed) % 10) as f64).collect()).collect() }

fn mul(a: &Matrix, b: &Matrix) -> Matrix {
    let n = a.len();
    let mut c = vec![vec![0.0; n]; n];
    for i in 0..n {
        for k in 0..n {
            let x = a[i][k];
            for (y, z) in c[i].iter_mut().zip(&b[k]) { *y += x * z; }
        }
    }
    c
}

fn main() {
    let n: i64 = std::env::args().nth(1).unwrap().parse().unwrap();
    let c = mul(&matrix(n, 1), &matrix(n, 2));
    println!("{:.1}", c.iter().map(|r| r.iter().sum::<f64>()).sum::<f64>());
}
