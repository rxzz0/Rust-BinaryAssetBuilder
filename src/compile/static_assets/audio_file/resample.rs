use super::Wave;
use std::io;

const FFT_SIZE: usize = 8192;
const FILTER_RADIUS: usize = 256;

#[derive(Clone, Copy, Default)]
struct Complex {
    real: f32,
    imag: f32,
}

struct Transform {
    size: usize,
    roots: Vec<Vec<Complex>>,
}

impl Transform {
    fn new(size: usize) -> Self {
        let mut roots = Vec::new();
        for level in 1..=size.ilog2() {
            let width = 1 << level;
            let angle = -std::f64::consts::TAU / f64::from(width);
            let half_sine = (angle * 0.5).sin();
            let delta_real = (-2.0 * half_sine * half_sine) as f32;
            let delta_imag = angle.sin() as f32;
            let mut real = 1.0;
            let mut imag = 0.0;
            let stage = (0..width / 2)
                .map(|_| {
                    let root = Complex { real, imag };
                    (real, imag) = (
                        (real * delta_real - imag * delta_imag) + real,
                        (real * delta_imag + imag * delta_real) + imag,
                    );
                    root
                })
                .collect();
            roots.push(stage);
        }
        Self { size, roots }
    }

    fn run(&self, values: &mut [Complex], inverse: bool) {
        debug_assert_eq!(values.len(), self.size);
        let shift = usize::BITS - self.size.ilog2();
        for i in 0..self.size {
            let j = i.reverse_bits() >> shift;
            if i < j {
                values.swap(i, j);
            }
        }
        for roots in &self.roots {
            for block in values.chunks_exact_mut(2 * roots.len()) {
                let (low, high) = block.split_at_mut(roots.len());
                for ((left, right), root) in low.iter_mut().zip(high).zip(roots) {
                    let imag = if inverse { -root.imag } else { root.imag };
                    let real_part = right.real * root.real - right.imag * imag;
                    let imag_part = right.real * imag + right.imag * root.real;
                    *right = Complex {
                        real: left.real - real_part,
                        imag: left.imag - imag_part,
                    };
                    left.real += real_part;
                    left.imag += imag_part;
                }
            }
        }
        if inverse {
            let scale = 1.0 / self.size as f32;
            for value in values {
                value.real *= scale;
                value.imag *= scale;
            }
        }
    }
}

fn filter(transform: &Transform, ratio: f32, factor: usize, radius: usize) -> Vec<Complex> {
    let cutoff = ratio.min(1.0);
    let nyquist = (FFT_SIZE / (2 * factor)) as f32;
    let ramp_start = (0.95 * cutoff) * nyquist;
    let ramp_end = cutoff * nyquist;
    let mut response: Vec<_> = (0..FFT_SIZE)
        .map(|i| {
            let bin = i.min(FFT_SIZE - i) as f32;
            let real = (1.0 + (ramp_start - bin) / (ramp_end - ramp_start)).clamp(0.0, 1.0);
            Complex { real, imag: 0.0 }
        })
        .collect();
    transform.run(&mut response, true);
    // Apply EA's Hann window to the circular impulse response.
    for (i, value) in response.iter_mut().enumerate() {
        let distance = i.min(FFT_SIZE - i);
        let real = if distance <= radius {
            let angle = f64::from(std::f32::consts::PI) * distance as f64 / radius as f64;
            (f64::from(value.real) * ((1.0 + angle.cos()) * 0.5)) as f32
        } else {
            0.0
        };
        *value = Complex { real, imag: 0.0 };
    }
    transform.run(&mut response, false);
    response
}

fn interpolate(signal: &[Complex], position: f32, second: bool) -> i16 {
    let i = position as usize;
    let t = position - i as f32;
    let read = |j: usize| {
        let value = signal[j];
        if second { value.imag } else { value.real }
    };
    let left = read(i - 1);
    let value = read(i);
    let right = read(i + 1);
    let future = read(i + 2);
    let before = (right - left) * 0.5;
    let after = (future - value) * 0.5;
    let b = (value - right) * 2.0 + after + before;
    let a = right - value - before - b;
    (((a + b * t) * t + before) * t + value).round_ties_even() as i16
}

pub(super) fn samples(wave: &Wave<'_>, ratio: f32, frames: usize) -> io::Result<Vec<u8>> {
    let channels = usize::from(wave.channels);
    let output_size = frames
        .checked_mul(2 * channels)
        .ok_or_else(|| io::Error::other("resampled WAV is too long"))?;
    let mut out = Vec::new();
    out.try_reserve_exact(output_size)
        .map_err(io::Error::other)?;
    out.resize(output_size, 0);

    let factor = if ratio < 0.5 { 1 } else { 2 };
    let input_size = FFT_SIZE / factor;
    let radius = FILTER_RADIUS * factor;
    let width = FFT_SIZE - 2 * radius - factor;
    let advance = (width / factor) as isize;
    let step = 1.0 / (ratio / factor as f32);
    let full = Transform::new(FFT_SIZE);
    let smaller = (factor == 2).then(|| Transform::new(input_size));
    let forward = smaller.as_ref().unwrap_or(&full);
    let response = filter(&full, ratio, factor, radius);
    let mut block = vec![Complex::default(); FFT_SIZE];

    for channel in 0..channels {
        let mut start = -(FILTER_RADIUS as isize);
        let mut position = 0.0;
        let mut written = 0;
        while written < frames {
            let read = |index: isize| {
                usize::try_from(index).ok().map_or(0.0, |frame| {
                    f32::from(wave.sample(frame * channels + channel)) * factor as f32
                })
            };
            // EA runs two adjacent windows through one complex transform.
            // Processing them separately changes the rounding in both windows.
            for (i, value) in block[..input_size].iter_mut().enumerate() {
                let index = start + i as isize;
                *value = Complex {
                    real: read(index),
                    imag: read(index + advance),
                };
            }
            forward.run(&mut block[..input_size], false);
            if factor == 2 {
                block.copy_within(..input_size, input_size);
            }
            for (value, coefficient) in block.iter_mut().zip(&response) {
                value.real *= coefficient.real;
                value.imag *= coefficient.real;
            }
            full.run(&mut block, true);

            // Discard the edges of each filtered block, where the FFT wraps.
            for second in [false, true] {
                while position < width as f32 && written < frames {
                    let sample = interpolate(&block, position + radius as f32, second);
                    let offset = 2 * (written * channels + channel);
                    out[offset..offset + 2].copy_from_slice(&sample.to_le_bytes());
                    position += step;
                    written += 1;
                }
                position -= width as f32;
            }
            start += 2 * advance;
        }
    }

    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn impulse_response_matches_ea() {
        let mut input = vec![0; FFT_SIZE * 2];
        input[FFT_SIZE..FFT_SIZE + 2].copy_from_slice(&32767i16.to_le_bytes());
        let wave = Wave {
            rate: 22050,
            channels: 1,
            sample_bytes: 2,
            samples: &input,
        };
        let output = samples(&wave, 0.5, FFT_SIZE / 2).unwrap();
        let expected = [15974, 409, -406, 402, -395, 388, -378];
        let output = output.as_chunks::<2>().0;
        for (&value, &reference) in output[2048..].iter().zip(&expected) {
            assert_eq!(i16::from_le_bytes(value), reference);
        }
    }
}
