//! A USB device whose driver is not part of the controller: its control ring,
//! its bulk endpoints and the transfers which wait for data. So far it serves
//! the QCA9377 Wi-Fi stick.
//!
//! A part of the [controller](super), whose ports and command ring it uses.

use core::sync::atomic::{compiler_fence, Ordering};

use mantos_core::usb::{Error, Setup};

use super::*;

#[derive(Clone, Copy)]
struct QcaEndpointDescription {
    direction_in: bool,
    packet_size: u16,
    interval: u8,
    max_burst: u8,
}

struct QcaLayout {
    configuration: u8,
    endpoints: [Option<QcaEndpointDescription>; 32],
    len: usize,
}

fn round_down_power_of_two(value: u16) -> u16 {
    if value == 0 { 0 } else { 1 << (15 - value.leading_zeros()) }
}

fn high_speed_bulk_interval(value: u8) -> u32 {
    if value == 0 { 0 } else { (7 - value.leading_zeros()).min(15) }
}

/// Selects the bulk endpoints of the QCA configuration, not just any HID endpoints.
fn parse_qca_descriptor(bytes: &[u8], speed: u32) -> Option<QcaLayout> {
    if bytes.len() < 9 || bytes[0] != 9 || bytes[1] != 2 {
        return None;
    }
    let total = usize::from(u16::from_le_bytes([bytes[2], bytes[3]]));
    if total < 9 || total > bytes.len() || total > QCA_BUFFER_BYTES {
        return None;
    }
    let mut layout = QcaLayout {
        configuration: bytes[5],
        endpoints: [const { None }; 32],
        len: 0,
    };
    let mut descriptors = &bytes[9..total];
    let mut interface_zero = false;
    let mut last_context = None;
    while !descriptors.is_empty() {
        let length = usize::from(descriptors[0]);
        if length < 2 || length > descriptors.len() {
            return None;
        }
        let (descriptor, rest) = descriptors.split_at(length);
        descriptors = rest;
        match descriptor[1] {
            4 if length == 9 => {
                interface_zero = descriptor[3] == 0;
                last_context = None;
            }
            5 if length >= 7 && interface_zero => {
                let number = descriptor[2] & 0x0f;
                let direction_in = descriptor[2] & 0x80 != 0;
                let kind = descriptor[3] & 3;
                if number == 0 || kind != 2 {
                    last_context = None;
                    continue;
                }
                let context = usize::from(qca_context(number, direction_in));
                if layout.endpoints[context].is_some() {
                    return None;
                }
                let packet_size = u16::from_le_bytes([descriptor[4], descriptor[5]]) & 0x07ff;
                if packet_size == 0 {
                    return None;
                }
                layout.endpoints[context] = Some(QcaEndpointDescription {
                    direction_in,
                    packet_size,
                    interval: descriptor[6],
                    max_burst: 0,
                });
                layout.len += 1;
                last_context = Some(context);
            }
            48 if length == 6 && interface_zero => {
                if let Some(context) = last_context {
                    if speed >= 4 {
                        if let Some(endpoint) = layout.endpoints[context].as_mut() {
                            endpoint.max_burst = descriptor[2];
                        }
                    }
                }
            }
            _ => {}
        }
    }
    (layout.len != 0).then_some(layout)
}

pub(super) struct QcaTransfer {
    /// The data TRB and, for a packet-aligned OUT transfer, its empty successor.
    requests: [u64; 2],
    count: usize,
    length: usize,
    result: Option<(u32, u32)>,
}

impl QcaTransfer {
    pub(super) fn record(&mut self, event: Trb) {
        if self.result.is_some()
            || !self.requests[..self.count].contains(&event.parameter)
        {
            return;
        }
        let code = event.status >> 24;
        let left = event.status & 0x00ff_ffff;
        let last = self.requests[self.count - 1];
        // Only the last TRB has IOC. An earlier successful TRB is not the end
        // of a multi-TRB transfer; an error or a short packet ends it.
        if event.parameter == last || code != SUCCESS || left != 0 {
            self.result = Some((code, left));
        }
    }
}

pub(super) struct QcaEndpoint {
    ring: Ring,
    buffer: u64,
    direction_in: bool,
    /// A transfer in the queue, and its completion once done.
    pub(super) pending: Option<QcaTransfer>,
}

/// The number of transfers which wait at the input endpoint.
const QCA_RECEIVE_BUFFERS: usize = 8;

/// The transfers waiting at the input endpoint. The stick sends whenever one
/// of them is free, so it does not stall while the kernel does something else.
/// They complete in the order in which they were queued.
pub(super) struct QcaReceive {
    /// The device context of the endpoint; 0 before the first receive.
    pub(super) context: u32,
    buffers: [u64; QCA_RECEIVE_BUFFERS],
    requests: [u64; QCA_RECEIVE_BUFFERS],
    results: [Option<(u32, u32)>; QCA_RECEIVE_BUFFERS],
    /// The buffer which completes next.
    head: usize,
}

impl QcaReceive {
    const EMPTY: Self = Self {
        context: 0,
        buffers: [0; QCA_RECEIVE_BUFFERS],
        requests: [0; QCA_RECEIVE_BUFFERS],
        results: [None; QCA_RECEIVE_BUFFERS],
        head: 0,
    };

    pub(super) fn record(&mut self, event: Trb) {
        let found = (0..QCA_RECEIVE_BUFFERS).find(|&index| {
            self.results[index].is_none() && self.requests[index] == event.parameter
        });
        if let Some(index) = found {
            self.results[index] = Some((event.status >> 24, event.status & 0x00ff_ffff));
        }
    }

    /// The next buffer in order, once it is done: its number and the bytes in
    /// it. The buffer must then be queued again.
    fn take(&mut self) -> Option<(usize, Result<usize, Error>)> {
        let index = self.head;
        let (code, left) = self.results[index].take()?;
        self.head = (index + 1) % QCA_RECEIVE_BUFFERS;
        let result = match code {
            SUCCESS | SHORT_PACKET => Ok(QCA_BUFFER_BYTES.saturating_sub(left as usize)),
            STALLED => Err(Error::Stall),
            _ => Err(Error::Transfer),
        };
        Some((index, result))
    }
}

pub(super) struct QcaDevice {
    pub(super) slot: u32,
    control: Ring,
    io: u64,
    pub(super) endpoints: [Option<QcaEndpoint>; 32],
    pub(super) receive: QcaReceive,
}

impl Controller {
    /// Configures the QCA9377's bulk endpoints and keeps its control ring alive.
    pub(super) fn set_up_qca(
        &mut self,
        slot: u32,
        speed: u32,
        ring: &mut Ring,
        input: u64,
        buffer: u64,
    ) -> Option<QcaDevice> {
        if self.qca9377.is_some() {
            return None;
        }
        let get = |length: u16| {
            let [low, high] = length.to_le_bytes();
            [0x80, 6, 0, 2, 0, 0, low, high]
        };
        if self.control_transfer(slot, ring, get(9), buffer).ok()? != 9 {
            return None;
        }
        let total = usize::from(u16::from_le_bytes([
            load::<u8>(buffer, 2),
            load::<u8>(buffer, 3),
        ]));
        if total < 9 || total > QCA_BUFFER_BYTES
            || self.control_transfer(slot, ring, get(total as u16), buffer).ok()? != total
        {
            return None;
        }
        // SAFETY: As in `switch_avm`; the layout keeps nothing of the page.
        let descriptor =
            unsafe { core::slice::from_raw_parts(pointer::<u8>(buffer, 0), total) };
        let layout = parse_qca_descriptor(descriptor, speed)?;
        let mut endpoints: [Option<QcaEndpoint>; 32] = [const { None }; 32];
        let mut add = 1u32;
        let mut last = 1u32;
        for context in 0..32 {
            let Some(description) = layout.endpoints[context] else { continue };
            let endpoint_ring = Ring::new()?;
            let endpoint_buffer = page()?;
            let packet_size = if speed == 3 {
                512
            } else if speed == 1 {
                u32::from(round_down_power_of_two(description.packet_size)).clamp(8, 64)
            } else {
                u32::from(description.packet_size)
            };
            let endpoint_type = if description.direction_in { 6 } else { 2 };
            let endpoint_interval = if speed == 3 {
                high_speed_bulk_interval(description.interval)
            } else {
                0
            };
            let at = (context + 1) * self.context_size;
            store(input, at, endpoint_interval << 16);
            store(
                input,
                at + 4,
                3u32 << 1
                    | endpoint_type << 3
                    | u32::from(description.max_burst) << 8
                    | packet_size << 16,
            );
            store(input, at + 8, endpoint_ring.page | u64::from(CYCLE));
            store(input, at + 16, packet_size << 16 | packet_size);
            add |= 1 << context;
            last = last.max(context as u32);
            endpoints[context] = Some(QcaEndpoint {
                ring: endpoint_ring,
                buffer: endpoint_buffer,
                direction_in: description.direction_in,
                pending: None,
            });
        }
        store(input, 4, add);
        let slot_context = self.context_size;
        let old = load::<u32>(input, slot_context);
        store(input, slot_context, (old & !(0x1f << 27)) | last << 27);
        if self
            .command(input, TRB_CONFIGURE_ENDPOINT << 10 | slot << 24)
            .is_none()
            || !self.control(
                slot,
                ring,
                [0, 9, layout.configuration, 0, 0, 0, 0, 0],
                buffer,
            )
        {
            return None;
        }
        let control = core::mem::replace(
            ring,
            Ring { page: 0, next: 0, cycle: CYCLE },
        );
        Some(QcaDevice {
            slot,
            control,
            io: buffer,
            endpoints,
            receive: QcaReceive::EMPTY,
        })
    }

    fn qca_control_inner(
        &mut self,
        request: u8,
        value: u16,
        index: u16,
        data: &mut [u8],
        input: bool,
    ) -> Result<usize, Error> {
        if data.len() > QCA_BUFFER_BYTES {
            return Err(Error::Buffer);
        }
        let device = self.qca9377.as_mut().ok_or(Error::Disconnected)?;
        let (slot, io) = (device.slot, device.io);
        // The ring is taken out, so that events which arrive meanwhile can still
        // be noted at the device.
        let mut ring = core::mem::replace(
            &mut device.control,
            Ring { page: 0, next: 0, cycle: CYCLE },
        );
        let setup = Setup {
            request_type: if input { 0xc0 } else { 0x40 },
            request,
            value,
            index,
        }
        .bytes(data.len() as u16);
        if !input {
            for (offset, byte) in data.iter().enumerate() {
                store(io, offset, *byte);
            }
        }
        let result = self.control_transfer(slot, &mut ring, setup, io);
        if let Some(device) = self.qca9377.as_mut() {
            device.control = ring;
        }
        let actual = result?;
        if input {
            for (offset, byte) in data.iter_mut().enumerate().take(actual) {
                *byte = load(io, offset);
            }
        }
        Ok(actual)
    }

    fn qca_endpoint(&mut self, address: u8) -> Result<(u32, u32, &mut QcaEndpoint), Error> {
        let input = address & 0x80 != 0;
        let context = qca_context(address & 0x0f, input);
        let device = self.qca9377.as_mut().ok_or(Error::Disconnected)?;
        let slot = device.slot;
        match device.endpoints.get_mut(usize::from(context)).and_then(Option::as_mut) {
            Some(endpoint) if address & 0x0f != 0 && endpoint.direction_in == input => {
                Ok((slot, u32::from(context), endpoint))
            }
            _ => Err(Error::Unsupported),
        }
    }

    /// Queues a transfer of `length` bytes of an output endpoint's buffer. A
    /// length which fills the last packet is ended by an empty one.
    fn qca_queue(&mut self, address: u8, length: usize) -> Result<(), Error> {
        let (slot, context, endpoint) = self.qca_endpoint(address)?;
        let mut requests = [0; 2];
        let count = if length % 512 == 0 {
            requests[0] = endpoint.ring.push(
                endpoint.buffer,
                length as u32,
                TRB_NORMAL << 10,
            );
            requests[1] = endpoint.ring.push(
                endpoint.buffer,
                0,
                TRB_NORMAL << 10 | INTERRUPT_ON_COMPLETION,
            );
            2
        } else {
            requests[0] = endpoint.ring.push(
                endpoint.buffer,
                length as u32,
                TRB_NORMAL << 10 | INTERRUPT_ON_COMPLETION,
            );
            1
        };
        endpoint.pending = Some(QcaTransfer {
            requests,
            count,
            length,
            result: None,
        });
        compiler_fence(Ordering::SeqCst);
        self.write(self.doorbells + u64::from(slot) * 4, context);
        Ok(())
    }

    /// The result of the queued transfer, if it is done: the bytes not moved.
    fn qca_done(&mut self, address: u8) -> Result<Option<usize>, Error> {
        let (_, _, endpoint) = self.qca_endpoint(address)?;
        let Some(pending) = endpoint.pending.take() else {
            return Ok(None);
        };
        let Some((code, left)) = pending.result else {
            endpoint.pending = Some(pending);
            return Ok(None);
        };
        match code {
            SUCCESS | SHORT_PACKET => Ok(Some(pending.length.saturating_sub(left as usize))),
            STALLED => Err(Error::Stall),
            _ => Err(Error::Transfer),
        }
    }

    fn qca_send(&mut self, address: u8, data: &[u8]) -> Result<usize, Error> {
        if data.is_empty() || data.len() > QCA_BUFFER_BYTES || address & 0x80 != 0 {
            return Err(Error::Unsupported);
        }
        let (_, _, endpoint) = self.qca_endpoint(address)?;
        if endpoint.pending.is_some() {
            return Err(Error::Transfer);
        }
        let buffer = endpoint.buffer;
        for (offset, byte) in data.iter().enumerate() {
            store(buffer, offset, *byte);
        }
        self.qca_queue(address, data.len())?;
        let start = timer::ticks();
        loop {
            self.poll_inner();
            if let Some(moved) = self.qca_done(address)? {
                // A command which installs a key must not stay here.
                for offset in 0..data.len() {
                    store(buffer, offset, 0u8);
                }
                return Ok(moved);
            }
            if timer::ticks().wrapping_sub(start) > TIME_LIMIT {
                return Err(Error::Timeout);
            }
            core::hint::spin_loop();
        }
    }

    /// Queues the input buffer of this number.
    fn qca_post(&mut self, index: usize) -> Result<(), Error> {
        let device = self.qca9377.as_mut().ok_or(Error::Disconnected)?;
        let (slot, context) = (device.slot, device.receive.context);
        let buffer = device.receive.buffers[index];
        let endpoint = device
            .endpoints
            .get_mut(context as usize)
            .and_then(Option::as_mut)
            .ok_or(Error::Unsupported)?;
        device.receive.requests[index] = endpoint.ring.push(
            buffer,
            QCA_BUFFER_BYTES as u32,
            TRB_NORMAL << 10 | INTERRUPT_ON_COMPLETION | INTERRUPT_ON_SHORT,
        );
        compiler_fence(Ordering::SeqCst);
        self.write(self.doorbells + u64::from(slot) * 4, context);
        Ok(())
    }

    /// Queues all input buffers at the endpoint of the first receive.
    fn qca_listen(&mut self, context: u32) -> Result<(), Error> {
        let device = self.qca9377.as_mut().ok_or(Error::Disconnected)?;
        if device.receive.context == context {
            return Ok(());
        }
        // Only one input endpoint is read.
        if device.receive.context != 0 {
            return Err(Error::Unsupported);
        }
        for buffer in device.receive.buffers.iter_mut().filter(|buffer| **buffer == 0) {
            *buffer = page().ok_or(Error::Buffer)?;
        }
        device.receive.context = context;
        (0..QCA_RECEIVE_BUFFERS).try_for_each(|index| self.qca_post(index))
    }

    /// What has arrived at an input endpoint, if anything. The buffer is then
    /// queued again.
    fn qca_receive(&mut self, address: u8, data: &mut [u8]) -> Result<Option<usize>, Error> {
        if address & 0x80 == 0 {
            return Err(Error::Unsupported);
        }
        let (_, context, _) = self.qca_endpoint(address)?;
        self.qca_listen(context)?;
        self.poll_inner();
        let device = self.qca9377.as_mut().ok_or(Error::Disconnected)?;
        let Some((index, result)) = device.receive.take() else {
            return Ok(None);
        };
        let buffer = device.receive.buffers[index];
        let result = result.map(|moved| {
            let moved = moved.min(data.len());
            for (offset, byte) in data[..moved].iter_mut().enumerate() {
                *byte = load(buffer, offset);
            }
            Some(moved)
        });
        self.qca_post(index)?;
        result
    }
}

fn with_qca<R>(
    operation: impl FnOnce(&mut Controller) -> Result<R, Error>,
) -> Result<R, Error> {
    if !READY.load(Ordering::Acquire) {
        return Err(Error::Disconnected);
    }
    // The timer may be at the controller just now; it is done shortly.
    let start = timer::ticks();
    let _busy = loop {
        match BusyGuard::new() {
            Ok(guard) => break guard,
            Err(error) if timer::ticks().wrapping_sub(start) > TIME_LIMIT => return Err(error),
            Err(_) => core::hint::spin_loop(),
        }
    };
    let controller = unsafe { &mut *core::ptr::addr_of_mut!(CONTROLLER) };
    operation(controller.as_mut().ok_or(Error::Disconnected)?)
}

/// Adapter between the hardware-independent QCA protocols and this controller.
pub struct QcaTransport;

impl qca9377::Transport for QcaTransport {
    type Error = Error;

    fn control_out(
        &mut self,
        request: u8,
        value: u16,
        index: u16,
        data: &[u8],
    ) -> Result<usize, Error> {
        if data.len() > QCA_BUFFER_BYTES {
            return Err(Error::Buffer);
        }
        let mut buffer = [0u8; QCA_BUFFER_BYTES];
        buffer[..data.len()].copy_from_slice(data);
        with_qca(|controller| {
            controller.qca_control_inner(request, value, index, &mut buffer[..data.len()], false)
        })
    }

    fn control_in(
        &mut self,
        request: u8,
        value: u16,
        index: u16,
        data: &mut [u8],
    ) -> Result<usize, Error> {
        with_qca(|controller| controller.qca_control_inner(request, value, index, data, true))
    }

    fn bulk_out(&mut self, endpoint: u8, data: &[u8]) -> Result<usize, Error> {
        with_qca(|controller| controller.qca_send(endpoint, data))
    }

    fn try_bulk_in(&mut self, endpoint: u8, data: &mut [u8]) -> Result<Option<usize>, Error> {
        with_qca(|controller| controller.qca_receive(endpoint, data))
    }

    fn pause(&mut self) {
        pause(10);
    }

    fn now(&mut self) -> u64 {
        timer::ticks()
    }

    fn bulk_in(&mut self, endpoint: u8, data: &mut [u8]) -> Result<usize, Error> {
        let start = timer::ticks();
        loop {
            if let Some(length) = with_qca(|controller| controller.qca_receive(endpoint, data))? {
                return Ok(length);
            }
            if timer::ticks().wrapping_sub(start) > TIME_LIMIT {
                return Err(Error::Timeout);
            }
            core::hint::spin_loop();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn transfer_event(parameter: u64, code: u32, left: u32) -> Trb {
        Trb {
            parameter,
            status: code << 24 | left,
            control: TRB_TRANSFER_EVENT << 10,
        }
    }

    #[test]
    fn qca_transfer_waits_for_its_last_trb() {
        let mut transfer = QcaTransfer {
            requests: [0x1000, 0x1010],
            count: 2,
            length: 512,
            result: None,
        };
        transfer.record(transfer_event(0x2000, SUCCESS, 0));
        assert!(transfer.result.is_none());
        transfer.record(transfer_event(0x1000, SUCCESS, 0));
        assert!(transfer.result.is_none());
        transfer.record(transfer_event(0x1010, SUCCESS, 0));
        assert_eq!(transfer.result, Some((SUCCESS, 0)));
    }

    #[test]
    fn qca_transfer_reports_a_short_write() {
        let mut transfer = QcaTransfer {
            requests: [0x1000, 0],
            count: 1,
            length: 100,
            result: None,
        };
        transfer.record(transfer_event(0x1000, SHORT_PACKET, 25));
        assert_eq!(transfer.result, Some((SHORT_PACKET, 25)));
    }

    #[test]
    fn qca_receive_buffers_are_taken_in_the_order_they_were_queued() {
        let mut receive = QcaReceive::EMPTY;
        for (index, request) in receive.requests.iter_mut().enumerate() {
            *request = 0x1000 + index as u64 * 16;
        }
        receive.record(transfer_event(0x1010, SHORT_PACKET, 4000));
        assert!(receive.take().is_none());
        receive.record(transfer_event(0x1000, SUCCESS, 0));
        assert!(matches!(receive.take(), Some((0, Ok(4096)))));
        assert!(matches!(receive.take(), Some((1, Ok(96)))));
        assert!(receive.take().is_none());
        // Unknown requests change nothing, and errors are passed on.
        receive.record(transfer_event(0x9000, SUCCESS, 0));
        assert!(receive.take().is_none());
        receive.record(transfer_event(0x1020, STALLED, 0));
        assert!(matches!(receive.take(), Some((2, Err(Error::Stall)))));
    }

    #[test]
    fn qca_descriptor_selects_bulk_endpoints_by_direction() {
        let mut bytes = [0u8; 38];
        bytes[..9].copy_from_slice(&[9, 2, 38, 0, 1, 1, 0, 0x80, 50]);
        bytes[9..18].copy_from_slice(&[9, 4, 0, 0, 8, 0xff, 0, 0, 0]);
        bytes[18..25].copy_from_slice(&[7, 5, 0x81, 2, 0, 2, 0]);
        bytes[25..31].copy_from_slice(&[6, 48, 3, 0, 0, 0]);
        bytes[31..38].copy_from_slice(&[7, 5, 0x02, 2, 0, 2, 0]);
        let layout = parse_qca_descriptor(&bytes, 4).unwrap();
        assert_eq!(layout.len, 2);
        let input = layout.endpoints[usize::from(qca_context(1, true))].unwrap();
        let output = layout.endpoints[usize::from(qca_context(2, false))].unwrap();
        assert!(input.direction_in);
        assert_eq!(input.max_burst, 3);
        assert!(!output.direction_in);
        assert_eq!(output.max_burst, 0);
    }

    #[test]
    fn malformed_qca_descriptors_are_rejected() {
        assert!(parse_qca_descriptor(&[9, 2, 9], 3).is_none());
        assert_eq!(round_down_power_of_two(48), 32);
        assert_eq!(round_down_power_of_two(64), 64);
        assert_eq!(high_speed_bulk_interval(0), 0);
        assert_eq!(high_speed_bulk_interval(3), 1);
        assert_eq!(high_speed_bulk_interval(4), 2);
    }
}
