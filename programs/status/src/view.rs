//! Draws the display: up to 28 columns of text in 240x240 pixels.

use mantos_sdk::{self as sdk, DrawCommand, GraphicsInfo, ProcessSnapshot};

use crate::usage::{percent, Usage, HISTORY};

const SIZE: i32 = 240;
const MARGIN: i32 = 8;
const GLYPH: i32 = 8;
const LINE: i32 = 16;
const INNER: i32 = SIZE - 2 * MARGIN;

const TITLE_HEIGHT: i32 = 22;
const PROCESSOR_Y: i32 = 27;
const MEMORY_Y: i32 = 45;
const NETWORK_Y: i32 = 63;
const GRAPH_Y: i32 = 83;
const GRAPH_HEIGHT: i32 = 24;
const HEADER_Y: i32 = 110;
const LIST_Y: i32 = 127;
/// Programs that fit on the display. More than that are rare.
const LIST_LENGTH: usize = 7;
/// Columns of the list, in characters.
const NAME_COLUMN: i32 = 4;
const STATE_COLUMN: i32 = 16;

/// The kernel takes at most this many commands at a time.
const BATCH: usize = 256;

type Color = (u8, u8, u8);
const BACKGROUND: Color = (12, 16, 24);
const TITLE: Color = (28, 70, 60);
const TRACK: Color = (36, 44, 60);
const GRAPH: Color = (20, 27, 40);
const TEXT: Color = (232, 238, 244);
const FAINT: Color = (130, 146, 166);
const CALM: Color = (74, 200, 130);
const BUSY: Color = (240, 190, 70);
const FULL: Color = (240, 90, 80);

/// Text of a limited length without an allocator.
struct Text {
    bytes: [u8; 28],
    length: usize,
}

impl Text {
    fn new() -> Self {
        Self {
            bytes: [b' '; 28],
            length: 0,
        }
    }

    fn push(mut self, text: &[u8]) -> Self {
        let free = &mut self.bytes[self.length..];
        let count = text.len().min(free.len());
        free[..count].copy_from_slice(&text[..count]);
        self.length += count;
        self
    }

    /// A number with at least `digits` digits.
    fn number(self, mut value: u64, digits: usize) -> Self {
        let mut buffer = [b'0'; 20];
        let mut start = buffer.len();
        while value != 0 || start > buffer.len() - digits {
            start -= 1;
            buffer[start] = b'0' + (value % 10) as u8;
            value /= 10;
        }
        self.push(&buffer[start..])
    }

    fn as_bytes(&self) -> &[u8] {
        &self.bytes[..self.length]
    }
}

/// Hours, minutes and seconds since the start.
fn clock(ticks: u64) -> Text {
    let seconds = ticks / 100;
    Text::new()
        .number(seconds / 3600, 1)
        .push(b":")
        .number(seconds / 60 % 60, 2)
        .push(b":")
        .number(seconds % 60, 2)
}

/// Used and available memory in MiB.
fn memory(used: u64, total: u64) -> Text {
    const MIB: u64 = 1 << 20;
    Text::new()
        .number((used + MIB / 2) / MIB, 1)
        .push(b"/")
        .number(total / MIB, 1)
        .push(b"M")
}

fn state_name(state: u64) -> &'static [u8] {
    match state {
        sdk::PROCESS_READY | sdk::PROCESS_RUNNING => b"running",
        sdk::PROCESS_BLOCKED => b"waiting",
        _ => b"ended",
    }
}

fn level(percent: u8) -> Color {
    match percent {
        0..=59 => CALM,
        60..=84 => BUSY,
        _ => FULL,
    }
}

pub struct View {
    info: GraphicsInfo,
    left: i32,
    top: i32,
    commands: [DrawCommand; BATCH],
    count: usize,
    complete: bool,
}

impl View {
    pub fn new(info: GraphicsInfo) -> Self {
        Self {
            left: (info.width as i32 - SIZE) / 2,
            top: (info.height as i32 - SIZE) / 2,
            info,
            commands: [DrawCommand::rect(0, 0, 0, 0, 0); BATCH],
            count: 0,
            complete: false,
        }
    }

    /// Whether the picture was drawn at least once.
    pub fn is_complete(&self) -> bool {
        self.complete
    }

    fn color(&self, (red, green, blue): Color) -> u32 {
        self.info.rgb(red, green, blue)
    }

    fn push(&mut self, command: DrawCommand) {
        if self.count == BATCH {
            self.flush();
        }
        self.commands[self.count] = command;
        self.count += 1;
    }

    fn flush(&mut self) {
        sdk::graphics_draw(&self.commands[..self.count]);
        self.count = 0;
    }

    fn rect(&mut self, x: i32, y: i32, width: i32, height: i32, color: Color) {
        let color = self.color(color);
        let command = DrawCommand::rect(self.left + x, self.top + y, width, height, color);
        self.push(command);
    }

    fn text(&mut self, mut x: i32, y: i32, text: &[u8], color: Color) {
        let color = self.color(color);
        for &byte in text {
            if byte != b' ' {
                self.push(DrawCommand::glyph(self.left + x, self.top + y, byte, color));
            }
            x += GLYPH;
        }
    }

    /// Text that ends at the given edge.
    fn text_before(&mut self, right: i32, y: i32, text: &[u8], color: Color) {
        self.text(right - text.len() as i32 * GLYPH, y, text, color);
    }

    /// A name, a bar and a value in one line.
    fn meter(&mut self, y: i32, name: &[u8], percent: u8, value: &Text) {
        const LEFT: i32 = MARGIN + 4 * GLYPH;
        const WIDTH: i32 = INNER - 11 * GLYPH;
        self.text(MARGIN, y, name, FAINT);
        self.rect(LEFT, y + 3, WIDTH, 10, TRACK);
        let filled = (WIDTH * i32::from(percent) + 50) / 100;
        self.rect(LEFT, y + 3, filled, 10, level(percent));
        self.text_before(SIZE - MARGIN, y, value.as_bytes(), TEXT);
    }

    /// The address and the frames of the last second, or what is missing.
    fn network(&mut self, frames: u64) {
        let info = sdk::network_info();
        self.text(MARGIN, NETWORK_Y, b"NET", FAINT);
        let left = MARGIN + 4 * GLYPH;
        match info.link {
            sdk::LINK_UP => {
                let address = sdk::AddressText::new(info.ip);
                self.text(left, NETWORK_Y, address.as_bytes(), TEXT);
                let value = Text::new().number(frames, 1).push(b"/s");
                let color = if frames == 0 { FAINT } else { CALM };
                self.text_before(SIZE - MARGIN, NETWORK_Y, value.as_bytes(), color);
            }
            sdk::LINK_DOWN => self.text(left, NETWORK_Y, b"no cable", BUSY),
            _ => self.text(left, NETWORK_Y, b"no adapter", FAINT),
        }
    }

    fn graph(&mut self, history: &[u8; HISTORY]) {
        self.rect(MARGIN, GRAPH_Y, INNER, GRAPH_HEIGHT, GRAPH);
        let mut x = MARGIN;
        for &value in history {
            let height = (GRAPH_HEIGHT * i32::from(value) + 50) / 100;
            if height != 0 {
                self.rect(x, GRAPH_Y + GRAPH_HEIGHT - height, 2, height, level(value));
            }
            x += 2;
        }
    }

    pub fn draw(&mut self, usage: &Usage, snapshot: &ProcessSnapshot) {
        let system = &snapshot.system;
        self.rect(0, 0, SIZE, SIZE, BACKGROUND);
        self.rect(0, 0, SIZE, TITLE_HEIGHT, TITLE);
        self.text(MARGIN, 3, b"MantOS", TEXT);
        self.text_before(SIZE - MARGIN, 3, clock(system.total_ticks).as_bytes(), TEXT);

        let processor = usage.processor();
        let value = Text::new().number(processor.into(), 1).push(b"%");
        self.meter(PROCESSOR_Y, b"CPU", processor, &value);
        self.meter(
            MEMORY_Y,
            b"MEM",
            percent(system.memory_used_bytes, system.memory_total_bytes),
            &memory(system.memory_used_bytes, system.memory_total_bytes),
        );
        self.network(usage.frames());
        self.graph(usage.history());

        self.text(MARGIN, HEADER_Y, b" ID PROGRAM", FAINT);
        self.text(MARGIN + STATE_COLUMN * GLYPH, HEADER_Y, b"STATE", FAINT);
        self.text_before(SIZE - MARGIN, HEADER_Y, b"CPU", FAINT);
        let mut y = LIST_Y;
        let used = |(_, process): &(usize, &sdk::ProcessInfo)| process.state != sdk::PROCESS_EMPTY;
        let list = snapshot.processes.iter().enumerate().filter(used);
        for (index, process) in list.take(LIST_LENGTH) {
            if self.process(y, process, usage.process(index)) {
                y += LINE;
            }
        }
        self.flush();
        self.complete = true;
    }

    /// Draws nothing if the program has been removed in the meantime.
    fn process(&mut self, y: i32, process: &sdk::ProcessInfo, share: u8) -> bool {
        const NAME_LENGTH: usize = (STATE_COLUMN - NAME_COLUMN - 1) as usize;
        let mut name = [0; sdk::PROCESS_NAME_CAPACITY];
        let Some(length) = sdk::process_name(process.id, &mut name) else {
            return false;
        };
        let color = if process.state == sdk::PROCESS_EXITED { FAINT } else { TEXT };
        let id = Text::new().number(process.id, 1);
        self.text_before(MARGIN + (NAME_COLUMN - 1) * GLYPH, y, id.as_bytes(), FAINT);
        self.text(MARGIN + NAME_COLUMN * GLYPH, y, &name[..length.min(NAME_LENGTH)], color);
        self.text(MARGIN + STATE_COLUMN * GLYPH, y, state_name(process.state), color);
        let value = Text::new().number(share.into(), 1).push(b"%");
        let color = if share == 0 { FAINT } else { level(share) };
        self.text_before(SIZE - MARGIN, y, value.as_bytes(), color);
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn times_and_sizes_are_readable() {
        assert_eq!(clock(0).as_bytes(), b"0:00:00");
        assert_eq!(clock(100 * (2 * 3600 + 3 * 60 + 4) + 99).as_bytes(), b"2:03:04");
        assert_eq!(memory(0x18_0000, 16 << 20).as_bytes(), b"2/16M");
        assert_eq!(Text::new().number(0, 1).push(b"%").as_bytes(), b"0%");
        assert_eq!(Text::new().push(&[b'x'; 99]).as_bytes(), [b'x'; 28]);
    }

    #[test]
    fn everything_fits_on_the_display() {
        assert!(LIST_Y + LIST_LENGTH as i32 * LINE <= SIZE + 1);
        assert!(HISTORY as i32 * 2 <= INNER);
    }
}
