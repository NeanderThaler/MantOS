//! The Synaptics touch controller (RMI4 over I²C) and its power.
//!
//! It answers at address 0x20 on I2C0 ([`super::i2c::Controller`]). Its supplies
//! are two regulators of the S2MPS11 PMIC, 3.3 V (LDO24) and 1.9 V (LDO32).
//! Samsung's kernel uses no reset or enable pin, switches the supplies on and
//! waits 150 ms. The firmware is in the controller's flash, so nothing is
//! loaded. Whether the supplies are still on when the bootloader starts MantOS
//! is not known: call [`power_on`] first, which touches only a supply that is off.
//!
//! [`Touch::read`] returns pixels of the 2560x1600 screen in landscape, (0, 0)
//! at the top left. Samsung's kernel and mainline both turn the controller's
//! reports by 180 degrees; its maximum is 2559x1599 in Samsung's platform data
//! and is read from the chip. Assumption: the bootloader's picture has the
//! orientation of Android's display.

use super::i2c::{self, pmic_update, I2c};
use super::screen::{HEIGHT, WIDTH};

pub const ADDRESS: u8 = 0x20;
pub const MAX_FINGERS: usize = 10;

/// LDO24CTRL and LDO32CTRL with their voltages, in steps of 50 mV above 0.8 V:
/// 3.3 V and 1.9 V.
const SUPPLIES: [(u8, u8); 2] = [(0x54, 50), (0x5c, 22)];
/// The two top bits of a regulator's control register; 0 is off.
const SUPPLY_ON: u8 = 0xc0;
const STARTUP_US: u32 = 150_000;

const PAGE_SELECT: u8 = 0xff;
/// The page description table: entries of 6 bytes, downwards from here.
const TABLE_TOP: u8 = 0xe9;
const TABLE_END: u8 = 0x0a;
const PAGES: u8 = 4;
const F01_CONTROL: u8 = 0x01;
const F11_2D: u8 = 0x11;
const F12_2D: u8 = 0x12;
/// Device status: the firmware is absent or broken.
const STATUS_BOOTLOADER: u8 = 1 << 6;
const SLEEP_MODE: u8 = 0x03;
const NO_SLEEP: u8 = 1 << 2;
const CONFIGURED: u8 = 1 << 7;
/// Bytes of one object in an F12 report.
const OBJECT_BYTES: usize = 8;
/// Room for the longest report.
pub type RawReport = [u8; MAX_FINGERS * OBJECT_BYTES];

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Error {
    Bus(i2c::Error),
    /// The controller lacks the device control or a 2D function.
    NotFound,
    /// The controller waits in its bootloader for firmware.
    Firmware,
    /// The registers are described in a way which this driver cannot read.
    Unsupported,
}

impl From<i2c::Error> for Error {
    fn from(error: i2c::Error) -> Self {
        Self::Bus(error)
    }
}

/// Switches on the supplies which are off and waits for the controller to start.
/// Returns whether it switched any. `pmic` is [`i2c::BitBang::pmic`].
pub fn power_on<I: I2c>(pmic: &mut I, delay: &mut impl FnMut(u32)) -> Result<bool, i2c::Error> {
    let mut switched = false;
    for (register, voltage) in SUPPLIES {
        switched |= pmic_update(pmic, register, |control| {
            if control & SUPPLY_ON == 0 {
                SUPPLY_ON | voltage
            } else {
                control
            }
        })?;
    }
    if switched {
        delay(STARTUP_US);
    }
    Ok(switched)
}

/// A finger, pen or glove on the screen.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct Finger {
    /// Stays the same while the finger is down.
    pub id: u8,
    pub x: u16,
    pub y: u16,
}

#[derive(Clone, Copy, Debug)]
enum Report {
    F11,
    F12,
}

#[derive(Clone, Copy)]
struct Function {
    page: u8,
    query: u8,
    control: u8,
    data: u8,
}

/// A detected controller.
#[derive(Debug)]
pub struct Touch {
    /// Text such as `S5710`, padded with zeros.
    pub product_id: [u8; 10],
    report: Report,
    data: u8,
    fingers: usize,
    /// The largest reported coordinates.
    max_x: u16,
    max_y: u16,
}

impl Touch {
    /// Finds the functions of a powered controller and wakes it. It leaves the
    /// controller's register page selected for [`Touch::read`].
    pub fn detect<I: I2c>(bus: &mut I) -> Result<Self, Error> {
        let (mut device, mut f11, mut f12) = (None, None, None);
        for page in 0..PAGES {
            write(bus, PAGE_SELECT, page)?;
            let mut entry = TABLE_TOP;
            while entry > TABLE_END {
                let mut bytes = [0; 6];
                read(bus, entry, &mut bytes)?;
                let [query, _, control, data, _, number] = bytes;
                let function = Some(Function {
                    page,
                    query,
                    control,
                    data,
                });
                match number {
                    0 | 0xff => break,
                    F01_CONTROL => device = function,
                    F11_2D => f11 = function,
                    F12_2D => f12 = function,
                    _ => {}
                }
                entry -= 6;
            }
            if entry == TABLE_TOP {
                break;
            }
        }
        let device = device.ok_or(Error::NotFound)?;
        let (report, function) = match (f12, f11) {
            (Some(function), _) => (Report::F12, function),
            (None, Some(function)) => (Report::F11, function),
            _ => return Err(Error::NotFound),
        };

        write(bus, PAGE_SELECT, device.page)?;
        let mut status = [0];
        read(bus, device.data, &mut status)?;
        if status[0] & STATUS_BOOTLOADER != 0 {
            return Err(Error::Firmware);
        }
        let mut product_id = [0; 10];
        read(bus, device.query.wrapping_add(11), &mut product_id)?;
        let mut control = [0];
        read(bus, device.control, &mut control)?;
        write(
            bus,
            device.control,
            control[0] & !SLEEP_MODE | NO_SLEEP | CONFIGURED,
        )?;

        write(bus, PAGE_SELECT, function.page)?;
        let mut touch = Self {
            product_id,
            report,
            data: function.data,
            fingers: 0,
            max_x: 0,
            max_y: 0,
        };
        let mut maximum = [0; 4];
        match report {
            Report::F11 => {
                let mut sensor = [0];
                read(bus, function.query.wrapping_add(1), &mut sensor)?;
                touch.fingers = match sensor[0] & 0x07 {
                    count @ 0..=4 => usize::from(count) + 1,
                    5 => MAX_FINGERS,
                    _ => return Err(Error::Unsupported),
                };
                // Without absolute positions.
                if sensor[0] & 1 << 4 == 0 {
                    return Err(Error::Unsupported);
                }
                read(bus, function.control.wrapping_add(6), &mut maximum)?;
                maximum[1] &= 0x0f;
                maximum[3] &= 0x0f;
            }
            Report::F12 => {
                let mut general = [0];
                read(bus, function.query, &mut general)?;
                if general[0] & 1 == 0 {
                    return Err(Error::Unsupported);
                }
                // Descriptors of the query, control and data registers follow,
                // three addresses each.
                let (index, size) = find_register(bus, function.query.wrapping_add(4), 8)?;
                if size < 4 {
                    return Err(Error::Unsupported);
                }
                read(bus, function.control.wrapping_add(index), &mut maximum)?;
                let (index, size) = find_register(bus, function.query.wrapping_add(7), 1)?;
                touch.fingers = (size as usize / OBJECT_BYTES).min(MAX_FINGERS);
                touch.data = function.data.wrapping_add(index);
            }
        }
        touch.max_x = u16::from_le_bytes([maximum[0], maximum[1]]);
        touch.max_y = u16::from_le_bytes([maximum[2], maximum[3]]);
        if touch.fingers == 0 || touch.max_x == 0 || touch.max_y == 0 {
            return Err(Error::Unsupported);
        }
        Ok(touch)
    }

    /// Reads the report as the controller gives it and returns its length.
    pub fn report<I: I2c>(&self, bus: &mut I, report: &mut RawReport) -> Result<usize, Error> {
        let length = match self.report {
            // Two state bits per finger, then 5 bytes per finger.
            Report::F11 => self.fingers.div_ceil(4) + 5 * self.fingers,
            Report::F12 => OBJECT_BYTES * self.fingers,
        };
        read(bus, self.data, &mut report[..length])?;
        Ok(length)
    }

    /// Writes the fingers which are down now to `fingers` and returns their number.
    pub fn read<I: I2c>(&self, bus: &mut I, fingers: &mut [Finger]) -> Result<usize, Error> {
        let mut report = [0; MAX_FINGERS * OBJECT_BYTES];
        self.report(bus, &mut report)?;
        let states = self.fingers.div_ceil(4);

        let mut count = 0;
        for id in 0..self.fingers {
            let (x, y) = match self.report {
                Report::F11 => {
                    // 1 and 2: present, precisely or not.
                    let state = report[id / 4] >> (id % 4 * 2) & 0x3;
                    if state != 1 && state != 2 {
                        continue;
                    }
                    let finger = &report[states + 5 * id..];
                    let low = u16::from(finger[2]);
                    (
                        u16::from(finger[0]) << 4 | low & 0x0f,
                        u16::from(finger[1]) << 4 | low >> 4,
                    )
                }
                Report::F12 => {
                    let object = &report[OBJECT_BYTES * id..];
                    // Finger, pen or glove; not nothing, a palm or a hovering one.
                    if !matches!(object[0], 1 | 2 | 6) {
                        continue;
                    }
                    let x = u16::from_le_bytes([object[1], object[2]]);
                    let y = u16::from_le_bytes([object[3], object[4]]);
                    if (x, y) == (u16::MAX, u16::MAX) {
                        continue;
                    }
                    (x, y)
                }
            };
            let Some(slot) = fingers.get_mut(count) else {
                break;
            };
            *slot = Finger {
                id: id as u8,
                x: turned(x, self.max_x, WIDTH),
                y: turned(y, self.max_y, HEIGHT),
            };
            count += 1;
        }
        Ok(count)
    }
}

/// A sensor coordinate turned by 180 degrees and scaled to `pixels`.
fn turned(value: u16, maximum: u16, pixels: usize) -> u16 {
    let turned = u32::from(maximum - value.min(maximum));
    (turned * (pixels as u32 - 1) / u32::from(maximum)) as u16
}

fn read<I: I2c>(bus: &mut I, register: u8, into: &mut [u8]) -> Result<(), i2c::Error> {
    bus.transfer(ADDRESS, &[register], into)
}

fn write<I: I2c>(bus: &mut I, register: u8, value: u8) -> Result<(), i2c::Error> {
    bus.transfer(ADDRESS, &[register, value], &mut [])
}

/// Reads the register descriptor at `address` and returns where `wanted` lies
/// among the registers which are present, and its size in bytes.
fn find_register<I: I2c>(bus: &mut I, address: u8, wanted: usize) -> Result<(u8, u32), Error> {
    let mut length = [0];
    read(bus, address, &mut length)?;
    let length = usize::from(length[0]);
    let mut presence = [0; 35];
    if !(1..=presence.len()).contains(&length) {
        return Err(Error::Unsupported);
    }
    read(bus, address.wrapping_add(1), &mut presence[..length])?;
    // The size of the structure takes one byte, or two after a zero.
    let (first, size) = match presence[0] {
        0 => (
            3,
            usize::from(u16::from_le_bytes([presence[1], presence[2]])),
        ),
        size => (1, usize::from(size)),
    };
    let mut structure = [0; 256];
    if length < first || size > structure.len() {
        return Err(Error::Unsupported);
    }
    read(bus, address.wrapping_add(2), &mut structure[..size])?;

    let mut bytes = structure[..size].iter().copied();
    let mut next = || bytes.next().ok_or(Error::Unsupported);
    let mut index = 0;
    for (byte, &present) in presence[first..length].iter().enumerate() {
        for bit in 0..8 {
            if present & 1 << bit == 0 {
                continue;
            }
            // Sizes of 1, 2 or 4 bytes, each longer one after a zero.
            let mut size = u32::from(next()?);
            if size == 0 {
                size = u32::from(u16::from_le_bytes([next()?, next()?]));
            }
            if size == 0 {
                size = u32::from_le_bytes([next()?, next()?, next()?, next()?]);
            }
            // A map of subpackets, continued while the top bit is set.
            while next()? & 0x80 != 0 {}
            if byte * 8 + bit == wanted {
                return Ok((index, size));
            }
            index += 1;
        }
    }
    Err(Error::Unsupported)
}

#[cfg(test)]
mod tests {
    extern crate std;

    use std::collections::BTreeMap;
    use std::vec::Vec;

    use super::super::i2c::PMIC_ADDRESS;
    use super::*;

    /// An RMI4 device: registers by page and address. A packet register holds
    /// more than one byte at one address.
    #[derive(Default)]
    struct Device {
        page: u8,
        packets: BTreeMap<(u8, u8), Vec<u8>>,
        writes: Vec<(u8, u8, u8)>,
    }

    impl Device {
        fn set(&mut self, page: u8, address: u8, bytes: &[u8]) {
            self.packets.insert((page, address), bytes.into());
        }

        fn byte(&self, address: u8) -> u8 {
            let at = self.packets.get(&(self.page, address));
            at.map_or(0, |bytes| bytes[0])
        }

        fn entry(&mut self, page: u8, slot: u8, number: u8, [query, control, data]: [u8; 3]) {
            let address = TABLE_TOP - 6 * slot;
            self.set(page, address, &[query, 0, control, data, 0, number]);
        }

        /// F01 on page 0.
        fn new() -> Self {
            let mut device = Self::default();
            device.entry(0, 0, F01_CONTROL, [0x40, 0x50, 0x60]);
            device.set(0, 0x40 + 11, b"S5710\0\0\0\0\0");
            device.set(0, 0x50, &[0x01]);
            device
        }

        /// F12 with 3 objects, after F34 on page 0, all on page 1.
        fn with_f12() -> Self {
            let mut device = Self::new();
            device.entry(0, 1, 0x34, [0x70, 0x71, 0x72]);
            device.entry(1, 0, F12_2D, [0x10, 0x20, 0x30]);
            device.set(1, 0x10, &[1]);
            // Control registers 0, 8 (14 bytes) and 9.
            device.set(1, 0x14, &[3]);
            device.set(1, 0x15, &[9, 0x01, 0x03]);
            device.set(1, 0x16, &[0, 2, 0, 0x81, 0x01, 14, 0x01, 3, 0x01]);
            device.set(1, 0x21, &[0xff, 0x09, 0x3f, 0x06, 1, 2]);
            // Data registers 0 and 1 (3 subpackets of 8 bytes).
            device.set(1, 0x17, &[2]);
            device.set(1, 0x18, &[5, 0x03]);
            device.set(1, 0x19, &[1, 0x01, 24, 0x87, 0x00]);
            device
        }
    }

    impl I2c for Device {
        fn transfer(
            &mut self,
            address: u8,
            out: &[u8],
            input: &mut [u8],
        ) -> Result<(), i2c::Error> {
            if address != ADDRESS {
                return Err(i2c::Error::NoAcknowledge);
            }
            match *out {
                [PAGE_SELECT, page] => self.page = page,
                [register, value] => {
                    self.writes.push((self.page, register, value));
                    self.set(self.page, register, &[value]);
                }
                [register] => match self.packets.get(&(self.page, register)) {
                    Some(packet) if packet.len() >= input.len() => {
                        input.copy_from_slice(&packet[..input.len()]);
                    }
                    _ => {
                        for (offset, byte) in input.iter_mut().enumerate() {
                            *byte = self.byte(register + offset as u8);
                        }
                    }
                },
                _ => panic!("unexpected write"),
            }
            Ok(())
        }
    }

    fn object(kind: u8, x: u16, y: u16) -> [u8; 8] {
        let ([a, b], [c, d]) = (x.to_le_bytes(), y.to_le_bytes());
        [kind, a, b, c, d, 40, 5, 5]
    }

    #[test]
    fn detects_f12_and_reports_turned_screen_coordinates() {
        let mut device = Device::with_f12();
        let touch = Touch::detect(&mut device).unwrap();
        assert_eq!(&touch.product_id[..5], b"S5710");
        assert_eq!((touch.max_x, touch.max_y), (2559, 1599));
        assert_eq!(device.writes, [(0, 0x50, 0x84)]);
        assert_eq!(device.page, 1);

        // Register 1 follows register 0.
        let report = [object(1, 0, 0), object(3, 100, 100), object(6, 2559, 99)];
        device.set(1, 0x31, report.as_flattened());
        let mut fingers = [Finger::default(); MAX_FINGERS];
        assert_eq!(touch.read(&mut device, &mut fingers), Ok(2));
        assert_eq!(
            fingers[..2],
            [
                Finger {
                    id: 0,
                    x: 2559,
                    y: 1599
                },
                Finger {
                    id: 2,
                    x: 0,
                    y: 1500
                }
            ]
        );
        assert_eq!(touch.read(&mut device, &mut fingers[..1]), Ok(1));
        let empty = [object(0, 1, 1), object(1, 0xffff, 0xffff), object(5, 1, 1)];
        device.set(1, 0x31, empty.as_flattened());
        assert_eq!(touch.read(&mut device, &mut fingers), Ok(0));
    }

    #[test]
    fn falls_back_to_f11() {
        let mut device = Device::new();
        device.entry(0, 1, F11_2D, [0x10, 0x20, 0x30]);
        // Five fingers with absolute positions.
        device.set(0, 0x11, &[0x14]);
        // A maximum of 4095 by 2047, which is scaled.
        device.set(0, 0x26, &[0xff, 0x0f, 0xff, 0x07]);
        let touch = Touch::detect(&mut device).unwrap();

        let mut report = [0; 27];
        // Finger 1 present and finger 4 imprecise.
        report[..2].copy_from_slice(&[0b0000_0100, 0b10]);
        report[2 + 5..][..3].copy_from_slice(&[0xff, 0x7f, 0xff]);
        report[2 + 20..][..3].copy_from_slice(&[0x80, 0x40, 0x00]);
        device.set(0, 0x30, &report);
        let mut fingers = [Finger::default(); MAX_FINGERS];
        assert_eq!(touch.read(&mut device, &mut fingers), Ok(2));
        assert_eq!(fingers[0], Finger { id: 1, x: 0, y: 0 });
        assert_eq!(
            fingers[1],
            Finger {
                id: 4,
                x: 1279,
                y: 799
            }
        );
    }

    #[test]
    fn detection_fails_without_functions_firmware_or_descriptors() {
        assert_eq!(
            Touch::detect(&mut Device::default()).unwrap_err(),
            Error::NotFound
        );
        assert_eq!(
            Touch::detect(&mut Device::new()).unwrap_err(),
            Error::NotFound
        );

        let mut device = Device::with_f12();
        device.set(0, 0x60, &[STATUS_BOOTLOADER]);
        assert_eq!(Touch::detect(&mut device).unwrap_err(), Error::Firmware);

        // A structure which ends within a register.
        let mut device = Device::with_f12();
        device.set(1, 0x15, &[3, 0x01, 0x03]);
        assert_eq!(Touch::detect(&mut device).unwrap_err(), Error::Unsupported);
    }

    /// The PMIC's control registers, and every value written to them.
    #[derive(Default)]
    struct Pmic {
        registers: BTreeMap<u8, u8>,
        writes: Vec<(u8, u8)>,
    }

    impl I2c for Pmic {
        fn transfer(
            &mut self,
            address: u8,
            out: &[u8],
            input: &mut [u8],
        ) -> Result<(), i2c::Error> {
            assert_eq!(address, PMIC_ADDRESS);
            match *out {
                [register] => input[0] = *self.registers.get(&register).unwrap_or(&0),
                [register, value] => {
                    self.writes.push((register, value));
                    self.registers.insert(register, value);
                }
                _ => panic!("unexpected write"),
            }
            Ok(())
        }
    }

    #[test]
    fn switches_on_only_the_supplies_which_are_off() {
        let mut waited = 0;
        let mut pmic = Pmic::default();
        assert_eq!(power_on(&mut pmic, &mut |us| waited += us), Ok(true));
        assert_eq!(pmic.writes, [(0x54, 0xf2), (0x5c, 0xd6)]);
        assert_eq!(waited, STARTUP_US);
        assert_eq!(power_on(&mut pmic, &mut |_| panic!()), Ok(false));

        // One supply is on in the mode which follows the power enable pin.
        let mut pmic = Pmic::default();
        pmic.registers.insert(0x54, 0x72);
        assert_eq!(power_on(&mut pmic, &mut |_| {}), Ok(true));
        assert_eq!(pmic.writes, [(0x5c, 0xd6)]);
    }
}
