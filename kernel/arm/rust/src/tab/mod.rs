//! Drivers of the Samsung Galaxy Tab S 10.5 LTE (SM-T805, Exynos 5420).
//!
//! Every driver reaches its device through [`Registers`], so it runs against a
//! mock on a host. No driver maps memory: each takes the address at which the
//! caller has mapped its registers as device memory (or the physical address
//! while the MMU is off).

#[cfg(all(target_arch = "arm", feature = "tab"))]
pub(crate) mod board;
pub mod audio;
pub mod battery;
pub mod battery_guard;
pub mod buttons;
pub mod card_files;
#[cfg(any(test, all(target_arch = "arm", feature = "tab")))]
pub mod disk_programs;
pub mod charger;
pub mod cpu;
pub mod display;
pub mod emmc;
pub mod g2d;
#[cfg(all(target_arch = "arm", feature = "tab"))]
pub mod g2d_test;
pub mod gic;
pub mod i2c;
pub mod kernel_store;
pub mod keyboard;
pub mod mct;
pub mod pointer;
pub mod ram_console;
// Only the tablet's hardware code uses all of it.
#[cfg_attr(not(any(target_arch = "arm", test)), allow(dead_code))]
pub mod reload;
pub mod reload_image;
pub mod screen;
pub mod sdio;
pub mod sdmmc;
#[cfg(all(target_arch = "arm", feature = "tab"))]
pub mod storage;
pub mod touch;
pub mod usb_cdc;
#[cfg(any(test, all(target_arch = "arm", feature = "tab")))]
mod usb_dwc3;
#[cfg(all(target_arch = "arm", feature = "tab"))]
pub mod usb_power;
#[cfg(all(target_arch = "arm", feature = "tab"))]
pub mod usb_serial;
#[cfg(all(target_arch = "arm", feature = "tab"))]
pub mod ui;
pub mod watchdog;
pub mod wifi;
pub mod wifi_files;
#[cfg(all(target_arch = "arm", feature = "tab"))]
pub mod wifi_link;
#[cfg(all(target_arch = "arm", feature = "tab"))]
pub mod wifi_control;

/// 32-bit device registers, addressed by their byte offset from a base.
pub trait Registers {
    fn read(&self, offset: usize) -> u32;
    fn write(&mut self, offset: usize, value: u32);

    /// Waits until earlier writes have taken effect.
    fn sync(&mut self) {
        cpu::dsb();
        cpu::isb();
    }
}

/// Real registers with volatile accesses.
#[derive(Clone, Copy, Debug)]
pub struct Mmio(usize);

impl Mmio {
    /// # Safety
    /// `base` must be the address of a device's registers, mapped as device
    /// memory, and every offset the driver uses must lie inside that mapping.
    pub const unsafe fn new(base: usize) -> Self {
        Self(base)
    }
}

impl Registers for Mmio {
    fn read(&self, offset: usize) -> u32 {
        // SAFETY: Promised by the caller of `new`.
        unsafe { core::ptr::read_volatile((self.0 + offset) as *const u32) }
    }

    fn write(&mut self, offset: usize, value: u32) {
        // SAFETY: Promised by the caller of `new`.
        unsafe { core::ptr::write_volatile((self.0 + offset) as *mut u32, value) }
    }
}

#[cfg(test)]
pub(crate) mod mock {
    extern crate std;

    use std::cell::RefCell;
    use std::collections::{BTreeMap, VecDeque};
    use std::vec::Vec;

    use super::Registers;

    /// A register bank which remembers every write.
    #[derive(Clone, Default)]
    pub struct Bank {
        pub values: BTreeMap<usize, u32>,
        pub writes: Vec<(usize, u32)>,
        /// Returned by reads of an offset before its value.
        pub queued: RefCell<BTreeMap<usize, VecDeque<u32>>>,
        /// What the device does after a write.
        pub react: Option<fn(&mut BTreeMap<usize, u32>, usize, u32)>,
    }

    impl Bank {
        pub fn with(values: &[(usize, u32)]) -> Self {
            Self {
                values: values.iter().copied().collect(),
                ..Self::default()
            }
        }

        pub fn value(&self, offset: usize) -> u32 {
            self.values.get(&offset).copied().unwrap_or(0)
        }
    }

    impl Registers for Bank {
        fn read(&self, offset: usize) -> u32 {
            let queued = self
                .queued
                .borrow_mut()
                .get_mut(&offset)
                .and_then(VecDeque::pop_front);
            queued.unwrap_or_else(|| self.value(offset))
        }

        fn write(&mut self, offset: usize, value: u32) {
            self.writes.push((offset, value));
            self.values.insert(offset, value);
            if let Some(react) = self.react {
                react(&mut self.values, offset, value);
            }
        }
    }
}
