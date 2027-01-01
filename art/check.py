"""Rebuilds the picture from the asset files alone, as the app will, and compares it with Blender's own.

python art/check.py ASSET_DIR RENDER_DIR
Also writes RENDER_DIR/cards.png, a numbered test card in every picture area. Ends with an error if anything is wrong.
"""
import sys
from pathlib import Path

import numpy as np
from PIL import Image, ImageDraw, ImageFont

from files import NAMES, Room

ASSETS, OUT = Path(sys.argv[1]), Path(sys.argv[2])
FILES = {"room.bin", "knob.bin", "masks.png", "scene.json", "tone.bin", "cutout.png", "thumb.png"}
problems = []


def expect(good, problem):
    if not good:
        problems.append(problem)
        print("WRONG:", problem)


def report(name, a, b):
    error = np.abs(a - b)
    y, x, _ = np.unravel_index(error.argmax(), error.shape)
    print(f"{name}: mean {error.mean():.3f}, 99.9% {np.percentile(error, 99.9):.1f}, worst {error.max():.0f} "
          f"of 255 at x={x} y={y}; pixels off by more than 8: {(error.max(axis=-1) > 8).mean():.4%}")
    return error.mean()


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


def check_light(room):
    rebuilt = np.rint(room.display(room.light()) * 255)
    Image.fromarray(rebuilt.astype(np.uint8)).save(OUT / "rebuilt.png")
    total = room.layers.sum()
    print("share of the light:", {n: round(float(l.sum() / total), 3) for n, l in zip(room.scene["layers"], room.layers)})
    # The first differs only by packing and the table, the second also by how the denoiser treats separate layers
    mean = report("against Blender's tone curve on the same layers", rebuilt, np.load(OUT / "sum.npy").astype(float))
    expect(mean < 1, "the files do not give the picture they were made from")
    full = np.asarray(Image.open(OUT / "full.png").convert("RGB")).astype(float)
    mean = report("against Blender's full render", np.rint(room.display(room.light(every=True)) * 255), full)
    expect(mean < 2, "the layers do not add up to the full render")


def check_art(room):
    quads = room.scene["quads"]
    cards = {}
    for number, name in enumerate(NAMES):
        share = room.share(name)
        if name not in quads:
            expect(not share.any(), f"{name} has a mask but no quad")
            print(f"{name}: not in this scene")
            continue
        inside = ((room.place(name) >= -0.01) & (room.place(name) <= 1.01)).all(axis=-1)
        spill = int(((share > 0.5) & ~inside).sum())
        expect(spill == 0, f"{spill} px of the mask of {name} lie outside its quad")
        print(f"{name}: {int(share.sum())} px visible, {spill} px of its mask outside its quad")
        cards[name] = card(number, name)
    expect("label" in quads, "no label")
    label = np.array(quads["label"])
    expect((label > 0).all() and (label < 1).all(), "the label is not fully in the picture")
    shown = np.rint(room.display(room.light() * room.with_art(cards)) * 255).astype(np.uint8)
    Image.fromarray(shown).save(OUT / "cards.png")


def check_cutout(room):
    image = Image.open(ASSETS / "cutout.png")
    expect(image.mode == "RGBA" and image.size == (room.width, room.height), "cutout.png has the wrong shape")
    cut = np.asarray(image)
    expect((cut[..., 2] == 0).all() and (cut[..., 3] == 255).all(), "cutout.png: B must be 0 and A 255")
    edges = np.concatenate([cut[:, 0, :2].ravel(), cut[:, -1, :2].ravel(), cut[0, :, :2].ravel()])
    expect(not edges.any(), "the cutout touches the left, right or top edge")
    expect((cut[..., 0][room.masks[..., 1] > 250] > 250).all(), "the label is not fully part of the cutout")
    print(f"cutout: things cover {(cut[..., 0] / 255).mean():.1%}, darkest shadow {cut[..., 1].max() / 255:.2f}")


def main():
    room = Room(ASSETS)
    check_light(room)
    check_art(room)
    check_cutout(room)
    expect(Image.open(ASSETS / "thumb.png").size == (480, 300), "thumb.png is not 480x300")
    # stack.py renews its folder after this
    expect({f.name for f in ASSETS.iterdir()} - {"stack"} == FILES, "files missing or left over")
    size = sum(f.stat().st_size for f in ASSETS.iterdir())
    print(f"asset size {size / 1e6:.1f} MB:", {f.name: f.stat().st_size for f in ASSETS.iterdir()})
    raise SystemExit(f"{len(problems)} problems" if problems else 0)


if __name__ == "__main__":
    main()
