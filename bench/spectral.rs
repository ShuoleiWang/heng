fn a(i: usize, j: usize) -> f64 { 1.0 / ((i + j) * (i + j + 1) / 2 + i + 1) as f64 }

fn mul_av(v: &[f64], out: &mut [f64]) {
    for i in 0..v.len() {
        let mut s = 0.0;
        for (j, x) in v.iter().enumerate() { s += a(i, j) * x; }
        out[i] = s;
    }
}
fn mul_atv(v: &[f64], out: &mut [f64]) {
    for i in 0..v.len() {
        let mut s = 0.0;
        for (j, x) in v.iter().enumerate() { s += a(j, i) * x; }
        out[i] = s;
    }
}
fn mul_at_av(v: &[f64], out: &mut [f64], tmp: &mut [f64]) {
    mul_av(v, tmp);
    mul_atv(tmp, out);
}

fn main() {
    let n: usize = std::env::args().nth(1).unwrap().parse().unwrap();
    let (mut u, mut v, mut tmp) = (vec![1.0; n], vec![0.0; n], vec![0.0; n]);
    for _ in 0..10 {
        mul_at_av(&u, &mut v, &mut tmp);
        mul_at_av(&v, &mut u, &mut tmp);
    }
    let (mut uv, mut vv) = (0.0, 0.0);
    for (x, y) in u.iter().zip(&v) { uv += x * y; vv += y * y; }
    println!("{:.9}", (uv / vv as f64).sqrt());
}
