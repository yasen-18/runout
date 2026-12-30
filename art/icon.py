"""Draws our icon, a lamp-lit record with a brass arm: python art/icon.py -> assets/runout.ico"""
import math
from pathlib import Path

from PIL import Image, ImageChops, ImageDraw, ImageFilter

ROOT = Path(__file__).resolve().parent.parent
S = 1024


def disc(d, r, fill, c=(S * 0.47, S * 0.53)):
    d.ellipse((c[0] - r, c[1] - r, c[0] + r, c[1] + r), fill=fill)


def draw(small):
    """`small` leaves out the grooves and makes the arm and label bolder."""
    ground = Image.new("RGB", (S, S))
    px = ground.load()
    for y in range(S):
        for x in range(S):
            t = min(1, math.hypot(x - S * 0.92, y - S * 0.06) / (S * 1.15)) ** 0.8
            px[x, y] = tuple(round(a + (b - a) * t) for a, b in zip((255, 176, 92), (74, 24, 10)))
    shadow = Image.new("L", (S, S))
    disc(ImageDraw.Draw(shadow), S * 0.385, 190, (S * 0.45, S * 0.57))
    ground.paste((25, 6, 2), mask=shadow.filter(ImageFilter.GaussianBlur(S * 0.03)))
    d = ImageDraw.Draw(ground)
    disc(d, S * 0.385, (20, 14, 13))
    if not small:
        for i in range(9):
            disc(d, S * (0.36 - i * 0.022), (40, 30, 27) if i % 2 == 0 else (20, 14, 13))
    # Light on the grooves: two opposite wedges, as on a real record.
    shine = Image.new("L", (S, S))
    sd = ImageDraw.Draw(shine)
    box = (S * 0.09, S * 0.15, S * 0.85, S * 0.91)
    for start in (-62, 118):
        sd.pieslice(box, start, start + 34, fill=95)
    ring = Image.new("L", (S, S))
    disc(ImageDraw.Draw(ring), S * 0.38, 255)
    ground.paste((255, 190, 120), mask=ImageChops.multiply(shine.filter(ImageFilter.GaussianBlur(S * 0.03)), ring))
    disc(d, S * (0.165 if small else 0.15), (236, 122, 44))
    if not small:
        disc(d, S * 0.105, (246, 150, 66))
    disc(d, S * (0.035 if small else 0.022), (30, 12, 8))
    w = round(S * (0.06 if small else 0.036))
    points = [(S * 0.86, S * 0.17), (S * 0.80, S * 0.56), (S * 0.65, S * 0.72)]
    d.line(points, fill=(255, 218, 160), width=w, joint="curve")
    for p, r in zip(points, (0.075, w / S / 2, 0.045)):
        disc(d, S * r, (255, 218, 160), p)
    disc(d, S * 0.035, (120, 58, 24), points[0])
    mask = Image.new("L", (S, S))
    ImageDraw.Draw(mask).rounded_rectangle((S * 0.03, S * 0.03, S * 0.97, S * 0.97), S * 0.21, fill=255)
    ground.putalpha(mask)
    return ground


large, small = draw(False), draw(True)
sizes = [256, 128, 64, 48, 40, 32, 24, 20, 16]
images = [(large if n > 40 else small).resize((n, n), Image.LANCZOS) for n in sizes]
images[0].save(ROOT / "assets/runout.ico", sizes=[(n, n) for n in sizes], append_images=images[1:])
sheet = Image.new("RGB", (620, 280), (243, 243, 243))
sheet.paste((32, 32, 32), (420, 0, 620, 280))
sheet.paste(images[0], (12, 12), images[0])
for x in (290, 440):
    y = 12
    for i in (2, 3, 5, 8):
        sheet.paste(images[i], (x, y), images[i])
        y += sizes[i] + 12
sheet.save(ROOT / "target/art/icon-sheet.png")
