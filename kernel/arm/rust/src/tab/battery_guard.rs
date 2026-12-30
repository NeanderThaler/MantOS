//! What MantOS does about a battery which runs out: it shows the screen once
//! when the charge gets low, and switches the tablet off before the battery is
//! empty. Both only while the battery supplies the tablet, with or without a
//! cable: a port can give less than the tablet needs.

use super::Registers;

const WARN_PERCENT: u8 = 10;
/// The warning comes again only after the charge has been this high.
const RECOVERED_PERCENT: u8 = 13;
const EMPTY_PERCENT: u8 = 2;
/// Under load, a battery at this voltage is nearly empty, whatever the gauge says.
const EMPTY_MV: u32 = 3400;
/// So many readings in a row, so that one peak of the load does not switch off.
const EMPTY_READINGS: u8 = 6;

/// The power management unit of the Exynos, and its register which keeps the
/// power chip on.
pub const PMU_BASE: usize = 0x1004_0000;
const PS_HOLD_CONTROL: usize = 0x330c;
const PS_HOLD_DATA: u32 = 1 << 8;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Action {
    Warn,
    SwitchOff,
}

#[derive(Debug)]
pub struct Guard {
    warned: bool,
    empty: u8,
}

impl Guard {
    pub const fn new() -> Self {
        Self { warned: false, empty: 0 }
    }

    /// Takes the gauge's charge, voltage and average current into the battery,
    /// about every 10 seconds, and says what to do.
    pub fn step(&mut self, percent: u8, mv: u32, ma: i32) -> Option<Action> {
        if percent >= RECOVERED_PERCENT {
            self.warned = false;
        }
        if ma >= 0 {
            self.empty = 0;
            return None;
        }
        if percent <= EMPTY_PERCENT || mv <= EMPTY_MV {
            self.empty = self.empty.saturating_add(1);
            if self.empty >= EMPTY_READINGS {
                return Some(Action::SwitchOff);
            }
        } else {
            self.empty = 0;
        }
        if percent <= WARN_PERCENT && !self.warned {
            self.warned = true;
            return Some(Action::Warn);
        }
        None
    }
}

/// Lets the power chip switch the tablet off. With a cable it may start again
/// and charge.
pub fn power_off(pmu: &mut impl Registers) {
    let value = pmu.read(PS_HOLD_CONTROL);
    pmu.write(PS_HOLD_CONTROL, value & !PS_HOLD_DATA);
    pmu.sync();
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tab::mock::Bank;

    #[test]
    fn warns_once_and_rearms_after_charging() {
        let mut guard = Guard::new();
        assert_eq!(guard.step(11, 3700, -500), None);
        assert_eq!(guard.step(10, 3700, -500), Some(Action::Warn));
        assert_eq!(guard.step(9, 3700, -500), None);
        assert_eq!(guard.step(12, 3800, 500), None);
        assert_eq!(guard.step(9, 3700, -500), None);
        assert_eq!(guard.step(13, 3800, 500), None);
        assert_eq!(guard.step(10, 3700, -500), Some(Action::Warn));
    }

    #[test]
    fn rearms_the_warning_without_charging() {
        let mut guard = Guard::new();
        assert_eq!(guard.step(10, 3700, -500), Some(Action::Warn));
        assert_eq!(guard.step(12, 3700, -500), None);
        assert_eq!(guard.step(9, 3700, -500), None);
        assert_eq!(guard.step(13, 3700, -500), None);
        assert_eq!(guard.step(10, 3700, -500), Some(Action::Warn));
    }

    #[test]
    fn switches_off_only_after_a_minute_of_being_empty() {
        for (percent, mv) in [(2, 3600), (30, 3400)] {
            let mut guard = Guard::new();
            for _ in 1..EMPTY_READINGS {
                assert_ne!(guard.step(percent, mv, -500), Some(Action::SwitchOff));
            }
            assert_eq!(guard.step(percent, mv, -500), Some(Action::SwitchOff));
        }
    }

    #[test]
    fn does_not_switch_off_while_charging_or_after_a_short_dip() {
        let mut guard = Guard::new();
        for _ in 0..20 {
            assert_eq!(guard.step(1, 3300, 100), None);
        }
        for _ in 0..20 {
            assert_ne!(guard.step(30, 3350, -900), Some(Action::SwitchOff));
            assert_eq!(guard.step(30, 3600, -900), None);
        }
    }

    #[test]
    fn lets_go_of_the_power_chip() {
        let mut pmu = Bank::with(&[(PS_HOLD_CONTROL, 0x5301)]);
        power_off(&mut pmu);
        assert_eq!(pmu.writes, [(PS_HOLD_CONTROL, 0x5201)]);
    }
}
