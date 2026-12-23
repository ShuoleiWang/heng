fn main() {
    let n: usize = std::env::args().nth(1).unwrap().parse().unwrap();
    let mut prime = vec![true; n + 1];
    prime[0] = false;
    prime[1] = false;
    let mut i = 2;
    while i * i <= n {
        if prime[i] { for j in (i * i..=n).step_by(i) { prime[j] = false; } }
        i += 1;
    }
    println!("{}", prime.iter().filter(|x| **x).count());
}
