//! BCM2835 DWC OTG: one polled buffer-DMA channel for Ethernet and HID.

use crate::usb::{Device, Error, Host, Route, Setup, Speed};
use core::ptr::{copy_nonoverlapping, read_volatile, write_volatile};

pub mod engine;
pub mod engine_run;
pub mod split;
#[cfg(any(target_arch = "arm", test))]
mod split_adapter;

const BASE: usize = 0x2098_0000;
#[cfg(target_arch = "arm")]
use crate::board::{drain as barrier, now as clock};
const GAHBCFG: usize = 0x008;
const GUSBCFG: usize = 0x00c;
const GRSTCTL: usize = 0x010;
const GINTSTS: usize = 0x014;
const GINTMSK: usize = 0x018;
const GRXFSIZ: usize = 0x024;
const GNPTXFSIZ: usize = 0x028;
const GSNPSID: usize = 0x040;
const GHWCFG2: usize = 0x048;
const GHWCFG3: usize = 0x04c;
const HPTXFSIZ: usize = 0x100;
const HCFG: usize = 0x400;
const HFIR: usize = 0x404;
const HFNUM: usize = 0x408;
const HPRT: usize = 0x440;
const HCCHAR: usize = 0x500;
const HCSPLT: usize = 0x504;
const HCINT: usize = 0x508;
const HCINTMSK: usize = 0x50c;
const HCTSIZ: usize = 0x510;
const HCDMA: usize = 0x514;
const PCGCCTL: usize = 0xe00;

const CONNECTED: u32 = 1;
const ENABLED: u32 = 1 << 2;
const OVERCURRENT: u32 = 1 << 4;
const RESET: u32 = 1 << 8;
const POWER: u32 = 1 << 12;
const SPEED: u32 = 3 << 17;
const CHENA: u32 = 1 << 31;
const CHDIS: u32 = 1 << 30;
const IN: u32 = 1 << 15;
const COMPLETE: u32 = 1;
const HALTED: u32 = 1 << 1;
const AHB_ERROR: u32 = 1 << 2;
const STALL: u32 = 1 << 3;
const NAK: u32 = 1 << 4;
const NYET: u32 = 1 << 6;
const FAULTS: u32 = AHB_ERROR | (0xf << 7); // transaction, babble, overrun, toggle
const DATA1: u32 = 2 << 29;
const SETUP: u32 = 3 << 29;
const PING: u32 = 1 << 31;
const ONE_PACKET: u32 = 1 << 19;
/// Time for everything between two calls of [`Dwc::renew`].
const LIFETIME_US: u32 = 9_000_000;
/// Time for one packet. Other threads may run in between.
const PACKET_US: u32 = 400_000;
const BULK_MPS: usize = 512;
const GUSBCFG_TIMING_MASK: u32 = 0x7 | (0xf << 10);
const GUSBCFG_HOST_TIMING: u32 = 0x7 | (9 << 10);
const HS_FRAME_INTERVAL: u32 = 125 * 60 - 1;
const FS_LS_FRAME_INTERVAL: u32 = 1000 * 60 - 1;

/// Memory for one packet, shared with the controller.
#[repr(align(64))]
#[allow(dead_code)] // Used through a pointer.
pub struct Bounce([u8; BULK_MPS]);

#[allow(dead_code)] // The kernel uses reserved memory instead.
impl Bounce {
    pub const fn new() -> Self {
        Self([0; BULK_MPS])
    }
}

/// Stops DMA without waiting for a USB thread or resetting the controller.
/// Returns false if the channel does not quiesce within a short bound.
#[cfg(all(target_arch = "arm", not(feature = "tab")))]
pub fn stop() -> bool {
    write(GINTMSK, 0);
    write(HCINTMSK, 0);
    let channel = read(HCCHAR);
    if channel & CHENA != 0 {
        write(HCCHAR, channel | CHENA | CHDIS);
        barrier();
        let start = clock();
        while read(HCCHAR) & CHENA != 0 || read(HCINT) & HALTED == 0 {
            if clock().wrapping_sub(start) >= 10_000 {
                return false;
            }
        }
    }
    write(GAHBCFG, 0);
    barrier();
    read(HCCHAR) & CHENA == 0
}

fn host_phy_config(current: u32) -> u32 {
    (current & !(0x407f_83f8 | GUSBCFG_TIMING_MASK)) | (1 << 29) | GUSBCFG_HOST_TIMING
}

fn high_speed_hfir(current: u32) -> u32 {
    (current & !0xffff) | HS_FRAME_INTERVAL
}

#[cfg(not(target_arch = "arm"))]
fn barrier() {
    unreachable!("host tests must not access MMIO")
}

#[cfg(not(target_arch = "arm"))]
fn clock() -> u32 {
    unreachable!("host tests must not access MMIO")
}

fn read(reg: usize) -> u32 {
    unsafe { read_volatile((BASE + reg) as *const u32) }
}

fn write(reg: usize, value: u32) {
    unsafe { write_volatile((BASE + reg) as *mut u32, value) }
}

fn poll(
    started: u32,
    limit: u32,
    mut now: impl FnMut() -> u32,
    mut ready: impl FnMut(u32) -> bool,
) -> Result<(), Error> {
    let start = now();
    let mut last = start;
    let mut frozen = 0;
    loop {
        let time = now();
        let elapsed = time.wrapping_sub(start);
        if time.wrapping_sub(started) >= LIFETIME_US || frozen >= 8192 {
            return Err(Error::Timeout);
        }
        // Look before giving up: another thread may have used all the time.
        if ready(elapsed) {
            return Ok(());
        }
        if elapsed >= limit {
            return Err(Error::Timeout);
        }
        frozen = if time == last { frozen + 1 } else { 0 };
        last = time;
    }
}

fn port() -> Result<(), Error> {
    let state = read(HPRT);
    if state & (CONNECTED | ENABLED | OVERCURRENT) != (CONNECTED | ENABLED) {
        Err(Error::Disconnected)
    } else if ((state & SPEED) >> 17) >= 2 {
        Err(Error::Unsupported)
    } else {
        Ok(())
    }
}

fn root_port_speed() -> Result<Speed, Error> {
    let state = read(HPRT);
    if state & (CONNECTED | ENABLED | OVERCURRENT) != (CONNECTED | ENABLED) {
        return Err(Error::Disconnected);
    }
    match (state & SPEED) >> 17 {
        0 => Ok(Speed::High),
        1 => Ok(Speed::Full),
        2 => Ok(Speed::Low),
        _ => Err(Error::Unsupported),
    }
}

fn frame_interval(speed: Speed, current: u32) -> u32 {
    match speed {
        Speed::High => high_speed_hfir(current),
        Speed::Full | Speed::Low => (current & !0xffff) | FS_LS_FRAME_INTERVAL,
    }
}

enum Stage {
    Setup,
    Control,
    Bulk(u8),
}

enum Data<'a> {
    In(&'a mut [u8]),
    Out(&'a [u8]),
}

/// The latest transaction and running totals, for diagnosing a failure.
#[derive(Clone, Copy, Default)]
pub struct Activity {
    pub address: u8,
    pub setup: [u8; 8],
    pub interrupts: u32,
    pub transfer_size: u32,
    pub controls: u32,
    pub sent: u32,
    pub received: u32,
}

/// Controller registers that identify it and show its port, for diagnostics.
#[cfg(all(target_arch = "arm", feature = "ethernet-log"))]
pub fn registers() -> [(&'static str, u32); 8] {
    [
        ("id", read(GSNPSID)),
        ("hw2", read(GHWCFG2)),
        ("hw3", read(GHWCFG3)),
        ("usbcfg", read(GUSBCFG)),
        ("rst", read(GRSTCTL)),
        ("sts", read(GINTSTS)),
        ("hfir", read(HFIR)),
        ("port", read(HPRT)),
    ]
}

pub struct Dwc {
    pub activity: Activity,
    pub nak: u32,
    pub nyet: u32,
    buffer: *mut u8,
    pause: Option<fn(u32)>,
    started: u32,
    poisoned: bool,
    storage_packet: bool,
    // Per address, OUT in bits 0..15, IN in bits 16..31.
    data1: [u32; 128],
    ping: [u16; 128],
}

impl Dwc {
    /// # Safety
    /// Call once with exclusive ownership of the powered BCM2835 USB block,
    /// identity-mapped low RAM and the system timer running. Nothing else may use
    /// the buffer, and the processor must not cache it.
    ///
    /// `pause` can let others work during longer waits, given in microseconds.
    pub unsafe fn init(buffer: *mut Bounce, pause: Option<fn(u32)>) -> Result<Self, Error> {
        let mut host = Self {
            activity: Activity::default(),
            nak: 0,
            nyet: 0,
            buffer: buffer.cast(),
            pause,
            started: clock(),
            poisoned: false,
            storage_packet: false,
            data1: [0; 128],
            ping: [0; 128],
        };
        let hw = read(GHWCFG2);
        if read(GSNPSID) >> 12 != 0x4f542
            || (hw >> 3) & 3 != 2
            || hw & (1 << 19) == 0
            || read(GHWCFG3) >> 16 < 774 + 256 + 512
        {
            return Err(Error::Unsupported);
        }

        write(GINTMSK, 0);
        write(GAHBCFG, 0);
        write(PCGCCTL, 0);
        // UTMI+ 8-bit PHY, no HNP/SRP, force host. Host mode needs explicit
        // PHY timeout/turnaround values after the soft reset as well.
        let usb = host_phy_config(read(GUSBCFG));
        write(GUSBCFG, usb);
        host.wait_reg(GRSTCTL, 1 << 31, 1 << 31)?;
        write(GRSTCTL, 1);
        host.wait_reg(GRSTCTL, 1, 0)?;
        host.delay_us(1_000)?;
        write(GUSBCFG, usb);
        host.delay_us(50_000)?;
        host.wait_reg(GINTSTS, 1, 1)?;
        write(PCGCCTL, 0);
        write(GINTMSK, 0);
        host.wait_reg(GRSTCTL, 1 << 31, 1 << 31)?;
        host.wait_reg(HCCHAR, CHENA, 0)?;
        write(GAHBCFG, (1 << 5) | (1 << 4)); // BCM DMA, write responses, IRQ off
        write(HCFG, 0); // HS, 60 MHz, buffer DMA
        write(GRXFSIZ, 774);
        write(GNPTXFSIZ, (256 << 16) | 774);
        write(HPTXFSIZ, (512 << 16) | (774 + 256));
        write(GRSTCTL, (0x10 << 6) | (1 << 5)); // all TX FIFOs
        host.wait_reg(GRSTCTL, 1 << 5, 0)?;
        write(GRSTCTL, 1 << 4);
        host.wait_reg(GRSTCTL, 1 << 4, 0)?;
        write(HCSPLT, 0);
        write(HCINTMSK, 0);

        // Don't echo write-one-to-clear events or the write-one-to-disable bit.
        write(HPRT, POWER);
        poll(host.started, 1_000_000, clock, |_| {
            read(HPRT) & (CONNECTED | OVERCURRENT) != 0
        })?;
        host.delay_us(100_000)?;
        if read(HPRT) & (CONNECTED | OVERCURRENT) != CONNECTED {
            return Err(Error::Disconnected);
        }
        write(HPRT, POWER | RESET);
        let reset = host.delay_us(55_000);
        write(HPRT, POWER);
        reset?;
        host.delay_us(20_000)?;
        let root_speed = root_port_speed()?;
        if root_speed != Speed::High {
            write(HCFG, 1 << 2);
        }
        // HFIR resets to a 1 ms interval; high speed needs 125 us microframes,
        // while a directly attached FS/LS device needs a 1 ms frame.
        write(HFIR, frame_interval(root_speed, read(HFIR)));
        Ok(host)
    }

    /// The hub of the board, which leads to the network chip, is always fast.
    /// Only a keyboard or mouse may be slower.
    #[allow(dead_code)]
    pub fn require_high_speed(self) -> Result<Self, Error> {
        match root_port_speed()? {
            Speed::High => Ok(self),
            _ => Err(Error::Unsupported),
        }
    }

    /// Starts the time for the next operations.
    #[allow(dead_code)]
    pub fn renew(&mut self) {
        self.started = clock();
    }

    fn wait_reg(&self, reg: usize, mask: u32, value: u32) -> Result<(), Error> {
        poll(self.started, PACKET_US, clock, |_| {
            read(reg) & mask == value
        })
    }

    fn reset_toggles(&mut self, address: u8, setup: Setup) {
        let addr = address as usize;
        match (setup.request_type, setup.request) {
            (0, 9) | (1, 11) => {
                // SET_CONFIGURATION or SET_INTERFACE (single interface).
                self.data1[addr] = 0;
                self.ping[addr] = 0;
            }
            (2, 1) if setup.value == 0 => {
                // CLEAR_FEATURE(ENDPOINT_HALT) resets only this direction.
                let ep = setup.index & 15;
                if setup.index & 0x80 == 0 {
                    self.ping[addr] &= !(1 << ep);
                    self.data1[addr] &= !(1 << ep);
                } else {
                    self.data1[addr] &= !(1 << (ep + 16));
                }
            }
            _ => {}
        }
    }

    // Each enable submits exactly one packet. Only a halted channel returns
    // ownership of the bounce buffer, including on a NAK or timeout.
    fn packet(
        &mut self,
        channel: u32,
        size: u32,
        ping: &mut bool,
        poll_in: bool,
    ) -> Result<Option<usize>, Error> {
        let start = clock();
        // Buffer DMA can retry an IN forever without halting. For the first
        // bulk IN packet a NAK means "nothing available", not a received ZLP.
        let events = HALTED | AHB_ERROR | if poll_in { NAK } else { 0 };
        loop {
            let now = clock();
            let remaining = PACKET_US.saturating_sub(now.wrapping_sub(start));
            if remaining == 0 || now.wrapping_sub(self.started) >= LIFETIME_US {
                return Err(Error::Timeout);
            }
            port()?;
            write(HCCHAR, channel);
            write(HCSPLT, 0);
            write(HCINT, 0x7ff);
            write(HCTSIZ, size | ONE_PACKET | if *ping { PING } else { 0 });
            write(HCDMA, self.buffer as u32 | 0x8000_0000);
            barrier();
            write(HCCHAR, channel | CHENA);
            let result = poll(self.started, remaining, clock, |_| {
                read(HCINT) & events != 0 || port().is_err()
            });
            if read(HCINT) & HALTED == 0 {
                write(HCCHAR, channel | CHENA | CHDIS);
                if self.wait_reg(HCINT, HALTED, HALTED).is_err() {
                    self.poisoned = true;
                    return Err(Error::Timeout);
                }
            }
            barrier();
            let irq = read(HCINT);
            self.activity.interrupts = irq;
            self.activity.transfer_size = read(HCTSIZ);
            if irq & NAK != 0 {
                self.nak = self.nak.saturating_add(1);
            }
            if irq & NYET != 0 {
                self.nyet = self.nyet.saturating_add(1);
            }
            port()?;
            result?;
            let input = channel & IN != 0;
            *ping = !input && size & SETUP != SETUP && irq & NYET != 0;
            match completion(irq, size, read(HCTSIZ), input)? {
                Some(bytes) => {
                    #[cfg(feature = "usb-thread")]
                    crate::usb_watchdog::progress();
                    return Ok(Some(bytes));
                }
                None if poll_in => return Ok(None),
                None => {
                    *ping = !input && size & SETUP != SETUP;
                    self.delay_us(125)?;
                }
            }
        }
    }

    fn transfer(&mut self, address: u8, stage: Stage, mut data: Data<'_>) -> Result<usize, Error> {
        let (input, len) = match &data {
            Data::In(b) => (true, b.len()),
            Data::Out(b) => (false, b.len()),
        };
        let addr = address as usize;
        if addr >= 128 {
            return Err(Error::Descriptor);
        }
        let (ep, mps, mut pid) = match stage {
            Stage::Setup => (0, 64, SETUP),
            Stage::Control => (0, 64, DATA1),
            Stage::Bulk(ep) => {
                if addr == 0 || !(1..=15).contains(&ep) {
                    return Err(Error::Descriptor);
                }
                if len > 2048 || (input && len == 0) {
                    return Err(Error::Buffer);
                }
                (ep, BULK_MPS, 0)
            }
        };
        if self.poisoned {
            return Err(Error::Transfer);
        }
        let toggle = 1 << (ep + if input { 16 } else { 0 });
        if ep != 0 && self.data1[addr] & toggle != 0 {
            pid = DATA1;
        }
        let channel = ((address as u32) << 22)
            | (1 << 20)
            | if ep == 0 { 0 } else { 2 << 18 }
            | if input { IN } else { 0 }
            | ((ep as u32) << 11)
            | mps as u32;
        let mut offset = 0;
        loop {
            let count = (len - offset).min(mps);
            if let Data::Out(src) = &data {
                unsafe { copy_nonoverlapping(src.as_ptr().add(offset), self.buffer, count) };
            }
            let size = if input { mps } else { count };
            let mut ping = !input && pid != SETUP && self.ping[addr] & (1 << ep) != 0;
            let poll_in = ep != 0 && input && offset == 0;
            let Some(actual) = self.packet(channel, pid | size as u32, &mut ping, poll_in)? else {
                return Ok(0);
            };
            if !input {
                self.ping[addr] &= !(1 << ep);
                if ping {
                    self.ping[addr] |= 1 << ep;
                }
            }
            if ep != 0 {
                self.data1[addr] ^= toggle;
            }
            pid ^= DATA1;
            if actual > count {
                return Err(Error::Buffer);
            }
            if let Data::In(dst) = &mut data {
                unsafe { copy_nonoverlapping(self.buffer, dst.as_mut_ptr().add(offset), actual) };
            }
            offset += actual;
            if offset == len || actual < mps {
                return Ok(offset);
            }
        }
    }
}

// In DMA mode IN reports residual bytes. For an abnormal OUT completion,
// PktCnt reports whether the submitted packet was accepted; XFERSIZE only
// reports bytes transferred through the AHB and cannot make that decision.
fn completion(irq: u32, size: u32, residual: u32, input: bool) -> Result<Option<usize>, Error> {
    if irq & STALL != 0 {
        return Err(Error::Stall);
    }
    if irq & FAULTS != 0 {
        return Err(Error::Transfer);
    }
    if irq & COMPLETE != 0 {
        let requested = size & 0x7ffff;
        let left = if input { residual & 0x7ffff } else { 0 };
        let bytes = requested.checked_sub(left).ok_or(Error::Transfer)?;
        Ok(Some(bytes as usize))
    } else if !input && irq & NYET != 0 {
        match (residual >> 19) & 0x3ff {
            0 => Ok(Some((size & 0x7ffff) as usize)),
            1 => Ok(None),
            _ => Err(Error::Transfer),
        }
    } else if irq & NAK != 0 {
        Ok(None)
    } else {
        Err(Error::Transfer)
    }
}

impl Host for Dwc {
    fn controller_failed(&self) -> bool {
        self.poisoned
    }

    fn renew(&mut self) {
        self.started = clock();
    }

    fn control(&mut self, address: u8, setup: Setup, data: &mut [u8]) -> Result<usize, Error> {
        let result = (|| {
            let len = u16::try_from(data.len()).map_err(|_| Error::Buffer)?;
            self.activity.address = address;
            self.activity.setup = setup.bytes(len);
            self.activity.controls += 1;
            self.transfer(address, Stage::Setup, Data::Out(&setup.bytes(len)))?;
            let input = len != 0 && setup.request_type & 0x80 != 0;
            let actual = if len == 0 {
                0
            } else if input {
                self.transfer(address, Stage::Control, Data::In(data))?
            } else {
                self.transfer(address, Stage::Control, Data::Out(data))?
            };
            let status = if input {
                Data::Out(&[])
            } else {
                Data::In(&mut [])
            };
            self.transfer(address, Stage::Control, status)?;
            self.reset_toggles(address, setup);
            Ok(actual)
        })();
        #[cfg(feature = "usb-thread")]
        if let Err(error) = result {
            #[cfg(target_arch = "arm")]
            let (hcsplt, hprt) = (read(HCSPLT), read(HPRT));
            #[cfg(not(target_arch = "arm"))]
            let (hcsplt, hprt) = (0, 0);
            crate::usb_diagnosis::with_log(|log| {
                log.failure(
                    crate::usb_diagnosis::time_ms(),
                    "control",
                    self.activity.setup,
                    self.activity.interrupts,
                    self.activity.transfer_size,
                    hcsplt,
                    hprt,
                    error as u32,
                )
            });
        }
        result
    }

    fn routed_control(
        &mut self,
        route: Route,
        address: u8,
        setup: Setup,
        data: &mut [u8],
    ) -> Result<usize, Error> {
        split_adapter::routed_control(self, route, address, setup, data)
    }

    fn bulk_step(
        &mut self,
        transfer: &mut engine_run::Run,
        data: &mut [u8],
    ) -> Result<Option<usize>, Error> {
        split_adapter::bulk_step(self, transfer, data)
    }

    fn root_route(&mut self) -> Result<Route, Error> {
        split_adapter::root_route()
    }

    fn interrupt_in(
        &mut self,
        route: Route,
        address: u8,
        endpoint: u8,
        max_packet_size: usize,
        data: &mut [u8],
    ) -> Result<usize, Error> {
        split_adapter::interrupt_in(self, route, address, endpoint, max_packet_size, data)
    }

    fn bulk_out(&mut self, device: Device, data: &[u8]) -> Result<(), Error> {
        self.transfer(
            device.address,
            Stage::Bulk(device.bulk_out),
            Data::Out(data),
        )?;
        self.activity.sent += 1;
        Ok(())
    }

    fn bulk_in(&mut self, device: Device, data: &mut [u8]) -> Result<usize, Error> {
        let count = self.transfer(device.address, Stage::Bulk(device.bulk_in), Data::In(data))?;
        self.activity.received += u32::from(count != 0);
        Ok(count)
    }

    fn delay_us(&mut self, us: u32) -> Result<(), Error> {
        let start = clock();
        if let Some(pause) = self.pause.filter(|_| us >= 10_000) {
            pause(us);
        }
        let result = poll(self.started, u32::MAX, clock, |_| {
            clock().wrapping_sub(start) >= us
        });
        #[cfg(feature = "usb-thread")]
        if result.is_ok() {
            crate::usb_watchdog::progress();
        }
        result
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn polls_bound_frozen_clocks_and_share_the_deadline_across_wrap() {
        assert_eq!(poll(0, 500, || 0, |_| false), Err(Error::Timeout));
        let start = u32::MAX - 10;
        let mut t = start;
        let mut tick = || {
            t = t.wrapping_add(10);
            t
        };
        assert_eq!(poll(start, 100, &mut tick, |us| us >= 30), Ok(()));
        assert_eq!(poll(start, 40, &mut tick, |_| false), Err(Error::Timeout));
        let end = start.wrapping_add(LIFETIME_US);
        assert_eq!(poll(start, 500, || end, |_| true), Err(Error::Timeout));
    }

    #[test]
    fn short_including_zero_and_invalid_dma_lengths() {
        let done = COMPLETE | HALTED;
        assert_eq!(completion(done, DATA1 | 512, 433, true), Ok(Some(79)));
        assert_eq!(completion(done, 64, DATA1 | 64, true), Ok(Some(0)));
        assert_eq!(completion(done, 64, 65, true), Err(Error::Transfer));
        assert_eq!(completion(done | NYET, 33, 33, false), Ok(Some(33)));
    }

    #[test]
    fn host_phy_and_frame_timing_match_bcm2835_host_mode() {
        assert_eq!(host_phy_config(0x0a00), 0x2000_2407);
        assert_eq!(host_phy_config(0x8000_0a00), 0xa000_2407);
        assert_eq!(high_speed_hfir(60_000), 7_499);
        assert_eq!(high_speed_hfir(0x0001_ea60), 0x0001_1d4b);
        assert_eq!(frame_interval(Speed::High, 60_000), 7_499);
        assert_eq!(frame_interval(Speed::Full, 60_000), 59_999);
        assert_eq!(frame_interval(Speed::Low, 0x0001_0000), 0x0001_ea5f);
    }

    #[test]
    fn retry_only_unacknowledged_packets() {
        let irq = HALTED | NAK;
        assert_eq!(completion(irq, 64, 64, true), Ok(None));
        assert_eq!(completion(irq | COMPLETE, 64, 0, true), Ok(Some(64)));
        assert_eq!(completion(irq | STALL, 64, 0, true), Err(Error::Stall));
        assert_eq!(completion(HALTED | NYET, 512, ONE_PACKET, false), Ok(None));
        assert_eq!(completion(HALTED | NYET, 512, 0, false), Ok(Some(512)));
        assert_eq!(completion(HALTED | NAK, 64, 0, false), Ok(None));
        assert_eq!(completion(HALTED | NAK, 64, ONE_PACKET, false), Ok(None));
        assert_eq!(
            completion(HALTED | NAK | NYET, 512, 0, false),
            Ok(Some(512))
        );
        assert_eq!(
            completion(HALTED | NYET | STALL, 512, 0, false),
            Err(Error::Stall)
        );
        assert_eq!(
            completion(HALTED | NYET | AHB_ERROR, 512, 0, false),
            Err(Error::Transfer)
        );
        assert_eq!(completion(HALTED, 64, 0, true), Err(Error::Transfer));
        assert_eq!(
            completion(irq | AHB_ERROR, 64, 0, true),
            Err(Error::Transfer)
        );
    }

    #[test]
    fn clearing_halt_only_resets_the_selected_endpoint_and_direction() {
        let mut host = Dwc {
            buffer: core::ptr::null_mut(),
            pause: None,
            activity: Activity::default(),
            nak: 0,
            nyet: 0,
            started: 0,
            poisoned: false,
            storage_packet: false,
            data1: [0x0002_0006; 128],
            ping: [6; 128],
        };
        let mut setup = Setup {
            request_type: 2,
            request: 1,
            value: 0,
            index: 0x81,
        };
        host.reset_toggles(3, setup);
        assert_eq!((host.data1[3], host.ping[3]), (6, 6));
        setup.index = 1;
        host.reset_toggles(3, setup);
        assert_eq!((host.data1[3], host.ping[3]), (4, 4));
        assert_eq!(host.data1[2], 0x0002_0006);
    }

    #[test]
    fn reject_invalid_channels_and_oversize_before_dma() {
        let mut host = Dwc {
            buffer: core::ptr::null_mut(),
            pause: None,
            activity: Activity::default(),
            nak: 0,
            nyet: 0,
            started: 0,
            poisoned: false,
            storage_packet: false,
            data1: [0; 128],
            ping: [0; 128],
        };
        let mut d = Device {
            address: 2,
            bulk_in: 1,
            bulk_out: 2,
        };
        assert_eq!(host.bulk_in(d, &mut [0; 2049]), Err(Error::Buffer));
        assert_eq!(host.bulk_out(d, &[0; 2049]), Err(Error::Buffer));
        d.bulk_in = 0x81;
        d.bulk_out = 0;
        assert_eq!(host.bulk_in(d, &mut [0; 1]), Err(Error::Descriptor));
        assert_eq!(host.bulk_out(d, &[]), Err(Error::Descriptor));
        d.address = 128;
        d.bulk_in = 1;
        assert_eq!(host.bulk_in(d, &mut [0; 1]), Err(Error::Descriptor));
    }
}
