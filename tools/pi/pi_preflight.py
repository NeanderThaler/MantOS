#!/usr/bin/env python3
"""Offline, read-only validation for a Raspberry Pi Linux trial snapshot.

The Python API is::

    validate_preflight(
        firmware_dir, expected_hashes, candidate_path,
        expected_candidate_size, expected_candidate_sha256, board_state,
    )

``expected_hashes`` must contain exactly the seven names in
``BASELINE_FILENAMES`` and their independently supplied SHA-256 digests.
``board_state`` is a mapping (or :class:`BoardState`) with ``model``,
``tryboot``, and ``kexec_pending``.  ``tryboot`` must be zero, "0", or a
four-byte zero device-tree cell. ``kexec_pending`` must be false, 0, or
explicitly "unavailable" for a vendor without that interface.
The candidate must be a separate, nonempty regular file with the supplied
exact size and digest.  The function returns :class:`PreflightReport` or raises
:class:`PreflightError`; it never mounts, writes, deploys, or contacts a Pi.

A small CLI is also available::

    python tools/pi/pi_preflight.py FIRMWARE_DIR CANDIDATE \
        --hash kernel.img=SHA256 --hash initramfs=SHA256 \
        --hash config.txt=SHA256 --hash cmdline.txt=SHA256 \
        --hash kernelpi.img=SHA256 --hash cmdprobe.txt=SHA256 \
        --hash tryboot.txt=SHA256 \
        --candidate-size BYTES --candidate-sha256 SHA256 \
        --model "Raspberry Pi Model B Plus Rev 1.2" \
        --tryboot 0 --kexec-pending false

Use ``--kexec-pending unavailable`` when the vendor explicitly omits kexec
status.  All inputs are local files or values supplied by the caller.
"""

import argparse
from collections.abc import Mapping
from dataclasses import dataclass
import hashlib
import os
from pathlib import Path
import re
import stat
import sys
from typing import Tuple


BASELINE_FILENAMES = (
    "kernel.img",
    "initramfs",
    "config.txt",
    "cmdline.txt",
    "kernelpi.img",
    "cmdprobe.txt",
    "tryboot.txt",
)
BASELINE_FILE_SET = frozenset(BASELINE_FILENAMES)
EXPECTED_MODEL = "Raspberry Pi Model B Plus Rev 1.2"
RETIRED_CANDIDATE_SHA256 = (
    "06221e3a60df4461c8fb0621598083c9e2b4836cb77c0eed1b40287b2330b8fb"
)
RESERVED_STAGING_FILENAMES = frozenset(("mt3b.img", "mt3b.new", "mt3b.bak"))
FORBIDDEN_FIRMWARE_FILENAMES = frozenset(
    ("autoboot.txt",) + tuple(RESERVED_STAGING_FILENAMES)
)


class PreflightError(ValueError):
    """A malformed input or unsafe snapshot was rejected."""


@dataclass(frozen=True)
class BoardState:
    """Caller-supplied observations from the Linux board."""

    model: str | bytes
    tryboot: int | str | bytes
    kexec_pending: bool | int | str


@dataclass(frozen=True)
class PreflightReport:
    """Successful validation results; no deployment action is implied."""

    firmware_dir: Path
    candidate: Path
    candidate_size: int
    candidate_sha256: str
    verified_hashes: Tuple[Tuple[str, str], ...]


def _as_path(value, label):
    if isinstance(value, bytes):
        raise PreflightError(f"{label} must be a text path")
    try:
        value = os.fspath(value)
    except TypeError:
        raise PreflightError(f"{label} must be a path") from None
    if not isinstance(value, str) or not value:
        raise PreflightError(f"{label} must be a nonempty text path")
    if ".." in Path(value).parts or "\0" in value:
        raise PreflightError(f"invalid {label}: parent traversal or null byte")
    return Path(value).absolute()


def _check_path_components(path, label):
    """Reject symlinks without resolving them, including path ancestors."""
    current = Path(path.anchor)
    for part in path.parts[1:]:
        current = current / part
        try:
            info = current.lstat()
        except FileNotFoundError:
            raise PreflightError(f"{label} does not exist: {current}") from None
        except OSError as exc:
            raise PreflightError(f"cannot inspect {label} {current}: {exc}") from None
        if stat.S_ISLNK(info.st_mode) or (
            getattr(info, "st_file_attributes", 0) & stat.FILE_ATTRIBUTE_REPARSE_POINT
        ):
            raise PreflightError(f"symlink or reparse point in {label}: {current}")
    return info if path.parts[1:] else path.stat()


def _regular_file(path, label):
    info = _check_path_components(path, label)
    if not stat.S_ISREG(info.st_mode):
        raise PreflightError(f"{label} must be a regular file: {path}")
    return info


def _hash_regular_file(path, label):
    """Hash a regular file without following a final symlink where supported."""
    initial = _regular_file(path, label)
    flags = os.O_RDONLY | getattr(os, "O_BINARY", 0) | getattr(os, "O_NOFOLLOW", 0)
    descriptor = None
    try:
        descriptor = os.open(str(path), flags)
        stream = os.fdopen(descriptor, "rb")
        descriptor = None
        with stream:
            opened = os.fstat(stream.fileno())
            if not stat.S_ISREG(opened.st_mode):
                raise PreflightError(f"{label} must be a regular file: {path}")
            if (opened.st_dev, opened.st_ino) != (initial.st_dev, initial.st_ino):
                raise PreflightError(f"{label} changed while being validated: {path}")
            digest = hashlib.sha256()
            size = 0
            while True:
                chunk = stream.read(1024 * 1024)
                if not chunk:
                    break
                size += len(chunk)
                digest.update(chunk)
            if size != opened.st_size:
                raise PreflightError(f"{label} changed while being read: {path}")
            return size, digest.hexdigest()
    except PreflightError:
        raise
    except (OSError, ValueError) as exc:
        raise PreflightError(f"cannot read {label} {path}: {exc}") from None
    finally:
        if descriptor is not None:
            os.close(descriptor)


def _hash_value(value, label):
    if not isinstance(value, str) or re.fullmatch(r"[0-9a-fA-F]{64}", value) is None:
        raise PreflightError(f"{label} must be 64 hexadecimal SHA-256 characters")
    return value.lower()


def _expected_hashes(value):
    if not isinstance(value, Mapping):
        raise PreflightError("expected_hashes must be a mapping")
    keys = list(value.keys())
    if any(not isinstance(key, str) for key in keys):
        raise PreflightError("expected_hashes keys must be firmware filenames")
    key_set = set(keys)
    missing = [name for name in BASELINE_FILENAMES if name not in key_set]
    unexpected = sorted(key_set - BASELINE_FILE_SET)
    if missing or unexpected:
        details = []
        if missing:
            details.append("missing: " + ", ".join(missing))
        if unexpected:
            details.append("unexpected: " + ", ".join(unexpected))
        raise PreflightError(
            "expected_hashes must contain exactly the seven baseline files ("
            + "; ".join(details)
            + ")"
        )
    return {
        name: _hash_value(value[name], f"expected hash for {name}")
        for name in BASELINE_FILENAMES
    }


def _expected_size(value):
    if isinstance(value, bool) or not isinstance(value, int) or value <= 0:
        raise PreflightError("expected candidate size must be a positive integer")
    return value


def validate_board_state(value):
    if isinstance(value, BoardState):
        model, tryboot, kexec_pending = value.model, value.tryboot, value.kexec_pending
    elif isinstance(value, Mapping):
        required = {"model", "tryboot", "kexec_pending"}
        missing = sorted(required - set(value.keys()))
        if missing:
            raise PreflightError(
                "board_state is missing: " + ", ".join(missing)
            )
        model = value["model"]
        tryboot = value["tryboot"]
        kexec_pending = value["kexec_pending"]
    else:
        raise PreflightError("board_state must be a mapping or BoardState")
    if isinstance(model, (bytes, bytearray)):
        try:
            model = bytes(model).rstrip(b"\x00").decode("ascii")
        except UnicodeDecodeError:
            raise PreflightError("model bytes must be ASCII") from None
    if not isinstance(model, str) or model != EXPECTED_MODEL:
        raise PreflightError(f"model must be exactly {EXPECTED_MODEL!r}")
    if not ((type(tryboot) is int and tryboot == 0) or tryboot in ("0", bytes(4))):
        raise PreflightError("tryboot must be cleared (0 or one four-byte zero cell)")
    if not (kexec_pending == "unavailable" or
            (isinstance(kexec_pending, int) and kexec_pending == 0)):
        raise PreflightError("kexec_pending must be false, 0 or explicitly unavailable")


def _firmware_directory(value):
    path = _as_path(value, "firmware_dir")
    info = _check_path_components(path, "firmware_dir")
    if not stat.S_ISDIR(info.st_mode):
        raise PreflightError(f"firmware_dir must be a directory: {path}")
    try:
        with os.scandir(str(path)) as entries:
            for entry in entries:
                if entry.is_symlink():
                    raise PreflightError(
                        f"symlink is not allowed in firmware snapshot: {entry.path}"
                    )
                name = entry.name.lower()
                if name in FORBIDDEN_FIRMWARE_FILENAMES or (
                    name in BASELINE_FILE_SET and name != entry.name
                ):
                    raise PreflightError(
                        f"unexpected or reserved firmware entry: {entry.name}"
                    )
    except PreflightError:
        raise
    except OSError as exc:
        raise PreflightError(f"cannot scan firmware_dir {path}: {exc}") from None
    return path


def validate_preflight(
    firmware_dir,
    expected_hashes,
    candidate_path,
    expected_candidate_size,
    expected_candidate_sha256,
    board_state,
):
    """Validate a local snapshot and return a :class:`PreflightReport`.

    This function performs reads only.  It does not access a board, mount a
    filesystem, create staging files, or modify any input.
    """
    hashes = _expected_hashes(expected_hashes)
    candidate_size = _expected_size(expected_candidate_size)
    candidate_hash = _hash_value(
        expected_candidate_sha256, "expected candidate SHA256"
    )
    if candidate_hash == RETIRED_CANDIDATE_SHA256:
        raise PreflightError("the retired candidate image is forbidden")
    validate_board_state(board_state)

    firmware = _firmware_directory(firmware_dir)
    candidate = _as_path(candidate_path, "candidate_path")
    if candidate.name.lower() in FORBIDDEN_FIRMWARE_FILENAMES:
        raise PreflightError(f"candidate uses a forbidden staging name: {candidate.name}")
    if firmware in candidate.parents:
        raise PreflightError("candidate must be distinct and outside the firmware snapshot")
    candidate_info = _regular_file(candidate, "candidate image")
    if candidate_info.st_nlink != 1:
        raise PreflightError("candidate must be distinct, not a hard link")
    verified = []
    for name in BASELINE_FILENAMES:
        path = firmware / name
        _, actual_hash = _hash_regular_file(path, f"firmware file {name}")
        if actual_hash != hashes[name]:
            raise PreflightError(
                f"hash mismatch for {name}: expected {hashes[name]}, got {actual_hash}"
            )
        verified.append((name, actual_hash))

    actual_size, actual_hash = _hash_regular_file(candidate, "candidate image")
    if actual_size == 0:
        raise PreflightError("candidate image must be nonzero")
    if actual_hash == RETIRED_CANDIDATE_SHA256:
        raise PreflightError("the retired candidate image is forbidden")
    if actual_size != candidate_size:
        raise PreflightError(
            f"candidate size mismatch: expected {candidate_size}, got {actual_size}"
        )
    if actual_hash != candidate_hash:
        raise PreflightError(
            "candidate hash mismatch: "
            f"expected {candidate_hash}, got {actual_hash}"
        )

    return PreflightReport(
        firmware_dir=firmware,
        candidate=candidate,
        candidate_size=actual_size,
        candidate_sha256=actual_hash,
        verified_hashes=tuple(verified),
    )


def _hash_argument(value):
    if "=" not in value:
        raise argparse.ArgumentTypeError("expected NAME=SHA256")
    name, digest = value.split("=", 1)
    if not name or not digest:
        raise argparse.ArgumentTypeError("expected NAME=SHA256")
    return name, digest


def main(argv=None):
    parser = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    parser.add_argument("firmware_dir", help="local firmware-directory snapshot")
    parser.add_argument("candidate", help="local candidate image")
    parser.add_argument(
        "--hash", action="append", required=True, type=_hash_argument,
        metavar="NAME=SHA256", help="baseline hash; repeat for all seven files",
    )
    parser.add_argument("--candidate-size", required=True, type=int)
    parser.add_argument("--candidate-sha256", required=True)
    parser.add_argument("--model", required=True)
    parser.add_argument("--tryboot", required=True)
    parser.add_argument(
        "--kexec-pending", required=True,
        choices=("false", "true", "unavailable"),
    )
    args = parser.parse_args(argv)
    hashes = {}
    for name, digest in args.hash:
        if name in hashes:
            parser.error(f"duplicate baseline hash for {name}")
        hashes[name] = digest
    try:
        report = validate_preflight(
            args.firmware_dir,
            hashes,
            args.candidate,
            args.candidate_size,
            args.candidate_sha256,
            {
                "model": args.model,
                "tryboot": args.tryboot,
                "kexec_pending": {"false": False, "true": True, "unavailable": "unavailable"}[args.kexec_pending],
            },
        )
    except PreflightError as exc:
        print(f"preflight failed: {exc}", file=sys.stderr)
        return 2
    print(
        f"OK: {len(report.verified_hashes)} baseline files and candidate "
        f"{report.candidate_size} bytes verified; no changes made"
    )
    return 0


if __name__ == "__main__":
    sys.exit(main())
