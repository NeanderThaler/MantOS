#[path = "../src/drivers/pci_config_access.rs"]
mod pci_config_access;

use std::collections::VecDeque;

use pci_config_access::{
    Bdf, BdfError, ConfigAccess, ConfigError, PortError, PortIo, Width, CONFIG_ADDRESS_PORT,
    CONFIG_DATA_PORT,
};

#[derive(Debug, PartialEq)]
enum Operation {
    Read(u16, Width),
    Write(u16, Width, u32),
}

struct MockPort {
    operations: Vec<Operation>,
    read_results: VecDeque<Result<u32, PortError>>,
    fail_read_at: Option<usize>,
    fail_write_at: Option<usize>,
}

impl MockPort {
    fn new() -> Self {
        Self {
            operations: Vec::new(),
            read_results: VecDeque::new(),
            fail_read_at: None,
            fail_write_at: None,
        }
    }
}

impl PortIo for MockPort {
    fn read(&mut self, port: u16, width: Width) -> Result<u32, PortError> {
        self.operations.push(Operation::Read(port, width));
        if self.fail_read_at == Some(self.operations.len()) {
            return Err(PortError::Failed);
        }
        self.read_results.pop_front().unwrap_or(Ok(0))
    }

    fn write(&mut self, port: u16, width: Width, value: u32) -> Result<(), PortError> {
        self.operations.push(Operation::Write(port, width, value));
        if self.fail_write_at == Some(self.operations.len()) {
            return Err(PortError::Failed);
        }
        Ok(())
    }
}

fn bdf() -> Bdf {
    Bdf::new(2, 3, 4).unwrap()
}

fn address(bus: u8, device: u8, function: u8, offset: u16) -> u32 {
    0x8000_0000
        | (u32::from(bus) << 16)
        | (u32::from(device) << 11)
        | (u32::from(function) << 8)
        | u32::from(offset & 0xfc)
}

#[test]
fn mechanism1_addresses_bdf_and_partitions_data_ports() {
    let mut mock = MockPort::new();
    mock.read_results.push_back(Ok(0x1234));
    let mut access = ConfigAccess::new(&mut mock);
    assert_eq!(access.read(bdf(), 0x12, Width::Word), Ok(0x1234));
    assert_eq!(
        mock.operations,
        vec![
            Operation::Write(
                CONFIG_ADDRESS_PORT,
                Width::Dword,
                address(2, 3, 4, 0x12),
            ),
            Operation::Read(CONFIG_DATA_PORT + 2, Width::Word),
        ]
    );

    let mut mock = MockPort::new();
    let mut access = ConfigAccess::new(&mut mock);
    access.write(bdf(), 0x13, Width::Byte, 0xab).unwrap();
    assert_eq!(
        mock.operations,
        vec![
            Operation::Write(
                CONFIG_ADDRESS_PORT,
                Width::Dword,
                address(2, 3, 4, 0x13),
            ),
            Operation::Write(CONFIG_DATA_PORT + 3, Width::Byte, 0xab),
        ]
    );

    let mut mock = MockPort::new();
    let mut access = ConfigAccess::new(&mut mock);
    access.write(bdf(), 0xfc, Width::Dword, 0x1234_5678).unwrap();
    assert_eq!(
        mock.operations.last(),
        Some(&Operation::Write(CONFIG_DATA_PORT, Width::Dword, 0x1234_5678))
    );
}

#[test]
fn rejects_invalid_bdf_offsets_alignment_and_width_values() {
    assert_eq!(Bdf::new(0, 32, 0), Err(BdfError::InvalidDevice));
    assert_eq!(Bdf::new(0, 0, 8), Err(BdfError::InvalidFunction));

    let mut mock = MockPort::new();
    let mut access = ConfigAccess::new(&mut mock);
    assert_eq!(access.read(bdf(), 256, Width::Byte), Err(ConfigError::InvalidOffset));
    assert_eq!(access.read(bdf(), 255, Width::Word), Err(ConfigError::InvalidOffset));
    assert_eq!(access.read(bdf(), 1, Width::Word), Err(ConfigError::Misaligned));
    assert_eq!(access.read(bdf(), 2, Width::Dword), Err(ConfigError::Misaligned));
    assert_eq!(access.write(bdf(), 0, Width::Byte, 0x100), Err(ConfigError::ValueTooLarge));
    assert_eq!(access.write(bdf(), 0, Width::Word, 0x1_0000), Err(ConfigError::ValueTooLarge));
    assert!(mock.operations.is_empty());
}

#[test]
fn buffer_access_uses_aligned_little_endian_chunks() {
    let mut mock = MockPort::new();
    mock.read_results.push_back(Ok(0x0403_0201));
    mock.read_results.push_back(Ok(0x0605));
    let mut access = ConfigAccess::new(&mut mock);
    let mut bytes = [0; 6];
    access.read_config(bdf(), 0, &mut bytes).unwrap();
    assert_eq!(bytes, [1, 2, 3, 4, 5, 6]);
    assert_eq!(
        mock.operations,
        vec![
            Operation::Write(CONFIG_ADDRESS_PORT, Width::Dword, address(2, 3, 4, 0)),
            Operation::Read(CONFIG_DATA_PORT, Width::Dword),
            Operation::Write(CONFIG_ADDRESS_PORT, Width::Dword, address(2, 3, 4, 4)),
            Operation::Read(CONFIG_DATA_PORT, Width::Word),
        ]
    );

    let mut mock = MockPort::new();
    let mut access = ConfigAccess::new(&mut mock);
    access.write_config(bdf(), 0, &[0x11, 0x22, 0x33, 0x44, 0x55, 0x66]).unwrap();
    assert_eq!(
        mock.operations,
        vec![
            Operation::Write(CONFIG_ADDRESS_PORT, Width::Dword, address(2, 3, 4, 0)),
            Operation::Write(CONFIG_DATA_PORT, Width::Dword, 0x4433_2211),
            Operation::Write(CONFIG_ADDRESS_PORT, Width::Dword, address(2, 3, 4, 4)),
            Operation::Write(CONFIG_DATA_PORT, Width::Word, 0x6655),
        ]
    );

    let mut mock = MockPort::new();
    let mut access = ConfigAccess::new(&mut mock);
    assert_eq!(access.read_config(bdf(), 255, &mut [0; 2]), Err(ConfigError::InvalidOffset));
    assert!(mock.operations.is_empty());
}

#[test]
fn port_failures_are_returned_without_hardware_access() {
    let mut mock = MockPort::new();
    mock.fail_write_at = Some(1);
    let mut access = ConfigAccess::new(&mut mock);
    assert_eq!(
        access.read(bdf(), 0, Width::Dword),
        Err(ConfigError::Port(PortError::Failed))
    );

    let mut mock = MockPort::new();
    mock.fail_read_at = Some(2);
    let mut access = ConfigAccess::new(&mut mock);
    assert_eq!(
        access.read(bdf(), 0, Width::Dword),
        Err(ConfigError::Port(PortError::Failed))
    );

    let mut mock = MockPort::new();
    mock.fail_write_at = Some(2);
    let mut access = ConfigAccess::new(&mut mock);
    assert_eq!(
        access.write(bdf(), 0, Width::Dword, 1),
        Err(ConfigError::Port(PortError::Failed))
    );
}
