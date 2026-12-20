use super::desktop::Canvas;

pub const MAX_WINDOWS: usize = 4;
const TITLE_HEIGHT: i32 = 32;
const CLOSE_SIZE: i32 = 20;

#[derive(Clone, Copy)]
pub struct Window {
    pub id: u32,
    pub x: i32,
    pub y: i32,
    pub width: i32,
    pub height: i32,
    pub visible: bool,
    accent: [u8; 3],
    body: [u8; 3],
}

impl Window {
    const EMPTY: Self = Self {
        id: 0,
        x: 0,
        y: 0,
        width: 0,
        height: 0,
        visible: false,
        accent: [0; 3],
        body: [0; 3],
    };

    fn contains(&self, x: i32, y: i32) -> bool {
        self.visible
            && x >= self.x
            && y >= self.y
            && x < self.x + self.width
            && y < self.y + self.height
    }

    fn close_rect(&self) -> (i32, i32, i32, i32) {
        (
            self.x + self.width - CLOSE_SIZE - 6,
            self.y + 6,
            CLOSE_SIZE,
            CLOSE_SIZE,
        )
    }
}

#[derive(Clone, Copy, Eq, PartialEq)]
enum Region {
    Title,
    Body,
    Close,
}

pub struct WindowManager {
    windows: [Window; MAX_WINDOWS],
    len: usize,
    focused_id: u32,
    next_id: u32,
    dragging_id: u32,
    drag_offset_x: i32,
    drag_offset_y: i32,
}

impl WindowManager {
    const EMPTY: Self = Self {
        windows: [Window::EMPTY; MAX_WINDOWS],
        len: 0,
        focused_id: 0,
        next_id: 1,
        dragging_id: 0,
        drag_offset_x: 0,
        drag_offset_y: 0,
    };

    pub fn init(&mut self) {
        *self = Self::EMPTY;
        self.create_window(120, 100, 640, 360, [50, 110, 170], [35, 55, 80]);
        self.create_window(900, 260, 600, 400, [145, 85, 55], [55, 40, 60]);
        self.create_window(420, 650, 520, 260, [45, 125, 105], [30, 60, 55]);
    }

    pub fn create_window(
        &mut self,
        x: i32,
        y: i32,
        width: i32,
        height: i32,
        accent: [u8; 3],
        body: [u8; 3],
    ) -> Option<u32> {
        if self.len == MAX_WINDOWS
            || width < 80
            || height < 60
            || x < 0
            || y < 0
            || x.checked_add(width).is_none()
            || y.checked_add(height).is_none()
        {
            return None;
        }
        let id = self.next_id;
        self.next_id = self.next_id.wrapping_add(1);
        if self.next_id == 0 {
            self.next_id = 1;
        }
        self.windows[self.len] = Window {
            id,
            x,
            y,
            width,
            height,
            visible: true,
            accent,
            body,
        };
        self.len += 1;
        self.focused_id = id;
        Some(id)
    }

    fn position(&self, id: u32) -> Option<usize> {
        (0..self.len).find(|&index| self.windows[index].id == id)
    }

    fn raise(&mut self, index: usize) {
        if index + 1 == self.len {
            return;
        }
        let window = self.windows[index];
        for current in index..self.len - 1 {
            self.windows[current] = self.windows[current + 1];
        }
        self.windows[self.len - 1] = window;
    }

    fn remove(&mut self, id: u32) {
        let Some(index) = self.position(id) else {
            return;
        };
        for current in index..self.len - 1 {
            self.windows[current] = self.windows[current + 1];
        }
        self.len -= 1;
        self.windows[self.len] = Window::EMPTY;
        if self.len == 0 {
            self.focused_id = 0;
        } else if self.focused_id == id || self.position(self.focused_id).is_none() {
            self.focused_id = self.windows[self.len - 1].id;
        }
        if self.dragging_id == id {
            self.dragging_id = 0;
        }
    }

    fn hit_test(&self, x: i32, y: i32) -> Option<(usize, Region)> {
        for index in (0..self.len).rev() {
            let window = &self.windows[index];
            if !window.contains(x, y) {
                continue;
            }
            let (close_x, close_y, close_width, close_height) = window.close_rect();
            if x >= close_x
                && y >= close_y
                && x < close_x + close_width
                && y < close_y + close_height
            {
                return Some((index, Region::Close));
            }
            if y < window.y + TITLE_HEIGHT {
                return Some((index, Region::Title));
            }
            return Some((index, Region::Body));
        }
        None
    }

    pub fn handle_mouse(
        &mut self,
        x: i32,
        y: i32,
        previous_buttons: u8,
        buttons: u8,
        screen_width: i32,
        screen_height: i32,
    ) {
        let was_left = previous_buttons & 1 != 0;
        let is_left = buttons & 1 != 0;

        if is_left && !was_left {
            self.dragging_id = 0;
            if let Some((index, region)) = self.hit_test(x, y) {
                let id = self.windows[index].id;
                self.focused_id = id;
                self.raise(index);
                match region {
                    Region::Close => self.remove(id),
                    Region::Title => {
                        self.dragging_id = id;
                        if let Some(index) = self.position(id) {
                            self.drag_offset_x = x - self.windows[index].x;
                            self.drag_offset_y = y - self.windows[index].y;
                        }
                    }
                    Region::Body => self.dragging_id = 0,
                }
            } else {
                self.dragging_id = 0;
            }
        }

        if !is_left {
            self.dragging_id = 0;
        }

        if is_left && self.dragging_id != 0 {
            if let Some(index) = self.position(self.dragging_id) {
                let window = &mut self.windows[index];
                let max_x = (screen_width - window.width).max(0);
                let max_y = (screen_height - window.height).max(0);
                window.x = (x - self.drag_offset_x).clamp(0, max_x);
                window.y = (y - self.drag_offset_y).clamp(0, max_y);
            }
        }
    }

    pub fn render(&self, canvas: &mut Canvas) {
        draw_desktop(canvas);
        for window in self.windows[..self.len]
            .iter()
            .filter(|window| window.visible)
        {
            draw_window(canvas, window, window.id == self.focused_id);
        }
    }
}

fn draw_desktop(canvas: &mut Canvas) {
    let width = canvas.width() as i32;
    let height = canvas.height() as i32;
    canvas.fill_rect(0, 0, width, height, canvas.rgb(18, 28, 45));

    for x in (0..width).step_by(120) {
        canvas.fill_rect(x, 0, 1, height, canvas.rgb(30, 45, 65));
    }
    for y in (0..height).step_by(120) {
        canvas.fill_rect(0, y, width, 1, canvas.rgb(30, 45, 65));
    }

    canvas.fill_rect(0, 0, 32, 32, canvas.rgb(240, 240, 240));
    canvas.fill_rect(width - 32, 0, 32, 32, canvas.rgb(240, 220, 80));
    canvas.fill_rect(0, height - 32, 32, 32, canvas.rgb(80, 220, 240));
    canvas.fill_rect(width - 32, height - 32, 32, 32, canvas.rgb(240, 80, 120));
}

fn draw_window(canvas: &mut Canvas, window: &Window, focused: bool) {
    let body = canvas.rgb(window.body[0], window.body[1], window.body[2]);
    let accent = canvas.rgb(window.accent[0], window.accent[1], window.accent[2]);
    let title = if focused {
        canvas.rgb(70, 130, 190)
    } else {
        canvas.rgb(45, 65, 90)
    };
    let border = if focused {
        accent
    } else {
        canvas.rgb(25, 35, 50)
    };

    canvas.fill_rect(window.x, window.y, window.width, window.height, body);
    canvas.fill_rect(window.x, window.y, window.width, TITLE_HEIGHT, title);
    canvas.fill_rect(window.x, window.y, window.width, 2, border);
    canvas.fill_rect(
        window.x,
        window.y + window.height - 2,
        window.width,
        2,
        border,
    );
    canvas.fill_rect(window.x, window.y, 2, window.height, border);
    canvas.fill_rect(
        window.x + window.width - 2,
        window.y,
        2,
        window.height,
        border,
    );

    let (close_x, close_y, close_width, close_height) = window.close_rect();
    canvas.fill_rect(
        close_x,
        close_y,
        close_width,
        close_height,
        canvas.rgb(180, 65, 75),
    );
    for offset in 0..16 {
        canvas.set_pixel(
            (close_x + 2 + offset) as u32,
            (close_y + 2 + offset) as u32,
            canvas.rgb(255, 255, 255),
        );
        canvas.set_pixel(
            (close_x + 2 + offset) as u32,
            (close_y + 17 - offset) as u32,
            canvas.rgb(255, 255, 255),
        );
    }
}

static mut MANAGER: WindowManager = WindowManager::EMPTY;

pub fn init() {
    unsafe {
        (&mut *core::ptr::addr_of_mut!(MANAGER)).init();
    }
}

pub fn render(canvas: &mut Canvas) {
    unsafe {
        (&*core::ptr::addr_of!(MANAGER)).render(canvas);
    }
}

pub fn handle_mouse(
    x: i32,
    y: i32,
    previous_buttons: u8,
    buttons: u8,
    screen_width: i32,
    screen_height: i32,
) {
    unsafe {
        (&mut *core::ptr::addr_of_mut!(MANAGER)).handle_mouse(
            x,
            y,
            previous_buttons,
            buttons,
            screen_width,
            screen_height,
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn manager() -> WindowManager {
        let mut manager = WindowManager::EMPTY;
        manager.create_window(100, 100, 200, 120, [1, 2, 3], [4, 5, 6]);
        manager.create_window(400, 100, 200, 120, [7, 8, 9], [10, 11, 12]);
        manager
    }

    #[test]
    fn clicking_raises_and_focuses_a_window() {
        let mut manager = manager();
        let first_id = manager.windows[0].id;
        manager.handle_mouse(110, 110, 0, 1, 1920, 1080);
        assert_eq!(manager.focused_id, first_id);
        assert_eq!(manager.windows[manager.len - 1].id, first_id);
    }

    #[test]
    fn dragging_moves_and_clamps_the_window() {
        let mut manager = manager();
        let id = manager.windows[0].id;
        manager.handle_mouse(110, 110, 0, 1, 1920, 1080);
        manager.handle_mouse(150, 140, 1, 1, 1920, 1080);
        let index = manager.position(id).unwrap();
        assert_eq!(
            (manager.windows[index].x, manager.windows[index].y),
            (140, 130)
        );
        manager.handle_mouse(5000, 5000, 1, 1, 1920, 1080);
        let index = manager.position(id).unwrap();
        assert_eq!(manager.windows[index].x, 1720);
        assert_eq!(manager.windows[index].y, 960);
    }

    #[test]
    fn rejects_negative_and_overflowing_window_geometry() {
        let mut manager = WindowManager::EMPTY;
        assert!(manager.create_window(-1, 0, 100, 100, [0; 3], [0; 3]).is_none());
        assert!(manager.create_window(i32::MAX, 0, 100, 100, [0; 3], [0; 3]).is_none());
        assert!(manager.create_window(0, i32::MAX, 100, 100, [0; 3], [0; 3]).is_none());
        assert_eq!(manager.len, 0);
    }

    #[test]
    fn new_click_cancels_an_active_drag() {
        let mut manager = manager();
        let first_id = manager.windows[0].id;
        let second_close = manager.windows[1].close_rect();
        manager.handle_mouse(110, 110, 0, 1, 1920, 1080);
        manager.handle_mouse(second_close.0 + 5, second_close.1 + 5, 0, 1, 1920, 1080);
        assert_eq!(manager.dragging_id, 0);
        let first = manager.position(first_id).unwrap();
        assert_eq!((manager.windows[first].x, manager.windows[first].y), (100, 100));
    }

    #[test]
    fn close_button_removes_the_window() {
        let mut manager = manager();
        let id = manager.windows[0].id;
        let (close_x, close_y, _, _) = manager.windows[0].close_rect();
        manager.handle_mouse(close_x + 5, close_y + 5, 0, 1, 1920, 1080);
        assert!(manager.position(id).is_none());
        assert_eq!(manager.len, 1);
    }
}
