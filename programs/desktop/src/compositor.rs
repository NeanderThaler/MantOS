use mantos_sdk as sdk;

use crate::font;
use crate::session_manager::{WindowSnapshot, MAX_WINDOWS};
use crate::terminal_screen::TerminalScreen;

pub const MAX_WINDOW_COMMANDS: usize = 256;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Rect {
    pub x: i32,
    pub y: i32,
    pub width: i32,
    pub height: i32,
}

impl Rect {
    pub const EMPTY: Self = Self {
        x: 0,
        y: 0,
        width: 0,
        height: 0,
    };

    pub const fn new(x: i32, y: i32, width: i32, height: i32) -> Self {
        Self {
            x,
            y,
            width,
            height,
        }
    }

    pub fn full(width: u32, height: u32) -> Self {
        Self::new(0, 0, width as i32, height as i32)
    }

    pub fn intersect(self, other: Self) -> Option<Self> {
        if self.width <= 0
            || self.height <= 0
            || other.width <= 0
            || other.height <= 0
        {
            return None;
        }
        let x0 = i64::from(self.x).max(i64::from(other.x));
        let y0 = i64::from(self.y).max(i64::from(other.y));
        let x1 = (i64::from(self.x) + i64::from(self.width))
            .min(i64::from(other.x) + i64::from(other.width));
        let y1 = (i64::from(self.y) + i64::from(self.height))
            .min(i64::from(other.y) + i64::from(other.height));
        if x0 >= x1 || y0 >= y1 {
            return None;
        }
        Some(Self::new(
            x0 as i32,
            y0 as i32,
            (x1 - x0) as i32,
            (y1 - y0) as i32,
        ))
    }

    pub fn union(self, other: Self) -> Self {
        if self.width <= 0 || self.height <= 0 {
            return other;
        }
        if other.width <= 0 || other.height <= 0 {
            return self;
        }
        let x0 = i64::from(self.x).min(i64::from(other.x));
        let y0 = i64::from(self.y).min(i64::from(other.y));
        let x1 = (i64::from(self.x) + i64::from(self.width)).max(
            i64::from(other.x) + i64::from(other.width),
        );
        let y1 = (i64::from(self.y) + i64::from(self.height)).max(
            i64::from(other.y) + i64::from(other.height),
        );
        Self::new(
            x0 as i32,
            y0 as i32,
            (x1 - x0) as i32,
            (y1 - y0) as i32,
        )
    }

    pub fn contains(self, x: i64, y: i64) -> bool {
        self.width > 0
            && self.height > 0
            && x >= i64::from(self.x)
            && y >= i64::from(self.y)
            && x < i64::from(self.x) + i64::from(self.width)
            && y < i64::from(self.y) + i64::from(self.height)
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct DirtyRegion {
    bounds: Option<Rect>,
}

impl DirtyRegion {
    pub const EMPTY: Self = Self { bounds: None };

    pub fn from_rect(rect: Rect) -> Self {
        if rect.width > 0 && rect.height > 0 {
            Self { bounds: Some(rect) }
        } else {
            Self::EMPTY
        }
    }

    pub fn mark(&mut self, rect: Rect) {
        if rect.width <= 0 || rect.height <= 0 {
            return;
        }
        self.bounds = Some(match self.bounds {
            Some(bounds) => bounds.union(rect),
            None => rect,
        });
    }

    pub fn clear(&mut self) {
        self.bounds = None;
    }

    pub fn is_empty(&self) -> bool {
        self.bounds.is_none()
    }

    pub fn bounds(&self) -> Option<Rect> {
        self.bounds
    }
}

pub trait DrawTarget {
    fn graphics_info(&self) -> sdk::GraphicsInfo;
    fn set_clip(&mut self, _clip: Option<Rect>) {}
    fn width(&self) -> u32;
    fn height(&self) -> u32;
    fn rgb(&self, red: u8, green: u8, blue: u8) -> u32;
    fn fill_rect(&mut self, x: i32, y: i32, width: i32, height: i32, color: u32);
    fn set_pixel(&mut self, x: u32, y: u32, color: u32);
}

#[derive(Clone, Copy)]
pub struct WindowBuffer {
    id: u32,
    info: sdk::GraphicsInfo,
    clip: Rect,
    focused: bool,
    valid: bool,
    commands: [sdk::DrawCommand; MAX_WINDOW_COMMANDS],
    len: usize,
    overflow: bool,
    dirty: DirtyRegion,
}

impl WindowBuffer {
    pub const EMPTY: Self = Self {
        id: 0,
        info: sdk::GraphicsInfo::EMPTY,
        clip: Rect::EMPTY,
        focused: false,
        valid: false,
        commands: [sdk::DrawCommand::pixel(0, 0, 0); MAX_WINDOW_COMMANDS],
        len: 0,
        overflow: false,
        dirty: DirtyRegion::EMPTY,
    };

    pub fn prepare(
        &mut self,
        id: u32,
        info: sdk::GraphicsInfo,
        clip: Rect,
        focused: bool,
    ) {
        let format_changed = self.info.width != info.width
            || self.info.height != info.height
            || self.info.pitch != info.pitch
            || self.info.red_mask != info.red_mask
            || self.info.green_mask != info.green_mask
            || self.info.blue_mask != info.blue_mask
            || self.info.red_shift != info.red_shift
            || self.info.green_shift != info.green_shift
            || self.info.blue_shift != info.blue_shift;
        if !self.valid
            || self.id != id
            || self.clip != clip
            || self.focused != focused
            || format_changed
        {
            self.id = id;
            self.clip = clip;
            self.focused = focused;
            self.valid = true;
            self.reset();
        }
        self.info = info;
    }

    fn reset(&mut self) {
        self.len = 0;
        self.overflow = false;
        self.dirty = DirtyRegion::from_rect(self.clip);
    }

    pub fn invalidate(&mut self) {
        if self.valid {
            self.len = 0;
            self.overflow = false;
            self.dirty = DirtyRegion::from_rect(self.clip);
        }
    }

    pub fn needs_render(&self) -> bool {
        !self.valid || (!self.overflow && !self.dirty.is_empty())
    }

    pub fn mark_clean(&mut self) {
        self.dirty.clear();
    }

    pub fn overflow(&self) -> bool {
        self.overflow
    }

    pub fn dirty_region(&self) -> DirtyRegion {
        self.dirty
    }

    fn screen_rect(&self) -> Rect {
        Rect::full(self.info.width, self.info.height)
    }

    fn push(&mut self, command: sdk::DrawCommand) -> bool {
        if self.overflow {
            return false;
        }
        if self.len == MAX_WINDOW_COMMANDS {
            self.overflow = true;
            self.dirty = DirtyRegion::from_rect(self.clip);
            return false;
        }
        self.commands[self.len] = command;
        self.len += 1;
        true
    }

    pub fn replay<T: DrawTarget>(&mut self, target: &mut T) -> bool {
        if !self.valid || self.overflow {
            return false;
        }
        for command in &self.commands[..self.len] {
            if command.kind == sdk::DrawCommand::RECT {
                target.fill_rect(
                    command.x,
                    command.y,
                    command.width,
                    command.height,
                    command.color,
                );
            } else if command.x >= 0 && command.y >= 0 {
                target.set_pixel(command.x as u32, command.y as u32, command.color);
            }
        }
        true
    }
}

impl DrawTarget for WindowBuffer {
    fn graphics_info(&self) -> sdk::GraphicsInfo {
        self.info
    }

    fn width(&self) -> u32 {
        self.info.width
    }

    fn height(&self) -> u32 {
        self.info.height
    }

    fn rgb(&self, red: u8, green: u8, blue: u8) -> u32 {
        self.info.rgb(red, green, blue)
    }

    fn fill_rect(&mut self, x: i32, y: i32, width: i32, height: i32, color: u32) {
        let Some(rect) = Rect::new(x, y, width, height)
            .intersect(self.clip)
            .and_then(|rect| rect.intersect(self.screen_rect()))
        else {
            return;
        };
        self.push(sdk::DrawCommand::rect(rect.x, rect.y, rect.width, rect.height, color));
        self.dirty.mark(rect);
    }

    fn set_pixel(&mut self, x: u32, y: u32, color: u32) {
        if x >= self.width()
            || y >= self.height()
            || !self.clip.contains(i64::from(x), i64::from(y))
        {
            return;
        }
        self.push(sdk::DrawCommand::pixel(x as i32, y as i32, color));
        self.dirty.mark(Rect::new(x as i32, y as i32, 1, 1));
    }
}

const TITLE_HEIGHT: i32 = 32;
const CLOSE_SIZE: i32 = 20;
const RESIZE_SIZE: i32 = 20;

fn draw_desktop<T: DrawTarget>(canvas: &mut T) {
    let width = canvas.width() as i32;
    let height = canvas.height() as i32;
    canvas.fill_rect(0, 0, width, height, canvas.rgb(18, 28, 45));
    for x in (0..width).step_by(120) {
        canvas.fill_rect(x, 0, 1, height, canvas.rgb(30, 45, 65));
    }
    for y in (0..height).step_by(120) {
        canvas.fill_rect(0, y, width, 1, canvas.rgb(30, 45, 65));
    }
}

fn fill_clipped<T: DrawTarget>(
    canvas: &mut T,
    x: i32,
    y: i32,
    width: i32,
    height: i32,
    clip: Rect,
    color: u32,
) {
    if let Some(rect) = Rect::new(x, y, width, height).intersect(clip) {
        canvas.fill_rect(rect.x, rect.y, rect.width, rect.height, color);
    }
}

fn draw_text<T: DrawTarget>(canvas: &mut T, x: i32, y: i32, text: &str, color: u32, scale: i32) {
    for (index, byte) in text.bytes().enumerate() {
        let glyph = font::glyph(byte);
        let origin_x = x + index as i32 * 6 * scale;
        for row in 0..7 {
            for column in 0..5 {
                if glyph[row] & (1 << (4 - column)) != 0 {
                    canvas.fill_rect(
                        origin_x + column as i32 * scale,
                        y + row as i32 * scale,
                        scale,
                        scale,
                        color,
                    );
                }
            }
        }
    }
}

fn close_rect(window: &crate::session_manager::Window) -> Rect {
    Rect::new(
        window.x + window.width - CLOSE_SIZE - 6,
        window.y + 6,
        CLOSE_SIZE,
        CLOSE_SIZE,
    )
}

fn resize_rect(window: &crate::session_manager::Window) -> Rect {
    Rect::new(
        window.x + window.width - RESIZE_SIZE,
        window.y + window.height - RESIZE_SIZE,
        RESIZE_SIZE,
        RESIZE_SIZE,
    )
}

fn draw_window<T: DrawTarget>(
    canvas: &mut T,
    window: &crate::session_manager::Window,
    focused: bool,
    screen: &TerminalScreen,
) {
    let title = if focused {
        canvas.rgb(70, 130, 190)
    } else {
        canvas.rgb(45, 65, 90)
    };
    let border = if focused {
        canvas.rgb(100, 180, 230)
    } else {
        canvas.rgb(35, 50, 70)
    };
    canvas.fill_rect(window.x, window.y, window.width, window.height, canvas.rgb(8, 12, 18));
    canvas.fill_rect(window.x, window.y, window.width, TITLE_HEIGHT, title);
    canvas.fill_rect(window.x, window.y, window.width, 2, border);
    canvas.fill_rect(window.x, window.y + window.height - 2, window.width, 2, border);
    canvas.fill_rect(window.x, window.y, 2, window.height, border);
    canvas.fill_rect(window.x + window.width - 2, window.y, 2, window.height, border);
    draw_text(canvas, window.x + 10, window.y + 9, "SHELL", canvas.rgb(255, 255, 255), 2);

    let close = close_rect(window);
    canvas.fill_rect(close.x, close.y, close.width, close.height, canvas.rgb(180, 65, 75));
    draw_text(canvas, close.x + 5, close.y + 3, "X", canvas.rgb(255, 255, 255), 2);

    let body = Rect::new(
        window.x + 8,
        window.y + TITLE_HEIGHT + 8,
        window.width - 16,
        window.height - TITLE_HEIGHT - 16,
    );
    for row in 0..crate::terminal_screen::ROWS {
        for column in 0..crate::terminal_screen::COLUMNS {
            let byte = screen.cells()[row * crate::terminal_screen::COLUMNS + column];
            if byte == b' ' {
                continue;
            }
            let glyph = font::glyph(byte);
            let origin_x = body.x + column as i32 * 12;
            let origin_y = body.y + row as i32 * 14;
            for glyph_row in 0..7 {
                for glyph_column in 0..5 {
                    if glyph[glyph_row] & (1 << (4 - glyph_column)) != 0 {
                        fill_clipped(
                            canvas,
                            origin_x + glyph_column as i32 * 2,
                            origin_y + glyph_row as i32 * 2,
                            2,
                            2,
                            body,
                            canvas.rgb(220, 230, 235),
                        );
                    }
                }
            }
        }
    }

    let resize = resize_rect(window);
    canvas.fill_rect(resize.x, resize.y, resize.width, resize.height, border);
    for offset in 0..12 {
        canvas.set_pixel((resize.x + offset) as u32, (resize.y + 19) as u32, canvas.rgb(220, 230, 235));
        canvas.set_pixel((resize.x + 19) as u32, (resize.y + offset) as u32, canvas.rgb(220, 230, 235));
    }
}

fn draw_taskbar<T: DrawTarget>(canvas: &mut T) {
    let width = canvas.width() as i32;
    let height = canvas.height() as i32;
    let y = height - crate::session_manager::TASKBAR_HEIGHT;
    canvas.fill_rect(0, y, width, crate::session_manager::TASKBAR_HEIGHT, canvas.rgb(25, 35, 50));
    canvas.fill_rect(0, y, width, 2, canvas.rgb(70, 100, 130));
    for (index, label) in ["SHELL", "HELLO"].iter().enumerate() {
        let x = index as i32 * 160;
        canvas.fill_rect(x + 4, y + 6, 152, 34, canvas.rgb(45, 65, 90));
        draw_text(canvas, x + 18, y + 15, label, canvas.rgb(240, 240, 240), 2);
    }
}

pub struct Compositor {
    buffers: [WindowBuffer; MAX_WINDOWS],
    full_dirty: bool,
}

impl Compositor {
    pub const fn new() -> Self {
        Self {
            buffers: [WindowBuffer::EMPTY; MAX_WINDOWS],
            full_dirty: true,
        }
    }

    pub fn invalidate_all(&mut self) {
        self.full_dirty = true;
        for buffer in &mut self.buffers {
            buffer.invalidate();
        }
    }

    pub fn invalidate_terminal(&mut self, id: u64) {
        if id == 0 || id > MAX_WINDOWS as u64 {
            return;
        }
        self.buffers[(id - 1) as usize].invalidate();
    }

    pub fn dirty_region(
        &self,
        snapshot: &WindowSnapshot,
        width: u32,
        height: u32,
    ) -> Option<Rect> {
        if self.full_dirty {
            return Some(Rect::full(width, height));
        }
        let mut dirty = DirtyRegion::EMPTY;
        let screen = Rect::full(width, height);
        for window in snapshot.windows[..snapshot.len]
            .iter()
            .filter(|window| window.visible)
        {
            let index = (window.terminal_id as usize)
                .saturating_sub(1)
                .min(MAX_WINDOWS - 1);
            if let Some(rect) = self.buffers[index]
                .dirty_region()
                .bounds()
                .and_then(|rect| rect.intersect(screen))
            {
                dirty.mark(rect);
            }
        }
        dirty.bounds()
    }

    pub fn render<T: DrawTarget>(
        &mut self,
        canvas: &mut T,
        snapshot: WindowSnapshot,
        screens: &[TerminalScreen; MAX_WINDOWS],
        region: Option<Rect>,
    ) {
        let Some(region) = region else {
            return;
        };
        canvas.set_clip(Some(region));
        draw_desktop(canvas);
        for window in snapshot.windows[..snapshot.len]
            .iter()
            .filter(|window| window.visible)
        {
            let index = (window.terminal_id as usize)
                .saturating_sub(1)
                .min(MAX_WINDOWS - 1);
            let focused = window.id == snapshot.focused_id;
            let buffer = &mut self.buffers[index];
            buffer.prepare(
                window.id,
                canvas.graphics_info(),
                Rect::new(window.x, window.y, window.width, window.height),
                focused,
            );
            if buffer.needs_render() {
                draw_window(buffer, window, focused, &screens[index]);
            }
            if buffer.overflow() || !buffer.replay(canvas) {
                draw_window(canvas, window, focused, &screens[index]);
            }
            if region.intersect(buffer.clip) == Some(buffer.clip) {
                buffer.mark_clean();
            }
        }
        draw_taskbar(canvas);
        canvas.set_clip(None);
        self.full_dirty = false;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn info() -> sdk::GraphicsInfo {
        let mut info = sdk::GraphicsInfo::EMPTY;
        info.width = 20;
        info.height = 20;
        info.pitch = 80;
        info.red_mask = 0x00ff0000;
        info.red_shift = 16;
        info.green_mask = 0x0000ff00;
        info.green_shift = 8;
        info.blue_mask = 0x000000ff;
        info
    }

    struct RecordingTarget {
        commands: [sdk::DrawCommand; 8],
        len: usize,
    }

    impl RecordingTarget {
        fn new() -> Self {
            Self {
                commands: [sdk::DrawCommand::pixel(0, 0, 0); 8],
                len: 0,
            }
        }

        fn push(&mut self, command: sdk::DrawCommand) {
            self.commands[self.len] = command;
            self.len += 1;
        }
    }

    impl DrawTarget for RecordingTarget {
        fn graphics_info(&self) -> sdk::GraphicsInfo {
            info()
        }

        fn width(&self) -> u32 {
            20
        }

        fn height(&self) -> u32 {
            20
        }

        fn rgb(&self, red: u8, green: u8, blue: u8) -> u32 {
            info().rgb(red, green, blue)
        }

        fn fill_rect(&mut self, x: i32, y: i32, width: i32, height: i32, color: u32) {
            self.push(sdk::DrawCommand::rect(x, y, width, height, color));
        }

        fn set_pixel(&mut self, x: u32, y: u32, color: u32) {
            self.push(sdk::DrawCommand::pixel(x as i32, y as i32, color));
        }
    }

    #[test]
    fn rectangles_clip_without_overflowing() {
        let bounds = Rect::new(0, 0, 4, 4);
        assert_eq!(
            Rect::new(-2, -2, 5, 5).intersect(bounds),
            Some(Rect::new(0, 0, 3, 3))
        );
        assert_eq!(Rect::new(4, 0, 2, 2).intersect(bounds), None);
        assert_eq!(
            Rect::new(i32::MAX, 0, 20, 20).intersect(bounds),
            None
        );
    }

    #[test]
    fn dirty_regions_union_and_clear_conservatively() {
        let mut dirty = DirtyRegion::EMPTY;
        dirty.mark(Rect::new(1, 2, 3, 4));
        dirty.mark(Rect::new(10, 11, 2, 2));
        assert_eq!(dirty.bounds(), Some(Rect::new(1, 2, 11, 11)));
        dirty.clear();
        assert!(dirty.is_empty());
    }

    #[test]
    fn window_buffers_clip_replay_and_invalidate() {
        let mut buffer = WindowBuffer::EMPTY;
        buffer.prepare(7, info(), Rect::new(2, 2, 3, 3), false);
        buffer.fill_rect(0, 0, 10, 10, 0x1234);
        buffer.set_pixel(1, 1, 0x5678);
        buffer.set_pixel(2, 2, 0x5678);
        assert_eq!(buffer.commands[0].x, 2);
        assert_eq!(buffer.commands[0].width, 3);
        assert_eq!(buffer.len, 2);
        let mut target = RecordingTarget::new();
        assert!(buffer.replay(&mut target));
        assert_eq!(target.len, 2);
        assert!(!buffer.dirty_region().is_empty());
        buffer.mark_clean();
        assert!(buffer.dirty_region().is_empty());
        assert!(!buffer.needs_render());
        buffer.invalidate();
        assert!(buffer.needs_render());
    }

    #[test]
    fn window_buffer_overflow_is_bounded() {
        let mut buffer = WindowBuffer::EMPTY;
        buffer.prepare(1, info(), Rect::new(0, 0, 20, 20), false);
        for _ in 0..=MAX_WINDOW_COMMANDS {
            buffer.fill_rect(0, 0, 1, 1, 0x1234);
        }
        assert!(buffer.overflow());
        assert_eq!(buffer.commands.len(), MAX_WINDOW_COMMANDS);
        assert!(!buffer.replay(&mut RecordingTarget::new()));
    }
}
