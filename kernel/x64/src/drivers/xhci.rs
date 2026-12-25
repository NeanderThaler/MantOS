//! USB host controller (xHCI) of the PC, polled.
//!
//! First stage: take the controller over and report what is plugged into its root
//! ports. It runs only on request (`usb` in the kernel shell), because taking the
//! controller over ends the BIOS emulation of USB keyboards and mice.

use core::fmt::Write;
use core::sync::atomic::{compiler_fence, AtomicBool, Ordering};

use crate::drivers::{pci, timer};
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
const TRB_SETUP: u32 = 2;
const TRB_DATA: u32 = 3;
const TRB_STATUS: u32 = 4;
const TRB_LINK: u32 = 6;
const TRB_ENABLE_SLOT: u32 = 9;
const TRB_ADDRESS_DEVICE: u32 = 11;
const TRB_EVALUATE_CONTEXT: u32 = 13;
const TRB_TRANSFER_EVENT: u32 = 32;
const TRB_COMMAND_COMPLETION: u32 = 33;
const CYCLE: u32 = 1;
const TOGGLE_CYCLE: u32 = 1 << 1;
const INTERRUPT_ON_COMPLETION: u32 = 1 << 5;
const IMMEDIATE_DATA: u32 = 1 << 6;
const DIRECTION_IN: u32 = 1 << 16;
const SUCCESS: u32 = 1;
const SHORT_PACKET: u32 = 13;

const RING_ENTRIES: usize = 256;
const MAX_SLOTS: u32 = 16;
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
    registers: u64,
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

    /// Reads up to 4096 bytes into `buffer` with a control transfer.
    fn control_in(&mut self, slot: u32, ring: &mut Ring, setup: [u8; 8], buffer: u64) -> bool {
        let length = u16::from_le_bytes([setup[6], setup[7]]);
        ring.push(
            u64::from_le_bytes(setup),
            8,
            TRB_SETUP << 10 | IMMEDIATE_DATA | 3 << 16,
        );
        ring.push(buffer, u32::from(length), TRB_DATA << 10 | DIRECTION_IN);
        let status = ring.push(0, 0, TRB_STATUS << 10 | INTERRUPT_ON_COMPLETION);
        compiler_fence(Ordering::SeqCst);
        self.write(self.doorbells + u64::from(slot) * 4, 1);
        self.answer(TRB_TRANSFER_EVENT, status)
            .is_some_and(|event| matches!(event.status >> 24, SUCCESS | SHORT_PACKET))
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
        if !self.control_in(slot, &mut ring, get(8), buffer) {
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
        if !self.control_in(slot, &mut ring, get(18), buffer) {
            return None;
        }
        let vendor = u16::from_le(load::<u16>(buffer, 8));
        let product = u16::from_le(load::<u16>(buffer, 10));
        let class = load::<u8>(buffer, 4);
        let _ = writeln!(
            Console,
            "usb: port {port}: {vendor:04x}:{product:04x} class {class:02x}, {}",
            speed_name(speed)
        );
        Some(())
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
        registers,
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

/// Takes the controller over and prints the devices at its ports. Once only.
pub fn report() {
    static DONE: AtomicBool = AtomicBool::new(false);
    if DONE.swap(true, Ordering::Relaxed) {
        let _ = writeln!(Console, "usb: already listed; restart to list again");
        return;
    }
    let _ = writeln!(Console, "usb: taking over the controller");
    match open() {
        Ok(mut controller) => controller.scan(),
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
    fn the_first_packet_fits_every_device() {
        assert_eq!(first_packet_size(1), 8);
        assert_eq!(first_packet_size(2), 8);
        assert_eq!(first_packet_size(3), 64);
        assert_eq!(first_packet_size(4), 512);
    }
}
