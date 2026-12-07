use crate::model::FORMAT_VERSION;
use crate::storage::{display_path, path_key, read_json, write_json_atomic_if_changed};
use anyhow::{Context, Result, bail, ensure};
use miniz_oxide::inflate::decompress_to_vec_zlib;
use percent_encoding::percent_decode_str;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, HashMap, HashSet};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::{SystemTime, UNIX_EPOCH};
use twox_hash::XxHash3_64;

const CACHE_VERSION: u32 = 1;
const XXH3_VERSION: u32 = 20;
static DIGEST_CACHE_LOCK: Mutex<()> = Mutex::new(());

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Source {
    pub flags: u8,
    pub uri: String,
    pub digest: [u8; 8],
    pub includes: Vec<String>,
}

impl Source {
    pub fn is_translation_unit(&self) -> bool {
        self.flags & 1 != 0
    }

    pub fn had_errors(&self) -> bool {
        self.flags & 2 != 0
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Shard {
    pub version: u32,
    pub sources: Vec<Source>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct IndexedFile {
    pub path: PathBuf,
    pub flags: u8,
    pub digest: [u8; 8],
    pub includes: Vec<PathBuf>,
    pub version: u32,
    pub shard_modified_ns: u128,
}

#[derive(Clone, Debug, Serialize, Deserialize, Default)]
struct ShardCache {
    format_version: u32,
    #[serde(default)]
    files: BTreeMap<String, CachedShard>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
struct CachedShard {
    size: u64,
    modified_ns: u128,
    file: IndexedFile,
}

#[derive(Clone, Debug, Serialize, Deserialize, Default)]
struct DigestCache {
    format_version: u32,
    #[serde(default)]
    files: BTreeMap<String, CachedDigest>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
struct CachedDigest {
    size: u64,
    modified_ns: u128,
    digest: [u8; 8],
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct StaleFile {
    pub path: String,
    pub reason: String,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct NamedPath {
    pub name: String,
    pub path: String,
    pub reason: String,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct ProjectProblem {
    pub name: String,
    pub path: String,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct GeneratedProblem {
    pub name: String,
    pub reason: String,
    pub from: Vec<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct IncludeProblem {
    pub name: String,
    pub reason: String,
    pub from: Vec<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct UnreadableProblem {
    pub path: String,
    pub reason: String,
}

#[derive(Clone, Debug, Serialize, Deserialize, Default)]
pub struct CheckFiles {
    pub index_stale: Vec<StaleFile>,
    pub unindexed: Vec<String>,
    pub index_unsavable: Vec<String>,
    #[serde(default)]
    pub db_build_drift: Vec<String>,
    #[serde(default)]
    pub db_stale: Vec<NamedPath>,
    #[serde(default)]
    pub coverage_short: Vec<String>,
    #[serde(default)]
    pub unbuildable_project: Vec<ProjectProblem>,
    #[serde(default)]
    pub missing_generated: Vec<GeneratedProblem>,
    #[serde(default)]
    pub include_not_found: Vec<IncludeProblem>,
    #[serde(default)]
    pub outside_workspace: Vec<String>,
    #[serde(default)]
    pub clang_unreadable: Vec<UnreadableProblem>,
    #[serde(default)]
    pub parse_errors: Vec<String>,
    #[serde(default)]
    pub mirror_missing: Vec<crate::mirror::MirrorGap>,
    #[serde(default)]
    pub mirror_stale: Vec<crate::mirror::MirrorGap>,
    #[serde(default)]
    pub reading_estimated: Vec<crate::mirror::MirrorGap>,
    #[serde(default)]
    pub build_reading_mismatch: Vec<crate::mirror::MirrorGap>,
}

#[derive(Clone, Debug, Serialize, Deserialize, Default)]
pub struct GapSummary {
    pub checked: Vec<String>,
    pub total: usize,
    #[serde(default)]
    pub kinds: BTreeMap<String, usize>,
    #[serde(default)]
    pub unchecked_kinds: Vec<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct CheckResult {
    pub repo: String,
    pub unit: String,
    pub profile: String,
    pub gaps: GapSummary,
    pub files: CheckFiles,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct UnassignedDetails {
    pub total: usize,
    pub not_in_any_project: Vec<String>,
    pub excluded_everywhere: Vec<String>,
    pub complete: bool,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct PatternGapSummary {
    pub unit: String,
    pub profile: String,
    pub total: usize,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct RepoCheckResult {
    pub repo: String,
    pub unassigned: UnassignedDetails,
    pub patterns: Vec<PatternGapSummary>,
}

#[derive(Clone, Debug)]
pub struct Analysis {
    pub analysed: usize,
    pub inside: usize,
    pub registered: usize,
    pub other: usize,
    pub translation_units: usize,
    pub headers: usize,
    pub matched: usize,
    pub stale: usize,
    pub unindexed: usize,
    pub too_long: usize,
    pub had_errors: usize,
    pub had_error_paths: Vec<String>,
    pub analysed_paths: Vec<String>,
    pub digest_mode: &'static str,
    pub version: Option<u32>,
    /// Shards that could not be read; their files count as unindexed.
    pub unreadable_shards: usize,
    pub stale_files: Vec<StaleFile>,
    pub unindexed_files: Vec<String>,
    pub unsavable_files: Vec<String>,
}

pub fn parse_shard(bytes: &[u8]) -> Result<Shard> {
    ensure!(bytes.len() >= 12, "truncated RIFF header");
    ensure!(&bytes[..4] == b"RIFF", "not a RIFF file");
    let size = u32_at(bytes, 4)? as usize;
    let total = size
        .checked_add(8)
        .context("RIFF size overflows address space")?;
    ensure!(total <= bytes.len(), "truncated RIFF body");
    ensure!(
        total >= 12 && &bytes[8..12] == b"CdIx",
        "not a clangd index"
    );

    let mut offset = 12;
    let mut version = None;
    let mut strings = None;
    let mut sources_bytes = None;
    while offset < total {
        ensure!(offset + 8 <= total, "truncated RIFF chunk header");
        let id = &bytes[offset..offset + 4];
        let length = u32_at(bytes, offset + 4)? as usize;
        let start = offset + 8;
        let end = start
            .checked_add(length)
            .context("RIFF chunk size overflows address space")?;
        ensure!(end <= total, "truncated RIFF chunk body");
        match id {
            b"meta" => {
                ensure!(length >= 4, "invalid meta chunk");
                version = Some(u32_at(bytes, start)?);
            }
            b"stri" => strings = Some(parse_strings(&bytes[start..end])?),
            b"srcs" => sources_bytes = Some(&bytes[start..end]),
            _ => {}
        }
        offset = end + (length & 1);
        ensure!(offset <= total, "truncated RIFF chunk padding");
    }
    ensure!(version.is_some(), "missing meta chunk");
    ensure!(strings.is_some(), "missing stri chunk");
    ensure!(sources_bytes.is_some(), "missing srcs chunk");
    let strings = strings.expect("checked");
    let sources = parse_sources(sources_bytes.expect("checked"), &strings)?;
    Ok(Shard {
        version: version.expect("checked"),
        sources,
    })
}

fn parse_strings(bytes: &[u8]) -> Result<Vec<String>> {
    ensure!(bytes.len() >= 4, "truncated stri chunk");
    let uncompressed_size = u32_at(bytes, 0)? as usize;
    let decoded: Vec<u8> = if uncompressed_size == 0 {
        bytes[4..].to_vec()
    } else {
        let decoded = decompress_to_vec_zlib(&bytes[4..])
            .map_err(|_| anyhow::anyhow!("invalid zlib stri"))?;
        ensure!(
            decoded.len() == uncompressed_size,
            "stri uncompressed size mismatch"
        );
        decoded
    };
    let mut strings = Vec::new();
    let mut start = 0;
    for (index, byte) in decoded.iter().enumerate() {
        if *byte == 0 {
            strings.push(
                String::from_utf8(decoded[start..index].to_vec())
                    .context("stri contains invalid UTF-8")?,
            );
            start = index + 1;
        }
    }
    ensure!(start == decoded.len(), "stri is not NUL terminated");
    Ok(strings)
}

fn parse_sources(bytes: &[u8], strings: &[String]) -> Result<Vec<Source>> {
    let mut offset = 0;
    let mut sources = Vec::new();
    while offset < bytes.len() {
        let flags = bytes[offset];
        offset += 1;
        let uri_index = varint(bytes, &mut offset)? as usize;
        ensure!(offset + 8 <= bytes.len(), "truncated source digest");
        let mut digest = [0; 8];
        digest.copy_from_slice(&bytes[offset..offset + 8]);
        offset += 8;
        let count = varint(bytes, &mut offset)?;
        let mut includes = Vec::new();
        for _ in 0..count {
            let index = varint(bytes, &mut offset)? as usize;
            includes.push(
                strings
                    .get(index)
                    .context("source URI string index out of range")?
                    .clone(),
            );
        }
        sources.push(Source {
            flags,
            uri: strings
                .get(uri_index)
                .context("source URI string index out of range")?
                .clone(),
            digest,
            includes,
        });
    }
    Ok(sources)
}

fn varint(bytes: &[u8], offset: &mut usize) -> Result<u64> {
    let mut value = 0u64;
    let mut shift = 0;
    loop {
        ensure!(*offset < bytes.len(), "truncated varint");
        let byte = bytes[*offset];
        *offset += 1;
        value |= u64::from(byte & 0x7f) << shift;
        if byte & 0x80 == 0 {
            return Ok(value);
        }
        shift += 7;
        ensure!(shift < 64, "varint overflows u64");
    }
}

fn u32_at(bytes: &[u8], offset: usize) -> Result<u32> {
    ensure!(offset + 4 <= bytes.len(), "truncated u32");
    Ok(u32::from_le_bytes(
        bytes[offset..offset + 4].try_into().expect("checked"),
    ))
}

pub fn analyse(
    database: &Path,
    cache_dir: &Path,
    repo: &Path,
    translation_units: &[PathBuf],
    classify: impl Fn(&Path) -> String,
    mirror_pairs: &[(PathBuf, PathBuf)],
) -> Result<Option<Analysis>> {
    let folder = database.parent().context("database has no parent")?;
    let index_dir = folder.join(".cache/clangd/index");
    let (mut shards, unreadable_shards) = read_shards(&index_dir, cache_dir)?;
    if shards.is_empty() {
        return Ok(None);
    }
    // An index of the mirror names mirror paths: the layers speak of the originals, and a file's
    // digest is of what clangd read (its mirror, where there is one).
    let paths = MirrorPaths(mirror_pairs);
    if !mirror_pairs.is_empty() {
        for shard in &mut shards {
            shard.path = paths.original(&shard.path);
            for include in &mut shard.includes {
                *include = paths.original(include);
            }
        }
    }

    let mut by_path: HashMap<String, IndexedFile> = HashMap::new();
    let mut versions = BTreeMap::new();
    for shard in &shards {
        *versions.entry(shard.version).or_insert(0usize) += 1;
        by_path
            .entry(path_key(&shard.path))
            .or_insert_with(|| shard.clone());
    }
    let version = versions
        .into_iter()
        .max_by_key(|(version, count)| (*count, *version))
        .map(|(version, _)| version);
    let digest_mode = if version == Some(XXH3_VERSION) {
        "xxh3"
    } else {
        "mtime"
    };

    let tu_keys: HashSet<_> = translation_units
        .iter()
        .filter(|path| path.is_file())
        .map(|path| path_key(path))
        .collect();
    let missing_tu_keys: HashSet<_> = translation_units
        .iter()
        .filter(|path| !path.is_file())
        .map(|path| path_key(path))
        .collect();
    let repo_key = path_key(repo);
    let is_inside = |path: &Path| {
        let key = path_key(path);
        key == repo_key
            || key.starts_with(&format!("{repo_key}\\"))
            || key.starts_with(&format!("{repo_key}/"))
    };
    let mut reachable = translation_units
        .iter()
        .filter(|path| {
            if !path.is_file() {
                return false;
            }
            if is_inside(path) {
                return true;
            }
            let kind = classify(path);
            kind != "toolchain" && kind != "sdk"
        })
        .cloned()
        .map(|path| (path_key(&path), path))
        .collect::<BTreeMap<_, _>>();
    let mut queue: Vec<String> = reachable.keys().cloned().collect();
    let mut visited = HashSet::new();
    while let Some(key) = queue.pop() {
        if !visited.insert(key.clone()) {
            continue;
        }
        let Some(file) = by_path.get(&key) else {
            continue;
        };
        for include in &file.includes {
            if missing_tu_keys.contains(&path_key(include)) {
                continue;
            }
            if !is_inside(include) {
                let kind = classify(include);
                if kind == "toolchain" || kind == "sdk" {
                    continue;
                }
            }
            let include_key = path_key(include);
            if reachable
                .insert(include_key.clone(), include.clone())
                .is_none()
            {
                queue.push(include_key);
            }
        }
    }

    let mut digest_cache = load_digest_cache(cache_dir);
    let mut digest_dirty = false;
    let mut stale_files = Vec::new();
    let mut unindexed_files = Vec::new();
    let mut unsavable_files = Vec::new();
    let mut matched = 0;
    let mut stale = 0;
    let mut unindexed = 0;
    let mut too_long = 0;
    let mut had_errors = 0;
    let mut had_error_paths = Vec::new();
    let mut inside = 0;
    let mut registered = 0;
    let mut other = 0;
    let mut translation_unit_count = 0;
    for (key, path) in &reachable {
        let location = if is_inside(path) {
            "inside".to_string()
        } else {
            classify(path)
        };
        match location.as_str() {
            "inside" => inside += 1,
            "registered" => registered += 1,
            _ => other += 1,
        }
        if tu_keys.contains(key) {
            translation_unit_count += 1;
            if by_path.get(key).is_some_and(|file| file.flags & 2 != 0) {
                had_errors += 1;
                had_error_paths.push(display_path(path));
            }
        }
        let Some(indexed) = by_path.get(key) else {
            if file_name_utf16_len(path).is_some_and(|length| length >= 235) {
                too_long += 1;
                unsavable_files.push(display_path(path));
            } else {
                unindexed += 1;
                unindexed_files.push(display_path(path));
            }
            continue;
        };
        // A file that cannot be read now (in use, no permission) is not known to match: stale.
        // A removed original is missing even while its mirror is still there.
        let read = paths.read_from(path);
        let metadata = fs::metadata(path).and_then(|metadata| {
            if read.as_path() == path.as_path() {
                Ok(metadata)
            } else {
                fs::metadata(&read)
            }
        });
        let (is_match, reason) = match metadata {
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => (false, Some("missing")),
            Err(_) => (false, Some("unreadable")),
            Ok(metadata) => {
                if indexed.version == XXH3_VERSION {
                    match cached_file_digest(&read, &metadata, &mut digest_cache, &mut digest_dirty)
                    {
                        Ok(digest) => (digest == indexed.digest, Some("changed")),
                        Err(_) => (false, Some("unreadable")),
                    }
                } else {
                    match metadata.modified() {
                        Ok(time) => (
                            modified_ns(&time) <= indexed.shard_modified_ns,
                            Some("changed"),
                        ),
                        Err(_) => (false, Some("unreadable")),
                    }
                }
            }
        };
        if is_match {
            matched += 1;
        } else {
            stale += 1;
            stale_files.push(StaleFile {
                path: display_path(path),
                reason: reason.expect("stale reason").to_string(),
            });
        }
    }
    // A database translation unit the index holds but the disk no longer has (deleted, or a
    // generated file cleaned away) leaves its symbols in clangd's answers: stale, missing. One
    // the index never held (generated, not built yet) is the DB layer's.
    for path in translation_units {
        if !path.is_file() && by_path.contains_key(&path_key(path)) {
            stale += 1;
            stale_files.push(StaleFile {
                path: display_path(path),
                reason: "missing".to_string(),
            });
        }
    }
    if digest_dirty {
        let _cache_lock = DIGEST_CACHE_LOCK.lock().expect("digest cache lock");
        let mut merged = load_digest_cache(cache_dir);
        merged.files.extend(digest_cache.files);
        merged.format_version = FORMAT_VERSION;
        write_json_atomic_if_changed(&cache_dir.join("index-digests.json"), &merged)?;
    }
    stale_files.sort_by(|a, b| a.path.cmp(&b.path));
    unindexed_files.sort_unstable();
    unsavable_files.sort_unstable();
    had_error_paths.sort_unstable();
    let mut analysed_paths = reachable
        .values()
        .map(|path| display_path(path))
        .collect::<Vec<_>>();
    analysed_paths.sort_unstable();
    Ok(Some(Analysis {
        analysed: analysed_paths.len(),
        inside,
        registered,
        other,
        translation_units: translation_unit_count,
        headers: reachable.len() - translation_unit_count,
        matched,
        stale,
        unindexed,
        too_long,
        had_errors,
        had_error_paths,
        analysed_paths,
        digest_mode,
        version,
        unreadable_shards,
        stale_files,
        unindexed_files,
        unsavable_files,
    }))
}

/// (mirror, original) folder pairs, longest mirror first.
struct MirrorPaths<'a>(&'a [(PathBuf, PathBuf)]);

impl MirrorPaths<'_> {
    fn original(&self, path: &Path) -> PathBuf {
        for (mirror, source) in self.0 {
            if let Ok(rest) = strip_folder(path, mirror) {
                return source.join(rest);
            }
        }
        path.to_path_buf()
    }

    /// The file clangd read for an original: its mirror when it has one.
    fn read_from(&self, original: &Path) -> PathBuf {
        for (mirror, source) in self.0 {
            if let Ok(rest) = strip_folder(original, source) {
                let at = mirror.join(rest);
                if at.is_file() {
                    return at;
                }
            }
        }
        original.to_path_buf()
    }
}

/// `path` relative to `folder`, comparing as Windows does (case and separators).
fn strip_folder(path: &Path, folder: &Path) -> std::result::Result<PathBuf, ()> {
    let key = path_key(path);
    let folder_key = path_key(folder);
    if key == folder_key {
        return Ok(PathBuf::new());
    }
    let under = key.len() > folder_key.len()
        && key.starts_with(&folder_key)
        && matches!(key.as_bytes()[folder_key.len()], b'\\' | b'/');
    if !under {
        return Err(());
    }
    // The rest of the path as written (the key is lower-cased): skip the folder's components.
    let shown = PathBuf::from(display_path(path));
    let depth = PathBuf::from(display_path(folder)).components().count();
    Ok(shown.components().skip(depth).collect())
}

/// The shards of one index folder and the number that could not be read (skipped, not fatal).
fn read_shards(index_dir: &Path, cache_dir: &Path) -> Result<(Vec<IndexedFile>, usize)> {
    if !index_dir.exists() {
        return Ok((Vec::new(), 0));
    }
    // One cache file per index folder: patterns of a repository share cache_dir.
    let folder_hash = Sha256::digest(display_path(index_dir).to_lowercase().as_bytes());
    let cache_path = cache_dir.join(format!(
        "index-shards-{}.json",
        folder_hash[..6]
            .iter()
            .map(|byte| format!("{byte:02x}"))
            .collect::<String>()
    ));
    let mut cache: ShardCache = if cache_path.exists() {
        read_json(&cache_path).unwrap_or_default()
    } else {
        ShardCache::default()
    };
    let mut paths = Vec::new();
    for entry in fs::read_dir(index_dir)? {
        let entry = entry?;
        if entry.file_type()?.is_file()
            && entry
                .path()
                .extension()
                .and_then(|value| value.to_str())
                .is_some_and(|extension| extension.eq_ignore_ascii_case("idx"))
        {
            paths.push(entry.path());
        }
    }
    paths.sort();
    let mut next = BTreeMap::new();
    let mut dirty = cache.format_version != CACHE_VERSION;
    let mut unreadable = 0;
    for path in paths {
        // clangd replaces shards while it indexes; a shard that vanished or cannot be read is
        // skipped (its file counts as unindexed) instead of failing the whole status.
        let Ok(metadata) = fs::metadata(&path) else {
            unreadable += 1;
            continue;
        };
        let modified = metadata
            .modified()
            .map(|time| modified_ns(&time))
            .unwrap_or(0);
        let key = display_path(&path);
        if let Some(cached) = cache.files.get(&key)
            && cached.size == metadata.len()
            && cached.modified_ns == modified
        {
            next.insert(key, cached.clone());
            continue;
        }
        let Some(own) = fs::read(&path)
            .ok()
            .and_then(|bytes| own_file(&bytes, modified).ok())
        else {
            unreadable += 1;
            continue;
        };
        next.insert(
            key,
            CachedShard {
                size: metadata.len(),
                modified_ns: modified,
                file: own,
            },
        );
        dirty = true;
    }
    dirty |= next.len() != cache.files.len();
    if dirty {
        cache.format_version = CACHE_VERSION;
        cache.files = next.clone();
        write_json_atomic_if_changed(&cache_path, &cache)?;
    }
    Ok((
        next.into_values().map(|cached| cached.file).collect(),
        unreadable,
    ))
}

/// The shard's own file: the one source whose digest is set (included files have a zero digest).
fn own_file(bytes: &[u8], shard_modified_ns: u128) -> Result<IndexedFile> {
    let parsed = parse_shard(bytes)?;
    let source = parsed
        .sources
        .iter()
        .find(|source| source.digest != [0; 8])
        .context("clangd shard has no hashed source")?;
    Ok(IndexedFile {
        path: file_uri_path(&source.uri)?,
        flags: source.flags,
        digest: source.digest,
        includes: source
            .includes
            .iter()
            .map(|uri| file_uri_path(uri))
            .collect::<Result<Vec<_>>>()?,
        version: parsed.version,
        shard_modified_ns,
    })
}

fn load_digest_cache(cache_dir: &Path) -> DigestCache {
    let path = cache_dir.join("index-digests.json");
    if path.exists() {
        read_json(&path).unwrap_or_default()
    } else {
        DigestCache::default()
    }
}

fn cached_file_digest(
    path: &Path,
    metadata: &fs::Metadata,
    cache: &mut DigestCache,
    dirty: &mut bool,
) -> Result<[u8; 8]> {
    let modified = modified_ns(&metadata.modified()?);
    let key = display_path(path);
    if let Some(cached) = cache.files.get(&key)
        && cached.size == metadata.len()
        && cached.modified_ns == modified
    {
        return Ok(cached.digest);
    }
    let bytes = fs::read(path).with_context(|| format!("cannot read {}", path.display()))?;
    let digest = XxHash3_64::oneshot(&bytes).to_le_bytes();
    cache.files.insert(
        key,
        CachedDigest {
            size: metadata.len(),
            modified_ns: modified,
            digest,
        },
    );
    *dirty = true;
    Ok(digest)
}

pub fn file_uri_path(uri: &str) -> Result<PathBuf> {
    let decoded = percent_decode_str(uri).decode_utf8()?;
    let path = if let Some(path) = decoded.strip_prefix("file:///") {
        path.to_string()
    } else if let Some(path) = decoded.strip_prefix("file://localhost/") {
        path.to_string()
    } else if let Some(network) = decoded.strip_prefix("file://") {
        let (authority, rest) = network
            .split_once('/')
            .context("invalid UNC file URI path")?;
        ensure!(
            !authority.is_empty() && !rest.is_empty(),
            "invalid UNC file URI"
        );
        format!(r"\\{authority}\{rest}")
    } else {
        bail!("unsupported non-file URI {uri}");
    };
    Ok(PathBuf::from(path.replace('/', "\\")))
}

fn file_name_utf16_len(path: &Path) -> Option<usize> {
    path.file_name()
        .and_then(|name| name.to_str())
        .map(|name| name.encode_utf16().count())
}

fn modified_ns(time: &SystemTime) -> u128 {
    time.duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_nanos()
}

pub fn gaps(
    database_exists: bool,
    database_entries: usize,
    index_exists: bool,
    analysis: Option<&Analysis>,
    index_stale: bool,
) -> GapSummary {
    if !database_exists || database_entries == 0 {
        return GapSummary {
            checked: vec!["db".to_string()],
            total: 1,
            kinds: BTreeMap::from([("db_missing".to_string(), 1)]),
            unchecked_kinds: vec!["db_build_drift".to_string(), "parse_errors".to_string()],
        };
    }
    if !index_exists {
        return GapSummary {
            checked: vec!["db".to_string()],
            total: 0,
            kinds: BTreeMap::new(),
            unchecked_kinds: vec!["db_build_drift".to_string(), "parse_errors".to_string()],
        };
    }
    let Some(analysis) = analysis else {
        // Shards exist but none could be read: the index cannot be confirmed.
        return GapSummary {
            checked: vec!["db".to_string(), "index".to_string()],
            total: 1,
            kinds: BTreeMap::from([("index_unreadable".to_string(), 1)]),
            unchecked_kinds: vec!["db_build_drift".to_string()],
        };
    };
    let kinds = BTreeMap::from([
        ("index_stale".to_string(), analysis.stale),
        ("unindexed".to_string(), analysis.unindexed),
        ("index_unsavable".to_string(), analysis.too_long),
        ("index_old_database".to_string(), usize::from(index_stale)),
    ]);
    GapSummary {
        checked: vec!["db".to_string(), "index".to_string()],
        total: kinds.values().sum(),
        kinds,
        unchecked_kinds: vec!["db_build_drift".to_string()],
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;
    use tempfile::tempdir;

    fn chunk(id: &[u8; 4], body: &[u8]) -> Vec<u8> {
        let mut out = id.to_vec();
        out.extend(u32::try_from(body.len()).unwrap().to_le_bytes());
        out.extend(body);
        if body.len() & 1 != 0 {
            out.push(0);
        }
        out
    }

    fn shard_body(version: u32, stri: &[u8], srcs: &[u8]) -> Vec<u8> {
        let mut chunks = chunk(b"junk", b"x");
        chunks.extend(chunk(b"meta", &version.to_le_bytes()));
        chunks.extend(chunk(b"stri", stri));
        chunks.extend(chunk(b"srcs", srcs));
        let mut riff = b"RIFF".to_vec();
        riff.extend(u32::try_from(chunks.len() + 4).unwrap().to_le_bytes());
        riff.extend(b"CdIx");
        riff.extend(chunks);
        riff
    }

    fn plain_strings(values: &[&str]) -> Vec<u8> {
        let body = values
            .iter()
            .flat_map(|value| value.bytes().chain([0]))
            .collect::<Vec<_>>();
        [0u32.to_le_bytes().as_slice(), body.as_slice()].concat()
    }

    fn file_uri(path: &Path) -> String {
        format!("file:///{}", display_path(path).replace('\\', "/"))
    }

    fn put_varint(mut value: usize, bytes: &mut Vec<u8>) {
        while value >= 0x80 {
            bytes.push((value as u8 & 0x7f) | 0x80);
            value >>= 7;
        }
        bytes.push(value as u8);
    }

    fn write_shard(index_dir: &Path, path: &Path, flags: u8, includes: &[PathBuf], version: u32) {
        let own = file_uri(path);
        let included = includes
            .iter()
            .map(|path| file_uri(path))
            .collect::<Vec<_>>();
        let strings = std::iter::once(&own)
            .chain(included.iter())
            .cloned()
            .collect::<Vec<_>>();
        let stri = plain_strings(&strings.iter().map(String::as_str).collect::<Vec<_>>());
        let mut srcs = vec![flags];
        put_varint(0, &mut srcs);
        let digest = XxHash3_64::oneshot(&fs::read(path).unwrap()).to_le_bytes();
        srcs.extend(digest);
        put_varint(included.len(), &mut srcs);
        for index in 1..=included.len() {
            put_varint(index, &mut srcs);
        }
        let bytes = shard_body(version, &stri, &srcs);
        let name = path.file_name().unwrap().to_string_lossy();
        fs::create_dir_all(index_dir).unwrap();
        fs::write(
            index_dir.join(format!("{name}.0000000000000000.idx")),
            bytes,
        )
        .unwrap();
    }

    #[test]
    fn parses_plain_and_zlib_shards_and_skips_unknown_chunks() {
        let srcs = [1, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0];
        let plain = shard_body(20, &plain_strings(&["file:///C:/main.cpp"]), &srcs);
        assert_eq!(parse_shard(&plain).unwrap().version, 20);

        let raw = b"file:///C:/main.cpp\0";
        let compressed = miniz_oxide::deflate::compress_to_vec_zlib(raw, 6);
        let stri = [
            (raw.len() as u32).to_le_bytes().as_slice(),
            compressed.as_slice(),
        ]
        .concat();
        let compressed = shard_body(19, &stri, &srcs);
        let shard = parse_shard(&compressed).unwrap();
        assert_eq!(shard.version, 19);
        assert_eq!(shard.sources.len(), 1);
    }

    #[test]
    fn rejects_broken_riff_and_kind() {
        assert!(parse_shard(b"nope").is_err());
        let mut valid = shard_body(20, &plain_strings(&[]), &[]);
        valid[8..12].copy_from_slice(b"nope");
        assert!(parse_shard(&valid).is_err());
    }

    #[test]
    fn xxh3_known_empty_value() {
        assert_eq!(XxHash3_64::oneshot(b""), 0x2D06800538D394C2);
    }

    #[test]
    fn decodes_drive_and_unc_file_uris() {
        assert_eq!(
            file_uri_path("file:///C:/Users/a%20b/main.cpp").unwrap(),
            PathBuf::from(r"C:\Users\a b\main.cpp")
        );
        assert_eq!(
            file_uri_path("file://server/share/main.cpp").unwrap(),
            PathBuf::from(r"\\server\share\main.cpp")
        );
    }

    #[test]
    fn unreadable_shards_are_skipped_not_fatal() {
        let temp = tempdir().unwrap();
        let repo = temp.path().join("repo");
        let cache = temp.path().join("cache");
        let index_dir = temp.path().join("db/.cache/clangd/index");
        fs::create_dir_all(&repo).unwrap();
        fs::create_dir_all(&cache).unwrap();
        let main = repo.join("main.cpp");
        let other = repo.join("other.cpp");
        fs::write(&main, b"main").unwrap();
        fs::write(&other, b"other").unwrap();
        write_shard(&index_dir, &main, 1, &[], 20);
        fs::write(
            index_dir.join("other.cpp.0000000000000001.idx"),
            b"RIFF broken",
        )
        .unwrap();
        let analysis = analyse(
            &temp.path().join("db/compile_commands.json"),
            &cache,
            &repo,
            &[main.clone(), other.clone()],
            |_| "other".to_string(),
            &[],
        )
        .unwrap()
        .unwrap();
        assert_eq!(analysis.unreadable_shards, 1);
        assert_eq!(analysis.matched, 1);
        assert_eq!(analysis.unindexed_files, [display_path(&other)]);
    }

    #[test]
    fn gap_shapes_cover_db_and_index_presence() {
        assert_eq!(gaps(false, 0, false, None, false).kinds["db_missing"], 1);
        let empty = gaps(true, 0, false, None, false);
        assert_eq!(empty.checked, ["db"]);
        assert_eq!(empty.total, 1);
        assert_eq!(empty.kinds["db_missing"], 1);
        assert_eq!(gaps(true, 1, false, None, false).checked, ["db"]);
        assert_eq!(
            gaps(true, 1, true, None, false).kinds["index_unreadable"],
            1
        );
        let analysis = Analysis {
            stale: 2,
            unindexed: 3,
            too_long: 1,
            ..empty_analysis()
        };
        let gaps = gaps(true, 1, true, Some(&analysis), true);
        assert_eq!(gaps.total, 7);
        assert_eq!(gaps.kinds["index_old_database"], 1);
    }

    #[test]
    fn follows_includes_and_classifies_files_and_misses() {
        let temp = tempdir().unwrap();
        let repo = temp.path().join("repo");
        let registered = temp.path().join("registered");
        let toolchain = temp.path().join("toolchain");
        let cache = temp.path().join("cache");
        let index_dir = temp.path().join("db/.cache/clangd/index");
        fs::create_dir_all(&repo).unwrap();
        fs::create_dir_all(&registered).unwrap();
        fs::create_dir_all(&toolchain).unwrap();
        fs::create_dir_all(&cache).unwrap();
        let main = repo.join("main.cpp");
        let header = repo.join("one.h");
        let child = repo.join("two.h");
        let registered_header = registered.join("other.h");
        let toolchain_header = toolchain.join("system.h");
        let missing = repo.join(format!("{}.h", "a".repeat(233)));
        let unindexed = repo.join("unindexed.h");
        for path in [
            &main,
            &header,
            &child,
            &registered_header,
            &toolchain_header,
            &missing,
            &unindexed,
        ] {
            fs::write(path, path.file_name().unwrap().as_encoded_bytes()).unwrap();
        }
        write_shard(
            &index_dir,
            &main,
            1,
            &[
                header.clone(),
                registered_header.clone(),
                toolchain_header.clone(),
            ],
            20,
        );
        write_shard(
            &index_dir,
            &header,
            0,
            &[child.clone(), missing.clone(), unindexed.clone()],
            20,
        );
        write_shard(&index_dir, &child, 0, &[], 20);
        write_shard(&index_dir, &registered_header, 0, &[], 20);
        let database = temp.path().join("db/compile_commands.json");
        let analysis = analyse(
            &database,
            &cache,
            &repo,
            std::slice::from_ref(&main),
            |path| {
                if path.starts_with(&registered) {
                    "registered"
                } else if path.starts_with(&toolchain) {
                    "toolchain"
                } else {
                    "other"
                }
                .to_string()
            },
            &[],
        )
        .unwrap()
        .unwrap();
        assert_eq!(analysis.analysed, 6);
        assert_eq!(analysis.inside, 5);
        assert_eq!(analysis.registered, 1);
        assert_eq!(analysis.translation_units, 1);
        assert_eq!(analysis.headers, 5);
        assert_eq!(analysis.matched, 4);
        assert_eq!(analysis.too_long, 1);
        assert_eq!(analysis.unindexed, 1);
    }

    #[test]
    fn missing_translation_units_are_not_part_of_the_index_set() {
        let temp = tempdir().unwrap();
        let repo = temp.path().join("repo");
        let cache = temp.path().join("cache");
        fs::create_dir_all(&repo).unwrap();
        fs::create_dir_all(&cache).unwrap();
        let generated = repo.join("generated.cpp");
        let analysis = analyse(
            &temp.path().join("db/compile_commands.json"),
            &cache,
            &repo,
            &[generated],
            |_| "other".to_string(),
            &[],
        );
        assert!(analysis.unwrap().is_none());
    }

    #[test]
    fn content_changes_invalidate_digest_cache_and_restore() {
        let temp = tempdir().unwrap();
        let repo = temp.path().join("repo");
        let cache = temp.path().join("cache");
        let database = temp.path().join("db/compile_commands.json");
        let index_dir = temp.path().join("db/.cache/clangd/index");
        fs::create_dir_all(&repo).unwrap();
        fs::create_dir_all(&cache).unwrap();
        let main = repo.join("main.cpp");
        fs::write(&main, b"one\n").unwrap();
        write_shard(&index_dir, &main, 1, &[], 20);
        let scan = || {
            analyse(
                &database,
                &cache,
                &repo,
                std::slice::from_ref(&main),
                |_| "other".to_string(),
                &[],
            )
            .unwrap()
            .unwrap()
        };
        assert_eq!(scan().matched, 1);
        fs::write(&main, b"changed\n").unwrap();
        let changed = scan();
        assert_eq!(changed.stale, 1);
        assert_eq!(changed.stale_files[0].reason, "changed");
        fs::write(&main, b"one\n").unwrap();
        assert_eq!(scan().matched, 1);
        fs::remove_file(&main).unwrap();
        let missing = scan();
        // Indexed before and gone now: stale (missing), outside the analysed files.
        assert_eq!(missing.analysed, 0);
        assert_eq!(missing.stale, 1);
        assert_eq!(missing.stale_files[0].reason, "missing");
    }

    #[test]
    fn old_versions_compare_mtime() {
        let temp = tempdir().unwrap();
        let repo = temp.path().join("repo");
        let cache = temp.path().join("cache");
        let index_dir = temp.path().join("db/.cache/clangd/index");
        fs::create_dir_all(&repo).unwrap();
        fs::create_dir_all(&cache).unwrap();
        let main = repo.join("main.cpp");
        fs::write(&main, b"main").unwrap();
        write_shard(&index_dir, &main, 1, &[], 19);
        let analysis = analyse(
            &temp.path().join("db/compile_commands.json"),
            &cache,
            &repo,
            std::slice::from_ref(&main),
            |_| "other".to_string(),
            &[],
        )
        .unwrap()
        .unwrap();
        assert_eq!(analysis.digest_mode, "mtime");
        assert_eq!(analysis.matched, 1);
        let mut file = fs::OpenOptions::new().append(true).open(main).unwrap();
        file.write_all(b"x").unwrap();
    }

    fn empty_analysis() -> Analysis {
        Analysis {
            analysed: 0,
            inside: 0,
            registered: 0,
            other: 0,
            translation_units: 0,
            headers: 0,
            matched: 0,
            stale: 0,
            unindexed: 0,
            too_long: 0,
            had_errors: 0,
            had_error_paths: Vec::new(),
            analysed_paths: Vec::new(),
            digest_mode: "xxh3",
            version: Some(20),
            unreadable_shards: 0,
            stale_files: Vec::new(),
            unindexed_files: Vec::new(),
            unsavable_files: Vec::new(),
        }
    }
}
