//! Scales pictures row by row, so only a few rows are ever unpacked.

use std::collections::VecDeque;

/// For each output pixel along one axis: the first source pixel and the weights from there on.
pub struct Axis(Vec<(usize, Vec<f32>)>);

impl Axis {
    /// `origin` is the source position of the output's edge, `scale` output pixels per source
    /// pixel. The tent filter blends when enlarging and averages when shrinking.
    /// `softness` is its smallest half width in source pixels; 1 leaves an unscaled picture as is.
    pub fn new(source: usize, output: usize, origin: f64, scale: f64, softness: f64) -> Self {
        let reach = (1.0 / scale).max(softness);
        let last = source as f64 - 1.0;
        Self(
            (0..output)
                .map(|i| {
                    let centre = (origin + (i as f64 + 0.5) / scale - 0.5).clamp(0.0, last);
                    let first = (centre - reach).ceil().max(0.0);
                    let end = (centre + reach).floor().min(last);
                    let mut weights: Vec<f32> = (first as usize..=end as usize)
                        .map(|at| (1.0 - (at as f64 - centre).abs() / reach).max(0.0) as f32)
                        .collect();
                    let sum: f32 = weights.iter().sum();
                    weights.iter_mut().for_each(|weight| *weight /= sum);
                    (first as usize, weights)
                })
                .collect(),
        )
    }
}

/// `read(y, row)` fills one source row; `write(y, row)` receives each output row in order.
pub fn resample<const CHANNELS: usize>(
    columns: &Axis,
    rows: &Axis,
    source_width: usize,
    mut read: impl FnMut(usize, &mut [[f32; CHANNELS]]),
    mut write: impl FnMut(usize, &[[f32; CHANNELS]]),
) {
    let width = columns.0.len();
    let mut source = vec![[0.0; CHANNELS]; source_width];
    let mut output = vec![[0.0; CHANNELS]; width];
    // Source rows already scaled across, oldest first.
    let mut ready: VecDeque<(usize, Vec<[f32; CHANNELS]>)> = VecDeque::new();
    let mut spare = Vec::new();

    for (y, (first, weights)) in rows.0.iter().enumerate() {
        while ready.front().is_some_and(|(row, _)| row < first) {
            spare.extend(ready.pop_front().map(|(_, row)| row));
        }
        for wanted in *first..first + weights.len() {
            if ready.back().is_some_and(|(row, _)| *row >= wanted) {
                continue;
            }
            read(wanted, &mut source);
            let mut row = spare.pop().unwrap_or_else(|| vec![[0.0; CHANNELS]; width]);
            for (pixel, (start, weights)) in row.iter_mut().zip(&columns.0) {
                *pixel = weighted(&source[*start..], weights);
            }
            ready.push_back((wanted, row));
        }
        output.fill([0.0; CHANNELS]);
        for ((_, row), weight) in ready.iter().zip(weights) {
            for (sum, pixel) in output.iter_mut().zip(row) {
                for (sum, value) in sum.iter_mut().zip(pixel) {
                    *sum += value * weight;
                }
            }
        }
        write(y, &output);
    }
}

fn weighted<const CHANNELS: usize>(pixels: &[[f32; CHANNELS]], weights: &[f32]) -> [f32; CHANNELS] {
    let mut sum = [0.0; CHANNELS];
    for (pixel, weight) in pixels.iter().zip(weights) {
        for (sum, value) in sum.iter_mut().zip(pixel) {
            *sum += value * weight;
        }
    }
    sum
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::geometry::Fit;

    fn scale(source: &[f32], size: (u32, u32), screen: (u32, u32)) -> Vec<f32> {
        let fit = Fit::cover(size, screen);
        let axis = |source: u32, output: u32, origin| {
            Axis::new(source as usize, output as usize, origin, fit.scale, 1.0)
        };
        let mut output = Vec::new();
        resample::<1>(
            &axis(size.0, screen.0, fit.origin.x),
            &axis(size.1, screen.1, fit.origin.y),
            size.0 as usize,
            |y, row| {
                for (x, pixel) in row.iter_mut().enumerate() {
                    pixel[0] = source[y * size.0 as usize + x];
                }
            },
            |_, row| output.extend(row.iter().map(|pixel| pixel[0])),
        );
        output
    }

    #[test]
    fn the_same_size_changes_nothing() {
        let source: Vec<f32> = (0..30).map(|i| (i * 7 % 11) as f32).collect();
        assert_eq!(scale(&source, (6, 5), (6, 5)), source);
    }

    #[test]
    fn a_gradient_stays_a_gradient_and_is_cropped_evenly() {
        // 16 wide, 8 high; an 8x8 screen keeps source columns 4..12.
        let source: Vec<f32> = (0..128).map(|i| (i % 16) as f32).collect();
        let output = scale(&source, (16, 8), (8, 8));
        for (i, value) in output.iter().enumerate() {
            assert!((value - (i % 8 + 4) as f32).abs() < 1e-5);
        }
        // Enlarged 2x, positions fall between source pixels.
        let output = scale(&source, (16, 8), (32, 16));
        assert!((output[15] - 7.25).abs() < 1e-5, "{}", output[15]);
    }

    #[test]
    fn shrinking_averages() {
        let source: Vec<f32> = (0..64 * 64)
            .map(|i| ((i % 64 + i / 64) % 2) as f32)
            .collect();
        let output = scale(&source, (64, 64), (16, 16));
        assert!(output.iter().all(|value| (value - 0.5).abs() < 0.05));
    }
}
