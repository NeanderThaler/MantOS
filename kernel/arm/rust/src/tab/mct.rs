//! The Exynos multi-core timer (MCT), clocked by the 24 MHz crystal.
//!
//! The 64-bit global counter gives the time and local timer 0 the 100 Hz tick.
//! The tick is taken from the local timer because its interrupt is wired to the
//! GIC directly, while the global comparators go through Samsung's interrupt
//! combiner. The ARM generic timer is not used: on this chip its counter
//! depends on the MCT, and the firmware need not have set its frequency.

#[cfg(any(test, all(target_arch = "arm", feature = "tab")))]
use super::gic::Gic;
use super::Registers;

pub const BASE: usize = 0x101c_0000;
pub const CLOCK_HZ: u32 = 24_000_000;
pub const TICK_HZ: u32 = 100;
/// GIC interrupt ID of local timer 0: shared interrupt 120 of the device tree.
pub const TICK_INTERRUPT: u32 = 32 + 120;

const G_CNT_L: usize = 0x100;
const G_CNT_U: usize = 0x104;
const G_TCON: usize = 0x240;
const G_WSTAT: usize = 0x24c;
const L0_TCNTB: usize = 0x300;
const L0_ICNTB: usize = 0x308;
const L0_TCON: usize = 0x320;
const L0_INT_CSTAT: usize = 0x330;
const L0_INT_ENB: usize = 0x334;
const L0_WSTAT: usize = 0x340;

const G_TCON_START: u32 = 1 << 8;
const G_WSTAT_TCON: u32 = 1 << 16;
const L_TCON_START: u32 = 1 << 0;
const L_TCON_INTERRUPT_START: u32 = 1 << 1;
const L_TCON_INTERVAL: u32 = 1 << 2;
const L_WSTAT_TCNTB: u32 = 1 << 0;
const L_WSTAT_ICNTB: u32 = 1 << 1;
const L_WSTAT_TCON: u32 = 1 << 3;
const L_ICNTB_UPDATE: u32 = 1 << 31;

/// The local timer counts once in this many clocks, plus one.
const TICK_COUNT: u32 = 1;
const TICK_INTERVAL: u32 = CLOCK_HZ / (TICK_COUNT + 1) / TICK_HZ;
const WRITE_POLLS: u32 = 1_000_000;

/// Starts the tick and enables its interrupt only after the timer accepted it.
#[cfg(any(test, all(target_arch = "arm", feature = "tab")))]
pub(crate) fn start_and_enable<D, G, C>(
    timer: &mut Mct<D>,
    controller: Option<&mut Gic<G, C>>,
) -> Result<bool, Timeout>
where
    D: Registers,
    G: Registers,
    C: Registers,
{
    timer.start()?;
    Ok(controller.is_some_and(|controller| controller.enable(TICK_INTERRUPT)))
}

/// The timer did not accept a write.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Timeout;

pub struct Mct<R> {
    registers: R,
}

impl<R: Registers> Mct<R> {
    pub fn new(registers: R) -> Self {
        Self { registers }
    }

    /// Starts the global counter unless it already runs.
    pub fn start_counter(&mut self) -> Result<(), Timeout> {
        let control = self.registers.read(G_TCON);
        if control & G_TCON_START == 0 {
            self.write_and_wait(G_TCON, control | G_TCON_START, G_WSTAT, G_WSTAT_TCON)?;
        }
        Ok(())
    }

    /// Starts the global counter, unless it already runs, and the periodic tick
    /// of the first core. Also enable [`TICK_INTERRUPT`] in the GIC.
    pub fn start(&mut self) -> Result<(), Timeout> {
        self.start_counter()?;
        self.stop()?;
        self.write_and_wait(L0_TCNTB, TICK_COUNT, L0_WSTAT, L_WSTAT_TCNTB)?;
        self.write_and_wait(
            L0_ICNTB,
            L_ICNTB_UPDATE | TICK_INTERVAL,
            L0_WSTAT,
            L_WSTAT_ICNTB,
        )?;
        self.registers.write(L0_INT_ENB, 1);
        let control =
            self.registers.read(L0_TCON) | L_TCON_START | L_TCON_INTERRUPT_START | L_TCON_INTERVAL;
        self.write_and_wait(L0_TCON, control, L0_WSTAT, L_WSTAT_TCON)
    }

    /// Stops the tick. The global counter goes on.
    pub fn stop(&mut self) -> Result<(), Timeout> {
        let control = self.registers.read(L0_TCON);
        if control & (L_TCON_START | L_TCON_INTERRUPT_START) != 0 {
            let stopped = control & !(L_TCON_START | L_TCON_INTERRUPT_START);
            self.write_and_wait(L0_TCON, stopped, L0_WSTAT, L_WSTAT_TCON)?;
        }
        self.registers.write(L0_INT_ENB, 0);
        self.acknowledge();
        Ok(())
    }

    /// Withdraws the interrupt request. Returns `false` if there was none.
    pub fn acknowledge(&mut self) -> bool {
        let pending = self.registers.read(L0_INT_CSTAT) & 1 != 0;
        if pending {
            self.registers.write(L0_INT_CSTAT, 1);
            self.registers.sync();
        }
        pending
    }

    /// The global counter, in steps of 1/24 microsecond.
    pub fn counter(&self) -> u64 {
        let mut upper = self.registers.read(G_CNT_U);
        loop {
            let lower = self.registers.read(G_CNT_L);
            let again = self.registers.read(G_CNT_U);
            if again == upper {
                return u64::from(upper) << 32 | u64::from(lower);
            }
            upper = again;
        }
    }

    /// Microseconds since the counter started, which was before the kernel did.
    pub fn micros(&self) -> u64 {
        self.counter() / u64::from(CLOCK_HZ / 1_000_000)
    }

    /// Periods of the tick since the counter started. Lost interrupts are not lost here.
    pub fn ticks(&self) -> u64 {
        self.counter() / u64::from(CLOCK_HZ / TICK_HZ)
    }

    fn write_and_wait(
        &mut self,
        register: usize,
        value: u32,
        status: usize,
        bit: u32,
    ) -> Result<(), Timeout> {
        self.registers.write(register, value);
        for _ in 0..WRITE_POLLS {
            if self.registers.read(status) & bit != 0 {
                self.registers.write(status, bit);
                return Ok(());
            }
            core::hint::spin_loop();
        }
        Err(Timeout)
    }
}

#[cfg(test)]
mod tests {
    extern crate std;

    use std::collections::{BTreeMap, VecDeque};
    use std::vec::Vec;

    use super::super::mock::Bank;
    use super::*;

    /// Reports every write as done and clears status bits written with one.
    fn timer(values: &mut BTreeMap<usize, u32>, offset: usize, _: u32) {
        let (status, bit) = match offset {
            G_TCON => (G_WSTAT, G_WSTAT_TCON),
            L0_TCNTB => (L0_WSTAT, L_WSTAT_TCNTB),
            L0_ICNTB => (L0_WSTAT, L_WSTAT_ICNTB),
            L0_TCON => (L0_WSTAT, L_WSTAT_TCON),
            G_WSTAT | L0_WSTAT => {
                values.insert(offset, 0);
                return;
            }
            _ => return,
        };
        *values.entry(status).or_default() |= bit;
    }

    fn mct(values: &[(usize, u32)]) -> Mct<Bank> {
        let mut bank = Bank::with(values);
        bank.react = Some(timer);
        Mct::new(bank)
    }

    fn without_status(mct: &Mct<Bank>) -> Vec<(usize, u32)> {
        let writes = mct.registers.writes.iter().copied();
        writes
            .filter(|w| w.0 != G_WSTAT && w.0 != L0_WSTAT)
            .collect()
    }

    #[test]
    fn starts_the_counter_and_a_10_ms_tick() {
        let mut mct = mct(&[]);
        assert_eq!(mct.start(), Ok(()));
        assert_eq!(
            without_status(&mct),
            [
                (G_TCON, G_TCON_START),
                (L0_INT_ENB, 0),
                (L0_TCNTB, 1),
                (L0_ICNTB, L_ICNTB_UPDATE | 120_000),
                (L0_INT_ENB, 1),
                (L0_TCON, 7),
            ]
        );
    }

    #[test]
    fn stops_a_running_tick_first_and_leaves_a_running_counter_alone() {
        let mut mct = mct(&[(G_TCON, G_TCON_START), (L0_TCON, 7), (L0_INT_CSTAT, 1)]);
        assert_eq!(mct.start(), Ok(()));
        let writes = without_status(&mct);
        assert_eq!(
            writes[..3],
            [(L0_TCON, 4), (L0_INT_ENB, 0), (L0_INT_CSTAT, 1)]
        );
        assert!(writes.iter().all(|w| w.0 != G_TCON));
    }

    #[test]
    fn a_write_which_is_never_accepted_fails() {
        let mut mct = Mct::new(Bank::default());
        assert_eq!(mct.start(), Err(Timeout));
        assert_eq!(mct.registers.writes, [(G_TCON, G_TCON_START)]);
    }

    #[test]
    fn reads_the_counter_again_when_the_lower_half_overflows() {
        let mct = mct(&[(G_CNT_U, 2), (G_CNT_L, 24)]);
        mct.registers.queued.borrow_mut().extend([
            (G_CNT_U, VecDeque::from([1])),
            (G_CNT_L, VecDeque::from([u32::MAX])),
        ]);
        assert_eq!(mct.counter(), (2 << 32) | 24);
        assert_eq!(mct.micros(), ((2u64 << 32) + 24) / 24);
    }
}
