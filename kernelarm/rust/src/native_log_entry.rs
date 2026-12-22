//! Native SD log trial. The default image only reads the card. The write image
//! (`native-log-write`) appends one record, and can write to that sector only.
//!
//! Memory does not survive the reset, so the outcome is shown twice. The green
//! ACT LED and an LED on GPIO13 give one long flash when Rust starts, then steady
//! light (passed) or groups of flashes that count the failed [`Stage`]. The time
//! until the reset carries the same result for anyone measuring from the network.
#![cfg_attr(not(test), no_std)]
#![cfg_attr(not(test), no_main)]

#[cfg(target_arch = "arm")]
mod firmware {
    use core::ptr::{addr_of, addr_of_mut, read_volatile, write_volatile};

    use mantos_arm_smoke::{
        board,
        card::{
            CardDiscovery, CardTransport, DiscoveredCard, Response, SettleState, TransportError,
        },
        mmio::{Mmio, SD_HOST_WINDOW_SIZE},
        native_log::{open_verified, ExpectedLog, NativeLogError},
        preallocated_log::PreallocatedLog,
        sdhost::{SdHost, SdHostCardTransport},
    };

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
    const PARTITION_INDEX: usize = 2;
    const LOG_NAME: &str = "/MANTOS.LOG";
    /// Big-endian run ID, first log LBA, slot count and marker run ID.
    const LOG_CONFIG: &[u8; 16] = include_bytes!(env!("MANTOS_LOG_CONFIG"));

    const RESULT_PASSED: u32 = 0x600d_0000;

    /// The number of LED flashes that reports a failure.
    #[derive(Clone, Copy)]
    enum Stage {
        Board = 1,
        Controller = 2,
        Card = 3,
        Log = 4,
        Marker = 5,
        #[cfg(feature = "native-log-write")]
        Write = 6,
    }

    type NativeLog<'a> = PreallocatedLog<SdHost<&'a mut Mmio>>;

    extern "C" {
        static __stack_top: u8;
    }

    #[no_mangle]
    pub static mut MANTOS_DTB: usize = 0;
    /// Zero while running, `RESULT_PASSED`, or the failed [`Stage`].
    #[no_mangle]
    pub static mut NATIVE_LOG_RESULT: u32 = 0;
    /// Microseconds from entry to the latest watchdog refresh.
    #[no_mangle]
    pub static mut NATIVE_LOG_LAST_FEED: u32 = 0;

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

    /// Shows the outcome on both LEDs, and in how long the board stays up.
    struct Report {
        entered: u32,
        /// The watchdog is refreshed until this long after entry.
        release_after: u32,
    }

    impl Report {
        unsafe fn start() -> Self {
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
        /// passed, plus 30 for each failed stage number. A hang before this
        /// point resets after the 12 seconds set by the assembly entry.
        unsafe fn finish(mut self, failure: Option<Stage>) -> ! {
            let stage = failure.map_or(0, |stage| stage as u32);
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

    /// Restarts the countdown with the same registers as the assembly entry.
    /// The emulator check replaces this function: QEMU resets at once.
    #[no_mangle]
    #[inline(never)]
    unsafe extern "C" fn native_log_feed_watchdog() {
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

    unsafe fn validate_device_tree(dtb: usize) -> Result<(), Stage> {
        let image_end = addr_of!(__stack_top) as u64;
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

    fn config_word(index: usize) -> u32 {
        let at = index * 4;
        u32::from_be_bytes([
            LOG_CONFIG[at],
            LOG_CONFIG[at + 1],
            LOG_CONFIG[at + 2],
            LOG_CONFIG[at + 3],
        ])
    }

    fn select_card(host: &mut SdHost<&mut Mmio>) -> Result<DiscoveredCard, Stage> {
        host.initialize_with_settle(|| delay_us(SETTLE_MICROS))
            .map_err(|_| Stage::Controller)?;
        // 250 MHz / 400 kHz = 625; SDCDIV stores divider - 2.
        host.set_clock_divider(IDENTIFICATION_DIVIDER)
            .map_err(|_| Stage::Controller)?;
        board::drain();

        let transport = NativeTransport {
            inner: SdHostCardTransport::new(&mut **host.io_mut(), UNUSED_POLL_COUNT),
            settling: None,
        };
        let card = CardDiscovery::new(transport, UNUSED_POLL_COUNT)
            .discover()
            .map_err(|_| Stage::Card)?;
        host.configure_from_card(&card).map_err(|_| Stage::Card)?;
        board::drain();
        Ok(card)
    }

    #[cfg(feature = "native-log-write")]
    fn finish(mut log: NativeLog, card: &DiscoveredCard, started: u32) -> Result<(), Stage> {
        let elapsed = u64::from(board::now().wrapping_sub(started));
        let record =
            mantos_core::log::Record::new(config_word(0), 0, 10, elapsed, 0, "native-log append")
                .map_err(|_| Stage::Write)?;
        mantos_arm_smoke::native_log::allow_next_append(&mut log, card.rca)
            .map_err(|_| Stage::Write)?;
        log.append(record).map_err(|_| Stage::Write)?;
        board::drain();
        Ok(())
    }

    #[cfg(not(feature = "native-log-write"))]
    fn finish(_: NativeLog, _: &DiscoveredCard, _: u32) -> Result<(), Stage> {
        Ok(())
    }

    unsafe fn run(dtb: usize) -> Result<(), Stage> {
        let started = board::now();
        validate_device_tree(dtb)?;
        select_sd_pins();

        // The firmware enters with the MMU and D-cache off. The dedicated boot
        // image owns the peripheral window for its entire lifetime.
        let mut mmio = Mmio::sd_host().map_err(|_| Stage::Controller)?;
        let mut host = SdHost::new(&mut mmio, 1, true, UNUSED_POLL_COUNT);
        let card = select_card(&mut host)?;
        let expected = ExpectedLog {
            first_lba: config_word(1).into(),
            slot_count: config_word(2).into(),
            marker_run_id: config_word(3),
        };
        let log = open_verified(host, PARTITION_INDEX, LOG_NAME, expected).map_err(|error| {
            match error {
                NativeLogError::MarkerMismatch => Stage::Marker,
                _ => Stage::Log,
            }
        })?;
        finish(log, &card, started)
    }

    #[no_mangle]
    pub extern "C" fn mantos_arm_entry(dtb: usize) -> ! {
        unsafe {
            write_volatile(addr_of_mut!(MANTOS_DTB), dtb);
            let report = Report::start();
            let failure = run(dtb).err();
            let result = failure.map_or(RESULT_PASSED, |stage| stage as u32);
            write_volatile(addr_of_mut!(NATIVE_LOG_RESULT), result);
            board::drain();
            report.finish(failure)
        }
    }

    #[panic_handler]
    fn panic(_: &core::panic::PanicInfo) -> ! {
        loop {}
    }
}
