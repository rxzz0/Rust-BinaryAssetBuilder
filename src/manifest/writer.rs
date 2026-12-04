use super::{ASSET_ID_SIZE, AssetId, ByteOrder, HEADER_SIZE, Manifest, ManifestError, entry_size};
use std::collections::HashMap;

#[derive(Clone, Copy)]
enum NameDeduplication {
    Exact,
    None,
    EaHash,
}

impl Manifest<'_> {
    /// Encodes the manifest, preserving asset and referenced stream order.
    pub fn encode(&self) -> Result<Vec<u8>, ManifestError> {
        self.encode_tables(NameDeduplication::Exact, NameDeduplication::Exact, &[])
    }

    pub(crate) fn encode_merged_assets(&self) -> Result<Vec<u8>, ManifestError> {
        // EA AssetMerger writes each asset name and shares identical source paths.
        self.encode_tables(NameDeduplication::None, NameDeduplication::Exact, &[])
    }

    pub(crate) fn encode_resolver_assets(&self) -> Result<Vec<u8>, ManifestError> {
        self.encode_tables(NameDeduplication::None, NameDeduplication::None, &[])
    }

    pub(crate) fn encode_with_weak_references(
        &self,
        weak_references: &[Vec<AssetId>],
    ) -> Result<Vec<u8>, ManifestError> {
        self.encode_tables(
            NameDeduplication::EaHash,
            NameDeduplication::EaHash,
            weak_references,
        )
    }

    fn encode_tables(
        &self,
        asset_name_deduplication: NameDeduplication,
        source_name_deduplication: NameDeduplication,
        weak_references: &[Vec<AssetId>],
    ) -> Result<Vec<u8>, ManifestError> {
        entry_size(self.version)?;
        let mut output = vec![0; HEADER_SIZE];
        let mut references = Vec::new();
        let mut asset_names = NameBuffer::default();
        let mut source_names = NameBuffer::default();

        for (index, asset) in self.assets.iter().enumerate() {
            let reference_offset = entry_field(references.len(), "asset reference offset")?;
            let ids = asset.references.iter();
            let reference_count = entry_field(ids.len(), "asset reference count")?;
            // EA writes resolved weak IDs to the table but counts only strong IDs in the entry.
            for id in ids.chain(weak_references.get(index).into_iter().flatten().copied()) {
                for value in [id.type_id, id.instance_id] {
                    references.extend_from_slice(&self.byte_order.u32_bytes(value));
                }
            }

            let name_offset =
                asset_names.add(asset.name, "asset name", asset_name_deduplication)?;
            let source_offset = source_names.add(
                asset.source_file_name,
                "source file name",
                source_name_deduplication,
            )?;
            for value in [
                asset.id.type_id,
                asset.id.instance_id,
                asset.type_hash,
                asset.instance_hash,
                reference_offset,
                reference_count,
                name_offset,
                source_offset,
                entry_field(asset.chunk_sizes.instance as usize, "instance data size")?,
                entry_field(
                    asset.chunk_sizes.relocations as usize,
                    "relocation data size",
                )?,
                entry_field(asset.chunk_sizes.imports as usize, "import data size")?,
            ] {
                output.extend_from_slice(&self.byte_order.u32_bytes(value));
            }
            if self.version == 6 {
                output.extend_from_slice(
                    &self
                        .byte_order
                        .u32_bytes(asset.tokenized.unwrap_or_default()),
                );
            } else if asset.tokenized.is_some() {
                return Err(ManifestError::Invalid("version 5 tokenization flag"));
            }
        }

        let mut manifest_names = Vec::new();
        for reference in &self.referenced_manifests {
            manifest_names.push(if reference.is_patch { 2 } else { 1 });
            push_name(
                &mut manifest_names,
                reference.path,
                "referenced manifest path",
            )?;
        }

        output[0] = u8::from(self.byte_order == ByteOrder::Big);
        output[1] = u8::from(self.is_linked);
        output[2..4].copy_from_slice(&match self.byte_order {
            ByteOrder::Little => self.version.to_le_bytes(),
            ByteOrder::Big => self.version.to_be_bytes(),
        });
        let header_words = [
            self.stream_checksum,
            self.all_types_hash,
            header_field(self.assets.len(), "asset count")?,
            self.total_instance_data_size,
            self.max_chunk_sizes.instance,
            self.max_chunk_sizes.relocations,
            self.max_chunk_sizes.imports,
            header_field(references.len(), "asset reference buffer size")?,
            header_field(manifest_names.len(), "referenced manifest names size")?,
            header_field(asset_names.bytes.len(), "asset names size")?,
            header_field(source_names.bytes.len(), "source file names size")?,
        ];
        let (words, _) = output[4..HEADER_SIZE].as_chunks_mut::<4>();
        for (word, value) in words.iter_mut().zip(header_words) {
            *word = self.byte_order.u32_bytes(value);
        }

        output.extend(references);
        output.extend(manifest_names);
        output.extend(asset_names.bytes);
        output.extend(source_names.bytes);
        Ok(output)
    }

    /// Rewrites resolved reference types in a validated little-endian PC stream.
    pub(crate) fn replace_pc_reference_types(
        base: &mut [u8],
        manifest: &Self,
        replacements: &HashMap<AssetId, u32>,
    ) {
        let references_start = HEADER_SIZE + manifest.assets.len() * 48;
        for (index, asset) in manifest.assets.iter().enumerate() {
            let field = HEADER_SIZE + index * 48 + 16;
            let offset = u32::from_le_bytes(base[field..field + 4].try_into().unwrap()) as usize;
            for (index, id) in asset.references.iter().enumerate() {
                if let Some(&kind) = replacements.get(&id) {
                    let offset = references_start + offset + index * ASSET_ID_SIZE;
                    base[offset..offset + 4].copy_from_slice(&kind.to_le_bytes());
                }
            }
        }
    }

    /// Reorders the entries like StreamSorter while keeping the original table offsets.
    pub(crate) fn reorder_pc_entries(base: &[u8], order: &[usize]) -> Vec<u8> {
        let mut out = Vec::with_capacity(base.len());
        out.extend_from_slice(&base[..HEADER_SIZE]);
        for &index in order {
            let start = HEADER_SIZE + index * 48;
            out.extend_from_slice(&base[start..start + 48]);
        }
        out.extend_from_slice(&base[HEADER_SIZE + order.len() * 48..]);
        out
    }

    /// Prepends Resolver entries and tables, adjusting the offsets of the original entries.
    pub(crate) fn prepend_pc_entries(base: &[u8], prefix: &[u8]) -> Result<Vec<u8>, ManifestError> {
        let header = |bytes: &[u8], offset: usize| {
            u32::from_le_bytes(bytes[offset..offset + 4].try_into().unwrap())
        };
        let table_ranges = |bytes: &[u8]| {
            let mut cursor = HEADER_SIZE;
            [
                header(bytes, 12) as usize * 48,
                header(bytes, 32) as usize,
                header(bytes, 36) as usize,
                header(bytes, 40) as usize,
                header(bytes, 44) as usize,
            ]
            .map(|size| {
                let start = cursor;
                cursor += size;
                start..cursor
            })
        };
        let [pe, pr, pm, pn, ps] = table_ranges(prefix);
        let [be, br, bm, bn, bs] = table_ranges(base);
        debug_assert!(pm.is_empty());
        let offsets = [pr.len(), pn.len(), ps.len()];
        let mut out = base[..HEADER_SIZE].to_vec();
        for offset in [12, 16, 32, 40, 44] {
            let total = header(base, offset)
                .checked_add(header(prefix, offset))
                .ok_or(ManifestError::Invalid("merged stream header size"))?;
            out[offset..offset + 4].copy_from_slice(&total.to_le_bytes());
        }
        for offset in [20, 24, 28] {
            let max = header(base, offset).max(header(prefix, offset));
            out[offset..offset + 4].copy_from_slice(&max.to_le_bytes());
        }
        out.extend_from_slice(&prefix[pe]);
        for entry in base[be].as_chunks::<48>().0 {
            let start = out.len();
            out.extend_from_slice(entry);
            for (offset, add) in [16, 24, 28].into_iter().zip(offsets) {
                let value = entry_field(header(entry, offset) as usize + add, "merged offset")?;
                out[start + offset..start + offset + 4].copy_from_slice(&value.to_le_bytes());
            }
        }
        for (bytes, range) in [
            (prefix, pr),
            (base, br),
            (base, bm),
            (prefix, pn),
            (base, bn),
            (prefix, ps),
            (base, bs),
        ] {
            out.extend_from_slice(&bytes[range]);
        }
        Ok(out)
    }

    /// Builds an empty patch while preserving the base's name and reference tables.
    pub(crate) fn inherited_patch(base: &[u8], name: &[u8]) -> Result<Vec<u8>, ManifestError> {
        let manifest = Manifest::parse(base)?;
        let entry_size = entry_size(manifest.version)?;
        let entries_end = HEADER_SIZE + manifest.assets.len() * entry_size;
        let word = |offset| {
            manifest
                .byte_order
                .u32(base[offset..offset + 4].try_into().unwrap()) as usize
        };
        let references_end = entries_end + word(32);
        let stream_names_end = references_end + word(36);
        let mut stream_names = vec![2];
        push_name(&mut stream_names, name, "patch base name")?;
        let size = header_field(stream_names.len(), "referenced manifest names size")?;
        let mut patch = base[..references_end].to_vec();
        patch[36..40].copy_from_slice(&manifest.byte_order.u32_bytes(size));
        for entry in patch[HEADER_SIZE..entries_end].chunks_exact_mut(entry_size) {
            entry[32..44].fill(0);
        }
        patch.extend(stream_names);
        patch.extend_from_slice(&base[stream_names_end..]);
        Ok(patch)
    }
}

#[derive(Default)]
struct NameBuffer<'a> {
    bytes: Vec<u8>,
    offsets: HashMap<NameKey<'a>, u32>,
}

#[derive(Eq, Hash, PartialEq)]
enum NameKey<'a> {
    Exact(&'a [u8]),
    EaHash(i32),
}

impl<'a> NameBuffer<'a> {
    fn add(
        &mut self,
        name: &'a [u8],
        field: &'static str,
        deduplicate: NameDeduplication,
    ) -> Result<u32, ManifestError> {
        let key = match deduplicate {
            NameDeduplication::Exact => Some(NameKey::Exact(name)),
            NameDeduplication::None => None,
            NameDeduplication::EaHash => Some(
                std::str::from_utf8(name).map_or(NameKey::Exact(name), |text| {
                    NameKey::EaHash(ea_name_hash(text))
                }),
            ),
        };
        if let Some(offset) = key.as_ref().and_then(|key| self.offsets.get(key)) {
            return Ok(*offset);
        }
        let offset = entry_field(self.bytes.len(), field)?;
        push_name(&mut self.bytes, name, field)?;
        if let Some(key) = key {
            self.offsets.insert(key, offset);
        }
        Ok(offset)
    }
}

// EA's NameBuffer keys on the legacy Windows .NET string hash. The first
// string owns its offset even if a different string hashes to the same value.
fn ea_name_hash(name: &str) -> i32 {
    let mut hashes = [(5381 << 16) + 5381; 2];
    let mut units = name.encode_utf16();
    let mut index = 0;
    while let Some(low) = units.next() {
        let high = units.next().unwrap_or_default();
        let word = i32::from(low) | (i32::from(high) << 16);
        let hash: i32 = hashes[index];
        hashes[index] = hash.wrapping_mul(33).wrapping_add(hash >> 27) ^ word;
        index ^= 1;
    }
    hashes[0].wrapping_add(hashes[1].wrapping_mul(1_566_083_941))
}

fn push_name(output: &mut Vec<u8>, name: &[u8], field: &'static str) -> Result<(), ManifestError> {
    if name.contains(&0) {
        return Err(ManifestError::Invalid(field));
    }
    output.extend_from_slice(name);
    output.push(0);
    Ok(())
}

fn entry_field(value: usize, field: &'static str) -> Result<u32, ManifestError> {
    i32::try_from(value)
        .map(|value| value as u32)
        .map_err(|_| ManifestError::Invalid(field))
}

fn header_field(value: usize, field: &'static str) -> Result<u32, ManifestError> {
    u32::try_from(value).map_err(|_| ManifestError::Invalid(field))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ea_name_buffer_reuses_the_first_offset_for_colliding_names() {
        let first = b"ArmorTemplate:ParityvQaAwRjO";
        let second = b"ArmorTemplate:ParityguVqeMFa";
        let mut buffer = NameBuffer::default();
        let add = |buffer: &mut NameBuffer<'_>, name: &'static [u8]| {
            buffer.add(name, "asset name", NameDeduplication::EaHash)
        };
        assert_eq!(add(&mut buffer, first).unwrap(), 0);
        assert_eq!(add(&mut buffer, second).unwrap(), 0);
        assert_eq!(buffer.bytes, [first.as_slice(), &[0]].concat());
    }
}
