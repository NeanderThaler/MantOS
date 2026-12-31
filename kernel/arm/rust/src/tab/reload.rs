//! Starts another kernel from the running one, without a reset, so that a new
//! kernel needs no flashing.
//!
//! The image waits in RAM which neither the kernel nor its programs use. When
//! MantOS has ended as for a restart, code in the kernel's image turns caches and
//! MMU off and leaves the rest to a few instructions outside it, which copy the
//! new kernel over the running one and jump there.

use core::sync::atomic::{AtomicUsize, Ordering::SeqCst};

use mantos_core::sha256::Sha256;

use super::reload_image::{self, Refused};

/// Where the image waits: in the reserved RAM behind the kernel, below the
/// picture of the desktop, in cached memory.
pub const STAGE: usize = 0x2050_0000;
/// The last page holds the code which copies.
#[cfg(all(target_arch = "arm", feature = "tab"))]
const COPIER: usize = STAGE + CAPACITY;
/// The largest image file.
pub const CAPACITY: usize = (3 << 20) - 4096;

/// The kernel within the stage, and its length or 0 while none waits.
static START: AtomicUsize = AtomicUsize::new(0);
static LENGTH: AtomicUsize = AtomicUsize::new(0);

/// Room for an image file. Forgets an image which waited.
///
/// # Safety
/// On the tablet only, and only one caller may use the room at a time.
pub unsafe fn stage() -> &'static mut [u8] {
    LENGTH.store(0, SeqCst);
    // SAFETY: The memory is mapped at its address and nothing else uses it.
    unsafe { core::slice::from_raw_parts_mut(STAGE as *mut u8, CAPACITY) }
}

/// Why a staged image cannot start.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Rejected {
    /// It is not the file which was meant.
    Digest,
    Image(Refused),
}

fn digest_of(file: &[u8]) -> [u8; 32] {
    let mut hash = Sha256::new();
    hash.update(file);
    hash.finish()
}

/// Returns where the kernel is within `file`, and its length, if the file has
/// the SHA-256 `digest`, when one is given, and is a tablet kernel.
pub fn check(file: &[u8], digest: Option<&[u8; 32]>) -> Result<(usize, usize), Rejected> {
    if digest.is_some_and(|digest| digest_of(file) != *digest) {
        return Err(Rejected::Digest);
    }
    let kernel = reload_image::kernel_of(file).map_err(Rejected::Image)?;
    Ok((kernel.as_ptr() as usize - file.as_ptr() as usize, kernel.len()))
}

/// Lets the kernel which [`check`] found in the stage start at the next restart.
pub fn arm((offset, length): (usize, usize)) {
    START.store(STAGE + offset, SeqCst);
    LENGTH.store(length, SeqCst);
}

/// A word in the RAM console, which survives a reset, behind the log. It holds
/// [`TRIAL_MARK`] while a kernel runs which MantOS started by reload; see
/// `entry.S`.
#[cfg(all(target_arch = "arm", feature = "tab"))]
const TRIAL: usize = super::ram_console::PHYSICAL_BASE + 0x10_0000;
#[cfg(all(target_arch = "arm", feature = "tab"))]
const TRIAL_MARK: u32 = 0x5452_4941;

/// In the same word: a reloaded kernel failed, and the installed one which took
/// over leaves the card alone; see `entry.S`.
#[cfg(all(target_arch = "arm", feature = "tab"))]
const FALLBACK_MARK: u32 = 0x4641_494c;

/// Where the running kernel came from, in the word behind.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Source {
    /// The recovery partition or `kernel reload`.
    Other,
    /// The card, for the first time: it has to be confirmed.
    CardTrial,
    /// The card.
    Card,
    /// One-shot internal read-only bootstrap, never confirmed on microSD.
    InternalBootstrap,
    /// An explicit `kernel reload` from the internal MantOS runtime.
    InternalReload,
}

impl Source {
    pub fn permits_internal_runtime(self) -> bool {
        matches!(self, Self::InternalBootstrap | Self::InternalReload)
    }
}

#[cfg(all(target_arch = "arm", feature = "tab"))]
const CARD_TRIAL_MARK: u32 = 0x4341_5254;
#[cfg(all(target_arch = "arm", feature = "tab"))]
const CARD_MARK: u32 = 0x4341_5244;
#[cfg(all(target_arch = "arm", feature = "tab"))]
const INTERNAL_MARK: u32 = 0x494e_544c;
#[cfg(all(target_arch = "arm", feature = "tab"))]
const INTERNAL_RELOAD_MARK: u32 = 0x4952_4c44;

#[cfg(all(target_arch = "arm", feature = "tab"))]
fn source_word() -> *mut u32 {
    crate::platform::window_address(TRIAL + 4) as *mut u32
}

/// Only meaningful while [`is_trial`] says true.
#[cfg(all(target_arch = "arm", feature = "tab"))]
pub fn source() -> Source {
    // SAFETY: As in `is_trial`.
    match unsafe { core::ptr::read_volatile(source_word()) } {
        CARD_TRIAL_MARK => Source::CardTrial,
        CARD_MARK => Source::Card,
        INTERNAL_MARK => Source::InternalBootstrap,
        INTERNAL_RELOAD_MARK => Source::InternalReload,
        _ => Source::Other,
    }
}

#[cfg(all(target_arch = "arm", feature = "tab"))]
pub fn set_source(source: Source) {
    let mark = match source {
        Source::Other => 0,
        Source::CardTrial => CARD_TRIAL_MARK,
        Source::Card => CARD_MARK,
        Source::InternalBootstrap => INTERNAL_MARK,
        Source::InternalReload => INTERNAL_RELOAD_MARK,
    };
    // SAFETY: As in `is_trial`; the window is not cached.
    unsafe { core::ptr::write_volatile(source_word(), mark) };
}

/// Whether this is the installed kernel after a reloaded one failed.
#[cfg(all(target_arch = "arm", feature = "tab"))]
pub fn is_fallback() -> bool {
    // SAFETY: As in `is_trial`.
    unsafe { core::ptr::read_volatile(trial_word()) == FALLBACK_MARK }
}

#[cfg(all(target_arch = "arm", feature = "tab"))]
fn trial_word() -> *mut u32 {
    crate::platform::window_address(TRIAL) as *mut u32
}

/// Whether this kernel was started by reload. If it fails, the installed one
/// starts again.
#[cfg(all(target_arch = "arm", feature = "tab"))]
pub fn is_trial() -> bool {
    // SAFETY: The window is mapped and nothing else uses the word.
    unsafe { core::ptr::read_volatile(trial_word()) == TRIAL_MARK }
}

#[cfg(all(target_arch = "arm", feature = "tab"))]
pub fn set_trial(trial: bool) {
    set_source(Source::Other);
    // SAFETY: As in `is_trial`; the window is not cached.
    unsafe { core::ptr::write_volatile(trial_word(), if trial { TRIAL_MARK } else { 0 }) };
}

pub fn is_waiting() -> bool {
    LENGTH.load(SeqCst) != 0
}

/// Starts the waiting kernel, or returns if none waits.
///
/// # Safety
/// In the kernel, with interrupts off and nothing else running. The devices
/// which write to memory by themselves must be stopped.
#[cfg(all(target_arch = "arm", feature = "tab"))]
pub unsafe fn run_if_waiting() {
    let length = LENGTH.load(SeqCst);
    if length == 0 {
        return;
    }
    extern "C" {
        static mantos_reload_copy: u8;
        static mantos_reload_copy_end: u8;
        fn mantos_reload_jump(source: usize, destination: usize, bytes: usize, copier: usize) -> !;
    }
    // SAFETY: The code between the labels runs anywhere, its page is free, and
    // the kernel which starts lies below the stage, where this one runs.
    unsafe {
        let code = core::ptr::addr_of!(mantos_reload_copy);
        let size = core::ptr::addr_of!(mantos_reload_copy_end) as usize - code as usize;
        core::ptr::copy_nonoverlapping(code, COPIER as *mut u8, size);
        mantos_reload_jump(START.load(SeqCst), LOAD_ADDRESS, length, COPIER)
    }
}

#[cfg(all(target_arch = "arm", feature = "tab"))]
const LOAD_ADDRESS: usize = 0x2000_8000;

// r5 to r8 keep the arguments. The cache routine is that of `entry.S`. The new
// kernel finds "RLOD" in r0, by which its entry knows that no reset happened.
#[cfg(all(target_arch = "arm", feature = "tab"))]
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
    mrc     p15, 0, r0, c1, c0, 0
    bic     r0, r0, #(1 << 2)           @ no more filling of the data cache
    mcr     p15, 0, r0, c1, c0, 0
    isb

    dmb
    mrc     p15, 1, r0, c0, c0, 1       @ CLIDR
    ubfx    r12, r0, #24, #3
    mov     r10, #0
    cmp     r12, #0
    beq     5f
1:  add     r2, r10, r10, lsr #1
    lsr     r1, r0, r2
    and     r1, r1, #7
    cmp     r1, #2
    blo     4f
    mcr     p15, 2, r10, c0, c0, 0
    isb
    mrc     p15, 1, r1, c0, c0, 0       @ CCSIDR
    and     r2, r1, #7
    add     r2, r2, #4
    ubfx    r3, r1, #3, #10
    clz     r4, r3
    ubfx    r9, r1, #13, #15
2:  mov     r11, r3
3:  orr     r1, r10, r11, lsl r4
    orr     r1, r1, r9, lsl r2
    mcr     p15, 0, r1, c7, c14, 2      @ clean and invalidate
    subs    r11, r11, #1
    bge     3b
    subs    r9, r9, #1
    bge     2b
4:  add     r10, r10, #2
    cmp     r12, r10, lsr #1
    bhi     1b
5:  mov     r10, #0
    mcr     p15, 2, r10, c0, c0, 0
    dsb
    isb

    mrc     p15, 0, r0, c1, c0, 0
    bic     r0, r0, #(1 << 0)           @ MMU
    bic     r0, r0, #(1 << 12)          @ instruction cache
    bic     r0, r0, #(1 << 13)          @ vectors at VBAR
    mcr     p15, 0, r0, c1, c0, 0
    isb
    mov     r0, #0
    mcr     p15, 0, r0, c8, c7, 0       @ all translations
    mcr     p15, 0, r0, c7, c5, 0       @ instruction cache
    mcr     p15, 0, r0, c7, c5, 6       @ branch predictor
    dsb
    isb
    bx      r8

    .global mantos_reload_copy
    .global mantos_reload_copy_end
mantos_reload_copy:
    mov     r4, r6
6:  ldr     r0, [r5], #4
    str     r0, [r6], #4
    subs    r7, r7, #4
    bhi     6b
    dsb
    mcr     p15, 0, r0, c7, c5, 0
    mcr     p15, 0, r0, c7, c5, 6
    dsb
    isb
    movw    r0, #0x4f44
    movt    r0, #0x524c
    mov     r1, #0
    mov     r2, #0
    bx      r4
mantos_reload_copy_end:
    "#
);

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn internal_runtime_accepts_explicit_internal_reload_but_not_other_boot_sources() {
        assert!(Source::InternalReload.permits_internal_runtime());
        assert!(Source::InternalBootstrap.permits_internal_runtime());
        for source in [Source::Other, Source::CardTrial, Source::Card] {
            assert!(!source.permits_internal_runtime());
        }
    }

    #[test]
    fn refuses_a_file_which_is_not_the_one_meant() {
        let file = [0; 4096];
        assert_eq!(check(&file, Some(&[0; 32])), Err(Rejected::Digest));
        assert_eq!(
            check(&file, Some(&digest_of(&file))),
            Err(Rejected::Image(Refused::NotBootImage))
        );
        assert_eq!(check(&[], None), Err(Rejected::Image(Refused::TooShort)));
    }
}
