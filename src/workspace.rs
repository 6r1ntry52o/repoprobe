use crate::model::{WorkspaceFolder, WorkspaceStatus};
use crate::storage::{
    absolute, display_path, path_key, paths_equal, register_repo, relative_display,
    save_repo_settings,
};
use anyhow::{Context, Result, anyhow, bail};
use jsonc_parser::{CollectOptions, ParseOptions, parse_to_ast};
use serde_json::Value;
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
        },
        paths,
    ))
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
        let settings = register_repo(root, &path)?;
        folder.repo = Some(settings.id);
    }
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
}
