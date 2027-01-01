//! HDMI text console and, when explicitly configured, the desktop framebuffer.
//!
//! The default remains a 16-bit text console. `MANTOS_HDMI_DESKTOP=1` selects a
//! native-resolution 32-bit canvas for the desktop process; the ST7789 remains
//! the screen of every other process.

#[cfg(all(target_arch = "arm", feature = "hdmi"))]
mod hardware {
    use core::fmt::Write;
    use core::ptr::{addr_of, addr_of_mut, read_volatile, write_volatile};

    use mantos_core::hdmi_config::{
        check_response, display_size, native_size, tag_response_ok, Framebuffer, Response,
    };
    use mantos_core::hdmi_text::{rows_for_height, Message, Text, CELLS, COLUMNS};
    use mantos_core::text_log::{LogCursor, TICK_HZ};

    use mantos_core::graphics::{self, Canvas, GraphicsInfo, CURSOR_SIZE};
    use mantos_core::hid::MouseEvent;
    use mantos_core::screen::{Claim, Owners, Screen};

    use crate::board;
    use crate::interrupts::{interrupt_restore, interrupt_save};
    use crate::memory;
    use crate::memory_map::{self, MemoryMap};
    use crate::sched;
    use crate::usb::Error;

    const GET_SIZE: u32 = 0x0004_0003;
    const SET_PHYSICAL: u32 = 0x0004_8003;
    const SET_VIRTUAL: u32 = 0x0004_8004;
    const SET_DEPTH: u32 = 0x0004_8005;
    const SET_OFFSET: u32 = 0x0004_8009;
    const GET_PITCH: u32 = 0x0004_0008;
    const SET_PIXEL_ORDER: u32 = 0x0004_8006;
    const ALLOCATE: u32 = 0x0004_0001;
    const RELEASE: u32 = 0x0004_8001;
    const LIMIT: u32 = 1_000_000;
    const RESPONSE_ADDRESS: usize = 28;
    const RESPONSE_SIZE: usize = 29;
    const RESPONSE_PITCH: usize = 33;
    const PIXEL_ORDER_RESPONSE: usize = 19;
    const RESPONSE_OFFSET_X: usize = 23;
    const RESPONSE_OFFSET_Y: usize = 24;
    const ALLOCATE_STATUS: usize = 27;
    const GREY: u16 = 0xc618;
    const BLACK: u16 = 0;
    /// Graphics is opt-in so an existing HDMI system image keeps its text mode.
    const GRAPHICS: bool = match option_env!("MANTOS_HDMI_DESKTOP") {
        Some(value) => value.len() == 1 && value.as_bytes()[0] == b'1',
        None => false,
    };
    const DEPTH: u32 = if GRAPHICS { 32 } else { 16 };

    #[repr(align(16))]
    struct Buffer([u32; 35]);
    static mut BUFFER: Buffer = Buffer([0; 35]);
    static mut FRAMEBUFFER: Option<Framebuffer> = None;
    static mut CANVAS: Canvas = Canvas::EMPTY;
    static OWNER: Owners<1> = Owners::new();
    static mut READY: bool = false;
    static mut POINTER: Option<(i32, i32, u32)> = None;
    static mut SAVED_POINTER: Option<SavedPointer> = None;
    static mut PICTURES: u32 = 0;
    static mut TEXT: Text = Text::new(0);
    static mut SHOWN: [u8; CELLS] = [0; CELLS];
    static mut CURSOR: LogCursor = LogCursor::new();
    static mut LAST_HEADER: Option<u64> = None;

    #[derive(Clone, Copy)]
    struct SavedPointer {
        x: i32,
        y: i32,
        pixels: [u32; CURSOR_SIZE * CURSOR_SIZE],
    }

    unsafe fn request(tag: u32, values: [u32; 2], count: usize, bus: u32) -> Option<[u32; 2]> {
        let (result, mailbox) = board::property(tag, values, bus, LIMIT);
        let values = result.ok();
        values.filter(|_| tag_response_ok(mailbox.tag, count * 4))
    }

    unsafe fn response(buffer: &Buffer) -> Response {
        Response {
            address: read_volatile(buffer.0.as_ptr().add(RESPONSE_ADDRESS)),
            size: read_volatile(buffer.0.as_ptr().add(RESPONSE_SIZE)),
            pitch: read_volatile(buffer.0.as_ptr().add(RESPONSE_PITCH)),
            width: read_volatile(buffer.0.as_ptr().add(5)),
            height: read_volatile(buffer.0.as_ptr().add(6)),
            depth: read_volatile(buffer.0.as_ptr().add(15)),
            offset_x: read_volatile(buffer.0.as_ptr().add(RESPONSE_OFFSET_X)),
            offset_y: read_volatile(buffer.0.as_ptr().add(RESPONSE_OFFSET_Y)),
        }
    }

    unsafe fn release_allocated(buffer: &Buffer, bus: u32) {
        let address = read_volatile(buffer.0.as_ptr().add(RESPONSE_ADDRESS));
        let size = read_volatile(buffer.0.as_ptr().add(RESPONSE_SIZE));
        let physical = address & 0x3fff_ffff;
        if tag_response_ok(read_volatile(buffer.0.as_ptr().add(ALLOCATE_STATUS)), 8)
            && size != 0
            && physical != 0
            && physical & 4095 == 0
            && physical < 0x2000_0000
        {
            let _ = request(RELEASE, [address, 0], 1, bus);
        }
    }

    fn log(arguments: core::fmt::Arguments) {
        let mut message = Message::new();
        let _ = message.write_fmt(arguments);
        crate::console::write(message.as_bytes());
    }

    fn refused(response: Response) {
        log(format_args!(
            "hdmi: refused address={:#x} size={} pitch={} depth={}\n",
            response.address, response.size, response.pitch, response.depth
        ));
    }

    unsafe fn configure(width: u32, height: u32, bus: u32) -> Option<Response> {
        let buffer = &mut *addr_of_mut!(BUFFER);
        buffer.0.fill(0);
        // The header, seven tags, their values, and the terminator use 35 words.
        write_volatile(buffer.0.as_mut_ptr(), 140);
        write_volatile(buffer.0.as_mut_ptr().add(1), 0);
        let mut at = 2;
        for (tag, values) in [
            (SET_PHYSICAL, &[width, height][..]),
            (SET_VIRTUAL, &[width, height][..]),
            (SET_DEPTH, &[DEPTH][..]),
            (SET_PIXEL_ORDER, &[if GRAPHICS { 1 } else { 0 }][..]),
            (SET_OFFSET, &[0, 0][..]),
            (ALLOCATE, &[4096, 0][..]),
            (GET_PITCH, &[0][..]),
        ] {
            write_volatile(buffer.0.as_mut_ptr().add(at), tag);
            write_volatile(buffer.0.as_mut_ptr().add(at + 1), (values.len() * 4) as u32);
            write_volatile(buffer.0.as_mut_ptr().add(at + 2), 0);
            for (offset, value) in values.iter().enumerate() {
                write_volatile(buffer.0.as_mut_ptr().add(at + 3 + offset), *value);
            }
            at += 3 + values.len();
        }
        write_volatile(buffer.0.as_mut_ptr().add(at), 0);
        let (result, _) = board::property_buffer(SET_PHYSICAL, buffer.0.as_mut_ptr(), bus, LIMIT);
        if result == Err(Error::Timeout) {
            crate::console::write(b"hdmi: the firmware gave no picture memory in time\n");
            return None;
        }
        let response = response(buffer);
        let tags_ok = [(4, 8), (9, 8), (14, 4), (18, 4), (22, 8), (27, 8), (32, 4)]
            .into_iter()
            .all(|(index, length)| {
                tag_response_ok(read_volatile(buffer.0.as_ptr().add(index)), length)
            });
        if result.is_err()
            || !tags_ok
            || response.depth != DEPTH
            || (GRAPHICS && read_volatile(buffer.0.as_ptr().add(PIXEL_ORDER_RESPONSE)) != 1)
            || response.width != width
            || response.height != height
            || read_volatile(buffer.0.as_ptr().add(10)) != width
            || read_volatile(buffer.0.as_ptr().add(11)) != height
            || response.offset_x != 0
            || response.offset_y != 0
        {
            release_allocated(buffer, bus);
            refused(response);
            return None;
        }
        Some(response)
    }

    unsafe fn negotiate(bus: u32, ram: &[(u64, u64)]) -> Option<Framebuffer> {
        let Some(display) = request(GET_SIZE, [0, 0], 2, bus) else {
            crate::console::write(b"hdmi: the firmware did not tell the size of the monitor\n");
            return None;
        };
        let size = if GRAPHICS {
            native_size(display[0], display[1])
        } else {
            display_size(display[0], display[1])
        };
        let Some((width, height)) = size else {
            crate::console::write(b"hdmi: no supported monitor size\n");
            return None;
        };
        let response = configure(width, height, bus)?;
        let Some(framebuffer) = check_response(response, ram) else {
            release_allocated(&*addr_of_mut!(BUFFER), bus);
            refused(response);
            return None;
        };
        log(format_args!(
            "hdmi: {}x{} pitch={}\n",
            framebuffer.width, framebuffer.height, framebuffer.pitch
        ));
        Some(framebuffer)
    }

    /// # Safety
    /// Call once before enabling the MMU, with interrupts disabled.
    #[export_name = "hdmi_initialize"]
    #[inline(never)]
    pub unsafe fn initialize(tree: usize) -> bool {
        let Some(bus) = board::mailbox_bus() else {
            crate::console::write(b"hdmi: the firmware does not answer\n");
            return false;
        };
        let Some(map) = MemoryMap::read(board::device_tree(tree), tree as u64) else {
            crate::console::write(b"hdmi: no memory map\n");
            return false;
        };
        let mut ranges = [(0, 0); memory_map::MAX_REGIONS];
        let mut count = 0;
        for region in map.regions() {
            if region.kind == 1 {
                ranges[count] = (region.base, region.length);
                count += 1;
            }
        }
        let Some(framebuffer) = negotiate(bus, &ranges[..count]) else {
            return false;
        };
        // The text does not cover the whole picture, and the memory may hold anything.
        core::ptr::write_bytes(framebuffer.address as *mut u8, 0, framebuffer.size);
        TEXT = Text::new(rows_for_height(framebuffer.height));
        CURSOR = LogCursor::new();
        LAST_HEADER = None;
        if GRAPHICS {
            if framebuffer.depth != 32 {
                release_allocated(&*addr_of_mut!(BUFFER), bus);
                return false;
            }
            CANVAS = Canvas::new(
                GraphicsInfo {
                    pitch: framebuffer.pitch as u32,
                    ..GraphicsInfo::rgb(framebuffer.width as u32, framebuffer.height as u32)
                },
                framebuffer.address,
            );
            READY = true;
        }
        FRAMEBUFFER = Some(framebuffer);
        true
    }

    pub fn graphics_ready() -> bool {
        GRAPHICS && unsafe { addr_of!(READY).read_volatile() }
    }

    pub fn mapping() -> Option<(usize, usize)> {
        unsafe {
            (*addr_of!(FRAMEBUFFER))
                .as_ref()
                .map(|framebuffer| (framebuffer.address, framebuffer.address + framebuffer.size))
        }
    }

    fn is_desktop(process: u32) -> bool {
        graphics_ready() && crate::process::is_named(process, b"desktop")
    }

    pub fn desktop_active() -> bool {
        graphics_ready() && OWNER.owner(0) != 0
    }

    pub fn input_allowed(process: u32) -> bool {
        if desktop_active() {
            is_desktop(process) && OWNER.input_open(0, process)
        } else {
            crate::screen::st7789_input_allowed(process)
        }
    }

    pub fn acquire(process: u32) -> Option<&'static Canvas> {
        if !graphics_ready() || !is_desktop(process) {
            return None;
        }
        unsafe {
            if OWNER.claim(0, process) == Claim::New {
                let canvas = &*addr_of!(CANVAS);
                restore_pointer(canvas);
                canvas.mark_dirty(canvas.bounds());
            }
        }
        canvas_of(process)
    }

    pub fn canvas_of(process: u32) -> Option<&'static Canvas> {
        (graphics_ready() && is_desktop(process) && OWNER.owns(0, process))
            .then(|| unsafe { &*addr_of!(CANVAS) })
    }

    pub fn release(process: u32) {
        if OWNER.owner(0) == process || is_desktop(process) {
            OWNER.release(process);
            unsafe {
                restore_pointer(&*addr_of!(CANVAS));
                POINTER = None;
                SAVED_POINTER = None;
            }
        }
    }

    pub fn pictures() -> u32 {
        unsafe { addr_of!(PICTURES).read_volatile() }
    }

    fn pointer_region(canvas: &Canvas, x: i32, y: i32) -> mantos_core::graphics::DirtyRegion {
        canvas.region(x, y, CURSOR_SIZE as i32, CURSOR_SIZE as i32)
    }

    /// Restores pixels hidden by the pointer before the desktop draws over them.
    pub fn before_draw(process: u32) {
        if let Some(canvas) = canvas_of(process) {
            unsafe { restore_pointer(canvas) };
        }
    }

    unsafe fn restore_pointer(canvas: &Canvas) {
        let Some(saved) = addr_of_mut!(SAVED_POINTER).read() else { return };
        for (index, color) in saved.pixels.iter().enumerate() {
            let x = saved.x + (index % CURSOR_SIZE) as i32;
            let y = saved.y + (index / CURSOR_SIZE) as i32;
            if x >= 0 && y >= 0 {
                canvas.write_pixel(x as u32, y as u32, *color);
            }
        }
        canvas.mark_dirty(pointer_region(canvas, saved.x, saved.y));
        SAVED_POINTER = None;
    }

    unsafe fn save_and_draw_pointer(canvas: &Canvas, x: i32, y: i32, color: u32) {
        restore_pointer(canvas);
        let region = pointer_region(canvas, x, y);
        if region.is_empty() {
            POINTER = None;
            return;
        }
        let mut saved = SavedPointer {
            x,
            y,
            pixels: [0; CURSOR_SIZE * CURSOR_SIZE],
        };
        for (index, pixel) in saved.pixels.iter_mut().enumerate() {
            let px = x + (index % CURSOR_SIZE) as i32;
            let py = y + (index / CURSOR_SIZE) as i32;
            *pixel = if px >= 0 && py >= 0 {
                canvas.pixel(px as u32, py as u32).unwrap_or(0)
            } else {
                0
            };
        }
        graphics::cursor_pixels(color, |column, row, color| {
            let px = x + column as i32;
            let py = y + row as i32;
            if px >= 0 && py >= 0 {
                canvas.write_pixel(px as u32, py as u32, color);
            }
        });
        canvas.mark_dirty(region);
        SAVED_POINTER = Some(saved);
        POINTER = Some((x, y, color));
    }

    pub fn present(canvas: &'static Canvas) -> bool {
        if !core::ptr::eq(canvas, unsafe { &*addr_of!(CANVAS) }) || !graphics_ready() {
            return false;
        }
        unsafe {
            let pointer = POINTER;
            restore_pointer(canvas);
            if let Some((x, y, color)) = pointer {
                save_and_draw_pointer(canvas, x, y, color);
            }
            board::drain();
            canvas.clear_dirty();
            PICTURES = PICTURES.wrapping_add(1);
        }
        true
    }

    pub fn move_cursor(process: u32, x: i32, y: i32, color: u32) -> bool {
        let Some(canvas) = canvas_of(process) else { return false };
        unsafe { save_and_draw_pointer(canvas, x, y, color) };
        present(canvas)
    }

    pub struct Display;

    impl Screen for Display {
        fn acquire(process: u32) -> Option<&'static Canvas> { acquire(process) }
        fn canvas_of(process: u32) -> Option<&'static Canvas> { canvas_of(process) }
        fn present(canvas: &'static Canvas) -> bool { present(canvas) }
        fn read_mouse() -> Option<MouseEvent> { crate::input::read_mouse() }
        fn move_cursor(process: u32, x: i32, y: i32, color: u32) -> bool {
            move_cursor(process, x, y, color)
        }
    }

    /// Takes the new text of the log. Returns `false` if there is none.
    fn read_log() -> bool {
        let mut output = [0; 512];
        let mut changed = false;
        loop {
            let status = interrupt_save();
            let (length, lost) = unsafe {
                let cursor = &mut *addr_of_mut!(CURSOR);
                let length = mantos_core::text_log::read(cursor, &mut output);
                (length, cursor.lost)
            };
            interrupt_restore(status);
            if lost != 0 {
                for &byte in b"\n[oldest text lost]\n" {
                    unsafe { (*addr_of_mut!(TEXT)).feed(byte) };
                }
            }
            if length == 0 {
                return changed || lost != 0;
            }
            changed = true;
            for &byte in &output[..length] {
                unsafe { (*addr_of_mut!(TEXT)).feed(byte) };
            }
        }
    }

    unsafe fn draw() {
        let Some(framebuffer) = (*addr_of!(FRAMEBUFFER)).as_ref() else {
            return;
        };
        let stride = framebuffer.pitch / 2;
        let base = framebuffer.address as *mut u16;
        let rows = (*addr_of!(TEXT)).rows();
        for index in 0..rows * COLUMNS {
            let character = (*addr_of!(TEXT)).cell(index);
            if (*addr_of!(SHOWN))[index] == character {
                continue;
            }
            let glyph = mantos_core::font::glyph(character as u32).unwrap();
            let row = index / COLUMNS;
            let column = index % COLUMNS;
            for y in 0..16 {
                for x in 0..8 {
                    let bit = glyph[y] & (0x80 >> x) != 0;
                    let value = if bit { GREY } else { BLACK };
                    write_volatile(base.add((row * 16 + y) * stride + column * 8 + x), value);
                }
            }
            (*addr_of_mut!(SHOWN))[index] = character;
        }
        board::drain();
    }

    fn update_header(now: u64) -> bool {
        let due = unsafe { LAST_HEADER }.map_or(true, |last| now.wrapping_sub(last) >= TICK_HZ);
        if !due {
            return false;
        }
        unsafe { LAST_HEADER = Some(now) };
        let memory = memory::total() / (1024 * 1024);
        let mut header = Message::new();
        let _ = write!(
            header,
            "MantOS {}  {} MB  {} s",
            env!("CARGO_PKG_VERSION"),
            memory,
            now / TICK_HZ
        );
        unsafe { (*addr_of_mut!(TEXT)).set_header(header.as_bytes()) };
        true
    }

    fn update() {
        let text = read_log();
        if update_header(sched::cpu_stats().0) || text {
            unsafe { draw() };
        }
    }

    /// Draws the rest of the log for a failure. Interrupts stay as they are, so
    /// that no other thread runs then.
    pub fn flush() {
        if mapping().is_some() && !GRAPHICS {
            update();
        }
    }

    pub extern "C" fn thread() {
        loop {
            if mapping().is_none() || GRAPHICS {
                sched::wait_event_kind(100, 0);
                continue;
            }
            update();
            // Not at every event: comparing the whole text takes a while.
            sched::wait_event_kind(5, 0);
        }
    }
}

#[cfg(target_arch = "arm")]
pub use hardware::*;
