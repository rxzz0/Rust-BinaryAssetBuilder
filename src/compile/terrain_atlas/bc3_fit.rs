use super::{Pixel, expand565};

const MAX_CODES: [u16; 3] = [31, 63, 31];
const SHIFTS: [u16; 3] = [0, 5, 11];
const RGB_WEIGHTS: [f64; 3] = [0.082 * 0.082, 0.6094 * 0.6094, 0.3086 * 0.3086];
const EPSILON: f64 = 1e-8;

#[derive(Clone, Copy)]
struct RgbFit {
    endpoints: [u16; 2],
    indices: u32,
    error: f64,
}

pub(super) fn fit_rgb(colors: &[[f64; 3]; 16], block: &mut [u8; 16]) {
    let original = rgb_endpoints(block);
    let original_error = score(colors, original, true).error;
    let luminance = |[b, g, r]: [f64; 3]| 29.0 * b + 150.0 * g + 77.0 * r;
    let (mut light, mut dark) = (colors[0], colors[0]);
    for &color in &colors[1..] {
        if luminance(color) > luminance(light) {
            light = color;
        }
        if luminance(color) < luminance(dark) {
            dark = color;
        }
    }

    // With two source colors, both can have their own RGB565 endpoint.
    // Quantize against the expanded channel values, with ties going up.
    let two_colors = colors.iter().all(|color| *color == light || *color == dark);
    if two_colors {
        let endpoints = [pack_nearest(light), pack_nearest(dark)];
        if endpoints[0] != endpoints[1] {
            write_rgb(score(colors, endpoints, false), block);
            return;
        }
    }

    let mut best = score(colors, [pack(light), pack(dark)], true);
    for _ in 0..6 {
        let Some(endpoints) = least_squares(colors, best.indices) else {
            break;
        };
        let fit = score(colors, endpoints, true);
        if fit.error >= best.error - EPSILON {
            break;
        }
        best = fit;
    }
    // Require the fitted ramp to improve the starting encoding before
    // searching neighboring RGB565 codes. This preserves existing ties.
    if best.error >= original_error - EPSILON {
        refine_rgb_indices(colors, original, block);
    } else {
        let best = refine_rgb_endpoints(colors, best);
        // Score endpoints with the rounded ramp and write indices using
        // the truncated interpolation of the final packed endpoints.
        write_rgb(score(colors, best.endpoints, false), block);
    }
    fit_narrow_rgb(colors, block);
    if two_colors {
        // Both samples quantize to the same endpoint. An adjacent endpoint
        // pair can still distinguish them using the interpolated colors.
        let current = rgb_endpoints(block);
        let best = refine_rgb_jointly(colors, score(colors, current, true), current);
        if best.endpoints != current {
            write_rgb(score(colors, best.endpoints, false), block);
        }
    }
    refine_black_endpoint_fit(colors, block);
    refine_filtered_rgb(colors, block);
}

fn refine_filtered_rgb(colors: &[[f64; 3]; 16], block: &mut [u8; 16]) {
    let indices = u32::from_le_bytes(block[12..].try_into().unwrap());
    if indices == (indices & 3) * 0x5555_5555
        || !colors.iter().flatten().any(|sample| sample.fract() != 0.0)
    {
        return;
    }
    // Narrow channels use the dedicated fit above. For a wide fractional
    // block, search both endpoints while preserving its selected partition.
    let mut min = colors[0];
    let mut max = colors[0];
    for color in &colors[1..] {
        for (c, &value) in color.iter().enumerate() {
            min[c] = min[c].min(value);
            max[c] = max[c].max(value);
        }
    }
    if [9.0, 5.0, 9.0]
        .into_iter()
        .enumerate()
        .any(|(c, step)| max[c] - min[c] <= step)
    {
        return;
    }
    let error = |ends, rounded| {
        let palette = rgb_palette(ends, rounded);
        colors
            .iter()
            .enumerate()
            .map(|(i, &sample)| rgb_error(sample, palette[((indices >> (2 * i)) & 3) as usize]))
            .sum::<f64>()
    };
    let original = rgb_endpoints(block);
    let mut best = original;
    let mut best_error = error(original, true);
    let initial_error = error(original, false);
    for channel in 0..3 {
        for (a, b) in [
            (1, 0),
            (-1, 0),
            (0, 1),
            (0, -1),
            (1, 1),
            (-1, -1),
            (1, -1),
            (-1, 1),
        ] {
            let ends = [
                adjust_channel(original[0], channel, a),
                adjust_channel(original[1], channel, b),
            ];
            if ends[0] <= ends[1] {
                continue;
            }
            let rounded_error = error(ends, true);
            if rounded_error < best_error - EPSILON
                && error(ends, false) < initial_error - EPSILON
                && score(colors, ends, false).indices == indices
            {
                best = ends;
                best_error = rounded_error;
            }
        }
    }
    block[8..10].copy_from_slice(&best[0].to_le_bytes());
    block[10..12].copy_from_slice(&best[1].to_le_bytes());
}

fn refine_black_endpoint_fit(colors: &[[f64; 3]; 16], block: &mut [u8; 16]) {
    let [high, low] = rgb_endpoints(block);
    if low != 0 || high == 0 || !colors.contains(&[0.0; 3]) {
        return;
    }
    // At a black atlas edge, adjust the other endpoint while keeping the
    // texels assigned to the same positions on the ramp.
    let mut best = score(colors, [high, low], true);
    let initial_error = score(colors, [high, low], false).error;
    for channel in 0..3 {
        for adjustment in [1, -1] {
            let endpoint = adjust_channel(high, channel, adjustment);
            let candidate = score(colors, [endpoint, low], true);
            if candidate.error < best.error - EPSILON
                && score(colors, [endpoint, low], false).error < initial_error - EPSILON
            {
                best = candidate;
            }
        }
    }
    let best = score(colors, best.endpoints, false);
    if best.indices.to_le_bytes() == block[12..] {
        block[8..10].copy_from_slice(&best.endpoints[0].to_le_bytes());
    }
}

fn rgb_endpoints(block: &[u8; 16]) -> [u16; 2] {
    [
        u16::from_le_bytes([block[8], block[9]]),
        u16::from_le_bytes([block[10], block[11]]),
    ]
}

fn adjust_channel(endpoint: u16, channel: usize, adjustment: i16) -> u16 {
    let shift = SHIFTS[channel];
    let max = MAX_CODES[channel];
    let value = (endpoint >> shift) & max;
    let adjusted = value.saturating_add_signed(adjustment).min(max);
    (endpoint & !(max << shift)) | (adjusted << shift)
}

fn refine_rgb_endpoints(colors: &[[f64; 3]; 16], mut best: RgbFit) -> RgbFit {
    for _ in 0..7 {
        let mut next = best;
        for endpoint in 0..2 {
            for direction in [1, -1] {
                for channel in 0..3 {
                    let mut candidate = best.endpoints;
                    candidate[endpoint] = adjust_channel(candidate[endpoint], channel, direction);
                    if candidate[endpoint] != best.endpoints[endpoint] {
                        let candidate = score(colors, candidate, true);
                        if candidate.error < next.error - EPSILON {
                            next = candidate;
                        }
                    }
                }
            }
        }
        if next.error >= best.error - EPSILON {
            break;
        }
        best = next;
    }
    best
}

fn fit_narrow_rgb(colors: &[[f64; 3]; 16], block: &mut [u8; 16]) {
    // A narrow two-channel block can stall when changing one endpoint at a
    // time. Try both endpoints together when the samples span at most one
    // step on the finest RGB565 channel.
    let mut max = colors[0];
    let mut min = colors[0];
    for color in &colors[1..] {
        for (c, &sample) in color.iter().enumerate() {
            max[c] = max[c].max(sample);
            min[c] = min[c].min(sample);
        }
    }
    let varying = std::array::from_fn(|c| max[c] > min[c]);
    if varying == [true; 3] {
        fit_rgb_near_center(colors, min, max, block);
        return;
    }
    if (0..3).any(|c| max[c] - min[c] > 4.0) {
        return;
    }
    let (first, second, constant) = match varying {
        [false, true, true] => (1, 2, 0),
        [true, false, true] => (0, 2, 1),
        [true, true, false] => (0, 1, 2),
        _ => return,
    };
    let high = pack(max);
    let low = pack(min);
    let offsets = [0, 1, -1];
    let original = rgb_endpoints(block);
    let mut best = score(colors, original, true);
    for high_first in offsets {
        let a = adjust_channel(high, first, high_first);
        for low_first in offsets {
            let b = adjust_channel(low, first, low_first);
            for high_second in offsets {
                let high = adjust_channel(a, second, high_second);
                for low_second in offsets {
                    let low = adjust_channel(b, second, low_second);
                    let candidate = score(colors, [high, low], true);
                    if candidate.error < best.error - EPSILON {
                        best = candidate;
                    }
                }
            }
        }
    }

    // The interpolated ramp can represent a constant channel more closely
    // when the two endpoints straddle its value on the RGB565 grid.
    let [high, low] = best.endpoints;
    for high_offset in offsets {
        let high = adjust_channel(high, constant, high_offset);
        for low_offset in offsets {
            let low = adjust_channel(low, constant, low_offset);
            let candidate = score(colors, [high, low], true);
            if candidate.error < best.error - EPSILON {
                best = candidate;
            }
        }
    }
    let best = refine_rgb_jointly(colors, best, best.endpoints);
    if best.endpoints != original {
        write_rgb(score(colors, best.endpoints, false), block);
    }
}

fn fit_rgb_near_center(
    colors: &[[f64; 3]; 16],
    min: [f64; 3],
    max: [f64; 3],
    block: &mut [u8; 16],
) {
    let min = pack(min);
    let max = pack(max);
    let center = pack(std::array::from_fn(|c| {
        colors.iter().map(|color| color[c]).sum::<f64>() / colors.len() as f64
    }));
    // If the entire block fits within adjacent codes of the center,
    // test that neighborhood even if the initial fit used distant codes.
    if (0..3).all(|c| {
        let code = |endpoint: u16| (endpoint >> SHIFTS[c]) & MAX_CODES[c];
        code(min).abs_diff(code(center)) <= 1 && code(max).abs_diff(code(center)) <= 1
    }) {
        let current = rgb_endpoints(block);
        let initial = score(colors, current, true);
        let best = refine_rgb_jointly(colors, initial, [center; 2]);
        // Require more than half a channel step of squared error per texel
        // in both palettes before replacing a fit from a different search.
        let rounding_error = RGB_WEIGHTS.iter().sum::<f64>() * 0.25 * colors.len() as f64;
        if best.error + rounding_error < initial.error {
            let final_fit = score(colors, best.endpoints, false);
            if final_fit.error + rounding_error < score(colors, current, false).error {
                write_rgb(final_fit, block);
            }
        }
    }
}

fn refine_rgb_jointly(colors: &[[f64; 3]; 16], mut best: RgbFit, [high, low]: [u16; 2]) -> RgbFit {
    // Quantized RGB565 channels share the same texel index. Changing a
    // channel in isolation can make the score worse even when changing
    // neighboring codes in several channels improves the ramp.
    let lows = adjacent_rgb565(low);
    for high in adjacent_rgb565(high) {
        for low in lows {
            let candidate = score_until(colors, [high, low], true, best.error);
            if candidate.error < best.error - EPSILON {
                best = candidate;
            }
        }
    }
    best
}

fn adjacent_rgb565(endpoint: u16) -> [u16; 27] {
    let offsets = [0, 1, -1];
    std::array::from_fn(|i| {
        let endpoint = adjust_channel(endpoint, 0, offsets[i / 9]);
        let endpoint = adjust_channel(endpoint, 1, offsets[i / 3 % 3]);
        adjust_channel(endpoint, 2, offsets[i % 3])
    })
}

fn write_rgb(best: RgbFit, block: &mut [u8; 16]) {
    block[8..10].copy_from_slice(&best.endpoints[0].to_le_bytes());
    block[10..12].copy_from_slice(&best.endpoints[1].to_le_bytes());
    block[12..].copy_from_slice(&best.indices.to_le_bytes());
}

fn pack_nearest(color: [f64; 3]) -> u16 {
    let initial = pack(color);
    let mut result = 0;
    for (i, &sample) in color.iter().enumerate() {
        let shift = SHIFTS[i];
        let max = MAX_CODES[i];
        let initial = (initial >> shift) & max;
        let mut best = initial;
        let mut best_error = f64::INFINITY;
        for code in initial.saturating_sub(1)..=(initial + 1).min(max) {
            let expanded = expand565(code << shift)[i];
            let error = (f64::from(expanded) - sample).abs();
            if error <= best_error {
                best = code;
                best_error = error;
            }
        }
        result |= best << shift;
    }
    result
}

fn pack(colors: [f64; 3]) -> u16 {
    let channel = |i: usize| {
        let value = colors[i].clamp(0.0, 255.0) * f64::from(MAX_CODES[i]) / 255.0;
        (value.round() as u16) << SHIFTS[i]
    };
    channel(0) | channel(1) | channel(2)
}

fn least_squares(colors: &[[f64; 3]; 16], indices: u32) -> Option<[u16; 2]> {
    let (mut aa, mut ab, mut bb) = (0u32, 0u32, 0u32);
    let mut x = [0.0; 3];
    let mut y = [0.0; 3];
    for (i, color) in colors.iter().enumerate() {
        let a = [3, 0, 2, 1][((indices >> (2 * i)) & 3) as usize];
        let b = 3 - a;
        aa += a * a;
        ab += a * b;
        bb += b * b;
        for c in 0..3 {
            x[c] += f64::from(a) * color[c];
            y[c] += f64::from(b) * color[c];
        }
    }
    let determinant = aa * bb - ab * ab;
    if determinant == 0 {
        return None;
    }
    let scale = 3.0 / f64::from(determinant);
    Some([
        pack(std::array::from_fn(|c| {
            scale * (x[c] * f64::from(bb) - y[c] * f64::from(ab))
        })),
        pack(std::array::from_fn(|c| {
            scale * (y[c] * f64::from(aa) - x[c] * f64::from(ab))
        })),
    ])
}

fn rgb_palette(endpoints: [u16; 2], rounded: bool) -> [[f64; 3]; 4] {
    let [high, low] = endpoints.map(|value| expand565(value).map(u16::from));
    let bias = u16::from(rounded);
    [
        high,
        low,
        std::array::from_fn(|i| (2 * high[i] + low[i] + bias) / 3),
        std::array::from_fn(|i| (high[i] + 2 * low[i] + bias) / 3),
    ]
    .map(|color| color.map(f64::from))
}

fn rgb_error(a: [f64; 3], b: [f64; 3]) -> f64 {
    let [b, g, r] = std::array::from_fn(|c| (a[c] - b[c]).powi(2) * RGB_WEIGHTS[c]);
    b + g + r
}

pub(super) fn refine_base_rgb_indices(pixels: &[Pixel; 16], block: &mut [u8; 16]) {
    let endpoints = rgb_endpoints(block);
    if endpoints[0] == endpoints[1] || pixels[1..].iter().all(|pixel| pixel[..3] == pixels[0][..3])
    {
        return;
    }

    let palette = rgb_palette(endpoints, false);
    let mut indices = u32::from_le_bytes(block[12..].try_into().unwrap());
    let weights = [0.082_f32, 0.6094, 0.3086].map(f64::from);
    for (texel, &[b, g, r, _]) in pixels.iter().enumerate() {
        let bytes = [b, g, r].map(f64::from);
        // EA rescales the normalized source floats before comparing the packed palette.
        let normalized = [b, g, r].map(|value| f64::from(f32::from(value) / 255.0) * 255.0);
        let scores = palette.map(|entry| {
            let [b, g, r] = std::array::from_fn(|i| (normalized[i] - entry[i]) * weights[i]);
            (r * r + g * g) + b * b
        });
        let previous = (indices >> (2 * texel) & 3) as usize;
        let mut best = previous;
        for candidate in 0..4 {
            if scores[candidate] < scores[best] {
                best = candidate;
            }
        }
        // Preserve the fit's selector when the palette colors are exactly
        // symmetric around the source pixel.
        let midpoint = (0..3).all(|i| palette[previous][i] + palette[best][i] == 2.0 * bytes[i]);
        if scores[best] < scores[previous] - EPSILON && !midpoint {
            indices = (indices & !(3 << (2 * texel))) | (best as u32) << (2 * texel);
        }
    }
    block[12..].copy_from_slice(&indices.to_le_bytes());
}

fn refine_rgb_indices(colors: &[[f64; 3]; 16], endpoints: [u16; 2], block: &mut [u8; 16]) {
    let indices = u32::from_le_bytes(block[12..].try_into().unwrap());
    let palette = rgb_palette(endpoints, false);
    let previous_error: f64 = colors
        .iter()
        .enumerate()
        .map(|(texel, &color)| rgb_error(color, palette[((indices >> (2 * texel)) & 3) as usize]))
        .sum();
    let fit = score(colors, endpoints, false);
    if fit.error < previous_error - EPSILON {
        block[12..].copy_from_slice(&fit.indices.to_le_bytes());
    }
}

fn score(colors: &[[f64; 3]; 16], endpoints: [u16; 2], rounded: bool) -> RgbFit {
    score_until(colors, endpoints, rounded, f64::INFINITY)
}

fn score_until(
    colors: &[[f64; 3]; 16],
    mut endpoints: [u16; 2],
    rounded: bool,
    error_limit: f64,
) -> RgbFit {
    if endpoints[0] < endpoints[1] {
        endpoints.swap(0, 1);
    }
    let palette = rgb_palette(endpoints, rounded);
    let mut best = RgbFit {
        endpoints,
        indices: 0,
        error: 0.0,
    };
    for (i, &color) in colors.iter().enumerate() {
        let (mut first, mut index) = (f64::INFINITY, 0);
        for (code, &rgb) in palette.iter().enumerate() {
            let error = rgb_error(rgb, color);
            if error < first {
                first = error;
                index = code as u32;
            }
        }
        best.error += first;
        if best.error >= error_limit {
            break;
        }
        best.indices |= index << (2 * i);
    }
    best
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn base_selectors_rescale_bytes_and_preserve_symmetric_midpoints() {
        let mut pixels = [[103, 0, 0, 0]; 16];
        pixels[0][2] = 1;

        let mut block = [0; 16];
        block[8..12].copy_from_slice(&[15, 0, 12, 0]);
        block[12..].fill(0x55);

        refine_base_rgb_indices(&pixels, &mut block);

        assert_eq!(&block[12..], &[0x57, 0x55, 0x55, 0x55]);
    }
}
