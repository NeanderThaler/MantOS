//! Transmit descriptor encoding for the basic station use case.

use crate::{write_u32, MAX_TX_PACKET_LEN, TX_DESCRIPTOR_LEN};

/// The frame classes needed for initial station management and EAPOL.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum TxKind {
    /// Non-QoS management frame, using the hardware management queue.
    Management,
    /// Non-QoS EAPOL data frame, using the best-effort queue.
    Eapol,
    /// Non-QoS data with a caller-supplied CCMP header, encrypted by hardware.
    Ccmp,
}

/// Parameters for one unfragmented, unencrypted, non-QoS frame.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct TxParams {
    pub kind: TxKind,
    /// Legacy 2.4 GHz rate code; the valid range is `0x00..=0x0b`.
    pub rate: u8,
    /// 802.11 sequence number; only the low twelve bits are representable.
    pub sequence: u16,
    /// Firmware rate-table identifier. The codec does not choose this value.
    pub rate_id: u8,
    /// Hardware station/MAC identifier. The codec does not choose this value.
    pub mac_id: u8,
    /// Set for a broadcast or multicast destination (descriptor BMC bit).
    pub group_address: bool,
}

/// Errors which prevent a complete transmit buffer from being encoded.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum TxError {
    FrameTooLarge,
    BufferTooSmall,
    SequenceOverflow,
    RateOverflow,
    RateIdOverflow,
    MacIdOverflow,
    LengthOverflow,
}

/// Encodes a 32-byte descriptor followed by one frame into `output`.
///
/// The returned value is the total number of bytes written. Validation happens
/// before any output byte is changed. The descriptor uses a fixed legacy-rate,
/// 20 MHz, no-aggregation profile; `rate_id` and `mac_id` must come from the
/// initialized firmware/rate-table configuration.
pub fn encode_packet(frame: &[u8], params: TxParams, output: &mut [u8]) -> Result<usize, TxError> {
    if frame.len() > MAX_TX_PACKET_LEN {
        return Err(TxError::FrameTooLarge);
    }
    if params.sequence > 0x0fff {
        return Err(TxError::SequenceOverflow);
    }
    if params.rate > 0x0b {
        return Err(TxError::RateOverflow);
    }
    if params.rate_id > 0x0f {
        return Err(TxError::RateIdOverflow);
    }
    if params.mac_id > 0x1f {
        return Err(TxError::MacIdOverflow);
    }

    let needed = TX_DESCRIPTOR_LEN
        .checked_add(frame.len())
        .ok_or(TxError::LengthOverflow)?;
    if output.len() < needed {
        return Err(TxError::BufferTooSmall);
    }

    let queue = match params.kind {
        TxKind::Management => 0x12u32,
        TxKind::Eapol | TxKind::Ccmp => 0x00u32,
    };

    let mut descriptor = [0u8; TX_DESCRIPTOR_LEN];
    let mut word0 = frame.len() as u32
        | ((TX_DESCRIPTOR_LEN as u32) << 16)
        | (1u32 << 26) // last segment
        | (1u32 << 27) // first segment
        | (1u32 << 31); // device owns descriptor
    if params.group_address {
        word0 |= 1u32 << 24;
    }

    let word1 = params.mac_id as u32
        | (1u32 << 6) // break aggregation
        | (queue << 8)
        | ((params.rate_id as u32) << 16)
        | if params.kind == TxKind::Ccmp { 3 << 22 } else { 0 };
    let word3 = (params.sequence as u32) << 16;
    let word4 = 1u32 << 8; // use the selected rate
    let word5 = params.rate as u32 | (0x1fu32 << 8) | (0x0fu32 << 13);

    write_u32(&mut descriptor, 0, word0);
    write_u32(&mut descriptor, 4, word1);
    write_u32(&mut descriptor, 12, word3);
    write_u32(&mut descriptor, 16, word4);
    write_u32(&mut descriptor, 20, word5);

    let checksum = descriptor_checksum(&descriptor);
    write_u32(&mut descriptor, 28, checksum as u32);

    output[..TX_DESCRIPTOR_LEN].copy_from_slice(&descriptor);
    output[TX_DESCRIPTOR_LEN..needed].copy_from_slice(frame);
    Ok(needed)
}

fn descriptor_checksum(descriptor: &[u8; TX_DESCRIPTOR_LEN]) -> u16 {
    let mut checksum = 0u16;
    let mut index = 0;
    while index < TX_DESCRIPTOR_LEN {
        let word = u16::from_le_bytes([descriptor[index], descriptor[index + 1]]);
        checksum ^= word;
        index += 2;
    }
    checksum
}
