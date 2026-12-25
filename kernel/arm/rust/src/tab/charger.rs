//! How much the tablet may draw from the cable and put into the battery. The
//! bootloader leaves 475 and 480 mA, less than the running tablet needs. For a
//! cable that offers more, this sets the values of Samsung's kernel, and sets
//! the bootloader's again when the cable goes or the tablet gets warm. The
//! charge voltage is never touched.

use super::battery::{CHARGER, FUEL_GAUGE, MUIC};
use super::i2c::{Error, I2c};

const STATUS2: u8 = 0x05;
const VBUS: u8 = 1 << 6;
const DETECTING: u8 = 1 << 3;
const CABLE_TYPE: u8 = 0x07;
/// A port of a computer that offers more than USB's 500 mA.
const CHARGING_PORT: u8 = 2;
const WALL_CHARGER: u8 = 3;

/// Bits 5 and 6 say how good the cable's voltage is; below 2 it is too low.
const VBUS_DETAILS: u8 = 0xb3;
/// Charge current in bits 0 to 5, 40 mA a step.
const CHARGE_CURRENT: u8 = 0xb9;
const CHARGE_CURRENT_BITS: u8 = 0x3f;
/// Input current limit in bits 0 to 6, 25 mA a step.
const INPUT_LIMIT: u8 = 0xc0;
const INPUT_LIMIT_BITS: u8 = 0x7f;
const INPUT_STEP_MA: u32 = 25;
const CHARGE_STEP_MA: u32 = 40;

/// The fuel gauge's temperature, in 1/256 degrees.
const TEMPERATURE: u8 = 0x08;
/// Not above the bootloader's values from here on, until it is cooler again.
const HOT: i32 = 45;
const COOLED: i32 = 40;
const COLD: i32 = 0;

/// Register values: input limit and charge current.
type Limits = (u8, u8);
const BOOT: Limits = limits(475, 480);
const FOR_CHARGING_PORT: Limits = limits(1000, 1000);
const FOR_WALL_CHARGER: Limits = limits(1800, 2100);

const fn limits(input_ma: u32, charge_ma: u32) -> Limits {
    ((input_ma / INPUT_STEP_MA) as u8, (charge_ma / CHARGE_STEP_MA) as u8)
}

/// The input limit rises by this much each step, and falls by twice as much
/// when the cable cannot supply it.
const RAMP: u8 = 100 / 25;

/// A change of the temperature by this much is reported.
const REPORT: i32 = 2;

/// The limits in mA and the fuel gauge's temperature.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Set {
    pub input_ma: u32,
    pub charge_ma: u32,
    pub degrees: Option<i32>,
}

#[derive(Debug)]
pub struct Charger {
    /// The type of the cable at the last step.
    cable: u8,
    /// The most this cable has shown to supply.
    ceiling: u8,
    hot: bool,
    /// The temperature in the last report.
    reported: Option<i32>,
}

impl Charger {
    pub const fn new() -> Self {
        Self { cable: 0, ceiling: u8::MAX, hot: false, reported: None }
    }

    /// Looks at the cable and the temperature and adjusts the limits; call
    /// about once a second. Returns something if it set a limit or the
    /// temperature has moved. `gauge` is the bus of the fuel gauge, `power` the
    /// one of the MAX77803. Whatever cannot be read counts for the
    /// bootloader's values.
    pub fn step<G: I2c, P: I2c>(&mut self, gauge: &mut G, power: &mut P) -> Result<Option<Set>, Error> {
        let status = read(power, MUIC, STATUS2)?;
        let cable = if status & VBUS != 0 && status & DETECTING == 0 {
            status & CABLE_TYPE
        } else {
            0
        };
        // A new cable is left alone for one step, until the detection has settled.
        let settled = cable == self.cable;
        if !settled {
            self.cable = cable;
            self.ceiling = u8::MAX;
        }

        let mut two_bytes = [0; 2];
        let degrees = gauge
            .transfer(FUEL_GAUGE, &[TEMPERATURE], &mut two_bytes)
            .map(|()| i32::from(i16::from_le_bytes(two_bytes)) / 256);
        self.hot = match degrees {
            Ok(degrees) => degrees >= HOT || (self.hot && degrees >= COOLED),
            Err(_) => true,
        };
        let cold = !matches!(degrees, Ok(degrees) if degrees >= COLD);

        let target = match cable {
            CHARGING_PORT if settled && !self.hot && !cold => FOR_CHARGING_PORT,
            WALL_CHARGER if settled && !self.hot && !cold => FOR_WALL_CHARGER,
            _ => BOOT,
        };

        let input_register = read(power, CHARGER, INPUT_LIMIT)?;
        let charge_register = read(power, CHARGER, CHARGE_CURRENT)?;
        let input = input_register & INPUT_LIMIT_BITS;
        let charge = charge_register & CHARGE_CURRENT_BITS;

        if target != BOOT && input > BOOT.0 && read(power, CHARGER, VBUS_DETAILS)? >> 5 & 3 < 2 {
            self.ceiling = input.saturating_sub(2 * RAMP).max(BOOT.0);
        }
        let goal = target.0.min(self.ceiling);
        let new_input = if goal > input { goal.min(input.saturating_add(RAMP)) } else { goal };

        let degrees = degrees.ok();
        let moved = match (degrees, self.reported) {
            (Some(now), Some(before)) => now.abs_diff(before) >= REPORT as u32,
            (now, before) => now.is_some() != before.is_some(),
        };
        if new_input == input && target.1 == charge && !moved {
            return Ok(None);
        }
        if target.1 != charge {
            let value = charge_register & !CHARGE_CURRENT_BITS | target.1;
            power.transfer(CHARGER, &[CHARGE_CURRENT, value], &mut [])?;
        }
        if new_input != input {
            let value = input_register & !INPUT_LIMIT_BITS | new_input;
            power.transfer(CHARGER, &[INPUT_LIMIT, value], &mut [])?;
        }
        self.reported = degrees;
        Ok(Some(Set {
            input_ma: u32::from(new_input) * INPUT_STEP_MA,
            charge_ma: u32::from(target.1) * CHARGE_STEP_MA,
            degrees,
        }))
    }
}

fn read<I: I2c>(bus: &mut I, address: u8, register: u8) -> Result<u8, Error> {
    let mut value = [0];
    bus.transfer(address, &[register], &mut value)?;
    Ok(value[0])
}

#[cfg(test)]
mod tests {
    extern crate std;

    use std::collections::BTreeMap;
    use std::vec::Vec;

    use super::*;

    /// Registers of one bus by address and register; a missing one does not answer.
    #[derive(Default)]
    struct Bus {
        values: BTreeMap<(u8, u8), Vec<u8>>,
        written: Vec<(u8, u8)>,
    }

    impl I2c for Bus {
        fn transfer(&mut self, address: u8, out: &[u8], input: &mut [u8]) -> Result<(), Error> {
            if let [register, value] = *out {
                self.written.push((register, value));
                self.values.insert((address, register), [value].to_vec());
                return Ok(());
            }
            let value = self.values.get(&(address, out[0])).ok_or(Error::NoAcknowledge)?;
            input.copy_from_slice(value);
            Ok(())
        }
    }

    fn power(status: u8) -> Bus {
        let mut bus = Bus::default();
        for (key, value) in [((MUIC, STATUS2), status), ((CHARGER, 0xb3), 0x60), ((CHARGER, 0xb9), 0x0c), ((CHARGER, 0xc0), 0x13)] {
            bus.values.insert(key, [value].to_vec());
        }
        bus
    }

    fn gauge(degrees: u8) -> Bus {
        let mut bus = Bus::default();
        bus.values.insert((FUEL_GAUGE, TEMPERATURE), [0, degrees].to_vec());
        bus
    }

    fn run(charger: &mut Charger, gauge: &mut Bus, power: &mut Bus, steps: usize) -> (u8, u8) {
        for _ in 0..steps {
            charger.step(gauge, power).unwrap();
        }
        (power.values[&(CHARGER, 0xc0)][0], power.values[&(CHARGER, 0xb9)][0])
    }

    #[test]
    fn raises_the_limits_in_steps_for_a_cable_that_offers_more() {
        for (status, limits) in [(0x42, (0x28, 0x19)), (0x43, (0x48, 0x34))] {
            let (mut charger, mut gauge, mut power) = (Charger::new(), gauge(30), power(status));
            // The first step only reports the temperature.
            assert_eq!(charger.step(&mut gauge, &mut power).unwrap().unwrap().input_ma, 475);
            assert!(power.written.is_empty());
            assert_eq!(charger.step(&mut gauge, &mut power).unwrap().unwrap().input_ma, 575);
            assert_eq!(run(&mut charger, &mut gauge, &mut power, 20), limits);
            assert_eq!(charger.step(&mut gauge, &mut power), Ok(None));
            assert!(power.written.iter().all(|&(register, _)| register == 0xb9 || register == 0xc0));
        }
    }

    #[test]
    fn leaves_other_cables_at_the_bootloaders_values() {
        // None, plain USB, Apple, and a detection that still runs.
        for status in [0x00, 0x41, 0x44, 0x4a] {
            let mut power = power(status);
            run(&mut Charger::new(), &mut gauge(30), &mut power, 5);
            assert_eq!(power.written, []);
        }
    }

    #[test]
    fn goes_back_when_the_cable_is_pulled_or_the_tablet_is_warm() {
        let (mut charger, mut temperature, mut power) = (Charger::new(), gauge(30), power(0x43));
        assert_eq!(run(&mut charger, &mut temperature, &mut power, 20), (0x48, 0x34));
        assert_eq!(run(&mut charger, &mut gauge(45), &mut power, 1), (0x13, 0x0c));
        // Stays there until it has cooled down.
        assert_eq!(run(&mut charger, &mut gauge(42), &mut power, 3), (0x13, 0x0c));
        assert_eq!(run(&mut charger, &mut temperature, &mut power, 20), (0x48, 0x34));
        power.values.insert((MUIC, STATUS2), [0].to_vec());
        assert_eq!(run(&mut charger, &mut temperature, &mut power, 1), (0x13, 0x0c));
    }

    #[test]
    fn stays_low_in_the_cold_or_without_a_temperature() {
        for mut temperature in [gauge(0xfb), Bus::default()] {
            let mut power = power(0x43);
            run(&mut Charger::new(), &mut temperature, &mut power, 5);
            assert_eq!(power.written, []);
        }
    }

    #[test]
    fn takes_less_from_a_cable_whose_voltage_drops() {
        let (mut charger, mut temperature, mut power) = (Charger::new(), gauge(30), power(0x43));
        run(&mut charger, &mut temperature, &mut power, 6);
        power.values.insert((CHARGER, 0xb3), [0x00].to_vec());
        let (lower, _) = run(&mut charger, &mut temperature, &mut power, 1);
        assert_eq!(lower, 0x13 + 5 * RAMP - 2 * RAMP);
        power.values.insert((CHARGER, 0xb3), [0x60].to_vec());
        assert_eq!(run(&mut charger, &mut temperature, &mut power, 9).0, lower);
    }
}
