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
  by_repoprobe?: boolean;
  analysed?: number;
  inside?: number;
  registered?: number;
  other?: number;
  translation_units?: number;
  headers?: number;
  matched?: number;
  stale?: number;
  unindexed?: number;
  too_long?: number;
  had_errors?: number;
  digest_mode?: string;
  version?: number | null;
}

export interface BuildSummary {
  state: "succeeded" | "failed";
  at: string;
  errors: number;
  warnings: number;
  error: string | null;
  log: string;
  job_log: string;
  job: string;
  binlog: string | null;
}

export type JobState = "queued" | "running" | "succeeded" | "failed" | "cancelled";
export type JobKind = "db" | "build" | "index";

export interface Job {
  format_version: number;
  id: string;
  kind: JobKind;
  repo: string;
  repo_path?: string;
  unit: string;
  profile: string;
  state: JobState;
  created_at: string;
  started_at: string | null;
  finished_at: string | null;
  progress?: {
    percentage?: number | null;
    done?: number | null;
    total?: number | null;
    message?: string | null;
  } | null;
  result?: Record<string, unknown> | null;
  error?: string | null;
  log?: string | null;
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
  build: BuildSummary | null;
  files: PatternFiles | null;
  index: IndexSummary | null;
  mirror: unknown | null;
  gaps: GapSummary | null;
}

export interface GapSummary {
  checked: string[];
  total: number;
  kinds: Record<string, number>;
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
  jobs?: Job[];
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
  complete: boolean;
  gapCount: number;
}

export interface Cell {
  text: string;
  mark: "good" | "warning" | "bad" | "none" | "new" | "progress";
  title?: string;
  log?: string;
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
  index: {
    files: number;
    at: string;
    state: string;
    byRepoprobe: boolean | null;
    analysed: number;
    matched: number;
    stale: number;
    unindexed: number;
    tooLong: number;
    digestMode: string;
  } | null;
  build: BuildSummary | null;
  checkRef: { repoId: string; unitPath: string; patternProfile: string };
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
  gapCount: number;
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
      let gapRows = 0;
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
            if (pattern.policy === "target" && gapCount(pattern) > 0) gapRows += 1;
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
        moved,
        complete: targetPatterns > 0 && gapRows === 0,
        gapCount: gapRows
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

export function repositoryForPath(status: Status, workspaceFile: string | undefined, file: string): { repo: RepoStatus; name: string } | undefined {
  const workspace = workspaceFile === undefined ? undefined : status.workspaces.find((item) =>
    normalizePathForComparison(item.file) === normalizePathForComparison(workspaceFile)
  );
  const folders = workspace?.folders ?? [];
  const needle = normalizePathForComparison(file);
  let best: { folder: WorkspaceFolder; repo: RepoStatus } | undefined;
  for (const folder of folders) {
    const root = normalizePathForComparison(folder.path);
    if (needle !== root && !needle.startsWith(`${root}\\`) && !needle.startsWith(`${root}/`)) continue;
    const repo = folder.repo === null ? undefined : status.repos.find((candidate) => candidate.id === folder.repo);
    if (repo && (!best || root.length > normalizePathForComparison(best.folder.path).length)) best = { folder, repo };
  }
  return best === undefined ? undefined : { repo: best.repo, name: best.folder.name || basename(best.repo.path) };
}

function elapsedSeconds(job: Job, now = Date.now()): number {
  const start = Date.parse(job.started_at ?? job.created_at);
  const end = job.finished_at === null ? now : Date.parse(job.finished_at);
  return Math.max(0, Math.floor((end - start) / 1000));
}

export function formatElapsed(seconds: number): string {
  const value = Math.max(0, Math.floor(seconds));
  const hours = Math.floor(value / 3600);
  const minutes = Math.floor((value % 3600) / 60);
  const rest = value % 60;
  return hours > 0
    ? `${hours}:${String(minutes).padStart(2, "0")}:${String(rest).padStart(2, "0")}`
    : `${minutes}:${String(rest).padStart(2, "0")}`;
}

export function jobProgress(job: Job, now = Date.now()): string {
  if (job.state === "queued") return "待ち";
  const percentage = job.progress?.percentage;
  return typeof percentage === "number" ? `${Math.max(0, Math.min(100, Math.round(percentage)))}%` : formatElapsed(elapsedSeconds(job, now));
}

export function jobCell(job: Job, now = Date.now()): Cell {
  return {
    text: `… ${jobProgress(job, now)}`,
    mark: "progress",
    title: job.progress?.message ?? undefined
  } as Cell;
}

export interface JobBandRow {
  id: string;
  repoName: string;
  unit: string;
  profile: string;
  kind: JobKind;
  state: JobState;
  result: string;
  progress: string;
  elapsed: string;
  detail: string;
  log: string | null;
}

export function jobBandRows(status: Status, jobs: Job[], now = Date.now()): JobBandRow[] {
  const repos = new Map(status.repos.map((repo) => [repo.id, basename(repo.path)]));
  return jobs.map((job) => {
    const warning = typeof job.result?.publish_error === "string" ? job.result.publish_error : null;
    const failed = job.state === "failed" ? job.error?.split(/\r?\n/, 1)[0] ?? "失敗" : job.error ?? "";
    const result = job.state === "succeeded" ? `✓${warning ? ` ${warning}` : ""}`
      : job.state === "failed" ? `✕ ${failed}`
        : job.state === "cancelled" ? "✕ 中止" : "…";
    return {
      id: job.id,
      repoName: repos.get(job.repo) ?? job.repo,
      unit: job.unit,
      profile: job.profile,
      kind: job.kind,
      state: job.state,
      result,
      progress: jobProgress(job, now),
      elapsed: formatElapsed(elapsedSeconds(job, now)),
      detail: warning ?? failed,
      log: typeof job.log === "string" ? job.log : null
    };
  });
}

export interface PatternQuickPickItem {
  label: string;
  description: string;
  repoId: string;
  unit: string;
  profile: string;
  active: boolean;
}

const GAP_KIND_NAMES: Record<string, string> = {
  db_missing: "DB が無い",
  index_stale: "古い",
  unindexed: "未索引",
  index_unsavable: "保存できない",
  index_old_database: "索引の後に DB が変わった",
  index_unreadable: "索引が読めない"
};

/** Non-zero gap kinds in a stable order, named for people (unknown kinds keep their id). */
export function gapKindText(gaps: GapSummary): string {
  return Object.entries(gaps.kinds)
    .filter(([, count]) => count > 0)
    .map(([kind, count]) => `${GAP_KIND_NAMES[kind] ?? kind} ${formatNumber(count)}`)
    .join("・");
}

function gapCount(pattern: PatternStatus): number {
  return pattern.gaps?.total
    ?? Object.values(pattern.gaps?.kinds ?? {}).reduce((sum, value) => sum + value, 0);
}

function analysedCount(pattern: PatternStatus): number | null {
  if (pattern.index?.analysed !== undefined) return pattern.index.analysed;
  if (!pattern.files) return null;
  return pattern.files.translation_units + (pattern.files.read ?? 0);
}

function matchRate(pattern: PatternStatus): number | null {
  const matched = pattern.index?.matched;
  const total = pattern.index?.analysed;
  if (!pattern.index || matched === undefined || total === undefined || total === 0) return null;
  return Math.max(0, Math.min(1, matched / total));
}

function fullyChecked(pattern: PatternStatus): boolean {
  const layers = ["mirror", "db", "files", "index", "read", "clangd"];
  return layers.every((layer) => pattern.gaps?.checked.includes(layer));
}

function matchRateText(pattern: PatternStatus): string | null {
  const rate = matchRate(pattern);
  if (rate === null) return null;
  return `${pattern.index?.digest_mode === "mtime" ? "≈" : ""}${(rate * 100).toFixed(1)}%`;
}

function uncheckedLayerText(pattern: PatternStatus): string {
  const names: Record<string, string> = {
    mirror: "写し",
    db: "DB",
    files: "ファイル",
    index: "索引",
    read: "読み",
    clangd: "clangd の DB"
  };
  return ["mirror", "db", "files", "index", "read", "clangd"]
    .filter((layer) => !pattern.gaps?.checked.includes(layer))
    .map((layer) => names[layer])
    .join("・");
}

function completenessDescription(pattern: PatternStatus): string {
  if (pattern.policy !== "target") return "";
  const gaps = gapCount(pattern);
  return gaps > 0 ? ` ✕ 漏れ ${formatNumber(gaps)}` : "";
}

function indexDescription(pattern: PatternStatus, complete = false): string {
  const base = pattern.index === null
    ? "- 索引 無し"
    : pattern.index.state === "stale" ? "! 索引 古い" : "✓ 索引 済";
  const rate = matchRateText(pattern);
  const suffix = rate === null ? base : `${base}・一致 ${rate}`;
  return complete ? `${suffix}${completenessDescription(pattern)}` : suffix;
}

export function patternQuickPickItems(status: Status, repoId: string, jobs: Job[] = []): PatternQuickPickItem[] {
  const repo = status.repos.find((item) => item.id === repoId);
  if (!repo) return [];
  const activeJobs = jobs.filter((job) => job.repo === repoId && (job.state === "queued" || job.state === "running"));
  const rows: PatternQuickPickItem[] = [];
  for (const unit of repo.units) {
    const sorted = [...unit.patterns].sort((left, right) =>
      left.configuration.localeCompare(right.configuration, "en", { sensitivity: "base" }) ||
      left.platform.localeCompare(right.platform, "en", { sensitivity: "base" })
    );
    for (const pattern of sorted) {
      if (pattern.policy === "hidden" || pattern.policy === "excluded") continue;
      const job = activeJobs.find((item) => item.unit === unit.path && item.profile === pattern.profile && item.kind === "index");
      const description = job ? `… 索引 ${jobProgress(job)}`
        : `${pattern.db === null ? "- DB 無し" : indexDescription(pattern)}${completenessDescription(pattern)}`;
      rows.push({
        label: `${pattern.active ? "▶ " : "  "}${basename(unit.path)}  ${pattern.profile}`,
        description,
        repoId,
        unit: unit.path,
        profile: pattern.profile,
        active: pattern.active
      });
    }
  }
  return rows;
}

export function statusBarText(status: Status, repoId: string, jobs: Job[] = [], repositoryName?: string): string {
  const repo = status.repos.find((item) => item.id === repoId);
  if (!repo) return "";
  const job = jobs.find((item) => item.repo === repoId && (item.state === "queued" || item.state === "running"));
  const name = repositoryName ?? basename(repo.path);
  if (job) {
    const kind = job.kind === "db" ? "DB" : job.kind === "build" ? "ビルド" : "索引";
    return `$(sync~spin) ${name}  ${kind} ${jobProgress(job)}`;
  }
  const active = repo.units.flatMap((unit) => unit.patterns.map((pattern) => ({ unit, pattern }))).find(({ pattern }) => pattern.active);
  if (!active) return `$(symbol-structure) ${name}  - 索引 無し`;
  const unit = basename(active.unit.path).replace(/\.slnx?$/i, "");
  return `$(symbol-structure) ${name}  ${unit} ${active.pattern.profile}  ${indexDescription(active.pattern, true)}`;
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
  const analysedCountValue = analysedCount(pattern);
  const filesTitle = pattern.index === null
    ? `翻訳単位 ${formatNumber(pattern.files?.translation_units ?? 0)}`
    : `翻訳単位 ${formatNumber(pattern.index.translation_units ?? pattern.files?.translation_units ?? 0)}・読まれるヘッダ ${formatNumber(pattern.index.headers ?? pattern.files?.read ?? 0)}・リポの中 ${formatNumber(pattern.index.inside ?? 0)}・登録したフォルダ ${formatNumber(pattern.index.registered ?? 0)}・そのほか ${formatNumber(pattern.index.other ?? 0)}`;
  const analysed: Cell = analysedCountValue === null || pattern.db === null
    ? { text: "-", mark: "none" }
    : {
        text: formatNumber(pattern.index?.analysed ?? pattern.files!.translation_units),
        mark: "none",
        title: `${filesTitle}・${outsideText(pattern.files)}`
      };
  const build: Cell = pattern.build === null
    ? { text: "-", mark: "none" }
    : pattern.build.state === "succeeded"
    ? {
        text: `✓ ${formatTime(pattern.build.at)}`,
        mark: "good",
        title: `成功・エラー 0・警告 ${formatNumber(pattern.build.warnings)}`,
        log: pattern.build.log
      }
    : {
        text: `✕ ${formatTime(pattern.build.at)}`,
        mark: "bad",
        title: `${pattern.build.error ? `${pattern.build.error}・` : ""}エラー ${formatNumber(pattern.build.errors)}・警告 ${formatNumber(pattern.build.warnings)}`,
        log: pattern.build.log
      };
  const index: Cell = pattern.index === null
    ? { text: "-", mark: "none" }
    : pattern.index.state === "stale"
      ? { text: "! 古い", mark: "warning" }
      : { text: `✓ 済 ${formatTime(pattern.index.at)}`, mark: "good" };
  const rateText = matchRateText(pattern);
  const rateCell: Cell = rateText === null
    ? { text: "-", mark: "none" }
    : {
        text: rateText,
        mark: matchRate(pattern) === 1 ? "good" : "warning",
        title: pattern.index?.digest_mode === "mtime"
          ? "索引の版が古く、中身でなく更新時刻で比べた"
          : undefined
      };
  const missing = gapCount(pattern);
  const staleCount = pattern.index?.stale ?? 0;
  const unindexedCount = pattern.index?.unindexed ?? 0;
  const driftCount = staleCount + unindexedCount;
  const drift: Cell = pattern.index === null
    ? { text: "-", mark: "none" }
    : {
        text: formatNumber(driftCount),
        mark: driftCount === 0 ? "good" : "warning",
        title: `古い ${formatNumber(staleCount)}・未索引 ${formatNumber(unindexedCount)}`
      };
  let complete: Cell;
  if (pattern.gaps === null || pattern.policy !== "target") {
    complete = { text: "", mark: "none" };
  } else if ((pattern.gaps.kinds.db_missing ?? 0) > 0) {
    complete = { text: "✕ 漏れ 1", mark: "bad", title: "DB が無い" };
  } else if (!pattern.gaps.checked.includes("index")) {
    complete = { text: "-", mark: "none" };
  } else if (missing > 0) {
    complete = {
      text: `✕ 漏れ ${formatNumber(missing)}`,
      mark: "bad",
      title: `${gapKindText(pattern.gaps)}\n確かめていない層: ${uncheckedLayerText(pattern)}`
    };
  } else if (fullyChecked(pattern)) {
    complete = { text: "✓ 万全", mark: "good" };
  } else {
    complete = {
      text: "- 一部だけ",
      mark: "none",
      title: `索引の層は漏れ 0。確かめていない層: ${uncheckedLayerText(pattern)}`
    };
  }
  return [
    { text: "repo", mark: "none" },
    { text: sameUnit ? "" : unit.path, mark: "none" },
    { text: sameConfiguration ? "" : pattern.configuration, mark: "none" },
    { text: pattern.platform, mark: "none" },
    policy,
    build,
    db,
    coverage,
    analysed,
    index,
    rateCell,
    drift,
    { text: "-", mark: "none" },
    { text: "-", mark: "none" },
    complete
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

export function managementModel(
  status: Status,
  workspaceFile: string,
  filters: ManagementFilters = { targetOnly: false, showHidden: false },
  jobs: Job[] = status.jobs ?? []
): ManagementModel {
  const workspace = status.workspaces.find((item) => normalizePathForComparison(item.file) === normalizePathForComparison(workspaceFile));
  if (!workspace) throw new Error(`workspace is not registered: ${workspaceFile}`);
  const repos = repoMap(status);
  const headings = workspace.folders.map((folder) => heading(folder, folder.repo === null ? undefined : repos.get(folder.repo)));
  const rows: ManagementRow[] = [];
  let targetCount = 0;
  let patternCount = 0;
  let hiddenCount = 0;
  let filteredTargetCount = 0;
  let gapCountTotal = 0;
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
        for (const [kind, column] of [["build", 5], ["db", 6], ["index", 9]] as const) {
          const job = jobs.find((item) => item.repo === repo.id && item.unit === unit.path &&
            item.profile === pattern.profile && item.kind === kind &&
            (item.state === "queued" || item.state === "running"));
          if (job) cells[column] = jobCell(job);
        }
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
            index: pattern.index === null ? null : {
              files: pattern.index.files,
              at: formatTime(pattern.index.at),
              state: pattern.index.state,
              analysed: pattern.index.analysed ?? 0,
              matched: pattern.index.matched ?? 0,
              stale: pattern.index.stale ?? 0,
              unindexed: pattern.index.unindexed ?? 0,
              tooLong: pattern.index.too_long ?? 0,
              digestMode: pattern.index.digest_mode ?? "xxh3",
              byRepoprobe: typeof (pattern.index as IndexSummary & { by_repoprobe?: boolean }).by_repoprobe === "boolean"
                ? (pattern.index as IndexSummary & { by_repoprobe: boolean }).by_repoprobe : null
            },
            build: pattern.build === null ? null : { ...pattern.build, at: formatTime(pattern.build.at) },
            checkRef: {
              repoId: repo.id,
              unitPath: unit.path,
              patternProfile: pattern.profile
            }
          }
        });
        if (effectiveTarget) filteredTargetCount += 1;
        if (effectiveTarget && gapCount(pattern) > 0) gapCountTotal += 1;
        previous = { unit, pattern };
      }
    }
  }
  return { workspace, headings, rows, targetCount, patternCount, hiddenCount, filteredTargetCount, gapCount: gapCountTotal };
}
