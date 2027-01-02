"""Lamps, sun and windows. Every light belongs to a light group, which becomes one layer for the app."""
import bpy
from mathutils import Vector

MIRRORS = ("record", "platter", "spindle", "arm", "arm_post", "weight", "lift", "screw", "knob", "knob_cap", "lamp_base", "lamp_stem")


def place(name, data, group, at):
    ob = bpy.data.objects.new(name, data)
    ob.location = at
    ob.lightgroup = group
    bpy.context.scene.collection.objects.link(ob)
    return ob


def aim(ob, direction):
    ob.rotation_euler = Vector(direction).to_track_quat("-Z", "Y").to_euler()
    return ob


def area(name, group, at, target, size, power, color, height=None):
    data = bpy.data.lights.new(name, "AREA")
    data.size, data.energy, data.color = size, power, color
    if height:
        data.shape, data.size_y = "RECTANGLE", height
    return aim(place(name, data, group, at), Vector(target) - Vector(at))


def gleam(name, group, at, target, size, power, color, height):
    """A bright strip that is only ever seen mirrored in the record and in metal: it draws the fans on the one and the line along
    the other, and lights nothing else."""
    ob = area(name, group, at, target, size, power, color, height)
    mirrors = bpy.data.collections.get("mirrors") or bpy.data.collections.new("mirrors")
    for thing in bpy.data.objects:
        if thing.name.split(".")[0] in MIRRORS and thing.name not in mirrors.objects:
            mirrors.objects.link(thing)
    ob.light_linking.receiver_collection = mirrors
    ob.visible_camera = ob.visible_diffuse = ob.visible_transmission = False
    return ob


def point(name, group, at, power, color, radius):
    data = bpy.data.lights.new(name, "POINT")
    data.energy, data.color, data.shadow_soft_size = power, color, radius
    return place(name, data, group, at)


def sun(name, group, direction, strength, color, angle):
    data = bpy.data.lights.new(name, "SUN")
    data.energy, data.color, data.angle = strength, color, angle
    return aim(place(name, data, group, (0, 0, 3)), direction)


def world(group, color):
    w = bpy.data.worlds.new("world")
    bpy.context.scene.world = w
    w.lightgroup = group
    w.use_nodes = True
    w.node_tree.nodes["Background"].inputs["Color"].default_value = (*color, 1)
