"""Builds and renders the evening room. blender -b -P room.py -- OUT.png [WIDTH] [SAMPLES]"""
import math
import random
import sys

import bpy
from mathutils import Vector

argv = sys.argv[sys.argv.index("--") + 1:]
OUT = argv[0]
WIDTH = int(argv[1]) if len(argv) > 1 else 960
SAMPLES = int(argv[2]) if len(argv) > 2 else 48
random.seed(7)

bpy.ops.wm.read_factory_settings(use_empty=True)
scene = bpy.context.scene


# ---------------------------------------------------------------- materials
def material(name, color=(0.5, 0.5, 0.5), rough=0.5, metal=0.0, **inputs):
    m = bpy.data.materials.new(name)
    m.use_nodes = True
    b = m.node_tree.nodes["Principled BSDF"]
    b.inputs["Base Color"].default_value = (*color, 1)
    b.inputs["Roughness"].default_value = rough
    b.inputs["Metallic"].default_value = metal
    for key, value in inputs.items():
        b.inputs[key.replace("_", " ")].default_value = value
    return m


def nodes(m):
    t = m.node_tree
    return t.nodes, t.links, t.nodes["Principled BSDF"]


def wood(name, dark, light, scale, rough, coat=0.0, stretch=(1, 14, 14)):
    """Grain runs along the object's X axis."""
    m = material(name, light, rough, Coat_Weight=coat, Coat_Roughness=0.12)
    n, l, b = nodes(m)
    co = n.new("ShaderNodeTexCoord")
    mp = n.new("ShaderNodeMapping")
    mp.inputs["Scale"].default_value = [scale * s for s in stretch]
    big = n.new("ShaderNodeTexNoise")
    big.inputs["Scale"].default_value = 1.0
    big.inputs["Detail"].default_value = 8
    big.inputs["Distortion"].default_value = 0.6
    fine = n.new("ShaderNodeTexNoise")
    fine.inputs["Scale"].default_value = 5.0
    fine.inputs["Detail"].default_value = 4
    ramp = n.new("ShaderNodeValToRGB")
    ramp.color_ramp.elements[0].position = 0.3
    ramp.color_ramp.elements[0].color = (*dark, 1)
    ramp.color_ramp.elements[1].position = 0.72
    ramp.color_ramp.elements[1].color = (*light, 1)
    mix = n.new("ShaderNodeMix")
    mix.data_type = "FLOAT"
    mix.inputs["Factor"].default_value = 0.35
    bump = n.new("ShaderNodeBump")
    bump.inputs["Strength"].default_value = 0.08
    bump.inputs["Distance"].default_value = 0.001
    l.new(co.outputs["Object"], mp.inputs["Vector"])
    l.new(mp.outputs["Vector"], big.inputs["Vector"])
    l.new(mp.outputs["Vector"], fine.inputs["Vector"])
    l.new(big.outputs["Fac"], mix.inputs["A"])
    l.new(fine.outputs["Fac"], mix.inputs["B"])
    l.new(mix.outputs["Result"], ramp.inputs["Fac"])
    l.new(ramp.outputs["Color"], b.inputs["Base Color"])
    l.new(mix.outputs["Result"], bump.inputs["Height"])
    l.new(bump.outputs["Normal"], b.inputs["Normal"])
    return m


def plaster():
    m = material("plaster", (0.62, 0.49, 0.42), 0.92)
    n, l, b = nodes(m)
    co = n.new("ShaderNodeTexCoord")
    noise = n.new("ShaderNodeTexNoise")
    noise.inputs["Scale"].default_value = 55
    noise.inputs["Detail"].default_value = 6
    bump = n.new("ShaderNodeBump")
    bump.inputs["Strength"].default_value = 0.12
    bump.inputs["Distance"].default_value = 0.002
    l.new(co.outputs["Object"], noise.inputs["Vector"])
    l.new(noise.outputs["Fac"], bump.inputs["Height"])
    l.new(bump.outputs["Normal"], b.inputs["Normal"])
    return m


def vinyl():
    """Fine rings with wider bands between songs."""
    m = material("vinyl", (0.0025, 0.0025, 0.003), 0.27, Specular_IOR_Level=0.2, Coat_Weight=0.06, Coat_Roughness=0.2)
    n, l, b = nodes(m)
    co = n.new("ShaderNodeTexCoord")
    length = n.new("ShaderNodeVectorMath")
    length.operation = "LENGTH"
    grooves = n.new("ShaderNodeMath")
    grooves.operation = "MULTIPLY"
    grooves.inputs[1].default_value = 5200
    wave = n.new("ShaderNodeMath")
    wave.operation = "SINE"
    bump = n.new("ShaderNodeBump")
    bump.inputs["Strength"].default_value = 0.22
    bump.inputs["Distance"].default_value = 0.0004
    bands = n.new("ShaderNodeTexNoise")
    bands.noise_dimensions = "1D"
    bands.inputs["Scale"].default_value = 160
    rough = n.new("ShaderNodeMapRange")
    rough.inputs["To Min"].default_value = 0.2
    rough.inputs["To Max"].default_value = 0.42
    l.new(co.outputs["Object"], length.inputs[0])
    l.new(length.outputs["Value"], grooves.inputs[0])
    l.new(grooves.outputs[0], wave.inputs[0])
    l.new(wave.outputs[0], bump.inputs["Height"])
    l.new(bump.outputs["Normal"], b.inputs["Normal"])
    l.new(length.outputs["Value"], bands.inputs["W"])
    l.new(bands.outputs["Fac"], rough.inputs["Value"])
    l.new(rough.outputs["Result"], b.inputs["Roughness"])
    return m


def artwork(name, a, b_, c, scale, seed):
    """Invented abstract cover, standing in until the app draws the real one."""
    m = material(name, a, 0.55, Coat_Weight=0.15, Coat_Roughness=0.3)
    n, l, b = nodes(m)
    co = n.new("ShaderNodeTexCoord")
    noise = n.new("ShaderNodeTexNoise")
    noise.noise_dimensions = "4D"
    noise.inputs["W"].default_value = seed
    noise.inputs["Scale"].default_value = scale
    noise.inputs["Detail"].default_value = 3
    noise.inputs["Distortion"].default_value = 2.2
    ramp = n.new("ShaderNodeValToRGB")
    e = ramp.color_ramp.elements
    e[0].position, e[0].color = 0.32, (*a, 1)
    e[1].position, e[1].color = 0.68, (*c, 1)
    mid = e.new(0.5)
    mid.color = (*b_, 1)
    l.new(co.outputs["Generated"], noise.inputs["Vector"])
    l.new(noise.outputs["Fac"], ramp.inputs["Fac"])
    l.new(ramp.outputs["Color"], b.inputs["Base Color"])
    return m


def glow(name, color, strength):
    return material(name, color, Emission_Color=(*color, 1), Emission_Strength=strength)


DESK = wood("desk", (0.05, 0.012, 0.005), (0.16, 0.045, 0.019), 3.2, 0.36, coat=0.2, stretch=(1, 48, 48))
WALNUT = wood("walnut", (0.05, 0.022, 0.01), (0.22, 0.1, 0.045), 5, 0.42)
STAND = wood("stand", (0.08, 0.034, 0.014), (0.27, 0.12, 0.05), 6, 0.4)
PLATE = material("plate", (0.56, 0.48, 0.4), 0.42)
ALU = material("aluminium", (0.78, 0.77, 0.75), 0.24, 1.0)
BRASS = material("brass", (0.72, 0.45, 0.2), 0.26, 1.0)
BRONZE = material("bronze", (0.16, 0.085, 0.04), 0.34, 1.0)
BLACK = material("black", (0.012, 0.012, 0.012), 0.38)
PAPER = material("paper", (0.55, 0.47, 0.38), 0.8)


# ----------------------------------------------------------------- geometry
def finish(ob, mat, bevel=0.0, smooth=True, segments=4):
    ob.data.materials.append(mat)
    if bevel:
        mod = ob.modifiers.new("bevel", "BEVEL")
        mod.width, mod.segments, mod.limit_method = bevel, segments, "ANGLE"
    if smooth:
        for p in ob.data.polygons:
            p.use_smooth = True
        mod = ob.modifiers.new("normals", "WEIGHTED_NORMAL")
        mod.keep_sharp = True
    return ob


def box(name, size, at, mat, bevel=0.0, rot=(0, 0, 0)):
    bpy.ops.mesh.primitive_cube_add(size=1, location=at, rotation=rot)
    ob = bpy.context.object
    ob.name = name
    ob.scale = size
    bpy.ops.object.transform_apply(location=False, rotation=False, scale=True)
    return finish(ob, mat, bevel)


def disc(name, radius, height, at, mat, bevel=0.0, rot=(0, 0, 0), sides=160):
    bpy.ops.mesh.primitive_cylinder_add(vertices=sides, radius=radius, depth=height, location=at, rotation=rot)
    ob = bpy.context.object
    ob.name = name
    return finish(ob, mat, bevel)


def lathe(name, profile, at, mat, sides=192, flutes=0, depth=0.0):
    """Turns (radius, height) points around Z. Flutes ripple the radius, as in pressed glass."""
    verts, faces = [], []
    for r, z in profile:
        for i in range(sides):
            a = math.tau * i / sides
            ripple = 1 + depth * abs(math.cos(a * flutes / 2)) if flutes else 1
            verts.append((r * ripple * math.cos(a), r * ripple * math.sin(a), z))
    for j in range(len(profile) - 1):
        for i in range(sides):
            k = (i + 1) % sides
            faces.append((j * sides + i, j * sides + k, (j + 1) * sides + k, (j + 1) * sides + i))
    mesh = bpy.data.meshes.new(name)
    mesh.from_pydata(verts, [], faces)
    ob = bpy.data.objects.new(name, mesh)
    ob.location = at
    scene.collection.objects.link(ob)
    mesh.materials.append(mat)
    for p in mesh.polygons:
        p.use_smooth = True
    return ob


def tube(name, points, radius, mat, handles="AUTO"):
    curve = bpy.data.curves.new(name, "CURVE")
    curve.dimensions = "3D"
    curve.bevel_depth, curve.bevel_resolution = radius, 8
    s = curve.splines.new("BEZIER")
    s.bezier_points.add(len(points) - 1)
    for p, co in zip(s.bezier_points, points):
        p.co = co
        p.handle_left_type = p.handle_right_type = handles
    ob = bpy.data.objects.new(name, curve)
    curve.materials.append(mat)
    scene.collection.objects.link(ob)
    return ob


# Room
WALL_Y = 0.5
box("desk", (5, 2.6, 0.05), (0, WALL_Y - 1.3, -0.025), DESK)
box("wall", (6, 0.05, 3.2), (0, WALL_Y + 0.025, 1.3), plaster())

# Turntable: our own layout, with the arm base on the right and two controls in front
TOP = 0.082
box("base", (0.45, 0.35, 0.05), (0, 0, 0.033), WALNUT, 0.004)
box("plate", (0.446, 0.346, 0.018), (0, 0, 0.067), PLATE, 0.003)
for x in (-0.18, 0.18):
    for y in (-0.13, 0.13):
        disc("foot", 0.022, 0.012, (x, y, 0.005), BLACK, 0.002)
C = Vector((-0.052, 0.008, 0))
for i, z in enumerate((0.0, 0.0062, 0.0124)):
    disc("platter", 0.1475 + i * 0.0012, 0.0056, (C.x, C.y, TOP + z), ALU, 0.0012)
disc("mat", 0.148, 0.002, (C.x, C.y, TOP + 0.017), BLACK)
R_TOP = TOP + 0.0205
record = disc("record", 0.1505, 0.0022, (C.x, C.y, R_TOP - 0.0011), vinyl(), 0.0006)
disc("label", 0.0465, 0.0006, (C.x, C.y, R_TOP + 0.0002),
     artwork("label_art", (0.02, 0.03, 0.045), (0.25, 0.3, 0.32), (0.75, 0.68, 0.55), 2.2, 3.0))
disc("spindle", 0.0032, 0.014, (C.x, C.y, R_TOP + 0.006), ALU, 0.001)

P = Vector((0.158, 0.105, 0))
disc("arm_base", 0.03, 0.022, (P.x, P.y, TOP + 0.007), BLACK, 0.002)
disc("arm_post", 0.0165, 0.032, (P.x, P.y, TOP + 0.032), ALU, 0.002)
A = TOP + 0.052
box("yoke", (0.03, 0.018, 0.017), (P.x, P.y, A), BLACK, 0.003, (0, 0, math.radians(50)))
head = Vector((0.036, -0.062, R_TOP + 0.012))
back = Vector((P.x + 0.034, P.y + 0.047, A + 0.006))
elbow = Vector((0.074, -0.04, R_TOP + 0.015))
tube("arm", [back, Vector((P.x, P.y, A + 0.003)), elbow, head], 0.0034, BRASS, "VECTOR")
axis = (back - Vector((P.x, P.y, A + 0.003))).normalized()
weight = disc("weight", 0.0165, 0.026, back, BRONZE, 0.003)
weight.rotation_mode = "QUATERNION"
weight.rotation_quaternion = axis.to_track_quat("Z", "Y")
yaw = math.atan2(head.y - elbow.y, head.x - elbow.x)
box("shell", (0.031, 0.0165, 0.0055), head + Vector((-0.008, -0.006, 0)), BLACK, 0.0015, (0, 0, yaw))
box("cartridge", (0.017, 0.0135, 0.0085), head + Vector((-0.01, -0.0075, -0.006)),
    material("cartridge", (0.35, 0.05, 0.02), 0.4), 0.001, (0, 0, yaw))
disc("knob", 0.0125, 0.016, (0.168, -0.118, TOP + 0.003), BRASS, 0.0015)
disc("lamp_dot", 0.0035, 0.003, (0.131, -0.128, TOP - 0.004), BLACK, 0.0008)

# Current cover on its stand
S = Vector((-0.47, -0.005, 0))
turn = math.radians(7)
box("stand", (0.37, 0.08, 0.021), (S.x, S.y, 0.0105), STAND, 0.003, (0, 0, turn))
box("stand_lip", (0.37, 0.011, 0.012), (S.x + 0.0035, S.y - 0.031, 0.025), STAND, 0.002, (0, 0, turn))
box("cover_paper", (0.348, 0.0032, 0.348), (S.x, S.y + 0.0195, 0.192), PAPER, 0.0006, (math.radians(-9), 0, turn))
box("cover", (0.344, 0.0035, 0.344), (S.x, S.y + 0.0185, 0.192),
    artwork("cover_art", (0.012, 0.02, 0.035), (0.2, 0.22, 0.21), (0.72, 0.6, 0.42), 1.7, 3.0),
    0.0006, (math.radians(-9), 0, turn))

# Recent covers
palette = [((0.32, 0.27, 0.2), (0.45, 0.38, 0.28), (0.6, 0.5, 0.36)),
           ((0.01, 0.07, 0.08), (0.03, 0.17, 0.18), (0.2, 0.36, 0.34)),
           ((0.2, 0.05, 0.02), (0.42, 0.16, 0.06), (0.62, 0.4, 0.2)),
           ((0.01, 0.01, 0.012), (0.09, 0.08, 0.075), (0.5, 0.44, 0.38))]
for i, ((a, b, c), deg, dx, dy) in enumerate(zip(palette, (9, -7, 4, -3), (-0.018, 0.022, -0.006, 0.006), (0.014, -0.008, 0.01, 0))):
    box(f"recent{i}", (0.31, 0.31, 0.0036), (0.535 + dx, -0.085 + dy, 0.002 + i * 0.0041),
        artwork(f"recent_art{i}", a, b, c, 1.6 + i * 0.3, 11 + i * 5), 0.0005, (0, 0, math.radians(deg)))

# Picture, with a strip of light hidden behind it
F = Vector((0.25, WALL_Y - 0.035, 0.645))
fw, fh, t = 0.47, 0.6, 0.02
for size, at in (((fw, 0.026, t), (0, 0, fh / 2)), ((fw, 0.026, t), (0, 0, -fh / 2)),
                 ((t, 0.026, fh + t), (-fw / 2, 0, 0)), ((t, 0.026, fh + t), (fw / 2, 0, 0))):
    box("frame", size, F + Vector(at), WALNUT, 0.002)
box("mount", (fw, 0.004, fh), F + Vector((0, 0.004, 0)), PAPER)
box("picture", (fw - 0.13, 0.004, fh - 0.13), F + Vector((0, 0.001, 0)),
    artwork("picture_art", (0.006, 0.008, 0.008), (0.05, 0.035, 0.022), (0.3, 0.1, 0.05), 3.4, 21))
LED = glow("led", (1.0, 0.38, 0.1), 22)
for size, at in (((fw - 0.05, 0.004, 0.006), (0, 0.022, -fh / 2 + 0.012)),
                 ((0.006, 0.004, fh - 0.05), (-fw / 2 + 0.012, 0.022, 0)),
                 ((0.006, 0.004, fh - 0.05), (fw / 2 - 0.012, 0.022, 0))):
    box("led", size, F + Vector(at), LED)

# Lamp: bell-shaped fluted shade over a frosted bulb
L = Vector((0.6, 0.235, 0))
lathe("lamp_base", [(0, 0), (0.058, 0), (0.061, 0.005), (0.057, 0.013), (0.036, 0.024), (0.02, 0.042), (0.0145, 0.066),
                    (0.0175, 0.08), (0.028, 0.086), (0.028, 0.091), (0, 0.092)], L, BRONZE)
disc("lamp_stem", 0.0125, 0.085, L + Vector((0, 0, 0.13)), BRASS, 0.001)
GLASS = material("glass", (1.0, 0.95, 0.86), 0.12, Transmission_Weight=1.0, IOR=1.13)
outer = [(0.071, 0.09), (0.082, 0.1), (0.086, 0.14), (0.086, 0.2), (0.081, 0.24), (0.068, 0.272), (0.046, 0.294), (0.02, 0.304), (0.001, 0.306)]
shade = lathe("shade", outer, L, GLASS, 360, flutes=30, depth=0.035)
shade.visible_shadow = False
shade.scale = (1.14, 1.14, 1.08)
solid = shade.modifiers.new("solid", "SOLIDIFY")
solid.thickness = 0.0022
lathe("bulb", [(0.001, 0.17), (0.017, 0.172), (0.0265, 0.182), (0.028, 0.2), (0.028, 0.232), (0.022, 0.247), (0.001, 0.253)], L,
      glow("bulb", (1.0, 0.66, 0.36), 5))
tube("cord", [L + Vector((0.05, 0.02, 0.004)), L + Vector((0.13, 0.05, 0.003)), L + Vector((0.3, 0.03, 0.003)), L + Vector((0.6, 0.1, 0.003))], 0.0024, BLACK)


# -------------------------------------------------------------------- light
def area(name, at, target, size, power, color):
    data = bpy.data.lights.new(name, "AREA")
    data.size, data.energy, data.color = size, power, color
    ob = bpy.data.objects.new(name, data)
    ob.location = at
    ob.rotation_euler = (Vector(target) - Vector(at)).to_track_quat("-Z", "Y").to_euler()
    scene.collection.objects.link(ob)
    return ob


def point(name, at, power, color, radius):
    data = bpy.data.lights.new(name, "POINT")
    data.energy, data.color, data.shadow_soft_size = power, color, radius
    ob = bpy.data.objects.new(name, data)
    ob.location = at
    scene.collection.objects.link(ob)
    return ob


point("lamp_light", L + Vector((0, 0, 0.215)), 13, (1.0, 0.46, 0.18), 0.03).visible_camera = False
point("left_lamp", (-1.12, 0.2, 0.36), 18, (1.0, 0.52, 0.3), 0.04)
point("right_lamp", (1.22, 0.25, 0.42), 7, (1.0, 0.36, 0.09), 0.08)
area("ceiling", (0.1, -0.8, 1.9), (0, 0.1, 0), 0.9, 3.3, (1.0, 0.64, 0.47))
area("front", (-0.7, -1.5, 0.75), (0, 0, 0.05), 0.6, 1.0, (1.0, 0.66, 0.45))
world = bpy.data.worlds.new("world")
scene.world = world
world.use_nodes = True
world.node_tree.nodes["Background"].inputs["Color"].default_value = (0.02, 0.013, 0.011, 1)

# ------------------------------------------------------------------- camera
cam = bpy.data.cameras.new("camera")
cam.lens, cam.shift_y = 38.5, -0.392
ob = bpy.data.objects.new("camera", cam)
ob.location = (0.03, -1.55, 0.76)
ob.rotation_euler = (math.radians(90), 0, 0)
scene.collection.objects.link(ob)
scene.camera = ob

scene.render.engine = "CYCLES"
scene.cycles.samples = SAMPLES
scene.cycles.use_denoising = True
scene.cycles.max_bounces = 10
scene.cycles.transmission_bounces = 8
scene.cycles.sample_clamp_indirect = 4
scene.cycles.caustics_refractive = False
scene.render.threads_mode, scene.render.threads = "FIXED", 9
scene.render.resolution_x, scene.render.resolution_y = WIDTH, WIDTH * 10 // 16
scene.view_settings.view_transform = "AgX"
scene.view_settings.look = "AgX - Medium High Contrast"
scene.view_settings.exposure = 0.55
scene.render.filepath = OUT
bpy.ops.render.render(write_still=True)
