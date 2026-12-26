#![no_std]
#![no_main]

#[cfg(feature = "alloc")]
extern crate alloc;

#[cfg(not(feature = "alloc"))]
use core::panic::PanicInfo;

use mantos_sdk as sdk;
use core::sync::atomic::{AtomicUsize, Ordering};

#[cfg(feature = "alloc")]
mod heap;
#[cfg(feature = "alloc")]
mod pack;

const FILE_CAPACITY: usize = 65536;
// Supervisor-only memory and the unmapped gap between the image and the stack.
const KERNEL_ADDRESS: usize = 0x1000;
const GAP_ADDRESS: usize = 0x600000;

#[cfg(not(feature = "alloc"))]
#[panic_handler]
fn panic(_: &PanicInfo) -> ! {
    sdk::write_str("worker panic\n");
    sdk::exit(1)
}

static mut MARKER: [u8; 64] = [0; 64];
static mut IO_BUFFER: [u8; FILE_CAPACITY] = [0; FILE_CAPACITY];

#[repr(align(4096))]
struct DataPage([u8; 4096]);
static mut DATA_PAGE: DataPage = DataPage([0; 4096]);
#[repr(align(4096))]
struct ReadOnlyPage([u8; 4096]);
#[link_section = ".rodata"]
static READ_ONLY: ReadOnlyPage = ReadOnlyPage([0x4d; 4096]);

fn rejects_output(address: usize) -> bool {
    let path = b"/hello.txt\0";
    unsafe { sdk::raw::read_file(path.as_ptr(), address as *mut u8) == -2 }
}

fn connect_error(error: sdk::tcp::ConnectError) -> u64 {
    sdk::write_str("connect: ");
    sdk::write_str(error.message());
    sdk::write_str("\n");
    1
}

fn argument_text(index: usize, output: &mut [u8]) -> Option<&str> {
    let length = sdk::argument(index, output)?;
    if length == output.len() {
        return None;
    }
    core::str::from_utf8(&output[..length]).ok()
}

fn write_number(mut value: u64) {
    let mut output = [0u8; 20];
    let mut at = output.len();
    loop {
        at -= 1;
        output[at] = b'0' + (value % 10) as u8;
        value /= 10;
        if value == 0 {
            break;
        }
    }
    sdk::write_bytes(&output[at..]);
}

fn connect_mode() -> u64 {
    let count = sdk::argument_count();
    if !(3..=4).contains(&count) {
        sdk::write_str("usage: worker connect HOST PORT [COUNT]\n");
        return 1;
    }
    let mut host_buffer = [0u8; 256];
    let mut port_buffer = [0u8; 8];
    let (Some(host), Some(port_text)) = (
        argument_text(1, &mut host_buffer),
        argument_text(2, &mut port_buffer),
    ) else {
        return 1;
    };
    let Ok(port) = port_text.parse::<u16>() else {
        return 1;
    };
    let fd = match sdk::tcp::open(host, port) {
        Ok(fd) => fd,
        Err(error) => return connect_error(error),
    };
    let amount = if count == 4 {
        let mut buffer = [0u8; 16];
        let Some(text) = argument_text(3, &mut buffer) else {
            sdk::close(fd);
            return 1;
        };
        let Ok(amount) = text.parse::<usize>() else {
            sdk::close(fd);
            return 1;
        };
        amount
    } else {
        0
    };
    if amount == 0 {
        let line = b"hello from worker\n";
        loop {
            let sent = sdk::send(fd, line);
            if sent == line.len() as i64 {
                break;
            }
            if sent < 0 && sent != sdk::CONNECT_WOULD_BLOCK {
                sdk::close(fd);
                return 1;
            }
            sdk::wait_event(10);
        }
        let mut buffer = [0u8; 2048];
        loop {
            match sdk::recv(fd, &mut buffer) {
                0 => break,
                length if length > 0 => sdk::write_bytes(&buffer[..length as usize]),
                sdk::CONNECT_WOULD_BLOCK => {
                    sdk::wait_event(10);
                }
                _ => {
                    sdk::close(fd);
                    return 1;
                }
            }
        }
        sdk::close(fd);
        return 0;
    }

    let mut sent = 0usize;
    let mut received = 0usize;
    let mut send_sum = 0x811c_9dc5u32;
    let mut receive_sum = send_sum;
    let mut send_buffer = [0u8; 2048];
    let mut receive_buffer = [0u8; 2048];
    while received < amount {
        if sent < amount {
            let length = (amount - sent).min(send_buffer.len());
            for (index, byte) in send_buffer[..length].iter_mut().enumerate() {
                *byte = ((sent + index) as u8).wrapping_mul(37).wrapping_add(11);
            }
            match sdk::send(fd, &send_buffer[..length]) {
                result if result > 0 => {
                    let result = result as usize;
                    for byte in &send_buffer[..result] {
                        send_sum = (send_sum ^ u32::from(*byte)).wrapping_mul(0x0100_0193);
                    }
                    sent += result;
                }
                sdk::CONNECT_WOULD_BLOCK => {}
                _ => {
                    sdk::close(fd);
                    return 1;
                }
            }
        }
        match sdk::recv(fd, &mut receive_buffer) {
            result if result > 0 => {
                let result = result as usize;
                for byte in &receive_buffer[..result] {
                    receive_sum = (receive_sum ^ u32::from(*byte)).wrapping_mul(0x0100_0193);
                }
                received += result;
            }
            0 => break,
            sdk::CONNECT_WOULD_BLOCK => {}
            _ => {
                sdk::close(fd);
                return 1;
            }
        }
        sdk::wait_event(1);
    }
    sdk::write_str("sent=");
    write_number(sent as u64);
    sdk::write_str(" received=");
    write_number(received as u64);
    sdk::write_str(" send-checksum=");
    write_number(u64::from(send_sum));
    sdk::write_str(" receive-checksum=");
    write_number(u64::from(receive_sum));
    sdk::write_str(if sent == amount && received == amount && send_sum == receive_sum {
        " match=yes\n"
    } else {
        " match=no\n"
    });
    sdk::close(fd);
    u64::from(sent != amount || received != amount || send_sum != receive_sum)
}

fn clock_mode() -> u64 {
    let mut buffer = [0u8; 16];
    let seconds = argument_text(1, &mut buffer)
        .and_then(|text| text.parse::<u64>().ok())
        .unwrap_or(30);
    let start_ticks = sdk::ticks();
    let start = sdk::clock_us();
    let end = start.saturating_add(seconds.saturating_mul(1_000_000));
    while sdk::clock_us() < end {
        sdk::wait_event(10);
    }
    let micros = sdk::clock_us().wrapping_sub(start);
    let ticks = sdk::ticks().wrapping_sub(start_ticks);
    sdk::write_str("clock-us=");
    write_number(micros);
    sdk::write_str(" ticks=");
    write_number(ticks);
    sdk::write_str("\n");
    0
}

/// How far the clock gets while a large file is written.
fn write_mode(keep: bool) -> u64 {
    const SIZE: usize = 4 * 1024 * 1024;
    let base = sdk::memory_map(SIZE);
    if base <= 0 {
        return 1;
    }
    let data = unsafe { core::slice::from_raw_parts_mut(base as *mut u8, SIZE) };
    data.fill(37);
    let start = sdk::ticks();
    let path = if keep { "/tmp/large.bin" } else { "/large.bin" };
    let written = sdk::write_file(path, data);
    let ticks = sdk::ticks() - start;
    let removed = keep || sdk::delete_file(path);
    sdk::write_str("write-ticks=");
    write_number(ticks);
    sdk::write_str("\n");
    u64::from(!written || !removed)
}

fn write_worker_status(pid: u32, status: &str) {
    let mut output = [0u8; 64];
    output[..7].copy_from_slice(b"worker ");
    let mut length = 7;
    for index in 0..8 {
        let shift = (7 - index) * 4;
        let value = ((pid >> shift) & 0xf) as u8;
        output[length] = if value < 10 {
            b'0' + value
        } else {
            b'a' + value - 10
        };
        length += 1;
    }
    let status_bytes = status.as_bytes();
    let count = core::cmp::min(status_bytes.len(), output.len() - length);
    output[length..length + count].copy_from_slice(&status_bytes[..count]);
    length += count;
    sdk::write_bytes(&output[..length]);
}

#[inline(never)]
fn check_stack_depth(depth: usize) -> bool {
    if depth == 0 {
        return true;
    }
    let mut bytes = [0u8; 8192];
    for (index, byte) in bytes.iter_mut().enumerate().step_by(256) {
        unsafe {
            core::ptr::write_volatile(byte, (depth as u8).wrapping_add(index as u8));
        }
    }
    if !check_stack_depth(depth - 1) {
        return false;
    }
    for (index, byte) in bytes.iter().enumerate().step_by(256) {
        if unsafe { core::ptr::read_volatile(byte) } != (depth as u8).wrapping_add(index as u8) {
            return false;
        }
    }
    true
}

#[inline(never)]
#[allow(unconditional_recursion)] // The overflow is what is tested.
fn overflow_stack() -> bool {
    let mut byte = 0u8;
    unsafe { core::ptr::write_volatile(&mut byte, 1) };
    let result = overflow_stack();
    unsafe { core::ptr::read_volatile(&byte) };
    result
}

#[inline(never)]
fn code_target() {}

fn jump(address: usize) {
    let function: extern "C" fn() = unsafe { core::mem::transmute(address) };
    function();
}

fn ignored(mode: &str) -> u64 {
    sdk::write_str("worker ");
    sdk::write_str(mode);
    sdk::write_str(" was ignored\n");
    1
}

fn execute_data_mode() -> u64 {
    let address = unsafe { core::ptr::addr_of_mut!(DATA_PAGE.0) } as usize;
    jump(address);
    ignored("execute-data")
}

fn execute_stack_mode() -> u64 {
    let stack_data = 0u32;
    jump(&stack_data as *const u32 as usize);
    ignored("execute-stack")
}

fn execute_heap_mode() -> u64 {
    let address = sdk::memory_map(4096);
    if address <= 0 {
        return 1;
    }
    jump(address as usize);
    ignored("execute-heap")
}

fn write_code_mode() -> u64 {
    unsafe { core::ptr::write_volatile(code_target as *const () as usize as *mut u8, 0) };
    ignored("write-code")
}

fn write_rodata_mode() -> u64 {
    unsafe { core::ptr::write_volatile(READ_ONLY.0.as_ptr() as *mut u8, 0) };
    ignored("write-rodata")
}

fn verify_mode() -> u64 {
    let mut path_buffer = [0u8; 512];
    let mut count_buffer = [0u8; 32];
    let mut checksum_buffer = [0u8; 16];
    let (Some(path), Some(count), Some(checksum)) = (
        argument_text(1, &mut path_buffer),
        argument_text(2, &mut count_buffer),
        argument_text(3, &mut checksum_buffer),
    ) else {
        return 1;
    };
    let (Ok(count), Ok(expected)) = (count.parse::<usize>(), checksum.parse::<u32>()) else {
        return 1;
    };
    let base = sdk::memory_map(count.max(65536));
    if base <= 0 {
        return 1;
    }
    let data = unsafe { core::slice::from_raw_parts_mut(base as *mut u8, count.max(65536)) };
    let mut offset = 0usize;
    let mut sum = 0x811c_9dc5u32;
    while offset < count {
        let amount = (count - offset).min(2048);
        let Some(read) = sdk::read_file_range(path, offset as u64, &mut data[..amount]) else {
            break;
        };
        if read == 0 || read > amount {
            break;
        }
        for byte in &data[..read] {
            sum = (sum ^ u32::from(*byte)).wrapping_mul(0x0100_0193);
        }
        offset += read;
    }
    let _ = sdk::memory_unmap(base as usize, count.max(65536));
    let ok = offset == count && sum == expected;
    sdk::write_str(if ok { "verify-ok\n" } else { "verify-failed\n" });
    u64::from(!ok)
}

static THREAD_COUNTER: sdk::thread::Mutex<usize> = sdk::thread::Mutex::new(0);

static RACE_ADDRESS: AtomicUsize = AtomicUsize::new(0);
static RACE_STATE: AtomicUsize = AtomicUsize::new(0);
static RACE_STOP: AtomicUsize = AtomicUsize::new(0);
static RACE_SUCCESS: AtomicUsize = AtomicUsize::new(0);
static PIPE_RESULTS: [AtomicUsize; 2] = [AtomicUsize::new(0), AtomicUsize::new(0)];
static WAIT_RESULTS: [AtomicUsize; 2] = [AtomicUsize::new(0), AtomicUsize::new(0)];
static WAIT_PIDS: [AtomicUsize; 2] = [AtomicUsize::new(0), AtomicUsize::new(0)];
static MESSAGE_RESULTS: [AtomicUsize; 4] = [
    AtomicUsize::new(0),
    AtomicUsize::new(0),
    AtomicUsize::new(0),
    AtomicUsize::new(0),
];
static UDP_FDS: [AtomicUsize; 2] = [AtomicUsize::new(0), AtomicUsize::new(0)];
static UDP_WAITING: AtomicUsize = AtomicUsize::new(0);

extern "C" fn thread_worker(_: usize) {
    // The thread pointer must work from the first instruction on.
    let pointer = sdk::thread::pointer();
    if pointer == 0 || unsafe { (pointer as *const usize).read_volatile() } != pointer {
        return;
    }
    #[cfg(feature = "alloc")]
    {
        let mut data = alloc::vec![0u8; 128];
        data[0] = 0x5a;
    }
    #[cfg(not(feature = "alloc"))]
    {
        let base = sdk::memory_map(4096);
        if base > 0 {
            unsafe { (base as *mut u8).write(0x5a) };
            let _ = sdk::memory_unmap(base as usize, 4096);
        }
    }
    let mut counter = THREAD_COUNTER.lock();
    *counter += 1000;
}

extern "C" fn fault_worker(_: usize) {
    unsafe { core::ptr::read_volatile(KERNEL_ADDRESS as *const u8) };
}

#[inline(never)]
fn overflow_frame(depth: usize) -> usize {
    let mut bytes = [0u8; 512];
    for (index, byte) in bytes.iter_mut().enumerate() {
        unsafe { core::ptr::write_volatile(byte, index as u8) };
    }
    let result = overflow_frame(depth.wrapping_add(1));
    let mut sum = result;
    for byte in bytes {
        sum = sum.wrapping_add(unsafe { core::ptr::read_volatile(&byte) } as usize);
    }
    core::hint::black_box(sum)
}

extern "C" fn stack_overflow_worker(_: usize) {
    let result = overflow_frame(0);
    core::hint::black_box(result);
}

extern "C" fn exit_worker(_: usize) {
    sdk::exit(7);
}

extern "C" fn pipe_reader(argument: usize) {
    let index = argument;
    let mut byte = [0u8; 1];
    let result = sdk::read_stdin(&mut byte, true);
    let value = if result == 1 && byte[0] == b'x' {
        1
    } else if result == 0 {
        2
    } else {
        3
    };
    PIPE_RESULTS[index].store(value, Ordering::SeqCst);
}

extern "C" fn pipe_writer(_: usize) {
    sdk::wait_event(20);
    sdk::write_bytes(b"x");
}

fn pipe_reader_mode() -> u64 {
    let first = match sdk::thread::spawn(pipe_reader, 0, 4096) {
        Ok(thread) => thread,
        Err(_) => return 1,
    };
    let second = match sdk::thread::spawn(pipe_reader, 1, 4096) {
        Ok(thread) => thread,
        Err(_) => return 1,
    };
    let first_result = first.join();
    let second_result = second.join();
    let mut results = [
        PIPE_RESULTS[0].load(Ordering::SeqCst),
        PIPE_RESULTS[1].load(Ordering::SeqCst),
    ];
    results.sort();
    if first_result.is_ok() && second_result.is_ok() && results == [1, 2] {
        0
    } else {
        1
    }
}

fn pipe_mode() -> u64 {
    let Some((read, write)) = sdk::pipe_create() else { return 1 };
    let reader = match sdk::run_stream(
        "/bin/worker",
        &["pipe-reader"],
        sdk::Stream::Pipe(read),
        sdk::Stream::Console,
        0,
    ) {
        Ok(info) => info,
        Err(_) => return 1,
    };
    let writer = match sdk::run_stream(
        "/bin/worker",
        &["pipe-writer"],
        sdk::Stream::Console,
        sdk::Stream::Pipe(write),
        0,
    ) {
        Ok(info) => info,
        Err(_) => {
            let _ = sdk::pipe_close(write);
            let _ = sdk::pipe_close(read);
            let _ = sdk::wait(reader.pid);
            return 1;
        }
    };
    let writer_status = sdk::wait(writer.pid);
    let reader_status = sdk::wait(reader.pid);
    if writer_status == 0 && reader_status == 0 {
        sdk::write_str("pipe-threads-ok\n");
        0
    } else {
        sdk::write_str("pipe-threads-failed\n");
        1
    }
}

extern "C" fn wait_child(argument: usize) {
    let index = argument;
    let pid = WAIT_PIDS[index].load(Ordering::SeqCst) as u32;
    let status = sdk::wait(pid);
    WAIT_RESULTS[index].store((status + 100) as usize, Ordering::SeqCst);
}

fn wait_threads_mode() -> u64 {
    let first = sdk::run("/bin/worker");
    let second = sdk::run("/bin/worker");
    if first <= 0 || second <= 0 {
        return 1;
    }
    WAIT_PIDS[0].store(first as usize, Ordering::SeqCst);
    WAIT_PIDS[1].store(second as usize, Ordering::SeqCst);
    let one = match sdk::thread::spawn(wait_child, 0, 4096) {
        Ok(thread) => thread,
        Err(_) => return 1,
    };
    let two = match sdk::thread::spawn(wait_child, 1, 4096) {
        Ok(thread) => thread,
        Err(_) => {
            let _ = one.join();
            return 1;
        }
    };
    let first_result = one.join();
    let second_result = two.join();
    let statuses = [
        WAIT_RESULTS[0].load(Ordering::SeqCst),
        WAIT_RESULTS[1].load(Ordering::SeqCst),
    ];
    if first_result.is_ok() && second_result.is_ok() && statuses == [142, 142] {
        sdk::write_str("wait-threads-ok\n");
        0
    } else {
        sdk::write_str("wait-threads-failed\n");
        1
    }
}

extern "C" fn message_receiver(argument: usize) {
    let index = argument;
    let service = match sdk::service::Service::open("thread-test") {
        Ok(service) => service,
        Err(_) => {
            MESSAGE_RESULTS[index].store(0, Ordering::SeqCst);
            return;
        }
    };
    let mut buffer = [0u8; 64];
    match service.receive(&mut buffer, 1000) {
        Ok(request) => {
            let answer = if request.len() == 1 && buffer[0] == b'a' {
                b"one"
            } else if request.len() == 1 && buffer[0] == b'b' {
                b"two"
            } else {
                MESSAGE_RESULTS[index].store(0, Ordering::SeqCst);
                return;
            };
            MESSAGE_RESULTS[index].store(
                u64::from(request.reply(answer).is_ok()) as usize,
                Ordering::SeqCst,
            );
        }
        Err(_) => MESSAGE_RESULTS[index].store(0, Ordering::SeqCst),
    }
}

extern "C" fn message_caller(argument: usize) {
    let index = 2 + argument;
    let request = if argument == 0 { b"a" } else { b"b" };
    let expected = if argument == 0 { b"one" } else { b"two" };
    let mut answer = [0u8; 64];
    let result = sdk::service::call("thread-test", request, &mut answer, 1000);
    let ok = result.is_ok_and(|result| {
        result.length == expected.len() && answer[..result.length] == *expected
    });
    MESSAGE_RESULTS[index].store(u64::from(ok) as usize, Ordering::SeqCst);
}

fn message_threads_mode() -> u64 {
    let _service = match sdk::service::Service::register("thread-test") {
        Ok(service) => service,
        Err(_) => return 1,
    };
    let mut threads = [const { None }; 4];
    for (index, function) in [
        message_receiver as extern "C" fn(usize),
        message_receiver,
        message_caller,
        message_caller,
    ]
    .into_iter()
    .enumerate()
    {
        let argument = index % 2;
        match sdk::thread::spawn(function, argument, 4096) {
            Ok(thread) => threads[index] = Some(thread),
            Err(_) => break,
        }
    }
    let mut ok = threads.iter().all(Option::is_some);
    for thread in threads.into_iter().flatten() {
        ok &= thread.join().is_ok();
    }
    let results: [usize; 4] =
        core::array::from_fn(|index| MESSAGE_RESULTS[index].load(Ordering::SeqCst));
    if ok && results == [1, 1, 1, 1] {
        sdk::write_str("message-threads-ok\n");
        0
    } else {
        sdk::write_str("message-threads-failed\n");
        1
    }
}

extern "C" fn udp_receiver(argument: usize) {
    let fd = UDP_FDS[argument].load(Ordering::SeqCst) as u64;
    let mut buffer = [0u8; 16];
    UDP_WAITING.fetch_add(1, Ordering::SeqCst);
    for _ in 0..1000 {
        let result = sdk::udp_recv(fd, &mut buffer);
        if result != sdk::CONNECT_WOULD_BLOCK {
            MESSAGE_RESULTS[argument].store(result as usize, Ordering::SeqCst);
            return;
        }
        sdk::wait_event_kind(10, sdk::EVENT_NETWORK);
    }
    MESSAGE_RESULTS[argument].store((-2i64) as usize, Ordering::SeqCst);
}

extern "C" fn udp_closer(_: usize) {
    while UDP_WAITING.load(Ordering::SeqCst) != 2 {
        sdk::yield_now();
    }
    sdk::wait_event(10);
    for fd in UDP_FDS.each_ref() {
        let _ = sdk::udp_close(fd.load(Ordering::SeqCst) as u64);
    }
}

fn udp_threads_mode() -> u64 {
    let mut fds = [0; 2];
    for (index, fd) in fds.iter_mut().enumerate() {
        *fd = sdk::udp_socket();
        if *fd < 0 || sdk::udp_bind(*fd as u64, 45678 + index as u16) < 0 {
            for open in fds {
                if open >= 0 {
                    let _ = sdk::udp_close(open as u64);
                }
            }
            return 1;
        }
        UDP_FDS[index].store(*fd as usize, Ordering::SeqCst);
    }
    UDP_WAITING.store(0, Ordering::SeqCst);
    let mut threads = [const { None }; 3];
    for (index, function) in [
        udp_receiver as extern "C" fn(usize),
        udp_receiver,
        udp_closer,
    ]
    .into_iter()
    .enumerate()
    {
        match sdk::thread::spawn(function, index, 4096) {
            Ok(thread) => threads[index] = Some(thread),
            Err(_) => break,
        }
    }
    let mut ok = threads.iter().all(Option::is_some);
    for thread in threads.into_iter().flatten() {
        ok &= thread.join().is_ok();
    }
    let results: [usize; 2] =
        core::array::from_fn(|index| MESSAGE_RESULTS[index].load(Ordering::SeqCst));
    if ok && results == [(-3i64) as usize, (-3i64) as usize] {
        sdk::write_str("udp-threads-ok\n");
        0
    } else {
        sdk::write_str("udp-threads-failed\n");
        1
    }
}

const RACE_SIZE: usize = 1024 * 1024;
const RACE_CHUNK: usize = 64 * 1024;

extern "C" fn race_file(_: usize) {
    let input = unsafe { sdk::raw::open_file(b"/tmp/thread-race-read.bin\0".as_ptr(), 1) };
    let output = unsafe {
        sdk::raw::open_file(b"/tmp/thread-race-write.bin\0".as_ptr(), 1 | 2 | 4 | 16)
    };
    if input < 0 || output < 0 {
        if input >= 0 {
            unsafe { sdk::raw::close_file(input as u32) };
        }
        if output >= 0 {
            unsafe { sdk::raw::close_file(output as u32) };
        }
        RACE_STOP.store(1, Ordering::SeqCst);
        return;
    }
    for _ in 0..1 {
        for chunk in 0..RACE_SIZE / RACE_CHUNK {
            if RACE_STOP.load(Ordering::SeqCst) != 0 {
                break;
            }
            let address = RACE_ADDRESS.load(Ordering::SeqCst);
            let offset = chunk * RACE_CHUNK;
            let request = sdk::raw::FileRequest {
                position: offset as u64,
                length: RACE_CHUNK as u64,
            };
            let read = unsafe {
                sdk::raw::read_file_handle(
                    input as u32,
                    (address + offset) as *mut u8,
                    &request,
                )
            };
            let written = unsafe {
                sdk::raw::write_file_handle(
                    output as u32,
                    (address + offset) as *const u8,
                    &request,
                )
            };
            if read == RACE_CHUNK as i64 && written == RACE_CHUNK as i64 {
                RACE_SUCCESS.fetch_add(1, Ordering::SeqCst);
            }
        }
    }
    unsafe {
        sdk::raw::close_file(input as u32);
        sdk::raw::close_file(output as u32);
    }
    RACE_STOP.store(1, Ordering::SeqCst);
}

extern "C" fn race_unmap(_: usize) {
    while RACE_SUCCESS.load(Ordering::SeqCst) == 0 && RACE_STOP.load(Ordering::SeqCst) == 0 {
        sdk::yield_now();
    }
    while RACE_STOP.load(Ordering::SeqCst) == 0 {
        if RACE_STATE.load(Ordering::SeqCst) != 0 {
            let address = RACE_ADDRESS.load(Ordering::SeqCst);
            if sdk::memory_unmap(address, RACE_SIZE) == 0 {
                RACE_STATE.store(0, Ordering::SeqCst);
            }
        } else {
            let address = sdk::memory_map(RACE_SIZE);
            if address > 0 {
                RACE_ADDRESS.store(address as usize, Ordering::SeqCst);
                RACE_STATE.store(1, Ordering::SeqCst);
            }
        }
        sdk::yield_now();
    }
}

fn race_mode() -> u64 {
    let address = sdk::memory_map(RACE_SIZE);
    if address <= 0 {
        return 1;
    }
    let address = address as usize;
    let data = unsafe { core::slice::from_raw_parts_mut(address as *mut u8, RACE_SIZE) };
    data.fill(0x5a);
    if !sdk::write_file("/tmp/thread-race-read.bin", data) {
        let _ = sdk::memory_unmap(address, RACE_SIZE);
        return 1;
    }
    RACE_ADDRESS.store(address, Ordering::SeqCst);
    RACE_STATE.store(1, Ordering::SeqCst);
    RACE_STOP.store(0, Ordering::SeqCst);
    RACE_SUCCESS.store(0, Ordering::SeqCst);
    let file = match sdk::thread::spawn(race_file, 0, 4096) {
        Ok(thread) => thread,
        Err(_) => {
            let _ = sdk::memory_unmap(address, RACE_SIZE);
            let _ = sdk::delete_file("/tmp/thread-race-read.bin");
            let _ = sdk::delete_file("/tmp/thread-race-write.bin");
            return 1;
        }
    };
    let unmap = match sdk::thread::spawn(race_unmap, 0, 4096) {
        Ok(thread) => thread,
        Err(_) => {
            let _ = file.join();
            let _ = sdk::memory_unmap(address, RACE_SIZE);
            let _ = sdk::delete_file("/tmp/thread-race-read.bin");
            let _ = sdk::delete_file("/tmp/thread-race-write.bin");
            return 1;
        }
    };
    let file_result = file.join();
    let unmap_result = unmap.join();
    let succeeded = RACE_SUCCESS.load(Ordering::SeqCst);
    if RACE_STATE.load(Ordering::SeqCst) != 0 {
        let _ = sdk::memory_unmap(RACE_ADDRESS.load(Ordering::SeqCst), RACE_SIZE);
    }
    let _ = sdk::delete_file("/tmp/thread-race-read.bin");
    let _ = sdk::delete_file("/tmp/thread-race-write.bin");
    if file_result.is_ok() && unmap_result.is_ok() && succeeded >= 1 {
        sdk::write_str("race-ok\n");
        0
    } else {
        sdk::write_str("race-failed\n");
        1
    }
}

fn single_thread_mode(function: extern "C" fn(usize)) -> u64 {
    single_thread_mode_with_stack(function, 4096)
}

fn single_thread_mode_with_stack(function: extern "C" fn(usize), stack_bytes: usize) -> u64 {
    let thread = match sdk::thread::spawn(function, 0, stack_bytes) {
        Ok(thread) => thread,
        Err(_) => return 1,
    };
    if thread.join().is_err() {
        return 1;
    }
    1
}

fn stack_overflow_mode() -> u64 {
    let result = single_thread_mode_with_stack(stack_overflow_worker, 8192);
    sdk::write_str("stack-overflow ignored\n");
    result
}

fn join_threads(threads: &mut [Option<sdk::thread::Thread>], count: usize) -> bool {
    let mut ok = true;
    for thread in threads.iter_mut().take(count) {
        if let Some(thread) = thread.take() {
            ok &= thread.join().is_ok();
        }
    }
    ok
}

fn threads_mode(count: usize) -> u64 {
    const MAX_THREADS: usize = 200;
    if count == 0 || count > MAX_THREADS {
        return 1;
    }
    let mut threads: [Option<sdk::thread::Thread>; MAX_THREADS] =
        core::array::from_fn(|_| None);
    *THREAD_COUNTER.lock() = 0;
    for index in 0..count {
        match sdk::thread::spawn(thread_worker, index, 4096) {
            Ok(thread) => threads[index] = Some(thread),
            Err(_) => {
                let _ = join_threads(&mut threads, index);
                sdk::write_str("threads-failed\n");
                return 1;
            }
        }
    }
    if !join_threads(&mut threads, count) {
        sdk::write_str("threads-failed\n");
        return 1;
    }
    let result = *THREAD_COUNTER.lock();
    if result == count * 1000 {
        sdk::write_str("threads-ok\n");
        0
    } else {
        sdk::write_str("threads-failed\n");
        1
    }
}

#[no_mangle]
pub extern "C" fn app_main() -> u64 {
    #[cfg(feature = "alloc")]
    {
        let mut command = [0u8; 16];
        if let Some(length) = sdk::argument(0, &mut command) {
            if &command[..length] == b"heap" {
                return heap::run();
            }
            if &command[..length] == b"heapbench" {
                return heap::benchmark();
            }
            if &command[..length] == b"pack" {
                return pack::run();
            }
        }
    }
    let mut argument = [0u8; 16];
    if let Some(length) = sdk::argument(0, &mut argument) {
        if &argument[..length] == b"connect" {
            return connect_mode();
        }
        if &argument[..length] == b"pipe-reader" {
            return pipe_reader_mode();
        }
        if &argument[..length] == b"pipe-writer" {
            let thread = match sdk::thread::spawn(pipe_writer, 0, 4096) {
                Ok(thread) => thread,
                Err(_) => return 1,
            };
            return u64::from(thread.join().is_err());
        }
        if &argument[..length] == b"pipe" {
            return pipe_mode();
        }
        if &argument[..length] == b"wait-threads" {
            return wait_threads_mode();
        }
        if &argument[..length] == b"message-threads" {
            return message_threads_mode();
        }
        if &argument[..length] == b"udp-threads" {
            return udp_threads_mode();
        }
        if &argument[..length] == b"race" {
            return race_mode();
        }
        if &argument[..length] == b"threads-fault" {
            return single_thread_mode(fault_worker);
        }
        if &argument[..length] == b"stack-overflow" {
            return stack_overflow_mode();
        }
        if &argument[..length] == b"threads-exit" {
            return single_thread_mode(exit_worker);
        }
        if &argument[..length] == b"threads" {
            let mut count = [0u8; 16];
            let count = argument_text(1, &mut count)
                .and_then(|text| text.parse::<usize>().ok())
                .unwrap_or(0);
            return threads_mode(count);
        }
        if &argument[..length] == b"fault" {
            unsafe { core::ptr::read_volatile(KERNEL_ADDRESS as *const u8) };
            sdk::write_str("worker fault was ignored\n");
            return 1;
        }
        if &argument[..length] == b"execute-data" {
            return execute_data_mode();
        }
        if &argument[..length] == b"execute-stack" {
            return execute_stack_mode();
        }
        if &argument[..length] == b"execute-heap" {
            return execute_heap_mode();
        }
        if &argument[..length] == b"write-code" {
            return write_code_mode();
        }
        if &argument[..length] == b"write-rodata" {
            return write_rodata_mode();
        }
        if &argument[..length] == b"overflow" {
            let _ = overflow_stack();
            return 1;
        }
        if &argument[..length] == b"verify" {
            return verify_mode();
        }
        if &argument[..length] == b"write" {
            return write_mode(false);
        }
        if &argument[..length] == b"write-keep" {
            return write_mode(true);
        }
        if &argument[..length] == b"clock" {
            return clock_mode();
        }
    }
    if !check_stack_depth(75) {
        sdk::write_str("stack-failed\n");
        return 1;
    }
    sdk::write_str("stack-ok\n");

    let pid = sdk::getpid();
    let marker = unsafe { &mut *core::ptr::addr_of_mut!(MARKER) };
    marker[0] = pid as u8;
    marker[1] = 0x5a;

    let output = unsafe { &mut *core::ptr::addr_of_mut!(IO_BUFFER) };
    let status = if pid != 0
        && sdk::read_file("/hello.txt", output).is_some()
        && rejects_output(KERNEL_ADDRESS)
        && rejects_output(GAP_ADDRESS)
        && marker[0] == pid as u8
        && marker[1] == 0x5a
    {
        " private-io-ok\n"
    } else {
        " io-failed\n"
    };
    write_worker_status(pid, status);

    let mut state = u64::from(pid) ^ 0x9e37_79b9;
    for _ in 0..250_000 {
        state = state
            .wrapping_mul(6_364_136_223_846_793_005)
            .wrapping_add(1);
    }
    unsafe {
        core::ptr::write_volatile(
            (core::ptr::addr_of_mut!(MARKER) as *mut u8).add(2),
            state as u8,
        );
    }

    for _ in 0..1024 {
        sdk::yield_now();
    }
    if pid != 0
        && marker[0] == pid as u8
        && marker[1] == 0x5a
        && marker[2] == state as u8
    {
        sdk::write_str("preempt-ok\n");
    } else {
        sdk::write_str("preempt-failed\n");
    }
    sdk::write_str("worker done\n");
    42
}
