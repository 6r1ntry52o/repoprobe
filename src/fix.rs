//! `repoprobe fix`: the automatic remedies in one call. For each repository it checks the pattern
//! the editor reads (▶; `--all-patterns` adds every target pattern with a database), runs what
//! needs no decision — the database again when lazymsbuild reports it stale or a translation unit
//! is gone, the mirror when files are unmirrored or stale, the index when files changed — checks
//! again, and returns how many gaps went and what is left: what an AI decides (a reading, a build,
//! the clangd settings) and what needs a person. It never builds; the one setting it writes is
//! mixenc's `extra` table (a file the pattern uses that git does not list is mirrored too, and
//! logged in `settings\extra.log`); the rest is `prepare`'s. Git hooks, the editors and finished database jobs run it in the background.
//!
//! A remedy that already ran against the same check result is not repeated (the last result of
//! each pattern is kept in the repository's cache), so the hooks stay cheap when nothing changed.

use crate::index::CheckResult;
use crate::jobs::{self, JobKindArg};
use crate::model::{Policy, RepoSettings, RepoStatus};
use crate::prepare::{Step, failed_step, job_step, round};
use crate::status::{check_pattern, repo_status};
use crate::storage::*;
use anyhow::{Context, Result, bail};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

#[derive(Clone, Debug)]
pub struct Options {
    pub workspace: Option<PathBuf>,
    pub repo: Option<String>,
    pub unit: Option<String>,
    pub profile: Option<String>,
    pub all_patterns: bool,
    /// What started it: `manual`, `post-checkout`, `post-merge`, `post-rewrite`, `open`,
    /// `session`, `db` or `build`. Anything but `manual` is quiet about unregistered folders.
    pub trigger: String,
    pub dry_run: bool,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Report {
    pub trigger: String,
    pub at: String,
    pub dry_run: bool,
    /// Gaps that the remedies removed (summed over kinds, never negative).
    pub fixed: usize,
    /// Gaps left after the remedies.
    pub remaining: usize,
    pub ai: usize,
    pub human: usize,
    pub repos: Vec<RepoFix>,
    pub next: Vec<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct RepoFix {
    pub id: String,
    pub path: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub skipped: Option<String>,
    pub patterns: Vec<PatternFix>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct PatternFix {
    pub unit: String,
    pub profile: String,
    pub active: bool,
    /// Gaps by kind before and after the remedies (kinds with none are left out).
    pub before: BTreeMap<String, usize>,
    pub after: BTreeMap<String, usize>,
    pub steps: Vec<Step>,
    pub fixed: usize,
    pub left: Vec<Left>,
    pub unchecked: Vec<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct Left {
    pub kind: String,
    pub count: usize,
    /// `ai`: an agent resolves it with a tool (decide a reading, build, prepare); `human`: a
    /// person changes the code, the projects or the machine.
    pub who: String,
    pub how: String,
}

/// The remedies a check calls for.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Remedies {
    /// Add the files mixenc does not list (git ignores them) to its `extra` table.
    pub extra: bool,
    pub database: bool,
    pub mirror: bool,
    pub index: bool,
    pub index_rebuild: bool,
}

/// What to run for `check`. `mirror_needed`: the repository needs the mirror; `active`: the
/// editor reads this pattern (the mirror follows that pattern's database); `indexed`: the
/// pattern has an index (one that does not exist is made when it is used, not here).
pub fn plan(check: &CheckResult, mirror_needed: bool, active: bool, indexed: bool) -> Remedies {
    let count = |kind: &str| check.gaps.kinds.get(kind).copied().unwrap_or(0);
    // A translation unit the index held is gone: the database still names it.
    let gone = check
        .files
        .index_stale
        .iter()
        .any(|file| file.reason == "missing");
    let database = count("db_stale") > 0 || gone;
    let resync = check
        .files
        .mirror_missing
        .iter()
        .chain(&check.files.mirror_stale)
        .any(|gap| !matches!(gap.reason.as_str(), "not_listed" | "skipped"));
    // The mirror is one tree for every pattern: a stale or unmirrored file is synced whichever
    // pattern found it; a new database only changes the mirror of the pattern the editor reads.
    let mirror = mirror_needed && ((active && database) || resync);
    let extra = mirror_needed && not_listed(check).next().is_some();
    let index_rebuild = indexed && count("index_unreadable") + count("index_old_clangd") > 0;
    let index = indexed
        && (database
            || mirror
            || extra
            || index_rebuild
            || count("index_stale") + count("unindexed") + count("index_old_database") > 0);
    Remedies {
        extra,
        database,
        mirror,
        index,
        index_rebuild,
    }
}

/// The files a pattern uses that mixenc does not list (git ignores them, or they are outside every
/// folder it mirrors) and that are on the disk.
fn not_listed(check: &CheckResult) -> impl Iterator<Item = &str> {
    check
        .files
        .mirror_missing
        .iter()
        .filter(|gap| gap.reason == "not_listed")
        .map(|gap| gap.path.as_str())
        .filter(|path| Path::new(path).is_file())
}

/// Who resolves what a kind leaves, and how (one line).
pub fn left(kind: &str, count: usize, check: Option<&CheckResult>) -> Left {
    let mirror_undecided = check.is_some_and(|check| {
        !check.files.mirror_missing.is_empty()
            && check
                .files
                .mirror_missing
                .iter()
                .all(|gap| matches!(gap.reason.as_str(), "undecided" | "override-mismatch"))
    });
    let (who, how) = match kind {
        "mirror_missing" if mirror_undecided => (
            "ai",
            "decide how to read each file and record it in mixenc's overrides (for an override that does not fit, the detail names the readings that do)",
        ),
        "mirror_missing" => (
            "human",
            "mixenc cannot mirror it (repoprobe files --kind failed gives the reason and, for a file in use, the program that holds it): close that program, add the file (repoprobe extra) or skip it (repoprobe reading --as skip)",
        ),
        "mirror_stale" => (
            "human",
            "the mirror stays older than the source after a sync: read the mirror job's log",
        ),
        "reading_estimated" => (
            "ai",
            "check the guessed reading (repoprobe readings) and record it in mixenc's overrides",
        ),
        "build_reading_mismatch" => (
            "ai",
            "MSVC and clangd read the file differently: decide the right reading and record it in mixenc's overrides",
        ),
        "db_build_drift" => (
            "ai",
            "build the pattern with repoprobe (repoprobe build) so the database follows the build",
        ),
        "missing_generated" => (
            "ai",
            "build the pattern (repoprobe build) so its generators make the files",
        ),
        "index_old_database" => ("ai", "update the index incrementally (repoprobe index)"),
        "index_old_clangd" => (
            "ai",
            "rebuild the index with the current clangd (repoprobe index --rebuild)",
        ),
        "clangd_wrong_database" => (
            "ai",
            "run repoprobe prepare: it fixes workspace settings, including overriding a user --compile-commands-dir, and keeps a copy of what it changes",
        ),
        "clangd_path_missing" => (
            "ai",
            "run repoprobe prepare: it removes a clangd.path that does not name an executable",
        ),
        "entry_missing" => (
            "ai",
            "run repoprobe install --only bin: it replaces the broken stable mixenc entry",
        ),
        "db_stale" => (
            "human",
            "lazymsbuild still reports the project stale after a new database: open the project file",
        ),
        "coverage_short" => (
            "human",
            "no build of this pattern compiles the file: add it to a project or skip it",
        ),
        "unbuildable_project" => (
            "human",
            "a Makefile project has no compile commands: give it compilable commands",
        ),
        "index_stale" => (
            "human",
            "clangd did not index the file again (unreadable?): read the index job's log",
        ),
        "unindexed" => (
            "human",
            "clangd did not index the file: read the index job's log",
        ),
        "index_unsavable" => (
            "human",
            "the file name is too long for clangd's index: shorten or rename it",
        ),
        "outside_workspace" => (
            "human",
            "an analysed file is outside the workspace: add its folder or check why it is read",
        ),
        "include_not_found" => (
            "human",
            "an include cannot be read: fix the include path, the access or the encoding",
        ),
        "clang_unreadable" => (
            "human",
            "clang cannot read /clr or #import code completely: analyse it through another translation unit",
        ),
        "parse_errors" => (
            "human",
            "the translation unit has parse errors (repoprobe check --json lists them)",
        ),
        "index_unreadable" => (
            "ai",
            "rebuild the unreadable index (repoprobe index --rebuild)",
        ),
        "db_missing" => ("ai", "make the database (repoprobe prepare)"),
        _ => ("human", "read it in repoprobe check"),
    };
    Left {
        kind: kind.to_string(),
        count,
        who: who.to_string(),
        how: how.to_string(),
    }
}

/// The last fix of each pattern of a repository (`unit|profile`).
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
struct Memory {
    #[serde(default)]
    patterns: BTreeMap<String, Tried>,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
struct Tried {
    at: String,
    /// The digest of the check after the remedies ran.
    digest: String,
    remedies: Vec<String>,
}

fn memory_file(root: &Path, id: &str) -> PathBuf {
    root.join("repos")
        .join(id)
        .join("cache")
        .join("last-fix.json")
}

fn digest(check: &CheckResult) -> String {
    let mut hasher = Sha256::new();
    hasher.update(serde_json::to_vec(&check.gaps.kinds).unwrap_or_default());
    hasher.update(serde_json::to_vec(&check.files).unwrap_or_default());
    format!("{:x}", hasher.finalize())
}

pub fn run(root: &Path, options: &Options) -> Result<Report> {
    if options.unit.is_some() != options.profile.is_some() {
        bail!("--unit and --profile must be given together");
    }
    let quiet = options.trigger != "manual";
    let mut next = Vec::new();
    let repos = match select_repos(root, options) {
        Ok(repos) => repos,
        Err(error) if quiet => {
            next.push(format!("nothing to fix: {error:#}"));
            Vec::new()
        }
        Err(error) => return Err(error),
    };
    if options.unit.is_some() && repos.len() != 1 {
        bail!("--unit and --profile need one repository");
    }
    let mut report = Report {
        trigger: options.trigger.clone(),
        at: now_rfc3339(),
        dry_run: options.dry_run,
        fixed: 0,
        remaining: 0,
        ai: 0,
        human: 0,
        repos: Vec::new(),
        next,
    };
    for settings in repos {
        let fixed = match fix_repo(root, &settings, options) {
            Ok(fixed) => fixed,
            Err(error) => RepoFix {
                id: settings.id.clone(),
                path: settings.path.clone(),
                skipped: Some(format!("{error:#}")),
                patterns: Vec::new(),
            },
        };
        report.repos.push(fixed);
    }
    for repo in &report.repos {
        for pattern in &repo.patterns {
            report.fixed += pattern.fixed;
            for item in &pattern.left {
                report.remaining += item.count;
                if item.who == "ai" {
                    report.ai += item.count;
                } else {
                    report.human += item.count;
                }
            }
        }
    }
    Ok(report)
}

/// The repositories: one named (an ID, a path, a folder name, or a folder inside a registered
/// repository), a workspace's, or every repository of the registered workspaces.
fn select_repos(root: &Path, options: &Options) -> Result<Vec<RepoSettings>> {
    if let Some(repo) = &options.repo {
        return Ok(vec![resolve_repo(root, repo)?]);
    }
    let files: Vec<PathBuf> = match &options.workspace {
        Some(file) => vec![absolute(file)?],
        None => workspace_list(root)?
            .workspaces
            .iter()
            .map(|item| PathBuf::from(&item.file))
            .collect(),
    };
    let mut found: Vec<RepoSettings> = Vec::new();
    for file in files {
        let folders = match crate::workspace::parse_workspace(&file) {
            Ok((_, folders)) => folders,
            Err(error) if options.workspace.is_none() => {
                eprintln!("fix: skipping {}: {error:#}", display_path(&file));
                continue;
            }
            Err(error) => return Err(error),
        };
        for folder in folders {
            if let Some(settings) = find_repo_setting(root, &folder)?
                && !found.iter().any(|item| item.id == settings.id)
            {
                found.push(settings);
            }
        }
    }
    if found.is_empty() {
        bail!("no registered repository (repoprobe workspace add, or prepare)");
    }
    Ok(found)
}

pub fn resolve_repo(root: &Path, repo: &str) -> Result<RepoSettings> {
    match resolve_setting(root, repo) {
        Ok(settings) => Ok(settings),
        Err(error) => {
            let path = Path::new(repo);
            if !path.is_dir() {
                return Err(error);
            }
            let path = absolute(path)?;
            all_repo_settings(root)?
                .into_iter()
                .filter(|item| crate::workspace::path_under(&path, Path::new(&item.path)))
                .max_by_key(|item| item.path.len())
                .with_context(|| format!("{} is not in a registered repository", repo))
        }
    }
}

fn fix_repo(root: &Path, settings: &RepoSettings, options: &Options) -> Result<RepoFix> {
    let mut fixed = RepoFix {
        id: settings.id.clone(),
        path: settings.path.clone(),
        skipped: None,
        patterns: Vec::new(),
    };
    let _lock = if options.dry_run {
        None
    } else {
        Some(FixLock::acquire(root, &settings.id)?)
    };
    let status = repo_status(root, settings, false)?;
    if let Some(error) = &status.error {
        fixed.skipped = Some(format!("cannot read the repository: {error}"));
        return Ok(fixed);
    }
    let chosen = choose(&status, options);
    if chosen.is_empty() {
        fixed.skipped = Some(match (&options.unit, &options.profile) {
            (Some(unit), Some(profile)) => {
                format!("{unit} {profile} has no database (repoprobe prepare makes it)")
            }
            _ => "the pattern the editor reads (▶) has no database: run repoprobe prepare"
                .to_string(),
        });
        return Ok(fixed);
    }
    let mirror_needed = status.mirror.as_ref().is_some_and(|mirror| mirror.needed);
    let memory_path = memory_file(root, &settings.id);
    let mut memory: Memory = read_json(&memory_path).unwrap_or_default();
    for (unit, profile, active, indexed) in chosen {
        let pattern = fix_pattern(
            root,
            &settings.id,
            &unit,
            &profile,
            active,
            indexed,
            mirror_needed,
            &mut memory,
            options.dry_run,
        )?;
        fixed.patterns.push(pattern);
    }
    if !options.dry_run {
        write_json_atomic(&memory_path, &memory)?;
    }
    Ok(fixed)
}

/// (unit, profile, active, indexed) of the patterns to fix.
fn choose(status: &RepoStatus, options: &Options) -> Vec<(String, String, bool, bool)> {
    let mut chosen = Vec::new();
    for unit in &status.units {
        if unit.policy != Policy::Target {
            continue;
        }
        for pattern in &unit.patterns {
            if pattern.policy != Policy::Target
                || pattern.db.as_ref().is_none_or(|db| db.entries == 0)
            {
                continue;
            }
            let wanted = match (&options.unit, &options.profile) {
                (Some(name), Some(profile)) => {
                    unit.path.replace('\\', "/") == name.replace('\\', "/")
                        && &pattern.profile == profile
                }
                _ => pattern.active || options.all_patterns,
            };
            if wanted {
                chosen.push((
                    unit.path.clone(),
                    pattern.profile.clone(),
                    pattern.active,
                    pattern.index.is_some(),
                ));
            }
        }
    }
    chosen
}

#[allow(clippy::too_many_arguments)]
fn fix_pattern(
    root: &Path,
    id: &str,
    unit: &str,
    profile: &str,
    active: bool,
    indexed: bool,
    mirror_needed: bool,
    memory: &mut Memory,
    dry_run: bool,
) -> Result<PatternFix> {
    let before = check_pattern(root, id, unit, profile)?;
    let remedies = plan(&before, mirror_needed, active, indexed);
    let key = format!("{unit}|{profile}");
    let before_digest = digest(&before);
    let tried = memory
        .patterns
        .get(&key)
        .filter(|tried| tried.digest == before_digest)
        .cloned();
    let mut steps = Vec::new();
    let mut ran = Vec::new();
    for (name, wanted) in [
        ("extra", remedies.extra),
        ("database", remedies.database),
        ("mirror", remedies.mirror),
        ("index", remedies.index),
    ] {
        if !wanted {
            continue;
        }
        if let Some(tried) = tried
            .as_ref()
            .filter(|tried| tried.remedies.iter().any(|item| item == name))
        {
            steps.push(Step {
                step: name.to_string(),
                state: "skipped".to_string(),
                seconds: 0.0,
                detail: Some(format!("ran at {} and nothing changed since", tried.at)),
            });
            continue;
        }
        if dry_run {
            steps.push(Step {
                step: name.to_string(),
                state: "planned".to_string(),
                seconds: 0.0,
                detail: None,
            });
            continue;
        }
        eprintln!("fix: {id} {unit} {profile}: {name}");
        let started = Instant::now();
        if name == "extra" {
            let files: Vec<PathBuf> = not_listed(&before).map(PathBuf::from).collect();
            let added = resolve_repo(root, id).and_then(|settings| {
                crate::mirror_ops::extra_quiet(
                    root,
                    &settings,
                    &files,
                    false,
                    &format!("fix: {unit} {profile} uses it and git does not list it"),
                )
            });
            steps.push(match added {
                Ok(_) => Step {
                    step: name.to_string(),
                    state: "succeeded".to_string(),
                    seconds: round(started.elapsed().as_secs_f64()),
                    detail: Some(format!("{} files git does not list", files.len())),
                },
                Err(error) => failed_step(name, started, error),
            });
            ran.push(name.to_string());
            continue;
        }
        let outcome = match name {
            "mirror" => jobs::queue_mirror_with_created(root, id, false),
            "database" => jobs::queue_with_created(root, JobKindArg::Db, id, unit, profile, false),
            _ => jobs::queue_with_created(
                root,
                JobKindArg::Index,
                id,
                unit,
                profile,
                remedies.index_rebuild,
            ),
        }
        .and_then(|(job, created)| jobs::wait_job(root, &job.id, created));
        steps.push(match outcome {
            Ok(outcome) => job_step(name, started, &outcome.job),
            Err(error) => failed_step(name, started, error),
        });
        ran.push(name.to_string());
    }
    let after = if ran.is_empty() {
        before.clone()
    } else {
        check_pattern(root, id, unit, profile)?
    };
    if !ran.is_empty() {
        memory.patterns.insert(
            key,
            Tried {
                at: now_rfc3339(),
                digest: digest(&after),
                remedies: ran,
            },
        );
    }
    let mut after_kinds = after.gaps.kinds.clone();
    if active && let Some(kind) = clangd_wrong(root, id) {
        after_kinds.entry(kind).or_insert(1);
    }
    let fixed = before
        .gaps
        .kinds
        .iter()
        .map(|(kind, count)| count.saturating_sub(after_kinds.get(kind).copied().unwrap_or(0)))
        .sum();
    let left = after_kinds
        .iter()
        .filter(|(_, count)| **count > 0)
        .map(|(kind, count)| left(kind, *count, Some(&after)))
        .collect();
    let nonzero = |kinds: &BTreeMap<String, usize>| -> BTreeMap<String, usize> {
        kinds
            .iter()
            .filter(|(_, count)| **count > 0)
            .map(|(kind, count)| (kind.clone(), *count))
            .collect()
    };
    Ok(PatternFix {
        unit: unit.to_string(),
        profile: profile.to_string(),
        active,
        before: nonzero(&before.gaps.kinds),
        after: nonzero(&after_kinds),
        steps,
        fixed,
        left,
        unchecked: after.gaps.unchecked_kinds.clone(),
    })
}

/// The editor's clangd read another database at the last status (its manifest).
fn clangd_wrong(root: &Path, id: &str) -> Option<String> {
    read_json::<serde_json::Value>(&root.join("repos").join(id).join("manifest.json"))
        .ok()
        .and_then(|value| {
            let clangd = value.get("clangd")?;
            if clangd.get("state")?.as_str()? != "wrong" {
                return None;
            }
            Some(
                match clangd.get("reason").and_then(serde_json::Value::as_str) {
                    Some("clangd_path_missing") => "clangd_path_missing",
                    Some("entry_missing") => "entry_missing",
                    _ => "clangd_wrong_database",
                }
                .to_string(),
            )
        })
}

/// One fix of a repository at a time: a second one waits for the first (a checkout right after
/// another must still be fixed after it).
struct FixLock(PathBuf);

impl FixLock {
    fn acquire(root: &Path, id: &str) -> Result<Self> {
        let path = root.join("repos").join(id).join("cache").join("fix.lock");
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent)?;
        }
        let started = Instant::now();
        loop {
            match fs::OpenOptions::new()
                .write(true)
                .create_new(true)
                .open(&path)
            {
                Ok(mut file) => {
                    use std::io::Write;
                    let _ = write!(file, "{}", std::process::id());
                    return Ok(Self(path));
                }
                Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => {
                    let holder = fs::read_to_string(&path)
                        .ok()
                        .and_then(|text| text.trim().parse::<u32>().ok());
                    let alive = holder.is_some_and(|pid| {
                        pid != std::process::id() && jobs::process_start_time(pid).is_some()
                    });
                    if !alive {
                        let _ = fs::remove_file(&path);
                        continue;
                    }
                    if started.elapsed() > Duration::from_secs(30 * 60) {
                        bail!("another repoprobe fix of this repository has run for 30 minutes");
                    }
                    std::thread::sleep(Duration::from_millis(500));
                }
                Err(error) => {
                    return Err(error).with_context(|| format!("cannot lock {}", path.display()));
                }
            }
        }
    }
}

impl Drop for FixLock {
    fn drop(&mut self) {
        let _ = fs::remove_file(&self.0);
    }
}

pub fn text(report: &Report) -> String {
    let mut out = String::new();
    for repo in &report.repos {
        let name = Path::new(&repo.path)
            .file_name()
            .map(|name| name.to_string_lossy().to_string())
            .unwrap_or_else(|| repo.path.clone());
        if let Some(reason) = &repo.skipped {
            out.push_str(&format!("{name}: skipped — {reason}\n"));
            continue;
        }
        for pattern in &repo.patterns {
            let left: usize = pattern.left.iter().map(|item| item.count).sum();
            out.push_str(&format!(
                "{name} {} {}{}: fixed {}, left {}\n",
                pattern.unit,
                pattern.profile,
                if pattern.active { " (▶)" } else { "" },
                pattern.fixed,
                left
            ));
            for step in &pattern.steps {
                out.push_str(&format!(
                    "  {} {} {:.1}s{}\n",
                    step.step,
                    step.state,
                    round(step.seconds),
                    step.detail
                        .as_deref()
                        .map(|detail| format!(" — {detail}"))
                        .unwrap_or_default()
                ));
            }
            for item in &pattern.left {
                out.push_str(&format!(
                    "  {:<5} {} {}: {}\n",
                    item.who, item.kind, item.count, item.how
                ));
            }
        }
    }
    for line in &report.next {
        out.push_str(&format!("{line}\n"));
    }
    out.push_str(&if report.remaining == 0 {
        format!("fixed {}; nothing left\n", report.fixed)
    } else {
        format!(
            "fixed {}; left {} (ai {}, human {})\n",
            report.fixed, report.remaining, report.ai, report.human
        )
    });
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::index::{CheckFiles, GapSummary, StaleFile};
    use crate::mirror::MirrorGap;

    fn check(kinds: &[(&str, usize)], files: CheckFiles) -> CheckResult {
        CheckResult {
            repo: "r".to_string(),
            unit: "A.sln".to_string(),
            profile: "Debug|x64".to_string(),
            gaps: GapSummary {
                checked: vec!["db".to_string()],
                total: kinds.iter().map(|(_, count)| count).sum(),
                kinds: kinds
                    .iter()
                    .map(|(kind, count)| (kind.to_string(), *count))
                    .collect(),
                unchecked_kinds: Vec::new(),
            },
            files,
        }
    }

    fn gap(reason: &str) -> MirrorGap {
        MirrorGap {
            path: "a.cpp".to_string(),
            reason: reason.to_string(),
            msvc: None,
            clangd: None,
            translation_unit: None,
            detail: None,
        }
    }

    #[test]
    fn nothing_to_do_without_gaps() {
        assert_eq!(
            plan(&check(&[], CheckFiles::default()), true, true, true),
            Remedies::default()
        );
    }

    #[test]
    fn changed_files_are_indexed_again_only_where_an_index_exists() {
        let files = CheckFiles {
            index_stale: vec![StaleFile {
                path: "a.cpp".to_string(),
                reason: "changed".to_string(),
            }],
            ..Default::default()
        };
        let stale = check(&[("index_stale", 1)], files);
        assert_eq!(
            plan(&stale, false, true, true),
            Remedies {
                index: true,
                ..Default::default()
            }
        );
        assert_eq!(plan(&stale, false, true, false), Remedies::default());
        let unindexed = check(&[("unindexed", 2)], CheckFiles::default());
        assert!(plan(&unindexed, false, false, true).index);
        let old = check(&[("index_old_database", 1)], CheckFiles::default());
        assert!(plan(&old, false, false, true).index);
    }

    #[test]
    fn a_gone_translation_unit_or_a_stale_project_remakes_the_database_then_the_rest() {
        let files = CheckFiles {
            index_stale: vec![StaleFile {
                path: "gone.cpp".to_string(),
                reason: "missing".to_string(),
            }],
            ..Default::default()
        };
        assert_eq!(
            plan(&check(&[("index_stale", 1)], files), true, true, true),
            Remedies {
                database: true,
                mirror: true,
                index: true,
                index_rebuild: false,
                extra: false,
            }
        );
        let stale = check(&[("db_stale", 1)], CheckFiles::default());
        assert_eq!(
            plan(&stale, true, false, false),
            Remedies {
                database: true,
                ..Default::default()
            }
        );
    }

    #[test]
    fn the_mirror_is_synchronised_for_any_pattern_unless_resyncing_cannot_help() {
        let files = |reason: &str| CheckFiles {
            mirror_missing: vec![gap(reason)],
            ..Default::default()
        };
        let unmirrored = check(&[("mirror_missing", 1)], files("no_mirror"));
        assert!(plan(&unmirrored, true, true, false).mirror);
        // Another pattern's unmirrored file is synced too (one mirror tree for every pattern).
        assert!(plan(&unmirrored, true, false, false).mirror);
        assert!(!plan(&unmirrored, false, true, false).mirror);
        for reason in ["not_listed", "skipped"] {
            let left = check(&[("mirror_missing", 1)], files(reason));
            assert!(!plan(&left, true, true, true).mirror, "{reason}");
        }
        let stale = CheckFiles {
            mirror_stale: vec![gap("not_in_sync")],
            ..Default::default()
        };
        let stale = check(&[("mirror_stale", 1)], stale);
        assert_eq!(
            plan(&stale, true, true, true),
            Remedies {
                mirror: true,
                index: true,
                ..Default::default()
            }
        );
    }

    #[test]
    fn a_used_file_git_does_not_list_goes_to_the_extra_table_when_it_is_there() {
        let dir = std::env::temp_dir().join(format!("repoprobe-extra-{}", std::process::id()));
        fs::create_dir_all(&dir).unwrap();
        let header = dir.join("version_gen.h");
        fs::write(
            &header,
            "#pragma once
",
        )
        .unwrap();
        let gap_at = |path: &Path| MirrorGap {
            path: path.display().to_string(),
            ..gap("not_listed")
        };
        let there = check(
            &[("mirror_missing", 1)],
            CheckFiles {
                mirror_missing: vec![gap_at(&header)],
                ..Default::default()
            },
        );
        let remedies = plan(&there, true, false, true);
        assert!(remedies.extra && remedies.index && !remedies.mirror);
        assert!(
            !plan(&there, false, true, true).extra,
            "no mirror, nothing to add"
        );
        let gone = check(
            &[("mirror_missing", 1)],
            CheckFiles {
                mirror_missing: vec![gap_at(&dir.join("not_built.h"))],
                ..Default::default()
            },
        );
        assert!(
            !plan(&gone, true, true, true).extra,
            "not on the disk: a build makes it"
        );
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn what_is_left_says_who_resolves_it() {
        assert_eq!(left("reading_estimated", 2, None).who, "ai");
        assert_eq!(left("missing_generated", 1, None).who, "ai");
        assert_eq!(left("clangd_wrong_database", 1, None).who, "ai");
        assert_eq!(left("include_not_found", 3, None).who, "human");
        assert_eq!(left("index_unsavable", 1, None).who, "human");
        let undecided = check(
            &[("mirror_missing", 1)],
            CheckFiles {
                mirror_missing: vec![gap("undecided")],
                ..Default::default()
            },
        );
        assert_eq!(left("mirror_missing", 1, Some(&undecided)).who, "ai");
        let failed = check(
            &[("mirror_missing", 1)],
            CheckFiles {
                mirror_missing: vec![gap("failed")],
                ..Default::default()
            },
        );
        assert_eq!(left("mirror_missing", 1, Some(&failed)).who, "human");
    }
}
