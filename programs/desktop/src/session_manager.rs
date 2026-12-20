use super::desktop::Canvas;
use super::font;
use super::terminal_screen::TerminalScreen;

pub const MAX_WINDOWS: usize = 4;
pub const TASKBAR_HEIGHT: i32 = 48;
const TITLE_HEIGHT: i32 = 32;
const CLOSE_SIZE: i32 = 20;
const RESIZE_SIZE: i32 = 20;
const MIN_WIDTH: i32 = 240;
const MIN_HEIGHT: i32 = 180;

#[derive(Clone, Copy)]
pub struct Window {
    pub id: u32,
    pub x: i32,
    pub y: i32,
    pub width: i32,
    pub height: i32,
    pub visible: bool,
    pub terminal_id: u64,
    pub shell_pid: u32,
}

impl Window {
    const EMPTY: Self = Self {
        id: 0,
        x: 0,
        y: 0,
        width: 0,
        height: 0,
        visible: false,
        terminal_id: 0,
        shell_pid: 0,
    };

    fn contains(&self, x: i32, y: i32) -> bool {
        self.visible
            && x >= self.x
            && y >= self.y
            && x < self.x + self.width
            && y < self.y + self.height
    }

    fn close_rect(&self) -> (i32, i32, i32, i32) {
        (self.x + self.width - CLOSE_SIZE - 6, self.y + 6, CLOSE_SIZE, CLOSE_SIZE)
    }

    fn resize_rect(&self) -> (i32, i32, i32, i32) {
        (
            self.x + self.width - RESIZE_SIZE,
            self.y + self.height - RESIZE_SIZE,
            RESIZE_SIZE,
            RESIZE_SIZE,
        )
    }
}

#[derive(Clone, Copy, Eq, PartialEq)]
enum Region {
    Title,
    Body,
    Close,
    Resize,
}

#[derive(Clone, Copy, Eq, PartialEq)]
enum Drag {
    None,
    Move(u32, i32, i32),
    Resize(u32, i32, i32, i32, i32),
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Action {
    None,
    Geometry,
    Shell,
    Hello,
    Close(u64, u32),
}

pub struct WindowManager {
    windows: [Window; MAX_WINDOWS],
    len: usize,
    focused_id: u32,
    next_id: u32,
    drag: Drag,
}

impl WindowManager {
    const EMPTY: Self = Self {
        windows: [Window::EMPTY; MAX_WINDOWS],
        len: 0,
        focused_id: 0,
        next_id: 1,
        drag: Drag::None,
    };

    pub fn init(&mut self) {
        *self = Self::EMPTY;
    }

    pub fn create_window(
        &mut self,
        x: i32,
        y: i32,
        width: i32,
        height: i32,
        terminal_id: u64,
        shell_pid: u32,
    ) -> Option<u32> {
        if self.len == MAX_WINDOWS
            || width < MIN_WIDTH
            || height < MIN_HEIGHT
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
            terminal_id,
            shell_pid,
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

    fn remove(&mut self, id: u32) -> Option<(u64, u32)> {
        let index = self.position(id)?;
        let removed = self.windows[index];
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
        if matches!(self.drag, Drag::Move(current, _, _) | Drag::Resize(current, _, _, _, _) if current == id)
        {
            self.drag = Drag::None;
        }
        Some((removed.terminal_id, removed.shell_pid))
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
            let (resize_x, resize_y, resize_width, resize_height) = window.resize_rect();
            if x >= resize_x
                && y >= resize_y
                && x < resize_x + resize_width
                && y < resize_y + resize_height
            {
                return Some((index, Region::Resize));
            }
            if y < window.y + TITLE_HEIGHT {
                return Some((index, Region::Title));
            }
            return Some((index, Region::Body));
        }
        None
    }

    fn taskbar_action(&self, x: i32, y: i32, screen_height: i32) -> Action {
        let button_width = 160;
        let button_y = screen_height - TASKBAR_HEIGHT + 6;
        if x < 4 || x >= 2 * button_width - 4 || y < button_y || y >= button_y + 34 {
            return Action::None;
        }
        match x / button_width {
            0 => Action::Shell,
            1 => Action::Hello,
            _ => Action::None,
        }
    }

    pub fn handle_mouse(
        &mut self,
        x: i32,
        y: i32,
        previous_buttons: u8,
        buttons: u8,
        screen_width: i32,
        screen_height: i32,
    ) -> Action {
        let was_left = previous_buttons & 1 != 0;
        let is_left = buttons & 1 != 0;
        if is_left && !was_left && y >= screen_height - TASKBAR_HEIGHT {
            self.drag = Drag::None;
            return self.taskbar_action(x, y, screen_height);
        }

        let mut action = Action::None;
        if is_left && !was_left {
            self.drag = Drag::None;
            if let Some((index, region)) = self.hit_test(x, y) {
                let id = self.windows[index].id;
                self.focused_id = id;
                self.raise(index);
                action = Action::Geometry;
                match region {
                    Region::Close => {
                        if let Some((terminal, shell)) = self.remove(id) {
                            action = Action::Close(terminal, shell);
                        }
                    }
                    Region::Title => {
                        if let Some(index) = self.position(id) {
                            self.drag = Drag::Move(
                                id,
                                x - self.windows[index].x,
                                y - self.windows[index].y,
                            );
                        }
                    }
                    Region::Resize => {
                        if let Some(index) = self.position(id) {
                            let window = self.windows[index];
                            self.drag = Drag::Resize(id, x, y, window.width, window.height);
                        }
                    }
                    Region::Body => {}
                }
            }
        }

        if !is_left {
            self.drag = Drag::None;
        } else {
            match self.drag {
                Drag::Move(id, offset_x, offset_y) => {
                    if let Some(index) = self.position(id) {
                        let window = &mut self.windows[index];
                        let max_x = (screen_width - window.width).max(0);
                        let max_y = (screen_height - TASKBAR_HEIGHT - window.height).max(0);
                        window.x = (x - offset_x).clamp(0, max_x);
                        window.y = (y - offset_y).clamp(0, max_y);
                        action = Action::Geometry;
                    }
                }
                Drag::Resize(id, start_x, start_y, start_width, start_height) => {
                    if let Some(index) = self.position(id) {
                        let window = &mut self.windows[index];
                        let max_width = (screen_width - window.x).max(MIN_WIDTH);
                        let max_height = (screen_height - TASKBAR_HEIGHT - window.y).max(MIN_HEIGHT);
                        window.width = (start_width + x - start_x).clamp(MIN_WIDTH, max_width);
                        window.height = (start_height + y - start_y).clamp(MIN_HEIGHT, max_height);
                        action = Action::Geometry;
                    }
                }
                Drag::None => {}
            }
        }
        action
    }

    pub fn focused_terminal(&self) -> Option<u64> {
        self.position(self.focused_id)
            .map(|index| self.windows[index].terminal_id)
            .filter(|id| *id != 0)
    }

    pub fn shell_pids(&self, output: &mut [u32; MAX_WINDOWS]) -> usize {
        let count = self.len.min(output.len());
        for (target, window) in output.iter_mut().zip(&self.windows[..count]) {
            *target = window.shell_pid;
        }
        count
    }

    pub fn remove_shell(&mut self, shell_pid: u32) -> Option<u64> {
        let index = (0..self.len).find(|&index| self.windows[index].shell_pid == shell_pid)?;
        let terminal = self.windows[index].terminal_id;
        self.remove(self.windows[index].id);
        Some(terminal)
    }

    pub fn render(&self, canvas: &mut Canvas, screens: &[TerminalScreen; MAX_WINDOWS]) {
        draw_desktop(canvas);
        for window in self.windows[..self.len].iter().filter(|window| window.visible) {
            draw_window(
                canvas,
                window,
                window.id == self.focused_id,
                &screens[(window.terminal_id as usize).saturating_sub(1).min(MAX_WINDOWS - 1)],
            );
        }
        draw_taskbar(canvas);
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
}

fn clip_rect(
    x: i32,
    y: i32,
    width: i32,
    height: i32,
    clip_x: i32,
    clip_y: i32,
    clip_width: i32,
    clip_height: i32,
) -> Option<(i32, i32, i32, i32)> {
    if width <= 0 || height <= 0 || clip_width <= 0 || clip_height <= 0 {
        return None;
    }
    let x0 = i64::from(x).max(i64::from(clip_x));
    let y0 = i64::from(y).max(i64::from(clip_y));
    let x1 = (i64::from(x) + i64::from(width)).min(i64::from(clip_x) + i64::from(clip_width));
    let y1 = (i64::from(y) + i64::from(height)).min(i64::from(clip_y) + i64::from(clip_height));
    if x0 >= x1 || y0 >= y1 {
        None
    } else {
        Some((x0 as i32, y0 as i32, (x1 - x0) as i32, (y1 - y0) as i32))
    }
}

fn fill_clipped(
    canvas: &mut Canvas,
    x: i32,
    y: i32,
    width: i32,
    height: i32,
    clip_x: i32,
    clip_y: i32,
    clip_width: i32,
    clip_height: i32,
    color: u32,
) {
    if let Some((x, y, width, height)) = clip_rect(
        x,
        y,
        width,
        height,
        clip_x,
        clip_y,
        clip_width,
        clip_height,
    ) {
        canvas.fill_rect(x, y, width, height, color);
    }
}

fn draw_text(canvas: &mut Canvas, x: i32, y: i32, text: &str, color: u32, scale: i32) {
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

fn draw_window(
    canvas: &mut Canvas,
    window: &Window,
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

    let (close_x, close_y, close_width, close_height) = window.close_rect();
    canvas.fill_rect(close_x, close_y, close_width, close_height, canvas.rgb(180, 65, 75));
    draw_text(canvas, close_x + 5, close_y + 3, "X", canvas.rgb(255, 255, 255), 2);

    let body_x = window.x + 8;
    let body_y = window.y + TITLE_HEIGHT + 8;
    let body_width = window.width - 16;
    let body_height = window.height - TITLE_HEIGHT - 16;
    for row in 0..super::terminal_screen::ROWS {
        for column in 0..super::terminal_screen::COLUMNS {
            let byte = screen.cells()[row * super::terminal_screen::COLUMNS + column];
            if byte == b' ' {
                continue;
            }
            let glyph = font::glyph(byte);
            let origin_x = body_x + column as i32 * 12;
            let origin_y = body_y + row as i32 * 14;
            for glyph_row in 0..7 {
                for glyph_column in 0..5 {
                    if glyph[glyph_row] & (1 << (4 - glyph_column)) != 0 {
                        fill_clipped(
                            canvas,
                            origin_x + glyph_column as i32 * 2,
                            origin_y + glyph_row as i32 * 2,
                            2,
                            2,
                            body_x,
                            body_y,
                            body_width,
                            body_height,
                            canvas.rgb(220, 230, 235),
                        );
                    }
                }
            }
        }
    }

    let (resize_x, resize_y, resize_width, resize_height) = window.resize_rect();
    canvas.fill_rect(resize_x, resize_y, resize_width, resize_height, border);
    for offset in 0..12 {
        canvas.set_pixel((resize_x + offset) as u32, (resize_y + 19) as u32, canvas.rgb(220, 230, 235));
        canvas.set_pixel((resize_x + 19) as u32, (resize_y + offset) as u32, canvas.rgb(220, 230, 235));
    }
}

fn draw_taskbar(canvas: &mut Canvas) {
    let width = canvas.width() as i32;
    let height = canvas.height() as i32;
    let y = height - TASKBAR_HEIGHT;
    canvas.fill_rect(0, y, width, TASKBAR_HEIGHT, canvas.rgb(25, 35, 50));
    canvas.fill_rect(0, y, width, 2, canvas.rgb(70, 100, 130));
    for (index, label) in ["SHELL", "HELLO"].iter().enumerate() {
        let x = index as i32 * 160;
        canvas.fill_rect(x + 4, y + 6, 152, 34, canvas.rgb(45, 65, 90));
        draw_text(canvas, x + 18, y + 15, label, canvas.rgb(240, 240, 240), 2);
    }
}

static mut MANAGER: WindowManager = WindowManager::EMPTY;

pub fn init() {
    unsafe { (&mut *core::ptr::addr_of_mut!(MANAGER)).init() };
}

pub fn create_window(
    x: i32,
    y: i32,
    width: i32,
    height: i32,
    terminal_id: u64,
    shell_pid: u32,
) -> Option<u32> {
    unsafe {
        (&mut *core::ptr::addr_of_mut!(MANAGER)).create_window(
            x, y, width, height, terminal_id, shell_pid,
        )
    }
}

pub fn render(canvas: &mut Canvas, screens: &[TerminalScreen; MAX_WINDOWS]) {
    unsafe { (&*core::ptr::addr_of!(MANAGER)).render(canvas, screens) };
}

pub fn handle_mouse(
    x: i32,
    y: i32,
    previous_buttons: u8,
    buttons: u8,
    screen_width: i32,
    screen_height: i32,
) -> Action {
    unsafe {
        (&mut *core::ptr::addr_of_mut!(MANAGER)).handle_mouse(
            x, y, previous_buttons, buttons, screen_width, screen_height,
        )
    }
}

pub fn focused_terminal() -> Option<u64> {
    unsafe { (&*core::ptr::addr_of!(MANAGER)).focused_terminal() }
}

pub fn shell_pids(output: &mut [u32; MAX_WINDOWS]) -> usize {
    unsafe { (&*core::ptr::addr_of!(MANAGER)).shell_pids(output) }
}

pub fn remove_shell(shell_pid: u32) -> Option<u64> {
    unsafe { (&mut *core::ptr::addr_of_mut!(MANAGER)).remove_shell(shell_pid) }
}

#[derive(Clone, Copy)]
pub struct WindowSnapshot {
    pub windows: [Window; MAX_WINDOWS],
    pub len: usize,
    pub focused_id: u32,
}

pub fn snapshot() -> WindowSnapshot {
    unsafe {
        let manager = &*core::ptr::addr_of!(MANAGER);
        WindowSnapshot {
            windows: manager.windows,
            len: manager.len,
            focused_id: manager.focused_id,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn manager() -> WindowManager {
        let mut manager = WindowManager::EMPTY;
        manager.create_window(100, 100, 640, 360, 1, 10);
        manager.create_window(800, 100, 640, 360, 2, 11);
        manager
    }

    #[test]
    fn focuses_and_moves_windows() {
        let mut manager = manager();
        let id = manager.windows[0].id;
        manager.handle_mouse(110, 110, 0, 1, 1920, 1080);
        manager.handle_mouse(150, 140, 1, 1, 1920, 1080);
        let index = manager.position(id).unwrap();
        assert_eq!((manager.windows[index].x, manager.windows[index].y), (140, 130));
        assert_eq!(manager.focused_terminal(), Some(1));
    }

    #[test]
    fn resizes_from_bottom_right_with_limits() {
        let mut manager = manager();
        let id = manager.windows[0].id;
        manager.handle_mouse(730, 450, 0, 1, 1920, 1080);
        manager.handle_mouse(800, 500, 1, 1, 1920, 1080);
        let index = manager.position(id).unwrap();
        assert_eq!((manager.windows[index].width, manager.windows[index].height), (710, 410));
        manager.handle_mouse(-1000, -1000, 1, 1, 1920, 1080);
        let index = manager.position(id).unwrap();
        assert_eq!((manager.windows[index].width, manager.windows[index].height), (240, 180));
    }

    #[test]
    fn taskbar_and_close_actions_are_reported() {
        let mut manager = manager();
        assert_eq!(manager.handle_mouse(20, 1060, 0, 1, 1920, 1080), Action::Shell);
        assert_eq!(manager.handle_mouse(700, 1060, 0, 1, 1920, 1080), Action::None);
        let id = manager.windows[0].id;
        let (close_x, close_y, _, _) = manager.windows[0].close_rect();
        let action = manager.handle_mouse(close_x + 2, close_y + 2, 0, 1, 1920, 1080);
        assert!(matches!(action, Action::Close(1, 10)));
        assert_eq!(manager.position(id), None);
    }

    #[test]
    fn clips_terminal_glyphs_to_the_window_body() {
        assert_eq!(clip_rect(10, 10, 20, 20, 15, 15, 10, 10), Some((15, 15, 10, 10)));
        assert_eq!(clip_rect(0, 0, 10, 10, 20, 20, 10, 10), None);
        assert_eq!(clip_rect(i32::MAX, 0, 20, 20, 0, 0, 100, 100), None);
    }

    #[test]
    fn removes_exited_shell_windows_and_reports_their_terminals() {
        let mut manager = manager();
        let mut pids = [0; MAX_WINDOWS];
        assert_eq!(manager.shell_pids(&mut pids), 2);
        assert_eq!(manager.remove_shell(11), Some(2));
        assert_eq!(manager.shell_pids(&mut pids), 1);
        assert_eq!(manager.remove_shell(99), None);
    }
}
