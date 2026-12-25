//! USB host controller (xHCI) of the PC, polled.
//!
//! Takes the controller over, reports what is plugged into its root ports, and reads
//! boot keyboards and mice at every timer tick. It runs only on request (`usb` in the
//! kernel shell), because taking the controller over ends the BIOS emulation of USB
//! keyboards and mice.

use core::fmt::Write;
use core::sync::atomic::{compiler_fence, AtomicBool, Ordering};

use mantos_core::hid::{
    find_boot_hids, BootKeyboard, Endpoint, HidInterface, KeyEvents, MouseEvent,
    BOOT_KEYBOARD_REPORT_LEN,
};

use crate::drivers::{keyboard, mouse, pci, timer};
use crate::fault::Console;
use crate::process::physical;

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
const TRB_ADDRESS_DEVICE: u32 = 11;
const TRB_CONFIGURE_ENDPOINT: u32 = 12;
const TRB_EVALUATE_CONTEXT: u32 = 13;
const TRB_TRANSFER_EVENT: u32 = 32;
const TRB_COMMAND_COMPLETION: u32 = 33;
const CYCLE: u32 = 1;
const TOGGLE_CYCLE: u32 = 1 << 1;
const INTERRUPT_ON_COMPLETION: u32 = 1 << 5;
const IMMEDIATE_DATA: u32 = 1 << 6;
const DIRECTION_IN: u32 = 1 << 16;
const INTERRUPT_ON_SHORT: u32 = 1 << 2;
const SUCCESS: u32 = 1;
const SHORT_PACKET: u32 = 13;

const RING_ENTRIES: usize = 256;
const MAX_SLOTS: u32 = 16;
const MAX_INPUTS: usize = 8;
const MAX_DEVICES: usize = 4;
const MAX_CONFIG_DESCRIPTOR: usize = 4096;
/// Hundredths of a second.
const TIME_LIMIT: u64 = 100;
const TIME_LIMIT_US: u64 = 1_000_000;

const QCA9377_VENDOR: u16 = 0x057c;
const QCA9377_PRODUCT: u16 = 0x8602;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum TransferError {
    Busy,
    Timeout,
    Stalled,
    ShortTransfer,
    InvalidEndpoint,
    NoDevice,
    InvalidLength,
}

struct UsbEndpoint {
    ring: Ring,
    buffer: u64,
    number: u8,
    direction_in: bool,
    bulk: bool,
    packet_size: u16,
    max_burst: u8,
}

/// A configured USB device. Endpoint numbers in this table are xHCI context
/// numbers: `2 * endpoint_number + direction`.
pub struct UsbDevice {
    slot: u32,
    speed: u32,
    configuration: u8,
    control_ring: Ring,
    input: u64,
    output: u64,
    io: u64,
    endpoints: [Option<UsbEndpoint>; 32],
    descriptor: [u8; MAX_CONFIG_DESCRIPTOR],
    descriptor_len: usize,
}

impl UsbDevice {
    pub fn slot(&self) -> u32 { self.slot }
    pub fn configuration(&self) -> u8 { self.configuration }
    pub fn descriptor(&self) -> &[u8] { &self.descriptor[..self.descriptor_len] }

    fn endpoint(&self, context: u8) -> Option<&UsbEndpoint> {
        self.endpoints.get(usize::from(context)).and_then(Option::as_ref)
    }
}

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

#[derive(Clone, Copy)]
struct EndpointDescription {
    number: u8,
    direction_in: bool,
    bulk: bool,
    packet_size: u16,
    interval: u8,
    max_burst: u8,
}

struct QcaLayout {
    configuration: u8,
    endpoints: [Option<EndpointDescription>; 32],
    len: usize,
}

fn qca_context(number: u8, direction_in: bool) -> u8 {
    2 * (number & 0x0f) + u8::from(direction_in)
}

fn round_down_power_of_two(value: u16) -> u16 {
    if value == 0 { return 0; }
    1 << (15 - value.leading_zeros())
}

fn high_speed_bulk_interval(value: u8) -> u32 {
    if value == 0 { 0 } else { (7 - value.leading_zeros()).min(15) }
}

fn parse_qca_descriptor(bytes: &[u8], speed: u32) -> Option<QcaLayout> {
    if bytes.len() < 9 || bytes[0] != 9 || bytes[1] != 2 {
        return None;
    }
    let total = usize::from(u16::from_le_bytes([bytes[2], bytes[3]]));
    if total < 9 || total > bytes.len() || total > MAX_CONFIG_DESCRIPTOR {
        return None;
    }
    let mut layout = QcaLayout {
        configuration: bytes[5],
        endpoints: [const { None }; 32],
        len: 0,
    };
    let mut descriptors = &bytes[9..total];
    let mut alternate_zero = false;
    let mut pending_burst: Option<u8> = None;
    let mut last_context: Option<usize> = None;
    while !descriptors.is_empty() {
        let length = usize::from(descriptors[0]);
        if length < 2 || length > descriptors.len() {
            return None;
        }
        let (descriptor, rest) = descriptors.split_at(length);
        descriptors = rest;
        match descriptor[1] {
            4 if length == 9 => {
                alternate_zero = descriptor[3] == 0;
                pending_burst = None;
                last_context = None;
            }
            5 if length >= 7 && alternate_zero => {
                let number = descriptor[2] & 0x0f;
                let direction_in = descriptor[2] & 0x80 != 0;
                let kind = descriptor[3] & 3;
                if number == 0 || (kind != 2 && kind != 3) {
                    pending_burst = None;
                    last_context = None;
                    continue;
                }
                let context = qca_context(number, direction_in);
                if layout.endpoints[usize::from(context)].is_some() {
                    return None;
                }
                let packet_size = u16::from_le_bytes([descriptor[4], descriptor[5]]) & 0x07ff;
                if packet_size == 0 {
                    return None;
                }
                let max_burst = if speed >= 4 {
                    pending_burst.unwrap_or(0)
                } else {
                    0
                };
                pending_burst = None;
                layout.endpoints[usize::from(context)] = Some(EndpointDescription {
                    number,
                    direction_in,
                    bulk: kind == 2,
                    packet_size,
                    interval: descriptor[6],
                    max_burst,
                });
                layout.len += 1;
                last_context = Some(usize::from(context));
            }
            48 if length == 6 && alternate_zero => {
                if let Some(context) = last_context {
                    if let Some(endpoint) = layout.endpoints[context].as_mut() {
                        if speed >= 4 {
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
    for event in events.as_slice() {
        if event.extended {
            keyboard::take(0xe0);
        }
        keyboard::take(if event.pressed { event.scancode } else { event.scancode | 0x80 });
    }
}

fn send_mouse(event: MouseEvent) {
    mouse::enqueue(mouse::MouseEvent {
        dx: event.dx,
        dy: event.dy,
        left: event.left,
        right: event.right,
        middle: event.middle,
        overflow: event.overflow,
        wheel: event.wheel,
    });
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
    devices: [Option<UsbDevice>; MAX_DEVICES],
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
            }
        }
        None
    }

    /// Runs a command and returns the slot it concerns.
    fn command(&mut self, parameter: u64, control: u32) -> Option<u32> {
        let request = self.commands.push(parameter, 0, control);
        compiler_fence(Ordering::SeqCst);
        self.write(self.doorbells, 0);
        let event = self.answer(TRB_COMMAND_COMPLETION, request)?;
        (event.status >> 24 == SUCCESS).then_some(event.control >> 24)
    }

    /// A control transfer on the default endpoint. The data direction is taken
    /// from `bmRequestType`; the status stage has the opposite direction.
    fn control_transfer(
        &mut self,
        slot: u32,
        ring: &mut Ring,
        setup: [u8; 8],
        buffer: u64,
    ) -> Result<usize, TransferError> {
        let length = u32::from(u16::from_le_bytes([setup[6], setup[7]]));
        if length > MAX_CONFIG_DESCRIPTOR as u32 {
            return Err(TransferError::InvalidLength);
        }
        let input = setup[0] & 0x80 != 0;
        let transfer_type = if length == 0 { 0 } else if input { 3 << 16 } else { 2 << 16 };
        ring.push(
            u64::from_le_bytes(setup),
            8,
            TRB_SETUP << 10 | IMMEDIATE_DATA | transfer_type,
        );
        let mut data_request = 0;
        if length != 0 {
            let direction = if input { DIRECTION_IN } else { 0 };
            let short = if input { INTERRUPT_ON_SHORT } else { 0 };
            data_request = ring.push(buffer, length, TRB_DATA << 10 | direction | short);
        }
        let back = if length != 0 && input { 0 } else { DIRECTION_IN };
        let status_request = ring.push(0, 0, TRB_STATUS << 10 | INTERRUPT_ON_COMPLETION | back);
        compiler_fence(Ordering::SeqCst);
        self.write(self.doorbells + u64::from(slot) * 4, 1);
        let start = timer::clock_us();
        let mut actual = None;
        while timer::clock_us().wrapping_sub(start) <= TIME_LIMIT_US {
            if let Some(event) = self.event() {
                if event.control >> 10 & 0x3f == TRB_TRANSFER_EVENT
                    && event.control >> 24 == slot
                    && event.control >> 16 & 0x1f == 1
                    && (event.parameter == data_request || event.parameter == status_request)
                {
                    let status = event.status >> 24;
                    if status != SUCCESS && status != SHORT_PACKET {
                        return Err(TransferError::Stalled);
                    }
                    if event.parameter == data_request {
                        let remaining = (event.status & 0x00ff_ffff) as usize;
                        actual = Some((length as usize).saturating_sub(remaining));
                    } else if event.parameter == status_request {
                        // Linux keeps the length from a short data event and
                        // otherwise reports the full requested length.
                        return Ok(actual.unwrap_or(length as usize));
                    }
                }
            }
        }
        Err(TransferError::Timeout)
    }

    fn control(&mut self, slot: u32, ring: &mut Ring, setup: [u8; 8], buffer: u64) -> bool {
        self.control_transfer(slot, ring, setup, buffer).is_ok()
    }

    /// Gives the device on a port an address and reports what it says it is.
    fn describe(&mut self, port: u32, speed: u32) -> Option<()> {
        let slot = self.command(0, TRB_ENABLE_SLOT << 10)?;
        let (input, output, buffer) = (page()?, page()?, page()?);
        let mut ring = Ring::new()?;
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
        self.command(input, TRB_ADDRESS_DEVICE << 10 | slot << 24)?;

        // GET_DESCRIPTOR (device): the first 8 bytes hold the real packet size.
        let get = |length: u8| [0x80, 6, 0, 1, 0, 0, length, 0];
        if !self.control(slot, &mut ring, get(8), buffer) {
            return None;
        }
        let told = u32::from(load::<u8>(buffer, 7));
        let told = if speed >= 4 { 1 << told.min(10) } else { told };
        if told != packet && told >= 8 {
            packet = told;
            store(input, 4, 2u32);
            store(input, endpoint + 4, 3u32 << 1 | 4 << 3 | packet << 16);
            self.command(input, TRB_EVALUATE_CONTEXT << 10 | slot << 24)?;
        }
        if !self.control(slot, &mut ring, get(18), buffer) {
            return None;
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
            if let Some(device) = self.set_up_qca(slot, speed, &mut ring, input, output, buffer) {
                if let Some(place) = self.devices.iter_mut().find(|place| place.is_none()) {
                    *place = Some(device);
                    let _ = write!(Console, ", QCA9377 Wi-Fi");
                }
            } else {
                let _ = write!(Console, ", cannot configure QCA9377");
            }
        } else {
            self.set_up_inputs(slot, speed, &mut ring, input, buffer);
        }
        let _ = writeln!(Console);
        Some(())
    }

    /// Configures the boot keyboard and mouse interfaces of a device, if it has any.
    fn set_up_inputs(&mut self, slot: u32, speed: u32, ring: &mut Ring, input: u64, buffer: u64) {
        let get = |length: u16| {
            let [low, high] = length.to_le_bytes();
            [0x80, 6, 0, 2, 0, 0, low, high]
        };
        if !self.control(slot, ring, get(9), buffer) {
            return;
        }
        let total = u16::from_le(load::<u16>(buffer, 2)).clamp(9, 4096);
        if !self.control(slot, ring, get(total), buffer) {
            return;
        }
        let descriptor =
            unsafe { core::slice::from_raw_parts(pointer::<u8>(buffer, 0), usize::from(total)) };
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
            || !self.control(slot, ring, [0, 9, configuration, 0, 0, 0, 0, 0], buffer)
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
            if !self.control(slot, ring, boot, buffer) {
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

    fn set_up_qca(
        &mut self,
        slot: u32,
        speed: u32,
        ring: &mut Ring,
        input: u64,
        output: u64,
        buffer: u64,
    ) -> Option<UsbDevice> {
        let get = |length: u16| {
            let [low, high] = length.to_le_bytes();
            [0x80, 6, 0, 2, 0, 0, low, high]
        };
        match self.control_transfer(slot, ring, get(9), buffer) {
            Ok(length) if length == 9 => {}
            _ => return None,
        }
        let total = usize::from(u16::from_le_bytes([load::<u8>(buffer, 2), load::<u8>(buffer, 3)]));
        if total < 9 || total > MAX_CONFIG_DESCRIPTOR {
            return None;
        }
        match self.control_transfer(slot, ring, get(total as u16), buffer) {
            Ok(length) if length == total => {}
            _ => return None,
        }
        let descriptor = unsafe {
            core::slice::from_raw_parts(pointer::<u8>(buffer, 0), total)
        };
        let layout = parse_qca_descriptor(descriptor, speed)?;
        let mut endpoints: [Option<UsbEndpoint>; 32] = [const { None }; 32];
        let mut add = 1u32;
        let mut last = 1u32;
        for context in 0..32 {
            let Some(description) = layout.endpoints[context] else { continue };
            let (Some(endpoint_ring), Some(endpoint_buffer)) = (Ring::new(), page()) else {
                return None;
            };
            let packet_size = if speed == 3 && description.bulk {
                512
            } else if speed == 1 && description.bulk {
                u32::from(round_down_power_of_two(description.packet_size))
            } else {
                u32::from(description.packet_size)
            };
            let packet_size = if speed == 1 && description.bulk {
                packet_size.clamp(8, 64)
            } else {
                packet_size
            };
            let endpoint_type = match (description.bulk, description.direction_in) {
                (true, true) => 6,
                (true, false) => 2,
                (false, true) => 7,
                (false, false) => 3,
            };
            let endpoint_interval = if description.bulk {
                if speed == 3 { high_speed_bulk_interval(description.interval) } else { 0 }
            } else {
                interval(speed, description.interval)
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
            last = last.max(context as u32);
            endpoints[context] = Some(UsbEndpoint {
                ring: endpoint_ring,
                buffer: endpoint_buffer,
                number: description.number,
                direction_in: description.direction_in,
                bulk: description.bulk,
                packet_size: description.packet_size,
                max_burst: description.max_burst,
            });
        }
        store(input, 4, add);
        let slot_context = self.context_size;
        let old = load::<u32>(input, slot_context);
        store(input, slot_context, (old & !(0x1f << 27)) | last << 27);
        if self.command(input, TRB_CONFIGURE_ENDPOINT << 10 | slot << 24).is_none()
            || !self.control(
                slot,
                ring,
                [0, 9, layout.configuration, 0, 0, 0, 0, 0],
                buffer,
            )
        {
            return None;
        }
        // EP0 was configured with `ring`; keep that exact ring in the device.
        let control_ring = core::mem::replace(
            ring,
            Ring { page: 0, next: 0, cycle: CYCLE },
        );
        let mut device = UsbDevice {
            slot,
            speed,
            configuration: layout.configuration,
            control_ring,
            input,
            output,
            io: buffer,
            endpoints,
            descriptor: [0; MAX_CONFIG_DESCRIPTOR],
            descriptor_len: total,
        };
        device.descriptor[..total].copy_from_slice(descriptor);
        Some(device)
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

    /// Takes the reports that have arrived. True if there was input.
    fn poll(&mut self, now_ms: u64) -> bool {
        let mut any = false;
        for _ in 0..32 {
            let Some(event) = self.event() else {
                break;
            };
            if event.control >> 10 & 0x3f != TRB_TRANSFER_EVENT {
                continue;
            }
            let (slot, endpoint) = (event.control >> 24, event.control >> 16 & 0x1f);
            let Some(index) = self.inputs.iter().position(|input| {
                input
                    .as_ref()
                    .is_some_and(|input| input.slot == slot && input.endpoint == endpoint)
            }) else {
                continue;
            };
            any = true;
            let Some(input) = self.inputs[index].as_mut() else {
                continue;
            };
            if matches!(event.status >> 24, SUCCESS | SHORT_PACKET) {
                let count = input.length.saturating_sub(event.status & 0x00ff_ffff);
                input.report(count as usize, now_ms);
                self.arm(index);
            } else {
                input.release();
                self.inputs[index] = None;
            }
        }
        for input in self.inputs.iter_mut().flatten() {
            if let Some(keys) = input.keyboard.as_mut() {
                let events = keys.repeat(now_ms);
                any |= !events.is_empty();
                send_keys(events);
            }
        }
        any
    }

    fn device_control(
        &mut self,
        device: &mut UsbDevice,
        request: u8,
        value: u16,
        index: u16,
        data: &mut [u8],
        input: bool,
    ) -> Result<usize, TransferError> {
        if data.len() > MAX_CONFIG_DESCRIPTOR {
            return Err(TransferError::InvalidLength);
        }
        let length = data.len() as u16;
        let setup = [
            if input { 0xc0 } else { 0x40 },
            request,
            value as u8,
            (value >> 8) as u8,
            index as u8,
            (index >> 8) as u8,
            length as u8,
            (length >> 8) as u8,
        ];
        if !input {
            for (offset, byte) in data.iter().enumerate() {
                store(device.io, offset, *byte);
            }
        }
        let result = self.control_transfer(device.slot, &mut device.control_ring, setup, device.io);
        let actual = result?;
        if input {
            for (offset, byte) in data.iter_mut().enumerate().take(actual) {
                *byte = load(device.io, offset);
            }
        }
        Ok(actual)
    }

    fn device_bulk(
        &mut self,
        device: &mut UsbDevice,
        address: u8,
        data: &mut [u8],
        input: bool,
    ) -> Result<usize, TransferError> {
        if data.len() > MAX_CONFIG_DESCRIPTOR {
            return Err(TransferError::InvalidLength);
        }
        if data.is_empty() {
            return Ok(0);
        }
        let number = address & 0x0f;
        if number == 0 || (address & 0x80 != 0) != input {
            return Err(TransferError::InvalidEndpoint);
        }
        let context = 2 * number + u8::from(input);
        let Some(endpoint) = device.endpoints.get_mut(usize::from(context)).and_then(Option::as_mut) else {
            return Err(TransferError::InvalidEndpoint);
        };
        if !endpoint.bulk || endpoint.direction_in != input {
            return Err(TransferError::InvalidEndpoint);
        }
        if !input {
            for (offset, byte) in data.iter().enumerate() {
                store(endpoint.buffer, offset, *byte);
            }
        }
        let direction = if input { DIRECTION_IN | INTERRUPT_ON_SHORT } else { 0 };
        let request = endpoint.ring.push(
            endpoint.buffer,
            data.len() as u32,
            TRB_NORMAL << 10 | INTERRUPT_ON_COMPLETION | direction,
        );
        compiler_fence(Ordering::SeqCst);
        self.write(self.doorbells + u64::from(device.slot) * 4, u32::from(context));
        let start = timer::clock_us();
        let actual = loop {
            if timer::clock_us().wrapping_sub(start) > TIME_LIMIT_US {
                return Err(TransferError::Timeout);
            }
            if let Some(event) = self.event() {
                if event.control >> 10 & 0x3f == TRB_TRANSFER_EVENT
                    && event.control >> 24 == device.slot
                    && event.control >> 16 & 0x1f == u32::from(context)
                    && event.parameter == request
                {
                    let status = event.status >> 24;
                    if status != SUCCESS && status != SHORT_PACKET {
                        return Err(TransferError::Stalled);
                    }
                    let remaining = (event.status & 0x00ff_ffff) as usize;
                    break if status == SHORT_PACKET {
                        data.len().saturating_sub(remaining)
                    } else {
                        data.len()
                    };
                }
            }
            core::hint::spin_loop();
        };
        if input {
            for (offset, byte) in data.iter_mut().enumerate().take(actual) {
                *byte = load(endpoint.buffer, offset);
            }
        }
        Ok(actual)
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
                self.set_port(port, PORT_RESET);
                wait(|| self.port(port) & PORT_RESET == 0 && self.port(port) & ENABLED != 0);
                pause(2);
            }
            self.set_port(port, PORT_CHANGES);
            let status = self.port(port);
            if status & ENABLED == 0 {
                let _ = writeln!(Console, "usb: port {port}: device does not answer a reset");
                continue;
            }
            if self.describe(port, status >> 10 & 0xf).is_none() {
                let _ = writeln!(Console, "usb: port {port}: cannot read the device");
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
        devices: [const { None }; MAX_DEVICES],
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
static QCA_BUSY: AtomicBool = AtomicBool::new(false);

struct QcaBusyGuard;

impl QcaBusyGuard {
    fn new() -> Result<Self, TransferError> {
        if QCA_BUSY.swap(true, Ordering::AcqRel) {
            Err(TransferError::Busy)
        } else {
            Ok(Self)
        }
    }
}

impl Drop for QcaBusyGuard {
    fn drop(&mut self) {
        QCA_BUSY.store(false, Ordering::Release);
    }
}

/// Called at every timer tick. True if a keyboard or mouse sent something.
pub fn poll() -> bool {
    if !READY.load(Ordering::Acquire) || QCA_BUSY.load(Ordering::Acquire) {
        return false;
    }
    let controller = unsafe { &mut *core::ptr::addr_of_mut!(CONTROLLER) };
    controller
        .as_mut()
        .is_some_and(|controller| controller.poll(timer::ticks().wrapping_mul(10)))
}

/// Takes the controller over and prints the devices at its ports. Once only.
pub fn report() {
    static DONE: AtomicBool = AtomicBool::new(false);
    if DONE.swap(true, Ordering::Relaxed) {
        let _ = writeln!(Console, "usb: already listed; restart to list again");
        return;
    }
    let _ = writeln!(Console, "usb: taking over the controller");
    match open() {
        Ok(mut controller) => {
            controller.scan();
            for index in 0..MAX_INPUTS {
                controller.arm(index);
            }
            unsafe { *core::ptr::addr_of_mut!(CONTROLLER) = Some(controller) };
            READY.store(true, Ordering::Release);
        }
        Err(reason) => {
            let _ = writeln!(Console, "usb: {reason}");
        }
    }
}

/// Vendor control transfer on the configured QCA9377 device.
pub fn qca9377_control(
    request: u8,
    value: u16,
    index: u16,
    data: &mut [u8],
    input: bool,
) -> Result<usize, TransferError> {
    let _busy = QcaBusyGuard::new()?;
    let controller = unsafe { &mut *core::ptr::addr_of_mut!(CONTROLLER) };
    let Some(controller) = controller.as_mut() else {
        return Err(TransferError::Busy);
    };
    let Some(device_index) = controller.devices.iter().position(Option::is_some) else {
        return Err(TransferError::NoDevice);
    };
    let mut device = controller.devices[device_index].take().unwrap();
    let result = controller.device_control(
        &mut device,
        request,
        value,
        index,
        data,
        input,
    );
    // After a timeout or stall the old TRB may still be active. Do not reuse
    // its DMA pages; a later enumeration is required instead of restoring it.
    if !matches!(result, Err(TransferError::Timeout | TransferError::Stalled)) {
        controller.devices[device_index] = Some(device);
    }
    result
}

/// Synchronous bulk transfer. The endpoint address includes its direction bit.
pub fn qca9377_bulk(address: u8, data: &mut [u8]) -> Result<usize, TransferError> {
    let input = address & 0x80 != 0;
    let _busy = QcaBusyGuard::new()?;
    let controller = unsafe { &mut *core::ptr::addr_of_mut!(CONTROLLER) };
    let Some(controller) = controller.as_mut() else {
        return Err(TransferError::Busy);
    };
    let Some(device_index) = controller.devices.iter().position(Option::is_some) else {
        return Err(TransferError::NoDevice);
    };
    let mut device = controller.devices[device_index].take().unwrap();
    let result = controller.device_bulk(&mut device, address, data, input);
    if !matches!(result, Err(TransferError::Timeout | TransferError::Stalled)) {
        controller.devices[device_index] = Some(device);
    }
    result
}

/// Adapter between the QCA protocol modules and the PC xHCI controller.
pub struct QcaTransport;

impl crate::drivers::qca9377::Transport for QcaTransport {
    type Error = TransferError;

    fn control_out(
        &mut self,
        request: u8,
        value: u16,
        index: u16,
        data: &[u8],
    ) -> Result<usize, Self::Error> {
        if data.len() > MAX_CONFIG_DESCRIPTOR {
            return Err(TransferError::InvalidLength);
        }
        let mut buffer = [0; MAX_CONFIG_DESCRIPTOR];
        buffer[..data.len()].copy_from_slice(data);
        qca9377_control(request, value, index, &mut buffer[..data.len()], false)
    }

    fn control_in(
        &mut self,
        request: u8,
        value: u16,
        index: u16,
        data: &mut [u8],
    ) -> Result<usize, Self::Error> {
        qca9377_control(request, value, index, data, true)
    }

    fn bulk_out(&mut self, endpoint: u8, data: &[u8]) -> Result<usize, Self::Error> {
        if data.len() > MAX_CONFIG_DESCRIPTOR {
            return Err(TransferError::InvalidLength);
        }
        let mut buffer = [0; MAX_CONFIG_DESCRIPTOR];
        buffer[..data.len()].copy_from_slice(data);
        qca9377_bulk(endpoint, &mut buffer[..data.len()])
    }

    fn bulk_in(&mut self, endpoint: u8, data: &mut [u8]) -> Result<usize, Self::Error> {
        qca9377_bulk(endpoint, data)
    }
}

pub fn qca9377_transport() -> QcaTransport { QcaTransport }

/// Ask the bootloader for its target information without loading firmware.
pub fn qca9377_probe() {
    let mut transport = qca9377_transport();
    match crate::drivers::qca9377::bmi::Client::new(&mut transport).target_info() {
        Ok(info) => {
            let _ = writeln!(
                Console,
                "wifi: QCA9377 target version {:#x}, type {:#x}",
                info.version,
                info.target_type
            );
        }
        Err(error) => {
            let _ = writeln!(Console, "wifi: QCA9377 target info failed: {:?}", error);
        }
    }
}

/// Copy the active QCA configuration descriptor into caller-provided storage.
pub fn qca9377_descriptor(output: &mut [u8]) -> Result<usize, TransferError> {
    let controller = unsafe { &mut *core::ptr::addr_of_mut!(CONTROLLER) };
    let Some(controller) = controller.as_mut() else {
        return Err(TransferError::Busy);
    };
    let Some(device) = controller.devices.iter().flatten().next() else {
        return Err(TransferError::NoDevice);
    };
    if output.len() < device.descriptor_len {
        return Err(TransferError::InvalidLength);
    }
    output[..device.descriptor_len].copy_from_slice(device.descriptor());
    Ok(device.descriptor_len)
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
        assert!(input.bulk && input.direction_in);
        assert_eq!(input.max_burst, 3);
        assert!(output.bulk && !output.direction_in);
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
