//! Drawing into a picture in memory, and the calls with which programs draw.
//!
//! A target owns the picture and brings it to its display. Everything here works
//! the same for a PC monitor and for the small display of the Raspberry Pi.

use core::cell::Cell;

use crate::font;
use crate::runtime::Target;

/// Size and colors of a picture with 32 bits per pixel, as programs see it.
#[repr(C)]
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct GraphicsInfo {
    pub width: u32,
    pub height: u32,
    /// The distance between two rows in bytes.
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

    /// Rows without gaps, and colors written as `0xRRGGBB`.
    pub const fn rgb(width: u32, height: u32) -> Self {
        Self {
            width,
            height,
            pitch: width * 4,
            red_mask: 0xff_0000,
            red_shift: 16,
            green_mask: 0xff00,
            green_shift: 8,
            blue_mask: 0xff,
            blue_shift: 0,
        }
    }
}

const DRAW_RECT: u32 = 0;
const DRAW_PIXEL: u32 = 1;
const DRAW_GLYPH: u32 = 2;
const DRAW_CLIP: u32 = 3;
/// A rectangle with smooth corners: the radius in bits 8..15, bit 16 to round only
/// the upper corners.
const DRAW_ROUNDED: u32 = 4;
/// A soft shadow around a rectangle: the blur in bits 8..15, the strength in bits
/// 16..23.
const DRAW_SHADOW: u32 = 5;
const DRAW_MAX_COMMANDS: u64 = 256;
/// Commands copied from a program at a time, to save space on the kernel stack.
const DRAW_BATCH: usize = 32;

#[repr(C)]
#[derive(Clone, Copy)]
struct DrawCommand {
    kind: u32,
    x: i32,
    y: i32,
    width: i32,
    height: i32,
    color: u32,
}

impl DrawCommand {
    const EMPTY: Self = Self {
        kind: 0,
        x: 0,
        y: 0,
        width: 0,
        height: 0,
        color: 0,
    };
}

/// The largest width, height and row length of an image of a program.
const IMAGE_MAX_SIZE: i32 = 4096;
/// Set in the stride of an image whose place and size are in pixels of a
/// doubled picture, not in those of the program.
pub const IMAGE_NATIVE: u32 = 1 << 31;

/// Where a program wants an image. `stride` is the distance between its rows.
#[repr(C)]
#[derive(Clone, Copy)]
struct Image {
    x: i32,
    y: i32,
    width: i32,
    height: i32,
    stride: u32,
}

/// Draws an image of palette numbers, described at `address`. The palette holds
/// 256 colors in the format of the picture. Returns `1`, or `0` if something is
/// wrong or cannot be read.
pub fn image<T: Target>(canvas: &Canvas, address: u64, pixels: u64, palette: u64) -> u64 {
    let mut image = Image {
        x: 0,
        y: 0,
        width: 0,
        height: 0,
        stride: 0,
    };
    let mut colors = [0u32; 256];
    // SAFETY: Both are plain numbers.
    let (image_bytes, palette_bytes) = unsafe {
        (
            core::slice::from_raw_parts_mut(
                core::ptr::addr_of_mut!(image).cast::<u8>(),
                size_of::<Image>(),
            ),
            core::slice::from_raw_parts_mut(colors.as_mut_ptr().cast::<u8>(), size_of_val(&colors)),
        )
    };
    if !T::copy_from_user(address, image_bytes) || !T::copy_from_user(palette, palette_bytes) {
        return 0;
    }
    let Image {
        x,
        y,
        width,
        height,
        stride,
    } = image;
    let sizes = 1..=IMAGE_MAX_SIZE;
    let (scale, stride) = match stride & IMAGE_NATIVE {
        0 => (canvas.scale(), stride),
        _ => (1, stride & !IMAGE_NATIVE),
    };
    if !sizes.contains(&width)
        || !sizes.contains(&height)
        || !(width as u32..=IMAGE_MAX_SIZE as u32).contains(&stride)
    {
        return 0;
    }
    let length = (height as usize - 1) * stride as usize + width as usize;
    let Some(source) = T::user_buffer(pixels, length, false) else {
        return 0;
    };
    // SAFETY: The program may read all of it, and it does not run meanwhile.
    let source = &*source;
    canvas.draw_scaled((x, y, width, height), source, stride as usize, &colors, scale);
    1
}

/// An arrow of 16x16 pixels: the black outline and the colored inside of each
/// row.
const CURSOR_SHAPE: [(u16, u16); CURSOR_SIZE] = [
    (0x8000, 0x0000),
    (0xc000, 0x0000),
    (0xa000, 0x4000),
    (0x9000, 0x6000),
    (0x8800, 0x7000),
    (0x8400, 0x7800),
    (0x8200, 0x7c00),
    (0x8100, 0x7e00),
    (0x8080, 0x7f00),
    (0x83c0, 0x7c00),
    (0x9200, 0x6c00),
    (0xa900, 0x4600),
    (0xc900, 0x0600),
    (0x8480, 0x0300),
    (0x0480, 0x0300),
    (0x0300, 0x0000),
];
pub const CURSOR_SIZE: usize = 16;

/// Gives each pixel of the pointer: its place in the arrow and its color.
pub fn cursor_pixels(color: u32, mut plot: impl FnMut(usize, usize, u32)) {
    for (row, (outline, fill)) in CURSOR_SHAPE.iter().enumerate() {
        for column in 0..CURSOR_SIZE {
            let bit = 0x8000u16 >> column;
            match (outline & bit != 0, fill & bit != 0) {
                (true, _) => plot(column, row, 0),
                (_, true) => plot(column, row, color),
                _ => {}
            }
        }
    }
}

/// Tells a program about the picture. Returns `1`, or `0` for a bad address.
pub fn info<T: Target>(canvas: &Canvas, address: u64) -> u64 {
    let format = canvas.program_format();
    let bytes = unsafe {
        core::slice::from_raw_parts(
            core::ptr::addr_of!(format).cast::<u8>(),
            size_of::<GraphicsInfo>(),
        )
    };
    u64::from(T::copy_to_user(address, bytes))
}

/// Draws a list of commands. Returns `1`, or `0` without drawing anything if one
/// of them is unknown or cannot be read.
pub fn draw<T: Target>(canvas: &Canvas, address: u64, count: u64) -> u64 {
    if count > DRAW_MAX_COMMANDS {
        return 0;
    }
    let count = count as usize;
    let mut valid = true;
    let readable = for_each_batch::<T>(address, count, |commands| {
        valid &= commands.iter().all(|command| known(command.kind));
    });
    if !readable || !valid {
        return 0;
    }
    let mut clip = canvas.bounds();
    let drawn = for_each_batch::<T>(address, count, |commands| {
        for command in commands {
            draw_one(canvas, &mut clip, command);
        }
    });
    u64::from(drawn)
}

fn for_each_batch<T: Target>(
    address: u64,
    count: usize,
    mut operation: impl FnMut(&[DrawCommand]),
) -> bool {
    let mut batch = [DrawCommand::EMPTY; DRAW_BATCH];
    for start in (0..count).step_by(DRAW_BATCH) {
        let commands = &mut batch[..DRAW_BATCH.min(count - start)];
        let bytes = unsafe {
            core::slice::from_raw_parts_mut(
                commands.as_mut_ptr().cast::<u8>(),
                size_of_val::<[DrawCommand]>(commands),
            )
        };
        let offset = (start * size_of::<DrawCommand>()) as u64;
        let copied = address
            .checked_add(offset)
            .is_some_and(|address| T::copy_from_user(address, bytes));
        if !copied {
            return false;
        }
        operation(commands);
    }
    true
}

fn known(kind: u32) -> bool {
    match kind & 0xff {
        DRAW_ROUNDED => kind >> 17 == 0,
        DRAW_SHADOW => kind >> 24 == 0,
        _ => kind <= DRAW_CLIP,
    }
}

fn draw_one(canvas: &Canvas, clip: &mut DirtyRegion, command: &DrawCommand) {
    let scale = canvas.scale() as i32;
    let at = |value: i32| value.saturating_mul(scale);
    let (x, y) = (at(command.x), at(command.y));
    let area = (x, y, at(command.width), at(command.height));
    let region = || canvas.region(x, y, area.2, area.3);
    let small = at((command.kind >> 8 & 0xff) as i32);
    match command.kind & 0xff {
        DRAW_RECT => canvas.fill(region().intersect(*clip), command.color),
        DRAW_PIXEL if scale == 1 => canvas.set_pixel_clipped(*clip, x, y, command.color),
        DRAW_PIXEL => {
            canvas.fill(canvas.region(x, y, scale, scale).intersect(*clip), command.color)
        }
        DRAW_GLYPH => canvas.draw_glyph(*clip, x, y, command.width as u32, command.color),
        DRAW_ROUNDED => {
            let top_only = command.kind & 1 << 16 != 0;
            canvas.fill_rounded(*clip, area, small, top_only, command.color)
        }
        DRAW_SHADOW => {
            let strength = command.kind >> 16 & 0xff;
            canvas.shadow(*clip, area, small, strength, command.color)
        }
        _ => *clip = region(),
    }
}

/// Mixes `color` into each byte of a pixel: 0 leaves it, 256 replaces it.
fn blend(pixel: u32, color: u32, part: u32) -> u32 {
    let mix = |a: u32, b: u32| (a * (256 - part) + b * part) >> 8;
    let even = mix(pixel & 0x00ff_00ff, color & 0x00ff_00ff) & 0x00ff_00ff;
    let odd = mix(pixel >> 8 & 0x00ff_00ff, color >> 8 & 0x00ff_00ff) & 0x00ff_00ff;
    even | odd << 8
}

/// How much of a pixel a quarter circle of `radius` covers, from 0 to 256. The
/// pixel is `column` and `row` pixels from the sides of the corner.
fn corner_cover(column: i64, row: i64, radius: i64) -> u32 {
    // Sixteen samples, in eighths of a pixel.
    let middle = 8 * radius;
    let mut inside = 0;
    for sample in 0..16 {
        let across = middle - (8 * column + 2 * (sample % 4) + 1);
        let down = middle - (8 * row + 2 * (sample / 4) + 1);
        inside += u32::from(across * across + down * down <= middle * middle);
    }
    inside * 16
}

/// How dark a shadow is `from_edge` pixels inside its outer edge, from 0 to 256.
fn fade(from_edge: i64, blur: i64) -> u32 {
    let t = ((2 * from_edge + 1) * 256 / (4 * blur)).clamp(0, 256) as u32;
    t * t * (768 - 2 * t) >> 16
}

fn clip_rect(
    x: i32,
    y: i32,
    width: i32,
    height: i32,
    bounds_width: u32,
    bounds_height: u32,
) -> Option<(i64, i64, i64, i64)> {
    if width <= 0 || height <= 0 {
        return None;
    }
    let x0 = i64::from(x).max(0);
    let y0 = i64::from(y).max(0);
    let x1 = (i64::from(x) + i64::from(width)).min(i64::from(bounds_width));
    let y1 = (i64::from(y) + i64::from(height)).min(i64::from(bounds_height));
    (x0 < x1 && y0 < y1).then_some((x0, y0, x1, y1))
}

/// A rectangle on a canvas. The right and lower edges are not part of it.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct DirtyRegion {
    x0: i64,
    y0: i64,
    x1: i64,
    y1: i64,
}

impl DirtyRegion {
    pub const EMPTY: Self = Self {
        x0: 0,
        y0: 0,
        x1: 0,
        y1: 0,
    };

    fn new(x0: i64, y0: i64, x1: i64, y1: i64) -> Self {
        if x0 < x1 && y0 < y1 {
            Self { x0, y0, x1, y1 }
        } else {
            Self::EMPTY
        }
    }

    fn full(width: u32, height: u32) -> Self {
        Self::new(0, 0, i64::from(width), i64::from(height))
    }

    fn clipped(
        x: i32,
        y: i32,
        width: i32,
        height: i32,
        bounds_width: u32,
        bounds_height: u32,
    ) -> Self {
        clip_rect(x, y, width, height, bounds_width, bounds_height)
            .map(|(x0, y0, x1, y1)| Self::new(x0, y0, x1, y1))
            .unwrap_or(Self::EMPTY)
    }

    pub fn union(self, other: Self) -> Self {
        if self.is_empty() {
            return other;
        }
        if other.is_empty() {
            return self;
        }
        Self::new(
            self.x0.min(other.x0),
            self.y0.min(other.y0),
            self.x1.max(other.x1),
            self.y1.max(other.y1),
        )
    }

    pub fn intersect(self, other: Self) -> Self {
        Self::new(
            self.x0.max(other.x0),
            self.y0.max(other.y0),
            self.x1.min(other.x1),
            self.y1.min(other.y1),
        )
    }

    pub fn is_empty(self) -> bool {
        self.x0 >= self.x1 || self.y0 >= self.y1
    }

    fn contains(self, x: i64, y: i64) -> bool {
        x >= self.x0 && x < self.x1 && y >= self.y0 && y < self.y1
    }

    pub fn columns(self) -> core::ops::Range<usize> {
        self.x0 as usize..self.x1 as usize
    }

    pub fn rows(self) -> core::ops::Range<usize> {
        self.y0 as usize..self.y1 as usize
    }
}

/// A picture with 32 bits per pixel, and the part that changed since it was shown.
pub struct Canvas {
    format: GraphicsInfo,
    base: usize,
    dirty: Cell<DirtyRegion>,
    /// Set if programs draw with half as many pixels in each direction; their
    /// text then uses this font.
    large: Option<&'static font::LargeFont>,
}

impl Canvas {
    pub const EMPTY: Self = Self {
        format: GraphicsInfo::EMPTY,
        base: 0,
        dirty: Cell::new(DirtyRegion::EMPTY),
        large: None,
    };

    /// The whole picture counts as changed at first.
    ///
    /// # Safety
    /// `pitch * height` bytes at `base` must be writable, aligned to 4 bytes, and
    /// used only through this canvas or with volatile accesses.
    pub unsafe fn new(format: GraphicsInfo, base: usize) -> Self {
        Self {
            dirty: Cell::new(DirtyRegion::full(format.width, format.height)),
            format,
            base,
            large: None,
        }
    }

    /// A picture of which each pixel of a program covers 2x2, with sharp text.
    /// The drawing calls take program coordinates; all else here takes pixels.
    ///
    /// # Safety
    /// As for [`Canvas::new`].
    pub unsafe fn new_doubled(
        format: GraphicsInfo,
        base: usize,
        large: &'static font::LargeFont,
    ) -> Self {
        Self {
            large: Some(large),
            ..Self::new(format, base)
        }
    }

    /// Pixels of the picture per pixel of a program, in each direction.
    pub fn scale(&self) -> u32 {
        if self.large.is_some() {
            2
        } else {
            1
        }
    }

    /// The size of the picture as programs see it.
    pub fn program_format(&self) -> GraphicsInfo {
        let scale = self.scale();
        GraphicsInfo {
            width: self.format.width / scale,
            height: self.format.height / scale,
            pitch: self.format.pitch / scale,
            ..self.format
        }
    }

    pub fn format(&self) -> GraphicsInfo {
        self.format
    }

    pub fn base(&self) -> usize {
        self.base
    }

    fn offset(&self, x: usize, y: usize) -> usize {
        self.base + y * self.format.pitch as usize + x * 4
    }

    /// Changes a pixel without marking it. Returns `false` outside the picture.
    pub fn write_pixel(&self, x: u32, y: u32, color: u32) -> bool {
        if x >= self.format.width || y >= self.format.height {
            return false;
        }
        unsafe {
            core::ptr::write_volatile(self.offset(x as usize, y as usize) as *mut u32, color);
        }
        true
    }

    pub fn mark_dirty(&self, region: DirtyRegion) {
        self.dirty.set(self.dirty.get().union(region));
    }

    pub fn dirty_region(&self) -> DirtyRegion {
        self.dirty.get()
    }

    pub fn clear_dirty(&self) {
        self.dirty.set(DirtyRegion::EMPTY);
    }

    pub fn pixel(&self, x: u32, y: u32) -> Option<u32> {
        if x >= self.format.width || y >= self.format.height {
            return None;
        }
        let address = self.offset(x as usize, y as usize);
        Some(unsafe { core::ptr::read_volatile(address as *const u32) })
    }

    /// Returns the part of a rectangle that lies on this canvas.
    pub fn region(&self, x: i32, y: i32, width: i32, height: i32) -> DirtyRegion {
        DirtyRegion::clipped(x, y, width, height, self.format.width, self.format.height)
    }

    pub fn bounds(&self) -> DirtyRegion {
        DirtyRegion::full(self.format.width, self.format.height)
    }

    /// Fills a region returned by `region` or `bounds`, or a part of one.
    pub fn fill(&self, region: DirtyRegion, color: u32) {
        if region.is_empty() {
            return;
        }
        self.mark_dirty(region);
        for row in region.rows() {
            let start = self.offset(region.columns().start, row) as *mut u32;
            unsafe {
                core::slice::from_raw_parts_mut(start, region.columns().len()).fill(color);
            }
        }
    }

    /// The pixels of a row from `from` to `to`, which must be on the picture.
    fn span(&self, row: i64, from: i64, to: i64) -> &mut [u32] {
        let start = self.offset(from as usize, row as usize) as *mut u32;
        // SAFETY: As for `fill`; the caller keeps one span at a time.
        unsafe { core::slice::from_raw_parts_mut(start, (to - from) as usize) }
    }

    /// Fills a rectangle with smooth corners, only the upper two if `top_only`.
    pub fn fill_rounded(
        &self,
        clip: DirtyRegion,
        (x, y, width, height): (i32, i32, i32, i32),
        radius: i32,
        top_only: bool,
        color: u32,
    ) {
        let region = self.region(x, y, width, height).intersect(clip);
        if region.is_empty() {
            return;
        }
        self.mark_dirty(region);
        let (x, y, width, height) = (x as i64, y as i64, width as i64, height as i64);
        let radius = i64::from(radius).min(width / 2).min(height / 2).max(0);
        for row in region.y0..region.y1 {
            let line = if top_only { row - y } else { (row - y).min(y + height - 1 - row) };
            let pixels = self.span(row, region.x0, region.x1);
            if line >= radius {
                pixels.fill(color);
                continue;
            }
            for (column, pixel) in (region.x0..).zip(pixels) {
                let side = (column - x).min(x + width - 1 - column);
                *pixel = if side >= radius {
                    color
                } else {
                    blend(*pixel, color, corner_cover(side, line, radius))
                };
            }
        }
    }

    /// Mixes `color` into the picture around a rectangle, fading out within
    /// `blur` of its edges; further inside than that, it stays as it is, because
    /// the window casting the shadow covers it. `strength` is at most 255.
    pub fn shadow(
        &self,
        clip: DirtyRegion,
        (x, y, width, height): (i32, i32, i32, i32),
        blur: i32,
        strength: u32,
        color: u32,
    ) {
        if blur <= 0 || width <= 0 || height <= 0 {
            return;
        }
        let grow = |start: i32, length: i32| {
            (start.saturating_sub(blur), length.saturating_add(2 * blur))
        };
        let ((left, wide), (top, high)) = (grow(x, width), grow(y, height));
        let region = self.region(left, top, wide, high).intersect(clip);
        if region.is_empty() {
            return;
        }
        self.mark_dirty(region);
        let [left, top, wide, high] = [left, top, wide, high].map(i64::from);
        let blur = i64::from(blur);
        // The opposite edges add up, for narrow shadows.
        let side = |place: i64, start: i64, length: i64| {
            fade(place - start, blur) * fade(start + length - 1 - place, blur) >> 8
        };
        let inner = 2 * blur;
        let skip = (left + inner, left + wide - inner);
        for row in region.y0..region.y1 {
            let across = side(row, top, high);
            let covered = row >= top + inner && row < top + high - inner && skip.0 < skip.1;
            let parts = if covered {
                [(region.x0, skip.0.min(region.x1)), (skip.1.max(region.x0), region.x1)]
            } else {
                [(region.x0, region.x1), (0, 0)]
            };
            for (from, to) in parts.into_iter().filter(|&(from, to)| from < to) {
                for (column, pixel) in (from..).zip(self.span(row, from, to)) {
                    let part = across * side(column, left, wide) * strength >> 16;
                    *pixel = blend(*pixel, color, part);
                }
            }
        }
    }

    /// Draws one character without a background. Unknown characters are skipped.
    pub fn draw_glyph(&self, clip: DirtyRegion, x: i32, y: i32, character: u32, color: u32) {
        let scale = self.scale() as i32;
        let region = self
            .region(x, y, scale * font::WIDTH, scale * font::HEIGHT)
            .intersect(clip);
        let Some(index) = font::index(character) else {
            return;
        };
        if region.is_empty() {
            return;
        }
        self.mark_dirty(region);
        for row in region.y0..region.y1 {
            let line = (row - i64::from(y)) as usize;
            // The leftmost pixel in the highest bit.
            let bits = match self.large {
                Some(large) => {
                    let start = (index * 32 + line) * 2;
                    u16::from_be_bytes([large[start], large[start + 1]])
                }
                None => u16::from(font::glyph(character).map_or(0, |rows| rows[line])) << 8,
            };
            for column in region.x0..region.x1 {
                if bits & (0x8000 >> (column - i64::from(x))) != 0 {
                    self.write_pixel(column as u32, row as u32, color);
                }
            }
        }
    }

    /// Draws `stride` wide rows of palette numbers. `pixels` must reach to the
    /// end of the last row.
    pub fn draw_image(
        &self,
        area: (i32, i32, i32, i32),
        pixels: &[u8],
        stride: usize,
        palette: &[u32; 256],
    ) {
        self.draw_scaled(area, pixels, stride, palette, 1);
    }

    /// Draws an image with each of its pixels `scale` by `scale`, at its place
    /// and size multiplied by `scale`.
    fn draw_scaled(
        &self,
        (x, y, width, height): (i32, i32, i32, i32),
        pixels: &[u8],
        stride: usize,
        palette: &[u32; 256],
        scale: u32,
    ) {
        let at = |value: i32| value.saturating_mul(scale as i32);
        let (x, y) = (at(x), at(y));
        let region = self.region(x, y, at(width), at(height));
        if region.is_empty() {
            return;
        }
        self.mark_dirty(region);
        let scale = i64::from(scale);
        for row in region.y0..region.y1 {
            let start = ((row - i64::from(y)) / scale) as usize * stride;
            let target = self.offset(region.x0 as usize, row as usize) as *mut u32;
            let length = (region.x1 - region.x0) as usize;
            let target = unsafe { core::slice::from_raw_parts_mut(target, length) };
            let first = (region.x0 - i64::from(x)) as usize;
            if scale == 1 {
                let source = &pixels[start + first..start + first + length];
                for (target, &color) in target.iter_mut().zip(source) {
                    *target = palette[usize::from(color)];
                }
            } else {
                for (column, target) in target.iter_mut().enumerate() {
                    let color = pixels[start + (first + column) / scale as usize];
                    *target = palette[usize::from(color)];
                }
            }
        }
    }

    pub fn set_pixel_clipped(&self, clip: DirtyRegion, x: i32, y: i32, color: u32) {
        if clip.contains(i64::from(x), i64::from(y)) && self.write_pixel(x as u32, y as u32, color) {
            self.mark_dirty(self.region(x, y, 1, 1));
        }
    }

    /// Copies a region to the same place on another canvas of the same format.
    pub fn copy_to(&self, target: &Canvas, region: DirtyRegion) -> bool {
        if self.format != target.format {
            return false;
        }
        if region.is_empty() {
            return true;
        }
        if region.intersect(self.bounds()) != region
            || region.intersect(target.bounds()) != region
        {
            return false;
        }
        let width = region.columns().len() * 4;
        let height = region.rows().len();
        let source_start = self.offset(region.columns().start, region.rows().start) as usize;
        let destination_start = target.offset(region.columns().start, region.rows().start) as usize;
        let source_end = source_start + (height - 1) * self.format.pitch as usize + width;
        let destination_end = destination_start
            + (height - 1) * target.format.pitch as usize
            + width;
        let copy_rows = |rows: &mut dyn Iterator<Item = usize>| {
            for row in rows {
                unsafe {
                    core::ptr::copy(
                        self.offset(region.columns().start, row) as *const u8,
                        target.offset(region.columns().start, row) as *mut u8,
                        width,
                    );
                }
            }
        };
        if destination_start > source_start
            && source_start < destination_end
            && destination_start < source_end
        {
            let mut rows = region.rows().rev();
            copy_rows(&mut rows);
        } else {
            let mut rows = region.rows();
            copy_rows(&mut rows);
        }
        true
    }
}

#[cfg(test)]
mod tests {
    extern crate std;

    use super::*;
    use crate::runtime::tests::{set_running, Machine};
    use std::vec::Vec;

    fn canvas(width: u32, height: u32, pixels: &mut [u32]) -> Canvas {
        assert_eq!(pixels.len(), (width * height) as usize);
        let canvas =
            unsafe { Canvas::new(GraphicsInfo::rgb(width, height), pixels.as_mut_ptr() as usize) };
        assert_eq!(canvas.dirty_region(), canvas.bounds());
        canvas.clear_dirty();
        canvas
    }

    #[test]
    fn clips_rectangles_to_the_picture() {
        assert_eq!(clip_rect(-10, -20, 30, 40, 100, 100), Some((0, 0, 20, 20)));
        assert_eq!(clip_rect(90, 90, 20, 20, 100, 100), Some((90, 90, 100, 100)));
        assert_eq!(clip_rect(100, 0, 20, 20, 100, 100), None);
        assert_eq!(clip_rect(0, 0, 0, 20, 100, 100), None);
    }

    #[test]
    fn dirty_regions_clip_and_conservatively_union() {
        let first = DirtyRegion::clipped(-10, -20, 30, 40, 100, 100);
        assert_eq!(first, DirtyRegion::new(0, 0, 20, 20));
        let second = DirtyRegion::clipped(90, 90, 20, 20, 100, 100);
        assert_eq!(first.union(second), DirtyRegion::new(0, 0, 100, 100));
        assert!(DirtyRegion::clipped(100, 0, 20, 20, 100, 100).is_empty());
        assert!(DirtyRegion::clipped(i32::MAX, 0, 20, 20, 100, 100).is_empty());
    }

    #[test]
    fn canvas_tracks_clipped_writes_and_ignores_out_of_bounds_pixels() {
        let mut pixels = [0u32; 16];
        let canvas = canvas(4, 4, &mut pixels);
        canvas.set_pixel_clipped(canvas.bounds(), 4, 0, 1);
        assert!(canvas.dirty_region().is_empty());
        canvas.fill(canvas.region(-1, -1, 3, 3), 0x1234);
        assert_eq!(canvas.dirty_region(), DirtyRegion::new(0, 0, 2, 2));
        canvas.clear_dirty();
        canvas.set_pixel_clipped(canvas.bounds(), 3, 3, 0x5678);
        assert_eq!(canvas.dirty_region(), DirtyRegion::new(3, 3, 4, 4));
        assert_eq!(canvas.pixel(1, 1), Some(0x1234));
        assert_eq!(canvas.pixel(4, 0), None);
    }

    #[test]
    fn canvas_copy_validates_regions() {
        let mut pixels = [0u32; 16];
        let canvas = canvas(4, 4, &mut pixels);
        canvas.fill(canvas.bounds(), 7);
        let before = pixels;
        let outside = DirtyRegion {
            x0: 4,
            y0: 0,
            x1: 5,
            y1: 1,
        };
        assert!(!canvas.copy_to(&canvas, outside));
        assert_eq!(pixels, before);
        assert!(canvas.copy_to(&canvas, DirtyRegion::EMPTY));
        let mut small_pixels = [0u32; 1];
        let small = unsafe {
            Canvas::new(GraphicsInfo::rgb(1, 1), small_pixels.as_mut_ptr() as usize)
        };
        assert!(!canvas.copy_to(&small, canvas.bounds()));
        assert_eq!(small_pixels, [0]);
    }

    #[test]
    fn canvas_copy_preserves_source_when_destination_overlaps_forward() {
        let mut pixels = [1u32, 2, 3, 4];
        let format = GraphicsInfo::rgb(1, 2);
        let source = unsafe { Canvas::new(format, pixels.as_mut_ptr() as usize) };
        assert!(source.copy_to(&source, source.bounds()));
        let target = unsafe { Canvas::new(format, pixels.as_mut_ptr().cast::<u8>().add(4) as usize) };
        assert!(source.copy_to(&target, source.bounds()));
        assert_eq!(pixels, [1, 1, 2, 4]);
    }

    #[test]
    fn clips_fills_and_glyphs_to_a_region() {
        let mut pixels = [0u32; 240];
        let canvas = canvas(12, 20, &mut pixels);
        let clip = canvas.region(2, 4, 4, 6);

        canvas.draw_glyph(clip, 0, 0, b'H'.into(), 7);
        let rows = font::glyph(b'H'.into()).unwrap();
        for y in 0..20u32 {
            for x in 0..12u32 {
                let inside = (2..6).contains(&x) && (4..10).contains(&y);
                let lit = inside && rows[y as usize] & (0x80 >> x) != 0;
                assert_eq!(canvas.pixel(x, y), Some(if lit { 7 } else { 0 }), "{x},{y}");
            }
        }
        assert_eq!(canvas.dirty_region(), clip);

        canvas.fill(canvas.region(-5, 8, 100, 100).intersect(clip), 9);
        assert_eq!(canvas.pixel(2, 8), Some(9));
        assert_eq!(canvas.pixel(5, 9), Some(9));
        assert_eq!(canvas.pixel(6, 8), Some(0));
        assert_eq!(canvas.pixel(2, 10), Some(0));

        // Off-screen and unknown characters must not touch memory.
        canvas.draw_glyph(canvas.bounds(), -100, i32::MAX, b'H'.into(), 1);
        canvas.draw_glyph(canvas.bounds(), 0, 0, u32::MAX, 1);
        assert_eq!(canvas.pixel(0, 0), Some(0));
    }

    #[test]
    fn a_doubled_picture_takes_coordinates_of_the_program() {
        static LARGE: font::LargeFont = *include_bytes!("../assets/spleen-16x32.dat");
        let mut pixels = [0u32; 40 * 40];
        let format = GraphicsInfo::rgb(40, 40);
        // SAFETY: The array holds 40x40 pixels and lives longer than the canvas.
        let canvas =
            unsafe { Canvas::new_doubled(format, pixels.as_mut_ptr() as usize, &LARGE) };
        assert_eq!((canvas.program_format().width, canvas.program_format().height), (20, 20));
        set_running(Some(0), &encode(&[[DRAW_RECT, 1, 2, 3, 1, 5], [DRAW_PIXEL, 9, 9, 0, 0, 6]]));
        assert_eq!(draw::<Machine>(&canvas, 0, 2), 1);
        assert_eq!([canvas.pixel(2, 4), canvas.pixel(7, 5)], [Some(5), Some(5)]);
        assert_eq!([canvas.pixel(1, 4), canvas.pixel(8, 4), canvas.pixel(2, 6)], [Some(0); 3]);
        assert_eq!([canvas.pixel(18, 18), canvas.pixel(19, 19)], [Some(6), Some(6)]);

        // Characters are 16x32 pixels of the large font.
        canvas.fill(canvas.bounds(), 0);
        set_running(Some(0), &encode(&[[DRAW_GLYPH, 1, 1, b'A'.into(), 0, 7]]));
        assert_eq!(draw::<Machine>(&canvas, 0, 1), 1);
        let start = font::index(b'A'.into()).unwrap() * 64;
        for row in 0..32 {
            let bits = u16::from_be_bytes([LARGE[start + 2 * row], LARGE[start + 2 * row + 1]]);
            for column in 0..16 {
                let lit = bits & (0x8000 >> column) != 0;
                let pixel = canvas.pixel(2 + column, 2 + row as u32);
                assert_eq!(pixel, Some(if lit { 7 } else { 0 }), "{column},{row}");
            }
        }

        canvas.fill(canvas.bounds(), 0);
        let mut palette = [0; 256];
        palette[1] = 11;
        palette[2] = 22;
        canvas.draw_scaled((1, 0, 2, 1), &[1, 2], 2, &palette, 2);
        assert_eq!([canvas.pixel(2, 0), canvas.pixel(3, 1), canvas.pixel(4, 0)], [Some(11), Some(11), Some(22)]);
        assert_eq!([canvas.pixel(1, 0), canvas.pixel(2, 2)], [Some(0), Some(0)]);
    }

    #[test]
    fn smooths_corners_and_fades_shadows() {
        let mut pixels = [0u32; 40 * 40];
        let canvas = canvas(40, 40, &mut pixels);
        let clip = canvas.bounds();
        canvas.fill_rounded(clip, (10, 10, 20, 20), 6, true, 0x00ff_ff00);
        assert_eq!(canvas.pixel(10, 10), Some(0));
        let edge = canvas.pixel(11, 11).unwrap() >> 8 & 0xff;
        assert!((1..255).contains(&edge), "{edge}");
        assert_eq!(canvas.pixel(20, 10), Some(0x00ff_ff00));
        assert_eq!(canvas.pixel(29, 29), Some(0x00ff_ff00), "only the upper corners");

        // Around a white rectangle, a black shadow darkens a white picture.
        canvas.fill(clip, 0x00ff_ffff);
        canvas.shadow(clip, (12, 12, 16, 16), 4, 255, 0);
        let gray = |x, y| canvas.pixel(x, y).unwrap() & 0xff;
        assert_eq!([gray(20, 7), gray(33, 20)], [0xff, 0xff]);
        assert!(gray(20, 8) > gray(20, 11) && gray(20, 11) > gray(20, 13));
        assert_eq!([gray(20, 20), gray(17, 20)], [0xff, 0xff], "inside stays");
        assert_eq!(gray(8, 20), gray(31, 20));
    }

    #[test]
    fn draws_the_visible_part_of_an_image() {
        let mut pixels = [0u32; 12];
        let canvas = canvas(4, 3, &mut pixels);
        let mut palette = [0; 256];
        for (index, color) in palette.iter_mut().enumerate() {
            *color = index as u32 * 10;
        }
        // Three columns and rows of an image that is four wide.
        let image = [1, 2, 3, 99, 4, 5, 6, 99, 7, 8, 9];
        canvas.draw_image((-1, 1, 3, 3), &image, 4, &palette);
        assert_eq!(canvas.dirty_region(), DirtyRegion::new(0, 1, 2, 3));
        canvas.draw_image((4, 0, 3, 3), &image, 4, &palette);
        assert_eq!(pixels, [0, 0, 0, 0, 20, 30, 0, 0, 50, 60, 0, 0]);
    }

    fn encode(commands: &[[u32; 6]]) -> Vec<u8> {
        commands.iter().flatten().flat_map(|word| word.to_ne_bytes()).collect()
    }

    #[test]
    fn programs_draw_lists_longer_than_one_batch() {
        let mut pixels = [0u32; 64];
        let canvas = canvas(64, 1, &mut pixels);
        let mut commands: Vec<_> = (0..40).map(|x| [DRAW_PIXEL, x, 0, 0, 0, x + 1]).collect();
        // The clip region stays in force across batches.
        commands[0] = [DRAW_CLIP, 0, 0, 39, 1, 0];
        set_running(Some(0), &encode(&commands));
        assert_eq!(draw::<Machine>(&canvas, 0, 40), 1);
        assert_eq!([canvas.pixel(0, 0), canvas.pixel(38, 0)], [Some(0), Some(39)]);
        assert_eq!(canvas.pixel(39, 0), Some(0));
    }

    #[test]
    fn nothing_is_drawn_if_one_command_is_bad() {
        let mut pixels = [0u32; 64];
        let canvas = canvas(64, 1, &mut pixels);
        let mut commands = std::vec![[DRAW_RECT, 0, 0, 64, 1, 5]; 40];
        commands[39][0] = DRAW_ROUNDED | 1 << 17;
        set_running(Some(0), &encode(&commands));
        assert_eq!(draw::<Machine>(&canvas, 0, 40), 0);
        assert_eq!(draw::<Machine>(&canvas, 0, 41), 0, "the last one is not readable");
        assert_eq!(draw::<Machine>(&canvas, 0, 257), 0);
        assert_eq!(draw::<Machine>(&canvas, u64::MAX, 1), 0);
        assert!(canvas.dirty_region().is_empty());
        assert_eq!(draw::<Machine>(&canvas, 0, 39), 1);
        assert_eq!(canvas.pixel(63, 0), Some(5));
    }
}
