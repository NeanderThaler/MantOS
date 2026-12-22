//! The night forest, painted from the tables made by tools/make_desktop_assets.py.

use crate::canvas::{Canvas, Color, Surface, CHARACTER_WIDTH, INK, LIME, LINE_HEIGHT, QUIET};
use crate::geometry::Rect;

/// The size the scene was designed for, without the taskbar.
const DESIGN_WIDTH: i32 = 1920;
const DESIGN_HEIGHT: i32 = 1024;

const SKY_BANDS: i32 = 41;
const SKY_TOP: Color = [5, 13, 13];
const SKY_BOTTOM: Color = [14, 54, 41];

static RIDGES: &[u8; 3 * DESIGN_WIDTH as usize] = include_bytes!("../assets/ridges.dat");
const RIDGE_BASE: i32 = 780;
const RIDGE_COLORS: [Color; 3] = [[0x11, 0x37, 0x2a], [0x0b, 0x25, 0x1e], [0x06, 0x12, 0x10]];

static STARS: &[u8] = include_bytes!("../assets/stars.dat");
const STAR_COLORS: [Color; 3] = [[0x2c, 0x54, 0x44], [0x3f, 0x70, 0x59], [0x5f, 0x9a, 0x78]];
const BRIGHT_STAR: Color = [0xa9, 0xdb, 0xa0];

static MANTIS: &str = include_str!("../assets/mantis.txt");
const MANTIS_X: i32 = 907;
const MANTIS_Y: i32 = 124;
const MANTIS_COLUMN: i32 = 10;
const MANTIS_ROW: i32 = 17;
const MANTIS_FAINT: Color = [0x4a, 0x91, 0x69];
const MANTIS_MIDDLE: Color = [0x5f, 0xb8, 0x7a];
const MANTIS_BRIGHT: Color = [0xb4, 0xee, 0x77];

static LOGO: &[u8] = include_bytes!("../assets/logo.dat");
pub const LOGO_X: i32 = 116;
const LOGO_Y: i32 = 328;
const TAGLINE_Y: i32 = 506;

fn number(bytes: &[u8], index: usize) -> i32 {
    i32::from(u16::from_le_bytes([bytes[index * 2], bytes[index * 2 + 1]]))
}

/// Paints a table of rectangles in one color.
pub fn shape<S: Surface>(canvas: &mut Canvas<S>, x: i32, y: i32, table: &[u8], color: Color) {
    for part in table.chunks_exact(8) {
        canvas.rect(
            x + number(part, 0),
            y + number(part, 1),
            number(part, 2),
            number(part, 3),
            color,
        );
    }
}

/// `area` is the screen above the taskbar.
pub fn paint<S: Surface>(canvas: &mut Canvas<S>, area: Rect) {
    sky(canvas, area);
    stars(canvas);
    mantis(canvas, area);
    ridges(canvas, area);
}

fn sky<S: Surface>(canvas: &mut Canvas<S>, area: Rect) {
    let height = (area.height + SKY_BANDS - 1) / SKY_BANDS;
    for band in 0..SKY_BANDS {
        let mix = |channel: usize| {
            let from = i32::from(SKY_TOP[channel]);
            let change = i32::from(SKY_BOTTOM[channel]) - from;
            (from + (2 * change * band + SKY_BANDS) / (2 * SKY_BANDS)) as u8
        };
        let color = [mix(0), mix(1), mix(2)];
        canvas.rect(0, area.y + band * height, area.width, height, color);
    }
}

fn stars<S: Surface>(canvas: &mut Canvas<S>) {
    for star in STARS.chunks_exact(6) {
        let (x, y) = (number(star, 0), number(star, 1));
        let color = STAR_COLORS[usize::from(star[5]) % STAR_COLORS.len()];
        match i32::from(star[4]) {
            0 => {
                canvas.rect(x - 3, y, 7, 1, color);
                canvas.rect(x, y - 3, 1, 7, color);
                canvas.rect(x - 1, y - 1, 3, 3, BRIGHT_STAR);
            }
            size => canvas.rect(x, y, size, size, color),
        }
    }
}

fn mantis<S: Surface>(canvas: &mut Canvas<S>, area: Rect) {
    let left = area.right() - DESIGN_WIDTH + MANTIS_X;
    let top = area.bottom() - DESIGN_HEIGHT + MANTIS_Y;
    let region = canvas.region();
    for (row, line) in MANTIS.lines().enumerate() {
        let y = top + row as i32 * MANTIS_ROW;
        if y >= region.bottom() || y + LINE_HEIGHT <= region.y {
            continue;
        }
        for (column, character) in line.bytes().enumerate() {
            let x = left + column as i32 * MANTIS_COLUMN;
            if x >= region.right() || x + CHARACTER_WIDTH <= region.x {
                continue;
            }
            let color = match character {
                b'@' => MANTIS_BRIGHT,
                b'.' | b':' | b',' | b'`' | b'\'' | b'~' | b'_' | b'-' => MANTIS_FAINT,
                _ => MANTIS_MIDDLE,
            };
            canvas.character(x, y, character, color);
        }
    }
}

fn ridges<S: Surface>(canvas: &mut Canvas<S>, area: Rect) {
    let region = canvas.region().intersect(area);
    let offset = area.bottom() - DESIGN_HEIGHT + RIDGE_BASE;
    if region.bottom() <= offset {
        return;
    }
    for (heights, color) in RIDGES.chunks_exact(DESIGN_WIDTH as usize).zip(RIDGE_COLORS) {
        let height = |x: i32| heights[(x % DESIGN_WIDTH) as usize];
        let mut x = region.x;
        while x < region.right() {
            let start = x;
            let value = height(x);
            while x < region.right() && height(x) == value {
                x += 1;
            }
            let y = offset + i32::from(value);
            canvas.rect(start, y, x - start, area.bottom() - y, color);
        }
    }
}

/// Paints the large logo and the line below it.
pub fn logo<S: Surface>(canvas: &mut Canvas<S>) {
    let mut table = LOGO;
    for (y, color) in [(LOGO_Y, INK), (LOGO_Y, LIME), (TAGLINE_Y, QUIET)] {
        let (part, rest) = table[2..].split_at(number(table, 0) as usize * 8);
        shape(canvas, LOGO_X, y, part, color);
        table = rest;
    }
}
