//! The background picture, read from the file for the current screen size.

use mantos_sdk as sdk;

use crate::bmp::Bitmap;
use crate::canvas::{Canvas, Color, Surface};
use crate::geometry::Rect;
use crate::label::Label;

const SKY_BANDS: i32 = 41;
const SKY_TOP: Color = [5, 13, 13];
const SKY_BOTTOM: Color = [14, 54, 41];

/// Palette numbers for the whole screen, with colors in the display's format.
pub struct Wallpaper {
    pub pixels: &'static [u8],
    pub width: usize,
    pub palette: [u32; 256],
    /// Pixels of the picture per pixel of the program, in each direction.
    pub scale: u32,
}

impl Wallpaper {
    /// Loads /wallpapers/<width>x<height>.bmp, of the screen's own size, into
    /// memory of its own.
    pub fn load(info: &sdk::GraphicsInfo, scale: u32) -> Option<Self> {
        let size = (info.width * scale, info.height * scale);
        let path = Label::new(format_args!("/wallpapers/{}x{}.bmp", size.0, size.1));
        let mut offset = 0;
        let bitmap = Bitmap::open(|buffer: &mut [u8]| {
            let length = sdk::read_file_range(path.as_str(), offset, buffer).unwrap_or(0);
            offset += length as u64;
            length
        })?;
        let (width, height) = (bitmap.width, bitmap.height);
        if (width, height) != (size.0 as usize, size.1 as usize) {
            return None;
        }
        let palette = bitmap.colors.map(|[red, green, blue]| info.rgb(red, green, blue));
        let length = width * height;
        let address = sdk::memory_map(length);
        if address <= 0 {
            return None;
        }
        let pixels = unsafe { core::slice::from_raw_parts_mut(address as *mut u8, length) };
        if !bitmap.pixels(pixels) {
            let _ = sdk::memory_unmap(address as usize, length);
            return None;
        }
        Some(Self { pixels, width, palette, scale })
    }

    /// Releases the memory taken by `load`.
    pub fn unload(self) {
        let _ = sdk::memory_unmap(self.pixels.as_ptr() as usize, self.pixels.len());
    }

    pub fn paint<S: Surface>(&self, canvas: &mut Canvas<S>) {
        canvas.image(self.pixels, self.width, &self.palette, self.scale);
    }
}

/// Paints a plain sky for screen sizes without a picture.
pub fn sky<S: Surface>(canvas: &mut Canvas<S>, area: Rect) {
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

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Read;

    #[test]
    fn every_offered_screen_size_has_a_picture() {
        for (width, height) in crate::scene::SIZES {
            let path = std::format!("wallpapers/{width}x{height}.bmp");
            let mut file = std::fs::File::open(&path).expect(&path);
            let bitmap = Bitmap::open(|buffer: &mut [u8]| file.read(buffer).unwrap()).expect(&path);
            assert_eq!((bitmap.width, bitmap.height), (width as usize, height as usize));
            let mut pixels = std::vec![255; bitmap.width * bitmap.height];
            assert!(bitmap.pixels(&mut pixels), "{path}");
            // The palette has fewer colors, so no pixel may be left over.
            assert!(!pixels.contains(&255), "{path}");
        }
    }
}
