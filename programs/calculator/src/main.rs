#![no_std]
#![cfg_attr(not(any(test, not(target_os = "none"))), no_main)]

#[cfg(any(test, not(target_os = "none")))]
extern crate std;

#[cfg(all(not(test), not(target_os = "none")))]
fn main() {}

#[cfg(all(not(test), target_os = "none"))]
use core::panic::PanicInfo;

use mantos_sdk as sdk;
use mantos_gui::{
    encode_frame, Canvas, Color, Input, InputDecoder, Key, KeyDecoder, MAX_FRAME_SIZE,
};

mod calculator;

use calculator::{Calculator, Operation};

const DEFAULT_WIDTH: i32 = 360;
const DEFAULT_HEIGHT: i32 = 466;
const MARGIN: i32 = 12;
const GAP: i32 = 6;
const DISPLAY_HEIGHT: i32 = 64;
const KEYS_TOP: i32 = 88;
const BOTTOM: i32 = 12;
const IO_CHUNK: usize = 2048;

const BACKGROUND: Color = [0x07, 0x11, 0x0f];
const DISPLAY: Color = [0x0d, 0x25, 0x1e];
const BUTTON: Color = [0x17, 0x45, 0x34];
const BUTTON_ACTIVE: Color = [0x2b, 0x63, 0x49];
const INK: Color = [0xf1, 0xf7, 0xee];
const QUIET: Color = [0xa4, 0xb8, 0xaf];
const LIME: Color = [0xbc, 0xfa, 0x73];

#[derive(Clone, Copy)]
enum Action {
    Clear,
    Backspace,
    Percent,
    Operator(Operation),
    Digit(u8),
    Sign,
    Decimal,
    Equals,
}

const BUTTONS: [(&str, Action); 20] = [
    ("C", Action::Clear),
    ("DEL", Action::Backspace),
    ("%", Action::Percent),
    ("/", Action::Operator(Operation::Divide)),
    ("7", Action::Digit(b'7')),
    ("8", Action::Digit(b'8')),
    ("9", Action::Digit(b'9')),
    ("*", Action::Operator(Operation::Multiply)),
    ("4", Action::Digit(b'4')),
    ("5", Action::Digit(b'5')),
    ("6", Action::Digit(b'6')),
    ("-", Action::Operator(Operation::Subtract)),
    ("1", Action::Digit(b'1')),
    ("2", Action::Digit(b'2')),
    ("3", Action::Digit(b'3')),
    ("+", Action::Operator(Operation::Add)),
    ("0", Action::Digit(b'0')),
    ("+/-", Action::Sign),
    (".", Action::Decimal),
    ("=", Action::Equals),
];

static mut CANVAS: Canvas = Canvas::new();
static mut FRAME: [u8; MAX_FRAME_SIZE] = [0; MAX_FRAME_SIZE];

struct App {
    calculator: Calculator,
    width: i32,
    height: i32,
    mouse_x: i16,
    mouse_y: i16,
    left: bool,
    pressed: Option<usize>,
    keys: KeyDecoder,
}

impl App {
    fn new() -> Self {
        Self {
            calculator: Calculator::new(),
            width: DEFAULT_WIDTH,
            height: DEFAULT_HEIGHT,
            mouse_x: -1,
            mouse_y: -1,
            left: false,
            pressed: None,
            keys: KeyDecoder::new(),
        }
    }

    fn button_rect(index: usize, width: i32, height: i32) -> (i32, i32, i32, i32) {
        let column = index % 4;
        let row = index / 4;
        let button_width = ((width - 2 * MARGIN - 3 * GAP) / 4).max(1);
        let button_height = ((height - KEYS_TOP - BOTTOM - 4 * GAP) / 5).max(1);
        (
            MARGIN + column as i32 * (button_width + GAP),
            KEYS_TOP + row as i32 * (button_height + GAP),
            button_width,
            button_height,
        )
    }

    fn button_at(&self, x: i16, y: i16) -> Option<usize> {
        (0..BUTTONS.len()).find(|&index| {
            let (left, top, width, height) = Self::button_rect(index, self.width, self.height);
            x >= left as i16
                && y >= top as i16
                && x < (left + width) as i16
                && y < (top + height) as i16
        })
    }

    fn activate(&mut self, index: usize) {
        match BUTTONS[index].1 {
            Action::Clear => self.calculator.clear(),
            Action::Backspace => self.calculator.backspace(),
            Action::Percent => self.calculator.percent(),
            Action::Operator(operation) => self.calculator.operator(operation),
            Action::Digit(digit) => self.calculator.input_digit(digit),
            Action::Sign => self.calculator.toggle_sign(),
            Action::Decimal => self.calculator.input_decimal(),
            Action::Equals => self.calculator.equals(),
        }
    }

    fn mouse(&mut self, x: i16, y: i16, buttons: u8) {
        let left = buttons & 1 != 0;
        if left && !self.left {
            self.pressed = self.button_at(x, y);
        } else if !left && self.left {
            if let Some(index) = self.pressed.take() {
                if self.button_at(x, y) == Some(index) {
                    self.activate(index);
                }
            }
        }
        self.mouse_x = x;
        self.mouse_y = y;
        self.left = left;
    }

    fn key(&mut self, scancode: u8) {
        let Some(event) = self.keys.push(scancode) else {
            return;
        };
        if !event.pressed || event.control || event.alt {
            return;
        }
        match event.key {
            Key::Enter | Key::Char('=') => self.calculator.equals(),
            Key::Backspace => {
                self.calculator.backspace();
            }
            Key::Escape => self.calculator.clear(),
            Key::Char(character) => match character {
                '0'..='9' => self.calculator.input_digit(character as u8),
                '.' | ',' => self.calculator.input_decimal(),
                '+' => self.calculator.operator(Operation::Add),
                '-' => self.calculator.operator(Operation::Subtract),
                '*' | 'x' => self.calculator.operator(Operation::Multiply),
                '/' => self.calculator.operator(Operation::Divide),
                '%' => self.calculator.percent(),
                _ => {}
            },
            _ => {}
        }
    }

    fn handle(&mut self, input: Input) {
        match input {
            Input::Mouse { x, y, buttons } => self.mouse(x, y, buttons),
            Input::Key(scancode) => self.key(scancode),
            Input::Resize { width, height } => {
                self.width = i32::from(width).max(1);
                self.height = i32::from(height).max(1);
            }
            Input::Focus(_) | Input::Wheel(_) => {}
        }
    }

    fn draw(&self, canvas: &mut Canvas) {
        canvas.clear();
        canvas.rect(0, 0, self.width, self.height, BACKGROUND);
        canvas.rect(
            MARGIN,
            MARGIN,
            self.width - 2 * MARGIN,
            DISPLAY_HEIGHT,
            DISPLAY,
        );
        let text = self.calculator.display();
        let text_x = (self.width - MARGIN - 8 - text.len() as i32 * 8).max(MARGIN + 8);
        canvas.text(text_x, MARGIN + 24, text, if self.calculator.display() == b"Error" {
            LIME
        } else {
            INK
        });
        let hover = self.button_at(self.mouse_x, self.mouse_y);
        for (index, (label, _)) in BUTTONS.iter().enumerate() {
            let (x, y, width, height) = Self::button_rect(index, self.width, self.height);
            let active = hover == Some(index) || self.pressed == Some(index);
            canvas.rect(x, y, width, height, if active { BUTTON_ACTIVE } else { BUTTON });
            let label_width = label.len() as i32 * 8;
            canvas.text(
                x + (width - label_width) / 2,
                y + (height - 16) / 2,
                label.as_bytes(),
                if active { LIME } else { QUIET },
            );
        }
    }
}

fn initialize_terminal() -> Option<u64> {
    if sdk::argument_count() < 1 {
        return None;
    }
    let mut buffer = [0u8; 32];
    match sdk::argument(0, &mut buffer).map(|length| &buffer[..length]) {
        Some([digit @ b'1'..=b'4']) => {
            let id = u64::from(digit - b'0');
            (sdk::terminal_bind(id) == 0).then_some(id)
        }
        _ => None,
    }
}

fn send_frame(id: u64, bytes: &[u8]) -> bool {
    let mut rest = bytes;
    while !rest.is_empty() {
        let count = rest.len().min(IO_CHUNK);
        let written = sdk::terminal_write(id, &rest[..count]);
        if written > 0 {
            rest = &rest[written as usize..];
        } else if written < 0 {
            return false;
        } else {
            sdk::wait_event(1);
        }
    }
    true
}

fn run(id: u64) -> ! {
    let mut app = App::new();
    let mut decoder = InputDecoder::new();
    let mut dirty = true;
    loop {
        let mut input = [0u8; 128];
        let count = sdk::terminal_read(id, &mut input);
        if count < 0 {
            sdk::exit(1);
        }
        for &byte in &input[..count as usize] {
            if let Some(event) = decoder.push(byte) {
                app.handle(event);
                dirty = true;
            }
        }
        if dirty {
            let canvas = unsafe { &mut *core::ptr::addr_of_mut!(CANVAS) };
            let frame = unsafe { &mut *core::ptr::addr_of_mut!(FRAME) };
            app.draw(canvas);
            let Some(length) = encode_frame(canvas.commands(), frame) else {
                sdk::exit(1);
            };
            if !send_frame(id, &frame[..length]) {
                sdk::exit(1);
            }
            dirty = false;
        }
        sdk::wait_event(u32::MAX);
    }
}

#[cfg(all(not(test), target_os = "none"))]
#[panic_handler]
fn panic(_: &PanicInfo) -> ! {
    sdk::exit(1)
}

#[no_mangle]
pub extern "C" fn app_main() -> u64 {
    let Some(id) = initialize_terminal() else {
        return 1;
    };
    run(id)
}
