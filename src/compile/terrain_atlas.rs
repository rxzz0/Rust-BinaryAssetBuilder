use super::static_assets::{declaration_id, significant_children, validate_attributes};
use super::texture::{bc3_alpha, tga_to_dds_with_alpha};
use super::{
    CompiledAsset, Compiler, SAGE_NS, hash_source_file, hash_xml, invalid, memory_stream_hash,
    required,
};
use roxmltree::Node;
use std::{io, path::Path};

mod bc3_fit;

const TYPE_HASH: u32 = 0x18e9_13ea;
const TILE_SIZE: usize = 256;
const BORDER: usize = 16;
const STRIDE: usize = TILE_SIZE + 2 * BORDER;
const MIP_LEVELS: usize = 5;
const MAX_SIZE: usize = 2048;
const MIN_SIZE: usize = 512;

type Pixel = [u8; 4];

impl Compiler<'_> {
    pub(super) fn compile_terrain_atlas(
        &self,
        node: Node<'_, '_>,
        path: &Path,
        source: &str,
    ) -> io::Result<CompiledAsset> {
        let (name, id) = declaration_id(node, path)?;
        validate_attributes(node, &["id", "AtlasSize", "AllowLossyCompression"], path)?;
        if let Some(size) = node.attribute("AtlasSize") {
            u16::try_from(integer(size, path)?)
                .map_err(|_| invalid(path, "terrain AtlasSize exceeds 65535"))?;
        }
        if !matches!(
            node.attribute("AllowLossyCompression")
                .unwrap_or("true")
                .trim(),
            "true" | "false" | "1" | "0"
        ) {
            return Err(invalid(path, "invalid terrain AllowLossyCompression"));
        }
        let tiles: Vec<_> = significant_children(node).collect();
        if tiles.is_empty() {
            return Err(invalid(path, "terrain atlas requires at least one tile"));
        }
        let (width, height) = atlas_dimensions(tiles.len(), path)?;
        let mut base = vec![[0; 4]; width * height];
        let mut normal = vec![[0; 4]; width * height];
        let columns = width / STRIDE;
        let mut records = Vec::with_capacity(tiles.len());
        let mut file_hashes = Vec::with_capacity(tiles.len() * 8);
        for (index, tile) in tiles.into_iter().enumerate() {
            if !tile.has_tag_name((SAGE_NS, "Tile")) {
                return Err(invalid(path, "expected terrain atlas Tile"));
            }
            validate_attributes(tile, &["TextureID", "BaseTexture", "NormalTexture"], path)?;
            for cell in significant_children(tile) {
                if !cell.has_tag_name((SAGE_NS, "Cell")) || super::has_content(cell) {
                    return Err(invalid(path, "expected terrain atlas Cell"));
                }
                validate_attributes(cell, &["IndexX", "IndexY"], path)?;
                for axis in ["IndexX", "IndexY"] {
                    required(cell, axis, path)?
                        .trim()
                        .parse::<u8>()
                        .map_err(|_| invalid(path, "invalid terrain atlas cell index"))?;
                }
            }
            let x = index % columns * STRIDE;
            let y = index / columns * STRIDE;
            for (attribute, pixels) in [("BaseTexture", &mut base), ("NormalTexture", &mut normal)]
            {
                let image = self.resolve(path, required(tile, attribute, path)?)?;
                let mut bytes = Vec::new();
                let file_hash = hash_source_file(&image, &mut bytes)?;
                file_hashes.extend(file_hash.to_le_bytes());
                // EA initializes the unused alpha channel of RGB terrain tiles to zero.
                let dds =
                    tga_to_dds_with_alpha(&bytes, 0).map_err(|error| invalid(&image, error))?;
                if dds[12..20] != [0, 1, 0, 0, 0, 1, 0, 0] {
                    return Err(invalid(&image, "expected a 256×256 terrain tile"));
                }
                let (tile, _) = dds[128..].as_chunks::<4>();
                copy_tile(pixels, width, x, y, tile);
            }
            let left = (x + BORDER) as u16;
            let top = (y + BORDER) as u16;
            records.push((
                integer(required(tile, "TextureID", path)?, path)?,
                [left, top, left + TILE_SIZE as u16, top + TILE_SIZE as u16],
            ));
        }
        records.sort_by_key(|&(id, _)| id);

        let mut payload = vec![0; 28];
        let base_size = write_dds(&mut payload, base, width, height, true);
        let normal_offset = payload.len() as u32;
        let normal_size = write_dds(&mut payload, normal, width, height, false);
        let tile_offset = payload.len() as u32;
        let count = records.len() as u32;
        for (id, bounds) in records {
            payload.extend(id.to_le_bytes());
            for edge in bounds {
                payload.extend(edge.to_le_bytes());
            }
        }
        for (slot, value) in payload[..28].as_chunks_mut::<4>().0.iter_mut().zip([
            0,
            count,
            tile_offset,
            28,
            base_size,
            normal_offset,
            normal_size,
        ]) {
            slot.copy_from_slice(&value.to_le_bytes());
        }
        let offsets = [12, 20, 8, u32::MAX];
        let relocations = offsets
            .iter()
            .flat_map(|offset| offset.to_le_bytes())
            .collect();
        let instance_hash = hash_xml(node, 0x467d_00b6, path)? ^ memory_stream_hash(file_hashes);
        Ok(CompiledAsset {
            id,
            type_hash: TYPE_HASH,
            instance_hash,
            name: format!("TerrainTextureAtlas:{name}"),
            source: source.to_owned(),
            payload,
            relocations,
            imports: Vec::new(),
            references: Vec::new(),
            weak_references: Vec::new(),
            custom_data: None,
            tokenized: false,
            sort_order: 79,
        })
    }
}

fn integer(text: &str, path: &Path) -> io::Result<u32> {
    let text = text.trim();
    text.strip_prefix("0x")
        .map_or_else(|| text.parse(), |hex| u32::from_str_radix(hex, 16))
        .map_err(|_| invalid(path, format!("invalid terrain atlas number {text:?}")))
}

fn atlas_dimensions(count: usize, path: &Path) -> io::Result<(usize, usize)> {
    let max_tiles = (MAX_SIZE / STRIDE).pow(2);
    if count > max_tiles {
        return Err(invalid(
            path,
            format!("terrain atlas has {count} tiles, maximum is {max_tiles}"),
        ));
    }

    // EA chooses the smallest atlas by area, using the widest layout for ties.
    let mut best = (MAX_SIZE, MAX_SIZE);
    for width in [MAX_SIZE, MAX_SIZE / 2, MIN_SIZE] {
        let rows = count.div_ceil(width / STRIDE);
        let height = (rows * STRIDE).next_power_of_two().max(MIN_SIZE);
        if height <= MAX_SIZE && width * height < best.0 * best.1 {
            best = (width, height);
        }
    }
    Ok(best)
}

fn copy_tile(pixels: &mut [Pixel], width: usize, x: usize, y: usize, tile: &[Pixel]) {
    for row in 0..STRIDE {
        let source_y = (row + TILE_SIZE - BORDER) % TILE_SIZE;
        let source = &tile[source_y * TILE_SIZE..(source_y + 1) * TILE_SIZE];
        let start = (y + row) * width + x;
        let destination = &mut pixels[start..start + STRIDE];
        destination[..BORDER].copy_from_slice(&source[TILE_SIZE - BORDER..]);
        destination[BORDER..BORDER + TILE_SIZE].copy_from_slice(source);
        destination[BORDER + TILE_SIZE..].copy_from_slice(&source[..BORDER]);
    }
}

fn write_dds(out: &mut Vec<u8>, pixels: Vec<Pixel>, width: usize, height: usize, bc3: bool) -> u32 {
    let start = out.len();
    let mut header = [0u32; 32];
    header[..8].copy_from_slice(&[
        u32::from_le_bytes(*b"DDS "),
        124,
        0x000a_1007,
        height as u32,
        width as u32,
        (width * height * if bc3 { 1 } else { 2 }) as u32,
        0,
        MIP_LEVELS as u32,
    ]);
    header[19] = 32;
    if bc3 {
        header[20] = 4;
        header[21] = u32::from_le_bytes(*b"DXT5");
    } else {
        header[20] = 0x40;
        header[22..26].copy_from_slice(&[16, 0x7c00, 0x03e0, 0x001f]);
    }
    header[27] = 0x0040_1008;
    out.extend(header.into_iter().flat_map(u32::to_le_bytes));
    for level in 0..MIP_LEVELS {
        let scale = 1 << level;
        let (mip_width, mip_height) = (width / scale, height / scale);
        if bc3 {
            let mip = (level != 0).then(|| {
                let colors = triangle_mip(&pixels, width, height, scale, |pixel, divisor| {
                    let rounded = pixel.map(|value| ((value + divisor / 2) / divisor) as u8);
                    (
                        rounded,
                        std::array::from_fn::<_, 3, _>(|i| {
                            (f64::from(pixel[i]) / f64::from(divisor)) as f32
                        }),
                    )
                });
                let filtered = filtered_triangle(&pixels, width, height, scale, |pixel| {
                    pixel.map(|channel| f32::from(channel) / 255.0)
                });
                (colors, filtered)
            });
            for y in (0..mip_height).step_by(4) {
                for x in (0..mip_width).step_by(4) {
                    let index = |i: usize| (y + i / 4) * mip_width + x + i % 4;
                    let block = if let Some((mip, filtered)) = &mip {
                        let samples: [_; 16] = std::array::from_fn(|i| mip[index(i)]);
                        let rounded = samples.map(|(pixel, _)| pixel);
                        let colors = samples.map(|(_, rgb)| rgb.map(f64::from));
                        let normalized = std::array::from_fn(|i| {
                            let [b, g, r, _] = filtered[index(i)];
                            [b, g, r].map(f64::from)
                        });
                        let mut block = encode_terrain_bc3(&rounded, &colors, &normalized);
                        let alpha: [f64; 16] =
                            std::array::from_fn(|i| f64::from(filtered[index(i)][3]));
                        bc3_alpha::encode(&alpha, 4, &mut block);
                        block
                    } else {
                        let pixels = std::array::from_fn(|i| pixels[index(i)]);
                        let colors = pixels.map(|[b, g, r, _]| [b, g, r].map(f64::from));
                        let normalized = colors.map(|p| p.map(|x| f64::from(x as f32 / 255.0)));
                        let mut block = encode_terrain_bc3(&pixels, &colors, &normalized);
                        let alpha = pixels.map(|pixel| normalize_alpha(pixel[3]));
                        bc3_alpha::encode(&alpha, 4, &mut block);
                        block
                    };
                    out.extend(block);
                }
            }
        } else if level == 0 {
            for pixel in &pixels {
                out.extend(normal_word(pixel.map(u32::from), 1).to_le_bytes());
            }
        } else {
            let mip = normal_mip(&pixels, width, height, scale);
            for word in mip {
                out.extend(word.to_le_bytes());
            }
        }
    }
    (out.len() - start) as u32
}

fn encode_terrain_bc3(
    pixels: &[Pixel; 16],
    colors: &[[f64; 3]; 16],
    normalized: &[[f64; 3]; 16],
) -> [u8; 16] {
    let mut block = encode_bc3(pixels);
    let second = colors[1..].iter().find(|&&color| color != colors[0]);
    if let Some(&second) = second {
        if colors
            .iter()
            .any(|&color| color != colors[0] && color != second)
        {
            block[8..].copy_from_slice(&crate::compile::texture::bc1::fit_terrain_rgb(normalized));
        } else {
            bc3_fit::write_two_color_rgb(colors, [colors[0], second], normalized, &mut block);
        }
    } else if colors[0] != [0.0; 3] {
        // The floating-point filter can distinguish colors with equal exact sums.
        let rgb = if normalized[1..].iter().all(|&color| color == normalized[0]) {
            crate::compile::texture::bc1::fit_solid_terrain_rgb(normalized[0])
        } else {
            crate::compile::texture::bc1::fit_terrain_rgb(normalized)
        };
        block[8..].copy_from_slice(&rgb);
    }
    block
}

fn normal_word([b, g, r, _]: [u32; 4], divisor: u32) -> u16 {
    let denominator = 255 * divisor;
    let quantize = |value| ((31 * value + denominator / 2) / denominator) as u16;
    quantize(r) << 10 | quantize(g) << 5 | quantize(b)
}

fn triangle_taps(index: usize, extent: usize, scale: usize) -> (usize, std::ops::Range<usize>) {
    let origin = index * scale;
    let first = origin.saturating_sub(scale / 2);
    let skipped = (scale / 2).saturating_sub(origin);
    let end = (skipped + extent - first).min(scale * 2);
    (first, skipped..end)
}

fn triangle_weight(position: usize, scale: usize) -> u32 {
    (2 * position.min(scale * 2 - 1 - position) + 1) as u32
}

fn normal_mip(pixels: &[Pixel], width: usize, height: usize, scale: usize) -> Vec<u16> {
    filtered_triangle(pixels, width, height, scale, |[b, g, r, _]| {
        [b, g, r].map(|channel| f32::from(channel) / 255.0)
    })
    .into_iter()
    .map(|channels| {
        let [b, g, r] = channels.map(|channel| (f64::from(channel) * 31.0).round() as u16);
        r << 10 | g << 5 | b
    })
    .collect()
}

fn filtered_triangle<const N: usize>(
    pixels: &[Pixel],
    width: usize,
    height: usize,
    scale: usize,
    sample: impl Fn(Pixel) -> [f32; N],
) -> Vec<[f32; N]> {
    let (mip_width, mip_height) = (width / scale, height / scale);
    let kernel = |index: usize, extent: usize| {
        let (first, taps) = triangle_taps(index, extent, scale);
        let center = scale - taps.start;
        let divisor = f64::from(taps.clone().map(|i| triangle_weight(i, scale)).sum::<u32>());
        let reciprocal = divisor.recip();
        let mut weights: Vec<_> = taps
            .map(|i| f64::from(triangle_weight(i, scale)) * reciprocal)
            .collect();
        let residue = 1.0 - weights.iter().sum::<f64>();
        weights[center] += residue;
        (first, weights)
    };
    let columns: Vec<_> = (0..mip_width).map(|x| kernel(x, width)).collect();
    let mut vertical = vec![[0f32; N]; width];
    let mut output = Vec::with_capacity(mip_width * mip_height);
    // EA filters columns first and rounds each accumulated tap to f32.
    let add = |channel: &mut f32, value: f32, weight: f64| {
        *channel = (f64::from(*channel) + f64::from(value) * weight) as f32;
    };
    for y in 0..mip_height {
        vertical.fill([0.0; N]);
        let (first, weights) = kernel(y, height);
        for (offset, weight) in weights.into_iter().enumerate() {
            let row = (first + offset) * width;
            for (channels, &pixel) in vertical.iter_mut().zip(&pixels[row..row + width]) {
                for (channel, value) in channels.iter_mut().zip(sample(pixel)) {
                    add(channel, value, weight);
                }
            }
        }
        for (first, weights) in &columns {
            let mut channels = [0.0; N];
            for (sample, &weight) in vertical[*first..].iter().zip(weights) {
                for (channel, value) in channels.iter_mut().zip(sample) {
                    add(channel, *value, weight);
                }
            }
            output.push(channels);
        }
    }
    output
}

fn triangle_mip<T>(
    pixels: &[Pixel],
    width: usize,
    height: usize,
    scale: usize,
    convert: impl Fn([u32; 4], u32) -> T,
) -> Vec<T> {
    let (mip_width, mip_height) = (width / scale, height / scale);
    let weights: Vec<_> = (0..scale * 2).map(|i| triangle_weight(i, scale)).collect();
    let taps = |index: usize, extent: usize| {
        let (first, taps) = triangle_taps(index, extent, scale);
        (first, &weights[taps])
    };
    let columns: Vec<_> = (0..mip_width)
        .map(|x| {
            let (first, weights) = taps(x, width);
            (first, weights, weights.iter().sum::<u32>())
        })
        .collect();
    let mut horizontal = vec![[0u32; 4]; mip_width * height];
    for (source, target) in pixels
        .chunks_exact(width)
        .zip(horizontal.chunks_exact_mut(mip_width))
    {
        for (result, &(first, weights, _)) in target.iter_mut().zip(&columns) {
            for (sample, &weight) in source[first..].iter().zip(weights) {
                for (channel, &sample) in result.iter_mut().zip(sample) {
                    *channel += u32::from(sample) * weight;
                }
            }
        }
    }
    let mut output = Vec::with_capacity(mip_width * mip_height);
    for y in 0..mip_height {
        let (first, weights) = taps(y, height);
        let vertical_divisor = weights.iter().sum::<u32>();
        for (x, &(_, _, horizontal_divisor)) in columns.iter().enumerate() {
            let mut channels = [0u32; 4];
            for (tap, &weight) in weights.iter().enumerate() {
                for (channel, &sample) in channels
                    .iter_mut()
                    .zip(&horizontal[(first + tap) * mip_width + x])
                {
                    *channel += sample * weight;
                }
            }
            output.push(convert(channels, horizontal_divisor * vertical_divisor));
        }
    }
    output
}

fn normalize_alpha(alpha: u8) -> f64 {
    f64::from(f32::from(alpha) / 255.0)
}

pub(super) fn encode_bc3(pixels: &[Pixel; 16]) -> [u8; 16] {
    if pixels[1..].iter().all(|pixel| *pixel == pixels[0]) {
        let mut block = [0; 16];
        let alpha = pixels[0][3];
        block[..2].copy_from_slice(&[alpha, alpha.saturating_add(1)]);
        block[8..10].copy_from_slice(&rgb565(pixels[0]).to_le_bytes());
        if pixels[0][..3] == [0, 0, 0] {
            block[8..].copy_from_slice(&BLACK_BC3_COLOR);
        }
        return block;
    }
    let mut alpha_min = u8::MAX;
    let mut alpha_max = 0;
    let mut darkest = pixels[0];
    let mut lightest = pixels[0];
    let mut min_luma = luminance(darkest);
    let mut max_luma = min_luma;
    for &pixel in pixels {
        alpha_min = alpha_min.min(pixel[3]);
        alpha_max = alpha_max.max(pixel[3]);
        let luma = luminance(pixel);
        if luma < min_luma {
            min_luma = luma;
            darkest = pixel;
        }
        if luma > max_luma {
            max_luma = luma;
            lightest = pixel;
        }
    }
    let alpha_palette = [
        alpha_max,
        alpha_min,
        blend(alpha_max, alpha_min, 6, 7),
        blend(alpha_max, alpha_min, 5, 7),
        blend(alpha_max, alpha_min, 4, 7),
        blend(alpha_max, alpha_min, 3, 7),
        blend(alpha_max, alpha_min, 2, 7),
        blend(alpha_max, alpha_min, 1, 7),
    ];
    let (mut color0, mut color1) = (rgb565(lightest), rgb565(darkest));
    if color0 < color1 {
        std::mem::swap(&mut color0, &mut color1);
    }
    let c0 = expand565(color0);
    let c1 = expand565(color1);
    let palette = [
        c0,
        c1,
        std::array::from_fn(|i| blend(c0[i], c1[i], 2, 3)),
        std::array::from_fn(|i| blend(c0[i], c1[i], 1, 3)),
    ];
    let mut alpha_indices = 0u64;
    let mut color_indices = 0u32;
    let alpha_span = alpha_max - alpha_min;
    for (i, &[b, g, r, alpha]) in pixels.iter().enumerate() {
        let alpha_index = if alpha == alpha_max {
            0
        } else if alpha == alpha_min {
            1
        } else if alpha_span <= 7 {
            // Every interior alpha is representable after rounding the ramp.
            // EA selects the last matching ramp entry when several round alike.
            let distance = u16::from(alpha_max - alpha);
            1 + usize::from((7 * distance + 3) / u16::from(alpha_span))
        } else {
            (0..8)
                .min_by_key(|&i| alpha.abs_diff(alpha_palette[i]))
                .unwrap()
        };
        alpha_indices |= (alpha_index as u64) << (3 * i);
        let index = (0..4)
            .min_by_key(|&i| {
                let [db, dg, dr] = palette[i];
                distance(b, db) + distance(g, dg) + distance(r, dr)
            })
            .unwrap();
        color_indices |= (index as u32) << (2 * i);
    }
    let mut block = [0; 16];
    let alpha1 = if alpha_max == alpha_min {
        alpha_max.saturating_add(1)
    } else {
        alpha_min
    };
    block[..2].copy_from_slice(&[alpha_max, alpha1]);
    block[2..8].copy_from_slice(&alpha_indices.to_le_bytes()[..6]);
    if max_luma == 0 {
        block[8..].copy_from_slice(&BLACK_BC3_COLOR);
    } else {
        block[8..10].copy_from_slice(&color0.to_le_bytes());
        block[10..12].copy_from_slice(&color1.to_le_bytes());
        block[12..].copy_from_slice(&color_indices.to_le_bytes());
    }
    block
}

// EA stores black as endpoint 1 with every texel selecting that endpoint.
const BLACK_BC3_COLOR: [u8; 8] = [1, 0, 0, 0, 0x55, 0x55, 0x55, 0x55];

fn luminance([b, g, r, _]: Pixel) -> u32 {
    29 * u32::from(b) + 150 * u32::from(g) + 77 * u32::from(r)
}

fn blend(a: u8, b: u8, weight: u16, total: u16) -> u8 {
    ((u16::from(a) * weight + u16::from(b) * (total - weight)) / total) as u8
}

fn distance(a: u8, b: u8) -> u32 {
    u32::from(a.abs_diff(b)).pow(2)
}

fn quantize(value: u8, max: u16) -> u16 {
    (u16::from(value) * max + 127) / 255
}

fn rgb565([b, g, r, _]: Pixel) -> u16 {
    quantize(r, 31) << 11 | quantize(g, 63) << 5 | quantize(b, 31)
}

fn expand565(value: u16) -> [u8; 3] {
    let b = (value & 31) as u8;
    let g = (value >> 5 & 63) as u8;
    let r = (value >> 11) as u8;
    [b << 3 | b >> 2, g << 2 | g >> 4, r << 3 | r >> 2]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn terrain_atlas_wraps_tile_edges_and_writes_dds_mips() {
        let path = Path::new("atlas.xml");
        for (count, dimensions) in [
            (1, (512, 512)),
            (2, (1024, 512)),
            (3, (1024, 512)),
            (4, (2048, 512)),
            (7, (2048, 512)),
            (8, (1024, 1024)),
            (9, (1024, 1024)),
            (10, (2048, 1024)),
            (21, (2048, 1024)),
            (22, (2048, 2048)),
            (49, (2048, 2048)),
        ] {
            assert_eq!(atlas_dimensions(count, path).unwrap(), dimensions);
        }
        assert!(atlas_dimensions(50, path).is_err());

        let tile: Vec<Pixel> = (0..TILE_SIZE)
            .flat_map(|y| (0..TILE_SIZE).map(move |x| [x as u8, y as u8, 0, 255]))
            .collect();
        let mut atlas = vec![[0; 4]; STRIDE * STRIDE];
        copy_tile(&mut atlas, STRIDE, 0, 0, &tile);
        assert_eq!(atlas[0], [240, 240, 0, 255]);
        assert_eq!(atlas[BORDER * STRIDE + BORDER], [0, 0, 0, 255]);
        assert_eq!(atlas[STRIDE * STRIDE - 1], [15, 15, 0, 255]);

        let mut dds = Vec::new();
        let pixels = vec![[0, 255, 255, 255]; 64 * 64];
        assert_eq!(write_dds(&mut dds, pixels, 64, 64, false), 11_040);
        assert_eq!(&dds[..4], b"DDS ");
        assert_eq!(&dds[28..32], &5u32.to_le_bytes());
        assert_eq!(&dds[92..104], &[0, 124, 0, 0, 224, 3, 0, 0, 31, 0, 0, 0]);
        assert!(
            dds[128..]
                .as_chunks::<2>()
                .0
                .iter()
                .all(|word| *word == [224, 127])
        );
    }

    #[test]
    fn terrain_normal_mips_trim_edge_taps_and_quantize_after_filtering() {
        let row = [
            [0, 0, 0, 255],
            [0, 0, 0, 255],
            [0, 0, 210, 255],
            [0, 0, 0, 255],
        ];
        let pixels = row.repeat(4);
        let mip = normal_mip(&pixels, 4, 4, 2);
        assert_eq!(mip[0], 4 << 10);
        assert_eq!(normal_word([61 * 64 + 32, 0, 0, 0], 64), 7);
    }

    #[test]
    fn bc3_matches_ea_for_empty_blocks_and_constant_alpha() {
        assert_eq!(
            encode_bc3(&[[0; 4]; 16]),
            [0, 1, 0, 0, 0, 0, 0, 0, 1, 0, 0, 0, 0x55, 0x55, 0x55, 0x55]
        );
        assert_eq!(
            encode_bc3(&[[0, 0, 0, 255]; 16]),
            [
                255, 255, 0, 0, 0, 0, 0, 0, 1, 0, 0, 0, 0x55, 0x55, 0x55, 0x55
            ]
        );
        let pixels = std::array::from_fn(|i| [i as u8, 0, 0, 80]);
        assert_eq!(&encode_bc3(&pixels)[..8], &[80, 81, 0, 0, 0, 0, 0, 0]);
    }

    #[test]
    fn bc3_matches_ea_for_a_narrow_alpha_ramp() {
        let pixels = std::array::from_fn(|i| [0, 0, 0, 32 + (i % 4) as u8]);
        assert_eq!(
            &encode_bc3(&pixels)[..8],
            &[0x23, 0x20, 0x31, 0x11, 0x13, 0x31, 0x11, 0x13]
        );
    }

    #[test]
    fn bc3_base_alpha_span_eight_matches_ea_selectors() {
        let alpha = [
            19, 14, 17, 15, 17, 18, 11, 17, 12, 15, 12, 13, 13, 19, 13, 19,
        ];
        let mut block = encode_bc3(&alpha.map(|a| [0, 0, 0, a]));
        bc3_alpha::encode(&alpha.map(normalize_alpha), 4, &mut block);
        assert_eq!(&block[..8], &[19, 11, 232, 56, 101, 231, 109, 24]);
    }

    #[test]
    fn bc3_base_alpha_preserves_ea_midpoint_precision() {
        let alpha = [
            15, 24, 18, 17, 23, 17, 16, 15, 16, 26, 26, 23, 14, 21, 21, 22,
        ];
        let mut block = encode_bc3(&alpha.map(|a| [0, 0, 0, a]));
        bc3_alpha::encode(&alpha.map(normalize_alpha), 4, &mut block);
        assert_eq!(&block[..8], &[26, 14, 87, 61, 255, 7, 22, 114]);
    }

    #[test]
    fn bc3_alpha_refits_around_the_mean_without_losing_precision() {
        let cases = [
            (
                [
                    60, 57, 54, 52, 58, 54, 50, 49, 57, 54, 53, 51, 54, 57, 54, 48,
                ],
                [0x2d, 0x3c, 0x29, 0x57, 0x4e, 0x25, 0xc7, 0x52],
            ),
            (
                [
                    81, 94, 90, 84, 81, 93, 88, 83, 82, 90, 85, 82, 76, 79, 77, 76,
                ],
                [0x5e, 0x4c, 0x86, 0x6a, 0xac, 0x16, 0x9d, 0x27],
            ),
        ];
        for (samples, expected) in cases {
            let mut block = [0; 16];
            bc3_alpha::encode(&samples.map(normalize_alpha), 4, &mut block);
            assert_eq!(block[..8], expected);
        }
    }

    #[test]
    fn bc3_fits_fractional_mip_alpha_before_rounding_endpoints() {
        let mut samples = [33.0, 34.0, 33.0, 30.0].repeat(4);
        samples[12..].copy_from_slice(&[28.875, 29.75, 28.875, 26.25]);
        let cases = [
            (
                samples.try_into().unwrap(),
                [0x22, 0x1b, 0x82, 0x2a, 0xa8, 0x82, 0xea, 0x3a],
            ),
            (
                std::array::from_fn(|i| match i {
                    12 => 29.15625,
                    13.. => 29.3125,
                    i if i % 4 == 0 => 33.0 + 9.0 / 28.0,
                    _ => 33.5,
                }),
                [0x21, 0x1d, 0, 0, 0, 0, 0x90, 0x24],
            ),
        ];
        for (samples, expected) in cases {
            let mut block = encode_bc3(&samples.map(|alpha: f64| [0, 0, 0, alpha.round() as u8]));
            bc3_alpha::encode(&samples.map(|sample| sample / 255.0), 4, &mut block);
            assert_eq!(&block[..8], &expected);
        }
    }

    #[test]
    fn bc3_fits_solid_color_with_rgb565_interpolation() {
        for ([blue, green, red], expected) in [
            (
                [32, 64, 164],
                [0x46, 0xb2, 0xe3, 0x99, 0xff, 0xff, 0xff, 0xff],
            ),
            (
                [65, 79, 90],
                [0xc7, 0x5a, 0xea, 0x59, 0xaa, 0xaa, 0xaa, 0xaa],
            ),
            (
                [89, 138, 80],
                [0x4b, 0x6c, 0x4b, 0x44, 0xff, 0xff, 0xff, 0xff],
            ),
            (
                [78, 33, 39],
                [0x0a, 0x29, 0x29, 0x21, 0xaa, 0xaa, 0xaa, 0xaa],
            ),
            (
                [100, 120, 165],
                [0xcd, 0xa3, 0xcc, 0xa3, 0x55, 0x55, 0x55, 0x55],
            ),
            (
                [128, 128, 128],
                [0xf7, 0xbd, 0x21, 0x08, 0xaa, 0xaa, 0xaa, 0xaa],
            ),
        ] {
            let pixels = std::array::from_fn(|i| [blue, green, red, i as u8]);
            let colors = [[blue, green, red].map(f64::from); 16];
            let rgb = colors.map(|sample| sample.map(|value| f64::from(value as f32 / 255.0)));
            let block = encode_terrain_bc3(&pixels, &colors, &rgb);
            assert_eq!(block[..8], encode_bc3(&pixels)[..8]);
            assert_eq!(&block[8..], &expected);
        }
    }

    #[test]
    fn terrain_bc3_preserves_filter_rounding_on_a_gray_tile_edge() {
        let filtered_bits = [[0x3f00_8081, 0x3f00_8084], [0x3f00_8083, 0x3f00_8085]];
        let normalized = std::array::from_fn(|index| {
            let row = usize::from(index >= 4);
            let column = usize::from(index % 4 != 0);
            [f64::from(f32::from_bits(filtered_bits[row][column])); 3]
        });
        let block = encode_terrain_bc3(&[[128; 4]; 16], &[[128.0; 3]; 16], &normalized);
        assert_eq!(
            &block[8..],
            &[0x10, 0x84, 0xef, 0x7b, 0xaa, 0xaa, 0xaa, 0xaa]
        );
    }

    #[test]
    fn terrain_bc3_fits_a_varying_color_block() {
        let colors = [
            [96, 64, 116],
            [99, 64, 138],
            [102, 64, 160],
            [105, 65, 181],
            [103, 81, 138],
            [106, 81, 160],
            [109, 81, 182],
            [112, 82, 203],
            [110, 98, 160],
            [113, 98, 182],
            [116, 98, 204],
            [119, 99, 226],
            [117, 115, 181],
            [120, 115, 203],
            [123, 115, 226],
            [126, 116, 248],
        ];
        let pixels = colors.map(|[b, g, r]| [b, g, r, 255]);
        let block = encode_terrain_bc3(
            &pixels,
            &colors.map(|color| color.map(f64::from)),
            &colors.map(|color| color.map(|x| f64::from(x) / 255.0)),
        );
        assert_eq!(
            &block[8..],
            &[0x8f, 0xd3, 0xec, 0x89, 0xd5, 0xbf, 0x2a, 0x00]
        );
    }

    #[test]
    fn terrain_bc3_fits_wide_alpha_with_reserved_extremes() {
        let alpha = [
            253, 254, 255, 0, 253, 254, 255, 0, 254, 255, 0, 1, 254, 255, 0, 1,
        ];
        let mut block = encode_bc3(&alpha.map(|a| [0, 0, 0, a]));
        bc3_alpha::encode(&alpha.map(normalize_alpha), 4, &mut block);
        assert_eq!(&block[..8], &[1, 254, 0xc9, 0x9d, 0xdc, 0xb9, 0x91, 0x1b]);
    }

    #[test]
    fn terrain_bc3_keeps_one_alpha_extreme_on_the_ramp() {
        for (alpha, expected) in [
            ([255, 0, 1, 2], [0, 2, 0xc7, 0x72, 0x2c, 0xc7, 0x72, 0x2c]),
            (
                [255, 0, 127, 255],
                [127, 255, 0x31, 0x12, 0x23, 0x31, 0x12, 0x23],
            ),
        ] {
            let alpha: [u8; 16] = std::array::from_fn(|i| alpha[i % 4]);
            let mut block = encode_bc3(&alpha.map(|a| [0, 0, 0, a]));
            bc3_alpha::encode(&alpha.map(normalize_alpha), 4, &mut block);
            assert_eq!(&block[..8], &expected);
        }
    }

    #[test]
    fn terrain_bc3_rounds_two_color_endpoints_in_rgb565_space() {
        let colors = std::array::from_fn(|i| {
            if i % 4 == 0 {
                [4.0, 8.0, 20.5]
            } else {
                [0.0; 3]
            }
        });
        let pixels = colors.map(|color: [f64; 3]| {
            let [b, g, r] = color.map(|value| value.round() as u8);
            [b, g, r, 255]
        });
        let block = encode_terrain_bc3(
            &pixels,
            &colors,
            &colors.map(|color| color.map(|x| x / 255.0)),
        );
        assert_eq!(&block[8..], &[0x41, 0x18, 0, 0, 0x54, 0x54, 0x54, 0x54]);
    }

    #[test]
    fn terrain_bc3_separates_two_colors_that_round_to_one_endpoint() {
        let mut colors = [[0.0f64; 3]; 16];
        colors[0] = [0.5, 1.0, 2.5625];
        let pixels =
            colors.map(|[b, g, r]| [b.round() as u8, g.round() as u8, r.round() as u8, 255]);
        let block = encode_terrain_bc3(
            &pixels,
            &colors,
            &colors.map(|color| color.map(|x| x / 255.0)),
        );
        assert_eq!(&block[8..], &[0x20, 0x08, 0, 0, 0x57, 0x55, 0x55, 0x55]);
    }

    #[test]
    fn terrain_bc3_fits_both_endpoints_of_a_narrow_color_block() {
        let pixels = std::array::from_fn(|i| [158, 240 + (i % 4) as u8, 240 + (i / 4) as u8, 255]);
        let colors = pixels.map(|[b, g, r, _]| [b, g, r].map(f64::from));
        let block = encode_terrain_bc3(
            &pixels,
            &colors,
            &colors.map(|color| color.map(|x| x / 255.0)),
        );
        assert_eq!(
            &block[8..],
            &[0x73, 0xf7, 0x93, 0xef, 0x5f, 0x7f, 0x7e, 0x7e]
        );
    }

    #[test]
    fn terrain_bc3_quantizes_a_saturated_endpoint_to_full_scale() {
        let pixels = [
            [71, 73, 75, 255],
            [99, 102, 104, 255],
            [110, 116, 118, 255],
            [117, 122, 123, 255],
            [90, 93, 93, 255],
            [84, 89, 91, 255],
            [94, 99, 101, 255],
            [87, 93, 92, 255],
            [104, 107, 107, 255],
            [88, 90, 90, 255],
            [102, 100, 101, 255],
            [117, 118, 117, 255],
            [92, 91, 92, 255],
            [82, 81, 80, 255],
            [179, 176, 177, 255],
            [255, 255, 255, 255],
        ];
        let colors = pixels.map(|[b, g, r, _]| [b, g, r].map(f64::from));
        let normalized = colors.map(|color| color.map(|value| f64::from(value as f32 / 255.0)));
        let block = encode_terrain_bc3(&pixels, &colors, &normalized);
        assert_eq!(
            &block[8..],
            &[0xdf, 0xff, 0x0c, 0x63, 0x55, 0x55, 0x55, 0x25]
        );
    }

    #[test]
    fn terrain_bc3_can_interpolate_a_constant_channel() {
        let pixels = std::array::from_fn(|i| [158, 60 + (i % 4) as u8, 240 + (i / 4) as u8, 255]);
        let colors = pixels.map(|[b, g, r, _]| [b, g, r].map(f64::from));
        let block = encode_terrain_bc3(
            &pixels,
            &colors,
            &colors.map(|color| color.map(|x| x / 255.0)),
        );
        assert_eq!(
            &block[8..],
            &[0x14, 0xf2, 0xf3, 0xe9, 0xfd, 0xbf, 0xbf, 0xaf]
        );
    }

    #[test]
    fn terrain_bc3_refines_multiple_channels_together() {
        let pixels = std::array::from_fn(|i| [128, 68 + (i % 4) as u8, 4 + (i / 4) as u8, 255]);
        let colors = pixels.map(|[b, g, r, _]| [b, g, r].map(f64::from));
        let block = encode_terrain_bc3(
            &pixels,
            &colors,
            &colors.map(|color| color.map(|x| x / 255.0)),
        );
        assert_eq!(
            &block[8..],
            &[0x50, 0x0a, 0x0f, 0x02, 0xab, 0xab, 0xaa, 0xaa]
        );
    }

    #[test]
    fn terrain_bc3_searches_near_the_center_of_a_narrow_filtered_block() {
        let red = [240.714_285_714_285_72, 242.5, 244.5, 246.5];
        let colors: [[f64; 3]; 16] = std::array::from_fn(|i| {
            let row = i / 4;
            let blue = if row == 3 { 158.125 } else { 158.0 };
            [blue, 56.5 + 2.0 * (i % 4) as f64, red[row]]
        });
        let pixels =
            colors.map(|[b, g, r]| [b.round() as u8, g.round() as u8, r.round() as u8, 255]);
        let block = encode_terrain_bc3(
            &pixels,
            &colors,
            &colors.map(|color| color.map(|x| x / 255.0)),
        );
        assert_eq!(
            &block[8..],
            &[0xd3, 0xf1, 0x13, 0xea, 0xfa, 0xe8, 0xe8, 0xe8]
        );
    }
}
