use mantos_sdk as sdk;

use super::window_manager;

const CURSOR_SIZE: i32 = 16;
const MAX_DRAW_COMMANDS: usize = 256;

pub struct Canvas {
    info: sdk::GraphicsInfo,
    commands: [sdk::DrawCommand; MAX_DRAW_COMMANDS],
    len: usize,
    failed: bool,
}

impl Canvas {
    pub fn new(info: sdk::GraphicsInfo) -> Self {
        Self {
            info,
            commands: [sdk::DrawCommand::pixel(0, 0, 0); MAX_DRAW_COMMANDS],
            len: 0,
            failed: false,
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

    pub fn set_pixel(&mut self, x: u32, y: u32, color: u32) {
        if x >= self.width() || y >= self.height() {
            return;
        }
        self.push(sdk::DrawCommand::pixel(x as i32, y as i32, color));
    }

    pub fn fill_rect(&mut self, x: i32, y: i32, width: i32, height: i32, color: u32) {
        self.push(sdk::DrawCommand::rect(x, y, width, height, color));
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
        self.flush() && sdk::graphics_present()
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

fn draw_cursor(canvas: &mut Canvas, origin_x: i32, origin_y: i32, buttons: u8) {
    let color = cursor_color(canvas, buttons);
    for y in 0..CURSOR_SIZE {
        for x in 0..CURSOR_SIZE {
            if x == 0 || y == 0 || x == CURSOR_SIZE - 1 || y == CURSOR_SIZE - 1 || x == y {
                canvas.set_pixel((origin_x + x) as u32, (origin_y + y) as u32, color);
            }
        }
    }
}

fn draw_desktop(canvas: &mut Canvas) {
    window_manager::render(canvas);
}

pub fn run(info: sdk::GraphicsInfo) -> ! {
    let mut canvas = Canvas::new(info);
    let mut cursor_x = (canvas.width() / 2) as i32;
    let mut cursor_y = (canvas.height() / 2) as i32;
    let mut previous_buttons = 0u8;
    let mut event = sdk::MouseEvent::EMPTY;
    while sdk::mouse_event(&mut event) {}
    window_manager::init();
    draw_desktop(&mut canvas);
    draw_cursor(&mut canvas, cursor_x, cursor_y, 0);
    if !canvas.present() {
        sdk::exit(1);
    }

    loop {
        let mut changed = false;
        while sdk::mouse_event(&mut event) {
            if event.overflow != 0 {
                continue;
            }
            let buttons = event.left | (event.right << 1) | (event.middle << 2);
            let max_x = canvas.width() as i32 - 1;
            let max_y = canvas.height() as i32 - 1;
            cursor_x = (cursor_x + i32::from(event.dx)).clamp(0, max_x);
            cursor_y = (cursor_y + i32::from(event.dy)).clamp(0, max_y);
            window_manager::handle_mouse(
                cursor_x,
                cursor_y,
                previous_buttons,
                buttons,
                canvas.width() as i32,
                canvas.height() as i32,
            );
            previous_buttons = buttons;
            changed = true;
        }

        if changed {
            draw_desktop(&mut canvas);
            draw_cursor(&mut canvas, cursor_x, cursor_y, previous_buttons);
            if !canvas.present() {
                sdk::exit(1);
            }
        }
        sdk::yield_now();
    }
}
