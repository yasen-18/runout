"""Reads the asset files and draws the room from them, as the app does."""
import io
import json
import struct

import numpy as np
from PIL import Image

NAMES = ["cover", "label", "picture"] + [f"recent{i}" for i in range(5)]
STAND_LIGHT = (2.4, 2.7, 3.1)  # what the app adds in the evening when scene.json has no stand_light


def load_room(assets):
    data = (assets / "room.bin").read_bytes()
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


def load_tone(assets):
    data = (assets / "tone.bin").read_bytes()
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


def homography(corners):
    """Maps image coordinates to 0..1 on the art, from the four corners."""
    rows, values = [], []
    for (x, y), (u, v) in zip(corners, ((0, 0), (1, 0), (1, 1), (0, 1))):
        rows += [[x, y, 1, 0, 0, 0, -u * x, -u * y], [0, 0, 0, x, y, 1, -v * x, -v * y]]
        values += [u, v]
    return np.append(np.linalg.solve(np.array(rows), np.array(values)), 1).reshape(3, 3)


class Room:
    """One asset folder. Layers are linear light, rows from the top."""

    def __init__(self, assets):
        self.scene = json.loads((assets / "scene.json").read_text())
        self.layers, self.lut = load_room(assets), load_tone(assets)
        self.height, self.width = self.layers.shape[1:3]
        assert self.scene["size"] == [self.width, self.height] and len(self.scene["layers"]) == len(self.layers)
        masks = Image.open(assets / "masks.png")
        assert masks.mode == "RGBA" and masks.size == (self.width, self.height)
        self.masks = np.asarray(masks)

    def light(self, every=False):
        """The sum of the layers. The two suns of the day are one and the same, so only `every` adds both."""
        shown = [layer for name, layer in zip(self.scene["layers"], self.layers) if every or name != "sun_b"]
        return np.sum(shown, axis=0) * 2 ** self.scene["exposure"]

    def display(self, light):
        return tone(light, self.lut)

    def share(self, name):
        """How much of each pixel shows this picture area."""
        number = NAMES.index(name)
        if number < 3:
            return self.masks[..., number] / 255
        return (self.masks[..., 3] == 40 * (number - 2)).astype(float)

    def place(self, name):
        """For each pixel, the place on the art, 0..1 from its top left corner."""
        ys, xs = np.mgrid[0:self.height, 0:self.width]
        at = np.stack([(xs + 0.5) / self.width, (ys + 0.5) / self.height, np.ones(xs.shape)], axis=-1)
        uvw = at @ homography(self.scene["quads"][name]).T
        with np.errstate(divide="ignore", invalid="ignore"):
            return np.nan_to_num(uvw[..., :2] / uvw[..., 2:], posinf=1e6, neginf=-1e6)

    def with_art(self, pictures, stand_light=(1, 1, 1)):
        """What each pixel's light is multiplied by. `pictures`: linear RGB arrays by name."""
        art = np.ones((self.height, self.width, 3))
        for name, picture in pictures.items():
            if name not in self.scene["quads"]:
                continue
            share = self.share(name)[..., None]
            size = np.array([picture.shape[1], picture.shape[0]])
            x, y = np.clip((np.clip(self.place(name), 0, 1) * size).astype(int), 0, size - 1).transpose(2, 0, 1)
            colour = picture[y, x] * (np.array(stand_light) if name == "cover" else 1)
            art = art * (1 - share) + colour * share
        return art
