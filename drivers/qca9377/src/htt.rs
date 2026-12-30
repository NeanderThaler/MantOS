//! Hardware-independent HTT 3.44 protocol building blocks.
//!
//! The packed layouts and flag bits follow the AVM ath10k HTT driver. All
//! parsers borrow their input and all builders write into caller-provided
//! buffers; no allocation or host operating-system service is required.

pub const VERSION_REQUEST: [u8; 4] = [0, 0, 0, 0];
pub const VERSION_RESPONSE: u8 = 0;

pub const HTT_H2T_MSG_TYPE_TX_FRM: u8 = 1;
pub const HTT_H2T_MSG_TYPE_RX_RING_CFG: u8 = 2;
pub const HTT_H2T_MSG_TYPE_AGGR_CFG: u8 = 5;

// These wire IDs are shared by the reference operation-specific T2H tables.
pub const HTT_T2H_MSG_TYPE_RX_IND: u8 = 1;
pub const HTT_T2H_MSG_TYPE_PEER_MAP: u8 = 3;
pub const HTT_T2H_MSG_TYPE_PEER_UNMAP: u8 = 4;
pub const HTT_T2H_MSG_TYPE_TX_COMPL_IND: u8 = 7;
pub const HTT_T2H_MSG_TYPE_SEC_IND: u8 = 11;

pub const HTT_INVALID_PEERID: u32 = 0xffff;
pub const SECURITY_AES_CCMP: u8 = 6;
pub const NON_QOS_TID: u8 = 16;
pub const MPDU_OK: u8 = 1;

pub const TX_DESC_LEN: usize = 15;
pub const TX_FRAME_PREFIX_LEN: usize = 1 + TX_DESC_LEN;

pub const RX_INDICATION_HDR_LEN: usize = 7;
pub const RX_PPDU_LEN: usize = 36;
pub const RX_PREFIX_LEN: usize = 4;
pub const FW_RX_DESC_HL_LEN: usize = 4;
pub const HL_RX_INFO_LEN: usize = 4;
pub const RX_FIXED_HEADER_LEN: usize = 1 + RX_INDICATION_HDR_LEN + RX_PPDU_LEN
    + RX_PREFIX_LEN
    + FW_RX_DESC_HL_LEN;

pub const RX_RING_LEN: u16 = 128;
pub const RX_RING_BUFSIZE: u16 = 2048;
pub const RX_RING_FLAGS: u16 = 0x0c02;
pub const RX_RING_CFG_LEN: usize = 40;
pub const AGGR_CFG_LEN: usize = 3;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Version {
    pub major: u8,
    pub minor: u8,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Error {
    TruncatedResponse,
    UnexpectedMessage(u8),
    UnsupportedVersion { major: u8, minor: u8 },
    TruncatedMessage,
    InvalidLength,
    BufferTooSmall,
    InvalidValue,
}

/// Parses a target-to-host version confirmation and accepts the HTT major
/// versions supported by ath10k. This does not select a firmware WMI dialect.
pub fn parse_version_response(message: &[u8]) -> Result<Version, Error> {
    if message.len() < 4 {
        return Err(Error::TruncatedResponse);
    }
    if message[0] != VERSION_RESPONSE {
        return Err(Error::UnexpectedMessage(message[0]));
    }
    let version = Version {
        minor: message[1],
        major: message[2],
    };
    if !matches!(version.major, 2 | 3) {
        return Err(Error::UnsupportedVersion {
            major: version.major,
            minor: version.minor,
        });
    }
    Ok(version)
}

fn get_u16(input: &[u8], offset: usize) -> u16 {
    u16::from_le_bytes([input[offset], input[offset + 1]])
}

fn get_u32(input: &[u8], offset: usize) -> u32 {
    u32::from_le_bytes([
        input[offset],
        input[offset + 1],
        input[offset + 2],
        input[offset + 3],
    ])
}

fn put_u16(output: &mut [u8], offset: usize, value: u16) {
    output[offset..offset + 2].copy_from_slice(&value.to_le_bytes());
}

fn put_u32(output: &mut [u8], offset: usize, value: u32) {
    output[offset..offset + 4].copy_from_slice(&value.to_le_bytes());
}

fn response_payload(message: &[u8], expected: u8) -> Result<&[u8], Error> {
    let Some((&message_type, payload)) = message.split_first() else {
        return Err(Error::TruncatedMessage);
    };
    if message_type != expected {
        return Err(Error::UnexpectedMessage(message_type));
    }
    Ok(payload)
}

fn fixed_payload(message: &[u8], expected: u8, length: usize) -> Result<&[u8], Error> {
    let payload = response_payload(message, expected)?;
    if payload.len() < length {
        return Err(Error::TruncatedMessage);
    }
    if payload.len() > length {
        return Err(Error::InvalidLength);
    }
    Ok(payload)
}

/// The packed 15-byte `htt_data_tx_desc` used by the HL TX path.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct TxDescriptor {
    pub flags0: u8,
    pub flags1: u16,
    pub len: u16,
    pub id: u16,
    pub frags_paddr: u32,
    pub peerid: u32,
}

/// Builds `TX_FRM || htt_data_tx_desc || MSDU` without alignment padding.
///
/// The descriptor length must describe exactly the supplied MSDU. The HL
/// reference path uses a zero fragment physical address and the invalid peer
/// ID; callers can supply those values explicitly in `descriptor`.
pub fn build_hl_tx_frame(
    output: &mut [u8],
    descriptor: TxDescriptor,
    msdu: &[u8],
) -> Result<usize, Error> {
    if msdu.len() > u16::MAX as usize || usize::from(descriptor.len) != msdu.len() {
        return Err(Error::InvalidLength);
    }
    let needed = TX_FRAME_PREFIX_LEN
        .checked_add(msdu.len())
        .ok_or(Error::InvalidLength)?;
    if output.len() < needed {
        return Err(Error::BufferTooSmall);
    }

    output[0] = HTT_H2T_MSG_TYPE_TX_FRM;
    output[1] = descriptor.flags0;
    put_u16(output, 2, descriptor.flags1);
    put_u16(output, 4, descriptor.len);
    put_u16(output, 6, descriptor.id);
    put_u32(output, 8, descriptor.frags_paddr);
    put_u32(output, 12, descriptor.peerid);
    output[TX_FRAME_PREFIX_LEN..needed].copy_from_slice(msdu);
    Ok(needed)
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct FwRxDescHl {
    pub info0: u8,
    pub version: u8,
    pub len: u8,
    pub flags: u8,
}

/// The five little-endian words of `htt_hl_rx_desc`.
/// `pn_63_32` is the raw representation of the reference union.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct HlRxDesc {
    pub info: u32,
    pub pn_31_0: u32,
    pub pn_63_32: u32,
    pub pn_95_64: u32,
    pub pn_127_96: u32,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct MpduRange {
    pub mpdu_count: u8,
    pub mpdu_range_status: u8,
}

pub struct MpduRanges<'a> {
    input: &'a [u8],
}

impl Iterator for MpduRanges<'_> {
    type Item = MpduRange;

    fn next(&mut self) -> Option<Self::Item> {
        if self.input.len() < 4 {
            self.input = &[];
            return None;
        }
        let range = MpduRange {
            mpdu_count: self.input[0],
            mpdu_range_status: self.input[1],
        };
        self.input = &self.input[4..];
        Some(range)
    }
}

/// A parsed HL RX indication. `frame` starts at the reference offset
/// `1 + 7 + 36 + 4 + 4 + 4 * num_mpdu_ranges + fw_desc.len`.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct RxIndication<'a> {
    pub peer_id: u16,
    pub frame: &'a [u8],
    pub info0: u8,
    pub info1: u32,
    pub fw_desc: FwRxDescHl,
    pub rx_desc: HlRxDesc,
    pub mpdu_ranges: &'a [u8],
}

impl<'a> RxIndication<'a> {
    pub fn num_mpdu_ranges(&self) -> usize {
        ((self.info1 & 0xff00_0000) >> 24) as usize
    }

    pub fn extended_tid(&self) -> u8 {
        self.info0 & 0x1f
    }

    pub fn flush_valid(&self) -> bool {
        self.info0 & (1 << 5) != 0
    }

    pub fn release_valid(&self) -> bool {
        self.info0 & (1 << 6) != 0
    }

    pub fn ppdu_duration(&self) -> bool {
        self.info0 & (1 << 7) != 0
    }

    pub fn discard(&self) -> bool {
        self.fw_desc.info0 & 0x01 != 0
    }

    pub fn forward(&self) -> bool {
        self.fw_desc.info0 & 0x02 != 0
    }

    pub fn any_err(&self) -> bool {
        self.fw_desc.info0 & 0x04 != 0
    }

    pub fn dup_err(&self) -> bool {
        self.fw_desc.info0 & 0x08 != 0
    }

    pub fn inspect(&self) -> bool {
        self.fw_desc.info0 & 0x20 != 0
    }

    pub fn extension(&self) -> u8 {
        (self.fw_desc.info0 >> 6) & 0x03
    }

    pub fn first_msdu(&self) -> bool {
        self.fw_desc.flags & 0x01 != 0
    }

    pub fn last_msdu(&self) -> bool {
        self.fw_desc.flags & 0x02 != 0
    }

    pub fn encrypted(&self) -> bool {
        self.rx_desc.info & 0x0000_1000 != 0
    }

    pub fn channel_info_present(&self) -> bool {
        self.rx_desc.info & 0x0000_2000 != 0
    }

    pub fn multicast_broadcast(&self) -> bool {
        self.rx_desc.info & 0x0001_0000 != 0
    }

    pub fn sequence_number(&self) -> u16 {
        (self.rx_desc.info & 0x0000_0fff) as u16
    }

    pub fn key_id_octets(&self) -> u8 {
        ((self.rx_desc.info & 0x01fe_0000) >> 17) as u8
    }

    /// Qualcomm qcacld-2.0 HL layout, not the pinned ath10k interpretation.
    /// No claim about cryptographic status or the meaning of this byte.
    pub(crate) fn qcacld_key_metadata(&self) -> (bool, u8) {
        (self.rx_desc.info & (1 << 17) != 0,
         ((self.rx_desc.info & 0x03fc_0000) >> 18) as u8)
    }

    /// The low 48 bits of the HL packet-number words, present on the first MSDU.
    pub fn ccmp_pn(&self) -> Option<u64> {
        if !self.first_msdu() || !self.encrypted() || self.fw_desc.len < 12 {
            return None;
        }
        Some(u64::from(self.rx_desc.pn_31_0) | (u64::from(self.rx_desc.pn_63_32 & 0xffff) << 32))
    }

    pub fn ranges(&self) -> MpduRanges<'a> {
        MpduRanges {
            input: self.mpdu_ranges,
        }
    }
}

/// Parses an HL `RX_IND`, including its response header.
///
/// The four-byte HL firmware descriptor is followed by the MPDU ranges and
/// the HL RX descriptor, which is `fw_desc.len` bytes long: the information
/// word, and the packet number if the frame has one. The frame follows, as in
/// ath10k's HL RX path. No 802.11 frame-length validation is performed here.
pub fn parse_hl_rx_ind(message: &[u8]) -> Result<RxIndication<'_>, Error> {
    let payload = response_payload(message, HTT_T2H_MSG_TYPE_RX_IND)?;
    let fixed_payload_len = RX_FIXED_HEADER_LEN - 1;
    if payload.len() < fixed_payload_len {
        return Err(Error::TruncatedMessage);
    }

    let info0 = payload[0];
    let peer_id = get_u16(payload, 1);
    let info1 = get_u32(payload, 3);
    let fw_desc = FwRxDescHl {
        info0: payload[47],
        version: payload[48],
        len: payload[49],
        flags: payload[50],
    };
    let desc_len = usize::from(fw_desc.len);
    if desc_len < HL_RX_INFO_LEN {
        return Err(Error::InvalidLength);
    }

    let num_ranges = ((info1 & 0xff00_0000) >> 24) as usize;
    let ranges_start = fixed_payload_len;
    let ranges_len = num_ranges
        .checked_mul(4)
        .ok_or(Error::InvalidLength)?;
    let ranges_end = ranges_start
        .checked_add(ranges_len)
        .ok_or(Error::InvalidLength)?;
    if payload.len() < ranges_end {
        return Err(Error::TruncatedMessage);
    }
    let frame_start = ranges_end
        .checked_add(desc_len)
        .ok_or(Error::InvalidLength)?;
    if frame_start >= payload.len() {
        return Err(Error::TruncatedMessage);
    }

    let desc = &payload[ranges_end..frame_start];
    let word = |at: usize| if at + 4 <= desc.len() { get_u32(desc, at) } else { 0 };
    let rx_desc = HlRxDesc {
        info: word(0),
        pn_31_0: word(4),
        pn_63_32: word(8),
        pn_95_64: word(12),
        pn_127_96: word(16),
    };
    Ok(RxIndication {
        peer_id,
        frame: &payload[frame_start..],
        info0,
        info1,
        fw_desc,
        rx_desc,
        mpdu_ranges: &payload[ranges_start..ranges_end],
    })
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct PeerMap {
    pub vdev_id: u8,
    pub peer_id: u16,
    pub addr: [u8; 6],
}

pub fn parse_peer_map(message: &[u8]) -> Result<PeerMap, Error> {
    let payload = fixed_payload(message, HTT_T2H_MSG_TYPE_PEER_MAP, 11)?;
    let mut addr = [0; 6];
    addr.copy_from_slice(&payload[3..9]);
    Ok(PeerMap {
        vdev_id: payload[0],
        peer_id: get_u16(payload, 1),
        addr,
    })
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct PeerUnmap {
    pub peer_id: u16,
}

pub fn parse_peer_unmap(message: &[u8]) -> Result<PeerUnmap, Error> {
    let payload = fixed_payload(message, HTT_T2H_MSG_TYPE_PEER_UNMAP, 3)?;
    Ok(PeerUnmap {
        peer_id: get_u16(payload, 1),
    })
}

pub const SECURITY_TYPE_MASK: u8 = 0x7f;
pub const SECURITY_IS_UNICAST: u8 = 0x80;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct SecurityIndication {
    pub flags: u8,
    pub peer_id: u16,
    pub michael_key: [u8; 8],
    pub wapi_rsc: [u8; 16],
}

impl SecurityIndication {
    pub fn security_type(&self) -> u8 {
        self.flags & SECURITY_TYPE_MASK
    }

    pub fn is_unicast(&self) -> bool {
        self.flags & SECURITY_IS_UNICAST != 0
    }
}

pub fn parse_security_indication(message: &[u8]) -> Result<SecurityIndication, Error> {
    let payload = fixed_payload(message, HTT_T2H_MSG_TYPE_SEC_IND, 27)?;
    let mut michael_key = [0; 8];
    let mut wapi_rsc = [0; 16];
    michael_key.copy_from_slice(&payload[3..11]);
    wapi_rsc.copy_from_slice(&payload[11..27]);
    Ok(SecurityIndication {
        flags: payload[0],
        peer_id: get_u16(payload, 1),
        michael_key,
        wapi_rsc,
    })
}

pub struct MsduIds<'a> {
    input: &'a [u8],
}

impl Iterator for MsduIds<'_> {
    type Item = u16;

    fn next(&mut self) -> Option<Self::Item> {
        if self.input.len() < 2 {
            self.input = &[];
            return None;
        }
        let id = get_u16(self.input, 0);
        self.input = &self.input[2..];
        Some(id)
    }
}

/// The base `TX_COMPL_IND` layout. Bytes after the declared MSDU IDs are
/// retained as `remainder`: optional RSSI/PPDU layouts are firmware-specific.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct TxCompletion<'a> {
    pub flags: u8,
    pub num_msdus: u8,
    pub flags2: u8,
    pub remainder: &'a [u8],
    ids: &'a [u8],
}

impl<'a> TxCompletion<'a> {
    pub fn msdu_ids(&self) -> MsduIds<'a> {
        MsduIds { input: self.ids }
    }

    pub fn msdu_id(&self, index: usize) -> Option<u16> {
        let offset = index.checked_mul(2)?;
        let end = offset.checked_add(2)?;
        if end > self.ids.len() {
            return None;
        }
        Some(get_u16(self.ids, offset))
    }
}

pub fn parse_tx_completion(message: &[u8]) -> Result<TxCompletion<'_>, Error> {
    let payload = response_payload(message, HTT_T2H_MSG_TYPE_TX_COMPL_IND)?;
    if payload.len() < 3 {
        return Err(Error::TruncatedMessage);
    }
    let num_msdus = payload[1];
    let ids_len = usize::from(num_msdus)
        .checked_mul(2)
        .ok_or(Error::InvalidLength)?;
    let ids_end = 3usize
        .checked_add(ids_len)
        .ok_or(Error::InvalidLength)?;
    if payload.len() < ids_end {
        return Err(Error::TruncatedMessage);
    }
    Ok(TxCompletion {
        flags: payload[0],
        num_msdus,
        flags2: payload[2],
        remainder: &payload[ids_end..],
        ids: &payload[3..ids_end],
    })
}

/// Builds the single 32-bit HL RX ring configuration from ath10k.
/// The command is 40 bytes: one command byte, a three-byte setup header and
/// one 36-byte `htt_rx_ring_setup_ring32` with zeroed offsets.
pub fn build_hl_rx_ring_config(output: &mut [u8]) -> Result<usize, Error> {
    if output.len() < RX_RING_CFG_LEN {
        return Err(Error::BufferTooSmall);
    }
    output[..RX_RING_CFG_LEN].fill(0);
    output[0] = HTT_H2T_MSG_TYPE_RX_RING_CFG;
    output[1] = 1;
    put_u16(output, 12, RX_RING_LEN);
    put_u16(output, 14, RX_RING_BUFSIZE);
    put_u16(output, 16, RX_RING_FLAGS);
    Ok(RX_RING_CFG_LEN)
}

/// Builds the two-byte v1 aggregation configuration used by the HL ops table.
pub fn build_aggregation_config(
    output: &mut [u8],
    max_num_ampdu_subframes: u8,
    max_num_amsdu_subframes: u8,
) -> Result<usize, Error> {
    if max_num_ampdu_subframes == 0
        || max_num_ampdu_subframes > 64
        || max_num_amsdu_subframes == 0
        || max_num_amsdu_subframes > 31
    {
        return Err(Error::InvalidValue);
    }
    if output.len() < AGGR_CFG_LEN {
        return Err(Error::BufferTooSmall);
    }
    output[0] = HTT_H2T_MSG_TYPE_AGGR_CFG;
    output[1] = max_num_ampdu_subframes;
    output[2] = max_num_amsdu_subframes;
    Ok(AGGR_CFG_LEN)
}

#[cfg(test)]
mod tests {
    extern crate std;

    use super::*;
    use std::vec;
    use std::vec::Vec;

    #[test]
    fn version_request_is_one_zeroed_dword() {
        assert_eq!(VERSION_REQUEST, [0, 0, 0, 0]);
    }

    #[test]
    fn accepts_supported_htt_major_versions() {
        assert_eq!(
            parse_version_response(&[0, 4, 2, 0]).unwrap(),
            Version { major: 2, minor: 4 }
        );
        assert_eq!(
            parse_version_response(&[0, 1, 3, 0]).unwrap(),
            Version { major: 3, minor: 1 }
        );
    }

    #[test]
    fn rejects_malformed_or_unsupported_responses() {
        assert_eq!(
            parse_version_response(&[0, 2, 3]),
            Err(Error::TruncatedResponse)
        );
        assert_eq!(
            parse_version_response(&[1, 2, 3, 0]),
            Err(Error::UnexpectedMessage(1))
        );
        assert_eq!(
            parse_version_response(&[0, 1, 4, 0]),
            Err(Error::UnsupportedVersion { major: 4, minor: 1 })
        );
    }

    #[test]
    fn hl_tx_frame_uses_the_packed_little_endian_layout() {
        let msdu = [0xde, 0xad, 0xbe, 0xef];
        let descriptor = TxDescriptor {
            flags0: 0xa5,
            flags1: 0x1234,
            len: 4,
            id: 0x5678,
            frags_paddr: 0x89ab_cdef,
            peerid: 0x1020_3040,
        };
        let mut output = [0xcc; 64];
        let length = build_hl_tx_frame(&mut output, descriptor, &msdu).unwrap();
        assert_eq!(length, 20);
        assert_eq!(output[0], HTT_H2T_MSG_TYPE_TX_FRM);
        assert_eq!(output[1], 0xa5);
        assert_eq!(&output[2..4], &0x1234u16.to_le_bytes());
        assert_eq!(&output[4..6], &4u16.to_le_bytes());
        assert_eq!(&output[6..8], &0x5678u16.to_le_bytes());
        assert_eq!(&output[8..12], &0x89ab_cdefu32.to_le_bytes());
        assert_eq!(&output[12..16], &0x1020_3040u32.to_le_bytes());
        assert_eq!(&output[16..length], &msdu);
    }

    #[test]
    fn hl_tx_frame_rejects_bad_lengths_and_small_buffers() {
        let descriptor = TxDescriptor {
            flags0: 0,
            flags1: 0,
            len: 2,
            id: 0,
            frags_paddr: 0,
            peerid: HTT_INVALID_PEERID,
        };
        let mut output = [0; 16];
        assert_eq!(
            build_hl_tx_frame(&mut output, descriptor, &[1, 2]),
            Err(Error::BufferTooSmall)
        );
        assert_eq!(
            build_hl_tx_frame(&mut output, descriptor, &[1]),
            Err(Error::InvalidLength)
        );
        let too_large = vec![0; u16::MAX as usize + 1];
        assert_eq!(
            build_hl_tx_frame(&mut output, descriptor, &too_large),
            Err(Error::InvalidLength)
        );
    }

    fn rx_message(num_ranges: usize, fw_desc_len: u8, frame_len: usize) -> Vec<u8> {
        let ranges_len = num_ranges * 4;
        let frame_offset = RX_FIXED_HEADER_LEN + ranges_len + usize::from(fw_desc_len);
        let mut message = vec![0; frame_offset + frame_len];
        message[0] = HTT_T2H_MSG_TYPE_RX_IND;
        message[1] = 0xe5; // TID 5, flush, release and PPDU-duration flags.
        message[2..4].copy_from_slice(&0x1234u16.to_le_bytes());
        let info1 = ((num_ranges as u32) << 24) | 0x00ab_cdef;
        message[4..8].copy_from_slice(&info1.to_le_bytes());
        message[8] = 42; // PPDU combined RSSI.
        message[44..46].copy_from_slice(&20u16.to_le_bytes());
        message[48] = 0x2f; // discard/forward/error/dup/inspect/extension.
        message[49] = 1;
        message[50] = fw_desc_len;
        message[51] = 0x03; // first and last MSDU.
        for index in 0..num_ranges {
            let offset = RX_FIXED_HEADER_LEN + index * 4;
            message[offset] = (index + 1) as u8;
            message[offset + 1] = 1;
        }
        let desc = RX_FIXED_HEADER_LEN + ranges_len;
        message[desc..desc + 4].copy_from_slice(&0x0003_3abcu32.to_le_bytes());
        message[desc + 4..desc + 8].copy_from_slice(&0x1122_3344u32.to_le_bytes());
        message[desc + 8..desc + 12].copy_from_slice(&0x5566_7788u32.to_le_bytes());
        message[desc + 12..desc + 16].copy_from_slice(&0x99aa_bbccu32.to_le_bytes());
        message[desc + 16..desc + 20].copy_from_slice(&0xddee_ff00u32.to_le_bytes());
        for index in 0..frame_len {
            message[frame_offset + index] = (0x80 + index) as u8;
        }
        message
    }

    #[test]
    fn hl_rx_indication_parses_ranges_flags_and_frame() {
        let message = rx_message(2, 20, 4);
        let parsed = parse_hl_rx_ind(&message).unwrap();
        assert_eq!(parsed.peer_id, 0x1234);
        assert_eq!(parsed.frame, &[0x80, 0x81, 0x82, 0x83]);
        assert_eq!(parsed.num_mpdu_ranges(), 2);
        assert_eq!(parsed.extended_tid(), 5);
        assert!(parsed.flush_valid());
        assert!(parsed.release_valid());
        assert!(parsed.ppdu_duration());
        assert!(parsed.discard());
        assert!(parsed.forward());
        assert!(parsed.any_err());
        assert!(parsed.dup_err());
        assert!(parsed.inspect());
        assert_eq!(parsed.extension(), 0);
        assert!(parsed.first_msdu());
        assert!(parsed.last_msdu());
        assert!(parsed.encrypted());
        assert!(parsed.channel_info_present());
        assert!(parsed.multicast_broadcast());
        assert_eq!(parsed.sequence_number(), 0xabc);
        assert_eq!(parsed.key_id_octets(), 1);
        assert_eq!(parsed.rx_desc.pn_31_0, 0x1122_3344);
        let ranges: Vec<MpduRange> = parsed.ranges().collect();
        assert_eq!(ranges.len(), 2);
        assert_eq!(ranges[0].mpdu_count, 1);
        assert_eq!(ranges[1].mpdu_count, 2);
    }

    #[test]
    fn hl_rx_indication_honors_descriptor_extensions() {
        let message = rx_message(1, 28, 3);
        let parsed = parse_hl_rx_ind(&message).unwrap();
        assert_eq!(parsed.fw_desc.len, 28);
        assert_eq!(parsed.frame, &[0x80, 0x81, 0x82]);
        assert_eq!(parsed.mpdu_ranges.len(), 4);
    }

    #[test]
    fn hl_ccmp_pn_offsets_are_independent_of_descriptor_length() {
        for (length, channel) in [(12, false), (20, false), (20, true), (28, true)] {
            let mut message = rx_message(2, 28, 4);
            let desc = RX_FIXED_HEADER_LEN + 8;
            message[50] = length;
            message[desc..desc + 4].copy_from_slice(&(0x1000u32 | if channel { 0x2000 } else { 0 }).to_le_bytes());
            message.truncate(desc + usize::from(length));
            message.push(0xa5);
            let parsed = parse_hl_rx_ind(&message).unwrap();
            assert_eq!(parsed.channel_info_present(), channel);
            assert_eq!(parsed.ccmp_pn(), Some(0x7788_1122_3344));
            assert_eq!(parsed.frame, &[0xa5]);
            message[51] &= !1;
            assert_eq!(parse_hl_rx_ind(&message).unwrap().ccmp_pn(), None);
            message[51] |= 1;
            message[desc + 1] &= !0x10;
            assert_eq!(parse_hl_rx_ind(&message).unwrap().ccmp_pn(), None);
        }
    }

    #[test]
    fn qcacld_raw_key_byte_keeps_bit_25_and_excludes_fragment() {
        for (key, fragment) in [(0u8, false), (1, false), (2, false), (2, true), (0x80, false), (0xff, true)] {
            let mut bytes = rx_message(1, 20, 4);
            let info = 0x1000u32 | (u32::from(key) << 18) | (u32::from(fragment) << 17);
            let base = RX_FIXED_HEADER_LEN + 4;
            bytes[base..base + 4].copy_from_slice(&info.to_le_bytes());
            let rx = parse_hl_rx_ind(&bytes).unwrap();
            assert_eq!(rx.qcacld_key_metadata(), (fragment, key));
            assert_eq!(rx.key_id_octets(), (key << 1) | u8::from(fragment));
        }
    }

    #[test]
    fn hl_rx_indication_takes_a_descriptor_without_a_packet_number() {
        // As received for an unencrypted frame.
        let mut message = rx_message(1, 20, 4);
        message[50] = 4;
        let frame = RX_FIXED_HEADER_LEN + 4 + 4;
        message.truncate(frame);
        message.extend_from_slice(&[8, 2, 0, 0]);
        let parsed = parse_hl_rx_ind(&message).unwrap();
        assert_eq!(parsed.frame, &[8, 2, 0, 0]);
        assert_eq!(parsed.rx_desc.info, 0x0003_3abc);
        assert_eq!(parsed.rx_desc.pn_31_0, 0);
    }

    #[test]
    fn hl_rx_indication_rejects_truncation_and_bad_lengths() {
        let message = rx_message(2, 20, 4);
        assert_eq!(
            parse_hl_rx_ind(&message[..51]),
            Err(Error::TruncatedMessage)
        );
        let mut wrong_type = message.clone();
        wrong_type[0] = HTT_T2H_MSG_TYPE_PEER_MAP;
        assert_eq!(
            parse_hl_rx_ind(&wrong_type),
            Err(Error::UnexpectedMessage(HTT_T2H_MSG_TYPE_PEER_MAP))
        );
        let mut truncated_ranges = message.clone();
        truncated_ranges.truncate(56);
        assert_eq!(
            parse_hl_rx_ind(&truncated_ranges),
            Err(Error::TruncatedMessage)
        );
        let mut short_desc = rx_message(1, 20, 4);
        short_desc[50] = 3;
        assert_eq!(
            parse_hl_rx_ind(&short_desc),
            Err(Error::InvalidLength)
        );
        short_desc = rx_message(1, 20, 0);
        assert_eq!(
            parse_hl_rx_ind(&short_desc),
            Err(Error::TruncatedMessage)
        );
        let mut excessive_ranges = message.clone();
        excessive_ranges[4..8].copy_from_slice(&0xff00_0000u32.to_le_bytes());
        assert_eq!(
            parse_hl_rx_ind(&excessive_ranges),
            Err(Error::TruncatedMessage)
        );
    }

    #[test]
    fn peer_and_security_events_use_the_reference_payloads() {
        let mut map = [0; 12];
        map[0] = HTT_T2H_MSG_TYPE_PEER_MAP;
        map[1] = 7;
        map[2..4].copy_from_slice(&0x2345u16.to_le_bytes());
        map[4..10].copy_from_slice(&[2, 0, 0, 0, 0, 9]);
        map[10] = 0xaa;
        map[11] = 0xbb;
        assert_eq!(
            parse_peer_map(&map).unwrap(),
            PeerMap {
                vdev_id: 7,
                peer_id: 0x2345,
                addr: [2, 0, 0, 0, 0, 9],
            }
        );
        assert_eq!(parse_peer_map(&map[..11]), Err(Error::TruncatedMessage));
        let mut extra = [0; 13];
        extra[..12].copy_from_slice(&map);
        assert_eq!(parse_peer_map(&extra), Err(Error::InvalidLength));

        let unmap = [HTT_T2H_MSG_TYPE_PEER_UNMAP, 0, 0x45, 0x23];
        assert_eq!(parse_peer_unmap(&unmap).unwrap().peer_id, 0x2345);
        assert_eq!(
            parse_peer_unmap(&unmap[..3]),
            Err(Error::TruncatedMessage)
        );

        let mut security = [0; 28];
        security[0] = HTT_T2H_MSG_TYPE_SEC_IND;
        security[1] = SECURITY_IS_UNICAST | 6;
        security[2..4].copy_from_slice(&0x3456u16.to_le_bytes());
        for (index, byte) in security[4..12].iter_mut().enumerate() {
            *byte = index as u8 + 1;
        }
        for (index, byte) in security[12..28].iter_mut().enumerate() {
            *byte = index as u8 + 9;
        }
        let parsed = parse_security_indication(&security).unwrap();
        assert_eq!(parsed.peer_id, 0x3456);
        assert_eq!(parsed.security_type(), 6);
        assert!(parsed.is_unicast());
        assert_eq!(parsed.michael_key, [1, 2, 3, 4, 5, 6, 7, 8]);
        assert_eq!(parsed.wapi_rsc[0], 9);
        assert_eq!(parsed.wapi_rsc[15], 24);
        assert_eq!(
            parse_security_indication(&security[..27]),
            Err(Error::TruncatedMessage)
        );
    }

    #[test]
    fn tx_completion_checks_ids_and_preserves_optional_bytes() {
        let message = [
            HTT_T2H_MSG_TYPE_TX_COMPL_IND,
            0x2a,
            2,
            0x0f,
            0x34,
            0x12,
            0xcd,
            0xab,
            0xaa,
            0xbb,
        ];
        let parsed = parse_tx_completion(&message).unwrap();
        assert_eq!(parsed.flags, 0x2a);
        assert_eq!(parsed.num_msdus, 2);
        assert_eq!(parsed.flags2, 0x0f);
        assert_eq!(parsed.msdu_ids().collect::<Vec<u16>>(), [0x1234, 0xabcd]);
        assert_eq!(parsed.msdu_id(1), Some(0xabcd));
        assert_eq!(parsed.msdu_id(2), None);
        assert_eq!(parsed.remainder, &[0xaa, 0xbb]);
        assert_eq!(
            parse_tx_completion(&message[..7]),
            Err(Error::TruncatedMessage)
        );
        assert_eq!(
            parse_tx_completion(&[HTT_T2H_MSG_TYPE_RX_IND, 0, 0, 0]),
            Err(Error::UnexpectedMessage(HTT_T2H_MSG_TYPE_RX_IND))
        );
    }

    #[test]
    fn hl_ring_and_aggregation_builders_check_layout_and_values() {
        let mut ring = [0xaa; RX_RING_CFG_LEN];
        assert_eq!(build_hl_rx_ring_config(&mut ring), Ok(RX_RING_CFG_LEN));
        assert_eq!(&ring[..4], &[HTT_H2T_MSG_TYPE_RX_RING_CFG, 1, 0, 0]);
        assert_eq!(&ring[12..14], &RX_RING_LEN.to_le_bytes());
        assert_eq!(&ring[14..16], &RX_RING_BUFSIZE.to_le_bytes());
        assert_eq!(&ring[16..18], &RX_RING_FLAGS.to_le_bytes());
        assert!(ring[20..].iter().all(|&byte| byte == 0));
        let mut small_ring = [0; RX_RING_CFG_LEN - 1];
        assert_eq!(
            build_hl_rx_ring_config(&mut small_ring),
            Err(Error::BufferTooSmall)
        );

        let mut aggregation = [0; AGGR_CFG_LEN];
        assert_eq!(build_aggregation_config(&mut aggregation, 64, 31), Ok(3));
        assert_eq!(aggregation, [HTT_H2T_MSG_TYPE_AGGR_CFG, 64, 31]);
        assert_eq!(
            build_aggregation_config(&mut aggregation, 0, 1),
            Err(Error::InvalidValue)
        );
        assert_eq!(
            build_aggregation_config(&mut aggregation, 65, 1),
            Err(Error::InvalidValue)
        );
        assert_eq!(
            build_aggregation_config(&mut aggregation, 1, 0),
            Err(Error::InvalidValue)
        );
        assert_eq!(
            build_aggregation_config(&mut aggregation, 1, 32),
            Err(Error::InvalidValue)
        );
        let mut small_aggregation = [0; AGGR_CFG_LEN - 1];
        assert_eq!(
            build_aggregation_config(&mut small_aggregation, 1, 1),
            Err(Error::BufferTooSmall)
        );
    }
}
