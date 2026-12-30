//! Three 9-bit colour values sharing one 5-bit exponent, as in `wgpu::TextureFormat::Rgb9e5Ufloat`.

const LARGEST: f32 = 65408.0;

pub fn decode(value: u32) -> [f32; 3] {
    let exponent = (value >> 27) as i32;
    let scale = f32::from_bits(((exponent - 15 - 9 + 127) as u32) << 23);
    [0, 9, 18].map(|shift| ((value >> shift) & 511) as f32 * scale)
}

pub fn encode(colour: [f32; 3]) -> u32 {
    let colour = colour.map(|value| {
        // False for NaN too, which becomes 0.
        if value > 0.0 { value.min(LARGEST) } else { 0.0 }
    });
    let largest = colour.into_iter().fold(0.0, f32::max);
    let floor_log2 = (largest.to_bits() >> 23) as i32 - 127;
    let mut exponent = floor_log2.max(-16) + 16;
    let step = |exponent: i32| f32::from_bits(((exponent - 24 + 127) as u32) << 23);
    if (largest / step(exponent)).round() >= 512.0 {
        exponent += 1;
    }
    let scale = 1.0 / step(exponent);
    let [r, g, b] = colour.map(|value| (value * scale).round() as u32);
    r | (g << 9) | (b << 18) | ((exponent as u32) << 27)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn known_values() {
        assert_eq!(decode(encode([1.0, 0.5, 0.25])), [1.0, 0.5, 0.25]);
        assert_eq!(encode([0.0; 3]), 0);
        assert_eq!(decode(u32::MAX), [LARGEST; 3]);
        assert_eq!(decode(encode([1e9, f32::NAN, -3.0])), [LARGEST, 0.0, 0.0]);
    }

    #[test]
    fn round_trip_error_is_within_half_a_step_of_the_brightest_channel() {
        for i in 0..4000 {
            let value = 2f32.powf(i as f32 / 4000.0 * 24.0 - 12.0);
            let colour = [value, value * 0.37, value * 0.011];
            let back = decode(encode(colour));
            for (a, b) in colour.iter().zip(back) {
                assert!((a - b).abs() <= value / 511.0, "{colour:?} became {back:?}");
            }
        }
    }
}
