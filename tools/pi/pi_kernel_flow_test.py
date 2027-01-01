#!/usr/bin/env python3

from pathlib import Path
import sys
import unittest

sys.path.insert(0, str(Path(__file__).resolve().parent))
import pi_kernel_flow as flow
import pi_kernel_layout as layout
import pi_kernel_slots as slots
sys.path.insert(0, str(Path(__file__).resolve().parents[2] / "tools"))
from kernel_set import RUNNING, STABLE, STATE_PATH, decode_state, encode_state
from pi_kernel_install_test import MockDisk, make_layout


class CorruptStateRestoreDisk(MockDisk):
    def __init__(self):
        super().__init__()
        self.state_writes = 0

    def write(self, path, value):
        if path == STATE_PATH:
            self.state_writes += 1
            if self.state_writes == 1:
                return False
            if self.state_writes == 2:
                return super().write(path, b"corrupt")
        return super().write(path, value)


class ReadbackDisk(MockDisk):
    def __init__(self):
        super().__init__()
        self.readback_armed = False
        self.mismatch_once = False

    def write(self, path, value):
        result = super().write(path, value)
        if path == STATE_PATH and result is not False and self.readback_armed:
            self.mismatch_once = True
        return result

    def read(self, path):
        value = super().read(path)
        if path == STATE_PATH and self.mismatch_once and value is not None:
            self.mismatch_once = False
            self.readback_armed = False
            state = decode_state(value)
            state["sequence"] = (state["sequence"] + 1) & ((1 << 64) - 1)
            return encode_state(**state)
        return value


def candidate_set():
    return make_layout("candidate")[layout.CURRENT]


def seeded_disk(disk_type=MockDisk):
    disk = disk_type()
    old = make_layout("old")
    disk.seed(layout.CURRENT, old[layout.CURRENT])
    disk.seed(layout.FALLBACK, old[layout.FALLBACK])
    disk.files[STATE_PATH] = encode_state(**slots.initial_state())
    return disk, old


class PiKernelFlowTests(unittest.TestCase):
    def test_run_commits_candidate_files_and_state_consistently(self):
        disk, old = seeded_disk()
        candidate = candidate_set()
        result = flow.PiKernelFlow(disk).run(candidate)
        self.assertTrue(result["confirmed"])
        state = decode_state(disk.files[STATE_PATH])
        self.assertEqual(state["trial"], STABLE)
        self.assertEqual((state["active"], state["fallback"]), (3, 0))
        installer = flow.PiKernelInstaller(disk)
        self.assertEqual(installer.read_set("a"), candidate)
        self.assertEqual(installer.read_set("next"), candidate)
        self.assertEqual(installer.read_set(layout.CURRENT), old[layout.CURRENT])
        self.assertEqual(installer.read_set(layout.FALLBACK), old[layout.FALLBACK])

    def test_stage_begin_rollback_keeps_slot_files_and_restores_state(self):
        disk, old = seeded_disk()
        planner = flow.PiKernelFlow(disk)
        candidate = candidate_set()
        planner.stage(candidate)
        planner.begin()
        self.assertEqual(decode_state(disk.files[STATE_PATH])["trial"], RUNNING)
        result = planner.rollback()
        self.assertFalse(result["confirmed"])
        state = decode_state(disk.files[STATE_PATH])
        self.assertEqual(state["trial"], STABLE)
        self.assertEqual((state["active"], state["fallback"]), (0, 1))
        installer = flow.PiKernelInstaller(disk)
        self.assertEqual(installer.read_set("a"), candidate)
        self.assertEqual(installer.read_set(layout.CURRENT), old[layout.CURRENT])
        self.assertEqual(installer.read_set(layout.FALLBACK), old[layout.FALLBACK])

    def test_failed_state_write_does_not_confirm_and_restores_everything(self):
        disk, _ = seeded_disk()
        before = dict(disk.files)
        directories = set(disk.directories)
        disk.fail_write_once.add(STATE_PATH)
        with self.assertRaisesRegex(flow.FlowError, "cannot write.*boot.st8"):
            flow.PiKernelFlow(disk).run(candidate_set())
        self.assertEqual(disk.files, before)
        self.assertEqual(disk.directories, directories)
        self.assertEqual(decode_state(disk.files[STATE_PATH])["trial"], STABLE)

    def test_state_restore_readback_error_is_not_accepted(self):
        disk, _ = seeded_disk(CorruptStateRestoreDisk)
        with self.assertRaisesRegex(flow.FlowError, "rollback incomplete"):
            flow.PiKernelFlow(disk).run(candidate_set())

    def test_rollback_readback_failure_is_visible_and_restores_running_state(self):
        disk, _ = seeded_disk(ReadbackDisk)
        planner = flow.PiKernelFlow(disk)
        planner.stage(candidate_set())
        planner.begin()
        before = decode_state(disk.files[STATE_PATH])
        disk.readback_armed = True
        with self.assertRaisesRegex(flow.FlowError, "readback mismatch"):
            planner.rollback()
        self.assertEqual(decode_state(disk.files[STATE_PATH]), before)
        self.assertEqual(before["trial"], RUNNING)


if __name__ == "__main__":
    unittest.main()
