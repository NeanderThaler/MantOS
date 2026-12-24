use std::ops::Range;
use std::vec::Vec;

use mantos_core::block::{sector_byte_range, BlockDevice, BlockError, Sector, SECTOR_SIZE};

struct FakeDevice {
    bytes: Vec<u8>,
    fail_reads: bool,
    fail_writes: bool,
    read_calls: usize,
    write_calls: usize,
}

impl FakeDevice {
    fn new(sector_count: usize) -> Self {
        let byte_len = sector_count
            .checked_mul(SECTOR_SIZE)
            .expect("fake device size overflow");
        Self {
            bytes: vec![0; byte_len],
            fail_reads: false,
            fail_writes: false,
            read_calls: 0,
            write_calls: 0,
        }
    }

    fn checked_range(&self, lba: u64) -> Result<Range<usize>, BlockError> {
        let range = sector_byte_range(lba, self.sector_count())?;
        let start = usize::try_from(range.start).map_err(|_| BlockError::OffsetOverflow)?;
        let end = usize::try_from(range.end).map_err(|_| BlockError::OffsetOverflow)?;
        Ok(start..end)
    }
}

impl BlockDevice for FakeDevice {
    fn sector_count(&self) -> u64 {
        (self.bytes.len() / SECTOR_SIZE) as u64
    }

    fn read_sector_data(&mut self, lba: u64, buffer: &mut Sector) -> Result<(), BlockError> {
        self.read_calls += 1;
        let range = self.checked_range(lba)?;
        if self.fail_reads {
            return Err(BlockError::ReadFailed);
        }
        let source = self.bytes.get(range).ok_or(BlockError::OutOfBounds)?;
        buffer.copy_from_slice(source);
        Ok(())
    }

    fn write_sector_data(&mut self, lba: u64, buffer: &Sector) -> Result<(), BlockError> {
        self.write_calls += 1;
        let range = self.checked_range(lba)?;
        if self.fail_writes {
            return Err(BlockError::WriteFailed);
        }
        let target = self.bytes.get_mut(range).ok_or(BlockError::OutOfBounds)?;
        target.copy_from_slice(buffer);
        Ok(())
    }
}

#[test]
fn reads_and_writes_only_the_requested_sector() {
    let mut device = FakeDevice::new(2);
    device.bytes.fill(0x11);
    let before = device.bytes.clone();
    let input = [0x6b; SECTOR_SIZE];

    device.write_sector(1, &input).unwrap();
    let mut expected = before;
    expected[SECTOR_SIZE..2 * SECTOR_SIZE].copy_from_slice(&input);
    assert_eq!(device.bytes, expected);

    let mut output = [0xcc; SECTOR_SIZE + 2];
    device
        .read_sector(1, &mut output[1..SECTOR_SIZE + 1])
        .unwrap();
    assert_eq!(output[0], 0xcc);
    assert_eq!(output[SECTOR_SIZE + 1], 0xcc);
    assert_eq!(&output[1..SECTOR_SIZE + 1], &input);
    assert_eq!(device.read_calls, 1);
    assert_eq!(device.write_calls, 1);
}

#[test]
fn rejects_short_and_long_buffers_before_device_access() {
    let mut device = FakeDevice::new(2);
    device.bytes.fill(0x33);
    let before = device.bytes.clone();

    let mut short = [0xa5; SECTOR_SIZE - 1];
    let mut long = [0xa5; SECTOR_SIZE + 1];
    assert_eq!(
        device.read_sector(0, &mut short),
        Err(BlockError::InvalidBufferLength)
    );
    assert_eq!(
        device.read_sector(0, &mut long),
        Err(BlockError::InvalidBufferLength)
    );
    assert_eq!(short, [0xa5; SECTOR_SIZE - 1]);
    assert_eq!(long, [0xa5; SECTOR_SIZE + 1]);

    assert_eq!(
        device.read_sector(0, &mut []),
        Err(BlockError::InvalidBufferLength)
    );

    let short_input = [0x44; SECTOR_SIZE - 1];
    let long_input = [0x44; SECTOR_SIZE + 1];
    assert_eq!(
        device.write_sector(0, &short_input),
        Err(BlockError::InvalidBufferLength)
    );
    assert_eq!(
        device.write_sector(0, &[]),
        Err(BlockError::InvalidBufferLength)
    );
    assert_eq!(
        device.write_sector(0, &long_input),
        Err(BlockError::InvalidBufferLength)
    );
    assert_eq!(device.read_calls, 0);
    assert_eq!(device.write_calls, 0);
    assert_eq!(device.bytes, before);
}

#[test]
fn rejects_out_of_bounds_lbas_without_touching_buffers_or_storage() {
    let mut device = FakeDevice::new(2);
    device.bytes.fill(0x33);
    let before = device.bytes.clone();
    let mut output = [0xa5; SECTOR_SIZE];
    let input = [0x5a; SECTOR_SIZE];

    for lba in [2, u64::MAX] {
        assert_eq!(
            device.read_sector(lba, &mut output),
            Err(BlockError::OutOfBounds)
        );
        assert_eq!(output, [0xa5; SECTOR_SIZE]);
        assert_eq!(
            device.write_sector(lba, &input),
            Err(BlockError::OutOfBounds)
        );
    }
    assert_eq!(device.read_calls, 0);
    assert_eq!(device.write_calls, 0);
    assert_eq!(device.bytes, before);

    let mut empty = FakeDevice::new(0);
    assert_eq!(
        empty.read_sector(0, &mut output),
        Err(BlockError::OutOfBounds)
    );
}

#[test]
fn checks_lba_byte_offset_overflow() {
    assert_eq!(sector_byte_range(1, 2), Ok(512..1024));

    struct HugeDevice;
    impl BlockDevice for HugeDevice {
        fn sector_count(&self) -> u64 {
            u64::MAX
        }
    }

    let lba = u64::MAX / SECTOR_SIZE as u64 + 1;
    assert_eq!(
        sector_byte_range(lba, u64::MAX),
        Err(BlockError::OffsetOverflow)
    );
    let mut device = HugeDevice;
    let mut output = [0xa5; SECTOR_SIZE];
    assert_eq!(
        device.read_sector(lba, &mut output),
        Err(BlockError::OffsetOverflow)
    );
    assert_eq!(output, [0xa5; SECTOR_SIZE]);
    assert_eq!(
        device.write_sector(lba, &[0x5a; SECTOR_SIZE]),
        Err(BlockError::OffsetOverflow)
    );

    let final_lba = (u64::MAX - SECTOR_SIZE as u64 + 1) / SECTOR_SIZE as u64;
    assert_eq!(
        sector_byte_range(final_lba, u64::MAX),
        Err(BlockError::OffsetOverflow)
    );
}

#[test]
fn reports_read_and_write_failures_without_partial_changes() {
    let mut device = FakeDevice::new(2);
    device.bytes.fill(0x33);
    let before = device.bytes.clone();

    device.fail_reads = true;
    let mut output = [0xa5; SECTOR_SIZE];
    assert_eq!(
        device.read_sector(0, &mut output),
        Err(BlockError::ReadFailed)
    );
    assert_eq!(output, [0xa5; SECTOR_SIZE]);
    assert_eq!(device.read_calls, 1);
    assert_eq!(device.bytes, before);

    device.fail_writes = true;
    assert_eq!(
        device.write_sector(1, &[0x5a; SECTOR_SIZE]),
        Err(BlockError::WriteFailed)
    );
    assert_eq!(device.write_calls, 1);
    assert_eq!(device.bytes, before);
}

#[test]
fn sector_runs_validate_and_preserve_single_sector_order() {
    let mut device = FakeDevice::new(3);
    let input = [0x6c; 2 * SECTOR_SIZE];
    device.write_sectors(1, &input).unwrap();
    assert_eq!(&device.bytes[SECTOR_SIZE..3 * SECTOR_SIZE], &input[..]);
    let mut output = [0u8; 2 * SECTOR_SIZE];
    device.read_sectors(1, &mut output).unwrap();
    assert_eq!(output, input);
    assert_eq!(device.read_calls, 2);
    assert_eq!(device.write_calls, 2);

    let before = device.bytes.clone();
    assert_eq!(
        device.read_sectors(2, &mut [0u8; SECTOR_SIZE + 1]),
        Err(BlockError::InvalidBufferLength)
    );
    assert_eq!(device.read_sectors(3, &mut []), Ok(()));
    assert_eq!(
        device.read_sectors(4, &mut []),
        Err(BlockError::OutOfBounds)
    );
    assert_eq!(device.bytes, before);
}

struct ReadOnlyDevice;

impl BlockDevice for ReadOnlyDevice {
    fn sector_count(&self) -> u64 {
        1
    }

    fn read_sector_data(&mut self, _lba: u64, buffer: &mut Sector) -> Result<(), BlockError> {
        buffer.fill(0x42);
        Ok(())
    }
}

#[test]
fn rejects_writes_when_the_device_is_read_only() {
    let mut device = ReadOnlyDevice;
    let mut output = [0; SECTOR_SIZE];
    device.read_sector(0, &mut output).unwrap();
    assert_eq!(output, [0x42; SECTOR_SIZE]);
    assert_eq!(
        device.write_sector(0, &[0x5a; SECTOR_SIZE]),
        Err(BlockError::WriteUnsupported)
    );
}

struct NoDeviceOperations;

impl BlockDevice for NoDeviceOperations {
    fn sector_count(&self) -> u64 {
        1
    }
}

#[test]
fn rejects_unsupported_read_and_write_operations_explicitly() {
    let mut device = NoDeviceOperations;
    let mut output = [0xa5; SECTOR_SIZE];
    assert_eq!(
        device.read_sector(0, &mut output),
        Err(BlockError::ReadUnsupported)
    );
    assert_eq!(output, [0xa5; SECTOR_SIZE]);
    assert_eq!(
        device.write_sector(0, &[0x5a; SECTOR_SIZE]),
        Err(BlockError::WriteUnsupported)
    );
}
