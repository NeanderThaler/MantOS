#!/usr/bin/env python3
"""Run MantOS for the Pi on QEMU's BCM2835 (raspi1ap) and read its display.

The kernel keeps a copy of what it sent to the ST7789, and this check reads the
text in it with the same font. QEMU has no such display, so the connection itself
is checked by check_display.py and on the board. Passing is not hardware evidence.
"""

import argparse
from pathlib import Path
import re
import struct
import subprocess
import sys
import tempfile
import time
import zlib

from check_native_log import PASSED, RETURN, ROOT, Machine, device_tree
from check_probe import read_symbols
from check_selftest import patched

SIZE = 240
FONT = (ROOT / "kernel/shared/assets/spleen-8x16.dat").read_bytes()
SCREEN_STAGE, STATUS_STAGE = 2, 3
ROWS = {"title": 3, "cpu": 27, "memory": 45, "header": 94}
LIST_Y = 111


def build():
    output = subprocess.run([sys.executable, ROOT / "kernel/arm/rust/build.py", "--system"],
                            check=True, stdout=subprocess.PIPE, text=True).stdout
    print(output.splitlines()[-1])
    return Path(re.search(r"^Trial image: (.*?) \(", output, re.M)[1])


def read_line(pixels, y):
    """The text of one line. Each character has one color on a plain background."""
    text = ""
    for left in range(8, SIZE - 8, 8):
        cell = [pixels[(y + row) * SIZE + left:(y + row) * SIZE + left + 8] for row in range(16)]
        background = cell[0][0]
        rows = bytes(sum(0x80 >> x for x in range(8) if row[x] != background) for row in cell)
        index = next((at for at in range(0, 95 * 16, 16) if FONT[at:at + 16] == rows), None)
        text += "?" if index is None else chr(0x20 + index // 16)
    return text


def read_picture(pixels):
    lines = {name: read_line(pixels, y) for name, y in ROWS.items()}
    programs = [read_line(pixels, y) for y in range(LIST_Y, SIZE - 15, 16)]
    return lines, [line for line in programs if line.strip()]


def save_png(path, pixels):
    rows = b""
    for y in range(SIZE):
        rows += b"\0"
        for value in pixels[y * SIZE:(y + 1) * SIZE]:
            red, green, blue = value >> 11, value >> 5 & 63, value & 31
            rows += bytes((red * 255 // 31, green * 255 // 63, blue * 255 // 31))

    def chunk(kind, data):
        return (struct.pack(">I", len(data)) + kind + data
                + struct.pack(">I", zlib.crc32(kind + data)))

    path.write_bytes(b"\x89PNG\r\n\x1a\n"
                     + chunk(b"IHDR", struct.pack(">2I5B", SIZE, SIZE, 8, 2, 0, 0, 0))
                     + chunk(b"IDAT", zlib.compress(rows)) + chunk(b"IEND", b""))


class System(Machine):
    def __init__(self, qemu, image, tree, directory):
        super().__init__(qemu, image, tree, None, directory, result="SYSTEM_RESULT")
        self.dump = directory / "screen.bin"

    def screen(self):
        """The display, or None while a picture is on its way to it."""
        self.call("stop")
        sending = self.word(self.symbol("SCREEN_SENDING"))
        self.call("pmemsave", val=self.symbol("SCREEN_SHOWN"), size=SIZE * SIZE * 2,
                  filename=str(self.dump))
        self.call("cont")
        return None if sending else struct.unpack(f"<{SIZE * SIZE}H", self.dump.read_bytes())


def seconds(clock):
    hours, minutes, rest = clock.split(":")
    return int(hours) * 3600 + int(minutes) * 60 + int(rest)


def check_status(qemu, image, tree, directory, pictures):
    """Watch the display until the time is over."""
    machine = System(qemu, image, tree, directory)
    seen, busiest, last, clock, complete = set(), 0, -1, None, 0
    try:
        deadline = time.monotonic() + 240
        while not (result := machine.word(machine.result)):
            assert time.monotonic() < deadline, f"stuck at {clock}"
            pixels = machine.screen()
            if pixels is None or not any(pixels):
                continue
            lines, programs = read_picture(pixels)
            assert lines["header"].split() == ["ID", "PROGRAM", "STATE", "CPU"], lines
            assert "?" not in lines["title"] + lines["cpu"][-4:] + "".join(programs), programs
            clock = lines["title"].split()[1]
            if seconds(clock) == last:
                continue
            last = seconds(clock)
            if pictures and last // 10 not in {int(path.stem) // 10 for path in pictures.iterdir()}:
                save_png(pictures / f"{last:03}.png", pixels)
            complete += 1
            for line in programs:
                number, name, state, share = line.split()
                seen.add((name, state))
                assert int(share.rstrip("%")) <= 100
            busiest = max(busiest, int(lines["cpu"].split()[-1].rstrip("%")))
        assert result == PASSED, f"stopped at {clock} with result {result:#x}"
    finally:
        machine.process.kill()
    assert last >= 298, f"the last picture is from {clock}"
    assert complete >= 100, f"only {complete} complete pictures"
    for name in ("status", "load", "worker", "parent", "hello"):
        assert name in {program for program, _ in seen}, f"{name} was never shown: {seen}"
    assert {("load", "running"), ("worker", "ended")} <= seen, seen
    assert busiest >= 95, f"two full loads showed only {busiest}%"


def check_failure(qemu, image, tree, directory, expected):
    machine = System(qemu, image, tree, directory)
    try:
        deadline = time.monotonic() + 60
        while not (result := machine.word(machine.result)):
            assert time.monotonic() < deadline, "the failure was not noticed"
            time.sleep(0.05)
    finally:
        machine.process.kill()
    assert result == expected, f"result {result:#x}, expected {expected}"


def main():
    parser = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    parser.add_argument("--qemu", default="qemu-system-arm")
    parser.add_argument("--dtb", type=Path, help="device tree captured from the board")
    parser.add_argument("--pictures", type=Path, help="save a picture every ten seconds here")
    args = parser.parse_args()
    if args.pictures:
        args.pictures.mkdir(parents=True, exist_ok=True)
        for old in args.pictures.glob("*.png"):
            old.unlink()
    tree = args.dtb.read_bytes() if args.dtb else device_tree()
    image = build()
    symbols = read_symbols(image.with_suffix(".elf"))
    present, spi = symbols["screen_present"], symbols["screen_initialize"]
    fail = struct.pack("<2I", 0xE3A00000, 0xE12FFF1E)  # return 0
    error = struct.pack("<2I", 0xE3A00001, 0xE12FFF1E)  # return 1
    cases = {
        "status shows programs until the time is over":
            lambda path: check_status(args.qemu, image, tree, path, args.pictures),
        "a display that fails to start is reported":
            lambda path: check_failure(args.qemu, patched(image, path, spi, error), tree, path,
                                       SCREEN_STAGE),
        "a display that stops working ends the run":
            lambda path: check_failure(args.qemu, patched(image, path, present, fail), tree, path,
                                       STATUS_STAGE),
    }
    failures = 0
    for name, check in cases.items():
        with tempfile.TemporaryDirectory(prefix="mantos-system-") as directory:
            try:
                check(Path(directory))
                print(f"ok    {name}")
            except Exception as exc:
                failures += 1
                print(f"FAIL  {name}: {type(exc).__name__}: {exc}")
    print(f"{len(cases) - failures}/{len(cases)} emulated scenarios passed; not hardware evidence")
    return bool(failures)


if __name__ == "__main__":
    raise SystemExit(main())
