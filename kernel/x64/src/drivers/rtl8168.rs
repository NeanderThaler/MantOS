//! Realtek gigabit Ethernet (RTL8168/8111), and the RTL8139C+ that QEMU emulates and
//! that uses the same descriptors. The adapter is polled at every timer tick, so it
//! needs no interrupt line.

use core::sync::atomic::{compiler_fence, Ordering};

use mantos_core::{Ethernet, EthernetError};

use crate::drivers::{e1000, pci};

const VENDOR_REALTEK: u16 = 0x10ec;
const DEVICE_8168: u16 = 0x8168;
const DEVICE_8139: u16 = 0x8139;
const PCI_COMMAND: u8 = 0x04;
const PCI_COMMAND_IO: u16 = 1 << 0;
const PCI_COMMAND_MEMORY: u16 = 1 << 1;
const PCI_COMMAND_BUS_MASTER: u16 = 1 << 2;

const TX_RING_LOW: u32 = 0x20;
const TX_RING_HIGH: u32 = 0x24;
const COMMAND: u32 = 0x37;
const TX_POLL_8168: u32 = 0x38;
const INTERRUPT_MASK: u32 = 0x3c;
const INTERRUPT_STATUS: u32 = 0x3e;
const TX_CONFIG: u32 = 0x40;
const RX_CONFIG: u32 = 0x44;
const CONFIG_LOCK: u32 = 0x50;
const PHY_STATUS: u32 = 0x6c;
const GPHY_OCP: u32 = 0xb8;
const TX_POLL_8139: u32 = 0xd9;
const RX_MAX_SIZE: u32 = 0xda;
const CPLUS_COMMAND: u32 = 0xe0;
const RX_RING_LOW: u32 = 0xe4;
const RX_RING_HIGH: u32 = 0xe8;
const TX_MAX_SIZE: u32 = 0xec;
const MISC: u32 = 0xf0;

const COMMAND_RESET: u8 = 0x10;
const COMMAND_RX_TX: u8 = 0x0c;
const NORMAL_PRIORITY_POLL: u8 = 0x40;
const UNLOCK: u8 = 0xc0;
/// Unlimited DMA bursts, no receive threshold; own address, broadcast and multicast.
const RX_CONFIG_VALUE: u32 = 0xe70e;
const TX_CONFIG_VALUE: u32 = 0x0300_0700;
const LINK_STATUS: u8 = 0x02;
/// Gate that newer chips keep closed until the driver opens it.
const RX_DATA_GATED: u32 = 1 << 19;
/// The PHY's control register, and "negotiate again" without power-down.
const PHY_CONTROL_OCP: u32 = 0xa400;
const PHY_RESTART_NEGOTIATION: u32 = 0x1200;

const OWN: u32 = 1 << 31;
const END_OF_RING: u32 = 1 << 30;
const FIRST: u32 = 1 << 29;
const LAST: u32 = 1 << 28;
const RX_ERROR: u32 = 1 << 21;
const LENGTH_MASK: u32 = 0x3fff;
const CRC: usize = 4;
const MINIMUM_FRAME: usize = 60;

const RX_COUNT: usize = 64;
const TX_COUNT: usize = 16;
const BUFFER_SIZE: usize = 2048;
/// The longest frame the card accepts: an Ethernet frame with a VLAN tag and CRC.
const LARGEST_RECEIVE: u16 = 1536;

#[repr(C)]
#[derive(Clone, Copy)]
struct Descriptor {
    options: u32,
    vlan: u32,
    address: u64,
}

const EMPTY: Descriptor = Descriptor { options: 0, vlan: 0, address: 0 };

#[repr(align(256))]
struct RxRing([Descriptor; RX_COUNT]);
#[repr(align(256))]
struct TxRing([Descriptor; TX_COUNT]);
#[repr(align(2048))]
struct RxBuffers([[u8; BUFFER_SIZE]; RX_COUNT]);
#[repr(align(2048))]
struct TxBuffers([[u8; BUFFER_SIZE]; TX_COUNT]);

static mut RX_RING: RxRing = RxRing([EMPTY; RX_COUNT]);
static mut TX_RING: TxRing = TxRing([EMPTY; TX_COUNT]);
static mut RX_BUFFERS: RxBuffers = RxBuffers([[0; BUFFER_SIZE]; RX_COUNT]);
static mut TX_BUFFERS: TxBuffers = TxBuffers([[0; BUFFER_SIZE]; TX_COUNT]);
static mut RX_FRAME: [u8; BUFFER_SIZE] = [0; BUFFER_SIZE];

static mut MMIO_BASE: u64 = 0;
static mut MAC: [u8; 6] = [0; 6];
static mut RX_HEAD: usize = 0;
static mut TX_HEAD: usize = 0;
static mut INITIALIZED: bool = false;
/// An RTL8139C+: the transmit poll register is elsewhere, and there is no PHY to set up.
static mut CPLUS_8139: bool = false;

fn read8(offset: u32) -> u8 {
    unsafe { core::ptr::read_volatile((MMIO_BASE + u64::from(offset)) as *const u8) }
}

fn read16(offset: u32) -> u16 {
    unsafe { core::ptr::read_volatile((MMIO_BASE + u64::from(offset)) as *const u16) }
}

fn read32(offset: u32) -> u32 {
    unsafe { core::ptr::read_volatile((MMIO_BASE + u64::from(offset)) as *const u32) }
}

fn write8(offset: u32, value: u8) {
    unsafe { core::ptr::write_volatile((MMIO_BASE + u64::from(offset)) as *mut u8, value) }
}

fn write16(offset: u32, value: u16) {
    unsafe { core::ptr::write_volatile((MMIO_BASE + u64::from(offset)) as *mut u16, value) }
}

fn write32(offset: u32, value: u32) {
    unsafe { core::ptr::write_volatile((MMIO_BASE + u64::from(offset)) as *mut u32, value) }
}

fn rx_descriptor(index: usize) -> *mut Descriptor {
    unsafe { core::ptr::addr_of_mut!(RX_RING.0).cast::<Descriptor>().add(index) }
}

fn tx_descriptor(index: usize) -> *mut Descriptor {
    unsafe { core::ptr::addr_of_mut!(TX_RING.0).cast::<Descriptor>().add(index) }
}

fn rx_buffer(index: usize) -> *mut u8 {
    unsafe { core::ptr::addr_of_mut!(RX_BUFFERS.0).cast::<u8>().add(index * BUFFER_SIZE) }
}

fn tx_buffer(index: usize) -> *mut u8 {
    unsafe { core::ptr::addr_of_mut!(TX_BUFFERS.0).cast::<u8>().add(index * BUFFER_SIZE) }
}

/// The options of a descriptor that the card may use again.
fn end_mark(index: usize, count: usize) -> u32 {
    if index + 1 == count { END_OF_RING } else { 0 }
}

fn give_rx_descriptor(index: usize) {
    let descriptor = rx_descriptor(index);
    let options = OWN | end_mark(index, RX_COUNT) | BUFFER_SIZE as u32;
    unsafe {
        core::ptr::addr_of_mut!((*descriptor).vlan).write_volatile(0);
        core::ptr::addr_of_mut!((*descriptor).address).write_volatile(rx_buffer(index) as u64);
        compiler_fence(Ordering::Release);
        core::ptr::addr_of_mut!((*descriptor).options).write_volatile(options);
    }
}

/// The length of a received frame without its CRC, or why it cannot be used.
fn received_length(options: u32, capacity: usize) -> Result<usize, EthernetError<()>> {
    let length = (options & LENGTH_MASK) as usize;
    let whole = options & (FIRST | LAST) == FIRST | LAST;
    if !whole || options & RX_ERROR != 0 || length <= CRC || length > BUFFER_SIZE {
        return Err(EthernetError::InvalidCount);
    }
    if length - CRC > capacity {
        return Err(EthernetError::BufferTooSmall);
    }
    Ok(length - CRC)
}

/// First and last byte of the memory the card reads and writes.
pub fn dma_regions() -> [(u64, usize); 4] {
    [
        (core::ptr::addr_of!(RX_RING) as u64, core::mem::size_of::<RxRing>()),
        (core::ptr::addr_of!(TX_RING) as u64, core::mem::size_of::<TxRing>()),
        (core::ptr::addr_of!(RX_BUFFERS) as u64, core::mem::size_of::<RxBuffers>()),
        (core::ptr::addr_of!(TX_BUFFERS) as u64, core::mem::size_of::<TxBuffers>()),
    ]
}

/// The adapter and the PCI register that holds the address of its memory registers.
fn find() -> Option<(pci::PciDevice, u8, bool)> {
    if let Some(device) = pci::find(VENDOR_REALTEK, DEVICE_8168) {
        return Some((device, 0x18, false));
    }
    let device = pci::find(VENDOR_REALTEK, DEVICE_8139)?;
    // Only revision 0x20 and later know descriptors.
    let revision = pci::read32(device.bus, device.slot, device.function, 0x08) as u8;
    (revision >= 0x20).then_some((device, 0x14, true))
}

/// Wakes the PHY of an RTL8168g or later and lets it negotiate the link again.
fn restart_phy() {
    write32(GPHY_OCP, OWN | PHY_CONTROL_OCP << 15 | PHY_RESTART_NEGOTIATION);
    for _ in 0..100_000 {
        if read32(GPHY_OCP) & OWN == 0 {
            break;
        }
    }
}

pub fn init() -> bool {
    if unsafe { INITIALIZED } {
        return true;
    }
    let Some((device, bar_offset, cplus_8139)) = find() else {
        return false;
    };
    let bar = pci::read32(device.bus, device.slot, device.function, bar_offset);
    // A memory BAR below 4 GiB.
    let above = if bar & 0x6 == 0x4 {
        pci::read32(device.bus, device.slot, device.function, bar_offset + 4)
    } else {
        0
    };
    if bar & 1 != 0 || above != 0 || bar & !0xf == 0 {
        return false;
    }
    let Some(base) = e1000::map_mmio(u64::from(bar & !0xf)) else {
        return false;
    };
    unsafe {
        MMIO_BASE = base;
        CPLUS_8139 = cplus_8139;
    }
    let command = device.command | PCI_COMMAND_IO | PCI_COMMAND_MEMORY;
    pci::write16(device.bus, device.slot, device.function, PCI_COMMAND,
        command & !PCI_COMMAND_BUS_MASTER);

    write16(INTERRUPT_MASK, 0);
    write8(COMMAND, COMMAND_RESET);
    let mut reset = false;
    for _ in 0..1_000_000 {
        if read8(COMMAND) & COMMAND_RESET == 0 {
            reset = true;
            break;
        }
    }
    if !reset {
        return false;
    }
    let mut mac = [0u8; 6];
    for (index, byte) in mac.iter_mut().enumerate() {
        *byte = read8(index as u32);
    }
    if mac.iter().all(|byte| *byte == 0) || mac.iter().all(|byte| *byte == 0xff) {
        return false;
    }
    unsafe { MAC = mac };

    for index in 0..RX_COUNT {
        give_rx_descriptor(index);
    }
    for index in 0..TX_COUNT {
        unsafe { tx_descriptor(index).write_volatile(EMPTY) };
    }
    pci::write16(device.bus, device.slot, device.function, PCI_COMMAND,
        command | PCI_COMMAND_BUS_MASTER);

    write8(CONFIG_LOCK, UNLOCK);
    if cplus_8139 {
        // Turn on descriptors for both directions.
        write16(CPLUS_COMMAND, 0x0003);
    } else {
        write32(MISC, read32(MISC) & !RX_DATA_GATED);
        write16(CPLUS_COMMAND, read16(CPLUS_COMMAND));
        write16(RX_MAX_SIZE, LARGEST_RECEIVE);
        write8(TX_MAX_SIZE, 0x3b);
    }
    compiler_fence(Ordering::Release);
    let receive = rx_descriptor(0) as u64;
    let transmit = tx_descriptor(0) as u64;
    write32(TX_RING_HIGH, (transmit >> 32) as u32);
    write32(TX_RING_LOW, transmit as u32);
    write32(RX_RING_HIGH, (receive >> 32) as u32);
    write32(RX_RING_LOW, receive as u32);
    write8(COMMAND, COMMAND_RX_TX);
    write32(TX_CONFIG, TX_CONFIG_VALUE);
    write32(RX_CONFIG, RX_CONFIG_VALUE);
    // Accept all multicast addresses.
    write32(0x08, u32::MAX);
    write32(0x0c, u32::MAX);
    write16(INTERRUPT_STATUS, 0xffff);
    write8(CONFIG_LOCK, 0);
    if !cplus_8139 && !link_up_now() {
        restart_phy();
    }
    unsafe { INITIALIZED = true };
    true
}

fn link_up_now() -> bool {
    read8(PHY_STATUS) & LINK_STATUS != 0
}

/// Whether the cable is connected and the link negotiated.
pub fn link_up() -> bool {
    // The emulated 8139 has no such register; its link is always there.
    unsafe { INITIALIZED && (CPLUS_8139 || link_up_now()) }
}

pub fn initialized() -> bool {
    unsafe { INITIALIZED }
}

pub fn mac_address() -> [u8; 6] {
    unsafe { MAC }
}

pub struct Adapter;

impl Ethernet for Adapter {
    type Error = ();

    fn receive(&mut self, buffer: &mut [u8]) -> Result<Option<usize>, EthernetError<()>> {
        if !initialized() {
            return Err(EthernetError::Device(()));
        }
        let head = unsafe { RX_HEAD };
        let options =
            unsafe { core::ptr::addr_of!((*rx_descriptor(head)).options).read_volatile() };
        if options & OWN != 0 {
            return Ok(None);
        }
        compiler_fence(Ordering::Acquire);
        let result = received_length(options, buffer.len());
        if let Ok(length) = result {
            unsafe {
                core::ptr::copy_nonoverlapping(rx_buffer(head), buffer.as_mut_ptr(), length);
            }
        }
        give_rx_descriptor(head);
        unsafe { RX_HEAD = (head + 1) % RX_COUNT };
        result.map(Some)
    }

    fn transmit_frame(&mut self, frame: &[u8]) -> Result<(), EthernetError<()>> {
        if !initialized() {
            return Err(EthernetError::Device(()));
        }
        if frame.is_empty() || frame.len() > BUFFER_SIZE {
            return Err(EthernetError::InvalidCount);
        }
        let index = unsafe { TX_HEAD };
        let descriptor = tx_descriptor(index);
        let options = unsafe { core::ptr::addr_of!((*descriptor).options).read_volatile() };
        if options & OWN != 0 {
            return Err(EthernetError::Device(()));
        }
        let length = frame.len().max(MINIMUM_FRAME);
        unsafe {
            core::ptr::write_bytes(tx_buffer(index), 0, length);
            core::ptr::copy_nonoverlapping(frame.as_ptr(), tx_buffer(index), frame.len());
            core::ptr::addr_of_mut!((*descriptor).vlan).write_volatile(0);
            core::ptr::addr_of_mut!((*descriptor).address).write_volatile(tx_buffer(index) as u64);
            compiler_fence(Ordering::Release);
            core::ptr::addr_of_mut!((*descriptor).options).write_volatile(
                OWN | FIRST | LAST | end_mark(index, TX_COUNT) | length as u32,
            );
            TX_HEAD = (index + 1) % TX_COUNT;
        }
        compiler_fence(Ordering::SeqCst);
        let poll = if unsafe { CPLUS_8139 } { TX_POLL_8139 } else { TX_POLL_8168 };
        write8(poll, NORMAL_PRIORITY_POLL);
        Ok(())
    }
}

pub fn poll() {
    if !initialized() {
        return;
    }
    write16(INTERRUPT_STATUS, read16(INTERRUPT_STATUS));
    let mut adapter = Adapter;
    let buffer = unsafe { &mut *core::ptr::addr_of_mut!(RX_FRAME) };
    for _ in 0..RX_COUNT {
        match adapter.receive(buffer) {
            Ok(Some(length)) => crate::net::receive_frame(&buffer[..length]),
            Ok(None) => break,
            Err(EthernetError::BufferTooSmall | EthernetError::InvalidCount) => {}
            Err(_) => break,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_received_frame_is_reported_without_its_crc() {
        assert_eq!(received_length(FIRST | LAST | 64, 2048), Ok(60));
        assert_eq!(received_length(FIRST | LAST | END_OF_RING | 64, 60), Ok(60));
        assert_eq!(received_length(FIRST | LAST | 64, 59), Err(EthernetError::BufferTooSmall));
        for bad in [FIRST | 64, LAST | 64, FIRST | LAST | 4, FIRST | LAST | RX_ERROR | 64] {
            assert_eq!(received_length(bad, 2048), Err(EthernetError::InvalidCount));
        }
    }

    #[test]
    fn only_the_last_descriptor_ends_the_ring() {
        assert_eq!(end_mark(0, TX_COUNT), 0);
        assert_eq!(end_mark(TX_COUNT - 1, TX_COUNT), END_OF_RING);
    }
}
