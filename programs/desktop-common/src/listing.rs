//! Fixed-capacity, sorted directory entries for graphical file browsers.

pub const MAX_ENTRY_NAME: usize = 256;
pub const MAX_ENTRIES: usize = 128;

#[derive(Clone, Copy)]
pub struct Entry {
    bytes: [u8; MAX_ENTRY_NAME],
    len: usize,
    pub folder: bool,
    pub size: u64,
}

impl Entry {
    pub const EMPTY: Self = Self {
        bytes: [0; MAX_ENTRY_NAME],
        len: 0,
        folder: false,
        size: 0,
    };

    /// Copies one UTF-8 name. Invalid or overlong names are rejected without
    /// changing the previous entry.
    pub fn set(&mut self, name: &str, folder: bool, size: u64) -> bool {
        if name.is_empty()
            || name.len() > MAX_ENTRY_NAME
            || name.contains('/')
            || name.contains('\0')
            || matches!(name, "." | "..")
        {
            return false;
        }
        let mut replacement = Self {
            folder,
            size,
            ..Self::EMPTY
        };
        replacement.bytes[..name.len()].copy_from_slice(name.as_bytes());
        replacement.len = name.len();
        *self = replacement;
        true
    }

    pub fn name(&self) -> &str {
        core::str::from_utf8(&self.bytes[..self.len]).unwrap_or("")
    }

    fn before(&self, other: &Self) -> bool {
        self.folder != other.folder && self.folder
            || self.folder == other.folder && self.name() < other.name()
    }
}

/// A bounded list. If the folder has more entries than fit, `truncated` is set
/// and the caller can tell the user instead of silently showing a full list.
pub struct Entries {
    items: [Entry; MAX_ENTRIES],
    len: usize,
    pub truncated: bool,
}

impl Entries {
    pub const fn new() -> Self {
        Self {
            items: [Entry::EMPTY; MAX_ENTRIES],
            len: 0,
            truncated: false,
        }
    }

    pub fn clear(&mut self) {
        self.len = 0;
        self.truncated = false;
    }

    pub fn push(&mut self, name: &str, folder: bool, size: u64) -> bool {
        if self.len == MAX_ENTRIES {
            self.truncated = true;
            return false;
        }
        if !self.items[self.len].set(name, folder, size) {
            return false;
        }
        self.len += 1;
        true
    }

    /// Sorts folders first and both groups lexically, without allocation.
    pub fn sort(&mut self) {
        for index in 1..self.len {
            let mut at = index;
            while at > 0 && self.items[at].before(&self.items[at - 1]) {
                self.items.swap(at, at - 1);
                at -= 1;
            }
        }
    }

    pub fn len(&self) -> usize {
        self.len
    }

    pub fn is_empty(&self) -> bool {
        self.len == 0
    }

    pub fn get(&self, index: usize) -> Option<&Entry> {
        self.items.get(index).filter(|_| index < self.len)
    }

    pub fn iter(&self) -> impl Iterator<Item = &Entry> {
        self.items[..self.len].iter()
    }
}

impl Default for Entries {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(test)]
mod tests {
    extern crate std;

    use std::vec::Vec;

    use super::*;

    #[test]
    fn entries_are_sorted_folder_first() {
        let mut entries = Entries::new();
        for (name, folder) in [
            ("z.txt", false),
            ("tmp", true),
            ("b", false),
            ("bin", true),
            ("a.txt", false),
        ] {
            assert!(entries.push(name, folder, 0));
        }
        entries.sort();
        let names: Vec<_> = entries
            .iter()
            .map(|entry| (entry.name(), entry.folder))
            .collect();
        assert_eq!(
            names,
            [
                ("bin", true),
                ("tmp", true),
                ("a.txt", false),
                ("b", false),
                ("z.txt", false)
            ]
        );
    }

    #[test]
    fn invalid_names_and_overflow_are_visible() {
        let mut entries = Entries::new();
        assert!(!entries.push("", false, 0));
        assert!(!entries.push("bad\0name", false, 0));
        let long_bytes = [b'x'; MAX_ENTRY_NAME + 1];
        let long_name = core::str::from_utf8(&long_bytes).unwrap();
        assert!(!entries.push(long_name, false, 0));
        for index in 0..MAX_ENTRIES {
            assert!(entries.push("file", false, index as u64));
        }
        assert!(!entries.push("one-too-many", false, 0));
        assert!(entries.truncated);
        assert_eq!(entries.len(), MAX_ENTRIES);
    }
}
