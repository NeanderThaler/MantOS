use std::boxed::Box;
use std::collections::BTreeMap;
use std::vec::Vec;

use super::*;

const BUS: u64 = 0x1_2345_0000;

#[derive(Default)]
struct Fake {
    values: BTreeMap<u32, u32>,
    writes: Vec<(u32, u32)>,
    stuck_in_reset: bool,
}

impl Registers for Fake {
    fn read(&mut self, offset: u32) -> u32 {
        *self.values.get(&offset).unwrap_or(&0)
    }

    fn write(&mut self, offset: u32, mut value: u32) {
        if offset == CTRL && !self.stuck_in_reset {
            value &= !CTRL_RST;
        }
        self.writes.push((offset, value));
        self.values.insert(offset, value);
    }
}

fn start() -> (Box<DmaMemory>, Device<Fake>) {
    let mut memory = Box::new(DmaMemory::EMPTY);
    let pointer = NonNull::from(&mut *memory);
    let device = unsafe { Device::start(Fake::default(), pointer, BUS, false) };
    (memory, device)
}

#[test]
fn a_card_stuck_in_reset_or_without_an_address_is_refused() {
    let mut fake = Fake {
        stuck_in_reset: true,
        ..Fake::default()
    };
    assert_eq!(reset(&mut fake), None);
    assert_eq!(reset(&mut Fake::default()), None);
    let mut fake = Fake::default();
    fake.values.insert(RAL0, u32::MAX);
    fake.values.insert(RAH0, 0xffff);
    assert_eq!(reset(&mut fake), None);
    fake.values.insert(RAL0, 0x0012_0052);
    fake.values.insert(RAH0, 0x5634);
    assert_eq!(reset(&mut fake), Some([0x52, 0, 0x12, 0, 0x34, 0x56]));
}

#[test]
fn the_card_gets_bus_addresses_not_pointers() {
    let (_memory, mut device) = start();
    let rx_buffers = BUS + offset_of!(DmaMemory, rx_buffers) as u64;
    let tx_buffers = BUS + offset_of!(DmaMemory, tx_buffers) as u64;
    let last = unsafe { device.rx_descriptor(RX_COUNT - 1).read() };
    assert_eq!(
        last.address,
        rx_buffers + ((RX_COUNT - 1) * BUFFER_SIZE) as u64
    );
    assert_eq!(
        unsafe { device.tx_descriptor(1).read() }.address,
        tx_buffers + BUFFER_SIZE as u64
    );
    assert_eq!(device.registers.read(RDBAL), BUS as u32);
    assert_eq!(device.registers.read(RDBAH), 1);
}

#[test]
fn a_full_transmit_ring_refuses_until_the_card_is_done() {
    let (_memory, mut device) = start();
    for _ in 0..TX_COUNT - 1 {
        assert_eq!(device.transmit_frame(&[1; 60]), Ok(()));
    }
    assert_eq!(
        device.transmit_frame(&[1; 60]),
        Err(EthernetError::Device(()))
    );
    unsafe { (*device.tx_descriptor(0)).status = DESCRIPTOR_DD };
    assert_eq!(device.transmit_frame(&[1; 60]), Ok(()));
    assert_eq!(device.transmit_frame(&[]), Err(EthernetError::InvalidCount));
    assert_eq!(
        device.transmit_frame(&[0; BUFFER_SIZE + 1]),
        Err(EthernetError::InvalidCount)
    );
}

#[test]
fn completion_does_not_write_the_card_head_register() {
    let (_memory, mut device) = start();
    assert_eq!(device.transmit_frame(&[1; 60]), Ok(()));
    unsafe { (*device.tx_descriptor(0)).status = DESCRIPTOR_DD };
    device.registers.writes.clear();
    device.complete_transmits();
    assert_eq!(device.tx_tail, 1);
    assert!(device.registers.writes.is_empty());
}

#[test]
fn a_frame_is_copied_and_its_descriptor_given_back_also_after_an_error() {
    let (_memory, mut device) = start();
    let mut buffer = [0; 64];
    assert_eq!(device.receive(&mut buffer), Ok(None));
    device.registers.values.insert(RDH, 2);
    for (index, length) in [(0, 60), (1, 65)] {
        unsafe {
            device.rx_buffer(index).write_bytes(7, 60);
            (*device.rx_descriptor(index)).length = length;
            (*device.rx_descriptor(index)).status = DESCRIPTOR_DD;
        }
    }
    assert_eq!(device.receive(&mut buffer), Ok(Some(60)));
    assert_eq!(buffer[..60], [7; 60]);
    assert_eq!(
        device.receive(&mut buffer),
        Err(EthernetError::BufferTooSmall)
    );
    assert_eq!(device.registers.read(RDT), 1);
    assert_eq!(device.rx_head, 2);
    assert_eq!(unsafe { (*device.rx_descriptor(1)).status }, 0);
}

#[test]
fn link_status_uses_the_device_link_up_bit() {
    let (_memory, mut device) = start();
    assert!(!device.link_up());
    device.registers.values.insert(STATUS, STATUS_LU << 1);
    assert!(!device.link_up());
    device.registers.values.insert(STATUS, STATUS_LU);
    assert!(device.link_up());
}

#[test]
fn receive_length_validation_is_bounded_and_classifies_errors() {
    assert_eq!(checked_rx_length(60, 0, 64), Ok(60));
    assert_eq!(
        checked_rx_length(0, 0, 64),
        Err(EthernetError::InvalidCount)
    );
    assert_eq!(
        checked_rx_length(60, 1, 64),
        Err(EthernetError::InvalidCount)
    );
    assert_eq!(
        checked_rx_length(65, 0, 64),
        Err(EthernetError::BufferTooSmall)
    );
    assert_eq!(
        checked_rx_length(u16::MAX as usize, 0, BUFFER_SIZE),
        Err(EthernetError::BufferTooSmall)
    );
}

#[test]
fn receive_requires_a_device_head_and_done_descriptor() {
    assert!(!rx_is_ready(0, 0, true));
    assert!(!rx_is_ready(0, 1, false));
    assert!(rx_is_ready(0, 1, true));
    assert!(!rx_is_ready(RX_COUNT, 1, true));
    assert!(!rx_is_ready(0, RX_COUNT, true));
}
