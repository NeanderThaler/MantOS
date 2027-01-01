#!/usr/bin/env python3
"""Host regression diagnostic only, not ABI proof. Linear disassembly can
mistake embedded data for code and cannot establish instruction boundaries.
"""

import argparse
import os
from pathlib import Path
import re
import struct
import subprocess
import sys
import tempfile


HEADER = struct.Struct('<16sHHIQQQIHHHHHH')
SECTION = struct.Struct('<IIQQQQIIQQ')
PROGRAM = struct.Struct('<IIQQQQQQ')


def executable_ranges(data):
    if len(data) < HEADER.size:
        raise ValueError('truncated ELF header')
    (ident, kind, machine, version, _, phoff, shoff, _, size,
     phsize, phnum, shsize, shnum, names) = HEADER.unpack_from(data)
    if (ident[:7] != b'\x7fELF\x02\x01\x01' or machine != 62 or version != 1
            or size != HEADER.size or kind not in (1, 2)):
        raise ValueError('expected x86-64 ELF64 ET_REL or ET_EXEC')

    def table(layout, offset, stride, count):
        if not count and not offset:
            return ()
        if (not count or offset < size or stride != layout.size
                or offset + count * stride > len(data)):
            raise ValueError('invalid ELF header table')
        return layout.iter_unpack(memoryview(data)[offset:offset + count * stride])

    ranges = []
    if names and names >= shnum:
        raise ValueError('invalid section name table index')
    for i, section in enumerate(table(SECTION, shoff, shsize, shnum)):
        _, typ, flags, _, offset, length, *_ = section
        if i == 0 and any(section):
            raise ValueError('invalid or extended ELF section table')
        if typ != 8 and offset + length > len(data):  # SHT_NOBITS has no file bytes
            raise ValueError(f'truncated section {i}')
        if kind == 1 and flags & 4 and length:
            if typ != 1 or flags & 0x800 or offset < size:
                raise ValueError(f'unsupported executable section {i}')
            ranges.append((offset, length))
    for i, program in enumerate(table(PROGRAM, phoff, phsize, phnum)):
        typ, flags, offset, addr, _, length, memsize, align = program
        if offset + length > len(data):
            raise ValueError(f'truncated segment {i}')
        if typ == 1:
            if (length > memsize or addr + memsize > 1 << 64
                    or align and (align & (align - 1) or (addr - offset) % align)):
                raise ValueError(f'invalid PT_LOAD {i}')
            if kind == 2 and flags & 1 and length:
                ranges.append((offset, length))
    if not ranges:
        raise ValueError('no file-backed executable ranges')
    return ranges


# GNU objdump sometimes prints a dangling instruction prefix as an instruction.
PREFIXES = bytes(range(0x40, 0x50)) + bytes.fromhex('26 2e 36 3e 64 65 66 67 f0 f2 f3')
STATE = re.compile(r'%(?:[xyz]?mm\d+|st|k\d+)\b|\b(?:v?(?:ld|st)mxcsr|'
                   r'vzeroall|vzeroupper|f?emms|f?wait|fxsave|fxrstor|xsave|xrstor)\w*\b')


def scan(code, scratch):
    scratch.write_bytes(code)
    result = subprocess.run(
        ['objdump', '-Dwz', '-b', 'binary', '-m', 'i386:x86-64', scratch],
        check=True, stdout=subprocess.PIPE, text=True, env=dict(os.environ, LC_ALL='C'))
    pos = 0
    for line in result.stdout.splitlines():
        if not re.match(r'^\s*[0-9a-f]+:', line):
            continue
        address, raw, asm = line.strip().split('\t', 2)
        encoded = bytes.fromhex(raw)
        if (int(address[:-1], 16) != pos or not 1 <= len(encoded) <= 15
                or code[pos:pos + len(encoded)] != encoded):
            raise ValueError('inconsistent objdump output')
        opcode = encoded.lstrip(PREFIXES)
        if not opcode or not asm.strip() or '(bad)' in asm or '.byte' in asm:
            yield 'undecodable', pos, asm
        elif 0xd8 <= opcode[0] <= 0xdf or STATE.search(asm):
            yield 'vector/FP', pos, asm
        pos += len(encoded)
    if pos != len(code):
        raise ValueError('incomplete objdump output')


def check(path):
    data = path.read_bytes()
    findings = {}
    with tempfile.TemporaryDirectory() as tmp:
        for start, length in executable_ranges(data):
            for reason, pos, asm in scan(data[start:start + length], Path(tmp) / 'code'):
                findings.setdefault(reason, f'{reason} at file offset {start + pos:#x}: {asm}')
    if findings:
        raise ValueError('; '.join(findings.values()))


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('files', type=Path, nargs='+')
    failed = False
    for path in parser.parse_args().files:
        try:
            check(path)
            print(f'{path}: no vector/FP usage detected (diagnostic only, not ABI proof)')
        except (ValueError, OSError, subprocess.CalledProcessError) as error:
            print(f'{path}: {error}', file=sys.stderr)
            failed = True
    return int(failed)


if __name__ == '__main__':
    sys.exit(main())
