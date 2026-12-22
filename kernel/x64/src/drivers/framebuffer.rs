use core::cell::Cell;
use core::sync::atomic::{AtomicBool, AtomicU32, Ordering};

use crate::drivers::port::{inw, outw};
use crate::drivers::{font, text_mode};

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
const BACK_BUFFER_VIRTUAL: u64 = 0x30000000;
const MEMORY_MAP_COUNT_ADDRESS: usize = 0x9100;
const MEMORY_MAP_ENTRIES_ADDRESS: usize = 0x9104;
const MEMORY_MAP_ENTRY_SIZE: usize = 24;
const MAX_MEMORY_MAP_ENTRIES: usize = 128;
const PD_ADDRESS: *mut u64 = 0x72000 as *mut u64;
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

#[repr(C)]
#[derive(Clone, Copy)]
pub struct GraphicsInfo {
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

impl GraphicsInfo {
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

    fn valid(&self) -> bool {
        self.magic == GRAPHICS_INFO_MAGIC
            && self.version == GRAPHICS_INFO_VERSION
            && self.width == TARGET_WIDTH
            && self.height == TARGET_HEIGHT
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

/// An arrow: the black outline and the colored inside of each row.
const CURSOR_SHAPE: [(u16, u16); 16] = [
    (0x8000, 0x0000),
    (0xc000, 0x0000),
    (0xa000, 0x4000),
    (0x9000, 0x6000),
    (0x8800, 0x7000),
    (0x8400, 0x7800),
    (0x8200, 0x7c00),
    (0x8100, 0x7e00),
    (0x8080, 0x7f00),
    (0x83c0, 0x7c00),
    (0x9200, 0x6c00),
    (0xa900, 0x4600),
    (0xc900, 0x0600),
    (0x8480, 0x0300),
    (0x0480, 0x0300),
    (0x0300, 0x0000),
];

fn clip_rect(
    x: i32,
    y: i32,
    width: i32,
    height: i32,
    bounds_width: u32,
    bounds_height: u32,
) -> Option<(i64, i64, i64, i64)> {
    if width <= 0 || height <= 0 {
        return None;
    }
    let x0 = i64::from(x).max(0);
    let y0 = i64::from(y).max(0);
    let x1 = (i64::from(x) + i64::from(width)).min(i64::from(bounds_width));
    let y1 = (i64::from(y) + i64::from(height)).min(i64::from(bounds_height));
    (x0 < x1 && y0 < y1).then_some((x0, y0, x1, y1))
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct DirtyRegion {
    x0: i64,
    y0: i64,
    x1: i64,
    y1: i64,
}

impl DirtyRegion {
    pub const EMPTY: Self = Self {
        x0: 0,
        y0: 0,
        x1: 0,
        y1: 0,
    };

    fn new(x0: i64, y0: i64, x1: i64, y1: i64) -> Self {
        if x0 < x1 && y0 < y1 {
            Self { x0, y0, x1, y1 }
        } else {
            Self::EMPTY
        }
    }

    fn full(width: u32, height: u32) -> Self {
        Self::new(0, 0, i64::from(width), i64::from(height))
    }

    fn clipped(
        x: i32,
        y: i32,
        width: i32,
        height: i32,
        bounds_width: u32,
        bounds_height: u32,
    ) -> Self {
        clip_rect(x, y, width, height, bounds_width, bounds_height)
            .map(|(x0, y0, x1, y1)| Self::new(x0, y0, x1, y1))
            .unwrap_or(Self::EMPTY)
    }

    pub fn union(self, other: Self) -> Self {
        if self.is_empty() {
            return other;
        }
        if other.is_empty() {
            return self;
        }
        Self::new(
            self.x0.min(other.x0),
            self.y0.min(other.y0),
            self.x1.max(other.x1),
            self.y1.max(other.y1),
        )
    }

    pub fn intersect(self, other: Self) -> Self {
        Self::new(
            self.x0.max(other.x0),
            self.y0.max(other.y0),
            self.x1.min(other.x1),
            self.y1.min(other.y1),
        )
    }

    pub fn is_empty(self) -> bool {
        self.x0 >= self.x1 || self.y0 >= self.y1
    }

    fn contains(self, x: i64, y: i64) -> bool {
        x >= self.x0 && x < self.x1 && y >= self.y0 && y < self.y1
    }

    fn as_tuple(self) -> (i32, i32, i32, i32) {
        (
            self.x0 as i32,
            self.y0 as i32,
            (self.x1 - self.x0) as i32,
            (self.y1 - self.y0) as i32,
        )
    }
}

pub struct Canvas {
    info: GraphicsInfo,
    base: u64,
    dirty: Cell<DirtyRegion>,
}

impl Canvas {
    const EMPTY: Self = Self {
        info: GraphicsInfo::EMPTY,
        base: 0,
        dirty: Cell::new(DirtyRegion::EMPTY),
    };

    fn new(info: GraphicsInfo, base: u64) -> Self {
        Self {
            dirty: Cell::new(DirtyRegion::full(info.width, info.height)),
            info,
            base,
        }
    }

    pub fn width(&self) -> u32 {
        self.info.width
    }

    pub fn height(&self) -> u32 {
        self.info.height
    }

    pub fn pitch(&self) -> u32 {
        self.info.pitch
    }

    pub fn red_mask(&self) -> u32 {
        self.info.red_mask
    }

    pub fn red_shift(&self) -> u32 {
        self.info.red_shift
    }

    pub fn green_mask(&self) -> u32 {
        self.info.green_mask
    }

    pub fn green_shift(&self) -> u32 {
        self.info.green_shift
    }

    pub fn blue_mask(&self) -> u32 {
        self.info.blue_mask
    }

    pub fn blue_shift(&self) -> u32 {
        self.info.blue_shift
    }

    pub fn rgb(&self, red: u8, green: u8, blue: u8) -> u32 {
        ((u32::from(red) << self.info.red_shift) & self.info.red_mask)
            | ((u32::from(green) << self.info.green_shift) & self.info.green_mask)
            | ((u32::from(blue) << self.info.blue_shift) & self.info.blue_mask)
    }

    fn write_pixel(&self, x: u32, y: u32, color: u32) -> bool {
        if x >= self.width() || y >= self.height() {
            return false;
        }
        let offset = y as usize * self.info.pitch as usize + x as usize * 4;
        unsafe {
            core::ptr::write_volatile((self.base as *mut u8).add(offset) as *mut u32, color);
        }
        true
    }

    fn mark_dirty(&self, region: DirtyRegion) {
        self.dirty.set(self.dirty.get().union(region));
    }

    pub fn dirty_region(&self) -> DirtyRegion {
        self.dirty.get()
    }

    fn clear_dirty(&self) {
        self.dirty.set(DirtyRegion::EMPTY);
    }

    pub fn set_pixel(&self, x: u32, y: u32, color: u32) -> bool {
        if !self.write_pixel(x, y, color) {
            return false;
        }
        self.mark_dirty(DirtyRegion::clipped(
            x as i32,
            y as i32,
            1,
            1,
            self.width(),
            self.height(),
        ));
        true
    }

    pub fn pixel(&self, x: u32, y: u32) -> Option<u32> {
        if x >= self.width() || y >= self.height() {
            return None;
        }
        let offset = y as usize * self.info.pitch as usize + x as usize * 4;
        Some(unsafe {
            core::ptr::read_volatile((self.base as *const u8).add(offset) as *const u32)
        })
    }

    /// Returns the part of a rectangle that lies on this canvas.
    pub fn region(&self, x: i32, y: i32, width: i32, height: i32) -> DirtyRegion {
        DirtyRegion::clipped(x, y, width, height, self.width(), self.height())
    }

    pub fn bounds(&self) -> DirtyRegion {
        DirtyRegion::full(self.width(), self.height())
    }

    /// Fills a region returned by `region` or `bounds`, or a part of one.
    pub fn fill(&self, region: DirtyRegion, color: u32) {
        if region.is_empty() {
            return;
        }
        self.mark_dirty(region);
        let width = (region.x1 - region.x0) as usize;
        for row in region.y0..region.y1 {
            let offset = row as usize * self.info.pitch as usize + region.x0 as usize * 4;
            unsafe {
                core::slice::from_raw_parts_mut((self.base as *mut u8).add(offset) as *mut u32, width)
                    .fill(color);
            }
        }
    }

    /// Draws one character without a background. Unknown characters are skipped.
    pub fn draw_glyph(&self, clip: DirtyRegion, x: i32, y: i32, character: u32, color: u32) {
        let region = self.region(x, y, font::WIDTH, font::HEIGHT).intersect(clip);
        let Some(rows) = font::glyph(character) else {
            return;
        };
        if region.is_empty() {
            return;
        }
        self.mark_dirty(region);
        for row in region.y0..region.y1 {
            let bits = rows[(row - i64::from(y)) as usize];
            for column in region.x0..region.x1 {
                if bits & (0x80 >> (column - i64::from(x))) != 0 {
                    self.write_pixel(column as u32, row as u32, color);
                }
            }
        }
    }

    /// Draws `stride` wide rows of palette numbers. `pixels` must reach to the
    /// end of the last row.
    pub fn draw_image(
        &self,
        (x, y, width, height): (i32, i32, i32, i32),
        pixels: &[u8],
        stride: usize,
        palette: &[u32; 256],
    ) {
        let region = self.region(x, y, width, height);
        if region.is_empty() {
            return;
        }
        self.mark_dirty(region);
        for row in region.y0..region.y1 {
            let start = (row - i64::from(y)) as usize * stride + (region.x0 - i64::from(x)) as usize;
            let source = &pixels[start..start + (region.x1 - region.x0) as usize];
            let offset = row as usize * self.info.pitch as usize + region.x0 as usize * 4;
            let target = unsafe {
                core::slice::from_raw_parts_mut(
                    (self.base as *mut u8).add(offset) as *mut u32,
                    source.len(),
                )
            };
            for (target, &color) in target.iter_mut().zip(source) {
                *target = palette[usize::from(color)];
            }
        }
    }

    pub fn set_pixel_clipped(&self, clip: DirtyRegion, x: i32, y: i32, color: u32) {
        if clip.contains(i64::from(x), i64::from(y)) {
            self.set_pixel(x as u32, y as u32, color);
        }
    }
}

pub struct Framebuffer {
    canvas: Canvas,
    back_buffer: Canvas,
}

impl Framebuffer {
    pub fn width(&self) -> u32 {
        self.canvas.width()
    }

    pub fn height(&self) -> u32 {
        self.canvas.height()
    }

    pub fn pitch(&self) -> u32 {
        self.canvas.pitch()
    }

    pub fn red_mask(&self) -> u32 {
        self.canvas.red_mask()
    }

    pub fn red_shift(&self) -> u32 {
        self.canvas.red_shift()
    }

    pub fn green_mask(&self) -> u32 {
        self.canvas.green_mask()
    }

    pub fn green_shift(&self) -> u32 {
        self.canvas.green_shift()
    }

    pub fn blue_mask(&self) -> u32 {
        self.canvas.blue_mask()
    }

    pub fn blue_shift(&self) -> u32 {
        self.canvas.blue_shift()
    }

    const EMPTY: Self = Self {
        canvas: Canvas::EMPTY,
        back_buffer: Canvas::EMPTY,
    };

    pub fn back_buffer(&self) -> &Canvas {
        &self.back_buffer
    }

    fn compatible(&self) -> bool {
        let source = &self.back_buffer;
        let destination = &self.canvas;
        source.info.width == destination.info.width
            && source.info.height == destination.info.height
            && source.info.pitch == destination.info.pitch
            && source.info.red_mask == destination.info.red_mask
            && source.info.red_shift == destination.info.red_shift
            && source.info.green_mask == destination.info.green_mask
            && source.info.green_shift == destination.info.green_shift
            && source.info.blue_mask == destination.info.blue_mask
            && source.info.blue_shift == destination.info.blue_shift
    }

    pub fn present(&self) -> bool {
        if !self.compatible() {
            return false;
        }
        let region = self.back_buffer.dirty_region();
        if region.is_empty() {
            return true;
        }
        let (x, y, width, height) = region.as_tuple();
        if !self.present_region(x, y, width, height) {
            return false;
        }
        self.back_buffer.clear_dirty();
        true
    }

    pub fn present_region(&self, x: i32, y: i32, width: i32, height: i32) -> bool {
        if !self.compatible() {
            return false;
        }
        let Some((x0, y0, x1, y1)) = clip_rect(
            x,
            y,
            width,
            height,
            self.canvas.width(),
            self.canvas.height(),
        ) else {
            return true;
        };
        let source = &self.back_buffer;
        let destination = &self.canvas;
        let row_bytes = (x1 - x0) as usize * 4;
        for row in y0..y1 {
            let offset = row as usize * destination.info.pitch as usize + x0 as usize * 4;
            unsafe {
                core::ptr::copy_nonoverlapping(
                    (source.base as *const u8).add(offset),
                    (destination.base as *mut u8).add(offset),
                    row_bytes,
                );
            }
        }
        true
    }

    fn draw_cursor(&self, x: i32, y: i32, color: u32) {
        for (row, (outline, fill)) in CURSOR_SHAPE.iter().enumerate() {
            for column in 0..16 {
                let bit = 0x8000u16 >> column;
                let color = match (outline & bit != 0, fill & bit != 0) {
                    (true, _) => 0,
                    (_, true) => color,
                    _ => continue,
                };
                self.canvas
                    .write_pixel((x + column) as u32, (y + row as i32) as u32, color);
            }
        }
    }

    pub fn present_with_cursor(&self, x: i32, y: i32, color: u32) -> bool {
        if !self.present() {
            return false;
        }
        self.draw_cursor(x, y, color);
        true
    }

    pub fn present_cursor(
        &self,
        old_x: i32,
        old_y: i32,
        new_x: i32,
        new_y: i32,
        color: u32,
    ) -> bool {
        if !self.compatible() || !self.present() {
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
static GRAPHICS_OWNER: AtomicU32 = AtomicU32::new(0);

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

fn read_info() -> Option<GraphicsInfo> {
    let info = unsafe { core::ptr::read_volatile(GRAPHICS_INFO_ADDRESS as *const GraphicsInfo) };
    info.valid().then_some(info)
}

/// Maps `FRAME_CAPACITY` bytes with large pages, which need no page tables.
fn map_frame(virtual_address: u64, physical: u64) -> bool {
    const PRESENT_WRITE_LARGE: u64 = 0x83;
    if physical % LARGE_PAGE_SIZE != 0 {
        return false;
    }
    for offset in (0..FRAME_CAPACITY).step_by(LARGE_PAGE_SIZE as usize) {
        let index = ((virtual_address + offset) / LARGE_PAGE_SIZE % 512) as usize;
        unsafe { PD_ADDRESS.add(index).write((physical + offset) | PRESENT_WRITE_LARGE) };
    }
    true
}

fn activate_dispi(info: &GraphicsInfo) -> bool {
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
    if info.frame_size() > FRAME_CAPACITY - text_mode::MEMORY_SIZE as u64
        || !map_frame(FRAMEBUFFER_VIRTUAL, info.framebuffer_address())
        || !map_frame(BACK_BUFFER_VIRTUAL, back_physical)
    {
        return false;
    }
    use_info(info);
    INITIALIZED.store(true, Ordering::Release);
    true
}

fn use_info(info: GraphicsInfo) {
    unsafe {
        FRAMEBUFFER = Framebuffer {
            canvas: Canvas::new(info, FRAMEBUFFER_VIRTUAL),
            back_buffer: Canvas::new(info, BACK_BUFFER_VIRTUAL),
        };
        CURSOR_POSITION = (0, 0, 0);
    }
}

/// Changes the size of the screen. The caller must then draw all of it. If the
/// display refuses the size, everything stays as it was.
pub fn set_mode(width: u32, height: u32) -> bool {
    if !ensure_initialized() {
        return false;
    }
    let Some(framebuffer) = get() else { return false };
    let old = framebuffer.canvas.info;
    if (old.width, old.height) == (width, height) {
        return true;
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
    unsafe { text_mode::save(framebuffer.canvas.base, TEXT_STORAGE) };
    if !activate_dispi(&framebuffer.canvas.info) {
        return false;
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

pub fn present_with_cursor(x: i32, y: i32, color: u32) -> bool {
    let Some(framebuffer) = get() else { return false };
    let result = framebuffer.present_with_cursor(x, y, color);
    if result {
        unsafe { CURSOR_POSITION = (x, y, color) };
    }
    result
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
    if pid == 0 {
        return false;
    }
    let owner = GRAPHICS_OWNER.load(Ordering::Acquire);
    if owner == pid {
        return true;
    }
    if owner != 0 {
        return false;
    }
    GRAPHICS_OWNER
        .compare_exchange(0, pid, Ordering::AcqRel, Ordering::Acquire)
        .is_ok()
}

pub fn owns_graphics(pid: u32) -> bool {
    pid != 0 && GRAPHICS_OWNER.load(Ordering::Acquire) == pid
}

pub fn input_allowed(pid: u32) -> bool {
    if pid == 0 {
        return false;
    }
    let owner = GRAPHICS_OWNER.load(Ordering::Acquire);
    owner == 0 || owner == pid
}

pub fn graphics_owner() -> u32 {
    GRAPHICS_OWNER.load(Ordering::Acquire)
}

/// Gives up graphics and returns to the text screen if `pid` was using them.
pub fn release_graphics(pid: u32) {
    if !owns_graphics(pid) {
        return;
    }
    if DISPLAY_ACTIVE.swap(false, Ordering::AcqRel) {
        if let Some(framebuffer) = get() {
            dispi_write(DISPI_ENABLE, 0);
            unsafe { text_mode::restore(framebuffer.canvas.base, TEXT_STORAGE) };
            // The next program starts with the usual size again.
            if let Some(info) = framebuffer.canvas.info.resized(TARGET_WIDTH, TARGET_HEIGHT) {
                use_info(info);
            }
        }
    }
    GRAPHICS_OWNER.store(0, Ordering::Release);
}

#[cfg(test)]
mod tests {
    use super::*;

    fn test_info() -> GraphicsInfo {
        let mut info = GraphicsInfo::EMPTY;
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
        let mut info = GraphicsInfo::EMPTY;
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
    fn clips_rectangles_to_framebuffer_bounds() {
        assert_eq!(clip_rect(-10, -20, 30, 40, 100, 100), Some((0, 0, 20, 20)));
        assert_eq!(
            clip_rect(90, 90, 20, 20, 100, 100),
            Some((90, 90, 100, 100))
        );
        assert_eq!(clip_rect(100, 0, 20, 20, 100, 100), None);
        assert_eq!(clip_rect(0, 0, 0, 20, 100, 100), None);
    }

    #[test]
    fn converts_colors_with_reported_masks() {
        let canvas = Canvas {
            info: test_info(),
            base: 0,
            dirty: Cell::new(DirtyRegion::EMPTY),
        };
        assert_eq!(canvas.rgb(240, 220, 80), 0x00F0_DC50);
    }

    #[test]
    fn dirty_regions_clip_and_conservatively_union() {
        let first = DirtyRegion::clipped(-10, -20, 30, 40, 100, 100);
        assert_eq!(first, DirtyRegion::new(0, 0, 20, 20));
        let second = DirtyRegion::clipped(90, 90, 20, 20, 100, 100);
        assert_eq!(first.union(second), DirtyRegion::new(0, 0, 100, 100));
        assert!(DirtyRegion::clipped(100, 0, 20, 20, 100, 100).is_empty());
        assert!(DirtyRegion::clipped(i32::MAX, 0, 20, 20, 100, 100).is_empty());
    }

    #[test]
    fn canvas_tracks_clipped_writes_and_ignores_out_of_bounds_pixels() {
        let mut info = test_info();
        info.width = 4;
        info.height = 4;
        info.pitch = 16;
        let mut pixels = [0u32; 16];
        let canvas = Canvas::new(info, pixels.as_mut_ptr() as u64);
        canvas.clear_dirty();
        assert!(!canvas.set_pixel(4, 0, 1));
        assert!(canvas.dirty_region().is_empty());
        canvas.fill(canvas.region(-1, -1, 3, 3), 0x1234);
        assert_eq!(canvas.dirty_region(), DirtyRegion::new(0, 0, 2, 2));
        canvas.clear_dirty();
        canvas.set_pixel(3, 3, 0x5678);
        assert_eq!(canvas.dirty_region(), DirtyRegion::new(3, 3, 4, 4));
        assert_eq!(canvas.pixel(1, 1), Some(0x1234));
    }

    #[test]
    fn clips_fills_and_glyphs_to_a_region() {
        let mut info = test_info();
        info.width = 12;
        info.height = 20;
        info.pitch = 48;
        let mut pixels = [0u32; 240];
        let canvas = Canvas::new(info, pixels.as_mut_ptr() as u64);
        let clip = canvas.region(2, 4, 4, 6);
        canvas.clear_dirty();

        canvas.draw_glyph(clip, 0, 0, b'H'.into(), 7);
        let rows = font::glyph(b'H'.into()).unwrap();
        for y in 0..20u32 {
            for x in 0..12u32 {
                let inside = (2..6).contains(&x) && (4..10).contains(&y);
                let lit = inside && rows[y as usize] & (0x80 >> x) != 0;
                assert_eq!(canvas.pixel(x, y), Some(if lit { 7 } else { 0 }), "{x},{y}");
            }
        }
        assert_eq!(canvas.dirty_region().as_tuple(), (2, 4, 4, 6));

        canvas.fill(canvas.region(-5, 8, 100, 100).intersect(clip), 9);
        assert_eq!(canvas.pixel(2, 8), Some(9));
        assert_eq!(canvas.pixel(5, 9), Some(9));
        assert_eq!(canvas.pixel(6, 8), Some(0));
        assert_eq!(canvas.pixel(2, 10), Some(0));

        // Off-screen and unknown characters must not touch memory.
        canvas.draw_glyph(canvas.bounds(), -100, i32::MAX, b'H'.into(), 1);
        canvas.draw_glyph(canvas.bounds(), 0, 0, u32::MAX, 1);
        assert_eq!(canvas.pixel(0, 0), Some(0));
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

    #[test]
    fn draws_the_visible_part_of_an_image() {
        let mut info = test_info();
        info.width = 4;
        info.height = 3;
        info.pitch = 16;
        let mut pixels = [0u32; 12];
        let canvas = Canvas::new(info, pixels.as_mut_ptr() as u64);
        canvas.clear_dirty();
        let mut palette = [0; 256];
        for (index, color) in palette.iter_mut().enumerate() {
            *color = index as u32 * 10;
        }
        // Three columns and rows of an image that is four wide.
        let image = [1, 2, 3, 99, 4, 5, 6, 99, 7, 8, 9];
        canvas.draw_image((-1, 1, 3, 3), &image, 4, &palette);
        assert_eq!(pixels, [0, 0, 0, 0, 20, 30, 0, 0, 50, 60, 0, 0]);
        assert_eq!(canvas.dirty_region(), DirtyRegion::new(0, 1, 2, 3));
        canvas.draw_image((4, 0, 3, 3), &image, 4, &palette);
        assert_eq!(pixels[3], 0);
    }

    #[test]
    fn presents_and_clears_only_the_dirty_back_buffer_region() {
        let mut info = test_info();
        info.width = 4;
        info.height = 4;
        info.pitch = 16;
        let mut front = [0u32; 16];
        let mut back = [0u32; 16];
        let framebuffer = Framebuffer {
            canvas: Canvas::new(info, front.as_mut_ptr() as u64),
            back_buffer: Canvas::new(info, back.as_mut_ptr() as u64),
        };
        framebuffer.canvas.clear_dirty();
        framebuffer.back_buffer.clear_dirty();
        framebuffer.back_buffer.fill(framebuffer.back_buffer.region(1, 1, 2, 2), 0x1234);
        assert!(framebuffer.present());
        assert_eq!(framebuffer.canvas.pixel(1, 1), Some(0x1234));
        assert_eq!(framebuffer.canvas.pixel(0, 0), Some(0));
        assert!(framebuffer.back_buffer.dirty_region().is_empty());
        framebuffer.back_buffer.fill(framebuffer.back_buffer.region(3, 3, 1, 1), 0x5678);
        assert!(framebuffer.present());
        assert_eq!(framebuffer.canvas.pixel(3, 3), Some(0x5678));
        assert!(framebuffer.back_buffer.dirty_region().is_empty());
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
        let mut info = test_info();
        info.width = 4;
        info.height = 4;
        info.pitch = 16;
        let mut front = [0u32; 16];
        let mut back = [0u32; 16];
        let mut framebuffer = Framebuffer {
            canvas: Canvas::new(info, front.as_mut_ptr() as u64),
            back_buffer: Canvas::new(info, back.as_mut_ptr() as u64),
        };
        framebuffer.back_buffer.info.red_shift = 15;
        assert!(!framebuffer.present());
    }
}
