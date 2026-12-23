//! The processor: the ARM1176 (ARMv6) of the Pi or, with `cfg(armv7)`, the
//! Cortex-A15 (ARMv7-A) of the tablet. `build.rs` sets that from the target.

use core::arch::asm;

const HIGH_VECTORS: u32 = 1 << 13;
/// The line of the ARM1176. The Cortex-A15 has longer ones, which are then
/// cleaned twice.
const CACHE_LINE: usize = 32;

/// Completes all earlier memory accesses (DSB).
#[inline(always)]
pub fn drain() {
    #[cfg(not(armv7))]
    unsafe {
        asm!("mcr p15, 0, {}, c7, c10, 4", in(reg) 0u32, options(nostack, preserves_flags));
    }
    #[cfg(armv7)]
    unsafe {
        asm!("dsb", options(nostack, preserves_flags));
    }
}

/// Lets changes of the processor's state apply from the next instruction on (ISB).
#[inline(always)]
fn synchronize() {
    #[cfg(not(armv7))]
    unsafe {
        asm!("mcr p15, 0, {}, c7, c5, 4", in(reg) 0u32, options(nostack, preserves_flags));
    }
    #[cfg(armv7)]
    unsafe {
        asm!("isb", options(nostack, preserves_flags));
    }
}

/// Sleeps until an interrupt is pending, even while interrupts are disabled.
pub fn wait_for_interrupt() {
    drain();
    #[cfg(not(armv7))]
    unsafe {
        asm!("mcr p15, 0, {}, c7, c0, 4", in(reg) 0u32, options(nostack));
    }
    // ARMv7 ignores the CP15 form.
    #[cfg(armv7)]
    unsafe {
        asm!("wfi", options(nostack));
    }
}

/// Enables interrupts for long enough that waiting ones happen.
///
/// # Safety
/// Exception handlers must be installed.
pub unsafe fn let_interrupts_happen() {
    #[cfg(not(armv7))]
    asm!("cpsie i", "nop", "cpsid i", options(nostack));
    // Only the barrier guarantees it on ARMv7.
    #[cfg(armv7)]
    asm!("cpsie i", "isb", "cpsid i", options(nostack));
}

/// # Safety
/// `vectors` must be a table of exception vectors, aligned to 32 bytes.
pub unsafe fn set_vectors(vectors: *const u8) {
    let mut control: u32;
    asm!("mrc p15, 0, {}, c1, c0, 0", out(reg) control, options(nostack));
    control &= !HIGH_VECTORS;
    asm!(
        "mcr p15, 0, {control}, c1, c0, 0",
        "mcr p15, 0, {vectors}, c12, c0, 0",
        control = in(reg) control,
        vectors = in(reg) vectors,
        options(nostack),
    );
    synchronize();
}

/// Turns on memory protection, the caches and branch prediction. `low` is the
/// first table for the lower 2 GiB, `high` that for the upper ones.
///
/// # Safety
/// The MMU and data cache must be off, and on ARMv7 the data cache must have been
/// written back when it was turned off. Both tables must be complete in memory
/// and map this code and its data where they are.
pub unsafe fn enable_mmu(low: usize, high: usize) {
    let mut control: u32;
    asm!("mrc p15, 0, {}, c1, c0, 0", out(reg) control, options(nostack));
    control &= !(1 << 1 | 1 << 28 | 1 << 29); // no alignment checks, no remapping
    // MMU, data cache, branch prediction, instruction cache, unaligned
    // access, and descriptors without subpages.
    control |= 1 | 1 << 2 | 1 << 11 | 1 << 12 | 1 << 22 | 1 << 23;
    if cfg!(armv7) {
        // The programs are built for ARMv6, where barriers are CP15 writes; keep
        // those working (CP15BEN). The kernel needs writable memory that it can
        // execute (no WXN, UWXN) and takes exceptions little-endian in ARM state
        // (no EE, TE).
        control |= 1 << 5;
        control &= !(1 << 19 | 1 << 20 | 1 << 25 | 1 << 30);
    }
    drain();
    forget_caches();
    asm!(
        "mcr p15, 0, {zero}, c8, c7, 0",  // forget all translations
        "mcr p15, 0, {split}, c2, c0, 2", // TTBR0 covers the first 2 GiB
        "mcr p15, 0, {low}, c2, c0, 0",
        "mcr p15, 0, {high}, c2, c0, 1",
        "mcr p15, 0, {check}, c3, c0, 0", // domain 0 obeys the permissions
        zero = in(reg) 0u32,
        split = in(reg) 1u32,
        low = in(reg) low,
        high = in(reg) high,
        check = in(reg) 1u32,
        options(nostack),
    );
    drain();
    asm!(
        "mcr p15, 0, {control}, c1, c0, 0",
        "mrc p15, 0, {control}, c1, c0, 0",
        control = inout(reg) control => _,
        options(nostack),
    );
    synchronize();
}

/// Whether [`enable_mmu`] has turned memory protection on.
pub fn memory_protected() -> bool {
    let control: u32;
    unsafe { asm!("mrc p15, 0, {}, c1, c0, 0", out(reg) control, options(nostack)) };
    control & 1 != 0
}

/// Forgets what the caches contain.
#[cfg(not(armv7))]
unsafe fn forget_caches() {
    asm!("mcr p15, 0, {}, c7, c7, 0", in(reg) 0u32, options(nostack));
}

/// Forgets what the caches contain. ARMv7 has no single operation for it: the
/// data caches are invalidated line by line. Nothing is written back, because
/// memory is newer than the cache while that is off.
#[cfg(armv7)]
unsafe fn forget_caches() {
    let levels: u32;
    asm!("mrc p15, 1, {}, c0, c0, 1", out(reg) levels, options(nostack)); // CLIDR
    for level in 0..(levels >> 24 & 7) {
        if levels >> (level * 3) & 7 < 2 {
            continue; // no data cache at this level
        }
        let size: u32;
        asm!("mcr p15, 2, {}, c0, c0, 0", in(reg) level << 1, options(nostack)); // CSSELR
        synchronize();
        asm!("mrc p15, 1, {}, c0, c0, 0", out(reg) size, options(nostack)); // CCSIDR
        let line_shift = (size & 7) + 4;
        let last_way = size >> 3 & 0x3ff;
        let last_set = size >> 13 & 0x7fff;
        let way_shift = last_way.leading_zeros();
        for way in 0..=last_way {
            for set in 0..=last_set {
                let line = way.wrapping_shl(way_shift) | set << line_shift | level << 1;
                asm!("mcr p15, 0, {}, c7, c6, 2", in(reg) line, options(nostack));
            }
        }
    }
    drain();
    asm!("mcr p15, 0, {}, c7, c5, 0", in(reg) 0u32, options(nostack)); // instructions
}

/// Switches the table of the lower 2 GiB.
///
/// # Safety
/// The new table must map the kernel like the old one.
pub unsafe fn set_table(table: usize) {
    drain();
    asm!("mcr p15, 0, {}, c2, c0, 0", in(reg) table, options(nostack));
    synchronize();
    forget_translations();
}

/// Makes the processor forget translations, after entries were removed.
pub fn forget_translations() {
    unsafe {
        asm!(
            "mcr p15, 0, {zero}, c8, c7, 0",
            "mcr p15, 0, {zero}, c7, c5, 6", // and predicted branches
            zero = in(reg) 0u32,
            options(nostack),
        );
    }
    drain();
    synchronize();
}

/// Empties the instruction cache and the branch predictor. The ARM1176 may
/// ignore a single request (erratum 411920), so this follows Linux.
///
/// # Safety
/// Interrupts must be disabled.
pub unsafe fn forget_instructions() {
    #[cfg(not(armv7))]
    asm!(
        "mcr p15, 0, {zero}, c7, c5, 0",
        "mcr p15, 0, {zero}, c7, c5, 0",
        "mcr p15, 0, {zero}, c7, c5, 0",
        "mcr p15, 0, {zero}, c7, c5, 0",
        ".rept 11",
        "nop",
        ".endr",
        "mcr p15, 0, {zero}, c7, c5, 6",
        zero = in(reg) 0u32,
        options(nostack),
    );
    #[cfg(armv7)]
    asm!(
        "mcr p15, 0, {zero}, c7, c5, 0",
        "mcr p15, 0, {zero}, c7, c5, 6",
        zero = in(reg) 0u32,
        options(nostack),
    );
    drain();
    synchronize();
}

/// Writes cached data to memory, where instruction fetches, page table walks and
/// devices look for it.
pub fn write_back(start: usize, length: usize) {
    for line in (start & !(CACHE_LINE - 1)..start + length).step_by(CACHE_LINE) {
        unsafe { asm!("mcr p15, 0, {}, c7, c10, 1", in(reg) line, options(nostack)) };
    }
    drain();
    // A changed table entry must apply to what the kernel does next.
    if cfg!(armv7) {
        synchronize();
    }
}

/// Asks the processor whether a program could access an address in the active
/// address space.
pub fn user_access(address: u32, write: bool) -> bool {
    let result: u32;
    unsafe {
        if write {
            asm!("mcr p15, 0, {}, c7, c8, 3", in(reg) address, options(nostack));
        } else {
            asm!("mcr p15, 0, {}, c7, c8, 2", in(reg) address, options(nostack));
        }
        synchronize();
        asm!("mrc p15, 0, {}, c7, c4, 0", out(reg) result, options(nostack));
    }
    result & 1 == 0
}

/// The memory address that the last forbidden access used.
pub fn fault_address() -> u32 {
    let address: u32;
    unsafe { asm!("mrc p15, 0, {}, c6, c0, 0", out(reg) address, options(nostack)) };
    address
}

/// Why the last data access failed.
pub fn fault_status() -> u32 {
    let status: u32;
    unsafe { asm!("mrc p15, 0, {}, c5, c0, 0", out(reg) status, options(nostack)) };
    status
}
