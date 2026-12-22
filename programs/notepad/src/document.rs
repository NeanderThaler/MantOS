use mantos_gui::TextBuffer;

pub const DOCUMENT_CAPACITY: usize = 65_536;
pub const PATH_CAPACITY: usize = 512;

pub type Document = TextBuffer<DOCUMENT_CAPACITY>;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum LoadError {
    InvalidUtf8,
    TooLarge,
    Read,
}

/// Loads at most `DOCUMENT_CAPACITY` bytes and validates UTF-8 before replacing
/// the current document. The supplied buffer is caller-owned scratch space.
pub fn load_into(
    path: &str,
    document: &mut Document,
    scratch: &mut [u8],
    mut read: impl FnMut(&str, u64, &mut [u8]) -> Option<usize>,
) -> Result<(), LoadError> {
    if scratch.len() < DOCUMENT_CAPACITY {
        return Err(LoadError::TooLarge);
    }
    let length = read(path, 0, &mut scratch[..DOCUMENT_CAPACITY]).ok_or(LoadError::Read)?;
    if length > DOCUMENT_CAPACITY {
        return Err(LoadError::TooLarge);
    }
    if length == DOCUMENT_CAPACITY {
        let mut extra = [0u8; 1];
        let extra_length = read(path, DOCUMENT_CAPACITY as u64, &mut extra)
            .ok_or(LoadError::Read)?;
        if extra_length != 0 {
            return Err(LoadError::TooLarge);
        }
    }
    if core::str::from_utf8(&scratch[..length]).is_err() {
        return Err(LoadError::InvalidUtf8);
    }
    document.clear();
    document.end();
    if !document.insert(core::str::from_utf8(&scratch[..length]).map_err(|_| LoadError::InvalidUtf8)?) {
        return Err(LoadError::TooLarge);
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn load_validates_utf8_and_replaces_atomically() {
        let mut document = Document::with_capacity();
        assert!(document.insert("old"));
        let mut scratch = [0u8; DOCUMENT_CAPACITY];
        let bytes = [b'a', 0xff];
        let result = load_into("/bad.txt", &mut document, &mut scratch, |_, _, output| {
            output[..bytes.len()].copy_from_slice(&bytes);
            Some(bytes.len())
        });
        assert_eq!(result, Err(LoadError::InvalidUtf8));
        assert_eq!(document.as_str(), "old");
    }

    #[test]
    fn load_accepts_utf8_and_empty_files() {
        let mut document = Document::with_capacity();
        let mut scratch = [0u8; DOCUMENT_CAPACITY];
        let result = load_into("/utf8.txt", &mut document, &mut scratch, |_, _, output| {
            let bytes = "a€b".as_bytes();
            output[..bytes.len()].copy_from_slice(bytes);
            Some(bytes.len())
        });
        assert_eq!(result, Ok(()));
        assert_eq!(document.as_str(), "a€b");
        let result = load_into("/empty.txt", &mut document, &mut scratch, |_, _, _| Some(0));
        assert_eq!(result, Ok(()));
        assert!(document.is_empty());
    }

    #[test]
    fn load_distinguishes_exact_capacity_from_larger_files() {
        let mut document = Document::with_capacity();
        assert!(document.insert("old"));
        let mut scratch = [0u8; DOCUMENT_CAPACITY];
        let result = load_into("/exact.txt", &mut document, &mut scratch, |_, offset, output| {
            if offset == 0 {
                output.fill(b'a');
                Some(DOCUMENT_CAPACITY)
            } else {
                Some(0)
            }
        });
        assert_eq!(result, Ok(()));
        assert_eq!(document.len(), DOCUMENT_CAPACITY);

        let result = load_into("/large.txt", &mut document, &mut scratch, |_, offset, output| {
            if offset == 0 {
                output.fill(b'a');
                Some(DOCUMENT_CAPACITY)
            } else {
                output[0] = b'b';
                Some(1)
            }
        });
        assert_eq!(result, Err(LoadError::TooLarge));
        assert_eq!(document.len(), DOCUMENT_CAPACITY);
    }
}
