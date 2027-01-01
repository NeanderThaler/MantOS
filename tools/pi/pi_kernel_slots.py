#!/usr/bin/env python3
"""Host-side boot.st8 slot and trial planner for Pi kernel sets.

The binary format and folder numbering come from ``kernel_set.py``. Disk
access is limited to an injected object with ``read`` and ``write``; no mtools,
real disk, or target code is involved.
"""

import sys
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parents[2] / "tools"))

from kernel_set import (
    FOLDERS,
    RUNNING,
    STABLE,
    STAGED,
    STATE_PATH,
    ROLLED_BACK,
    KernelSetError,
    decode_state,
    encode_state,
)


class SlotError(ValueError):
    pass


_MASK64 = (1 << 64) - 1


def initial_state():
    return {
        "sequence": 0,
        "active": 0,
        "fallback": 1,
        "candidate": 3,
        "trial": STABLE,
    }


def validate_state(state):
    """Validate a state dictionary through the existing binary codec."""
    try:
        return decode_state(encode_state(**state))
    except (KernelSetError, TypeError, ValueError, OverflowError) as error:
        raise SlotError(f"invalid boot state: {error}") from error


def _next_sequence(state):
    return (state["sequence"] + 1) & _MASK64


def _candidate_slots():
    return range(3, len(FOLDERS))


def _occupied(occupied):
    try:
        values = set(occupied)
    except TypeError as error:
        raise SlotError("occupied slots must be iterable") from error
    if any(type(slot) is not int or slot not in _candidate_slots() for slot in values):
        raise SlotError("occupied slots must be candidate slot numbers")
    return values


def _free_candidate(active, fallback, occupied):
    reserved = {active, fallback, *occupied}
    return next((slot for slot in _candidate_slots() if slot not in reserved), None)


def free_candidate(state, occupied=()):
    """Return the first free candidate slot, or ``None`` when exhausted."""
    state = validate_state(state)
    return _free_candidate(state["active"], state["fallback"], _occupied(occupied))


def slot_name(slot):
    if type(slot) is not int or not 0 <= slot < len(FOLDERS):
        raise SlotError(f"invalid slot: {slot!r}")
    return FOLDERS[slot]


def stage_state(state, candidate=None, occupied=()):
    """Plan STABLE -> STAGED and allocate a candidate slot."""
    state = validate_state(state)
    if state["trial"] != STABLE:
        raise SlotError("another kernel trial is in progress")
    occupied = _occupied(occupied)
    if candidate is None:
        candidate = free_candidate(state, occupied)
        if candidate is None:
            raise SlotError("no free kernel slot")
    else:
        if type(candidate) is not int or candidate not in _candidate_slots():
            raise SlotError("candidate must be a slot from 3 through 6")
        if candidate in {state["active"], state["fallback"]} or candidate in occupied:
            raise SlotError("candidate slot is already occupied")
    return {
        **state,
        "sequence": _next_sequence(state),
        "candidate": candidate,
        "trial": STAGED,
    }


def begin_state(state):
    """Plan STAGED -> RUNNING when the candidate is entered."""
    state = validate_state(state)
    if state["trial"] != STAGED:
        raise SlotError("trial is not staged")
    return {**state, "sequence": _next_sequence(state), "trial": RUNNING}


def commit_state(state):
    """Plan RUNNING -> STABLE, rotating active/fallback and reusing a slot."""
    state = validate_state(state)
    if state["trial"] != RUNNING:
        raise SlotError("trial is not running")
    active = state["candidate"]
    fallback = state["active"]
    old_fallback = state["fallback"]
    if old_fallback >= 3 and old_fallback not in {active, fallback}:
        candidate = old_fallback
    else:
        candidate = _free_candidate(active, fallback, ())
        if candidate is None:
            raise SlotError("no free kernel slot")
    return {
        "sequence": _next_sequence(state),
        "active": active,
        "fallback": fallback,
        "candidate": candidate,
        "trial": STABLE,
    }


def rollback_state(state):
    """Plan STAGED/RUNNING/ROLLED_BACK -> STABLE without changing slots."""
    state = validate_state(state)
    if state["trial"] not in (STAGED, RUNNING, ROLLED_BACK):
        raise SlotError("trial cannot be rolled back")
    return {**state, "sequence": _next_sequence(state), "trial": STABLE}


def select_folder(state, next_exists=False):
    """Map a state to the folder selected by the existing boot rules."""
    state = validate_state(state)
    if state["trial"] == STABLE:
        return slot_name(state["active"])
    if state["trial"] == STAGED and next_exists:
        return slot_name(state["candidate"])
    if state["trial"] in (RUNNING, ROLLED_BACK):
        return "rollback"
    return slot_name(state["active"])


class SlotPlanner:
    """Persist planned transitions through an injected boot.st8 byte disk."""

    def __init__(self, disk):
        self.disk = disk

    def read(self):
        data = self.disk.read(STATE_PATH)
        if data is None:
            return initial_state()
        try:
            return decode_state(data)
        except (KernelSetError, TypeError, ValueError) as error:
            raise SlotError(f"invalid boot state: {error}") from error

    def write(self, state):
        state = validate_state(state)
        encoded = encode_state(**state)
        if self.disk.write(STATE_PATH, encoded) is False:
            raise SlotError(f"cannot write {STATE_PATH}")
        try:
            if decode_state(self.disk.read(STATE_PATH)) != state:
                raise SlotError("boot.st8 readback mismatch")
        except SlotError:
            raise
        except (KernelSetError, TypeError, ValueError) as error:
            raise SlotError(f"invalid boot.st8 readback: {error}") from error
        return state

    def stage(self, candidate=None, occupied=()):
        return self.write(stage_state(self.read(), candidate, occupied))

    def begin(self):
        return self.write(begin_state(self.read()))

    def commit(self):
        return self.write(commit_state(self.read()))

    def rollback(self):
        return self.write(rollback_state(self.read()))
