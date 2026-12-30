"""Pictures of the finished scenes with invented covers: the thumbnails for the settings window, and an overview.

python art/pictures.py thumb ASSET_DIR
python art/pictures.py cutout ASSET_DIR OUT_PNG
python art/pictures.py overview OUT_PNG
"""
import sys
from pathlib import Path

import numpy as np
from PIL import Image, ImageDraw

from files import STAND_LIGHT, Room

ASSETS = Path(__file__).resolve().parent.parent / "assets"
FOLDERS = ("evening/wide", "evening/mid", "evening/close", "day/wide", "day/mid", "day/close", "turntable")
SIZE = 768


def flat(ground, *shapes):
    """A cover of plain shapes. Each shape is (kind, colour, numbers in 0..1)."""
    image = Image.new("RGB", (SIZE * 2, SIZE * 2), ground)
    draw = ImageDraw.Draw(image)
    for kind, colour, numbers in shapes:
        points = [n * SIZE * 2 for n in numbers]
        if kind == "circle":
            x, y, r = points
            draw.ellipse((x - r, y - r, x + r, y + r), fill=colour)
        else:
            draw.polygon(points, fill=colour)
    image = image.resize((SIZE, SIZE), Image.LANCZOS)
    return linear(np.asarray(image) / 255)


def linear(display):
    """Linear light of the colours a display shows, with ink that is never quite black, as in room.wgsl."""
    light = np.where(display <= 0.04045, display / 12.92, ((display + 0.055) / 1.055) ** 2.4)
    return light * 0.97 + 0.012


def wave(top, swing, turns):
    xs = np.linspace(0, 1, 60)
    line = [n for x in xs for n in (x, top + swing * np.sin(x * turns * np.pi))]
    return line + [1, 1, 0, 1]


def invented():
    now = flat("#1f4a52", ("circle", "#eda54f", (0.6, 0.4, 0.25)), ("area", "#efe5cc", wave(0.7, 0.04, 3)))
    covers = [
        flat("#8d2b22", ("area", "#ecd3a4", (0.95, 0, 1, 0, 1, 1, 0.42, 1)), ("circle", "#221c24", (0.3, 0.3, 0.14))),
        flat("#ddd2b8", ("area", "#2f5f55", (0, 0.5, 0.5, 0.2, 1, 0.5, 1, 1, 0, 1)), ("circle", "#cf6a3c", (0.72, 0.2, 0.09))),
        flat("#4c6f9c", ("circle", "#f1ead9", (0.45, 0.55, 0.3)), ("circle", "#4c6f9c", (0.55, 0.5, 0.24))),
        flat("#d99a35", ("area", "#5b2a24", (0, 0, 0.4, 0, 0, 0.6)), ("area", "#f3e2b4", wave(0.8, 0.05, 2))),
        flat("#5c3a66", ("circle", "#e4959a", (0.5, 0.5, 0.33)), ("area", "#f7e7c8", (0, 0.72, 1, 0.6, 1, 0.68, 0, 0.8))),
    ]
    hills = flat("#b9cbb2", ("circle", "#f3dc9a", (0.7, 0.55, 0.07)), ("area", "#86a582", wave(0.62, 0.05, 2)),
                 ("area", "#5a7f5e", wave(0.74, 0.05, 3)), ("area", "#34563f", wave(0.87, 0.04, 1.6)))
    return {"cover": now, "label": now, "picture": hills, **{f"recent{i}": c for i, c in enumerate(covers)}}


def glow(room):
    """The light the app adds around a glowing bulb."""
    if "bulb" not in room.scene:
        return 0
    x, y = room.scene["bulb"]["centre"]
    ys, xs = np.mgrid[0:room.height, 0:room.width]
    d = ((xs + 0.5 - x * room.width) ** 2 + (ys + 0.5 - y * room.height) ** 2) / (room.scene["bulb"]["radius"] * room.height) ** 2
    light = 0.35 * np.exp(-d / 1.8) + 0.085 * np.exp(-d / 10) + 0.018 * np.exp(-d / 70)
    return light[..., None] * np.array([1, 0.42, 0.13]) * 2 ** room.scene["exposure"]


def draw_scene(assets, art):
    room = Room(assets)
    evening = "strip" in room.scene["layers"]
    stand = room.scene.get("stand_light", STAND_LIGHT if evening else 1)
    stand = stand if isinstance(stand, (list, tuple)) else [stand] * 3
    shown = room.display(room.light() * room.with_art(art, stand) + glow(room))
    return Image.fromarray(np.rint(shown * 255).astype(np.uint8))


def thumb(assets):
    image = draw_scene(assets, invented())
    side = (image.width - image.height * 1.6) / 2
    image.resize((480, 300), Image.LANCZOS, box=(side, 0, image.width - side, image.height)).save(assets / "thumb.png", optimize=True)


def cutout(assets, out):
    """The things alone, at full size and at 60%, over a plain, a busy and a bright wallpaper of our own."""
    image = draw_scene(assets, invented())
    cut = np.asarray(Image.open(assets / "cutout.png")).astype(np.float32) / 255
    h, w = image.height, image.width
    ys, xs = np.mgrid[0:h, 0:w]
    walls = [
        np.stack([0.10 + 0.25 * ys / h, 0.2 + 0.3 * ys / h, 0.38 + 0.25 * xs / w], axis=-1),
        np.stack([0.5 + 0.3 * np.sin(xs / w * 40), 0.55 + 0.25 * np.sin(ys / h * 30), 0.5 + 0.2 * np.sin((xs + ys) / w * 25)], axis=-1),
        np.full((h, w, 3), 0.93),
    ]
    colour = np.asarray(image) / 255 * cut[..., :1]
    alpha = cut[..., 0] + (1 - cut[..., 0]) * cut[..., 1]
    premultiplied = Image.frombytes("RGBa", (w, h), np.rint(np.dstack([colour, alpha]) * 255).astype(np.uint8).tobytes())
    sheet = Image.new("RGB", (1920, 720))
    for row, size in enumerate((1.0, 0.6)):
        for column, wall in enumerate(walls):
            layer = np.zeros((h, w, 4))
            small = np.asarray(premultiplied.resize((int(w * size), int(h * size)), Image.LANCZOS)) / 255
            left = (w - small.shape[1]) // 2
            layer[h - small.shape[0]:, left:left + small.shape[1]] = small
            over = layer[..., :3] + wall * (1 - layer[..., 3:])
            tile = Image.fromarray(np.rint(np.clip(over, 0, 1) * 255).astype(np.uint8)).resize((640, 360), Image.LANCZOS)
            sheet.paste(tile, (column * 640, row * 360))
    sheet.save(out)


def overview(out):
    """Evening on top, day below, the turntable and three cutouts in the last row."""
    art, gap, width = invented(), 6, 636
    height = width * 9 // 16
    sheet = Image.new("RGB", (1920, 3 * height + 2 * gap), "#111")
    for i, folder in enumerate(FOLDERS):
        image = draw_scene(ASSETS / folder, art).resize((width, height), Image.LANCZOS)
        sheet.paste(image, (i % 3 * (width + gap), i // 3 * (height + gap)))
    sheet.save(out)


if __name__ == "__main__":
    kind, where = sys.argv[1], Path(sys.argv[2])
    if kind == "thumb":
        thumb(where)
    elif kind == "cutout":
        cutout(where, sys.argv[3])
    else:
        overview(where)
