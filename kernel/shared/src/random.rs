//! Mix hardware entropy with time and a counter before returning random bytes.

use core::sync::atomic::{AtomicU32, Ordering};
use crate::password::Sha256;

static COUNTER: AtomicU32 = AtomicU32::new(0);

pub fn fill(output: &mut [u8], source: impl FnOnce(&mut [u8]) -> bool, mut time: impl FnMut() -> u64) -> bool {
    if output.len() > 256 { return false; }
    if output.is_empty() { return true; }
    output.fill(0);
    let mut entropy = [0u8; 32];
    if !source(&mut entropy) { return false; }
    let mut digest = [0u8; 32];
    for (index, chunk) in output.chunks_mut(32).enumerate() {
        let mut hash = Sha256::new();
        hash.update(b"MantOS random v1");
        hash.update(if index == 0 { &entropy } else { &digest });
        hash.update(&time().to_le_bytes());
        hash.update(&COUNTER.fetch_add(1, Ordering::Relaxed).to_le_bytes());
        hash.finish(&mut digest);
        chunk.copy_from_slice(&digest[..chunk.len()]);
    }
    true
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mixes_sources_and_rejects_large_buffers() {
        let mut a = [0u8; 16];
        let mut b = [0u8; 16];
        assert!(fill(&mut a, |out| { out.fill(0x11); true }, || 1));
        assert!(!fill(&mut b, |_| false, || 1));
        assert_ne!(a, b);
        let mut long = [0u8; 64];
        assert!(fill(&mut long, |out| { out.fill(0x22); true }, || 2));
        assert!(long[32..].iter().any(|byte| *byte != 0x22));
        assert!(!fill(&mut [0u8; 257], |_| true, || 0));
    }
}
