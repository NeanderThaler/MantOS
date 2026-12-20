#!/usr/bin/env python3
import struct
from pathlib import Path

HEADER_SIZE = 36
MAGIC = 0x4D414E53


class Assembly:
    def __init__(self):
        self.code = bytearray()
        self.labels = {}
        self.rip_fixups = []
        self.rel8_fixups = []

    def label(self, name):
        self.labels[name] = len(self.code)

    def emit(self, data):
        self.code.extend(data)

    def rip(self, opcode, target):
        field = len(self.code) + len(opcode)
        self.emit(opcode + b"\0" * 4)
        self.rip_fixups.append((field, len(self.code), target))

    def rel8(self, opcode, target):
        field = len(self.code) + len(opcode)
        self.emit(opcode + b"\0")
        self.rel8_fixups.append((field, len(self.code), target))

    def resolve(self):
        for field, next_instruction, target in self.rip_fixups:
            displacement = self.labels[target] - next_instruction
            struct.pack_into("<i", self.code, field, displacement)
        for field, next_instruction, target in self.rel8_fixups:
            displacement = self.labels[target] - next_instruction
            assert -128 <= displacement <= 127
            struct.pack_into("<b", self.code, field, displacement)


def build():
    assembly = Assembly()
    assembly.label("init")
    assembly.emit(bytes.fromhex("48 8B 47 08"))  # mov rax, [rdi + 8]
    assembly.rip(bytes.fromhex("48 89 05"), "exports_storage")
    assembly.emit(bytes.fromhex("4C 8B 40 38"))  # mov r8, [rax + 56]
    assembly.rip(bytes.fromhex("48 8D 3D"), "name")
    assembly.rip(bytes.fromhex("48 8D 35"), "operations")
    assembly.rip(bytes.fromhex("48 8D 15"), "driver_write")
    assembly.rip(bytes.fromhex("48 89 15"), "operations_write")
    assembly.emit(bytes.fromhex("41 FF D0"))  # call r8
    assembly.emit(bytes.fromhex("85 C0"))  # test eax, eax
    assembly.rel8(bytes.fromhex("75"), "init_fail")
    assembly.emit(bytes.fromhex("31 C0 C3"))  # xor eax, eax; ret
    assembly.label("init_fail")
    assembly.emit(bytes.fromhex("B8 FF FF FF FF C3"))  # mov eax, -1; ret

    assembly.label("driver_write")
    assembly.rip(bytes.fromhex("48 8B 05"), "exports_storage")
    assembly.emit(bytes.fromhex("48 8B 70 28 FF D6 31 C0 C3"))

    assembly.label("driver_exit")
    assembly.emit(b"\xC3")

    data = bytearray()
    assembly.label("exports_storage")
    data.extend(b"\0" * 8)
    assembly.labels["name"] = len(assembly.code) + len(data)
    data.extend(b"example\0")
    assembly.labels["operations"] = len(assembly.code) + len(data)
    data.extend(struct.pack("<IIQQQQQ", 1, 48, 0, 0, 0, 0, 0))
    assembly.labels["operations_write"] = assembly.labels["operations"] + 32
    assembly.resolve()

    header = struct.pack(
        "<IHHIIIIIII",
        MAGIC,
        1,
        1,
        0x3864,
        0,
        HEADER_SIZE + assembly.labels["init"],
        HEADER_SIZE + assembly.labels["driver_exit"],
        len(assembly.code),
        len(data),
        0,
    )
    assert len(header) == HEADER_SIZE
    return header + assembly.code + data


def main():
    output = Path(__file__).resolve().parents[1] / "modules" / "driver.mod"
    image = build()
    output.parent.mkdir(parents=True, exist_ok=True)
    output.write_bytes(image)
    print(f"wrote {output} ({len(image)} bytes)")


if __name__ == "__main__":
    main()
