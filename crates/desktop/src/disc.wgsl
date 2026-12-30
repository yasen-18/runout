struct Scene {
    size: vec2f,
    centre: vec2f,
    radius: f32,
    angle: f32,
    padding: vec2f,
}

@group(0) @binding(0) var<uniform> scene: Scene;

const SHADOW = 0.12;

@vertex
fn vertex(@builtin(vertex_index) index: u32) -> @builtin(position) vec4f {
    let corner = vec2f(f32(index & 1u), f32(index >> 1u)) * 2.0 - 1.0;
    let pixel = scene.centre + corner * scene.radius * (1.0 + SHADOW + 0.01);
    let clip = pixel / scene.size * 2.0 - 1.0;
    return vec4f(clip.x, -clip.y, 0.0, 1.0);
}

// Share of a pixel inside an edge `distance` pixels away (positive = inside).
fn inside(distance: f32) -> f32 {
    return clamp(distance + 0.5, 0.0, 1.0);
}

// Colours are display values, not linear light: the desktop compositor blends display values,
// so premultiplying has to happen after encoding or soft edges come out too bright.
@fragment
fn fragment(@builtin(position) position: vec4f) -> @location(0) vec4f {
    let offset = position.xy - scene.centre;
    let distance = length(offset);
    let radius = scene.radius;

    let c = cos(scene.angle);
    let s = sin(scene.angle);
    let turned = vec2f(offset.x * c + offset.y * s, -offset.x * s + offset.y * c);

    // Highlights stay put while the record turns under them.
    let sheen = pow(abs(dot(offset / max(distance, 1.0), normalize(vec2f(1.0, -0.6)))), 12.0);
    let groove = 0.5 + 0.5 * sin(distance * 1.6);
    var colour = vec3f(0.055 + 0.02 * groove + 0.16 * sheen);

    let label = inside(radius * 0.34 - distance);
    colour = mix(colour, vec3f(0.85, 0.36, 0.20), label);

    let stripe = inside(radius * 0.012 - abs(turned.y))
        * inside(turned.x - radius * 0.40)
        * inside(radius * 0.94 - turned.x);
    let dot_mark = inside(radius * 0.035 - length(turned - vec2f(radius * 0.22, 0.0)));
    colour = mix(colour, vec3f(0.96), max(stripe, dot_mark));

    let record = inside(radius - distance) * inside(distance - radius * 0.025);
    let fade = clamp(1.0 - (distance / radius - 1.0) / SHADOW, 0.0, 1.0);
    let shadow = 0.45 * fade * fade * inside(distance - radius * 0.5);

    return vec4f(colour * record, record + shadow * (1.0 - record));
}
