#!/usr/bin/env python3
"""Run the real native SD log images on QEMU's BCM2835 (raspi1ap) with a full-size card.

Every scenario compares the whole card before and after, so a write to any
unexpected sector fails. QEMU does not model card busy time, torn writes, pin
electrical behaviour or the watchdog delay: it resets as soon as the watchdog is
armed. A stub therefore enters each image just after that code, and the function
that refreshes the watchdog is replaced, except in the check of the refresh itself.
Passing is not hardware evidence.

Set MANTOS_WATCHDOG_TRACE=1 for bounded timer/last-feed samples on stderr.
"""

import argparse
from concurrent.futures import ThreadPoolExecutor
import json
import os
from pathlib import Path
import re
import shutil
import struct
import subprocess
import sys
import tempfile
import time

ROOT = Path(__file__).resolve().parents[3]
sys.path.insert(0, str(ROOT / "tools/misc"))
import mlgr_decode as mlgr
import mlgr_log_prepare as prepare
import mlgr_slot_decode as slots

SECTOR = 512
CARD_BYTES = 8 << 30
P3_START, P3_SECTORS = 13254656, 2097152  # as on the real card
FIRST_CLUSTER = 100
MARKER, RUN = 0x4D4B5231, 0x52554E31
PASSED = 0x600D0000
BOARD, CARD, LOG, WRONG_MARKER = 1, 3, 4, 5
STUB, DTB = 0x1BE00000, 0x1BF00000  # above the kernel, whose image may pass 1 MiB
ARMING_END = struct.pack("<2I", 0xE584301C, 0xEE070F9A)  # str r3, [r4, #PM_RSTC]; drain
GPIO, ACT, EXTERNAL_LED = 0x20200000, 1 << 15, 1 << 13
TIMER = 0x20003004
PM_RSTC, PM_WDOG, WATCHDOG_SECONDS = 0x2010001C, 0x20100024, 12
RETURN = struct.pack("<I", 0xE12FFF1E)  # bx lr


class WatchdogTrace:
    """Bounded samples for the entry-relative storage watchdog clock."""

    MAX_PRINTED = 20

    def __init__(self, stream=None):
        self.stream = sys.stderr if stream is None else stream
        self.previous_timer = None
        self.previous_feed = None
        self.unwrapped_timer = 0
        self.unwrapped_at_feed = 0
        self.last_sample = None
        self.count = 0
        self.printed = 0
        self.closed = False

    def observe(self, timer, fed, mono):
        self.count += 1
        if self.previous_timer is None:
            self.unwrapped_timer = timer
            self.unwrapped_at_feed = timer
            delta, changed, event = 0, False, "start"
        else:
            delta = (timer - self.previous_timer) & 0xFFFFFFFF
            self.unwrapped_timer += delta
            changed = fed != self.previous_feed
            if changed:
                self.unwrapped_at_feed = self.unwrapped_timer
                event = "feed"
            elif delta == 0:
                event = "unchanged"
            else:
                event = "sample"
        sample = {
            "mono": mono,
            "timer": timer,
            "fed": fed,
            "timer_delta": delta,
            "feed_changed": changed,
            "since_feed": self.unwrapped_timer - self.unwrapped_at_feed,
            "timer_unwrapped": self.unwrapped_timer,
            "event": event,
        }
        self.previous_timer, self.previous_feed = timer, fed
        self.last_sample = sample
        if self.printed < self.MAX_PRINTED and (
                self.count == 1 or changed or self.count % 10 == 0):
            self._print(sample)
            self.printed += 1
        return sample

    def _print(self, sample):
        print(json.dumps(sample, sort_keys=True), file=self.stream, flush=True)

    def close(self):
        if self.last_sample is not None and not self.closed:
            self._print(dict(self.last_sample, final=True))
            self.closed = True


def device_tree():
    """The firmware nodes the images validate; use --dtb for a real one."""
    nodes, strings = bytearray(), bytearray()

    def words(*values):
        return struct.pack(f">{len(values)}I", *values)

    def pad(data):
        return data + bytes(-len(data) % 4)

    def begin(name):
        nodes.extend(words(1) + pad(name + b"\0"))

    def prop(name, value):
        nodes.extend(words(3, len(value), len(strings)) + pad(value))
        strings.extend(name + b"\0")

    begin(b"")
    prop(b"compatible", b"raspberrypi,model-b-plus\0brcm,bcm2835\0")
    prop(b"#address-cells", words(1))
    prop(b"#size-cells", words(1))
    begin(b"soc")
    prop(b"#address-cells", words(1))
    prop(b"#size-cells", words(1))
    prop(b"ranges", words(0x7E000000, 0x20000000, 0x2000000))
    prop(b"dma-ranges", words(0x80000000, 0, 0x20000000))
    begin(b"mmc@7e202000")
    prop(b"compatible", b"brcm,bcm2835-sdhost\0")
    prop(b"reg", words(0x7E202000, 0x100))
    prop(b"interrupts", words(2, 24))
    prop(b"clocks", words(8, 20))
    prop(b"status", b"okay\0")
    prop(b"pinctrl-names", b"default\0")
    prop(b"pinctrl-0", words(10))
    nodes.extend(words(2, 2))
    begin(b"memory@0")
    prop(b"reg", words(0, 0x1C000000))
    nodes.extend(words(2, 2, 9))
    start = 40 + 16
    end = start + len(nodes)
    header = words(0xD00DFEED, end + len(strings), start, end, 40, 17, 16, 0,
                   len(strings), len(nodes))
    return header + bytes(16) + nodes + strings


def contents(path):
    """Every nonzero sector, read from the allocated parts of a sparse file."""
    found, end = {}, path.stat().st_size
    with path.open("rb") as stream:
        position = 0
        while position < end:
            try:
                position = os.lseek(stream.fileno(), position, os.SEEK_DATA)
            except OSError:
                break
            hole = os.lseek(stream.fileno(), position, os.SEEK_HOLE)
            stream.seek(position)
            for offset in range(position, hole, SECTOR):
                sector = stream.read(SECTOR)
                if any(sector):
                    found[offset // SECTOR] = sector
            position = hole
    return found


def put(path, sectors):
    with path.open("r+b") as stream:
        for lba, sector in sectors.items():
            stream.seek(lba * SECTOR)
            stream.write(sector)


def build_card(directory, mbr_file=None, p3_file=None):
    """An MBR card whose p3 was formatted by mkfs.vfat and holds the log.

    Copies of the real card's MBR and the used start of its p3 replace those
    parts, so the check runs on the exact layout of a prepared card.
    """
    volume, card = directory / "p3.img", directory / "card.img"
    with volume.open("wb") as stream:
        stream.truncate(P3_SECTORS * SECTOR)
    subprocess.run(["mkfs.vfat", "-F32", "-n", "MANTOS", volume], check=True,
                   stdout=subprocess.DEVNULL)
    with volume.open("r+b") as stream:
        boot = stream.read(SECTOR)
        per_cluster, reserved, fats = struct.unpack_from("<BHB", boot, 13)
        fat_sectors = struct.unpack_from("<I", boot, 36)[0]
        data = reserved + fats * fat_sectors
        log = prepare.log_bytes(MARKER)
        count = -(-len(log) // (per_cluster * SECTOR))
        chain = [FIRST_CLUSTER + n for n in range(1, count)] + [0x0FFFFFFF]
        for fat in range(fats):
            stream.seek((reserved + fat * fat_sectors) * SECTOR + FIRST_CLUSTER * 4)
            stream.write(struct.pack(f"<{count}I", *chain))
        stream.seek(SECTOR + 488)
        free = struct.unpack("<I", stream.read(4))[0]
        stream.seek(SECTOR + 488)
        stream.write(struct.pack("<I", free - count))
        entry = bytearray(b"MANTOS  LOG\x20".ljust(32, b"\0"))
        struct.pack_into("<HI", entry, 26, FIRST_CLUSTER, len(log))
        stream.seek(data * SECTOR + 32)  # after the volume label
        stream.write(entry)
        stream.seek((data + (FIRST_CLUSTER - 2) * per_cluster) * SECTOR)
        stream.write(log)
    if p3_file:
        volume.unlink()
        shutil.copy(p3_file, volume)
    with card.open("wb") as stream:
        stream.truncate(CARD_BYTES)
    mbr = bytearray(SECTOR)
    for index, (kind, start, size) in enumerate((
            (0x0C, 16384, 1048576), (0x83, 1064960, 12189696), (0x83, P3_START, P3_SECTORS))):
        struct.pack_into("<B3xII", mbr, 446 + 16 * index + 4, kind, start, size)
    mbr[510:] = b"\x55\xaa"
    if mbr_file:
        mbr[:] = mbr_file.read_bytes()
    # Marks the edges of the Linux partitions.
    guard = b"LINUX DATA".ljust(SECTOR, b"\xa5")
    put(card, {0: bytes(mbr), 16384: guard, 1064960: guard, P3_START - 1: guard})
    put(card, {P3_START + lba: sector for lba, sector in contents(volume).items()})
    volume.unlink()
    return card


def build_images(location, run_id):
    images = []
    for mode in ([], ["--write"]):
        output = subprocess.run(
            [sys.executable, ROOT / "tools/build/arm_build.py", "--native-log", *mode,
             "--run-id", str(run_id), "--log-lba", str(location["first_lba"]),
             "--log-slots", str(location["slots"]),
             "--marker-run-id", str(location["marker_run_id"])],
            check=True, stdout=subprocess.PIPE, text=True).stdout
        print(output.splitlines()[-1])
        images.append(Path(re.search(r"^Trial image: (.*?) \(", output, re.M)[1]))
    return images


class Machine:
    """One QEMU run, controlled over QMP."""

    def __init__(self, qemu, image, tree, card, directory, feed=False,
                 result="NATIVE_LOG_RESULT", serial="null", extra=(), icount="shift=8,sleep=off"):
        raw = image.read_bytes()
        symbols = subprocess.check_output(
            ["readelf", "-sW", image.with_suffix(".elf")], text=True)

        def symbol(name):
            return int(re.search(rf"^\s*\d+: (\w+) .* {name}$", symbols, re.M)[1], 16)

        self.result = symbol(result)
        self.symbol = symbol
        self.last_feed = symbol("NATIVE_LOG_LAST_FEED")
        if not feed:
            at = symbol("native_log_feed_watchdog") - 0x8000
            patched = directory / "image.bin"
            patched.write_bytes(raw[:at] + RETURN + raw[at + 4:])
            image = patched
        assert raw.count(ARMING_END) == 1, "watchdog arming sequence not found"
        entry = 0x8000 + raw.index(ARMING_END) + len(ARMING_END)
        stub, dtb = directory / "stub.bin", directory / "tree.dtb"
        stub.write_bytes(struct.pack("<4I", 0xE59F2000, 0xE59FF000, DTB, entry))
        dtb.write_bytes(tree)
        self.trace = directory / "trace.log"
        command = [qemu, "-M", "raspi1ap", "-display", "none", "-serial", serial,
                   "-monitor", "none", "-qmp", "stdio",
                   # Keep registers readable after a reset request, and run the
                   # virtual clock faster than real time.
                   "-action", "reboot=shutdown,shutdown=pause",
                   "-d", "guest_errors", "-trace", "sdcard_*command", "-D", self.trace,
                   "-device", f"loader,file={stub},addr={STUB},force-raw=on",
                   "-device", f"loader,file={image},addr=0x8000,force-raw=on",
                   "-device", f"loader,file={dtb},addr={DTB},force-raw=on",
                   "-device", f"loader,addr={STUB},cpu-num=0", *extra]
        if icount is not None:
            command += ["-icount", icount]
        if card:
            command += ["-drive", f"if=sd,format=raw,file={card}"]
        self.process = subprocess.Popen(command, stdin=subprocess.PIPE, stdout=subprocess.PIPE,
                                        text=True)
        self.process.stdout.readline()
        self.call("qmp_capabilities")

    def call(self, command, **arguments):
        print(json.dumps({"execute": command, "arguments": arguments}),
              file=self.process.stdin, flush=True)
        for line in self.process.stdout:
            reply = json.loads(line)
            if "return" in reply:
                return reply["return"]
            assert "error" not in reply, reply
        raise AssertionError("QEMU exited")

    def word(self, address):
        reply = self.call("human-monitor-command", **{"command-line": f"xp /1xw {address:#x}"})
        return int(reply.split(":")[1], 16)

    def finish(self, timeout=20):
        """Wait for the result, then sample the LED and stop."""
        trace = WatchdogTrace() if os.environ.get("MANTOS_WATCHDOG_TRACE") == "1" else None
        try:
            deadline = time.monotonic() + timeout
            while not (result := self.word(self.result)):
                assert time.monotonic() < deadline, "no result: the image is stuck"
                time.sleep(0.05)
            light = set()
            for _ in range(60):
                self.call("stop")
                light.add((bool(self.word(GPIO + 0x34) & EXTERNAL_LED),
                           bool(self.word(GPIO + 0x38) & ACT)))
                self.call("cont")
                time.sleep(0.02)
            assert self.word(GPIO + 0x10) >> 21 & 7 == 1, "ACT LED is not an output"
            assert self.word(GPIO + 0x04) >> 9 & 7 == 1, "GPIO13 is not an output"
            # The refreshes must stop so that the reset arrives at the coded time.
            # Only the clock of the machine counts; on a busy PC it runs slowly.
            while True:
                now = self.word(TIMER)
                fed = self.word(self.last_feed)
                if trace:
                    trace.observe(now, fed, time.monotonic())
                if now - fed >= 3_000_000:
                    break
                assert time.monotonic() < deadline + 120, "the watchdog is refreshed forever"
                time.sleep(0.2)
            self.call("quit")
            self.process.wait(10)
        finally:
            self.process.kill()
            if trace:
                trace.close()
        log = self.trace.read_text()
        faults = [line for line in log.splitlines() if "Bad offset" in line
                  # QEMU has no read side for SDHCFG.
                  and line != "bcm2835_sdhost_read: Bad offset 38"]
        assert not faults, faults
        return result, light, fed / 1e6 + WATCHDOG_SECONDS, re.findall(r"CMD(\d+)", log)

    def refresh(self):
        """Return PM_WDOG and PM_RSTC as left by the first watchdog refresh."""
        try:
            for line in self.process.stdout:
                if json.loads(line).get("event") == "STOP":
                    break
            assert self.word(self.result) == PASSED
            return self.word(PM_WDOG), self.word(PM_RSTC)
        finally:
            self.process.kill()


def scenario(name, image, card, expected, *, writes=False, damage=None, tree=None, boots=1):
    return dict(name=name, image=image, card=card, expected=expected, writes=writes,
                damage=damage or {}, tree=tree, boots=boots)


def run(qemu, case, tree, base, first_lba, run_id):
    with tempfile.TemporaryDirectory(dir=base.parent) as name:
        directory = Path(name)
        card = None
        if case["card"]:
            card = directory / "card.img"
            with card.open("wb") as stream:
                stream.truncate(CARD_BYTES)
            put(card, contents(base))
            put(card, case["damage"])
        for boot in range(case["boots"]):
            before = contents(card) if card else {}
            result, light, reset_at, commands = Machine(
                qemu, case["image"], case["tree"] or tree, card, directory).finish()
            after = contents(card) if card else {}
            changed = {lba for lba in before.keys() | after.keys()
                       if before.get(lba) != after.get(lba)}
            assert result == case["expected"], f"result {result:#x}, expected {case['expected']:#x}"
            passed = result == PASSED
            # A sample can fall between the writes to the two LEDs.
            assert light == {(True, True)} if passed else light >= {(True, True), (False, False)}, light
            target = 60 if passed else 60 + 30 * result
            assert target - 1.5 <= reset_at <= target, f"resets after {reset_at:.1f} s, not {target}"
            if not case["writes"]:
                assert not changed and "24" not in commands, f"wrote to {changed}"
                continue
            used = [lba for lba in range(first_lba, first_lba + prepare.MAX_SLOTS) if lba in before]
            target = used[-1] + 1
            assert changed == {target}, f"changed {sorted(changed)}, expected {target}"
            record = slots.decode_slot(after[target]).record
            assert record and record.run_id == run_id and record.payload == "native-log append"
            written = commands.index("24")
            assert commands.count("24") == 1 and commands[written + 1:] == ["13", "17"], commands
        if case["writes"]:
            volume = directory / "p3.img"
            with volume.open("wb") as stream:
                stream.truncate(P3_SECTORS * SECTOR)
            put(volume, {lba - P3_START: s for lba, s in contents(card).items() if lba >= P3_START})
            report = subprocess.run(["fsck.vfat", "-n", volume], stdout=subprocess.PIPE, text=True)
            # A volume Linux did not unmount cleanly only has its dirty bit set.
            assert report.returncode == 0 or "Dirty bit is set" in report.stdout, report.stdout
    return case["name"]


def check_refresh(qemu, image, tree, base):
    with tempfile.TemporaryDirectory(dir=base.parent) as name:
        countdown, control = Machine(qemu, image, tree, base, Path(name), feed=True).refresh()
    # QEMU ignores writes without the password. 0x20 in this field is a full reset.
    assert countdown == WATCHDOG_SECONDS << 16 and control & 0x30 == 0x20, (countdown, control)


def main():
    parser = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    parser.add_argument("--qemu", default="qemu-system-arm")
    parser.add_argument("--dtb", type=Path, help="device tree captured from the board")
    parser.add_argument("--run-id", type=int, default=RUN, help="run ID built into the images")
    parser.add_argument("--mbr", type=Path, help="copy of the real card's first sector")
    parser.add_argument("--p3", type=Path, help="copy of the used start of the real p3")
    args = parser.parse_args()
    os.environ["PATH"] += ":/usr/sbin:/sbin"
    for tool in (args.qemu, "mkfs.vfat", "fsck.vfat", "readelf"):
        if not shutil.which(tool):
            sys.exit(f"Missing prerequisite: {tool}")
    tree = args.dtb.read_bytes() if args.dtb else device_tree()
    with tempfile.TemporaryDirectory(prefix="mantos-native-log-") as name:
        base = build_card(Path(name), args.mbr, args.p3)
        with base.open("rb") as stream:
            location = prepare.locate(stream)
            first = location["first_lba"]
            stream.seek(P3_START * SECTOR)
            boot = stream.read(SECTOR)
            per_cluster, reserved, fats = struct.unpack_from("<BHB", boot, 13)
            fat = P3_START + reserved
            data = fat + fats * struct.unpack_from("<I", boot, 36)[0]
            cluster = (first - data) // per_cluster + 2
            stream.seek((fat + cluster // 128) * SECTOR)
            table = bytearray(stream.read(SECTOR))
        print(f"log: {json.dumps(location)}")
        probe, write = build_images(location, args.run_id)

        def slot(run_id, payload):
            return mlgr.encode_record(run_id, 0, 0, 0, 0, payload).ljust(SECTOR, b"\0")

        struct.pack_into("<I", table, cluster % 128 * 4, cluster + 2)
        fragmented = {fat + cluster // 128: bytes(table)}
        torn = slot(7, "interrupted")[:20].ljust(SECTOR, b"\0")
        full = {first + n: slot(7, "old") for n in range(1, location["slots"])}
        other = {first: slot(location["marker_run_id"] + 1, prepare.MARKER_PAYLOAD)}
        disabled = tree.replace(b"okay\0", b"fail\0")
        cases = [
            scenario("probe passes without writing", probe, True, PASSED),
            scenario("write appends one record per boot", write, True, PASSED, writes=True, boots=2),
            scenario("write keeps a torn slot and uses the next", write, True, PASSED,
                     writes=True, damage={first + 1: torn}),
            scenario("write fills the last slot", write, True, PASSED, writes=True,
                     damage={k: v for k, v in full.items() if k != first + location["slots"] - 1}),
            scenario("full log", write, True, LOG, damage=full),
            scenario("wrong marker", write, True, WRONG_MARKER, damage=other),
            scenario("erased marker", write, True, WRONG_MARKER, damage={first: bytes(SECTOR)}),
            scenario("fragmented log", write, True, LOG, damage=fragmented),
            scenario("missing partition table", write, True, LOG, damage={0: bytes(SECTOR)}),
            scenario("no card", write, False, CARD),
            scenario("SD host disabled in device tree", write, True, BOARD, tree=disabled),
        ]
        failures = 0
        with ThreadPoolExecutor(4) as pool:
            jobs = [(c["name"], pool.submit(run, args.qemu, c, tree, base, first, args.run_id))
                    for c in cases]
            jobs.append(("watchdog refresh", pool.submit(check_refresh, args.qemu, probe, tree, base)))
            for label, job in jobs:
                try:
                    job.result()
                    print(f"ok    {label}")
                except Exception as exc:
                    failures += 1
                    print(f"FAIL  {label}: {type(exc).__name__}: {exc}")
    print(f"{len(jobs) - failures}/{len(jobs)} emulated scenarios passed; not hardware evidence")
    return bool(failures)


if __name__ == "__main__":
    raise SystemExit(main())
