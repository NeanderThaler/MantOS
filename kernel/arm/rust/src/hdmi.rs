//! HDMI text console using the firmware framebuffer mailbox.

#[cfg(target_arch = "arm")]
mod hardware {
    use core::fmt;
    use core::ptr::{addr_of, addr_of_mut, read_volatile, write_volatile};

    use mantos_core::hdmi_config::{
        check_response, display_size, tag_response_ok, Framebuffer, Response,
    };
    use mantos_core::hdmi_text::{Change, Text, CELLS, COLUMNS, ROWS};

    use crate::board;
    use crate::interrupts::{interrupt_restore, interrupt_save};
    use crate::memory;
    use crate::memory_map::MemoryMap;
    use crate::sched;

    const GET_SIZE: u32 = 0x0004_0003;
    const SET_PHYSICAL: u32 = 0x0004_8003;
    const SET_VIRTUAL: u32 = 0x0004_8004;
    const SET_DEPTH: u32 = 0x0004_8005;
    const SET_ORDER: u32 = 0x0004_8006;
    const SET_OFFSET: u32 = 0x0004_8009;
    const GET_PITCH: u32 = 0x0004_0008;
    const ALLOCATE: u32 = 0x0004_0001;
    const RELEASE: u32 = 0x0004_8001;
    const LIMIT: u32 = 1_000_000;
    const GREY: u16 = 0xc618;
    const BLACK: u16 = 0;

    #[repr(align(16))]
    struct Buffer([u32; 35]);
    static mut BUFFER: Buffer = Buffer([0; 35]);
    static mut FRAMEBUFFER: Option<Framebuffer> = None;
    static mut TEXT: Text = Text::new();
    static mut SHOWN: [u8; CELLS] = [b' '; CELLS];
    static mut LAST_HEADER: u32 = 0;

    struct Reply([u32; 2]);

    unsafe fn request(tag: u32, values: [u32; 2], count: usize, bus: u32) -> Option<Reply> {
        let buffer = &mut *addr_of_mut!(BUFFER);
        for (index, word) in [
            (24 + count * 4) as u32,
            0,
            tag,
            (count * 4) as u32,
            0,
            values[0],
            values[1],
            0,
        ]
        .into_iter()
        .enumerate()
        {
            write_volatile(buffer.0.as_mut_ptr().add(index), word);
        }
        let (result, _) = board::property_buffer(tag, buffer.0.as_mut_ptr(), bus, LIMIT);
        if result.is_err() {
            return None;
        }
        let response = read_volatile(buffer.0.as_ptr().add(4));
        if !tag_response_ok(response, count * 4) {
            return None;
        }
        Some(Reply([
            read_volatile(buffer.0.as_ptr().add(5)),
            read_volatile(buffer.0.as_ptr().add(6)),
        ]))
    }

    unsafe fn release(address: u32, bus: u32) {
        let physical = address & 0x3fff_ffff;
        if physical != 0 && physical & 4095 == 0 && physical < 0x2000_0000 {
            let _ = request(RELEASE, [address, 0], 1, bus);
        }
    }

    unsafe fn configure(width: u32, height: u32, bus: u32) -> Option<Response> {
        let buffer = &mut *addr_of_mut!(BUFFER);
        for word in buffer.0.iter_mut() {
            *word = 0;
        }
        write_volatile(buffer.0.as_mut_ptr(), 140);
        write_volatile(buffer.0.as_mut_ptr().add(1), 0);
        let mut at = 2;
        for (tag, values) in [
            (SET_PHYSICAL, &[width, height][..]),
            (SET_VIRTUAL, &[width, height][..]),
            (SET_DEPTH, &[16][..]),
            (SET_ORDER, &[1][..]),
            (SET_OFFSET, &[0, 0][..]),
            (GET_PITCH, &[0][..]),
            (ALLOCATE, &[4096, 0][..]),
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
        if result.is_err() {
            return None;
        }
        for (index, length) in [(4, 8), (9, 8), (14, 4), (18, 4), (22, 8), (27, 4), (31, 8)] {
            let response = read_volatile(buffer.0.as_ptr().add(index));
            if !tag_response_ok(response, length) {
                return None;
            }
        }
        let response = Response {
            address: read_volatile(buffer.0.as_ptr().add(32)),
            size: read_volatile(buffer.0.as_ptr().add(33)),
            pitch: read_volatile(buffer.0.as_ptr().add(28)),
            width: read_volatile(buffer.0.as_ptr().add(5)),
            height: read_volatile(buffer.0.as_ptr().add(6)),
            depth: read_volatile(buffer.0.as_ptr().add(15)),
            order: read_volatile(buffer.0.as_ptr().add(19)),
            offset_x: read_volatile(buffer.0.as_ptr().add(23)),
            offset_y: read_volatile(buffer.0.as_ptr().add(24)),
        };
        if response.width != width
            || response.height != height
            || read_volatile(buffer.0.as_ptr().add(10)) != width
            || read_volatile(buffer.0.as_ptr().add(11)) != height
            || response.depth != 16
            || response.order != 1
            || response.offset_x != 0
            || response.offset_y != 0
        {
            release(response.address, bus);
            return None;
        }
        Some(response)
    }

    unsafe fn negotiate(bus: u32, ram: &[(u64, u64)]) -> Option<Framebuffer> {
        let display = request(GET_SIZE, [0, 0], 2, bus)?;
        let (width, height) = display_size(display.0[0], display.0[1])?;
        let response = configure(width, height, bus)?;
        let Some(framebuffer) = check_response(response, width, height, ram) else {
            release(response.address, bus);
            return None;
        };
        Some(framebuffer)
    }

    /// # Safety
    /// Call once before enabling the MMU, with interrupts disabled.
    #[export_name = "hdmi_initialize"]
    #[inline(never)]
    pub unsafe fn initialize(tree: usize) -> bool {
        let Some(bus) = board::mailbox_bus() else {
            return false;
        };
        let Some(map) = MemoryMap::read(board::device_tree(tree), tree as u64) else {
            return false;
        };
        let mut ranges = [(0, 0); 24];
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
        FRAMEBUFFER = Some(framebuffer);
        flush();
        true
    }

    pub fn mapping() -> Option<(usize, usize)> {
        unsafe {
            (*addr_of!(FRAMEBUFFER))
                .as_ref()
                .map(|framebuffer| (framebuffer.address, framebuffer.address + framebuffer.size))
        }
    }

    pub fn ready() -> bool {
        mapping().is_some()
    }

    pub fn write(bytes: &[u8]) {
        for chunk in bytes.chunks(32) {
            let status = interrupt_save();
            unsafe { (*addr_of_mut!(TEXT)).write(chunk) };
            interrupt_restore(status);
        }
    }

    unsafe fn take_locked() -> Option<u8> {
        (*addr_of_mut!(TEXT)).take()
    }

    unsafe fn cell(index: usize) -> u8 {
        (*addr_of!(TEXT)).cell(index)
    }

    unsafe fn draw_cell(index: usize) {
        let character = cell(index);
        let old = (*addr_of_mut!(SHOWN))[index];
        if old == character {
            return;
        }
        let Some(framebuffer) = (*addr_of!(FRAMEBUFFER)).as_ref() else {
            return;
        };
        let glyph = mantos_core::font::glyph(character as u32)
            .or_else(|| mantos_core::font::glyph('?' as u32))
            .unwrap();
        let old_glyph = mantos_core::font::glyph(old as u32).unwrap();
        let row = index / COLUMNS;
        let column = index % COLUMNS;
        let stride = framebuffer.pitch / 2;
        let base = framebuffer.address as *mut u16;
        for y in 0..16 {
            if row * 16 + y >= framebuffer.height {
                break;
            }
            for x in 0..8 {
                let new_bit = glyph[y] & (0x80 >> x) != 0;
                let old_bit = old_glyph[y] & (0x80 >> x) != 0;
                if new_bit != old_bit && column * 8 + x < framebuffer.width {
                    write_volatile(
                        base.add((row * 16 + y) * stride + column * 8 + x),
                        if new_bit { GREY } else { BLACK },
                    );
                }
            }
        }
        (*addr_of_mut!(SHOWN))[index] = character;
    }

    unsafe fn draw_row(row: usize) {
        for column in 0..COLUMNS {
            draw_cell(row * COLUMNS + column);
        }
    }

    unsafe fn clear() {
        let Some(framebuffer) = (*addr_of!(FRAMEBUFFER)).as_ref() else {
            return;
        };
        (&mut *addr_of_mut!(SHOWN)).fill(b' ');
        let stride = framebuffer.pitch / 2;
        core::ptr::write_bytes(
            framebuffer.address as *mut u16,
            0,
            framebuffer.height * stride,
        );
    }

    unsafe fn draw_all() {
        clear();
        for row in 0..ROWS {
            draw_row(row);
        }
    }

    unsafe fn scroll_pixels() {
        let Some(framebuffer) = (*addr_of!(FRAMEBUFFER)).as_ref() else {
            return;
        };
        (&mut *addr_of_mut!(SHOWN)).copy_within(COLUMNS * 2.., COLUMNS);
        (&mut *addr_of_mut!(SHOWN))[(ROWS - 1) * COLUMNS..].fill(b' ');
        let stride = framebuffer.pitch / 2;
        let base = framebuffer.address as *mut u16;
        for y in 0..(ROWS - 2) * 16 {
            if 32 + y >= framebuffer.height || 16 + y >= framebuffer.height {
                continue;
            }
            core::ptr::copy(
                base.add((32 + y) * stride),
                base.add((16 + y) * stride),
                (COLUMNS * 8).min(framebuffer.width),
            );
        }
    }

    /// Draws everything queued without waiting, locks, or scheduler calls.
    pub fn flush() {
        let status = interrupt_save();
        unsafe {
            while let Some(byte) = take_locked() {
                let _ = (*addr_of_mut!(TEXT)).feed(byte);
            }
            if ready() {
                draw_all();
                board::drain();
            }
        }
        interrupt_restore(status);
    }

    fn step() -> Option<Change> {
        let status = interrupt_save();
        let Some(byte) = (unsafe { take_locked() }) else {
            interrupt_restore(status);
            return None;
        };
        let change = unsafe { (*addr_of_mut!(TEXT)).feed(byte) };
        unsafe {
            match change {
                Change::None => {}
                Change::Cell(index) => draw_cell(index),
                Change::Row(row) => draw_row(row),
                Change::Scroll => {
                    scroll_pixels();
                    draw_row(ROWS - 1);
                }
                Change::Redraw => draw_all(),
            }
        }
        interrupt_restore(status);
        Some(change)
    }

    struct Header([u8; 128], usize);

    impl fmt::Write for Header {
        fn write_str(&mut self, text: &str) -> fmt::Result {
            let count = text.len().min(self.0.len() - self.1);
            self.0[self.1..self.1 + count].copy_from_slice(&text.as_bytes()[..count]);
            self.1 += count;
            Ok(())
        }
    }

    fn update_header() {
        let now = board::now();
        let memory = memory::total();
        let mut header = Header([0; 128], 0);
        use fmt::Write;
        let _ = write!(
            header,
            "MantOS {}  {} bytes  {} s",
            env!("CARGO_PKG_VERSION"),
            memory,
            now / 1_000_000
        );
        let status = interrupt_save();
        unsafe {
            let bytes = &header.0[..header.1];
            if (*addr_of_mut!(TEXT)).set_header(bytes) {
                draw_row(0);
                board::drain();
            }
        }
        interrupt_restore(status);
    }

    pub extern "C" fn thread() {
        loop {
            if !ready() {
                sched::wait_event(100);
                continue;
            }
            let mut changed = false;
            let mut expensive = 0;
            for _ in 0..512 {
                let Some(change) = step() else {
                    break;
                };
                changed = true;
                expensive += usize::from(matches!(change, Change::Scroll | Change::Redraw));
                if expensive == 4 {
                    break;
                }
            }
            if changed {
                board::drain();
            }
            let now = board::now();
            unsafe {
                if now.wrapping_sub(LAST_HEADER) >= 1_000_000 {
                    LAST_HEADER = now;
                    update_header();
                }
            }
            sched::wait_event(1);
        }
    }
}

#[cfg(target_arch = "arm")]
pub use hardware::*;
