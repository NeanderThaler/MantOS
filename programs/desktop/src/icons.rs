//! Smooth icons for screens with two pixels per program pixel, stored as
//! coverage by tools/misc/make_desktop_assets.py.

use crate::canvas::{Canvas, Color, Surface, INK};

static ICONS: &[u8] = include_bytes!("../assets/icons.dat");
pub const SCALE: u32 = 2;

/// A shape in the file, with its size in program pixels.
#[derive(Clone, Copy)]
pub struct Icon {
    start: usize,
    width: i32,
    height: i32,
}

const fn icon(start: usize, width: i32, height: i32) -> Icon {
    Icon { start, width, height }
}

pub const TERMINAL_16: Icon = icon(0, 16, 16);
pub const TERMINAL_24: Icon = icon(1024, 24, 24);
pub const CALCULATOR_16: Icon = icon(3328, 16, 16);
pub const CALCULATOR_24: Icon = icon(4352, 24, 24);
pub const NOTEPAD_16: Icon = icon(6656, 16, 16);
pub const NOTEPAD_24: Icon = icon(7680, 24, 24);
pub const WIFI_16: Icon = icon(9984, 16, 16);
pub const WIFI_24: Icon = icon(11008, 24, 24);
pub const CROSS: Icon = icon(13312, 12, 12);
pub const MARK: Icon = icon(13888, 38, 38);
const BATTERY_CASE: Icon = icon(19664, 35, 18);
const BOLT: Icon = icon(22184, 35, 18);
const BOLT_RIM: Icon = icon(24704, 35, 18);
pub const EXPLORER_16: Icon = icon(27224, 16, 16);
pub const EXPLORER_24: Icon = icon(28248, 24, 24);
pub const TASK_MANAGER_16: Icon = icon(30552, 16, 16);
pub const TASK_MANAGER_24: Icon = icon(31576, 24, 24);
pub const CONTROL_PANEL_16: Icon = icon(33880, 16, 16);
pub const CONTROL_PANEL_24: Icon = icon(34904, 24, 24);

impl Icon {
    fn data(self) -> &'static [u8] {
        let length = (self.width * self.height) as usize * (SCALE * SCALE) as usize;
        &ICONS[self.start..self.start + length]
    }
}

fn mix(from: Color, to: Color, part: u32) -> Color {
    core::array::from_fn(|i| {
        ((u32::from(from[i]) * (255 - part) + u32::from(to[i]) * part) / 255) as u8
    })
}

/// Paints an icon in one color over a background of another one.
pub fn paint<S: Surface>(
    canvas: &mut Canvas<S>,
    x: i32,
    y: i32,
    icon: Icon,
    color: Color,
    back: Color,
) {
    let palette = core::array::from_fn(|level| mix(back, color, level as u32));
    canvas.picture(x, y, icon.width, icon.height, icon.data(), &palette);
}

/// Paints a battery of 35x18 pixels, filled to `percent`, with a bolt if
/// `plugged`.
pub fn paint_battery<S: Surface>(
    canvas: &mut Canvas<S>,
    (x, y): (i32, i32),
    percent: u8,
    plugged: bool,
    color: Color,
    back: Color,
) {
    const WIDTH: usize = 70;
    const HEIGHT: usize = 36;
    let filled = 52 * usize::from(percent.min(100)) / 100;
    let (case, bolt, rim) = (BATTERY_CASE.data(), BOLT.data(), BOLT_RIM.data());
    let mut picture = [0u8; WIDTH * HEIGHT];
    for (index, pixel) in picture.iter_mut().enumerate() {
        let (column, row) = (index % WIDTH, index / WIDTH);
        let fill = (6..30).contains(&row) && (6..6 + filled).contains(&column);
        let mut shape = if fill { 255 } else { u32::from(case[index]) };
        let mut mark = 0;
        if plugged {
            shape = shape * (255 - u32::from(rim[index])) / 255;
            mark = bolt[index] >> 4;
        }
        // Four bits of coverage each: the battery, then the bolt over it.
        *pixel = (shape as u8 & 0xf0) | mark;
    }
    let palette = core::array::from_fn(|level| {
        let shape = mix(back, color, (level as u32 >> 4) * 17);
        mix(shape, INK, (level as u32 & 0x0f) * 17)
    });
    canvas.picture(x, y, BATTERY_CASE.width, BATTERY_CASE.height, &picture, &palette);
}
