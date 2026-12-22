#!/usr/bin/env python3
"""Convert an 8x16 BDF font to the glyph table used by the graphics driver.

Usage: python3 tools/make_font.py spleen-8x16.bdf kernel/shared/assets/spleen-8x16.dat

The table holds 16 bytes per glyph for characters 0x20-0x7f and 0xa0-0xff.
"""

from pathlib import Path
import re
import sys

WIDTH, HEIGHT = 8, 16
CHARACTERS = [*range(0x20, 0x80), *range(0xA0, 0x100)]
GLYPH = re.compile(r"ENCODING (\d+)\n.*?BBX (\d+) (\d+) \S+ \S+\nBITMAP\n(.*?)ENDCHAR", re.DOTALL)


def convert(source):
    glyphs = {}
    for code, width, height, bitmap in GLYPH.findall(source):
        if (int(width), int(height)) != (WIDTH, HEIGHT):
            raise ValueError(f"character {code} is {width}x{height}, not {WIDTH}x{HEIGHT}")
        glyphs[int(code)] = bytes(int(row, 16) for row in bitmap.split())
    blank = bytes(HEIGHT)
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