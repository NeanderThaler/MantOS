use mantos_sdk as sdk;

use crate::geometry::Rect;

pub type Color = [u8; 3];

pub const PAPER: Color = [0x06, 0x0e, 0x0d];
pub const INK: Color = [0xf1, 0xf7, 0xee];
pub const LIME: Color = [0xbc, 0xfa, 0x73];
pub const QUIET: Color = [0xa4, 0xb8, 0xaf];

pub const CHARACTER_WIDTH: i32 = 8;
pub const LINE_HEIGHT: i32 = 16;
/// Capital letters start below the top of the character cell.
const CAPITAL_TOP: i32 = 2;
const CAPITAL_HEIGHT: i32 = 10;

const MAX_COMMANDS: usize = 256;

/// Receives batches of draw commands. The kernel limits a batch to 256.
pub trait Surface {
    fn submit(&mut self, commands: &[sdk::DrawCommand]) -> bool;
    fn image(&mut self, image: &sdk::Image, pixels: &[u8], palette: &[u32; 256]) -> bool;
}

pub struct Kernel;

impl Surface for Kernel {
    fn submit(&mut self, commands: &[sdk::DrawCommand]) -> bool {
        sdk::graphics_draw(commands)
    }

    fn image(&mut self, image: &sdk::Image, pixels: &[u8], palette: &[u32; 256]) -> bool {
        sdk::graphics_image(image, pixels, palette)
    }
}

/// Collects draw commands and skips those outside the region being painted.
pub struct Canvas<S: Surface> {
    surface: S,
    info: sdk::GraphicsInfo,
    commands: [sdk::DrawCommand; MAX_COMMANDS],
    len: usize,
    failed: bool,
    region: Rect,
    clip: Rect,
}

impl<S: Surface> Canvas<S> {
    pub fn new(info: sdk::GraphicsInfo, surface: S) -> Self {
        Self {
            surface,
            info,
            commands: [sdk::DrawCommand::pixel(0, 0, 0); MAX_COMMANDS],
            len: 0,
            failed: false,
            region: Rect::EMPTY,
            clip: Rect::EMPTY,
        }
    }

    pub fn screen(&self) -> Rect {
        Rect::new(0, 0, self.info.width as i32, self.info.height as i32)
    }

    pub fn region(&self) -> Rect {
        self.region
    }

    pub fn begin(&mut self, region: Rect) {
        self.region = region.intersect(self.screen());
        self.clip = self.region;
        self.len = 0;
    }

    /// Changes the clip for subsequent commands without losing the damage
    /// region used to decide whether a window needs repainting.
    pub fn set_clip(&mut self, area: Rect) {
        self.finish();
        self.clip = area.intersect(self.region).intersect(self.screen());
        self.len = 0;
    }

    /// Sends the remaining commands. Returns `false` if any batch was refused.
    pub fn finish(&mut self) -> bool {
        if self.len != 0 {
            self.failed |= !self.surface.submit(&self.commands[..self.len]);
            self.len = 0;
        }
        !self.failed
    }

    fn push(&mut self, command: sdk::DrawCommand) {
        if self.len == MAX_COMMANDS {
            self.finish();
        }
        if self.len == 0 {
            // The kernel forgets the clip rectangle after every batch.
            let Rect { x, y, width, height } = self.clip;
            self.commands[0] = sdk::DrawCommand::clip(x, y, width, height);
            self.len = 1;
        }
        self.commands[self.len] = command;
        self.len += 1;
    }

    pub fn rect(&mut self, x: i32, y: i32, width: i32, height: i32, color: Color) {
        if !Rect::new(x, y, width, height).intersects(self.clip) {
            return;
        }
        let color = self.info.rgb(color[0], color[1], color[2]);
        self.push(sdk::DrawCommand::rect(x, y, width, height, color));
    }

    /// Paints the region with the same part of a picture that covers the screen.
    pub fn image(&mut self, pixels: &[u8], width: usize, palette: &[u32; 256]) {
        let Rect { x, y, width: columns, height: rows } = self.region;
        let start = y as usize * width + x as usize;
        if self.region.is_empty() || start >= pixels.len() {
            return;
        }
        // Commands collected so far come first.
        self.finish();
        let image = sdk::Image { x, y, width: columns, height: rows, stride: width as u32 };
        self.failed |= !self.surface.image(&image, &pixels[start..], palette);
    }

    pub fn outline(&mut self, area: Rect, thickness: i32, color: Color) {
        let Rect { x, y, width, height } = area;
        self.rect(x, y, width, thickness, color);
        self.rect(x, y + height - thickness, width, thickness, color);
        self.rect(x, y + thickness, thickness, height - 2 * thickness, color);
        self.rect(x + width - thickness, y + thickness, thickness, height - 2 * thickness, color);
    }

    /// Fills a rectangle whose top, and optionally bottom, corners are rounded.
    /// `corner` holds how far each of the outermost rows is moved in.
    pub fn rounded(&mut self, area: Rect, corner: &[i32], bottom: bool, color: Color) {
        let Rect { x, y, width, height } = area;
        for (row, inset) in corner.iter().enumerate() {
            let row = row as i32;
            self.rect(x + inset, y + row, width - 2 * inset, 1, color);
            if bottom {
                self.rect(x + inset, y + height - 1 - row, width - 2 * inset, 1, color);
            }
        }
        let rows = corner.len() as i32;
        let below = if bottom { rows } else { 0 };
        self.rect(x, y + rows, width, height - rows - below, color);
    }

    pub fn character(&mut self, x: i32, y: i32, character: u8, color: Color) {
        if character == b' '
            || !Rect::new(x, y, CHARACTER_WIDTH, LINE_HEIGHT).intersects(self.clip)
        {
            return;
        }
        let color = self.info.rgb(color[0], color[1], color[2]);
        self.push(sdk::DrawCommand::glyph(x, y, character, color));
    }

    /// `y` is the top of the character cells.
    pub fn text(&mut self, x: i32, y: i32, text: &[u8], color: Color) {
        for (index, &character) in text.iter().enumerate() {
            self.character(x + index as i32 * CHARACTER_WIDTH, y, character, color);
        }
    }

    /// Draws text with its capital letters centered in the given height.
    pub fn label(&mut self, x: i32, y: i32, height: i32, text: &str, color: Color) {
        let top = y + (height - CAPITAL_HEIGHT + 1) / 2 - CAPITAL_TOP;
        self.text(x, top, text.as_bytes(), color);
    }

    pub fn centered_label(&mut self, area: Rect, text: &str, color: Color) {
        let x = area.x + (area.width - text_width(text)) / 2;
        self.label(x, area.y, area.height, text, color);
    }

    pub fn right_label(&mut self, right: i32, y: i32, height: i32, text: &str, color: Color) {
        self.label(right - text_width(text), y, height, text, color);
    }
}

pub fn text_width(text: &str) -> i32 {
    text.len() as i32 * CHARACTER_WIDTH
}

/// Row insets of a rounded corner with a radius of 7, 6 and 5 pixels.
pub const CORNER_7: [i32; 4] = [4, 3, 2, 1];
pub const CORNER_6: [i32; 4] = [4, 2, 1, 1];
pub const CORNER_5: [i32; 3] = [3, 1, 1];