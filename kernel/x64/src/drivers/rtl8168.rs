//! The Realtek adapter of this PC, driven by the crate `rtl8168`. It is polled at
//! every timer tick, so it needs no interrupt line.

use core::ptr::{addr_of, addr_of_mut, NonNull};

use ::rtl8168::{Device, DmaMemory, DEVICE_8139, DEVICE_8168, RX_COUNT, VENDOR_REALTEK};
use mantos_core::{Ethernet, EthernetError};

use crate::drivers::nic::{self, Mmio};
use crate::drivers::{e1000, pci};

const PCI_COMMAND: u8 = 0x04;
const PCI_COMMAND_IO: u16 = 1 << 0;
const PCI_COMMAND_MEMORY: u16 = 1 << 1;
const PCI_COMMAND_BUS_MASTER: u16 = 1 << 2;

static mut MEMORY: DmaMemory = DmaMemory::EMPTY;
static mut RX_FRAME: [u8; ::rtl8168::BUFFER_SIZE] = [0; ::rtl8168::BUFFER_SIZE];
static mut DEVICE: Option<Device<Mmio>> = None;
static mut MAC: [u8; 6] = [0; 6];

fn device() -> Option<&'static mut Device<Mmio>> {
    unsafe { (*addr_of_mut!(DEVICE)).as_mut() }
}

/// Start and size of the memory the card reads and writes.
pub fn dma_region() -> (u64, usize) {
    (addr_of!(MEMORY) as u64, core::mem::size_of::<DmaMemory>())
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

pub fn init() -> bool {
    if initialized() {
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
    let mut registers = Mmio::new(base);
    let command = device.command | PCI_COMMAND_IO | PCI_COMMAND_MEMORY;
    pci::write16(
        device.bus,
        device.slot,
        device.function,
        PCI_COMMAND,
        command & !PCI_COMMAND_BUS_MASTER,
    );

    let Some(mac) = ::rtl8168::reset(&mut registers) else {
        return false;
    };
    unsafe { MAC = mac };
    // The memory lies in the identity map, so the card sees it at the same address.
    let mut adapter = unsafe {
        let memory = NonNull::new_unchecked(addr_of_mut!(MEMORY));
        Device::new(registers, memory, memory.as_ptr() as u64, cplus_8139)
    };
    pci::write16(
        device.bus,
        device.slot,
        device.function,
        PCI_COMMAND,
        command | PCI_COMMAND_BUS_MASTER,
    );
    adapter.start();
    unsafe { DEVICE = Some(adapter) };
    true
}

/// Whether the cable is connected and the link negotiated.
pub fn link_up() -> bool {
    device().is_some_and(Device::link_up)
}

pub fn initialized() -> bool {
    device().is_some()
}

pub fn mac_address() -> [u8; 6] {
    unsafe { MAC }
}

pub struct Adapter;

impl Ethernet for Adapter {
    type Error = ();

    fn receive(&mut self, buffer: &mut [u8]) -> Result<Option<usize>, EthernetError<()>> {
        device().ok_or(EthernetError::Device(()))?.receive(buffer)
    }

    fn transmit_frame(&mut self, frame: &[u8]) -> Result<(), EthernetError<()>> {
        device()
            .ok_or(EthernetError::Device(()))?
            .transmit_frame(frame)
    }
}

pub fn poll() {
    let Some(device) = device() else {
        return;
    };
    device.acknowledge_interrupts();
    let buffer = unsafe { &mut *addr_of_mut!(RX_FRAME) };
    nic::deliver(&mut Adapter, buffer, RX_COUNT);
}
