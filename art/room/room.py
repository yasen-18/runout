"""Builds one scene in one view and renders it, 16:9. Normally started by art/build.py.

blender -b -P room.py -- OUT_DIR SCENE VIEW HEIGHT SAMPLES THREADS PARTS

SCENE is evening, day or turntable; VIEW is wide, mid or close. PARTS is light, cutout or light,cutout.
Writes to OUT_DIR what passes.py describes, and geometry.json.
"""
import math
import sys
from pathlib import Path

import bpy
from mathutils import Vector

sys.path.insert(0, str(Path(__file__).resolve().parent))
import lights
import passes
import things
from materials import brushed, material, plaster, wood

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
    walnut = wood("walnut", (0.05, 0.022, 0.01), (0.22, 0.1, 0.045), 5, 0.42)
    return things.Palette(
        desk=wood("desk", (0.05, 0.012, 0.005), (0.16, 0.045, 0.019), 3.2, 0.36, coat=0.2, stretch=(1, 48, 48)),
        wall=plaster((0.62, 0.49, 0.42)),
        base=walnut,
        stand=wood("stand", (0.08, 0.034, 0.014), (0.27, 0.12, 0.05), 6, 0.4),
        frame=walnut,
        cartridge_color=(0.35, 0.05, 0.02))


def day_palette():
    return things.Palette(
        desk=wood("desk", (0.31, 0.14, 0.042), (0.6, 0.325, 0.115), 3.2, 0.4, coat=0.15, stretch=(1, 40, 40), pore=0.72),
        wall=plaster((0.84, 0.745, 0.57)),
        base=wood("walnut", (0.1, 0.045, 0.02), (0.24, 0.115, 0.052), 3.4, 0.42, stretch=(1, 34, 34), pore=0.6),
        stand=wood("stand", (0.19, 0.085, 0.032), (0.38, 0.19, 0.078), 3.8, 0.42, stretch=(1, 34, 34), pore=0.6),
        frame=material("gilt", (0.83, 0.58, 0.25), 0.3, 1.0),
        texture=True)


def evening_lights():
    lights.point("lamp_light", "lamp", LAMP + Vector((0, 0, 0.215)), 13, (1.0, 0.46, 0.18), 0.03).visible_camera = False
    # Between lamp and wall, unseen itself: the soft amber pool behind the shade
    pool = lights.point("pool", "lamp", LAMP + Vector((0.07, 0.14, 0.19)), 1.5, (1.0, 0.33, 0.08), 0.05)
    pool.visible_camera = pool.visible_transmission = pool.visible_glossy = False
    lights.point("left_lamp", "left", (-1.12, 0.2, 0.36), 18, (1.0, 0.52, 0.3), 0.04)
    lights.point("right_lamp", "right", (1.22, 0.25, 0.42), 7, (1.0, 0.36, 0.09), 0.08)
    lights.area("ceiling", "ceiling", (0.1, -0.8, 1.9), (0, 0.1, 0), 0.9, 3.3, (1.0, 0.64, 0.47))
    lights.area("front", "ceiling", (-0.7, -1.5, 0.75), (0, 0, 0.05), 0.6, 1.0, (1.0, 0.66, 0.45))
    lights.world("ceiling", (0.02, 0.013, 0.011))


def day_lights():
    """One late-morning sun, twice: each layer holds all of it, from slightly different directions. The app shows one or blends."""
    for name, dx, dz in (("sun_a", 0.0, 0.0), ("sun_b", 0.02, 0.016)):
        lights.sun(name, name, (things.SUN[0] + dx, things.SUN[1], things.SUN[2] + dz), 3.4, (1.0, 0.86, 0.66), math.radians(1.1))
    # The window itself: soft, cooler light from the left, also seen as the shine on the record
    lights.area("window", "sky", (-1.5, -1.0, 1.4), (0, 0.1, 0.15), 2.4, 20, (0.88, 0.94, 1.0), height=1.5).visible_camera = False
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
    for name, build in (("deck", lambda: things.deck(palette, near=not (evening and VIEW == "wide"))),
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
        desk=wood("desk", (0.12, 0.045, 0.016), (0.3, 0.125, 0.045), 3.0, 0.42, coat=0.12, stretch=(1, 34, 34), pore=0.65),
        wall=None,
        base=wood("walnut", (0.055, 0.022, 0.01), (0.19, 0.08, 0.034), 3.4, 0.36, coat=0.3, stretch=(1, 34, 34), pore=0.6),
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
passes.write_geometry(OUT, GROUPS[SCENE], EXPOSURE, bulb, None if SCENE == "turntable" else Vector((0, things.WALL_Y, 0)))
if "light" in PARTS:
    passes.render_light(OUT, GROUPS[SCENE])
if "cutout" in PARTS:
    passes.render_cutout(OUT, kept, dropped, ground, glass)
