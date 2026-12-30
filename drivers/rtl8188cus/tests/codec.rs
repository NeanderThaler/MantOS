use rtl8188cus::rx::{RxError, RxPacket};
use rtl8188cus::tx::{encode_packet, TxError, TxKind, TxParams};
use rtl8188cus::{RX_DESCRIPTOR_LEN, TX_DESCRIPTOR_LEN};

fn rx_buffer(packet_len: usize, driver_units: u8, shift: u8, flags: u32) -> Vec<u8> {
    let driver_len = driver_units as usize * 8;
    let payload_offset = RX_DESCRIPTOR_LEN + driver_len + shift as usize;
    let mut bytes = vec![0u8; payload_offset + packet_len];
    let word0 = (packet_len as u32 & 0x3fff)
        | ((driver_units as u32) << 16)
        | ((shift as u32) << 24)
        | flags;
    bytes[..4].copy_from_slice(&word0.to_le_bytes());
    for (index, byte) in bytes[RX_DESCRIPTOR_LEN..payload_offset]
        .iter_mut()
        .enumerate()
    {
        *byte = (index + 1) as u8;
    }
    for (index, byte) in bytes[payload_offset..].iter_mut().enumerate() {
        *byte = 0xa0 + index as u8;
    }
    bytes
}

fn word(bytes: &[u8], index: usize) -> u32 {
    u32::from_le_bytes(bytes[index * 4..index * 4 + 4].try_into().unwrap())
}

fn params(kind: TxKind) -> TxParams {
    TxParams {
        kind,
        rate: 0x00,
        sequence: 0x0abc,
        rate_id: 0x0c,
        mac_id: 0,
        group_address: true,
    }
}

fn checksum_without_field(descriptor: &[u8]) -> u16 {
    let mut copy = [0u8; TX_DESCRIPTOR_LEN];
    copy.copy_from_slice(&descriptor[..TX_DESCRIPTOR_LEN]);
    copy[28] = 0;
    copy[29] = 0;
    let mut checksum = 0u16;
    for pair in copy.chunks_exact(2) {
        checksum ^= u16::from_le_bytes([pair[0], pair[1]]);
    }
    checksum
}

#[test]
fn tx_selects_ccmp_only_for_protected_data() {
    let frame = [0x08, 0x41];
    let mut output = [0; TX_DESCRIPTOR_LEN + 2];
    let mut parameters = params(TxKind::Ccmp);
    parameters.group_address = false;
    encode_packet(&frame, parameters, &mut output).unwrap();
    let protected = word(&output, 1);
    assert_eq!(protected >> 22 & 3, 3);
    assert_eq!(word(&output, 0) & (1 << 24), 0);
    parameters.kind = TxKind::Eapol;
    encode_packet(&frame, parameters, &mut output).unwrap();
    assert_eq!(protected ^ word(&output, 1), 3 << 22);
}

#[test]
fn rx_decodes_lengths_offsets_and_metadata() {
    let mut input = rx_buffer(5, 2, 3, (1 << 26) | (1 << 27));
    input[12..16].copy_from_slice(&(0x2au32 | (1 << 6) | (1 << 8) | (1 << 9)).to_le_bytes());
    input[20..24].copy_from_slice(&0x1234_5678u32.to_le_bytes());

    let packet = RxPacket::parse(&input).unwrap();
    assert_eq!(packet.descriptor.packet_len(), 5);
    assert_eq!(packet.descriptor.driver_info_len(), 16);
    assert_eq!(packet.descriptor.shift(), 3);
    assert_eq!(packet.payload_offset, 43);
    assert_eq!(packet.driver_info.len(), 16);
    assert_eq!(packet.frame, &[0xa0, 0xa1, 0xa2, 0xa3, 0xa4]);
    assert!(packet.descriptor.phy_status_present());
    assert!(packet.descriptor.software_decryption_required());
    assert_eq!(packet.descriptor.rate_code(), 0x2a);
    assert!(packet.descriptor.is_ht());
    assert!(packet.descriptor.short_preamble());
    assert!(packet.descriptor.bandwidth_40());
    assert_eq!(packet.descriptor.timestamp_low(), 0x1234_5678);
    assert!(!packet.has_frame_error());
}

#[test]
fn rx_reports_hardware_frame_errors() {
    let input = rx_buffer(4, 0, 0, (1 << 14) | (1 << 15));
    let packet = RxPacket::parse(&input).unwrap();
    assert!(packet.descriptor.crc32_error());
    assert!(packet.descriptor.icv_error());
    assert!(packet.has_frame_error());
}

#[test]
fn rx_requires_aes_and_hardware_decryption_for_ccmp() {
    for (flags, decrypted) in [
        (0, false),
        (3 << 20, false),
        (4 << 20, true),
        ((4 << 20) | (1 << 27), false),
    ] {
        let input = rx_buffer(4, 0, 0, flags);
        assert_eq!(
            RxPacket::parse(&input).unwrap().descriptor.hardware_decrypted_ccmp(),
            decrypted,
        );
    }
}

#[test]
fn rx_rejects_a_short_descriptor() {
    assert_eq!(
        RxPacket::parse(&[0u8; RX_DESCRIPTOR_LEN - 1]),
        Err(RxError::DescriptorTooShort)
    );
}

#[test]
fn rx_rejects_driver_info_beyond_the_buffer() {
    let input = rx_buffer(1, 2, 0, 0);
    let input = &input[..RX_DESCRIPTOR_LEN + 8];
    assert_eq!(RxPacket::parse(input), Err(RxError::DriverInfoOverflow));
}

#[test]
fn rx_rejects_shift_beyond_the_buffer() {
    let input = rx_buffer(1, 1, 3, 0);
    let input = &input[..RX_DESCRIPTOR_LEN + 8 + 2];
    assert_eq!(RxPacket::parse(input), Err(RxError::ShiftOverflow));
}

#[test]
fn rx_rejects_a_frame_beyond_the_buffer() {
    let input = rx_buffer(5, 1, 1, 0);
    let input = &input[..input.len() - 1];
    assert_eq!(RxPacket::parse(input), Err(RxError::FrameOverflow));
}

#[test]
fn rx_rejects_trailing_or_aggregated_data() {
    let mut input = rx_buffer(4, 1, 2, 0);
    input.push(0xff);
    assert_eq!(RxPacket::parse(&input), Err(RxError::TrailingBytes));
}

#[test]
fn rx_prefix_parser_returns_unused_bytes() {
    let mut input = rx_buffer(4, 1, 2, 0);
    input.extend_from_slice(&[0xde, 0xad]);
    let (packet, remaining) = RxPacket::parse_prefix(&input).unwrap();
    assert_eq!(packet.frame, &[0xa0, 0xa1, 0xa2, 0xa3]);
    assert_eq!(remaining, &[0xde, 0xad]);
}

#[test]
fn tx_encodes_management_descriptor_and_frame() {
    let frame = [0x80, 0x00, 0x01, 0x02];
    let mut output = [0xaau8; TX_DESCRIPTOR_LEN + 4];
    let written = encode_packet(&frame, params(TxKind::Management), &mut output).unwrap();
    assert_eq!(written, TX_DESCRIPTOR_LEN + frame.len());
    assert_eq!(&output[TX_DESCRIPTOR_LEN..], &frame);

    let expected_word0 =
        4u32 | (TX_DESCRIPTOR_LEN as u32) << 16 | 1 << 24 | 1 << 26 | 1 << 27 | 1 << 31;
    let expected_word1 = (1u32 << 6) | (0x12 << 8) | (0x0c << 16);
    assert_eq!(word(&output, 0), expected_word0);
    assert_eq!(word(&output, 1), expected_word1);
    assert_eq!(word(&output, 2), 0);
    assert_eq!(word(&output, 3), 0x0abc << 16);
    assert_eq!(word(&output, 4), 1 << 8);
    assert_eq!(word(&output, 5), 0x1fu32 << 8 | 0x0f << 13);
    assert_eq!(word(&output, 6), 0);
    assert_eq!(
        u16::from_le_bytes([output[28], output[29]]),
        checksum_without_field(&output)
    );
    assert_eq!(word(&output, 7) >> 16, 0);
}

#[test]
fn tx_encodes_eapol_as_best_effort_legacy_data() {
    let mut eapol = params(TxKind::Eapol);
    eapol.rate = 0x0b;
    eapol.sequence = 0x123;
    eapol.rate_id = 7;
    eapol.mac_id = 3;
    eapol.group_address = false;
    let mut output = [0u8; TX_DESCRIPTOR_LEN + 2];
    encode_packet(&[0x08, 0x00], eapol, &mut output).unwrap();

    assert_eq!(word(&output, 0) & (1 << 24), 0);
    assert_eq!(word(&output, 1) & 0x1f00, 0);
    assert_eq!(word(&output, 1) & 0x1f, 3);
    assert_eq!(word(&output, 1) >> 16 & 0x0f, 7);
    assert_eq!(word(&output, 3) >> 16, 0x123);
    assert_eq!(word(&output, 5) & 0x3f, 0x0b);
}

#[test]
fn tx_validates_ranges_before_writing() {
    let frame = [1u8, 2, 3, 4];
    let mut output = [0xaau8; 64];
    let mut invalid = params(TxKind::Management);
    invalid.sequence = 0x1000;
    assert_eq!(
        encode_packet(&frame, invalid, &mut output),
        Err(TxError::SequenceOverflow)
    );
    invalid = params(TxKind::Management);
    invalid.rate = 0x0c;
    assert_eq!(
        encode_packet(&frame, invalid, &mut output),
        Err(TxError::RateOverflow)
    );
    invalid = params(TxKind::Management);
    invalid.rate_id = 0x10;
    assert_eq!(
        encode_packet(&frame, invalid, &mut output),
        Err(TxError::RateIdOverflow)
    );
    invalid = params(TxKind::Management);
    invalid.mac_id = 0x20;
    assert_eq!(
        encode_packet(&frame, invalid, &mut output),
        Err(TxError::MacIdOverflow)
    );
    assert!(output.iter().all(|&byte| byte == 0xaa));
}

#[test]
fn tx_rejects_small_output_without_partial_write() {
    let mut output = [0xaau8; TX_DESCRIPTOR_LEN + 3];
    assert_eq!(
        encode_packet(&[1, 2, 3, 4], params(TxKind::Eapol), &mut output),
        Err(TxError::BufferTooSmall)
    );
    assert!(output.iter().all(|&byte| byte == 0xaa));
}

#[test]
fn tx_rejects_frames_larger_than_the_length_field() {
    let frame = vec![0u8; 65_536];
    let mut output = vec![0u8; TX_DESCRIPTOR_LEN + frame.len()];
    assert_eq!(
        encode_packet(&frame, params(TxKind::Eapol), &mut output),
        Err(TxError::FrameTooLarge)
    );
}

#[test]
fn tx_accepts_the_widest_representable_fields() {
    let mut widest = params(TxKind::Management);
    widest.sequence = 0x0fff;
    widest.rate_id = 0x0f;
    widest.mac_id = 0x1f;
    let mut output = [0u8; TX_DESCRIPTOR_LEN + 1];
    encode_packet(&[0x55], widest, &mut output).unwrap();
    assert_eq!(word(&output, 1) & 0x1f, 0x1f);
    assert_eq!(word(&output, 1) >> 16 & 0x0f, 0x0f);
    assert_eq!(word(&output, 3) >> 16, 0x0fff);
}
