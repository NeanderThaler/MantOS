//! A USB device whose driver is not part of the controller: its control ring,
//! its bulk endpoints and the transfers which wait for data. The kernel's Wi-Fi
//! driver uses it, or a module through [`super::user`].
//!
//! A part of the [controller](super), whose ports and command ring it uses.

use core::sync::atomic::{compiler_fence, Ordering};

#[cfg(qca_firmware)]
use mantos_core::usb::Setup;
use mantos_core::usb::{Descriptors, Error};
use mantos_core::usb_abi::{USB_ENDPOINTS, USB_TRANSFER_BYTES};

use super::*;

#[derive(Clone, Copy)]
struct EndpointDescription {
    context: u32,
    address: u8,
    direction_in: bool,
    packet_size: u16,
    interval: u8,
    max_burst: u8,
}

struct Layout {
    configuration: u8,
    endpoints: [Option<EndpointDescription>; USB_ENDPOINTS],
    len: usize,
}

fn round_down_power_of_two(value: u16) -> u16 {
    if value == 0 { 0 } else { 1 << (15 - value.leading_zeros()) }
}

fn high_speed_bulk_interval(value: u8) -> u32 {
    if value == 0 { 0 } else { (7 - value.leading_zeros()).min(15) }
}

/// Selects the bulk endpoints of interface 0, not just any HID endpoints.
fn parse_bulk_endpoints(bytes: &[u8], speed: u32) -> Option<Layout> {
    if bytes.len() < 9 || bytes[0] != 9 || bytes[1] != 2 {
        return None;
    }
    let total = usize::from(u16::from_le_bytes([bytes[2], bytes[3]]));
    if total < 9 || total > bytes.len() || total > USB_TRANSFER_BYTES {
        return None;
    }
    let mut layout = Layout {
        configuration: bytes[5],
        endpoints: [const { None }; USB_ENDPOINTS],
        len: 0,
    };
    let mut descriptors = Descriptors::new(&bytes[9..total]);
    let mut interface_zero = false;
    let mut last_context = None;
    while let Some(descriptor) = descriptors.next() {
        let descriptor = descriptor.ok()?;
        let length = descriptor.len();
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
                let context = u32::from(context_of(number, direction_in));
                if layout.endpoints.iter().flatten().any(|found| found.context == context)
                    || layout.len == USB_ENDPOINTS
                {
                    return None;
                }
                let packet_size = u16::from_le_bytes([descriptor[4], descriptor[5]]) & 0x07ff;
                if packet_size == 0 {
                    return None;
                }
                layout.endpoints[layout.len] = Some(EndpointDescription {
                    context,
                    address: descriptor[2],
                    direction_in,
                    packet_size,
                    interval: descriptor[6],
                    max_burst: 0,
                });
                last_context = Some(layout.len);
                layout.len += 1;
            }
            48 if length == 6 && interface_zero => {
                if let Some(last) = last_context {
                    if speed >= 4 {
                        if let Some(endpoint) = layout.endpoints[last].as_mut() {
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

/// The pages of an enabled slot. They are free again once it is disabled.
#[derive(Default)]
pub(super) struct SlotMemory {
    pub(super) input: u64,
    pub(super) output: u64,
    /// The buffer of the control endpoint.
    pub(super) buffer: u64,
    /// Dedicated DMA pages for synchronous hub class requests and notifications.
    pub(super) hub_buffer: u64,
    pub(super) hub_event_buffer: u64,
    pub(super) ring: u64,
    /// Endpoint rings installed during configuration. They stay allocated
    /// until the slot has been disabled, including on a setup failure.
    pub(super) endpoint_rings: [u64; USB_ENDPOINTS],
    pub(super) endpoint_ring_count: usize,
}

impl SlotMemory {
    pub(super) fn free(&mut self) {
        let memory = core::mem::take(self);
        for page in [
            memory.input,
            memory.output,
            memory.buffer,
            memory.hub_buffer,
            memory.hub_event_buffer,
            memory.ring,
        ] {
            free(page);
        }
        for page in memory.endpoint_rings.into_iter().take(memory.endpoint_ring_count) {
            free(page);
        }
    }
}

/// Wipes a page, which may hold keys, and returns it.
fn free(page: u64) {
    if page != 0 {
        physical::zero_page(page);
        physical::free_page(page);
    }
}

pub(super) struct BulkTransfer {
    /// The data TRB and, for a packet-aligned OUT transfer, its empty successor.
    requests: [u64; 2],
    count: usize,
    length: usize,
    result: Option<(u32, u32)>,
}

impl BulkTransfer {
    fn record(&mut self, event: Trb) {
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

/// A control transfer which is waited for outside the controller.
pub(super) struct ControlTransfer {
    /// The data TRB, or 0, and the status TRB.
    requests: [u64; 2],
    length: usize,
    actual: usize,
    /// The bytes moved, or the completion code of a failure.
    pub(super) result: Option<Result<usize, u32>>,
}

impl ControlTransfer {
    fn record(&mut self, event: Trb) {
        if self.result.is_some() || !self.requests.contains(&event.parameter) {
            return;
        }
        let code = event.status >> 24;
        if !matches!(code, SUCCESS | SHORT_PACKET) {
            self.result = Some(Err(code));
        } else if event.parameter == self.requests[1] {
            self.result = Some(Ok(self.actual));
        } else {
            let left = if code == SHORT_PACKET { event.status & 0x00ff_ffff } else { 0 };
            self.actual = self.length.saturating_sub(left as usize);
        }
    }
}

pub(super) struct DeviceEndpoint {
    context: u32,
    /// As in the descriptor, with bit 7 for input.
    pub(super) address: u8,
    pub(super) packet: u16,
    ring: Ring,
    pub(super) buffer: u64,
    /// A transfer in the queue, and its completion once done.
    pending: Option<BulkTransfer>,
}

/// The number of transfers which wait at the input endpoint.
const RECEIVE_BUFFERS: usize = 8;

/// The transfers waiting at the input endpoint. The device sends whenever one
/// of them is free, so it does not stall while its driver does something else.
/// They complete in the order in which they were queued.
pub(super) struct Receive {
    /// The device context of the endpoint; 0 before the first receive.
    pub(super) context: u32,
    buffers: [u64; RECEIVE_BUFFERS],
    requests: [u64; RECEIVE_BUFFERS],
    results: [Option<(u32, u32)>; RECEIVE_BUFFERS],
    /// The buffer which completes next.
    head: usize,
}

impl Receive {
    const EMPTY: Self = Self {
        context: 0,
        buffers: [0; RECEIVE_BUFFERS],
        requests: [0; RECEIVE_BUFFERS],
        results: [None; RECEIVE_BUFFERS],
        head: 0,
    };

    fn record(&mut self, event: Trb) {
        let found = (0..RECEIVE_BUFFERS).find(|&index| {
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
        self.head = (index + 1) % RECEIVE_BUFFERS;
        let result = match code {
            SUCCESS | SHORT_PACKET => Ok(USB_TRANSFER_BYTES.saturating_sub(left as usize)),
            STALLED => Err(Error::Stall),
            _ => Err(Error::Transfer),
        };
        Some((index, result))
    }
}

pub(super) struct Device {
    pub(super) slot: u32,
    pub(super) port: u32,
    pub(super) vendor: u16,
    pub(super) product: u16,
    pub(super) speed: u32,
    control: Ring,
    memory: SlotMemory,
    pub(super) endpoints: [Option<DeviceEndpoint>; USB_ENDPOINTS],
    pub(super) receive: Receive,
    pub(super) waiting: Option<ControlTransfer>,
    /// The controller did not confirm that it has let go of the buffers.
    pub(super) broken: bool,
}

impl Device {
    pub(super) fn record(&mut self, event: Trb) {
        let context = event.control >> 16 & 0x1f;
        if context == 1 {
            if let Some(waiting) = self.waiting.as_mut() {
                waiting.record(event);
            }
        } else if context == self.receive.context {
            self.receive.record(event);
        } else if let Some(endpoint) =
            self.endpoints.iter_mut().flatten().find(|found| found.context == context)
        {
            if let Some(pending) = endpoint.pending.as_mut() {
                pending.record(event);
            }
        }
    }
}

impl Controller {
    /// Keeps the device of an enabled slot and configures its bulk endpoints.
    /// The slot and its pages belong to the device from here on; if it cannot
    /// be configured, both are given back.
    pub(super) fn claim(
        &mut self,
        mut device: Device,
        ring: Ring,
        memory: SlotMemory,
    ) -> bool {
        device.control = ring;
        device.memory = memory;
        self.device = Some(device);
        let done = self.configure_bulk().is_some();
        if !done {
            self.drop_device();
        }
        done
    }

    fn configure_bulk(&mut self) -> Option<()> {
        let device = self.device.as_ref()?;
        let (slot, speed) = (device.slot, device.speed);
        let (input, buffer) = (device.memory.input, device.memory.buffer);
        let get = |length: u16| {
            let [low, high] = length.to_le_bytes();
            [0x80, 6, 0, 2, 0, 0, low, high]
        };
        if self.device_control(get(9)).ok()? != 9 {
            return None;
        }
        let total = usize::from(u16::from_le_bytes([
            load::<u8>(buffer, 2),
            load::<u8>(buffer, 3),
        ]));
        if total < 9 || total > USB_TRANSFER_BYTES
            || self.device_control(get(total as u16)).ok()? != total
        {
            return None;
        }
        // SAFETY: As in `switch_avm`; the layout keeps nothing of the page.
        let descriptor =
            unsafe { core::slice::from_raw_parts(pointer::<u8>(buffer, 0), total) };
        let layout = parse_bulk_endpoints(descriptor, speed)?;
        let mut add = 1u32;
        let mut last = 1u32;
        for (index, description) in layout.endpoints.iter().flatten().enumerate() {
            let context = description.context;
            let endpoint_ring = Ring::new()?;
            let Some(endpoint_buffer) = page() else {
                free(endpoint_ring.page);
                return None;
            };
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
            let at = (context as usize + 1) * self.context_size;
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
            last = last.max(context);
            self.device.as_mut()?.endpoints[index] = Some(DeviceEndpoint {
                context,
                address: description.address,
                packet: packet_size as u16,
                ring: endpoint_ring,
                buffer: endpoint_buffer,
                pending: None,
            });
        }
        store(input, 4, add);
        let slot_context = self.context_size;
        let old = load::<u32>(input, slot_context);
        store(input, slot_context, (old & !(0x1f << 27)) | last << 27);
        self.command(input, TRB_CONFIGURE_ENDPOINT << 10 | slot << 24)?;
        self.device_control([0, 9, layout.configuration, 0, 0, 0, 0, 0]).ok()?;
        Some(())
    }

    /// A control transfer of the device whose data is in its buffer, waited for
    /// inside the controller. The length is in the setup packet.
    fn device_control(&mut self, setup: [u8; 8]) -> Result<usize, Error> {
        let device = self.device.as_mut().ok_or(Error::Disconnected)?;
        let (slot, io) = (device.slot, device.memory.buffer);
        // The ring is taken out, so that events which arrive meanwhile can still
        // be noted at the device.
        let mut ring = core::mem::replace(
            &mut device.control,
            Ring { page: 0, next: 0, cycle: CYCLE },
        );
        let result = self.control_transfer(slot, &mut ring, setup, io);
        if let Some(device) = self.device.as_mut() {
            device.control = ring;
        }
        result
    }

    /// Stops all transfers of the device and gives its slot and pages back.
    /// Without the confirmation of the controller, they stay as they are and
    /// the device is not used again.
    pub(super) fn drop_device(&mut self) {
        let Some(mut device) = self.device.take_if(|device| !device.broken) else {
            return;
        };
        let slot = device.slot;
        // An endpoint which is not running refuses; disabling the slot is what
        // ends everything.
        for context in core::iter::once(1)
            .chain(device.endpoints.iter().flatten().map(|found| found.context))
        {
            let _ = self.command(0, TRB_STOP_ENDPOINT << 10 | slot << 24 | context << 16);
        }
        if self.command(0, TRB_DISABLE_SLOT << 10 | slot << 24).is_none() {
            let _ = writeln!(
                Console,
                "usb: port {}: the controller does not release the device",
                device.port
            );
            device.broken = true;
            self.device = Some(device);
            return;
        }
        store(self.contexts, slot as usize * 8, 0u64);
        for endpoint in device.endpoints.iter().flatten() {
            free(endpoint.ring.page);
            free(endpoint.buffer);
        }
        for buffer in device.receive.buffers {
            free(buffer);
        }
        device.memory.free();
        // The device needs a reset before it is used again.
        self.seen &= !(1 << device.port);
        self.dirty |= 1 << device.port;
    }

    /// The buffer of the control endpoint.
    pub(super) fn control_buffer(&self) -> Option<u64> {
        self.device.as_ref().map(|device| device.memory.buffer)
    }

    /// Queues a control transfer of the data in the control buffer.
    pub(super) fn control_start(&mut self, setup: [u8; 8]) -> Result<(), Error> {
        let device = self.device.as_mut().ok_or(Error::Disconnected)?;
        let length = usize::from(u16::from_le_bytes([setup[6], setup[7]]));
        let requests = queue_control(&mut device.control, setup, device.memory.buffer);
        device.waiting = Some(ControlTransfer {
            requests,
            length,
            actual: 0,
            result: None,
        });
        let slot = device.slot;
        compiler_fence(Ordering::SeqCst);
        self.write(self.doorbells + u64::from(slot) * 4, 1);
        Ok(())
    }

    /// A failed control transfer halts the endpoint; lets it go on behind it.
    pub(super) fn recover_control(&mut self) {
        let Some(device) = self.device.as_ref() else {
            return;
        };
        let slot = device.slot;
        let ring = &device.control;
        let next = ring.page + (ring.next * size_of::<Trb>()) as u64 | u64::from(ring.cycle);
        let _ = self.command(0, TRB_RESET_ENDPOINT << 10 | slot << 24 | 1 << 16);
        let _ = self.command(next, TRB_SET_DEQUEUE << 10 | slot << 24 | 1 << 16);
    }

    pub(super) fn endpoint(&mut self, address: u8) -> Result<&mut DeviceEndpoint, Error> {
        self.device
            .as_mut()
            .ok_or(Error::Disconnected)?
            .endpoints
            .iter_mut()
            .flatten()
            .find(|found| found.address == address)
            .ok_or(Error::Unsupported)
    }

    /// Queues a transfer of `length` bytes of an output endpoint's buffer. A
    /// length which fills the last packet is ended by an empty one.
    pub(super) fn queue_out(&mut self, address: u8, length: usize) -> Result<(), Error> {
        let slot = self.device.as_ref().ok_or(Error::Disconnected)?.slot;
        let endpoint = self.endpoint(address)?;
        let mut requests = [0; 2];
        let count = if length % usize::from(endpoint.packet) == 0 {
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
        endpoint.pending = Some(BulkTransfer {
            requests,
            count,
            length,
            result: None,
        });
        let context = endpoint.context;
        compiler_fence(Ordering::SeqCst);
        self.write(self.doorbells + u64::from(slot) * 4, context);
        Ok(())
    }

    /// The result of the queued transfer, if it is done: the bytes moved. The
    /// buffer is wiped then, as a command which installs a key must not stay.
    pub(super) fn take_sent(&mut self, address: u8) -> Result<Option<usize>, Error> {
        let endpoint = self.endpoint(address)?;
        let Some(pending) = endpoint.pending.take() else {
            return Ok(None);
        };
        let Some((code, left)) = pending.result else {
            endpoint.pending = Some(pending);
            return Ok(None);
        };
        physical::zero_page(endpoint.buffer);
        match code {
            SUCCESS | SHORT_PACKET => Ok(Some(pending.length.saturating_sub(left as usize))),
            STALLED => Err(Error::Stall),
            _ => Err(Error::Transfer),
        }
    }

    /// Whether a transfer of the endpoint is still in its queue.
    pub(super) fn sending(&mut self, address: u8) -> Result<bool, Error> {
        let pending = &self.endpoint(address)?.pending;
        Ok(pending.as_ref().is_some_and(|transfer| transfer.result.is_none()))
    }

    #[cfg(qca_firmware)]
    fn send(&mut self, address: u8, data: &[u8]) -> Result<usize, Error> {
        if data.is_empty() || data.len() > USB_TRANSFER_BYTES || address & 0x80 != 0 {
            return Err(Error::Unsupported);
        }
        let endpoint = self.endpoint(address)?;
        if endpoint.pending.is_some() {
            return Err(Error::Transfer);
        }
        let buffer = endpoint.buffer;
        for (offset, byte) in data.iter().enumerate() {
            store(buffer, offset, *byte);
        }
        self.queue_out(address, data.len())?;
        let start = timer::ticks();
        loop {
            self.poll_inner();
            if let Some(moved) = self.take_sent(address)? {
                return Ok(moved);
            }
            if timer::ticks().wrapping_sub(start) > TIME_LIMIT {
                return Err(Error::Timeout);
            }
            core::hint::spin_loop();
        }
    }

    /// Queues the input buffer of this number.
    pub(super) fn post(&mut self, index: usize) -> Result<(), Error> {
        let device = self.device.as_mut().ok_or(Error::Disconnected)?;
        let (slot, context) = (device.slot, device.receive.context);
        let buffer = device.receive.buffers[index];
        let endpoint = device
            .endpoints
            .iter_mut()
            .flatten()
            .find(|found| found.context == context)
            .ok_or(Error::Unsupported)?;
        device.receive.requests[index] = endpoint.ring.push(
            buffer,
            USB_TRANSFER_BYTES as u32,
            TRB_NORMAL << 10 | INTERRUPT_ON_COMPLETION | INTERRUPT_ON_SHORT,
        );
        compiler_fence(Ordering::SeqCst);
        self.write(self.doorbells + u64::from(slot) * 4, context);
        Ok(())
    }

    /// Queues all input buffers at the endpoint of the first receive.
    pub(super) fn listen(&mut self, address: u8) -> Result<(), Error> {
        if address & 0x80 == 0 {
            return Err(Error::Unsupported);
        }
        let context = self.endpoint(address)?.context;
        let device = self.device.as_mut().ok_or(Error::Disconnected)?;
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
        (0..RECEIVE_BUFFERS).try_for_each(|index| self.post(index))
    }

    /// Whether this is the input endpoint which is listened to.
    pub(super) fn listening(&mut self, address: u8) -> bool {
        let Ok(context) = self.endpoint(address).map(|endpoint| endpoint.context) else {
            return false;
        };
        self.device.as_ref().is_some_and(|device| device.receive.context == context)
    }

    /// The oldest finished input: its number, its buffer and the bytes in it.
    /// The caller copies them and queues the buffer again.
    pub(super) fn take_received(&mut self) -> Option<(usize, u64, Result<usize, Error>)> {
        let receive = &mut self.device.as_mut()?.receive;
        let (index, result) = receive.take()?;
        Some((index, receive.buffers[index], result))
    }

    /// What has arrived at an input endpoint, if anything. The buffer is then
    /// queued again.
    #[cfg(qca_firmware)]
    fn receive(&mut self, address: u8, data: &mut [u8]) -> Result<Option<usize>, Error> {
        self.listen(address)?;
        self.poll_inner();
        let Some((index, buffer, result)) = self.take_received() else {
            return Ok(None);
        };
        let result = result.map(|moved| {
            let moved = moved.min(data.len());
            for (offset, byte) in data[..moved].iter_mut().enumerate() {
                *byte = load(buffer, offset);
            }
            Some(moved)
        });
        self.post(index)?;
        result
    }

    /// A vendor request of the kernel's driver.
    #[cfg(qca_firmware)]
    fn vendor_request(
        &mut self,
        request: u8,
        value: u16,
        index: u16,
        data: &mut [u8],
        input: bool,
    ) -> Result<usize, Error> {
        if data.len() > USB_TRANSFER_BYTES {
            return Err(Error::Buffer);
        }
        let io = self.control_buffer().ok_or(Error::Disconnected)?;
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
        let actual = self.device_control(setup)?;
        if input {
            for (offset, byte) in data.iter_mut().enumerate().take(actual) {
                *byte = load(io, offset);
            }
        }
        Ok(actual)
    }
}

impl Device {
    /// A device before [`Controller::claim`].
    pub(super) fn new(
        slot: u32,
        port: u32,
        speed: u32,
        vendor: u16,
        product: u16,
    ) -> Self {
        Self {
            slot,
            port,
            vendor,
            product,
            speed,
            control: Ring { page: 0, next: 0, cycle: CYCLE },
            memory: SlotMemory::default(),
            endpoints: [const { None }; USB_ENDPOINTS],
            receive: Receive::EMPTY,
            waiting: None,
            broken: false,
        }
    }
}

/// Lets the kernel's driver use the controller, unless a module has the device.
#[cfg(qca_firmware)]
fn with_kernel<R>(
    operation: impl FnOnce(&mut Controller) -> Result<R, Error>,
) -> Result<R, Error> {
    if !READY.load(Ordering::Acquire) || super::user::module().is_some() {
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
#[cfg(qca_firmware)]
pub struct QcaTransport;

#[cfg(qca_firmware)]
impl qca9377::Transport for QcaTransport {
    type Error = Error;

    fn control_out(
        &mut self,
        request: u8,
        value: u16,
        index: u16,
        data: &[u8],
    ) -> Result<usize, Error> {
        if data.len() > USB_TRANSFER_BYTES {
            return Err(Error::Buffer);
        }
        let mut buffer = [0u8; USB_TRANSFER_BYTES];
        buffer[..data.len()].copy_from_slice(data);
        with_kernel(|controller| {
            controller.vendor_request(request, value, index, &mut buffer[..data.len()], false)
        })
    }

    fn control_in(
        &mut self,
        request: u8,
        value: u16,
        index: u16,
        data: &mut [u8],
    ) -> Result<usize, Error> {
        with_kernel(|controller| controller.vendor_request(request, value, index, data, true))
    }

    fn bulk_out(&mut self, endpoint: u8, data: &[u8]) -> Result<usize, Error> {
        with_kernel(|controller| controller.send(endpoint, data))
    }

    fn try_bulk_in(&mut self, endpoint: u8, data: &mut [u8]) -> Result<Option<usize>, Error> {
        with_kernel(|controller| controller.receive(endpoint, data))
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
            if let Some(length) = with_kernel(|controller| controller.receive(endpoint, data))? {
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
    fn bulk_transfer_waits_for_its_last_trb() {
        let mut transfer = BulkTransfer {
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
    fn bulk_transfer_reports_a_short_write() {
        let mut transfer = BulkTransfer {
            requests: [0x1000, 0],
            count: 1,
            length: 100,
            result: None,
        };
        transfer.record(transfer_event(0x1000, SHORT_PACKET, 25));
        assert_eq!(transfer.result, Some((SHORT_PACKET, 25)));
    }

    #[test]
    fn receive_buffers_are_taken_in_the_order_they_were_queued() {
        let mut receive = Receive::EMPTY;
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
    fn bulk_endpoints_are_selected_by_direction() {
        let mut bytes = [0u8; 38];
        bytes[..9].copy_from_slice(&[9, 2, 38, 0, 1, 1, 0, 0x80, 50]);
        bytes[9..18].copy_from_slice(&[9, 4, 0, 0, 8, 0xff, 0, 0, 0]);
        bytes[18..25].copy_from_slice(&[7, 5, 0x81, 2, 0, 2, 0]);
        bytes[25..31].copy_from_slice(&[6, 48, 3, 0, 0, 0]);
        bytes[31..38].copy_from_slice(&[7, 5, 0x02, 2, 0, 2, 0]);
        let layout = parse_bulk_endpoints(&bytes, 4).unwrap();
        assert_eq!(layout.len, 2);
        let [Some(input), Some(output)] = [layout.endpoints[0], layout.endpoints[1]] else {
            panic!("two endpoints");
        };
        assert_eq!((input.address, input.context), (0x81, u32::from(context_of(1, true))));
        assert_eq!((output.address, output.context), (0x02, u32::from(context_of(2, false))));
        assert!(input.direction_in);
        assert_eq!(input.max_burst, 3);
        assert!(!output.direction_in);
        assert_eq!(output.max_burst, 0);
    }

    #[test]
    fn malformed_descriptors_are_rejected() {
        assert!(parse_bulk_endpoints(&[9, 2, 9], 3).is_none());
        assert_eq!(round_down_power_of_two(48), 32);
        assert_eq!(round_down_power_of_two(64), 64);
        assert_eq!(high_speed_bulk_interval(0), 0);
        assert_eq!(high_speed_bulk_interval(3), 1);
        assert_eq!(high_speed_bulk_interval(4), 2);
    }

    #[test]
    fn a_control_transfer_ends_with_its_status_stage_or_an_error() {
        let waiting = || ControlTransfer {
            requests: [0x1000, 0x1010],
            length: 18,
            actual: 0,
            result: None,
        };
        let mut transfer = waiting();
        transfer.record(transfer_event(0x1000, SHORT_PACKET, 10));
        assert!(transfer.result.is_none());
        transfer.record(transfer_event(0x2000, SUCCESS, 0));
        assert!(transfer.result.is_none());
        transfer.record(transfer_event(0x1010, SUCCESS, 0));
        assert_eq!(transfer.result, Some(Ok(8)));
        let mut transfer = waiting();
        transfer.record(transfer_event(0x1000, STALLED, 18));
        assert_eq!(transfer.result, Some(Err(STALLED)));
    }
}
