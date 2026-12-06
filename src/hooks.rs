//! The git hooks that keep a repository analysable after git changes its files: `post-checkout`
//! (a branch switch), `post-merge` and `post-rewrite` (a rebase) start `repoprobe fix` for the
//! repository in the background and return at once, so git does not wait for it.
//!
//! Installing touches nothing outside the clone (git does not push `.git/hooks`):
//! - a hook already there is kept (renamed `<hook>.before-repoprobe`) and runs first; its exit
//!   status stays the hook's (a post-checkout's status is the checkout's);
//! - with `core.hooksPath` set (hooks managed by something else), nothing is installed;
//! - `repoprobe hooks uninstall` puts the old hooks back and remembers that this repository
//!   goes without (`repoprobe install` then leaves it alone).

use crate::model::RepoSettings;
use crate::storage::*;
use anyhow::{Context, Result, bail};
use serde::Serialize;
use std::fs;
use std::path::{Path, PathBuf};

pub const HOOKS: [&str; 3] = ["post-checkout", "post-merge", "post-rewrite"];
/// The line that marks a hook as repoprobe's.
pub const MARKER: &str = "# repoprobe hook";
/// What a hook that was there before is renamed to (after the hook's name).
pub const BEFORE: &str = ".before-repoprobe";

#[derive(Clone, Debug, Serialize)]
pub struct HookState {
    pub repo: String,
    pub path: String,
    /// `installed`, `partly`, `absent`, `hooks_path` (core.hooksPath is set), `not_git`, or
    /// `off` (taken out by `hooks uninstall`; `install` leaves it alone).
    pub state: String,
    pub installed: Vec<String>,
    /// Hooks that were there before and run first.
    pub chained: Vec<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub detail: Option<String>,
}

pub fn status(settings: &RepoSettings) -> HookState {
    let repo = Path::new(&settings.path);
    let mut state = HookState {
        repo: settings.id.clone(),
        path: settings.path.clone(),
        state: String::new(),
        installed: Vec::new(),
        chained: Vec::new(),
        detail: None,
    };
    if let Some(path) = hooks_path(repo) {
        state.state = "hooks_path".to_string();
        state.detail = Some(format!(
            "core.hooksPath is {path}: the hooks are managed there, so repoprobe does not install into them"
        ));
        return state;
    }
    let dir = match hooks_dir(repo) {
        Ok(dir) => dir,
        Err(error) => {
            state.state = "not_git".to_string();
            state.detail = Some(format!("{error:#}"));
            return state;
        }
    };
    for hook in HOOKS {
        if is_ours(&dir.join(hook)) {
            state.installed.push(hook.to_string());
        }
        if dir.join(format!("{hook}{BEFORE}")).exists() {
            state.chained.push(hook.to_string());
        }
    }
    state.state = if state.installed.len() == HOOKS.len() {
        "installed"
    } else if !state.installed.is_empty() {
        "partly"
    } else if settings.hooks == Some(false) {
        "off"
    } else {
        "absent"
    }
    .to_string();
    state
}

/// Writes the hooks (again when they are there) that run `exe`.
pub fn install(settings: &RepoSettings, exe: &Path) -> Result<HookState> {
    let repo = Path::new(&settings.path);
    if hooks_path(repo).is_some() {
        return Ok(status(settings));
    }
    let dir = hooks_dir(repo)?;
    fs::create_dir_all(&dir).with_context(|| format!("cannot create {}", dir.display()))?;
    for hook in HOOKS {
        let file = dir.join(hook);
        let before = dir.join(format!("{hook}{BEFORE}"));
        if file.exists() && !is_ours(&file) {
            if before.exists() {
                bail!(
                    "{} and {} are both there; move one away first",
                    display_path(&file),
                    display_path(&before)
                );
            }
            fs::rename(&file, &before)
                .with_context(|| format!("cannot rename {}", display_path(&file)))?;
        }
        let text = script(hook, exe);
        if fs::read_to_string(&file).ok().as_deref() != Some(text.as_str()) {
            fs::write(&file, text)
                .with_context(|| format!("cannot write {}", display_path(&file)))?;
        }
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            fs::set_permissions(&file, fs::Permissions::from_mode(0o755))?;
        }
    }
    Ok(status(settings))
}

/// Removes repoprobe's hooks and puts back the ones that were there before.
pub fn uninstall(settings: &RepoSettings) -> Result<HookState> {
    let repo = Path::new(&settings.path);
    if hooks_path(repo).is_some() {
        return Ok(status(settings));
    }
    let dir = hooks_dir(repo)?;
    for hook in HOOKS {
        let file = dir.join(hook);
        if is_ours(&file) {
            fs::remove_file(&file)
                .with_context(|| format!("cannot remove {}", display_path(&file)))?;
            let before = dir.join(format!("{hook}{BEFORE}"));
            if before.exists() {
                fs::rename(&before, &file)
                    .with_context(|| format!("cannot rename {}", display_path(&before)))?;
            }
        }
    }
    Ok(status(settings))
}

/// Records whether the repository has the hooks by choice (`install` leaves an `off` one alone).
pub fn remember(root: &Path, settings: &RepoSettings, on: bool) -> Result<RepoSettings> {
    let mut settings = settings.clone();
    settings.hooks = Some(on);
    save_repo_settings(root, &settings)?;
    Ok(settings)
}

/// Whether the hooks belong in this registered folder: the top of a git repository (a folder inside
/// one shares its hooks) that has a `.sln` or `.slnx` (otherwise there is nothing to keep current).
pub fn eligible(settings: &RepoSettings) -> std::result::Result<(), String> {
    let repo = Path::new(&settings.path);
    let git = |args: &[&str]| {
        crate::process::command("git")
            .args(args)
            .current_dir(repo)
            .output()
            .ok()
            .filter(|o| o.status.success())
            .map(|o| String::from_utf8_lossy(&o.stdout).trim().to_string())
    };
    if !repo.is_dir() {
        return Err(format!("{} is not there", display_path(repo)));
    }
    let Some(top) = git(&["rev-parse", "--show-toplevel"]) else {
        return Err("not a git repository".to_string());
    };
    if !paths_equal(Path::new(&top), repo) {
        return Err(format!("not the top of its git repository ({top})"));
    }
    if git(&["ls-files", "--", "*.sln", "*.slnx"]).is_none_or(|list| list.is_empty()) {
        return Err("no .sln or .slnx: nothing for the hooks to keep current".to_string());
    }
    Ok(())
}

/// The repoprobe that the hooks run: the stable folder when there is one (it follows the VS Code
/// extension's updates), otherwise this executable.
pub fn hook_executable() -> Result<PathBuf> {
    let name = if cfg!(windows) {
        "repoprobe.exe"
    } else {
        "repoprobe"
    };
    let stable = crate::prepare::stable_bin()?.join(name);
    if stable.is_file() {
        return Ok(stable);
    }
    std::env::current_exe().context("cannot find repoprobe's own path")
}

fn is_ours(hook: &Path) -> bool {
    fs::read(hook).is_ok_and(|bytes| {
        String::from_utf8_lossy(&bytes)
            .lines()
            .any(|line| line.starts_with(MARKER))
    })
}

/// `core.hooksPath`, when set.
fn hooks_path(repo: &Path) -> Option<String> {
    let output = crate::process::command("git")
        .args(["config", "--get", "core.hooksPath"])
        .current_dir(repo)
        .output()
        .ok()?;
    let value = String::from_utf8_lossy(&output.stdout).trim().to_string();
    (output.status.success() && !value.is_empty()).then_some(value)
}

/// The clone's hooks folder (shared by its worktrees).
fn hooks_dir(repo: &Path) -> Result<PathBuf> {
    if !repo.is_dir() {
        bail!("{} is not there", display_path(repo));
    }
    let output = crate::process::command("git")
        .args(["rev-parse", "--git-path", "hooks"])
        .current_dir(repo)
        .output()
        .context("cannot run git (is it on PATH?)")?;
    if !output.status.success() {
        bail!(
            "not a git repository: {}",
            String::from_utf8_lossy(&output.stderr).trim()
        );
    }
    let dir = PathBuf::from(String::from_utf8_lossy(&output.stdout).trim());
    Ok(if dir.is_absolute() {
        dir
    } else {
        repo.join(dir)
    })
}

/// The hook: the one that was there before (its status is kept), then `repoprobe fix` in the
/// background for this repository.
pub fn script(hook: &str, exe: &Path) -> String {
    let exe = exe
        .to_string_lossy()
        .replace('\\', "/")
        .replace('\'', r"'\''");
    // A file checkout ($3 = 0) and an amend change no branch: nothing to do.
    let only = match hook {
        "post-checkout" => "[ \"$3\" = 1 ] || exit $status\n",
        "post-rewrite" => "[ \"$1\" = rebase ] || exit $status\n",
        _ => "",
    };
    format!(
        r#"#!/bin/sh
{MARKER}: keeps this repository's compilation database, mirror and clangd index current
# after git changes its files (repoprobe fix, in the background; git does not wait for it).
# `repoprobe hooks uninstall` removes it and puts back the hook that was here before
# ({hook}{BEFORE}), if any.
status=0
if [ -f "$0{BEFORE}" ]; then
    "$0{BEFORE}" "$@" || status=$?
fi
{only}repoprobe='{exe}'
if [ -f "$repoprobe" ]; then
    "$repoprobe" fix --detach --trigger {hook} --repo "$(git rev-parse --show-toplevel)" >/dev/null 2>&1
fi
exit $status
"#
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_script_calls_the_hook_before_and_filters_events() {
        let text = script(
            "post-checkout",
            Path::new(r"C:\Program Files\it's\repoprobe.exe"),
        );
        assert!(text.starts_with("#!/bin/sh\n"));
        assert!(text.contains(MARKER));
        assert!(text.contains(r#""$0.before-repoprobe" "$@" || status=$?"#));
        assert!(text.contains(r#"[ "$3" = 1 ] || exit $status"#));
        assert!(text.contains(r"repoprobe='C:/Program Files/it'\''s/repoprobe.exe'"));
        assert!(text.contains("--trigger post-checkout"));
        assert!(script("post-rewrite", Path::new("r")).contains(r#"[ "$1" = rebase ]"#));
        assert!(!script("post-merge", Path::new("r")).contains("|| exit $status\n"));
    }
}
