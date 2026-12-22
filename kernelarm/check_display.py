"""Run the isolated ST7789 image against a deterministic ARM1176 model."""

import argparse
from collections import deque
from pathlib import Path

from unicorn import Uc, UC_ARCH_ARM, UC_HOOK_CODE, UC_HOOK_MEM_READ, UC_HOOK_MEM_WRITE, UC_MODE_ARM
from unicorn.arm_const import UC_CPU_ARM_1176, UC_ARM_REG_PC, UC_ARM_REG_R2

from check_probe import GPIO, PM, TIMER, read_symbols


BASE = 0x8000
SPI = 0x20204000
DT = 0x1000000
TIMER_CLO = TIMER + 4
SPI_CS = SPI
SPI_FIFO = SPI + 4
SPI_CLK = SPI + 8
SPI_DLEN = SPI + 12
CS_TA = 1 << 7
CS_CLEAR_TX = 1 << 4
CS_CLEAR_RX = 1 << 5
CS_DONE = 1 << 16
CS_RXD = 1 << 17
CS_TXD = 1 << 18
CASET = 0x2A
PASET = 0x2B
RAMWR = 0x2C
EXPECTED_INIT = [
    0x01, 0x36, 0xB2, 0x3A, 0xB7, 0xBB, 0xC0, 0xC2, 0xC3, 0xC4,
    0xD0, 0xC6, 0xE0, 0xE1, 0x21, 0x11, 0x29,
]
COLORS = [0xFFFF, 0xF800, 0x07E0, 0x001F, 0x0000, 0xFFE0]


def command(transaction):
    return next((byte for dc, byte in transaction if not dc), None)


def data(transaction):
    return bytes(byte for dc, byte in transaction if dc)


class DisplayModel:
    def __init__(self, cpu, symbols, fault=None):
        self.cpu = cpu
        self.symbols = symbols
        self.fault = fault
        self.elapsed = 0
        self.timer_value = 0xFFFE0000
        self.levels = [False] * 54
        self.pin_modes = [0] * 54
        self.gpio_writes = []
        self.cs_transitions = []
        self.spi_cs = 0
        self.spi_active = False
        self.rx_queue = deque()
        self.transactions = []
        self.current = None
        self.result = None
        self.tx_bytes = 0

    def finalize_transaction(self):
        if self.current is not None:
            self.transactions.append(self.current)
            self.current = None

    def gpio_write(self, address, value):
        offset = address - GPIO
        self.gpio_writes.append((address, value))
        if 0x20 <= offset <= 0x24 or 0x2C <= offset <= 0x30:
            if offset <= 0x24:
                bank = (offset - 0x20) // 4
                high = True
            else:
                bank = (offset - 0x2C) // 4
                high = False
            old_cs = self.levels[8]
            for bit in range(32):
                pin = bank * 32 + bit
                if pin < 54 and value & (1 << bit):
                    self.levels[pin] = high
            if old_cs != self.levels[8]:
                self.cs_transitions.append(self.levels[8])
                if self.levels[8]:
                    self.finalize_transaction()
                else:
                    self.current = []
        elif 0 <= offset <= 0x10 and offset % 4 == 0:
            self.cpu.mem_write(address, value.to_bytes(4, "little"))
            register = offset // 4
            for pin in range(register * 10, min(register * 10 + 10, 54)):
                self.pin_modes[pin] = (value >> ((pin % 10) * 3)) & 7

    def spi_write(self, address, value):
        if address == SPI_CS:
            if value & 0x0C:
                raise AssertionError("SPI mode is not mode 0")
            self.spi_cs = value & 0xFFFF
            self.spi_active = bool(value & CS_TA)
            if not self.spi_active and value & (CS_CLEAR_RX | CS_CLEAR_TX):
                self.rx_queue.clear()
        elif address == SPI_FIFO:
            assert self.spi_active, "FIFO write while SPI transfer is inactive"
            byte = value & 0xFF
            self.tx_bytes += 1
            if self.levels[8] is False:
                if self.current is None:
                    self.current = []
                self.current.append((self.levels[25], byte))
            self.rx_queue.append(0)
        elif address == SPI_CLK:
            if value != 64:
                raise AssertionError(f"unexpected SPI clock divider: {value}")
        elif address != SPI_DLEN:
            raise AssertionError(f"unexpected SPI register write: {address:#x}")

    def read(self, uc, access, address, size, value, user):
        if address == TIMER_CLO:
            if self.fault != "timer-stuck":
                self.elapsed += 100
                self.timer_value = (self.timer_value + 100) & 0xFFFFFFFF
                uc.mem_write(address, self.timer_value.to_bytes(4, "little"))
        elif address == SPI_CS:
            status = self.spi_cs
            if self.fault == "spi-stuck":
                status |= CS_DONE
            else:
                if self.spi_active:
                    status |= CS_TXD
                if self.rx_queue:
                    status |= CS_RXD
                else:
                    status |= CS_DONE
            uc.mem_write(address, status.to_bytes(4, "little"))
        elif address == SPI_FIFO:
            byte = self.rx_queue.popleft() if self.rx_queue else 0
            uc.mem_write(address, byte.to_bytes(4, "little"))
        elif GPIO <= address < GPIO + 0x40 and address in (GPIO + 0x34, GPIO + 0x38):
            bank = (address - GPIO - 0x34) // 4
            value = sum(
                (1 << (pin - bank * 32))
                for pin in range(bank * 32, min(bank * 32 + 32, 54))
                if self.levels[pin]
            )
            uc.mem_write(address, value.to_bytes(4, "little"))

    def write(self, uc, access, address, size, value, user):
        if PM <= address < PM + 0x1000:
            return
        if GPIO <= address < GPIO + 0x1000:
            self.gpio_write(address, value)
        elif SPI <= address < SPI + 0x18:
            self.spi_write(address, value)
        if address == self.symbols["DISPLAY_RESULT"] and value != 0:
            self.result = value

    def run(self, image):
        self.cpu.mem_map(BASE, 65536)
        self.cpu.mem_write(BASE, image)
        for page in (PM, GPIO, TIMER, SPI):
            self.cpu.mem_map(page, 4096)
        self.cpu.mem_write(PM + 0x20, (0xFFFFFFFF).to_bytes(4, "little"))
        self.cpu.reg_write(UC_ARM_REG_R2, DT)
        self.cpu.hook_add(UC_HOOK_MEM_READ, self.read)
        self.cpu.hook_add(UC_HOOK_MEM_WRITE, self.write)
        entry = self.symbols["mantos_arm_entry"]
        self.cpu.hook_add(
            UC_HOOK_CODE,
            lambda uc, address, size, user: uc.emu_stop()
            if self.result is not None
            and bytes(uc.mem_read(address, 4)) == bytes.fromhex("feffffea")
            else None,
            begin=entry,
            end=entry + 0x1000,
        )
        self.cpu.emu_start(BASE, BASE + len(image), count=100_000_000)
        expected_result = 0x103 if self.fault in ("timer-stuck", "spi-stuck") else 1
        if self.result != expected_result:
            pc = self.cpu.reg_read(UC_ARM_REG_PC)
            raise AssertionError(
                f"display did not complete successfully: result={self.result}, "
                f"pc={pc:#x}, elapsed={self.elapsed}, transactions={len(self.transactions)}, "
                f"tx_bytes={self.tx_bytes}"
            )
        final_pc = self.cpu.reg_read(UC_ARM_REG_PC)
        final_instruction = bytes(self.cpu.mem_read(final_pc, 4))
        if final_instruction != bytes.fromhex("feffffea"):
            raise AssertionError(
                f"display did not reach its watchdog-safe final loop: "
                f"pc={final_pc:#x}, instruction={final_instruction.hex()}"
            )
        if self.fault == "timer-stuck":
            if self.elapsed != 0 or self.tx_bytes != 0:
                raise AssertionError("timer-stuck scenario performed unexpected work")
            print("ARM1176 display failure check passed: stuck timer returns timeout")
            return
        if self.fault == "spi-stuck":
            if self.tx_bytes != 0:
                raise AssertionError("stuck SPI scenario wrote FIFO data")
            print("ARM1176 display failure check passed: stuck SPI returns timeout")
            return
        self.verify()

    def verify(self):
        transactions = self.transactions
        actual = [command(transaction) for transaction in transactions]
        if actual[:len(EXPECTED_INIT)] != EXPECTED_INIT:
            raise AssertionError(f"unexpected initialization: {actual[:len(EXPECTED_INIT)]}")
        if data(transactions[3]) != b"\x05":
            raise AssertionError("ST7789 is not in RGB565 mode")

        windows = []
        index = len(EXPECTED_INIT)
        while index < len(transactions):
            if command(transactions[index]) != CASET:
                raise AssertionError(f"expected CASET at transaction {index}")
            caset = data(transactions[index])
            if command(transactions[index + 1]) != PASET:
                raise AssertionError(f"expected PASET at transaction {index + 1}")
            paset = data(transactions[index + 1])
            if command(transactions[index + 2]) != RAMWR:
                raise AssertionError(f"expected RAMWR at transaction {index + 2}")
            index += 3
            pixels = bytearray()
            while index < len(transactions) and command(transactions[index]) is None:
                pixels.extend(data(transactions[index]))
                index += 1
            windows.append((caset, paset, bytes(pixels)))
        if len(windows) != 241:
            raise AssertionError(f"expected white screen plus 240 bars, got {len(windows)}")

        caset, paset, pixels = windows[0]
        if caset != b"\x00\x00\x00\xef" or paset != caset:
            raise AssertionError("white-screen address window is not 240x240")
        if len(pixels) != 240 * 240 * 2 or set(pixels) != {0xFF}:
            raise AssertionError("white screen was not streamed as RGB565 white")

        for x, (caset, paset, pixels) in enumerate(windows[1:]):
            if caset != bytes((0, x, 0, x)) or paset != b"\x00\x00\x00\xef":
                raise AssertionError(f"wrong address window for bar {x}")
            color = COLORS[x * len(COLORS) // 240]
            expected = color.to_bytes(2, "big") * 240
            if pixels != expected:
                raise AssertionError(f"wrong pixels for bar {x}")
        expected_modes = {8: 1, 9: 4, 10: 4, 11: 4, 18: 1, 25: 1, 27: 1}
        actual_modes = {pin: mode for pin, mode in enumerate(self.pin_modes) if mode}
        if actual_modes != expected_modes:
            raise AssertionError(f"unexpected GPIO pin modes: {actual_modes}")
        if self.cs_transitions.count(False) != len(transactions):
            raise AssertionError("missing chip-select assertions")
        if self.cs_transitions.count(True) != len(transactions) + 1:
            raise AssertionError("chip select was not deasserted after every transaction")
        expected_bytes = sum(len(transaction) for transaction in transactions)
        if self.tx_bytes != expected_bytes:
            raise AssertionError(
                f"unaccounted SPI bytes: wrote={self.tx_bytes}, parsed={expected_bytes}"
            )
        if sum(len(window[2]) for window in windows) != 240 * 240 * 2 * 2:
            raise AssertionError("incorrect total RGB565 pixel byte count")


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("image", type=Path)
    parser.add_argument("--kernel-elf", type=Path, required=True)
    parser.add_argument("--fault", choices=["timer-stuck", "spi-stuck"])
    options = parser.parse_args()
    symbols = read_symbols(options.kernel_elf)
    if not (
        symbols["_start"] == BASE
        and symbols["__stack_top"] <= BASE + 65536
        and symbols["__bss_start"] <= symbols["DISPLAY_RESULT"] < symbols["__bss_end"]
    ):
        raise AssertionError("invalid display image layout")
    cpu = Uc(UC_ARCH_ARM, UC_MODE_ARM)
    cpu.ctl_set_cpu_model(UC_CPU_ARM_1176)
    model = DisplayModel(cpu, symbols, options.fault)
    model.run(options.image.read_bytes())
    if options.fault is None:
        print(
            "ARM1176 display checks passed: initialization, white screen, "
            "240 color bars, GPIO/SPI streaming and final loop"
        )
