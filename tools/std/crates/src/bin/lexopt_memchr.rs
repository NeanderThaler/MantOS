use lexopt::Arg;

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let mut parser = lexopt::Parser::from_env();
    let mut needle = None;
    let mut input = None;
    while let Some(argument) = parser.next()? {
        match argument {
            Arg::Value(value) if needle.is_none() => {
                needle = Some(value.into_string().map_err(|_| "needle must be UTF-8")?);
            }
            Arg::Value(value) => {
                input = Some(value.into_string().map_err(|_| "input must be UTF-8")?);
            }
            _ => return Err("expected needle and input".into()),
        }
    }
    let needle = needle.ok_or("missing needle")?;
    let input = input.ok_or("missing input")?;
    let byte = *needle.as_bytes().first().ok_or("empty needle")?;
    let count = memchr::memchr_iter(byte, input.as_bytes()).count();
    println!("lexopt {} {}", needle, count);
    Ok(())
}
