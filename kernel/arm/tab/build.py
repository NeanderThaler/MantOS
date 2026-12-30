"""Builds the test images of the Galaxy Tab S.

probe.img restarts by itself; probe-hang.img waits for the watchdog. With --selftest, tab-selftest.img runs the kernel self-test of the ARM port, and
with --system, tab-system.img shows the status program on the screen. Every
image carries a run number that its log repeats, so that an old log is not taken
for a new one.
"""

import argparse
import hashlib
import importlib.util
import os
import pathlib
import re
import subprocess
import time

import image

HERE = pathlib.Path(__file__).resolve().parent
RUST = HERE.parent / "rust"
LOAD_ADDRESS = 0x20008000
PREFIX = "arm-linux-gnueabihf-"
TARGET = "armv7a-none-eabi"


def assemble_object(obj, run, **symbols):
    command = [PREFIX + "as", "-march=armv7-a", "--defsym", f"RUN_ID={run:#x}"]
    for name, value in symbols.items():
        command += ["--defsym", f"{name}={value}"]
    subprocess.run(command + ["-o", obj, HERE / "entry.S"], check=True)


def pack(out, name, run, elf):
    binary = out / (name + ".bin")
    subprocess.run([PREFIX + "objcopy", "-O", "binary", elf, binary], check=True)
    path = out / (name + ".img")
    path.write_bytes(image.pack(binary.read_bytes(), f"mantos-{run:08x}"))
    return path


def assemble(out, name, run, hang):
    obj, elf = (out / (name + suffix) for suffix in (".o", ".elf"))
    assemble_object(obj, run, HANG=int(hang))
    subprocess.run([PREFIX + "ld", "-n", "-Ttext", hex(LOAD_ADDRESS), "-e", "_start",
                    "-o", elf, obj], check=True)
    return pack(out, name, run, elf)


def kernel_image(out, run, binary, name):
    """A kernel binary of the ARM port with the tablet's drivers and the Pi's programs."""
    spec = importlib.util.spec_from_file_location("pi_build", RUST / "build.py")
    pi = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(pi)
    pi.build_programs(out, "dhcp", None, None, [], tablet=True,
                      extra=("desktop", "calculator", "explorer", "notepad", "wifi", "taskmanager", "control-panel"))
    entry = out / "entry.o"
    assemble_object(entry, run, KERNEL=1)
    target = out / "cargo"
    subprocess.run([
        "cargo", "+" + pi.NIGHTLY, "build", "--release", "--locked", "--target", TARGET,
        "--manifest-path", RUST / "Cargo.toml", "--target-dir", target, "-Zbuild-std=core",
        "--features", "tab", "--bin", binary,
    ], check=True, env=os.environ | {"MANTOS_TAB_ENTRY": str(entry)})
    return pack(out, name, run, target / TARGET / "release" / binary)


def network_settings(path):
    """The name of the Wi-Fi network and the WPA2 key of its password, for the kernel."""
    values = {}
    for line in path.read_text(encoding="utf-8-sig").splitlines():
        key, separator, value = line.partition("=")
        value = value.strip()
        if len(value) >= 2 and value[0] == value[-1] and value[0] in "\"'":
            value = value[1:-1]
        if separator:
            values[key.strip()] = value
    name, password = values.get("WIFI_NAME"), values.get("WIFI_PASSWORD")
    if not name or not password:
        raise SystemExit(f"{path} needs WIFI_NAME and WIFI_PASSWORD")
    key = hashlib.pbkdf2_hmac("sha1", password.encode(), name.encode(), 4096, 32)
    settings = {"MANTOS_WIFI_SSID": name, "MANTOS_WIFI_PMK": key.hex()}
    # Telnet and the file server only start with a password.
    if "MANTOS_PASSWORD" in values:
        settings["MANTOS_PASSWORD"] = values["MANTOS_PASSWORD"]
    return settings


def panel_gamma(path):
    """The gamma values for 162 cd/m2 from the kernel log of LineageOS after
    reading /sys/class/lcd/panel/gamma_table, as hexadecimal digits."""
    rows = []
    for line in path.read_text(encoding="utf-8-sig", errors="replace").splitlines():
        values = re.findall(r"0x([0-9a-f]{2}),", line)
        if len(values) == 34 and values[0] == "83":
            rows.append("".join(values))
    if len(rows) < 62:
        raise SystemExit(f"{path} does not hold the panel's gamma table")
    return rows[51]


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--out", type=pathlib.Path, default=HERE.parents[2] / "target" / "tab")
    parser.add_argument("--run-id", type=lambda text: int(text, 0),
                        default=int(time.time()) & 0xFFFFFFFF)
    kind = parser.add_mutually_exclusive_group()
    kind.add_argument("--selftest", action="store_true")
    kind.add_argument("--system", action="store_true")
    parser.add_argument("--crash", choices=("fault", "panic"),
                        help="with --system: fail on purpose after 5 seconds")
    parser.add_argument("--wifi", type=pathlib.Path,
                        help="with --system: folder with the tablet's Wi-Fi firmware files")
    parser.add_argument("--env", type=pathlib.Path,
                        help="with --wifi: join the network of WIFI_NAME and WIFI_PASSWORD "
                             "in this file; the image then holds its key")
    parser.add_argument("--mac", help="with --wifi: the tablet's Wi-Fi address")
    parser.add_argument("--seconds", type=int,
                        help="with --system: restart into Android after this time (600); 0: never")
    parser.add_argument("--idle", type=int,
                        help="with --system: restart into Android after this long without "
                             "input (300); 0: never")
    parser.add_argument("--screen-off", type=int,
                        help="with --system: switch the screen off after this long without "
                             "input (30); 0: never")
    parser.add_argument("--gamma", type=pathlib.Path,
                        help="with --system: the panel's gamma table; without it the screen "
                             "stays on")
    parser.add_argument("--g2d", action="store_true",
                        help="with --system: try the 2D accelerator first")
    parser.add_argument("--repaint-timing", action="store_true",
                        help="with --system: measure full desktop repaints")
    args = parser.parse_args()
    args.out.mkdir(parents=True, exist_ok=True)
    out = args.out.resolve()
    if args.wifi:
        os.environ["MANTOS_WIFI_FIRMWARE"] = str(args.wifi.resolve())
    if args.env:
        os.environ.update(network_settings(args.env))
    if args.mac:
        os.environ["MANTOS_WIFI_MAC"] = args.mac
    if args.seconds is not None:
        os.environ["MANTOS_TAB_SECONDS"] = str(args.seconds)
    if args.idle is not None:
        os.environ["MANTOS_TAB_IDLE_SECONDS"] = str(args.idle)
    if args.screen_off is not None:
        os.environ["MANTOS_TAB_SCREEN_OFF_SECONDS"] = str(args.screen_off)
    if args.gamma:
        os.environ["MANTOS_TAB_GAMMA"] = panel_gamma(args.gamma)
    if args.g2d:
        os.environ["MANTOS_TAB_G2D"] = "1"
    if args.repaint_timing:
        os.environ["MANTOS_TAB_REPAINT_TIMING"] = "1"
    if args.crash:
        if not args.system:
            parser.error("--crash needs --system")
        os.environ["MANTOS_TAB_CRASH"] = args.crash
    if args.selftest:
        paths = [kernel_image(out, args.run_id, "mantos-selftest", "tab-selftest")]
    elif args.system:
        name = "tab-system" + (f"-{args.crash}" if args.crash else "")
        paths = [kernel_image(out, args.run_id, "mantos-tablet", name)]
    else:
        paths = [assemble(args.out, name, args.run_id, hang)
                 for name, hang in (("probe", False), ("probe-hang", True))]
    for path in paths:
        print(f"{path} ({path.stat().st_size} bytes, run {args.run_id:08x})")


if __name__ == "__main__":
    main()
