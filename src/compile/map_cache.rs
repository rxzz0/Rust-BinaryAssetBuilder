//! Dependency records for map streams produced by Rust.

use crate::compile::CompiledStream;
use std::cell::RefCell;
use std::collections::BTreeMap;
use std::fs;
use std::hash::{DefaultHasher, Hasher};
use std::io;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::UNIX_EPOCH;

// The SDK's BIG packers already exclude loose .asset files.
pub(crate) const NAME: &str = ".rust-map-cache.asset";
pub(crate) const OUTPUTS: [&str; 5] = [
    "map_mod.manifest",
    "map_mod.bin",
    "map_mod.imp",
    "map_mod.relo",
    "map.version",
];

type Fingerprints = BTreeMap<PathBuf, Option<String>>;
type SharedFingerprint = Arc<OnceLock<Option<String>>>;

struct Capture {
    inputs: Fingerprints,
    shared: Validation,
}

thread_local! {
    static INPUTS: RefCell<Option<Capture>> = const { RefCell::new(None) };
}

fn signature(path: &Path) -> Option<String> {
    let metadata = match fs::metadata(path) {
        Ok(metadata) => metadata,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Some("missing".into()),
        Err(_) => return None,
    };
    if path
        .extension()
        .is_some_and(|ext| ext.eq_ignore_ascii_case("manifest"))
        && metadata.is_file()
    {
        // The static build can republish identical reference catalogs.
        let mut hash = DefaultHasher::new();
        hash.write(&fs::read(path).ok()?);
        return Some(format!(
            "manifest-{}-{:016x}",
            metadata.len(),
            hash.finish()
        ));
    }
    let modified = metadata.modified().ok()?.duration_since(UNIX_EPOCH).ok()?;
    Some(format!(
        "{}-{}-{}",
        metadata.is_file(),
        metadata.len(),
        modified.as_nanos()
    ))
}

pub(crate) fn watch(path: &Path) {
    let _ = observe_file(path);
}

fn observe_file(path: &Path) -> Option<bool> {
    INPUTS.with_borrow_mut(|inputs| {
        let capture = inputs.as_mut()?;
        let path = std::path::absolute(path).unwrap_or_else(|_| path.to_path_buf());
        capture
            .inputs
            .entry(path.clone())
            .or_insert_with(|| {
                path.is_absolute()
                    .then(|| capture.shared.signature(&path))
                    .flatten()
            })
            .as_ref()
            .map(|value| value.starts_with("true-") || value.starts_with("manifest-"))
    })
}

pub(crate) fn is_file(path: &Path) -> bool {
    observe_file(path).unwrap_or_else(|| path.is_file())
}

pub(crate) fn key(
    source: &Path,
    sdk: &Path,
    references: &Path,
    configured_mod: Option<&Path>,
) -> Option<String> {
    let mut key = String::new();
    key.push_str(std::path::absolute(source).ok()?.to_str()?);
    key.push('\0');
    for path in [source, sdk, references] {
        key.push_str(fs::canonicalize(path).ok()?.to_str()?);
        key.push('\0');
    }
    key.push_str(configured_mod.unwrap_or(Path::new("")).to_str()?);
    key.push('\0');
    let exe = std::env::current_exe().ok()?;
    key.push_str(&signature(&exe)?);
    key.push('\0');
    key.push_str(match super::ea_text_encoding(source).ok()? {
        super::XmlHashEncoding::Utf8 => "utf-8",
        super::XmlHashEncoding::Windows1252 => "windows-1252",
    });
    Some(key)
}

#[derive(Clone, Default)]
pub(crate) struct Validation(Arc<Mutex<BTreeMap<PathBuf, SharedFingerprint>>>);

impl Validation {
    fn signature(&self, path: &Path) -> Option<String> {
        let entry = self
            .0
            .lock()
            .unwrap()
            .entry(path.into())
            .or_default()
            .clone();
        entry.get_or_init(|| signature(path)).clone()
    }

    pub(crate) fn current(&self, output: &Path, key: Option<&str>) -> bool {
        key.is_some_and(|key| current_record(output, key, self).unwrap_or(false))
    }
}

fn current_record(output: &Path, key: &str, inputs: &Validation) -> Option<bool> {
    if output.join(".rust-streams").exists() {
        return Some(false);
    }
    let record = output.join(NAME);
    let stored = fs::read_to_string(&record).ok()?;
    let saved = fs::metadata(record).ok()?.modified().ok()?;
    let contents = stored
        .strip_prefix("rust-map-1\0")?
        .strip_prefix(key)?
        .strip_prefix('\0')?;
    let mut fields = contents.split_terminator('\0');
    let output_count = fields.next()?.parse::<usize>().ok()?;
    if output_count < OUTPUTS.len() {
        return Some(false);
    }
    for _ in 0..output_count {
        let relative = Path::new(fields.next()?);
        if relative
            .components()
            .any(|part| !matches!(part, std::path::Component::Normal(_)))
        {
            return Some(false);
        }
        let length = fields.next()?.parse::<u64>().ok()?;
        let metadata = fs::metadata(output.join(relative)).ok()?;
        if !metadata.is_file() || metadata.len() != length || metadata.modified().ok()? > saved {
            return Some(false);
        }
    }
    let mut checked = false;
    while let Some(path) = fields.next() {
        let expected = fields.next()?;
        let actual = inputs.signature(Path::new(path));
        if actual.as_deref() != Some(expected) {
            return Some(false);
        }
        checked = true;
    }
    Some(checked)
}

pub(crate) fn capture(
    key: Option<&str>,
    shared: &Validation,
    compile: impl FnOnce() -> io::Result<CompiledStream>,
) -> io::Result<(CompiledStream, Option<Vec<u8>>)> {
    if key.is_some() {
        INPUTS.with_borrow_mut(|slot| {
            *slot = Some(Capture {
                inputs: BTreeMap::new(),
                shared: shared.clone(),
            })
        });
    }
    let result = compile();
    let inputs = INPUTS.with_borrow_mut(Option::take);
    let stream = result?;
    let record = key
        .zip(inputs)
        .and_then(|(key, capture)| encode(key, capture.inputs, &stream));
    Ok((stream, record))
}

fn encode(
    key: &str,
    inputs: BTreeMap<PathBuf, Option<String>>,
    stream: &CompiledStream,
) -> Option<Vec<u8>> {
    let mut record = format!(
        "rust-map-1\0{key}\0{}\0",
        OUTPUTS.len() + stream.custom_data.len()
    );
    let sizes = [
        stream.manifest.len(),
        stream.files.bin.len(),
        stream.files.imp.len(),
        stream.files.relo.len(),
        6,
    ];
    for (name, size) in OUTPUTS.into_iter().zip(sizes) {
        record.push_str(&format!("{name}\0{size}\0"));
    }
    for (name, data) in &stream.custom_data {
        let size = match data {
            super::CustomData::Source(path, _) => fs::metadata(path).ok()?.len(),
            super::CustomData::Bytes(bytes) => bytes.len() as u64,
        };
        record.push_str(&format!("map/cdata/{name}\0{size}\0"));
    }
    for (path, fingerprint) in inputs {
        record.push_str(&format!("{}\0{}\0", path.to_str()?, fingerprint?));
    }
    Some(record.into_bytes())
}
