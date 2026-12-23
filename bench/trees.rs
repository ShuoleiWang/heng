struct Tree { left: Option<Box<Tree>>, right: Option<Box<Tree>> }

fn build(depth: i64) -> Box<Tree> {
    if depth == 0 { return Box::new(Tree { left: None, right: None }); }
    Box::new(Tree { left: Some(build(depth - 1)), right: Some(build(depth - 1)) })
}

fn count(t: &Tree) -> i64 {
    let mut n = 1;
    if let Some(l) = &t.left { n += count(l); }
    if let Some(r) = &t.right { n += count(r); }
    n
}

fn main() {
    let max: i64 = std::env::args().nth(1).unwrap().parse().unwrap();
    println!("stretch {}", count(&build(max + 1)));
    let long = build(max);
    for d in (4..=max).step_by(4) {
        let n = 1i64 << (max - d + 4);
        let mut total = 0;
        for _ in 0..n { total += count(&build(d)); }
        println!("{} trees of depth {} check {}", n, d, total);
    }
    println!("long lived {}", count(&long));
}
