#!/usr/bin/env python3
"""Read the ST7789 panel's own memory on the Pi, over the display's pins only.

The panel keeps its pixels through a board reset, so Linux can check what a
native MantOS trial drew. Run as root.

  pi_panel.py fill SEED FILE         overwrite all pixels with random data, then dump
  pi_panel.py dump FILE [EXPECTED]   save 320 rows of 240 big-endian RGB565 pixels
  pi_panel.py show                   wake the display without writing any pixel
  pi_panel.py off                    put it back into reset

EXPECTED is a dump from check_display.py --memory; only visible pixels count.
"""

import mmap
import os
from pathlib import Path
import random
import struct
import sys
import time


CS, MISO, SDA, CLOCK, DC, RESET = 8, 9, 10, 11, 25, 27
IDLE = {CS: 1, MISO: 4, SDA: 4, CLOCK: 4, DC: 0, RESET: 0}
SHOWN = {**IDLE, DC: 1, RESET: 1}
SET, CLEAR, LEVEL = 0x1C // 4, 0x28 // 4, 0x34 // 4
ROWS, COLUMNS, VISIBLE_ROWS = 320, 240, 240


class Panel:
    def __init__(self):
        self.io = memoryview(mmap.mmap(os.open("/dev/gpiomem", os.O_RDWR | os.O_SYNC), 4096)).cast("I")
        modes = {pin: self.io[pin // 10] >> pin % 10 * 3 & 7 for pin in IDLE}
        if modes not in (IDLE, SHOWN):
            sys.exit(f"display pins are in use by something else: {modes}")
        for pin, high in ((CS, 1), (SDA, 0), (CLOCK, 0), (DC, 1), (RESET, 1)):
            self.put(pin, high)
            self.mode(pin, 1)
        time.sleep(0.15)
        if self.read(0x04, 1, 3) in (bytes(3), b"\xff" * 3):
            self.release(IDLE)
            sys.exit("the panel does not answer")

    def mode(self, pin, function):
        shift = pin % 10 * 3
        self.io[pin // 10] = self.io[pin // 10] & ~(7 << shift) | function << shift

    def put(self, pin, high):
        self.io[SET if high else CLEAR] = 1 << pin

    def release(self, modes):
        for pin in (SDA, CLOCK):
            self.put(pin, 0)
        self.put(CS, 1)
        for pin, function in modes.items():
            self.mode(pin, function)

    def send(self, byte):
        io, data, clock = self.io, 1 << SDA, 1 << CLOCK
        for bit in range(7, -1, -1):
            io[CLEAR] = clock
            io[SET if byte >> bit & 1 else CLEAR] = data
            io[SET] = clock

    def command(self, command, arguments=b""):
        self.put(CS, 0)
        self.put(DC, 0)
        self.send(command)
        for byte in arguments:
            self.put(DC, 1)
            self.send(byte)
        self.put(CLOCK, 0)
        self.put(CS, 1)
        self.put(DC, 1)

    def read(self, command, dummy_clocks, count):
        """The panel answers on its input line (SDA) from the next falling edge."""
        io, clock = self.io, 1 << CLOCK
        self.put(CS, 0)
        self.put(DC, 0)
        self.send(command)
        self.mode(SDA, 0)
        self.put(DC, 1)
        io[CLEAR] = clock
        for _ in range(dummy_clocks):
            io[SET] = clock
            io[CLEAR] = clock
        output = bytearray()
        for _ in range(count):
            byte = 0
            for _ in range(8):
                byte = byte << 1 | io[LEVEL] >> SDA & 1
                io[SET] = clock
                io[CLEAR] = clock
            output.append(byte)
        self.put(CS, 1)
        self.put(SDA, 0)
        self.mode(SDA, 1)
        return bytes(output)

    def select_row(self, row):
        self.command(0x2A, struct.pack(">HH", 0, COLUMNS - 1))
        self.command(0x2B, struct.pack(">HH", row, row))

    def native_order(self):
        self.command(0x3A, b"\x05")
        self.command(0x36, b"\x00")

    def fill(self, seed):
        self.native_order()
        line = random.Random(seed).randbytes(COLUMNS * 2)
        rows = [line[row:] + line[:row] for row in range(ROWS)]
        for row, data in enumerate(rows):
            self.select_row(row)
            self.command(0x2C, data)
        return b"".join(rows)

    def dump(self):
        self.native_order()
        output = bytearray()
        for row in range(ROWS):
            self.select_row(row)
            raw = self.read(0x2E, 8, COLUMNS * 3)
            for red, green, blue in zip(raw[0::3], raw[1::3], raw[2::3]):
                output += (red >> 3 << 11 | green >> 2 << 5 | blue >> 3).to_bytes(2, "big")
        return bytes(output)

    def show(self):
        self.command(0x3A, b"\x05")
        self.command(0x21)
        self.command(0x11)
        time.sleep(0.15)
        self.command(0x29)


def main():
    arguments = sys.argv[1:]
    action = arguments[0] if arguments else ""
    if (action, len(arguments)) not in (("fill", 3), ("dump", 2), ("dump", 3), ("show", 1), ("off", 1)):
        sys.exit(__doc__)
    panel = Panel()
    modes = IDLE
    try:
        print("ID", panel.read(0x04, 1, 3).hex(), "power mode", panel.read(0x0A, 0, 1).hex())
        if action == "show":
            panel.show()
            modes = SHOWN
            print("power mode", panel.read(0x0A, 0, 1).hex(), "(9c: awake and on)")
        elif action != "off":
            expected = panel.fill(arguments[1]) if action == "fill" else None
            memory = panel.dump()
            Path(arguments[2 if action == "fill" else 1]).write_bytes(memory)
            if expected is not None:
                print("matches fill:", memory == expected)
            elif len(arguments) == 3:
                size = VISIBLE_ROWS * COLUMNS * 2
                wanted = Path(arguments[2]).read_bytes()[:size]
                equal = sum(memory[i:i + 2] == wanted[i:i + 2] for i in range(0, size, 2))
                print(f"visible pixels as expected: {equal} of {size // 2}")
    finally:
        panel.release(modes)


if __name__ == "__main__":
    main()
