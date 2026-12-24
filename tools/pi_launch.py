#!/usr/bin/env python3
"""Manual Model B+ trial controls. Run on the Pi; dry-run unless --apply is given."""

import argparse
import os
from pathlib import Path
import subprocess
import sys

import pi_preflight as preflight
import pi_trial


FIRMWARE = Path("/boot/firmware")
BUNDLE = Path(__file__).resolve().parent
LINUX = {
    "kernel.img": "018d3637cf9ee1650aa1353b558dbda519c97c4638ad01003b3178420f119c65",
    "initramfs": "70c8f1c089fbc973c5b1f3a4c8ca58748e9a7156d8b1fd75a2ed31a90420fc64",
    # Includes the ST7789 display settings added on 2026-12-21.
    "config.txt": "4483662f2c280a63b500168a56f5ae85482b6b1d4f93bf6d608ae180bf88023c",
    "cmdline.txt": "96d9a79f7b99afcc0d50d4db3b46578a05a3cbdb868a6a45c1a42b7c330b2050",
    "kernelpi.img": "018d3637cf9ee1650aa1353b558dbda519c97c4638ad01003b3178420f119c65",
    "cmdprobe.txt": "6439fed64b4e96d5876122247821787660e062668b6f054b37a706664dab1be9",
    "tryboot.txt": "664ae5050d676c2d35bf03bcbc254496331df934957ee2f76bae01b6ed96804e",
}
# Pin a reviewed image, never bless an arbitrary file by hashing it on the Pi.
SIZE = 368
DIGEST = "a8a5f742fc79cf705c517559c2798641f6dba2e2334f686cc6fef8d30054ad63"
# Separately reviewed Ethernet trial that saves its checkpoints to the SD log. Stage/test expires with this Linux boot;
# recovery must still recognize the staged files on the next boot.
ETHERNET_BOOT = "4c42f2ba-6f68-4287-8c11-12ebca0ede55"
ETHERNET_SIZE = 99118
ETHERNET_DIGEST = "1586dddfcb6f4493a86af5831842dafff13572774613d0d1f0fac3dfb3906bc0"
# Read-only SD log probe, built for the log at sector 13258896 of this card.
PROBE_SIZE = 46785
PROBE_DIGEST = "1e9880f4bb0290e403ee03e39915ffabfae63b4da6093257c0b1031f53515795"

# Appends one record to the same log. Like the Ethernet trial, it expires with
# this Linux boot, so it cannot be repeated without a new review.
WRITE_BOOT = "257604d4-3bc9-42a9-ac7a-cd6bf25839d7"
WRITE_SIZE = 52001
WRITE_DIGEST = "55693848aa57f7aa45dd1fdd00fe967f93f3f4fb2d5dba56e7b9878ec5fada5c"

# Draws and reads back the ST7789 test picture. Contains no SD card code; expires
# with this Linux boot like the trials above.
DISPLAY_BOOT = "b403cde7-f1da-4f07-a4c1-73b709f900df"
DISPLAY_SIZE = 23613
DISPLAY_DIGEST = "32cffe3f65f0a95d5c8d4421ea8fd34489d026f61afb1d108256e2f4e6aab0b4"

# Runs threads and programs in memory only. No SD card, USB or network code; expires
# with this Linux boot like the trials above.
SELFTEST_BOOT = "c0a4f8ea-b3f9-47a8-b2e4-c03aa7bbbb5e"
SELFTEST_SIZE = 77456
SELFTEST_DIGEST = "fbc106f26b0df8334d1038f66964ae1e7b6566bc6315f0bfa6a8355759bc8c59"

# MantOS with the status program on the display, for five minutes. No SD card, USB
# or network code; expires with this Linux boot like the trials above.
SYSTEM_BOOT = "7bd776f0-dda8-4995-bb44-30e8df7bf30b"
SYSTEM_SIZE = 1020056
SYSTEM_DIGEST = "908b5973f75e6de40d64b42f526270648ffbd9b97887cb88784a6de703e07ac0"


def require(ok, message):
    if not ok:
        raise preflight.PreflightError(message)


def command(*args):
    return subprocess.check_output(args, text=True, timeout=30).strip()


def board_state():
    for mount, source in ((FIRMWARE, "/dev/mmcblk0p1 vfat"), ("/", "/dev/mmcblk0p2 ext4")):
        actual = command("/usr/bin/findmnt", "-nro", "SOURCE,FSTYPE", "-M", str(mount))
        require(actual.split() == source.split(), f"unexpected mount: {mount}")
    try:
        pending = int(Path("/sys/kernel/kexec_loaded").read_text())
    except FileNotFoundError:
        config = Path("/boot/config-6.18.65+rpt-rpi-v6").read_text().splitlines()
        require("# CONFIG_KEXEC is not set" in config, "cannot verify kexec state")
        pending = "unavailable"
    state = preflight.BoardState(
        Path("/proc/device-tree/model").read_bytes(),
        Path("/proc/device-tree/chosen/bootloader/tryboot").read_bytes(),
        pending,
    )
    preflight.validate_board_state(state)
    return state


def check_linux():
    require("1:6.18.65-1+rpt1" in Path("/proc/version").read_text(), "not the verified vendor kernel")
    require("mantos.probe=" not in Path("/proc/cmdline").read_text(), "trial command line still active")
    require(Path("/sys/module/ipv6/initstate").read_text().strip() == "live", "IPv6 not live")
    require(command("/usr/bin/systemctl", "is-system-running") == "running", "Linux not healthy")
    units = ["ssh", "nginx", "systemd-modules-load", "systemd-binfmt", "proc-sys-fs-binfmt_misc.mount"]
    states = command("/usr/bin/systemctl", "is-active", *units).splitlines()
    require(states == ["active"] * len(units), "required Linux services not active")


def run(action, apply, expected_boot, ethernet=False, probe=False, write=False,
        display=False, selftest=False, system=False):
    state = board_state()
    boot = Path("/proc/sys/kernel/random/boot_id").read_text().strip()
    if apply:
        require(action != "status" and boot == expected_boot, "unexpected action or boot ID")
    if ethernet:
        if action in ("stage", "test"):
            require(boot == ETHERNET_BOOT, "Ethernet trial boot expired")
        size, digest, name = ETHERNET_SIZE, ETHERNET_DIGEST, "mantos-ethernet-log.bin"
    elif probe:
        size, digest, name = PROBE_SIZE, PROBE_DIGEST, "mantos-log-probe.bin"
    elif write:
        if action in ("stage", "test"):
            require(boot == WRITE_BOOT, "SD log write trial boot expired")
        size, digest, name = WRITE_SIZE, WRITE_DIGEST, "mantos-log-write.bin"
    elif display:
        if action in ("stage", "test"):
            require(boot == DISPLAY_BOOT, "display trial boot expired")
        size, digest, name = DISPLAY_SIZE, DISPLAY_DIGEST, "mantos-display.bin"
    elif selftest:
        if action in ("stage", "test"):
            require(boot == SELFTEST_BOOT, "self-test trial boot expired")
        size, digest, name = SELFTEST_SIZE, SELFTEST_DIGEST, "mantos-selftest.bin"
    elif system:
        if action in ("stage", "test"):
            require(boot == SYSTEM_BOOT, "system trial boot expired")
        size, digest, name = SYSTEM_SIZE, SYSTEM_DIGEST, "mantos-system.bin"
    else:
        size, digest, name = SIZE, DIGEST, "mantos-arm.bin"
    args = (FIRMWARE, LINUX, size, digest)
    current = pi_trial.status(*args)
    print(f"boot={boot} state={current} action={action} apply={apply} sha256={digest}", flush=True)
    if action == "restore":
        # Recovery must not depend on nginx or other optional services.
        if apply:
            pi_trial.restore(*args)
            require(pi_trial.status(*args) == "baseline", "alternate not restored")
            print("Verified Linux-only alternate restored")
        return
    check_linux()
    if action == "stage":
        require(current == "baseline", "not at Linux baseline")
        inputs = (FIRMWARE, LINUX, BUNDLE / name, size, digest, state)
        if apply:
            pi_trial.stage(*inputs)
            require(pi_trial.status(*args) == "staged", "staging readback failed")
            print("Verified alternate staged; no reboot requested")
        else:
            preflight.validate_preflight(*inputs)
    elif action == "test":
        require(current == "staged", "no verified trial staged")
        if apply:
            os.sync()
            subprocess.run(["/sbin/reboot", "0 tryboot"], check=True)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("action", choices=("status", "stage", "test", "restore"))
    image = parser.add_mutually_exclusive_group()
    image.add_argument("--ethernet", action="store_true", help="use the separately pinned Ethernet trial")
    image.add_argument("--probe", action="store_true", help="use the pinned read-only SD log probe")
    image.add_argument("--write", action="store_true", help="use the pinned one-record SD log write")
    image.add_argument("--display", action="store_true", help="use the pinned ST7789 test picture")
    image.add_argument("--selftest", action="store_true", help="use the pinned kernel self-test")
    image.add_argument("--system", action="store_true", help="use the pinned MantOS with the status display")
    parser.add_argument("--apply", action="store_true")
    parser.add_argument("--boot-id", help="required for any change; use the current Linux boot ID")
    args = parser.parse_args()
    if sys.platform != "linux" or os.geteuid() != 0:
        parser.error("requires a root-owned bundle on the target Pi, run as root")
    if args.apply and (not args.boot_id or args.action == "status"):
        parser.error("--apply requires a mutating action and --boot-id")

    import fcntl
    try:
        for path in (BUNDLE, Path(__file__), Path(pi_trial.__file__), Path(preflight.__file__)):
            info = path.lstat()
            require(path.resolve().parent == BUNDLE or path == BUNDLE, "unexpected launcher path")
            require(not path.is_symlink() and info.st_uid == 0 and not info.st_mode & 0o022,
                    f"unsafe launcher path: {path}")
        fd = os.open(FIRMWARE, os.O_RDONLY | os.O_DIRECTORY | os.O_NOFOLLOW)
        try:
            fcntl.flock(fd, fcntl.LOCK_EX | fcntl.LOCK_NB)
            run(args.action, args.apply, args.boot_id, args.ethernet, args.probe, args.write,
                args.display, args.selftest, args.system)
        finally:
            os.close(fd)
    except (OSError, ValueError, subprocess.SubprocessError) as exc:
        parser.exit(1, f"Trial refused: {exc}\n")


if __name__ == "__main__":
    main()
