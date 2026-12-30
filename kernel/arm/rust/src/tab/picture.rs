//! The pictures of programs on the tablet, in place of the Pi's small display.
//! It has the interface of the Pi's `screen` module.
//!
//! There are two views. The desktop view has the desktop's picture of the screen's
//! size, which the 2D accelerator copies to the screen, with the keyboard over its
//! lower part when asked for. The desktop draws into it with half as many pixels
//! in each direction, so its windows keep their size and its text is sharp. The
//! log view has the kernel's text and, at its right, another program's picture of
//! 240x240 pixels, the one of `status`, above the keyboard.

use core::fmt::Write;
use core::ptr::{addr_of, addr_of_mut, read_volatile, write_volatile};

use mantos_core::font::LargeFont;
use mantos_core::graphics::{self, Canvas, DirtyRegion, GraphicsInfo, CURSOR_SIZE};
use mantos_core::hid::MouseEvent;
use mantos_core::screen::{Claim, Owners, Screen};

use crate::console::Console;
use crate::driver::DriverError;
use crate::interrupts::{self, interrupt_restore, interrupt_save};
use crate::platform::{self, window_address, TAB_PICTURE};
use crate::tab::g2d::{self, G2d, Image, Rect};
use crate::tab::{board, cpu, keyboard, screen, Mmio};

pub const SIZE: usize = 240;
const SCALE: usize = 4;
/// The log view ends here, above the keyboard.
pub const TOP_HEIGHT: usize = keyboard::TOP;
/// The kernel's text ends here.
pub const LEFT: usize = screen::WIDTH - SIZE * SCALE - 40;

/// The size of the screen as the desktop sees it.
pub const DESKTOP_WIDTH: usize = screen::WIDTH / 2;
pub const DESKTOP_HEIGHT: usize = screen::HEIGHT / 2;

static LARGE_FONT: &LargeFont = include_bytes!("../../../../shared/assets/spleen-16x32.dat");

/// The numbers of the two pictures.
const DESKTOP: usize = 0;
const STATUS: usize = 1;

static mut STATUS_PIXELS: [u32; SIZE * SIZE] = [0; SIZE * SIZE];
static mut CANVASES: [Canvas; 2] = [Canvas::EMPTY, Canvas::EMPTY];
static OWNERS: Owners<2> = Owners::new();
/// One enlarged row, filled and copied with interrupts disabled.
static mut LINE: [u32; SIZE * SCALE] = [0; SIZE * SCALE];
/// The process which gets the desktop's picture.
static mut DESKTOP_PROCESS: u32 = 0;
static mut DESKTOP_SHOWN: bool = false;
/// The desktop's view appears by itself with its first picture.
static mut DESKTOP_DREW: bool = false;
/// The pointer's place and color as the desktop gave them, once it has drawn.
static mut CURSOR: Option<(i32, i32, u32)> = None;
/// The keyboard covers the lower part of the desktop.
static mut KEYBOARD_SHOWN: bool = false;
static mut PICTURES: u32 = 0;
static mut READY: bool = false;

/// The 2D accelerator, used with interrupts disabled only.
static mut ACCELERATOR: Option<G2d<Mmio, fn() -> u32>> = None;
static mut FAILURES: u32 = 0;

const SCREEN: Image = Image {
    base: screen::FRAMEBUFFER_PHYSICAL,
    stride: screen::STRIDE,
};

/// How long drawing, showing and full repainting took since the last look, in
/// microseconds.
#[derive(Clone, Copy, Default)]
pub struct Timing {
    pub calls: u32,
    pub total: u32,
    pub longest: u32,
}

impl Timing {
    const EMPTY: Self = Self {
        calls: 0,
        total: 0,
        longest: 0,
    };

    fn add(&mut self, micros: u32) {
        self.calls += 1;
        self.total = self.total.saturating_add(micros);
        self.longest = self.longest.max(micros);
    }
}

static mut DRAWING: Timing = Timing::EMPTY;
static mut SHOWING: Timing = Timing::EMPTY;
static mut REPAINTING: Timing = Timing::EMPTY;

const MEASURE_REPAINT: bool = option_env!("MANTOS_TAB_REPAINT_TIMING").is_some();

fn micros() -> u32 {
    platform::now()
}

/// Counts a drawing call of the desktop which started at `start`.
pub fn drawn(process: u32, start: u32) {
    if input_allowed(process) {
        unsafe { (*addr_of_mut!(DRAWING)).add(micros().wrapping_sub(start)) };
    }
}

/// Returns and resets the times of drawing, showing and full repainting.
pub fn take_timing() -> (Timing, Timing, Timing) {
    let status = interrupt_save();
    let timing = unsafe {
        (
            core::mem::replace(&mut *addr_of_mut!(DRAWING), Timing::EMPTY),
            core::mem::replace(&mut *addr_of_mut!(SHOWING), Timing::EMPTY),
            core::mem::replace(&mut *addr_of_mut!(REPAINTING), Timing::EMPTY),
        )
    };
    interrupt_restore(status);
    timing
}

/// Gives programs the pictures. The tablet's screen itself already runs.
///
/// # Safety
/// Call once, with memory protection on.
pub unsafe fn initialize() -> Result<(), DriverError> {
    let desktop = GraphicsInfo::rgb(screen::WIDTH as u32, screen::HEIGHT as u32);
    let status = GraphicsInfo::rgb(SIZE as u32, SIZE as u32);
    CANVASES = [
        Canvas::new_doubled(desktop, TAB_PICTURE, LARGE_FONT),
        Canvas::new(status, addr_of!(STATUS_PIXELS) as usize),
    ];
    let mut accelerator: G2d<Mmio, fn() -> u32> = G2d::new(
        Mmio::new(g2d::BASE),
        Mmio::new(g2d::CLOCK_GATE),
        g2d::MMUS.map(|base| Mmio::new(base)),
        micros as fn() -> u32,
    );
    let found = accelerator.start();
    let _ = writeln!(
        Console,
        "Screen: 2D accelerator on, clock gates were {:#010x}, translation {:#x} {:#x}",
        found.clock_gates, found.mmus[0], found.mmus[1]
    );
    ACCELERATOR = Some(accelerator);
    READY = true;
    Ok(())
}

/// The desktop's picture is only for this process, the other one for the rest.
pub fn reserve_desktop(process: u32) {
    unsafe {
        DESKTOP_PROCESS = process;
        CURSOR = None;
    }
}

/// Whether what is typed on the keyboard is for this process.
pub fn input_allowed(process: u32) -> bool {
    OWNERS.owns(DESKTOP, process)
}

/// Gives a picture to a process, unless another one has it or there is none.
pub fn acquire(process: u32) -> Option<&'static Canvas> {
    unsafe {
        let number = if process == DESKTOP_PROCESS {
            DESKTOP
        } else {
            STATUS
        };
        if READY && OWNERS.claim(number, process) == Claim::New {
            let canvas = &(*addr_of!(CANVASES))[number];
            canvas.mark_dirty(canvas.bounds());
        }
    }
    canvas_of(process)
}

/// The picture of this process, if it has one.
pub fn canvas_of(process: u32) -> Option<&'static Canvas> {
    let number = OWNERS.picture_of(process)?;
    // SAFETY: Only `initialize` writes the canvases, before programs can own one.
    Some(unsafe { &(*addr_of!(CANVASES))[number] })
}

/// The desktop's picture, if it is this process'.
fn desktop_of(process: u32) -> Option<&'static Canvas> {
    canvas_of(process).filter(|_| input_allowed(process))
}

/// The last picture stays visible.
pub fn release(process: u32) {
    OWNERS.release(process);
}

/// The screen, as the graphics calls of programs see it. The desktop's picture
/// always fills it, so no other size is offered.
pub struct Display;

impl Screen for Display {
    fn acquire(process: u32) -> Option<&'static Canvas> {
        acquire(process)
    }

    fn canvas_of(process: u32) -> Option<&'static Canvas> {
        canvas_of(process)
    }

    fn present(canvas: &'static Canvas) -> bool {
        present(canvas)
    }

    fn read_mouse() -> Option<MouseEvent> {
        crate::input::read_mouse()
    }

    fn scale(process: u32) -> Option<u32> {
        Some(canvas_of(process).map_or(1, Canvas::scale))
    }

    fn move_cursor(process: u32, x: i32, y: i32, color: u32) -> bool {
        move_cursor(process, x, y, color)
    }
}

/// How many pictures of the second kind were completed, shown or not.
pub fn pictures() -> u32 {
    unsafe { read_volatile(addr_of!(PICTURES)) }
}

pub fn desktop_shown() -> bool {
    unsafe { read_volatile(addr_of!(DESKTOP_SHOWN)) }
}

/// Where the desktop has its pointer, if it has drawn it.
pub fn cursor_position() -> Option<(i32, i32)> {
    unsafe { read_volatile(addr_of!(CURSOR)) }.map(|(x, y, _)| (x, y))
}

/// The part of the desktop's picture which is on the screen.
fn visible(canvas: &Canvas) -> DirtyRegion {
    let height = if unsafe { KEYBOARD_SHOWN } {
        TOP_HEIGHT
    } else {
        screen::HEIGHT
    };
    canvas.region(0, 0, screen::WIDTH as i32, height as i32)
}

/// The part of the picture under the pointer at this place of the desktop.
fn under_cursor(canvas: &Canvas, x: i32, y: i32) -> DirtyRegion {
    let scale = canvas.scale() as i32;
    let size = scale * CURSOR_SIZE as i32;
    canvas.region(scale * x, scale * y, size, size)
}

/// Reports a failure of the accelerator, a few times.
fn check(result: Result<(), g2d::Error>) {
    if let Err(error) = result {
        unsafe {
            FAILURES += 1;
            if FAILURES <= 5 {
                let _ = writeln!(Console, "Screen: 2D accelerator: {error:?}");
            }
        }
    }
}

/// Shows a part of the desktop's picture, and the pointer on it. Interrupts must
/// be disabled.
unsafe fn show_desktop(region: DirtyRegion) {
    let canvas = &(*addr_of!(CANVASES))[DESKTOP];
    let region = region.intersect(visible(canvas));
    let Some(accelerator) = (*addr_of_mut!(ACCELERATOR)).as_mut() else {
        return;
    };
    if region.is_empty() {
        return;
    }
    let (columns, rows) = (region.columns(), region.rows());
    let area = Rect {
        x: columns.start as u32,
        y: rows.start as u32,
        width: columns.len() as u32,
        height: rows.len() as u32,
    };
    let picture = Image {
        base: TAB_PICTURE,
        stride: screen::WIDTH * 4,
    };
    let start = micros();
    check(accelerator.copy(picture, area, SCREEN, area));
    (*addr_of_mut!(SHOWING)).add(micros().wrapping_sub(start));
    if let Some((x, y, _)) = CURSOR {
        if !under_cursor(canvas, x, y).intersect(region).is_empty() {
            draw_cursor();
        }
    }
}

/// Draws the pointer on the screen, where the desktop's picture is visible.
unsafe fn draw_cursor() {
    let Some((x, y, color)) = CURSOR else {
        return;
    };
    let canvas = &(*addr_of!(CANVASES))[DESKTOP];
    let shown = visible(canvas);
    let scale = canvas.scale() as i32;
    let base = window_address(screen::FRAMEBUFFER_PHYSICAL);
    graphics::cursor_pixels(color, |column, row, color| {
        let (x, y) = (scale * (x + column as i32), scale * (y + row as i32));
        let part = canvas.region(x, y, scale, scale).intersect(shown);
        for row in part.rows() {
            for column in part.columns() {
                // SAFETY: Inside the screen.
                write_volatile((base + row * screen::STRIDE + column * 4) as *mut u32, color);
            }
        }
    });
}

/// Enlarges one row of the status picture onto the screen. Interrupts must be
/// disabled.
unsafe fn show_status_row(y: usize) {
    let line = &mut *addr_of_mut!(LINE);
    let status: &[u32; SIZE * SIZE] = &*addr_of!(STATUS_PIXELS);
    let pixels = &status[y * SIZE..][..SIZE];
    for (large, &color) in line.chunks_exact_mut(SCALE).zip(pixels) {
        large.fill(color);
    }
    let base = window_address(screen::FRAMEBUFFER_PHYSICAL);
    for step in 0..SCALE {
        let start = (base + (y * SCALE + step) * screen::STRIDE + LEFT * 4) as *mut u32;
        // SAFETY: The enlarged picture lies inside the screen.
        core::ptr::copy_nonoverlapping(line.as_ptr(), start, line.len());
        cpu::clean_data_cache(start as usize, line.len() * 4);
    }
}

/// Fills the screen with one of the views; the keyboard is drawn by its owner.
/// Interrupts must be disabled.
unsafe fn set_view(desktop: bool) {
    write_volatile(addr_of_mut!(DESKTOP_SHOWN), desktop);
    if desktop {
        board::set_log_hidden(true);
        let canvas = &(*addr_of!(CANVASES))[DESKTOP];
        show_desktop(canvas.bounds());
        canvas.clear_dirty();
    } else {
        let area = Rect {
            x: 0,
            y: 0,
            width: screen::WIDTH as u32,
            height: TOP_HEIGHT as u32,
        };
        if let Some(accelerator) = (*addr_of_mut!(ACCELERATOR)).as_mut() {
            check(accelerator.fill(SCREEN, area, 0));
        }
        board::set_log_hidden(false);
        for y in 0..SIZE {
            show_status_row(y);
        }
    }
    cpu::dsb();
}

/// Switches between the desktop and the log view. Returns whether it is the
/// desktop now.
pub fn toggle_view() -> bool {
    let status = interrupt_save();
    let desktop = !desktop_shown();
    unsafe { set_view(desktop) };
    interrupt_restore(status);
    desktop
}

/// Covers the lower part of the desktop with the keyboard, or shows it again.
/// The keyboard itself is drawn by its owner.
pub fn set_keyboard(shown: bool) {
    let status = interrupt_save();
    unsafe {
        KEYBOARD_SHOWN = shown;
        if !shown && desktop_shown() {
            let canvas = &(*addr_of!(CANVASES))[DESKTOP];
            show_desktop(canvas.bounds());
        }
    }
    interrupt_restore(status);
}

/// Shows the whole desktop again, if it is the view.
pub fn repaint() {
    let status = interrupt_save();
    if desktop_shown() {
        let start = MEASURE_REPAINT.then(micros);
        unsafe {
            let canvas = &(*addr_of!(CANVASES))[DESKTOP];
            show_desktop(canvas.bounds());
        }
        if let Some(start) = start {
            unsafe {
                (*addr_of_mut!(REPAINTING)).add(micros().wrapping_sub(start));
            }
        }
    }
    interrupt_restore(status);
}

/// Makes the kernel's text visible, as for a crash. Interrupts must be disabled.
pub fn show_log() {
    if desktop_shown() {
        unsafe { set_view(false) };
    }
}

/// The first picture of a desktop switches to its view.
unsafe fn first_picture() {
    if !DESKTOP_DREW {
        let status = interrupt_save();
        DESKTOP_DREW = true;
        set_view(true);
        interrupt_restore(status);
        let _ = writeln!(Console, "Screen: the desktop's first picture is shown");
    }
}

/// Draws the changed part of a picture.
pub fn present(canvas: &Canvas) -> bool {
    if core::ptr::eq(canvas, unsafe { &(*addr_of!(CANVASES))[DESKTOP] }) {
        unsafe {
            first_picture();
            if desktop_shown() {
                let status = interrupt_save();
                show_desktop(canvas.dirty_region());
                interrupt_restore(status);
            }
        }
        canvas.clear_dirty();
        return true;
    }
    for y in canvas.dirty_region().rows() {
        // The view may change between two rows. It then draws all of it.
        if desktop_shown() {
            break;
        }
        unsafe { show_status_row(y) };
        interrupts::handle_pending();
    }
    cpu::dsb();
    canvas.clear_dirty();
    unsafe { write_volatile(addr_of_mut!(PICTURES), PICTURES.wrapping_add(1)) };
    true
}

/// Shows what changed and moves the pointer.
pub fn move_cursor(process: u32, x: i32, y: i32, color: u32) -> bool {
    let Some(canvas) = desktop_of(process) else {
        return false;
    };
    let status = interrupt_save();
    unsafe {
        let old = CURSOR;
        CURSOR = Some((x, y, color));
        first_picture();
        if desktop_shown() {
            show_desktop(canvas.dirty_region());
            if let Some((x, y, _)) = old {
                show_desktop(under_cursor(canvas, x, y));
            }
            draw_cursor();
        }
    }
    interrupt_restore(status);
    canvas.clear_dirty();
    true
}
