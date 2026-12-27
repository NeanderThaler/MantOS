//! USB host controller (xHCI) of the PC, polled.
//!
//! Takes the controller over, reports what is plugged into its root ports, and reads
//! boot keyboards and mice at every timer tick. It runs when the system starts, unless
//! the settings switch it off. Taking the controller over ends the BIOS emulation of
//! USB keyboards and mice.

use core::fmt::Write;
use core::sync::atomic::{compiler_fence, AtomicBool, Ordering};

use mantos_core::settings;
use mantos_core::usb::{Error, Setup};
use mantos_core::usb_storage::{find_storage, Endpoints, StorageHost};
use mantos_core::hid::{
    find_boot_hids, BootKeyboard, Endpoint, HidInterface, KeyEvents, MouseEvent,
    BOOT_KEYBOARD_REPORT_LEN,
};

use crate::drivers::usb_disk::{self, Pipe, Transfer};
use crate::drivers::{keyboard, mouse, pci, timer};
use crate::fault::Console;
use crate::process::{physical, Pc};

const XHCI_CLASS: u32 = 0x0c_03_30;
const VENDOR_INTEL: u16 = 0x8086;
/// Registers, runtime registers and doorbells of the controllers seen so far.
const REGISTER_BYTES: u64 = 64 * 1024;

// Operational registers.
const USB_COMMAND: usize = 0x00;
const USB_STATUS: usize = 0x04;
const COMMAND_RING: usize = 0x18;
const DEVICE_CONTEXTS: usize = 0x30;
const CONFIGURE: usize = 0x38;
const PORTS: usize = 0x400;
const RUN: u32 = 1;
const RESET: u32 = 1 << 1;
const HALTED: u32 = 1;
const NOT_READY: u32 = 1 << 11;

// Port status and control.
const CONNECTED: u32 = 1;
const ENABLED: u32 = 1 << 1;
const PORT_RESET: u32 = 1 << 4;
const PORT_POWER: u32 = 1 << 9;
/// The bits that keep their meaning when written back. Writing 1 to "enabled" would
/// disable the port, and to a change bit would clear it.
const PORT_KEEP: u32 = 0x0e00_c3e0;
const PORT_CHANGES: u32 = 0x00fe_0000;

// Transfer request blocks.
const TRB_NORMAL: u32 = 1;
const TRB_SETUP: u32 = 2;
const TRB_DATA: u32 = 3;
const TRB_STATUS: u32 = 4;
const TRB_LINK: u32 = 6;
const TRB_ENABLE_SLOT: u32 = 9;
const TRB_DISABLE_SLOT: u32 = 10;
const TRB_ADDRESS_DEVICE: u32 = 11;
const TRB_CONFIGURE_ENDPOINT: u32 = 12;
const TRB_RESET_ENDPOINT: u32 = 14;
const TRB_SET_DEQUEUE: u32 = 16;
const TRB_EVALUATE_CONTEXT: u32 = 13;
const TRB_TRANSFER_EVENT: u32 = 32;
const TRB_COMMAND_COMPLETION: u32 = 33;
const CYCLE: u32 = 1;
const TOGGLE_CYCLE: u32 = 1 << 1;
const BLOCK_SET_ADDRESS: u32 = 1 << 9;
const INTERRUPT_ON_COMPLETION: u32 = 1 << 5;
const IMMEDIATE_DATA: u32 = 1 << 6;
const DIRECTION_IN: u32 = 1 << 16;
const INTERRUPT_ON_SHORT: u32 = 1 << 2;
const SUCCESS: u32 = 1;
const SHORT_PACKET: u32 = 13;
const STALLED: u32 = 6;
/// Pages of the buffer for the storage device: 16 KiB, which holds one command and
/// does not cross a 64 KiB line.
const BUFFER_ORDER: usize = 2;
const BUFFER_BYTES: usize = 4096 << BUFFER_ORDER;

const RING_ENTRIES: usize = 256;
/// Tries to read a device, each after a new reset of its port.
const TRIES: u32 = 3;
const MAX_SLOTS: u32 = 16;
const MAX_INPUTS: usize = 8;
const QCA9377_VENDOR: u16 = 0x057c;
const QCA9377_PRODUCT: u16 = 0x8602;
const AVM_STORAGE_PRODUCT: u16 = 0x62ff;
const QCA_BUFFER_BYTES: usize = 4096;
/// The AVM storage mode accepts one bulk CBW-like command to leave that mode.
/// It is not a SCSI command and has no data stage or required CSW response.
const AVM_MODE_SWITCH: [u8; 31] = [
    0x55, 0x53, 0x42, 0x43, 0x12, 0x34, 0x56, 0x78, 0x00, 0x00, 0x00, 0x00,
    0x00, 0x00, 0x06, 0x1b, 0x00, 0x00, 0x00, 0xff, 0x00, 0x00, 0x00, 0x00,
    0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00,
];
/// Hundredths of a second.
const TIME_LIMIT: u64 = 100;

#[repr(C)]
#[derive(Clone, Copy, Default)]
struct Trb {
    parameter: u64,
    status: u32,
    control: u32,
}

/// A ring that software fills; its last entry leads back to the start.
struct Ring {
    page: u64,
    next: usize,
    cycle: u32,
}

/// Where the entry after `next` goes, and whether the ring has wrapped there.
fn advance(next: usize) -> (usize, bool) {
    if next + 2 >= RING_ENTRIES {
        (0, true)
    } else {
        (next + 1, false)
    }
}

/// What to write to a port to set `bits` without changing anything else.
fn port_write(status: u32, bits: u32) -> u32 {
    (status & PORT_KEEP) | bits
}

/// The largest packet of the control endpoint before the device has told its own.
fn first_packet_size(speed: u32) -> u32 {
    match speed {
        // Low and full speed start with the smallest size.
        1 | 2 => 8,
        3 => 64,
        _ => 512,
    }
}

fn speed_name(speed: u32) -> &'static str {
    match speed {
        1 => "full speed",
        2 => "low speed",
        3 => "high speed",
        4 => "super speed",
        _ => "faster than super speed",
    }
}

/// The polling interval of an interrupt endpoint as a power of two of 125 µs.
fn interval(speed: u32, told: u8) -> u32 {
    match speed {
        // Full and low speed tell milliseconds.
        1 | 2 => (u32::from(told.max(1)) * 8).ilog2().clamp(3, 10),
        _ => u32::from(told.clamp(1, 16)) - 1,
    }
}

/// What a boot mouse sent. Most send the wheel as a fourth byte.
fn mouse_report(report: &[u8]) -> Option<MouseEvent> {
    let mut event = MouseEvent::from_boot_report(report).ok()?;
    event.wheel = report.get(3).map_or(0, |steps| i16::from(*steps as i8));
    Some(event)
}

fn send_keys(events: KeyEvents) {
    let saved = crate::sched::interrupt_save();
    for event in events.as_slice() {
        if event.extended {
            keyboard::take(0xe0);
        }
        keyboard::take(if event.pressed { event.scancode } else { event.scancode | 0x80 });
    }
    crate::sched::interrupt_restore(saved);
}

fn send_mouse(event: MouseEvent) {
    let saved = crate::sched::interrupt_save();
    mouse::enqueue(mouse::MouseEvent {
        dx: event.dx,
        dy: event.dy,
        left: event.left,
        right: event.right,
        middle: event.middle,
        overflow: event.overflow,
        wheel: event.wheel,
    });
    crate::sched::interrupt_restore(saved);
}

/// The storage device: its rings, and the transfer that is under way.
struct Disk {
    slot: u32,
    interface: u8,
    /// Endpoint numbers for input and output.
    numbers: [u8; 2],
    control: Ring,
    /// Input and output.
    rings: [Ring; 2],
    buffer: u64,
    /// The device context index and, once it has arrived, the completion.
    waiting: Option<(u32, Option<(u32, u32)>)>,
}

impl Disk {
    /// The device context index of an endpoint.
    fn index(&self, input: bool) -> u32 {
        2 * u32::from(self.numbers[usize::from(!input)]) + u32::from(input)
    }
}

/// One interrupt endpoint of a keyboard or mouse.
struct Input {
    slot: u32,
    endpoint: u32,
    ring: Ring,
    buffer: u64,
    length: u32,
    /// `None` for a mouse.
    keyboard: Option<BootKeyboard>,
}

impl Input {
    /// A report of `count` bytes has arrived in the buffer.
    fn report(&mut self, count: usize, now_ms: u64) {
        let mut bytes = [0u8; BOOT_KEYBOARD_REPORT_LEN];
        let count = count.min(bytes.len());
        for (index, byte) in bytes[..count].iter_mut().enumerate() {
            *byte = load(self.buffer, index);
        }
        match self.keyboard.as_mut() {
            Some(keys) => {
                if let Ok(events) = keys.decode(&bytes[..count], now_ms) {
                    send_keys(events);
                }
            }
            None => {
                if let Some(event) = mouse_report(&bytes[..count]) {
                    send_mouse(event);
                }
            }
        }
    }

    /// The device is gone or fails: nothing stays pressed.
    fn release(&mut self) {
        match self.keyboard.as_mut() {
            Some(keys) => send_keys(keys.release_all()),
            None => send_mouse(MouseEvent::EMPTY),
        }
    }
}

/// A zeroed page for the controller, as its address and as a pointer.
fn page() -> Option<u64> {
    let page = physical::allocate_page()?;
    physical::zero_page(page).then_some(page)
}

fn pointer<T>(page: u64, offset: usize) -> *mut T {
    (physical::DIRECT_MAP + page + offset as u64) as *mut T
}

fn store<T>(page: u64, offset: usize, value: T) {
    unsafe { pointer::<T>(page, offset).write_volatile(value) }
}

fn load<T>(page: u64, offset: usize) -> T {
    unsafe { pointer::<T>(page, offset).read_volatile() }
}

/// Waits until `done`, at most for the time limit.
fn wait(mut done: impl FnMut() -> bool) -> bool {
    let start = timer::ticks();
    loop {
        if done() {
            return true;
        }
        if timer::ticks().wrapping_sub(start) > TIME_LIMIT {
            return false;
        }
        core::hint::spin_loop();
    }
}

fn pause(hundredths: u64) {
    let start = timer::ticks();
    while timer::ticks().wrapping_sub(start) < hundredths {
        core::hint::spin_loop();
    }
}

impl Ring {
    fn new() -> Option<Self> {
        Some(Self { page: page()?, next: 0, cycle: CYCLE })
    }

    /// Queues an entry and returns its address.
    fn push(&mut self, parameter: u64, status: u32, control: u32) -> u64 {
        let at = self.page + (self.next * size_of::<Trb>()) as u64;
        store(at, 0, parameter);
        store(at, 8, status);
        compiler_fence(Ordering::Release);
        store(at, 12, control | self.cycle);
        let (next, wrapped) = advance(self.next);
        if wrapped {
            let link = self.page + ((RING_ENTRIES - 1) * size_of::<Trb>()) as u64;
            store(link, 0, self.page);
            store(link, 8, 0u32);
            compiler_fence(Ordering::Release);
            store(link, 12, TRB_LINK << 10 | TOGGLE_CYCLE | self.cycle);
            self.cycle ^= CYCLE;
        }
        self.next = next;
        at
    }
}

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

fn qca_context(number: u8, direction_in: bool) -> u8 {
    2 * (number & 0x0f) + u8::from(direction_in)
}

/// The AVM installation mode is a CD-ROM interface, not a SCSI disk interface.
/// Its two bulk endpoints are nevertheless the ones used by usb-modeswitch.
fn find_avm_endpoints(bytes: &[u8], speed: u32) -> Result<Option<Endpoints>, Error> {
    if bytes.len() < 9 || bytes[0] != 9 || bytes[1] != 2 {
        return Err(Error::Descriptor);
    }
    let total = usize::from(u16::from_le_bytes([bytes[2], bytes[3]]));
    if total < 9 || total > bytes.len() || total > QCA_BUFFER_BYTES {
        return Err(Error::Descriptor);
    }
    let valid = |packet: u16| match speed {
        1 => matches!(packet, 8 | 16 | 32 | 64),
        3 => packet == 512,
        4.. => packet == 1024,
        _ => false,
    };
    let mut active = false;
    let mut interface = 0;
    let mut input = None;
    let mut output = None;
    let mut input_packet = 0;
    let mut output_packet = 0;
    let mut offset = 9;
    while offset < total {
        let length = usize::from(bytes[offset]);
        if length < 2 || offset + length > total {
            return Err(Error::Descriptor);
        }
        let descriptor = &bytes[offset..offset + length];
        if descriptor[1] == 4 {
            if length != 9 {
                return Err(Error::Descriptor);
            }
            active = descriptor[5] == 8 && descriptor[6] == 2;
            if active {
                interface = descriptor[2];
                input = None;
                output = None;
            }
        } else if descriptor[1] == 5 && active {
            if length != 7 || descriptor[3] != 2 {
                return Err(Error::Descriptor);
            }
            let number = descriptor[2] & 0x0f;
            let packet = u16::from_le_bytes([descriptor[4], descriptor[5]]);
            if number == 0 || !valid(packet) {
                return Err(Error::Unsupported);
            }
            if descriptor[2] & 0x80 != 0 {
                if input.replace(number).is_some() {
                    return Err(Error::Descriptor);
                }
                input_packet = usize::from(packet);
            } else {
                if output.replace(number).is_some() {
                    return Err(Error::Descriptor);
                }
                output_packet = usize::from(packet);
            }
        }
        offset += length;
    }
    if !active {
        return Ok(None);
    }
    let (Some(input), Some(output)) = (input, output) else {
        return Ok(None);
    };
    Ok(Some(Endpoints {
        configuration: bytes[5],
        interface,
        input,
        output,
        input_packet,
        output_packet,
    }))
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

struct QcaTransfer {
    /// The data TRB and, for a packet-aligned OUT transfer, its empty successor.
    requests: [u64; 2],
    count: usize,
    length: usize,
    result: Option<(u32, u32)>,
}

impl QcaTransfer {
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

struct QcaEndpoint {
    ring: Ring,
    buffer: u64,
    direction_in: bool,
    /// A transfer in the queue, and its completion once done.
    pending: Option<QcaTransfer>,
}

/// The number of transfers which wait at the input endpoint.
const QCA_RECEIVE_BUFFERS: usize = 8;

/// The transfers waiting at the input endpoint. The stick sends whenever one
/// of them is free, so it does not stall while the kernel does something else.
/// They complete in the order in which they were queued.
struct QcaReceive {
    /// The device context of the endpoint; 0 before the first receive.
    context: u32,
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

    fn record(&mut self, event: Trb) {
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

struct QcaDevice {
    slot: u32,
    control: Ring,
    io: u64,
    endpoints: [Option<QcaEndpoint>; 32],
    receive: QcaReceive,
}

/// A temporary bulk-only connection used before the AVM stick changes mode.
/// It is deliberately separate from the mounted storage device.
struct AvmDevice {
    slot: u32,
    control: Ring,
    /// Endpoint numbers for input and output, and their rings.
    numbers: [u8; 2],
    packets: [usize; 2],
    rings: [Ring; 2],
    buffer: u64,
    waiting: Option<(u32, Option<(u32, u32)>)>,
}

impl AvmDevice {
    fn context(&self, input: bool) -> u32 {
        u32::from(qca_context(self.numbers[usize::from(!input)], input))
    }
}

struct Controller {
    operational: u64,
    doorbells: u64,
    runtime: u64,
    context_size: usize,
    ports: u32,
    contexts: u64,
    commands: Ring,
    events: u64,
    event_next: usize,
    event_cycle: u32,
    inputs: [Option<Input>; MAX_INPUTS],
    disk: Option<Disk>,
    qca9377: Option<QcaDevice>,
    avm: Option<AvmDevice>,
    /// The completion code of the last command or control transfer; 0 without one.
    code: u32,
}

impl Controller {
    fn read(&self, at: u64) -> u32 {
        unsafe { (at as *const u32).read_volatile() }
    }

    fn write(&self, at: u64, value: u32) {
        unsafe { (at as *mut u32).write_volatile(value) }
    }

    fn operational(&self, offset: usize) -> u32 {
        self.read(self.operational + offset as u64)
    }

    fn set_operational(&self, offset: usize, value: u32) {
        self.write(self.operational + offset as u64, value);
    }

    fn set_operational64(&self, offset: usize, value: u64) {
        self.set_operational(offset, value as u32);
        self.set_operational(offset + 4, (value >> 32) as u32);
    }

    fn port(&self, port: u32) -> u32 {
        self.operational(PORTS + 0x10 * (port as usize - 1))
    }

    fn set_port(&self, port: u32, bits: u32) {
        let value = port_write(self.port(port), bits);
        self.set_operational(PORTS + 0x10 * (port as usize - 1), value);
    }

    /// The next event, if the controller has written one.
    fn event(&mut self) -> Option<Trb> {
        let at = self.events + (self.event_next * size_of::<Trb>()) as u64;
        let control: u32 = load(at, 12);
        if control & CYCLE != self.event_cycle {
            return None;
        }
        compiler_fence(Ordering::Acquire);
        let event = Trb { parameter: load(at, 0), status: load(at, 8), control };
        self.event_next += 1;
        if self.event_next == RING_ENTRIES {
            self.event_next = 0;
            self.event_cycle ^= CYCLE;
        }
        // Tell how far the ring has been read, and clear "event handler busy".
        let read = self.events + (self.event_next * size_of::<Trb>()) as u64;
        self.write(self.runtime + 0x38, read as u32 | 1 << 3);
        self.write(self.runtime + 0x3c, (read >> 32) as u32);
        Some(event)
    }

    /// Waits for the event of one kind that answers the entry at `request`. Others,
    /// such as port changes, are passed over.
    fn answer(&mut self, kind: u32, request: u64) -> Option<Trb> {
        let start = timer::ticks();
        while timer::ticks().wrapping_sub(start) <= TIME_LIMIT {
            if let Some(event) = self.event() {
                if event.control >> 10 & 0x3f == kind && event.parameter == request {
                    return Some(event);
                }
                self.handle(event);
            }
        }
        None
    }

    /// Runs a command and returns the slot it concerns.
    fn command(&mut self, parameter: u64, control: u32) -> Option<u32> {
        let request = self.commands.push(parameter, 0, control);
        compiler_fence(Ordering::SeqCst);
        self.write(self.doorbells, 0);
        self.code = 0;
        let event = self.answer(TRB_COMMAND_COMPLETION, request)?;
        self.code = event.status >> 24;
        (event.status >> 24 == SUCCESS).then_some(event.control >> 24)
    }

    /// A control transfer on the default endpoint. The data direction comes from
    /// the setup packet; both data and status completions are correlated by TRB address.
    fn control_transfer(
        &mut self,
        slot: u32,
        ring: &mut Ring,
        setup: [u8; 8],
        buffer: u64,
    ) -> Result<usize, Error> {
        let length = u32::from(u16::from_le_bytes([setup[6], setup[7]]));
        if length as usize > QCA_BUFFER_BYTES {
            return Err(Error::Buffer);
        }
        let input = setup[0] & 0x80 != 0;
        let kind = if length == 0 {
            0
        } else if input {
            3 << 16
        } else {
            2 << 16
        };
        ring.push(u64::from_le_bytes(setup), 8, TRB_SETUP << 10 | IMMEDIATE_DATA | kind);
        let data_request = if length != 0 {
            let direction = if input { DIRECTION_IN | INTERRUPT_ON_SHORT } else { 0 };
            Some(ring.push(
                buffer,
                length,
                TRB_DATA << 10 | direction | INTERRUPT_ON_COMPLETION,
            ))
        } else {
            None
        };
        let back = if length != 0 && input { 0 } else { DIRECTION_IN };
        let status_request = ring.push(
            0,
            0,
            TRB_STATUS << 10 | INTERRUPT_ON_COMPLETION | back,
        );
        compiler_fence(Ordering::SeqCst);
        self.write(self.doorbells + u64::from(slot) * 4, 1);
        self.code = 0;
        let start = timer::ticks();
        let mut data_done = data_request.is_none();
        let mut status_done = false;
        let mut actual = 0usize;
        while timer::ticks().wrapping_sub(start) <= TIME_LIMIT {
            if let Some(event) = self.event() {
                let transfer = event.control >> 10 & 0x3f == TRB_TRANSFER_EVENT
                    && event.control >> 24 == slot
                    && event.control >> 16 & 0x1f == 1;
                let data_event = data_request.is_some_and(|request| event.parameter == request);
                let status_event = event.parameter == status_request;
                if transfer && (data_event || status_event) {
                    self.code = event.status >> 24;
                    if !matches!(self.code, SUCCESS | SHORT_PACKET) {
                        return Err(if self.code == STALLED { Error::Stall } else { Error::Transfer });
                    }
                    if data_event {
                        let remaining = (event.status & 0x00ff_ffff) as usize;
                        actual = if self.code == SHORT_PACKET {
                            (length as usize).saturating_sub(remaining)
                        } else {
                            length as usize
                        };
                        data_done = true;
                    } else {
                        status_done = true;
                    }
                    if data_done && status_done {
                        return Ok(actual);
                    }
                } else {
                    self.handle(event);
                }
            } else {
                core::hint::spin_loop();
            }
        }
        Err(Error::Timeout)
    }

    /// A control transfer on the default endpoint: reads up to 4096 bytes into
    /// `buffer`, or with a length of 0 only sends the request.
    fn control(&mut self, slot: u32, ring: &mut Ring, setup: [u8; 8], buffer: u64) -> bool {
        self.control_transfer(slot, ring, setup, buffer).is_ok()
    }

    /// Gives the device on a port an address and reports what it says it is. On
    /// failure, the step that did not work. After the first try, the device is asked
    /// once before it gets its address, which some need.
    /// `Ok(true)` means that the AVM stick was told to leave storage mode.
    fn describe(&mut self, port: u32, speed: u32, attempt: u32) -> Result<bool, &'static str> {
        let slot = self.command(0, TRB_ENABLE_SLOT << 10).ok_or("enable slot")?;
        let done = self.describe_slot(slot, port, speed, attempt);
        if done.is_err() || matches!(&done, Ok(true)) {
            let code = self.code;
            let _ = self.command(0, TRB_DISABLE_SLOT << 10 | slot << 24);
            self.code = code;
        }
        done
    }

    fn describe_slot(
        &mut self,
        slot: u32,
        port: u32,
        speed: u32,
        attempt: u32,
    ) -> Result<bool, &'static str> {
        const MEMORY: &str = "no memory";
        let (input, output, buffer) =
            (page().ok_or(MEMORY)?, page().ok_or(MEMORY)?, page().ok_or(MEMORY)?);
        let mut ring = Ring::new().ok_or(MEMORY)?;
        store(self.contexts, slot as usize * 8, output);
        // Add the slot context and the control endpoint.
        store(input, 4, 3u32);
        let slot_context = self.context_size;
        store(input, slot_context, speed << 20 | 1 << 27);
        store(input, slot_context + 4, port << 16);
        let endpoint = 2 * self.context_size;
        let mut packet = first_packet_size(speed);
        // Control endpoint, three tries.
        store(input, endpoint + 4, 3u32 << 1 | 4 << 3 | packet << 16);
        store(input, endpoint + 8, ring.page | u64::from(CYCLE));
        store(input, endpoint + 16, 8u32);
        // GET_DESCRIPTOR (device): the first 8 bytes hold the real packet size.
        let get = |length: u8| [0x80, 6, 0, 1, 0, 0, length, 0];
        if attempt > 1 {
            self.command(input, TRB_ADDRESS_DEVICE << 10 | BLOCK_SET_ADDRESS | slot << 24)
                .ok_or("default address")?;
            if !self.control(slot, &mut ring, get(8), buffer) {
                return Err("descriptor without address");
            }
            // The ring goes on behind what has just been used.
            let next = ring.page + (ring.next * size_of::<Trb>()) as u64;
            store(input, endpoint + 8, next | u64::from(ring.cycle));
        }
        self.command(input, TRB_ADDRESS_DEVICE << 10 | slot << 24)
            .ok_or("address device")?;
        // The device may take its time before it answers at the new address.
        pause(if attempt < TRIES { 2 } else { 20 });
        if !self.control(slot, &mut ring, get(8), buffer) {
            return Err("short descriptor");
        }
        let told = u32::from(load::<u8>(buffer, 7));
        let told = if speed >= 4 { 1 << told.min(10) } else { told };
        if told != packet && told >= 8 {
            packet = told;
            store(input, 4, 2u32);
            store(input, endpoint + 4, 3u32 << 1 | 4 << 3 | packet << 16);
            self.command(input, TRB_EVALUATE_CONTEXT << 10 | slot << 24)
                .ok_or("packet size")?;
        }
        if !self.control(slot, &mut ring, get(18), buffer) {
            return Err("device descriptor");
        }
        let vendor = u16::from_le(load::<u16>(buffer, 8));
        let product = u16::from_le(load::<u16>(buffer, 10));
        let class = load::<u8>(buffer, 4);
        let _ = write!(
            Console,
            "usb: port {port}: {vendor:04x}:{product:04x} class {class:02x}, {}",
            speed_name(speed)
        );
        if vendor == QCA9377_VENDOR && product == QCA9377_PRODUCT {
            if let Some(device) = self.set_up_qca(slot, speed, &mut ring, input, buffer) {
                self.qca9377 = Some(device);
                let _ = write!(Console, ", QCA9377 Wi-Fi");
            } else {
                let _ = write!(Console, ", cannot configure QCA9377");
            }
        } else if vendor == QCA9377_VENDOR && product == AVM_STORAGE_PRODUCT {
            let result = self.switch_avm(slot, speed, ring, input, buffer);
            match result {
                Ok(()) => {
                    let _ = writeln!(Console, ", AVM mode switch sent");
                    return Ok(true);
                }
                Err(error) => {
                    let _ = writeln!(Console, ", AVM mode switch failed: {error:?}");
                    return Err("AVM mode switch");
                }
            }
        } else {
            self.configure(slot, speed, ring, input, buffer);
        }
        let _ = writeln!(Console);
        Ok(false)
    }

    /// Resets a port and waits until the device has recovered.
    fn reset_port(&mut self, port: u32) {
        self.set_port(port, PORT_RESET);
        wait(|| self.port(port) & PORT_RESET == 0 && self.port(port) & ENABLED != 0);
        pause(5);
    }

    fn power_cycle(&mut self, port: u32) {
        let off = port_write(self.port(port), 0) & !PORT_POWER;
        self.set_operational(PORTS + 0x10 * (port as usize - 1), off);
        pause(50);
        self.set_port(port, PORT_POWER);
        wait(|| self.port(port) & CONNECTED != 0);
        pause(50);
    }

    /// Configures a device that is a storage device, a keyboard or a mouse.
    fn configure(&mut self, slot: u32, speed: u32, mut ring: Ring, input: u64, buffer: u64) {
        let get = |length: u16| {
            let [low, high] = length.to_le_bytes();
            [0x80, 6, 0, 2, 0, 0, low, high]
        };
        if !self.control(slot, &mut ring, get(9), buffer) {
            return;
        }
        let total = u16::from_le(load::<u16>(buffer, 2)).clamp(9, 4096);
        if !self.control(slot, &mut ring, get(total), buffer) {
            return;
        }
        let descriptor =
            unsafe { core::slice::from_raw_parts(pointer::<u8>(buffer, 0), usize::from(total)) };
        let valid = |packet: u16| match speed {
            1 => matches!(packet, 8 | 16 | 32 | 64),
            3 => packet == 512,
            4.. => packet == 1024,
            _ => false,
        };
        if self.disk.is_none() {
            if let Ok(Some(found)) = find_storage(descriptor, valid) {
                let done = self.set_up_disk(slot, speed, ring, input, found);
                let text = if done { ", storage" } else { ", cannot configure" };
                let _ = write!(Console, "{text}");
                return;
            }
        }
        let Ok(found) = find_boot_hids(descriptor) else {
            return;
        };
        let mut new: [Option<(Input, Endpoint)>; MAX_INPUTS] = [const { None }; MAX_INPUTS];
        let free = self.inputs.iter().filter(|input| input.is_none()).count();
        let (mut add, mut last, mut configuration) = (1u32, 1u32, 0);
        for index in 0..found.len().min(free) {
            let Some(hid) = found.get(index) else {
                continue;
            };
            let endpoint = 2 * u32::from(hid.input.number) + 1;
            let (Some(ring), Some(buffer)) = (Ring::new(), page()) else {
                return;
            };
            let packet = u32::from(hid.input.max_packet_size);
            let at = (endpoint as usize + 1) * self.context_size;
            store(input, at, interval(speed, hid.input.interval) << 16);
            // Interrupt IN, three tries.
            store(input, at + 4, 3u32 << 1 | 7 << 3 | packet << 16);
            store(input, at + 8, ring.page | u64::from(CYCLE));
            store(input, at + 16, packet << 16 | packet);
            add |= 1 << endpoint;
            last = last.max(endpoint);
            configuration = hid.configuration;
            let keyboard = (hid.hid == HidInterface::Keyboard).then(BootKeyboard::new);
            let length = packet;
            new[index] = Some((
                Input { slot, endpoint, ring, buffer, length, keyboard },
                hid.input,
            ));
        }
        if add == 1 {
            return;
        }
        store(input, 4, add);
        let slot_context = self.context_size;
        store(input, slot_context, speed << 20 | last << 27);
        if self.command(input, TRB_CONFIGURE_ENDPOINT << 10 | slot << 24).is_none()
            || !self.control(slot, &mut ring, [0, 9, configuration, 0, 0, 0, 0, 0], buffer)
        {
            let _ = write!(Console, ", cannot configure");
            return;
        }
        for index in 0..found.len().min(free) {
            let Some(hid) = found.get(index) else {
                continue;
            };
            // SET_PROTOCOL: the fixed boot reports.
            let boot = [0x21, 0x0b, 0, 0, hid.interface, 0, 0, 0];
            if !self.control(slot, &mut ring, boot, buffer) {
                let _ = write!(Console, ", cannot select the boot protocol");
                return;
            }
        }
        for (input, _) in new.into_iter().flatten() {
            let _ = write!(
                Console,
                ", {}",
                if input.keyboard.is_some() { "keyboard" } else { "mouse" }
            );
            if let Some(place) = self.inputs.iter_mut().find(|place| place.is_none()) {
                *place = Some(input);
            }
        }
    }

    /// Asks for the next report of one input.
    fn arm(&mut self, index: usize) {
        let Some(input) = self.inputs[index].as_mut() else {
            return;
        };
        input.ring.push(
            input.buffer,
            input.length,
            TRB_NORMAL << 10 | INTERRUPT_ON_COMPLETION | INTERRUPT_ON_SHORT,
        );
        let (slot, endpoint) = (input.slot, input.endpoint);
        compiler_fence(Ordering::SeqCst);
        self.write(self.doorbells + u64::from(slot) * 4, endpoint);
    }

    /// Deals with a completed transfer of an input or of the storage device. True
    /// if it was input.
    fn handle(&mut self, event: Trb) -> bool {
        if event.control >> 10 & 0x3f != TRB_TRANSFER_EVENT {
            return false;
        }
        let (slot, endpoint) = (event.control >> 24, event.control >> 16 & 0x1f);
        let (code, left) = (event.status >> 24, event.status & 0x00ff_ffff);
        if let Some(disk) = self.disk.as_mut() {
            if let Some((waiting, result)) = disk.waiting.as_mut() {
                if disk.slot == slot && *waiting == endpoint {
                    *result = Some((code, left));
                    return false;
                }
            }
        }
        if let Some(device) = self.qca9377.as_mut() {
            if device.slot == slot {
                if device.receive.context == endpoint {
                    device.receive.record(event);
                    return false;
                }
                if let Some(Some(found)) = device.endpoints.get_mut(endpoint as usize) {
                    if let Some(pending) = found.pending.as_mut() {
                        pending.record(event);
                    }
                }
                return false;
            }
        }
        if let Some(device) = self.avm.as_mut() {
            if device.slot == slot {
                if let Some((waiting, result)) = device.waiting.as_mut() {
                    if *waiting == endpoint {
                        *result = Some((code, left));
                    }
                }
                return false;
            }
        }
        let Some(index) = self.inputs.iter().position(|input| {
            input
                .as_ref()
                .is_some_and(|input| input.slot == slot && input.endpoint == endpoint)
        }) else {
            return false;
        };
        let Some(input) = self.inputs[index].as_mut() else {
            return false;
        };
        if matches!(code, SUCCESS | SHORT_PACKET) {
            let count = input.length.saturating_sub(left);
            input.report(count as usize, timer::ticks().wrapping_mul(10));
            self.arm(index);
        } else {
            input.release();
            self.inputs[index] = None;
        }
        true
    }

    /// Takes what has arrived. True if there was input.
    fn poll_inner(&mut self) -> bool {
        let mut any = false;
        for _ in 0..32 {
            let Some(event) = self.event() else {
                break;
            };
            any |= self.handle(event);
        }
        let now_ms = timer::ticks().wrapping_mul(10);
        for input in self.inputs.iter_mut().flatten() {
            if let Some(keys) = input.keyboard.as_mut() {
                let events = keys.repeat(now_ms);
                any |= !events.is_empty();
                send_keys(events);
            }
        }
        any
    }

    /// Configures the two bulk endpoints of a storage device.
    fn set_up_disk(
        &mut self,
        slot: u32,
        speed: u32,
        control: Ring,
        input: u64,
        found: Endpoints,
    ) -> bool {
        let buffer = physical::allocate_block(BUFFER_ORDER)
            .map(|pointer| pointer as u64 - physical::DIRECT_MAP);
        let (Some(into), Some(out), Some(buffer)) = (Ring::new(), Ring::new(), buffer) else {
            return false;
        };
        let disk = Disk {
            slot,
            interface: found.interface,
            numbers: [found.input, found.output],
            control,
            rings: [into, out],
            buffer,
            waiting: None,
        };
        let mut add = 1u32;
        let mut last = 1;
        for (from, packet) in [(true, found.input_packet), (false, found.output_packet)] {
            let index = disk.index(from);
            let ring = &disk.rings[usize::from(!from)];
            let at = (index as usize + 1) * self.context_size;
            // Bulk OUT is type 2, bulk IN type 6; three tries.
            let kind = if from { 6 } else { 2 };
            store(input, at, 0u32);
            store(input, at + 4, 3u32 << 1 | kind << 3 | (packet as u32) << 16);
            store(input, at + 8, ring.page | u64::from(CYCLE));
            store(input, at + 16, 3072u32);
            add |= 1 << index;
            last = last.max(index);
        }
        store(input, 4, add);
        store(input, self.context_size, speed << 20 | last << 27);
        self.disk = Some(disk);
        let configured = self
            .command(input, TRB_CONFIGURE_ENDPOINT << 10 | slot << 24)
            .is_some();
        let setup = [0, 9, found.configuration, 0, 0, 0, 0, 0];
        if configured && self.disk_control(setup) {
            return true;
        }
        self.disk = None;
        false
    }

    /// A control request without data to the storage device.
    fn disk_control(&mut self, setup: [u8; 8]) -> bool {
        let Some(mut disk) = self.disk.take() else {
            return false;
        };
        let done = self.control(disk.slot, &mut disk.control, setup, 0);
        self.disk = Some(disk);
        done
    }

    /// Sends the AVM storage-mode command without taking over the mounted disk.
    fn switch_avm(
        &mut self,
        slot: u32,
        speed: u32,
        mut control: Ring,
        input: u64,
        buffer: u64,
    ) -> Result<(), Error> {
        if self.avm.is_some() {
            return Err(Error::Transfer);
        }
        let get = |length: u16| {
            let [low, high] = length.to_le_bytes();
            [0x80, 6, 0, 2, 0, 0, low, high]
        };
        if self.control_transfer(slot, &mut control, get(9), buffer)? != 9 {
            return Err(Error::Descriptor);
        }
        let total = usize::from(u16::from_le_bytes([
            load::<u8>(buffer, 2),
            load::<u8>(buffer, 3),
        ]));
        if total < 9 || total > QCA_BUFFER_BYTES
            || self.control_transfer(slot, &mut control, get(total as u16), buffer)? != total
        {
            return Err(Error::Descriptor);
        }
        // Read where the controller put it: a copy of a page would not fit the stack well.
        // SAFETY: `total` fits the page, and the transfer into it is done.
        let descriptor =
            unsafe { core::slice::from_raw_parts(pointer::<u8>(buffer, 0), total) };
        let found = find_avm_endpoints(descriptor, speed)?.ok_or(Error::Unsupported)?;
        let block = physical::allocate_block(BUFFER_ORDER)
            .map(|pointer| pointer as u64 - physical::DIRECT_MAP)
            .ok_or(Error::Buffer)?;
        let (Some(into), Some(out)) = (Ring::new(), Ring::new()) else {
            return Err(Error::Buffer);
        };
        let device = AvmDevice {
            slot,
            control,
            numbers: [found.input, found.output],
            packets: [found.input_packet, found.output_packet],
            rings: [into, out],
            buffer: block,
            waiting: None,
        };
        let mut add = 1u32;
        let mut last = 1u32;
        for from in [true, false] {
            let context = device.context(from);
            let ring = &device.rings[usize::from(!from)];
            let at = (context as usize + 1) * self.context_size;
            let packet = device.packets[usize::from(from)];
            let kind = if from { 6 } else { 2 };
            store(input, at, 0u32);
            store(input, at + 4, 3u32 << 1 | kind << 3 | (packet as u32) << 16);
            store(input, at + 8, ring.page | u64::from(CYCLE));
            store(input, at + 16, 3072u32);
            add |= 1 << context;
            last = last.max(context);
        }
        store(input, 4, add);
        store(input, self.context_size, speed << 20 | last << 27);
        self.avm = Some(device);
        let configured = self
            .command(input, TRB_CONFIGURE_ENDPOINT << 10 | slot << 24)
            .is_some();
        let setup = [0, 9, found.configuration, 0, 0, 0, 0, 0];
        let selected = configured && self.avm_control(setup);
        if !selected {
            self.avm = None;
            return Err(Error::Transfer);
        }
        let result = self.avm_send(&AVM_MODE_SWITCH);
        self.avm = None;
        result
    }

    fn avm_control(&mut self, setup: [u8; 8]) -> bool {
        let Some(mut device) = self.avm.take() else {
            return false;
        };
        let done = self.control(device.slot, &mut device.control, setup, 0);
        self.avm = Some(device);
        done
    }

    fn avm_send(&mut self, data: &[u8]) -> Result<(), Error> {
        if data.len() > BUFFER_BYTES {
            return Err(Error::Buffer);
        }
        let (buffer, context, slot) = {
            let device = self.avm.as_mut().ok_or(Error::Disconnected)?;
            for (index, byte) in data.iter().enumerate() {
                store(device.buffer, index, *byte);
            }
            (device.buffer, device.context(false), device.slot)
        };
        let ring = &mut self.avm.as_mut().ok_or(Error::Disconnected)?.rings[1];
        ring.push(
            buffer,
            data.len() as u32,
            TRB_NORMAL << 10 | INTERRUPT_ON_COMPLETION | INTERRUPT_ON_SHORT,
        );
        self.avm.as_mut().ok_or(Error::Disconnected)?.waiting = Some((context, None));
        compiler_fence(Ordering::SeqCst);
        self.write(self.doorbells + u64::from(slot) * 4, context);
        let start = timer::ticks();
        loop {
            self.poll_inner();
            let device = self.avm.as_mut().ok_or(Error::Disconnected)?;
            let Some((_, result)) = device.waiting else {
                return Err(Error::Timeout);
            };
            let Some((code, left)) = result else {
                if timer::ticks().wrapping_sub(start) > TIME_LIMIT {
                    return Err(Error::Timeout);
                }
                core::hint::spin_loop();
                continue;
            };
            device.waiting = None;
            if code == SUCCESS || code == SHORT_PACKET {
                let moved = data.len().saturating_sub(left as usize);
                return (moved == data.len()).then_some(()).ok_or(Error::Transfer);
            }
            return Err(if code == STALLED { Error::Stall } else { Error::Transfer });
        }
    }

    /// Configures the QCA9377's bulk endpoints and keeps its control ring alive.
    fn set_up_qca(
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

    fn start(&mut self) -> bool {
        self.set_operational(USB_COMMAND, self.operational(USB_COMMAND) & !RUN);
        if !wait(|| self.operational(USB_STATUS) & HALTED != 0) {
            return false;
        }
        self.set_operational(USB_COMMAND, RESET);
        wait(|| {
            self.operational(USB_COMMAND) & RESET == 0
                && self.operational(USB_STATUS) & NOT_READY == 0
        })
    }

    fn scan(&mut self) {
        for port in 1..=self.ports {
            self.set_port(port, PORT_POWER);
        }
        pause(20);
        let mut found = 0;
        for port in 1..=self.ports {
            if self.port(port) & CONNECTED == 0 {
                continue;
            }
            found += 1;
            // USB 3 ports enable themselves; older ones need a reset.
            if self.port(port) & ENABLED == 0 {
                self.reset_port(port);
            }
            for attempt in 1..=TRIES {
                self.set_port(port, PORT_CHANGES);
                let status = self.port(port);
                let result = if status & ENABLED == 0 {
                    self.code = 0;
                    Err("port reset")
                } else {
                    self.describe(port, status >> 10 & 0xf, attempt)
                };
                match result {
                    Ok(true) => {
                        // The stick changes its product ID and enumerates again.
                        pause(100);
                        if self.port(port) & CONNECTED == 0 {
                            self.power_cycle(port);
                        } else if self.port(port) & ENABLED == 0 {
                            self.reset_port(port);
                        }
                        continue;
                    }
                    Ok(false) => break,
                    Err(step) => {
                        let _ = writeln!(
                            Console,
                            "usb: port {port}: cannot read the device ({step}, code {}), try {attempt}",
                            self.code
                        );
                    }
                }
                if attempt < TRIES {
                    // A device whose firmware still runs from before a new
                    // kernel may only answer after it has been without power.
                    self.power_cycle(port);
                    pause(20);
                    self.reset_port(port);
                }
            }
        }
        let _ = writeln!(Console, "usb: {found} of {} ports in use", self.ports);
    }
}

/// Asks the BIOS to leave the controller alone, and stops its interrupts to the BIOS.
fn take_from_bios(registers: u64, mut capability: u64) {
    let read = |at: u64| unsafe { (at as *const u32).read_volatile() };
    let write = |at: u64, value: u32| unsafe { (at as *mut u32).write_volatile(value) };
    for _ in 0..64 {
        if capability == 0 || capability >= REGISTER_BYTES - 8 {
            return;
        }
        let at = registers + capability;
        let value = read(at);
        if value & 0xff == 1 {
            write(at, value | 1 << 24);
            if !wait(|| read(at) & 1 << 16 == 0) {
                let _ = writeln!(Console, "usb: the BIOS does not let go; taking over anyway");
                write(at, (read(at) & !(1 << 16)) | 1 << 24);
            }
            // Disable the SMI sources and clear the pending ones.
            let control = read(at + 4);
            write(at + 4, (control & !0xe011) | 0xe000_0000);
            return;
        }
        let next = u64::from(value >> 8 & 0xff) * 4;
        capability = if next == 0 { 0 } else { capability + next };
    }
}

/// On Intel 7 and 8 series boards the ports start at the EHCI controllers.
fn route_intel_ports(device: &pci::PciDevice) {
    let (bus, slot, function) = (device.bus, device.slot, device.function);
    // USB 3 first, then USB 2: the masks tell which ports may move.
    let fast = pci::read32(bus, slot, function, 0xdc);
    pci::write32(bus, slot, function, 0xd8, fast);
    let others = pci::read32(bus, slot, function, 0xd4);
    pci::write32(bus, slot, function, 0xd0, others);
}

fn open() -> Result<Controller, &'static str> {
    let device = pci::find_class(XHCI_CLASS).ok_or("no xHCI controller")?;
    let (bus, slot, function) = (device.bus, device.slot, device.function);
    let low = device.bar0;
    if low & 1 != 0 {
        return Err("the registers are not in memory");
    }
    let high = if low & 0x6 == 0x4 { pci::read32(bus, slot, function, 0x14) } else { 0 };
    let address = u64::from(high) << 32 | u64::from(low & !0xf);
    let registers = physical::map_device(address, REGISTER_BYTES)
        .ok_or("cannot map the registers")?;
    // Memory space and bus master.
    pci::write16(bus, slot, function, 0x04, device.command | 0x6);
    let read = |offset: u64| unsafe { ((registers + offset) as *const u32).read_volatile() };
    let length = u64::from(read(0) & 0xff);
    let structure = read(0x04);
    let scratch = read(0x08);
    let capabilities = read(0x10);
    if capabilities & 1 == 0 {
        return Err("the controller cannot address all memory");
    }
    take_from_bios(registers, u64::from(capabilities >> 16) * 4);
    if device.vendor == VENDOR_INTEL {
        route_intel_ports(&device);
    }
    let no_memory = "no memory";
    let mut controller = Controller {
        operational: registers + length,
        doorbells: registers + u64::from(read(0x14) & !0x3),
        runtime: registers + u64::from(read(0x18) & !0x1f),
        context_size: if capabilities & 1 << 2 != 0 { 64 } else { 32 },
        ports: (structure >> 24).min((0x1000 - PORTS as u32) / 0x10),
        contexts: page().ok_or(no_memory)?,
        commands: Ring::new().ok_or(no_memory)?,
        events: page().ok_or(no_memory)?,
        event_next: 0,
        event_cycle: CYCLE,
        inputs: [const { None }; MAX_INPUTS],
        disk: None,
        qca9377: None,
        avm: None,
        code: 0,
    };
    if !controller.start() {
        return Err("the controller does not reset");
    }
    controller.set_operational(CONFIGURE, (structure & 0xff).min(MAX_SLOTS));
    // Pages the controller keeps for itself.
    let scratch_pages = (scratch >> 21 & 0x1f) << 5 | scratch >> 27;
    if scratch_pages > 512 {
        return Err("the controller wants too much memory");
    }
    if scratch_pages != 0 {
        let list = page().ok_or(no_memory)?;
        for index in 0..scratch_pages as usize {
            store(list, index * 8, page().ok_or(no_memory)?);
        }
        store(controller.contexts, 0, list);
    }
    controller.set_operational64(DEVICE_CONTEXTS, controller.contexts);
    controller.set_operational64(COMMAND_RING, controller.commands.page | u64::from(CYCLE));
    // One segment of events for interrupter 0; it is polled.
    let segments = page().ok_or(no_memory)?;
    store(segments, 0, controller.events);
    store(segments, 8, RING_ENTRIES as u64);
    let runtime = controller.runtime;
    controller.write(runtime + 0x28, 1);
    controller.write(runtime + 0x38, controller.events as u32);
    controller.write(runtime + 0x3c, (controller.events >> 32) as u32);
    controller.write(runtime + 0x30, segments as u32);
    controller.write(runtime + 0x34, (segments >> 32) as u32);
    controller.set_operational(USB_COMMAND, RUN);
    if !wait(|| controller.operational(USB_STATUS) & HALTED == 0) {
        return Err("the controller does not start");
    }
    Ok(controller)
}

/// Set once the inputs are armed; from then on only the timer touches the controller.
static mut CONTROLLER: Option<Controller> = None;
static READY: AtomicBool = AtomicBool::new(false);

/// Halts the controller, if it was started. It would go on using memory.
pub fn stop() {
    if !READY.swap(false, Ordering::AcqRel) {
        return;
    }
    // SAFETY: With interrupts off and `READY` cleared, nothing else uses it.
    if let Some(controller) = unsafe { (*core::ptr::addr_of_mut!(CONTROLLER)).as_mut() } {
        controller.set_operational(USB_COMMAND, 0);
        // The clock stands still with interrupts off, so this counts.
        for _ in 0..1_000_000 {
            if controller.operational(USB_STATUS) & HALTED != 0 {
                break;
            }
            core::hint::spin_loop();
        }
    }
}

/// Set while a thread uses the controller; the timer then leaves it alone.
static BUSY: AtomicBool = AtomicBool::new(false);

/// Called at every timer tick. True if a keyboard or mouse sent something.
pub fn poll() -> bool {
    if !READY.load(Ordering::Acquire) {
        return false;
    }
    let _busy = match BusyGuard::new() {
        Ok(guard) => guard,
        Err(_) => return false,
    };
    let controller = unsafe { &mut *core::ptr::addr_of_mut!(CONTROLLER) };
    controller.as_mut().is_some_and(Controller::poll_inner)
}

/// Lets the storage protocol use the controller, from a thread.
pub fn with_disk<R>(operation: impl FnOnce(&mut Host) -> R) -> Option<R> {
    if !READY.load(Ordering::Acquire) {
        return None;
    }
    let _busy = BusyGuard::new().ok()?;
    let controller = unsafe { &mut *core::ptr::addr_of_mut!(CONTROLLER) };
    controller.as_mut().map(|controller| operation(&mut Host(controller)))
}

pub struct Host<'a>(&'a mut Controller);

impl StorageHost<Pipe> for Host<'_> {
    fn bulk_step(
        &mut self,
        _: &Pipe,
        transfer: &mut Transfer,
        data: &mut [u8],
    ) -> Result<Option<usize>, Error> {
        if data.len() > BUFFER_BYTES {
            return Err(Error::Buffer);
        }
        let controller = &mut *self.0;
        if !transfer.queued {
            let disk = controller.disk.as_mut().ok_or(Error::Disconnected)?;
            if !transfer.input {
                for (index, byte) in data.iter().enumerate() {
                    store(disk.buffer, index, *byte);
                }
            }
            let (index, slot) = (disk.index(transfer.input), disk.slot);
            disk.waiting = Some((index, None));
            let ring = &mut disk.rings[usize::from(!transfer.input)];
            ring.push(
                disk.buffer,
                data.len() as u32,
                TRB_NORMAL << 10 | INTERRUPT_ON_COMPLETION | INTERRUPT_ON_SHORT,
            );
            compiler_fence(Ordering::SeqCst);
            controller.write(controller.doorbells + u64::from(slot) * 4, index);
            transfer.queued = true;
            return Ok(None);
        }
        controller.poll_inner();
        let disk = controller.disk.as_mut().ok_or(Error::Disconnected)?;
        let Some((_, Some((code, left)))) = disk.waiting else {
            return Ok(None);
        };
        disk.waiting = None;
        transfer.queued = false;
        transfer.moved = data.len().saturating_sub(left as usize);
        match code {
            SUCCESS | SHORT_PACKET => {
                if transfer.input {
                    for (index, byte) in data[..transfer.moved].iter_mut().enumerate() {
                        *byte = load(disk.buffer, index);
                    }
                }
                Ok(Some(transfer.moved))
            }
            STALLED => Err(Error::Stall),
            _ => Err(Error::Transfer),
        }
    }

    fn request(&mut self, _: &Pipe, setup: Setup) -> Result<(), Error> {
        if self.0.disk_control(setup.bytes(0)) {
            Ok(())
        } else {
            Err(Error::Transfer)
        }
    }

    fn clear_halt(&mut self, pipe: &Pipe, input: bool) -> Result<(), Error> {
        let disk = self.0.disk.as_ref().ok_or(Error::Disconnected)?;
        let (slot, index) = (disk.slot, disk.index(input));
        let number = disk.numbers[usize::from(!input)];
        let ring = &disk.rings[usize::from(!input)];
        let next = ring.page + (ring.next * size_of::<Trb>()) as u64 | u64::from(ring.cycle);
        // Both commands fail on an endpoint that is not halted, which does no harm.
        let _ = self.0.command(0, TRB_RESET_ENDPOINT << 10 | slot << 24 | index << 16);
        self.request(
            pipe,
            Setup {
                request_type: 0x02,
                request: 1,
                value: 0,
                index: u16::from(number | if input { 0x80 } else { 0 }),
            },
        )?;
        let _ = self.0.command(next, TRB_SET_DEQUEUE << 10 | slot << 24 | index << 16);
        Ok(())
    }

    fn log(&mut self, message: core::fmt::Arguments) {
        let _ = writeln!(Console, "usb: {message}");
    }
}

struct BusyGuard;

impl BusyGuard {
    fn new() -> Result<Self, Error> {
        if BUSY.swap(true, Ordering::AcqRel) {
            Err(Error::Transfer)
        } else {
            Ok(Self)
        }
    }
}

impl Drop for BusyGuard {
    fn drop(&mut self) {
        BUSY.store(false, Ordering::Release);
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

impl crate::drivers::qca9377::Transport for QcaTransport {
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

/// Uploads the firmware to the Wi-Fi stick, if the kernel was built with it.
pub fn qca9377_probe() {
    #[cfg(qca_firmware)]
    {
        use crate::drivers::qca9377::boot::{self, Firmware};
        // Firmware which already runs only looks around again.
        if crate::wifi::rescan() {
            return;
        }
        let file: &[u8] = include_bytes!(concat!(env!("OUT_DIR"), "/firmware.bin"));
        let board: &[u8] = include_bytes!(concat!(env!("OUT_DIR"), "/board.bin"));
        let Some(firmware) = Firmware::parse(file) else {
            let _ = writeln!(Console, "wifi: the firmware file is damaged");
            return;
        };
        match boot::start(&mut QcaTransport, &firmware, board) {
            Ok(()) => {
                let _ = writeln!(Console, "wifi: firmware started");
                crate::wifi::start_station();
            }
            Err(error) => {
                let _ = writeln!(Console, "wifi: firmware not started: {error:?}");
            }
        }
    }
    #[cfg(not(qca_firmware))]
    let _ = writeln!(Console, "wifi: built without firmware for the QCA9377");
}

/// Does what [`report`] does while the system starts, if there is a controller and
/// `/MantOS/conf/usb.yml` does not say `driver: off`.
pub fn start() {
    if pci::find_class(XHCI_CLASS).is_none() {
        return;
    }
    // SAFETY: Only the shell thread reads settings once the system runs.
    let on = unsafe {
        settings::load::<Pc, _>(settings::USB, &mut Console, |text| {
            settings::usb_driver(text).ok_or(settings::INCOMPLETE)
        })
    };
    if on.unwrap_or(true) {
        report();
    } else {
        let _ = writeln!(Console, "usb: switched off; the command usb starts it");
    }
}

/// Sets up the controller and the devices at its ports; returns the interface
/// of a storage device. Never inlined: listing the devices takes much stack,
/// which has to be free again before the Wi-Fi stick is started.
#[inline(never)]
fn take_over() -> Result<Option<u8>, &'static str> {
    let opened = open()?;
    // SAFETY: Only `report` calls this, once, and nothing else reads the
    // controller before `READY` is set.
    let controller = unsafe { (*core::ptr::addr_of_mut!(CONTROLLER)).insert(opened) };
    controller.scan();
    for index in 0..MAX_INPUTS {
        controller.arm(index);
    }
    let interface = controller.disk.as_ref().map(|disk| disk.interface);
    READY.store(true, Ordering::Release);
    Ok(interface)
}

/// Takes the controller over and prints the devices at its ports. Once only.
pub fn report() {
    static DONE: AtomicBool = AtomicBool::new(false);
    if DONE.swap(true, Ordering::Relaxed) {
        let _ = writeln!(Console, "usb: already running; the log shows the devices");
        return;
    }
    let _ = writeln!(Console, "usb: taking over the controller");
    match take_over() {
        Ok(interface) => {
            if let Some(interface) = interface {
                usb_disk::mount(interface);
            }
            // SAFETY: As for `poll`; only the presence of the stick is read.
            if unsafe { (*core::ptr::addr_of!(CONTROLLER)).as_ref() }
                .is_some_and(|controller| controller.qca9377.is_some())
            {
                qca9377_probe();
                // The deepest use of this thread's stack, which the driver must keep low.
                let _ = writeln!(
                    Console,
                    "wifi: kernel stack used {} of {} bytes",
                    crate::sched::stack_used(),
                    crate::sched::STACK_SIZE
                );
            }
        }
        Err(reason) => {
            let _ = writeln!(Console, "usb: {reason}");
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_ring_wraps_before_its_link_entry() {
        assert_eq!(advance(0), (1, false));
        assert_eq!(advance(RING_ENTRIES - 3), (RING_ENTRIES - 2, false));
        assert_eq!(advance(RING_ENTRIES - 2), (0, true));
    }

    #[test]
    fn writing_a_port_neither_disables_it_nor_clears_changes() {
        let status = CONNECTED | ENABLED | PORT_POWER | PORT_CHANGES;
        assert_eq!(port_write(status, PORT_RESET), PORT_POWER | PORT_RESET);
        assert_eq!(port_write(status, PORT_CHANGES), PORT_POWER | PORT_CHANGES);
    }

    #[test]
    fn intervals_are_powers_of_two_of_125_microseconds() {
        assert_eq!(interval(2, 10), 6);
        assert_eq!(interval(1, 1), 3);
        assert_eq!(interval(1, 255), 10);
        assert_eq!(interval(3, 4), 3);
        assert_eq!(interval(3, 0), 0);
    }

    #[test]
    fn a_fourth_mouse_byte_is_the_wheel() {
        assert_eq!(mouse_report(&[1, 2, 3, 0xff]).map(|event| event.wheel), Some(-1));
        assert_eq!(mouse_report(&[0, 0, 0]).map(|event| event.wheel), Some(0));
        assert_eq!(mouse_report(&[0, 0]), None);
    }

    #[test]
    fn the_first_packet_fits_every_device() {
        assert_eq!(first_packet_size(1), 8);
        assert_eq!(first_packet_size(2), 8);
        assert_eq!(first_packet_size(3), 64);
        assert_eq!(first_packet_size(4), 512);
    }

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
    fn avm_cdrom_descriptor_selects_its_bulk_endpoints() {
        let bytes = [
            9, 2, 32, 0, 1, 1, 0, 0xc0, 50, 9, 4, 0, 0, 2, 8, 2, 0x50, 0,
            7, 5, 0x83, 2, 0, 2, 0, 7, 5, 0x04, 2, 0, 2, 1,
        ];
        let found = find_avm_endpoints(&bytes, 3).unwrap().unwrap();
        assert_eq!(found.interface, 0);
        assert_eq!(found.input, 3);
        assert_eq!(found.output, 4);
        assert_eq!(found.input_packet, 512);
        assert_eq!(found.output_packet, 512);
        assert_eq!(qca_context(found.input, true), 7);
        assert_eq!(qca_context(found.output, false), 8);
    }

    #[test]
    fn avm_parser_rejects_other_interfaces_and_bad_descriptors() {
        let other = [
            9, 2, 18, 0, 1, 1, 0, 0x80, 50, 9, 4, 0, 0, 0, 8, 6, 0x50, 0,
        ];
        assert_eq!(find_avm_endpoints(&other, 3), Ok(None));
        assert_eq!(find_avm_endpoints(&[9, 2, 9], 3), Err(Error::Descriptor));
        let mut bad = [
            9, 2, 32, 0, 1, 1, 0, 0xc0, 50, 9, 4, 0, 0, 2, 8, 2, 0x50, 0,
            7, 5, 0x83, 2, 0, 2, 0, 7, 5, 0x04, 2, 0, 2, 1,
        ];
        bad[23] = 0;
        bad[24] = 0;
        assert_eq!(find_avm_endpoints(&bad, 3), Err(Error::Unsupported));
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
