"""Builds the test images of the Galaxy Tab S.

probe.img restarts by itself; probe-hang.img waits for the watchdog. With --selftest, tab-selftest.img runs the kernel self-test of the ARM port, and
with --system, tab-system.img shows the status program on the screen. Every
image carries a run number that its log repeats, so that an old log is not taken
for a new one.
"""

import argparse
import hashlib
import os
import pathlib
import re
import subprocess
import sys
import time
import uuid

sys.path.insert(0, str(pathlib.Path(__file__).resolve().parent))
import arm_build as pi  # noqa: E402
import common  # noqa: E402
import image  # noqa: E402

ROOT = pathlib.Path(__file__).resolve().parents[2]
HERE = ROOT / "kernel/arm/tab"
RUST = ROOT / "kernel/arm/rust"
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
    common.objcopy_binary(elf, binary, PREFIX)
    path = out / (name + ".img")
    path.write_bytes(image.pack(binary.read_bytes(), f"mantos-{run:08x}"))
    return path


def assemble(out, name, run, hang=False, emmc_snapshot=False, emmc_status_rca=0):
    obj, elf = (out / (name + suffix) for suffix in (".o", ".elf"))
    assemble_object(obj, run, HANG=int(hang), EMMC_SNAPSHOT=int(emmc_snapshot),
                    EMMC_STATUS_RCA=emmc_status_rca)
    subprocess.run([PREFIX + "ld", "-n", "-Ttext", hex(LOAD_ADDRESS), "-e", "_start",
                    "-o", elf, obj], check=True)
    return pack(out, name, run, elf)


def kernel_image(out, run, binary, name, emmc_lba0=False, bootstrap_plan=None, bootstrap_payload=False,
                 default_runtime=False, default_loader=False, runtime_trial=False, disk_programs=False):
    """A kernel binary of the ARM port with the tablet's drivers and the Pi's programs."""
    pi.build_programs(out, "dhcp", None, None, [], tablet=True,
                      extra=("desktop", "calculator", "explorer", "notepad", "wifi", "taskmanager", "control-panel"))
    entry = out / "entry.o"
    bootstrap = bootstrap_plan is not None
    diagnostic_exit = bootstrap or bootstrap_payload or runtime_trial
    assemble_object(entry, run, KERNEL=1, EMMC_LBA0=int(emmc_lba0),
                    EMMC_STATUS_RCA=int(emmc_lba0),
                    EMMC_EXIT=int(diagnostic_exit), EMMC_KEYS=int(diagnostic_exit),
                    EMMC_BOOTSTRAP=int(bootstrap), EMMC_DEFAULT=int(default_loader or default_runtime),
                    EMMC_RUNTIME_TRIAL=int(runtime_trial))
    target = out / "cargo"
    env = os.environ | {"MANTOS_TAB_ENTRY": str(entry)}
    env.pop("MANTOS_TAB_EMMC_LBA0", None)
    env.pop("MANTOS_TAB_BOOTSTRAP_PLAN", None)
    check_cfg = "--check-cfg=cfg(mantos_tab_disk_programs)"
    if env.get("CARGO_ENCODED_RUSTFLAGS"):
        flags = env["CARGO_ENCODED_RUSTFLAGS"].split("\x1f") + [check_cfg]
        if disk_programs:
            flags.append("--cfg=mantos_tab_disk_programs")
        env["CARGO_ENCODED_RUSTFLAGS"] = "\x1f".join(flags)
    else:
        flags = env.get("RUSTFLAGS", "") + " " + check_cfg
        if disk_programs:
            flags += " --cfg=mantos_tab_disk_programs"
        env["RUSTFLAGS"] = flags.strip()
    features = "tab"
    if emmc_lba0:
        env.update(MANTOS_TAB_EMMC_LBA0="1", MANTOS_TAB_SECONDS="0",
                   MANTOS_TAB_IDLE_SECONDS="0")
    if bootstrap or bootstrap_payload:
        env.pop("MANTOS_TAB_EMMC_LBA0", None)
        env.pop("MANTOS_WIFI_FIRMWARE", None)
        env.pop("MANTOS_WIFI_FROM_CARD", None)
        features = "emmc-bootstrap-payload"
        if bootstrap:
            features = "emmc-bootstrap-loader"
            env["MANTOS_TAB_BOOTSTRAP_PLAN"] = str(bootstrap_plan)
    if default_runtime:
        features = "emmc-default-runtime"
        env["MANTOS_TAB_SECONDS"] = "0"
        env["MANTOS_TAB_IDLE_SECONDS"] = "0"
    if default_loader:
        features = "emmc-default-loader"
    if runtime_trial:
        env.pop("MANTOS_WIFI_FIRMWARE", None)
        env.pop("MANTOS_WIFI_FROM_CARD", None)
        env.pop("MANTOS_TAB_CRASH", None)
        features = "emmc-runtime-trial-loader" if bootstrap else "emmc-runtime-trial-payload"
        env["MANTOS_TAB_SECONDS"] = "10"
        env["MANTOS_TAB_IDLE_SECONDS"] = "0"
    subprocess.run([*common.arm_cargo(pi.NIGHTLY, "build", RUST / "Cargo.toml", TARGET, target),
                    "--features", features, "--bin", binary], check=True, env=env)
    return pack(out, name, run, target / TARGET / "release" / binary)


def disk_fixture(out, hello):
    """Replace only our marked disposable FAT32 fixture with current/fallback hello."""
    path = out / "tab-disk-programs.img"
    marker = out / ".tab-disk-programs.img.fixture"
    identity = b"mantos-disk-programs fixture\n"
    if marker.is_symlink() or (marker.exists() and (
            not marker.is_file() or marker.read_bytes() != identity)):
        raise SystemExit(f"refusing to overwrite unrelated marker: {marker}")
    if path.exists() and (not marker.is_file() or marker.read_bytes() != identity):
        raise SystemExit(f"refusing to overwrite unrelated file: {path}")
    candidate = out / ("." + path.name + "." + uuid.uuid4().hex + ".tmp")
    try:
        with candidate.open("xb") as stream:
            stream.truncate(64 * 1024 * 1024)
        subprocess.run(["mkfs.fat", "-F", "32", "-s", "1", str(candidate)], check=True)
        for folder in ("/mantos", "/mantos/bin", "/mantos/fallback"):
            subprocess.run(["mmd", "-i", str(candidate), "::" + folder], check=True)
        for destination in ("/mantos/bin/hello", "/mantos/fallback/hello"):
            subprocess.run(
                ["mcopy", "-i", str(candidate), str(hello), "::" + destination], check=True
            )
        if not marker.exists():
            with marker.open("xb") as stream:
                stream.write(identity)
        candidate.replace(path)
    finally:
        candidate.unlink(missing_ok=True)
    return path


def network_settings(path):
    """The name of the Wi-Fi network and the WPA2 key of its password, for the kernel."""
    values = common.read_env(path)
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
    parser.add_argument("--disk-programs", action="store_true",
                        help="with --system: load hello from a disposable read-only FAT32 fixture")
    kind.add_argument("--emmc-snapshot-sm-t805", action="store_true",
                      help="SM-T805 only: sample inherited eMMC host registers, then restart")
    kind.add_argument("--emmc-status-sm-t805", type=lambda value: int(value, 0), metavar="RCA",
                      help="SM-T805 only: send one CMD13 using a verified bootloader RCA, then restart")
    kind.add_argument("--emmc-bootstrap-sm-t805", type=pathlib.Path, metavar="PRIVATE_PLAN",
                      help="SM-T805 RECOVERY only: read-only internal loader and acceptance payload")
    kind.add_argument("--emmc-default-candidate-sm-t805", type=pathlib.Path, metavar="PRIVATE_PLAN",
                      help="offline candidate only: persistent runtime and pinned read-only loader")
    kind.add_argument("--emmc-runtime-trial-sm-t805", type=pathlib.Path, metavar="PRIVATE_PLAN",
                      help="RECOVERY only: pinned runtime acceptance with bounded return")
    parser.add_argument("--crash", choices=("fault", "panic"),
                        help="with --system: fail on purpose after 5 seconds")
    firmware = parser.add_mutually_exclusive_group()
    firmware.add_argument("--wifi", type=pathlib.Path,
                          help="with --system: Wi-Fi with the firmware files of this folder "
                               "in the image")
    firmware.add_argument("--wifi-from-card", action="store_true",
                          help="with --system: Wi-Fi with the firmware files of the microSD "
                               "card, in MantOS/firmware/bcm4354")
    parser.add_argument("--env", type=pathlib.Path,
                        help="with --wifi or --wifi-from-card: join the network of WIFI_NAME and WIFI_PASSWORD "
                             "in this file; the image then holds its key")
    parser.add_argument("--mac",
                        help="with --wifi or --wifi-from-card: the tablet's Wi-Fi address")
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
    parser.add_argument("--copy-to", type=pathlib.Path, help="also copy the images to this folder")
    args = parser.parse_args()
    emmc_mode = any((
        args.emmc_snapshot_sm_t805,
        args.emmc_status_sm_t805 is not None,
        args.emmc_bootstrap_sm_t805 is not None,
        args.emmc_default_candidate_sm_t805 is not None,
        args.emmc_runtime_trial_sm_t805 is not None,
    ))
    if args.disk_programs and emmc_mode:
        parser.error("--disk-programs cannot be combined with eMMC modes")
    if args.disk_programs and not args.system:
        parser.error("--disk-programs needs --system")
    if args.emmc_status_sm_t805 is not None and not 1 <= args.emmc_status_sm_t805 <= 0xffff:
        parser.error("--emmc-status-sm-t805 needs a verified, nonzero 16-bit RCA")
    default_candidate = args.emmc_default_candidate_sm_t805 is not None
    runtime_trial = args.emmc_runtime_trial_sm_t805 is not None
    bootstrap_plan = args.emmc_runtime_trial_sm_t805 or args.emmc_default_candidate_sm_t805 or args.emmc_bootstrap_sm_t805
    if bootstrap_plan:
        if not bootstrap_plan.is_file() or bootstrap_plan.stat().st_size != 96:
            parser.error("expected a 96-byte private bootstrap plan")
        if args.out.exists():
            parser.error("bootstrap needs a new private --out directory")
        if not default_candidate and (args.env or args.wifi or args.wifi_from_card or args.mac):
            parser.error("bootstrap diagnostics do not accept network options")
        if default_candidate and (args.env or args.mac) and not (args.wifi or args.wifi_from_card):
            parser.error("default runtime network options need --wifi or --wifi-from-card")
        if default_candidate and args.wifi:
            for name in ("bcmdhd_sta.bin", "nvram_net.txt_4354_a1"):
                if not (args.wifi / name).is_file():
                    parser.error(f"--wifi is missing {name}")
        os.umask(0o077)
    args.out.mkdir(parents=True, exist_ok=True)
    out = args.out.resolve()
    if args.wifi:
        os.environ.pop("MANTOS_WIFI_FROM_CARD", None)
        os.environ["MANTOS_WIFI_FIRMWARE"] = str(args.wifi.resolve())
    if args.wifi_from_card:
        os.environ.pop("MANTOS_WIFI_FIRMWARE", None)
        os.environ["MANTOS_WIFI_FROM_CARD"] = "1"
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
        if args.disk_programs:
            name += "-disk-programs"
        paths = [kernel_image(out, args.run_id, "mantos-tablet", name,
                              disk_programs=args.disk_programs)]
        if args.disk_programs:
            paths.append(disk_fixture(out, out / "programs" / "hello"))
    elif bootstrap_plan:
        if default_candidate or runtime_trial:
            prefix = "tab-emmc-runtime-trial" if runtime_trial else "tab-emmc-default"
            runtime = kernel_image(out, args.run_id, "mantos-tablet", prefix + "-runtime",
                                   default_runtime=default_candidate, runtime_trial=runtime_trial)
            payload = runtime.read_bytes()
            if len(payload) > (3 << 20) - 4096:
                parser.error("default runtime does not fit the reload stage")
            pinned = out / "default-private-plan.bin"
            pinned.write_bytes(bootstrap_plan.read_bytes() + hashlib.sha256(payload).digest())
            loader = kernel_image(out, args.run_id, "mantos-tablet", prefix + "-loader",
                                  emmc_lba0=True, bootstrap_plan=pinned, default_loader=default_candidate,
                                  runtime_trial=runtime_trial)
            paths = [loader, runtime]
        else:
            paths = [kernel_image(out, args.run_id, "mantos-tablet", "tab-emmc-bootstrap",
                              emmc_lba0=True, bootstrap_plan=bootstrap_plan.resolve()),
                 kernel_image(out, args.run_id, "mantos-tablet", "tab-emmc-acceptance",
                              bootstrap_payload=True)]
    elif args.emmc_snapshot_sm_t805:
        paths = [assemble(out, "tab-emmc-snapshot", args.run_id, emmc_snapshot=True)]
    elif args.emmc_status_sm_t805 is not None:
        paths = [assemble(out, "tab-emmc-status", args.run_id,
                          emmc_status_rca=args.emmc_status_sm_t805)]
    else:
        paths = [assemble(args.out, name, args.run_id, hang)
                 for name, hang in (("probe", False), ("probe-hang", True))]
    for path in paths:
        print(f"{path} ({path.stat().st_size} bytes, run {args.run_id:08x})")
    if args.copy_to:
        common.publish(paths, args.copy_to)


if __name__ == "__main__":
    main()
