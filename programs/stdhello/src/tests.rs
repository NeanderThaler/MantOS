#![feature(thread_sleep_until)]

mod upstream {
    include!("upstream.rs");
}

use std::collections::{hash_map::RandomState, BTreeMap, HashMap};
use std::hash::BuildHasher;
use std::io::{Read, Seek, Write};
use std::net::{Shutdown, SocketAddr, TcpListener, TcpStream, ToSocketAddrs, UdpSocket};
use std::os::unix::ffi::{OsStrExt, OsStringExt};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Condvar, Mutex, Once, RwLock};
use std::time::Duration;

static TLS_DROPS: AtomicUsize = AtomicUsize::new(0);
static CATCH_DROPS: AtomicUsize = AtomicUsize::new(0);

struct CatchDrop;

impl Drop for CatchDrop {
    fn drop(&mut self) {
        CATCH_DROPS.fetch_add(1, Ordering::SeqCst);
    }
}

struct TlsDrop;

impl Drop for TlsDrop {
    fn drop(&mut self) {
        TLS_DROPS.fetch_add(1, Ordering::SeqCst);
    }
}

std::thread_local! {
    static THREAD_LOCAL_VALUE: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
    static THREAD_LOCAL_DROP: TlsDrop = TlsDrop;
    static STRESS_VALUE: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

#[cfg(target_arch = "x86_64")]
const FILE_TEST_PATH: &str = "/std-test.txt";
#[cfg(target_arch = "x86_64")]
const FILE_TEST_RENAMED: &str = "/std-test-renamed.txt";
#[cfg(target_arch = "x86_64")]
const FILE_TEST_DIR: &str = "/std-test-dir";
#[cfg(target_arch = "x86_64")]
const RELATIVE_TEST_DIR: &str = "/";
#[cfg(target_arch = "x86_64")]
const RELATIVE_TEST_PATH: &str = "/std-relative.txt";
#[cfg(target_arch = "arm")]
const FILE_TEST_PATH: &str = "/usb/std-test.txt";
#[cfg(target_arch = "arm")]
const FILE_TEST_RENAMED: &str = "/usb/std-test-renamed.txt";
#[cfg(target_arch = "arm")]
const FILE_TEST_DIR: &str = "/usb/std-test-dir";
#[cfg(target_arch = "arm")]
const RELATIVE_TEST_DIR: &str = "/usb";
#[cfg(target_arch = "arm")]
const RELATIVE_TEST_PATH: &str = "/usb/std-relative.txt";
#[cfg(target_arch = "x86_64")]
const CHILD_TEST_PATH: &str = "/std-child.txt";
#[cfg(target_arch = "arm")]
const CHILD_TEST_PATH: &str = "/tmp/std-child.txt";
#[cfg(target_arch = "x86_64")]
const SELF_PATH: &str = "/bin/stdtest";
#[cfg(target_arch = "x86_64")]
const RELATIVE_SELF_PATH: &str = "../bin/stdtest";
#[cfg(target_arch = "arm")]
const SELF_PATH: &str = "/tmp/stdtest";
#[cfg(target_arch = "arm")]
const RELATIVE_SELF_PATH: &str = "../../tmp/stdtest";
#[cfg(target_arch = "x86_64")]
const FOLDER_TEST_DIR: &str = "/std-folder-test";
#[cfg(target_arch = "arm")]
const FOLDER_TEST_DIR: &str = "/usb/std-folder-test";
#[cfg(target_arch = "x86_64")]
const STREAM_INPUT_PATH: &str = "/std-stream-input.txt";
#[cfg(target_arch = "x86_64")]
const STREAM_OUTPUT_PATH: &str = "/std-stream-output.txt";
#[cfg(target_arch = "arm")]
const STREAM_INPUT_PATH: &str = "/usb/std-stream-input.txt";
#[cfg(target_arch = "arm")]
const STREAM_OUTPUT_PATH: &str = "/usb/std-stream-output.txt";

#[cfg(target_arch = "x86_64")]
const PATH_TEST_ROOT: &str = "/std-path-test";
#[cfg(target_arch = "arm")]
const PATH_TEST_ROOT: &str = "/usb/std-path-test";

fn relative_path_test() -> std::io::Result<()> {
    let before = std::env::current_dir()?;
    assert_eq!(std::env::current_exe()?, std::path::Path::new(SELF_PATH));
    let _ = std::fs::remove_dir_all(PATH_TEST_ROOT);
    std::fs::create_dir_all(PATH_TEST_ROOT)?;
    std::env::set_current_dir(PATH_TEST_ROOT)?;
    std::fs::create_dir_all("dir")?;
    std::fs::create_dir_all("sub")?;
    std::fs::write("dir/a.txt", b"dir")?;
    std::env::set_current_dir("sub")?;
    let sub = format!("{PATH_TEST_ROOT}/sub");
    assert_eq!(std::env::current_dir()?, std::path::Path::new(&sub));
    assert_eq!(std::env::current_exe()?, std::path::Path::new(SELF_PATH));
    std::fs::write("a.txt", b"sub")?;
    assert_eq!(std::fs::read("./a.txt")?, b"sub");
    assert_eq!(std::fs::read("../dir/a.txt")?, b"dir");
    let canonical = format!("{PATH_TEST_ROOT}/dir/a.txt");
    assert_eq!(
        std::fs::canonicalize("../sub/../dir/a.txt")?,
        std::path::Path::new(&canonical)
    );
    assert_eq!(std::fs::canonicalize("missing").unwrap_err().kind(), std::io::ErrorKind::NotFound);

    std::env::set_current_dir(PATH_TEST_ROOT)?;
    let output = Command::new(SELF_PATH)
        .arg("show-cwd")
        .current_dir("sub")
        .output()?;
    assert_eq!(output.status.code(), Some(0));
    assert_eq!(String::from_utf8(output.stdout).unwrap(), format!("cwd={sub}\n"));
    let output = Command::new(SELF_PATH)
        .arg("show-exe")
        .current_dir("sub")
        .output()?;
    assert_eq!(output.status.code(), Some(0));
    assert_eq!(String::from_utf8(output.stdout).unwrap(), format!("exe={SELF_PATH}\n"));
    let output = Command::new(RELATIVE_SELF_PATH)
        .arg("show-exe")
        .current_dir("sub")
        .output()?;
    assert_eq!(output.status.code(), Some(0));
    assert_eq!(String::from_utf8(output.stdout).unwrap(), format!("exe={SELF_PATH}\n"));

    std::fs::rename("sub/a.txt", "dir/b.txt")?;
    assert_eq!(std::fs::read("dir/b.txt")?, b"sub");
    assert!(std::fs::metadata("dir")?.is_dir());
    let mut found = false;
    for entry in std::fs::read_dir("dir")? {
        found |= entry?.file_name() == "b.txt";
    }
    assert!(found);
    std::fs::remove_file("dir/b.txt")?;
    std::fs::create_dir_all("sub/nested")?;
    std::fs::remove_dir_all("sub")?;
    std::fs::remove_dir_all("dir")?;
    std::env::set_current_dir(before)?;
    std::fs::remove_dir(PATH_TEST_ROOT)?;
    println!("relative paths ok");
    Ok(())
}

fn file_test() -> std::io::Result<()> {
    let bytes = b"a\xff\0b";
    let borrowed = std::ffi::OsStr::from_bytes(bytes);
    assert_eq!(borrowed.as_bytes(), bytes);
    let owned = std::ffi::OsString::from_vec(bytes.to_vec());
    assert_eq!(owned.as_os_str().as_bytes(), bytes);
    assert_eq!(owned.into_vec(), bytes.to_vec());

    let _ = std::fs::remove_file(FILE_TEST_PATH);
    let _ = std::fs::remove_file(FILE_TEST_RENAMED);
    let _ = std::fs::remove_dir(FILE_TEST_DIR);
    {
        let mut file = std::fs::File::create(FILE_TEST_PATH)?;
        file.write_all(b"abc")?;
    }
    let invalid = std::fs::OpenOptions::new()
        .read(true)
        .create(true)
        .open(FILE_TEST_PATH)
        .unwrap_err();
    assert_eq!(invalid.kind(), std::io::ErrorKind::InvalidInput);
    assert_eq!(std::fs::read(FILE_TEST_PATH)?, b"abc");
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
        std::fs::read_dir(FILE_TEST_RENAMED).unwrap_err().kind(),
        std::io::ErrorKind::NotADirectory
    );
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
    let before = std::env::current_dir()?;
    std::env::set_current_dir(RELATIVE_TEST_DIR)?;
    {
        let mut file = std::fs::File::create("std-relative.txt")?;
        file.write_all(b"abc")?;
        file.set_len(2)?;
        assert_eq!(file.metadata()?.len(), 2);
    }
    std::env::set_current_dir(before)?;
    assert_eq!(std::fs::read(RELATIVE_TEST_PATH)?, b"ab");
    std::fs::remove_file(RELATIVE_TEST_PATH)?;
    Ok(())
}

fn http_test(port: u16) -> std::io::Result<()> {
    let address: SocketAddr = format!("10.0.2.2:{port}").parse().unwrap();
    let resolved = ("10.0.2.2", port).to_socket_addrs()?.collect::<Vec<_>>();
    assert_eq!(resolved, [address]);
    let mut stream = TcpStream::connect_timeout(&address, Duration::from_secs(10))?;
    assert_eq!(stream.peer_addr()?, address);
    assert_eq!(
        stream.set_read_timeout(Some(Duration::ZERO)).unwrap_err().kind(),
        std::io::ErrorKind::InvalidInput
    );
    assert_eq!(
        stream.set_write_timeout(Some(Duration::ZERO)).unwrap_err().kind(),
        std::io::ErrorKind::InvalidInput
    );
    stream.set_read_timeout(Some(Duration::from_secs(10)))?;
    stream.write_all(b"GET / HTTP/1.0\r\n\r\n")?;
    let mut response = Vec::new();
    stream.read_to_end(&mut response)?;
    let header_end = response.windows(4).position(|part| part == b"\r\n\r\n").unwrap();
    assert!(response.starts_with(b"HTTP/1.0 200") || response.starts_with(b"HTTP/1.1 200"));
    assert_eq!(response.len() - header_end - 4, 200 * 1024);
    stream.shutdown(Shutdown::Both)?;
    println!("http ok {}", response.len() - header_end - 4);
    Ok(())
}

fn listen_test(port: u16) -> std::io::Result<()> {
    let listener = TcpListener::bind(("0.0.0.0", port))?;
    println!("listen ready {}", listener.local_addr()?.port());
    let mut stream = listener.incoming().next().unwrap()?;
    assert_eq!(stream.peer_addr().unwrap_err().kind(), std::io::ErrorKind::Unsupported);
    let mut request = [0u8; 18];
    stream.read_exact(&mut request)?;
    assert_eq!(&request, b"GET / HTTP/1.0\r\n\r\n");
    stream.write_all(b"HTTP/1.0 200 OK\r\nContent-Length: 5\r\n\r\nhello")?;
    stream.shutdown(Shutdown::Both)?;
    println!("listen ok");
    Ok(())
}

fn timeout_test() -> std::io::Result<()> {
    let address = SocketAddr::from(([127, 0, 0, 1], 80));
    assert_eq!(
        TcpStream::connect_timeout(&address, Duration::ZERO).unwrap_err().kind(),
        std::io::ErrorKind::InvalidInput
    );
    for name in ["bad..name", "localhost."] {
        assert_eq!(
            (name, 80).to_socket_addrs().unwrap_err().kind(),
            std::io::ErrorKind::Unsupported
        );
    }
    let socket = UdpSocket::bind("0.0.0.0:0")?;
    assert_eq!(
        socket.set_read_timeout(Some(Duration::ZERO)).unwrap_err().kind(),
        std::io::ErrorKind::InvalidInput
    );
    assert_eq!(
        socket.set_write_timeout(Some(Duration::ZERO)).unwrap_err().kind(),
        std::io::ErrorKind::InvalidInput
    );
    socket.set_read_timeout(Some(Duration::from_millis(1)))?;
    assert_eq!(socket.read_timeout()?, Some(Duration::from_millis(1)));
    socket.set_nonblocking(true)?;
    assert_eq!(socket.recv(&mut [0; 1]).unwrap_err().kind(), std::io::ErrorKind::WouldBlock);
    socket.set_nonblocking(false)?;
    assert_eq!(socket.recv(&mut [0; 1]).unwrap_err().kind(), std::io::ErrorKind::TimedOut);
    socket.set_write_timeout(None)?;
    assert_eq!(socket.write_timeout()?, None);
    println!("timeouts ok");
    Ok(())
}

fn thread_test() -> std::io::Result<()> {
    const THREADS: usize = 8;
    static COUNTER: AtomicUsize = AtomicUsize::new(0);
    let counter = Arc::new(Mutex::new(0usize));
    let mut handles = Vec::new();
    for index in 0..THREADS {
        let counter = Arc::clone(&counter);
        handles.push(std::thread::Builder::new()
            .stack_size(64 * 1024)
            .spawn(move || {
                THREAD_LOCAL_VALUE.with(|value| value.set(index));
                THREAD_LOCAL_DROP.with(|_| {});
                assert_eq!(THREAD_LOCAL_VALUE.with(|value| value.get()), index);
                *counter.lock().unwrap() += 1;
                COUNTER.fetch_add(1, Ordering::SeqCst);
            })
            .map_err(|error| std::io::Error::new(error.kind(), error.to_string()))?);
    }
    for handle in handles {
        handle.join().map_err(|_| std::io::Error::from(std::io::ErrorKind::Other))?;
    }
    assert_eq!(*counter.lock().unwrap(), THREADS);
    assert_eq!(COUNTER.load(Ordering::SeqCst), THREADS);
    assert_eq!(TLS_DROPS.load(Ordering::SeqCst), THREADS);

    let parallelism = std::thread::available_parallelism()?;
    let named = std::thread::Builder::new()
        .name("stdhello-named".to_string())
        .stack_size(64 * 1024)
        .spawn(move || {
            assert_eq!(std::thread::current().name(), Some("stdhello-named"));
            assert_eq!(std::thread::available_parallelism().unwrap(), parallelism);
        })?;
    assert_eq!(named.thread().name(), Some("stdhello-named"));
    named.join().expect("named worker panicked");

    let detached = Arc::new(AtomicUsize::new(0));
    for _ in 0..THREADS {
        let detached = Arc::clone(&detached);
        let handle = std::thread::Builder::new()
            .stack_size(64 * 1024)
            .spawn(move || {
                detached.fetch_add(1, Ordering::SeqCst);
            })
            .map_err(|error| std::io::Error::new(error.kind(), error.to_string()))?;
        drop(handle);
    }
    for _ in 0..1000 {
        if detached.load(Ordering::SeqCst) == THREADS {
            break;
        }
        std::thread::sleep(Duration::from_millis(1));
    }
    assert_eq!(detached.load(Ordering::SeqCst), THREADS);
    println!("threads ok");
    Ok(())
}

fn sync_test() -> std::io::Result<()> {
    static ONCE_COUNT: AtomicUsize = AtomicUsize::new(0);
    let once = Arc::new(Once::new());
    let pair = Arc::new((Mutex::new(false), Condvar::new()));
    let mut handles = Vec::new();
    let waiter = Arc::clone(&pair);
    handles.push(std::thread::spawn(move || {
        let (lock, changed) = &*waiter;
        let mut ready = lock.lock().unwrap();
        while !*ready {
            ready = changed.wait(ready).unwrap();
        }
    }));
    for _ in 0..4 {
        let once = Arc::clone(&once);
        let pair = Arc::clone(&pair);
        handles.push(std::thread::spawn(move || {
            once.call_once(|| {
                ONCE_COUNT.fetch_add(1, Ordering::SeqCst);
            });
            let (lock, changed) = &*pair;
            let mut ready = lock.lock().unwrap();
            *ready = true;
            changed.notify_one();
        }));
    }
    for handle in handles {
        handle.join().map_err(|_| std::io::Error::from(std::io::ErrorKind::Other))?;
    }
    assert_eq!(ONCE_COUNT.load(Ordering::SeqCst), 1);
    let value = Arc::new(RwLock::new(0usize));
    let mut handles = Vec::new();
    for index in 1..=4 {
        let value = Arc::clone(&value);
        handles.push(std::thread::spawn(move || {
            *value.write().unwrap() += index;
        }));
    }
    for handle in handles {
        handle.join().map_err(|_| std::io::Error::from(std::io::ErrorKind::Other))?;
    }
    assert_eq!(*value.read().unwrap(), 10);
    println!("sync ok");
    Ok(())
}

#[inline(never)]
fn stack_growth_recursion(depth: usize) -> usize {
    let mut frame = [depth as u8; 256];
    for (index, byte) in frame.iter_mut().enumerate() {
        *byte = (depth + index) as u8;
    }
    let value = unsafe { core::ptr::read_volatile(frame.as_ptr()) } as usize;
    if depth == 0 {
        value
    } else {
        value.wrapping_add(stack_growth_recursion(depth - 1))
    }
}

fn stack_growth_test() -> std::io::Result<()> {
    let handle = std::thread::Builder::new()
        .stack_size(64 * 1024)
        .spawn(|| {
            assert_ne!(stack_growth_recursion(96), 0);
        })
        .map_err(|error| std::io::Error::new(error.kind(), error.to_string()))?;
    handle.join().map_err(|_| std::io::Error::from(std::io::ErrorKind::Other))?;

    let finished = Arc::new(AtomicUsize::new(0));
    let thread_finished = Arc::clone(&finished);
    let handle = std::thread::Builder::new()
        .stack_size(64 * 1024)
        .spawn(move || {
            assert_ne!(stack_growth_recursion(96), 0);
            thread_finished.store(1, Ordering::SeqCst);
        })
        .map_err(|error| std::io::Error::new(error.kind(), error.to_string()))?;
    drop(handle);
    for _ in 0..1000 {
        if finished.load(Ordering::SeqCst) == 1 {
            break;
        }
        std::thread::sleep(Duration::from_millis(1));
    }
    assert_eq!(finished.load(Ordering::SeqCst), 1);
    println!("stack growth ok");
    Ok(())
}

fn thread_stress_test() -> std::io::Result<()> {
    const THREADS: usize = 200;
    static COUNT: AtomicUsize = AtomicUsize::new(0);
    let mut handles = Vec::with_capacity(THREADS);
    for _ in 0..THREADS {
        handles.push(std::thread::Builder::new()
            .stack_size(64 * 1024)
            .spawn(|| {
                STRESS_VALUE.with(|value| value.set(1));
                assert_eq!(STRESS_VALUE.with(|value| value.get()), 1);
                COUNT.fetch_add(1, Ordering::SeqCst);
            })
            .map_err(|error| std::io::Error::new(error.kind(), error.to_string()))?);
    }
    for handle in handles {
        handle.join().map_err(|_| std::io::Error::from(std::io::ErrorKind::Other))?;
    }
    assert_eq!(COUNT.load(Ordering::SeqCst), THREADS);
    println!("thread stress ok");
    Ok(())
}

fn thread_exit_test() {
    for _ in 0..4 {
        let handle = std::thread::spawn(|| loop {
            std::thread::sleep(Duration::from_millis(10));
        });
        drop(handle);
    }
    println!("thread exit ok");
}

fn catch_unwind_test() {
    CATCH_DROPS.store(0, Ordering::SeqCst);
    let result = std::panic::catch_unwind(|| {
        let _guard = CatchDrop;
        panic!("catch-unwind payload");
    });
    let payload = result.expect_err("catch_unwind did not catch the panic");
    assert_eq!(
        payload.downcast_ref::<&str>().copied(),
        Some("catch-unwind payload")
    );
    assert_eq!(CATCH_DROPS.load(Ordering::SeqCst), 1);
    println!("catch unwind ok");
}

fn thread_panic_join_test() {
    let drops_before = TLS_DROPS.load(Ordering::SeqCst);
    let handle = std::thread::spawn(|| -> usize {
        THREAD_LOCAL_DROP.with(|_| {});
        panic!("thread join payload {}", 42);
    });
    let payload = handle.join().expect_err("joined thread did not panic");
    let message = if let Some(message) = payload.downcast_ref::<String>() {
        message.as_str()
    } else if let Some(message) = payload.downcast_ref::<&str>() {
        *message
    } else {
        panic!("thread panic payload has an unexpected type");
    };
    assert_eq!(message, "thread join payload 42");
    assert_eq!(TLS_DROPS.load(Ordering::SeqCst), drops_before + 1);
    println!("thread panic join ok");
}

fn uncaught_thread_panic_test() {
    struct NotifyOnDrop(Arc<AtomicUsize>);

    impl Drop for NotifyOnDrop {
        fn drop(&mut self) {
            self.0.store(1, Ordering::SeqCst);
        }
    }

    let unwound = Arc::new(AtomicUsize::new(0));
    let thread_unwound = Arc::clone(&unwound);
    let handle = std::thread::spawn(move || {
        let _guard = NotifyOnDrop(thread_unwound);
        panic!("detached thread panic");
    });
    drop(handle);
    for _ in 0..1000 {
        if unwound.load(Ordering::SeqCst) == 1 {
            break;
        }
        std::thread::sleep(Duration::from_millis(1));
    }
    assert_eq!(unwound.load(Ordering::SeqCst), 1);
    std::thread::sleep(Duration::from_millis(10));
    println!("uncaught thread panic survived");
}

fn ipv6_test() -> std::io::Result<()> {
    let peer = ("ipv6.test", 18081).to_socket_addrs()?.next().unwrap();
    assert_eq!(peer, "[fe80::2]:18081".parse().unwrap());
    let timeout = Duration::from_secs(6);
    let udp = UdpSocket::bind("[::]:0")?;
    udp.set_write_timeout(Some(timeout))?;
    udp.set_read_timeout(Some(timeout))?;
    udp.connect(peer)?;
    assert_eq!(udp.send(b"udp-six")?, 7);
    let mut data = [0; 32];
    let (size, from) = udp.recv_from(&mut data)?;
    assert_eq!(from, peer);
    assert_eq!(&data[..size], b"six-udp");
    println!("udp6 ok");
    let mut client = TcpStream::connect_timeout(&peer, timeout)?;
    client.set_read_timeout(Some(timeout))?;
    client.write_all(b"client-six")?;
    client.read_exact(&mut data[..10])?;
    assert_eq!(&data[..10], b"six-client");
    println!("client6 ok");
    let listener = TcpListener::bind("[::]:18082")?;
    udp.send(b"listening")?;
    let (mut stream, remote) = listener.accept()?;
    assert_eq!(remote, "[fe80::2]:18083".parse().unwrap());
    assert_eq!(stream.peer_addr()?, remote);
    stream.set_read_timeout(Some(timeout))?;
    stream.read_exact(&mut data[..10])?;
    assert_eq!(&data[..10], b"server-six");
    stream.write_all(b"six-server")?;
    let size = udp.recv(&mut data)?;
    assert_eq!(&data[..size], b"confirmed");
    println!("ipv6 payloads ok");
    Ok(())
}

fn udp_test(destination: SocketAddr) -> std::io::Result<()> {
    let socket = UdpSocket::bind("0.0.0.0:0")?;
    socket.set_read_timeout(Some(Duration::from_secs(10)))?;
    assert_eq!(socket.send_to(b"ping", &destination)?, 4);
    let mut answer = [0u8; 32];
    let (count, peer) = socket.recv_from(&mut answer)?;
    assert_eq!(peer, destination);
    assert_eq!(&answer[..count], b"pong");
    println!("udp ok");
    Ok(())
}

fn folder_test() -> std::io::Result<()> {
    let _ = std::fs::remove_dir_all(FOLDER_TEST_DIR);
    let nested = format!("{FOLDER_TEST_DIR}/one/two");
    std::fs::create_dir_all(&nested)?;
    let count = if cfg!(target_arch = "arm") { 3 } else { 100 };
    for index in 0..count {
        std::fs::write(format!("{FOLDER_TEST_DIR}/file-{index}"), [index as u8])?;
    }
    let mut names = Vec::new();
    let mut directories = 0;
    for entry in std::fs::read_dir(FOLDER_TEST_DIR)? {
        let entry = entry?;
        let metadata = entry.metadata()?;
        if entry.file_type()?.is_dir() {
            directories += 1;
        } else {
            assert_eq!(metadata.len(), 1);
            names.push(entry.file_name());
        }
    }
    assert_eq!(directories, 1);
    assert_eq!(names.len(), count);
    assert!(names.contains(&std::ffi::OsString::from("file-0")));
    assert!(names.contains(&std::ffi::OsString::from(format!("file-{}", count - 1))));
    assert!(std::fs::read_dir(&nested)?.next().is_none());
    std::fs::remove_dir_all(FOLDER_TEST_DIR)?;
    assert!(!std::fs::exists(FOLDER_TEST_DIR)?);
    println!("folder ok {count}");
    Ok(())
}

fn file_timing() -> std::io::Result<()> {
    let directory = if cfg!(target_arch = "arm") { "/usb/std-timing" } else { "/std-timing" };
    let _ = std::fs::remove_dir_all(directory);
    std::fs::create_dir(directory)?;
    let prefix = format!("{directory}/");
    let mut paths = Vec::new();
    let start = std::time::Instant::now();
    for index in 0..100 {
        let path = format!("{prefix}{index}");
        std::fs::File::create(&path).map_err(|error| {
            std::io::Error::new(error.kind(), format!("create {path}: {error}"))
        })?;
        paths.push(path);
    }
    let created = start.elapsed();
    let start = std::time::Instant::now();
    for (index, path) in paths.iter().enumerate() {
        let mut file = std::fs::OpenOptions::new().write(true).open(path).map_err(|error| {
            std::io::Error::new(error.kind(), format!("open {path}: {error}"))
        })?;
        file.write_all(&[index as u8]).map_err(|error| {
            std::io::Error::new(error.kind(), format!("write {path}: {error}"))
        })?;
    }
    let written = start.elapsed();
    let start = std::time::Instant::now();
    for path in &paths {
        std::fs::remove_file(path).map_err(|error| {
            std::io::Error::new(error.kind(), format!("delete {path}: {error}"))
        })?;
    }
    let deleted = start.elapsed();
    std::fs::remove_dir(directory)?;
    println!(
        "timing create-us={} write-us={} delete-us={} total-us={}",
        created.as_micros() / 100,
        written.as_micros() / 100,
        deleted.as_micros() / 100,
        (created + written + deleted).as_micros() / 100,
    );
    Ok(())
}

fn process_test() -> std::io::Result<()> {
    let executable = SELF_PATH;
    let before = std::env::current_dir()?;
    let status = Command::new(&executable)
        .arg("child-test")
        .arg("one")
        .arg("two")
        .env("STD_TEST_VALUE", "present")
        .current_dir(RELATIVE_TEST_DIR)
        .status()?;
    assert_eq!(status.code(), Some(0));
    assert_eq!(std::env::current_dir()?, before);
    let text = std::fs::read_to_string(CHILD_TEST_PATH)?;
    assert!(text.contains("one") && text.contains("two") && text.contains("value=present"));
    assert!(text.contains(&format!("cwd={}", RELATIVE_TEST_DIR)));
    let status = Command::new(&executable)
        .arg("child-test")
        .env_clear()
        .status()?;
    assert_eq!(status.code(), Some(0));
    let text = std::fs::read_to_string(CHILD_TEST_PATH)?;
    assert!(text.contains("value=missing"));
    let status = Command::new(&executable).arg("fail-child").status()?;
    assert_eq!(status.code(), Some(7));
    assert_eq!(status.to_string(), "exit status: 7");
    let status = Command::new(&executable).arg("negative-child").status()?;
    assert_eq!(status.code(), Some(-4));
    assert_eq!(status.to_string(), "exit status: -4");
    let mut child = Command::new(&executable).arg("child-test").spawn()?;
    let status = loop {
        if let Some(status) = child.try_wait()? {
            break status;
        }
        std::thread::yield_now();
    };
    assert_eq!(status.code(), Some(0));
    assert_eq!(child.try_wait()?.unwrap().code(), Some(0));
    let output = Command::new(&executable).arg("large-output").output()?;
    assert_eq!(output.status.code(), Some(0));
    assert_eq!(output.stdout.len(), 200 * 1024);
    assert_eq!(output.stderr.len(), 200 * 1024);
    let child = Command::new(&executable)
        .arg("large-output")
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()?;
    let output = child.wait_with_output()?;
    assert_eq!(output.stdout.len(), 200 * 1024);
    assert_eq!(output.stderr.len(), 200 * 1024);
    let status = Command::new(&executable)
        .arg("fail-child")
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()?;
    assert_eq!(status.code(), Some(7));
    std::fs::write(STREAM_INPUT_PATH, b"stream input")?;
    let input = std::fs::File::open(STREAM_INPUT_PATH)?;
    let output_file = std::fs::File::create(STREAM_OUTPUT_PATH)?;
    let status = Command::new(&executable)
        .arg("copy-input")
        .stdin(Stdio::from(input))
        .stdout(Stdio::from(output_file))
        .status()?;
    assert_eq!(status.code(), Some(0));
    assert_eq!(std::fs::read(STREAM_OUTPUT_PATH)?, b"stream input");
    let mut child = Command::new(&executable)
        .arg("copy-input")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()?;
    child.stdin.take().unwrap().write_all(b"pipe input")?;
    let output = child.wait_with_output()?;
    assert_eq!(output.status.code(), Some(0));
    assert_eq!(output.stdout, b"pipe input");

    let input = vec![b'z'; 200 * 1024];
    let (reader, writer) = std::io::pipe()?;
    let mut feeder = Command::new(&executable)
        .arg("feed-input")
        .stdout(Stdio::from(writer))
        .stderr(Stdio::null())
        .spawn()?;
    let child = Command::new(&executable)
        .arg("copy-input")
        .stdin(Stdio::from(reader))
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()?;
    let output = child.wait_with_output()?;
    assert_eq!(output.status.code(), Some(0));
    assert_eq!(output.stdout, input);
    assert!(output.stderr.is_empty());
    assert_eq!(feeder.wait()?.code(), Some(0));

    let mut child = Command::new(&executable)
        .arg("context-pipe")
        .env("STD_TEST_VALUE", "present")
        .current_dir(RELATIVE_TEST_DIR)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()?;
    child.stdin.take().unwrap().write_all(b"context input")?;
    let output = child.wait_with_output()?;
    assert_eq!(output.status.code(), Some(0));
    let text = String::from_utf8(output.stdout).unwrap();
    assert!(text.contains("value=present"));
    assert!(text.contains(&format!("cwd={}", RELATIVE_TEST_DIR)));
    assert!(text.contains("input=context input"));
    assert!(output.stderr.is_empty());

    let mut child = Command::new(&executable)
        .arg("early-child")
        .stdin(Stdio::piped())
        .spawn()?;
    let mut stdin = child.stdin.take().unwrap();
    child.wait()?;
    let error = stdin.write(b"late").unwrap_err();
    assert_eq!(error.kind(), std::io::ErrorKind::BrokenPipe);

    let (reader, mut writer) = std::io::pipe()?;
    drop(reader);
    let error = writer.write(b"x").unwrap_err();
    assert_eq!(error.kind(), std::io::ErrorKind::BrokenPipe);

    let (mut reader, mut writer) = std::io::pipe()?;
    writer.write_all(b"buffered")?;
    drop(writer);
    let mut drained = Vec::new();
    reader.read_to_end(&mut drained)?;
    assert_eq!(drained, b"buffered");

    let (mut reader, writer) = std::io::pipe()?;
    let mut child = Command::new(&executable)
        .arg("large-output")
        .stdout(Stdio::from(writer))
        .stderr(Stdio::null())
        .spawn()?;
    let mut transferred = Vec::new();
    reader.read_to_end(&mut transferred)?;
    assert_eq!(child.wait()?.code(), Some(0));
    assert_eq!(transferred.len(), 200 * 1024);
    println!("pipes ok");
    std::fs::remove_file(STREAM_INPUT_PATH)?;
    std::fs::remove_file(STREAM_OUTPUT_PATH)?;
    println!("process ok");
    Ok(())
}

fn hashmap_test() {
    let mut map = HashMap::new();
    map.insert("alpha", 1);
    map.insert("beta", 2);
    assert_eq!(map.get("alpha"), Some(&1));
    assert_eq!(map.get("beta"), Some(&2));

    fn hashes() -> [u64; 2] {
        let state = RandomState::new();
        ["alpha", "beta"].map(|key| state.hash_one(key))
    }
    let first = std::thread::spawn(hashes).join().unwrap();
    let second = std::thread::spawn(hashes).join().unwrap();
    assert_ne!(first, second);
    println!("hashmap ok");
}

fn main() {
    if std::env::args().nth(1).as_deref() == Some("fail-child") {
        std::process::exit(7);
    }
    if std::env::args().nth(1).as_deref() == Some("negative-child") {
        std::process::exit(-4);
    }
    if std::env::args().nth(1).as_deref() == Some("large-output") {
        std::io::stdout().write_all(&vec![b'o'; 200 * 1024]).unwrap();
        std::io::stderr().write_all(&vec![b'e'; 200 * 1024]).unwrap();
        return;
    }
    if std::env::args().nth(1).as_deref() == Some("early-child") {
        return;
    }
    if std::env::args().nth(1).as_deref() == Some("context-pipe") {
        let mut input = Vec::new();
        std::io::stdin().read_to_end(&mut input).unwrap();
        let value = std::env::var("STD_TEST_VALUE").unwrap_or_else(|_| "missing".into());
        let cwd = std::env::current_dir().unwrap();
        println!("value={value};cwd={};input={}", cwd.display(), String::from_utf8_lossy(&input));
        return;
    }
    if std::env::args().nth(1).as_deref() == Some("copy-input") {
        let mut buffer = [0u8; 4096];
        loop {
            let count = std::io::stdin().read(&mut buffer).unwrap();
            if count == 0 {
                break;
            }
            std::io::stdout().write_all(&buffer[..count]).unwrap();
        }
        return;
    }
    if std::env::args().nth(1).as_deref() == Some("feed-input") {
        std::io::stdout().write_all(&vec![b'z'; 200 * 1024]).unwrap();
        return;
    }
    if std::env::args().nth(1).as_deref() == Some("show-cwd") {
        println!("cwd={}", std::env::current_dir().unwrap().display());
        return;
    }
    if std::env::args().nth(1).as_deref() == Some("show-exe") {
        println!("exe={}", std::env::current_exe().unwrap().display());
        return;
    }
    if std::env::args().nth(1).as_deref() == Some("child-test") {
        let args: Vec<String> = std::env::args().skip(2).collect();
        let value = std::env::var("STD_TEST_VALUE").unwrap_or_else(|_| "missing".into());
        let cwd = std::env::current_dir().unwrap();
        std::fs::write(
            CHILD_TEST_PATH,
            format!("args={args:?};value={value};cwd={}", cwd.display()),
        )
        .unwrap();
        return;
    }
    match std::env::args().nth(1).as_deref() {
        Some("dns-test") => {
            for (host, last) in [("normal.test", 10), ("cname.test", 20)] {
                let addresses: Vec<_> = (host, 8080).to_socket_addrs().unwrap().collect();
                assert_eq!(addresses, [SocketAddr::from(([192, 0, 2, last], 8080))]);
            }
            println!("dns ok");
            return;
        }
        Some("hashmap-test") => {
            hashmap_test();
            return;
        }
        Some("process-test") => {
            process_test().unwrap();
            return;
        }
        Some("folder-test") => {
            folder_test().unwrap();
            return;
        }
        Some("relative-path-test") => {
            relative_path_test().unwrap();
            return;
        }
        Some("file-timing") => {
            file_timing().unwrap();
            return;
        }
        Some("http-test") => {
            let port = std::env::args().nth(2).unwrap().parse().unwrap();
            http_test(port).unwrap();
            return;
        }
        Some("listen-test") => {
            let port = std::env::args().nth(2).map_or(8080, |s| s.parse().unwrap());
            listen_test(port).unwrap();
            return;
        }
        Some("upstream-test") => {
            upstream::run();
            return;
        }
        Some("thread-test") => {
            thread_test().unwrap();
            return;
        }
        Some("stack-growth-test") => {
            stack_growth_test().unwrap();
            return;
        }
        Some("thread-stress-test") => {
            thread_stress_test().unwrap();
            return;
        }
        Some("sync-test") => {
            sync_test().unwrap();
            return;
        }
        Some("thread-exit-test") => {
            thread_exit_test();
            return;
        }
        Some("catch-unwind-test") => {
            catch_unwind_test();
            return;
        }
        Some("thread-panic-join-test") => {
            thread_panic_join_test();
            return;
        }
        Some("uncaught-thread-panic-test") => {
            uncaught_thread_panic_test();
            return;
        }
        Some("ipv6-test") => {
            ipv6_test().unwrap();
            return;
        }
        Some("udp-test") => {
            let port = std::env::args().nth(2).unwrap().parse().unwrap();
            let ip = std::env::args().nth(3).unwrap_or_else(|| "10.0.2.2".into());
            udp_test(SocketAddr::new(ip.parse().unwrap(), port)).unwrap();
            return;
        }
        Some("timeout-test") => {
            timeout_test().unwrap();
            return;
        }
        _ => {}
    }
    let read_stdin = std::env::args().any(|arg| arg == "read-stdin");
    let time_test = std::env::args().any(|arg| arg == "time-test");
    let env_test = std::env::args().any(|arg| arg == "env-test");
    let files_test = std::env::args().any(|arg| arg == "files-test");
    let folder_test_requested = std::env::args().any(|arg| arg == "folder-test");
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
    if folder_test_requested {
        folder_test().unwrap();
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
