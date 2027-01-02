//! The board side of the verified SD log, shared by the trial images.
//!
//! Selects the SD pins, starts the controller and card, and opens the verified
//! log or selects a stable kernel set from FAT32 p3. It never grants writes.

use core::ptr::{addr_of_mut, read_volatile, write_volatile};
use core::sync::atomic::{AtomicBool, Ordering};

use crate::{
    board, boot_selection,
    card::{CardDiscovery, CardTransport, DiscoveredCard, Response, SettleState, TransportError},
    mmio::{Mmio, SD_HOST_WINDOW_SIZE},
    sdhost::{RegisterIo, SdHost, SdHostCardTransport},
};
#[cfg(not(feature = "sd-modules"))]
use crate::{
    native_log::{open_verified, ExpectedLog, NativeLogError},
    preallocated_log::PreallocatedLog,
};
use mantos_core::kernel_sets::{SetError, SetInfo};
use mantos_core::kernel_state::Selection;

const GPIO_BASE: usize = 0x2020_0000;
const GPFSEL1: *mut u32 = (GPIO_BASE + 0x04) as *mut u32;
const GPFSEL4: *mut u32 = (GPIO_BASE + 0x10) as *mut u32;
const GPFSEL5: *mut u32 = (GPIO_BASE + 0x14) as *mut u32;
const GPSET0: *mut u32 = (GPIO_BASE + 0x1c) as *mut u32;
const GPSET1: *mut u32 = (GPIO_BASE + 0x20) as *mut u32;
const GPCLR0: *mut u32 = (GPIO_BASE + 0x28) as *mut u32;
const GPCLR1: *mut u32 = (GPIO_BASE + 0x2c) as *mut u32;
const ACT: u32 = 1 << (47 - 32);
const EXTERNAL_LED: u32 = 1 << 13;
const PM_RSTC: *mut u32 = 0x2010_001c as *mut u32;
const PM_WDOG: *mut u32 = 0x2010_0024 as *mut u32;
const PM_PASSWORD: u32 = 0x5a00_0000;
const PM_FULL_RESET: u32 = 0x20;
const WATCHDOG_SECONDS: u32 = 12;

const IDENTIFICATION_DIVIDER: u32 = 623;
const SETTLE_MICROS: u32 = 20_000;
/// The register interface has a clock, so poll counts are never consulted.
const UNUSED_POLL_COUNT: usize = 0;
#[cfg(not(feature = "sd-modules"))]
const PARTITION_INDEX: usize = 2;
#[cfg(not(feature = "sd-modules"))]
const LOG_NAME: &str = "/MANTOS.LOG";

/// Microseconds from entry to the latest refresh by [`Report`].
#[no_mangle]
pub static mut NATIVE_LOG_LAST_FEED: u32 = 0;
static RESTART_REQUESTED: AtomicBool = AtomicBool::new(false);

pub fn restart_requested() -> bool {
    RESTART_REQUESTED.load(Ordering::Relaxed)
}

/// Stops future refreshes without extending the watchdog's current deadline.
pub fn request_restart() {
    RESTART_REQUESTED.store(true, Ordering::Relaxed);
}

/// Selects a stable kernel set from FAT32 p3 without granting SD write access.
pub fn select_stable<T: RegisterIo>(
    host: SdHost<T>,
    selection: Selection,
) -> Result<(&'static str, SetInfo), SetError> {
    boot_selection::select_stable_p3(host, selection)
}

/// Requests a reset with the watchdog's existing countdown. No new deadline
/// is written, so this cannot extend the time left on a hung kernel.
#[no_mangle]
#[inline(never)]
pub unsafe extern "C" fn native_log_reset_watchdog() {
    let control = read_volatile(PM_RSTC) & 0x00ff_ffcf;
    write_volatile(PM_RSTC, PM_PASSWORD | control | PM_FULL_RESET);
    board::drain();
}

/// The step that failed, also the number of LED flashes that reports it.
#[derive(Clone, Copy)]
pub enum Stage {
    Board = 1,
    Controller = 2,
    Card = 3,
    Log = 4,
    Marker = 5,
    Write = 6,
}

#[cfg(not(feature = "sd-modules"))]
pub type NativeLog = PreallocatedLog<SdHost<Mmio>>;

#[cfg(not(feature = "sd-modules"))]
/// Big-endian run ID, first log LBA, slot count and marker run ID.
pub struct LogConfig(pub &'static [u8; 16]);

#[cfg(not(feature = "sd-modules"))]
impl LogConfig {
    fn word(&self, index: usize) -> u32 {
        let at = index * 4;
        u32::from_be_bytes([self.0[at], self.0[at + 1], self.0[at + 2], self.0[at + 3]])
    }

    pub fn run_id(&self) -> u32 {
        self.word(0)
    }

    fn expected(&self) -> ExpectedLog {
        ExpectedLog {
            first_lba: self.word(1).into(),
            slot_count: self.word(2).into(),
            marker_run_id: self.word(3),
        }
    }
}

/// Owns the command transport while card discovery borrows the initialized
/// host's MMIO window. Settling is polled against the system timer rather
/// than hidden in a blocking callback.
struct NativeTransport<'a> {
    inner: SdHostCardTransport<&'a mut Mmio>,
    settling: Option<(SettleState, u32)>,
}

impl CardTransport for NativeTransport<'_> {
    fn try_command(
        &mut self,
        command: u8,
        argument: u32,
    ) -> Result<Option<Response>, TransportError> {
        self.inner.try_command(command, argument)
    }

    fn try_settle(&mut self, state: SettleState) -> Result<bool, TransportError> {
        let started = match self.settling {
            Some((current, started)) if current == state => started,
            _ => {
                self.settling = Some((state, board::now()));
                return Ok(false);
            }
        };
        if board::now().wrapping_sub(started) >= SETTLE_MICROS {
            self.settling = None;
            Ok(true)
        } else {
            Ok(false)
        }
    }

    fn micros(&mut self) -> Option<u32> {
        Some(board::now())
    }
}

fn delay_us(duration: u32) {
    let start = board::now();
    while board::now().wrapping_sub(start) < duration {}
}

/// Restarts the countdown with the same registers as the assembly entry.
/// The emulator check replaces this function: QEMU resets at once.
#[no_mangle]
#[inline(never)]
pub unsafe extern "C" fn native_log_feed_watchdog() {
    if restart_requested() {
        return;
    }
    board::drain();
    write_volatile(PM_WDOG, PM_PASSWORD | (WATCHDOG_SECONDS << 16));
    let control = read_volatile(PM_RSTC) & 0x00ff_ffcf;
    write_volatile(PM_RSTC, PM_PASSWORD | control | PM_FULL_RESET);
    board::drain();
}

/// Routes GPIO48--53 to the SD host. ALT0 is value 4 in each three-bit
/// field: 48 and 49 are the top of GPFSEL4, 50--53 the bottom of GPFSEL5.
unsafe fn select_sd_pins() {
    board::drain();
    write_volatile(
        GPFSEL4,
        (read_volatile(GPFSEL4) & !(0o77 << 24)) | (0o44 << 24),
    );
    write_volatile(GPFSEL5, (read_volatile(GPFSEL5) & !0o7777) | 0o4444);
    board::drain();
}

unsafe fn validate_device_tree(dtb: usize, image_end: u64) -> Result<(), Stage> {
    board::check_tree_with_image_end(dtb, image_end).map_err(|_| Stage::Board)?;
    let header = core::slice::from_raw_parts(dtb as *const u8, 40);
    let size = u32::from_be_bytes([header[4], header[5], header[6], header[7]]) as usize;
    let tree = core::slice::from_raw_parts(dtb as *const u8, size);
    let device = board::validate_sdhost_dt(tree).map_err(|_| Stage::Board)?;
    if device.cpu_base != 0x2020_2000 || device.register_size < SD_HOST_WINDOW_SIZE {
        return Err(Stage::Board);
    }
    Ok(())
}

fn select_card(host: &mut SdHost<Mmio>) -> Result<DiscoveredCard, Stage> {
    host.initialize_with_settle(|| delay_us(SETTLE_MICROS))
        .map_err(|_| Stage::Controller)?;
    // 250 MHz / 400 kHz = 625; SDCDIV stores divider - 2.
    host.set_clock_divider(IDENTIFICATION_DIVIDER)
        .map_err(|_| Stage::Controller)?;
    board::drain();

    let transport = NativeTransport {
        inner: SdHostCardTransport::new(host.io_mut(), UNUSED_POLL_COUNT),
        settling: None,
    };
    let card = CardDiscovery::new(transport, UNUSED_POLL_COUNT)
        .discover()
        .map_err(|_| Stage::Card)?;
    host.configure_from_card(&card).map_err(|_| Stage::Card)?;
    board::drain();
    Ok(card)
}

/// Shows the outcome on both LEDs, and in how long the board stays up.
pub struct Report {
    entered: u32,
    /// The watchdog is refreshed until this long after entry.
    release_after: u32,
}

impl Report {
    /// # Safety
    /// Call once at entry, with the system timer running.
    pub unsafe fn start() -> Self {
        write_volatile(GPCLR0, EXTERNAL_LED);
        write_volatile(GPCLR1, ACT);
        write_volatile(GPFSEL1, (read_volatile(GPFSEL1) & !(7 << 9)) | (1 << 9));
        write_volatile(GPFSEL4, (read_volatile(GPFSEL4) & !(7 << 21)) | (1 << 21));
        let report = Self {
            entered: board::now(),
            release_after: 0,
        };
        report.light(false, 500_000);
        report.light(true, 1_500_000);
        report.light(false, 1_000_000);
        report
    }

    unsafe fn light(&self, on: bool, duration: u32) {
        let elapsed = board::now().wrapping_sub(self.entered);
        if elapsed < self.release_after {
            native_log_feed_watchdog();
            write_volatile(addr_of_mut!(NATIVE_LOG_LAST_FEED), elapsed);
        }
        write_volatile(if on { GPSET0 } else { GPCLR0 }, EXTERNAL_LED);
        write_volatile(if on { GPSET1 } else { GPCLR1 }, ACT);
        delay_us(duration);
    }

    /// Never returns. The board resets 60 seconds after entry if the trial
    /// passed (stage zero), plus 30 for each failed stage number. A hang
    /// before this point resets when the armed watchdog expires.
    ///
    /// # Safety
    /// Everything else on the board must be finished.
    pub unsafe fn finish(mut self, stage: u32) -> ! {
        self.release_after = (60 + 30 * stage - WATCHDOG_SECONDS) * 1_000_000;
        loop {
            if stage == 0 {
                self.light(true, 1_000_000);
                continue;
            }
            for _ in 0..stage {
                self.light(true, 300_000);
                self.light(false, 300_000);
            }
            self.light(false, 1_200_000);
        }
    }
}

/// The clock which the SD host divides. If the firmware does not tell, the
/// highest which the Pi 1 uses, so that the card never gets a faster clock
/// than intended.
///
/// # Safety
/// Only at boot, while nothing else uses the mailbox.
pub unsafe fn core_clock() -> u32 {
    const CLOCK_RATE: u32 = 0x0003_0002;
    const CORE: u32 = 4;
    let rate = board::mailbox_bus()
        .and_then(|bus| board::property(CLOCK_RATE, [CORE, 0], bus, 1_000_000).0.ok());
    match rate {
        Some([CORE, hz]) if (100_000_000..=600_000_000).contains(&hz) => {
            let _ = core::fmt::Write::write_fmt(
                &mut crate::console::Console,
                format_args!("sd: core clock {hz} Hz\n"),
            );
            hz
        }
        _ => {
            crate::console::write(b"sd: core clock unknown, taking 400 MHz\n");
            400_000_000
        }
    }
}

/// # Safety
/// Call once at boot, with the MMU and D-cache off as the firmware leaves them
/// and no other user of the SD host. `image_end` is the linker's stack top.
pub unsafe fn initialize(
    dtb: usize,
    image_end: u64,
) -> Result<(SdHost<Mmio>, DiscoveredCard), Stage> {
    validate_device_tree(dtb, image_end)?;
    select_sd_pins();
    let mmio = Mmio::sd_host().map_err(|_| Stage::Controller)?;
    let mut host = SdHost::new(mmio, 1, true, UNUSED_POLL_COUNT);
    let card = select_card(&mut host)?;
    Ok((host, card))
}

#[cfg(not(feature = "sd-modules"))]
/// # Safety
/// Call once at boot, with the MMU and D-cache off as the firmware leaves them
/// and no other user of the SD host. `image_end` is the linker's stack top.
pub unsafe fn open(
    dtb: usize,
    image_end: u64,
    config: &LogConfig,
) -> Result<(NativeLog, DiscoveredCard), Stage> {
    let (host, card) = initialize(dtb, image_end)?;
    let log =
        open_verified(host, PARTITION_INDEX, LOG_NAME, config.expected()).map_err(|error| {
            match error {
                NativeLogError::MarkerMismatch => Stage::Marker,
                _ => Stage::Log,
            }
        })?;
    Ok((log, card))
}
