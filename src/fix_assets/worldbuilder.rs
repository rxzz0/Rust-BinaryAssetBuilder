//! Resolves stock WorldBuilder dependencies for the SDK's Fix Assets step.

use super::{FixResult, invalid, stream_order};
use crate::compile::stock_render_reference;
use crate::compile_batch::{Contents, Output};
use crate::manifest::{AssetEntry, AssetId, ByteOrder, ChunkSizes, Manifest};
use crate::sdk_references::member_range;
use std::borrow::Borrow;
use std::collections::{HashMap, HashSet};
use std::fs::File;
use std::io::{self, BufReader, Read, Seek, SeekFrom};
use std::ops::Range;
use std::path::Path;

const EXTENSIONS: [&str; 3] = ["bin", "relo", "imp"];
type ChunkRanges = [Range<u64>; 3];

pub(super) fn resolve(
    input: &Path,
    game_data: &Path,
    mut base: Vec<u8>,
    manifest: &Manifest<'_>,
    external: &HashSet<AssetId>,
    allow_missing: bool,
    stats: &mut FixResult,
) -> io::Result<(Vec<u8>, Vec<Output>)> {
    let archive = ["WBData_12.big", "WBData.big"]
        .map(|name| game_data.join(name))
        .into_iter()
        .find(|path| path.is_file())
        .ok_or_else(|| {
            io::Error::new(
                io::ErrorKind::NotFound,
                format!(
                    "WorldBuilder BIG archive is missing from {}",
                    game_data.display()
                ),
            )
        })?;
    let mut file = BufReader::new(File::open(&archive)?);
    let stock_range = member_range(&mut file, "worldbuilder.manifest")?;
    let length = stock_range.end - stock_range.start;
    if length > 0xff_ffff {
        return Err(invalid("WorldBuilder manifest is too large"));
    }
    file.seek(SeekFrom::Start(stock_range.start))?;
    let mut stock_bytes = vec![0; length as usize];
    file.read_exact(&mut stock_bytes)?;
    let stock = Manifest::parse(&stock_bytes).map_err(invalid)?;
    if stock.version != 6
        || stock.byte_order != ByteOrder::Little
        || !stock.is_linked
        || stock.all_types_hash != manifest.all_types_hash
    {
        return Err(invalid("expected a linked RA3 PC WorldBuilder manifest"));
    }

    let stock_index: HashMap<_, _> = stock
        .assets
        .iter()
        .enumerate()
        .map(|(index, asset)| (asset.id, index))
        .collect();
    let local_ids: HashSet<_> = manifest.assets.iter().map(|asset| asset.id).collect();
    // The raw static stream preserves abstract WorldBuilder render references.
    // Resolve them here before collecting and ordering stock dependencies.
    let replacements: HashMap<_, _> = manifest
        .assets
        .iter()
        .flat_map(|asset| asset.references.iter())
        .filter(|id| !local_ids.contains(id) && !external.contains(id))
        .filter_map(|id| {
            stock_render_reference(id, |candidate| stock_index.contains_key(candidate))
                .map(|target| (id, target.type_id))
        })
        .collect();
    let resolved_bytes;
    let resolved_manifest;
    let manifest = if replacements.is_empty() {
        manifest
    } else {
        Manifest::replace_pc_reference_types(&mut base, manifest, &replacements);
        resolved_bytes = base.clone();
        resolved_manifest = Manifest::parse(&resolved_bytes).map_err(invalid)?;
        &resolved_manifest
    };
    let roots = manifest
        .assets
        .iter()
        .flat_map(|asset| asset.references.iter())
        .filter(|id| !local_ids.contains(id) && !external.contains(id))
        .filter_map(|id| stock_index.get(&id).copied());
    let imported = postorder(&stock.assets, &stock_index, roots, external)?;
    stats.worldbuilder_assets = imported.len();
    let added = imported.len();
    let mut assets: Vec<_> = imported.iter().map(|&i| &stock.assets[i]).collect();
    assets.extend(&manifest.assets);
    stats.assets = assets.len();

    let mut positions = HashMap::with_capacity(assets.len());
    for (index, asset) in assets.iter().enumerate() {
        positions.entry(asset.id).or_insert(index);
    }
    validate_references(&assets, &positions, external, allow_missing)?;
    // Reject dependency cycles before the sorter's backward moves.
    postorder(&assets, &positions, 0..assets.len(), &HashSet::new())?;
    let order = stream_order::order(&assets, &positions);

    if added > 0 {
        let (total, maxima) = chunk_totals(&assets[..added])?;
        let prefix = Manifest {
            assets: assets[..added].iter().map(|&asset| asset.clone()).collect(),
            total_instance_data_size: total,
            max_chunk_sizes: maxima,
            referenced_manifests: Vec::new(),
            ..stock
        };
        base =
            Manifest::prepend_pc_entries(&base, &prefix.encode_resolver_assets().map_err(invalid)?)
                .map_err(invalid)?;
    }
    if added == 0 && order.iter().copied().eq(0..order.len()) {
        return Ok((base, Vec::new()));
    }
    base = Manifest::reorder_pc_entries(&base, &order);

    let stock_members = if added == 0 {
        [0..0, 0..0, 0..0]
    } else {
        let mut members = [0..0, 0..0, 0..0];
        for (extension, member) in EXTENSIONS.into_iter().zip(&mut members) {
            *member = member_range(&mut file, &format!("worldbuilder.{extension}"))?;
            file.seek(SeekFrom::Start(member.start))?;
            let mut checksum = [0; 4];
            file.read_exact(&mut checksum)?;
            if member.end - member.start < 4 || checksum != stock.stream_checksum.to_le_bytes() {
                return Err(invalid(format!(
                    "invalid WorldBuilder {extension} checksum"
                )));
            }
        }
        members
    };
    let stock_offsets = chunk_ranges(&stock.assets, stock_members.each_ref().map(|m| m.start + 4));
    let local_offsets = chunk_ranges(&manifest.assets, [4; 3]);
    let mut outputs = Vec::new();
    for (column, extension) in EXTENSIONS.into_iter().enumerate() {
        let local = input.with_extension(extension);
        let mut ranges = vec![(0, 0..4)];
        for &index in &order {
            let (source, range) = if index < added {
                let range = &stock_offsets[imported[index]][column];
                if range.end > stock_members[column].end {
                    return Err(invalid(format!(
                        "WorldBuilder {extension} member is truncated"
                    )));
                }
                (1, range)
            } else {
                (0, &local_offsets[index - added][column])
            };
            if range.is_empty() {
                continue;
            }
            let last = ranges.last_mut().unwrap();
            if last.0 == source && last.1.end == range.start {
                last.1.end = range.end;
            } else {
                ranges.push((source, range.clone()));
            }
        }
        outputs.push((
            local.file_name().unwrap().to_owned(),
            Contents::LinkedRanges {
                sources: [local, archive.clone()],
                ranges,
            },
        ));
    }
    Ok((base, outputs))
}

pub(super) fn postorder<'a>(
    assets: &[impl Borrow<AssetEntry<'a>>],
    positions: &HashMap<AssetId, usize>,
    roots: impl IntoIterator<Item = usize>,
    excluded: &HashSet<AssetId>,
) -> io::Result<Vec<usize>> {
    let mut finished = vec![false; assets.len()];
    let mut active = vec![false; assets.len()];
    let mut order = Vec::new();
    let mut stack = Vec::new();
    for root in roots {
        if finished[root] {
            continue;
        }
        active[root] = true;
        stack.push((root, assets[root].borrow().references.iter()));
        while let Some((index, references)) = stack.last_mut() {
            if let Some(id) = references.next() {
                if !excluded.contains(&id)
                    && let Some(&dependency) = positions.get(&id)
                    && !finished[dependency]
                {
                    if active[dependency] {
                        return Err(invalid("cycle in linked asset dependencies"));
                    }
                    active[dependency] = true;
                    stack.push((dependency, assets[dependency].borrow().references.iter()));
                }
            } else {
                let index = *index;
                active[index] = false;
                finished[index] = true;
                order.push(index);
                stack.pop();
            }
        }
    }
    Ok(order)
}

fn validate_references(
    assets: &[&AssetEntry<'_>],
    positions: &HashMap<AssetId, usize>,
    external: &HashSet<AssetId>,
    allow_missing: bool,
) -> io::Result<()> {
    let mut missing = HashSet::new();
    for asset in assets {
        for id in asset.references.iter() {
            if !positions.contains_key(&id) && !external.contains(&id) && missing.insert(id) {
                let name = String::from_utf8_lossy(asset.name);
                if !allow_missing {
                    return Err(invalid(format!(
                        "{name} references unresolved asset {:08x}:{:08x}",
                        id.type_id, id.instance_id
                    )));
                }
                crate::compile::warning(format_args!(
                    "Unknown asset '{:08x}:{:08x}' referenced from '{name}' while fixing assets",
                    id.type_id, id.instance_id
                ));
            }
        }
    }
    Ok(())
}

fn chunk_ranges(assets: &[AssetEntry<'_>], mut starts: [u64; 3]) -> Vec<ChunkRanges> {
    assets
        .iter()
        .map(|asset| {
            std::array::from_fn(|column| {
                let start = starts[column];
                starts[column] += u64::from(asset.chunk_sizes.as_array()[column]);
                start..starts[column]
            })
        })
        .collect()
}

fn chunk_totals(assets: &[&AssetEntry<'_>]) -> io::Result<(u32, ChunkSizes)> {
    let mut total = 0u32;
    let mut maxima = [0; 3];
    for asset in assets {
        total = total
            .checked_add(asset.chunk_sizes.instance)
            .ok_or_else(|| invalid("linked stream is too large"))?;
        for (max, size) in maxima.iter_mut().zip(asset.chunk_sizes.as_array()) {
            *max = (*max).max(size);
        }
    }
    let [instance, relocations, imports] = maxima;
    Ok((
        total,
        ChunkSizes {
            instance,
            relocations,
            imports,
        },
    ))
}
