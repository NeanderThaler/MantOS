fn main() {
    let expression = regex::Regex::new(r"^MantOS [0-9]+$").unwrap();
    println!("regex {}", expression.is_match("MantOS 3"));
}
