//! The logo, stored as tables of rectangles by tools/make_desktop_assets.py.

use crate::canvas::{Canvas, Color, Surface, INK, LIME, QUIET};
use crate::geometry::Rect;

static LOGO: &[u8] = include_bytes!("../assets/logo.dat");
const TAGLINE: &str = "Your system is ready.";

/// The place of the welcome screen in the design for 1920x1080. Heights are
/// measured from the taskbar up.
const LEFT: i32 = 116;
const LOGO_UP: i32 = 696;
const TAGLINE_UP: i32 = 518;
const BUTTON_UP: i32 = 448;

/// How much smaller or larger than the design to draw, as a fraction.
#[derive(Clone, Copy)]
pub struct Scale(i32, i32);

impl Scale {
    pub const FULL: Self = Self(1, 1);

    /// Fits the design into the area above the taskbar, like the wallpapers.
    pub fn fitting(area: Rect) -> Self {
        const DESIGN: (i32, i32) = (1920, 1024);
        if area.width * DESIGN.1 <= area.height * DESIGN.0 {
            Self(area.width, DESIGN.0)
        } else {
            Self(area.height, DESIGN.1)
        }
    }

    pub fn of(self, value: i32) -> i32 {
        (value * self.0 + self.1 / 2) / self.1
    }

    fn smaller(self) -> bool {
        self.0 < self.1
    }
}

/// Returns the place of the button on the welcome screen.
pub fn button(area: Rect) -> Rect {
    let scale = Scale::fitting(area);
    Rect::new(scale.of(LEFT), area.bottom() - scale.of(BUTTON_UP), 246, 56)
}

fn number(bytes: &[u8], index: usize) -> i32 {
    i32::from(u16::from_le_bytes([bytes[index * 2], bytes[index * 2 + 1]]))
}

/// Paints a table of rectangles in one color.
pub fn shape<S: Surface>(
    canvas: &mut Canvas<S>,
    (x, y): (i32, i32),
    table: &[u8],
    scale: Scale,
    color: Color,
) {
    for part in table.chunks_exact(8) {
        // Scaling the edges, not the sizes, leaves no gaps between the parts.
        let (left, top) = (number(part, 0), number(part, 1));
        let (right, bottom) = (left + number(part, 2), top + number(part, 3));
        let (left, top) = (scale.of(left), scale.of(top));
        canvas.rect(x + left, y + top, scale.of(right) - left, scale.of(bottom) - top, color);
    }
}

/// Paints the large logo and the line below it.
pub fn paint<S: Surface>(canvas: &mut Canvas<S>, area: Rect) {
    let scale = Scale::fitting(area);
    let left = scale.of(LEFT);
    let logo = (left, area.bottom() - scale.of(LOGO_UP));
    let tagline = (left, area.bottom() - scale.of(TAGLINE_UP));
    let mut table = LOGO;
    for (place, scale, color) in
        [(logo, scale, INK), (logo, scale, LIME), (tagline, Scale::FULL, QUIET)]
    {
        let (part, rest) = table[2..].split_at(number(table, 0) as usize * 8);
        if place == tagline && Scale::fitting(area).smaller() {
            // The drawn line has no smaller version; the normal font fits.
            canvas.text(tagline.0, tagline.1, TAGLINE.as_bytes(), color);
        } else {
            shape(canvas, place, part, scale, color);
        }
        table = rest;
    }
}
