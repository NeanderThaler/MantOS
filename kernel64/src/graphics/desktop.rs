use core::sync::atomic::{AtomicBool, AtomicI32, AtomicU8, Ordering};

use crate::drivers::{framebuffer::Canvas, mouse};

const CURSOR_SIZE: i32 = 16;
const CURSOR_PIXEL_COUNT: usize = (CURSOR_SIZE * CURSOR_SIZE) as usize;

static CURSOR_X: AtomicI32 = AtomicI32::new(0);
static CURSOR_Y: AtomicI32 = AtomicI32::new(0);
static CURSOR_DRAWN: AtomicBool = AtomicBool::new(false);
static CURSOR_BUTTONS: AtomicU8 = AtomicU8::new(0);
static mut CURSOR_BACKGROUND: [u32; CURSOR_PIXEL_COUNT] = [0; CURSOR_PIXEL_COUNT];

fn cursor_color(framebuffer: &Canvas, buttons: u8) -> u32 {
    match buttons {
        1 => framebuffer.rgb(255, 0, 0),
        2 => framebuffer.rgb(0, 255, 0),
        4 => framebuffer.rgb(0, 0, 255),
        _ => framebuffer.rgb(255, 255, 255),
    }
}

fn draw_cursor(framebuffer: &Canvas) {
    let origin_x = CURSOR_X.load(Ordering::Relaxed);
    let origin_y = CURSOR_Y.load(Ordering::Relaxed);
    let buttons = CURSOR_BUTTONS.load(Ordering::Relaxed);
    let color = cursor_color(framebuffer, buttons);
    for y in 0..CURSOR_SIZE {
        for x in 0..CURSOR_SIZE {
            let screen_x = origin_x + x;
            let screen_y = origin_y + y;
            if screen_x < 0
                || screen_y < 0
                || screen_x >= framebuffer.width() as i32
                || screen_y >= framebuffer.height() as i32
            {
                continue;
            }
            let index = (y * CURSOR_SIZE + x) as usize;
            if x == 0 || y == 0 || x == CURSOR_SIZE - 1 || y == CURSOR_SIZE - 1 || x == y {
                if let Some(background) = framebuffer.pixel(screen_x as u32, screen_y as u32) {
                    unsafe {
                        CURSOR_BACKGROUND[index] = background;
                    }
                    framebuffer.set_pixel(screen_x as u32, screen_y as u32, color);
                }
            } else if let Some(background) = framebuffer.pixel(screen_x as u32, screen_y as u32) {
                unsafe {
                    CURSOR_BACKGROUND[index] = background;
                }
            }
        }
    }
    CURSOR_DRAWN.store(true, Ordering::Release);
}

fn erase_cursor(framebuffer: &Canvas) {
    if !CURSOR_DRAWN.load(Ordering::Acquire) {
        return;
    }
    let origin_x = CURSOR_X.load(Ordering::Relaxed);
    let origin_y = CURSOR_Y.load(Ordering::Relaxed);
    for y in 0..CURSOR_SIZE {
        for x in 0..CURSOR_SIZE {
            let screen_x = origin_x + x;
            let screen_y = origin_y + y;
            if screen_x < 0
                || screen_y < 0
                || screen_x >= framebuffer.width() as i32
                || screen_y >= framebuffer.height() as i32
            {
                continue;
            }
            let index = (y * CURSOR_SIZE + x) as usize;
            let background = unsafe { CURSOR_BACKGROUND[index] };
            framebuffer.set_pixel(screen_x as u32, screen_y as u32, background);
        }
    }
    CURSOR_DRAWN.store(false, Ordering::Release);
}

fn draw_desktop(framebuffer: &Canvas) {
    let width = framebuffer.width() as i32;
    let height = framebuffer.height() as i32;
    framebuffer.fill_rect(0, 0, width, height, framebuffer.rgb(18, 28, 45));

    for x in (0..width).step_by(120) {
        framebuffer.fill_rect(x, 0, 1, height, framebuffer.rgb(30, 45, 65));
    }
    for y in (0..height).step_by(120) {
        framebuffer.fill_rect(0, y, width, 1, framebuffer.rgb(30, 45, 65));
    }

    framebuffer.fill_rect(80, 80, 640, 400, framebuffer.rgb(35, 55, 80));
    framebuffer.fill_rect(100, 100, 600, 48, framebuffer.rgb(50, 110, 170));
    framebuffer.fill_rect(100, 170, 280, 220, framebuffer.rgb(45, 125, 105));
    framebuffer.fill_rect(400, 170, 280, 220, framebuffer.rgb(145, 85, 55));
    framebuffer.fill_rect(0, 0, 32, 32, framebuffer.rgb(240, 240, 240));
    framebuffer.fill_rect(width - 32, 0, 32, 32, framebuffer.rgb(240, 220, 80));
    framebuffer.fill_rect(0, height - 32, 32, 32, framebuffer.rgb(80, 220, 240));
    framebuffer.fill_rect(
        width - 32,
        height - 32,
        32,
        32,
        framebuffer.rgb(240, 80, 120),
    );
}

pub fn init() -> bool {
    let Some(framebuffer) = crate::drivers::framebuffer::get() else {
        return false;
    };
    let canvas = framebuffer.back_buffer();
    draw_desktop(canvas);
    CURSOR_X.store((canvas.width() / 2) as i32, Ordering::Relaxed);
    CURSOR_Y.store((canvas.height() / 2) as i32, Ordering::Relaxed);
    CURSOR_DRAWN.store(false, Ordering::Relaxed);
    CURSOR_BUTTONS.store(0, Ordering::Relaxed);
    draw_cursor(canvas);
    framebuffer.present()
}

pub fn update_mouse() {
    let Some(framebuffer) = crate::drivers::framebuffer::get() else {
        return;
    };
    let canvas = framebuffer.back_buffer();
    let mut changed = false;

    while let Some(event) = mouse::read() {
        if event.overflow {
            continue;
        }
        erase_cursor(canvas);
        let buttons =
            u8::from(event.left) | (u8::from(event.right) << 1) | (u8::from(event.middle) << 2);
        CURSOR_BUTTONS.store(buttons, Ordering::Relaxed);
        let max_x = canvas.width() as i32 - 1;
        let max_y = canvas.height() as i32 - 1;
        let x = (CURSOR_X.load(Ordering::Relaxed) + i32::from(event.dx)).clamp(0, max_x);
        let y = (CURSOR_Y.load(Ordering::Relaxed) + i32::from(event.dy)).clamp(0, max_y);
        CURSOR_X.store(x, Ordering::Relaxed);
        CURSOR_Y.store(y, Ordering::Relaxed);
        draw_cursor(canvas);
        changed = true;
    }

    if changed {
        framebuffer.present();
    }
}
