#!/usr/bin/env python3
"""Convert an 8x16 or 16x32 BDF font to a glyph table of the graphics drivers.

Usage: python3 tools/misc/make_font.py spleen-8x16.bdf kernel/shared/assets/spleen-8x16.dat
       python3 tools/misc/make_font.py spleen-16x32.bdf kernel/shared/assets/spleen-16x32.dat

The table holds the rows of characters 0x20-0x7f and 0xa0-0xff, each row as one
bit per pixel with the left pixel in the highest bit of the first byte.
"""

from pathlib import Path
import re
import sys

SIZES = [(8, 16), (16, 32)]
CHARACTERS = [*range(0x20, 0x80), *range(0xA0, 0x100)]
GLYPH = re.compile(r"ENCODING (\d+)\n.*?BBX (\d+) (\d+) \S+ \S+\nBITMAP\n(.*?)ENDCHAR", re.DOTALL)
BOUNDS = re.compile(r"^FONTBOUNDINGBOX (\d+) (\d+) ", re.MULTILINE)


def convert(source):
    bounds = BOUNDS.search(source)
    size = (int(bounds[1]), int(bounds[2])) if bounds else SIZES[0]
    if size not in SIZES:
        raise ValueError(f"the font is {size[0]}x{size[1]}; only {SIZES} are supported")
    glyphs = {}
    for code, width, height, bitmap in GLYPH.findall(source):
        if (int(width), int(height)) != size:
            raise ValueError(f"character {code} is {width}x{height}, not {size[0]}x{size[1]}")
        glyphs[int(code)] = bytes.fromhex("".join(bitmap.split()))
    blank = bytes(size[0] // 8 * size[1])
    return b"".join(glyphs.get(code, blank) for code in CHARACTERS)


def main():
    if len(sys.argv) != 3:
        print(__doc__, file=sys.stderr)
        return 2
    table = convert(Path(sys.argv[1]).read_text(encoding="utf-8"))
    Path(sys.argv[2]).write_bytes(table)
    print(f"wrote {len(table)} bytes")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())