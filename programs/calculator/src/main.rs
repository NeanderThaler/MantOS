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
    Canvas, Color, FrameWriter, Input, InputDecoder, Key, KeyDecoder, KeyEvent, Rect, Theme,
    MAX_FRAME_SIZE,
};

mod calculator;

use calculator::{Calculator, Operation, EXPRESSION_CAPACITY};

const DEFAULT_WIDTH: i32 = 368;
const DEFAULT_HEIGHT: i32 = 426;
const MARGIN: i32 = 12;
const GAP: i32 = 8;
/// Space between the window edge and the right end of the display texts.
const TEXT_MARGIN: i32 = 20;
const IO_CHUNK: usize = 2048;

/// Glyphs are collected here before adjacent ones are joined into text runs.
/// The encoded frame still has to fit the desktop's `MAX_FRAME_SIZE`.
const CANVAS_COMMANDS: usize = 256;
/// The part of the frame reserved for the rectangles of the large result.
const RESULT_RECTS: usize = 60;
const MIN_SCALE: i32 = 3;
const MAX_SCALE: i32 = 12;

const THEME: Theme = Theme::NIGHTFALL;
const NUMBER: Color = [0x0d, 0x25, 0x1e];
const NUMBER_HOVER: Color = [0x12, 0x32, 0x26];
const OPERATOR_HOVER: Color = [0x1e, 0x57, 0x42];
const EQUALS_HOVER: Color = [0xcf, 0xfc, 0x9a];
const EQUALS_PRESSED: Color = [0x8f, 0xcf, 0x4e];
const DISABLED_FILL: Color = [0x0a, 0x1b, 0x17];
const DISABLED_INK: Color = [0x6f, 0x90, 0x80];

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
    ("÷", Action::Operator(Operation::Divide)),
    ("7", Action::Digit(b'7')),
    ("8", Action::Digit(b'8')),
    ("9", Action::Digit(b'9')),
    ("×", Action::Operator(Operation::Multiply)),
    ("4", Action::Digit(b'4')),
    ("5", Action::Digit(b'5')),
    ("6", Action::Digit(b'6')),
    ("-", Action::Operator(Operation::Subtract)),
    ("1", Action::Digit(b'1')),
    ("2", Action::Digit(b'2')),
    ("3", Action::Digit(b'3')),
    ("+", Action::Operator(Operation::Add)),
    ("0", Action::Digit(b'0')),
    ("±", Action::Sign),
    (".", Action::Decimal),
    ("=", Action::Equals),
];

type Screen = Canvas<CANVAS_COMMANDS>;

static mut CANVAS: Screen = Canvas::with_capacity();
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

    /// The height of the display above the keys.
    fn keys_top(height: i32) -> i32 {
        (height / 4).clamp(112, 200)
    }

    /// The cell of a key, used both to draw it and to hit it. The gaps between
    /// cells belong to no key.
    fn button_rect(index: usize, width: i32, height: i32) -> Rect {
        let column = (index % 4) as i32;
        let row = (index / 4) as i32;
        let top = Self::keys_top(height);
        // Dividing the positions rather than the size leaves no unused edge.
        let span_x = width - 2 * MARGIN + GAP;
        let span_y = height - top - MARGIN + GAP;
        let x = column * span_x / 4;
        let y = row * span_y / 5;
        Rect::new(
            MARGIN + x,
            top + y,
            ((column + 1) * span_x / 4 - x - GAP).max(1),
            ((row + 1) * span_y / 5 - y - GAP).max(1),
        )
    }

    fn button_at(&self, x: i16, y: i16) -> Option<usize> {
        (0..BUTTONS.len()).find(|&index| {
            Self::button_rect(index, self.width, self.height)
                .contains(i32::from(x), i32::from(y))
        })
    }

    /// Operators, percent and equals do nothing until an error is cleared.
    fn enabled(&self, action: Action) -> bool {
        !self.calculator.is_error()
            || !matches!(
                action,
                Action::Operator(_) | Action::Percent | Action::Equals
            )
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
        let released = !left && self.left;
        if left && !self.left {
            self.pressed = self.button_at(x, y);
        } else if released {
            if let Some(index) = self.pressed.take() {
                if self.button_at(x, y) == Some(index) {
                    self.activate(index);
                }
            }
        }
        // A lifted finger must not leave the key highlighted as if hovered.
        self.mouse_x = if released { -1 } else { x };
        self.mouse_y = y;
        self.left = left;
    }

    fn key(&mut self, scancode: u8) {
        if let Some(event) = self.keys.push(scancode) {
            self.key_event(event);
        }
    }

    fn key_event(&mut self, event: KeyEvent) {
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

    fn draw_button(&self, canvas: &mut Screen, index: usize, hover: Option<usize>) {
        let (label, action) = BUTTONS[index];
        let area = Self::button_rect(index, self.width, self.height);
        let enabled = self.enabled(action);
        // A press stays visible only while releasing would activate the key.
        let pressed = enabled && self.pressed == Some(index) && hover == Some(index);
        let hovered = enabled && self.pressed.is_none() && hover == Some(index);
        let (normal, hover_fill, pressed_fill, ink) = match action {
            Action::Equals => (THEME.accent, EQUALS_HOVER, EQUALS_PRESSED, THEME.background),
            Action::Operator(_) => (THEME.surface, OPERATOR_HOVER, THEME.border, THEME.accent),
            _ => (NUMBER, NUMBER_HOVER, THEME.surface_active, THEME.text),
        };
        let (fill, ink) = if !enabled {
            (DISABLED_FILL, DISABLED_INK)
        } else if pressed {
            (pressed_fill, ink)
        } else if hovered {
            (hover_fill, ink)
        } else {
            (normal, ink)
        };
        rounded(canvas, area, fill);
        let x = area.x + (area.width - label.chars().count() as i32 * 8) / 2;
        canvas.text_utf8(x, area.y + (area.height - 16) / 2, label, ink);
    }

    /// Draws the result as large as the display and the frame size allow, with
    /// the expression above it, both right-aligned.
    fn draw_display(&self, canvas: &mut Screen) {
        let right = self.width - TEXT_MARGIN;
        let columns = ((self.width - 2 * TEXT_MARGIN) / 8).max(0) as usize;
        let text = self.calculator.display();
        let ink = if self.calculator.is_error() {
            THEME.error
        } else {
            THEME.text
        };
        let bottom = Self::keys_top(self.height) - 12;
        let mut units = -1;
        let mut rects = 0;
        for &character in text {
            let (width, shape) = large_glyph(character);
            units += width + 1;
            rects += shape.len();
        }
        let scale = ((bottom - 40) / 7)
            .min((self.width - 2 * TEXT_MARGIN) / units.max(1))
            .min(MAX_SCALE);
        let large = scale >= MIN_SCALE && rects <= RESULT_RECTS;
        let top = bottom - if large { 7 * scale } else { 16 };

        let mut expression = [0; EXPRESSION_CAPACITY];
        let len = self.calculator.expression(&mut expression);
        right_text(canvas, right, top - 24, columns, &expression[..len], THEME.muted);

        if !large {
            right_text(canvas, right, top, columns, text, ink);
            return;
        }
        let mut x = right - units * scale;
        for &character in text {
            let (width, shape) = large_glyph(character);
            for &(column, row, wide, high) in shape {
                canvas.rect(
                    x + i32::from(column) * scale,
                    top + i32::from(row) * scale,
                    i32::from(wide) * scale,
                    i32::from(high) * scale,
                    ink,
                );
            }
            x += (width + 1) * scale;
        }
    }

    fn draw(&self, canvas: &mut Screen) {
        canvas.clear();
        canvas.rect(0, 0, self.width, self.height, THEME.background);
        self.draw_display(canvas);
        let hover = self.button_at(self.mouse_x, self.mouse_y);
        for index in 0..BUTTONS.len() {
            self.draw_button(canvas, index, hover);
        }
    }
}

/// A rectangle without its 2x2 corners, at the cost of two draw commands.
fn rounded(canvas: &mut Screen, area: Rect, color: Color) {
    canvas.rect(area.x + 2, area.y, area.width - 4, area.height, color);
    canvas.rect(area.x, area.y + 2, area.width, area.height - 4, color);
}

/// Draws one line ending at `right`; text that is too long loses its beginning.
fn right_text(
    canvas: &mut Screen,
    right: i32,
    y: i32,
    columns: usize,
    text: &[u8],
    color: Color,
) {
    if text.len() <= columns {
        canvas.text(right - text.len() as i32 * 8, y, text, color);
    } else if columns > 2 {
        let x = right - columns as i32 * 8;
        canvas.text(x, y, b"..", color);
        canvas.text(x + 16, y, &text[text.len() - (columns - 2)..], color);
    }
}

/// The width and rectangles (column, row, width, height) of a character of the
/// large result on a grid 7 units high. No character needs more than five.
fn large_glyph(character: u8) -> (i32, &'static [(u8, u8, u8, u8)]) {
    match character {
        b'0' => (5, &[(1, 0, 3, 1), (0, 1, 1, 5), (4, 1, 1, 5), (1, 6, 3, 1)]),
        b'1' => (5, &[(2, 0, 1, 7), (1, 1, 1, 1), (1, 6, 3, 1)]),
        b'2' => (5, &[(1, 0, 3, 1), (4, 1, 1, 2), (1, 3, 3, 1), (0, 4, 1, 2), (0, 6, 5, 1)]),
        b'3' => (5, &[(0, 0, 4, 1), (4, 1, 1, 2), (1, 3, 3, 1), (4, 4, 1, 2), (0, 6, 4, 1)]),
        b'4' => (5, &[(0, 0, 1, 5), (1, 4, 3, 1), (4, 0, 1, 7)]),
        b'5' => (5, &[(0, 0, 5, 1), (0, 1, 1, 2), (0, 3, 4, 1), (4, 4, 1, 2), (0, 6, 4, 1)]),
        b'6' => (5, &[(1, 0, 3, 1), (0, 1, 1, 5), (1, 3, 3, 1), (4, 4, 1, 2), (1, 6, 3, 1)]),
        b'7' => (5, &[(0, 0, 5, 1), (4, 1, 1, 2), (3, 3, 1, 1), (2, 4, 1, 3)]),
        b'8' => (5, &[(1, 0, 3, 1), (0, 1, 1, 5), (4, 1, 1, 5), (1, 3, 3, 1), (1, 6, 3, 1)]),
        b'9' => (5, &[(1, 0, 3, 1), (0, 1, 1, 2), (4, 1, 1, 5), (1, 3, 3, 1), (1, 6, 3, 1)]),
        b'-' => (3, &[(0, 3, 3, 1)]),
        b'.' => (1, &[(0, 6, 1, 1)]),
        b'E' => (5, &[(0, 0, 1, 7), (1, 0, 4, 1), (1, 3, 3, 1), (1, 6, 4, 1)]),
        b'r' => (4, &[(0, 2, 1, 5), (1, 3, 1, 1), (2, 2, 2, 1)]),
        b'o' => (5, &[(1, 2, 3, 1), (0, 3, 1, 3), (4, 3, 1, 3), (1, 6, 3, 1)]),
        _ => (0, &[]),
    }
}

fn encode(canvas: &Screen, frame: &mut [u8]) -> Option<usize> {
    let mut writer = FrameWriter::new(frame);
    if !writer.canvas(canvas) {
        return None;
    }
    writer.finish()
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
            let Some(length) = encode(canvas, frame) else {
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

#[cfg(test)]
mod tests {
    use super::*;
    use mantos_gui::{decode_command, COMMAND_SIZE, FRAME_HEADER_SIZE, TEXT_COMMAND};
    use sdk::DrawCommand;
    use std::{string::String, vec::Vec};

    /// The smallest content area of a desktop window, a normal one and the
    /// maximized ones at 1280x800 and 2560x1600.
    const SIZES: [(i32, i32); 4] = [(368, 426), (500, 560), (1264, 690), (2544, 1490)];

    fn app(width: i32, height: i32) -> App {
        let mut app = App::new();
        app.handle(Input::Resize {
            width: width as u16,
            height: height as u16,
        });
        app
    }

    fn pointer(app: &mut App, x: i32, y: i32, down: bool) {
        app.handle(Input::Mouse {
            x: x as i16,
            y: y as i16,
            buttons: u8::from(down),
        });
    }

    fn click(app: &mut App, x: i32, y: i32) {
        pointer(app, x, y, true);
        pointer(app, x, y, false);
    }

    fn center(app: &App, label: &str) -> (i32, i32) {
        let index = BUTTONS.iter().position(|button| button.0 == label).unwrap();
        let area = App::button_rect(index, app.width, app.height);
        (area.x + area.width / 2, area.y + area.height / 2)
    }

    fn tap(app: &mut App, labels: &[&str]) {
        for label in labels {
            let (x, y) = center(app, label);
            click(app, x, y);
        }
    }

    fn type_keys(app: &mut App, keys: &[Key]) {
        for &key in keys {
            for pressed in [true, false] {
                app.key_event(KeyEvent {
                    key,
                    pressed,
                    shift: false,
                    control: false,
                    alt: false,
                });
            }
        }
    }

    fn type_text(app: &mut App, text: &str) {
        let keys: Vec<Key> = text.chars().map(Key::Char).collect();
        type_keys(app, &keys);
    }

    /// Draws and encodes like `run`, checks that everything stays inside the
    /// client and that the display stays above the keys, and returns the number
    /// of rectangles in the display.
    fn check_frame(app: &App) -> usize {
        let mut canvas = Screen::with_capacity();
        app.draw(&mut canvas);
        assert!(!canvas.overflow());
        let mut frame = [0; MAX_FRAME_SIZE];
        let length = encode(&canvas, &mut frame).expect("frame too large");

        let keys_top = App::keys_top(app.height);
        let client = Rect::new(0, 0, app.width, app.height);
        let mut offset = FRAME_HEADER_SIZE;
        let mut display_rects = 0;
        while offset < length {
            let command = decode_command(&frame[offset..]).unwrap();
            offset += COMMAND_SIZE;
            let area = match command.kind {
                DrawCommand::RECT => {
                    Rect::new(command.x, command.y, command.width, command.height)
                }
                DrawCommand::GLYPH => Rect::new(command.x, command.y, 8, 16),
                TEXT_COMMAND => {
                    let bytes = &frame[offset..offset + command.width as usize];
                    offset += bytes.len();
                    let columns = core::str::from_utf8(bytes).unwrap().chars().count();
                    Rect::new(command.x, command.y, columns as i32 * 8, 16)
                }
                kind => panic!("unexpected command {kind}"),
            };
            assert!(client.encloses(area), "{area:?} leaves {client:?}");
            if area != client && area.y < keys_top {
                assert!(area.bottom() <= keys_top, "{area:?} reaches into the keys");
                display_rects += usize::from(command.kind == DrawCommand::RECT);
            }
        }
        display_rects
    }

    fn fill(app: &App, label: &str) -> Color {
        let index = BUTTONS.iter().position(|button| button.0 == label).unwrap();
        let area = App::button_rect(index, app.width, app.height);
        let mut canvas = Screen::with_capacity();
        app.draw(&mut canvas);
        let command = canvas
            .commands()
            .iter()
            .find(|command| {
                command.kind == DrawCommand::RECT
                    && (command.x, command.y) == (area.x + 2, area.y)
            })
            .unwrap();
        let [_, red, green, blue] = command.color.to_be_bytes();
        [red, green, blue]
    }

    #[test]
    fn cells_fill_every_client_without_overlapping() {
        for (width, height) in SIZES {
            let cells: Vec<Rect> = (0..BUTTONS.len())
                .map(|index| App::button_rect(index, width, height))
                .collect();
            for (index, cell) in cells.iter().enumerate() {
                assert!(cell.width >= 48 && cell.height >= 48, "{cell:?}");
                assert!(cells[index + 1..].iter().all(|other| !cell.intersects(*other)));
            }
            assert_eq!(cells[0].x, MARGIN);
            assert_eq!(cells[19].right(), width - MARGIN);
            assert_eq!(cells[19].bottom(), height - MARGIN);
        }
    }

    #[test]
    fn touch_at_cell_seams_hits_only_the_drawn_cell() {
        for (width, height) in SIZES {
            let app = app(width, height);
            for index in 0..BUTTONS.len() {
                let cell = App::button_rect(index, width, height);
                let at = |x: i32, y: i32| app.button_at(x as i16, y as i16);
                for (x, y) in [
                    (cell.x, cell.y),
                    (cell.right() - 1, cell.bottom() - 1),
                ] {
                    assert_eq!(at(x, y), Some(index));
                }
                assert_eq!(at(cell.x - 1, cell.y), None);
                assert_eq!(at(cell.right(), cell.y), None);
                assert_eq!(at(cell.x, cell.y - 1), None);
                assert_eq!(at(cell.x, cell.bottom()), None);
                if index % 4 != 3 {
                    let next = App::button_rect(index + 1, width, height);
                    assert_eq!(next.x - cell.right(), GAP);
                }
            }
        }
    }

    #[test]
    fn taps_use_the_cells_of_the_latest_size() {
        let mut app = app(368, 426);
        tap(&mut app, &["7"]);
        app.handle(Input::Resize {
            width: 1264,
            height: 690,
        });
        tap(&mut app, &["8"]);
        app.handle(Input::Resize {
            width: 368,
            height: 426,
        });
        tap(&mut app, &["9"]);
        assert_eq!(app.calculator.display(), b"789");
    }

    #[test]
    fn leaving_a_key_or_pressing_title_controls_activates_nothing() {
        let mut app = app(368, 426);
        let seven = center(&app, "7");
        let eight = center(&app, "8");
        pointer(&mut app, seven.0, seven.1, true);
        assert_eq!(fill(&app, "7"), THEME.surface_active);
        pointer(&mut app, eight.0, eight.1, true);
        assert_eq!(fill(&app, "7"), NUMBER);
        assert_eq!(fill(&app, "8"), NUMBER);
        pointer(&mut app, eight.0, eight.1, false);
        assert_eq!(fill(&app, "8"), NUMBER);
        // The desktop reports the title bar above the content with negative y.
        click(&mut app, 340, -30);
        assert_eq!(app.calculator.display(), b"0");
    }

    #[test]
    fn multiplies_1280_by_2_with_taps_and_keys() {
        let mut taps = app(368, 426);
        tap(&mut taps, &["1", "2", "8", "0", "×", "2", "="]);
        assert_eq!(taps.calculator.display(), b"2560");

        let mut keys = app(368, 426);
        type_text(&mut keys, "1280*2");
        type_keys(&mut keys, &[Key::Enter]);
        assert_eq!(keys.calculator.display(), b"2560");

        for app in [&taps, &keys] {
            let mut output = [0; EXPRESSION_CAPACITY];
            let len = app.calculator.expression(&mut output);
            assert_eq!(&output[..len], b"1280 \xd7 2 =");
            assert!(check_frame(app) > 0);
        }
    }

    #[test]
    fn division_by_zero_disables_operators_until_cleared() {
        for (width, height) in SIZES {
            let mut app = app(width, height);
            tap(&mut app, &["8", "÷", "0", "="]);
            assert_eq!(app.calculator.display(), b"Error");
            assert!(check_frame(&app) > 0);
            for label in ["÷", "×", "-", "+", "%", "="] {
                assert_eq!(fill(&app, label), DISABLED_FILL);
            }
            assert_eq!(fill(&app, "7"), NUMBER);
            tap(&mut app, &["C"]);
            assert_eq!(app.calculator.display(), b"0");
            assert_eq!(fill(&app, "="), THEME.accent);
        }
    }

    #[test]
    fn long_and_negative_results_stay_inside_the_display() {
        let digits = "28036951";
        for (width, height) in SIZES {
            let mut app = app(width, height);
            // The longest results need the most frame space.
            let mut typed = String::from("2");
            for count in 1..=calculator::ENTRY_CAPACITY {
                app.calculator.clear();
                type_text(&mut app, &typed);
                check_frame(&app);
                app.calculator.toggle_sign();
                check_frame(&app);
                typed.push(char::from(digits.as_bytes()[count % digits.len()]));
            }

            app.calculator.clear();
            // 99999999 * -9999999 gives a long expression and a negative result.
            type_text(&mut app, "99999999");
            tap(&mut app, &["±", "×"]);
            type_text(&mut app, "9999999");
            tap(&mut app, &["="]);
            assert_eq!(app.calculator.display(), b"-999999890000001");
            check_frame(&app);
        }
    }

    #[test]
    fn tiny_clients_still_fit_the_frame() {
        for (width, height) in [(1, 1), (120, 160), (368, 200)] {
            let mut app = app(width, height);
            tap(&mut app, &["8", "÷", "0", "="]);
            let mut canvas = Screen::with_capacity();
            app.draw(&mut canvas);
            assert!(encode(&canvas, &mut [0; MAX_FRAME_SIZE]).is_some());
        }
    }
}
