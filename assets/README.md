# Scenes

Made by `python art/build.py --all` with Blender 5.3 (`--scene day --view mid` for one, `--draft` for 1280x720). All models and materials are our own.
Do not edit these files by hand. `python art/check.py ASSET_DIR RENDER_DIR` runs after every build and stops on a mistake.

| Folder | Views | Layers of `room.bin` |
|---|---|---|
| `evening` | wide, mid, close | left, lamp, right, strip, ceiling |
| `day` | wide, mid, close | sun_a, sun_b, sky, bounce |
| `turntable` | one | key, fill, rim |

Every folder holds `room.bin`, `masks.png`, `scene.json` and `tone.bin`, explained in `evening/README.md`, and:

- `cutout.png`: R how much of each pixel the things fill, G how dark their shadow is, B 0, A 255. Lit by a soft light of its own, because the room's lamps would throw
  shadows over half a wallpaper. Glass counts only in part, so the wallpaper shows through the lampshade.
  Kept without background: wide everything on the desk but the lamp's cord, mid deck, stand and lamp, close only the deck, turntable the deck. What the
  picture's edge would cut is left out, so nothing touches the left, right or top edge.
- `thumb.png`: 480x300 with invented covers.
- `stack/0` to `stack/4` (not the turntable): `room.bin`, `masks.png` and `cutout.png` of the part `stack_area` in `scene.json`, with so many sleeves.
  The main files show five. Made by `python art/stack.py --scene day --view mid`, which also takes the paper rim off the covers in the main files.
  Run it again whenever `art/build.py` has made a view anew. Format: `docs/tasks/6-stack.md`.

Good to know:

- `sun_a` and `sun_b` each hold the whole sun. Their weights add up to 1.
- Mid stands nearer, and stand, stack and lamp are moved a few centimetres towards the deck so that all fit on a 16:10 screen.
- By day the paper has a visible texture. It is in the light, so it shows on every cover.
- `evening/wide` is approved by the user. The build leaves its picture alone unless `--replace-approved` is given.
