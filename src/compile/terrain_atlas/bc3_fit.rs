use super::expand565;
use crate::compile::texture::bc1::quantize_terrain_pair;

const MAX_CODES: [u16; 3] = [31, 63, 31];
const SHIFTS: [u16; 3] = [0, 5, 11];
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
    block: &mut [u8; 16],
) {
    let fit = fit_two_colors(colors, pair);
    block[8..10].copy_from_slice(&fit.endpoints[0].to_le_bytes());
    block[10..12].copy_from_slice(&fit.endpoints[1].to_le_bytes());
    block[12..].copy_from_slice(&fit.indices.to_le_bytes());
}

fn fit_two_colors(colors: &[[f64; 3]; 16], pair: [[f64; 3]; 2]) -> RgbFit {
    let pattern = colors.map(|sample| usize::from(sample != pair[0]));
    let second_count = pattern.iter().sum::<usize>() as f64;
    let counts = [16.0 - second_count, second_count];
    let samples = pair.map(|color| color.map(|value| f64::from(value as f32 / 255.0) * 255.0));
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

    // The projected extremes are the two input colors. When their nearest
    // codes coincide on a channel, the range fit uses the outer codes.
    let axis: [f64; 3] = std::array::from_fn(|i| (samples[0][i] - samples[1][i]) * weights[i]);
    let major = [2, 1, 0]
        .into_iter()
        .reduce(|a, b| if axis[b].abs() > axis[a].abs() { b } else { a })
        .unwrap();
    let mut range = [0; 2];
    for (i, (&shift, &max)) in SHIFTS.iter().zip(&MAX_CODES).enumerate() {
        let scaled = samples.map(|sample| sample[i] * f64::from(max) / 255.0);
        let mut codes = scaled.map(f64::round_ties_even);
        if codes[0] == codes[1] {
            let upper = usize::from(axis[major] < 0.0);
            codes[upper] = scaled[upper].ceil();
            codes[1 - upper] = scaled[1 - upper].floor();
        }
        for endpoint in 0..2 {
            range[endpoint] |= (codes[endpoint] as u16) << shift;
        }
    }
    range.sort_unstable_by(|a, b| b.cmp(a));

    let [mut a, mut b] = quantize_terrain_pair(
        samples.map(|[b, g, r]| [r / 255.0, g / 255.0, b / 255.0]),
        counts,
    );
    let mut order = [0, 2, 3, 1];
    if a < b {
        std::mem::swap(&mut a, &mut b);
        order.reverse();
    }
    let search = write([a, b], select(fit(rgb_palette([a, b])), order));
    let range_error = write(range, select(fit(rgb_palette(range)), [0, 2, 3, 1])).error;
    if search.error <= range_error {
        return search;
    }
    let [a, b] = range.map(|endpoint| {
        std::array::from_fn::<_, 3, _>(|i| {
            f64::from((endpoint >> SHIFTS[i]) & MAX_CODES[i]) * 255.0 / f64::from(MAX_CODES[i])
        })
    });
    let palette = [
        a,
        b,
        std::array::from_fn(|i| (2.0 * a[i] + b[i]) / 3.0),
        std::array::from_fn(|i| (a[i] + 2.0 * b[i]) / 3.0),
    ];
    write(range, select(fit(palette), [0, 2, 3, 1]))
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
            &mut block,
        );
        assert_eq!(
            &block[8..],
            &[0x97, 0x48, 0x59, 0x40, 0x9a, 0x9a, 0xa5, 0x65]
        );
    }
}
