use core::sync::atomic::{AtomicBool, AtomicU32, Ordering};

use crate::drivers::port::{inw, outw};

const GRAPHICS_INFO_ADDRESS: usize = 0x8000;
const GRAPHICS_INFO_MAGIC: u32 = 0x4D474658;
const GRAPHICS_INFO_VERSION: u32 = 1;
const TARGET_WIDTH: u32 = 1920;
const TARGET_HEIGHT: u32 = 1080;
const PAGE_SIZE: u64 = 4096;
const PAGE_TABLE_BASE: u64 = 0x320000;
const FRAMEBUFFER_VIRTUAL: u64 = 0x20000000;
const BACK_BUFFER_PHYSICAL: u64 = 0x1000000;
const BACK_BUFFER_VIRTUAL: u64 = 0x30000000;
const BACK_BUFFER_PAGE_TABLE_BASE: u64 = 0x324000;
const MEMORY_MAP_COUNT_ADDRESS: usize = 0x9100;
const MEMORY_MAP_ENTRIES_ADDRESS: usize = 0x9104;
const MEMORY_MAP_ENTRY_SIZE: usize = 24;
const MAX_MEMORY_MAP_ENTRIES: usize = 128;
const PAGE_TABLE_ENTRIES: usize = 512;
const MAX_PAGE_TABLES: usize = 4;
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

pub struct Canvas {
    info: GraphicsInfo,
    base: u64,
}

impl Canvas {
    const EMPTY: Self = Self {
        info: GraphicsInfo::EMPTY,
        base: 0,
    };

    fn new(info: GraphicsInfo, base: u64) -> Self {
        Self { info, base }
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

    pub fn set_pixel(&self, x: u32, y: u32, color: u32) -> bool {
        if x >= self.width() || y >= self.height() {
            return false;
        }
        let offset = y as usize * self.info.pitch as usize + x as usize * 4;
        unsafe {
            core::ptr::write_volatile((self.base as *mut u8).add(offset) as *mut u32, color);
        }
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

    pub fn fill_rect(&self, x: i32, y: i32, width: i32, height: i32, color: u32) {
        let Some((x0, y0, x1, y1)) = clip_rect(x, y, width, height, self.width(), self.height())
        else {
            return;
        };

        for row in y0..y1 {
            for column in x0..x1 {
                self.set_pixel(column as u32, row as u32, color);
            }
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
            && source.info.green_mask == destination.info.green_mask
            && source.info.blue_mask == destination.info.blue_mask
    }

    pub fn present(&self) -> bool {
        if !self.compatible() {
            return false;
        }
        let source = &self.back_buffer;
        let destination = &self.canvas;
        let row_bytes = destination.info.width as usize * 4;
        for row in 0..destination.info.height as usize {
            let offset = row * destination.info.pitch as usize;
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
        for offset in 0..16 {
            self.canvas.set_pixel((x + offset) as u32, y as u32, color);
            self.canvas.set_pixel(x as u32, (y + offset) as u32, color);
            self.canvas.set_pixel(
                (x + offset) as u32,
                (y + 15 - offset) as u32,
                color,
            );
            self.canvas.set_pixel(
                (x + 15 - offset) as u32,
                (y + offset) as u32,
                color,
            );
            self.canvas.set_pixel((x + offset) as u32, (y + offset) as u32, color);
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
        if !self.compatible() {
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

fn read_back_buffer(info: &GraphicsInfo) -> Option<(u64, u64)> {
    let frame_size = u64::from(info.pitch).checked_mul(u64::from(info.height))?;
    let count =
        unsafe { core::ptr::read_volatile(MEMORY_MAP_COUNT_ADDRESS as *const u32) } as usize;
    if count == 0 || count > MAX_MEMORY_MAP_ENTRIES {
        return None;
    }

    let mut entries = [MemoryMapEntry::EMPTY; MAX_MEMORY_MAP_ENTRIES];
    for (index, entry) in entries.iter_mut().take(count).enumerate() {
        let address = MEMORY_MAP_ENTRIES_ADDRESS + index * MEMORY_MAP_ENTRY_SIZE;
        *entry = unsafe { core::ptr::read_unaligned(address as *const MemoryMapEntry) };
    }
    let physical = select_back_buffer(&entries[..count], frame_size)?;
    Some((physical, frame_size))
}

static mut FRAMEBUFFER: Framebuffer = Framebuffer::EMPTY;
static mut CURSOR_POSITION: (i32, i32, u32) = (0, 0, 0);
static INITIALIZED: AtomicBool = AtomicBool::new(false);
static DISPLAY_ACTIVE: AtomicBool = AtomicBool::new(false);
static GRAPHICS_OWNER: AtomicU32 = AtomicU32::new(0);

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

fn map_framebuffer(info: &GraphicsInfo) -> Option<u64> {
    let frame_size = u64::from(info.pitch).checked_mul(u64::from(info.height))?;
    let page_count = frame_size.checked_add(PAGE_SIZE - 1)? / PAGE_SIZE;
    let table_count = (page_count as usize + PAGE_TABLE_ENTRIES - 1) / PAGE_TABLE_ENTRIES;
    if table_count == 0 || table_count > MAX_PAGE_TABLES {
        return None;
    }

    for table in 0..table_count {
        let pages = (PAGE_TABLE_BASE + table as u64 * PAGE_SIZE) as *mut u64;
        for index in 0..PAGE_TABLE_ENTRIES {
            unsafe { pages.add(index).write(0) };
        }
    }

    for page in 0..page_count {
        let virtual_address = FRAMEBUFFER_VIRTUAL + page * PAGE_SIZE;
        let pd_index = ((virtual_address >> 21) & 0x1FF) as usize;
        let pt_index = ((virtual_address >> 12) & 0x1FF) as usize;
        let table = (page as usize / PAGE_TABLE_ENTRIES) as u64;
        let pages = (PAGE_TABLE_BASE + table * PAGE_SIZE) as *mut u64;
        let physical = info.framebuffer_address() + page * PAGE_SIZE;
        unsafe {
            PD_ADDRESS.add(pd_index).write(pages as u64 | 0x03);
            pages.add(pt_index).write(physical | 0x03);
        }
    }

    Some(FRAMEBUFFER_VIRTUAL)
}

fn map_back_buffer(physical: u64, frame_size: u64) -> Option<u64> {
    let page_count = frame_size.checked_add(PAGE_SIZE - 1)? / PAGE_SIZE;
    let table_count = (page_count as usize + PAGE_TABLE_ENTRIES - 1) / PAGE_TABLE_ENTRIES;
    if table_count == 0 || table_count > MAX_PAGE_TABLES {
        return None;
    }

    for table in 0..table_count {
        let pages = (BACK_BUFFER_PAGE_TABLE_BASE + table as u64 * PAGE_SIZE) as *mut u64;
        for index in 0..PAGE_TABLE_ENTRIES {
            unsafe { pages.add(index).write(0) };
        }
    }

    for page in 0..page_count {
        let virtual_address = BACK_BUFFER_VIRTUAL + page * PAGE_SIZE;
        let pd_index = ((virtual_address >> 21) & 0x1FF) as usize;
        let pt_index = ((virtual_address >> 12) & 0x1FF) as usize;
        let table = (page as usize / PAGE_TABLE_ENTRIES) as u64;
        let pages = (BACK_BUFFER_PAGE_TABLE_BASE + table * PAGE_SIZE) as *mut u64;
        unsafe {
            PD_ADDRESS.add(pd_index).write(pages as u64 | 0x03);
            pages
                .add(pt_index)
                .write((physical + page * PAGE_SIZE) | 0x03);
        }
    }

    Some(BACK_BUFFER_VIRTUAL)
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
    let Some(base) = map_framebuffer(&info) else {
        return false;
    };
    let Some((back_physical, frame_size)) = read_back_buffer(&info) else {
        return false;
    };
    let Some(back_base) = map_back_buffer(back_physical, frame_size) else {
        return false;
    };
    unsafe {
        FRAMEBUFFER = Framebuffer {
            canvas: Canvas::new(info, base),
            back_buffer: Canvas::new(info, back_base),
        };
    }
    INITIALIZED.store(true, Ordering::Release);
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

pub fn release_graphics(pid: u32) {
    let _ = GRAPHICS_OWNER.compare_exchange(
        pid,
        0,
        Ordering::AcqRel,
        Ordering::Acquire,
    );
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
        };
        assert_eq!(canvas.rgb(240, 220, 80), 0x00F0_DC50);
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
        let frame_size = TARGET_WIDTH as u64 * TARGET_HEIGHT as u64 * 4;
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
}
