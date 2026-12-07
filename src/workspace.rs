use crate::model::{WorkspaceError, WorkspaceFolder, WorkspaceStatus};
use crate::storage::{
    absolute, display_path, path_key, paths_equal, register_repo, relative_display,
    save_repo_settings,
};
use anyhow::{Context, Result, anyhow, bail};
use jsonc_parser::{CollectOptions, ParseOptions, parse_to_ast};
use serde_json::Value;
use sha2::{Digest, Sha256};
use std::fs;
use std::path::{Path, PathBuf};

pub fn parse_workspace(file: &Path) -> Result<(WorkspaceStatus, Vec<PathBuf>)> {
    let path = absolute(file)?;
    let text =
        fs::read_to_string(&path).with_context(|| format!("cannot read {}", path.display()))?;
    let parsed = parse_to_ast(&text, &CollectOptions::default(), &ParseOptions::default())
        .map_err(|error| anyhow!("invalid JSONC in {}: {error}", path.display()))?
        .value
        .ok_or_else(|| anyhow!("workspace file is empty: {}", path.display()))?;
    let value: serde_json::Value = parsed.into();
    let folders = value
        .get("folders")
        .and_then(Value::as_array)
        .ok_or_else(|| anyhow!("workspace has no folders array: {}", path.display()))?;
    let base = path.parent().unwrap_or_else(|| Path::new(""));
    let mut status_folders = Vec::new();
    let mut paths = Vec::new();
    for folder in folders {
        let folder_path = folder
            .get("path")
            .and_then(Value::as_str)
            .ok_or_else(|| anyhow!("workspace folder is missing a path"))?;
        let folder_path = Path::new(folder_path);
        let resolved = if folder_path.is_absolute() {
            folder_path.to_path_buf()
        } else {
            absolute(&base.join(folder_path))?
        };
        let name = folder
            .get("name")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_string();
        paths.push(resolved.clone());
        status_folders.push(WorkspaceFolder {
            name,
            path: display_path(&resolved),
            repo: None,
        });
    }
    let name = path
        .file_stem()
        .and_then(|value| value.to_str())
        .unwrap_or_default()
        .to_string();
    let mut notes = Vec::new();
    for (folder, path) in status_folders.iter().zip(&paths) {
        if !path.is_dir() {
            notes.push(format!(
                "フォルダが無い: {}（{}）",
                path.display(),
                folders
                    .iter()
                    .find(|value| {
                        value
                            .get("path")
                            .and_then(Value::as_str)
                            .is_some_and(|candidate| {
                                absolute(&base.join(candidate))
                                    .is_ok_and(|resolved| paths_equal(&resolved, path))
                            })
                    })
                    .and_then(|value| value.get("path"))
                    .and_then(Value::as_str)
                    .unwrap_or(&folder.path)
            ));
        }
    }
    if !paths.is_empty() && paths.iter().all(|path| !path.is_dir()) {
        notes.push(
            "フォルダが 1 つも見つからない: 相対パスはこのファイルの場所から解きます（ファイルを写した／移した？）"
                .to_string(),
        );
    }
    if has_compile_commands_dir(&value) {
        notes.push(
            "clangd.arguments contains --compile-commands-dir; a single database cannot serve \
             every folder in a multi-root workspace"
                .to_string(),
        );
    }
    Ok((
        WorkspaceStatus {
            file: display_path(&path),
            name,
            notes,
            folders: status_folders,
            error: None,
        },
        paths,
    ))
}

pub fn workspace_error(file: &Path, message: &str) -> Option<WorkspaceError> {
    if !message.contains("invalid JSONC") {
        return None;
    }
    let line_pattern = regex::Regex::new(r"line\s+(\d+)\s+column\s+(\d+)").expect("valid regex");
    let captures = line_pattern.captures(message)?;
    let line: usize = captures.get(1)?.as_str().parse().ok()?;
    let column: usize = captures.get(2)?.as_str().parse().ok()?;
    let text = fs::read_to_string(file)
        .ok()?
        .lines()
        .nth(line.saturating_sub(1))
        .unwrap_or_default()
        .to_string();
    Some(WorkspaceError {
        message: message.to_string(),
        line,
        column,
        text,
    })
}

pub fn workspace_fingerprint(file: &Path) -> String {
    fs::read(file)
        .ok()
        .map(|bytes| format!("{:x}", Sha256::digest(bytes)))
        .unwrap_or_default()
}

fn has_compile_commands_dir(value: &Value) -> bool {
    value
        .get("settings")
        .and_then(|settings| settings.get("clangd.arguments"))
        .and_then(Value::as_array)
        .is_some_and(|arguments| {
            arguments.iter().any(|argument| {
                argument
                    .as_str()
                    .is_some_and(|text| text.contains("--compile-commands-dir"))
            })
        })
}

pub fn register_workspace(root: &Path, file: &Path) -> Result<WorkspaceStatus> {
    let (mut workspace, paths) = parse_workspace(file)?;
    for (folder, path) in workspace.folders.iter_mut().zip(paths) {
        if path.is_dir() {
            let settings = register_repo(root, &path)?;
            folder.repo = Some(settings.id);
        }
    }
    Ok(workspace)
}

pub fn reload_workspace(root: &Path, file: &Path) -> Result<WorkspaceStatus> {
    let workspace = register_workspace(root, file)?;
    let file = absolute(file)?;
    let mut list = crate::storage::workspace_list(root)?;
    let entry = list
        .workspaces
        .iter_mut()
        .find(|item| paths_equal(Path::new(&item.file), &file))
        .ok_or_else(|| anyhow!("workspace is not registered: {}", file.display()))?;
    entry.file = display_path(&file);
    entry.fingerprint = workspace_fingerprint(&file);
    crate::storage::save_workspace_list(root, &list)?;
    Ok(workspace)
}

pub fn move_repo_setting(root: &Path, id: &str, new_path: &Path) -> Result<()> {
    let old_file = root.join("settings").join(format!("{id}.json"));
    let mut settings: crate::model::RepoSettings = crate::storage::read_json(&old_file)
        .with_context(|| format!("unknown repository '{id}'"))?;
    let absolute = absolute(new_path)?;
    if !absolute.exists() {
        bail!("new repository path does not exist: {}", absolute.display());
    }
    let old_path = settings.path.clone();
    settings.path = display_path(&absolute);
    save_repo_settings(root, &settings)?;
    let repo_dir = root.join("repos").join(id);
    std::fs::create_dir_all(repo_dir.join("cache"))?;
    crate::storage::write_json_atomic(
        &repo_dir.join("repo.json"),
        &crate::model::RepoFile {
            format_version: crate::model::FORMAT_VERSION,
            id: id.to_string(),
            path: settings.path.clone(),
        },
    )?;
    let moved_file = repo_dir.join("cache/moved-from.json");
    let mut moved: Vec<String> = if moved_file.exists() {
        crate::storage::read_json(&moved_file)?
    } else {
        Vec::new()
    };
    if !moved
        .iter()
        .any(|path| paths_equal(Path::new(path), Path::new(&old_path)))
    {
        moved.push(old_path);
    }
    crate::storage::write_json_atomic(&moved_file, &moved)?;
    Ok(())
}

pub fn folder_is_registered(
    settings: &[crate::model::RepoSettings],
    path: &Path,
) -> Option<String> {
    settings
        .iter()
        .find(|setting| paths_equal(Path::new(&setting.path), path))
        .map(|setting| setting.id.clone())
}

pub fn moved_from(root: &Path, id: &str) -> Vec<PathBuf> {
    let file = root.join("repos").join(id).join("cache/moved-from.json");
    crate::storage::read_json::<Vec<String>>(&file)
        .unwrap_or_default()
        .into_iter()
        .map(PathBuf::from)
        .collect()
}

pub fn path_under(a: &Path, b: &Path) -> bool {
    let a = path_key(a);
    let b = path_key(b);
    a == b
        || (a.len() > b.len()
            && a.starts_with(&b)
            && a.as_bytes()
                .get(b.len())
                .is_some_and(|byte| *byte == b'\\' || *byte == b'/'))
}

pub fn slash_relative(base: &Path, path: &Path) -> String {
    relative_display(
        path.strip_prefix(base)
            .expect("path_under should be checked by callers"),
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::tempdir;

    #[test]
    fn parses_jsonc_names_and_resolves_folder_paths() {
        let temp = tempdir().unwrap();
        let workspace_dir = temp.path().join("ws");
        fs::create_dir_all(&workspace_dir).unwrap();
        let relative = temp.path().join("relative");
        fs::create_dir(&relative).unwrap();
        let absolute = temp.path().join("absolute");
        fs::create_dir(&absolute).unwrap();
        let file = workspace_dir.join("sample.code-workspace");
        fs::write(
            &file,
            format!(
                r#"{{
                  // comment
                  "folders": [
                    {{"name":"Relative","path":"../relative"}},
                    {{"path":{}}}
                  ],
                }}"#,
                serde_json::to_string(&absolute).unwrap()
            ),
        )
        .unwrap();
        let (workspace, paths) = parse_workspace(&file).unwrap();
        assert_eq!(workspace.name, "sample");
        assert_eq!(workspace.folders[0].name, "Relative");
        assert_eq!(workspace.folders[1].name, "");
        assert_eq!(path_key(&paths[0]), path_key(&relative));
        assert_eq!(path_key(&paths[1]), path_key(&absolute));
    }

    #[test]
    fn extracts_a_jsonc_error_location_and_line() {
        let temp = tempdir().unwrap();
        let file = temp.path().join("broken.code-workspace");
        fs::write(
            &file,
            "{\n  \"folders\": [],\n  bad path\n  \"settings\": {}\n}",
        )
        .unwrap();
        let message = parse_workspace(&file).unwrap_err().to_string();
        let error = workspace_error(&file, &message).expect("structured JSONC error");
        assert_eq!(error.line, 3);
        assert_eq!(error.text, "  bad path");
    }

    #[test]
    fn copied_workspace_explains_missing_relative_folders() {
        let temp = tempdir().unwrap();
        let file = temp.path().join("copied.code-workspace");
        fs::write(
            &file,
            r#"{ "folders": [ { "path": "src\\repo-a" }, { "path": "..\\repo-b" } ] }"#,
        )
        .unwrap();
        let (workspace, paths) = parse_workspace(&file).unwrap();
        assert!(
            workspace
                .notes
                .iter()
                .any(|note| note.contains("フォルダが無い") && note.contains("src\\repo-a"))
        );
        assert!(
            workspace
                .notes
                .iter()
                .any(|note| note.contains("フォルダが 1 つも見つからない"))
        );
        assert!(paths.iter().all(|path| !path.is_dir()));
    }

    #[test]
    fn reload_registers_new_folders_without_deleting_old_repository_data() {
        let temp = tempdir().unwrap();
        let root = temp.path().join("state");
        let workspace_dir = temp.path().join("workspaces");
        let old = temp.path().join("old");
        let new = temp.path().join("new");
        fs::create_dir_all(root.join("settings")).unwrap();
        fs::create_dir_all(&workspace_dir).unwrap();
        fs::create_dir_all(&old).unwrap();
        fs::create_dir_all(&new).unwrap();
        let file = workspace_dir.join("sample.code-workspace");
        fs::write(&file, r#"{ "folders": [ { "path": "../old" } ] }"#).unwrap();
        let status = register_workspace(&root, &file).unwrap();
        let old_id = status.folders[0].repo.clone().unwrap();
        let mut list = crate::model::WorkspaceList::default();
        list.workspaces
            .push(crate::storage::registered_workspace(&file));
        crate::storage::save_workspace_list(&root, &list).unwrap();

        fs::write(&file, r#"{ "folders": [ { "path": "../new" } ] }"#).unwrap();
        let reloaded = reload_workspace(&root, &file).unwrap();
        assert_ne!(reloaded.folders[0].repo.as_deref(), Some(old_id.as_str()));
        assert!(
            root.join("settings")
                .join(format!("{old_id}.json"))
                .is_file()
        );
    }
}
