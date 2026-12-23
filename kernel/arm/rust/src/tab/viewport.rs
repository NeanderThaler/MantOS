//! How the desktop's picture is scaled to the screen. Only pictures of the
//! screen's shape are accepted, so that they fill it.

use super::screen::{HEIGHT, WIDTH};

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Viewport {
    /// The size of the picture.
    pub width: usize,
    pub height: usize,
}

impl Viewport {
    /// Returns `None` for sizes of another shape than the screen, or smaller
    /// than 640x400 or larger than the screen.
    pub const fn new(width: usize, height: usize) -> Option<Self> {
        if width < 640 || width > WIDTH || height > HEIGHT || width * HEIGHT != height * WIDTH {
            return None;
        }
        Some(Self { width, height })
    }

    /// Whether each pixel is repeated a whole number of times. Parts of such a
    /// picture can be copied without seams.
    pub fn whole_scale(&self) -> bool {
        WIDTH % self.width == 0
    }

    /// The pixel of the picture at a place on the screen.
    pub fn to_picture(&self, x: usize, y: usize) -> (usize, usize) {
        (
            (x * self.width / WIDTH).min(self.width - 1),
            (y * self.height / HEIGHT).min(self.height - 1),
        )
    }

    /// Where on the screen a pixel of the picture starts.
    pub fn to_screen(&self, x: usize, y: usize) -> (usize, usize) {
        (x * WIDTH / self.width, y * HEIGHT / self.height)
    }

    /// Rows of the picture which lie above the row `limit` of the screen.
    pub fn rows_above(&self, limit: usize) -> usize {
        (limit * self.height / HEIGHT).min(self.height)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_sizes_of_the_screens_shape_fit() {
        for (width, height, whole) in
            [(1280, 800, true), (1440, 900, false), (1920, 1200, false), (2560, 1600, true)]
        {
            assert_eq!(Viewport::new(width, height).unwrap().whole_scale(), whole);
        }
        for (width, height) in [(1280, 720), (1024, 768), (2560, 1440), (3840, 2400), (320, 200)] {
            assert_eq!(Viewport::new(width, height), None, "{width}x{height}");
        }
    }

    #[test]
    fn places_on_the_screen_and_in_the_picture_match() {
        let large = Viewport::new(1920, 1200).unwrap();
        assert_eq!(large.to_picture(0, 0), (0, 0));
        assert_eq!(large.to_picture(1280, 800), (960, 600));
        assert_eq!(large.to_picture(2559, 1599), (1919, 1199));
        assert_eq!(large.to_screen(960, 600), (1280, 800));
        assert_eq!(large.rows_above(960), 720);
    }
}
