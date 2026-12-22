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
    use core::ptr::{addr_of, addr_of_mut, write_volatile};

    use mantos_arm_smoke::{
        board,
        card::DiscoveredCard,
        native_card::{self, LogConfig, NativeLog, Report, Stage},
    };

    const LOG_CONFIG: LogConfig = LogConfig(include_bytes!(env!("MANTOS_LOG_CONFIG")));
    const RESULT_PASSED: u32 = 0x600d_0000;

    extern "C" {
        static __stack_top: u8;
    }

    #[no_mangle]
    pub static mut MANTOS_DTB: usize = 0;
    /// Zero while running, `RESULT_PASSED`, or the failed [`Stage`].
    #[no_mangle]
    pub static mut NATIVE_LOG_RESULT: u32 = 0;
    #[cfg(feature = "native-log-write")]
    fn finish(mut log: NativeLog, card: &DiscoveredCard, started: u32) -> Result<(), Stage> {
        let elapsed = u64::from(board::now().wrapping_sub(started));
        let record =
            mantos_core::log::Record::new(LOG_CONFIG.run_id(), 0, 10, elapsed, 0, "native-log append")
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
        let (log, card) = native_card::open(dtb, addr_of!(__stack_top) as u64, &LOG_CONFIG)?;
        finish(log, &card, started)
    }

    #[no_mangle]
    pub extern "C" fn mantos_arm_entry(dtb: usize) -> ! {
        unsafe {
            write_volatile(addr_of_mut!(MANTOS_DTB), dtb);
            let report = Report::start();
            let failed = run(dtb).err().map_or(0, |stage| stage as u32);
            let result = if failed == 0 { RESULT_PASSED } else { failed };
            write_volatile(addr_of_mut!(NATIVE_LOG_RESULT), result);
            board::drain();
            report.finish(failed)
        }
    }

    #[panic_handler]
    fn panic(_: &core::panic::PanicInfo) -> ! {
        loop {}
    }
}
