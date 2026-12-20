use core::sync::atomic::{compiler_fence, Ordering};

use crate::drivers::pci;

const VENDOR_INTEL: u16 = 0x8086;
const DEVICE_E1000: u16 = 0x100e;
const PCI_COMMAND: u8 = 0x04;
const PCI_COMMAND_MEMORY: u16 = 1 << 1;
const PCI_COMMAND_BUS_MASTER: u16 = 1 << 2;

const CTRL: u32 = 0x0000;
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
const RAL0: u32 = 0x5400;
const RAH0: u32 = 0x5404;
const ICR: u32 = 0x00c0;

const CTRL_RST: u32 = 1 << 26;
const RCTL_EN: u32 = 1 << 1;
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
const MMIO_VIRTUAL: u64 = 0x1800_0000;
const MMIO_PAGE_TABLE: u64 = 0x328000;
const MMIO_PAGES: usize = 32;
const PAGE_SIZE: u64 = 4096;
const PD_ADDRESS: *mut u64 = 0x72000 as *mut u64;
const IDENTITY_MAP_END: u64 = 0x1000000;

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

fn write(offset: u32, value: u32) {
    unsafe { core::ptr::write_volatile((MMIO_BASE + u64::from(offset)) as *mut u32, value) }
}

fn map_mmio(physical: u64) -> Option<u64> {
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
        unsafe { table.add(page).write(address | 0x03) };
    }
    unsafe {
        core::arch::asm!(
            "mov rax, cr3",
            "mov cr3, rax",
            out("rax") _,
            options(nomem, nostack)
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
    let Some(device) = pci::find(VENDOR_INTEL, DEVICE_E1000) else {
        return false;
    };
    if device.bar0 == 0 || device.bar0 & 0x6 != 0 {
        return false;
    }
    let physical = u64::from(device.bar0 & !0xf);
    let Some(base) = map_mmio(physical) else {
        return false;
    };
    unsafe { MMIO_BASE = base };
    pci::write16(
        device.bus,
        device.slot,
        device.function,
        PCI_COMMAND,
        device.command | PCI_COMMAND_MEMORY | PCI_COMMAND_BUS_MASTER,
    );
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
        IRQ_LINE = pci::interrupt_line(device.bus, device.slot, device.function);
    }
    pci::write16(
        device.bus,
        device.slot,
        device.function,
        PCI_COMMAND,
        device.command | PCI_COMMAND_MEMORY | PCI_COMMAND_BUS_MASTER,
    );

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

    // The BAR registers name descriptor rings; each descriptor names its packet buffer.
    let rx_ring_base = rx_descriptor(0) as u64;
    let tx_ring_base = tx_descriptor(0) as u64;
    let rx_buffer_base = rx_buffer(0) as u64;
    let tx_buffer_base = tx_buffer(0) as u64;
    if rx_ring_base >= IDENTITY_MAP_END
        || tx_ring_base >= IDENTITY_MAP_END
        || rx_buffer_base >= IDENTITY_MAP_END
        || tx_buffer_base >= IDENTITY_MAP_END
        || rx_buffer_base + RX_COUNT as u64 * BUFFER_SIZE as u64 >= IDENTITY_MAP_END
        || tx_buffer_base + TX_COUNT as u64 * BUFFER_SIZE as u64 >= IDENTITY_MAP_END
    {
        return false;
    }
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
    write(RCTL, RCTL_EN | RCTL_BAM | RCTL_SECRC);
    write(RDT, (RX_COUNT - 1) as u32);
    write(TCTL, TCTL_EN | TCTL_PSP | (0x10 << 4) | (64 << 12));
    write(TIPG, 10 | (8 << 10) | (6 << 20));
    write(TDT, 0);
    unsafe { INITIALIZED = true };
    true
}

pub fn mac_address() -> [u8; 6] {
    unsafe { MAC }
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

pub fn send_frame(frame: &[u8]) -> bool {
    if !unsafe { INITIALIZED } || frame.is_empty() || frame.len() > BUFFER_SIZE {
        return false;
    }
    complete_transmits();
    let next = (unsafe { TX_HEAD } + 1) % TX_COUNT;
    if next == unsafe { TX_TAIL } {
        return false;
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
    true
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
    write(TDH, state.tx_tail as u32);
}

pub fn poll() {
    if !unsafe { INITIALIZED } {
        return;
    }
    complete_transmits();
    loop {
        let head = unsafe { RX_HEAD };
        let device_head = read(RDH) as usize;
        let descriptor = rx_descriptor(head);
        let status = unsafe { core::ptr::read_volatile(&(*descriptor).status) };
        if !rx_is_ready(head, device_head, status & DESCRIPTOR_DD != 0) {
            break;
        }
        let length = unsafe { (*descriptor).length } as usize;
        let errors = unsafe { (*descriptor).errors };
        if length != 0 && length <= BUFFER_SIZE && errors == 0 {
            unsafe {
                core::ptr::copy_nonoverlapping(
                    rx_buffer(head),
                    core::ptr::addr_of_mut!(RX_FRAME).cast::<u8>(),
                    length,
                );
                (*descriptor).status = 0;
                (*descriptor).errors = 0;
            }
            write(RDT, head as u32);
            unsafe { RX_HEAD = (head + 1) % RX_COUNT };
            let frame = unsafe {
                core::slice::from_raw_parts(
                    core::ptr::addr_of!(RX_FRAME).cast::<u8>(),
                    length,
                )
            };
            crate::net::receive_frame(frame);
        } else {
            unsafe {
                (*descriptor).status = 0;
                (*descriptor).errors = 0;
            }
            write(RDT, head as u32);
            unsafe { RX_HEAD = (head + 1) % RX_COUNT };
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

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
    fn receive_requires_a_device_head_and_done_descriptor() {
        assert!(!rx_is_ready(0, 0, true));
        assert!(!rx_is_ready(0, 1, false));
        assert!(rx_is_ready(0, 1, true));
        assert!(!rx_is_ready(RX_COUNT, 1, true));
        assert!(!rx_is_ready(0, RX_COUNT, true));
    }
}
