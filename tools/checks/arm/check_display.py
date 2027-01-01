"""Run the isolated ST7789 image against a deterministic ARM1176, board and panel model."""

import argparse
from collections import deque
from pathlib import Path

from unicorn import Uc, UC_ARCH_ARM, UC_HOOK_MEM_READ, UC_HOOK_MEM_WRITE, UC_MODE_ARM
from unicorn.arm_const import UC_CPU_ARM_1176, UC_ARM_REG_PC, UC_ARM_REG_R2

from check_probe import GPIO, PM, TIMER, read_symbols


BASE = 0x8000
SPI = 0x20204000
DT = 0x1000000
TIMER_CLO = TIMER + 4
SPI_CS, SPI_FIFO, SPI_CLK, SPI_DLEN = SPI, SPI + 4, SPI + 8, SPI + 12
CS_TA = 1 << 7
CS_CLEAR_TX = 1 << 4
CS_CLEAR_RX = 1 << 5
CS_DONE = 1 << 16
CS_RXD = 1 << 17
CS_TXD = 1 << 18
# BCM2835 ARM Peripherals, table 6-1. 0x24 and 0x30 are reserved.
GPSET, GPCLR, GPLEV = 0x1C, 0x28, 0x34
CE0, MOSI, SCLK, DC, RESET = 8, 10, 11, 25, 27
OUTPUT, ALT0 = 1, 4
PIN_MODES = {8: OUTPUT, 9: ALT0, 10: ALT0, 11: ALT0, 13: OUTPUT,
             25: OUTPUT, 27: OUTPUT, 47: OUTPUT}
WATCHDOG = 12_000_000

EXPECTED_INIT = [
    0x01, 0x36, 0xB2, 0x3A, 0xB7, 0xBB, 0xC0, 0xC2, 0xC3, 0xC4,
    0xD0, 0xC6, 0xE0, 0xE1, 0x21, 0x11, 0x29,
]
ROWS, COLUMNS = 320, 240
FONT = Path(__file__).resolve().parents[3] / "kernel/shared/assets/spleen-8x16.dat"
# Result and seconds from entry to the reset. The faults cover every stage.
OUTCOMES = {
    None: (1, 60),
    "spi-stuck": (0x10103, 90),
    "panel-silent": (0x30104, 150),
    "pixel-error": (0x40104, 180),
}


def expected_picture():
    font = FONT.read_bytes()
    size = 240
    image = [[0] * size for _ in range(size)]

    def text(string, scale, left, top, color):
        for index, char in enumerate(string):
            glyph = font[(ord(char) - 0x20) * 16:][:16]
            for y in range(16 * scale):
                for x in range(8 * scale):
                    if glyph[y // scale] >> (7 - x // scale) & 1:
                        image[top + y][left + index * 8 * scale + x] = color

    text("MantOS", 4, 24, 24, 0xFFFF)
    text("native on Pi 1", 2, 8, 96, 0xFFFF)
    for y in range(6, 22):
        image[y][6:22] = [0xF800] * 16
    bars = [(0xF800, "R", 0xFFFF), (0x07E0, "G", 0), (0x001F, "B", 0xFFFF),
            (0xFFE0, "Y", 0), (0x07FF, "C", 0), (0xF81F, "M", 0xFFFF)]
    for index, (color, letter, ink) in enumerate(bars):
        for y in range(140, size):
            image[y][index * 40:index * 40 + 40] = [color] * 40
        text(letter, 2, index * 40 + 12, 172, ink)
    for index in range(size):
        for edge in (0, 1, 238, 239):
            image[edge][index] = image[index][edge] = 0xFFFF
    return image


class Panel:
    """An ST7789V with 240x320 pixels of memory and one bidirectional data line."""

    def __init__(self, fault):
        self.fault = fault
        self.memory = [[0x5AA5] * COLUMNS for _ in range(ROWS)]
        self.commands = []
        self.out_of_reset = False
        self.reset()

    def reset(self):
        self.registers = {0x36: b"\0", 0x3A: b"\x06"}
        self.awake = self.on = self.inverted = False
        self.deselect()

    def deselect(self):
        self.command = None
        self.arguments = bytearray()
        self.bits = []
        self.answer = None

    def receive(self, is_data, byte):
        if not is_data:
            self.command, self.arguments, self.position = byte, bytearray(), 0
            self.commands.append(byte)
            if byte == 0x01:
                self.reset()
                self.command = byte
            self.awake |= byte == 0x11
            self.on |= byte == 0x29
            self.inverted = (self.inverted or byte == 0x21) and byte != 0x20
            return
        command = 0x2C if self.command is None else self.command
        self.arguments.append(byte)
        if command == 0x2C:
            if len(self.arguments) == 2:
                self.pixel(self.write_position, int.from_bytes(self.arguments, "big"))
                self.write_position += 1
                self.arguments.clear()
        else:
            self.registers[command] = bytes(self.arguments)
        if command == 0x2B:
            self.write_position = 0

    def pixel(self, index, value=None):
        x0, x1 = (int.from_bytes(self.registers[0x2A][i:i + 2], "big") for i in (0, 2))
        y0, y1 = (int.from_bytes(self.registers[0x2B][i:i + 2], "big") for i in (0, 2))
        width = x1 - x0 + 1
        if value is None:
            index %= width * (y1 - y0 + 1)  # the last clock edge starts over
        x, y = x0 + index % width, y0 + index // width
        assert y <= y1, "pixel data beyond the address window"
        madctl = self.registers[0x36][0]
        row, column = (x, y) if madctl & 0x20 else (y, x)
        assert row < ROWS and column < COLUMNS, f"address outside the panel: {row},{column}"
        if madctl & 0x40:
            column = COLUMNS - 1 - column
        if madctl & 0x80:
            row = ROWS - 1 - row
        if value is not None:
            self.memory[row][column] = value
        return self.memory[row][column]

    def replies(self, command):
        """Bits as measured on the real module: RDDID and RAMRD start with dummy clocks."""
        if self.fault == "panel-silent":
            while True:
                yield 1
        if command == 0x2E:
            yield from [0] * 8
            index = 0
            while True:
                color = self.pixel(index)
                index += 1
                green = color >> 5 & 0x3F
                low = green & 1
                for six in (color >> 11 << 1 | low, green, (color & 0x1F) << 1 | low):
                    yield from (six << 2 >> bit & 1 for bit in range(7, -1, -1))
        power = 0x08 | 0x90 * self.awake | 0x04 * self.on
        value = {0x04: b"\x85\x85\x52", 0x0A: bytes([power]), 0x0B: self.registers[0x36],
                 0x0C: self.registers[0x3A]}[command]
        if command == 0x04:
            yield 0
        for byte in value:
            yield from (byte >> bit & 1 for bit in range(7, -1, -1))

    def clock(self, high, is_data, level, driven):
        """One edge of the clock while the pins are plain GPIOs."""
        if high and self.answer is None:
            assert driven and not is_data, "command bits must be driven with D/C low"
            self.bits.append(level)
            if len(self.bits) == 8:
                self.answer = self.replies(int("".join(map(str, map(int, self.bits))), 2))
        elif not high and self.answer is not None:
            assert not driven, "the board and the panel both drive the data line"
            self.output = next(self.answer, 0)


class Board:
    def __init__(self, cpu, symbols, fault=None):
        self.cpu = cpu
        self.symbols = symbols
        self.fault = fault
        self.panel = Panel(fault)
        self.elapsed = 0
        self.timer_step = 100
        self.levels = [False] * 54
        self.modes = [0] * 54
        self.spi_cs = 0
        self.spi_active = False
        self.rx_queue = deque()
        self.result = None
        self.tx_bytes = 0
        self.fed = 0
        self.feeds = 0
        self.was_reset = False

    def set_level(self, pin, high):
        if self.levels[pin] == high:
            return
        self.levels[pin] = high
        panel = self.panel
        if pin == RESET:
            panel.reset()
        elif pin == CE0 and high:
            panel.deselect()
        elif pin == SCLK and self.modes[SCLK] == OUTPUT and not self.levels[CE0]:
            panel.clock(high, self.levels[DC], self.levels[MOSI], self.modes[MOSI] == OUTPUT)

    def gpio_write(self, offset, value):
        for base, high in ((GPSET, True), (GPCLR, False)):
            if offset in (base, base + 4):
                first = (offset - base) * 8
                for bit in range(32):
                    if value >> bit & 1:
                        assert first + bit in PIN_MODES, f"unexpected pin {first + bit}"
                        self.set_level(first + bit, high)
                return
        assert offset <= 0x14 and offset % 4 == 0, f"unexpected GPIO register {offset:#x}"
        first = offset // 4 * 10
        for pin in range(first, min(first + 10, 54)):
            self.modes[pin] = value >> (pin - first) * 3 & 7

    def spi_write(self, address, value):
        if address == SPI_CS:
            assert not value & 0x0C, "SPI mode is not mode 0"
            self.spi_cs = value & 0xFFFF
            self.spi_active = bool(value & CS_TA)
            if not self.spi_active and value & (CS_CLEAR_RX | CS_CLEAR_TX):
                self.rx_queue.clear()
        elif address == SPI_FIFO:
            assert self.spi_active, "FIFO write while SPI transfer is inactive"
            self.tx_bytes += 1
            assert not self.levels[CE0] and self.levels[RESET], "SPI data the panel ignores"
            assert self.modes[MOSI] == self.modes[SCLK] == ALT0, "SPI pins not connected"
            self.panel.receive(self.levels[DC], value & 0xFF)
            self.rx_queue.append(0)
        elif address == SPI_CLK:
            assert value == 64, f"unexpected SPI clock divider: {value}"
        else:
            assert address == SPI_DLEN, f"unexpected SPI register write: {address:#x}"

    def read(self, uc, access, address, size, value, user):
        if address == TIMER_CLO:
            if self.fault != "timer-stuck":
                self.elapsed += self.timer_step
            now = (0xFFFE0000 + self.elapsed) & 0xFFFFFFFF
            uc.mem_write(address, now.to_bytes(4, "little"))
            if self.elapsed - self.fed >= WATCHDOG:
                self.was_reset = True
                uc.emu_stop()
        elif address == SPI_CS:
            status = self.spi_cs | (CS_RXD if self.rx_queue else CS_DONE)
            if self.fault == "spi-stuck":
                status = self.spi_cs | CS_DONE
            elif self.spi_active:
                status |= CS_TXD
            uc.mem_write(address, status.to_bytes(4, "little"))
        elif address == SPI_FIFO:
            uc.mem_write(address, self.rx_queue.popleft().to_bytes(4, "little"))
        elif address in (GPIO + GPLEV, GPIO + GPLEV + 4):
            first = (address - GPIO - GPLEV) * 8
            levels = list(self.levels)
            if self.modes[MOSI] == 0 and self.panel.answer is not None:
                levels[MOSI] = self.panel.output
            value = sum(1 << bit for bit in range(32)
                        if first + bit < 54 and levels[first + bit])
            uc.mem_write(address, value.to_bytes(4, "little"))

    def write(self, uc, access, address, size, value, user):
        value &= 0xFFFFFFFF
        if address == PM + 0x1C:
            assert value >> 24 == 0x5A and value & 0x30 == 0x20, "watchdog reset not armed"
            self.fed = self.elapsed
            self.feeds += 1
        elif address == PM + 0x24:
            assert value == 0x5A000000 | 12 << 16, "unexpected watchdog interval"
        elif GPIO <= address < GPIO + 0x1000:
            self.gpio_write(address - GPIO, value)
        elif SPI <= address < SPI + 0x1000:
            self.spi_write(address, value)
        elif address == self.symbols["DISPLAY_RESULT"] and value:
            self.result = value
            self.timer_step = 5000
            if self.fault is None:
                self.verify_picture()
        else:
            assert address == PM + 0x20 or BASE <= address < BASE + 65536, f"write to {address:#x}"

    def run(self, image):
        self.cpu.mem_map(BASE, 65536)
        self.cpu.mem_write(BASE, image)
        for page in (PM, GPIO, TIMER, SPI):
            self.cpu.mem_map(page, 4096)
        self.cpu.mem_write(PM + 0x20, (0xFFFFFFFF).to_bytes(4, "little"))
        self.cpu.reg_write(UC_ARM_REG_R2, DT)
        self.cpu.hook_add(UC_HOOK_MEM_READ, self.read)
        self.cpu.hook_add(UC_HOOK_MEM_WRITE, self.write)
        if self.fault == "pixel-error":
            original = self.panel.pixel
            self.panel.pixel = lambda index, value=None: original(
                index, value if value is None or index != 100 else value ^ 1)
        count = 5_000_000 if self.fault == "timer-stuck" else 0
        self.cpu.emu_start(BASE, 0, count=count)
        if self.fault == "timer-stuck":
            # The real watchdog has its own clock: only the entry may arm it.
            if self.feeds != 1 or self.tx_bytes or self.result is not None:
                raise AssertionError("work or watchdog refresh with a stopped timer")
            print("ARM1176 display failure check passed: a stopped timer leaves the watchdog alone")
            return
        result, seconds = OUTCOMES[self.fault]
        if not self.was_reset or self.result != result:
            raise AssertionError(
                f"expected result {result:#x}, got {self.result}, reset={self.was_reset}, "
                f"pc={self.cpu.reg_read(UC_ARM_REG_PC):#x}, elapsed={self.elapsed}")
        if not (seconds - 2) * 1_000_000 <= self.elapsed <= (seconds + 1) * 1_000_000:
            raise AssertionError(f"reset after {self.elapsed} us instead of {seconds} s")
        if self.fault:
            print(f"ARM1176 display failure check passed: {self.fault} resets after "
                  f"{self.elapsed / 1e6:.0f} s")
            return
        self.verify_picture()
        print(f"ARM1176 display checks passed: initialization, every pixel, readback, "
              f"diagnostic record and reset after {self.elapsed / 1e6:.0f} s")

    def verify_picture(self):
        panel = self.panel
        if panel.commands[:len(EXPECTED_INIT)] != EXPECTED_INIT:
            raise AssertionError(f"unexpected initialization: {panel.commands[:20]}")
        if not (panel.awake and panel.on and panel.inverted) or panel.registers[0x3A] != b"\x05":
            raise AssertionError("the panel is not showing RGB565 pixels")
        if panel.registers[0x36] != b"\x60":
            raise AssertionError("not the orientation used by Linux")
        # Linux writes with MX and MV set: visible x is a row, y a mirrored column.
        shown = [[panel.memory[x][239 - y] for x in range(240)] for y in range(240)]
        for y, (actual, expected) in enumerate(zip(shown, expected_picture())):
            if actual != expected:
                raise AssertionError(f"wrong pixels in line {y}")
        record = [panel.memory[row][239] for row in range(240, 252)]
        if (record[:8] != [0x4D44, 0x5350, 2, 0x8585, 0x529C, 0x6005, 1, 0]
                or record[11] != sum(record[:11]) & 0xFFFF):
            raise AssertionError(f"unexpected diagnostic record: {record}")
        untouched = sum(row.count(0x5AA5) for row in panel.memory[240:])
        if untouched != 80 * 240 - len(record):
            raise AssertionError("pixels written outside the picture")
        modes = {pin: mode for pin, mode in enumerate(self.modes) if mode}
        if modes != PIN_MODES:
            raise AssertionError(f"unexpected GPIO pin modes: {modes}")
        if not self.levels[RESET]:
            raise AssertionError("the panel is still in reset")


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("image", type=Path)
    parser.add_argument("--kernel-elf", type=Path, required=True)
    parser.add_argument("--fault", choices=["timer-stuck", "spi-stuck", "panel-silent", "pixel-error"])
    parser.add_argument("--memory", type=Path,
                        help="save the modeled pixel memory: 320 rows of 240 big-endian RGB565 pixels")
    options = parser.parse_args()
    symbols = read_symbols(options.kernel_elf)
    if not (
        symbols["_start"] == BASE
        and symbols["__stack_top"] <= BASE + 65536
        and symbols["__bss_start"] <= symbols["DISPLAY_RESULT"] < symbols["__bss_end"]
    ):
        raise AssertionError("invalid display image layout")
    if any(word in name for name in symbols for word in ("sdhost", "write_sector", "CardDiscovery")):
        raise AssertionError("the display image contains SD card code")
    cpu = Uc(UC_ARCH_ARM, UC_MODE_ARM)
    cpu.ctl_set_cpu_model(UC_CPU_ARM_1176)
    board = Board(cpu, symbols, options.fault)
    board.run(options.image.read_bytes())
    if options.memory:
        options.memory.write_bytes(b"".join(
            pixel.to_bytes(2, "big") for row in board.panel.memory for pixel in row))
