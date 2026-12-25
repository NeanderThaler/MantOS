use std::collections::BTreeMap;

fn main() {
    let mut words: BTreeMap<String, usize> = BTreeMap::new();
    for word in std::env::args().skip(1) {
        *words.entry(word).or_default() += 1;
    }
    println!("Hello from std: {words:?}");
    let numbers: Vec<u64> = (1..=10).map(|n| n * n).collect();
    println!("sum {}", numbers.iter().sum::<u64>());
}
