use mantos_sdk::DrawCommand;

pub use crate::canvas::MAX_COMMANDS;

pub const MAGIC: u8 = 0xa5;
pub const FRAME_MAGIC: u8 = MAGIC;
pub const INPUT_PACKET_SIZE: usize = 8;
pub const FRAME_HEADER_SIZE: usize = 8;
pub const COMMAND_SIZE: usize = 24;
pub const SMALL_FRAME_SIZE: usize = FRAME_HEADER_SIZE + MAX_COMMANDS * COMMAND_SIZE;
pub const SMALL_FRAME_PAYLOAD: usize = MAX_COMMANDS * COMMAND_SIZE;
pub const MAX_FRAME_PAYLOAD: usize = SMALL_FRAME_PAYLOAD;
pub const MAX_FRAME_SIZE: usize = SMALL_FRAME_SIZE;
/// Large applications opt into anonymous storage on the desktop.
pub const LARGE_FRAME_PAYLOAD: usize = u16::MAX as usize;
pub const LARGE_FRAME_SIZE: usize = FRAME_HEADER_SIZE + LARGE_FRAME_PAYLOAD;
/// GUI-only command followed by `width` bytes of UTF-8 text.
pub const TEXT_COMMAND: u32 = 4;

const INPUT_MOUSE: u8 = 1;
const INPUT_KEY: u8 = 2;
const INPUT_RESIZE: u8 = 3;
const INPUT_FOCUS: u8 = 4;
const INPUT_WHEEL: u8 = 5;
const FRAME_TYPE: u8 = 0x10;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Input {
    /// Content-relative pointer position and button bits (left, right, middle).
    Mouse { x: i16, y: i16, buttons: u8 },
    Key(u8),
    Resize { width: u16, height: u16 },
    Focus(bool),
    Wheel(i8),
}

fn put_u16(output: &mut [u8], offset: usize, value: u16) {
    output[offset..offset + 2].copy_from_slice(&value.to_le_bytes());
}

fn get_u16(input: &[u8], offset: usize) -> u16 {
    u16::from_le_bytes([input[offset], input[offset + 1]])
}

fn put_i16(output: &mut [u8], offset: usize, value: i16) {
    put_u16(output, offset, value as u16);
}

fn get_i16(input: &[u8], offset: usize) -> i16 {
    get_u16(input, offset) as i16
}

pub fn encode_input(input: Input, output: &mut [u8; INPUT_PACKET_SIZE]) {
    output.fill(0);
    output[0] = MAGIC;
    match input {
        Input::Mouse { x, y, buttons } => {
            output[1] = INPUT_MOUSE;
            put_i16(output, 2, x);
            put_i16(output, 4, y);
            output[6] = buttons;
        }
        Input::Key(scancode) => {
            output[1] = INPUT_KEY;
            output[2] = scancode;
        }
        Input::Resize { width, height } => {
            output[1] = INPUT_RESIZE;
            put_u16(output, 2, width);
            put_u16(output, 4, height);
        }
        Input::Focus(focused) => {
            output[1] = INPUT_FOCUS;
            output[2] = u8::from(focused);
        }
        Input::Wheel(steps) => {
            output[1] = INPUT_WHEEL;
            output[2] = steps as u8;
        }
    }
}

pub fn decode_input(input: &[u8]) -> Option<Input> {
    if input.len() != INPUT_PACKET_SIZE || input[0] != MAGIC {
        return None;
    }
    match input[1] {
        INPUT_MOUSE => Some(Input::Mouse {
            x: get_i16(input, 2),
            y: get_i16(input, 4),
            buttons: input[6],
        }),
        INPUT_KEY => Some(Input::Key(input[2])),
        INPUT_RESIZE => Some(Input::Resize {
            width: get_u16(input, 2),
            height: get_u16(input, 4),
        }),
        INPUT_FOCUS => Some(Input::Focus(input[2] != 0)),
        INPUT_WHEEL => Some(Input::Wheel(input[2] as i8)),
        _ => None,
    }
}

/// Decodes the fixed-size input packets without assuming packet boundaries in
/// the terminal byte stream.
pub struct InputDecoder {
    packet: [u8; INPUT_PACKET_SIZE],
    len: usize,
}

impl InputDecoder {
    pub const fn new() -> Self {
        Self {
            packet: [0; INPUT_PACKET_SIZE],
            len: 0,
        }
    }

    pub fn push(&mut self, byte: u8) -> Option<Input> {
        if self.len == 0 && byte != MAGIC {
            return None;
        }
        self.packet[self.len] = byte;
        self.len += 1;
        if self.len < INPUT_PACKET_SIZE {
            return None;
        }
        self.len = 0;
        decode_input(&self.packet)
    }
}

fn put_u32(output: &mut [u8], offset: usize, value: u32) {
    output[offset..offset + 4].copy_from_slice(&value.to_le_bytes());
}

fn get_u32(input: &[u8], offset: usize) -> u32 {
    u32::from_le_bytes([
        input[offset],
        input[offset + 1],
        input[offset + 2],
        input[offset + 3],
    ])
}

pub fn encode_command(command: &DrawCommand, output: &mut [u8]) {
    put_u32(output, 0, command.kind);
    put_u32(output, 4, command.x as u32);
    put_u32(output, 8, command.y as u32);
    put_u32(output, 12, command.width as u32);
    put_u32(output, 16, command.height as u32);
    put_u32(output, 20, command.color);
}

pub fn decode_command(input: &[u8]) -> Option<DrawCommand> {
    if input.len() < COMMAND_SIZE {
        return None;
    }
    let kind = get_u32(input, 0);
    if kind > TEXT_COMMAND {
        return None;
    }
    Some(DrawCommand {
        kind,
        x: get_u32(input, 4) as i32,
        y: get_u32(input, 8) as i32,
        width: get_u32(input, 12) as i32,
        height: get_u32(input, 16) as i32,
        color: get_u32(input, 20),
    })
}

/// Starts a replacement frame and returns its total encoded size.
pub fn init_frame(output: &mut [u8], payload_len: usize) -> Option<usize> {
    if payload_len > u16::MAX as usize {
        return None;
    }
    let total = FRAME_HEADER_SIZE.checked_add(payload_len)?;
    if output.len() < total {
        return None;
    }
    output[0] = FRAME_MAGIC;
    output[1] = FRAME_TYPE;
    put_u16(output, 2, payload_len as u16);
    output[4..FRAME_HEADER_SIZE].fill(0);
    Some(total)
}

/// Encodes one complete replacement frame. The desktop keeps the latest frame
/// so it can repaint after moving or uncovering a window.
pub fn encode_frame(commands: &[DrawCommand], output: &mut [u8]) -> Option<usize> {
    let payload_len = commands.len().checked_mul(COMMAND_SIZE)?;
    let total = init_frame(output, payload_len)?;
    for (index, command) in commands.iter().enumerate() {
        encode_command(command, &mut output[FRAME_HEADER_SIZE + index * COMMAND_SIZE..]);
    }
    Some(total)
}

/// A frame builder for applications whose visible text exceeds the small
/// command canvas. It writes into caller-owned storage, often anonymous memory.
pub struct FrameWriter<'a> {
    output: &'a mut [u8],
    len: usize,
    failed: bool,
}

impl<'a> FrameWriter<'a> {
    pub fn new(output: &'a mut [u8]) -> Self {
        let mut writer = Self { output, len: FRAME_HEADER_SIZE, failed: false };
        if writer.output.len() < FRAME_HEADER_SIZE {
            writer.failed = true;
            return writer;
        }
        writer.output[0] = FRAME_MAGIC;
        writer.output[1] = FRAME_TYPE;
        writer.output[2..FRAME_HEADER_SIZE].fill(0);
        writer
    }

    fn reserve(&mut self, length: usize) -> Option<usize> {
        let end = self.len.checked_add(length)?;
        if end > self.output.len() || end > FRAME_HEADER_SIZE + u16::MAX as usize {
            self.failed = true;
            return None;
        }
        let start = self.len;
        self.len = end;
        Some(start)
    }

    pub fn command(&mut self, command: &DrawCommand) -> bool {
        let Some(start) = self.reserve(COMMAND_SIZE) else { return false };
        encode_command(command, &mut self.output[start..]);
        true
    }

    pub fn text(&mut self, x: i32, y: i32, text: &str, color: u32) -> bool {
        let Some(start) = self.reserve(COMMAND_SIZE + text.len()) else { return false };
        let written = encode_text_run(x, y, text, color, &mut self.output[start..]);
        written.is_some()
    }

    /// Writes a canvas, coalescing adjacent Latin-1 glyphs into UTF-8 text runs.
    pub fn canvas<const N: usize>(&mut self, canvas: &crate::Canvas<N>) -> bool {
        let commands = canvas.commands();
        let mut index = 0usize;
        while index < commands.len() {
            let command = commands[index];
            let glyph = command.width as u8;
            let text_glyph = command.kind == DrawCommand::GLYPH
                && ((0x20..=0x7e).contains(&glyph) || (0xa0..=0xff).contains(&glyph));
            if text_glyph {
                let mut end = index + 1;
                let mut byte_len = if glyph < 0x80 { 1 } else { 2 };
                while end < commands.len() {
                    let next = commands[end];
                    let previous = commands[end - 1];
                    let next_glyph = next.width as u8;
                    if next.kind != DrawCommand::GLYPH
                        || next.color != command.color
                        || next.y != command.y
                        || !((0x20..=0x7e).contains(&next_glyph)
                            || (0xa0..=0xff).contains(&next_glyph))
                        || next.x != previous.x + crate::canvas::CHARACTER_WIDTH
                    {
                        break;
                    }
                    byte_len += if next_glyph < 0x80 { 1 } else { 2 };
                    end += 1;
                }
                if end - index > 1 {
                    let Some(start) = self.reserve(COMMAND_SIZE + byte_len) else { return false };
                    let header = DrawCommand {
                        kind: TEXT_COMMAND,
                        x: command.x,
                        y: command.y,
                        width: byte_len as i32,
                        height: 0,
                        color: command.color,
                    };
                    encode_command(&header, &mut self.output[start..]);
                    let mut output = start + COMMAND_SIZE;
                    for current in &commands[index..end] {
                        let mut encoded = [0u8; 4];
                        let text = (current.width as u8 as char).encode_utf8(&mut encoded);
                        let bytes = text.as_bytes();
                        self.output[output..output + bytes.len()].copy_from_slice(bytes);
                        output += bytes.len();
                    }
                    index = end;
                    continue;
                }
            }
            if !self.command(&command) {
                return false;
            }
            index += 1;
        }
        !self.failed
    }

    pub fn finish(self) -> Option<usize> {
        if self.failed {
            return None;
        }
        let payload_len = self.len - FRAME_HEADER_SIZE;
        put_u16(self.output, 2, payload_len as u16);
        Some(self.len)
    }
}

/// Appends one UTF-8 text run to a frame being built by `FrameWriter`.
pub fn encode_text_run(
    x: i32,
    y: i32,
    text: &str,
    color: u32,
    output: &mut [u8],
) -> Option<usize> {
    let length = text.len();
    if length > i32::MAX as usize || output.len() < COMMAND_SIZE + length {
        return None;
    }
    let command = DrawCommand {
        kind: TEXT_COMMAND,
        x,
        y,
        width: length as i32,
        height: 0,
        color,
    };
    encode_command(&command, output);
    output[COMMAND_SIZE..COMMAND_SIZE + length].copy_from_slice(text.as_bytes());
    Some(COMMAND_SIZE + length)
}

/// Incremental decoder for the desktop side of the frame stream.
pub struct FrameDecoder {
    header: [u8; FRAME_HEADER_SIZE],
    header_len: usize,
    /// The inline buffer is used by calculator-sized frames. Large frames can
    /// instead borrow caller-owned anonymous memory through `with_payload`.
    inline_payload: [u8; SMALL_FRAME_PAYLOAD],
    external_payload: *mut u8,
    capacity: usize,
    payload_len: usize,
    expected: usize,
    complete: bool,
}

impl FrameDecoder {
    pub const fn new() -> Self {
        Self {
            header: [0; FRAME_HEADER_SIZE],
            header_len: 0,
            inline_payload: [0; SMALL_FRAME_PAYLOAD],
            external_payload: core::ptr::null_mut(),
            capacity: 0,
            payload_len: 0,
            expected: 0,
            complete: false,
        }
    }

    pub fn with_payload(payload: &mut [u8]) -> Self {
        let mut decoder = Self::new();
        decoder.set_payload(payload);
        decoder
    }

    pub fn set_payload(&mut self, payload: &mut [u8]) {
        self.external_payload = payload.as_mut_ptr();
        self.capacity = payload.len();
        self.reset();
    }

    fn payload_pointer(&mut self) -> *mut u8 {
        if self.capacity == 0 {
            self.inline_payload.as_mut_ptr()
        } else {
            self.external_payload
        }
    }

    pub fn reset(&mut self) {
        self.header_len = 0;
        self.payload_len = 0;
        self.expected = 0;
        self.complete = false;
    }

    /// Returns `true` once a complete frame is available in `payload`.
    pub fn push(&mut self, byte: u8) -> bool {
        if self.complete {
            self.reset();
        }
        if self.header_len == 0 {
            if byte != FRAME_MAGIC {
                return false;
            }
            self.header[0] = byte;
            self.header_len = 1;
            return false;
        }
        if self.header_len < FRAME_HEADER_SIZE {
            self.header[self.header_len] = byte;
            self.header_len += 1;
            if self.header_len < FRAME_HEADER_SIZE {
                return false;
            }
            if self.header[1] != FRAME_TYPE {
                self.reset();
                return false;
            }
            let length = get_u16(&self.header, 2) as usize;
            let capacity = if self.capacity == 0 {
                SMALL_FRAME_PAYLOAD
            } else {
                self.capacity
            };
            if length > capacity || length > u16::MAX as usize {
                self.reset();
                return false;
            }
            self.expected = length;
            self.payload_len = 0;
            if length == 0 {
                self.complete = true;
                return true;
            }
            return false;
        }
        let pointer = self.payload_pointer();
        unsafe { *pointer.add(self.payload_len) = byte };
        self.payload_len += 1;
        if self.payload_len == self.expected {
            self.complete = true;
            return true;
        }
        false
    }

    pub fn payload(&self) -> &[u8] {
        let pointer = if self.capacity == 0 {
            self.inline_payload.as_ptr()
        } else {
            self.external_payload
        };
        unsafe { core::slice::from_raw_parts(pointer, self.payload_len) }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn input_packets_survive_stream_boundaries() {
        let input = Input::Mouse {
            x: -12,
            y: 340,
            buttons: 1,
        };
        let mut packet = [0; INPUT_PACKET_SIZE];
        encode_input(input, &mut packet);
        let mut decoder = InputDecoder::new();
        let mut decoded = None;
        for byte in packet {
            if let Some(input) = decoder.push(byte) {
                decoded = Some(input);
            }
        }
        assert_eq!(decoded, Some(input));
    }

    #[test]
    fn frames_survive_stream_boundaries() {
        let commands = [
            DrawCommand::rect(1, 2, 3, 4, 0x123456),
            DrawCommand::glyph(5, 6, b'7', 0xabcdef),
        ];
        let mut encoded = [0; MAX_FRAME_SIZE];
        let length = encode_frame(&commands, &mut encoded).unwrap();
        let mut decoder = FrameDecoder::new();
        for &byte in &encoded[..length - 1] {
            assert!(!decoder.push(byte));
        }
        assert!(decoder.push(encoded[length - 1]));
        assert_eq!(decoder.payload().len(), commands.len() * COMMAND_SIZE);
        let decoded = decode_command(&decoder.payload()[..COMMAND_SIZE]).unwrap();
        assert_eq!(decoded.x, 1);
        assert_eq!(decoded.color, 0x123456);
        let decoded = decode_command(&decoder.payload()[COMMAND_SIZE..]).unwrap();
        assert_eq!(decoded.width, b'7' as i32);
    }

    #[test]
    fn frame_writer_compresses_latin1_and_decodes_large_payloads() {
        let mut canvas = crate::Canvas::<8>::with_capacity();
        canvas.text_utf8(4, 8, "A\u{e4}", [1, 2, 3]);
        let mut storage = [0u8; 256];
        let length = {
            let mut writer = FrameWriter::new(&mut storage);
            assert!(writer.canvas(&canvas));
            writer.finish().unwrap()
        };
        let command = decode_command(&storage[FRAME_HEADER_SIZE..]).unwrap();
        assert_eq!(command.kind, TEXT_COMMAND);
        assert_eq!(command.width as usize, 3);
        assert_eq!(&storage[FRAME_HEADER_SIZE + COMMAND_SIZE..length], "A\u{e4}".as_bytes());

        let mut large = [0u8; LARGE_FRAME_PAYLOAD];
        let mut decoder = FrameDecoder::with_payload(&mut large);
        let mut complete = false;
        for &byte in &storage[..length] {
            complete = decoder.push(byte) || complete;
        }
        assert!(complete);
        assert_eq!(decoder.payload(), &storage[FRAME_HEADER_SIZE..length]);
    }

    #[test]
    fn writer_rejects_payloads_that_do_not_fit() {
        let mut storage = [0u8; FRAME_HEADER_SIZE + COMMAND_SIZE];
        let mut writer = FrameWriter::new(&mut storage);
        assert!(!writer.text(0, 0, "too long", 0));
        assert!(writer.finish().is_none());
    }
}
