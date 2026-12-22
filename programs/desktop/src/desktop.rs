//! The main loop: input, shell processes and painting.

use core::mem::MaybeUninit;

use mantos_sdk as sdk;

use crate::canvas::{Canvas, Kernel, INK};
use crate::geometry::Rect;
use crate::scene::{Command, Scene, Summary, Target};
use crate::session_manager::{Press, Window, MAX_WINDOWS};

const KEY_RELEASED: u8 = 0x80;
const KEY_EXTENDED: u8 = 0xe0;
const KEY_ESCAPE: u8 = 0x01;

struct Desktop {
    scene: Scene,
    cursor_x: i32,
    cursor_y: i32,
    left_pressed: bool,
    extended_key: bool,
    /// The columns and rows last reported to each terminal.
    sizes: [(usize, usize); MAX_WINDOWS],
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
    fn new(screen: Rect, pid: u32) -> Self {
        Self {
            scene: Scene::new(screen, pid),
            cursor_x: screen.width / 2,
            cursor_y: screen.height / 2,
            left_pressed: false,
            extended_key: false,
            sizes: [(0, 0); MAX_WINDOWS],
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
            Command::Menu => self.scene.menu = !self.scene.menu,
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
        self.scene.menu &= command == Command::Menu;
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
        self.scene.menu = false;
        let windows = &mut self.scene.windows;
        match target {
            // Clicking the button of the active shell hides it.
            Target::Shell(id) if windows.focused().is_some_and(|window| window.id == id) => {
                windows.hide(id);
            }
            Target::Shell(id) => windows.focus(id),
            Target::Windows => {
                if let Press::Close(window) = windows.press(x, y) {
                    end_shell(window.id, window.pid);
                }
            }
            _ => {}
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
            if !pressed {
                self.scene.windows.release();
            }
        } else if pressed {
            self.press();
        }
        self.left_pressed = pressed;
    }

    fn key(&mut self, scancode: u8) {
        let extended = core::mem::replace(&mut self.extended_key, scancode == KEY_EXTENDED);
        if !extended {
            if let Some(command) = function_key(scancode & !KEY_RELEASED) {
                if scancode & KEY_RELEASED == 0 {
                    self.run(command);
                }
                return;
            }
            if scancode == KEY_ESCAPE && self.scene.menu {
                self.scene.menu = false;
                return;
            }
        }
        if let Some(window) = self.scene.windows.focused() {
            let _ = sdk::terminal_send(window.id, scancode);
        }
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

// Too large for the stack, and left out of the program file.
static mut DESKTOP: MaybeUninit<Desktop> = MaybeUninit::uninit();

pub fn run(info: sdk::GraphicsInfo) -> ! {
    let mut canvas = Canvas::new(info, Kernel);
    let screen = canvas.screen();
    let color = info.rgb(INK[0], INK[1], INK[2]);
    let storage = unsafe { &mut *core::ptr::addr_of_mut!(DESKTOP) };
    let desktop = storage.write(Desktop::new(screen, sdk::getpid()));
    let mut painted: Option<Summary> = None;
    let mut event = sdk::MouseEvent::EMPTY;
    while sdk::mouse_event(&mut event) {}

    loop {
        desktop.update_shells();
        let cursor = (desktop.cursor_x, desktop.cursor_y);
        while sdk::mouse_event(&mut event) {
            desktop.mouse(&event, screen);
        }
        loop {
            let scancode = sdk::read_char();
            if scancode == 0 {
                break;
            }
            desktop.key(scancode);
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
        sdk::yield_now();
    }
}
