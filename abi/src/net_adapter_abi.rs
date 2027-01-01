//! The copy-based network adapter call used by a module.
//!
//! The kernel owns the adapter and the IP stack. A module copies complete
//! Ethernet frames to and from its own memory; no user pointer is retained.

pub const NET_ADAPTER_VERSION: u32 = 1;
pub const NET_ADAPTER_ATTACH: u32 = 1;
pub const NET_ADAPTER_LINK: u32 = 2;
pub const NET_ADAPTER_DELIVER: u32 = 3;
pub const NET_ADAPTER_TAKE: u32 = 4;
pub const NET_ADAPTER_DETACH: u32 = 5;

pub const NET_ADAPTER_DOWN: u32 = 0;
pub const NET_ADAPTER_UP: u32 = 1;

pub const NET_ADAPTER_MAX_FRAME: usize = 1514;
pub const NET_ADAPTER_MAX_FRAMES: usize = 8;
pub const NET_ADAPTER_LENGTH_BYTES: usize = 2;
pub const NET_ADAPTER_MAX_BATCH: usize =
    NET_ADAPTER_MAX_FRAMES * (NET_ADAPTER_LENGTH_BYTES + NET_ADAPTER_MAX_FRAME);

pub const NET_ADAPTER_INVALID: i64 = -1;
pub const NET_ADAPTER_NOT_YOURS: i64 = -2;
pub const NET_ADAPTER_BUSY: i64 = -3;
pub const NET_ADAPTER_NO_ADAPTER: i64 = -4;
pub const NET_ADAPTER_UNAVAILABLE: i64 = -9;

/// The request is 40 bytes on both targets. Reserved fields must be zero.
#[repr(C, align(8))]
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct NetAdapterRequest {
    pub version: u32,
    pub operation: u32,
    /// The source MAC address for [`NET_ADAPTER_ATTACH`].
    pub mac: [u8; 6],
    pub reserved0: [u8; 2],
    /// 0 for down and 1 for up for [`NET_ADAPTER_LINK`].
    pub link: u32,
    pub reserved1: u32,
    /// Memory of the caller for deliver and take.
    pub buffer: u64,
    /// The batch capacity or byte length for deliver and take.
    pub length: u64,
}

const _: () = assert!(core::mem::size_of::<NetAdapterRequest>() == 40);

/// Whether a MAC address can be the source of an Ethernet frame.
pub fn valid_mac(mac: [u8; 6]) -> bool {
    mac != [0; 6] && mac != [0xff; 6] && mac[0] & 1 == 0
}

/// Validates the version, reserved fields and operation-specific request fields.
pub fn valid_request(request: &NetAdapterRequest) -> bool {
    if request.version != NET_ADAPTER_VERSION
        || request.reserved0 != [0; 2]
        || request.reserved1 != 0
    {
        return false;
    }
    match request.operation {
        NET_ADAPTER_ATTACH => {
            request.link == 0
                && request.buffer == 0
                && request.length == 0
                && valid_mac(request.mac)
        }
        NET_ADAPTER_LINK => {
            request.mac == [0; 6]
                && request.buffer == 0
                && request.length == 0
                && request.link <= NET_ADAPTER_UP
        }
        NET_ADAPTER_DELIVER | NET_ADAPTER_TAKE => {
            request.mac == [0; 6]
                && request.link == 0
                && request.buffer != 0
                && request.length > 0
                && request.length <= NET_ADAPTER_MAX_BATCH as u64
        }
        NET_ADAPTER_DETACH => {
            request.mac == [0; 6] && request.link == 0 && request.buffer == 0 && request.length == 0
        }
        _ => false,
    }
}

/// Validates a complete batch and returns its frame count.
///
/// Each frame is a little-endian `u16` length followed by that many bytes.
/// The whole input is checked before the kernel delivers any of it.
pub fn batch_frames(bytes: &[u8]) -> Option<usize> {
    if bytes.is_empty() {
        return None;
    }
    let mut offset = 0;
    let mut count = 0;
    while offset < bytes.len() {
        if count == NET_ADAPTER_MAX_FRAMES || bytes.len() - offset < NET_ADAPTER_LENGTH_BYTES {
            return None;
        }
        let length = usize::from(u16::from_le_bytes([bytes[offset], bytes[offset + 1]]));
        offset += NET_ADAPTER_LENGTH_BYTES;
        if !(14..=NET_ADAPTER_MAX_FRAME).contains(&length) || length > bytes.len() - offset {
            return None;
        }
        offset += length;
        count += 1;
    }
    Some(count)
}

/// Encodes one frame for a take buffer, returning the encoded byte count.
pub fn encode_frame(output: &mut [u8], frame: &[u8]) -> Option<usize> {
    if !(14..=NET_ADAPTER_MAX_FRAME).contains(&frame.len()) {
        return None;
    }
    let length = NET_ADAPTER_LENGTH_BYTES.checked_add(frame.len())?;
    if output.len() < length {
        return None;
    }
    let length16 = u16::try_from(frame.len()).ok()?;
    output[..2].copy_from_slice(&length16.to_le_bytes());
    output[2..length].copy_from_slice(frame);
    Some(length)
}

#[cfg(test)]
mod tests {
    extern crate std;

    use super::*;
    use std::vec;
    use std::vec::Vec;

    fn frame(length: usize) -> Vec<u8> {
        vec![0x42; length]
    }

    fn batch(lengths: &[usize]) -> Vec<u8> {
        let mut bytes = Vec::new();
        for length in lengths {
            bytes.extend_from_slice(&(*length as u16).to_le_bytes());
            bytes.extend_from_slice(&frame(*length));
        }
        bytes
    }

    #[test]
    fn request_has_a_stable_layout() {
        assert_eq!(size_of::<NetAdapterRequest>(), 40);
        assert_eq!(align_of::<NetAdapterRequest>(), 8);
        assert_eq!(size_of::<NetAdapterRequest>(), 5 * size_of::<u64>());
    }

    #[test]
    fn mac_address_must_be_unicast_and_nonzero() {
        assert!(valid_mac([0x02, 0, 0, 0, 0, 1]));
        assert!(!valid_mac([0; 6]));
        assert!(!valid_mac([0xff; 6]));
        assert!(!valid_mac([1, 0, 0, 0, 0, 1]));
    }

    #[test]
    fn requests_reject_wrong_versions_reserved_fields_and_operation_fields() {
        let attach = NetAdapterRequest {
            version: NET_ADAPTER_VERSION,
            operation: NET_ADAPTER_ATTACH,
            mac: [2, 0, 0, 0, 0, 1],
            ..NetAdapterRequest::default()
        };
        assert!(valid_request(&attach));
        assert!(!valid_request(&NetAdapterRequest {
            version: NET_ADAPTER_VERSION + 1,
            ..attach
        }));
        assert!(!valid_request(&NetAdapterRequest {
            reserved1: 1,
            ..attach
        }));
        assert!(!valid_request(&NetAdapterRequest {
            operation: NET_ADAPTER_LINK,
            ..attach
        }));
        assert!(!valid_request(&NetAdapterRequest {
            version: NET_ADAPTER_VERSION,
            operation: NET_ADAPTER_DELIVER,
            mac: [2, 0, 0, 0, 0, 1],
            buffer: 0x1000,
            length: 16,
            ..NetAdapterRequest::default()
        }));
        assert!(valid_request(&NetAdapterRequest {
            version: NET_ADAPTER_VERSION,
            operation: NET_ADAPTER_TAKE,
            buffer: 0x1000,
            length: NET_ADAPTER_MAX_BATCH as u64,
            ..NetAdapterRequest::default()
        }));
        assert!(!valid_request(&NetAdapterRequest {
            version: NET_ADAPTER_VERSION,
            operation: NET_ADAPTER_TAKE,
            buffer: 0x1000,
            length: NET_ADAPTER_MAX_BATCH as u64 + 1,
            ..NetAdapterRequest::default()
        }));
    }

    #[test]
    fn batches_are_bounded_and_fully_validated() {
        assert_eq!(batch_frames(&batch(&[14, 1514])), Some(2));
        assert_eq!(batch_frames(&batch(&[14; 8])), Some(8));
        let maximum = batch(&[1514; 8]);
        assert_eq!(maximum.len(), NET_ADAPTER_MAX_BATCH);
        assert_eq!(batch_frames(&maximum), Some(8));
        assert_eq!(batch_frames(&batch(&[14; 9])), None);
        assert_eq!(batch_frames(&[]), None);
        assert_eq!(batch_frames(&[14]), None);
        assert_eq!(batch_frames(&[13, 0]), None);
        assert_eq!(batch_frames(&[15, 0x06]), None);
        assert_eq!(batch_frames(&[14, 0, 1, 2]), None);
        let mut trailing = batch(&[14]);
        trailing.push(0);
        assert_eq!(batch_frames(&trailing), None);
    }

    #[test]
    fn encoding_checks_frame_and_output_limits() {
        let source = frame(14);
        let mut output = [0; 16];
        assert_eq!(encode_frame(&mut output, &source), Some(16));
        assert_eq!(&output[..2], &[14, 0]);
        assert_eq!(&output[2..], &source);
        assert_eq!(encode_frame(&mut output[..15], &source), None);
        assert_eq!(encode_frame(&mut output, &frame(13)), None);
        assert_eq!(encode_frame(&mut output, &frame(1515)), None);
    }
}
