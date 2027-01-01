#![no_std]

#[cfg(any(test, feature = "std-https"))]
extern crate std;
#[cfg(any(test, feature = "alloc"))]
extern crate alloc;

pub mod terminal_screen;
pub mod thread;
#[cfg(any(test, all(feature = "alloc", target_os = "none")))]
mod heap;

pub use mantos_abi::yaml;
pub use mantos_abi::message_abi;
pub use mantos_abi::audio_abi;
#[path = "../../../kernel/shared/src/sd_flash_abi.rs"]
pub mod sd_flash_abi;
pub use sd_flash_abi::*;
pub mod audio;
pub use mantos_abi::usb_abi;
pub mod usb;
pub use mantos_abi::net_adapter_abi;
pub mod net_adapter;
pub use mantos_abi::wifi_driver_abi;
pub mod wifi_driver;
pub use mantos_abi::time;

pub mod password;

#[cfg(not(any(target_arch = "x86_64", target_arch = "arm")))]
compile_error!("the MantOS SDK syscall runtime supports only x86-64 int 0x80 and ARM svc");

const SYS_EXIT: u64 = 0;
const SYS_WRITE_CHAR: u64 = 1;
const SYS_LAYOUT_RELOAD: u64 = 7;
const SYS_WRITE_UNICODE: u64 = 8;
const SYS_CLEAR_SCREEN: u64 = 9;
const SYS_SET_CURSOR: u64 = 10;
const SYS_WRITE_VGA: u64 = 11;
const SYS_RUN: u64 = 14;
const SYS_WAIT_STATUS: u64 = 126;
const SYS_THREAD_START: u64 = 127;
const SYS_THREAD_EXIT: u64 = 128;
const SYS_FUTEX_WAIT: u64 = 129;
const SYS_FUTEX_WAKE: u64 = 130;
const SYS_THREAD_NUMBER: u64 = 131;
const SYS_THREAD_START_GROW: u64 = 141;
const SYS_PIPE_READ: u64 = 132;
const SYS_PIPE_WRITE: u64 = 133;
const SYS_START: u64 = 134;
const SYS_WRITE_BYTES: u64 = 22;
const SYS_PS: u64 = 23;
const SYS_KILL: u64 = 24;
const SYS_GFX_INFO: u64 = 18;
const SYS_GFX_DRAW: u64 = 19;
const SYS_GFX_PRESENT: u64 = 20;
const SYS_GFX_MOUSE: u64 = 21;
const SYS_GFX_CURSOR: u64 = 42;
const SYS_FS_LIST: u64 = 3;
const SYS_FS_READ: u64 = 4;
const SYS_FS_IS_DIR: u64 = 5;
const SYS_FS_EXISTS: u64 = 12;
const SYS_FS_WRITE: u64 = 13;
const SYS_NET_SOCKET: u64 = 25;
const SYS_NET_BIND: u64 = 26;
const SYS_NET_LISTEN: u64 = 27;
const SYS_NET_ACCEPT: u64 = 28;
const SYS_NET_RECV: u64 = 29;
const SYS_NET_SEND: u64 = 30;
const SYS_NET_CLOSE: u64 = 31;
const SYS_UDP_SOCKET: u64 = 43;
const SYS_UDP_BIND: u64 = 44;
const SYS_UDP_CONNECT: u64 = 45;
const SYS_UDP_SEND: u64 = 46;
const SYS_UDP_RECV: u64 = 47;
const SYS_UDP_CLOSE: u64 = 48;
const SYS_MEMORY_MAP: u64 = 49;
const SYS_MEMORY_UNMAP: u64 = 50;
const SYS_MEMORY_GUARD: u64 = 137;
const SYS_RUN_WITH_ARGS: u64 = 32;
const SYS_ARGUMENT_COUNT: u64 = 33;
const SYS_ARGUMENT: u64 = 34;
const SYS_TERMINAL_CREATE: u64 = 35;
const SYS_TERMINAL_BIND: u64 = 36;
const SYS_TERMINAL_SEND: u64 = 37;
const SYS_TERMINAL_READ: u64 = 38;
const SYS_TERMINAL_WRITE: u64 = 39;
const SYS_TERMINAL_RECV: u64 = 40;
const SYS_TERMINAL_CLOSE: u64 = 41;
const SYS_TERMINAL_RESIZE: u64 = 51;
const SYS_CONSOLE_SIZE: u64 = 52;
const SYS_WAIT_EVENT: u64 = 53;
const SYS_TERMINAL_INTERRUPT: u64 = 54;
const SYS_FS_READ_RANGE: u64 = 55;
const SYS_GFX_IMAGE: u64 = 56;
const SYS_GFX_MODE: u64 = 57;
const GFX_MODE_CHECK: u32 = 1 << 31;
const GFX_MODE_SCALE: u32 = 1 << 30;
/// Set in [`Image::stride`] if the image's place and size are in pixels of the
/// screen, when that has more of them than the program.
pub const IMAGE_NATIVE: u32 = 1 << 31;
const SYS_PROCESS_NAME: u64 = 58;
const SYS_NET_INFO: u64 = 59;
const SYS_TICKS: u64 = 60;
const SYS_SYSTEM_INFO: u64 = 61;
const SYS_PROCESS_LIST: u64 = 62;
const SYS_DNS_SERVER: u64 = 63;
const SYS_PING_SEND: u64 = 64;
const SYS_PING_RECEIVE: u64 = 65;
const SYS_FS_DELETE: u64 = 66;
const SYS_NET_CONNECT: u64 = 67;
const SYS_NET_ADDRESS6: u64 = 142;
const SYS_NET_BIND6: u64 = 143;
const SYS_NET_CONNECT6: u64 = 144;
const SYS_UDP_CONNECT6: u64 = 145;
const SYS_PING_SEND6: u64 = 146;
const SYS_NET_PEER6: u64 = 147;
const SYS_UDP_RECV6: u64 = 148;
const SYS_FS_MAKE_DIR: u64 = 68;
const SYS_RANDOM: u64 = 69;
const SYS_REGISTER: u64 = 70;
const SYS_UNREGISTER: u64 = 71;
const SYS_CALL: u64 = 72;
const SYS_RECEIVE: u64 = 73;
const SYS_REPLY: u64 = 74;
const SYS_SHARE_CREATE: u64 = 75;
const SYS_SHARE_MAP: u64 = 76;
const SYS_SHARE_UNMAP: u64 = 77;
const SYS_SHARE_DISCARD: u64 = 135;
const SYS_LOG_READ: u64 = 78;
const SYS_RESTART: u64 = 79;
const SYS_INTERRUPTED: u64 = 80;
const SYS_MODULE_STATUS: u64 = 81;
const SYS_MODULE_CONTROL: u64 = 82;
const SYS_MODULE_LIST: u64 = 83;
const SYS_WIFI_SCAN: u64 = 84;
const SYS_WIFI_NETWORKS: u64 = 85;
const SYS_WIFI_CONNECT: u64 = 86;
const SYS_WIFI_STATUS: u64 = 87;
const SYS_CLOCK: u64 = 88;
const SYS_DATE: u64 = 89;
const SYS_PIPE_CREATE: u64 = 90;
const SYS_RUN_STREAM: u64 = 91;
const SYS_READ_STDIN: u64 = 92;
const SYS_WRITE_ERROR: u64 = 93;
const SYS_WAIT_EVENT_KIND: u64 = 94;
const SYS_AUDIO: u64 = 136;
const SYS_USB: u64 = 138;
const SYS_NET_ADAPTER: u64 = 139;
const SYS_WIFI_DRIVER: u64 = 140;
const SYS_SATA: u64 = 149;
const SYS_EXECUTABLE_PATH: u64 = 150;
const SYS_KERNEL_USB: u64 = 151;
const SYS_SD_FLASH: u64 = 152;
const SYS_NETWORK_APPLY: u64 = 153;
const SYS_NETWORK_CONFIRM: u64 = 154;
const SYS_RUN_CONTEXT: u64 = 101;
const SYS_ENVIRONMENT_COUNT: u64 = 102;
const SYS_ENVIRONMENT: u64 = 103;
const SYS_CURRENT_DIR: u64 = 104;
const SYS_SET_CURRENT_DIR: u64 = 105;
const SYS_KERNEL_INSTALL: u64 = 95;
const SYS_KERNEL_RELOAD: u64 = 96;
const SYS_KERNEL_ROLLBACK: u64 = 97;
const SYS_KERNEL_VERSION: u64 = 98;
const SYS_BATTERY: u64 = 100;
const SYS_FS_RENAME: u64 = 106;
const SYS_FS_SET_LENGTH: u64 = 107;
const SYS_FILE_OPEN: u64 = 108;
const SYS_FILE_READ: u64 = 109;
const SYS_FILE_WRITE: u64 = 120;
const SYS_FILE_SEEK: u64 = 121;
const SYS_FILE_CLOSE: u64 = 122;
const SYS_FILE_STATUS: u64 = 123;
const SYS_FOLDER_READ: u64 = 124;
const WRITE_CAPACITY: usize = 4096;
const PATH_CAPACITY: usize = 512;
const FILE_PATH_CAPACITY: usize = 514;
pub const PROCESS_TEXT_BYTES: usize = 64 * 1024;
/// Maximum pointer entries accepted by the legacy run/stream calls.
pub const MAX_PROCESS_ARGS: usize = 128;
const FILE_READ_CAPACITY: usize = 65536;
const LIST_DIRECTORY_CAPACITY: usize = 4096;

pub const STREAM_FILE_INPUT: u32 = 2;
pub const STREAM_FILE_OUTPUT: u32 = 3;
pub const STREAM_FILE_APPEND: u32 = 4;
pub const STREAM_NULL: u32 = 5;

pub const FILE_FLAG_READ: u64 = 1;
pub const FILE_FLAG_WRITE: u64 = 2;
pub const FILE_FLAG_CREATE: u64 = 4;
pub const FILE_FLAG_EXCLUSIVE: u64 = 8;
pub const FILE_FLAG_TRUNCATE: u64 = 16;
pub const FILE_FLAG_APPEND: u64 = 32;

#[repr(C)]
struct FileRequest {
    position: u64,
    length: u64,
}

#[repr(C)]
pub struct FileStatus {
    pub size: u64,
    pub kind: u64,
    pub time: u64,
}

#[repr(C)]
struct FolderRequest {
    cursor: u64,
    capacity: u64,
    returned: u64,
}

/// One standard stream of a newly started program.
pub enum Stream<'a> {
    Console,
    Null,
    Pipe(u32),
    File(&'a str, u32),
}

#[repr(C)]
pub struct StreamSpec {
    pub kind: u64,
    pub handle: u64,
    pub path: u64,
}

#[repr(C)]
pub struct StartOptions {
    pub path: u64,
    pub argv: u64,
    pub argc: u64,
    pub input: StreamSpec,
    pub output: StreamSpec,
    pub error: StreamSpec,
    pub group: u64,
}

#[repr(C)]
pub struct StartResult {
    pub pid: u32,
    pub error: i32,
    pub group: u32,
}

#[repr(C)]
pub struct StartContextOptions {
    pub options: StartOptions,
    pub envp: u64,
    pub envc: u64,
    pub directory: u64,
}

#[repr(C)]
pub struct PipeRequest {
    pub length: u64,
    pub wait: u64,
}

#[derive(Clone, Copy)]
pub struct StartInfo {
    pub pid: u32,
    pub group: u32,
}

mod abi;
pub mod dns;
#[cfg(any(test, feature = "alloc"))]
pub mod http;
#[cfg(feature = "std-https")]
pub mod fetch;
#[cfg(feature = "std-https")]
pub mod https;
#[cfg(feature = "std-https")]
mod https_tls;
pub mod service;
pub mod module;
pub mod tcp;
pub mod raw;
mod wifi;
pub use wifi::*;
mod target;
pub use abi::*;

#[cfg(all(feature = "alloc", not(test), target_os = "none"))]
pub fn heap_stats() -> (usize, usize) {
    heap::stats()
}

use target::{
    from_bool, from_i32, from_u16, from_u32, from_u64, from_u8, from_usize, is_minus_one,
    length_result,
    mut_pointer, pointer, result_equals, signed_result, u32_result, u8_result, ZERO,
};
use target::{syscall1, syscall2, syscall3};

/// Mount a primary FAT32 partition on a selected AHCI port at `/sata`.
/// `None` selects the disk's only FAT32 partition; slots are numbered 1–4.
pub fn sata_mount(port: u8, partition: Option<u8>, writable: bool) -> usize {
    if partition == Some(0) {
        return 1;
    }
    syscall3(SYS_SATA, from_bool(writable), from_u8(port), from_u8(partition.unwrap_or(0)))
}

/// Detach `/sata`, flushing writable media first. Returns a status code.
pub fn sata_unmount() -> usize {
    syscall3(SYS_SATA, 2, ZERO, ZERO)
}

pub(crate) fn register_raw(call: *const u8) -> i64 {
    signed_result(syscall1(SYS_REGISTER, pointer(call)))
}

pub(crate) fn unregister_raw(call: *const u8) -> i64 {
    signed_result(syscall1(SYS_UNREGISTER, pointer(call)))
}

pub(crate) fn call_raw(call: *const u8) -> i64 {
    signed_result(syscall1(SYS_CALL, pointer(call)))
}

pub(crate) fn receive_raw(call: *const u8) -> i64 {
    signed_result(syscall1(SYS_RECEIVE, pointer(call)))
}

pub(crate) fn reply_raw(call: *const u8) -> i64 {
    signed_result(syscall1(SYS_REPLY, pointer(call)))
}

pub(crate) fn share_create_raw(length: usize, output: *mut message_abi::SharedInfo) -> i64 {
    signed_result(syscall2(
        SYS_SHARE_CREATE,
        from_usize(length),
        mut_pointer(output),
    ))
}

pub(crate) fn share_map_raw(handle: u64) -> i64 {
    let share = message_abi::Share { handle };
    signed_result(syscall1(SYS_SHARE_MAP, pointer(&share)))
}

pub(crate) fn share_unmap_raw(handle: u64) -> i64 {
    let share = message_abi::Share { handle };
    signed_result(syscall1(SYS_SHARE_UNMAP, pointer(&share)))
}

pub(crate) fn share_discard_raw(handle: u64) -> i64 {
    let share = message_abi::Share { handle };
    signed_result(syscall1(SYS_SHARE_DISCARD, pointer(&share)))
}

pub fn write_char(byte: u8) {
    syscall1(SYS_WRITE_CHAR, from_u8(byte));
}

/// Returns how much text one write can take without splitting a character.
fn write_length(bytes: &[u8]) -> usize {
    if bytes.len() <= WRITE_CAPACITY {
        return bytes.len();
    }
    (WRITE_CAPACITY - 3..=WRITE_CAPACITY)
        .rev()
        .find(|&end| bytes[end] & 0xc0 != 0x80)
        .unwrap_or(WRITE_CAPACITY)
}

/// Writes to the console: the terminal this process was started from, or the
/// VGA screen and serial port. A full terminal makes the caller wait.
pub fn write_bytes(bytes: &[u8]) {
    const STREAM_CAPACITY: usize = 1024 * 1024;
    let mut rest = bytes;
    while !rest.is_empty() {
        let large = rest.len().min(STREAM_CAPACITY);
        let result = syscall2(
            SYS_WRITE_BYTES,
            pointer(rest.as_ptr()),
            from_usize(large),
        );
        if result == usize::MAX - 1 {
            return;
        }
        if !is_minus_one(result) {
            let count = result as usize;
            if count == 0 || count > large {
                return;
            }
            rest = &rest[count..];
            continue;
        }
        let (part, remaining) = rest.split_at(write_length(rest));
        let result = syscall2(
            SYS_WRITE_BYTES,
            pointer(part.as_ptr()),
            from_usize(part.len()),
        );
        if is_minus_one(result) {
            for byte in part {
                write_char(*byte);
            }
        }
        rest = remaining;
    }
}

pub fn write_str(text: &str) {
    write_bytes(text.as_bytes());
}

/// Writes the parts of one line at once, so that no output of another program gets
/// between them. What does not fit into 256 bytes is cut off.
pub fn write_line(parts: &[&[u8]]) {
    let mut line = [0u8; 256];
    let mut length = 0;
    for &byte in parts.iter().copied().flatten().take(line.len() - 1) {
        line[length] = byte;
        length += 1;
    }
    line[length] = b'\n';
    write_bytes(&line[..=length]);
}

/// Writes one character to the console.
pub fn write_unicode(character: char) {
    syscall1(SYS_WRITE_UNICODE, from_u32(character as u32));
}

/// Writes UTF-8 to the console, but never to the serial port. The kernel
/// accepts at most 4,096 bytes.
pub fn write_vga(bytes: &[u8]) -> bool {
    !is_minus_one(syscall2(
        SYS_WRITE_VGA,
        pointer(bytes.as_ptr()),
        from_usize(bytes.len()),
    ))
}

pub fn clear_screen() {
    syscall1(SYS_CLEAR_SCREEN, ZERO);
}

/// Returns `false` if the position is outside the console.
pub fn set_cursor(row: usize, column: usize) -> bool {
    result_equals(
        syscall2(SYS_SET_CURSOR, from_usize(row), from_usize(column)),
        0,
    )
}

/// Reloads `/MantOS/conf/keyboard.yml` and returns the active layout ID.
pub fn reload_layout() -> Option<usize> {
    length_result(syscall1(SYS_LAYOUT_RELOAD, ZERO))
}

pub fn read_char() -> u8 {
    u8_result(syscall1(2, ZERO))
}

pub fn translate(scancode: u8, shift: bool) -> Option<char> {
    let result = syscall2(6, from_u8(scancode), from_bool(shift));
    if result == ZERO || result > 0x10ffff {
        None
    } else {
        core::char::from_u32(u32_result(result))
    }
}

/// Compatibility wrapper for the legacy 16-entry snapshot, kept as raw bytes.
/// New programs should use `processes_after` and `system_info` instead.
pub fn processes(output: &mut [u8]) -> bool {
    result_equals(
        syscall2(SYS_PS, mut_pointer(output.as_mut_ptr()), from_usize(output.len())),
        1,
    )
}

/// Copies the name of a process, which has at most `PROCESS_NAME_CAPACITY` bytes.
/// Returns `None` if there is no such process.
pub fn process_name(id: u64, output: &mut [u8; PROCESS_NAME_CAPACITY]) -> Option<usize> {
    length_result(syscall3(
        SYS_PROCESS_NAME,
        target::from_u64(id)?,
        mut_pointer(output.as_mut_ptr()),
        from_usize(output.len()),
    ))
}

/// Timer ticks since the scheduler started, at 100 per second.
pub fn ticks() -> u64 {
    let mut value = 0u64;
    if result_equals(
        syscall1(SYS_TICKS, mut_pointer(core::ptr::addr_of_mut!(value))),
        0,
    ) {
        value
    } else {
        0
    }
}

/// Microseconds since the kernel started, without moving backwards.
pub fn clock_us() -> u64 {
    let mut value = 0u64;
    if result_equals(
        syscall1(SYS_CLOCK, mut_pointer(core::ptr::addr_of_mut!(value))),
        0,
    ) {
        value
    } else {
        0
    }
}

/// Seconds since 1970-01-01 UTC, or `None` while the date is unknown.
pub fn date() -> Option<u64> {
    let mut value = 0u64;
    match signed_result(syscall1(SYS_DATE, mut_pointer(core::ptr::addr_of_mut!(value)))) {
        0 => Some(value),
        _ => None,
    }
}

/// Reads stored kernel log text and advances `cursor`. The returned text
/// includes timestamps written at line starts; `cursor.lost` reports loss.
pub fn read_log(cursor: &mut LogCursor, output: &mut [u8]) -> Option<usize> {
    if output.len() > 4096 {
        return None;
    }
    let length = length_result(syscall3(
        SYS_LOG_READ,
        mut_pointer(cursor),
        mut_pointer(output.as_mut_ptr()),
        from_usize(output.len()),
    ))?;
    (length <= output.len()).then_some(length)
}

/// Ends MantOS. The target resets through its normal reset mechanism.
pub fn restart() -> ! {
    syscall1(SYS_RESTART, ZERO);
    loop {
        core::hint::spin_loop();
    }
}

/// System counters at one instant. A failed call returns an empty value.
pub fn system_info() -> SystemInfo {
    let mut info = SystemInfo::EMPTY;
    syscall1(SYS_SYSTEM_INFO, mut_pointer(core::ptr::addr_of_mut!(info)));
    info
}

/// Copies processes with IDs greater than `after`, in ascending ID order.
pub fn processes_after(after: u64, output: &mut [ProcessInfo]) -> usize {
    let Some(after) = target::from_u64(after) else {
        return 0;
    };
    let count = output.len().min(32);
    length_result(syscall3(
        SYS_PROCESS_LIST,
        after,
        mut_pointer(output.as_mut_ptr()),
        from_usize(count),
    ))
    .unwrap_or(0)
    .min(count)
}

/// Finds one process by ID.
pub fn find_process(id: u64) -> Option<ProcessInfo> {
    let after = id.checked_sub(1)?;
    let mut output = [ProcessInfo::EMPTY];
    (processes_after(after, &mut output) == 1 && output[0].id == id).then_some(output[0])
}

pub fn kill(pid: u32) -> i64 {
    signed_result(syscall1(SYS_KILL, from_u32(pid)))
}

pub fn run(path: &str) -> i64 {
    let mut buffer = [0u8; 512];
    let bytes = path.as_bytes();
    if bytes.len() >= buffer.len() {
        return -1;
    }
    buffer[..bytes.len()].copy_from_slice(bytes);
    signed_result(syscall1(SYS_RUN, pointer(buffer.as_ptr())))
}

const TEMP_PAGE_SIZE: usize = 4096;

/// Memory that a program holds only while it starts another one.
struct Temporary {
    address: usize,
    length: usize,
}

impl Temporary {
    fn new(length: usize) -> Result<Self, i64> {
        let length = length.max(1).next_multiple_of(TEMP_PAGE_SIZE);
        let address = memory_map(length);
        if address <= 0 {
            return Err(address);
        }
        Ok(Self { address: address as usize, length })
    }

    fn bytes(&mut self) -> &mut [u8] {
        unsafe { core::slice::from_raw_parts_mut(self.address as *mut u8, self.length) }
    }
}

impl Drop for Temporary {
    fn drop(&mut self) {
        let _ = memory_unmap(self.address, self.length);
    }
}

/// The size of the texts with a zero byte after each, if a program may get them.
fn packed_len(texts: &[&str]) -> Option<usize> {
    texts.iter().try_fold(0usize, |total, text| {
        if text.as_bytes().contains(&0) {
            return None;
        }
        total.checked_add(text.len()).and_then(|total| total.checked_add(1))
    }).filter(|length| *length <= PROCESS_TEXT_BYTES)
}

fn pack_texts(texts: &[&str], storage: &mut [u8]) -> bool {
    let mut used = 0usize;
    for text in texts {
        let Some(end) = used.checked_add(text.len()).and_then(|end| end.checked_add(1)) else {
            return false;
        };
        if end > storage.len() || text.as_bytes().contains(&0) {
            return false;
        }
        storage[used..used + text.len()].copy_from_slice(text.as_bytes());
        storage[used + text.len()] = 0;
        used = end;
    }
    true
}

fn pointer_size(args: &[&str]) -> usize {
    args.len() * size_of::<target::Word>()
}

/// Puts pointers to the texts first, and then the texts. `storage` is a whole page or more.
fn pack_pointer_arguments<'a>(args: &[&str], storage: &'a mut [u8]) -> Option<&'a [target::Word]> {
    let (pointer_bytes, text_storage) = storage.split_at_mut_checked(pointer_size(args))?;
    let pointers = unsafe {
        core::slice::from_raw_parts_mut(
            pointer_bytes.as_mut_ptr() as *mut target::Word,
            args.len(),
        )
    };
    if !pack_texts(args, text_storage) {
        return None;
    }
    let mut used = 0usize;
    for (index, argument) in args.iter().enumerate() {
        pointers[index] = pointer(text_storage.as_ptr().wrapping_add(used)) as target::Word;
        used += argument.len() + 1;
    }
    Some(pointers)
}

pub fn run_with_args(path: &str, args: &[&str]) -> i64 {
    if args.len() > MAX_PROCESS_ARGS {
        return run_context(path, args, &[]);
    }
    let mut path_storage = [0u8; PATH_CAPACITY];
    if !path_buffer(path, &mut path_storage) {
        return -1;
    }
    let Some(text_bytes) = packed_len(args) else { return -1 };
    let mut storage = match Temporary::new(pointer_size(args) + text_bytes) {
        Ok(storage) => storage,
        Err(error) => return error,
    };
    let Some(pointers) = pack_pointer_arguments(args, storage.bytes()) else { return -1 };
    signed_result(syscall3(
        SYS_RUN_WITH_ARGS,
        pointer(path_storage.as_ptr()),
        pointer(pointers.as_ptr()),
        from_usize(args.len()),
    ))
}

fn stream_spec(stream: Stream<'_>, path: &mut [u8; PATH_CAPACITY]) -> Result<StreamSpec, i32> {
    match stream {
        Stream::Console => Ok(StreamSpec { kind: 0, handle: 0, path: 0 }),
        Stream::Null => Ok(StreamSpec { kind: u64::from(STREAM_NULL), handle: 0, path: 0 }),
        Stream::Pipe(handle) => Ok(StreamSpec { kind: 1, handle: u64::from(handle), path: 0 }),
        Stream::File(path_text, mode) if (STREAM_FILE_INPUT..=STREAM_FILE_APPEND).contains(&mode) => {
            if !path_buffer(path_text, path) {
                return Err(-1);
            }
            Ok(StreamSpec { kind: u64::from(mode), handle: 0, path: pointer(path.as_ptr()) as u64 })
        }
        Stream::File(_, _) => Err(-1),
    }
}

/// Creates a pipe and returns its read and write ends. The ends are transferred
/// by `run_stream`; they are not a general descriptor table.
pub fn pipe_create() -> Option<(u32, u32)> {
    let mut ends = [0u32; 2];
    result_equals(
        syscall2(SYS_PIPE_CREATE, mut_pointer(ends.as_mut_ptr()), ZERO),
        0,
    )
    .then_some((ends[0], ends[1]))
}

/// Closes one untransferred pipe end. Closing an already closed end is harmless.
pub fn pipe_close(handle: u32) -> i64 {
    signed_result(syscall2(SYS_PIPE_CREATE, ZERO, from_u32(handle)))
}

/// Reads from an owned pipe end. `wait=false` returns `-2` when empty.
pub fn pipe_read(handle: u32, output: &mut [u8], wait: bool) -> i64 {
    let request = PipeRequest { length: output.len() as u64, wait: u64::from(wait) };
    signed_result(syscall3(
        SYS_PIPE_READ,
        from_u32(handle),
        mut_pointer(output.as_mut_ptr()),
        pointer(core::ptr::addr_of!(request)),
    ))
}

/// Writes to an owned pipe end. A partial write is allowed.
pub fn pipe_write(handle: u32, input: &[u8], wait: bool) -> i64 {
    let request = PipeRequest { length: input.len() as u64, wait: u64::from(wait) };
    signed_result(syscall3(
        SYS_PIPE_WRITE,
        from_u32(handle),
        pointer(input.as_ptr()),
        pointer(core::ptr::addr_of!(request)),
    ))
}

/// Starts with streams, environment and an optional working directory.
pub fn run_start(options: &StartContextOptions, result: &mut StartResult) -> i64 {
    signed_result(syscall2(
        SYS_START,
        pointer(core::ptr::addr_of!(options.options)),
        mut_pointer(result as *mut StartResult),
    ))
}

/// Starts a program with explicit standard streams. Launch errors are returned
/// separately from the process ID and pipeline group.
pub fn run_stream(
    path: &str,
    args: &[&str],
    input: Stream<'_>,
    output: Stream<'_>,
    group: u32,
) -> Result<StartInfo, i32> {
    if args.len() > MAX_PROCESS_ARGS {
        return Err(-1);
    }
    let text_bytes = packed_len(args).ok_or(-1)?;
    let mut path_storage = [0u8; PATH_CAPACITY];
    if !path_buffer(path, &mut path_storage) {
        return Err(-1);
    }
    let mut input_path = [0u8; PATH_CAPACITY];
    let mut output_path = [0u8; PATH_CAPACITY];
    let input = match stream_spec(input, &mut input_path) {
        Ok(spec) => spec,
        Err(error) => return Err(error),
    };
    let output = match stream_spec(output, &mut output_path) {
        Ok(spec) => spec,
        Err(error) => return Err(error),
    };
    let mut storage =
        Temporary::new(pointer_size(args) + text_bytes).map_err(|error| error as i32)?;
    let pointers = pack_pointer_arguments(args, storage.bytes()).ok_or(-1)?;
    let options = StartOptions {
        path: pointer(path_storage.as_ptr()) as u64,
        argv: pointer(pointers.as_ptr()) as u64,
        argc: args.len() as u64,
        input,
        output,
        error: StreamSpec { kind: 0, handle: 0, path: 0 },
        group: u64::from(group),
    };
    let mut result = StartResult { pid: 0, error: 0, group: 0 };
    let call = syscall3(
        SYS_RUN_STREAM,
        pointer(core::ptr::addr_of!(options)),
        mut_pointer(core::ptr::addr_of_mut!(result)),
        ZERO,
    );
    if !result_equals(call, 0) {
        return Err(-2);
    }
    if result.error != 0 {
        return Err(result.error);
    }
    Ok(StartInfo { pid: result.pid, group: result.group })
}

/// Reads standard input. `wait=false` returns `-2` when no byte is ready.
/// Zero means end-of-input; positive values are byte counts.
pub fn read_stdin(output: &mut [u8], wait: bool) -> i64 {
    signed_result(syscall3(
        SYS_READ_STDIN,
        pointer(output.as_ptr()),
        from_usize(output.len()),
        from_bool(wait),
    ))
}

/// Writes to the error stream, which normally remains on the terminal.
pub fn write_error(bytes: &[u8]) -> i64 {
    signed_result(syscall2(
        SYS_WRITE_ERROR,
        pointer(bytes.as_ptr()),
        from_usize(bytes.len()),
    ))
}

/// Copies one `KEY=VALUE` text of the environment and returns its length. `None` if there
/// is none with this number, or if it does not fit with one byte to spare.
pub fn environment(index: usize, output: &mut [u8]) -> Option<usize> {
    if output.len() > PROCESS_TEXT_BYTES || output.is_empty() {
        return None;
    }
    let result = syscall3(
        SYS_ENVIRONMENT,
        from_usize(index),
        mut_pointer(output.as_mut_ptr()),
        from_usize(output.len()),
    );
    let length = length_result(result)?;
    (length < output.len()).then_some(length)
}

/// Copies the full path used to start this process and returns its length.
pub fn executable_path(output: &mut [u8]) -> Option<usize> {
    if output.len() > PATH_CAPACITY || output.is_empty() {
        return None;
    }
    let result = syscall2(
        SYS_EXECUTABLE_PATH,
        mut_pointer(output.as_mut_ptr()),
        from_usize(output.len()),
    );
    let length = length_result(result)?;
    (length < output.len()).then_some(length)
}

/// Copies the working directory and returns its length. 512 bytes are always enough.
pub fn current_dir(output: &mut [u8]) -> Option<usize> {
    if output.len() > PATH_CAPACITY || output.is_empty() {
        return None;
    }
    let result = syscall2(
        SYS_CURRENT_DIR,
        mut_pointer(output.as_mut_ptr()),
        from_usize(output.len()),
    );
    let length = length_result(result)?;
    (length < output.len()).then_some(length)
}

pub fn set_current_dir(path: &str) -> bool {
    let mut buffer = [0u8; PATH_CAPACITY];
    if !path_buffer(path, &mut buffer) { return false; }
    result_equals(syscall1(SYS_SET_CURRENT_DIR, pointer(buffer.as_ptr())), 0)
}

#[repr(C)]
struct RunContext {
    path: u64,
    argv: u64,
    argc: u64,
    envp: u64,
    envc: u64,
}

pub fn run_context(path: &str, args: &[&str], environment: &[&str]) -> i64 {
    let mut path_storage = [0u8; PATH_CAPACITY];
    if !path_buffer(path, &mut path_storage) {
        return -1;
    }
    let (Some(argument_bytes), Some(environment_bytes)) =
        (packed_len(args), packed_len(environment))
    else {
        return -1;
    };
    let mut storage = match Temporary::new(argument_bytes + environment_bytes) {
        Ok(storage) => storage,
        Err(error) => return error,
    };
    let bytes = storage.bytes();
    let (argument_storage, environment_storage) = bytes.split_at_mut(argument_bytes);
    if !pack_texts(args, argument_storage) || !pack_texts(environment, environment_storage) {
        return -1;
    }
    let options = RunContext {
        path: pointer(path_storage.as_ptr()) as u64,
        argv: pointer(argument_storage.as_ptr()) as u64,
        argc: args.len() as u64,
        envp: pointer(environment_storage.as_ptr()) as u64,
        envc: environment.len() as u64,
    };
    signed_result(syscall1(SYS_RUN_CONTEXT, pointer(core::ptr::addr_of!(options))))
}

pub fn environment_count() -> i64 {
    signed_result(syscall1(SYS_ENVIRONMENT_COUNT, ZERO))
}

pub fn argument_count() -> i64 {
    signed_result(syscall1(SYS_ARGUMENT_COUNT, ZERO))
}

pub fn argument(index: usize, output: &mut [u8]) -> Option<usize> {
    if output.len() > PROCESS_TEXT_BYTES || output.is_empty() {
        return None;
    }
    let result = length_result(syscall3(
        SYS_ARGUMENT,
        from_usize(index),
        mut_pointer(output.as_mut_ptr()),
        from_usize(output.len()),
    ));
    match result {
        Some(length) if length < output.len() => Some(length),
        _ => None,
    }
}

/// Trials a complete network configuration for one minute.
///
/// **Warning: applying ends all existing TCP and UDP connections.** The previous
/// complete configuration is restored unless `network_confirm` receives the
/// returned token before the deadline. This does not write a settings file.
pub fn network_apply(settings: &str) -> i64 {
    if settings.is_empty() || settings.len() > WRITE_CAPACITY {
        return -1;
    }
    signed_result(syscall2(
        SYS_NETWORK_APPLY,
        pointer(settings.as_ptr()),
        from_usize(settings.len()),
    ))
}

/// Confirms the exact pending apply token before its one-minute deadline.
pub fn network_confirm(token: u32) -> i64 {
    signed_result(syscall1(SYS_NETWORK_CONFIRM, from_u32(token)))
}

/// The address of this machine, whether it is connected, and its traffic.
pub fn network_info() -> NetworkInfo {
    let mut info = NetworkInfo::EMPTY;
    syscall1(SYS_NET_INFO, mut_pointer(core::ptr::addr_of_mut!(info)));
    info
}

/// The configured DNS server in network byte order, or zero if none is known.
pub fn dns_server() -> u32 {
    u32_result(syscall1(SYS_DNS_SERVER, ZERO))
}

/// Sends one ICMP request with a fixed 32-byte payload.
pub fn ping_send(ip: u32, sequence: u16) -> i64 {
    signed_result(syscall2(SYS_PING_SEND, from_u32(ip), from_u16(sequence)))
}

/// Returns the next answered sequence for this process, or -2 if none is ready.
pub fn ping_receive() -> i64 {
    signed_result(syscall1(SYS_PING_RECEIVE, ZERO))
}

pub fn terminal_create() -> i64 {
    signed_result(syscall1(SYS_TERMINAL_CREATE, ZERO))
}

pub fn terminal_bind(id: u64) -> i64 {
    let id = match target::from_u64(id) {
        Some(id) => id,
        None => return -1,
    };
    signed_result(syscall1(SYS_TERMINAL_BIND, id))
}

pub fn terminal_send(id: u64, scancode: u8) -> i64 {
    let id = match target::from_u64(id) {
        Some(id) => id,
        None => return -1,
    };
    signed_result(syscall2(SYS_TERMINAL_SEND, id, from_u8(scancode)))
}

pub fn terminal_read(id: u64, output: &mut [u8]) -> i64 {
    let id = match target::from_u64(id) {
        Some(id) => id,
        None => return -1,
    };
    signed_result(syscall3(
        SYS_TERMINAL_READ,
        id,
        mut_pointer(output.as_mut_ptr()),
        from_usize(output.len()),
    ))
}

pub fn terminal_write(id: u64, bytes: &[u8]) -> i64 {
    let id = match target::from_u64(id) {
        Some(id) => id,
        None => return -1,
    };
    signed_result(syscall3(
        SYS_TERMINAL_WRITE,
        id,
        pointer(bytes.as_ptr()),
        from_usize(bytes.len()),
    ))
}

pub fn terminal_recv(id: u64, output: &mut [u8]) -> i64 {
    let id = match target::from_u64(id) {
        Some(id) => id,
        None => return -1,
    };
    signed_result(syscall3(
        SYS_TERMINAL_RECV,
        id,
        mut_pointer(output.as_mut_ptr()),
        from_usize(output.len()),
    ))
}

/// Tells programs in a terminal how many columns and rows are visible.
pub fn terminal_resize(id: u64, columns: usize, rows: usize) -> i64 {
    let id = match target::from_u64(id) {
        Some(id) => id,
        None => return -1,
    };
    signed_result(syscall3(
        SYS_TERMINAL_RESIZE,
        id,
        from_usize(columns),
        from_usize(rows),
    ))
}

/// Ends the program that the shell of a terminal waits for. Returns `0`, or a
/// negative error if there is none.
pub fn terminal_interrupt(id: u64) -> i64 {
    match target::from_u64(id) {
        Some(id) => signed_result(syscall1(SYS_TERMINAL_INTERRUPT, id)),
        None => -1,
    }
}

/// Returns the columns and rows of the console.
pub fn console_size() -> (usize, usize) {
    let size = u32_result(syscall1(SYS_CONSOLE_SIZE, ZERO));
    ((size >> 16) as usize, (size & 0xffff) as usize)
}

/// Closes a terminal and ends the programs that still use it.
pub fn terminal_close(id: u64) -> i64 {
    let id = match target::from_u64(id) {
        Some(id) => id,
        None => return -1,
    };
    signed_result(syscall1(SYS_TERMINAL_CLOSE, id))
}

pub fn wait(pid: u32) -> i64 {
    signed_result(syscall1(15, from_u32(pid)))
}

/// Waits for a program that this one has started. The error is the negative result of
/// the call; the status of the program can have any value.
pub fn wait_status(pid: u32) -> Result<Ended, i64> {
    let mut ended = Ended { reason: 0, status: 0 };
    let result = syscall2(
        SYS_WAIT_STATUS,
        from_u32(pid),
        mut_pointer(core::ptr::addr_of_mut!(ended)),
    );
    if result == 0 {
        Ok(ended)
    } else {
        Err(signed_result(result))
    }
}

pub fn getpid() -> u32 {
    u32_result(syscall1(17, ZERO))
}

/// Sleeps until something happens that this program may be interested in, or
/// for at most `ticks` hundredths of a second. `u32::MAX` waits for over a year.
///
/// Events are keys, mouse movement, terminal output, network traffic, and the
/// start or end of a process, for any program. So look for work first, and call
/// this only if there was none. An event that arrives in between is remembered.
/// Returns `false` if the time ran out.
pub fn wait_event(ticks: u32) -> bool {
    result_equals(syscall1(SYS_WAIT_EVENT, from_u32(ticks)), 1)
}

/// Sleeps until one of `mask` or for at most `ticks` hundredths of a second.
/// Event bits are `EVENT_KEY`, `EVENT_NETWORK`, `EVENT_PROCESS`,
/// `EVENT_MESSAGE`, and `EVENT_OTHER`; zero waits only for the deadline.
pub fn wait_event_kind(ticks: u32, mask: u32) -> bool {
    result_equals(
        syscall2(SYS_WAIT_EVENT_KIND, from_u32(ticks), from_u32(mask)),
        1,
    )
}

pub const EVENT_KEY: u32 = 1;
pub const EVENT_NETWORK: u32 = 2;
pub const EVENT_PROCESS: u32 = 4;
pub const EVENT_MESSAGE: u32 = 8;
pub const EVENT_OTHER: u32 = 16;
pub const EVENT_ALL: u32 = 31;

/// Takes an unanswered Ctrl+C. The first call enables Ctrl+C handling.
pub fn interrupted() -> bool {
    result_equals(syscall1(SYS_INTERRUPTED, ZERO), 1)
}

pub fn yield_now() {
    let _ = syscall1(16, ZERO);
}

pub fn exit(status: u64) -> ! {
    if let Some(status) = target::from_u64(status) {
        syscall1(SYS_EXIT, status);
    }
    loop {
        core::hint::spin_loop();
    }
}

pub fn memory_map(length: usize) -> i64 {
    signed_result(syscall1(SYS_MEMORY_MAP, from_usize(length)))
}

pub fn memory_unmap(address: usize, length: usize) -> i64 {
    signed_result(syscall2(
        SYS_MEMORY_UNMAP,
        from_usize(address),
        from_usize(length),
    ))
}

/// Closes one page of extra memory to its program without freeing it.
pub fn memory_guard(address: usize) -> i64 {
    signed_result(syscall1(SYS_MEMORY_GUARD, from_usize(address)))
}

pub fn graphics_info(info: &mut GraphicsInfo) -> bool {
    result_equals(
        syscall1(SYS_GFX_INFO, mut_pointer(core::ptr::addr_of_mut!(*info))),
        1,
    )
}

pub fn graphics_draw(commands: &[DrawCommand]) -> bool {
    if commands.len() > 256 {
        return false;
    }
    result_equals(
        syscall2(
            SYS_GFX_DRAW,
            pointer(commands.as_ptr()),
            from_usize(commands.len()),
        ),
        1,
    )
}

/// Whether all rows of the image lie within `length` bytes.
fn image_fits(image: &Image, length: usize) -> bool {
    let rows = usize::try_from(image.height).unwrap_or(0);
    let width = usize::try_from(image.width).unwrap_or(0);
    let stride = (image.stride & !IMAGE_NATIVE) as usize;
    rows != 0 && length >= (rows - 1) * stride + width
}

/// Draws an image of palette numbers. The palette holds colors made with
/// `GraphicsInfo::rgb`.
pub fn graphics_image(image: &Image, pixels: &[u8], palette: &[u32; 256]) -> bool {
    if !image_fits(image, pixels.len()) {
        return false;
    }
    result_equals(
        syscall3(
            SYS_GFX_IMAGE,
            pointer(core::ptr::addr_of!(*image)),
            pointer(pixels.as_ptr()),
            pointer(palette.as_ptr()),
        ),
        1,
    )
}

/// Changes the size of the screen. Afterwards, get the new `graphics_info` and
/// draw everything. If this returns `false`, nothing has changed.
pub fn graphics_mode(width: u32, height: u32) -> bool {
    result_equals(syscall2(SYS_GFX_MODE, from_u32(width), from_u32(height)), 1)
}

/// How many pixels of the screen one of the program covers in each direction.
pub fn graphics_scale() -> u32 {
    let scale = syscall2(SYS_GFX_MODE, from_u32(GFX_MODE_SCALE), from_u32(0));
    if result_equals(scale, 2) {
        2
    } else {
        1
    }
}

/// Whether the screen can show this size filling it.
pub fn graphics_mode_fits(width: u32, height: u32) -> bool {
    let checked = width | GFX_MODE_CHECK;
    result_equals(syscall2(SYS_GFX_MODE, from_u32(checked), from_u32(height)), 1)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Battery {
    pub percent: u8,
    /// A cable supplies power, whether the battery is filling or full.
    pub charging: bool,
}

/// Returns the battery level, or `None` if there is no battery.
pub fn battery() -> Option<Battery> {
    let result = signed_result(syscall1(SYS_BATTERY, ZERO));
    if result < 0 {
        return None;
    }
    Some(Battery {
        percent: (result & 0xff) as u8,
        charging: result & (1 << 8) != 0,
    })
}

/// The current into the battery in mA, negative while it supplies the device,
/// and its voltage in mV. `None` if the system cannot measure them.
pub fn battery_flow() -> Option<(i32, u32)> {
    let result = signed_result(syscall1(SYS_BATTERY, from_u8(1)));
    if result < 0 {
        return None;
    }
    Some((i32::from(result as u16 as i16), (result >> 16) as u32))
}

pub fn graphics_present() -> bool {
    result_equals(syscall1(SYS_GFX_PRESENT, ZERO), 1)
}

pub fn graphics_cursor(x: i32, y: i32, color: u32) -> bool {
    result_equals(
        syscall3(SYS_GFX_CURSOR, from_i32(x), from_i32(y), from_u32(color)),
        1,
    )
}

pub fn mouse_event(event: &mut MouseEvent) -> bool {
    result_equals(
        syscall1(SYS_GFX_MOUSE, mut_pointer(core::ptr::addr_of_mut!(*event))),
        1,
    )
}

fn path_buffer(path: &str, output: &mut [u8]) -> bool {
    let bytes = path.as_bytes();
    if bytes.len() >= output.len() - 1 {
        return false;
    }
    output[..bytes.len()].copy_from_slice(bytes);
    output[bytes.len()] = 0;
    true
}

pub fn file_exists(path: &str) -> bool {
    let mut buffer = [0u8; FILE_PATH_CAPACITY];
    if !path_buffer(path, &mut buffer) {
        return false;
    }
    result_equals(syscall1(SYS_FS_EXISTS, pointer(buffer.as_ptr())), 1)
}

pub fn list_directory(path: &str, output: &mut [u8]) -> Option<usize> {
    if output.len() < LIST_DIRECTORY_CAPACITY {
        return None;
    }
    let mut buffer = [0u8; FILE_PATH_CAPACITY];
    if !path_buffer(path, &mut buffer) {
        return None;
    }
    let result = length_result(syscall2(
        SYS_FS_LIST,
        pointer(buffer.as_ptr()),
        mut_pointer(output.as_mut_ptr()),
    ));
    match result {
        Some(length) if length <= output.len() => Some(length),
        _ => None,
    }
}

/// Calls `visit` for every entry of a folder. `output` is reused for each page.
pub fn folder_entries(
    path: &str,
    output: &mut [u8],
    mut visit: impl FnMut(&[u8], bool, u64, u64),
) -> bool {
    let mut path_bytes = [0u8; FILE_PATH_CAPACITY];
    if !path_buffer(path, &mut path_bytes) {
        return false;
    }
    let mut request = FolderRequest {
        cursor: 0,
        capacity: output.len() as u64,
        returned: 0,
    };
    loop {
        let previous_cursor = request.cursor;
        if !result_equals(
            syscall3(
                SYS_FOLDER_READ,
                pointer(path_bytes.as_ptr()),
                mut_pointer(core::ptr::addr_of_mut!(request)),
                mut_pointer(output.as_mut_ptr()),
            ),
            0,
        ) {
            return false;
        }
        if request.returned == 0 {
            return true;
        }
        if request.cursor == previous_cursor {
            return false;
        }
        let end = output.len();
        let mut offset = 0usize;
        for _ in 0..request.returned {
            if end - offset < 24 {
                return false;
            }
            let size = u64::from_le_bytes(output[offset..offset + 8].try_into().unwrap());
            let time = u64::from_le_bytes(output[offset + 8..offset + 16].try_into().unwrap());
            let kind = u32::from_le_bytes(output[offset + 16..offset + 20].try_into().unwrap());
            let name_length = u32::from_le_bytes(output[offset + 20..offset + 24].try_into().unwrap()) as usize;
            let Some(length) = 24usize
                .checked_add(name_length)
                .and_then(|length| length.checked_add(7))
                .map(|length| length / 8 * 8)
            else {
                return false;
            };
            if length > end - offset || name_length == 0 {
                return false;
            }
            visit(
                &output[offset + 24..offset + 24 + name_length],
                kind == 2,
                size,
                time,
            );
            offset += length;
        }
    }
}

pub fn path_is_directory(path: &str) -> bool {
    let mut buffer = [0u8; FILE_PATH_CAPACITY];
    if !path_buffer(path, &mut buffer) {
        return false;
    }
    result_equals(syscall1(SYS_FS_IS_DIR, pointer(buffer.as_ptr())), 1)
}

/// A program-owned open file. The operating system closes it on process exit;
/// dropping this value closes it earlier.
pub struct File {
    handle: u32,
    position: u64,
}

impl File {
    pub fn open(path: &str) -> Option<Self> {
        Self::open_with_flags(path, FILE_FLAG_READ)
    }

    pub fn create(path: &str) -> Option<Self> {
        Self::open_with_flags(
            path,
            FILE_FLAG_READ | FILE_FLAG_WRITE | FILE_FLAG_CREATE | FILE_FLAG_TRUNCATE,
        )
    }

    pub fn open_with_flags(path: &str, flags: u64) -> Option<Self> {
        let mut buffer = [0u8; FILE_PATH_CAPACITY];
        if !path_buffer(path, &mut buffer) {
            return None;
        }
        let handle = length_result(syscall2(
            SYS_FILE_OPEN,
            pointer(buffer.as_ptr()),
            flags as usize,
        ))?;
        let handle = u32::try_from(handle).ok()?;
        Some(Self { handle, position: 0 })
    }

    pub fn read(&mut self, output: &mut [u8]) -> Option<usize> {
        if self.handle == 0 {
            return None;
        }
        if output.is_empty() {
            return Some(0);
        }
        let length = output.len().min(FILE_READ_CAPACITY);
        let request = FileRequest { position: self.position, length: length as u64 };
        let result = length_result(syscall3(
            SYS_FILE_READ,
            from_u32(self.handle),
            mut_pointer(output.as_mut_ptr()),
            pointer(core::ptr::addr_of!(request)),
        ))?;
        if result > length {
            return None;
        }
        self.position += result as u64;
        Some(result)
    }

    pub fn write(&mut self, data: &[u8]) -> Option<usize> {
        if self.handle == 0 {
            return None;
        }
        let mut written = 0;
        while written < data.len() {
            let count = (data.len() - written).min(FILE_READ_CAPACITY);
            let request = FileRequest {
                position: self.position,
                length: count as u64,
            };
            let result = length_result(syscall3(
                SYS_FILE_WRITE,
                from_u32(self.handle),
                pointer(data[written..].as_ptr()),
                pointer(core::ptr::addr_of!(request)),
            ))?;
            if result > count {
                return None;
            }
            written += result;
            self.position += result as u64;
            if result != count {
                return Some(written);
            }
        }
        Some(written)
    }

    /// Sets the absolute byte position for the next read or write.
    pub fn seek(&mut self, position: u64) -> Option<u64> {
        if self.handle == 0 {
            return None;
        }
        let mut request = FileRequest { position, length: 0 };
        let result = syscall2(
            SYS_FILE_SEEK,
            from_u32(self.handle),
            mut_pointer(core::ptr::addr_of_mut!(request)),
        );
        if !result_equals(result, 0) {
            return None;
        }
        self.position = request.position;
        Some(self.position)
    }

    pub fn close(&mut self) -> bool {
        if self.handle == 0 {
            return true;
        }
        let result = syscall1(SYS_FILE_CLOSE, from_u32(self.handle));
        if result_equals(result, 0) {
            self.handle = 0;
            true
        } else {
            false
        }
    }
}

impl Drop for File {
    fn drop(&mut self) {
        let _ = self.close();
    }
}

pub fn file_status(path: &str) -> Option<FileStatus> {
    let mut buffer = [0u8; FILE_PATH_CAPACITY];
    if !path_buffer(path, &mut buffer) {
        return None;
    }
    let mut status = FileStatus { size: 0, kind: 0, time: 0 };
    if !result_equals(
        syscall2(
            SYS_FILE_STATUS,
            pointer(buffer.as_ptr()),
            mut_pointer(core::ptr::addr_of_mut!(status)),
        ),
        0,
    ) {
        return None;
    }
    Some(status)
}

pub fn read_file(path: &str, output: &mut [u8]) -> Option<usize> {
    if output.len() < FILE_READ_CAPACITY {
        return None;
    }
    let mut buffer = [0u8; FILE_PATH_CAPACITY];
    if !path_buffer(path, &mut buffer) {
        return None;
    }
    let result = length_result(syscall2(
        SYS_FS_READ,
        pointer(buffer.as_ptr()),
        mut_pointer(output.as_mut_ptr()),
    ));
    match result {
        Some(length) if length <= output.len() => Some(length),
        _ => None,
    }
}

/// Reads a part of a file, at most 64 KiB at once. Returns the number of bytes,
/// which is smaller than the output only at the end of the file.
pub fn read_file_range(path: &str, offset: u64, output: &mut [u8]) -> Option<usize> {
    let mut buffer = [0u8; FILE_PATH_CAPACITY];
    if !path_buffer(path, &mut buffer) {
        return None;
    }
    let length = output.len().min(FILE_READ_CAPACITY);
    let range = FileRange { offset, length: length as u64 };
    let result = length_result(syscall3(
        SYS_FS_READ_RANGE,
        pointer(buffer.as_ptr()),
        pointer(core::ptr::addr_of!(range)),
        mut_pointer(output.as_mut_ptr()),
    ));
    result.filter(|read| *read <= length)
}

/// Stages a kernel image for one trial at the next restart. Returns zero on
/// success, -1 on the unsupported Raspberry Pi, or a target-specific error.
pub fn kernel_install(path: &str) -> i64 {
    let mut buffer = [0u8; PATH_CAPACITY];
    if !path_buffer(path, &mut buffer) {
        return -1;
    }
    signed_result(syscall1(SYS_KERNEL_INSTALL, pointer(buffer.as_ptr())))
}

/// Stages a verified PC BIOS USB kernel when `source` is given, or publishes
/// the staged set when it is absent. Only numbered physical mounts are accepted.
pub fn kernel_usb(target: &str, source: Option<&str>, size: u32, sha256: &[u8; 32]) -> i64 {
    let mut target_path = [0; PATH_CAPACITY];
    let mut source_path = [0; PATH_CAPACITY];
    if !path_buffer(target, &mut target_path) || source.is_some_and(|path| !path_buffer(path, &mut source_path)) {
        return -1;
    }
    let mut expected = [0; 36];
    expected[..4].copy_from_slice(&size.to_le_bytes());
    expected[4..].copy_from_slice(sha256);
    let source = source.map_or(ZERO, |_| pointer(source_path.as_ptr()));
    signed_result(syscall3(SYS_KERNEL_USB, pointer(target_path.as_ptr()), source, pointer(expected.as_ptr())))
}

/// Makes the previous tablet card kernel the selection for the next recovery boot.
/// Returns 0 on success, -1 on unsupported systems, -2 without a previous kernel,
/// -3 if validation or card I/O failed, or -7 without the prepared files.
pub fn kernel_rollback() -> i64 {
    signed_result(syscall1(SYS_KERNEL_ROLLBACK, ZERO))
}

/// Returns the running tablet kernel's build ID, not the card's selected image.
pub fn kernel_version() -> Option<u32> {
    let mut bytes = [0u8; 4];
    (signed_result(syscall1(SYS_KERNEL_VERSION, mut_pointer(bytes.as_mut_ptr()))) == 0)
        .then(|| u32::from_le_bytes(bytes))
}

/// Starts the tablet kernel image at `path` without a reset, if it has the
/// SHA-256 `digest`, when one is given. Returns only on an error: -1 if the file
/// cannot be read or the system cannot do this, -2 for another digest, -3 if it
/// is no tablet kernel.
pub fn kernel_reload(path: &str, digest: Option<&[u8; 32]>) -> i64 {
    let mut buffer = [0u8; PATH_CAPACITY];
    if !path_buffer(path, &mut buffer) {
        return -1;
    }
    let digest = digest.map_or(ZERO, |digest| pointer(digest.as_ptr()));
    signed_result(syscall2(SYS_KERNEL_RELOAD, pointer(buffer.as_ptr()), digest))
}

/// Flashes one raw image on the tablet after confirming its exact card.
/// The report contains the image length, sector count and SHA-256.
pub fn sd_flash(path: &str, serial: u32, sectors: u64, report: &mut SdFlashReport) -> i64 {
    let mut buffer = [0u8; PATH_CAPACITY];
    if !path_buffer(path, &mut buffer) {
        return -1;
    }
    let confirmation = SdFlashConfirmation::new(serial, sectors);
    signed_result(syscall3(
        SYS_SD_FLASH,
        pointer(buffer.as_ptr()),
        pointer(core::ptr::addr_of!(confirmation)),
        mut_pointer(report),
    ))
}

pub fn write_file(path: &str, data: &[u8]) -> bool {
    let mut buffer = [0u8; FILE_PATH_CAPACITY];
    if !path_buffer(path, &mut buffer) {
        return false;
    }
    result_equals(
        syscall3(
            SYS_FS_WRITE,
            pointer(buffer.as_ptr()),
            pointer(data.as_ptr()),
            from_usize(data.len()),
        ),
        0,
    )
}

pub fn delete_file(path: &str) -> bool {
    let mut buffer = [0u8; FILE_PATH_CAPACITY];
    if !path_buffer(path, &mut buffer) {
        return false;
    }
    result_equals(syscall1(SYS_FS_DELETE, pointer(buffer.as_ptr())), 1)
}

pub fn make_directory(path: &str) -> bool {
    let mut buffer = [0u8; FILE_PATH_CAPACITY];
    if !path_buffer(path, &mut buffer) {
        return false;
    }
    result_equals(syscall1(SYS_FS_MAKE_DIR, pointer(buffer.as_ptr())), 1)
}

pub fn rename(from: &str, to: &str) -> bool {
    let mut source = [0u8; FILE_PATH_CAPACITY];
    let mut destination = [0u8; FILE_PATH_CAPACITY];
    if !path_buffer(from, &mut source) || !path_buffer(to, &mut destination) {
        return false;
    }
    result_equals(
        syscall2(
            SYS_FS_RENAME,
            pointer(source.as_ptr()),
            pointer(destination.as_ptr()),
        ),
        1,
    )
}

pub fn set_length(path: &str, length: u64) -> bool {
    let mut buffer = [0u8; FILE_PATH_CAPACITY];
    let Some(length) = from_u64(length) else {
        return false;
    };
    if !path_buffer(path, &mut buffer) {
        return false;
    }
    result_equals(
        syscall3(SYS_FS_SET_LENGTH, pointer(buffer.as_ptr()), length, ZERO),
        1,
    )
}

/// Like [`random`], but only from a hardware generator, as secret keys need it.
/// Returns `false` on a machine without one.
pub fn secure_random(output: &mut [u8]) -> bool {
    result_equals(syscall3(
        SYS_RANDOM,
        mut_pointer(output.as_mut_ptr()),
        from_usize(output.len()),
        from_u32(1),
    ), 1)
}

/// Fills at most 256 bytes with random numbers.
pub fn random(output: &mut [u8]) -> bool {
    result_equals(syscall3(
        SYS_RANDOM,
        mut_pointer(output.as_mut_ptr()),
        from_usize(output.len()),
        ZERO,
    ), 1)
}

pub fn socket() -> i64 {
    signed_result(syscall1(SYS_NET_SOCKET, ZERO))
}

pub fn bind(fd: u64, port: u16) -> i64 {
    let fd = match target::from_u64(fd) {
        Some(fd) => fd,
        None => return -1,
    };
    signed_result(syscall2(SYS_NET_BIND, fd, from_u16(port)))
}

pub fn listen(fd: u64) -> i64 {
    let fd = match target::from_u64(fd) {
        Some(fd) => fd,
        None => return -1,
    };
    signed_result(syscall1(SYS_NET_LISTEN, fd))
}

pub const CONNECT_CONNECTED: i64 = 0;
pub const CONNECT_WOULD_BLOCK: i64 = -2;
pub const CONNECT_REFUSED: i64 = -4;
pub const CONNECT_TIMEOUT: i64 = -5;
pub const CONNECT_NO_ROUTE: i64 = -6;

/// IPv6 addresses cross the ABI as sixteen network-order bytes.
pub fn address6() -> Option<core::net::Ipv6Addr> {
    let mut bytes = [0u8; 16];
    let result = signed_result(syscall1(SYS_NET_ADDRESS6, mut_pointer(bytes.as_mut_ptr())));
    (result == 0).then(|| bytes.into())
}

pub fn peer6(fd: u64) -> Option<core::net::SocketAddrV6> {
    let mut bytes = [0u8; 16];
    let port = signed_result(syscall2(SYS_NET_PEER6, target::from_u64(fd)?, mut_pointer(bytes.as_mut_ptr())));
    Some(core::net::SocketAddrV6::new(bytes.into(), u16::try_from(port).ok()?, 0, 0))
}

pub fn ping_send6(ip: core::net::Ipv6Addr, sequence: u16) -> i64 {
    signed_result(syscall2(SYS_PING_SEND6, pointer(ip.octets().as_ptr()), from_u16(sequence)))
}

pub fn bind6(fd: u64, ip: core::net::Ipv6Addr, port: u16) -> i64 {
    let Some(fd) = target::from_u64(fd) else { return -1; };
    signed_result(syscall3(SYS_NET_BIND6, fd, pointer(ip.octets().as_ptr()), from_u16(port)))
}

pub fn connect6(fd: u64, ip: core::net::Ipv6Addr, port: u16) -> i64 {
    let Some(fd) = target::from_u64(fd) else { return -1; };
    signed_result(syscall3(SYS_NET_CONNECT6, fd, pointer(ip.octets().as_ptr()), from_u16(port)))
}

/// Returns one datagram and its real source, even without a connected peer.
pub fn udp_recv_from6(fd: u64, output: &mut [u8]) -> Result<(usize, core::net::SocketAddrV6), i64> {
    let fd = target::from_u64(fd).ok_or(-1i64)?;
    let mut packet = [0u8; 18 + 1452];
    let capacity = 18 + output.len().min(1452);
    let result = signed_result(syscall3(SYS_UDP_RECV6, fd, mut_pointer(packet.as_mut_ptr()), from_usize(capacity)));
    if result < 18 { return Err(result); }
    let length = result as usize - 18;
    output[..length].copy_from_slice(&packet[18..18 + length]);
    let ip = core::net::Ipv6Addr::from(<[u8; 16]>::try_from(&packet[..16]).unwrap());
    let port = u16::from_be_bytes([packet[16], packet[17]]);
    Ok((length, core::net::SocketAddrV6::new(ip, port, 0, 0)))
}

pub fn udp_connect6(fd: u64, ip: core::net::Ipv6Addr, port: u16) -> i64 {
    let Some(fd) = target::from_u64(fd) else { return -1; };
    signed_result(syscall3(SYS_UDP_CONNECT6, fd, pointer(ip.octets().as_ptr()), from_u16(port)))
}

/// Starts a connection, or reports its state on a later call.
pub fn connect(fd: u64, ip: u32, port: u16) -> i64 {
    let fd = match target::from_u64(fd) {
        Some(fd) => fd,
        None => return -1,
    };
    signed_result(syscall3(
        SYS_NET_CONNECT,
        fd,
        from_u32(ip),
        from_u16(port),
    ))
}

/// Returns a new descriptor for the next client; the listener stays open.
pub fn accept(fd: u64) -> i64 {
    let fd = match target::from_u64(fd) {
        Some(fd) => fd,
        None => return -1,
    };
    signed_result(syscall1(SYS_NET_ACCEPT, fd))
}

pub fn send(fd: u64, bytes: &[u8]) -> i64 {
    let fd = match target::from_u64(fd) {
        Some(fd) => fd,
        None => return -1,
    };
    signed_result(syscall3(
        SYS_NET_SEND,
        fd,
        pointer(bytes.as_ptr()),
        from_usize(bytes.len()),
    ))
}

pub fn recv(fd: u64, output: &mut [u8]) -> i64 {
    let fd = match target::from_u64(fd) {
        Some(fd) => fd,
        None => return -1,
    };
    signed_result(syscall3(
        SYS_NET_RECV,
        fd,
        mut_pointer(output.as_mut_ptr()),
        from_usize(output.len()),
    ))
}

pub fn close(fd: u64) -> i64 {
    let fd = match target::from_u64(fd) {
        Some(fd) => fd,
        None => return -1,
    };
    signed_result(syscall1(SYS_NET_CLOSE, fd))
}

pub fn udp_socket() -> i64 {
    signed_result(syscall1(SYS_UDP_SOCKET, ZERO))
}

pub fn udp_bind(fd: u64, port: u16) -> i64 {
    let fd = match target::from_u64(fd) {
        Some(fd) => fd,
        None => return -1,
    };
    signed_result(syscall2(SYS_UDP_BIND, fd, from_u16(port)))
}

pub fn udp_connect(fd: u64, destination_ip: u32, destination_port: u16) -> i64 {
    let fd = match target::from_u64(fd) {
        Some(fd) => fd,
        None => return -1,
    };
    signed_result(syscall3(
        SYS_UDP_CONNECT,
        fd,
        from_u32(destination_ip),
        from_u16(destination_port),
    ))
}

pub fn udp_send(fd: u64, bytes: &[u8]) -> i64 {
    let fd = match target::from_u64(fd) {
        Some(fd) => fd,
        None => return -1,
    };
    signed_result(syscall3(
        SYS_UDP_SEND,
        fd,
        pointer(bytes.as_ptr()),
        from_usize(bytes.len()),
    ))
}

pub fn udp_recv(fd: u64, output: &mut [u8]) -> i64 {
    let fd = match target::from_u64(fd) {
        Some(fd) => fd,
        None => return -1,
    };
    signed_result(syscall3(
        SYS_UDP_RECV,
        fd,
        mut_pointer(output.as_mut_ptr()),
        from_usize(output.len()),
    ))
}

pub fn udp_close(fd: u64) -> i64 {
    let fd = match target::from_u64(fd) {
        Some(fd) => fd,
        None => return -1,
    };
    signed_result(syscall1(SYS_UDP_CLOSE, fd))
}

/// Starts a background scan. Returns 0 when the request was queued.
pub fn wifi_scan() -> i64 {
    signed_result(syscall1(SYS_WIFI_SCAN, ZERO))
}

/// Copies up to `output.len()` scanned networks and returns their count.
pub fn wifi_networks(output: &mut [WifiNetwork]) -> i64 {
    signed_result(syscall3(
        SYS_WIFI_NETWORKS,
        mut_pointer(output.as_mut_ptr()),
        from_usize(output.len()),
        ZERO,
    ))
}

/// Queues a WPA2 connection request. The password is not retained by the SDK.
pub fn wifi_connect(credentials: &WifiCredentials) -> i64 {
    signed_result(syscall1(
        SYS_WIFI_CONNECT,
        pointer(core::ptr::addr_of!(*credentials)),
    ))
}

/// Copies the current wireless state. Returns 0 on success.
pub fn wifi_status(status: &mut WifiStatus) -> i64 {
    signed_result(syscall1(
        SYS_WIFI_STATUS,
        mut_pointer(core::ptr::addr_of_mut!(*status)),
    ))
}

#[cfg(test)]
mod packing_tests {
    use super::*;

    #[test]
    fn packing_accepts_the_exact_byte_limit() {
        let text = "a".repeat(PROCESS_TEXT_BYTES - 1);
        let texts = [text.as_str()];
        assert_eq!(packed_len(&texts), Some(PROCESS_TEXT_BYTES));
        let mut storage = std::vec![0; PROCESS_TEXT_BYTES];
        assert!(pack_texts(&texts, &mut storage));
        assert_eq!(storage[PROCESS_TEXT_BYTES - 1], 0);
    }

    #[test]
    fn pointers_lead_to_the_texts_behind_them() {
        let texts = ["first word", "", "last"];
        let mut storage = std::vec![0 as target::Word; 16];
        let bytes = unsafe {
            core::slice::from_raw_parts_mut(storage.as_mut_ptr().cast::<u8>(), 16 * size_of::<target::Word>())
        };
        let start = bytes.as_ptr() as usize;
        let pointers = pack_pointer_arguments(&texts, bytes).unwrap();
        let first = start + pointer_size(&texts);
        assert_eq!(pointers.iter().map(|at| *at as usize - first).collect::<std::vec::Vec<_>>(), [0, 11, 12]);
        let mut small = [0; 8];
        assert!(pack_pointer_arguments(&texts, &mut small).is_none());
    }

    #[test]
    fn packing_rejects_one_byte_too_much() {
        let text = "a".repeat(PROCESS_TEXT_BYTES);
        let texts = [text.as_str()];
        assert_eq!(packed_len(&texts), None);
        let mut storage = std::vec![0; PROCESS_TEXT_BYTES];
        assert!(!pack_texts(&texts, &mut storage), "no space for the zero byte");
    }

    #[test]
    fn packing_rejects_a_zero_byte_inside_text() {
        let texts = ["before\0after"];
        assert_eq!(packed_len(&texts), None);
        let mut storage = [0; 32];
        assert!(!pack_texts(&texts, &mut storage));
    }
}

#[cfg(test)]
mod image_tests {
    use super::*;

    #[test]
    fn the_native_bit_is_not_part_of_the_stride() {
        let image = Image { x: 0, y: 0, width: 4, height: 3, stride: 8 | IMAGE_NATIVE };
        assert!(image_fits(&image, 2 * 8 + 4));
        assert!(!image_fits(&image, 2 * 8 + 3));
    }
}
