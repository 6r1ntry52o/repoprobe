export type Policy = "target" | "excluded" | "hidden";

export interface OutsideCount {
  translation_units: number;
  include_folders: number;
  folders: string[];
  repo_ids?: Record<string, string>;
}

export interface DatabaseSummary {
  at: string;
  entries: number;
  coverage: [number, number];
  stale_projects: number;
  path: string;
}

export interface PatternFiles {
  translation_units: number;
  outside_repo: Record<string, OutsideCount>;
  read: number | null;
}

export interface IndexSummary {
  state: string;
  files: number;
  at: string;
}

export interface PatternStatus {
  configuration: string;
  platform: string;
  profile: string;
  policy: Policy;
  reason?: string | null;
  new: boolean;
  active: boolean;
  db: DatabaseSummary | null;
  build: unknown | null;
  files: PatternFiles | null;
  index: IndexSummary | null;
  mirror: unknown | null;
  gaps: unknown | null;
}

export interface UnitStatus {
  path: string;
  kind: string;
  policy: Policy;
  reason?: string | null;
  new: boolean;
  patterns: PatternStatus[];
}

export interface RepoStatus {
  id: string;
  path: string;
  kind: string;
  error: string | null;
  files: {
    all: number;
    cpp: number;
    other_text: number;
    binary: number;
    ignored: number;
    in_skipped_folders: number;
  };
  analysed_translation_units: number;
  cpp_sources_not_in_any_target_database: number;
  skipped_units: Array<{ path: string; reason: string }>;
  units: UnitStatus[];
}

export interface WorkspaceFolder {
  name: string;
  path: string;
  repo: string | null;
}

export interface WorkspaceStatus {
  file: string;
  name: string;
  notes: string[];
  folders: WorkspaceFolder[];
}

export interface Orphan {
  id: string;
  path?: string | null;
  reason: string;
  size: number;
}

export interface Status {
  format_version: number;
  root: string;
  generated_at: string;
  parts: { lazymsbuild: { path: string; version: string } };
  workspaces: WorkspaceStatus[];
  repos: RepoStatus[];
  orphans: Orphan[];
}

export interface WorkspaceListRow {
  file: string;
  name: string;
  current: boolean;
  repositoryCount: number;
  targetPatterns: number;
  allPatterns: number;
  hiddenCount: number;
  lastChecked: string;
  moved: boolean;
}

export interface Cell {
  text: string;
  mark: "good" | "warning" | "bad" | "none" | "new";
  title?: string;
}

export interface ManagementRow {
  key: string;
  repoId: string;
  unitPath: string;
  patternProfile: string;
  active: boolean;
  policy: Policy;
  new: boolean;
  cells: Cell[];
  detail: PatternDetail;
}

export interface OutsideFolderDetail {
  kind: string;
  path: string;
  translationUnits: number;
  folders: number;
}

export interface PatternDetail {
  unit: string;
  profile: string;
  databasePath: string | null;
  entries: number | null;
  coverage: [number, number] | null;
  staleProjects: number | null;
  outsideFolders: OutsideFolderDetail[];
  index: { files: number; at: string } | null;
}

export interface RepoHeading {
  repoId: string;
  name: string;
  path: string;
  kind: "repo" | "documents" | "missing" | "error";
  text: string;
  error: string | null;
  skippedUnits: Array<{ path: string; reason: string }>;
  moved: boolean;
}

export interface ManagementModel {
  workspace: WorkspaceStatus;
  headings: RepoHeading[];
  rows: ManagementRow[];
  targetCount: number;
  patternCount: number;
  hiddenCount: number;
  filteredTargetCount: number;
}

export interface ManagementFilters {
  targetOnly: boolean;
  showHidden: boolean;
}

function requiredString(value: unknown, path: string): string {
  if (typeof value !== "string") {
    throw new Error(`${path} must be a string`);
  }
  return value;
}

export function parseStatus(text: string): Status {
  const value: unknown = JSON.parse(text);
  if (typeof value !== "object" || value === null) {
    throw new Error("status must be an object");
  }
  const object = value as Record<string, unknown>;
  if (object.format_version !== 1) {
    throw new Error(`unsupported format_version: ${String(object.format_version)}`);
  }
  requiredString(object.generated_at, "generated_at");
  if (!Array.isArray(object.workspaces) || !Array.isArray(object.repos) || !Array.isArray(object.orphans)) {
    throw new Error("status.workspaces, status.repos, and status.orphans must be arrays");
  }
  return value as Status;
}

export function formatTime(value: string): string {
  const offsetMatch = /^(\d{4})-(\d{2})-(\d{2})T(\d{2}):(\d{2})/.exec(value);
  if (!offsetMatch) {
    throw new Error(`invalid RFC 3339 timestamp: ${value}`);
  }
  return `${offsetMatch[2]}/${offsetMatch[3]} ${offsetMatch[4]}:${offsetMatch[5]}`;
}

export function formatSize(bytes: number): string {
  if (!Number.isFinite(bytes) || bytes < 0) {
    throw new Error("size must be a non-negative number");
  }
  if (bytes < 1024) {
    return `${Math.round(bytes)} B`;
  }
  const units = ["KB", "MB", "GB", "TB"];
  let value = bytes / 1024;
  let unit = 0;
  while (value >= 1024 && unit < units.length - 1) {
    value /= 1024;
    unit += 1;
  }
  return `${value.toFixed(1)} ${units[unit]}`;
}

export function formatNumber(value: number): string {
  return value.toLocaleString("en-US");
}

export function japaneseOutsideKind(kind: string): string {
  switch (kind) {
    case "registered": return "登録したフォルダ";
    case "toolchain": return "ツールチェーン";
    case "sdk": return "SDK";
    case "other": return "そのほか";
    default: return kind;
  }
}

export function japaneseOrphanReason(reason: string): string {
  switch (reason) {
    case "repos ID has no settings file": return "設定が無い";
    case "settings path does not exist": return "元のフォルダが無い";
    case "repository is not in any registered workspace": return "どのワークスペースにも無い";
    default: return reason;
  }
}

function repoMap(status: Status): Map<string, RepoStatus> {
  return new Map(status.repos.map((repo) => [repo.id, repo]));
}

export function normalizePathForComparison(path: string): string {
  return path.replace(/[\\/]+$/, "").toLocaleLowerCase();
}

export function workspaceList(status: Status, currentFile?: string): WorkspaceListRow[] {
  const repos = repoMap(status);
  const current = currentFile === undefined ? undefined : normalizePathForComparison(currentFile);
  return status.workspaces
    .map((workspace) => {
      const referenced = [...new Set(workspace.folders.flatMap((folder) => folder.repo === null ? [] : [folder.repo]))];
      let targetPatterns = 0;
      let allPatterns = 0;
      let hiddenCount = 0;
      let moved = false;
      for (const repoId of referenced) {
        const repo = repos.get(repoId);
        if (!repo) continue;
        const folder = workspace.folders.find((item) => item.repo === repoId);
        moved ||= folder !== undefined && normalizePathForComparison(folder.path) !== normalizePathForComparison(repo.path);
        for (const unit of repo.units) {
          if (unit.policy === "hidden") {
            hiddenCount += 1;
          }
          for (const pattern of unit.patterns) {
            if (pattern.policy === "hidden") {
              if (unit.policy !== "hidden") hiddenCount += 1;
              continue;
            }
            allPatterns += 1;
            if (pattern.policy === "target") targetPatterns += 1;
          }
        }
      }
      return {
        file: workspace.file,
        name: workspace.name,
        current: current === normalizePathForComparison(workspace.file),
        repositoryCount: workspace.folders.filter((folder) =>
          folder.repo !== null && ["repo", "folder"].includes(repos.get(folder.repo)?.kind ?? "")
        ).length,
        targetPatterns,
        allPatterns,
        hiddenCount,
        lastChecked: formatTime(status.generated_at),
        moved
      };
    })
    .sort((left, right) => Number(right.current) - Number(left.current));
}

export function currentRepoRows(status: Status, workspaceFile?: string): Array<{ name: string; path: string; pattern: string; active: boolean; moved: boolean; missing: boolean; error: string | null }> {
  if (workspaceFile === undefined) return [];
  const workspace = status.workspaces.find((item) => normalizePathForComparison(item.file) === normalizePathForComparison(workspaceFile));
  if (!workspace) return [];
  const repos = repoMap(status);
  return workspace.folders.map((folder) => {
    const repo = folder.repo === null ? undefined : repos.get(folder.repo);
    const active = repo?.units.flatMap((unit) => unit.patterns.map((pattern) => ({ unit, pattern }))).find(({ pattern }) => pattern.active);
    return {
      name: folder.name || basename(folder.path),
      path: repo?.path ?? folder.path,
      pattern: active ? `${basename(active.unit.path)} ${active.pattern.profile}` : "-",
      active: active !== undefined,
      moved: repo !== undefined && normalizePathForComparison(repo.path) !== normalizePathForComparison(folder.path),
      missing: repo?.kind === "missing",
      error: repo?.error ?? null
    };
  });
}

function basename(path: string): string {
  return path.replace(/\\/g, "/").split("/").filter(Boolean).at(-1) ?? path;
}

function outsideText(files: PatternFiles | null): string {
  if (!files) return "-";
  return ["registered", "toolchain", "sdk", "other"]
    .map((kind) => {
      const outside = files.outside_repo[kind];
      return `${japaneseOutsideKind(kind)}（フォルダ ${formatNumber(outside?.include_folders ?? 0)}・翻訳単位 ${formatNumber(outside?.translation_units ?? 0)}）`;
    })
    .join("・");
}

function patternCells(pattern: PatternStatus, unit: UnitStatus, previous?: { unit: UnitStatus; pattern: PatternStatus }): Cell[] {
  const sameUnit = previous?.unit.path === unit.path;
  const sameConfiguration = sameUnit && previous?.pattern.configuration === pattern.configuration;
  const policy: Cell = pattern.policy === "hidden"
    ? { text: "隠す", mark: "none", title: pattern.reason ?? "" }
    : pattern.policy === "excluded"
      ? { text: "外す", mark: "none", title: pattern.reason ?? "" }
      : { text: "✓ 対象", mark: "good" };
  if (pattern.new) policy.text = `✱ ${policy.text.replace(/^✓ /, "")}`;
  if (pattern.new) policy.mark = "new";
  const db: Cell = pattern.policy !== "target"
    ? { text: "-", mark: "none" }
    : pattern.db === null
      ? { text: "✕ 無し", mark: "bad" }
      : {
          text: `${pattern.db.stale_projects > 0 ? "!" : "✓"} ${formatTime(pattern.db.at)}`,
          mark: pattern.db.stale_projects > 0 ? "warning" : "good",
          title: pattern.db.stale_projects > 0 ? `${pattern.db.stale_projects}` : undefined
        };
  const coverage: Cell = pattern.db === null
    ? { text: "-", mark: "none" }
    : { text: `${formatNumber(pattern.db.coverage[0])}/${formatNumber(pattern.db.coverage[1])}`, mark: "none", title: "このパターンでコンパイルするソースのうち、DB に項目のあるもの" };
  const analysed: Cell = pattern.files === null || pattern.db === null
    ? { text: "-", mark: "none" }
    : { text: formatNumber(pattern.files.translation_units), mark: "none", title: `翻訳単位 ${formatNumber(pattern.files.translation_units)}・読まれるヘッダは後の段で数える・${outsideText(pattern.files)}` };
  const index: Cell = pattern.index === null
    ? { text: "-", mark: "none" }
    : { text: `✓ ${formatTime(pattern.index.at)}`, mark: "good" };
  return [
    { text: "repo", mark: "none" },
    { text: sameUnit ? "" : unit.path, mark: "none" },
    { text: sameConfiguration ? "" : pattern.configuration, mark: "none" },
    { text: pattern.platform, mark: "none" },
    policy,
    { text: "-", mark: "none" },
    db,
    coverage,
    analysed,
    index,
    { text: "-", mark: "none" },
    { text: "-", mark: "none" },
    { text: "-", mark: "none" },
    { text: "-", mark: "none" },
    { text: "-", mark: "none" }
  ];
}

function heading(folder: WorkspaceFolder, repo: RepoStatus | undefined): RepoHeading {
  const name = folder.name || basename(folder.path);
  if (!repo) {
    return { repoId: folder.repo ?? "", name, path: folder.path, kind: "missing", text: "フォルダが見つかりません", error: "フォルダが見つかりません", skippedUnits: [], moved: false };
  }
  const moved = normalizePathForComparison(folder.path) !== normalizePathForComparison(repo.path);
  const outside = new Map<string, Set<string>>();
  for (const unit of repo.units) {
    for (const pattern of unit.patterns) {
      if (pattern.policy !== "target") continue;
      for (const [kind, count] of Object.entries(pattern.files?.outside_repo ?? {})) {
        if (kind === "toolchain") continue;
        const set = outside.get(kind) ?? new Set<string>();
        count.folders.forEach((path) => set.add(path));
        outside.set(kind, set);
      }
    }
  }
  const outsideTextPart = ["registered", "sdk", "other"].map((kind) =>
    `${japaneseOutsideKind(kind)} ${formatNumber(outside.get(kind)?.size ?? 0)}`
  ).join("・");
  const isDocuments = repo.units.length === 0 && repo.skipped_units.length === 0 && repo.error === null;
  const text = repo.error !== null
    ? `${name}: ${repo.error}`
    : isDocuments
      ? `${name}  ファイル ${formatNumber(repo.files.all)}（テキスト ${formatNumber(repo.files.cpp + repo.files.other_text)}・バイナリ ${formatNumber(repo.files.binary)}）`
      : `${name}  ファイル ${formatNumber(repo.files.all)}（C/C++ ${formatNumber(repo.files.cpp)}・ほかのテキスト ${formatNumber(repo.files.other_text)}・バイナリ ${formatNumber(repo.files.binary)}）・解析する翻訳単位 ${formatNumber(repo.analysed_translation_units)}・DB に無い C/C++ のソース ${formatNumber(repo.cpp_sources_not_in_any_target_database)}・リポの外のフォルダ ${outsideTextPart}`;
  return {
    repoId: repo.id,
    name,
    path: repo.path,
    kind: repo.kind === "missing" ? "missing" : repo.error ? "error" : isDocuments ? "documents" : "repo",
    text,
    error: repo.error,
    skippedUnits: repo.skipped_units,
    moved
  };
}

export function managementModel(status: Status, workspaceFile: string, filters: ManagementFilters = { targetOnly: false, showHidden: false }): ManagementModel {
  const workspace = status.workspaces.find((item) => normalizePathForComparison(item.file) === normalizePathForComparison(workspaceFile));
  if (!workspace) throw new Error(`workspace is not registered: ${workspaceFile}`);
  const repos = repoMap(status);
  const headings = workspace.folders.map((folder) => heading(folder, folder.repo === null ? undefined : repos.get(folder.repo)));
  const rows: ManagementRow[] = [];
  let targetCount = 0;
  let patternCount = 0;
  let hiddenCount = 0;
  let filteredTargetCount = 0;
  for (const folder of workspace.folders) {
    const repo = folder.repo === null ? undefined : repos.get(folder.repo);
    if (!repo) continue;
    let previous: { unit: UnitStatus; pattern: PatternStatus } | undefined;
    for (const unit of repo.units) {
      if (unit.policy === "hidden") hiddenCount += 1;
      const patterns = [...unit.patterns].sort((left, right) =>
        left.configuration.localeCompare(right.configuration, "en", { sensitivity: "base" }) ||
        left.platform.localeCompare(right.platform, "en", { sensitivity: "base" })
      );
      for (const pattern of patterns) {
        if (unit.policy !== "hidden" && pattern.policy === "hidden") hiddenCount += 1;
        if (pattern.policy !== "hidden") patternCount += 1;
        const effectiveTarget = pattern.policy === "target";
        if (effectiveTarget) targetCount += 1;
        const hidden = pattern.policy === "hidden";
        if ((filters.targetOnly && !effectiveTarget) || (hidden && !filters.showHidden)) continue;
        const cells = patternCells(pattern, unit, previous);
        cells[0] = { text: previous === undefined ? folder.name || basename(folder.path) : "", mark: "none" };
        rows.push({
          key: `${repo.id}\0${unit.path}\0${pattern.profile}`,
          repoId: repo.id,
          unitPath: unit.path,
          patternProfile: pattern.profile,
          active: pattern.active,
          policy: pattern.policy,
          new: pattern.new,
          cells,
          detail: {
            unit: unit.path,
            profile: pattern.profile,
            databasePath: pattern.db?.path ?? null,
            entries: pattern.db?.entries ?? null,
            coverage: pattern.db?.coverage ?? null,
            staleProjects: pattern.db?.stale_projects ?? null,
            outsideFolders: Object.entries(pattern.files?.outside_repo ?? {}).flatMap(([kind, outside]) =>
              outside.folders.map((path) => ({
                kind: japaneseOutsideKind(kind),
                path,
                translationUnits: outside.translation_units,
                folders: outside.include_folders
              }))
            ),
            index: pattern.index === null ? null : { files: pattern.index.files, at: formatTime(pattern.index.at) }
          }
        });
        if (effectiveTarget) filteredTargetCount += 1;
        previous = { unit, pattern };
      }
    }
  }
  return { workspace, headings, rows, targetCount, patternCount, hiddenCount, filteredTargetCount };
}
