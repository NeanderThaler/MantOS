//! Fixed-width records for the tablet-only raw SD image operation.

/// The caller confirms the exact card, not merely that a card is present.
#[repr(C, align(8))]
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct SdFlashConfirmation {
    pub serial: u32,
    pub reserved: u32,
    pub sectors: u64,
}

impl SdFlashConfirmation {
    pub const fn new(serial: u32, sectors: u64) -> Self {
        Self {
            serial,
            reserved: 0,
            sectors,
        }
    }

    pub fn from_bytes(bytes: &[u8]) -> Option<Self> {
        if bytes.len() != 16 {
            return None;
        }
        Some(Self {
            serial: u32::from_ne_bytes(bytes[0..4].try_into().ok()?),
            reserved: u32::from_ne_bytes(bytes[4..8].try_into().ok()?),
            sectors: u64::from_ne_bytes(bytes[8..16].try_into().ok()?),
        })
    }
}

/// Image identity and the SHA-256 reported before any sector is written.
#[repr(C, align(8))]
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct SdFlashReport {
    pub length: u64,
    pub sectors: u64,
    pub digest: [u8; 32],
}

impl SdFlashReport {
    pub const fn empty() -> Self {
        Self {
            length: 0,
            sectors: 0,
            digest: [0; 32],
        }
    }

    pub fn as_bytes(&self) -> &[u8] {
        // SAFETY: `SdFlashReport` is repr(C), and its fields fill all 48 bytes.
        unsafe {
            core::slice::from_raw_parts(
                (self as *const Self).cast::<u8>(),
                core::mem::size_of::<Self>(),
            )
        }
    }
}

const _: () = assert!(core::mem::size_of::<SdFlashConfirmation>() == 16);
const _: () = assert!(core::mem::size_of::<SdFlashReport>() == 48);
