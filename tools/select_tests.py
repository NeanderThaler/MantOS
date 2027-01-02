#!/usr/bin/env python3
"""Choose the check groups a change needs.

Usage: python3 tools/select_tests.py --base origin/master
       git diff --name-only ... | python3 tools/select_tests.py --stdin
       python3 tools/select_tests.py --all

A pull request runs the chosen groups; `master` runs all of them. A path that
no rule knows runs everything, so a missing rule costs time, not coverage.
"""

import argparse
import json
import subprocess
import sys

UNIT, DOCS, PC_BUILD, PI_BUILD = "unit", "docs", "pc-build", "pi-build"
PC_BOOT, PC_REGRESSION, PC_HTTP = "pc-boot", "pc-regression", "pc-http"
PI_DISPLAY, PI_SYSTEM, PI_STORAGE, PI_NETWORK = "pi-display", "pi-system", "pi-storage", "pi-network"

ALL = [DOCS, UNIT, PC_BUILD, PI_BUILD, PC_BOOT, PC_REGRESSION, PC_HTTP,
       PI_DISPLAY, PI_SYSTEM, PI_STORAGE, PI_NETWORK]

# Words in the name of a file of the Pi kernel, and the emulated group they need.
PI_AREAS = [
    (("usb", "sd", "card", "storage", "log", "dwc"), PI_STORAGE),
    (("ethernet", "network", "smsc"), PI_NETWORK),
    (("display", "hdmi", "spi", "st7789", "screen", "selftest"), PI_DISPLAY),
]
# The programs of the normal image of the Pi (tools/build/arm_build.py), which
# its emulated system check starts from the card. The optional Wi-Fi HTTP trial adds fetch.
PI_PROGRAMS = {
    "console", "demo", "fileserver", "hello", "load", "messages", "msh", "nslookup", "parent",
    "passwd", "ping", "status", "telnetd", "testmodule", "top", "tunnel", "webserver", "worker",
}
# What the image of the tablet has besides (tools/build/tablet_build.py).
TABLET_PROGRAMS = {"calculator", "control-panel", "desktop", "explorer", "notepad", "taskmanager", "wifi"}
# Programs which only the desktop uses; no emulated check starts them.
DESKTOP_PROGRAMS = {"calculator", "control-panel", "desktop", "explorer", "notepad", "settings", "taskmanager"}
DESKTOP_LIBRARIES = {"desktop-common"}


def _pi_areas(path):
    name = path.rsplit("/", 1)[-1].lower()
    return {group for words, group in PI_AREAS if any(word in name for word in words)}


def _for_path(path):
    if path.startswith("#documentation/") or path.endswith((".md", ".html")):
        return set()
    if path.startswith(("kernel/shared/", "abi/")):
        groups = {UNIT, PC_BUILD, PI_BUILD, PC_REGRESSION, PI_SYSTEM}
        if "/net/" in path:
            groups.add(PI_NETWORK)
        if any(word in path for word in ("usb", "block", "fat", "partition")):
            groups.add(PI_STORAGE)
        return groups
    if path.startswith("kernel/x64/"):
        groups = {UNIT, PC_BUILD, PC_REGRESSION}
        if path.endswith(("/main.rs", "/handoff.rs", "/ata.rs", "/ahci.rs", "/ram.rs", "/entry.asm", "/linker.ld")):
            groups.add(PC_BOOT)
        return groups
    if path.startswith("drivers/rtl8188cus/"):
        return {UNIT, PI_BUILD}
    # Only the Pi has this adapter, and its emulator has checks for it.
    if path.startswith("drivers/smsc95xx/"):
        return {UNIT, PI_BUILD, PI_SYSTEM, PI_NETWORK}
    if path.startswith("drivers/"):
        return {UNIT, PC_BUILD, PC_REGRESSION}
    if path.startswith("boot/"):
        return {UNIT, PC_BUILD, PC_BOOT}
    # The tablet has no emulator: its host tests and its build are all there is.
    if path.startswith((
        "kernel/arm/tab/", "kernel/arm/rust/src/tab/",
        "tools/checks/tablet/", "tools/trials/tablet/",
    )):
        return {UNIT, PI_BUILD}
    if path.startswith("kernel/arm/rust/src/"):
        return {UNIT, PI_BUILD, PI_SYSTEM} | _pi_areas(path)
    if path.startswith("tools/checks/arm/check_"):
        return _pi_areas(path) or {PI_SYSTEM, PI_NETWORK}
    if path.startswith("kernel/arm/"):
        return {UNIT, PI_BUILD, PI_DISPLAY, PI_SYSTEM, PI_STORAGE, PI_NETWORK}
    if path.startswith("programs/"):
        program = path.split("/")[1]
        if program in ("sdk", "gui"):
            return {UNIT, PC_BUILD, PI_BUILD, PC_REGRESSION, PI_SYSTEM}
        if program in DESKTOP_LIBRARIES:
            return {UNIT, PC_BUILD, PI_BUILD}
        groups = {UNIT, PC_BUILD}
        if program not in DESKTOP_PROGRAMS:
            groups.add(PC_HTTP if program in ("fetch", "reverseproxy") else PC_REGRESSION)
        if program in PI_PROGRAMS:
            groups |= {PI_BUILD, PI_SYSTEM}
        # The optional ARM HTTP trial builds fetch separately from normal images.
        if program == "fetch":
            groups.add(PI_BUILD)
        if program in TABLET_PROGRAMS:
            groups.add(PI_BUILD)
        return groups
    if path.startswith(("tools/qemu/pc_boot", "tools/qemu/pc_sata")):
        return {UNIT, PC_BUILD, PC_BOOT}
    if path in ("tools/qemu/qemu_regression_test.py", "tools/qemu/control_panel_qemu_test.py",
                "tools/qemu/control_panel_qemu_test_test.py"):
        return {DOCS}
    if path in ("tools/qemu/qemu_regression.py", "tools/qemu/ping_qemu_test.py"):
        return {PC_BUILD, PC_REGRESSION}
    if path in ("tools/qemu/fetch_qemu_test.py", "tools/qemu/reverseproxy_qemu.py"):
        return {PC_BUILD, PC_HTTP}
    if path.startswith("tools/pi/"):
        return {PI_BUILD}
    return set(ALL)


def select(paths):
    """The groups for these changed paths, in the order of `ALL`."""
    groups = {DOCS}
    for path in paths:
        if path:
            groups |= _for_path(path.replace("\\", "/"))
    # The emulated PC needs the kernel and the programs.
    if groups & {PC_BOOT, PC_REGRESSION, PC_HTTP}:
        groups.add(PC_BUILD)
    return [group for group in ALL if group in groups]


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    source = parser.add_mutually_exclusive_group(required=True)
    source.add_argument("--base", help="compare HEAD with the commit where it left this one")
    source.add_argument("--stdin", action="store_true", help="read changed paths, one per line")
    source.add_argument("--all", action="store_true", help="every group")
    parser.add_argument("--json", action="store_true")
    arguments = parser.parse_args()
    if arguments.all:
        groups = ALL
    else:
        if arguments.stdin:
            paths = sys.stdin.read().splitlines()
        else:
            paths = subprocess.run(
                ["git", "diff", "--name-only", "--no-renames", f"{arguments.base}...HEAD"],
                check=True, capture_output=True, text=True,
            ).stdout.splitlines()
        groups = select(paths)
    print(json.dumps(groups) if arguments.json else " ".join(groups))


if __name__ == "__main__":
    main()
