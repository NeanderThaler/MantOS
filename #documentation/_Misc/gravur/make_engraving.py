#!/usr/bin/env python3
"""Make the laser engraving of MantOS: A4 landscape, 300 dpi, black on transparent.

Usage: pip install -r requirements.txt
       python make_engraving.py [output.png]

Combines the wordmark (logo.png, see make_logo.py), the mantis (mantis.txt of the
desktop, in Consolas), a QR code and the forest of the wallpapers. Every pixel is
either black or transparent; tones come from hatching and from the font's weight.
mantis_light.py lists the characters of the rear limbs, which are drawn thin.
Needs the fonts consola.ttf and consolab.ttf, which come with Windows.
"""

from pathlib import Path
import sys

from PIL import Image, ImageChops, ImageDraw, ImageFilter, ImageFont, ImageOps
import segno
import zxingcpp

HERE = Path(__file__).resolve().parent
sys.dont_write_bytecode = True
sys.path.insert(0, str(HERE.parents[2] / "tools/misc"))
import make_wallpapers as wall
from mantis_light import LIGHT, LINES

URL, LABEL = "https://www.mant-os.de", "www.mant-os.de"
FONTS = Path("C:/Windows/Fonts")
WIDTH, HEIGHT, DPI = 3508, 2480, 300
MARGIN = 236                    # 2 cm; the forest ignores it
LOGO_WIDTH, LOGO_TOP = 1130, 690
QR_MODULE, QR_GAP, QR_PADDING = 16, 175, 62
CELL, FONT_SIZE = (22, 37), 37  # of the mantis
GROUND = 2228                   # the wallpaper's ground, in rows of the page
DROP = [0, 90, 200]             # nearer ridges sit lower, which fills the page down
HATCHING = [(2, 9), (4, 8), (1, 1)]  # black rows per period, from the far ridge to the near one


def threshold(image, level):
    return image.point(lambda value: 255 if value >= level else 0)


def make_logo():
    """The wordmark with "Mant" hatched to a dark grey and "OS" solid."""
    logo = Image.open(HERE / "logo.png").getchannel("A")
    size = (LOGO_WIDTH, round(logo.height * (LOGO_WIDTH / logo.width)))
    logo = threshold(logo.resize(size, Image.BOX), 110)
    gaps = [x for x in range(logo.width) if logo.crop((x, 0, x + 1, logo.height)).getbbox() is None]
    split = min(gaps, key=lambda x: abs(x - logo.width * 0.645))
    stripes = Image.new("L", logo.size, 0)
    pixels = stripes.load()
    for x in range(split):
        for y in range(logo.height):
            if (x + y) % 14 < 4:
                pixels[x, y] = 255
    # Keep an outline of 5 pixels. The border gives letters at the edge one too.
    border = 8
    inner = ImageOps.expand(logo, border, 0).filter(ImageFilter.MinFilter(11))
    inner = inner.crop((border, border, border + logo.width, border + logo.height))
    return ImageChops.subtract(logo, ImageChops.multiply(inner, stripes))


def make_mantis(samples=4):
    """The mantis as text, bold in front and thin behind."""
    bold, thin = (ImageFont.truetype(str(FONTS / name), FONT_SIZE * samples)
                  for name in ("consolab.ttf", "consola.ttf"))
    width, height = CELL[0] * samples, CELL[1] * samples
    image = Image.new("L", ((max(map(len, LINES)) + 2) * width, (len(LINES) + 2) * height), 0)
    draw = ImageDraw.Draw(image)
    for row, line in enumerate(LINES):
        for column, character in enumerate(line):
            if character != " ":
                light = (column, row) in LIGHT
                draw.text(((column + 1.5) * width, (row + 1.75) * height), character, fill=255,
                          font=thin if light else bold, anchor="ms", stroke_width=0 if light else 1)
    image = threshold(image.resize((image.width // samples, image.height // samples), Image.BOX), 118)
    return image.crop(image.getbbox())


def make_ridges():
    """The top row of the three ridges per column: the forest of the wallpapers."""
    scale = WIDTH / wall.WIDTH
    random = wall.Random(42)
    wall.make_stars(random)     # takes the same random numbers as the wallpaper does
    design_ground, lowest = wall.GROUND, 1200
    wall.GROUND = lowest        # or the ridges are cut flat at the wallpaper's ground
    try:
        ridges = [wall.make_ridge(random, layer, WIDTH, 0, scale) for layer in range(3)]
    finally:
        wall.GROUND = design_ground
    shift = GROUND + round((lowest - design_ground) * scale)
    return [[y + shift + drop for y in ridge] for ridge, drop in zip(ridges, DROP)]


def draw_forest(page, ridges):
    pixels = page.load()
    for ridge, (dark, period) in zip(ridges, HATCHING):
        for x, edge in enumerate(ridge):
            for y in range(edge - 6, HEIGHT):
                # A white seam, the outline, then the hatching.
                black = y >= edge and (y < edge + 3 or y % period < dark)
                pixels[x, y] = 255 if black else 0


def place_mantis(page, mantis, ridges):
    """Stand the mantis on the forest, as low as possible without touching it."""
    left, top = WIDTH - MARGIN - mantis.width, HEIGHT
    for x in range(mantis.width):
        box = mantis.crop((x, 0, x + 1, mantis.height)).getbbox()
        if box:
            top = min(top, min(ridge[left + x] for ridge in ridges) - 14 - (box[3] - 1))
    page.paste(mantis, (left, top))


def draw_qr_code(page, center, top):
    """The QR code in a frame, with the address set into the frame's lower edge."""
    rows = [bytes(255 if value else 0 for value in row)
            for row in segno.make(URL, error="q", micro=False).matrix]
    code = Image.frombytes("L", (len(rows), len(rows)), b"".join(rows))
    code = code.resize((len(rows) * QR_MODULE,) * 2, Image.NEAREST)
    page.paste(code, (center - code.width // 2, top))
    draw = ImageDraw.Draw(page)
    reach, bottom = code.width // 2 + QR_PADDING, top + code.height + QR_PADDING
    draw.rounded_rectangle([center - reach, top - QR_PADDING, center + reach, bottom],
                           radius=36, outline=255, width=9)
    font, size = wall.FONT.read_bytes(), 4
    width = len(LABEL) * 8 * size
    left, top = center - width // 2, bottom - 4 - 8 * size
    draw.rectangle([left - 24, top, left + width + 23, top + 16 * size - 1], fill=0)
    for index, character in enumerate(LABEL):
        for row, bits in enumerate(font[(ord(character) - 32) * 16:][:16]):
            for column in range(8):
                if bits & 0x80 >> column:
                    x, y = left + (index * 8 + column) * size, top + row * size
                    draw.rectangle([x, y, x + size - 1, y + size - 1], fill=255)


def main():
    output = Path(sys.argv[1]) if len(sys.argv) > 1 else HERE / "mantos-a4-quer-12.png"
    page = Image.new("L", (WIDTH, HEIGHT), 0)
    ridges = make_ridges()
    place_mantis(page, make_mantis(), ridges)
    logo = make_logo()
    page.paste(logo, (MARGIN, LOGO_TOP))
    draw_qr_code(page, MARGIN + logo.width // 2, LOGO_TOP + logo.height + QR_GAP)
    draw_forest(page, ridges)

    image = page.point(lambda value: 1 if value else 0).convert("P")
    image.putpalette([255, 255, 255, 0, 0, 0])
    image.save(output, dpi=(DPI, DPI), transparency=0)
    codes = [code.text for code in zxingcpp.read_barcodes(ImageChops.invert(page))]
    if codes != [URL]:
        raise SystemExit(f"The QR code reads as {codes}, not {URL}")
    print(output, image.size, codes[0])


if __name__ == "__main__":
    main()
