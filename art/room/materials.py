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


def timber(name, dark, light, rough, coat=0.0, line=None, ring=0.006, pith=(0.03, -0.06), lean=0.03, board=None, waves=3.0,
           band=0.012, streaks=0.6, veins=0.5, late=0.35, pores=0.55, fibre=0.25, worn=None, wear=0.0012):
    """Solid wood, with the grain along X. Growth rings lie around the middle of a tree that runs past the thing, so a top
    shows arches, a side shows lines and a cut end shows rings, each by itself.

    Sizes matter: from the wide view a pixel is 0.6 mm of wood, so what should be seen from there is several millimetres wide.

    `ring` is the width of a year, `pith` where the tree's middle is across and above, `lean` how much the trunk tapers, which
    draws the arches, `waves` how crooked it grew. Colour is laid down in bands about `band` wide, as strong as `streaks`, with thin
    `veins` of the colour `line`. `late` is the line that every autumn leaves. `board` is how wide the boards are that the thing
    is glued from. `worn` is the bare wood on the edges.
    """
    m = material(name, light, rough)
    g = Graph(m)
    x, y, z = g.parts()
    # Two things of the same wood are two pieces of it
    piece = g.add("ShaderNodeObjectInfo").outputs["Random"]
    along = g.plus(x, g.times(piece, 9.0))
    y = g.plus(y, g.span(piece, 0, 1, -0.02, 0.02))
    tone, slope, seam = 0.0, lean, None
    if board:
        # Every board comes from another part of the tree
        across = g.math("DIVIDE", y, board)
        number = g.math("FLOOR", across)
        chance = g.add("ShaderNodeTexWhiteNoise", noise_dimensions="1D")
        g.put(chance.inputs["W"], number)
        luck = g.parts(chance.outputs["Color"])
        y = g.plus(g.times(g.math("SUBTRACT", g.math("FRACT", across), 0.5), board), g.span(luck[0], 0, 1, -0.035, 0.035))
        z = g.plus(z, g.span(luck[1], 0, 1, -0.02, 0.02))
        along = g.plus(along, g.times(luck[2], 7.0))
        # Laid head to tail, as a joiner does
        slope = g.times(lean, g.math("SUBTRACT", g.times(g.math("GREATER_THAN", luck[2], 0.5), 2.0), 1.0))
        tone = g.span(luck[1], 0, 1, -0.13, 0.13)
        seam = g.span(g.math("PINGPONG", across, 0.5), 0.0, 0.0035, 1.0, 0.0)
    at = g.joined(along, y, g.plus(z, g.times(x, slope)))
    # Slow bends along the tree move the rings by a few millimetres
    bends = g.add("ShaderNodeTexNoise")
    g.put(bends.inputs["Vector"], g.mapped((2.2, 9.0, 9.0), vector=at))
    bends.inputs["Scale"].default_value, bends.inputs["Detail"].default_value = 1.0, 4.0
    bend = g.add("ShaderNodeVectorMath", operation="MULTIPLY_ADD")
    g.put(bend.inputs[0], bends.outputs["Color"])
    bend.inputs[1].default_value = (0.0, ring * waves, ring * waves)
    g.put(bend.inputs[2], at)
    _, by, bz = g.parts(bend.outputs[0])
    from_pith = g.math("SQRT", g.plus(g.math("POWER", g.math("SUBTRACT", by, pith[0]), 2.0),
                                      g.math("POWER", g.math("SUBTRACT", bz, pith[1]), 2.0)))
    years = g.math("DIVIDE", from_pith, ring)
    season = g.math("FRACT", years)
    # No two years are alike: some are pale, some dark
    year = g.add("ShaderNodeTexWhiteNoise", noise_dimensions="1D")
    g.put(year.inputs["W"], g.math("FLOOR", years))
    # Wood grows pale in spring and darkens to a hard line in autumn
    autumn = g.times(g.span(season, 0.45, 0.9), g.span(season, 1.0, 0.92))
    autumn = g.times(autumn, g.span(year.outputs["Value"], 0, 1, 0.3, 1.0))
    # Heartwood takes colour in bands that follow the rings, come and go along the board, and have a darker middle
    bands = g.noise(1.0, 4, 0.55, vector=g.joined(g.times(along, 1.3), g.math("DIVIDE", from_pith, band), g.times(y, 9.0)))
    band_now = g.span(bands, 0.4, 0.62)
    thin = g.noise(1.0, 3, 0.6, vector=g.joined(g.times(along, 2.1), g.math("DIVIDE", from_pith, band * 0.3), g.times(y, 14.0)))
    vein = g.times(g.span(thin, 0.54, 0.68), g.span(band_now, 0, 1, 0.35, 1.0))
    # Fibres, coarse ones for the wide view and fine ones for the close one
    coarse = g.span(g.noise((4.0, 210.0, 210.0), 3, 0.6, vector=at), 0.3, 0.7, -0.5, 0.5)
    fine = g.span(g.noise((11.0, 760.0, 760.0), 2, 0.6, vector=at), 0.3, 0.7, -0.5, 0.5)
    threads = g.plus(g.times(coarse, 0.65), g.times(fine, 0.45))
    depth = g.plus(g.plus(g.times(autumn, late), g.times(band_now, streaks)), g.plus(g.times(threads, fibre), tone))
    color = g.blend(g.math("ADD", depth, 0.0, clamp=True), light, dark)
    color = g.blend(g.math("MULTIPLY", vein, veins, clamp=True), color, line or tuple(c * 0.35 for c in dark))
    # Pores: dark dashes of a few millimetres to a few centimetres, most of them in the spring wood
    dashes = g.noise((34.0, 620.0, 620.0), 2, 0.5, vector=at)
    pore = g.times(g.span(dashes, 0.39, 0.29), g.span(autumn, 0.0, 0.8, 1.0, 0.35))
    color = g.shade(color, g.span(pore, 0, 1, 1.0, 1.0 - pores))
    # Dark bands are denser and take a better polish, which is what makes wood shimmer as one walks past
    hand = g.smudges(9)
    rough_now = g.plus(g.plus(g.span(hand, 0, 1, rough - 0.07, rough + 0.11), g.times(band_now, -0.07)),
                       g.plus(g.times(pore, 0.3), g.times(threads, 0.12)))
    height = g.math("SUBTRACT", g.plus(g.times(autumn, 0.25), g.times(threads, 0.22)), pore)
    if seam:
        color = g.shade(color, g.span(seam, 0, 1, 1.0, 0.35))
        height = g.math("SUBTRACT", height, g.times(seam, 1.6))
    edge = g.edges(wear, 120)
    color = g.blend(g.times(edge, 0.7), color, worn or tuple(min(1, c * 1.4 + 0.02) for c in light))
    color = g.shade(color, g.span(g.dirt(0.012), 0, 1, 1.0, 0.55))
    g.set(Base_Color=color, Roughness=g.plus(rough_now, g.times(edge, 0.15)), Normal=g.bump(height, 0.00016))
    if coat:
        # Lacquer: sinks into the pores and is rubbed off on the edges, never quite even
        g.set(Coat_Weight=g.times(coat, g.invert(edge)), Coat_Roughness=g.span(hand, 0, 1, 0.09, 0.28),
              Coat_Normal=g.bump(height, 0.00005))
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
    g.set(Base_Color=g.shade(color, g.span(hand, 0, 1, 1.02, 0.96)), Roughness=g.span(hand, 0, 1, rough - 0.02, rough + 0.07),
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
    g.set(Base_Color=g.shade(color, tone), Roughness=g.span(trowel, 0.3, 0.7, 0.78, 0.97), Normal=g.bump(height, 0.0008))
    return m


def painted_brick(color):
    """An old brick wall under many coats of white paint: soft courses, joints of uneven depth, chips, pits and drips."""
    m = material("brick", color, 0.6)
    g = Graph(m)
    x, _, z = g.parts()
    # Masons are not machines: joints wander and no brick lies quite straight
    wander = g.add("ShaderNodeTexNoise")
    g.put(wander.inputs["Vector"], g.at)
    wander.inputs["Scale"].default_value, wander.inputs["Detail"].default_value = 9.0, 4.0
    off = g.parts(wander.outputs["Color"])
    # Broken edges, a few millimetres deep
    crumbs = g.add("ShaderNodeTexNoise")
    g.put(crumbs.inputs["Vector"], g.at)
    crumbs.inputs["Scale"].default_value, crumbs.inputs["Detail"].default_value = 55.0, 5.0
    bit = g.parts(crumbs.outputs["Color"])
    face = g.joined(g.plus(g.plus(x, g.span(off[0], 0, 1, -0.012, 0.012)), g.span(bit[0], 0, 1, -0.006, 0.006)),
                    g.plus(g.plus(z, g.span(off[1], 0, 1, -0.008, 0.008)), g.span(bit[1], 0, 1, -0.005, 0.005)), 0.0)
    wall = g.add("ShaderNodeTexBrick", offset=0.5, offset_frequency=2)
    g.put(wall.inputs["Vector"], face)
    for key, value in (("Scale", 1.0), ("Brick Width", 0.25), ("Row Height", 0.081), ("Mortar Size", 0.0075), ("Mortar Smooth", 1.0),
                       ("Bias", 0.0), ("Color1", (0, 0, 0, 1)), ("Color2", (1, 1, 1, 1)), ("Mortar", (0.5, 0.5, 0.5, 1))):
        wall.inputs[key].default_value = value
    joint, luck = wall.outputs["Fac"], g.parts(wall.outputs["Color"])[0]
    # Some joints were filled flush, others lost their mortar
    filled = g.span(g.noise((5.0, 5.0, 8.0), 3, 0.6), 0.36, 0.62, 0.08, 1.0)
    joint = g.times(g.span(joint, 0.0, 1.0), filled)
    joint = g.times(joint, g.times(joint, g.math("SUBTRACT", 3.0, g.times(joint, 2.0))))  # rounded shoulders
    lumps = g.noise(26, 4, 0.55, 0.4)
    skin = g.noise(190, 4, 0.62)
    pits = g.span(g.noise((75.0, 75.0, 120.0), 2, 0.5), 0.27, 0.21)
    strokes = g.noise((16.0, 1.0, 330.0), 2, 0.6)
    height = g.plus(g.plus(g.times(joint, -1.25), g.times(lumps, 2.1)),
                    g.plus(g.plus(g.times(skin, 0.5), g.times(strokes, 0.16)), g.plus(g.times(pits, -0.8), g.times(luck, 0.5))))
    grey = g.plus(g.times(joint, 0.1), g.times(pits, 0.12))
    tone = g.plus(g.span(luck, 0, 1, 0.94, 1.03), g.plus(g.span(lumps, 0.3, 0.7, -0.04, 0.03), g.times(grey, -1.0)))
    g.set(Base_Color=g.shade(color, tone), Roughness=g.plus(g.span(g.smudges(6), 0, 1, 0.46, 0.68), g.times(joint, 0.15)),
          Normal=g.bump(height, 0.0026))
    return m


def concrete(color=(0.17, 0.155, 0.14), pale=(0.4, 0.375, 0.345)):
    """A polished slab: clouds of light and dark, chalky blooms, hairline scratches, small holes, and a shine that comes and goes."""
    m = material("concrete", color, 0.35)
    g = Graph(m)
    clouds = g.noise(3.2, 7, 0.62, 1.1)
    small = g.noise(17, 6, 0.66, 0.6)
    grit = g.noise(520, 3, 0.65)
    sand = g.span(g.noise(210, 2, 0.5), 0.6, 0.7)
    tone = g.plus(g.times(g.span(clouds, 0.3, 0.7), 0.62), g.times(g.span(small, 0.28, 0.72), 0.38))
    body = g.blend(tone, tuple(c * 0.62 for c in color), tuple(c * 1.35 for c in color))
    # Where water dried, lime came up in smears
    bloom = g.times(g.span(g.noise((4.5, 7.0, 1.0), 7, 0.68, 1.6), 0.55, 0.72), g.span(small, 0.35, 0.65, 0.15, 1.0))
    body = g.blend(g.times(bloom, 0.75), body, pale)
    body = g.shade(body, g.plus(g.span(grit, 0.3, 0.7, 0.86, 1.12), g.times(sand, -0.12)))
    holes = g.span(g.noise(170, 1, 0.4), 0.235, 0.205)
    scratch = 0.0
    for turn, place in ((0.4, 3.0), (1.3, 11.0), (2.5, 23.0)):
        line = g.add("ShaderNodeMapping")
        g.put(line.inputs["Vector"], g.at)
        line.inputs["Rotation"].default_value = (0, 0, turn)
        line.inputs["Location"].default_value = (place, 0, 0)
        scratch = g.plus(g.span(g.noise((2.2, 360.0, 1.0), 1, 0.3, 0.1, vector=line.outputs["Vector"]), 0.76, 0.8), scratch)
    body = g.shade(body, g.plus(g.span(holes, 0, 1, 1.0, 0.35), g.times(scratch, 0.22)))
    shine = g.plus(g.span(clouds, 0.3, 0.7, 0.2, 0.42), g.plus(g.times(bloom, 0.3), g.span(grit, 0.3, 0.7, -0.05, 0.06)))
    height = g.plus(g.plus(g.times(small, 0.5), g.times(grit, 0.1)), g.plus(g.times(holes, -1.5), g.times(scratch, -0.12)))
    g.set(Base_Color=body, Roughness=g.plus(shine, g.times(holes, 0.4)), Normal=g.bump(height, 0.00035), Specular_IOR_Level=0.55)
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


def vinyl(label=0.05, radius=0.1505):
    """Grooves scatter light across themselves and hardly along, so every lamp draws a fan from the middle to the rim. Loud and quiet
    parts shine differently, songs are parted by smooth bands, and the rim and the run-out around the label are bare."""
    black = (0.004, 0.0038, 0.0038)
    m = material("vinyl", black, 0.3, Specular_IOR_Level=0.5)
    g = Graph(m)
    x, y, _ = g.parts()
    out = g.math("SQRT", g.plus(g.math("POWER", x, 2.0), g.math("POWER", y, 2.0)))

    def rings(per_metre, detail=2.0, rough=0.5):
        node = g.add("ShaderNodeTexNoise", noise_dimensions="1D")
        node.inputs["Scale"].default_value, node.inputs["Detail"].default_value = per_metre, detail
        node.inputs["Roughness"].default_value = rough
        g.put(node.inputs["W"], out)
        return node.outputs[0]

    first, last = label + 0.0115, radius - 0.0035
    bare = g.math("ADD", g.span(out, first + 0.0003, first, 0, 1), g.span(out, last - 0.0003, last, 0, 1), clamp=True)
    for share in (0.2, 0.41, 0.6, 0.83):
        away = g.math("ABSOLUTE", g.math("SUBTRACT", out, first + (last - first) * share))
        bare = g.math("MAXIMUM", bare, g.span(away, 0.0006, 0.0003, 0, 0.6))
    loud = g.plus(g.times(g.span(rings(190, 3), 0.3, 0.7), 0.6), g.times(g.span(rings(1500, 2), 0.3, 0.7), 0.4))
    hand = g.smudges(20)
    dust = g.span(g.noise(900, 1, 0.5), 0.765, 0.785, 0.0, 0.3)
    grooved = g.plus(g.span(loud, 0, 1, 0.3, 0.43), g.span(hand, 0, 1, -0.02, 0.05))
    plain = g.span(hand, 0, 1, 0.12, 0.2)
    rough_now = g.plus(g.times(grooved, g.invert(bare)), g.times(plain, bare))
    tangent = g.add("ShaderNodeTangent", direction_type="RADIAL", axis="Z").outputs[0]
    g.set(Base_Color=g.blend(dust, g.shade(black, g.span(loud, 0, 1, 0.7, 1.5)), (0.1, 0.095, 0.085)), Roughness=rough_now,
          Anisotropic=g.times(0.93, g.invert(g.times(bare, 0.8))), Tangent=tangent, Normal=g.bump(rings(2600, 1), 0.000012))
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
