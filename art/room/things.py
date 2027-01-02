"""Everything that stands in the room. One set of models for evening and day; a Palette gives the materials."""
import math
from dataclasses import dataclass

import bpy
from mathutils import Vector

from materials import (art_paper, blown_glass, braided, bronze, glow, material, moulded, painted, paper_texture, polished, rubber,
                       turned, vinyl)
from shapes import QUADS, art_face, box, disc, lathe, rail, tube

WALL_Y = 0.5
TOP = 0.082  # upper side of the deck's plate
SUN = (0.75, 0.55, -0.4)  # the way the sunlight goes
# What can be clicked or turned: name to the points around it, in the world
TOUCH = {}


@dataclass
class Palette:
    desk: bpy.types.Material
    wall: bpy.types.Material
    base: bpy.types.Material
    stand: bpy.types.Material
    frame: bpy.types.Material
    top: bpy.types.Material | None = None  # of the deck; painted metal if left out
    body: str = "block"  # or slabs, or case: what the deck stands on
    cartridge_color: tuple = (0.42, 0.33, 0.22)
    paper_color: tuple = (0.78, 0.71, 0.6)

    def __post_init__(self):
        self.plate = self.top or painted("plate", (0.56, 0.48, 0.4), 0.42)
        self.alu = turned("aluminium", (0.78, 0.77, 0.75), 0.24)
        self.brass = turned("brass", (0.72, 0.45, 0.2), 0.26, tarnish=(0.42, 0.34, 0.28), dull=0.8)
        self.arm_brass = polished("arm_brass", (0.72, 0.45, 0.2), 0.12)
        self.arm_alu = polished("arm_aluminium", (0.78, 0.77, 0.75), 0.12)
        self.bronze = bronze("bronze", (0.16, 0.085, 0.04), 0.34)
        self.black = moulded("black", (0.012, 0.012, 0.012), 0.38)
        # Plain, as thin slots and gaps are all edge and corner: wear and dust would cover them
        self.gap = material("gap", (0.007, 0.007, 0.007), 0.5)
        # Marks are printed pale on wood and black on metal
        self.print = material("print", (0.72, 0.66, 0.57), 0.5) if self.top else self.black
        self.rubber = rubber("rubber")
        self.cord = braided("cord")
        self.cartridge = moulded("cartridge", self.cartridge_color, 0.4, tuple(min(1, c * 1.6) for c in self.cartridge_color))
        self.paper = material("paper", self.paper_color, 0.8)
        paper_texture(self.paper)


def room(p):
    desk = box("desk", (5, 2.6, 0.05), (0, WALL_Y - 1.3, -0.025), p.desk)
    box("wall", (6, 0.05, 3.2), (0, WALL_Y + 0.025, 1.3), p.wall)
    return desk


def touch_ring(name, middle, radius):
    TOUCH[name] = [Vector(middle) + Vector((radius * math.cos(a), radius * math.sin(a), 0)) for a in (math.tau * i / 24 for i in range(24))]


def knob(p, at):
    """The volume knob, standing on the plate at `at`, with printed marks around it from -135 to 135 degrees.

    It has no mark of its own. The app draws that, in the light that `paint_knob` shows, and so can turn it to any angle."""
    radius, height = 0.0165, 0.0165
    lathe("knob", [(radius * 1.03, 0), (radius * 1.03, 0.0016), (radius, 0.0022), (radius, height - 0.0012),
                   (radius * 0.955, height), (0.0005, height)], at, p.brass, 720, 36, 0.05)
    cap_r = radius * 0.9
    cap = disc("knob_cap", cap_r, 0.0012, at + Vector((0, 0, height + 0.0004)), p.brass, 0.0004)
    QUADS["knob"] = (cap, [(x * cap_r, y * cap_r, 0.0006) for x, y in ((-1, 1), (1, 1), (1, -1), (-1, -1))])
    for i in range(11):
        a = math.radians(-135 + 27 * i)
        long = 0.0042 if i in (0, 5, 10) else 0.0026
        out = Vector((math.sin(a), math.cos(a), 0)) * (radius + 0.0034 + long / 2)
        box("dial", (0.0009, long, 0.0002), at + out + Vector((0, 0, 0.00005)), p.print, rot=(0, 0, -a))
    touch_ring("knob", at + Vector((0, 0, height * 0.6)), radius * 1.3)


def paint_knob():
    """Covers the top of the knob with the paint of its mark."""
    cap = bpy.data.objects["knob_cap"]
    cap.data.materials.clear()
    cap.data.materials.append(material("mark", (0.86, 0.82, 0.74), 0.55))


def deck_body(p):
    """From the feet at 8 mm up to the plate's upper side at 76 mm."""
    if p.body == "slabs":
        # Three planks with a shadow between them, the uppermost being the plate
        for name, low, mat in (("base", 0.008, p.base), ("base", 0.0321, p.base), ("plate", 0.0562, p.plate)):
            box(name, (0.45, 0.35, 0.0198), (0, 0, low + 0.0099), mat, 0.0022)
        box("core", (0.43, 0.33, 0.06), (0, 0, 0.04), p.gap)
    elif p.body == "case":
        # A thick plank that reaches over a narrower case
        box("base", (0.428, 0.328, 0.042), (0, 0, 0.029), p.base, 0.003)
        box("plate", (0.45, 0.35, 0.026), (0, 0, 0.063), p.plate, 0.004)
    else:
        box("base", (0.45, 0.35, 0.05), (0, 0, 0.033), p.base, 0.004)
        box("plate", (0.446, 0.346, 0.018), (0, 0, 0.067), p.plate, 0.003)


def deck(p):
    """Our own layout, with the arm base on the right and the volume knob in front."""
    deck_body(p)
    for x in (-0.18, 0.18):
        for y in (-0.13, 0.13):
            disc("foot", 0.022, 0.012, (x, y, 0.005), p.rubber, 0.002)
    c = Vector((-0.052, 0.008, 0))
    for i, z in enumerate((0.0, 0.0062, 0.0124)):
        disc("platter", 0.1475 + i * 0.0012, 0.0056, (c.x, c.y, TOP + z), p.alu, 0.0012)
    disc("mat", 0.148, 0.002, (c.x, c.y, TOP + 0.017), p.rubber)
    r_top = TOP + 0.0205
    label_r = 0.0465
    disc("record", 0.1505, 0.0022, (c.x, c.y, r_top - 0.0011), vinyl(label_r), 0.0006)
    label = disc("label", label_r, 0.0006, (c.x, c.y, r_top + 0.0002), art_paper("label_art", "mask0", 1, True))
    QUADS["label"] = (label, [(x * label_r, y * label_r, 0.0003) for x, y in ((-1, 1), (1, 1), (1, -1), (-1, -1))])
    disc("spindle", 0.0032, 0.014, (c.x, c.y, r_top + 0.006), p.alu, 0.001)

    pivot = Vector((0.158, 0.105, 0))
    disc("arm_base", 0.03, 0.022, (pivot.x, pivot.y, TOP + 0.007), p.black, 0.002)
    disc("arm_post", 0.0165, 0.032, (pivot.x, pivot.y, TOP + 0.032), p.alu, 0.002)
    a = TOP + 0.052
    box("yoke", (0.03, 0.018, 0.017), (pivot.x, pivot.y, a), p.black, 0.003, (0, 0, math.radians(50)))
    head = Vector((0.036, -0.062, r_top + 0.012))
    back = Vector((pivot.x + 0.034, pivot.y + 0.047, a + 0.006))
    elbow = Vector((0.074, -0.04, r_top + 0.015))
    joint = Vector((pivot.x, pivot.y, a + 0.003))
    tube("arm", [back, joint, elbow, head], 0.0034, p.arm_brass, "VECTOR")
    weight = disc("weight", 0.0165, 0.026, back, p.bronze, 0.003)
    weight.rotation_mode = "QUATERNION"
    weight.rotation_quaternion = (back - joint).normalized().to_track_quat("Z", "Y")
    yaw = math.atan2(head.y - elbow.y, head.x - elbow.x)
    box("shell", (0.031, 0.0165, 0.0055), head + Vector((-0.008, -0.006, 0)), p.black, 0.0015, (0, 0, yaw))
    box("cartridge", (0.017, 0.0135, 0.0085), head + Vector((-0.01, -0.0075, -0.006)),
        p.cartridge, 0.001, (0, 0, yaw))
    knob(p, Vector((0.166, -0.116, 0.076)))
    disc("lamp_dot", 0.0035, 0.003, (0.118, -0.14, TOP - 0.004), p.black, 0.0008)
    touch_ring("record", (c.x, c.y, r_top), 0.1505)
    side = Vector((math.sin(yaw), -math.cos(yaw), 0))
    shell = head + Vector((-0.008, -0.006, 0.003))
    along = Vector((math.cos(yaw), math.sin(yaw), 0))
    tube("lift", [shell - side * 0.007 + along * 0.004, shell - side * 0.017 + along * 0.005 + Vector((0, 0, 0.003))],
         0.0011, p.arm_alu)
    for step in (-0.004, 0.004):
        disc("screw", 0.0016, 0.0012, shell + side * step - along * 0.003, p.alu, 0.0003, sides=32)
    disc("rest", 0.004, 0.03, (0.118, 0.012, TOP + 0.013), p.black, 0.001)
    box("rest_cup", (0.014, 0.006, 0.004), (0.118, 0.012, TOP + 0.029), p.black, 0.001, (0, 0, math.radians(-40)))


def stand(p, shift=0.0):
    """The current cover on its stand."""
    s = Vector((-0.47 + shift, -0.005, 0))
    turn = math.radians(7)
    box("stand", (0.37, 0.08, 0.021), (s.x, s.y, 0.0105), p.stand, 0.003, (0, 0, turn))
    box("stand_lip", (0.37, 0.011, 0.012), (s.x + 0.0035, s.y - 0.031, 0.025), p.stand, 0.002, (0, 0, turn))
    sleeve = box("cover_paper", (0.348, 0.0032, 0.348), (s.x, s.y + 0.0185, 0.192), p.paper, 0.0006, (math.radians(-9), 0, turn))
    art_face("cover", sleeve, [(x * 0.172, -0.0019, z * 0.172) for x, z in ((-1, 1), (1, 1), (1, -1), (-1, -1))],
             art_paper("cover_art", "mask0", 0, True))


def stack(p, shift=0.0):
    """Recent covers, index 0 at the bottom."""
    for i, (deg, dx, dy) in enumerate(((14, -0.012, 0.0), (-14, 0.004, 0.006), (7, -0.02, 0.012), (-7, 0.016, -0.006), (-1, -0.002, 0.002))):
        sleeve = box(f"sleeve{i}", (0.28, 0.28, 0.0036), (0.462 + shift + dx, -0.045 + dy, 0.002 + i * 0.0041), p.paper, 0.0005,
                     (0, 0, math.radians(deg)))
        art_face(f"recent{i}", sleeve, [(x * 0.1385, y * 0.1385, 0.002) for x, y in ((-1, 1), (1, 1), (1, -1), (-1, -1))],
                 art_paper(f"recent_art{i}", f"mask{1 + i // 3}", i % 3, True))


def picture(p, rail_width=0.02, strip=None):
    """The framed picture. `strip` is the light group of a strip of light hidden behind it."""
    f = Vector((0.25, WALL_Y - 0.035, 0.645))
    fw, fh, t = 0.47, 0.6, rail_width
    inner_w, inner_h = (fw - t) / 2, (fh - t) / 2
    for half, at, angle in ((inner_w, (0, 0, inner_h), 0), (inner_h, (inner_w, 0, 0), math.pi / 2),
                            (inner_w, (0, 0, -inner_h), math.pi), (inner_h, (-inner_w, 0, 0), -math.pi / 2)):
        rail("frame", half, t, 0.026, f + Vector(at), angle, p.frame)
    mount = box("mount", (fw - t, 0.004, fh - t), f + Vector((0, 0.004, 0)), p.paper)
    pw, ph = (fw - 0.13) / 2, (fh - 0.13) / 2
    art_face("picture", mount, [(x * pw, -0.0025, z * ph) for x, z in ((-1, 1), (1, 1), (1, -1), (-1, -1))],
             art_paper("picture_art", "mask0", 2, True))
    if strip:
        led = glow("led", (1.0, 0.38, 0.1), 22)
        for size, at in (((fw - 0.05, 0.004, 0.006), (0, 0.022, -fh / 2 + 0.012)),
                         ((0.006, 0.004, fh - 0.05), (-fw / 2 + 0.012, 0.022, 0)),
                         ((0.006, 0.004, fh - 0.05), (fw / 2 - 0.012, 0.022, 0))):
            box("led", size, f + Vector(at), led).lightgroup = strip


def bulb_glow():
    """Brightest where it faces the camera, so that its edge melts into the glow."""
    m = glow("bulb", (1.0, 0.62, 0.32), 4)
    nodes, links = m.node_tree.nodes, m.node_tree.links
    facing = nodes.new("ShaderNodeLayerWeight")
    facing.inputs["Blend"].default_value = 0.5
    soft = nodes.new("ShaderNodeMapRange")
    for name, value in (("From Min", 0.0), ("From Max", 0.95), ("To Min", 4.5), ("To Max", 0.7)):
        soft.inputs[name].default_value = value
    links.new(facing.outputs["Facing"], soft.inputs["Value"])
    links.new(soft.outputs["Result"], nodes["Principled BSDF"].inputs["Emission Strength"])
    return m


def lamp(p, at, group=None):
    """Bell-shaped fluted shade over a frosted bulb, which glows in the light group `group`. Returns the shade."""
    lathe("lamp_base", [(0, 0), (0.058, 0), (0.061, 0.005), (0.057, 0.013), (0.036, 0.024), (0.02, 0.042), (0.0145, 0.066),
                        (0.0175, 0.08), (0.028, 0.086), (0.028, 0.091), (0, 0.092)], at, p.bronze)
    disc("lamp_stem", 0.0125, 0.085, at + Vector((0, 0, 0.13)), p.brass, 0.001)
    glass = blown_glass("glass", (1.0, 0.95, 0.86))
    outer = [(0.071, 0.09), (0.082, 0.1), (0.086, 0.14), (0.086, 0.2), (0.081, 0.24), (0.068, 0.272), (0.046, 0.294), (0.02, 0.304), (0.001, 0.306)]
    shade = lathe("shade", outer, at, glass, 360, flutes=30, depth=0.035)
    shade.visible_shadow = False
    shade.scale = (1.14, 1.14, 1.08)
    solid = shade.modifiers.new("solid", "SOLIDIFY")
    solid.thickness = 0.0022
    # A rounded capsule
    r, low, high = 0.027, 0.197, 0.229
    arc = [math.radians(d) for d in range(0, 90, 6)]
    capsule = [(max(r * math.sin(a), 0.0005), low - r * math.cos(a)) for a in arc] + [(r, low), (r, high)] \
        + [(max(r * math.cos(a), 0.0005), high + r * math.sin(a)) for a in arc[1:]] + [(0.0005, high + r)]
    if group:
        lathe("bulb", capsule, at, bulb_glow()).lightgroup = group
    else:
        lathe("bulb", capsule, at, material("opal", (0.86, 0.83, 0.76), 0.35))
    tube("cord", [at + Vector((0.05, 0.02, 0.004)), at + Vector((0.13, 0.05, 0.003)), at + Vector((0.3, 0.03, 0.003)),
                  at + Vector((0.6, 0.1, 0.003))], 0.0024, p.cord)
    # The shade as the camera sees it, from the side
    TOUCH["lamp"] = [at + Vector((x, 0, z)) for x, z in ((-0.1, 0.1), (-0.1, 0.23), (-0.05, 0.325), (0.05, 0.325), (0.1, 0.23), (0.1, 0.1))]
    return shade


def blinds():
    """The wall on the left with its window, slats and a branch outside. Never in view; only its shadows are.

    Slats run away from the camera, so the sun draws them slanting on the wall and straight back on the desk.
    """
    white = material("shutter", (0.75, 0.7, 0.62), 0.8)
    leaf = material("leaf", (0.12, 0.2, 0.05), 0.7)
    x, near, far, low, high = -1.6, -2.5, 0.35, 0.55, 2.3
    box("side", (0.05, 6, low), (x, WALL_Y - 3, low / 2), white)
    box("side", (0.05, 6, 4.5 - high), (x, WALL_Y - 3, (high + 4.5) / 2), white)
    box("side", (0.05, WALL_Y - far, high - low), (x, (WALL_Y + far) / 2, (low + high) / 2), white)
    box("side", (0.05, near + 5.5, high - low), (x, (near - 5.5) / 2, (low + high) / 2), white)
    for y in (-0.62, -1.56):
        box("mullion", (0.05, 0.06, high - low), (x, y, (low + high) / 2), white)
    pitch = 0.088
    for i in range(int((high - low) / pitch) + 1):
        box("slat", (0.062, far - near, 0.004), (x, (near + far) / 2, low + i * pitch), white, rot=(0, math.radians(8), 0))
    # Two loose branches further out, placed by where their shadows fall on the wall: by the lamp and above the record.
    # Scattered by the golden ratio rather than by chance, so every render is the same
    verts, faces = [], []
    for i in range(110):
        s, t = (i * 0.618034) % 1, (i * 0.754878) % 1
        shade_x, shade_z = (0.62 + 0.5 * s, 0.92 - 0.6 * t * s - 0.1 * t) if i % 5 < 3 else (-0.8 + 0.6 * s, 1.05 - 0.4 * t * (1 - s))
        back = (shade_x - (x - 0.75)) / SUN[0]
        mid = Vector((shade_x, WALL_Y, shade_z)) - back * Vector(SUN)
        turn, dip = i * 2.4, 0.3 + t
        long = Vector((math.cos(turn) * math.cos(dip), math.sin(turn) * math.cos(dip), -math.sin(dip))) * (0.05 + 0.03 * t)
        wide = long.cross(Vector((0.3, 0.5, 0.8))).normalized() * 0.022
        at = len(verts)
        verts += [mid - long, mid - long * 0.3 + wide, mid + long * 0.4 + wide * 0.8, mid + long, mid + long * 0.4 - wide * 0.8, mid - long * 0.3 - wide]
        faces.append(tuple(range(at, at + 6)))
    mesh = bpy.data.meshes.new("leaves")
    mesh.from_pydata(verts, [], faces)
    mesh.materials.append(leaf)
    bpy.context.scene.collection.objects.link(bpy.data.objects.new("leaves", mesh))


def turntable(p, plate):
    """A classic deck seen from above: rounded plinth, brushed plate, straight arm. Returns the desk it stands on.

    Laid out by us: start button and light at the front left, pitch slider along the right edge, no lettering.
    """
    desk = box("desk", (4, 3, 0.05), (0, 0, -0.025), p.desk)
    plinth = box("plinth", (0.47, 0.365, 0.058), (0, 0, 0.041), p.base)
    top = box("top", (0.446, 0.341, 0.006), (0, 0, 0.072), plate)
    for ob, radius in ((plinth, 0.016), (top, 0.008)):
        # Upright edges round, the others only broken
        weights = ob.data.attributes.new("bevel_weight_edge", "FLOAT", "EDGE").data
        for edge in ob.data.edges:
            a, b = (ob.data.vertices[v].co for v in edge.vertices)
            weights[edge.index].value = 1.0 if abs(a.z - b.z) > 1e-4 else 0.0
        round_ = ob.modifiers.new("round", "BEVEL")
        round_.width, round_.segments, round_.limit_method = radius, 12, "WEIGHT"
        soft = ob.modifiers.new("soft", "BEVEL")
        soft.width, soft.segments, soft.limit_method, soft.angle_limit = 0.0016, 3, "ANGLE", math.radians(40)
        for name in ("round", "soft"):
            ob.modifiers.move(ob.modifiers.find(name), 0 if name == "round" else 1)
    for x in (-0.19, 0.19):
        for y in (-0.14, 0.14):
            disc("foot", 0.026, 0.014, (x, y, 0.007), p.rubber, 0.002)
    z = 0.075
    c = Vector((-0.055, 0.0, 0))
    disc("well", 0.1605, 0.001, (c.x, c.y, z + 0.0002), p.gap)
    disc("platter", 0.1565, 0.016, (c.x, c.y, z + 0.008), p.alu, 0.002, sides=256)
    for i in range(120):
        a = math.tau * i / 120
        bpy.ops.mesh.primitive_uv_sphere_add(segments=10, ring_count=6, radius=0.0016,
                                             location=(c.x + 0.1545 * math.cos(a), c.y + 0.1545 * math.sin(a), z + 0.0155))
        bpy.context.object.data.materials.append(p.alu)
    disc("mat", 0.1505, 0.003, (c.x, c.y, z + 0.0175), p.rubber, 0.001)
    r_top = z + 0.0212
    label_r = 0.05
    disc("record", 0.1505, 0.0022, (c.x, c.y, r_top - 0.0011), vinyl(label_r), 0.0006, sides=256)
    label = disc("label", label_r, 0.0006, (c.x, c.y, r_top + 0.0002), art_paper("label_art", "mask0", 1, True), sides=256)
    QUADS["label"] = (label, [(x * label_r, y * label_r, 0.0003) for x, y in ((-1, 1), (1, 1), (1, -1), (-1, -1))])
    disc("spindle", 0.0034, 0.012, (c.x, c.y, r_top + 0.005), p.alu, 0.001)

    pivot = Vector((0.17, 0.108, 0))
    disc("collar", 0.037, 0.004, (pivot.x, pivot.y, z + 0.002), p.alu, 0.001)
    disc("arm_base", 0.032, 0.02, (pivot.x, pivot.y, z + 0.012), p.black, 0.002)
    disc("arm_post", 0.013, 0.026, (pivot.x, pivot.y, z + 0.032), p.alu, 0.0015)
    high = z + 0.043
    head = Vector((0.052, -0.07, r_top + 0.0125))
    joint = Vector((pivot.x, pivot.y, high))
    along = (head - joint).normalized()
    flat = Vector((along.x, along.y, 0)).normalized()
    side = Vector((-flat.y, flat.x, 0))
    yaw = math.atan2(along.y, along.x)
    for sign in (-1, 1):
        box("gimbal", (0.02, 0.0045, 0.02), joint + side * 0.013 * sign, p.alu, 0.0012, (0, 0, yaw))
    box("bearing", (0.016, 0.018, 0.013), joint, p.black, 0.002, (0, 0, yaw))
    tube("arm", [joint - along * 0.05, head - along * 0.012], 0.0042, p.arm_alu, "VECTOR")
    turn = (-along).to_track_quat("Z", "Y")
    for name, radius, length, back, mat in (("weight", 0.0175, 0.026, 0.043, p.alu), ("ring", 0.018, 0.006, 0.0275, p.black),
                                            ("socket", 0.0056, 0.014, -(head - joint).length + 0.018, p.black)):
        ob = disc(name, radius, length, joint - along * back, mat, 0.0012)
        ob.rotation_mode, ob.rotation_quaternion = "QUATERNION", turn
    box("shell", (0.034, 0.018, 0.004), head + flat * 0.006, p.black, 0.0014, (0, 0, yaw))
    box("cartridge", (0.02, 0.014, 0.009), head + flat * 0.009 - Vector((0, 0, 0.006)), p.cartridge, 0.001, (0, 0, yaw))
    tube("lift", [head + side * 0.008 + flat * 0.012 + Vector((0, 0, 0.001)), head + side * 0.02 + flat * 0.014 + Vector((0, 0, 0.004))], 0.0012, p.arm_alu)
    for step in (-0.0045, 0.0045):
        disc("screw", 0.0018, 0.001, head + side * step + flat * 0.004 + Vector((0, 0, 0.0024)), p.alu, 0.0003, sides=32)

    # Pitch: a slot with a slider, fine marks beside it and a longer one in the middle
    slot = Vector((0.199, -0.075, z))
    box("slot", (0.007, 0.112, 0.0006), slot + Vector((0, 0, 0.0002)), p.gap, 0.0002)
    for i in range(-5, 6):
        box("mark", (0.009 if i == 0 else 0.0045, 0.0008, 0.0004), slot + Vector((-0.0125 if i == 0 else -0.0105, i * 0.01, 0.0002)), p.gap)
    box("slider", (0.02, 0.012, 0.009), slot + Vector((0, 0.014, 0.005)), p.black, 0.0015)
    box("slider_line", (0.018, 0.0011, 0.0004), slot + Vector((0, 0.014, 0.0097)), p.alu)
    knob(p, Vector((0.146, -0.128, z)))
    touch_ring("record", (c.x, c.y, r_top), 0.1505)
    # Start: a round button in a ring, and a small light
    start = Vector((-0.196, -0.143, z))
    disc("start_ring", 0.0155, 0.003, start + Vector((0, 0, 0.0015)), p.alu, 0.0008)
    disc("start", 0.0128, 0.005, start + Vector((0, 0, 0.003)), p.black, 0.001)
    touch_ring("start", start + Vector((0, 0, 0.005)), 0.0165)
    disc("start_light", 0.003, 0.002, start + Vector((0.026, 0, 0.001)), p.brass, 0.0006, sides=48)
    # A place for the adapter of small records
    disc("adapter", 0.0125, 0.007, (-0.2, 0.147, z + 0.0035), p.alu, 0.0015)
    disc("adapter_hole", 0.0036, 0.0004, (-0.2, 0.147, z + 0.0071), p.black, sides=48)
    return desk
