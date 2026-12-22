//! A table that grows in chunks. Its entries never move, so that references and
//! numbers stay valid while it grows.

use core::ops::{Index, IndexMut};

/// Up to `CHUNKS` chunks of `CHUNK` entries. All zero at the start, so that a
/// static needs no space in the kernel image.
pub struct Table<T: 'static, const CHUNK: usize, const CHUNKS: usize> {
    chunks: [Option<&'static mut [T; CHUNK]>; CHUNKS],
    count: usize,
}

impl<T, const CHUNK: usize, const CHUNKS: usize> Table<T, CHUNK, CHUNKS> {
    /// Entries that the table can have at most.
    pub const CAPACITY: usize = CHUNK * CHUNKS;

    pub const fn new() -> Self {
        Self {
            chunks: [const { None }; CHUNKS],
            count: 0,
        }
    }

    /// Entries so far.
    pub fn len(&self) -> usize {
        self.count * CHUNK
    }

    pub fn is_empty(&self) -> bool {
        self.count == 0
    }

    /// Adds entries at the end. Returns the memory if the table is full.
    pub fn grow(&mut self, entries: &'static mut [T; CHUNK]) -> Result<(), &'static mut [T; CHUNK]> {
        match self.chunks.get_mut(self.count) {
            Some(place) => {
                *place = Some(entries);
                self.count += 1;
                Ok(())
            }
            None => Err(entries),
        }
    }

    pub fn get(&self, index: usize) -> Option<&T> {
        self.chunks.get(index / CHUNK)?.as_ref()?.get(index % CHUNK)
    }

    pub fn iter(&self) -> impl Iterator<Item = &T> {
        self.chunks[..self.count].iter().flatten().flat_map(|chunk| chunk.iter())
    }
}

impl<T, const CHUNK: usize, const CHUNKS: usize> Index<usize> for Table<T, CHUNK, CHUNKS> {
    type Output = T;

    fn index(&self, index: usize) -> &T {
        match &self.chunks[index / CHUNK] {
            Some(chunk) => &chunk[index % CHUNK],
            None => panic!("no entry {index}"),
        }
    }
}

impl<T, const CHUNK: usize, const CHUNKS: usize> IndexMut<usize> for Table<T, CHUNK, CHUNKS> {
    fn index_mut(&mut self, index: usize) -> &mut T {
        match &mut self.chunks[index / CHUNK] {
            Some(chunk) => &mut chunk[index % CHUNK],
            None => panic!("no entry {index}"),
        }
    }
}

impl<T, const CHUNK: usize, const CHUNKS: usize> Default for Table<T, CHUNK, CHUNKS> {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(test)]
mod tests {
    extern crate std;

    use super::*;
    use std::boxed::Box;
    use std::vec::Vec;

    #[test]
    fn entries_stay_where_they_are_while_the_table_grows() {
        let mut table = Table::<u32, 4, 2>::new();
        assert!(table.is_empty() && table.get(0).is_none());
        assert!(table.grow(Box::leak(Box::new([0; 4]))).is_ok());
        table[3] = 7;
        let place: *const u32 = &table[3];
        assert!(table.grow(Box::leak(Box::new([1; 4]))).is_ok());
        table[4] = 8;
        assert_eq!(place, &raw const table[3]);
        assert_eq!(table.iter().copied().collect::<Vec<_>>(), [0, 0, 0, 7, 8, 1, 1, 1]);
        assert_eq!((table.len(), table.get(8)), (8, None));

        let refused = table.grow(Box::leak(Box::new([2; 4])));
        assert_eq!(refused, Err(&mut [2; 4]));
        assert_eq!(table.len(), Table::<u32, 4, 2>::CAPACITY);
    }

    #[test]
    fn a_new_table_is_all_zero() {
        static TABLE: Table<u64, 8, 16> = Table::new();
        let bytes = unsafe {
            core::slice::from_raw_parts((&raw const TABLE).cast::<u8>(), size_of_val(&TABLE))
        };
        assert!(bytes.iter().all(|byte| *byte == 0));
    }
}