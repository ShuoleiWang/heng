use std::collections::HashMap;

fn main() {
    let text = std::fs::read_to_string(std::env::args().nth(1).unwrap()).unwrap();
    let mut counts: HashMap<&str, i64> = HashMap::new();
    for w in text.split_whitespace() { *counts.entry(w).or_insert(0) += 1; }
    let mut rows: Vec<(&str, i64)> = counts.into_iter().collect();
    rows.sort_by_key(|(w, n)| (-n, *w));
    for (w, n) in rows.iter().take(10) { println!("{} {}", w, n); }
    println!("{}", rows.len());
}
