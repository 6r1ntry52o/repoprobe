//! `repoprobe mcp`: the agents' door (MCP: JSON-RPC 2.0 over stdin and stdout, one message per
//! line). Each agent session starts its own server as a child, so sessions never wait for each
//! other. Every tool takes the repository (a path, a folder name or an ID, or a file's path) and
//! the pattern from its arguments, never from the current folder; when they do not settle it, the
//! tool lists the candidates and stops. Every answer about a pattern starts with its gap line
//! (what the answer may miss).
//!
//! Long work (prepare, fix, build) runs in a child repoprobe; a call waits up to `wait_seconds`
//! and then says it is still running; the same call again keeps waiting for the same run.

use crate::analysis::Analysis;
use crate::index::CheckResult;
use crate::install::{Item, Options};
use crate::model::{Policy, RepoSettings, RepoStatus};
use crate::process::command;
use crate::status::check_pattern;
use crate::storage::*;
use anyhow::{Context, Result, anyhow, bail};
use serde_json::{Value, json};
use std::collections::HashMap;
use std::io::{BufRead, Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, Stdio};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

/// The protocol versions this server speaks, newest first.
const PROTOCOL_VERSIONS: [&str; 4] = ["2025-11-25", "2025-06-18", "2025-03-26", "2024-11-05"];

const INSTRUCTIONS: &str = "repoprobe answers questions about C and C++ in Visual Studio solutions \
(.sln/.slnx) with clangd, for any repository and any build pattern (CONFIGURATION|PLATFORM) of the \
registered VS Code workspaces. Name the repository (its path or folder name, or a file's path) and, \
when it matters, the unit (.sln) and the profile; never rely on the current folder. Every answer \
starts with a gap line: say \"none\" or \"not found\" only when it says gaps 0 and the text search \
finds nothing too. Start with status; when something is not analysable, call prepare; when gaps \
are listed, call fix (it runs every automatic remedy) and act on what it leaves: who=ai is yours \
(build, prepare, decide a file's reading with mirror_readings and set_reading; mirror_files lists \
the mirror's files by kind), who=human goes to \
the person. Do not call switch unless the person asked to change their editor's pattern.";

const REPO: &str = "The repository: its path, folder name or ID, or the path of a file in it.";
const UNIT: &str = "The build unit (.sln or .slnx, relative to the repository). Default: the one the editor reads (▶).";
const PROFILE: &str =
    "CONFIGURATION|PLATFORM, e.g. Debug|x64. Default: the one the editor reads (▶).";
const WAIT: &str = "Seconds to wait before answering that it is still running (default 50; call again to keep waiting).";

pub fn serve(root: &Path) -> Result<()> {
    let stdin = std::io::stdin();
    let mut stdout = std::io::stdout();
    let mut server = Server::new(root.to_path_buf());
    for line in stdin.lock().lines() {
        let line = line?;
        if line.trim().is_empty() {
            continue;
        }
        let reply = match serde_json::from_str::<Value>(&line) {
            Ok(message) => server.handle(&message),
            Err(error) => Some(json!({
                "jsonrpc": "2.0", "id": null,
                "error": { "code": -32700, "message": format!("parse error: {error}") }
            })),
        };
        if let Some(reply) = reply {
            writeln!(stdout, "{reply}")?;
            stdout.flush()?;
        }
    }
    server.analysis.stop_all();
    Ok(())
}

pub struct Server {
    root: PathBuf,
    running: HashMap<String, Running>,
    pub analysis: Analysis,
    session_started: bool,
    /// When fix was last started in the background for a pattern (before an answer).
    fixed_at: HashMap<String, Instant>,
}

impl Server {
    pub fn new(root: PathBuf) -> Self {
        Self {
            analysis: Analysis::new(root.clone()),
            root,
            running: HashMap::new(),
            fixed_at: HashMap::new(),
            session_started: false,
        }
    }

    /// One JSON-RPC message; `None` for a notification.
    pub fn handle(&mut self, message: &Value) -> Option<Value> {
        let id = message.get("id").cloned();
        let method = message
            .get("method")
            .and_then(Value::as_str)
            .unwrap_or_default();
        let params = message.get("params").cloned().unwrap_or(Value::Null);
        let result = match method {
            "initialize" => {
                self.start_session();
                Ok(self.initialize(&params))
            }
            "ping" => Ok(json!({})),
            "tools/list" => Ok(json!({ "tools": tools() })),
            "tools/call" => {
                let name = params
                    .get("name")
                    .and_then(Value::as_str)
                    .unwrap_or_default()
                    .to_string();
                let args = params
                    .get("arguments")
                    .cloned()
                    .unwrap_or_else(|| json!({}));
                Ok(match self.call(&name, &args) {
                    Ok(text) => {
                        json!({ "content": [{ "type": "text", "text": text }], "isError": false })
                    }
                    Err(error) => json!({
                        "content": [{ "type": "text", "text": format!("{error:#}") }],
                        "isError": true
                    }),
                })
            }
            _ if id.is_none() => return None,
            _ => Err(json!({ "code": -32601, "message": format!("unknown method {method}") })),
        };
        let id = id?;
        Some(match result {
            Ok(result) => json!({ "jsonrpc": "2.0", "id": id, "result": result }),
            Err(error) => json!({ "jsonrpc": "2.0", "id": id, "error": error }),
        })
    }

    fn initialize(&self, params: &Value) -> Value {
        let asked = params
            .get("protocolVersion")
            .and_then(Value::as_str)
            .unwrap_or_default();
        let version = PROTOCOL_VERSIONS
            .iter()
            .find(|v| **v == asked)
            .copied()
            .unwrap_or(PROTOCOL_VERSIONS[0]);
        json!({
            "protocolVersion": version,
            "capabilities": { "tools": {} },
            "serverInfo": { "name": "repoprobe", "version": crate::VERSION },
            "instructions": INSTRUCTIONS,
        })
    }

    /// The upkeep at a session's start: fix in the background for every registered repository.
    fn start_session(&mut self) {
        if self.session_started || std::env::var_os("REPOPROBE_MCP_NO_FIX").is_some() {
            return;
        }
        self.session_started = true;
        let args: Vec<std::ffi::OsString> = ["fix", "--trigger", "session"]
            .iter()
            .map(Into::into)
            .collect();
        let _ = crate::jobs::spawn_detached(&args, &self.root.join("logs").join("fix-all.log"));
    }

    /// Answers one tool call; `Err` says what to change in the call.
    pub fn call(&mut self, name: &str, args: &Value) -> Result<String> {
        match name {
            "status" => self.status(args),
            "check" => self.check(args),
            "fix" => self.fix(args),
            "repair" => self.repair(args),
            "prepare" => self.prepare(args),
            "switch" => self.switch(args),
            "build" => self.build(args),
            "mirror_readings" => self.mirror_readings(args),
            "set_reading" => self.set_reading(args),
            "mirror_files" => self.mirror_files(args),
            "mirror_extra" => self.mirror_extra(args),
            "find_symbol" | "definition" | "references" | "call_hierarchy" | "type_hierarchy"
            | "outline" | "read_lines" | "search" | "diagnose" => {
                let target = self.target(args)?;
                let mut line = self.gap_line(&target)?;
                if self.fix_before_answer(&target) {
                    line.push_str(" — fix started in the background for the automatic gaps");
                }
                if !target.active && switch_policy(&self.root) == "follow" {
                    let _ = crate::jobs::switch(
                        &self.root,
                        &target.settings.id,
                        &target.unit,
                        &target.profile,
                        false,
                    );
                }
                let answer = self.analysis.call(name, args, &target)?;
                Ok(format!("{line}\n{answer}"))
            }
            _ => Err(anyhow!("unknown tool {name}")),
        }
    }

    // ----- the repository and the pattern --------------------------------------------------

    /// The repository and pattern a call is about.
    pub fn target(&self, args: &Value) -> Result<Target> {
        let repo_arg = string(args, "repository").or_else(|| string(args, "path"));
        let Some(repo_arg) = repo_arg else {
            bail!(
                "name the repository (its path or folder name, or a file's path).\n{}",
                self.candidates()
            );
        };
        let settings = resolve_repo(&self.root, &repo_arg)
            .map_err(|error| anyhow!("{error:#}\n{}", self.candidates()))?;
        let status = crate::status::repo_status_now(&self.root, &settings)?;
        // "XX.sln Release|x64" in unit alone: the unit and the profile.
        let (unit_arg, profile_arg) = match (string(args, "unit"), string(args, "profile")) {
            (Some(unit), None) if unit.contains('|') && unit.contains(char::is_whitespace) => {
                let (u, p) = unit
                    .rsplit_once(char::is_whitespace)
                    .expect("has whitespace");
                (Some(u.trim().to_string()), Some(p.trim().to_string()))
            }
            other => other,
        };
        let (unit, profile) = match (unit_arg, profile_arg) {
            (Some(unit), Some(profile)) => (unit, profile),
            (None, None) => active_or_default(&status).ok_or_else(|| {
                anyhow!(
                    "{} has no pattern to analyse (no .sln/.slnx, or all hidden or excluded); patterns:\n{}",
                    name_of(&settings.path),
                    pattern_list(&status)
                )
            })?,
            (Some(unit), None) => {
                let found: Vec<(String, String)> = target_patterns(&status)
                    .into_iter()
                    .filter(|(u, _)| same_unit(u, &unit))
                    .collect();
                match found.as_slice() {
                    [(u, p)] => (u.clone(), p.clone()),
                    _ => bail!("give the profile too; patterns:\n{}", pattern_list(&status)),
                }
            }
            (None, Some(profile)) => {
                let found: Vec<(String, String)> = target_patterns(&status)
                    .into_iter()
                    .filter(|(_, p)| p == &profile)
                    .collect();
                match found.as_slice() {
                    [(u, p)] => (u.clone(), p.clone()),
                    _ => bail!("give the unit too; patterns:\n{}", pattern_list(&status)),
                }
            }
        };
        let pattern = status
            .units
            .iter()
            .find(|u| same_unit(&u.path, &unit))
            .and_then(|u| {
                u.patterns
                    .iter()
                    .find(|p| p.profile == profile)
                    .map(|p| (u, p))
            });
        let Some((unit_status, pattern)) = pattern else {
            bail!(
                "{unit} {profile} is not a pattern of {}; patterns:\n{}",
                name_of(&settings.path),
                pattern_list(&status)
            );
        };
        Ok(Target {
            settings,
            unit: unit_status.path.clone(),
            profile: pattern.profile.clone(),
            active: pattern.active,
            database: pattern
                .db
                .as_ref()
                .filter(|db| db.entries > 0)
                .map(|db| PathBuf::from(&db.path)),
            indexed: pattern.index.is_some(),
            mirror_needed: status.mirror.as_ref().is_some_and(|m| m.needed),
        })
    }

    /// Before an answer: when the pattern has gaps fix removes by itself, start it in the
    /// background (at most once a minute per pattern), so that a forgotten `fix` misses nothing.
    fn fix_before_answer(&mut self, target: &Target) -> bool {
        const AUTOMATIC: [&str; 8] = [
            "db_stale",
            "index_stale",
            "unindexed",
            "index_old_database",
            "index_old_clangd",
            "index_unreadable",
            "mirror_stale",
            "mirror_missing",
        ];
        if target.database.is_none() || std::env::var_os("REPOPROBE_MCP_NO_FIX").is_some() {
            return false;
        }
        let key = format!("{}|{}|{}", target.settings.id, target.unit, target.profile);
        if self
            .fixed_at
            .get(&key)
            .is_some_and(|at| at.elapsed() < Duration::from_secs(60))
        {
            return false;
        }
        let Ok(check) = check_pattern(
            &self.root,
            &target.settings.id,
            &target.unit,
            &target.profile,
        ) else {
            return false;
        };
        let remedies =
            crate::fix::plan(&check, target.mirror_needed, target.active, target.indexed);
        if !AUTOMATIC
            .iter()
            .any(|k| check.gaps.kinds.get(*k).is_some_and(|n| *n > 0))
            || (!remedies.database && !remedies.mirror && !remedies.index)
        {
            return false;
        }
        self.fixed_at.insert(key, Instant::now());
        let args: Vec<std::ffi::OsString> = [
            "fix",
            "--trigger",
            "answer",
            "--repo",
            &target.settings.id,
            "--unit",
            &target.unit,
            "--profile",
            &target.profile,
        ]
        .iter()
        .map(Into::into)
        .collect();
        crate::jobs::spawn_detached(
            &args,
            &self
                .root
                .join("logs")
                .join(format!("fix-{}.log", target.settings.id)),
        )
        .is_ok()
    }

    fn candidates(&self) -> String {
        let repos = all_repo_settings(&self.root).unwrap_or_default();
        if repos.is_empty() {
            return "No repository is registered: call prepare with the .code-workspace file."
                .to_string();
        }
        let mut out = String::from("Registered repositories:");
        for repo in repos {
            out.push_str(&format!("\n  {} — {}", name_of(&repo.path), repo.path));
        }
        out
    }

    /// The gap line of a pattern: what an answer about it may miss.
    pub fn gap_line(&self, target: &Target) -> Result<String> {
        if target.database.is_none() {
            return Ok(format!(
                "gaps: the pattern has no compilation database — call prepare first · {} {} {}",
                name_of(&target.settings.path),
                target.unit,
                target.profile
            ));
        }
        let mut check = check_pattern(
            &self.root,
            &target.settings.id,
            &target.unit,
            &target.profile,
        )?;
        // The agent's clangd reads the pattern's database itself: the editor's settings do not
        // touch its answers.
        if let Some(n) = check.gaps.kinds.remove("clangd_wrong_database") {
            check.gaps.total = check.gaps.total.saturating_sub(n);
        }
        Ok(gap_line(
            &check,
            &format!(
                "{} {} {}",
                name_of(&target.settings.path),
                target.unit,
                target.profile
            ),
        ))
    }

    // ----- the tools ---------------------------------------------------------------------

    fn status(&self, args: &Value) -> Result<String> {
        let workspace = string(args, "workspace").map(PathBuf::from);
        let only = match string(args, "repository").or_else(|| string(args, "path")) {
            Some(repo) => Some(resolve_repo(&self.root, &repo)?.id),
            None => None,
        };
        // At most the wait (default 20 s, or REPOPROBE_STATUS_WAIT): a repository with a job, or
        // not read in time, shows its previous result; this server goes on reading it and a later
        // call has it.
        let wait = crate::refresh::wait_from(args.get("wait_seconds").and_then(Value::as_u64));
        let status =
            crate::status::build_status_within(&self.root, workspace.as_deref(), false, wait)?
                .status;
        let mut out = format!("repoprobe {} · root {}\n", crate::VERSION, status.root);
        let (clangds, sessions) = ai_clangds(&self.root);
        if clangds > 0 {
            out.push_str(&format!("AI clangd {clangds} (sessions {sessions})\n"));
        }
        if status.repos.is_empty() {
            out.push_str("No registered workspace: call prepare with the .code-workspace file.\n");
        }
        for workspace in &status.workspaces {
            let ids: Vec<&str> = workspace
                .folders
                .iter()
                .filter_map(|f| f.repo.as_deref())
                .collect();
            if only.as_deref().is_some_and(|id| !ids.contains(&id)) {
                continue;
            }
            out.push_str(&format!("{} ({})\n", workspace.name, workspace.file));
            for repo in status.repos.iter().filter(|r| ids.contains(&r.id.as_str())) {
                if only.as_deref().is_some_and(|id| id != repo.id) {
                    continue;
                }
                out.push_str(&repo_lines(repo));
            }
        }
        Ok(out)
    }

    fn check(&self, args: &Value) -> Result<String> {
        let target = self.target(args)?;
        if target.database.is_none() {
            return self.gap_line(&target);
        }
        let check = check_pattern(
            &self.root,
            &target.settings.id,
            &target.unit,
            &target.profile,
        )?;
        let scope = format!(
            "{} {} {}",
            name_of(&target.settings.path),
            target.unit,
            target.profile
        );
        let mut out = gap_line(&check, &scope);
        out.push('\n');
        let limit = if args
            .get("details")
            .and_then(Value::as_bool)
            .unwrap_or(false)
        {
            200
        } else {
            5
        };
        let only = string(args, "kind");
        let repo = Path::new(&target.settings.path);
        for (kind, count) in check.gaps.kinds.iter().filter(|(_, n)| **n > 0) {
            if only.as_deref().is_some_and(|k| k != kind) {
                continue;
            }
            let left = crate::fix::left(kind, *count, Some(&check));
            out.push_str(&format!("{kind} {count} — {}: {}\n", left.who, left.how));
            let items = items_of(&check, kind, repo);
            for item in items.iter().take(limit) {
                out.push_str(&format!("  {item}\n"));
            }
            if items.len() > limit {
                out.push_str(&format!(
                    "  … {} more (details: true lists them)\n",
                    items.len() - limit
                ));
            }
        }
        if !check.gaps.unchecked_kinds.is_empty() {
            out.push_str(&format!(
                "not checked: {}\n",
                check.gaps.unchecked_kinds.join(", ")
            ));
        }
        Ok(out)
    }

    fn fix(&mut self, args: &Value) -> Result<String> {
        let mut cli = vec!["fix".to_string(), "--json".to_string()];
        if let Some(repo) = string(args, "repository").or_else(|| string(args, "path")) {
            cli.extend(["--repo".to_string(), resolve_repo(&self.root, &repo)?.id]);
        } else if let Some(workspace) = string(args, "workspace") {
            cli.extend(["--workspace".to_string(), workspace]);
        }
        if let (Some(unit), Some(profile)) = (string(args, "unit"), string(args, "profile")) {
            cli.extend(["--unit".to_string(), unit, "--profile".to_string(), profile]);
        }
        if args
            .get("all_patterns")
            .and_then(Value::as_bool)
            .unwrap_or(false)
        {
            cli.push("--all-patterns".to_string());
        }
        self.long("fix", cli, args, |stdout| {
            let report: crate::fix::Report = serde_json::from_slice(stdout)?;
            Ok(crate::fix::text(&report))
        })
    }

    fn prepare(&mut self, args: &Value) -> Result<String> {
        let mut cli = vec!["prepare".to_string(), "--json".to_string()];
        if let Some(repo) = string(args, "repository").or_else(|| string(args, "path")) {
            cli.push(resolve_repo(&self.root, &repo)?.id);
        }

        if let Some(workspace) = string(args, "workspace") {
            cli.extend(["--workspace".to_string(), workspace]);
        }
        if let (Some(unit), Some(profile)) = (string(args, "unit"), string(args, "profile")) {
            cli.extend(["--unit".to_string(), unit, "--profile".to_string(), profile]);
        }
        if let Some(build) = string(args, "build") {
            cli.extend(["--build".to_string(), build]);
        }
        if args
            .get("all_patterns")
            .and_then(Value::as_bool)
            .unwrap_or(false)
        {
            cli.push("--all-patterns".to_string());
        }
        self.long("prepare", cli, args, |stdout| {
            let report: Value = serde_json::from_slice(stdout)?;
            Ok(prepare_text(&report))
        })
    }

    fn repair(&mut self, args: &Value) -> Result<String> {
        let mut cli = vec!["repair".to_string(), "--json".to_string()];
        if let Some(workspace) = string(args, "workspace") {
            cli.extend(["--workspace".to_string(), workspace]);
        }
        if args
            .get("dry_run")
            .and_then(Value::as_bool)
            .unwrap_or(false)
        {
            cli.push("--dry-run".to_string());
        }
        self.long("repair", cli, args, |stdout| {
            let report: Value = serde_json::from_slice(stdout)?;
            Ok(report
                .get("items")
                .and_then(Value::as_array)
                .into_iter()
                .flatten()
                .filter_map(|item| {
                    Some(format!(
                        "{}: {}",
                        item.get("part")?.as_str()?,
                        item.get("detail")
                            .and_then(Value::as_str)
                            .unwrap_or_else(|| item
                                .get("state")
                                .and_then(Value::as_str)
                                .unwrap_or("-"))
                    ))
                })
                .collect::<Vec<_>>()
                .join("\n"))
        })
    }

    fn switch(&mut self, args: &Value) -> Result<String> {
        let policy = switch_policy(&self.root);
        if policy == "never" {
            bail!(
                "the person's settings say agents never change the editor's pattern (settings/agent.json \"switch\": \"never\"); analyse the pattern by naming it instead"
            );
        }
        let target = self.target(args)?;
        let result = crate::jobs::switch(
            &self.root,
            &target.settings.id,
            &target.unit,
            &target.profile,
            false,
        )?;
        Ok(format!(
            "{} {} {}: {}{}",
            name_of(&target.settings.path),
            target.unit,
            target.profile,
            result.message,
            if result.restart_clangd {
                "\nclangd must restart in the editor to read it"
            } else {
                ""
            }
        ))
    }

    fn build(&mut self, args: &Value) -> Result<String> {
        let target = self.target(args)?;
        let cli = vec![
            "build".to_string(),
            target.settings.id.clone(),
            target.unit.clone(),
            target.profile.clone(),
            "--wait".to_string(),
            "--json".to_string(),
        ];
        self.long("build", cli, args, |stdout| {
            let job: Value = serde_json::from_slice(stdout)?;
            Ok(build_text(&job))
        })
    }

    fn mirror_readings(&self, args: &Value) -> Result<String> {
        let target = self.target(args)?;
        let settings = &target.settings;
        let Some(file) = string(args, "file") else {
            // The files whose reading a person or an agent should decide.
            let mut files =
                crate::mirror_ops::files(&self.root, settings, Some("undecided"), true)?;
            files.extend(crate::mirror_ops::files(
                &self.root,
                settings,
                Some("estimated"),
                false,
            )?);
            files.extend(
                crate::mirror_ops::files(&self.root, settings, Some("failed"), false)?
                    .into_iter()
                    .filter(|entry| entry.problem.as_deref() == Some("override-mismatch")),
            );
            if files.is_empty() {
                return Ok("No file waits for a reading decision.".to_string());
            }
            let mut out = String::from(
                "Files whose reading is estimated or open (file — kind, judged, read as):\n",
            );
            for entry in files.iter().take(40) {
                out.push_str(&format!(
                    "  {} — {}, {}, {}\n",
                    entry.path,
                    entry.kind,
                    entry.judged.as_deref().unwrap_or("-"),
                    crate::mirror_ops::estimated_reading(entry)
                        .or_else(|| entry.problem.clone())
                        .unwrap_or_else(|| "not mirrored".to_string())
                ));
            }
            if files.len() > 40 {
                out.push_str(&format!("  … {} more\n", files.len() - 40));
            }
            out.push_str("Give file to see the two readings of the lines that differ; record one with set_reading (reading=estimate accepts the estimate).\n");
            return Ok(out);
        };
        let readings: Vec<String> = string(args, "readings")
            .map(|list| list.split(',').map(|s| s.trim().to_string()).collect())
            .unwrap_or_default();
        let found =
            crate::mirror_ops::readings(&self.root, settings, Path::new(&file), &readings, 40)?;
        let mut out = format!(
            "{} — the lines that read differently ({}):\n",
            found.path,
            found.readings.join(" | ")
        );
        for (line, texts) in &found.lines {
            out.push_str(&format!("  {line}: {}\n", texts.join("  |  ")));
        }
        if found.more {
            out.push_str("  … more lines differ\n");
        }
        if found.lines.is_empty() {
            out.push_str("  (no line differs)\n");
        }
        Ok(out)
    }

    fn set_reading(&self, args: &Value) -> Result<String> {
        let target = self.target(args)?;
        let files = file_list(args);
        if files.is_empty() {
            bail!("give file (or files)");
        }
        let reading = string(args, "reading")
            .context("give reading (cp932, euc-jp, utf8, ... skip, or estimate)")?;
        let reason = string(args, "reason").context("give the reason for the reading")?;
        let lines = crate::mirror_ops::set_reading(
            &self.root,
            &target.settings,
            &files,
            &reading,
            &reason,
        )?;
        Ok(format!(
            "{}\n(mixenc's overrides; the reasons are in {}; the mirror and the index follow in the background)",
            lines.join("\n"),
            display_path(&self.root.join("settings").join("readings.log"))
        ))
    }

    fn mirror_files(&self, args: &Value) -> Result<String> {
        let target = self.target(args)?;
        let kind = string(args, "kind");
        let files = crate::mirror_ops::files(&self.root, &target.settings, kind.as_deref(), true)?;
        if files.is_empty() {
            return Ok(format!(
                "No file of {} in the mirror's lists.",
                kind.as_deref().unwrap_or("any kind")
            ));
        }
        let mut out = String::new();
        for kind in crate::mirror_ops::KINDS {
            let of_kind: Vec<_> = files.iter().filter(|entry| entry.kind == kind).collect();
            if of_kind.is_empty() {
                continue;
            }
            let (who, how) = mirror_kind_remedy(kind);
            out.push_str(&format!("{kind} {} — who={who}: {how}\n", of_kind.len()));
            for entry in of_kind.iter().take(40) {
                let mut facts = Vec::new();
                if let Some(judged) = &entry.judged {
                    facts.push(judged.clone());
                }
                if let Some(reading) = crate::mirror_ops::estimated_reading(entry) {
                    facts.push(format!("read as {reading}"));
                }
                if let Some(problem) = &entry.problem {
                    facts.push(problem.clone());
                }
                if let Some(detail) = &entry.detail {
                    facts.push(detail.clone());
                }
                out.push_str(&format!(
                    "  {}{}\n",
                    entry.path,
                    if facts.is_empty() {
                        String::new()
                    } else {
                        format!(" — {}", facts.join(", "))
                    }
                ));
            }
            if of_kind.len() > 40 {
                out.push_str(&format!("  … {} more\n", of_kind.len() - 40));
            }
        }
        Ok(out)
    }

    fn mirror_extra(&self, args: &Value) -> Result<String> {
        let target = self.target(args)?;
        let files = file_list(args);
        let remove = args.get("remove").and_then(Value::as_bool).unwrap_or(false);
        let reason = string(args, "reason").context("give the reason")?;
        let text = crate::mirror_ops::extra(&self.root, &target.settings, &files, remove, &reason)?;
        Ok(format!(
            "{text}\n(mixenc's extra table; the mirror and the index follow in the background)"
        ))
    }

    /// Runs `repoprobe <cli>` in a child, waiting up to `wait_seconds`; a later call with the same
    /// arguments keeps waiting for the same run.
    fn long(
        &mut self,
        name: &str,
        cli: Vec<String>,
        args: &Value,
        format: impl Fn(&[u8]) -> Result<String>,
    ) -> Result<String> {
        let key = format!("{name} {}", cli.join(" "));
        let wait = args
            .get("wait_seconds")
            .and_then(Value::as_u64)
            .unwrap_or(50)
            .min(600);
        if !self.running.contains_key(&key) {
            self.running.insert(key.clone(), Running::start(&cli)?);
        }
        let running = self.running.get_mut(&key).expect("just inserted");
        let deadline = Instant::now() + Duration::from_secs(wait);
        loop {
            if let Some(status) = running.child.try_wait()? {
                // Let the readers take the last bytes.
                std::thread::sleep(Duration::from_millis(50));
                let stdout = running.stdout.lock().expect("stdout").clone();
                let progress = running.progress.lock().expect("progress").clone();
                self.running.remove(&key);
                return match format(&stdout) {
                    Ok(text) => Ok(text),
                    Err(error) => bail!(
                        "{name} ended ({status}) without its report: {error:#}\n{}",
                        progress.join("\n")
                    ),
                };
            }
            if Instant::now() >= deadline {
                let progress = running.progress.lock().expect("progress").clone();
                let last: Vec<&String> = progress
                    .iter()
                    .rev()
                    .take(5)
                    .collect::<Vec<_>>()
                    .into_iter()
                    .rev()
                    .collect();
                return Ok(format!(
                    "{name} is still running ({} s so far). Last steps:\n{}\nCall {name} again with the same arguments to keep waiting.",
                    running.started.elapsed().as_secs(),
                    last.iter()
                        .map(|l| format!("  {l}"))
                        .collect::<Vec<_>>()
                        .join("\n")
                ));
            }
            std::thread::sleep(Duration::from_millis(200));
        }
    }
}

/// The repository and pattern of a call.
#[derive(Clone, Debug)]
pub struct Target {
    pub settings: RepoSettings,
    pub unit: String,
    pub profile: String,
    pub active: bool,
    /// The pattern's compile_commands.json, when it has entries.
    pub database: Option<PathBuf>,
    pub indexed: bool,
    pub mirror_needed: bool,
}

struct Running {
    child: Child,
    stdout: Arc<Mutex<Vec<u8>>>,
    progress: Arc<Mutex<Vec<String>>>,
    started: Instant,
}

impl Running {
    fn start(cli: &[String]) -> Result<Self> {
        let mut child = command(std::env::current_exe()?)
            .args(cli)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .context("cannot start repoprobe")?;
        let stdout = Arc::new(Mutex::new(Vec::new()));
        let progress = Arc::new(Mutex::new(Vec::new()));
        let mut out = child.stdout.take().expect("piped");
        let sink = stdout.clone();
        std::thread::spawn(move || {
            let mut buffer = Vec::new();
            let _ = out.read_to_end(&mut buffer);
            sink.lock().expect("stdout").extend(buffer);
        });
        let err = child.stderr.take().expect("piped");
        let lines = progress.clone();
        std::thread::spawn(move || {
            for line in std::io::BufReader::new(err).lines().map_while(Result::ok) {
                lines.lock().expect("progress").push(line);
            }
        });
        Ok(Self {
            child,
            stdout,
            progress,
            started: Instant::now(),
        })
    }
}

/// The agents' clangds that are running (every session's), and how many sessions run them;
/// entries of processes that ended are removed.
fn ai_clangds(root: &Path) -> (usize, usize) {
    let dir = root.join("run").join("ai-clangd");
    let mut clangds = 0;
    let mut sessions = std::collections::BTreeSet::new();
    for entry in std::fs::read_dir(&dir).into_iter().flatten().flatten() {
        let Ok(value) = read_json::<Value>(&entry.path()) else {
            continue;
        };
        let pid = value["pid"].as_u64().unwrap_or(0) as u32;
        if pid == 0 || crate::jobs::process_start_time(pid).is_none() {
            let _ = std::fs::remove_file(entry.path());
            continue;
        }
        clangds += 1;
        sessions.insert(value["session"].as_u64().unwrap_or(0));
    }
    (clangds, sessions.len())
}

fn string(args: &Value, key: &str) -> Option<String> {
    args.get(key)
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string)
}

pub(crate) fn resolve_repo(root: &Path, repo: &str) -> Result<RepoSettings> {
    let path = Path::new(repo);
    if path.is_absolute() && path.exists() {
        let path = absolute(path)?;
        if let Some(found) = all_repo_settings(root)?
            .into_iter()
            .filter(|item| crate::workspace::path_under(&path, Path::new(&item.path)))
            .max_by_key(|item| item.path.len())
        {
            return Ok(found);
        }
    }
    resolve_setting(root, repo)
}

fn name_of(path: &str) -> String {
    Path::new(path)
        .file_name()
        .map(|name| name.to_string_lossy().to_string())
        .unwrap_or_else(|| path.to_string())
}

fn same_unit(a: &str, b: &str) -> bool {
    a.replace('\\', "/")
        .eq_ignore_ascii_case(&b.replace('\\', "/"))
}

fn target_patterns(status: &RepoStatus) -> Vec<(String, String)> {
    status
        .units
        .iter()
        .filter(|u| u.policy == Policy::Target)
        .flat_map(|u| {
            u.patterns
                .iter()
                .filter(|p| p.policy == Policy::Target)
                .map(|p| (u.path.clone(), p.profile.clone()))
        })
        .collect()
}

/// The pattern the editor reads (▶), else the one `prepare` would pick.
fn active_or_default(status: &RepoStatus) -> Option<(String, String)> {
    for unit in &status.units {
        for pattern in &unit.patterns {
            if pattern.active {
                return Some((unit.path.clone(), pattern.profile.clone()));
            }
        }
    }
    crate::prepare::choose_pattern(status, None)
        .ok()
        .flatten()
        .map(|(unit, profile, _)| (unit, profile))
}

fn pattern_list(status: &RepoStatus) -> String {
    let mut out = String::new();
    for unit in &status.units {
        for pattern in &unit.patterns {
            out.push_str(&format!(
                "  {} {} {}{}{}\n",
                if pattern.active { "▶" } else { " " },
                unit.path,
                pattern.profile,
                if pattern.policy == Policy::Target && unit.policy == Policy::Target {
                    ""
                } else {
                    " (hidden or excluded)"
                },
                if pattern.db.as_ref().is_some_and(|db| db.entries > 0) {
                    ""
                } else {
                    " (no database)"
                }
            ));
        }
    }
    if out.is_empty() {
        out.push_str("  (none)\n");
    }
    out
}

pub(crate) fn gap_line(check: &CheckResult, scope: &str) -> String {
    let kinds: Vec<String> = check
        .gaps
        .kinds
        .iter()
        .filter(|(_, n)| **n > 0)
        .map(|(kind, n)| format!("{kind} {n}"))
        .collect();
    let unchecked = &check.gaps.unchecked_kinds;
    match (kinds.is_empty(), unchecked.is_empty()) {
        (true, true) => format!("gaps 0 (complete) · {scope}"),
        (true, false) => format!("gaps 0 · not checked: {} · {scope}", unchecked.join(", ")),
        (false, _) => format!(
            "gaps {} ({}){} · {scope} — the answer may miss what these touch (check lists them)",
            check.gaps.total,
            kinds.join(", "),
            if unchecked.is_empty() {
                String::new()
            } else {
                format!("; not checked: {}", unchecked.join(", "))
            }
        ),
    }
}

fn items_of(check: &CheckResult, kind: &str, repo: &Path) -> Vec<String> {
    let rel = |path: &str| -> String {
        let p = Path::new(path);
        if crate::workspace::path_under(p, repo) {
            crate::workspace::slash_relative(repo, p)
        } else {
            path.to_string()
        }
    };
    let gap = |gaps: &Vec<crate::mirror::MirrorGap>| -> Vec<String> {
        gaps.iter()
            .map(|g| {
                let mut s = format!("{} ({}", rel(&g.path), g.reason);
                if let (Some(m), Some(c)) = (&g.msvc, &g.clangd) {
                    s.push_str(&format!(": MSVC {m}, clangd {c}"));
                } else if let Some(c) = &g.clangd {
                    s.push_str(&format!(": read as {c}"));
                }
                if let Some(d) = &g.detail {
                    s.push_str(&format!(": {d}"));
                }
                s.push(')');
                s
            })
            .collect()
    };
    let f = &check.files;
    match kind {
        "index_stale" => f
            .index_stale
            .iter()
            .map(|s| format!("{} ({})", rel(&s.path), s.reason))
            .collect(),
        "unindexed" => f.unindexed.iter().map(|p| rel(p)).collect(),
        "index_unsavable" => f.index_unsavable.iter().map(|p| rel(p)).collect(),
        "db_build_drift" => f.db_build_drift.iter().map(|p| rel(p)).collect(),
        "db_stale" => f
            .db_stale
            .iter()
            .map(|n| format!("{} ({})", n.name, rel(&n.path)))
            .collect(),
        "coverage_short" => f.coverage_short.iter().map(|p| rel(p)).collect(),
        "unbuildable_project" => f.unbuildable_project.iter().map(|p| rel(&p.path)).collect(),
        "missing_generated" => f
            .missing_generated
            .iter()
            .map(|g| {
                format!(
                    "{} ({}) ← {}",
                    g.name,
                    g.reason,
                    g.from
                        .iter()
                        .take(2)
                        .map(|x| rel(x))
                        .collect::<Vec<_>>()
                        .join(", ")
                )
            })
            .collect(),
        "include_not_found" => f
            .include_not_found
            .iter()
            .map(|g| {
                format!(
                    "{} ({}) ← {}",
                    g.name,
                    g.reason,
                    g.from
                        .iter()
                        .take(2)
                        .map(|x| rel(x))
                        .collect::<Vec<_>>()
                        .join(", ")
                )
            })
            .collect(),
        "outside_workspace" => f.outside_workspace.clone(),
        "clang_unreadable" => f
            .clang_unreadable
            .iter()
            .map(|u| format!("{} ({})", rel(&u.path), u.reason))
            .collect(),
        "parse_errors" => f.parse_errors.iter().map(|p| rel(p)).collect(),
        "mirror_missing" => gap(&f.mirror_missing),
        "mirror_stale" => gap(&f.mirror_stale),
        "reading_estimated" => gap(&f.reading_estimated),
        "build_reading_mismatch" => gap(&f.build_reading_mismatch),
        _ => Vec::new(),
    }
}

fn repo_lines(repo: &RepoStatus) -> String {
    let mut out = format!("  {} — {}", name_of(&repo.path), repo.path);
    if let Some(previous) = &repo.previous {
        let why = if previous.reason == "job" {
            "a job of this repository is queued or running; call status again after it"
        } else {
            "it is being read again in the background; call status again shortly"
        };
        match previous.read_at.as_deref() {
            Some(at) => out.push_str(&format!(" · previous result (read at {at}): {why}")),
            None => return format!("{out}\n    not read yet: {why}\n"),
        }
    }
    if let Some(error) = &repo.error {
        return format!("{out}\n    cannot read: {error}\n");
    }
    match &repo.mirror {
        Some(m) if m.needed => out.push_str(&format!(
            " · mirror: {}{}{}",
            if m.synced_at.is_some() {
                "synced"
            } else {
                "not synced"
            },
            if m.estimated > 0 {
                format!(", estimated {}", m.estimated)
            } else {
                String::new()
            },
            if m.failed > 0 {
                format!(", failed {}", m.failed)
            } else {
                String::new()
            }
        )),
        _ => out.push_str(" · mirror: not needed"),
    }
    if let Some(clangd) = &repo.clangd {
        out.push_str(&format!(
            " · editor's clangd: {}{}",
            clangd.state,
            clangd
                .reason
                .as_deref()
                .map(|r| format!(" ({r})"))
                .unwrap_or_default()
        ));
    }
    out.push('\n');
    if repo.units.is_empty() {
        out.push_str("    no .sln/.slnx (text search only)\n");
    }
    for unit in &repo.units {
        for pattern in &unit.patterns {
            if pattern.policy == Policy::Hidden || unit.policy == Policy::Hidden {
                continue;
            }
            let mut line = format!(
                "    {} {} {}",
                if pattern.active { "▶" } else { " " },
                unit.path,
                pattern.profile
            );
            if pattern.policy == Policy::Excluded || unit.policy == Policy::Excluded {
                line.push_str(" — excluded");
            } else {
                match &pattern.db {
                    Some(db) if db.entries > 0 => {
                        line.push_str(&format!(" — db {}", db.entries));
                        match &pattern.index {
                            Some(index) => {
                                line.push_str(&format!(" · index {} {}", index.state, index.files))
                            }
                            None => line.push_str(" · no index"),
                        }
                        if let Some(gaps) = &pattern.gaps {
                            let total = gaps["total"].as_u64().unwrap_or(0);
                            let unchecked = gaps["unchecked_kinds"]
                                .as_array()
                                .is_some_and(|a| !a.is_empty());
                            line.push_str(&if total == 0 && !unchecked {
                                " · gaps 0 (complete)".to_string()
                            } else {
                                format!(" · gaps {total}")
                            });
                        }
                    }
                    _ => line.push_str(" — no database"),
                }
            }
            out.push_str(&line);
            out.push('\n');
        }
    }
    out
}

fn prepare_text(report: &Value) -> String {
    let mut out = format!(
        "prepare: {}\n",
        if report["ready"].as_bool().unwrap_or(false) {
            "READY"
        } else {
            "not ready"
        }
    );
    for repo in report["repos"].as_array().into_iter().flatten() {
        out.push_str(&format!(
            "  {} {} {}: {}{} · db {} · index {} · gaps {}\n",
            repo["name"].as_str().unwrap_or_default(),
            repo["unit"].as_str().unwrap_or_default(),
            repo["profile"].as_str().unwrap_or_default(),
            if repo["ready"].as_bool().unwrap_or(false) {
                "ready"
            } else {
                "not ready"
            },
            repo["clangd"]
                .as_str()
                .map(|c| format!(" · editor's clangd {c}"))
                .unwrap_or_default(),
            repo["db_entries"],
            repo["index_files"],
            repo["gaps_total"]
        ));
        for next in repo["next"].as_array().into_iter().flatten() {
            out.push_str(&format!(
                "    next: {}\n",
                next.as_str().unwrap_or_default()
            ));
        }
    }
    for skipped in report["skipped"].as_array().into_iter().flatten() {
        out.push_str(&format!(
            "  skipped {}: {}\n",
            skipped["name"].as_str().unwrap_or_default(),
            skipped["reason"].as_str().unwrap_or_default()
        ));
    }
    for change in report["settings"].as_array().into_iter().flatten() {
        out.push_str(&format!(
            "  settings changed: {} (copy: {})\n",
            change["file"].as_str().unwrap_or_default(),
            change["backup"].as_str().unwrap_or("none")
        ));
    }
    for next in report["next"].as_array().into_iter().flatten() {
        out.push_str(&format!("next: {}\n", next.as_str().unwrap_or_default()));
    }
    out
}

fn build_text(job: &Value) -> String {
    let result = &job["result"];
    let mut out = format!(
        "build {}: {} errors, {} warnings{}\n",
        job["state"].as_str().unwrap_or("?"),
        result["errors"].as_u64().unwrap_or(0),
        result["warnings"].as_u64().unwrap_or(0),
        job["error"]
            .as_str()
            .map(|e| format!(" — {e}"))
            .unwrap_or_default()
    );
    let log = result["log"].as_str().or(job["log"].as_str());
    if let Some(log) = log
        && let Ok(bytes) = std::fs::read(log)
    {
        let text = String::from_utf8_lossy(&bytes);
        let errors: Vec<&str> = text
            .lines()
            .filter(|line| line.contains(": error ") || line.contains(": fatal error "))
            .collect();
        let mut seen = std::collections::BTreeSet::new();
        for line in errors
            .iter()
            .filter(|line| seen.insert(line.trim()))
            .take(20)
        {
            out.push_str(&format!("  {}\n", line.trim()));
        }
        out.push_str(&format!("log: {log}\n"));
    }
    out
}

/// `settings/agent.json` `switch`: `ask` (only when the person asked; the default), `never`, or
/// `follow` (the analysis tools move the editor to the pattern they are asked about).
pub(crate) fn switch_policy(root: &Path) -> String {
    read_json::<Value>(&root.join("settings").join("agent.json"))
        .ok()
        .and_then(|v| v.get("switch").and_then(Value::as_str).map(str::to_string))
        .filter(|v| matches!(v.as_str(), "ask" | "never" | "follow"))
        .unwrap_or_else(|| "ask".to_string())
}

/// `file`, or `files` (an array or a comma-separated string).
fn file_list(args: &Value) -> Vec<PathBuf> {
    let mut files: Vec<PathBuf> = Vec::new();
    if let Some(file) = string(args, "file") {
        files.push(PathBuf::from(file));
    }
    match args.get("files") {
        Some(Value::Array(items)) => {
            files.extend(items.iter().filter_map(Value::as_str).map(PathBuf::from))
        }
        Some(Value::String(list)) => files.extend(
            list.split(',')
                .map(str::trim)
                .filter(|item| !item.is_empty())
                .map(PathBuf::from),
        ),
        _ => {}
    }
    files
}

/// Who resolves a kind of the mirror's list, and how.
fn mirror_kind_remedy(kind: &str) -> (&'static str, &'static str) {
    match kind {
        "undecided" => (
            "ai",
            "compare the readings (mirror_readings with file) and record one (set_reading)",
        ),
        "estimated" => (
            "ai",
            "compare the readings; set_reading reading=estimate accepts the estimate, or record the right one",
        ),
        "failed" => (
            "human",
            "the reason is beside each file (in_use: close the program that holds it; override-mismatch: the agent records a reading that fits)",
        ),
        "stale" => ("auto", "fix syncs the mirror again"),
        "not_listed" => (
            "auto",
            "fix adds the files the patterns use to mixenc's extra table (mirror_extra by hand)",
        ),
        _ => (
            "human",
            "a person chose to skip it (set_reading with a reading takes it back)",
        ),
    }
}

fn tool(name: &str, description: &str, properties: Value, required: &[&str]) -> Value {
    json!({
        "name": name,
        "description": description,
        "inputSchema": { "type": "object", "properties": properties, "required": required }
    })
}

fn tools() -> Value {
    let place = json!({
        "repository": { "type": "string", "description": REPO },
        "unit": { "type": "string", "description": UNIT },
        "profile": { "type": "string", "description": PROFILE },
    });
    let with = |extra: Value| {
        let mut p = place.clone();
        for (k, v) in extra.as_object().expect("object") {
            p[k] = v.clone();
        }
        p
    };
    let symbol = json!({
        "symbol": { "type": "string", "description": "The symbol's name (Foo::Init, or just Init)." },
        "path": { "type": "string", "description": "The file where the name is written (with line), to pick one." },
        "line": { "type": "integer", "description": "1-based line of path where the name is written." },
        "wait_seconds": { "type": "integer", "description": "How long to wait for the index (default 60)." },
        "partial": { "type": "boolean", "description": "Answer from an index that is not complete, marked so (default false)." },
    });
    json!([
        tool(
            "status",
            "The registered workspaces' repositories and patterns: database, index, gaps (complete or not), the mirror and the editor's clangd. Start here.",
            json!({ "workspace": { "type": "string", "description": "Only this .code-workspace." },
                     "repository": { "type": "string", "description": REPO },
                     "wait_seconds": { "type": "integer", "description": "How long to wait for repositories that must be read again (default 20): a repository with a job, or not read in time, shows its previous result." } }),
            &[]
        ),
        tool(
            "check",
            "A pattern's gaps (what answers may miss), by kind, with who resolves each (ai/human) and how; a few files per kind unless details.",
            with(
                json!({ "details": { "type": "boolean", "description": "List every file (up to 200 per kind)." },
                          "kind": { "type": "string", "description": "Only this kind." } })
            ),
            &["repository"]
        ),
        tool(
            "fix",
            "Run every automatic remedy (database, mirror, index) for the pattern the editor reads (or the one given) and return what was fixed and what is left, each with who and how.",
            with(
                json!({ "workspace": { "type": "string", "description": "Every repository of this .code-workspace." },
                          "all_patterns": { "type": "boolean", "description": "Every target pattern with a database." },
                          "wait_seconds": { "type": "integer", "description": WAIT } })
            ),
            &[]
        ),
        tool(
            "repair",
            "Repair a broken .code-workspace, editor clangd settings and the stable bin without database, build or index work.",
            json!({ "workspace": { "type": "string", "description": "The .code-workspace file." },
                    "dry_run": { "type": "boolean", "description": "Show repairs without writing." },
                    "wait_seconds": { "type": "integer", "description": WAIT } }),
            &[]
        ),
        tool(
            "prepare",
            "Make a workspace's (or a repository's) patterns analysable: register, database, build when generated files are missing, mirror, index, clangd settings (a copy of each changed file is kept). Takes minutes the first time.",
            with(
                json!({ "workspace": { "type": "string", "description": "The .code-workspace file." },
                          "build": { "type": "string", "enum": ["auto", "always", "never"] },
                          "all_patterns": { "type": "boolean" },
                          "wait_seconds": { "type": "integer", "description": WAIT } })
            ),
            &[]
        ),
        tool(
            "switch",
            "Change the pattern the person's editor reads. Only when the person asked for it; analysing a pattern never needs it.",
            place.clone(),
            &["repository", "unit", "profile"]
        ),
        tool(
            "build",
            "Build the pattern (MSBuild through lazymsbuild) and return its errors briefly. Only when the person asks for a build, or check/fix says one is needed (missing_generated, db_build_drift): answering questions about the code never needs it.",
            with(json!({ "wait_seconds": { "type": "integer", "description": WAIT } })),
            &["repository"]
        ),
        tool(
            "mirror_readings",
            "Files whose encoding is only estimated or undecided; with file, the lines that read differently in two readings side by side.",
            with(
                json!({ "file": { "type": "string", "description": "The file to compare." },
                          "readings": { "type": "string", "description": "Comma-separated readings (default cp932,euc-jp)." } })
            ),
            &["repository"]
        ),
        tool(
            "set_reading",
            "Record how files are read (mixenc's overrides), with the reason; the mirror and index follow. reading=estimate accepts each file's estimate.",
            with(json!({ "file": { "type": "string" },
                          "files": { "type": "array", "items": { "type": "string" }, "description": "Several files at once." },
                          "reading": { "type": "string", "description": "cp932, euc-jp, utf8, utf8-bom, utf16le, iso-2022-jp, skip, or estimate" },
                          "reason": { "type": "string" } })),
            &["repository", "reading", "reason"]
        ),
        tool(
            "mirror_files",
            "The files the mirror leaves out, only estimated, or has stale, by kind (undecided, estimated, failed, stale, not_listed, skipped), each kind with who resolves it and how.",
            with(
                json!({ "kind": { "type": "string", "enum": ["undecided", "estimated", "failed", "stale", "not_listed", "skipped"] } })
            ),
            &["repository"]
        ),
        tool(
            "mirror_extra",
            "Mirror files git does not list (a generated header .gitignore hides; mixenc's extra table), or stop with remove; the mirror and index follow. fix already adds the ones the patterns use.",
            with(json!({ "file": { "type": "string" },
                          "files": { "type": "array", "items": { "type": "string" } },
                          "remove": { "type": "boolean" },
                          "reason": { "type": "string" } })),
            &["repository", "reason"]
        ),
        tool(
            "find_symbol",
            "Where a symbol is defined (clangd's index of the pattern).",
            with(symbol.clone()),
            &["repository", "symbol"]
        ),
        tool(
            "definition",
            "The definition of the symbol at a place.",
            with(symbol.clone()),
            &["repository", "symbol"]
        ),
        tool(
            "references",
            "Every reference to a symbol: clangd's and a text search's together, each text-only match with why clangd did not count it; for a virtual function also the calls through its bases.",
            with(symbol.clone()),
            &["repository", "symbol"]
        ),
        tool(
            "call_hierarchy",
            "Who calls a function (incoming) or what it calls (outgoing).",
            with({
                let mut s = symbol.clone();
                s["direction"] = json!({ "type": "string", "enum": ["incoming", "outgoing"] });
                s["depth"] =
                    json!({ "type": "integer", "description": "Levels (default 1, at most 3)." });
                s
            }),
            &["repository", "symbol"]
        ),
        tool(
            "type_hierarchy",
            "The bases and derived classes of a class.",
            with(symbol.clone()),
            &["repository", "symbol"]
        ),
        tool(
            "outline",
            "The symbols of a file.",
            with(json!({ "path": { "type": "string" } })),
            &["path"]
        ),
        tool(
            "read_lines",
            "Lines of a file, read in its own encoding.",
            with(
                json!({ "path": { "type": "string" }, "start": { "type": "integer" }, "end": { "type": "integer" } })
            ),
            &["path"]
        ),
        tool(
            "search",
            "Search the repository's text (files read in their own encoding).",
            with(
                json!({ "pattern": { "type": "string", "description": "Text, or a regular expression with regex: true." },
                          "regex": { "type": "boolean" }, "glob": { "type": "string" },
                          "limit": { "type": "integer" } })
            ),
            &["repository", "pattern"]
        ),
        tool(
            "diagnose",
            "clangd's diagnostics for a file in the pattern.",
            with(json!({ "path": { "type": "string" } })),
            &["path"]
        ),
    ])
}

// ----- registration ---------------------------------------------------------------------------

/// Registers the MCP server for Claude Code, Copilot CLI and VS Code (user level), or takes it out.
pub fn register(bin: &Path, options: &Options) -> Vec<Item> {
    let exe = bin.join(if cfg!(windows) {
        "repoprobe.exe"
    } else {
        "repoprobe"
    });
    let exe_text = display_path(&exe);
    let mut items = vec![claude_code(&exe_text, options)];
    match crate::install::copilot_home() {
        Some(home) => items.push(json_server(
            &home.join("mcp-config.json"),
            "mcpServers",
            json!({ "type": "local", "command": exe_text, "args": ["mcp"], "tools": ["*"] }),
            options,
        )),
        None => items.push(Item::new(
            "mcp",
            "Copilot CLI",
            "skipped",
            Some("Copilot CLI is not on this PC".to_string()),
        )),
    }
    match vscode_user_dir() {
        Some(dir) => items.push(json_server(
            &dir.join("mcp.json"),
            "servers",
            json!({ "type": "stdio", "command": exe_text, "args": ["mcp"] }),
            options,
        )),
        None => items.push(Item::new(
            "mcp",
            "VS Code",
            "skipped",
            Some("VS Code's user settings are not on this PC".to_string()),
        )),
    }
    items
}

fn vscode_user_dir() -> Option<PathBuf> {
    let base = std::env::var_os("REPOPROBE_VSCODE_USER")
        .map(PathBuf::from)
        .or_else(|| {
            std::env::var_os("APPDATA").map(|a| PathBuf::from(a).join("Code").join("User"))
        })?;
    base.is_dir().then_some(base)
}

fn claude_code(exe: &str, options: &Options) -> Item {
    let claude = if cfg!(windows) {
        "claude.cmd"
    } else {
        "claude"
    };
    let current = command(claude).args(["mcp", "get", "repoprobe"]).output();
    let Ok(current) = current else {
        return Item::new(
            "mcp",
            "Claude Code",
            "skipped",
            Some("claude is not on PATH".to_string()),
        );
    };
    let text = String::from_utf8_lossy(&current.stdout).to_string();
    let present = current.status.success();
    let same = present && text.contains(exe) && text.to_lowercase().contains("user");
    if options.remove {
        if !present {
            return Item::new("mcp", "Claude Code", "absent", None);
        }
        if options.dry_run {
            return Item::new("mcp", "Claude Code", "planned", None);
        }
        let out = command(claude)
            .args(["mcp", "remove", "repoprobe", "--scope", "user"])
            .output();
        return match out {
            Ok(o) if o.status.success() => Item::new("mcp", "Claude Code", "removed", None),
            Ok(o) => Item::new(
                "mcp",
                "Claude Code",
                "failed",
                Some(String::from_utf8_lossy(&o.stderr).trim().to_string()),
            ),
            Err(e) => Item::new("mcp", "Claude Code", "failed", Some(e.to_string())),
        };
    }
    if same {
        return Item::new("mcp", "Claude Code", "unchanged", None);
    }
    if options.dry_run {
        return Item::new("mcp", "Claude Code", "planned", None);
    }
    if present {
        let _ = command(claude)
            .args(["mcp", "remove", "repoprobe", "--scope", "user"])
            .output();
    }
    match command(claude)
        .args([
            "mcp",
            "add",
            "--scope",
            "user",
            "repoprobe",
            "--",
            exe,
            "mcp",
        ])
        .output()
    {
        Ok(o) if o.status.success() => Item::new(
            "mcp",
            "Claude Code",
            if present { "updated" } else { "installed" },
            None,
        ),
        Ok(o) => Item::new(
            "mcp",
            "Claude Code",
            "failed",
            Some(String::from_utf8_lossy(&o.stderr).trim().to_string()),
        ),
        Err(e) => Item::new("mcp", "Claude Code", "failed", Some(e.to_string())),
    }
}

/// Puts `entry` under `section.repoprobe` of a JSON settings file (or takes it out), keeping a copy
/// of the file as it was. A file with comments is left alone (reported as skipped).
fn json_server(file: &Path, section: &str, entry: Value, options: &Options) -> Item {
    let target = display_path(file);
    let text = std::fs::read_to_string(file).ok();
    let mut value: Value = match &text {
        Some(text) => match serde_json::from_str(text) {
            Ok(value) => value,
            Err(_) => {
                return Item::new(
                    "mcp",
                    target,
                    "skipped",
                    Some(
                        "not plain JSON (comments?): add the repoprobe server by hand".to_string(),
                    ),
                );
            }
        },
        None => json!({}),
    };
    let current = value.get(section).and_then(|s| s.get("repoprobe")).cloned();
    if options.remove {
        if current.is_none() {
            return Item::new("mcp", target, "absent", None);
        }
        if options.dry_run {
            return Item::new("mcp", target, "planned", None);
        }
        if let Some(servers) = value.get_mut(section).and_then(Value::as_object_mut) {
            servers.remove("repoprobe");
        }
    } else {
        if current.as_ref() == Some(&entry) {
            return Item::new("mcp", target, "unchanged", None);
        }
        if options.dry_run {
            return Item::new("mcp", target, "planned", None);
        }
        if !value.get(section).is_some_and(Value::is_object) {
            value[section] = json!({});
        }
        value[section]["repoprobe"] = entry;
    }
    let backup = text.as_ref().and_then(|_| backup_copy(file).ok());
    let written = serde_json::to_string_pretty(&value)
        .map_err(anyhow::Error::from)
        .and_then(|text| {
            if let Some(parent) = file.parent() {
                std::fs::create_dir_all(parent)?;
            }
            std::fs::write(file, text + "\n").map_err(anyhow::Error::from)
        });
    match written {
        Ok(()) => Item::new(
            "mcp",
            target,
            match (options.remove, current.is_some()) {
                (true, _) => "removed",
                (false, true) => "updated",
                (false, false) => "installed",
            },
            backup.map(|b| format!("copy of the file as it was: {}", display_path(&b))),
        ),
        Err(error) => Item::new("mcp", target, "failed", Some(format!("{error:#}"))),
    }
}

fn backup_copy(file: &Path) -> Result<PathBuf> {
    let dir = root_dir()?.join("backups");
    std::fs::create_dir_all(&dir)?;
    let name = format!(
        "{}-{}",
        chrono::Local::now().format("%Y%m%d-%H%M%S"),
        file.file_name()
            .map(|n| n.to_string_lossy().to_string())
            .unwrap_or_default()
    );
    let copy = dir.join(name);
    std::fs::copy(file, &copy)?;
    Ok(copy)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_protocol_answers_initialize_list_and_an_unknown_tool() {
        let temp = tempfile::tempdir().unwrap();
        // SAFETY: tests in this module do not read the variable concurrently with this write.
        unsafe { std::env::set_var("REPOPROBE_MCP_NO_FIX", "1") };
        let mut server = Server::new(temp.path().to_path_buf());
        let init = server
            .handle(&json!({ "jsonrpc": "2.0", "id": 1, "method": "initialize", "params": { "protocolVersion": "2025-06-18" } }))
            .unwrap();
        assert_eq!(init["result"]["protocolVersion"], "2025-06-18");
        assert_eq!(init["result"]["serverInfo"]["name"], "repoprobe");
        assert!(
            server
                .handle(&json!({ "jsonrpc": "2.0", "method": "notifications/initialized" }))
                .is_none()
        );
        let list = server
            .handle(&json!({ "jsonrpc": "2.0", "id": 2, "method": "tools/list" }))
            .unwrap();
        let names: Vec<&str> = list["result"]["tools"]
            .as_array()
            .unwrap()
            .iter()
            .map(|t| t["name"].as_str().unwrap())
            .collect();
        for name in [
            "status",
            "check",
            "fix",
            "prepare",
            "switch",
            "build",
            "mirror_readings",
            "set_reading",
            "mirror_files",
            "mirror_extra",
            "find_symbol",
            "definition",
            "references",
            "call_hierarchy",
            "type_hierarchy",
            "outline",
            "read_lines",
            "search",
            "diagnose",
        ] {
            assert!(names.contains(&name), "{name}");
        }
        let unknown = server
            .handle(&json!({ "jsonrpc": "2.0", "id": 3, "method": "tools/call", "params": { "name": "rm", "arguments": {} } }))
            .unwrap();
        assert_eq!(unknown["result"]["isError"], true);
        let no_repo = server
            .handle(&json!({ "jsonrpc": "2.0", "id": 4, "method": "tools/call", "params": { "name": "check", "arguments": {} } }))
            .unwrap();
        let text = no_repo["result"]["content"][0]["text"].as_str().unwrap();
        assert!(text.contains("name the repository"), "{text}");
    }

    #[test]
    fn the_gap_line_says_complete_only_with_nothing_left_or_unchecked() {
        let mut check = CheckResult {
            repo: "r".into(),
            unit: "A.sln".into(),
            profile: "Debug|x64".into(),
            gaps: Default::default(),
            files: Default::default(),
        };
        assert_eq!(
            gap_line(&check, "r A.sln Debug|x64"),
            "gaps 0 (complete) · r A.sln Debug|x64"
        );
        check.gaps.unchecked_kinds = vec!["db_build_drift".into()];
        assert!(gap_line(&check, "s").starts_with("gaps 0 · not checked: db_build_drift"));
        check.gaps.kinds.insert("index_stale".into(), 2);
        check.gaps.total = 2;
        assert!(
            gap_line(&check, "s")
                .starts_with("gaps 2 (index_stale 2); not checked: db_build_drift")
        );
    }
}
