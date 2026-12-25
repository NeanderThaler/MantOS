//! The battery: its charge from the MAX17050-type fuel gauge, and whether a
//! cable supplies power and the battery is full, from the MAX77803. Each is on
//! its own bit-banged I²C bus.

use super::i2c::{Error, I2c};

pub const FUEL_GAUGE: u8 = 0x36;
const STATE_OF_CHARGE: u8 = 0x06;
const CURRENT: u8 = 0x0a;
const AVERAGE_CURRENT: u8 = 0x0b;
const VOLTAGE: u8 = 0x09;

/// The USB switch of the MAX77803; bit 6 of its second status register says that
/// the cable supplies power.
pub const MUIC: u8 = 0x25;
const STATUS2: u8 = 0x05;
const VBUS: u8 = 1 << 6;

/// The charger of the MAX77803; the low four bits of this register are its state.
pub const CHARGER: u8 = 0x66;
const DETAILS: u8 = 0xb4;
const TOP_OFF: u8 = 3;
const DONE: u8 = 4;

/// As Samsung's kernel, 99 % of the fuel gauge count as full.
const FULL_TENTHS: u32 = 990;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Battery {
    pub percent: u8,
    /// A cable supplies power.
    pub plugged: bool,
    /// The charger's state, or `None` if it did not answer.
    pub charger: Option<u8>,
}

/// Reads the fuel gauge on `gauge` and the MAX77803 on `power`. Without answers
/// of the latter, a current into the battery counts as a cable.
pub fn read<G: I2c, P: I2c>(gauge: &mut G, power: &mut P) -> Result<Battery, Error> {
    let mut two_bytes = [0; 2];
    gauge.transfer(FUEL_GAUGE, &[STATE_OF_CHARGE], &mut two_bytes)?;
    // In 1/256 %.
    let tenths = u32::from(u16::from_le_bytes(two_bytes)) * 10 / 256;
    let mut percent = (tenths * 100 / FULL_TENTHS).min(100) as u8;
    gauge.transfer(FUEL_GAUGE, &[CURRENT], &mut two_bytes)?;
    let current = i16::from_le_bytes(two_bytes);

    let mut byte = [0];
    let cable = power
        .transfer(MUIC, &[STATUS2], &mut byte)
        .map(|()| byte[0] & VBUS != 0);
    let plugged = cable.unwrap_or(current > 0);
    let charger = power
        .transfer(CHARGER, &[DETAILS], &mut byte)
        .ok()
        .map(|()| byte[0] & 0x0f);
    if plugged && matches!(charger, Some(TOP_OFF | DONE)) {
        percent = 100;
    }
    Ok(Battery { percent, plugged, charger })
}

/// What flows into the battery in mA on average over some seconds, negative while it supplies the tablet, and
/// its voltage in mV. The current assumes the usual sense resistor of 10 mOhm.
pub fn flow<G: I2c>(gauge: &mut G) -> Result<(i32, u32), Error> {
    let mut two_bytes = [0; 2];
    // In 156.25 uA.
    gauge.transfer(FUEL_GAUGE, &[AVERAGE_CURRENT], &mut two_bytes)?;
    let current = i32::from(i16::from_le_bytes(two_bytes)) * 5 / 32;
    // In 78.125 uV.
    gauge.transfer(FUEL_GAUGE, &[VOLTAGE], &mut two_bytes)?;
    let voltage = u32::from(u16::from_le_bytes(two_bytes)) * 5 / 64;
    Ok((current, voltage))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Answers reads of (address, register) with the given bytes.
    struct Fake(&'static [(u8, u8, &'static [u8])]);

    impl I2c for Fake {
        fn transfer(&mut self, address: u8, out: &[u8], input: &mut [u8]) -> Result<(), Error> {
            let answer = self
                .0
                .iter()
                .find(|(a, register, _)| (*a, *register) == (address, out[0]))
                .ok_or(Error::NoAcknowledge)?;
            input.copy_from_slice(answer.2);
            Ok(())
        }
    }

    #[test]
    fn reads_percent_cable_and_charger() {
        // 95.8 % of the gauge, discharging, without cable.
        let mut gauge = Fake(&[(FUEL_GAUGE, 0x06, &[0xd0, 95]), (FUEL_GAUGE, 0x0a, &[0xff, 0xff])]);
        let mut power = Fake(&[(MUIC, 0x05, &[0x00]), (CHARGER, 0xb4, &[0x08])]);
        let battery = read(&mut gauge, &mut power).unwrap();
        assert_eq!((battery.percent, battery.plugged, battery.charger), (96, false, Some(8)));

        let mut power = Fake(&[(MUIC, 0x05, &[0x41]), (CHARGER, 0xb4, &[0x04])]);
        let battery = read(&mut gauge, &mut power).unwrap();
        assert_eq!((battery.percent, battery.plugged), (100, true));
    }

    #[test]
    fn gives_current_and_voltage_in_milli_units() {
        // -6400 and 51200 of the gauge's units.
        let mut gauge = Fake(&[(FUEL_GAUGE, 0x0b, &[0x00, 0xe7]), (FUEL_GAUGE, 0x09, &[0x00, 0xc8])]);
        assert_eq!(flow(&mut gauge), Ok((-1000, 4000)));
    }

    #[test]
    fn a_current_into_the_battery_counts_without_the_usb_switch() {
        let mut gauge = Fake(&[(FUEL_GAUGE, 0x06, &[0, 37]), (FUEL_GAUGE, 0x0a, &[0, 1])]);
        let battery = read(&mut gauge, &mut Fake(&[])).unwrap();
        assert_eq!((battery.percent, battery.plugged, battery.charger), (37, true, None));
        assert!(read(&mut Fake(&[]), &mut Fake(&[])).is_err());
    }
}
