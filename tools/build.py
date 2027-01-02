#!/usr/bin/env python3
"""Builds a MantOS image: python3 tools/build.py [pc|pi|tablet] [options]

  pc      disk image for the PC          builds/pc/mantoshdd.img
  pi      Raspberry Pi 1 B+ image        builds/pi/MODE/
  tablet  Galaxy Tab S boot image        builds/tablet/

pi and tablet build the system image and, in the folder card beside it, the
programs which belong on its card. Other options go to the builder of the
target (tools/build/arm_build.py, tools/build/tablet_build.py, or make for pc),
for example `pi --desktop`, `tablet --selftest` or `tablet --probe`.

The password for Telnet and the file server is MANTOS_PASSWORD from the
environment or from .env; --password-file FILE reads another file, and
--no-password builds an image which may be passed on. From Windows the build
runs in WSL.

`tablet --wifi` without a folder takes the Wi-Fi firmware from the cache of
tools/build/proprietary/fetch_proprietary.py and downloads what is missing.
"""

import os
from pathlib import Path
import shlex
import subprocess
import sys
import tempfile

ROOT = Path(__file__).resolve().parents[1]
sys.path[:0] = [str(ROOT / "tools/build"), str(ROOT / "tools/build/proprietary")]
import common  # noqa: E402
from common import main_checkout, wsl_path  # noqa: E402
import fetch_proprietary  # noqa: E402

TARGETS = ("pc", "pi", "tablet")
PI_MODES = ("--ethernet", "--native-log", "--display", "--selftest", "--system", "--desktop")
PARTITION = "@@1048576"
PASSWORD_ON_DISK = "::/MantOS/conf/password.yml"


def run_in_wsl(arguments):
    command = shlex.join(["python3", "tools/build.py", *map(wsl_path, arguments)])
    script = (f"cd {shlex.quote(wsl_path(str(ROOT)))} && "
              f"source .github/skills/mantos-checks/env.sh && {command}")
    environment = dict(os.environ)
    if "MANTOS_QCA_FIRMWARE" in environment:
        environment["MANTOS_QCA_FIRMWARE"] = wsl_path(environment["MANTOS_QCA_FIRMWARE"])
    for name in ("MANTOS_PASSWORD", "MANTOS_QCA_FIRMWARE"):
        if name in environment:
            environment["WSLENV"] = ":".join(filter(None, [environment.get("WSLENV"), name]))
    return subprocess.run(["wsl.exe", "bash", "-lc", script], env=environment).returncode


def password(file=None, root=ROOT):
    if file:
        value = common.read_env(file).get("MANTOS_PASSWORD")
        if value is None:
            sys.exit(f"{file}: no MANTOS_PASSWORD=... line")
        return value
    if "MANTOS_PASSWORD" in os.environ:
        return os.environ["MANTOS_PASSWORD"]
    for folder in (root, main_checkout(root)):
        if (folder / ".env").is_file():
            value = common.read_env(folder / ".env").get("MANTOS_PASSWORD")
            if value is not None:
                return value
    return None


def parse(arguments):
    """The target, the front end's own options and the rest for the builder."""
    target, file, no_password, rest = None, None, False, []
    remaining = iter(arguments)
    for argument in remaining:
        if argument == "--password-file":
            file = next(remaining, None)
            if file is None:
                sys.exit("--password-file needs a file")
        elif argument == "--no-password":
            no_password = True
        elif target is None and not rest and argument in TARGETS:
            target = argument
        else:
            rest.append(argument)
    return target, file, no_password, rest


def pi_command(options):
    if not any(mode in options for mode in PI_MODES):
        options = ["--system", *options]
    mode = next(mode for mode in PI_MODES if mode in options)[2:]
    return [sys.executable, ROOT / "tools/build/arm_build.py", *options,
            "--copy-to", ROOT / "builds/pi" / mode]


def add_wifi_firmware(options):
    """`--wifi` without a folder means the cached firmware, fetched if missing."""
    for index, option in enumerate(options):
        following = options[index + 1:index + 2]
        if option == "--wifi" and (not following or following[0].startswith("-")):
            try:
                folder = fetch_proprietary.fetch("tablet")
            except (OSError, ValueError) as error:
                sys.exit(f"Wi-Fi firmware: {error}")
            return [*options[:index + 1], str(folder), *options[index + 1:]]
    return options


def tablet_command(options):
    options = add_wifi_firmware(options)
    probe = "--probe" in options
    options = [option for option in options if option != "--probe"]
    emmc = any(option.startswith("--emmc-") for option in options)
    if not (probe or emmc or "--selftest" in options or "--system" in options):
        options = ["--system", *options]
    command = [sys.executable, ROOT / "tools/build/tablet_build.py", *options]
    # eMMC images hold private data and stay in the folder given with --out.
    return command if emmc else [*command, "--copy-to", ROOT / "builds/tablet"]


def build_pc(options, secret):
    disk = ROOT / "builds/pc/mantoshdd.img"
    disk.parent.mkdir(parents=True, exist_ok=True)
    subprocess.run(["make", "boot_stage1", "boot_stage2", "bootkernel", "copystuff",
                    f"PC_DISK={disk.relative_to(ROOT).as_posix()}", *options], cwd=ROOT, check=True)
    image = f"{disk}{PARTITION}"
    environment = os.environ | {"MTOOLS_SKIP_CHECK": "1"}
    present = subprocess.run(["mdir", "-i", image, PASSWORD_ON_DISK], env=environment,
                             capture_output=True).returncode == 0
    if secret is None:
        if present:
            subprocess.run(["mdel", "-i", image, PASSWORD_ON_DISK], env=environment, check=True)
    else:
        with tempfile.TemporaryDirectory() as folder:
            path = Path(folder) / "password.yml"
            path.write_text(common.password_yml(secret), encoding="ascii")
            subprocess.run(["mcopy", "-o", "-i", image, path, PASSWORD_ON_DISK],
                           env=environment, check=True)
    print(f"PC disk image: {disk}")


def main(arguments=None):
    arguments = sys.argv[1:] if arguments is None else arguments
    target, file, no_password, options = parse(arguments)
    if target is None:
        if "--help" in options or "-h" in options or options or not sys.stdin.isatty():
            print(__doc__)
            return 0 if {"--help", "-h"} & set(options) else 2
        target = input(f"Target ({', '.join(TARGETS)}): ").strip()
        if target not in TARGETS:
            sys.exit(f"unknown target: {target}")
        arguments = [target, *arguments]
    if os.name == "nt":
        return run_in_wsl(arguments)
    secret = None if no_password else password(file)
    if no_password:
        os.environ.pop("MANTOS_PASSWORD", None)
    elif secret is None:
        print("No MANTOS_PASSWORD: Telnet and the file server will not start.", file=sys.stderr)
    else:
        try:
            common.password_yml(secret)
        except ValueError as error:
            sys.exit(str(error))
        os.environ["MANTOS_PASSWORD"] = secret
    try:
        if target == "pc":
            build_pc(options, secret)
        else:
            command = pi_command(options) if target == "pi" else tablet_command(options)
            subprocess.run(command, cwd=ROOT, check=True)
    except subprocess.CalledProcessError as error:
        return error.returncode
    return 0


if __name__ == "__main__":
    sys.exit(main())
