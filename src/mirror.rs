use crate::model::FORMAT_VERSION;
use crate::process::command;
use crate::storage::{absolute, display_path, path_key, read_json, write_json_atomic_if_changed};
use anyhow::{Context, Result, bail};
use chrono::{DateTime, Local};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "kebab-case")]
pub enum Encoding {
    Ascii,
    Utf8,
    Utf8Bom,
    Utf16,
    Other,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct EncodingInfo {
    pub encoding: Encoding,
    pub size: u64,
    pub modified_ns: u128,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct EncodingCacheEntry {
    pub path: String,
    pub info: EncodingInfo,
}

#[derive(Clone, Debug, Serialize, Deserialize, Default)]
pub struct EncodingCache {
    pub format_version: u32,
    #[serde(default)]
    pub files: Vec<EncodingCacheEntry>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct MixencProblem {
    pub kind: String,
    #[serde(default)]
    pub detail: Option<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct MixencFile {
    pub path: String,
    #[serde(default)]
    pub repo: Option<String>,
    #[serde(default)]
    pub external: bool,
    pub judged: String,
    #[serde(default)]
    pub read_as: Option<String>,
    /// The reading mixenc estimated for a file ambiguous between CP932 and EUC-JP (mixenc stage 7).
    #[serde(default)]
    pub guess: Option<String>,
    #[serde(default)]
    pub mirrored: bool,
    #[serde(default)]
    pub problem: Option<MixencProblem>,
    #[serde(default)]
    pub readonly: bool,
    #[serde(default)]
    pub major: Option<String>,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct MixencFiles {
    #[serde(default)]
    pub files: Vec<MixencFile>,
    #[serde(default)]
    pub roots: Vec<String>,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct MirrorSummary {
    pub needed: bool,
    pub config: Option<String>,
    pub synced_at: Option<String>,
    pub files: usize,
    pub mirrored: usize,
    pub binary: usize,
    pub undecided: usize,
    pub skipped: usize,
    pub failed: usize,
    pub estimated: usize,
    pub stale: usize,
    pub not_listed: usize,
    pub non_utf8: usize,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct MirrorGap {
    pub path: String,
    pub reason: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub msvc: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub clangd: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub translation_unit: Option<String>,
    /// mixenc's own words on it (which readings fit an override; who holds a file in use).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub detail: Option<String>,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct MirrorGaps {
    pub mirror_missing: Vec<MirrorGap>,
    pub mirror_stale: Vec<MirrorGap>,
    pub reading_estimated: Vec<MirrorGap>,
    pub build_reading_mismatch: Vec<MirrorGap>,
}

/// One file the mirror summary counts as not mirrored, estimated or stale (`kind` is the count it
/// is in: `undecided`, `failed`, `estimated`, `stale`, `not_listed` or `skipped`).
#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq, Eq)]
pub struct MirrorEntry {
    pub path: String,
    pub kind: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub judged: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub read_as: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub guess: Option<String>,
    /// mixenc's problem (`undecided`, `override-mismatch`, `in_use`, ...).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub problem: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub detail: Option<String>,
}

#[derive(Clone, Debug, Default)]
pub struct RepoMirror {
    pub summary: MirrorSummary,
    /// The files behind the summary's counts but `mirrored` and `binary`.
    pub listing: Vec<MirrorEntry>,
    pub files: MixencFiles,
    pub mirror_root: Option<PathBuf>,
    encodings: BTreeMap<String, Encoding>,
}

#[derive(Clone, Debug, Serialize)]
struct MixencConfig<'a> {
    format_version: u32,
    mirror: String,
    repos: Vec<MixencRepo<'a>>,
}

#[derive(Clone, Debug, Serialize)]
struct MixencRepo<'a> {
    path: &'a str,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
struct FilesCache {
    key: String,
    files: MixencFiles,
    mirror_root: Option<String>,
    synced_at: Option<String>,
}

pub fn mixenc_executable() -> PathBuf {
    if let Some(path) = std::env::var_os("REPOPROBE_MIXENC") {
        return PathBuf::from(path);
    }
    if let Ok(exe) = std::env::current_exe()
        && let Some(path) = exe.parent().map(|p| p.join("mixenc.exe"))
        && path.is_file()
    {
        return path;
    }
    PathBuf::from("mixenc")
}

/// Where the last status left the files behind a repository's mirror counts.
pub fn listing_path(root: &Path, id: &str) -> PathBuf {
    root.join("repos").join(id).join("mirror-files.json")
}

pub fn config_path(root: &Path, id: &str) -> PathBuf {
    root.join("settings").join(format!("{id}.mixenc.json"))
}

pub fn create_mixenc_config(root: &Path, id: &str, repo: &Path) -> Result<(PathBuf, bool)> {
    let path = config_path(root, id);
    if path.exists() {
        return Ok((path, false));
    }
    let repo_path = display_path(&absolute(repo)?);
    let mirror = display_path(&absolute(&root.join("repos").join(id).join("mirror"))?);
    let value = MixencConfig {
        format_version: 1,
        mirror,
        repos: vec![MixencRepo { path: &repo_path }],
    };
    write_json_atomic_if_changed(&path, &value)?;
    Ok((path, true))
}

pub fn classify_bytes(bytes: &[u8]) -> Encoding {
    if bytes.starts_with(&[0xef, 0xbb, 0xbf]) {
        return if std::str::from_utf8(&bytes[3..]).is_ok() {
            Encoding::Utf8Bom
        } else {
            Encoding::Other
        };
    }
    if bytes.starts_with(&[0xff, 0xfe]) || bytes.starts_with(&[0xfe, 0xff]) {
        return Encoding::Utf16;
    }
    if looks_like_utf16(bytes) {
        return Encoding::Utf16;
    }
    match std::str::from_utf8(bytes) {
        Ok(_) if bytes.is_ascii() => Encoding::Ascii,
        Ok(_) => Encoding::Utf8,
        Err(_) => Encoding::Other,
    }
}

fn looks_like_utf16(bytes: &[u8]) -> bool {
    if bytes.len() < 8 || !bytes.len().is_multiple_of(2) {
        return false;
    }
    let units = &bytes[..bytes.len() / 2 * 2];
    let even_nul = units.iter().step_by(2).filter(|byte| **byte == 0).count();
    let odd_nul = units
        .iter()
        .skip(1)
        .step_by(2)
        .filter(|byte| **byte == 0)
        .count();
    let pairs = units.len() / 2;
    if even_nul.max(odd_nul) * 2 < pairs {
        return false;
    }
    let little = odd_nul >= even_nul;
    let text = units
        .as_chunks::<2>()
        .0
        .iter()
        .map(|pair| {
            if little {
                u16::from_le_bytes(*pair)
            } else {
                u16::from_be_bytes(*pair)
            }
        })
        .filter(|unit| {
            matches!(
                unit,
                0x09 | 0x0a | 0x0c | 0x0d
                    | 0x20..=0x7e
                    | 0xa0..=0x24f
                    | 0x2000..=0x206f
                    | 0x3000..=0x30ff
                    | 0x3400..=0x9fff
                    | 0xd800..=0xdfff
                    | 0xf900..=0xfaff
                    | 0xff00..=0xffef
            )
        })
        .count();
    text * 10 >= pairs * 9
}

fn system_time_ns(time: SystemTime) -> u128 {
    time.duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_nanos()
}

pub fn classify_file(path: &Path, cache: &mut EncodingCache) -> Result<EncodingInfo> {
    let metadata = fs::metadata(path).with_context(|| format!("cannot stat {}", path.display()))?;
    let key = display_path(path);
    let modified_ns = metadata.modified().map(system_time_ns).unwrap_or_default();
    if let Some(item) = cache.files.iter().find(|item| {
        item.path == key && item.info.size == metadata.len() && item.info.modified_ns == modified_ns
    }) {
        return Ok(item.info.clone());
    }
    let info = EncodingInfo {
        encoding: classify_bytes(&fs::read(path)?),
        size: metadata.len(),
        modified_ns,
    };
    cache.files.retain(|item| item.path != key);
    cache.files.push(EncodingCacheEntry {
        path: key,
        info: info.clone(),
    });
    Ok(info)
}

pub fn load_encoding_cache(cache_dir: &Path) -> EncodingCache {
    read_json(&cache_dir.join("encodings.json")).unwrap_or_default()
}

pub fn save_encoding_cache(cache_dir: &Path, cache: &EncodingCache) {
    let mut value = cache.clone();
    value.format_version = FORMAT_VERSION;
    if let Err(error) = write_json_atomic_if_changed(&cache_dir.join("encodings.json"), &value) {
        eprintln!("warning: cannot cache file encodings: {error}");
    }
}

pub fn parse_mixenc_files_json(bytes: &[u8]) -> Result<MixencFiles> {
    serde_json::from_slice(bytes).context("invalid mixenc files JSON")
}

pub fn msvc_reading(file_encoding: &Encoding, arguments: &[String]) -> String {
    match file_encoding {
        Encoding::Utf8Bom => "utf8".to_string(),
        Encoding::Utf16 => "utf16".to_string(),
        Encoding::Ascii | Encoding::Utf8 | Encoding::Other => {
            if arguments.iter().any(|argument| {
                let value = argument.trim().trim_matches('"').to_ascii_lowercase();
                matches!(
                    value.as_str(),
                    "/utf-8" | "-utf-8" | "/source-charset:utf-8" | "/source-charset:.65001"
                )
            }) {
                "utf8".to_string()
            } else {
                ansi_encoding()
            }
        }
    }
}

fn ansi_encoding() -> String {
    #[cfg(windows)]
    {
        #[link(name = "Kernel32")]
        unsafe extern "system" {
            fn GetACP() -> u32;
        }
        let codepage = unsafe { GetACP() };
        if codepage == 932 {
            "cp932".to_string()
        } else {
            format!("cp{codepage}")
        }
    }
    #[cfg(not(windows))]
    {
        "cp932".to_string()
    }
}

pub fn clangd_reading(file: Option<&MixencFile>) -> String {
    let Some(file) = file else {
        return "utf8".to_string();
    };
    let read = file.read_as.as_deref().unwrap_or(&file.judged);
    // Mirrored by an estimate (mixenc stage 7): clangd reads what the estimate chose.
    if read == "ambiguous-cp932-euc-jp"
        && let Some(guess) = &file.guess
    {
        return normalize_mixenc_reading(guess);
    }
    normalize_mixenc_reading(read)
}

fn normalize_mixenc_reading(value: &str) -> String {
    if matches!(
        value,
        "ascii" | "utf8" | "utf8-bom" | "ambiguous-utf8-cp932"
    ) {
        return "utf8".to_string();
    }
    if value.starts_with("utf16") {
        return "utf16".to_string();
    }
    value.to_string()
}

pub fn encoding_mismatch(msvc: &str, clangd: &str) -> bool {
    msvc != clangd || matches!(clangd, "mixed" | "euc-jp" | "iso-2022-jp")
}

pub fn repo_mirror(
    root: &Path,
    id: &str,
    repo: &Path,
    candidates: &[PathBuf],
    cache_dir: &Path,
) -> Result<RepoMirror> {
    let mut encodings = load_encoding_cache(cache_dir);
    let mut by_path = BTreeMap::new();
    for path in candidates {
        if path.is_file() {
            let info = classify_file(path, &mut encodings)?;
            by_path.insert(path_key(path), info);
        }
    }
    save_encoding_cache(cache_dir, &encodings);
    let non_utf8 = by_path
        .values()
        .filter(|info| matches!(info.encoding, Encoding::Utf16 | Encoding::Other))
        .count();
    let mut state = RepoMirror {
        encodings: by_path
            .iter()
            .map(|(path, info)| (path.clone(), info.encoding.clone()))
            .collect(),
        ..Default::default()
    };
    state.summary.needed = non_utf8 > 0;
    state.summary.non_utf8 = non_utf8;
    let config = config_path(root, id);
    if config.is_file() {
        state.summary.config = Some(display_path(&config));
    }
    if !state.summary.needed || !config.is_file() {
        return Ok(state);
    }
    let load = load_mixenc_files(&config, repo, cache_dir);
    if let Ok((files, mirror_root, synced_at)) = load {
        state.files = files;
        state.mirror_root = mirror_root.map(PathBuf::from);
        state.summary.synced_at = synced_at;
        summarize_repo_mirror(&mut state, repo, candidates);
    }
    Ok(state)
}

fn load_mixenc_files(
    config: &Path,
    repo: &Path,
    cache_dir: &Path,
) -> Result<(MixencFiles, Option<String>, Option<String>)> {
    let key = mixenc_state_key(config)?;
    let cache_path = cache_dir.join("mixenc-files.json");
    if let Ok(cache) = read_json::<FilesCache>(&cache_path)
        && cache.key == key
    {
        return Ok((cache.files, cache.mirror_root, cache.synced_at));
    }
    let exe = mixenc_executable();
    let output = command(&exe)
        .arg("--config")
        .arg(config)
        .arg("--json")
        .args(["files", "--all"])
        .env(
            "MIXENC_LAZYMSBUILD",
            crate::status::lazymsbuild_executable(),
        )
        .output()
        .with_context(|| format!("cannot run {}", exe.display()))?;
    if !output.status.success() {
        bail!(
            "mixenc files failed: {}",
            String::from_utf8_lossy(&output.stderr).trim()
        );
    }
    let files = parse_mixenc_files_json(&output.stdout)?;
    let where_output = command(&exe)
        .arg("--config")
        .arg(config)
        .arg("--json")
        .arg("where")
        .arg("-C")
        .arg(repo)
        .env(
            "MIXENC_LAZYMSBUILD",
            crate::status::lazymsbuild_executable(),
        )
        .output()
        .with_context(|| format!("cannot run {}", exe.display()))?;
    let mirror_root = if where_output.status.success() {
        let value: serde_json::Value = serde_json::from_slice(&where_output.stdout)?;
        value
            .get("mirror")
            .and_then(|value| value.as_str())
            .map(str::to_string)
    } else {
        None
    }
    .or_else(|| fallback_mirror_root(config, repo));
    let synced_at = mirror_root
        .as_deref()
        .map(Path::new)
        .and_then(state_synced_at);
    let cache = FilesCache {
        key,
        files: files.clone(),
        mirror_root: mirror_root.clone(),
        synced_at: synced_at.clone(),
    };
    let _ = write_json_atomic_if_changed(&cache_path, &cache);
    Ok((files, mirror_root, synced_at))
}

pub fn mixenc_state_key(config: &Path) -> Result<String> {
    use sha2::{Digest, Sha256};
    let mut hasher = Sha256::new();
    hasher.update(display_path(config));
    hash_optional_path(&mut hasher, config)?;
    if let Ok(value) = read_json::<serde_json::Value>(config)
        && let Some(mirror) = value.get("mirror").and_then(|value| value.as_str())
    {
        let mirror = Path::new(mirror);
        let mut roots = vec![mirror.to_path_buf()];
        if mirror.is_dir() {
            roots.extend(immediate_subdirectories(mirror)?);
            if mirror.join("_ext").is_dir() {
                roots.extend(immediate_subdirectories(&mirror.join("_ext"))?);
            }
        }
        roots.sort();
        roots.dedup();
        for root in roots {
            for name in ["index.json", "repo.json"] {
                hash_optional_path(&mut hasher, &root.join(".mixenc").join(name))?;
            }
        }
    }
    Ok(format!("{:x}", hasher.finalize()))
}

fn immediate_subdirectories(path: &Path) -> Result<Vec<PathBuf>> {
    let mut directories = Vec::new();
    for entry in fs::read_dir(path)? {
        let entry = entry?;
        if entry.file_type()?.is_dir() {
            directories.push(entry.path());
        }
    }
    Ok(directories)
}

fn hash_optional_path(hasher: &mut sha2::Sha256, path: &Path) -> Result<()> {
    use sha2::Digest;
    hasher.update(display_path(path));
    match fs::metadata(path) {
        Ok(metadata) => {
            hasher.update(b"present");
            hasher.update(metadata.len().to_le_bytes());
            hasher.update(system_time_ns(metadata.modified()?).to_le_bytes());
        }
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            hasher.update(b"missing");
        }
        Err(error) => return Err(error.into()),
    }
    Ok(())
}

/// The mirror root of a repository that has a mirror config (repoprobe writes one only when the
/// repository needs the mirror): `<mirror>` of the config joined with the repository's folder name.
pub fn mirror_repo_root(root: &Path, id: &str, repo: &Path) -> Option<PathBuf> {
    let config = config_path(root, id);
    if !config.is_file() {
        return None;
    }
    fallback_mirror_root(&config, repo).map(PathBuf::from)
}

/// The mirror's database folder of a pattern: mixenc keeps one per configuration at
/// `<mirror>\.mixenc\db\<solution stem>-<hash>\<profile>` (the editor's synced one and `profile-db`
/// alike); the newest when two solutions share the stem.
pub fn pattern_database_dir(mirror_repo: &Path, unit: &str, profile: &str) -> Option<PathBuf> {
    let profile_dir = profile.replace('|', "_");
    let stem: String = Path::new(unit)
        .file_stem()
        .unwrap_or_default()
        .to_string_lossy()
        .chars()
        .filter(|c| c.is_alphanumeric() || matches!(c, '-' | '_' | '.'))
        .take(12)
        .collect();
    let base = mirror_repo.join(".mixenc").join("db");
    let mut found: Vec<PathBuf> = fs::read_dir(&base)
        .into_iter()
        .flatten()
        .flatten()
        .map(|entry| entry.path())
        .filter(|path| {
            path.file_name()
                .is_some_and(|name| name.to_string_lossy().starts_with(&format!("{stem}-")))
        })
        .map(|path| path.join(&profile_dir))
        .filter(|path| path.join("compile_commands.json").is_file())
        .collect();
    found.sort_by_key(|path| {
        fs::metadata(path.join("compile_commands.json"))
            .and_then(|metadata| metadata.modified())
            .ok()
    });
    found.pop()
}

/// The (mirror, original) folder pairs of a repository's mirror (`.mixenc\repo.json`: the repository
/// and the outside folders it reads), longest mirror first.
pub fn mirror_pairs(mirror_repo: &Path) -> Vec<(PathBuf, PathBuf)> {
    let value: serde_json::Value =
        read_json(&mirror_repo.join(".mixenc").join("repo.json")).unwrap_or_default();
    let mut pairs: Vec<(PathBuf, PathBuf)> = value["roots"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|root| {
            Some((
                PathBuf::from(root["mirror"].as_str()?),
                PathBuf::from(root["source"].as_str()?),
            ))
        })
        .collect();
    if pairs.is_empty()
        && let (Some(mirror), Some(source)) = (value["mirror"].as_str(), value["source"].as_str())
    {
        pairs.push((PathBuf::from(mirror), PathBuf::from(source)));
    }
    pairs.sort_by_key(|(mirror, _)| std::cmp::Reverse(mirror.as_os_str().len()));
    pairs
}

pub(crate) fn fallback_mirror_root(config: &Path, repo: &Path) -> Option<String> {
    let value: serde_json::Value = read_json(config).ok()?;
    let root = value.get("mirror")?.as_str()?;
    Some(
        Path::new(root)
            .join(repo.file_name()?)
            .to_string_lossy()
            .into_owned(),
    )
}

fn state_synced_at(mirror_root: &Path) -> Option<String> {
    let metadata = fs::metadata(mirror_root.join(".mixenc/index.json")).ok()?;
    Some(
        DateTime::<Local>::from(metadata.modified().ok()?)
            .to_rfc3339_opts(chrono::SecondsFormat::Millis, false),
    )
}

fn summarize_repo_mirror(state: &mut RepoMirror, repo: &Path, candidates: &[PathBuf]) {
    state.summary.files = state.files.files.len();
    state.summary.mirrored = state
        .files
        .files
        .iter()
        .filter(|file| file.mirrored)
        .count();
    state.summary.binary = state
        .files
        .files
        .iter()
        .filter(|file| file.judged == "binary")
        .count();
    state.summary.undecided = state
        .files
        .files
        .iter()
        .filter(|file| {
            file.judged != "binary"
                && file
                    .problem
                    .as_ref()
                    .is_some_and(|problem| problem.kind == "undecided")
        })
        .count();
    state.summary.skipped = state
        .files
        .files
        .iter()
        .filter(|file| {
            file.judged != "binary"
                && file
                    .problem
                    .as_ref()
                    .is_some_and(|problem| problem.kind == "skipped")
        })
        .count();
    state.summary.failed = state
        .files
        .files
        .iter()
        .filter(|file| {
            file.judged != "binary"
                && !file.mirrored
                && !file
                    .problem
                    .as_ref()
                    .is_some_and(|problem| matches!(problem.kind.as_str(), "undecided" | "skipped"))
        })
        .count();
    state.summary.estimated = state
        .files
        .files
        .iter()
        .filter(|file| reading_is_estimated(file))
        .count();
    state.summary.stale = state
        .files
        .files
        .iter()
        .filter(|file| file_is_stale(file, state.mirror_root.as_deref(), repo))
        .count();
    let listed = state
        .files
        .files
        .iter()
        .map(|file| path_key(Path::new(&file.path)))
        .collect::<std::collections::BTreeSet<_>>();
    let index_modified = state.mirror_root.as_deref().and_then(index_modified);
    for path in candidates.iter().filter(|path| {
        path_under(path, repo)
            && is_source_extension(path.extension().and_then(|ext| ext.to_str()))
            && !listed.contains(&path_key(path))
    }) {
        let kind = if source_newer_than(path, index_modified) {
            state.summary.stale += 1;
            "stale"
        } else {
            state.summary.not_listed += 1;
            "not_listed"
        };
        state.listing.push(MirrorEntry {
            path: display_path(path),
            kind: kind.to_string(),
            ..Default::default()
        });
    }
    let mut listing = Vec::new();
    for file in &state.files.files {
        let problem = file.problem.as_ref().map(|problem| problem.kind.as_str());
        let mut kinds = Vec::new();
        if file.judged != "binary" {
            match problem {
                Some("undecided") => kinds.push("undecided"),
                Some("skipped") => kinds.push("skipped"),
                _ if !file.mirrored => kinds.push("failed"),
                _ => {}
            }
        }
        if reading_is_estimated(file) {
            kinds.push("estimated");
        }
        if file_is_stale(file, state.mirror_root.as_deref(), repo) {
            kinds.push("stale");
        }
        for kind in kinds {
            listing.push(MirrorEntry {
                path: file.path.clone(),
                kind: kind.to_string(),
                judged: Some(file.judged.clone()),
                read_as: file.read_as.clone(),
                guess: file.guess.clone(),
                problem: problem.map(str::to_string),
                detail: file
                    .problem
                    .as_ref()
                    .and_then(|problem| problem.detail.clone()),
            });
        }
    }
    listing.append(&mut state.listing);
    state.listing = listing;
    // The list is what the counts count.
    debug_assert!({
        let count = |kind: &str| {
            state
                .listing
                .iter()
                .filter(|entry| entry.kind == kind)
                .count()
        };
        let summary = &state.summary;
        [
            ("undecided", summary.undecided),
            ("skipped", summary.skipped),
            ("failed", summary.failed),
            ("estimated", summary.estimated),
            ("stale", summary.stale),
            ("not_listed", summary.not_listed),
        ]
        .iter()
        .all(|(kind, expected)| count(kind) == *expected)
    });
}

fn file_is_stale(file: &MixencFile, mirror_root: Option<&Path>, repo: &Path) -> bool {
    if !file.mirrored {
        return false;
    }
    let source = Path::new(&file.path);
    let Ok(relative) = source.strip_prefix(repo) else {
        return false;
    };
    let Some(mirror_root) = mirror_root else {
        return false;
    };
    let mirror = mirror_root.join(relative);
    if fs::metadata(&mirror).is_err() {
        return true;
    }
    let Ok(source_modified) = fs::metadata(source).and_then(|metadata| metadata.modified()) else {
        return false;
    };
    let reference_modified = fs::metadata(mirror_root.join(".mixenc/index.json"))
        .and_then(|metadata| metadata.modified())
        .or_else(|_| fs::metadata(&mirror).and_then(|metadata| metadata.modified()));
    reference_modified.is_ok_and(|modified| source_modified > modified)
}

pub fn gap_for_pattern(
    state: &RepoMirror,
    repo: &Path,
    required: &[PathBuf],
    translation_unit_for: &BTreeMap<String, (String, Vec<String>)>,
    cache_dir: &Path,
) -> Result<MirrorGaps> {
    let mut fallback_encodings = None;
    let mixenc_by_key = state
        .files
        .files
        .iter()
        .map(|file| (path_key(Path::new(&file.path)), file))
        .collect::<BTreeMap<_, _>>();
    let mut gaps = MirrorGaps::default();
    for path in required {
        if !path.is_file() {
            continue;
        }
        let key = path_key(path);
        let encoding = if let Some(encoding) = state.encodings.get(&key) {
            encoding.clone()
        } else {
            let cache = fallback_encodings.get_or_insert_with(|| load_encoding_cache(cache_dir));
            classify_file(path, cache)?.encoding
        };
        let mixenc = mixenc_by_key.get(&key).copied();
        let mut mirror_missing = false;
        if state.summary.needed && state.files.files.is_empty() {
            // Never synchronized (no settings, or mixenc has no list yet): only the files that
            // need the mirror are missing from it; the others read the same without it.
            if matches!(encoding, Encoding::Utf16 | Encoding::Other) {
                mirror_missing = true;
                gaps.mirror_missing.push(MirrorGap {
                    path: display_path(path),
                    reason: "no_mirror".to_string(),
                    msvc: None,
                    clangd: None,
                    translation_unit: None,
                    detail: None,
                });
            }
        } else if state.summary.needed {
            let is_missing = mixenc.is_some_and(|file| {
                !file.mirrored
                    && !(file.judged == "binary"
                        && !is_source_extension(path.extension().and_then(|ext| ext.to_str())))
            });
            if is_missing {
                mirror_missing = true;
                let file = mixenc.expect("mixenc is present");
                gaps.mirror_missing.push(MirrorGap {
                    path: display_path(path),
                    reason: file
                        .problem
                        .as_ref()
                        .map(|problem| problem.kind.clone())
                        .unwrap_or_else(|| "not_mirrored".to_string()),
                    msvc: None,
                    clangd: None,
                    translation_unit: None,
                    detail: file
                        .problem
                        .as_ref()
                        .and_then(|problem| problem.detail.clone()),
                });
            } else if let Some(file) = mixenc {
                if reading_is_estimated(file) {
                    gaps.reading_estimated.push(MirrorGap {
                        path: display_path(path),
                        reason: file.judged.clone(),
                        msvc: None,
                        // The reading the mirror was made with (UTF-8 for ambiguous-utf8-cp932).
                        clangd: Some(clangd_reading(Some(file))),
                        translation_unit: None,
                        detail: None,
                    });
                }
                if path_under(path, repo) && file_is_stale(file, state.mirror_root.as_deref(), repo)
                {
                    gaps.mirror_stale.push(MirrorGap {
                        path: display_path(path),
                        reason: "source_newer".to_string(),
                        msvc: None,
                        clangd: None,
                        translation_unit: None,
                        detail: None,
                    });
                }
            } else {
                let within_roots = path_under(path, repo)
                    || state
                        .files
                        .roots
                        .iter()
                        .any(|root| path_under(path, Path::new(root)));
                let newer =
                    source_newer_than(path, state.mirror_root.as_deref().and_then(index_modified));
                if within_roots && newer {
                    gaps.mirror_stale.push(MirrorGap {
                        path: display_path(path),
                        reason: "not_in_sync".to_string(),
                        msvc: None,
                        clangd: None,
                        translation_unit: None,
                        detail: None,
                    });
                } else if within_roots || matches!(encoding, Encoding::Utf16 | Encoding::Other) {
                    mirror_missing = true;
                    gaps.mirror_missing.push(MirrorGap {
                        path: display_path(path),
                        reason: "not_listed".to_string(),
                        msvc: None,
                        clangd: None,
                        translation_unit: None,
                        detail: None,
                    });
                }
            }
        }
        if mirror_missing || encoding == Encoding::Ascii || judged_broken_or_estimated(mixenc) {
            continue;
        }
        let (unit, arguments) = translation_unit_for
            .get(&key)
            .map(|(unit, args)| (unit.as_str(), args.as_slice()))
            .unwrap_or(("", &[]));
        let msvc = msvc_reading(&encoding, arguments);
        let clangd = clangd_reading(mixenc);
        if encoding_mismatch(&msvc, &clangd) {
            gaps.build_reading_mismatch.push(MirrorGap {
                path: display_path(path),
                reason: "reading_mismatch".to_string(),
                msvc: Some(msvc),
                clangd: Some(clangd),
                translation_unit: (!unit.is_empty()).then(|| unit.to_string()),
                detail: None,
            });
        }
    }
    if let Some(cache) = fallback_encodings {
        save_encoding_cache(cache_dir, &cache);
    }
    Ok(gaps)
}

fn judged_broken_or_estimated(file: Option<&MixencFile>) -> bool {
    file.is_some_and(|file| file.judged == "broken" || reading_is_estimated(file))
}

fn reading_is_estimated(file: &MixencFile) -> bool {
    file.mirrored
        && file.judged.starts_with("ambiguous-")
        && file
            .read_as
            .as_deref()
            .is_none_or(|read_as| read_as == file.judged)
}

fn index_modified(mirror_root: &Path) -> Option<SystemTime> {
    fs::metadata(mirror_root.join(".mixenc/index.json"))
        .and_then(|metadata| metadata.modified())
        .ok()
}

fn source_newer_than(path: &Path, index_modified: Option<SystemTime>) -> bool {
    fs::metadata(path)
        .and_then(|metadata| metadata.modified())
        .ok()
        .zip(index_modified)
        .is_some_and(|(source_modified, index_modified)| source_modified > index_modified)
}

fn path_under(path: &Path, root: &Path) -> bool {
    let path = path_key(path);
    let root = path_key(root);
    path == root || path.starts_with(&format!("{root}\\")) || path.starts_with(&format!("{root}/"))
}

fn is_source_extension(extension: Option<&str>) -> bool {
    extension.is_some_and(|extension| {
        [
            "c", "cc", "cpp", "cxx", "c++", "h", "hh", "hpp", "hxx", "inl", "ipp", "tlh", "tli",
        ]
        .contains(&extension.to_ascii_lowercase().as_str())
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn classifies_bom_utf16_utf8_and_broken() {
        assert_eq!(classify_bytes(b"plain"), Encoding::Ascii);
        assert_eq!(classify_bytes("日本語".as_bytes()), Encoding::Utf8);
        assert_eq!(classify_bytes(&[0xef, 0xbb, 0xbf, b'a']), Encoding::Utf8Bom);
        assert_eq!(
            classify_bytes(&[0xff, 0xfe, b'a', 0, b'b', 0]),
            Encoding::Utf16
        );
        assert_eq!(classify_bytes(b"a\0b\0c\0d\0"), Encoding::Utf16);
        assert_eq!(classify_bytes(&[0xc0, 0xaf]), Encoding::Other);
    }

    #[test]
    fn detects_utf8_arguments_case_insensitively() {
        assert_eq!(
            msvc_reading(&Encoding::Other, &["/SOURCE-CHARSET:UTF-8".into()]),
            "utf8"
        );
        assert_eq!(msvc_reading(&Encoding::Other, &["-utf-8".into()]), "utf8");
        assert_eq!(
            msvc_reading(&Encoding::Other, &["/source-charset:.65001".into()]),
            "utf8"
        );
    }

    #[test]
    fn compares_readings_as_a_table() {
        for (msvc, clangd, expected) in [
            ("utf8", "utf8", false),
            ("utf8", "utf8-bom", false),
            ("cp932", "cp932", false),
            ("utf8", "cp932", true),
            ("cp932", "euc-jp", true),
            ("cp932", "mixed", true),
            ("mixed", "mixed", true),
        ] {
            assert_eq!(
                encoding_mismatch(msvc, &normalize_mixenc_reading(clangd)),
                expected
            );
        }
        assert!(!encoding_mismatch(
            "utf8",
            &normalize_mixenc_reading("utf8-bom")
        ));
        assert!(!encoding_mismatch(
            "utf16",
            &normalize_mixenc_reading("utf16le-nobom")
        ));
    }

    #[test]
    fn detects_undecided_ambiguous_readings() {
        let mut file = MixencFile {
            path: "a.cpp".to_string(),
            repo: None,
            external: false,
            judged: "ambiguous-utf8-cp932".to_string(),
            read_as: Some("ambiguous-utf8-cp932".to_string()),
            guess: None,
            mirrored: true,
            problem: None,
            readonly: false,
            major: None,
        };
        assert!(reading_is_estimated(&file));
        file.read_as = Some("cp932".to_string());
        assert!(!reading_is_estimated(&file));
        assert_eq!(clangd_reading(Some(&file)), "cp932");
        file.read_as = None;
        assert!(reading_is_estimated(&file));
    }

    #[test]
    fn binary_is_counted_separately_from_problems() {
        let dir = tempfile::tempdir().unwrap();
        let repo = dir.path().join("repo");
        let binary = MixencFile {
            path: repo.join("binary.bin").to_string_lossy().into_owned(),
            repo: None,
            external: false,
            judged: "binary".to_string(),
            read_as: None,
            guess: None,
            mirrored: false,
            problem: Some(MixencProblem {
                kind: "undecided".to_string(),
                detail: None,
            }),
            readonly: false,
            major: None,
        };
        let undecided = MixencFile {
            path: repo.join("unknown.cpp").to_string_lossy().into_owned(),
            repo: None,
            external: false,
            judged: "ambiguous-utf8-cp932".to_string(),
            read_as: None,
            guess: None,
            mirrored: false,
            problem: Some(MixencProblem {
                kind: "undecided".to_string(),
                detail: None,
            }),
            readonly: false,
            major: None,
        };
        let mut state = RepoMirror::default();
        state.files.files = vec![binary, undecided];
        summarize_repo_mirror(&mut state, &repo, &[]);
        assert_eq!(state.summary.binary, 1);
        assert_eq!(state.summary.undecided, 1);
        assert_eq!(state.summary.skipped, 0);
        assert_eq!(state.summary.failed, 0);
    }

    #[test]
    fn unlisted_files_are_classified_from_index_time_and_roots() {
        let dir = tempfile::tempdir().unwrap();
        let repo = dir.path().join("repo");
        let outside = dir.path().join("outside");
        let mirror = dir.path().join("mirror/repo");
        let index = mirror.join(".mixenc/index.json");
        fs::create_dir_all(&repo).unwrap();
        fs::create_dir_all(&outside).unwrap();
        fs::create_dir_all(index.parent().unwrap()).unwrap();
        let old = repo.join("old.cpp");
        let new = repo.join("new.cpp");
        let outside_utf8 = outside.join("utf8.cpp");
        let outside_cp932 = outside.join("cp932.cpp");
        fs::write(&old, b"old").unwrap();
        fs::write(&outside_utf8, "日本語").unwrap();
        fs::write(&outside_cp932, b"\x82\xa0").unwrap();
        std::thread::sleep(std::time::Duration::from_millis(80));
        fs::write(&index, b"index").unwrap();
        std::thread::sleep(std::time::Duration::from_millis(80));
        fs::write(&new, b"new").unwrap();
        let mut state = RepoMirror::default();
        state.summary.needed = true;
        state.mirror_root = Some(mirror.clone());
        state.files.roots = vec![repo.to_string_lossy().into_owned()];
        // A synchronized mirror: mixenc lists other files, not these.
        fs::write(mirror.join("listed.cpp"), b"listed").unwrap();
        state.files.files.push(MixencFile {
            path: display_path(&repo.join("listed.cpp")),
            repo: Some("repo".to_string()),
            external: false,
            judged: "cp932".to_string(),
            read_as: Some("cp932".to_string()),
            guess: None,
            mirrored: true,
            problem: None,
            readonly: false,
            major: None,
        });
        for (path, encoding) in [
            (&old, Encoding::Utf8),
            (&new, Encoding::Utf8),
            (&outside_utf8, Encoding::Utf8),
            (&outside_cp932, Encoding::Other),
        ] {
            state.encodings.insert(path_key(path), encoding);
        }
        let gaps = gap_for_pattern(
            &state,
            &repo,
            &[old.clone(), new.clone(), outside_utf8, outside_cp932],
            &BTreeMap::new(),
            &dir.path().join("cache"),
        )
        .unwrap();
        assert_eq!(gaps.mirror_missing.len(), 2);
        assert_eq!(gaps.mirror_missing[0].reason, "not_listed");
        assert_eq!(gaps.mirror_missing[1].reason, "not_listed");
        assert_eq!(gaps.mirror_stale.len(), 1);
        assert_eq!(gaps.mirror_stale[0].path, display_path(&new));
        assert_eq!(gaps.mirror_stale[0].reason, "not_in_sync");

        summarize_repo_mirror(&mut state, &repo, &[old, new]);
        assert_eq!(state.summary.stale, 1);
        assert_eq!(state.summary.not_listed, 1);
    }

    #[test]
    fn before_any_sync_only_files_needing_the_mirror_are_missing() {
        let dir = tempfile::tempdir().unwrap();
        let repo = dir.path().join("repo");
        fs::create_dir_all(&repo).unwrap();
        let ascii = repo.join("ascii.h");
        let utf8 = repo.join("utf8.cpp");
        let cp932 = repo.join("cp932.cpp");
        fs::write(&ascii, b"int a;").unwrap();
        fs::write(&utf8, "// 日本語").unwrap();
        fs::write(&cp932, b"// \x82\xa0").unwrap();
        let mut state = RepoMirror::default();
        state.summary.needed = true;
        for (path, encoding) in [
            (&ascii, Encoding::Ascii),
            (&utf8, Encoding::Utf8),
            (&cp932, Encoding::Other),
        ] {
            state.encodings.insert(path_key(path), encoding);
        }
        let gaps = gap_for_pattern(
            &state,
            &repo,
            &[ascii, utf8.clone(), cp932.clone()],
            &BTreeMap::new(),
            &dir.path().join("cache"),
        )
        .unwrap();
        assert_eq!(gaps.mirror_missing.len(), 1);
        assert_eq!(gaps.mirror_missing[0].path, display_path(&cp932));
        assert_eq!(gaps.mirror_missing[0].reason, "no_mirror");
        assert!(gaps.mirror_stale.is_empty());
        // The UTF-8 file without /utf-8 is still a build/reading mismatch; the CP932 one is not
        // counted twice.
        assert_eq!(gaps.build_reading_mismatch.len(), 1);
        assert_eq!(gaps.build_reading_mismatch[0].path, display_path(&utf8));
    }

    #[test]
    fn path_roots_do_not_match_sibling_prefixes() {
        let repo = Path::new(r"C:\x\repo");
        assert!(path_under(&repo.join("a.cpp"), repo));
        assert!(path_under(repo, repo));
        assert!(!path_under(Path::new(r"C:\x\repo2\a.cpp"), repo));
    }

    #[test]
    fn parses_mixenc_files() {
        let files = parse_mixenc_files_json(
            br#"{"files":[{"path":"a.cpp","repo":"a","external":false,"judged":"utf8-bom","read_as":null,"mirrored":true,"problem":null,"readonly":false,"major":null}],"roots":[]}"#,
        )
        .unwrap();
        assert_eq!(files.files[0].judged, "utf8-bom");
        assert!(files.files[0].mirrored);
    }

    #[test]
    fn preserves_existing_config() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        let repo = root.join("repo");
        fs::create_dir_all(&repo).unwrap();
        let (path, created) = create_mixenc_config(root, "id", &repo).unwrap();
        assert!(created);
        fs::write(&path, b"keep").unwrap();
        let (_, created) = create_mixenc_config(root, "id", &repo).unwrap();
        assert!(!created);
        assert_eq!(fs::read(path).unwrap(), b"keep");
    }

    #[test]
    fn missing_mirror_file_is_not_also_a_reading_mismatch() {
        let dir = tempfile::tempdir().unwrap();
        let repo = dir.path().join("repo");
        let file = repo.join("other.cpp");
        let cache_dir = dir.path().join("cache");
        fs::create_dir_all(&repo).unwrap();
        fs::write(&file, b"// \x82\xa0\n").unwrap();
        let key = path_key(&file);
        let mut state = RepoMirror::default();
        state.summary.needed = true;
        state.encodings.insert(key, Encoding::Other);
        state.files.files.push(MixencFile {
            path: display_path(&file),
            repo: Some("repo".to_string()),
            external: false,
            judged: "utf8".to_string(),
            read_as: None,
            guess: None,
            mirrored: false,
            problem: Some(MixencProblem {
                kind: "skipped".to_string(),
                detail: None,
            }),
            readonly: false,
            major: None,
        });

        let gaps = gap_for_pattern(&state, &repo, &[file], &BTreeMap::new(), &cache_dir).unwrap();

        assert_eq!(gaps.mirror_missing.len(), 1);
        assert!(gaps.build_reading_mismatch.is_empty());
    }

    #[test]
    fn stale_uses_index_timestamp_and_only_mirrored_files() {
        let dir = tempfile::tempdir().unwrap();
        let repo = dir.path().join("repo");
        let mirror = dir.path().join("mirror").join("repo");
        let source = repo.join("main.cpp");
        let mirrored = mirror.join("main.cpp");
        let index = mirror.join(".mixenc/index.json");
        fs::create_dir_all(repo.join(".unused")).unwrap();
        fs::create_dir_all(mirror.join(".mixenc")).unwrap();
        fs::write(&source, b"source").unwrap();
        fs::write(&mirrored, b"old mirror").unwrap();
        std::thread::sleep(std::time::Duration::from_millis(80));
        fs::write(&index, b"index").unwrap();
        let mut file = MixencFile {
            path: display_path(&source),
            repo: Some("repo".to_string()),
            external: false,
            judged: "utf8".to_string(),
            read_as: None,
            guess: None,
            mirrored: true,
            problem: None,
            readonly: false,
            major: None,
        };

        assert!(!file_is_stale(&file, Some(&mirror), &repo));
        std::thread::sleep(std::time::Duration::from_millis(80));
        fs::write(&source, b"new source").unwrap();
        assert!(file_is_stale(&file, Some(&mirror), &repo));
        fs::remove_file(&mirrored).unwrap();
        assert!(file_is_stale(&file, Some(&mirror), &repo));
        file.mirrored = false;
        assert!(!file_is_stale(&file, Some(&mirror), &repo));
    }

    #[test]
    fn mixenc_state_key_tracks_index_but_not_configs_contents() {
        let dir = tempfile::tempdir().unwrap();
        let mirror = dir.path().join("mirror");
        let repo_state = mirror.join("repo/.mixenc");
        let config = dir.path().join("settings/id.mixenc.json");
        fs::create_dir_all(&repo_state).unwrap();
        fs::create_dir_all(config.parent().unwrap()).unwrap();
        fs::write(
            &config,
            serde_json::to_vec(&serde_json::json!({
                "format_version": 1,
                "mirror": mirror,
                "repos": []
            }))
            .unwrap(),
        )
        .unwrap();
        let index = repo_state.join("index.json");
        fs::write(&index, b"one").unwrap();
        let initial = mixenc_state_key(&config).unwrap();
        fs::create_dir_all(repo_state.join("configs")).unwrap();
        fs::write(repo_state.join("configs/x"), b"ignored").unwrap();
        assert_eq!(mixenc_state_key(&config).unwrap(), initial);
        fs::write(&index, b"different size").unwrap();
        assert_ne!(mixenc_state_key(&config).unwrap(), initial);
    }
}
