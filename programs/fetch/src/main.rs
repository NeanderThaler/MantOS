use mantos_sdk::fetch as http;
use std::io::{self, Write};
use std::time::{Duration, Instant};

mantos_sdk::mantos_https_random_backend!();

const LIMIT: usize = http::DEFAULT_LIMIT;

fn print_bytes(bytes: &[u8]) -> io::Result<()> {
    let text: String = String::from_utf8_lossy(bytes)
        .chars()
        .map(|character| {
            let shown = matches!(character, '\n' | '\t') || !character.is_control();
            if shown && character != '\u{fffd}' {
                character
            } else {
                '?'
            }
        })
        .collect();
    let mut output = io::stdout();
    output.write_all(text.as_bytes())?;
    output.flush()
}

fn print_status(response: &http::Response) {
    println!("fetch: {} {}", response.status, response.reason);
}

fn print_progress(received: usize, expected: Option<u64>) {
    let text = match expected {
        Some(length) => {
            let percent = if length == 0 {
                100
            } else {
                received as u64 * 100 / length
            };
            format!("\rfetch: {} bytes ({}%)", received, percent)
        }
        None => format!("\rfetch: {} bytes", received),
    };
    let _ = io::stdout().write_all(text.as_bytes());
}

fn print_summary(received: usize, started: Instant) {
    let elapsed = started.elapsed();
    let hundredths = elapsed.as_millis() / 10;
    let milliseconds = elapsed.as_millis().max(1);
    let rate = (received as u128 * 1000 / milliseconds / 1024) as u64;
    let text = format!(
        "\rfetch: {} bytes in {}.{:02} seconds, {} KB/s\n",
        received,
        hundredths / 100,
        hundredths % 100,
        rate,
    );
    let _ = io::stdout().write_all(text.as_bytes());
}

fn fail(error: http::Error) -> u64 {
    if let Some(detail) = error.detail {
        eprintln!("fetch: {}: {}", error.message, detail);
    } else {
        eprintln!("fetch: {}", error.message);
    }
    1
}

fn run() -> u64 {
    let args = match std::env::args_os()
        .skip(1)
        .map(|argument| argument.into_string())
        .collect::<Result<Vec<_>, _>>()
    {
        Ok(args) => args,
        Err(_) => {
            eprintln!("fetch: invalid argument");
            return 1;
        }
    };
    let count = args.len();
    let ipv6 = args.first().is_some_and(|argument| argument == "-6");
    let first = usize::from(ipv6);
    if count != first + 1 && count != first + 2 {
        eprintln!("usage: fetch [-6] URL [FILE]");
        return 1;
    }
    let url = &args[first];
    let to_file = count == first + 2;
    let file = if to_file {
        args[first + 1].as_str()
    } else {
        ""
    };
    let started = Instant::now();
    let mut last_progress = started;
    let result = http::get_with_family(url, LIMIT, ipv6, |received, expected| {
        if to_file && last_progress.elapsed() >= Duration::from_secs(1) {
            last_progress = Instant::now();
            print_progress(received, expected);
        }
    });
    let (response, body) = match result {
        Ok(result) => result,
        Err(error) => return fail(error),
    };
    if response.status != 200 {
        if !to_file {
            if let Err(error) = print_bytes(&body) {
                eprintln!("fetch: could not write output: {error}");
                return 1;
            }
        }
        print_status(&response);
        return 1;
    }
    if !to_file {
        if let Err(error) = print_bytes(&body) {
            eprintln!("fetch: could not write output: {error}");
            return 1;
        }
    } else if let Err(error) = std::fs::write(file, &body) {
        eprintln!("fetch: could not write file: {error}");
        return 1;
    } else {
        print_summary(body.len(), started);
    }
    0
}

fn main() {
    let status = run();
    if status != 0 {
        std::process::exit(status as i32);
    }
}
