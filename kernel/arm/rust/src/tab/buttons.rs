//! The volume, Home and Power buttons.
//!
//! All four are GPIOs of the alive block and pull their line low while pressed:
//! Volume Up GPX0.2, Volume Down GPX0.3, Home GPX0.5 and Power GPX2.2. Samsung's
//! chagall kernel and the mainline device tree agree on this. Power is a plain
//! GPIO there too, which the PMIC drives. Turning the internal pull-ups on is
//! our choice; a line which something else drives is not affected by them.
//!
//! Holding Power for some seconds resets the tablet in hardware.

use super::i2c::{configure_pin, INPUT, PULL_UP};
use super::Registers;

/// The pin controller of the GPX banks.
pub const BASE: usize = 0x1340_0000;

const GPX0: usize = 0xc00;
const GPX2: usize = 0xc40;
const DAT: usize = 0x04;
/// Bank and pin, in the order of [`Pressed`]'s fields.
const PINS: [(usize, u32); 4] = [(GPX0, 2), (GPX0, 3), (GPX0, 5), (GPX2, 2)];

/// Which buttons are held down.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct Pressed {
    pub volume_up: bool,
    pub volume_down: bool,
    pub home: bool,
    pub power: bool,
}

pub struct Buttons<R> {
    registers: R,
}

impl<R: Registers> Buttons<R> {
    pub fn new(registers: R) -> Self {
        Self { registers }
    }

    /// Makes the four pins inputs with pull-ups.
    pub fn init(&mut self) {
        for (bank, pin) in PINS {
            configure_pin(&mut self.registers, bank, pin, INPUT, PULL_UP);
        }
        self.registers.sync();
    }

    /// Not debounced; sampling every 10 ms or slower is enough.
    pub fn read(&self) -> Pressed {
        let [volume_up, volume_down, home, power] =
            PINS.map(|(bank, pin)| self.registers.read(bank + DAT) & 1 << pin == 0);
        Pressed {
            volume_up,
            volume_down,
            home,
            power,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::super::mock::Bank;
    use super::*;

    #[test]
    fn makes_only_the_button_pins_inputs_with_pull_ups() {
        let mut buttons = Buttons::new(Bank::with(&[
            (GPX0, 0xffff_ffff),
            (GPX2, 0xffff_ffff),
            (GPX0 + 8, 0),
        ]));
        buttons.init();
        assert_eq!(buttons.registers.value(GPX0), 0xff0f_00ff);
        assert_eq!(buttons.registers.value(GPX2), 0xffff_f0ff);
        assert_eq!(buttons.registers.value(GPX0 + 8), 0b1100_1111_0000);
        assert_eq!(buttons.registers.value(GPX2 + 8), 0b11_0000);
    }

    #[test]
    fn a_low_line_is_a_pressed_button() {
        let mut buttons = Buttons::new(Bank::default());
        for (index, (bank, pin)) in PINS.into_iter().enumerate() {
            buttons.registers.values.insert(GPX0 + DAT, 0xff);
            buttons.registers.values.insert(GPX2 + DAT, 0xff);
            assert_eq!(buttons.read(), Pressed::default());
            buttons
                .registers
                .values
                .insert(bank + DAT, 0xff & !(1 << pin));
            let pressed = buttons.read();
            let all = [
                pressed.volume_up,
                pressed.volume_down,
                pressed.home,
                pressed.power,
            ];
            assert_eq!(all, core::array::from_fn(|i| i == index));
        }
    }
}
