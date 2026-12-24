/// A resumable position in the kernel text log.
#[repr(C, align(8))]
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct LogCursor {
    pub position: u64,
    pub lost: u32,
    pub reserved: u32,
}

impl LogCursor {
    pub const fn new() -> Self {
        Self { position: 0, lost: 0, reserved: 0 }
    }
}

pub const PROCESS_NAME_CAPACITY: usize = 16;
/// Exit status of a process that the kernel stopped after a CPU fault.
pub const EXIT_FAULT: i64 = 139;
/// Exit status of a process that was stopped with Ctrl+C.
pub const EXIT_INTERRUPT: i64 = 130;
pub const PROCESS_EMPTY: u64 = 0;
pub const PROCESS_READY: u64 = 1;
pub const PROCESS_RUNNING: u64 = 2;
pub const PROCESS_BLOCKED: u64 = 3;
pub const PROCESS_EXITED: u64 = 4;

/// Why a program ended: by itself, by a kill, by a fault, or by Ctrl+C.
pub const END_EXITED: u32 = 1;
pub const END_KILLED: u32 = 2;
pub const END_FAULT: u32 = 3;
pub const END_INTERRUPT: u32 = 4;

#[repr(C)]
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Ended {
    /// One of the `END_` values.
    pub reason: u32,
    pub status: i32,
}

#[repr(C, align(8))]
#[derive(Clone, Copy)]
pub struct ProcessInfo {
    pub id: u64,
    pub state: u64,
    pub memory_bytes: u64,
    pub cpu_ticks: u64,
}

impl ProcessInfo {
    pub const EMPTY: Self = Self {
        id: 0,
        state: PROCESS_EMPTY,
        memory_bytes: 0,
        cpu_ticks: 0,
    };
}

#[repr(C, align(8))]
#[derive(Clone, Copy)]
pub struct SystemInfo {
    pub process_count: u64,
    pub memory_used_bytes: u64,
    pub memory_total_bytes: u64,
    pub total_ticks: u64,
    pub idle_ticks: u64,
}

impl SystemInfo {
    pub const EMPTY: Self = Self {
        process_count: 0,
        memory_used_bytes: 0,
        memory_total_bytes: 0,
        total_ticks: 0,
        idle_ticks: 0,
    };
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct GraphicsInfo {
    pub width: u32,
    pub height: u32,
    pub pitch: u32,
    pub red_mask: u32,
    pub red_shift: u32,
    pub green_mask: u32,
    pub green_shift: u32,
    pub blue_mask: u32,
    pub blue_shift: u32,
}

impl GraphicsInfo {
    pub const EMPTY: Self = Self {
        width: 0,
        height: 0,
        pitch: 0,
        red_mask: 0,
        red_shift: 0,
        green_mask: 0,
        green_shift: 0,
        blue_mask: 0,
        blue_shift: 0,
    };

    pub fn rgb(&self, red: u8, green: u8, blue: u8) -> u32 {
        ((u32::from(red) << self.red_shift) & self.red_mask)
            | ((u32::from(green) << self.green_shift) & self.green_mask)
            | ((u32::from(blue) << self.blue_shift) & self.blue_mask)
    }
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct DrawCommand {
    pub kind: u32,
    pub x: i32,
    pub y: i32,
    pub width: i32,
    pub height: i32,
    pub color: u32,
}

impl DrawCommand {
    pub const RECT: u32 = 0;
    pub const PIXEL: u32 = 1;
    /// One 8x16 character; `width` holds its Latin-1 code.
    pub const GLYPH: u32 = 2;
    /// Limits the following commands of the same batch to a rectangle.
    pub const CLIP: u32 = 3;
    /// A rectangle with smooth corners: the radius in bits 8..15, bit 16 to round
    /// only the upper corners.
    pub const ROUNDED: u32 = 4;
    /// A soft shadow around a rectangle: the blur in bits 8..15, the strength in
    /// bits 16..23.
    pub const SHADOW: u32 = 5;

    pub const fn rounded(
        x: i32,
        y: i32,
        width: i32,
        height: i32,
        radius: u8,
        top_only: bool,
        color: u32,
    ) -> Self {
        Self {
            kind: Self::ROUNDED | (radius as u32) << 8 | (top_only as u32) << 16,
            x,
            y,
            width,
            height,
            color,
        }
    }

    pub const fn shadow(
        x: i32,
        y: i32,
        width: i32,
        height: i32,
        blur: u8,
        strength: u8,
        color: u32,
    ) -> Self {
        Self {
            kind: Self::SHADOW | (blur as u32) << 8 | (strength as u32) << 16,
            x,
            y,
            width,
            height,
            color,
        }
    }

    pub const fn rect(x: i32, y: i32, width: i32, height: i32, color: u32) -> Self {
        Self {
            kind: Self::RECT,
            x,
            y,
            width,
            height,
            color,
        }
    }

    pub const fn pixel(x: i32, y: i32, color: u32) -> Self {
        Self {
            kind: Self::PIXEL,
            x,
            y,
            width: 0,
            height: 0,
            color,
        }
    }

    pub const fn glyph(x: i32, y: i32, character: u8, color: u32) -> Self {
        Self {
            kind: Self::GLYPH,
            x,
            y,
            width: character as i32,
            height: 0,
            color,
        }
    }

    pub const fn clip(x: i32, y: i32, width: i32, height: i32) -> Self {
        Self {
            kind: Self::CLIP,
            x,
            y,
            width,
            height,
            color: 0,
        }
    }
}

/// Where to draw an image of palette numbers, one byte per pixel.
#[repr(C)]
#[derive(Clone, Copy)]
pub struct Image {
    pub x: i32,
    pub y: i32,
    pub width: i32,
    pub height: i32,
    /// The distance between two rows in bytes.
    pub stride: u32,
}

/// There is no working network adapter.
pub const LINK_MISSING: u32 = 0;
/// The network cable is not connected.
pub const LINK_DOWN: u32 = 1;
pub const LINK_UP: u32 = 2;

#[repr(C, align(8))]
#[derive(Clone, Copy)]
pub struct NetworkInfo {
    pub ip: u32,
    pub netmask: u32,
    pub gateway: u32,
    pub link: u32,
    /// Frames since the start.
    pub received: u64,
    pub sent: u64,
}

impl NetworkInfo {
    pub const EMPTY: Self = Self {
        ip: 0,
        netmask: 0,
        gateway: 0,
        link: LINK_MISSING,
        received: 0,
        sent: 0,
    };
}

/// Text such as `192.168.1.5`.
pub struct AddressText {
    bytes: [u8; 15],
    length: usize,
}

impl AddressText {
    pub fn new(ip: u32) -> Self {
        let mut text = Self {
            bytes: [0; 15],
            length: 0,
        };
        for (index, part) in ip.to_be_bytes().into_iter().enumerate() {
            if index != 0 {
                text.push(b'.');
            }
            for divisor in [100, 10, 1] {
                if part >= divisor || divisor == 1 {
                    text.push(b'0' + part / divisor % 10);
                }
            }
        }
        text
    }

    fn push(&mut self, byte: u8) {
        self.bytes[self.length] = byte;
        self.length += 1;
    }

    pub fn as_bytes(&self) -> &[u8] {
        &self.bytes[..self.length]
    }
}

/// A part of a file.
#[repr(C, align(8))]
#[derive(Clone, Copy)]
pub struct FileRange {
    pub offset: u64,
    pub length: u64,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct MouseEvent {
    pub dx: i16,
    pub dy: i16,
    pub left: u8,
    pub right: u8,
    pub middle: u8,
    pub overflow: u8,
    /// Wheel steps; positive is away from the user.
    pub wheel: i16,
}

impl MouseEvent {
    pub const EMPTY: Self = Self {
        dx: 0,
        dy: 0,
        left: 0,
        right: 0,
        middle: 0,
        overflow: 0,
        wheel: 0,
    };
}

const _: () = {
    assert!(core::mem::size_of::<NetworkInfo>() == 32);
    assert!(core::mem::offset_of!(NetworkInfo, received) == 16);
    assert!(core::mem::size_of::<ProcessInfo>() == 32);
    assert!(core::mem::align_of::<ProcessInfo>() == 8);
    assert!(core::mem::offset_of!(ProcessInfo, id) == 0);
    assert!(core::mem::offset_of!(ProcessInfo, state) == 8);
    assert!(core::mem::offset_of!(ProcessInfo, memory_bytes) == 16);
    assert!(core::mem::offset_of!(ProcessInfo, cpu_ticks) == 24);
    assert!(core::mem::size_of::<SystemInfo>() == 40);
    assert!(core::mem::align_of::<SystemInfo>() == 8);
    assert!(core::mem::offset_of!(SystemInfo, process_count) == 0);
    assert!(core::mem::offset_of!(SystemInfo, memory_used_bytes) == 8);
    assert!(core::mem::offset_of!(SystemInfo, memory_total_bytes) == 16);
    assert!(core::mem::offset_of!(SystemInfo, total_ticks) == 24);
    assert!(core::mem::offset_of!(SystemInfo, idle_ticks) == 32);
    assert!(core::mem::size_of::<GraphicsInfo>() == 36);
    assert!(core::mem::align_of::<GraphicsInfo>() == 4);
    assert!(core::mem::offset_of!(GraphicsInfo, width) == 0);
    assert!(core::mem::offset_of!(GraphicsInfo, height) == 4);
    assert!(core::mem::offset_of!(GraphicsInfo, pitch) == 8);
    assert!(core::mem::offset_of!(GraphicsInfo, red_mask) == 12);
    assert!(core::mem::offset_of!(GraphicsInfo, red_shift) == 16);
    assert!(core::mem::offset_of!(GraphicsInfo, green_mask) == 20);
    assert!(core::mem::offset_of!(GraphicsInfo, green_shift) == 24);
    assert!(core::mem::offset_of!(GraphicsInfo, blue_mask) == 28);
    assert!(core::mem::offset_of!(GraphicsInfo, blue_shift) == 32);
    assert!(core::mem::size_of::<DrawCommand>() == 24);
    assert!(core::mem::align_of::<DrawCommand>() == 4);
    assert!(core::mem::offset_of!(DrawCommand, kind) == 0);
    assert!(core::mem::offset_of!(DrawCommand, x) == 4);
    assert!(core::mem::offset_of!(DrawCommand, y) == 8);
    assert!(core::mem::offset_of!(DrawCommand, width) == 12);
    assert!(core::mem::offset_of!(DrawCommand, height) == 16);
    assert!(core::mem::offset_of!(DrawCommand, color) == 20);
    assert!(core::mem::size_of::<Image>() == 20);
    assert!(core::mem::align_of::<Image>() == 4);
    assert!(core::mem::offset_of!(Image, x) == 0);
    assert!(core::mem::offset_of!(Image, y) == 4);
    assert!(core::mem::offset_of!(Image, width) == 8);
    assert!(core::mem::offset_of!(Image, height) == 12);
    assert!(core::mem::offset_of!(Image, stride) == 16);
    assert!(core::mem::size_of::<FileRange>() == 16);
    assert!(core::mem::align_of::<FileRange>() == 8);
    assert!(core::mem::offset_of!(FileRange, offset) == 0);
    assert!(core::mem::offset_of!(FileRange, length) == 8);
    assert!(core::mem::size_of::<MouseEvent>() == 10);
    assert!(core::mem::align_of::<MouseEvent>() == 2);
    assert!(core::mem::offset_of!(MouseEvent, dx) == 0);
    assert!(core::mem::offset_of!(MouseEvent, dy) == 2);
    assert!(core::mem::offset_of!(MouseEvent, left) == 4);
    assert!(core::mem::offset_of!(MouseEvent, right) == 5);
    assert!(core::mem::offset_of!(MouseEvent, middle) == 6);
    assert!(core::mem::offset_of!(MouseEvent, overflow) == 7);
    assert!(core::mem::offset_of!(MouseEvent, wheel) == 8);
};

#[cfg(test)]
mod tests {
    use super::*;
    use core::mem::{align_of, offset_of, size_of};

    #[test]
    fn fixed_width_process_fields_have_no_word_sized_layout_dependency() {
        let mut offset = 0;
        for field in [
            offset_of!(ProcessInfo, id),
            offset_of!(ProcessInfo, state),
            offset_of!(ProcessInfo, memory_bytes),
            offset_of!(ProcessInfo, cpu_ticks),
        ] {
            assert_eq!(field, offset);
            offset += size_of::<u64>();
        }
        assert_eq!(size_of::<ProcessInfo>(), offset);
        assert_eq!(align_of::<ProcessInfo>(), 8);
        assert_eq!(align_of::<SystemInfo>(), 8);

        offset = 0;
        for field in [
            offset_of!(SystemInfo, process_count),
            offset_of!(SystemInfo, memory_used_bytes),
            offset_of!(SystemInfo, memory_total_bytes),
            offset_of!(SystemInfo, total_ticks),
            offset_of!(SystemInfo, idle_ticks),
        ] {
            assert_eq!(field, offset);
            offset += size_of::<u64>();
        }
        assert_eq!(size_of::<SystemInfo>(), offset);
    }

    #[test]
    fn fixed_width_graphics_fields_retain_c_layout_relationships() {
        let mut offset = 0;
        for field in [
            offset_of!(GraphicsInfo, width),
            offset_of!(GraphicsInfo, height),
            offset_of!(GraphicsInfo, pitch),
            offset_of!(GraphicsInfo, red_mask),
            offset_of!(GraphicsInfo, red_shift),
            offset_of!(GraphicsInfo, green_mask),
            offset_of!(GraphicsInfo, green_shift),
            offset_of!(GraphicsInfo, blue_mask),
            offset_of!(GraphicsInfo, blue_shift),
        ] {
            assert_eq!(field, offset);
            offset += size_of::<u32>();
        }
        assert_eq!(size_of::<GraphicsInfo>(), offset);
        assert_eq!(align_of::<GraphicsInfo>(), align_of::<u32>());

        offset = 0;
        for field in [
            offset_of!(DrawCommand, kind),
            offset_of!(DrawCommand, x),
            offset_of!(DrawCommand, y),
            offset_of!(DrawCommand, width),
            offset_of!(DrawCommand, height),
            offset_of!(DrawCommand, color),
        ] {
            assert_eq!(field, offset);
            offset += size_of::<u32>();
        }
        assert_eq!(size_of::<DrawCommand>(), offset);
        assert_eq!(align_of::<DrawCommand>(), align_of::<u32>());

        assert_eq!(offset_of!(MouseEvent, dx), 0);
        assert_eq!(offset_of!(MouseEvent, dy), size_of::<i16>());
        assert_eq!(offset_of!(MouseEvent, left), 2 * size_of::<i16>());
        assert_eq!(
            offset_of!(MouseEvent, right),
            2 * size_of::<i16>() + size_of::<u8>()
        );
        assert_eq!(
            offset_of!(MouseEvent, middle),
            2 * size_of::<i16>() + 2 * size_of::<u8>()
        );
        assert_eq!(
            offset_of!(MouseEvent, overflow),
            2 * size_of::<i16>() + 3 * size_of::<u8>()
        );
        assert_eq!(
            offset_of!(MouseEvent, wheel),
            2 * size_of::<i16>() + 4 * size_of::<u8>()
        );
        assert_eq!(
            size_of::<MouseEvent>(),
            3 * size_of::<i16>() + 4 * size_of::<u8>()
        );
        assert_eq!(align_of::<MouseEvent>(), align_of::<i16>());
    }

    #[test]
    fn draw_commands_preserve_signed_coordinates_and_dimensions() {
        let rect = DrawCommand::rect(-10, 20, 300, 40, 0x00112233);
        assert_eq!(rect.kind, DrawCommand::RECT);
        assert_eq!(
            (rect.x, rect.y, rect.width, rect.height),
            (-10, 20, 300, 40)
        );
        assert_eq!(rect.color, 0x00112233);

        let pixel = DrawCommand::pixel(7, 9, 0x00445566);
        assert_eq!(pixel.kind, DrawCommand::PIXEL);
        assert_eq!((pixel.x, pixel.y), (7, 9));
        assert_eq!((pixel.width, pixel.height), (0, 0));
    }

    #[test]
    fn converts_colors_with_reported_masks() {
        let info = GraphicsInfo {
            red_mask: 0x00ff0000,
            red_shift: 16,
            green_mask: 0x0000ff00,
            green_shift: 8,
            blue_mask: 0x000000ff,
            blue_shift: 0,
            ..GraphicsInfo::EMPTY
        };
        assert_eq!(info.rgb(0x12, 0x34, 0x56), 0x00123456);
    }
}
