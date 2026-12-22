//! Short texts that are put together from numbers.

use core::fmt::Write;

pub struct Label {
    bytes: [u8; 32],
    len: usize,
}

impl Label {
    /// Text beyond 32 bytes is left out.
    pub fn new(arguments: core::fmt::Arguments) -> Self {
        let mut label = Self { bytes: [0; 32], len: 0 };
        let _ = label.write_fmt(arguments);
        label
    }

    pub fn as_str(&self) -> &str {
        core::str::from_utf8(&self.bytes[..self.len]).unwrap_or("")
    }
}

impl Write for Label {
    fn write_str(&mut self, text: &str) -> core::fmt::Result {
        let end = self.len + text.len();
        self.bytes
            .get_mut(self.len..end)
            .ok_or(core::fmt::Error)?
            .copy_from_slice(text.as_bytes());
        self.len = end;
        Ok(())
    }
}
