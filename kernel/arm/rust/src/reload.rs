//! Staging and starting a replacement kernel without a reset.
//!
//! The state and digest checks are shared by the tablet and the Pi. The image
//! formats and the final copy are target-specific.

use core::sync::atomic::{AtomicUsize, Ordering::SeqCst};

use mantos_core::sha256::Sha256;

/// Where the tablet image waits.
pub const TABLET_STAGE: usize = 0x2050_0000;
/// The largest tablet image file.
pub const TABLET_CAPACITY: usize = (3 << 20) - 4096;
/// The tablet copier's separate page.
pub const TABLET_COPIER: usize = TABLET_STAGE + TABLET_CAPACITY;

/// Where the Pi image waits while the MMU is on, in its kernel-only window.
#[cfg(not(feature = "tab"))]
pub const STAGE: usize = crate::platform::PI_RELOAD_WINDOW;
/// Physical RAM reserved for the Pi image and used after the MMU is off.
#[cfg(not(feature = "tab"))]
pub const STAGE_PHYSICAL: usize = crate::platform::PI_RELOAD_PHYSICAL;
/// The Pi raw image capacity.
#[cfg(not(feature = "tab"))]
pub const CAPACITY: usize = crate::platform::PI_RELOAD_CAPACITY;
/// A separate uncached page for the copier, after the USB buffer and DTB word.
#[cfg(not(feature = "tab"))]
pub const COPIER: usize = 0x0030_1000;
/// The firmware entry address of a Pi raw kernel.
#[cfg(not(feature = "tab"))]
pub const LOAD_ADDRESS: usize = 0x8000;
/// The reserved word which retains the firmware DTB pointer.
#[cfg(all(target_arch = "arm", not(feature = "tab")))]
pub const DTB: usize = crate::board::RELOAD_DTB;

/// The kernel within the stage, and its length or 0 while none waits.
struct State {
    start: AtomicUsize,
    length: AtomicUsize,
}

impl State {
    const fn new() -> Self {
        Self {
            start: AtomicUsize::new(0),
            length: AtomicUsize::new(0),
        }
    }

    fn clear(&self) {
        self.length.store(0, SeqCst);
    }

    fn arm(&self, start: usize, length: usize) {
        self.start.store(start, SeqCst);
        self.length.store(length, SeqCst);
    }

    fn waiting(&self) -> Option<(usize, usize)> {
        let length = self.length.load(SeqCst);
        (length != 0).then(|| (self.start.load(SeqCst), length))
    }
}

static STATE: State = State::new();

/// Room for an image file at `address`. Forgets an image which waited.
///
/// # Safety
/// The caller must own the reserved memory at `address` and exclude other users.
pub unsafe fn stage_at(address: usize, capacity: usize) -> &'static mut [u8] {
    STATE.clear();
    // SAFETY: The caller guarantees that this reserved range is mapped and free.
    unsafe { core::slice::from_raw_parts_mut(address as *mut u8, capacity) }
}

/// Lets the kernel which [`check_with`] found in `stage` start at the next handoff.
pub fn arm_at(stage: usize, (offset, length): (usize, usize)) {
    STATE.arm(stage + offset, length);
}

/// The waiting kernel's absolute source address and length.
pub fn waiting() -> Option<(usize, usize)> {
    STATE.waiting()
}

/// Whether a staged kernel is waiting.
pub fn is_waiting() -> bool {
    STATE.waiting().is_some()
}

/// The SHA-256 of a staged file.
pub fn digest_of(file: &[u8]) -> [u8; 32] {
    let mut hash = Sha256::new();
    hash.update(file);
    hash.finish()
}

/// Why a staged image cannot start.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Rejected<E> {
    /// It is not the file which was meant.
    Digest,
    /// The target-specific image parser refused it.
    Image(E),
}

/// Checks the digest and lets the target parser locate the raw kernel.
pub fn check_with<'a, E>(
    file: &'a [u8],
    digest: Option<&[u8; 32]>,
    parse: impl FnOnce(&'a [u8]) -> Result<&'a [u8], E>,
) -> Result<(usize, usize), Rejected<E>> {
    if digest.is_some_and(|digest| digest_of(file) != *digest) {
        return Err(Rejected::Digest);
    }
    let kernel = parse(file).map_err(Rejected::Image)?;
    Ok((
        kernel.as_ptr() as usize - file.as_ptr() as usize,
        kernel.len(),
    ))
}

/// Why a raw Pi image was refused.
#[cfg(not(feature = "tab"))]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Refused {
    /// Fewer than four bytes cannot contain an ARM instruction.
    TooShort,
    /// The image does not fit in the reserved stage.
    TooLarge,
    /// The image does not have the Pi entry used by `start.S`.
    NotPiKernel,
}

/// Accepts a raw linked Pi kernel, without applying the tablet boot-image parser.
#[cfg(not(feature = "tab"))]
fn raw_image(file: &[u8]) -> Result<&[u8], Refused> {
    if file.len() < 4 {
        return Err(Refused::TooShort);
    }
    if file.len() > CAPACITY {
        return Err(Refused::TooLarge);
    }
    let entry = u32::from_le_bytes([file[0], file[1], file[2], file[3]]);
    if entry != 0xf10c_00c0 {
        return Err(Refused::NotPiKernel);
    }
    Ok(file)
}

/// Checks a Pi raw image and its optional SHA-256.
#[cfg(not(feature = "tab"))]
pub fn check(file: &[u8], digest: Option<&[u8; 32]>) -> Result<(usize, usize), Rejected<Refused>> {
    check_with(file, digest, raw_image)
}

/// Room for a Pi image file. Forgets an image which waited.
///
/// # Safety
/// Only one caller may use the reserved stage at a time.
#[cfg(not(feature = "tab"))]
pub unsafe fn stage() -> &'static mut [u8] {
    // SAFETY: The stage is reserved RAM and this is its only user.
    unsafe { stage_at(STAGE, CAPACITY) }
}

/// Lets the checked Pi kernel start at the next handoff.
#[cfg(not(feature = "tab"))]
pub fn arm(kernel: (usize, usize)) {
    arm_at(STAGE, kernel);
}

/// Translates a mapped stage address to its physical RAM address.
#[cfg(not(feature = "tab"))]
fn physical_source(source: usize, length: usize) -> Option<usize> {
    let offset = source.checked_sub(STAGE)?;
    (offset <= CAPACITY && length <= CAPACITY - offset).then_some(STAGE_PHYSICAL + offset)
}

/// Starts the waiting Pi kernel, or returns if none waits.
///
/// # Safety
/// Interrupts must be off, USB DMA must be stopped, and no other thread may run.
#[cfg(all(target_arch = "arm", not(feature = "tab")))]
pub unsafe fn run_if_waiting() {
    let Some((source, length)) = waiting() else {
        return;
    };
    let physical = physical_source(source, length).expect("invalid Pi reload source");
    extern "C" {
        static mantos_reload_copy: u8;
        static mantos_reload_copy_end: u8;
        fn mantos_reload_jump(
            source: usize,
            destination: usize,
            bytes: usize,
            copier: usize,
            dtb: usize,
        ) -> !;
    }
    // SAFETY: The copier page is reserved, and the new kernel is below the stage.
    unsafe {
        let code = core::ptr::addr_of!(mantos_reload_copy);
        let size = core::ptr::addr_of!(mantos_reload_copy_end) as usize - code as usize;
        assert!(size <= 4096);
        // Clean through the mapped window; the physical alias is used only
        // after the MMU is off.
        crate::cpu::write_back(source, length);
        core::ptr::copy_nonoverlapping(code, COPIER as *mut u8, size);
        crate::cpu::write_back(COPIER, size);
        let dtb = core::ptr::read_volatile(DTB as *const usize);
        mantos_reload_jump(physical, LOAD_ADDRESS, length, COPIER, dtb)
    }
}

// ARMv6 only: the copier runs after the MMU and caches are off. r9 carries the
// firmware DTB through the cache operations and is returned in r2.
#[cfg(all(target_arch = "arm", not(feature = "tab")))]
core::arch::global_asm!(
    r#"
    .section .text.mantos_reload, "ax"
    .arm
    .global mantos_reload_jump
mantos_reload_jump:
    cpsid   aif
    mov     r5, r0                      @ source
    mov     r6, r1                      @ destination
    mov     r7, r2                      @ bytes
    mov     r8, r3                      @ the copier
    ldr     r9, [sp]                    @ firmware DTB
    mov     r10, r6                     @ destination for the final jump

    mov     r0, #0
    mcr     p15, 0, r0, c7, c14, 0      @ clean and invalidate D cache
    mcr     p15, 0, r0, c7, c10, 4      @ drain the write buffer
    mrc     p15, 0, r0, c1, c0, 0
    bic     r0, r0, #(1 << 2)           @ data cache
    bic     r0, r0, #(1 << 0)           @ MMU
    bic     r0, r0, #(1 << 11)          @ branch prediction
    bic     r0, r0, #(1 << 12)          @ instruction cache
    bic     r0, r0, #(1 << 13)          @ vectors at VBAR
    mcr     p15, 0, r0, c1, c0, 0
    mov     r0, #0
    mcr     p15, 0, r0, c7, c5, 4       @ ARMv6 ISB
    mcr     p15, 0, r0, c8, c7, 0       @ all translations
    mcr     p15, 0, r0, c7, c5, 0       @ instruction cache
    mcr     p15, 0, r0, c7, c5, 0
    mcr     p15, 0, r0, c7, c5, 0
    mcr     p15, 0, r0, c7, c5, 0
    .rept 11
    nop
    .endr
    mcr     p15, 0, r0, c7, c5, 6       @ branch predictor
    mcr     p15, 0, r0, c7, c10, 4
    mcr     p15, 0, r0, c7, c5, 4
    bx      r8

    .global mantos_reload_copy
    .global mantos_reload_copy_end
mantos_reload_copy:
    mov     r4, r10                     @ destination
    mov     r10, r9                     @ firmware DTB
    cmp     r7, #4
    blo     3f
2:  ldr     r0, [r5], #4
    str     r0, [r6], #4
    subs    r7, r7, #4
    cmp     r7, #4
    bhs     2b
3:  cmp     r7, #0
    beq     5f
4:  ldrb    r0, [r5], #1
    strb    r0, [r6], #1
    subs    r7, r7, #1
    bne     4b
5:  mov     r0, #0
    mcr     p15, 0, r0, c7, c5, 0       @ instruction cache
    mcr     p15, 0, r0, c7, c5, 6       @ branch predictor
    mcr     p15, 0, r0, c7, c10, 4
    mcr     p15, 0, r0, c7, c5, 4
    mov     r0, #0
    mov     r1, #0
    mov     r2, r10                     @ firmware DTB for start.S
    bx      r4
mantos_reload_copy_end:
    "#
);

#[cfg(test)]
mod tests {
    extern crate std;

    use super::*;

    #[test]
    fn state_tracks_an_armed_image_and_clears_it() {
        let state = State::new();
        assert_eq!(state.waiting(), None);
        state.arm(0x0040_0000, 5);
        assert_eq!(state.waiting(), Some((0x0040_0000, 5)));
        state.clear();
        assert_eq!(state.waiting(), None);
    }

    #[cfg(not(feature = "tab"))]
    #[test]
    fn raw_images_have_size_and_digest_checks() {
        let file = [0xc0, 0x00, 0x0c, 0xf1, 0x9a];
        let digest = digest_of(&file);
        assert_eq!(check(&file, Some(&digest)), Ok((0, file.len())));
        assert_eq!(check(&file, Some(&[0; 32])), Err(Rejected::Digest));
        assert_eq!(raw_image(&file[..3]), Err(Refused::TooShort));
        assert_eq!(raw_image(&[0; 4]), Err(Refused::NotPiKernel));
        let oversized = std::vec![0; CAPACITY + 1];
        assert_eq!(raw_image(&oversized), Err(Refused::TooLarge));
    }

    #[cfg(not(feature = "tab"))]
    #[test]
    fn pi_stage_window_and_physical_copy_are_distinct() {
        assert_eq!(STAGE, 0x2100_0000);
        assert_eq!(STAGE_PHYSICAL, 0x0050_0000);
        assert_eq!(CAPACITY, 2 << 20);
        assert_eq!(COPIER, 0x0030_1000);
        assert!(COPIER + 4096 <= STAGE_PHYSICAL);
        assert!(STAGE_PHYSICAL + CAPACITY <= 0x0080_0000);
        assert!(LOAD_ADDRESS + CAPACITY < STAGE_PHYSICAL);
        assert!(crate::platform::PI
            .windows
            .contains(&(STAGE, STAGE_PHYSICAL, CAPACITY)));
        assert_eq!(physical_source(STAGE, CAPACITY), Some(STAGE_PHYSICAL));
        assert_eq!(
            physical_source(STAGE + 4, CAPACITY - 4),
            Some(STAGE_PHYSICAL + 4)
        );
        assert_eq!(physical_source(STAGE - 1, 1), None);
        assert_eq!(physical_source(STAGE + CAPACITY, 1), None);
        assert_eq!(physical_source(STAGE, CAPACITY + 1), None);
    }
}
