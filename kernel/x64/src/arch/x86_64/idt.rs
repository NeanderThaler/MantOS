use core::arch::asm;
use core::mem::size_of;

use crate::drivers::port::{inb, outb};
use crate::drivers::{keyboard, mouse, timer};

#[repr(C)]
#[derive(Clone, Copy)]
pub struct IdtEntry {
    offset_low: u16,
    selector: u16,
    ist: u8,
    type_attributes: u8,
    offset_middle: u16,
    offset_high: u32,
    zero: u32,
}

impl IdtEntry {
    const fn empty() -> Self {
        Self {
            offset_low: 0,
            selector: 0,
            ist: 0,
            type_attributes: 0,
            offset_middle: 0,
            offset_high: 0,
            zero: 0,
        }
    }
}

const EXCEPTION_COUNT: usize = 32;
const DOUBLE_FAULT: usize = 8;

#[repr(C, packed)]
struct IdtPointer {
    limit: u16,
    base: u64,
}

extern "C" {
    fn irq0_stub();
    fn irq1_stub();
    fn irq12_stub();
    fn spurious_master_stub();
    fn spurious_slave_stub();
    fn syscall_stub();
    #[allow(non_upper_case_globals)]
    static exception_stubs: [u64; EXCEPTION_COUNT];
}

#[cfg(any(test, not(target_os = "none")))]
extern "C" fn irq_network_stub() {}

#[cfg(all(not(test), target_os = "none"))]
extern "C" {
    fn irq_network_stub();
}

static mut IDT: [IdtEntry; 256] = [IdtEntry::empty(); 256];

fn set_gate(index: usize, handler: u64, type_attributes: u8) {
    let entry = unsafe { &mut *core::ptr::addr_of_mut!(IDT[index]) };
    entry.offset_low = (handler & 0xffff) as u16;
    entry.selector = 0x08;
    entry.ist = 0;
    entry.type_attributes = type_attributes;
    entry.offset_middle = ((handler >> 16) & 0xffff) as u16;
    entry.offset_high = (handler >> 32) as u32;
    entry.zero = 0;
}

fn remap_pic() {
    outb(0x20, 0x11);
    outb(0xa0, 0x11);
    outb(0x21, 0x20);
    outb(0xa1, 0x28);
    outb(0x21, 0x04);
    outb(0xa1, 0x02);
    outb(0x21, 0x01);
    outb(0xa1, 0x01);
    outb(0x21, 0xf8);
    outb(0xa1, 0xff);
}

pub fn init() {
    for index in 0..256 {
        unsafe {
            core::ptr::addr_of_mut!(IDT[index]).write(IdtEntry::empty());
        }
    }

    let exceptions = unsafe { &*core::ptr::addr_of!(exception_stubs) };
    for (vector, stub) in exceptions.iter().enumerate() {
        set_gate(vector, *stub, 0x8e);
    }
    // A fault caused by a bad stack needs a known-good one to report it.
    unsafe { (*core::ptr::addr_of_mut!(IDT[DOUBLE_FAULT])).ist = super::user::FAULT_IST };

    set_gate(39, spurious_master_stub as *const () as usize as u64, 0x8e);
    set_gate(47, spurious_slave_stub as *const () as usize as u64, 0x8e);
    set_gate(32, irq0_stub as *const () as usize as u64, 0x8e);
    set_gate(33, irq1_stub as *const () as usize as u64, 0x8e);
    set_gate(
        32 + usize::from(mouse::IRQ),
        irq12_stub as *const () as usize as u64,
        0x8e,
    );
    set_gate(0x80, syscall_stub as *const () as usize as u64, 0xee);
    remap_pic();

    let pointer = IdtPointer {
        limit: (size_of::<IdtEntry>() * 256 - 1) as u16,
        base: core::ptr::addr_of!(IDT) as u64,
    };
    unsafe {
        asm!("lidt [{}]", in(reg) &pointer, options(nostack));
    }
}

pub fn set_mouse_irq_enabled(enabled: bool) {
    let mask = inb(0xa1);
    let mask = if enabled { mask & !0x10 } else { mask | 0x10 };
    outb(0xa1, mask);
}

fn pic_mask(line: u8) -> Option<(u16, u8)> {
    if line >= 16 {
        return None;
    }
    if line < 8 {
        Some((0x21, 1u8 << line))
    } else {
        Some((0xa1, 1u8 << (line - 8)))
    }
}

fn network_irq_conflicts(line: u8) -> bool {
    matches!(line, 0 | 1 | 12)
}

pub fn configure_network_irq() {
    let Some(line) = crate::drivers::e1000::irq_line() else {
        return;
    };
    let Some((port, mask)) = pic_mask(line) else {
        return;
    };
    if network_irq_conflicts(line) {
        return;
    }
    set_gate(
        32 + usize::from(line),
        irq_network_stub as *const () as usize as u64,
        0x8e,
    );
    outb(port, inb(port) & !mask);
    if line >= 8 {
        outb(0x21, inb(0x21) & !0x04);
    }
    crate::drivers::e1000::enable_irq();
}

pub fn enable_interrupts() {
    unsafe {
        asm!("sti", options(nostack));
    }
}

pub fn irq_save() -> u64 {
    let flags: u64;
    unsafe {
        asm!("pushfq", "pop {}", "cli", out(reg) flags);
    }
    flags
}

pub fn irq_restore(flags: u64) {
    if flags & (1 << 9) != 0 {
        enable_interrupts();
    }
}

pub fn disable_interrupts() {
    unsafe {
        asm!("cli", options(nostack));
    }
}

#[no_mangle]
extern "C" fn irq0_handler() {
    timer::on_irq();
    crate::net::poll();
    crate::drivers::framebuffer::refresh_console();
    // Both run: `|` does not stop at the first true.
    if keyboard::drain_controller() | crate::drivers::xhci::poll() {
        crate::sched::notify(mantos_core::sched::EVENT_KEY);
    }
    outb(0x20, 0x20);
    crate::sched::on_timer_tick();
}

#[no_mangle]
extern "C" fn irq1_handler() {
    keyboard::drain_controller();
    crate::sched::notify(mantos_core::sched::EVENT_KEY);
    outb(0x20, 0x20);
}

#[no_mangle]
extern "C" fn irq12_handler() {
    keyboard::drain_controller();
    crate::sched::notify(mantos_core::sched::EVENT_KEY);
    outb(0xa0, 0x20);
    outb(0x20, 0x20);
}

#[no_mangle]
extern "C" fn irq_network_handler() {
    crate::net::on_irq();
    let irq = crate::drivers::e1000::irq_line().unwrap_or(0);
    if irq >= 8 {
        outb(0xa0, 0x20);
    }
    outb(0x20, 0x20);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pic_routing_uses_master_and_slave_ranges() {
        assert_eq!(pic_mask(3), Some((0x21, 1 << 3)));
        assert_eq!(pic_mask(12), Some((0xa1, 1 << 4)));
        assert_eq!(pic_mask(16), None);
        assert!(network_irq_conflicts(0));
        assert!(network_irq_conflicts(1));
        assert!(network_irq_conflicts(12));
        assert!(!network_irq_conflicts(10));
    }
}
