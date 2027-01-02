//! Realtek gigabit Ethernet (RTL8168/8111), and the RTL8139C+ that QEMU emulates and
//! that uses the same descriptors. The adapter is polled, so it needs no interrupt
//! line.
//!
//! The crate knows nothing of a kernel. Its user supplies the [`Registers`] and the
//! [`DmaMemory`], finds the card and lets it use the bus: first [`reset`], then
//! [`Device::new`], then bus mastering, then [`Device::start`].

#![no_std]

#[cfg(test)]
extern crate std;
#[cfg(test)]
mod tests;

use core::mem::offset_of;
use core::ptr::{addr_of, addr_of_mut, NonNull};
use core::sync::atomic::{compiler_fence, Ordering};

use mantos_core::{Ethernet, EthernetError};

pub const VENDOR_REALTEK: u16 = 0x10ec;
pub const DEVICE_8168: u16 = 0x8168;
pub const DEVICE_8139: u16 = 0x8139;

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

pub const RX_COUNT: usize = 64;
const TX_COUNT: usize = 16;
pub const BUFFER_SIZE: usize = 2048;
/// The longest frame the card accepts: an Ethernet frame with a VLAN tag and CRC.
const LARGEST_RECEIVE: u16 = 1536;

/// The memory registers of the card, by their offset.
pub trait Registers {
    fn read8(&mut self, offset: u32) -> u8;
    fn read16(&mut self, offset: u32) -> u16;
    fn read32(&mut self, offset: u32) -> u32;
    fn write8(&mut self, offset: u32, value: u8);
    fn write16(&mut self, offset: u32, value: u16);
    fn write32(&mut self, offset: u32, value: u32);
}

#[repr(C)]
#[derive(Clone, Copy)]
struct Descriptor {
    options: u32,
    vlan: u32,
    address: u64,
}

const EMPTY: Descriptor = Descriptor {
    options: 0,
    vlan: 0,
    address: 0,
};

#[repr(C, align(256))]
struct Ring<const COUNT: usize>([Descriptor; COUNT]);
#[repr(C, align(2048))]
struct Buffers<const COUNT: usize>([[u8; BUFFER_SIZE]; COUNT]);

/// Everything the card reads and writes. It must be physically contiguous.
#[repr(C)]
pub struct DmaMemory {
    rx_ring: Ring<RX_COUNT>,
    tx_ring: Ring<TX_COUNT>,
    rx_buffers: Buffers<RX_COUNT>,
    tx_buffers: Buffers<TX_COUNT>,
}

impl DmaMemory {
    pub const EMPTY: Self = Self {
        rx_ring: Ring([EMPTY; RX_COUNT]),
        tx_ring: Ring([EMPTY; TX_COUNT]),
        rx_buffers: Buffers([[0; BUFFER_SIZE]; RX_COUNT]),
        tx_buffers: Buffers([[0; BUFFER_SIZE]; TX_COUNT]),
    };
}

/// Silences and resets the card and returns its address. `None` if it does not
/// come out of the reset or has no usable address.
pub fn reset(registers: &mut impl Registers) -> Option<[u8; 6]> {
    registers.write16(INTERRUPT_MASK, 0);
    registers.write8(COMMAND, COMMAND_RESET);
    let mut reset = false;
    for _ in 0..1_000_000 {
        if registers.read8(COMMAND) & COMMAND_RESET == 0 {
            reset = true;
            break;
        }
    }
    if !reset {
        return None;
    }
    let mut mac = [0u8; 6];
    for (index, byte) in mac.iter_mut().enumerate() {
        *byte = registers.read8(index as u32);
    }
    if mac.iter().all(|byte| *byte == 0) || mac.iter().all(|byte| *byte == 0xff) {
        return None;
    }
    Some(mac)
}

/// The options of a descriptor that the card may use again.
fn end_mark(index: usize, count: usize) -> u32 {
    if index + 1 == count {
        END_OF_RING
    } else {
        0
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

/// A card and its rings.
pub struct Device<R> {
    registers: R,
    memory: NonNull<DmaMemory>,
    bus_address: u64,
    rx_head: usize,
    tx_head: usize,
    /// An RTL8139C+: the transmit poll register is elsewhere, and there is no PHY to
    /// set up.
    cplus_8139: bool,
}

impl<R: Registers> Device<R> {
    /// Prepares the rings of a card that was [`reset`] and does not use the bus yet.
    /// It must be [`start`](Self::start)ed before anything else.
    ///
    /// # Safety
    ///
    /// `memory` must be aligned, belong to this device alone for as long as the card
    /// runs, and the card must reach its first byte at `bus_address` without gaps.
    pub unsafe fn new(
        registers: R,
        memory: NonNull<DmaMemory>,
        bus_address: u64,
        cplus_8139: bool,
    ) -> Self {
        let mut device = Self {
            registers,
            memory,
            bus_address,
            rx_head: 0,
            tx_head: 0,
            cplus_8139,
        };
        for index in 0..RX_COUNT {
            device.give_rx_descriptor(index);
        }
        for index in 0..TX_COUNT {
            unsafe { device.tx_descriptor(index).write_volatile(EMPTY) };
        }
        device
    }

    /// Starts the card, which may use the bus by now.
    pub fn start(&mut self) {
        let receive = self.bus_address + offset_of!(DmaMemory, rx_ring) as u64;
        let transmit = self.bus_address + offset_of!(DmaMemory, tx_ring) as u64;
        let registers = &mut self.registers;
        registers.write8(CONFIG_LOCK, UNLOCK);
        if self.cplus_8139 {
            // Turn on descriptors for both directions.
            registers.write16(CPLUS_COMMAND, 0x0003);
        } else {
            let misc = registers.read32(MISC);
            registers.write32(MISC, misc & !RX_DATA_GATED);
            let command = registers.read16(CPLUS_COMMAND);
            registers.write16(CPLUS_COMMAND, command);
            registers.write16(RX_MAX_SIZE, LARGEST_RECEIVE);
            registers.write8(TX_MAX_SIZE, 0x3b);
        }
        compiler_fence(Ordering::Release);
        registers.write32(TX_RING_HIGH, (transmit >> 32) as u32);
        registers.write32(TX_RING_LOW, transmit as u32);
        registers.write32(RX_RING_HIGH, (receive >> 32) as u32);
        registers.write32(RX_RING_LOW, receive as u32);
        registers.write8(COMMAND, COMMAND_RX_TX);
        registers.write32(TX_CONFIG, TX_CONFIG_VALUE);
        registers.write32(RX_CONFIG, RX_CONFIG_VALUE);
        // Accept all multicast addresses.
        registers.write32(0x08, u32::MAX);
        registers.write32(0x0c, u32::MAX);
        registers.write16(INTERRUPT_STATUS, 0xffff);
        registers.write8(CONFIG_LOCK, 0);
        if !self.cplus_8139 && !self.link_up() {
            self.restart_phy();
        }
    }

    /// Wakes the PHY of an RTL8168g or later and lets it negotiate the link again.
    fn restart_phy(&mut self) {
        self.registers.write32(
            GPHY_OCP,
            OWN | PHY_CONTROL_OCP << 15 | PHY_RESTART_NEGOTIATION,
        );
        for _ in 0..100_000 {
            if self.registers.read32(GPHY_OCP) & OWN == 0 {
                break;
            }
        }
    }

    /// Whether the cable is connected and the link negotiated.
    pub fn link_up(&mut self) -> bool {
        // The emulated 8139 has no such register; its link is always there.
        self.cplus_8139 || self.registers.read8(PHY_STATUS) & LINK_STATUS != 0
    }

    pub fn acknowledge_interrupts(&mut self) {
        let status = self.registers.read16(INTERRUPT_STATUS);
        self.registers.write16(INTERRUPT_STATUS, status);
    }

    fn rx_descriptor(&self, index: usize) -> *mut Descriptor {
        unsafe {
            addr_of_mut!((*self.memory.as_ptr()).rx_ring.0)
                .cast::<Descriptor>()
                .add(index)
        }
    }

    fn tx_descriptor(&self, index: usize) -> *mut Descriptor {
        unsafe {
            addr_of_mut!((*self.memory.as_ptr()).tx_ring.0)
                .cast::<Descriptor>()
                .add(index)
        }
    }

    fn rx_buffer(&self, index: usize) -> *mut u8 {
        unsafe {
            addr_of_mut!((*self.memory.as_ptr()).rx_buffers.0)
                .cast::<u8>()
                .add(index * BUFFER_SIZE)
        }
    }

    fn tx_buffer(&self, index: usize) -> *mut u8 {
        unsafe {
            addr_of_mut!((*self.memory.as_ptr()).tx_buffers.0)
                .cast::<u8>()
                .add(index * BUFFER_SIZE)
        }
    }

    fn give_rx_descriptor(&mut self, index: usize) {
        let descriptor = self.rx_descriptor(index);
        let options = OWN | end_mark(index, RX_COUNT) | BUFFER_SIZE as u32;
        let address =
            self.bus_address + (offset_of!(DmaMemory, rx_buffers) + index * BUFFER_SIZE) as u64;
        unsafe {
            addr_of_mut!((*descriptor).vlan).write_volatile(0);
            addr_of_mut!((*descriptor).address).write_volatile(address);
            compiler_fence(Ordering::Release);
            addr_of_mut!((*descriptor).options).write_volatile(options);
        }
    }
}

impl<R: Registers> Ethernet for Device<R> {
    type Error = ();

    fn receive(&mut self, buffer: &mut [u8]) -> Result<Option<usize>, EthernetError<()>> {
        let head = self.rx_head;
        let options = unsafe { addr_of!((*self.rx_descriptor(head)).options).read_volatile() };
        if options & OWN != 0 {
            return Ok(None);
        }
        compiler_fence(Ordering::Acquire);
        let result = received_length(options, buffer.len());
        if let Ok(length) = result {
            unsafe {
                core::ptr::copy_nonoverlapping(self.rx_buffer(head), buffer.as_mut_ptr(), length);
            }
        }
        self.give_rx_descriptor(head);
        self.rx_head = (head + 1) % RX_COUNT;
        result.map(Some)
    }

    fn transmit_frame(&mut self, frame: &[u8]) -> Result<(), EthernetError<()>> {
        if frame.is_empty() || frame.len() > BUFFER_SIZE {
            return Err(EthernetError::InvalidCount);
        }
        let index = self.tx_head;
        let descriptor = self.tx_descriptor(index);
        let options = unsafe { addr_of!((*descriptor).options).read_volatile() };
        if options & OWN != 0 {
            return Err(EthernetError::Device(()));
        }
        let length = frame.len().max(MINIMUM_FRAME);
        let address =
            self.bus_address + (offset_of!(DmaMemory, tx_buffers) + index * BUFFER_SIZE) as u64;
        unsafe {
            core::ptr::write_bytes(self.tx_buffer(index), 0, length);
            core::ptr::copy_nonoverlapping(frame.as_ptr(), self.tx_buffer(index), frame.len());
            addr_of_mut!((*descriptor).vlan).write_volatile(0);
            addr_of_mut!((*descriptor).address).write_volatile(address);
            compiler_fence(Ordering::Release);
            addr_of_mut!((*descriptor).options)
                .write_volatile(OWN | FIRST | LAST | end_mark(index, TX_COUNT) | length as u32);
        }
        self.tx_head = (index + 1) % TX_COUNT;
        compiler_fence(Ordering::SeqCst);
        let poll = if self.cplus_8139 {
            TX_POLL_8139
        } else {
            TX_POLL_8168
        };
        self.registers.write8(poll, NORMAL_PRIORITY_POLL);
        Ok(())
    }
}
