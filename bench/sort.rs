struct Item { group: i64, value: i64 }

fn main() {
    let n: usize = std::env::args().nth(1).unwrap().parse().unwrap();
    let mut x = 12345i64;
    let mut xs = Vec::new();
    for _ in 0..n {
        x = (x * 1103515245 + 12345) % 2147483648;
        xs.push(x);
    }
    let mut items: Vec<Item> = xs.iter().map(|v| Item { group: v % 1000, value: *v }).collect();
    xs.sort();
    items.sort_by_key(|t| (t.group, -t.value));
    println!("{} {} {}", xs[0], xs[n / 2], xs[n - 1]);
    let show = |i: &Item| format!("Item(group={}, value={})", i.group, i.value);
    println!("{} {} {}", show(&items[0]), show(&items[n / 2]), show(&items[n - 1]));
}
