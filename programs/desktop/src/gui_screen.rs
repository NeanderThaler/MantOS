use mantos_gui::{
    FrameDecoder, LARGE_FRAME_PAYLOAD, SMALL_FRAME_PAYLOAD,
};

/// The latest complete frame and its incremental stream decoder for one GUI
/// window. Small frames use inline storage; large frames use anonymous memory.
pub struct GuiScreen {
    decoder: FrameDecoder,
    frame: [u8; SMALL_FRAME_PAYLOAD],
    frame_len: usize,
    large_decoder: *mut u8,
    large_frame: *mut u8,
    large_capacity: usize,
    large_frame_capacity: usize,
    large_frame_len: usize,
    pub dirty: bool,
}

impl GuiScreen {
    pub const fn new() -> Self {
        Self {
            decoder: FrameDecoder::new(),
            frame: [0; SMALL_FRAME_PAYLOAD],
            frame_len: 0,
            large_decoder: core::ptr::null_mut(),
            large_frame: core::ptr::null_mut(),
            large_capacity: 0,
            large_frame_capacity: 0,
            large_frame_len: 0,
            dirty: false,
        }
    }

    pub fn set_large_storage(&mut self, decoder: &mut [u8], frame: &mut [u8]) {
        let capacity = decoder.len().min(LARGE_FRAME_PAYLOAD);
        let frame_capacity = frame.len().min(LARGE_FRAME_PAYLOAD);
        if capacity < SMALL_FRAME_PAYLOAD || frame_capacity < SMALL_FRAME_PAYLOAD {
            return;
        }
        self.large_decoder = decoder.as_mut_ptr();
        self.large_frame = frame.as_mut_ptr();
        self.large_capacity = capacity;
        self.large_frame_capacity = frame_capacity;
        self.decoder.set_payload(&mut decoder[..capacity]);
        self.reset();
    }

    pub fn reset(&mut self) {
        self.decoder.reset();
        self.frame_len = 0;
        self.large_frame_len = 0;
        self.dirty = false;
    }

    pub fn clear_large_storage(&mut self) {
        self.large_decoder = core::ptr::null_mut();
        self.large_frame = core::ptr::null_mut();
        self.large_capacity = 0;
        self.large_frame_capacity = 0;
        self.decoder = FrameDecoder::new();
        self.reset();
    }

    pub fn push(&mut self, byte: u8) {
        if !self.decoder.push(byte) {
            return;
        }
        let payload = self.decoder.payload();
        if payload.len() <= self.frame.len() {
            self.frame[..payload.len()].copy_from_slice(payload);
            self.frame_len = payload.len();
            self.large_frame_len = 0;
        } else if !self.large_frame.is_null() && payload.len() <= self.large_frame_capacity {
            unsafe {
                core::ptr::copy_nonoverlapping(
                    payload.as_ptr(),
                    self.large_frame,
                    payload.len(),
                );
            }
            self.large_frame_len = payload.len();
        } else {
            return;
        }
        self.dirty = true;
    }

    pub fn frame(&self) -> &[u8] {
        if self.large_frame_len != 0 {
            unsafe {
                core::slice::from_raw_parts(self.large_frame, self.large_frame_len)
            }
        } else {
            &self.frame[..self.frame_len]
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use mantos_gui::{Canvas, FrameWriter};
    use std::vec;

    #[test]
    fn large_frames_use_external_storage_and_clear_completely() {
        let mut decoder_storage = vec![0; LARGE_FRAME_PAYLOAD];
        let mut frame_storage = vec![0; LARGE_FRAME_PAYLOAD];
        let mut screen = GuiScreen::new();
        screen.set_large_storage(&mut decoder_storage, &mut frame_storage);

        let mut canvas = Canvas::<256>::with_capacity();
        for _ in 0..129 {
            assert!(canvas.rect(0, 0, 1, 1, [1, 2, 3]));
        }
        let mut encoded = vec![0; mantos_gui::LARGE_FRAME_SIZE];
        let length = {
            let mut writer = FrameWriter::new(&mut encoded);
            assert!(writer.canvas(&canvas));
            writer.finish().unwrap()
        };
        assert!(length - mantos_gui::FRAME_HEADER_SIZE > SMALL_FRAME_PAYLOAD);
        for &byte in &encoded[..length] {
            screen.push(byte);
        }
        assert_eq!(screen.frame(), &encoded[mantos_gui::FRAME_HEADER_SIZE..length]);
        assert!(screen.dirty);

        screen.clear_large_storage();
        assert!(screen.frame().is_empty());
        assert!(!screen.dirty);

        let commands = [mantos_sdk::DrawCommand::rect(1, 2, 3, 4, 0x123456)];
        let mut small = [0; mantos_gui::MAX_FRAME_SIZE];
        let small_length = mantos_gui::encode_frame(&commands, &mut small).unwrap();
        for &byte in &small[..small_length] {
            screen.push(byte);
        }
        assert_eq!(screen.frame(), &small[mantos_gui::FRAME_HEADER_SIZE..small_length]);
    }
}
