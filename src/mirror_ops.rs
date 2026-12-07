//! What a person (the screen) or an agent (MCP) does about the files the mirror leaves out or
//! only estimated: list them by kind, compare two readings of a file, decide a reading (mixenc's
//! overrides, or the estimate as it is), and add a file git does not list (mixenc's `extra`).
//! Every change is logged under the root's `settings\` with its reason, and `fix` follows in the
//! background (the mirror again, then the index).

use crate::mirror::MirrorEntry;
use crate::model::RepoSettings;
use crate::process::command;
use crate::storage::*;
use anyhow::{Context, Result, bail};
use serde::Serialize;
use serde_json::Value;
use std::io::Write;
use std::path::{Path, PathBuf};

pub const KINDS: [&str; 6] = [
    "undecided",
    "estimated",
    "failed",
    "stale",
    "not_listed",
    "skipped",
];

/// The files of `kind` (all kinds when `None`) as the last status left them; `refresh` reads the
/// repository again first.
pub fn files(
    root: &Path,
    settings: &RepoSettings,
    kind: Option<&str>,
    refresh: bool,
) -> Result<Vec<MirrorEntry>> {
    if let Some(kind) = kind
        && !KINDS.contains(&kind)
    {
        bail!("kind is one of {}", KINDS.join(", "));
    }
    let path = crate::mirror::listing_path(root, &settings.id);
    if refresh || !path.is_file() {
        crate::status::repo_status_now(root, settings)?;
    }
    let listing: Vec<MirrorEntry> = read_json(&path).unwrap_or_default();
    Ok(listing
        .into_iter()
        .filter(|entry| kind.is_none_or(|kind| entry.kind == kind))
        .collect())
}

/// The reading an estimated file was mirrored with (what accepting the estimate records).
pub fn estimated_reading(entry: &MirrorEntry) -> Option<String> {
    let judged = entry.judged.as_deref()?;
    match judged {
        "ambiguous-cp932-euc-jp" => entry.guess.clone(),
        "ambiguous-utf8-cp932" => Some("utf8".to_string()),
        _ => None,
    }
}

#[derive(Clone, Debug, Serialize)]
pub struct Readings {
    pub path: String,
    pub readings: Vec<String>,
    /// The lines that read differently: (1-based line, the text in each reading).
    pub lines: Vec<(usize, Vec<String>)>,
    /// More lines differ than `lines` holds.
    pub more: bool,
}

/// The lines of `file` that read differently in `readings` (default CP932 and EUC-JP).
pub fn readings(
    root: &Path,
    settings: &RepoSettings,
    file: &Path,
    readings: &[String],
    limit: usize,
) -> Result<Readings> {
    let config = mirror_config(root, settings)?;
    let path = absolute(file)?;
    let readings: Vec<String> = if readings.is_empty() {
        vec!["cp932".to_string(), "euc-jp".to_string()]
    } else {
        readings.to_vec()
    };
    let mut texts = Vec::new();
    for reading in &readings {
        let output = command(crate::mirror::mixenc_executable())
            .arg("--config")
            .arg(&config)
            .args(["--json", "read"])
            .arg(&path)
            .args(["--as", reading])
            .output()
            .context("cannot run mixenc")?;
        let value: Value = serde_json::from_slice(&output.stdout).with_context(|| {
            format!(
                "mixenc read --as {reading}: {}",
                String::from_utf8_lossy(&output.stderr).trim()
            )
        })?;
        texts.push(
            value["lines"]
                .as_array()
                .into_iter()
                .flatten()
                .map(|line| line.as_str().unwrap_or_default().to_string())
                .collect::<Vec<_>>(),
        );
    }
    let count = texts.iter().map(Vec::len).max().unwrap_or(0);
    let mut lines = Vec::new();
    let mut more = false;
    for i in 0..count {
        let row: Vec<String> = texts
            .iter()
            .map(|text| text.get(i).cloned().unwrap_or_default())
            .collect();
        if row.windows(2).all(|pair| pair[0] == pair[1]) {
            continue;
        }
        if lines.len() == limit {
            more = true;
            break;
        }
        lines.push((i + 1, row));
    }
    Ok(Readings {
        path: display_path(&path),
        readings,
        lines,
        more,
    })
}

/// Records `reading` (cp932, euc-jp, utf8, ... `skip`, or `estimate` = the reading each file was
/// estimated as) for `files` in mixenc's overrides. Returns one line per file.
pub fn set_reading(
    root: &Path,
    settings: &RepoSettings,
    files: &[PathBuf],
    reading: &str,
    reason: &str,
) -> Result<Vec<String>> {
    if files.is_empty() {
        bail!("give the files");
    }
    if reason.trim().is_empty() {
        bail!("give the reason for the reading");
    }
    let config = mirror_config(root, settings)?;
    let estimated = if reading == "estimate" {
        files_of(root, settings, "estimated")?
    } else {
        Vec::new()
    };
    let mut lines = Vec::new();
    for file in files {
        let path = absolute(file)?;
        let reading = if reading == "estimate" {
            estimated
                .iter()
                .find(|entry| paths_equal(Path::new(&entry.path), &path))
                .and_then(estimated_reading)
                .with_context(|| {
                    format!("{} is not mirrored by an estimate", display_path(&path))
                })?
        } else {
            reading.to_string()
        };
        let output = command(crate::mirror::mixenc_executable())
            .arg("--config")
            .arg(&config)
            .arg("override")
            .arg(&path)
            .arg(&reading)
            .output()
            .context("cannot run mixenc")?;
        if !output.status.success() {
            bail!(
                "mixenc override {}: {}",
                display_path(&path),
                String::from_utf8_lossy(&output.stderr).trim()
            );
        }
        log(root, "readings.log", &path, &reading, reason)?;
        lines.push(format!("{} is read as {reading} now", display_path(&path)));
    }
    follow(root, &settings.id, "reading");
    Ok(lines)
}

/// Adds `files` to mixenc's `extra` (mirrored although git does not list them), or takes them out.
pub fn extra(
    root: &Path,
    settings: &RepoSettings,
    files: &[PathBuf],
    remove: bool,
    reason: &str,
) -> Result<String> {
    let text = extra_quiet(root, settings, files, remove, reason)?;
    follow(root, &settings.id, "extra");
    Ok(text)
}

/// [`extra`] without starting `fix` (for `fix` itself).
pub fn extra_quiet(
    root: &Path,
    settings: &RepoSettings,
    files: &[PathBuf],
    remove: bool,
    reason: &str,
) -> Result<String> {
    if files.is_empty() {
        bail!("give the files");
    }
    let config = mirror_config(root, settings)?;
    let paths = files
        .iter()
        .map(|file| absolute(file))
        .collect::<Result<Vec<_>>>()?;
    let mut mixenc = command(crate::mirror::mixenc_executable());
    mixenc.arg("--config").arg(&config).arg("extra");
    if remove {
        mixenc.arg("--remove");
    }
    let output = mixenc.args(&paths).output().context("cannot run mixenc")?;
    if !output.status.success() {
        bail!(
            "mixenc extra: {}",
            String::from_utf8_lossy(&output.stderr).trim()
        );
    }
    for path in &paths {
        log(
            root,
            "extra.log",
            path,
            if remove { "remove" } else { "add" },
            reason,
        )?;
    }
    Ok(String::from_utf8_lossy(&output.stdout).trim().to_string())
}

fn files_of(root: &Path, settings: &RepoSettings, kind: &str) -> Result<Vec<MirrorEntry>> {
    let found = files(root, settings, Some(kind), false)?;
    if found.is_empty() {
        files(root, settings, Some(kind), true)
    } else {
        Ok(found)
    }
}

fn mirror_config(root: &Path, settings: &RepoSettings) -> Result<PathBuf> {
    let config = crate::mirror::config_path(root, &settings.id);
    if !config.is_file() {
        bail!(
            "{} has no mirror (its files read as UTF-8)",
            display_path(Path::new(&settings.path))
        );
    }
    Ok(config)
}

fn log(root: &Path, name: &str, path: &Path, what: &str, reason: &str) -> Result<()> {
    let log = root.join("settings").join(name);
    if let Some(parent) = log.parent() {
        std::fs::create_dir_all(parent)?;
    }
    let mut file = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(&log)?;
    writeln!(
        file,
        "{}\t{}\t{}\t{}",
        now_rfc3339(),
        display_path(path),
        what,
        reason.replace(['\t', '\n'], " ")
    )?;
    Ok(())
}

/// The mirror changed: the index follows in the background.
fn follow(root: &Path, id: &str, trigger: &str) {
    let args: Vec<std::ffi::OsString> = ["fix", "--trigger", trigger, "--repo", id]
        .iter()
        .map(Into::into)
        .collect();
    let _ = crate::jobs::spawn_detached(&args, &root.join("logs").join(format!("fix-{id}.log")));
}

fn paths_equal(a: &Path, b: &Path) -> bool {
    path_key(a) == path_key(b)
}
