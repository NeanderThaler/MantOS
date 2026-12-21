//! Single-boot, append-only Ethernet checkpoints in zeroed RAM.
use crate::usb::Error;
use core::sync::atomic::{fence, Ordering};

pub const TRACE_SIZE: usize = 512;
const RECORD_SIZE: usize = 32;
const STAGES: u8 = 7;

#[no_mangle]
pub static mut MANTOS_TRACE: [u8; TRACE_SIZE] = [0; TRACE_SIZE];

pub struct Trace<'a> {
    bytes: &'a mut [u8; TRACE_SIZE],
    run_id: u32,
    next: u8,
    elapsed_us: u32,
}

#[cfg(target_arch = "arm")]
impl Trace<'static> {
    /// # Safety
    /// Call once after BSS is zeroed. No other code may access MANTOS_TRACE
    /// while this writer is live, including interrupt handlers.
    pub unsafe fn new(run_id: u32) -> Self {
        Self::with_buffer(run_id, unsafe {
            &mut *core::ptr::addr_of_mut!(MANTOS_TRACE)
        })
    }
}

impl<'a> Trace<'a> {
    fn with_buffer(run_id: u32, bytes: &'a mut [u8; TRACE_SIZE]) -> Self {
        Self {
            bytes,
            run_id,
            next: 0,
            elapsed_us: 0,
        }
    }

    /// Invalid requests and calls after termination leave the trace unchanged.
    pub fn record(
        &mut self,
        stage: u8,
        error: Option<Error>,
        elapsed_us: u32,
        detail: u32,
    ) -> bool {
        if self.run_id == 0
            || stage != self.next
            || stage >= STAGES
            || elapsed_us < self.elapsed_us
            || elapsed_us >= 12_000_000
        {
            return false;
        }

        let mut record = [0u8; RECORD_SIZE];
        record[..4].copy_from_slice(b"MTLG");
        record[4] = 1;
        record[5] = stage;
        record[6] = if error.is_some() { 2 } else { 1 };
        record[7] = error.map_or(0xff, |e| e as u8);
        record[8..12].copy_from_slice(&self.run_id.to_le_bytes());
        record[12..16].copy_from_slice(&(stage as u32).to_le_bytes());
        record[16..20].copy_from_slice(&elapsed_us.to_le_bytes());
        record[20..24].copy_from_slice(&detail.to_le_bytes());
        let crc = crc32(&record[..28]);
        record[28..].copy_from_slice(&crc.to_le_bytes());

        let start = stage as usize * RECORD_SIZE;
        let slot = &mut self.bytes[start..start + RECORD_SIZE];
        for i in 4..RECORD_SIZE {
            unsafe { core::ptr::write_volatile(&mut slot[i], record[i]) };
        }
        // A partially published magic cannot match in a fresh zeroed slot.
        fence(Ordering::Release);
        for i in 0..4 {
            unsafe { core::ptr::write_volatile(&mut slot[i], record[i]) };
        }
        self.next = if error.is_some() { STAGES } else { stage + 1 };
        self.elapsed_us = elapsed_us;
        true
    }
}

fn crc32(bytes: &[u8]) -> u32 {
    let mut crc = !0u32;
    for &byte in bytes {
        crc ^= byte as u32;
        for _ in 0..8 {
            crc = (crc >> 1) ^ if crc & 1 != 0 { 0xedb8_8320 } else { 0 };
        }
    }
    !crc
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn error_matches_zlib_vector_and_stops() {
        let mut bytes = [0; TRACE_SIZE];
        let mut trace = Trace::with_buffer(0x1234_5678, &mut bytes);
        assert!(trace.record(0, None, 0, 0));
        assert!(trace.record(1, Some(Error::Link), 11_999_999, 0x89ab_cdef));
        assert!(!trace.record(2, None, 11_999_999, 0));
        assert_eq!(&bytes[..8], b"MTLG\x01\x00\x01\xff");
        assert_eq!(
            &bytes[32..64],
            &[
                0x4d, 0x54, 0x4c, 0x47, 0x01, 0x01, 0x02, 0x07, 0x78, 0x56, 0x34, 0x12, 0x01, 0x00,
                0x00, 0x00, 0xff, 0x1a, 0xb7, 0x00, 0xef, 0xcd, 0xab, 0x89, 0x00, 0x00, 0x00, 0x00,
                0x8a, 0xbc, 0x15, 0x43,
            ]
        );
        assert!(bytes[64..].iter().all(|&b| b == 0));
    }

    #[test]
    fn rejects_invalid_inputs_without_advancing_or_overwriting() {
        let mut bytes = [0; TRACE_SIZE];
        assert!(!Trace::with_buffer(0, &mut bytes).record(0, None, 0, 0));
        assert_eq!(bytes, [0; TRACE_SIZE]);
        let mut trace = Trace::with_buffer(1, &mut bytes);
        assert!(!trace.record(1, None, 0, 0));
        assert!(trace.record(0, None, 5, 0));
        let before = *trace.bytes;
        assert!(!trace.record(0, Some(Error::Timeout), 6, 1));
        assert!(!trace.record(1, None, 4, 0));
        assert!(!trace.record(1, None, 12_000_000, 0));
        assert!(!trace.record(255, None, u32::MAX, 0));
        assert_eq!(*trace.bytes, before);
        assert!(trace.record(1, None, 5, 0));
    }

    #[test]
    fn seven_successes_never_wrap() {
        let mut bytes = [0; TRACE_SIZE];
        let mut trace = Trace::with_buffer(1, &mut bytes);
        for stage in 0..7 {
            assert!(trace.record(stage, None, stage as u32, 0));
        }
        let before = *trace.bytes;
        assert!(!trace.record(7, None, 7, 0));
        assert!(!trace.record(0, None, 8, 0));
        assert_eq!(bytes, before);
        assert!(bytes[224..].iter().all(|&b| b == 0));
    }
}
