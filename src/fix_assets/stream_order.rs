//! Reproduces the SDK StreamSorter's ordering for linked RA3 PC streams.

use crate::manifest::{AssetEntry, AssetId};
use std::cmp::Reverse;
use std::collections::HashMap;

pub(super) fn order(assets: &[&AssetEntry<'_>], positions: &HashMap<AssetId, usize>) -> Vec<usize> {
    let mut buckets: [Vec<usize>; 24] = std::array::from_fn(|_| Vec::new());
    let mut duplicates: HashMap<_, Vec<_>> = HashMap::new();
    for (index, asset) in assets.iter().enumerate() {
        buckets[priority(asset)].push(index);
        if positions[&asset.id] != index {
            duplicates
                .entry(asset.id)
                .or_insert_with(|| vec![positions[&asset.id]])
                .push(index);
        }
    }
    for group in [4, 5, 6, 7, 15, 16, 17, 18, 19, 20, 22, 23] {
        buckets[group].sort_by_cached_key(|&index| name_key(assets[index].name));
    }
    let mut order: Vec<_> = buckets.into_iter().flatten().collect();
    let mut slots = vec![0; order.len()];
    for (slot, &index) in order.iter().enumerate() {
        slots[index] = slot;
    }

    // Walk backwards and move each forward reference directly before its owner.
    // Revisit the last moved asset so its own dependencies can move as well.
    let mut cursor = order.len().saturating_sub(1);
    while cursor > 0 {
        cursor -= 1;
        let owner = assets[order[cursor]];
        for id in owner.references.iter() {
            let Some(&index) = positions.get(&id) else {
                continue;
            };
            let slot = if let Some(copies) = duplicates.get(&id) {
                copies
                    .iter()
                    .map(|&index| slots[index])
                    .filter(|&slot| slot > cursor)
                    .min()
            } else {
                Some(slots[index]).filter(|&slot| slot > cursor)
            };
            if let Some(slot) = slot {
                order[cursor..=slot].rotate_right(1);
                for position in cursor..=slot {
                    slots[order[position]] = position;
                }
                cursor += 1;
            }
        }
    }

    // The final write looks up each sorted ID in the original unsorted stream.
    // Multiple records for the same ID therefore copy the first record and chunk.
    for index in &mut order {
        *index = positions[&assets[*index].id];
    }
    order
}

fn priority(asset: &AssetEntry<'_>) -> usize {
    if asset.chunk_sizes.as_array() == [0; 3] {
        return 0;
    }
    // These groups follow the SDK type IDs. Types without a group keep input
    // order in the default bucket immediately after the empty records.
    match asset.id.type_id {
        0x11d8bac7 | 0x15bdbf02 | 0x166b084d | 0x5608ee71 | 0xea2c2798 => 2,
        0x151d037c | 0x17e53184 | 0x1fb298d1 | 0x2c358b80 | 0x3c67c834 | 0x564a9693
        | 0x7046d9f8 | 0x851cb478 | 0xacef31a4 | 0xd414d1c3 => 3,
        0x844d7b9f | 0xa3a7af37 => 4,
        0x1553b19e => 5,
        0x7b6ae7d5 => 6,
        0x1fd451bf => 7,
        0x036b677b | 0x0b3906fa | 0x2c108648 | 0x5016f8c3 | 0x57495b42 | 0x88011b0e
        | 0x9c361a08 | 0xa38db775 | 0xc9dd2e6d | 0xcad58cc1 | 0xeed6a240 | 0xff7bdfbf => 8,
        0x3a9ce0b0 | 0x3daa8c20 | 0x423395e1 | 0x6c41e6dc => 9,
        0x0559c032 | 0x064b2184 | 0x0b63aef0 | 0x12cfe3ef | 0x16559496 | 0x1e0fc59e
        | 0x1f9865ce | 0x21e727da | 0x2b49bf71 | 0x30d2f544 | 0x373e10fa | 0x3a6c5e8e
        | 0x502eed32 | 0x5080a5d8 | 0x5b4c8eec | 0x5f969146 | 0x61d7ea40 | 0x77ac3b08
        | 0x8ca5a7d7 | 0x8e28081d | 0x9312b9ac | 0x9687f57b | 0xa6e6bba7 | 0xa78e592e
        | 0xac78ce63 | 0xd5d580f6 | 0xe3181c04 | 0xecbe73e8 | 0xecc2a1d3 | 0xf7ce0bbd => 10,
        0x242ff6d4 | 0x2448ae30 | 0x245eb4f9 | 0x2893e309 | 0x395a0fd6 | 0x56626220
        | 0x6114137e | 0x7125d746 | 0x928f51e4 | 0x98ee2743 | 0xa7a65dac | 0xbe06a9e5
        | 0xc2b1a262 | 0xd19d90c6 | 0xd99c40a9 | 0xfe0e84bb => 11,
        0x21ba45a7 | 0x90d951ad | 0xb5ad65f8 | 0xcf4aed23 | 0xd76b50c7 | 0xdefca2f6 => 12,
        0x1a2dc767 | 0x33a671f8 | 0x585e034e | 0x81d85efa | 0x9053d603 => 13,
        0x0b408bd4 | 0x3ddfa8bd | 0x66219699 | 0x8f7dc19b | 0xbc517dff | 0xf0f08712 => 14,
        0x28e7fd7f | 0x86682e78 | 0xad3568f5 | 0xc5e07887 | 0xe1afe75b | 0xf10f77ee => 15,
        0x9684c743 => 16,
        0xe86e4d61 => 17,
        0x94d4d96e => 18,
        0x6fbc4a9f => 19,
        0x942fff2d => 20,
        0x7d464170 | 0xd1aeb526 | 0xd51ae5e1 | 0xdebf8788 | 0xec066d65 => 21,
        0xf231d60d => 22,
        0xd6d4f18e => 23,
        _ => 1,
    }
}

fn name_key(name: &[u8]) -> (Vec<u8>, Vec<(Reverse<usize>, u8)>) {
    // Windows word collation for ASCII: punctuation precedes alphanumerics,
    // while apostrophes and hyphens only break ties between equal words.
    const CHARACTERS: &[u8] =
        b" !\"#$%&()*,./:;?@[\\]^_`{|}~+<=>0123456789abcdefghijklmnopqrstuvwxyz";
    let mut word = Vec::with_capacity(name.len());
    let mut punctuation = Vec::new();
    for byte in name.iter().copied() {
        match byte {
            b'\'' | b'-' => punctuation.push((Reverse(word.len()), byte)),
            _ => {
                let byte = byte.to_ascii_lowercase();
                let weight = CHARACTERS.iter().position(|&c| c == byte);
                word.push(weight.map_or(byte, |weight| weight as u8 + 1));
            }
        }
    }
    (word, punctuation)
}
