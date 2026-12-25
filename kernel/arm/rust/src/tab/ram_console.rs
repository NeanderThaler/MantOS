//! A log which survives a reset, in the buffer of Android's `ram_console`. The
//! next Android boot shows it as `/proc/last_kmsg`.
//!
//! Three words lead the buffer: a signature, `start` and `size`. Android shows
//! the data from `start` to `size`, then from 0 to `start`. It protects the
//! header and each 128 bytes of data with a Reed-Solomon code, and would
//! "correct" changes by others back. So the parity of everything used here is
//! overwritten with junk: the decoder finds such a block beyond repair and
//! leaves it alone. `last_kmsg` then ends with a count of unrecoverable blocks,
//! which is expected.
//!
//! The kernel's old decoder sometimes takes junk for a few errors. For the
//! header, no `start` and `size` which can occur here is changed with the byte
//! chosen. A data block has about a 1 in 40000 chance of some changed bytes.

use core::fmt;
use core::ptr::write_volatile;

use super::cpu;

pub const PHYSICAL_BASE: usize = 0x4000_0000;
/// Bytes which the caller has to map at the base.
pub const SIZE: usize = 0x20_0000;
/// Bytes of the log which are kept; the oldest are overwritten.
pub const LIMIT: usize = 256 * 1024;

const SIGNATURE: u32 = 0x4347_4244;
const START_OFFSET: usize = 4;
const SIZE_OFFSET: usize = 8;
const DATA_OFFSET: usize = 12;
/// Android's capacity for data, which fixes where the parity begins.
const CAPACITY: usize = 1_864_100;
const BLOCK: usize = 128;
const PARITY: usize = 16;
const BLOCK_PARITY_OFFSET: usize = DATA_OFFSET + CAPACITY;
const HEADER_PARITY_OFFSET: usize = SIZE - PARITY;
/// With this byte no header up to [`LIMIT`] looks correctable.
const HEADER_JUNK: u8 = 0x3c;
const BLOCK_JUNK: u8 = 0x5a;

/// The log at `base` from its beginning, while it has not wrapped. Later text is
/// appended behind what this returns.
///
/// # Safety
/// As for [`RamConsole::new`], with a log opened there, which must not reach
/// [`LIMIT`] while the text is used.
pub unsafe fn text<'a>(base: *const u8) -> &'a [u8] {
    // SAFETY: Promised by the caller.
    unsafe {
        let size = core::ptr::read_volatile(base.add(SIZE_OFFSET).cast::<u32>()) as usize;
        core::slice::from_raw_parts(base.add(DATA_OFFSET), size.min(LIMIT))
    }
}

/// Where the entry code keeps the end of the log of the run before, in reserved
/// RAM behind the kernel.
pub const SAVED_LOG: usize = 0x2040_0000;
const SAVED_LIMIT: usize = 64 * 1024;
const SAVED_SIGNATURE: u32 = 0x5645_5250;

/// The log which the entry code kept: a signature, the length and the text.
///
/// # Safety
/// `base` is 4-byte aligned, with [`SAVED_LIMIT`] bytes behind two words which
/// nothing changes while the text is used.
pub unsafe fn saved<'a>(base: *const u8) -> Option<&'a [u8]> {
    // SAFETY: Promised by the caller.
    unsafe {
        let signature = core::ptr::read_volatile(base.cast::<u32>());
        let length = core::ptr::read_volatile(base.add(4).cast::<u32>()) as usize;
        (signature == SAVED_SIGNATURE && length <= SAVED_LIMIT)
            .then(|| core::slice::from_raw_parts(base.add(8), length))
    }
}

pub struct RamConsole {
    base: *mut u8,
    /// Index in the data of the next byte.
    next: usize,
    size: usize,
}

// SAFETY: `new` requires that nothing else uses the memory.
unsafe impl Send for RamConsole {}

impl RamConsole {
    /// Takes the buffer over and starts an empty log. Whatever it held is lost.
    ///
    /// # Safety
    /// [`SIZE`] bytes at `base`, where [`PHYSICAL_BASE`] is mapped, must be
    /// 4-byte aligned, writable and used only through this value.
    pub unsafe fn new(base: *mut u8) -> Self {
        debug_assert!(base as usize % 4 == 0);
        let mut console = Self {
            base,
            next: 0,
            size: 0,
        };
        // Empty before anything else, so that a reset in between shows nothing.
        console.write_header();
        console.write_word(0, SIGNATURE);
        console.spoil_parity();
        console
    }

    /// Like [`RamConsole::new`], but keeps the log that the entry code started,
    /// which has `start` equal to `size`. Its first line tells a second start of
    /// MantOS apart from the first.
    ///
    /// # Safety
    /// As for [`RamConsole::new`].
    pub unsafe fn resume(base: *mut u8) -> Self {
        // SAFETY: Promised by the caller.
        let (signature, size) = unsafe {
            (
                core::ptr::read_volatile(base.cast::<u32>()),
                core::ptr::read_volatile(base.add(SIZE_OFFSET).cast::<u32>()) as usize,
            )
        };
        let mut console = Self {
            base,
            next: 0,
            size: 0,
        };
        if signature == SIGNATURE && size < LIMIT {
            console.next = size;
            console.size = size;
        }
        console.write_header();
        console.write_word(0, SIGNATURE);
        console.spoil_parity();
        console
    }

    /// The same buffer at another address, for when memory protection changes.
    ///
    /// # Safety
    /// As for [`RamConsole::new`].
    pub unsafe fn rebase(&mut self, base: *mut u8) {
        self.base = base;
    }

    fn spoil_parity(&mut self) {
        self.fill(HEADER_PARITY_OFFSET, HEADER_JUNK, PARITY);
        self.fill(
            BLOCK_PARITY_OFFSET,
            BLOCK_JUNK,
            LIMIT.div_ceil(BLOCK) * PARITY,
        );
        cpu::dsb();
    }

    /// The bytes are in RAM when this returns, and the header covers them only
    /// after that.
    pub fn append(&mut self, bytes: &[u8]) {
        let bytes = &bytes[bytes.len().saturating_sub(LIMIT)..];
        let first = bytes.len().min(LIMIT - self.next);
        self.copy(self.next, &bytes[..first]);
        self.copy(0, &bytes[first..]);
        cpu::dsb();
        self.next = (self.next + bytes.len()) % LIMIT;
        self.size = (self.size + bytes.len()).min(LIMIT);
        self.write_header();
        cpu::dsb();
    }

    /// Android drops the whole log if `start` exceeds `size`, so `size`, which
    /// never shrinks after `new`, is written first when it grows.
    fn write_header(&mut self) {
        // While not wrapped, `start` equals `size`.
        let start = if self.size < LIMIT {
            self.size
        } else {
            self.next
        };
        if self.size == 0 {
            self.write_word(START_OFFSET, 0);
            self.write_word(SIZE_OFFSET, 0);
        } else {
            self.write_word(SIZE_OFFSET, self.size as u32);
            self.write_word(START_OFFSET, start as u32);
        }
    }

    fn write_word(&mut self, offset: usize, value: u32) {
        // SAFETY: Only header offsets are passed, inside the aligned buffer.
        unsafe { write_volatile(self.base.add(offset).cast::<u32>(), value) };
        cpu::clean_data_cache(self.base as usize + offset, 4);
    }

    fn fill(&mut self, offset: usize, value: u8, length: usize) {
        for index in offset..offset + length {
            // SAFETY: The parity areas lie inside the buffer.
            unsafe { write_volatile(self.base.add(index), value) };
        }
        cpu::clean_data_cache(self.base as usize + offset, length);
    }

    fn copy(&mut self, index: usize, bytes: &[u8]) {
        let offset = DATA_OFFSET + index;
        for (position, &byte) in bytes.iter().enumerate() {
            // SAFETY: `append` splits at `LIMIT`.
            unsafe { write_volatile(self.base.add(offset + position), byte) };
        }
        cpu::clean_data_cache(self.base as usize + offset, bytes.len());
    }
}

impl fmt::Write for RamConsole {
    fn write_str(&mut self, text: &str) -> fmt::Result {
        self.append(text.as_bytes());
        Ok(())
    }
}

/// Reads the text of a live log from its start on, for a copy elsewhere.
pub struct Reader {
    /// Index in the data of the next byte to read.
    next: usize,
}

impl Reader {
    pub const fn new() -> Self {
        Self { next: 0 }
    }

    /// Copies the text that was appended since the last call, as much as fits,
    /// and returns its length.
    ///
    /// # Safety
    /// As for [`RamConsole::new`], but the buffer is only read.
    pub unsafe fn read(&mut self, base: *const u8, output: &mut [u8]) -> usize {
        // SAFETY: Header words inside the aligned buffer.
        let word = |offset| unsafe {
            core::ptr::read_volatile(base.add(offset).cast::<u32>()) as usize
        };
        let (start, size) = (word(START_OFFSET), word(SIZE_OFFSET));
        if size > LIMIT || start > LIMIT {
            return 0;
        }
        // While not wrapped, the text ends at `size`, else before `start`.
        let available = if size < LIMIT {
            size.saturating_sub(self.next)
        } else {
            (start + LIMIT - self.next) % LIMIT
        };
        let length = available.min(LIMIT - self.next).min(output.len());
        for (position, byte) in output[..length].iter_mut().enumerate() {
            // SAFETY: Below `LIMIT`, inside the data.
            *byte = unsafe { core::ptr::read_volatile(base.add(DATA_OFFSET + self.next + position)) };
        }
        self.next = (self.next + length) % LIMIT;
        length
    }
}

#[cfg(test)]
mod tests {
    extern crate std;

    use core::fmt::Write;
    use std::vec::Vec;

    use super::*;

    const OLD: u8 = 0xee;

    /// The buffer as Android may have left it.
    fn memory() -> Vec<u32> {
        std::vec![u32::from_ne_bytes([OLD; 4]); SIZE / 4]
    }

    fn open(memory: &mut [u32]) -> RamConsole {
        unsafe { RamConsole::new(memory.as_mut_ptr().cast()) }
    }

    fn bytes(memory: &[u32]) -> Vec<u8> {
        memory.iter().flat_map(|word| word.to_le_bytes()).collect()
    }

    fn header(memory: &[u32]) -> [u32; 3] {
        [memory[0], memory[1], memory[2]].map(u32::from_le)
    }

    /// What Android shows.
    fn shown(memory: &[u32]) -> Vec<u8> {
        let [_, start, size] = header(memory).map(|word| word as usize);
        assert!(start <= size && size <= LIMIT);
        let data = &bytes(memory)[DATA_OFFSET..];
        [&data[start..size], &data[..start]].concat()
    }

    /// Bytes of which no 251 in a row repeat.
    fn text(length: usize, from: usize) -> Vec<u8> {
        (from..from + length).map(|i| (i % 251) as u8).collect()
    }

    #[test]
    fn takes_the_buffer_over_and_spoils_only_the_parity_it_needs() {
        let mut words = memory();
        open(&mut words);
        assert_eq!(header(&words), [SIGNATURE, 0, 0]);
        let memory = bytes(&words);
        // The offsets which Android computes for 2 MiB.
        let (blocks, end) = (1_864_112, 1_864_112 + 2048 * 16);
        assert!(memory[DATA_OFFSET..blocks].iter().all(|&b| b == OLD));
        assert!(memory[blocks..end].iter().all(|&b| b == BLOCK_JUNK));
        assert!(memory[end..SIZE - 16].iter().all(|&b| b == OLD));
        assert!(memory[SIZE - 16..].iter().all(|&b| b == HEADER_JUNK));
    }

    #[test]
    fn keeps_start_at_size_until_full_and_then_the_newest_text() {
        let mut words = memory();
        let mut console = open(&mut words);
        write!(console, "boot {}", 1).unwrap();
        assert_eq!(header(&words)[1..], [6, 6]);
        assert_eq!(shown(&words), b"boot 1");

        console.append(&text(LIMIT - 10, 0));
        assert_eq!(header(&words)[1..], [LIMIT as u32 - 4; 2]);
        console.append(&text(10, LIMIT - 10));
        assert_eq!(header(&words)[1..], [6, LIMIT as u32]);
        assert_eq!(shown(&words), text(LIMIT, 0));
        // Nothing behind the limit is written.
        assert_eq!(bytes(&words)[DATA_OFFSET + LIMIT], OLD);
    }

    #[test]
    fn resuming_appends_to_the_log_of_the_entry_code() {
        let mut words = memory();
        words[..5].copy_from_slice(&[SIGNATURE.to_le(), 8u32.to_le(), 8u32.to_le(),
            u32::from_le_bytes(*b"\nMAN").to_le(), u32::from_le_bytes(*b"TOS ").to_le()]);
        let mut console = unsafe { RamConsole::resume(words.as_mut_ptr().cast()) };
        console.append(b"kernel");
        assert_eq!(shown(&words), b"\nMANTOS kernel");
    }

    #[test]
    fn a_reader_follows_the_log_across_the_limit() {
        let mut words = memory();
        let mut console = open(&mut words);
        let mut reader = Reader::new();
        let base = words.as_ptr().cast();
        let mut output = std::vec![0; LIMIT];
        let mut read = |reader: &mut Reader, most: usize| {
            let length = unsafe { reader.read(base, &mut output[..most]) };
            output[..length].to_vec()
        };
        assert_eq!(read(&mut reader, 8), b"");
        console.append(&text(LIMIT - 3, 0));
        assert_eq!(read(&mut reader, LIMIT - 5), text(LIMIT - 5, 0));
        console.append(&text(8, LIMIT - 3));
        // The end of the data first, then what wrapped to the start.
        assert_eq!(read(&mut reader, 100), text(5, LIMIT - 5));
        assert_eq!(read(&mut reader, 100), text(5, LIMIT));
        assert_eq!(read(&mut reader, 100), b"");
    }

    #[test]
    fn keeps_the_end_of_text_longer_than_the_limit() {
        let mut words = memory();
        let mut console = open(&mut words);
        console.append(b"abc");
        console.append(&text(LIMIT + 100, 0));
        assert_eq!(shown(&words), text(LIMIT, 100));
        assert_eq!(bytes(&words)[DATA_OFFSET + LIMIT], OLD);
    }

    #[test]
    fn finds_the_log_which_the_entry_code_kept() {
        #[repr(C)]
        struct Kept(u32, u32, [u8; 4]);
        let mut kept = Kept(SAVED_SIGNATURE, 4, *b"gone");
        let base = core::ptr::addr_of!(kept).cast::<u8>();
        // SAFETY: The lengths used lie inside the value.
        assert_eq!(unsafe { saved(base) }, Some(&b"gone"[..]));
        kept.1 = SAVED_LIMIT as u32 + 1;
        // SAFETY: As above; a length which is refused is not used.
        assert_eq!(unsafe { saved(core::ptr::addr_of!(kept).cast()) }, None);
        kept = Kept(0, 4, *b"none");
        // SAFETY: As above.
        assert_eq!(unsafe { saved(core::ptr::addr_of!(kept).cast()) }, None);
    }
}
