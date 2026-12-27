//! The shared network stack of the Pi.
//!
//! Programs use this stack directly. The USB thread moves frames between it and
//! the optional adapter and also serves USB input devices.

use core::ptr::addr_of_mut;

use mantos_core::net::stack::{NetworkConfig, Stack};
#[cfg(feature = "serial-network")]
use mantos_core::{Ethernet, EthernetError};

use crate::interrupts::{interrupt_restore, interrupt_save};
#[cfg(any(feature = "usb-thread", feature = "tab"))]
use crate::interrupts::TICKS_PER_SECOND;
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
    stack.set_clock_us(crate::clock::now_us());
    let result = operation(stack);
    if stack.take_event() {
        sched::notify(mantos_core::sched::EVENT_NETWORK);
    }
    // The thread of the adapter sends it now, and not at the next tick.
    if stack.frame_to_send().is_some() && crate::process::current_process().is_some() {
        sched::notify(mantos_core::sched::EVENT_OTHER);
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
#[cfg(feature = "usb-thread")]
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
#[cfg(feature = "usb-thread")]
#[cfg_attr(feature = "serial-network", allow(dead_code))]
pub(crate) fn pause(micros: u32) {
    sleep(micros * TICKS_PER_SECOND / 1_000_000);
}

/// Copies the next queued frame, so that the adapter can send it while programs
/// go on.
#[cfg(any(feature = "usb-thread", feature = "tab"))]
pub(crate) fn take_frame(buffer: &mut [u8]) -> Option<usize> {
    with_stack(|stack| {
        let frame = stack.frame_to_send()?;
        let length = frame.len();
        buffer[..length].copy_from_slice(frame);
        stack.frame_sent();
        Some(length)
    })
}

/// The network loop of the tablet. On the Pi, the USB thread does this work,
/// because it also serves the keyboard.
#[cfg(feature = "tab")]
pub use tablet::{serve_with, Adapter};

#[cfg(feature = "tab")]
mod tablet {
    use mantos_core::net::stack::{Link, MAX_FRAME};
    use mantos_core::{Ethernet, EthernetError};

    use super::*;
    use crate::usb::Error;

    const LINK_CHECK_TICKS: u64 = TICKS_PER_SECOND as u64;
    /// Frames received in a row before queued ones are sent.
    const BURST: usize = 16;
    /// A damaged frame is no reason to start over, but many in a row are.
    const MAX_ERRORS: u32 = 8;

    /// An adapter that is ready to work.
    pub trait Adapter: Ethernet<Error = Error> {
        /// Called before each round of work.
        fn begin_round(&mut self) {}
        fn link(&mut self) -> Result<bool, Error>;
    }

    fn count_error(errors: &mut u32, error: EthernetError<Error>) -> Result<(), Error> {
        *errors += 1;
        match error {
            EthernetError::Device(error) if *errors > MAX_ERRORS => Err(error),
            _ if *errors > MAX_ERRORS => Err(Error::Buffer),
            _ => Ok(()),
        }
    }

    /// Moves frames until the link is lost, the adapter fails, or `interrupted` says
    /// that the owner has a command.
    pub fn serve_with(
        adapter: &mut impl Adapter,
        mut interrupted: impl FnMut() -> bool,
    ) -> Result<(), Error> {
        // Used by this thread only, and too large for its stack.
        static mut FRAME: [u8; MAX_FRAME + 4] = [0; MAX_FRAME + 4];
        static mut OUTGOING: [u8; MAX_FRAME] = [0; MAX_FRAME];
        let (frame, outgoing) = unsafe { (&mut *addr_of_mut!(FRAME), &mut *addr_of_mut!(OUTGOING)) };
        let mut errors = 0;
        let mut polled = 0;
        let mut link_checked = sched::cpu_stats().0;
        with_stack(|stack| stack.set_link(Link::Up));
        loop {
            if interrupted() {
                return Err(Error::Link);
            }
            adapter.begin_round();
            for _ in 0..BURST {
                match adapter.receive(frame) {
                    Ok(Some(length)) => {
                        errors = 0;
                        with_stack(|stack| stack.receive_frame(&frame[..length]));
                    }
                    Ok(None) => break,
                    Err(error) => count_error(&mut errors, error)?,
                }
            }
            let now = sched::cpu_stats().0;
            if now != polled {
                polled = now;
                with_stack(Stack::poll);
            }
            while let Some(length) = take_frame(outgoing) {
                if let Err(error) = adapter.transmit_frame(&outgoing[..length]) {
                    count_error(&mut errors, error)?;
                }
            }
            if now >= link_checked + LINK_CHECK_TICKS {
                link_checked = now;
                if !adapter.link()? {
                    return Err(Error::Link);
                }
            }
            sched::wait_event(1);
        }
    }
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
        /// Payload bytes left to discard after an oversized frame.
        discard: usize,
    }

    /// # Safety
    /// Only the network thread may use the port.
    pub unsafe fn connect(_: [u8; 6]) -> Result<SerialLink, Error> {
        write_volatile(ENABLE, 1);
        drain();
        Ok(SerialLink {
            count: 0,
            length: 0,
            discard: 0,
        })
    }

    fn send(byte: u8) {
        unsafe {
            while read_volatile(STATUS) & CAN_SEND == 0 {}
            write_volatile(DATA, byte.into());
        }
    }

    impl SerialLink {
        fn receive_byte(
            &mut self,
            byte: u8,
            buffer: &mut [u8],
        ) -> Result<Option<usize>, EthernetError<Error>> {
            if self.discard != 0 {
                self.discard -= 1;
                return Ok(None);
            }
            match self.count {
                0 | 1 => self.length = self.length << 8 | usize::from(byte),
                at => {
                    let Some(output) = buffer.get_mut(at - 2) else {
                        self.discard = self.length.saturating_sub(self.count - 1);
                        (self.count, self.length) = (0, 0);
                        return Err(EthernetError::BufferTooSmall);
                    };
                    *output = byte;
                }
            }
            self.count += 1;
            if self.count == self.length + 2 {
                let length = self.length;
                (self.count, self.length) = (0, 0);
                return Ok(Some(length));
            }
            Ok(None)
        }
    }

    impl Ethernet for SerialLink {
        type Error = Error;

        fn receive(&mut self, buffer: &mut [u8]) -> Result<Option<usize>, EthernetError<Error>> {
            loop {
                if unsafe { read_volatile(STATUS) } & RECEIVED == 0 {
                    // A rest to discard is no reason to wait; the next call goes on.
                    if self.count == 0 {
                        return Ok(None);
                    }
                    // The port holds only a few bytes; the rest is on its way.
                    continue;
                }
                let byte = unsafe { read_volatile(DATA) } as u8;
                if let Some(length) = self.receive_byte(byte, buffer)? {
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

    #[cfg(test)]
    mod tests {
        use super::*;

        #[test]
        fn oversized_frame_is_discarded_before_valid_input() {
            let mut link = SerialLink {
                count: 0,
                length: 0,
                discard: 0,
            };
            let mut buffer = [0; 1];
            assert_eq!(link.receive_byte(0, &mut buffer), Ok(None));
            assert_eq!(link.receive_byte(3, &mut buffer), Ok(None));
            assert_eq!(link.receive_byte(0xaa, &mut buffer), Ok(None));
            assert_eq!(
                link.receive_byte(0xbb, &mut buffer),
                Err(EthernetError::BufferTooSmall)
            );
            assert_eq!(link.receive_byte(0xcc, &mut buffer), Ok(None));
            assert_eq!(link.receive_byte(0, &mut buffer), Ok(None));
            assert_eq!(link.receive_byte(1, &mut buffer), Ok(None));
            assert_eq!(link.receive_byte(0xdd, &mut buffer), Ok(Some(1)));
            assert_eq!(buffer, [0xdd]);
        }
    }
}
