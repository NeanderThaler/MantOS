//! The picture of a program on the tablet, in place of the Pi's small display:
//! the same 240x240 pixels, enlarged, at the right of the kernel's text. It has
//! the interface of the Pi's `screen` module.

use core::ptr::{addr_of, addr_of_mut, read_volatile, write_volatile};

use mantos_core::graphics::{Canvas, GraphicsInfo};

use crate::driver::DriverError;
use crate::interrupts;
use crate::platform::window_address;
use crate::tab::{cpu, screen};

pub const SIZE: usize = 240;
const SCALE: usize = 4;
const SPAN: usize = SIZE * SCALE;
/// The kernel's text ends here.
pub const LEFT: usize = screen::WIDTH - SPAN - 40;
const TOP: usize = (screen::HEIGHT - SPAN) / 2;

static mut CANVAS: Canvas = Canvas::EMPTY;
static mut PIXELS: [u32; SIZE * SIZE] = [0; SIZE * SIZE];
static mut OWNER: u32 = 0;
static mut PICTURES: u32 = 0;
static mut READY: bool = false;

/// Gives programs the picture. The tablet's screen itself already runs.
///
/// # Safety
/// Call once, with memory protection on.
pub unsafe fn initialize() -> Result<(), DriverError> {
    let info = GraphicsInfo::rgb(SIZE as u32, SIZE as u32);
    CANVAS = Canvas::new(info, addr_of!(PIXELS) as usize);
    READY = true;
    Ok(())
}

/// Gives the screen to a process, unless another one has it or there is none.
pub fn acquire(process: u32) -> Option<&'static Canvas> {
    unsafe {
        if OWNER == 0 && process != 0 && READY {
            OWNER = process;
            let canvas = &*addr_of!(CANVAS);
            canvas.mark_dirty(canvas.bounds());
        }
    }
    canvas_of(process)
}

/// The picture, if this process has the screen.
pub fn canvas_of(process: u32) -> Option<&'static Canvas> {
    unsafe { (process != 0 && OWNER == process).then(|| &*addr_of!(CANVAS)) }
}

/// The last picture stays visible.
pub fn release(process: u32) {
    unsafe {
        if OWNER == process {
            OWNER = 0;
        }
    }
}

/// How many pictures were shown completely.
pub fn pictures() -> u32 {
    unsafe { read_volatile(addr_of!(PICTURES)) }
}

/// Draws the changed rows. The process may be interrupted after each row.
pub fn present(canvas: &Canvas) -> bool {
    let base = window_address(screen::FRAMEBUFFER_PHYSICAL);
    for y in canvas.dirty_region().rows() {
        let row = unsafe { &(&*addr_of!(PIXELS))[y * SIZE..(y + 1) * SIZE] };
        for line in 0..SCALE {
            let start = (base + (TOP + y * SCALE + line) * screen::STRIDE + LEFT * 4) as *mut u32;
            for (x, &color) in row.iter().enumerate() {
                for step in 0..SCALE {
                    // SAFETY: The enlarged picture lies inside the screen.
                    unsafe { write_volatile(start.add(x * SCALE + step), color) };
                }
            }
            cpu::clean_data_cache(start as usize, SPAN * 4);
        }
        interrupts::handle_pending();
    }
    cpu::dsb();
    canvas.clear_dirty();
    unsafe { write_volatile(addr_of_mut!(PICTURES), PICTURES.wrapping_add(1)) };
    true
}
