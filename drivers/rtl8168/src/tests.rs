use std::boxed::Box;
use std::collections::BTreeMap;

use super::*;

const BUS: u64 = 0x1_2345_0000;

/// Every register as a number of up to 32 bits.
#[derive(Default)]
struct Fake {
    values: BTreeMap<u32, u32>,
    stuck_in_reset: bool,
}

impl Registers for Fake {
    fn read8(&mut self, offset: u32) -> u8 {
        self.read32(offset) as u8
    }

    fn read16(&mut self, offset: u32) -> u16 {
        self.read32(offset) as u16
    }

    fn read32(&mut self, offset: u32) -> u32 {
        *self.values.get(&offset).unwrap_or(&0)
    }

    fn write8(&mut self, offset: u32, mut value: u8) {
        if offset == COMMAND && !self.stuck_in_reset {
            value &= !COMMAND_RESET;
        }
        self.write32(offset, value.into());
    }

    fn write16(&mut self, offset: u32, value: u16) {
        self.write32(offset, value.into());
    }

    fn write32(&mut self, offset: u32, value: u32) {
        self.values.insert(offset, value);
    }
}

fn start(cplus_8139: bool) -> (Box<DmaMemory>, Device<Fake>) {
    let mut memory = Box::new(DmaMemory::EMPTY);
    let pointer = NonNull::from(&mut *memory);
    let mut device = unsafe { Device::new(Fake::default(), pointer, BUS, cplus_8139) };
    device.start();
    (memory, device)
}

#[test]
fn a_card_stuck_in_reset_or_without_an_address_is_refused() {
    let mut fake = Fake {
        stuck_in_reset: true,
        ..Fake::default()
    };
    fake.values.insert(0, 2);
    assert_eq!(reset(&mut fake), None);
    assert_eq!(reset(&mut Fake::default()), None);
    let mut fake = Fake::default();
    fake.values.insert(0, 2);
    assert_eq!(reset(&mut fake), Some([2, 0, 0, 0, 0, 0]));
}

#[test]
fn the_card_gets_bus_addresses_not_pointers() {
    let (_memory, mut device) = start(false);
    let rx_buffers = BUS + offset_of!(DmaMemory, rx_buffers) as u64;
    let last = unsafe { device.rx_descriptor(RX_COUNT - 1).read() };
    assert_eq!(
        last.address,
        rx_buffers + ((RX_COUNT - 1) * BUFFER_SIZE) as u64
    );
    assert_eq!(device.registers.read32(RX_RING_LOW), BUS as u32);
    assert_eq!(device.registers.read32(RX_RING_HIGH), 1);
    assert_eq!(device.transmit_frame(&[1; 14]), Ok(()));
    let sent = unsafe { device.tx_descriptor(0).read() };
    assert_eq!(sent.address, BUS + offset_of!(DmaMemory, tx_buffers) as u64);
    assert_eq!(sent.options & LENGTH_MASK, MINIMUM_FRAME as u32);
}

#[test]
fn a_full_transmit_ring_refuses_until_the_card_is_done() {
    let (_memory, mut device) = start(true);
    for _ in 0..TX_COUNT {
        assert_eq!(device.transmit_frame(&[1; 60]), Ok(()));
    }
    assert_eq!(device.registers.read8(TX_POLL_8139), NORMAL_PRIORITY_POLL);
    assert_eq!(
        device.transmit_frame(&[1; 60]),
        Err(EthernetError::Device(()))
    );
    unsafe { (*device.tx_descriptor(0)).options = 0 };
    assert_eq!(device.transmit_frame(&[1; 60]), Ok(()));
    assert_eq!(
        device.transmit_frame(&[0; BUFFER_SIZE + 1]),
        Err(EthernetError::InvalidCount)
    );
}

#[test]
fn a_frame_is_copied_and_its_descriptor_given_back() {
    let (_memory, mut device) = start(false);
    let mut buffer = [0; 64];
    assert_eq!(device.receive(&mut buffer), Ok(None));
    unsafe {
        device.rx_buffer(0).write_bytes(7, 60);
        (*device.rx_descriptor(0)).options = FIRST | LAST | 64;
    }
    assert_eq!(device.receive(&mut buffer), Ok(Some(60)));
    assert_eq!(buffer[..60], [7; 60]);
    assert_eq!(unsafe { (*device.rx_descriptor(0)).options } & OWN, OWN);
    assert_eq!(device.rx_head, 1);
}

#[test]
fn a_received_frame_is_reported_without_its_crc() {
    assert_eq!(received_length(FIRST | LAST | 64, 2048), Ok(60));
    assert_eq!(received_length(FIRST | LAST | END_OF_RING | 64, 60), Ok(60));
    assert_eq!(
        received_length(FIRST | LAST | 64, 59),
        Err(EthernetError::BufferTooSmall)
    );
    for bad in [
        FIRST | 64,
        LAST | 64,
        FIRST | LAST | 4,
        FIRST | LAST | RX_ERROR | 64,
    ] {
        assert_eq!(received_length(bad, 2048), Err(EthernetError::InvalidCount));
    }
}

#[test]
fn only_the_last_descriptor_ends_the_ring() {
    assert_eq!(end_mark(0, TX_COUNT), 0);
    assert_eq!(end_mark(TX_COUNT - 1, TX_COUNT), END_OF_RING);
}
