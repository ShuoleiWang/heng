fn fannkuch(n: usize) -> (i64, i64) {
    let mut p: Vec<usize> = (0..n).collect();
    let mut q = vec![0; n];
    let mut count = vec![0usize; n];
    let (mut checksum, mut most, mut r, mut even) = (0i64, 0i64, n, true);
    loop {
        while r != 1 { count[r - 1] = r; r -= 1; }
        q.copy_from_slice(&p);
        let mut flips = 0i64;
        while q[0] != 0 {
            let (mut i, mut j) = (0, q[0]);
            while i < j { q.swap(i, j); i += 1; j -= 1; }
            flips += 1;
        }
        most = most.max(flips);
        checksum += if even { flips } else { -flips };
        loop {
            if r == n { return (checksum, most); }
            let first = p[0];
            for i in 0..r { p[i] = p[i + 1]; }
            p[r] = first;
            count[r] -= 1;
            if count[r] > 0 { break; }
            r += 1;
        }
        even = !even;
    }
}

fn main() {
    let n: usize = std::env::args().nth(1).unwrap().parse().unwrap();
    let (sum, most) = fannkuch(n);
    println!("{}\nPfannkuchen({}) = {}", sum, n, most);
}
