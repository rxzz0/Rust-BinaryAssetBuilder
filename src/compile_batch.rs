use crate::compile::asset_workers::worker_count;
use crate::compile::build_log;
use crate::compile::{
    CompiledStream, CustomData, capture_stream_warnings, compile_apt_ui, hash_source_file,
    write_warnings,
};
use std::collections::HashSet;
use std::ffi::{OsStr, OsString};
use std::fs::{self, File, OpenOptions, TryLockError};
use std::io::{self, Read, Seek, SeekFrom};
use std::ops::Range;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::thread;
use std::time::{SystemTime, UNIX_EPOCH};

const GENERATED: [&str; 5] = ["manifest", "bin", "relo", "imp", "version"];
const OWNER_PREFIX: &str = "owner-";

pub(crate) enum Contents {
    Bytes(Vec<u8>),
    CustomData(Vec<(String, CustomData)>),
    Copy(PathBuf),
    LinkedRanges {
        sources: [PathBuf; 2],
        ranges: Vec<(usize, Range<u64>)>,
    },
    Remove,
}

pub(crate) type Output = (OsString, Contents);

pub fn compile_apt_ui_directory(input: &Path, root: &Path, output: &Path) -> io::Result<()> {
    let sources = xml_sources(input, |_| true)?;
    if sources.is_empty() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "no AptUI XML streams found",
        ));
    }
    let outputs = compile_streams(&sources, b" \r\n", |source| compile_apt_ui(source, root))?;
    publish(output, outputs, is_generated)?;
    println!("Compiled {} AptUI streams with Rust", sources.len());
    Ok(())
}

pub(crate) fn xml_sources(
    input: &Path,
    selected: impl Fn(&Path) -> bool,
) -> io::Result<Vec<PathBuf>> {
    let mut sources = Vec::new();
    for entry in fs::read_dir(input)? {
        let entry = entry?;
        let path = entry.path();
        if entry.file_type()?.is_file() && has_extension(&path, "xml") && selected(&path) {
            sources.push(path);
        }
    }
    sources.sort();
    Ok(sources)
}

pub(crate) fn compile_streams(
    sources: &[PathBuf],
    version: &[u8],
    compile: impl Fn(&Path) -> io::Result<CompiledStream> + Sync,
) -> io::Result<Vec<Output>> {
    let workers = if sources.len() > 1 {
        worker_count()?
    } else {
        1
    };
    let mut names = HashSet::new();
    let jobs: Vec<_> = sources
        .iter()
        .map(|source| (source, source.file_stem().unwrap().to_ascii_lowercase()))
        .take_while(|(_, stem)| names.insert(stem.clone()))
        .collect();
    let mut outputs = Vec::new();
    let mut append =
        |stem: &OsStr, stream| append_versioned_stream(stem, stream, version, &mut outputs);
    for batch in jobs.chunks(workers) {
        if let [(source, stem)] = batch {
            println!("Compiling XML with Rust {}", source.display());
            append(stem, compile(source)?);
            continue;
        }
        thread::scope(|scope| {
            let compile = &compile;
            let workers: Vec<_> = batch
                .iter()
                .map(|(source, _)| {
                    thread::Builder::new().spawn_scoped(scope, move || {
                        build_log::capture(|| capture_stream_warnings(|| compile(source)))
                    })
                })
                .collect();
            let mut result = Ok(());
            for ((source, stem), worker) in batch.iter().zip(workers) {
                let compiled = worker.and_then(|worker| {
                    worker.join().map_err(|_| {
                        io::Error::other(format!(
                            "{}: stream compiler worker panicked",
                            source.display()
                        ))
                    })
                });
                // Join every worker, but report diagnostics only through the first failure.
                if result.is_ok() {
                    println!("Compiling XML with Rust {}", source.display());
                    result = compiled.and_then(|((stream, warnings), log)| {
                        if let Some(log) = log {
                            build_log::write_log(&log);
                        }
                        write_warnings(&warnings);
                        append(stem, stream?);
                        Ok(())
                    });
                }
            }
            result
        })?;
    }
    if jobs.len() < sources.len() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "duplicate stream output name",
        ));
    }
    Ok(outputs)
}
pub(crate) fn append_versioned_stream(
    stem: &OsStr,
    stream: CompiledStream,
    version: &[u8],
    outputs: &mut Vec<Output>,
) {
    stream_outputs(stem, stem, stream, outputs);
    outputs.push((
        with_suffix(stem, ".version"),
        Contents::Bytes(version.to_vec()),
    ));
}

pub(crate) fn stream_outputs(
    stem: &OsStr,
    custom_data_stem: &OsStr,
    stream: CompiledStream,
    outputs: &mut Vec<Output>,
) {
    for (suffix, bytes) in [
        (".bin", stream.files.bin),
        (".relo", stream.files.relo),
        (".imp", stream.files.imp),
        (".manifest", stream.manifest),
    ] {
        outputs.push((with_suffix(stem, suffix), Contents::Bytes(bytes)));
    }
    outputs.push((
        Path::new(custom_data_stem).join("cdata").into_os_string(),
        Contents::CustomData(stream.custom_data),
    ));
}

pub(crate) fn publish_map_stream(
    output: &Path,
    cache_key: Option<&str>,
    dependencies: &crate::compile::map_cache::Validation,
    compile: impl FnOnce() -> io::Result<CompiledStream>,
) -> io::Result<()> {
    publish_prepared(
        output,
        || {
            let mut outputs = Vec::new();
            let (stream, cache) =
                crate::compile::map_cache::capture(cache_key, dependencies, compile)?;
            // Map versions select the linked stream suffix. The compiler's
            // custom-data directory still uses the original map stream name.
            stream_outputs(
                OsStr::new("map_mod"),
                OsStr::new("map"),
                stream,
                &mut outputs,
            );
            outputs.push(("map.version".into(), Contents::Bytes(b"_mod\r\n".to_vec())));
            outputs.push((
                crate::compile::map_cache::NAME.into(),
                cache.map_or(Contents::Remove, Contents::Bytes),
            ));
            Ok(outputs)
        },
        |_| false,
    )
}

fn with_suffix(stem: &OsStr, suffix: &str) -> OsString {
    let mut name = stem.to_os_string();
    name.push(suffix);
    name
}

pub fn write_compiled_stream(
    input: &Path,
    output: &Path,
    stream: CompiledStream,
) -> io::Result<()> {
    let stem = input
        .file_stem()
        .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "input must have a file name"))?
        .to_ascii_lowercase();
    fs::create_dir(output)?;
    let mut outputs = Vec::new();
    stream_outputs(&stem, &stem, stream, &mut outputs);
    if let Err(error) = publish(output, outputs, |_| false) {
        let _ = fs::remove_dir(output);
        return Err(error);
    }
    println!(
        "Compiled {}",
        output.join(with_suffix(&stem, ".manifest")).display()
    );
    Ok(())
}

pub(crate) fn publish(
    output: &Path,
    outputs: Vec<Output>,
    replace: impl Fn(&Path) -> bool,
) -> io::Result<()> {
    publish_prepared(output, || Ok(outputs), replace)
}

pub(crate) fn publish_prepared(
    output: &Path,
    prepare: impl FnOnce() -> io::Result<Vec<Output>>,
    replace: impl Fn(&Path) -> bool,
) -> io::Result<()> {
    fs::create_dir_all(output).map_err(|error| {
        io::Error::new(
            error.kind(),
            format!(
                "cannot create build output directory {} ({error})",
                output.display()
            ),
        )
    })?;
    let stage = output.join(".rust-streams");
    let fresh = stage.join("new");
    let old = stage.join("previous");
    let publishing = stage.join("publishing");
    let owner = lock_stage(&stage, &fresh, &old, &publishing)?;
    let mut backed_up = Vec::new();
    let mut published = Vec::new();
    let mut outputs = match prepare() {
        Ok(outputs) => outputs,
        Err(error) => {
            remove_stage(&stage, &fresh, &old, &publishing, owner);
            return Err(error);
        }
    };
    outputs.retain(|(name, contents)| {
        !matches!(contents, Contents::CustomData(files) if files.is_empty())
            || output.join(name).exists()
    });
    let result = (|| {
        fs::create_dir(&fresh)?;
        fs::create_dir(&old)?;
        for (name, contents) in &outputs {
            let destination = fresh.join(name);
            match contents {
                Contents::Bytes(bytes) => {
                    fs::create_dir_all(destination.parent().unwrap())?;
                    fs::write(destination, bytes)?;
                }
                Contents::Copy(source) => {
                    fs::create_dir_all(destination.parent().unwrap())?;
                    fs::copy(source, destination)?;
                }
                Contents::LinkedRanges { sources, ranges } => {
                    let mut inputs = [fs::File::open(&sources[0])?, fs::File::open(&sources[1])?];
                    let mut output = fs::File::create(destination)?;
                    for (index, range) in ranges {
                        let input = &mut inputs[*index];
                        input.seek(SeekFrom::Start(range.start))?;
                        let size = range.end - range.start;
                        if io::copy(&mut input.take(size), &mut output)? != size {
                            return Err(io::Error::new(
                                io::ErrorKind::UnexpectedEof,
                                format!(
                                    "{} changed while copying linked chunks",
                                    sources[*index].display()
                                ),
                            ));
                        }
                    }
                }
                Contents::Remove => {}
                Contents::CustomData(files) => {
                    fs::create_dir_all(&destination)?;
                    for (file, data) in files {
                        if Path::new(file).file_name() != Some(file.as_ref()) {
                            return Err(io::Error::new(
                                io::ErrorKind::InvalidInput,
                                "invalid custom-data file name",
                            ));
                        }
                        let path = destination.join(file);
                        match data {
                            CustomData::Bytes(bytes) => fs::write(path, bytes)?,
                            CustomData::Source(source, hash) => {
                                let staged = fs::File::create(path)?;
                                if hash_source_file(source, staged)? != *hash {
                                    return Err(io::Error::new(
                                        io::ErrorKind::InvalidData,
                                        format!("{} changed during compilation", source.display()),
                                    ));
                                }
                            }
                        }
                    }
                }
            }
        }
        let output_names: HashSet<_> = outputs
            .iter()
            .map(|(name, _)| name.to_ascii_lowercase())
            .collect();
        let mut previous = Vec::new();
        for entry in fs::read_dir(output)? {
            let entry = entry?;
            if entry.file_type()?.is_file()
                && (output_names.contains(&entry.file_name().to_ascii_lowercase())
                    || replace(&entry.path()))
            {
                previous.push(entry.file_name());
            }
        }
        let removed_names: HashSet<_> = outputs
            .iter()
            .filter(|(_, contents)| matches!(contents, Contents::Remove))
            .map(|(name, _)| name.to_ascii_lowercase())
            .collect();
        for (name, contents) in &outputs {
            if matches!(contents, Contents::Copy(_))
                && removed_names.contains(&name.to_ascii_lowercase())
            {
                continue;
            }
            if (matches!(contents, Contents::CustomData(_))
                || Path::new(name).components().count() > 1)
                && output.join(name).exists()
            {
                previous.push(name.clone());
            }
        }
        // From this point an interruption can leave the live stream partially
        // replaced. Keep its backups for recovery if that happens.
        File::create_new(&publishing)?;
        for name in previous {
            let backup = old.join(&name);
            fs::create_dir_all(backup.parent().unwrap())?;
            fs::rename(output.join(&name), backup)?;
            backed_up.push(name);
        }
        for (name, contents) in &outputs {
            if matches!(contents, Contents::Remove) {
                continue;
            }
            let destination = output.join(name);
            fs::create_dir_all(destination.parent().unwrap())?;
            fs::rename(fresh.join(name), destination)?;
            published.push(name);
        }
        Ok::<(), io::Error>(())
    })();

    if let Err(error) = result {
        if let Err(rollback) = rollback(output, &fresh, &old, &backed_up, &published) {
            return Err(io::Error::other(format!(
                "{error}. Could not restore previous outputs ({rollback}). Recovery files are in {}",
                stage.display()
            )));
        }
        remove_stage(&stage, &fresh, &old, &publishing, owner);
        return Err(error);
    }
    remove_stage(&stage, &fresh, &old, &publishing, owner);
    Ok(())
}

fn has_extension(path: &Path, expected: &str) -> bool {
    path.extension()
        .is_some_and(|extension| extension.eq_ignore_ascii_case(expected))
}

pub(crate) fn is_generated(path: &Path) -> bool {
    GENERATED.iter().any(|ext| has_extension(path, ext))
}

fn rollback(
    output: &Path,
    fresh: &Path,
    old: &Path,
    backed_up: &[OsString],
    published: &[&OsString],
) -> io::Result<()> {
    for name in published.iter().rev() {
        fs::rename(output.join(name), fresh.join(name))?;
    }
    for name in backed_up.iter().rev() {
        fs::rename(old.join(name), output.join(name))?;
    }
    Ok(())
}

fn lock_stage(
    stage: &Path,
    fresh: &Path,
    old: &Path,
    publishing: &Path,
) -> io::Result<(PathBuf, File)> {
    let occupied = || {
        io::Error::new(
            io::ErrorKind::AlreadyExists,
            format!(
                "build staging path already exists at {}. If no build is running, move it outside the build output before retrying",
                stage.display()
            ),
        )
    };
    match fs::create_dir(stage) {
        Ok(()) => {
            static NEXT_OWNER: AtomicU64 = AtomicU64::new(0);
            let time = SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap_or_default();
            let owner = stage.join(format!(
                "{OWNER_PREFIX}{}-{}-{}",
                std::process::id(),
                time.as_nanos(),
                NEXT_OWNER.fetch_add(1, Ordering::Relaxed)
            ));
            let lock = OpenOptions::new()
                .read(true)
                .write(true)
                .create_new(true)
                .open(&owner)?;
            acquire_stage_lock(&lock, stage)?;
            if !owner.try_exists()? {
                return Err(occupied());
            }
            Ok((owner, lock))
        }
        Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {
            if !fs::symlink_metadata(stage)?.file_type().is_dir() {
                return Err(occupied());
            }
            let mut owner = None;
            for entry in fs::read_dir(stage)? {
                let entry = entry?;
                let path = entry.path();
                if entry
                    .file_name()
                    .to_string_lossy()
                    .starts_with(OWNER_PREFIX)
                    && entry.file_type()?.is_file()
                    && owner.is_none()
                {
                    owner = Some(path);
                } else if path != fresh && path != old && path != publishing {
                    return Err(occupied());
                }
            }
            let owner = owner.ok_or_else(occupied)?;
            let lock = OpenOptions::new().read(true).write(true).open(&owner)?;
            acquire_stage_lock(&lock, stage)?;
            // Another build could have cleaned this stage and created a new
            // one while we opened the old lock. Its owner name will differ.
            if !owner.try_exists()? || publishing.try_exists()? {
                return Err(occupied());
            }
            ignore_missing(fs::remove_dir(old)).map_err(|_| occupied())?;
            ignore_missing(fs::remove_dir_all(fresh))?;
            Ok((owner, lock))
        }
        Err(error) => Err(io::Error::new(
            error.kind(),
            format!(
                "cannot create build staging directory {} ({error})",
                stage.display()
            ),
        )),
    }
}

fn acquire_stage_lock(lock: &File, stage: &Path) -> io::Result<()> {
    match lock.try_lock() {
        Ok(()) => Ok(()),
        Err(TryLockError::WouldBlock) => Err(io::Error::new(
            io::ErrorKind::WouldBlock,
            format!(
                "another build is using the staging directory {}",
                stage.display()
            ),
        )),
        Err(TryLockError::Error(error)) => Err(error),
    }
}

fn ignore_missing(result: io::Result<()>) -> io::Result<()> {
    match result {
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(()),
        result => result,
    }
}

fn remove_stage(stage: &Path, fresh: &Path, old: &Path, publishing: &Path, owner: (PathBuf, File)) {
    let (owner, lock) = owner;
    if [fresh, old]
        .into_iter()
        .all(|dir| ignore_missing(fs::remove_dir_all(dir)).is_ok())
        && ignore_missing(fs::remove_file(publishing)).is_ok()
        && fs::remove_file(owner).is_ok()
    {
        drop(lock);
        let _ = fs::remove_dir(stage);
    }
}
