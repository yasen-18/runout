"""Camera, render settings and the files pack.py reads: one light layer per group, masks, cutout and geometry."""
import json
import math
import os

import bpy
from bpy_extras.object_utils import world_to_camera_view
from mathutils import Vector

import lights
from materials import material
from shapes import QUADS

MASKS = ("mask0", "mask1", "mask2")


def camera(at, lens, shift=0.0, down=0.0):
    """`down` is how far the camera looks down, in degrees. 0 with a shift keeps verticals straight."""
    data = bpy.data.cameras.new("camera")
    # 40 mm wide at 16:9 is as tall as 36 mm at 16:10, the shape the room was composed in
    data.sensor_width, data.lens, data.shift_y = 40, lens, shift
    ob = bpy.data.objects.new("camera", data)
    ob.location = at
    ob.rotation_euler = (math.radians(90 - down), 0, 0)
    bpy.context.scene.collection.objects.link(ob)
    bpy.context.scene.camera = ob


def use_gpu(scene):
    """The graphics card is more than twice as fast. CYCLES_DEVICE=CPU keeps it free."""
    if os.environ.get("CYCLES_DEVICE") == "CPU":
        return
    cycles = bpy.context.preferences.addons["cycles"].preferences
    for kind in ("OPTIX", "HIP", "ONEAPI"):
        try:
            cycles.compute_device_type = kind
        except TypeError:
            continue
        cycles.get_devices()
        for device in cycles.devices:
            device.use = device.type == kind
        if any(device.use for device in cycles.devices):
            scene.cycles.device = "GPU"
            return


def settings(height, samples, threads, exposure):
    scene = bpy.context.scene
    scene.render.engine = "CYCLES"
    use_gpu(scene)
    scene.cycles.samples = samples
    scene.cycles.use_denoising = True
    scene.cycles.max_bounces = 10
    scene.cycles.transmission_bounces = 8
    scene.cycles.sample_clamp_indirect = 4
    scene.cycles.caustics_refractive = False
    scene.render.threads_mode, scene.render.threads = "FIXED", threads
    scene.render.resolution_x, scene.render.resolution_y = height * 16 // 9, height
    scene.view_settings.view_transform = "AgX"
    scene.view_settings.look = "AgX - Medium High Contrast"
    scene.view_settings.exposure = exposure
    scene.render.dither_intensity = 0


def project(at):
    scene = bpy.context.scene
    p = world_to_camera_view(scene, scene.camera, at)
    return [p.x, 1 - p.y]


def crop(area, height):
    """Render only this part, given as x, y, width and height in pixels from the top left. None for the whole picture."""
    render = bpy.context.scene.render
    render.use_border = render.use_crop_to_border = area is not None
    if area is None:
        return
    x, y, w, h = area
    # A little inside the pixels' edges, so that rounding cannot add or drop a row
    left, right = (x + 0.1) / (height * 16 / 9), (x + w + 0.1) / (height * 16 / 9)
    low, high = (height - y - h + 0.1) / height, (height - y + 0.1) / height
    render.border_min_x, render.border_max_x = left, min(right, 1)
    render.border_min_y, render.border_max_y = low, min(high, 1)


def area_around(points, height, margin):
    """The part of the picture that holds these places in the room, as `crop` takes it."""
    size = (height * 16 // 9, height)
    places = [[share * length for share, length in zip(project(at), size)] for at in points]
    low = [max(int(min(p[i] for p in places)) - margin, 0) for i in (0, 1)]
    high = [min(math.ceil(max(p[i] for p in places)) + margin, size[i]) for i in (0, 1)]
    return [low[0], low[1], high[0] - low[0], high[1] - low[1]]


def write_geometry(out, groups, exposure, touch, bulb=None, corner=None):
    """`touch` holds the outlines of what can be clicked or turned, `bulb` is the middle of a glowing bulb and its radius, `corner` a
    point where desk and wall meet."""
    bpy.context.view_layer.update()
    data = {
        "layers": groups,
        "exposure": exposure,
        "quads": {name: [project(face.matrix_world @ Vector(c)) for c in corners]
                  for name, (face, corners) in QUADS.items()},
        "touch": {name: [project(at) for at in points] for name, points in touch.items()},
    }
    if bulb:
        middle, radius = bulb
        centre, top = project(middle), project(middle + Vector((0, 0, radius)))
        data["bulb"] = {"centre": centre, "radius": centre[1] - top[1]}
    if corner:
        data["horizon"] = project(corner)[1]
    (out / "geometry.json").write_text(json.dumps(data))


def output_tree(out):
    tree = bpy.data.node_groups.new("passes", "CompositorNodeTree")
    bpy.context.scene.compositing_node_group = tree
    passes = tree.nodes.new("CompositorNodeRLayers")
    files = tree.nodes.new("CompositorNodeOutputFile")
    files.directory, files.file_name = str(out), ""
    files.format.media_type = "IMAGE"
    files.format.file_format, files.format.color_depth = "OPEN_EXR", "32"

    def save(name, socket):
        files.file_output_items.new("RGBA", name)
        tree.links.new(socket, files.inputs[name])

    tree.interface.new_socket("Image", in_out="OUTPUT", socket_type="NodeSocketColor")
    tree.links.new(passes.outputs["Image"], tree.nodes.new("NodeGroupOutput").inputs["Image"])
    return tree, passes, save


def render_light(out, groups):
    """light_<group>.exr (linear, denoised), mask0..2.exr and full.png (Blender's own picture)."""
    scene = bpy.context.scene
    view = scene.view_layers[0]
    view.cycles.denoising_store_passes = True
    # They are already there if this is the second picture
    for group in groups:
        if group not in view.lightgroups:
            view.lightgroups.add(name=group)
    for mask in MASKS:
        if mask not in view.aovs:
            view.aovs.add().name = mask
    # Cycles only cleans the combined picture, so every light group is cleaned here
    tree, passes, save = output_tree(out)
    for group in groups:
        clean = tree.nodes.new("CompositorNodeDenoise")
        tree.links.new(passes.outputs[f"Combined_{group}"], clean.inputs["Image"])
        tree.links.new(passes.outputs["Denoising Albedo"], clean.inputs["Albedo"])
        tree.links.new(passes.outputs["Denoising Normal"], clean.inputs["Normal"])
        save(f"light_{group}", clean.outputs["Image"])
    for mask in MASKS:
        save(mask, passes.outputs[mask])
    scene.render.filepath = str(out / "full.png")
    bpy.ops.render.render(write_still=True)


def still(path, samples, share=100):
    """One plain linear picture with alpha."""
    scene = bpy.context.scene
    scene.compositing_node_group = None
    scene.cycles.samples = samples
    scene.render.resolution_percentage = share
    image = scene.render.image_settings
    image.media_type = "IMAGE"
    image.file_format, image.color_mode, image.color_depth = "OPEN_EXR", "RGBA", "32"
    scene.render.filepath = str(path)
    bpy.ops.render.render(write_still=True)


def render_cutout(out, things, dropped, ground, glass=None):
    """cover.exr: alpha is how much of each pixel the things fill. shade_with.exr and shade_without.exr: plain grey ground
    lit by soft light of its own, with and without the things, seen through them. `dropped` things leave a hole where they stand in front. Changes the scene, so it comes last."""
    scene = bpy.context.scene
    grey = material("grey", (0.4, 0.4, 0.4), 1.0, Specular_IOR_Level=0.0)
    ground.data.materials.clear()
    ground.data.materials.append(grey)
    # The room's own lights are low and strong and would throw shadows over half the wallpaper. A soft window and an even
    # sky give the short shadow that people expect under things on any picture
    for ob in bpy.data.objects:
        ob.hide_render = ob not in things and ob is not ground
    glowing = [ob for ob in things if ob.lightgroup]
    for ob in glowing:
        ob.hide_render = True
    lights.area("cutout window", "", (-0.75, -0.25, 1.5), (0, 0, 0), 0.8, 14, (1, 1, 1))
    lights.world("", (0.55, 0.55, 0.55))
    scene.cycles.max_bounces = 2
    for ob in things:
        ob.visible_camera = False
    still(out / "shade_with.exr", 96, 50)
    for ob in things:
        ob.hide_render = True
    still(out / "shade_without.exr", 96, 50)

    for ob in bpy.data.objects:
        ob.hide_render = ob not in things and ob not in dropped
    for ob in dropped:
        ob.is_holdout = True
    for ob in things:
        ob.visible_camera = True
    if glass:
        clear_glass(glass)
    scene.render.film_transparent = True
    scene.cycles.use_denoising = False
    scene.cycles.max_bounces = 0
    still(out / "cover.exr", 64)


def clear_glass(glass):
    """Glass covers more where it is seen edge-on, so that a wallpaper shows through the middle of a shade."""
    m = bpy.data.materials.new("cut glass")
    m.use_nodes = True
    n, l = m.node_tree.nodes, m.node_tree.links
    n.clear()
    facing = n.new("ShaderNodeLayerWeight")
    facing.inputs["Blend"].default_value = 0.35
    share = n.new("ShaderNodeMapRange")
    share.inputs["To Min"].default_value, share.inputs["To Max"].default_value = 0.07, 0.5
    mix, out = n.new("ShaderNodeMixShader"), n.new("ShaderNodeOutputMaterial")
    l.new(facing.outputs["Facing"], share.inputs["Value"])
    l.new(share.outputs["Result"], mix.inputs[0])
    l.new(n.new("ShaderNodeBsdfTransparent").outputs[0], mix.inputs[1])
    l.new(n.new("ShaderNodeEmission").outputs[0], mix.inputs[2])
    l.new(mix.outputs[0], out.inputs["Surface"])
    glass.data.materials.clear()
    glass.data.materials.append(m)
