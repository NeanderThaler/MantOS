//! `kernel reload`: starts another kernel image without a reset. Nothing is
//! written to the disk, so after a reset the installed kernel starts again.

#[cfg(all(not(test), target_os = "none"))]
use mantos_core::files::FileSystem;
use mantos_core::kernel_state as state;
use mantos_core::sha256::Sha256;

/// The image is loaded here, and it and its BSS stay below the boot stack.
const LOAD_ADDRESS: u64 = 0x10_0000;
const LIMIT: u64 = 0x2e_0000 - LOAD_ADDRESS;
/// The end of a whole kernel image.
const END_MARK: &[u8; 8] = b"MNTOSEND";
/// The jump and the linker-provided end offset at the start of an image.
const IMAGE_HEADER: usize = 16;
const END_OFFSET: usize = 8;
/// `_start` jumps over the end offset. Older images have no such header.
const HEADER_JUMP: &[u8; 5] = b"\xe9\x0b\0\0\0";
const PAGE: usize = 4096;
/// The pages of the largest image, listed in one further page.
const PAGES: usize = LIMIT as usize / PAGE;
const _: () = assert!(PAGES * 8 <= PAGE);

pub const UNREADABLE: i64 = -1;
pub const WRONG_DIGEST: i64 = -2;
pub const NOT_A_KERNEL: i64 = -3;

/// Looks at an image piece by piece: its size, its end and its SHA-256.
pub struct Check {
    hash: Sha256,
    length: u64,
    end: [u8; 8],
    header: [u8; IMAGE_HEADER],
    header_bytes: usize,
}

impl Check {
    pub(crate) fn valid_length(length: u64) -> bool {
        (24..=LIMIT).contains(&length)
    }

    pub fn new() -> Self {
        Self {
            hash: Sha256::new(),
            length: 0,
            end: [0; 8],
            header: [0; IMAGE_HEADER],
            header_bytes: 0,
        }
    }

    pub fn update(&mut self, piece: &[u8]) {
        let count = (IMAGE_HEADER - self.header_bytes).min(piece.len());
        self.header[self.header_bytes..self.header_bytes + count]
            .copy_from_slice(&piece[..count]);
        self.header_bytes += count;
        self.hash.update(piece);
        self.length += piece.len() as u64;
        for &byte in &piece[piece.len().saturating_sub(8)..] {
            self.end.rotate_left(1);
            self.end[7] = byte;
        }
    }

    /// Why the image must not be started, if so.
    pub fn finish(self, digest: Option<&[u8; 32]>) -> Result<(), i64> {
        if digest.is_some_and(|digest| self.hash.finish() != *digest) {
            return Err(WRONG_DIGEST);
        }

        if self.length > LIMIT || &self.end != END_MARK {
            return Err(NOT_A_KERNEL);
        }
        // An older image without the header must still start. A shortened one
        // finds no end mark, as the trampoline clears the old kernel's memory.
        if self.header_bytes == IMAGE_HEADER && self.header.starts_with(HEADER_JUMP) {
            let end_offset = u64::from_le_bytes(
                self.header[END_OFFSET..IMAGE_HEADER].try_into().unwrap(),
            );
            if end_offset.checked_add(8) != Some(self.length) {
                return Err(NOT_A_KERNEL);
            }
        }
        Ok(())
    }

    /// Persistent USB updates accept only the current PC image format.
    pub fn finish_current(self, digest: &[u8; 32]) -> Result<(), i64> {
        if !self.header.starts_with(HEADER_JUMP) {
            return Err(NOT_A_KERNEL);
        }
        self.finish(Some(digest))
    }
}

/// Whether an update is staged or tried. The new kernel would take that for a
/// failed update.
fn update_pending() -> bool {
    crate::fs::file_system()
        .and_then(|mut files| {
            let disk = files.disk()?;
            // Nothing on a disk in memory outlives a restart, so nothing waits there.
            if matches!(disk.device(), crate::fs::PcDisk::Ram(_)) {
                return None;
            }
            state::read_state(disk)
        })
        .is_some_and(|current| current.trial != state::STATE_STABLE)
}

/// The pages with the image, and the page which lists their addresses in the
/// direct map for the trampoline.
#[cfg(all(not(test), target_os = "none"))]
struct Stage {
    list: u64,
    pages: usize,
}

#[cfg(all(not(test), target_os = "none"))]
impl Stage {
    fn entry(&self, index: usize) -> *mut u64 {
        use crate::process::physical::DIRECT_MAP;
        // SAFETY: The index is below `PAGES`, which fit into the list page.
        unsafe { ((DIRECT_MAP + self.list) as *mut u64).add(index) }
    }

    fn free(self) {
        use crate::process::physical::{free_page, DIRECT_MAP};
        for index in 0..self.pages {
            // SAFETY: `load` has written these entries.
            free_page(unsafe { self.entry(index).read() } - DIRECT_MAP);
        }
        free_page(self.list);
    }

    fn load(&mut self, path: &str, digest: Option<&[u8; 32]>) -> Result<(), i64> {
        use crate::process::physical::{allocate_page, DIRECT_MAP};
        let mut files = crate::fs::file_system().ok_or(UNREADABLE)?;
        let size = files.file_size(path).ok_or(UNREADABLE)?;
        if size > LIMIT {
            return Err(NOT_A_KERNEL);
        }
        let mut check = Check::new();
        for offset in (0..size).step_by(PAGE) {
            let page = DIRECT_MAP + allocate_page().ok_or(UNREADABLE)?;
            // SAFETY: There are at most `PAGES` offsets, and the page is ours.
            let buffer = unsafe {
                self.entry(self.pages).write(page);
                core::slice::from_raw_parts_mut(page as *mut u8, PAGE)
            };
            buffer.fill(0);
            self.pages += 1;
            let wanted = (size - offset).min(PAGE as u64) as usize;
            let mut done = 0;
            while done < wanted {
                let at = offset + done as u64;
                match files.read_range(path, at, &mut buffer[done..wanted]) {
                    Some(count) if count != 0 => done += count,
                    _ => return Err(UNREADABLE),
                }
            }
            check.update(&buffer[..wanted]);
        }
        check.finish(digest)
    }
}

/// Starts the kernel at `path`, if it has the SHA-256 `digest`, when one is
/// given. Returns only if it does not.
#[cfg(all(not(test), target_os = "none"))]
pub fn reload(path: &str, digest: Option<&[u8; 32]>) -> i64 {
    use crate::process::physical;

    if update_pending() {
        return UNREADABLE;
    }
    let Some(list) = physical::allocate_page() else {
        return UNREADABLE;
    };
    let mut stage = Stage { list, pages: 0 };
    match stage.load(path, digest) {
        Ok(()) => start(&stage),
        Err(error) => {
            stage.free();
            error
        }
    }
}

/// Brings the devices to rest and jumps into the staged image.
#[cfg(all(not(test), target_os = "none"))]
fn start(stage: &Stage) -> ! {
    use crate::drivers::{framebuffer, pci, port, serial, tco, xhci};

    /// Low memory which neither the boot stages nor the kernel use after the start.
    const TRAMPOLINE: usize = 0x6000;
    /// The boot word with the kernel set; `RELOADED` marks a start by reload.
    const BOOT_WORD: *mut u16 = 0x9004 as *mut u16;
    extern "C" {
        static reload_trampoline: u8;
        static reload_trampoline_end: u8;
    }

    serial::write_str("boot: reloading the kernel\n");
    // Lets the network send what the program has said so far.
    crate::sched::wait_event_kind(20, 0);
    crate::sched::hold();
    crate::fs::flush_disk();
    framebuffer::release_graphics(framebuffer::graphics_owner());
    let _ = crate::sched::interrupt_save();
    port::outb(0x21, 0xff);
    port::outb(0xa1, 0xff);
    xhci::stop();
    pci::stop_dma();
    // Resets the PC unless the new kernel confirms itself.
    if !tco::arm() {
        serial::write_str("boot: no watchdog; a hanging kernel needs the reset button\n");
    }
    // SAFETY: Both addresses are identity-mapped low memory, interrupts are off,
    // and the trampoline never returns. The list and its pages are in the direct
    // map, which the kernel's page tables, loaded by the trampoline, have.
    unsafe {
        let word = BOOT_WORD.read_volatile();
        BOOT_WORD.write_volatile(word & crate::kernel_update::SLOT_BITS | crate::kernel_update::RELOADED_BIT);
        let code = core::ptr::addr_of!(reload_trampoline);
        let size = core::ptr::addr_of!(reload_trampoline_end) as usize - code as usize;
        core::ptr::copy_nonoverlapping(code, TRAMPOLINE as *mut u8, size);
        core::arch::asm!(
            "jmp {trampoline}",
            trampoline = in(reg) TRAMPOLINE,
            in("rsi") stage.entry(0),
            in("rcx") stage.pages,
            options(noreturn),
        );
    }
}

#[cfg(any(test, not(target_os = "none")))]
pub fn reload(_: &str, _: Option<&[u8; 32]>) -> i64 {
    let _ = update_pending as fn() -> bool;
    UNREADABLE
}

#[cfg(test)]
mod tests {
    extern crate std;

    use super::*;

    fn check(pieces: &[&[u8]], digest: Option<&[u8; 32]>) -> Result<(), i64> {
        let mut check = Check::new();
        for piece in pieces {
            check.update(piece);
        }
        check.finish(digest)
    }

    fn image_with_length(length: usize) -> std::vec::Vec<u8> {
        let end_offset = length - END_MARK.len();
        let mut image = std::vec![0; length];
        image[..5].copy_from_slice(HEADER_JUMP);
        image[END_OFFSET..IMAGE_HEADER]
            .copy_from_slice(&(end_offset as u64).to_le_bytes());
        image[end_offset..].copy_from_slice(END_MARK);
        image
    }

    fn image(prefix: &[u8]) -> std::vec::Vec<u8> {
        let end_offset = IMAGE_HEADER + prefix.len();
        let mut image = image_with_length(end_offset + END_MARK.len());
        image[IMAGE_HEADER..end_offset].copy_from_slice(prefix);
        image
    }

    #[test]
    fn starts_only_a_whole_kernel_with_the_expected_digest() {
        let image = image(b"code");
        let mut hash = Sha256::new();
        hash.update(&image);
        let digest = hash.finish();
        // The header and end mark may lie across pieces.
        let pieces: [&[u8]; 3] = [
            &image[..7],
            &image[7..IMAGE_HEADER + 3],
            &image[IMAGE_HEADER + 3..],
        ];
        assert_eq!(check(&pieces, None), Ok(()));
        assert_eq!(check(&pieces, Some(&digest)), Ok(()));
        assert_eq!(check(&pieces, Some(&[0; 32])), Err(WRONG_DIGEST));
        assert_eq!(check(&[&image[..IMAGE_HEADER]], None), Err(NOT_A_KERNEL));
        assert_eq!(check(&pieces[..2], None), Err(NOT_A_KERNEL));

        let mut truncated = image;
        truncated.truncate(IMAGE_HEADER + 2);
        truncated.extend_from_slice(END_MARK);
        assert_eq!(check(&[&truncated], None), Err(NOT_A_KERNEL));
        assert_eq!(check(&[b"\xfc an older kernel MNTOSEND"], None), Ok(()));

        let large = std::vec![0; LIMIT as usize];
        assert_eq!(check(&[&large, END_MARK], None), Err(NOT_A_KERNEL));
    }

    #[test]
    fn accepts_an_image_at_the_size_limit() {
        let image = image_with_length(LIMIT as usize);
        let mut hash = Sha256::new();
        hash.update(&image);
        let digest = hash.finish();
        assert_eq!(check(&[&image], Some(&digest)), Ok(()));
    }

    #[test]
    fn refuses_an_overflowing_end_offset_even_with_its_digest() {
        let mut image = image(b"code");
        image[END_OFFSET..IMAGE_HEADER]
            .copy_from_slice(&u64::MAX.to_le_bytes());
        let mut hash = Sha256::new();
        hash.update(&image);
        let digest = hash.finish();
        assert_eq!(check(&[&image], Some(&digest)), Err(NOT_A_KERNEL));
    }
}
