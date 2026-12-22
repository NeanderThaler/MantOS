/// A fixed-capacity UTF-8 text buffer with a cursor at a character boundary.
///
/// This is intended for small notepad and input controls. It never allocates;
/// insertion fails without changing the buffer when the capacity is exceeded.
pub const TEXT_CAPACITY: usize = 256;

pub struct TextBuffer<const N: usize = TEXT_CAPACITY> {
    bytes: [u8; N],
    len: usize,
    cursor: usize,
}

impl TextBuffer<TEXT_CAPACITY> {
    pub const CAPACITY: usize = TEXT_CAPACITY;

    pub const fn new() -> Self {
        Self::with_capacity()
    }
}

impl<const N: usize> TextBuffer<N> {
    /// Initializes a buffer in caller-owned storage without a large temporary
    /// value on the stack.
    ///
    /// # Safety
    /// `pointer` must be valid for writes of `Self` and properly aligned.
    pub unsafe fn init_in_place(pointer: *mut Self) {
        core::ptr::write_bytes(pointer, 0, 1);
        (*pointer).len = 0;
        (*pointer).cursor = 0;
    }

    pub const fn with_capacity() -> Self {
        Self {
            bytes: [0; N],
            len: 0,
            cursor: 0,
        }
    }

    pub fn as_str(&self) -> &str {
        match core::str::from_utf8(&self.bytes[..self.len]) {
            Ok(text) => text,
            Err(_) => "",
        }
    }

    pub fn as_bytes(&self) -> &[u8] {
        &self.bytes[..self.len]
    }

    pub fn len(&self) -> usize {
        self.len
    }

    pub fn is_empty(&self) -> bool {
        self.len == 0
    }

    pub fn cursor(&self) -> usize {
        self.cursor
    }

    pub fn set_cursor(&mut self, cursor: usize) -> bool {
        if cursor > self.len || !self.as_str().is_char_boundary(cursor) {
            return false;
        }
        self.cursor = cursor;
        true
    }

    pub fn clear(&mut self) {
        self.len = 0;
        self.cursor = 0;
    }

    pub fn insert(&mut self, text: &str) -> bool {
        if text.len() > N - self.len
            || !self.as_str().is_char_boundary(self.cursor)
        {
            return false;
        }
        let end = self.cursor + text.len();
        self.bytes.copy_within(self.cursor..self.len, end);
        self.bytes[self.cursor..end].copy_from_slice(text.as_bytes());
        self.len += text.len();
        self.cursor = end;
        true
    }

    pub fn backspace(&mut self) -> bool {
        if self.cursor == 0 {
            return false;
        }
        let mut start = self.cursor - 1;
        while start > 0 && !self.as_str().is_char_boundary(start) {
            start -= 1;
        }
        let removed = self.cursor - start;
        self.bytes.copy_within(self.cursor..self.len, start);
        self.len -= removed;
        self.cursor = start;
        true
    }

    pub fn delete(&mut self) -> bool {
        if self.cursor == self.len {
            return false;
        }
        let mut end = self.cursor + 1;
        while end < self.len && !self.as_str().is_char_boundary(end) {
            end += 1;
        }
        self.bytes.copy_within(end..self.len, self.cursor);
        self.len -= end - self.cursor;
        true
    }

    pub fn move_left(&mut self) -> bool {
        if self.cursor == 0 {
            return false;
        }
        self.cursor -= 1;
        while !self.as_str().is_char_boundary(self.cursor) {
            self.cursor -= 1;
        }
        true
    }

    pub fn move_right(&mut self) -> bool {
        if self.cursor == self.len {
            return false;
        }
        self.cursor += 1;
        while self.cursor < self.len && !self.as_str().is_char_boundary(self.cursor) {
            self.cursor += 1;
        }
        true
    }

    pub fn home(&mut self) {
        self.cursor = 0;
    }

    pub fn end(&mut self) {
        self.cursor = self.len;
    }
}

impl<const N: usize> Default for TextBuffer<N> {
    fn default() -> Self {
        Self::with_capacity()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn edits_utf8_at_character_boundaries() {
        let mut text = TextBuffer::new();
        assert!(text.insert("a€b"));
        assert!(text.backspace());
        assert_eq!(text.as_str(), "a€");
        assert!(text.move_left());
        assert!(text.insert("λ"));
        assert_eq!(text.as_str(), "aλ€");
        assert!(text.delete());
        assert_eq!(text.as_str(), "aλ");
    }

    #[test]
    fn capacity_failure_leaves_text_unchanged() {
        let mut text = TextBuffer::new();
        for _ in 0..TextBuffer::CAPACITY {
            assert!(text.insert("x"));
        }
        assert!(!text.insert("y"));
        assert!(text.as_bytes().iter().all(|&byte| byte == b'x'));
        assert_eq!(text.len(), TextBuffer::CAPACITY);
    }

    #[test]
    fn cursor_navigation_handles_multibyte_characters() {
        let mut text = TextBuffer::new();
        assert!(text.insert("a€b"));
        text.home();
        assert!(text.move_right());
        assert_eq!(text.cursor(), 1);
        assert!(text.move_right());
        assert_eq!(text.cursor(), 4);
        assert!(text.move_right());
        assert_eq!(text.cursor(), 5);
        assert!(!text.move_right());
    }
}
