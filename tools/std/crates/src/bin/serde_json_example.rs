fn main() {
    let value: serde_json::Value = serde_json::from_str(
        r#"{"name":"MantOS","numbers":[1,2,3]}"#,
    ).unwrap();
    println!(
        "serde_json {} {}",
        value["name"].as_str().unwrap(),
        value["numbers"].as_array().unwrap().len()
    );
}
