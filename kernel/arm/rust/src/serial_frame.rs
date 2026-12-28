//! Frames of the serial network, each after its length in two bytes. Apart from
//! the port, so that the tests on the PC reach it.

/// A frame is too large for the buffer.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct TooLarge;

#[derive(Default)]
pub struct Frame {
    /// Bytes of the current frame, including its length.
    count: usize,
    length: usize,
    /// Payload bytes left to discard after an oversized frame.
    discard: usize,
}

impl Frame {
    /// Whether the rest of a frame is on its way. A rest to discard does not
    /// count, as nothing waits for it.
    pub fn partial(&self) -> bool {
        self.count != 0
    }

    /// Takes the next byte, and returns the length of a frame which is complete.
    pub fn push(&mut self, byte: u8, buffer: &mut [u8]) -> Result<Option<usize>, TooLarge> {
        if self.discard != 0 {
            self.discard -= 1;
            return Ok(None);
        }
        match self.count {
            0 | 1 => self.length = self.length << 8 | usize::from(byte),
            at => {
                let Some(output) = buffer.get_mut(at - 2) else {
                    self.discard = self.length.saturating_sub(self.count - 1);
                    (self.count, self.length) = (0, 0);
                    return Err(TooLarge);
                };
                *output = byte;
            }
        }
        self.count += 1;
        if self.count == self.length + 2 {
            let length = self.length;
            (self.count, self.length) = (0, 0);
            return Ok(Some(length));
        }
        Ok(None)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn oversized_frame_is_discarded_before_valid_input() {
        let mut frame = Frame::default();
        let mut buffer = [0; 1];
        for byte in [0, 3, 0xaa] {
            assert_eq!(frame.push(byte, &mut buffer), Ok(None));
        }
        assert_eq!(frame.push(0xbb, &mut buffer), Err(TooLarge));
        assert!(!frame.partial());
        for byte in [0xcc, 0, 1] {
            assert_eq!(frame.push(byte, &mut buffer), Ok(None));
        }
        assert_eq!(frame.push(0xdd, &mut buffer), Ok(Some(1)));
        assert_eq!(buffer, [0xdd]);
    }
}
