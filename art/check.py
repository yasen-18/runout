"""Rebuilds the picture from the asset files alone, as the app will, and compares it with Blender's own.

python art/check.py ASSET_DIR RENDER_DIR
Also writes RENDER_DIR/cards.png, a numbered test card in every picture area.
"""
import io
import json
import struct
import sys
from pathlib import Path

import numpy as np
from PIL import Image, ImageDraw, ImageFont

ASSETS, OUT = Path(sys.argv[1]), Path(sys.argv[2])
NAMES = ["cover", "label", "picture"] + [f"recent{i}" for i in range(5)]


def load_room():
    data = (ASSETS / "room.bin").read_bytes()
    assert data[:8] == b"RNOUT2\0\0"
    w, h, count = struct.unpack_from("<3I", data, 8)
    at, layers = 20, []
    for _ in range(count):
        size, = struct.unpack_from("<I", data, at)
        image = Image.open(io.BytesIO(data[at + 4:at + 4 + size]))
        assert image.mode == "RGBA" and image.size == (w, h)
        layers.append(np.asarray(image).copy().view("<u4")[..., 0])
        at += 4 + size
    assert at == len(data)
    packed = np.stack(layers)
    scale = np.exp2((packed >> 27).astype(np.float32) - 24)
    return np.stack([(packed >> shift & 511) * scale for shift in (0, 9, 18)], axis=-1)


def load_tone():
    data = (ASSETS / "tone.bin").read_bytes()
    assert data[:8] == b"RTONE1\0\0"
    n, low, high = struct.unpack_from("<I2f", data, 8)
    return n, low, high, np.frombuffer(data, np.uint8, offset=20).reshape(n, n, n, 4)[..., :3] / 255


def tone(rgb, lut):
    """The WGSL in assets/evening/README.md, with the filtering a linear sampler does."""
    n, low, high, table = lut
    p = np.clip((np.log2(np.maximum(rgb, 1e-10)) - low) / (high - low), 0, 1) * (n - 1)
    cell = np.minimum(p.astype(int), n - 2)
    part = p - cell
    out = np.zeros(rgb.shape)
    for corner in range(8):
        step = np.array([corner & 1, corner >> 1 & 1, corner >> 2 & 1])
        weight = np.where(step, part, 1 - part).prod(axis=-1)
        r, g, b = np.moveaxis(cell + step, -1, 0)
        out += weight[..., None] * table[b, g, r]
    return out


def report(name, a, b):
    error = np.abs(a - b)
    y, x, _ = np.unravel_index(error.argmax(), error.shape)
    print(f"{name}: mean {error.mean():.3f}, 99.9% {np.percentile(error, 99.9):.1f}, worst {error.max():.0f} "
          f"of 255 at x={x} y={y}; pixels off by more than 8: {(error.max(axis=-1) > 8).mean():.4%}")


def card(number, name):
    """Numbered corners in the order of the quad, and an arrow that points up."""
    image = Image.new("RGB", (512, 512), "white")
    draw = ImageDraw.Draw(image)
    font, small = ImageFont.load_default(150), ImageFont.load_default(70)
    for k in range(1, 8):
        draw.line([(k * 64, 0), (k * 64, 512)], "silver", 3)
        draw.line([(0, k * 64), (512, k * 64)], "silver", 3)
    draw.rectangle((0, 0, 511, 511), outline="red", width=12)
    draw.ellipse((4, 4, 507, 507), outline="blue", width=8)
    draw.polygon([(256, 30), (215, 100), (297, 100)], "green")
    draw.text((256, 256), str(number), "black", font, anchor="mm")
    draw.text((256, 370), name, "black", small, anchor="mm")
    for k, at in enumerate(((60, 60), (452, 60), (452, 452), (60, 452))):
        draw.text(at, "ABCD"[k], "purple", small, anchor="mm")
    return (np.asarray(image) / 255) ** 2.2


def homography(corners):
    """Maps image coordinates to 0..1 on the art, from the four corners."""
    rows, values = [], []
    for (x, y), (u, v) in zip(corners, ((0, 0), (1, 0), (1, 1), (0, 1))):
        rows += [[x, y, 1, 0, 0, 0, -u * x, -u * y], [0, 0, 0, x, y, 1, -v * x, -v * y]]
        values += [u, v]
    return np.append(np.linalg.solve(np.array(rows), np.array(values)), 1).reshape(3, 3)


def main():
    scene = json.loads((ASSETS / "scene.json").read_text())
    layers, lut = load_room(), load_tone()
    h, w = layers.shape[1:3]
    assert scene["size"] == [w, h] and len(scene["layers"]) == len(layers)
    light = layers.sum(axis=0) * 2 ** scene["exposure"]
    print("share of the light:", {n: round(float(l.sum() / layers.sum()), 3) for n, l in zip(scene["layers"], layers)})

    rebuilt = np.rint(tone(light, lut) * 255)
    Image.fromarray(rebuilt.astype(np.uint8)).save(OUT / "rebuilt.png")
    # The first differs only by packing and the table, the second also by how the denoiser treats separate layers
    report("against Blender's tone curve on the same layers", rebuilt, np.load(OUT / "sum.npy").astype(float))
    report("against Blender's full render", rebuilt, np.asarray(Image.open(OUT / "full.png").convert("RGB")).astype(float))

    masks = Image.open(ASSETS / "masks.png")
    assert masks.mode == "RGBA" and masks.size == (w, h)
    masks = np.asarray(masks)
    ys, xs = np.mgrid[0:h, 0:w]
    at = np.stack([(xs + 0.5) / w, (ys + 0.5) / h, np.ones((h, w))], axis=-1)
    art = np.ones((h, w, 3))
    for number, name in enumerate(NAMES):
        if number < 3:
            cover = masks[..., number] / 255
        else:
            cover = (masks[..., 3] == 40 * (number - 2)).astype(float)
        m = homography(scene["quads"][name])
        uvw = at @ m.T
        uv = uvw[..., :2] / uvw[..., 2:]
        inside = ((uv >= -0.01) & (uv <= 1.01)).all(axis=-1)
        spill = ((cover > 0.5) & ~inside).sum()
        print(f"{name}: {int(cover.sum())} px visible, {spill} px of its mask outside its quad")
        x, y = np.clip((uv * 512).astype(int), 0, 511).transpose(2, 0, 1)
        art = art * (1 - cover[..., None]) + card(number, name)[y, x] * cover[..., None]
    shown = np.rint(tone(light * art, lut) * 255).astype(np.uint8)
    Image.fromarray(shown).save(OUT / "cards.png")
    size = sum(f.stat().st_size for f in ASSETS.iterdir())
    print(f"asset size {size / 1e6:.1f} MB:", {f.name: f.stat().st_size for f in ASSETS.iterdir()})


if __name__ == "__main__":
    main()
