"""Exercise the raw reference or Rust B+ image on an ARM1176 with traced MMIO."""

import argparse
from pathlib import Path
import subprocess

from unicorn import Uc, UC_ARCH_ARM, UC_HOOK_CODE, UC_HOOK_MEM_READ, UC_HOOK_MEM_WRITE, UC_MODE_ARM
from unicorn.arm_const import (
    UC_CPU_ARM_1176, UC_ARM_REG_R0, UC_ARM_REG_R1, UC_ARM_REG_R2,
    UC_ARM_REG_PC, UC_ARM_REG_SP,
)

PM = 0x20100000
GPIO = 0x20200000
TIMER = 0x20003000
ACT = 1 << 15


def check(image, base, initial, timer_step, kernel=None):
    cpu = Uc(UC_ARCH_ARM, UC_MODE_ARM)
    cpu.ctl_set_cpu_model(UC_CPU_ARM_1176)
    limit = base + len(image)
    if kernel:
        bss, end = kernel["__bss_start"], kernel["__bss_end"]
        stack, top = kernel["__stack_bottom"], kernel["__stack_top"]
        if not (kernel["_start"] == base < kernel["mantos_arm_entry"] < limit
                <= bss <= kernel["MANTOS_DTB"] < end <= stack < top <= base + 65536):
            raise AssertionError("Invalid kernel, BSS or stack layout")
        limit = top
    cpu.mem_map(base, (limit - base + 4095) & ~4095)
    cpu.mem_write(base, image)
    for page in (PM, GPIO, TIMER):
        cpu.mem_map(page, 4096)
    for register in (PM + 0x20, PM + 0x1C, GPIO + 0x10):
        cpu.mem_write(register, initial.to_bytes(4, "little"))
    args = {UC_ARM_REG_R0: 0, UC_ARM_REG_R1: 0xC42, UC_ARM_REG_R2: 0x1000000}
    for reg, value in args.items():
        cpu.reg_write(reg, value)

    writes = []
    elapsed = 0
    entered = False

    def rust_entry(uc, address, size, data):
        nonlocal entered
        if entered or len(writes) != 3 or uc.reg_read(UC_ARM_REG_R0) != args[UC_ARM_REG_R2]:
            raise AssertionError("Expected watchdog-first entry with the firmware DT pointer")
        if uc.reg_read(UC_ARM_REG_SP) != top or top % 8 or any(uc.mem_read(bss, end - bss)):
            raise AssertionError("Rust entered without an aligned stack or zeroed BSS")
        entered = True

    def timer(uc, access, address, size, value, data):
        nonlocal elapsed
        elapsed += timer_step
        now = (0xFFFE0000 + elapsed) & 0xFFFFFFFF
        uc.mem_write(address, now.to_bytes(4, "little"))

    def trace(uc, access, address, size, value, data):
        if kernel and (bss <= address <= end - size or stack <= address <= top - size):
            if len(writes) < 3:
                raise AssertionError("RAM modified before watchdog setup")
            return
        writes.append((address, size, value, elapsed))

    if kernel:
        cpu.mem_write(bss, b"\xa5" * (end - bss))
        entry = kernel["mantos_arm_entry"]
        cpu.hook_add(UC_HOOK_CODE, rust_entry, begin=entry, end=entry)
    cpu.hook_add(UC_HOOK_MEM_READ, timer, begin=TIMER + 4, end=TIMER + 4)
    cpu.hook_add(UC_HOOK_MEM_WRITE, trace)
    cpu.emu_start(base, base + len(image), count=8000)

    expected = [
        (PM + 0x20, 4, 0x5A000000 | (initial & 0x00FFFAAA)),
        (PM + 0x24, 4, 0x5A0C0000),
        (PM + 0x1C, 4, 0x5A000020 | (initial & 0x00FFFFCF)),
        (GPIO + 0x2C, 4, ACT),
        (GPIO + 0x10, 4, (initial & ~(7 << 21)) | (1 << 21)),
    ]
    durations = [1000000, 2500000] * 2 if kernel else [1500000] * 6
    if timer_step:
        expected += [(GPIO + 0x20, 4, ACT), (GPIO + 0x2C, 4, ACT)] * (len(durations) // 2)
    if [w[:3] for w in writes] != expected:
        raise AssertionError(f"Unexpected register writes: {writes}")
    if kernel:
        saved = int.from_bytes(cpu.mem_read(kernel["MANTOS_DTB"], 4), "little")
        if not entered or saved != args[UC_ARM_REG_R2]:
            raise AssertionError("Rust did not save the firmware DT pointer")
    else:
        if any(cpu.reg_read(reg) != value for reg, value in args.items()):
            raise AssertionError("Firmware handoff registers changed")
        if cpu.reg_read(UC_ARM_REG_SP) != base + len(image):
            raise AssertionError("Stack outside the relocated image")
    if timer_step:
        edges = [0] + [w[3] for w in writes[5:]]
        if any(not t <= b - a <= t + timer_step for t, a, b in zip(durations, edges, edges[1:])):
            raise AssertionError(f"Unexpected LED timing: {edges}")
        pc = cpu.reg_read(UC_ARM_REG_PC)
        if cpu.mem_read(pc, 4) != bytes.fromhex("feffffea"):
            raise AssertionError("Payload did not enter its final self-branch")


def read_symbols(elf):
    lines = subprocess.check_output(
        ["arm-linux-gnueabihf-nm", "--defined-only", elf], text=True
    )
    symbols = {}
    for line in lines.splitlines():
        address, _, name = line.split(maxsplit=2)
        symbols[name] = int(address, 16)
    if not symbols:
        raise AssertionError("Missing Rust ELF symbols")
    return symbols


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("image", type=Path)
    parser.add_argument("--kernel-elf", type=Path)
    options = parser.parse_args()
    image = options.image.read_bytes()
    symbols = read_symbols(options.kernel_elf) if options.kernel_elf else None
    check(image, 0x8000, 0xFFFFFFFF, 10000, symbols)
    check(image, 0x8000 if symbols else 0x18000, 0x00000102, 10000, symbols)
    check(image, 0x8000, 0, 0, symbols)
    print("ARM1176 checks passed:", "Rust entry and BSS" if symbols else "probe relocation",
          "watchdog, ACT pulses, timer wrap and freeze")
