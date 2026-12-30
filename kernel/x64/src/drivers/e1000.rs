use core::sync::atomic::{compiler_fence, Ordering};

use mantos_core::{Ethernet, EthernetError};
use crate::drivers::pci;

const VENDOR_INTEL: u16 = 0x8086;
const DEVICE_E1000: u16 = 0x100e;
const DEVICE_E1000E: u16 = 0x10d3;
const PCI_COMMAND: u8 = 0x04;
const PCI_COMMAND_MEMORY: u16 = 1 << 1;
const PCI_COMMAND_BUS_MASTER: u16 = 1 << 2;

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
const IRQ_MASK: u32 = IMS_TXDW
    | IMS_TXQE
    | IMS_LSC
    | IMS_RXSEQ
    | IMS_RXDMT0
    | IMS_RXO
    | IMS_RXT0;

const RX_COUNT: usize = 16;
const TX_COUNT: usize = 16;
const BUFFER_SIZE: usize = 2048;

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
use qemu::{
    IDENTITY_MAP_END, MMIO_PAGE_TABLE, MMIO_PAGES, MMIO_VIRTUAL, PD_ADDRESS, PAGE_SIZE,
};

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

#[repr(align(128))]
struct RxRing([RxDescriptor; RX_COUNT]);
#[repr(align(128))]
struct TxRing([TxDescriptor; TX_COUNT]);
#[repr(align(2048))]
struct RxBuffers([[u8; BUFFER_SIZE]; RX_COUNT]);
#[repr(align(2048))]
struct TxBuffers([[u8; BUFFER_SIZE]; TX_COUNT]);

static mut RX_RING: RxRing = RxRing([RxDescriptor::EMPTY; RX_COUNT]);
static mut TX_RING: TxRing = TxRing([TxDescriptor::EMPTY; TX_COUNT]);
static mut RX_BUFFERS: RxBuffers = RxBuffers([[0; BUFFER_SIZE]; RX_COUNT]);
static mut TX_BUFFERS: TxBuffers = TxBuffers([[0; BUFFER_SIZE]; TX_COUNT]);
static mut RX_FRAME: [u8; BUFFER_SIZE] = [0; BUFFER_SIZE];

static mut MMIO_BASE: u64 = 0;
static mut MAC: [u8; 6] = [0; 6];
static mut RX_HEAD: usize = 0;
static mut TX_HEAD: usize = 0;
static mut TX_TAIL: usize = 0;
static mut INITIALIZED: bool = false;
static mut IRQ_LINE: u8 = 0;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
struct RingState {
    rx_head: usize,
    tx_head: usize,
    tx_tail: usize,
}

fn advance_tx_tail(state: &mut RingState, descriptor_done: bool) -> bool {
    if state.tx_tail == state.tx_head || !descriptor_done {
        return false;
    }
    state.tx_tail = (state.tx_tail + 1) % TX_COUNT;
    true
}

fn rx_is_ready(head: usize, device_head: usize, descriptor_done: bool) -> bool {
    head < RX_COUNT && device_head < RX_COUNT && head != device_head && descriptor_done
}

fn rx_descriptor(index: usize) -> *mut RxDescriptor {
    unsafe { core::ptr::addr_of_mut!(RX_RING.0).cast::<RxDescriptor>().add(index) }
}

fn tx_descriptor(index: usize) -> *mut TxDescriptor {
    unsafe { core::ptr::addr_of_mut!(TX_RING.0).cast::<TxDescriptor>().add(index) }
}

fn rx_buffer(index: usize) -> *mut u8 {
    unsafe {
        core::ptr::addr_of_mut!(RX_BUFFERS.0)
            .cast::<u8>()
            .add(index * BUFFER_SIZE)
    }
}

fn tx_buffer(index: usize) -> *mut u8 {
    unsafe {
        core::ptr::addr_of_mut!(TX_BUFFERS.0)
            .cast::<u8>()
            .add(index * BUFFER_SIZE)
    }
}

fn read(offset: u32) -> u32 {
    unsafe { core::ptr::read_volatile((MMIO_BASE + u64::from(offset)) as *const u32) }
}

#[cfg(test)]
static mut TEST_WRITE_COUNT: usize = 0;

#[cfg(test)]
fn write(_offset: u32, _value: u32) {
    unsafe { TEST_WRITE_COUNT += 1 };
}

#[cfg(not(test))]
fn write(offset: u32, value: u32) {
    unsafe { core::ptr::write_volatile((MMIO_BASE + u64::from(offset)) as *mut u32, value) }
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

fn ring_state() -> RingState {
    RingState {
        rx_head: unsafe { RX_HEAD },
        tx_head: unsafe { TX_HEAD },
        tx_tail: unsafe { TX_TAIL },
    }
}

fn set_ring_state(state: RingState) {
    unsafe {
        RX_HEAD = state.rx_head;
        TX_HEAD = state.tx_head;
        TX_TAIL = state.tx_tail;
    }
}

fn checked_dma_window(
    regions: &[(u64, usize)],
    identity_end: u64,
) -> Option<(u64, u64)> {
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
    let [a, b, c, d] = crate::drivers::rtl8168::dma_regions();
    let regions = [
        a,
        b,
        c,
        d,
        (
            core::ptr::addr_of!(RX_RING) as u64,
            core::mem::size_of::<RxRing>(),
        ),
        (
            core::ptr::addr_of!(TX_RING) as u64,
            core::mem::size_of::<TxRing>(),
        ),
        (
            core::ptr::addr_of!(RX_BUFFERS) as u64,
            core::mem::size_of::<RxBuffers>(),
        ),
        (
            core::ptr::addr_of!(TX_BUFFERS) as u64,
            core::mem::size_of::<TxBuffers>(),
        ),
    ];
    checked_dma_window(&regions, IDENTITY_MAP_END)
}

pub fn network_checkpoint() -> Result<mantos_core::boot::Checkpoint, mantos_core::boot::BootError> {
    let (start, end) = dma_window().ok_or(mantos_core::boot::BootError::NoUsableWindow)?;
    crate::process::allocator::network_checkpoint(start, end)
}

fn initialize_descriptors(rx_base: u64, tx_base: u64) {
    for index in 0..RX_COUNT {
        let descriptor = rx_descriptor(index);
        unsafe {
            descriptor.write(RxDescriptor {
                address: rx_base + index as u64 * BUFFER_SIZE as u64,
                ..RxDescriptor::EMPTY
            });
        }
    }
    for index in 0..TX_COUNT {
        let descriptor = tx_descriptor(index);
        unsafe {
            descriptor.write(TxDescriptor {
                address: tx_base + index as u64 * BUFFER_SIZE as u64,
                status: DESCRIPTOR_DD,
                ..TxDescriptor::EMPTY
            });
        }
    }
    unsafe {
        RX_HEAD = 0;
        TX_HEAD = 0;
        TX_TAIL = 0;
    }
}

pub fn init() -> bool {
    if unsafe { INITIALIZED } {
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
    unsafe { MMIO_BASE = base };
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
    write(IMS, 0);
    write(IMC, 0xffff_ffff);
    write(CTRL, read(CTRL) | CTRL_RST);
    let mut reset = false;
    for _ in 0..100_000 {
        if read(CTRL) & CTRL_RST == 0 {
            reset = true;
            break;
        }
    }
    if !reset {
        return false;
    }
    write(IMC, 0xffff_ffff);
    write(IMS, 0);
    let _ = read(ICR);
    unsafe {
        IRQ_LINE = if e1000e {
            0xff
        } else {
            pci::interrupt_line(device.bus, device.slot, device.function)
        };
    }
    let ral = read(RAL0);
    let rah = read(RAH0);
    let mac = [
        ral as u8,
        (ral >> 8) as u8,
        (ral >> 16) as u8,
        (ral >> 24) as u8,
        rah as u8,
        (rah >> 8) as u8,
    ];
    if mac.iter().all(|byte| *byte == 0) || mac.iter().all(|byte| *byte == 0xff) {
        return false;
    }
    unsafe { MAC = mac };
    write(
        RAL0,
        u32::from(mac[0])
            | (u32::from(mac[1]) << 8)
            | (u32::from(mac[2]) << 16)
            | (u32::from(mac[3]) << 24),
    );
    write(
        RAH0,
        u32::from(mac[4]) | (u32::from(mac[5]) << 8) | RAH_AV,
    );

    let rx_ring_base = rx_descriptor(0) as u64;
    let tx_ring_base = tx_descriptor(0) as u64;
    let rx_buffer_base = rx_buffer(0) as u64;
    let tx_buffer_base = tx_buffer(0) as u64;
    pci::write16(
        device.bus,
        device.slot,
        device.function,
        PCI_COMMAND,
        device.command | PCI_COMMAND_MEMORY | PCI_COMMAND_BUS_MASTER,
    );
    initialize_descriptors(rx_buffer_base, tx_buffer_base);
    compiler_fence(Ordering::Release);
    write(RDBAL, rx_ring_base as u32);
    write(RDBAH, (rx_ring_base >> 32) as u32);
    write(RDLEN, (RX_COUNT * core::mem::size_of::<RxDescriptor>()) as u32);
    write(RDH, 0);
    write(RDT, (RX_COUNT - 1) as u32);
    write(TDBAL, tx_ring_base as u32);
    write(TDBAH, (tx_ring_base >> 32) as u32);
    write(TDLEN, (TX_COUNT * core::mem::size_of::<TxDescriptor>()) as u32);
    write(TDH, 0);
    write(TDT, 0);
    write(RCTL, RCTL_EN | RCTL_MPE | RCTL_BAM | RCTL_SECRC);
    write(RDT, (RX_COUNT - 1) as u32);
    write(TCTL, TCTL_EN | TCTL_PSP | (0x10 << 4) | (64 << 12));
    write(TIPG, 10 | (8 << 10) | (6 << 20));
    if e1000e {
        write(RXDCTL, read(RXDCTL) | QUEUE_ENABLE);
        write(TXDCTL, read(TXDCTL) | QUEUE_ENABLE);
    }
    write(TDT, 0);
    unsafe { INITIALIZED = true };
    true
}

pub struct Adapter;

pub fn adapter() -> Adapter {
    Adapter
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

impl Ethernet for Adapter {
    type Error = ();

    fn receive(
        &mut self,
        buffer: &mut [u8],
    ) -> Result<Option<usize>, EthernetError<Self::Error>> {
        if !unsafe { INITIALIZED } {
            return Err(EthernetError::Device(()));
        }
        if buffer.is_empty() {
            return Err(EthernetError::BufferTooSmall);
        }
        complete_transmits();
        let head = unsafe { RX_HEAD };
        let device_head = read(RDH) as usize;
        let descriptor = rx_descriptor(head);
        let status = unsafe { core::ptr::read_volatile(&(*descriptor).status) };
        if !rx_is_ready(head, device_head, status & DESCRIPTOR_DD != 0) {
            return Ok(None);
        }
        let length = unsafe { (*descriptor).length } as usize;
        let errors = unsafe { (*descriptor).errors };
        match checked_rx_length(length, errors, buffer.len()) {
            Ok(length) => length,
            Err(error) => {
                unsafe {
                    (*descriptor).status = 0;
                    (*descriptor).errors = 0;
                }
                write(RDT, head as u32);
                unsafe { RX_HEAD = (head + 1) % RX_COUNT };
                return Err(error);
            }
        };
        unsafe {
            core::ptr::copy_nonoverlapping(rx_buffer(head), buffer.as_mut_ptr(), length);
            (*descriptor).status = 0;
            (*descriptor).errors = 0;
        }
        write(RDT, head as u32);
        unsafe { RX_HEAD = (head + 1) % RX_COUNT };
        Ok(Some(length))
    }

    fn transmit_frame(&mut self, frame: &[u8]) -> Result<(), EthernetError<Self::Error>> {
        if !unsafe { INITIALIZED } {
            return Err(EthernetError::Device(()));
        }
        if frame.is_empty() || frame.len() > BUFFER_SIZE {
            return Err(EthernetError::InvalidCount);
        }
        complete_transmits();
        let next = (unsafe { TX_HEAD } + 1) % TX_COUNT;
        if next == unsafe { TX_TAIL } {
            return Err(EthernetError::Device(()));
        }
        let index = unsafe { TX_HEAD };
        let descriptor = tx_descriptor(index);
        unsafe {
            core::ptr::copy_nonoverlapping(frame.as_ptr(), tx_buffer(index), frame.len());
            (*descriptor).length = frame.len() as u16;
            (*descriptor).cso = 0;
            (*descriptor).command = TX_CMD;
            (*descriptor).status = 0;
            (*descriptor).css = 0;
            (*descriptor).special = 0;
            TX_HEAD = next;
        }
        compiler_fence(Ordering::Release);
        write(TDT, next as u32);
        Ok(())
    }
}

pub fn mac_address() -> [u8; 6] {
    unsafe { MAC }
}

fn link_status(status: u32) -> bool {
    status & STATUS_LU != 0
}

/// Whether the device reports an active cable link.
pub fn link_up() -> Option<bool> {
    unsafe { INITIALIZED }.then(|| link_status(read(STATUS)))
}

pub fn irq_line() -> Option<u8> {
    if !unsafe { INITIALIZED } {
        return None;
    }
    let line = unsafe { IRQ_LINE };
    if line < 16 { Some(line) } else { None }
}

pub fn enable_irq() {
    if !unsafe { INITIALIZED } || irq_line().is_none() {
        return;
    }
    let _ = read(ICR);
    write(IMS, IRQ_MASK);
}

pub fn on_irq() {
    if !unsafe { INITIALIZED } {
        return;
    }
    let _ = read(ICR);
    poll();
}

fn complete_transmits() {
    let mut state = ring_state();
    loop {
        if state.tx_tail == state.tx_head {
            break;
        }
        let tail = state.tx_tail;
        let status = unsafe { core::ptr::read_volatile(&(*tx_descriptor(tail)).status) };
        if !advance_tx_tail(&mut state, status & DESCRIPTOR_DD != 0) {
            break;
        }
    }
    set_ring_state(state);
    // The card advances TDH while sending. Software only queues with TDT and
    // retires descriptors after their DD bit; writing TDH here can corrupt a run.
}

pub fn poll() {
    if !unsafe { INITIALIZED } {
        return;
    }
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
    fn link_status_uses_the_device_link_up_bit() {
        assert!(!link_status(0));
        assert!(link_status(STATUS_LU));
        assert!(!link_status(STATUS_LU << 1));
    }

    #[test]
    fn transmit_completion_advances_only_done_descriptors() {
        let mut state = RingState {
            rx_head: 0,
            tx_head: 2,
            tx_tail: TX_COUNT - 1,
        };
        assert!(!advance_tx_tail(&mut state, false));
        assert_eq!(state.tx_tail, TX_COUNT - 1);
        assert!(advance_tx_tail(&mut state, true));
        assert_eq!(state.tx_tail, 0);
        state.tx_head = 0;
        assert!(!advance_tx_tail(&mut state, true));
    }

    #[test]
    fn completion_does_not_write_the_card_head_register() {
        unsafe {
            TX_HEAD = 0;
            TX_TAIL = 0;
            TEST_WRITE_COUNT = 0;
        }
        complete_transmits();
        assert_eq!(unsafe { TEST_WRITE_COUNT }, 0);
    }

    #[test]
    fn receive_length_validation_is_bounded_and_classifies_errors() {
        assert_eq!(checked_rx_length(60, 0, 64), Ok(60));
        assert_eq!(checked_rx_length(0, 0, 64), Err(EthernetError::InvalidCount));
        assert_eq!(checked_rx_length(60, 1, 64), Err(EthernetError::InvalidCount));
        assert_eq!(checked_rx_length(65, 0, 64), Err(EthernetError::BufferTooSmall));
        assert_eq!(
            checked_rx_length(u16::MAX as usize, 0, BUFFER_SIZE),
            Err(EthernetError::BufferTooSmall)
        );
    }

    #[test]
    fn dma_window_covers_all_real_region_bounds() {
        let regions = [(0x0010_0000, 256), (0x0020_0000, BUFFER_SIZE)];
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

    #[test]
    fn receive_requires_a_device_head_and_done_descriptor() {
        assert!(!rx_is_ready(0, 0, true));
        assert!(!rx_is_ready(0, 1, false));
        assert!(rx_is_ready(0, 1, true));
        assert!(!rx_is_ready(RX_COUNT, 1, true));
        assert!(!rx_is_ready(0, RX_COUNT, true));
    }
}
