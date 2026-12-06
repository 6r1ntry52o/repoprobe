import { execFile } from "node:child_process";
import { promisify } from "node:util";
import * as vscode from "vscode";
import {
  Job,
  JobKind,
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
  jobBandRows,
  japaneseOrphanReason,
  managementModel,
  parseStatus,
  patternQuickPickItems,
  repositoryForPath,
  statusBarText,
  uncheckedText,
  workspaceList
} from "./logic";
import { cliEnvironment, resolveCli } from "./toolchain";

const execFileAsync = promisify(execFile);
const ROOT = "repoprobe";
let status: Status | undefined;
let statusError: string | undefined;
let currentPanel: vscode.WebviewPanel | undefined;
let screen: "list" | "management" = "list";
let selectedWorkspace: string | undefined;
let refreshInFlight: Promise<Status> | undefined;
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
  operation?: "switch" | JobKind;
  repoId?: string;
  unitPath?: string;
  patternProfile?: string;
  rows?: Array<{ repoId: string; unitPath: string; patternProfile: string }>;
  jobId?: string;
}

function strings(): WebviewStrings {
  return {
    workspaces: vscode.l10n.t("Workspaces"),
    currentRepository: vscode.l10n.t("This Window's Repositories"),
    register: vscode.l10n.t("Register"),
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
    clangdDatabase: vscode.l10n.t("clangd database"),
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
    makeIndex: vscode.l10n.t("Make index"),
    jobs: vscode.l10n.t("Jobs"),
    cancel: vscode.l10n.t("Cancel"),
    queued: vscode.l10n.t("Queued"),
    openLog: vscode.l10n.t("Open log"),
    lastBuild: vscode.l10n.t("Last build"),
    check: vscode.l10n.t("Check"),
    checking: vscode.l10n.t("Checking…")
  };
}

function currentWorkspaceFile(): string | undefined {
  return vscode.workspace.workspaceFile?.scheme === "file" ? vscode.workspace.workspaceFile.fsPath : undefined;
}

async function runCli(args: string[]): Promise<string> {
  if (!vscode.workspace.isTrusted) {
    throw new Error(vscode.l10n.t("repoprobe will not run in an untrusted workspace."));
  }
  try {
    const configured = vscode.workspace.getConfiguration(ROOT).get<string>("path", "");
    const cli = resolveCli(configured, extensionContext.extensionPath);
    const result = await execFileAsync(cli.path, args, {
      env: cliEnvironment(extensionContext.extensionPath, cli.bundled),
      timeout: 60_000,
      windowsHide: true,
      maxBuffer: 16 * 1024 * 1024
    });
    return result.stdout;
  } catch (error) {
    const failure = error as Error & { stdout?: string; stderr?: string; code?: string | number; killed?: boolean };
    const detail = failure.stderr?.trim();
    if (failure.killed === true) {
      throw new Error(vscode.l10n.t("repoprobe did not finish within 60 seconds."));
    }
    if (failure.stdout?.trim()) {
      let message: string | undefined;
      try {
        const value = JSON.parse(failure.stdout) as { message?: unknown; error?: unknown };
        message = typeof value.message === "string" ? value.message
          : typeof value.error === "string" ? value.error : undefined;
      } catch {
        // A non-JSON error goes through the stderr/message path below.
      }
      if (message) throw new Error(message);
    }
    if (detail) {
      throw new Error(`${vscode.l10n.t("repoprobe failed.")}\n${detail}`);
    }
    throw new Error(`${vscode.l10n.t("Could not run repoprobe.")} ${failure.message}`);
  }
}

function activeJobList(): Job[] {
  return jobs.filter((job) => job.state === "queued" || job.state === "running");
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
  statusBar.tooltip = [
    active ? `${active.unit.path} ${active.pattern.profile}` : "",
    `DB: ${db ? `${formatTime(db.at)}・${db.entries} 項目` : "無し"}`,
    `索引: ${index ? `${index.state === "stale" ? "古い" : "済"}・${index.files} ファイル` : "無し"}`
  ].filter(Boolean).join("\n");
  statusBar.show();
}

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

async function pollJobs(): Promise<void> {
  try {
    const parsed: unknown = JSON.parse(await runCli(["jobs", "--json"]));
    if (!Array.isArray(parsed)) throw new Error("jobs response must be an array");
    jobs = parsed as Job[];
    await updateStatusBar();
    await postPanelState();
  } catch (error) {
    statusError = error instanceof Error ? error.message : String(error);
    await postPanelState();
    return;
  }
  if (activeJobList().length === 0) await refreshAll();
}

async function restartClangd(): Promise<void> {
  if ((await vscode.commands.getCommands(true)).includes("clangd.restart")) {
    await vscode.commands.executeCommand("clangd.restart");
  }
}

function parseJob(text: string): Job {
  const value = JSON.parse(text) as Job;
  if (typeof value.id !== "string" || typeof value.kind !== "string") throw new Error("invalid job response");
  return value;
}

async function loadStatus(): Promise<Status> {
  if (refreshInFlight) return refreshInFlight;
  statusError = undefined;
  refreshInFlight = (async () => {
    const text = await runCli(["status", "--json"]);
    try {
      status = parseStatus(text);
      jobs = status.jobs ?? jobs;
      scheduleJobPolling();
      return status;
    } catch (error) {
      const message = error instanceof Error ? error.message : String(error);
      throw new Error(`${vscode.l10n.t("Could not read the JSON response.")}\n${message}`);
    }
  })();
  try {
    return await refreshInFlight;
  } catch (error) {
    status = undefined;
    statusError = error instanceof Error ? error.message : String(error);
    throw error;
  } finally {
    refreshInFlight = undefined;
  }
}

class WorkspacesProvider implements vscode.TreeDataProvider<TreeItem> {
  private readonly changeEmitter = new vscode.EventEmitter<void>();
  readonly onDidChangeTreeData = this.changeEmitter.event;
  refresh(): void {
    this.changeEmitter.fire();
  }

  async getChildren(element?: TreeItem): Promise<TreeItem[]> {
    if (element) return [];
    if (!status) return [new TreeItem(statusError ?? vscode.l10n.t("No status"), { description: "", command: "repoprobe.refresh" })];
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
    if (!status) return [new TreeItem(statusError ?? vscode.l10n.t("No status"), { command: "repoprobe.refresh" })];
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

async function refreshAll(): Promise<void> {
  await loadAndIgnoreError();
  workspacesProvider.refresh();
  currentProvider.refresh();
  await updateStatusBar();
  await postPanelState();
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
  let model;
  if (screen === "management" && selectedWorkspace) {
    try {
      model = managementModel(status, selectedWorkspace, lastFilters, jobs);
    } catch (error) {
      statusError = error instanceof Error ? error.message : String(error);
    }
  }
  return {
    generatedAt: status.generated_at,
    workspaceRows,
    orphans: status.orphans.map((orphan) => ({
      ...orphan,
      reason: japaneseOrphanReason(orphan.reason),
      sizeText: formatSize(orphan.size)
    })),
    orphanTotal,
    model,
    jobs: jobBandRows(status, jobs)
  };
}

async function postPanelState(): Promise<void> {
  if (!currentPanel) return;
  await currentPanel.webview.postMessage({
    type: "state",
    screen,
    strings: strings(),
    data: panelData(),
    error: statusError,
    loading: refreshInFlight !== undefined
  });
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
    currentPanel.webview.html = webviewHtml(currentPanel.webview);
    currentPanel.webview.onDidReceiveMessage(handleWebviewMessage);
    currentPanel.onDidDispose(() => { currentPanel = undefined; });
  } else {
    currentPanel.reveal(vscode.ViewColumn.One);
  }
  await refreshAll();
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
      await postPanelState();
      break;
    case "refresh":
      await refreshAll();
      break;
    case "register":
      await registerWorkspace();
      break;
    case "openWorkspace":
      if (message.file) await openPanel("management", message.file);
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
        await runPatternOperation(message.operation, message.rows);
      }
      break;
    case "cancelJob":
      if (message.jobId) await cancelJob(message.jobId);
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
          await vscode.window.showTextDocument(document, { preview: true });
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
    const output = await runCli(args);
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
    const item = raw as { path?: unknown; name?: unknown; reason?: unknown; from?: unknown };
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

async function runPatternOperation(operation: "switch" | JobKind, rows: PatternRef[], prepare = false): Promise<void> {
  if (rows.length === 0) return;
  if (operation === "switch" && rows.length !== 1) {
    await vscode.window.showInformationMessage(vscode.l10n.t("Switch one pattern at a time."));
    return;
  }
  try {
    for (const row of operation === "switch" ? rows.slice(0, 1) : rows) {
      const args = [operation, row.repoId, row.unitPath, row.patternProfile];
      if (operation === "switch" && prepare) args.push("--prepare");
      args.push("--json");
      const output = await runCli(args);
      if (operation === "switch") {
        const result = JSON.parse(output) as { published?: boolean; message?: string; jobs?: Job[] };
        if (result.published === false && result.message && !informedSwitchMessages.has(row.repoId)) {
          informedSwitchMessages.add(row.repoId);
          // Not awaited: the promise settles only when the person closes the message.
          void vscode.window.showInformationMessage(result.message);
        }
        if (Array.isArray(result.jobs)) mergeJobs(result.jobs);
      } else {
        mergeJobs([parseJob(output)]);
      }
    }
    if (operation === "switch") await restartClangd();
    await refreshAll();
    scheduleJobPolling();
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
    await refreshAll();
  } catch (error) {
    await vscode.window.showErrorMessage(error instanceof Error ? error.message : String(error));
  }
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

async function operateCurrentPattern(kind: JobKind): Promise<void> {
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
  if (workspaceFiles.some((registered) => registered.toLocaleLowerCase() === file.toLocaleLowerCase())) return;
  const registerLabel = vscode.l10n.t("Register");
  const choice = await vscode.window.showInformationMessage(
    vscode.l10n.t("This workspace is not registered with repoprobe. Register it?"),
    registerLabel
  );
  if (choice === registerLabel) {
    try {
      await runCli(["workspace", "add", file]);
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
    workspaceView.onDidChangeVisibility((event) => { if (event.visible) void refreshAll(); }),
    currentView.onDidChangeVisibility((event) => { if (event.visible) void refreshAll(); }),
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
    vscode.commands.registerCommand(`${ROOT}.refresh`, refreshAll),
    vscode.commands.registerCommand(`${ROOT}.switchPattern`, switchPattern),
    vscode.commands.registerCommand(`${ROOT}.build`, () => operateCurrentPattern("build")),
    vscode.commands.registerCommand(`${ROOT}.makeDatabase`, () => operateCurrentPattern("db")),
    vscode.commands.registerCommand(`${ROOT}.makeIndex`, () => operateCurrentPattern("index")),
    vscode.commands.registerCommand(`${ROOT}.cancelJob`, chooseJobToCancel),
    vscode.window.onDidChangeActiveTextEditor(() => { void updateStatusBar(); }),
    vscode.workspace.onDidChangeWorkspaceFolders(() => { void refreshAll(); }),
    statusBar
  );
  // A view that is already open when the extension starts gets no visibility change.
  void refreshAll();
  void suggestRegisterCurrent();
}

export function deactivate(): void {
  if (jobPollTimer) clearTimeout(jobPollTimer);
  currentPanel?.dispose();
}
