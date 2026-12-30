"""Turns room.py's output into the files the app loads. Normally started by art/build.py.

blender -b --factory-startup -P pack.py -- RENDER_DIR OUT_DIR
"""
import json
import struct
import sys
import tempfile
import zlib
from pathlib import Path

import bpy
import numpy as np
import OpenImageIO as oiio

argv = sys.argv[sys.argv.index("--") + 1:]
RENDER, OUT = Path(argv[0]).resolve(), Path(argv[1]).resolve()
OUT.mkdir(parents=True, exist_ok=True)
GROUPS = ("left", "lamp", "right", "strip", "ceiling")
LUT_SIZE, LUT_MIN, LUT_MAX = 48, -12.0, 5.0


def read(name):
    """Pixels as float32 RGB, top row first."""
    buffer = oiio.ImageBuf(str(RENDER / f"{name}.exr"))
    if buffer.has_error:
        raise SystemExit(f"{name}: {buffer.geterror()}")
    return buffer.get_pixels(oiio.FLOAT)[..., :3]


def rgb9e5(rgb):
    """Shared-exponent packing, as in the Direct3D and Vulkan specifications."""
    rgb = np.clip(np.nan_to_num(rgb.astype(np.float64)), 0, 65408)
    top = rgb.max(axis=-1)
    exponent = np.maximum(-16, np.floor(np.log2(np.maximum(top, 1e-30)))).astype(np.int32) + 16
    exponent += np.floor(top / np.exp2(exponent - 24.0) + 0.5) == 512
    mantissa = np.floor(rgb / np.exp2(exponent - 24.0)[..., None] + 0.5).astype(np.uint32)
    return mantissa[..., 0] | mantissa[..., 1] << 9 | mantissa[..., 2] << 18 | exponent.astype(np.uint32) << 27


def png(pixels):
    """Plain 8-bit RGBA. Written by hand so that nothing multiplies colour by alpha or adds a profile."""
    h, w, _ = pixels.shape
    here = np.pad(pixels.astype(np.int16), ((1, 0), (1, 0), (0, 0)))
    left, up, corner, here = here[1:, :-1], here[:-1, 1:], here[:-1, :-1], here[1:, 1:]
    guess = left + up - corner
    to_left, to_up, to_corner = abs(guess - left), abs(guess - up), abs(guess - corner)
    paeth = np.where((to_left <= to_up) & (to_left <= to_corner), left, np.where(to_up <= to_corner, up, corner))
    choices = np.stack([(here - other).astype(np.uint8).reshape(h, -1)
                        for other in (np.zeros_like(here), left, up, (left + up) >> 1, paeth)])
    # The usual rule of thumb: per row, the filter that leaves the smallest numbers
    best = np.abs(choices.view(np.int8).astype(np.int32)).sum(axis=-1).argmin(axis=0)
    raw = np.concatenate([best[:, None].astype(np.uint8), choices[best, np.arange(h)]], axis=1).tobytes()

    def chunk(kind, data):
        return struct.pack(">I", len(data)) + kind + data + struct.pack(">I", zlib.crc32(kind + data))

    return (b"\x89PNG\r\n\x1a\n" + chunk(b"IHDR", struct.pack(">IIBBBBB", w, h, 8, 6, 0, 0, 0))
            + chunk(b"IDAT", zlib.compress(raw, 9)) + chunk(b"IEND", b""))


def blender_tone(rgb):
    """What Blender itself shows for linear colours that already include the exposure. 0..1, 16-bit precision."""
    h, w, _ = rgb.shape
    image = bpy.data.images.new("tone", w, h, float_buffer=True)
    rgba = np.ones((h, w, 4), np.float32)
    rgba[..., :3] = rgb
    image.pixels.foreach_set(rgba[::-1].ravel())
    scene = bpy.context.scene
    scene.view_settings.view_transform = "AgX"
    scene.view_settings.look = "AgX - Medium High Contrast"
    scene.view_settings.exposure, scene.view_settings.gamma = 0, 1
    scene.render.dither_intensity = 0
    scene.render.image_settings.file_format = "PNG"
    scene.render.image_settings.color_mode = "RGB"
    scene.render.image_settings.color_depth = "16"
    with tempfile.TemporaryDirectory() as folder:
        path = str(Path(folder) / "tone.png")
        image.save_render(path, scene=scene)
        result = oiio.ImageBuf(path).get_pixels(oiio.FLOAT)[..., :3]
    bpy.data.images.remove(image)
    return result


layers = [read(f"light_{group}") for group in GROUPS]
height, width, _ = layers[0].shape
with open(OUT / "room.bin", "wb") as f:
    f.write(b"RNOUT2\0\0" + struct.pack("<3I", width, height, len(layers)))
    for layer in layers:
        # Five plain layers would take 74 MB. As PNG, whose four bytes per pixel are the packed value, about a third
        data = png(rgb9e5(layer).astype("<u4").view(np.uint8).reshape(height, width, 4))
        f.write(struct.pack("<I", len(data)) + data)

total = blender_tone(np.sum(layers, axis=0) * 2 ** json.loads((RENDER / "geometry.json").read_text())["exposure"])
np.save(RENDER / "sum.npy", np.rint(total * 255).astype(np.uint8))

masks = np.concatenate([read(f"mask{i}") for i in range(3)], axis=-1)
recent = masks[..., 3:8]
index = np.where(recent.sum(axis=-1) >= 0.5, 40 * (recent.argmax(axis=-1) + 1), 0)
rgba = np.dstack([np.rint(np.clip(masks[..., :3], 0, 1) * 255), index]).astype(np.uint8)
(OUT / "masks.png").write_bytes(png(rgba))

steps = np.exp2(np.linspace(LUT_MIN, LUT_MAX, LUT_SIZE, dtype=np.float32))
steps[0] = 0  # so that black stays black
blue, green, red = np.meshgrid(steps, steps, steps, indexing="ij")
table = blender_tone(np.stack([red, green, blue], axis=-1).reshape(LUT_SIZE, LUT_SIZE ** 2, 3)).reshape(-1, 3)
with open(OUT / "tone.bin", "wb") as f:
    f.write(b"RTONE1\0\0" + struct.pack("<I2f", LUT_SIZE, LUT_MIN, LUT_MAX))
    f.write(np.hstack([np.rint(table * 255), np.full((len(table), 1), 255)]).astype(np.uint8).tobytes())

geometry = json.loads((RENDER / "geometry.json").read_text())
data = {"size": [width, height], "layers": GROUPS, **geometry}
(OUT / "scene.json").write_text(json.dumps(data, indent=1) + "\n", newline="\n")

print("mask pixels per recent cover:", [int((index == 40 * (i + 1)).sum()) for i in range(5)])
