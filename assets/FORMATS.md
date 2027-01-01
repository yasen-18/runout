# File formats

Written by `art/build.py` and `art/stack.py`, read by `crates/scene`. All numbers are little-endian, and all pictures start at the top row.

## `room.bin`

The light in a room, one layer for each group of lamps. Adding all layers gives the full picture.

| Bytes | Holds |
|---|---|
| 8 | `RNOUT2\0\0` |
| 4, 4, 4 | u32 width, height and number of layers |
| then for each layer: 4 | u32 length of the PNG that follows |
| that many | an 8-bit RGBA PNG of width x height |

The four bytes of each pixel are one u32 in the shared-exponent format RGB9E5 (`Rgb9e5Ufloat` in wgpu), in linear light. Read the PNG as straight RGBA, with no colour or alpha conversion.

The covers, the label and the picture on the wall are plain white paper, so the layers hold the light that falls on them. The main files are 2560x1440.

## `knob.bin`

Like `room.bin`, but only for `knob_area`, and with the top of the volume knob covered in the paint of its mark. `room.bin` shows the knob without a mark. Runout draws the mark by taking this light along a line across the knob, turned to where the volume stands. A folder without `knob.bin` works too, but then has no mark.

## `masks.png`

8-bit RGBA, the same size as `room.bin`. Do not premultiply.

| Channel | Marks |
|---|---|
| R | the cover on the stand, with its rim and sides |
| G | the label, without spindle and arm |
| B | the picture on the wall |
| A | the covers in the stack |

R, G and B say how much of the pixel is filled. A is `40 * index + n`: the cover with that index, 0 being the lowest, fills n/40 of the pixel, with n from 1 to 40. 0 means no cover. Where two covers share a pixel, the one that fills more is written.

The light on the edges stays as rendered: a pixel that is 30% paper holds 30% of the paper's light and 70% of the desk's. The loader takes the two apart.

## `scene.json`

- `size` and `layers`: size of the pictures and the names of the layers.
- `quads`: the four corners of `cover`, `label`, `knob`, `picture` and `recent0` to `recent4`, in the order top left, top right, bottom right, bottom left as seen on the upright art. They are shares of the picture's size and can lie outside 0 to 1. The quads of the label and the knob are the squares around their circles.
- `touch`: the outlines of the things that can be clicked, `knob`, `start`, `record` and `lamp`, each as a list of points in the same shares. A scene only has those that are in it.
- `bulb`: `centre` as shares of the picture's size, and `radius` as a share of its height.
- `exposure`: in stops. The light times 2^exposure goes into the tone curve.
- `knob_area`: x, y, width and height, in pixels of `room.bin`, of the part that `knob.bin` is for.
- `stack_area`: x, y, width and height, in pixels of `room.bin`, of the part that changes with the number of covers in the stack.

## `tone.bin`

The tone curve as a table.

| Bytes | Holds |
|---|---|
| 8 | `RTONE1\0\0` |
| 4 | u32 size N, here 48 |
| 4, 4 | f32 log2 of the darkest and the brightest value |
| N * N * N * 4 | RGBA8, red fastest |

`evening/README.md` shows how to use it.

## `cutout.png`

What stays when the background is hidden. R is how much of the pixel the things fill, G is how dark their shadow is, B is 0 and A is 255.

## `stack/0` to `stack/4`

`room.bin`, `masks.png` and `cutout.png` of `stack_area` only, with that many covers in the stack. The main files show five. Near the edge of the area they blend into the main picture, so no seam shows. A folder without `stack` works too, but then always shows five.
