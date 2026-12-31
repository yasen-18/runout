# Evening room, wide view

Made by `python art/build.py` with Blender 5.3 (`--draft` for 1280x720). All models and materials are our own. Do not edit these files by hand.

| File | Holds |
|---|---|
| `wide/room.bin` | The light, one layer per light group: left, lamp, right, strip, ceiling |
| `wide/masks.png` | R cover, G label, B picture, A recent covers as 40 * index + n: the sleeve fills n / 40 of the pixel. Cover and recent covers reach over rim and sides. Straight alpha: do not premultiply |
| `wide/scene.json` | Size, layer names, exposure, corners of every picture area, bulb position |
| `wide/tone.bin` | Blender's AgX curve (Medium High Contrast) as a 48 x 48 x 48 table |

Exact layouts are in `docs/tasks/2-art.md`.

## From light to screen

Add the layers, each with its weight (all 1 gives Blender's own picture). Multiply picture areas by the picture's linear colours,
add any glow, then apply this. `room.bin` holds no glow around the bulb, only the bulb itself.

```wgsl
const TONE_SIZE: f32 = 48.0;
const TONE_MIN: f32 = -12.0; // log2, both from the header of tone.bin
const TONE_MAX: f32 = 5.0;

// light: linear Rec.709. exposure: from scene.json, in stops (0.55, close 0.9).
// tone_table: texture_3d<f32>, Rgba8Unorm (not Srgb), 48 texels a side, red along x, green y, blue z.
// tone_sampler: linear filtering, clamp to edge.
fn tone(light: vec3f, exposure: f32) -> vec3f {
    let exposed = light * exp2(exposure);
    let encoded = saturate((log2(max(exposed, vec3f(1e-10))) - TONE_MIN) / (TONE_MAX - TONE_MIN));
    let coords = (encoded * (TONE_SIZE - 1.0) + 0.5) / TONE_SIZE;
    return textureSampleLevel(tone_table, tone_sampler, coords, 0.0).rgb;
}
```

The result is ready for the display (sRGB values). Write it to a `Unorm` target as it is. For an `UnormSrgb` target, undo the sRGB curve first.

## Good to know

- The white paper reflects 80% of the light and has no shine, so multiplying by a cover gives a printed cover, not a glowing one.
- Fewer than five recent covers: `wide/stack/0` to `4` hold the part of the picture around the stack with so many sleeves, see `../README.md`.
- A wide screen crops top and bottom, a 16:10 screen crops the sides. Quads can reach outside 0..1: the picture's top is above the image.

## Checked on the final files

`art/check.py`, which reads only these files, against pictures from Blender (steps of 255):

| Compared with | Mean | 99.9% | Worst |
|---|---|---|---|
| Blender's tone curve on the same layers | 0.23 | 2 | 6 |
| Blender's own full render | 0.39 | 5 | 44, on the pivot of the arm |

The second is larger because Blender cleans noise from the full picture and from each layer separately. Size of `wide/`: 21.7 MB.
