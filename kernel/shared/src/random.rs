//! Random numbers for programs, mixed from everything that a machine offers.

use core::sync::atomic::{AtomicU32, Ordering};

use crate::runtime::Target;
use crate::sha256::Sha256;

pub const MAX_LENGTH: usize = 256;

static COUNTER: AtomicU32 = AtomicU32::new(0);

/// Fills the output. `source` gives new random bytes, or nothing if the hardware does
/// not answer. `time` changes with every call, which helps if the source is weak.
pub fn fill(
    output: &mut [u8],
    source: &mut dyn FnMut() -> Option<[u8; 32]>,
    time: &mut dyn FnMut() -> u64,
) -> bool {
    for part in output.chunks_mut(32) {
        let Some(bytes) = source() else {
            return false;
        };
        let mut hash = Sha256::new();
        hash.update(&bytes);
        hash.update(&time().to_le_bytes());
        hash.update(&COUNTER.fetch_add(1, Ordering::Relaxed).to_le_bytes());
        part.copy_from_slice(&hash.finish()[..part.len()]);
    }
    true
}

/// The system call. Returns 1, or 0 if there are no random numbers.
pub fn call<T: Target>(
    address: u64,
    length: u64,
    source: &mut dyn FnMut() -> Option<[u8; 32]>,
    time: &mut dyn FnMut() -> u64,
) -> u64 {
    let mut bytes = [0; MAX_LENGTH];
    let Some(bytes) = usize::try_from(length)
        .ok()
        .and_then(|length| bytes.get_mut(..length))
    else {
        return 0;
    };
    (fill(bytes, source, time) && T::copy_to_user(address, bytes)).into()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_part_is_different_even_with_a_stuck_source() {
        let mut first = [0; 80];
        let mut second = [0; 80];
        assert!(fill(&mut first, &mut || Some([7; 32]), &mut || 1));
        assert!(fill(&mut second, &mut || Some([7; 32]), &mut || 1));
        assert_ne!(first, second);
        assert_ne!(first[..32], first[32..64]);
        assert_ne!(first[64..], [0; 16]);
        assert!(!fill(&mut first, &mut || None, &mut || 1));
    }
}
