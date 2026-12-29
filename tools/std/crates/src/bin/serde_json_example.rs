fn main() {
    let input = match std::env::args().nth(1) {
        Some(path) => std::fs::read_to_string(path).unwrap(),
        None => r#"{"name":"MantOS","numbers":[1,2,3]}"#.to_string(),
    };
    let value: serde_json::Value = serde_json::from_str(&input).unwrap();
    println!(
        "serde_json {} {}",
        value["name"].as_str().unwrap(),
        value["numbers"].as_array().unwrap().len()
    );
}
