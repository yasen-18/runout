"""Shapes shared by every scene, and the list of places where the app puts pictures."""
import math

import bpy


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
    bpy.context.scene.collection.objects.link(ob)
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
    bpy.context.scene.collection.objects.link(ob)
    return ob


QUADS = {}


def art_face(name, ob, corners, mat):
    """A picture area lying on `ob`. Corners in its local space: top-left, top-right, bottom-right, bottom-left."""
    mesh = bpy.data.meshes.new(name)
    mesh.from_pydata(corners, [], [(3, 2, 1, 0)])
    mesh.materials.append(mat)
    face = bpy.data.objects.new(name, mesh)
    face.location, face.rotation_euler = ob.location, ob.rotation_euler
    bpy.context.scene.collection.objects.link(face)
    QUADS[name] = (face, corners)


def rail(name, half, width, depth, at, angle, mat):
    """One side of a picture frame, cut at 45 degrees so that four of them meet without gaps.

    `half` is half the inner length, `at` the middle of the inner edge. Grain runs along the rail.
    """
    c = 0.0015
    y = depth / 2
    profile = [(0, y), (0, c - y), (c, -y), (width - c, -y), (width, c - y), (width, y)]
    k = len(profile)
    verts = [(side * (half + d), py, d) for side in (-1, 1) for d, py in profile]
    faces = [(i, (i + 1) % k, k + (i + 1) % k, k + i) for i in range(k)]
    faces += [tuple(range(k))[::-1], tuple(range(k, 2 * k))]
    mesh = bpy.data.meshes.new(name)
    mesh.from_pydata(verts, [], faces)
    mesh.materials.append(mat)
    ob = bpy.data.objects.new(name, mesh)
    ob.location, ob.rotation_euler = at, (0, angle, 0)
    bpy.context.scene.collection.objects.link(ob)
    return ob
