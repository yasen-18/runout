struct View {
    // Pixels to clip space.
    scale: vec2f,
}
@group(0) @binding(0) var<uniform> view: View;

fn to_clip(pixel: vec2f) -> vec4f {
    return vec4f(pixel.x * view.scale.x - 1.0, 1.0 - pixel.y * view.scale.y, 0.0, 1.0);
}

// Corners of a strip: (0,0) (1,0) (0,1) (1,1).
fn corner(index: u32) -> vec2f {
    return vec2f(f32(index & 1u), f32(index >> 1u));
}

struct Speck {
    @builtin(position) position: vec4f,
    @location(0) offset: vec2f,
    @location(1) @interpolate(flat) radius: f32,
    @location(2) @interpolate(flat) alpha: f32,
}

@vertex
fn speck_vertex(
    @builtin(vertex_index) index: u32,
    @location(0) centre: vec2f,
    @location(1) radius: f32,
    @location(2) alpha: f32,
) -> Speck {
    let offset = (corner(index) * 2.0 - 1.0) * (radius + 1.0);
    return Speck(to_clip(centre + offset), offset, radius, alpha);
}

@fragment
fn speck_fragment(in: Speck) -> @location(0) vec4f {
    let softness = 1.0 - smoothstep(in.radius * 0.35, in.radius + 0.8, length(in.offset));
    return vec4f(1.0) * softness * in.alpha;
}

struct Lip {
    @builtin(position) position: vec4f,
    @location(0) above_edge: f32,
    @location(1) height: f32,
}

@vertex
fn lip_vertex(
    @builtin(vertex_index) index: u32,
    @location(0) sides: vec2f,
    @location(1) base: f32,
    @location(2) heights: vec2f,
) -> Lip {
    let at = corner(index);
    // One spare row for the soft top.
    let tallest = max(heights.x, heights.y) + 1.0;
    let above = tallest * (1.0 - at.y);
    let pixel = vec2f(mix(sides.x, sides.y, at.x), base - above);
    return Lip(to_clip(pixel), above, mix(heights.x, heights.y, at.x));
}

@fragment
fn lip_fragment(in: Lip) -> @location(0) vec4f {
    let coverage = clamp(in.height - in.above_edge + 0.5, 0.0, 1.0);
    let depth = clamp((in.height - in.above_edge) / 10.0, 0.0, 1.0);
    let colour = mix(vec3f(1.0), vec3f(0.80, 0.87, 0.96), depth);
    return vec4f(colour, 1.0) * coverage * 0.97;
}

@vertex
fn clear_vertex(
    @builtin(vertex_index) index: u32,
    @location(0) low: vec2f,
    @location(1) high: vec2f,
) -> @builtin(position) vec4f {
    return to_clip(mix(low, high, corner(index)));
}

@fragment
fn clear_fragment() -> @location(0) vec4f {
    return vec4f(0.0);
}
