//! Compact frame encoding for applications with many glyph commands.

use mantos_gui::{Canvas, FrameWriter, TextBuffer};

/// Encodes a frame like `FrameWriter::canvas`, but lets a run of text continue
/// across spaces. Spaces paint nothing, and joining them avoids splitting a
/// line into more runs than a large window can hold.
pub fn write_frame<const N: usize>(frame: &mut [u8], canvas: &Canvas<N>) -> Option<usize> {
    let mut writer = FrameWriter::new(frame);
    let mut run = TextBuffer::<1024>::with_capacity();
    let (mut x, mut y, mut color, mut columns) = (0, 0, 0, 0);
    for command in canvas.commands() {
        let glyph = command.kind == mantos_sdk::DrawCommand::GLYPH;
        let character = command.width as u8;
        if glyph && character == b' ' {
            continue;
        }
        let mut encoded = [0u8; 4];
        let text = (character as char).encode_utf8(&mut encoded);
        let gap = command.x - (x + 8 * columns);
        let continues = glyph
            && !run.is_empty()
            && command.y == y
            && command.color == color
            && gap >= 0
            && gap % 8 == 0
            && run.len() + (gap / 8) as usize + text.len() <= 1024;
        if continues {
            for _ in 0..gap / 8 {
                let _ = run.insert(" ");
            }
            columns += gap / 8;
        } else {
            if !run.is_empty() && !writer.text(x, y, run.as_str(), color) {
                return None;
            }
            run.clear();
            (x, y, color, columns) = (command.x, command.y, command.color, 0);
        }
        if glyph {
            let _ = run.insert(text);
            columns += 1;
        } else if !writer.command(command) {
            return None;
        }
    }
    if !run.is_empty() && !writer.text(x, y, run.as_str(), color) {
        return None;
    }
    writer.finish()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn text_runs_continue_across_spaces() {
        let mut canvas = Canvas::new();
        assert!(canvas.text(0, 0, b"a", [1, 1, 1]));
        assert!(canvas.text(8, 0, b" ", [2, 2, 2]));
        assert!(canvas.text(16, 0, b"b", [1, 1, 1]));
        let mut frame = [0u8; 128];
        let length = write_frame(&mut frame, &canvas).unwrap();
        let run = mantos_gui::decode_command(&frame[mantos_gui::FRAME_HEADER_SIZE..]).unwrap();
        assert_eq!(
            (run.kind, run.x, run.width),
            (mantos_gui::TEXT_COMMAND, 0, 3)
        );
        assert_eq!(
            length,
            mantos_gui::FRAME_HEADER_SIZE + mantos_gui::COMMAND_SIZE + 3
        );
        assert_eq!(&frame[length - 3..length], b"a b");
    }
}
