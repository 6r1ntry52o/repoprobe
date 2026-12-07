//! `repoprobe install`: one command that installs or updates what makes repoprobe work for the
//! editors and the agents on this PC, and `--remove` takes it out again. Running it again is
//! safe: what is already right stays as it is.
//!
//! - `bin`: the stable folder of the tools (`%LOCALAPPDATA%\repoprobe\bin`, a link to the
//!   extension's bundled repoprobe, lazymsbuild and mixenc, at the versions repoprobe pins);
//! - `vscode`: the VS Code extension, from a VSIX (`--vsix`);
//! - `hooks`: the git hooks of every repository of the registered workspaces (not of one taken
//!   out with `repoprobe hooks uninstall`);
//! - `skill`: the agent skill for Claude Code and Copilot (`~/.claude/skills/repoprobe` and
//!   `~/.copilot/skills/repoprobe`, where those tools keep their settings);
//! - `mcp`: the MCP server for Claude Code, Copilot CLI and VS Code (user level);
//! - `nvim`: the Neovim plugin files (`%LOCALAPPDATA%\repoprobe\nvim`; the config loads them).

use crate::hooks;
use crate::model::RepoSettings;
use crate::process::command;
use crate::storage::*;
use anyhow::{Context, Result, bail};
use serde::Serialize;
use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Stdio;

pub const PARTS: [&str; 6] = ["bin", "vscode", "hooks", "skill", "mcp", "nvim"];

pub const SKILL: &str = include_str!("../skills/repoprobe/SKILL.md");

/// The Neovim plugin, by its path under `editors/nvim`.
const NVIM: [(&str, &str); 7] = [
    ("README.md", include_str!("../editors/nvim/README.md")),
    (
        "lua/repoprobe/cli.lua",
        include_str!("../editors/nvim/lua/repoprobe/cli.lua"),
    ),
    (
        "lua/repoprobe/init.lua",
        include_str!("../editors/nvim/lua/repoprobe/init.lua"),
    ),
    (
        "lua/repoprobe/lsp.lua",
        include_str!("../editors/nvim/lua/repoprobe/lsp.lua"),
    ),
    (
        "lua/repoprobe/path.lua",
        include_str!("../editors/nvim/lua/repoprobe/path.lua"),
    ),
    (
        "lua/repoprobe/select.lua",
        include_str!("../editors/nvim/lua/repoprobe/select.lua"),
    ),
    (
        "lua/repoprobe/status.lua",
        include_str!("../editors/nvim/lua/repoprobe/status.lua"),
    ),
];

#[derive(Clone, Debug, Default)]
pub struct Options {
    pub dry_run: bool,
    pub remove: bool,
    pub vsix: Option<PathBuf>,
    /// Only these parts (empty: all).
    pub only: Vec<String>,
}

#[derive(Clone, Debug, Serialize)]
pub struct Report {
    pub remove: bool,
    pub dry_run: bool,
    pub bin: String,
    pub tools: BTreeMap<String, String>,
    pub items: Vec<Item>,
    pub next: Vec<String>,
}

#[derive(Clone, Debug, Serialize)]
pub struct Item {
    pub part: String,
    pub target: String,
    /// `installed`, `updated`, `unchanged`, `removed`, `absent`, `planned`, `skipped`, `failed`.
    pub state: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub detail: Option<String>,
}

impl Item {
    pub(crate) fn new(
        part: &str,
        target: impl Into<String>,
        state: &str,
        detail: Option<String>,
    ) -> Self {
        Self {
            part: part.to_string(),
            target: target.into(),
            state: state.to_string(),
            detail,
        }
    }
}

pub fn run(root: &Path, options: &Options) -> Result<Report> {
    for part in &options.only {
        if !PARTS.contains(&part.as_str()) {
            bail!("unknown part '{part}' (parts: {})", PARTS.join(", "));
        }
    }
    let wanted =
        |part: &str| options.only.is_empty() || options.only.iter().any(|item| item == part);
    let bin_change = if options.remove {
        None
    } else {
        Some(crate::prepare::stable_bin_change(options.dry_run)?)
    };
    let bin = if let Some(change) = &bin_change {
        change.path.clone()
    } else {
        std::env::current_exe()?
            .parent()
            .context("repoprobe has no folder")?
            .to_path_buf()
    };
    let mut report = Report {
        remove: options.remove,
        dry_run: options.dry_run,
        bin: display_path(&bin),
        tools: tool_versions(&bin),
        items: Vec::new(),
        next: Vec::new(),
    };
    if wanted("bin") {
        report.items.push(Item::new(
            "bin",
            display_path(&bin),
            if options.remove {
                "skipped"
            } else if bin_change.as_ref().is_some_and(|change| change.updated) {
                if options.dry_run {
                    "planned"
                } else {
                    "updated"
                }
            } else {
                "unchanged"
            },
            bin_change
                .as_ref()
                .and_then(|change| change.detail.clone())
                .or_else(|| {
                    Some(if options.remove {
                        "the stable folder goes with the VS Code extension".to_string()
                    } else {
                        "lazymsbuild and mixenc are the ones next to repoprobe".to_string()
                    })
                }),
        ));
    }
    if wanted("vscode") {
        report.items.push(vscode(options));
    }
    if wanted("hooks") {
        report.items.extend(all_hooks(root, options)?);
    }
    if wanted("skill") {
        report.items.extend(skill(options));
    }
    if wanted("mcp") {
        report.items.extend(crate::mcp::register(&bin, options));
    }
    if wanted("nvim") {
        report.items.push(nvim(options)?);
    }
    if report
        .items
        .iter()
        .any(|item| item.part == "nvim" && item.state != "skipped" && !options.remove)
    {
        let dir = nvim_dir()?;
        report.next.push(format!(
            "Neovim: load the plugin from {} (lazy.nvim: {{ dir = [[{}]], config = function() require(\"repoprobe\").setup() end }})",
            display_path(&dir),
            display_path(&dir)
        ));
    }
    if report
        .items
        .iter()
        .any(|item| item.part == "mcp" && matches!(item.state.as_str(), "installed" | "updated"))
    {
        report.next.push(
            "agents: a new session (Claude Code, Copilot CLI) or a reloaded VS Code window starts the repoprobe MCP server".to_string(),
        );
    }
    for item in &report.items {
        if item.state == "failed" {
            report.next.push(format!(
                "{} {}: {}",
                item.part,
                item.target,
                item.detail.as_deref().unwrap_or("failed")
            ));
        }
    }
    Ok(report)
}

fn tool_versions(bin: &Path) -> BTreeMap<String, String> {
    let mut tools = BTreeMap::new();
    tools.insert("repoprobe".to_string(), crate::VERSION.to_string());
    for name in ["lazymsbuild", "mixenc"] {
        let exe = bin.join(if cfg!(windows) {
            format!("{name}.exe")
        } else {
            name.to_string()
        });
        let version = command(&exe)
            .arg("--version")
            .stderr(Stdio::null())
            .output()
            .ok()
            .filter(|output| output.status.success())
            .map(|output| String::from_utf8_lossy(&output.stdout).trim().to_string())
            .unwrap_or_else(|| "not next to repoprobe".to_string());
        tools.insert(name.to_string(), version);
    }
    tools
}

fn vscode(options: &Options) -> Item {
    let Some(vsix) = &options.vsix else {
        let inside = std::env::current_exe()
            .ok()
            .and_then(|exe| exe.parent().map(Path::to_path_buf))
            .is_some_and(|dir| {
                let text = dir.to_string_lossy().to_lowercase().replace('/', "\\");
                text.contains("\\extensions\\") && text.contains("repoprobe")
            });
        return Item::new(
            "vscode",
            "repoprobe extension",
            if inside { "unchanged" } else { "skipped" },
            Some(if inside {
                "this repoprobe is the extension's own".to_string()
            } else {
                "give --vsix FILE to install the extension".to_string()
            }),
        );
    };
    let target = display_path(vsix);
    if options.dry_run {
        return Item::new("vscode", target, "planned", None);
    }
    let code = if cfg!(windows) { "code.cmd" } else { "code" };
    let mut run = command(code);
    if options.remove {
        run.args(["--uninstall-extension", "6r1ntry52o.repoprobe"]);
    } else {
        run.arg("--install-extension").arg(vsix).arg("--force");
    }
    match run.output() {
        Ok(output) if output.status.success() => Item::new(
            "vscode",
            target,
            if options.remove {
                "removed"
            } else {
                "installed"
            },
            Some("reload the VS Code windows".to_string()),
        ),
        Ok(output) => Item::new(
            "vscode",
            target,
            "failed",
            Some(String::from_utf8_lossy(&output.stderr).trim().to_string()),
        ),
        Err(error) => Item::new(
            "vscode",
            target,
            "failed",
            Some(format!("cannot run {code} (is VS Code on PATH?): {error}")),
        ),
    }
}

fn all_hooks(root: &Path, options: &Options) -> Result<Vec<Item>> {
    let mut items = Vec::new();
    let exe = hooks::hook_executable()?;
    let mut seen: Vec<String> = Vec::new();
    let mut repos: Vec<RepoSettings> = Vec::new();
    for workspace in workspace_list(root)?.workspaces {
        let Ok((_, folders)) = crate::workspace::parse_workspace(Path::new(&workspace.file)) else {
            continue;
        };
        for folder in folders {
            if let Some(settings) = find_repo_setting(root, &folder)?
                && !seen.contains(&settings.id)
            {
                seen.push(settings.id.clone());
                repos.push(settings);
            }
        }
    }
    if repos.is_empty() {
        items.push(Item::new(
            "hooks",
            "registered repositories",
            "skipped",
            Some("no registered workspace yet (repoprobe prepare registers one)".to_string()),
        ));
    }
    for settings in repos {
        let before = hooks::status(&settings);
        let target = settings.path.clone();
        if !options.remove
            && let Err(reason) = hooks::eligible(&settings)
        {
            items.push(Item::new("hooks", target, "skipped", Some(reason)));
            continue;
        }
        if !options.remove && settings.hooks == Some(false) {
            items.push(Item::new(
                "hooks",
                target,
                "skipped",
                Some("taken out with repoprobe hooks uninstall (repoprobe hooks install REPO puts them back)".to_string()),
            ));
            continue;
        }
        if matches!(before.state.as_str(), "hooks_path" | "not_git") {
            items.push(Item::new("hooks", target, "skipped", before.detail));
            continue;
        }
        if options.dry_run {
            items.push(Item::new("hooks", target, "planned", Some(before.state)));
            continue;
        }
        let result = if options.remove {
            hooks::uninstall(&settings)
        } else {
            let unchanged = before.state == "installed"
                && hooks::HOOKS
                    .iter()
                    .all(|hook| hook_text_is(&settings, hook, &hooks::script(hook, &exe)));
            if unchanged {
                items.push(Item::new("hooks", target, "unchanged", None));
                continue;
            }
            hooks::install(&settings, &exe)
        };
        items.push(match result {
            Ok(after) => Item::new(
                "hooks",
                target,
                match (options.remove, before.state.as_str()) {
                    (true, "absent" | "off") => "absent",
                    (true, _) => "removed",
                    (false, "absent" | "off") => "installed",
                    (false, _) => "updated",
                },
                (!after.chained.is_empty())
                    .then(|| format!("runs first: {}", after.chained.join(", "))),
            ),
            Err(error) => Item::new("hooks", target, "failed", Some(format!("{error:#}"))),
        });
    }
    Ok(items)
}

fn hook_text_is(settings: &RepoSettings, hook: &str, text: &str) -> bool {
    let output = command("git")
        .args(["rev-parse", "--git-path", "hooks"])
        .current_dir(&settings.path)
        .output();
    let Ok(output) = output else {
        return false;
    };
    let dir = PathBuf::from(String::from_utf8_lossy(&output.stdout).trim());
    let dir = if dir.is_absolute() {
        dir
    } else {
        Path::new(&settings.path).join(dir)
    };
    fs::read_to_string(dir.join(hook)).is_ok_and(|current| current == text)
}

/// `~` of the person (USERPROFILE on Windows).
pub fn user_home() -> Option<PathBuf> {
    std::env::var_os("USERPROFILE")
        .or_else(|| std::env::var_os("HOME"))
        .map(PathBuf::from)
}

/// Claude Code's settings folder, when Claude Code is there.
pub fn claude_home() -> Option<PathBuf> {
    let dir = match std::env::var_os("CLAUDE_CONFIG_DIR") {
        Some(dir) => PathBuf::from(dir),
        None => user_home()?.join(".claude"),
    };
    dir.is_dir().then_some(dir)
}

/// Copilot CLI's settings folder, when Copilot CLI is there.
pub fn copilot_home() -> Option<PathBuf> {
    let dir = match std::env::var_os("COPILOT_HOME") {
        Some(dir) => PathBuf::from(dir),
        None => user_home()?.join(".copilot"),
    };
    dir.is_dir().then_some(dir)
}

fn skill(options: &Options) -> Vec<Item> {
    let mut items = Vec::new();
    for (agent, home) in [("Claude Code", claude_home()), ("Copilot", copilot_home())] {
        let Some(home) = home else {
            items.push(Item::new(
                "skill",
                agent,
                "skipped",
                Some(format!("{agent} is not on this PC")),
            ));
            continue;
        };
        let file = home.join("skills").join("repoprobe").join("SKILL.md");
        items.push(write_or_remove("skill", &file, SKILL, options));
    }
    items
}

fn nvim_dir() -> Result<PathBuf> {
    Ok(home_dir()?.join("nvim"))
}

fn nvim(options: &Options) -> Result<Item> {
    let dir = nvim_dir()?;
    let target = display_path(&dir);
    if options.dry_run {
        return Ok(Item::new("nvim", target, "planned", None));
    }
    if options.remove {
        if !dir.exists() {
            return Ok(Item::new("nvim", target, "absent", None));
        }
        for (path, _) in NVIM {
            let _ = fs::remove_file(dir.join(path));
        }
        let _ = fs::remove_dir(dir.join("lua").join("repoprobe"));
        let _ = fs::remove_dir(dir.join("lua"));
        let _ = fs::remove_dir(&dir);
        return Ok(Item::new("nvim", target, "removed", None));
    }
    let existed = dir.exists();
    let mut changed = false;
    for (path, text) in NVIM {
        let file = dir.join(path);
        if fs::read_to_string(&file).ok().as_deref() == Some(text) {
            continue;
        }
        changed = true;
        if let Some(parent) = file.parent() {
            fs::create_dir_all(parent)?;
        }
        fs::write(&file, text).with_context(|| format!("cannot write {}", file.display()))?;
    }
    let state = match (existed, changed) {
        (false, _) => "installed",
        (true, true) => "updated",
        (true, false) => "unchanged",
    };
    Ok(Item::new("nvim", target, state, None))
}

/// Writes `text` to `file` (or removes the file and its empty folder).
pub(crate) fn write_or_remove(part: &str, file: &Path, text: &str, options: &Options) -> Item {
    let target = display_path(file);
    let current = fs::read_to_string(file).ok();
    if options.remove {
        if current.is_none() {
            return Item::new(part, target, "absent", None);
        }
        if options.dry_run {
            return Item::new(part, target, "planned", None);
        }
        return match fs::remove_file(file) {
            Ok(()) => {
                if let Some(parent) = file.parent() {
                    let _ = fs::remove_dir(parent);
                }
                Item::new(part, target, "removed", None)
            }
            Err(error) => Item::new(part, target, "failed", Some(error.to_string())),
        };
    }
    if current.as_deref() == Some(text) {
        return Item::new(part, target, "unchanged", None);
    }
    if options.dry_run {
        return Item::new(part, target, "planned", None);
    }
    let result = file
        .parent()
        .map_or(Ok(()), fs::create_dir_all)
        .and_then(|_| fs::write(file, text));
    match result {
        Ok(()) => Item::new(
            part,
            target,
            if current.is_some() {
                "updated"
            } else {
                "installed"
            },
            None,
        ),
        Err(error) => Item::new(part, target, "failed", Some(error.to_string())),
    }
}

pub fn text(report: &Report) -> String {
    let mut out = String::new();
    out.push_str(&format!("bin\t{}\n", report.bin));
    for (name, version) in &report.tools {
        out.push_str(&format!("tool\t{name}\t{version}\n"));
    }
    for item in &report.items {
        out.push_str(&format!(
            "{}\t{}\t{}{}\n",
            item.part,
            item.state,
            item.target,
            item.detail
                .as_deref()
                .map(|detail| format!("\t{detail}"))
                .unwrap_or_default()
        ));
    }
    for line in &report.next {
        out.push_str(&format!("next\t{line}\n"));
    }
    out
}
