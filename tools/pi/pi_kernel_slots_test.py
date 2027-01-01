#!/usr/bin/env python3

from pathlib import Path
import sys
import unittest

sys.path.insert(0, str(Path(__file__).resolve().parent))
import pi_kernel_slots as slots
sys.path.insert(0, str(Path(__file__).resolve().parents[2] / "tools"))
from kernel_set import (
    RUNNING,
    STABLE,
    STAGED,
    STATE_PATH,
    ROLLED_BACK,
    KernelSetError,
    decode_state,
    encode_state,
)


class MockDisk:
    def __init__(self, state=None):
        self.files = {}
        self.writes = []
        self.fail_write = False
        self.readback_mismatch = False
        if state is not None:
            self.files[STATE_PATH] = encode_state(**state)

    def read(self, path):
        if path == STATE_PATH and self.readback_mismatch:
            current = decode_state(self.files[STATE_PATH])
            current["sequence"] += 1
            return encode_state(**current)
        return self.files.get(path)

    def write(self, path, value):
        if self.fail_write:
            return False
        self.files[path] = bytes(value)
        self.writes.append(path)
        return True


def state(trial=STABLE, sequence=7, active=0, fallback=1, candidate=3):
    return {
        "sequence": sequence,
        "active": active,
        "fallback": fallback,
        "candidate": candidate,
        "trial": trial,
    }


class PiKernelSlotTests(unittest.TestCase):
    def test_codec_and_full_trial_transition(self):
        initial = state()
        self.assertEqual(decode_state(encode_state(**initial)), initial)
        staged = slots.stage_state(initial)
        self.assertEqual((staged["candidate"], staged["trial"]), (3, STAGED))
        self.assertEqual(staged["sequence"], 8)
        running = slots.begin_state(staged)
        self.assertEqual((running["trial"], running["sequence"]), (RUNNING, 9))
        committed = slots.commit_state(running)
        self.assertEqual(
            committed,
            state(STABLE, 10, active=3, fallback=0, candidate=4),
        )
        self.assertEqual(slots.select_folder(committed), "a")

    def test_rollback_and_selection_rules(self):
        staged = slots.stage_state(state())
        self.assertEqual(slots.select_folder(staged, next_exists=True), "a")
        self.assertEqual(slots.select_folder(staged, next_exists=False), "current")
        for trial in (STAGED, RUNNING, ROLLED_BACK):
            with self.subTest(trial=trial):
                current = state(trial=trial, candidate=4)
                rolled = slots.rollback_state(current)
                self.assertEqual(rolled["trial"], STABLE)
                self.assertEqual(rolled["active"], 0)
                self.assertEqual(rolled["fallback"], 1)
                self.assertEqual(rolled["candidate"], 4)
                self.assertEqual(rolled["sequence"], 8)
                expected = "current" if trial == STAGED else "rollback"
                self.assertEqual(slots.select_folder(current), expected)

    def test_slot_allocation_exhaustion_and_invalid_transitions(self):
        self.assertEqual(slots.free_candidate(state(active=3, fallback=4, candidate=5)), 5)
        self.assertEqual(slots.free_candidate(state(active=3, fallback=4, candidate=5), {5, 6}), None)
        self.assertIsNone(slots.free_candidate(state(active=3, fallback=4, candidate=5), range(3, 7)))
        with self.assertRaisesRegex(slots.SlotError, "no free kernel slot"):
            slots.stage_state(state(active=3, fallback=4, candidate=5), occupied={5, 6})
        with self.assertRaises(slots.SlotError):
            slots.stage_state(state(trial=RUNNING))
        with self.assertRaises(slots.SlotError):
            slots.begin_state(state())
        with self.assertRaises(slots.SlotError):
            slots.commit_state(state(trial=STAGED))
        with self.assertRaises(slots.SlotError):
            slots.rollback_state(state())
        with self.assertRaises(slots.SlotError):
            slots.stage_state(state(), candidate=1)
        with self.assertRaises(slots.SlotError):
            slots.stage_state(state(), candidate=3, occupied={3})
        with self.assertRaises(slots.SlotError):
            slots.validate_state(state(active=2))

    def test_sequence_wrap_and_commit_slot_reuse(self):
        wrapped = slots.begin_state(state(trial=STAGED, sequence=(1 << 64) - 1))
        self.assertEqual(wrapped["sequence"], 0)
        running = state(trial=RUNNING, active=3, fallback=4, candidate=5)
        committed = slots.commit_state(running)
        self.assertEqual((committed["active"], committed["fallback"], committed["candidate"]),
                         (5, 3, 4))
        self.assertEqual(committed["trial"], STABLE)

    def test_mock_disk_read_write_and_failures(self):
        disk = MockDisk()
        planner = slots.SlotPlanner(disk)
        staged = planner.stage()
        self.assertEqual(staged["trial"], STAGED)
        self.assertEqual(decode_state(disk.files[STATE_PATH]), staged)
        self.assertEqual(planner.begin()["trial"], RUNNING)
        disk.fail_write = True
        with self.assertRaisesRegex(slots.SlotError, "cannot write"):
            planner.commit()
        disk.fail_write = False
        disk.readback_mismatch = True
        with self.assertRaisesRegex(slots.SlotError, "readback mismatch"):
            planner.commit()
        disk.readback_mismatch = False
        disk.files[STATE_PATH] = b"damaged"
        with self.assertRaisesRegex(slots.SlotError, "invalid boot state"):
            planner.read()
        with self.assertRaises(KernelSetError):
            decode_state(b"damaged")


if __name__ == "__main__":
    unittest.main()
