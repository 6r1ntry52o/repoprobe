//! A status that answers in bounded time (12-07: on a large repository, a status during a job or
//! the first status read every file again and did not answer for minutes).
//!
//! - A repository with a queued or running job shows its previous result: the job changes its
//!   files (an index job rewrites thousands of shards) until it ends, so reading it again each
//!   time only repeats work. The editor's pattern (▶) still comes from lazymsbuild now.
//! - The other repositories are read again, each in its own thread, for at most the wait. One
//!   not done by then shows its previous result (or an entry without units when it was never
//!   read); its reading goes on in the background and the next status has it.
//! - `repos\<ID>\cache\refresh.lock` (the reader's PID and start time) keeps two processes from
//!   reading the same repository at once: a status finding it held shows the previous result.

use crate::model::{ClangdPart, PreviousResult, RepoSettings, RepoStatus, WorkspaceStatus};
use crate::status::{previous_repo, previous_with_active, read_repo};
use crate::storage::{read_json, write_json_atomic};
use anyhow::Result;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::fs::{self, OpenOptions};
use std::path::{Path, PathBuf};
use std::sync::{Arc, mpsc};
use std::thread;
use std::time::{Duration, Instant, SystemTime};

/// How long a status waits by default (`--wait-seconds`, `REPOPROBE_STATUS_WAIT`; 0 = no limit).
pub const DEFAULT_WAIT_SECONDS: u64 = 20;

/// The wait from the flag, else `REPOPROBE_STATUS_WAIT`, else the default; `None` = no limit.
pub fn wait_from(flag: Option<u64>) -> Option<Duration> {
    let seconds = flag
        .or_else(|| {
            std::env::var("REPOPROBE_STATUS_WAIT")
                .ok()
                .and_then(|value| value.trim().parse().ok())
        })
        .unwrap_or(DEFAULT_WAIT_SECONDS);
    (seconds > 0).then(|| Duration::from_secs(seconds))
}

enum Outcome {
    Job(Box<RepoStatus>),
    Read(Result<Box<RepoStatus>>),
}

struct Waiting {
    setting: RepoSettings,
    previous: Option<RepoStatus>,
    reason: &'static str,
}

/// The repositories of a status within `wait`; returns them and the ids this process left half
/// read (their reading threads end with the process: see `continue_reading`).
pub fn read_within(
    root: &Path,
    targets: &[RepoSettings],
    all_settings: &[RepoSettings],
    workspaces: &[WorkspaceStatus],
    clangd: Option<&ClangdPart>,
    refresh: bool,
    wait: Duration,
) -> Result<(Vec<RepoStatus>, Vec<String>)> {
    let deadline = Instant::now() + wait;
    let busy = crate::jobs::busy_repos(root);
    let shared = Arc::new((
        root.to_path_buf(),
        all_settings.to_vec(),
        workspaces.to_vec(),
        clangd.cloned(),
    ));
    let (sender, receiver) = mpsc::channel::<(String, Outcome)>();
    let mut repos = Vec::new();
    let mut waiting: BTreeMap<String, Waiting> = BTreeMap::new();
    for setting in targets {
        let previous = previous_repo(root, &setting.id);
        if !refresh
            && busy.contains(&setting.id)
            && let Some(previous) = previous.clone()
        {
            let (sender, shared, owned) = (sender.clone(), shared.clone(), setting.clone());
            let shown = previous.clone();
            thread::spawn(move || {
                let repo = previous_with_active(&shared.0, &owned, shown);
                let _ = sender.send((owned.id.clone(), Outcome::Job(Box::new(repo))));
            });
            waiting.insert(
                setting.id.clone(),
                Waiting {
                    setting: setting.clone(),
                    previous: Some(previous),
                    reason: "job",
                },
            );
            continue;
        }
        let Some(lock) = RefreshLock::acquire(root, &setting.id) else {
            crate::trace::note(|| format!("{} is being read by another repoprobe", setting.id));
            repos.push(previous_or_empty(setting, previous, "reading"));
            continue;
        };
        let (sender, shared, owned) = (sender.clone(), shared.clone(), setting.clone());
        thread::spawn(move || {
            let (root, all, workspaces, clangd) = &*shared;
            let result = read_repo(root, &owned, all, workspaces, clangd.as_ref(), refresh);
            drop(lock);
            let _ = sender.send((owned.id.clone(), Outcome::Read(result.map(Box::new))));
        });
        waiting.insert(
            setting.id.clone(),
            Waiting {
                setting: setting.clone(),
                previous,
                reason: "reading",
            },
        );
    }
    drop(sender);
    while !waiting.is_empty() {
        let Some(left) = deadline.checked_duration_since(Instant::now()) else {
            break;
        };
        let Ok((id, outcome)) = receiver.recv_timeout(left) else {
            break;
        };
        let Some(entry) = waiting.remove(&id) else {
            continue;
        };
        match outcome {
            Outcome::Job(repo) => {
                let mut repo = *repo;
                repo.previous = Some(PreviousResult {
                    reason: "job".to_string(),
                    read_at: repo.read_at.clone(),
                });
                repos.push(repo);
            }
            Outcome::Read(Ok(repo)) => repos.push(*repo),
            Outcome::Read(Err(error)) => {
                // As before the wait: a repository that cannot be read fails the status, unless
                // there is a previous result to show (with the error on it).
                let Some(mut previous) = entry.previous else {
                    return Err(error);
                };
                previous.error = Some(format!("{error:#}"));
                previous.previous = Some(PreviousResult {
                    reason: "reading".to_string(),
                    read_at: previous.read_at.clone(),
                });
                repos.push(previous);
            }
        }
    }
    let mut abandoned = Vec::new();
    for (id, entry) in waiting {
        crate::trace::note(|| format!("{id}: not read within the wait ({})", entry.reason));
        if entry.reason == "reading" {
            abandoned.push(id);
        }
        repos.push(previous_or_empty(
            &entry.setting,
            entry.previous,
            entry.reason,
        ));
    }
    Ok((repos, abandoned))
}

fn previous_or_empty(
    setting: &RepoSettings,
    previous: Option<RepoStatus>,
    reason: &str,
) -> RepoStatus {
    let mut repo = previous.unwrap_or_else(|| RepoStatus {
        id: setting.id.clone(),
        path: setting.path.clone(),
        kind: "reading".to_string(),
        error: None,
        files: Default::default(),
        analysed_translation_units: 0,
        cpp_sources_not_in_any_target_database: 0,
        analysed_files: 0,
        hidden_or_excluded_only: 0,
        unassigned: Default::default(),
        skipped_units: Vec::new(),
        units: Vec::new(),
        mirror: None,
        clangd: None,
        mirror_root: None,
        read_at: None,
        previous: None,
    });
    repo.previous = Some(PreviousResult {
        reason: reason.to_string(),
        read_at: repo.read_at.clone(),
    });
    repo
}

/// After a status printed: a background repoprobe reads the repositories this process left half
/// read (it waits for this process to end, whose threads hold their locks until then).
pub fn continue_reading(root: &Path, abandoned: &[String]) {
    if abandoned.is_empty() {
        return;
    }
    let mut args: Vec<std::ffi::OsString> = vec![
        "refresh-repos".into(),
        "--after".into(),
        std::process::id().to_string().into(),
    ];
    args.extend(abandoned.iter().map(Into::into));
    let log = root.join("run").join("refresh.log");
    if let Err(error) = crate::jobs::spawn_detached(&args, &log) {
        eprintln!(
            "warning: cannot read {} in the background: {error:#}",
            abandoned.join(", ")
        );
    }
}

/// `repoprobe refresh-repos --after <pid> <id>...`: waits for the status that started it to end
/// (at most a minute), then reads each repository whose lock it can take.
pub fn refresh_repos(root: &Path, after: Option<u32>, ids: &[String]) -> Result<()> {
    if let Some(pid) = after {
        let started = Instant::now();
        while crate::jobs::process_start_time(pid).is_some()
            && started.elapsed() < Duration::from_secs(60)
        {
            thread::sleep(Duration::from_millis(100));
        }
    }
    let all = crate::storage::all_repo_settings(root)?;
    let workspaces = crate::status::workspace_statuses(root, None, &all)?;
    let clangd = crate::jobs::find_clangd(root)?;
    for id in ids {
        let Some(setting) = all.iter().find(|setting| &setting.id == id) else {
            continue;
        };
        let Some(lock) = RefreshLock::acquire(root, id) else {
            continue;
        };
        let started = Instant::now();
        match read_repo(root, setting, &all, &workspaces, clangd.as_ref(), false) {
            Ok(_) => eprintln!("read {id} in {} s", started.elapsed().as_secs()),
            Err(error) => eprintln!("cannot read {id}: {error:#}"),
        }
        drop(lock);
    }
    Ok(())
}

#[derive(Serialize, Deserialize)]
struct Holder {
    pid: u32,
    started: Option<u64>,
}

/// `repos\<ID>\cache\refresh.lock` while a process reads the repository. A lock whose process has
/// ended is taken over.
pub struct RefreshLock(Option<PathBuf>);

impl RefreshLock {
    pub fn acquire(root: &Path, id: &str) -> Option<Self> {
        let path = root
            .join("repos")
            .join(id)
            .join("cache")
            .join("refresh.lock");
        if let Some(parent) = path.parent()
            && fs::create_dir_all(parent).is_err()
        {
            // Without the folder there is nothing to share with: read without a lock.
            return Some(Self(None));
        }
        for _ in 0..3 {
            match OpenOptions::new().write(true).create_new(true).open(&path) {
                Ok(file) => {
                    drop(file);
                    let pid = std::process::id();
                    let holder = Holder {
                        pid,
                        started: crate::jobs::process_start_time(pid),
                    };
                    if write_json_atomic(&path, &holder).is_err() {
                        return Some(Self(None));
                    }
                    return Some(Self(Some(path)));
                }
                Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => {
                    if held(&path) {
                        return None;
                    }
                    let _ = fs::remove_file(&path);
                }
                Err(_) => return Some(Self(None)),
            }
        }
        None
    }
}

fn held(path: &Path) -> bool {
    match read_json::<Holder>(path) {
        Ok(holder) => {
            let now = crate::jobs::process_start_time(holder.pid);
            now.is_some() && (holder.started.is_none() || now == holder.started)
        }
        // Just created and not written yet, or broken: young counts as held.
        Err(_) => fs::metadata(path)
            .and_then(|metadata| metadata.modified())
            .ok()
            .and_then(|time| SystemTime::now().duration_since(time).ok())
            .is_some_and(|age| age < Duration::from_secs(10)),
    }
}

impl Drop for RefreshLock {
    fn drop(&mut self) {
        if let Some(path) = &self.0 {
            let ours =
                read_json::<Holder>(path).is_ok_and(|holder| holder.pid == std::process::id());
            if ours {
                let _ = fs::remove_file(path);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_lock_is_exclusive_and_taken_over_from_an_ended_process() {
        let temp = tempfile::tempdir().unwrap();
        let first = RefreshLock::acquire(temp.path(), "repo-1").expect("first");
        assert!(RefreshLock::acquire(temp.path(), "repo-1").is_none());
        drop(first);
        let again = RefreshLock::acquire(temp.path(), "repo-1").expect("free again");
        // A holder whose process has ended (PID 0 never runs a program).
        let path = temp.path().join("repos/repo-1/cache/refresh.lock");
        drop(again);
        write_json_atomic(
            &path,
            &Holder {
                pid: 0,
                started: Some(1),
            },
        )
        .unwrap();
        assert!(RefreshLock::acquire(temp.path(), "repo-1").is_some());
    }

    #[test]
    fn the_wait_comes_from_the_flag_then_the_default() {
        assert_eq!(wait_from(Some(0)), None);
        assert_eq!(wait_from(Some(5)), Some(Duration::from_secs(5)));
    }
}
