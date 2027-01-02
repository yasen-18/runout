"""Builds one scene in one view and renders it, 16:9. Normally started by art/build.py.

blender -b -P room.py -- OUT_DIR SCENE VIEW HEIGHT SAMPLES THREADS PARTS

SCENE is evening, day or turntable; VIEW is wide, mid or close. PARTS is light, cutout or light,cutout.
Writes to OUT_DIR what passes.py describes, geometry.json, and with light also knob/: the part with the volume knob, its top
covered with the paint of its mark.
"""
import json
import math
import sys
from pathlib import Path

import bpy
from mathutils import Vector

sys.path.insert(0, str(Path(__file__).resolve().parent))
import lights
import passes
import things
from materials import brushed, concrete, gilt, painted, painted_brick, plaster, timber

argv = sys.argv[sys.argv.index("--") + 1:]
OUT, SCENE, VIEW = Path(argv[0]).resolve(), argv[1], argv[2]
HEIGHT, SAMPLES, THREADS = map(int, argv[3:6])
PARTS = argv[6].split(",")

GROUPS = {
    "evening": ("left", "lamp", "right", "strip", "ceiling"),
    "day": ("sun_a", "sun_b", "sky", "bounce"),
    "turntable": ("key", "fill", "rim"),
}
# Camera position, lens and shift. Nothing is tilted, so upright lines stay upright.
VIEWS = {
    "wide": ((0.03, -1.55, 0.76), 38.5, -0.3528),
    "mid": ((-0.075, -1.3, 0.7), 38.8, -0.4011),
    "close": ((-0.055, -1.05, 0.62), 50.0, -0.6833),
}
# Close leaves out the bright wall and lamp, so by night it is exposed a little longer. In stops
EXPOSURE = 0.9 if (SCENE, VIEW) == ("evening", "close") else 0.55
# In the nearer mid view stand, stack and lamp stand a little closer to the deck, so that all fit at 16:10
CLOSER = {"stand": 0.022, "stack": -0.035, "lamp": -0.13} if VIEW == "mid" else {"stand": 0.0, "stack": 0.0, "lamp": 0.0}
LAMP = Vector((0.6 + CLOSER["lamp"], 0.235, 0))


def evening_palette():
    """A desk of dark walnut boards, and a deck of rosewood with nearly black streaks on a black case."""
    return things.Palette(
        desk=timber("desk", (0.035, 0.01, 0.004), (0.27, 0.098, 0.04), 0.34, coat=0.3, line=(0.01, 0.004, 0.002), ring=0.0085, board=0.19,
                    lean=0.05, band=0.018, streaks=0.7, veins=0.6, late=0.6, pores=0.65, worn=(0.22, 0.09, 0.04)),
        wall=plaster((0.62, 0.49, 0.42)),
        base=painted("case", (0.02, 0.018, 0.017), 0.5, under=(0.3, 0.28, 0.26), chips=0.35),
        top=rosewood((0.05, 0.014, 0.006), (0.46, 0.15, 0.05), (0.007, 0.003, 0.002)),
        body="case",
        stand=timber("walnut", (0.06, 0.025, 0.012), (0.27, 0.13, 0.07), 0.4, coat=0.1, ring=0.004, pith=(0.01, -0.13), waves=2,
                     band=0.008, streaks=0.65, pores=0.5, worn=(0.36, 0.2, 0.11)),
        frame=timber("oak", (0.02, 0.01, 0.006), (0.085, 0.045, 0.026), 0.55, ring=0.004, pith=(-0.04, -0.03), waves=2, band=0.007,
                     pores=0.8, worn=(0.2, 0.115, 0.065), fibre=0.4),
        cartridge_color=(0.35, 0.05, 0.02),
        paper_color=(0.55, 0.47, 0.38))


def rosewood(dark, light, line):
    """Straight, sharp streaks, close together and never of the same width, under lacquer."""
    return timber("rosewood", dark, light, 0.3, coat=0.45, line=line, ring=0.005, pith=(-0.33, -0.2), lean=0.012, waves=2.2, band=0.009,
                  streaks=0.85, veins=0.95, late=0.2, pores=0.35, fibre=0.22, worn=tuple(c * 1.2 for c in light))


def walnut(rough=0.42, coat=0.06):
    """Greyish brown with a breath of rose, dark bands, and open pores that one can feel."""
    return timber("walnut", (0.045, 0.019, 0.01), (0.265, 0.137, 0.077), rough, coat=coat, line=(0.016, 0.007, 0.004), ring=0.0055,
                  pith=(-0.3, -0.2), lean=0.016, waves=3, band=0.011, streaks=0.75, veins=0.6, late=0.3, pores=0.6, fibre=0.32,
                  worn=(0.4, 0.22, 0.13))


def golden_oak(name, board=None, pith=(0.03, -0.06), lean=0.05):
    """Honey-coloured, with tall arches where a board was cut from near the tree's middle."""
    return timber(name, (0.28, 0.115, 0.034), (0.61, 0.325, 0.12), 0.42, coat=0.15, line=(0.2, 0.08, 0.025), ring=0.0085, pith=pith,
                  lean=lean, board=board, waves=2.6, band=0.02, streaks=0.5, veins=0.4, late=0.75, pores=0.5, fibre=0.34,
                  worn=(0.72, 0.47, 0.22))


def day_palette():
    return things.Palette(
        desk=golden_oak("desk", board=0.2),
        wall=painted_brick((0.84, 0.77, 0.64)),
        base=walnut(),
        top=walnut(),
        body="slabs",
        stand=rosewood((0.05, 0.015, 0.007), (0.36, 0.12, 0.045), (0.01, 0.005, 0.003)),
        frame=gilt("gilt"))


def evening_lights():
    lights.point("lamp_light", "lamp", LAMP + Vector((0, 0, 0.215)), 13, (1.0, 0.46, 0.18), 0.03).visible_camera = False
    # Between lamp and wall, unseen itself: the soft amber pool behind the shade
    pool = lights.point("pool", "lamp", LAMP + Vector((0.07, 0.14, 0.19)), 1.5, (1.0, 0.33, 0.08), 0.05)
    pool.visible_camera = pool.visible_transmission = pool.visible_glossy = False
    lights.point("left_lamp", "left", (-1.12, 0.2, 0.36), 18, (1.0, 0.52, 0.3), 0.04)
    lights.point("right_lamp", "right", (1.22, 0.25, 0.42), 7, (1.0, 0.36, 0.09), 0.08)
    # What the record mirrors of either lamp
    lights.gleam("left_gleam", "left", (-0.6, 0.44, 1.6), (-0.05, 0, 0.1), 0.12, 22, (1.0, 0.62, 0.38), 0.8)
    lights.gleam("lamp_gleam", "lamp", (0.62, 0.44, 1.5), (-0.05, 0, 0.1), 0.12, 26, (1.0, 0.5, 0.2), 0.8)
    lights.area("ceiling", "ceiling", (0.1, -0.8, 1.9), (0, 0.1, 0), 0.9, 3.3, (1.0, 0.64, 0.47))
    lights.area("front", "ceiling", (-0.7, -1.5, 0.75), (0, 0, 0.05), 0.6, 1.0, (1.0, 0.66, 0.45))
    lights.world("ceiling", (0.02, 0.013, 0.011))


def day_lights():
    """One late-morning sun, twice: each layer holds all of it, from slightly different directions. The app shows one or blends."""
    for name, dx, dz in (("sun_a", 0.0, 0.0), ("sun_b", 0.02, 0.016)):
        lights.sun(name, name, (things.SUN[0] + dx, things.SUN[1], things.SUN[2] + dz), 3.4, (1.0, 0.86, 0.66), math.radians(1.1))
    # The window itself: soft, cooler light from the left, also seen as the shine on the record
    lights.area("window", "sky", (-1.5, -1.0, 1.4), (0, 0.1, 0.15), 2.4, 20, (0.88, 0.94, 1.0), height=1.5).visible_camera = False
    # Two tall, narrow windows high behind the picture, for the shine on record and metal
    for x in (-0.55, 0.75):
        lights.gleam("gleam", "sky", (x, 0.44, 1.75), (-0.05, 0, 0.1), 0.1, 40, (1.0, 0.96, 0.9), 0.9)
    lights.area("room", "bounce", (0.6, -2.2, 1.7), (0, 0.2, 0.2), 2.6, 15, (1.0, 0.88, 0.72))
    lights.world("bounce", (0.2, 0.175, 0.145))


def turntable_lights():
    lights.area("key", "key", (-1.1, 0.75, 1.25), (0, 0, 0.05), 0.55, 21, (1.0, 0.87, 0.7))
    lights.area("fill", "fill", (0.3, -1.1, 1.7), (0, 0, 0), 1.6, 12, (1.0, 0.92, 0.83))
    lights.area("rim", "rim", (1.15, 0.7, 0.55), (0, 0, 0.08), 0.35, 5, (1.0, 0.7, 0.44))
    lights.world("fill", (0.03, 0.026, 0.022))


# Without the background only these stay. Things that the picture's edge would cut are left out.
KEPT = {"wide": ("deck", "stand", "stack", "lamp"), "mid": ("deck", "stand", "lamp"), "close": ("deck",)}


def build_room():
    """Returns the desk, what stays on it without the background, what then goes, the lampshade and the glowing bulb."""
    palette = evening_palette() if SCENE == "evening" else day_palette()
    evening = SCENE == "evening"
    desk = things.room(palette)
    groups, seen = {}, set(bpy.data.objects)
    for name, build in (("deck", lambda: things.deck(palette)),
                        ("stand", lambda: things.stand(palette, CLOSER["stand"])),
                        ("stack", lambda: things.stack(palette, CLOSER["stack"])),
                        ("lamp", lambda: things.lamp(palette, LAMP, "lamp" if evening else None))):
        build()
        groups[name] = [ob for ob in bpy.data.objects if ob not in seen]
        seen.update(groups[name])
    kept = [ob for name in KEPT[VIEW] for ob in groups[name] if ob.name != "cord"]
    dropped = [ob for ob in seen if ob not in kept and ob is not desk]
    shade = bpy.data.objects["shade"] if "lamp" in KEPT[VIEW] else None
    if evening:
        things.picture(palette, strip="strip")
        evening_lights()
    else:
        things.picture(palette, rail_width=0.012)
        things.blinds()
        day_lights()
    passes.camera(*VIEWS[VIEW])
    return desk, kept, dropped, shade, (LAMP + Vector((0, 0, 0.212)), 0.028) if evening else None


def build_turntable():
    palette = things.Palette(
        desk=concrete(),
        wall=None,
        base=golden_oak("oak", pith=(0.02, -0.16), lean=0.07),
        stand=None, frame=None)
    desk = things.turntable(palette, brushed("brushed", (0.72, 0.69, 0.64), 0.34))
    kept = [ob for ob in bpy.data.objects if ob is not desk]
    turntable_lights()
    passes.camera((0, -0.62, 1.1), 57, 0.0115, down=60.5)
    return desk, kept, [], None, None


bpy.ops.wm.read_factory_settings(use_empty=True)
OUT.mkdir(parents=True, exist_ok=True)
ground, kept, dropped, glass, bulb = build_turntable() if SCENE == "turntable" else build_room()
passes.settings(HEIGHT, SAMPLES, THREADS, EXPOSURE)
passes.write_geometry(OUT, GROUPS[SCENE], EXPOSURE, things.TOUCH, bulb, None if SCENE == "turntable" else Vector((0, things.WALL_Y, 0)))
if "light" in PARTS:
    passes.render_light(OUT, GROUPS[SCENE])
    area = passes.area_around(things.TOUCH["knob"], HEIGHT, HEIGHT // 90)
    (OUT / "knob").mkdir(exist_ok=True)
    (OUT / "knob/area.json").write_text(json.dumps(area))
    things.paint_knob()
    passes.crop(area, HEIGHT)
    passes.render_light(OUT / "knob", GROUPS[SCENE])
    passes.crop(None, HEIGHT)
if "cutout" in PARTS:
    passes.render_cutout(OUT, kept, dropped, ground, glass)
