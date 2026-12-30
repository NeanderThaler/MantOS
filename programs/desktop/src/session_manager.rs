//! Position, order and visibility of the shell windows.

use crate::geometry::Rect;

pub const MAX_WINDOWS: usize = 4;
pub const TITLE_HEIGHT: i32 = 38;
/// The width of each of the three title bar buttons.
pub const TITLE_BUTTON: i32 = 44;
/// The corner of a window that resizes it.
const RESIZE_GRIP: i32 = 32;
pub const GUI_MIN_WIDTH: i32 = 384;
pub const GUI_MIN_HEIGHT: i32 = 480;
const GUI_DEFAULT_HEIGHT: i32 = 520;
/// Space around the text of a terminal window.
pub const TEXT_X: i32 = 14;
pub const TEXT_Y: i32 = 48;
const TEXT_RIGHT: i32 = 14;
const TEXT_BOTTOM: i32 = 12;
/// The shadow of a window fades out this far around it, shifted down.
pub const SHADOW_BLUR: i32 = 12;
pub const SHADOW_DROP: i32 = 5;

/// Returns a rectangle together with the shadow it casts.
pub fn shadow_bounds(rect: Rect) -> Rect {
    if rect.is_empty() {
        return rect;
    }
    let Rect { x, y, width, height } = rect;
    Rect::new(
        x - SHADOW_BLUR,
        y - SHADOW_BLUR + SHADOW_DROP,
        width + 2 * SHADOW_BLUR,
        height + 2 * SHADOW_BLUR,
    )
}

const MIN_WIDTH: i32 = 384;
const MIN_HEIGHT: i32 = 200;
const DEFAULT_COLUMNS: i32 = 80;
const DEFAULT_ROWS: i32 = 25;
const LAYOUT_GAP: i32 = 12;
const SNAP_DISTANCE: i32 = 4;
const DRAG_THRESHOLD: i32 = 4;

/// Returns the window size for a number of text columns and rows.
pub const fn window_size(columns: i32, rows: i32) -> (i32, i32) {
    (
        columns * crate::canvas::CHARACTER_WIDTH + TEXT_X + TEXT_RIGHT,
        rows * crate::canvas::LINE_HEIGHT + TEXT_Y + TEXT_BOTTOM,
    )
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum WindowKind {
    Terminal,
    Calculator,
    Notepad,
    FileExplorer,
    Wifi,
    TaskManager,
    ControlPanel,
}

impl WindowKind {
    pub const fn is_gui(self) -> bool {
        matches!(
            self,
            Self::Calculator
                | Self::Notepad
                | Self::FileExplorer
                | Self::Wifi
                | Self::TaskManager
                | Self::ControlPanel
        )
    }

    pub const fn needs_large_gui(self) -> bool {
        matches!(
            self,
            Self::Notepad | Self::FileExplorer | Self::Wifi | Self::TaskManager | Self::ControlPanel
        )
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Window {
    /// The terminal number, 1 to 4. It is also the window's IPC identifier.
    pub id: u64,
    pub pid: u32,
    pub kind: WindowKind,
    pub rect: Rect,
    /// Where the window returns to after filling the screen or a half of it.
    pub restore: Option<Rect>,
    pub hidden: bool,
}

impl Window {
    const EMPTY: Self = Self {
        id: 0,
        pid: 0,
        kind: WindowKind::Terminal,
        rect: Rect::EMPTY,
        restore: None,
        hidden: false,
    };

    /// The window with its shadow.
    pub fn outer(&self) -> Rect {
        shadow_bounds(self.rect)
    }

    pub fn columns(&self) -> usize {
        ((self.rect.width - TEXT_X - TEXT_RIGHT) / crate::canvas::CHARACTER_WIDTH).max(1) as usize
    }

    pub fn rows(&self) -> usize {
        ((self.rect.height - TEXT_Y - TEXT_BOTTOM) / crate::canvas::LINE_HEIGHT).max(1) as usize
    }

    /// Returns the text row nearest to a point, and the nearest gap between two
    /// characters in it.
    pub fn text_position(&self, x: i32, y: i32) -> (usize, usize) {
        let width = crate::canvas::CHARACTER_WIDTH;
        let row = (y - self.rect.y - TEXT_Y) / crate::canvas::LINE_HEIGHT;
        let column = (x - self.rect.x - TEXT_X + width / 2) / width;
        (
            (row.max(0) as usize).min(self.rows() - 1),
            (column.max(0) as usize).min(self.columns()),
        )
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Layout {
    Cascade,
    Grid,
    Main,
}

pub const LAYOUTS: [Layout; 3] = [Layout::Cascade, Layout::Grid, Layout::Main];

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum Drag {
    None,
    Move {
        id: u64,
        offset_x: i32,
        offset_y: i32,
        start: Option<(i32, i32)>,
    },
    Resize {
        id: u64,
        offset_x: i32,
        offset_y: i32,
    },
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Press {
    Outside,
    Inside,
    /// On the text of this window.
    Text(u64),
    /// The window was removed; its shell still has to be ended.
    Close(Window),
}

pub struct WindowManager {
    /// From back to front.
    windows: [Window; MAX_WINDOWS],
    len: usize,
    area: Rect,
    drag: Drag,
    preview: Option<Rect>,
    next_layout: usize,
    /// The layout of the windows, until one of them is placed differently.
    layout: Option<Layout>,
}

impl WindowManager {
    pub const fn new(area: Rect) -> Self {
        Self {
            windows: [Window::EMPTY; MAX_WINDOWS],
            len: 0,
            area,
            drag: Drag::None,
            preview: None,
            next_layout: 1,
            layout: None,
        }
    }

    pub fn windows(&self) -> &[Window] {
        &self.windows[..self.len]
    }

    pub fn window(&self, id: u64) -> Option<&Window> {
        self.windows().iter().find(|window| window.id == id)
    }

    pub fn focused(&self) -> Option<&Window> {
        self.windows().iter().rev().find(|window| !window.hidden)
    }

    /// The area a dragged window will fill when it is dropped.
    pub fn preview(&self) -> Option<Rect> {
        self.preview
    }

    fn position(&self, id: u64) -> Option<usize> {
        self.windows().iter().position(|window| window.id == id)
    }

    pub fn open(&mut self, id: u64, pid: u32) -> bool {
        if self.len == MAX_WINDOWS || id == 0 || self.position(id).is_some() {
            return false;
        }
        let rect = self.staggered((60, 50), (id - 1) as i32, (230, 90));
        self.layout = None;
        self.windows[self.len] = Window { id, pid, rect, ..Window::EMPTY };
        self.len += 1;
        true
    }

    #[cfg(test)]
    pub fn open_gui(&mut self, id: u64, pid: u32) -> bool {
        self.open_gui_kind(id, pid, WindowKind::Calculator)
    }

    #[cfg(test)]
    pub fn set_rect(&mut self, id: u64, rect: Rect) {
        let index = self.position(id).unwrap();
        self.windows[index].rect = rect;
    }

    pub fn open_gui_kind(&mut self, id: u64, pid: u32, kind: WindowKind) -> bool {
        if self.len == MAX_WINDOWS || id == 0 || self.position(id).is_some() {
            return false;
        }
        let mut rect = self.staggered((60, 50), (id - 1) as i32, (230, 90));
        rect.width = GUI_MIN_WIDTH;
        rect.height = GUI_DEFAULT_HEIGHT;
        let rect = self.fit(rect);
        self.layout = None;
        self.windows[self.len] = Window {
            id,
            pid,
            kind,
            rect,
            ..Window::EMPTY
        };
        self.len += 1;
        true
    }

    /// Places a window of the default size to the right of and below the ones
    /// before it. The distances shrink if four windows would not fit.
    fn staggered(&self, start: (i32, i32), place: i32, step: (i32, i32)) -> Rect {
        let (width, height) = window_size(DEFAULT_COLUMNS, DEFAULT_ROWS);
        let last = MAX_WINDOWS as i32 - 1;
        let step_x = step.0.min((self.area.width - start.0 - width - LAYOUT_GAP) / last).max(0);
        let step_y = step.1.min((self.area.height - start.1 - height - LAYOUT_GAP) / last).max(0);
        self.fit(Rect::new(
            self.area.x + start.0 + place * step_x,
            self.area.y + start.1 + place * step_y,
            width,
            height,
        ))
    }

    /// Adapts all windows to another screen size.
    pub fn set_area(&mut self, area: Rect) {
        let old = core::mem::replace(&mut self.area, area);
        self.drag = Drag::None;
        self.preview = None;
        if let Some(layout) = self.layout {
            self.arrange(layout);
            return;
        }
        for index in 0..self.len {
            let Window { rect, restore, .. } = self.windows[index];
            self.windows[index].rect = if restore.is_some() {
                // Fills the screen or a half of it, so it should do so again.
                let left = (rect.x - old.x) * area.width / old.width;
                let right = (rect.right() - old.x) * area.width / old.width;
                Rect::new(area.x + left, area.y, right - left, area.height)
            } else {
                self.fit(rect)
            };
            self.windows[index].restore = restore.map(|rect| self.fit(rect));
        }
    }

    /// Moves a rectangle into the area and shrinks it if it is too large.
    fn fit(&self, rect: Rect) -> Rect {
        let width = rect.width.min(self.area.width);
        let height = rect.height.min(self.area.height);
        Rect::new(
            rect.x.clamp(self.area.x, self.area.right() - width),
            rect.y.clamp(self.area.y, self.area.bottom() - height),
            width,
            height,
        )
    }

    pub fn close(&mut self, id: u64) -> Option<Window> {
        let index = self.position(id)?;
        let window = self.windows[index];
        self.windows[index..self.len].rotate_left(1);
        self.len -= 1;
        self.windows[self.len] = Window::EMPTY;
        if matches!(self.drag, Drag::Move { id: dragged, .. } | Drag::Resize { id: dragged, .. } if dragged == id)
        {
            self.drag = Drag::None;
            self.preview = None;
        }
        Some(window)
    }

    pub fn focus(&mut self, id: u64) {
        if let Some(index) = self.position(id) {
            self.windows[index].hidden = false;
            self.windows[index..self.len].rotate_left(1);
        }
    }

    pub fn focus_next(&mut self) {
        let next = self.windows().iter().find(|window| !window.hidden);
        if let Some(id) = next.map(|window| window.id) {
            self.focus(id);
        }
    }

    pub fn hide(&mut self, id: u64) {
        if let Some(index) = self.position(id) {
            self.windows[index].hidden = true;
        }
    }

    /// Fills the screen with a window, or puts it back.
    pub fn zoom(&mut self, id: u64) {
        let area = self.area;
        if let Some(index) = self.position(id) {
            match self.windows[index].restore.take() {
                Some(rect) => self.windows[index].rect = rect,
                None => self.snap(index, area),
            }
            self.layout = None;
        }
    }

    fn snap(&mut self, index: usize, rect: Rect) {
        let window = &mut self.windows[index];
        window.restore = window.restore.or(Some(window.rect));
        window.rect = rect;
    }

    pub fn arrange_next(&mut self) {
        self.arrange(LAYOUTS[self.next_layout]);
        self.next_layout = (self.next_layout + 1) % LAYOUTS.len();
    }

    pub fn arrange(&mut self, layout: Layout) {
        self.layout = Some(layout);
        let focused = self.focused().map_or(0, |window| window.id);
        let mut order = [0; MAX_WINDOWS];
        let mut count = 0;
        for id in 1..=MAX_WINDOWS as u64 {
            if self.window(id).is_some_and(|window| !window.hidden) {
                order[count] = id;
                count += 1;
            }
        }
        if layout == Layout::Main {
            // The active window takes the large place; the others keep their order.
            if let Some(index) = order[..count].iter().position(|id| *id == focused) {
                order[..=index].rotate_right(1);
            }
        }
        for (place, id) in order[..count].iter().enumerate() {
            let rect = self.place(layout, place as i32, count as i32);
            if let Some(index) = self.position(*id) {
                if self.windows[index].kind.is_gui()
                    && (rect.width < GUI_MIN_WIDTH || rect.height < GUI_MIN_HEIGHT)
                {
                    continue;
                }
                self.windows[index].rect = rect;
                self.windows[index].restore = None;
            }
        }
    }

    fn place(&self, layout: Layout, place: i32, count: i32) -> Rect {
        let x = self.area.x + LAYOUT_GAP;
        let y = self.area.y + LAYOUT_GAP;
        let width = self.area.width - 2 * LAYOUT_GAP;
        let height = self.area.height - 2 * LAYOUT_GAP;
        if layout == Layout::Cascade {
            return self.staggered((LAYOUT_GAP + 48, LAYOUT_GAP + 30), place, (130, 76));
        }
        if count == 1 {
            return Rect::new(x, y, width, height);
        }
        let side = if layout == Layout::Main {
            width * 36 / 100
        } else {
            (width - LAYOUT_GAP) / 2
        };
        let right = x + width - side;
        if layout == Layout::Grid && count == 4 {
            let half = (height - LAYOUT_GAP) / 2;
            let left = if place % 2 == 0 { x } else { right };
            return Rect::new(left, y + place / 2 * (half + LAYOUT_GAP), side, half);
        }
        if place == 0 {
            return Rect::new(x, y, width - side - LAYOUT_GAP, height);
        }
        let others = count - 1;
        let each = (height - LAYOUT_GAP * (others - 1)) / others;
        Rect::new(right, y + (place - 1) * (each + LAYOUT_GAP), side, each)
    }

    /// Returns the visible window at a point.
    pub fn window_at(&self, x: i32, y: i32) -> Option<&Window> {
        self.windows()
            .iter()
            .rev()
            .find(|window| !window.hidden && window.rect.contains(x, y))
    }

    /// Handles the start of a click at a point.
    pub fn press(&mut self, x: i32, y: i32) -> Press {
        self.release();
        let Some(Window { id, rect, .. }) = self.window_at(x, y).copied() else {
            return Press::Outside;
        };
        let from_right = rect.right() - x;
        if y < rect.y + TITLE_HEIGHT && from_right <= 3 * TITLE_BUTTON {
            if from_right <= TITLE_BUTTON {
                return self.close(id).map_or(Press::Inside, Press::Close);
            }
            if from_right <= 2 * TITLE_BUTTON {
                self.focus(id);
                self.zoom(id);
            } else {
                self.hide(id);
            }
            return Press::Inside;
        }
        self.focus(id);
        if y < rect.y + TITLE_HEIGHT {
            self.drag = Drag::Move {
                id,
                offset_x: x - rect.x,
                offset_y: y - rect.y,
                start: Some((x, y)),
            };
        } else if rect != self.area
            && from_right <= RESIZE_GRIP
            && rect.bottom() - y <= RESIZE_GRIP
        {
            self.drag = Drag::Resize {
                id,
                offset_x: from_right,
                offset_y: rect.bottom() - y,
            };
        } else {
            return Press::Text(id);
        }
        Press::Inside
    }

    /// Follows the pointer while the button is held.
    pub fn drag_to(&mut self, x: i32, y: i32) {
        let area = self.area;
        match self.drag {
            Drag::None => {}
            Drag::Move { id, mut offset_x, offset_y, start } => {
                let Some(index) = self.position(id) else { return };
                if let Some((start_x, start_y)) = start {
                    // A click on the title bar must not move the window.
                    if (x - start_x).abs() + (y - start_y).abs() < DRAG_THRESHOLD {
                        return;
                    }
                }
                let window = &mut self.windows[index];
                if let Some(restore) = window.restore.take() {
                    offset_x = offset_x.min(restore.width - 140);
                    window.rect = restore;
                }
                self.layout = None;
                window.rect.x = x - offset_x;
                window.rect.y = y - offset_y;
                let rect = self.fit(self.windows[index].rect);
                self.windows[index].rect = rect;
                self.drag = Drag::Move { id, offset_x, offset_y, start: None };

                let half = area.width / 2;
                self.preview = if x <= area.x + SNAP_DISTANCE {
                    Some(Rect::new(area.x, area.y, half, area.height))
                } else if x >= area.right() - 1 - SNAP_DISTANCE {
                    Some(Rect::new(area.x + half, area.y, area.width - half, area.height))
                } else if y <= area.y + SNAP_DISTANCE {
                    Some(area)
                } else {
                    None
                };
            }
            Drag::Resize { id, offset_x, offset_y } => {
                let Some(index) = self.position(id) else { return };
                let window = &mut self.windows[index];
                let rect = window.rect;
                let minimum_height = if window.kind.is_gui() {
                    GUI_MIN_HEIGHT
                } else {
                    MIN_HEIGHT
                };
                let width = (x + offset_x - rect.x).min(area.right() - rect.x).max(MIN_WIDTH);
                let height = (y + offset_y - rect.y)
                    .min(area.bottom() - rect.y)
                    .max(minimum_height);
                if (width, height) != (rect.width, rect.height) {
                    self.layout = None;
                    window.rect = Rect::new(rect.x, rect.y, width, height);
                    window.restore = None;
                }
            }
        }
    }

    /// Ends a drag and fills the previewed area, if any.
    pub fn release(&mut self) {
        if let (Drag::Move { id, .. }, Some(rect)) = (self.drag, self.preview.take()) {
            if let Some(index) = self.position(id) {
                self.snap(index, rect);
            }
        }
        self.drag = Drag::None;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const AREA: Rect = Rect::new(0, 0, 1920, 1024);

    fn manager(count: u64) -> WindowManager {
        let mut manager = WindowManager::new(AREA);
        for id in 1..=count {
            assert!(manager.open(id, 10 + id as u32));
        }
        manager
    }

    fn rect(manager: &WindowManager, id: u64) -> Rect {
        manager.window(id).unwrap().rect
    }

    #[test]
    fn opens_eighty_by_twenty_five_and_limits_windows() {
        let mut manager = manager(4);
        let window = manager.window(1).unwrap();
        assert_eq!((window.columns(), window.rows()), (80, 25));
        assert!(manager.windows().iter().all(|window| AREA.encloses(window.rect)));
        assert!(!manager.open(1, 9));
        manager.close(2).unwrap();
        assert!(!manager.open(3, 9));
        assert!(manager.open(2, 9));
        assert_eq!(manager.focused().unwrap().id, 2);
    }

    #[test]
    fn moves_a_window_only_after_a_real_drag() {
        let mut manager = manager(2);
        let before = rect(&manager, 1);
        assert_eq!(manager.press(before.x + 100, before.y + 10), Press::Inside);
        assert_eq!(manager.focused().unwrap().id, 1);
        manager.drag_to(before.x + 101, before.y + 11);
        assert_eq!(rect(&manager, 1), before);
        manager.drag_to(before.x + 140, before.y + 30);
        assert_eq!((rect(&manager, 1).x, rect(&manager, 1).y), (before.x + 40, before.y + 20));
        manager.drag_to(960, 5000);
        assert_eq!(rect(&manager, 1).bottom(), AREA.bottom());
        manager.release();
        manager.drag_to(500, 500);
        assert_eq!(rect(&manager, 1).bottom(), AREA.bottom());
    }

    #[test]
    fn snaps_to_edges_and_returns_to_the_old_size() {
        let mut manager = manager(1);
        let before = rect(&manager, 1);
        for (point, expected) in [
            ((0, 400), Rect::new(0, 0, 960, 1024)),
            ((1919, 400), Rect::new(960, 0, 960, 1024)),
            ((700, 0), AREA),
        ] {
            let start = rect(&manager, 1);
            manager.press(start.x + 100, start.y + 10);
            manager.drag_to(point.0, point.1);
            assert_eq!(manager.preview(), Some(expected));
            manager.release();
            assert_eq!(rect(&manager, 1), expected);
            assert_eq!(manager.preview(), None);
        }
        manager.press(900, 10);
        manager.drag_to(900, 300);
        let restored = rect(&manager, 1);
        assert_eq!((restored.width, restored.height), (before.width, before.height));
        assert!(restored.contains(900, 300));
    }

    #[test]
    fn resizes_from_the_corner_with_limits() {
        let mut manager = manager(1);
        let before = rect(&manager, 1);
        manager.press(before.right() - 5, before.bottom() - 5);
        manager.drag_to(before.right() + 45, before.bottom() + 15);
        let after = rect(&manager, 1);
        assert_eq!((after.width, after.height), (before.width + 50, before.height + 20));
        manager.drag_to(-1000, -1000);
        let after = rect(&manager, 1);
        assert_eq!((after.width, after.height), (MIN_WIDTH, MIN_HEIGHT));
        manager.drag_to(9000, 9000);
        assert_eq!(rect(&manager, 1).right(), AREA.right());
        assert_eq!(rect(&manager, 1).bottom(), AREA.bottom());
    }

    #[test]
    fn raising_a_window_keeps_the_others_in_place() {
        let mut manager = manager(4);
        let before = [1, 2, 3, 4].map(|id| rect(&manager, id));
        let first = before[0];
        manager.press(first.x + 20, first.y + 10);
        manager.release();
        assert_eq!(manager.focused().unwrap().id, 1);
        assert_eq!([1, 2, 3, 4].map(|id| rect(&manager, id)), before);
    }

    #[test]
    fn a_drag_ends_with_the_release_or_the_window() {
        let mut manager = manager(2);
        let before = rect(&manager, 2);
        manager.press(before.x + 100, before.y + 10);
        // Released below the work area, over the taskbar.
        manager.drag_to(before.x + 100, AREA.bottom() + 40);
        manager.release();
        let dropped = rect(&manager, 2);
        assert_eq!(dropped.bottom(), AREA.bottom());
        manager.drag_to(10, 10);
        assert_eq!(rect(&manager, 2), dropped);

        manager.press(dropped.x + 100, dropped.y + 10);
        manager.close(2).unwrap();
        let first = rect(&manager, 1);
        manager.drag_to(900, 500);
        assert_eq!(rect(&manager, 1), first);
    }

    #[test]
    fn title_buttons_close_zoom_and_hide() {
        let mut manager = manager(3);
        let third = rect(&manager, 3);
        manager.press(third.right() - 100, third.y + 10);
        assert!(manager.window(3).unwrap().hidden);
        assert_eq!(manager.focused().unwrap().id, 2);
        assert_eq!(manager.press(third.right() - 5, third.bottom() - 40), Press::Outside);
        manager.focus(3);
        assert_eq!(manager.focused().unwrap().id, 3);

        manager.press(third.right() - 60, third.y + 10);
        assert_eq!(rect(&manager, 3), AREA);
        manager.press(AREA.right() - 60, 10);
        assert_eq!(rect(&manager, 3), third);

        let closed = manager.press(third.right() - 10, third.y + 10);
        assert!(matches!(closed, Press::Close(Window { id: 3, pid: 13, .. })));
        assert_eq!(manager.windows().len(), 2);
        assert_eq!(manager.press(1900, 1000), Press::Outside);
    }

    #[test]
    fn layouts_fill_the_area_without_overlap() {
        for count in 1..=4 {
            for layout in [Layout::Grid, Layout::Main] {
                let mut manager = manager(count);
                manager.focus(1);
                manager.arrange(layout);
                let windows = manager.windows();
                for (index, window) in windows.iter().enumerate() {
                    assert!(AREA.encloses(window.rect), "{layout:?} {count}");
                    assert!(window.rect.width >= MIN_WIDTH && window.rect.height >= MIN_HEIGHT);
                    assert!(windows[..index].iter().all(|other| !other.rect.intersects(window.rect)));
                }
                assert_eq!((rect(&manager, 1).x, rect(&manager, 1).y), (12, 12));
            }
        }
    }

    #[test]
    fn the_main_layout_enlarges_the_active_window_and_skips_hidden_ones() {
        let mut manager = manager(4);
        manager.hide(2);
        let hidden = rect(&manager, 2);
        manager.focus(3);
        manager.arrange(Layout::Main);
        assert!(rect(&manager, 3).width > rect(&manager, 1).width);
        assert_eq!(rect(&manager, 1).y, 12);
        assert!(rect(&manager, 4).y > rect(&manager, 1).y);
        assert_eq!(rect(&manager, 2), hidden);
    }

    #[test]
    fn windows_adapt_to_another_screen_size() {
        let small = Rect::new(0, 0, 1024, 712);
        let mut manager = manager(4);
        let free = rect(&manager, 4);
        manager.zoom(1);
        manager.press(rect(&manager, 2).x + 300, rect(&manager, 2).y + 10);
        manager.drag_to(1919, 300);
        manager.release();
        manager.set_area(small);
        assert_eq!(rect(&manager, 1), small);
        assert_eq!(rect(&manager, 2), Rect::new(512, 0, 512, 712));
        assert!((1..=4).all(|id| small.encloses(rect(&manager, id))));
        assert_eq!(rect(&manager, 4).width, free.width);
        manager.set_area(AREA);
        assert_eq!((rect(&manager, 1), rect(&manager, 2)), (AREA, Rect::new(960, 0, 960, 1024)));

        // An arrangement is made again, unless a window was moved since.
        manager.arrange(Layout::Grid);
        let grid = rect(&manager, 4);
        manager.set_area(small);
        assert_eq!(rect(&manager, 4).right(), small.right() - LAYOUT_GAP);
        manager.set_area(AREA);
        assert_eq!(rect(&manager, 4), grid);
    }

    #[test]
    fn four_new_windows_are_reachable_on_small_screens() {
        for (width, height) in crate::scene::SIZES {
            let area = Rect::new(0, 0, width, height - 56);
            let mut manager = WindowManager::new(area);
            let mut places = std::vec::Vec::new();
            for id in 1..=4 {
                assert!(manager.open(id, 9));
                let rect = rect(&manager, id);
                assert!(area.encloses(rect) && !places.contains(&(rect.x, rect.y)));
                places.push((rect.x, rect.y));
            }
            // Each title bar shows at least its start.
            assert!(places.windows(2).all(|pair| pair[1].0 - pair[0].0 >= 60), "{places:?}");
        }
    }

    #[test]
    fn a_press_on_text_finds_the_nearest_gap_between_characters() {
        let mut manager = WindowManager::new(Rect::new(0, 0, 1920, 1024));
        manager.open(1, 11);
        let window = *manager.window(1).unwrap();
        let (x, y) = (window.rect.x + TEXT_X, window.rect.y + TEXT_Y);
        assert_eq!(manager.press(x + 3, y + 1), Press::Text(1));
        assert_eq!(window.text_position(x + 3, y + 15), (0, 0));
        assert_eq!(window.text_position(x + 5, y + 16), (1, 1));
        assert_eq!(window.text_position(-50, -50), (0, 0));
        assert_eq!(window.text_position(1900, 1000), (24, 80));
        let corner = (window.rect.right() - 5, window.rect.bottom() - 5);
        assert_eq!(manager.press(corner.0, corner.1), Press::Inside);
    }

    #[test]
    fn gui_windows_keep_a_usable_content_area() {
        let mut manager = WindowManager::new(AREA);
        assert!(manager.open_gui(1, 21));
        let window = manager.window(1).unwrap();
        assert_eq!(window.kind, WindowKind::Calculator);
        assert!(window.rect.width >= GUI_MIN_WIDTH);
        assert!(window.rect.height >= GUI_MIN_HEIGHT);
        let corner = (window.rect.right() - 5, window.rect.bottom() - 5);
        assert_eq!(manager.press(corner.0, corner.1), Press::Inside);
        manager.drag_to(-1000, -1000);
        assert!(manager.window(1).unwrap().rect.height >= GUI_MIN_HEIGHT);

        let mut small = WindowManager::new(Rect::new(0, 0, 800, 500));
        assert!(small.open_gui(1, 22));
        let before = small.window(1).unwrap().rect;
        small.arrange(Layout::Grid);
        assert_eq!(small.window(1).unwrap().rect, before);
    }
}
