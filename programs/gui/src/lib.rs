#![no_std]

pub mod canvas;
pub mod geometry;
pub mod keys;
pub mod protocol;
pub mod text;
pub mod theme;
pub mod widgets;

pub use canvas::{glyph_code, Canvas, Color, LARGE_COMMANDS};
pub use geometry::Rect;
pub use keys::{Key, KeyDecoder, KeyEvent};
pub use text::TextBuffer;
pub use protocol::{encode_text_run, init_frame, FrameWriter, TEXT_COMMAND};
pub use theme::Theme;
pub use widgets::{Button, Label, ListView};
pub use protocol::{
    decode_command, decode_input, encode_frame, encode_input, FrameDecoder, Input, InputDecoder,
    COMMAND_SIZE, FRAME_HEADER_SIZE, FRAME_MAGIC, INPUT_PACKET_SIZE, MAX_COMMANDS,
    MAX_FRAME_PAYLOAD, MAX_FRAME_SIZE, LARGE_FRAME_PAYLOAD, LARGE_FRAME_SIZE,
    SMALL_FRAME_PAYLOAD, MAGIC,
};
