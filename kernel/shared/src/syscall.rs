//! System call numbers, and the calls that work the same on every target.
//!
//! Each target reads the number and arguments from its registers, answers the
//! calls that need its own drivers, and passes the others to [`dispatch`].

use crate::{console, file_calls, keyboard_layout, net, terminal_calls, text_log};
use crate::process::{
    ProcessTable, ARGUMENT_BYTES, EXECUTABLE_PATH_CAPACITY, EXIT_INTERRUPT, TERMINAL_CLOSED,
    WORKING_DIRECTORY_CAPACITY,
};
use crate::runtime::{self, locked, Target, ERROR_BUSY, ERROR_FULL, ERROR_NOT_FOUND};

/// Entries in the snapshot retained for older programs.
pub const SNAPSHOT_PROCESSES: usize = 16;
const PROCESS_LIST_CAPACITY: usize = 32;

pub const SYS_EXIT: u64 = 0;
pub const SYS_WRITE_CHAR: u64 = 1;
pub const SYS_READ_CHAR: u64 = 2;
pub const SYS_FS_LIST: u64 = 3;
pub const SYS_FS_READ: u64 = 4;
pub const SYS_FS_IS_DIR: u64 = 5;
pub const SYS_TRANSLATE: u64 = 6;
pub const SYS_LAYOUT_RELOAD: u64 = 7;
pub const SYS_WRITE_UNICODE: u64 = 8;
pub const SYS_CLEAR_SCREEN: u64 = 9;
pub const SYS_SET_CURSOR: u64 = 10;
pub const SYS_WRITE_VGA: u64 = 11;
pub const SYS_FS_EXISTS: u64 = 12;
pub const SYS_FS_WRITE: u64 = 13;
pub const SYS_RUN: u64 = 14;
pub const SYS_WAIT: u64 = 15;
pub const SYS_YIELD: u64 = 16;
pub const SYS_GETPID: u64 = 17;
pub const SYS_GFX_INFO: u64 = 18;
pub const SYS_GFX_DRAW: u64 = 19;
pub const SYS_GFX_PRESENT: u64 = 20;
pub const SYS_GFX_MOUSE: u64 = 21;
pub const SYS_WRITE_BYTES: u64 = 22;
pub const SYS_PS: u64 = 23;
pub const SYS_KILL: u64 = 24;
pub const SYS_NET_SOCKET: u64 = 25;
pub const SYS_NET_BIND: u64 = 26;
pub const SYS_NET_LISTEN: u64 = 27;
pub const SYS_NET_ACCEPT: u64 = 28;
pub const SYS_NET_RECV: u64 = 29;
pub const SYS_NET_SEND: u64 = 30;
pub const SYS_NET_CLOSE: u64 = 31;
pub const SYS_RUN_WITH_ARGS: u64 = 32;
pub const SYS_ARGUMENT_COUNT: u64 = 33;
pub const SYS_ARGUMENT: u64 = 34;
pub const SYS_TERMINAL_CREATE: u64 = 35;
pub const SYS_TERMINAL_BIND: u64 = 36;
pub const SYS_TERMINAL_SEND: u64 = 37;
pub const SYS_TERMINAL_READ: u64 = 38;
pub const SYS_TERMINAL_WRITE: u64 = 39;
pub const SYS_TERMINAL_RECV: u64 = 40;
pub const SYS_TERMINAL_CLOSE: u64 = 41;
pub const SYS_GFX_CURSOR: u64 = 42;
pub const SYS_UDP_SOCKET: u64 = 43;
pub const SYS_UDP_BIND: u64 = 44;
pub const SYS_UDP_CONNECT: u64 = 45;
pub const SYS_UDP_SEND: u64 = 46;
pub const SYS_UDP_RECV: u64 = 47;
pub const SYS_UDP_CLOSE: u64 = 48;
pub const SYS_MEMORY_MAP: u64 = 49;
pub const SYS_MEMORY_UNMAP: u64 = 50;
pub const SYS_MEMORY_GUARD: u64 = 137;
/// Access of a module to its USB device, described in [`crate::usb_abi`].
pub const SYS_USB: u64 = 138;
/// Copy-based access of a module to one network adapter; see [`crate::net_adapter_abi`].
pub const SYS_NET_ADAPTER: u64 = 139;
/// The module which drives the Wi-Fi stick; see [`crate::wifi_driver_abi`].
pub const SYS_WIFI_DRIVER: u64 = 140;
pub const SYS_TERMINAL_RESIZE: u64 = 51;
pub const SYS_CONSOLE_SIZE: u64 = 52;
pub const SYS_WAIT_EVENT: u64 = 53;
pub const SYS_TERMINAL_INTERRUPT: u64 = 54;
pub const SYS_FS_READ_RANGE: u64 = 55;
pub const SYS_GFX_IMAGE: u64 = 56;
pub const SYS_GFX_MODE: u64 = 57;
/// Set in the width of [`SYS_GFX_MODE`] to only ask whether the size fills the
/// screen.
pub const GFX_MODE_CHECK: u64 = 1 << 31;
/// As the width of [`SYS_GFX_MODE`], only asks how many pixels of the screen one
/// of the program covers in each direction.
pub const GFX_MODE_SCALE: u64 = 1 << 30;
pub const SYS_PROCESS_NAME: u64 = 58;
pub const SYS_NET_INFO: u64 = 59;
pub const SYS_TICKS: u64 = 60;
pub const SYS_SYSTEM_INFO: u64 = 61;
pub const SYS_PROCESS_LIST: u64 = 62;
pub const SYS_DNS_SERVER: u64 = 63;
pub const SYS_PING_SEND: u64 = 64;
pub const SYS_PING_RECEIVE: u64 = 65;
pub const SYS_FS_DELETE: u64 = 66;
pub const SYS_NET_CONNECT: u64 = 67;
pub const SYS_NET_ADDRESS6: u64 = 142;
pub const SYS_NET_BIND6: u64 = 143;
pub const SYS_NET_CONNECT6: u64 = 144;
pub const SYS_UDP_CONNECT6: u64 = 145;
pub const SYS_PING_SEND6: u64 = 146;
pub const SYS_NET_PEER6: u64 = 147;
pub const SYS_UDP_RECV6: u64 = 148;
pub const SYS_SATA: u64 = 149;
pub const SYS_EXECUTABLE_PATH: u64 = 150;
pub const SYS_KERNEL_USB: u64 = 151;
/// Tablet only: stream one raw image after exact card confirmation.
pub const SYS_SD_FLASH: u64 = 152;
/// Trial a complete live network configuration.
pub const SYS_NETWORK_APPLY: u64 = 153;
/// Confirm the exact pending network configuration.
pub const SYS_NETWORK_CONFIRM: u64 = 154;
pub const SATA_MOUNT_RO: u64 = 0;
pub const SATA_MOUNT_RW: u64 = 1;
pub const SATA_UNMOUNT: u64 = 2;
pub const SATA_INVALID: u64 = 1;
pub const SATA_BUSY: u64 = 2;
pub const SATA_NO_DRIVE: u64 = 3;
pub const SATA_NO_VOLUME: u64 = 4;
pub const SATA_NOT_MOUNTED: u64 = 5;
pub const SATA_FLUSH_FAILED: u64 = 6;
pub const SATA_UNAVAILABLE: u64 = u64::MAX;
pub const SYS_FS_MAKE_DIR: u64 = 68;
pub const SYS_RANDOM: u64 = 69;
pub const SYS_REGISTER: u64 = 70;
pub const SYS_UNREGISTER: u64 = 71;
pub const SYS_CALL: u64 = 72;
pub const SYS_RECEIVE: u64 = 73;
pub const SYS_REPLY: u64 = 74;
pub const SYS_SHARE_CREATE: u64 = 75;
pub const SYS_SHARE_MAP: u64 = 76;
pub const SYS_SHARE_UNMAP: u64 = 77;
pub const SYS_LOG_READ: u64 = 78;
pub const SYS_RESTART: u64 = 79;
pub const SYS_INTERRUPTED: u64 = 80;
pub const SYS_MODULE_STATUS: u64 = 81;
pub const SYS_MODULE_CONTROL: u64 = 82;
pub const SYS_MODULE_LIST: u64 = 83;
pub const SYS_WIFI_SCAN: u64 = 84;
pub const SYS_WIFI_NETWORKS: u64 = 85;
pub const SYS_WIFI_CONNECT: u64 = 86;
pub const SYS_WIFI_STATUS: u64 = 87;
pub const SYS_CLOCK: u64 = 88;
pub const SYS_DATE: u64 = 89;
pub const SYS_PIPE_CREATE: u64 = 90;
pub const SYS_RUN_STREAM: u64 = 91;
pub const SYS_READ_STDIN: u64 = 92;
pub const SYS_WRITE_ERROR: u64 = 93;
pub const SYS_WAIT_EVENT_KIND: u64 = 94;
pub const SYS_AUDIO: u64 = 136;
pub const SYS_RUN_CONTEXT: u64 = 101;
pub const SYS_ENVIRONMENT_COUNT: u64 = 102;
pub const SYS_ENVIRONMENT: u64 = 103;
pub const SYS_CURRENT_DIR: u64 = 104;
pub const SYS_SET_CURRENT_DIR: u64 = 105;
/// Stages a kernel for one trial. PC and tablet return 0 on success; targets
/// without a handler, including the Raspberry Pi, return -1.
pub const SYS_KERNEL_INSTALL: u64 = 95;
/// Tablet only: starts the kernel image at the path without a reset. The second
/// argument is 0 or points to the SHA-256 which the file must have.
pub const SYS_KERNEL_RELOAD: u64 = 96;
pub const SYS_KERNEL_ROLLBACK: u64 = 97;
pub const SYS_KERNEL_VERSION: u64 = 98;
/// Battery percent in bits 0..7 and whether a cable supplies power in bit 8, or -1
/// if there is no battery.
pub const SYS_BATTERY: u64 = 100;
pub const SYS_FS_RENAME: u64 = 106;
pub const SYS_FS_SET_LENGTH: u64 = 107;
pub const SYS_FILE_OPEN: u64 = 108;
pub const SYS_FILE_READ: u64 = 109;
pub const SYS_FILE_WRITE: u64 = 120;
pub const SYS_FILE_SEEK: u64 = 121;
pub const SYS_FILE_CLOSE: u64 = 122;
pub const SYS_FILE_STATUS: u64 = 123;
pub const SYS_FOLDER_READ: u64 = 124;
pub const SYS_WAIT_STATUS: u64 = 126;
pub const SYS_THREAD_START: u64 = 127;
pub const SYS_THREAD_START_GROW: u64 = 141;
pub const SYS_THREAD_EXIT: u64 = 128;
pub const SYS_FUTEX_WAIT: u64 = 129;
pub const SYS_FUTEX_WAKE: u64 = 130;
pub const SYS_THREAD_NUMBER: u64 = 131;
pub const SYS_PIPE_READ: u64 = 132;
pub const SYS_PIPE_WRITE: u64 = 133;
pub const SYS_START: u64 = 134;
pub const SYS_SHARE_DISCARD: u64 = 135;

pub const PATH_CAPACITY: usize = 512;
const NETWORK_CONFIG_CAPACITY: usize = 4096;
/// The program must offer this much space to read a whole file.
pub const READ_CAPACITY: usize = 65536;
/// The most text that one call can write.
pub const WRITE_CAPACITY: u64 = 4096;

pub const ERROR_INVALID_PATH: u64 = u64::MAX;
pub const ERROR_INVALID_OUTPUT: u64 = u64::MAX - 1;
pub const ERROR_FILESYSTEM: u64 = u64::MAX - 2;

/// A negative number in the register of a 64-bit target. Its low half is the
/// same number on a 32-bit target.
fn negative(error: i32) -> u64 {
    i64::from(error) as u64
}

/// Answers a call, or returns -1 for an unknown number.
pub fn dispatch<T: Target>(number: u64, first: u64, second: u64, third: u64) -> u64 {
    runtime::reap_finished_threads::<T>();
    if number != SYS_SHARE_UNMAP && number != SYS_SHARE_DISCARD {
        crate::messages::retry_discards::<T>();
    }
    let result = dispatch_inner::<T>(number, first, second, third);
    if number != SYS_SHARE_DISCARD {
        crate::messages::retry_discards::<T>();
    }
    result
}

fn dispatch_inner<T: Target>(number: u64, first: u64, second: u64, third: u64) -> u64 {
    match number {
        SYS_EXIT => runtime::exit::<T>(first as i32),
        SYS_RUN => started::<T>(run::<T>(first, 0, 0)),
        SYS_RUN_WITH_ARGS => started::<T>(run::<T>(first, second, third)),
        SYS_WAIT => wait::<T>(first),
        SYS_WAIT_STATUS => wait_status::<T>(first, second),
        SYS_THREAD_START => crate::thread::start::<T>(first),
        SYS_THREAD_START_GROW => crate::thread::start_grow::<T>(first),
        SYS_THREAD_EXIT => crate::thread::exit::<T>(first),
        SYS_FUTEX_WAIT => crate::thread::futex_wait::<T>(first, second as u32, third as u32),
        SYS_FUTEX_WAKE => crate::thread::futex_wake::<T>(first, second as u32),
        SYS_THREAD_NUMBER => crate::thread::number::<T>(),
        SYS_PIPE_READ => crate::io::pipe_read_call::<T>(first, second, third),
        SYS_PIPE_WRITE => crate::io::pipe_write_call::<T>(first, second, third),
        SYS_START => started::<T>(start_owned::<T>(first, second)),
        SYS_KILL => kill::<T>(first),
        SYS_INTERRUPTED => interrupted::<T>(),
        SYS_YIELD => {
            T::yield_now();
            0
        }
        SYS_WAIT_EVENT => {
            let requested = u32::try_from(first).unwrap_or(u32::MAX);
            u64::from(T::wait_event(requested))
        }
        SYS_RUN_CONTEXT => started::<T>(run_context::<T>(first)),
        SYS_ENVIRONMENT_COUNT => environment_count::<T>(),
        SYS_ENVIRONMENT => environment::<T>(first, second, third),
        SYS_CURRENT_DIR => current_dir::<T>(first, second),
        SYS_SET_CURRENT_DIR => set_current_dir::<T>(first),
        SYS_EXECUTABLE_PATH => executable_path::<T>(first, second),
        SYS_WAIT_EVENT_KIND => {
            let requested = u32::try_from(first).unwrap_or(u32::MAX);
            let mask = u32::try_from(second).unwrap_or(0);
            u64::from(T::wait_event_kind(requested, mask))
        }
        SYS_AUDIO => crate::audio::call::<T>(first),
        // Only the PC drives USB devices and module network adapters.
        SYS_USB => crate::usb_abi::USB_UNAVAILABLE as u64,
        SYS_NET_ADAPTER => crate::net_adapter_abi::NET_ADAPTER_UNAVAILABLE as u64,
        SYS_WIFI_DRIVER => crate::wifi_driver_abi::WIFI_DRIVER_UNAVAILABLE as u64,
        SYS_SATA => SATA_UNAVAILABLE,
        SYS_SD_FLASH => crate::sd_flash::FlashError::Unavailable.code() as u64,
        SYS_NETWORK_APPLY => network_apply_call::<T>(first, second),
        SYS_NETWORK_CONFIRM => network_confirm_call::<T>(first),
        SYS_MODULE_STATUS => crate::modules::status_call::<T>(first, second) as u64,
        SYS_MODULE_CONTROL => crate::modules::control_call::<T>(first, second, third) as u64,
        SYS_MODULE_LIST => crate::modules::list_call::<T>(first, second, third),
        SYS_PIPE_CREATE => crate::io::pipe_create_call::<T>(first, second),
        SYS_RUN_STREAM => started::<T>(crate::io::run_stream_call::<T>(first, second)),
        SYS_READ_STDIN => crate::io::read_stdin_call::<T>(first, second, third),
        SYS_WRITE_ERROR => crate::io::write_error_call::<T>(first, second),
        SYS_GETPID => u64::from(T::current_id()),
        SYS_ARGUMENT_COUNT => argument_count::<T>(),
        SYS_ARGUMENT => argument::<T>(first, second, third),
        SYS_PS => processes::<T>(first, second),
        SYS_TICKS => ticks::<T>(first),
        SYS_CLOCK => clock::<T>(first),
        SYS_DATE => date::<T>(first),
        SYS_SYSTEM_INFO => system_info_call::<T>(first),
        SYS_LOG_READ => log_read::<T>(first, second, third),
        SYS_PROCESS_LIST => process_list::<T>(first, second, third),
        SYS_PROCESS_NAME => process_name::<T>(first, second, third),
        SYS_REGISTER => crate::messages::register::<T>(first) as u64,
        SYS_UNREGISTER => crate::messages::unregister::<T>(first) as u64,
        SYS_CALL => crate::messages::call_service::<T>(first) as u64,
        SYS_RECEIVE => crate::messages::receive_service::<T>(first) as u64,
        SYS_REPLY => crate::messages::reply_service::<T>(first) as u64,
        SYS_SHARE_CREATE => crate::messages::share_create::<T>(first, second) as u64,
        SYS_SHARE_MAP => crate::messages::share_map_call::<T>(first) as u64,
        SYS_SHARE_UNMAP => crate::messages::share_unmap_call::<T>(first) as u64,
        SYS_SHARE_DISCARD => crate::messages::share_discard_call::<T>(first) as u64,
        SYS_DNS_SERVER => T::network(|stack| u64::from(stack.dns_server())),
        SYS_WRITE_CHAR => console::write_char::<T>(first as u8),
        SYS_WRITE_BYTES => console::write_bytes::<T>(first, second),
        SYS_WRITE_VGA => console::write_screen::<T>(first, second),
        SYS_WRITE_UNICODE => console::write_unicode::<T>(first),
        SYS_READ_CHAR => console::read_char::<T>(),
        SYS_CLEAR_SCREEN => console::clear::<T>(),
        SYS_SET_CURSOR => console::set_cursor::<T>(first, second),
        SYS_CONSOLE_SIZE => console::size::<T>(),
        SYS_TRANSLATE => keyboard_layout::translate(first as u8, second != 0)
            .map_or(0, |character| character as u64),
        SYS_LAYOUT_RELOAD if file_calls::reload_layout::<T>() => keyboard_layout::layout() as u64,
        SYS_LAYOUT_RELOAD => u64::MAX,
        SYS_FS_LIST => file_calls::list::<T>(first, second),
        SYS_FS_READ => file_calls::read::<T>(first, second),
        SYS_FS_READ_RANGE => file_calls::read_range::<T>(first, second, third),
        SYS_FS_WRITE => file_calls::write::<T>(first, second, third),
        SYS_FS_DELETE => file_calls::delete::<T>(first),
        SYS_FS_MAKE_DIR => file_calls::make_directory::<T>(first),
        SYS_FS_RENAME => file_calls::rename::<T>(first, second),
        SYS_FS_SET_LENGTH => file_calls::set_length::<T>(first, second),
        SYS_FS_EXISTS => file_calls::exists::<T>(first),
        SYS_FS_IS_DIR => file_calls::is_directory::<T>(first),
        SYS_FILE_OPEN => crate::io::open_file_call::<T>(first, second),
        SYS_FILE_READ => crate::io::read_file_call::<T>(first, second, third),
        SYS_FILE_WRITE => crate::io::write_file_call::<T>(first, second, third),
        SYS_FILE_SEEK => crate::io::seek_file_call::<T>(first, second),
        SYS_FILE_CLOSE => crate::io::close_file_call::<T>(first),
        SYS_FILE_STATUS => crate::io::file_status_call::<T>(first, second),
        SYS_FOLDER_READ => file_calls::folder_read::<T>(first, second, third),
        SYS_KERNEL_INSTALL | SYS_KERNEL_RELOAD | SYS_KERNEL_USB => u64::MAX,
        SYS_KERNEL_ROLLBACK | SYS_KERNEL_VERSION => u64::MAX,
        SYS_TERMINAL_CREATE => terminal_calls::create::<T>() as u64,
        SYS_TERMINAL_BIND => terminal_calls::bind::<T>(first) as u64,
        SYS_TERMINAL_SEND => terminal_calls::send::<T>(first, second) as u64,
        SYS_TERMINAL_READ => terminal_calls::read::<T>(first, second, third) as u64,
        SYS_TERMINAL_WRITE => terminal_calls::write_output::<T>(first, second, third) as u64,
        SYS_TERMINAL_RECV => terminal_calls::receive_output::<T>(first, second, third) as u64,
        SYS_TERMINAL_RESIZE => terminal_calls::resize::<T>(first, second, third) as u64,
        SYS_TERMINAL_INTERRUPT => terminal_calls::interrupt::<T>(first) as u64,
        SYS_TERMINAL_CLOSE => terminal_calls::close::<T>(first) as u64,
        SYS_WIFI_SCAN | SYS_WIFI_CONNECT => u64::MAX,
        SYS_WIFI_NETWORKS => 0,
        SYS_WIFI_STATUS => {
            let status = crate::wifi::WifiStatus::EMPTY;
            let bytes = unsafe {
                core::slice::from_raw_parts(
                    core::ptr::addr_of!(status).cast::<u8>(),
                    core::mem::size_of::<crate::wifi::WifiStatus>(),
                )
            };
            if T::copy_to_user(first, bytes) { 0 } else { u64::MAX }
        }
        _ => network_call::<T>(number, first, second, third),
    }
}

#[inline(never)]
fn network_call<T: Target>(number: u64, first: u64, second: u64, third: u64) -> u64 {
    net::calls::dispatch::<T>(number, first, second, third)
}

#[inline(never)]
fn network_apply_call<T: Target>(address: u64, length: u64) -> u64 {
    if length == 0 || length > NETWORK_CONFIG_CAPACITY as u64 {
        return net::stack::NETWORK_APPLY_INVALID as u64;
    }
    let mut buffer = [0; NETWORK_CONFIG_CAPACITY];
    let input = &mut buffer[..length as usize];
    if !T::copy_from_user(address, input) {
        return net::stack::NETWORK_APPLY_INVALID as u64;
    }
    let Ok(text) = core::str::from_utf8(input) else {
        return net::stack::NETWORK_APPLY_INVALID as u64;
    };
    T::network(|stack| stack.apply_network(text)) as u64
}

fn network_confirm_call<T: Target>(token: u64) -> u64 {
    T::network(|stack| stack.confirm_network(token)) as u64
}

/// Copies a path that ends with a zero byte. Returns `None` if the program may
/// not read it, or if it is too long or not UTF-8.
pub fn copy_path<T: Target>(address: u64, output: &mut [u8]) -> Option<&str> {
    if output.is_empty() {
        return None;
    }
    for length in 0..output.len() - 1 {
        let mut byte = [0];
        if !T::copy_from_user(address.checked_add(length as u64)?, &mut byte) {
            return None;
        }
        if byte[0] == 0 {
            return core::str::from_utf8(&output[..length]).ok();
        }
        output[length] = byte[0];
    }
    None
}

const LAUNCH_PAGES: usize = ARGUMENT_BYTES / crate::pages::PAGE_SIZE as usize;

struct Utf8 {
    remaining: u8,
    codepoint: u32,
    minimum: u32,
}

impl Utf8 {
    const fn new() -> Self {
        Self { remaining: 0, codepoint: 0, minimum: 0 }
    }

    fn push(&mut self, byte: u8) -> bool {
        if self.remaining == 0 {
            match byte {
                0..=0x7f => true,
                0xc2..=0xdf => {
                    self.remaining = 1;
                    self.codepoint = u32::from(byte & 0x1f);
                    self.minimum = 0x80;
                    true
                }
                0xe0..=0xef => {
                    self.remaining = 2;
                    self.codepoint = u32::from(byte & 0x0f);
                    self.minimum = 0x800;
                    true
                }
                0xf0..=0xf4 => {
                    self.remaining = 3;
                    self.codepoint = u32::from(byte & 0x07);
                    self.minimum = 0x10000;
                    true
                }
                _ => false,
            }
        } else {
            if byte & 0xc0 != 0x80 {
                return false;
            }
            self.codepoint = (self.codepoint << 6) | u32::from(byte & 0x3f);
            self.remaining -= 1;
            self.remaining == 0
                && self.codepoint >= self.minimum
                && self.codepoint <= 0x10ffff
                && !(0xd800..=0xdfff).contains(&self.codepoint)
        }
    }
}

struct RunInputData {
    pages: [u64; LAUNCH_PAGES],
    path: [u8; PATH_CAPACITY],
    used: usize,
    length: usize,
    count: u32,
}

pub struct RunInput<T: Target> {
    page: u64,
    marker: core::marker::PhantomData<T>,
}

impl<T: Target> RunInput<T> {
    fn new() -> Option<Self> {
        let page = T::allocate_page()?;
        if !T::zero_page(page) {
            T::free_page(page);
            return None;
        }
        // All-zero RunInputData is valid; zero_page initializes it in place.
        Some(Self {
            page,
            marker: core::marker::PhantomData,
        })
    }

    fn data(&self) -> &RunInputData {
        let pointer = T::page_pointer(self.page).unwrap() as *const RunInputData;
        unsafe { &*pointer }
    }

    fn data_mut(&mut self) -> &mut RunInputData {
        let pointer = T::page_pointer(self.page).unwrap() as *mut RunInputData;
        unsafe { &mut *pointer }
    }

    fn push_user(&mut self, address: u64) -> Option<u64> {
        let data = self.data_mut();
        let mut utf8 = Utf8::new();
        let mut offset = 0u64;
        loop {
            if data.length == ARGUMENT_BYTES {
                return None;
            }
            let page_index = data.length / crate::pages::PAGE_SIZE as usize;
            let within = data.length % crate::pages::PAGE_SIZE as usize;
            if within == 0 {
                let page = T::allocate_page()?;
                if !T::zero_page(page) {
                    T::free_page(page);
                    return None;
                }
                data.pages[page_index] = page;
                data.used += 1;
            }
            let mut byte = [0];
            if !T::copy_from_user(address.checked_add(offset)?, &mut byte)
                || !utf8.push(byte[0])
            {
                return None;
            }
            let pointer = T::page_pointer(data.pages[page_index])?;
            unsafe { pointer.add(within).write(byte[0]) };
            data.length += 1;
            offset += 1;
            if byte[0] == 0 {
                data.count = data.count.checked_add(1)?;
                return Some(offset);
            }
        }
    }

    pub fn path(&self) -> &str {
        let data = self.data();
        let length = data.path.iter().position(|byte| *byte == 0).unwrap_or(PATH_CAPACITY);
        core::str::from_utf8(&data.path[..length]).unwrap_or("")
    }
}

impl<T: Target> runtime::TextSource for RunInput<T> {
    fn count(&self) -> u32 {
        self.data().count
    }

    fn len(&self) -> usize {
        self.data().length
    }

    fn read(&self, offset: usize, output: &mut [u8]) -> bool {
        let data = self.data();
        let Some(end) = offset.checked_add(output.len()) else { return false };
        if end > data.length {
            return false;
        }
        let mut copied = 0;
        while copied < output.len() {
            let position = offset + copied;
            let page = data.pages[position / crate::pages::PAGE_SIZE as usize];
            if page == 0 {
                return false;
            }
            let Some(pointer) = T::page_pointer(page) else { return false };
            let within = position % crate::pages::PAGE_SIZE as usize;
            let count = (output.len() - copied)
                .min(crate::pages::PAGE_SIZE as usize - within);
            unsafe {
                core::ptr::copy_nonoverlapping(pointer.add(within), output.as_mut_ptr().add(copied), count);
            }
            copied += count;
        }
        true
    }
}

impl<T: Target> Drop for RunInput<T> {
    fn drop(&mut self) {
        let data = self.data();
        for page in data.pages.iter().take(data.used) {
            T::free_page(*page);
        }
        T::free_page(self.page);
    }
}

fn copy_texts<T: Target>(input: &mut RunInput<T>, arguments: u64, count: u64) -> Option<()> {
    if count > ARGUMENT_BYTES as u64 {
        return None;
    }
    for index in 0..count {
        let mut pointer = [0; size_of::<usize>()];
        let address = arguments.checked_add((index as usize * size_of::<usize>()) as u64)?;
        if !T::copy_from_user(address, &mut pointer) {
            return None;
        }
        input.push_user(usize::from_le_bytes(pointer) as u64)?;
    }
    Some(())
}

fn copy_packed<T: Target>(input: &mut RunInput<T>, mut address: u64, count: u64) -> Option<()> {
    if count > ARGUMENT_BYTES as u64 {
        return None;
    }
    for _ in 0..count {
        let used = input.push_user(address)?;
        address = address.checked_add(used)?;
    }
    Some(())
}

fn copy_path_input<T: Target>(input: &mut RunInput<T>, path: u64) -> Option<()> {
    for length in 0..PATH_CAPACITY {
        let mut byte = [0];
        if !T::copy_from_user(path.checked_add(length as u64)?, &mut byte) {
            return None;
        }
        input.data_mut().path[length] = byte[0];
        if byte[0] == 0 {
            return Some(());
        }
        if length + 1 == PATH_CAPACITY {
            return None;
        }
    }
    None
}

pub(crate) fn copy_run<T: Target>(path: u64, arguments: u64, count: u64) -> Option<RunInput<T>> {
    let mut input = RunInput::new()?;
    copy_path_input(&mut input, path)?;
    copy_texts(&mut input, arguments, count)?;
    Some(input)
}

fn copy_run_packed<T: Target>(path: u64, arguments: u64, count: u64) -> Option<RunInput<T>> {
    let mut input = RunInput::new()?;
    copy_path_input(&mut input, path)?;
    copy_packed(&mut input, arguments, count)?;
    Some(input)
}

/// Everything that a start needed is given back now, so the caller may end if it was
/// killed meanwhile.
fn started<T: Target>(result: u64) -> u64 {
    runtime::finish_busy::<T>();
    result
}

#[inline(never)]
fn run<T: Target>(path: u64, arguments: u64, count: u64) -> u64 {
    let Some(input) = copy_run::<T>(path, arguments, count) else { return ERROR_INVALID_PATH; };
    match runtime::start_packed::<T>(input.path(), &input) {
        Ok(id) => u64::from(id),
        Err(error @ (ERROR_FULL | ERROR_NOT_FOUND)) => negative(error),
        Err(_) => ERROR_INVALID_PATH,
    }
}

#[repr(C)]
struct RunContext {
    path: u64,
    argv: u64,
    argc: u64,
    envp: u64,
    envc: u64,
}

#[inline(never)]
fn run_context<T: Target>(address: u64) -> u64 {
    let mut options = RunContext { path: 0, argv: 0, argc: 0, envp: 0, envc: 0 };
    if !T::copy_from_user(address, unsafe {
        core::slice::from_raw_parts_mut((&mut options as *mut RunContext).cast::<u8>(), size_of::<RunContext>())
    }) {
        return ERROR_INVALID_PATH;
    }
    let Some(input) = copy_run_packed::<T>(options.path, options.argv, options.argc) else {
        return ERROR_INVALID_PATH;
    };
    let Some(mut environment_input) = RunInput::<T>::new() else {
        return ERROR_INVALID_PATH;
    };
    if copy_packed(&mut environment_input, options.envp, options.envc).is_none() {
        return ERROR_INVALID_PATH;
    }
    match runtime::start_context::<T>(input.path(), &input, &environment_input) {
        Ok(id) => u64::from(id),
        Err(error @ (ERROR_FULL | ERROR_NOT_FOUND)) => negative(error),
        Err(_) => ERROR_INVALID_PATH,
    }
}

#[repr(C)]
struct StartTrailing {
    envp: u64,
    envc: u64,
    directory: u64,
}

#[inline(never)]
pub(crate) fn start_owned<T: Target>(address: u64, result: u64) -> u64 {
    let mut options = crate::io::StartOptions {
        path: 0,
        argv: 0,
        argc: 0,
        input: crate::io::StreamSpec { kind: 0, handle: 0, path: 0 },
        output: crate::io::StreamSpec { kind: 0, handle: 0, path: 0 },
        error: crate::io::StreamSpec { kind: 0, handle: 0, path: 0 },
        group: 0,
    };
    if !T::copy_from_user(address, unsafe {
        core::slice::from_raw_parts_mut(
            (&mut options as *mut crate::io::StartOptions).cast::<u8>(),
            size_of::<crate::io::StartOptions>(),
        )
    }) {
        return ERROR_INVALID_PATH;
    }
    let trailing_address = match address.checked_add(size_of::<crate::io::StartOptions>() as u64) {
        Some(address) => address,
        None => return ERROR_INVALID_PATH,
    };
    let mut trailing = StartTrailing { envp: 0, envc: 0, directory: 0 };
    if !T::copy_from_user(trailing_address, unsafe {
        core::slice::from_raw_parts_mut(
            (&mut trailing as *mut StartTrailing).cast::<u8>(),
            size_of::<StartTrailing>(),
        )
    }) {
        return ERROR_INVALID_PATH;
    }
    let Some(mut launch) = RunInput::<T>::new() else { return ERROR_INVALID_PATH };
    if copy_path_input(&mut launch, options.path).is_none()
        || copy_texts(&mut launch, options.argv, options.argc).is_none()
    {
        return ERROR_INVALID_PATH;
    }
    let Some(mut environment) = RunInput::<T>::new() else { return ERROR_INVALID_PATH };
    if copy_packed(&mut environment, trailing.envp, trailing.envc).is_none() {
        return ERROR_INVALID_PATH;
    }
    let mut directory_buffer = [0; PATH_CAPACITY];
    let directory = if trailing.directory == 0 {
        None
    } else {
        match copy_path::<T>(trailing.directory, &mut directory_buffer) {
            Some(path) => Some(path),
            None => return ERROR_INVALID_PATH,
        }
    };
    crate::io::run_stream_options::<T>(
        options,
        launch.path(),
        &launch,
        Some(&environment),
        directory,
        result,
    )
}

fn environment_count<T: Target>() -> u64 {
    locked::<T, _>(|table| {
        T::current_process().and_then(|index| table.arguments(index))
            .map_or(0, |arguments| u64::from(arguments.environment_count))
    })
}

fn environment<T: Target>(index: u64, address: u64, capacity: u64) -> u64 {
    if capacity > ARGUMENT_BYTES as u64 {
        return ERROR_INVALID_OUTPUT;
    }
    let Ok(index) = usize::try_from(index) else { return negative(ERROR_NOT_FOUND) };
    let length = locked::<T, _>(|table| {
        let process_index = T::current_process()?;
        let process = table.get(process_index);
        let arguments = *table.arguments(process_index)?;
        arguments.length::<T>(
            process,
            arguments.environment_address,
            arguments.environment_count as usize,
            index,
        )
    });
    let Some(length) = length else { return negative(ERROR_NOT_FOUND) };
    if capacity <= length as u64 {
        return ERROR_INVALID_OUTPUT;
    }
    let copied = locked::<T, _>(|table| {
        let process_index = T::current_process()?;
        let process = table.get(process_index);
        let arguments = *table.arguments(process_index)?;
        arguments.copy::<T>(
            process,
            arguments.environment_address,
            arguments.environment_count as usize,
            index,
            address,
            capacity,
        )
    });
    if copied.is_none() {
        return ERROR_INVALID_OUTPUT;
    }
    length as u64
}

#[inline(never)]
fn current_dir<T: Target>(address: u64, capacity: u64) -> u64 {
    if capacity > WORKING_DIRECTORY_CAPACITY as u64 { return ERROR_INVALID_OUTPUT; }
    let mut bytes = [0; WORKING_DIRECTORY_CAPACITY];
    let length = locked::<T, _>(|table| {
        let process_index = T::current_process()?;
        let process = table.get(process_index);
        table.arguments(process_index)?;
        let address = process.context_address;
        if !T::read_context(process, address, &mut bytes) { return None; }
        Some(bytes.iter().position(|byte| *byte == 0)?)
    });
    let Some(length) = length else { return negative(ERROR_NOT_FOUND); };
    if capacity <= length as u64 || !T::copy_to_user(address, &bytes[..=length]) {
        return ERROR_INVALID_OUTPUT;
    }
    length as u64
}

#[inline(never)]
fn executable_path<T: Target>(address: u64, capacity: u64) -> u64 {
    if capacity > EXECUTABLE_PATH_CAPACITY as u64 {
        return ERROR_INVALID_OUTPUT;
    }
    let mut bytes = [0; EXECUTABLE_PATH_CAPACITY];
    let length = locked::<T, _>(|table| {
        let process_index = T::current_process()?;
        let process = table.get(process_index);
        let arguments = *table.arguments(process_index)?;
        let address = arguments.executable_address::<T>(process)?;
        if !T::read_context(process, address, &mut bytes) {
            return None;
        }
        Some(bytes.iter().position(|byte| *byte == 0)?)
    });
    let Some(length) = length else { return negative(ERROR_NOT_FOUND); };
    if capacity <= length as u64 || !T::copy_to_user(address, &bytes[..=length]) {
        return ERROR_INVALID_OUTPUT;
    }
    length as u64
}

#[inline(never)]
fn set_current_dir<T: Target>(address: u64) -> u64 {
    let mut path = [0; WORKING_DIRECTORY_CAPACITY];
    let Some(path_text) = copy_path::<T>(address, &mut path) else { return ERROR_INVALID_PATH; };
    if !T::files_at(path_text, |files| files.is_directory(path_text)).unwrap_or(false) {
        return ERROR_INVALID_PATH;
    }
    let length = path_text.len();
    let written = locked::<T, _>(|table| {
        let process_index = T::current_process()?;
        let process = table.get(process_index);
        table.arguments(process_index)?;
        let directory = process.context_address;
        T::write_process_context(process, directory, &path[..=length]).then_some(())
    });
    if written.is_none() { return ERROR_INVALID_OUTPUT; }
    locked::<T, _>(|table| {
        if let Some(index) = T::current_process() {
            unsafe { (*table.record(index)).arguments.directory_length = length as u32 };
        }
    });
    0
}

fn wait<T: Target>(id: u64) -> u64 {
    if id > i32::MAX as u64 {
        return negative(ERROR_NOT_FOUND);
    }
    let pipeline = locked::<T, _>(|table| {
        table.find(id as u32).is_some_and(|index| table.get(index).pipeline != 0)
    });
    // A Ctrl+C right after the start of a program came before anyone waited for it.
    if terminal_calls::take_interrupt::<T>() && runtime::interrupt::<T>(id as u32) {
        return if pipeline { EXIT_INTERRUPT as u64 } else { negative(EXIT_INTERRUPT) };
    }
    // A marked program is still running; its parent keeps waiting for it.
    match runtime::wait::<T>(id as u32) {
        Ok(status) if pipeline => status as i64 as u64,
        Ok(status) => negative(status),
        Err(ERROR_BUSY) => negative(ERROR_BUSY),
        Err(_) => negative(ERROR_NOT_FOUND),
    }
}

#[repr(C)]
struct WaitStatus {
    reason: u32,
    status: i32,
}

fn wait_status<T: Target>(id: u64, output: u64) -> u64 {
    if id > u64::from(u32::MAX) {
        return negative(ERROR_NOT_FOUND);
    }
    if !T::writable(output, size_of::<WaitStatus>()) {
        return ERROR_INVALID_OUTPUT;
    }
    match runtime::wait_status::<T>(id as u32) {
        Ok((reason, status)) => {
            let ended = WaitStatus { reason: reason as u32, status };
            let bytes = unsafe {
                core::slice::from_raw_parts(
                    (&ended as *const WaitStatus).cast::<u8>(),
                    size_of::<WaitStatus>(),
                )
            };
            if T::copy_to_user(output, bytes) { 0 } else { ERROR_INVALID_OUTPUT }
        }
        Err(error) => negative(error),
    }
}

fn interrupted<T: Target>() -> u64 {
    let Some(index) = T::current_process() else {
        return 0;
    };
    u64::from(locked::<T, _>(|table| table.take_interrupted(index)))
}

fn kill<T: Target>(id: u64) -> u64 {
    if id == 0 || id > u64::from(u32::MAX) {
        return negative(ERROR_NOT_FOUND);
    }
    match runtime::kill::<T>(id as u32) {
        // The caller ended the owner of its own terminal, such as the desktop.
        Ok(()) if runtime::current_terminal::<T>() == TERMINAL_CLOSED => runtime::exit::<T>(-1),
        Ok(()) => 0,
        Err(ERROR_BUSY) => negative(ERROR_BUSY),
        Err(_) => negative(ERROR_NOT_FOUND),
    }
}

fn argument_count<T: Target>() -> u64 {
    locked::<T, _>(|table| {
        let arguments = T::current_process().and_then(|index| table.arguments(index));
        arguments.map_or(0, |arguments| arguments.count() as u64)
    })
}

#[inline(never)]
fn argument<T: Target>(index: u64, address: u64, capacity: u64) -> u64 {
    if capacity > ARGUMENT_BYTES as u64 {
        return ERROR_INVALID_OUTPUT;
    }
    let Ok(index) = usize::try_from(index) else { return negative(ERROR_NOT_FOUND) };
    let length = locked::<T, _>(|table| {
        let process_index = T::current_process()?;
        let arguments = *table.arguments(process_index)?;
        arguments.length::<T>(table.get(process_index), arguments.address, arguments.count(), index)
    });
    let Some(length) = length else {
        return negative(ERROR_NOT_FOUND);
    };
    if capacity <= length as u64 {
        return ERROR_INVALID_OUTPUT;
    }
    let copied = locked::<T, _>(|table| {
        let process_index = T::current_process()?;
        let arguments = *table.arguments(process_index)?;
        arguments.copy::<T>(
            table.get(process_index),
            arguments.address,
            arguments.count(),
            index,
            address,
            capacity,
        )
    });
    if copied.is_none() {
        return ERROR_INVALID_OUTPUT;
    }
    length as u64
}

#[repr(C)]
#[derive(Clone, Copy)]
struct ProcessInfo {
    id: u64,
    state: u64,
    memory_bytes: u64,
    cpu_ticks: u64,
}

impl ProcessInfo {
    const EMPTY: Self = Self { id: 0, state: 0, memory_bytes: 0, cpu_ticks: 0 };
}

#[repr(C)]
struct SystemInfo {
    process_count: u64,
    memory_used_bytes: u64,
    memory_total_bytes: u64,
    total_ticks: u64,
    idle_ticks: u64,
}

/// The same bytes on every target, because all fields have a fixed width.
#[repr(C)]
struct ProcessSnapshot {
    processes: [ProcessInfo; SNAPSHOT_PROCESSES],
    system: SystemInfo,
}

/// The record of a process, with the current state of its thread.
fn process_info<T: Target>(table: &ProcessTable, index: usize) -> ProcessInfo {
    let process = table.get(index);
    ProcessInfo {
        id: process.id.into(),
        state: runtime::program_state::<T>(index) as u64,
        memory_bytes: process.memory_bytes(),
        cpu_ticks: process.cpu_ticks,
    }
}

fn system_info<T: Target>() -> SystemInfo {
    let (total_ticks, idle_ticks) = T::cpu_stats();
    SystemInfo {
        process_count: locked::<T, _>(|table| table.running()) as u64,
        memory_used_bytes: T::used_memory(),
        memory_total_bytes: T::total_memory(),
        total_ticks,
        idle_ticks,
    }
}

#[inline(never)]
fn snapshot<T: Target>() -> ProcessSnapshot {
    let processes = locked::<T, _>(|table| {
        let mut used = table.used();
        core::array::from_fn(|_| {
            used.next().map_or(ProcessInfo::EMPTY, |index| process_info::<T>(table, index))
        })
    });
    ProcessSnapshot { processes, system: system_info::<T>() }
}

#[inline(never)]
fn processes<T: Target>(address: u64, capacity: u64) -> u64 {
    if capacity < size_of::<ProcessSnapshot>() as u64 {
        return 0;
    }
    let snapshot = snapshot::<T>();
    let bytes = unsafe {
        core::slice::from_raw_parts(
            core::ptr::addr_of!(snapshot).cast::<u8>(),
            size_of::<ProcessSnapshot>(),
        )
    };
    u64::from(T::copy_to_user(address, bytes))
}

fn ticks<T: Target>(address: u64) -> u64 {
    let (total_ticks, _) = T::cpu_stats();
    if T::copy_to_user(address, &total_ticks.to_ne_bytes()) {
        0
    } else {
        ERROR_INVALID_OUTPUT
    }
}

fn clock<T: Target>(address: u64) -> u64 {
    if T::copy_to_user(address, &T::clock_us().to_ne_bytes()) {
        0
    } else {
        ERROR_INVALID_OUTPUT
    }
}

fn date<T: Target>(address: u64) -> u64 {
    if !T::writable(address, 8) {
        return ERROR_INVALID_OUTPUT;
    }
    match T::date() {
        Some(seconds) if T::copy_to_user(address, &seconds.to_ne_bytes()) => 0,
        Some(_) => ERROR_INVALID_OUTPUT,
        None => negative(ERROR_NOT_FOUND),
    }
}

/// Large buffers stay out of `dispatch`: its stack is below every other call.
#[inline(never)]
fn log_read<T: Target>(cursor_address: u64, address: u64, capacity: u64) -> u64 {
    if capacity > text_log::READ_CAPACITY as u64 {
        return ERROR_INVALID_OUTPUT;
    }
    let mut cursor = text_log::LogCursor::new();
    let cursor_bytes = unsafe {
        core::slice::from_raw_parts_mut(
            core::ptr::addr_of_mut!(cursor).cast::<u8>(),
            size_of::<text_log::LogCursor>(),
        )
    };
    if !T::copy_from_user(cursor_address, cursor_bytes) {
        return ERROR_INVALID_OUTPUT;
    }
    let mut output = [0; 512];
    let mut total = 0usize;
    while total < capacity as usize {
        let count = (capacity as usize - total).min(output.len());
        let saved = T::interrupt_save();
        let length = text_log::read(&mut cursor, &mut output[..count]);
        T::interrupt_restore(saved);
        if length == 0 {
            break;
        }
        let Some(destination) = address.checked_add(total as u64) else {
            return ERROR_INVALID_OUTPUT;
        };
        if !T::copy_to_user(destination, &output[..length]) {
            return ERROR_INVALID_OUTPUT;
        }
        total += length;
        if length < count {
            break;
        }
    }
    let cursor_bytes = unsafe {
        core::slice::from_raw_parts(
            core::ptr::addr_of!(cursor).cast::<u8>(),
            size_of::<text_log::LogCursor>(),
        )
    };
    if !T::copy_to_user(cursor_address, cursor_bytes) {
        return ERROR_INVALID_OUTPUT;
    }
    total as u64
}

#[inline(never)]
fn system_info_call<T: Target>(address: u64) -> u64 {
    let info = system_info::<T>();
    let bytes = unsafe {
        core::slice::from_raw_parts(
            core::ptr::addr_of!(info).cast::<u8>(),
            size_of::<SystemInfo>(),
        )
    };
    if T::copy_to_user(address, bytes) {
        0
    } else {
        ERROR_INVALID_OUTPUT
    }
}

#[inline(never)]
fn process_list<T: Target>(after: u64, address: u64, capacity: u64) -> u64 {
    let capacity = usize::try_from(capacity)
        .unwrap_or(usize::MAX)
        .min(PROCESS_LIST_CAPACITY);
    if capacity == 0 {
        return 0;
    }
    let bytes = capacity * size_of::<ProcessInfo>();
    if !T::writable(address, bytes) {
        return ERROR_INVALID_OUTPUT;
    }
    let after = u32::try_from(after).unwrap_or(u32::MAX);
    let mut previous = after;
    let mut count = 0;
    while count < capacity {
        let next = locked::<T, _>(|table| {
            let index = table.next_after(previous)?;
            Some((table.get(index).id, process_info::<T>(table, index)))
        });
        let Some((id, info)) = next else { break };
        previous = id;
        let Some(output) = address.checked_add((count * size_of::<ProcessInfo>()) as u64) else {
            return ERROR_INVALID_OUTPUT;
        };
        let bytes = unsafe {
            core::slice::from_raw_parts(
                core::ptr::addr_of!(info).cast::<u8>(),
                size_of::<ProcessInfo>(),
            )
        };
        if !T::copy_to_user(output, bytes) {
            return ERROR_INVALID_OUTPUT;
        }
        count += 1;
    }
    count as u64
}

/// Copies the name of a process and returns its length.
#[inline(never)]
fn process_name<T: Target>(id: u64, address: u64, capacity: u64) -> u64 {
    let process = locked::<T, _>(|table| {
        let index = table.find(u32::try_from(id).ok()?)?;
        Some(*table.get(index))
    });
    let Some(process) = process else {
        return negative(ERROR_NOT_FOUND);
    };
    let name = process.name();
    if capacity < name.len() as u64 || !T::copy_to_user(address, name) {
        return ERROR_INVALID_OUTPUT;
    }
    name.len() as u64
}

#[cfg(test)]
mod tests {
    extern crate std;

    use super::*;
    use crate::sched::State;
    use crate::runtime::tests::{set_running, set_ticks, user_memory, Machine};
    use std::vec::Vec;

    const POINTER: usize = size_of::<usize>();

    fn call(number: u64, first: usize, second: usize, third: usize) -> i64 {
        dispatch::<Machine>(number, first as u64, second as u64, third as u64) as i64
    }

    /// A path at 0, an argument at 16 and the list of arguments at 32.
    fn memory(path: &[u8], argument: &[u8]) -> Vec<u8> {
        let mut memory = std::vec![0; 32 + POINTER];
        memory[..path.len()].copy_from_slice(path);
        memory[16..16 + argument.len()].copy_from_slice(argument);
        memory[32..].copy_from_slice(&16usize.to_le_bytes());
        memory
    }

    #[test]
    fn programs_are_started_with_their_arguments() {
        set_running(None, &memory(b"/bin/good\0", b"one\0"));
        assert_eq!(call(SYS_RUN_WITH_ARGS, 0, 32, 1), 1);

        set_running(Some(0), &[0xff; 8]);
        assert_eq!(call(SYS_ARGUMENT_COUNT, 0, 0, 0), 1);
        assert_eq!(call(SYS_ARGUMENT, 0, 1, 7), 3);
        assert_eq!(user_memory(), *b"\xffone\0\xff\xff\xff");
        // There must be space for the final zero byte.
        assert_eq!(call(SYS_ARGUMENT, 0, 0, 3), -2);
        assert_eq!(call(SYS_ARGUMENT, 0, 5, 8), -2);
        assert_eq!(call(SYS_ARGUMENT, 1, 0, 8), -4);
        assert_eq!(call(SYS_WAIT, 1, 0, 0), -5, "a process cannot wait for itself");

        set_running(Some(0), &std::vec![0xff; EXECUTABLE_PATH_CAPACITY]);
        assert_eq!(call(SYS_EXECUTABLE_PATH, 0, EXECUTABLE_PATH_CAPACITY, 0), 9);
        assert_eq!(&user_memory()[..10], b"/bin/good\0");
        assert_eq!(call(SYS_EXECUTABLE_PATH, 0, 9, 0), -2);
        assert_eq!(call(SYS_EXECUTABLE_PATH, 0, EXECUTABLE_PATH_CAPACITY + 1, 0), -2);
    }

    #[test]
    fn wifi_without_a_driver_reports_unavailable() {
        set_running(None, &std::vec![0xff; size_of::<crate::wifi::WifiStatus>()]);
        assert_eq!(call(SYS_WIFI_STATUS, 0, 0, 0), 0);
        let output = user_memory();
        assert_eq!(
            u32::from_ne_bytes(output[..4].try_into().unwrap()),
            crate::wifi::STATE_UNAVAILABLE
        );
        assert_eq!(call(SYS_WIFI_NETWORKS, 0, 0, 0), 0);
        assert_eq!(call(SYS_WIFI_SCAN, 0, 0, 0), -1);
        assert_eq!(call(SYS_WIFI_CONNECT, 0, 0, 0), -1);
        assert_eq!(call(SYS_WIFI_STATUS, 0x1000, 0, 0), -1);
    }

    #[test]
    fn kernel_install_is_refused_without_a_target_handler() {
        assert_eq!(call(SYS_KERNEL_INSTALL, 0, 0, 0), -1);
    }

    #[test]
    fn unreadable_and_endless_paths_are_refused() {
        set_running(None, &memory(b"/bin/bad\0", b"one\0"));
        assert_eq!(call(SYS_RUN, 0, 0, 0), -4);
        assert_eq!(call(SYS_RUN, 0x1000, 0, 0), -1);
        assert_eq!(call(SYS_RUN_WITH_ARGS, 0, 0x1000, 1), -1);
        assert_eq!(call(SYS_RUN_WITH_ARGS, 0, 32, ARGUMENT_BYTES + 1), -1);
        set_running(None, &[b'a'; PATH_CAPACITY + 1]);
        assert_eq!(call(SYS_RUN, 0, 0, 0), -1);
        assert_eq!(call(1000, 0, 0, 0), -1);
    }

    #[test]
    fn filesystem_paths_accept_the_maximum_utf8_name() {
        let path = std::format!("/{}{}", "ü".repeat(254), "€");
        assert_eq!(path.len(), 512);
        let mut memory = path.into_bytes();
        memory.push(0);
        set_running(None, &memory);
        let mut output = [0; 514];
        assert_eq!(copy_path::<Machine>(0, &mut output).unwrap().len(), 512);
    }

    #[test]
    fn processes_are_listed_with_their_names() {
        set_running(None, b"/bin/good\0");
        assert_eq!(call(SYS_RUN, 0, 0, 0), 1);
        let snapshot_size = size_of::<ProcessSnapshot>();
        set_running(None, &std::vec![0xff; snapshot_size]);
        assert_eq!(call(SYS_PS, 0, snapshot_size - 1, 0), 0);
        assert_eq!(call(SYS_PS, 0, snapshot_size, 0), 1);
        let words: Vec<_> = user_memory()
            .chunks(size_of::<u64>())
            .map(|word| u64::from_ne_bytes(word.try_into().unwrap()))
            .collect();
        // One ready process of image, stack, and context pages, then empty places.
        let process_memory = (5 + 1) * 4096;
        let system_word = SNAPSHOT_PROCESSES * size_of::<ProcessInfo>() / size_of::<u64>();
        assert_eq!(words[..4], [1, State::Ready as u64, process_memory, 0]);
        assert!(words[4..system_word].iter().all(|&word| word == 0));
        assert_eq!(words[system_word..], [1, process_memory, 1 << 24, 100, 25]);

        assert_eq!(call(SYS_PROCESS_NAME, 1, 0, 4), 4);
        assert_eq!(user_memory()[..4], *b"good");
        assert_eq!(call(SYS_PROCESS_NAME, 1, 0, 3), -2);
        assert_eq!(call(SYS_PROCESS_NAME, 2, 0, 16), -4);
        crate::runtime::kill::<Machine>(1).unwrap();
    }

    fn start_process() -> u32 {
        set_running(None, b"/bin/good\0");
        call(SYS_RUN, 0, 0, 0) as u32
    }

    fn listed_ids(after: u32, capacity: usize) -> Vec<u64> {
        set_running(None, &std::vec![0xff; capacity * size_of::<ProcessInfo>()]);
        let count = call(
            SYS_PROCESS_LIST,
            after as usize,
            0,
            capacity,
        );
        assert!(count >= 0);
        user_memory()
            .chunks(size_of::<ProcessInfo>())
            .take(count as usize)
            .map(|entry| {
                u64::from_ne_bytes(entry[..8].try_into().unwrap())
            })
            .collect()
    }

    #[test]
    fn process_pages_follow_ids_when_table_places_are_reused() {
        assert_eq!(start_process(), 1);
        assert_eq!(start_process(), 2);
        assert_eq!(start_process(), 3);
        crate::runtime::kill::<Machine>(2).unwrap();
        assert_eq!(start_process(), 4);

        assert_eq!(listed_ids(0, 2), [1, 3]);
        assert_eq!(listed_ids(3, 32), [4]);
        assert_eq!(listed_ids(1, 32), [3, 4]);
        assert_eq!(listed_ids(4, 32), []);
        assert_eq!(listed_ids(0, 0), []);

        set_running(None, &std::vec![0xff; size_of::<ProcessInfo>() - 1]);
        assert_eq!(call(SYS_PROCESS_LIST, 0, 0, 1), -2);
        set_running(None, &std::vec![0xff; 32 * size_of::<ProcessInfo>()]);
        assert_eq!(call(SYS_PROCESS_LIST, 0, 0, 33), 3, "capacity is capped at 32");
    }

    #[test]
    fn ticks_and_system_info_have_fixed_size_outputs() {
        assert_eq!(start_process(), 1);
        set_running(None, &std::vec![0xff; 8]);
        assert_eq!(call(SYS_TICKS, 0, 0, 0), 0);
        assert_eq!(user_memory(), 100u64.to_ne_bytes());
        set_running(None, &[0xff; 7]);
        assert_eq!(call(SYS_TICKS, 0, 0, 0), -2);

        set_running(None, &std::vec![0xff; size_of::<SystemInfo>()]);
        assert_eq!(call(SYS_SYSTEM_INFO, 0, 0, 0), 0);
        let words: Vec<_> = user_memory()
            .chunks(size_of::<u64>())
            .map(|word| u64::from_ne_bytes(word.try_into().unwrap()))
            .collect();
        let process_memory = (5 + 1) * 4096;
        assert_eq!(words, [1, process_memory, 1 << 24, 100, 25]);
        set_running(None, &std::vec![0xff; size_of::<SystemInfo>() - 1]);
        assert_eq!(call(SYS_SYSTEM_INFO, 0, 0, 0), -2);
    }

    #[test]
    fn clock_and_date_use_fixed_width_outputs() {
        set_running(None, &std::vec![0xff; 8]);
        assert_eq!(call(SYS_CLOCK, 0, 0, 0), 0);
        assert_eq!(call(SYS_CLOCK, 0, 0, 0), 0);
        assert_eq!(call(SYS_DATE, 0, 0, 0), -4);
        set_running(None, &[0xff; 7]);
        assert_eq!(call(SYS_CLOCK, 0, 0, 0), -2);
        assert_eq!(call(SYS_DATE, 0, 0, 0), -2);
    }

    #[test]
    fn delete_call_uses_the_filesystem_result() {
        set_running(None, b"/hello.txt\0");
        assert_eq!(call(SYS_FS_DELETE, 0, 0, 0), 0);
        set_running(None, b"/missing\0");
        assert_eq!(call(SYS_FS_DELETE, 0, 0, 0), 0);
    }

    #[test]
    fn ids_that_no_process_can_have_are_refused() {
        for id in [0, u64::MAX, 1 << 32] {
            assert_eq!(dispatch::<Machine>(SYS_KILL, id, 0, 0) as i64, -4);
            assert_eq!(dispatch::<Machine>(SYS_WAIT, id, 0, 0) as i64, -4);
        }
    }

    #[test]
    fn live_network_calls_validate_input_and_confirm_the_token() {
        use crate::net::stack::{Config, NetworkConfig};
        set_ticks(0);
        Machine::network(|stack| {
            stack.configure_network(NetworkConfig::fixed(Config {
                mac: [2; 6],
                ip: 0x0a00_020f,
                netmask: 0xffff_ff00,
                gateway: 0x0a00_0202,
            }));
        });
        let candidate = b"address: 10.0.2.16/24\ngateway: 10.0.2.2\n";
        set_running(Some(0), candidate);
        let token = call(SYS_NETWORK_APPLY, 0, candidate.len(), 0);
        assert!(token > 0);
        assert_eq!(call(SYS_NETWORK_CONFIRM, token as usize, 0, 0), 0);
        assert_eq!(call(SYS_NETWORK_CONFIRM, token as usize, 0, 0), -3);

        set_running(Some(0), b"bad");
        assert_eq!(call(SYS_NETWORK_APPLY, 0, 3, 0), -1);
        assert_eq!(call(SYS_NETWORK_APPLY, 0, 0, 0), -1);
        assert_eq!(call(SYS_NETWORK_APPLY, 0, 4097, 0), -1);
        Machine::network(|stack| assert_eq!(stack.config().ip, 0x0a00_0210));
    }

    #[test]
    fn network_confirmation_reports_timeout_after_prepare_rolls_back() {
        use crate::net::stack::{Config, NetworkConfig};
        set_ticks(0);
        Machine::network(|stack| {
            stack.configure_network(NetworkConfig::fixed(Config {
                mac: [2; 6],
                ip: 0x0a00_020f,
                netmask: 0xffff_ff00,
                gateway: 0x0a00_0202,
            }));
        });
        let candidate = b"address: 10.0.2.16/24\ngateway: 10.0.2.2\n";
        set_running(Some(0), candidate);
        let token = call(SYS_NETWORK_APPLY, 0, candidate.len(), 0);
        assert!(token > 0);
        assert_eq!(Machine::network(|stack| stack.config().ip), 0x0a00_0210);

        set_ticks(6000);
        assert_eq!(call(SYS_NETWORK_CONFIRM, token as usize + 1, 0, 0), -4);
        assert_eq!(call(SYS_NETWORK_CONFIRM, token as usize, 0, 0), -5);
        assert_eq!(Machine::network(|stack| stack.config().ip), 0x0a00_020f);
        assert_eq!(call(SYS_NETWORK_CONFIRM, token as usize, 0, 0), -3);
    }
}
