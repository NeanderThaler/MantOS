#![cfg_attr(test, allow(dead_code))]

//! The DesignWare USB3 controller "DRD0" of the Exynos 5420 as a high speed USB
//! device, polled without interrupts. The sequences follow Samsung's kernel
//! (exynos-ss-udc, exynos-drd and the PHY setup) and the data book's event and
//! transfer descriptor formats.
//!
//! Endpoint 0 answers the requests through [`Cdc`]; the two bulk endpoints carry
//! the bytes of the serial port. Buffers are in cached memory, one cache line or
//! more each, and are cleaned and invalidated around each transfer.

use core::fmt::Write;
use core::ptr::{addr_of, addr_of_mut, read_volatile, write_volatile};

use super::usb_cdc::{Action, Cdc, Setup, BULK_IN, BULK_OUT, EP0_PACKET, NOTIFY_IN, NOTIFY_PACKET};
#[cfg(not(test))]
use super::usb_power::{delay, micros};
use super::{cpu, Mmio, Registers};
#[cfg(not(test))]
use crate::console::Console;

#[cfg(test)]
fn delay(_: u32) {}

#[cfg(test)]
use core::sync::atomic::{AtomicU32, Ordering::Relaxed};

#[cfg(test)]
static NOW: AtomicU32 = AtomicU32::new(0);
#[cfg(test)]
static PAUSES: AtomicU32 = AtomicU32::new(0);

#[cfg(test)]
fn micros() -> u32 {
    NOW.fetch_add(1000, Relaxed)
}

/// Lets other kernel work run during recovery. The port's BUSY guard prevents
/// a switched thread from re-entering this driver.
#[cfg(not(test))]
fn pause() {
    crate::interrupts::handle_pending();
}

#[cfg(test)]
fn pause() {
    PAUSES.fetch_add(1, Relaxed);
}

#[cfg(test)]
struct Console;

#[cfg(test)]
impl core::fmt::Write for Console {
    fn write_str(&mut self, _: &str) -> core::fmt::Result {
        Ok(())
    }
}

const BASE: usize = 0x1200_0000;
const PHY_BASE: usize = 0x1210_0000;

// Global registers.
const GSBUSCFG0: usize = 0xc100;
const GSBUSCFG1: usize = 0xc104;
const GRXTHRCFG: usize = 0xc10c;
const GCTL: usize = 0xc110;
const GSNPSID: usize = 0xc120;
const GUCTL: usize = 0xc12c;
const GUSB2PHYCFG: usize = 0xc200;
const GUSB3PIPECTL: usize = 0xc2c0;
const GTXFIFOSIZ: usize = 0xc300;
const GRXFIFOSIZ: usize = 0xc380;
const GEVNTADRLO: usize = 0xc400;
const GEVNTADRHI: usize = 0xc404;
const GEVNTSIZ: usize = 0xc408;
const GEVNTCOUNT: usize = 0xc40c;
// Device registers.
const DCFG: usize = 0xc700;
const DCTL: usize = 0xc704;
const DEVTEN: usize = 0xc708;
const DSTS: usize = 0xc70c;
const DALEPENA: usize = 0xc720;
/// Four registers per physical endpoint: parameters 2, 1, 0 and the command.
const DEPCMD: usize = 0xc800;

const CORE_SOFT_RESET: u32 = 1 << 11;
const PHY_SOFT_RESET: u32 = 1 << 31;
/// Power down scale for a 24 MHz suspend clock, the workaround bit U2RSTECN and
/// device mode, as Samsung's kernel has it.
const GCTL_DEVICE: u32 = 1500 << 19 | 1 << 16 | 2 << 12;
const DCTL_RUN: u32 = 1 << 31;
const DCTL_SOFT_RESET: u32 = 1 << 30;
const DEVCTRLHLT: u32 = 1 << 22;
/// High speed, 3 receive buffers, periodic frame interval 2.
const DCFG_HIGH_SPEED: u32 = 3 << 17 | 2 << 10;
const DCFG_ADDRESS: u32 = 0x7f << 3;
/// Disconnect, reset, connection done and link state change.
const DEVICE_EVENTS: u32 = 0xf;
const EVENTS: usize = 256;

const START_CONFIG: u32 = 9;
const END_TRANSFER: u32 = 8;
const START_TRANSFER: u32 = 6;
const CLEAR_STALL: u32 = 5;
const SET_STALL: u32 = 4;
const TRANSFER_CONFIG: u32 = 2;
const ENDPOINT_CONFIG: u32 = 1;
const COMMAND_ACTIVE: u32 = 1 << 10;
/// Stop a transfer even if the host does not.
const FORCE_REMOVE: u32 = 1 << 11;

// Transfer request block: control word.
const OWNED: u32 = 1 << 0;
const LAST: u32 = 1 << 1;
const CHAIN: u32 = 1 << 2;
const SHORT_INTERRUPT: u32 = 1 << 10;
const INTERRUPT: u32 = 1 << 11;
const fn kind(value: u32) -> u32 {
    value << 4
}
const NORMAL: u32 = kind(1);
const CONTROL_SETUP: u32 = kind(2);
const CONTROL_STATUS2: u32 = kind(3);
const CONTROL_STATUS3: u32 = kind(4);
const CONTROL_DATA: u32 = kind(5);
/// The host sent a new SETUP instead of finishing the transfer.
const SETUP_PENDING: u32 = 2;

/// Physical endpoints: two per number, IN is odd.
const fn physical(address: u8) -> usize {
    (address & 0xf) as usize * 2 + (address >> 7) as usize
}
const OUT: usize = physical(BULK_OUT);
const IN: usize = physical(BULK_IN);
const NOTIFY: usize = physical(NOTIFY_IN);

pub const SEND_CAPACITY: usize = 4096;
const RECEIVE_CAPACITY: usize = 512;
const CONTROL_CAPACITY: usize = 512;
/// Lines of enumeration details in the log, at most.
const LOGGED: u32 = 60;

#[repr(C, align(64))]
struct Lines<T>(T);

type Trb = [u32; 4];

#[repr(C, align(1024))]
struct Dma {
    events: [u32; EVENTS],
    /// Each descriptor in its own cache line: the controller writes its status.
    setup_trb: Lines<[Trb; 1]>,
    data_trb: Lines<[Trb; 2]>,
    receive_trb: Lines<[Trb; 1]>,
    send_trb: Lines<[Trb; 2]>,
    setup: Lines<[u8; 64]>,
    control: Lines<[u8; CONTROL_CAPACITY]>,
    receive: Lines<[u8; RECEIVE_CAPACITY]>,
    send: Lines<[u8; SEND_CAPACITY]>,
}

static mut DMA: Dma = Dma {
    events: [0; EVENTS],
    setup_trb: Lines([[0; 4]; 1]),
    data_trb: Lines([[0; 4]; 2]),
    receive_trb: Lines([[0; 4]; 1]),
    send_trb: Lines([[0; 4]; 2]),
    setup: Lines([0; 64]),
    control: Lines([0; CONTROL_CAPACITY]),
    receive: Lines([0; RECEIVE_CAPACITY]),
    send: Lines([0; SEND_CAPACITY]),
};

/// Writes cache lines back and discards them (`DCCIMVAC`), before the controller
/// gets a buffer and before the processor reads what it wrote. The processor
/// writes a buffer only while the controller does not own it, so nothing of the
/// controller's data is overwritten.
fn flush(address: usize, length: usize) {
    #[cfg(target_arch = "arm")]
    for line in (address & !63..address + length).step_by(64) {
        // SAFETY: Cleaning and invalidating a mapped line keeps the data.
        unsafe {
            core::arch::asm!("mcr p15, 0, {0}, c7, c14, 1", in(reg) line,
                options(nostack, preserves_flags));
        }
    }
    #[cfg(not(target_arch = "arm"))]
    let _ = (address, length);
    cpu::dsb();
}

/// Fills one transfer request block.
///
/// # Safety
/// `trb` must be a block of [`DMA`] that the controller does not own.
unsafe fn describe(trb: *mut Trb, buffer: usize, length: usize, control: u32) {
    let words = [buffer as u32, 0, length as u32, control];
    // SAFETY: Promised by the caller.
    unsafe { write_volatile(trb, words) };
    flush(trb as usize, size_of::<Trb>());
}

/// The bytes not transferred and the status of a finished block.
fn result(trb: *const Trb) -> (usize, u32) {
    flush(trb as usize, size_of::<Trb>());
    // SAFETY: Only blocks of `DMA` are passed.
    let words = unsafe { read_volatile(trb) };
    ((words[2] & 0x00ff_ffff) as usize, words[2] >> 28)
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum Stage {
    Setup,
    Data,
    /// The host has not asked for the status stage yet.
    WaitStatus,
    Status,
}

struct Control {
    stage: Stage,
    setup: Setup,
    action: Action,
    /// The host asked for the status while data was still moving.
    status_asked: Option<usize>,
    /// Endpoint and resource index of the running transfer.
    active: Option<(usize, u32)>,
}

#[derive(Clone, Copy, Default)]
pub struct Counters {
    pub events: u32,
    pub resets: u32,
    pub setups: u32,
    pub errors: u32,
}

pub struct Dwc3<R = Mmio> {
    core: R,
    next_event: usize,
    control: Control,
    /// Resource indices of running bulk transfers.
    receiving: Option<u32>,
    sending: Option<u32>,
    received: Option<usize>,
    /// Packet size of the bulk endpoints.
    packet: u16,
    logged: u32,
    links: u32,
    pub counters: Counters,
    /// A failed transfer teardown needs a controller reset before DMA is reused.
    recovery: bool,
}

/// Resets the PHY and sets it up, as Samsung's kernel does for this chip.
fn initialize_phy(phy: &mut Mmio) {
    const LINKSYSTEM: usize = 0x04;
    const PHYUTMI: usize = 0x08;
    const PHYCLKRST: usize = 0x10;
    const PHYREG0: usize = 0x14;
    const PHYPARAM0: usize = 0x1c;
    const PHYPARAM1: usize = 0x20;
    const PHYTEST: usize = 0x28;
    const PHYBATCHG: usize = 0x30;
    const PHYRESUME: usize = 0x34;
    const PORT_RESET: u32 = 1 << 1;
    // Reference 24 MHz from the crystal, its multiplier and spread spectrum,
    // and the supply, reference and common block on.
    const CLOCK: u32 = 0x88 << 23 | 1 << 20 | 1 << 19 | 0x68 << 11 | 5 << 5 | 1 << 4 | 3 << 2 | 1;

    phy.write(PHYREG0, 0);
    // Tuned for device mode: squelch 0 %, transmit reference +10 %.
    phy.write(PHYPARAM0, 0x24d4_e6e4 & !(7 << 6 | 0xf << 22) | 3 << 6 | 0xb << 22);
    phy.write(PHYRESUME, 0);
    // xHCI version control and frame length adjustment.
    phy.write(LINKSYSTEM, 1 << 27 | 0x20 << 1);
    phy.write(PHYPARAM1, 0x03ff_f020);
    phy.write(PHYBATCHG, 0x4);
    let test = phy.read(PHYTEST);
    // Both PHYs powered.
    phy.write(PHYTEST, test & !(0x3 << 2));
    // No OTG.
    phy.write(PHYUTMI, 1 << 6);
    phy.write(PHYCLKRST, CLOCK | PORT_RESET);
    phy.sync();
    delay(10);
    phy.write(PHYCLKRST, CLOCK);
    phy.sync();
}

fn set<R: Registers>(registers: &mut R, offset: usize, clear: u32, bits: u32) {
    let value = registers.read(offset);
    registers.write(offset, value & !clear | bits);
}

fn wait_for<R: Registers>(registers: &mut R, offset: usize, mask: u32, set: bool) -> bool {
    let start = micros();
    while (registers.read(offset) & mask != 0) != set {
        if offset == DSTS && set {
            // New events can otherwise prevent the controller from halting.
            let pending = registers.read(GEVNTCOUNT);
            registers.write(GEVNTCOUNT, pending);
        }
        if micros().wrapping_sub(start) > 100_000 {
            return false;
        }
        pause();
    }
    true
}

fn log_registers(core: &Mmio, phy: &Mmio, when: &str) {
    let _ = writeln!(
        Console,
        "USB: core {when} gctl={:#010x} usb2={:#010x} pipe={:#010x} dcfg={:#010x} dctl={:#010x} \
         dsts={:#010x} evsiz={:#x}",
        core.read(GCTL),
        core.read(GUSB2PHYCFG),
        core.read(GUSB3PIPECTL),
        core.read(DCFG),
        core.read(DCTL),
        core.read(DSTS),
        core.read(GEVNTSIZ),
    );
    let _ = write!(Console, "USB: PHY {when}");
    for offset in [0x04, 0x08, 0x10, 0x1c, 0x20, 0x28, 0x30, 0x44] {
        let _ = write!(Console, " {offset:02x}={:#010x}", phy.read(offset));
    }
    let _ = writeln!(Console);
}

/// Takes the controller off the bus and ends its writing to memory, for a
/// kernel which starts without a reset. Returns whether its DMA was released.
fn stop_controller<R: Registers>(mut core: R) -> bool {
    core.write(DCTL, DCTL_SOFT_RESET);
    let start = micros();
    loop {
        if core.read(DCTL) & DCTL_SOFT_RESET == 0 {
            return true;
        }
        if micros().wrapping_sub(start) >= 100_000 {
            return false;
        }
    }
}

/// Stops USB, or returns `false` if the controller still owns DMA memory.
pub fn stop() -> bool {
    // SAFETY: The registers are mapped at their addresses.
    let core = unsafe { Mmio::new(BASE) };
    if core.read(GSNPSID) >> 16 != 0x5533 {
        return true;
    }
    stop_controller(core)
}

fn setup_events<R: Registers>(core: &mut R) {
    // SAFETY: The controller is stopped, so it uses none of `DMA`.
    let events = unsafe {
        let events = addr_of_mut!(DMA.events);
        write_volatile(events, [0; EVENTS]);
        events as usize
    };
    flush(events, EVENTS * 4);
    core.write(GEVNTADRHI, 0);
    core.write(GEVNTADRLO, events as u32);
    // Polled, so the interrupt stays masked.
    core.write(GEVNTSIZ, 1 << 31 | (EVENTS * 4) as u32);
    let pending = core.read(GEVNTCOUNT);
    core.write(GEVNTCOUNT, pending);
    core.write(DCFG, DCFG_HIGH_SPEED);
    core.write(DEVTEN, DEVICE_EVENTS);
}

impl Dwc3<Mmio> {
    /// Resets the controller and PHY and appears on the bus. The clock and PHY
    /// power must be on; see `usb_power.rs`. Returns `None` if the controller is
    /// not there or does not answer. Call once.
    pub fn start() -> Option<Self> {
        // SAFETY: The registers are mapped at their addresses.
        let (mut core, mut phy) = unsafe { (Mmio::new(BASE), Mmio::new(PHY_BASE)) };
        let _ = writeln!(Console, "USB: reading the controller ID");
        let id = core.read(GSNPSID);
        let _ = writeln!(Console, "USB: controller ID {id:#010x}");
        if id >> 16 != 0x5533 {
            return None;
        }
        log_registers(&core, &phy, "found");

        let _ = writeln!(Console, "USB: resetting the core and PHY");
        set(&mut core, DCTL, DCTL_RUN, 0);
        core.sync();
        set(&mut core, GCTL, 0, CORE_SOFT_RESET);
        set(&mut core, GUSB2PHYCFG, 0, PHY_SOFT_RESET);
        set(&mut core, GUSB3PIPECTL, 0, PHY_SOFT_RESET);
        initialize_phy(&mut phy);
        delay(10_000);
        set(&mut core, GUSB2PHYCFG, PHY_SOFT_RESET, 0);
        set(&mut core, GUSB3PIPECTL, PHY_SOFT_RESET, 0);
        delay(10_000);
        set(&mut core, GCTL, CORE_SOFT_RESET, 0);
        // No suspend of the PHYs, turnaround time 9, 16-bit UTMI.
        set(&mut core, GUSB2PHYCFG, 1 << 6 | 1 << 8 | 0xf << 10, 9 << 10 | 1 << 3);
        set(&mut core, GUSB3PIPECTL, 1 << 17 | 7 << 19, 1 << 19);
        core.write(GSBUSCFG0, 1 << 3 | 1);
        core.write(GSBUSCFG1, 3 << 8);
        set(&mut core, GUCTL, 0, 1 << 14);
        set(&mut core, GRXTHRCFG, 0xf << 24 | 0x1f << 19, 1 << 29 | 3 << 24 | 3 << 19);
        core.write(GCTL, GCTL_DEVICE);
        delay(1000);

        let _ = writeln!(Console, "USB: device soft reset");
        core.write(DCTL, DCTL_SOFT_RESET);
        let start = micros();
        while core.read(DCTL) & DCTL_SOFT_RESET != 0 {
            if micros().wrapping_sub(start) > 100_000 {
                let _ = writeln!(Console, "USB: the soft reset did not finish");
                return None;
            }
        }
        core.sync();

        // The FIFOs as Samsung's kernel runs them.
        for (number, size) in [0x0000_0042, 0x0042_0184, 0x01c6_0184].into_iter().enumerate() {
            core.write(GTXFIFOSIZ + 4 * number, size);
        }
        core.write(GRXFIFOSIZ, 0x185);
        setup_events(&mut core);

        let mut this = Self::new(core);
        this.start_endpoints()?;
        delay(10_000);
        log_registers(&this.core, &phy, "running");
        Some(this)
    }
}

impl<R: Registers + Clone> Dwc3<R> {
    fn new(core: R) -> Self {
        Self {
            core,
            next_event: 0,
            control: Control {
                stage: Stage::Setup,
                setup: Setup::default(),
                action: Action::Done,
                status_asked: None,
                active: None,
            },
            receiving: None,
            sending: None,
            received: None,
            packet: 512,
            logged: 0,
            links: 0,
            counters: Counters::default(),
            recovery: false,
        }
    }

    fn start_endpoints(&mut self) -> Option<()> {
        self.command(0, START_CONFIG, [0; 3])?;
        for endpoint in [0, 1] {
            self.configure_endpoint(endpoint, 0, EP0_PACKET, 0, 0)?;
        }
        self.core.write(DALEPENA, 0b11);
        self.expect_setup();
        self.control.active?;
        let _ = writeln!(Console, "USB: connecting");
        self.core.write(DCTL, DCTL_RUN);
        self.core.sync();
        Some(())
    }

    fn recover(&mut self) -> bool {
        self.recovery = true;
        // Retry every active transfer before stopping the controller. Failed
        // resources stay owned until the confirmed reset replaces this state.
        self.stop_transfers();
        let mut core = self.core.clone();
        let id = core.read(GSNPSID);
        if id >> 16 != 0x5533 {
            self.fail(format_args!("controller ID {id:#010x}"));
            return false;
        }

        // Acknowledge events, stop RUN, and wait for the halted state before
        // the soft reset required for a DWC3 reconnect.
        let pending = core.read(GEVNTCOUNT);
        core.write(GEVNTCOUNT, pending);
        set(&mut core, DCTL, DCTL_RUN, 0);
        core.sync();
        if !wait_for(&mut core, DSTS, DEVCTRLHLT, true) {
            self.fail(format_args!("the controller did not halt"));
            return false;
        }
        core.write(DCTL, DCTL_SOFT_RESET);
        if !wait_for(&mut core, DCTL, DCTL_SOFT_RESET, false) {
            self.fail(format_args!("the soft reset did not finish"));
            return false;
        }
        core.sync();
        setup_events(&mut core);

        let mut new = Self::new(core);
        new.recovery = true;
        if new.start_endpoints().is_none() {
            *self = new;
            return false;
        }
        if !wait_for(&mut new.core, DSTS, DEVCTRLHLT, false) {
            new.fail(format_args!("the controller did not start"));
            *self = new;
            return false;
        }
        new.recovery = false;
        *self = new;
        true
    }

    /// One line about the connection.
    pub fn log_state(&self) {
        let dsts = self.core.read(DSTS);
        let Counters { events, resets, setups, errors } = self.counters;
        let _ = writeln!(
            Console,
            "USB: dsts={dsts:#010x} link={} speed={} dctl={:#010x} address={} events={events} \
             resets={resets} setups={setups} errors={errors}",
            dsts >> 18 & 0xf,
            dsts & 7,
            self.core.read(DCTL),
            self.core.read(DCFG) >> 3 & 0x7f,
        );
    }

    fn log_detail(&mut self, message: core::fmt::Arguments) {
        if self.logged < LOGGED {
            self.logged += 1;
            let _ = writeln!(Console, "USB: {message}");
        }
    }

    /// Runs an endpoint command and returns the resource index of a transfer.
    fn command(&mut self, endpoint: usize, command: u32, parameters: [u32; 3]) -> Option<u32> {
        let base = DEPCMD + 0x10 * endpoint;
        self.core.write(base + 8, parameters[0]);
        self.core.write(base + 4, parameters[1]);
        self.core.write(base, parameters[2]);
        self.core.write(base + 0xc, command | COMMAND_ACTIVE);
        let start = micros();
        loop {
            let value = self.core.read(base + 0xc);
            if value & COMMAND_ACTIVE == 0 {
                let status = value >> 12 & 0xf;
                if status == 0 {
                    return Some(value >> 16 & 0x7f);
                }
                self.fail(format_args!("command {command:#x} on {endpoint}: status {status}"));
                return None;
            }
            if micros().wrapping_sub(start) > 5_000 {
                self.fail(format_args!("command {command:#x} on {endpoint}: no answer"));
                return None;
            }
            if self.recovery {
                pause();
            }
        }
    }

    fn fail(&mut self, message: core::fmt::Arguments) {
        self.counters.errors += 1;
        if self.counters.errors <= 10 {
            let _ = writeln!(Console, "USB: {message}");
        }
    }

    fn configure_endpoint(
        &mut self,
        endpoint: usize,
        transfer_type: u32,
        packet: u16,
        fifo: u32,
        interval: u32,
    ) -> Option<()> {
        // Transfer done and, for control, not ready.
        let events = 1 << 8 | if endpoint < 2 { 1 << 10 } else { 0 };
        let parameters = [
            transfer_type << 1 | u32::from(packet) << 3 | fifo << 17,
            (endpoint as u32) << 25 | events | interval << 16,
            0,
        ];
        self.command(endpoint, ENDPOINT_CONFIG, parameters)?;
        self.command(endpoint, TRANSFER_CONFIG, [1, 0, 0])?;
        Some(())
    }

    /// Starts the transfer of the blocks at `trb`.
    fn transfer(&mut self, endpoint: usize, trb: *const Trb) -> Option<u32> {
        cpu::dsb();
        self.command(endpoint, START_TRANSFER, [0, trb as u32, 0])
    }

    fn end_transfer(&mut self, endpoint: usize, resource: u32) -> bool {
        let stopped = self
            .command(
                endpoint,
                END_TRANSFER | FORCE_REMOVE | resource << 16,
                [0; 3],
            )
            .is_some();
        delay(100);
        if !stopped {
            // A status error or timeout does not prove that DMA stopped.
            self.recovery = true;
        }
        stopped
    }

    /// Starts one block on endpoint 0.
    ///
    /// # Safety
    /// `trb` must be a block of [`DMA`] that the controller does not own.
    unsafe fn control_transfer(&mut self, endpoint: usize, trb: *mut Trb) {
        self.control.active = self.transfer(endpoint, trb).map(|resource| (endpoint, resource));
    }

    fn expect_setup(&mut self) {
        self.control.stage = Stage::Setup;
        self.control.status_asked = None;
        if self.control.active.is_some() {
            return;
        }
        // SAFETY: No transfer of endpoint 0 is running.
        unsafe {
            let buffer = addr_of!(DMA.setup) as usize;
            flush(buffer, 64);
            let trb = addr_of_mut!(DMA.setup_trb.0).cast::<Trb>();
            describe(trb, buffer, 8, OWNED | LAST | INTERRUPT | SHORT_INTERRUPT | CONTROL_SETUP);
            self.control_transfer(0, trb);
        }
    }

    /// Refuses the request.
    fn stall(&mut self) {
        self.command(0, SET_STALL, [0; 3]);
        if let Some((endpoint, resource)) = self.control.active {
            if !self.end_transfer(endpoint, resource) {
                return;
            }
            self.control.active = None;
        }
        self.expect_setup();
    }

    fn status_stage(&mut self, endpoint: usize) {
        let three = self.control.setup.length != 0;
        let control = if three { CONTROL_STATUS3 } else { CONTROL_STATUS2 };
        self.control.stage = Stage::Status;
        // SAFETY: The data stage, if any, is done.
        unsafe {
            let trb = addr_of_mut!(DMA.data_trb.0).cast::<Trb>();
            describe(trb, addr_of!(DMA.setup) as usize, 0, OWNED | LAST | INTERRUPT | control);
            self.control_transfer(endpoint, trb);
        }
    }

    /// Handles the SETUP packet and starts the data stage.
    fn request(&mut self, cdc: &mut Cdc) {
        // SAFETY: The setup transfer is done, so the controller does not use the
        // buffers of endpoint 0.
        let (bytes, buffer) = unsafe {
            let setup = addr_of!(DMA.setup.0);
            flush(setup as usize, 8);
            (
                read_volatile(setup.cast::<[u8; 8]>()),
                &mut *addr_of_mut!(DMA.control.0),
            )
        };
        let setup = Setup::new(bytes);
        let action = cdc.setup(setup, buffer);
        self.counters.setups += 1;
        self.log_detail(format_args!(
            "setup {:02x} {:02x} {:04x} {:04x} {} -> {action:?}",
            setup.request_type, setup.request, setup.value, setup.index, setup.length
        ));
        self.control.setup = setup;
        self.control.action = action;
        match action {
            Action::Stall => return self.stall(),
            Action::Address(address) => {
                set(&mut self.core, DCFG, DCFG_ADDRESS, u32::from(address) << 3);
            }
            Action::Configure(value) => self.configure(value != 0, cdc),
            Action::Halt { endpoint, halt } => {
                let command = if halt { SET_STALL } else { CLEAR_STALL };
                self.command(physical(endpoint), command, [0; 3]);
            }
            Action::Send(_) | Action::Receive | Action::Done => {}
        }
        if self.recovery {
            return;
        }
        if setup.length == 0 {
            self.control.stage = Stage::WaitStatus;
            return;
        }
        self.control.stage = Stage::Data;
        let data = buffer.as_ptr() as usize;
        let end = OWNED | LAST | INTERRUPT | CONTROL_DATA;
        // SAFETY: As above.
        unsafe {
            let trb = addr_of_mut!(DMA.data_trb.0).cast::<Trb>();
            match action {
                Action::Send(length) => {
                    flush(data, length);
                    // A short last packet ends the data; add an empty one if
                    // the answer is shorter than asked but fills its packets.
                    let empty = length != 0
                        && length < usize::from(setup.length)
                        && length % usize::from(EP0_PACKET) == 0;
                    if empty {
                        describe(trb.add(1), data, 0, end);
                        describe(trb, data, length, OWNED | CHAIN | CONTROL_DATA);
                    } else {
                        describe(trb, data, length, end);
                    }
                    self.control_transfer(1, trb);
                }
                _ => {
                    let length = usize::from(setup.length)
                        .next_multiple_of(usize::from(EP0_PACKET))
                        .min(CONTROL_CAPACITY);
                    flush(data, length);
                    describe(trb, data, length, end);
                    self.control_transfer(0, trb);
                }
            }
        }
    }

    fn control_done(&mut self, endpoint: usize, cdc: &mut Cdc) {
        // Only the SETUP transfer, on endpoint 0, runs while one is expected.
        if self.control.stage == Stage::Setup && endpoint != 0 {
            return;
        }
        self.control.active = None;
        match self.control.stage {
            Stage::Setup => self.request(cdc),
            Stage::Data | Stage::Status => {
                // SAFETY: The transfer is done.
                let (remaining, status) = result(unsafe { addr_of!(DMA.data_trb.0).cast() });
                if status == SETUP_PENDING || self.control.stage == Stage::Status {
                    return self.expect_setup();
                }
                if self.control.action == Action::Receive {
                    let size = usize::from(self.control.setup.length)
                        .next_multiple_of(usize::from(EP0_PACKET))
                        .min(CONTROL_CAPACITY);
                    let length = size
                        .saturating_sub(remaining)
                        .min(usize::from(self.control.setup.length));
                    // SAFETY: The controller is done with the buffer.
                    let data = unsafe {
                        let buffer = addr_of!(DMA.control.0);
                        flush(buffer as usize, length);
                        &*buffer
                    };
                    cdc.received(&data[..length]);
                }
                self.control.stage = Stage::WaitStatus;
                if let Some(endpoint) = self.control.status_asked.take() {
                    self.status_stage(endpoint);
                }
            }
            Stage::WaitStatus => {}
        }
    }

    fn not_ready(&mut self, endpoint: usize, status: u32) {
        const DATA: u32 = 1;
        const STATUS: u32 = 2;
        match (status & 3, self.control.stage) {
            (STATUS, Stage::WaitStatus) => self.status_stage(endpoint),
            (STATUS, Stage::Data) => self.control.status_asked = Some(endpoint),
            // The host asks for data in the wrong direction.
            (DATA, Stage::Data) if (endpoint == 1) != self.control.setup.to_host() => self.stall(),
            _ => {}
        }
    }

    fn configure(&mut self, on: bool, cdc: &Cdc) {
        if !self.stop_bulk() {
            return;
        }
        self.core.write(DALEPENA, 0b11);
        if !on {
            return;
        }
        // Transfer resources from 2 on for the other endpoints.
        self.command(0, START_CONFIG | 2 << 16, [0; 3]);
        let packet = cdc.bulk_packet();
        self.packet = packet;
        self.configure_endpoint(OUT, 2, packet, 0, 0);
        self.configure_endpoint(IN, 2, packet, 1, 0);
        self.configure_endpoint(NOTIFY, 3, NOTIFY_PACKET, 2, 8);
        self.core.write(DALEPENA, 0b11 | 1 << OUT | 1 << IN | 1 << NOTIFY);
        self.receive_again();
    }

    fn stop_bulk(&mut self) -> bool {
        let mut stopped = true;
        if let Some(resource) = self.receiving {
            if self.end_transfer(OUT, resource) {
                self.receiving = None;
            } else {
                stopped = false;
            }
        }
        if let Some(resource) = self.sending {
            if self.end_transfer(IN, resource) {
                self.sending = None;
            } else {
                stopped = false;
            }
        }
        if stopped {
            self.received = None;
        }
        stopped
    }

    fn stop_transfers(&mut self) -> bool {
        let mut stopped = true;
        if let Some((endpoint, resource)) = self.control.active {
            if self.end_transfer(endpoint, resource) {
                self.control.active = None;
            } else {
                stopped = false;
            }
        }
        if !self.stop_bulk() {
            stopped = false;
        }
        stopped
    }

    /// The bus was reset or the cable pulled.
    fn reset(&mut self, cdc: &mut Cdc) {
        cdc.bus_reset();
        if self.control.stage != Stage::Setup && !self.stop_transfers() {
            return;
        }
        if self.control.stage == Stage::Setup && !self.stop_bulk() {
            return;
        }
        self.expect_setup();
        self.core.write(DALEPENA, 0b11);
        set(&mut self.core, DCFG, DCFG_ADDRESS, 0);
    }

    fn device_event(&mut self, event: u32, cdc: &mut Cdc) {
        let info = event >> 16 & 0x1ff;
        match event >> 8 & 0xf {
            0 => {
                self.log_detail(format_args!("disconnected"));
                self.reset(cdc);
            }
            1 => {
                self.counters.resets += 1;
                self.log_detail(format_args!("bus reset"));
                self.reset(cdc);
            }
            2 => {
                let speed = self.core.read(DSTS) & 7;
                cdc.high_speed = speed == 0;
                self.log_detail(format_args!("connected at speed {speed}"));
                for endpoint in [0, 1] {
                    // Modify the configuration.
                    let parameters = [
                        u32::from(EP0_PACKET) << 3 | 2 << 30,
                        (endpoint as u32) << 25 | 1 << 8 | 1 << 10,
                        0,
                    ];
                    self.command(endpoint, ENDPOINT_CONFIG, parameters);
                }
            }
            3 => {
                self.links += 1;
                if self.links <= 10 {
                    self.log_detail(format_args!("link state {info:#x}"));
                }
            }
            other => self.log_detail(format_args!("device event {other}")),
        }
    }

    fn endpoint_event(&mut self, event: u32, cdc: &mut Cdc) {
        const COMPLETE: u32 = 1;
        const NOT_READY: u32 = 3;
        let endpoint = (event >> 1 & 0x1f) as usize;
        let status = event >> 12 & 0xf;
        match (event >> 6 & 0xf, endpoint) {
            (COMPLETE, 0 | 1) => self.control_done(endpoint, cdc),
            (NOT_READY, 0 | 1) => self.not_ready(endpoint, status),
            (COMPLETE, OUT) if self.receiving.take().is_some() => {
                // SAFETY: The transfer is done.
                let (remaining, _) = result(unsafe { addr_of!(DMA.receive_trb.0).cast() });
                self.received = Some(RECEIVE_CAPACITY.saturating_sub(remaining));
            }
            (COMPLETE, IN) => self.sending = None,
            _ => {}
        }
    }

    /// Handles what happened on the bus. Returns whether anything did.
    pub fn poll(&mut self, cdc: &mut Cdc) -> bool {
        if self.recovery {
            cdc.bus_reset();
            // A failed attempt returns false, so the caller sleeps for a tick
            // before retrying instead of spinning in the USB thread.
            return self.recover();
        }
        let mut pending = (self.core.read(GEVNTCOUNT) & 0xffff) as usize;
        if pending == 0 {
            return false;
        }
        if pending > EVENTS * 4 {
            self.fail(format_args!("event count {pending}"));
            self.core.write(GEVNTCOUNT, pending as u32);
            return true;
        }
        while pending >= 4 {
            // SAFETY: The controller does not write an event before it is freed.
            let event = unsafe {
                let place = addr_of!(DMA.events).cast::<u32>().add(self.next_event);
                flush(place as usize, 4);
                read_volatile(place)
            };
            self.next_event = (self.next_event + 1) % EVENTS;
            self.core.write(GEVNTCOUNT, 4);
            pending -= 4;
            self.counters.events += 1;
            if event & 1 == 0 {
                self.endpoint_event(event, cdc);
            } else if event >> 1 & 0x7f == 0 {
                self.device_event(event, cdc);
            }
            if self.recovery {
                cdc.bus_reset();
                return false;
            }
        }
        true
    }

    /// The bytes from the PC, until [`Dwc3::receive_again`].
    pub fn received(&self) -> Option<&[u8]> {
        if self.recovery {
            return None;
        }
        let length = self.received?;
        // SAFETY: The controller does not own the buffer until the next transfer.
        unsafe {
            let buffer = addr_of!(DMA.receive.0);
            flush(buffer as usize, length);
            (&*buffer).get(..length)
        }
    }

    pub fn receive_again(&mut self) {
        if self.recovery {
            return;
        }
        self.received = None;
        if self.receiving.is_some() {
            return;
        }
        // SAFETY: No receive transfer is running.
        unsafe {
            let buffer = addr_of!(DMA.receive) as usize;
            flush(buffer, RECEIVE_CAPACITY);
            let trb = addr_of_mut!(DMA.receive_trb.0).cast::<Trb>();
            let control = OWNED | LAST | INTERRUPT | SHORT_INTERRUPT | NORMAL;
            describe(trb, buffer, RECEIVE_CAPACITY, control);
            self.receiving = self.transfer(OUT, trb);
        }
    }

    /// The buffer for [`Dwc3::send`], unless the last bytes are still waiting.
    pub fn send_buffer(&mut self) -> Option<&mut [u8]> {
        if self.recovery || self.sending.is_some() {
            return None;
        }
        // SAFETY: No send transfer is running.
        unsafe { Some(&mut *addr_of_mut!(DMA.send.0)) }
    }

    /// Sends the first `length` bytes of the send buffer.
    pub fn send(&mut self, length: usize) {
        if self.recovery || length == 0 || length > SEND_CAPACITY || self.sending.is_some() {
            return;
        }
        // SAFETY: No send transfer is running.
        unsafe {
            let buffer = addr_of!(DMA.send) as usize;
            flush(buffer, length);
            let trb = addr_of_mut!(DMA.send_trb.0).cast::<Trb>();
            // The PC waits for a short packet before it hands the bytes on.
            if length % usize::from(self.packet) == 0 {
                describe(trb.add(1), buffer, 0, OWNED | LAST | INTERRUPT | NORMAL);
                describe(trb, buffer, length, OWNED | CHAIN | NORMAL);
            } else {
                describe(trb, buffer, length, OWNED | LAST | INTERRUPT | NORMAL);
            }
            self.sending = self.transfer(IN, trb);
        }
    }
}

#[cfg(test)]
mod tests {
    extern crate std;

    use std::collections::BTreeMap;

    use super::*;
    use crate::tab::mock::Bank;

    const MODE: usize = usize::MAX;
    const OK: u32 = 0;
    const ERROR: u32 = 1;
    const TIMEOUT: u32 = 2;
    const STUCK_RESET: u32 = 3;
    const STUCK_RUN: u32 = 4;

    fn is_command(offset: usize, value: u32) -> bool {
        offset >= DEPCMD && (offset - DEPCMD) % 16 == 12 && value & COMMAND_ACTIVE != 0
    }

    fn is_end_transfer(offset: usize, value: u32) -> bool {
        is_command(offset, value) && value & 0xff == END_TRANSFER
    }

    fn react(values: &mut BTreeMap<usize, u32>, offset: usize, value: u32) {
        let mode = values.get(&MODE).copied().unwrap_or(OK);
        if is_end_transfer(offset, value) {
            match mode {
                ERROR => {
                    values.insert(offset, (value & !COMMAND_ACTIVE) | 1 << 12);
                    return;
                }
                TIMEOUT | STUCK_RESET => return,
                _ => {}
            }
        }
        if is_command(offset, value) {
            values.insert(offset, (value & !(COMMAND_ACTIVE | 0xf << 12)) | 7 << 16);
        }
        if offset == DCTL && value & DCTL_SOFT_RESET != 0 && mode != STUCK_RESET {
            values.insert(DCTL, value & !DCTL_SOFT_RESET);
        }
        if offset == DCTL && value & DCTL_RUN != 0 && mode != STUCK_RUN {
            let dsts = values.get(&DSTS).copied().unwrap_or(0) & !DEVCTRLHLT;
            values.insert(DSTS, dsts);
        }
    }

    fn mock_usb(mode: u32) -> Dwc3<Bank> {
        let mut core = Bank::with(&[(GSNPSID, 0x5533 << 16), (DSTS, DEVCTRLHLT)]);
        core.values.insert(MODE, mode);
        core.react = Some(react);
        let mut usb = Dwc3::new(core);
        usb.receiving = Some(7);
        usb.sending = Some(8);
        usb.received = Some(1);
        usb
    }

    #[test]
    fn failures_retain_bulk_and_control_ownership() {
        for mode in [ERROR, TIMEOUT] {
            let mut usb = mock_usb(mode);
            assert!(!usb.stop_bulk());
            assert_eq!(usb.receiving, Some(7));
            assert_eq!(usb.sending, Some(8));
            assert!(usb.recovery);
            assert!(usb.send_buffer().is_none());
            assert!(usb.received().is_none());
            usb.receive_again();
            assert_eq!(usb.receiving, Some(7));

            let mut control = mock_usb(mode);
            control.control.active = Some((0, 9));
            control.stall();
            assert_eq!(control.control.active, Some((0, 9)));
            assert!(control.recovery);
        }
    }

    #[test]
    fn recovery_retries_reset_and_restarts_without_old_dma_ownership() {
        let mut usb = mock_usb(ERROR);
        assert!(!usb.stop_bulk());
        usb.core.values.insert(MODE, STUCK_RESET);
        PAUSES.store(0, core::sync::atomic::Ordering::Relaxed);
        let mut cdc = Cdc::new();
        assert!(!usb.poll(&mut cdc));
        assert!(PAUSES.load(core::sync::atomic::Ordering::Relaxed) > 0);
        assert!(usb.recovery);
        assert_eq!(usb.receiving, Some(7));
        assert_eq!(usb.sending, Some(8));
        usb.core.values.insert(MODE, STUCK_RUN);
        assert!(!usb.poll(&mut cdc));
        assert!(usb.recovery);
        assert!(usb.control.active.is_some());
        assert_eq!(usb.receiving, None);
        assert_eq!(usb.sending, None);

        usb.core.writes.clear();
        usb.core.values.insert(MODE, OK);
        assert!(usb.poll(&mut cdc));
        assert!(!usb.recovery);
        assert_eq!(usb.receiving, None);
        assert_eq!(usb.sending, None);
        assert!(usb.control.active.is_some());
        let writes = &usb.core.writes;
        let run_off = writes.iter().position(|&(o, v)| o == DCTL && v & DCTL_RUN == 0).unwrap();
        let soft_reset = writes.iter().position(|&(o, v)| o == DCTL && v & DCTL_SOFT_RESET != 0).unwrap();
        let events = writes.iter().position(|&(o, _)| o == GEVNTADRLO).unwrap();
        let start = writes.iter().position(|&(o, v)| o == DEPCMD + 0xc && v & 0xff == START_CONFIG).unwrap();
        let run_on = writes.iter().position(|&(o, v)| o == DCTL && v & DCTL_RUN != 0).unwrap();
        assert!(run_off < soft_reset && soft_reset < events && events < start && start < run_on);
        assert!(usb.send_buffer().is_some());
    }

    #[test]
    fn shutdown_reports_whether_the_soft_reset_completed() {
        for (mode, stopped) in [(OK, true), (STUCK_RESET, false)] {
            let mut core = Bank::default();
            core.values.insert(MODE, mode);
            core.react = Some(react);
            assert_eq!(stop_controller(core), stopped);
        }
    }
}
