/// Overwrites a secret with zeroes. The writes are volatile, so that they are
/// not left out although nothing reads the bytes afterwards.
pub fn wipe(bytes: &mut [u8]) {
    for byte in bytes {
        // SAFETY: The reference is valid for this write.
        unsafe { core::ptr::write_volatile(byte, 0) };
    }
    core::sync::atomic::compiler_fence(core::sync::atomic::Ordering::SeqCst);
}
