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
use std::sync::Mutex;
use std::time::{SystemTime, UNIX_EPOCH};

#[derive(Clone, Debug, Serialize, Deserialize)]
struct LazyStatus {
    solutions: Vec<LazySolution>,
    #[serde(skip)]
    remembered_solution: Option<String>,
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

#[derive(Clone, Debug, Serialize, Deserialize)]
struct CheckReport {
    profile: String,
    database_exists: bool,
    #[serde(default)]
    coverage: CheckCoverage,
    #[serde(default)]
    stale: Vec<CheckStaleProject>,
    #[serde(default)]
    unreadable: BTreeMap<String, String>,
    #[serde(default)]
    projects: Vec<CheckProject>,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
struct CheckCoverage {
    covered: usize,
    total: usize,
    #[serde(default)]
    missing: Vec<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
struct CheckStaleProject {
    name: String,
    path: String,
    reason: String,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
struct CheckProject {
    name: String,
    path: String,
    builds: bool,
    #[serde(default)]
    configuration_type: Option<String>,
    #[serde(default)]
    sources: Vec<String>,
    #[serde(default)]
    excluded: Vec<String>,
    #[serde(default)]
    headers: Vec<String>,
}

#[derive(Clone, Default, Serialize, Deserialize)]
struct CheckCache {
    key: String,
    #[serde(default)]
    reports: BTreeMap<String, Vec<CheckReport>>,
    #[serde(default)]
    failed: BTreeSet<String>,
}

#[derive(Clone, Default, Serialize, Deserialize)]
struct ShortCheckCache {
    key: String,
    dependencies: ShortCheckDependencies,
    status: Option<RepoStatus>,
    repository: Option<crate::index::RepoCheckResult>,
    checks: BTreeMap<String, crate::index::CheckResult>,
}

#[derive(Clone, Default, Serialize, Deserialize)]
struct ShortCheckDependencies {
    files: BTreeSet<String>,
    directories: BTreeSet<String>,
}

#[derive(Default)]
struct LayerDependencies {
    files: BTreeSet<String>,
    directories: BTreeSet<String>,
}

struct PreparedLayer {
    entries: Vec<CompileEntry>,
    scan: crate::include_scan::IncludeScan,
}

type MirrorTranslationUnits = BTreeMap<String, (String, Vec<String>)>;

struct PatternComputation {
    status: PatternStatus,
    analysed_files: BTreeSet<String>,
    mirror_input: Option<(String, (Vec<PathBuf>, MirrorTranslationUnits))>,
    short_check: Option<(String, crate::index::CheckResult)>,
    dependencies: LayerDependencies,
}

struct PatternContext<'a> {
    root: &'a Path,
    solution_path: &'a str,
    settings: &'a RepoSettings,
    all_settings: &'a [RepoSettings],
    global: &'a GlobalSettings,
    builds: &'a BuildsFile,
    check_reports: &'a BTreeMap<String, Vec<CheckReport>>,
    repo: &'a Path,
    cache_dir: &'a Path,
    idl_stems: &'a BTreeSet<String>,
    prepared_layers: &'a BTreeMap<String, PreparedLayer>,
    /// The mirror root when the repository has a mirror config (its patterns' index is beside the
    /// mirror's database once there is one).
    mirror_repo: Option<&'a Path>,
    refresh: bool,
}

/// Where a pattern's index is: beside the database clangd reads. For a repository whose mirror
/// holds this pattern's database, the mirror's (the editor's clangd through mixenc, the agents'
/// clangd and the index job all read it there; its shards name mirror paths, `pairs` maps them).
pub(crate) struct IndexPlace {
    pub database: PathBuf,
    /// (mirror, original) folder pairs; empty when the index is beside the original database.
    pub pairs: Vec<(PathBuf, PathBuf)>,
    /// The pattern's database in lazymsbuild when `database` is the mirror's.
    pub source: Option<PathBuf>,
}

/// The index summary at its place: an index of the mirror's database is also stale when the
/// pattern's database changed after it (the mirror's follows it only when mirrored again).
pub(crate) fn summarize_index_at(
    place: &IndexPlace,
    cache_dir: &Path,
) -> Result<Option<IndexSummary>> {
    let mut summary = summarize_index(&place.database, cache_dir)?;
    if let (Some(summary), Some(source)) = (summary.as_mut(), place.source.as_ref()) {
        let marker: Option<IndexMarker> = read_json(
            &place
                .database
                .parent()
                .unwrap_or(Path::new("."))
                .join(".cache/clangd/repoprobe-index.json"),
        )
        .ok();
        let made_from = marker.and_then(|marker| marker.source_database_modified_ns);
        if made_from.is_some_and(|made_from| made_from != metadata_modified_ns(source)) {
            summary.state = "stale".to_string();
        }
    }
    Ok(summary)
}

pub(crate) fn index_place(
    mirror_repo: Option<&Path>,
    unit: &str,
    profile: &str,
    database: &Path,
) -> IndexPlace {
    if let Some(mirror_repo) = mirror_repo
        && let Some(folder) = crate::mirror::pattern_database_dir(mirror_repo, unit, profile)
    {
        return IndexPlace {
            database: folder.join("compile_commands.json"),
            pairs: crate::mirror::mirror_pairs(mirror_repo),
            source: Some(database.to_path_buf()),
        };
    }
    IndexPlace {
        database: database.to_path_buf(),
        pairs: Vec::new(),
        source: None,
    }
}

/// Whether a pattern's index (wherever it is: see `index_place`) is missing or stale.
pub(crate) fn pattern_index_is_stale(
    root: &Path,
    repo_id: &str,
    unit: &str,
    profile: &str,
    database: &Path,
) -> Result<bool> {
    let settings = resolve_setting(root, repo_id)?;
    let mirror_repo =
        crate::mirror::mirror_repo_root(root, &settings.id, Path::new(&settings.path));
    let place = index_place(mirror_repo.as_deref(), unit, profile, database);
    Ok(
        summarize_index_at(&place, &root.join("repos").join(&settings.id).join("cache"))?
            .is_none_or(|summary| summary.state == "stale"),
    )
}

static DATABASE_CACHE_LOCK: Mutex<()> = Mutex::new(());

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
    let mut list = workspace_list(root)?;
    let mut result = Vec::new();
    let mut changed = false;
    let mut settings_now = settings.to_vec();
    for registered in &mut list.workspaces {
        let file = PathBuf::from(&registered.file);
        if only.is_some_and(|only| !paths_equal(only, &file)) {
            continue;
        }
        let fingerprint = crate::workspace::workspace_fingerprint(&file);
        if fingerprint != registered.fingerprint {
            match crate::workspace::register_workspace(root, &file) {
                Ok(_) => {
                    registered.fingerprint = fingerprint;
                    settings_now = all_repo_settings(root)?;
                    changed = true;
                }
                Err(error) => {
                    result.push(WorkspaceStatus {
                        file: registered.file.clone(),
                        name: file
                            .file_stem()
                            .and_then(|x| x.to_str())
                            .unwrap_or_default()
                            .to_string(),
                        notes: vec![error.to_string()],
                        folders: Vec::new(),
                        error: crate::workspace::workspace_error(&file, &error.to_string()),
                    });
                    continue;
                }
            }
        }
        match parse_workspace(&file) {
            Ok((mut workspace, paths)) => {
                for (folder, path) in workspace.folders.iter_mut().zip(paths) {
                    folder.repo = folder_id(root, &settings_now, &path);
                }
                result.push(workspace);
            }
            Err(error) => {
                result.push(WorkspaceStatus {
                    file: registered.file.clone(),
                    name: file
                        .file_stem()
                        .and_then(|x| x.to_str())
                        .unwrap_or_default()
                        .to_string(),
                    notes: vec![error.to_string()],
                    folders: Vec::new(),
                    error: crate::workspace::workspace_error(&file, &error.to_string()),
                });
            }
        }
    }
    if changed {
        save_workspace_list(root, &list)?;
    }
    Ok(result)
}

pub fn build_status(root: &Path, workspace: Option<&Path>, refresh: bool) -> Result<Status> {
    build_status_within(root, workspace, refresh, None).map(|read| read.status)
}

/// A status and the repositories this process left half read when its wait ran out (their
/// previous result is in the status; the caller hands them to `crate::refresh::continue_reading`).
pub struct StatusRead {
    pub status: Status,
    pub abandoned: Vec<String>,
}

/// The status, waiting at most `wait` for repositories that must be read again (`None`: as long as
/// it takes). With a wait, a repository with a queued or running job, one another repoprobe is
/// reading, and one not read in time show their previous result (`previous` on the repository).
pub fn build_status_within(
    root: &Path,
    workspace: Option<&Path>,
    refresh: bool,
    wait: Option<std::time::Duration>,
) -> Result<StatusRead> {
    let _span = crate::trace::span(|| "status".to_string());
    let settings = all_repo_settings(root)?;
    let workspaces = workspace_statuses(root, workspace, &settings)?;
    let settings = all_repo_settings(root)?;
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
    let targets: Vec<RepoSettings> = settings
        .iter()
        .filter(|setting| workspace_ids.contains(&setting.id))
        .cloned()
        .collect();
    let clangd = crate::jobs::find_clangd(root)?;
    let (mut repos, abandoned) = match wait {
        None => (
            targets
                .par_iter()
                .map(|setting| {
                    read_repo(
                        root,
                        setting,
                        &settings,
                        &workspaces,
                        clangd.as_ref(),
                        refresh,
                    )
                })
                .collect::<Result<Vec<_>>>()?,
            Vec::new(),
        ),
        Some(wait) => crate::refresh::read_within(
            root,
            &targets,
            &settings,
            &workspaces,
            clangd.as_ref(),
            refresh,
            wait,
        )?,
    };
    repos.sort_by(|a, b| a.id.cmp(&b.id));
    let executable = lazymsbuild_executable();
    Ok(StatusRead {
        status: Status {
            format_version: FORMAT_VERSION,
            root: display_path(&absolute(root)?),
            generated_at: now_rfc3339(),
            parts: Parts {
                lazymsbuild: LazymsbuildPart {
                    path: display_path(&executable_path(&executable)),
                    version: lazymsbuild_version(),
                },
                clangd,
            },
            workspaces,
            repos,
            orphans: find_orphans(root)?,
            jobs: crate::jobs::list_jobs(root, false)?,
        },
        abandoned,
    })
}

/// Reads one repository again (its ledger, then which database the editor's clangd reads) and
/// keeps the result as its manifest, the previous result of later statuses.
pub(crate) fn read_repo(
    root: &Path,
    setting: &RepoSettings,
    all_settings: &[RepoSettings],
    workspaces: &[WorkspaceStatus],
    clangd: Option<&crate::model::ClangdPart>,
    refresh: bool,
) -> Result<RepoStatus> {
    let _span = crate::trace::span(|| format!("repo {}", setting.id));
    let mut repo = status_repo(root, setting, all_settings, refresh)?;
    let mirror_config = repo
        .mirror
        .as_ref()
        .and_then(|mirror| mirror.config.as_deref())
        .map(PathBuf::from);
    if repo.mirror_root.is_none()
        && let Some(config) = mirror_config
    {
        repo.mirror_root =
            crate::mirror::fallback_mirror_root(&config, Path::new(&repo.path)).map(PathBuf::from);
    }
    {
        // A broken workspace file or an unreadable database must not stop the whole status.
        let _span = crate::trace::span(|| format!("  {} clangd database", repo.id));
        let checked = crate::clangd_database::check_repository(root, &mut repo, workspaces, clangd)
            .unwrap_or_else(|error| crate::model::ClangdDatabaseStatus {
                state: "unknown".to_string(),
                reason: Some(format!("check_failed: {error:#}")),
                ..Default::default()
            });
        repo.clangd = Some(checked);
    }
    crate::clangd_database::apply_gap(&mut repo);
    repo.read_at = Some(now_rfc3339());
    repo.previous = None;
    if let Err(error) = write_json_atomic(&manifest_path(root, &repo.id), &repo) {
        eprintln!("warning: cannot write manifest for {}: {error}", repo.id);
    }
    Ok(repo)
}

fn manifest_path(root: &Path, id: &str) -> PathBuf {
    root.join("repos").join(id).join("manifest.json")
}

/// The repository's last complete result (its manifest), if it was ever read.
pub(crate) fn previous_repo(root: &Path, id: &str) -> Option<RepoStatus> {
    let path = manifest_path(root, id);
    let mut repo: RepoStatus = read_json(&path).ok()?;
    if repo.id != id {
        return None;
    }
    if repo.read_at.is_none() {
        // Manifests before 0.3.3 have no time: the file's.
        repo.read_at = fs::metadata(&path)
            .and_then(|metadata| metadata.modified())
            .ok()
            .map(system_time_rfc3339);
    }
    Some(repo)
}

/// The previous result with the editor's pattern (▶) as lazymsbuild says now: a switch must show
/// while the jobs it queued run. Left as it was when lazymsbuild cannot say.
pub(crate) fn previous_with_active(
    root: &Path,
    setting: &RepoSettings,
    mut previous: RepoStatus,
) -> RepoStatus {
    let path = PathBuf::from(&setting.path);
    if let Ok(discovered) = discover_files(&path)
        && let Ok(lazy) = lazy_status(root, &path, setting, &discovered.files, false)
    {
        refresh_active_patterns(&mut previous, &lazy, &path);
    }
    previous
}

/// One repository for a question (check, the agents' tools): while a job of it is queued or
/// running, its previous result (the job changes its files until it ends; reading them again
/// each time would only repeat work), otherwise read now.
pub fn repo_status_now(root: &Path, settings: &RepoSettings) -> Result<RepoStatus> {
    if crate::jobs::repo_busy(root, &settings.id)
        && let Some(previous) = previous_repo(root, &settings.id)
    {
        let mut repo = previous_with_active(root, settings, previous);
        repo.previous = Some(PreviousResult {
            reason: "job".to_string(),
            read_at: repo.read_at.clone(),
        });
        return Ok(repo);
    }
    repo_status(root, settings, false)
}

pub fn discover_units(
    root: &Path,
    settings: &RepoSettings,
    refresh: bool,
) -> Result<Vec<UnitStatus>> {
    let all = all_repo_settings(root)?;
    status_repo(root, settings, &all, refresh).map(|status| status.units)
}

/// One repository's status (units, patterns, mirror) without the workspace-wide parts.
pub fn repo_status(root: &Path, settings: &RepoSettings, refresh: bool) -> Result<RepoStatus> {
    let all = all_repo_settings(root)?;
    status_repo(root, settings, &all, refresh)
}

pub fn check_pattern(
    root: &Path,
    repository: &str,
    unit: &str,
    profile: &str,
) -> Result<crate::index::CheckResult> {
    let settings = resolve_setting(root, repository)?;
    let unit_name = unit.replace('\\', "/");
    let units = repo_status_now(root, &settings)?.units;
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
    let active = pattern.active;
    let short_cache = read_json::<ShortCheckCache>(
        &root
            .join("repos")
            .join(&settings.id)
            .join("cache/short-check.json"),
    )
    .ok();
    if let Some(result) = short_cache.and_then(|cache| {
        cache
            .checks
            .get(&check_cache_key(&unit_name, profile))
            .cloned()
    }) {
        let mut result =
            crate::clangd_database::apply_cached_to_check(root, &settings.id, active, result);
        if let Some(database) = &pattern.db {
            let mirror_repo =
                crate::mirror::mirror_repo_root(root, &settings.id, Path::new(&settings.path));
            let place = index_place(
                mirror_repo.as_deref(),
                &unit_name,
                profile,
                Path::new(&database.path),
            );
            add_index_old_clangd_gap(root, &place.database, &mut result.gaps);
        }
        return Ok(result);
    }
    let mut files = crate::index::CheckFiles::default();
    let database_entries = pattern.db.as_ref().map_or(0, |database| database.entries);
    let (mut gaps, analysis) = if let Some(database) = &pattern.db {
        let database_path = PathBuf::from(&database.path);
        let all_settings = all_repo_settings(root)?;
        let global = global_settings(root)?;
        let sdk_env = program_files_roots();
        let cache_dir = root.join("repos").join(&settings.id).join("cache");
        let translation_units =
            database_translation_units(&database_path, Path::new(&settings.path))?;
        let mirror_repo =
            crate::mirror::mirror_repo_root(root, &settings.id, Path::new(&settings.path));
        let place = index_place(mirror_repo.as_deref(), &unit_name, profile, &database_path);
        let analysis = crate::index::analyse(
            &place.database,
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
            &place.pairs,
        )?;
        let mut gaps = crate::index::gaps(
            true,
            database.entries,
            pattern.index.is_some(),
            analysis.as_ref(),
            pattern
                .index
                .as_ref()
                .is_some_and(|index| index.state == "stale"),
        );
        add_index_old_clangd_gap(root, &place.database, &mut gaps);
        (gaps, analysis)
    } else {
        (crate::index::gaps(false, 0, false, None, false), None)
    };
    if let Some(analysis) = &analysis {
        files.index_stale = analysis.stale_files.clone();
        files.unindexed = analysis.unindexed_files.clone();
        files.index_unsavable = analysis.unsavable_files.clone();
    }
    let report = read_json::<CheckCache>(
        &root
            .join("repos")
            .join(&settings.id)
            .join("cache/lazymsbuild-check.json"),
    )
    .ok()
    .and_then(|cache| {
        let solution = Path::new(&settings.path).join(unit_name.replace('/', "\\"));
        cache
            .reports
            .iter()
            .find(|(path, _)| paths_equal(Path::new(path), &solution))
            .and_then(|(_, reports)| {
                reports
                    .iter()
                    .find(|report| report.profile == profile)
                    .cloned()
            })
    });
    if let Some(database_summary) = &pattern.db
        && database_entries > 0
    {
        let all_settings = all_repo_settings(root)?;
        let global = global_settings(root)?;
        let cache_dir = root.join("repos").join(&settings.id).join("cache");
        let idl_stems = repository_idl_stems(Path::new(&settings.path))?;
        let index_stale = std::mem::take(&mut files.index_stale);
        let unindexed = std::mem::take(&mut files.unindexed);
        let index_unsavable = std::mem::take(&mut files.index_unsavable);
        let (layered, _, _) = layered_files(
            Path::new(&database_summary.path),
            LayerCheckContext {
                repo: Path::new(&settings.path),
                idl_stems: &idl_stems,
                cache_dir: &cache_dir,
                all_settings: &all_settings,
                global: &global,
                analysis: analysis.as_ref(),
                report: report.as_ref(),
                prepared: None,
            },
        )?;
        files = layered;
        files.index_stale = index_stale;
        files.unindexed = unindexed;
        files.index_unsavable = index_unsavable;
    }
    if database_entries > 0 {
        gaps.kinds
            .insert("db_stale".to_string(), files.db_stale.len());
        gaps.kinds
            .insert("coverage_short".to_string(), files.coverage_short.len());
        gaps.kinds.insert(
            "unbuildable_project".to_string(),
            files.unbuildable_project.len(),
        );
        gaps.kinds.insert(
            "missing_generated".to_string(),
            files.missing_generated.len(),
        );
        gaps.kinds
            .insert("clang_unreadable".to_string(), files.clang_unreadable.len());
        gaps.kinds.insert(
            "include_not_found".to_string(),
            files.include_not_found.len(),
        );
        gaps.kinds.insert(
            "outside_workspace".to_string(),
            files.outside_workspace.len(),
        );
        gaps.kinds
            .insert("parse_errors".to_string(), files.parse_errors.len());
        if let Some(drift) = pattern.db.as_ref().and_then(|database| {
            database_build_drift(Path::new(&database.path), pattern.build.as_ref())
        }) {
            files.db_build_drift = drift;
            gaps.kinds
                .insert("db_build_drift".to_string(), files.db_build_drift.len());
            gaps.unchecked_kinds.retain(|kind| kind != "db_build_drift");
        }
        if pattern.db.is_some() {
            gaps.checked = if pattern.index.is_some() {
                vec![
                    "db".to_string(),
                    "files".to_string(),
                    "index".to_string(),
                    "read".to_string(),
                ]
            } else {
                vec!["db".to_string(), "files".to_string(), "read".to_string()]
            };
        }
        gaps.total = gaps.kinds.values().sum();
    }
    let result = crate::index::CheckResult {
        repo: settings.id.clone(),
        unit: unit_name,
        profile: profile.to_string(),
        gaps,
        files,
    };
    Ok(crate::clangd_database::apply_cached_to_check(
        root,
        &settings.id,
        active,
        result,
    ))
}

pub fn check_repository(root: &Path, repository: &str) -> Result<crate::index::RepoCheckResult> {
    let settings = resolve_setting(root, repository)?;
    let all_settings = all_repo_settings(root)?;
    let status = repo_status_now(root, &settings)?;
    let cache_dir = root.join("repos").join(&settings.id).join("cache");
    if let Ok(cache) = read_json::<ShortCheckCache>(&cache_dir.join("short-check.json"))
        && let Some(result) = cache.repository
    {
        return Ok(result);
    }
    let repo = Path::new(&settings.path);
    let discovered = discover_files(repo)?;
    let skip = SkipGlobs::new(&settings.skip_folders)?;
    let classes = classify_files(repo, &discovered.files, &skip, &cache_dir, false)?.0;
    let check_cache: CheckCache =
        read_json(&cache_dir.join("lazymsbuild-check.json")).unwrap_or_default();
    let mut analysed = BTreeSet::new();
    let global = global_settings(root)?;
    let idl_stems = repository_idl_stems(repo)?;
    for pattern in status
        .units
        .iter()
        .flat_map(|unit| unit.patterns.iter())
        .filter(|pattern| pattern.policy == Policy::Target)
    {
        let Some(database) = &pattern.db else {
            continue;
        };
        let (_, paths, _) = layered_files(
            Path::new(&database.path),
            LayerCheckContext {
                repo,
                idl_stems: &idl_stems,
                cache_dir: &cache_dir,
                all_settings: &all_settings,
                global: &global,
                analysis: None,
                report: None,
                prepared: None,
            },
        )?;
        analysed.extend(paths);
    }
    let assignment = calculate_assignments(
        repo,
        &classes,
        &skip,
        &status.units,
        AssignmentContext {
            reports: &check_cache.reports,
            analysed_files: &analysed,
            solution_count: status.units.len(),
            failed_count: check_cache.failed.len(),
        },
    );
    let patterns = status
        .units
        .into_iter()
        .flat_map(|unit| {
            let path = unit.path;
            unit.patterns.into_iter().filter_map(move |pattern| {
                let gaps: crate::index::GapSummary = serde_json::from_value(pattern.gaps?).ok()?;
                Some(crate::index::PatternGapSummary {
                    unit: path.clone(),
                    profile: pattern.profile,
                    total: gaps.total,
                })
            })
        })
        .collect();
    Ok(crate::index::RepoCheckResult {
        repo: settings.id,
        unassigned: crate::index::UnassignedDetails {
            total: assignment.unassigned.total,
            not_in_any_project: assignment.not_in_any_project.into_iter().collect(),
            excluded_everywhere: assignment.excluded_everywhere.into_iter().collect(),
            complete: assignment.unassigned.complete,
        },
        patterns,
    })
}

fn entry_has_clr(entry: &CompileEntry) -> bool {
    entry
        .arguments
        .clone()
        .unwrap_or_else(|| split_command(entry.command.as_deref().unwrap_or_default()))
        .iter()
        .any(|argument| {
            argument.eq_ignore_ascii_case("/clr")
                || argument.to_ascii_lowercase().starts_with("/clr:")
        })
}

fn repository_idl_stems(repo: &Path) -> Result<BTreeSet<String>> {
    Ok(discover_files(repo)?
        .files
        .into_iter()
        .filter(|path| {
            path.extension()
                .and_then(|extension| extension.to_str())
                .is_some_and(|extension| extension.eq_ignore_ascii_case("idl"))
        })
        .filter_map(|path| {
            path.file_stem()
                .and_then(|stem| stem.to_str())
                .map(str::to_ascii_lowercase)
        })
        .collect())
}

fn generated_include_name(name: &str, idl_stems: &BTreeSet<String>) -> bool {
    let normalized = name.replace('\\', "/");
    let basename = normalized
        .rsplit('/')
        .next()
        .unwrap_or(&normalized)
        .to_ascii_lowercase();
    basename.ends_with(".tlh")
        || basename.ends_with(".tli")
        || basename == "dlldata.c"
        || idl_stems.iter().any(|stem| {
            basename == format!("{stem}_h.h")
                || basename == format!("{stem}.h")
                || basename == format!("{stem}_i.c")
                || basename == format!("{stem}_p.c")
                || basename == format!("{stem}.tlb")
        })
}

fn add_generated_problem(
    values: &mut Vec<crate::index::GeneratedProblem>,
    name: &str,
    reason: &str,
    from: &str,
) {
    if let Some(value) = values.iter_mut().find(|value| value.name == name) {
        if value.reason == "import" && reason == "include"
            || value.reason != "translation_unit" && reason == "translation_unit"
        {
            value.reason = reason.to_string();
        }
        if !value.from.contains(&from.to_string()) && value.from.len() < 20 {
            value.from.push(from.to_string());
        }
        return;
    }
    values.push(crate::index::GeneratedProblem {
        name: name.to_string(),
        reason: reason.to_string(),
        from: vec![from.to_string()],
    });
}

fn add_include_problem(
    values: &mut Vec<crate::index::IncludeProblem>,
    name: &str,
    reason: &str,
    from: &str,
) {
    if let Some(value) = values
        .iter_mut()
        .find(|value| value.name == name && value.reason == reason)
    {
        if !value.from.contains(&from.to_string()) && value.from.len() < 20 {
            value.from.push(from.to_string());
        }
        return;
    }
    values.push(crate::index::IncludeProblem {
        name: name.to_string(),
        reason: reason.to_string(),
        from: vec![from.to_string()],
    });
}

struct LayerCheckContext<'a> {
    repo: &'a Path,
    idl_stems: &'a BTreeSet<String>,
    cache_dir: &'a Path,
    all_settings: &'a [RepoSettings],
    global: &'a GlobalSettings,
    analysis: Option<&'a crate::index::Analysis>,
    report: Option<&'a CheckReport>,
    prepared: Option<&'a PreparedLayer>,
}

fn layered_files(
    database: &Path,
    context: LayerCheckContext<'_>,
) -> Result<(
    crate::index::CheckFiles,
    BTreeSet<String>,
    LayerDependencies,
)> {
    let LayerCheckContext {
        repo,
        idl_stems,
        cache_dir,
        all_settings,
        global,
        analysis,
        report,
        prepared,
    } = context;
    let mut files = crate::index::CheckFiles::default();
    if let Some(report) = report {
        files.db_stale = report
            .stale
            .iter()
            .map(|item| crate::index::NamedPath {
                name: item.name.clone(),
                path: item.path.clone(),
                reason: item.reason.clone(),
            })
            .collect();
        files.coverage_short = report.coverage.missing.clone();
        files.unbuildable_project = report
            .projects
            .iter()
            .filter(|project| {
                project.builds && project.configuration_type.as_deref() == Some("Makefile")
            })
            .map(|project| crate::index::ProjectProblem {
                name: project.name.clone(),
                path: project.path.clone(),
            })
            .collect();
    }
    let owned_entries: Vec<CompileEntry>;
    let entries: &[CompileEntry] = if let Some(prepared) = prepared {
        &prepared.entries
    } else {
        owned_entries = serde_json::from_slice(&fs::read(database)?)?;
        &owned_entries
    };
    let mut translation_units = Vec::new();
    for entry in entries {
        let directory = if Path::new(&entry.directory).is_absolute() {
            PathBuf::from(&entry.directory)
        } else {
            repo.join(&entry.directory)
        };
        let file = resolve_path(&directory, &entry.file);
        let arguments = entry
            .arguments
            .clone()
            .unwrap_or_else(|| split_command(entry.command.as_deref().unwrap_or_default()));
        if file.is_file() {
            translation_units.push(crate::include_scan::TranslationUnit::new(
                file.clone(),
                directory,
                arguments.clone(),
            ));
            if entry_has_clr(entry) {
                files
                    .clang_unreadable
                    .push(crate::index::UnreadableProblem {
                        path: display_path(&file),
                        reason: "clr".to_string(),
                    });
            }
        } else {
            add_generated_problem(
                &mut files.missing_generated,
                file.file_name()
                    .and_then(|value| value.to_str())
                    .unwrap_or(&entry.file),
                "translation_unit",
                &display_path(database),
            );
        }
    }
    let scan = if let Some(prepared) = prepared {
        prepared.scan.clone()
    } else {
        crate::include_scan::scan_include_closure(
            &[repo.to_path_buf()],
            &translation_units,
            cache_dir,
        )?
    };
    for failure in &scan.unreadable_files {
        add_unreadable_problem(&mut files, failure);
    }
    for unresolved in &scan.unresolved {
        let generated = unresolved.reason
            == crate::include_scan::UnresolvedReason::MissingGenerated
            || generated_include_name(&unresolved.name, idl_stems);
        for source in unresolved.sources.iter().take(20) {
            if generated {
                add_generated_problem(
                    &mut files.missing_generated,
                    &unresolved.name,
                    if source.kind == crate::include_scan::DirectiveKind::Import {
                        "import"
                    } else {
                        "include"
                    },
                    &display_path(&source.from),
                );
            } else if matches!(
                unresolved.reason,
                crate::include_scan::UnresolvedReason::Missing
                    | crate::include_scan::UnresolvedReason::NotUtf8
            ) {
                add_include_problem(
                    &mut files.include_not_found,
                    &unresolved.name,
                    if unresolved.reason == crate::include_scan::UnresolvedReason::NotUtf8 {
                        "not_utf8"
                    } else {
                        "not_found"
                    },
                    &display_path(&source.from),
                );
            }
        }
    }
    for path in &scan.import_containing_files {
        files
            .clang_unreadable
            .push(crate::index::UnreadableProblem {
                path: display_path(path),
                reason: "import".to_string(),
            });
    }
    files.clang_unreadable.sort_by(|left, right| {
        left.path
            .cmp(&right.path)
            .then(left.reason.cmp(&right.reason))
    });
    files
        .clang_unreadable
        .dedup_by(|left, right| left.path == right.path && left.reason == right.reason);
    let sdk_env = program_files_roots();
    let analysed: Vec<PathBuf> = analysis
        .map(|value| value.analysed_paths.iter().map(PathBuf::from).collect())
        .unwrap_or_else(|| scan.analysed_files.clone());
    files.outside_workspace = analysed
        .iter()
        .filter(|path| {
            !path_under(path, repo)
                && classify_outside_with_sdk(path, repo, all_settings, global, &sdk_env) == "other"
        })
        .map(|path| display_path(path))
        .collect();
    files.outside_workspace.sort();
    files.outside_workspace.dedup();
    if let Some(analysis) = analysis {
        let unresolved_units = scan
            .translation_units
            .iter()
            .filter(|unit| {
                unit.unresolved.iter().any(|problem| {
                    matches!(
                        problem.reason,
                        crate::include_scan::UnresolvedReason::Missing
                            | crate::include_scan::UnresolvedReason::MissingGenerated
                            | crate::include_scan::UnresolvedReason::NotUtf8
                    )
                })
            })
            .map(|unit| path_key(&unit.translation_unit))
            .collect::<BTreeSet<_>>();
        let unreadable = files
            .clang_unreadable
            .iter()
            .map(|problem| path_key(Path::new(&problem.path)))
            .collect::<BTreeSet<_>>();
        let unreadable_units = scan
            .translation_units
            .iter()
            .filter(|unit| {
                unit.is_clr
                    || unit
                        .files
                        .iter()
                        .any(|path| unreadable.contains(&path_key(path)))
            })
            .map(|unit| path_key(&unit.translation_unit))
            .collect::<BTreeSet<_>>();
        files.parse_errors = analysis
            .had_error_paths
            .iter()
            .filter(|path| {
                let key = path_key(Path::new(path));
                !unresolved_units.contains(&key) && !unreadable_units.contains(&key)
            })
            .cloned()
            .collect();
    }
    files.missing_generated.sort_by(|left, right| {
        left.name
            .cmp(&right.name)
            .then(left.reason.cmp(&right.reason))
    });
    files.include_not_found.sort_by(|left, right| {
        left.name
            .cmp(&right.name)
            .then(left.reason.cmp(&right.reason))
    });
    let dependencies = layer_dependencies(repo, &scan);
    Ok((
        files,
        analysed
            .into_iter()
            .filter(|path| path_under(path, repo))
            .map(|path| path_key(&path))
            .collect(),
        dependencies,
    ))
}

fn add_unreadable_problem(
    files: &mut crate::index::CheckFiles,
    failure: &crate::include_scan::UnreadableFile,
) {
    let path = display_path(&failure.path);
    add_include_problem(&mut files.include_not_found, &path, "unreadable", &path);
}

fn prepare_layer_scans(
    lazy: Option<&LazyStatus>,
    repo: &Path,
    settings: &RepoSettings,
    global: &GlobalSettings,
    cache_dir: &Path,
) -> Result<BTreeMap<String, PreparedLayer>> {
    let mut databases = BTreeSet::new();
    let Some(lazy) = lazy else {
        return Ok(BTreeMap::new());
    };
    let skip_roots = global
        .toolchain_roots
        .iter()
        .chain(global.sdk_roots.iter())
        .map(PathBuf::from)
        .collect::<Vec<_>>();
    for solution in &lazy.solutions {
        let solution_path = PathBuf::from(&solution.path);
        let relative = if path_under(&solution_path, repo) {
            slash_relative(repo, &solution_path)
        } else {
            relative_display(&solution_path)
        };
        for profile in &solution.profiles {
            if effective_policy(settings, &relative, Some(&profile.profile)).0 != Policy::Target {
                continue;
            }
            let database = Path::new(&profile.folder).join("compile_commands.json");
            if !database.is_file() {
                continue;
            }
            databases.insert(display_path(&database));
        }
    }
    if databases.is_empty() {
        return Ok(BTreeMap::new());
    }
    let prepared_input = databases
        .into_par_iter()
        .map(|key| {
            let database = Path::new(&key);
            let entries: Vec<CompileEntry> = serde_json::from_slice(&fs::read(database)?)?;
            let translation_units = entries
                .iter()
                .filter_map(|entry| {
                    let directory = if Path::new(&entry.directory).is_absolute() {
                        PathBuf::from(&entry.directory)
                    } else {
                        repo.join(&entry.directory)
                    };
                    let file = resolve_path(&directory, &entry.file);
                    if !file.is_file() {
                        return None;
                    }
                    let arguments = entry.arguments.clone().unwrap_or_else(|| {
                        split_command(entry.command.as_deref().unwrap_or_default())
                    });
                    Some(
                        crate::include_scan::TranslationUnit::new(file, directory, arguments)
                            .with_skip_directive_descent(skip_roots.iter().cloned()),
                    )
                })
                .collect::<Vec<_>>();
            Ok::<_, anyhow::Error>((key, entries, translation_units))
        })
        .collect::<Result<Vec<_>>>()?;
    let prepared_input = prepared_input
        .into_iter()
        .map(|(key, entries, units)| (key, (entries, units)))
        .collect::<BTreeMap<String, (Vec<CompileEntry>, Vec<_>)>>();
    let groups = prepared_input
        .values()
        .map(|(_, units)| units.clone())
        .collect::<Vec<_>>();
    let scans = crate::include_scan::scan_include_closure_groups(
        &[repo.to_path_buf()],
        &groups,
        cache_dir,
    )?;
    Ok(prepared_input
        .into_iter()
        .zip(scans)
        .map(|((key, (entries, _)), scan)| (key, PreparedLayer { entries, scan }))
        .collect())
}

fn compute_pattern(
    profile: LazyProfile,
    relative: &str,
    context: PatternContext<'_>,
) -> Result<PatternComputation> {
    let PatternContext {
        root,
        solution_path,
        settings,
        all_settings,
        global,
        builds,
        check_reports,
        repo,
        cache_dir,
        idl_stems,
        prepared_layers,
        mirror_repo,
        refresh,
    } = context;
    let _span = crate::trace::span(|| format!("    pattern {relative}|{}", profile.profile));
    let (policy, reason) = effective_policy(settings, relative, Some(&profile.profile));
    let database_path = Path::new(&profile.folder).join("compile_commands.json");
    let prepared = prepared_layers.get(&display_path(&database_path));
    let (db, mut pattern_files) = if profile.database_exists && database_path.exists() {
        let summary = if let Some(prepared) = prepared {
            summarize_database_entries(
                &database_path,
                &prepared.entries,
                repo,
                all_settings,
                global,
                cache_dir,
                refresh,
            )?
        } else {
            summarize_database(
                &database_path,
                repo,
                all_settings,
                global,
                cache_dir,
                refresh,
            )?
        };
        (
            Some(DatabaseSummary {
                at: profile
                    .updated_at
                    .clone()
                    .unwrap_or_else(|| metadata_time(&database_path).unwrap_or_default()),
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
    let build = builds
        .builds
        .get(&format!("{relative}|{}", profile.profile))
        .cloned();
    let place = index_place(mirror_repo, relative, &profile.profile, &database_path);
    let mut index = summarize_index_at(&place, cache_dir)?;
    let mut index_analysis = None;
    if let Some(summary) = index.as_mut()
        && pattern_files.is_some()
    {
        let sdk_env = program_files_roots();
        let translation_units = prepared.map_or_else(
            || database_translation_units(&database_path, repo),
            |prepared| {
                Ok(database_translation_units_from_entries(
                    &prepared.entries,
                    repo,
                ))
            },
        );
        let analysis = translation_units.and_then(|translation_units| {
            crate::index::analyse(
                &place.database,
                cache_dir,
                repo,
                &translation_units,
                |file| classify_outside_with_sdk(file, repo, all_settings, global, &sdk_env),
                &place.pairs,
            )
        });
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
    let key = check_cache_key(relative, &profile.profile);
    let mut analysed_files = BTreeSet::new();
    let mut mirror_input = None;
    let mut short_check = None;
    let mut dependencies = LayerDependencies::default();
    let gaps = if policy == Policy::Target {
        let mut gaps = crate::index::gaps(
            db.is_some(),
            db.as_ref().map_or(0, |database| database.entries),
            index.is_some(),
            index_analysis.as_ref(),
            index
                .as_ref()
                .is_some_and(|summary| summary.state == "stale"),
        );
        add_index_old_clangd_gap(root, &place.database, &mut gaps);
        if let Some(database) = &db
            && database.entries > 0
        {
            let report = check_reports.get(solution_path).and_then(|reports| {
                reports
                    .iter()
                    .find(|report| report.profile == profile.profile)
            });
            let (mut layer_files, layer_analysed, layer_dependencies) = layered_files(
                Path::new(&database.path),
                LayerCheckContext {
                    repo,
                    idl_stems,
                    cache_dir,
                    all_settings,
                    global,
                    analysis: index_analysis.as_ref(),
                    report,
                    prepared,
                },
            )?;
            if let Some(analysis) = &index_analysis {
                layer_files.index_stale = analysis.stale_files.clone();
                layer_files.unindexed = analysis.unindexed_files.clone();
                layer_files.index_unsavable = analysis.unsavable_files.clone();
            }
            analysed_files = layer_analysed;
            mirror_input = Some((
                key.clone(),
                mirror_pattern_inputs(
                    Path::new(&database.path),
                    prepared,
                    repo,
                    all_settings,
                    global,
                    cache_dir,
                )?,
            ));
            dependencies = layer_dependencies;
            for (kind, count) in [
                ("db_stale", layer_files.db_stale.len()),
                ("coverage_short", layer_files.coverage_short.len()),
                ("unbuildable_project", layer_files.unbuildable_project.len()),
                ("missing_generated", layer_files.missing_generated.len()),
                ("include_not_found", layer_files.include_not_found.len()),
                ("outside_workspace", layer_files.outside_workspace.len()),
                ("clang_unreadable", layer_files.clang_unreadable.len()),
                ("parse_errors", layer_files.parse_errors.len()),
            ] {
                gaps.kinds.insert(kind.to_string(), count);
            }
            if let Some(drift) = database_build_drift(&database_path, build.as_ref()) {
                layer_files.db_build_drift = drift;
                gaps.kinds.insert(
                    "db_build_drift".to_string(),
                    layer_files.db_build_drift.len(),
                );
                gaps.unchecked_kinds.retain(|kind| kind != "db_build_drift");
            }
            gaps.checked = if index.is_some() {
                ["db", "files", "index", "read"]
                    .map(str::to_string)
                    .to_vec()
            } else {
                ["db", "files", "read"].map(str::to_string).to_vec()
            };
            gaps.total = gaps.kinds.values().sum();
            short_check = Some((
                key,
                crate::index::CheckResult {
                    repo: settings.id.clone(),
                    unit: relative.to_string(),
                    profile: profile.profile.clone(),
                    gaps: gaps.clone(),
                    files: layer_files,
                },
            ));
        }
        Some(serde_json::to_value(gaps)?)
    } else {
        None
    };
    let split = profile.profile.split_once('|');
    Ok(PatternComputation {
        status: PatternStatus {
            configuration: split.map(|x| x.0).unwrap_or(&profile.profile).to_string(),
            platform: split.map(|x| x.1).unwrap_or_default().to_string(),
            profile: profile.profile.clone(),
            policy,
            reason,
            new: pattern_is_new(settings, relative, &profile.profile),
            active: profile.active,
            db,
            build,
            files: pattern_files,
            index,
            mirror: None,
            gaps,
        },
        analysed_files,
        mirror_input,
        short_check,
        dependencies,
    })
}

fn status_repo(
    root: &Path,
    settings: &RepoSettings,
    all_settings: &[RepoSettings],
    refresh: bool,
) -> Result<RepoStatus> {
    let path = PathBuf::from(&settings.path);
    let id = &settings.id;
    let discovered = {
        let _span = crate::trace::span(|| format!("  {id} discover files"));
        discover_files(&path)?
    };
    let mut error = discovered.error.clone();
    let cache_dir = root.join("repos").join(&settings.id).join("cache");
    fs::create_dir_all(&cache_dir)?;
    let skip_globs = SkipGlobs::new(&settings.skip_folders)?;
    let (classes, skipped_bytes) = {
        let _span =
            crate::trace::span(|| format!("  {id} classify {} files", discovered.files.len()));
        classify_files(&path, &discovered.files, &skip_globs, &cache_dir, refresh)?
    };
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
    let lazy_span = crate::trace::span(|| format!("  {id} lazymsbuild status"));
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
    drop(lazy_span);
    let checks_span = crate::trace::span(|| format!("  {id} lazymsbuild check"));
    let (check_reports, failed_checks) = match &lazy {
        Some(status) => lazy_checks(
            root,
            &path,
            settings,
            &discovered.files,
            &status.solutions,
            status.remembered_solution.as_deref(),
            refresh,
        ),
        None => (BTreeMap::new(), BTreeSet::new()),
    };
    drop(checks_span);
    let key_span = crate::trace::span(|| format!("  {id} short check key"));
    let short_cache_file = cache_dir.join("short-check.json");
    let old_short_cache: ShortCheckCache = read_json(&short_cache_file).unwrap_or_default();
    let global = global_settings(root)?;
    let lazy_for_cache = lazy.clone();
    let short_key = short_check_key(
        &path,
        settings,
        &global,
        lazy.as_ref(),
        &old_short_cache.dependencies,
        &cache_dir,
        &crate::mirror::config_path(root, &settings.id),
    );
    drop(key_span);
    if !refresh
        && !short_key.is_empty()
        && old_short_cache.key == short_key
        && let Some(mut status) = old_short_cache.status.clone()
    {
        // The editor's pattern (▶) is not in the key: switching changes lazymsbuild's choice
        // (`lazymsbuild path`), not the files the key hashes. Take it from this run.
        if let Some(lazy) = lazy.as_ref() {
            refresh_active_patterns(&mut status, lazy, &path);
        }
        return Ok(status);
    }
    let builds_file: BuildsFile =
        read_json::<BuildsFile>(&root.join("repos").join(&settings.id).join("builds.json"))
            .ok()
            .filter(|file| file.format_version == FORMAT_VERSION)
            .unwrap_or_default();
    let idl_stems = classes
        .iter()
        .filter(|(file, _)| {
            file.extension()
                .and_then(|extension| extension.to_str())
                .is_some_and(|extension| extension.eq_ignore_ascii_case("idl"))
        })
        .filter_map(|(file, _)| {
            file.file_stem()
                .and_then(|stem| stem.to_str())
                .map(str::to_ascii_lowercase)
        })
        .collect::<BTreeSet<_>>();
    crate::trace::note(|| format!("  {id} short check key changed: recompute"));
    let mirror_repo = crate::mirror::mirror_repo_root(root, &settings.id, &path);
    let prepared_layers = {
        let _span = crate::trace::span(|| format!("  {id} prepare layer scans"));
        prepare_layer_scans(lazy.as_ref(), &path, settings, &global, &cache_dir)?
    };
    let patterns_span = crate::trace::span(|| format!("  {id} patterns"));
    let mut units = Vec::new();
    let mut repository_analysed_files = BTreeSet::new();
    let mut mirror_inputs = BTreeMap::new();
    let mut short_checks = BTreeMap::new();
    let mut short_dependencies = LayerDependencies::default();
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
            let pattern_work = solution
                .profiles
                .into_par_iter()
                .map(|profile| {
                    compute_pattern(
                        profile,
                        &relative,
                        PatternContext {
                            root,
                            solution_path: &solution.path,
                            settings,
                            all_settings,
                            global: &global,
                            builds: &builds_file,
                            check_reports: &check_reports,
                            repo: &path,
                            cache_dir: &cache_dir,
                            idl_stems: &idl_stems,
                            prepared_layers: &prepared_layers,
                            mirror_repo: mirror_repo.as_deref(),
                            refresh,
                        },
                    )
                })
                .collect::<Result<Vec<_>>>()?;
            let mut patterns = Vec::with_capacity(pattern_work.len());
            for work in pattern_work {
                patterns.push(work.status);
                repository_analysed_files.extend(work.analysed_files);
                if let Some((key, input)) = work.mirror_input {
                    mirror_inputs.insert(key, input);
                }
                if let Some((key, check)) = work.short_check {
                    short_checks.insert(key, check);
                }
                merge_layer_dependencies(&mut short_dependencies, work.dependencies);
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

    drop(patterns_span);
    let _mirror_span = crate::trace::span(|| format!("  {id} mirror layer"));
    let mut mirror_candidates = classes
        .iter()
        .filter(|(file, class)| {
            class == "cpp" && skip_globs.matching(&slash_relative(&path, file)).is_none()
        })
        .map(|(file, _)| file.clone())
        .collect::<Vec<_>>();
    for (files, _) in mirror_inputs.values() {
        mirror_candidates.extend(files.clone());
    }
    mirror_candidates.sort();
    mirror_candidates.dedup_by(|left, right| path_key(left) == path_key(right));
    let mirror_state =
        crate::mirror::repo_mirror(root, &settings.id, &path, &mirror_candidates, &cache_dir)?;
    // The files behind the mirror's counts, for `repoprobe files` and the screen's list.
    let _ = write_json_atomic_if_changed(
        &crate::mirror::listing_path(root, &settings.id),
        &mirror_state.listing,
    );
    let mirror_gaps = mirror_inputs
        .par_iter()
        .map(|(key, (files, translation_units))| {
            crate::mirror::gap_for_pattern(
                &mirror_state,
                &path,
                files,
                translation_units,
                &cache_dir,
            )
            .map(|gaps| (key.clone(), gaps))
        })
        .collect::<Result<Vec<_>>>()?;
    for (key, gaps) in mirror_gaps {
        if let Some(check) = short_checks.get_mut(&key) {
            check.files.mirror_missing = gaps.mirror_missing;
            check.files.mirror_stale = gaps.mirror_stale;
            check.files.reading_estimated = gaps.reading_estimated;
            check.files.build_reading_mismatch = gaps.build_reading_mismatch;
            for (kind, count) in [
                ("mirror_missing", check.files.mirror_missing.len()),
                ("mirror_stale", check.files.mirror_stale.len()),
                ("reading_estimated", check.files.reading_estimated.len()),
                (
                    "build_reading_mismatch",
                    check.files.build_reading_mismatch.len(),
                ),
            ] {
                check.gaps.kinds.insert(kind.to_string(), count);
            }
            if !check.gaps.checked.iter().any(|layer| layer == "mirror") {
                check.gaps.checked.insert(0, "mirror".to_string());
            }
            check.gaps.total = check.gaps.kinds.values().sum();
            if let Some(unit) = units.iter_mut().find(|unit| unit.path == check.unit)
                && let Some(pattern) = unit
                    .patterns
                    .iter_mut()
                    .find(|pattern| pattern.profile == check.profile)
                && let Some(gap) = pattern.gaps.as_mut()
            {
                *gap = serde_json::to_value(&check.gaps)?;
            }
        }
    }

    // The key hashes the files git lists (file-classes.json). Files of the repository the layers
    // read that git does not list (generated headers under .gitignore) go in as dependencies, or
    // changing one would hand back the cached status.
    let listed = classes
        .iter()
        .map(|(file, _)| path_key(file))
        .collect::<HashSet<_>>();
    short_dependencies.files.extend(
        repository_analysed_files
            .iter()
            .filter(|file| !listed.contains(*file))
            .cloned(),
    );

    let assignment = calculate_assignments(
        &path,
        &classes,
        &skip_globs,
        &units,
        AssignmentContext {
            reports: &check_reports,
            analysed_files: &repository_analysed_files,
            solution_count: unit_paths.len(),
            failed_count: failed_checks.len(),
        },
    );
    let (analysed, not_in_db) =
        repository_totals(&path, &classes, &skip_globs, &units, &cache_dir, refresh)?;
    skipped_units.sort_by(|a, b| a.path.cmp(&b.path));
    units.sort_by(|a, b| a.path.cmp(&b.path));
    let status = RepoStatus {
        id: settings.id.clone(),
        path: settings.path.clone(),
        kind: discovered.kind,
        error,
        files,
        analysed_translation_units: analysed,
        cpp_sources_not_in_any_target_database: not_in_db,
        analysed_files: repository_analysed_files.len(),
        hidden_or_excluded_only: assignment.hidden_or_excluded_only,
        unassigned: assignment.unassigned.clone(),
        skipped_units,
        units,
        mirror: Some(mirror_state.summary),
        clangd: None,
        mirror_root: mirror_state.mirror_root,
        read_at: None,
        previous: None,
    };
    let repository = assignment_to_repository_check(&status, &assignment, &settings.id);
    let dependencies: ShortCheckDependencies = short_dependencies.into();
    let short_key = short_check_key(
        &path,
        settings,
        &global,
        lazy_for_cache.as_ref(),
        &dependencies,
        &cache_dir,
        &crate::mirror::config_path(root, &settings.id),
    );
    write_short_check(
        &short_cache_file,
        ShortCheckCache {
            key: short_key,
            dependencies,
            status: Some(status.clone()),
            repository: Some(repository),
            checks: short_checks,
        },
    );
    Ok(status)
}

fn mirror_pattern_inputs(
    database: &Path,
    prepared: Option<&PreparedLayer>,
    repo: &Path,
    all_settings: &[RepoSettings],
    global: &GlobalSettings,
    cache_dir: &Path,
) -> Result<(Vec<PathBuf>, MirrorTranslationUnits)> {
    let owned_entries: Vec<CompileEntry>;
    let entries = if let Some(prepared) = prepared {
        &prepared.entries
    } else {
        owned_entries = serde_json::from_slice(&fs::read(database)?)?;
        &owned_entries
    };
    let units = entries
        .iter()
        .filter_map(|entry| {
            let directory = if Path::new(&entry.directory).is_absolute() {
                PathBuf::from(&entry.directory)
            } else {
                repo.join(&entry.directory)
            };
            let file = resolve_path(&directory, &entry.file);
            file.is_file().then(|| {
                crate::include_scan::TranslationUnit::new(
                    file,
                    directory,
                    entry.arguments.clone().unwrap_or_else(|| {
                        split_command(entry.command.as_deref().unwrap_or_default())
                    }),
                )
            })
        })
        .collect::<Vec<_>>();
    let scan = if let Some(prepared) = prepared {
        prepared.scan.clone()
    } else {
        crate::include_scan::scan_include_closure(&[repo.to_path_buf()], &units, cache_dir)?
    };
    let sdk_env = program_files_roots();
    let mut files = scan
        .analysed_files
        .iter()
        .filter(|file| {
            !matches!(
                classify_outside_with_sdk(file, repo, all_settings, global, &sdk_env).as_str(),
                "toolchain" | "sdk"
            )
        })
        .cloned()
        .collect::<Vec<_>>();
    files.extend(units.iter().map(|unit| unit.file.clone()).filter(|file| {
        !matches!(
            classify_outside_with_sdk(file, repo, all_settings, global, &sdk_env).as_str(),
            "toolchain" | "sdk"
        )
    }));
    files.sort();
    files.dedup_by(|left, right| path_key(left) == path_key(right));
    let mut translation_units = BTreeMap::new();
    for unit in &units {
        translation_units.insert(
            path_key(&unit.file),
            (display_path(&unit.file), unit.arguments.clone()),
        );
    }
    for unit in &scan.translation_units {
        let reading = translation_units
            .get(&path_key(&unit.translation_unit))
            .cloned()
            .unwrap_or_else(|| (display_path(&unit.translation_unit), Vec::new()));
        for file in &unit.files {
            translation_units
                .entry(path_key(file))
                .or_insert_with(|| reading.clone());
        }
    }
    Ok((files, translation_units))
}

struct AssignmentContext<'a> {
    reports: &'a BTreeMap<String, Vec<CheckReport>>,
    analysed_files: &'a BTreeSet<String>,
    solution_count: usize,
    failed_count: usize,
}

fn calculate_assignments(
    repo: &Path,
    classes: &[(PathBuf, String)],
    skip: &SkipGlobs,
    units: &[UnitStatus],
    context: AssignmentContext<'_>,
) -> AssignmentSummary {
    let AssignmentContext {
        reports,
        analysed_files,
        solution_count,
        failed_count,
    } = context;
    let universe_paths = classes
        .iter()
        .filter(|(path, class)| {
            class == "cpp" && skip.matching(&slash_relative(repo, path)).is_none()
        })
        .map(|(path, _)| (path_key(path), display_path(path)))
        .collect::<BTreeMap<_, _>>();
    let universe = universe_paths.keys().cloned().collect::<BTreeSet<_>>();
    let mut included = BTreeSet::new();
    let mut excluded = BTreeSet::new();
    let mut target = BTreeSet::new();
    let mut non_target = BTreeSet::new();
    included.extend(analysed_files.iter().cloned());
    for database in units
        .iter()
        .flat_map(|unit| &unit.patterns)
        .filter_map(|pattern| pattern.db.as_ref())
    {
        if let Ok(bytes) = fs::read(&database.path)
            && let Ok(entries) = serde_json::from_slice::<Vec<CompileEntry>>(&bytes)
        {
            included.extend(entries.into_iter().map(|entry| {
                let directory = if Path::new(&entry.directory).is_absolute() {
                    PathBuf::from(&entry.directory)
                } else {
                    repo.join(&entry.directory)
                };
                path_key(&resolve_path(&directory, &entry.file))
            }));
        }
    }
    for (solution, profiles) in reports {
        let relative = slash_relative(repo, &PathBuf::from(solution));
        for report in profiles {
            let policy = units
                .iter()
                .find(|unit| unit.path == relative)
                .and_then(|unit| {
                    unit.patterns
                        .iter()
                        .find(|pattern| pattern.profile == report.profile)
                })
                .map(|pattern| pattern.policy.clone())
                .unwrap_or_default();
            for project in &report.projects {
                let normal = project
                    .sources
                    .iter()
                    .chain(project.headers.iter())
                    .map(|path| path_key(Path::new(path)))
                    .collect::<BTreeSet<_>>();
                let only_excluded = project
                    .excluded
                    .iter()
                    .map(|path| path_key(Path::new(path)))
                    .collect::<BTreeSet<_>>();
                included.extend(normal.iter().cloned());
                excluded.extend(only_excluded.iter().cloned());
                if policy == Policy::Target {
                    target.extend(normal);
                } else {
                    non_target.extend(normal);
                }
            }
        }
    }
    let member = included.union(&excluded).cloned().collect::<BTreeSet<_>>();
    let mut not_in_any_project = universe
        .difference(&member)
        .cloned()
        .collect::<BTreeSet<_>>();
    let mut excluded_everywhere = universe
        .intersection(&excluded)
        .filter(|path| !included.contains(*path))
        .cloned()
        .collect::<BTreeSet<_>>();
    not_in_any_project.remove("");
    excluded_everywhere.remove("");
    AssignmentSummary {
        hidden_or_excluded_only: non_target.difference(&target).count(),
        unassigned: UnassignedSummary {
            total: not_in_any_project.len() + excluded_everywhere.len(),
            not_in_any_project: not_in_any_project.len(),
            excluded_everywhere: excluded_everywhere.len(),
            complete: failed_count == 0 && reports.len() >= solution_count,
        },
        not_in_any_project: not_in_any_project
            .iter()
            .filter_map(|key| universe_paths.get(key).cloned())
            .collect(),
        excluded_everywhere: excluded_everywhere
            .iter()
            .filter_map(|key| universe_paths.get(key).cloned())
            .collect(),
    }
}

#[derive(Clone)]
struct AssignmentSummary {
    hidden_or_excluded_only: usize,
    unassigned: UnassignedSummary,
    not_in_any_project: BTreeSet<String>,
    excluded_everywhere: BTreeSet<String>,
}

fn check_cache_key(unit: &str, profile: &str) -> String {
    format!("{unit}|{profile}")
}

impl From<LayerDependencies> for ShortCheckDependencies {
    fn from(value: LayerDependencies) -> Self {
        Self {
            files: value.files,
            directories: value.directories,
        }
    }
}

fn merge_layer_dependencies(target: &mut LayerDependencies, source: LayerDependencies) {
    target.files.extend(source.files);
    target.directories.extend(source.directories);
}

fn layer_dependencies(repo: &Path, scan: &crate::include_scan::IncludeScan) -> LayerDependencies {
    let mut dependencies = LayerDependencies::default();
    for unit in &scan.translation_units {
        dependencies.directories.extend(
            unit.include_directories
                .iter()
                .map(|path| display_path(path)),
        );
        dependencies
            .directories
            .extend(unit.translation_unit.parent().map(display_path));
        dependencies.directories.extend(
            unit.files
                .iter()
                .filter_map(|path| path.parent())
                .map(display_path),
        );
    }
    dependencies.files.extend(
        scan.analysed_files
            .iter()
            .filter(|path| !path_under(path, repo))
            .map(|path| display_path(path)),
    );
    dependencies
}

fn assignment_to_repository_check(
    status: &RepoStatus,
    assignment: &AssignmentSummary,
    repo: &str,
) -> crate::index::RepoCheckResult {
    let patterns = status
        .units
        .iter()
        .flat_map(|unit| {
            unit.patterns
                .iter()
                .map(move |pattern| (unit.path.as_str(), pattern))
        })
        .filter_map(|(unit, pattern)| {
            let gaps: crate::index::GapSummary =
                serde_json::from_value(pattern.gaps.clone()?).ok()?;
            Some(crate::index::PatternGapSummary {
                unit: unit.to_string(),
                profile: pattern.profile.clone(),
                total: gaps.total,
            })
        })
        .collect();
    crate::index::RepoCheckResult {
        repo: repo.to_string(),
        unassigned: crate::index::UnassignedDetails {
            total: assignment.unassigned.total,
            not_in_any_project: assignment.not_in_any_project.iter().cloned().collect(),
            excluded_everywhere: assignment.excluded_everywhere.iter().cloned().collect(),
            complete: assignment.unassigned.complete,
        },
        patterns,
    }
}

fn write_short_check(path: &Path, cache: ShortCheckCache) {
    if let Err(error) = write_json_atomic_if_changed(path, &cache) {
        eprintln!("warning: cannot cache short check: {error}");
    }
}

fn refresh_active_patterns(status: &mut RepoStatus, lazy: &LazyStatus, repo: &Path) {
    for unit in &mut status.units {
        let solution = lazy.solutions.iter().find(|solution| {
            let solution_path = PathBuf::from(&solution.path);
            let relative = if path_under(&solution_path, repo) {
                slash_relative(repo, &solution_path)
            } else {
                relative_display(&solution_path)
            };
            relative == unit.path
        });
        for pattern in &mut unit.patterns {
            pattern.active = solution.is_some_and(|solution| {
                solution
                    .profiles
                    .iter()
                    .any(|profile| profile.profile == pattern.profile && profile.active)
            });
        }
    }
}

fn short_check_key(
    repo: &Path,
    settings: &RepoSettings,
    global: &GlobalSettings,
    lazy: Option<&LazyStatus>,
    dependencies: &ShortCheckDependencies,
    cache_dir: &Path,
    mixenc_config: &Path,
) -> String {
    let calculate = || -> Result<String> {
        let mut hasher = Sha256::new();
        // Another repoprobe (an update, a rebuild) computes the layers anew instead of handing
        // back what the previous one cached.
        hasher.update(env!("CARGO_PKG_VERSION"));
        if let Ok(executable) = std::env::current_exe() {
            hash_optional_file_fingerprint(&mut hasher, &executable)?;
        }
        hasher.update(serde_json::to_vec(settings)?);
        hasher.update(serde_json::to_vec(global)?);
        hasher.update(display_path(repo));
        if let Ok(cache) = read_json::<FileClassCache>(&cache_dir.join("file-classes.json")) {
            for (path, file) in cache.files {
                hasher.update(path);
                hasher.update(file.size.to_le_bytes());
                hasher.update(file.modified_ns.to_le_bytes());
                hasher.update(file.class);
            }
        }
        hash_optional_file_fingerprint(&mut hasher, &cache_dir.join("encodings.json"))?;
        hasher.update(crate::mirror::mixenc_state_key(mixenc_config)?);
        hash_optional_file_fingerprint(&mut hasher, &cache_dir.join("mixenc-files.json"))?;
        if let Ok(cache) = read_json::<LazyCache>(&cache_dir.join("lazymsbuild.json")) {
            hasher.update(cache.key);
            hasher.update(cache.database_key);
        }
        if let Ok(cache) = read_json::<CheckCache>(&cache_dir.join("lazymsbuild-check.json")) {
            hasher.update(cache.key);
        }
        hash_optional_file_fingerprint(
            &mut hasher,
            &cache_dir
                .parent()
                .unwrap_or(Path::new("."))
                .join("builds.json"),
        )?;
        if let Some(lazy) = lazy {
            let mirror_repo = mixenc_config
                .is_file()
                .then(|| crate::mirror::fallback_mirror_root(mixenc_config, repo))
                .flatten()
                .map(PathBuf::from);
            for (solution, profile) in lazy.solutions.iter().flat_map(|solution| {
                solution
                    .profiles
                    .iter()
                    .map(move |profile| (solution, profile))
            }) {
                let database = Path::new(&profile.folder).join("compile_commands.json");
                hasher.update(display_path(&database));
                hash_optional_file_fingerprint(&mut hasher, &database)?;
                let unit = if path_under(Path::new(&solution.path), repo) {
                    slash_relative(repo, Path::new(&solution.path))
                } else {
                    solution.path.clone()
                };
                let place = index_place(mirror_repo.as_deref(), &unit, &profile.profile, &database);
                hasher.update(display_path(&place.database));
                if let Some(summary) = summarize_index_at(&place, cache_dir)? {
                    hasher.update(summary.files.to_le_bytes());
                    hasher.update(summary.at);
                    hasher.update(summary.state);
                } else {
                    hasher.update(b"no-index");
                }
                hasher.update(
                    metadata_modified_ns(
                        &place
                            .database
                            .parent()
                            .unwrap_or(Path::new("."))
                            .join(".cache/clangd/repoprobe-index.json"),
                    )
                    .to_le_bytes(),
                );
            }
        }
        for path in &dependencies.files {
            hasher.update(path);
            hash_optional_file_fingerprint(&mut hasher, Path::new(path))?;
        }
        for path in &dependencies.directories {
            hasher.update(path);
            hasher.update(metadata_modified_ns(Path::new(path)).to_le_bytes());
        }
        Ok(format!("{:x}", hasher.finalize()))
    };
    calculate().unwrap_or_default()
}

fn hash_optional_file_fingerprint(hasher: &mut Sha256, path: &Path) -> Result<()> {
    if path.is_file() {
        hash_file_fingerprint(hasher, path)?;
    } else {
        hasher.update(display_path(path));
        hasher.update(b"missing");
    }
    Ok(())
}

fn database_translation_units(database: &Path, repo: &Path) -> Result<Vec<PathBuf>> {
    let entries: Vec<CompileEntry> = serde_json::from_slice(&fs::read(database)?)?;
    Ok(database_translation_units_from_entries(&entries, repo))
}

fn database_translation_units_from_entries(entries: &[CompileEntry], repo: &Path) -> Vec<PathBuf> {
    let mut files = BTreeMap::new();
    for entry in entries {
        let directory = if Path::new(&entry.directory).is_absolute() {
            PathBuf::from(&entry.directory)
        } else {
            repo.join(&entry.directory)
        };
        let file = resolve_path(&directory, &entry.file);
        files.insert(path_key(&file), file);
    }
    files.into_values().collect()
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
        status.remembered_solution = lazy_path_solution(path.as_ref());
        apply_editor_path(&mut status, path);
        return Ok(status);
    }
    let status_value = run_lazy(repo, &["status", "--all-solutions"])?;
    let mut status: LazyStatus =
        serde_json::from_value(status_value).context("invalid lazymsbuild status --json output")?;
    let path = run_lazy_optional(repo, &["path"])?;
    status.remembered_solution = lazy_path_solution(path.as_ref());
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

fn lazy_checks(
    root: &Path,
    repo: &Path,
    settings: &RepoSettings,
    files: &[PathBuf],
    solutions: &[LazySolution],
    remembered_solution: Option<&str>,
    refresh: bool,
) -> (BTreeMap<String, Vec<CheckReport>>, BTreeSet<String>) {
    let cache_file = root
        .join("repos")
        .join(&settings.id)
        .join("cache/lazymsbuild-check.json");
    let key = (|| {
        let mut hasher = Sha256::new();
        hasher.update(lazy_fingerprint(repo, files)?);
        for file in files.iter().filter(|file| {
            file.extension()
                .and_then(|extension| extension.to_str())
                .is_some_and(|extension| {
                    [
                        "c", "cc", "cpp", "cxx", "c++", "h", "hh", "hpp", "hxx", "inl", "idl",
                    ]
                    .iter()
                    .any(|candidate| extension.eq_ignore_ascii_case(candidate))
                })
        }) {
            hasher.update(display_path(file));
        }
        for profile in solutions
            .iter()
            .flat_map(|solution| solution.profiles.iter())
        {
            let database = Path::new(&profile.folder).join("compile_commands.json");
            hasher.update(display_path(&database));
            if database.exists() {
                hash_file_fingerprint(&mut hasher, &database)?;
            } else {
                hasher.update(b"missing");
            }
        }
        Ok::<_, anyhow::Error>(format!("{:x}", hasher.finalize()))
    })()
    .unwrap_or_default();
    if !refresh
        && !key.is_empty()
        && let Ok(cache) = read_json::<CheckCache>(&cache_file)
        && cache.key == key
    {
        return (cache.reports, cache.failed);
    }
    let mut reports = BTreeMap::new();
    let mut failed = BTreeSet::new();
    for solution in solutions {
        let output = command(lazymsbuild_executable())
            .arg("-C")
            .arg(repo)
            .arg("--solution")
            .arg(&solution.path)
            .args(["check", "--all-profiles", "--json"])
            .output();
        let parsed = output.ok().and_then(|output| {
            matches!(output.status.code(), Some(0 | 1))
                .then(|| serde_json::from_slice::<Vec<CheckReport>>(&output.stdout).ok())
                .flatten()
        });
        if let Some(value) = parsed {
            reports.insert(solution.path.clone(), value);
        } else {
            failed.insert(solution.path.clone());
        }
    }
    if let Some(remembered) = remembered_solution {
        match run_lazy_optional(repo, &["--solution", remembered, "path"]) {
            Ok(Some(_)) => {}
            Ok(None) => eprintln!(
                "warning: cannot restore lazymsbuild solution to {}",
                remembered
            ),
            Err(error) => eprintln!(
                "warning: cannot restore lazymsbuild solution to {}: {error:#}",
                remembered
            ),
        }
    }
    if !key.is_empty()
        && let Err(error) = write_json_atomic_if_changed(
            &cache_file,
            &CheckCache {
                key,
                reports: reports.clone(),
                failed: failed.clone(),
            },
        )
    {
        eprintln!("warning: cannot cache lazymsbuild check: {error}");
    }
    (reports, failed)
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

fn lazy_path_solution(path: Option<&serde_json::Value>) -> Option<String> {
    path.and_then(|value| value.get("solution"))
        .and_then(serde_json::Value::as_str)
        .map(str::to_string)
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
    let entries: Vec<CompileEntry> = serde_json::from_slice(&fs::read(database)?)?;
    summarize_database_entries(
        database,
        &entries,
        repo,
        all_settings,
        global,
        cache_dir,
        refresh,
    )
}

fn summarize_database_entries(
    database: &Path,
    entries: &[CompileEntry],
    repo: &Path,
    all_settings: &[RepoSettings],
    global: &GlobalSettings,
    cache_dir: &Path,
    refresh: bool,
) -> Result<PatternFiles> {
    let _cache_lock = DATABASE_CACHE_LOCK.lock().expect("database cache lock");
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
    let (files, repository_files) = analyse_compile_entries(entries, repo, all_settings, global);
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

#[derive(Clone, Deserialize, Serialize)]
struct CompileEntry {
    #[serde(default)]
    directory: String,
    file: String,
    #[serde(default)]
    arguments: Option<Vec<String>>,
    #[serde(default)]
    command: Option<String>,
}

#[derive(Deserialize)]
struct LazyBuildMeta {
    entries: BTreeMap<String, LazyBuildMetaEntry>,
    last_build: Option<LazyBuildMetaLastBuild>,
}

#[derive(Deserialize)]
struct LazyBuildMetaEntry {
    method: String,
    updated_at: String,
}

#[derive(Deserialize)]
struct LazyBuildMetaLastBuild {
    started_at: String,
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
        if joined.is_none() && argument.starts_with("/I") && argument.len() > 2 {
            joined = Some(argument[2..].to_string());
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

fn database_build_drift(database: &Path, build: Option<&BuildSummary>) -> Option<Vec<String>> {
    let build = build?;
    let folder = database.parent()?;
    let state = folder.ancestors().nth(3)?;
    let log = Path::new(&build.log);
    let events_name = format!("events-{}.jsonl", log.file_stem()?.to_string_lossy());
    let events_path = state.join("tmp").join(events_name);
    let meta: LazyBuildMeta = read_json(&folder.join("meta.json")).ok()?;
    let last_build = meta.last_build?;
    let events = fs::read_to_string(&events_path).ok()?;
    let mut sources = BTreeSet::new();
    let mut malformed = 0;
    for line in events.lines().filter(|line| !line.trim().is_empty()) {
        let value: serde_json::Value = match serde_json::from_str(line) {
            Ok(value) => value,
            Err(_) => {
                malformed += 1;
                continue;
            }
        };
        if value.get("t").and_then(serde_json::Value::as_str) != Some("cmd") {
            continue;
        }
        let Some(command) = value.get("cmd").and_then(serde_json::Value::as_str) else {
            continue;
        };
        let args = split_command(command);
        let compiler = args
            .first()
            .and_then(|arg| Path::new(arg).file_stem().and_then(|stem| stem.to_str()))
            .is_some_and(|stem| {
                stem.eq_ignore_ascii_case("cl") || stem.eq_ignore_ascii_case("clang-cl")
            });
        if !compiler {
            continue;
        }
        let project = value
            .get("project")
            .and_then(serde_json::Value::as_str)
            .map(Path::new);
        let directory = project.and_then(Path::parent).unwrap_or(folder);
        for arg in &args[1..] {
            let extension = Path::new(arg)
                .extension()
                .and_then(|extension| extension.to_str());
            if extension.is_some_and(|extension| {
                ["c", "cc", "cpp", "cxx", "c++"]
                    .iter()
                    .any(|candidate| extension.eq_ignore_ascii_case(candidate))
            }) {
                sources.insert(path_key(&resolve_path(directory, arg)));
            }
        }
    }
    if malformed > 0 {
        eprintln!(
            "warning: ignored {malformed} unreadable lazymsbuild event line(s) from {}",
            events_path.display()
        );
    }
    Some(
        sources
            .into_iter()
            .filter(|source| {
                meta.entries.get(source).is_none_or(|entry| {
                    entry.method != "build" || entry.updated_at < last_build.started_at
                })
            })
            .collect(),
    )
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

#[cfg(test)]
pub(crate) fn index_is_stale(database: &Path, cache_dir: &Path) -> Result<bool> {
    Ok(summarize_index(database, cache_dir)?.is_none_or(|summary| summary.state == "stale"))
}

fn metadata_modified_ns(path: &Path) -> u128 {
    fs::metadata(path)
        .and_then(|metadata| metadata.modified())
        .map(|modified| modified_ns(&modified))
        .unwrap_or(0)
}

fn add_index_old_clangd_gap(root: &Path, database: &Path, gaps: &mut crate::index::GapSummary) {
    let marker: Option<IndexMarker> = database
        .parent()
        .and_then(|folder| read_json(&folder.join(".cache/clangd/repoprobe-index.json")).ok());
    // An unfinished marker (a run in progress or cut short) or one without a version says
    // nothing about the clangd that made the index.
    let Some(marker) =
        marker.filter(|marker| !marker.finished_at.is_empty() && !marker.clangd.version.is_empty())
    else {
        return;
    };
    // Looking clangd up walks several folders: once per process, not once per pattern.
    static CURRENT: std::sync::OnceLock<Option<String>> = std::sync::OnceLock::new();
    let current = CURRENT.get_or_init(|| {
        crate::jobs::find_clangd(root)
            .ok()
            .flatten()
            .map(|clangd| clangd.version)
            .filter(|version| !version.is_empty())
    });
    let old = current
        .as_ref()
        .is_some_and(|version| *version != marker.clangd.version);
    if old {
        gaps.kinds.insert("index_old_clangd".to_string(), 1);
        gaps.total = gaps.kinds.values().sum();
    }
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
            hooks: None,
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
            source_database_modified_ns: None,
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

        let lowercase_msvc_switches = CompileEntry {
            directory: directory.to_string_lossy().to_string(),
            file: "main.cpp".to_string(),
            arguments: Some(vec![
                "/interface".into(),
                "/internalPartition".into(),
                "/ifcOutput".into(),
                "ignored.obj".into(),
                "/Ireal".into(),
            ]),
            command: None,
        };
        assert_eq!(
            include_directories(&lowercase_msvc_switches, directory),
            vec![directory.join("real")]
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

    #[test]
    fn generated_names_follow_idl_outputs_and_com_type_suffixes() {
        let stems = BTreeSet::from(["proxy".to_string()]);
        for name in [
            "proxy_h.h",
            r"out\proxy.h",
            "proxy_i.c",
            "proxy_p.c",
            "proxy.tlb",
            "dlldata.c",
            "import.tlh",
            "import.tli",
        ] {
            assert!(generated_include_name(name, &stems), "{name}");
        }
        assert!(!generated_include_name("proxy_other.h", &stems));
        assert!(!generated_include_name(r"generated\ordinary.h", &stems));
    }

    #[test]
    fn unassigned_reports_never_project_and_excluded_only_separately() {
        let temp = tempdir().unwrap();
        let repo = temp.path().join("repo");
        fs::create_dir_all(&repo).unwrap();
        let source = repo.join("source.cpp");
        let excluded = repo.join("excluded.cpp");
        let missing = repo.join("missing.cpp");
        let notes = repo.join("notes.txt");
        let classes = vec![
            (source.clone(), "cpp".to_string()),
            (excluded.clone(), "cpp".to_string()),
            (missing.clone(), "cpp".to_string()),
            (notes.clone(), "other_text".to_string()),
        ];
        let reports = BTreeMap::from([(
            display_path(&repo.join("Demo.sln")),
            vec![CheckReport {
                profile: "Debug|x64".to_string(),
                database_exists: true,
                coverage: CheckCoverage::default(),
                stale: Vec::new(),
                unreadable: BTreeMap::new(),
                projects: vec![CheckProject {
                    name: "Demo".to_string(),
                    path: display_path(&repo.join("Demo.vcxproj")),
                    builds: true,
                    configuration_type: Some("Application".to_string()),
                    sources: vec![display_path(&source)],
                    excluded: vec![display_path(&excluded)],
                    headers: Vec::new(),
                }],
            }],
        )]);
        let assignment = calculate_assignments(
            &repo,
            &classes,
            &SkipGlobs::new(&[]).unwrap(),
            &[],
            AssignmentContext {
                reports: &reports,
                analysed_files: &BTreeSet::new(),
                solution_count: 1,
                failed_count: 0,
            },
        );
        assert_eq!(assignment.unassigned.total, 2);
        assert_eq!(assignment.unassigned.not_in_any_project, 1);
        assert_eq!(assignment.unassigned.excluded_everywhere, 1);
        assert_eq!(
            assignment.not_in_any_project,
            BTreeSet::from([display_path(&missing)])
        );
        assert_eq!(
            assignment.excluded_everywhere,
            BTreeSet::from([display_path(&excluded)])
        );
        assert!(
            !assignment
                .not_in_any_project
                .contains(&display_path(&notes))
        );
        assert!(assignment.unassigned.complete);
    }

    #[test]
    fn unreadable_scanned_file_becomes_include_not_found() {
        let path = PathBuf::from(r"C:\repo\locked.h");
        let mut files = crate::index::CheckFiles::default();
        add_unreadable_problem(
            &mut files,
            &crate::include_scan::UnreadableFile {
                path: path.clone(),
                error: "access denied".to_string(),
            },
        );
        assert_eq!(files.include_not_found.len(), 1);
        assert_eq!(files.include_not_found[0].name, display_path(&path));
        assert_eq!(files.include_not_found[0].reason, "unreadable");
        assert_eq!(files.include_not_found[0].from, [display_path(&path)]);
    }

    #[test]
    fn parse_errors_exclude_unresolved_include_closures() {
        let temp = tempdir().unwrap();
        let repo = temp.path().join("repo");
        let cache = temp.path().join("cache");
        let database = temp.path().join("compile_commands.json");
        fs::create_dir_all(&repo).unwrap();
        let broken = repo.join("broken.cpp");
        let other = repo.join("other.cpp");
        fs::write(&broken, b"#include \"missing.h\"\n").unwrap();
        fs::write(&other, b"int value;\n").unwrap();
        fs::write(
            &database,
            serde_json::to_vec(&serde_json::json!([
                {
                    "directory": display_path(&repo),
                    "file": display_path(&broken),
                    "arguments": []
                },
                {
                    "directory": display_path(&repo),
                    "file": display_path(&other),
                    "arguments": []
                }
            ]))
            .unwrap(),
        )
        .unwrap();
        let analysis = crate::index::Analysis {
            analysed: 2,
            inside: 2,
            registered: 0,
            other: 0,
            translation_units: 2,
            headers: 0,
            matched: 2,
            stale: 0,
            unindexed: 0,
            too_long: 0,
            had_errors: 2,
            had_error_paths: vec![display_path(&broken), display_path(&other)],
            analysed_paths: vec![display_path(&broken), display_path(&other)],
            digest_mode: "xxh3",
            version: Some(20),
            unreadable_shards: 0,
            stale_files: Vec::new(),
            unindexed_files: Vec::new(),
            unsavable_files: Vec::new(),
        };
        let (files, _, _) = layered_files(
            &database,
            LayerCheckContext {
                repo: &repo,
                idl_stems: &BTreeSet::from(["proxy".to_string()]),
                cache_dir: &cache,
                all_settings: &[],
                global: &GlobalSettings::default(),
                analysis: Some(&analysis),
                report: None,
                prepared: None,
            },
        )
        .unwrap();
        assert_eq!(files.parse_errors, [display_path(&other)]);
        assert_eq!(files.include_not_found[0].name, "missing.h");
    }

    #[test]
    fn build_database_drift_uses_build_logger_entries() {
        let temp = tempdir().unwrap();
        let state = temp.path().join("state");
        let profile = state.join("profiles/XX/Debug_x64");
        let repo = temp.path().join("repo");
        fs::create_dir_all(&profile).unwrap();
        fs::create_dir_all(state.join("logs")).unwrap();
        fs::create_dir_all(state.join("tmp")).unwrap();
        fs::create_dir_all(&repo).unwrap();
        let source = repo.join("main.cpp");
        fs::write(&source, "int main() { return 0; }\n").unwrap();
        let project = repo.join("Demo.vcxproj");
        fs::write(&project, "<Project />").unwrap();
        let database = profile.join("compile_commands.json");
        fs::write(&database, "[]").unwrap();
        let log = state.join("logs/20261206-180703.log");
        fs::write(&log, "build").unwrap();
        fs::write(
            state.join("tmp/events-20261206-180703.jsonl"),
            serde_json::to_string(&serde_json::json!({
                "t": "cmd",
                "project": project,
                "cmd": "cl.exe /c main.cpp"
            }))
            .unwrap(),
        )
        .unwrap();
        let build = BuildSummary {
            state: "succeeded".to_string(),
            at: "2026-12-06T18:07:04.000+09:00".to_string(),
            errors: 0,
            warnings: 0,
            error: None,
            log: display_path(&log),
            job_log: String::new(),
            job: "job".to_string(),
            binlog: None,
        };
        let meta = |method: &str, updated_at: &str| {
            serde_json::json!({
                "entries": {
                    path_key(&source): {
                        "method": method,
                        "updated_at": updated_at
                    }
                },
                "last_build": {
                    "started_at": "2026-12-06T18:07:03.000+09:00"
                }
            })
        };
        fs::write(
            profile.join("meta.json"),
            serde_json::to_vec(&meta("build", "2026-12-06T18:07:03.100+09:00")).unwrap(),
        )
        .unwrap();
        assert!(
            database_build_drift(&database, Some(&build))
                .unwrap()
                .is_empty()
        );

        fs::write(
            profile.join("meta.json"),
            serde_json::to_vec(&meta("design-time", "2026-12-06T18:06:00.000+09:00")).unwrap(),
        )
        .unwrap();
        assert_eq!(
            database_build_drift(&database, Some(&build)).unwrap(),
            [path_key(&source)]
        );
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
    fn a_cached_status_takes_the_editor_pattern_from_this_run() {
        let repo = Path::new(r"C:\src\repo");
        let pattern = |profile: &str, active: bool| PatternStatus {
            configuration: profile.split('|').next().unwrap().to_string(),
            platform: profile.split('|').nth(1).unwrap().to_string(),
            profile: profile.to_string(),
            policy: Policy::Target,
            reason: None,
            new: false,
            active,
            db: None,
            build: None,
            files: None,
            index: None,
            mirror: None,
            gaps: None,
        };
        let mut status = RepoStatus {
            id: "repo-1".to_string(),
            path: display_path(repo),
            kind: "repo".to_string(),
            error: None,
            files: FileCounts::default(),
            analysed_translation_units: 0,
            cpp_sources_not_in_any_target_database: 0,
            analysed_files: 0,
            hidden_or_excluded_only: 0,
            unassigned: Default::default(),
            skipped_units: Vec::new(),
            units: vec![UnitStatus {
                path: "Demo.sln".to_string(),
                kind: "sln".to_string(),
                policy: Policy::Target,
                reason: None,
                new: false,
                patterns: vec![pattern("Debug|x64", true), pattern("Release|x64", false)],
            }],
            mirror: None,
            clangd: None,
            mirror_root: None,
            read_at: None,
            previous: None,
        };
        // The person switched to Release|x64 since the cache was written.
        let lazy = LazyStatus {
            remembered_solution: Some(r"C:\src\repo\XX.sln".to_string()),
            solutions: vec![LazySolution {
                path: r"C:\src\repo\Demo.sln".to_string(),
                active_profile: Some("Release|x64".to_string()),
                profiles: vec![
                    lazy_profile("Debug|x64", false),
                    lazy_profile("Release|x64", true),
                ],
            }],
        };
        refresh_active_patterns(&mut status, &lazy, repo);
        let active: Vec<bool> = status.units[0].patterns.iter().map(|p| p.active).collect();
        assert_eq!(active, [false, true]);
    }

    #[test]
    fn only_the_editor_pattern_is_active() {
        // lazymsbuild keeps an active profile in each solution; the editor reads one of them.
        let two_solutions = || LazyStatus {
            remembered_solution: Some(r"C:\repo\YY.sln".to_string()),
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
