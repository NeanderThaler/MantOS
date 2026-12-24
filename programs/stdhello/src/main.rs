use std::collections::BTreeMap;
use std::io::{Read, Seek, Write};

#[cfg(target_arch = "x86_64")]
const FILE_TEST_PATH: &str = "/std-test.txt";
#[cfg(target_arch = "x86_64")]
const FILE_TEST_RENAMED: &str = "/std-test-renamed.txt";
#[cfg(target_arch = "x86_64")]
const FILE_TEST_DIR: &str = "/std-test-dir";
#[cfg(target_arch = "arm")]
const FILE_TEST_PATH: &str = "/usb/std-test.txt";
#[cfg(target_arch = "arm")]
const FILE_TEST_RENAMED: &str = "/usb/std-test-renamed.txt";
#[cfg(target_arch = "arm")]
const FILE_TEST_DIR: &str = "/usb/std-test-dir";

fn file_test() -> std::io::Result<()> {
    let _ = std::fs::remove_file(FILE_TEST_PATH);
    let _ = std::fs::remove_file(FILE_TEST_RENAMED);
    let _ = std::fs::remove_dir(FILE_TEST_DIR);
    {
        let mut file = std::fs::File::create(FILE_TEST_PATH)?;
        file.write_all(b"abc")?;
    }
    let error = std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(FILE_TEST_PATH)
        .unwrap_err();
    assert_eq!(error.kind(), std::io::ErrorKind::AlreadyExists);
    {
        let mut file = std::fs::OpenOptions::new()
            .read(true)
            .write(true)
            .open(FILE_TEST_PATH)?;
        file.seek(std::io::SeekFrom::Start(1))?;
        file.write_all(b"Z")?;
        file.set_len(2)?;
        file.seek(std::io::SeekFrom::Start(0))?;
        let mut data = Vec::new();
        file.read_to_end(&mut data)?;
        assert_eq!(data, b"aZ");
        assert_eq!(file.metadata()?.len(), 2);
    }
    {
        let mut file = std::fs::OpenOptions::new().append(true).open(FILE_TEST_PATH)?;
        file.write_all(b"!")?;
    }
    assert_eq!(std::fs::read(FILE_TEST_PATH)?, b"aZ!");
    std::fs::rename(FILE_TEST_PATH, FILE_TEST_RENAMED)?;
    assert!(!std::fs::exists(FILE_TEST_PATH)?);
    assert!(std::fs::exists(FILE_TEST_RENAMED)?);
    assert_eq!(std::fs::metadata(FILE_TEST_RENAMED)?.len(), 3);
    assert_eq!(
        std::fs::remove_dir(FILE_TEST_RENAMED).unwrap_err().kind(),
        std::io::ErrorKind::NotADirectory
    );
    std::fs::remove_file(FILE_TEST_RENAMED)?;
    assert_eq!(
        std::fs::remove_file(FILE_TEST_RENAMED).unwrap_err().kind(),
        std::io::ErrorKind::NotFound
    );
    std::fs::create_dir(FILE_TEST_DIR)?;
    assert!(std::fs::metadata(FILE_TEST_DIR)?.is_dir());
    assert_eq!(
        std::fs::create_dir(FILE_TEST_DIR).unwrap_err().kind(),
        std::io::ErrorKind::AlreadyExists
    );
    assert_eq!(
        std::fs::remove_file(FILE_TEST_DIR).unwrap_err().kind(),
        std::io::ErrorKind::IsADirectory
    );
    std::fs::remove_dir(FILE_TEST_DIR)?;
    assert!(!std::fs::exists(FILE_TEST_DIR)?);
    Ok(())
}

fn main() {
    let read_stdin = std::env::args().any(|arg| arg == "read-stdin");
    let time_test = std::env::args().any(|arg| arg == "time-test");
    let env_test = std::env::args().any(|arg| arg == "env-test");
    let files_test = std::env::args().any(|arg| arg == "files-test");
    let long_argument = std::env::args().find(|arg| arg.len() >= 512);
    let read_long_result = std::env::args().any(|arg| arg == "read-long-result");
    let mut words: BTreeMap<String, usize> = BTreeMap::new();
    for word in std::env::args().skip(1)
        .filter(|word| {
            word.len() < 512 && word != "read-stdin" && word != "time-test"
                && word != "env-test" && word != "files-test"
                && word != "read-long-result"
        })
    {
        *words.entry(word).or_default() += 1;
    }
    println!("Hello from std: {words:?}");
    let numbers: Vec<u64> = (1..=10).map(|n| n * n).collect();
    println!("sum {}", numbers.iter().sum::<u64>());
    if read_stdin {
        let mut line = String::new();
        std::io::stdin().read_line(&mut line).unwrap();
        println!("stdin {}", line.trim_end());
    }
    if let Some(argument) = long_argument {
        std::fs::write("/long-argument.txt", argument.as_bytes()).unwrap();
        println!("long-arg {}", argument.len());
    }
    if read_long_result {
        let data = std::fs::read("/long-argument.txt").unwrap();
        println!("long-result {}", data.len());
    }
    if files_test {
        file_test().unwrap();
        println!("files ok");
    }
    if env_test {
        let variables: Vec<_> = std::env::vars_os().collect();
        let var_ok = variables.first().is_some_and(|(key, value)| {
            std::env::var(key).ok().as_deref() == value.to_str()
        });
        let before = std::env::current_dir().unwrap();
        std::env::set_current_dir("/").unwrap();
        let cwd_ok = std::env::current_dir().unwrap() == std::path::Path::new("/");
        std::env::set_current_dir(before).unwrap();
        println!(
            "env {} {} {}",
            if var_ok { "var-ok" } else { "var-bad" },
            if cwd_ok { "cwd-ok" } else { "cwd-bad" },
            variables.len()
        );
    }
    if time_test {
        let start = std::time::Instant::now();
        std::thread::sleep(std::time::Duration::from_millis(20));
        let slept = start.elapsed() >= std::time::Duration::from_millis(20);
        let wall = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap();
        println!(
            "time {} {}",
            if slept { "sleep-ok" } else { "sleep-bad" },
            if wall.as_secs() > 0 { "wall-ok" } else { "wall-unknown" }
        );
    }
}
