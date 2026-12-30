//! Random numbers: from the generator in the BCM2835, or on the tablet from the clock.

use mantos_core::random;

use crate::platform::now;
use crate::process::Pi;

#[cfg(not(feature = "tab"))]
pub use generator::start;
use generator::word;

#[cfg(not(feature = "tab"))]
mod generator {
    use core::ptr::{read_volatile, write_volatile};

    use super::now;

    const CONTROL: *mut u32 = 0x2010_4000 as *mut u32;
    const STATUS: *mut u32 = 0x2010_4004 as *mut u32;
    const DATA: *const u32 = 0x2010_4008 as *const u32;
    const ENABLE: u32 = 1;
    /// The first numbers are not random enough, so the hardware leaves out this many.
    const WARM_UP: u32 = 0x4_0000;
    const WAIT_US: u32 = 1000;

    /// Starts the generator. It stays on, because it needs a while for its first numbers.
    ///
    /// # Safety
    /// Call once, before programs run.
    pub unsafe fn start() {
        write_volatile(STATUS, WARM_UP);
        write_volatile(CONTROL, ENABLE);
    }

    pub fn word() -> Option<u32> {
        let start = now();
        // The upper byte counts the numbers that are ready.
        while unsafe { read_volatile(STATUS) } >> 24 == 0 {
            if now().wrapping_sub(start) > WAIT_US {
                return None;
            }
        }
        Some(unsafe { read_volatile(DATA) })
    }
}

/// Without a known generator only the time differs from call to call. This is
/// enough for a salt or the numbers of a connection, but not for secret keys.
#[cfg(feature = "tab")]
mod generator {
    pub fn word() -> Option<u32> {
        Some(super::now())
    }
}

fn source() -> Option<[u8; 32]> {
    let mut bytes = [0; 32];
    for part in bytes.chunks_exact_mut(4) {
        part.copy_from_slice(&word()?.to_le_bytes());
    }
    Some(bytes)
}

pub fn random_word() -> Option<u32> {
    let mut bytes = [0; 4];
    random::fill(&mut bytes, &mut source, &mut || now().into())
        .then(|| u32::from_le_bytes(bytes))
}

#[cfg(rtl8188cus_wpa)]
pub(crate) fn wifi_nonce() -> Option<[u8; 32]> {
    let mut nonce = [0; 32];
    random::fill(&mut nonce, &mut source, &mut || now().into()).then_some(nonce)
}

/// The system call. With `hardware_only` it fails instead of using the time.
pub fn call(address: u64, length: u64, hardware_only: u64) -> u64 {
    // The source of the Pi is its generator; the tablet only has the time.
    let mut chosen = if hardware_only != 0 && cfg!(feature = "tab") {
        || None
    } else {
        source
    };
    random::call::<Pi>(address, length, &mut chosen, &mut || now().into())
}
