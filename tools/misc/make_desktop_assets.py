#!/usr/bin/env python3
"""Generate the desktop's logo tables from their design values.

Usage: python3 tools/misc/make_desktop_assets.py

Reads tagline.txt in programs/desktop/assets and writes:
  logo.dat    rectangles of x:u16, y:u16, width:u16, height:u16
  mark.dat    the same, for the taskbar icon
  icons.dat   smooth icons as coverage, one byte per pixel
All numbers are little-endian. For the wallpapers, see make_wallpapers.py.
"""

import math
from pathlib import Path
import struct

ASSETS = Path(__file__).resolve().parents[2] / "programs" / "desktop" / "assets"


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


def rounded_path(left, top, right, bottom, radius):
    corners = [(right - radius, top + radius, -math.pi / 2), (right - radius, bottom - radius, 0.0),
               (left + radius, bottom - radius, math.pi / 2), (left + radius, top + radius, math.pi)]
    points = [point for cx, cy, start in corners
              for point in arc(cx, cy, radius, radius, start, start + math.pi / 2, steps=12)]
    return points + points[:1]


def coverage(width, height, shapes, unit, samples=4):
    """How much of each pixel the shapes cover, from 0 to 255; `unit` is the size
    of a pixel in the units of the shapes."""
    offsets = [(i + 0.5) / samples for i in range(samples)]
    result = bytearray()
    for y in range(height):
        for x in range(width):
            hits = sum(any(shape((x + dx) * unit, (y + dy) * unit) for shape in shapes)
                       for dy in offsets for dx in offsets)
            result.append(hits * 255 // (samples * samples))
    return bytes(result)


def mark_shapes():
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
    return shapes


def make_mark():
    return trace_shapes(38, 38, mark_shapes())


def make_icons():
    """Smooth icons for screens with two pixels per program pixel, in the order
    programs/desktop/src/icons.rs expects."""
    def lines(width, *paths):
        return [stroke(path, width, round_caps=True) for path in paths]

    def dot(x, y, radius):
        return polygon(arc(x, y, radius, radius, steps=24))

    # On a grid of 24 units.
    line = 2.0
    terminal = lines(line, rounded_path(1.2, 3, 22.8, 21, 3),
                     [(6, 8), (10, 12), (6, 16)], [(12.5, 16), (18, 16)])
    calculator = lines(line, rounded_path(4, 1.2, 20, 22.8, 3))
    calculator += [polygon(rounded_path(7, 4.5, 17, 8.5, 1))]
    calculator += [dot(x, y, 1.3) for y in (12, 15.5, 19) for x in (8.4, 12, 15.6)]
    notepad = lines(line, rounded_path(4, 1.2, 20, 22.8, 3),
                    [(8, 7), (16, 7)], [(8, 12), (16, 12)], [(8, 17), (13, 17)])
    wifi = lines(2.4, *(arc(12, 19.5, r, r, -math.pi * 0.75, -math.pi * 0.25)
                        for r in (15, 9.5, 4.5)))
    wifi += [dot(12, 19.5, 1.8)]
    data = b"".join(coverage(size, size, shapes, 24 / size)
                    for shapes in (terminal, calculator, notepad, wifi) for size in (32, 48))
    # The cross of a window, 12x12 program pixels, and the mark of the taskbar.
    data += coverage(24, 24, lines(1.6, [(1, 1), (11, 11)], [(11, 1), (1, 11)]), 0.5)
    data += coverage(76, 76, mark_shapes(), 0.5)
    # A battery of 35x18 program pixels: its case, a bolt, and the rim that sets
    # the bolt off from the filling.
    case = [stroke(rounded_path(1, 1, 31, 17, 3.5), 2), polygon(rounded_path(31, 5, 35, 13, 1.5))]
    bolt = [(18.5, 1.5), (10.5, 10), (15, 10), (13.5, 16.5), (21.5, 8), (17, 8)]
    data += coverage(70, 36, case, 0.5)
    data += coverage(70, 36, [polygon(bolt)], 0.5)
    data += coverage(70, 36, [polygon(bolt), stroke(bolt + bolt[:1], 3, round_caps=True)], 0.5)
    folder = lines(1.8, [(2, 7), (10, 7), (12, 5), (22, 5), (22, 20), (2, 20), (2, 7)])
    data += b"".join(coverage(size, size, folder, 24 / size) for size in (32, 48))
    task_manager = lines(1.8, rounded_path(2, 2, 22, 22, 2))
    task_manager += [polygon(rounded_path(x, y, x + 4, y + 4, 0.5)) for y in (7, 12, 17) for x in (5,)]
    task_manager += [polygon(rounded_path(11, y, 19, y + 2, 0.5)) for y in (7, 12, 17)]
    data += b"".join(coverage(size, size, task_manager, 24 / size) for size in (32, 48))
    control_panel = lines(1.8, [(3, 6), (21, 6)], [(3, 12), (21, 12)], [(3, 18), (21, 18)])
    control_panel += [polygon(rounded_path(x, y, x + 4, y + 4, 0.5))
                      for x, y in ((7, 4), (13, 10), (9, 16))]
    data += b"".join(coverage(size, size, control_panel, 24 / size) for size in (32, 48))
    return data


def pack_rectangles(rectangles):
    return b"".join(struct.pack("<4H", *rectangle) for rectangle in rectangles)


def main():
    white, green = make_wordmark()
    bitmap = (ASSETS / "tagline.txt").read_text(encoding="ascii").splitlines()
    tagline = trace(max(map(len, bitmap)), len(bitmap),
                    lambda x, y: x < len(bitmap[y]) and bitmap[y][x] == "#")
    outputs = {
        # The three parts have different colors, so each starts with its length.
        "logo.dat": b"".join(struct.pack("<H", len(part)) + pack_rectangles(part)
                             for part in (white, green, tagline)),
        "mark.dat": pack_rectangles(make_mark()),
        "icons.dat": make_icons(),
    }
    for name, data in outputs.items():
        (ASSETS / name).write_bytes(data)
        print(f"{name}: {len(data)} bytes")


if __name__ == "__main__":
    main()