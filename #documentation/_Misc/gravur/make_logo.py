#!/usr/bin/env python3
"""Draw the MantOS wordmark from the curves of tools/misc/make_desktop_assets.py.

Usage: python make_logo.py [output.png]

Writes logo.png, black on transparent, with SCALE pixels per unit of the design.
make_engraving.py reads it; run this only after the design of the logo changed,
as it takes a few minutes.
"""

from multiprocessing import Pool
from pathlib import Path
import sys

from PIL import Image

HERE = Path(__file__).resolve().parent
sys.dont_write_bytecode = True
sys.path.insert(0, str(HERE.parents[2] / "tools/misc"))
import make_desktop_assets as assets

WIDTH, HEIGHT, SCALE = 720, 140, 5


def wordmark_shapes():
    parts = []
    original = assets.trace_shapes
    assets.trace_shapes = lambda width, height, shapes: parts.extend(shapes) or []
    try:
        assets.make_wordmark()
    finally:
        assets.trace_shapes = original
    return parts


SHAPES = wordmark_shapes()


def corner_row(y):
    """The shapes that cover each corner of the design's units, as bits."""
    return [sum(1 << index for index, shape in enumerate(SHAPES) if shape(x, y)) for x in range(WIDTH + 1)]


def draw_row(job):
    """One row of units, from the corners around it; only units near an edge need
    a look at each pixel, and only at the shapes close to them."""
    y, corners = job
    rows = [bytearray() for _ in range(SCALE)]
    for x in range(WIDTH):
        around = [bits for row in corners for bits in row[max(0, x - 1):x + 3]]
        if all(around) or not any(around):
            for row in rows:
                row += (b"\xff" if around[0] else b"\0") * SCALE
            continue
        near = [shape for index, shape in enumerate(SHAPES) if any(bits >> index & 1 for bits in around)]
        for part, row in enumerate(rows):
            row += bytes(255 if any(shape(x + (step + 0.5) / SCALE, y + (part + 0.5) / SCALE)
                                    for shape in near) else 0 for step in range(SCALE))
    return b"".join(rows)


def main():
    output = Path(sys.argv[1]) if len(sys.argv) > 1 else HERE / "logo.png"
    with Pool() as pool:
        corners = pool.map(corner_row, range(HEIGHT + 1), chunksize=4)
        rows = pool.map(draw_row, [(y, corners[max(0, y - 1):y + 3]) for y in range(HEIGHT)], chunksize=2)
    ink = Image.frombytes("L", (WIDTH * SCALE, HEIGHT * SCALE), b"".join(rows))
    ink = ink.crop(ink.getbbox())
    image = Image.new("LA", ink.size, (0, 0))
    image.putalpha(ink)
    image.save(output)
    print(output, image.size)


if __name__ == "__main__":
    main()
