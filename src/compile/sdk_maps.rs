use super::{
    RedirectedSdkDirectory, ReferenceMode, compile_with_source_references, invalid, map_cache,
    redirected_map_tree, redirected_sdk_map_directory,
};
use crate::compile_batch::publish_map_stream;
use crate::manifest::{AssetEntry, AssetId, Manifest};
use crate::sdk_references::prepare_references;
use std::collections::{HashMap, HashSet};
use std::ffi::{OsStr, OsString};
use std::fs;
use std::io;
use std::path::{Component, Path, PathBuf};
use std::sync::OnceLock;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::thread;

const DEFAULT_MAP_DIRECTORY: &str = "Misc/Data/Maps/Official";

pub(super) struct ConfiguredMapDirectory {
    input: PathBuf,
    pub(super) mod_relative: PathBuf,
    pub(super) redirects: Vec<RedirectedSdkDirectory>,
    external: bool,
}

impl ConfiguredMapDirectory {
    pub(super) fn external_root(&self) -> Option<&Path> {
        self.external.then_some(self.input.as_path())
    }
}

/// Compiles direct child map.xml sources in a selected SDK map directory.
pub fn compile_sdk_maps(
    input: &Path,
    sdk_root: &Path,
    references: &Path,
    output: &Path,
) -> io::Result<usize> {
    compile_sdk_map_overrides(input, sdk_root, references, output, None, false)
}

/// Builds SDK maps, preparing reference catalogs when the first source is found.
/// In unbuilt-only mode, reports failures per map and continues with the rest.
pub fn compile_sdk_map_overrides(
    input: &Path,
    sdk_root: &Path,
    references: &Path,
    output: &Path,
    mut game_data: Option<&Path>,
    skip_precompiled: bool,
) -> io::Result<usize> {
    let mut priority = MapPriority::default();
    let mut compiled = 0;
    let mut has_config = false;
    if let Some(mod_relative) = default_map_mod(input, sdk_root, output)? {
        let directories = configured_map_directories(sdk_root, &mod_relative)?;
        has_config = !directories.is_empty();
        for directory in &directories {
            compiled += build_maps(
                priority.select(&directory.input)?,
                sdk_root,
                references,
                &directory.input,
                &mut game_data,
                skip_precompiled,
                Some(directory),
            )?;
        }
    }
    if !input.try_exists()? {
        return Ok(compiled);
    }
    let canonical_sdk = fs::canonicalize(sdk_root)?;
    let resolved = fs::canonicalize(input)?;
    let input = if resolved.starts_with(&canonical_sdk) {
        &resolved
    } else if redirected_sdk_map_directory(input, sdk_root, &canonical_sdk, &resolved).is_some() {
        // Keep the logical SDK path when handing each map to compile_map.
        input
    } else {
        return Err(invalid(&resolved, "map directory lies outside the SDK"));
    };
    let maps = if has_config {
        priority.select(input)?
    } else {
        map_folders(input)?
    };
    build_maps(
        maps,
        sdk_root,
        references,
        output,
        &mut game_data,
        skip_precompiled,
        None,
    )
    .map(|count| compiled + count)
}

pub(super) fn relative_sdk_path(path: &Path, sdk: &Path) -> Option<PathBuf> {
    let mut parts = path.components();
    for parent in sdk.components() {
        let part = parts.next()?;
        if part != parent
            && !(cfg!(windows) && part.as_os_str().eq_ignore_ascii_case(parent.as_os_str()))
        {
            return None;
        }
    }
    Some(parts.collect())
}

fn default_map_mod(input: &Path, sdk: &Path, output: &Path) -> io::Result<Option<PathBuf>> {
    let input = std::path::absolute(input)?;
    let output = std::path::absolute(output)?;
    let sdk = std::path::absolute(sdk)?;
    if !relative_sdk_path(&output, &input).is_some_and(|relative| relative.as_os_str().is_empty()) {
        return Ok(None);
    }
    let Some(path) = relative_sdk_path(&input, &sdk) else {
        return Ok(None);
    };
    let parts: Vec<_> = path.iter().collect();
    let [mods, name, rest @ ..] = parts.as_slice() else {
        return Ok(None);
    };
    Ok((mods.eq_ignore_ascii_case("Mods")
        && matches!(path.components().nth(1), Some(Component::Normal(_)))
        && rest.len() == 4
        && rest
            .iter()
            .zip(DEFAULT_MAP_DIRECTORY.split('/'))
            .all(|(part, expected)| part.eq_ignore_ascii_case(expected)))
    .then(|| Path::new(mods).join(name)))
}

fn configured_map_directories(
    sdk: &Path,
    mod_relative: &Path,
) -> io::Result<Vec<ConfiguredMapDirectory>> {
    let mod_directory = std::path::absolute(sdk.join(mod_relative))?;
    let config = mod_directory.join("mapdir.toml");
    let text = match fs::read_to_string(&config) {
        Ok(text) => text,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(error) => return Err(invalid(&config, error)),
    };
    let canonical_sdk = fs::canonicalize(sdk)?;
    let physical_mod = fs::canonicalize(&mod_directory)?;
    let mut directories = Vec::new();
    let mut seen = HashSet::new();
    for (index, (line, entry)) in text
        .trim_start_matches('\u{feff}')
        .lines()
        .map(str::trim)
        .enumerate()
        .filter(|(_, entry)| !entry.is_empty())
        .enumerate()
    {
        let config_error = |reason| invalid(&config, format!("line {}: {reason}", line + 1));
        if index == 3 {
            return Err(config_error(
                "expected at most three map directories".to_owned(),
            ));
        }
        let path = Path::new(entry);
        let relative = !path.is_absolute();
        if relative
            && (!path
                .components()
                .all(|part| matches!(part, Component::Normal(_)))
                || entry.contains(':'))
        {
            return Err(config_error(format!(
                "expected a mod-relative or full path: {entry}"
            )));
        }
        let logical = mod_directory.join(path);
        let input = fs::canonicalize(&logical)
            .map_err(|error| config_error(format!("cannot open map directory {entry}: {error}")))?;
        if !input.is_dir() {
            return Err(config_error(format!("not a map directory: {entry}")));
        }
        let mut redirects = Vec::new();
        let mut external = false;
        if !input.starts_with(&canonical_sdk) {
            let mod_relative_entry = relative_sdk_path(&logical, &mod_directory);
            let redirected = mod_relative_entry.and_then(|entry| {
                redirected_map_tree(&mod_relative.join(entry), sdk, &canonical_sdk, &input)
            });
            if let Some(redirected) = redirected {
                redirects.push(redirected);
            } else if relative {
                return Err(config_error(format!(
                    "map directory escapes its linked tree: {entry}"
                )));
            } else if !input.starts_with(&physical_mod) {
                external = true;
            }
        }
        if !physical_mod.starts_with(&canonical_sdk)
            && !redirects
                .iter()
                .any(|directory| directory.physical == physical_mod)
        {
            redirects.push(RedirectedSdkDirectory {
                sdk_relative: mod_relative.to_path_buf(),
                physical: physical_mod.clone(),
            });
        }
        if seen.insert(input.clone()) {
            directories.push(ConfiguredMapDirectory {
                input,
                mod_relative: mod_relative.to_path_buf(),
                redirects,
                external,
            });
        }
    }
    Ok(directories)
}

pub(crate) fn configured_map_roots(mod_directory: &Path) -> io::Result<Vec<PathBuf>> {
    let directory = std::path::absolute(mod_directory)?;
    let name = directory
        .file_name()
        .ok_or_else(|| invalid(&directory, "expected an SDK mod directory"))?;
    let mods = directory
        .parent()
        .filter(|parent| {
            parent
                .file_name()
                .is_some_and(|name| name.eq_ignore_ascii_case("Mods"))
        })
        .ok_or_else(|| invalid(&directory, "expected an SDK Mods directory"))?;
    let sdk = mods
        .parent()
        .ok_or_else(|| invalid(&directory, "expected an SDK root"))?;
    let relative = Path::new(mods.file_name().unwrap()).join(name);
    Ok(configured_map_directories(sdk, &relative)?
        .into_iter()
        .map(|directory| directory.input)
        .collect())
}

pub(crate) fn map_folders(directory: &Path) -> io::Result<Vec<fs::DirEntry>> {
    let mut maps = Vec::new();
    for entry in fs::read_dir(directory)? {
        let entry = entry?;
        if entry.file_type()?.is_dir() && !entry.file_name().eq_ignore_ascii_case("official") {
            maps.push(entry);
        }
    }
    maps.sort_by_key(|entry| entry.file_name());
    Ok(maps)
}

#[derive(Default)]
pub(crate) struct MapPriority(HashMap<OsString, PathBuf>);

pub(crate) enum MapChoice {
    NotMap,
    Selected,
    Shadowed,
}

impl MapPriority {
    pub(crate) fn consider(&mut self, map: &fs::DirEntry) -> io::Result<MapChoice> {
        let source = map.path();
        if !has_packable_map(&source)? {
            return Ok(MapChoice::NotMap);
        }
        let name = map.file_name().to_ascii_lowercase();
        match self.0.entry(name) {
            std::collections::hash_map::Entry::Vacant(entry) => {
                entry.insert(source);
                Ok(MapChoice::Selected)
            }
            std::collections::hash_map::Entry::Occupied(entry) => {
                if source != *entry.get() {
                    log_shadowed_map(entry.get(), &source);
                }
                Ok(MapChoice::Shadowed)
            }
        }
    }

    pub(crate) fn winner(&self, name: &OsStr) -> Option<&Path> {
        self.0.get(&name.to_ascii_lowercase()).map(PathBuf::as_path)
    }

    fn select(&mut self, directory: &Path) -> io::Result<Vec<fs::DirEntry>> {
        let mut selected = Vec::new();
        for map in map_folders(directory)? {
            if matches!(self.consider(&map)?, MapChoice::Selected) {
                selected.push(map);
            }
        }
        Ok(selected)
    }
}

pub(crate) fn log_shadowed_map(winner: &Path, skipped: &Path) {
    println!(
        "Using map {}. Skipping duplicate {}",
        winner.display(),
        skipped.display()
    );
}

fn build_maps(
    maps: Vec<fs::DirEntry>,
    sdk_root: &Path,
    references: &Path,
    output: &Path,
    game_data: &mut Option<&Path>,
    skip_precompiled: bool,
    configured: Option<&ConfiguredMapDirectory>,
) -> io::Result<usize> {
    let mut jobs = Vec::new();
    let validation = map_cache::Validation::default();
    for map in maps {
        let name = map.file_name();
        let path = map.path();
        let result = (|| {
            let destination = output.join(&name);
            let managed = destination.join(map_cache::NAME).is_file();
            if skip_precompiled && !managed && has_precompiled_map(&path)? {
                println!("Skipping precompiled map {}", name.to_string_lossy());
                return Ok(());
            }
            let Some(source) = map_source(&path)? else {
                return Ok(());
            };
            let key = map_cache::key(
                &source,
                sdk_root,
                references,
                configured.map(|directory| directory.mod_relative.as_path()),
            );
            jobs.push((name.clone(), source, destination, key));
            Ok(())
        })();
        report_map_result(&name, result, skip_precompiled)?;
    }
    if jobs.is_empty() {
        return Ok(0);
    }
    let workers = if std::env::var_os("BAB_ASSET_WORKERS").is_some() {
        super::asset_workers::worker_count()?
    } else {
        thread::available_parallelism()
            .map_or(1, usize::from)
            .min(8)
    };
    if skip_precompiled {
        let next = AtomicUsize::new(0);
        let current: Vec<_> = (0..jobs.len()).map(|_| OnceLock::new()).collect();
        run_map_workers(workers.min(jobs.len()), || {
            loop {
                let index = next.fetch_add(1, Ordering::Relaxed);
                let Some((_, _, destination, key)) = jobs.get(index) else {
                    break;
                };
                let _ = current[index].set(validation.current(destination, key.as_deref()));
            }
        });
        let mut current = current.into_iter();
        jobs.retain(|(name, ..)| {
            let reusable = current
                .next()
                .and_then(OnceLock::into_inner)
                .unwrap_or(false);
            if reusable {
                println!("Reusing compiled map {}", name.to_string_lossy());
            }
            !reusable
        });
        if jobs.is_empty() {
            return Ok(0);
        }
    }
    let worldbuilder_bytes = (|| {
        if let Some(data) = *game_data {
            prepare_references(references, data)?;
            *game_data = None;
        }
        crate::fix_assets::read_worldbuilder_manifest(references)
    })();
    let worldbuilder = worldbuilder_bytes
        .as_ref()
        .map_err(|error| io::Error::new(error.kind(), error.to_string()))
        .and_then(|bytes| Manifest::parse(bytes).map_err(io::Error::other));
    let worldbuilder = match worldbuilder {
        Ok(worldbuilder) => worldbuilder,
        Err(error) => {
            for (name, ..) in &jobs {
                report_map_result(
                    name,
                    Err(io::Error::new(error.kind(), error.to_string())),
                    skip_precompiled,
                )?;
            }
            return Ok(0);
        }
    };
    let next = AtomicUsize::new(0);
    let results: Vec<OnceLock<_>> = (0..jobs.len()).map(|_| OnceLock::new()).collect();
    let run_worker = || {
        loop {
            let index = next.fetch_add(1, Ordering::Relaxed);
            let Some((name, source, destination, key)) = jobs.get(index) else {
                break;
            };
            println!(
                "Compiling map overrides with Rust {}",
                name.to_string_lossy()
            );
            let key = key.clone().or_else(|| {
                map_cache::key(
                    source,
                    sdk_root,
                    references,
                    configured.map(|directory| directory.mod_relative.as_path()),
                )
            });
            let result = publish_map_stream(destination, key.as_deref(), &validation, || {
                map_cache::watch(source);
                map_cache::watch(&references.join("worldbuilder.manifest"));
                map_cache::watch(&references.join("sagexml/worldbuilder.manifest"));
                compile_with_source_references(
                    source,
                    sdk_root,
                    Some(references),
                    ReferenceMode::Map,
                    None,
                    configured,
                    Some(&worldbuilder),
                )
                .map(|(stream, _)| stream)
            });
            let failed = result.is_err();
            let _ = results[index].set(result);
            if failed && !skip_precompiled {
                next.store(jobs.len(), Ordering::Relaxed);
            }
        }
    };
    run_map_workers(workers.min(jobs.len()), run_worker);
    let mut compiled = 0;
    for ((name, ..), result) in jobs.into_iter().zip(results) {
        if let Some(result) = result.into_inner() {
            compiled += usize::from(result.is_ok());
            report_map_result(&name, result, skip_precompiled)?;
        }
    }
    Ok(compiled)
}

fn run_map_workers(workers: usize, work: impl Fn() + Sync) {
    thread::scope(|scope| {
        let work = &work;
        for _ in 1..workers {
            scope.spawn(work);
        }
        work();
    });
}

fn report_map_result(name: &OsStr, result: io::Result<()>, keep_going: bool) -> io::Result<()> {
    match result {
        Err(error) if keep_going => {
            eprintln!(
                "Error: Map '{}' failed to compile. {error}",
                name.to_string_lossy()
            );
            Ok(())
        }
        result => result,
    }
}

pub(super) fn worldbuilder_dependencies(
    stock: &HashMap<AssetId, &AssetEntry<'_>>,
    local: &HashSet<AssetId>,
    external: &HashSet<AssetId>,
    references: &[Vec<AssetId>],
) -> HashSet<AssetId> {
    let mut needed = HashSet::new();
    let mut pending: Vec<_> = references.iter().flatten().copied().collect();
    while let Some(id) = pending.pop() {
        if !local.contains(&id)
            && !external.contains(&id)
            && let Some(asset) = stock.get(&id)
            && needed.insert(id)
        {
            pending.extend(asset.references.iter());
        }
    }
    needed
}

fn map_xml_and_terrain(directory: &Path) -> io::Result<(Option<PathBuf>, bool)> {
    let mut terrain = false;
    for entry in fs::read_dir(directory)? {
        let entry = entry?;
        if !entry.file_type()?.is_file() {
            continue;
        }
        if entry.file_name().eq_ignore_ascii_case("map.xml") {
            return Ok((Some(entry.path()), terrain));
        }
        terrain |= entry
            .path()
            .extension()
            .is_some_and(|ext| ext.eq_ignore_ascii_case("map"));
    }
    Ok((None, terrain))
}

fn map_source(directory: &Path) -> io::Result<Option<PathBuf>> {
    let (xml, terrain) = map_xml_and_terrain(directory)?;
    if xml.is_none() && terrain {
        return Err(invalid(directory, "unbuilt map is missing map.xml"));
    }
    Ok(xml)
}

pub(crate) fn has_packable_map(directory: &Path) -> io::Result<bool> {
    let (xml, terrain) = map_xml_and_terrain(directory)?;
    Ok(xml.is_some() || terrain || has_precompiled_map(directory)?)
}

fn has_precompiled_map(directory: &Path) -> io::Result<bool> {
    let mut streams = std::collections::HashMap::<String, u8>::new();
    for entry in fs::read_dir(directory)? {
        let entry = entry?;
        let path = entry.path();
        let Some(stem) = path.file_stem().and_then(|stem| stem.to_str()) else {
            continue;
        };
        let stem = stem.to_ascii_lowercase();
        if !matches!(stem.as_str(), "map" | "map_mod") && !stem.starts_with("map.") {
            continue;
        }
        let Some(extension) = path.extension().and_then(|extension| extension.to_str()) else {
            continue;
        };
        let part = match extension.to_ascii_lowercase().as_str() {
            "bin" => 1,
            "imp" => 2,
            "manifest" => 4,
            "relo" => 8,
            _ => continue,
        };
        if !entry.file_type()?.is_file() {
            continue;
        }
        let parts = streams.entry(stem).or_default();
        *parts |= part;
        if *parts == 15 {
            return Ok(true);
        }
    }
    Ok(false)
}
