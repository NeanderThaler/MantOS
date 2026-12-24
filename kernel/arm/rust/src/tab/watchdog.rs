//! The watchdog, and resets through the power management unit (PMU).
//!
//! Assumption: the watchdog's input clock is 66 MHz. With the divider of 128 the
//! counter runs at 515625 Hz divided by a prescaler of 1 to 256, so its 16 bits
//! last up to 32 seconds. A slower clock than assumed makes timeouts longer.
//!
//! Before every reset, and when the watchdog is armed, the two words which
//! Samsung's bootloader reads are set, so that the next boot is a normal one.
//! That only holds for a software reset: after a watchdog reset the bootloader
//! starts the recovery partition again, so the entry code must restart through
//! software then.

use super::Registers;

pub const WATCHDOG_BASE: usize = 0x101d_0000;
pub const PMU_BASE: usize = 0x1004_0000;
pub const CLOCK_HZ: u32 = 66_000_000;
pub const MAX_TIMEOUT_SECONDS: u32 = 32;

const WTCON: usize = 0x00;
const WTDAT: usize = 0x04;
const WTCNT: usize = 0x08;

const WTCON_RESET: u32 = 1 << 0;
const WTCON_DIVIDE_128: u32 = 3 << 3;
const WTCON_ENABLE: u32 = 1 << 5;
const WTCON_PRESCALER_SHIFT: u32 = 8;

const SWRESET: usize = 0x0400;
const AUTOMATIC_WDT_RESET_DISABLE: usize = 0x0408;
const MASK_WDT_RESET_REQUEST: usize = 0x040c;
const INFORM2: usize = 0x0808;
const INFORM3: usize = 0x080c;

const WATCHDOG_BIT: u32 = 1 << 0;
const INFORM2_NO_CHARGING_SCREEN: u32 = 0x1234_5678;
const INFORM3_NORMAL_BOOT: u32 = 0x1234_5670;

/// The timeout is zero or above [`MAX_TIMEOUT_SECONDS`].
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct InvalidTimeout;

pub struct Watchdog<W, P> {
    watchdog: W,
    pmu: P,
    /// Zero while not armed.
    count: u32,
}

impl<W: Registers, P: Registers> Watchdog<W, P> {
    /// Nothing is touched. A watchdog which the bootloader started keeps running.
    pub fn new(watchdog: W, pmu: P) -> Self {
        Self {
            watchdog,
            pmu,
            count: 0,
        }
    }

    pub fn disable(&mut self) {
        self.watchdog.write(WTCON, 0);
        self.watchdog.sync();
        self.count = 0;
    }

    /// Resets the machine unless [`Watchdog::feed`] is called in time.
    pub fn arm(&mut self, seconds: u32) -> Result<(), InvalidTimeout> {
        if seconds == 0 || seconds > MAX_TIMEOUT_SECONDS {
            return Err(InvalidTimeout);
        }
        let total = seconds * (CLOCK_HZ / 128);
        let prescaler = total.div_ceil(0xffff);
        self.count = total.div_ceil(prescaler);

        self.watchdog.write(WTCON, 0);
        self.mark_normal_boot();
        for register in [AUTOMATIC_WDT_RESET_DISABLE, MASK_WDT_RESET_REQUEST] {
            let value = self.pmu.read(register);
            self.pmu.write(register, value & !WATCHDOG_BIT);
        }
        self.pmu.sync();
        self.watchdog.write(WTDAT, self.count);
        self.watchdog.write(WTCNT, self.count);
        self.watchdog.write(
            WTCON,
            (prescaler - 1) << WTCON_PRESCALER_SHIFT
                | WTCON_DIVIDE_128
                | WTCON_ENABLE
                | WTCON_RESET,
        );
        self.watchdog.sync();
        Ok(())
    }

    /// Starts the timeout anew. Does nothing while not armed.
    pub fn feed(&mut self) {
        if self.count != 0 {
            self.watchdog.write(WTCNT, self.count);
        }
    }

    /// Restarts the machine now. Clean caches of data which must survive first;
    /// [`super::ram_console::RamConsole`] already does.
    pub fn reset(&mut self) -> ! {
        self.request_reset();
        loop {
            core::hint::spin_loop();
        }
    }

    fn request_reset(&mut self) {
        self.mark_normal_boot();
        self.pmu.write(SWRESET, 1);
        self.pmu.sync();
    }

    fn mark_normal_boot(&mut self) {
        self.pmu.write(INFORM2, INFORM2_NO_CHARGING_SCREEN);
        self.pmu.write(INFORM3, INFORM3_NORMAL_BOOT);
        self.pmu.sync();
    }
}

#[cfg(test)]
mod tests {
    use super::super::mock::Bank;
    use super::*;

    fn watchdog() -> Watchdog<Bank, Bank> {
        let pmu = Bank::with(&[
            (AUTOMATIC_WDT_RESET_DISABLE, 0x0010_0001),
            (MASK_WDT_RESET_REQUEST, 0x0010_0001),
        ]);
        Watchdog::new(Bank::default(), pmu)
    }

    /// The time which the written count and prescaler last, in milliseconds.
    fn timeout(watchdog: &Watchdog<Bank, Bank>) -> u64 {
        let prescaler = u64::from(watchdog.watchdog.value(WTCON) >> 8 & 0xff) + 1;
        let count = u64::from(watchdog.watchdog.value(WTCNT));
        assert!(count <= 0xffff);
        count * prescaler * 128 * 1000 / u64::from(CLOCK_HZ)
    }

    #[test]
    fn arms_for_the_requested_time_and_unmasks_only_its_reset() {
        let mut watchdog = watchdog();
        for seconds in [1, 7, MAX_TIMEOUT_SECONDS] {
            watchdog.arm(seconds).unwrap();
            assert_eq!(timeout(&watchdog), u64::from(seconds) * 1000);
        }
        assert_eq!(watchdog.pmu.value(AUTOMATIC_WDT_RESET_DISABLE), 0x0010_0000);
        assert_eq!(watchdog.pmu.value(MASK_WDT_RESET_REQUEST), 0x0010_0000);
        assert_eq!(watchdog.pmu.value(INFORM3), INFORM3_NORMAL_BOOT);
        // Stopped while it is set up, started by the last write.
        assert_eq!(watchdog.watchdog.writes[0], (WTCON, 0));
        let last = *watchdog.watchdog.writes.last().unwrap();
        assert_eq!((last.0, last.1 & 0xff), (WTCON, 0x39));
    }

    #[test]
    fn feeds_only_while_armed() {
        let mut watchdog = watchdog();
        watchdog.feed();
        assert_eq!(watchdog.arm(0), Err(InvalidTimeout));
        assert_eq!(watchdog.arm(MAX_TIMEOUT_SECONDS + 1), Err(InvalidTimeout));
        assert!(watchdog.watchdog.writes.is_empty());
        watchdog.arm(5).unwrap();
        let count = watchdog.watchdog.value(WTDAT);
        watchdog.watchdog.writes.clear();
        watchdog.feed();
        assert_eq!(watchdog.watchdog.writes, [(WTCNT, count)]);
        watchdog.disable();
        watchdog.watchdog.writes.clear();
        watchdog.feed();
        assert!(watchdog.watchdog.writes.is_empty());
    }

    #[test]
    fn a_reset_selects_a_normal_boot_first() {
        let mut watchdog = watchdog();
        watchdog.request_reset();
        assert_eq!(
            watchdog.pmu.writes,
            [(INFORM2, 0x1234_5678), (INFORM3, 0x1234_5670), (SWRESET, 1)]
        );
    }
}
