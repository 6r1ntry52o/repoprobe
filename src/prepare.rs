//! `repoprobe prepare`: one call that makes every repository of a workspace analysable with
//! clangd. It registers the workspace, picks each repository's pattern, makes its database (and
//! builds when generated files are missing), switches it (clangd's per-repository section),
//! mirrors files clangd cannot read as they are, indexes, puts the editor's and Copilot CLI's
//! clangd settings right (keeping a copy of what it changes), checks, and reports what is left.
//! `--dry-run` reports the same picture without running anything.

use crate::jobs::{self, JobKindArg};
use crate::model::{
    ClangdPart, JobState, PatternStatus, Policy, RepoStatus, Status, UnitStatus, WorkspaceStatus,
};
use crate::process::command;
use crate::status::{build_status, check_pattern, discover_units};
use crate::storage::*;
use anyhow::{Context, Result, anyhow, bail};
use jsonc_parser::ParseOptions;
use jsonc_parser::cst::{CstInputValue, CstNode, CstRootNode};
use serde::Serialize;
use serde_json::{Value, json};
use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::time::Instant;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BuildMode {
    /// Build only when the check finds generated files that are not there yet.
    Auto,
    Always,
    Never,
}

#[derive(Clone, Debug)]
pub struct Options {
    pub workspace: Option<PathBuf>,
    pub repo: Option<String>,
    pub unit: Option<String>,
    pub profile: Option<String>,
    pub all_patterns: bool,
    pub build: BuildMode,
    pub settings: bool,
    pub dry_run: bool,
}

#[derive(Clone, Debug, Serialize)]
pub struct Report {
    /// Every prepared repository has a database, an index, and clangd reading the right database.
    pub ready: bool,
    pub dry_run: bool,
    pub workspace: Option<String>,
    pub tools: Tools,
    pub repos: Vec<RepoReport>,
    pub skipped: Vec<Skipped>,
    pub settings: Vec<SettingsChange>,
    /// clangd must restart (VS Code: "clangd: Restart language server") to read the new settings.
    pub restart_clangd: bool,
    pub next: Vec<String>,
}

#[derive(Clone, Debug, Serialize)]
pub struct Tools {
    pub repoprobe: String,
    pub lazymsbuild: String,
    pub mixenc: String,
    pub clangd: Option<ClangdPart>,
}

#[derive(Clone, Debug, Serialize)]
pub struct Skipped {
    pub name: String,
    pub path: String,
    pub reason: String,
}

#[derive(Clone, Debug, Serialize)]
pub struct RepoReport {
    pub id: String,
    pub name: String,
    pub path: String,
    pub unit: String,
    pub profile: String,
    /// `argument`, `active` (the pattern the editor already reads) or `default`.
    pub chosen: String,
    pub other_patterns: Vec<String>,
    pub steps: Vec<Step>,
    pub db_entries: usize,
    pub coverage: Option<[usize; 2]>,
    pub index: Option<String>,
    pub index_files: Option<usize>,
    pub mirror: Option<MirrorReport>,
    pub clangd: Option<String>,
    pub clangd_reason: Option<String>,
    pub gaps_total: usize,
    pub gaps: BTreeMap<String, usize>,
    pub unchecked: Vec<String>,
    pub ready: bool,
    /// Ready, and the check found no gap at all.
    pub complete: bool,
    pub next: Vec<String>,
}

#[derive(Clone, Debug, Serialize)]
pub struct MirrorReport {
    pub needed: bool,
    pub synced_at: Option<String>,
    pub files: usize,
    pub mirrored: usize,
    pub failed: usize,
    pub undecided: usize,
    pub estimated: usize,
    pub stale: usize,
}

#[derive(Clone, Debug, Serialize, serde::Deserialize)]
pub struct Step {
    pub step: String,
    pub state: String,
    pub seconds: f64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub detail: Option<String>,
}

#[derive(Clone, Debug, Serialize)]
pub struct SettingsChange {
    pub file: String,
    pub backup: Option<String>,
    pub changes: Vec<String>,
}

struct Plan {
    id: String,
    name: String,
    path: String,
    unit: String,
    profile: String,
    chosen: &'static str,
    others: Vec<(String, String)>,
    /// The editor already reads this pattern and clangd reads its database: no switch.
    switched: bool,
}

pub fn run(root: &Path, options: &Options) -> Result<Report> {
    let repaired = crate::repair::run(
        root,
        &crate::repair::Options {
            workspace: options.workspace.clone(),
            dry_run: options.dry_run,
            settings: options.settings,
            all_workspaces: false,
        },
    )?;
    let workspace = match &options.workspace {
        Some(file) => {
            let file = absolute(file)?;
            if !file.is_file() {
                bail!("workspace file not found: {}", file.display());
            }
            // Registered, with every folder (a folder added to the file later registers again).
            let registered = workspace_list(root)?
                .workspaces
                .iter()
                .any(|item| paths_equal(Path::new(&item.file), &file))
                && crate::workspace::parse_workspace(&file)?
                    .1
                    .iter()
                    .all(|path| find_repo_setting(root, path).is_ok_and(|found| found.is_some()));
            if !options.dry_run && !registered {
                progress("registering the workspace");
                register_workspace_quiet(root, &file)?;
            }
            Some(file)
        }
        None => None,
    };
    let only = options
        .repo
        .as_deref()
        .map(|repo| resolve_setting(root, repo))
        .transpose()?
        .map(|settings| settings.id);
    if workspace.is_none() && only.is_none() {
        bail!("give --workspace FILE.code-workspace or a registered repository");
    }
    if options.unit.is_some() != options.profile.is_some() {
        bail!("--unit and --profile must be given together");
    }
    if options.unit.is_some() && only.is_none() {
        bail!("--unit and --profile need a repository");
    }
    if options.dry_run
        && let Some(file) = &workspace
        && !workspace_list(root)?
            .workspaces
            .iter()
            .any(|item| paths_equal(Path::new(&item.file), file))
    {
        bail!(
            "the workspace is not registered yet; run without --dry-run (it registers it) or `repoprobe workspace add`"
        );
    }

    progress("reading the workspace");
    // Only looking (`--dry-run`, the editors' "status" tool): answer within the status wait
    // (12-07: reading every repository again from scratch did not answer on a large workspace,
    // above all while a job ran). Preparing reads everything again.
    let status = if options.dry_run {
        let read = crate::status::build_status_within(
            root,
            workspace.as_deref(),
            false,
            crate::refresh::wait_from(None),
        )?;
        crate::refresh::continue_reading(root, &read.abandoned);
        read.status
    } else {
        build_status(root, workspace.as_deref(), true)?
    };
    let tools = tools(root, &status)?;
    let mut skipped = Vec::new();
    let mut plans = Vec::new();
    for repo in &status.repos {
        if only.as_deref().is_some_and(|id| id != repo.id) {
            continue;
        }
        let name = folder_name(&status.workspaces, repo);
        if let Some(error) = &repo.error {
            skipped.push(Skipped {
                name,
                path: repo.path.clone(),
                reason: format!("cannot read the repository: {error}"),
            });
            continue;
        }
        let explicit = options.unit.as_deref().zip(options.profile.as_deref());
        match choose_pattern(repo, explicit)? {
            Some((unit, profile, chosen)) => {
                let others = target_patterns(repo)
                    .into_iter()
                    .filter(|(u, p)| !(u == &unit && p == &profile))
                    .collect();
                let active = repo.units.iter().any(|candidate| {
                    candidate.path == unit
                        && candidate
                            .patterns
                            .iter()
                            .any(|pattern| pattern.profile == profile && pattern.active)
                });
                let clangd_ok = repo
                    .clangd
                    .as_ref()
                    .is_some_and(|clangd| matches!(clangd.state.as_str(), "correct" | "entry"));
                plans.push(Plan {
                    id: repo.id.clone(),
                    name,
                    path: repo.path.clone(),
                    unit,
                    profile,
                    chosen,
                    others,
                    switched: active && clangd_ok,
                });
            }
            None => skipped.push(Skipped {
                name,
                path: repo.path.clone(),
                reason: if repo.units.is_empty() {
                    "no .sln or .slnx (nothing to build or analyse with clangd)".to_string()
                } else {
                    "every build unit or pattern is hidden or excluded".to_string()
                },
            }),
        }
    }
    let mut steps: BTreeMap<String, Vec<Step>> = BTreeMap::new();
    let mut restart_clangd = false;
    if !options.dry_run {
        for plan in &plans {
            let started = Instant::now();
            let repo_steps = match prepare_repo(root, workspace.as_deref(), plan, options) {
                Ok((repo_steps, restart)) => {
                    restart_clangd |= restart;
                    repo_steps
                }
                Err(error) => vec![failed_step("prepare", started, error)],
            };
            steps.insert(plan.id.clone(), repo_steps);
        }
    }

    let mut settings = repaired.settings;
    if options.settings && !options.dry_run {
        let fresh = build_status(root, workspace.as_deref(), false)?;
        let prepared: Vec<&RepoStatus> = fresh
            .repos
            .iter()
            .filter(|repo| plans.iter().any(|plan| plan.id == repo.id))
            .collect();
        let entry_needed = prepared.iter().any(|repo| mirror_needed(repo));
        let bin = stable_bin()?;
        for file in editor_workspaces(&fresh.workspaces, &prepared) {
            progress(&format!("clangd settings in {}", display_path(&file)));
            if let Some(change) = fix_workspace_settings(root, &file, entry_needed, &bin)? {
                restart_clangd = true;
                settings.push(change);
            }
        }
        if let Some(change) = fix_copilot_lsp(root, entry_needed, &bin, tools.clangd.as_ref())? {
            settings.push(change);
        }
    }

    progress("checking");
    let status = if options.dry_run {
        status
    } else {
        build_status(root, workspace.as_deref(), true)?
    };
    let mut repos = Vec::new();
    for plan in &plans {
        let repo_steps = steps.remove(&plan.id).unwrap_or_default();
        repos.push(report_repo(
            root,
            &status,
            plan,
            repo_steps,
            tools.clangd.is_some(),
        )?);
    }
    let ready = !repos.is_empty() && repos.iter().all(|repo| repo.ready);
    let mut next = Vec::new();
    if tools.clangd.is_none() {
        next.push(
            "clangd was not found: install the VS Code clangd extension (llvm-vs-code-extensions.vscode-clangd) and run \"clangd: Download language server\", or set clangd.path or REPOPROBE_CLANGD, then run prepare again".to_string(),
        );
    }
    if repos.is_empty() {
        next.push("no repository with a .sln or .slnx to prepare".to_string());
    }
    if restart_clangd {
        next.push(
            "restart clangd so it reads the new settings (VS Code: \"clangd: Restart language server\" or reload the window)".to_string(),
        );
    }
    Ok(Report {
        ready,
        dry_run: options.dry_run,
        workspace: workspace.as_deref().map(display_path),
        tools,
        repos,
        skipped,
        settings,
        restart_clangd,
        next,
    })
}

fn progress(message: &str) {
    eprintln!("prepare: {message}");
}

fn register_workspace_quiet(root: &Path, file: &Path) -> Result<()> {
    let workspace = crate::workspace::register_workspace(root, file)?;
    let mut list = workspace_list(root)?;
    if !list
        .workspaces
        .iter()
        .any(|item| paths_equal(Path::new(&item.file), file))
    {
        list.workspaces.push(registered_workspace(file));
    }
    if let Some(item) = list
        .workspaces
        .iter_mut()
        .find(|item| paths_equal(Path::new(&item.file), file))
    {
        item.fingerprint = crate::workspace::workspace_fingerprint(file);
    }
    save_workspace_list(root, &list)?;
    // Like `workspace add`: the patterns found now are not "new".
    for folder in &workspace.folders {
        let Some(id) = &folder.repo else { continue };
        let mut settings = resolve_setting(root, id)?;
        let Ok(units) = discover_units(root, &settings, true) else {
            continue;
        };
        let before = settings.seen.len();
        for unit in &units {
            for pattern in &unit.patterns {
                let key = format!("{}|{}", unit.path, pattern.profile);
                if !settings.seen.contains(&key) {
                    settings.seen.push(key);
                }
            }
        }
        if settings.seen.len() != before {
            save_repo_settings(root, &settings)?;
        }
    }
    Ok(())
}

fn folder_name(workspaces: &[WorkspaceStatus], repo: &RepoStatus) -> String {
    workspaces
        .iter()
        .flat_map(|workspace| &workspace.folders)
        .find(|folder| folder.repo.as_deref() == Some(repo.id.as_str()))
        .map(|folder| folder.name.clone())
        .filter(|name| !name.is_empty())
        .or_else(|| {
            Path::new(&repo.path)
                .file_name()
                .and_then(|name| name.to_str())
                .map(str::to_string)
        })
        .unwrap_or_else(|| repo.id.clone())
}

fn target_units(repo: &RepoStatus) -> Vec<&UnitStatus> {
    repo.units
        .iter()
        .filter(|unit| unit.policy == Policy::Target)
        .filter(|unit| {
            unit.patterns
                .iter()
                .any(|pattern| pattern.policy == Policy::Target)
        })
        .collect()
}

fn target_patterns(repo: &RepoStatus) -> Vec<(String, String)> {
    target_units(repo)
        .into_iter()
        .flat_map(|unit| {
            unit.patterns
                .iter()
                .filter(|pattern| pattern.policy == Policy::Target)
                .map(|pattern| (unit.path.clone(), pattern.profile.clone()))
        })
        .collect()
}

/// The pattern to prepare: the one asked for, else the one the editor already reads, else the
/// shallowest solution's `Debug|x64` (or the nearest to it).
pub(crate) fn choose_pattern(
    repo: &RepoStatus,
    explicit: Option<(&str, &str)>,
) -> Result<Option<(String, String, &'static str)>> {
    if let Some((unit, profile)) = explicit {
        let unit_path = unit.replace('\\', "/");
        let Some(found) = repo
            .units
            .iter()
            .find(|candidate| candidate.path == unit_path)
        else {
            bail!(
                "unknown unit '{unit}'; candidates: {}",
                repo.units
                    .iter()
                    .map(|candidate| candidate.path.as_str())
                    .collect::<Vec<_>>()
                    .join(", ")
            );
        };
        if !found
            .patterns
            .iter()
            .any(|pattern| pattern.profile == profile)
        {
            bail!(
                "unknown profile '{profile}' for '{unit}'; candidates: {}",
                found
                    .patterns
                    .iter()
                    .map(|pattern| pattern.profile.as_str())
                    .collect::<Vec<_>>()
                    .join(", ")
            );
        }
        return Ok(Some((unit_path, profile.to_string(), "argument")));
    }
    let units = target_units(repo);
    for unit in &units {
        if let Some(pattern) = unit
            .patterns
            .iter()
            .find(|pattern| pattern.active && pattern.policy == Policy::Target)
        {
            return Ok(Some((unit.path.clone(), pattern.profile.clone(), "active")));
        }
    }
    let Some(unit) = units
        .iter()
        .min_by_key(|unit| (unit.path.matches('/').count(), unit.path.to_lowercase()))
    else {
        return Ok(None);
    };
    let pattern = unit
        .patterns
        .iter()
        .filter(|pattern| pattern.policy == Policy::Target)
        .min_by_key(|pattern| profile_rank(pattern))
        .ok_or_else(|| anyhow!("no target pattern in {}", unit.path))?;
    Ok(Some((
        unit.path.clone(),
        pattern.profile.clone(),
        "default",
    )))
}

fn profile_rank(pattern: &PatternStatus) -> u8 {
    let debug = pattern.configuration.eq_ignore_ascii_case("Debug");
    let platform = pattern.platform.to_ascii_lowercase();
    match (debug, platform.as_str()) {
        (true, "x64") => 0,
        (true, "win32" | "x86") => 1,
        (true, _) => 2,
        (false, "x64") => 3,
        _ => 4,
    }
}

fn find_pattern<'a>(
    status: &'a Status,
    id: &str,
    unit: &str,
    profile: &str,
) -> Option<(&'a RepoStatus, &'a PatternStatus)> {
    let repo = status.repos.iter().find(|repo| repo.id == id)?;
    let pattern = repo
        .units
        .iter()
        .find(|candidate| candidate.path == unit)?
        .patterns
        .iter()
        .find(|candidate| candidate.profile == profile)?;
    Some((repo, pattern))
}

fn database_entries(root: &Path, plan: &Plan, unit: &str, profile: &str) -> Result<usize> {
    let settings = resolve_setting(root, &plan.id)?;
    let units = discover_units(root, &settings, false)?;
    Ok(units
        .iter()
        .find(|candidate| candidate.path == unit)
        .and_then(|candidate| {
            candidate
                .patterns
                .iter()
                .find(|pattern| pattern.profile == profile)
        })
        .and_then(|pattern| pattern.db.as_ref())
        .map_or(0, |database| database.entries))
}

fn prepare_repo(
    root: &Path,
    workspace: Option<&Path>,
    plan: &Plan,
    options: &Options,
) -> Result<(Vec<Step>, bool)> {
    let mut steps = Vec::new();
    let mut restart = false;
    let label = format!("{} {} {}", plan.name, plan.unit, plan.profile);
    let settings = resolve_setting(root, &plan.id)?;
    let units = discover_units(root, &settings, true)?;
    let database = units
        .iter()
        .find(|unit| unit.path == plan.unit)
        .and_then(|unit| {
            unit.patterns
                .iter()
                .find(|pattern| pattern.profile == plan.profile)
        })
        .and_then(|pattern| pattern.db.clone());
    let needs_database = database
        .as_ref()
        .is_none_or(|database| database.entries == 0 || database.stale_projects > 0);

    // 1. The database (a build writes it too).
    if options.build == BuildMode::Always {
        steps.push(run_job(root, JobKindArg::Build, plan, &label, false));
        if database_entries(root, plan, &plan.unit, &plan.profile)? == 0 {
            steps.push(run_job(root, JobKindArg::Db, plan, &label, false));
        }
    } else if needs_database {
        steps.push(run_job(root, JobKindArg::Db, plan, &label, false));
    }
    if database_entries(root, plan, &plan.unit, &plan.profile)? == 0 {
        steps.push(Step {
            step: "switch".to_string(),
            state: "skipped".to_string(),
            seconds: 0.0,
            detail: Some("the pattern has no database".to_string()),
        });
        return Ok((steps, restart));
    }

    // 2. The switch: clangd's per-repository section names this pattern's database. The mirror
    // reads the active pattern's database, so it comes after.
    let started = Instant::now();
    let switch = if plan.switched {
        None
    } else {
        progress(&format!("{label}: switch"));
        Some(jobs::switch(
            root,
            &plan.id,
            &plan.unit,
            &plan.profile,
            false,
        ))
    };
    match switch {
        None => {}
        Some(Ok(result)) => {
            restart |= result.restart_clangd;
            steps.push(Step {
                step: "switch".to_string(),
                state: if result.exit_code == 0 {
                    "succeeded"
                } else {
                    "failed"
                }
                .to_string(),
                seconds: round(started.elapsed().as_secs_f64()),
                detail: Some(result.message),
            });
        }
        Some(Err(error)) => steps.push(Step {
            step: "switch".to_string(),
            state: "failed".to_string(),
            seconds: round(started.elapsed().as_secs_f64()),
            detail: Some(format!("{error:#}")),
        }),
    }

    // 3. A build when the database names generated files that are not there yet.
    if options.build == BuildMode::Auto {
        let units = discover_units(root, &settings, true)?;
        let check = check_pattern(root, &plan.id, &plan.unit, &plan.profile)?;
        let missing = check
            .gaps
            .kinds
            .get("missing_generated")
            .copied()
            .unwrap_or(0);
        let pattern = units
            .iter()
            .find(|unit| unit.path == plan.unit)
            .and_then(|unit| {
                unit.patterns
                    .iter()
                    .find(|pattern| pattern.profile == plan.profile)
            });
        // A build that failed after the database was made fails again: it is not repeated
        // (`--build always` or `repoprobe build` runs it after the cause is fixed).
        let failed_before = pattern.and_then(|pattern| {
            let build = pattern.build.as_ref()?;
            let database = pattern.db.as_ref()?;
            let built = chrono::DateTime::parse_from_rfc3339(&build.at).ok()?;
            let made = chrono::DateTime::parse_from_rfc3339(&database.at).ok()?;
            (build.state == "failed" && built >= made).then(|| {
                build
                    .error
                    .clone()
                    .unwrap_or_else(|| format!("{} errors", build.errors))
            })
        });
        if missing > 0
            && let Some(error) = failed_before
        {
            steps.push(Step {
                step: "build".to_string(),
                state: "skipped".to_string(),
                seconds: 0.0,
                detail: Some(format!(
                    "{missing} generated files are missing, but the last build after this database failed ({error}); fix it, then run prepare --build always"
                )),
            });
        } else if missing > 0 {
            progress(&format!(
                "{label}: {missing} generated files are missing; building"
            ));
            steps.push(run_job(root, JobKindArg::Build, plan, &label, false));
            if database_entries(root, plan, &plan.unit, &plan.profile)? == 0 {
                steps.push(run_job(root, JobKindArg::Db, plan, &label, false));
            }
        }
    }

    // 4. The mirror, when clangd cannot read some files as they are.
    let status = build_status(root, workspace, false)?;
    if status
        .repos
        .iter()
        .find(|repo| repo.id == plan.id)
        .is_some_and(mirror_needed)
    {
        let started = Instant::now();
        progress(&format!("{}: mirror", plan.name));
        let step = match jobs::queue_mirror_with_created(root, &plan.id, false)
            .and_then(|(job, created)| jobs::wait_job(root, &job.id, created))
        {
            Ok(outcome) => job_step("mirror", started, &outcome.job),
            Err(error) => failed_step("mirror", started, error),
        };
        steps.push(step);
    }

    // 5. The index (clangd's background index of this pattern).
    if let Some(database) = find_pattern(&status, &plan.id, &plan.unit, &plan.profile)
        .and_then(|(_, pattern)| pattern.db.clone())
        && crate::status::pattern_index_is_stale(
            root,
            &plan.id,
            &plan.unit,
            &plan.profile,
            Path::new(&database.path),
        )?
    {
        steps.push(run_job(root, JobKindArg::Index, plan, &label, false));
    }

    // 6. The databases of the other target patterns (no index: that is made when one is used).
    if options.all_patterns {
        for (unit, profile) in &plan.others {
            if database_entries(root, plan, unit, profile)? > 0 {
                continue;
            }
            let other = Plan {
                id: plan.id.clone(),
                name: plan.name.clone(),
                path: plan.path.clone(),
                unit: unit.clone(),
                profile: profile.clone(),
                chosen: plan.chosen,
                others: Vec::new(),
                switched: false,
            };
            let label = format!("{} {} {}", plan.name, unit, profile);
            steps.push(run_job(root, JobKindArg::Db, &other, &label, true));
        }
    }
    Ok((steps, restart))
}

fn run_job(root: &Path, kind: JobKindArg, plan: &Plan, label: &str, other: bool) -> Step {
    let name = match kind {
        JobKindArg::Db => "database",
        JobKindArg::Build => "build",
        JobKindArg::Index => "index",
        JobKindArg::Mirror => "mirror",
    };
    let started = Instant::now();
    progress(&format!("{label}: {name}"));
    let step_name = if other {
        format!("{name} {} {}", plan.unit, plan.profile)
    } else {
        name.to_string()
    };
    match jobs::queue_with_created(root, kind, &plan.id, &plan.unit, &plan.profile, false)
        .and_then(|(job, created)| jobs::wait_job(root, &job.id, created))
    {
        Ok(outcome) => job_step(&step_name, started, &outcome.job),
        Err(error) => failed_step(&step_name, started, error),
    }
}

pub(crate) fn job_step(name: &str, started: Instant, job: &crate::model::Job) -> Step {
    let state = match job.state {
        JobState::Succeeded => "succeeded",
        JobState::Failed => "failed",
        JobState::Cancelled => "cancelled",
        JobState::Queued => "queued",
        JobState::Running => "running",
    };
    let detail = job.error.clone().or_else(|| {
        let result = job.result.as_ref()?;
        let mut parts = Vec::new();
        for key in [
            "entries",
            "files",
            "mirrored",
            "failed",
            "undecided",
            "errors",
        ] {
            if let Some(value) = result.get(key).and_then(Value::as_u64) {
                parts.push(format!("{key} {value}"));
            }
        }
        (!parts.is_empty()).then(|| parts.join(", "))
    });
    Step {
        step: name.to_string(),
        state: state.to_string(),
        seconds: round(started.elapsed().as_secs_f64()),
        detail,
    }
}

pub(crate) fn failed_step(name: &str, started: Instant, error: anyhow::Error) -> Step {
    Step {
        step: name.to_string(),
        state: "failed".to_string(),
        seconds: round(started.elapsed().as_secs_f64()),
        detail: Some(format!("{error:#}")),
    }
}

pub(crate) fn round(seconds: f64) -> f64 {
    (seconds * 10.0).round() / 10.0
}

fn mirror_needed(repo: &RepoStatus) -> bool {
    repo.mirror.as_ref().is_some_and(|mirror| mirror.needed)
}

fn report_repo(
    root: &Path,
    status: &Status,
    plan: &Plan,
    steps: Vec<Step>,
    clangd_found: bool,
) -> Result<RepoReport> {
    let (repo, pattern) = find_pattern(status, &plan.id, &plan.unit, &plan.profile)
        .with_context(|| format!("{} {} {} disappeared", plan.name, plan.unit, plan.profile))?;
    let db_entries = pattern.db.as_ref().map_or(0, |database| database.entries);
    // A previous result (a job runs, or the repository is read again in the background): its
    // gaps as the status has them, without reading the repository again here.
    let summary = if db_entries > 0 && repo.previous.is_some() {
        pattern
            .gaps
            .clone()
            .and_then(|value| serde_json::from_value::<crate::index::GapSummary>(value).ok())
    } else if db_entries > 0 {
        Some(check_pattern(root, &plan.id, &plan.unit, &plan.profile)?.gaps)
    } else {
        None
    };
    let gaps: BTreeMap<String, usize> = summary
        .as_ref()
        .map(|summary| {
            summary
                .kinds
                .iter()
                .filter(|(_, count)| **count > 0)
                .map(|(kind, count)| (kind.clone(), *count))
                .collect()
        })
        .unwrap_or_default();
    let gaps_total = gaps.values().sum();
    let unchecked = summary
        .as_ref()
        .map(|summary| summary.unchecked_kinds.clone())
        .unwrap_or_default();
    let clangd = repo.clangd.as_ref();
    let clangd_state = clangd.map(|clangd| clangd.state.clone());
    let index_ready = pattern
        .index
        .as_ref()
        .is_some_and(|index| index.state == "ready" && index.files > 0);
    let clangd_ok = matches!(clangd_state.as_deref(), Some("correct" | "entry"));
    let failed_steps: Vec<&Step> = steps
        .iter()
        .filter(|step| step.state == "failed" || step.state == "cancelled")
        .collect();
    let ready = db_entries > 0 && pattern.active && index_ready && clangd_ok;
    let mirror = repo.mirror.as_ref().map(|mirror| MirrorReport {
        needed: mirror.needed,
        synced_at: mirror.synced_at.clone(),
        files: mirror.files,
        mirrored: mirror.mirrored,
        failed: mirror.failed,
        undecided: mirror.undecided,
        estimated: mirror.estimated,
        stale: mirror.stale,
    });
    let mut next = Vec::new();
    if let Some(previous) = &repo.previous {
        next.push(format!(
            "this is the previous result (read at {}): {}",
            previous.read_at.as_deref().unwrap_or("never"),
            if previous.reason == "job" {
                "a job of this repository is running; ask again when it ends"
            } else {
                "the repository is being read again in the background; ask again shortly"
            }
        ));
    }
    for step in &failed_steps {
        next.push(format!(
            "{} failed: {}",
            step.step,
            step.detail.as_deref().unwrap_or("see the job log")
        ));
    }
    for step in steps
        .iter()
        .filter(|step| step.state == "skipped" && step.step == "build")
    {
        next.push(format!(
            "build skipped: {}",
            step.detail.as_deref().unwrap_or_default()
        ));
    }
    if db_entries == 0 && failed_steps.is_empty() {
        next.push("the pattern has no database yet: run prepare without --dry-run".to_string());
    }
    if db_entries > 0 && !pattern.active {
        next.push(format!(
            "the editor reads another pattern: repoprobe switch {} \"{}\" \"{}\"",
            plan.id, plan.unit, plan.profile
        ));
    }
    if db_entries > 0 && !index_ready {
        next.push(format!(
            "no current index: repoprobe index {} \"{}\" \"{}\" --wait",
            plan.id, plan.unit, plan.profile
        ));
    }
    if !clangd_ok && clangd_found {
        let reason = clangd
            .and_then(|clangd| clangd.reason.as_deref())
            .unwrap_or("not checked");
        next.push(match reason {
            "other_database" => "clangd reads another compile_commands.json: run repoprobe prepare (it removes --compile-commands-dir from workspace and user arguments by overriding the latter in the workspace, unless --no-settings) and restart clangd".to_string(),
            "not_entry" => "files clangd cannot read as they are need the mixenc entry: clangd.path = mixenc.exe and clangd.arguments starting with \"clangd\" (prepare does this unless --no-settings)".to_string(),
            "clangd_path_missing" => "clangd.path does not name an executable: run repoprobe prepare to remove it and use vscode-clangd's default".to_string(),
            "entry_missing" => "the stable mixenc entry is missing: run repoprobe install --only bin, then reload the VS Code window".to_string(),
            "no_mirror" => format!("the mirror is missing: repoprobe mirror {} --wait", plan.id),
            reason => format!("clangd does not read this pattern's database ({reason})"),
        });
    }
    if let Some(mirror) = &mirror
        && mirror.needed
    {
        if mirror.failed > 0 {
            next.push(format!(
                "{} files could not be mirrored (in use or unreadable): repoprobe check {} \"{}\" \"{}\" lists them; close the program holding them and run prepare again",
                mirror.failed, plan.id, plan.unit, plan.profile
            ));
        }
        if mirror.undecided > 0 || mirror.estimated > 0 {
            next.push(format!(
                "{} files have an undecided and {} an estimated reading: a person decides (mixenc read/override) — not changed automatically",
                mirror.undecided, mirror.estimated
            ));
        }
    }
    let decisions = [
        (
            "unbuildable_project",
            "projects lazymsbuild cannot extract (Makefile or other): their sources are not in the database",
        ),
        (
            "include_not_found",
            "includes not found: an SDK or generated header may be missing",
        ),
        (
            "missing_generated",
            "generated files are missing: build the pattern (repoprobe build ... --wait)",
        ),
        (
            "parse_errors",
            "clang reports errors in some files: answers in those files may be incomplete",
        ),
        (
            "clang_unreadable",
            "code clang cannot read (/clr, #import ...): clangd cannot analyse those parts",
        ),
        (
            "outside_workspace",
            "files outside the workspace's folders are read: add their repository to the workspace to analyse it too",
        ),
    ];
    for (kind, text) in decisions {
        if let Some(count) = gaps.get(kind) {
            next.push(format!("{kind} {count}: {text}"));
        }
    }
    Ok(RepoReport {
        id: plan.id.clone(),
        name: plan.name.clone(),
        path: plan.path.clone(),
        unit: plan.unit.clone(),
        profile: plan.profile.clone(),
        chosen: plan.chosen.to_string(),
        other_patterns: plan
            .others
            .iter()
            .map(|(unit, profile)| format!("{unit} {profile}"))
            .collect(),
        steps,
        db_entries,
        coverage: pattern.db.as_ref().map(|database| database.coverage),
        index: pattern.index.as_ref().map(|index| index.state.clone()),
        index_files: pattern.index.as_ref().map(|index| index.files),
        mirror,
        clangd: clangd_state,
        clangd_reason: clangd.and_then(|clangd| clangd.reason.clone()),
        gaps_total,
        complete: ready && gaps_total == 0,
        gaps,
        unchecked,
        ready,
        next,
    })
}

fn tools(root: &Path, status: &Status) -> Result<Tools> {
    let mixenc = crate::mirror::mixenc_executable();
    let mixenc_version = command(&mixenc)
        .arg("--version")
        .stderr(Stdio::null())
        .output()
        .ok()
        .filter(|output| output.status.success())
        .map(|output| String::from_utf8_lossy(&output.stdout).trim().to_string())
        .unwrap_or_else(|| "not found".to_string());
    let clangd = match &status.parts.clangd {
        Some(clangd) => Some(clangd.clone()),
        None => jobs::find_clangd(root)?,
    };
    Ok(Tools {
        repoprobe: std::env::current_exe()
            .map(|path| display_path(&path))
            .unwrap_or_default(),
        lazymsbuild: format!(
            "{} ({})",
            status.parts.lazymsbuild.version, status.parts.lazymsbuild.path
        ),
        mixenc: format!("{mixenc_version} ({})", display_path(&mixenc)),
        clangd,
    })
}

/// The `.code-workspace` files that hold the prepared repositories.
fn editor_workspaces(workspaces: &[WorkspaceStatus], repos: &[&RepoStatus]) -> Vec<PathBuf> {
    let mut files: Vec<PathBuf> = Vec::new();
    for workspace in workspaces {
        let holds = workspace.folders.iter().any(|folder| {
            folder
                .repo
                .as_deref()
                .is_some_and(|id| repos.iter().any(|repo| repo.id == id))
        });
        if holds
            && !files
                .iter()
                .any(|file| paths_equal(file, Path::new(&workspace.file)))
        {
            files.push(PathBuf::from(&workspace.file));
        }
    }
    files
}

/// Where the bundled tools can be named by a path that does not change when the VS Code
/// extension is updated: `<home>\bin`, a junction to the extension's `bin` folder. Outside an
/// extension (a development build), the folder of this executable.
pub fn stable_bin() -> Result<PathBuf> {
    Ok(stable_bin_change(false)?.path)
}

#[derive(Clone, Debug)]
pub struct StableBinChange {
    pub path: PathBuf,
    pub updated: bool,
    pub detail: Option<String>,
}

pub fn stable_bin_change(dry_run: bool) -> Result<StableBinChange> {
    let exe = std::env::current_exe().context("cannot find repoprobe's own path")?;
    let dir = exe
        .parent()
        .context("repoprobe has no folder")?
        .to_path_buf();
    let link = home_dir()?.join("bin");
    ensure_stable_bin_at(&link, &dir, dry_run)
}

pub(crate) fn ensure_stable_bin_at(
    link: &Path,
    dir: &Path,
    dry_run: bool,
) -> Result<StableBinChange> {
    let same = |a: &Path, b: &Path| match (fs::canonicalize(a), fs::canonicalize(b)) {
        (Ok(a), Ok(b)) => paths_equal(&a, &b),
        _ => false,
    };
    // A folder without the tools (a development build without mixenc) is never linked.
    if !stable_target_complete(dir) {
        return Ok(StableBinChange {
            path: if stable_target_complete(link) {
                link.to_path_buf()
            } else {
                dir.to_path_buf()
            },
            updated: false,
            detail: None,
        });
    }
    if same(link, dir) && stable_target_complete(link) {
        return Ok(StableBinChange {
            path: link.to_path_buf(),
            updated: false,
            detail: None,
        });
    }
    let mut reason = None;
    match fs::symlink_metadata(link) {
        Ok(metadata) if metadata.file_type().is_symlink() => {
            let previous = fs::read_link(link).ok();
            let complete = stable_target_complete(link);
            let newer = complete
                && executable_version(dir)
                    .zip(executable_version(link))
                    .is_some_and(|(current, previous)| {
                        // Only a newer one: two installs of one version (the extension and
                        // a copy elsewhere) must not take the link back and forth.
                        compare_versions(&current, &previous).is_gt()
                    });
            if complete && !newer {
                return Ok(StableBinChange {
                    path: link.to_path_buf(),
                    updated: false,
                    detail: None,
                });
            }
            reason = Some(if complete {
                "newer repoprobe".to_string()
            } else {
                format!(
                    "切れていた: {}",
                    previous
                        .as_deref()
                        .map(display_path)
                        .unwrap_or_else(|| display_path(link))
                )
            });
            if !dry_run {
                fs::remove_dir(link)
                    .or_else(|_| fs::remove_file(link))
                    .with_context(|| format!("cannot replace {}", link.display()))?;
            }
        }
        Ok(_) => {
            return Ok(StableBinChange {
                path: dir.to_path_buf(),
                updated: false,
                detail: Some("the stable path is a real folder, left unchanged".to_string()),
            });
        }
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
        Err(error) => {
            return Err(error).with_context(|| format!("cannot inspect {}", link.display()));
        }
    }
    if dry_run {
        return Ok(StableBinChange {
            path: link.to_path_buf(),
            updated: true,
            detail: reason,
        });
    }
    if let Some(parent) = link.parent() {
        fs::create_dir_all(parent)?;
    }
    let made = make_junction(link, dir);
    if made && same(link, dir) {
        Ok(StableBinChange {
            path: link.to_path_buf(),
            updated: true,
            detail: reason,
        })
    } else {
        Ok(StableBinChange {
            path: dir.to_path_buf(),
            updated: false,
            detail: Some("could not create the stable folder".to_string()),
        })
    }
}

fn stable_target_complete(link: &Path) -> bool {
    link.join(if cfg!(windows) {
        "repoprobe.exe"
    } else {
        "repoprobe"
    })
    .is_file()
        && link
            .join(if cfg!(windows) {
                "mixenc.exe"
            } else {
                "mixenc"
            })
            .is_file()
}

fn executable_version(folder: &Path) -> Option<String> {
    let exe = folder.join(if cfg!(windows) {
        "repoprobe.exe"
    } else {
        "repoprobe"
    });
    command(&exe)
        .arg("--version")
        .output()
        .ok()
        .filter(|output| output.status.success())
        .and_then(|output| String::from_utf8(output.stdout).ok())
        .map(|text| text.trim().to_string())
}

fn compare_versions(left: &str, right: &str) -> std::cmp::Ordering {
    let parts = |text: &str| {
        text.split(|character: char| !character.is_ascii_digit())
            .filter(|part| !part.is_empty())
            .filter_map(|part| part.parse::<u64>().ok())
            .take(3)
            .collect::<Vec<_>>()
    };
    parts(left).cmp(&parts(right))
}

#[cfg(windows)]
pub(crate) fn make_junction(link: &Path, target: &Path) -> bool {
    command("cmd")
        .arg("/C")
        .arg("mklink")
        .arg("/J")
        .arg(link)
        .arg(target)
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .is_ok_and(|status| status.success())
}

#[cfg(not(windows))]
pub(crate) fn make_junction(link: &Path, target: &Path) -> bool {
    std::os::unix::fs::symlink(target, link).is_ok()
}

/// How a settings file names a tool in `bin`: through `${env:LOCALAPPDATA}` when `bin` is the
/// default home's, so that the workspace file holds no user name.
fn tool_reference(bin: &Path, name: &str) -> String {
    #[cfg(windows)]
    if std::env::var_os("REPOPROBE_HOME").is_none()
        && let Some(local) = std::env::var_os("LOCALAPPDATA")
        && paths_equal(bin, &PathBuf::from(&local).join("repoprobe").join("bin"))
    {
        return format!("${{env:LOCALAPPDATA}}\\repoprobe\\bin\\{name}");
    }
    display_path(&bin.join(name))
}

pub(crate) fn backup(root: &Path, file: &Path) -> Result<PathBuf> {
    let stamp = chrono::Local::now().format("%Y%m%d-%H%M%S").to_string();
    let folder = root.join("backups").join(stamp);
    fs::create_dir_all(&folder)?;
    let name = file
        .file_name()
        .context("the file has no name")?
        .to_string_lossy()
        .to_string();
    let mut target = folder.join(&name);
    let mut counter = 1;
    while target.exists() {
        target = folder.join(format!("{counter}-{name}"));
        counter += 1;
    }
    fs::copy(file, &target).with_context(|| format!("cannot keep a copy of {}", file.display()))?;
    Ok(target)
}

fn is_compile_commands_dir(argument: &str) -> bool {
    argument == "--compile-commands-dir" || argument.starts_with("--compile-commands-dir=")
}

/// Puts a workspace's clangd settings right: no `--compile-commands-dir` (one database cannot
/// serve every folder; clangd's per-repository sections choose it by path), and the mixenc entry
/// when a repository needs the mirror. Comments and the rest of the file stay.
pub fn fix_workspace_settings(
    root: &Path,
    file: &Path,
    entry_needed: bool,
    bin: &Path,
) -> Result<Option<SettingsChange>> {
    fix_workspace_settings_with_user(root, file, entry_needed, bin, &user_settings(), false)
}

pub fn plan_workspace_settings(
    root: &Path,
    file: &Path,
    entry_needed: bool,
    bin: &Path,
) -> Result<Option<SettingsChange>> {
    fix_workspace_settings_with_user(root, file, entry_needed, bin, &user_settings(), true)
}

fn fix_workspace_settings_with_user(
    root: &Path,
    file: &Path,
    entry_needed: bool,
    bin: &Path,
    user: &Value,
    dry_run: bool,
) -> Result<Option<SettingsChange>> {
    let text =
        fs::read_to_string(file).with_context(|| format!("cannot read {}", file.display()))?;
    let parsed = CstRootNode::parse(&text, &ParseOptions::default())
        .map_err(|error| anyhow!("invalid JSONC in {}: {error}", file.display()))?;
    let object = parsed
        .object_value()
        .with_context(|| format!("{} is not a JSON object", file.display()))?;
    let mut changes = Vec::new();
    let settings_prop = object.get("settings");
    let workspace_path = serde_json_jsonc(&text)
        .ok()
        .and_then(|value| {
            value
                .get("folders")?
                .as_array()?
                .first()?
                .get("path")?
                .as_str()
                .map(PathBuf::from)
        })
        .map(|path| {
            if path.is_absolute() {
                path
            } else {
                file.parent().unwrap_or_else(|| Path::new("")).join(path)
            }
        })
        .unwrap_or_else(|| file.parent().unwrap_or_else(|| Path::new("")).to_path_buf());
    let arguments_node = settings_prop
        .as_ref()
        .and_then(|prop| prop.object_value())
        .and_then(|settings| settings.get("clangd.arguments"))
        .and_then(|prop| prop.value())
        .and_then(|value| value.as_array());

    if let Some(arguments) = &arguments_node {
        let elements = arguments.elements();
        let mut remove_next = false;
        for element in elements {
            let text = element
                .as_string_lit()
                .and_then(|literal| literal.decoded_value().ok());
            if remove_next {
                remove_next = false;
                changes.push(format!(
                    "removed \"{}\" from clangd.arguments",
                    text.as_deref().unwrap_or("")
                ));
                element.remove();
                continue;
            }
            if let Some(text) = text
                && is_compile_commands_dir(&text)
            {
                remove_next = text == "--compile-commands-dir";
                changes.push(format!("removed \"{text}\" from clangd.arguments"));
                element.remove();
            }
        }
    }

    if entry_needed {
        let settings = object.object_value_or_set("settings");
        let current_path = settings
            .get("clangd.path")
            .and_then(|prop| prop.value())
            .and_then(|value| value.as_string_lit())
            .and_then(|literal| literal.decoded_value().ok());
        let wanted = tool_reference(bin, "mixenc.exe");
        if current_path.as_deref() != Some(wanted.as_str()) {
            if let Some(current) = &current_path
                && !is_mixenc_path(Path::new(current))
                && executable_exists(current, &workspace_path)
            {
                changes.push(format!(
                    "元の clangd.path は {current}。入口は MIXENC_CLANGD・設定・PATH・vscode-clangd・Mason の順に clangd を探す"
                ));
            }
            match settings.get("clangd.path") {
                Some(prop) => prop.set_value(CstInputValue::String(wanted.clone())),
                None => {
                    settings.append("clangd.path", CstInputValue::String(wanted.clone()));
                }
            }
            changes.push(format!(
                "clangd.path: {} -> {wanted} (the mixenc entry: clangd reads the mirror)",
                current_path.as_deref().unwrap_or("(not set)")
            ));
        }
        let arguments = settings
            .get("clangd.arguments")
            .and_then(|prop| prop.value())
            .and_then(|value| value.as_array());
        match arguments {
            Some(arguments) => {
                let first = arguments
                    .elements()
                    .first()
                    .and_then(CstNode::as_string_lit)
                    .and_then(|literal| literal.decoded_value().ok());
                if first.as_deref() != Some("clangd") {
                    arguments.insert(0, CstInputValue::String("clangd".to_string()));
                    changes.push(
                        "clangd.arguments: \"clangd\" first (the entry's command)".to_string(),
                    );
                }
            }
            None => {
                // The user's arguments would be hidden by the workspace's: carry them over.
                let mut values = vec![CstInputValue::String("clangd".to_string())];
                let mut skip_next = false;
                for argument in user
                    .get("clangd.arguments")
                    .and_then(Value::as_array)
                    .into_iter()
                    .flatten()
                    .filter_map(Value::as_str)
                {
                    if skip_next {
                        skip_next = false;
                        continue;
                    }
                    if argument == "clangd" {
                        continue;
                    }
                    if is_compile_commands_dir(argument) {
                        skip_next = argument == "--compile-commands-dir";
                        continue;
                    }
                    values.push(CstInputValue::String(argument.to_string()));
                }
                settings.append("clangd.arguments", CstInputValue::Array(values));
                changes
                    .push("clangd.arguments: [\"clangd\", ...] (the entry's command)".to_string());
            }
        }
    }

    if !entry_needed
        && let Some(settings) = settings_prop.as_ref().and_then(|prop| prop.object_value())
        && let Some(property) = settings.get("clangd.path")
        && let Some(path) = property
            .value()
            .and_then(|value| value.as_string_lit())
            .and_then(|literal| literal.decoded_value().ok())
        && !executable_exists(&path, &workspace_path)
    {
        property.remove();
        if is_mixenc_path(Path::new(&path))
            && let Some(arguments) = arguments_node
                .as_ref()
                .map(|arguments| arguments.elements())
                .and_then(|elements| elements.first().cloned())
            && arguments
                .as_string_lit()
                .and_then(|literal| literal.decoded_value().ok())
                .as_deref()
                == Some("clangd")
        {
            arguments.remove();
            changes.push(
                "clangd.arguments: 先頭の \"clangd\" を消した（入口を使わないため）".to_string(),
            );
        }
        changes.push(format!(
            "存在しない clangd.path を消した: {path} (vscode-clangd の既定に戻す)"
        ));
    }

    if !entry_needed && arguments_node.is_none() {
        let user_arguments: Vec<&str> = user
            .get("clangd.arguments")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
            .filter_map(Value::as_str)
            .collect();
        if user_arguments
            .iter()
            .any(|argument| is_compile_commands_dir(argument))
        {
            let mut values = Vec::new();
            let mut skip_next = false;
            for argument in user_arguments {
                if skip_next {
                    skip_next = false;
                    continue;
                }
                if is_compile_commands_dir(argument) {
                    skip_next = argument == "--compile-commands-dir";
                    continue;
                }
                values.push(CstInputValue::String(argument.to_string()));
            }
            object
                .object_value_or_set("settings")
                .append("clangd.arguments", CstInputValue::Array(values));
            changes.push(
                "clangd.arguments: copied the user arguments without --compile-commands-dir so the workspace overrides the user setting"
                    .to_string(),
            );
        }
    }

    if changes.is_empty() {
        return Ok(None);
    }
    let updated = parsed.to_string();
    // The result must still be a workspace (the same folders).
    let check = serde_json_jsonc(&updated)
        .map_err(|error| anyhow!("the changed workspace would not parse: {error}"))?;
    if check.get("folders") != serde_json_jsonc(&text)?.get("folders") {
        bail!(
            "refusing to write {}: the folders would change",
            file.display()
        );
    }
    let backup = if dry_run {
        None
    } else {
        Some(backup(root, file)?)
    };
    if !dry_run {
        write_text(file, &updated)?;
    }
    Ok(Some(SettingsChange {
        file: display_path(file),
        backup: backup.as_deref().map(display_path),
        changes,
    }))
}

pub(crate) fn serde_json_jsonc(text: &str) -> Result<Value> {
    let parsed = jsonc_parser::parse_to_ast(
        text,
        &jsonc_parser::CollectOptions::default(),
        &ParseOptions::default(),
    )
    .map_err(|error| anyhow!("{error}"))?;
    Ok(parsed.value.map(Value::from).unwrap_or(Value::Null))
}

pub(crate) fn write_text(file: &Path, text: &str) -> Result<()> {
    let temp = file.with_extension(format!(
        "{}.repoprobe-tmp",
        file.extension().and_then(|e| e.to_str()).unwrap_or("tmp")
    ));
    fs::write(&temp, text)?;
    fs::rename(&temp, file).with_context(|| format!("cannot write {}", file.display()))
}

fn user_settings() -> Value {
    std::env::var_os("APPDATA")
        .map(|appdata| PathBuf::from(appdata).join("Code/User/settings.json"))
        .and_then(|path| fs::read_to_string(path).ok())
        .and_then(|text| serde_json_jsonc(&text).ok())
        .unwrap_or_default()
}

fn is_mixenc_path(path: &Path) -> bool {
    path.file_stem()
        .and_then(|name| name.to_str())
        .is_some_and(|name| name.eq_ignore_ascii_case("mixenc"))
}

fn executable_exists(value: &str, workspace_folder: &Path) -> bool {
    let mut expanded = value.replace("${workspaceFolder}", &display_path(workspace_folder));
    expanded = expanded.replace(
        "${userHome}",
        &display_path(
            &std::env::var_os("USERPROFILE")
                .or_else(|| std::env::var_os("HOME"))
                .map(PathBuf::from)
                .unwrap_or_default(),
        ),
    );
    let environment = regex::Regex::new(r"\$\{env:([^}]+)\}").expect("valid regex");
    expanded = environment
        .replace_all(&expanded, |captures: &regex::Captures<'_>| {
            std::env::var(&captures[1]).unwrap_or_default()
        })
        .into_owned();
    let path = PathBuf::from(&expanded);
    if path
        .parent()
        .is_some_and(|parent| !parent.as_os_str().is_empty())
    {
        return path.is_file();
    }
    std::env::var_os("PATH").is_some_and(|paths| {
        std::env::split_paths(&paths).any(|directory| {
            ["", ".exe", ".cmd", ".bat"]
                .iter()
                .any(|extension| directory.join(format!("{expanded}{extension}")).is_file())
        })
    })
}

fn copilot_home() -> Option<PathBuf> {
    if let Some(home) = std::env::var_os("COPILOT_HOME") {
        return Some(PathBuf::from(home));
    }
    let home = std::env::var_os("USERPROFILE").or_else(|| std::env::var_os("HOME"))?;
    let path = PathBuf::from(home).join(".copilot");
    path.is_dir().then_some(path)
}

/// Copilot CLI's clangd (`~/.copilot/lsp-config.json`), only where Copilot CLI keeps its
/// settings: added when there is none, and made the mixenc entry when a repository needs the
/// mirror. Another clangd that is there stays otherwise.
fn fix_copilot_lsp(
    root: &Path,
    entry_needed: bool,
    bin: &Path,
    clangd: Option<&ClangdPart>,
) -> Result<Option<SettingsChange>> {
    let Some(home) = copilot_home() else {
        return Ok(None);
    };
    let file = home.join("lsp-config.json");
    let mut config: Value = match fs::read(&file) {
        Ok(bytes) => {
            let bytes = bytes.strip_prefix(b"\xEF\xBB\xBF").unwrap_or(&bytes);
            serde_json::from_slice(bytes)
                .with_context(|| format!("cannot read {}", file.display()))?
        }
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => json!({}),
        Err(error) => return Err(error).with_context(|| format!("cannot read {}", file.display())),
    };
    let existing = config
        .get("lspServers")
        .and_then(|servers| servers.get("clangd"))
        .cloned()
        .filter(|server| !server.is_null());
    let is_entry = |server: &Value| {
        server["args"][0] == "clangd"
            && server["command"]
                .as_str()
                .is_some_and(|command| command.to_ascii_lowercase().contains("mixenc"))
    };
    let mixenc = display_path(&bin.join("mixenc.exe"));
    let extensions = json!({ ".c": "c", ".h": "cpp", ".cpp": "cpp", ".cc": "cpp", ".cxx": "cpp", ".hpp": "cpp", ".hxx": "cpp", ".inl": "cpp" });
    let (server, change) = match existing {
        Some(server) if is_entry(&server) => {
            if server["command"].as_str() == Some(mixenc.as_str())
                || server["command"]
                    .as_str()
                    .is_some_and(|command| Path::new(command).is_file())
            {
                return Ok(None);
            }
            let mut server = server;
            server["command"] = json!(mixenc);
            (
                server,
                format!("lspServers.clangd.command -> {mixenc} (the entry had moved)"),
            )
        }
        Some(server) if entry_needed => {
            let mut server = server;
            let mut args = server["args"].as_array().cloned().unwrap_or_default();
            args.insert(0, json!("clangd"));
            server["command"] = json!(mixenc);
            server["args"] = Value::Array(args);
            (
                server,
                format!("lspServers.clangd -> the mixenc entry ({mixenc} clangd ...)"),
            )
        }
        Some(_) => return Ok(None),
        None if entry_needed => (
            json!({ "command": mixenc, "args": ["clangd"], "fileExtensions": extensions }),
            format!("added lspServers.clangd: the mixenc entry ({mixenc} clangd)"),
        ),
        None => {
            let Some(clangd) = clangd else {
                return Ok(None);
            };
            (
                json!({ "command": clangd.path, "args": [], "fileExtensions": extensions }),
                format!("added lspServers.clangd: {}", clangd.path),
            )
        }
    };
    let backup = if file.exists() {
        Some(display_path(&backup(root, &file)?))
    } else {
        None
    };
    if !config.is_object() {
        config = json!({});
    }
    if !config["lspServers"].is_object() {
        config["lspServers"] = json!({});
    }
    config["lspServers"]["clangd"] = server;
    fs::create_dir_all(&home)?;
    write_text(&file, &(serde_json::to_string_pretty(&config)? + "\n"))?;
    Ok(Some(SettingsChange {
        file: display_path(&file),
        backup,
        changes: vec![change],
    }))
}

/// The report as lines for a person.
pub fn text(report: &Report) -> String {
    let mut out = String::new();
    let mark = |ok: bool| if ok { "✓" } else { "✕" };
    for repo in &report.repos {
        out.push_str(&format!(
            "{} {}  {} {}  ({})\n",
            mark(repo.ready),
            repo.name,
            repo.unit,
            repo.profile,
            repo.id
        ));
        for step in &repo.steps {
            out.push_str(&format!(
                "    {} {} {:.1}s{}\n",
                step.step,
                step.state,
                step.seconds,
                step.detail
                    .as_deref()
                    .map(|detail| format!("  {detail}"))
                    .unwrap_or_default()
            ));
        }
        out.push_str(&format!(
            "    database {}  index {}  clangd {}{}\n",
            repo.db_entries,
            repo.index_files
                .map(|files| format!("{files} files ({})", repo.index.as_deref().unwrap_or("-")))
                .unwrap_or_else(|| "-".to_string()),
            repo.clangd.as_deref().unwrap_or("-"),
            repo.mirror
                .as_ref()
                .filter(|mirror| mirror.needed)
                .map(|mirror| format!(
                    "  mirror {}/{} (failed {}, undecided {})",
                    mirror.mirrored, mirror.files, mirror.failed, mirror.undecided
                ))
                .unwrap_or_default()
        ));
        if repo.gaps_total > 0 {
            let kinds: Vec<String> = repo
                .gaps
                .iter()
                .map(|(kind, count)| format!("{kind} {count}"))
                .collect();
            out.push_str(&format!(
                "    gaps {}: {}\n",
                repo.gaps_total,
                kinds.join(", ")
            ));
        }
        for next in &repo.next {
            out.push_str(&format!("    → {next}\n"));
        }
    }
    for skipped in &report.skipped {
        out.push_str(&format!("- {}  {}\n", skipped.name, skipped.reason));
    }
    for change in &report.settings {
        out.push_str(&format!("settings {}\n", change.file));
        for line in &change.changes {
            out.push_str(&format!("    {line}\n"));
        }
        if let Some(backup) = &change.backup {
            out.push_str(&format!("    copy of the old file: {backup}\n"));
        }
    }
    for next in &report.next {
        out.push_str(&format!("→ {next}\n"));
    }
    out.push_str(if report.ready {
        "ready: every repository can be analysed with clangd\n"
    } else {
        "not ready: see → above\n"
    });
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::tempdir;

    #[test]
    fn overrides_a_compile_commands_dir_from_user_settings() {
        let temp = tempdir().unwrap();
        let file = temp.path().join("user.code-workspace");
        fs::write(&file, r#"{ "folders": [ { "path": "repo" } ] }"#).unwrap();
        let user = json!({
            "clangd.arguments": [
                "--background-index",
                "--compile-commands-dir",
                "C:\\wrong",
                "--compile-commands-dir=C:\\also-wrong",
                "--log=error"
            ]
        });
        let change =
            fix_workspace_settings_with_user(temp.path(), &file, false, temp.path(), &user, false)
                .unwrap()
                .unwrap();
        assert!(
            change
                .changes
                .iter()
                .any(|line| line.contains("user arguments"))
        );
        let value = serde_json_jsonc(&fs::read_to_string(&file).unwrap()).unwrap();
        assert_eq!(
            value["settings"]["clangd.arguments"],
            json!(["--background-index", "--log=error"])
        );
    }

    #[test]
    fn removes_compile_commands_dir_and_keeps_comments() {
        let temp = tempdir().unwrap();
        let file = temp.path().join("a.code-workspace");
        fs::write(
            &file,
            r#"{
  // folders
  "folders": [ { "path": "a" }, ],
  "settings": {
    "clangd.arguments": ["--compile-commands-dir=${workspaceFolder:a}", "--log=error", "--compile-commands-dir", "x"],
    "files.autoGuessEncoding": true,
  },
}"#,
        )
        .unwrap();
        let change = fix_workspace_settings(temp.path(), &file, false, temp.path())
            .unwrap()
            .unwrap();
        assert_eq!(change.changes.len(), 3);
        let text = fs::read_to_string(&file).unwrap();
        assert!(text.contains("// folders"));
        assert!(text.contains("\"--log=error\""));
        assert!(!text.contains("compile-commands-dir"));
        assert!(!text.contains("\"x\""));
        assert!(Path::new(change.backup.as_deref().unwrap()).is_file());
        // A second run changes nothing.
        assert!(
            fix_workspace_settings(temp.path(), &file, false, temp.path())
                .unwrap()
                .is_none()
        );
    }

    #[test]
    fn sets_the_mixenc_entry_once() {
        let temp = tempdir().unwrap();
        let file = temp.path().join("b.code-workspace");
        fs::write(&file, "{ \"folders\": [ { \"path\": \"b\" } ] }").unwrap();
        let bin = temp.path().join("bin");
        let change = fix_workspace_settings(temp.path(), &file, true, &bin)
            .unwrap()
            .unwrap();
        assert_eq!(change.changes.len(), 2);
        let value = serde_json_jsonc(&fs::read_to_string(&file).unwrap()).unwrap();
        assert_eq!(
            value["settings"]["clangd.path"].as_str().unwrap(),
            display_path(&bin.join("mixenc.exe"))
        );
        assert_eq!(value["settings"]["clangd.arguments"][0], "clangd");
        assert!(
            fix_workspace_settings(temp.path(), &file, true, &bin)
                .unwrap()
                .is_none()
        );
    }

    #[test]
    fn replaces_a_missing_editor_clangd_with_the_default() {
        let temp = tempdir().unwrap();
        let file = temp.path().join("missing.code-workspace");
        fs::write(
            &file,
            r#"{
  "folders": [{"path": "repo"}],
  "settings": {
    "clangd.path": "C:\\does-not-exist\\mixenc.exe",
    "clangd.arguments": ["clangd", "--background-index"]
  }
}"#,
        )
        .unwrap();
        let change = fix_workspace_settings(temp.path(), &file, false, temp.path())
            .unwrap()
            .unwrap();
        assert!(
            change
                .changes
                .iter()
                .any(|line| line.contains("存在しない clangd.path"))
        );
        let value = serde_json_jsonc(&fs::read_to_string(&file).unwrap()).unwrap();
        assert!(value["settings"].get("clangd.path").is_none());
        assert_eq!(
            value["settings"]["clangd.arguments"],
            serde_json::json!(["--background-index"])
        );
    }

    #[test]
    fn dry_run_settings_do_not_write() {
        let temp = tempdir().unwrap();
        let file = temp.path().join("dry.code-workspace");
        let original = r#"{
  "folders": [{"path": "repo"}],
  "settings": {"clangd.path": "C:\\missing\\clangd.exe"}
}"#;
        fs::write(&file, original).unwrap();
        plan_workspace_settings(temp.path(), &file, false, temp.path())
            .unwrap()
            .unwrap();
        assert_eq!(fs::read_to_string(&file).unwrap(), original);
    }

    #[test]
    fn prefers_debug_x64_of_the_shallowest_solution() {
        let pattern = |configuration: &str, platform: &str| PatternStatus {
            configuration: configuration.to_string(),
            platform: platform.to_string(),
            profile: format!("{configuration}|{platform}"),
            policy: Policy::Target,
            reason: None,
            new: false,
            active: false,
            db: None,
            build: None,
            files: None,
            index: None,
            mirror: None,
            gaps: None,
        };
        let unit = |path: &str| UnitStatus {
            path: path.to_string(),
            kind: "sln".to_string(),
            policy: Policy::Target,
            reason: None,
            new: false,
            patterns: vec![
                pattern("Release", "x64"),
                pattern("Debug", "Win32"),
                pattern("Debug", "x64"),
            ],
        };
        let repo = RepoStatus {
            id: "r".to_string(),
            path: "C:/r".to_string(),
            kind: "git".to_string(),
            error: None,
            files: Default::default(),
            analysed_translation_units: 0,
            cpp_sources_not_in_any_target_database: 0,
            analysed_files: 0,
            hidden_or_excluded_only: 0,
            unassigned: Default::default(),
            skipped_units: Vec::new(),
            units: vec![unit("samples/Demo.sln"), unit("YY.sln"), unit("XX.sln")],
            mirror: None,
            clangd: None,
            mirror_root: None,
            read_at: None,
            previous: None,
        };
        let (unit, profile, chosen) = choose_pattern(&repo, None).unwrap().unwrap();
        assert_eq!(
            (unit.as_str(), profile.as_str(), chosen),
            ("XX.sln", "Debug|x64", "default")
        );
    }
}
