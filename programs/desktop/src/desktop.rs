//! The main loop: input, shell processes and painting.

use mantos_sdk as sdk;

use crate::canvas::{Canvas, Kernel, INK};
use crate::clipboard::{Keys, Memory, Paste, CAPACITY};
use crate::geometry::Rect;
use crate::scene::{Command, Menu, Scene, Summary, Target, SIZES};
use crate::session_manager::{Press, Window, MAX_WINDOWS, TITLE_HEIGHT};
use crate::settings;
use crate::terminal_screen::{Text, LINES, MAX_COLUMNS};
use crate::wallpaper::Wallpaper;

const KEY_RELEASED: u8 = 0x80;
const KEY_EXTENDED: u8 = 0xe0;
const KEY_ESCAPE: u8 = 0x01;
const KEY_CONTROL: u8 = 0x1d;
const KEY_LEFT_SHIFT: u8 = 0x2a;
const KEY_RIGHT_SHIFT: u8 = 0x36;
const KEY_ALT: u8 = 0x38;
const KEY_C: u8 = 0x2e;
const KEY_V: u8 = 0x2f;
/// These follow `KEY_EXTENDED`.
const KEY_PAGE_UP: u8 = 0x49;
const KEY_PAGE_DOWN: u8 = 0x51;

/// Lines to scroll for each step of the mouse wheel.
const WHEEL_LINES: isize = 3;
/// The System panel shows new CPU times this often.
const REFRESH_TICKS: u32 = 50;

struct Desktop {
    scene: Scene,
    cursor_x: i32,
    cursor_y: i32,
    left_pressed: bool,
    right_pressed: bool,
    /// The window in which the left button is selecting text.
    selecting: Option<u64>,
    clipboard: &'static mut Memory,
    clipboard_len: usize,
    /// For the layout at the time of the last paste.
    keys: Keys,
    pastes: [Option<Paste>; MAX_WINDOWS],
    extended_key: bool,
    shift: bool,
    control: bool,
    /// The columns and rows last reported to each terminal.
    sizes: [(usize, usize); MAX_WINDOWS],
    /// A screen size chosen in the menu.
    new_size: Option<(u32, u32)>,
}

/// Returns the command of a function key, given its scancode without the
/// released bit. These keys never reach a shell.
fn function_key(code: u8) -> Option<Command> {
    match code {
        0x3b => Some(Command::System),
        0x3c => Some(Command::NewShell),
        0x3d => Some(Command::NextWindow),
        0x3e => Some(Command::Zoom),
        0x40 => Some(Command::NextLayout),
        0x43 => Some(Command::Close),
        0x44 => Some(Command::Leave),
        _ => None,
    }
}

fn end_shell(id: u64, pid: u32) {
    let _ = sdk::kill(pid);
    let _ = sdk::wait(pid);
    let _ = sdk::terminal_close(id);
}

impl Desktop {
    fn new(
        screen: Rect,
        pid: u32,
        texts: [&'static mut Text; MAX_WINDOWS],
        clipboard: &'static mut Memory,
    ) -> Self {
        Self {
            scene: Scene::new(screen, pid, texts),
            cursor_x: screen.width / 2,
            cursor_y: screen.height / 2,
            left_pressed: false,
            right_pressed: false,
            selecting: None,
            clipboard,
            clipboard_len: 0,
            keys: Keys::EMPTY,
            pastes: [None; MAX_WINDOWS],
            extended_key: false,
            shift: false,
            control: false,
            sizes: [(0, 0); MAX_WINDOWS],
            new_size: None,
        }
    }

    /// Opens a window with a shell, which runs `command` first if there is one.
    fn open_shell(&mut self, command: Option<&str>) {
        if !self.scene.can_open() {
            return;
        }
        let terminal = sdk::terminal_create();
        let name = match terminal {
            1 => "1",
            2 => "2",
            3 => "3",
            4 => "4",
            _ => return,
        };
        let id = terminal as u64;
        let arguments = [name, command.unwrap_or("")];
        let count = 1 + usize::from(command.is_some());
        let pid = sdk::run_with_args("/bin/msh", &arguments[..count]);
        if pid <= 0 {
            let _ = sdk::terminal_close(id);
            return;
        }
        self.scene.terminals[id as usize - 1].clear();
        self.sizes[id as usize - 1] = (0, 0);
        self.pastes[id as usize - 1] = None;
        if !self.scene.windows.open(id, pid as u32) {
            end_shell(id, pid as u32);
        }
    }

    fn run(&mut self, command: Command) {
        let windows = &mut self.scene.windows;
        let focused = windows.focused().map(|window| window.id);
        match command {
            Command::NewShell => self.open_shell(None),
            Command::Program(command) => self.open_shell(Some(command)),
            Command::NextWindow => windows.focus_next(),
            Command::NextLayout => windows.arrange_next(),
            Command::Arrange(layout) => windows.arrange(layout),
            Command::System => self.scene.panel = !self.scene.panel,
            Command::Menu if self.scene.menu == Menu::Closed => {
                self.scene.menu = Menu::Main;
                return;
            }
            Command::Sizes => {
                self.scene.menu = Menu::Sizes;
                return;
            }
            Command::Menu => {}
            Command::Size(index) => {
                let (width, height) = SIZES[index];
                self.new_size = Some((width as u32, height as u32));
            }
            Command::Leave => self.leave(),
            Command::Zoom => {
                if let Some(id) = focused {
                    windows.zoom(id);
                }
            }
            Command::Close => {
                if let Some(Window { id, pid, .. }) = focused.and_then(|id| windows.close(id)) {
                    end_shell(id, pid);
                }
            }
        }
        self.scene.menu = Menu::Closed;
    }

    fn leave(&mut self) -> ! {
        for window in self.scene.windows.windows() {
            end_shell(window.id, window.pid);
        }
        sdk::exit(0)
    }

    fn press(&mut self) {
        let (x, y) = (self.cursor_x, self.cursor_y);
        let target = self.scene.target(x, y);
        if let Target::Command(command) = target {
            self.run(command);
            return;
        }
        self.scene.menu = Menu::Closed;
        let windows = &mut self.scene.windows;
        match target {
            // Clicking the button of the active shell hides it.
            Target::Shell(id) if windows.focused().is_some_and(|window| window.id == id) => {
                windows.hide(id);
            }
            Target::Shell(id) => windows.focus(id),
            Target::Windows => match windows.press(x, y) {
                Press::Close(window) => end_shell(window.id, window.pid),
                Press::Text(id) => self.start_selecting(id),
                Press::Inside | Press::Outside => {}
            },
            _ => {}
        }
    }

    fn start_selecting(&mut self, id: u64) {
        // Only one selection is shown at a time.
        for terminal in &mut self.scene.terminals {
            terminal.deselect();
        }
        if let Some(window) = self.scene.windows.window(id) {
            let (row, column) = window.text_position(self.cursor_x, self.cursor_y);
            self.scene.terminals[id as usize - 1].select(row, column);
            self.selecting = Some(id);
        }
    }

    /// Selects up to the pointer. Outside the window, moving it also scrolls.
    fn select(&mut self) {
        let Some(id) = self.selecting else { return };
        let Some(window) = self.scene.windows.window(id) else { return };
        let terminal = &mut self.scene.terminals[id as usize - 1];
        if self.cursor_y < window.rect.y + TITLE_HEIGHT {
            terminal.scroll(1);
        } else if self.cursor_y >= window.rect.bottom() {
            terminal.scroll(-1);
        }
        let (row, column) = window.text_position(self.cursor_x, self.cursor_y);
        terminal.extend_selection(row, column);
    }

    /// Copies the selection of a window, or else pastes into it.
    fn right_press(&mut self) {
        let (x, y) = (self.cursor_x, self.cursor_y);
        if self.scene.target(x, y) != Target::Windows {
            return;
        }
        self.scene.menu = Menu::Closed;
        let Some(Window { id, rect, .. }) = self.scene.windows.window_at(x, y).copied() else {
            return;
        };
        if y < rect.y + TITLE_HEIGHT {
            return;
        }
        self.scene.windows.focus(id);
        if !self.copy(id) {
            self.paste(id);
        }
    }

    /// Returns `false` if no text is selected.
    fn copy(&mut self, id: u64) -> bool {
        let terminal = &mut self.scene.terminals[id as usize - 1];
        if !terminal.has_selection() {
            return false;
        }
        // Text that is still being pasted is replaced.
        self.pastes = [None; MAX_WINDOWS];
        self.clipboard_len = terminal.copy(self.clipboard);
        terminal.deselect();
        true
    }

    fn paste(&mut self, id: u64) {
        let paste = &mut self.pastes[id as usize - 1];
        if self.clipboard_len != 0 && paste.is_none() {
            *paste = Some(Paste::START);
            self.keys = Keys::new(sdk::translate);
            self.scene.terminals[id as usize - 1].scroll_to_end();
        }
    }

    /// Sends as much pasted text as the terminals accept. The kernel wakes the
    /// desktop when a full one has been read.
    fn send_pastes(&mut self) {
        let text = &self.clipboard[..self.clipboard_len];
        for (index, paste) in self.pastes.iter_mut().enumerate() {
            while let Some(state) = *paste {
                let Some((scancode, next)) =
                    state.next(text, &self.keys, (self.control, self.shift))
                else {
                    *paste = None;
                    break;
                };
                if sdk::terminal_send(index as u64 + 1, scancode) != 0 {
                    break;
                }
                *paste = Some(next);
            }
        }
    }

    fn mouse(&mut self, event: &sdk::MouseEvent, screen: Rect) {
        if event.overflow != 0 {
            return;
        }
        self.cursor_x = (self.cursor_x + i32::from(event.dx)).clamp(0, screen.width - 1);
        // The mouse reports upward movement as positive.
        self.cursor_y = (self.cursor_y - i32::from(event.dy)).clamp(0, screen.height - 1);
        let pressed = event.left != 0;
        if self.left_pressed {
            self.scene.windows.drag_to(self.cursor_x, self.cursor_y);
            self.select();
            if !pressed {
                self.scene.windows.release();
                self.selecting = None;
            }
        } else if pressed {
            self.press();
        } else if event.right != 0 && !self.right_pressed {
            self.right_press();
        }
        self.left_pressed = pressed;
        self.right_pressed = event.right != 0;
        if event.wheel != 0 {
            self.wheel(isize::from(event.wheel));
            self.select();
        }
    }

    /// Scrolls the window under the pointer, which need not be the active one.
    fn wheel(&mut self, steps: isize) {
        let (x, y) = (self.cursor_x, self.cursor_y);
        if self.scene.target(x, y) != Target::Windows {
            return;
        }
        if let Some(id) = self.scene.windows.window_at(x, y).map(|window| window.id) {
            self.scene.terminals[id as usize - 1].scroll(steps * WHEEL_LINES);
        }
    }

    fn key(&mut self, scancode: u8) {
        if scancode == KEY_EXTENDED {
            // Held back until the next byte tells which key it is.
            self.extended_key = true;
            return;
        }
        let extended = core::mem::replace(&mut self.extended_key, false);
        let pressed = scancode & KEY_RELEASED == 0;
        let code = scancode & !KEY_RELEASED;
        match code {
            KEY_CONTROL => self.control = pressed,
            // Keyboards send extended shift codes that no key was pressed for.
            KEY_LEFT_SHIFT | KEY_RIGHT_SHIFT if !extended => self.shift = pressed,
            _ => {}
        }
        if !extended {
            if let Some(command) = function_key(code) {
                if pressed {
                    self.run(command);
                }
                return;
            }
            if scancode == KEY_ESCAPE && self.scene.menu != Menu::Closed {
                self.scene.menu = Menu::Closed;
                return;
            }
        }
        let Some(id) = self.scene.windows.focused().map(|window| window.id) else {
            return;
        };
        if pressed && !extended && self.control && self.shift {
            match code {
                KEY_C => {
                    self.copy(id);
                    return;
                }
                KEY_V => return self.paste(id),
                _ => {}
            }
        }
        let terminal = &mut self.scene.terminals[id as usize - 1];
        if extended && self.shift && matches!(code, KEY_PAGE_UP | KEY_PAGE_DOWN) {
            let page = terminal.visible_rows().max(2) as isize - 1;
            if pressed {
                terminal.scroll(if code == KEY_PAGE_UP { page } else { -page });
            }
            return;
        }
        let modifier = matches!(code, KEY_CONTROL | KEY_LEFT_SHIFT | KEY_RIGHT_SHIFT | KEY_ALT);
        if pressed && !modifier {
            terminal.scroll_to_end();
        }
        let paste = &mut self.pastes[id as usize - 1];
        if pressed && !extended && self.control && code == KEY_C {
            let pasting = paste.take().is_some();
            if sdk::terminal_interrupt(id) == 0 {
                return;
            }
            if pasting {
                let _ = sdk::terminal_send(id, KEY_LEFT_SHIFT | KEY_RELEASED);
            }
            // The shell may have missed this key while a program was running.
            let _ = sdk::terminal_send(id, KEY_CONTROL);
        }
        if paste.is_some() {
            // Keys must not get mixed into the text. Usually it has arrived
            // long before the next key; if not, the terminal is full anyway.
            return;
        }
        if extended {
            let _ = sdk::terminal_send(id, KEY_EXTENDED);
        }
        let _ = sdk::terminal_send(id, scancode);
    }

    /// Uses another screen size and its wallpaper. Everything must be painted
    /// afterwards. Returns `false` if the display does not support the size.
    fn change_size(&mut self, size: (u32, u32), info: &mut sdk::GraphicsInfo) -> bool {
        if size == (info.width, info.height)
            || !sdk::graphics_mode(size.0, size.1)
            || !sdk::graphics_info(info)
        {
            return false;
        }
        if let Some(wallpaper) = self.scene.wallpaper.take() {
            wallpaper.unload();
        }
        let screen = Rect::new(0, 0, size.0 as i32, size.1 as i32);
        self.scene.set_screen(screen);
        self.scene.wallpaper = Wallpaper::load(info);
        self.cursor_x = self.cursor_x.min(screen.width - 1);
        self.cursor_y = self.cursor_y.min(screen.height - 1);
        true
    }

    fn report_sizes(&mut self) {
        for window in self.scene.windows.windows() {
            let size = (window.columns(), window.rows());
            let reported = &mut self.sizes[window.id as usize - 1];
            if *reported != size {
                *reported = size;
                let _ = sdk::terminal_resize(window.id, size.0, size.1);
            }
        }
    }

    fn read_terminal(&mut self, id: u64) {
        let mut buffer = [0u8; 1024];
        loop {
            let length = sdk::terminal_recv(id, &mut buffer);
            if length <= 0 {
                break;
            }
            let length = (length as usize).min(buffer.len());
            self.scene.terminals[id as usize - 1].write(&buffer[..length]);
        }
    }

    /// Reads new text and removes the windows of shells that have ended.
    fn update_shells(&mut self) {
        let known = sdk::processes(&mut self.scene.processes);
        for id in 1..=MAX_WINDOWS as u64 {
            let Some(pid) = self.scene.windows.window(id).map(|window| window.pid) else {
                continue;
            };
            self.read_terminal(id);
            let running = self.scene.processes.processes.iter().any(|process| {
                process.id == u64::from(pid)
                    && matches!(
                        process.state,
                        sdk::PROCESS_READY | sdk::PROCESS_RUNNING | sdk::PROCESS_BLOCKED
                    )
            });
            if known && !running {
                self.scene.windows.close(id);
                let _ = sdk::wait(pid);
                let _ = sdk::terminal_close(id);
            }
        }
    }
}

// Too large for the stack. All zero, so it takes no space in the program file.
static mut TEXTS: [Text; MAX_WINDOWS] = [[[0; MAX_COLUMNS]; LINES]; MAX_WINDOWS];
static mut CLIPBOARD: Memory = [0; CAPACITY];

pub fn run(mut info: sdk::GraphicsInfo) -> ! {
    let screen = Rect::new(0, 0, info.width as i32, info.height as i32);
    let color = info.rgb(INK[0], INK[1], INK[2]);
    let texts = unsafe { &mut *core::ptr::addr_of_mut!(TEXTS) };
    let clipboard = unsafe { &mut *core::ptr::addr_of_mut!(CLIPBOARD) };
    let mut desktop = Desktop::new(screen, sdk::getpid(), texts.each_mut(), clipboard);
    let saved = settings::load().is_some_and(|size| desktop.change_size(size, &mut info));
    if !saved {
        desktop.scene.wallpaper = Wallpaper::load(&info);
    }
    let mut canvas = Canvas::new(info, Kernel);
    let mut painted: Option<Summary> = None;
    let mut event = sdk::MouseEvent::EMPTY;
    while sdk::mouse_event(&mut event) {}

    loop {
        desktop.update_shells();
        let cursor = (desktop.cursor_x, desktop.cursor_y);
        while sdk::mouse_event(&mut event) {
            desktop.mouse(&event, canvas.screen());
        }
        loop {
            let scancode = sdk::read_char();
            if scancode == 0 {
                break;
            }
            desktop.key(scancode);
        }
        desktop.send_pastes();
        if let Some(size) = desktop.new_size.take() {
            if desktop.change_size(size, &mut info) {
                // Without a disk to write to, the size lasts until the end.
                let _ = settings::save(size);
                canvas = Canvas::new(info, Kernel);
                painted = None;
            }
        }

        desktop.scene.fit_terminals();
        desktop.report_sizes();
        let summary = desktop.scene.summary();
        let damage = desktop
            .scene
            .damage(painted.as_ref(), &summary)
            .union(desktop.scene.take_text_damage());
        painted = Some(summary);
        if !damage.is_empty() {
            canvas.begin(damage);
            desktop.scene.paint(&mut canvas);
            if !canvas.finish() {
                sdk::exit(1);
            }
        }
        // Moving the cursor also shows what was painted.
        let moved = cursor != (desktop.cursor_x, desktop.cursor_y);
        if (moved || !damage.is_empty())
            && !sdk::graphics_cursor(desktop.cursor_x, desktop.cursor_y, color)
        {
            sdk::exit(1);
        }
        sdk::wait_event(REFRESH_TICKS);
    }
}
