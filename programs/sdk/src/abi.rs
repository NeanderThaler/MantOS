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
}

impl MouseEvent {
    pub const EMPTY: Self = Self {
        dx: 0,
        dy: 0,
        left: 0,
        right: 0,
        middle: 0,
        overflow: 0,
    };
}

#[cfg(test)]
mod tests {
    use super::*;
    use core::mem::{offset_of, size_of};

    #[test]
    fn graphics_abi_matches_kernel_layout() {
        assert_eq!(size_of::<GraphicsInfo>(), 36);
        assert_eq!(offset_of!(GraphicsInfo, red_mask), 12);
        assert_eq!(offset_of!(GraphicsInfo, blue_shift), 32);
        assert_eq!(size_of::<DrawCommand>(), 24);
        assert_eq!(offset_of!(DrawCommand, color), 20);
        assert_eq!(size_of::<MouseEvent>(), 8);
        assert_eq!(offset_of!(MouseEvent, left), 4);
        assert_eq!(offset_of!(MouseEvent, overflow), 7);
    }

    #[test]
    fn draw_commands_preserve_signed_coordinates_and_dimensions() {
        let rect = DrawCommand::rect(-10, 20, 300, 40, 0x00112233);
        assert_eq!(rect.kind, DrawCommand::RECT);
        assert_eq!((rect.x, rect.y, rect.width, rect.height), (-10, 20, 300, 40));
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
