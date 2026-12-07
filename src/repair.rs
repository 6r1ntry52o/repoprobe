//! The small, local repairs that do not build a database or index.

use crate::install::Item;
use crate::model::WorkspaceStatus;
use crate::prepare::{SettingsChange, plan_workspace_settings};
use crate::storage::{absolute, display_path, workspace_list};
use anyhow::{Context, Result};
use jsonc_parser::{CollectOptions, ParseOptions, parse_to_ast};
use serde::Serialize;
use std::fs;
use std::path::{Path, PathBuf};

#[derive(Clone, Debug)]
pub struct Options {
    pub workspace: Option<PathBuf>,
    pub dry_run: bool,
    pub settings: bool,
    pub all_workspaces: bool,
}

#[derive(Clone, Debug, Serialize)]
pub struct Report {
    pub dry_run: bool,
    pub workspace: Option<String>,
    pub bin: String,
    pub items: Vec<Item>,
    pub settings: Vec<SettingsChange>,
}

pub fn run(root: &Path, options: &Options) -> Result<Report> {
    let stable = crate::prepare::stable_bin_change(options.dry_run)?;
    let mut items = vec![Item::new(
        "bin",
        display_path(&stable.path),
        if stable.updated {
            if options.dry_run {
                "planned"
            } else {
                "updated"
            }
        } else {
            "unchanged"
        },
        stable.detail,
    )];
    let files = if let Some(file) = &options.workspace {
        vec![absolute(file)?]
    } else if options.all_workspaces {
        workspace_list(root)?
            .workspaces
            .iter()
            .map(|workspace| PathBuf::from(&workspace.file))
            .collect()
    } else {
        Vec::new()
    };
    let mut settings = Vec::new();
    for file in files {
        if let Some(change) = repair_workspace_jsonc(root, &file, options.dry_run)? {
            settings.push(change);
        }
        if !options.settings {
            continue;
        }
        if parse_workspace_without_status(&file).is_err() {
            continue;
        }
        let entry_needed = workspace_entry_needed(root, &file)?;
        let change = if options.dry_run {
            plan_workspace_settings(root, &file, entry_needed, &stable.path)?
        } else {
            crate::prepare::fix_workspace_settings(root, &file, entry_needed, &stable.path)?
        };
        if let Some(change) = change {
            settings.push(change);
        }
    }
    items.extend(settings.iter().map(|change| {
        Item::new(
            "settings",
            change.file.clone(),
            if options.dry_run {
                "planned"
            } else {
                "updated"
            },
            Some(change.changes.join("; ")),
        )
    }));
    Ok(Report {
        dry_run: options.dry_run,
        workspace: options.workspace.as_deref().map(display_path),
        bin: display_path(&stable.path),
        items,
        settings,
    })
}

fn workspace_entry_needed(root: &Path, file: &Path) -> Result<bool> {
    let (_, paths) = crate::workspace::parse_workspace(file)?;
    for path in paths {
        let Some(settings) = crate::storage::find_repo_setting(root, &path)? else {
            continue;
        };
        let manifest = crate::storage::read_json::<serde_json::Value>(
            &root.join("repos").join(settings.id).join("manifest.json"),
        )
        .unwrap_or(serde_json::Value::Null);
        if manifest["mirror"]["needed"].as_bool() == Some(true) {
            return Ok(true);
        }
    }
    Ok(false)
}

fn parse_workspace_without_status(file: &Path) -> Result<(WorkspaceStatus, Vec<PathBuf>)> {
    crate::workspace::parse_workspace(file)
}

pub fn repair_workspace_jsonc(
    root: &Path,
    file: &Path,
    dry_run: bool,
) -> Result<Option<SettingsChange>> {
    let text =
        fs::read_to_string(file).with_context(|| format!("cannot read {}", file.display()))?;
    if parse_to_ast(&text, &CollectOptions::default(), &ParseOptions::default()).is_ok() {
        return Ok(None);
    }
    let lines = text.split_inclusive('\n').collect::<Vec<_>>();
    let candidate = lines
        .iter()
        .enumerate()
        .find_map(|(index, line)| {
            let value = line.trim();
            if value.is_empty()
                || value.starts_with('"')
                || value.starts_with('{')
                || value.starts_with('[')
                || value.starts_with('}')
                || value.starts_with(']')
                || value.ends_with(',')
                || !in_settings(lines.as_slice(), index)
            {
                return None;
            }
            let previous = previous_nonempty(lines.as_slice(), index)?;
            let next = next_nonempty(lines.as_slice(), index)?;
            (property_line(previous) && previous.trim_end().ends_with(',') && property_line(next))
                .then_some(index)
        })
        .with_context(|| {
            let error =
                match parse_to_ast(&text, &CollectOptions::default(), &ParseOptions::default()) {
                    Err(error) => error.to_string(),
                    Ok(_) => unreachable!("the original parse failed"),
                };
            format!("invalid JSONC in {}: {error}", file.display())
        })?;
    let removed = lines[candidate].trim_end_matches(['\r', '\n']).to_string();
    let updated = lines
        .iter()
        .enumerate()
        .filter_map(|(index, line)| (index != candidate).then_some(*line))
        .collect::<String>();
    let parsed = parse_to_ast(
        &updated,
        &CollectOptions::default(),
        &ParseOptions::default(),
    )
    .with_context(|| format!("invalid JSONC remains in {}", file.display()))?;
    let value: serde_json::Value = parsed
        .value
        .with_context(|| format!("workspace file is empty: {}", file.display()))?
        .into();
    if value
        .get("folders")
        .and_then(serde_json::Value::as_array)
        .is_none()
    {
        anyhow::bail!("workspace has no folders array after repair");
    }
    let backup = if dry_run {
        None
    } else {
        Some(display_path(&crate::prepare::backup(root, file)?))
    };
    if !dry_run {
        crate::prepare::write_text(file, &updated)?;
    }
    Ok(Some(SettingsChange {
        file: display_path(file),
        backup,
        changes: vec![format!(
            "{} 行のはみ出した行を消した: {}",
            candidate + 1,
            removed
        )],
    }))
}

fn property_line(line: &str) -> bool {
    let line = line.trim();
    line.starts_with('"') && line.find("\":").is_some()
}

fn previous_nonempty<'a>(lines: &'a [&str], index: usize) -> Option<&'a str> {
    lines[..index]
        .iter()
        .rev()
        .find(|line| !line.trim().is_empty())
        .copied()
}

fn next_nonempty<'a>(lines: &'a [&str], index: usize) -> Option<&'a str> {
    lines[index + 1..]
        .iter()
        .find(|line| !line.trim().is_empty())
        .copied()
}

fn in_settings(lines: &[&str], candidate: usize) -> bool {
    let mut depth = 0isize;
    let mut inside = false;
    for (index, line) in lines.iter().enumerate() {
        if index == candidate {
            return inside && depth > 0;
        }
        let mut quoted = false;
        let mut escaped = false;
        let mut balance = 0isize;
        let mut string_value = String::new();
        for character in line.chars() {
            if quoted {
                if escaped {
                    escaped = false;
                    string_value.push(character);
                } else if character == '\\' {
                    escaped = true;
                    string_value.push(character);
                } else if character == '"' {
                    quoted = false;
                }
            } else if character == '"' {
                quoted = true;
                string_value.clear();
            } else {
                match character {
                    '{' => balance += 1,
                    '}' => balance -= 1,
                    '/' if line.contains("//") => {}
                    _ => {}
                }
            }
        }
        if line.contains("\"settings\"") && line.contains('{') {
            inside = true;
        }
        if inside {
            depth += balance;
            if depth <= 0 && index > 0 {
                inside = false;
            }
        }
    }
    false
}

pub fn text(report: &Report) -> String {
    let mut output = String::new();
    for item in &report.items {
        output.push_str(&format!(
            "{}\t{}\t{}\n",
            item.state,
            item.part,
            item.detail.as_deref().unwrap_or(&item.target)
        ));
    }
    output
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::tempdir;

    #[test]
    fn repairs_only_a_stray_line_inside_settings() {
        let temp = tempdir().unwrap();
        let file = temp.path().join("broken.code-workspace");
        let original = r#"{
  "folders": [{"path": "repo"}],
  "settings": {
    "files.autoGuessEncoding": true,
    C:\work\repo
    "clangd.arguments": ["--background-index"]
  }
}
"#;
        fs::write(&file, original).unwrap();
        let planned = repair_workspace_jsonc(temp.path(), &file, true)
            .unwrap()
            .unwrap();
        assert_eq!(
            planned.changes,
            vec!["5 行のはみ出した行を消した:     C:\\work\\repo".to_string()]
        );
        assert_eq!(fs::read_to_string(&file).unwrap(), original);
        repair_workspace_jsonc(temp.path(), &file, false)
            .unwrap()
            .unwrap();
        let value = crate::workspace::parse_workspace(&file).unwrap();
        assert_eq!(
            value.0.folders[0].path,
            temp.path().join("repo").display().to_string()
        );
        assert!(Path::new(&temp.path().join("backups")).is_dir());
    }

    #[test]
    fn leaves_other_jsonc_errors_unchanged() {
        let temp = tempdir().unwrap();
        let file = temp.path().join("broken.code-workspace");
        let original = r#"{
  "folders": [{"path": "repo"}],
  "settings": {
    "files.autoGuessEncoding": true
"#;
        fs::write(&file, original).unwrap();
        assert!(repair_workspace_jsonc(temp.path(), &file, false).is_err());
        assert_eq!(fs::read_to_string(&file).unwrap(), original);
    }

    #[cfg(windows)]
    #[test]
    fn replaces_a_broken_stable_bin_junction() {
        let temp = tempdir().unwrap();
        let old = temp.path().join("old-extension");
        let source = temp.path().join("new-extension");
        let link = temp.path().join("home").join("bin");
        fs::create_dir_all(&old).unwrap();
        fs::create_dir_all(&source).unwrap();
        fs::write(source.join("repoprobe.exe"), b"new").unwrap();
        fs::write(source.join("mixenc.exe"), b"new").unwrap();
        fs::create_dir_all(link.parent().unwrap()).unwrap();
        assert!(crate::prepare::make_junction(&link, &old));
        fs::remove_dir_all(&old).unwrap();

        let change = crate::prepare::ensure_stable_bin_at(&link, &source, false).unwrap();
        assert!(change.updated);
        assert_eq!(
            fs::canonicalize(&change.path).unwrap(),
            fs::canonicalize(&source).unwrap()
        );
        assert!(
            change
                .detail
                .as_deref()
                .is_some_and(|detail| detail.contains("切れていた"))
        );
    }
}
