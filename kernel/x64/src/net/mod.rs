//! The network of the PC: the shared [`Stack`] on the e1000 adapter.

mod qemu_diagnostics;

pub(crate) use mantos_core::net::{checksum, frame};
use mantos_core::net::stack::{Config, Link, Stack};
use mantos_core::Ethernet;

use crate::drivers::{e1000, timer};

// The network that QEMU offers to its guests.
const MY_IP: u32 = 0x0a00_020f; // 10.0.2.15
const GATEWAY_IP: u32 = 0x0a00_0202; // 10.0.2.2
const NETMASK: u32 = 0xffff_ff00;

static mut STACK: Stack = Stack::new();
static mut INITIALIZED: bool = false;

/// Lets a program or the driver use the stack, then sends what it has queued.
pub fn with_stack<R>(operation: impl FnOnce(&mut Stack) -> R) -> R {
    let flags = crate::sched::interrupt_save();
    let stack = unsafe { &mut *core::ptr::addr_of_mut!(STACK) };
    stack.set_time(timer::ticks());
    let result = operation(stack);
    // What the adapter cannot take now follows at the next tick.
    while stack
        .frame_to_send()
        .is_some_and(|frame| e1000::adapter().transmit_frame(frame).is_ok())
    {
        stack.frame_sent();
    }
    if stack.take_event() {
        crate::sched::notify();
    }
    crate::sched::interrupt_restore(flags);
    result
}

/// Called by the driver for every frame.
pub fn receive_frame(frame: &[u8]) {
    if qemu_diagnostics::receive_frame(frame) {
        crate::sched::notify();
    } else {
        with_stack(|stack| stack.receive_frame(frame));
    }
}

pub fn init() -> bool {
    let flags = crate::sched::interrupt_save();
    let ready = e1000::init();
    unsafe { INITIALIZED = ready };
    if ready {
        with_stack(|stack| {
            stack.configure(Config {
                mac: e1000::mac_address(),
                ip: MY_IP,
                netmask: NETMASK,
                gateway: GATEWAY_IP,
            });
            stack.set_link(Link::Up);
        });
        qemu_diagnostics::init();
    }
    crate::sched::interrupt_restore(flags);
    ready
}

pub fn initialized() -> bool {
    unsafe { INITIALIZED }
}

pub fn on_irq() {
    let flags = crate::sched::interrupt_save();
    if unsafe { INITIALIZED } {
        e1000::on_irq();
    }
    crate::sched::interrupt_restore(flags);
}

/// Called for every tick.
pub fn poll() {
    let flags = crate::sched::interrupt_save();
    if unsafe { INITIALIZED } {
        e1000::poll();
        qemu_diagnostics::poll();
        with_stack(Stack::poll);
    }
    crate::sched::interrupt_restore(flags);
}
