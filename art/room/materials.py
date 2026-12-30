"""Materials shared by every scene. All made from nodes, no picture files."""
import bpy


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


def wood(name, dark, light, scale, rough, coat=0.0, stretch=(1, 14, 14), pore=0.5):
    """Grain runs along the object's X axis, with short dark pores a few millimetres apart, as in mahogany."""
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
    along = n.new("ShaderNodeMapping")
    along.inputs["Scale"].default_value = (22, 340, 340)
    pores = n.new("ShaderNodeTexNoise")
    pores.inputs["Scale"].default_value = 1.0
    pores.inputs["Detail"].default_value = 2
    depth = n.new("ShaderNodeMapRange")
    depth.inputs["From Min"].default_value, depth.inputs["From Max"].default_value = 0.36, 0.5
    depth.inputs["To Min"].default_value, depth.inputs["To Max"].default_value = pore, 1.1
    grain = n.new("ShaderNodeVectorMath")
    grain.operation = "SCALE"
    l.new(co.outputs["Object"], along.inputs["Vector"])
    l.new(along.outputs["Vector"], pores.inputs["Vector"])
    l.new(pores.outputs["Fac"], depth.inputs["Value"])
    l.new(ramp.outputs["Color"], grain.inputs[0])
    l.new(depth.outputs["Result"], grain.inputs["Scale"])
    l.new(grain.outputs["Vector"], b.inputs["Base Color"])
    l.new(mix.outputs["Result"], bump.inputs["Height"])
    l.new(bump.outputs["Normal"], b.inputs["Normal"])
    return m


def plaster(color):
    m = material("plaster", color, 0.92)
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


def art_paper(name, mask, channel, texture=False):
    """Plain white where the app puts a picture: the render then holds only the light falling on it.

    No shine, because the app multiplies this area by the picture's colours. The mask pass marks where it is visible.
    """
    m = material(name, (0.8, 0.8, 0.8), 1.0, Specular_IOR_Level=0.0)
    n, _, _ = nodes(m)
    aov = n.new("ShaderNodeOutputAOV")
    aov.aov_name = mask
    aov.inputs["Color"].default_value = [float(i == channel) for i in range(3)] + [1.0]
    if texture:
        paper_texture(m)
    return m


def paper_texture(m):
    """Fine fibres and slight unevenness, a few percent of the light."""
    n, l, b = nodes(m)
    r, g, blue, _ = b.inputs["Base Color"].default_value
    co = n.new("ShaderNodeTexCoord")
    fibres = n.new("ShaderNodeTexNoise")
    fibres.inputs["Scale"].default_value = 420
    fibres.inputs["Detail"].default_value = 5
    fibres.inputs["Roughness"].default_value = 0.7
    shade = n.new("ShaderNodeMapRange")
    for key, value in (("From Min", 0.3), ("From Max", 0.7), ("To Min", 0.9), ("To Max", 1.06)):
        shade.inputs[key].default_value = value
    tint = n.new("ShaderNodeVectorMath")
    tint.operation = "SCALE"
    tint.inputs[0].default_value = (r, g, blue)
    bump = n.new("ShaderNodeBump")
    bump.inputs["Strength"].default_value = 0.35
    bump.inputs["Distance"].default_value = 0.0006
    l.new(co.outputs["Object"], fibres.inputs["Vector"])
    l.new(fibres.outputs["Fac"], shade.inputs["Value"])
    l.new(shade.outputs["Result"], tint.inputs["Scale"])
    l.new(tint.outputs["Vector"], b.inputs["Base Color"])
    l.new(fibres.outputs["Fac"], bump.inputs["Height"])
    l.new(bump.outputs["Normal"], b.inputs["Normal"])


def brushed(name, color, rough):
    """Metal brushed along X: thin streaks and a highlight drawn out across them."""
    m = material(name, color, rough, 1.0, Anisotropic=0.6)
    n, l, b = nodes(m)
    co = n.new("ShaderNodeTexCoord")
    along = n.new("ShaderNodeMapping")
    along.inputs["Scale"].default_value = (6, 1500, 1500)
    streaks = n.new("ShaderNodeTexNoise")
    streaks.inputs["Scale"].default_value = 1.0
    streaks.inputs["Detail"].default_value = 3
    spread = n.new("ShaderNodeMapRange")
    spread.inputs["To Min"].default_value, spread.inputs["To Max"].default_value = rough - 0.08, rough + 0.1
    bump = n.new("ShaderNodeBump")
    bump.inputs["Strength"].default_value = 0.1
    bump.inputs["Distance"].default_value = 0.0002
    l.new(co.outputs["Object"], along.inputs["Vector"])
    l.new(along.outputs["Vector"], streaks.inputs["Vector"])
    l.new(streaks.outputs["Fac"], spread.inputs["Value"])
    l.new(spread.outputs["Result"], b.inputs["Roughness"])
    l.new(streaks.outputs["Fac"], bump.inputs["Height"])
    l.new(bump.outputs["Normal"], b.inputs["Normal"])
    return m


def glow(name, color, strength):
    return material(name, color, Emission_Color=(*color, 1), Emission_Strength=strength)
