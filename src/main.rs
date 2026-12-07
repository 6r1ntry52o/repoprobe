use anyhow::{Context, Result, bail};
use clap::error::ErrorKind;
use clap::{Args, Parser, Subcommand, ValueEnum};
use repoprobe::jobs;
use repoprobe::model::Policy;
use repoprobe::status::{delete_orphan, discover_units, find_orphans};
use repoprobe::storage::*;
use repoprobe::workspace::{move_repo_setting, parse_workspace};
use std::path::{Path, PathBuf};

#[derive(Debug, Parser)]
#[command(name = "repoprobe", version, about)]
struct Cli {
    #[command(subcommand)]
    command: Command,
}

#[derive(Debug, Subcommand)]
enum Command {
    /// Print or configure the repoprobe data root.
    Root {
        #[arg(long, value_name = "DIR")]
        set: Option<PathBuf>,
    },
    /// Manage registered VS Code workspaces.
    Workspace {
        #[command(subcommand)]
        command: WorkspaceCommand,
    },
    /// Set a unit or pattern policy.
    Set(SetArgs),
    /// Add or remove a repository-relative skip glob.
    Skip(SkipArgs),
    /// Mark all current patterns in a repository as seen.
    Ack { repo: String },
    /// Manage registered repositories.
    Repo {
        #[command(subcommand)]
        command: RepoCommand,
    },
    /// Show the repository and pattern ledger.
    Status(StatusArgs),
    /// List index gaps for a pattern.
    Check(CheckArgs),
    /// Make a unit/profile active.
    Switch(SwitchArgs),
    /// Queue a compilation database sync.
    Db(OperationArgs),
    /// Queue a build.
    Build(OperationArgs),
    /// Queue clangd background indexing.
    Index(OperationArgs),
    /// Queue mirror synchronization.
    Mirror(MirrorArgs),
    /// Make every repository of a workspace analysable with clangd, in one call.
    Prepare(PrepareArgs),
    /// Repair a broken workspace, clangd settings and the stable bin without database work.
    Repair(RepairArgs),
    /// Run the automatic remedies (database, mirror, index) and report what is left.
    Fix(FixArgs),
    /// List the files the mirror leaves out, only estimated, or has stale, by kind.
    Files(FilesArgs),
    /// Show the lines of a file that read differently in two readings (default CP932 and EUC-JP).
    Readings(ReadingsArgs),
    /// Decide how files are read (mixenc's overrides): an encoding, skip, or estimate (accept the
    /// reading each was estimated as).
    Reading(ReadingArgs),
    /// Mirror files git does not list (mixenc's extra table), or stop (--remove).
    Extra(ExtraArgs),
    /// Install, remove or show the git hooks that run fix after a checkout, merge or rebase.
    Hooks {
        #[command(subcommand)]
        command: HooksCommand,
    },
    /// Install or update the hooks, the agent skill, the MCP server and the editor parts.
    Install(InstallArgs),
    /// The MCP server for agents (JSON-RPC over stdin and stdout; one per agent session).
    Mcp,
    /// List jobs.
    Jobs(JobsArgs),
    /// Cancel jobs.
    Cancel(CancelArgs),
    /// Run a queued job (internal).
    #[command(hide = true)]
    JobWorker { job_id: String },
    /// Read repositories a status left half read (internal).
    #[command(hide = true)]
    RefreshRepos {
        #[arg(long)]
        after: Option<u32>,
        ids: Vec<String>,
    },
    /// List orphaned repository data.
    Orphans {
        #[arg(long, value_name = "ID")]
        delete: Option<String>,
    },
}

#[derive(Debug, Subcommand)]
enum WorkspaceCommand {
    /// Register a JSONC .code-workspace and its folders.
    Add { file: PathBuf },
    /// List registered workspaces.
    List,
    /// Read a workspace file again and update its repositories.
    Reload { workspace: String },
    /// Unregister a workspace without deleting repository data.
    Remove { workspace: String },
}

#[derive(Debug, Subcommand)]
enum HooksCommand {
    /// Put the hooks into these repositories (all of the registered workspaces when none).
    Install {
        repos: Vec<String>,
        #[arg(long)]
        json: bool,
    },
    /// Take the hooks out (and remember it: install then leaves the repository alone).
    Uninstall {
        repos: Vec<String>,
        #[arg(long)]
        json: bool,
    },
    /// Show the hooks of these repositories (all registered when none).
    Status {
        repos: Vec<String>,
        #[arg(long)]
        json: bool,
    },
}

#[derive(Debug, Subcommand)]
enum RepoCommand {
    /// Point an existing repository ID at a moved folder.
    Move { id: String, path: PathBuf },
}

#[derive(Debug, Clone, Copy, ValueEnum)]
enum PolicyArg {
    Target,
    Excluded,
    Hidden,
}

impl From<PolicyArg> for Policy {
    fn from(value: PolicyArg) -> Self {
        match value {
            PolicyArg::Target => Self::Target,
            PolicyArg::Excluded => Self::Excluded,
            PolicyArg::Hidden => Self::Hidden,
        }
    }
}

#[derive(Debug, Args)]
struct SetArgs {
    repo: String,
    unit: String,
    pattern: Option<String>,
    #[arg(long, value_enum)]
    policy: PolicyArg,
    #[arg(long)]
    reason: Option<String>,
}

#[derive(Debug, Args)]
struct SkipArgs {
    repo: String,
    glob: String,
    #[arg(long)]
    remove: bool,
}

#[derive(Debug, Args)]
struct StatusArgs {
    #[arg(long)]
    workspace: Option<PathBuf>,
    #[arg(long)]
    json: bool,
    /// Read every repository again from scratch (waits as long as it takes).
    #[arg(long)]
    refresh: bool,
    /// Seconds to wait for repositories that must be read again (default 20, or
    /// REPOPROBE_STATUS_WAIT; 0 = as long as it takes). A repository with a job, or not read in
    /// time, shows its previous result ("previous") and is read again in the background.
    #[arg(long, value_name = "SECONDS")]
    wait_seconds: Option<u64>,
}

#[derive(Debug, Args)]
struct SwitchArgs {
    repo: String,
    unit: String,
    profile: String,
    #[arg(long)]
    prepare: bool,
    #[arg(long)]
    json: bool,
}

#[derive(Debug, Args)]
struct CheckArgs {
    repo: String,
    unit: Option<String>,
    profile: Option<String>,
    #[arg(long)]
    json: bool,
}

#[derive(Debug, Args)]
struct OperationArgs {
    repo: String,
    unit: String,
    profile: String,
    #[arg(long)]
    rebuild: bool,
    #[arg(long)]
    wait: bool,
    #[arg(long)]
    json: bool,
}

#[derive(Debug, Args)]
struct MirrorArgs {
    repo: String,
    #[arg(long)]
    rebuild: bool,
    #[arg(long)]
    wait: bool,
    #[arg(long)]
    json: bool,
}

#[derive(Debug, Clone, Copy, ValueEnum)]
enum BuildArg {
    Auto,
    Always,
    Never,
}

#[derive(Debug, Args)]
struct PrepareArgs {
    /// Only this repository (ID, path or folder name).
    repo: Option<String>,
    /// The .code-workspace (registered when it is not yet).
    #[arg(long, value_name = "FILE")]
    workspace: Option<PathBuf>,
    /// The build unit to prepare (with --profile and a repository).
    #[arg(long, requires = "profile")]
    unit: Option<String>,
    /// The CONFIGURATION|PLATFORM to prepare (with --unit).
    #[arg(long, requires = "unit")]
    profile: Option<String>,
    /// Also make the databases of every other target pattern.
    #[arg(long)]
    all_patterns: bool,
    /// When to build: auto builds when generated files are missing.
    #[arg(long, value_enum, default_value = "auto")]
    build: BuildArg,
    /// Do not write clangd settings (the workspace's and Copilot CLI's).
    #[arg(long)]
    no_settings: bool,
    /// Report the state and the plan without running anything.
    #[arg(long)]
    dry_run: bool,
    #[arg(long)]
    json: bool,
}

#[derive(Debug, Args)]
struct FilesArgs {
    /// The repository (ID, path, folder name, or a folder inside it).
    #[arg(long)]
    repo: String,
    /// undecided, estimated, failed, stale, not_listed or skipped (default: all).
    #[arg(long)]
    kind: Option<String>,
    /// Read the repository again first (default: as the last status left it).
    #[arg(long)]
    refresh: bool,
    #[arg(long)]
    json: bool,
}

#[derive(Debug, Args)]
struct ReadingsArgs {
    #[arg(long)]
    repo: String,
    file: PathBuf,
    /// The readings to compare, separated by commas (default cp932,euc-jp).
    #[arg(long = "as", value_delimiter = ',')]
    readings: Vec<String>,
    /// The most lines to show.
    #[arg(long, default_value_t = 200)]
    limit: usize,
    #[arg(long)]
    json: bool,
}

#[derive(Debug, Args)]
struct ReadingArgs {
    #[arg(long)]
    repo: String,
    #[arg(required = true)]
    files: Vec<PathBuf>,
    /// cp932, euc-jp, utf8, ... skip, or estimate.
    #[arg(long = "as")]
    reading: String,
    /// Why (kept in the root's settings\readings.log).
    #[arg(long)]
    reason: String,
    #[arg(long)]
    json: bool,
}

#[derive(Debug, Args)]
struct ExtraArgs {
    #[arg(long)]
    repo: String,
    #[arg(required = true)]
    files: Vec<PathBuf>,
    #[arg(long)]
    remove: bool,
    /// Why (kept in the root's settings\extra.log).
    #[arg(long, default_value = "manual")]
    reason: String,
    #[arg(long)]
    json: bool,
}

#[derive(Debug, Args)]
struct FixArgs {
    /// The repository (ID, path, folder name, or a folder inside it).
    #[arg(long)]
    repo: Option<String>,
    /// The repositories of this .code-workspace (default: every registered workspace).
    #[arg(long, value_name = "FILE")]
    workspace: Option<PathBuf>,
    /// The build unit (with --profile and --repo).
    #[arg(long, requires = "profile")]
    unit: Option<String>,
    /// The CONFIGURATION|PLATFORM (with --unit).
    #[arg(long, requires = "unit")]
    profile: Option<String>,
    /// Every target pattern with a database, not only the one the editor reads.
    #[arg(long)]
    all_patterns: bool,
    /// What started it (manual, post-checkout, post-merge, post-rewrite, open, session, db, build).
    #[arg(long, default_value = "manual")]
    trigger: String,
    /// Start in the background and return at once (the hooks and editors use it).
    #[arg(long)]
    detach: bool,
    /// Report the plan without running anything.
    #[arg(long)]
    dry_run: bool,
    #[arg(long)]
    json: bool,
}

#[derive(Debug, Args)]
struct RepairArgs {
    /// The .code-workspace to repair (default: every registered workspace).
    #[arg(long, value_name = "FILE")]
    workspace: Option<PathBuf>,
    /// Report the repairs without writing.
    #[arg(long)]
    dry_run: bool,
    #[arg(long)]
    json: bool,
}

#[derive(Debug, Args)]
struct InstallArgs {
    /// Install the VS Code extension from this VSIX.
    #[arg(long, value_name = "FILE")]
    vsix: Option<PathBuf>,
    /// Only these parts (bin, vscode, hooks, skill, mcp, nvim).
    #[arg(long, value_delimiter = ',')]
    only: Vec<String>,
    /// Take everything out again.
    #[arg(long)]
    remove: bool,
    #[arg(long)]
    dry_run: bool,
    #[arg(long)]
    json: bool,
}

#[derive(Debug, Args)]
struct JobsArgs {
    #[arg(long)]
    all: bool,
    #[arg(long)]
    json: bool,
}

#[derive(Debug, Args)]
struct CancelArgs {
    job_id: Option<String>,
    #[arg(long, conflicts_with = "job_id")]
    all: bool,
    #[arg(long)]
    json: bool,
}

fn main() {
    jobs::disinherit_std_handles();
    let cli = match Cli::try_parse() {
        Ok(cli) => cli,
        Err(error) => {
            error.print().ok();
            let code = match error.kind() {
                ErrorKind::DisplayHelp | ErrorKind::DisplayVersion => 0,
                _ => 1,
            };
            std::process::exit(code);
        }
    };
    if let Err(error) = run(cli) {
        eprintln!("error: {error:#}");
        std::process::exit(1);
    }
}

fn run(cli: Cli) -> Result<()> {
    if let Command::Root { set } = cli.command {
        let root = match set {
            Some(path) => {
                let path = set_root(&path)?;
                eprintln!(
                    "root set to {}; existing data was not moved",
                    path.display()
                );
                path
            }
            None => root_dir()?,
        };
        println!("{}", display_path(&root));
        return Ok(());
    }

    let root = root_dir()?;
    ensure_layout(&root)?;
    match cli.command {
        Command::Root { .. } => unreachable!(),
        Command::Workspace { command } => workspace_command(&root, command),
        Command::Set(args) => set_command(&root, args),
        Command::Skip(args) => skip_command(&root, args),
        Command::Ack { repo } => ack_command(&root, &repo),
        Command::Repo { command } => match command {
            RepoCommand::Move { id, path } => move_repo_setting(&root, &id, &path),
        },
        Command::Status(args) => status_command(&root, args),
        Command::Check(args) => check_command(&root, args),
        Command::Orphans { delete } => orphan_command(&root, delete.as_deref()),
        Command::Switch(args) => switch_command(&root, args),
        Command::Db(args) => operation_command(&root, jobs::JobKindArg::Db, args),
        Command::Build(args) => operation_command(&root, jobs::JobKindArg::Build, args),
        Command::Index(args) => operation_command(&root, jobs::JobKindArg::Index, args),
        Command::Mirror(args) => mirror_command(&root, args),
        Command::Prepare(args) => prepare_command(&root, args),
        Command::Repair(args) => repair_command(&root, args),
        Command::Fix(args) => fix_command(&root, args),
        Command::Files(args) => files_command(&root, args),
        Command::Readings(args) => readings_command(&root, args),
        Command::Reading(args) => reading_command(&root, args),
        Command::Extra(args) => extra_command(&root, args),
        Command::Hooks { command } => hooks_command(&root, command),
        Command::Install(args) => install_command(&root, args),
        Command::Mcp => repoprobe::mcp::serve(&root),
        Command::Jobs(args) => jobs_command(&root, args),
        Command::Cancel(args) => cancel_command(&root, args),
        Command::RefreshRepos { after, ids } => {
            repoprobe::refresh::refresh_repos(&root, after, &ids)
        }
        Command::JobWorker { job_id } => {
            let cancelled = jobs::run_worker(&root, &job_id)?;
            if cancelled {
                std::process::exit(130);
            }

            Ok(())
        }
    }
}

fn files_command(root: &Path, args: FilesArgs) -> Result<()> {
    let settings = repoprobe::fix::resolve_repo(root, &args.repo)?;
    let files = repoprobe::mirror_ops::files(root, &settings, args.kind.as_deref(), args.refresh)?;
    if args.json {
        println!(
            "{}",
            serde_json::to_string_pretty(&serde_json::json!({ "files": files }))?
        );
        return Ok(());
    }
    for file in &files {
        println!(
            "{}	{}	{}	{}",
            file.kind,
            file.path,
            file.judged.as_deref().unwrap_or("-"),
            file.guess
                .as_deref()
                .or(file.problem.as_deref())
                .unwrap_or("-")
        );
    }
    Ok(())
}

fn readings_command(root: &Path, args: ReadingsArgs) -> Result<()> {
    let settings = repoprobe::fix::resolve_repo(root, &args.repo)?;
    let found =
        repoprobe::mirror_ops::readings(root, &settings, &args.file, &args.readings, args.limit)?;
    if args.json {
        println!("{}", serde_json::to_string_pretty(&found)?);
        return Ok(());
    }
    println!("{} ({})", found.path, found.readings.join(" | "));
    for (line, texts) in &found.lines {
        println!("{line}: {}", texts.join("  |  "));
    }
    if found.more {
        println!("... more lines differ");
    }
    Ok(())
}

fn reading_command(root: &Path, args: ReadingArgs) -> Result<()> {
    let settings = repoprobe::fix::resolve_repo(root, &args.repo)?;
    let lines = repoprobe::mirror_ops::set_reading(
        root,
        &settings,
        &args.files,
        &args.reading,
        &args.reason,
    )?;
    if args.json {
        println!(
            "{}",
            serde_json::to_string_pretty(&serde_json::json!({ "done": lines }))?
        );
    } else {
        lines.iter().for_each(|line| println!("{line}"));
    }
    Ok(())
}

fn extra_command(root: &Path, args: ExtraArgs) -> Result<()> {
    let settings = repoprobe::fix::resolve_repo(root, &args.repo)?;
    let text =
        repoprobe::mirror_ops::extra(root, &settings, &args.files, args.remove, &args.reason)?;
    if args.json {
        println!(
            "{}",
            serde_json::to_string_pretty(&serde_json::json!({ "done": text }))?
        );
    } else {
        println!("{text}");
    }
    Ok(())
}

fn check_command(root: &Path, args: CheckArgs) -> Result<()> {
    let (unit, profile) = match (args.unit.as_deref(), args.profile.as_deref()) {
        (Some(unit), Some(profile)) => (unit, profile),
        (None, None) => {
            let result = repoprobe::status::check_repository(root, &args.repo)?;
            if args.json {
                println!("{}", serde_json::to_string_pretty(&result)?);
            } else {
                println!(
                    "unassigned\t{}\t{}\t{}",
                    result.unassigned.not_in_any_project.len(),
                    result.unassigned.excluded_everywhere.len(),
                    result.unassigned.total
                );
                for pattern in result.patterns {
                    println!("{}\t{}\t{}", pattern.unit, pattern.profile, pattern.total);
                }
            }
            return Ok(());
        }
        _ => bail!("unit and profile must be supplied together"),
    };
    let result = repoprobe::status::check_pattern(root, &args.repo, unit, profile)?;
    if args.json {
        println!("{}", serde_json::to_string_pretty(&result)?);
        return Ok(());
    }
    for (kind, count) in &result.gaps.kinds {
        println!("{kind}\t{count}");
        let paths: Vec<String> = match kind.as_str() {
            "index_stale" => result
                .files
                .index_stale
                .iter()
                .map(|item| item.path.clone())
                .collect(),
            "unindexed" => result.files.unindexed.clone(),
            "index_unsavable" => result.files.index_unsavable.clone(),
            "db_stale" => result
                .files
                .db_stale
                .iter()
                .map(|item| item.path.clone())
                .collect(),
            "coverage_short" => result.files.coverage_short.clone(),
            "unbuildable_project" => result
                .files
                .unbuildable_project
                .iter()
                .map(|item| item.path.clone())
                .collect(),
            "missing_generated" => result
                .files
                .missing_generated
                .iter()
                .map(|item| item.name.clone())
                .collect(),
            "include_not_found" => result
                .files
                .include_not_found
                .iter()
                .map(|item| item.name.clone())
                .collect(),
            "outside_workspace" => result.files.outside_workspace.clone(),
            "clang_unreadable" => result
                .files
                .clang_unreadable
                .iter()
                .map(|item| item.path.clone())
                .collect(),
            "parse_errors" => result.files.parse_errors.clone(),
            "mirror_missing" => result
                .files
                .mirror_missing
                .iter()
                .map(|item| format!("{} ({})", item.path, item.reason))
                .collect(),
            "mirror_stale" => result
                .files
                .mirror_stale
                .iter()
                .map(|item| format!("{} ({})", item.path, item.reason))
                .collect(),
            "reading_estimated" => result
                .files
                .reading_estimated
                .iter()
                .map(|item| format!("{} ({})", item.path, item.reason))
                .collect(),
            "build_reading_mismatch" => result
                .files
                .build_reading_mismatch
                .iter()
                .map(|item| {
                    format!(
                        "{} ({} -> {})",
                        item.path,
                        item.msvc.as_deref().unwrap_or_default(),
                        item.clangd.as_deref().unwrap_or_default()
                    )
                })
                .collect(),
            _ => Vec::new(),
        };
        for path in paths.into_iter().take(20) {
            println!("  {path}");
        }
    }
    Ok(())
}

fn switch_command(root: &Path, args: SwitchArgs) -> Result<()> {
    let result = jobs::switch(root, &args.repo, &args.unit, &args.profile, args.prepare)?;
    if args.json {
        println!("{}", serde_json::to_string_pretty(&result)?);
    } else {
        println!("{}", result.message);
    }
    if result.exit_code != 0 {
        std::process::exit(result.exit_code);
    }
    Ok(())
}

fn operation_command(root: &Path, kind: jobs::JobKindArg, args: OperationArgs) -> Result<()> {
    if args.rebuild && !matches!(kind, jobs::JobKindArg::Build | jobs::JobKindArg::Index) {
        bail!("--rebuild is only valid for build and index; db rebuilds its database by default");
    }
    let (job, created) = jobs::queue_follow_up(
        root,
        kind,
        &args.repo,
        &args.unit,
        &args.profile,
        args.rebuild,
    )?;
    if args.wait {
        let outcome = jobs::wait_job(root, &job.id, created)?;
        if args.json {
            println!("{}", serde_json::to_string_pretty(&outcome.job)?);
        } else {
            println!("{}", jobs::job_line(&outcome.job));
        }
        if outcome.cancelled {
            std::process::exit(130);
        }
        if outcome.job.state == repoprobe::model::JobState::Failed {
            bail!("{}", outcome.job.error.unwrap_or_default());
        }
    } else {
        if created {
            jobs::spawn_worker(root, &job.id)?;
        }
        if args.json {
            println!("{}", serde_json::to_string_pretty(&job)?);
        } else {
            println!("{}", job.id);
        }
    }
    Ok(())
}

fn mirror_command(root: &Path, args: MirrorArgs) -> Result<()> {
    let (job, created) = jobs::queue_mirror_with_created(root, &args.repo, args.rebuild)?;
    if args.wait {
        let outcome = jobs::wait_job(root, &job.id, created)?;
        if args.json {
            println!("{}", serde_json::to_string_pretty(&outcome.job)?);
        } else {
            println!("{}", jobs::job_line(&outcome.job));
        }
        if outcome.cancelled {
            std::process::exit(130);
        }
        if outcome.job.state == repoprobe::model::JobState::Failed {
            bail!("{}", outcome.job.error.unwrap_or_default());
        }
    } else {
        if created {
            jobs::spawn_worker(root, &job.id)?;
        }
        if args.json {
            println!("{}", serde_json::to_string_pretty(&job)?);
        } else {
            println!("{}", job.id);
        }
    }
    Ok(())
}

fn prepare_command(root: &Path, args: PrepareArgs) -> Result<()> {
    let options = repoprobe::prepare::Options {
        workspace: args.workspace,
        repo: args.repo,
        unit: args.unit,
        profile: args.profile,
        all_patterns: args.all_patterns,
        build: match args.build {
            BuildArg::Auto => repoprobe::prepare::BuildMode::Auto,
            BuildArg::Always => repoprobe::prepare::BuildMode::Always,
            BuildArg::Never => repoprobe::prepare::BuildMode::Never,
        },
        settings: !args.no_settings,
        dry_run: args.dry_run,
    };
    let report = repoprobe::prepare::run(root, &options)?;
    if args.json {
        println!("{}", serde_json::to_string_pretty(&report)?);
    } else {
        print!("{}", repoprobe::prepare::text(&report));
    }
    if !report.ready && !report.dry_run {
        std::process::exit(3);
    }
    Ok(())
}

fn fix_command(root: &Path, args: FixArgs) -> Result<()> {
    if args.detach {
        let forwarded: Vec<std::ffi::OsString> = std::env::args_os()
            .skip(1)
            .filter(|arg| arg != "--detach")
            .collect();
        let name = match &args.repo {
            Some(repo) => resolve_setting(root, repo)
                .map(|settings| settings.id)
                .unwrap_or_else(|_| "repo".to_string()),
            None => "all".to_string(),
        };
        return jobs::spawn_detached(
            &forwarded,
            &root.join("logs").join(format!("fix-{name}.log")),
        );
    }

    let options = repoprobe::fix::Options {
        workspace: args.workspace,
        repo: args.repo,
        unit: args.unit,
        profile: args.profile,
        all_patterns: args.all_patterns,
        trigger: args.trigger,
        dry_run: args.dry_run,
    };
    let report = repoprobe::fix::run(root, &options)?;
    if args.json {
        println!("{}", serde_json::to_string_pretty(&report)?);
    } else {
        print!("{}", repoprobe::fix::text(&report));
    }
    if report.remaining > 0 && options.trigger == "manual" && !report.dry_run {
        std::process::exit(3);
    }
    Ok(())
}

fn repair_command(root: &Path, args: RepairArgs) -> Result<()> {
    let report = repoprobe::repair::run(
        root,
        &repoprobe::repair::Options {
            workspace: args.workspace,
            dry_run: args.dry_run,
            settings: true,
            all_workspaces: true,
        },
    )?;
    if args.json {
        println!("{}", serde_json::to_string_pretty(&report)?);
    } else {
        print!("{}", repoprobe::repair::text(&report));
    }
    Ok(())
}

fn hooks_command(root: &Path, command: HooksCommand) -> Result<()> {
    use repoprobe::hooks;
    let (repos, json, action) = match command {
        HooksCommand::Install { repos, json } => (repos, json, "install"),
        HooksCommand::Uninstall { repos, json } => (repos, json, "uninstall"),
        HooksCommand::Status { repos, json } => (repos, json, "status"),
    };
    let named = !repos.is_empty();
    let settings = if named {
        repos
            .iter()
            .map(|repo| resolve_setting(root, repo))
            .collect::<Result<Vec<_>>>()?
    } else {
        all_repo_settings(root)?
    };
    let exe = hooks::hook_executable()?;
    let mut states = Vec::new();
    for settings in settings {
        let state = match action {
            "install" if !named && settings.hooks == Some(false) => hooks::status(&settings),
            "install" if hooks::eligible(&settings).is_err() => {
                let mut state = hooks::status(&settings);
                state.state = "skipped".to_string();
                state.detail = hooks::eligible(&settings).err();
                state
            }
            "install" => {
                let state = hooks::install(&settings, &exe)?;
                if named && settings.hooks == Some(false) {
                    hooks::remember(root, &settings, true)?;
                }
                state
            }
            "uninstall" => {
                hooks::uninstall(&settings)?;
                hooks::status(&hooks::remember(root, &settings, false)?)
            }
            _ => hooks::status(&settings),
        };
        states.push(state);
    }
    if json {
        println!("{}", serde_json::to_string_pretty(&states)?);
    } else {
        for state in states {
            println!(
                "{}\t{}\t{}{}",
                state.state,
                state.path,
                state.installed.join(","),
                state
                    .detail
                    .map(|detail| format!("\t{detail}"))
                    .unwrap_or_default()
            );
        }
    }
    Ok(())
}

fn install_command(root: &Path, args: InstallArgs) -> Result<()> {
    let options = repoprobe::install::Options {
        dry_run: args.dry_run,
        remove: args.remove,
        vsix: args.vsix,
        only: args.only,
    };
    let report = repoprobe::install::run(root, &options)?;
    if args.json {
        println!("{}", serde_json::to_string_pretty(&report)?);
    } else {
        print!("{}", repoprobe::install::text(&report));
    }
    if report.items.iter().any(|item| item.state == "failed") {
        std::process::exit(3);
    }
    Ok(())
}

fn jobs_command(root: &Path, args: JobsArgs) -> Result<()> {
    let jobs = jobs::list_jobs(root, args.all)?;
    if args.json {
        println!("{}", serde_json::to_string_pretty(&jobs)?);
    } else {
        for job in jobs {
            println!("{}", jobs::job_line(&job));
        }
    }
    Ok(())
}

fn cancel_command(root: &Path, args: CancelArgs) -> Result<()> {
    if args.all == args.job_id.is_some() {
        bail!("specify one job ID or --all");
    }
    let cancelled = if args.all {
        jobs::cancel_all(root)?
    } else {
        vec![jobs::cancel(root, args.job_id.as_deref().unwrap())?]
    };
    if args.json {
        println!("{}", serde_json::to_string_pretty(&cancelled)?);
    } else {
        for job in cancelled {
            println!("{}\t{}", job.id, serde_json::to_string(&job.state)?);
        }
    }
    Ok(())
}

fn workspace_command(root: &Path, command: WorkspaceCommand) -> Result<()> {
    match command {
        WorkspaceCommand::List => {
            let list = workspace_list(root)?;
            for workspace in list.workspaces {
                println!("{}\t{}", workspace.file, workspace.added_at);
            }
            Ok(())
        }
        WorkspaceCommand::Reload { workspace } => {
            let list = workspace_list(root)?;
            let file = registered_workspace_file(&list, &workspace)?;
            repoprobe::workspace::reload_workspace(root, &file)?;
            println!("reloaded {}", display_path(&file));
            Ok(())
        }
        WorkspaceCommand::Remove { workspace } => {
            let mut list = workspace_list(root)?;
            let file = registered_workspace_file(&list, &workspace)?;
            let before = list.workspaces.len();
            list.workspaces
                .retain(|workspace| !paths_equal(Path::new(&workspace.file), &file));
            if list.workspaces.len() == before {
                bail!("workspace is not registered: {}", file.display());
            }
            save_workspace_list(root, &list)?;
            println!("unregistered {}", display_path(&file));
            Ok(())
        }
        WorkspaceCommand::Add { file } => workspace_add(root, &file),
    }
}

fn workspace_add(root: &Path, file: &Path) -> Result<()> {
    let (workspace, paths) = parse_workspace(file)?;
    let file = absolute(file)?;
    let mut registered = Vec::new();
    for path in paths {
        if path.is_dir() {
            registered.push(register_repo(root, &path)?);
        }
    }
    let mut list = workspace_list(root)?;
    if let Some(existing) = list
        .workspaces
        .iter_mut()
        .find(|item| paths_equal(Path::new(&item.file), &file))
    {
        existing.file = display_path(&file);
        existing.fingerprint = repoprobe::workspace::workspace_fingerprint(&file);
    } else {
        list.workspaces.push(registered_workspace(&file));
    }
    save_workspace_list(root, &list)?;

    println!("Registered {}", display_path(&file));
    for settings in &registered {
        let units = match discover_units(root, settings, true) {
            Ok(units) => units,
            Err(error) => {
                println!("    discovery error: {error:#}; repository remains registered");
                Vec::new()
            }
        };
        let mut updated = settings.clone();
        for unit in &units {
            for pattern in &unit.patterns {
                let key = format!("{}|{}", unit.path, pattern.profile);
                if !updated.seen.contains(&key) {
                    updated.seen.push(key);
                }
            }
        }
        save_repo_settings(root, &updated)?;
        println!("  {} <- {}", updated.id, updated.path);
        if units.is_empty() {
            println!("    (no build units)");
        }
        for unit in units {
            println!("    {}", unit.path);
            for pattern in unit.patterns {
                println!(
                    "      {}  repoprobe set {} \"{}\" \"{}\" --policy hidden --reason <text>",
                    pattern.profile, updated.id, unit.path, pattern.profile
                );
            }
            println!(
                "      unit: repoprobe set {} \"{}\" --policy hidden --reason <text>",
                updated.id, unit.path
            );
        }
    }
    let missing = workspace.folders.len() - registered.len();
    if missing == 0 {
        println!("{} folders registered", registered.len());
    } else {
        println!(
            "{} folders registered, {missing} not found (see repoprobe status)",
            registered.len()
        );
    }
    Ok(())
}

fn registered_workspace_file(
    list: &repoprobe::model::WorkspaceList,
    identifier: &str,
) -> Result<PathBuf> {
    let asked = Path::new(identifier);
    let absolute = absolute(asked).ok();
    list.workspaces
        .iter()
        .find(|item| {
            absolute
                .as_ref()
                .is_some_and(|path| paths_equal(Path::new(&item.file), path))
                || Path::new(&item.file)
                    .file_stem()
                    .and_then(|name| name.to_str())
                    .is_some_and(|name| name.eq_ignore_ascii_case(identifier))
                || item.file.eq_ignore_ascii_case(identifier)
        })
        .map(|item| PathBuf::from(&item.file))
        .with_context(|| format!("workspace is not registered: {identifier}"))
}

fn set_command(root: &Path, args: SetArgs) -> Result<()> {
    let mut settings = resolve_setting(root, &args.repo)?;
    let units = discover_units(root, &settings, false)?;
    // Unit paths are stored with forward slashes; accept the Windows spelling too.
    let unit_path = args.unit.replace('\\', "/");
    let Some(unit) = units.iter().find(|candidate| candidate.path == unit_path) else {
        bail!(
            "unknown unit '{}'; candidates: {}",
            args.unit,
            units
                .iter()
                .map(|candidate| candidate.path.as_str())
                .collect::<Vec<_>>()
                .join(", ")
        );
    };
    if let Some(profile) = args.pattern.as_deref()
        && !unit
            .patterns
            .iter()
            .any(|candidate| candidate.profile == profile)
    {
        bail!(
            "unknown profile '{}' for '{}'; candidates: {}",
            profile,
            args.unit,
            unit.patterns
                .iter()
                .map(|candidate| candidate.profile.as_str())
                .collect::<Vec<_>>()
                .join(", ")
        );
    }
    set_policy(
        &mut settings,
        &unit_path,
        args.pattern.as_deref(),
        args.policy.into(),
        args.reason,
    )?;
    save_repo_settings(root, &settings)?;
    println!("updated {}", settings.id);
    Ok(())
}

fn skip_command(root: &Path, args: SkipArgs) -> Result<()> {
    let mut settings = resolve_setting(root, &args.repo)?;
    if args.remove {
        let before = settings.skip_folders.len();
        settings.skip_folders.retain(|item| item != &args.glob);
        if settings.skip_folders.len() == before {
            bail!("skip glob is not configured: {}", args.glob);
        }
    } else if !settings.skip_folders.contains(&args.glob) {
        settings.skip_folders.push(args.glob);
    }
    save_repo_settings(root, &settings)?;
    println!("updated {}", settings.id);
    Ok(())
}

fn ack_command(root: &Path, repo: &str) -> Result<()> {
    let mut settings = resolve_setting(root, repo)?;
    let units = discover_units(root, &settings, true)?;
    for unit in units {
        for pattern in unit.patterns {
            let key = format!("{}|{}", unit.path, pattern.profile);
            if !settings.seen.contains(&key) {
                settings.seen.push(key);
            }
        }
    }
    save_repo_settings(root, &settings)?;
    println!("acknowledged {}", settings.id);
    Ok(())
}

fn status_command(root: &Path, args: StatusArgs) -> Result<()> {
    let workspace = args.workspace.as_deref().map(absolute).transpose()?;
    let wait = if args.refresh && args.wait_seconds.is_none() {
        None
    } else {
        repoprobe::refresh::wait_from(args.wait_seconds)
    };
    let read =
        repoprobe::status::build_status_within(root, workspace.as_deref(), args.refresh, wait)?;
    let status = read.status;
    if args.json {
        println!("{}", serde_json::to_string_pretty(&status)?);
        repoprobe::refresh::continue_reading(root, &read.abandoned);
        return Ok(());
    }
    repoprobe::refresh::continue_reading(root, &read.abandoned);
    println!("root\t{}", status.root);
    for workspace in status.workspaces {
        println!("\nworkspace\t{}\t{}", workspace.name, workspace.file);
        for note in workspace.notes {
            println!("  note\t{note}");
        }
    }
    for repo in status.repos {
        println!("\n{}\t{}\t{}", repo.id, repo.kind, repo.path);
        if let Some(previous) = &repo.previous {
            println!(
                "  previous\t{} (read at {})",
                if previous.reason == "job" {
                    "a job is running: the result before it"
                } else {
                    "being read again in the background: the last result"
                },
                previous.read_at.as_deref().unwrap_or("never")
            );
        }
        if let Some(error) = repo.error {
            println!("  error\t{error}");
        }
        println!(
            "  files\t{} (cpp {}, text {}, binary {}, ignored {}, skipped {})",
            repo.files.all,
            repo.files.cpp,
            repo.files.other_text,
            repo.files.binary,
            repo.files.ignored,
            repo.files.in_skipped_folders
        );
        for unit in repo.units {
            println!(
                "  unit\t{} [{}]",
                unit.path,
                serde_json::to_string(&unit.policy)?
            );
            for pattern in unit.patterns {
                println!(
                    "    pattern\t{}\t{}\tnew={}\tactive={}\tdb={}",
                    pattern.profile,
                    serde_json::to_string(&pattern.policy)?,
                    pattern.new,
                    pattern.active,
                    pattern.db.is_some()
                );
            }
        }
        for unit in repo.skipped_units {
            println!("  skipped\t{}\t{}", unit.path, unit.reason);
        }
    }
    for orphan in status.orphans {
        println!(
            "orphan\t{}\t{}\t{} bytes",
            orphan.id, orphan.reason, orphan.size
        );
    }
    Ok(())
}

fn orphan_command(root: &Path, delete: Option<&str>) -> Result<()> {
    if let Some(id) = delete {
        delete_orphan(root, id)?;
        println!("deleted repos data for {id}");
        return Ok(());
    }
    let orphans = find_orphans(root)?;
    for orphan in &orphans {
        println!(
            "{}\t{}\t{}\t{}",
            orphan.id,
            orphan.path.as_deref().unwrap_or(""),
            orphan.reason,
            orphan.size
        );
    }
    if orphans.is_empty() {
        println!("no orphans");
    }
    Ok(())
}
