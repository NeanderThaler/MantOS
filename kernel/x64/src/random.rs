//! Random numbers from the processor.

use core::arch::x86_64::{__cpuid, _rdtsc};

use mantos_core::random;

use crate::process::Pc;

fn time() -> u64 {
    unsafe { _rdtsc() }
}

/// Without the instruction, or if it fails, only the time differs from call to call.
/// This is enough for a salt, but not for secret keys.
fn source() -> Option<[u8; 32]> {
    let available = __cpuid(1).ecx & 1 << 30 != 0;
    let mut bytes = [0; 32];
    for part in bytes.chunks_exact_mut(8) {
        let mut value = time();
        if available {
            let random: u64;
            unsafe { core::arch::asm!("rdrand {}", out(reg) random, options(nomem, nostack)) };
            value ^= random;
        }
        part.copy_from_slice(&value.to_le_bytes());
    }
    Some(bytes)
}

pub fn random_word() -> Option<u32> {
    let mut bytes = [0; 4];
    random::fill(&mut bytes, &mut source, &mut time)
        .then(|| u32::from_le_bytes(bytes))
}

pub fn call(address: u64, length: u64) -> u64 {
    random::call::<Pc>(address, length, &mut source, &mut time)
}
