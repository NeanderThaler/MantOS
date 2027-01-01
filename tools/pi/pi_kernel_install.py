#!/usr/bin/env python3
"""Install verified Pi kernel sets through an injected byte-oriented disk.

This is a host planner/adapter, not a mtools implementation. The disk must
provide ``is_directory``, ``mkdir``, ``read``, ``write``, ``delete`` and
``rmdir``; tests use an in-memory mock. No boot.st8 slot state machine is
implemented here.
"""

import sys
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parents[2] / "tools"))

from kernel_set import FOLDERS
from pi_kernel_layout import (
    CURRENT,
    FALLBACK,
    KERNEL_ROOT,
    SET_FILES,
    LayoutError,
    parse_modules_manifest,
    verify_layout,
    verify_set,
)


class InstallError(ValueError):
    pass


def _path(folder, name):
    path = f"{KERNEL_ROOT}/{folder}"
    return f"{path}/{name}" if name else path


class PiKernelInstaller:
    """Write complete verified sets to a mocked or future byte-disk adapter."""

    def __init__(self, disk):
        self.disk = disk

    def _existing_set(self, folder):
        directory = _path(folder, "")
        if not self.disk.is_directory(directory):
            return None
        required = [_path(folder, name) for name in SET_FILES]
        if all(self.disk.read(path) is None for path in required):
            return None
        modules_data = self.disk.read(_path(folder, "modules.yml"))
        if modules_data is None:
            raise InstallError(f"missing target modules.yml in {folder}")
        module_info = parse_modules_manifest(modules_data)
        files = {}
        for name in (*SET_FILES, *module_info["modules"]):
            path = _path(folder, name)
            value = self.disk.read(path)
            if value is None:
                raise InstallError(f"missing target file: {path}")
            files[name] = value
        verify_set(files)
        return files

    def _existing_current(self):
        return self._existing_set(CURRENT)

    def read_set(self, folder):
        """Read and verify one existing kernel set by its folder name."""
        if folder not in FOLDERS:
            raise InstallError(f"invalid kernel folder: {folder}")
        files = self._existing_set(folder)
        if files is None:
            raise InstallError(f"missing target set: {folder}")
        return files

    def _ensure_directory(self, folder, created):
        path = _path(folder, "")
        if self.disk.is_directory(path):
            return
        created.append(path)
        if self.disk.mkdir(path) is False:
            raise InstallError(f"cannot create target directory: {path}")
        if not self.disk.is_directory(path):
            raise InstallError(f"missing target directory: {path}")

    def _rollback(self, originals, touched, created):
        """Best-effort restoration; report every operation that cannot restore."""
        errors = []
        for path in reversed(touched):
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
        for path in reversed(created):
            try:
                if self.disk.is_directory(path):
                    self.disk.rmdir(path)
                if self.disk.is_directory(path):
                    errors.append(f"cannot remove new directory: {path}")
            except Exception as error:
                errors.append(f"{path}: {error}")
        return errors

    def install_sets(self, sets):
        """Install a mapping of folder names to verified set file mappings."""
        return self._install_sets(sets)

    def install(self, layout, rotate_current=False):
        """Install both sets with an in-memory backup and best-effort rollback.

        With ``rotate_current=False`` the supplied fallback is restored exactly.
        With ``rotate_current=True``, a valid existing current replaces that
        fallback, matching the common DiskSets.install rotation. A missing
        current uses the supplied fallback. The disk must provide ``delete`` and
        ``rmdir`` as well as the basic operations so newly created state can be
        removed during rollback. This is not an atomic disk transaction.
        """
        verify_layout(layout)
        old_current = self._existing_current() if rotate_current else None
        fallback = old_current if old_current is not None else layout[FALLBACK]
        return self._install_sets({CURRENT: layout[CURRENT], FALLBACK: fallback})

    def _install_sets(self, sets):
        if not hasattr(sets, "items") or not sets:
            raise InstallError("sets must be a nonempty folder mapping")
        for folder, files in sets.items():
            if folder not in FOLDERS:
                raise InstallError(f"invalid kernel folder: {folder}")
            verify_set(files)
        if not self.disk.is_directory(KERNEL_ROOT):
            raise InstallError(f"missing target directory: {KERNEL_ROOT}")
        for operation in ("delete", "rmdir"):
            if not callable(getattr(self.disk, operation, None)):
                raise InstallError(f"transactional disk requires {operation}()")
        writes = tuple(sets.items())
        paths = {_path(folder, name) for folder, files in writes for name in files}
        originals = {}
        for path in sorted(paths):
            value = self.disk.read(path)
            originals[path] = None if value is None else bytes(value)

        created = []
        touched = []
        try:
            for folder in sets:
                self._ensure_directory(folder, created)
            for folder, files in writes:
                for name in sorted(files):
                    path = _path(folder, name)
                    touched.append(path)
                    if self.disk.write(path, files[name]) is False:
                        raise InstallError(f"cannot write target file: {path}")
            for folder, files in writes:
                for name, value in files.items():
                    path = _path(folder, name)
                    if self.disk.read(path) != value:
                        raise InstallError(f"target verification failed: {path}")
        except Exception as error:
            rollback_errors = self._rollback(originals, touched, created)
            if rollback_errors:
                raise InstallError(
                    f"{error}; rollback incomplete: {'; '.join(rollback_errors)}"
                ) from error
            if isinstance(error, InstallError):
                raise
            raise InstallError(f"install failed: {error}") from error
        return {folder: verify_set(files) for folder, files in writes}
