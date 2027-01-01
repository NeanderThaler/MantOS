"""Runs a MantOS image once on a Galaxy Tab S, from LineageOS and back.

The image goes into the recovery partition, the only one this tool writes. The
tablet restarts into it, and afterwards LineageOS shows its messages in
/proc/last_kmsg. LineageOS needs "USB debugging" and "Rooted debugging".

    trial.py run probe.img --backup DIR   # keeps what was in the partition
    trial.py restore twrp.img             # puts a recovery back
    trial.py log                          # MantOS lines of the last start
"""

import argparse
import hashlib
import importlib.util
import os
import pathlib
import shutil
import subprocess
import sys
import time

_IMAGE_PATH = pathlib.Path(__file__).resolve().parents[3] / "tools/build/image.py"
_IMAGE_SPEC = importlib.util.spec_from_file_location("image", _IMAGE_PATH)
image = importlib.util.module_from_spec(_IMAGE_SPEC)
_IMAGE_SPEC.loader.exec_module(image)

DEVICE = "chagalllte"
PARTITION = "/dev/block/platform/dw_mmc.0/by-name/RECOVERY"
TEMPORARY = "/data/local/tmp/mantos-recovery.img"


def find_adb():
    local = pathlib.Path(os.environ.get("LOCALAPPDATA", ""), "Android/Sdk/platform-tools/adb.exe")
    found = os.environ.get("ADB") or shutil.which("adb") or (str(local) if local.is_file() else None)
    if not found:
        sys.exit("adb not found; set ADB")
    return found


class Tablet:
    def __init__(self):
        self.program = find_adb()

    def adb(self, *args, check=True, timeout=120):
        result = subprocess.run([self.program, *args], capture_output=True, timeout=timeout)
        if check and result.returncode:
            sys.exit(f"adb {' '.join(args)} failed: {result.stderr.decode(errors='replace').strip()}")
        return result.stdout.decode("utf-8", errors="replace")

    def shell(self, command, **kwargs):
        return self.adb("shell", command, **kwargs).strip()

    def become_root(self):
        self.adb("wait-for-device", timeout=240)
        # "adb root" may report a timeout although adbd restarts; the check below decides.
        self.adb("root", check=False)
        time.sleep(3)
        self.adb("wait-for-device")
        if self.shell("id -u") != "0":
            sys.exit('no root: turn on "Rooted debugging" in the developer options')
        if self.shell("getprop ro.product.device") != DEVICE:
            sys.exit(f"this is not a {DEVICE}")

    def booted(self):
        return self.shell("getprop sys.boot_completed", check=False, timeout=20) == "1"

    def write_partition(self, data, source):
        size = int(self.shell(f"blockdev --getsize64 {PARTITION}"))
        if len(data) > size:
            sys.exit(f"the image has {len(data)} bytes, the partition only {size}")
        self.adb("push", str(source), TEMPORARY)
        self.shell(f"dd if={TEMPORARY} of={PARTITION} bs=1048576 && sync && rm {TEMPORARY}")
        written = self.shell(f"head -c {len(data)} {PARTITION} | sha256sum").split()[0]
        if written != hashlib.sha256(data).hexdigest():
            sys.exit("the partition does not read back as written; do not restart")

    def save_partition(self, directory):
        directory.mkdir(parents=True, exist_ok=True)
        self.shell(f"dd if={PARTITION} of={TEMPORARY} bs=1048576")
        copy = directory / "recovery-new.img"
        self.adb("pull", TEMPORARY, str(copy))
        self.shell(f"rm {TEMPORARY}")
        data = copy.read_bytes()
        name = image.unpack(data)[1]
        if name.startswith("mantos-"):
            copy.unlink()
            return None
        kept = directory / f"recovery-{hashlib.sha256(data).hexdigest()[:12]}.img"
        copy.replace(kept)
        return kept

    def messages(self, run=None):
        """The log from the first MantOS line on; the kernel's own lines follow it."""
        prefix = "MANTOS " if run is None else f"MANTOS {run} "
        lines = self.shell("cat /proc/last_kmsg").splitlines()
        first = next((number for number, line in enumerate(lines) if prefix in line), None)
        return [] if first is None else [line for line in lines[first:] if line.strip()]

    def restart_into_recovery(self, wait=True):
        self.adb("reboot", "recovery")
        deadline = time.monotonic() + 60
        while self.adb("get-state", check=False).strip() == "device":
            if time.monotonic() > deadline:
                sys.exit("the tablet did not restart")
            time.sleep(1)
        if not wait:
            return
        print("restarted; waiting for LineageOS (about a minute after MantOS ends)")
        # MantOS runs for up to ten minutes by default.
        deadline = time.monotonic() + 900
        while time.monotonic() < deadline:
            if self.adb("get-state", check=False).strip() == "device" and self.booted():
                return
            time.sleep(3)
        sys.exit("LineageOS did not come back. Hold Volume Down + Power until the screen is "
                 "black. If MantOS starts again, use Download Mode (Home + Volume Down + Power) "
                 "to flash TWRP.")


def checked_image(path):
    data = path.read_bytes()
    try:
        _, name = image.unpack(data)
    except ValueError as error:
        sys.exit(f"{path}: {error}")
    return data, name


def run(args):
    data, name = checked_image(args.image)
    if not name.startswith("mantos-"):
        sys.exit("not a MantOS image")
    tablet = Tablet()
    tablet.become_root()
    level = int(tablet.shell("cat /sys/class/power_supply/battery/capacity"))
    if level < 20:
        sys.exit(f"the battery is at {level}%; charge it first")
    saved = tablet.save_partition(args.backup)
    if saved:
        print(f"recovery kept in {saved}")
    tablet.write_partition(data, args.image)
    tablet.restart_into_recovery(wait=not args.stay)
    if args.stay:
        print("MantOS stays until Home is held; afterwards read its log with 'trial.py log' "
              "and restore the recovery")
        return
    tablet.become_root()
    run_name = name.removeprefix("mantos-")
    lines = tablet.messages(run_name)
    keep_log(args.image.parent / "logs" / f"{time.strftime('%Y%m%d-%H%M%S')}-{run_name}.txt",
             lines or tablet.shell("cat /proc/last_kmsg").splitlines())
    if not lines:
        sys.exit("LineageOS is back, but the log has no line of this run")
    print("\n".join(lines))


def keep_log(path, lines):
    path.parent.mkdir(exist_ok=True)
    path.write_text("\n".join(lines) + "\n", encoding="utf-8")
    print(f"log kept in {path}")


def restore(args):
    data, _ = checked_image(args.image)
    tablet = Tablet()
    tablet.become_root()
    tablet.write_partition(data, args.image)
    print(f"{args.image} is in the recovery partition again")


def log(_):
    tablet = Tablet()
    tablet.become_root()
    print("\n".join(tablet.messages()) or "no MantOS lines in the log of the last start")


def main(argv=None):
    parser = argparse.ArgumentParser(description=__doc__,
                                     formatter_class=argparse.RawDescriptionHelpFormatter)
    commands = parser.add_subparsers(required=True)
    command = commands.add_parser("run")
    command.add_argument("image", type=pathlib.Path)
    command.add_argument("--backup", type=pathlib.Path, required=True)
    command.add_argument("--stay", action="store_true",
                         help="do not wait for LineageOS, for images without a time limit")
    command.set_defaults(action=run)
    command = commands.add_parser("restore")
    command.add_argument("image", type=pathlib.Path)
    command.set_defaults(action=restore)
    commands.add_parser("log").set_defaults(action=log)
    args = parser.parse_args(argv)
    args.action(args)


if __name__ == "__main__":
    main()
