#!/usr/bin/env python3
"""Plan Pi kernel builds and connect built files to the host-side installer.

The command planner only describes an invocation of the existing ARMv6 builder.
Artifact planning reads host files (or an injected reader), creates verified
current/fallback sets, and passes them to ``PiKernelInstaller`` with an injected
disk. It never starts a build, uses mtools, or accesses a real disk.
"""

import ipaddress
from pathlib import Path

from pi_kernel_install import PiKernelInstaller
from pi_kernel_layout import make_layout


DEFAULT_BUILD_SCRIPT = Path("tools/build/arm_build.py")


class PiKernelBuildError(ValueError):
    pass


def _seconds(value):
    if type(value) is not int or (value != 0 and not 10 <= value <= 86400):
        raise PiKernelBuildError("seconds must be 0 or from 10 to 86400")
    return value


def _address(value):
    if value == "dhcp":
        return value
    try:
        ipaddress.IPv4Interface(value)
    except ValueError as error:
        raise PiKernelBuildError("address must be 'dhcp' or an IPv4 address with a prefix") from error
    return str(value)


def _ipv4(value, label):
    try:
        return str(ipaddress.IPv4Address(value))
    except ValueError as error:
        raise PiKernelBuildError(f"{label} must be an IPv4 address") from error


def build_arguments(seconds=60, address="192.168.178.36/24", gateway="192.168.178.1",
                    dns="192.168.178.1", test_modules=True):
    """Return arguments for the existing ``tools/build/arm_build.py --system`` interface."""
    arguments = [
        "--system",
        "--seconds", str(_seconds(seconds)),
        "--address", _address(address),
        "--gateway", _ipv4(gateway, "gateway"),
        "--dns", _ipv4(dns, "dns"),
    ]
    if test_modules:
        arguments.append("--test-modules")
    return arguments


def build_command(script=DEFAULT_BUILD_SCRIPT, **options):
    """Return a command without executing the cross-build."""
    return ["python3", str(script), *build_arguments(**options)]


def _read_path(path):
    return Path(path).read_bytes()


def _read_artifact(path, reader):
    try:
        value = reader(path)
    except Exception as error:
        raise PiKernelBuildError(f"cannot read build artifact {path}: {error}") from error
    if not isinstance(value, (bytes, bytearray)) or not value:
        raise PiKernelBuildError(f"build artifact is missing or empty: {path}")
    return bytes(value)


def _build_set(value, reader, label):
    try:
        version, kernel, modules = value
    except (TypeError, ValueError) as error:
        raise PiKernelBuildError(f"{label} must be (version, kernel path, module paths)") from error
    if not hasattr(modules, "items"):
        raise PiKernelBuildError(f"{label} module paths must be a mapping")
    return (
        version,
        _read_artifact(kernel, reader),
        {name: _read_artifact(path, reader) for name, path in modules.items()},
    )


def layout_from_artifacts(current, fallback, read_file=None):
    """Convert ``(version, kernel, {module: path})`` builds to a verified layout."""
    reader = read_file or _read_path
    return make_layout(
        _build_set(current, reader, "current"),
        _build_set(fallback, reader, "fallback"),
    )


def install_artifacts(disk, current, fallback, rotate_current=False, read_file=None):
    """Read build products, verify both sets, and install through ``disk``."""
    layout = layout_from_artifacts(current, fallback, read_file)
    return PiKernelInstaller(disk).install(layout, rotate_current=rotate_current)
