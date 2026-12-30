"""Runs the phase 0 test image in an emulated Cortex-A15 before it goes to the tablet.

The emulator has no Exynos devices: the power management unit and the watchdog
are plain memory whose writes are recorded.
"""

import pathlib
import struct
import sys
import tempfile
import unittest

from unicorn import (Uc, UC_ARCH_ARM, UC_HOOK_INSN_INVALID, UC_HOOK_MEM_WRITE,
                     UC_MODE_ARM)
from unicorn.arm_const import (UC_ARM_REG_CP_REG, UC_ARM_REG_CPSR, UC_ARM_REG_LR,
                               UC_ARM_REG_PC, UC_ARM_REG_R0, UC_ARM_REG_R2, UC_ARM_REG_SPSR,
                               UC_CPU_ARM_CORTEX_A15)

import build
import image

LOAD = build.LOAD_ADDRESS
TABLE = 0x20100000
PMU = 0x10040000
WDT = 0x101D0000
CONSOLE = 0x40000000
CONSOLE_SIZE = 0x200000
SAVED_LOG = 0x20400000
TRIAL_WORD = CONSOLE + 0x100000
# The reader's own arithmetic (persistent_ram.c): 16 parity bytes per 128 bytes.
ROOM = CONSOLE_SIZE - 12
BLOCKS = -(-(ROOM - 16) // (128 + 16))
PARITY = CONSOLE + 12 + ROOM - (BLOCKS + 1) * 16
HEADER_PARITY = PARITY + BLOCKS * 16
RUN = 0x12AB34CD
# SCTLR: MMU, data cache, instruction cache
ON = 1 | 1 << 2 | 1 << 12


def sctlr(uc, value=None):
    register = (15, 0, 0, 1, 0, 0, 0)
    if value is None:
        return uc.reg_read(UC_ARM_REG_CP_REG, register)
    uc.reg_write(UC_ARM_REG_CP_REG, register + (value,))


def undefined_instruction(uc, _):
    """Enters the undefined instruction exception, which the emulator does not do."""
    status = uc.reg_read(UC_ARM_REG_CPSR)
    address = uc.reg_read(UC_ARM_REG_PC)
    vectors = uc.reg_read(UC_ARM_REG_CP_REG, (15, 0, 0, 12, 0, 0, 0))
    uc.reg_write(UC_ARM_REG_CPSR, status & ~0x1F | 0x1B | 0x80)
    uc.reg_write(UC_ARM_REG_SPSR, status)
    uc.reg_write(UC_ARM_REG_LR, address + 4)
    uc.reg_write(UC_ARM_REG_PC, vectors + 4)
    return True


class Probe(unittest.TestCase):
    @classmethod
    def setUpClass(cls):
        with tempfile.TemporaryDirectory() as directory:
            out = pathlib.Path(directory)
            cls.kernels = {hang: image.unpack(build.assemble(out, f"p{hang:d}", RUN, hang)
                                              .read_bytes())[0]
                           for hang in (False, True)}

    def run_probe(self, hang=False, mmu=False, old_log=b"", console=None, trial=False):
        uc = Uc(UC_ARCH_ARM, UC_MODE_ARM)
        uc.ctl_set_cpu_model(UC_CPU_ARM_CORTEX_A15)
        for start, size in ((0x20000000, 0x200000), (SAVED_LOG, 0x11000),
                            (CONSOLE, CONSOLE_SIZE),
                            (PMU, 0x1000), (WDT, 0x1000)):
            uc.mem_map(start, size)
        uc.mem_write(LOAD, self.kernels[hang])
        uc.mem_write(CONSOLE, console if console is not None else
                     struct.pack("<4sII", b"DBGC", len(old_log), len(old_log)) + old_log)
        if trial:
            uc.mem_write(TRIAL_WORD, b"AIRT")  # TRIA in the little-endian word
        uc.mem_write(PMU + 0x408, struct.pack("<II", 0xFFFFFFFF, 0xFFFFFFFF))
        if mmu:
            # Identity map of 1 MiB sections, as the bootloader leaves it.
            uc.mem_write(TABLE, b"".join(struct.pack("<I", n << 20 | 3 << 10 | 2)
                                         for n in range(4096)))
            uc.reg_write(UC_ARM_REG_CP_REG, (15, 0, 0, 3, 0, 0, 0, 0xFFFFFFFF))
            uc.reg_write(UC_ARM_REG_CP_REG, (15, 0, 0, 2, 0, 0, 0, TABLE))
            sctlr(uc, sctlr(uc) | ON)
        uc.reg_write(UC_ARM_REG_R0, 0)
        uc.reg_write(UC_ARM_REG_R2, 0x40000100)
        writes = []

        def record(uc, access, address, size, value, _):
            if PMU <= address < PMU + 0x1000 or WDT <= address < WDT + 0x1000 or address == CONSOLE:
                writes.append((address, value))
                if address == PMU + 0x400:
                    uc.emu_stop()

        uc.hook_add(UC_HOOK_MEM_WRITE, record)
        uc.hook_add(UC_HOOK_INSN_INVALID, undefined_instruction)
        uc.emu_start(LOAD, 0, count=2_000_000)
        return uc, writes

    def log(self, uc):
        """What LineageOS will show: data from start to size, then from 0 to start."""
        signature, start, size = struct.unpack("<4sII", uc.mem_read(CONSOLE, 12))
        self.assertEqual(signature, b"DBGC")
        self.assertLessEqual(start, size)
        data = bytes(uc.mem_read(CONSOLE + 12, size))
        # Every block in use has spoiled check bytes, so nothing gets "corrected".
        self.assertEqual(uc.mem_read(PARITY, (size + 127) // 128 * 16),
                         b"\x5a" * ((size + 127) // 128 * 16))
        self.assertEqual(uc.mem_read(HEADER_PARITY, 16), b"\x5a" * 16)
        return (data[start:] + data[:start]).decode("ascii")

    def test_reports_and_restarts_from_the_bootloader_state(self):
        for mmu in (False, True):
            with self.subTest(mmu=mmu):
                uc, writes = self.run_probe(mmu=mmu)
                # The next start is normal before anything else can go wrong.
                self.assertEqual(writes[:2], [(PMU + 0x808, 0x12345678), (PMU + 0x80C, 0x12345670)])
                self.assertEqual(writes[-1], (PMU + 0x400, 1))
                self.assertEqual(sctlr(uc) & ON, 0)
                text = self.log(uc)
                self.assertIn(f"MANTOS {RUN:08x} started cpsr=", text)
                self.assertIn("r2=40000100 pc=20008000", text)
                self.assertIn(f"MANTOS {RUN:08x} restarting", text)
                self.assertNotIn("exception", text)
                entry = int(text.split("sctlr=")[1][:8], 16)
                self.assertEqual(entry & ON, ON if mmu else 0)

    def test_watchdog_is_unmasked_and_armed_and_hang_waits_for_it(self):
        uc, writes = self.run_probe(hang=True, mmu=True)
        self.assertIn((PMU + 0x408, 0xFFFFFFFE), writes)
        self.assertIn((PMU + 0x40C, 0xFFFFFFFE), writes)
        self.assertEqual([w for w in writes if w[0] == WDT][-1][1] & 0x21, 0x21)
        self.assertNotIn((PMU + 0x400, 1), writes)
        self.assertIn("hanging on purpose", self.log(uc))

    def test_replaces_the_log_of_the_last_linux_run(self):
        uc, _ = self.run_probe(old_log=b"Restarting system with command 'recovery'.\n" * 100)
        self.assertTrue(self.log(uc).startswith(f"\nMANTOS {RUN:08x} started"))

    def test_second_start_without_linux_returns_at_once(self):
        # As after a watchdog reset, which keeps the bootloader on the recovery partition.
        before = self.run_probe(hang=True)[0]
        first = self.log(before)
        for hang in (False, True):
            with self.subTest(hang=hang):
                uc, writes = self.run_probe(hang=hang, mmu=True,
                                            console=bytes(before.mem_read(CONSOLE, CONSOLE_SIZE)))
                self.assertEqual(writes[-1], (PMU + 0x400, 1))
                self.assertIn((PMU + 0x80C, 0x12345670), writes)
                self.assertFalse([w for w in writes if WDT <= w[0] < WDT + 0x1000])
                text = self.log(uc)
                self.assertTrue(text.startswith(first))
                self.assertIn("returning to Linux", text[len(first):])

    def test_watchdog_restart_of_a_trial_marks_recovery_fallback(self):
        before = self.run_probe(hang=True)[0]
        uc, writes = self.run_probe(trial=True,
                                    console=bytes(before.mem_read(CONSOLE, CONSOLE_SIZE)))
        self.assertEqual(uc.mem_read(TRIAL_WORD, 4), b"LIAF")
        self.assertIn((WDT, 0), writes)
        self.assertIn("watchdog armed", self.log(uc))


if __name__ == "__main__":
    sys.dont_write_bytecode = True
    unittest.main()
