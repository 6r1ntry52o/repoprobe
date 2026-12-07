import { execFile, spawn } from "node:child_process";
import { mkdirSync } from "node:fs";
import { delimiter, join } from "node:path";
import * as vscode from "vscode";
import {
  CheckInput,
  PrepareInput,
  PrepareReport,
  checkArgs,
  checkText,
  ensureStableBin,
  installArgs,
  prepareArgs,
  repairArgs,
  repoprobeHome,
  reportText
} from "./agent";
import {
  Job,
  JobKind,
  PatternOperation,
  ManagementFilters,
  Status,
  CHECK_LAYERS,
  currentRepoRows,
  displayCheckName,
  formatSize,
  formatTime,
  gapKindDefinitions,
  gapKindName,
  gapReasonName,
  isActiveJob,
  jobBandRows,
  jobKindName,
  jobOverlay,
  japaneseOrphanReason,
  ManagementModel,
  managementModel,
  parseStatus,
  patternQuickPickItems,
  previousRepos,
  repositoryForPath,
  setActivePattern,
  statusBarText,
  uncheckedText,
  workspaceList
} from "./logic";
import { FollowedJob, LogFollower } from "./logview";
import { ProcessResult, runProcess } from "./run";
import { bundledBin, cliEnvironment, resolveCli } from "./toolchain";

const ROOT = "repoprobe";
let status: Status | undefined;
let statusError: string | undefined;
let currentPanel: vscode.WebviewPanel | undefined;
let screen: "list" | "management" = "list";
let selectedWorkspace: string | undefined;
let lastFilters: ManagementFilters = { targetOnly: false, showHidden: false };
let extensionContext: vscode.ExtensionContext;
let registrationOfferStarted = false;
let jobs: Job[] = [];
let jobPollTimer: NodeJS.Timeout | undefined;
let jobPollInFlight: Promise<void> | undefined;
let statusBar: vscode.StatusBarItem;
const informedSwitchMessages = new Set<string>();

interface WebviewStrings {
  [key: string]: string;
}

interface WebviewAction {
  type: string;
  file?: string;
  id?: string;
  size?: number;
  path?: string;
  filters?: ManagementFilters;
  operation?: PatternOperation;
  repoId?: string;
  unitPath?: string;
  patternProfile?: string;
  line?: number;
  column?: number;
  rows?: Array<{ repoId: string; unitPath: string; patternProfile: string }>;
  jobId?: string;
  kind?: string;
  files?: string[];
  reading?: string;
}

const INSTALL_STATE_KEY = "repoprobe.installState";
// Match the explicit "Install for Agents and Git" command, including its current default parts.
const AGENT_INSTALL_PARTS: string[] = [];

let cachedStrings: WebviewStrings | undefined;

/** The screen's words: the same for the whole session, so made once. */
function strings(): WebviewStrings {
  cachedStrings ??= makeStrings();
  return cachedStrings;
}

function makeStrings(): WebviewStrings {
  return {
    workspaces: vscode.l10n.t("Workspaces"),
    currentRepository: vscode.l10n.t("This Window's Repositories"),
    register: vscode.l10n.t("Register"),
    prepare: vscode.l10n.t("Prepare"),
    repair: vscode.l10n.t("Repair"),
    openFile: vscode.l10n.t("Open file"),
    refresh: vscode.l10n.t("Refresh"),
    name: vscode.l10n.t("Name"),
    file: vscode.l10n.t("File"),
    repositories: vscode.l10n.t("Repos"),
    patterns: vscode.l10n.t("Patterns"),
    hidden: vscode.l10n.t("Hidden"),
    complete: vscode.l10n.t("Complete"),
    lastChecked: vscode.l10n.t("Last checked"),
    orphans: vscode.l10n.t("Orphaned data"),
    view: vscode.l10n.t("View"),
    delete: vscode.l10n.t("Delete"),
    close: vscode.l10n.t("Close"),
    sourcePath: vscode.l10n.t("Source path"),
    size: vscode.l10n.t("Size"),
    reason: vscode.l10n.t("Reason"),
    repository: vscode.l10n.t("Repository"),
    buildUnit: vscode.l10n.t("Build unit"),
    configuration: vscode.l10n.t("Configuration"),
    platform: vscode.l10n.t("Platform"),
    target: vscode.l10n.t("Target"),
    build: vscode.l10n.t("Build"),
    database: vscode.l10n.t("Database"),
    coverage: vscode.l10n.t("Coverage"),
    analysedFiles: vscode.l10n.t("Files to analyse"),
    index: vscode.l10n.t("Index"),
    matchRate: vscode.l10n.t("Match rate"),
    drift: vscode.l10n.t("Drift"),
    mirror: vscode.l10n.t("Mirror"),
    mirrorNow: vscode.l10n.t("Mirror now"),
    mirrorAgain: vscode.l10n.t("Mirror again now"),
    clangdDatabase: vscode.l10n.t("clangd database"),
    clangdDatabaseState: vscode.l10n.t("State"),
    expectedDatabase: vscode.l10n.t("Expected database"),
    loadedDatabase: vscode.l10n.t("Database read by clangd"),
    checkedFile: vscode.l10n.t("Checked file"),
    clangdConfigErrors: vscode.l10n.t("clangd setting errors"),
    checkedAt: vscode.l10n.t("Checked at"),
    lastSync: vscode.l10n.t("Last sync"),
    targetOnly: vscode.l10n.t("Targets only"),
    showHidden: vscode.l10n.t("Show hidden items"),
    noStatus: vscode.l10n.t("Status has not been loaded."),
    loading: vscode.l10n.t("Loading…"),
    moved: vscode.l10n.t("Moved"),
    missing: vscode.l10n.t("Missing"),
    skippedUnits: vscode.l10n.t("Folders not searched for .sln"),
    details: vscode.l10n.t("Details"),
    databasePath: vscode.l10n.t("Database"),
    entries: vscode.l10n.t("Entries"),
    staleProjects: vscode.l10n.t("Stale projects"),
    outsideFolders: vscode.l10n.t("Outside the repository"),
    copyPath: vscode.l10n.t("Copy path"),
    indexSummary: vscode.l10n.t("Index"),
    files: vscode.l10n.t("Files"),
    repositoryHelp: vscode.l10n.t("▶ marks the pattern currently read by the user's editor clangd"),
    targetHelp: vscode.l10n.t("✓ target, excluded (hover for reason), ✱ new (added configuration in a solution; target until decided), or hidden (only when showing hidden items)"),
    buildHelp: vscode.l10n.t("Result and time of the last build. Click it to open the log"),
    databaseHelp: vscode.l10n.t("Time compile_commands.json was created. ! means an old project; a targeted pattern without it is ✕ missing"),
    coverageHelp: vscode.l10n.t("Sources compiled by this pattern that have a database entry (not the repository file count)"),
    analysedFilesHelp: vscode.l10n.t("Translation units and headers reachable from them, excluding toolchain and SDK files"),
    indexHelp: vscode.l10n.t("Time clangd built its index, or - when unavailable"),
    matchRateHelp: vscode.l10n.t("How much the index matches the current file contents"),
    driftHelp: vscode.l10n.t("Number of stale indexed files and unindexed files"),
    mirrorHelp: vscode.l10n.t("mixenc UTF-8 mirror status for the active pattern's repository"),
    clangdDatabaseHelp: vscode.l10n.t("Whether clangd reads this repository with the active pattern's database"),
    completeHelp: vscode.l10n.t("✓ only when every verification layer is checked and has no gaps"),
    switch: vscode.l10n.t("Switch"),
    makeDatabase: vscode.l10n.t("Make database"),
    makeIndex: vscode.l10n.t("Update index (incremental)"),
    rebuildIndex: vscode.l10n.t("Rebuild index (all)"),
    reloadWorkspace: vscode.l10n.t("Reload"),
    removeWorkspace: vscode.l10n.t("Unregister"),
    jobs: vscode.l10n.t("Jobs"),
    cancel: vscode.l10n.t("Cancel"),
    queued: vscode.l10n.t("Queued"),
    openLog: vscode.l10n.t("Open log"),
    lastBuild: vscode.l10n.t("Last build"),
    check: vscode.l10n.t("Check"),
    checking: vscode.l10n.t("Checking…"),
    followLog: vscode.l10n.t("Follow log"),
    followLogHelp: vscode.l10n.t("Show the log in a terminal as it is written"),
    showRow: vscode.l10n.t("Show this pattern's row"),
    switching: vscode.l10n.t("Switching…"),
    running: vscode.l10n.t("Running"),
    waiting: vscode.l10n.t("Waiting")
  };
}

function currentWorkspaceFile(): string | undefined {
  return vscode.workspace.workspaceFile?.scheme === "file" ? vscode.workspace.workspaceFile.fsPath : undefined;
}

/**
 * Runs the CLI and returns its stdout. It returns when repoprobe exits, even if a process it
 * started still holds the output (that used to leave the views on "No status" for good), and at
 * the timeout it ends the whole process tree.
 */
async function runCli(args: string[], timeoutMs = 60_000): Promise<string> {
  if (!vscode.workspace.isTrusted) {
    throw new Error(vscode.l10n.t("repoprobe will not run in an untrusted workspace."));
  }
  const configured = vscode.workspace.getConfiguration(ROOT).get<string>("path", "");
  const cli = resolveCli(configured, extensionContext.extensionPath);
  let result: ProcessResult;
  try {
    result = await runProcess(cli.path, args, {
      env: cliEnvironment(extensionContext.extensionPath, cli.bundled),
      timeoutMs
    });
  } catch (error) {
    throw new Error(`${vscode.l10n.t("Could not run repoprobe.")} ${error instanceof Error ? error.message : String(error)}`);
  }
  if (result.timedOut) {
    throw new Error(vscode.l10n.t("repoprobe did not finish within {0} seconds.", Math.round(timeoutMs / 1000)));
  }
  if (result.code === 0) return result.stdout;
  if (result.stdout.trim()) {
    let message: string | undefined;
    try {
      const value = JSON.parse(result.stdout) as { message?: unknown; error?: unknown };
      message = typeof value.message === "string" ? value.message
        : typeof value.error === "string" ? value.error : undefined;
    } catch {
      // A non-JSON error goes through the stderr path below.
    }
    if (message) throw new Error(message);
  }
  const detail = result.stderr.trim();
  if (detail) {
    throw new Error(`${vscode.l10n.t("repoprobe failed.")}\n${detail}`);
  }
  throw new Error(`${vscode.l10n.t("Could not run repoprobe.")} exit ${String(result.code)}`);
}

interface PrepareRun {
  report: PrepareReport | undefined;
  error: string | undefined;
}

let prepareOutput: vscode.OutputChannel | undefined;
let prepareInFlight: Promise<PrepareRun> | undefined;

function output(): vscode.OutputChannel {
  prepareOutput ??= vscode.window.createOutputChannel("repoprobe");
  return prepareOutput;
}

/**
 * `repoprobe prepare` without a time limit (builds and indexes take minutes): its progress lines
 * go to the output channel and `onProgress`; cancelling cancels repoprobe's jobs first.
 */
function runPrepare(args: string[], token: vscode.CancellationToken | undefined, onProgress?: (line: string) => void): Promise<PrepareRun> {
  if (!vscode.workspace.isTrusted) {
    return Promise.resolve({ report: undefined, error: vscode.l10n.t("repoprobe will not run in an untrusted workspace.") });
  }
  if (prepareInFlight) {
    return Promise.resolve({ report: undefined, error: vscode.l10n.t("repoprobe prepare is already running.") });
  }
  const configured = vscode.workspace.getConfiguration(ROOT).get<string>("path", "");
  const cli = resolveCli(configured, extensionContext.extensionPath);
  const channel = output();
  channel.appendLine(`> repoprobe ${args.join(" ")}`);
  const run = new Promise<PrepareRun>((resolvePromise) => {
    const child = spawn(cli.path, args, {
      env: cliEnvironment(extensionContext.extensionPath, cli.bundled),
      windowsHide: true
    });
    let stdout = "";
    let stderr = "";
    let pending = "";
    child.stdout.setEncoding("utf8");
    child.stderr.setEncoding("utf8");
    child.stdout.on("data", (chunk: string) => { stdout += chunk; });
    child.stderr.on("data", (chunk: string) => {
      stderr += chunk;
      pending += chunk;
      const lines = pending.split(/\r?\n/);
      pending = lines.pop() ?? "";
      for (const line of lines) {
        if (!line.trim()) continue;
        channel.appendLine(line);
        onProgress?.(line.replace(/^prepare: /, ""));
      }
    });
    const cancellation = token?.onCancellationRequested(() => {
      channel.appendLine(vscode.l10n.t("Cancelling…"));
      execFile(cli.path, ["cancel", "--all", "--json"], { env: cliEnvironment(extensionContext.extensionPath, cli.bundled), windowsHide: true }, () => {
        setTimeout(() => child.kill(), 2_000);
      });
    });
    child.on("error", (error) => {
      cancellation?.dispose();
      resolvePromise({ report: undefined, error: `${vscode.l10n.t("Could not run repoprobe.")} ${error.message}` });
    });
    // A build's processes (MSBuild nodes) may keep the output open after prepare exits: read a
    // moment longer, then let go, so that "close" comes.
    child.on("exit", () => {
      setTimeout(() => {
        child.stdout.destroy();
        child.stderr.destroy();
      }, 1_500);
    });
    child.on("close", (code) => {
      cancellation?.dispose();
      if (pending.trim()) channel.appendLine(pending);
      try {
        const report = JSON.parse(stdout) as PrepareReport;
        channel.appendLine(reportText(report));
        resolvePromise({ report, error: undefined });
      } catch {
        const message = stderr.trim().split(/\r?\n/).filter((line) => !line.startsWith("prepare: ")).pop()
          ?? vscode.l10n.t("repoprobe failed.");
        channel.appendLine(message);
        resolvePromise({ report: undefined, error: code === null ? vscode.l10n.t("repoprobe prepare was stopped.") : message });
      }
    });
  });
  prepareInFlight = run;
  void run.finally(() => { prepareInFlight = undefined; });
  return run;
}

const CLANGD_EXTENSION = "llvm-vs-code-extensions.vscode-clangd";

/** Without VS Code's clangd extension, neither the editor nor Copilot's language features use clangd. */
function clangdExtensionNote(): string {
  return vscode.extensions.getExtension(CLANGD_EXTENSION)
    ? ""
    : `\nnext: VS Code's clangd extension is not installed, so the editor and Copilot's language features do not use clangd yet: code --install-extension ${CLANGD_EXTENSION} (then "clangd: Download language server" if it asks).`;
}

async function offerClangdExtension(): Promise<void> {
  if (vscode.extensions.getExtension(CLANGD_EXTENSION)) return;
  const install = vscode.l10n.t("Install");
  const choice = await vscode.window.showInformationMessage(
    vscode.l10n.t("VS Code's clangd extension is not installed. Install it so that the editor and Copilot use clangd?"),
    install
  );
  if (choice === install) await vscode.commands.executeCommand("workbench.extensions.installExtension", CLANGD_EXTENSION);
}

async function afterPrepare(report: PrepareReport | undefined): Promise<void> {
  if (report?.restart_clangd) {
    const commands = await vscode.commands.getCommands(true);
    if (commands.includes("clangd.restart")) {
      try {
        await vscode.commands.executeCommand("clangd.restart");
      } catch {
        // clangd may not be running in this window; it reads the settings when it starts.
      }
    }
  }
  invalidateStatus();
  await refreshAll();
}

async function prepareWorkspace(file = currentWorkspaceFile()): Promise<void> {
  if (!file) {
    await vscode.window.showInformationMessage(vscode.l10n.t("Open the repositories as a VS Code workspace (.code-workspace) first."));
    return;
  }
  const result = await vscode.window.withProgress(
    { location: vscode.ProgressLocation.Notification, title: vscode.l10n.t("repoprobe: making this workspace analysable"), cancellable: true },
    (progress, token) => runPrepare(prepareArgs({}, file, false), token, (line) => progress.report({ message: line }))
  );
  await afterPrepare(result.report);
  const details = vscode.l10n.t("Details");
  const open = vscode.l10n.t("Open management screen");
  if (!result.report) {
    const choice = await vscode.window.showErrorMessage(result.error ?? vscode.l10n.t("repoprobe failed."), details);
    if (choice === details) output().show();
    return;
  }
  const left = result.report.repos.filter((repo) => !repo.ready).length;
  const choice = result.report.ready
    ? await vscode.window.showInformationMessage(vscode.l10n.t("Every repository can be analysed with clangd."), open, details)
    : await vscode.window.showWarningMessage(vscode.l10n.t("{0} repositories are not ready yet.", left), details, open);
  if (choice === details) output().show();
  if (choice === open) await openPanel("management", file);
  await offerClangdExtension();
}

async function repairWorkspace(file: string): Promise<void> {
  try {
    const preview = await runCli(repairArgs(file, true), 120_000);
    output().appendLine(`> repoprobe repair preview\n${preview}`);
    const choice = await vscode.window.showWarningMessage(
      vscode.l10n.t("Repair {0} with the changes shown in the preview?", file),
      { modal: true, detail: preview },
      vscode.l10n.t("Repair")
    );
    if (!choice) return;
    await runCli(repairArgs(file, false), 120_000);
    invalidateStatus();
    await refreshAll();
    await vscode.window.showInformationMessage(vscode.l10n.t("The workspace was repaired."));
  } catch (error) {
    await vscode.window.showErrorMessage(error instanceof Error ? error.message : String(error));
  }
}

function registerAgentTools(context: vscode.ExtensionContext): void {
  // VS Code before the tools API: the commands and the terminal's PATH still serve agents.
  if (typeof vscode.lm?.registerTool !== "function") return;
  context.subscriptions.push(
    vscode.lm.registerTool<PrepareInput>("repoprobe_prepare", {
      prepareInvocation(options) {
        const target = options.input.workspaceFile || currentWorkspaceFile() || options.input.repository || "";
        return {
          invocationMessage: vscode.l10n.t("repoprobe: making {0} analysable", target),
          confirmationMessages: {
            title: vscode.l10n.t("Make the repositories analysable with clangd?"),
            message: vscode.l10n.t("repoprobe registers {0}, makes each repository's compile database (building when generated files are missing), mirrors files clangd cannot read as they are, indexes, and puts the clangd settings right (a copy of each changed file is kept).", target)
          }
        };
      },
      async invoke(options, token) {
        let text: string;
        try {
          const result = await runPrepare(prepareArgs(options.input, currentWorkspaceFile(), false), token);
          await afterPrepare(result.report);
          text = result.report ? reportText(result.report) + clangdExtensionNote() : `repoprobe prepare failed: ${result.error}`;
        } catch (error) {
          text = `repoprobe prepare failed: ${error instanceof Error ? error.message : String(error)}`;
        }
        return new vscode.LanguageModelToolResult([new vscode.LanguageModelTextPart(text)]);
      }
    }),
    vscode.lm.registerTool<PrepareInput>("repoprobe_status", {
      async invoke(options, token) {
        let text: string;
        try {
          const result = await runPrepare(prepareArgs(options.input, currentWorkspaceFile(), true), token);
          text = result.report ? reportText(result.report) + clangdExtensionNote() : `repoprobe status failed: ${result.error}`;
        } catch (error) {
          text = `repoprobe status failed: ${error instanceof Error ? error.message : String(error)}`;
        }
        return new vscode.LanguageModelToolResult([new vscode.LanguageModelTextPart(text)]);
      }
    }),
    vscode.lm.registerTool<CheckInput>("repoprobe_check", {
      async invoke(options) {
        let text: string;
        try {
          text = checkText(JSON.parse(await runCli(checkArgs(options.input), STATUS_TIMEOUT_MS)));
        } catch (error) {
          text = `repoprobe check failed: ${error instanceof Error ? error.message : String(error)}`;
        }
        return new vscode.LanguageModelToolResult([new vscode.LanguageModelTextPart(text)]);
      }
    }),
    vscode.lm.registerTool<{ workspaceFile?: string; dryRun?: boolean }>("repoprobe_repair", {
      prepareInvocation(options) {
        const workspace = options.input.workspaceFile?.trim() || currentWorkspaceFile();
        return {
          invocationMessage: vscode.l10n.t("repoprobe: repairing {0}", workspace ?? ".code-workspace"),
          confirmationMessages: {
            title: vscode.l10n.t("Repair the workspace?"),
            message: vscode.l10n.t("repoprobe repairs stored workspace and repository settings{0}.", options.input.dryRun ? " in dry-run mode" : "")
          }
        };
      },
      async invoke(options) {
        const workspace = options.input.workspaceFile?.trim() || currentWorkspaceFile();
        let text: string;
        try {
          if (!workspace) throw new Error("No .code-workspace is open.");
          text = await runCli(repairArgs(workspace, options.input.dryRun === true), 120_000);
          invalidateStatus();
          await refreshAll();
        } catch (error) {
          text = `repoprobe repair failed: ${error instanceof Error ? error.message : String(error)}`;
        }
        return new vscode.LanguageModelToolResult([new vscode.LanguageModelTextPart(text)]);
      }
    })
  );
}

/** Agents run `repoprobe` in VS Code's terminals; the bundled tools come first on their PATH. */
function exposeBundledTools(context: vscode.ExtensionContext): void {
  const configured = vscode.workspace.getConfiguration(ROOT).get<string>("path", "");
  if (!resolveCli(configured, context.extensionPath).bundled) return;
  const home = repoprobeHome();
  const bin = process.platform === "win32" && home
    ? ensureStableBin(home, bundledBin(context.extensionPath))
    : bundledBin(context.extensionPath);
  const collection = context.environmentVariableCollection;
  collection.description = vscode.l10n.t("Puts repoprobe, lazymsbuild and mixenc on PATH");
  collection.prepend("PATH", `${bin}${delimiter}`);
}

function activeJobList(): Job[] {
  return jobs.filter(isActiveJob);
}

function mergeJobs(incoming: Job[]): void {
  const merged = new Map(jobs.map((job) => [job.id, job]));
  for (const job of incoming) merged.set(job.id, job);
  jobs = [...merged.values()].sort((left, right) => left.id.localeCompare(right.id));
}

async function updateStatusBar(): Promise<void> {
  if (!statusBar || !status) return;
  const editorPath = vscode.window.activeTextEditor?.document.uri.scheme === "file"
    ? vscode.window.activeTextEditor.document.uri.fsPath : undefined;
  const match = editorPath === undefined ? undefined : repositoryForPath(status, currentWorkspaceFile(), editorPath);
  if (!match) {
    statusBar.hide();
    return;
  }
  statusBar.text = statusBarText(status, match.repo.id, jobs, match.name);
  const active = match.repo.units.flatMap((unit) => unit.patterns.map((pattern) => ({ unit, pattern }))).find(({ pattern }) => pattern.active);
  const db = active?.pattern.db;
  const index = active?.pattern.index;
  // Every job of the repository with its pattern: which configuration is being indexed or built.
  const running = activeJobList().filter((job) => job.repo === match.repo.id).map((job) =>
    `${job.state === "running" ? "…" : "待ち"} ${jobKindName(job.kind, job.rebuild)}: ${job.unit ? `${job.unit} ` : ""}${job.profile}${job.progress?.message ? `\n    ${job.progress.message}` : ""}`
  );
  statusBar.tooltip = [
    active ? `▶ ${active.unit.path} ${active.pattern.profile}` : "",
    `DB: ${db ? `${formatTime(db.at)}・${db.entries} 項目` : "無し"}`,
    `索引: ${index ? `${index.state === "stale" ? "古い" : "済"}・${index.files} ファイル` : "無し"}`,
    ...running
  ].filter(Boolean).join("\n");
  statusBar.show();
}

/** While jobs run (or a log is followed), their state is read every second. */
function scheduleJobPolling(): void {
  if (jobPollTimer || jobPollInFlight || activeJobList().length === 0) return;
  jobPollTimer = setTimeout(() => {
    jobPollTimer = undefined;
    jobPollInFlight = pollJobs().finally(() => {
      jobPollInFlight = undefined;
      if (activeJobList().length > 0) scheduleJobPolling();
    });
  }, 1000);
}

/**
 * Reads the jobs (a quarter of a second, not a status). The screen gets only the jobs and the cells
 * they change; when the last job ends, the status is read again for what the jobs made.
 */
async function pollJobs(): Promise<void> {
  const before = activeJobList().length;
  try {
    const parsed: unknown = JSON.parse(await runCli(["jobs", "--json"]));
    if (!Array.isArray(parsed)) throw new Error("jobs response must be an array");
    jobs = parsed as Job[];
  } catch (error) {
    statusError = error instanceof Error ? error.message : String(error);
    await postPanelState();
    return;
  }
  await updateStatusBar();
  await postPanelState();
  // A job that ended since the status was read (also one started elsewhere that ran between polls).
  const endedSinceRead = jobs.some((job) => !isActiveJob(job) && job.finished_at !== null &&
    Date.parse(job.finished_at) > statusReadAt);
  if (activeJobList().length === 0 && (before > 0 || endedSinceRead)) {
    invalidateStatus();
    await refreshAll();
  }
  scheduleJobPolling();
}

/** Restarting clangd does not hold the screen: the switch shows at once. */
function restartClangd(): void {
  void (async () => {
    try {
      if ((await vscode.commands.getCommands(true)).includes("clangd.restart")) {
        await vscode.commands.executeCommand("clangd.restart");
      }
    } catch {
      // clangd may not be running in this window; it reads the settings when it starts.
    }
  })();
}

let jobsWatcher: vscode.FileSystemWatcher | undefined;
let jobsWatcherRoot: string | undefined;
let jobsWatchTimer: ReturnType<typeof setTimeout> | undefined;

/**
 * Jobs that something else starts (fix when a workspace opens, git hooks, an agent through the
 * MCP server or the CLI) show without waiting for the next status: a job file that changes while
 * no job is known to run reads the jobs once.
 */
function watchJobs(root: string): void {
  if (jobsWatcherRoot === root) return;
  jobsWatcher?.dispose();
  jobsWatcher = undefined;
  jobsWatcherRoot = root;
  // The folder exists once a first job ran; a watcher on a missing folder never sees it appear.
  const folder = join(root, "run", "jobs");
  try {
    mkdirSync(folder, { recursive: true });
  } catch {
    return;
  }
  jobsWatcher = vscode.workspace.createFileSystemWatcher(new vscode.RelativePattern(vscode.Uri.file(folder), "*.json"));
  const changed = (): void => {
    if (jobsWatchTimer || jobPollTimer || jobPollInFlight) return;
    jobsWatchTimer = setTimeout(() => {
      jobsWatchTimer = undefined;
      if (!jobPollTimer && !jobPollInFlight) {
        jobPollInFlight = pollJobs().finally(() => {
          jobPollInFlight = undefined;
          scheduleJobPolling();
        });
      }
    }, 300);
  };
  jobsWatcher.onDidCreate(changed);
  jobsWatcher.onDidChange(changed);
  extensionContext.subscriptions.push(jobsWatcher);
}

// --- Following a job's log ---

const followers = new Map<string, vscode.Terminal>();

/** The log of a job that ended: a database or build's lazymsbuild log, else the job's own. */
function finishedLog(job: Job): string | undefined {
  const lazyLog = typeof job.result?.log === "string" ? job.result.log : undefined;
  return job.kind === "build" || job.kind === "db" ? job.live_log ?? lazyLog ?? job.log ?? undefined : job.log ?? undefined;
}

function followedJob(id: string): FollowedJob {
  const job = jobs.find((item) => item.id === id);
  if (!job) return { path: undefined, done: true, outcome: vscode.l10n.t("The job is no longer listed.") };
  const done = !isActiveJob(job);
  // A running database or build writes its log through lazymsbuild: the job names it once the run
  // starts (live_log). The job's own log gets lazymsbuild's output only at the end.
  const path = done ? finishedLog(job)
    : job.kind === "build" || job.kind === "db" ? job.live_log ?? undefined : job.log ?? undefined;
  const outcome = job.state === "succeeded" ? "✓ 成功"
    : job.state === "cancelled" ? "✕ 中止"
      : job.state === "failed" ? `✕ 失敗${job.error ? `: ${job.error.split(/\r?\n/, 1)[0]}` : ""}` : undefined;
  return { path, done, outcome };
}

/** Opens (or shows again) a terminal that follows the job's log as it is written. */
function followJobLog(id: string): void {
  const open = followers.get(id);
  if (open) {
    open.show(true);
    return;
  }
  const job = jobs.find((item) => item.id === id);
  if (!job) return;
  const repoName = status?.repos.find((repo) => repo.id === job.repo)?.path.split(/[\\/]/).filter(Boolean).pop() ?? job.repo;
  const name = `${jobKindName(job.kind, job.rebuild)} ${repoName}${job.profile ? ` ${job.profile}` : ""}`;
  const terminal = vscode.window.createTerminal({
    name,
    iconPath: new vscode.ThemeIcon("output"),
    pty: new LogFollower(() => followedJob(id), () => { followers.delete(id); })
  });
  followers.set(id, terminal);
  terminal.show(true);
  scheduleJobPolling();
}

/** The command: follows the given job's log, or asks which job's. */
async function followJobLogCommand(id?: unknown): Promise<void> {
  if (typeof id !== "string" || !id) {
    await chooseJobToFollow();
    return;
  }
  if (!jobs.some((job) => job.id === id)) {
    try {
      jobs = JSON.parse(await runCli(["jobs", "--json"])) as Job[];
    } catch (error) {
      await vscode.window.showErrorMessage(error instanceof Error ? error.message : String(error));
      return;
    }
  }
  followJobLog(id);
}

async function chooseJobToFollow(): Promise<void> {
  try {
    jobs = JSON.parse(await runCli(["jobs", "--json"])) as Job[];
  } catch (error) {
    await vscode.window.showErrorMessage(error instanceof Error ? error.message : String(error));
    return;
  }
  const items = [...jobs].reverse().map((job) => ({
    label: `${jobKindName(job.kind, job.rebuild)}  ${job.unit ? `${job.unit} ` : ""}${job.profile}`,
    description: `${status?.repos.find((repo) => repo.id === job.repo)?.path ?? job.repo}・${job.state === "running" ? "実行中" : job.state === "queued" ? "待ち" : job.state === "succeeded" ? "✓" : "✕"}`,
    id: job.id
  }));
  if (items.length === 0) {
    await vscode.window.showInformationMessage(vscode.l10n.t("No jobs ran recently."));
    return;
  }
  const selected = await vscode.window.showQuickPick(items, { title: vscode.l10n.t("Follow a job's log") });
  if (selected) followJobLog(selected.id);
}

function parseJob(text: string): Job {
  const value = JSON.parse(text) as Job;
  if (typeof value.id !== "string" || typeof value.kind !== "string") throw new Error("invalid job response");
  return value;
}

/** A first status of a large workspace reads every repository: it may take minutes. */
const STATUS_TIMEOUT_MS = 300_000;
/**
 * Opening the screen, going back, or showing a view reads the status again only when the one in
 * hand is older than this (a status takes seconds; at work tens of seconds): the screen draws the
 * one in hand at once. The refresh button, a switch, a job's end and registering always read again.
 */
const STATUS_FRESH_MS = 30_000;

interface StatusRun {
  id: number;
  /** `statusEpoch` when it started: it shows every change made before. */
  epoch: number;
  startedAt: number;
  promise: Promise<Status>;
}

/** When the read of `status` started (what happened after it may be missing from it). */
let statusReadAt = 0;
/** Bumped by every change a status must show (a switch, the end of jobs, registering, refresh). */
let statusEpoch = 0;
let statusRun: StatusRun | undefined;
let queuedStatus: Promise<Status> | undefined;
let statusRunCount = 0;
let appliedStatusRun = 0;
/** Bumped whenever what the screen draws from the status changes. */
let statusRevision = 0;
let loadingTimer: ReturnType<typeof setInterval> | undefined;
/** Switches the status may not show yet (it was being read before them), by repository. */
const pendingSwitches = new Map<string, { unit: string; profile: string; epoch: number }>();

/** A status read from now on must be a new one (one being read may predate the change). */
function invalidateStatus(): void {
  statusEpoch += 1;
}

function statusLoading(): boolean {
  return statusRun !== undefined;
}

/**
 * Reads `repoprobe status`. One read runs at a time. A read in progress serves every caller when it
 * started after the last change; otherwise one more read follows it and serves them (so a switch
 * never shows a status that was being read before it, and two reads never compete).
 */
function loadStatus(): Promise<Status> {
  if (statusRun && Date.now() - statusRun.startedAt > STATUS_TIMEOUT_MS + 5_000) statusRun = undefined;
  if (!statusRun) return startStatusRun();
  if (statusRun.epoch === statusEpoch) return statusRun.promise;
  queuedStatus ??= statusRun.promise.then(() => undefined, () => undefined).then(() => {
    queuedStatus = undefined;
    return loadStatus();
  });
  return queuedStatus;
}

function startStatusRun(): Promise<Status> {
  const id = ++statusRunCount;
  const epoch = statusEpoch;
  const startedAt = Date.now();
  const promise = (async () => {
    const text = await runCli(["status", "--json"], STATUS_TIMEOUT_MS);
    try {
      return parseStatus(text);
    } catch (error) {
      const message = error instanceof Error ? error.message : String(error);
      throw new Error(`${vscode.l10n.t("Could not read the JSON response.")}\n${message}`);
    }
  })().then((loaded) => {
    if (statusRun?.id === id) statusRun = undefined;
    if (id > appliedStatusRun) {
      appliedStatusRun = id;
      applyStatus(loaded, epoch, startedAt);
    }
    return loaded;
  }, (error: unknown) => {
    if (statusRun?.id === id) statusRun = undefined;
    // The status in hand stays on the screen; the error shows above it.
    if (id > appliedStatusRun) statusError = error instanceof Error ? error.message : String(error);
    throw error;
  });
  statusRun = { id, epoch, startedAt, promise };
  showLoading();
  void postPanelState();
  return promise;
}

function applyStatus(loaded: Status, epoch: number, startedAt: number): void {
  for (const [repoId, pending] of pendingSwitches) {
    if (epoch >= pending.epoch) pendingSwitches.delete(repoId);
    else setActivePattern(loaded, repoId, pending.unit, pending.profile);
  }
  status = loaded;
  statusReadAt = startedAt;
  statusError = undefined;
  statusRevision += 1;
  jobs = loaded.jobs ?? jobs;
  watchJobs(loaded.root);
  scheduleJobPolling();
  schedulePreviousReload();
}

/** Reads the status again when the one in hand is old (or there is none), without holding anything. */
function refreshIfStale(): void {
  if (!status || Date.now() - statusReadAt > STATUS_FRESH_MS) void refreshAll();
}

let previousReloadTimer: ReturnType<typeof setTimeout> | undefined;

/**
 * A repository read again in the background shows its previous result: read the status again
 * shortly (the background read takes as long as it takes; each status returns within its wait).
 * One with a job is read again when the jobs end (job polling), or shortly when the job had
 * already ended by the time the status was read.
 */
function schedulePreviousReload(): void {
  if (previousReloadTimer || !status) return;
  const { job, reading } = previousRepos(status);
  if (reading.length === 0 && (job.length === 0 || activeJobList().length > 0)) return;
  previousReloadTimer = setTimeout(() => {
    previousReloadTimer = undefined;
    void refreshAll();
  }, 5_000);
}

function previousNotice(): string | undefined {
  if (!status) return undefined;
  const { job, reading } = previousRepos(status, jobs);
  const parts: string[] = [];
  if (reading.length > 0) parts.push(vscode.l10n.t("Showing the previous result of {0}: reading it again in the background.", reading.join(", ")));
  if (job.length > 0) parts.push(vscode.l10n.t("Showing the result before the job of {0}: read again when the job ends.", job.join(", ")));
  return parts.length > 0 ? parts.join(" ") : undefined;
}

/** While the first status loads, the views say so (with the seconds so far) instead of "No status". */
function showLoading(): void {
  if (status) return;
  workspacesProvider.refresh();
  currentProvider.refresh();
  if (loadingTimer) return;
  loadingTimer = setInterval(() => {
    if (!statusRun || status) {
      clearInterval(loadingTimer);
      loadingTimer = undefined;
    }
    workspacesProvider.refresh();
    currentProvider.refresh();
  }, 5_000);
}

function noStatusText(): string {
  if (statusError) return statusError;
  if (statusRun) {
    return vscode.l10n.t("Reading the status… ({0} s)", Math.round((Date.now() - statusRun.startedAt) / 1000));
  }
  return vscode.l10n.t("No status");
}

class WorkspacesProvider implements vscode.TreeDataProvider<TreeItem> {
  private readonly changeEmitter = new vscode.EventEmitter<void>();
  readonly onDidChangeTreeData = this.changeEmitter.event;
  refresh(): void {
    this.changeEmitter.fire();
  }

  async getChildren(element?: TreeItem): Promise<TreeItem[]> {
    if (element) return [];
    if (!status) return [new TreeItem(noStatusText(), { description: "", command: "repoprobe.refresh" })];
    return workspaceList(status, currentWorkspaceFile()).map((row) =>
      new TreeItem(`${row.current ? "▶ " : ""}${row.name}`, {
        description: row.file,
        tooltip: row.file,
        command: "repoprobe.openWorkspace",
        arguments: [row.file]
      })
    );
  }

  getTreeItem(element: TreeItem): TreeItem {
    return element;
  }
}

class CurrentProvider implements vscode.TreeDataProvider<TreeItem> {
  private readonly changeEmitter = new vscode.EventEmitter<void>();
  readonly onDidChangeTreeData = this.changeEmitter.event;
  refresh(): void {
    this.changeEmitter.fire();
  }

  async getChildren(element?: TreeItem): Promise<TreeItem[]> {
    if (element) return [];
    if (!status) return [new TreeItem(noStatusText(), { command: "repoprobe.refresh" })];
    return currentRepoRows(status, currentWorkspaceFile()).map((row) =>
      new TreeItem(row.name, {
        description: row.pattern,
        tooltip: row.moved ? `${row.path}\n${vscode.l10n.t("Moved")}` : row.path,
        iconPath: row.active ? new vscode.ThemeIcon("debug-start") : undefined,
        command: "repoprobe.openCurrent"
      })
    );
  }

  getTreeItem(element: TreeItem): TreeItem {
    return element;
  }
}

class TreeItem extends vscode.TreeItem {
  constructor(
    label: string,
    options: { description?: string; tooltip?: string; iconPath?: vscode.IconPath; command?: string; arguments?: unknown[] }
  ) {
    super(label, vscode.TreeItemCollapsibleState.None);
    this.description = options.description;
    this.tooltip = options.tooltip;
    this.iconPath = options.iconPath;
    if (options.command) this.command = { command: options.command, title: label, arguments: options.arguments };
  }
}

const workspacesProvider = new WorkspacesProvider();
const currentProvider = new CurrentProvider();

async function loadAndIgnoreError(): Promise<void> {
  try {
    await loadStatus();
  } catch {
    // The error is retained by loadStatus and rendered in the tree or panel.
  }
}

/** Reads the status (a change asks for a new one with `invalidateStatus` first) and redraws everything. */
async function refreshAll(): Promise<void> {
  await loadAndIgnoreError();
  redrawAll();
}

function redrawAll(): void {
  workspacesProvider.refresh();
  currentProvider.refresh();
  void updateStatusBar();
  void postPanelState();
}

/** The management model of the status in hand, made once per status, workspace and filters. */
let modelCache: { key: string; model: ManagementModel | undefined; error: string | undefined } | undefined;

function currentModel(): ManagementModel | undefined {
  if (!status || screen !== "management" || !selectedWorkspace) return undefined;
  const key = `${statusRevision}\0${selectedWorkspace}\0${lastFilters.targetOnly}\0${lastFilters.showHidden}`;
  if (modelCache?.key !== key) {
    try {
      // Without jobs: the screen lays the running jobs over it (jobOverlay) at every poll.
      modelCache = { key, model: managementModel(status, selectedWorkspace, lastFilters, []), error: undefined };
    } catch (error) {
      modelCache = { key, model: undefined, error: error instanceof Error ? error.message : String(error) };
    }
  }
  return modelCache.model;
}

function panelData(): Record<string, unknown> {
  if (!status) {
    return {
      workspaceRows: [],
      orphans: [],
      orphanTotal: "",
      model: undefined
    };
  }
  const workspaceRows = workspaceList(status, currentWorkspaceFile());
  const orphanTotal = formatSize(status.orphans.reduce((total, orphan) => total + orphan.size, 0));
  return {
    generatedAt: status.generated_at,
    workspaceRows,
    orphans: status.orphans.map((orphan) => ({
      ...orphan,
      reason: japaneseOrphanReason(orphan.reason),
      sizeText: formatSize(orphan.size)
    })),
    orphanTotal,
    model: currentModel()
  };
}

/** What changes with the jobs and the reading alone: sent every poll without the model. */
function panelLive(): Record<string, unknown> {
  const model = currentModel();
  return {
    error: statusError ?? modelCache?.error,
    notice: previousNotice(),
    loading: statusLoading(),
    jobs: status ? jobBandRows(status, jobs) : [],
    overlay: model ? jobOverlay(model.rows, jobs) : {}
  };
}

/** The revision of the screen's base data: the screen redraws whole only when it changes. */
let postedRevision: string | undefined;

function panelRevision(): string {
  return [statusRevision, screen, selectedWorkspace ?? "", lastFilters.targetOnly, lastFilters.showHidden, currentWorkspaceFile() ?? ""].join("\0");
}

/**
 * Sends the screen what changed: the whole state when the status, the screen or the filters
 * changed, otherwise only the jobs, the cells they change and the notices (every second while jobs
 * run), which the screen applies without redrawing the table.
 */
async function postPanelState(): Promise<void> {
  if (!currentPanel) return;
  const revision = panelRevision();
  if (revision !== postedRevision) {
    postedRevision = revision;
    await currentPanel.webview.postMessage({
      type: "state",
      screen,
      revision,
      strings: strings(),
      data: panelData(),
      ...panelLive()
    });
  } else {
    await currentPanel.webview.postMessage({ type: "live", revision, ...panelLive() });
  }
}

async function openPanel(nextScreen: "list" | "management", workspaceFile?: string): Promise<void> {
  screen = nextScreen;
  selectedWorkspace = workspaceFile;
  if (!currentPanel) {
    currentPanel = vscode.window.createWebviewPanel(
      "repoprobe.ledger",
      vscode.l10n.t("repoprobe"),
      vscode.ViewColumn.One,
      { enableScripts: true, localResourceRoots: [vscode.Uri.joinPath(extensionContext.extensionUri, "media")], retainContextWhenHidden: true }
    );
    postedRevision = undefined;
    currentPanel.webview.html = webviewHtml(currentPanel.webview);
    currentPanel.webview.onDidReceiveMessage(handleWebviewMessage);
    currentPanel.onDidDispose(() => {
      currentPanel = undefined;
      postedRevision = undefined;
    });
  } else {
    currentPanel.reveal(vscode.ViewColumn.One);
  }
  // The status in hand at once; a new one only when it is old.
  await postPanelState();
  refreshIfStale();
}

function webviewHtml(webview: vscode.Webview): string {
  const nonce = Array.from({ length: 32 }, () => "abcdefghijklmnopqrstuvwxyzABCDEFGHIJKLMNOPQRSTUVWXYZ0123456789"[Math.floor(Math.random() * 62)]).join("");
  const script = webview.asWebviewUri(vscode.Uri.joinPath(extensionContext.extensionUri, "media", "webview.js"));
  const style = webview.asWebviewUri(vscode.Uri.joinPath(extensionContext.extensionUri, "media", "webview.css"));
  return `<!doctype html><html><head><meta charset="utf-8"><meta http-equiv="Content-Security-Policy" content="default-src 'none'; style-src ${webview.cspSource}; script-src 'nonce-${nonce}'; img-src ${webview.cspSource} data:;"><meta name="viewport" content="width=device-width,initial-scale=1"><link rel="stylesheet" href="${style}"></head><body><div id="app"></div><script nonce="${nonce}" src="${script}"></script></body></html>`;
}

async function handleWebviewMessage(message: WebviewAction): Promise<void> {
  switch (message.type) {
    case "ready":
      postedRevision = undefined;
      await postPanelState();
      break;
    case "refresh":
      invalidateStatus();
      await refreshAll();
      break;
    case "register":
      await registerWorkspace();
      break;
    case "reloadWorkspace":
      if (message.file) await reloadWorkspace(message.file);
      break;
    case "removeWorkspace":
      if (message.file) await removeWorkspace(message.file);
      break;
    case "prepareWorkspace":
      if (message.file) await prepareWorkspace(message.file);
      break;
    case "repairWorkspace":
      if (message.file) await repairWorkspace(message.file);
      break;
    case "fixClangd":
      if (message.file) {
        const reason = message.path;
        if (reason === "clangd_path_missing") await prepareWorkspace(message.file);
        else if (reason === "entry_missing") await installOnlyBin();
      }
      break;
    case "openWorkspace":
      if (message.file) await openPanel("management", message.file);
      break;
    case "mirrorFiles":
      if (message.repoId) await postMirrorFiles(message.repoId, message.kind);
      break;
    case "mirrorReadings":
      if (message.repoId && message.path) await postMirrorReadings(message.repoId, message.path);
      break;
    case "mirrorReading":
      if (message.repoId && message.files?.length && message.reading) {
        await decideMirrorReading(message.repoId, message.files, message.reading, message.kind);
      }
      break;
    case "mirrorExtra":
      if (message.repoId && message.files?.length) await addMirrorExtra(message.repoId, message.files, message.kind);
      break;
    case "back":
      await openPanel("list");
      break;
    case "filters":
      if (message.filters) lastFilters = message.filters;
      await postPanelState();
      break;
    case "deleteOrphan":
      await deleteOrphan(message.id ?? "", message.size ?? 0);
      break;
    case "copyPath":
      if (message.path) await vscode.env.clipboard.writeText(message.path);
      break;
    case "operation":
      if (message.operation && message.rows) {
        try {
          await runPatternOperation(message.operation, message.rows);
        } finally {
          // The screen marked the rows as in progress; this clears the marks whatever happened.
          await currentPanel?.webview.postMessage({ type: "operationDone", operation: message.operation });
        }
      }
      break;
    case "cancelJob":
      if (message.jobId) await cancelJob(message.jobId);
      break;
    case "followLog":
      if (message.jobId) followJobLog(message.jobId);
      break;
    case "openLog":
      if (message.path) await vscode.commands.executeCommand("vscode.open", vscode.Uri.file(message.path));
      break;
    case "check":
      if (message.repoId) {
        await checkDetails(message.repoId, message.unitPath, message.patternProfile);
      }
      break;
    case "openPath":
      if (message.path) {
        const uri = vscode.Uri.file(message.path);
        try {
          const document = await vscode.workspace.openTextDocument(uri);
          const editor = await vscode.window.showTextDocument(document, { preview: true });
          if (message.line && message.column) {
            const position = new vscode.Position(Math.max(0, message.line - 1), Math.max(0, message.column - 1));
            editor.selection = new vscode.Selection(position, position);
            editor.revealRange(new vscode.Range(position, position), vscode.TextEditorRevealType.InCenter);
          }
        } catch {
          await vscode.commands.executeCommand("revealInExplorer", uri);
        }
      }
      break;
  }
}

async function checkDetails(repoId: string, unitPath?: string, patternProfile?: string): Promise<void> {
  try {
    const args = unitPath && patternProfile
      ? ["check", repoId, unitPath, patternProfile, "--json"]
      : ["check", repoId, "--json"];
    const output = await runCli(args, STATUS_TIMEOUT_MS);
    const value = JSON.parse(output) as unknown;
    const repoPath = status?.repos.find((repo) => repo.id === repoId)?.path;
    await currentPanel?.webview.postMessage({
      type: "checkResult",
      repoId,
      unitPath,
      patternProfile,
      ...(unitPath && patternProfile ? collectCheckGroups(value, repoPath) : collectUnassigned(value, repoPath))
    });
  } catch (error) {
    await vscode.window.showErrorMessage(error instanceof Error ? error.message : String(error));
  }
}

interface CheckItem {
  label: string;
  path?: string;
  from?: Array<{ path: string; label: string }>;
}

function collectCheckGroups(
  value: unknown,
  repoPath?: string
): { gapsTotal: number; checked: string; unchecked: string; groups: Array<{ kind: string; name: string; action: string; count: number; items: CheckItem[] }> } {
  const data = value as { gaps?: { checked?: unknown; total?: unknown; kinds?: unknown; unchecked_kinds?: unknown }; files?: unknown };
  const rawGaps = data.gaps ?? {};
  const kinds = rawGaps.kinds && typeof rawGaps.kinds === "object"
    ? rawGaps.kinds as Record<string, unknown>
    : {};
  const checked = Array.isArray(rawGaps.checked) ? rawGaps.checked.filter((item): item is string => typeof item === "string") : [];
  const uncheckedKinds = Array.isArray(rawGaps.unchecked_kinds)
    ? rawGaps.unchecked_kinds.filter((item): item is string => typeof item === "string")
    : [];
  const files = data.files && typeof data.files === "object" ? data.files as Record<string, unknown> : {};
  const definitions = gapKindDefinitions();
  const definitionByKind = new Map(definitions.map((item) => [item.kind, item]));
  const orderedKinds = [
    ...definitions.map((item) => item.kind).filter((kind) => kind in kinds),
    ...Object.keys(kinds).filter((kind) => !definitionByKind.has(kind)).sort()
  ];
  const relative = (path: string): string => {
    const root = repoPath?.replace(/[\\/]+$/, "").toLocaleLowerCase();
    const lower = path.toLocaleLowerCase();
    const inside = root !== undefined &&
      (lower === root || lower.startsWith(`${root}\\`) || lower.startsWith(`${root}/`));
    return inside && repoPath ? path.slice(repoPath.length).replace(/^[\\/]+/, "").replace(/\\/g, "/") : path;
  };
  const itemFrom = (kind: string, raw: unknown): CheckItem | undefined => {
    if (typeof raw === "string") return { path: raw, label: relative(raw) };
    if (!raw || typeof raw !== "object") return undefined;
    const item = raw as { path?: unknown; name?: unknown; reason?: unknown; from?: unknown; msvc?: unknown; clangd?: unknown };
    const path = typeof item.path === "string" ? item.path : undefined;
    const reason = typeof item.reason === "string" ? item.reason : undefined;
    const name = typeof item.name === "string" ? displayCheckName(item.name, reason) : undefined;
    const from = Array.isArray(item.from) ? item.from.filter((entry): entry is string => typeof entry === "string")
      .slice(0, 3).map((source) => ({ path: source, label: relative(source) })) : [];
    if (kind === "db_stale" || kind === "unbuildable_project") {
      if (!name || !path) return undefined;
      return { path, label: `${name}（${path.replace(/\\/g, "/").split("/").at(-1) ?? path}）` };
    }
    if (kind === "missing_generated" || kind === "include_not_found") {
      if (!name) return undefined;
      // A decoded not_utf8 name already says why (displayCheckName).
      const decoded = reason === "not_utf8" && name !== item.name;
      return { label: decoded ? name : `${name}（${gapReasonName(kind, reason ?? "")}）`, from };
    }
    if (!path) return undefined;
    const label = relative(path);
    if (kind === "build_reading_mismatch") {
      const msvc = typeof item.msvc === "string" ? item.msvc : "";
      const clangd = typeof item.clangd === "string" ? item.clangd : "";
      return { path, label: `${label} — MSVC は ${msvc}・clangd は ${clangd}` };
    }
    if (kind === "mirror_missing" || kind === "mirror_stale" || kind === "reading_estimated") {
      return {
        path,
        label: `${label} — ${gapReasonName(kind, reason ?? "")}`
      };
    }
    return {
      path,
      label: kind === "clang_unreadable" || kind === "index_stale"
        ? `${label} — ${gapReasonName(kind, reason ?? "")}`
        : label
    };
  };
  const groups = orderedKinds.flatMap((kind) => {
    const count = typeof kinds[kind] === "number" ? kinds[kind] as number : 0;
    if (count <= 0) return [];
    const definition = definitionByKind.get(kind);
    const entries = Array.isArray(files[kind]) ? files[kind] : [];
    return [{
      kind,
      name: definition?.name ?? gapKindName(kind),
      action: definition?.action ?? "",
      count,
      items: entries.slice(0, 20).flatMap((item) => {
        const converted = itemFrom(kind, item);
        return converted ? [converted] : [];
      })
    }];
  });
  const gaps = { checked, kinds: kinds as Record<string, number>, total: typeof rawGaps.total === "number" ? rawGaps.total : 0, unchecked_kinds: uncheckedKinds };
  return {
    gapsTotal: gaps.total,
    checked: CHECK_LAYERS.filter((layer) => checked.includes(layer)).map((layer) => layer === "db" ? "DB" : layer === "files" ? "ファイル" : layer === "index" ? "索引" : layer === "read" ? "読み" : layer === "mirror" ? "写し" : "clangd の DB").join("・"),
    unchecked: uncheckedText(gaps),
    groups
  };
}

function collectUnassigned(
  value: unknown,
  repoPath?: string
): { unassignedGroups: Array<{ name: string; count: number; folders: Array<{ name: string; count: number; items: Array<{ path: string; label: string }> }> }> } {
  const unassigned = (value as { unassigned?: { not_in_any_project?: unknown; excluded_everywhere?: unknown } })?.unassigned ?? {};
  const groups: Array<{ key: "not_in_any_project" | "excluded_everywhere"; name: string }> = [
    { key: "not_in_any_project", name: "どのプロジェクトにも無い" },
    { key: "excluded_everywhere", name: "全部の構成でビルドから外した" }
  ];
  return {
    unassignedGroups: groups.map(({ key, name }) => {
      const paths = Array.isArray(unassigned[key]) ? unassigned[key].filter((path): path is string => typeof path === "string") : [];
      const byFolder = new Map<string, Array<{ path: string; label: string }>>();
      for (const path of paths) {
        const root = repoPath?.replace(/[\\/]+$/, "").toLocaleLowerCase();
        const lowerPath = path.toLocaleLowerCase();
        const inside = root !== undefined && (lowerPath === root || lowerPath.startsWith(`${root}\\`) || lowerPath.startsWith(`${root}/`));
        const relative = inside && repoPath
          ? path.slice(repoPath.length).replace(/^[\\/]+/, "").replace(/\\/g, "/")
          : path.replace(/\\/g, "/");
        const parts = relative.split("/");
        const file = parts.pop() ?? relative;
        const folder = parts.join("/") || ".";
        const items = byFolder.get(folder) ?? [];
        items.push({ path, label: file });
        byFolder.set(folder, items);
      }
      let remaining = 200;
      const folders = [...byFolder.entries()].flatMap(([folder, items]) => {
        const shown = items.slice(0, remaining);
        remaining -= shown.length;
        return shown.length > 0 ? [{ name: `${folder}/`, count: items.length, items: shown }] : [];
      });
      return { name, count: paths.length, folders };
    })
  };
}

interface PatternRef {
  repoId: string;
  unitPath: string;
  patternProfile: string;
}

async function runPatternOperation(operation: PatternOperation, rows: PatternRef[], prepare = false): Promise<void> {
  if (rows.length === 0) return;
  if (operation === "switch" && rows.length !== 1) {
    await vscode.window.showInformationMessage(vscode.l10n.t("Switch one pattern at a time."));
    return;
  }
  if (operation === "rebuildIndex") {
    const choice = await vscode.window.showWarningMessage(
      vscode.l10n.t("Rebuild the entire index for the selected pattern?"),
      { modal: true },
      vscode.l10n.t("Rebuild")
    );
    if (!choice) return;
  }
  try {
    const targets = operation === "mirror"
      ? [...new Map(rows.map((row) => [row.repoId, row])).values()]
        .filter((row) => status?.repos.find((repo) => repo.id === row.repoId)?.mirror?.needed === true)
      : operation === "switch" ? rows.slice(0, 1) : rows;
    for (const row of targets) {
      const args = operation === "mirror"
        ? ["mirror", row.repoId]
        : [operation === "rebuildIndex" ? "index" : operation, row.repoId, row.unitPath, row.patternProfile];
      if (operation === "switch" && prepare) args.push("--prepare");
      if (operation === "rebuildIndex") args.push("--rebuild");
      args.push("--json");
      const output = await runCli(args, STATUS_TIMEOUT_MS);
      if (operation === "switch") {
        const result = JSON.parse(output) as { published?: boolean; message?: string; jobs?: Job[] };
        if (result.published === false && result.message && !informedSwitchMessages.has(row.repoId)) {
          informedSwitchMessages.add(row.repoId);
          // Not awaited: the promise settles only when the person closes the message.
          void vscode.window.showInformationMessage(result.message);
        }
        if (Array.isArray(result.jobs)) mergeJobs(result.jobs);
        // The ▶ moves now; the status read next (seconds, at work tens of seconds) confirms it.
        invalidateStatus();
        pendingSwitches.set(row.repoId, { unit: row.unitPath, profile: row.patternProfile, epoch: statusEpoch });
        if (status && setActivePattern(status, row.repoId, row.unitPath, row.patternProfile)) statusRevision += 1;
      } else {
        mergeJobs([parseJob(output)]);
      }
    }
    redrawAll();
    scheduleJobPolling();
    if (operation === "switch") {
      restartClangd();
      void refreshAll();
    }
    // A queued job changes the status only when it ends: the jobs poll reads it again then.
  } catch (error) {
    await vscode.window.showErrorMessage(error instanceof Error ? error.message : String(error));
  }
}

async function cancelJob(id: string): Promise<void> {
  try {
    await runCli(["cancel", id, "--json"]);
    await pollJobs();
  } catch (error) {
    await vscode.window.showErrorMessage(error instanceof Error ? error.message : String(error));
  }
}

async function registerWorkspace(): Promise<void> {
  const selected = await vscode.window.showOpenDialog({
    canSelectFiles: true,
    canSelectMany: false,
    canSelectFolders: false,
    filters: { "VS Code Workspace": ["code-workspace"] }
  });
  if (!selected?.[0]) return;
  try {
    await runCli(["workspace", "add", selected[0].fsPath]);
    invalidateStatus();
    await refreshAll();
  } catch (error) {
    await vscode.window.showErrorMessage(error instanceof Error ? error.message : String(error));
  }
}

async function reloadWorkspace(file: string): Promise<void> {
  try {
    await runCli(["workspace", "reload", file]);
    invalidateStatus();
    await refreshAll();
  } catch (error) {
    await vscode.window.showErrorMessage(error instanceof Error ? error.message : String(error));
  }
}

async function removeWorkspace(file: string): Promise<void> {
  const choice = await vscode.window.showWarningMessage(
    vscode.l10n.t("Unregister {0}? Repository data will not be deleted.", file),
    { modal: true },
    vscode.l10n.t("Unregister")
  );
  if (!choice) return;
  try {
    await runCli(["workspace", "remove", file]);
    invalidateStatus();
    await refreshAll();
  } catch (error) {
    await vscode.window.showErrorMessage(error instanceof Error ? error.message : String(error));
  }
}

/** The files behind a count of a repository's mirror, for the list under its details. */
async function postMirrorFiles(repoId: string, kind?: string, refresh = false): Promise<void> {
  try {
    const args = ["files", "--repo", repoId, "--json"];
    if (kind) args.push("--kind", kind);
    if (refresh) args.push("--refresh");
    const value = JSON.parse(await runCli(args, 300_000)) as { files?: unknown[] };
    await currentPanel?.webview.postMessage({ type: "mirrorFiles", repoId, kind, files: value.files ?? [] });
  } catch (error) {
    await currentPanel?.webview.postMessage({ type: "mirrorFiles", repoId, kind, files: [], error: error instanceof Error ? error.message : String(error) });
  }
}

async function postMirrorReadings(repoId: string, path: string): Promise<void> {
  try {
    const value = JSON.parse(await runCli(["readings", "--repo", repoId, "--json", path], 120_000)) as unknown;
    await currentPanel?.webview.postMessage({ type: "mirrorReadings", repoId, path, readings: value });
  } catch (error) {
    await currentPanel?.webview.postMessage({ type: "mirrorReadings", repoId, path, error: error instanceof Error ? error.message : String(error) });
  }
}

/** Records a reading for files (mixenc's overrides); several at once only after a confirmation. */
async function decideMirrorReading(repoId: string, files: string[], reading: string, kind?: string): Promise<void> {
  if (files.length > 1) {
    const choice = await vscode.window.showWarningMessage(
      vscode.l10n.t("Record {0} for {1} files?", reading === "estimate" ? vscode.l10n.t("the estimated reading") : reading, files.length),
      { modal: true },
      vscode.l10n.t("Record")
    );
    if (!choice) return;
  }
  try {
    await runCli(["reading", "--repo", repoId, "--as", reading, "--reason", "decided on the repoprobe screen", ...files], 600_000);
  } catch (error) {
    await vscode.window.showErrorMessage(error instanceof Error ? error.message : String(error));
  }
  invalidateStatus();
  await postMirrorFiles(repoId, kind, true);
  await refreshAll();
}

/** Mirrors files git does not list (mixenc's extra table). */
async function addMirrorExtra(repoId: string, files: string[], kind?: string): Promise<void> {
  if (files.length > 1) {
    const choice = await vscode.window.showWarningMessage(
      vscode.l10n.t("Mirror {0} files git does not list?", files.length),
      { modal: true },
      vscode.l10n.t("Mirror now")
    );
    if (!choice) return;
  }
  try {
    await runCli(["extra", "--repo", repoId, "--reason", "added on the repoprobe screen", ...files], 600_000);
  } catch (error) {
    await vscode.window.showErrorMessage(error instanceof Error ? error.message : String(error));
  }
  invalidateStatus();
  await postMirrorFiles(repoId, kind, true);
  await refreshAll();
}

async function deleteOrphan(id: string, size: number): Promise<void> {
  const choice = await vscode.window.showWarningMessage(
    vscode.l10n.t("Delete {0} ({1})? This cannot be undone.", id, formatSize(size)),
    { modal: true },
    vscode.l10n.t("Delete")
  );
  if (!choice) return;
  try {
    await runCli(["orphans", "--delete", id]);
    invalidateStatus();
    await refreshAll();
  } catch (error) {
    await vscode.window.showErrorMessage(error instanceof Error ? error.message : String(error));
  }
}

function editorRepository(): { repoId: string; repoName: string } | undefined {
  if (!status) return undefined;
  const file = vscode.window.activeTextEditor?.document.uri;
  if (file?.scheme !== "file") return undefined;
  const match = repositoryForPath(status, currentWorkspaceFile(), file.fsPath);
  return match ? { repoId: match.repo.id, repoName: match.name } : undefined;
}

async function choosePattern(repoId: string, repoName?: string): Promise<PatternRef | undefined> {
  if (!status) {
    try {
      await loadStatus();
    } catch (error) {
      await vscode.window.showErrorMessage(error instanceof Error ? error.message : String(error));
      return undefined;
    }
  }
  const items = patternQuickPickItems(status!, repoId, jobs);
  if (items.length === 0) {
    await vscode.window.showInformationMessage(vscode.l10n.t("No patterns to choose."));
    return undefined;
  }
  const selected = await vscode.window.showQuickPick(
    items.map((item) => ({ label: item.label, description: item.description, item })),
    {
      title: vscode.l10n.t("Choose a pattern ({0})", repoName ?? status!.repos.find((repo) => repo.id === repoId)?.path ?? repoId),
      matchOnDescription: true
    }
  );
  return selected ? {
    repoId: selected.item.repoId,
    unitPath: selected.item.unit,
    patternProfile: selected.item.profile
  } : undefined;
}

async function switchPattern(): Promise<void> {
  const current = editorRepository();
  if (!current) {
    await vscode.window.showInformationMessage(vscode.l10n.t("The active file is not in a registered repository."));
    return;
  }
  const selected = await choosePattern(current.repoId, current.repoName);
  if (selected) await runPatternOperation("switch", [selected], true);
}

async function operateCurrentPattern(kind: PatternOperation): Promise<void> {
  const current = editorRepository();
  if (!current) {
    await vscode.window.showInformationMessage(vscode.l10n.t("The active file is not in a registered repository."));
    return;
  }
  const repo = status!.repos.find((item) => item.id === current.repoId);
  const active = repo?.units.flatMap((unit) => unit.patterns.map((pattern) => ({
    repoId: repo.id,
    unitPath: unit.path,
    patternProfile: pattern.profile,
    active: pattern.active
  }))).find((pattern) => pattern.active);
  const selected = active ?? await choosePattern(current.repoId, current.repoName);
  if (selected) await runPatternOperation(kind, [selected]);
}

async function chooseJobToCancel(): Promise<void> {
  try {
    const parsed = JSON.parse(await runCli(["jobs", "--json"])) as Job[];
    const cancellable = parsed.filter((job) => job.state === "queued" || job.state === "running");
    const selected = await vscode.window.showQuickPick(cancellable.map((job) => ({
      label: `${job.kind}  ${job.unit} ${job.profile}`,
      description: `${job.repo}・${job.state === "queued" ? "待ち" : "実行中"}`,
      id: job.id
    })), { title: vscode.l10n.t("Cancel a job") });
    if (selected) await cancelJob(selected.id);
  } catch (error) {
    await vscode.window.showErrorMessage(error instanceof Error ? error.message : String(error));
  }
}

interface InstallReport {
  items: { part: string; target: string; state: string; detail?: string }[];
  next: string[];
}

/** `repoprobe install`: the MCP server and the skill for the agents, and the git hooks. */
async function installForAgents(): Promise<void> {
  if (!vscode.workspace.isTrusted) {
    await vscode.window.showErrorMessage(vscode.l10n.t("repoprobe will not run in an untrusted workspace."));
    return;
  }
  const configured = vscode.workspace.getConfiguration(ROOT).get<string>("path", "");
  const cli = resolveCli(configured, extensionContext.extensionPath);
  const channel = output();
  channel.appendLine("> repoprobe install --json");
  let stdout = "";
  try {
    // Exit code 3 when an item failed: the report is still on stdout.
    const result = await runProcess(cli.path, ["install", "--json"], {
      env: cliEnvironment(extensionContext.extensionPath, cli.bundled),
      timeoutMs: 120_000
    });
    stdout = result.stdout;
    if (!stdout.trim()) throw new Error(result.timedOut ? "timed out" : result.stderr.trim() || `exit ${String(result.code)}`);
  } catch (error) {
    await vscode.window.showErrorMessage(`${vscode.l10n.t("Could not run repoprobe.")} ${(error as Error).message}`);
    return;
  }
  const report = JSON.parse(stdout) as InstallReport;
  for (const item of report.items) {
    channel.appendLine(`${item.part}\t${item.state}\t${item.target}${item.detail ? `\t${item.detail}` : ""}`);
  }
  for (const line of report.next) channel.appendLine(`next\t${line}`);
  const failed = report.items.filter((item) => item.state === "failed").length;
  const show = vscode.l10n.t("Show Output");
  const choice = failed > 0
    ? await vscode.window.showWarningMessage(vscode.l10n.t("repoprobe install: {0} failed. See the output (repoprobe).", failed), show)
    : await vscode.window.showInformationMessage(
      vscode.l10n.t("repoprobe is installed for the agents (MCP server, skill) and Git (hooks). A new agent session uses it."), show);
  if (choice === show) channel.show(true);
}

async function runInstallParts(parts: string[], timeoutMs: number): Promise<InstallReport> {
  const configured = vscode.workspace.getConfiguration(ROOT).get<string>("path", "");
  const cli = resolveCli(configured, extensionContext.extensionPath);
  const args = installArgs(parts);
  output().appendLine(`> repoprobe ${args.join(" ")}`);
  const result = await runProcess(cli.path, args, {
    env: cliEnvironment(extensionContext.extensionPath, cli.bundled),
    timeoutMs
  });
  if (result.timedOut) throw new Error(vscode.l10n.t("repoprobe did not finish within {0} seconds.", Math.round(timeoutMs / 1000)));
  if (!result.stdout.trim()) {
    throw new Error(result.stderr.trim() || `exit ${String(result.code)}`);
  }
  const report = JSON.parse(result.stdout) as InstallReport;
  for (const item of report.items) {
    output().appendLine(`${item.part}\t${item.state}\t${item.target}${item.detail ? `\t${item.detail}` : ""}`);
  }
  for (const line of report.next) output().appendLine(`next\t${line}`);
  if (report.items.some((item) => item.state === "failed")) {
    throw new Error(report.items.filter((item) => item.state === "failed").map((item) => item.detail || item.part).join("; "));
  }
  return report;
}

async function installOnlyBin(): Promise<void> {
  try {
    await runInstallParts(["bin"], 120_000);
    await vscode.window.showInformationMessage(vscode.l10n.t("repoprobe's binaries were installed."));
  } catch (error) {
    output().appendLine(error instanceof Error ? error.message : String(error));
    await vscode.window.showErrorMessage(error instanceof Error ? error.message : String(error));
  }
}

/** Installs the same extension-managed agent integration once for each extension version. */
function ensureInstalledOnce(context: vscode.ExtensionContext): void {
  const version = String(context.extension.packageJSON.version);
  const saved = context.globalState.get<{ version: string; state: "ok" | "failed" }>(INSTALL_STATE_KEY);
  if (saved?.version === version && saved.state === "ok") return;
  void (async () => {
    try {
      const home = repoprobeHome();
      if (process.platform === "win32" && home) ensureStableBin(home, bundledBin(context.extensionPath));
      await runInstallParts(AGENT_INSTALL_PARTS, 120_000);
      await context.globalState.update(INSTALL_STATE_KEY, { version, state: "ok" });
    } catch (error) {
      const detail = error instanceof Error ? error.message : String(error);
      output().appendLine(`repoprobe automatic install failed: ${detail}`);
      await context.globalState.update(INSTALL_STATE_KEY, { version, state: "failed" });
      const choice = await vscode.window.showErrorMessage(
        vscode.l10n.t("Could not prepare repoprobe's components."),
        vscode.l10n.t("Details")
      );
      if (choice) output().show(true);
    }
  })();
}

/**
 * The automatic upkeep when a registered workspace opens: `repoprobe fix` in the background
 * (database, mirror, index; it returns at once and its jobs show in the jobs bar).
 */
function startAutoFix(file: string): void {
  if (!vscode.workspace.getConfiguration(ROOT).get<boolean>("autoFix", true)) return;
  void runCli(["fix", "--workspace", file, "--trigger", "open", "--detach"])
    // Its jobs show through the jobs watcher; reading them once covers a watcher that misses it.
    .then(() => { setTimeout(() => { void pollJobs(); }, 1_000); })
    .catch((error: unknown) => {
      output().appendLine(`repoprobe fix: ${error instanceof Error ? error.message : String(error)}`);
    });
}

async function suggestRegisterCurrent(): Promise<void> {
  const file = currentWorkspaceFile();
  if (!file || !vscode.workspace.isTrusted || registrationOfferStarted) return;
  registrationOfferStarted = true;
  let workspaceFiles: string[];
  try {
    const output = await runCli(["workspace", "list"]);
    workspaceFiles = output.split(/\r?\n/)
      .filter(Boolean)
      .map((line) => line.split("\t", 1)[0] ?? "");
  } catch {
    return;
  }
  if (workspaceFiles.some((registered) => registered.toLocaleLowerCase() === file.toLocaleLowerCase())) {
    startAutoFix(file);
    return;
  }
  const registerLabel = vscode.l10n.t("Register");
  const choice = await vscode.window.showInformationMessage(
    vscode.l10n.t("This workspace is not registered with repoprobe. Register it?"),
    registerLabel
  );
  if (choice === registerLabel) {
    try {
      await runCli(["workspace", "add", file]);
      invalidateStatus();
      await refreshAll();
    } catch (error) {
      await vscode.window.showErrorMessage(error instanceof Error ? error.message : String(error));
    }
  }
}

export async function activate(context: vscode.ExtensionContext): Promise<void> {
  extensionContext = context;
  statusBar = vscode.window.createStatusBarItem(vscode.StatusBarAlignment.Left, 100);
  statusBar.command = `${ROOT}.switchPattern`;
  const workspaceView = vscode.window.createTreeView(`${ROOT}.workspaces`, { treeDataProvider: workspacesProvider });
  const currentView = vscode.window.createTreeView(`${ROOT}.current`, { treeDataProvider: currentProvider });
  context.subscriptions.push(
    workspaceView,
    currentView,
    workspaceView.onDidChangeVisibility((event) => { if (event.visible) refreshIfStale(); }),
    currentView.onDidChangeVisibility((event) => { if (event.visible) refreshIfStale(); }),
    vscode.commands.registerCommand(`${ROOT}.openWorkspaces`, () => openPanel("list")),
    vscode.commands.registerCommand(`${ROOT}.openWorkspace`, (file: string) => openPanel("management", file)),
    vscode.commands.registerCommand(`${ROOT}.openCurrent`, async () => {
      const file = currentWorkspaceFile();
      if (file && status?.workspaces.some((workspace) => workspace.file.toLocaleLowerCase() === file.toLocaleLowerCase())) {
        await openPanel("management", file);
      } else {
        await vscode.window.showInformationMessage(vscode.l10n.t("This window's workspace is not registered."));
      }
    }),
    vscode.commands.registerCommand(`${ROOT}.registerWorkspace`, registerWorkspace),
    vscode.commands.registerCommand(`${ROOT}.refresh`, () => {
      invalidateStatus();
      return refreshAll();
    }),
    vscode.commands.registerCommand(`${ROOT}.switchPattern`, switchPattern),
    vscode.commands.registerCommand(`${ROOT}.build`, () => operateCurrentPattern("build")),
    vscode.commands.registerCommand(`${ROOT}.makeDatabase`, () => operateCurrentPattern("db")),
    vscode.commands.registerCommand(`${ROOT}.makeIndex`, () => operateCurrentPattern("index")),
    vscode.commands.registerCommand(`${ROOT}.rebuildIndex`, () => operateCurrentPattern("rebuildIndex")),
    vscode.commands.registerCommand(`${ROOT}.cancelJob`, chooseJobToCancel),
    vscode.commands.registerCommand(`${ROOT}.followJobLog`, followJobLogCommand),
    vscode.commands.registerCommand(`${ROOT}.prepareWorkspace`, prepareWorkspace),
    vscode.commands.registerCommand(`${ROOT}.installForAgents`, installForAgents),
    vscode.window.onDidChangeActiveTextEditor(() => { void updateStatusBar(); }),
    vscode.workspace.onDidChangeWorkspaceFolders(() => {
      invalidateStatus();
      void refreshAll();
    }),
    statusBar
  );
  exposeBundledTools(context);
  registerAgentTools(context);
  ensureInstalledOnce(context);
  // A view that is already open when the extension starts gets no visibility change.
  void refreshAll();
  void suggestRegisterCurrent();
}

export function deactivate(): void {
  if (jobPollTimer) clearTimeout(jobPollTimer);
  if (jobsWatchTimer) clearTimeout(jobsWatchTimer);
  if (previousReloadTimer) clearTimeout(previousReloadTimer);
  currentPanel?.dispose();
  prepareOutput?.dispose();
}
