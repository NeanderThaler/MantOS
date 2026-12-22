#!/usr/bin/env python3
"""Generate the desktop's wallpaper and logo tables from their design values.

Usage: python3 tools/make_desktop_assets.py

Reads mantis.txt and tagline.txt in programs/desktop/assets and writes:
  ridges.dat  three rows of 1920 tree heights, one byte each
  stars.dat   records of x:u16, y:u16, size:u8, color:u8
  logo.dat    rectangles of x:u16, y:u16, width:u16, height:u16
  mark.dat    the same, for the taskbar icon
All numbers are little-endian. The desktop never loads or scales images.
"""

import math
from pathlib import Path
import struct

ASSETS = Path(__file__).resolve().parents[1] / "programs" / "desktop" / "assets"
WIDTH = 1920
GROUND = 1024
RIDGE_BASE = 780
STAR_CROSS = 0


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


def make_ridge(random, layer):
    def ground(x):
        return 912 + 46 * layer + 46 * math.sin(x / 313 + layer) + 26 * math.cos(x / 113 + layer)

    heights = [ground(x) for x in range(WIDTH)]
    x = 0.0
    while x < WIDTH:
        height = (22 + 20 * layer) * (random.next() + 0.5)
        half = height * 0.24
        column = max(0, math.floor(x - half))
        while column <= x + half and column < WIDTH:
            distance = min(1.0, abs(column - x) / half)
            rise = (1 - distance) ** 1.25 * height
            if distance > 0.1:
                rise += (random.next() - 0.5) * height * 0.13
            heights[column] = min(heights[column], ground(x) - rise)
            column += 1
        x += 7 + layer * 5 + random.next() * 6
    return bytes(min(GROUND, max(RIDGE_BASE, round(y))) - RIDGE_BASE for y in heights)


def curve(*points, steps=48):
    """Flatten a quadratic or cubic Bezier curve."""
    result = []
    for step in range(steps + 1):
        level, t = list(points), step / steps
        while len(level) > 1:
            level = [
                (a[0] + (b[0] - a[0]) * t, a[1] + (b[1] - a[1]) * t)
                for a, b in zip(level, level[1:])
            ]
        result.append(level[0])
    return result


def arc(cx, cy, rx, ry, start=0.0, end=2 * math.pi, steps=96):
    return [
        (cx + rx * math.cos(start + (end - start) * i / steps),
         cy + ry * math.sin(start + (end - start) * i / steps))
        for i in range(steps + 1)
    ]


def polygon(points):
    def inside(x, y):
        result = False
        for (ax, ay), (bx, by) in zip(points, points[1:] + points[:1]):
            if (ay > y) != (by > y) and x < (bx - ax) * (y - ay) / (by - ay) + ax:
                result = not result
        return result
    return inside


def rectangle(x, y, width, height):
    return lambda px, py: x <= px < x + width and y <= py < y + height


def stroke(points, width, round_caps=False):
    points = [point for index, point in enumerate(points) if index == 0 or point != points[index - 1]]
    radius = (width / 2) ** 2
    closed = math.dist(points[0], points[-1]) < 1e-6

    def behind(end, neighbor, x, y):
        """Whether a pixel lies past a straight-cut end of the line."""
        (ax, ay), (bx, by) = end, neighbor
        return ((x - ax) ** 2 + (y - ay) ** 2 <= radius
                and (x - ax) * (bx - ax) + (y - ay) * (by - ay) < 0)

    def inside(x, y):
        if not (round_caps or closed) and (
            behind(points[0], points[1], x, y) or behind(points[-1], points[-2], x, y)
        ):
            return False
        for (ax, ay), (bx, by) in zip(points, points[1:]):
            dx, dy = bx - ax, by - ay
            t = min(1.0, max(0.0, ((x - ax) * dx + (y - ay) * dy) / (dx * dx + dy * dy)))
            if (x - ax - dx * t) ** 2 + (y - ay - dy * t) ** 2 <= radius:
                return True
        return False
    return inside


def trace(width, height, covered):
    """Cover the drawn pixels with rectangles, joining equal runs of rows."""
    done, open_runs = [], {}
    for y in range(height):
        runs, x = {}, 0
        while x < width:
            if not covered(x, y):
                x += 1
                continue
            start = x
            while x < width and covered(x, y):
                x += 1
            run = open_runs.get((start, x))
            if run is None:
                run = [start, y, x - start, 0]
                done.append(run)
            run[3] += 1
            runs[(start, x)] = run
        open_runs = runs
    return done


def trace_shapes(width, height, shapes):
    return trace(width, height, lambda x, y: any(shape(x + 0.5, y + 0.5) for shape in shapes))


def make_wordmark():
    line = 22
    mant = [
        rectangle(0, 2, 23, 132), rectangle(97, 2, 23, 132),
        polygon([(0, 2), (25, 2), (60, 68), (95, 2), (120, 2), (120, 10), (69, 102), (51, 102), (0, 10)]),
        stroke(arc(186, 86, 36, 37), line), rectangle(211, 40, 22, 94),
        rectangle(255, 40, 22, 94),
        stroke([(266, 134), (266, 84), *arc(301, 84, 35, 35, math.pi, 2 * math.pi), (336, 134)], line),
        rectangle(360, 40, 66, 19),
        stroke([(388, 12), *curve((388, 100), (388, 123), (410, 123)), (426, 123)], line),
    ]
    os_letters = [
        stroke(arc(503, 68, 50, 56), line),
        stroke([
            *curve((666, 32), (652, 4), (592, 6), (592, 40)),
            *curve((592, 40), (592, 76), (670, 58), (670, 97)),
            *curve((670, 97), (670, 133), (600, 133), (585, 102)),
        ], line),
    ]
    return trace_shapes(720, 140, mant), trace_shapes(720, 140, os_letters)


def make_mark():
    def scaled(points):
        return [(x * 0.94, y * 0.94) for x, y in points]

    eyes = [
        [(5, 12), *curve((5, 12), (0, 24), (15, 25)), (13, 18)],
        [(35, 12), *curve((35, 12), (40, 24), (25, 25)), (27, 18)],
    ]
    lines = [
        curve((17, 14), (13, 6), (4, 2)), curve((23, 14), (27, 6), (36, 2)),
        [(6, 13), (20, 16), (34, 13), (32, 25), (20, 36), (8, 25), (6, 13)],
        [(17, 27), (20, 30), (23, 27)],
        *([*eye, eye[0]] for eye in eyes),
    ]
    shapes = [stroke(scaled(points), 2.4 * 0.94, round_caps=True) for points in lines]
    shapes += [polygon(scaled(eye)) for eye in eyes]
    return trace_shapes(38, 38, shapes)


def pack_rectangles(rectangles):
    return b"".join(struct.pack("<4H", *rectangle) for rectangle in rectangles)


def main():
    random = Random(42)
    stars = make_stars(random)
    ridges = b"".join(make_ridge(random, layer) for layer in range(3))
    white, green = make_wordmark()
    bitmap = (ASSETS / "tagline.txt").read_text(encoding="ascii").splitlines()
    tagline = trace(max(map(len, bitmap)), len(bitmap),
                    lambda x, y: x < len(bitmap[y]) and bitmap[y][x] == "#")
    outputs = {
        "ridges.dat": ridges,
        "stars.dat": b"".join(struct.pack("<HHBB", *star) for star in stars),
        # The three parts have different colors, so each starts with its length.
        "logo.dat": b"".join(struct.pack("<H", len(part)) + pack_rectangles(part)
                             for part in (white, green, tagline)),
        "mark.dat": pack_rectangles(make_mark()),
    }
    for name, data in outputs.items():
        (ASSETS / name).write_bytes(data)
        print(f"{name}: {len(data)} bytes")


if __name__ == "__main__":
    main()