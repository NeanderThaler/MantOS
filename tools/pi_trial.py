"""Reversible alternate selection in an exclusively owned firmware directory.

Supply trusted Linux baseline and candidate metadata as for validate_preflight.
Only complete, verified writes are recoverable; unidentified bytes are left alone.
"""

from functools import wraps
import hashlib
import os
import shutil
import stat
import sys

import pi_preflight as pf


TRIAL_CONFIG = (
    b"[all]\narm_64bit=0\nauto_initramfs=0\nkernel_address=0x8000\nkernel=mt3b.img\n"
)
_TRIAL_HASH = hashlib.sha256(TRIAL_CONFIG).hexdigest()
_ALT, _BACKUP, _IMAGE, _NEW = "tryboot.txt", "mt3b.bak", "mt3b.img", "mt3b.new"


def _io_errors(function):
    @wraps(function)
    def checked(*args, **kwargs):
        try:
            return function(*args, **kwargs)
        except OSError as exc:
            raise pf.PreflightError(f"{function.__name__}: {exc}") from exc
    return checked


def _slots(root):
    """Preflight forbids all staging entries; recovery allows exact names only."""
    slots = set()
    for path in root.iterdir():
        key = path.name.casefold().rstrip(" .")
        if key in pf.BASELINE_FILE_SET or key in pf.FORBIDDEN_FIRMWARE_FILENAMES:
            if key != path.name or key == "autoboot.txt":
                raise pf.PreflightError(f"unexpected firmware entry: {path.name}")
            if key in pf.RESERVED_STAGING_FILENAMES:
                slots.add(key)
        info = pf._check_path_components(path, "firmware entry")
        if stat.S_ISREG(info.st_mode) and info.st_nlink != 1:
            raise pf.PreflightError(f"hard link in firmware: {path.name}")
    return slots


def _verify(path, digest, size=None):
    length, actual = pf._hash_regular_file(path, path.name)
    if actual != digest or (size is not None and length != size):
        raise pf.PreflightError(f"size or hash mismatch for {path.name}")


def _inspect(firmware, hashes, size, digest):
    expected = pf._expected_hashes(hashes)
    size = pf._expected_size(size)
    digest = pf._hash_value(digest, "candidate SHA256")
    if digest == pf.RETIRED_CANDIDATE_SHA256:
        raise pf.PreflightError("the retired candidate image is forbidden")
    root = pf._as_path(firmware, "firmware_dir")
    pf._check_path_components(root, "firmware_dir")
    slots = _slots(root)
    linux = expected.pop(_ALT)
    _, current = pf._hash_regular_file(root / _ALT, _ALT)
    if linux == _TRIAL_HASH or current not in (linux, _TRIAL_HASH):
        raise pf.PreflightError("unexpected tryboot.txt or invalid Linux baseline")
    active = current == _TRIAL_HASH

    # The backup is the first file created and the last removed. During
    # restore .new holds the Linux bytes, never a second trial configuration.
    if active or slots:
        expected[_BACKUP] = linux
        if active or _IMAGE in slots or _NEW in slots:
            expected[_IMAGE] = digest
        if _NEW in slots:
            expected[_NEW] = linux if active else _TRIAL_HASH
    for name, wanted in expected.items():
        _verify(root / name, wanted, size if name == _IMAGE else None)
    return root, active, slots


@_io_errors
def status(firmware, hashes, size, digest):
    """Read only; partial means restore can finish a known interrupted step."""
    _, active, slots = _inspect(firmware, hashes, size, digest)
    if active and _NEW not in slots:
        return "staged"
    return "partial" if slots else "baseline"


def _sync(root):
    if sys.platform.startswith("linux"):
        fd = os.open(root, os.O_RDONLY | os.O_DIRECTORY)
        try:
            os.fsync(fd)
        finally:
            os.close(fd)


def _create(path, source, digest, size=None):
    with path.open("xb") as output:
        if isinstance(source, bytes):
            output.write(source)
        else:
            with source.open("rb") as stream:
                shutil.copyfileobj(stream, output)
        output.flush()
        os.fsync(output.fileno())
    _sync(path.parent)
    _verify(path, digest, size)


def _switch(root, hashes, size, digest, *, restoring):
    # Recheck the complete snapshot after copying and before publishing .new.
    _, active, slots = _inspect(root, hashes, size, digest)
    if active != restoring or slots != pf.RESERVED_STAGING_FILENAMES:
        raise pf.PreflightError("snapshot changed before alternate switch")
    os.replace(root / _NEW, root / _ALT)
    _sync(root)
    _verify(root / _ALT, hashes[_ALT].lower() if restoring else _TRIAL_HASH)


@_io_errors
def stage(firmware, hashes, candidate, size, digest, board_state):
    """Require a clean preflight; publish the trial alternate last."""
    report = pf.validate_preflight(firmware, hashes, candidate, size, digest, board_state)
    root = report.firmware_dir
    hashes = dict(report.verified_hashes)
    if _slots(root) or hashes[_ALT] == _TRIAL_HASH:
        raise pf.PreflightError("expected a clean Linux baseline")
    _create(root / _BACKUP, root / _ALT, hashes[_ALT])
    _create(root / _IMAGE, report.candidate, report.candidate_sha256, size)
    _create(root / _NEW, TRIAL_CONFIG, _TRIAL_HASH)
    _switch(root, hashes, size, digest, restoring=False)


@_io_errors
def restore(firmware, hashes, size, digest):
    """Restore and verify Linux before removing any verified trial files."""
    root, active, slots = _inspect(firmware, hashes, size, digest)
    if active:
        if _NEW not in slots:
            _create(root / _NEW, root / _BACKUP, hashes[_ALT].lower())
        _switch(root, hashes, size, digest, restoring=True)
        _, active, slots = _inspect(root, hashes, size, digest)
        if active:
            raise pf.PreflightError("Linux alternate not restored")
    for name in (_NEW, _IMAGE, _BACKUP):
        if name in slots:
            (root / name).unlink()
            _sync(root)
