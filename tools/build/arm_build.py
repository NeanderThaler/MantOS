"""Cross-build the ARMv6 smoke object and check its linked calling convention."""

import argparse
import base64
import hashlib
import ipaddress
import json
import os
from pathlib import Path
import re
import shutil
import subprocess
import sys

sys.path.insert(0, str(Path(__file__).resolve().parent))
import common  # noqa: E402


NIGHTLY = "nightly-2026-12-01"
TARGET = "armv6-none-eabi"
# std needs target_os="mantos"; TARGET remains the legacy output directory.
STD_TARGET = "armv6-unknown-mantos"
PREFIX = "arm-linux-gnueabihf-"
ROOT = Path(__file__).resolve().parents[2] / "kernel/arm/rust"
CHECKS = ROOT.parents[2] / "tools/checks/arm"
# MAX_PROGRAMS of card_programs.rs.
MAX_PROGRAMS = 32
# The programs must fit into FILE_BYTES of memory.rs, with room for modules.
MAX_PROGRAM_BYTES = 3 * 1024 * 1024
# The program folders of this run, which publish_programs copies.
PROGRAM_FOLDERS = set()
DESKTOP_PROGRAMS = (
    "desktop", "calculator", "explorer", "notepad", "taskmanager", "control-panel", "wifi",
)


def firmware_limit(kernel, native_log=False, sd_log=False):
    # The Pi reserves three 1 MiB sections for kernel code, data, BSS and stack.
    # The desktop image may use that whole window; the status image keeps 2 MiB.
    if kernel == "mantos-desktop":
        return 3 << 20
    if kernel:
        return 2 << 20
    if native_log or sd_log:
        return 262144
    return 65536


def output(*args):
    return subprocess.check_output(args, text=True)


def build(directory, ethernet=False, native_log=False, write=False, sd_log=False, display=False,
          kernel=None, serial_network=False, usb_diagnosis=False, test_modules=False,
          usb_storage_write=False, sd_modules=False, sd_speed=False):
    # These read their programs from the card.
    reads_card = kernel in ("mantos-system", "mantos-desktop")
    for command in ("cargo", "rustup", "readelf", PREFIX + "ar", PREFIX + "ld",
                    PREFIX + "as", PREFIX + "objcopy", PREFIX + "nm"):
        if not shutil.which(command):
            sys.exit(f"Missing prerequisite: {command}")
    components = output("rustup", "component", "list", "--installed", "--toolchain", NIGHTLY)
    if "rust-src" not in components.split():
        sys.exit(f"Install rust-src with rustup component add rust-src --toolchain {NIGHTLY}")

    cargo = [*common.arm_cargo(NIGHTLY, "rustc", ROOT / "Cargo.toml", TARGET, directory),
             "--message-format=json-render-diagnostics"]
    cpu = ["--", "-C", "target-cpu=arm1176jzf-s"]
    messages = output(*cargo, "--lib", *cpu)
    # Use Cargo's artifact paths, never a stale rlib from a previous toolchain.
    libraries = {}
    for line in messages.splitlines():
        message = json.loads(line)
        if message["reason"] == "compiler-artifact":
            for path in message["filenames"]:
                if path.endswith(".rlib"):
                    libraries[message["target"]["name"]] = path

    archive = libraries["mantos_arm_smoke"]
    members = [s for s in output(PREFIX + "ar", "t", archive).splitlines() if s.endswith(".o")]
    if len(members) != 1:
        sys.exit(f"Expected one smoke object, got {members}")
    obj = directory / TARGET / "smoke.o"
    obj.write_bytes(subprocess.check_output([PREFIX + "ar", "p", archive, members[0]]))
    attributes = output("readelf", "-hArW", obj)
    for pattern in (
        r"Class:\s+ELF32", r"Data:.*little endian", r"Machine:\s+ARM\b",
        r"Tag_CPU_name:\s+\"arm1176jzf-s\"", r"Tag_CPU_arch:\s+v6\b",
        r"R_ARM_CALL.*__aeabi_fmul\b", r"R_ARM_CALL.*__aeabi_fadd\b",
    ):
        if not re.search(pattern, attributes):
            sys.exit(f"Unexpected ARM object: missing {pattern}\n{attributes}")

    # AAELF32 defines the float ABI flag on ET_EXEC/ET_DYN, not ET_REL.
    elf = obj.with_suffix(".elf")
    subprocess.run([
        PREFIX + "ld", "--gc-sections", "-Ttext=0x8000", "-e", "mantos_arm_smoke",
        "-u", "mantos_arm_smoke_f32", "-o", elf, obj, libraries["compiler_builtins"],
    ], check=True)
    header = output("readelf", "-hA", elf)
    if "soft-float ABI" not in header or "hard-float ABI" in header or "VFP registers" in header:
        sys.exit(f"Expected GNU ld to produce a soft-float ARM executable\n{header}")
    print(f"Verified ARM1176 soft-float: {obj} and {elf} (not firmware)")
    if native_log:
        name = "mantos-native-log"
    elif kernel:
        name = "mantos-system" if kernel == "mantos-desktop" else kernel
    else:
        name = "mantos-ethernet" if ethernet else "mantos-display" if display else "mantos-arm"
    selected = [name for name, enabled in (
        ("native-log-write", write), ("ethernet-log", sd_log), ("serial-network", serial_network),
        ("hdmi", kernel in ("mantos-system", "mantos-desktop")),
        ("usb-thread", kernel in ("mantos-system", "mantos-desktop")),
        ("hdmi-desktop", kernel == "mantos-desktop"),
        ("usb-diagnosis", usb_diagnosis), ("test-modules", test_modules),
        ("usb-storage-write", usb_storage_write), ("sd-read", reads_card),
        ("sd-modules", sd_modules), ("sd-speed", sd_speed)) if enabled]
    features = ["--features", ",".join(selected)] if selected else []
    messages = output(*cargo, "--bin", name, *features, *cpu)
    firmware, = [
        Path(item["executable"]) for item in map(json.loads, messages.splitlines())
        if item["reason"] == "compiler-artifact" and item["target"]["name"] == name
        and item["executable"]
    ]
    info = output("readelf", "-hrW", firmware)
    if (not re.search(r"Entry point address:\s+0x8000\b", info)
            or "soft-float ABI" not in info or "There are no relocations" not in info):
        sys.exit(f"Unexpected ARM firmware layout\n{info}")
    if native_log:
        name = "mantos-log-write" if write else "mantos-log-probe"
        # Keep each mode's symbols: Cargo gives both the same file name.
        firmware = Path(shutil.copy(firmware, obj.with_name(name + ".elf")))
        if ("write_sector" in output(PREFIX + "nm", firmware)) != write:
            sys.exit(f"{name}: SD write code must be present only in the write image")
    if sd_log or kernel:
        name = f"{kernel}-serial" if serial_network else kernel or "mantos-ethernet-log"
        firmware = Path(shutil.copy(firmware, obj.with_name(name + ".elf")))
    if kernel:
        check_sd_code(name, output(PREFIX + "nm", "--demangle", firmware), reads_card)
    image = obj.with_name(name + ".bin")
    common.objcopy_binary(firmware, image, PREFIX)
    data = image.read_bytes()
    maximum_size = firmware_limit(kernel, native_log, sd_log)
    if not 0 < len(data) <= maximum_size:
        sys.exit(f"Invalid firmware size: {len(data)} (maximum {maximum_size})")
    print(f"Trial image: {image} ({len(data)} bytes, SHA-256 {hashlib.sha256(data).hexdigest()})")
    return elf, firmware, image


# What writes the SD card, which also starts Linux. The feature sd-read does not compile it.
SD_WRITE_CODE = (r"sdhost\b.*(write_sector(?!_data)|allow_writes|write_data_block|wait_write_complete"
                 r"|wait_card_ready)|preallocated_log|mantos_arm_smoke::native_log::|native_card::open\b")


def check_sd_code(name, symbols, reads_card):
    """Only an image which reads the card may hold SD card code, and none which writes."""
    if not reads_card and "sdhost" in symbols:
        sys.exit(f"{name} must not contain SD card code")
    if found := re.search(SD_WRITE_CODE, symbols):
        sys.exit(f"{name} must not contain SD write code: {found[0]}")


def update(path, content):
    """Write a file only if it changed, so that Cargo does not build again."""
    if not path.exists() or path.read_bytes() != content:
        path.write_bytes(content)


def settings_files(address, gateway, dns, startup, test_modules=False, desktop=False,
                   sd_modules=()):
    network = f"address: {address}\n"
    if str(address) != "dhcp":
        network += f"gateway: {gateway}\ndns: {dns}\n"
    if time_server := os.environ.get("MANTOS_TIME"):
        network += f"time: {time_server}\n"
    files = {
        "keyboard.yml": "layout: de\n",
        "network.yml": network,
        "startup.yml": "programs:\n" + "".join(f"  - {command}\n" for command in startup),
    }
    if test_modules:
        files["modules.yml"] = "modules:\n  - test-module\n  - missing-module\n"
    if sd_modules:
        files["modules.yml"] = "modules:\n" + "".join(f"  - {module}\n" for module in sd_modules)
    if desktop:
        files["desktop.yml"] = (ROOT.parents[2] / "config/desktop.yml").read_text(encoding="utf-8")
    password = os.environ.get("MANTOS_PASSWORD")
    if password is not None:
        files["password.yml"] = common.password_yml(password)
    tunnel = os.environ.get("MANTOS_TUNNEL")
    if tunnel:
        key = os.environ.get("MANTOS_TUNNEL_KEY")
        if not key:
            raise ValueError("MANTOS_TUNNEL needs MANTOS_TUNNEL_KEY")
        files["tunnel.yml"] = Path(tunnel).read_text(encoding="utf-8")
        files["tunnel.key"] = ssh_key_seed(key).hex() + "\n"
        if "/bin/tunnel" not in startup:
            files["startup.yml"] += "  - /bin/tunnel\n"
    return files


def build_large_program(directory, name):
    """Cross-build a program that does not fit into the usual 1 MiB, for the tests."""
    script = ROOT.parents[2] / "programs/sdk/linker_arm_large.ld"
    flags = ["-Ctarget-cpu=arm1176jzf-s", "-Crelocation-model=static", f"-Clink-arg=-T{script}",
             "-Clink-arg=-zmax-page-size=4096"]
    subprocess.run(common.arm_cargo(
        NIGHTLY, "build", ROOT.parents[2] / "programs" / name / "Cargo.toml", TARGET,
        directory / "program-build"), check=True, env=os.environ | {"CARGO_ENCODED_RUSTFLAGS": "\x1f".join(flags),
                                     "CARGO_PROFILE_RELEASE_STRIP": "true"})
    return directory / "program-build" / TARGET / "release" / name


def build_fetch(directory):
    """Build std fetch for the optional Pi Wi-Fi HTTP trial."""
    repository = ROOT.parents[2]
    script = repository / "programs/sdk/linker_arm_large.ld"
    output = directory.resolve() / "program-build" / TARGET / "release" / "fetch"
    environment = os.environ.copy()
    environment.update({
        "MANTOS_HTTPS_CRATE": str(repository / "programs/fetch"),
        "MANTOS_HTTPS_BIN": "fetch",
        "MANTOS_HTTPS_OUTPUT": str(output),
        "MANTOS_HTTPS_LINKER": str(script),
        "CARGO_PROFILE_RELEASE_STRIP": "true",
        "CARGO_PROFILE_RELEASE_OPT_LEVEL": "z",
        "CARGO_PROFILE_RELEASE_LTO": "true",
    })
    subprocess.run([
        "bash", str(repository / "tools/std/https_build.sh"), STD_TARGET, "build",
    ], check=True, env=environment)
    return output


def ssh_key_seed(path):
    """The secret of an Ed25519 key without passphrase, as ssh-keygen writes it."""
    error = ValueError(f"{path} is not an Ed25519 key without passphrase")
    lines = Path(path).read_text(encoding="ascii").splitlines()
    data = base64.b64decode("".join(line for line in lines if not line.startswith("-")))
    magic = b"openssh-key-v1\0"
    if not data.startswith(magic):
        raise error
    offset = len(magic)

    def number():
        nonlocal offset
        offset += 4
        return int.from_bytes(data[offset - 4:offset], "big")

    def string():
        nonlocal offset
        length = number()
        offset += length
        return data[offset - length:offset]

    if (string(), string(), string(), number()) != (b"none", b"none", b"", 1):
        raise error
    string()  # the public key
    data, offset = string(), 0
    number(), number()  # check numbers
    if string() != b"ssh-ed25519":
        raise error
    string()  # the public key again
    secret = string()
    if len(secret) != 64:
        raise error
    return secret[:32]


def program_names(tablet=False, test_modules=False, extra=(), desktop=False):
    if desktop:
        return [*DESKTOP_PROGRAMS, "msh", "hello", "load", "parent", "worker"]
    names = ["console", "demo", "fileserver", "hello", "load", "messages", "msh", "nslookup", "parent", "passwd", "ping", "status", "telnetd", "top", "tunnel", "webserver", "worker", *extra]
    # Normal ARM images use the SDK API; the Wi-Fi HTTP trial needs /bin/fetch.
    if not tablet and os.environ.get("MANTOS_RTL8188CUS_HTTP_TRIAL") == "1":
        names.append("fetch")
    if test_modules:
        names.append("testmodule")
    return names


def program_set(names, programs, directory):
    """Writes the folder for the card with the programs, and the table of them for the kernel.

    `names` are the files in `programs`. Returns the folder.
    """
    # The desktop's startup and menus name the calculator `calc`.
    files = {"calc" if name == "calculator" else name: (programs / name).read_bytes() for name in names}
    if len(files) > MAX_PROGRAMS:
        raise ValueError(f"{len(files)} programs, but the kernel takes {MAX_PROGRAMS}")
    size = sum(len(data) for data in files.values())
    if size > MAX_PROGRAM_BYTES:
        raise ValueError(f"the programs have {size} bytes, but the kernel takes {MAX_PROGRAM_BYTES}")
    files = sorted(files.items())
    digests = [hashlib.sha256(data).digest() for _, data in files]
    listing = "".join(f"{name} {len(data)} {digest.hex()}\n"
                      for (name, data), digest in zip(files, digests))
    # Other programs get another folder, so that each kernel keeps its own.
    place = f"MantOS/programs/{hashlib.sha256(listing.encode()).hexdigest()[:16]}"
    folder = directory / "card" / place
    folder.mkdir(parents=True, exist_ok=True)
    entries = []
    for (name, data), digest in zip(files, digests):
        update(folder / name, data)
        entries.append(f'        mantos_arm_smoke::card_programs::Program {{ name: "{name}", '
                       f'size: {len(data)}, sha256: [{", ".join(map(str, digest))}] }},\n')
    update(programs / "program_set.rs", (
        "mantos_arm_smoke::card_programs::ProgramSet {\n"
        f'    folder: "{place}",\n'
        "    programs: &[\n" + "".join(entries) + "    ],\n}\n").encode())
    return folder


def publish_programs(destination):
    """Copy the program folders beside the published images."""
    for folder in sorted(PROGRAM_FOLDERS):
        target = Path(destination) / "card" / folder.relative_to(folder.parents[2])
        shutil.copytree(folder, target, dirs_exist_ok=True)
        print(f"Programs for the card: copy {Path(destination) / 'card' / 'MantOS'} to its root ({target})")


def build_programs(directory, address, gateway, dns, startup, test_modules=False, extra=(), tablet=False,
                   desktop=False, sd_modules=()):
    """Cross-build the PC's programs from the same sources, for the kernel images."""
    programs = directory / "programs"
    programs.mkdir(parents=True, exist_ok=True)
    script = ROOT.parents[2] / "programs/sdk/linker_arm.ld"
    flags = ["-Ctarget-cpu=arm1176jzf-s", "-Crelocation-model=static", f"-Clink-arg=-T{script}",
             "-Clink-arg=-zmax-page-size=4096", '--cfg=getrandom_backend="custom"']
    environment = os.environ | {"CARGO_ENCODED_RUSTFLAGS": "\x1f".join(flags),
                                "CARGO_PROFILE_RELEASE_STRIP": "true"}
    names = program_names(tablet, test_modules, extra, desktop)
    for name in names:
        if name == "fetch":
            artifact = build_fetch(directory)
        else:
            features = ["--features", "alloc"] if name == "worker" else []
            if name == "webserver" and tablet:
                features = ["--features", "tablet"]
            build_std = "core,alloc" if name in ("notepad", "worker", "taskmanager") else "core"
            subprocess.run([*common.arm_cargo(
                NIGHTLY, "build", ROOT.parents[2] / "programs" / name / "Cargo.toml", TARGET,
                directory / "program-build", build_std), *features], check=True, env=environment)
            artifact = directory / "program-build" / TARGET / "release" / name
        update(programs / name, artifact.read_bytes())
    if test_modules:
        fallback_env = environment.copy()
        subprocess.run([*common.arm_cargo(
            NIGHTLY, "build", ROOT.parents[2] / "programs/testmodule/Cargo.toml", TARGET,
            directory / "program-build-fallback"), "--features", "fallback"],
            check=True, env=fallback_env)
        update(programs / "testmodule-fallback",
               (directory / "program-build-fallback" / TARGET / "release/testmodule").read_bytes())
        update(programs / "testmodule-current", (programs / "testmodule").read_bytes())
    update(programs / "index.html", (ROOT.parents[2] / "www/index.html").read_bytes())
    settings = settings_files(address, gateway, dns, startup, test_modules, desktop, sd_modules)
    for name, content in settings.items():
        update(programs / name, content.encode())
    for name in ("password.yml", "tunnel.yml", "tunnel.key"):
        if name not in settings:
            (programs / name).unlink(missing_ok=True)
    # Without a password or tunnel there are no such files, so the list is not fixed.
    entries = "".join(f'setting!("{name}"),\n' for name in settings)
    (programs / "settings.rs").write_text(f"RamEntry::directory(\"conf\", &[\n{entries}])\n")
    # The tunnel needs its settings, which the tablet and the compact Wi-Fi trial do not have.
    no_tunnel = tablet or os.environ.get("MANTOS_PI_WIFI_TRIAL_IMAGE") == "1"
    folder = program_set([name for name in names if not (name == "tunnel" and no_tunnel)],
                         programs, directory)
    PROGRAM_FOLDERS.add(folder)
    print(f"Programs for the card: {folder}")
    os.environ["MANTOS_PROGRAMS"] = str(programs)


def ethernet_config(args, parser):
    if args.check:
        # TEST-NET-1, never the Pi's Linux network or SSH address.
        return bytes.fromhex("c0000201 c0000202 020000000002 01020304")
    if not all((args.local_ip, args.peer_ip, args.peer_mac, args.run_id)):
        parser.error("an Ethernet build needs --local-ip --peer-ip --peer-mac --run-id")
    local = args.local_ip
    peer = args.peer_ip
    if peer == local or any(ip.is_loopback or ip.is_multicast or ip.is_unspecified
                           or ip.is_reserved for ip in (local, peer)):
        parser.error("choose distinct on-link unicast IPv4 addresses")
    if not re.fullmatch(r"([0-9a-fA-F]{2}:){5}[0-9a-fA-F]{2}", args.peer_mac):
        parser.error("use a colon-separated six-byte MAC")
    mac = bytes.fromhex(args.peer_mac.replace(":", ""))
    if mac == bytes(6) or mac[0] & 1 or not 0 < args.run_id <= 0xffffffff:
        parser.error("expected a unicast MAC and a nonzero 32-bit run ID")
    return local.packed + peer.packed + mac + args.run_id.to_bytes(4, "big")


def native_log_config(args, parser):
    if args.run_id is None or not 0 < args.run_id <= 0xffffffff:
        parser.error("an SD log build needs a nonzero 32-bit --run-id")
    if None in (args.log_lba, args.log_slots, args.marker_run_id):
        parser.error("an SD log build needs --log-lba --log-slots --marker-run-id; "
                     "get them from tools/misc/mlgr_log_prepare.py locate")
    if (not 0 < args.log_lba <= 0xffffffff or not 2 <= args.log_slots <= 64
            or not 0 < args.marker_run_id <= 0xffffffff):
        parser.error("the log location or marker is out of range")
    values = (args.run_id, args.log_lba, args.log_slots, args.marker_run_id)
    return b"".join(value.to_bytes(4, "big") for value in values)


def check_calls(elf):
    from unicorn import Uc, UC_ARCH_ARM, UC_MODE_ARM
    from unicorn.arm_const import (
        UC_CPU_ARM_1176, UC_ARM_REG_LR, UC_ARM_REG_PC, UC_ARM_REG_R0, UC_ARM_REG_SP,
    )

    # Load the linked text and read-only data, but never create a boot image.
    raw = subprocess.check_output([PREFIX + "objcopy", "-O", "binary", elf, "/dev/stdout"])
    symbols = {}
    for line in output(PREFIX + "nm", "--defined-only", elf).splitlines():
        address, _, name = line.split(maxsplit=2)
        symbols[name] = int(address, 16)
    cpu = Uc(UC_ARCH_ARM, UC_MODE_ARM)
    cpu.ctl_set_cpu_model(UC_CPU_ARM_1176)
    cpu.mem_map(0x8000, (len(raw) + 4095) & ~4095)
    cpu.mem_write(0x8000, raw)
    cpu.mem_map(0x100000, 0x4000)
    for name, argument, expected in (
        ("mantos_arm_smoke", 0, 0xA5A55A5A),
        ("mantos_arm_smoke_f32", 0x40800000, 0x40400000),  # 4.0 * 0.5 + 1.0
    ):
        cpu.reg_write(UC_ARM_REG_SP, 0x104000)
        cpu.reg_write(UC_ARM_REG_LR, 0x4000)
        cpu.reg_write(UC_ARM_REG_R0, argument)
        cpu.emu_start(symbols[name], 0x4000, count=100000)
        if cpu.reg_read(UC_ARM_REG_PC) != 0x4000 or cpu.reg_read(UC_ARM_REG_R0) != expected:
            sys.exit(f"{name} failed the ARM1176 register call test")
    print("ARM1176 integer and soft-float calls returned expected results in r0")


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--check", action="store_true", help="also run the linked code in Unicorn")
    parser.add_argument("--ethernet", action="store_true", help="build the separate wired diagnostic image")
    parser.add_argument("--native-log", action="store_true", help="build the read-only native SD log probe")
    parser.add_argument("--write", action="store_true",
                        help="with --native-log: build the image that appends one record")
    parser.add_argument("--sd-log", action="store_true",
                        help="with --ethernet: save each checkpoint to MANTOS.LOG")
    parser.add_argument("--log-lba", type=int, help="first card sector of MANTOS.LOG")
    parser.add_argument("--log-slots", type=int)
    parser.add_argument("--marker-run-id", type=int)
    parser.add_argument("--display", action="store_true", help="build the isolated ST7789 bring-up image")
    parser.add_argument("--selftest", action="store_true",
                        help="build the kernel self-test with threads and programs")
    parser.add_argument("--system", action="store_true",
                        help="build MantOS with the status program on the ST7789 display")
    parser.add_argument("--desktop", action="store_true",
                        help="build a separate HDMI desktop image; the ST7789 image is unchanged")
    parser.add_argument("--test-modules", action="store_true",
                        help="with --system: include the current/fallback test module")
    parser.add_argument("--sd-modules", nargs="+", metavar="NAME",
                        help="with --system: run these modules from /MantOS/kernel on partition p3 "
                             "of the SD card, beside the programs; not yet tried on the board")
    parser.add_argument("--sd-speed", action="store_true",
                        help="with --system: measure at boot how fast the SD card is read; only reads")
    parser.add_argument("--serial-network", action="store_true",
                        help="with --system: use the second serial port as network, for QEMU")
    parser.add_argument("--usb-diagnosis", action="store_true",
                        help="with --system: show USB diagnostics if the network does not start")
    parser.add_argument("--usb-storage-write", action="store_true",
                        help="with --system: enable the USB-stick write diagnostic")
    parser.add_argument("--startup", nargs="+", metavar="COMMAND",
                        help="with --system: programs that start after boot; "
                             "--desktop always starts /bin/desktop")
    parser.add_argument("--address", default="192.168.178.36/24",
                        help="with --system: 'dhcp' or address of the Pi and network length")
    parser.add_argument("--gateway", type=ipaddress.IPv4Address, default="192.168.178.1")
    parser.add_argument("--dns", type=ipaddress.IPv4Address, default="192.168.178.1")
    parser.add_argument("--seconds", type=int,
                        help="with --system: time until restart (60); with --desktop: 0 waits "
                             "for the restart command, the default")
    parser.add_argument("--local-ip", type=ipaddress.IPv4Address)
    parser.add_argument("--peer-ip", type=ipaddress.IPv4Address)
    parser.add_argument("--peer-mac")
    parser.add_argument("--run-id", type=int)
    parser.add_argument("--copy-to", type=Path, help="also copy the image and its symbols to this folder")
    args = parser.parse_args()
    if args.ethernet + args.native_log + args.display + args.selftest + args.system + args.desktop > 1:
        parser.error("choose only one of --ethernet, --native-log, --display, --selftest, --system and --desktop")
    if args.native_log and args.check:
        parser.error("test the native SD logger with tools/checks/arm/check_native_log.py")
    kernel = ("mantos-selftest" if args.selftest else "mantos-system" if args.system
              else "mantos-desktop" if args.desktop else None)
    if args.startup is None:
        args.startup = (["/bin/desktop"] if args.desktop else
                        ["/bin/status", "/bin/webserver", "/bin/telnetd", "/bin/fileserver"])
    if args.desktop and args.startup != ["/bin/desktop"]:
        parser.error("--desktop starts only /bin/desktop; use --system for custom startup programs")
    if args.seconds is None:
        args.seconds = 0 if args.desktop else 60
    if args.desktop and os.environ.get("MANTOS_TUNNEL"):
        parser.error("--desktop does not include /bin/tunnel")
    if args.address != "dhcp":
        try:
            args.address = ipaddress.IPv4Interface(args.address)
        except ValueError:
            parser.error("--address must be 'dhcp' or an IPv4 address with a prefix")
    if kernel and args.check:
        parser.error("use tools/checks/arm/check_selftest.py or tools/checks/arm/check_system.py")
    if args.seconds == 0:
        if not (args.system or args.desktop):
            parser.error("--seconds 0 requires --system or --desktop")
    elif not 10 <= args.seconds <= 86400:
        parser.error("--seconds must be 0 with --system or --desktop, or from 10 to 86400")
    if args.test_modules and not args.system:
        parser.error("--test-modules requires --system")
    if args.sd_modules and (not args.system or args.test_modules):
        parser.error("--sd-modules requires --system and excludes --test-modules")
    if args.sd_modules and (len(args.sd_modules) > 8 or not all(
            re.fullmatch(r"[a-z0-9][a-z0-9-]{0,30}", name) for name in args.sd_modules)):
        parser.error("--sd-modules takes up to 8 names of small letters, digits and '-'")
    if args.sd_speed and (not args.system or args.sd_modules):
        parser.error("--sd-speed requires --system and excludes --sd-modules")
    if args.serial_network and not args.system:
        parser.error("--serial-network requires --system")
    if args.usb_storage_write and not args.system:
        parser.error("--usb-storage-write requires --system")
    if args.usb_diagnosis and not args.system:
        parser.error("--usb-diagnosis requires --system")
    if args.usb_diagnosis and args.serial_network:
        parser.error("choose --usb-diagnosis or --serial-network")
    log_options = any(x is not None for x in (args.log_lba, args.log_slots, args.marker_run_id))
    if args.write and not args.native_log or args.sd_log and not args.ethernet:
        parser.error("--write requires --native-log, and --sd-log requires --ethernet")
    if log_options and not (args.native_log or args.sd_log):
        parser.error("log options require --native-log or --ethernet --sd-log")
    if args.sd_log and args.check:
        parser.error("test the logged Ethernet image with tools/checks/arm/check_ethernet_log.py")
    network_options = any(x is not None for x in (args.local_ip, args.peer_ip, args.peer_mac))
    if network_options and (not args.ethernet or args.native_log or args.check):
        parser.error("network parameters are only accepted for explicit --ethernet builds without --check")
    if args.run_id is not None and (
        not (args.ethernet or args.native_log) or (args.ethernet and args.check)
    ):
        parser.error("--run-id requires a non-check --ethernet or --native-log build")
    os.environ["LC_ALL"] = "C"
    directory = Path(os.environ.get("CARGO_TARGET_DIR", ROOT / "target")).resolve()
    if kernel:
        if os.environ.get("MANTOS_PI_WIFI_TRIAL_IMAGE") == "1" and (
            os.environ.get("MANTOS_TUNNEL") or "/bin/tunnel" in args.startup
        ):
            parser.error("the compact Pi Wi-Fi trial does not include /bin/tunnel")
        directory /= "kernel-desktop" if args.desktop else "kernel"
        build_programs(directory, args.address, args.gateway, args.dns, args.startup,
                       args.test_modules, desktop=args.desktop, sd_modules=args.sd_modules or ())
        os.environ["MANTOS_RUN_SECONDS"] = str(args.seconds)
    if args.display:
        directory /= "display-test" if args.check else "display"
    if args.ethernet:
        directory /= "ethernet-test" if args.check else "ethernet-log" if args.sd_log else "ethernet"
        config = ethernet_config(args, parser)
        directory.mkdir(parents=True, exist_ok=True)
        config_path = directory / "network.bin"
        update(config_path, config)
        os.environ["MANTOS_ETH_CONFIG"] = str(config_path)
    if args.native_log or args.sd_log:
        if args.native_log:
            directory /= "native-log"
        config = native_log_config(args, parser)
        directory.mkdir(parents=True, exist_ok=True)
        config_path = directory / "log-config.bin"
        update(config_path, config)
        os.environ["MANTOS_LOG_CONFIG"] = str(config_path)
    try:
        linked, firmware, image = build(directory, args.ethernet, args.native_log, args.write,
                                        args.sd_log, args.display, kernel, args.serial_network,
                                        args.usb_diagnosis, args.test_modules,
                                        args.usb_storage_write, bool(args.sd_modules), args.sd_speed)
        if args.check:
            if args.display:
                subprocess.run([sys.executable, CHECKS / "check_display.py", image,
                                "--kernel-elf", firmware], check=True)
                for fault in ("timer-stuck", "spi-stuck", "panel-silent", "pixel-error"):
                    subprocess.run([sys.executable, CHECKS / "check_display.py", image,
                                    "--kernel-elf", firmware, "--fault", fault], check=True)
            else:
                check_calls(linked)
                check = "check_ethernet.py" if args.ethernet else "check_probe.py"
                subprocess.run([sys.executable, CHECKS / check, image,
                                "--kernel-elf", firmware], check=True)
        if args.copy_to:
            common.publish([image, firmware], args.copy_to)
            publish_programs(args.copy_to)
    except subprocess.CalledProcessError as exc:
        sys.exit(str(exc))
