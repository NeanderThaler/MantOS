use core::sync::atomic::{AtomicBool, Ordering};

use mantos_core::font;
use mantos_core::graphics::{self, Canvas, GraphicsInfo};
use mantos_core::hid::MouseEvent;
use mantos_core::screen::{Claim, Owners, Screen};

use crate::arch::x86_64::page_tables::KERNEL_PD;
use crate::drivers::port::{inw, outw};
use crate::drivers::{mouse, text_mode, vga};

const GRAPHICS_INFO_ADDRESS: usize = 0x8000;
const GRAPHICS_INFO_MAGIC: u32 = 0x4D474658;
const GRAPHICS_INFO_VERSION: u32 = 1;
/// The size set up by the boot loader, and used until a program changes it.
const TARGET_WIDTH: u32 = 1920;
const TARGET_HEIGHT: u32 = 1080;
const MIN_WIDTH: u32 = 800;
const MIN_HEIGHT: u32 = 600;
const MAX_WIDTH: u32 = 2560;
const MAX_HEIGHT: u32 = 1600;
const PAGE_SIZE: u64 = 4096;
const LARGE_PAGE_SIZE: u64 = 0x200000;
/// Memory mapped for each of the two buffers, whatever size is in use. New
/// processes copy the mapping, so it must not change later.
const FRAME_CAPACITY: u64 = 8 * LARGE_PAGE_SIZE;
const FRAMEBUFFER_VIRTUAL: u64 = 0x20000000;
const BACK_BUFFER_PHYSICAL: u64 = 0x1000000;
/// Outside the addresses of processes (`process::range`), whose page tables leave
/// out the kernel's mappings there.
const BACK_BUFFER_VIRTUAL: u64 = 0x22000000;
const MEMORY_MAP_COUNT_ADDRESS: usize = 0x94000;
const MEMORY_MAP_ENTRIES_ADDRESS: usize = 0x94004;
const MEMORY_MAP_ENTRY_SIZE: usize = 24;
const MAX_MEMORY_MAP_ENTRIES: usize = 128;
const PD_ADDRESS: *mut u64 = KERNEL_PD as *mut u64;
const DISPI_INDEX: u16 = 0x1CE;
const DISPI_DATA: u16 = 0x1CF;
const DISPI_ID: u16 = 0;
const DISPI_XRES: u16 = 1;
const DISPI_YRES: u16 = 2;
const DISPI_BPP: u16 = 3;
const DISPI_ENABLE: u16 = 4;
const DISPI_BANK: u16 = 5;
const DISPI_VIRT_WIDTH: u16 = 6;
const DISPI_VIRT_HEIGHT: u16 = 7;
const DISPI_X_OFFSET: u16 = 8;
const DISPI_Y_OFFSET: u16 = 9;
const DISPI_MEMORY_64K: u16 = 10;
const DISPI_ENABLED_LFB: u16 = 0x41;
/// The boot loader set this mode through the BIOS; it cannot be changed.
const FIXED_MODE: u32 = 2;

const CONSOLE_COLUMNS: usize = 80;
const CONSOLE_ROWS: usize = 25;
const CONSOLE_CELLS: usize = CONSOLE_COLUMNS * CONSOLE_ROWS;
const CONSOLE_COLOR: u32 = 0x55ff55;
/// What is on the screen; `NOT_DRAWN` forces a cell to be drawn.
static mut DRAWN: [u16; CONSOLE_CELLS] = [NOT_DRAWN; CONSOLE_CELLS];
const NOT_DRAWN: u16 = 0xffff;

/// The display mode that the boot loader has set.
#[repr(C)]
#[derive(Clone, Copy)]
pub struct DisplayMode {
    pub magic: u32,
    pub version: u32,
    pub width: u32,
    pub height: u32,
    pub pitch: u32,
    pub bpp: u32,
    pub framebuffer_low: u32,
    pub framebuffer_high: u32,
    pub red_mask: u32,
    pub red_shift: u32,
    pub green_mask: u32,
    pub green_shift: u32,
    pub blue_mask: u32,
    pub blue_shift: u32,
    pub flags: u32,
}

impl DisplayMode {
    const EMPTY: Self = Self {
        magic: 0,
        version: 0,
        width: 0,
        height: 0,
        pitch: 0,
        bpp: 0,
        framebuffer_low: 0,
        framebuffer_high: 0,
        red_mask: 0,
        red_shift: 0,
        green_mask: 0,
        green_shift: 0,
        blue_mask: 0,
        blue_shift: 0,
        flags: 0,
    };

    fn format(&self) -> GraphicsInfo {
        GraphicsInfo {
            width: self.width,
            height: self.height,
            pitch: self.pitch,
            red_mask: self.red_mask,
            red_shift: self.red_shift,
            green_mask: self.green_mask,
            green_shift: self.green_shift,
            blue_mask: self.blue_mask,
            blue_shift: self.blue_shift,
        }
    }

    fn framebuffer_address(&self) -> u64 {
        u64::from(self.framebuffer_low) | (u64::from(self.framebuffer_high) << 32)
    }

    /// Describes the same display at another size, if that is supported.
    fn resized(&self, width: u32, height: u32) -> Option<Self> {
        // The adapter only accepts widths that are a multiple of eight.
        let allowed = (MIN_WIDTH..=MAX_WIDTH).contains(&width)
            && (MIN_HEIGHT..=MAX_HEIGHT).contains(&height)
            && width % 8 == 0;
        if !allowed {
            return None;
        }
        let info = Self { width, height, pitch: width * 4, ..*self };
        (info.frame_size() <= FRAME_CAPACITY - text_mode::MEMORY_SIZE as u64).then_some(info)
    }

    fn frame_size(&self) -> u64 {
        u64::from(self.pitch) * u64::from(self.height)
    }

    fn fixed(&self) -> bool {
        self.flags == FIXED_MODE
    }

    /// The QEMU adapter always starts at the usual size; the BIOS has what it has.
    fn size_allowed(&self) -> bool {
        if !self.fixed() {
            return self.width == TARGET_WIDTH && self.height == TARGET_HEIGHT;
        }
        (MIN_WIDTH..=MAX_WIDTH).contains(&self.width)
            && (MIN_HEIGHT..=MAX_HEIGHT).contains(&self.height)
            && self.pitch <= MAX_WIDTH * 4
    }

    fn valid(&self) -> bool {
        self.magic == GRAPHICS_INFO_MAGIC
            && self.version == GRAPHICS_INFO_VERSION
            && self.size_allowed()
            && self.bpp == 32
            && self.pitch >= self.width * 4
            && self.framebuffer_address() != 0
            && self.framebuffer_address() & (PAGE_SIZE - 1) == 0
            && self.red_mask != 0
            && self.green_mask != 0
            && self.blue_mask != 0
            && self.red_shift < 32
            && self.green_shift < 32
            && self.blue_shift < 32
            && self.red_mask & self.green_mask == 0
            && self.red_mask & self.blue_mask == 0
            && self.green_mask & self.blue_mask == 0
    }
}

pub struct Framebuffer {
    mode: DisplayMode,
    canvas: Canvas,
    back_buffer: Canvas,
}

impl Framebuffer {
    const EMPTY: Self = Self {
        mode: DisplayMode::EMPTY,
        canvas: Canvas::EMPTY,
        back_buffer: Canvas::EMPTY,
    };

    pub fn back_buffer(&self) -> &Canvas {
        &self.back_buffer
    }

    pub fn present(&self) -> bool {
        let region = self.back_buffer.dirty_region();
        if !self.back_buffer.copy_to(&self.canvas, region) {
            return false;
        }
        self.back_buffer.clear_dirty();
        true
    }

    fn present_region(&self, x: i32, y: i32, width: i32, height: i32) -> bool {
        let region = self.canvas.region(x, y, width, height);
        self.back_buffer.copy_to(&self.canvas, region)
    }

    fn draw_cursor(&self, x: i32, y: i32, color: u32) {
        graphics::cursor_pixels(color, |column, row, color| {
            self.canvas
                .write_pixel((x + column as i32) as u32, (y + row as i32) as u32, color);
        });
    }

    pub fn present_cursor(
        &self,
        old_x: i32,
        old_y: i32,
        new_x: i32,
        new_y: i32,
        color: u32,
    ) -> bool {
        if !self.present() {
            return false;
        }
        if !self.present_region(old_x, old_y, 16, 16)
            || !self.present_region(new_x, new_y, 16, 16)
        {
            return false;
        }
        self.draw_cursor(new_x, new_y, color);
        true
    }
}

#[repr(C, packed)]
#[derive(Clone, Copy)]
struct MemoryMapEntry {
    base_low: u32,
    base_high: u32,
    length_low: u32,
    length_high: u32,
    kind: u32,
    acpi: u32,
}

impl MemoryMapEntry {
    const EMPTY: Self = Self {
        base_low: 0,
        base_high: 0,
        length_low: 0,
        length_high: 0,
        kind: 0,
        acpi: 0,
    };

    fn base(&self) -> u64 {
        u64::from(self.base_low) | (u64::from(self.base_high) << 32)
    }

    fn length(&self) -> u64 {
        u64::from(self.length_low) | (u64::from(self.length_high) << 32)
    }
}

fn ranges_overlap(left_start: u64, left_end: u64, right_start: u64, right_end: u64) -> bool {
    left_start < right_end && right_start < left_end
}

fn select_back_buffer(entries: &[MemoryMapEntry], frame_size: u64) -> Option<u64> {
    let start = BACK_BUFFER_PHYSICAL;
    let end = start.checked_add(frame_size)?;
    if start & (PAGE_SIZE - 1) != 0 || end <= start {
        return None;
    }

    let mut usable = false;
    for entry in entries {
        let entry_start = entry.base();
        let entry_end = entry_start.checked_add(entry.length())?;
        if entry.kind == 1 && entry_start <= start && end <= entry_end {
            usable = true;
        }
        if entry.kind != 1 && ranges_overlap(start, end, entry_start, entry_end) {
            return None;
        }
    }
    usable.then_some(start)
}

fn read_memory_map_count(address: usize) -> usize {
    (unsafe { core::ptr::read_volatile(address as *const u16) }) as usize
}

fn find_back_buffer() -> Option<u64> {
    let count = read_memory_map_count(MEMORY_MAP_COUNT_ADDRESS);
    if count == 0 || count > MAX_MEMORY_MAP_ENTRIES {
        return None;
    }

    let mut entries = [MemoryMapEntry::EMPTY; MAX_MEMORY_MAP_ENTRIES];
    for (index, entry) in entries.iter_mut().take(count).enumerate() {
        let address = MEMORY_MAP_ENTRIES_ADDRESS + index * MEMORY_MAP_ENTRY_SIZE;
        *entry = unsafe { core::ptr::read_unaligned(address as *const MemoryMapEntry) };
    }
    select_back_buffer(&entries[..count], FRAME_CAPACITY)
}

static mut FRAMEBUFFER: Framebuffer = Framebuffer::EMPTY;
static mut CURSOR_POSITION: (i32, i32, u32) = (0, 0, 0);
static INITIALIZED: AtomicBool = AtomicBool::new(false);
static DISPLAY_ACTIVE: AtomicBool = AtomicBool::new(false);
static OWNER: Owners<1> = Owners::new();

/// The text screen is stored behind the largest possible frame while graphics
/// are active.
const TEXT_STORAGE: u64 = BACK_BUFFER_VIRTUAL + FRAME_CAPACITY - text_mode::MEMORY_SIZE as u64;

fn dispi_read(index: u16) -> u16 {
    outw(DISPI_INDEX, index);
    inw(DISPI_DATA)
}

fn dispi_write(index: u16, value: u16) {
    outw(DISPI_INDEX, index);
    outw(DISPI_DATA, value);
}

fn read_info() -> Option<DisplayMode> {
    let info = unsafe { core::ptr::read_volatile(GRAPHICS_INFO_ADDRESS as *const DisplayMode) };
    info.valid().then_some(info)
}

const FRAME_PAGES: usize = (FRAME_CAPACITY / LARGE_PAGE_SIZE) as usize;

fn frame_physical_addresses(physical: u64) -> Option<[u64; FRAME_PAGES]> {
    if physical % LARGE_PAGE_SIZE != 0 {
        return None;
    }
    physical.checked_add(FRAME_CAPACITY)?;
    let mut addresses = [0; FRAME_PAGES];
    for (index, address) in addresses.iter_mut().enumerate() {
        *address = physical.checked_add(index as u64 * LARGE_PAGE_SIZE)?;
    }
    Some(addresses)
}

/// Maps `FRAME_CAPACITY` bytes with large pages, which need no page tables.
fn map_frame(virtual_address: u64, physical: u64, flags: u64) -> bool {
    const PRESENT_WRITE_LARGE: u64 = 0x83;
    let Some(addresses) = frame_physical_addresses(physical) else {
        return false;
    };
    for (index, physical) in addresses.into_iter().enumerate() {
        let offset = index as u64 * LARGE_PAGE_SIZE;
        let index = ((virtual_address + offset) / LARGE_PAGE_SIZE % 512) as usize;
        unsafe { PD_ADDRESS.add(index).write(physical | PRESENT_WRITE_LARGE | flags) };
    }
    true
}

fn activate_dispi(info: &DisplayMode) -> bool {
    let id = dispi_read(DISPI_ID);
    if !(0xB0C0..=0xB0C5).contains(&id) {
        return false;
    }

    dispi_write(DISPI_ENABLE, 0);
    dispi_write(DISPI_BPP, info.bpp as u16);
    dispi_write(DISPI_XRES, info.width as u16);
    dispi_write(DISPI_YRES, info.height as u16);
    dispi_write(DISPI_BANK, 0);
    dispi_write(DISPI_VIRT_WIDTH, info.width as u16);
    dispi_write(DISPI_VIRT_HEIGHT, info.height as u16);
    dispi_write(DISPI_X_OFFSET, 0);
    dispi_write(DISPI_Y_OFFSET, 0);
    dispi_write(DISPI_ENABLE, DISPI_ENABLED_LFB);

    dispi_read(DISPI_XRES) == info.width as u16
        && dispi_read(DISPI_YRES) == info.height as u16
        && dispi_read(DISPI_BPP) == info.bpp as u16
}

/// The page table bit that selects entry 1 of the PAT.
const WRITE_THROUGH: u64 = 1 << 3;

/// Makes entry 1 of the PAT write-combining. The BIOS marks video memory as
/// uncached, which makes drawing a whole screen very slow.
#[cfg(all(not(test), target_os = "none"))]
fn enable_write_combining() {
    const PAT: u32 = 0x277;
    unsafe {
        let low: u32;
        let high: u32;
        core::arch::asm!("rdmsr", in("ecx") PAT, out("eax") low, out("edx") high);
        let low = (low & !0xff00) | 0x0100;
        core::arch::asm!("wrmsr", in("ecx") PAT, in("eax") low, in("edx") high);
    }
}

#[cfg(any(test, not(target_os = "none")))]
fn enable_write_combining() {}

pub fn prepare() -> bool {
    if INITIALIZED.load(Ordering::Acquire) {
        return true;
    }
    let Some(info) = read_info() else {
        return false;
    };
    let Some(back_physical) = find_back_buffer() else {
        return false;
    };
    let flags = if info.fixed() {
        enable_write_combining();
        WRITE_THROUGH
    } else {
        0
    };
    if info.frame_size() > FRAME_CAPACITY - text_mode::MEMORY_SIZE as u64
        || !map_frame(FRAMEBUFFER_VIRTUAL, info.framebuffer_address(), flags)
        || !map_frame(BACK_BUFFER_VIRTUAL, back_physical, 0)
    {
        return false;
    }
    use_info(info);
    INITIALIZED.store(true, Ordering::Release);
    if info.fixed() {
        vga::use_shadow();
        clear_screen();
        let mut line = [0u8; 32];
        vga::write_str(describe(&mut line, info.width, info.height));
    }
    true
}

fn describe(line: &mut [u8; 32], width: u32, height: u32) -> &str {
    use core::fmt::Write;
    struct Line<'a>(&'a mut [u8; 32], usize);
    impl Write for Line<'_> {
        fn write_str(&mut self, text: &str) -> core::fmt::Result {
            let end = self.1 + text.len();
            self.0.get_mut(self.1..end).ok_or(core::fmt::Error)?.copy_from_slice(text.as_bytes());
            self.1 = end;
            Ok(())
        }
    }
    let mut writer = Line(line, 0);
    let _ = writeln!(writer, "display: {width}x{height}");
    let length = writer.1;
    core::str::from_utf8(&line[..length]).unwrap_or("")
}

/// Whether the text console is drawn by the kernel.
fn draws_console() -> bool {
    get().is_some_and(|framebuffer| framebuffer.mode.fixed())
}

/// Blanks the screen and lets the console be drawn anew.
fn clear_screen() {
    if let Some(framebuffer) = get() {
        framebuffer.canvas.fill(framebuffer.canvas.bounds(), 0);
    }
    unsafe { (*core::ptr::addr_of_mut!(DRAWN)).fill(NOT_DRAWN) };
}

/// Brings the console back over whatever a program shows, so that the message of
/// a stopped kernel can be read.
pub fn show_console() {
    if !draws_console() {
        return;
    }
    OWNER.clear();
    clear_screen();
    refresh_console();
}

/// Draws the cells of the text console that have changed, unless a program has
/// the screen. Called for every timer tick.
pub fn refresh_console() {
    if !draws_console() || graphics_owner() != 0 {
        return;
    }
    let Some(framebuffer) = get() else { return };
    let (width, height) = (framebuffer.mode.width, framebuffer.mode.height);
    let glyph_width = font::WIDTH as u32;
    let glyph_height = font::HEIGHT as u32;
    let text_width = CONSOLE_COLUMNS as u32 * glyph_width;
    let text_height = CONSOLE_ROWS as u32 * glyph_height;
    let scale = (width / text_width).min(height / text_height).max(1);
    let left = width.saturating_sub(text_width * scale) / 2;
    let top = height.saturating_sub(text_height * scale) / 2;
    let drawn = unsafe { &mut *core::ptr::addr_of_mut!(DRAWN) };
    for (index, shown) in drawn.iter_mut().enumerate() {
        let cell = vga::cell(index);
        if cell == *shown {
            continue;
        }
        *shown = cell;
        let glyph = font::glyph(u32::from(cell & 0xff));
        let x = left + (index % CONSOLE_COLUMNS) as u32 * glyph_width * scale;
        let y = top + (index / CONSOLE_COLUMNS) as u32 * glyph_height * scale;
        for row in 0..glyph_height * scale {
            let line = row / scale;
            let mut bits = glyph.map_or(0, |glyph| glyph[line as usize]);
            if cell & 0x8000 != 0 && line + 2 >= glyph_height {
                bits = 0xff;
            }
            for column in 0..glyph_width * scale {
                let set = bits & (0x80 >> (column / scale)) != 0;
                framebuffer.canvas.write_pixel(x + column, y + row, if set { CONSOLE_COLOR } else { 0 });
            }
        }
    }
}

fn use_info(mode: DisplayMode) {
    unsafe {
        FRAMEBUFFER = Framebuffer {
            mode,
            canvas: Canvas::new(mode.format(), FRAMEBUFFER_VIRTUAL as usize),
            back_buffer: Canvas::new(mode.format(), BACK_BUFFER_VIRTUAL as usize),
        };
        CURSOR_POSITION = (0, 0, 0);
    }
}

/// Whether [`set_mode`] can be expected to accept the size.
pub fn supports_mode(width: u32, height: u32) -> bool {
    if !prepare() {
        return false;
    }
    let Some(framebuffer) = get() else { return false };
    if framebuffer.mode.fixed() {
        return (width, height) == (framebuffer.mode.width, framebuffer.mode.height);
    }
    framebuffer.mode.resized(width, height).is_some_and(|mode| {
        mode.frame_size() <= u64::from(dispi_read(DISPI_MEMORY_64K)) * 0x10000
    })
}

/// Changes the size of the screen. The caller must then draw all of it. If the
/// display refuses the size, everything stays as it was.
pub fn set_mode(width: u32, height: u32) -> bool {
    if !ensure_initialized() {
        return false;
    }
    let Some(framebuffer) = get() else { return false };
    let old = framebuffer.mode;
    if (old.width, old.height) == (width, height) {
        return true;
    }
    if old.fixed() {
        return false;
    }
    let Some(new) = old.resized(width, height) else {
        return false;
    };
    if new.frame_size() > u64::from(dispi_read(DISPI_MEMORY_64K)) * 0x10000 {
        return false;
    }
    if !activate_dispi(&new) {
        // Changing the mode has cleared the screen.
        activate_dispi(&old);
        framebuffer.back_buffer.mark_dirty(framebuffer.back_buffer.bounds());
        framebuffer.present();
        return false;
    }
    use_info(new);
    true
}

pub fn ensure_initialized() -> bool {
    if !prepare() {
        return false;
    }
    if DISPLAY_ACTIVE.load(Ordering::Acquire) {
        return true;
    }
    let Some(framebuffer) = get() else {
        return false;
    };
    if !framebuffer.mode.fixed() {
        unsafe { text_mode::save(framebuffer.canvas.base() as u64, TEXT_STORAGE) };
        if !activate_dispi(&framebuffer.mode) {
            return false;
        }
    }
    DISPLAY_ACTIVE.store(true, Ordering::Release);
    true
}

pub fn get() -> Option<&'static Framebuffer> {
    if !INITIALIZED.load(Ordering::Acquire) {
        return None;
    }
    Some(unsafe { &*core::ptr::addr_of!(FRAMEBUFFER) })
}

pub fn move_cursor(x: i32, y: i32, color: u32) -> bool {
    let Some(framebuffer) = get() else { return false };
    let (old_x, old_y, _) = unsafe { CURSOR_POSITION };
    let result = framebuffer.present_cursor(old_x, old_y, x, y, color);
    if result {
        unsafe { CURSOR_POSITION = (x, y, color) };
    }
    result
}

pub fn acquire_graphics(pid: u32) -> bool {
    OWNER.claim(0, pid) != Claim::Refused
}

pub fn owns_graphics(pid: u32) -> bool {
    OWNER.owns(0, pid)
}

pub fn input_allowed(pid: u32) -> bool {
    OWNER.input_open(0, pid)
}

pub fn graphics_owner() -> u32 {
    OWNER.owner(0)
}

/// Gives up graphics and returns to the text screen if `pid` was using them.
pub fn release_graphics(pid: u32) {
    if !owns_graphics(pid) {
        return;
    }
    if DISPLAY_ACTIVE.swap(false, Ordering::AcqRel) && !draws_console() {
        if let Some(framebuffer) = get() {
            dispi_write(DISPI_ENABLE, 0);
            unsafe { text_mode::restore(framebuffer.canvas.base() as u64, TEXT_STORAGE) };
            // The next program starts with the usual size again.
            if let Some(info) = framebuffer.mode.resized(TARGET_WIDTH, TARGET_HEIGHT) {
                use_info(info);
            }
        }
    }
    if draws_console() {
        clear_screen();
    }
    OWNER.release(pid);
}

/// The screen, as the graphics calls of programs see it. The picture of a
/// program is the back buffer.
pub struct Display;

impl Screen for Display {
    fn acquire(pid: u32) -> Option<&'static Canvas> {
        if !acquire_graphics(pid) {
            return None;
        }
        let framebuffer = prepare().then(get).flatten();
        if framebuffer.is_none() {
            release_graphics(pid);
        }
        framebuffer.map(Framebuffer::back_buffer)
    }

    fn canvas_of(pid: u32) -> Option<&'static Canvas> {
        if !owns_graphics(pid) || !prepare() {
            return None;
        }
        get().map(Framebuffer::back_buffer)
    }

    fn present(_: &'static Canvas) -> bool {
        ensure_initialized() && get().is_some_and(Framebuffer::present)
    }

    fn read_mouse() -> Option<MouseEvent> {
        mouse::read()
    }

    fn supports_mode(width: u32, height: u32) -> bool {
        supports_mode(width, height)
    }

    fn set_mode(pid: u32, width: u32, height: u32) -> bool {
        owns_graphics(pid) && set_mode(width, height)
    }

    fn move_cursor(pid: u32, x: i32, y: i32, color: u32) -> bool {
        owns_graphics(pid) && ensure_initialized() && move_cursor(x, y, color)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_mode_of_the_bios_may_have_another_size() {
        let mut info = test_info();
        (info.width, info.height, info.pitch) = (1280, 1024, 1280 * 4);
        assert!(!info.valid());
        info.flags = FIXED_MODE;
        assert!(info.valid());
        info.width = 640;
        assert!(!info.valid());
    }

    fn test_info() -> DisplayMode {
        let mut info = DisplayMode::EMPTY;
        info.magic = GRAPHICS_INFO_MAGIC;
        info.version = GRAPHICS_INFO_VERSION;
        info.width = TARGET_WIDTH;
        info.height = TARGET_HEIGHT;
        info.pitch = TARGET_WIDTH * 4;
        info.bpp = 32;
        info.framebuffer_low = 0x10000000;
        info.red_mask = 0x00FF0000;
        info.red_shift = 16;
        info.green_mask = 0x0000FF00;
        info.green_shift = 8;
        info.blue_mask = 0x000000FF;
        info.blue_shift = 0;
        info
    }

    #[test]
    fn rejects_invalid_boot_records() {
        let mut info = DisplayMode::EMPTY;
        assert!(!info.valid());
        info = test_info();
        assert!(info.valid());
        info.pitch = TARGET_WIDTH * 2;
        assert!(!info.valid());
        info = test_info();
        info.red_shift = 32;
        assert!(!info.valid());
    }

    #[test]
    fn other_sizes_must_fit_the_adapter_and_the_mapped_memory() {
        let info = test_info();
        for (width, height) in [(800, 600), (1280, 720), (1360, 768), (2560, 1440), (2560, 1600)] {
            let resized = info.resized(width, height).unwrap();
            assert_eq!((resized.width, resized.height, resized.pitch), (width, height, width * 4));
            assert_eq!(resized.framebuffer_address(), info.framebuffer_address());
        }
        for (width, height) in [(1366, 768), (640, 480), (3840, 2160), (0, 0), (u32::MAX, u32::MAX)] {
            assert!(info.resized(width, height).is_none());
        }
    }

    fn framebuffer(front: &mut [u32; 16], back: &mut [u32; 16]) -> Framebuffer {
        let format = GraphicsInfo::rgb(4, 4);
        let framebuffer = unsafe {
            Framebuffer {
                mode: DisplayMode::EMPTY,
                canvas: Canvas::new(format, front.as_mut_ptr() as usize),
                back_buffer: Canvas::new(format, back.as_mut_ptr() as usize),
            }
        };
        framebuffer.back_buffer.clear_dirty();
        framebuffer
    }

    #[test]
    fn presents_and_clears_only_the_dirty_back_buffer_region() {
        let (mut front, mut back) = ([0; 16], [0; 16]);
        let framebuffer = framebuffer(&mut front, &mut back);
        let back_buffer = framebuffer.back_buffer();
        back_buffer.fill(back_buffer.region(1, 1, 2, 2), 0x1234);
        assert!(framebuffer.present());
        assert_eq!(framebuffer.canvas.pixel(1, 1), Some(0x1234));
        assert_eq!(framebuffer.canvas.pixel(0, 0), Some(0));
        assert!(back_buffer.dirty_region().is_empty());
        back_buffer.fill(back_buffer.region(3, 3, 1, 1), 0x5678);
        assert!(framebuffer.present());
        assert_eq!(framebuffer.canvas.pixel(3, 3), Some(0x5678));
    }

    #[test]
    fn graphics_ownership_is_exclusive_and_released_by_owner() {
        release_graphics(1);
        release_graphics(2);
        assert!(acquire_graphics(1));
        assert!(acquire_graphics(1));
        assert!(!acquire_graphics(2));
        release_graphics(2);
        assert!(owns_graphics(1));
        release_graphics(1);
        assert!(acquire_graphics(2));
        assert!(owns_graphics(2));
        release_graphics(2);
        assert!(!owns_graphics(2));
    }

    #[test]
    fn rejects_framebuffer_physical_address_overflow() {
        let physical = u64::MAX - (LARGE_PAGE_SIZE - 1);
        assert_eq!(physical % LARGE_PAGE_SIZE, 0);
        assert!(frame_physical_addresses(physical).is_none());
    }

    #[test]
    fn selects_only_fully_usable_back_buffer_ranges() {
        let usable = MemoryMapEntry {
            base_low: 0,
            base_high: 0,
            length_low: 0x4000000,
            length_high: 0,
            kind: 1,
            acpi: 1,
        };
        let frame_size = FRAME_CAPACITY;
        assert_eq!(
            select_back_buffer(&[usable], frame_size),
            Some(BACK_BUFFER_PHYSICAL)
        );

        let reserved = MemoryMapEntry {
            base_low: BACK_BUFFER_PHYSICAL as u32,
            base_high: 0,
            length_low: 0x1000,
            length_high: 0,
            kind: 2,
            acpi: 1,
        };
        assert_eq!(select_back_buffer(&[usable, reserved], frame_size), None);
        assert_eq!(select_back_buffer(&[reserved], frame_size), None);
    }

    #[test]
    fn memory_map_count_ignores_unwritten_upper_padding() {
        let count_word = 0xffff_0003u32;
        let address = &count_word as *const u32 as usize;
        assert_eq!(read_memory_map_count(address), 3);
    }

    #[test]
    fn presentation_rejects_different_pixel_shifts() {
        let (mut front, mut back) = ([0; 16], [0; 16]);
        let mut framebuffer = framebuffer(&mut front, &mut back);
        let format = GraphicsInfo { red_shift: 15, ..GraphicsInfo::rgb(4, 4) };
        framebuffer.back_buffer = unsafe { Canvas::new(format, back.as_mut_ptr() as usize) };
        assert!(!framebuffer.present());
    }
}
