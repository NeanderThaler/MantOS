//! Random numbers from the processor.

use core::arch::x86_64::{__cpuid, _rdtsc};

use mantos_core::random;

use crate::process::Pc;

fn time() -> u64 {
    unsafe { _rdtsc() }
}

/// A number from the processor, if it has the instruction and it succeeds.
fn hardware_word() -> Option<u64> {
    if __cpuid(1).ecx & 1 << 30 == 0 {
        return None;
    }
    // The generator can be empty for a moment.
    (0..10).find_map(|_| {
        let value: u64;
        let valid: u8;
        // SAFETY: The processor has the instruction. It only changes its
        // outputs and the flags.
        unsafe {
            core::arch::asm!("rdrand {value}", "setc {valid}",
                value = out(reg) value, valid = out(reg_byte) valid,
                options(nomem, nostack));
        }
        (valid != 0).then_some(value)
    })
}

/// Random bytes that are good enough for secret keys, or nothing.
#[cfg(qca_firmware)]
pub fn hardware_bytes(output: &mut [u8]) -> bool {
    for part in output.chunks_mut(32) {
        let Some(bytes) = hardware() else {
            return false;
        };
        part.copy_from_slice(&bytes[..part.len()]);
    }
    true
}

fn hardware() -> Option<[u8; 32]> {
    let mut bytes = [0; 32];
    for part in bytes.chunks_exact_mut(8) {
        part.copy_from_slice(&hardware_word()?.to_le_bytes());
    }
    Some(bytes)
}

/// Without the generator only the time differs from call to call. This is
/// enough for a salt, but not for secret keys.
fn source() -> Option<[u8; 32]> {
    hardware().or_else(|| {
        let mut bytes = [0; 32];
        for part in bytes.chunks_exact_mut(8) {
            part.copy_from_slice(&time().to_le_bytes());
        }
        Some(bytes)
    })
}

pub fn random_word() -> Option<u32> {
    let mut bytes = [0; 4];
    random::fill(&mut bytes, &mut source, &mut time)
        .then(|| u32::from_le_bytes(bytes))
}

/// The system call. With `hardware_only` it fails instead of using the time.
pub fn call(address: u64, length: u64, hardware_only: u64) -> u64 {
    let mut chosen = if hardware_only != 0 { hardware } else { source };
    random::call::<Pc>(address, length, &mut chosen, &mut time)
}
