pub(super) fn uncompressed_dds(
    mut decoded: Vec<u8>,
    width: usize,
    height: usize,
) -> Result<Vec<u8>, &'static str> {
    let output_width = width.next_power_of_two();
    let output_height = height.next_power_of_two();
    let size = output_width * output_height * 4;
    let mut dds = Vec::new();
    dds.try_reserve_exact(128 + size)
        .map_err(|_| "resized DDS is too large")?;
    for (index, value) in [(12, output_height), (16, output_width), (20, size)] {
        decoded[index..index + 4].copy_from_slice(&(value as u32).to_le_bytes());
    }
    dds.extend_from_slice(&decoded[..128]);

    let columns = triangle_taps(width, output_width);
    let rows = triangle_taps(height, output_height);
    let pixels = decoded[128..].as_chunks::<4>().0;
    let dither = [[15, 7, 13, 5], [3, 11, 1, 9], [12, 4, 14, 6], [0, 8, 2, 10]];
    let normalized: [f32; 256] = std::array::from_fn(|value| value as f32 * (1.0 / 255.0));
    for (y, row) in rows.iter().enumerate() {
        for (x, column) in columns.iter().enumerate() {
            let mut result = [0.0f32; 4];
            for &(source_y, vertical) in row {
                for &(source_x, horizontal) in column {
                    let weight = f64::from(vertical * horizontal);
                    let sample = pixels[source_y * width + source_x];
                    for (value, channel) in result.iter_mut().zip(sample) {
                        *value = (f64::from(*value)
                            + weight * f64::from(normalized[channel as usize]))
                            as f32;
                    }
                }
            }
            let scan_x = if y % 2 == 0 { x } else { output_width - 1 - x };
            let bias = (f64::from(dither[y % 4][scan_x % 4]) + 0.5) / 16.0;
            dds.extend(result.map(|value| (f64::from(value) * 255.0 + bias) as u8));
        }
    }
    Ok(dds)
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum UncompressedFormat {
    Argb,
    Xrgb,
    Rgb565,
}

pub(super) fn uncompressed_levels(
    mut dds: Vec<u8>,
    width: usize,
    height: usize,
    mipmaps: bool,
    format: UncompressedFormat,
) -> Result<Vec<u8>, &'static str> {
    let levels = if mipmaps {
        width.max(height).ilog2() + 1
    } else {
        1
    };
    let sizes = (1..levels).map(|level| ((width >> level).max(1), (height >> level).max(1)));
    let extra_pixels: usize = sizes.clone().map(|(width, height)| width * height).sum();
    let mut write_word = |offset: usize, value: u32| {
        dds[offset..offset + 4].copy_from_slice(&value.to_le_bytes());
    };
    if mipmaps {
        for (offset, value) in [(8, 0xa1007), (28, levels), (108, 0x401008)] {
            write_word(offset, value);
        }
    }
    if format != UncompressedFormat::Argb {
        write_word(80, 0x40); // DDPF_RGB
        write_word(104, 0); // No alpha mask.
    }

    // Each mip is filtered from the base image before quantizing to the output format.
    if format == UncompressedFormat::Rgb565 {
        let pixel_count = width * height;
        write_word(20, (pixel_count * 2) as u32);
        for (offset, value) in [(88, 16), (92, 0xf800), (96, 0x07e0), (100, 0x001f)] {
            write_word(offset, value);
        }
        let mut packed = Vec::new();
        packed
            .try_reserve_exact(128 + (pixel_count + extra_pixels) * 2)
            .map_err(|_| "mipmapped DDS is too large")?;
        packed.extend_from_slice(&dds[..128]);
        let pixels = dds[128..].as_chunks::<4>().0;
        for &pixel in pixels {
            packed.extend(pack_rgb565(pixel.map(|value| f32::from(value) / 255.0)));
        }
        for (w, h) in sizes {
            filter_mip(pixels, width, height, w, h, |pixel| {
                packed.extend(pack_rgb565(pixel))
            });
        }
        return Ok(packed);
    }

    dds.try_reserve_exact(extra_pixels * 4)
        .map_err(|_| "mipmapped DDS is too large")?;
    let base_end = dds.len();
    dds.resize(base_end + extra_pixels * 4, 0);
    let (base, mips) = dds.split_at_mut(base_end);
    let pixels = base[128..].as_chunks::<4>().0;
    let mut destination = mips.as_chunks_mut::<4>().0.iter_mut();
    for (w, h) in sizes {
        filter_mip(pixels, width, height, w, h, |pixel| {
            *destination.next().unwrap() =
                pixel.map(|value| (f64::from(value) * 255.0 + 0.5) as u8);
        });
    }
    if format == UncompressedFormat::Xrgb {
        for pixel in dds[128..].as_chunks_mut::<4>().0 {
            pixel[3] = 0;
        }
    }

    Ok(dds)
}

fn pack_rgb565([blue, green, red, _]: [f32; 4]) -> [u8; 2] {
    let quantize = |value: f32, max: f64| (f64::from(value) * max).round_ties_even() as u16;
    let packed = quantize(red, 31.0) << 11 | quantize(green, 63.0) << 5 | quantize(blue, 31.0);
    packed.to_le_bytes()
}

pub(super) fn filter_mip(
    pixels: &[[u8; 4]],
    width: usize,
    height: usize,
    output_width: usize,
    output_height: usize,
    mut write: impl FnMut([f32; 4]),
) {
    let normalized: [f32; 256] = std::array::from_fn(|value| value as f32 / 255.0);
    let mut row = vec![[0.0; 4]; width];
    let columns = mip_taps(width, output_width);
    let rows = mip_taps(height, output_height);
    for (first_y, weights) in rows {
        row.fill([0.0; 4]);
        for (y, weight) in (first_y..).zip(weights) {
            for (output, pixel) in row.iter_mut().zip(&pixels[y * width..][..width]) {
                for (value, &channel) in output.iter_mut().zip(pixel) {
                    *value = accumulate(*value, normalized[channel as usize], weight);
                }
            }
        }
        for (first_x, weights) in &columns {
            let mut output = [0.0; 4];
            for (&pixel, &weight) in row[*first_x..].iter().zip(weights) {
                for (value, channel) in output.iter_mut().zip(pixel) {
                    *value = accumulate(*value, channel, weight);
                }
            }
            write(output);
        }
    }
}

fn accumulate(sum: f32, sample: f32, weight: f64) -> f32 {
    (f64::from(sum) + f64::from(sample) * weight) as f32
}

fn mip_taps(source: usize, destination: usize) -> Vec<(usize, Vec<f64>)> {
    let scale = source / destination;
    (0..destination)
        .map(|index| {
            let start = index * scale;
            let first = start.saturating_sub(scale / 2);
            let end = (start + scale + scale / 2).min(source);
            let center = 2 * start + scale;
            let mut weights: Vec<_> = (first..end)
                .map(|x| (2 * scale - (2 * x + 1).abs_diff(center)) as f64)
                .collect();
            let normalization = 1.0 / weights.iter().sum::<f64>();
            for weight in &mut weights {
                *weight *= normalization;
            }
            (first, weights)
        })
        .collect()
}

fn triangle_taps(source_size: usize, output_size: usize) -> Vec<Vec<(usize, f32)>> {
    let ratio = output_size as f32 / source_size as f32;
    let half_inverse = f64::from(0.5 / ratio);
    let mut columns = vec![Vec::new(); output_size];
    // Integrate each half of the source pixel's triangle across the destination cells.
    // In source order, the rounded 32-bit tap weights also match EA's accumulation order.
    for source in 0..source_size {
        let mut taps: Vec<(usize, f32)> = Vec::with_capacity(5);
        for half in 0..2 {
            let origin = source as f64 + f64::from(half) - 0.5;
            let start = (origin * f64::from(ratio)) as f32;
            let end = start + ratio;
            for cell in start.floor() as i32..end.ceil() as i32 {
                let left = f64::from(start).max(f64::from(cell));
                let right = f64::from(end).min(f64::from(cell + 1));
                let rising = ((left + right) * half_inverse - origin) as f32;
                let strength = if half == 0 {
                    f64::from(rising)
                } else {
                    1.0 - f64::from(rising)
                };
                let weight = (right - left) * strength;
                let target = cell.rem_euclid(output_size as i32) as usize;
                if let Some((previous_target, previous_weight)) = taps.last_mut()
                    && *previous_target == target
                {
                    *previous_weight = (f64::from(*previous_weight) + weight) as f32;
                } else {
                    taps.push((target, weight as f32));
                }
            }
        }
        for (target, weight) in taps {
            if weight > 0.00001 {
                columns[target].push((source, weight));
            }
        }
    }
    columns
}
