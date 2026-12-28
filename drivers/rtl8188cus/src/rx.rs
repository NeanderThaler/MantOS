//! Receive descriptor and USB-buffer decoding.

use crate::{read_u32, RX_DESCRIPTOR_LEN, RX_DRIVER_INFO_UNIT};

/// The fixed 24-byte RTL8192CU receive descriptor.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct RxDescriptor {
    bytes: [u8; RX_DESCRIPTOR_LEN],
}

impl RxDescriptor {
    fn from_slice(bytes: &[u8]) -> Self {
        let mut raw = [0u8; RX_DESCRIPTOR_LEN];
        raw.copy_from_slice(&bytes[..RX_DESCRIPTOR_LEN]);
        Self { bytes: raw }
    }

    fn word(&self, index: usize) -> u32 {
        read_u32(&self.bytes, index * 4)
    }

    /// Packet length from descriptor word zero, bits 0..13.
    pub fn packet_len(&self) -> usize {
        (self.word(0) & 0x3fff) as usize
    }

    /// Driver-information length in bytes; the wire field uses 8-byte units.
    pub fn driver_info_len(&self) -> usize {
        (((self.word(0) >> 16) & 0x0f) as usize) * RX_DRIVER_INFO_UNIT
    }

    /// Number of bytes skipped between driver information and the frame.
    pub fn shift(&self) -> usize {
        ((self.word(0) >> 24) & 0x03) as usize
    }

    /// Hardware-reported CRC/FCS error.
    pub fn crc32_error(&self) -> bool {
        self.word(0) & (1 << 14) != 0
    }

    /// Hardware-reported integrity-check-value error.
    pub fn icv_error(&self) -> bool {
        self.word(0) & (1 << 15) != 0
    }

    /// Whether the descriptor says that PHY/driver information is present.
    pub fn phy_status_present(&self) -> bool {
        self.word(0) & (1 << 26) != 0
    }

    /// Descriptor bit 27: set means that software decryption is required.
    pub fn software_decryption_required(&self) -> bool {
        self.word(0) & (1 << 27) != 0
    }

    /// Whether the receive descriptor identifies hardware-decrypted CCMP.
    pub fn hardware_decrypted_ccmp(&self) -> bool {
        !self.software_decryption_required() && self.security_type() == 4
    }

    pub fn security_type(&self) -> u8 {
        (self.word(0) >> 20 & 7) as u8
    }

    /// Receive rate code from descriptor word three, bits 0..5.
    pub fn rate_code(&self) -> u8 {
        (self.word(3) & 0x3f) as u8
    }

    /// Whether the received frame used HT.
    pub fn is_ht(&self) -> bool {
        self.word(3) & (1 << 6) != 0
    }

    /// Whether the received frame used a short preamble.
    pub fn short_preamble(&self) -> bool {
        self.word(3) & (1 << 8) != 0
    }

    /// Whether the received frame used 40 MHz bandwidth.
    pub fn bandwidth_40(&self) -> bool {
        self.word(3) & (1 << 9) != 0
    }

    /// Low 32 bits of the hardware timestamp from descriptor word five.
    pub fn timestamp_low(&self) -> u32 {
        self.word(5)
    }

    /// Whether either hardware frame-error flag is set.
    pub fn has_frame_error(&self) -> bool {
        self.crc32_error() || self.icv_error()
    }
}

/// A structurally valid, single-packet USB receive buffer.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct RxPacket<'a> {
    pub descriptor: RxDescriptor,
    /// Raw PHY/driver information; its interpretation is outside this crate.
    pub driver_info: &'a [u8],
    /// The frame bytes selected by the descriptor packet-length field.
    pub frame: &'a [u8],
    /// Offset of `frame` from the start of the USB buffer.
    pub payload_offset: usize,
}

impl<'a> RxPacket<'a> {
    /// Parses exactly one non-aggregated packet.
    ///
    /// The input must contain the descriptor, the declared driver information,
    /// the declared shift bytes, and exactly the declared packet length. No
    /// trailing bytes are accepted. Radio errors remain available in the
    /// descriptor so the caller can drop the frame without losing its metadata.
    pub fn parse(input: &'a [u8]) -> Result<Self, RxError> {
        let (packet, remaining) = Self::parse_prefix(input)?;
        if remaining.is_empty() {
            Ok(packet)
        } else {
            Err(RxError::TrailingBytes)
        }
    }

    /// Parses the first packet and returns the unused bytes after it.
    ///
    /// Every declared region is still checked against `input`. The remainder
    /// can contain padding or another packet; it is not interpreted here.
    pub fn parse_prefix(input: &'a [u8]) -> Result<(Self, &'a [u8]), RxError> {
        if input.len() < RX_DESCRIPTOR_LEN {
            return Err(RxError::DescriptorTooShort);
        }

        let descriptor = RxDescriptor::from_slice(&input[..RX_DESCRIPTOR_LEN]);
        let driver_info_end = RX_DESCRIPTOR_LEN
            .checked_add(descriptor.driver_info_len())
            .ok_or(RxError::LengthOverflow)?;
        if driver_info_end > input.len() {
            return Err(RxError::DriverInfoOverflow);
        }

        let payload_offset = driver_info_end
            .checked_add(descriptor.shift())
            .ok_or(RxError::LengthOverflow)?;
        if payload_offset > input.len() {
            return Err(RxError::ShiftOverflow);
        }

        let frame_end = payload_offset
            .checked_add(descriptor.packet_len())
            .ok_or(RxError::LengthOverflow)?;
        if frame_end > input.len() {
            return Err(RxError::FrameOverflow);
        }

        Ok((
            Self {
                descriptor,
                driver_info: &input[RX_DESCRIPTOR_LEN..driver_info_end],
                frame: &input[payload_offset..frame_end],
                payload_offset,
            },
            &input[frame_end..],
        ))
    }

    /// Whether the hardware reported a CRC or ICV error for this frame.
    pub fn has_frame_error(&self) -> bool {
        self.descriptor.has_frame_error()
    }
}

/// Structural errors found while decoding a receive buffer.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum RxError {
    DescriptorTooShort,
    DriverInfoOverflow,
    ShiftOverflow,
    FrameOverflow,
    TrailingBytes,
    LengthOverflow,
}
