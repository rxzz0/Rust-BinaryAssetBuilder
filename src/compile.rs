//! Compiles supported Red Alert 3 PC XML streams.

use crate::hash::{fast_hash, fast_hash_with_seed, fast_hash_with_signed_tail};
use crate::linked_stream::LinkedFiles;
use crate::manifest::{
    AssetEntry, AssetId, AssetReferences, ByteOrder, ChunkSizes, Manifest, ReferencedManifest,
};
use crate::sdk_references::{AUDIO_BASE, AUDIO_PATCH, is_stock_audio_catalog};
use expressions::{Definitions, expand_assets, merge_definitions, read_definitions};
use roxmltree::{Document, Node, NodeId};
use std::borrow::Cow;
use std::cell::RefCell;
use std::cmp::Reverse;
use std::collections::{HashMap, HashSet, VecDeque};
use std::fs;
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::{Arc, OnceLock, mpsc};

use std::time::{Duration, Instant};

use asset_workers::Encoders;
use build_log::BuildLog;

pub(crate) mod asset_workers;
pub(crate) mod build_log;
mod coverage;
mod expressions;
pub(crate) mod map_cache;
mod merge_assets;
mod precompiled;
mod sdk_maps;
pub(crate) use sdk_maps::{
    MapChoice, MapPriority, configured_map_roots, log_shadowed_map, map_folders,
};
mod sdk_static;
mod static_assets;
mod stream_order;
mod string_hash_stream;
mod string_hashes;
mod terrain_atlas;
mod texture;
mod xinclude;

pub use crate::compile_batch::{compile_apt_ui_directory, write_compiled_stream};
pub use coverage::{sdk_coverage, verify_ea_batch};
pub use merge_assets::merge_assets;
pub use sdk_maps::{compile_sdk_map_overrides, compile_sdk_maps};
pub use sdk_static::{
    SdkStaticOptions, compile_sdk_global, compile_sdk_static, compile_sdk_static_with_options,
    compile_sdk_static_with_string_hashes,
};

const SAGE_NS: &str = "uri:ea.com:eala:asset";
const XML_NS: &str = "http://www.w3.org/XML/1998/namespace";
const FILE_HASH_BLOCK: usize = 0x100000;
pub(crate) const RA3_ALL_TYPES_HASH: u32 = 0x54ee_e764;
const RELOCATIONS: [u8; 8] = [4, 0, 0, 0, 255, 255, 255, 255];

pub struct CompiledStream {
    pub manifest: Vec<u8>,
    pub files: LinkedFiles,
    pub custom_data: Vec<(String, CustomData)>,
}

pub enum CustomData {
    Source(PathBuf, u32),
    Bytes(Vec<u8>),
}

/// Compiles a linked RA3 PC stream from AptUI declarations and their includes.
pub fn compile_apt_ui(input: &Path, data_root: &Path) -> io::Result<CompiledStream> {
    compile(input, data_root, None, ReferenceMode::Explicit)
}

/// Compiles supported static XML assets against the SDK's precompiled streams.
pub fn compile_static(
    input: &Path,
    data_root: &Path,
    reference_directory: &Path,
) -> io::Result<CompiledStream> {
    compile(
        input,
        data_root,
        Some(reference_directory),
        ReferenceMode::Explicit,
    )
}

/// Compiles an RA3 map stream linked against the SDK's WorldBuilder assets.
pub fn compile_map(
    input: &Path,
    data_root: &Path,
    reference_directory: &Path,
) -> io::Result<CompiledStream> {
    compile(
        input,
        data_root,
        Some(reference_directory),
        ReferenceMode::Map,
    )
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum ReferenceMode {
    Explicit,
    SdkStatic,
    Implicit,
    Map,
}

const SDK_BASE_MANIFESTS: [&str; 3] = ["audio.manifest", "global.manifest", "static.manifest"];

fn sdk_manifest_path(directory: &Path, relative: &Path, name: &str) -> PathBuf {
    let path = directory.join(relative);
    if SDK_BASE_MANIFESTS.contains(&name) && !map_cache::is_file(&path) {
        let nested = directory.join("sagexml").join(relative);
        if map_cache::is_file(&nested) {
            return nested;
        }
    }
    path
}

impl ReferenceMode {
    fn validates_schema(self) -> bool {
        self != Self::Map
    }
}

fn compile(
    input: &Path,
    data_root: &Path,
    reference_directory: Option<&Path>,
    reference_mode: ReferenceMode,
) -> io::Result<CompiledStream> {
    compile_with_source_references(
        input,
        data_root,
        reference_directory,
        reference_mode,
        None,
        None,
        None,
    )
    .map(|(stream, _)| stream)
}

fn compile_with_source_references(
    input: &Path,
    data_root: &Path,
    reference_directory: Option<&Path>,
    reference_mode: ReferenceMode,
    source_references: Option<&mut sdk_static::SourceReferences>,
    configured_map: Option<&sdk_maps::ConfiguredMapDirectory>,
    shared_worldbuilder: Option<&Manifest<'_>>,
) -> io::Result<(CompiledStream, HashSet<AssetId>)> {
    let root = fs::canonicalize(data_root)?;
    let resolved_input = fs::canonicalize(input)?;
    let redirected_directory = if configured_map.is_some() {
        None
    } else if let Some(references) = source_references.as_deref() {
        references.redirected_sdk.clone()
    } else if reference_mode == ReferenceMode::Map {
        if resolved_input.starts_with(&root) {
            None
        } else {
            input.parent().and_then(|directory| {
                redirected_sdk_map_directory(directory, data_root, &root, &resolved_input)
            })
        }
    } else {
        let redirected_directory = match (reference_mode, reference_directory) {
            (ReferenceMode::Implicit, _) => Some("AdditionalMaps"),
            (_, None) => Some("AptUI"),
            _ => None,
        };
        redirected_directory
            .filter(|_| !resolved_input.starts_with(&root))
            .and_then(|directory| {
                redirected_sdk_directory(input, data_root, &resolved_input, Some(directory))
            })
    };
    let redirects = match configured_map {
        Some(map) => map.redirects.clone(),
        None => redirected_directory.into_iter().collect(),
    };
    let mod_root = configured_map
        .map(|map| root.join(&map.mod_relative))
        .or_else(|| {
            sdk_relative_path(&resolved_input, &root, &redirects).and_then(|relative| {
                let mut components = relative.iter();
                let mods = components.next()?;
                let name = components.next()?;
                mods.eq_ignore_ascii_case("mods")
                    .then(|| root.join(mods).join(name))
            })
        });
    let is_map = reference_mode == ReferenceMode::Map;
    let map_root = if is_map {
        resolved_input.parent()
    } else {
        None
    };
    let paths = |directory, sdk_directory| {
        search_paths(
            &root,
            map_root,
            mod_root.as_deref(),
            directory,
            sdk_directory,
        )
    };
    let worldbuilder = match (reference_mode, reference_directory) {
        (ReferenceMode::Map, _) if shared_worldbuilder.is_some() => None,
        (ReferenceMode::Map, Some(directory)) => {
            Some(crate::fix_assets::read_worldbuilder_manifest(directory)?)
        }
        (ReferenceMode::SdkStatic, Some(directory)) => {
            match crate::fix_assets::read_worldbuilder_manifest(directory) {
                Ok(bytes) => Some(bytes),
                Err(error) if error.kind() == io::ErrorKind::NotFound => None,
                Err(error) => return Err(error),
            }
        }
        _ => None,
    };
    let worldbuilder = worldbuilder
        .as_deref()
        .map(Manifest::parse)
        .transpose()
        .map_err(io::Error::other)?;
    let schema_root = root.join("Schemas/xsd");
    let schema_entry = schema_root.join("CnC3Types.xsd");
    map_cache::watch(&schema_entry);
    let game_object_schema = if reference_directory.is_some() && schema_entry.try_exists()? {
        Some(static_assets::game_object::Schema::load(&schema_root)?)
    } else {
        None
    };
    let mut compiler = Compiler {
        log: BuildLog::start(&resolved_input, &root),
        data_paths: paths("Data", "SageXml"),
        art_paths: paths("Art", "Art"),
        audio_paths: paths("Audio", "Audio"),
        map_art_path: map_root.map(|map| map.join("Art")),
        root,
        redirects,
        external_map_root: configured_map.and_then(|map| map.external_root()),
        visited: HashSet::new(),
        active: HashSet::new(),
        ids: HashSet::new(),
        static_asset_locations: HashMap::new(),
        next_document_order: 0,
        encoders: if reference_mode == ReferenceMode::SdkStatic
            && source_references
                .as_ref()
                .is_none_or(|references| references.is_root())
        {
            Encoders::start()?
        } else {
            None
        },
        pending: VecDeque::new(),
        local_assets: HashSet::new(),
        asset_document: None,
        assets: Vec::new(),
        shadowed_custom_data: Vec::new(),
        tentative: HashMap::new(),
        map_all_includes: HashMap::new(),
        map_source: map_root.map(|_| resolved_input.clone()),
        definitions: HashMap::new(),
        forward_inheritance: HashMap::new(),
        xml_fragments: HashMap::new(),
        game_object_schema,
        music_headers: HashMap::new(),
        reference_directory,
        reference_mode,
        source_references,
        referenced_manifests: Vec::new(),
        reference_sources: HashSet::new(),
        external_ids: HashSet::new(),
        map_mod_ids: HashSet::new(),
    };
    if let (true, Some(mod_root), Some(references)) = (is_map, mod_root, reference_directory) {
        let relative = mod_root.strip_prefix(&compiler.root).unwrap();
        let stream_root = references.join(relative).join("data");
        let manifest = stream_root.join("mod.manifest");
        map_cache::watch(&manifest);
        if manifest.try_exists()? {
            // ModStudio loads the mod before the map. Its assets are available for
            // reference resolution without adding a map-relative manifest import.
            compiler.read_reference_manifest_with_dependencies(&manifest, Some(&stream_root))?;
            compiler.map_mod_ids = std::mem::take(&mut compiler.external_ids);
        }
    }
    let traversal = compiler.read_document(&resolved_input, false, false, false);
    while !compiler.pending.is_empty() {
        compiler.commit_pending()?;
    }
    traversal?;
    compiler.add_referenced_instances()?;
    compiler.finish(shared_worldbuilder.or(worldbuilder.as_ref()))
}

#[derive(Clone)]
struct RedirectedSdkDirectory {
    sdk_relative: PathBuf,
    physical: PathBuf,
}

fn redirected_sdk_map_directory(
    directory: &Path,
    sdk_root: &Path,
    canonical_sdk: &Path,
    resolved: &Path,
) -> Option<RedirectedSdkDirectory> {
    let sdk_root = std::path::absolute(sdk_root).ok()?;
    let directory = std::path::absolute(directory).ok()?;
    let relative = sdk_maps::relative_sdk_path(&directory, &sdk_root)?;
    if !relative
        .components()
        .all(|part| matches!(part, std::path::Component::Normal(_)))
    {
        return None;
    }
    let mut parts = relative.iter();
    let (mods, _name, misc, data, maps) = (
        parts.next()?,
        parts.next()?,
        parts.next()?,
        parts.next()?,
        parts.next()?,
    );
    if !mods.eq_ignore_ascii_case("Mods")
        || !misc.eq_ignore_ascii_case("Misc")
        || !data.eq_ignore_ascii_case("Data")
        || !maps.eq_ignore_ascii_case("Maps")
    {
        return None;
    }
    redirected_map_tree(&relative, &sdk_root, canonical_sdk, resolved)
}

fn redirected_map_tree(
    relative: &Path,
    sdk_root: &Path,
    canonical_sdk: &Path,
    resolved: &Path,
) -> Option<RedirectedSdkDirectory> {
    let mut parts = relative.iter();
    let mut sdk_relative = PathBuf::from(parts.next()?);
    for part in parts {
        sdk_relative.push(part);
        let physical = fs::canonicalize(sdk_root.join(&sdk_relative)).ok()?;
        if !physical.starts_with(canonical_sdk) {
            // A linked mod can use its Art/Data siblings. A separately linked
            // map tree can only use files under that tree or the SDK.
            return resolved
                .starts_with(&physical)
                .then_some(RedirectedSdkDirectory {
                    sdk_relative,
                    physical,
                });
        }
    }
    None
}

fn redirected_sdk_directory(
    input: &Path,
    data_root: &Path,
    resolved: &Path,
    expected_directory: Option<&str>,
) -> Option<RedirectedSdkDirectory> {
    let input = std::path::absolute(input).ok()?;
    let data_root = std::path::absolute(data_root).ok()?;
    let relative = input.strip_prefix(&data_root).ok()?;
    if !relative
        .components()
        .all(|part| matches!(part, std::path::Component::Normal(_)))
    {
        return None;
    }
    let mut parts = relative.iter();
    let (mods, name, data) = (parts.next()?, parts.next()?, parts.next()?);
    if !mods.eq_ignore_ascii_case("Mods") || !data.eq_ignore_ascii_case("Data") {
        return None;
    }
    let mod_path = PathBuf::from(mods).join(name);
    let mod_data = mod_path.join(data);
    let directory = parts.next()?;
    let Some(expected_directory) = expected_directory else {
        let physical_data = fs::canonicalize(data_root.join(&mod_data)).ok()?;
        if !resolved.starts_with(&physical_data) {
            return None;
        }
        // Step 6 also reads Art and Audio from the same mod. If only Data is
        // redirected, keep its physical directory as the boundary.
        let physical_mod = fs::canonicalize(data_root.join(&mod_path)).ok()?;
        if physical_data.parent() == Some(physical_mod.as_path())
            && physical_data
                .file_name()
                .is_some_and(|name| name.eq_ignore_ascii_case(data))
        {
            return Some(RedirectedSdkDirectory {
                sdk_relative: mod_path,
                physical: physical_mod,
            });
        }
        return Some(RedirectedSdkDirectory {
            sdk_relative: mod_data,
            physical: physical_data,
        });
    };
    if !directory.eq_ignore_ascii_case(expected_directory) {
        return None;
    }
    let sdk_relative = mod_data.join(directory);
    // Resolve the directory separately so a linked file inside it cannot
    // extend the allowed tree to an unrelated location.
    let physical = fs::canonicalize(data_root.join(&sdk_relative)).ok()?;
    // A redirected mod Data tree can include siblings of AdditionalMaps.
    // An independently linked AdditionalMaps directory keeps its own boundary.
    if expected_directory == "AdditionalMaps"
        && let Ok(physical_data) = fs::canonicalize(data_root.join(&mod_data))
        && physical.parent() == Some(physical_data.as_path())
        && physical
            .file_name()
            .is_some_and(|name| name.eq_ignore_ascii_case(directory))
        && resolved.starts_with(&physical)
    {
        return Some(RedirectedSdkDirectory {
            sdk_relative: mod_data,
            physical: physical_data,
        });
    }
    resolved
        .starts_with(&physical)
        .then_some(RedirectedSdkDirectory {
            sdk_relative,
            physical,
        })
}

fn sdk_relative_path<'a>(
    path: &'a Path,
    root: &Path,
    redirects: &[RedirectedSdkDirectory],
) -> Option<Cow<'a, Path>> {
    if let Ok(relative) = path.strip_prefix(root) {
        return Some(Cow::Borrowed(relative));
    }
    redirects.iter().find_map(|directory| {
        let relative = path.strip_prefix(&directory.physical).ok()?;
        Some(Cow::Owned(directory.sdk_relative.join(relative)))
    })
}

fn search_paths(
    root: &Path,
    map_root: Option<&Path>,
    mod_root: Option<&Path>,
    directory: &str,
    sdk_directory: &str,
) -> Vec<PathBuf> {
    let mut paths = vec![root.to_path_buf()];
    if let Some(map_root) = map_root {
        paths.push(map_root.join(directory));
    }
    if let Some(mod_root) = mod_root {
        paths.push(mod_root.join(directory));
    }
    paths.extend([root.join("Mods"), root.join(sdk_directory)]);
    paths
}

struct Compiler<'a> {
    log: Option<BuildLog>,
    root: PathBuf,
    redirects: Vec<RedirectedSdkDirectory>,
    external_map_root: Option<&'a Path>,
    data_paths: Vec<PathBuf>,
    art_paths: Vec<PathBuf>,
    audio_paths: Vec<PathBuf>,
    visited: HashSet<(PathBuf, bool)>,
    active: HashSet<PathBuf>,
    ids: HashSet<AssetId>,
    static_asset_locations: HashMap<AssetId, (usize, usize)>,
    next_document_order: usize,
    encoders: Option<Encoders>,
    pending: VecDeque<PendingAsset>,
    local_assets: HashSet<AssetId>,
    asset_document: Option<usize>,
    assets: Vec<CompiledAsset>,
    shadowed_custom_data: Vec<(String, CustomData)>,
    tentative: HashMap<AssetId, Vec<TentativeAsset>>,
    map_all_includes: HashMap<PathBuf, Vec<PathBuf>>,
    map_source: Option<PathBuf>,
    definitions: HashMap<PathBuf, Rc<Definitions>>,
    forward_inheritance: HashMap<PathBuf, HashMap<usize, usize>>,
    xml_fragments: HashMap<PathBuf, Rc<str>>,
    game_object_schema: Option<static_assets::game_object::Schema>,
    music_headers: HashMap<PathBuf, static_assets::music::Header>,
    reference_directory: Option<&'a Path>,
    source_references: Option<&'a mut sdk_static::SourceReferences>,
    reference_mode: ReferenceMode,
    map_art_path: Option<PathBuf>,
    referenced_manifests: Vec<String>,
    reference_sources: HashSet<PathBuf>,
    external_ids: HashSet<AssetId>,
    map_mod_ids: HashSet<AssetId>,
}

struct PendingAsset {
    path: PathBuf,
    document_order: usize,
    result: AssetResult,
}

enum AssetResult {
    Ready(io::Result<Box<TimedAsset>>),
    Running(mpsc::Receiver<io::Result<TimedAsset>>),
}

type TimedAsset = (CompiledAsset, Duration);

fn time_asset(
    detailed: bool,
    encode: impl FnOnce() -> io::Result<CompiledAsset>,
) -> io::Result<TimedAsset> {
    let start = detailed.then(Instant::now);
    let asset = encode()?;
    Ok((asset, start.map_or(Duration::ZERO, |start| start.elapsed())))
}

#[derive(Clone)]
struct TentativeAsset {
    path: PathBuf,
    source: Rc<str>,
    xml: Rc<str>,
    node: NodeId,
    order: usize,
    same_id_override: bool,
}

struct CompiledAsset {
    id: AssetId,
    type_hash: u32,
    instance_hash: u32,
    name: String,
    source: String,
    payload: Vec<u8>,
    relocations: Vec<u8>,
    imports: Vec<u8>,
    references: Vec<AssetReference>,
    weak_references: Vec<AssetReference>,
    custom_data: Option<CustomData>,
    tokenized: bool,
    sort_order: u8,
}

impl CompiledAsset {
    fn into_custom_data(self) -> Option<(String, CustomData)> {
        let data = self.custom_data?;
        Some((
            format!(
                "{:08x}.{:08x}.{:08x}.{:08x}.cdata",
                self.id.type_id, self.type_hash, self.id.instance_id, self.instance_hash
            ),
            data,
        ))
    }
}

#[derive(PartialEq, Eq)]
struct AssetReference {
    id: AssetId,
    external_type: Option<u32>,
    name: Option<Box<str>>,
}

impl From<AssetId> for AssetReference {
    fn from(id: AssetId) -> Self {
        Self {
            id,
            external_type: None,
            name: None,
        }
    }
}

const BASE_ASSET_TYPE: u32 = 0x50c6_8ad4;
const AUDIO_ASSET_TYPE: u32 = 0x4053_c714;
pub(crate) const RENDER_ASSET_TYPE: u32 = 0xb22f_87c9;
const RENDER_ASSET_SUBTYPES: &[&str] = &["W3DContainer", "W3DMesh", "W3DCollisionBox"];
const ART_W3X_TYPES: &[&str] = &[
    "W3DContainer",
    "W3DMesh",
    "W3DCollisionBox",
    "W3DHierarchy",
    "W3DAnimation",
];
const ART_W3X_PLACEHOLDER_TYPES: &[&str] = &[
    "W3DContainer",
    "W3DCollisionBox",
    "W3DHierarchy",
    "W3DAnimation",
];
const ART_TEXTURE_TYPES: &[&str] = &["Texture", "OnDemandTexture"];

fn sdk_art_ids<'a>(
    root: &Path,
    references: impl Iterator<Item = &'a AssetReference>,
) -> io::Result<HashSet<AssetId>> {
    let mut referenced_names = HashSet::new();
    let mut w3x_basenames = HashSet::new();
    let texture_types = [fast_hash(b"Texture"), fast_hash(b"OnDemandTexture")];
    let mut has_texture_references = false;
    for reference in references {
        referenced_names.insert(reference.id.instance_id);
        has_texture_references |= texture_types.contains(&reference.declared_id().type_id);
        if let Some((kind, name)) = reference
            .name
            .as_deref()
            .and_then(|name| name.split_once(':'))
            && (kind == "BaseRenderAssetType" || ART_W3X_TYPES.contains(&kind))
        {
            let name = name.to_ascii_lowercase();
            w3x_basenames.extend(
                name.match_indices('.')
                    .map(|(index, _)| fast_hash(&name.as_bytes()[..index])),
            );
        }
    }
    let mut ids = HashSet::new();
    let mut directories = vec![root.join("Art")];
    while let Some(directory) = directories.pop() {
        let entries = match fs::read_dir(&directory) {
            Ok(entries) => entries,
            Err(error) if error.kind() == io::ErrorKind::NotFound => continue,
            Err(error) => return Err(error),
        };
        for entry in entries {
            let entry = entry?;
            if entry.file_type()?.is_dir() {
                directories.push(entry.path());
                continue;
            }
            let path = entry.path();
            let Some(extension) = path.extension().and_then(|value| value.to_str()) else {
                continue;
            };
            let Some(name) = path.file_stem().and_then(|value| value.to_str()) else {
                continue;
            };
            let name = name.to_ascii_lowercase();
            let instance_id = fast_hash(name.as_bytes());
            let directly_referenced = referenced_names.contains(&instance_id);
            let types: &[&str] = match extension.to_ascii_lowercase().as_str() {
                "w3x" if directly_referenced || w3x_basenames.contains(&instance_id) => {
                    if let Ok(xml) = fs::read_to_string(&path)
                        && sdk_art_declarations(
                            &xml,
                            ART_W3X_TYPES,
                            Some(&name),
                            &referenced_names,
                            &mut ids,
                        )
                        && directly_referenced
                    {
                        // A filename alone cannot establish that a specific mesh exists.
                        ART_W3X_PLACEHOLDER_TYPES
                    } else {
                        continue;
                    }
                }
                "xml" if has_texture_references => {
                    if let Ok(xml) = fs::read_to_string(&path)
                        && sdk_art_declarations(
                            &xml,
                            ART_TEXTURE_TYPES,
                            None,
                            &referenced_names,
                            &mut ids,
                        )
                        && directly_referenced
                    {
                        // The SDK ships ordinary textures as empty AssetDeclaration XML files.
                        &["Texture"]
                    } else {
                        continue;
                    }
                }
                "dds" | "tga" if directly_referenced => ART_TEXTURE_TYPES,
                _ => continue,
            };
            ids.extend(types.iter().map(|kind| AssetId {
                type_id: fast_hash(kind.as_bytes()),
                instance_id,
            }));
        }
    }
    Ok(ids)
}

// Returns whether this file is an empty SDK placeholder.
fn sdk_art_declarations(
    xml: &str,
    types: &[&str],
    stem: Option<&str>,
    referenced_names: &HashSet<u32>,
    ids: &mut HashSet<AssetId>,
) -> bool {
    if xml.trim_start_matches('\u{feff}').trim().is_empty() {
        return true;
    }
    let Ok(document) = Document::parse(xml) else {
        return false;
    };
    let root = document.root_element();
    if root.tag_name().name() != "AssetDeclaration" {
        return false;
    }
    let mut declarations = root.children().filter(Node::is_element).peekable();
    let is_placeholder = declarations.peek().is_none();
    for node in declarations {
        let kind = node.tag_name().name();
        if types.contains(&kind)
            && let Some(id) = node.attribute("id")
        {
            let id = id.to_ascii_lowercase();
            let instance_id = fast_hash(id.as_bytes());
            if referenced_names.contains(&instance_id)
                && stem.is_none_or(|stem| {
                    id == stem
                        || id
                            .strip_prefix(stem)
                            .is_some_and(|tail| tail.starts_with('.'))
                })
            {
                ids.insert(AssetId {
                    type_id: fast_hash(kind.as_bytes()),
                    instance_id,
                });
            }
        }
    }
    is_placeholder
}

pub(crate) fn stock_render_reference(
    id: AssetId,
    contains: impl Fn(&AssetId) -> bool,
) -> Option<AssetId> {
    (id.type_id == RENDER_ASSET_TYPE).then_some(())?;
    AssetReference::from(id)
        .candidate_ids()
        .skip(1)
        .find(contains)
}

impl AssetReference {
    fn candidate_ids(&self) -> impl Iterator<Item = AssetId> + '_ {
        use static_assets::{
            conquer_cards, music_conditions, subsystem_settings, targeting_compare,
        };
        static TARGETING_COMPARE_TYPE: std::sync::LazyLock<u32> =
            std::sync::LazyLock::new(|| fast_hash(targeting_compare::BASE.as_bytes()));
        static SUBSYSTEM_SETTINGS_TYPE: std::sync::LazyLock<u32> =
            std::sync::LazyLock::new(|| fast_hash(subsystem_settings::BASE.as_bytes()));
        static CONQUER_CARD_TYPE: std::sync::LazyLock<u32> =
            std::sync::LazyLock::new(|| fast_hash(conquer_cards::BASE.as_bytes()));
        let subtypes: &[&str] = match (self.id.type_id, self.external_type) {
            (RENDER_ASSET_TYPE, _) => RENDER_ASSET_SUBTYPES,
            (AUDIO_ASSET_TYPE, _) | (_, Some(AUDIO_ASSET_TYPE)) => &[
                "AudioEvent",
                "AudioEventOverridable",
                "Multisound",
                "AmbientStream",
                "DialogEvent",
                "MusicTrack",
                "MP3AmbientStream",
                "MP3DialogEvent",
                "MP3MusicTrack",
            ],
            (kind, _) if kind == *TARGETING_COMPARE_TYPE => targeting_compare::TYPES,
            (kind, _) if kind == *SUBSYSTEM_SETTINGS_TYPE => subsystem_settings::TYPES,
            (kind, _) if kind == *CONQUER_CARD_TYPE => conquer_cards::TYPES,
            _ => &[],
        };
        static MUSIC_CONDITION_TYPE: std::sync::LazyLock<u32> =
            std::sync::LazyLock::new(|| fast_hash(music_conditions::BASE.as_bytes()));
        let music_subtypes = (self.id.type_id == *MUSIC_CONDITION_TYPE)
            .then(music_conditions::types)
            .into_iter()
            .flatten();
        std::iter::once(self.id).chain(subtypes.iter().copied().chain(music_subtypes).map(|name| {
            AssetId {
                type_id: fast_hash(name.as_bytes()),
                instance_id: self.id.instance_id,
            }
        }))
    }

    fn local_id(&self, ids: &HashSet<AssetId>) -> Option<AssetId> {
        if self.id.type_id == BASE_ASSET_TYPE {
            let mut matches = ids
                .iter()
                .filter(|id| id.instance_id == self.id.instance_id);
            let first = matches.next().copied()?;
            return matches.next().is_none().then_some(first);
        }
        self.candidate_ids().find(|id| ids.contains(id))
    }

    fn external_id(&self, ids: &HashSet<AssetId>) -> Option<AssetId> {
        self.local_id(ids).or_else(|| {
            let declared = self.declared_id();
            ids.contains(&declared).then_some(declared)
        })
    }

    fn declared_id(&self) -> AssetId {
        AssetId {
            type_id: self.external_type.unwrap_or(self.id.type_id),
            instance_id: self.id.instance_id,
        }
    }

    fn diagnostic_name(&self) -> std::borrow::Cow<'_, str> {
        match &self.name {
            Some(name) => std::borrow::Cow::Borrowed(name),
            None => {
                let id = self.declared_id();
                format!("{:08x}:{:08x}", id.type_id, id.instance_id).into()
            }
        }
    }

    fn output_id(&self, local_ids: &HashSet<AssetId>) -> AssetId {
        self.local_id(local_ids)
            .unwrap_or_else(|| self.declared_id())
    }
}

impl Compiler<'_> {
    fn is_external_map_file(&self, path: &Path) -> bool {
        self.external_map_root
            .is_some_and(|root| path.starts_with(root))
    }

    fn source_name(&self, path: &Path, relative_mods_path: bool) -> io::Result<Rc<str>> {
        if let Some(relative) = sdk_relative_path(path, &self.root, &self.redirects) {
            let relative = relative
                .to_str()
                .filter(|name| name.is_ascii())
                .ok_or_else(|| invalid(path, "source path must be ASCII"))?;
            let prefix = if relative_mods_path {
                "DATA:./"
            } else {
                "DATA:"
            };
            return Ok(format!(
                "{prefix}{}",
                relative.replace('\\', "/").to_ascii_lowercase()
            )
            .into());
        }
        if !self.is_external_map_file(path) {
            return Err(invalid(path, "XML lies outside the data root"));
        }
        // EA stores an absolute filename for documents outside the SDK data root.
        let name = path
            .to_str()
            .ok_or_else(|| invalid(path, "source path must be Unicode"))?;
        if let Some(unc) = name.strip_prefix(r"\\?\UNC\") {
            return Ok(format!(r"\\{unc}").into());
        }
        Ok(name.strip_prefix(r"\\?\").unwrap_or(name).into())
    }

    fn read_document(
        &mut self,
        path: &Path,
        tentative: bool,
        art_include: bool,
        relative_mods_path: bool,
    ) -> io::Result<()> {
        if self.active.contains(path) {
            return Err(invalid(path, "include cycle"));
        }
        if self.active.len() >= 128 {
            return Err(invalid(path, "includes are nested more than 128 levels"));
        }
        if !self.visited.insert((path.to_path_buf(), tentative)) {
            return Ok(());
        }
        if let Some(log) = &self.log {
            log.line(format_args!("Loading 'file://{}'.", path.display()));
        }
        let document_order = self.next_document_order;
        self.next_document_order += 1;
        self.active.insert(path.to_path_buf());
        let source = self.source_name(path, relative_mods_path)?;
        let xml: Rc<str> = if self.reference_directory.is_some() {
            self.read_static_xml(path)?
        } else {
            read_with_context(path, fs::read_to_string)?.into()
        };
        let document = Document::parse(&xml).map_err(|error| invalid(path, error))?;
        let root = document.root_element();
        if self.reference_directory.is_some()
            && path.extension().is_some_and(|ext| {
                ext.eq_ignore_ascii_case("w3x") || art_include && ext.eq_ignore_ascii_case("xml")
            })
            && root.tag_name().namespace().is_none()
            && root.has_tag_name("AssetDeclaration")
            && root.attributes().len() == 0
            && !has_content(root)
        {
            // EA accepts empty namespace-free W3X and ART XML placeholders.
            if path
                .extension()
                .is_some_and(|ext| ext.eq_ignore_ascii_case("xml"))
            {
                // Acceptance depends on the include alias, not just the resolved file.
                self.visited.remove(&(path.to_path_buf(), tentative));
            }
            self.active.remove(path);
            return Ok(());
        }
        if !root.has_tag_name((SAGE_NS, "AssetDeclaration")) || root.attributes().len() != 0 {
            return Err(invalid(path, "expected a SAGE AssetDeclaration root"));
        }
        let mut definitions = Rc::default();
        let expanded = if self.reference_directory.is_some() {
            for node in root
                .children()
                .filter(|node| node.has_tag_name((SAGE_NS, "Includes")))
            {
                self.read_includes(node, path, tentative, &mut definitions)?;
            }
            for node in root
                .children()
                .filter(|node| node.has_tag_name((SAGE_NS, "Defines")))
            {
                read_definitions(node, &mut definitions, path)?;
            }
            let expanded = expand_assets(root, &definitions, path)?;
            if !definitions.is_empty() {
                self.definitions
                    .insert(path.to_path_buf(), definitions.clone());
            }
            expanded
        } else {
            None
        };
        let expanded_document = expanded
            .as_ref()
            .map(|xml| Document::parse(xml))
            .transpose()
            .map_err(|error| invalid(path, error))?;
        let root = expanded_document
            .as_ref()
            .map_or(root, Document::root_element);
        let xml = expanded.as_ref().unwrap_or(&xml);
        if self.reference_directory.is_some() {
            self.forward_inheritance
                .entry(path.to_path_buf())
                .or_insert_with(|| static_assets::game_object::forward_inheritance(root, path));
        }
        let mut shared_xml = None;
        for node in root.children().filter(Node::is_element) {
            if node.has_tag_name((SAGE_NS, "Includes")) {
                if self.reference_directory.is_none() {
                    self.read_includes(node, path, tentative, &mut definitions)?;
                }
            } else if self.reference_directory.is_some()
                && (node.has_tag_name((SAGE_NS, "Defines"))
                    || node.has_tag_name((SAGE_NS, "Tags"))
                        && node.attributes().len() == 0
                        && !has_content(node))
            {
                continue;
            } else {
                if let Some(hashes) = self
                    .source_references
                    .as_deref_mut()
                    .and_then(|references| references.string_hashes.as_mut())
                {
                    let (id, _) = static_assets::declaration_id(node, path)?;
                    hashes.asset(node.tag_name().name(), id, path)?;
                    if let Some(schema) = &self.game_object_schema {
                        schema.collect_string_hashes(node, node.tag_name().name(), path, hashes)?;
                    }
                }
                if tentative || self.reference_mode == ReferenceMode::Map {
                    let (_, id) = static_assets::declaration_id(node, path)?;
                    let same_id_override = node.attribute("inheritFrom").is_some_and(|parent| {
                        static_assets::inheritance_id(node, parent, path)
                            .is_ok_and(|parent| parent == id)
                    });
                    self.tentative.entry(id).or_default().push(TentativeAsset {
                        path: path.to_path_buf(),
                        source: Rc::clone(&source),
                        xml: Rc::clone(xml),
                        node: node.id(),
                        order: document_order,
                        same_id_override,
                    });
                }
                if tentative {
                    continue;
                }
                if let Some(encoders) = &self.encoders {
                    if self.pending.len() >= encoders.capacity()
                        && let Err(error) = self.commit_pending()
                    {
                        self.pending.clear();
                        return Err(error);
                    }
                    let result = self.queue_asset(node, path, &source, xml, &mut shared_xml)?;
                    self.pending.push_back(PendingAsset {
                        path: path.to_path_buf(),
                        document_order,
                        result,
                    });
                } else {
                    let asset = time_asset(self.log.is_some(), || {
                        if self.reference_directory.is_some() {
                            self.compile_static_node(node, path, &source)
                        } else {
                            self.compile_apt_asset(node, path, &source)
                        }
                    })?;
                    self.commit_asset(asset, path, document_order)?;
                }
            }
        }
        self.active.remove(path);
        Ok(())
    }

    fn queue_asset(
        &mut self,
        node: Node<'_, '_>,
        path: &Path,
        source: &str,
        xml: &str,
        shared_xml: &mut Option<Arc<str>>,
    ) -> io::Result<AssetResult> {
        let detailed = self.log.is_some();
        let kind = node.tag_name().name();
        if !matches!(kind, "AudioFile" | "W3DAnimation") || node.attribute("inheritFrom").is_some()
        {
            return Ok(AssetResult::Ready(
                time_asset(detailed, || self.compile_static_node(node, path, source)).map(Box::new),
            ));
        }

        let cleaned = self.schema_cleaned_xml(node, path)?;
        let encoders = self.encoders.as_ref().unwrap();
        let path = path.to_path_buf();
        let source = source.to_owned();
        let result = if kind == "AudioFile" {
            let document = reparse_cleaned(cleaned.as_deref(), &path)?;
            let input = self.prepare_audio_file(cleaned_node(node, document.as_ref()), &path)?;
            encoders.submit(move || time_asset(detailed, || input.encode(&path, &source)))?
        } else {
            let position = node.range().start;
            let node_id = node.id();
            let xml = cleaned
                .is_none()
                .then(|| Arc::clone(shared_xml.get_or_insert_with(|| xml.into())));
            encoders.submit(move || {
                time_asset(detailed, || {
                    let text = cleaned.as_deref().or(xml.as_deref()).unwrap();
                    let doc = Document::parse(text).map_err(|error| invalid(&path, error))?;
                    let node = if cleaned.is_some() {
                        doc.descendants()
                            .find(|node| node.is_element() && node.range().start == position)
                    } else {
                        doc.get_node(node_id)
                    }
                    .ok_or_else(|| invalid(&path, "missing animation declaration"))?;
                    static_assets::compile_asset(node, &path, &source)
                })
            })?
        };
        Ok(AssetResult::Running(result))
    }

    fn commit_pending(&mut self) -> io::Result<()> {
        let pending = self.pending.pop_front().unwrap();
        let asset = match pending.result {
            AssetResult::Ready(asset) => *asset?,
            AssetResult::Running(asset) => asset
                .recv()
                .map_err(|error| invalid(&pending.path, error))??,
        };
        self.commit_asset(asset, &pending.path, pending.document_order)
    }

    fn commit_asset(
        &mut self,
        (asset, elapsed): TimedAsset,
        path: &Path,
        document_order: usize,
    ) -> io::Result<()> {
        if let Some(log) = &mut self.log {
            log.asset(path, &asset, elapsed);
        }
        if self.reference_directory.is_some() {
            if self.asset_document != Some(document_order) {
                self.local_assets.clear();
                self.asset_document = Some(document_order);
            }
            if !self.local_assets.insert(asset.id) {
                return Err(invalid(path, format!("duplicate asset ID {}", asset.name)));
            }
            if let Some((index, previous_order)) = self.static_asset_locations.get_mut(&asset.id) {
                // An including document wins over descendants. The first sibling wins.
                let shadowed = if document_order < *previous_order {
                    *previous_order = document_order;
                    std::mem::replace(&mut self.assets[*index], asset)
                } else {
                    asset
                };
                // EA writes custom data for both definitions before choosing the linked record.
                if let Some(data) = shadowed.into_custom_data() {
                    self.shadowed_custom_data.push(data);
                }
                return Ok(());
            }
            self.static_asset_locations
                .insert(asset.id, (self.assets.len(), document_order));
        }
        if !self.ids.insert(asset.id) {
            return Err(invalid(path, format!("duplicate asset ID {}", asset.name)));
        }
        self.assets.push(asset);
        Ok(())
    }

    fn read_includes(
        &mut self,
        node: Node<'_, '_>,
        path: &Path,
        tentative: bool,
        definitions: &mut Rc<Definitions>,
    ) -> io::Result<()> {
        if node.attributes().len() != 0 {
            return Err(invalid(path, "unsupported Includes attributes"));
        }
        for include in node.children().filter(Node::is_element) {
            if !include.has_tag_name((SAGE_NS, "Include"))
                || include.attributes().len() != 2
                || has_content(include)
            {
                return Err(invalid(path, "invalid Include element"));
            }
            let source = required(include, "source", path)?;
            let kind = required(include, "type", path)?;
            let included_tentative = match kind {
                "all" => tentative,
                "instance" if self.reference_directory.is_some() => true,
                "reference" if self.reference_directory.is_some() && !tentative => {
                    self.read_reference(path, source)?;
                    continue;
                }
                _ => return Err(invalid(path, format!("unsupported include type {kind:?}"))),
            };
            let art_include = source
                .split_once(':')
                .is_some_and(|(alias, _)| alias.trim_start().eq_ignore_ascii_case("art"));
            let (target, relative_mods_path) = match self.resolve_with_origin(path, source) {
                Err(error)
                    if error.kind() == io::ErrorKind::NotFound
                        && self.reference_mode == ReferenceMode::SdkStatic
                        && matches!(kind, "all" | "instance") =>
                {
                    let diagnostic = format!(
                        "Error: Input file '{}' not found (referenced from '{}'). Treating it as empty.\n",
                        source,
                        path.display()
                    );
                    write_warnings(diagnostic.as_bytes());
                    continue;
                }
                Err(error) if self.reference_mode == ReferenceMode::Map => {
                    return Err(self.map_include_error(path, source, error));
                }
                result => result?,
            };
            if self.reference_mode == ReferenceMode::Map && kind == "all" {
                self.map_all_includes
                    .entry(path.to_path_buf())
                    .or_default()
                    .push(target.clone());
            }
            self.read_document(&target, included_tentative, art_include, relative_mods_path)?;
            if let Some(included) = self.definitions.get(&target) {
                merge_definitions(definitions, included, path)?;
            }
        }
        Ok(())
    }

    fn map_include_error(&self, path: &Path, source: &str, error: io::Error) -> io::Error {
        let map = self.map_source.as_deref().unwrap_or(path);
        io::Error::new(
            error.kind(),
            format!(
                "{}: include {source:?} from {}: {error}",
                map.display(),
                path.display()
            ),
        )
    }

    fn map_candidate<'a>(
        candidates: impl Iterator<Item = &'a TentativeAsset>,
    ) -> Option<&'a TentativeAsset> {
        candidates.min_by_key(|candidate| (!candidate.same_id_override, candidate.order))
    }

    fn add_referenced_instances(&mut self) -> io::Result<()> {
        if self.tentative.is_empty() {
            return Ok(());
        }
        let mut index = 0;
        let mut pending = Vec::new();
        while index < self.assets.len() {
            let asset = &self.assets[index];
            for reference in asset.references.iter().chain(&asset.weak_references) {
                if reference.local_id(&self.ids).is_some() {
                    continue;
                }
                if matches!(
                    self.reference_mode,
                    ReferenceMode::SdkStatic | ReferenceMode::Map
                ) && reference.id.type_id == BASE_ASSET_TYPE
                {
                    let mut matches = self
                        .tentative
                        .keys()
                        .copied()
                        .filter(|id| id.instance_id == reference.id.instance_id);
                    if let Some(id) = matches.next() {
                        if matches.next().is_some() {
                            return Err(invalid(
                                &self.root,
                                format!(
                                    "ambiguous instance reference {:08x} in {}",
                                    reference.id.instance_id, asset.name
                                ),
                            ));
                        }
                        pending.push(id);
                    }
                } else {
                    pending.extend(
                        reference
                            .candidate_ids()
                            .find(|id| self.tentative.contains_key(id)),
                    );
                }
            }
            for id in pending.drain(..) {
                if self.ids.contains(&id) {
                    continue;
                }
                let Some(candidates) = self.tentative.get(&id) else {
                    continue;
                };
                let candidate = if self.reference_mode == ReferenceMode::SdkStatic {
                    // An explicit instance from a different document takes precedence
                    // over a catalog entry. A shared reference source stays external.
                    let mut candidates = candidates.iter().filter(|candidate| {
                        !self.external_ids.contains(&id)
                            || !self.reference_sources.contains(&candidate.path)
                    });
                    let Some(first) = candidates.next() else {
                        continue;
                    };
                    candidates.next().is_none().then_some(first)
                } else {
                    match candidates.as_slice() {
                        [candidate] => Some(candidate),
                        candidates if self.reference_mode == ReferenceMode::Map => {
                            // A same-ID override exported by an all-include is visible
                            // as the replacement. Among separate instance includes,
                            // EA promotes the first declaration of the referenced ID.
                            candidates
                                .iter()
                                .min_by_key(|candidate| {
                                    let exported_override = candidate.same_id_override
                                        && self
                                            .map_all_includes
                                            .values()
                                            .any(|includes| includes.contains(&candidate.path));
                                    (!exported_override, candidate.order)
                                })
                                .filter(|selected| {
                                    candidates
                                        .iter()
                                        .filter(|candidate| candidate.order == selected.order)
                                        .count()
                                        == 1
                                })
                        }
                        _ => None,
                    }
                };
                let Some(candidate) = candidate else {
                    return Err(invalid(
                        &self.root,
                        format!(
                            "ambiguous instance include for {:08x}:{:08x}",
                            id.type_id, id.instance_id
                        ),
                    ));
                };
                let candidate = candidate.clone();
                if !matches!(
                    self.reference_mode,
                    ReferenceMode::SdkStatic | ReferenceMode::Map
                ) && self.external_ids.contains(&id)
                {
                    return Err(invalid(
                        &candidate.path,
                        "instance and external reference resolve to the same asset ID",
                    ));
                }
                let document = Document::parse(&candidate.xml)
                    .map_err(|error| invalid(&candidate.path, error))?;
                let node = document
                    .get_node(candidate.node)
                    .ok_or_else(|| invalid(&candidate.path, "missing instance declaration"))?;
                let (asset, elapsed) = time_asset(self.log.is_some(), || {
                    self.compile_static_node(node, &candidate.path, &candidate.source)
                })?;
                if let Some(log) = &mut self.log {
                    log.asset(&candidate.path, &asset, elapsed);
                }
                self.ids.insert(asset.id);
                self.assets.push(asset);
            }
            index += 1;
        }
        Ok(())
    }

    fn compile_static_node(
        &mut self,
        node: Node<'_, '_>,
        path: &Path,
        source: &str,
    ) -> io::Result<CompiledAsset> {
        let cleaned = if node.attribute("inheritFrom").is_none() {
            self.schema_cleaned_xml(node, path)?
        } else {
            None
        };
        let document = reparse_cleaned(cleaned.as_deref(), path)?;
        let node = cleaned_node(node, document.as_ref());
        match node.tag_name().name() {
            "AudioFile" => self.compile_audio_file(node, path, source),
            "AudioFileMP3Passthrough" => self.compile_mp3_passthrough(node, path, source),
            "OnDemandTexture" | "Texture" => self.compile_texture(node, path, source),
            "PathMusicEvent" | "PathMusicMap" | "PathMusicTrack" => {
                self.compile_music(node, path, source)
            }
            "AIPersonalityDefinition" | "AIMicroManagerData"
                if node.attribute("inheritFrom").is_some() =>
            {
                self.compile_inherited_ai(node, path, source)
            }
            "TerrainTextureAtlas" => self.compile_terrain_atlas(node, path, source),
            _ if node.attribute("inheritFrom").is_some() => {
                self.compile_schema_inherited_asset(node, path, source)
            }
            _ => self.compile_schema_leaf(node, path, source),
        }
    }

    fn schema_cleaned_xml(&self, node: Node<'_, '_>, path: &Path) -> io::Result<Option<String>> {
        if let Some(schema) = &self.game_object_schema
            && self.reference_mode.validates_schema()
        {
            return schema.validate(node, path);
        }
        Ok(None)
    }

    fn compile_effective_asset(
        &self,
        node: Node<'_, '_>,
        path: &Path,
        source: &str,
    ) -> io::Result<CompiledAsset> {
        let cleaned = self.schema_cleaned_xml(node, path)?;
        let document = reparse_cleaned(cleaned.as_deref(), path)?;
        self.compile_schema_leaf(cleaned_node(node, document.as_ref()), path, source)
    }

    fn compile_schema_leaf(
        &self,
        node: Node<'_, '_>,
        path: &Path,
        source: &str,
    ) -> io::Result<CompiledAsset> {
        let mut asset = match node.tag_name().name() {
            "AptAptData" | "AptConstData" | "AptDatData" | "AptGeometryData" => {
                self.compile_apt_asset(node, path, source)?
            }
            _ => static_assets::compile_asset_with_resolver(node, path, source, |value| {
                self.resolve(path, value)
            })?,
        };
        if matches!(
            self.reference_mode,
            ReferenceMode::SdkStatic | ReferenceMode::Map
        ) && let Some(schema) = &self.game_object_schema
        {
            asset.weak_references = schema.weak_references(node, path)?;
        }
        Ok(asset)
    }

    fn resolve(&self, document: &Path, value: &str) -> io::Result<PathBuf> {
        self.resolve_with_origin(document, value)
            .map(|(path, _)| path)
    }

    fn resolve_with_origin(&self, document: &Path, value: &str) -> io::Result<(PathBuf, bool)> {
        let value = value.trim().replace('\\', "/");
        let alias = value.split_once(':');
        let relative = alias.map_or(value.as_str(), |(_, relative)| relative);
        // EA resolves trailing periods on a filename before looking it up on Windows.
        let trimmed = relative.trim_end_matches('.');
        let relative = if trimmed.is_empty() || trimmed.ends_with('/') {
            relative
        } else {
            trimmed
        };
        let path = Path::new(relative);
        if relative.is_empty() || relative.contains(':') || path.has_root() {
            return Err(invalid(
                document,
                format!("expected relative path {value:?}"),
            ));
        }
        let (path, relative_mods_path) = if let Some((alias, _)) = alias {
            let alias = alias.to_ascii_lowercase();
            let roots = match alias.as_str() {
                "data" => &self.data_paths[..],
                "art" => &self.art_paths,
                "audio" => &self.audio_paths,
                "root" => std::slice::from_ref(&self.root),
                _ => {
                    return Err(invalid(
                        document,
                        format!("unknown path alias in {value:?}"),
                    ));
                }
            };
            let bucket = if alias == "art" && !relative.contains('/') {
                relative
                    .get(..2)
                    .ok_or_else(|| invalid(document, "ART file name has no bucket"))?
            } else {
                ""
            };
            roots
                .iter()
                .find_map(|root| {
                    let candidate = root.join(bucket).join(path);
                    if map_cache::is_file(&candidate) {
                        // EA's map build preserves `./Mods` in source names.
                        // Mod Studio's AptUI build uses `.\Mods`, which EA normalizes.
                        let relative_mods_path = alias == "data"
                            && self.reference_mode == ReferenceMode::Map
                            && root == &self.root.join("Mods");
                        return Some((candidate, relative_mods_path));
                    }
                    if self.map_art_path.as_ref() == Some(root) && !bucket.is_empty() {
                        let flat = root.join(path);
                        return map_cache::is_file(&flat).then_some((flat, false));
                    }
                    None
                })
                .ok_or_else(|| {
                    io::Error::new(
                        io::ErrorKind::NotFound,
                        format!(
                            "{} ({value:?} not found on the SDK {alias} path)",
                            document.display()
                        ),
                    )
                })?
        } else {
            (document.with_file_name(path), false)
        };
        let resolved = read_with_context(&path, fs::canonicalize)?;
        if !resolved.starts_with(&self.root)
            && !self.is_external_map_file(&resolved)
            && !self
                .redirects
                .iter()
                .any(|directory| resolved.starts_with(&directory.physical))
        {
            return Err(invalid(&resolved, "path lies outside the data root"));
        }
        Ok((resolved, relative_mods_path))
    }

    fn read_reference(&mut self, document: &Path, source: &str) -> io::Result<()> {
        let target = self.resolve(document, source).map_err(|error| {
            if self.reference_mode == ReferenceMode::Map {
                self.map_include_error(document, source, error)
            } else {
                error
            }
        })?;
        if self.reference_mode == ReferenceMode::SdkStatic {
            self.reference_sources.insert(target.clone());
        }
        let relative = sdk_relative_path(&target, &self.root, &self.redirects)
            .or_else(|| {
                if self.is_external_map_file(&target) {
                    target
                        .file_name()
                        .map(|name| Cow::Borrowed(Path::new(name)))
                } else {
                    None
                }
            })
            .ok_or_else(|| invalid(document, "reference lies outside the data root"))?
            .with_extension("manifest");
        let mut name = relative
            .to_str()
            .filter(|name| name.is_ascii())
            .ok_or_else(|| invalid(document, "manifest reference path must be ASCII"))?
            .replace('/', "\\")
            .to_ascii_lowercase();
        let directory = self.reference_directory.unwrap();
        let mut relative = relative;
        if let Some(file @ ("static.manifest" | "global.manifest" | "audio.manifest")) =
            name.strip_prefix("sagexml\\")
        {
            if self.reference_mode == ReferenceMode::Map {
                name = file.to_owned();
            } else if self.reference_mode == ReferenceMode::SdkStatic
                && !directory.join(&relative).is_file()
            {
                // The SDK source may live under SageXml while bootstrapped catalogs live at the root.
                relative = PathBuf::from(file);
                name = file.to_owned();
            }
        }
        let path = if self.reference_mode == ReferenceMode::SdkStatic {
            sdk_manifest_path(directory, &relative, &name)
        } else if self.reference_mode == ReferenceMode::Map
            && SDK_BASE_MANIFESTS.contains(&name.as_str())
        {
            let found = directory.join(&relative);
            if map_cache::is_file(&found) {
                found
            } else {
                sdk_manifest_path(directory, Path::new(&name), &name)
            }
        } else {
            directory.join(relative)
        };
        if let Some(references) = self.source_references.as_deref_mut() {
            let local = references.is_local(&target);
            let exists = path.try_exists()?;
            if local || !exists {
                let stem = references.claim(&target)?;
                let manifest_name = format!("{}.manifest", stem.display());
                name = references
                    .relative_directory
                    .join(&manifest_name)
                    .to_str()
                    .filter(|name| name.is_ascii())
                    .ok_or_else(|| invalid(document, "manifest reference path must be ASCII"))?
                    .replace('/', "\\")
                    .to_ascii_lowercase();
                if !self.referenced_manifests.contains(&name) {
                    let sibling = references.output.join(&manifest_name);
                    let stream_root = references.output.clone();
                    let precompiled = if references.string_hashes.is_some() {
                        None
                    } else if local && exists {
                        Some(&path)
                    } else if local && sibling.try_exists()? {
                        Some(&sibling)
                    } else {
                        None
                    };
                    let reused = match precompiled {
                        Some(path) => {
                            match self
                                .read_reference_manifest_with_dependencies(path, Some(&stream_root))
                            {
                                Ok(()) => true,
                                Err(error) if error.kind() == io::ErrorKind::NotFound => false,
                                Err(error) => return Err(error),
                            }
                        }
                        None => false,
                    };
                    if !reused {
                        let ids = self
                            .source_references
                            .as_deref_mut()
                            .unwrap()
                            .build(&target, stem, &self.root, directory)?;
                        self.external_ids.extend(ids.iter().copied());
                    }
                    self.referenced_manifests.push(name);
                }
                return Ok(());
            }
        }
        if !self.referenced_manifests.contains(&name) {
            self.read_reference_manifest(&path)?;
            self.referenced_manifests.push(name);
        }
        Ok(())
    }

    fn read_reference_manifest(&mut self, path: &Path) -> io::Result<()> {
        self.read_reference_manifest_with_dependencies(path, None)
    }

    fn read_reference_manifest_with_dependencies(
        &mut self,
        path: &Path,
        stream_root: Option<&Path>,
    ) -> io::Result<()> {
        if let Some(log) = &self.log {
            log.line(format_args!(
                "Loading reference manifest '{}'.",
                path.display()
            ));
        }
        let bytes = read_with_context(path, fs::read)?;
        let manifest = Manifest::parse(&bytes).map_err(|error| invalid(path, error))?;
        if manifest.version != 6
            || manifest.byte_order != ByteOrder::Little
            || (manifest.all_types_hash != RA3_ALL_TYPES_HASH
                && !is_stock_audio_catalog(path, &manifest))
        {
            return Err(invalid(path, "reference must be an RA3 PC manifest"));
        }
        if let Some(root) = stream_root {
            self.external_ids.extend(crate::fix_assets::external_ids(
                &manifest,
                path.parent().unwrap(),
                root,
                self.reference_directory.unwrap(),
            )?);
        }
        self.external_ids
            .extend(manifest.assets.iter().map(|asset| asset.id));
        if path
            .file_name()
            .is_some_and(|name| name.eq_ignore_ascii_case(AUDIO_BASE))
            && is_stock_audio_catalog(Path::new(AUDIO_BASE), &manifest)
        {
            let patch = path.with_file_name(AUDIO_PATCH);
            if map_cache::is_file(&patch) {
                self.read_reference_manifest(&patch)?;
            }
        }
        Ok(())
    }

    fn compile_apt_asset(
        &self,
        node: Node<'_, '_>,
        path: &Path,
        source: &str,
    ) -> io::Result<CompiledAsset> {
        let type_name = node.tag_name().name();
        let type_hash = match (node.tag_name().namespace(), type_name) {
            (Some(SAGE_NS), "AptAptData") => 0xe238_fac3,
            (Some(SAGE_NS), "AptConstData") => 0xe70a_e718,
            (Some(SAGE_NS), "AptDatData") => 0x0db6_1c30,
            (Some(SAGE_NS), "AptGeometryData") => 0x52dd_4bea,
            (Some(SAGE_NS), "Texture") => 0x9f5f_f8da,
            _ => return Err(invalid(path, format!("unsupported asset type {type_name}"))),
        };
        let geometry = type_name == "AptGeometryData";
        let texture = type_name == "Texture";
        let attribute_count = if texture {
            if node.attribute("OutputFormat") != Some("A8R8G8B8")
                || node.attribute("GenerateMipMaps") != Some("false")
                || !node.attribute("AllowAutomaticResize").is_none_or(|value| {
                    let value = value.trim();
                    value.eq_ignore_ascii_case("true") || value.eq_ignore_ascii_case("false")
                })
                || !matches!(node.attribute("Type"), None | Some("StandardTexture"))
            {
                return Err(invalid(path, "unsupported AptUI texture settings"));
            }
            4 + usize::from(node.attribute("Type").is_some())
                + usize::from(node.attribute("AllowAutomaticResize").is_some())
        } else {
            2 + usize::from(geometry)
        };
        if node.attributes().len() != attribute_count || has_content(node) {
            return Err(invalid(path, format!("unexpected content in {type_name}")));
        }
        let id = required(node, "id", path)?;
        if id.contains(':') {
            return Err(invalid(path, format!("invalid asset ID {id:?}")));
        }
        let file = required(node, "File", path)?;
        let geometry_id = if geometry {
            Some(
                required(node, "AptID", path)?
                    .trim()
                    .parse::<i32>()
                    .map_err(|_| invalid(path, "AptID must be a signed 32-bit integer"))?,
            )
        } else {
            None
        };
        let asset_id = AssetId {
            type_id: fast_hash(type_name.as_bytes()),
            instance_id: fast_hash(id.to_ascii_lowercase().as_bytes()),
        };
        let name = format!("{type_name}:{id}");

        let input = self.resolve(path, file)?;
        let bytes = read_with_context(&input, fs::read)?;
        let processing_hash = type_hash
            ^ if texture {
                texture::TEXTURE_COMPILER_VERSION
            } else {
                4
            };
        let instance_hash = hash_asset(node, processing_hash, &bytes, path)?;
        let bytes = if texture {
            if bytes.starts_with(b"DDS ") {
                // EA embeds supplied DDS data unchanged for either resize setting.
                texture::validate_dds(&bytes).map_err(|error| invalid(&input, error))?;
                bytes
            } else {
                texture::tga_to_dds(&bytes).map_err(|error| invalid(&input, error))?
            }
        } else {
            bytes
        };
        let length = u32::try_from(bytes.len()).map_err(|_| invalid(path, "blob is too large"))?;
        let header_size = if geometry { 16u32 } else { 12u32 };
        let instance_size = length
            .checked_next_multiple_of(4)
            .and_then(|size| size.checked_add(header_size))
            .filter(|&size| size <= i32::MAX as u32)
            .ok_or_else(|| invalid(path, "blob is too large"))?;
        let mut payload = Vec::with_capacity(instance_size as usize);
        payload.extend(0u32.to_le_bytes());
        payload.extend(header_size.to_le_bytes());
        payload.extend(length.to_le_bytes());
        if let Some(id) = geometry_id {
            payload.extend(id.to_le_bytes());
        }
        payload.extend(bytes);
        payload.resize(instance_size as usize, 0);
        Ok(CompiledAsset {
            id: asset_id,
            type_hash,
            instance_hash,
            name,
            source: source.to_owned(),
            payload,
            relocations: RELOCATIONS.to_vec(),
            imports: Vec::new(),
            references: Vec::new(),
            weak_references: Vec::new(),
            custom_data: None,
            tokenized: false,
            sort_order: 0,
        })
    }

    fn warn_implicit_references(&self, worldbuilder_ids: &HashSet<AssetId>) {
        let assets: HashMap<_, _> = self.assets.iter().map(|asset| (asset.id, asset)).collect();
        let mut visited = HashSet::new();
        let mut reported = HashSet::new();
        let mut stack = Vec::new();
        for root in &self.assets {
            if !visited.insert(root.id) {
                continue;
            }
            stack.push((root, root.references.iter()));
            // EA follows dependencies before continuing with the next declaration.
            while let Some((asset, references)) = stack.last_mut() {
                let Some(reference) = references.next() else {
                    stack.pop();
                    continue;
                };
                if let Some(local) = reference.local_id(&self.ids) {
                    if let Some(target) = assets.get(&local)
                        && visited.insert(local)
                    {
                        stack.push((target, target.references.iter()));
                    }
                } else if reference.external_id(&self.external_ids).is_none()
                    && reference.external_id(worldbuilder_ids).is_none()
                    && reported.insert(reference.declared_id())
                {
                    self.warn_missing_reference(asset, reference);
                }
            }
        }
    }

    fn warn_missing_reference(&self, asset: &CompiledAsset, reference: &AssetReference) {
        let path = asset.source.strip_prefix("DATA:").map_or_else(
            || asset.source.clone(),
            |relative| {
                let path = self.root.join(relative);
                let name = path.to_string_lossy();
                format!(
                    "file://{}",
                    name.strip_prefix(r"\\?\")
                        .unwrap_or(&name)
                        .replace('/', std::path::MAIN_SEPARATOR_STR)
                        .to_ascii_lowercase()
                )
            },
        );
        warning(format_args!(
            "Unknown asset '{}' referenced from '{}' in '{}'",
            reference.diagnostic_name(),
            asset.name,
            path
        ));
    }

    fn finish(
        mut self,
        worldbuilder: Option<&Manifest<'_>>,
    ) -> io::Result<(CompiledStream, HashSet<AssetId>)> {
        if self.assets.is_empty()
            && (self.reference_directory.is_none() || self.reference_mode == ReferenceMode::Map)
        {
            return Err(invalid(&self.root, "input contains no supported assets"));
        }
        if let Some(log) = &self.log {
            log.phase("Resolving references");
        }
        let worldbuilder_assets = worldbuilder.map_or(&[][..], |manifest| &manifest.assets);
        let worldbuilder_by_id: HashMap<_, _> = worldbuilder_assets
            .iter()
            .map(|asset| (asset.id, asset))
            .collect();
        let worldbuilder_ids: HashSet<_> = worldbuilder_by_id.keys().copied().collect();
        let warning_art_ids =
            if self.reference_mode == ReferenceMode::SdkStatic && warnings_enabled() {
                let unresolved_references = self
                    .assets
                    .iter()
                    .flat_map(|asset| &asset.references)
                    .filter(|reference| {
                        reference.local_id(&self.ids).is_none()
                            && reference.external_id(&self.external_ids).is_none()
                    });
                Some(sdk_art_ids(&self.root, unresolved_references)?)
            } else {
                None
            };
        if self.reference_mode == ReferenceMode::Implicit
            && self
                .assets
                .iter()
                .flat_map(|asset| &asset.references)
                .any(|reference| {
                    reference.local_id(&self.ids).is_none()
                        && reference.external_id(&self.external_ids).is_none()
                        && reference.external_id(&worldbuilder_ids).is_none()
                })
        {
            if warnings_enabled() {
                self.warn_implicit_references(&worldbuilder_ids);
            }
            // Preserve stock reference resolution without hiding missing declared dependencies.
            let root = self.reference_directory.unwrap();
            for file in SDK_BASE_MANIFESTS {
                let path = sdk_manifest_path(root, Path::new(file), file);
                if path.is_file() {
                    self.read_reference_manifest(&path)?;
                }
            }
        }
        if let Some(log) = &self.log {
            log.line(format_args!("Stable sorting assets"));
        }
        self.assets
            .sort_by_cached_key(|asset| (asset.sort_order, asset_name_order(&asset.name)));
        let mut files = LinkedFiles {
            bin: vec![0; 4],
            relo: vec![0; 4],
            imp: vec![0; 4],
        };
        let mut checksums = Vec::new();
        let mut max_chunk_sizes = ChunkSizes {
            instance: 0,
            relocations: 0,
            imports: 0,
        };
        let mut resolved_references = Vec::with_capacity(self.assets.len());
        let mut deferred = HashSet::new();
        for asset in &self.assets {
            let mut resolved = Vec::with_capacity(asset.references.len());
            for reference in &asset.references {
                if let Some(local) = reference.local_id(&self.ids) {
                    resolved.push(local);
                    continue;
                }
                if let Some(art_ids) = &warning_art_ids
                    && reference.external_id(&self.external_ids).is_none()
                    && reference.external_id(art_ids).is_none()
                    && deferred.insert(reference.declared_id())
                {
                    self.warn_missing_reference(asset, reference);
                }
                let Some(external) = reference
                    .external_id(&self.external_ids)
                    .or_else(|| {
                        reference.external_id(&worldbuilder_ids).map(|id| {
                            let declared = reference.declared_id();
                            if self.reference_mode == ReferenceMode::SdkStatic
                                && declared.type_id == RENDER_ASSET_TYPE
                            {
                                declared
                            } else {
                                id
                            }
                        })
                    })
                    .or_else(|| {
                        reference
                            .external_id(&self.map_mod_ids)
                            .map(|_| reference.declared_id())
                    })
                else {
                    if matches!(
                        self.reference_mode,
                        ReferenceMode::SdkStatic | ReferenceMode::Implicit
                    ) {
                        let id = reference.declared_id();
                        resolved.push(id);
                        continue;
                    }
                    // Map placements can reference assets supplied by the game's active streams.
                    if self.reference_mode == ReferenceMode::Map
                        && asset.name.starts_with("GameMap:")
                    {
                        let id = reference.declared_id();
                        resolved.push(id);
                        if deferred.insert(id) {
                            eprintln!(
                                "Map runtime reference {:08x}:{:08x} in {}",
                                id.type_id, id.instance_id, asset.name
                            );
                        }
                        continue;
                    }
                    return Err(invalid(
                        &self.root,
                        format!(
                            "unresolved reference {} in {} ({})",
                            reference.diagnostic_name(),
                            asset.name,
                            asset.source
                        ),
                    ));
                };
                resolved.push(external);
            }
            resolved_references.push(resolved);
        }
        let order = if matches!(
            self.reference_mode,
            ReferenceMode::SdkStatic | ReferenceMode::Map
        ) || (self.reference_mode == ReferenceMode::Implicit
            && self.game_object_schema.is_some())
        {
            stream_order::stable_order(
                &self.assets,
                &resolved_references,
                self.game_object_schema.as_ref(),
                self.log.as_ref(),
            )
        } else {
            (0..self.assets.len()).collect()
        };
        if let Some(log) = &self.log {
            log.phase("Generating stream");
            for data in [
                "Linking binary data",
                "Linking import data",
                "Linking relocation data",
            ] {
                log.stream_event(data);
            }
        }
        let mut stock_size = 0u32;
        let mut assets = Vec::new();
        if self.reference_mode == ReferenceMode::Map && !worldbuilder_assets.is_empty() {
            let required = sdk_maps::worldbuilder_dependencies(
                &worldbuilder_by_id,
                &self.ids,
                &self.external_ids,
                &resolved_references,
            );
            for stock in worldbuilder_assets
                .iter()
                .filter(|stock| required.contains(&stock.id))
            {
                let chunk_sizes = stock.chunk_sizes;
                stock_size = stock_size
                    .checked_add(chunk_sizes.instance)
                    .ok_or_else(|| invalid(&self.root, "stream is too large"))?;
                max_chunk_sizes.instance = max_chunk_sizes.instance.max(chunk_sizes.instance);
                max_chunk_sizes.relocations =
                    max_chunk_sizes.relocations.max(chunk_sizes.relocations);
                max_chunk_sizes.imports = max_chunk_sizes.imports.max(chunk_sizes.imports);
                for word in [
                    stock.id.type_id,
                    stock.type_hash,
                    stock.id.instance_id,
                    stock.instance_hash,
                    stock.references.iter().len() as u32,
                ] {
                    checksums.extend(word.to_le_bytes());
                }
                // The map patch gets these chunks from WorldBuilder at runtime.
                let mut entry = stock.clone();
                entry.chunk_sizes = ChunkSizes {
                    instance: 0,
                    relocations: 0,
                    imports: 0,
                };
                entry.tokenized = Some(0);
                assets.push(entry);
            }
        }
        let mut weak_references = Vec::new();
        if self.reference_mode == ReferenceMode::SdkStatic {
            let included_instances: HashSet<_> = self
                .ids
                .iter()
                .filter(|id| !self.static_asset_locations.contains_key(id))
                .copied()
                .collect();
            weak_references.extend(order.iter().map(|&index| {
                self.assets[index]
                    .weak_references
                    .iter()
                    .filter_map(|reference| reference.external_id(&included_instances))
                    .collect()
            }));
        }
        assets.extend(order.into_iter().map(|index| {
            let asset = &self.assets[index];
            let references = &resolved_references[index];
            files.bin.extend_from_slice(&asset.payload);
            files.relo.extend_from_slice(&asset.relocations);
            files.imp.extend_from_slice(&asset.imports);
            let is_map = self.reference_mode == ReferenceMode::Map;
            let instance_hash = worldbuilder_by_id
                .get(&asset.id)
                .filter(|_| is_map)
                .map_or(asset.instance_hash, |stock| stock.instance_hash);
            // EA's map resolver hashes the linked records, including the
            // WorldBuilder hashes and the references retained in the manifest.
            let reference_count = if is_map {
                references.len()
            } else {
                asset.references.len()
            };
            for word in [
                asset.id.type_id,
                asset.type_hash,
                asset.id.instance_id,
                instance_hash,
                reference_count as u32,
            ] {
                checksums.extend(word.to_le_bytes());
            }
            let chunk_sizes = ChunkSizes {
                instance: asset.payload.len() as u32,
                relocations: asset.relocations.len() as u32,
                imports: asset.imports.len() as u32,
            };
            max_chunk_sizes.instance = max_chunk_sizes.instance.max(chunk_sizes.instance);
            max_chunk_sizes.relocations = max_chunk_sizes.relocations.max(chunk_sizes.relocations);
            max_chunk_sizes.imports = max_chunk_sizes.imports.max(chunk_sizes.imports);
            AssetEntry {
                id: asset.id,
                type_hash: asset.type_hash,
                instance_hash,
                chunk_sizes,
                name: asset.name.as_bytes(),
                source_file_name: asset.source.as_bytes(),
                references: AssetReferences::from_ids(references),
                tokenized: Some(u32::from(asset.tokenized)),
            }
        }));
        let stream_checksum = if checksums.is_empty() {
            0
        } else {
            memory_stream_hash(checksums)
        };
        for output in [&mut files.bin, &mut files.relo, &mut files.imp] {
            output[..4].copy_from_slice(&stream_checksum.to_le_bytes());
        }
        let manifest = Manifest {
            version: 6,
            byte_order: ByteOrder::Little,
            is_linked: true,
            stream_checksum,
            all_types_hash: RA3_ALL_TYPES_HASH,
            total_instance_data_size: u32::try_from(files.bin.len() - 4)
                .ok()
                .and_then(|size| size.checked_add(stock_size))
                .ok_or_else(|| invalid(&self.root, "stream is too large"))?,
            max_chunk_sizes,
            assets,
            referenced_manifests: (self.reference_mode == ReferenceMode::Map)
                .then_some(ReferencedManifest {
                    path: b"worldbuilder.11.manifest",
                    is_patch: true,
                })
                .into_iter()
                .chain(
                    self.referenced_manifests
                        .iter()
                        .map(|path| ReferencedManifest {
                            path: path.as_bytes(),
                            is_patch: false,
                        }),
                )
                .collect(),
        }
        .encode_with_weak_references(&weak_references)
        .map_err(io::Error::other)?;
        if let Some(log) = &self.log {
            log.complete();
        }
        let mut custom_data: Vec<_> = self
            .assets
            .into_iter()
            .filter_map(CompiledAsset::into_custom_data)
            .collect();
        if !self.shadowed_custom_data.is_empty() {
            let mut names: HashSet<_> = custom_data.iter().map(|(name, _)| name.clone()).collect();
            custom_data.extend(
                self.shadowed_custom_data
                    .into_iter()
                    .filter(|(name, _)| names.insert(name.clone())),
            );
        }
        if self.source_references.is_some() {
            self.external_ids.extend(self.ids);
        }
        Ok((
            CompiledStream {
                manifest,
                files,
                custom_data,
            },
            self.external_ids,
        ))
    }
}

fn asset_name_order(name: &str) -> (Vec<u8>, Vec<Reverse<usize>>) {
    // SDK collation places '.' and '_' before digits and compares hyphens after the base ID.
    let mut primary = Vec::with_capacity(name.len());
    let mut hyphens = Vec::new();
    for byte in name.bytes() {
        match byte {
            b'-' => hyphens.push(Reverse(primary.len())),
            b'_' => primary.push(b'.' + 1),
            _ => primary.push(byte.to_ascii_lowercase()),
        }
    }
    (primary, hyphens)
}

fn has_content(node: Node<'_, '_>) -> bool {
    node.children().any(|child| {
        child.is_element()
            || child.is_text() && child.text().is_some_and(|text| !text.trim().is_empty())
    })
}

fn required<'a>(node: Node<'a, '_>, name: &str, path: &Path) -> io::Result<&'a str> {
    node.attribute(name)
        .filter(|value| {
            !value.trim().is_empty()
                && value
                    .bytes()
                    .all(|byte| byte == b' ' || byte.is_ascii_graphic())
        })
        .ok_or_else(|| invalid(path, format!("expected a nonempty ASCII {name} attribute")))
}

fn hash_asset(
    node: Node<'_, '_>,
    processing_hash: u32,
    bytes: &[u8],
    path: &Path,
) -> io::Result<u32> {
    let xml_hash = hash_xml(node, processing_hash, path)?;
    let length =
        u32::try_from(bytes.len()).map_err(|_| invalid(path, "source file is too large"))?;
    let file_hash = hash_source_bytes(bytes, length);
    Ok(xml_hash ^ memory_stream_hash(file_hash.to_le_bytes().to_vec()))
}

fn hash_source_bytes(bytes: &[u8], length: u32) -> u32 {
    bytes
        .chunks(FILE_HASH_BLOCK)
        .fold(length, fast_hash_with_signed_tail)
}

pub(crate) fn hash_source_file(path: &Path, mut copy: impl Write) -> io::Result<u32> {
    map_cache::watch(path);
    let mut file = fs::File::open(path)?;
    let length = u32::try_from(file.metadata()?.len())
        .map_err(|_| invalid(path, "source file is too large"))?;
    let mut remaining = length as usize;
    let mut buffer = vec![0; FILE_HASH_BLOCK.min(remaining)];
    let mut hash = length;
    while remaining != 0 {
        let size = buffer.len().min(remaining);
        let chunk = &mut buffer[..size];
        file.read_exact(chunk)?;
        hash = fast_hash_with_signed_tail(hash, chunk);
        copy.write_all(chunk)?;
        remaining -= size;
    }
    if file.read(&mut [0])? != 0 {
        return Err(invalid(path, "source file changed during compilation"));
    }
    Ok(hash)
}

fn hash_xml(node: Node<'_, '_>, processing_hash: u32, path: &Path) -> io::Result<u32> {
    hash_xml_with_encoding(node, processing_hash, path, ea_text_encoding(path)?)
}

fn ea_text_encoding(path: &Path) -> io::Result<XmlHashEncoding> {
    static ENCODING: OnceLock<Result<XmlHashEncoding, String>> = OnceLock::new();
    ENCODING
        .get_or_init(XmlHashEncoding::load)
        .as_ref()
        .copied()
        .map_err(|error| invalid(path, error))
}

fn encode_asset_text<'a>(text: &'a str, path: &Path) -> io::Result<Cow<'a, [u8]>> {
    if text.is_ascii() || matches!(ea_text_encoding(path)?, XmlHashEncoding::Utf8) {
        return Ok(Cow::Borrowed(text.as_bytes()));
    }
    windows_1252(text)
        .ok_or_else(|| invalid(path, "Asset text contains characters outside Windows-1252"))
}

#[derive(Clone, Copy)]
enum XmlHashEncoding {
    Windows1252,
    Utf8,
}

impl XmlHashEncoding {
    fn load() -> Result<Self, String> {
        const ENV: &str = "BAB_EA_XML_ENCODING";
        match std::env::var(ENV) {
            Ok(value) => {
                return Self::parse(&value)
                    .ok_or_else(|| format!("{ENV} must be windows-1252 or utf-8"));
            }
            Err(std::env::VarError::NotUnicode(_)) => {
                return Err(format!("{ENV} must be windows-1252 or utf-8"));
            }
            Err(std::env::VarError::NotPresent) => {}
        }
        let exe = std::env::current_exe().map_err(|error| error.to_string())?;
        let settings = exe.with_file_name("binary-asset-builder.encoding");
        match fs::read_to_string(&settings) {
            Ok(value) => {
                Self::parse(value.trim_start_matches('\u{feff}').trim()).ok_or_else(|| {
                    format!("{} must contain windows-1252 or utf-8", settings.display())
                })
            }
            Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(Self::platform_default()),
            Err(error) => Err(format!("{} ({error})", settings.display())),
        }
    }

    fn platform_default() -> Self {
        #[cfg(windows)]
        if windows_ansi_code_page() == 65001 {
            return Self::Utf8;
        }
        Self::Windows1252
    }

    fn parse(value: &str) -> Option<Self> {
        if value.eq_ignore_ascii_case("windows-1252") {
            Some(Self::Windows1252)
        } else if value.eq_ignore_ascii_case("utf-8") {
            Some(Self::Utf8)
        } else {
            None
        }
    }
}

#[cfg(windows)]
#[allow(unsafe_code)]
fn windows_ansi_code_page() -> u32 {
    #[link(name = "kernel32")]
    unsafe extern "system" {
        #[link_name = "GetACP"]
        fn get_acp() -> u32;
    }

    // SAFETY: GetACP takes no arguments and returns the active code page by value.
    unsafe { get_acp() }
}

fn hash_xml_with_encoding(
    node: Node<'_, '_>,
    processing_hash: u32,
    path: &Path,
    encoding: XmlHashEncoding,
) -> io::Result<u32> {
    let declaration = match encoding {
        XmlHashEncoding::Windows1252 => "<?xml version=\"1.0\" encoding=\"Windows-1252\"?>",
        XmlHashEncoding::Utf8 => "<?xml version=\"1.0\" encoding=\"utf-8\"?>",
    };
    let mut xml = String::from(declaration);
    write_xml(node, true, &mut xml);
    let seed = fast_hash_with_seed(processing_hash, b"11");
    match encoding {
        XmlHashEncoding::Windows1252 => {
            let bytes = windows_1252(&xml).ok_or_else(|| {
                invalid(path, "asset XML contains characters outside Windows-1252")
            })?;
            Ok(bytes.chunks(512).fold(seed, fast_hash_with_seed))
        }
        XmlHashEncoding::Utf8 if xml.is_ascii() => {
            Ok(xml.as_bytes().chunks(512).fold(seed, fast_hash_with_seed))
        }
        XmlHashEncoding::Utf8 => {
            // EA buffers UTF-16 code units, then hashes that many bytes of the marshaled string.
            let units: Vec<_> = xml.encode_utf16().collect();
            Ok(units.chunks(512).fold(seed, |hash, chunk| {
                let text = String::from_utf16_lossy(chunk);
                fast_hash_with_seed(hash, &text.as_bytes()[..chunk.len()])
            }))
        }
    }
}

const WINDOWS_1252_EXTENDED: &str = "€\u{81}‚ƒ„…†‡ˆ‰Š‹Œ\u{8d}Ž\u{8f}\u{90}‘’“”•–—˜™š›œ\u{9d}žŸ";

fn windows_1252(text: &str) -> Option<Cow<'_, [u8]>> {
    if text.is_ascii() {
        return Some(Cow::Borrowed(text.as_bytes()));
    }
    text.chars()
        .map(|character| match character as u32 {
            0..=0x7f | 0xa0..=0xff => Some(character as u8),
            _ => WINDOWS_1252_EXTENDED
                .chars()
                .position(|extended| extended == character)
                .map(|index| 0x80 + index as u8),
        })
        .collect::<Option<Vec<_>>>()
        .map(Cow::Owned)
}

fn write_xml(node: Node<'_, '_>, root: bool, xml: &mut String) {
    let input = node.document().input_text();
    let range = node.range();
    let original = &input[range.clone()];
    let name = original[1..]
        .split(|character: char| character.is_whitespace() || matches!(character, '/' | '>'))
        .next()
        .expect("parsed XML element name");
    let prefix = name.split_once(':').map(|(prefix, _)| prefix);
    let mut attribute_end = range.start + 1 + name.len();
    let mut has_namespace = false;
    xml.push('<');
    xml.push_str(name);
    for attr in node.attributes() {
        has_namespace |= write_namespace_attributes(
            node,
            prefix,
            &input[attribute_end..attr.range().start],
            xml,
        );
        attribute_end = attr.range().end;
        xml.push(' ');
        xml.push_str(&input[attr.range_qname()]);
        xml.push_str("=\"");
        escape_xml(attr.value(), true, xml);
        xml.push('"');
    }
    has_namespace |= write_namespace_attributes(
        node,
        prefix,
        &input[attribute_end..range.start + opening_tag_end(original)],
        xml,
    );
    if root && !has_namespace {
        xml.push_str(" xmlns");
        if let Some(prefix) = prefix {
            xml.push(':');
            xml.push_str(prefix);
        }
        xml.push_str("=\"uri:ea.com:eala:asset\"");
    }
    if original.ends_with("/>") {
        xml.push_str(" />");
        return;
    }
    xml.push('>');
    for child in node.children() {
        match child.node_type() {
            roxmltree::NodeType::Element => write_xml(child, false, xml),
            roxmltree::NodeType::Text => {
                let end = child.next_sibling().map_or_else(
                    || range.start + original.rfind("</").unwrap(),
                    |next| next.range().start,
                );
                // EA retains CDATA in the source document and treats included
                // animation script CDATA as text when hashing the asset XML.
                let source = &input[child.range().start..end];
                if source.contains("<![CDATA[") && !xinclude::has_included_script_marker(node) {
                    write_xml_cdata_text(source, xml);
                } else {
                    write_xml_text(child.text().unwrap(), xml);
                }
            }
            roxmltree::NodeType::Comment => {
                xml.push_str("<!--");
                write_xml_line_endings(child.text().unwrap(), xml);
                xml.push_str("-->");
            }
            roxmltree::NodeType::PI
                if node.first_child() != Some(child)
                    || !xinclude::has_included_script_marker(node) =>
            {
                let instruction = child.pi().expect("parsed processing instruction");
                xml.push_str("<?");
                xml.push_str(instruction.target);
                if let Some(value) = instruction.value {
                    xml.push(' ');
                    xml.push_str(value);
                }
                xml.push_str("?>");
            }
            _ => {}
        }
    }
    xml.push_str("</");
    xml.push_str(name);
    xml.push('>');
}

fn write_xml_text(text: &str, xml: &mut String) {
    if !is_xml_whitespace(text) {
        // The Windows XmlWriter normalizes line breaks in text to CRLF.
        let normalized = text.replace("\r\n", "\n").replace('\r', "\n");
        for (index, line) in normalized.split('\n').enumerate() {
            if index != 0 {
                xml.push_str("\r\n");
            }
            escape_xml(line, false, xml);
        }
    }
}

fn write_xml_cdata_text(mut source: &str, xml: &mut String) {
    while let Some((text, cdata)) = source.split_once("<![CDATA[") {
        write_xml_text_fragment(text, xml);
        let (content, rest) = cdata
            .split_once("]]>")
            .expect("parsed CDATA has a closing delimiter");
        xml.push_str("<![CDATA[");
        write_xml_line_endings(content, xml);
        xml.push_str("]]>");
        source = rest;
    }
    write_xml_text_fragment(source, xml);
}

fn write_xml_line_endings(text: &str, xml: &mut String) {
    // The Windows XmlWriter normalizes the contents of comments and CDATA.
    if text.contains(['\r', '\n']) {
        xml.push_str(
            &text
                .replace("\r\n", "\n")
                .replace('\r', "\n")
                .replace('\n', "\r\n"),
        );
    } else {
        xml.push_str(text);
    }
}

fn write_xml_text_fragment(source: &str, xml: &mut String) {
    if !is_xml_whitespace(source) {
        let wrapped = format!("<text>{source}</text>");
        let fragment = Document::parse(&wrapped).expect("text fragment from parsed XML");
        write_xml_text(fragment.root_element().text().unwrap(), xml);
    }
}

fn opening_tag_end(source: &str) -> usize {
    let mut quote = None;
    for (index, byte) in source.bytes().enumerate() {
        match quote {
            Some(end) if end == byte => quote = None,
            Some(_) => {}
            None if matches!(byte, b'\'' | b'"') => quote = Some(byte),
            None if byte == b'>' => return index,
            None => {}
        }
    }
    unreachable!("parsed XML element has an opening tag")
}

fn write_namespace_attributes(
    node: Node<'_, '_>,
    element_prefix: Option<&str>,
    raw: &str,
    xml: &mut String,
) -> bool {
    let mut has_namespace = false;
    for (name, uri) in namespace_attributes(node, raw) {
        has_namespace |= name.strip_prefix("xmlns:") == element_prefix;
        xml.push(' ');
        xml.push_str(name);
        xml.push_str("=\"");
        escape_xml(uri, true, xml);
        xml.push('"');
    }
    has_namespace
}

fn namespace_attributes<'a, 'input: 'a>(
    node: Node<'a, 'input>,
    mut raw: &'input str,
) -> impl Iterator<Item = (&'input str, &'a str)> {
    std::iter::from_fn(move || {
        let (name, value) = raw.trim_start().split_once('=')?;
        let name = name.trim_end();
        let value = value.trim_start();
        let delimiter = value.as_bytes()[0] as char;
        let (_, rest) = value[1..]
            .split_once(delimiter)
            .expect("parsed XML attribute");
        raw = rest;
        Some((
            name,
            node.lookup_namespace_uri(name.strip_prefix("xmlns:"))
                .unwrap_or(""),
        ))
    })
}

fn is_xml_whitespace(text: &str) -> bool {
    text.bytes()
        .all(|byte| matches!(byte, b' ' | b'\t' | b'\r' | b'\n'))
}

fn escape_xml(text: &str, attribute: bool, xml: &mut String) {
    for character in text.chars() {
        match character {
            '&' => xml.push_str("&amp;"),
            '<' => xml.push_str("&lt;"),
            '>' => xml.push_str("&gt;"),
            '"' if attribute => xml.push_str("&quot;"),
            '\r' if attribute => xml.push_str("&#xD;"),
            '\n' if attribute => xml.push_str("&#xA;"),
            '\t' if attribute => xml.push_str("&#x9;"),
            _ => xml.push(character),
        }
    }
}

fn memory_stream_hash(mut bytes: Vec<u8>) -> u32 {
    // EA hashes the MemoryStream capacity, including the unused zero bytes.
    bytes.resize(bytes.len().next_power_of_two().max(256), 0);
    fast_hash(&bytes)
}

fn reparse_cleaned<'a>(xml: Option<&'a str>, path: &Path) -> io::Result<Option<Document<'a>>> {
    xml.map(Document::parse)
        .transpose()
        .map_err(|error| invalid(path, error))
}

fn cleaned_node<'a, 'input: 'a>(
    node: Node<'a, 'input>,
    document: Option<&'a Document<'input>>,
) -> Node<'a, 'input> {
    document.map_or(node, |document| {
        document
            .descendants()
            .find(|cleaned| cleaned.is_element() && cleaned.range().start == node.range().start)
            .expect("schema validation preserves the asset element")
    })
}

fn warnings_enabled() -> bool {
    std::env::var_os("BAB_NO_WARNINGS").is_none_or(|value| value != "1")
}

pub(crate) fn warning(message: std::fmt::Arguments<'_>) {
    if !warnings_enabled() {
        return;
    }
    let line = format!("Warning: {message}\n");
    STREAM_WARNINGS.with_borrow_mut(|warnings| {
        if let Some(warnings) = warnings {
            warnings.extend_from_slice(line.as_bytes());
        } else {
            write_warnings(line.as_bytes());
        }
    });
}

thread_local! {
    static STREAM_WARNINGS: RefCell<Option<Vec<u8>>> = const { RefCell::new(None) };
}

// Used on a dedicated stream worker that terminates when compilation finishes.
pub(crate) fn capture_stream_warnings<T>(compile: impl FnOnce() -> T) -> (T, Vec<u8>) {
    STREAM_WARNINGS.set(Some(Vec::new()));
    let result = compile();
    (result, STREAM_WARNINGS.take().unwrap())
}

pub(crate) fn write_warnings(warnings: &[u8]) {
    // Mod Studio combines both output streams and can interleave partial writes.
    let _ = io::stderr().lock().write_all(warnings);
}

fn invalid(path: &Path, error: impl std::fmt::Display) -> io::Error {
    io::Error::new(
        io::ErrorKind::InvalidData,
        format!("{} ({error})", path.display()),
    )
}

fn read_with_context<'a, T>(
    path: &'a Path,
    read: impl FnOnce(&'a Path) -> io::Result<T>,
) -> io::Result<T> {
    map_cache::watch(path);
    read(path)
        .map_err(|error| io::Error::new(error.kind(), format!("{} ({error})", path.display())))
}
