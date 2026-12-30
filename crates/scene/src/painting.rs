//! Our own small paintings for the frame on the wall: hills at dusk for the evening and green hills
//! for the day. The user's photo replaces them.

use crate::state::Picture;

/// Same proportions as the picture in the room.
const WIDTH: u32 = 408;
const HEIGHT: u32 = 564;

fn mix(a: [f64; 3], b: [f64; 3], t: f64) -> [f64; 3] {
    std::array::from_fn(|i| a[i] + (b[i] - a[i]) * t.clamp(0.0, 1.0))
}

struct Palette {
    sky: [[f64; 3]; 2],
    sun: [f64; 3],
    /// Far to near.
    hills: [[f64; 3]; 4],
}

pub fn dusk() -> Picture {
    paint(&Palette {
        sky: [[0.16, 0.22, 0.25], [0.86, 0.62, 0.40]],
        sun: [0.96, 0.82, 0.60],
        hills: [
            [0.62, 0.45, 0.36],
            [0.40, 0.31, 0.29],
            [0.22, 0.21, 0.21],
            [0.10, 0.12, 0.12],
        ],
    })
}

pub fn meadow() -> Picture {
    paint(&Palette {
        sky: [[0.62, 0.74, 0.74], [0.93, 0.90, 0.76]],
        sun: [0.99, 0.96, 0.84],
        hills: [
            [0.60, 0.70, 0.58],
            [0.44, 0.58, 0.40],
            [0.29, 0.44, 0.28],
            [0.17, 0.29, 0.19],
        ],
    })
}

fn paint(palette: &Palette) -> Picture {
    let mut pixels = Vec::with_capacity((WIDTH * HEIGHT * 4) as usize);
    for y in 0..HEIGHT {
        for x in 0..WIDTH {
            let (u, v) = (
                f64::from(x) / f64::from(WIDTH),
                f64::from(y) / f64::from(HEIGHT),
            );
            let colour = colour(palette, u, v);
            pixels.extend(colour.map(|value| (value * 255.0).round().clamp(0.0, 255.0) as u8));
            pixels.push(255);
        }
    }
    Picture::new(WIDTH, HEIGHT, pixels).expect("four bytes for every pixel")
}

fn colour(palette: &Palette, u: f64, v: f64) -> [f64; 3] {
    let sky = mix(palette.sky[0], palette.sky[1], (v / 0.62).powf(1.6));
    let sun = ((u - 0.66).powi(2) + ((v - 0.50) * 1.38).powi(2)).sqrt();
    let mut colour = mix(
        sky,
        palette.sun,
        ((0.075 - sun) / 0.004 + 0.5).clamp(0.0, 1.0),
    );
    let hills = [
        (0.60, 0.030, 5.1, 0.4),
        (0.68, 0.040, 3.7, 2.1),
        (0.77, 0.050, 4.6, 4.0),
        (0.88, 0.035, 2.9, 1.2),
    ];
    for ((level, size, rate, phase), shade) in hills.into_iter().zip(palette.hills) {
        let ridge = level
            + size * (u * rate + phase).sin()
            + size * 0.35 * (u * rate * 2.7 + phase * 1.9).sin();
        colour = mix(colour, shade, (v - ridge) / 0.003 + 0.5);
    }
    // Uneven paint, so that it does not look like flat shapes.
    let brush =
        (u * 61.0 + (v * 23.0).sin() * 2.0).sin() * (v * 97.0 + (u * 17.0).sin() * 3.0).sin();
    colour.map(|value| value * (1.0 + 0.035 * brush))
}
