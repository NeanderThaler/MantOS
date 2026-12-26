//! Buffer-DMA adapter for the isolated DWC split-transaction engine.
//!
//! This is deliberately separate from the high-speed Ethernet packet path.
//! The controller has one polled channel in this driver; users must not submit
//! another transfer while one of these operations is running.

use super::engine::{self, Command, PacketIo, PacketResult, DATA1};
use super::split::HCSPLT_COMPSPLT;
use super::split::HCSPLT_SPLTENA;
use super::{
    barrier, clock, poll, port, read, write, Dwc, AHB_ERROR, CHDIS, CHENA, COMPLETE, CONNECTED,
    ENABLED, FAULTS, HALTED, HCCHAR, HCDMA, HCINT, HCINTMSK, HCSPLT, HCTSIZ, HFNUM, HPRT, NAK,
    NYET, OVERCURRENT, PACKET_US, SPEED, STALL,
};
use crate::usb::{Error, Host, Route, Setup, Speed};
use core::ptr::copy_nonoverlapping;

const CHANNEL_DISABLE: u32 = CHDIS;
const INTERRUPT_CLEAR: u32 = 0x7ff;
const ACK: u32 = 1 << 5;
const FRMOVRUN: u32 = 1 << 9;
const PERIODIC: u32 = 3 << 18;
const PACKET_EVENTS: u32 = HALTED | AHB_ERROR | STALL | NAK | NYET | ACK | COMPLETE | FAULTS;

fn interrupt_result(
    command: Command,
    irq: u32,
    residual: u32,
) -> Result<PacketResult, Error> {
    if irq & STALL != 0 {
        return Ok(PacketResult::Stall);
    }
    let periodic_split = command.route.is_split() && command.hcchar & PERIODIC == PERIODIC;
    if periodic_split
        && irq & FRMOVRUN != 0
        && irq & COMPLETE == 0
        && irq & (FAULTS & !FRMOVRUN) == 0
    {
        return Ok(PacketResult::Nyet);
    }
    if irq & FAULTS != 0 || irq & AHB_ERROR != 0 {
        return Err(Error::Transfer);
    }
    let requested = (command.hctsiz & 0x7ffff) as usize;
    let complete_split = command.hcsplt & HCSPLT_COMPSPLT != 0;
    let completed = if irq & COMPLETE != 0 && (!command.route.is_split() || complete_split) {
        let left = if command.input { residual & 0x7ffff } else { 0 };
        let actual = if command.input {
            let actual = (command.hctsiz & 0x7ffff)
                .checked_sub(left)
                .ok_or(Error::Transfer)? as usize;
            if actual > requested {
                return Err(Error::Buffer);
            }
            actual
        } else {
            0
        };
        Some(actual)
    } else {
        None
    };
    if let Some(actual) = completed {
        return Ok(PacketResult::Complete(actual));
    }
    if irq & NYET != 0 {
        return Ok(PacketResult::Nyet);
    }
    if irq & NAK != 0 {
        return Ok(PacketResult::Nak);
    }
    if !complete_split && irq & ACK != 0 {
        return Ok(PacketResult::Ack);
    }
    Err(Error::Transfer)
}

/// The result of a storage packet that was stopped at its time limit. Without any
/// answer nothing was transferred, so it can be sent again until the limit of the
/// whole command. An answer that came while the channel stopped counts.
fn late_result(command: Command, irq: u32, residual: u32) -> Result<PacketResult, Error> {
    if irq & PACKET_EVENTS & !HALTED == 0 {
        return Ok(PacketResult::Nak);
    }
    interrupt_result(command, irq, residual)
}

fn endpoint(command: Command) -> u8 {
    ((command.hcchar >> 11) & 0x0f) as u8
}

fn address(command: Command) -> usize {
    ((command.hcchar >> 22) & 0x7f) as usize
}

fn toggle_bit(command: Command) -> u32 {
    1u32 << (endpoint(command) + if command.input { 16 } else { 0 })
}

fn port_for_route(route: Route) -> Result<(), Error> {
    if route.hub_address != 0 || route.speed == Speed::High {
        return port();
    }
    let state = read(HPRT);
    if state & (CONNECTED | ENABLED | OVERCURRENT) != (CONNECTED | ENABLED) {
        return Err(Error::Disconnected);
    }
    let expected = match route.speed {
        Speed::Low => 2,
        Speed::Full => 1,
        Speed::High => 0,
    };
    if (state & SPEED) >> 17 != expected {
        return Err(Error::Unsupported);
    }
    Ok(())
}

impl Dwc {
    fn split_packet_inner(
        &mut self,
        command: Command,
        data: &mut [u8],
    ) -> Result<PacketResult, Error> {
        if self.poisoned {
            return Err(Error::Transfer);
        }
        let requested = (command.hctsiz & 0x7ffff) as usize;
        let bulk = command.hcchar & (3 << 18) == 2 << 18;
        if data.len() != requested || requested > if bulk { 512 } else { 64 } {
            return Err(Error::Buffer);
        }
        if !command.input && !data.is_empty() {
            unsafe { copy_nonoverlapping(data.as_ptr(), self.buffer, data.len()) };
        }

        write(HCCHAR, command.hcchar);
        write(HCSPLT, command.hcsplt);
        write(HCINT, INTERRUPT_CLEAR);
        write(HCINTMSK, 0);
        write(HCTSIZ, command.hctsiz);
        write(HCDMA, self.buffer as u32 | 0x8000_0000);
        barrier();
        if command.route.is_split() {
            write(HCSPLT, command.hcsplt | HCSPLT_SPLTENA);
        } else {
            write(HCSPLT, 0);
        }
        write(HCCHAR, command.hcchar | CHENA);

        // A device answers at once, if only that it is not ready yet. But the stick of QEMU
        // is silent while its image is slow, and must not get the packet again then.
        let result = poll(self.started, PACKET_US, clock, |_| {
            read(HCINT) & PACKET_EVENTS != 0 || port_for_route(command.route).is_err()
        });
        if read(HCINT) & HALTED == 0 {
            write(HCCHAR, command.hcchar | CHENA | CHANNEL_DISABLE);
            if super::poll(self.started, PACKET_US, clock, |_| {
                read(HCINT) & HALTED != 0
            })
            .is_err()
            {
                self.poisoned = true;
                return Err(Error::Timeout);
            }
        }
        barrier();
        let irq = read(HCINT);
        let residual = read(HCTSIZ);
        self.activity.interrupts = irq;
        self.activity.transfer_size = residual;
        port_for_route(command.route)?;
        let result = match result {
            Err(Error::Timeout) if self.storage_packet => late_result(command, irq, residual)?,
            _ => {
                result?;
                interrupt_result(command, irq, residual)?
            }
        };
        if let PacketResult::Complete(actual) = result {
            if command.input && actual != 0 {
                unsafe { copy_nonoverlapping(self.buffer, data.as_mut_ptr(), actual) };
            }
            return Ok(PacketResult::Complete(actual));
        }
        Ok(result)
    }
    fn split_packet(&mut self, command: Command, data: &mut [u8]) -> Result<PacketResult, Error> {
        let result = self.split_packet_inner(command, data);
        match result {
            Ok(PacketResult::Nak) => self.nak = self.nak.saturating_add(1),
            Ok(PacketResult::Nyet) => self.nyet = self.nyet.saturating_add(1),
            Err(error) => {
                #[cfg(feature = "usb-thread")]
                crate::usb_diagnosis::with_log(|log| {
                    log.failure(
                        crate::usb_diagnosis::time_ms(),
                        "split-packet",
                        self.activity.setup,
                        self.activity.interrupts,
                        self.activity.transfer_size,
                        read(HCSPLT),
                        read(HPRT),
                        error as u32,
                    )
                });
                #[cfg(not(feature = "usb-thread"))]
                let _ = error;
            }
            _ => {}
        }
        result
    }
}

struct SplitIo<'a> {
    host: &'a mut Dwc,
}

impl PacketIo for SplitIo<'_> {
    fn delay_us(&mut self, us: u32) -> Result<(), Error> {
        Host::delay_us(self.host, us)
    }

    fn odd_frame(&self) -> bool {
        read(HFNUM) & 1 != 0
    }

    fn submit(&mut self, command: Command, data: &mut [u8]) -> Result<PacketResult, Error> {
        let result = self.host.split_packet(command, data)?;
        if matches!(result, PacketResult::Complete(_)) && endpoint(command) != 0 {
            let index = address(command);
            if index >= 128 {
                return Err(Error::Descriptor);
            }
            self.host.data1[index] ^= toggle_bit(command);
        }
        Ok(result)
    }
}

fn split_transfer(
    host: &mut Dwc,
    route: Route,
    address: u8,
    endpoint: u8,
    endpoint_type: u32,
    max_packet: usize,
    pid: u32,
    input: bool,
    data: &mut [u8],
    poll: bool,
) -> Result<usize, Error> {
    let mut io = SplitIo { host };
    engine::run(
        route,
        address,
        endpoint,
        endpoint_type,
        max_packet,
        pid,
        input,
        data,
        poll,
        &mut io,
    )
}

pub(super) fn routed_control(
    host: &mut Dwc,
    route: Route,
    address: u8,
    setup: Setup,
    data: &mut [u8],
) -> Result<usize, Error> {
    // High-speed devices never use split transactions, even behind a hub.
    if route.speed == Speed::High {
        return host.control(address, setup, data);
    }
    if route.hub_address != 0 && !route.is_split() {
        return Err(Error::Unsupported);
    }
    let length = u16::try_from(data.len()).map_err(|_| Error::Buffer)?;
    host.activity.address = address;
    host.activity.setup = setup.bytes(length);
    host.activity.controls += 1;

    let actual = engine::control(route, address, setup, data, &mut SplitIo { host })?;
    host.reset_toggles(address, setup);
    Ok(actual)
}

pub(super) fn bulk_step(
    host: &mut Dwc,
    transfer: &mut super::engine_run::Run,
    data: &mut [u8],
) -> Result<Option<usize>, Error> {
    host.storage_packet = true;
    let mut io = SplitIo { host };
    let result = transfer.step(data, &mut io);
    io.host.storage_packet = false;
    match result? {
        super::engine_run::Step::Pending => Ok(None),
        super::engine_run::Step::Done(count) => Ok(Some(count)),
    }
}

pub(super) fn root_route() -> Result<Route, Error> {
    let state = read(HPRT);
    if state & (CONNECTED | ENABLED | OVERCURRENT) != (CONNECTED | ENABLED) {
        return Err(Error::Disconnected);
    }
    let speed = match (state & SPEED) >> 17 {
        0 => Speed::High,
        1 => Speed::Full,
        2 => Speed::Low,
        _ => return Err(Error::Unsupported),
    };
    Ok(Route::direct(speed))
}

pub(super) fn interrupt_in(
    host: &mut Dwc,
    route: Route,
    address: u8,
    endpoint: u8,
    max_packet_size: usize,
    data: &mut [u8],
) -> Result<usize, Error> {
    if (route.hub_address != 0 && !route.is_split() && route.speed != Speed::High)
        || address == 0
        || endpoint == 0
        || data.is_empty()
    {
        return Err(Error::Unsupported);
    }
    if address >= 128 || endpoint > 15 || max_packet_size == 0 || max_packet_size > 64 {
        return Err(Error::Descriptor);
    }
    let index = address as usize;
    let bit = 1u32 << (endpoint + 16);
    let pid = if host.data1[index] & bit != 0 {
        DATA1
    } else {
        0
    };
    split_transfer(
        host,
        route,
        address,
        endpoint,
        3,
        max_packet_size,
        pid,
        true,
        data,
        true,
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn command(periodic: bool) -> Command {
        Command {
            route: Route::via_hub(1, 2, Speed::Low, 8),
            hcchar: if periodic { PERIODIC } else { 1 << 18 },
            hcsplt: HCSPLT_COMPSPLT,
            hctsiz: 8,
            input: true,
        }
    }

    #[test]
    fn a_storage_packet_without_an_answer_is_tried_again() {
        let command = Command {
            route: Route::direct(Speed::High),
            hcchar: 2 << 18,
            hcsplt: 0,
            hctsiz: 512,
            input: true,
        };
        assert_eq!(late_result(command, HALTED, 512), Ok(PacketResult::Nak));
        assert_eq!(late_result(command, HALTED | COMPLETE, 0), Ok(PacketResult::Complete(512)));
        assert_eq!(late_result(command, HALTED | STALL, 512), Ok(PacketResult::Stall));
        assert_eq!(late_result(command, HALTED | AHB_ERROR, 512), Err(Error::Transfer));
    }

    #[test]
    fn periodic_frame_overrun_is_not_a_device_fault() {
        assert_eq!(
            interrupt_result(command(true), FRMOVRUN, 8),
            Ok(PacketResult::Nyet)
        );
        assert_eq!(
            interrupt_result(command(false), FRMOVRUN, 8),
            Err(Error::Transfer)
        );
        assert_eq!(
            interrupt_result(command(true), FRMOVRUN | AHB_ERROR, 8),
            Err(Error::Transfer)
        );
    }
}
