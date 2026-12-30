//! Crops and shrinks pictures, with every smaller size the GPU samples from.
//!
//! On the processor, because the graphics driver keeps the memory of the many small render passes
//! this would take: over 100 MB after a few songs.

use std::sync::OnceLock;

use glam::DVec2;

use crate::resample::{Axis, resample};
use crate::state::Picture;

/// Steps from black to white in the table back to sRGB, fine enough for its steep dark end.
const STEPS: usize = 1 << 16;

struct Tables {
    to_linear: [f32; 256],
    to_srgb: Vec<u8>,
}

fn tables() -> &'static Tables {
    static TABLES: OnceLock<Tables> = OnceLock::new();
    TABLES.get_or_init(|| Tables {
        to_linear: std::array::from_fn(|i| {
            let value = i as f32 / 255.0;
            if value <= 0.04045 {
                value / 12.92
            } else {
                ((value + 0.055) / 1.055).powf(2.4)
            }
        }),
        to_srgb: (0..STEPS)
            .map(|i| {
                let value = i as f32 / (STEPS - 1) as f32;
                let encoded = if value <= 0.003_130_8 {
                    value * 12.92
                } else {
                    1.055 * value.powf(1.0 / 2.4) - 0.055
                };
                (encoded * 255.0).round() as u8
            })
            .collect(),
    })
}

/// Part of a picture, given as offset and size in 0..1, as RGBA in the wanted size. Then each half
/// size down to a single pixel.
pub fn levels(picture: &Picture, size: (u32, u32), part: (DVec2, DVec2)) -> Vec<Vec<u8>> {
    let tables = tables();
    let (width, height) = picture.size();
    let row_bytes = width as usize * 4;
    let axis = |length: u32, wanted: u32, offset: f64, share: f64| {
        let length_f = f64::from(length);
        let scale = f64::from(wanted) / (length_f * share);
        Axis::new(
            length as usize,
            wanted as usize,
            length_f * offset,
            scale,
            1.0,
        )
    };
    let mut linear: Vec<[f32; 3]> = Vec::with_capacity(size.0 as usize * size.1 as usize);
    resample::<3>(
        &axis(width, size.0, part.0.x, part.1.x),
        &axis(height, size.1, part.0.y, part.1.y),
        width as usize,
        |y, row| {
            let bytes = &picture.pixels()[y * row_bytes..][..row_bytes];
            for (pixel, bytes) in row.iter_mut().zip(bytes.as_chunks::<4>().0) {
                *pixel = std::array::from_fn(|i| tables.to_linear[usize::from(bytes[i])]);
            }
        },
        |_, row| linear.extend_from_slice(row),
    );

    let mut levels = vec![packed(&linear)];
    let mut size = size;
    while size != (1, 1) {
        let half = ((size.0 / 2).max(1), (size.1 / 2).max(1));
        let width = size.0 as usize;
        let mut smaller = Vec::with_capacity(half.0 as usize * half.1 as usize);
        resample::<3>(
            &axis(size.0, half.0, 0.0, 1.0),
            &axis(size.1, half.1, 0.0, 1.0),
            width,
            |y, row| row.copy_from_slice(&linear[y * width..][..width]),
            |_, row| smaller.extend_from_slice(row),
        );
        levels.push(packed(&smaller));
        (linear, size) = (smaller, half);
    }
    levels
}

fn packed(linear: &[[f32; 3]]) -> Vec<u8> {
    let table = &tables().to_srgb;
    let encode = |value: f32| table[(value * (STEPS - 1) as f32 + 0.5) as usize % STEPS];
    linear
        .iter()
        .flat_map(|pixel| [encode(pixel[0]), encode(pixel[1]), encode(pixel[2]), 255])
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::geometry::square_crop;

    fn levels(picture: &Picture, side: u32) -> Vec<Vec<u8>> {
        let (width, height) = picture.size();
        super::levels(picture, (side, side), square_crop(width, height))
    }

    fn filled(width: u32, height: u32, colour: impl Fn(u32, u32) -> [u8; 3]) -> Picture {
        let pixels = (0..width * height).flat_map(|i| {
            let [r, g, b] = colour(i % width, i / width);
            [r, g, b, 255]
        });
        Picture::new(width, height, pixels.collect()).expect("size matches")
    }

    #[test]
    fn a_square_of_the_right_size_stays_exactly_as_it_is() {
        let picture = filled(16, 16, |x, y| [(x * 17) as u8, (y * 17) as u8, 3]);
        assert_eq!(levels(&picture, 16)[0], picture.pixels());
    }

    #[test]
    fn every_level_is_there_and_keeps_a_plain_colour() {
        for side in [1, 2, 7, 491] {
            let levels = levels(&filled(640, 640, |_, _| [200, 90, 5]), side);
            assert_eq!(levels.len() as u32, side.ilog2() + 1);
            for (i, level) in levels.iter().enumerate() {
                let size = (side as usize >> i).max(1);
                assert_eq!(level.len(), size * size * 4);
                for pixel in level.as_chunks::<4>().0 {
                    let near = |a: u8, b: u8| a.abs_diff(b) <= 1;
                    assert!(near(pixel[0], 200) && near(pixel[1], 90) && near(pixel[2], 5));
                }
            }
        }
    }

    #[test]
    fn wide_and_tall_pictures_keep_their_middle() {
        let wide = filled(40, 20, |x, _| {
            if (10..30).contains(&x) {
                [255; 3]
            } else {
                [0; 3]
            }
        });
        assert_eq!(levels(&wide, 20)[0], vec![255; 20 * 20 * 4]);
        let tall = filled(20, 40, |_, y| {
            if (10..30).contains(&y) {
                [255; 3]
            } else {
                [0; 3]
            }
        });
        assert_eq!(levels(&tall, 20)[0], vec![255; 20 * 20 * 4]);
    }

    #[test]
    fn a_picture_that_is_not_square_gets_every_level() {
        let picture = filled(30, 50, |_, _| [9, 80, 160]);
        let all = super::levels(&picture, (12, 5), (DVec2::ZERO, DVec2::ONE));
        let sizes: Vec<usize> = all.iter().map(|level| level.len() / 4).collect();
        assert_eq!(sizes, [12 * 5, 6 * 2, 3, 1]);
    }

    #[test]
    fn mixing_happens_in_light_not_in_encoded_values() {
        // Half black, half white is 188 in sRGB, not 128.
        let stripes = filled(64, 64, |x, _| if x % 2 == 0 { [0; 3] } else { [255; 3] });
        let last = levels(&stripes, 64).pop().expect("levels");
        assert!(last[0].abs_diff(188) <= 3, "{}", last[0]);
    }
}
