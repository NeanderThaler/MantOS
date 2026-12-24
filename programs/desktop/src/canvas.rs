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
    /// How many pixels the screen has for each one of the program.
    pub scale: u32,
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
            scale: 1,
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

    /// Paints a picture with `scale()` pixels for each one of the program in each
    /// direction, as far as the clip allows. Its bytes pick colors of the palette.
    pub fn picture(
        &mut self,
        x: i32,
        y: i32,
        width: i32,
        height: i32,
        pixels: &[u8],
        palette: &[Color; 256],
    ) {
        let visible = Rect::new(x, y, width, height).intersect(self.clip);
        if visible.is_empty() {
            return;
        }
        let palette = palette.map(|[red, green, blue]| self.info.rgb(red, green, blue));
        // Commands collected so far come first.
        self.finish();
        let factor = self.scale as i32;
        let stride = width * factor;
        let start = (visible.y - y) * factor * stride + (visible.x - x) * factor;
        let image = sdk::Image {
            x: visible.x * factor,
            y: visible.y * factor,
            width: visible.width * factor,
            height: visible.height * factor,
            stride: stride as u32 | if factor > 1 { sdk::IMAGE_NATIVE } else { 0 },
        };
        self.failed |= !self.surface.image(&image, &pixels[start as usize..], &palette);
    }

    /// Paints the region with the same part of a picture that covers the screen,
    /// which has `scale` pixels for each one of the program in each direction.
    pub fn image(&mut self, pixels: &[u8], width: usize, palette: &[u32; 256], scale: u32) {
        let Rect { x, y, width: columns, height: rows } = self.region;
        let start = (y as usize * width + x as usize) * scale as usize;
        if self.region.is_empty() || start >= pixels.len() {
            return;
        }
        // Commands collected so far come first.
        self.finish();
        let factor = scale as i32;
        let stride = width as u32 | if scale > 1 { sdk::IMAGE_NATIVE } else { 0 };
        let image = sdk::Image {
            x: x * factor,
            y: y * factor,
            width: columns * factor,
            height: rows * factor,
            stride,
        };
        self.failed |= !self.surface.image(&image, &pixels[start..], palette);
    }

    pub fn outline(&mut self, area: Rect, thickness: i32, color: Color) {
        let Rect { x, y, width, height } = area;
        self.rect(x, y, width, thickness, color);
        self.rect(x, y + height - thickness, width, thickness, color);
        self.rect(x, y + thickness, thickness, height - 2 * thickness, color);
        self.rect(x + width - thickness, y + thickness, thickness, height - 2 * thickness, color);
    }

    /// Fills a rectangle with smooth corners of `radius` pixels, only the upper
    /// two if `top_only`.
    pub fn rounded(&mut self, area: Rect, radius: u8, top_only: bool, color: Color) {
        if !area.intersects(self.clip) {
            return;
        }
        let Rect { x, y, width, height } = area;
        let color = self.info.rgb(color[0], color[1], color[2]);
        self.push(sdk::DrawCommand::rounded(x, y, width, height, radius, top_only, color));
    }

    /// Casts a soft black shadow around a rectangle, fading out within `blur` of
    /// its edges.
    pub fn shadow(&mut self, area: Rect, blur: u8, strength: u8) {
        let reach = i32::from(blur);
        let Rect { x, y, width, height } = area;
        let whole = Rect::new(x - reach, y - reach, width + 2 * reach, height + 2 * reach);
        if !whole.intersects(self.clip) {
            return;
        }
        let black = self.info.rgb(0, 0, 0);
        self.push(sdk::DrawCommand::shadow(x, y, width, height, blur, strength, black));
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

    pub fn right_label(&mut self, right: i32, y: i32, height: i32, text: &str, color: Color) {
        self.label(right - text_width(text), y, height, text, color);
    }
}

pub fn text_width(text: &str) -> i32 {
    text.len() as i32 * CHARACTER_WIDTH
}

/// Corner radii of windows, their insides and the buttons of the taskbar.
pub const RADIUS_FRAME: u8 = 7;
pub const RADIUS_INSIDE: u8 = 6;
pub const RADIUS_BUTTON: u8 = 5;

#[cfg(test)]
mod tests {
    use super::*;

    struct Recorder(std::vec::Vec<(sdk::Image, u8)>);

    impl Surface for &mut Recorder {
        fn submit(&mut self, _: &[sdk::DrawCommand]) -> bool {
            true
        }

        fn image(&mut self, image: &sdk::Image, pixels: &[u8], _: &[u32; 256]) -> bool {
            self.0.push((*image, pixels[0]));
            true
        }
    }

    #[test]
    fn a_picture_is_cut_to_the_clip_in_screen_pixels() {
        let mut recorder = Recorder(std::vec::Vec::new());
        let info = sdk::GraphicsInfo { width: 100, height: 100, ..sdk::GraphicsInfo::EMPTY };
        let mut canvas = Canvas::new(info, &mut recorder);
        canvas.scale = 2;
        canvas.begin(Rect::new(12, 21, 50, 50));
        // Each byte tells its place in the 8x8 screen pixels of the picture.
        let pixels: [u8; 64] = core::array::from_fn(|place| place as u8);
        canvas.picture(10, 20, 4, 4, &pixels, &[[0; 3]; 256]);
        assert!(canvas.finish());
        let (image, first) = recorder.0[0];
        assert_eq!((image.x, image.y, image.width, image.height), (24, 42, 4, 6));
        assert_eq!((image.stride, first), (8 | sdk::IMAGE_NATIVE, 2 * 8 + 4));
    }
}