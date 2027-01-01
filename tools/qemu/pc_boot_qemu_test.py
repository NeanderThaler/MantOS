#!/usr/bin/env python3
"""Exercise dangerous PC boot cases on disposable disk copies."""

import argparse
import os
from pathlib import Path
import re
import select
import shutil
import struct
import subprocess
import tempfile
import time

import sys
sys.path.insert(0, str(Path(__file__).resolve().parents[1] / "misc"))
from conformance import _install_stage1, _install_stage2
sys.path.insert(0, str(Path(__file__).resolve().parents[1]))
from kernel_set import DiskSets
from make_disk import disk_inputs, install_inputs

ROOT = Path(__file__).resolve().parents[2]
PARTITION = 1048576


# Starts with the A20 line off; the number chooses who has to turn it on.
A20_WAYS = {"a20-bios": 0, "a20-keyboard": 1, "a20-port92": 2}


def tool(name):
    cached = Path.home() / ".cache/mantos-qa/root/usr/bin" / name
    return str(cached) if cached.exists() else name


def run(command, **kwargs):
    check = kwargs.pop("check", True)
    return subprocess.run(command, check=check, stdout=subprocess.PIPE,
                          stderr=subprocess.PIPE, **kwargs)


def mcopy(disk, source, destination):
    run([tool("mcopy"), "-o", "-i", f"{disk}@@{PARTITION}", str(source), destination])


def remove_kernel_folders(disk):
    for folder in ("current", "fallback"):
        for name in ("kernel.sys", "set.yml"):
            run([tool("mdel"), "-i", f"{disk}@@{PARTITION}",
                 f"::/MantOS/kernel/{folder}/{name}"], check=False)
        run([tool("mrd"), "-i", f"{disk}@@{PARTITION}",
             f"::/MantOS/kernel/{folder}"], check=False)
    run([tool("mrd"), "-i", f"{disk}@@{PARTITION}", "::/MantOS/kernel"], check=False)
    run([tool("mrd"), "-i", f"{disk}@@{PARTITION}", "::/MantOS"], check=False)


class FatImage:
    def __init__(self, disk):
        self.disk = disk
        with disk.open("r+b") as stream:
            stream.seek(PARTITION)
            self.bpb = stream.read(512)
        self.spc = self.bpb[13]
        self.reserved = struct.unpack_from("<H", self.bpb, 14)[0]
        self.fats = self.bpb[16]
        self.fat_size = struct.unpack_from("<I", self.bpb, 36)[0]
        self.root = struct.unpack_from("<I", self.bpb, 44)[0]
        self.fat_start = PARTITION + self.reserved * 512
        self.data_start = self.fat_start + self.fats * self.fat_size * 512

    def fat_offset(self, cluster):
        offset = cluster * 4
        return self.fat_start + (offset // 512) * 512, offset % 512

    def get(self, cluster):
        sector, offset = self.fat_offset(cluster)
        with self.disk.open("rb") as stream:
            stream.seek(sector + offset)
            return struct.unpack("<I", stream.read(4))[0] & 0x0fffffff

    def set(self, cluster, value):
        sector, offset = self.fat_offset(cluster)
        with self.disk.open("r+b") as stream:
            stream.seek(sector + offset)
            old = struct.unpack("<I", stream.read(4))[0]
            stream.seek(sector + offset)
            stream.write(struct.pack("<I", (old & 0xf0000000) | value))

    def cluster_sector(self, cluster, index=0):
        return self.data_start + ((cluster - 2) * self.spc + index) * 512

    def root_entry(self, name):
        cluster = self.root
        visited = set()
        while cluster >= 2 and cluster < 0x0ffffff8 and cluster not in visited:
            visited.add(cluster)
            with self.disk.open("rb") as stream:
                for index in range(self.spc):
                    stream.seek(self.cluster_sector(cluster, index))
                    data = stream.read(512)
                    for at in range(0, 512, 32):
                        entry = data[at:at + 32]
                        if entry[0] == 0:
                            return None
                        if entry[:11] == name and entry[11] != 0x0f:
                            cluster_low = struct.unpack_from("<H", entry, 26)[0]
                            cluster_high = struct.unpack_from("<H", entry, 20)[0]
                            return cluster, index, at, cluster_low | (cluster_high << 16)
            if self.get(cluster) >= 0x0ffffff8:
                break
            cluster = self.get(cluster)
        return None

    def fragment(self, name, data, directory):
        found = self.root_entry(name)
        if found is None:
            raise ValueError(f"missing FAT32 file {name!r}")
        count = (len(data) + self.spc * 512 - 1) // (self.spc * 512)
        with self.disk.open("rb") as stream:
            stream.seek(self.fat_start)
            fat_data = stream.read(self.fat_size * 512)
        free = []
        for cluster in range(2, min(len(fat_data) // 4, 0x0ffffff0)):
            if struct.unpack_from("<I", fat_data, cluster * 4)[0] & 0x0fffffff == 0:
                free.append(cluster)
        if len(free) < count * 2:
            raise ValueError("not enough free clusters for fragmentation")
        chosen = free[::2][:count]
        if len(chosen) != count or any(a + 1 == b for a, b in zip(chosen, chosen[1:])):
            raise ValueError("could not make a fragmented chain")
        with self.disk.open("r+b") as stream:
            for index, cluster in enumerate(chosen):
                chunk = data[index * self.spc * 512:(index + 1) * self.spc * 512]
                for sector in range(self.spc):
                    stream.seek(self.cluster_sector(cluster, sector))
                    part = chunk[sector * 512:(sector + 1) * 512]
                    stream.write(part.ljust(512, b"\0"))
                self.set(cluster, chosen[index + 1] if index + 1 < count else 0x0fffffff)
            cluster_sector, cluster_index, entry_offset, _ = found
            stream.seek(self.cluster_sector(cluster_sector, cluster_index) + entry_offset + 20)
            stream.write(struct.pack("<H", chosen[0] >> 16))
            stream.seek(self.cluster_sector(cluster_sector, cluster_index) + entry_offset + 26)
            stream.write(struct.pack("<H", chosen[0] & 0xffff))
        (directory / f"fragment-{name.decode()}").write_bytes(data)


def prepare(base, kernel, directory, scenario):
    disk = directory / f"{scenario}.img"
    shutil.copyfile(base, disk)
    cluster_sizes = {"cluster1": 1, "cluster8": 8, "clustered": 8, "cluster64": 64,
                     "fragmented": 1, "damaged-chain": 1}
    if scenario in cluster_sizes:
        run(["mkfs.fat", "--offset=2048", "-F", "32", "-s", str(cluster_sizes[scenario]),
             str(disk)])
        install_inputs(disk, disk_inputs(ROOT))
    _install_stage1(disk, directory)
    sets = DiskSets(disk)
    defines = ["-DTEST_A20_OFF", f"-DTEST_A20_WAY={A20_WAYS[scenario]}"] if scenario in A20_WAYS else []
    _install_stage2(directory, sets, defines=defines)
    if scenario == "missing":
        remove_kernel_folders(disk)
        legacy = directory / "legacy.bin"
        legacy.write_bytes(kernel.read_bytes().ljust(512 * 1024, b"\0"))
        with disk.open("r+b") as output:
            output.seek(512)
            output.write(legacy.read_bytes())
        return disk
    if scenario == "large":
        large = directory / "large.bin"
        large.write_bytes(kernel.read_bytes().ljust(33 * 1024 * 1024 + 512, b"\0"))
        sets.write("current", large, "large")
        return disk
    sets.write("fallback", kernel, "fallback")
    sets.write("current", kernel, "current")
    if scenario == "update-install":
        return disk
    if scenario.startswith("update-"):
        candidate = bytearray(kernel.read_bytes())
        if scenario == "update-crash":
            elf = ROOT / "kernel/x64/target/x86_64-unknown-none/release/mantos64"
            symbols = subprocess.check_output(["nm", "-n", str(elf)], text=True)
            address = next(int(line.split()[0], 16) for line in symbols.splitlines()
                           if line.split()[-1] == "irq0_handler")
            offset = address - 0x100000
            candidate[offset:offset + 2] = b"\x0f\x0b"
        elif scenario == "update-hang":
            candidate[:2] = b"\xeb\xfe"
        candidate_path = directory / f"{scenario}-kernel.bin"
        candidate_path.write_bytes(candidate)
        sets.stage_next(candidate_path, scenario)
        if scenario == "update-no-current":
            # The update was tried and failed, and the current kernel is damaged as well.
            state = sets.read_state()
            sets.write_state(dict(state, trial=3, sequence=state["sequence"] + 1))
            damaged = directory / "no-current"
            damaged.write_bytes(bytes(1000))
            sets.copy_in(damaged, "/MantOS/kernel/current/kernel.sys")
        if scenario == "update-damaged":
            state = sets.read_state()
            folder = ("current", "fallback", "next", "a", "b", "c", "d")[state["candidate"]]
            with tempfile.TemporaryDirectory(dir=directory) as temporary:
                changed = Path(temporary) / "kernel.sys"
                sets.copy_out(f"/MantOS/kernel/{folder}/kernel.sys", changed)
                data = bytearray(changed.read_bytes())
                data[len(data) // 2] ^= 1
                changed.write_bytes(data)
                sets.copy_in(changed, f"/MantOS/kernel/{folder}/kernel.sys")
        return disk
    if scenario == "damaged":
        with tempfile.TemporaryDirectory(dir=directory) as temporary:
            changed = Path(temporary) / "kernel.sys"
            sets.copy_out("/MantOS/kernel/current/kernel.sys", changed)
            data = bytearray(changed.read_bytes())
            data[len(data) // 2] ^= 1
            changed.write_bytes(data)
            sets.copy_in(changed, "/MantOS/kernel/current/kernel.sys")
    if scenario in ("fragmented", "damaged-chain"):
        fat = FatImage(disk)
        for index in range(40):
            source = directory / f"root{index}"
            source.write_bytes(bytes([index]))
            mcopy(disk, source, f"::/root{index}")
        fat = FatImage(disk)
        for name in (b"BOOT2   SYS", b"KERNEL  SYS"):
            found = fat.root_entry(name)
            if found is None:
                raise ValueError(f"missing {name!r}")
            source = directory / "stage2.bin" if name.startswith(b"BOOT2") else ROOT / "kernel.sys"
            data = source.read_bytes()
            fat.fragment(name, data, directory)
        if scenario == "damaged-chain":
            found = fat.root_entry(b"BOOT2   SYS")
            fat.set(found[3], found[3])
    return disk


def vga_text(output):
    values = []
    for line in re.findall(rb"(?m)^[0-9a-fA-F]{16}:[^\n]*", output):
        values.extend(re.findall(rb"0x([0-9a-fA-F]{4})", line))
    text = bytes(int(value, 16) & 0xff for value in values)
    return text.rstrip(b" \0")


def type_command(process, text):
    keys = {".": "dot", "-": "slash", "_": "shift-slash", "/": "shift-7", " ": "spc", "\n": "ret"}
    for character in text:
        key = keys.get(character, character)
        if character.isupper():
            key = "shift-" + character.lower()
        if character in "yz":
            key = "z" if character == "y" else "y"
        elif character in "YZ":
            key = "shift-" + ("z" if character == "Y" else "y")
        process.stdin.write(f"sendkey {key} 50\n".encode("ascii"))
        process.stdin.flush()
        time.sleep(0.08)


def wait_for_serial(serial, process, predicate, description, timeout, copy_timing=None):
    deadline = time.monotonic() + timeout
    while time.monotonic() < deadline:
        if serial.exists():
            data = serial.read_bytes()
            if copy_timing is not None:
                if b"boot: copying BIOS disk to RAM" in data:
                    copy_timing.setdefault("start", time.monotonic())
                if b"boot: BIOS disk copied to RAM" in data:
                    copy_timing.setdefault("end", time.monotonic())
            if predicate(data):
                return data
        if process.poll() is not None:
            raise RuntimeError(f"QEMU exited before {description}")
        time.sleep(0.1)
    raise TimeoutError(f"timeout waiting for {description}")


def shell_command(process, serial, text, timeout):
    start = serial.stat().st_size if serial.exists() else 0
    type_command(process, text + "\n")
    data = wait_for_serial(
        serial, process, lambda value: value[start:].count(b"msh> ") >= 1,
        f"the prompt after {text}", timeout)
    output = data[start:]
    if b"could not" in output.lower() or b"Usage:" in output or b"not found" in output:
        raise RuntimeError(f"shell command failed: {text}: {output!r}")
    return output


def boot(disk, directory, scenario, timeout, artifact_dir=None, machine="pc",
         disk_mode="ide", memory="128M", recovery=False):
    serial = directory / f"{scenario}-{machine}-{disk_mode}.serial"
    process = None
    failed = True
    try:
        drive = (f"file={disk},format=raw,if=ide" if disk_mode == "ide" else
                 f"if=none,id=bootdisk,file={disk},format=raw")
        memory = "47M" if scenario == "reserved-stack" else memory
        command = ["qemu-system-x86_64", "-machine", f"{machine},accel=tcg",
                   "-m", memory, "-display", "none", "-monitor", "stdio",
                   "-no-shutdown", "-boot", "order=c,menu=off", "-net", "none",
                   "-serial", f"file:{serial}"]
        if disk_mode == "ide":
            command += ["-drive", drive]
        elif disk_mode == "sata":
            command += ["-drive", drive, "-device", "ich9-ahci,id=ahci",
                        "-device", "ide-hd,drive=bootdisk,bus=ahci.0"]
        else:
            command += ["-drive", drive, "-usb", "-device", "usb-storage,drive=bootdisk"]
        process = subprocess.Popen(command, cwd=ROOT, stdin=subprocess.PIPE,
                                   stdout=subprocess.PIPE)
        if scenario == "update-hang" and not recovery:
            data = wait_for_serial(
                serial, process, lambda value: b"boot: next update-hang" in value,
                "the hanging update start", timeout)
            print(f"PASS {scenario}: hanging candidate required a reset")
            failed = False
            return data
        if scenario == "damaged-chain":
            time.sleep(2)
            process.stdin.write(b"xp /80hx 0xb8000\n")
            process.stdin.flush()
            time.sleep(0.5)
            output = b""
            while select.select([process.stdout], [], [], 0)[0]:
                output += os.read(process.stdout.fileno(), 65536)
            message = vga_text(output)
            if b"stage 1 FAT32 error" in message:
                print(f"PASS damaged-chain: {message.decode('ascii', 'replace')}")
                failed = False
                return message
            raise TimeoutError(f"damaged-chain: missing VGA error: {message!r}; {output!r}")
        expected = {
            "current": b"boot: kernel set=current",
            "damaged": b"boot: kernel set=fallback",
            "missing": b"boot: kernel set=legacy",
            "reserved-stack": b"boot: no valid kernel; startup stopped",
            "large": b"boot: kernel set=current",
            "cluster1": b"boot: kernel set=current",
            "cluster8": b"boot: kernel set=current",
            "clustered": b"boot: kernel set=current",
            "cluster64": b"boot: kernel set=current",
            "fragmented": b"boot: kernel set=current",
            "update-install": b"boot: kernel set=current",
            "update-good": b"boot: kernel set=slot",
            "update-crash": b"boot: kernel set=current",
            "update-hang": b"boot: kernel set=slot",
            "update-damaged": b"boot: kernel set=current",
            "update-no-current": b"boot: kernel set=fallback",
            **{name: b"boot: kernel set=current" for name in A20_WAYS},
        }.get(scenario)
        if recovery:
            expected = b"boot: memory checkpoint"
        no_kernel = ((scenario == "missing" and (disk_mode != "ide" or machine == "q35")) or
                     scenario == "reserved-stack")
        if no_kernel:
            expected = b"boot: no valid kernel; startup stopped"
        copy_timing = {}
        data = wait_for_serial(
            serial, process,
            lambda value: expected in value and (
                no_kernel or (b"boot: memory checkpoint" in value and b"K> " in value)),
            f"the {scenario} boot", timeout, copy_timing)
        if "start" in copy_timing and "end" in copy_timing:
            print(f"BIOS RAM copy time: {copy_timing['end'] - copy_timing['start']:.3f} s")
        if no_kernel:
            print(f"PASS {scenario}: {data.decode('utf-8', 'replace')}")
            failed = False
            return data
        if scenario == "update-good" and not recovery:
            data = wait_for_serial(
                serial, process, lambda value: b"boot: update confirmed" in value,
                "the update confirmation", timeout)
        if scenario == "update-damaged" and not recovery:
            data = wait_for_serial(
                serial, process, lambda value: b"boot: previous kernel confirmed" in value,
                "the rollback confirmation", timeout)
        if recovery and scenario == "update-hang":
            data = wait_for_serial(
                serial, process, lambda value: b"boot: previous kernel confirmed" in value,
                "the persisted rollback confirmation", timeout)
        if scenario.startswith("update-") and scenario != "update-install" and not recovery:
            print(f"PASS {scenario}: candidate outcome and following boot")
            failed = False
            return data
        if recovery:
            print(f"PASS {scenario}: recovered boot reached K>")
            failed = False
            return data
        type_command(process, "msh\n")
        wait_for_serial(serial, process, lambda value: b"msh> " in value,
                        "the msh prompt", timeout)
        time.sleep(1)
        if scenario == "update-install":
            invalid = shell_command(
                process, serial, "kernel install /MantOS/conf/startup.yml", timeout)
            if b"installation failed" not in invalid:
                raise RuntimeError(f"invalid kernel was accepted: {invalid!r}")
            output = shell_command(
                process, serial, "kernel install /MantOS/kernel/current/kernel.sys", timeout)
            if b"staged" not in output:
                raise RuntimeError(f"kernel install did not stage: {output!r}")
            status = shell_command(process, serial, "kernel status", timeout)
            if b"active:" not in status or b"candidate:" not in status:
                raise RuntimeError(f"kernel status missing roles: {status!r}")
            print("PASS update-install: msh install and status")
            failed = False
            return output
        source = ("/MantOS/conf/startup.yml" if scenario == "missing" else
                  "/MantOS/kernel/current/set.yml")
        shell_command(process, serial, f"cat {source}", timeout)
        shell_command(process, serial, f"cp {source} /boottest", timeout)
        readback = shell_command(process, serial, "cat /boottest", timeout)
        if scenario == "missing":
            valid_readback = bool(readback.strip())
        else:
            valid_readback = b"version:" in readback and b"kernel: kernel.sys" in readback
        if not valid_readback:
            raise RuntimeError(f"{scenario}: file readback failed: {readback!r}")
        if disk_mode != "ide":
            # More than fits into gaps, so the RAM disk needs room of its own.
            shell_command(process, serial, "cp /KERNEL.SYS /copy1", timeout)
            shell_command(process, serial, "cp /copy1 /copy2", timeout)
        print(f"PASS {scenario}: {data.decode('utf-8', 'replace')}")
        failed = False
        return data
    finally:
        if failed and artifact_dir is not None and process is not None:
            artifact_dir.mkdir(parents=True, exist_ok=True)
            try:
                process.stdin.write(f"screendump {artifact_dir / (scenario + '.ppm')}\n".encode())
                process.stdin.flush()
                time.sleep(1)
                if serial.exists():
                    shutil.copy(serial, artifact_dir / (scenario + ".serial"))
            except (OSError, ValueError):
                pass
        if process is not None and process.poll() is None:
            process.terminate()
            process.wait(timeout=5)


def check_keyboard_warning(disk, directory, timeout):
    disk = shutil.copyfile(disk, directory / "keyboard.img")
    settings = directory / "usb.yml"
    settings.write_text("driver: on\n", encoding="ascii")
    sets = DiskSets(disk)
    sets.mkdir("/MantOS/conf")
    sets.copy_in(settings, "/MantOS/conf/usb.yml")
    warning = b"WARNING: No keyboard detected."
    cases = (
        ("ps2", "pc", [], False),
        ("none", "pc,i8042=off", [], True),
        ("usb", "pc,i8042=off", ["-device", "qemu-xhci,id=xhci",
                                 "-device", "usb-kbd,bus=xhci.0"], False),
    )
    for name, machine, devices, expected in cases:
        serial = directory / f"keyboard-{name}.serial"
        command = ["qemu-system-x86_64", "-machine", f"{machine},accel=tcg",
                   "-m", "128M", "-display", "none", "-monitor", "none", "-net", "none",
                   "-serial", f"file:{serial}", "-drive", f"file={disk},format=raw,if=ide",
                   "-snapshot", *devices]
        with subprocess.Popen(command, cwd=ROOT) as process:
            try:
                data = wait_for_serial(serial, process, lambda value: b"K> " in value,
                                       f"the first prompt with keyboard={name}", timeout)
                before_prompt = data.partition(b"K> ")[0]
                if before_prompt.count(warning) != int(expected):
                    raise RuntimeError(f"unexpected keyboard warning with keyboard={name}: {data!r}")
                print(f"PASS keyboard={name}: first prompt warning {'shown' if expected else 'absent'}")
            finally:
                process.terminate()
                process.wait(timeout=5)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--disk", type=Path, required=True)
    parser.add_argument("--kernel", type=Path, required=True)
    parser.add_argument("--scenario", choices=("current", "damaged", "missing", "reserved-stack", "large",
                        "cluster1", "cluster8", "clustered", "cluster64", "fragmented", "damaged-chain",
                        "update-good", "update-crash", "update-hang", "update-damaged", "update-no-current", "update-install",
                        *A20_WAYS),
                        action="append")
    parser.add_argument("--machine", choices=("pc", "q35"), default="pc")
    parser.add_argument("--disk-mode", choices=("ide", "sata", "usb"), default="ide")
    parser.add_argument("--memory", choices=("47M", "64M", "128M", "3G"), default="128M")
    parser.add_argument("--timeout", type=float, default=120)
    parser.add_argument("--artifacts", type=Path)
    parser.add_argument("--keyboard-warning", action="store_true",
                        help="only check the first prompt with PS/2, USB and no keyboard")
    args = parser.parse_args()
    scenarios = args.scenario or ["current", "damaged", "reserved-stack", "missing", "large",
                                  "cluster1", "cluster8", "cluster64", "fragmented",
                                  "damaged-chain", "update-good", "update-crash", "update-hang",
                                  "update-damaged", "update-no-current", "update-install", *A20_WAYS]
    with tempfile.TemporaryDirectory(prefix="pc-boot-qemu-", dir=ROOT / "target") as temporary:
        directory = Path(temporary)
        if args.keyboard_warning:
            check_keyboard_warning(prepare(args.disk, args.kernel, directory, "current"),
                                   directory, args.timeout)
            return 0
        for scenario in scenarios:
            disk = prepare(args.disk, args.kernel, directory, scenario)
            boot(disk, directory, scenario, args.timeout, args.artifacts,
                 args.machine, args.disk_mode, args.memory)
            if scenario.startswith("update-"):
                boot(disk, directory, scenario, args.timeout, args.artifacts,
                     args.machine, args.disk_mode, args.memory, recovery=True)
        if not args.scenario:
            disk = prepare(args.disk, args.kernel, directory, "current")
            check_keyboard_warning(disk, directory, args.timeout)
            for machine, disk_mode in (("q35", "sata"), ("pc", "usb"), ("q35", "usb")):
                boot(disk, directory, "current", args.timeout, args.artifacts,
                     machine, disk_mode, args.memory)
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
