"""Materials shared by every scene. All made from nodes, no picture files.

Every surface is a Principled BSDF fed by the object's own coordinates, in metres, so nothing is stretched and no UV map is
needed. Three things keep them from looking like plastic: roughness that varies, edges worn by use, and dirt where parts meet.
Each kind of thing has a recipe of its own, so that wood, paint, metal, rubber and paper never share a texture.
"""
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


class Graph:
    """Adds nodes to a material. Each method returns the new node's output, ready to be used as the next one's input."""

    def __init__(self, m):
        self.tree = m.node_tree
        self.shader = m.node_tree.nodes["Principled BSDF"]
        self.at = self.add("ShaderNodeTexCoord").outputs["Object"]

    def add(self, kind, **settings):
        node = self.tree.nodes.new(kind)
        for key, value in settings.items():
            setattr(node, key, value)
        return node

    def put(self, socket, value):
        """`value` is another node's output, a number, a vector or a colour."""
        if isinstance(value, bpy.types.NodeSocket):
            self.tree.links.new(value, socket)
        elif isinstance(value, (int, float)):
            socket.default_value = value
        else:
            value = tuple(value)
            socket.default_value = (*value, 1) if len(socket.default_value) == 4 and len(value) == 3 else value

    def set(self, **inputs):
        """Inputs of the Principled BSDF."""
        for name, value in inputs.items():
            self.put(self.shader.inputs[name.replace("_", " ")], value)

    def math(self, operation, a, b=0.0, clamp=False):
        node = self.add("ShaderNodeMath", operation=operation, use_clamp=clamp)
        self.put(node.inputs[0], a)
        self.put(node.inputs[1], b)
        return node.outputs[0]

    def times(self, a, b):
        return self.math("MULTIPLY", a, b)

    def plus(self, a, b):
        return self.math("ADD", a, b)

    def invert(self, a):
        return self.math("SUBTRACT", 1.0, a)

    def span(self, value, low, high, to_low=0.0, to_high=1.0):
        """`low` to `high` becomes `to_low` to `to_high`, and nothing goes beyond."""
        node = self.add("ShaderNodeMapRange")
        for name, number in (("Value", value), ("From Min", low), ("From Max", high), ("To Min", to_low), ("To Max", to_high)):
            self.put(node.inputs[name], number)
        return node.outputs["Result"]

    def blend(self, amount, a, b):
        """Colours: `a` where `amount` is 0, `b` where it is 1."""
        node = self.add("ShaderNodeMix", data_type="RGBA")
        sockets = [s for s in node.inputs if s.enabled]
        for socket, value in zip(sockets, (amount, a, b)):
            self.put(socket, value)
        return next(s for s in node.outputs if s.enabled)

    def shade(self, color, factor):
        """The colour times a number."""
        node = self.add("ShaderNodeVectorMath", operation="SCALE")
        self.put(node.inputs[0], color)
        self.put(node.inputs["Scale"], factor)
        return node.outputs["Vector"]

    def mapped(self, scale, offset=(0, 0, 0), vector=None):
        node = self.add("ShaderNodeMapping")
        self.put(node.inputs["Vector"], vector or self.at)
        node.inputs["Scale"].default_value = scale
        node.inputs["Location"].default_value = offset
        return node.outputs["Vector"]

    def noise(self, scale, detail=2.0, rough=0.5, distortion=0.0, vector=None):
        """`scale` is how many bumps fit into a metre, or three numbers for that along X, Y and Z."""
        node = self.add("ShaderNodeTexNoise")
        if isinstance(scale, tuple):
            vector, scale = self.mapped(scale, vector=vector), 1.0
        self.put(node.inputs["Vector"], vector or self.at)
        for name, value in (("Scale", scale), ("Detail", detail), ("Roughness", rough), ("Distortion", distortion)):
            node.inputs[name].default_value = value
        return node.outputs[0]

    def parts(self, vector=None):
        node = self.add("ShaderNodeSeparateXYZ")
        self.put(node.inputs[0], vector or self.at)
        return node.outputs

    def joined(self, x, y, z):
        node = self.add("ShaderNodeCombineXYZ")
        for socket, value in zip(node.inputs, (x, y, z)):
            self.put(socket, value)
        return node.outputs[0]

    def bump(self, height, depth, normal=None):
        """`depth` in metres is how far the surface moves while `height` goes from 0 to 1."""
        node = self.add("ShaderNodeBump")
        node.inputs["Strength"].default_value = 1.0
        node.inputs["Distance"].default_value = depth
        self.put(node.inputs["Height"], height)
        if normal:
            self.put(node.inputs["Normal"], normal)
        return node.outputs["Normal"]

    def occlusion(self, distance, inside):
        node = self.add("ShaderNodeAmbientOcclusion", inside=inside, only_local=inside, samples=6)
        node.inputs["Distance"].default_value = distance
        return node.outputs["AO"]

    def edges(self, width, scale=160, amount=1.0):
        """1 on outer edges that hands and cloths have worn, in patches. Looks into the thing for a surface nearby, so it works
        on plain boxes, where Pointiness, which is kept in the corners of the mesh, would be smeared over whole faces."""
        near = self.span(self.occlusion(width, True), 0.97, 0.55)
        patches = self.span(self.noise(scale, 4, 0.65), 0.38, 0.62)
        return self.times(self.math("MULTIPLY", near, self.plus(0.25, patches), clamp=True), amount)

    def dirt(self, distance, amount=1.0):
        """1 in corners and where another thing stands close."""
        return self.times(self.span(self.occlusion(distance, False), 0.9, 0.25), amount)

    def smudges(self, scale=14):
        """0 to 1 in soft, uneven patches: where the surface was touched, wiped or polished."""
        broad = self.noise(scale, 3, 0.55, 0.8)
        small = self.noise(scale * 7, 4, 0.6)
        return self.span(self.plus(self.times(broad, 0.7), self.times(small, 0.3)), 0.36, 0.64)


def timber(name, dark, light, rough, coat=0.0, ring=0.004, pith=(0.03, -0.09), board=None, waves=5.0, pores=0.55,
           worn=None, wear=0.0012, fibre=0.25):
    """Solid wood, with the grain along X. Growth rings lie around the middle of a tree that runs past the thing, so a top
    shows arches, a side shows lines and a cut end shows rings, each by itself.

    `ring` is the width of a year, `pith` where the tree's middle is across and above, `waves` how crooked it grew. `board` is
    how wide the boards are that the thing is glued from. `worn` is the bare wood on the edges.
    """
    m = material(name, light, rough)
    g = Graph(m)
    x, y, z = g.parts()
    tone = 0.0
    seam = None
    if board:
        # Every board comes from another part of the tree
        across = g.math("DIVIDE", y, board)
        number = g.math("FLOOR", across)
        chance = g.add("ShaderNodeTexWhiteNoise", noise_dimensions="1D")
        g.put(chance.inputs["W"], number)
        luck = g.parts(chance.outputs["Color"])
        y = g.plus(g.times(g.math("SUBTRACT", g.math("FRACT", across), 0.5), board), g.span(luck[0], 0, 1, -0.05, 0.05))
        z = g.plus(z, g.span(luck[1], 0, 1, -0.045, 0.02))
        x = g.plus(x, g.times(luck[2], 7.0))
        tone = g.span(luck[1], 0, 1, -0.11, 0.11)
        seam = g.span(g.math("PINGPONG", across, 0.5), 0.0, 0.0035, 1.0, 0.0)
    at = g.joined(x, y, z)
    # Slow bends along the tree move the rings by a few millimetres
    bend = g.add("ShaderNodeVectorMath", operation="MULTIPLY_ADD")
    bends = g.add("ShaderNodeTexNoise")
    g.put(bends.inputs["Vector"], g.mapped((1.1, 7.0, 7.0), vector=at))
    bends.inputs["Scale"].default_value, bends.inputs["Detail"].default_value = 1.0, 3.0
    g.put(bend.inputs[0], bends.outputs["Color"])
    bend.inputs[1].default_value = (0.0, ring * waves, ring * waves)
    g.put(bend.inputs[2], at)
    _, by, bz = g.parts(bend.outputs[0])
    from_pith = g.math("SQRT", g.plus(g.math("POWER", g.math("SUBTRACT", by, pith[0]), 2.0),
                                      g.math("POWER", g.math("SUBTRACT", bz, pith[1]), 2.0)))
    years = g.math("DIVIDE", from_pith, ring)
    # No two years are alike: some are pale, some dark
    season = g.math("FRACT", years)
    year = g.add("ShaderNodeTexWhiteNoise", noise_dimensions="1D")
    g.put(year.inputs["W"], g.math("FLOOR", years))
    # Wood grows pale in spring and darkens to a hard line in autumn
    late = g.times(g.span(season, 0.35, 0.93), g.span(season, 1.0, 0.93))
    late = g.times(late, g.span(year.outputs["Value"], 0, 1, 0.35, 1.0))
    fibres = g.noise((9.0, 620.0, 620.0), 3, 0.6, vector=at)
    broad = g.noise((1.6, 22.0, 22.0), 4, 0.55, 0.5, vector=at)
    depth = g.plus(g.plus(g.times(late, 0.58), g.times(g.span(fibres, 0.3, 0.7), fibre)), g.times(g.span(broad, 0.3, 0.7), 0.3))
    color = g.blend(g.math("ADD", depth, tone, clamp=True), light, dark)
    # Pores: dark dashes a few millimetres long, most of them in the spring wood
    dashes = g.noise((46.0, 950.0, 950.0), 1, 0.4, vector=at)
    pore = g.times(g.span(dashes, 0.4, 0.3), g.span(late, 0.0, 0.8, 1.0, 0.35))
    color = g.shade(color, g.span(pore, 0, 1, 1.0, 1.0 - pores))
    rough_now = g.plus(g.span(g.smudges(9), 0, 1, rough - 0.09, rough + 0.11), g.times(pore, 0.25))
    height = g.math("SUBTRACT", g.times(late, 0.3), pore)
    if seam:
        color = g.shade(color, g.span(seam, 0, 1, 1.0, 0.45))
        height = g.math("SUBTRACT", height, g.times(seam, 1.6))
    edge = g.edges(wear, 120)
    color = g.blend(g.times(edge, 0.75), color, worn or tuple(min(1, c * 1.5 + 0.02) for c in light))
    color = g.shade(color, g.span(g.dirt(0.012), 0, 1, 1.0, 0.55))
    g.set(Base_Color=color, Roughness=g.plus(rough_now, g.times(edge, 0.2)), Normal=g.bump(height, 0.00009))
    if coat:
        # Lacquer: thinner over pores and rubbed off on the edges, never quite even
        g.set(Coat_Weight=g.times(coat, g.invert(edge)), Coat_Roughness=g.span(g.smudges(5), 0, 1, 0.07, 0.26),
              Coat_Normal=g.bump(height, 0.00003))
    return m


def painted(name, color, rough, under=(0.72, 0.7, 0.67), grain=1100, wear=0.0011, chips=0.8):
    """Sprayed enamel on metal: fine orange peel, a breath of dust, and bare metal where the edges are chipped."""
    m = material(name, color, rough)
    g = Graph(m)
    peel = g.noise(grain, 2, 0.5)
    fleck = g.span(g.noise(grain * 0.9, 1, 0.5), 0.66, 0.71)
    speckle = g.plus(g.span(g.noise(grain * 1.7, 1, 0.5), 0.32, 0.68, 0.94, 1.04), g.times(fleck, -0.22))
    hand = g.smudges(11)
    chip = g.math("GREATER_THAN", g.edges(wear, 240), 0.62)
    chip = g.times(chip, chips)
    paint = g.shade(g.shade(color, speckle), g.span(hand, 0, 1, 0.95, 1.03))
    paint = g.shade(paint, g.span(g.dirt(0.014), 0, 1, 1.0, 0.62))
    g.set(Base_Color=g.blend(chip, paint, under), Metallic=chip,
          Roughness=g.plus(g.span(hand, 0, 1, rough - 0.1, rough + 0.12), g.times(chip, -0.05)),
          Normal=g.bump(g.plus(peel, g.times(chip, -2.0)), 0.00006))
    return m


def turned(name, color, rough, tarnish=(0.35, 0.33, 0.3), dull=0.45, lines=1900, stretch=0.65):
    """Metal from a lathe: rings around the Z axis, a highlight drawn out across them, polished edges and dull corners."""
    m = material(name, color, rough, 1.0)
    g = Graph(m)
    x, y, z = g.parts()
    radius = g.math("SQRT", g.plus(g.math("POWER", x, 2.0), g.math("POWER", y, 2.0)))
    # Rings on a flat face and around a side, slightly broken, as a tool leaves them
    wobble = g.times(g.noise(30, 2), 0.0006)
    cuts = g.noise(1.0, 2, 0.6, vector=g.joined(g.times(g.plus(radius, wobble), float(lines)), g.times(z, float(lines)), 0.0))
    hand = g.smudges(26)
    corner = g.dirt(0.006)
    edge = g.edges(0.0007, 300)
    dark = g.math("ADD", g.times(corner, 0.9), g.times(hand, dull * 0.45), clamp=True)
    color_now = g.blend(dark, color, tuple(a * b for a, b in zip(color, tarnish)))
    tangent = g.add("ShaderNodeTangent", direction_type="RADIAL", axis="Z").outputs[0]
    shine = g.plus(g.span(cuts, 0.3, 0.7, rough - 0.07, rough + 0.09), g.span(hand, 0, 1, -0.05, 0.13))
    g.set(Base_Color=g.blend(g.times(edge, 0.6), color_now, tuple(min(1, c * 1.12) for c in color)),
          Roughness=g.math("MAXIMUM", g.plus(shine, g.times(edge, -0.08)), 0.06), Anisotropic=stretch, Tangent=tangent,
          Normal=g.bump(cuts, 0.000006))
    return m


def polished(name, color, rough):
    """Drawn and polished metal for thin, bent parts: clean, with fingerprints that only dull it."""
    m = material(name, color, rough, 1.0)
    g = Graph(m)
    hand = g.smudges(40)
    g.set(Base_Color=g.shade(color, g.span(hand, 0, 1, 1.02, 0.96)), Roughness=g.span(hand, 0, 1, rough - 0.02, rough + 0.05),
          Normal=g.bump(g.noise(260, 3, 0.55), 0.000006))
    return m


def bronze(name, color, rough):
    """Cast and darkened metal. The mesh is dense and round, so here Pointiness finds the ridges that years of dusting
    have polished and the grooves that they never reached."""
    m = material(name, color, rough, 1.0)
    g = Graph(m)
    bent = g.add("ShaderNodeNewGeometry").outputs["Pointiness"]
    hand = g.smudges(34)
    ridge = g.times(g.span(bent, 0.505, 0.56), g.span(hand, 0, 1, 0.4, 1.0))
    groove = g.math("ADD", g.span(bent, 0.495, 0.44), g.dirt(0.01), clamp=True)
    cast = g.noise(700, 3, 0.6)
    tone = g.blend(ridge, color, tuple(min(1, c * 3.2 + 0.03) for c in color))
    g.set(Base_Color=g.blend(g.times(groove, 0.7), tone, (0.03, 0.035, 0.022)),
          Roughness=g.plus(g.span(hand, 0, 1, rough - 0.08, rough + 0.16), g.plus(g.times(ridge, -0.12), g.times(groove, 0.25))),
          Normal=g.bump(cast, 0.00003))
    return m


def moulded(name, color, rough, scuffed=(0.09, 0.088, 0.085), grain=1500, dust=0.5):
    """Hard black parts: fine moulded grain, scuffed edges, dust in the corners."""
    m = material(name, color, rough)
    g = Graph(m)
    fine = g.noise(grain, 2, 0.55)
    hand = g.smudges(30)
    edge = g.edges(0.0008, 260)
    settled = g.times(g.dirt(0.007), g.times(dust, g.span(g.noise(420, 3, 0.7), 0.35, 0.65)))
    tone = g.blend(g.times(edge, 0.7), g.shade(color, g.span(hand, 0, 1, 0.8, 1.35)), scuffed)
    g.set(Base_Color=g.blend(settled, tone, (0.16, 0.145, 0.125)),
          Roughness=g.plus(g.span(hand, 0, 1, rough - 0.1, rough + 0.16), g.times(settled, 0.3)),
          Normal=g.bump(fine, 0.00002))
    return m


def rubber(name, color=(0.014, 0.0135, 0.013)):
    """Mat and feet: no shine, a pebbled skin and grey dust."""
    m = material(name, color, 0.86, Specular_IOR_Level=0.3)
    g = Graph(m)
    cells = g.add("ShaderNodeTexVoronoi")
    g.put(cells.inputs["Vector"], g.at)
    cells.inputs["Scale"].default_value = 900
    dust = g.span(g.noise(60, 5, 0.7), 0.5, 0.75, 0.0, 0.45)
    g.set(Base_Color=g.blend(dust, color, (0.07, 0.066, 0.06)), Roughness=g.span(g.noise(40, 3), 0.3, 0.7, 0.72, 0.95),
          Normal=g.bump(cells.outputs["Distance"], 0.00005))
    return m


def plaster(color):
    """A painted wall: broad trowel marks, roller stipple and a tone that is never quite the same."""
    m = material("plaster", color, 0.92)
    g = Graph(m)
    trowel = g.noise((5.0, 5.0, 9.0), 4, 0.55, 0.5)
    stipple = g.noise(230, 4, 0.65)
    grit = g.span(g.noise(520, 2, 0.5), 0.6, 0.72)
    height = g.plus(g.times(trowel, 9.0), g.plus(stipple, g.times(grit, 0.5)))
    tone = g.plus(g.span(trowel, 0.3, 0.7, 0.94, 1.03), g.span(stipple, 0.3, 0.7, -0.03, 0.02))
    g.set(Base_Color=g.shade(color, tone), Roughness=g.span(trowel, 0.3, 0.7, 0.78, 0.97), Normal=g.bump(height, 0.00042))
    return m


def gilt(name, color=(0.83, 0.58, 0.25)):
    """Gold leaf on red clay, which shows where the edges are rubbed, and in the thin lines between two leaves."""
    m = material(name, color, 0.3, 1.0)
    g = Graph(m)
    x, _, _ = g.parts()
    hand = g.smudges(22)
    rubbed = g.edges(0.0016, 130)
    joint = g.span(g.math("PINGPONG", g.plus(g.math("DIVIDE", x, 0.085), g.times(g.noise(60, 2), 0.05)), 0.5), 0.0, 0.012, 0.6, 0.0)
    clay = g.math("ADD", g.times(rubbed, 0.85), g.times(joint, hand), clamp=True)
    g.set(Base_Color=g.blend(clay, g.shade(color, g.span(hand, 0, 1, 0.78, 1.05)), (0.2, 0.045, 0.02)),
          Metallic=g.invert(g.times(clay, 0.9)), Roughness=g.plus(g.span(hand, 0, 1, 0.2, 0.46), g.times(clay, 0.3)),
          Normal=g.bump(g.noise(300, 4, 0.6), 0.00006))
    return m


def vinyl():
    """Fine rings with wider bands between songs, a little dust, and a wiped patch here and there."""
    m = material("vinyl", (0.0025, 0.0025, 0.003), 0.27, Specular_IOR_Level=0.2, Coat_Weight=0.06, Coat_Roughness=0.2)
    g = Graph(m)
    length = g.add("ShaderNodeVectorMath", operation="LENGTH")
    g.put(length.inputs[0], g.at)
    radius = length.outputs["Value"]
    wave = g.math("SINE", g.times(radius, 5200.0))
    bands = g.add("ShaderNodeTexNoise", noise_dimensions="1D")
    bands.inputs["Scale"].default_value = 160
    g.put(bands.inputs["W"], radius)
    rings = g.add("ShaderNodeBump")
    rings.inputs["Strength"].default_value, rings.inputs["Distance"].default_value = 0.22, 0.0004
    g.put(rings.inputs["Height"], wave)
    wiped = g.smudges(20)
    dust = g.span(g.noise(900, 1, 0.5), 0.77, 0.79, 0.0, 0.35)
    g.set(Base_Color=g.blend(dust, (0.0025, 0.0025, 0.003), (0.1, 0.095, 0.085)), Normal=rings.outputs["Normal"],
          Roughness=g.plus(g.span(bands.outputs[0], 0, 1, 0.2, 0.42), g.span(wiped, 0, 1, -0.03, 0.05)))
    return m


def art_paper(name, mask, channel, texture=False):
    """Plain white where the app puts a picture: the render then holds only the light falling on it.

    No shine, because the app multiplies this area by the picture's colours. The mask pass marks where it is visible.
    """
    m = material(name, (0.8, 0.8, 0.8), 1.0, Specular_IOR_Level=0.0)
    aov = m.node_tree.nodes.new("ShaderNodeOutputAOV")
    aov.aov_name = mask
    aov.inputs["Color"].default_value = [float(i == channel) for i in range(3)] + [1.0]
    if texture:
        paper_texture(m)
    return m


def paper_texture(m):
    """Fine fibres, slight unevenness, and the faint ring that a record presses into its sleeve."""
    g = Graph(m)
    color = tuple(g.shader.inputs["Base Color"].default_value)[:3]
    fibres = g.noise(420, 5, 0.7)
    handled = g.noise(26, 4, 0.6)
    tone = g.plus(g.span(fibres, 0.3, 0.7, 0.92, 1.05), g.span(handled, 0.3, 0.7, -0.035, 0.02))
    g.set(Base_Color=g.shade(color, tone), Normal=g.bump(g.plus(fibres, g.times(handled, 1.5)), 0.0002))


def brushed(name, color, rough):
    """Metal brushed along X: thin streaks, a highlight drawn out across them, fingerprints and bright edges."""
    m = material(name, color, rough, 1.0, Anisotropic=0.6)
    g = Graph(m)
    streaks = g.noise((6.0, 1500.0, 1500.0), 3)
    scratches = g.span(g.noise((14.0, 420.0, 420.0), 2, 0.7, 0.3), 0.66, 0.74)
    hand = g.smudges(13)
    corner = g.dirt(0.012)
    edge = g.edges(0.0009, 220)
    tone = g.shade(color, g.plus(g.span(hand, 0, 1, 1.01, 0.965), g.span(streaks, 0.3, 0.7, -0.07, 0.06)))
    g.set(Base_Color=g.blend(g.times(corner, 0.55), g.blend(edge, tone, (0.9, 0.88, 0.84)), (0.22, 0.2, 0.17)),
          Roughness=g.plus(g.plus(g.span(streaks, 0, 1, rough - 0.09, rough + 0.11), g.span(hand, 0, 1, -0.012, 0.03)),
                           g.times(scratches, -0.1)),
          Normal=g.bump(g.plus(streaks, scratches), 0.00002))
    return m


def blown_glass(name, color):
    """Pressed glass: slight waves, and a haze of dust towards the lower rim."""
    m = material(name, color, 0.12, Transmission_Weight=1.0, IOR=1.08)
    g = Graph(m)
    _, _, z = g.parts()
    haze = g.times(g.span(z, 0.2, 0.08), g.span(g.noise(90, 4, 0.65), 0.35, 0.7))
    g.set(Roughness=g.plus(g.span(g.smudges(24), 0, 1, 0.06, 0.16), g.times(haze, 0.16)), Normal=g.bump(g.noise(34, 2), 0.0005))
    return m


def braided(name, color=(0.018, 0.014, 0.012)):
    """Cloth around a cable: two threads that cross."""
    m = material(name, color, 0.82, Sheen_Weight=0.4)
    g = Graph(m)
    x, y, z = g.parts()
    along, up = g.times(g.plus(x, g.times(y, 0.4)), 2600.0), g.times(z, 2600.0)
    weave = g.math("MAXIMUM", g.math("SINE", g.plus(along, up)), g.math("SINE", g.math("SUBTRACT", along, up)))
    g.set(Base_Color=g.blend(g.span(weave, -0.2, 1.0), g.shade(color, 0.4), g.shade(color, 2.2)),
          Normal=g.bump(g.span(weave, -0.2, 1.0), 0.0003))
    return m


def glow(name, color, strength):
    return material(name, color, Emission_Color=(*color, 1), Emission_Strength=strength)
