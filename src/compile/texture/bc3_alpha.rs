const EIGHT_INDICES: [usize; 8] = [1, 0, 7, 6, 5, 4, 3, 2];

pub(in crate::compile) fn encode(samples: &[f64], width: usize, block: &mut [u8; 16]) {
    if samples[1..].iter().all(|&sample| sample == samples[0]) {
        write_solid((samples[0] * 255.0).round() as u8, block);
        return;
    }

    let mut best_error = f64::INFINITY;
    // An eight-entry fit wins ties. Six-entry fits can reserve either or
    // both extremes, or fit all samples with their interpolated ramp.
    for (count, reserve_zero, reserve_one) in [
        (8, false, false),
        (6, false, false),
        (6, true, false),
        (6, false, true),
        (6, true, true),
    ] {
        if (reserve_zero && !samples.contains(&0.0)) || (reserve_one && !samples.contains(&1.0)) {
            continue;
        }
        let reserved = |sample| match sample {
            0.0 if reserve_zero => Some(6),
            1.0 if reserve_one => Some(7),
            _ => None,
        };
        let mut fitted = [0.0; 16];
        let mut len = 0;
        for &sample in samples {
            if reserved(sample).is_none() {
                fitted[len] = sample;
                len += 1;
            }
        }
        let steps = count - 1;
        let [low, high] =
            fit_endpoints(&fitted[..len], steps).map(|value| (value * 255.0).round() as u8);
        let mut palette = [0; 8];
        palette[..2].copy_from_slice(&[usize::from(low), usize::from(high)]);
        for position in 1..steps {
            let value = (steps - position) * usize::from(low) + position * usize::from(high);
            palette[position + 1] = (value + steps / 2) / steps;
        }
        let mut indices = 0u64;
        let mut error = 0.0;
        for (i, &sample) in samples.iter().enumerate() {
            let index = if let Some(index) = reserved(sample) {
                index
            } else {
                // Keep the normalization error when rescaling to the
                // stored ramp. It determines which side of a tie wins.
                let sample = sample * 255.0;
                let (mut distance, mut index) = (f64::INFINITY, 0);
                for (candidate, &value) in palette[..count].iter().enumerate() {
                    let delta = (value as f64 - sample).abs();
                    if delta < distance {
                        distance = delta;
                        index = candidate;
                    }
                }
                error += distance * distance;
                if count == 8 {
                    EIGHT_INDICES[index]
                } else {
                    index
                }
            };
            let texel = i / width * 4 + i % width;
            indices |= (index as u64) << (3 * texel);
        }
        if error < best_error {
            best_error = error;
            if low == high {
                write_solid(low, block);
                continue;
            }
            let endpoints = if count == 8 { [high, low] } else { [low, high] };
            block[..2].copy_from_slice(&endpoints);
            block[2..8].copy_from_slice(&indices.to_le_bytes()[..6]);
        }
    }
}

fn write_solid(alpha: u8, block: &mut [u8; 16]) {
    block[..8].copy_from_slice(&[alpha, alpha.saturating_add(1), 0, 0, 0, 0, 0, 0]);
}

fn fit_endpoints(samples: &[f64], steps: usize) -> [f64; 2] {
    let Some((&first, rest)) = samples.split_first() else {
        return [0.0; 2];
    };
    let mut endpoints = rest.iter().fold([first; 2], |[low, high], &sample| {
        [low.min(sample), high.max(sample)]
    });
    if endpoints[0] == endpoints[1] {
        return endpoints;
    }

    let center = samples.iter().sum::<f64>() / samples.len() as f64;
    let mut centered = [0.0; 16];
    for (out, &sample) in centered.iter_mut().zip(samples) {
        *out = sample - center;
    }
    let samples = &centered[..samples.len()];
    let bounds = [-center, 1.0 - center];
    // EA keeps both endpoints centered between fits. Adding the mean back
    // between iterations loses precision at the boundaries between slots.
    endpoints = endpoints.map(|value| value - center);
    let mut positions = [usize::MAX; 16];
    let positions = &mut positions[..samples.len()];
    for _ in 0..64 {
        let low = endpoints[0];
        let step = (endpoints[1] - low) / steps as f64;
        let mut changed = false;
        for (position, &sample) in positions.iter_mut().zip(samples) {
            let next = (0..steps)
                .take_while(|&i| low + (i as f64 + 0.5) * step <= sample)
                .count();
            changed |= next != *position;
            *position = next;
        }
        let (fitted, error) = solve(samples, positions, steps, bounds);
        endpoints = fitted;
        if changed {
            continue;
        }
        // Once the assignments settle, try moving one sample across an
        // adjacent boundary before fitting again.
        let Some(improved) = move_boundary_sample(samples, positions, steps, error, bounds) else {
            break;
        };
        endpoints = improved;
        positions.fill(usize::MAX);
    }
    endpoints.map(|value| value + center)
}

fn move_boundary_sample(
    samples: &[f64],
    positions: &mut [usize],
    steps: usize,
    error: f64,
    bounds: [f64; 2],
) -> Option<[f64; 2]> {
    let mut counts = [0; 8];
    let mut minima = [0; 8];
    let mut maxima = [0; 8];
    for (index, &position) in positions.iter().enumerate() {
        if counts[position] == 0 || samples[index] < samples[minima[position]] {
            minima[position] = index;
        }
        if counts[position] == 0 || samples[index] > samples[maxima[position]] {
            maxima[position] = index;
        }
        counts[position] += 1;
    }
    let occupied = counts.iter().filter(|&&count| count > 0).count();
    for (indices, shift, range) in [(maxima, 1, 0..steps), (minima, -1, 1..steps + 1)] {
        for position in range {
            if counts[position] == 0 || (counts[position] == 1 && occupied <= 2) {
                continue;
            }
            let index = indices[position];
            positions[index] = position.saturating_add_signed(shift);
            let (endpoints, candidate_error) = solve(samples, positions, steps, bounds);
            positions[index] = position;
            if candidate_error + 1e-16 < error {
                return Some(endpoints);
            }
        }
    }
    None
}

fn solve(
    samples: &[f64],
    positions: &[usize],
    steps: usize,
    [floor, ceiling]: [f64; 2],
) -> ([f64; 2], f64) {
    let scale = steps as f64;
    let (mut aa, mut ab, mut bb, mut ax, mut bx) = (0, 0, 0, 0.0, 0.0);
    for (&sample, &position) in samples.iter().zip(positions) {
        let complement = steps - position;
        aa += complement * complement;
        ab += complement * position;
        bb += position * position;
        ax += complement as f64 * sample;
        bx += position as f64 * sample;
    }
    let [aa, ab, bb] = [aa, ab, bb].map(|value| value as f64);
    let error = |low: f64, high: f64| {
        let step = (high - low) / scale;
        samples
            .iter()
            .zip(positions)
            .map(|(&sample, &position)| (sample - (low + position as f64 * step)).powi(2))
            .sum::<f64>()
    };
    let determinant = aa * bb - ab * ab;
    if determinant == 0.0 {
        let mean = samples.iter().sum::<f64>() / samples.len() as f64;
        return ([mean; 2], error(mean, mean));
    }
    let low = scale * (bb * ax - ab * bx) / determinant;
    let high = scale * (aa * bx - ab * ax) / determinant;
    if low >= floor && high <= ceiling {
        return ([low, high], error(low, high));
    }
    // With a clipped endpoint, solve again for the other endpoint on
    // the boundary of the legal alpha range.
    let mut best = ([floor, ceiling], error(floor, ceiling));
    let clipped_low = (scale * ax - ab * ceiling) / aa;
    if clipped_low > floor {
        let candidate = error(clipped_low, ceiling);
        if candidate < best.1 {
            best = ([clipped_low, ceiling], candidate);
        }
    }
    let clipped_high = (scale * bx - ab * floor) / bb;
    if clipped_high < ceiling {
        let candidate = error(floor, clipped_high);
        if candidate < best.1 {
            best = ([floor, clipped_high], candidate);
        }
    }
    best
}
