use super::expand565;
use crate::compile::texture::bc1::{quantize_terrain_pair, range_terrain_rgb};

const LEGACY_WEIGHTS: [f32; 3] = [0.082, 0.6094, 0.3086];

#[derive(Clone, Copy)]
struct RgbFit {
    endpoints: [u16; 2],
    indices: u32,
    error: f64,
}

pub(super) fn write_two_color_rgb(
    colors: &[[f64; 3]; 16],
    pair: [[f64; 3]; 2],
    normalized: &[[f64; 3]; 16],
    block: &mut [u8; 16],
) {
    let fit = fit_two_colors(colors, pair, normalized);
    block[8..].copy_from_slice(&fit);
}

fn fit_two_colors(
    colors: &[[f64; 3]; 16],
    pair: [[f64; 3]; 2],
    normalized: &[[f64; 3]; 16],
) -> [u8; 8] {
    let pattern = colors.map(|sample| usize::from(sample != pair[0]));
    let second_count = pattern.iter().sum::<usize>() as f64;
    let counts = [16.0 - second_count, second_count];
    // Keep the mip filter's single-precision rounding when it still gives two colors.
    let filtered_pair = [
        normalized[0],
        normalized[pattern.iter().position(|&i| i == 1).unwrap()],
    ];
    let points = if normalized
        .iter()
        .zip(pattern)
        .all(|(&color, index)| color == filtered_pair[index])
    {
        filtered_pair.map(|color| color.map(|value| f64::from(value as f32)))
    } else {
        pair.map(|color| color.map(|value| f64::from(value as f32 / 255.0)))
    };
    let samples = points.map(|color| color.map(|value| value * 255.0));
    let weights = LEGACY_WEIGHTS.map(f64::from);
    let fit = |palette: [[f64; 3]; 4]| {
        samples.map(|sample| {
            palette.map(|color| {
                let [b, g, r] = std::array::from_fn(|i| (sample[i] - color[i]) * weights[i]);
                (r * r + g * g) + b * b
            })
        })
    };
    let select = |errors: [[f64; 4]; 2], order: [usize; 4]| {
        errors.map(|values| {
            let mut best = order[0];
            for candidate in order[1..].iter().copied() {
                if values[candidate] < values[best] {
                    best = candidate;
                }
            }
            (best, values[best])
        })
    };
    let write = |[a, b]: [u16; 2], selectors: [(usize, f64); 2]| {
        let error = counts[0] * selectors[0].1 + counts[1] * selectors[1].1;
        if a == b {
            let (endpoints, indices) = if a == u16::MAX {
                ([a, 0], 0)
            } else {
                ([a + 1, b], 0x5555_5555)
            };
            return RgbFit {
                endpoints,
                indices,
                error,
            };
        }
        let indices = pattern.iter().enumerate().fold(0, |indices, (i, &sample)| {
            indices | (selectors[sample].0 as u32) << (2 * i)
        });
        RgbFit {
            endpoints: [a, b],
            indices,
            error,
        }
    };

    let [mut a, mut b] = quantize_terrain_pair(points.map(|[b, g, r]| [r, g, b]), counts);
    let mut order = [0, 2, 3, 1];
    if a < b {
        std::mem::swap(&mut a, &mut b);
        order.reverse();
    }
    let search = write([a, b], select(fit(rgb_palette([a, b])), order));
    let range = range_terrain_rgb(normalized);
    let endpoints = [
        u16::from_le_bytes([range[0], range[1]]),
        u16::from_le_bytes([range[2], range[3]]),
    ];
    let range_error = write(endpoints, select(fit(rgb_palette(endpoints)), [0, 2, 3, 1])).error;
    if search.error <= range_error {
        let mut bytes = [0; 8];
        bytes[..2].copy_from_slice(&search.endpoints[0].to_le_bytes());
        bytes[2..4].copy_from_slice(&search.endpoints[1].to_le_bytes());
        bytes[4..].copy_from_slice(&search.indices.to_le_bytes());
        bytes
    } else {
        range
    }
}

fn rgb_palette(endpoints: [u16; 2]) -> [[f64; 3]; 4] {
    let [high, low] = endpoints.map(|value| expand565(value).map(u16::from));
    [
        high,
        low,
        std::array::from_fn(|i| (2 * high[i] + low[i]) / 3),
        std::array::from_fn(|i| (high[i] + 2 * low[i]) / 3),
    ]
    .map(|color| color.map(f64::from))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn two_color_mip_preserves_rounding_at_the_atlas_corner() {
        let pair = [[0.380859375, 0.4462890625, 0.4755859375], [0.0; 3]];
        let mut colors = [pair[1]; 16];
        colors[0] = pair[0];
        let mut normalized = [[0.0; 3]; 16];
        normalized[0] =
            [0x3ac3_c3c4, 0x3ae5_6566, 0x3af4_7475].map(|bits| f64::from(f32::from_bits(bits)));
        assert_eq!(
            fit_two_colors(&colors, pair, &normalized),
            [0x20, 0x08, 0, 0, 0x55, 0x55, 0x55, 0x55]
        );
    }

    #[test]
    fn two_color_fit_compares_adjacent_codes_using_the_packed_palette() {
        let colors = std::array::from_fn(|i| {
            if (45892 >> i) & 1 == 1 {
                [204.0, 8.0, 68.0]
            } else {
                [193.0, 13.0, 73.0]
            }
        });
        let mut block = [0; 16];
        write_two_color_rgb(
            &colors,
            [[193.0, 13.0, 73.0], [204.0, 8.0, 68.0]],
            &colors.map(|color| color.map(|channel| f64::from(channel as f32 / 255.0))),
            &mut block,
        );
        assert_eq!(
            &block[8..],
            &[0x97, 0x48, 0x59, 0x40, 0x9a, 0x9a, 0xa5, 0x65]
        );
    }

    #[test]
    fn two_color_mip_uses_projected_range_at_an_rgb565_midpoint() {
        let pair = [[49.0, 86.0, 117.0], [64.5, 98.5, 127.5]];
        let colors = std::array::from_fn(|i| pair[usize::from(i >= 12)]);
        let normalized = colors.map(|color| color.map(|channel| f64::from(channel as f32 / 255.0)));
        let mut block = [0; 16];
        write_two_color_rgb(&colors, pair, &normalized, &mut block);
        assert_eq!(
            &block[8..],
            &[0x08, 0x7b, 0xa6, 0x72, 0x55, 0x55, 0x55, 0x00]
        );
    }
}
