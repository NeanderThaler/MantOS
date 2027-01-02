//! The Intel adapter of this PC, driven by the crate `e1000`, and what both network
//! cards need of the kernel: their registers mapped and their DMA memory checked.

use core::ptr::{addr_of, addr_of_mut, NonNull};

use ::e1000::{Device, DmaMemory, DEVICE_E1000, DEVICE_E1000E, RX_COUNT, VENDOR_INTEL};
use mantos_core::{Ethernet, EthernetError};

use crate::drivers::nic::{self, Mmio};
use crate::drivers::pci;

const PCI_COMMAND: u8 = 0x04;
const PCI_COMMAND_MEMORY: u16 = 1 << 1;
const PCI_COMMAND_BUS_MASTER: u16 = 1 << 2;

// QEMU's fixed PC memory map; the PCI BAR itself remains dynamically discovered.
mod qemu {
    use crate::arch::x86_64::page_tables::KERNEL_PD;
    pub use crate::arch::x86_64::page_tables::MMIO_PAGE_TABLE;

    pub const MMIO_VIRTUAL: u64 = 0x1800_0000;
    pub const MMIO_PAGES: usize = 32;
    pub const PAGE_SIZE: u64 = 4096;
    pub const PD_ADDRESS: *mut u64 = KERNEL_PD as *mut u64;
    pub const IDENTITY_MAP_END: u64 = 0x1000000;
}
use qemu::{IDENTITY_MAP_END, MMIO_PAGES, MMIO_PAGE_TABLE, MMIO_VIRTUAL, PAGE_SIZE, PD_ADDRESS};

static mut MEMORY: DmaMemory = DmaMemory::EMPTY;
static mut RX_FRAME: [u8; ::e1000::BUFFER_SIZE] = [0; ::e1000::BUFFER_SIZE];
static mut DEVICE: Option<Device<Mmio>> = None;
static mut MAC: [u8; 6] = [0; 6];
static mut IRQ_LINE: u8 = 0;

fn device() -> Option<&'static mut Device<Mmio>> {
    unsafe { (*addr_of_mut!(DEVICE)).as_mut() }
}

pub(crate) fn map_mmio(physical: u64) -> Option<u64> {
    if physical & (PAGE_SIZE - 1) != 0 {
        return None;
    }
    let table = MMIO_PAGE_TABLE as *mut u64;
    for index in 0..512 {
        unsafe { table.add(index).write(0) };
    }
    let pd_index = ((MMIO_VIRTUAL >> 21) & 0x1ff) as usize;
    unsafe { PD_ADDRESS.add(pd_index).write(MMIO_PAGE_TABLE | 0x03) };
    for page in 0..MMIO_PAGES {
        let address = physical + page as u64 * PAGE_SIZE;
        unsafe { table.add(page).write(address | 0x13) };
    }
    unsafe {
        core::arch::asm!(
            "mov rax, cr3",
            "mov cr3, rax",
            out("rax") _,
            options(nostack)
        );
    }
    Some(MMIO_VIRTUAL)
}

fn checked_dma_window(regions: &[(u64, usize)], identity_end: u64) -> Option<(u64, u64)> {
    let mut start = u64::MAX;
    let mut end = 0;
    for &(region_start, region_size) in regions {
        let region_size = u64::try_from(region_size).ok()?;
        if region_size == 0 {
            return None;
        }
        let region_end = region_start.checked_add(region_size)?;
        if region_end > identity_end {
            return None;
        }
        start = start.min(region_start);
        end = end.max(region_end);
    }
    Some((start, end.checked_sub(1)?))
}

/// The memory of both network drivers that their cards read and write.
fn dma_window() -> Option<(u64, u64)> {
    let regions = [
        crate::drivers::rtl8168::dma_region(),
        (addr_of!(MEMORY) as u64, core::mem::size_of::<DmaMemory>()),
    ];
    checked_dma_window(&regions, IDENTITY_MAP_END)
}

pub fn network_checkpoint() -> Result<mantos_core::boot::Checkpoint, mantos_core::boot::BootError> {
    let (start, end) = dma_window().ok_or(mantos_core::boot::BootError::NoUsableWindow)?;
    crate::process::allocator::network_checkpoint(start, end)
}

pub fn init() -> bool {
    if device().is_some() {
        return true;
    }
    if let Some(device) = pci::find(VENDOR_INTEL, DEVICE_E1000) {
        if init_device(device, false) {
            return true;
        }
    }
    if let Some(device) = pci::find(VENDOR_INTEL, DEVICE_E1000E) {
        return init_device(device, true);
    }
    false
}

fn init_device(device: pci::PciDevice, e1000e: bool) -> bool {
    let Some(physical) = pci::memory_bar(&device) else {
        return false;
    };
    let Some(base) = map_mmio(physical) else {
        return false;
    };
    let mut registers = Mmio::new(base);
    pci::write16(
        device.bus,
        device.slot,
        device.function,
        PCI_COMMAND,
        (device.command & !PCI_COMMAND_BUS_MASTER) | PCI_COMMAND_MEMORY,
    );
    if network_checkpoint().is_err() {
        return false;
    }
    let Some(mac) = ::e1000::reset(&mut registers) else {
        return false;
    };
    unsafe {
        IRQ_LINE = if e1000e {
            0xff
        } else {
            pci::interrupt_line(device.bus, device.slot, device.function)
        };
        MAC = mac;
    }
    pci::write16(
        device.bus,
        device.slot,
        device.function,
        PCI_COMMAND,
        device.command | PCI_COMMAND_MEMORY | PCI_COMMAND_BUS_MASTER,
    );
    // The memory lies in the identity map, so the card sees it at the same address.
    unsafe {
        let memory = NonNull::new_unchecked(addr_of_mut!(MEMORY));
        DEVICE = Some(Device::start(
            registers,
            memory,
            memory.as_ptr() as u64,
            e1000e,
        ));
    }
    true
}

pub struct Adapter;

pub fn adapter() -> Adapter {
    Adapter
}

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

pub fn mac_address() -> [u8; 6] {
    unsafe { MAC }
}

/// Whether the device reports an active cable link.
pub fn link_up() -> Option<bool> {
    device().map(Device::link_up)
}

pub fn irq_line() -> Option<u8> {
    device()?;
    let line = unsafe { IRQ_LINE };
    if line < 16 {
        Some(line)
    } else {
        None
    }
}

pub fn enable_irq() {
    if irq_line().is_none() {
        return;
    }
    if let Some(device) = device() {
        device.enable_interrupts();
    }
}

pub fn on_irq() {
    let Some(device) = device() else {
        return;
    };
    device.acknowledge_interrupts();
    poll();
}

pub fn poll() {
    if device().is_none() {
        return;
    }
    let buffer = unsafe { &mut *addr_of_mut!(RX_FRAME) };
    nic::deliver(&mut Adapter, buffer, RX_COUNT);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dma_window_covers_all_real_region_bounds() {
        let regions = [(0x0010_0000, 256), (0x0020_0000, 2048)];
        assert_eq!(
            checked_dma_window(&regions, IDENTITY_MAP_END),
            Some((0x0010_0000, 0x0020_07ff))
        );
        assert_eq!(
            checked_dma_window(&[(IDENTITY_MAP_END - 16, 16)], IDENTITY_MAP_END),
            Some((IDENTITY_MAP_END - 16, IDENTITY_MAP_END - 1))
        );
    }

    #[test]
    fn dma_window_rejects_overflow_zero_sizes_and_identity_overrun() {
        assert_eq!(checked_dma_window(&[(u64::MAX, 2)], IDENTITY_MAP_END), None);
        assert_eq!(checked_dma_window(&[(0x1000, 0)], IDENTITY_MAP_END), None);
        assert_eq!(
            checked_dma_window(&[(IDENTITY_MAP_END - 16, 17)], IDENTITY_MAP_END),
            None
        );
    }
}
