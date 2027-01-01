//! The main loop: input, shell processes and painting.

use mantos_sdk as sdk;

use crate::canvas::{Canvas, Kernel, INK};
use crate::clipboard::{Keys, Memory, Paste, CAPACITY};
use crate::geometry::Rect;
use crate::gui_screen::GuiScreen;
use crate::scene::{
    gui_content, Command, Menu, Scene, Summary, Target, SIZES,
};
use crate::session_manager::{Press, Window, WindowKind, MAX_WINDOWS, TITLE_HEIGHT};
use crate::settings;
use mantos_sdk::terminal_screen::{Text, LINES, MAX_COLUMNS};
use crate::wallpaper::Wallpaper;
use mantos_gui::{encode_input, Input, INPUT_PACKET_SIZE};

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
/// The taskbar system area shows new process counts this often.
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
    /// The columns and rows last reported to each terminal or GUI content area.
    sizes: [(usize, usize); MAX_WINDOWS],
    /// The GUI window that received the current left-button press.
    gui_press: Option<u64>,
    last_focused: Option<u64>,
    /// A screen size chosen in the menu.
    new_size: Option<(u32, u32)>,
    large_gui: [usize; MAX_WINDOWS],
    /// Pixels of the screen per pixel of the desktop, in each direction.
    scale: u32,
}

/// Returns the command of a function key, given its scancode without the
/// released bit. These keys never reach a shell.
fn function_key(code: u8) -> Option<Command> {
    match code {
        0x3b => Some(Command::TaskManager),
        0x3c => Some(Command::NewShell),
        0x3d => Some(Command::NextWindow),
        0x3e => Some(Command::Zoom),
        0x40 => Some(Command::NextLayout),
        0x41 => Some(Command::Notepad),
        0x42 => Some(Command::Calculator),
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

fn gui_key_inputs(extended: bool, scancode: u8) -> ([Input; 2], usize) {
    let first = if extended {
        Input::Key(KEY_EXTENDED)
    } else {
        Input::Key(scancode)
    };
    ([first, Input::Key(scancode)], if extended { 2 } else { 1 })
}

fn decimal(mut value: u32, output: &mut [u8]) -> Option<usize> {
    let mut digits = [0u8; 10];
    let mut start = digits.len();
    if value == 0 {
        start -= 1;
        digits[start] = b'0';
    }
    while value != 0 {
        start -= 1;
        digits[start] = b'0' + (value % 10) as u8;
        value /= 10;
    }
    let length = digits.len() - start;
    output.get_mut(..length)?.copy_from_slice(&digits[start..]);
    Some(length)
}

impl Desktop {
    fn new(
        screen: Rect,
        texts: [&'static mut Text; MAX_WINDOWS],
        guis: &'static mut [GuiScreen; MAX_WINDOWS],
        clipboard: &'static mut Memory,
    ) -> Self {
        Self {
            scene: Scene::new(screen, texts, guis),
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
            gui_press: None,
            last_focused: None,
            new_size: None,
            large_gui: [0; MAX_WINDOWS],
            scale: 1,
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

    fn ensure_large_gui_storage(&mut self, id: u64) -> bool {
        let index = id as usize - 1;
        if self.large_gui[index] != 0 {
            return true;
        }
        let length = mantos_gui::LARGE_FRAME_PAYLOAD * 2;
        let address = sdk::memory_map(length);
        if address <= 0 {
            return false;
        }
        let storage = unsafe {
            core::slice::from_raw_parts_mut(address as *mut u8, length)
        };
        let (decoder, frame) = storage.split_at_mut(mantos_gui::LARGE_FRAME_PAYLOAD);
        self.scene.gui[index].set_large_storage(decoder, frame);
        self.large_gui[index] = address as usize;
        true
    }

    fn release_large_gui(&mut self, id: u64) {
        let index = id as usize - 1;
        self.scene.gui[index].clear_large_storage();
        let address = core::mem::take(&mut self.large_gui[index]);
        if address != 0 {
            let _ = sdk::memory_unmap(address, mantos_gui::LARGE_FRAME_PAYLOAD * 2);
        }
    }

    fn end_window(&mut self, window: Window) {
        end_shell(window.id, window.pid);
        if window.kind.is_gui() {
            self.release_large_gui(window.id);
        }
    }

    /// Opens a graphical application without putting a shell in its window.
    fn open_gui_application(&mut self, path: &str, kind: WindowKind) {
        self.open_gui_application_with_argument(path, kind, None);
    }

    fn open_gui_application_with_argument(
        &mut self,
        path: &str,
        kind: WindowKind,
        argument: Option<&str>,
    ) {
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
        if kind.needs_large_gui() && !self.ensure_large_gui_storage(id)
        {
            let _ = sdk::terminal_close(id);
            return;
        }
        let arguments = [name, argument.unwrap_or("")];
        let pid = sdk::run_with_args(
            path,
            if argument.is_some() { &arguments[..] } else { &arguments[..1] },
        );
        if pid <= 0 {
            let _ = sdk::terminal_close(id);
            if kind.needs_large_gui() {
                self.release_large_gui(id);
            }
            return;
        }
        self.scene.gui[id as usize - 1].reset();
        self.sizes[id as usize - 1] = (0, 0);
        self.gui_press = None;
        if !self.scene.windows.open_gui_kind(id, pid as u32, kind) {
            end_shell(id, pid as u32);
            if kind.needs_large_gui() {
                self.release_large_gui(id);
            }
        }
    }

    fn open_calculator(&mut self) {
        self.open_gui_application("/bin/calc", WindowKind::Calculator);
    }

    fn open_notepad(&mut self) {
        self.open_gui_application("/bin/notepad", WindowKind::Notepad);
    }

    fn open_file_explorer(&mut self) {
        self.open_gui_application("/bin/explorer", WindowKind::FileExplorer);
    }

    fn open_wifi_settings(&mut self) {
        self.open_gui_application("/bin/wifi", WindowKind::Wifi);
    }

    fn open_control_panel(&mut self) {
        self.open_gui_application("/bin/control-panel", WindowKind::ControlPanel);
    }

    fn open_task_manager(&mut self) {
        let mut buffer = [0u8; 10];
        let Some(length) = decimal(sdk::getpid(), &mut buffer) else {
            return;
        };
        let argument = core::str::from_utf8(&buffer[..length]).unwrap_or("");
        self.open_gui_application_with_argument(
            "/bin/taskmanager",
            WindowKind::TaskManager,
            Some(argument),
        );
    }

    fn run(&mut self, command: Command) {
        let windows = &mut self.scene.windows;
        let focused = windows.focused().map(|window| window.id);
        match command {
            Command::NewShell => self.open_shell(None),
            Command::Calculator => self.open_calculator(),
            Command::Notepad => self.open_notepad(),
            Command::FileExplorer => self.open_file_explorer(),
            Command::WifiSettings => self.open_wifi_settings(),
            Command::TaskManager => self.open_task_manager(),
            Command::ControlPanel => self.open_control_panel(),
            Command::Program(command) => self.open_shell(Some(command)),
            Command::NextWindow => windows.focus_next(),
            Command::NextLayout => windows.arrange_next(),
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
                if let Some(window) = focused.and_then(|id| windows.close(id)) {
                    self.end_window(window);
                }
            }
        }
        self.scene.menu = Menu::Closed;
    }

    fn leave(&mut self) -> ! {
        for index in 0..MAX_WINDOWS {
            if let Some(window) = self.scene.windows.window(index as u64 + 1).copied() {
                self.end_window(window);
            }
        }
        sdk::exit(0)
    }

    /// Returns `false` if the click only closed a menu, so that the window
    /// below must not get it.
    fn press(&mut self) -> bool {
        let (x, y) = (self.cursor_x, self.cursor_y);
        let target = self.scene.target(x, y);
        if let Target::Command(command) = target {
            self.run(command);
            return true;
        }
        let dismisses = self.scene.menu != Menu::Closed && target == Target::Windows;
        self.scene.menu = Menu::Closed;
        if dismisses {
            return false;
        }
        let windows = &mut self.scene.windows;
        let mut closed = None;
        match target {
            // Clicking the button of the active window hides it.
            Target::Task(id) if windows.focused().is_some_and(|window| window.id == id) => {
                windows.hide(id);
            }
            Target::Task(id) => windows.focus(id),
            Target::Windows => match windows.press(x, y) {
                Press::Close(window) => closed = Some(window),
                Press::Text(id) => {
                    if self.scene.windows.window(id).is_some_and(|window| {
                        window.kind.is_gui()
                    }) {
                        self.gui_press = Some(id);
                    } else {
                        self.start_selecting(id);
                    }
                }
                Press::Inside | Press::Outside => {}
            },
            _ => {}
        }
        if let Some(window) = closed {
            self.end_window(window);
        }
        true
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
        if self.scene.menu != Menu::Closed {
            self.scene.menu = Menu::Closed;
            return;
        }
        let Some(Window { id, rect, kind, .. }) = self.scene.windows.window_at(x, y).copied() else {
            return;
        };
        if kind != WindowKind::Terminal || y < rect.y + TITLE_HEIGHT {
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

    fn send_input(id: u64, input: Input) {
        let mut packet = [0; INPUT_PACKET_SIZE];
        encode_input(input, &mut packet);
        for &byte in &packet {
            loop {
                let result = sdk::terminal_send(id, byte);
                if result == 0 {
                    break;
                }
                if result != -3 {
                    return;
                }
                sdk::wait_event(1);
            }
        }
    }

    fn route_gui_mouse(&self, left: bool, right: bool, wheel: Option<i8>) {
        let id = self.gui_press.or_else(|| {
            // Not through the taskbar or the menu.
            if self.scene.target(self.cursor_x, self.cursor_y) != Target::Windows {
                return None;
            }
            self.scene.windows.window_at(self.cursor_x, self.cursor_y).and_then(|window| {
                (window.kind.is_gui()).then_some(window.id)
            })
        });
        let Some(id) = id else {
            return;
        };
        let Some(window) = self.scene.windows.window(id) else {
            return;
        };
        if let Some(steps) = wheel {
            Self::send_input(id, Input::Wheel(steps));
            return;
        }
        let content = gui_content(window.rect);
        let x = (self.cursor_x - content.x).clamp(i16::MIN as i32, i16::MAX as i32) as i16;
        let y = (self.cursor_y - content.y).clamp(i16::MIN as i32, i16::MAX as i32) as i16;
        let buttons = u8::from(left) | (u8::from(right) << 1);
        Self::send_input(id, Input::Mouse { x, y, buttons });
    }

    fn mouse(&mut self, event: &sdk::MouseEvent, screen: Rect) {
        if event.overflow != 0 {
            return;
        }
        self.cursor_x = (self.cursor_x + i32::from(event.dx)).clamp(0, screen.width - 1);
        // The mouse reports upward movement as positive.
        self.cursor_y = (self.cursor_y - i32::from(event.dy)).clamp(0, screen.height - 1);
        let pressed = event.left != 0;
        let right = event.right != 0;
        // A press that closed a menu is not for the window below.
        let mut consumed = false;
        if self.left_pressed {
            self.scene.windows.drag_to(self.cursor_x, self.cursor_y);
            self.select();
            if !pressed {
                self.scene.windows.release();
                self.selecting = None;
            }
        } else if pressed {
            self.gui_press = None;
            consumed = !self.press();
        } else if right && !self.right_pressed {
            consumed = self.scene.menu != Menu::Closed;
            self.right_press();
        }
        if event.wheel != 0 {
            self.wheel(isize::from(event.wheel));
            self.select();
        }
        let wheel = (event.wheel != 0).then(|| event.wheel.clamp(-128, 127) as i8);
        if !consumed
            && (wheel.is_some() || self.gui_press.is_some() || !pressed || !self.left_pressed)
        {
            self.route_gui_mouse(pressed, right, wheel);
        }
        if !pressed {
            self.gui_press = None;
        }
        self.left_pressed = pressed;
        self.right_pressed = right;
    }

    /// Scrolls the window under the pointer, which need not be the active one.
    fn wheel(&mut self, steps: isize) {
        let (x, y) = (self.cursor_x, self.cursor_y);
        if self.scene.target(x, y) != Target::Windows {
            return;
        }
        if let Some(window) = self.scene.windows.window_at(x, y) {
            if window.kind == WindowKind::Terminal {
                self.scene.terminals[window.id as usize - 1].scroll(steps * WHEEL_LINES);
            }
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
        if let Some(window) = self.scene.windows.focused() {
            if window.kind.is_gui() {
                let (inputs, count) = gui_key_inputs(extended, scancode);
                for input in &inputs[..count] {
                    Self::send_input(window.id, *input);
                }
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
        self.scene.wallpaper = Wallpaper::load(info, self.scale);
        self.cursor_x = self.cursor_x.min(screen.width - 1);
        self.cursor_y = self.cursor_y.min(screen.height - 1);
        true
    }

    fn report_sizes(&mut self) {
        let focused = self.scene.windows.focused().map(|window| window.id);
        if focused != self.last_focused {
            for index in 0..self.scene.windows.windows().len() {
                let window = self.scene.windows.windows()[index];
                if window.kind.is_gui() {
                    Self::send_input(window.id, Input::Focus(Some(window.id) == focused));
                }
            }
            self.last_focused = focused;
        }
        for index in 0..self.scene.windows.windows().len() {
            let window = self.scene.windows.windows()[index];
            let reported = &mut self.sizes[window.id as usize - 1];
            match window.kind {
                WindowKind::Terminal => {
                    let size = (window.columns(), window.rows());
                    if *reported != size {
                        *reported = size;
                        let _ = sdk::terminal_resize(window.id, size.0, size.1);
                    }
                }
                WindowKind::Calculator
                | WindowKind::Notepad
                | WindowKind::FileExplorer
                | WindowKind::Wifi
                | WindowKind::TaskManager
                | WindowKind::ControlPanel => {
                    let content = gui_content(window.rect);
                    let size = (
                        content.width.max(1) as usize,
                        content.height.max(1) as usize,
                    );
                    if *reported != size {
                        *reported = size;
                        Self::send_input(
                            window.id,
                            Input::Resize {
                                width: u16::try_from(size.0).unwrap_or(u16::MAX),
                                height: u16::try_from(size.1).unwrap_or(u16::MAX),
                            },
                        );
                    }
                }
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

    fn read_gui(&mut self, id: u64) {
        let mut buffer = [0u8; 1024];
        loop {
            let length = sdk::terminal_recv(id, &mut buffer);
            if length <= 0 {
                break;
            }
            let length = (length as usize).min(buffer.len());
            for &byte in &buffer[..length] {
                self.scene.gui[id as usize - 1].push(byte);
            }
        }
    }

    /// Reads new output and removes windows whose processes have ended.
    fn update_shells(&mut self) {
        self.scene.refresh_processes();
        for id in 1..=MAX_WINDOWS as u64 {
            let Some(window) = self.scene.windows.window(id).copied() else {
                continue;
            };
            let pid = window.pid;
            match window.kind {
                WindowKind::Terminal => self.read_terminal(id),
                WindowKind::Calculator
                | WindowKind::Notepad
                | WindowKind::FileExplorer
                | WindowKind::Wifi
                | WindowKind::TaskManager
                | WindowKind::ControlPanel => self.read_gui(id),
            }
            let running = sdk::find_process(u64::from(pid)).is_some_and(|process| {
                matches!(
                    process.state,
                    sdk::PROCESS_READY | sdk::PROCESS_RUNNING | sdk::PROCESS_BLOCKED
                )
            });
            if !running {
                self.scene.windows.close(id);
                if window.kind.is_gui() {
                    self.release_large_gui(id);
                }
                let _ = sdk::wait(pid);
                let _ = sdk::terminal_close(id);
            }
        }
    }
}

static mut TEXTS: [Text; MAX_WINDOWS] = [[[0; MAX_COLUMNS]; LINES]; MAX_WINDOWS];
static mut GUI_SCREENS: [GuiScreen; MAX_WINDOWS] = [
    GuiScreen::new(),
    GuiScreen::new(),
    GuiScreen::new(),
    GuiScreen::new(),
];
static mut CLIPBOARD: Memory = [0; CAPACITY];

pub fn run(mut info: sdk::GraphicsInfo) -> ! {
    let screen = Rect::new(0, 0, info.width as i32, info.height as i32);
    let color = info.rgb(INK[0], INK[1], INK[2]);
    let texts = unsafe { &mut *core::ptr::addr_of_mut!(TEXTS) };
    let guis = unsafe { &mut *core::ptr::addr_of_mut!(GUI_SCREENS) };
    let clipboard = unsafe { &mut *core::ptr::addr_of_mut!(CLIPBOARD) };
    let mut desktop = Desktop::new(screen, texts.each_mut(), guis, clipboard);
    desktop.scale = sdk::graphics_scale();
    desktop.scene.offered = SIZES.map(|(width, height)| {
        sdk::graphics_mode_fits(width as u32, height as u32)
    });
    let saved = settings::load().is_some_and(|size| desktop.change_size(size, &mut info));
    if !saved {
        desktop.scene.wallpaper = Wallpaper::load(&info, desktop.scale);
    }
    let mut canvas = Canvas::new(info, Kernel);
    canvas.scale = desktop.scale;
    let mut painted: Option<Summary> = None;
    let mut last_present = sdk::ticks();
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
                canvas.scale = desktop.scale;
                painted = None;
            }
        }

        desktop.scene.fit_terminals();
        desktop.report_sizes();
        let summary = desktop.scene.summary();
        let damage = desktop
            .scene
            .damage(painted.as_ref(), &summary)
            .union(desktop.scene.take_text_damage())
            .union(desktop.scene.take_gui_damage());
        painted = Some(summary);
        if !damage.is_empty() {
            canvas.begin(damage);
            desktop.scene.paint(&mut canvas);
            if !canvas.finish() {
                sdk::exit(1);
            }
            desktop.scene.gui_painted(damage);
        }
        let moved = cursor != (desktop.cursor_x, desktop.cursor_y);
        let now = sdk::ticks();
        let heartbeat = now - last_present >= 200;
        if moved || !damage.is_empty() {
            // Moving the cursor also shows what was painted.
            if !sdk::graphics_cursor(desktop.cursor_x, desktop.cursor_y, color) {
                sdk::exit(1);
            }
        } else if heartbeat && !sdk::graphics_present() {
            sdk::exit(1);
        }
        if moved || !damage.is_empty() || heartbeat {
            last_present = now;
        }
        sdk::wait_event(REFRESH_TICKS);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn gui_arrow_keys_keep_the_extended_prefix() {
        let (inputs, count) = gui_key_inputs(true, 0x50);
        assert_eq!(&inputs[..count], &[Input::Key(0xe0), Input::Key(0x50)]);
        let (inputs, count) = gui_key_inputs(false, 0x1c);
        assert_eq!(&inputs[..count], &[Input::Key(0x1c)]);
    }

    #[test]
    fn f1_launches_task_manager() {
        assert_eq!(function_key(0x3b), Some(Command::TaskManager));
        assert!(crate::scene::MENU
            .iter()
            .any(|(_, key, command)| *key == "F1" && *command == Command::TaskManager));
    }

    #[test]
    fn control_panel_has_a_menu_launcher() {
        assert!(crate::scene::MENU.iter().any(|(name, _, command)| {
            *name == "Control Panel" && *command == Command::ControlPanel
        }));
        assert!(WindowKind::ControlPanel.is_gui());
        assert!(WindowKind::ControlPanel.needs_large_gui());
    }

    #[test]
    fn desktop_pid_argument_is_bounded_decimal() {
        let mut output = [0; 10];
        assert_eq!(decimal(0, &mut output), Some(1));
        assert_eq!(&output[..1], b"0");
        assert_eq!(decimal(u32::MAX, &mut output), Some(10));
        assert_eq!(&output, b"4294967295");
        assert_eq!(decimal(u32::MAX, &mut output[..9]), None);
    }
}
