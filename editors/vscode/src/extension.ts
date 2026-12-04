import { execFile } from "node:child_process";
import { promisify } from "node:util";
import * as vscode from "vscode";
import {
  ManagementFilters,
  Status,
  currentRepoRows,
  formatSize,
  japaneseOrphanReason,
  managementModel,
  parseStatus,
  workspaceList
} from "./logic";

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
    buildHelp: vscode.l10n.t("Result and time of the last build (build comes in a later stage)"),
    databaseHelp: vscode.l10n.t("Time compile_commands.json was created. ! means an old project; a targeted pattern without it is ✕ missing"),
    coverageHelp: vscode.l10n.t("Sources compiled by this pattern that have a database entry (not the repository file count)"),
    analysedFilesHelp: vscode.l10n.t("Files analysed by this pattern. Currently translation units only (included headers are added in a later stage)"),
    indexHelp: vscode.l10n.t("Time clangd built its index, or - when unavailable"),
    matchRateHelp: vscode.l10n.t("How much the index matches the current file contents (later stage)"),
    driftHelp: vscode.l10n.t("Number of stale indexed files and files not yet indexed (later stage)"),
    mirrorHelp: vscode.l10n.t("mixenc UTF-8 mirror (later stage)"),
    clangdDatabaseHelp: vscode.l10n.t("Whether clangd reads this repository's files with the current pattern's database (later stage)"),
    completeHelp: vscode.l10n.t("✓ when no entries are missing (later stage)")
  };
}

function cliPath(): string {
  return vscode.workspace.getConfiguration(ROOT).get<string>("path", "").trim() || "repoprobe";
}

function currentWorkspaceFile(): string | undefined {
  return vscode.workspace.workspaceFile?.scheme === "file" ? vscode.workspace.workspaceFile.fsPath : undefined;
}

async function runCli(args: string[]): Promise<string> {
  if (!vscode.workspace.isTrusted) {
    throw new Error(vscode.l10n.t("repoprobe will not run in an untrusted workspace."));
  }
  try {
    const result = await execFileAsync(cliPath(), args, {
      env: process.env,
      timeout: 60_000,
      windowsHide: true,
      maxBuffer: 16 * 1024 * 1024
    });
    return result.stdout;
  } catch (error) {
    const failure = error as Error & { stderr?: string; code?: string | number; killed?: boolean };
    const detail = failure.stderr?.trim();
    if (failure.killed === true) {
      throw new Error(vscode.l10n.t("repoprobe did not finish within 60 seconds."));
    }
    if (detail) {
      throw new Error(`${vscode.l10n.t("repoprobe failed.")}\n${detail}`);
    }
    throw new Error(`${vscode.l10n.t("Could not run repoprobe.")} ${failure.message}`);
  }
}

async function loadStatus(): Promise<Status> {
  if (refreshInFlight) return refreshInFlight;
  statusError = undefined;
  refreshInFlight = (async () => {
    const text = await runCli(["status", "--json"]);
    try {
      status = parseStatus(text);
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
      model = managementModel(status, selectedWorkspace, lastFilters);
    } catch (error) {
      statusError = error instanceof Error ? error.message : String(error);
    }
  }
  return {
    workspaceRows,
    orphans: status.orphans.map((orphan) => ({
      ...orphan,
      reason: japaneseOrphanReason(orphan.reason),
      sizeText: formatSize(orphan.size)
    })),
    orphanTotal,
    model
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
    vscode.commands.registerCommand(`${ROOT}.refresh`, refreshAll)
  );
  // A view that is already open when the extension starts gets no visibility change.
  if (workspaceView.visible || currentView.visible) void refreshAll();
  void suggestRegisterCurrent();
}

export function deactivate(): void {
  currentPanel?.dispose();
}
