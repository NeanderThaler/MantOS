#!/usr/bin/env python3
"""Host-side integration of Pi kernel-set files and boot.st8 trials.

Staging writes ``next`` and the selected candidate slot. Commit and rollback
only change boot.st8; the existing slot files are then checked against the
new active/fallback state. All disk access goes through the injected mock or
future byte-disk adapter.
"""

import sys
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parents[2] / "tools"))

from kernel_set import FOLDERS, STATE_PATH
from pi_kernel_install import InstallError, PiKernelInstaller
from pi_kernel_layout import KERNEL_ROOT, LayoutError, verify_set
from pi_kernel_slots import (
    SlotError,
    SlotPlanner,
    begin_state,
    commit_state,
    rollback_state,
    slot_name,
    stage_state,
)


class FlowError(ValueError):
    pass


def _folder_path(folder):
    return KERNEL_ROOT if folder == KERNEL_ROOT else f"{KERNEL_ROOT}/{folder}"


def _file_path(folder, name):
    return f"{_folder_path(folder)}/{name}"


class _Journal:
    """Record operations while delegating to the same injected disk."""

    def __init__(self, disk):
        self.disk = disk
        self.file_ops = []
        self.directory_ops = []

    def __getattr__(self, name):
        return getattr(self.disk, name)

    def write(self, path, value):
        self.file_ops.append(("write", path))
        return self.disk.write(path, value)

    def delete(self, path):
        self.file_ops.append(("delete", path))
        return self.disk.delete(path)

    def mkdir(self, path):
        self.directory_ops.append(("mkdir", path))
        return self.disk.mkdir(path)

    def rmdir(self, path):
        self.directory_ops.append(("rmdir", path))
        return self.disk.rmdir(path)


class PiKernelFlow:
    """Execute small file/state transactions with best-effort compensation."""

    def __init__(self, disk):
        self.disk = disk
        self.installer = PiKernelInstaller(disk)
        self.slots = SlotPlanner(disk)

    def _restore(self, journal, originals, directories):
        errors = []
        seen = set()
        for _, path in reversed(journal.file_ops):
            if path in seen:
                continue
            seen.add(path)
            original = originals[path]
            try:
                if original is None:
                    if self.disk.read(path) is not None:
                        self.disk.delete(path)
                    if self.disk.read(path) is not None:
                        errors.append(f"cannot remove new file: {path}")
                else:
                    self.disk.write(path, original)
                    if self.disk.read(path) != original:
                        errors.append(f"cannot restore file: {path}")
            except Exception as error:
                errors.append(f"{path}: {error}")
        seen.clear()
        for _, path in reversed(journal.directory_ops):
            if path in seen:
                continue
            seen.add(path)
            try:
                if directories[path]:
                    if not self.disk.is_directory(path):
                        self.disk.mkdir(path)
                    if not self.disk.is_directory(path):
                        errors.append(f"cannot restore directory: {path}")
                else:
                    if self.disk.is_directory(path):
                        self.disk.rmdir(path)
                    if self.disk.is_directory(path):
                        errors.append(f"cannot remove new directory: {path}")
            except Exception as error:
                errors.append(f"{path}: {error}")
        return errors

    def _transaction(self, paths, folders, operation):
        for operation_name in ("delete", "rmdir"):
            if not callable(getattr(self.disk, operation_name, None)):
                raise FlowError(f"transactional disk requires {operation_name}()")
        paths = set(paths) | {STATE_PATH}
        originals = {}
        for path in sorted(paths):
            value = self.disk.read(path)
            originals[path] = None if value is None else bytes(value)
        directories = {}
        for folder in {KERNEL_ROOT, *folders}:
            path = _folder_path(folder)
            directories[path] = self.disk.is_directory(path)
        journal = _Journal(self.disk)
        try:
            return operation(PiKernelInstaller(journal), SlotPlanner(journal))
        except Exception as error:
            rollback_errors = self._restore(journal, originals, directories)
            if rollback_errors:
                raise FlowError(
                    f"{error}; rollback incomplete: {'; '.join(rollback_errors)}"
                ) from error
            raise FlowError(str(error)) from error

    def stage(self, candidate_set, candidate=None, occupied=()):
        """Write a candidate set and plan STABLE -> STAGED atomically-ish."""
        verify_set(candidate_set)
        planned = stage_state(self.slots.read(), candidate, occupied)
        folder = slot_name(planned["candidate"])
        paths = {STATE_PATH}
        for name in candidate_set:
            paths.add(_file_path("next", name))
            paths.add(_file_path(folder, name))

        def operation(installer, slots):
            installer.install_sets({"next": candidate_set, folder: candidate_set})
            slots.write(planned)
            if installer.read_set("next") != candidate_set:
                raise FlowError("next set does not match candidate")
            if installer.read_set(folder) != candidate_set:
                raise FlowError("candidate slot does not match candidate")
            if slots.read() != planned:
                raise FlowError("staged state readback mismatch")
            return planned

        return self._transaction(paths, {"next", folder}, operation)

    def begin(self):
        """Plan STAGED -> RUNNING and verify the staged files remain present."""
        current = self.slots.read()
        planned = begin_state(current)
        folder = slot_name(current["candidate"])

        def operation(installer, slots):
            slots.write(planned)
            if installer.read_set("next") != installer.read_set(folder):
                raise FlowError("candidate files differ at RUNNING")
            if slots.read() != planned:
                raise FlowError("running state readback mismatch")
            return planned

        return self._transaction({STATE_PATH}, {"next", folder}, operation)

    def commit(self):
        """Confirm RUNNING -> STABLE only after state and slot-file checks."""
        current = self.slots.read()
        planned = commit_state(current)
        candidate_folder = slot_name(current["candidate"])
        active_folder = slot_name(current["active"])
        candidate_set = self.installer.read_set(candidate_folder)
        active_set = self.installer.read_set(active_folder)

        def operation(installer, slots):
            slots.write(planned)
            if installer.read_set(slot_name(planned["active"])) != candidate_set:
                raise FlowError("committed active set mismatch")
            if installer.read_set(slot_name(planned["fallback"])) != active_set:
                raise FlowError("committed fallback set mismatch")
            if slots.read() != planned:
                raise FlowError("committed state readback mismatch")
            return {"confirmed": True, "state": planned}

        return self._transaction(
            {STATE_PATH}, {candidate_folder, active_folder}, operation
        )

    def rollback(self):
        """Plan STAGED/RUNNING/ROLLED_BACK -> STABLE without file rotation."""
        current = self.slots.read()
        planned = rollback_state(current)
        active_folder = slot_name(current["active"])
        fallback_folder = slot_name(current["fallback"])
        active_set = self.installer.read_set(active_folder)
        fallback_set = self.installer.read_set(fallback_folder)

        def operation(installer, slots):
            slots.write(planned)
            if installer.read_set(active_folder) != active_set:
                raise FlowError("rollback active set mismatch")
            if installer.read_set(fallback_folder) != fallback_set:
                raise FlowError("rollback fallback set mismatch")
            if slots.read() != planned:
                raise FlowError("rollback state readback mismatch")
            return {"confirmed": False, "state": planned}

        return self._transaction(
            {STATE_PATH}, {active_folder, fallback_folder}, operation
        )

    def run(self, candidate_set, candidate=None, occupied=()):
        """Stage, enter and commit in one compensating file/state transaction."""
        verify_set(candidate_set)
        current = self.slots.read()
        staged = stage_state(current, candidate, occupied)
        running = begin_state(staged)
        committed = commit_state(running)
        folder = slot_name(staged["candidate"])
        active_folder = slot_name(current["active"])
        active_set = self.installer.read_set(active_folder)
        paths = {STATE_PATH}
        for name in candidate_set:
            paths.add(_file_path("next", name))
            paths.add(_file_path(folder, name))

        def operation(installer, slots):
            installer.install_sets({"next": candidate_set, folder: candidate_set})
            slots.write(staged)
            slots.write(running)
            if installer.read_set("next") != candidate_set:
                raise FlowError("next set does not match candidate")
            if installer.read_set(folder) != candidate_set:
                raise FlowError("candidate slot does not match candidate")
            slots.write(committed)
            if installer.read_set(slot_name(committed["active"])) != candidate_set:
                raise FlowError("committed active set mismatch")
            if installer.read_set(slot_name(committed["fallback"])) != active_set:
                raise FlowError("committed fallback set mismatch")
            if slots.read() != committed:
                raise FlowError("committed state readback mismatch")
            return {"confirmed": True, "state": committed}

        return self._transaction(paths, {"next", folder}, operation)
