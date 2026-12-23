//! The pictures of programs on the tablet, in place of the Pi's small display.
//! It has the interface of the Pi's `screen` module.
//!
//! There are two views. The desktop view has the desktop's picture, which the 2D
//! accelerator scales to the screen as its `Viewport` says, with the keyboard over
//! its lower part when asked for. The desktop chooses the size of its picture. The
//! log view has the kernel's text and, at its right, another program's picture of
//! 240x240 pixels, the one of `status`, above the keyboard.

use core::fmt::Write;
use core::ptr::{addr_of, addr_of_mut, read_volatile, write_volatile};

use mantos_core::graphics::{self, Canvas, DirtyRegion, GraphicsInfo, CURSOR_SIZE};
use mantos_core::syscall::GFX_MODE_CHECK;

use crate::console::Console;
use crate::driver::DriverError;
use crate::interrupts::{self, interrupt_restore, interrupt_save};
use crate::platform::{self, window_address, TAB_PICTURE};
use crate::tab::g2d::{self, G2d, Image, Rect};
use crate::tab::viewport::Viewport;
use crate::tab::{board, cpu, keyboard, screen, Mmio};

pub const SIZE: usize = 240;
const SCALE: usize = 4;
/// The log view ends here, above the keyboard.
pub const TOP_HEIGHT: usize = keyboard::TOP;
/// The kernel's text ends here.
pub const LEFT: usize = screen::WIDTH - SIZE * SCALE - 40;

/// The size of the desktop's picture until the desktop chooses another one.
const FIRST_SIZE: Viewport = match Viewport::new(screen::WIDTH / 2, screen::HEIGHT / 2) {
    Some(viewport) => viewport,
    None => panic!(),
};

/// The numbers of the two pictures.
const DESKTOP: usize = 0;
const STATUS: usize = 1;

static mut STATUS_PIXELS: [u32; SIZE * SIZE] = [0; SIZE * SIZE];
static mut CANVASES: [Canvas; 2] = [Canvas::EMPTY, Canvas::EMPTY];
static mut OWNERS: [u32; 2] = [0; 2];
/// One enlarged row, filled and copied with interrupts disabled.
static mut LINE: [u32; SIZE * SCALE] = [0; SIZE * SCALE];
/// The process which gets the desktop's picture.
static mut DESKTOP_PROCESS: u32 = 0;
/// The size of the desktop's picture and its place on the screen.
static mut VIEWPORT: Viewport = FIRST_SIZE;
static mut DESKTOP_SHOWN: bool = false;
/// The desktop's view appears by itself with its first picture.
static mut DESKTOP_DREW: bool = false;
/// The pointer's place and color in the desktop's picture, once it has drawn.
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

/// How long the desktop's drawing calls took since the last look, and how long
/// showing it on the screen, in microseconds.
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

fn micros() -> u32 {
    platform::now()
}

/// Counts a drawing call of the desktop which started at `start`.
pub fn drawn(process: u32, start: u32) {
    if input_allowed(process) {
        unsafe { (*addr_of_mut!(DRAWING)).add(micros().wrapping_sub(start)) };
    }
}

/// Returns and resets the times of drawing and showing.
pub fn take_timing() -> (Timing, Timing) {
    let status = interrupt_save();
    let timing = unsafe {
        (
            core::mem::replace(&mut *addr_of_mut!(DRAWING), Timing::EMPTY),
            core::mem::replace(&mut *addr_of_mut!(SHOWING), Timing::EMPTY),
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
    let status = GraphicsInfo::rgb(SIZE as u32, SIZE as u32);
    CANVASES = [
        desktop_canvas(FIRST_SIZE),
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

/// # Safety
/// The canvas is the only one for the memory of the desktop's picture.
unsafe fn desktop_canvas(viewport: Viewport) -> Canvas {
    let format = GraphicsInfo::rgb(viewport.width as u32, viewport.height as u32);
    Canvas::new(format, TAB_PICTURE)
}

/// The size of the desktop's picture and its place on the screen now.
pub fn viewport() -> Viewport {
    unsafe { read_volatile(addr_of!(VIEWPORT)) }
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
    unsafe { process != 0 && OWNERS[DESKTOP] == process }
}

/// Gives a picture to a process, unless another one has it or there is none.
pub fn acquire(process: u32) -> Option<&'static Canvas> {
    unsafe {
        let number = if process == DESKTOP_PROCESS {
            DESKTOP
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

/// The desktop's picture, if it is this process'.
fn desktop_of(process: u32) -> Option<&'static Canvas> {
    canvas_of(process).filter(|_| input_allowed(process))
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

pub fn desktop_shown() -> bool {
    unsafe { read_volatile(addr_of!(DESKTOP_SHOWN)) }
}

/// Where the desktop has its pointer, if it has drawn it.
pub fn cursor_position() -> Option<(i32, i32)> {
    unsafe { read_volatile(addr_of!(CURSOR)) }.map(|(x, y, _)| (x, y))
}

/// The part of the desktop's picture which is on the screen.
fn visible(canvas: &Canvas) -> DirtyRegion {
    let viewport = viewport();
    let height = if unsafe { KEYBOARD_SHOWN } {
        viewport.rows_above(TOP_HEIGHT)
    } else {
        viewport.height
    };
    canvas.region(0, 0, viewport.width as i32, height as i32)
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

/// Shows a part of the desktop's picture, scaled, and the pointer on it. A
/// picture that is not scaled by a whole number is always shown completely, else
/// its parts would not fit together. Interrupts must be disabled.
unsafe fn show_desktop(region: DirtyRegion) {
    let canvas = &(*addr_of!(CANVASES))[DESKTOP];
    let mut region = region.intersect(visible(canvas));
    let Some(accelerator) = (*addr_of_mut!(ACCELERATOR)).as_mut() else {
        return;
    };
    if region.is_empty() {
        return;
    }
    let viewport = viewport();
    if !viewport.whole_scale() {
        region = visible(canvas);
    }
    let (columns, rows) = (region.columns(), region.rows());
    let from = Rect {
        x: columns.start as u32,
        y: rows.start as u32,
        width: columns.len() as u32,
        height: rows.len() as u32,
    };
    let (left, top) = viewport.to_screen(columns.start, rows.start);
    let (right, bottom) = viewport.to_screen(columns.end, rows.end);
    let to = Rect {
        x: left as u32,
        y: top as u32,
        width: (right - left) as u32,
        height: (bottom - top) as u32,
    };
    let picture = Image {
        base: TAB_PICTURE,
        stride: viewport.width * 4,
    };
    let start = micros();
    check(accelerator.copy(picture, from, SCREEN, to));
    (*addr_of_mut!(SHOWING)).add(micros().wrapping_sub(start));
    if let Some((x, y, _)) = CURSOR {
        let size = CURSOR_SIZE as i32;
        if !canvas.region(x, y, size, size).intersect(region).is_empty() {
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
    let viewport = viewport();
    let base = window_address(screen::FRAMEBUFFER_PHYSICAL);
    graphics::cursor_pixels(color, |column, row, color| {
        let (x, y) = (x + column as i32, y + row as i32);
        if canvas.region(x, y, 1, 1).intersect(shown).is_empty() {
            return;
        }
        let (left, top) = viewport.to_screen(x as usize, y as usize);
        let (right, bottom) = viewport.to_screen(x as usize + 1, y as usize + 1);
        for y in top..bottom {
            for x in left..right {
                // SAFETY: Inside the screen.
                write_volatile((base + y * screen::STRIDE + x * 4) as *mut u32, color);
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

/// Changes the size of the desktop's picture, or with `GFX_MODE_CHECK` in the
/// width only says whether it could. The desktop must then draw all of it.
pub fn set_mode(process: u32, width: u64, height: u64) -> bool {
    let check_only = width & GFX_MODE_CHECK != 0;
    let size = usize::try_from(width & !GFX_MODE_CHECK)
        .ok()
        .zip(usize::try_from(height).ok());
    let Some(new) = size.and_then(|(width, height)| Viewport::new(width, height)) else {
        return false;
    };
    if check_only {
        return true;
    }
    if desktop_of(process).is_none() {
        return false;
    }
    let status = interrupt_save();
    unsafe {
        VIEWPORT = new;
        CANVASES[DESKTOP] = desktop_canvas(new);
        CURSOR = None;
    }
    interrupt_restore(status);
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
            if viewport().whole_scale() {
                show_desktop(canvas.dirty_region());
                if let Some((x, y, _)) = old {
                    let size = CURSOR_SIZE as i32;
                    show_desktop(canvas.region(x, y, size, size));
                }
            } else {
                // All of the picture, once.
                show_desktop(canvas.bounds());
            }
            draw_cursor();
        }
    }
    interrupt_restore(status);
    canvas.clear_dirty();
    true
}
