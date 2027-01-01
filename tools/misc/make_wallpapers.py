#!/usr/bin/env python3
"""Render the desktop background for each supported screen size.

Usage: python3 tools/misc/make_wallpapers.py [WIDTHxHEIGHT ...]

Writes programs/desktop/wallpapers/<width>x<height>.bmp, as 256-color BMP files
with run-length compression. The scene is drawn anew for each size, not resized,
so that the trees and the sky stay sharp. The mantis is text from mantis.txt in
the kernel's font; for sizes other than 1920x1080 it is scaled smoothly.
"""

import math
from pathlib import Path
import struct
import sys

ROOT = Path(__file__).resolve().parents[2]
MANTIS = ROOT / "programs" / "desktop" / "assets" / "mantis.txt"
FONT = ROOT / "kernel" / "shared" / "assets" / "spleen-8x16.dat"
OUTPUT = ROOT / "programs" / "desktop" / "wallpapers"

# Keep this list and SIZES in programs/desktop/src/scene.rs the same.
SIZES = [
    (1024, 768), (1280, 720), (1280, 800), (1280, 1024), (1360, 768), (1440, 900),
    (1600, 900), (1680, 1050), (1920, 1080), (1920, 1200), (2560, 1440), (2560, 1600),
]
# The design is made for 1920x1080. The taskbar covers the rows below GROUND.
WIDTH, GROUND = 1920, 1024
BAR = 56
RIDGE_BASE = 780
STAR_CROSS = 0

SKY_BANDS = 41
SKY_TOP, SKY_BOTTOM = (5, 13, 13), (14, 54, 41)
RIDGES = [(0x11, 0x37, 0x2A), (0x0B, 0x25, 0x1E), (0x06, 0x12, 0x10)]
STARS = [(0x2C, 0x54, 0x44), (0x3F, 0x70, 0x59), (0x5F, 0x9A, 0x78)]
BRIGHT_STAR = (0xA9, 0xDB, 0xA0)
FAINT, MIDDLE, BRIGHT = (0x4A, 0x91, 0x69), (0x5F, 0xB8, 0x7A), (0xB4, 0xEE, 0x77)
MANTIS_AT, MANTIS_CELL = (907, 124), (10, 17)
SHADES = 6


def mix(a, b, amount):
    return tuple(round(x + (y - x) * amount) for x, y in zip(a, b))


SKY = [
    tuple(a + (2 * (b - a) * band + SKY_BANDS) // (2 * SKY_BANDS) for a, b in zip(SKY_TOP, SKY_BOTTOM))
    for band in range(SKY_BANDS)
]
# The rest of the palette holds the soft edges of the mantis against the sky.
PALETTE = [*SKY, *RIDGES, *STARS, BRIGHT_STAR, FAINT, MIDDLE, BRIGHT]
PALETTE += [
    mix(sky, color, shade / (SHADES + 1))
    for color in (FAINT, MIDDLE, BRIGHT)
    for shade in range(1, SHADES + 1)
    for sky in SKY[::4]
]
assert len(PALETTE) <= 256


class Random:
    """The Park-Miller generator, so that the scene is always the same."""

    def __init__(self, seed):
        self.seed = seed

    def next(self):
        self.seed = self.seed * 16807 % 2147483647
        return self.seed / 2147483647


def make_stars(random):
    sizes = [1, 1, 2, 1, 1, 2, 1, 1, 1, 2, 1, 1, 1, 1, 1, 1, 1, 1, 1, STAR_CROSS]
    stars = []
    for index in range(260):
        x = int(random.next() * WIDTH)
        y = int(random.next() * 850)
        color = int(random.next() * 3)
        size = sizes[index % len(sizes)]
        # Keep the bright stars away from the mantis.
        if size != STAR_CROSS or x < 880 or y < 110:
            stars.append((x, y, size, color))
    return stars


def make_ridge(random, layer, width, ground, scale):
    """Like the design at 1920x1080, but drawn with `scale` pixels per unit."""
    def hill(x):
        return 912 + 46 * layer + 46 * math.sin(x / 313 + layer) + 26 * math.cos(x / 113 + layer)

    heights = [hill(column / scale) for column in range(width)]
    x = 0.0
    while x * scale < width:
        height = (22 + 20 * layer) * (random.next() + 0.5)
        half = height * 0.24
        column = max(0, math.floor((x - half) * scale))
        while column <= (x + half) * scale and column < width:
            distance = min(1.0, abs(column / scale - x) / half)
            rise = (1 - distance) ** 1.25 * height
            if distance > 0.1:
                rise += (random.next() - 0.5) * height * 0.13
            heights[column] = min(heights[column], hill(x) - rise)
            column += 1
        x += 7 + layer * 5 + random.next() * 6
    return [round(ground - (GROUND - min(GROUND, max(RIDGE_BASE, y))) * scale) for y in heights]


def mantis_pixels():
    """The lit pixels of the mantis at its design position, with their colors."""
    font = FONT.read_bytes()
    for row, line in enumerate(MANTIS.read_text(encoding="ascii").splitlines()):
        for column, character in enumerate(line):
            if character == " ":
                continue
            color = BRIGHT if character == "@" else FAINT if character in ".:,`'~_-" else MIDDLE
            glyph = font[(ord(character) - 32) * 16:][:16]
            for y, bits in enumerate(glyph):
                for x in range(8):
                    if bits & 0x80 >> x:
                        yield (MANTIS_AT[0] + column * MANTIS_CELL[0] + x,
                               MANTIS_AT[1] + row * MANTIS_CELL[1] + y, color)


def draw_mantis(image, width, ground, scale):
    left, top = width - WIDTH * scale, ground - GROUND * scale
    covered = {}
    for x, y, color in mantis_pixels():
        x0, x1 = left + x * scale, left + (x + 1) * scale
        y0, y1 = top + y * scale, top + (y + 1) * scale
        for row in range(math.floor(y0 + 1e-6), math.ceil(y1 - 1e-6)):
            for column in range(math.floor(x0 + 1e-6), math.ceil(x1 - 1e-6)):
                area = (min(x1, column + 1) - max(x0, column)) * (min(y1, row + 1) - max(y0, row))
                parts = covered.setdefault((column, row), {})
                parts[color] = parts.get(color, 0) + area
    nearest = {}
    for (column, row), parts in covered.items():
        if not (0 <= column < width and 0 <= row < ground):
            continue
        total = sum(parts.values())
        color = tuple(sum(c[i] * a for c, a in parts.items()) / total for i in range(3))
        # Thin lines get lighter when they are scaled down, so strengthen them.
        color = mix(PALETTE[image[row][column]], color, min(1.0, total) ** 0.8)
        if color not in nearest:
            nearest[color] = min(range(len(PALETTE)),
                                 key=lambda i: sum((a - b) ** 2 for a, b in zip(PALETTE[i], color)))
        image[row][column] = nearest[color]


def render(width, height):
    ground = height - BAR
    scale = min(width / WIDTH, ground / GROUND)
    band = -(-ground // SKY_BANDS)
    image = [bytearray([min(y // band, SKY_BANDS - 1)]) * width for y in range(height)]

    def fill(x, y, w, h, color):
        index = PALETTE.index(color)
        for row in range(max(0, y), min(height, y + h)):
            start, end = max(0, x), min(width, x + w)
            image[row][start:end] = bytes([index]) * (end - start)

    random = Random(42)
    for x, y, size, color in make_stars(random):
        x, y = x * width // WIDTH, y * ground // GROUND
        if size != STAR_CROSS:
            fill(x, y, size, size, STARS[color])
        else:
            fill(x - 3, y, 7, 1, STARS[color])
            fill(x, y - 3, 1, 7, STARS[color])
            fill(x - 1, y - 1, 3, 3, BRIGHT_STAR)
    draw_mantis(image, width, ground, scale)
    for layer, color in enumerate(RIDGES):
        index = PALETTE.index(color)
        for x, y in enumerate(make_ridge(random, layer, width, ground, scale)):
            for row in range(y, height):
                image[row][x] = index
    return image


def compress(row):
    """One row in the run-length format of BMP files."""
    runs, x = [], 0
    while x < len(row):
        end = x + 1
        while end < len(row) and end - x < 255 and row[end] == row[x]:
            end += 1
        runs.append((end - x, row[x]))
        x = end
    output, index = bytearray(), 0
    while index < len(runs):
        # Several short runs are smaller as plain bytes, of which there must be 3.
        end, plain = index, bytearray()
        while end < len(runs) and runs[end][0] <= 2 and len(plain) + runs[end][0] <= 255:
            plain += bytes([runs[end][1]]) * runs[end][0]
            end += 1
        if len(plain) >= 3 and len(plain) + 2 < 2 * (end - index):
            output += bytes([0, len(plain)]) + plain + bytes(len(plain) % 2)
            index = end
        else:
            output += bytes(runs[index])
            index += 1
    return bytes(output) + b"\0\0"


def bmp(image):
    data = b"".join(compress(row) for row in reversed(image)) + b"\0\1"
    colors = b"".join(bytes([b, g, r, 0]) for r, g, b in PALETTE)
    offset = 14 + 40 + len(colors)
    return (struct.pack("<2sIHHI", b"BM", offset + len(data), 0, 0, offset)
            + struct.pack("<IiiHHIIiiII", 40, len(image[0]), len(image), 1, 8, 1, len(data),
                          2835, 2835, len(PALETTE), 0)
            + colors + data)


def main():
    sizes = [tuple(map(int, size.split("x"))) for size in sys.argv[1:]] or SIZES
    OUTPUT.mkdir(exist_ok=True)
    for width, height in sizes:
        data = bmp(render(width, height))
        (OUTPUT / f"{width}x{height}.bmp").write_bytes(data)
        print(f"{width}x{height}.bmp: {len(data)} bytes")


if __name__ == "__main__":
    main()
