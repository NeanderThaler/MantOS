//! The shared network stack of the Pi.
//!
//! Programs use this stack directly. The USB thread moves frames between it and
//! the optional adapter and also serves USB input devices.

use core::ptr::addr_of_mut;

use mantos_core::net::stack::{NetworkConfig, Stack};
#[cfg(feature = "serial-network")]
use mantos_core::{Ethernet, EthernetError};

use crate::interrupts::{interrupt_restore, interrupt_save, TICKS_PER_SECOND};
use crate::sched;
#[cfg(feature = "serial-network")]
use crate::usb::Error;

static mut STACK: Stack = Stack::new();
static mut MAC: Option<[u8; 6]> = None;

/// Lets a program or the network thread use the stack.
pub fn with_stack<R>(operation: impl FnOnce(&mut Stack) -> R) -> R {
    let status = interrupt_save();
    let stack = unsafe { &mut *addr_of_mut!(STACK) };
    stack.set_random_source(crate::random::random_word);
    stack.set_time(sched::cpu_stats().0);
    stack.set_clock_us(crate::board::clock_us());
    let result = operation(stack);
    if stack.take_event() {
        sched::notify();
    }
    interrupt_restore(status);
    result
}

/// Returns the configured hardware address, if the firmware supplied one.
pub fn configured_mac() -> Option<[u8; 6]> {
    unsafe { MAC }
}

/// Sets the address of this machine. Without a hardware address from the firmware
/// there is no network.
///
/// # Safety
/// Call once, before threads run.
pub unsafe fn configure(settings: &str, mac: Option<[u8; 6]>) {
    MAC = mac;
    let config = mac.and_then(|mac| {
        NetworkConfig::parse(settings, mac)
            .ok()
            .map(NetworkConfig::with_default_time)
    });
    match config {
        Some(config) => with_stack(|stack| stack.configure_network(config)),
        None => MAC = None,
    }
}

/// Sleeps while other threads run.
pub(crate) fn sleep(ticks: u32) {
    let end = sched::cpu_stats().0 + u64::from(ticks);
    loop {
        let now = sched::cpu_stats().0;
        if now >= end {
            return;
        }
        sched::wait_event((end - now) as u32);
    }
}

/// Pauses of the USB driver, in microseconds.
#[cfg_attr(feature = "serial-network", allow(dead_code))]
pub(crate) fn pause(micros: u32) {
    sleep(micros * TICKS_PER_SECOND / 1_000_000);
}

/// Copies the next queued frame, so that the adapter can send it while programs
/// go on.
pub(crate) fn take_frame(buffer: &mut [u8]) -> Option<usize> {
    with_stack(|stack| {
        let frame = stack.frame_to_send()?;
        let length = frame.len();
        buffer[..length].copy_from_slice(frame);
        stack.frame_sent();
        Some(length)
    })
}

/// Frames over the second serial port, each after its length in two bytes. This
/// stands in for the network chip in QEMU, which has no such chip.
#[cfg(feature = "serial-network")]
pub(crate) mod serial {
    use super::*;
    use crate::board::drain;
    use core::ptr::{read_volatile, write_volatile};

    const ENABLE: *mut u32 = 0x2021_5004 as *mut u32;
    const DATA: *mut u32 = 0x2021_5040 as *mut u32;
    const STATUS: *const u32 = 0x2021_5054 as *const u32;
    const RECEIVED: u32 = 1;
    const CAN_SEND: u32 = 1 << 5;

    pub struct SerialLink {
        /// Bytes of the current frame, including its length.
        count: usize,
        length: usize,
    }

    /// # Safety
    /// Only the network thread may use the port.
    pub unsafe fn connect(_: [u8; 6]) -> Result<SerialLink, Error> {
        write_volatile(ENABLE, 1);
        drain();
        Ok(SerialLink { count: 0, length: 0 })
    }

    fn send(byte: u8) {
        unsafe {
            while read_volatile(STATUS) & CAN_SEND == 0 {}
            write_volatile(DATA, byte.into());
        }
    }

    impl Ethernet for SerialLink {
        type Error = Error;

        fn receive(&mut self, buffer: &mut [u8]) -> Result<Option<usize>, EthernetError<Error>> {
            loop {
                if unsafe { read_volatile(STATUS) } & RECEIVED == 0 {
                    if self.count == 0 {
                        return Ok(None);
                    }
                    // The port holds only a few bytes; the rest is on its way.
                    continue;
                }
                let byte = unsafe { read_volatile(DATA) } as u8;
                match self.count {
                    0 | 1 => self.length = self.length << 8 | usize::from(byte),
                    at => *buffer.get_mut(at - 2).ok_or(EthernetError::BufferTooSmall)? = byte,
                }
                self.count += 1;
                if self.count == self.length + 2 {
                    let length = self.length;
                    (self.count, self.length) = (0, 0);
                    return Ok(Some(length));
                }
            }
        }

        fn transmit_frame(&mut self, frame: &[u8]) -> Result<(), EthernetError<Error>> {
            (frame.len() as u16).to_be_bytes().into_iter().for_each(send);
            frame.iter().copied().for_each(send);
            Ok(())
        }
    }
}
