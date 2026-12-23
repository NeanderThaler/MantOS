//! SDPCM, the framing of function 2: a length and its complement, then a
//! sequence number, a channel and the credits which the chip hands out.
//!
//! Adapted from Linux's `brcmfmac` (`sdio.c`):
//! Copyright (c) 2010 Broadcom Corporation
//!
//! Permission to use, copy, modify, and/or distribute this software for any
//! purpose with or without fee is hereby granted, provided that the above
//! copyright notice and this permission notice appear in all copies.
//!
//! THE SOFTWARE IS PROVIDED "AS IS" AND THE AUTHOR DISCLAIMS ALL WARRANTIES
//! WITH REGARD TO THIS SOFTWARE INCLUDING ALL IMPLIED WARRANTIES OF
//! MERCHANTABILITY AND FITNESS. IN NO EVENT SHALL THE AUTHOR BE LIABLE FOR ANY
//! SPECIAL, DIRECT, INDIRECT, OR CONSEQUENTIAL DAMAGES OR ANY DAMAGES
//! WHATSOEVER RESULTING FROM LOSS OF USE, DATA OR PROFITS, WHETHER IN AN ACTION
//! OF CONTRACT, NEGLIGENCE OR OTHER TORTIOUS ACTION, ARISING OUT OF OR IN
//! CONNECTION WITH THE USE OR PERFORMANCE OF THIS SOFTWARE.

pub const HEADER: usize = 12;
pub const CONTROL: u8 = 0;
pub const EVENT: u8 = 1;
pub const DATA: u8 = 2;
pub const GLOM: u8 = 3;

/// A frame from the chip; its payload is at `offset..length`.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Frame {
    pub channel: u8,
    pub offset: usize,
    pub length: usize,
}

/// The state of both directions.
pub struct Sdpcm {
    /// Sequence number of the next frame to the chip.
    sequence: u8,
    /// The chip takes frames with sequence numbers before this one.
    window: u8,
    /// Priorities which the chip does not take at the moment.
    stopped: u8,
}

impl Sdpcm {
    pub const fn new() -> Self {
        Self {
            sequence: 0xff,
            window: 0,
            stopped: 0,
        }
    }

    /// Whether the chip takes another frame on `channel`.
    pub fn can_send(&self, channel: u8) -> bool {
        let credits = self.window.wrapping_sub(self.sequence);
        credits != 0 && credits & 0x80 == 0 && (channel == CONTROL || self.stopped == 0)
    }

    /// Writes the header in front of `length` bytes of payload, which follow at
    /// [`HEADER`], and returns the length of the frame. Uses one credit.
    pub fn send(&mut self, channel: u8, frame: &mut [u8], length: usize) -> usize {
        let total = HEADER + length;
        let size = total as u16;
        frame[..2].copy_from_slice(&size.to_le_bytes());
        frame[2..4].copy_from_slice(&(!size).to_le_bytes());
        frame[4..HEADER].copy_from_slice(&[self.sequence, channel, 0, HEADER as u8, 0, 0, 0, 0]);
        self.sequence = self.sequence.wrapping_add(1);
        total
    }

    /// Takes a received header; `Ok(None)` if there is no frame.
    pub fn receive(&mut self, header: &[u8]) -> Result<Option<Frame>, ()> {
        let [a, b, c, d, _, channel, _, offset, stopped, window, ..] = *header else {
            return Err(());
        };
        let (length, check) = (u16::from_le_bytes([a, b]), u16::from_le_bytes([c, d]));
        if length == 0 && check == 0 {
            return Ok(None);
        }
        let (length, offset) = (usize::from(length), usize::from(offset));
        if length as u16 != !check || length < HEADER || offset < HEADER || offset > length {
            return Err(());
        }
        self.stopped = stopped;
        self.window = if window.wrapping_sub(self.sequence) > 0x40 {
            self.sequence.wrapping_add(2)
        } else {
            window
        };
        Ok(Some(Frame {
            channel: channel & 0x0f,
            offset,
            length,
        }))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn header(length: u16, channel: u8, stopped: u8, window: u8) -> [u8; HEADER] {
        let [a, b] = length.to_le_bytes();
        let [c, d] = (!length).to_le_bytes();
        [
            a,
            b,
            c,
            d,
            0,
            channel,
            0,
            HEADER as u8,
            stopped,
            window,
            0,
            0,
        ]
    }

    #[test]
    fn sends_only_with_credits_and_takes_them_from_received_frames() {
        let mut sdpcm = Sdpcm::new();
        let mut frame = [0; 32];
        assert!(sdpcm.can_send(CONTROL));
        assert_eq!(sdpcm.send(CONTROL, &mut frame, 4), 16);
        assert_eq!(frame[..12], [16, 0, 0xef, 0xff, 0xff, 0, 0, 12, 0, 0, 0, 0]);
        assert!(!sdpcm.can_send(CONTROL));

        let received = sdpcm.receive(&header(30, 0x20 | DATA, 0, 2)).unwrap();
        assert_eq!(
            received,
            Some(Frame {
                channel: DATA,
                offset: 12,
                length: 30
            })
        );
        for sequence in 0..2 {
            assert!(sdpcm.can_send(DATA));
            sdpcm.send(DATA, &mut frame, 0);
            assert_eq!(frame[4], sequence);
        }
        assert!(!sdpcm.can_send(DATA));

        sdpcm.receive(&header(12, CONTROL, 1, 4)).unwrap();
        assert!(sdpcm.can_send(CONTROL));
        assert!(!sdpcm.can_send(DATA), "stopped priority");
    }

    #[test]
    fn rejects_broken_headers_and_knows_an_empty_fifo() {
        let mut sdpcm = Sdpcm::new();
        assert_eq!(sdpcm.receive(&[0; HEADER]), Ok(None));
        let mut broken = header(30, DATA, 0, 2);
        broken[2] ^= 1;
        assert_eq!(sdpcm.receive(&broken), Err(()));
        assert_eq!(sdpcm.receive(&header(8, DATA, 0, 2)), Err(()));
        let mut outside = header(30, DATA, 0, 2);
        outside[7] = 31;
        assert_eq!(sdpcm.receive(&outside), Err(()));
    }
}
