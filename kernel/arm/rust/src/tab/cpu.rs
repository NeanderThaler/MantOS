//! Barriers and data cache cleaning for the Cortex-A15. Nothing happens on a host.
//!
//! The Raspberry Pi build (ARMv6) compiles this module too, but never runs it,
//! so the barriers are written as instruction words which every assembler takes.

/// `dsb sy`: waits until all earlier memory accesses are complete.
#[inline]
pub fn dsb() {
    #[cfg(target_arch = "arm")]
    // SAFETY: A barrier changes no state.
    unsafe {
        core::arch::asm!(".inst 0xf57ff04f", options(nostack, preserves_flags));
    }
}

/// `isb sy`: later instructions see the effects of earlier ones.
#[inline]
pub fn isb() {
    #[cfg(target_arch = "arm")]
    // SAFETY: A barrier changes no state.
    unsafe {
        core::arch::asm!(".inst 0xf57ff06f", options(nostack, preserves_flags));
    }
}

/// Writes the cache lines of a range back to RAM (`DCCMVAC`). Follow with [`dsb`].
///
/// Harmless if the range is mapped uncached or the cache is off. The range must
/// be mapped.
#[inline]
pub fn clean_data_cache(address: usize, length: usize) {
    #[cfg(target_arch = "arm")]
    if length != 0 {
        let cache_type: u32;
        // SAFETY: Reading the cache type register and cleaning a mapped line do
        // not change what memory holds from the view of this program.
        unsafe {
            core::arch::asm!("mrc p15, 0, {0}, c0, c0, 1", out(reg) cache_type,
                options(nomem, nostack, preserves_flags));
            let line = 4usize << ((cache_type >> 16) & 0xf);
            let end = address + length;
            let mut current = address & !(line - 1);
            while current < end {
                core::arch::asm!("mcr p15, 0, {0}, c7, c10, 1", in(reg) current,
                    options(nostack, preserves_flags));
                current += line;
            }
        }
    }
    #[cfg(not(target_arch = "arm"))]
    let _ = (address, length);
}
