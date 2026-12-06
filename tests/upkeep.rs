//! The automatic upkeep: the git hooks (installed beside a hook that was there, run by a real
//! checkout, taken out again) and `repoprobe install` (skill and Neovim files, idempotent,
//! removable).

use serde_json::Value;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};
use std::time::{Duration, Instant};
use tempfile::tempdir;

fn repoprobe(home: &Path) -> Command {
    let mut command = Command::new(env!("CARGO_BIN_EXE_repoprobe"));
    command
        .env("REPOPROBE_HOME", home)
        .env_remove("CLAUDE_CONFIG_DIR")
        .env_remove("COPILOT_HOME");
    command
}

fn json(output: Output) -> Value {
    assert!(
        output.status.success(),
        "{}\n{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    serde_json::from_slice(&output.stdout).unwrap()
}

/// git in a test repository (`<temp>/repo`); its hooks run repoprobe with the test's home.
fn git(dir: &Path, args: &[&str]) -> Output {
    Command::new("git")
        .args(args)
        .current_dir(dir)
        .env("REPOPROBE_HOME", dir.parent().unwrap().join("home"))
        .env("GIT_AUTHOR_NAME", "t")
        .env("GIT_AUTHOR_EMAIL", "t@example.com")
        .env("GIT_COMMITTER_NAME", "t")
        .env("GIT_COMMITTER_EMAIL", "t@example.com")
        .output()
        .unwrap()
}

/// A registered repository with one commit, in a workspace; returns (home, repo).
fn registered_repo(temp: &Path) -> (PathBuf, PathBuf) {
    let home = temp.join("home");
    let repo = temp.join("repo");
    fs::create_dir_all(&repo).unwrap();
    assert!(git(&repo, &["init", "-q", "-b", "main"]).status.success());
    fs::write(repo.join("a.txt"), "a\n").unwrap();
    // A solution: the hooks only go where there is something to keep current.
    fs::write(repo.join("A.sln"), "\n").unwrap();
    assert!(git(&repo, &["add", "."]).status.success());
    assert!(git(&repo, &["commit", "-q", "-m", "a"]).status.success());
    let workspace = temp.join("w.code-workspace");
    fs::write(
        &workspace,
        format!(
            "{{\"folders\":[{{\"path\":\"{}\"}}]}}",
            repo.to_string_lossy().replace('\\', "/")
        ),
    )
    .unwrap();
    let added = repoprobe(&home)
        .args(["workspace", "add"])
        .arg(&workspace)
        .output()
        .unwrap();
    assert!(
        added.status.success(),
        "{}",
        String::from_utf8_lossy(&added.stderr)
    );
    (home, repo)
}

fn hooks(home: &Path, args: &[&str]) -> Value {
    json(
        repoprobe(home)
            .arg("hooks")
            .args(args)
            .arg("--json")
            .output()
            .unwrap(),
    )
}

#[test]
fn hooks_run_the_hook_before_and_start_fix_after_a_branch_switch() {
    if Command::new("git").arg("--version").output().is_err() {
        eprintln!("skipped: git is not available");
        return;
    }
    let temp = tempdir().unwrap();
    let (home, repo) = registered_repo(temp.path());
    let hooks_dir = repo.join(".git").join("hooks");
    fs::create_dir_all(&hooks_dir).unwrap();
    let mark = temp.path().join("before-ran");
    let before = format!(
        "#!/bin/sh\necho \"$@\" > '{}'\nexit 0\n",
        mark.to_string_lossy().replace('\\', "/")
    );
    fs::write(hooks_dir.join("post-checkout"), &before).unwrap();

    let installed = hooks(&home, &["install"]);
    assert_eq!(installed[0]["state"], "installed", "{installed}");
    assert_eq!(
        installed[0]["chained"],
        serde_json::json!(["post-checkout"])
    );
    assert_eq!(
        fs::read_to_string(hooks_dir.join("post-checkout.before-repoprobe")).unwrap(),
        before
    );
    for hook in ["post-checkout", "post-merge", "post-rewrite"] {
        assert!(
            fs::read_to_string(hooks_dir.join(hook))
                .unwrap()
                .contains("# repoprobe hook"),
            "{hook}"
        );
    }
    // Installing again changes nothing.
    let again = hooks(&home, &["install"]);
    assert_eq!(again[0]["state"], "installed");
    assert!(
        !hooks_dir
            .join("post-checkout.before-repoprobe.before-repoprobe")
            .exists()
    );

    // A branch switch runs the hook that was there, then fix in the background.
    let switched = git(&repo, &["checkout", "-q", "-b", "other"]);
    assert!(
        switched.status.success(),
        "{}",
        String::from_utf8_lossy(&switched.stderr)
    );
    let arguments = fs::read_to_string(&mark).unwrap();
    assert!(arguments.trim().ends_with(" 1"), "{arguments}");
    let id = installed[0]["repo"].as_str().unwrap().to_string();
    let log = home.join("logs").join(format!("fix-{id}.log"));
    let started = Instant::now();
    let text = loop {
        let text = fs::read_to_string(&log).unwrap_or_default();
        if text.contains("left") || text.contains("skipped") {
            break text;
        }
        assert!(
            started.elapsed() < Duration::from_secs(30),
            "fix did not run: {}",
            text
        );
        std::thread::sleep(Duration::from_millis(200));
    };
    assert!(text.contains("skipped"), "{text}");

    // The hook's own exit status stays the checkout's.
    fs::write(
        hooks_dir.join("post-checkout.before-repoprobe"),
        "#!/bin/sh\nexit 3\n",
    )
    .unwrap();
    let failed = git(&repo, &["checkout", "-q", "main"]);
    assert!(!failed.status.success());
    if let Ok(direct) = Command::new("sh")
        .arg(hooks_dir.join("post-checkout"))
        .args(["a", "b", "0"])
        .current_dir(&repo)
        .output()
    {
        assert_eq!(direct.status.code(), Some(3));
    }

    // Taken out: the old hook is back, and install leaves the repository alone.
    let removed = hooks(&home, &["uninstall", &id]);
    assert_eq!(removed[0]["state"], "off");
    assert_eq!(
        fs::read_to_string(hooks_dir.join("post-checkout")).unwrap(),
        "#!/bin/sh\nexit 3\n"
    );
    assert!(!hooks_dir.join("post-merge").exists());
    assert_eq!(hooks(&home, &["install"])[0]["state"], "off");
    let named = hooks(&home, &["install", &id]);
    assert_eq!(named[0]["state"], "installed");
    assert_eq!(hooks(&home, &["uninstall", &id])[0]["state"], "off");
}

#[test]
fn hooks_stay_out_of_a_managed_hooks_path() {
    if Command::new("git").arg("--version").output().is_err() {
        eprintln!("skipped: git is not available");
        return;
    }
    let temp = tempdir().unwrap();
    let (home, repo) = registered_repo(temp.path());
    assert!(
        git(&repo, &["config", "core.hooksPath", "managed-hooks"])
            .status
            .success()
    );
    let state = hooks(&home, &["install"]);
    assert_eq!(state[0]["state"], "hooks_path", "{state}");
    assert!(!repo.join("managed-hooks").exists());
    assert!(!repo.join(".git").join("hooks").join("post-merge").exists());
}

#[test]
fn install_writes_the_skill_and_the_neovim_plugin_and_removes_them() {
    let temp = tempdir().unwrap();
    let home = temp.path().join("home");
    let claude = temp.path().join("claude");
    let copilot = temp.path().join("copilot");
    fs::create_dir_all(&claude).unwrap();
    fs::create_dir_all(&copilot).unwrap();
    let install = |extra: &[&str]| {
        json(
            repoprobe(&home)
                .env("CLAUDE_CONFIG_DIR", &claude)
                .env("COPILOT_HOME", &copilot)
                .args(["install", "--only", "skill,nvim,hooks", "--json"])
                .args(extra)
                .output()
                .unwrap(),
        )
    };
    let states = |report: &Value| -> Vec<(String, String)> {
        report["items"]
            .as_array()
            .unwrap()
            .iter()
            .map(|item| {
                (
                    item["part"].as_str().unwrap().to_string(),
                    item["state"].as_str().unwrap().to_string(),
                )
            })
            .collect()
    };
    let first = install(&[]);
    assert_eq!(
        states(&first),
        [
            ("hooks", "skipped"),
            ("skill", "installed"),
            ("skill", "installed"),
            ("nvim", "installed")
        ]
        .map(|(a, b)| (a.to_string(), b.to_string())),
        "{first}"
    );
    let skill = fs::read_to_string(claude.join("skills/repoprobe/SKILL.md")).unwrap();
    assert!(skill.starts_with("---\nname: repoprobe\n"));
    assert_eq!(
        fs::read_to_string(copilot.join("skills/repoprobe/SKILL.md")).unwrap(),
        skill
    );
    assert!(home.join("nvim/lua/repoprobe/init.lua").is_file());
    let second = install(&[]);
    assert!(
        states(&second)
            .iter()
            .filter(|(part, _)| part != "hooks")
            .all(|(_, state)| state == "unchanged"),
        "{second}"
    );
    let removed = install(&["--remove"]);
    assert!(
        states(&removed)
            .iter()
            .filter(|(part, _)| part != "hooks")
            .all(|(_, state)| state == "removed"),
        "{removed}"
    );
    assert!(!claude.join("skills/repoprobe").exists());
    assert!(!home.join("nvim").exists());
}

#[test]
fn install_registers_the_mcp_server_for_copilot_and_vs_code_and_takes_it_out() {
    let temp = tempdir().unwrap();
    let home = temp.path().join("home");
    let copilot = temp.path().join("copilot");
    let vscode = temp.path().join("vscode-user");
    fs::create_dir_all(&copilot).unwrap();
    fs::create_dir_all(&vscode).unwrap();
    fs::write(
        copilot.join("mcp-config.json"),
        r#"{"mcpServers":{"other":{"type":"local","command":"x","args":[],"tools":["*"]}}}"#,
    )
    .unwrap();
    let install = |extra: &[&str]| {
        json(
            repoprobe(&home)
                .env("COPILOT_HOME", &copilot)
                .env("REPOPROBE_VSCODE_USER", &vscode)
                .env("CLAUDE_CONFIG_DIR", temp.path().join("claude"))
                .env("PATH", "")
                .args(["install", "--only", "mcp", "--json"])
                .args(extra)
                .output()
                .unwrap(),
        )
    };
    let report = install(&[]);
    let states: Vec<String> = report["items"]
        .as_array()
        .unwrap()
        .iter()
        .map(|i| {
            format!(
                "{} {}",
                i["target"].as_str().unwrap(),
                i["state"].as_str().unwrap()
            )
        })
        .collect();
    // No `claude` on the PATH here: Claude Code is skipped, the two files get the server.
    assert!(states[0].starts_with("Claude Code skipped"), "{states:?}");
    let config: Value =
        serde_json::from_slice(&fs::read(copilot.join("mcp-config.json")).unwrap()).unwrap();
    assert_eq!(
        config["mcpServers"]["repoprobe"]["args"],
        serde_json::json!(["mcp"])
    );
    assert_eq!(config["mcpServers"]["repoprobe"]["type"], "local");
    assert!(
        config["mcpServers"]["other"].is_object(),
        "other servers stay"
    );
    let user: Value = serde_json::from_slice(&fs::read(vscode.join("mcp.json")).unwrap()).unwrap();
    assert_eq!(user["servers"]["repoprobe"]["type"], "stdio");
    assert!(
        report["items"][1]["detail"]
            .as_str()
            .unwrap()
            .contains("copy of the file"),
        "{report}"
    );
    let again = install(&[]);
    assert_eq!(again["items"][1]["state"], "unchanged");
    assert_eq!(again["items"][2]["state"], "unchanged");
    install(&["--remove"]);
    let config: Value =
        serde_json::from_slice(&fs::read(copilot.join("mcp-config.json")).unwrap()).unwrap();
    assert!(config["mcpServers"].get("repoprobe").is_none());
    assert!(config["mcpServers"]["other"].is_object());
}
