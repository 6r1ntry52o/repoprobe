use crate::lsp::{IndexProgress, ProgressAction, read_message, write_message};
use crate::model::{
    BuildSummary, BuildsFile, ClangdPart, FORMAT_VERSION, IndexMarker, IndexMarkerClangd, Job,
    JobKind, JobProgress, JobState, SwitchResult,
};
use crate::process::command;
use crate::status::{discover_units, lazymsbuild_executable};
use crate::storage::*;
use anyhow::{Context, Result, anyhow, bail};
use chrono::{DateTime, Local};
use serde_json::{Value, json};
use std::fs::{self, File, OpenOptions};
use std::io::{BufReader, Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, ExitStatus, Stdio};
use std::sync::mpsc;
use std::thread;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

const KEEP_FINISHED: Duration = Duration::from_secs(7 * 24 * 60 * 60);
const RECENT_FINISHED: Duration = Duration::from_secs(10 * 60);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum JobKindArg {
    Db,
    Build,
    Index,
    Mirror,
}

fn prepare_index_cache(database_folder: &Path, rebuild: bool) -> Result<()> {
    let cache = database_folder.join(".cache").join("clangd");
    let expected_parent = database_folder.join(".cache");
    if cache.parent() != Some(expected_parent.as_path())
        || cache.file_name().and_then(|name| name.to_str()) != Some("clangd")
        || !cache.starts_with(database_folder)
    {
        bail!(
            "refusing to rebuild index outside the pattern database folder: {}",
            cache.display()
        );
    }
    if rebuild && cache.exists() {
        fs::remove_dir_all(&cache)
            .with_context(|| format!("cannot remove index {}", cache.display()))?;
    }
    Ok(())
}

pub struct WaitOutcome {
    pub job: Job,
    pub cancelled: bool,
}

#[derive(Clone)]
struct ResolvedTarget {
    repo: String,
    repo_path: String,
    unit: String,
    unit_abs: String,
    profile: String,
    database: PathBuf,
    database_exists: bool,
    database_entries: usize,
}

fn jobs_dir(root: &Path) -> PathBuf {
    root.join("run/jobs")
}

fn job_file(root: &Path, id: &str) -> PathBuf {
    jobs_dir(root).join(format!("{id}.json"))
}

fn job_log(root: &Path, id: &str) -> PathBuf {
    jobs_dir(root).join(format!("{id}.log"))
}

fn cancel_file(root: &Path, id: &str) -> PathBuf {
    jobs_dir(root).join(format!("{id}.cancel"))
}

fn lock_file(root: &Path, id: &str) -> PathBuf {
    jobs_dir(root).join(format!("{id}.lock"))
}

fn worker_file(root: &Path, id: &str) -> PathBuf {
    jobs_dir(root).join(format!("{id}.worker"))
}

fn read_job(root: &Path, id: &str) -> Result<Job> {
    read_json(&job_file(root, id)).with_context(|| format!("cannot read job {id}"))
}

fn save_job(root: &Path, job: &Job) -> Result<()> {
    write_json_atomic(&job_file(root, &job.id), job)
}

fn append_log(root: &Path, id: &str, text: &str) -> Result<()> {
    let mut file = OpenOptions::new()
        .create(true)
        .append(true)
        .open(job_log(root, id))?;
    file.write_all(text.as_bytes())?;
    file.flush()?;
    Ok(())
}

fn resolve_target(root: &Path, repo: &str, unit: &str, profile: &str) -> Result<ResolvedTarget> {
    let settings = resolve_setting(root, repo)?;
    let unit_name = unit.replace('\\', "/");
    let folder = if let Some(folder) =
        crate::status::cached_profile_folder(root, &settings, &unit_name, profile)
    {
        folder
    } else {
        let units = discover_units(root, &settings, true)?;
        if let Some(folder) =
            crate::status::cached_profile_folder(root, &settings, &unit_name, profile)
        {
            folder
        } else {
            let Some(found_unit) = units.iter().find(|candidate| candidate.path == unit_name)
            else {
                bail!(
                    "unknown unit '{}'; candidates: {}",
                    unit,
                    units
                        .iter()
                        .map(|candidate| candidate.path.as_str())
                        .collect::<Vec<_>>()
                        .join(", ")
                );
            };
            if !found_unit
                .patterns
                .iter()
                .any(|candidate| candidate.profile == profile)
            {
                bail!(
                    "unknown profile '{}' for '{}'; candidates: {}",
                    profile,
                    unit,
                    found_unit
                        .patterns
                        .iter()
                        .map(|candidate| candidate.profile.as_str())
                        .collect::<Vec<_>>()
                        .join(", ")
                );
            }
            bail!(
                "lazymsbuild did not report a folder for '{}|{}'",
                unit,
                profile
            );
        }
    };
    let repo_path = PathBuf::from(&settings.path);
    let database = folder.join("compile_commands.json");
    let database_exists = database.is_file();
    // A database that cannot be read counts as empty: the database job must still be queueable
    // to write it again.
    let database_entries = if database_exists {
        read_json::<Vec<serde::de::IgnoredAny>>(&database).map_or(0, |entries| entries.len())
    } else {
        0
    };
    Ok(ResolvedTarget {
        repo: settings.id,
        repo_path: settings.path,
        unit: unit_name,
        unit_abs: display_path(&repo_path.join(unit.replace('/', "\\"))),
        profile: profile.to_string(),
        database_exists,
        database_entries,
        database,
    })
}

fn new_id(root: &Path) -> String {
    let now = Local::now();
    let prefix = now.format("%Y%m%d-%H%M%S").to_string();
    let next = load_jobs(root, true)
        .ok()
        .into_iter()
        .flatten()
        .filter_map(|job| {
            job.id
                .strip_prefix(&format!("{prefix}-"))
                .and_then(|suffix| u16::from_str_radix(suffix, 16).ok())
        })
        .max()
        .unwrap_or(0)
        .checked_add(1)
        .unwrap_or(1);
    format!("{prefix}-{next:04x}")
}

fn kind_value(kind: JobKindArg) -> JobKind {
    match kind {
        JobKindArg::Db => JobKind::Db,
        JobKindArg::Build => JobKind::Build,
        JobKindArg::Index => JobKind::Index,
        JobKindArg::Mirror => JobKind::Mirror,
    }
}

fn queue_resolved(
    root: &Path,
    kind: JobKindArg,
    target: ResolvedTarget,
    rebuild: bool,
) -> Result<(Job, bool)> {
    fs::create_dir_all(jobs_dir(root))?;
    let _queue_lock = QueueLock::acquire(root)?;
    let wanted = kind_value(kind);
    let mut jobs = load_jobs(root, true)?;
    detect_stopped_workers(root, &mut jobs)?;
    let existing = jobs.into_iter().find(|job| {
        job.kind == wanted
            && job.repo == target.repo
            && job.unit == target.unit
            && job.profile == target.profile
            && job.rebuild == rebuild
            && job.state == JobState::Queued
    });
    if let Some(job) = existing {
        return Ok((job, false));
    }
    let id = new_id(root);
    let log = job_log(root, &id);
    File::create(&log)?;
    let job = Job {
        format_version: FORMAT_VERSION,
        id,
        kind: wanted,
        repo: target.repo,
        repo_path: target.repo_path,
        unit: target.unit,
        profile: target.profile,
        rebuild,
        state: JobState::Queued,
        created_at: now_rfc3339(),
        started_at: None,
        finished_at: None,
        worker_pid: None,
        progress: JobProgress::default(),
        result: None,
        error: None,
        log: display_path(&log),
        live_log: None,
        follow_up: false,
    };
    save_job(root, &job)?;
    Ok((job, true))
}

struct QueueLock(PathBuf);

impl QueueLock {
    fn acquire(root: &Path) -> Result<Self> {
        let path = jobs_dir(root).join(".queue.lock");
        for _ in 0..200 {
            match OpenOptions::new().create_new(true).write(true).open(&path) {
                Ok(_) => return Ok(Self(path)),
                Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => {
                    if fs::metadata(&path)
                        .ok()
                        .and_then(|metadata| metadata.modified().ok())
                        .is_some_and(|modified| {
                            SystemTime::now()
                                .duration_since(modified)
                                .unwrap_or_default()
                                > Duration::from_secs(30)
                        })
                    {
                        let _ = fs::remove_file(&path);
                        continue;
                    }
                    thread::sleep(Duration::from_millis(10));
                }
                Err(error) => return Err(error.into()),
            }
        }
        bail!("timed out acquiring the job queue")
    }
}

impl Drop for QueueLock {
    fn drop(&mut self) {
        let _ = fs::remove_file(&self.0);
    }
}

pub fn queue(
    root: &Path,
    kind: JobKindArg,
    repo: &str,
    unit: &str,
    profile: &str,
    rebuild: bool,
) -> Result<Job> {
    Ok(queue_with_created(root, kind, repo, unit, profile, rebuild)?.0)
}

pub fn queue_with_created(
    root: &Path,
    kind: JobKindArg,
    repo: &str,
    unit: &str,
    profile: &str,
    rebuild: bool,
) -> Result<(Job, bool)> {
    let target = resolve_target(root, repo, unit, profile)?;
    if kind == JobKindArg::Index
        && target.database_entries == 0
        && !database_job_pending(root, &target)?
    {
        bail!("the pattern has no compilation database; make the database first");
    }
    queue_resolved(root, kind, target, rebuild)
}

/// Queues like `queue_with_created`, and a new database or build job runs `repoprobe fix` for its
/// pattern when it succeeds (the mirror and index then follow the database without being asked).
pub fn queue_follow_up(
    root: &Path,
    kind: JobKindArg,
    repo: &str,
    unit: &str,
    profile: &str,
    rebuild: bool,
) -> Result<(Job, bool)> {
    let (mut job, created) = queue_with_created(root, kind, repo, unit, profile, rebuild)?;
    if created && matches!(kind, JobKindArg::Db | JobKindArg::Build) {
        job.follow_up = true;
        save_job(root, &job)?;
    }
    Ok((job, created))
}

pub fn queue_mirror_with_created(root: &Path, repo: &str, rebuild: bool) -> Result<(Job, bool)> {
    let settings = resolve_setting(root, repo)?;
    queue_resolved(
        root,
        JobKindArg::Mirror,
        ResolvedTarget {
            repo: settings.id.clone(),
            repo_path: settings.path.clone(),
            unit: String::new(),
            unit_abs: String::new(),
            profile: String::new(),
            database: PathBuf::new(),
            database_exists: false,
            database_entries: 0,
        },
        rebuild,
    )
}

fn database_job_pending(root: &Path, target: &ResolvedTarget) -> Result<bool> {
    Ok(list_jobs(root, true)?.into_iter().any(|job| {
        job.kind == JobKind::Db
            && job.repo == target.repo
            && job.unit == target.unit
            && job.profile == target.profile
            && matches!(job.state, JobState::Queued | JobState::Running)
    }))
}

pub fn switch(
    root: &Path,
    repo: &str,
    unit: &str,
    profile: &str,
    prepare: bool,
) -> Result<SwitchResult> {
    let target = resolve_target(root, repo, unit, profile)?;
    let output = command(lazymsbuild_executable())
        .arg("-C")
        .arg(&target.repo_path)
        .arg("--solution")
        .arg(&target.unit_abs)
        .arg("--json")
        .arg("switch")
        .arg(&target.profile)
        .output()
        .context("cannot run lazymsbuild switch")?;
    let exit_code = output.status.code().unwrap_or(1);
    if !matches!(exit_code, 0 | 1) {
        bail!(
            "lazymsbuild switch failed: {}",
            String::from_utf8_lossy(&output.stderr).trim()
        );
    }
    let value: Value =
        serde_json::from_slice(&output.stdout).context("invalid switch JSON from lazymsbuild")?;
    #[allow(dead_code)]
    #[derive(serde::Deserialize)]
    struct SwitchJson {
        solution: String,
        profile: String,
        database: String,
        database_exists: bool,
        published: Option<String>,
        clangd_config: Option<String>,
        clangd_config_error: Option<String>,
        index: Option<String>,
        restart_clangd: bool,
    }
    let switched: SwitchJson =
        serde_json::from_value(value).context("invalid switch JSON from lazymsbuild")?;
    let refused_publish = exit_code == 1;
    let per_configuration = switched.index.as_deref() == Some("per-configuration");
    let config_written = switched.clangd_config.is_some() && switched.clangd_config_error.is_none();
    let tolerated_refusal = refused_publish && per_configuration && config_written;
    let effective_exit_code = if switched.clangd_config_error.is_some() {
        1
    } else if tolerated_refusal {
        0
    } else {
        exit_code
    };
    let mut message = format!("switched {} to {}", target.unit, target.profile);
    if refused_publish {
        if tolerated_refusal {
            message.push_str(
                "; the database was not copied to the repository root because a compile_commands.json lazymsbuild did not write is there; clangd is not affected (lazymsbuild switch --force overwrites it)",
            );
        } else {
            message.push_str(
                "; the database was not published because a compile_commands.json lazymsbuild did not write is in the way (run lazymsbuild switch --force)",
            );
        }
    }
    if let Some(error) = switched.clangd_config_error.as_deref() {
        message.push_str("; ");
        message.push_str(error);
    }
    let mut jobs = Vec::new();
    if prepare && effective_exit_code == 0 {
        let fresh = resolve_target(root, &target.repo, &target.unit, &target.profile)?;
        let need_database = fresh.database_entries == 0;
        if need_database {
            let (db, created) = queue_resolved(root, JobKindArg::Db, fresh.clone(), false)?;
            if created {
                spawn_worker(root, &db.id)?;
            }
            jobs.push(db);
        }
        let index_stale = need_database
            || fresh.database.exists()
                && index_stale(
                    &fresh.database,
                    root,
                    &fresh.repo,
                    &fresh.unit,
                    &fresh.profile,
                )?;
        if index_stale {
            let (index, created) = queue_resolved(root, JobKindArg::Index, fresh, false)?;
            if created {
                spawn_worker(root, &index.id)?;
            }
            jobs.push(index);
        }
    }
    Ok(SwitchResult {
        repo: target.repo,
        unit: target.unit,
        profile: target.profile,
        database: switched.database_exists,
        published: switched.published.is_some(),
        clangd_config: switched.clangd_config,
        restart_clangd: switched.restart_clangd,
        jobs,
        message,
        exit_code: effective_exit_code,
    })
}

fn index_stale(
    database: &Path,
    root: &Path,
    repo: &str,
    unit: &str,
    profile: &str,
) -> Result<bool> {
    crate::status::pattern_index_is_stale(root, repo, unit, profile, database)
}

pub fn spawn_worker(_root: &Path, id: &str) -> Result<()> {
    let mut command = Command::new(std::env::current_exe()?);
    command
        .arg("job-worker")
        .arg(id)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        const DETACHED_PROCESS: u32 = 0x00000008;
        const CREATE_NEW_PROCESS_GROUP: u32 = 0x00000200;
        const CREATE_BREAKAWAY_FROM_JOB: u32 = 0x01000000;
        command.creation_flags(
            DETACHED_PROCESS | CREATE_NEW_PROCESS_GROUP | CREATE_BREAKAWAY_FROM_JOB,
        );
        // std spawns with handle inheritance on, so the worker would also inherit this process's
        // own stdin/stdout/stderr (the caller's pipes) and the caller would wait for the worker's
        // end to see EOF. The worker gets NUL for all three; nothing else needs inheriting.
        disinherit_std_handles();
        match command.spawn() {
            Ok(_) => Ok(()),
            Err(first) => {
                let mut retry = Command::new(std::env::current_exe()?);
                retry
                    .arg("job-worker")
                    .arg(id)
                    .stdin(Stdio::null())
                    .stdout(Stdio::null())
                    .stderr(Stdio::null())
                    .creation_flags(DETACHED_PROCESS | CREATE_NEW_PROCESS_GROUP);
                retry.spawn().map(|_| ()).with_context(|| {
                    format!("cannot spawn detached worker (breakaway failed: {first})")
                })
            }
        }
    }
    #[cfg(not(windows))]
    {
        command.spawn().context("cannot spawn worker")?;
        Ok(())
    }
}

/// Runs repoprobe again with `args`, detached from this process and its console, so that the
/// caller (a git hook, an editor, a finished job) returns at once; its output goes to `log`.
pub fn spawn_detached(args: &[std::ffi::OsString], log: &Path) -> Result<()> {
    if let Some(parent) = log.parent() {
        fs::create_dir_all(parent)?;
    }
    let out = File::create(log).with_context(|| format!("cannot write {}", log.display()))?;
    let make = |out: &File| -> Result<Command> {
        let mut command = Command::new(std::env::current_exe()?);
        command
            .args(args)
            .stdin(Stdio::null())
            .stdout(out.try_clone()?)
            .stderr(out.try_clone()?);
        Ok(command)
    };
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        const DETACHED_PROCESS: u32 = 0x00000008;
        const CREATE_NEW_PROCESS_GROUP: u32 = 0x00000200;
        const CREATE_BREAKAWAY_FROM_JOB: u32 = 0x01000000;
        disinherit_std_handles();
        let mut command = make(&out)?;
        command.creation_flags(
            DETACHED_PROCESS | CREATE_NEW_PROCESS_GROUP | CREATE_BREAKAWAY_FROM_JOB,
        );
        if let Err(first) = command.spawn() {
            let mut retry = make(&out)?;
            retry.creation_flags(DETACHED_PROCESS | CREATE_NEW_PROCESS_GROUP);
            retry.spawn().with_context(|| {
                format!("cannot start repoprobe in the background (breakaway failed: {first})")
            })?;
        }
        Ok(())
    }
    #[cfg(not(windows))]
    {
        make(&out)?
            .spawn()
            .context("cannot start repoprobe in the background")?;
        Ok(())
    }
}

/// Makes this process's stdin, stdout and stderr not inheritable, so that the processes it starts
/// (lazymsbuild, MSBuild and its worker nodes, clangd) never hold the caller's pipes: a caller
/// that waits for the output to close (an editor, a script) is not kept waiting by a process that
/// outlives repoprobe. A child given `Stdio::inherit()` still gets its own inheritable copy.
#[cfg(windows)]
pub fn disinherit_std_handles() {
    #[link(name = "Kernel32")]
    unsafe extern "system" {
        fn GetStdHandle(which: u32) -> *mut std::ffi::c_void;
        fn SetHandleInformation(handle: *mut std::ffi::c_void, mask: u32, flags: u32) -> i32;
    }
    const STD_HANDLES: [u32; 3] = [-10i32 as u32, -11i32 as u32, -12i32 as u32];
    const HANDLE_FLAG_INHERIT: u32 = 1;
    for which in STD_HANDLES {
        let handle = unsafe { GetStdHandle(which) };
        if !handle.is_null() && handle as isize != -1 {
            unsafe { SetHandleInformation(handle, HANDLE_FLAG_INHERIT, 0) };
        }
    }
}

#[cfg(not(windows))]
pub fn disinherit_std_handles() {}

pub fn wait_job(root: &Path, id: &str, created: bool) -> Result<WaitOutcome> {
    let callback = cancel_file(root, id).clone();
    ctrlc::set_handler(move || {
        let _ = OpenOptions::new()
            .create(true)
            .truncate(true)
            .write(true)
            .open(&callback);
    })
    .ok();
    let worker_cancelled = if created {
        run_worker(root, id)?
    } else {
        false
    };
    let mut job = read_job(root, id)?;
    let mut last_progress = None;
    let mut last_print = Instant::now() - Duration::from_secs(1);
    while !matches!(
        job.state,
        JobState::Succeeded | JobState::Failed | JobState::Cancelled
    ) {
        thread::sleep(Duration::from_millis(100));
        let mut jobs = list_jobs(root, true)?;
        job = jobs
            .iter_mut()
            .find(|candidate| candidate.id == id)
            .context("job disappeared while waiting")?
            .clone();
        let progress = (job.progress.message.clone(), job.progress.percentage);
        if last_progress.as_ref() != Some(&progress)
            && last_print.elapsed() >= Duration::from_millis(500)
        {
            eprintln!("{}", progress_line(&job));
            last_progress = Some(progress);
            last_print = Instant::now();
        }
    }
    let final_progress = (job.progress.message.clone(), job.progress.percentage);
    if last_progress.as_ref() != Some(&final_progress) {
        let remaining = Duration::from_millis(500).saturating_sub(last_print.elapsed());
        thread::sleep(remaining);
        eprintln!("{}", progress_line(&job));
    }
    Ok(WaitOutcome {
        cancelled: worker_cancelled || job.state == JobState::Cancelled,
        job,
    })
}

pub fn run_worker(root: &Path, id: &str) -> Result<bool> {
    fs::create_dir_all(jobs_dir(root))?;
    cleanup_old_jobs(root)?;
    write_early_process_marker(root, id)?;
    let job = wait_to_claim(root, id)?;
    let Some(mut job) = job else {
        return Ok(read_job(root, id)
            .map(|job| job.state == JobState::Cancelled)
            .unwrap_or(false));
    };
    if cancel_requested(root, id) {
        mark_cancelled(root, &mut job)?;
        let _ = fs::remove_file(lock_file(root, id));
        return Ok(true);
    }
    job.state = JobState::Running;
    job.started_at = Some(now_rfc3339());
    job.worker_pid = Some(std::process::id());
    job.progress.message = "starting".to_string();
    write_process_marker(root, &job)?;
    save_job(root, &job)?;
    append_log(
        root,
        id,
        &format!(
            "[{}] {}{} worker {} started\n",
            now_rfc3339(),
            serde_json::to_string(&job.kind)
                .unwrap_or_default()
                .trim_matches('"'),
            if job.kind == JobKind::Index {
                if job.rebuild {
                    " (rebuild)"
                } else {
                    " (incremental)"
                }
            } else {
                ""
            },
            std::process::id()
        ),
    )?;
    let result = execute_job(root, &job);
    let mut job = read_job(root, id)?;
    if cancel_requested(root, id) {
        job.state = JobState::Cancelled;
        job.error = Some("cancelled".to_string());
    } else {
        match result {
            Ok(value) => {
                job.state = JobState::Succeeded;
                job.result = Some(value);
                job.progress.percentage = Some(100);
            }
            Err(error) => {
                job.state = JobState::Failed;
                job.error = Some(format!("{error:#}"));
            }
        }
    }
    job.finished_at = Some(now_rfc3339());
    save_job(root, &job)?;
    if job.kind == JobKind::Build
        && matches!(job.state, JobState::Succeeded | JobState::Failed)
        && let Err(error) = save_build_summary(root, &job)
    {
        let _ = append_log(
            root,
            id,
            &format!("[{}] cannot write builds.json: {error:#}\n", now_rfc3339()),
        );
    }
    append_log(root, id, &format!("[{}] {:?}\n", now_rfc3339(), job.state))?;
    if job.follow_up && job.state == JobState::Succeeded {
        let trigger = if job.kind == JobKind::Build {
            "build"
        } else {
            "db"
        };
        let args: Vec<std::ffi::OsString> = [
            "fix",
            "--trigger",
            trigger,
            "--repo",
            &job.repo,
            "--unit",
            &job.unit,
            "--profile",
            &job.profile,
        ]
        .iter()
        .map(Into::into)
        .collect();
        let log = root.join("logs").join(format!("fix-{}.log", job.repo));
        if let Err(error) = spawn_detached(&args, &log) {
            let _ = append_log(
                root,
                id,
                &format!(
                    "[{}] cannot start repoprobe fix: {error:#}\n",
                    now_rfc3339()
                ),
            );
        }
    }
    let _ = fs::remove_file(lock_file(root, id));
    let _ = fs::remove_file(worker_file(root, id));
    eprintln!("{}", job_line(&job));
    Ok(job.state == JobState::Cancelled)
}

fn save_build_summary(root: &Path, job: &Job) -> Result<()> {
    let path = root.join("repos").join(&job.repo).join("builds.json");
    // An unreadable or other-version file is replaced rather than blocking every later build.
    let mut file = read_json::<BuildsFile>(&path)
        .ok()
        .filter(|file| file.format_version == FORMAT_VERSION)
        .unwrap_or_else(|| BuildsFile {
            format_version: FORMAT_VERSION,
            builds: Default::default(),
        });
    let result = job.result.as_ref();
    let log = result
        .and_then(|value| value.get("log"))
        .and_then(Value::as_str)
        .filter(|value| !value.is_empty())
        .unwrap_or(&job.log)
        .to_string();
    let binlog_path = Path::new(&log).with_extension("binlog");
    let binlog = binlog_path.is_file().then(|| display_path(&binlog_path));
    let summary = BuildSummary {
        state: match job.state {
            JobState::Succeeded => "succeeded",
            JobState::Failed => "failed",
            _ => unreachable!(),
        }
        .to_string(),
        at: job.finished_at.clone().unwrap_or_default(),
        errors: result
            .and_then(|value| value.get("errors"))
            .and_then(Value::as_u64)
            .unwrap_or(0),
        warnings: result
            .and_then(|value| value.get("warnings"))
            .and_then(Value::as_u64)
            .unwrap_or(0),
        error: if job.state == JobState::Failed {
            job.error
                .as_deref()
                .and_then(|value| value.lines().next())
                .map(str::trim)
                .map(str::to_string)
        } else {
            None
        },
        log,
        job_log: job.log.clone(),
        job: job.id.clone(),
        binlog,
    };
    file.builds
        .insert(format!("{}|{}", job.unit, job.profile), summary);
    write_json_atomic(&path, &file)
}

fn wait_to_claim(root: &Path, id: &str) -> Result<Option<Job>> {
    loop {
        let mut jobs = load_jobs(root, true)?;
        detect_stopped_workers(root, &mut jobs)?;
        let Some(job) = jobs.into_iter().find(|job| job.id == id) else {
            bail!("job {id} disappeared while waiting");
        };
        if job.state != JobState::Queued {
            return Ok(None);
        }
        if cancel_requested(root, id) {
            let mut job = job;
            mark_cancelled(root, &mut job)?;
            return Ok(None);
        }
        if is_first_for_repo(root, &job)? {
            match OpenOptions::new()
                .create_new(true)
                .write(true)
                .open(lock_file(root, id))
            {
                Ok(_) => return Ok(Some(job)),
                Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => {}
                Err(error) => return Err(error.into()),
            }
        }
        thread::sleep(Duration::from_millis(500));
    }
}

fn is_first_for_repo(root: &Path, candidate: &Job) -> Result<bool> {
    Ok(load_jobs(root, true)?.into_iter().all(|job| {
        job.repo != candidate.repo
            || job.id == candidate.id
            || !matches!(job.state, JobState::Queued | JobState::Running)
            || job.created_at > candidate.created_at
            || (job.created_at == candidate.created_at && job.id >= candidate.id)
    }))
}

/// The repositories with a queued or running job.
pub fn busy_repos(root: &Path) -> std::collections::BTreeSet<String> {
    list_jobs(root, false)
        .unwrap_or_default()
        .into_iter()
        .filter(|job| {
            matches!(
                job.state,
                crate::model::JobState::Queued | crate::model::JobState::Running
            )
        })
        .map(|job| job.repo)
        .collect()
}

pub fn repo_busy(root: &Path, repo: &str) -> bool {
    busy_repos(root).contains(repo)
}

pub fn list_jobs(root: &Path, all: bool) -> Result<Vec<Job>> {
    cleanup_old_jobs(root)?;
    let mut jobs = load_jobs(root, all)?;
    detect_stopped_workers(root, &mut jobs)?;
    jobs.sort_by(|a, b| a.id.cmp(&b.id));
    Ok(jobs)
}

fn load_jobs(root: &Path, all: bool) -> Result<Vec<Job>> {
    let dir = jobs_dir(root);
    if !dir.exists() {
        return Ok(Vec::new());
    }
    let now = Local::now();
    let mut jobs = Vec::new();
    for entry in fs::read_dir(&dir)? {
        let path = entry?.path();
        if path.extension().and_then(|x| x.to_str()) != Some("json") {
            continue;
        }
        let job: Job = match read_json(&path) {
            Ok(job) => job,
            Err(error) => {
                eprintln!("warning: cannot read {}: {error}", path.display());
                continue;
            }
        };
        if !all && finished_before_recent(&job, now) {
            continue;
        }
        jobs.push(job);
    }
    jobs.sort_by(|a, b| a.id.cmp(&b.id));
    Ok(jobs)
}

fn finished_before_recent(job: &Job, now: DateTime<Local>) -> bool {
    let Some(finished) = job
        .finished_at
        .as_deref()
        .and_then(|time| DateTime::parse_from_rfc3339(time).ok())
    else {
        return false;
    };
    now.signed_duration_since(finished.with_timezone(&Local))
        > chrono::Duration::from_std(RECENT_FINISHED).unwrap()
}

pub fn cancel(root: &Path, id: &str) -> Result<Job> {
    let mut job = read_job(root, id)?;
    if matches!(
        job.state,
        JobState::Succeeded | JobState::Failed | JobState::Cancelled
    ) {
        return Ok(job);
    }
    fs::write(cancel_file(root, id), b"cancelled\n")?;
    if job.state == JobState::Queued
        && OpenOptions::new()
            .create_new(true)
            .write(true)
            .open(lock_file(root, id))
            .is_ok()
    {
        mark_cancelled(root, &mut job)?;
        let _ = fs::remove_file(lock_file(root, id));
    }
    if job.state == JobState::Queued {
        for _ in 0..10 {
            job = read_job(root, id)?;
            if job.state != JobState::Queued {
                break;
            }
            thread::sleep(Duration::from_millis(25));
        }
    }
    read_job(root, id)
}

pub fn cancel_all(root: &Path) -> Result<Vec<Job>> {
    load_jobs(root, true)?
        .into_iter()
        .filter(|job| matches!(job.state, JobState::Queued | JobState::Running))
        .map(|job| cancel(root, &job.id))
        .collect()
}

fn mark_cancelled(root: &Path, job: &mut Job) -> Result<()> {
    job.state = JobState::Cancelled;
    job.finished_at = Some(now_rfc3339());
    job.error = Some("cancelled".to_string());
    save_job(root, job)
}

fn cancel_requested(root: &Path, id: &str) -> bool {
    cancel_file(root, id).exists()
}

fn cleanup_old_jobs(root: &Path) -> Result<()> {
    let dir = jobs_dir(root);
    if !dir.exists() {
        return Ok(());
    }
    let cutoff = SystemTime::now()
        .checked_sub(KEEP_FINISHED)
        .unwrap_or(UNIX_EPOCH);
    for entry in fs::read_dir(dir)? {
        let path = entry?.path();
        if path.extension().and_then(|x| x.to_str()) != Some("json") {
            continue;
        }
        let Ok(job): Result<Job, _> = read_json(&path) else {
            continue;
        };
        if job.finished_at.is_none() {
            continue;
        }
        let old = job
            .finished_at
            .as_deref()
            .and_then(|finished| DateTime::parse_from_rfc3339(finished).ok())
            .map(|finished| finished.timestamp() as u64)
            .and_then(|seconds| UNIX_EPOCH.checked_add(Duration::from_secs(seconds)))
            .or_else(|| {
                fs::metadata(&path)
                    .ok()
                    .and_then(|metadata| metadata.modified().ok())
            })
            .is_some_and(|time| time < cutoff);
        if old {
            for suffix in ["json", "log", "cancel", "lock", "worker"] {
                let _ = fs::remove_file(jobs_dir(root).join(format!("{}.{}", job.id, suffix)));
            }
        }
    }
    Ok(())
}

pub fn job_line(job: &Job) -> String {
    let elapsed = job
        .started_at
        .as_deref()
        .and_then(|started| DateTime::parse_from_rfc3339(started).ok())
        .map(|started| {
            Local::now()
                .signed_duration_since(started.with_timezone(&Local))
                .num_seconds()
        })
        .unwrap_or(0);
    let kind = serde_json::to_string(&job.kind)
        .unwrap_or_default()
        .trim_matches('"')
        .to_string();
    format!(
        "{}\t{}\t{}\t{}|{}\t{}\t{}{}",
        job.id,
        if job.kind == JobKind::Index {
            format!(
                "{kind} ({})",
                if job.rebuild {
                    "rebuild"
                } else {
                    "incremental"
                }
            )
        } else {
            kind
        },
        job.repo,
        job.unit,
        job.profile,
        serde_json::to_string(&job.state)
            .unwrap_or_default()
            .trim_matches('"'),
        job.progress.message,
        if elapsed > 0 {
            format!(" ({elapsed}s)")
        } else {
            String::new()
        }
    )
}

fn progress_line(job: &Job) -> String {
    let percentage = job
        .progress
        .percentage
        .map(|percentage| format!(" {percentage}%"))
        .unwrap_or_default();
    format!(
        "progress\t{}\t{}{}",
        job.id, job.progress.message, percentage
    )
}

fn detect_stopped_workers(root: &Path, jobs: &mut [Job]) -> Result<()> {
    for job in jobs {
        if !matches!(job.state, JobState::Queued | JobState::Running) {
            continue;
        }
        let marker: Option<WorkerMarker> = read_json(&worker_file(root, &job.id)).ok();
        let alive = marker
            .as_ref()
            .and_then(|marker| {
                process_start_time(marker.pid).map(|start| (marker.pid, start, marker.started))
            })
            .is_some_and(|(pid, start, expected)| {
                job.state == JobState::Queued
                    || pid == job.worker_pid.unwrap_or_default() && start == expected
            });
        let too_old_without_marker = marker.is_none()
            && job.state == JobState::Queued
            && job
                .created_at
                .parse::<DateTime<chrono::FixedOffset>>()
                .ok()
                .is_some_and(|created| {
                    Local::now().signed_duration_since(created.with_timezone(&Local))
                        > chrono::Duration::seconds(30)
                });
        if marker.is_some() && !alive
            || marker.is_none() && job.state == JobState::Running
            || too_old_without_marker
        {
            job.state = JobState::Failed;
            job.error = Some(
                if too_old_without_marker {
                    "the worker did not start"
                } else {
                    "the worker stopped"
                }
                .to_string(),
            );
            job.finished_at = Some(now_rfc3339());
            save_job(root, job)?;
        }
    }
    Ok(())
}

#[derive(serde::Serialize, serde::Deserialize)]
struct WorkerMarker {
    pid: u32,
    started: u64,
}

fn write_process_marker(root: &Path, job: &Job) -> Result<()> {
    let pid = job.worker_pid.context("worker pid missing")?;
    let marker = WorkerMarker {
        pid,
        started: process_start_time(pid).context("cannot read worker start time")?,
    };
    write_json_atomic(&worker_file(root, &job.id), &marker)
}

fn write_early_process_marker(root: &Path, id: &str) -> Result<()> {
    let pid = std::process::id();
    let marker = WorkerMarker {
        pid,
        started: process_start_time(pid).context("cannot read worker start time")?,
    };
    write_json_atomic(&worker_file(root, id), &marker)
}

#[cfg(windows)]
pub(crate) fn process_start_time(pid: u32) -> Option<u64> {
    #[link(name = "Kernel32")]
    unsafe extern "system" {
        fn OpenProcess(access: u32, inherit: i32, pid: u32) -> *mut std::ffi::c_void;
        fn GetProcessTimes(
            process: *mut std::ffi::c_void,
            creation: *mut FileTime,
            exit: *mut FileTime,
            kernel: *mut FileTime,
            user: *mut FileTime,
        ) -> i32;
        fn GetExitCodeProcess(process: *mut std::ffi::c_void, code: *mut u32) -> i32;
        fn CloseHandle(handle: *mut std::ffi::c_void) -> i32;
    }
    #[repr(C)]
    #[derive(Default, Copy, Clone)]
    struct FileTime {
        low: u32,
        high: u32,
    }
    const PROCESS_QUERY_LIMITED_INFORMATION: u32 = 0x1000;
    const STILL_ACTIVE: u32 = 259;
    let handle = unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid) };
    if handle.is_null() {
        return None;
    }
    let mut creation = FileTime::default();
    let mut exit = FileTime::default();
    let mut kernel = FileTime::default();
    let mut user = FileTime::default();
    let ok = unsafe { GetProcessTimes(handle, &mut creation, &mut exit, &mut kernel, &mut user) };
    let mut code = 0;
    let active = unsafe { GetExitCodeProcess(handle, &mut code) } != 0 && code == STILL_ACTIVE;
    unsafe { CloseHandle(handle) };
    (ok != 0 && active).then_some(((creation.high as u64) << 32) | creation.low as u64)
}

#[cfg(not(windows))]
pub(crate) fn process_start_time(pid: u32) -> Option<u64> {
    let stat = fs::read_to_string(format!("/proc/{pid}/stat")).ok()?;
    stat.rsplit_once(") ")
        .and_then(|(_, fields)| fields.split_whitespace().nth(19))?
        .parse()
        .ok()
}

fn find_string(value: &Value, key: &str) -> Option<String> {
    value
        .as_object()
        .and_then(|object| object.get(key))
        .and_then(Value::as_str)
        .map(str::to_string)
        .or_else(|| {
            value
                .as_object()
                .and_then(|object| object.values().find_map(|v| find_string(v, key)))
        })
}

fn update_job_progress(root: &Path, job: &mut Job, message: String) -> Result<()> {
    if job.progress.message == message {
        return Ok(());
    }
    job.progress.message = message;
    save_job(root, job)?;
    eprintln!("{}", progress_line(job));
    Ok(())
}

fn execute_job(root: &Path, job: &Job) -> Result<Value> {
    match job.kind {
        JobKind::Db | JobKind::Build => execute_lazy_job(root, job),
        JobKind::Index => execute_index_job(root, job),
        JobKind::Mirror => execute_mirror_job(root, job),
    }
}

/// The database clangd indexes for a job and the folder it starts in: the pattern's database in
/// the repository, or — when the repository needs the mirror — the mirror's database of the
/// pattern (mixenc writes it for a pattern the editor does not read) and the mirror's folder.
fn index_reading_place(
    root: &Path,
    job: &Job,
    target: &ResolvedTarget,
) -> Result<(PathBuf, PathBuf)> {
    let settings = crate::storage::resolve_setting(root, &job.repo)?;
    let status = crate::status::repo_status_now(root, &settings)?;
    let mirror_needed = status.mirror.as_ref().is_some_and(|mirror| mirror.needed);
    if !mirror_needed {
        return Ok((target.database.clone(), PathBuf::from(&job.repo_path)));
    }
    let active = status
        .units
        .iter()
        .filter(|unit| unit.path.replace('\\', "/") == job.unit.replace('\\', "/"))
        .flat_map(|unit| &unit.patterns)
        .any(|pattern| pattern.profile == job.profile && pattern.active);
    let analysis_target = crate::mcp::Target {
        settings,
        unit: job.unit.clone(),
        profile: job.profile.clone(),
        active,
        database: Some(target.database.clone()),
        indexed: false,
        mirror_needed,
    };
    // Not mirrored yet: mirror first (indexing the originals would misread them).
    let (folder, workdir) = match crate::analysis::reading_place(root, &analysis_target) {
        Ok(place) => place,
        Err(first) => {
            append_log(
                root,
                &job.id,
                &format!(
                    "the repository needs the mirror and has none to index ({first:#}): mirroring first\n"
                ),
            )?;
            update_job_progress(root, &mut job.clone(), "mirroring first".to_string())?;
            execute_mirror_job(root, job).context("mirroring before the index failed")?;
            crate::analysis::reading_place(root, &analysis_target)
                .context("the mirror has no database of this pattern")?
        }
    };
    // The editor's pattern: the mirror's database follows the pattern's only when mirrored again.
    let modified = |path: &Path| {
        fs::metadata(path)
            .and_then(|metadata| metadata.modified())
            .ok()
    };
    let mirror_database = folder.join("compile_commands.json");
    if modified(&target.database) > modified(&mirror_database) {
        append_log(
            root,
            &job.id,
            "the pattern's database changed after the mirror's: mirroring first\n",
        )?;
        update_job_progress(root, &mut job.clone(), "mirroring first".to_string())?;
        execute_mirror_job(root, job).context("mirroring before the index failed")?;
        let (folder, workdir) = crate::analysis::reading_place(root, &analysis_target)?;
        return Ok((folder.join("compile_commands.json"), workdir));
    }
    Ok((mirror_database, workdir))
}

fn execute_index_job(root: &Path, job: &Job) -> Result<Value> {
    let target = resolve_target(root, &job.repo, &job.unit, &job.profile)?;
    if !target.database_exists || target.database_entries == 0 {
        bail!("the pattern has no compilation database (the database job failed or was cancelled)");
    }
    // Where clangd reads the pattern: for a repository that needs the mirror, the mirror's
    // database of the pattern and the mirror's folder (12-07: the job gave clangd the originals,
    // so the index was of files clangd misreads and was not where the editor's clangd reads).
    let (database, workdir) = index_reading_place(root, job, &target)?;
    let database_modified_ns = system_time_ns(fs::metadata(&database)?.modified()?);
    let source_database_modified_ns = (database != target.database)
        .then(|| fs::metadata(&target.database).and_then(|metadata| metadata.modified()))
        .transpose()?
        .map(system_time_ns);
    let database_folder = database.parent().context("database has no parent")?;
    let clangd = find_clangd(root)?
        .context("clangd was not found; configure settings.clangd or REPOPROBE_CLANGD")?;
    prepare_index_cache(database_folder, job.rebuild)?;
    append_log(
        root,
        &job.id,
        &format!(
            "index ({}) {} in {}\n",
            if job.rebuild {
                "rebuild"
            } else {
                "incremental"
            },
            display_path(&database),
            display_path(&workdir)
        ),
    )?;
    // Until this job succeeds the index is not this database's: a cancelled or failed run leaves
    // partial shards that must read as stale, not as an index the editor's clangd built.
    let marker_path = database_folder.join(".cache/clangd/repoprobe-index.json");
    write_json_atomic(
        &marker_path,
        &IndexMarker {
            format_version: FORMAT_VERSION,
            database_modified_ns: 0,
            source_database_modified_ns: None,
            finished_at: String::new(),
            files: 0,
            clangd: IndexMarkerClangd {
                path: clangd.path.clone(),
                version: clangd.version.clone(),
            },
        },
    )?;
    let entries: Vec<Value> = read_json(&database).context("cannot read compile_commands.json")?;
    let source = entries
        .iter()
        .filter_map(|entry| {
            entry
                .get("file")
                .and_then(Value::as_str)
                .map(PathBuf::from)
                .map(|path| {
                    if path.is_absolute() {
                        path
                    } else {
                        entry
                            .get("directory")
                            .and_then(Value::as_str)
                            .map(PathBuf::from)
                            .unwrap_or_else(|| database_folder.to_path_buf())
                            .join(path)
                    }
                })
        })
        .find(|path| path.exists())
        .context("compile_commands.json has no existing source file")?;
    let mut command = command(&clangd.path);
    command
        .args([
            "--background-index",
            "--background-index-priority=normal",
            &format!("--compile-commands-dir={}", display_path(database_folder)),
            "--log=info",
            &format!(
                "-j={}",
                std::thread::available_parallelism()
                    .map(|n| n.get())
                    .unwrap_or(2)
                    .saturating_sub(1)
                    .max(1)
            ),
        ])
        .current_dir(&workdir)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    let started = Instant::now();
    let mut child = command.spawn().context("cannot start clangd")?;
    let child_job = ChildJob::new(&child)?;
    let mut stdin = child.stdin.take().context("clangd stdin unavailable")?;
    let stdout = child.stdout.take().context("clangd stdout unavailable")?;
    let stderr = child.stderr.take().context("clangd stderr unavailable")?;
    let (message_tx, message_rx) = mpsc::channel();
    thread::spawn(move || {
        let mut reader = BufReader::new(stdout);
        loop {
            match read_message(&mut reader) {
                Ok(message) => {
                    if message_tx.send(Ok(message)).is_err() {
                        break;
                    }
                }
                Err(error) => {
                    let _ = message_tx.send(Err(error));
                    break;
                }
            }
        }
    });
    let log_path = job_log(root, &job.id);
    thread::spawn(move || {
        let mut reader = BufReader::new(stderr);
        let mut line = String::new();
        let mut log = OpenOptions::new()
            .create(true)
            .append(true)
            .open(log_path)
            .ok();
        while reader.read_line_compat(&mut line).unwrap_or(0) > 0 {
            if let Some(log) = log.as_mut() {
                let _ = log.write_all(line.as_bytes());
            }
            line.clear();
        }
    });
    let root_uri = file_uri(&workdir);
    write_message(
        &mut stdin,
        &json!({
            "jsonrpc": "2.0", "id": 1, "method": "initialize",
            "params": {
                "processId": std::process::id(),
                "rootUri": root_uri,
                "capabilities": {"window": {"workDoneProgress": true}}
            }
        }),
    )?;
    let initialized_at = Instant::now();
    let mut opened = false;
    let mut opened_at = initialized_at;
    let mut shutdown_sent = false;
    let mut shutdown_at = None;
    let mut shutdown_expired = false;
    let mut progress = IndexProgress::default();
    let mut last_end = None;
    let mut last_write = Instant::now() - Duration::from_secs(1);
    let mut persistent_job = job.clone();
    let mut progress_dirty = false;
    let result = loop {
        if cancel_requested(root, &job.id) {
            child_job.terminate()?;
            break Err(anyhow!("cancelled"));
        }
        match message_rx.recv_timeout(Duration::from_millis(100)) {
            Ok(Ok(message)) => {
                if let Some(id) = message.get("id").cloned() {
                    if message.get("method").is_some() {
                        write_message(&mut stdin, &json!({"jsonrpc":"2.0","id":id,"result":null}))?;
                    } else if id == 1 {
                        write_message(
                            &mut stdin,
                            &json!({"jsonrpc":"2.0","method":"initialized","params":{}}),
                        )?;
                        let text = fs::read(&source)
                            .map(|bytes| String::from_utf8_lossy(&bytes).into_owned())
                            .unwrap_or_default();
                        write_message(
                            &mut stdin,
                            &json!({
                                "jsonrpc":"2.0","method":"textDocument/didOpen",
                                "params":{"textDocument":{
                                    "uri":file_uri(&source),"languageId":"cpp","version":1,"text":text
                                }}
                            }),
                        )?;
                        opened = true;
                        opened_at = Instant::now();
                    } else if id == 99 {
                        break Ok(());
                    }
                }
                if message.get("method").and_then(Value::as_str) == Some("$/progress") {
                    progress.apply(&message);
                    if let Some(kind) = progress.last_kind() {
                        if kind == "begin" {
                            last_end = None;
                        } else if kind == "end" {
                            last_end = Some(Instant::now());
                        }
                    }
                    let next = JobProgress {
                        percentage: progress.percentage,
                        done: progress.done,
                        total: progress.total,
                        message: progress.message.clone(),
                    };
                    progress_dirty |= next.percentage != persistent_job.progress.percentage
                        || next.message != persistent_job.progress.message;
                    persistent_job.progress = next;
                }
            }
            Ok(Err(error)) => break Err(error),
            Err(mpsc::RecvTimeoutError::Timeout) => {}
            Err(mpsc::RecvTimeoutError::Disconnected) => break Err(anyhow!("clangd output ended")),
        }
        if progress_dirty && last_write.elapsed() >= Duration::from_millis(500) {
            save_job(root, &persistent_job)?;
            last_write = Instant::now();
            progress_dirty = false;
            eprintln!("{}", progress_line(&persistent_job));
        }
        if opened
            && progress.action(opened_at.elapsed(), last_end.map(|time| time.elapsed()))
                == ProgressAction::Finished
        {
            if progress.timed_out() {
                break Err(anyhow!("clangd did not start indexing (see {})", job.log));
            }
            if !shutdown_sent {
                write_message(
                    &mut stdin,
                    &json!({"jsonrpc":"2.0","id":99,"method":"shutdown","params":null}),
                )?;
                shutdown_sent = true;
                shutdown_at = Some(Instant::now());
            }
            continue;
        }
        if !opened && initialized_at.elapsed() >= Duration::from_secs(120) {
            break Err(anyhow!(
                "clangd did not complete initialize (see {})",
                job.log
            ));
        }
        if shutdown_at.is_some_and(|at| at.elapsed() >= Duration::from_secs(10)) {
            shutdown_expired = true;
            break Ok(());
        }
    };
    if progress_dirty {
        let remaining = Duration::from_millis(500).saturating_sub(last_write.elapsed());
        thread::sleep(remaining);
        save_job(root, &persistent_job)?;
        eprintln!("{}", progress_line(&persistent_job));
    }
    if result.is_ok() {
        write_message(
            &mut stdin,
            &json!({"jsonrpc":"2.0","method":"exit","params":null}),
        )?;
    }
    drop(stdin);
    let deadline = Instant::now()
        + if shutdown_expired {
            Duration::ZERO
        } else {
            Duration::from_secs(10)
        };
    while child.try_wait()?.is_none() && Instant::now() < deadline {
        thread::sleep(Duration::from_millis(50));
    }
    if child.try_wait()?.is_none() {
        child_job.terminate()?;
        child.wait()?;
    }
    result?;
    let index_dir = database_folder.join(".cache/clangd/index");
    let files = if index_dir.exists() {
        walkdir::WalkDir::new(index_dir)
            .into_iter()
            .flatten()
            .filter(|entry| {
                entry.file_type().is_file()
                    && entry
                        .path()
                        .extension()
                        .and_then(|x| x.to_str())
                        .is_some_and(|ext| ext.eq_ignore_ascii_case("idx"))
            })
            .count()
    } else {
        0
    };
    if files == 0 {
        bail!(
            "clangd produced no background index shards (see {})",
            job.log
        );
    }
    let finished_at = now_rfc3339();
    write_json_atomic(
        &marker_path,
        &IndexMarker {
            format_version: FORMAT_VERSION,
            database_modified_ns,
            source_database_modified_ns,
            finished_at,
            files,
            clangd: IndexMarkerClangd {
                path: clangd.path.clone(),
                version: clangd.version.clone(),
            },
        },
    )?;
    Ok(json!({
        "files": files,
        "seconds": started.elapsed().as_secs_f64(),
        "clangd": {"path": clangd.path, "version": clangd.version}
    }))
}

trait ReadLineCompat: Read {
    fn read_line_compat(&mut self, line: &mut String) -> std::io::Result<usize>;
}

impl<T: std::io::BufRead> ReadLineCompat for T {
    fn read_line_compat(&mut self, line: &mut String) -> std::io::Result<usize> {
        self.read_line(line)
    }
}

fn file_uri(path: &Path) -> String {
    let value =
        display_path(&absolute(path).unwrap_or_else(|_| path.to_path_buf())).replace('\\', "/");
    let mut encoded = if value.starts_with("//") {
        String::from("file:")
    } else {
        String::from("file:///")
    };
    for byte in value.bytes() {
        if byte.is_ascii_alphanumeric() || matches!(byte, b'/' | b':' | b'-' | b'.' | b'_') {
            encoded.push(byte as char);
        } else {
            encoded.push('%');
            encoded.push_str(&format!("{byte:02X}"));
        }
    }
    encoded
}

#[derive(Default, serde::Serialize, serde::Deserialize)]
struct ClangdCache {
    entries: std::collections::BTreeMap<String, CachedClangdVersion>,
}

#[derive(Clone, serde::Serialize, serde::Deserialize)]
struct CachedClangdVersion {
    modified_ns: u128,
    path: String,
    version: String,
    found_by: String,
}

pub fn find_clangd(root: &Path) -> Result<Option<ClangdPart>> {
    let settings = global_settings(root)?;
    let candidates = ordered_clangd_candidates(
        settings.clangd.map(PathBuf::from),
        std::env::var_os("REPOPROBE_CLANGD").map(PathBuf::from),
        which("clangd").ok(),
        mason_candidates()
            .into_iter()
            .map(|(path, _)| path)
            .collect(),
        vscode_candidates()
            .into_iter()
            .map(|(path, _)| path)
            .collect(),
        visual_studio_clangd(),
    );
    let cache_path = root.join("run/clangd-version.json");
    let mut cache: ClangdCache = if cache_path.exists() {
        read_json(&cache_path).unwrap_or_default()
    } else {
        ClangdCache::default()
    };
    let Some((path, found_by)) = candidates
        .into_iter()
        .find(|(path, _)| path.is_file() || which(path.to_string_lossy().as_ref()).is_ok())
    else {
        return Ok(None);
    };
    let path = if path.is_file() {
        path
    } else {
        which(path.to_string_lossy().as_ref())?
    };
    let display = display_path(&absolute(&path)?);
    let modified = fs::metadata(&path)?
        .modified()
        .map(system_time_ns)
        .unwrap_or_default();
    let cached = cache
        .entries
        .get(&display)
        .filter(|entry| entry.modified_ns == modified);
    let version = if let Some(cached) = cached {
        cached.version.clone()
    } else {
        let output = command(&path).arg("--version").output()?;
        String::from_utf8_lossy(&output.stdout)
            .lines()
            .next()
            .unwrap_or("unknown")
            .trim()
            .to_string()
    };
    cache.entries.insert(
        display.clone(),
        CachedClangdVersion {
            modified_ns: modified,
            path: display.clone(),
            version: version.clone(),
            found_by: found_by.to_string(),
        },
    );
    write_json_atomic_if_changed(&cache_path, &cache)?;
    Ok(Some(ClangdPart {
        path: display,
        version,
        found_by: found_by.to_string(),
    }))
}

fn ordered_clangd_candidates(
    setting: Option<PathBuf>,
    environment: Option<PathBuf>,
    path: Option<PathBuf>,
    mason: Vec<PathBuf>,
    vscode: Vec<PathBuf>,
    visual_studio: Option<PathBuf>,
) -> Vec<(PathBuf, &'static str)> {
    let mut candidates = Vec::new();
    candidates.extend(setting.map(|path| (path, "settings")));
    candidates.extend(environment.map(|path| (path, "environment")));
    candidates.extend(path.map(|path| (path, "path")));
    candidates.extend(mason.into_iter().map(|path| (path, "mason")));
    candidates.extend(vscode.into_iter().map(|path| (path, "vscode")));
    candidates.extend(visual_studio.map(|path| (path, "visual_studio")));
    candidates
}

fn which(command: &str) -> Result<PathBuf> {
    let direct = PathBuf::from(command);
    if direct.components().count() > 1 {
        return if direct.is_file() {
            Ok(direct)
        } else {
            bail!("not found: {command}")
        };
    }

    #[cfg(windows)]
    let names = [format!("{command}.exe"), command.to_string()];
    #[cfg(not(windows))]
    let names = [command.to_string()];
    std::env::var_os("PATH")
        .into_iter()
        .flat_map(|paths| std::env::split_paths(&paths).collect::<Vec<_>>())
        .flat_map(|folder| names.iter().map(move |name| folder.join(name)))
        .find(|path| path.is_file())
        .ok_or_else(|| anyhow!("not found: {command}"))
}

fn newest_exe(root: &Path, relative: &[&str]) -> Option<PathBuf> {
    let mut best: Option<(SystemTime, PathBuf)> = None;
    let mut paths = vec![root.to_path_buf()];
    for directory in relative {
        let mut next = Vec::new();
        for base in paths {
            if *directory == "*" {
                if let Ok(entries) = fs::read_dir(base) {
                    next.extend(entries.flatten().filter_map(|entry| {
                        entry
                            .file_type()
                            .ok()
                            .filter(|kind| kind.is_dir())
                            .map(|_| entry.path())
                    }));
                }
            } else {
                next.push(base.join(directory));
            }
        }
        paths = next;
    }
    for path in paths {
        if path.is_file() {
            let modified = fs::metadata(&path)
                .and_then(|meta| meta.modified())
                .unwrap_or(UNIX_EPOCH);
            if best.as_ref().is_none_or(|(old, _)| modified > *old) {
                best = Some((modified, path));
            }
        }
    }
    best.map(|(_, path)| path)
}

fn mason_candidates() -> Vec<(PathBuf, &'static str)> {
    std::env::var_os("LOCALAPPDATA")
        .and_then(|root| {
            newest_exe(
                Path::new(&root),
                &[
                    "nvim-data",
                    "mason",
                    "packages",
                    "clangd",
                    "*",
                    "bin",
                    "clangd.exe",
                ],
            )
        })
        .into_iter()
        .map(|path| (path, "mason"))
        .collect()
}

/// The clangd the user's VS Code settings name (`clangd.path`), unless it is the mixenc entry.
fn vscode_setting_clangd() -> Option<PathBuf> {
    let file = PathBuf::from(std::env::var_os("APPDATA")?).join("Code/User/settings.json");
    let text = fs::read_to_string(file).ok()?;
    let parsed = jsonc_parser::parse_to_ast(
        &text,
        &jsonc_parser::CollectOptions::default(),
        &jsonc_parser::ParseOptions::default(),
    )
    .ok()?;
    let settings: Value = parsed.value?.into();
    let mut value = settings.get("clangd.path")?.as_str()?.to_string();
    if let Some(home) = std::env::var_os("USERPROFILE") {
        value = value.replace("${userHome}", &home.to_string_lossy());
    }
    while let Some(start) = value.find("${env:") {
        let end = value[start..].find('}')? + start;
        let name = &value[start + 6..end];
        let replacement = std::env::var(name).unwrap_or_default();
        value.replace_range(start..=end, &replacement);
    }
    let path = PathBuf::from(value);
    let mixenc = path
        .file_stem()
        .and_then(|stem| stem.to_str())
        .is_some_and(|stem| stem.eq_ignore_ascii_case("mixenc"));
    (!mixenc && path.is_file()).then_some(path)
}

fn vscode_candidates() -> Vec<(PathBuf, &'static str)> {
    let setting = vscode_setting_clangd().map(|path| (path, "vscode"));
    let downloaded = std::env::var_os("APPDATA")
        .and_then(|root| {
            newest_exe(
                Path::new(&root),
                &[
                    "Code",
                    "User",
                    "globalStorage",
                    "llvm-vs-code-extensions.vscode-clangd",
                    "install",
                    "*",
                    "*",
                    "bin",
                    "clangd.exe",
                ],
            )
        })
        .map(|path| (path, "vscode"));
    setting.into_iter().chain(downloaded).collect()
}

fn visual_studio_clangd() -> Option<PathBuf> {
    let installation = which("vswhere").ok()?;
    let output = command(installation)
        .args(["-latest", "-products", "*", "-property", "installationPath"])
        .output()
        .ok()?;
    let path = String::from_utf8_lossy(&output.stdout).trim().to_string();
    (!path.is_empty())
        .then(|| PathBuf::from(&path).join("VC/Tools/Llvm/x64/bin/clangd.exe"))
        .filter(|path| path.is_file())
}

fn system_time_ns(time: SystemTime) -> u128 {
    time.duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_nanos()
}

fn execute_mirror_job(root: &Path, job: &Job) -> Result<Value> {
    let repo = Path::new(&job.repo_path);
    let (config, _) = crate::mirror::create_mixenc_config(root, &job.repo, repo)?;
    let executable = crate::mirror::mixenc_executable();
    let lazymsbuild = lazymsbuild_executable();
    let mut register = command(&executable);
    register
        .arg("register")
        .arg(&config)
        .env("MIXENC_LAZYMSBUILD", &lazymsbuild)
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    let register_output = run_child(root, job, &mut register, false)?;
    append_log(root, &job.id, &String::from_utf8_lossy(&register_output.1))?;
    append_log(root, &job.id, &String::from_utf8_lossy(&register_output.2))?;
    if !register_output.0.success() {
        bail!(
            "mixenc register failed: {}",
            String::from_utf8_lossy(&register_output.2).trim()
        );
    }
    let mut sync = command(&executable);
    sync.arg("--config")
        .arg(&config)
        .arg("--json")
        .arg("sync")
        .env("MIXENC_LAZYMSBUILD", &lazymsbuild)
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    if job.rebuild {
        sync.arg("--rebuild");
    }
    let (status, stdout, stderr) = run_child(root, job, &mut sync, false)?;
    append_log(root, &job.id, &String::from_utf8_lossy(&stdout))?;
    append_log(root, &job.id, &String::from_utf8_lossy(&stderr))?;
    let exit_code = status.code().unwrap_or(2);
    let json: Value = serde_json::from_slice(&stdout).unwrap_or_else(|_| json!({}));
    let problem_counts = mixenc_problem_counts(&json);
    let files = mixenc_sync_number(&json, "files");
    let mut result = json!({
        "exit_code": exit_code,
        "written": mixenc_sync_number(&json, "written"),
        "removed": mixenc_sync_number(&json, "removed"),
        "repaired": mixenc_sync_number(&json, "repaired"),
        "files": files,
        "mirrored": files.saturating_sub(problem_counts.0),
        "failed": problem_counts.1,
        "undecided": problem_counts.2,
        "skipped": problem_counts.3
    });
    if !matches!(exit_code, 0 | 1) {
        let stderr_text = String::from_utf8_lossy(&stderr);
        let error = json
            .get("error")
            .and_then(Value::as_str)
            .or_else(|| stderr_text.lines().find(|line| !line.trim().is_empty()))
            .unwrap_or("mixenc sync failed");
        result["error"] = Value::String(error.to_string());
        let mut failed = job.clone();
        failed.result = Some(result);
        failed.error = Some(error.to_string());
        save_job(root, &failed)?;
        bail!("{error}");
    }
    Ok(result)
}

fn mixenc_sync_number(value: &Value, key: &str) -> u64 {
    match value {
        Value::Object(object) => {
            object.get(key).and_then(Value::as_u64).unwrap_or(0)
                + object
                    .values()
                    .map(|child| mixenc_sync_number(child, key))
                    .sum::<u64>()
        }
        Value::Array(items) => items.iter().map(|item| mixenc_sync_number(item, key)).sum(),
        _ => 0,
    }
}

fn mixenc_problem_counts(value: &Value) -> (u64, u64, u64, u64) {
    fn visit(
        value: &Value,
        total: &mut u64,
        failed: &mut u64,
        undecided: &mut u64,
        skipped: &mut u64,
    ) {
        if let Some(kind) = value
            .get("problem")
            .and_then(|value| value.get("kind"))
            .and_then(Value::as_str)
        {
            *total += 1;
            match kind {
                "undecided" => *undecided += 1,
                "skipped" => *skipped += 1,
                _ => *failed += 1,
            }
        }
        match value {
            Value::Array(items) => items
                .iter()
                .for_each(|item| visit(item, total, failed, undecided, skipped)),
            Value::Object(object) => object
                .values()
                .for_each(|item| visit(item, total, failed, undecided, skipped)),
            _ => {}
        }
    }
    let (mut total, mut failed, mut undecided, mut skipped) = (0, 0, 0, 0);
    visit(value, &mut total, &mut failed, &mut undecided, &mut skipped);
    (total, failed, undecided, skipped)
}

fn execute_lazy_job(root: &Path, job: &Job) -> Result<Value> {
    let job = job.clone();
    let executable = lazymsbuild_executable();
    let operation = match job.kind {
        JobKind::Db => "sync",
        JobKind::Build => "build",
        JobKind::Index | JobKind::Mirror => unreachable!(),
    };
    let operation_name = match job.kind {
        JobKind::Db => "database",
        JobKind::Build => "build",
        JobKind::Index | JobKind::Mirror => unreachable!(),
    };
    let mut command = command(executable);
    command
        .arg("-C")
        .arg(&job.repo_path)
        .arg("--solution")
        .arg(Path::new(&job.repo_path).join(job.unit.replace('/', "\\")))
        .arg("--json")
        .arg(operation)
        .arg("--profile")
        .arg(&job.profile)
        .arg("--keep-active");
    if job.rebuild {
        command.arg("--rebuild");
    }

    command.stdout(Stdio::piped()).stderr(Stdio::piped());
    let (status, stdout, stderr) = run_child(root, &job, &mut command, true)?;
    append_log(root, &job.id, &String::from_utf8_lossy(&stdout))?;
    append_log(root, &job.id, &String::from_utf8_lossy(&stderr))?;
    // The run wrote the job (its live log, its progress): what is saved below builds on that.
    let mut job = read_job(root, &job.id).unwrap_or(job);
    let json: Value = serde_json::from_slice(&stdout)
        .or_else(|_| json_from_embedded(&stdout))
        .unwrap_or_else(|_| json!({}));
    let state = find_string(&json, "state");
    let failed = state
        .as_deref()
        .map(|state| state != "succeeded")
        .unwrap_or(!status.success());
    let notes: Vec<Value> = json
        .get("notes")
        .and_then(Value::as_array)
        .map(|values| values.iter().take(5).cloned().collect())
        .unwrap_or_default();
    let result = json!({
        "state": state,
        "exit_code": status.code(),
        "errors": find_number(&json, "errors").unwrap_or(0),
        "warnings": find_number(&json, "warnings").unwrap_or(0),
        "entries": find_number(&json, "entries"),
        "notes": notes,
        "log": find_string(&json, "log"),
        "published": find_value(&json, "published").cloned().unwrap_or(Value::Null),
        "publish_error": find_string(&json, "publish_error")
    });
    if failed {
        job.result = Some(result);
        let errors = json.get("errors").and_then(Value::as_u64).unwrap_or(0);
        let message = if status.code() == Some(2) {
            "lazymsbuild is too old for --keep-active (needs the version after 6398eb9)".to_string()
        } else if let Some(message) = json
            .get("message")
            .and_then(Value::as_str)
            .filter(|message| !message.trim().is_empty())
        {
            message
                .lines()
                .next()
                .unwrap_or_default()
                .trim()
                .to_string()
        } else if let Some(diagnostic) = json
            .get("diagnostics")
            .and_then(Value::as_array)
            .and_then(|items| items.first())
            .and_then(|item| item.get("text").or_else(|| item.get("message")))
            .and_then(Value::as_str)
        {
            format!(
                "{} failed: {errors} errors: {}",
                operation_name,
                diagnostic.lines().next().unwrap_or_default().trim()
            )
        } else if let Some(line) = String::from_utf8_lossy(&stderr)
            .lines()
            .find(|line| !line.trim().is_empty())
        {
            line.trim().to_string()
        } else {
            format!("{} failed: {errors} errors", operation_name)
        };
        job.error = Some(message.clone());
        save_job(root, &job)?;
        bail!("{message}");
    }
    update_job_progress(root, &mut job, "complete".to_string())?;
    Ok(result)
}

fn find_value<'a>(value: &'a Value, key: &str) -> Option<&'a Value> {
    value.as_object().and_then(|object| {
        object
            .get(key)
            .or_else(|| object.values().find_map(|child| find_value(child, key)))
    })
}

fn find_number(value: &Value, key: &str) -> Option<u64> {
    value.get(key).and_then(Value::as_u64).or_else(|| {
        value
            .as_object()
            .and_then(|object| object.values().find_map(|v| find_number(v, key)))
    })
}

fn json_from_embedded(bytes: &[u8]) -> Result<Value> {
    let text = String::from_utf8_lossy(bytes);
    for (index, character) in text.char_indices() {
        if character == '{'
            && let Ok(value) = serde_json::from_str(&text[index..])
        {
            return Ok(value);
        }
    }
    bail!("no JSON object")
}

fn run_child(
    root: &Path,
    job: &Job,
    command: &mut Command,
    lazy_progress: bool,
) -> Result<(ExitStatus, Vec<u8>, Vec<u8>)> {
    let lazy_paths = lazy_progress
        .then(|| lazy_status_paths(&job.repo_path))
        .flatten();
    let mut child = command.spawn().context("cannot start child process")?;
    let job_object = ChildJob::new(&child)?;
    let stdout = child.stdout.take().unwrap();
    let stderr = child.stderr.take().unwrap();
    let (tx, rx) = mpsc::channel();
    thread::spawn(move || {
        let mut out = Vec::new();
        let mut reader = stdout;
        let _ = reader.read_to_end(&mut out);
        let _ = tx.send((false, out));
    });
    let tx = mpsc::channel();
    let stderr_tx = tx.0;
    let stderr_rx = tx.1;
    thread::spawn(move || {
        let mut out = Vec::new();
        let mut reader = stderr;
        let _ = reader.read_to_end(&mut out);
        let _ = stderr_tx.send(out);
    });
    let mut progress_at = Instant::now() - Duration::from_secs(2);
    // Until the run's log is found, look for it often (a screen follows it from then on); then
    // every 2 seconds for the progress line.
    let mut live_log_found = false;
    let mut outputs = [None, None];
    loop {
        if cancel_requested(root, &job.id) {
            job_object.terminate()?;
            let _ = child.wait();
            bail!("cancelled");
        }
        let every = if live_log_found {
            Duration::from_secs(2)
        } else {
            Duration::from_millis(250)
        };
        if lazy_progress && progress_at.elapsed() >= every {
            progress_at = Instant::now();
            if let Some(log) = lazy_paths
                .as_ref()
                .and_then(|paths| lazy_run_log(paths, child.id()))
            {
                live_log_found = true;
                let mut refreshed = read_job(root, &job.id)?;
                let shown = display_path(&log);
                if refreshed.live_log.as_deref() != Some(shown.as_str()) {
                    refreshed.live_log = Some(shown);
                    save_job(root, &refreshed)?;
                }
                if let Some(line) = last_log_line(&log) {
                    update_job_progress(root, &mut refreshed, line)?;
                }
            }
        }
        if let Ok(status) = child.try_wait()
            && let Some(status) = status
        {
            outputs[0] = rx.recv().ok().map(|(_, bytes)| bytes);
            outputs[1] = stderr_rx.recv().ok();
            return Ok((
                status,
                outputs[0].take().unwrap_or_default(),
                outputs[1].take().unwrap_or_default(),
            ));
        }
        thread::sleep(Duration::from_millis(100));
    }
}

fn lazy_status_paths(repo: &str) -> Option<(PathBuf, PathBuf)> {
    let output = command(lazymsbuild_executable())
        .arg("-C")
        .arg(repo)
        .arg("--json")
        .arg("path")
        .output()
        .ok()?;
    if !output.status.success() {
        return None;
    }
    let value: Value = serde_json::from_slice(&output.stdout).ok()?;
    let state_dir = value
        .get("state")
        .and_then(Value::as_str)
        .map(PathBuf::from)?;
    let status_path = value
        .get("status")
        .and_then(Value::as_str)
        .map(PathBuf::from)
        .unwrap_or_else(|| state_dir.join("status.json"));
    Some((state_dir, status_path))
}

/// The log of the lazymsbuild run with process id `pid`; `status.json` still names the previous
/// run's log until that run starts writing.
fn lazy_run_log(paths: &(PathBuf, PathBuf), pid: u32) -> Option<PathBuf> {
    let (state_dir, status_path) = paths;
    let status: Value = read_json(status_path).ok()?;
    if status.get("pid").and_then(Value::as_u64) != Some(u64::from(pid)) {
        return None;
    }
    status
        .get("log")
        .and_then(Value::as_str)
        .map(PathBuf::from)
        .map(|log| {
            if log.is_absolute() {
                log
            } else {
                state_dir.join(log)
            }
        })
}

/// The last non-empty line of a log that may be in the middle of being written.
fn last_log_line(log: &Path) -> Option<String> {
    String::from_utf8_lossy(&fs::read(log).ok()?)
        .lines()
        .rev()
        .find(|line| !line.trim().is_empty())
        .map(str::to_string)
}

struct ChildJob {
    #[cfg(windows)]
    handle: *mut std::ffi::c_void,
}

#[cfg(windows)]
impl ChildJob {
    fn new(child: &Child) -> Result<Self> {
        use std::os::windows::io::AsRawHandle;
        #[link(name = "Kernel32")]
        unsafe extern "system" {
            fn CreateJobObjectW(
                attributes: *const std::ffi::c_void,
                name: *const u16,
            ) -> *mut std::ffi::c_void;
            fn SetInformationJobObject(
                handle: *mut std::ffi::c_void,
                class: i32,
                info: *const std::ffi::c_void,
                len: u32,
            ) -> i32;
            fn AssignProcessToJobObject(
                handle: *mut std::ffi::c_void,
                process: *mut std::ffi::c_void,
            ) -> i32;
            fn CloseHandle(handle: *mut std::ffi::c_void) -> i32;
        }

        #[repr(C)]
        #[derive(Default)]
        struct IoCounters {
            read: u64,
            write: u64,
            other: u64,
            transfer: u64,
            read2: u64,
            write2: u64,
        }
        #[repr(C)]
        #[derive(Default)]
        struct Basic {
            per_process_time: u64,
            per_job_time: u64,
            limit_flags: u32,
            pad: u32,
            min_working: usize,
            max_working: usize,
            active: u32,
            pad2: u32,
            affinity: usize,
            priority: u32,
            scheduling: u32,
        }
        #[repr(C)]
        #[derive(Default)]
        struct Extended {
            basic: Basic,
            io: IoCounters,
            process_memory: usize,
            job_memory: usize,
            peak_process: usize,
            peak_job: usize,
        }
        let handle = unsafe { CreateJobObjectW(std::ptr::null(), std::ptr::null()) };
        if handle.is_null() {
            bail!(
                "cannot create Windows job object: {}",
                std::io::Error::last_os_error()
            );
        }
        let mut info = Extended::default();
        info.basic.limit_flags = 0x2000;
        if unsafe {
            SetInformationJobObject(
                handle,
                9,
                &info as *const _ as *const _,
                std::mem::size_of::<Extended>() as u32,
            )
        } == 0
            || unsafe { AssignProcessToJobObject(handle, child.as_raw_handle()) } == 0
        {
            unsafe { CloseHandle(handle) };
            bail!(
                "cannot configure Windows job object: {}",
                std::io::Error::last_os_error()
            );
        }
        Ok(Self { handle })
    }

    fn terminate(&self) -> Result<()> {
        #[link(name = "Kernel32")]
        unsafe extern "system" {
            fn TerminateJobObject(handle: *mut std::ffi::c_void, code: u32) -> i32;
        }
        if unsafe { TerminateJobObject(self.handle, 1) } == 0 {
            bail!(
                "cannot terminate child process tree: {}",
                std::io::Error::last_os_error()
            );
        }
        Ok(())
    }

    #[cfg(test)]
    fn limit_flags(&self) -> Result<u32> {
        #[link(name = "Kernel32")]
        unsafe extern "system" {
            fn QueryInformationJobObject(
                handle: *mut std::ffi::c_void,
                class: i32,
                info: *mut std::ffi::c_void,
                len: u32,
                returned: *mut u32,
            ) -> i32;
        }
        #[repr(C)]
        #[derive(Default)]
        struct IoCounters {
            counters: [u64; 6],
        }
        #[repr(C)]
        #[derive(Default)]
        struct Basic {
            per_process_time: u64,
            per_job_time: u64,
            limit_flags: u32,
            pad: u32,
            min_working: usize,
            max_working: usize,
            active: u32,
            pad2: u32,
            affinity: usize,
            priority: u32,
            scheduling: u32,
        }
        #[repr(C)]
        #[derive(Default)]
        struct Extended {
            basic: Basic,
            io: IoCounters,
            process_memory: usize,
            job_memory: usize,
            peak_process: usize,
            peak_job: usize,
        }
        let mut info = Extended::default();
        if unsafe {
            QueryInformationJobObject(
                self.handle,
                9,
                &mut info as *mut _ as *mut _,
                std::mem::size_of::<Extended>() as u32,
                std::ptr::null_mut(),
            )
        } == 0
        {
            bail!(
                "cannot query Windows job object: {}",
                std::io::Error::last_os_error()
            );
        }
        Ok(info.basic.limit_flags)
    }
}

#[cfg(windows)]
impl Drop for ChildJob {
    fn drop(&mut self) {
        #[link(name = "Kernel32")]
        unsafe extern "system" {
            fn CloseHandle(handle: *mut std::ffi::c_void) -> i32;
        }
        unsafe { CloseHandle(self.handle) };
    }
}

#[cfg(not(windows))]
impl ChildJob {
    fn new(_child: &Child) -> Result<Self> {
        Ok(Self {})
    }
    fn terminate(&self) -> Result<()> {
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::tempdir;

    fn root() -> (tempfile::TempDir, PathBuf) {
        let temp = tempdir().unwrap();
        let root = temp.path().join("root");
        fs::create_dir_all(root.join("run/jobs")).unwrap();
        (temp, root)
    }

    fn target(repo: &str) -> ResolvedTarget {
        ResolvedTarget {
            repo: repo.to_string(),
            repo_path: format!(r"C:\src\{repo}"),
            unit: "Demo.sln".to_string(),
            unit_abs: format!(r"C:\src\{repo}\Demo.sln"),
            profile: "Debug|x64".to_string(),
            database: PathBuf::from(format!(r"C:\profiles\{repo}\compile_commands.json")),
            database_exists: false,
            database_entries: 0,
        }
    }

    #[test]
    fn rebuild_removes_only_the_patterns_index_and_incremental_keeps_shards() {
        let temp = tempdir().unwrap();
        let first = temp.path().join("pattern-a");
        let second = temp.path().join("pattern-b");
        let shard = Path::new(".cache/clangd/a.idx");
        fs::create_dir_all(first.join(".cache/clangd")).unwrap();
        fs::create_dir_all(second.join(".cache/clangd")).unwrap();
        fs::write(first.join(shard), b"a").unwrap();
        fs::write(second.join(shard), b"b").unwrap();

        prepare_index_cache(&first, false).unwrap();
        assert!(first.join(shard).is_file());
        prepare_index_cache(&first, true).unwrap();
        assert!(!first.join(".cache/clangd").exists());
        assert!(second.join(shard).is_file());
    }

    #[test]
    fn queues_fifo_per_repo_and_parallel_across_repos() {
        let (_temp, root) = root();
        let first = queue_resolved(&root, JobKindArg::Db, target("one"), false)
            .unwrap()
            .0;
        thread::sleep(Duration::from_millis(2));
        let second = queue_resolved(&root, JobKindArg::Build, target("one"), false)
            .unwrap()
            .0;
        let other = queue_resolved(&root, JobKindArg::Db, target("two"), false)
            .unwrap()
            .0;
        assert!(is_first_for_repo(&root, &first).unwrap());
        assert!(!is_first_for_repo(&root, &second).unwrap());
        assert!(is_first_for_repo(&root, &other).unwrap());
    }

    #[test]
    fn reuses_an_identical_queued_job() {
        let (_temp, root) = root();
        let (first, first_created) =
            queue_resolved(&root, JobKindArg::Build, target("one"), true).unwrap();
        let (second, second_created) =
            queue_resolved(&root, JobKindArg::Build, target("one"), true).unwrap();
        assert!(first_created);
        assert!(!second_created);
        assert_eq!(first.id, second.id);
        assert_eq!(load_jobs(&root, true).unwrap().len(), 1);
    }

    #[test]
    fn recognizes_a_pending_database_for_an_index() {
        let (_temp, root) = root();
        let target = target("one");
        queue_resolved(&root, JobKindArg::Db, target.clone(), false).unwrap();
        assert!(database_job_pending(&root, &target).unwrap());
        let unrelated = ResolvedTarget {
            profile: "Release|x64".to_string(),
            ..target
        };
        assert!(!database_job_pending(&root, &unrelated).unwrap());
    }

    #[test]
    fn cancels_a_queued_job_at_once() {
        let (_temp, root) = root();
        let queued = queue_resolved(&root, JobKindArg::Db, target("one"), false)
            .unwrap()
            .0;
        let cancelled = cancel(&root, &queued.id).unwrap();
        assert_eq!(cancelled.state, JobState::Cancelled);
        assert!(cancel_file(&root, &queued.id).exists());
        assert!(cancelled.finished_at.is_some());
    }

    #[test]
    fn reports_a_missing_or_reused_worker_as_failed() {
        let (_temp, root) = root();
        let mut job = queue_resolved(&root, JobKindArg::Db, target("one"), false)
            .unwrap()
            .0;
        job.state = JobState::Running;
        job.worker_pid = Some(4_000_000_000);
        save_job(&root, &job).unwrap();
        write_json_atomic(
            &worker_file(&root, &job.id),
            &WorkerMarker {
                pid: 4_000_000_000,
                started: 1,
            },
        )
        .unwrap();
        let mut jobs = vec![job];
        detect_stopped_workers(&root, &mut jobs).unwrap();
        assert_eq!(jobs[0].state, JobState::Failed);
        assert_eq!(jobs[0].error.as_deref(), Some("the worker stopped"));
    }

    #[test]
    fn reports_a_queued_worker_that_never_started() {
        let (_temp, root) = root();
        let mut job = queue_resolved(&root, JobKindArg::Db, target("one"), false)
            .unwrap()
            .0;
        job.created_at = "2000-01-01T00:00:00+00:00".to_string();
        save_job(&root, &job).unwrap();
        let mut jobs = vec![job];
        detect_stopped_workers(&root, &mut jobs).unwrap();
        assert_eq!(jobs[0].state, JobState::Failed);
        assert_eq!(jobs[0].error.as_deref(), Some("the worker did not start"));
    }

    #[test]
    fn dead_queued_worker_unblocks_the_next_job() {
        let (_temp, root) = root();
        let first = queue_resolved(&root, JobKindArg::Db, target("one"), false)
            .unwrap()
            .0;
        let second = queue_resolved(&root, JobKindArg::Build, target("one"), false)
            .unwrap()
            .0;
        write_json_atomic(
            &worker_file(&root, &first.id),
            &WorkerMarker {
                pid: 4_000_000_000,
                started: 1,
            },
        )
        .unwrap();
        let mut jobs = load_jobs(&root, true).unwrap();
        detect_stopped_workers(&root, &mut jobs).unwrap();
        assert_eq!(
            jobs.iter().find(|job| job.id == first.id).unwrap().state,
            JobState::Failed
        );
        assert!(is_first_for_repo(&root, &second).unwrap());
    }

    #[test]
    fn cleans_only_old_finished_job_artifacts() {
        let (_temp, root) = root();
        let mut old = queue_resolved(&root, JobKindArg::Db, target("one"), false)
            .unwrap()
            .0;
        old.state = JobState::Succeeded;
        old.finished_at = Some("2000-01-01T00:00:00+00:00".to_string());
        save_job(&root, &old).unwrap();
        fs::write(cancel_file(&root, &old.id), b"x").unwrap();
        let recent = queue_resolved(&root, JobKindArg::Build, target("one"), false)
            .unwrap()
            .0;
        cleanup_old_jobs(&root).unwrap();
        assert!(!job_file(&root, &old.id).exists());
        assert!(!job_log(&root, &old.id).exists());
        assert!(!cancel_file(&root, &old.id).exists());
        assert!(job_file(&root, &recent.id).exists());
    }

    #[test]
    fn clangd_candidates_follow_lookup_order() {
        let candidates = ordered_clangd_candidates(
            Some("setting".into()),
            Some("environment".into()),
            Some("path".into()),
            vec!["mason".into()],
            vec!["vscode".into()],
            Some("visual".into()),
        );
        assert_eq!(
            candidates
                .iter()
                .map(|(path, source)| (path.to_string_lossy().into_owned(), *source))
                .collect::<Vec<_>>(),
            vec![
                ("setting".to_string(), "settings"),
                ("environment".to_string(), "environment"),
                ("path".to_string(), "path"),
                ("mason".to_string(), "mason"),
                ("vscode".to_string(), "vscode"),
                ("visual".to_string(), "visual_studio"),
            ]
        );
    }

    #[test]
    #[cfg(windows)]
    fn child_job_sets_kill_on_close() {
        let mut child = command("powershell.exe")
            .args(["-NoProfile", "-Command", "Start-Sleep 30"])
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .unwrap();
        let job = ChildJob::new(&child).unwrap();
        assert_ne!(job.limit_flags().unwrap() & 0x2000, 0);
        job.terminate().unwrap();
        child.wait().unwrap();
    }

    #[test]
    #[cfg(windows)]
    fn killing_child_job_owner_kills_its_descendant() {
        if std::env::var_os("REPOPROBE_CHILD_JOB_OWNER").is_some() {
            let pid_file = PathBuf::from(std::env::var_os("REPOPROBE_CHILD_JOB_PID").unwrap());
            let script = "$child = Start-Process powershell.exe -ArgumentList \
                '-NoProfile','-Command','Start-Sleep 120' -PassThru; \
                $child.Id | Set-Content -Encoding ascii $env:REPOPROBE_CHILD_JOB_PID; \
                Start-Sleep 120";
            let mut child = command("powershell.exe")
                .args(["-NoProfile", "-Command", script])
                .env("REPOPROBE_CHILD_JOB_PID", &pid_file)
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .spawn()
                .unwrap();
            let _job = ChildJob::new(&child).unwrap();
            let _ = child.wait();
        }

        let temp = tempdir().unwrap();
        let pid_file = temp.path().join("descendant.pid");
        let mut owner = command(std::env::current_exe().unwrap())
            .args([
                "--exact",
                "jobs::tests::killing_child_job_owner_kills_its_descendant",
            ])
            .arg("--nocapture")
            .env("REPOPROBE_CHILD_JOB_OWNER", "1")
            .env("REPOPROBE_CHILD_JOB_PID", &pid_file)
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .unwrap();
        let deadline = Instant::now() + Duration::from_secs(10);
        while (!pid_file.exists()
            || fs::read_to_string(&pid_file)
                .ok()
                .is_none_or(|value| value.trim().is_empty()))
            && Instant::now() < deadline
        {
            thread::sleep(Duration::from_millis(50));
        }
        let descendant: u32 = fs::read_to_string(&pid_file)
            .expect("child PID file missing")
            .trim()
            .parse()
            .unwrap();
        owner.kill().unwrap();
        owner.wait().unwrap();
        let deadline = Instant::now() + Duration::from_secs(5);
        while process_start_time(descendant).is_some() && Instant::now() < deadline {
            thread::sleep(Duration::from_millis(50));
        }
        assert!(
            process_start_time(descendant).is_none(),
            "descendant PID {descendant} survived its ChildJob owner"
        );
    }

    #[test]
    #[cfg(windows)]
    fn file_uris_encode_windows_and_unc_paths() {
        assert_eq!(
            file_uri(Path::new(r"C:\src with space\日本語.cpp")),
            "file:///C:/src%20with%20space/%E6%97%A5%E6%9C%AC%E8%AA%9E.cpp"
        );
        assert_eq!(
            file_uri(Path::new(r"\\server\share\file.cpp")),
            "file://server/share/file.cpp"
        );
    }
}
