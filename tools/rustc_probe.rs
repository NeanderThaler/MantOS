use std::cell::Cell;
use std::env;
use std::fs::File;
use std::io::{self, Read};
use std::process;
use std::thread;

std::thread_local! {
    static TLS_VALUE: Cell<u32> = Cell::new(0);
}

fn main() {
    let args: Vec<String> = env::args().collect();
    if args.len() != 2 || args[1] != "--version" {
        eprintln!("usage: probe --version");
        process::exit(2);
    }

    if let Err(error) = run(&args[0]) {
        eprintln!("probe: {error}");
        process::exit(1);
    }
}

fn run(argv0: &str) -> io::Result<()> {
    let paths = env::join_paths(["/bin", "", "/lib", ""]).unwrap();
    assert_eq!(paths, "/bin::/lib:");
    assert_eq!(
        env::split_paths(&paths).collect::<Vec<_>>(),
        ["/bin", "", "/lib", ""].map(std::path::PathBuf::from)
    );
    assert!(env::join_paths(["/bin:/lib"]).is_err());
    assert!(env::temp_dir().is_absolute());
    TLS_VALUE.with(|value| value.set(7));
    let worker = thread::spawn(|| {
        let initial = TLS_VALUE.with(|value| value.get());
        TLS_VALUE.with(|value| value.set(9));
        (initial, TLS_VALUE.with(Cell::get))
    });
    let (initial, returned) = worker
        .join()
        .map_err(|_| io::Error::new(io::ErrorKind::Other, "worker thread panicked"))?;
    if initial != 0 || returned != 9 {
        return Err(io::Error::new(
            io::ErrorKind::Other,
            "thread TLS was not isolated",
        ));
    }
    let main_value = TLS_VALUE.with(|value| value.get());
    if main_value != 7 {
        return Err(io::Error::new(
            io::ErrorKind::Other,
            "worker changed the main thread TLS",
        ));
    }

    let probe_path = if cfg!(target_os = "linux") {
        argv0
    } else {
        "/bin/probe"
    };
    let mut file = File::open(probe_path)?;
    let mut magic = [0; 4];
    file.read_exact(&mut magic)?;
    if magic != [0x7f, b'E', b'L', b'F'] {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "probe is not an ELF file",
        ));
    }

    let executable = env::current_exe()?;
    if cfg!(target_os = "mantos") {
        assert_eq!(executable, std::path::Path::new("/bin/probe"));
    }
    println!("current_exe: {}", executable.display());
    let canonical = std::fs::canonicalize(probe_path)?;
    if cfg!(target_os = "mantos") {
        assert_eq!(canonical, std::path::Path::new(probe_path));
    }
    println!("canonicalize: {}", canonical.display());
    println!("compiler startup probe ok");
    Ok(())
}
