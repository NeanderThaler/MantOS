//! The pictures of programs on the tablet, in place of the Pi's small display.
//! It has the interface of the Pi's `screen` module.
//!
//! The area above the on-screen keyboard shows one of two views. The shell view
//! has the picture of the shell's console. The log view has the kernel's text
//! and, at its right, another program's picture of 240x240 pixels, the one of
//! `status`.

use core::ptr::{addr_of, addr_of_mut, read_volatile, write_volatile};

use mantos_core::graphics::{Canvas, GraphicsInfo};

use crate::driver::DriverError;
use crate::interrupts::{self, interrupt_restore, interrupt_save};
use crate::platform::window_address;
use crate::tab::{board, cpu, keyboard, screen};

pub const SIZE: usize = 240;
const SCALE: usize = 4;
/// Both views end here, above the keyboard.
pub const TOP_HEIGHT: usize = keyboard::TOP;
/// The kernel's text ends here.
pub const LEFT: usize = screen::WIDTH - SIZE * SCALE - 40;

/// The console draws 106 by 20 characters, each three times as large.
const SHELL_WIDTH: usize = 848;
const SHELL_HEIGHT: usize = TOP_HEIGHT / SHELL_SCALE;
const SHELL_SCALE: usize = 3;
const SHELL_LEFT: usize = (screen::WIDTH - SHELL_WIDTH * SHELL_SCALE) / 2;

/// The numbers of the two pictures.
const SHELL: usize = 0;
const STATUS: usize = 1;

static mut SHELL_PIXELS: [u32; SHELL_WIDTH * SHELL_HEIGHT] = [0; SHELL_WIDTH * SHELL_HEIGHT];
static mut STATUS_PIXELS: [u32; SIZE * SIZE] = [0; SIZE * SIZE];
static mut CANVASES: [Canvas; 2] = [Canvas::EMPTY, Canvas::EMPTY];
static mut OWNERS: [u32; 2] = [0; 2];
/// One enlarged row, filled and copied with interrupts disabled.
static mut LINE: [u32; screen::WIDTH] = [0; screen::WIDTH];
/// The process which gets the shell's picture.
static mut SHELL_PROCESS: u32 = 0;
static mut SHELL_SHOWN: bool = false;
/// The shell's view appears by itself with its first picture.
static mut SHELL_DREW: bool = false;
static mut PICTURES: u32 = 0;
static mut READY: bool = false;

/// Gives programs the pictures. The tablet's screen itself already runs.
///
/// # Safety
/// Call once, with memory protection on.
pub unsafe fn initialize() -> Result<(), DriverError> {
    let shell = GraphicsInfo::rgb(SHELL_WIDTH as u32, SHELL_HEIGHT as u32);
    let status = GraphicsInfo::rgb(SIZE as u32, SIZE as u32);
    CANVASES = [
        Canvas::new(shell, addr_of!(SHELL_PIXELS) as usize),
        Canvas::new(status, addr_of!(STATUS_PIXELS) as usize),
    ];
    READY = true;
    Ok(())
}

/// The shell's picture is only for this process, the other one for the rest.
pub fn reserve_shell(process: u32) {
    unsafe { SHELL_PROCESS = process };
}

/// Whether what is typed on the keyboard is for this process.
pub fn input_allowed(process: u32) -> bool {
    unsafe { process != 0 && OWNERS[SHELL] == process }
}

/// Gives a picture to a process, unless another one has it or there is none.
pub fn acquire(process: u32) -> Option<&'static Canvas> {
    unsafe {
        let number = if process == SHELL_PROCESS {
            SHELL
        } else {
            STATUS
        };
        if OWNERS[number] == 0 && process != 0 && READY {
            OWNERS[number] = process;
            let canvas = &(*addr_of!(CANVASES))[number];
            canvas.mark_dirty(canvas.bounds());
        }
    }
    canvas_of(process)
}

/// The picture of this process, if it has one.
pub fn canvas_of(process: u32) -> Option<&'static Canvas> {
    unsafe {
        let owners = &*addr_of!(OWNERS);
        let number = owners
            .iter()
            .position(|&owner| owner == process && process != 0)?;
        Some(&(*addr_of!(CANVASES))[number])
    }
}

/// The last picture stays visible.
pub fn release(process: u32) {
    unsafe {
        for owner in &mut *addr_of_mut!(OWNERS) {
            if *owner == process {
                *owner = 0;
            }
        }
    }
}

/// How many pictures of the second kind were completed, shown or not.
pub fn pictures() -> u32 {
    unsafe { read_volatile(addr_of!(PICTURES)) }
}

/// Enlarges one row of a picture onto the screen. Interrupts must be disabled.
unsafe fn show_row(number: usize, y: usize) {
    let (pixels, width, scale, left): (&[u32], _, _, _) = match number {
        SHELL => (
            &*addr_of!(SHELL_PIXELS),
            SHELL_WIDTH,
            SHELL_SCALE,
            SHELL_LEFT,
        ),
        _ => (&*addr_of!(STATUS_PIXELS), SIZE, SCALE, LEFT),
    };
    let line = &mut (&mut *addr_of_mut!(LINE))[..width * scale];
    for (large, &color) in line
        .chunks_exact_mut(scale)
        .zip(&pixels[y * width..][..width])
    {
        large.fill(color);
    }
    let base = window_address(screen::FRAMEBUFFER_PHYSICAL);
    for step in 0..scale {
        let start = (base + (y * scale + step) * screen::STRIDE + left * 4) as *mut u32;
        // SAFETY: The enlarged picture lies inside the screen.
        core::ptr::copy_nonoverlapping(line.as_ptr(), start, line.len());
        cpu::clean_data_cache(start as usize, line.len() * 4);
    }
}

fn shell_shown() -> bool {
    unsafe { read_volatile(addr_of!(SHELL_SHOWN)) }
}

/// Fills the area above the keyboard with one of the views. Interrupts must be
/// disabled.
unsafe fn set_view(shell: bool) {
    write_volatile(addr_of_mut!(SHELL_SHOWN), shell);
    if shell {
        board::set_log_hidden(true);
    }
    let base = window_address(screen::FRAMEBUFFER_PHYSICAL);
    for y in 0..TOP_HEIGHT {
        let start = (base + y * screen::STRIDE) as *mut u32;
        for x in 0..screen::WIDTH {
            write_volatile(start.add(x), 0);
        }
        cpu::clean_data_cache(start as usize, screen::WIDTH * 4);
    }
    let (number, height) = if shell {
        (SHELL, SHELL_HEIGHT)
    } else {
        board::set_log_hidden(false);
        (STATUS, SIZE)
    };
    for y in 0..height {
        show_row(number, y);
    }
    cpu::dsb();
}

/// Switches between the shell and the log view.
pub fn toggle_view() -> bool {
    let status = interrupt_save();
    let shell = !shell_shown();
    unsafe { set_view(shell) };
    interrupt_restore(status);
    shell
}

/// Makes the kernel's text visible, as for a crash. Interrupts must be disabled.
pub fn show_log() {
    if shell_shown() {
        unsafe { set_view(false) };
    }
}

/// Draws the changed rows. The process may be interrupted after each row.
pub fn present(canvas: &Canvas) -> bool {
    let number = if core::ptr::eq(canvas, unsafe { &(*addr_of!(CANVASES))[SHELL] }) {
        SHELL
    } else {
        STATUS
    };
    let first = number == SHELL && unsafe { !SHELL_DREW };
    if first {
        let status = interrupt_save();
        unsafe {
            SHELL_DREW = true;
            set_view(true);
        }
        interrupt_restore(status);
    }
    for y in canvas.dirty_region().rows() {
        // The view may change between two rows. It then draws all of it.
        if shell_shown() != (number == SHELL) {
            break;
        }
        unsafe { show_row(number, y) };
        interrupts::handle_pending();
    }
    cpu::dsb();
    canvas.clear_dirty();
    if number == STATUS {
        unsafe { write_volatile(addr_of_mut!(PICTURES), PICTURES.wrapping_add(1)) };
    }
    true
}
