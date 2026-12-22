use std::collections::VecDeque;
use std::vec::Vec;

use mantos_arm_smoke::block::{BlockDevice, BlockError, SECTOR_SIZE};
use mantos_arm_smoke::sd::{
    command_frame, parse_r1, SdCard, SdError, SdTransport, TransportError, CMD17,
};

#[derive(Default)]
struct MockTransport {
    writes: Vec<u8>,
    reads: VecDeque<Result<Option<u8>, TransportError>>,
    write_calls: usize,
    read_calls: usize,
    fail_write_at: Option<usize>,
    fail_read_at: Option<usize>,
}

impl MockTransport {
    fn new() -> Self {
        Self::default()
    }

    fn with_bytes(bytes: &[u8]) -> Self {
        let mut mock = Self::new();
        for &byte in bytes {
            mock.push(byte);
        }
        mock
    }

    fn push(&mut self, byte: u8) {
        self.reads.push_back(Ok(Some(byte)));
    }
}

impl SdTransport for MockTransport {
    fn try_write(&mut self, byte: u8) -> Result<(), TransportError> {
        self.write_calls += 1;
        self.writes.push(byte);
        if self.fail_write_at == Some(self.write_calls) {
            Err(TransportError::Failed)
        } else {
            Ok(())
        }
    }

    fn try_read(&mut self) -> Result<Option<u8>, TransportError> {
        self.read_calls += 1;
        if self.fail_read_at == Some(self.read_calls) {
            return Err(TransportError::Failed);
        }
        Ok(self.reads.pop_front().unwrap_or(Ok(None))?)
    }
}

fn crc16(bytes: &[u8]) -> u16 {
    let mut crc = 0u16;
    for &byte in bytes {
        crc ^= (byte as u16) << 8;
        for _ in 0..8 {
            crc = if crc & 0x8000 != 0 {
                (crc << 1) ^ 0x1021
            } else {
                crc << 1
            };
        }
    }
    crc
}

fn read_mock(data: &[u8; SECTOR_SIZE], response: u8, token: u8, crc: u16) -> MockTransport {
    let mut mock = MockTransport::with_bytes(&[0xff, response, 0xff, token]);
    for &byte in data {
        mock.push(byte);
    }
    mock.push((crc >> 8) as u8);
    mock.push(crc as u8);
    mock
}

fn valid_read_mock(data: &[u8; SECTOR_SIZE]) -> MockTransport {
    read_mock(data, 0, 0xfe, crc16(data))
}

#[test]
fn frames_commands_and_parses_r1_responses() {
    assert_eq!(command_frame(0, 0), Ok([0x40, 0, 0, 0, 0, 0x95]));
    assert_eq!(command_frame(8, 0x1aa), Ok([0x48, 0, 0, 1, 0xaa, 0x87]));
    assert_eq!(command_frame(64, 0), Err(SdError::InvalidCommand));
    assert_eq!(parse_r1(0), Ok(0));
    assert_eq!(parse_r1(0x05), Ok(0x05));
    assert_eq!(parse_r1(0x80), Err(SdError::MalformedResponse));
    assert_eq!(parse_r1(0xff), Err(SdError::MalformedResponse));

    let mock = MockTransport::with_bytes(&[0xff, 0]);
    let mut card = SdCard::new(mock, 1, false, 32);
    assert_eq!(card.command(8, 0x1aa), Ok(0));
    assert_eq!(card.transport().writes, [0x48, 0, 0, 1, 0xaa, 0x87]);
}

#[test]
fn reads_a_block_addressed_sector_with_crc_validation() {
    let data = [0x5a; SECTOR_SIZE];
    let mock = valid_read_mock(&data);
    let mut card = SdCard::new(mock, 4, true, 2048);
    let mut output = [0xa5; SECTOR_SIZE];

    assert_eq!(card.read_sector(2, &mut output), Ok(()));
    assert_eq!(output, data);
    assert_eq!(card.transport().writes, [0x40 | CMD17, 0, 0, 0, 2, 0x71]);
}

#[test]
fn reads_a_byte_addressed_sector() {
    let data = [0; SECTOR_SIZE];
    let mock = valid_read_mock(&data);
    let mut card = SdCard::new(mock, 4, false, 2048);
    let mut output = [0xa5; SECTOR_SIZE];

    assert_eq!(card.read_sector(1, &mut output), Ok(()));
    assert_eq!(output, data);
    assert_eq!(card.transport().writes, [0x40 | CMD17, 0, 0, 2, 0, 0x79]);
}

#[test]
fn rejects_malformed_command_and_data_responses_without_partial_output() {
    let data = [0x33; SECTOR_SIZE];
    let mut output = [0xa5; SECTOR_SIZE];

    let mut card = SdCard::new(read_mock(&data, 0x80, 0xfe, crc16(&data)), 1, true, 2048);
    assert_eq!(
        card.read_sector(0, &mut output),
        Err(SdError::MalformedResponse)
    );
    assert_eq!(output, [0xa5; SECTOR_SIZE]);

    let mut card = SdCard::new(read_mock(&data, 0, 0x00, crc16(&data)), 1, true, 2048);
    assert_eq!(card.read_sector(0, &mut output), Err(SdError::DataError(0)));
    assert_eq!(output, [0xa5; SECTOR_SIZE]);

    let mut card = SdCard::new(read_mock(&data, 0x05, 0xfe, crc16(&data)), 1, true, 2048);
    assert_eq!(
        card.read_sector(0, &mut output),
        Err(SdError::CommandFailed(0x05))
    );
    assert_eq!(output, [0xa5; SECTOR_SIZE]);
}

#[test]
fn rejects_a_bad_data_crc_without_changing_the_output() {
    let data = [0x5a; SECTOR_SIZE];
    let mock = read_mock(&data, 0, 0xfe, crc16(&data) ^ 1);
    let mut card = SdCard::new(mock, 1, true, 2048);
    let mut output = [0xa5; SECTOR_SIZE];

    assert_eq!(card.read_sector(0, &mut output), Err(SdError::CrcMismatch));
    assert_eq!(output, [0xa5; SECTOR_SIZE]);
}

#[test]
fn bounds_the_shared_command_response_and_data_poll_budget() {
    let mut card = SdCard::new(MockTransport::new(), 1, true, 10);
    let mut output = [0xa5; SECTOR_SIZE];
    assert_eq!(card.read_sector(0, &mut output), Err(SdError::Timeout));
    assert_eq!(card.transport().write_calls, 6);
    assert_eq!(card.transport().read_calls, 4);
    assert_eq!(output, [0xa5; SECTOR_SIZE]);

    let mock = MockTransport::with_bytes(&[0xff, 0, 0xff, 0xfe]);
    let mut card = SdCard::new(mock, 1, true, 100);
    assert_eq!(card.read_sector(0, &mut output), Err(SdError::Timeout));
    assert_eq!(card.transport().read_calls, 94);
    assert_eq!(output, [0xa5; SECTOR_SIZE]);
}

#[test]
fn reports_transport_failures_from_writes_and_reads() {
    let mut mock = MockTransport::new();
    mock.fail_write_at = Some(1);
    let mut card = SdCard::new(mock, 1, true, 100);
    assert_eq!(card.command(CMD17, 0), Err(SdError::TransportFailed));

    let mut mock = MockTransport::new();
    mock.fail_read_at = Some(1);
    let mut card = SdCard::new(mock, 1, true, 100);
    assert_eq!(card.command(CMD17, 0), Err(SdError::TransportFailed));
}

#[test]
fn validates_sector_lengths_lbas_and_command_addresses_before_io() {
    let mut card = SdCard::new(MockTransport::new(), 2, true, 100);
    let mut short = [0xa5; SECTOR_SIZE - 1];
    let mut long = [0xa5; SECTOR_SIZE + 1];
    let mut output = [0xa5; SECTOR_SIZE];

    assert_eq!(
        card.read_sector(0, &mut short),
        Err(SdError::InvalidBufferLength)
    );
    assert_eq!(
        card.read_sector(0, &mut long),
        Err(SdError::InvalidBufferLength)
    );
    assert_eq!(card.read_sector(2, &mut output), Err(SdError::OutOfBounds));
    assert_eq!(
        card.read_sector(u64::MAX, &mut output),
        Err(SdError::OutOfBounds)
    );
    assert_eq!(card.transport().write_calls, 0);
    assert_eq!(short, [0xa5; SECTOR_SIZE - 1]);
    assert_eq!(long, [0xa5; SECTOR_SIZE + 1]);
    assert_eq!(output, [0xa5; SECTOR_SIZE]);

    let lba = u64::MAX / SECTOR_SIZE as u64 + 1;
    let mut card = SdCard::new(MockTransport::new(), u64::MAX, true, 100);
    assert_eq!(
        card.read_sector(lba, &mut output),
        Err(SdError::OffsetOverflow)
    );
    assert_eq!(card.transport().write_calls, 0);

    let lba = u32::MAX as u64 / SECTOR_SIZE as u64 + 1;
    let mut card = SdCard::new(MockTransport::new(), u64::MAX, false, 100);
    assert_eq!(
        card.read_sector(lba, &mut output),
        Err(SdError::AddressTooLarge)
    );
    assert_eq!(card.transport().write_calls, 0);

    let mut card = SdCard::new(MockTransport::new(), u64::MAX, true, 100);
    assert_eq!(
        card.read_sector(u32::MAX as u64 + 1, &mut output),
        Err(SdError::AddressTooLarge)
    );
    assert_eq!(card.transport().write_calls, 0);
}

#[test]
fn resets_the_poll_budget_for_each_read() {
    let first = [0x11; SECTOR_SIZE];
    let second = [0x22; SECTOR_SIZE];
    let mut mock = MockTransport::new();
    for data in [&first, &second] {
        mock.push(0xff);
        mock.push(0);
        mock.push(0xff);
        mock.push(0xfe);
        for &byte in data {
            mock.push(byte);
        }
        mock.push((crc16(data) >> 8) as u8);
        mock.push(crc16(data) as u8);
    }
    let mut card = SdCard::new(mock, 1, true, 600);
    let mut output = [0xa5; SECTOR_SIZE];

    assert_eq!(card.read_sector(0, &mut output), Ok(()));
    assert_eq!(output, first);
    assert_eq!(card.read_sector(0, &mut output), Ok(()));
    assert_eq!(output, second);
    assert_eq!(card.transport().write_calls, 12);
}

#[test]
fn failed_data_transfer_leaves_the_entire_output_unchanged() {
    let data = [0x33; SECTOR_SIZE];
    let mut mock = valid_read_mock(&data);
    mock.fail_read_at = Some(20);
    let mut card = SdCard::new(mock, 1, true, 2048);
    let mut output = [0xa5; SECTOR_SIZE];

    assert_eq!(
        card.read_sector(0, &mut output),
        Err(SdError::TransportFailed)
    );
    assert_eq!(output, [0xa5; SECTOR_SIZE]);
}

#[test]
fn block_device_adapter_reads_and_keeps_writes_explicitly_unsupported() {
    let data = [0x42; SECTOR_SIZE];
    let mock = valid_read_mock(&data);
    let mut card = SdCard::new(mock, 4, true, 2048);
    let mut output = [0xa5; SECTOR_SIZE];

    assert_eq!(BlockDevice::sector_count(&card), 4);
    assert_eq!(BlockDevice::read_sector(&mut card, 1, &mut output), Ok(()));
    assert_eq!(output, data);

    let input = [0x5a; SECTOR_SIZE];
    assert_eq!(card.write_sector(0, &input), Err(SdError::WriteUnsupported));
    assert_eq!(
        BlockDevice::write_sector(&mut card, 0, &input),
        Err(BlockError::WriteUnsupported)
    );
    assert_eq!(
        BlockDevice::write_sector(&mut card, 4, &input),
        Err(BlockError::OutOfBounds)
    );
    assert_eq!(
        BlockDevice::write_sector(&mut card, 0, &input[..SECTOR_SIZE - 1]),
        Err(BlockError::InvalidBufferLength)
    );
    assert_eq!(card.transport().write_calls, 6);
}

#[test]
fn block_device_adapter_maps_protocol_failures_to_read_failed() {
    let data = [0x33; SECTOR_SIZE];
    let mock = read_mock(&data, 0x80, 0xfe, crc16(&data));
    let mut card = SdCard::new(mock, 1, true, 2048);
    let mut output = [0xa5; SECTOR_SIZE];

    assert_eq!(
        BlockDevice::read_sector(&mut card, 0, &mut output),
        Err(BlockError::ReadFailed)
    );
    assert_eq!(output, [0xa5; SECTOR_SIZE]);
}
