use crate::model::{ClangdConfigError, ClangdDatabaseStatus, ClangdPart, Policy, RepoStatus};
use crate::process::command;
use crate::storage::{
    absolute, display_path, now_rfc3339, path_key, read_json, write_json_atomic_if_changed,
};
use crate::workspace::path_under;
use anyhow::{Context, Result};
use jsonc_parser::{CollectOptions, ParseOptions, parse_to_ast};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::collections::BTreeMap;
use std::ffi::OsStr;
use std::fs;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::thread;
use std::time::{Duration, Instant};

#[derive(Clone, Default, Serialize, Deserialize)]
struct ClangdCache {
    key: String,
    result: Option<ClangdDatabaseStatus>,
}

#[derive(Deserialize)]
struct CompileEntry {
    directory: String,
    file: String,
}

#[derive(Clone)]
struct EditorWorkspace {
    file: PathBuf,
    first_folder: PathBuf,
    folders: Vec<(String, PathBuf)>,
    settings: serde_json::Value,
}

#[derive(Clone)]
struct EditorClangd {
    path: PathBuf,
    arguments: Vec<String>,
    entry: bool,
    missing: bool,
    named_entry: bool,
}

pub fn check_repository(
    root: &Path,
    repo: &mut RepoStatus,
    workspaces: &[crate::model::WorkspaceStatus],
    fallback: Option<&ClangdPart>,
) -> Result<ClangdDatabaseStatus> {
    let mut result = ClangdDatabaseStatus::default();
    let Some(pattern) = repo
        .units
        .iter()
        .flat_map(|unit| &unit.patterns)
        .find(|pattern| pattern.active && pattern.policy == Policy::Target)
    else {
        return Ok(result);
    };
    let Some(database) = &pattern.db else {
        return Ok(result);
    };
    let database = PathBuf::from(&database.path);
    let Some(file) = first_translation_unit(&database, Path::new(&repo.path))? else {
        return Ok(result);
    };
    let Some(workspace) = editor_workspace(repo.id.as_str(), workspaces)? else {
        return Ok(result);
    };
    result.workspace = Some(display_path(&workspace.file));
    result.file = Some(display_path(&file));

    let vscode_settings_path = vscode_settings_path();
    let vscode_settings = read_jsonc_optional(vscode_settings_path.as_deref())?.unwrap_or_default();
    let editor = editor_clangd(&workspace, &vscode_settings, fallback);
    let Some(editor) = editor else {
        result.state = "unknown".to_string();
        result.reason = Some("clangd_not_found".to_string());
        return Ok(result);
    };
    result.clangd = Some(display_path(&editor.path));
    result.arguments = editor.arguments.clone();
    if editor.missing {
        result.state = "wrong".to_string();
        result.reason = Some(
            if editor.named_entry {
                "entry_missing"
            } else {
                "clangd_path_missing"
            }
            .to_string(),
        );
        return Ok(result);
    }

    let mirror_needed = repo.mirror.as_ref().is_some_and(|mirror| mirror.needed);
    let (cwd, check_file, expected, state_when_equal) = if mirror_needed {
        if let Some(mirror_root) = repo.mirror_root.as_ref() {
            result.expected = Some(display_path(
                &mirror_database_dir(mirror_root).join("compile_commands.json"),
            ));
        }
        if !editor.entry {
            result.state = "wrong".to_string();
            result.reason = Some("not_entry".to_string());
            return Ok(result);
        }
        let Some(mirror_root) = repo.mirror_root.as_ref() else {
            result.state = "wrong".to_string();
            result.reason = Some("no_mirror".to_string());
            return Ok(result);
        };
        if !mirror_root.is_dir() {
            result.state = "wrong".to_string();
            result.reason = Some("no_mirror".to_string());
            return Ok(result);
        }
        let relative = file
            .strip_prefix(Path::new(&repo.path))
            .context("translation unit is not below repository")?;
        let expected_dir = mirror_database_dir(mirror_root);
        if !mirror_root.join(relative).is_file() {
            result.file = Some(display_path(&mirror_root.join(relative)));
            result.state = "wrong".to_string();
            result.reason = Some("no_mirror".to_string());
            return Ok(result);
        }
        (
            mirror_root.clone(),
            mirror_root.join(relative),
            expected_dir.join("compile_commands.json"),
            "entry",
        )
    } else {
        (
            workspace.first_folder.clone(),
            file.clone(),
            database.clone(),
            "correct",
        )
    };
    result.expected = Some(display_path(&expected));
    result.file = Some(display_path(&check_file));

    let mut arguments = editor.arguments.clone();
    if editor.entry {
        if arguments.first().is_some_and(|arg| arg == "clangd") {
            arguments.remove(0);
        }
        arguments = remove_entry_options(arguments);
    }
    arguments.push(format!("--check={}", display_path(&check_file)));
    arguments.push("--check-locations=false".to_string());
    result.arguments = arguments.clone();

    let cache_path = root
        .join("repos")
        .join(&repo.id)
        .join("cache/clangd-database.json");
    let key = cache_key(CacheInputs {
        clangd: &editor.path,
        arguments: &editor.arguments,
        workspace: &workspace.file,
        vscode_settings: vscode_settings_path.as_deref(),
        expected: &expected,
        file: &check_file,
        repo: Path::new(&repo.path),
        mirror: repo.mirror_root.as_deref(),
    })?;
    let old: ClangdCache = read_json(&cache_path).unwrap_or_default();
    if old.key == key
        && let Some(cached) = old.result.clone()
    {
        return Ok(cached);
    }

    let output = run_clangd(&editor.path, &arguments, &cwd);
    match output {
        Ok((stderr, success)) => {
            let parsed = parse_stderr(&stderr);
            result.config_errors = parsed.config_errors;
            result.loaded = parsed.loaded.clone();
            result.checked_at = Some(now_rfc3339());
            if let Some(loaded) = parsed.loaded {
                if database_paths_equal(&expected, Path::new(&loaded)) {
                    result.state = state_when_equal.to_string();
                } else {
                    result.state = "wrong".to_string();
                    result.reason = Some("other_database".to_string());
                }
            } else if parsed.no_database {
                result.state = "wrong".to_string();
                result.reason = Some("no_database".to_string());
            } else if !success {
                result.state = "unknown".to_string();
                result.reason = Some("clangd_failed".to_string());
            } else {
                result.state = "unknown".to_string();
                result.reason = Some("no_database_report".to_string());
            }
        }
        Err(error) => {
            result.state = "unknown".to_string();
            result.reason = Some(error);
        }
    }
    write_json_atomic_if_changed(
        &cache_path,
        &ClangdCache {
            key,
            result: Some(result.clone()),
        },
    )?;
    Ok(result)
}

pub fn apply_gap(repo: &mut RepoStatus) {
    let Some(clangd) = repo.clangd.clone() else {
        return;
    };
    for pattern in repo.units.iter_mut().flat_map(|unit| &mut unit.patterns) {
        if pattern.policy != Policy::Target {
            continue;
        }
        let Some(value) = pattern.gaps.as_mut() else {
            continue;
        };
        let Ok(mut gaps) = serde_json::from_value::<crate::index::GapSummary>(value.clone()) else {
            continue;
        };
        apply_to_gaps(&mut gaps, &clangd, pattern.active);
        *value = serde_json::to_value(gaps).expect("gap summary serializes");
    }
}

/// The clangd layer of one pattern's gaps: checked when clangd answered, one gap on the
/// editor's pattern when it reads another database (or none).
fn apply_to_gaps(gaps: &mut crate::index::GapSummary, clangd: &ClangdDatabaseStatus, active: bool) {
    if !matches!(clangd.state.as_str(), "correct" | "entry" | "wrong") {
        return;
    }
    // A pattern without a database is only checked on the DB layer.
    if gaps.kinds.contains_key("db_missing") {
        return;
    }
    if !gaps.checked.iter().any(|layer| layer == "clangd") {
        gaps.checked.push("clangd".to_string());
    }
    for kind in [
        "clangd_wrong_database",
        "clangd_path_missing",
        "entry_missing",
    ] {
        gaps.kinds.remove(kind);
    }
    if active && clangd.state == "wrong" {
        let kind = match clangd.reason.as_deref() {
            Some("clangd_path_missing") => "clangd_path_missing",
            Some("entry_missing") => "entry_missing",
            _ => "clangd_wrong_database",
        };
        gaps.kinds.insert(kind.to_string(), 1);
    }
    gaps.total = gaps.kinds.values().sum();
}

/// `repoprobe check` reads the short check's cache; add the clangd result the last `status`
/// wrote to the repository's manifest (every outcome, not only the ones that ran clangd) so
/// that its gaps are the ones `status` shows.
pub fn apply_cached_to_check(
    root: &Path,
    repo_id: &str,
    active: bool,
    mut result: crate::index::CheckResult,
) -> crate::index::CheckResult {
    let manifest = root.join("repos").join(repo_id).join("manifest.json");
    if let Some(clangd) = read_json::<serde_json::Value>(&manifest)
        .ok()
        .and_then(|value| value.get("clangd").cloned())
        .and_then(|value| serde_json::from_value::<ClangdDatabaseStatus>(value).ok())
    {
        apply_to_gaps(&mut result.gaps, &clangd, active);
    }
    result
}

fn first_translation_unit(database: &Path, repo: &Path) -> Result<Option<PathBuf>> {
    let entries: Vec<CompileEntry> = serde_json::from_slice(&fs::read(database)?)
        .with_context(|| format!("cannot read {}", database.display()))?;
    let mut files = BTreeMap::new();
    for entry in entries {
        let directory = if Path::new(&entry.directory).is_absolute() {
            PathBuf::from(entry.directory)
        } else {
            repo.join(entry.directory)
        };
        let file = if Path::new(&entry.file).is_absolute() {
            PathBuf::from(entry.file)
        } else {
            directory.join(entry.file)
        };
        let file = absolute(&file)?;
        if path_under(&file, repo) && file.is_file() {
            files.entry(path_key(&file)).or_insert(file);
        }
    }
    Ok(files.into_values().next())
}

fn editor_workspace(
    repo_id: &str,
    workspaces: &[crate::model::WorkspaceStatus],
) -> Result<Option<EditorWorkspace>> {
    for workspace in workspaces {
        if !workspace
            .folders
            .iter()
            .any(|folder| folder.repo.as_deref() == Some(repo_id))
        {
            continue;
        }
        let file = absolute(Path::new(&workspace.file))?;
        let value = read_jsonc(&file)?;
        let folders = value
            .get("folders")
            .and_then(serde_json::Value::as_array)
            .cloned()
            .unwrap_or_default();
        let base = file.parent().unwrap_or_else(|| Path::new(""));
        let parsed = folders
            .iter()
            .filter_map(|folder| {
                let path = folder.get("path")?.as_str()?;
                let resolved = resolve_workspace_path(base, path).ok()?;
                // VS Code names a folder without "name" after its last path segment.
                let name = folder
                    .get("name")
                    .and_then(serde_json::Value::as_str)
                    .map(str::to_string)
                    .or_else(|| {
                        resolved
                            .file_name()
                            .and_then(OsStr::to_str)
                            .map(str::to_string)
                    })
                    .unwrap_or_default();
                Some((name, resolved))
            })
            .collect::<Vec<_>>();
        let Some(first_folder) = parsed.first().map(|(_, path)| path.clone()) else {
            continue;
        };
        return Ok(Some(EditorWorkspace {
            file,
            first_folder,
            folders: parsed,
            settings: value.get("settings").cloned().unwrap_or_default(),
        }));
    }
    Ok(None)
}

fn resolve_workspace_path(base: &Path, value: &str) -> Result<PathBuf> {
    let path = Path::new(value);
    if path.is_absolute() {
        absolute(path)
    } else {
        absolute(&base.join(path))
    }
}

fn editor_clangd(
    workspace: &EditorWorkspace,
    user: &serde_json::Value,
    fallback: Option<&ClangdPart>,
) -> Option<EditorClangd> {
    let path = workspace
        .settings
        .get("clangd.path")
        .and_then(serde_json::Value::as_str)
        .or_else(|| user.get("clangd.path").and_then(serde_json::Value::as_str));
    let arguments = workspace
        .settings
        .get("clangd.arguments")
        .and_then(serde_json::Value::as_array)
        .or_else(|| {
            user.get("clangd.arguments")
                .and_then(serde_json::Value::as_array)
        })
        .map(|values| {
            values
                .iter()
                .filter_map(serde_json::Value::as_str)
                .map(|value| expand_argument(value, workspace))
                .collect::<Vec<_>>()
        })
        .unwrap_or_default();
    let configured = path
        .map(|path| PathBuf::from(expand_argument(path, workspace)))
        .or_else(|| fallback.map(|value| PathBuf::from(&value.path)))?;
    let named_entry = is_mixenc(&configured);
    let entry = named_entry && arguments.first().is_some_and(|arg| arg == "clangd");
    let resolved = if named_entry {
        configured.clone()
    } else {
        resolve_executable(configured.clone())
    };
    let missing = !resolved.is_file();
    let actual_path = if entry {
        fallback
            .map(|value| PathBuf::from(&value.path))
            .unwrap_or_else(|| resolved.clone())
    } else {
        resolved
    };
    Some(EditorClangd {
        path: actual_path,
        entry,
        arguments,
        missing,
        named_entry,
    })
}

fn is_mixenc(path: &Path) -> bool {
    path.file_stem()
        .and_then(OsStr::to_str)
        .is_some_and(|name| name.eq_ignore_ascii_case("mixenc"))
}

fn resolve_executable(path: PathBuf) -> PathBuf {
    if path.is_file()
        || path
            .parent()
            .is_some_and(|parent| !parent.as_os_str().is_empty())
    {
        return path;
    }
    let Some(paths) = std::env::var_os("PATH") else {
        return path;
    };
    for directory in std::env::split_paths(&paths) {
        for extension in ["", ".exe", ".cmd", ".bat"] {
            let candidate = directory.join(format!("{}{extension}", path.display()));
            if candidate.is_file() {
                return candidate;
            }
        }
    }
    path
}

fn expand_argument(value: &str, workspace: &EditorWorkspace) -> String {
    let mut value = value.replace("${workspaceFolder}", &display_path(&workspace.first_folder));
    for (name, path) in &workspace.folders {
        if !name.is_empty() {
            value = value.replace(&format!("${{workspaceFolder:{name}}}"), &display_path(path));
        }
    }
    let home = std::env::var_os("USERPROFILE")
        .or_else(|| std::env::var_os("HOME"))
        .map(PathBuf::from)
        .unwrap_or_default();
    value = value.replace("${userHome}", &display_path(&home));
    regex::Regex::new(r"\$\{env:([^}]+)\}")
        .expect("valid regex")
        .replace_all(&value, |captures: &regex::Captures<'_>| {
            std::env::var(&captures[1]).unwrap_or_default()
        })
        .into_owned()
}

fn remove_entry_options(arguments: Vec<String>) -> Vec<String> {
    let mut result = Vec::new();
    let mut index = 0;
    while index < arguments.len() {
        let argument = &arguments[index];
        if [
            "--compile-commands-dir",
            "--path-mappings",
            "--mixenc-config",
        ]
        .contains(&argument.as_str())
        {
            index += 2;
            continue;
        }
        if [
            "--compile-commands-dir=",
            "--path-mappings=",
            "--mixenc-config=",
        ]
        .iter()
        .any(|prefix| argument.starts_with(prefix))
        {
            index += 1;
            continue;
        }
        result.push(argument.clone());
        index += 1;
    }
    result
}

fn mirror_database_dir(mirror: &Path) -> PathBuf {
    let state = read_json::<serde_json::Value>(&mirror.join(".mixenc/repo.json"));
    let dir = state
        .as_ref()
        .ok()
        .and_then(|state| {
            state
                .get("profile_db_dir")
                .and_then(serde_json::Value::as_str)
                .or_else(|| {
                    state
                        .get("db")
                        .and_then(|db| db.get("config_dir"))
                        .and_then(serde_json::Value::as_str)
                })
        })
        .map(PathBuf::from);
    dir.unwrap_or_else(|| mirror.to_path_buf())
}

fn run_clangd(
    path: &Path,
    arguments: &[String],
    cwd: &Path,
) -> std::result::Result<(String, bool), String> {
    let mut process = command(path);
    process
        .args(arguments)
        .current_dir(cwd)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::piped());
    let mut child = process
        .spawn()
        .map_err(|error| format!("start_failed: {error}"))?;
    let stderr = child.stderr.take().expect("stderr is piped");
    let reader = thread::spawn(move || {
        let mut reader = std::io::BufReader::new(stderr);
        let mut bytes = Vec::new();
        let _ = reader.read_to_end(&mut bytes);
        bytes
    });
    let started = Instant::now();
    loop {
        match child.try_wait() {
            Ok(Some(status)) => {
                let bytes = reader.join().unwrap_or_default();
                return Ok((
                    String::from_utf8_lossy(&bytes).into_owned(),
                    status.success(),
                ));
            }
            Ok(None) if started.elapsed() < Duration::from_secs(30) => {
                thread::sleep(Duration::from_millis(20));
            }
            Ok(None) => {
                let _ = child.kill();
                let _ = child.wait();
                let _ = reader.join();
                return Err("timeout".to_string());
            }
            Err(error) => {
                let _ = child.kill();
                let _ = child.wait();
                let _ = reader.join();
                return Err(format!("start_failed: {error}"));
            }
        }
    }
}

#[derive(Default)]
struct ParsedStderr {
    loaded: Option<String>,
    no_database: bool,
    config_errors: Vec<ClangdConfigError>,
}

fn parse_stderr(stderr: &str) -> ParsedStderr {
    let mut result = ParsedStderr::default();
    for raw in stderr.lines() {
        let line = strip_log_prefix(raw);
        if let Some(path) = line.strip_prefix("Loaded compilation database from ") {
            result.loaded = Some(display_path(Path::new(path)));
        } else if line.starts_with("Failed to find compilation database for")
            || line.starts_with("Generic fallback command")
        {
            result.no_database = true;
        }
        if let Some(error) = parse_config_error(line) {
            result.config_errors.push(error);
        }
    }
    result
}

fn strip_log_prefix(line: &str) -> &str {
    if matches!(line.as_bytes().first(), Some(b'I' | b'E'))
        && line.as_bytes().get(1) == Some(&b'[')
        && let Some(close) = line.find("] ")
    {
        return &line[close + 2..];
    }
    line
}

fn parse_config_error(line: &str) -> Option<ClangdConfigError> {
    let text = line.strip_prefix("config error at ")?;
    let mut parts = text.rsplitn(4, ':');
    let message = parts.next()?.strip_prefix(' ')?;
    let column = parts.next()?.parse().ok()?;
    let line = parts.next()?.parse().ok()?;
    let file = parts.next()?;
    Some(ClangdConfigError {
        file: file.to_string(),
        line,
        column,
        message: message.to_string(),
    })
}

fn database_file(path: &Path) -> String {
    let path = if path
        .file_name()
        .and_then(OsStr::to_str)
        .is_some_and(|name| name.eq_ignore_ascii_case("compile_commands.json"))
    {
        path.to_path_buf()
    } else {
        path.join("compile_commands.json")
    };
    display_path(&path)
}

fn database_paths_equal(expected: &Path, loaded: &Path) -> bool {
    let expected = if expected.is_file() {
        fs::canonicalize(expected).unwrap_or_else(|_| expected.to_path_buf())
    } else {
        expected.to_path_buf()
    };
    let loaded = PathBuf::from(database_file(loaded));
    let loaded = if loaded.is_file() {
        fs::canonicalize(&loaded).unwrap_or(loaded)
    } else {
        loaded
    };
    path_key(&expected) == path_key(&loaded)
}

struct CacheInputs<'a> {
    clangd: &'a Path,
    arguments: &'a [String],
    workspace: &'a Path,
    vscode_settings: Option<&'a Path>,
    expected: &'a Path,
    file: &'a Path,
    repo: &'a Path,
    mirror: Option<&'a Path>,
}

fn cache_key(inputs: CacheInputs<'_>) -> Result<String> {
    let CacheInputs {
        clangd,
        arguments,
        workspace,
        vscode_settings,
        expected,
        file,
        repo,
        mirror,
    } = inputs;
    let mut hasher = Sha256::new();
    hash_path(&mut hasher, clangd, true)?;
    hash_path(&mut hasher, workspace, false)?;
    if let Some(path) = vscode_settings {
        hash_path(&mut hasher, path, false)?;
    }
    hash_path(&mut hasher, expected, true)?;
    // Which database clangd loads does not depend on the file's contents: only its path and
    // whether it is there (editing the first translation unit must not run clangd again).
    hasher.update(display_path(file).as_bytes());
    hasher.update([u8::from(file.is_file())]);
    hash_path(&mut hasher, &repo.join(".clangd"), true)?;
    if let Some(mirror) = mirror {
        hash_path(&mut hasher, &mirror.join(".clangd"), true)?;
        hash_path(&mut hasher, &mirror.join(".mixenc/repo.json"), false)?;
    }
    if let Some(local) = std::env::var_os("LOCALAPPDATA") {
        hash_path(
            &mut hasher,
            &PathBuf::from(local).join("clangd/config.yaml"),
            true,
        )?;
    }
    if let Some(config) = std::env::var_os("LAZYMSBUILD_CLANGD_CONFIG") {
        hash_path(&mut hasher, Path::new(&config), true)?;
    }
    for argument in arguments {
        hasher.update(argument.as_bytes());
        hasher.update([0]);
    }
    Ok(format!("{:x}", hasher.finalize()))
}

fn hash_path(hasher: &mut Sha256, path: &Path, size: bool) -> Result<()> {
    hasher.update(display_path(path).as_bytes());
    match fs::metadata(path) {
        Ok(metadata) => {
            hasher.update(b"1");
            if size {
                hasher.update(metadata.len().to_le_bytes());
            }
            let modified = metadata
                .modified()?
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap_or_default()
                .as_nanos();
            hasher.update(modified.to_le_bytes());
        }
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => hasher.update(b"0"),
        Err(error) => return Err(error.into()),
    }
    Ok(())
}

fn vscode_settings_path() -> Option<PathBuf> {
    if let Some(path) = std::env::var_os("REPOPROBE_VSCODE_SETTINGS") {
        return Some(PathBuf::from(path));
    }
    std::env::var_os("APPDATA").map(|path| PathBuf::from(path).join("Code/User/settings.json"))
}

fn read_jsonc_optional(path: Option<&Path>) -> Result<Option<serde_json::Value>> {
    path.filter(|path| path.is_file())
        .map(read_jsonc)
        .transpose()
}

fn read_jsonc(path: &Path) -> Result<serde_json::Value> {
    let text =
        fs::read_to_string(path).with_context(|| format!("cannot read {}", path.display()))?;
    let parsed = parse_to_ast(&text, &CollectOptions::default(), &ParseOptions::default())
        .map_err(|error| anyhow::anyhow!("invalid JSONC in {}: {error}", path.display()))?
        .value
        .ok_or_else(|| anyhow::anyhow!("{} is empty", path.display()))?;
    Ok(parsed.into())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn expands_editor_arguments_and_detects_mixenc_entry() {
        let temp = tempfile::tempdir().unwrap();
        let repo = temp.path().join("repo");
        let workspace = EditorWorkspace {
            file: temp.path().join("sample.code-workspace"),
            first_folder: repo.clone(),
            folders: vec![("Repo".to_string(), repo.clone())],
            settings: serde_json::Value::Null,
        };
        assert_eq!(
            expand_argument(
                "${workspaceFolder}\\${workspaceFolder:Repo}\\${userHome}",
                &workspace
            ),
            format!(
                "{}\\{}\\{}",
                display_path(&repo),
                display_path(&repo),
                display_path(&PathBuf::from(std::env::var_os("USERPROFILE").unwrap()))
            )
        );
        assert!(is_mixenc(Path::new(r"C:\tools\mixenc.exe")));
        assert!(is_mixenc(Path::new(r"C:\tools\MIXENC")));
        let workspace = EditorWorkspace {
            file: temp.path().join("entry.code-workspace"),
            first_folder: repo.clone(),
            folders: vec![("Repo".to_string(), repo)],
            settings: serde_json::json!({
                "clangd.path": r"C:\tools\mixenc.exe",
                "clangd.arguments": ["clangd", "--mixenc-config", "state.json"]
            }),
        };
        let fallback = ClangdPart {
            path: r"C:\LLVM\bin\clangd.exe".to_string(),
            version: "test".to_string(),
            found_by: "test".to_string(),
        };
        let editor = editor_clangd(&workspace, &serde_json::Value::Null, Some(&fallback)).unwrap();
        assert!(editor.entry);
        assert_eq!(editor.path, PathBuf::from(&fallback.path));

        let not_entry = EditorWorkspace {
            settings: serde_json::json!({
                "clangd.path": r"C:\tools\mixenc.exe",
                "clangd.arguments": ["--mixenc-config", "state.json"]
            }),
            ..workspace
        };
        assert!(
            !editor_clangd(&not_entry, &serde_json::Value::Null, Some(&fallback))
                .unwrap()
                .entry
        );
    }

    #[test]
    fn reports_missing_editor_paths_as_distinct_reasons() {
        let temp = tempfile::tempdir().unwrap();
        let base = EditorWorkspace {
            file: temp.path().join("entry.code-workspace"),
            first_folder: temp.path().join("repo"),
            folders: Vec::new(),
            settings: serde_json::json!({ "clangd.path": "missing-clangd.exe" }),
        };
        let missing = editor_clangd(&base, &serde_json::Value::Null, None).unwrap();
        assert!(missing.missing);
        assert!(!missing.named_entry);

        let entry = EditorWorkspace {
            settings: serde_json::json!({
                "clangd.path": "mixenc.exe",
                "clangd.arguments": ["clangd"]
            }),
            ..base
        };
        let missing_entry = editor_clangd(&entry, &serde_json::Value::Null, None).unwrap();
        assert!(missing_entry.missing);
        assert!(missing_entry.named_entry);
    }

    #[test]
    fn parses_clangd_stderr_windows_paths_and_errors() {
        let parsed = parse_stderr(
            "I[15:21:35.455] Loaded compilation database from C:\\Work\\DB\\compile_commands.json\n\
             E[15:21:35.455] config error at C:\\Work\\config.yaml:10:2: Config should be a dictionary\n",
        );
        assert!(database_paths_equal(
            Path::new(r"C:\Work\DB\compile_commands.json"),
            Path::new(parsed.loaded.as_deref().unwrap())
        ));
        assert_eq!(parsed.config_errors[0].file, r"C:\Work\config.yaml");
        assert_eq!(parsed.config_errors[0].line, 10);
        assert_eq!(parsed.config_errors[0].column, 2);
        let fallback = parse_stderr(
            "I[15:21:35.455] Failed to find compilation database for C:\\Work\\a.cpp\n\
             I[15:21:35.455] Generic fallback command is: clang-cl C:\\Work\\a.cpp",
        );
        assert!(fallback.no_database);
        assert!(fallback.loaded.is_none());
    }

    #[test]
    fn compares_database_paths_case_and_separator_insensitively() {
        assert!(database_paths_equal(
            Path::new(r"C:\WORK\DB\compile_commands.json"),
            Path::new("c:/work/db/compile_commands.json")
        ));
        assert!(!database_paths_equal(
            Path::new(r"C:\work\one"),
            Path::new(r"C:\work\two")
        ));
    }

    #[test]
    fn removes_only_mixenc_entry_options() {
        assert_eq!(
            remove_entry_options(vec![
                "--compile-commands-dir=C:\\old".to_string(),
                "--path-mappings".to_string(),
                "a=b".to_string(),
                "--mixenc-config".to_string(),
                "state.json".to_string(),
                "--query-driver=x".to_string(),
            ]),
            vec!["--query-driver=x"]
        );
    }
}
