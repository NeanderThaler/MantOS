#!/usr/bin/env python3
"""Build and verify Pi kernel sets as bytes, without accessing a disk.

Each current/fallback set contains ``kernel.sys``, the PC-compatible
``set.yml``, a canonical ``modules.yml`` and its module files. The module
manifest uses the YAML subset understood by the kernel.
"""

import hashlib
import re
import sys
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parents[2] / "tools"))

from kernel_set import KernelSetError, parse_list


CURRENT = "current"
FALLBACK = "fallback"
KERNEL_ROOT = "/MantOS/kernel"
SET_FILES = frozenset(("kernel.sys", "set.yml", "modules.yml"))
_VERSION = re.compile(r"[A-Za-z0-9][A-Za-z0-9._ -]{0,39}")
_MODULE_NAME = re.compile(r"[a-z0-9][a-z0-9-]{0,30}")
_SHA256 = re.compile(r"[0-9a-fA-F]{64}")


class LayoutError(ValueError):
    pass


def _version(value):
    if not isinstance(value, str) or not _VERSION.fullmatch(value) or value != value.strip():
        raise LayoutError("version must be 1..40 safe printable ASCII characters")
    return value


def _name(value):
    if not isinstance(value, str) or not _MODULE_NAME.fullmatch(value):
        raise LayoutError(f"invalid module name: {value!r}")
    return value


def _data(value, label):
    if not isinstance(value, (bytes, bytearray)):
        raise LayoutError(f"{label} must be bytes")
    value = bytes(value)
    if not value:
        raise LayoutError(f"{label} must not be empty")
    return value


def _digest(value):
    return hashlib.sha256(value).hexdigest()


def kernel_set_manifest(version, kernel):
    """Return the existing four-field PC ``set.yml`` for a kernel."""
    version = _version(version)
    kernel = _data(kernel, "kernel")
    text = (
        f"version: {version}\nkernel: kernel.sys\nsize: {len(kernel)}\n"
        f"sha256: {_digest(kernel)}\n"
    )
    try:
        info = parse_list(text.encode("utf-8"))
    except KernelSetError as error:
        raise LayoutError(str(error)) from error
    if info["version"] != version:
        raise LayoutError("version cannot be represented in set.yml")
    return text.encode("utf-8")


def modules_manifest(version, modules):
    """Return a deterministic, kernel-YAML-compatible module manifest."""
    version = _version(version)
    if not hasattr(modules, "items"):
        raise LayoutError("modules must be a mapping")
    entries = []
    for name, value in modules.items():
        name = _name(name)
        value = _data(value, f"module {name}")
        entries.append((name, value))
    entries.sort(key=lambda entry: entry[0])
    lines = [f"version: {version}", "modules:"]
    for name, value in entries:
        lines.extend((
            f"  {name}:",
            f"    size: {len(value)}",
            f"    sha256: {_digest(value)}",
        ))
    return ("\n".join(lines) + "\n").encode("utf-8")


def parse_modules_manifest(data):
    """Parse the canonical manifest emitted by :func:`modules_manifest`."""
    try:
        text = bytes(data).decode("utf-8")
    except (UnicodeDecodeError, TypeError, ValueError) as error:
        raise LayoutError("modules.yml is not UTF-8") from error
    lines = text.splitlines()
    if len(lines) < 2 or not lines[0].startswith("version: ") or lines[1] != "modules:":
        raise LayoutError("modules.yml must start with version and modules")
    version = _version(lines[0][len("version: "):])
    modules = {}
    index = 2
    while index < len(lines):
        if index + 2 >= len(lines):
            raise LayoutError("truncated module entry")
        name_line, size_line, hash_line = lines[index:index + 3]
        if not name_line.startswith("  ") or not name_line.endswith(":"):
            raise LayoutError("invalid module entry")
        name = _name(name_line[2:-1])
        if name in modules or not size_line.startswith("    size: "):
            raise LayoutError("duplicate module or invalid size")
        size_text = size_line[len("    size: "):]
        if not size_text.isdigit() or not 0 < int(size_text) <= 0xFFFFFFFF:
            raise LayoutError("module size must be a positive 32-bit integer")
        if not hash_line.startswith("    sha256: "):
            raise LayoutError("invalid module checksum")
        digest = hash_line[len("    sha256: "):]
        if not _SHA256.fullmatch(digest):
            raise LayoutError("module checksum must contain 64 hexadecimal digits")
        modules[name] = {"size": int(size_text), "sha256": digest.lower()}
        index += 3
    return {"version": version, "modules": modules}


def _make_set(version, kernel, modules):
    result = {
        "kernel.sys": _data(kernel, "kernel"),
        "set.yml": kernel_set_manifest(version, kernel),
        "modules.yml": modules_manifest(version, modules),
    }
    for name, value in modules.items():
        result[_name(name)] = _data(value, f"module {name}")
    return result


def make_layout(current, fallback):
    """Build independent sets from ``(version, kernel, modules)`` tuples."""
    try:
        current_version, current_kernel, current_modules = current
        fallback_version, fallback_kernel, fallback_modules = fallback
    except (TypeError, ValueError) as error:
        raise LayoutError("current and fallback must be three-item tuples") from error
    return {
        CURRENT: _make_set(current_version, current_kernel, current_modules),
        FALLBACK: _make_set(fallback_version, fallback_kernel, fallback_modules),
    }


def _check_file(name, value, size, digest):
    value = _data(value, name)
    if len(value) != size:
        raise LayoutError(f"{name}: size does not match manifest")
    if _digest(value) != digest.lower():
        raise LayoutError(f"{name}: checksum does not match manifest")


def verify_set(files):
    """Verify a complete set and reject missing, extra or damaged files."""
    if not hasattr(files, "keys"):
        raise LayoutError("set must be a file mapping")
    missing = SET_FILES - files.keys()
    if missing:
        raise LayoutError("missing set files: " + ", ".join(sorted(missing)))
    try:
        kernel_info = parse_list(files["set.yml"])
    except KernelSetError as error:
        raise LayoutError(str(error)) from error
    module_info = parse_modules_manifest(files["modules.yml"])
    if kernel_info["version"] != module_info["version"]:
        raise LayoutError("kernel and module versions differ")
    expected = SET_FILES | set(module_info["modules"])
    if set(files) != expected:
        raise LayoutError("set contains missing or unexpected files")
    _check_file("kernel.sys", files["kernel.sys"], kernel_info["size"], kernel_info["sha256"])
    for name, info in module_info["modules"].items():
        if name not in files:
            raise LayoutError(f"missing module: {name}")
        _check_file(name, files[name], info["size"], info["sha256"])
    return {
        "version": kernel_info["version"],
        "kernel": kernel_info,
        "modules": module_info["modules"],
    }


def verify_layout(layout):
    if not hasattr(layout, "keys") or set(layout) != {CURRENT, FALLBACK}:
        raise LayoutError("layout must contain exactly current and fallback")
    return {name: verify_set(layout[name]) for name in (CURRENT, FALLBACK)}


def disk_files(layout):
    """Map verified in-memory sets to their absolute Pi disk paths."""
    verify_layout(layout)
    return {
        f"{KERNEL_ROOT}/{folder}/{name}": value
        for folder in (CURRENT, FALLBACK)
        for name, value in layout[folder].items()
    }
