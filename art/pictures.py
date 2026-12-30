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


def wallpapers(w, h):
    """A calm, a busy and a bright picture to try the things on."""
    ys, xs = np.mgrid[0:h, 0:w]
    return [
        np.stack([0.10 + 0.25 * ys / h, 0.2 + 0.3 * ys / h, 0.38 + 0.25 * xs / w], axis=-1),
        np.stack([0.5 + 0.3 * np.sin(xs / w * 40), 0.55 + 0.25 * np.sin(ys / h * 30), 0.5 + 0.2 * np.sin((xs + ys) / w * 25)], axis=-1),
        np.full((h, w, 3), 0.93),
    ]


def without_background(assets, art):
    """The things alone, colour already multiplied by alpha, as the app puts them out."""
    colour = np.asarray(draw_scene(assets, art)) / 255
    cut = np.asarray(Image.open(assets / "cutout.png")) / 255
    things, shadow = cut[..., :1], cut[..., 1:2]
    pixels = np.dstack([colour * things, things + (1 - things) * shadow])
    return Image.frombytes("RGBa", (cut.shape[1], cut.shape[0]), np.rint(pixels * 255).astype(np.uint8).tobytes())


def put_on(wall, things, size=1.0):
    """`things` at `size`, standing in the middle of the lower edge, over `wall`."""
    h, w = wall.shape[:2]
    small = np.asarray(things.resize((round(w * size), round(h * size)), Image.LANCZOS)) / 255
    top, left = h - small.shape[0], (w - small.shape[1]) // 2
    shown = wall.copy()
    part = shown[top:, left:left + small.shape[1]]
    part[...] = small[..., :3] + part * (1 - small[..., 3:])
    return Image.fromarray(np.rint(np.clip(shown, 0, 1) * 255).astype(np.uint8))


def cutout(assets, out):
    """The things alone, at full size and at 60%, on each wallpaper."""
    things = without_background(assets, invented())
    sheet = Image.new("RGB", (1920, 720))
    for column, wall in enumerate(wallpapers(640, 360)):
        for row, size in enumerate((1.0, 0.6)):
            sheet.paste(put_on(wall, things, size), (column * 640, row * 360))
    sheet.save(out)


def overview(out):
    """Evening on top, day below, then the turntable, and two scenes without their background."""
    art, gap, width = invented(), 6, 636
    height = width * 9 // 16
    pictures = [draw_scene(ASSETS / folder, art).resize((width, height), Image.LANCZOS) for folder in FOLDERS]
    calm, _, bright = wallpapers(width, height)
    pictures.append(put_on(calm, without_background(ASSETS / "turntable", art), 0.8))
    pictures.append(put_on(bright, without_background(ASSETS / "day/wide", art)))
    sheet = Image.new("RGB", (1920, 3 * height + 2 * gap), "#111")
    for i, picture in enumerate(pictures):
        sheet.paste(picture, (i % 3 * (width + gap), i // 3 * (height + gap)))
    sheet.save(out)


if __name__ == "__main__":
    kind, where = sys.argv[1], Path(sys.argv[2])
    if kind == "thumb":
        thumb(where)
    elif kind == "cutout":
        cutout(where, sys.argv[3])
    else:
        overview(where)
