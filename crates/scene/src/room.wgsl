struct Room {
    // One per light, in the order of the layers.
    weights: array<vec4f, 2>,
    // Centre and radius of the bulb in pixels, and the lamp's weight.
    bulb: vec4f,
    // Exposure factor, log2 of the table's ends, table size.
    tone: vec4f,
    // How far cover, stack and text have faded to their new state.
    fade: vec4f,
    // Cosine and sine of the record's angle, number of lights.
    turn: vec4f,
    // Left, top, width and height in pixels.
    text: vec4f,
    // From pixels to 0..1 on the art: cover, label, picture, recent 0 to 4.
    planes: array<mat3x3f, 8>,
    // Extra light on the cover on the stand, and 1 if the background is left out.
    stand: vec4f,
    // Colour of the text and how dark the edge around it is.
    ink: vec4f,
}

@group(0) @binding(0) var<uniform> room: Room;
@group(0) @binding(1) var layers: texture_2d_array<f32>;
// Layer 0: what `read_masks` in room.rs gives. Layer 1, only without background: how much of the
// pixel is one of the things, and how dark their shadow is.
@group(0) @binding(2) var masks: texture_2d_array<f32>;
@group(0) @binding(3) var tone_table: texture_3d<f32>;
@group(0) @binding(4) var tone_sampler: sampler;
@group(0) @binding(5) var art_sampler: sampler;
@group(0) @binding(6) var picture: texture_2d<f32>;
@group(0) @binding(7) var cover_from: texture_2d<f32>;
@group(0) @binding(8) var cover_to: texture_2d<f32>;
@group(0) @binding(9) var recent_from_0: texture_2d<f32>;
@group(0) @binding(10) var recent_from_1: texture_2d<f32>;
@group(0) @binding(11) var recent_from_2: texture_2d<f32>;
@group(0) @binding(12) var recent_from_3: texture_2d<f32>;
@group(0) @binding(13) var recent_from_4: texture_2d<f32>;
@group(0) @binding(14) var recent_to_0: texture_2d<f32>;
@group(0) @binding(15) var recent_to_1: texture_2d<f32>;
@group(0) @binding(16) var recent_to_2: texture_2d<f32>;
@group(0) @binding(17) var recent_to_3: texture_2d<f32>;
@group(0) @binding(18) var recent_to_4: texture_2d<f32>;

// One triangle that covers the screen; the scissor rectangle cuts it down.
@vertex
fn vertex(@builtin(vertex_index) index: u32) -> @builtin(position) vec4f {
    let corner = vec2f(f32((index << 1u) & 2u), f32(index & 2u));
    return vec4f(corner * 2.0 - 1.0, 0.0, 1.0);
}

struct Spot {
    at: vec2f,
    // Change per pixel to the right and down, for choosing the mip level. Worked out rather than
    // taken from neighbouring pixels, which belong to other things at the edges.
    dx: vec2f,
    dy: vec2f,
}

fn spot(plane: u32, position: vec2f) -> Spot {
    let m = room.planes[plane];
    let p = m * vec3f(position, 1.0);
    let at = p.xy / p.z;
    return Spot(at, (m[0].xy - at * m[0].z) / p.z, (m[1].xy - at * m[1].z) / p.z);
}

// Clockwise on screen, where y points down: the art is looked up turned the other way.
fn turned(v: vec2f) -> vec2f {
    return vec2f(v.x * room.turn.x + v.y * room.turn.y, v.y * room.turn.x - v.x * room.turn.y);
}

// Printed ink is never perfectly black.
fn ink(colour: vec4f) -> vec3f {
    return colour.rgb * 0.97 + 0.012;
}

fn cover(s: Spot) -> vec3f {
    var colour = ink(textureSampleGrad(cover_from, art_sampler, s.at, s.dx, s.dy));
    if room.fade.x > 0.0 {
        colour = mix(colour, ink(textureSampleGrad(cover_to, art_sampler, s.at, s.dx, s.dy)), room.fade.x);
    }
    return colour;
}

fn recent(index: u32, s: Spot) -> vec3f {
    var from_: vec4f;
    var to: vec4f;
    switch index {
        case 0u: {
            from_ = textureSampleGrad(recent_from_0, art_sampler, s.at, s.dx, s.dy);
            to = textureSampleGrad(recent_to_0, art_sampler, s.at, s.dx, s.dy);
        }
        case 1u: {
            from_ = textureSampleGrad(recent_from_1, art_sampler, s.at, s.dx, s.dy);
            to = textureSampleGrad(recent_to_1, art_sampler, s.at, s.dx, s.dy);
        }
        case 2u: {
            from_ = textureSampleGrad(recent_from_2, art_sampler, s.at, s.dx, s.dy);
            to = textureSampleGrad(recent_to_2, art_sampler, s.at, s.dx, s.dy);
        }
        case 3u: {
            from_ = textureSampleGrad(recent_from_3, art_sampler, s.at, s.dx, s.dy);
            to = textureSampleGrad(recent_to_3, art_sampler, s.at, s.dx, s.dy);
        }
        default: {
            from_ = textureSampleGrad(recent_from_4, art_sampler, s.at, s.dx, s.dy);
            to = textureSampleGrad(recent_to_4, art_sampler, s.at, s.dx, s.dy);
        }
    }
    return mix(ink(from_), ink(to), room.fade.y);
}

// Soft light around the bulb: what a lens and the eye add. Sizes in bulb radii.
fn glow(position: vec2f) -> vec3f {
    let offset = (position - room.bulb.xy) / room.bulb.z;
    let d = dot(offset, offset);
    let light = 0.35 * exp(-d / 1.8) + 0.085 * exp(-d / 10.0) + 0.018 * exp(-d / 70.0);
    return light * room.bulb.w * vec3f(1.0, 0.42, 0.13);
}

fn display(colour: vec3f) -> vec3f {
    let size = room.tone.w;
    let stops = log2(max(colour * room.tone.x, vec3f(1e-10)));
    let place = clamp((stops - room.tone.y) / (room.tone.z - room.tone.y), vec3f(0.0), vec3f(1.0));
    return textureSampleLevel(tone_table, tone_sampler, (place * (size - 1.0) + 0.5) / size, 0.0).rgb;
}

// Fixed noise of one display step, so that dark, soft gradients do not show bands.
fn dither(position: vec2f) -> f32 {
    return (fract(52.9829189 * fract(dot(position, vec2f(0.06711056, 0.00583715)))) - 0.5) / 255.0;
}

fn shade(position: vec2f, mask: vec4f) -> vec4f {
    let pixel = vec2i(position);
    var things = 1.0;
    var shadow = 0.0;
    if room.stand.w > 0.0 {
        let cut = textureLoad(masks, pixel, 1, 0);
        things = cut.r;
        shadow = cut.g;
        if things == 0.0 {
            return vec4f(0.0, 0.0, 0.0, shadow);
        }
    }
    var light = vec3f(0.0);
    for (var i = 0u; i < u32(room.turn.z); i++) {
        light += textureLoad(layers, pixel, i, 0).rgb * room.weights[i / 4u][i % 4u];
    }
    // The picture areas are white in the room, so the colour there is light times art.
    if mask.r > 0.0 {
        light *= mix(vec3f(1.0), cover(spot(0u, position)) * room.stand.rgb, mask.r);
    }
    if mask.g > 0.0 {
        let s = spot(1u, position);
        let label = Spot(turned(s.at - 0.5) + 0.5, turned(s.dx), turned(s.dy));
        light *= mix(vec3f(1.0), cover(label), mask.g);
    }
    if mask.b > 0.0 {
        let s = spot(2u, position);
        let art = ink(textureSampleGrad(picture, art_sampler, s.at, s.dx, s.dy));
        light *= mix(vec3f(1.0), art, mask.b);
    }
    // Packed by `pack_recent` in room.rs.
    let packed = u32(round(mask.a * 255.0));
    if packed > 0u {
        let index = (packed - 1u) / 40u;
        let share = f32((packed - 1u) % 40u + 1u) / 40.0;
        light *= mix(vec3f(1.0), recent(index, spot(3u + index, position)), share);
    }
    let colour = saturate(display(light + glow(position)) + dither(position));
    return vec4f(colour * things, things + (1.0 - things) * shadow);
}

@fragment
fn fragment_room(@builtin(position) position: vec4f) -> @location(0) vec4f {
    return shade(position.xy, textureLoad(masks, vec2i(position.xy), 0, 0));
}

@fragment
fn fragment_label(@builtin(position) position: vec4f) -> @location(0) vec4f {
    let mask = textureLoad(masks, vec2i(position.xy), 0, 0);
    if mask.g == 0.0 {
        discard;
    }
    return shade(position.xy, mask);
}

// ---------------------------------------------------------------- finished picture to screen

@group(0) @binding(0) var finished: texture_2d<f32>;

@fragment
fn fragment_copy(@builtin(position) position: vec4f) -> @location(0) vec4f {
    return textureLoad(finished, vec2i(position.xy), 0);
}

// ---------------------------------------------------------------- title and artist

// How much of each pixel is text and, over a wallpaper, how much is the soft edge around it.
// Old words in layer 0, new ones in layer 1.
@group(0) @binding(1) var words: texture_2d_array<f32>;

@fragment
fn fragment_text(@builtin(position) position: vec4f) -> @location(0) vec4f {
    let pixel = vec2i(position.xy - room.text.xy);
    let share = mix(textureLoad(words, pixel, 0, 0).rg, textureLoad(words, pixel, 1, 0).rg, room.fade.z);
    return vec4f(room.ink.rgb * share.r, share.r + (1.0 - share.r) * share.g * room.ink.a);
}
