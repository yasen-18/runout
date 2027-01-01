struct Room {
    // One per light, in the order of the layers.
    weights: array<vec4f, 2>,
    // Centre and radius of the bulb in pixels, and the lamp's weight.
    bulb: vec4f,
    // Exposure factor, log2 of the table's ends, table size.
    tone: vec4f,
    // How far cover, stack and text have faded to their new state, and 1 if lyrics are only behind
    // the label.
    fade: vec4f,
    // Cosine and sine of the record's angle, number of lights, and within how many pixels an edge
    // pixel of a cover finds one that is all cover.
    turn: vec4f,
    // Left, top, width and height in pixels.
    text: vec4f,
    // From pixels to 0..1 on the art: cover, label, picture, recent 0 to 4.
    planes: array<mat3x3f, 8>,
    // The part of the screen with pictures of its own for every number of records in the stack: left,
    // top, width and height in pixels.
    stack: vec4f,
    // Extra light on the cover on the stand, and 1 if the background is left out.
    stand: vec4f,
    // Colour of the text and how dark the edge around it is.
    ink: vec4f,
    // Left, top, right and bottom of the frame on the wall in pixels.
    frame: vec4f,
    // From pixels to 0..1 on the top of the volume knob.
    knob: mat3x3f,
    // Left, top, width and height in pixels of the part around it.
    knob_area: vec4f,
    // Cosine and sine of its angle, clockwise from the top, and how much it is lit up.
    knob_turn: vec4f,
}

@group(0) @binding(0) var<uniform> room: Room;
@group(0) @binding(1) var layers: texture_2d_array<f32>;
// Layer 0: what `areas` in pictures.rs gives, and in alpha how much of the pixel is one of the
// things. Layer 1, only without background: how much of the
// pixel is one of the things, and how dark their shadow is.
@group(0) @binding(2) var masks: texture_2d_array<f32>;
@group(0) @binding(3) var tone_table: texture_3d<f32>;
@group(0) @binding(4) var tone_sampler: sampler;
@group(0) @binding(5) var art_sampler: sampler;
@group(0) @binding(6) var picture: texture_2d<f32>;
@group(0) @binding(7) var cover_from: texture_2d<f32>;
@group(0) @binding(8) var cover_to: texture_2d<f32>;
// The sleeves of the stack, lowest first.
@group(0) @binding(9) var recent_0: texture_2d<f32>;
@group(0) @binding(10) var recent_1: texture_2d<f32>;
@group(0) @binding(11) var recent_2: texture_2d<f32>;
@group(0) @binding(12) var recent_3: texture_2d<f32>;
@group(0) @binding(13) var recent_4: texture_2d<f32>;
// The lights around the stack with so many records in it: only that part of the screen, or the same
// as `layers` with all of them.
@group(0) @binding(14) var stack_layers: texture_2d_array<f32>;
// Only that part of the screen. Layer 0: what `sleeves` in pictures.rs gives, and alpha as in
// `masks`. Layer 1: as in `masks`.
@group(0) @binding(15) var stack_masks: texture_2d_array<f32>;

// The same lights, but with the top of the knob covered in the paint of its mark. Only the part around it.
@group(0) @binding(16) var knob_layers: texture_2d_array<f32>;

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

fn recent(index: u32, position: vec2f) -> vec3f {
    let s = spot(3u + index, position);
    switch index {
        case 0u: { return ink(textureSampleGrad(recent_0, art_sampler, s.at, s.dx, s.dy)); }
        case 1u: { return ink(textureSampleGrad(recent_1, art_sampler, s.at, s.dx, s.dy)); }
        case 2u: { return ink(textureSampleGrad(recent_2, art_sampler, s.at, s.dx, s.dy)); }
        case 3u: { return ink(textureSampleGrad(recent_3, art_sampler, s.at, s.dx, s.dy)); }
        default: { return ink(textureSampleGrad(recent_4, art_sampler, s.at, s.dx, s.dy)); }
    }
}

// What the sleeves leave of the light, for a pixel of `stack_masks`.
fn sleeves(packed: vec4f, position: vec2f) -> vec3f {
    if packed.g == 0.0 {
        return vec3f(1.0);
    }
    let pair = u32(round(packed.r * 255.0));
    var colour = vec3f(1.0 - packed.g - packed.b) + recent(pair % 8u, position) * packed.g;
    if packed.b > 0.0 {
        colour += recent(pair / 8u, position) * packed.b;
    }
    return colour;
}

fn all_lights(from_: texture_2d_array<f32>, pixel: vec2i) -> vec3f {
    var light = vec3f(0.0);
    for (var i = 0u; i < u32(room.turn.z); i++) {
        light += textureLoad(from_, pixel, i, 0).rgb * room.weights[i / 4u][i % 4u];
    }
    return light;
}

// The mark on the knob and its shine, over the light that is there without them.
fn knob(position: vec2f, light: vec3f) -> vec3f {
    let pixel = vec2i(position) - vec2i(room.knob_area.xy);
    if any(pixel < vec2i(0)) || any(pixel >= vec2i(room.knob_area.zw)) {
        return light;
    }
    let p = room.knob * vec3f(position, 1.0);
    // -1 to 1 across the top of the knob.
    let at = p.xy / p.z * 2.0 - 1.0;
    let distance = length(at);
    let size = 2.0 * max(length(room.knob[0].xy), length(room.knob[1].xy)) / p.z;
    let share = saturate((1.0 - distance) / size + 0.5);
    if share == 0.0 {
        return light;
    }
    let turn = room.knob_turn;
    let along = vec2f(at.x * turn.x + at.y * turn.y, at.y * turn.x - at.x * turn.y);
    let inside = min(0.085 - abs(along.x), min(along.y + 0.86, -0.22 - along.y));
    let mark = saturate(inside / size + 0.5);
    return mix(light, all_lights(knob_layers, pixel), mark) * (1.0 + 0.45 * turn.z * share);
}

fn in_stack(pixel: vec2i) -> bool {
    let at = pixel - vec2i(room.stack.xy);
    return all(at >= vec2i(0)) && all(at < vec2i(room.stack.zw));
}

fn light_at(pixel: vec2i) -> vec3f {
    if !in_stack(pixel) {
        return all_lights(layers, pixel);
    }
    let whole_screen = all(textureDimensions(stack_layers) == textureDimensions(layers));
    return all_lights(stack_layers, select(pixel - vec2i(room.stack.xy), pixel, whole_screen));
}

fn sleeves_at(pixel: vec2i) -> vec4f {
    if !in_stack(pixel) {
        return vec4f(0.0);
    }
    return textureLoad(stack_masks, pixel - vec2i(room.stack.xy), 0, 0);
}

// Only without background: how much of the pixel is one of the things, and how dark their shadow is.
fn cutout_at(pixel: vec2i) -> vec2f {
    if !in_stack(pixel) {
        return textureLoad(masks, pixel, 1, 0).rg;
    }
    return textureLoad(stack_masks, pixel - vec2i(room.stack.xy), 1, 0).rg;
}

fn all_cover(pixel: vec2i) -> bool {
    let packed = sleeves_at(pixel);
    let share = max(textureLoad(masks, pixel, 0, 0).r, packed.g + packed.b);
    return min(share, cutout_at(pixel).r) > 0.999;
}

// The light on the nearest pixels that are all cover, and in w whether there are any.
fn light_on_cover(pixel: vec2i) -> vec4f {
    let last = vec2i(textureDimensions(masks)) - 1;
    for (var ring = 1; ring <= i32(room.turn.w); ring++) {
        var sum = vec4f(0.0);
        for (var y = -ring; y <= ring; y++) {
            // All of the first and last row, and only the ends of the others.
            let across = select(2 * ring, 1, abs(y) == ring);
            for (var x = -ring; x <= ring; x += across) {
                let other = pixel + vec2i(x, y);
                if all(other >= vec2i(0)) && all(other <= last) && all_cover(other) {
                    sum += vec4f(light_at(other), 1.0);
                }
            }
        }
        if sum.w > 0.0 {
            return vec4f(sum.rgb / sum.w, 1.0);
        }
    }
    return vec4f(0.0);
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
        let cut = cutout_at(pixel);
        things = cut.r;
        shadow = cut.g;
        if things == 0.0 {
            return vec4f(0.0, 0.0, 0.0, shadow);
        }
    }
    var light = light_at(pixel);
    var on_stand = mask.r;
    var packed = sleeves_at(pixel);
    if things < 1.0 && (on_stand > 0.0 || packed.g > 0.0) {
        // The light here is partly that of the background, which is left out.
        let own = light_on_cover(pixel);
        if own.w > 0.0 {
            light = own.rgb;
            on_stand = select(0.0, 1.0, on_stand > 0.0);
            packed = vec4f(packed.r, packed.gb / max(packed.g + packed.b, 1e-3), 0.0);
        }
    }
    light = knob(position, light);
    light *= sleeves(packed, position);
    // The picture areas are white in the room, so the colour there is light times art.
    if on_stand > 0.0 {
        light *= mix(vec3f(1.0), cover(spot(0u, position)) * room.stand.rgb, on_stand);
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

// ---------------------------------------------------------------- lyrics

struct Lyrics {
    // Their middle on the screen and half their size, in pixels.
    place: vec4f,
    // Cosine and sine of how far they lean back, how far the eye is from them in pixels, and how many
    // samples a pixel needs.
    tilt: vec4f,
    // Colour of the text and how strong the edge around it is.
    ink: vec4f,
    // Colour of the edge, and how solid everything is.
    edge: vec4f,
    // How much of layers 0 and 1 to show, and how many pixels lower than drawn.
    layers: vec4f,
}

@group(0) @binding(0) var<uniform> lyrics: Lyrics;
@group(0) @binding(2) var smooth_sampler: sampler;

// The room they are in, and its things before and after a change of the stack.
@group(1) @binding(0) var<uniform> behind: Room;
@group(1) @binding(1) var things: texture_2d_array<f32>;
@group(1) @binding(2) var stack_from: texture_2d_array<f32>;
@group(1) @binding(3) var stack_to: texture_2d_array<f32>;

fn verse(layer: u32, at: vec2f, down: f32) -> vec2f {
    // Between pixels while it slides or is turned.
    let place = vec2f(at.x, at.y - down) / (2.0 * lyrics.place.zw) + 0.5;
    if any(place < vec2f(0.0)) || any(place > vec2f(1.0)) {
        return vec2f(0.0);
    }
    return textureSampleLevel(words, smooth_sampler, place, layer, 0.0).rg;
}

fn sleeve_or_thing(masks_: texture_2d_array<f32>, at: vec2i) -> f32 {
    let mask = textureLoad(masks_, at, 0, 0);
    return max(mask.a, mask.g + mask.b);
}

// Where the line of sight through a point on the screen meets the leaning paper.
fn on_paper(position: vec2f) -> vec2f {
    let offset = position - lyrics.place.xy;
    let lean = lyrics.tilt;
    let down = offset.y * lean.z / (lean.x * lean.z + offset.y * lean.y);
    return vec2f(offset.x * (1.0 - down * lean.y / lean.z), down);
}

// How much of the pixel shows what is behind all things.
fn uncovered(position: vec2f) -> f32 {
    let pixel = vec2i(position);
    let mask = textureLoad(things, pixel, 0, 0);
    if behind.fade.w > 0.0 {
        return 1.0 - mask.g;
    }
    // Nearest to the camera the cover on the stand is only in the masks for the art.
    var covered = max(mask.a, mask.r);
    let at = pixel - vec2i(behind.stack.xy);
    if all(at >= vec2i(0)) && all(at < vec2i(behind.stack.zw)) {
        covered = max(mask.r, mix(sleeve_or_thing(stack_from, at), sleeve_or_thing(stack_to, at), behind.fade.y));
    }
    let inside = min(position - behind.frame.xy, behind.frame.zw - position);
    return (1.0 - covered) * (1.0 - saturate(min(inside.x, inside.y) + 0.5));
}

@fragment
fn fragment_lyrics(@builtin(position) position: vec4f) -> @location(0) vec4f {
    let free = uncovered(position.xy);
    if free <= 0.0 {
        return vec4f(0.0);
    }
    // Leaning packs several rows of the paper into one pixel.
    let taps = i32(lyrics.tilt.w);
    var share = vec2f(0.0);
    for (var i = 0; i < taps; i++) {
        let down = (f32(i) + 0.5) / f32(taps) - 0.5;
        let at = on_paper(position.xy + vec2f(0.0, down));
        // Mostly there is only one of the two.
        if lyrics.layers.x > 0.0 {
            share += verse(0u, at, lyrics.layers.z) * lyrics.layers.x;
        }
        if lyrics.layers.y > 0.0 {
            share += verse(1u, at, lyrics.layers.w) * lyrics.layers.y;
        }
    }
    share /= f32(taps);
    let edge = (1.0 - share.r) * share.g * lyrics.ink.a;
    let solid = lyrics.edge.a * free;
    return vec4f(lyrics.ink.rgb * share.r + lyrics.edge.rgb * edge, share.r + edge) * solid;
}
