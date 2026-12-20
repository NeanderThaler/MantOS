#!/usr/bin/env python3
import struct
from pathlib import Path

HEADER_SIZE = 36
MAGIC = 0x4D414E53
FORMAT_VERSION = 1
ABI_VERSION = 1
ARCH_X86_64 = 0x3864

# Position-independent x86-64 code:
# mov rax, [rdi + 8]       ; context.exports
# mov rsi, [rax + 40]      ; exports.serial_write
# mov edi, 0x4D            ; 'M'
# call rsi
# xor eax, eax             ; success
# ret
INIT_CODE = bytes([
    0x48, 0x8B, 0x47, 0x08,
    0x48, 0x8B, 0x70, 0x28,
    0xBF, 0x4D, 0x00, 0x00, 0x00,
    0xFF, 0xD6,
    0x31, 0xC0,
    0xC3,
])
EXIT_CODE = bytes([0xC3])


def main():
    init_offset = HEADER_SIZE
    exit_offset = init_offset + len(INIT_CODE)
    header = struct.pack(
        "<IHHIIIIIII",
        MAGIC,
        FORMAT_VERSION,
        ABI_VERSION,
        ARCH_X86_64,
        0,
        init_offset,
        exit_offset,
        len(INIT_CODE) + len(EXIT_CODE),
        0,
        0,
    )
    assert len(header) == HEADER_SIZE
    image = header + INIT_CODE + EXIT_CODE

    output = Path(__file__).resolve().parents[1] / "modules" / "example.mod"
    output.parent.mkdir(parents=True, exist_ok=True)
    output.write_bytes(image)
    print(f"wrote {output} ({len(image)} bytes)")


if __name__ == "__main__":
    main()
