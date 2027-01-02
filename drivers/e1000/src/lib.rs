//! Intel e1000 and e1000e gigabit Ethernet.
//!
//! The crate knows nothing of a kernel. Its user supplies the [`Registers`] and the
//! [`DmaMemory`], finds the card and lets it use the bus: first [`reset`], then bus
//! mastering, then [`Device::start`].

#![no_std]

#[cfg(test)]
extern crate std;
#[cfg(test)]
mod tests;

use core::mem::{offset_of, size_of};
use core::ptr::{addr_of, addr_of_mut, NonNull};
use core::sync::atomic::{compiler_fence, Ordering};

use mantos_core::{Ethernet, EthernetError};

pub const VENDOR_INTEL: u16 = 0x8086;
pub const DEVICE_E1000: u16 = 0x100e;
pub const DEVICE_E1000E: u16 = 0x10d3;

const CTRL: u32 = 0x0000;
const STATUS: u32 = 0x0008;
const RCTL: u32 = 0x0100;
const TCTL: u32 = 0x0400;
const TIPG: u32 = 0x0410;
const IMS: u32 = 0x00d0;
const IMC: u32 = 0x00d8;
const RDBAL: u32 = 0x2800;
const RDBAH: u32 = 0x2804;
const RDLEN: u32 = 0x2808;
const RDH: u32 = 0x2810;
const RDT: u32 = 0x2818;
const TDBAL: u32 = 0x3800;
const TDBAH: u32 = 0x3804;
const TDLEN: u32 = 0x3808;
const TDH: u32 = 0x3810;
const TDT: u32 = 0x3818;
const RXDCTL: u32 = 0x2828;
const TXDCTL: u32 = 0x3828;
const RAL0: u32 = 0x5400;
const RAH0: u32 = 0x5404;
const ICR: u32 = 0x00c0;

const CTRL_RST: u32 = 1 << 26;
const STATUS_LU: u32 = 1 << 1;
const RCTL_EN: u32 = 1 << 1;
const RCTL_MPE: u32 = 1 << 4; // IPv6 solicited-node multicast
const RCTL_BAM: u32 = 1 << 15;
const RCTL_SECRC: u32 = 1 << 26;
const TCTL_EN: u32 = 1 << 1;
const TCTL_PSP: u32 = 1 << 3;
const RAH_AV: u32 = 1 << 31;
const IMS_TXDW: u32 = 1 << 0;
const IMS_TXQE: u32 = 1 << 1;
const IMS_LSC: u32 = 1 << 2;
const IMS_RXSEQ: u32 = 1 << 3;
const IMS_RXDMT0: u32 = 1 << 4;
const IMS_RXO: u32 = 1 << 6;
const IMS_RXT0: u32 = 1 << 7;
const DESCRIPTOR_DD: u8 = 1;
const QUEUE_ENABLE: u32 = 1 << 25;
const TX_CMD: u8 = (1 << 0) | (1 << 3);
const IRQ_MASK: u32 = IMS_TXDW | IMS_TXQE | IMS_LSC | IMS_RXSEQ | IMS_RXDMT0 | IMS_RXO | IMS_RXT0;

pub const RX_COUNT: usize = 16;
const TX_COUNT: usize = 16;
pub const BUFFER_SIZE: usize = 2048;

/// The memory registers of the card, by their offset.
pub trait Registers {
    fn read(&mut self, offset: u32) -> u32;
    fn write(&mut self, offset: u32, value: u32);
}

#[repr(C)]
#[derive(Clone, Copy)]
struct RxDescriptor {
    address: u64,
    length: u16,
    checksum: u16,
    status: u8,
    errors: u8,
    special: u16,
}

impl RxDescriptor {
    const EMPTY: Self = Self {
        address: 0,
        length: 0,
        checksum: 0,
        status: 0,
        errors: 0,
        special: 0,
    };
}

#[repr(C)]
#[derive(Clone, Copy)]
struct TxDescriptor {
    address: u64,
    length: u16,
    cso: u8,
    command: u8,
    status: u8,
    css: u8,
    special: u16,
}

impl TxDescriptor {
    const EMPTY: Self = Self {
        address: 0,
        length: 0,
        cso: 0,
        command: 0,
        status: 0,
        css: 0,
        special: 0,
    };
}

#[repr(C, align(128))]
struct RxRing([RxDescriptor; RX_COUNT]);
#[repr(C, align(128))]
struct TxRing([TxDescriptor; TX_COUNT]);
#[repr(C, align(2048))]
struct Buffers<const COUNT: usize>([[u8; BUFFER_SIZE]; COUNT]);

/// Everything the card reads and writes. It must be physically contiguous.
#[repr(C)]
pub struct DmaMemory {
    rx_ring: RxRing,
    tx_ring: TxRing,
    rx_buffers: Buffers<RX_COUNT>,
    tx_buffers: Buffers<TX_COUNT>,
}

impl DmaMemory {
    pub const EMPTY: Self = Self {
        rx_ring: RxRing([RxDescriptor::EMPTY; RX_COUNT]),
        tx_ring: TxRing([TxDescriptor::EMPTY; TX_COUNT]),
        rx_buffers: Buffers([[0; BUFFER_SIZE]; RX_COUNT]),
        tx_buffers: Buffers([[0; BUFFER_SIZE]; TX_COUNT]),
    };
}

/// Silences and resets the card and returns its address. `None` if it does not
/// come out of the reset or has no usable address.
pub fn reset(registers: &mut impl Registers) -> Option<[u8; 6]> {
    registers.write(IMS, 0);
    registers.write(IMC, 0xffff_ffff);
    let control = registers.read(CTRL);
    registers.write(CTRL, control | CTRL_RST);
    let mut reset = false;
    for _ in 0..100_000 {
        if registers.read(CTRL) & CTRL_RST == 0 {
            reset = true;
            break;
        }
    }
    if !reset {
        return None;
    }
    registers.write(IMC, 0xffff_ffff);
    registers.write(IMS, 0);
    let _ = registers.read(ICR);
    let ral = registers.read(RAL0);
    let rah = registers.read(RAH0);
    let mac = [
        ral as u8,
        (ral >> 8) as u8,
        (ral >> 16) as u8,
        (ral >> 24) as u8,
        rah as u8,
        (rah >> 8) as u8,
    ];
    if mac.iter().all(|byte| *byte == 0) || mac.iter().all(|byte| *byte == 0xff) {
        return None;
    }
    registers.write(
        RAL0,
        u32::from(mac[0])
            | (u32::from(mac[1]) << 8)
            | (u32::from(mac[2]) << 16)
            | (u32::from(mac[3]) << 24),
    );
    registers.write(RAH0, u32::from(mac[4]) | (u32::from(mac[5]) << 8) | RAH_AV);
    Some(mac)
}

fn rx_is_ready(head: usize, device_head: usize, descriptor_done: bool) -> bool {
    head < RX_COUNT && device_head < RX_COUNT && head != device_head && descriptor_done
}

fn checked_rx_length(
    length: usize,
    errors: u8,
    capacity: usize,
) -> Result<usize, EthernetError<()>> {
    if length == 0 || errors != 0 {
        return Err(EthernetError::InvalidCount);
    }
    if length > BUFFER_SIZE || length > capacity {
        return Err(EthernetError::BufferTooSmall);
    }
    Ok(length)
}

/// A card that is running.
pub struct Device<R> {
    registers: R,
    memory: NonNull<DmaMemory>,
    rx_head: usize,
    tx_head: usize,
    tx_tail: usize,
}

impl<R: Registers> Device<R> {
    /// Sets up the rings and starts the card, which was [`reset`] and may use the
    /// bus by now.
    ///
    /// # Safety
    ///
    /// `memory` must be aligned, belong to this device alone for as long as the card
    /// runs, and the card must reach its first byte at `bus_address` without gaps.
    pub unsafe fn start(
        registers: R,
        memory: NonNull<DmaMemory>,
        bus_address: u64,
        e1000e: bool,
    ) -> Self {
        let mut device = Self {
            registers,
            memory,
            rx_head: 0,
            tx_head: 0,
            tx_tail: 0,
        };
        let rx_ring = bus_address + offset_of!(DmaMemory, rx_ring) as u64;
        let tx_ring = bus_address + offset_of!(DmaMemory, tx_ring) as u64;
        let rx_buffers = bus_address + offset_of!(DmaMemory, rx_buffers) as u64;
        let tx_buffers = bus_address + offset_of!(DmaMemory, tx_buffers) as u64;
        for index in 0..RX_COUNT {
            unsafe {
                device.rx_descriptor(index).write(RxDescriptor {
                    address: rx_buffers + (index * BUFFER_SIZE) as u64,
                    ..RxDescriptor::EMPTY
                });
            }
        }
        for index in 0..TX_COUNT {
            unsafe {
                device.tx_descriptor(index).write(TxDescriptor {
                    address: tx_buffers + (index * BUFFER_SIZE) as u64,
                    status: DESCRIPTOR_DD,
                    ..TxDescriptor::EMPTY
                });
            }
        }
        compiler_fence(Ordering::Release);
        let registers = &mut device.registers;
        registers.write(RDBAL, rx_ring as u32);
        registers.write(RDBAH, (rx_ring >> 32) as u32);
        registers.write(RDLEN, (RX_COUNT * size_of::<RxDescriptor>()) as u32);
        registers.write(RDH, 0);
        registers.write(RDT, (RX_COUNT - 1) as u32);
        registers.write(TDBAL, tx_ring as u32);
        registers.write(TDBAH, (tx_ring >> 32) as u32);
        registers.write(TDLEN, (TX_COUNT * size_of::<TxDescriptor>()) as u32);
        registers.write(TDH, 0);
        registers.write(TDT, 0);
        registers.write(RCTL, RCTL_EN | RCTL_MPE | RCTL_BAM | RCTL_SECRC);
        registers.write(RDT, (RX_COUNT - 1) as u32);
        registers.write(TCTL, TCTL_EN | TCTL_PSP | (0x10 << 4) | (64 << 12));
        registers.write(TIPG, 10 | (8 << 10) | (6 << 20));
        if e1000e {
            let control = registers.read(RXDCTL);
            registers.write(RXDCTL, control | QUEUE_ENABLE);
            let control = registers.read(TXDCTL);
            registers.write(TXDCTL, control | QUEUE_ENABLE);
        }
        registers.write(TDT, 0);
        device
    }

    fn rx_descriptor(&self, index: usize) -> *mut RxDescriptor {
        unsafe {
            addr_of_mut!((*self.memory.as_ptr()).rx_ring.0)
                .cast::<RxDescriptor>()
                .add(index)
        }
    }

    fn tx_descriptor(&self, index: usize) -> *mut TxDescriptor {
        unsafe {
            addr_of_mut!((*self.memory.as_ptr()).tx_ring.0)
                .cast::<TxDescriptor>()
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

    /// Whether the device reports an active cable link.
    pub fn link_up(&mut self) -> bool {
        self.registers.read(STATUS) & STATUS_LU != 0
    }

    pub fn enable_interrupts(&mut self) {
        self.acknowledge_interrupts();
        self.registers.write(IMS, IRQ_MASK);
    }

    pub fn acknowledge_interrupts(&mut self) {
        let _ = self.registers.read(ICR);
    }

    /// Takes back the descriptors the card has sent. The card advances TDH while
    /// sending. Software only queues with TDT and retires descriptors after their
    /// DD bit; writing TDH here can corrupt a run.
    fn complete_transmits(&mut self) {
        while self.tx_tail != self.tx_head {
            let status =
                unsafe { addr_of!((*self.tx_descriptor(self.tx_tail)).status).read_volatile() };
            if status & DESCRIPTOR_DD == 0 {
                break;
            }
            self.tx_tail = (self.tx_tail + 1) % TX_COUNT;
        }
    }

    /// Hands a receive descriptor back to the card.
    fn give_back(&mut self, head: usize) {
        let descriptor = self.rx_descriptor(head);
        unsafe {
            (*descriptor).status = 0;
            (*descriptor).errors = 0;
        }
        self.registers.write(RDT, head as u32);
        self.rx_head = (head + 1) % RX_COUNT;
    }
}

impl<R: Registers> Ethernet for Device<R> {
    type Error = ();

    fn receive(&mut self, buffer: &mut [u8]) -> Result<Option<usize>, EthernetError<()>> {
        if buffer.is_empty() {
            return Err(EthernetError::BufferTooSmall);
        }
        self.complete_transmits();
        let head = self.rx_head;
        let device_head = self.registers.read(RDH) as usize;
        let descriptor = self.rx_descriptor(head);
        let status = unsafe { addr_of!((*descriptor).status).read_volatile() };
        if !rx_is_ready(head, device_head, status & DESCRIPTOR_DD != 0) {
            return Ok(None);
        }
        let length = unsafe { (*descriptor).length } as usize;
        let errors = unsafe { (*descriptor).errors };
        let result = checked_rx_length(length, errors, buffer.len());
        if let Ok(length) = result {
            unsafe {
                core::ptr::copy_nonoverlapping(self.rx_buffer(head), buffer.as_mut_ptr(), length);
            }
        }
        self.give_back(head);
        result.map(Some)
    }

    fn transmit_frame(&mut self, frame: &[u8]) -> Result<(), EthernetError<()>> {
        if frame.is_empty() || frame.len() > BUFFER_SIZE {
            return Err(EthernetError::InvalidCount);
        }
        self.complete_transmits();
        let index = self.tx_head;
        let next = (index + 1) % TX_COUNT;
        if next == self.tx_tail {
            return Err(EthernetError::Device(()));
        }
        let descriptor = self.tx_descriptor(index);
        unsafe {
            core::ptr::copy_nonoverlapping(frame.as_ptr(), self.tx_buffer(index), frame.len());
            (*descriptor).length = frame.len() as u16;
            (*descriptor).cso = 0;
            (*descriptor).command = TX_CMD;
            (*descriptor).status = 0;
            (*descriptor).css = 0;
            (*descriptor).special = 0;
        }
        self.tx_head = next;
        compiler_fence(Ordering::Release);
        self.registers.write(TDT, next as u32);
        Ok(())
    }
}
