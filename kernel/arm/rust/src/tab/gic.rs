//! The GIC-400 interrupt controller, used by one core.
//!
//! The same writes work from the non-secure world, in which Samsung's bootloader
//! starts a kernel, and from the secure world. Interrupt groups stay as the
//! bootloader set them.

use super::Registers;

pub const DISTRIBUTOR_BASE: usize = 0x1048_1000;
pub const CPU_INTERFACE_BASE: usize = 0x1048_2000;

const GICD_CTLR: usize = 0x000;
const GICD_TYPER: usize = 0x004;
const GICD_ISENABLER: usize = 0x100;
const GICD_ICENABLER: usize = 0x180;
const GICD_ICPENDR: usize = 0x280;
const GICD_ICACTIVER: usize = 0x380;
const GICD_IPRIORITYR: usize = 0x400;
const GICD_ITARGETSR: usize = 0x800;
const GICD_ICFGR: usize = 0xc00;
const GICD_CPENDSGIR: usize = 0xf10;

const GICC_CTLR: usize = 0x00;
const GICC_PMR: usize = 0x04;
const GICC_BPR: usize = 0x08;
const GICC_IAR: usize = 0x0c;
const GICC_EOIR: usize = 0x10;
const GICC_APR: usize = 0xd0;

const DEFAULT_PRIORITY: u32 = 0xa0a0_a0a0;
const PRIORITY_MASK: u32 = 0xf0;
/// IDs from here on mean that there is nothing to handle.
const FIRST_SPECIAL_ID: u32 = 1020;

/// An acknowledged interrupt. Give it back to [`Gic::end`].
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Interrupt(u32);

impl Interrupt {
    pub fn id(self) -> u32 {
        self.0 & 0x3ff
    }
}

pub struct Gic<D, C> {
    distributor: D,
    cpu: C,
    lines: u32,
}

impl<D: Registers, C: Registers> Gic<D, C> {
    /// Nothing is touched before [`Gic::init`].
    pub fn new(distributor: D, cpu: C) -> Self {
        Self {
            distributor,
            cpu,
            lines: 0,
        }
    }

    /// Disables and clears every interrupt, routes the shared ones to the calling
    /// core and turns the controller on. Call with IRQs masked in the CPSR.
    pub fn init(&mut self) {
        let distributor = &mut self.distributor;
        self.cpu.write(GICC_CTLR, 0);
        distributor.write(GICD_CTLR, 0);
        distributor.sync();

        let lines = (32 * ((distributor.read(GICD_TYPER) & 0x1f) + 1)).min(FIRST_SPECIAL_ID);
        self.lines = lines;
        for word in 0..lines.div_ceil(32) as usize {
            distributor.write(GICD_ICENABLER + 4 * word, u32::MAX);
            distributor.write(GICD_ICPENDR + 4 * word, u32::MAX);
            distributor.write(GICD_ICACTIVER + 4 * word, u32::MAX);
        }
        for word in 0..4 {
            distributor.write(GICD_CPENDSGIR + 4 * word, u32::MAX);
        }
        for word in 0..lines.div_ceil(4) as usize {
            distributor.write(GICD_IPRIORITYR + 4 * word, DEFAULT_PRIORITY);
        }
        // The first eight target words are read-only and name the calling core.
        let own = distributor.read(GICD_ITARGETSR) & 0xff;
        let targets = own.max(1) * 0x0101_0101;
        for word in 8..lines.div_ceil(4) as usize {
            distributor.write(GICD_ITARGETSR + 4 * word, targets);
        }
        // Level-sensitive. The first two words belong to private interrupts.
        for word in 2..lines.div_ceil(16) as usize {
            distributor.write(GICD_ICFGR + 4 * word, 0);
        }
        distributor.write(GICD_CTLR, 1);
        distributor.sync();

        self.cpu.write(GICC_PMR, PRIORITY_MASK);
        self.cpu.write(GICC_BPR, 0);
        for word in 0..4 {
            self.cpu.write(GICC_APR + 4 * word, 0);
        }
        self.cpu.write(GICC_CTLR, 1);
        self.cpu.sync();
    }

    /// Returns `false` for an ID which the controller does not have, or before `init`.
    pub fn enable(&mut self, id: u32) -> bool {
        self.set(GICD_ISENABLER, id)
    }

    pub fn disable(&mut self, id: u32) -> bool {
        self.set(GICD_ICENABLER, id)
    }

    fn set(&mut self, register: usize, id: u32) -> bool {
        if id >= self.lines {
            return false;
        }
        self.distributor
            .write(register + 4 * (id / 32) as usize, 1 << (id % 32));
        self.distributor.sync();
        true
    }

    /// Takes the most urgent pending interrupt. `None` is a spurious interrupt,
    /// which must not be ended.
    pub fn acknowledge(&mut self) -> Option<Interrupt> {
        let interrupt = Interrupt(self.cpu.read(GICC_IAR));
        self.cpu.sync();
        (interrupt.id() < FIRST_SPECIAL_ID).then_some(interrupt)
    }

    /// Call after the device has stopped requesting the interrupt.
    pub fn end(&mut self, interrupt: Interrupt) {
        self.cpu.write(GICC_EOIR, interrupt.0);
        self.cpu.sync();
    }
}

#[cfg(test)]
mod tests {
    extern crate std;

    use std::vec::Vec;

    use super::super::mct::{self, Mct};
    use super::super::mock::Bank;
    use super::*;

    /// 192 lines, seen from the second core.
    fn gic() -> Gic<Bank, Bank> {
        let mut gic = Gic::new(
            Bank::with(&[(GICD_TYPER, 5), (GICD_ITARGETSR, 0x0202_0202)]),
            Bank::default(),
        );
        gic.init();
        gic
    }

    #[test]
    fn init_clears_every_line_and_routes_to_the_calling_core() {
        let gic = gic();
        let distributor = &gic.distributor;
        for register in [GICD_ICENABLER, GICD_ICPENDR, GICD_ICACTIVER] {
            for word in 0..6 {
                assert_eq!(distributor.value(register + 4 * word), u32::MAX);
            }
            assert!(!distributor.values.contains_key(&(register + 24)));
        }
        assert!(!distributor.values.contains_key(&(GICD_ISENABLER)));
        assert_eq!(distributor.value(GICD_ITARGETSR + 152), 0x0202_0202);
        assert!(distributor
            .writes
            .iter()
            .all(|w| w.0 < 0x800 || w.0 >= 0x820));
        assert_eq!(distributor.value(GICD_IPRIORITYR + 188), DEFAULT_PRIORITY);
        assert_eq!(distributor.writes.first(), Some(&(GICD_CTLR, 0)));
        assert_eq!(distributor.writes.last(), Some(&(GICD_CTLR, 1)));
        // Off first, on only after masks and left-over priorities are set.
        assert_eq!(gic.cpu.writes.first(), Some(&(GICC_CTLR, 0)));
        assert_eq!(gic.cpu.writes.last(), Some(&(GICC_CTLR, 1)));
        assert_eq!(gic.cpu.value(GICC_PMR), PRIORITY_MASK);
    }

    #[test]
    fn enables_one_line_and_rejects_missing_ones() {
        let mut gic = gic();
        gic.distributor.writes.clear();
        assert!(gic.enable(152));
        assert!(gic.disable(30));
        assert!(!gic.enable(192));
        assert_eq!(
            gic.distributor.writes,
            [(GICD_ISENABLER + 16, 1 << 24), (GICD_ICENABLER, 1 << 30)]
        );
    }

    #[test]
    fn a_timer_start_failure_does_not_enable_the_tick_interrupt() {
        let mut timer = Mct::new(Bank::default());
        let mut gic = gic();
        gic.distributor.writes.clear();
        assert_eq!(
            mct::start_and_enable(&mut timer, Some(&mut gic)),
            Err(mct::Timeout)
        );
        let enable = GICD_ISENABLER + 4 * (mct::TICK_INTERRUPT / 32) as usize;
        assert!(!gic
            .distributor
            .writes
            .iter()
            .any(|&(register, _)| register == enable));
    }

    #[test]
    fn ends_only_real_interrupts_with_the_acknowledged_value() {
        let mut gic = gic();
        gic.cpu.writes.clear();
        for spurious in [1023, 1022] {
            gic.cpu.values.insert(GICC_IAR, spurious);
            assert_eq!(gic.acknowledge(), None);
        }
        // A software interrupt sent by core 2 keeps the sender in bits 10..12.
        gic.cpu.values.insert(GICC_IAR, (2 << 10) | 3);
        let interrupt = gic.acknowledge().unwrap();
        assert_eq!(interrupt.id(), 3);
        gic.end(interrupt);
        let ends: Vec<_> = gic.cpu.writes.iter().collect();
        assert_eq!(ends, [&(GICC_EOIR, (2 << 10) | 3)]);
    }
}
