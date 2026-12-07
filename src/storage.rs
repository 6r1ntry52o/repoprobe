use crate::model::{
    FORMAT_VERSION, GlobalSettings, Policy, PolicySetting, RegisteredWorkspace, RepoFile,
    RepoSettings, RootFile, WorkspaceList,
};
#[cfg(windows)]
use anyhow::anyhow;
use anyhow::{Context, Result, bail};
use chrono::Local;
use sha2::{Digest, Sha256};
use std::fs;
use std::io::Write;
use std::path::{Component, Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

pub fn now_rfc3339() -> String {
    Local::now().to_rfc3339_opts(chrono::SecondsFormat::Millis, false)
}

pub fn home_dir() -> Result<PathBuf> {
    if let Some(value) = std::env::var_os("REPOPROBE_HOME") {
        return Ok(PathBuf::from(value));
    }
    #[cfg(windows)]
    {
        if let Some(value) = std::env::var_os("LOCALAPPDATA") {
            return Ok(PathBuf::from(value).join("repoprobe"));
        }
    }
    if let Some(value) = std::env::var_os("XDG_DATA_HOME") {
        return Ok(PathBuf::from(value).join("repoprobe"));
    }
    if let Some(value) = std::env::var_os("HOME") {
        return Ok(PathBuf::from(value)
            .join(".local")
            .join("share")
            .join("repoprobe"));
    }
    bail!("cannot determine repoprobe home")
}

pub fn root_dir() -> Result<PathBuf> {
    let home = home_dir()?;
    let root_file = home.join("root.json");
    if root_file.exists() {
        let file: RootFile = read_json(&root_file)
            .with_context(|| format!("cannot read {}", root_file.display()))?;
        if file.format_version != FORMAT_VERSION {
            bail!(
                "unsupported root.json format_version {}",
                file.format_version
            );
        }
        Ok(PathBuf::from(file.root))
    } else {
        Ok(home)
    }
}

pub fn set_root(path: &Path) -> Result<PathBuf> {
    let home = home_dir()?;
    fs::create_dir_all(&home)?;
    let root = absolute(path)?;
    write_json_atomic(
        &home.join("root.json"),
        &RootFile {
            format_version: FORMAT_VERSION,
            root: display_path(&root),
        },
    )?;
    Ok(root)
}

pub fn ensure_layout(root: &Path) -> Result<()> {
    fs::create_dir_all(root.join("settings"))?;
    fs::create_dir_all(root.join("run"))?;
    fs::create_dir_all(root.join("repos"))?;
    let settings = root.join("settings/settings.json");
    if !settings.exists() {
        write_json_atomic(&settings, &GlobalSettings::default())?;
    }
    let workspaces = root.join("settings/workspaces.json");
    if !workspaces.exists() {
        write_json_atomic(&workspaces, &WorkspaceList::default())?;
    }
    Ok(())
}

pub fn global_settings(root: &Path) -> Result<GlobalSettings> {
    let file = root.join("settings/settings.json");
    if file.exists() {
        read_json(&file)
    } else {
        Ok(GlobalSettings::default())
    }
}

pub fn workspace_list(root: &Path) -> Result<WorkspaceList> {
    let file = root.join("settings/workspaces.json");
    if file.exists() {
        read_json(&file)
    } else {
        Ok(WorkspaceList::default())
    }
}

pub fn save_workspace_list(root: &Path, value: &WorkspaceList) -> Result<()> {
    write_json_atomic(&root.join("settings/workspaces.json"), value)
}

pub fn all_repo_settings(root: &Path) -> Result<Vec<RepoSettings>> {
    let mut settings = Vec::new();
    let settings_dir = root.join("settings");
    if !settings_dir.exists() {
        return Ok(settings);
    }
    for entry in fs::read_dir(settings_dir)? {
        let entry = entry?;
        let path = entry.path();
        let name = path.file_name().and_then(|x| x.to_str()).unwrap_or("");
        if name == "settings.json" || name == "workspaces.json" || name.ends_with(".mixenc.json") {
            continue;
        }
        if path.extension().and_then(|x| x.to_str()) == Some("json") {
            settings
                .push(read_json(&path).with_context(|| format!("cannot read {}", path.display()))?);
        }
    }
    settings.sort_by(|a, b| a.id.cmp(&b.id));
    Ok(settings)
}

pub fn find_repo_setting(root: &Path, path: &Path) -> Result<Option<RepoSettings>> {
    let key = path_key(path);
    Ok(all_repo_settings(root)?
        .into_iter()
        .find(|item| path_key(Path::new(&item.path)) == key))
}

pub fn save_repo_settings(root: &Path, settings: &RepoSettings) -> Result<()> {
    write_json_atomic(
        &root.join("settings").join(format!("{}.json", settings.id)),
        settings,
    )
}

pub fn register_repo(root: &Path, path: &Path) -> Result<RepoSettings> {
    let absolute = absolute(path)?;
    if let Some(existing) = find_repo_setting(root, &absolute)? {
        return Ok(existing);
    }
    let id = repository_id(&absolute);
    let settings = RepoSettings {
        format_version: FORMAT_VERSION,
        id: id.clone(),
        path: display_path(&absolute),
        skip_folders: Vec::new(),
        units: Default::default(),
        patterns: Default::default(),
        seen: Vec::new(),
        hooks: None,
    };
    save_repo_settings(root, &settings)?;
    let repo_dir = root.join("repos").join(&id);
    fs::create_dir_all(repo_dir.join("cache"))?;
    write_json_atomic(
        &repo_dir.join("repo.json"),
        &RepoFile {
            format_version: FORMAT_VERSION,
            id,
            path: settings.path.clone(),
        },
    )?;
    Ok(settings)
}

pub fn repository_id(path: &Path) -> String {
    let folder = path
        .file_name()
        .and_then(|value| value.to_str())
        .unwrap_or("repo")
        .chars()
        .take(12)
        .map(|character| {
            if character <= '\u{1f}'
                || "<>:\"/\\|?*".contains(character)
                || matches!(character, '\u{007f}')
            {
                '_'
            } else {
                character
            }
        })
        .collect::<String>();
    let folder = folder.trim_end_matches([' ', '.']);
    let folder = if folder.is_empty() { "_" } else { folder };
    let mut hasher = Sha256::new();
    hasher.update(path_key(path).as_bytes());
    let hash = format!("{:x}", hasher.finalize());
    format!("{folder}-{}", &hash[..6])
}

pub fn path_key(path: &Path) -> String {
    let absolute = if path.is_absolute() {
        path.to_path_buf()
    } else {
        std::env::current_dir()
            .map(|cwd| cwd.join(path))
            .unwrap_or_else(|_| path.to_path_buf())
    };
    let mut value = display_path(&absolute);
    #[cfg(windows)]
    {
        value = value.to_lowercase();
    }
    while value.len() > 1 && (value.ends_with('\\') || value.ends_with('/')) {
        value.pop();
    }
    #[cfg(windows)]
    {
        value = value.strip_prefix("\\\\?\\").unwrap_or(&value).to_string();
    }
    value
}

pub fn paths_equal(left: &Path, right: &Path) -> bool {
    path_key(left) == path_key(right)
}

pub fn display_path(path: &Path) -> String {
    #[cfg(windows)]
    {
        let value = path.to_string_lossy().replace('/', "\\");
        value.strip_prefix("\\\\?\\").unwrap_or(&value).to_string()
    }
    #[cfg(not(windows))]
    path.to_string_lossy().replace('\\', "/")
}

pub fn relative_display(path: &Path) -> String {
    path.to_string_lossy().replace('\\', "/")
}

pub fn absolute(path: &Path) -> Result<PathBuf> {
    if path.is_absolute() {
        return Ok(normalize_path(path));
    }
    if path.exists() {
        return Ok(normalize_path(&fs::canonicalize(path)?));
    }
    let cwd = std::env::current_dir()?;
    Ok(normalize_path(&cwd.join(path)))
}

pub fn normalize_path(path: &Path) -> PathBuf {
    let mut result = PathBuf::new();
    for component in path.components() {
        match component {
            Component::CurDir => {}
            Component::ParentDir => {
                result.pop();
            }
            other => result.push(other.as_os_str()),
        }
    }
    result
}

pub fn read_json<T: serde::de::DeserializeOwned>(path: &Path) -> Result<T> {
    let text = fs::read_to_string(path)?;
    Ok(serde_json::from_str(&text)?)
}

pub fn write_json_atomic<T: serde::Serialize>(path: &Path, value: &T) -> Result<()> {
    let mut bytes = serde_json::to_vec_pretty(value)?;
    bytes.push(b'\n');
    write_bytes_atomic(path, &bytes)
}

pub fn write_json_atomic_if_changed<T: serde::Serialize>(path: &Path, value: &T) -> Result<()> {
    let mut bytes = serde_json::to_vec_pretty(value)?;
    bytes.push(b'\n');
    if fs::read(path).ok().as_deref() == Some(bytes.as_slice()) {
        return Ok(());
    }
    write_bytes_atomic(path, &bytes)
}

fn write_bytes_atomic(path: &Path, bytes: &[u8]) -> Result<()> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)?;
    }
    let temp = unique_temp(path);
    let result = (|| -> Result<()> {
        let mut file = fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&temp)?;
        file.write_all(bytes)?;
        file.sync_all()?;
        replace_file(&temp, path)?;
        Ok(())
    })();
    if result.is_err() {
        let _ = fs::remove_file(&temp);
    }
    result
}

fn unique_temp(path: &Path) -> PathBuf {
    let name = path.file_name().and_then(|x| x.to_str()).unwrap_or("file");
    let nonce = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_nanos();
    path.with_file_name(format!(".{name}.{}.{}.tmp", std::process::id(), nonce))
}

#[cfg(not(windows))]
fn replace_file(source: &Path, destination: &Path) -> Result<()> {
    fs::rename(source, destination)?;
    Ok(())
}

#[cfg(windows)]
fn replace_file(source: &Path, destination: &Path) -> Result<()> {
    use std::os::windows::ffi::OsStrExt;

    #[link(name = "Kernel32")]
    unsafe extern "system" {
        fn MoveFileExW(existing: *const u16, new: *const u16, flags: u32) -> i32;
    }

    let source: Vec<u16> = source.as_os_str().encode_wide().chain(Some(0)).collect();
    let destination: Vec<u16> = destination
        .as_os_str()
        .encode_wide()
        .chain(Some(0))
        .collect();
    const MOVEFILE_REPLACE_EXISTING: u32 = 0x1;
    const MOVEFILE_WRITE_THROUGH: u32 = 0x8;
    const ERROR_ACCESS_DENIED: i32 = 5;
    const ERROR_SHARING_VIOLATION: i32 = 32;
    for attempt in 0..=20 {
        // SAFETY: both buffers are NUL-terminated and remain alive for the call.
        let result = unsafe {
            MoveFileExW(
                source.as_ptr(),
                destination.as_ptr(),
                MOVEFILE_REPLACE_EXISTING | MOVEFILE_WRITE_THROUGH,
            )
        };
        if result != 0 {
            return Ok(());
        }
        let error = std::io::Error::last_os_error();
        let retry = matches!(
            error.raw_os_error(),
            Some(ERROR_ACCESS_DENIED | ERROR_SHARING_VIOLATION)
        );
        if !retry || attempt == 20 {
            return Err(anyhow!(
                "cannot atomically replace {}: {}",
                String::from_utf16_lossy(&destination[..destination.len() - 1]),
                error
            ));
        }
        std::thread::sleep(std::time::Duration::from_millis(50));
    }
    Ok(())
}

pub fn resolve_setting(root: &Path, repository: &str) -> Result<RepoSettings> {
    let settings = all_repo_settings(root)?;
    if let Some(found) = settings.iter().find(|item| item.id == repository) {
        return Ok(found.clone());
    }
    let key = path_key(Path::new(repository));
    if let Some(found) = settings
        .iter()
        .find(|item| path_key(Path::new(&item.path)) == key)
    {
        return Ok(found.clone());
    }
    let candidates: Vec<_> = settings
        .iter()
        .filter(|item| {
            Path::new(&item.path)
                .file_name()
                .and_then(|x| x.to_str())
                .is_some_and(|name| name.eq(repository))
        })
        .collect();
    match candidates.as_slice() {
        [found] => Ok((*found).clone()),
        [] => bail!("unknown repository '{repository}'"),
        _ => bail!(
            "repository name '{repository}' is ambiguous: {}",
            candidates
                .iter()
                .map(|item| item.id.as_str())
                .collect::<Vec<_>>()
                .join(", ")
        ),
    }
}

pub fn set_policy(
    settings: &mut RepoSettings,
    unit: &str,
    pattern: Option<&str>,
    policy: Policy,
    reason: Option<String>,
) -> Result<()> {
    let map = if pattern.is_some() {
        &mut settings.patterns
    } else {
        &mut settings.units
    };
    let key = match pattern {
        Some(profile) => format!("{unit}|{profile}"),
        None => unit.to_string(),
    };
    map.insert(key.clone(), PolicySetting { policy, reason });
    if !settings.seen.contains(&key) {
        settings.seen.push(key);
    }
    Ok(())
}

pub fn registered_workspace(file: &Path) -> RegisteredWorkspace {
    RegisteredWorkspace {
        file: display_path(file),
        added_at: now_rfc3339(),
        fingerprint: crate::workspace::workspace_fingerprint(file),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::BTreeMap;
    use tempfile::tempdir;

    #[test]
    fn repository_ids_are_unicode_safe_and_path_specific() {
        let first = repository_id(Path::new(r"C:\src\とても長いリポジトリ名\リポA"));
        let second = repository_id(Path::new(r"C:\other\リポA"));
        assert!(first.contains('-'));
        let prefix = Path::new(r"C:\src\とても長いリポジトリ名\リポA")
            .file_name()
            .unwrap()
            .to_string_lossy();
        assert_eq!(
            first.split_once('-').unwrap().0,
            prefix.chars().take(12).collect::<String>()
        );
        assert_ne!(repository_id(Path::new(r"C:\src\リポA")), second);
        assert!(
            repository_id(Path::new(r"C:\src\bad<name"))
                .split_once('-')
                .unwrap()
                .0
                .contains('_')
        );
    }

    #[test]
    fn atomic_writes_replace_json_without_temp_files() {
        let temp = tempdir().unwrap();
        let file = temp.path().join("value.json");
        write_json_atomic(&file, &serde_json::json!({"value": 1})).unwrap();
        write_json_atomic(&file, &serde_json::json!({"value": 2})).unwrap();
        let value: serde_json::Value = read_json(&file).unwrap();
        assert_eq!(value["value"], 2);
        assert_eq!(fs::read_dir(temp.path()).unwrap().count(), 1);
    }

    #[test]
    fn repository_settings_skip_mixenc_sidecars() {
        let temp = tempdir().unwrap();
        let settings_dir = temp.path().join("settings");
        fs::create_dir_all(&settings_dir).unwrap();
        fs::write(settings_dir.join("repo.mixenc.json"), "{ malformed").unwrap();
        fs::write(
            settings_dir.join("repo.json"),
            serde_json::to_vec(&RepoSettings {
                format_version: FORMAT_VERSION,
                id: "repo".to_string(),
                path: temp.path().to_string_lossy().to_string(),
                skip_folders: Vec::new(),
                units: BTreeMap::new(),
                patterns: BTreeMap::new(),
                seen: Vec::new(),
                hooks: None,
            })
            .unwrap(),
        )
        .unwrap();
        assert_eq!(all_repo_settings(temp.path()).unwrap().len(), 1);
        fs::write(settings_dir.join("broken.json"), "{ malformed").unwrap();
        assert!(all_repo_settings(temp.path()).is_err());
    }

    #[test]
    fn policy_resolution_prefers_pattern_and_marks_seen() {
        let mut settings = RepoSettings {
            format_version: 1,
            id: "repo-id".to_string(),
            path: "C:\\repo".to_string(),
            skip_folders: Vec::new(),
            units: Default::default(),
            patterns: Default::default(),
            seen: Vec::new(),
            hooks: None,
        };
        set_policy(
            &mut settings,
            "Demo.sln",
            None,
            Policy::Hidden,
            Some("rare".to_string()),
        )
        .unwrap();
        set_policy(
            &mut settings,
            "Demo.sln",
            Some("Debug|x64"),
            Policy::Target,
            None,
        )
        .unwrap();
        assert!(settings.units.contains_key("Demo.sln"));
        assert!(settings.patterns.contains_key("Demo.sln|Debug|x64"));
        assert!(settings.seen.contains(&"Demo.sln|Debug|x64".to_string()));
    }
}
