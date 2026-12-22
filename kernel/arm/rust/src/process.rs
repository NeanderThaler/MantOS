//! Programs on the Pi: their threads and memory for the shared process rules,
//! and the system calls that need a driver of this target.

use core::fmt::Write;
use core::ptr::{addr_of, addr_of_mut};

use mantos_core::files::RamFileSystem;
use mantos_core::process::{Process, ProcessTable, EXIT_FAULT};
use mantos_core::runtime::{self, Target, ERROR_INVALID, ERROR_NOT_FOUND};
use mantos_core::sched::State;
use mantos_core::syscall::*;

use crate::console::{self, Console};
use crate::interrupts::{interrupt_restore, interrupt_save};
use crate::{memory, sched};

static mut TABLE: ProcessTable = ProcessTable::new();
static mut FILES: RamFileSystem = RamFileSystem::new(&[]);

/// The Raspberry Pi, as the shared process rules see it.
pub enum Pi {}

/// Sets the files that programs can read, including the programs themselves.
///
/// # Safety
/// Call once, before the first program starts.
pub unsafe fn mount(files: RamFileSystem<'static>) {
    FILES = files;
}

fn open(path: &str) -> Option<&'static [u8]> {
    unsafe { (*addr_of!(FILES)).open(path).ok() }
}

impl Target for Pi {
    fn interrupt_save() -> usize {
        interrupt_save() as usize
    }

    fn interrupt_restore(saved: usize) {
        interrupt_restore(saved as u32);
    }

    fn current_thread() -> usize {
        sched::current_slot()
    }

    fn current_process() -> Option<usize> {
        sched::current_process()
    }

    fn current_id() -> u32 {
        sched::current_id()
    }

    fn process_state(process: usize) -> State {
        sched::process_state(process)
    }

    fn yield_now() {
        sched::yield_now();
    }

    fn block_current() {
        sched::block_current();
    }

    fn wake(thread: usize) {
        sched::wake(thread);
    }

    fn wait_event(ticks: u32) -> bool {
        sched::wait_event(ticks)
    }

    fn start_thread(process: usize, id: u32, memory: &Process, entry: u64) -> bool {
        sched::spawn_user(
            process,
            id,
            entry as usize,
            memory::STACK_END as usize,
            memory.page_directory as usize,
        )
    }

    fn stop_thread(process: usize) {
        sched::kill_user(process);
    }

    fn release_thread(process: usize) {
        sched::reap_user(process);
    }

    fn exit_thread() -> ! {
        sched::exit_current()
    }

    fn table() -> *mut ProcessTable {
        addr_of_mut!(TABLE)
    }

    fn load(path: &str, process: usize) -> Result<(Process, u64), i32> {
        let file = open(path).ok_or(ERROR_NOT_FOUND)?;
        // SAFETY: The shared rules load only into unused places of the table,
        // with interrupts disabled.
        let loaded = unsafe { memory::load(file, process) }.ok_or(ERROR_INVALID)?;
        let process = Process {
            slot: process,
            page_directory: loaded.space as u64,
            image_pages: loaded.image_pages,
            stack_pages: memory::SECTION_PAGES as u32,
            page_table_pages: 1,
            ..Process::EMPTY
        };
        Ok((process, loaded.entry.into()))
    }

    /// Each place in the process table has its own fixed memory.
    fn free_memory(_: &Process) {}

    /// Programs cannot hold a screen, network connections or terminals yet.
    fn release_resources(_: u32) {}

    fn copy_from_user(address: u64, output: &mut [u8]) -> bool {
        let Some(input) = user_memory(address, output.len(), false) else {
            return false;
        };
        output.copy_from_slice(unsafe { &*input });
        true
    }

    fn copy_to_user(address: u64, input: &[u8]) -> bool {
        let Some(output) = user_memory(address, input.len(), true) else {
            return false;
        };
        unsafe { (*output).copy_from_slice(input) };
        true
    }
}

/// Memory of the running process, if it may read it, or also write it.
fn user_memory(address: u64, length: usize, write: bool) -> Option<*mut [u8]> {
    let process = sched::current_process()?;
    if !memory::allows(process, address, length, write) {
        return None;
    }
    let start = if length == 0 { 1 } else { address as usize };
    Some(core::ptr::slice_from_raw_parts_mut(start as *mut u8, length))
}

pub fn account_tick(process: usize) {
    runtime::locked::<Pi, _>(|table| table.account_tick(process));
}

fn write_bytes(address: u64, length: u64) -> u64 {
    if length == 0 {
        return 0;
    }
    let text = (length <= WRITE_CAPACITY)
        .then(|| user_memory(address, length as usize, false))
        .flatten()
        .filter(|&bytes| core::str::from_utf8(unsafe { &*bytes }).is_ok());
    let Some(text) = text else {
        return u64::MAX;
    };
    console::write(unsafe { &*text });
    length
}

fn write_unicode(scalar: u64) -> u64 {
    let Some(character) = u32::try_from(scalar).ok().and_then(char::from_u32) else {
        return u64::MAX;
    };
    console::write(character.encode_utf8(&mut [0; 4]).as_bytes());
    scalar
}

#[repr(C)]
struct MouseEventAbi {
    dx: i16,
    dy: i16,
    left: u8,
    right: u8,
    middle: u8,
    overflow: u8,
    wheel: i16,
}

const _: () = assert!(core::mem::size_of::<MouseEventAbi>() == 10);

fn read_key() -> u64 {
    u64::from(crate::input::read_key().unwrap_or(0))
}

fn translate(scancode: u64, shift: u64) -> u64 {
    mantos_core::keyboard_layout::translate(scancode as u8, shift != 0)
        .map(|character| character as u32 as u64)
        .unwrap_or(0)
}

fn read_mouse(pointer: u64) -> u64 {
    let Some(output) = user_memory(pointer, core::mem::size_of::<MouseEventAbi>(), true) else {
        return 0;
    };
    let Some(event) = crate::input::read_mouse() else {
        return 0;
    };
    let event = MouseEventAbi {
        dx: event.dx,
        dy: event.dy,
        left: u8::from(event.left),
        right: u8::from(event.right),
        middle: u8::from(event.middle),
        overflow: u8::from(event.overflow),
        wheel: event.wheel,
    };
    let bytes = unsafe {
        core::slice::from_raw_parts(
            core::ptr::addr_of!(event).cast::<u8>(),
            core::mem::size_of::<MouseEventAbi>(),
        )
    };
    unsafe { (*output).copy_from_slice(bytes) };
    1
}

fn read_file(path: u64, output: u64) -> u64 {
    let mut buffer = [0; PATH_CAPACITY];
    let Some(path) = copy_path::<Pi>(path, &mut buffer) else {
        return ERROR_INVALID_PATH;
    };
    let Some(output) = user_memory(output, READ_CAPACITY, true) else {
        return ERROR_INVALID_OUTPUT;
    };
    match open(path) {
        Some(file) if file.len() <= READ_CAPACITY => {
            unsafe { (&mut *output)[..file.len()].copy_from_slice(file) };
            file.len() as u64
        }
        _ => ERROR_FILESYSTEM,
    }
}

/// Runs with interrupts disabled on the kernel stack of the process.
#[no_mangle]
extern "C" fn kernel_syscall(number: u32, first: u32, second: u32, third: u32) -> u32 {
    let (first, second, third) = (first.into(), second.into(), third.into());
    let result = match number.into() {
        SYS_WRITE_CHAR => {
            console::write(&[first as u8]);
            first & 0xff
        }
        SYS_READ_CHAR => read_key(),
        SYS_TRANSLATE => translate(first, second),
        SYS_GFX_MOUSE => read_mouse(first),
        SYS_WRITE_BYTES => write_bytes(first, second),
        SYS_WRITE_UNICODE => write_unicode(first),
        SYS_FS_READ => read_file(first, second),
        number => dispatch::<Pi>(number, first, second, third),
    };
    result as u32
}

/// Ends a program that did something forbidden. The others continue.
#[no_mangle]
extern "C" fn process_fault(kind: u32, instruction: u32) -> ! {
    let name = match kind {
        1 => "undefined instruction",
        3 => "forbidden jump",
        4 => "forbidden memory access",
        _ => "CPU exception",
    };
    let _ = writeln!(
        Console,
        "\nProcess {} stopped: {name} at {instruction:#x}, address {:#x}",
        sched::current_id(),
        crate::interrupts::fault_address(),
    );
    runtime::exit::<Pi>(EXIT_FAULT)
}
