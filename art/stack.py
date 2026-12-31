"""The stack with zero to four sleeves, for the app to grow it: python art/stack.py --scene evening --view wide

Run it after art/build.py has made the view's final files, and again whenever they are rebuilt. It renders only the part
of the picture that the stack changes, writes `stack/0` to `stack/4`, and gives the main files covers without a paper rim.
--find measures that part of the picture first; AREAS below holds the results. --draft works on 1280x720 files.
The same file runs inside Blender, for the jobs `render`, `masks` and `pack`.
"""
import argparse
import json
import struct
import subprocess
import sys
import tempfile
from pathlib import Path

import numpy as np

ART = Path(__file__).resolve().parent
ROOT = ART.parent
SLEEVES = 5
# x, y, width and height in pixels of a picture 1440 high, from --find
AREAS = {
    ("evening", "wide"): (1408, 576, 1024, 800),
    ("evening", "mid"): (1632, 496, 928, 944),
    ("evening", "close"): (1824, 288, 736, 1152),
    ("day", "wide"): (1408, 576, 1024, 800),
    ("day", "mid"): (1632, 496, 928, 944),
    ("day", "close"): (1824, 288, 736, 1152),
}
# The area's outer pixels go over into the main picture, so that no seam shows. At 1440
RAMP = 32


# ---------------------------------------------------------------- inside Blender

def build_scene(out, scene, view, height, samples, threads, count):
    """The room as room.py builds it, with whole sleeves of the white paper that the app prints on, and only `count` of them."""
    import bpy
    sys.argv = ["", "--", str(out), scene, view, str(height), str(samples), str(threads), "nothing"]
    sys.path.insert(0, str(ART / "room"))
    import room
    objects = bpy.data.objects
    # The face's material marks the mask, so rim and sides are now part of it
    objects["cover_paper"].data.materials[0] = objects["cover"].data.materials[0]
    gone = []
    for i in range(SLEEVES):
        sleeve, face = objects[f"sleeve{i}"], objects[f"recent{i}"]
        sleeve.data.materials[0] = face.data.materials[0]
        if i >= count:
            gone += [sleeve, face]
    for ob in gone:
        ob.hide_render = True
    return room, gone


def crop(area, height):
    """Render only this part, given in pixels from the top left."""
    import bpy
    x, y, w, h = area
    # A little inside the pixels' edges, so that rounding cannot add or drop a row
    left, right = (x + 0.1) / (height * 16 / 9), (x + w + 0.1) / (height * 16 / 9)
    low, high = (height - y - h + 0.1) / height, (height - y + 0.1) / height
    render = bpy.context.scene.render
    render.use_border = render.use_crop_to_border = True
    render.border_min_x, render.border_max_x = left, min(right, 1)
    render.border_min_y, render.border_max_y = low, min(high, 1)


def render(out, scene, view, height, samples, threads, count, area, parts):
    room, gone = build_scene(out, scene, view, height, samples, threads, count)
    if area:
        crop(area, height)
    room.passes.render_light(out, room.GROUPS[scene])
    if "cutout" in parts:
        kept, dropped = ([ob for ob in things if ob not in gone] for things in (room.kept, room.dropped))
        room.passes.render_cutout(out, kept, dropped, room.ground, room.glass)


def render_masks(out, scene, view, height, threads):
    """The mask of the cover on the stand with its rim and sides, without any light."""
    import bpy
    room, _ = build_scene(out, scene, view, height, 64, threads, SLEEVES)
    for ob in bpy.data.objects:
        ob.hide_render = ob.hide_render or ob.type == "LIGHT"
    cycles = bpy.context.scene.cycles
    cycles.max_bounces, cycles.use_denoising = 0, False
    width = height * 16 // 9
    corners = np.array(json.loads((out / "geometry.json").read_text())["quads"]["cover"]) * (width, height)
    margin = height // 45
    low = np.maximum(corners.min(axis=0).astype(int) - margin, 0)
    high = np.minimum(corners.max(axis=0).astype(int) + margin, (width, height))
    area = [int(n) for n in (*low, *(high - low))]
    (out / "area.json").write_text(json.dumps(area))
    crop(area, height)
    room.passes.render_light(out, [])


def unpack(packed):
    scale = np.exp2((packed >> 27).astype(np.float32) - 24)
    return np.stack([(packed >> shift & 511) * scale for shift in (0, 9, 18)], axis=-1)


def straight(data):
    """The bytes of an RGBA PNG as they are, without multiplying by alpha."""
    import OpenImageIO as oiio
    with tempfile.TemporaryDirectory() as folder:
        path = str(Path(folder) / "in.png")
        Path(path).write_bytes(data)
        config = oiio.ImageSpec()
        config.attribute("oiio:UnassociatedAlpha", 1)
        image = oiio.ImageInput.open(path, config)
        pixels = image.read_image(oiio.UINT8)
        image.close()
    return np.ascontiguousarray(pixels)


def read_light(path):
    data = path.read_bytes()
    width, height, count = struct.unpack_from("<3I", data, 8)
    at, layers = 20, []
    for _ in range(count):
        size, = struct.unpack_from("<I", data, at)
        layers.append(unpack(straight(data[at + 4:at + 4 + size]).view("<u4")[..., 0]))
        at += 4 + size
    return np.stack(layers)


def write_light(path, layers, pack):
    count, height, width, _ = layers.shape
    with open(path, "wb") as f:
        f.write(b"RNOUT2\0\0" + struct.pack("<3I", width, height, count))
        for layer in layers:
            data = pack.png(pack.rgb9e5(layer).astype("<u4").view(np.uint8).reshape(height, width, 4))
            f.write(struct.pack("<I", len(data)) + data)


def spread(layers, known, wanted, steps):
    """Fills `wanted` pixels with the light of the nearest `known` ones, a pixel further at each step."""
    layers, known = layers.copy(), known.copy()
    for _ in range(steps):
        total, near = np.zeros_like(layers), np.zeros(known.shape, np.float32)
        light = np.pad(layers * known[..., None], ((0, 0), (1, 1), (1, 1), (0, 0)))
        there = np.pad(known.astype(np.float32), 1)
        h, w = known.shape
        for dy in range(3):
            for dx in range(3):
                total += light[:, dy:dy + h, dx:dx + w]
                near += there[dy:dy + h, dx:dx + w]
        new = wanted & ~known & (near > 0)
        layers[:, new] = total[:, new] / near[new][:, None]
        known |= new
    return layers


def sleeve_alpha(shares):
    """Alpha of masks.png, see docs/tasks/6-stack.md: the sleeve that fills most of the pixel, and how many 40ths of it."""
    steps = np.rint(shares.max(axis=-1) * 40)
    return np.where(steps > 0, 40 * shares.argmax(axis=-1) + steps, 0).astype(np.uint8)


def inside_quad(corners, width, height, margin):
    """Pixels inside a picture area, at least `margin` pixels from its edges."""
    ys, xs = np.mgrid[0:height, 0:width] + 0.5
    points = np.array(corners) * (width, height)
    inside = np.ones((height, width), bool)
    for (ax, ay), (bx, by) in zip(points, np.roll(points, -1, axis=0)):
        inside &= ((bx - ax) * (ys - ay) - (by - ay) * (xs - ax)) / np.hypot(bx - ax, by - ay) > margin
    return inside


def edge_weight(area, size, ramp, pack):
    """0 on the area's outermost pixels, 1 from `ramp` pixels inside. Sides on the picture's own edge need no ramp."""
    x, y, w, h = area
    across, down = np.arange(w), np.arange(h)
    far = ramp * 2
    columns = np.minimum(across if x else far, w - 1 - across if x + w < size[0] else far)
    rows = np.minimum(down if y else far, h - 1 - down if y + h < size[1] else far)
    return pack.smooth(np.broadcast_to(columns, w) / ramp) * pack.smooth(np.broadcast_to(rows, h) / ramp)[:, None]


def cutout_part(area, size, horizon, pack):
    """The area's part of cutout.png, as pack_cutout in pack.py makes the whole."""
    import OpenImageIO as oiio
    x, y, w, h = area
    things = np.clip(pack.read("cover", 4)[..., 3], 0, 1)
    lit, unlit = (pack.read(name).mean(axis=-1) for name in ("shade_with", "shade_without"))
    dark = np.clip((1 - lit / np.maximum(unlit, 1e-6) - 0.05) / 0.95, 0, 1)
    dark = oiio.ImageBuf(dark[..., None].astype(np.float32).copy(order="C"))
    dark = oiio.ImageBufAlgo.resize(dark, roi=oiio.ROI(0, w, 0, h, 0, 1, 0, 1), filtername="triangle")
    dark = dark.get_pixels(oiio.FLOAT)[..., 0]
    column = (np.arange(x, x + w) + 0.5) / size[0]
    row = (np.arange(y, y + h)[:, None] + 0.5) / size[1]
    dark = dark * pack.smooth(np.minimum(column, 1 - column) / 0.08) * pack.smooth((row - horizon) / 0.12)
    return np.dstack([things, dark]) * 255


def pack_stack(renders, assets, area):
    sys.argv = ["", "--", str(renders / str(SLEEVES)), str(assets), "nothing"]
    sys.path.insert(0, str(ART))
    import pack
    groups = pack.GROUPS
    main = read_light(assets / "room.bin")
    masks = straight((assets / "masks.png").read_bytes())
    cutout = straight((assets / "cutout.png").read_bytes())
    height, width = masks.shape[:2]
    x, y, w, h = area
    part = np.s_[y:y + h, x:x + w]
    weight = edge_weight(area, (width, height), RAMP * height // 1440, pack)

    def part_of(count):
        """Light, alpha of the masks, and where any sleeve shows."""
        pack.RENDER = renders / str(count)
        layers = np.stack([pack.read(f"light_{group}") for group in groups])
        assert layers.shape[1:3] == (h, w), f"rendered {layers.shape}, not {(h, w)}"
        shares = np.clip(np.concatenate([pack.read("mask1"), pack.read("mask2")], axis=-1)[..., :SLEEVES], 0, 1)
        alpha = sleeve_alpha(shares)
        if count == SLEEVES:
            np.save(renders / "fills.npy", shares.sum(axis=-1))
        assert (weight[alpha > 0] == 1).all(), "the area is too small for the stack"
        return layers, alpha, shares.sum(axis=-1) > 0.001

    # The main files: new light only on the sleeves and their edges
    layers, alpha, covered = part_of(SLEEVES)
    main[:, y:y + h, x:x + w] = np.where(covered[None, ..., None], layers, main[:, y:y + h, x:x + w])
    masks[part][..., 3] = alpha

    # The cover on the stand: its face's light reaches over rim and sides
    pack.RENDER = renders / "masks"
    left, top, across, down = json.loads((renders / "masks/area.json").read_text())
    whole = np.zeros((height, width), np.float32)
    whole[top:top + down, left:left + across] = np.clip(pack.read("mask0")[..., 0], 0, 1)
    quad = json.loads((assets / "scene.json").read_text())["quads"]["cover"]
    face = inside_quad(quad, width, height, 1.5) & (whole > 0.98)
    rim = (whole > 0.001) & ~face
    of_cover = spread(main, face, rim, 12 * height // 1440)
    behind = spread(main, whole < 0.001, rim, 4)
    main = np.where(rim[..., None], of_cover * whole[..., None] + behind * (1 - whole[..., None]), main)
    masks[..., 0] = np.rint(whole * 255)

    write_light(assets / "room.bin", main, pack)
    (assets / "masks.png").write_bytes(pack.png(masks))
    scene = json.loads((assets / "scene.json").read_text())
    scene["stack_area"] = list(area)
    (assets / "scene.json").write_text(json.dumps(scene, indent=1) + "\n", newline="\n")

    horizon = json.loads((renders / str(SLEEVES) / "geometry.json").read_text())["horizon"]
    for count in range(SLEEVES):
        folder = assets / "stack" / str(count)
        folder.mkdir(parents=True, exist_ok=True)
        layers, alpha, _ = part_of(count)
        blend = weight[None, ..., None]
        write_light(folder / "room.bin", main[:, y:y + h, x:x + w] * (1 - blend) + layers * blend, pack)
        few = masks[part].copy()
        few[..., 3] = alpha
        (folder / "masks.png").write_bytes(pack.png(few))
        cut = cutout[part].copy()
        mixed = cut[..., :2] * (1 - weight[..., None]) + cutout_part(area, (width, height), horizon, pack) * weight[..., None]
        cut[..., :2] = np.rint(mixed)
        (folder / "cutout.png").write_bytes(pack.png(cut))


def measure(renders):
    """Where the whole stack changes the picture, in display steps, as an array for the driver."""
    first = renders / "find-0"
    sys.argv = ["", "--", str(first), str(first), "nothing"]
    sys.path.insert(0, str(ART))
    import pack
    shown = []
    for count in (0, SLEEVES):
        pack.RENDER = renders / f"find-{count}"
        light = np.sum([pack.read(f"light_{group}") for group in pack.GROUPS if group != "sun_b"], axis=0)
        shown.append(pack.blender_tone(light * 2 ** pack.GEOMETRY["exposure"]) * 255)
    np.save(renders / "change.npy", shown[0] - shown[1])


def in_blender(job, *values):
    numbers = lambda text: [int(n) for n in text.split(",")] if text else None
    if job == "render":
        out, scene, view, height, samples, threads, count, area, parts = values
        render(Path(out), scene, view, int(height), int(samples), int(threads), int(count), numbers(area), parts)
    elif job == "masks":
        out, scene, view, height, threads = values
        render_masks(Path(out), scene, view, int(height), int(threads))
    elif job == "measure":
        measure(Path(values[0]))
    else:
        renders, assets, area = values
        pack_stack(Path(renders), Path(assets), numbers(area))


# ---------------------------------------------------------------- started by hand

def blender(*values):
    import os
    program = os.environ.get("BLENDER", "C:/Program Files/Blender Foundation/Blender 5.3/blender.exe")
    command = [program, "-b", "--factory-startup", "--python-exit-code", "1", "-P", __file__, "--", *map(str, values)]
    subprocess.run(command, check=True, creationflags=subprocess.BELOW_NORMAL_PRIORITY_CLASS)


def find(args, renders):
    """Prints how far the stack changes the picture, and draws change.png.

    White sleeves throw a faint light over half the room, one or two steps, so an area without any change left outside would be
    most of the picture. AREAS hold all that can be seen: sleeves, shadow, and the reflections in the lamp's stem and the arm."""
    if not args.pack_only:
        for count in (0, SLEEVES):
            blender("render", renders / f"find-{count}", args.scene, args.view, 360, 160, args.threads, count, "", "light")
        blender("measure", renders)
    change = np.load(renders / "change.npy")
    # Averages of 5 x 5 pixels, because single ones are noisy
    summed = np.pad(change, ((3, 2), (3, 2), (0, 0))).cumsum(axis=0).cumsum(axis=1)
    mean = (summed[5:, 5:] - summed[:-5, 5:] - summed[5:, :-5] + summed[:-5, :-5]) / 25
    for limit in (0.5, 1, 1.5, 2, 4):
        rows, columns = np.nonzero(np.abs(mean).max(axis=-1) > limit)
        print(f"over {limit} steps: x {columns.min() * 4} to {columns.max() * 4 + 4}, y {rows.min() * 4} to {rows.max() * 4 + 4}, "
              f"{len(rows) / mean[..., 0].size:.1%} of the picture")
    from PIL import Image
    Image.fromarray(np.clip(np.abs(mean) * 40, 0, 255).astype(np.uint8)).save(renders / "change.png")


def with_count(folder, count):
    """The view with so many sleeves, put together from the files as the app does. Also its cutout."""
    from PIL import Image
    from files import Room, load_room
    room = Room(folder)
    room.masks, cutout = room.masks.copy(), np.asarray(Image.open(folder / "cutout.png")).copy()
    if count < SLEEVES:
        x, y, w, h = room.scene["stack_area"]
        part, few = np.s_[y:y + h, x:x + w], folder / "stack" / str(count)
        room.layers[(slice(None), *part)] = load_room(few)
        for whole, name in ((room.masks, "masks"), (cutout, "cutout")):
            image = Image.open(few / f"{name}.png")
            assert image.mode == "RGBA" and image.size == (w, h)
            whole[part] = np.asarray(image)
    room.sleeve = np.where(room.masks[..., 3], (room.masks[..., 3].astype(int) + 39) // 40, 0)
    # Good enough to look at: the app mixes the pixels on the edges, here each belongs to one thing
    room.masks[..., 3] = np.where((room.masks[..., 3].astype(int) - 1) % 40 >= 19, 40 * room.sleeve, 0)
    return room, cutout


def check(folder, renders):
    """Prints numbers and draws check.png: counts 0, 1, 3 and 5 with invented covers, the newest on top."""
    from PIL import Image
    from files import STAND_LIGHT
    from pictures import glow, invented
    art = invented()
    recent = [art[f"recent{i}"] for i in range(SLEEVES)]
    problems, tiles, full, owners, solid = 0, [], None, {}, {}
    for count in range(SLEEVES, -1, -1):
        room, cutout = with_count(folder, count)
        x, y, w, h = area = room.scene["stack_area"]
        shown = room.display(room.light()) * 255
        inside = np.zeros(shown.shape[:2], bool)
        inside[y:y + h, x:x + w] = True
        if count == SLEEVES:
            full, full_cutout, full_masks = shown, cutout, room.masks
            fills = np.load(renders / "fills.npy")
            missing = int(((fills >= 0.5) & (room.sleeve[y:y + h, x:x + w] == 0)).sum())
            print(f"count 5: {missing} px of sleeve without cover")
            problems += missing
        ring = inside.copy()
        ring[y + (y > 0):y + h - (y + h < room.height), x + (x > 0):x + w - (x + w < room.width)] = False
        change = np.abs(shown - full).max(axis=-1)
        cut_change = np.abs(cutout.astype(int) - full_cutout).max(axis=-1)
        outside = max(change[~inside].max(), cut_change[~inside].max())
        border = max(change[ring].max(), cut_change[ring].max())
        # The picture's edge may hide a lower sleeve altogether, as in the close view, but never the newest
        same = (room.masks[..., :3] == full_masks[..., :3]).all() and room.sleeve.max() == count
        owners[count], solid[count] = room.sleeve, np.where(room.masks[..., 3], room.sleeve, 0)
        print(f"count {count}: outside {outside:.2f} steps, border {border:.2f}, masks {'right' if same else 'WRONG'}, "
              f"px per sleeve {[int((room.sleeve == i + 1).sum()) for i in range(SLEEVES)]}")
        problems += outside > 0 or border > 1 or not same
        if count in (0, 1, 3, 5):
            now = {**art, **{f"recent{i}": recent[count - 1 - i] for i in range(count)}}
            stand = room.scene.get("stand_light", STAND_LIGHT if "strip" in room.scene["layers"] else 1)
            stand = stand if isinstance(stand, (list, tuple)) else [stand] * 3
            picture = np.rint(room.display(room.light() * room.with_art(now, stand) + glow(room)) * 255).astype(np.uint8)
            Image.fromarray(picture).save(renders / f"count-{count}.png")
            tiles.insert(0, Image.fromarray(picture[y:y + h, x:x + w]))
    # Near views can hide a sleeve, but only under later ones: it never moves. Edge pixels shared half and half change owner by chance
    for count in range(1, SLEEVES + 1):
        for sleeve in range(1, count):
            lost = int((owners[count][solid[sleeve] == sleeve] < sleeve).sum())
            if lost > 5 or not (owners[count] == sleeve).any():
                print(f"count {count}: sleeve {sleeve} {'loses ' + str(lost) + ' px, WRONG' if lost > 5 else 'hidden under later ones'}")
            problems += lost > 5
    sheet = Image.new("RGB", (w * 2, h * 2))
    for i, tile in enumerate(tiles):
        sheet.paste(tile, (i % 2 * w, i // 2 * h))
    sheet.save(renders / "check.png")
    size = sum(f.stat().st_size for f in (folder / "stack").rglob("*.*"))
    print(f"stack area {area}, stack files {size / 1e6:.1f} MB")
    if problems:
        raise SystemExit("the files are WRONG")


def main():
    parser = argparse.ArgumentParser()
    parser.add_argument("--scene", choices=("evening", "day"), required=True)
    parser.add_argument("--view", choices=("wide", "mid", "close"), required=True)
    parser.add_argument("--find", action="store_true")
    parser.add_argument("--draft", action="store_true")
    parser.add_argument("--pack-only", action="store_true", help="reuse the last render of this size")
    parser.add_argument("--samples", type=int)
    parser.add_argument("--threads", type=int, default=6)
    parser.add_argument("--assets", type=Path, default=ROOT / "assets", help="another assets folder, for tests")
    args = parser.parse_args()
    height = 720 if args.draft else 1440
    samples = args.samples or (48 if args.draft else 190)
    renders = ROOT / f"target/art/stack-{args.scene}-{args.view}-{height}"
    if args.find:
        return find(args, renders)
    area = [n * height // 1440 for n in AREAS[args.scene, args.view]]
    text = ",".join(map(str, area))
    if not args.pack_only:
        blender("masks", renders / "masks", args.scene, args.view, height, args.threads)
        for count in range(SLEEVES, -1, -1):
            print(f"--- {args.scene} {args.view}: {count} sleeves", flush=True)
            parts = "light" if count == SLEEVES else "light,cutout"
            blender("render", renders / str(count), args.scene, args.view, height, samples, args.threads, count, text, parts)
    folder = args.assets / args.scene / args.view
    blender("pack", renders, folder, text)
    check(folder, renders)


if __name__ == "__main__":
    if "bpy" in sys.modules:
        in_blender(*sys.argv[sys.argv.index("--") + 1:])
    else:
        main()
