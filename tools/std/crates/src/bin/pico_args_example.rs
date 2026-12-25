fn main() {
    let mut arguments = pico_args::Arguments::from_env();
    let name: String = arguments.value_from_str("--name").unwrap();
    println!("pico-args {}", name);
}
