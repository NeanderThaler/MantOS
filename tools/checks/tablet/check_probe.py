"""Runs the phase 0 test image in an emulated Cortex-A15 before it goes to the tablet.

The emulator has no Exynos devices: the power management unit and the watchdog
are plain memory whose writes are recorded.
"""

import importlib.util
import pathlib
import struct
import subprocess
import sys
import tempfile
import unittest

from unicorn import (Uc, UC_ARCH_ARM, UC_HOOK_INSN_INVALID, UC_HOOK_MEM_READ, UC_HOOK_MEM_WRITE,
                     UC_MODE_ARM)
from unicorn.arm_const import (UC_ARM_REG_CP_REG, UC_ARM_REG_CPSR, UC_ARM_REG_LR, UC_ARM_REG_SP,
                               UC_ARM_REG_PC, UC_ARM_REG_R0, UC_ARM_REG_R2, UC_ARM_REG_SPSR,
                               UC_CPU_ARM_CORTEX_A15)

_BUILD_PATH = pathlib.Path(__file__).resolve().parents[3] / "tools/build/tablet_build.py"
_BUILD_SPEC = importlib.util.spec_from_file_location("tablet_build", _BUILD_PATH)
build = importlib.util.module_from_spec(_BUILD_SPEC)
_BUILD_SPEC.loader.exec_module(build)
image = build.image

LOAD = build.LOAD_ADDRESS
TABLE = 0x20100000
PMU = 0x10040000
WDT = 0x101D0000
CONSOLE = 0x40000000
CONSOLE_SIZE = 0x200000
SAVED = 0x20400000
EMMC = 0x12200000
GATE = 0x10020944
GPIO_T = 0x13410000
GPIO_KEYS = 0x13400c00
FSYS = [0x10020244, 0x10020340, 0x1002054c, 0x10020840]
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
            cls.kernels["emmc"] = image.unpack(build.assemble(
                out, "snapshot", RUN, emmc_snapshot=True).read_bytes())[0]
            obj, elf = out / "one-shot.o", out / "one-shot.elf"
            build.assemble_object(obj, RUN, EMMC_BOOTSTRAP=1, EMMC_EXIT=1)
            subprocess.run([build.PREFIX + "ld", "-n", "-Ttext", hex(LOAD), "-e", "_start",
                            "-o", elf, obj], check=True)
            cls.kernels["one-shot"] = image.unpack(build.pack(out, "one-shot", RUN, elf).read_bytes())[0]
            build.assemble_object(obj, RUN, EMMC_BOOTSTRAP=1, EMMC_DEFAULT=1,
                                  EMMC_LBA0=0, EMMC_STATUS_RCA=1, EMMC_EXIT=1)
            subprocess.run([build.PREFIX + "ld", "-n", "-Ttext", hex(LOAD), "-e", "_start",
                            "-o", elf, obj], check=True)
            cls.kernels["default"] = image.unpack(build.pack(out, "default", RUN, elf).read_bytes())[0]
            build.assemble_object(obj, RUN, EMMC_BOOTSTRAP=1, EMMC_RUNTIME_TRIAL=1,
                                  EMMC_STATUS_RCA=1, EMMC_EXIT=1, EMMC_KEYS=1)
            subprocess.run([build.PREFIX + "ld", "-n", "-Ttext", hex(LOAD), "-e", "_start",
                            "--defsym=__stack_top=0x20020000",
                            "-o", elf, obj], check=True)
            cls.kernels["runtime-trial"] = image.unpack(build.pack(out, "runtime-trial", RUN, elf).read_bytes())[0]

    def run_probe(self, hang=False, mmu=False, old_log=b"", console=None,
                  gate=0, version=0x240a, accesses=None, trial=0, entry_r0=0):
        uc = Uc(UC_ARCH_ARM, UC_MODE_ARM)
        uc.ctl_set_cpu_model(UC_CPU_ARM_CORTEX_A15)
        for start, size in ((0x20000000, 0x200000), (SAVED, 0x11000), (CONSOLE, CONSOLE_SIZE),
                            (PMU, 0x1000), (WDT, 0x1000)):
            uc.mem_map(start, size)
        uc.mem_write(LOAD, self.kernels[hang])
        uc.mem_write(CONSOLE, console if console is not None else
                     struct.pack("<4sII", b"DBGC", len(old_log), len(old_log)) + old_log)
        if hang == "runtime-trial" and old_log:
            uc.mem_write(PARITY, b"\x5a" * (256 * 1024 // 128 * 16))
            uc.mem_write(HEADER_PARITY, b"\x5a" * 16)
        uc.mem_write(PMU + 0x408, struct.pack("<II", 0xFFFFFFFF, 0xFFFFFFFF))
        uc.mem_write(CONSOLE + 0x100000, struct.pack("<I", trial))
        if accesses is not None:
            uc.mem_map(GATE & ~0xfff, 0x1000)
            uc.mem_map(EMMC, 0x2000)
            uc.mem_map(GPIO_T, 0x1000)
            uc.mem_map(GPIO_KEYS & ~0xfff, 0x1000)
            uc.mem_write(GATE, struct.pack("<I", gate))
            uc.mem_write(EMMC + 0x6c, struct.pack("<I", version))
        if mmu:
            # Identity map of 1 MiB sections, as the bootloader leaves it.
            uc.mem_write(TABLE, b"".join(struct.pack("<I", n << 20 | 3 << 10 | 2)
                                         for n in range(4096)))
            uc.reg_write(UC_ARM_REG_CP_REG, (15, 0, 0, 3, 0, 0, 0, 0xFFFFFFFF))
            uc.reg_write(UC_ARM_REG_CP_REG, (15, 0, 0, 2, 0, 0, 0, TABLE))
            sctlr(uc, sctlr(uc) | ON)
        uc.reg_write(UC_ARM_REG_R0, entry_r0)
        uc.reg_write(UC_ARM_REG_R2, 0x40000100)
        uc.reg_write(UC_ARM_REG_SP, 0)
        writes = []

        def record(uc, access, address, size, value, _):
            if PMU <= address < PMU + 0x1000 or WDT <= address < WDT + 0x1000 or address == CONSOLE:
                writes.append((address, value))
                if address == PMU + 0x400:
                    uc.emu_stop()

        def track(uc, access, address, size, value, _):
            self.assertTrue(writes[-1][0] == WDT and writes[-1][1] & 0x21 == 0x21)
            accesses.append((address, size))

        def forbid_write(*_):
            self.fail("probe wrote to the CMU or eMMC host")

        uc.hook_add(UC_HOOK_MEM_WRITE, record)
        if hang == "runtime-trial":
            def check_console_start(uc, access, address, size, value, data):
                published_size, = struct.unpack("<I", uc.mem_read(CONSOLE + 8, 4))
                self.assertLessEqual(value, published_size)

            uc.hook_add(UC_HOOK_MEM_WRITE, check_console_start,
                        begin=CONSOLE + 4, end=CONSOLE + 4)
        if hang == "runtime-trial":
            def tick_watchdog(uc, *_):
                count, = struct.unpack("<I", uc.mem_read(WDT + 8, 4))
                uc.mem_write(WDT + 8, struct.pack("<I", max(0, count - 160)))

            uc.hook_add(UC_HOOK_MEM_READ, tick_watchdog, begin=WDT + 8, end=WDT + 8)
        if accesses is not None:
            for first, last in ((GATE & ~0xfff, GATE | 0xfff), (EMMC, EMMC + 0x1fff),
                                (GPIO_T, GPIO_T + 0xfff)):
                uc.hook_add(UC_HOOK_MEM_READ, track, begin=first, end=last)
                uc.hook_add(UC_HOOK_MEM_WRITE, forbid_write, begin=first, end=last)
            uc.hook_add(UC_HOOK_MEM_READ, lambda _, access, address, size, value, data:
                        accesses.append((address, size)), begin=GPIO_KEYS, end=GPIO_KEYS + 0xff)
        uc.hook_add(UC_HOOK_INSN_INVALID, undefined_instruction)
        uc.emu_start(LOAD, 0, count=2_000_000)
        return uc, writes

    def test_internal_one_shot_does_not_reenter_without_a_valid_log(self):
        for mark, r0 in ((0x54524941, 0), (0x4641494c, 0), (0x54524941, 0x524c4f44), (0, 0x524c4f44)):
            uc, writes = self.run_probe(hang="one-shot", trial=mark, entry_r0=r0)
            self.assertEqual(writes[-1], (PMU + 0x400, 1))
            self.assertFalse(any(WDT <= address < WDT + 0x1000 for address, _ in writes))
            self.assertEqual(struct.unpack("<I", uc.mem_read(CONSOLE + 0x100000, 4))[0],
                             mark if r0 else 0x4641494c)

    def test_default_loader_parks_instead_of_resetting(self):
        for mark in (0, 0x54524941, 0x4641494c):
            with self.subTest(mark=mark):
                uc, writes = self.run_probe(hang="default", trial=mark, accesses=[])
                self.assertEqual(writes[-1], (WDT, 0))
                self.assertNotIn((PMU + 0x400, 1), writes)
                self.assertIn(b"INTERNAL DEFAULT PARKED", bytes(uc.mem_read(CONSOLE + 12, 8192)))

    def test_runtime_trial_refusal_and_watchdog_reentry_request_normal_boot(self):
        for mark in (0, 0x54524941, 0x4641494c):
            with self.subTest(mark=mark):
                old = b"\nMANTOS loader stage\n" if mark else b""
                accesses = []
                uc, writes = self.run_probe(hang="runtime-trial", trial=mark, old_log=old,
                                            accesses=accesses)
                self.assertEqual(writes[-1], (PMU + 0x400, 1))
                self.assertIn((PMU + 0x80c, 0x12345670), writes)
                self.assertIn("EMMC EXIT requesting PMU SWRESET", self.log(uc))
                if mark:
                    self.assertTrue(accesses)
                    self.assertTrue(all(GPIO_KEYS <= address <= GPIO_KEYS + 0xff
                                        for address, _ in accesses))
                    self.assertIn("loader stage", self.log(uc))
                    self.assertNotIn((WDT, 0), writes)
                else:
                    self.assertIn((GATE, 4), accesses)
                    self.assertNotEqual([v for a, v in writes if a == WDT][-1], 0)

    def test_runtime_trial_ignores_retained_marker_after_linux_boot(self):
        for mark in (0x54524941, 0x4641494c):
            with self.subTest(mark=mark):
                accesses = []
                uc, writes = self.run_probe(hang="runtime-trial", trial=mark,
                                            old_log=b"[    0.000000] Linux\n",
                                            accesses=accesses)
                self.assertIn((GATE, 4), accesses)
                self.assertIn("EMMC CMD13 begin", self.log(uc))
                self.assertEqual(writes[-1], (PMU + 0x400, 1))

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

    def test_emmc_snapshot_reads_only_allowlisted_registers_after_watchdog(self):
        accesses = []
        uc, writes = self.run_probe(hang="emmc", mmu=True, gate=1 << 12, accesses=accesses)
        first = [GATE, *FSYS] + [EMMC + reg for reg in
                                 (0x6c, 0x70, 0x10, 0x08, 0x18, 0x48,
                                  0x00, 0x04, 0x2c, 0x74, 0x80, 0x9c)]
        last = [GPIO_T + reg for reg in (0, 4, 0x60)] + [EMMC + reg for reg in
                                                       (0x1010, 0x1200, 0x1204, 0x120c)]
        self.assertEqual(accesses, [(address, 4) for address in first + last])
        self.assertIn("EMMC SNAPSHOT complete (not a media read)", self.log(uc))
        self.assertEqual(writes[-1], (PMU + 0x400, 1))
        after, _ = self.run_probe(hang="emmc", console=bytes(uc.mem_read(CONSOLE, CONSOLE_SIZE)))
        self.assertIn("returning to Linux", self.log(after))

    def test_emmc_snapshot_stops_on_gate_or_invalid_version(self):
        for gate, version, offsets, reason in (
            (0, 0x240a, [], "bus clock gated"),
            (1 << 12, 0, [0x6c], "invalid host version"),
            (1 << 12, 0xffffffff, [0x6c], "invalid host version"),
        ):
            with self.subTest(gate=gate, version=version):
                accesses = []
                uc, writes = self.run_probe(hang="emmc", gate=gate, version=version,
                                            accesses=accesses)
                expected = [GATE, *(FSYS if gate else [])] + [EMMC + reg for reg in offsets]
                self.assertEqual(accesses, [(address, 4) for address in expected])
                self.assertIn(reason, self.log(uc))
                self.assertNotIn("EMMC SNAPSHOT complete", self.log(uc))
                self.assertEqual(writes[-1], (PMU + 0x400, 1))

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


if __name__ == "__main__":
    sys.dont_write_bytecode = True
    unittest.main()
