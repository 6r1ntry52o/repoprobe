use crate::model::*;
use crate::process::command;
use crate::storage::*;
use crate::workspace::{
    folder_is_registered, moved_from, parse_workspace, path_under, slash_relative,
};
use anyhow::{Context, Result};
use globset::{Glob, GlobSet, GlobSetBuilder};
use rayon::prelude::*;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, BTreeSet, HashSet};
use std::fs::{self, File};
use std::io::Read;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

#[derive(Clone, Debug, Serialize, Deserialize)]
struct LazyStatus {
    solutions: Vec<LazySolution>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
struct LazySolution {
    path: String,
    #[serde(default)]
    active_profile: Option<String>,
    profiles: Vec<LazyProfile>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
struct LazyProfile {
    profile: String,
    #[serde(default)]
    active: bool,
    database_exists: bool,
    entries: usize,
    coverage: LazyCoverage,
    #[serde(default)]
    stale: usize,
    #[serde(default)]
    updated_at: Option<String>,
    folder: String,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
struct LazyCoverage {
    covered: usize,
    total: usize,
}

#[derive(Serialize, Deserialize, Default)]
struct LazyCache {
    key: String,
    #[serde(default)]
    database_key: String,
    status: Option<LazyStatus>,
    path: Option<serde_json::Value>,
}

#[derive(Clone)]
struct DiscoveredFiles {
    files: Vec<PathBuf>,
    ignored: usize,
    kind: String,
    error: Option<String>,
}

struct SkipGlobs {
    patterns: Vec<String>,
    matcher: GlobSet,
}

#[derive(Serialize, Deserialize, Default)]
struct TotalsCache {
    key: String,
    analysed_translation_units: usize,
    cpp_sources_not_in_any_target_database: usize,
}

#[derive(Serialize, Deserialize, Default)]
struct IndexCache {
    format_version: u32,
    #[serde(default)]
    indexes: BTreeMap<String, CachedIndex>,
}

#[derive(Clone, Serialize, Deserialize)]
struct CachedIndex {
    index_modified_ns: u128,
    marker_modified_ns: u128,
    database_modified_ns: u128,
    files: usize,
    latest_ns: u128,
    at: String,
}

impl SkipGlobs {
    fn new(patterns: &[String]) -> Result<Self> {
        let mut builder = GlobSetBuilder::new();
        for pattern in patterns {
            builder.add(Glob::new(pattern)?);
        }
        Ok(Self {
            patterns: patterns.to_vec(),
            matcher: builder.build()?,
        })
    }

    fn matching(&self, relative: &str) -> Option<&str> {
        self.matcher
            .matches(relative)
            .into_iter()
            .min()
            .map(|index| self.patterns[index].as_str())
    }
}

/// `REPOPROBE_LAZYMSBUILD`, else a `lazymsbuild.exe` next to repoprobe's own executable (a folder
/// that holds repoprobe with the parts it was tested with), else `lazymsbuild` on `PATH`.
pub fn lazymsbuild_executable() -> PathBuf {
    if let Some(path) = std::env::var_os("REPOPROBE_LAZYMSBUILD") {
        return PathBuf::from(path);
    }
    let beside = std::env::current_exe()
        .ok()
        .and_then(|exe| exe.parent().map(|dir| dir.join("lazymsbuild.exe")));
    match beside {
        Some(path) if path.is_file() => path,
        _ => PathBuf::from("lazymsbuild"),
    }
}

pub fn lazymsbuild_version() -> String {
    command(lazymsbuild_executable())
        .arg("--version")
        .output()
        .ok()
        .filter(|output| output.status.success())
        .map(|output| String::from_utf8_lossy(&output.stdout).trim().to_string())
        .unwrap_or_else(|| "unknown".to_string())
}

pub fn workspace_statuses(
    root: &Path,
    only: Option<&Path>,
    settings: &[RepoSettings],
) -> Result<Vec<WorkspaceStatus>> {
    let list = workspace_list(root)?;
    let mut result = Vec::new();
    for registered in list.workspaces {
        let file = PathBuf::from(&registered.file);
        if only.is_some_and(|only| !paths_equal(only, &file)) {
            continue;
        }
        match parse_workspace(&file) {
            Ok((mut workspace, paths)) => {
                for (folder, path) in workspace.folders.iter_mut().zip(paths) {
                    folder.repo = folder_id(root, settings, &path);
                }
                result.push(workspace);
            }
            Err(error) => {
                result.push(WorkspaceStatus {
                    file: registered.file,
                    name: file
                        .file_stem()
                        .and_then(|x| x.to_str())
                        .unwrap_or_default()
                        .to_string(),
                    notes: vec![error.to_string()],
                    folders: Vec::new(),
                });
            }
        }
    }
    Ok(result)
}

pub fn build_status(root: &Path, workspace: Option<&Path>, refresh: bool) -> Result<Status> {
    let settings = all_repo_settings(root)?;
    let workspaces = workspace_statuses(root, workspace, &settings)?;
    let workspace_ids: BTreeSet<_> = if workspace.is_some() {
        workspaces
            .iter()
            .flat_map(|workspace| workspace.folders.iter())
            .filter_map(|folder| folder.repo.clone())
            .collect()
    } else {
        workspace_statuses(root, None, &settings)?
            .iter()
            .flat_map(|workspace| workspace.folders.iter())
            .filter_map(|folder| folder.repo.clone())
            .collect()
    };
    let mut repos = settings
        .par_iter()
        .filter(|setting| workspace_ids.contains(&setting.id))
        .map(|setting| status_repo(root, setting, &settings, refresh))
        .collect::<Result<Vec<_>>>()?;
    repos.sort_by(|a, b| a.id.cmp(&b.id));
    for repo in &repos {
        if let Err(error) = write_json_atomic(
            &root.join("repos").join(&repo.id).join("manifest.json"),
            repo,
        ) {
            eprintln!("warning: cannot write manifest for {}: {error}", repo.id);
        }
    }
    let executable = lazymsbuild_executable();
    Ok(Status {
        format_version: FORMAT_VERSION,
        root: display_path(&absolute(root)?),
        generated_at: now_rfc3339(),
        parts: Parts {
            lazymsbuild: LazymsbuildPart {
                path: display_path(&executable_path(&executable)),
                version: lazymsbuild_version(),
            },
            clangd: crate::jobs::find_clangd(root)?,
        },
        workspaces,
        repos,
        orphans: find_orphans(root)?,
        jobs: crate::jobs::list_jobs(root, false)?,
    })
}

pub fn discover_units(
    root: &Path,
    settings: &RepoSettings,
    refresh: bool,
) -> Result<Vec<UnitStatus>> {
    let all = all_repo_settings(root)?;
    status_repo(root, settings, &all, refresh).map(|status| status.units)
}

pub fn check_pattern(
    root: &Path,
    repository: &str,
    unit: &str,
    profile: &str,
) -> Result<crate::index::CheckResult> {
    let settings = resolve_setting(root, repository)?;
    let unit_name = unit.replace('\\', "/");
    let units = discover_units(root, &settings, false)?;
    let pattern = units
        .iter()
        .find(|candidate| candidate.path.replace('\\', "/") == unit_name)
        .and_then(|candidate| {
            candidate
                .patterns
                .iter()
                .find(|candidate| candidate.profile == profile)
        })
        .with_context(|| format!("cannot find pattern {unit_name}|{profile}"))?;
    let mut files = crate::index::CheckFiles::default();
    let (gaps, analysis) = if let Some(database) = &pattern.db {
        let database_path = PathBuf::from(&database.path);
        let all_settings = all_repo_settings(root)?;
        let global = global_settings(root)?;
        let sdk_env = program_files_roots();
        let cache_dir = root.join("repos").join(&settings.id).join("cache");
        let translation_units =
            database_translation_units(&database_path, Path::new(&settings.path))?;
        let analysis = crate::index::analyse(
            &database_path,
            &cache_dir,
            Path::new(&settings.path),
            &translation_units,
            |file| {
                classify_outside_with_sdk(
                    file,
                    Path::new(&settings.path),
                    &all_settings,
                    &global,
                    &sdk_env,
                )
            },
        )?;
        let gaps = crate::index::gaps(
            true,
            pattern.index.is_some(),
            analysis.as_ref(),
            pattern
                .index
                .as_ref()
                .is_some_and(|index| index.state == "stale"),
        );
        (gaps, analysis)
    } else {
        (crate::index::gaps(false, false, None, false), None)
    };
    if let Some(analysis) = analysis {
        files.index_stale = analysis.stale_files;
        files.unindexed = analysis.unindexed_files;
        files.index_unsavable = analysis.unsavable_files;
    }
    Ok(crate::index::CheckResult {
        repo: settings.id,
        unit: unit_name,
        profile: profile.to_string(),
        gaps,
        files,
    })
}

fn status_repo(
    root: &Path,
    settings: &RepoSettings,
    all_settings: &[RepoSettings],
    refresh: bool,
) -> Result<RepoStatus> {
    let path = PathBuf::from(&settings.path);
    let discovered = discover_files(&path)?;
    let mut error = discovered.error.clone();
    let cache_dir = root.join("repos").join(&settings.id).join("cache");
    fs::create_dir_all(&cache_dir)?;
    let skip_globs = SkipGlobs::new(&settings.skip_folders)?;
    let (classes, skipped_bytes) =
        classify_files(&path, &discovered.files, &skip_globs, &cache_dir, refresh)?;
    let mut files = FileCounts {
        all: discovered.files.len(),
        cpp: 0,
        other_text: 0,
        binary: 0,
        ignored: discovered.ignored,
        in_skipped_folders: 0,
    };
    for class in &classes {
        match class.1.as_str() {
            "cpp" => files.cpp += 1,
            "binary" => files.binary += 1,
            _ => files.other_text += 1,
        }
    }
    files.in_skipped_folders = skipped_bytes;

    let mut unit_paths = Vec::new();
    let mut skipped_units = Vec::new();
    for file in &discovered.files {
        if file
            .extension()
            .and_then(|x| x.to_str())
            .is_some_and(|ext| ext.eq_ignore_ascii_case("sln") || ext.eq_ignore_ascii_case("slnx"))
        {
            let relative = slash_relative(&path, file);
            if let Some(glob) = skip_globs.matching(&relative) {
                skipped_units.push(SkippedUnit {
                    path: relative,
                    reason: format!("matches skip folder glob '{glob}'"),
                });
            } else {
                unit_paths.push(file.clone());
            }
        }
    }
    let lazy = if unit_paths.is_empty() {
        None
    } else {
        match lazy_status(root, &path, settings, &discovered.files, refresh) {
            Ok(status) => Some(status),
            Err(lazy_error) => {
                error = Some(format!("lazymsbuild: {lazy_error:#}"));
                None
            }
        }
    };
    let builds_file: BuildsFile =
        read_json::<BuildsFile>(&root.join("repos").join(&settings.id).join("builds.json"))
            .ok()
            .filter(|file| file.format_version == FORMAT_VERSION)
            .unwrap_or_default();
    let global = global_settings(root)?;
    let mut units = Vec::new();
    if let Some(lazy_status) = lazy {
        for solution in lazy_status.solutions {
            let solution_path = PathBuf::from(&solution.path);
            let relative = if path_under(&solution_path, &path) {
                slash_relative(&path, &solution_path)
            } else {
                relative_display(&solution_path)
            };
            if skip_globs.matching(&relative).is_some() {
                continue;
            }
            let kind = if relative.ends_with(".slnx") {
                "slnx"
            } else {
                "sln"
            }
            .to_string();
            let key = solution
                .profiles
                .iter()
                .map(|profile| format!("{relative}|{}", profile.profile))
                .collect::<Vec<_>>();
            let (unit_policy, unit_reason) = effective_policy(settings, &relative, None);
            let mut patterns = Vec::new();
            for profile in solution.profiles {
                let (policy, reason) =
                    effective_policy(settings, &relative, Some(&profile.profile));
                let database_path = Path::new(&profile.folder).join("compile_commands.json");
                let (db, mut pattern_files) = if profile.database_exists && database_path.exists() {
                    let summary = summarize_database(
                        &database_path,
                        &path,
                        all_settings,
                        &global,
                        &cache_dir,
                        refresh,
                    )?;
                    (
                        Some(DatabaseSummary {
                            at: profile.updated_at.clone().unwrap_or_else(|| {
                                metadata_time(&database_path).unwrap_or_default()
                            }),
                            entries: profile.entries,
                            coverage: [profile.coverage.covered, profile.coverage.total],
                            stale_projects: profile.stale,
                            path: display_path(&database_path),
                        }),
                        Some(summary),
                    )
                } else {
                    (None, None)
                };
                let split = profile.profile.split_once('|');
                let mut index = summarize_index(&database_path, &cache_dir)?;
                let mut index_analysis = None;
                if let Some(summary) = index.as_mut()
                    && pattern_files.is_some()
                {
                    let sdk_env = program_files_roots();
                    // A broken index is a gap of this pattern (index_unreadable), not a failure
                    // of the whole status.
                    let analysis = database_translation_units(&database_path, &path).and_then(
                        |translation_units| {
                            crate::index::analyse(
                                &database_path,
                                &cache_dir,
                                &path,
                                &translation_units,
                                |file| {
                                    classify_outside_with_sdk(
                                        file,
                                        &path,
                                        all_settings,
                                        &global,
                                        &sdk_env,
                                    )
                                },
                            )
                        },
                    );
                    let analysis = match analysis {
                        Ok(Some(analysis)) => Some(analysis),
                        Ok(None) => {
                            summary.error = Some("no shard could be read".to_string());
                            None
                        }
                        Err(error) => {
                            summary.error = Some(format!("{error:#}"));
                            None
                        }
                    };
                    if let Some(analysis) = analysis {
                        summary.analysed = analysis.analysed;
                        summary.inside = analysis.inside;
                        summary.registered = analysis.registered;
                        summary.other = analysis.other;
                        summary.translation_units = analysis.translation_units;
                        summary.headers = analysis.headers;
                        summary.matched = analysis.matched;
                        summary.stale = analysis.stale;
                        summary.unindexed = analysis.unindexed;
                        summary.too_long = analysis.too_long;
                        summary.had_errors = analysis.had_errors;
                        summary.digest_mode = analysis.digest_mode.to_string();
                        summary.version = analysis.version;
                        summary.unreadable_shards = analysis.unreadable_shards;
                        index_analysis = Some(analysis);
                        if let Some(files) = pattern_files.as_mut() {
                            files.read = Some(summary.headers);
                        }
                    }
                }
                let gaps = if policy == Policy::Target {
                    Some(serde_json::to_value(crate::index::gaps(
                        db.is_some(),
                        index.is_some(),
                        index_analysis.as_ref(),
                        index
                            .as_ref()
                            .is_some_and(|summary| summary.state == "stale"),
                    ))?)
                } else {
                    None
                };
                patterns.push(PatternStatus {
                    configuration: split.map(|x| x.0).unwrap_or(&profile.profile).to_string(),
                    platform: split.map(|x| x.1).unwrap_or_default().to_string(),
                    profile: profile.profile.clone(),
                    policy,
                    reason,
                    new: pattern_is_new(settings, &relative, &profile.profile),
                    active: profile.active,
                    db,
                    build: builds_file
                        .builds
                        .get(&format!("{relative}|{}", profile.profile))
                        .cloned(),
                    files: pattern_files,
                    index,
                    mirror: None,
                    gaps,
                });
            }
            let unit_new = !settings.seen.contains(&relative)
                && !key.iter().any(|pattern| settings.seen.contains(pattern));
            units.push(UnitStatus {
                path: relative,
                kind,
                policy: unit_policy,
                reason: unit_reason,
                new: unit_new,
                patterns,
            });
        }
    }

    let (analysed, not_in_db) =
        repository_totals(&path, &classes, &skip_globs, &units, &cache_dir, refresh)?;
    skipped_units.sort_by(|a, b| a.path.cmp(&b.path));
    units.sort_by(|a, b| a.path.cmp(&b.path));
    Ok(RepoStatus {
        id: settings.id.clone(),
        path: settings.path.clone(),
        kind: discovered.kind,
        error,
        files,
        analysed_translation_units: analysed,
        cpp_sources_not_in_any_target_database: not_in_db,
        skipped_units,
        units,
    })
}

fn database_translation_units(database: &Path, repo: &Path) -> Result<Vec<PathBuf>> {
    let entries: Vec<CompileEntry> = serde_json::from_slice(&fs::read(database)?)?;
    let mut files = BTreeMap::new();
    for entry in entries {
        let directory = if Path::new(&entry.directory).is_absolute() {
            PathBuf::from(entry.directory)
        } else {
            repo.join(entry.directory)
        };
        let file = resolve_path(&directory, &entry.file);
        files.insert(path_key(&file), file);
    }
    Ok(files.into_values().collect())
}

fn discover_files(path: &Path) -> Result<DiscoveredFiles> {
    if !path.exists() {
        return Ok(DiscoveredFiles {
            files: Vec::new(),
            ignored: 0,
            kind: "missing".to_string(),
            error: Some(format!("repository path is missing: {}", path.display())),
        });
    }
    let top = command("git")
        .args(["-C"])
        .arg(path)
        .args(["rev-parse", "--show-toplevel"])
        .output();
    let git = top
        .ok()
        .filter(|output| output.status.success())
        .map(|output| {
            let text = String::from_utf8_lossy(&output.stdout).trim().to_string();
            PathBuf::from(text)
        })
        .filter(|top| paths_equal(top, path));
    if git.is_some() {
        let mut files = git_nul(
            path,
            &[
                "ls-files",
                "-z",
                "--cached",
                "--others",
                "--exclude-standard",
            ],
        )?;
        let ignored_files = git_nul(
            path,
            &[
                "ls-files",
                "-z",
                "--others",
                "--ignored",
                "--exclude-standard",
            ],
        )?;
        files.sort();
        return Ok(DiscoveredFiles {
            files,
            ignored: ignored_files.len(),
            kind: "repo".to_string(),
            error: None,
        });
    }
    let mut files = Vec::new();
    for entry in walkdir::WalkDir::new(path)
        .into_iter()
        .filter_entry(|entry| {
            entry.depth() == 0 || entry.file_name() != std::ffi::OsStr::new(".git")
        })
    {
        let entry = entry?;
        if entry.file_type().is_file() {
            files.push(entry.path().to_path_buf());
        }
    }
    files.sort();
    Ok(DiscoveredFiles {
        files,
        ignored: 0,
        kind: "folder".to_string(),
        error: None,
    })
}

fn git_nul(path: &Path, arguments: &[&str]) -> Result<Vec<PathBuf>> {
    let output = command("git")
        .arg("-C")
        .arg(path)
        .args(arguments)
        .output()?;
    if !output.status.success() {
        anyhow::bail!(
            "git command failed in {}: {}",
            path.display(),
            String::from_utf8_lossy(&output.stderr).trim()
        );
    }
    Ok(output
        .stdout
        .split(|byte| *byte == 0)
        .filter(|part| !part.is_empty())
        .map(|part| path.join(String::from_utf8_lossy(part).as_ref()))
        .collect())
}

fn classify_files(
    repo: &Path,
    paths: &[PathBuf],
    skip: &SkipGlobs,
    cache_dir: &Path,
    refresh: bool,
) -> Result<(Vec<(PathBuf, String)>, usize)> {
    let cache_file = cache_dir.join("file-classes.json");
    let old: FileClassCache = if refresh || !cache_file.exists() {
        FileClassCache {
            format_version: FORMAT_VERSION,
            files: BTreeMap::new(),
        }
    } else {
        read_json(&cache_file)?
    };
    let results = paths
        .par_iter()
        .map(|path| {
            let metadata = fs::metadata(path)?;
            let modified = modified_ns(&metadata.modified()?);
            let key = slash_relative(repo, path);
            if let Some(cached) = old.files.get(&key)
                && cached.size == metadata.len()
                && cached.modified_ns == modified
            {
                return Ok((path.clone(), cached.class.clone(), cached.clone()));
            }
            let class = classify_file(path)?;
            Ok((
                path.clone(),
                class.clone(),
                CachedFileClass {
                    size: metadata.len(),
                    modified_ns: modified,
                    class,
                },
            ))
        })
        .collect::<Result<Vec<_>>>()?;
    let mut cache = FileClassCache {
        format_version: FORMAT_VERSION,
        files: BTreeMap::new(),
    };
    let mut output = Vec::new();
    let mut skipped_count = 0;
    for (path, class, item) in results {
        let relative = slash_relative(repo, &path);
        cache.files.insert(relative.clone(), item);
        if skip.matching(&relative).is_some() {
            skipped_count += 1;
        }
        output.push((path, class));
    }
    write_json_atomic_if_changed(&cache_file, &cache)?;
    Ok((output, skipped_count))
}

fn classify_file(path: &Path) -> Result<String> {
    let mut bytes = Vec::with_capacity(8192);
    File::open(path)?.take(8192).read_to_end(&mut bytes)?;
    if is_binary(&bytes) {
        return Ok("binary".to_string());
    }
    let extension = path
        .extension()
        .and_then(|x| x.to_str())
        .unwrap_or_default()
        .to_ascii_lowercase();
    if [
        "c", "cc", "cpp", "cxx", "c++", "h", "hh", "hpp", "hxx", "inl", "ipp", "tlh", "tli",
    ]
    .contains(&extension.as_str())
    {
        Ok("cpp".to_string())
    } else {
        Ok("other_text".to_string())
    }
}

fn is_binary(bytes: &[u8]) -> bool {
    if !bytes.contains(&0) {
        return false;
    }
    if bytes.starts_with(&[0xff, 0xfe]) || bytes.starts_with(&[0xfe, 0xff]) {
        return false;
    }
    !looks_like_utf16(bytes)
}

/// UTF-16 without a BOM. `bytes` is the first 8 KiB of the file, or the whole file when it is
/// shorter. The NUL bytes sit on one side of the code units only (the high byte of ASCII
/// characters), and the code units are mostly characters of ordinary text. A small binary file can
/// have its few NUL bytes on one side by chance, so the parity alone is not enough.
fn looks_like_utf16(bytes: &[u8]) -> bool {
    const PREFIX: usize = 8192;
    if bytes.len() < PREFIX && bytes.len() % 2 == 1 {
        return false;
    }
    let units = &bytes[..bytes.len() / 2 * 2];
    let even_nul = units.iter().step_by(2).any(|byte| *byte == 0);
    let odd_nul = units.iter().skip(1).step_by(2).any(|byte| *byte == 0);
    if even_nul == odd_nul || units.len() < 8 {
        return false;
    }
    let little_endian = odd_nul;
    let total = units.len() / 2;
    let text = units
        .as_chunks::<2>()
        .0
        .iter()
        .map(|pair| {
            if little_endian {
                u16::from_le_bytes(*pair)
            } else {
                u16::from_be_bytes(*pair)
            }
        })
        .filter(|unit| is_text_unit(*unit))
        .count();
    text * 10 >= total * 9
}

/// Code units of the text this tool meets: ASCII, Latin, punctuation and symbols, Japanese, the
/// full-width forms, and surrogates (characters outside the Basic Multilingual Plane).
fn is_text_unit(unit: u16) -> bool {
    matches!(
        unit,
        0x09 | 0x0a | 0x0c | 0x0d
            | 0x20..=0x7e
            | 0xa0..=0x24f
            | 0x2000..=0x206f
            | 0x2190..=0x21ff
            | 0x2500..=0x25ff
            | 0x3000..=0x30ff
            | 0x3400..=0x4dbf
            | 0x4e00..=0x9fff
            | 0xd800..=0xdfff
            | 0xf900..=0xfaff
            | 0xff00..=0xffef
    )
}

fn lazy_status(
    root: &Path,
    repo: &Path,
    settings: &RepoSettings,
    files: &[PathBuf],
    refresh: bool,
) -> Result<LazyStatus> {
    let cache_file = root
        .join("repos")
        .join(&settings.id)
        .join("cache/lazymsbuild.json");
    let key = lazy_fingerprint(repo, files)?;
    if !refresh
        && let Ok(cache) = read_json::<LazyCache>(&cache_file)
        && cache.key == key
        && let Some(status) = cache.status
        && database_fingerprint(&status)? == cache.database_key
    {
        let mut status = status;
        let path = run_lazy_optional(repo, &["path"])?;
        apply_editor_path(&mut status, path);
        return Ok(status);
    }
    let status_value = run_lazy(repo, &["status", "--all-solutions"])?;
    let mut status: LazyStatus =
        serde_json::from_value(status_value).context("invalid lazymsbuild status --json output")?;
    let path = run_lazy_optional(repo, &["path"])?;
    apply_editor_path(&mut status, path.clone());
    write_json_atomic(
        &cache_file,
        &LazyCache {
            key,
            database_key: database_fingerprint(&status)?,
            status: Some(status.clone()),
            path,
        },
    )?;
    Ok(status)
}

pub(crate) fn cached_profile_folder(
    root: &Path,
    settings: &RepoSettings,
    unit: &str,
    profile: &str,
) -> Option<PathBuf> {
    let cache_file = root
        .join("repos")
        .join(&settings.id)
        .join("cache/lazymsbuild.json");
    let cache: LazyCache = read_json(&cache_file).ok()?;
    let status = cache.status?;
    for solution in status.solutions {
        let solution_path = PathBuf::from(&solution.path);
        let repo = Path::new(&settings.path);
        let relative = if path_under(&solution_path, repo) {
            slash_relative(repo, &solution_path)
        } else {
            relative_display(&solution_path)
        };
        if relative == unit
            && let Some(found) = solution
                .profiles
                .into_iter()
                .find(|candidate| candidate.profile == profile)
        {
            return Some(PathBuf::from(found.folder));
        }
    }
    None
}

/// Marks the editor's pattern: the solution and profile `lazymsbuild path` reports. lazymsbuild
/// keeps an active profile per solution, but the editor reads one database per repository; when
/// `path` cannot tell which (several solutions and none chosen yet), no pattern is active.
fn apply_editor_path(status: &mut LazyStatus, path: Option<serde_json::Value>) {
    let current = path.as_ref().and_then(|path| {
        Some((
            path.get("solution")?.as_str()?.to_string(),
            path.get("profile")?.as_str()?.to_string(),
        ))
    });
    for solution in &mut status.solutions {
        let solution_matches = current.as_ref().is_some_and(|(solution_path, _)| {
            paths_equal(Path::new(&solution.path), Path::new(solution_path))
        });
        for profile in &mut solution.profiles {
            profile.active = solution_matches
                && current
                    .as_ref()
                    .is_some_and(|(_, profile_name)| &profile.profile == profile_name);
        }
    }
}

fn pattern_is_new(settings: &RepoSettings, unit: &str, profile: &str) -> bool {
    !settings.seen.contains(&format!("{unit}|{profile}"))
}

fn lazy_fingerprint(repo: &Path, files: &[PathBuf]) -> Result<String> {
    let mut hasher = Sha256::new();
    for path in files.iter().filter(|path| {
        path.extension()
            .and_then(|x| x.to_str())
            .is_some_and(|ext| {
                ["sln", "slnx", "vcxproj", "vcxitems", "props", "targets"]
                    .iter()
                    .any(|candidate| ext.eq_ignore_ascii_case(candidate))
            })
    }) {
        hash_file_fingerprint(&mut hasher, path)?;
    }
    let executable = executable_path(&lazymsbuild_executable());
    if executable.exists() {
        hash_file_fingerprint(&mut hasher, &executable)?;
    }
    hasher.update(display_path(repo));
    Ok(format!("{:x}", hasher.finalize()))
}

fn hash_file_fingerprint(hasher: &mut Sha256, path: &Path) -> Result<()> {
    hasher.update(display_path(path));
    let metadata = fs::metadata(path)?;
    hasher.update(metadata.len().to_le_bytes());
    hasher.update(modified_ns(&metadata.modified()?).to_le_bytes());
    Ok(())
}

fn run_lazy(repo: &Path, arguments: &[&str]) -> Result<serde_json::Value> {
    let output = command(lazymsbuild_executable())
        .arg("--json")
        .arg("-C")
        .arg(repo)
        .args(arguments)
        .output()
        .with_context(|| "cannot run lazymsbuild")?;
    if !output.status.success() {
        anyhow::bail!(
            "lazymsbuild failed in {}: {}",
            repo.display(),
            String::from_utf8_lossy(&output.stderr).trim()
        );
    }
    serde_json::from_slice(&output.stdout).context("invalid JSON from lazymsbuild")
}

fn run_lazy_optional(repo: &Path, arguments: &[&str]) -> Result<Option<serde_json::Value>> {
    let output = command(lazymsbuild_executable())
        .arg("--json")
        .arg("-C")
        .arg(repo)
        .args(arguments)
        .output()
        .with_context(|| "cannot run lazymsbuild")?;
    if !output.status.success() {
        return Ok(None);
    }
    Ok(Some(
        serde_json::from_slice(&output.stdout).context("invalid JSON from lazymsbuild")?,
    ))
}

fn executable_path(command: &Path) -> PathBuf {
    if command.components().count() > 1 || command.is_absolute() {
        return absolute(command).unwrap_or_else(|_| command.to_path_buf());
    }
    let name = command.as_os_str();
    std::env::var_os("PATH")
        .into_iter()
        .flat_map(|path| std::env::split_paths(&path).collect::<Vec<_>>())
        .map(|directory| directory.join(name))
        .find(|candidate| candidate.is_file())
        .unwrap_or_else(|| command.to_path_buf())
}

fn effective_policy(
    settings: &RepoSettings,
    unit: &str,
    profile: Option<&str>,
) -> (Policy, Option<String>) {
    if let Some(profile) = profile
        && let Some(setting) = settings.patterns.get(&format!("{unit}|{profile}"))
    {
        return (setting.policy.clone(), setting.reason.clone());
    }
    if let Some(setting) = settings.units.get(unit) {
        return (setting.policy.clone(), setting.reason.clone());
    }
    (Policy::Target, None)
}

fn summarize_database(
    database: &Path,
    repo: &Path,
    all_settings: &[RepoSettings],
    global: &GlobalSettings,
    cache_dir: &Path,
    refresh: bool,
) -> Result<PatternFiles> {
    let metadata = fs::metadata(database)?;
    let modified = modified_ns(&metadata.modified()?);
    let key = display_path(database);
    let cache_file = cache_dir.join("databases.json");
    let cache = if !refresh && cache_file.exists() {
        read_json::<DatabaseCache>(&cache_file).unwrap_or_default()
    } else {
        DatabaseCache::default()
    };
    let context_key = database_context(all_settings, global);
    if let Some(old) = cache.files.get(&key)
        && old.size == metadata.len()
        && old.modified_ns == modified
        && old.context_key == context_key
        && old.analysis_version == 1
    {
        return Ok(old.files.clone());
    }
    let entries: Vec<CompileEntry> = serde_json::from_slice(&fs::read(database)?)?;
    let (files, repository_files) = analyse_compile_entries(&entries, repo, all_settings, global);
    let mut cache = cache;
    cache.format_version = FORMAT_VERSION;
    cache.files.insert(
        key,
        CachedDatabase {
            size: metadata.len(),
            modified_ns: modified,
            context_key,
            analysis_version: 1,
            repository_files,
            files: files.clone(),
        },
    );
    write_json_atomic_if_changed(&cache_file, &cache)?;
    Ok(files)
}

#[derive(Clone, Deserialize)]
struct CompileEntry {
    #[serde(default)]
    directory: String,
    file: String,
    #[serde(default)]
    arguments: Option<Vec<String>>,
    #[serde(default)]
    command: Option<String>,
}

fn analyse_compile_entries(
    entries: &[CompileEntry],
    repo: &Path,
    all_settings: &[RepoSettings],
    global: &GlobalSettings,
) -> (PatternFiles, Vec<String>) {
    let sdk_env = program_files_roots();
    let repo_key = path_key(repo);
    let mut repository_files = HashSet::new();
    let mut seen_includes = HashSet::new();
    let mut translation_units = 0;
    #[derive(Default)]
    struct OutsideGroup {
        translation_units: usize,
        includes: BTreeSet<String>,
        folders: BTreeSet<String>,
        repo_ids: BTreeMap<String, String>,
    }
    let mut grouped: BTreeMap<String, OutsideGroup> = ["registered", "toolchain", "sdk", "other"]
        .into_iter()
        .map(|kind| (kind.to_string(), OutsideGroup::default()))
        .collect();
    for entry in entries {
        let directory = if Path::new(&entry.directory).is_absolute() {
            PathBuf::from(&entry.directory)
        } else {
            repo.join(&entry.directory)
        };
        let file = resolve_path(&directory, &entry.file);
        let file_key = path_key(&file);
        if key_is_under(&file_key, &repo_key) {
            translation_units += 1;
            repository_files.insert(file_key);
        } else {
            let kind = classify_outside_with_sdk(&file, repo, all_settings, global, &sdk_env);
            let item = grouped.get_mut(&kind).expect("all kinds exist");
            item.translation_units += 1;
            if let Some(parent) = file.parent() {
                let parent = display_path(parent);
                item.folders.insert(parent.clone());
                if let Some(id) = registered_id(&file, repo, all_settings) {
                    item.repo_ids.insert(parent, id);
                }
            }
        }
        for include in include_directories(entry, &directory) {
            let key = path_key(&include);
            if seen_includes.insert(key.clone()) && !key_is_under(&key, &repo_key) {
                let kind =
                    classify_outside_with_sdk(&include, repo, all_settings, global, &sdk_env);
                let item = grouped.get_mut(&kind).expect("all kinds exist");
                item.includes.insert(display_path(&include));
                let folder = display_path(&include);
                item.folders.insert(folder.clone());
                if let Some(id) = registered_id(&include, repo, all_settings) {
                    item.repo_ids.insert(folder, id);
                }
            }
        }
    }
    let outside_repo = grouped
        .into_iter()
        .map(|(kind, group)| {
            (
                kind,
                OutsideCount {
                    translation_units: group.translation_units,
                    include_folders: group.includes.len(),
                    folders: group.folders.into_iter().take(20).collect(),
                    repo_ids: group.repo_ids,
                },
            )
        })
        .collect();
    let mut repository_files: Vec<_> = repository_files.into_iter().collect();
    repository_files.sort_unstable();
    (
        PatternFiles {
            translation_units,
            outside_repo,
            read: None,
        },
        repository_files,
    )
}

fn include_directories(entry: &CompileEntry, directory: &Path) -> Vec<PathBuf> {
    let arguments = entry
        .arguments
        .clone()
        .unwrap_or_else(|| split_command(entry.command.as_deref().unwrap_or_default()));
    let mut values = Vec::new();
    let mut index = 0;
    while index < arguments.len() {
        let argument = &arguments[index];
        let mut joined = None;
        for flag in [
            "/external:I",
            "-external:I",
            "/imsvc",
            "-imsvc",
            "/I",
            "-I",
            "-isystem",
        ] {
            if let Some(value) = argument.strip_prefix(flag) {
                if !value.is_empty() {
                    joined = Some(value.to_string());
                }
                break;
            }
        }
        if let Some(value) = joined {
            values.extend(
                value
                    .split(';')
                    .filter(|x| !x.is_empty())
                    .map(|x| resolve_path(directory, x)),
            );
        } else if [
            "/external:I",
            "-external:I",
            "/imsvc",
            "-imsvc",
            "/I",
            "-I",
            "-isystem",
        ]
        .contains(&argument.as_str())
            && index + 1 < arguments.len()
        {
            index += 1;
            values.extend(
                arguments[index]
                    .split(';')
                    .filter(|x| !x.is_empty())
                    .map(|x| resolve_path(directory, x)),
            );
        }
        index += 1;
    }
    values
}

fn split_command(command: &str) -> Vec<String> {
    let mut result = Vec::new();
    let mut current = String::new();
    let mut quoted = false;
    let mut backslashes = 0;
    for character in command.chars() {
        match character {
            '\\' => {
                backslashes += 1;
            }
            '"' if backslashes % 2 == 1 => {
                current.extend(std::iter::repeat_n('\\', backslashes / 2));
                current.push('"');
                backslashes = 0;
            }
            '"' => {
                current.extend(std::iter::repeat_n('\\', backslashes));
                backslashes = 0;
                quoted = !quoted;
            }
            character if character.is_whitespace() && !quoted => {
                current.extend(std::iter::repeat_n('\\', backslashes));
                backslashes = 0;
                if !current.is_empty() {
                    result.push(std::mem::take(&mut current));
                }
            }
            _ => {
                current.extend(std::iter::repeat_n('\\', backslashes));
                backslashes = 0;
                current.push(character);
            }
        }
    }
    current.extend(std::iter::repeat_n('\\', backslashes));
    if !current.is_empty() {
        result.push(current);
    }
    result
}

fn resolve_path(directory: &Path, value: &str) -> PathBuf {
    let path = Path::new(value);
    if path.is_absolute() {
        normalize_path(path)
    } else {
        normalize_path(&directory.join(path))
    }
}

fn registered_id(path: &Path, own_repo: &Path, settings: &[RepoSettings]) -> Option<String> {
    settings
        .iter()
        .find(|setting| {
            !paths_equal(Path::new(&setting.path), own_repo)
                && path_under(path, Path::new(&setting.path))
        })
        .map(|setting| setting.id.clone())
}

#[cfg(test)]
fn classify_outside(
    path: &Path,
    own_repo: &Path,
    settings: &[RepoSettings],
    global: &GlobalSettings,
) -> String {
    classify_outside_with_sdk(path, own_repo, settings, global, &program_files_roots())
}

fn classify_outside_with_sdk(
    path: &Path,
    own_repo: &Path,
    settings: &[RepoSettings],
    global: &GlobalSettings,
    sdk_env: &[PathBuf],
) -> String {
    if settings.iter().any(|setting| {
        !paths_equal(Path::new(&setting.path), own_repo)
            && path_under(path, Path::new(&setting.path))
    }) {
        return "registered".to_string();
    }
    let lower = display_path(path).to_lowercase();
    if lower.contains("\\windows kits\\")
        || lower.contains("\\microsoft visual studio\\")
        || is_clang_resource_path(&lower)
        || global
            .toolchain_roots
            .iter()
            .any(|root| path_under(path, Path::new(root)))
    {
        return "toolchain".to_string();
    }
    if global
        .sdk_roots
        .iter()
        .any(|root| path_under(path, Path::new(root)))
        || sdk_env.iter().any(|root| path_under(path, root))
    {
        return "sdk".to_string();
    }
    "other".to_string()
}

/// clang's own headers (`<install>\lib\clang\<version>\include\stdarg.h`, ...), which clangd adds
/// to every translation unit wherever clangd is installed (Mason, LLVM, Visual Studio).
fn is_clang_resource_path(lower: &str) -> bool {
    lower.split("\\lib\\clang\\").skip(1).any(|rest| {
        let mut parts = rest.split('\\');
        parts.next().is_some_and(|version| {
            !version.is_empty() && version.chars().all(|c| c.is_ascii_digit() || c == '.')
        }) && parts.next() == Some("include")
    })
}

fn program_files_roots() -> Vec<PathBuf> {
    ["ProgramFiles", "ProgramFiles(x86)", "ProgramData"]
        .into_iter()
        .filter_map(|name| std::env::var_os(name).map(PathBuf::from))
        .collect()
}

fn summarize_index(database: &Path, cache_dir: &Path) -> Result<Option<IndexSummary>> {
    let folder = database.parent().context("database has no parent")?;
    let index = folder.join(".cache/clangd/index");
    let marker_path = folder.join(".cache/clangd/repoprobe-index.json");
    let index_modified_ns = metadata_modified_ns(&index);
    let marker_modified_ns = metadata_modified_ns(&marker_path);
    let database_modified_ns = metadata_modified_ns(database);
    let key = display_path(database);
    let cache_file = cache_dir.join("indexes.json");
    let mut cache: IndexCache = if cache_file.exists() {
        read_json(&cache_file).unwrap_or_default()
    } else {
        IndexCache::default()
    };
    let cached = cache.indexes.get(&key).filter(|cached| {
        cached.index_modified_ns == index_modified_ns
            && cached.marker_modified_ns == marker_modified_ns
            && cached.database_modified_ns == database_modified_ns
    });
    let scan = if let Some(cached) = cached {
        cached.clone()
    } else {
        let mut files = 0;
        let mut latest = SystemTime::UNIX_EPOCH;
        if index.exists() {
            for entry in walkdir::WalkDir::new(&index).into_iter().flatten() {
                if entry.file_type().is_file()
                    && entry
                        .path()
                        .extension()
                        .and_then(|x| x.to_str())
                        .is_some_and(|extension| extension.eq_ignore_ascii_case("idx"))
                {
                    files += 1;
                    if let Ok(metadata) = entry.metadata()
                        && let Ok(time) = metadata.modified()
                    {
                        latest = latest.max(time);
                    }
                }
            }
        }
        let scan = CachedIndex {
            index_modified_ns,
            marker_modified_ns,
            database_modified_ns,
            files,
            latest_ns: modified_ns(&latest),
            at: system_time_rfc3339(latest),
        };
        cache.format_version = FORMAT_VERSION;
        cache.indexes.insert(key, scan.clone());
        write_json_atomic_if_changed(&cache_file, &cache)?;
        scan
    };
    if scan.files == 0 {
        return Ok(None);
    }
    let marker: Option<IndexMarker> = if marker_path.exists() {
        let marker: IndexMarker = read_json(&marker_path)?;
        if marker.format_version != FORMAT_VERSION {
            eprintln!(
                "warning: ignoring index marker {} with unsupported format version {}",
                marker_path.display(),
                marker.format_version
            );
            None
        } else {
            Some(marker)
        }
    } else {
        None
    };
    let state = if let Some(marker) = marker.as_ref() {
        if marker.database_modified_ns == database_modified_ns {
            "ready"
        } else {
            "stale"
        }
    } else if !database.exists() {
        "ready"
    } else if scan.latest_ns < database_modified_ns {
        "stale"
    } else {
        "ready"
    };
    Ok(Some(IndexSummary {
        state: state.to_string(),
        files: scan.files,
        at: scan.at,
        by_repoprobe: marker.is_some(),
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
        digest_mode: String::new(),
        version: None,
        unreadable_shards: 0,
        error: None,
    }))
}

pub(crate) fn index_is_stale(database: &Path, cache_dir: &Path) -> Result<bool> {
    Ok(summarize_index(database, cache_dir)?.is_none_or(|summary| summary.state == "stale"))
}

fn metadata_modified_ns(path: &Path) -> u128 {
    fs::metadata(path)
        .and_then(|metadata| metadata.modified())
        .map(|modified| modified_ns(&modified))
        .unwrap_or(0)
}

fn repository_totals(
    repo: &Path,
    classes: &[(PathBuf, String)],
    skip: &SkipGlobs,
    units: &[UnitStatus],
    cache_dir: &Path,
    refresh: bool,
) -> Result<(usize, usize)> {
    let cache_file = cache_dir.join("totals.json");
    let key = totals_fingerprint(repo, classes, skip, units)?;
    if !refresh && cache_file.exists() {
        let cache: TotalsCache = read_json(&cache_file)?;
        if cache.key == key {
            return Ok((
                cache.analysed_translation_units,
                cache.cpp_sources_not_in_any_target_database,
            ));
        }
    }
    let target_databases = units
        .iter()
        .flat_map(|unit| &unit.patterns)
        .filter(|pattern| pattern.policy == Policy::Target)
        .filter_map(|pattern| pattern.db.as_ref())
        .map(|database| database.path.as_str())
        .collect::<BTreeSet<_>>();
    let database_cache_file = cache_dir.join("databases.json");
    let target_files =
        if let Some(files) = cached_repository_files(&database_cache_file, &target_databases)? {
            files
        } else {
            let mut files = HashSet::new();
            files.extend(
                target_databases
                    .into_iter()
                    .map(fs::read)
                    .collect::<std::io::Result<Vec<_>>>()?
                    .into_iter()
                    .map(|bytes| serde_json::from_slice::<Vec<CompileEntry>>(&bytes))
                    .collect::<serde_json::Result<Vec<_>>>()?
                    .into_iter()
                    .flatten()
                    .filter_map(|entry| {
                        let directory = if Path::new(&entry.directory).is_absolute() {
                            PathBuf::from(&entry.directory)
                        } else {
                            repo.to_path_buf()
                        };
                        let file = resolve_path(&directory, &entry.file);
                        path_under(&file, repo).then_some(path_key(&file))
                    }),
            );
            files
        };
    let analysed = target_files.len();
    let cpp_sources = classes
        .iter()
        .filter(|(path, class)| {
            class == "cpp"
                && skip.matching(&slash_relative(repo, path)).is_none()
                && path
                    .extension()
                    .and_then(|x| x.to_str())
                    .is_some_and(|extension| {
                        ["c", "cc", "cpp", "cxx", "c++"]
                            .iter()
                            .any(|candidate| extension.eq_ignore_ascii_case(candidate))
                    })
        })
        .filter(|(path, _)| !target_files.contains(&path_key(path)))
        .count();
    write_json_atomic_if_changed(
        &cache_file,
        &TotalsCache {
            key,
            analysed_translation_units: analysed,
            cpp_sources_not_in_any_target_database: cpp_sources,
        },
    )?;
    Ok((analysed, cpp_sources))
}

fn cached_repository_files(
    cache_file: &Path,
    databases: &BTreeSet<&str>,
) -> Result<Option<HashSet<String>>> {
    if databases.is_empty() {
        return Ok(Some(HashSet::new()));
    }
    if !cache_file.exists() {
        return Ok(None);
    }
    let cache: DatabaseCache = read_json(cache_file)?;
    let mut files = HashSet::new();
    for database in databases {
        let Some(entry) = cache.files.get(*database) else {
            return Ok(None);
        };
        if entry.analysis_version != 1 {
            return Ok(None);
        }
        files.extend(entry.repository_files.iter().cloned());
    }
    Ok(Some(files))
}

fn key_is_under(path: &str, root: &str) -> bool {
    path == root
        || (path.len() > root.len()
            && path.starts_with(root)
            && path
                .as_bytes()
                .get(root.len())
                .is_some_and(|byte| *byte == b'\\' || *byte == b'/'))
}

fn totals_fingerprint(
    repo: &Path,
    classes: &[(PathBuf, String)],
    skip: &SkipGlobs,
    units: &[UnitStatus],
) -> Result<String> {
    let mut hasher = Sha256::new();
    hasher.update(display_path(repo));
    for pattern in &skip.patterns {
        hasher.update(pattern);
        hasher.update([0]);
    }
    for (path, class) in classes {
        hasher.update(slash_relative(repo, path));
        hasher.update([0]);
        hasher.update(class);
        hasher.update([0]);
    }
    let mut databases = units
        .iter()
        .flat_map(|unit| &unit.patterns)
        .filter(|pattern| pattern.policy == Policy::Target)
        .filter_map(|pattern| pattern.db.as_ref())
        .map(|database| database.path.as_str())
        .collect::<Vec<_>>();
    databases.sort_unstable();
    databases.dedup();
    for database in databases {
        let path = Path::new(database);
        hasher.update(database);
        if path.exists() {
            hash_file_fingerprint(&mut hasher, path)?;
        } else {
            hasher.update(b"missing");
        }
    }
    Ok(format!("{:x}", hasher.finalize()))
}

#[cfg(test)]
fn matching_skip_glob(relative: &str, globs: &[String]) -> Result<Option<String>> {
    for pattern in globs {
        if Glob::new(pattern)?.compile_matcher().is_match(relative) {
            return Ok(Some(pattern.clone()));
        }
    }
    Ok(None)
}

pub fn find_orphans(root: &Path) -> Result<Vec<Orphan>> {
    let settings = all_repo_settings(root)?;
    let list = workspace_list(root)?;
    let mut used = BTreeSet::new();
    for workspace in list.workspaces {
        if let Ok((_, paths)) = parse_workspace(Path::new(&workspace.file)) {
            for path in paths {
                if let Some(setting) = folder_id(root, &settings, &path) {
                    used.insert(setting);
                }
            }
        }
    }
    let mut orphans = Vec::new();
    let repos = root.join("repos");
    if repos.exists() {
        for entry in fs::read_dir(repos)? {
            let entry = entry?;
            if !entry.file_type()?.is_dir() {
                continue;
            }
            let id = entry.file_name().to_string_lossy().to_string();
            let setting = settings.iter().find(|item| item.id == id);
            let (path, reason) = match setting {
                None => (None, "repos ID has no settings file".to_string()),
                Some(setting) if !Path::new(&setting.path).exists() => (
                    Some(setting.path.clone()),
                    "settings path does not exist".to_string(),
                ),
                Some(setting) if !used.contains(&id) => (
                    Some(setting.path.clone()),
                    "repository is not in any registered workspace".to_string(),
                ),
                Some(_) => continue,
            };
            orphans.push(Orphan {
                id,
                path,
                reason,
                size: directory_size(&entry.path())?,
            });
        }
    }
    orphans.sort_by(|a, b| a.id.cmp(&b.id));
    orphans.dedup_by(|a, b| a.id == b.id);
    Ok(orphans)
}

pub fn delete_orphan(root: &Path, id: &str) -> Result<()> {
    if !find_orphans(root)?.iter().any(|orphan| orphan.id == id) {
        anyhow::bail!("'{id}' is not an orphan");
    }
    let path = root.join("repos").join(id);
    if path.exists() {
        fs::remove_dir_all(path)?;
    }
    Ok(())
}

fn directory_size(path: &Path) -> Result<u64> {
    let mut size = 0;
    for entry in walkdir::WalkDir::new(path) {
        let entry = entry?;
        if entry.file_type().is_file() {
            size += entry.metadata()?.len();
        }
    }
    Ok(size)
}

fn modified_ns(time: &SystemTime) -> u128 {
    time.duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_nanos()
}

fn database_fingerprint(status: &LazyStatus) -> Result<String> {
    let mut hasher = Sha256::new();
    for profile in status
        .solutions
        .iter()
        .flat_map(|solution| &solution.profiles)
    {
        let path = Path::new(&profile.folder).join("compile_commands.json");
        hasher.update(display_path(&path));
        if path.exists() {
            hash_file_fingerprint(&mut hasher, &path)?;
        } else {
            hasher.update(b"missing");
        }
    }
    Ok(format!("{:x}", hasher.finalize()))
}

fn database_context(settings: &[RepoSettings], global: &GlobalSettings) -> String {
    let mut hasher = Sha256::new();
    for setting in settings {
        hasher.update(path_key(Path::new(&setting.path)));
        hasher.update(&setting.id);
    }
    for root in &global.sdk_roots {
        hasher.update(path_key(Path::new(root)));
    }
    for root in &global.toolchain_roots {
        hasher.update(path_key(Path::new(root)));
    }
    format!("{:x}", hasher.finalize())
}

fn system_time_rfc3339(time: SystemTime) -> String {
    let datetime: chrono::DateTime<chrono::Local> = time.into();
    datetime.to_rfc3339_opts(chrono::SecondsFormat::Millis, false)
}

pub fn metadata_time(path: &Path) -> Result<String> {
    Ok(system_time_rfc3339(fs::metadata(path)?.modified()?))
}

fn folder_id(root: &Path, settings: &[RepoSettings], path: &Path) -> Option<String> {
    folder_is_registered(settings, path).or_else(|| {
        settings
            .iter()
            .find(|setting| {
                moved_from(root, &setting.id)
                    .iter()
                    .any(|old| paths_equal(old, path))
            })
            .map(|setting| setting.id.clone())
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::thread;
    use std::time::Duration;
    use tempfile::tempdir;

    fn settings(id: &str, path: &str) -> RepoSettings {
        RepoSettings {
            format_version: FORMAT_VERSION,
            id: id.to_string(),
            path: path.to_string(),
            skip_folders: Vec::new(),
            units: BTreeMap::new(),
            patterns: BTreeMap::new(),
            seen: Vec::new(),
        }
    }

    #[test]
    fn classifies_utf16_as_text_and_binary_headers_as_binary() {
        let temp = tempdir().unwrap();
        let text = temp.path().join("text.hpp");
        let text_no_bom = temp.path().join("no-bom.h");
        let japanese_no_bom = temp.path().join("japanese.rc");
        let binary = temp.path().join("binary.h");
        fs::write(&text, b"\xff\xfea\0b\0").unwrap();
        fs::write(&text_no_bom, b"a\0b\0c\0d\0").unwrap();
        let japanese = "日本語のリソース\n"
            .encode_utf16()
            .flat_map(u16::to_le_bytes);
        fs::write(&japanese_no_bom, japanese.collect::<Vec<_>>()).unwrap();
        fs::write(&binary, b"a\0bc\0d").unwrap();
        assert_eq!(classify_file(&text).unwrap(), "cpp");
        assert_eq!(classify_file(&text_no_bom).unwrap(), "cpp");
        assert_eq!(classify_file(&japanese_no_bom).unwrap(), "other_text");
        assert_eq!(classify_file(&binary).unwrap(), "binary");

        let big_endian = temp.path().join("big-endian.txt");
        let text = "STRINGTABLE\r\nBEGIN\r\n  IDS_TITLE \"表示\"\r\nEND\r\n";
        fs::write(
            &big_endian,
            text.encode_utf16()
                .flat_map(u16::to_be_bytes)
                .collect::<Vec<_>>(),
        )
        .unwrap();
        assert_eq!(classify_file(&big_endian).unwrap(), "other_text");
    }

    #[test]
    fn small_binaries_with_nul_bytes_on_one_side_stay_binary() {
        // The fixture's images: 33 bytes, a PNG signature, one NUL byte.
        let mut png = b"\x89PNG\r\n\x1a\n\x00\x9a\x89\x4c\xff\x53\xb1\x3c".to_vec();
        png.extend_from_slice(
            b"\x0f\x81\x2f\xc5\xfe\x1a\xae\x51\x12\x34\x56\x78\x9a\xbc\xde\xf0\x11",
        );
        assert_eq!(png.len(), 33);
        assert!(is_binary(&png));
        // An even length with NUL bytes on one side only, but control characters, not text.
        let controls = [1u8, 0, 2, 0, 3, 0, 4, 0, 5, 0, 6, 0, 7, 0, 8, 0];
        assert!(is_binary(&controls));
        // Random bytes with NUL bytes on one side only.
        let noise = [
            0x3e, 0x00, 0x87, 0x58, 0x07, 0xf2, 0xf4, 0x1d, 0x41, 0x7d, 0x75, 0x9c, 0xd5, 0x26,
            0x19, 0xec, 0x27, 0xfd, 0x35, 0xaa, 0xcf, 0x3e, 0x69, 0xe1,
        ];
        assert!(is_binary(&noise));
    }

    #[test]
    fn matches_repository_relative_skip_globs() {
        assert_eq!(
            matching_skip_glob("third_party/zlib/z.sln", &["third_party/**".to_string()])
                .unwrap()
                .as_deref(),
            Some("third_party/**")
        );
        assert!(
            matching_skip_glob("src/main.sln", &["third_party/**".to_string()])
                .unwrap()
                .is_none()
        );
    }

    #[test]
    fn index_marker_overrides_old_shard_time_and_tracks_database_changes() {
        let temp = tempdir().unwrap();
        let folder = temp.path().join("profile");
        let index = folder.join(".cache/clangd/index");
        fs::create_dir_all(&index).unwrap();
        fs::write(index.join("one.idx"), b"index").unwrap();
        thread::sleep(Duration::from_millis(20));
        let database = folder.join("compile_commands.json");
        fs::write(&database, b"[]").unwrap();
        let modified = modified_ns(&fs::metadata(&database).unwrap().modified().unwrap());
        let summary = summarize_index(&database, temp.path()).unwrap().unwrap();
        assert_eq!(summary.state, "stale");
        assert!(!summary.by_repoprobe);

        let marker = IndexMarker {
            format_version: FORMAT_VERSION,
            database_modified_ns: modified,
            finished_at: now_rfc3339(),
            files: 1,
            clangd: IndexMarkerClangd {
                path: "clangd.exe".to_string(),
                version: "test".to_string(),
            },
        };
        write_json_atomic(&folder.join(".cache/clangd/repoprobe-index.json"), &marker).unwrap();
        let summary = summarize_index(&database, temp.path()).unwrap().unwrap();
        assert_eq!(summary.state, "ready");
        assert!(summary.by_repoprobe);
        assert_eq!(summary.files, 1);
        assert!(temp.path().join("indexes.json").is_file());

        let mut unsupported = marker;
        unsupported.format_version += 1;
        write_json_atomic(
            &folder.join(".cache/clangd/repoprobe-index.json"),
            &unsupported,
        )
        .unwrap();
        let summary = summarize_index(&database, temp.path()).unwrap().unwrap();
        assert_eq!(summary.state, "stale");
        assert!(!summary.by_repoprobe);

        thread::sleep(Duration::from_millis(20));
        fs::write(&database, b"[{}]").unwrap();
        assert!(index_is_stale(&database, temp.path()).unwrap());
    }

    #[test]
    fn extracts_joined_separate_and_windows_quoted_includes() {
        let directory = Path::new(r"C:\repo\build");
        let entry = CompileEntry {
            directory: directory.to_string_lossy().to_string(),
            file: "main.cpp".to_string(),
            arguments: Some(vec![
                "/Ione".into(),
                "-I".into(),
                "two".into(),
                "/external:Ithree;four".into(),
                "-isystem".into(),
                r"C:\Program Files\SDK".into(),
            ]),
            command: None,
        };
        let values = include_directories(&entry, directory);
        assert_eq!(values.len(), 5);
        assert!(values.iter().any(|value| value.ends_with("one")));
        assert!(values.iter().any(|value| value.ends_with("four")));

        let command = CompileEntry {
            directory: directory.to_string_lossy().to_string(),
            file: "main.cpp".to_string(),
            arguments: None,
            command: Some(r#"cl /I"relative dir" main.cpp"#.to_string()),
        };
        assert_eq!(
            include_directories(&command, directory),
            vec![directory.join("relative dir")]
        );
    }

    #[test]
    #[cfg(windows)]
    fn clang_resource_headers_are_toolchain() {
        assert!(is_clang_resource_path(
            r"c:\users\a\appdata\local\nvim-data\mason\packages\clangd\clangd_23.1.0\lib\clang\23\include\stdarg.h"
        ));
        assert!(is_clang_resource_path(
            r"d:\llvm\lib\clang\17.0.6\include\intrin.h"
        ));
        assert!(!is_clang_resource_path(r"c:\src\repo\lib\clang\notes.h"));
        assert!(!is_clang_resource_path(r"c:\src\repo\lib\clang\23\src\a.h"));
    }

    #[test]
    fn classifies_outside_registered_toolchain_sdk_and_other_paths() {
        let own = Path::new(r"C:\src\repo");
        let registered = vec![
            settings("own", r"C:\src\repo"),
            settings("sdk", r"C:\src\common"),
        ];
        let global = GlobalSettings {
            format_version: FORMAT_VERSION,
            sdk_roots: vec![r"C:\vendor-sdk".to_string()],
            toolchain_roots: vec![r"D:\toolchains".to_string()],
            clangd: None,
        };
        assert_eq!(
            classify_outside(
                Path::new(r"C:\src\common\include"),
                own,
                &registered,
                &global
            ),
            "registered"
        );
        assert_eq!(
            classify_outside(
                Path::new(r"D:\toolchains\clang\include"),
                own,
                &registered,
                &global
            ),
            "toolchain"
        );
        assert_eq!(
            classify_outside(
                Path::new(r"C:\vendor-sdk\include"),
                own,
                &registered,
                &global
            ),
            "sdk"
        );
        assert_eq!(
            classify_outside(Path::new(r"C:\outside"), own, &registered, &global),
            "other"
        );
    }

    #[test]
    fn reports_unused_repository_data_as_orphan() {
        let temp = tempdir().unwrap();
        ensure_layout(temp.path()).unwrap();
        let repo = temp.path().join("source");
        fs::create_dir(&repo).unwrap();
        let setting = settings("repo-deadbe", &display_path(&repo));
        save_repo_settings(temp.path(), &setting).unwrap();
        fs::create_dir_all(temp.path().join("repos/repo-deadbe")).unwrap();
        let orphans = find_orphans(temp.path()).unwrap();
        assert_eq!(orphans.len(), 1);
        assert_eq!(
            orphans[0].reason,
            "repository is not in any registered workspace"
        );
    }

    #[test]
    fn pattern_new_state_tracks_the_exact_unit_profile() {
        let mut repo = settings("repo", r"C:\repo");
        assert!(pattern_is_new(&repo, "Demo.sln", "Debug|x64"));
        repo.seen.push("Demo.sln|Debug|x64".to_string());
        assert!(!pattern_is_new(&repo, "Demo.sln", "Debug|x64"));
        assert!(pattern_is_new(&repo, "Demo.sln", "Release|x64"));
    }

    fn lazy_profile(name: &str, active: bool) -> LazyProfile {
        LazyProfile {
            profile: name.to_string(),
            active,
            database_exists: false,
            entries: 0,
            coverage: LazyCoverage {
                covered: 0,
                total: 0,
            },
            stale: 0,
            updated_at: None,
            folder: String::new(),
        }
    }

    #[test]
    fn only_the_editor_pattern_is_active() {
        // lazymsbuild keeps an active profile in each solution; the editor reads one of them.
        let two_solutions = || LazyStatus {
            solutions: vec![
                LazySolution {
                    path: r"C:\repo\XX.sln".to_string(),
                    active_profile: Some("Debug|x64".to_string()),
                    profiles: vec![
                        lazy_profile("Debug|x64", true),
                        lazy_profile("Release|x64", false),
                    ],
                },
                LazySolution {
                    path: r"C:\repo\YY.sln".to_string(),
                    active_profile: Some("Debug|x64".to_string()),
                    profiles: vec![lazy_profile("Debug|x64", true)],
                },
            ],
        };
        let active = |status: &LazyStatus| {
            status
                .solutions
                .iter()
                .flat_map(|solution| {
                    solution
                        .profiles
                        .iter()
                        .filter(|profile| profile.active)
                        .map(move |profile| format!("{}|{}", solution.path, profile.profile))
                })
                .collect::<Vec<_>>()
        };
        let mut unknown = two_solutions();
        apply_editor_path(&mut unknown, None);
        assert!(active(&unknown).is_empty());
        let mut chosen = two_solutions();
        apply_editor_path(
            &mut chosen,
            Some(serde_json::json!({"solution": r"C:\repo\YY.sln", "profile": "Debug|x64"})),
        );
        assert_eq!(
            active(&chosen),
            vec![r"C:\repo\YY.sln|Debug|x64".to_string()]
        );
    }
}
