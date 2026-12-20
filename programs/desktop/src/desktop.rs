use mantos_sdk as sdk;

#[path = "compositor.rs"]
pub mod compositor;

use self::compositor::{Compositor, DirtyRegion, DrawTarget, Rect};
use super::session_manager;
use super::terminal_screen::TerminalScreen;

const CURSOR_SIZE: i32 = 16;
const MAX_DRAW_COMMANDS: usize = 256;

pub struct Canvas {
    info: sdk::GraphicsInfo,
    commands: [sdk::DrawCommand; MAX_DRAW_COMMANDS],
    len: usize,
    failed: bool,
    clip: Option<Rect>,
    dirty: DirtyRegion,
}

impl Canvas {
    pub fn new(info: sdk::GraphicsInfo) -> Self {
        Self {
            info,
            commands: [sdk::DrawCommand::pixel(0, 0, 0); MAX_DRAW_COMMANDS],
            len: 0,
            failed: false,
            clip: None,
            dirty: DirtyRegion::EMPTY,
        }
    }

    pub fn width(&self) -> u32 {
        self.info.width
    }

    pub fn height(&self) -> u32 {
        self.info.height
    }

    pub fn rgb(&self, red: u8, green: u8, blue: u8) -> u32 {
        self.info.rgb(red, green, blue)
    }

    fn clipped(&self, rect: Rect) -> Option<Rect> {
        let rect = rect.intersect(Rect::full(self.info.width, self.info.height))?;
        match self.clip {
            Some(clip) => rect.intersect(clip),
            None => Some(rect),
        }
    }

    pub fn set_pixel(&mut self, x: u32, y: u32, color: u32) {
        if x >= self.width()
            || y >= self.height()
            || self
                .clip
                .is_some_and(|clip| !clip.contains(i64::from(x), i64::from(y)))
        {
            return;
        }
        self.push(sdk::DrawCommand::pixel(x as i32, y as i32, color));
        self.dirty.mark(Rect::new(x as i32, y as i32, 1, 1));
    }

    pub fn fill_rect(&mut self, x: i32, y: i32, width: i32, height: i32, color: u32) {
        let Some(rect) = self.clipped(Rect::new(x, y, width, height)) else {
            return;
        };
        self.push(sdk::DrawCommand::rect(rect.x, rect.y, rect.width, rect.height, color));
        self.dirty.mark(rect);
    }

    fn push(&mut self, command: sdk::DrawCommand) {
        if self.failed {
            return;
        }
        if self.len == MAX_DRAW_COMMANDS && !self.flush() {
            return;
        }
        self.commands[self.len] = command;
        self.len += 1;
    }

    fn flush(&mut self) -> bool {
        if self.len != 0 {
            self.failed |= !sdk::graphics_draw(&self.commands[..self.len]);
            self.len = 0;
        }
        !self.failed
    }

    fn present(&mut self) -> bool {
        let presented = self.flush() && sdk::graphics_present();
        if presented {
            self.dirty.clear();
        }
        presented
    }
}

impl DrawTarget for Canvas {
    fn graphics_info(&self) -> sdk::GraphicsInfo {
        self.info
    }

    fn width(&self) -> u32 {
        Canvas::width(self)
    }

    fn height(&self) -> u32 {
        Canvas::height(self)
    }

    fn set_clip(&mut self, clip: Option<Rect>) {
        self.clip = clip;
    }

    fn rgb(&self, red: u8, green: u8, blue: u8) -> u32 {
        self.info.rgb(red, green, blue)
    }

    fn fill_rect(&mut self, x: i32, y: i32, width: i32, height: i32, color: u32) {
        Canvas::fill_rect(self, x, y, width, height, color);
    }

    fn set_pixel(&mut self, x: u32, y: u32, color: u32) {
        Canvas::set_pixel(self, x, y, color);
    }
}

fn cursor_color(canvas: &Canvas, buttons: u8) -> u32 {
    match buttons {
        1 => canvas.rgb(255, 0, 0),
        2 => canvas.rgb(0, 255, 0),
        4 => canvas.rgb(0, 0, 255),
        _ => canvas.rgb(255, 255, 255),
    }
}

static mut SCREENS: [TerminalScreen; session_manager::MAX_WINDOWS] =
    [TerminalScreen::new(); session_manager::MAX_WINDOWS];
static mut COMPOSITOR: Compositor = Compositor::new();

fn screens() -> &'static mut [TerminalScreen; session_manager::MAX_WINDOWS] {
    unsafe { &mut *core::ptr::addr_of_mut!(SCREENS) }
}

fn compositor() -> &'static mut Compositor {
    unsafe { &mut *core::ptr::addr_of_mut!(COMPOSITOR) }
}

fn draw_desktop(canvas: &mut Canvas) {
    let snapshot = session_manager::snapshot();
    let Some(region) = compositor().dirty_region(&snapshot, canvas.width(), canvas.height()) else {
        return;
    };
    compositor().render(canvas, snapshot, screens(), Some(region));
}

fn invalidate_all() {
    compositor().invalidate_all();
}

fn create_shell() {
    let terminal = sdk::terminal_create();
    if terminal <= 0 || terminal > session_manager::MAX_WINDOWS as i64 {
        return;
    }
    let id = match terminal {
        1 => "1",
        2 => "2",
        3 => "3",
        _ => "4",
    };
    let pid = sdk::run_with_args("/bin/msh", &[id]);
    if pid <= 0 {
        let _ = sdk::terminal_close(terminal as u64);
        return;
    }
    let index = (terminal - 1) as usize;
    screens()[index].clear();
    let x = 60 + (index % 2) as i32 * 700;
    let y = 60 + (index / 2) as i32 * 400;
    if session_manager::create_window(x, y, 640, 360, terminal as u64, pid as u32).is_none() {
        let _ = sdk::kill(pid as u32);
        let _ = sdk::wait(pid as u32);
        let _ = sdk::terminal_close(terminal as u64);
    }
}

fn close_window(terminal: u64, shell: u32) {
    let _ = sdk::kill(shell);
    let _ = sdk::wait(shell);
    let _ = sdk::terminal_close(terminal);
    if terminal > 0 && terminal <= session_manager::MAX_WINDOWS as u64 {
        screens()[(terminal - 1) as usize].clear();
    }
}

fn launch_hello() {
    let pid = sdk::run("/bin/hello");
    if pid > 0 {
        let _ = sdk::wait(pid as u32);
    }
}

fn drain_terminal(id: u64) -> bool {
    let mut changed = false;
    let mut buffer = [0u8; 512];
    loop {
        let length = sdk::terminal_recv(id, &mut buffer);
        if length <= 0 {
            break;
        }
        let length = (length as usize).min(buffer.len());
        screens()[(id - 1) as usize].write(&buffer[..length]);
        compositor().invalidate_terminal(id);
        changed = true;
    }
    changed
}

fn drain_terminals() -> bool {
    let mut changed = false;
    for id in 1..=session_manager::MAX_WINDOWS as u64 {
        changed |= drain_terminal(id);
    }
    changed
}

fn reap_exited_shells() -> bool {
    let mut snapshot = sdk::ProcessSnapshot::EMPTY;
    if !sdk::processes(&mut snapshot) {
        return false;
    }
    let mut shell_pids = [0u32; session_manager::MAX_WINDOWS];
    let count = session_manager::shell_pids(&mut shell_pids);
    let mut changed = false;
    for &pid in &shell_pids[..count] {
        let state = snapshot
            .processes
            .iter()
            .find(|process| process.id == u64::from(pid))
            .map(|process| process.state);
        if state != Some(sdk::PROCESS_READY)
            && state != Some(sdk::PROCESS_RUNNING)
            && state != Some(sdk::PROCESS_BLOCKED)
        {
            if let Some(terminal) = session_manager::remove_shell(pid) {
                drain_terminal(terminal);
                let _ = sdk::wait(pid);
                let _ = sdk::terminal_close(terminal);
                screens()[(terminal - 1) as usize].clear();
                changed = true;
            }
        }
    }
    changed
}

pub fn run(info: sdk::GraphicsInfo) -> ! {
    let mut canvas = Canvas::new(info);
    let mut cursor_x = (canvas.width() / 2) as i32;
    let mut cursor_y = (canvas.height() / 2) as i32;
    let mut previous_buttons = 0u8;
    let mut event = sdk::MouseEvent::EMPTY;
    while sdk::mouse_event(&mut event) {}
    session_manager::init();
    create_shell();
    draw_desktop(&mut canvas);
    if !canvas.present()
        || !sdk::graphics_cursor(
            cursor_x,
            cursor_y,
            cursor_color(&canvas, previous_buttons),
        )
    {
        sdk::exit(1);
    }

    loop {
        let terminal_changed = drain_terminals();
        let mut layout_changed = reap_exited_shells();
        let mut mouse_changed = false;
        while sdk::mouse_event(&mut event) {
            if event.overflow != 0 {
                continue;
            }
            let buttons = event.left | (event.right << 1) | (event.middle << 2);
            let max_x = canvas.width() as i32 - CURSOR_SIZE;
            let max_y = canvas.height() as i32 - CURSOR_SIZE;
            cursor_x = (cursor_x + i32::from(event.dx)).clamp(0, max_x.max(0));
            cursor_y = (cursor_y + i32::from(event.dy)).clamp(0, max_y.max(0));
            let action = session_manager::handle_mouse(
                cursor_x,
                cursor_y,
                previous_buttons,
                buttons,
                canvas.width() as i32,
                canvas.height() as i32,
            );
            match action {
                session_manager::Action::None => {}
                session_manager::Action::Geometry => layout_changed = true,
                session_manager::Action::Shell => {
                    create_shell();
                    layout_changed = true;
                }
                session_manager::Action::Hello => launch_hello(),
                session_manager::Action::Close(terminal, shell) => {
                    close_window(terminal, shell);
                    layout_changed = true;
                }
            }
            previous_buttons = buttons;
            mouse_changed = true;
        }

        loop {
            let scancode = sdk::read_char();
            if scancode == 0 {
                break;
            }
            if let Some(terminal) = session_manager::focused_terminal() {
                let _ = sdk::terminal_send(terminal, scancode);
            }
        }

        if layout_changed {
            invalidate_all();
        }
        if layout_changed || terminal_changed {
            draw_desktop(&mut canvas);
            if !canvas.present() {
                sdk::exit(1);
            }
        }
        if layout_changed || terminal_changed || mouse_changed {
            if !sdk::graphics_cursor(
                cursor_x,
                cursor_y,
                cursor_color(&canvas, previous_buttons),
            ) {
                sdk::exit(1);
            }
        }
        sdk::yield_now();
    }
}
