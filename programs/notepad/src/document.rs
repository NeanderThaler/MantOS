use alloc::string::String;
use alloc::vec::Vec;

pub use mantos_desktop_common::PATH_CAPACITY;
const READ_CHUNK: usize = 2048;

pub struct Document {
    text: String,
    cursor: usize,
}

impl Document {
    pub fn new() -> Self {
        Self { text: String::new(), cursor: 0 }
    }

    pub fn as_str(&self) -> &str {
        &self.text
    }

    pub fn as_bytes(&self) -> &[u8] {
        self.text.as_bytes()
    }

    pub fn len(&self) -> usize {
        self.text.len()
    }

    #[cfg(test)]
    pub fn is_empty(&self) -> bool {
        self.text.is_empty()
    }

    pub fn cursor(&self) -> usize {
        self.cursor
    }

    pub fn set_cursor(&mut self, cursor: usize) -> bool {
        if cursor > self.len() || !self.text.is_char_boundary(cursor) {
            return false;
        }
        self.cursor = cursor;
        true
    }

    pub fn clear(&mut self) {
        self.text.clear();
        self.cursor = 0;
    }

    pub fn end(&mut self) {
        self.cursor = self.len();
    }

    pub fn insert(&mut self, text: &str) -> bool {
        if !self.text.is_char_boundary(self.cursor) {
            return false;
        }
        self.text.insert_str(self.cursor, text);
        self.cursor += text.len();
        true
    }

    pub fn backspace(&mut self) -> bool {
        if self.cursor == 0 {
            return false;
        }
        let start = self.text[..self.cursor]
            .char_indices()
            .last()
            .map_or(0, |(index, _)| index);
        self.text.replace_range(start..self.cursor, "");
        self.cursor = start;
        true
    }

    pub fn delete(&mut self) -> bool {
        if self.cursor == self.len() {
            return false;
        }
        let end = self.cursor + self.text[self.cursor..].chars().next().unwrap().len_utf8();
        self.text.replace_range(self.cursor..end, "");
        true
    }

    pub fn move_left(&mut self) -> bool {
        if self.cursor == 0 {
            return false;
        }
        let start = self.text[..self.cursor]
            .char_indices()
            .last()
            .map_or(0, |(index, _)| index);
        self.cursor = start;
        true
    }

    pub fn move_right(&mut self) -> bool {
        if self.cursor == self.len() {
            return false;
        }
        self.cursor += self.text[self.cursor..].chars().next().unwrap().len_utf8();
        true
    }

    fn replace(&mut self, text: &str) {
        self.text.clear();
        self.text.push_str(text);
        self.cursor = self.len();
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum LoadError {
    InvalidUtf8,
    Read,
}

pub fn load_into(
    path: &str,
    document: &mut Document,
    mut read: impl FnMut(&str, u64, &mut [u8]) -> Option<usize>,
) -> Result<(), LoadError> {
    let mut bytes = Vec::new();
    let mut offset = 0u64;
    loop {
        let mut chunk = [0u8; READ_CHUNK];
        let length = read(path, offset, &mut chunk).ok_or(LoadError::Read)?;
        if length == 0 {
            break;
        }
        if length > chunk.len() {
            return Err(LoadError::Read);
        }
        bytes.extend_from_slice(&chunk[..length]);
        offset += length as u64;
        if length < chunk.len() {
            break;
        }
    }
    let text = core::str::from_utf8(&bytes).map_err(|_| LoadError::InvalidUtf8)?;
    document.replace(text);
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use alloc::vec;

    fn load(bytes: &[u8], document: &mut Document) -> Result<(), LoadError> {
        load_into("/test.txt", document, |_, offset, output| {
            let start = offset as usize;
            if start >= bytes.len() {
                return Some(0);
            }
            let count = (bytes.len() - start).min(output.len());
            output[..count].copy_from_slice(&bytes[start..start + count]);
            Some(count)
        })
    }

    #[test]
    fn load_validates_utf8_and_replaces_atomically() {
        let mut document = Document::new();
        assert!(document.insert("old"));
        assert_eq!(load(&[b'a', 0xff], &mut document), Err(LoadError::InvalidUtf8));
        assert_eq!(document.as_str(), "old");
    }

    #[test]
    fn load_accepts_utf8_empty_and_large_files() {
        let mut document = Document::new();
        assert_eq!(load("a€b".as_bytes(), &mut document), Ok(()));
        assert_eq!(document.as_str(), "a€b");
        assert_eq!(load(&[], &mut document), Ok(()));
        assert!(document.is_empty());
        let bytes = vec![b'a'; 70_000];
        assert_eq!(load(&bytes, &mut document), Ok(()));
        assert_eq!(document.len(), bytes.len());
    }

    #[test]
    fn edits_keep_utf8_boundaries() {
        let mut document = Document::new();
        assert!(document.insert("a€b"));
        assert!(document.backspace());
        assert_eq!(document.as_str(), "a€");
        assert!(document.move_left());
        assert!(document.insert("λ"));
        assert_eq!(document.as_str(), "aλ€");
        assert!(document.move_right());
        assert!(document.move_left());
        assert!(document.delete());
        assert_eq!(document.as_str(), "aλ");
    }
}
