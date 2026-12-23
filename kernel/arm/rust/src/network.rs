//! The network of the Pi: the shared [`Stack`], and a thread that owns the adapter.
//!
//! The network chip hangs on the USB bus, where a transfer takes much longer than
//! a memory access. Programs therefore only use the stack, and this thread moves
//! the frames between it and the adapter. If the adapter fails, the thread starts
//! over, and everything else goes on.

use core::ptr::addr_of_mut;

use mantos_core::net::stack::{Link, NetworkConfig, Stack, MAX_FRAME};
use mantos_core::{Ethernet, EthernetError};

use crate::interrupts::{interrupt_restore, interrupt_save, TICKS_PER_SECOND};
use crate::sched;
use crate::usb::Error;

/// Pause after a failure before the adapter is started again.
const RESTART_TICKS: u32 = 2 * TICKS_PER_SECOND;
const LINK_CHECK_TICKS: u64 = TICKS_PER_SECOND as u64;
/// Frames received in a row before queued ones are sent.
const BURST: usize = 16;
/// A damaged frame is no reason to start over, but many in a row are.
const MAX_ERRORS: u32 = 8;

static mut STACK: Stack = Stack::new();
static mut MAC: Option<[u8; 6]> = None;

/// Lets a program or the network thread use the stack.
pub fn with_stack<R>(operation: impl FnOnce(&mut Stack) -> R) -> R {
    let status = interrupt_save();
    let stack = unsafe { &mut *addr_of_mut!(STACK) };
    stack.set_time(sched::cpu_stats().0);
    let result = operation(stack);
    if stack.take_event() {
        sched::notify();
    }
    interrupt_restore(status);
    result
}

/// Sets the address of this machine. Without a hardware address from the firmware
/// there is no network.
///
/// # Safety
/// Call once, before threads run.
pub unsafe fn configure(settings: &str, mac: Option<[u8; 6]>) {
    MAC = mac;
    let config = mac.and_then(|mac| NetworkConfig::parse(settings, mac));
    match config {
        Some(config) => with_stack(|stack| stack.configure_network(config)),
        None => MAC = None,
    }
}

/// An adapter that is ready to work.
pub trait Adapter: Ethernet<Error = Error> {
    /// Called before each round of work.
    fn begin_round(&mut self) {}
    fn link(&mut self) -> Result<bool, Error>;
}

/// Sleeps while other threads run.
fn sleep(ticks: u32) {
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
fn pause(micros: u32) {
    sleep(micros * TICKS_PER_SECOND / 1_000_000);
}

fn count_error(errors: &mut u32, error: EthernetError<Error>) -> Result<(), Error> {
    *errors += 1;
    match error {
        EthernetError::Device(error) if *errors > MAX_ERRORS => Err(error),
        _ if *errors > MAX_ERRORS => Err(Error::Buffer),
        _ => Ok(()),
    }
}

/// Copies the next queued frame, so that the adapter can send it while programs
/// go on.
fn take_frame(buffer: &mut [u8; MAX_FRAME]) -> Option<usize> {
    with_stack(|stack| {
        let frame = stack.frame_to_send()?;
        let length = frame.len();
        buffer[..length].copy_from_slice(frame);
        stack.frame_sent();
        Some(length)
    })
}

/// Moves frames until the cable is pulled or the adapter fails.
fn serve(adapter: &mut impl Adapter) -> Result<(), Error> {
    serve_with(adapter, || false)
}

/// Like [`serve`], but lets the owner interrupt the adapter loop for a command.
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

/// The network thread.
pub extern "C" fn thread() {
    let Some(mac) = (unsafe { MAC }) else {
        return;
    };
    run(|| unsafe { connect(mac) })
}

/// Serves the adapter that `connect` starts, and starts it over when it fails.
pub fn run<A: Adapter>(mut connect: impl FnMut() -> Result<A, Error>) -> ! {
    loop {
        let result = connect().and_then(|mut adapter| serve(&mut adapter));
        let link = match result {
            Err(Error::Link) => Link::Down,
            _ => Link::Missing,
        };
        with_stack(|stack| {
            stack.set_link(link);
            // Nothing can be sent now, and it would be outdated later.
            while stack.frame_to_send().is_some() {
                stack.frame_sent();
            }
        });
        sleep(RESTART_TICKS);
    }
}

#[cfg(not(feature = "serial-network"))]
use usb::connect;
#[cfg(feature = "serial-network")]
use serial::connect;

/// The network chip on the USB bus of the board.
#[cfg(not(feature = "serial-network"))]
mod usb {
    use super::*;
    use crate::dwc::{Bounce, Dwc};
    use crate::usb::Device;
    use crate::{enumerate, memory, smsc95xx};

    pub struct UsbEthernet {
        host: Dwc,
        device: Device,
    }

    /// Starts the USB controller, the hub behind it and the network chip. Without
    /// a cable this fails after five seconds.
    ///
    /// # Safety
    /// Only the network thread may use the USB controller and the memory for it.
    pub unsafe fn connect(mac: [u8; 6]) -> Result<UsbEthernet, Error> {
        let mut host = Dwc::init(memory::DEVICE_MEMORY as *mut Bounce, Some(pause))?
            .require_high_speed()?;
        host.renew();
        let device = enumerate::ethernet(&mut host)?;
        host.renew();
        smsc95xx::init(&mut host, device, mac)?;
        Ok(UsbEthernet { host, device })
    }

    impl Ethernet for UsbEthernet {
        type Error = Error;

        fn receive(&mut self, buffer: &mut [u8]) -> Result<Option<usize>, EthernetError<Error>> {
            smsc95xx::receive(&mut self.host, self.device, buffer)
                .map(|length| (length != 0).then_some(length))
                .map_err(EthernetError::Device)
        }

        fn transmit_frame(&mut self, frame: &[u8]) -> Result<(), EthernetError<Error>> {
            smsc95xx::transmit(&mut self.host, self.device, frame).map_err(EthernetError::Device)
        }
    }

    impl Adapter for UsbEthernet {
        fn begin_round(&mut self) {
            self.host.renew();
        }

        fn link(&mut self) -> Result<bool, Error> {
            smsc95xx::link(&mut self.host, self.device)
        }
    }
}

/// Frames over the second serial port, each after its length in two bytes. This
/// stands in for the network chip in QEMU, which has no such chip.
#[cfg(feature = "serial-network")]
mod serial {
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

    impl Adapter for SerialLink {
        fn link(&mut self) -> Result<bool, Error> {
            Ok(true)
        }
    }
}
