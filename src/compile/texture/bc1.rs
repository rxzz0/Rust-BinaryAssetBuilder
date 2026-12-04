use super::{bc3_alpha, resize};
use std::sync::OnceLock;

type Color = [f64; 3];
type Endpoint = [u16; 3];

const WEIGHTS: Color = [0.3086_f32 as f64, 0.6094_f32 as f64, 0.082_f32 as f64];
const MAX_CODE: Endpoint = [31, 63, 31];

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Mode {
    Dxt1,
    Dxt1ThreeColor,
    Dxt1Alpha,
    Dxt3,
    Dxt5,
}

impl Mode {
    fn has_explicit_alpha(self) -> bool {
        matches!(self, Self::Dxt3 | Self::Dxt5)
    }

    pub(super) fn block_size(self) -> usize {
        if self.has_explicit_alpha() { 16 } else { 8 }
    }
}

#[derive(Clone, Copy)]
struct Candidate {
    endpoints: [Endpoint; 2],
    colors: usize,
    selectors: [u8; 16],
}

impl Candidate {
    fn new(endpoints: [Endpoint; 2], colors: usize) -> Self {
        Self {
            endpoints,
            colors,
            selectors: [0; 16],
        }
    }

    fn packed_palette(self, rounded_thirds: bool) -> [[u16; 3]; 4] {
        let [a, b] = self
            .endpoints
            .map(|color| std::array::from_fn::<_, 3, _>(|i| expand(color[i], i)));
        let mut palette = [a, b, [0; 3], [0; 3]];
        for i in 0..3 {
            if self.colors == 4 {
                let bias = u16::from(rounded_thirds);
                palette[2][i] = (2 * a[i] + b[i] + bias) / 3;
                palette[3][i] = (a[i] + 2 * b[i] + bias) / 3;
            } else {
                palette[2][i] = (a[i] + b[i]) / 2;
            }
        }
        palette
    }

    fn palette(self, rounded_thirds: bool) -> [Color; 4] {
        self.packed_palette(rounded_thirds)
            .map(|color| std::array::from_fn(|i| f64::from(color[i]) * WEIGHTS[i] / 255.0))
    }

    fn assign_packed_selectors(&mut self, rgb: &[Color]) {
        let mut samples = [[0.0; 3]; 16];
        for (sample, &rgb) in samples.iter_mut().zip(rgb) {
            *sample = rgb.map(|channel| channel * 255.0);
        }
        self.selectors = score_packed_palette(*self, &samples[..rgb.len()], &[1.0; 16]).1;
    }

    fn pack(self, block_width: usize, block_height: usize) -> [u8; 8] {
        self.pack_with_mask(block_width, block_height, None)
    }

    fn pack_with_mask(
        self,
        block_width: usize,
        block_height: usize,
        transparent: Option<u16>,
    ) -> [u8; 8] {
        let [mut a, mut b] = self.endpoints.map(pack_endpoint);
        let mut selectors = self.selectors;
        let equal_alpha_endpoints = a == b && transparent.is_some();
        if a == b {
            if equal_alpha_endpoints {
                b = b.wrapping_add(1);
                selectors.fill(0);
            } else {
                a = a.wrapping_add(1);
                selectors.fill(1);
            }
        }
        let swap =
            !equal_alpha_endpoints && ((self.colors == 4 && a < b) || (self.colors == 3 && a > b));
        if swap {
            std::mem::swap(&mut a, &mut b);
        }
        let mut bits = 0u32;
        for y in 0..4 {
            for x in 0..4 {
                let selector =
                    if block_width == block_height && y >= block_height && x + 1 == block_width {
                        3
                    } else {
                        let index = y.min(block_height - 1) * block_width + x.min(block_width - 1);
                        let selector = selectors[index];
                        if transparent.is_some_and(|mask| mask & (1 << index) != 0) {
                            3
                        } else if swap && (self.colors == 4 || selector < 2) {
                            selector ^ 1
                        } else {
                            selector
                        }
                    };
                bits |= u32::from(selector) << (2 * (y * 4 + x));
            }
        }
        let mut bytes = [0; 8];
        bytes[..2].copy_from_slice(&a.to_le_bytes());
        bytes[2..4].copy_from_slice(&b.to_le_bytes());
        bytes[4..].copy_from_slice(&bits.to_le_bytes());
        bytes
    }
}

pub(super) fn append_levels(
    dds: &mut Vec<u8>,
    pixels: &[[u8; 4]],
    width: usize,
    height: usize,
    levels: u32,
    mode: Mode,
) -> Result<(), &'static str> {
    let size: usize = (0..levels)
        .map(|level| {
            (width >> level).max(1).div_ceil(4)
                * (height >> level).max(1).div_ceil(4)
                * mode.block_size()
        })
        .sum();
    dds.try_reserve_exact(size)
        .map_err(|_| "compressed DDS is too large")?;

    let mut allow_four_colors = true;
    append_image(dds, width, height, mode, &mut allow_four_colors, |index| {
        pixels[index].map(|channel| f32::from(channel) / 255.0)
    });
    let mut mip = Vec::new();
    for level in 1..levels {
        let mip_width = (width >> level).max(1);
        let mip_height = (height >> level).max(1);
        mip.clear();
        mip.try_reserve_exact(mip_width * mip_height)
            .map_err(|_| "compressed mip level is too large")?;
        resize::filter_mip(pixels, width, height, mip_width, mip_height, |pixel| {
            mip.push(pixel)
        });
        append_image(
            dds,
            mip_width,
            mip_height,
            mode,
            &mut allow_four_colors,
            |index| mip[index],
        );
    }
    Ok(())
}

fn append_image(
    dds: &mut Vec<u8>,
    width: usize,
    height: usize,
    mode: Mode,
    allow_four_colors: &mut bool,
    pixel: impl Fn(usize) -> [f32; 4],
) {
    for y in (0..height).step_by(4) {
        for x in (0..width).step_by(4) {
            let block_width = (width - x).min(4);
            let block_height = (height - y).min(4);
            let mut rgb = [[0.0; 3]; 16];
            let mut alpha = [0.0; 16];
            for row in 0..block_height {
                for column in 0..block_width {
                    let [blue, green, red, opacity] = pixel((y + row) * width + x + column);
                    let index = row * block_width + column;
                    rgb[index] = [red, green, blue].map(f64::from);
                    alpha[index] = opacity;
                }
            }
            if mode == Mode::Dxt3 {
                let mut nibbles = 0u64;
                // EA leaves the unused alpha nibbles of a partial block zeroed.
                for row in 0..block_height {
                    for column in 0..block_width {
                        let index = row * block_width + column;
                        // EA scales without rounding the product to f32 before quantization.
                        let opacity = (f64::from(alpha[index]) * 15.0).round() as u8;
                        nibbles |= u64::from(opacity) << (4 * (row * 4 + column));
                    }
                }
                dds.extend_from_slice(&nibbles.to_le_bytes());
            }
            if mode == Mode::Dxt5 {
                let samples = alpha.map(f64::from);
                let mut block = [0; 16];
                bc3_alpha::encode(
                    &samples[..block_width * block_height],
                    block_width,
                    &mut block,
                );
                dds.extend_from_slice(&block[..8]);
            }
            let count = block_width * block_height;
            let color = if mode == Mode::Dxt1Alpha {
                encode_punch_through(
                    &rgb[..count],
                    &alpha[..count],
                    block_width,
                    block_height,
                    allow_four_colors,
                )
            } else if mode.has_explicit_alpha()
                && count == 16
                && rgb[1..].iter().any(|&color| color != rgb[0])
            {
                fit_four_color_block(&rgb, true)
            } else {
                encode(&rgb[..count], mode).pack(block_width, block_height)
            };
            dds.extend_from_slice(&color);
        }
    }
}

fn encode_punch_through(
    rgb: &[Color],
    alpha: &[f32],
    width: usize,
    height: usize,
    allow_four_colors: &mut bool,
) -> [u8; 8] {
    let mut visible = [[0.0; 3]; 16];
    let mut count = 0;
    let mut transparent = 0;
    for (index, (&color, &opacity)) in rgb.iter().zip(alpha).enumerate() {
        // EA treats the exact halfway value as transparent, including filtered mips.
        if opacity > 0.5 {
            visible[count] = color;
            count += 1;
        } else {
            transparent |= 1 << index;
        }
    }
    // EA clears four-color eligibility when it encounters a transparent texel.
    *allow_four_colors &= transparent == 0;
    let mut candidate = if count == 0 {
        Candidate::new([[0; 3]; 2], 3)
    } else {
        let mode = if *allow_four_colors {
            Mode::Dxt1
        } else {
            Mode::Dxt1Alpha
        };
        encode(&visible[..count], mode)
    };
    let visible_selectors = candidate.selectors;
    let mut next = 0;
    for (index, selector) in candidate.selectors[..rgb.len()].iter_mut().enumerate() {
        if transparent & (1 << index) == 0 {
            *selector = visible_selectors[next];
            next += 1;
        }
    }
    candidate.pack_with_mask(width, height, Some(transparent))
}

fn expand(code: u16, channel: usize) -> u16 {
    if channel == 1 {
        (code << 2) | (code >> 4)
    } else {
        (code << 3) | (code >> 2)
    }
}

fn pack_endpoint([r, g, b]: Endpoint) -> u16 {
    (r << 11) | (g << 5) | b
}

fn dot(a: Color, b: Color) -> f64 {
    a[0] * b[0] + a[1] * b[1] + a[2] * b[2]
}

fn subtract(a: Color, b: Color) -> Color {
    std::array::from_fn(|i| a[i] - b[i])
}

fn weighted(color: Color) -> Color {
    std::array::from_fn(|i| color[i] * WEIGHTS[i])
}

fn nearest(color: Color, palette: &[Color]) -> (usize, f64) {
    let error = |entry| {
        let diff = subtract(color, entry);
        dot(diff, diff)
    };
    let mut best = (0, error(palette[0]));
    for (index, &entry) in palette.iter().enumerate().skip(1) {
        let distance = error(entry);
        if distance < best.1 {
            best = (index, distance);
        }
    }
    best
}

fn encode(rgb: &[Color], mode: Mode) -> Candidate {
    let explicit_alpha = mode.has_explicit_alpha();
    let mut point = [[0.0; 3]; 16];
    let mut frequency = [0.0; 16];
    let mut members = [0; 16];
    let mut count = 0;
    for (index, &color) in rgb.iter().enumerate() {
        let color = weighted(color);
        let item = match point[..count].iter().position(|&value| value == color) {
            Some(item) => item,
            None => {
                point[count] = color;
                count += 1;
                count - 1
            }
        };
        frequency[item] += 1.0;
        members[index] = item;
    }
    let points = &point[..count];
    let frequency = &frequency[..count];
    let opaque = matches!(mode, Mode::Dxt1 | Mode::Dxt1ThreeColor);
    let quantization = match (opaque, count) {
        (true, 2) => Quantization::OpaquePair,
        (true, _) => Quantization::WeightedEndpoints,
        (false, _) => Quantization::Cluster,
    };
    let projection = if opaque {
        RangeProjection::Normalized
    } else {
        RangeProjection::Direct
    };
    let slow = |colors| {
        if count == 1 {
            let bytes = rgb[0].map(|value| (value * 255.0).round() as u8);
            if bytes[0] == bytes[1] && bytes[1] == bytes[2] {
                gray_candidates(explicit_alpha)[usize::from(bytes[0])]
            } else {
                solid(rgb[0], colors, explicit_alpha && colors == 4, solid_grid())
            }
        } else {
            let mut fit = fit_colors(points, frequency, colors);
            if opaque && count > 2 {
                // Use the centered search's endpoints and refit the partition
                // from its direction when an endpoint leaves the RGB gamut.
                let [a, b] = fit_centered_colors(points, frequency, colors);
                if [a, b].iter().any(|point| {
                    point
                        .iter()
                        .zip(WEIGHTS)
                        .any(|(&value, high)| value < 0.0 || value > high)
                }) {
                    fit = refine(points, frequency, colors, subtract(b, a), true);
                } else {
                    fit.endpoints = [a, b];
                }
            }
            let mut encoded = quantize_fit(
                fit,
                points,
                frequency,
                colors,
                explicit_alpha && colors == 4,
                quantization,
            );
            let unique = encoded.selectors;
            for (dest, item) in encoded.selectors.iter_mut().zip(members) {
                *dest = unique[item];
            }
            encoded
        }
    };
    if matches!(mode, Mode::Dxt1ThreeColor | Mode::Dxt1Alpha) {
        let mut best = slow(3);
        let quick = fast(rgb, 3, projection);
        let limit = mode == Mode::Dxt1Alpha;
        let error = |candidate: Candidate| {
            let palette = candidate.palette(false);
            let entries = if limit { candidate.colors } else { 4 };
            score_palette(&palette[..entries], points, frequency)
        };
        if error(quick) < error(best) {
            best = quick;
            if mode == Mode::Dxt1ThreeColor && best.colors == 3 {
                // EA assigns the range fit's selectors after unpacking its RGB565 endpoints.
                best.assign_packed_selectors(rgb);
                return best;
            }
        }
        if mode == Mode::Dxt1ThreeColor && best.colors == 3 {
            // The three-color DXT1 path can select the transparent black entry.
            let palette = best.palette(false);
            for (selector, &item) in best.selectors.iter_mut().zip(&members[..rgb.len()]) {
                if nearest(points[item], &palette).0 == 3 {
                    *selector = 3;
                }
            }
        }
        return best;
    }
    let mut samples = [[0.0; 3]; 16];
    if opaque {
        for (sample, rgb) in samples.iter_mut().zip(rgb) {
            *sample = rgb.map(|channel| channel * 255.0);
        }
    }
    let score = |candidate| {
        if opaque {
            // EA compares the decoded palette against each pixel in input order.
            score_packed_palette(candidate, &samples[..rgb.len()], &[1.0; 16]).0
        } else {
            color_error(candidate, points, frequency)
        }
    };
    let mut best = slow(4);
    let mut search_won = true;
    let mut error = score(best);
    for candidate in [slow(3), fast(rgb, 3, projection), fast(rgb, 4, projection)] {
        if explicit_alpha && candidate.colors == 3 {
            continue;
        }
        let distance = score(candidate);
        if distance < error {
            error = distance;
            best = candidate;
            search_won = false;
        }
    }
    if explicit_alpha && search_won {
        // EA assigns final selectors against the packed palette, including solid colors
        // and partial blocks in the smaller mips.
        best.assign_packed_selectors(rgb);
    }
    best
}

fn color_error(candidate: Candidate, points: &[Color], frequency: &[f64]) -> f64 {
    score_palette(&candidate.palette(false), points, frequency)
}

fn score_palette(palette: &[Color], points: &[Color], frequency: &[f64]) -> f64 {
    points
        .iter()
        .zip(frequency)
        .map(|(&p, &f)| nearest(p, palette).1 * f)
        .sum()
}

#[derive(Clone, Copy)]
struct Fit {
    endpoints: [Color; 2],
    colors: usize,
    error: f64,
}

fn fit_colors(points: &[Color], frequency: &[f64], colors: usize) -> Fit {
    if points.len() == 2 {
        let [a, b] = [points[0], points[1]];
        return Fit {
            endpoints: if a > b { [b, a] } else { [a, b] },
            colors: 2,
            error: 0.0,
        };
    }
    let total: f64 = frequency.iter().sum();
    let mut mean = [0.0; 3];
    let mut matrix = [[0.0; 3]; 3];
    for (&point, &count) in points.iter().zip(frequency) {
        for i in 0..3 {
            mean[i] += point[i] * count / total;
        }
    }
    let mut diameter = [0.0; 3];
    let mut diameter_squared = 0.0;
    for (index, (&point, &count)) in points.iter().zip(frequency).enumerate() {
        let delta = subtract(point, mean);
        for i in 0..3 {
            for j in 0..3 {
                matrix[i][j] += delta[i] * delta[j] * count;
            }
        }
        for &other in &points[..index] {
            let axis = subtract(point, other);
            let length = dot(axis, axis);
            if length > diameter_squared {
                diameter_squared = length;
                diameter = axis;
            }
        }
    }

    let axis = principal_axis(matrix, 5, false);
    if dot(axis, diameter) < 0.0 {
        diameter = diameter.map(|value| -value);
    }
    let axis_fit = refine(points, frequency, colors, axis, false);
    let diameter_fit = refine(points, frequency, colors, diameter, false);
    let best = if diameter_fit.error < axis_fit.error - 1e-13 {
        diameter_fit
    } else {
        axis_fit
    };
    if best.endpoints.iter().any(|point| {
        point
            .iter()
            .zip(WEIGHTS)
            .any(|(&value, high)| value < 0.0 || value > high)
    }) {
        refine(
            points,
            frequency,
            colors,
            subtract(best.endpoints[1], best.endpoints[0]),
            true,
        )
    } else {
        best
    }
}

fn principal_axis(mut matrix: [Color; 3], iterations: usize, single_precision: bool) -> Color {
    let round = |x| if single_precision { x as f32 as f64 } else { x };
    for _ in 0..iterations {
        let square = square_covariance(matrix, round);
        let norm = square.iter().map(|&row| dot(row, row)).sum::<f64>().sqrt();
        if norm == 0.0 {
            break;
        }
        matrix = square.map(|row| row.map(|value| round(value / norm)));
    }
    let mut largest = 0;
    for i in 1..3 {
        if matrix[i][i] > matrix[largest][largest] {
            largest = i;
        }
    }
    let axis = matrix[largest];
    let norm = dot(axis, axis).sqrt();
    if norm == 0.0 {
        axis
    } else {
        axis.map(|value| round(value / norm))
    }
}

fn square_covariance(matrix: [Color; 3], round: impl Fn(f64) -> f64) -> [Color; 3] {
    std::array::from_fn(|i| std::array::from_fn(|j| round(dot(matrix[i], matrix[j]))))
}

fn terrain_range_axis(mut matrix: [Color; 3]) -> Color {
    let round = |value: f64| f64::from(value as f32);
    for _ in 0..9 {
        let square = square_covariance(square_covariance(matrix, round), round);
        let trace = round(square[0][0] + square[1][1] + square[2][2]);
        if trace == 0.0 {
            return [0.0; 3];
        }
        let inverse_root = round(1.0 / round(trace.sqrt()));
        let scale = round(3.0 * inverse_root * inverse_root);
        matrix = square.map(|row| row.map(|value| round(value * scale)));
    }
    let mut largest = 0;
    for i in 1..3 {
        if matrix[i][i] > matrix[largest][largest] {
            largest = i;
        }
    }
    let diagonal = matrix[largest][largest];
    if diagonal < f64::from(f32::EPSILON) {
        return [0.0; 3];
    }
    let inverse_root = round(1.0 / round(diagonal.sqrt()));
    matrix[largest].map(|value| round(value * inverse_root))
}

fn refine(points: &[Color], weights: &[f64], colors: usize, mut axis: Color, clipped: bool) -> Fit {
    let mut orders = [[0; 16]; 16];
    let mut best = Fit {
        endpoints: [points[0], points[1]],
        colors: 2,
        error: f64::INFINITY,
    };
    let limit = if clipped { 8 } else { 16 };
    for step in 0..limit {
        let mut order = std::array::from_fn(|i| i);
        order[..points.len()]
            .sort_by(|&a, &b| dot(points[a], axis).total_cmp(&dot(points[b], axis)));
        if orders[..step].contains(&order) {
            break;
        }
        orders[step] = order;
        let candidate = fit_order(points, weights, &order[..points.len()], colors, clipped);
        axis = subtract(candidate.endpoints[1], candidate.endpoints[0]);
        if clipped || candidate.error < best.error - 1e-13 {
            best = candidate;
        }
    }
    best
}

#[derive(Clone, Copy, Default)]
struct Sum {
    weight: f64,
    color: Color,
}

impl Sum {
    fn between(start: Self, end: Self) -> Self {
        Self {
            weight: end.weight - start.weight,
            color: subtract(end.color, start.color),
        }
    }
}

fn fit_order(
    points: &[Color],
    weights: &[f64],
    order: &[usize],
    colors: usize,
    clipped: bool,
) -> Fit {
    let count = order.len();
    let mut prefix = [Sum::default(); 17];
    for (i, &index) in order.iter().enumerate() {
        let mut next = prefix[i];
        next.weight += weights[index];
        for channel in 0..3 {
            next.color[channel] += points[index][channel] * weights[index];
        }
        prefix[i + 1] = next;
    }

    // Adjacent cuts may coincide. EA keeps the first partition when the fits tie.
    let mut best = Fit {
        endpoints: [points[0], points[1]],
        colors: 2,
        error: f64::INFINITY,
    };
    for first in 1..count {
        let second_end = if colors == 4 { count } else { count - 1 };
        for second in first..=second_end {
            let third_start = if colors == 4 { second } else { count };
            for third in third_start..=count {
                let cuts = [0, first, second, third, count];
                let last = cuts
                    .windows(2)
                    .rposition(|range| range[0] != range[1])
                    .unwrap();
                let occupied = cuts.windows(2).filter(|range| range[0] != range[1]).count();
                let mut aa = 0.0;
                let mut ab = 0.0;
                let mut bb = 0.0;
                let mut x = [0.0; 3];
                let mut y = [0.0; 3];
                for i in 0..=last {
                    let sum = Sum::between(prefix[cuts[i]], prefix[cuts[i + 1]]);
                    let u = (last - i) as f64;
                    let v = i as f64;
                    aa += u * u * sum.weight;
                    ab += u * v * sum.weight;
                    bb += v * v * sum.weight;
                    for j in 0..3 {
                        x[j] += u * sum.color[j];
                        y[j] += v * sum.color[j];
                    }
                }
                let inverse = last as f64 / (aa * bb - ab * ab);
                let mut a = std::array::from_fn(|i| (bb * x[i] - ab * y[i]) * inverse);
                let mut b = std::array::from_fn(|i| (aa * y[i] - ab * x[i]) * inverse);
                let mut error = 0.0;
                let scale = last as f64;
                for i in 0..3 {
                    let objective = |a, b| {
                        (aa * a * a + 2.0 * ab * a * b + bb * b * b) / scale
                            - 2.0 * (x[i] * a + y[i] * b)
                    };
                    if clipped {
                        let fixed_a = a[i].clamp(0.0, WEIGHTS[i]);
                        let fixed_b = b[i].clamp(0.0, WEIGHTS[i]);
                        let other_b = ((scale * y[i] - ab * fixed_a) / bb).clamp(0.0, WEIGHTS[i]);
                        let other_a = ((scale * x[i] - ab * fixed_b) / aa).clamp(0.0, WEIGHTS[i]);
                        (a[i], b[i]) = if objective(fixed_a, other_b) < objective(other_a, fixed_b)
                        {
                            (fixed_a, other_b)
                        } else {
                            (other_a, fixed_b)
                        };
                    }
                    error += objective(a[i], b[i]) / scale;
                }
                if error < best.error - 1e-13 {
                    best = Fit {
                        endpoints: [a, b],
                        colors: if occupied == 2 { 2 } else { last + 1 },
                        error,
                    };
                }
            }
        }
    }
    best
}

fn fit_centered_colors(points: &[Color], weights: &[f64], colors: usize) -> [Color; 2] {
    let count = points.len();
    let scale = 1.0 / weights.iter().sum::<f64>();
    let mean: Color = std::array::from_fn(|i| {
        points
            .iter()
            .zip(weights)
            .map(|(p, &w)| p[i] * w)
            .sum::<f64>()
            * scale
    });
    let mut centered = [[0.0; 3]; 16];
    let mut probabilities = [0.0; 16];
    for i in 0..count {
        centered[i] = subtract(points[i], mean);
        probabilities[i] = weights[i] * scale;
    }
    let points = &centered[..count];
    let weights = &probabilities[..count];
    let mut covariance = [[0.0; 3]; 3];
    let mut diameter = [0.0; 3];
    let mut length = 0.0;
    for (index, (&point, &weight)) in points.iter().zip(weights).enumerate() {
        for i in 0..3 {
            for j in 0..3 {
                covariance[i][j] += point[i] * point[j] * weight;
            }
        }
        for &other in &points[index + 1..] {
            let axis = subtract(point, other);
            let squared = dot(axis, axis);
            if squared > length {
                length = squared;
                diameter = axis;
            }
        }
    }
    let principal = principal_axis(covariance, 9, false);
    let mut previous = [[0; 16]; 32];
    let mut visited = 0;
    let mut best = ([points[0], points[1]], f64::INFINITY);
    // Both seeds share an order history. A reversed order describes the same cuts,
    // but changing the tie order of equal projections can expose a new partition.
    for mut axis in [principal, diameter] {
        let mut last = None;
        for _ in 0..16 {
            let mut projections = [0.0; 16];
            for (projection, &point) in projections.iter_mut().zip(points) {
                *projection = dot(point, axis);
            }
            let mut order = std::array::from_fn(|i| i);
            order[..count].sort_by(|&a, &b| projections[a].partial_cmp(&projections[b]).unwrap());
            let repeated = |order: &[usize; 16]| {
                previous[..visited].iter().any(|old| {
                    let current = &order[..count];
                    let old = &old[..count];
                    current == old || current.iter().eq(old.iter().rev())
                })
            };
            if repeated(&order) {
                order[..count].sort_by(|&a, &b| {
                    projections[a]
                        .partial_cmp(&projections[b])
                        .unwrap()
                        .then(b.cmp(&a))
                });
                if repeated(&order) {
                    break;
                }
            }
            previous[visited] = order;
            visited += 1;
            let (endpoints, projection, score) =
                fit_centered_order(points, weights, &order[..count], colors);
            axis = projection;
            last = Some((endpoints, score));
        }
        if let Some((endpoints, score)) = last.filter(|&(_, score)| score <= best.1) {
            best = (endpoints, score);
        }
    }
    best.0
        .map(|point| std::array::from_fn(|i| point[i] + mean[i]))
}

fn fit_centered_order(
    points: &[Color],
    weights: &[f64],
    order: &[usize],
    colors: usize,
) -> ([Color; 2], Color, f64) {
    struct Partition {
        axis: Color,
        mean_level: f64,
        energy: f64,
        variance: f64,
        last_level: f64,
    }

    let count = points.len();
    let mut best = Partition {
        axis: [0.0; 3],
        mean_level: 0.0,
        energy: 0.0,
        variance: 1.0,
        last_level: 0.0,
    };
    let mut tail = [Sum::default(); 17];
    for i in (0..count).rev() {
        let j = order[i];
        let last = tail[i + 1];
        tail[i] = Sum {
            color: std::array::from_fn(|channel| {
                last.color[channel] + points[j][channel] * weights[j]
            }),
            weight: last.weight + weights[j],
        };
    }
    for first in (1..=count).rev() {
        for second in (first..=count).rev() {
            let first_third_cut = if colors == 3 { count } else { second };
            for third in (first_third_cut..=count).rev() {
                let mean_level = (tail[first].weight + tail[second].weight) + tail[third].weight;
                // Each cut raises the level by one. The squared level increases by 1, 3, 5.
                let variance = ((tail[first].weight + 3.0 * tail[second].weight)
                    + 5.0 * tail[third].weight)
                    - mean_level * mean_level;
                let axis = std::array::from_fn(|i| {
                    (tail[first].color[i] + tail[second].color[i]) + tail[third].color[i]
                });
                let energy = dot(axis, axis);
                // EA compares the ratios by cross-multiplication and keeps the later tie.
                if variance > 0.0 && energy * best.variance >= best.energy * variance {
                    best = Partition {
                        axis,
                        mean_level,
                        energy,
                        variance,
                        last_level: if third < count {
                            3.0
                        } else if second < count {
                            2.0
                        } else {
                            1.0
                        },
                    };
                }
            }
        }
    }
    let a = best
        .axis
        .map(|channel| (-best.mean_level * channel) / best.variance);
    let b = best
        .axis
        .map(|channel| ((best.last_level - best.mean_level) * channel) / best.variance);
    ([a, b], best.axis, -best.energy / best.variance)
}

#[cfg(test)]
#[test]
fn four_color_fit_keeps_the_later_partition_when_scores_tie() {
    let points = [0.0, 1.0, 2.0, 3.0, 5.0, 6.0, 8.0, 11.0].map(|v| [v - 4.5, 0.0, 0.0]);
    let (endpoints, _, _) = fit_centered_order(&points, &[0.125; 8], &[0, 1, 2, 3, 4, 5, 6, 7], 4);

    assert_eq!(
        endpoints,
        [[-513.0 / 142.0, 0.0, 0.0], [855.0 / 142.0, 0.0, 0.0]]
    );
}

#[test]
fn opaque_dxt1_refits_from_the_centered_direction_at_the_gamut_boundary() {
    let pixels = [
        [36, 0, 0, 255],
        [17, 0, 31, 255],
        [14, 16, 38, 255],
        [36, 0, 22, 255],
        [40, 0, 30, 255],
        [36, 0, 22, 255],
        [17, 11, 0, 255],
        [14, 16, 38, 255],
        [40, 0, 30, 255],
        [30, 6, 10, 255],
        [0, 12, 33, 255],
        [27, 5, 22, 255],
        [4, 12, 13, 255],
        [13, 13, 11, 255],
        [32, 12, 0, 255],
        [36, 0, 22, 255],
    ];
    let mut encoded = Vec::new();

    append_levels(&mut encoded, &pixels, 4, 4, 1, Mode::Dxt1).unwrap();

    assert_eq!(encoded, [0x81, 0x20, 0x05, 0x08, 0xcd, 0x3f, 0xcf, 0xfa]);
}

#[test]
fn opaque_dxt1_uses_the_centered_fit_endpoints() {
    let pixels = [
        [165, 106, 210, 255],
        [162, 115, 209, 255],
        [162, 107, 168, 255],
        [187, 128, 183, 255],
        [162, 115, 209, 255],
        [187, 128, 183, 255],
        [162, 122, 195, 255],
        [165, 106, 210, 255],
        [162, 122, 195, 255],
        [162, 107, 168, 255],
        [162, 107, 168, 255],
        [165, 106, 210, 255],
        [162, 122, 195, 255],
        [162, 115, 209, 255],
        [162, 122, 195, 255],
        [162, 122, 195, 255],
    ];
    let mut encoded = Vec::new();

    append_levels(&mut encoded, &pixels, 4, 4, 1, Mode::Dxt1ThreeColor).unwrap();

    assert_eq!(encoded, [0xf6, 0xab, 0x73, 0xcb, 0x25, 0x61, 0x6a, 0xa6]);
}

#[test]
fn opaque_dxt1_ranks_decoded_palettes_in_pixel_order() {
    let colors = [[145, 125, 136, 255], [145, 127, 134, 255]];
    let pixels = [0, 1, 1, 1, 0, 1, 0, 0, 0, 0, 1, 1, 1, 0, 0, 1].map(|i| colors[i]);
    let mut encoded = Vec::new();

    append_levels(&mut encoded, &pixels, 4, 4, 1, Mode::Dxt1).unwrap();

    assert_eq!(encoded, [0xd1, 0x8b, 0x12, 0x84, 0xfe, 0xae, 0xfa, 0xeb]);
}

#[test]
fn explicit_alpha_uses_packed_palette_ties_on_solid_colors() {
    let pixels = [[82, 55, 17, 255]; 16];

    for mode in [Mode::Dxt3, Mode::Dxt5] {
        let mut encoded = Vec::new();
        append_levels(&mut encoded, &pixels, 4, 4, 1, mode).unwrap();

        assert_eq!(&encoded[8..], &[0xca, 0x11, 0xaa, 0x11, 0, 0, 0, 0]);
    }
}

#[test]
fn explicit_alpha_quantizes_two_colors_in_encounter_order() {
    let high = [252, 251, 250, 255];
    let low = [252, 250, 250, 255];
    let mut pixels = [low; 16];
    pixels[..7].fill(high);

    for mode in [Mode::Dxt3, Mode::Dxt5] {
        let mut encoded = Vec::new();
        append_levels(&mut encoded, &pixels, 4, 4, 1, mode).unwrap();
        assert_eq!(
            &encoded[8..],
            &[0xfe, 0xff, 0xbf, 0xf7, 0xaa, 0xea, 0xff, 0xff]
        );

        encoded.clear();
        let mut reversed = pixels;
        reversed.reverse();
        append_levels(&mut encoded, &reversed, 4, 4, 1, mode).unwrap();
        assert_eq!(
            &encoded[8..],
            &[0xff, 0xff, 0xbe, 0xf7, 0xff, 0xff, 0xff, 0xff]
        );
    }
}

fn quantize_fit(
    fit: Fit,
    points: &[Color],
    frequency: &[f64],
    requested: usize,
    explicit_alpha: bool,
    quantization: Quantization,
) -> Candidate {
    let [a, b] = match quantization {
        // The opaque two-point fit visits the two distinct colors in reverse
        // encounter order. Sorting by color changes tie breaking.
        Quantization::OpaquePair => [points[1], points[0]],
        _ => fit.endpoints,
    };
    let extrapolate = |pos: f64| std::array::from_fn(|i| a[i] + pos * (b[i] - a[i]));
    let mut best = (Candidate::new([[0; 3]; 2], 4), f64::INFINITY);
    let mut consider = |colors, lo, hi| {
        let result = quantize(
            [extrapolate(lo), extrapolate(hi)],
            points,
            frequency,
            colors,
            quantization,
        );
        if result.1 < best.1 {
            best = result;
        }
    };
    consider(if explicit_alpha { 4 } else { fit.colors.max(3) }, 0.0, 1.0);
    if explicit_alpha && points.len() == 2 {
        return best.0;
    }
    if fit.colors == 2 && !explicit_alpha {
        consider(3, -1.0, 1.0);
        consider(3, 0.0, 2.0);
    }
    if requested == 4 {
        if fit.colors == 2 {
            consider(4, 0.0, 1.0);
            consider(4, 0.0, 3.0);
            consider(4, -2.0, 1.0);
            consider(4, -1.0, 2.0);
        }
        if fit.colors <= 3 {
            consider(4, -0.5, 1.0);
            consider(4, 0.0, 1.5);
        }
    }
    best.0
}

pub(in crate::compile) fn quantize_terrain_pair(
    colors: [[f64; 3]; 2],
    counts: [f64; 2],
) -> [u16; 2] {
    let points = colors.map(weighted);
    // The terrain search enumerates the second endpoint's code first.
    let (candidate, _) = quantize(points, &points, &counts, 4, Quantization::WeightedEndpoints);
    candidate.endpoints.map(pack_endpoint)
}

pub(in crate::compile) fn fit_terrain_rgb(bgr: &[[f64; 3]; 16]) -> [u8; 8] {
    fit_four_color_block(&bgr.map(|[b, g, r]| [r, g, b]), false)
}

pub(in crate::compile) fn range_terrain_rgb(bgr: &[[f64; 3]; 16]) -> [u8; 8] {
    fast(
        &bgr.map(|[b, g, r]| [r, g, b]),
        4,
        RangeProjection::Normalized,
    )
    .pack(4, 4)
}

fn fit_four_color_block(rgb: &[Color; 16], texture_order: bool) -> [u8; 8] {
    let mut points = [[0.0; 3]; 16];
    let samples = rgb.map(|pixel| pixel.map(|channel| channel * 255.0));
    let mut counts = [0.0; 16];
    let mut len = 0;
    for &rgb in rgb {
        let color = weighted(rgb);
        let index = points[..len].iter().position(|&point| point == color);
        counts[index.unwrap_or(len)] += 1.0;
        if index.is_none() {
            points[len] = color;
            len += 1;
        }
    }
    let points = &points[..len];
    let counts = &counts[..len];
    let range = fast(rgb, 4, RangeProjection::Normalized);
    let mut endpoints = if let &[a, b] = points {
        // The texture compressor quantizes two colors in first occurrence order.
        // Terrain's fallback fit orders the pair by color.
        if texture_order || a <= b {
            [a, b]
        } else {
            [b, a]
        }
    } else {
        fit_centered_colors(points, counts, 4)
    };
    if endpoints.iter().any(|point| {
        point
            .iter()
            .zip(WEIGHTS)
            .any(|(&value, high)| value < 0.0 || value > high)
    }) {
        endpoints = refine(
            points,
            counts,
            4,
            subtract(endpoints[1], endpoints[0]),
            true,
        )
        .endpoints;
    }
    let (mut search, _) = quantize(
        endpoints,
        points,
        counts,
        4,
        Quantization::WeightedEndpoints,
    );
    // Compare the packed palettes in input order. Even equal color counts can
    // produce different sums when the individual errors round differently.
    let (search_error, selectors) = score_packed_palette(search, &samples, &[1.0; 16]);
    if search_error <= score_packed_palette(range, &samples, &[1.0; 16]).0 {
        search.selectors = selectors;
        search.pack(4, 4)
    } else {
        // The range fit keeps its projected selectors after the packed-palette comparison.
        range.pack(4, 4)
    }
}

pub(in crate::compile) fn fit_solid_terrain_rgb([b, g, r]: Color) -> [u8; 8] {
    static GRID: OnceLock<SolidGrid> = OnceLock::new();
    let rgb = [r, g, b];
    let range = fast(&[rgb], 4, RangeProjection::Normalized);
    let sample = [rgb.map(|value| value * 255.0)];
    let [red, green, blue] = sample[0].map(|value| value.round() as u8);
    let mut search = if red == green && green == blue {
        gray_candidates(true)[usize::from(red)]
    } else {
        solid(rgb, 4, true, GRID.get_or_init(|| build_solid_grid(true)))
    };
    let (search_error, selectors) = score_packed_palette(search, &sample, &[1.0]);
    if search_error <= score_packed_palette(range, &sample, &[1.0]).0 + 1e-8 {
        search.selectors.fill(selectors[0]);
        search.pack(4, 4)
    } else {
        range.pack(4, 4)
    }
}

fn score_packed_palette(
    candidate: Candidate,
    samples: &[Color],
    counts: &[f64],
) -> (f64, [u8; 16]) {
    let palette = candidate.packed_palette(false);
    let mut selectors = [0; 16];
    let mut error = 0.0;
    for (i, (&point, &count)) in samples.iter().zip(counts).enumerate() {
        let mut distance = f64::INFINITY;
        for (j, entry) in palette.iter().enumerate() {
            let delta = std::array::from_fn(|k| (point[k] - f64::from(entry[k])) * WEIGHTS[k]);
            let candidate_error = dot(delta, delta);
            if candidate_error < distance {
                distance = candidate_error;
                selectors[i] = j as u8;
            }
        }
        error += distance * count;
    }
    (error, selectors)
}

#[derive(Clone, Copy)]
enum Quantization {
    Cluster,
    OpaquePair,
    WeightedEndpoints,
}

fn quantize(
    endpoints: [Color; 2],
    points: &[Color],
    weights: &[f64],
    colors: usize,
    quantization: Quantization,
) -> (Candidate, f64) {
    let second_endpoint_first = matches!(quantization, Quantization::WeightedEndpoints);
    let weight_before_squaring = !matches!(quantization, Quantization::Cluster);
    let lower = endpoints.map(|point| {
        std::array::from_fn::<_, 3, _>(|i| {
            // Unweight before scaling so saturated endpoints reach byte 255 exactly.
            let byte = (point[i] / WEIGHTS[i]) * 255.0;
            let code = ((byte as u16) >> if i == 1 { 2 } else { 3 }).min(MAX_CODE[i]);
            if f64::from(expand(code, i)) > byte {
                code.saturating_sub(1)
            } else {
                code
            }
        })
    });
    let mut best = Candidate::new(lower, colors);
    let mut best_rank = f64::INFINITY;
    let probability = 1.0 / weights.iter().sum::<f64>();
    let pair = |a: f64, b: f64| a + b - (a - b).abs();
    for mask in 0..64 {
        let endpoints = std::array::from_fn(|endpoint| {
            let low_bit = endpoint ^ usize::from(second_endpoint_first);
            std::array::from_fn(|i| {
                (lower[endpoint][i] + ((mask >> (i * 2 + low_bit)) & 1)).min(MAX_CODE[i])
            })
        });
        let candidate = Candidate::new(endpoints, colors);
        let palette = candidate.palette(true);
        let mut rank = 0.0;
        for (&point, &weight) in points.iter().zip(weights).rev() {
            let frequency = weight * probability;
            let error = palette.map(|entry| {
                let d = subtract(point, entry);
                if weight_before_squaring {
                    // Weight the channel delta before the second multiplication.
                    // The rounding affects ties between endpoints.
                    (d[0] * frequency) * d[0]
                        + (d[1] * frequency) * d[1]
                        + (d[2] * frequency) * d[2]
                } else {
                    d[0] * d[0] * frequency + d[1] * d[1] * frequency + d[2] * d[2] * frequency
                }
            });
            // This form of the minimum preserves rounding on nearly black blocks.
            let first = pair(error[0], error[1]);
            let second = if colors == 4 {
                pair(error[2], error[3])
            } else {
                2.0 * error[2]
            };
            rank += pair(first, second) * 0.25;
        }
        if rank < best_rank {
            best = candidate;
            best_rank = rank;
        }
    }
    let palette = best.palette(true);
    let mut total = 0.0;
    for (i, (&point, &weight)) in points.iter().zip(weights).enumerate() {
        let (index, distance) = nearest(point, &palette[..colors]);
        best.selectors[i] = index as u8;
        total += distance * weight;
    }
    (best, total)
}

fn gray_candidates(explicit_alpha: bool) -> &'static [Candidate; 256] {
    static TABLES: [OnceLock<[Candidate; 256]>; 2] = [const { OnceLock::new() }; 2];
    TABLES[usize::from(explicit_alpha)].get_or_init(|| {
        let mut output = [Candidate::new([[0; 3]; 2], 4); 256];
        let mut scores = [(u16::MAX, u16::MAX); 256];
        for (colors, selector, a_weight, b_weight) in
            [(4, 0, 1, 0), (4, 2, 2, 1), (3, 2, 1, 1), (4, 3, 1, 2)]
        {
            if explicit_alpha && colors == 3 {
                continue;
            }
            let mut ramp = [[(u16::MAX, 0, 0); 256]; 2];
            for channel in 0..2 {
                for b in 0..=MAX_CODE[channel] {
                    for a in 0..=MAX_CODE[channel] {
                        let value = (a_weight * expand(a, channel) + b_weight * expand(b, channel))
                            / (a_weight + b_weight);
                        for (target, best) in ramp[channel].iter_mut().enumerate() {
                            let error = (target as u16).abs_diff(value);
                            if error < best.0 {
                                *best = (error, a, b);
                            }
                        }
                    }
                }
            }
            for i in 0..256 {
                let (dr, ar, br) = ramp[0][i];
                let (dg, ag, bg) = ramp[1][i];
                let endpoints = [[ar, ag, ar], [br, bg, br]];
                let lower = pack_endpoint(endpoints[0]).min(pack_endpoint(endpoints[1]));
                let score = (2 * dr * dr + dg * dg, lower);
                if score < scores[i] {
                    scores[i] = score;
                    output[i] = Candidate::new(endpoints, colors);
                    output[i].selectors.fill(selector);
                }
            }
        }
        output
    })
}

fn solid(rgb: Color, requested: usize, explicit_alpha: bool, grid: &SolidGrid) -> Candidate {
    let mut best = (Candidate::new([[0; 3]; 2], requested), f64::INFINITY);
    let target = rgb.map(|value| value * 255.0);
    for (mode, grid) in grid.iter().enumerate().take(requested - 1) {
        if explicit_alpha && mode == 1 {
            continue;
        }
        let mut endpoints = [[0; 3]; 2];
        let mut distance = 0.0;
        for i in 0..3 {
            let byte = target[i].clamp(0.0, 255.0);
            let below = grid[i][..=byte.floor() as usize]
                .iter()
                .rposition(Option::is_some)
                .unwrap();
            let ceiling = byte.ceil() as usize;
            let above = ceiling + grid[i][ceiling..].iter().position(Option::is_some).unwrap();
            let lower = (below as f64 - target[i]).abs();
            let upper = (above as f64 - target[i]).abs();
            let (index, delta) = if upper < lower {
                (above, upper)
            } else {
                (below, lower)
            };
            [endpoints[0][i], endpoints[1][i]] = grid[i][index].unwrap();
            distance += (delta * WEIGHTS[i]).powi(2);
        }
        if distance < best.1 {
            let colors = [requested, 3, 4][mode];
            let mut candidate = Candidate::new(endpoints, colors);
            candidate.selectors.fill((mode + 1) as u8);
            best = (candidate, distance);
        }
    }
    best.0
}

type SolidGrid = [[[Option<[u16; 2]>; 256]; 3]; 3];

fn solid_grid() -> &'static SolidGrid {
    static GRID: OnceLock<SolidGrid> = OnceLock::new();
    GRID.get_or_init(|| build_solid_grid(false))
}

fn build_solid_grid(terrain: bool) -> SolidGrid {
    let mut grid: SolidGrid = [[[None; 256]; 3]; 3];
    for (mode, [a_weight, b_weight]) in [[1, 0], [1, 1], [1, 2]].into_iter().enumerate() {
        for i in 0..3 {
            for a in (0..=MAX_CODE[i]).rev() {
                for b in (0..=MAX_CODE[i]).rev() {
                    let aa = expand(a, i);
                    let bb = expand(b, i);
                    let value = (a_weight * aa + b_weight * bb + u16::from(mode == 2))
                        / (a_weight + b_weight);
                    let pair = &mut grid[mode][i][usize::from(value)];
                    if pair.is_none_or(|[x, y]| {
                        // Terrain compares the stored codes before replicating their high bits.
                        let previous = if terrain {
                            x.abs_diff(y) << if i == 1 { 2 } else { 3 }
                        } else {
                            expand(x, i).abs_diff(expand(y, i))
                        };
                        aa.abs_diff(bb) < previous
                    }) {
                        *pair = Some([a, b]);
                    }
                }
            }
        }
    }
    grid
}

#[derive(Clone, Copy)]
enum RangeProjection {
    Direct,
    Normalized,
}

fn fast(rgb: &[Color], colors: usize, projection: RangeProjection) -> Candidate {
    let round = |x: f64| x as f32 as f64;
    let dot_single =
        |a: Color, b: Color| round(round(round(a[0] * b[0]) + a[1] * b[1]) + a[2] * b[2]);
    let mut points = [[0.0; 3]; 16];
    for (destination, &color) in points.iter_mut().zip(rgb) {
        *destination = weighted(color).map(round);
    }
    let points = &points[..rgb.len()];
    let solid = || {
        let endpoint = std::array::from_fn(|i| (rgb[0][i] * f64::from(MAX_CODE[i])).round() as u16);
        Candidate::new([endpoint; 2], 4)
    };
    let threshold = if colors == 3 { 1.0 / 256.0 } else { 0.0 };
    if points.windows(2).all(|pair| {
        subtract(pair[0], pair[1])
            .iter()
            .all(|x| x.abs() <= threshold)
    }) {
        return solid();
    }
    let mut mean = [0.0; 3];
    for point in points {
        for i in 0..3 {
            mean[i] = round(mean[i] + point[i]);
        }
    }
    let inv = (1.0f32 / points.len() as f32) as f64;
    mean = mean.map(|x| round(x * inv));

    let mut matrix = [[0.0; 3]; 3];
    for &point in points {
        let delta = subtract(point, mean).map(round);
        for i in 0..3 {
            for j in 0..3 {
                matrix[i][j] = round(matrix[i][j] + delta[i] * delta[j]);
            }
        }
    }
    let axis = match projection {
        RangeProjection::Direct => principal_axis(matrix, 2, true),
        RangeProjection::Normalized => terrain_range_axis(matrix),
    };
    if axis == [0.0; 3] {
        return solid();
    }
    let inverse_length = round(1.0 / round(dot(axis, axis)));
    let mut extent = [f64::NEG_INFINITY, f64::INFINITY];
    for &point in points {
        let pos = dot_single(subtract(point, mean).map(round), axis);
        let pos = match projection {
            RangeProjection::Direct => pos,
            // EA rounds the projection after adding a bias for its signed bit comparison.
            RangeProjection::Normalized => round(pos * inverse_length + 128.0) - 128.0,
        };
        extent[0] = extent[0].max(pos);
        extent[1] = extent[1].min(pos);
    }
    let mut ends = extent.map(|pos| std::array::from_fn(|i| round(mean[i] + pos * axis[i])));
    for i in 0..3 {
        for edge in [0.0, WEIGHTS[i]] {
            let outside = ends.map(|point| {
                if edge == 0.0 {
                    point[i] < edge
                } else {
                    point[i] > edge
                }
            });
            if outside[0] != outside[1] {
                let index = usize::from(outside[1]);
                let (delta, t) = match projection {
                    RangeProjection::Direct => {
                        let delta = subtract(ends[1 - index], ends[index]);
                        (delta, (edge - ends[index][i]) / delta[i])
                    }
                    RangeProjection::Normalized => {
                        let delta = subtract(ends[0], ends[1]);
                        let t = round((edge - ends[1][i]) / delta[i]);
                        // EA clips from the lower projection and rounds before shifting the upper end.
                        (delta, if index == 0 { round(t - 1.0) } else { t })
                    }
                };
                for (value, component) in ends[index].iter_mut().zip(delta) {
                    *value = round(*value + t * component);
                }
            }
        }
    }
    let scaled = ends.map(|point| {
        std::array::from_fn::<_, 3, _>(|i| {
            round(round(point[i] / WEIGHTS[i]) * f64::from(MAX_CODE[i]))
                .clamp(0.0, f64::from(MAX_CODE[i]))
        })
    });
    let mut endpoints = scaled.map(|point| point.map(|x| x.round_ties_even() as u16));
    for i in 0..3 {
        if endpoints[0][i] == endpoints[1][i] {
            endpoints[0][i] = scaled[0][i].ceil() as u16;
            endpoints[1][i] = scaled[1][i].floor() as u16;
        }
    }
    let [lo, hi] = endpoints.map(pack_endpoint);
    if lo == hi {
        return solid();
    }
    if lo < hi {
        endpoints.swap(0, 1);
    }
    let [a, b] = endpoints.map(|p| {
        std::array::from_fn(|i| round(round(f64::from(p[i]) / f64::from(MAX_CODE[i])) * WEIGHTS[i]))
    });
    let axis = subtract(b, a).map(round);
    let length = dot(axis, axis);
    let indices: &[u8] = if colors == 4 {
        &[0, 2, 3, 1]
    } else {
        &[0, 2, 1]
    };
    let mut candidate = Candidate::new(endpoints, colors);
    for (i, &point) in points.iter().enumerate() {
        let pos =
            round(dot_single(subtract(point, a).map(round), axis) / length).clamp(0.0, 1.0) as f32;
        candidate.selectors[i] = indices[(pos * (colors - 1) as f32).round_ties_even() as usize];
    }
    candidate
}
