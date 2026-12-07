import { TextDecoder } from "node:util";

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
export type JobKind = "db" | "build" | "index" | "mirror";
export type PatternOperation = "switch" | JobKind | "rebuildIndex";

export interface Job {
  format_version: number;
  id: string;
  kind: JobKind;
  repo: string;
  repo_path?: string;
  unit: string;
  profile: string;
  state: JobState;
  rebuild?: boolean;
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
  /** The log a running database or build job's lazymsbuild is writing (repoprobe 0.3.4). */
  live_log?: string | null;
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
  unchecked_kinds?: string[];
}

export interface UnassignedSummary {
  total: number;
  not_in_any_project: number;
  excluded_everywhere: number;
  complete: boolean;
}

export interface MirrorSummary {
  needed: boolean;
  config: string | null;
  synced_at: string | null;
  files: number;
  mirrored: number;
  binary: number;
  undecided: number;
  skipped: number;
  failed: number;
  estimated: number;
  stale: number;
  not_listed: number;
  non_utf8: number;
}

export interface ClangdDatabaseSummary {
  state: "none" | "correct" | "entry" | "wrong" | "unknown";
  reason: string | null;
  workspace: string | null;
  file: string | null;
  expected: string | null;
  loaded: string | null;
  clangd: string | null;
  arguments: string[];
  config_errors: Array<{
    file: string;
    line: number;
    column: number;
    message: string;
  }>;
  checked_at: string | null;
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
  unassigned?: UnassignedSummary | null;
  skipped_units: Array<{ path: string; reason: string }>;
  units: UnitStatus[];
  mirror?: MirrorSummary | null;
  clangd?: ClangdDatabaseSummary | null;
  read_at?: string | null;
  /** The status shows the previous result: `job` (a job of it runs) or `reading` (read again in the background). */
  previous?: { reason: string; read_at: string | null } | null;
}

/**
 * The repositories whose previous result the status shows, by reason. With `jobs`, a repository
 * waiting for its job names the job (kind and pattern): "リポA（索引 Debug|x64）".
 */
export function previousRepos(status: Status, jobs?: Job[]): { job: string[]; reading: string[] } {
  const name = (repo: RepoStatus): string => repo.path.split(/[\\/]/).filter(Boolean).pop() ?? repo.id;
  const of = (reason: string): RepoStatus[] => status.repos.filter((repo) => repo.previous?.reason === reason);
  const withJob = (repo: RepoStatus): string => {
    const job = jobs?.find((item) => item.repo === repo.id && isActiveJob(item));
    return job ? `${name(repo)}（${jobKindName(job.kind, job.rebuild)}${job.profile ? ` ${job.profile}` : ""}）` : name(repo);
  };
  return { job: of("job").map(withJob), reading: of("reading").map(name) };
}

export interface WorkspaceFolder {
  name: string;
  path: string;
  repo: string | null;
}

export interface WorkspaceError {
  message: string;
  line: number;
  column: number;
  text: string;
}

export interface WorkspaceStatus {
  file: string;
  name: string;
  notes: string[];
  folders: WorkspaceFolder[];
  error?: WorkspaceError | null;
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
  notes: string[];
  error?: WorkspaceError | null;
}

export interface Cell {
  text: string;
  mark: "good" | "warning" | "bad" | "none" | "new" | "progress";
  title?: string;
  log?: string;
  /** A running job's cell: clicking it follows the job's log as it is written. */
  jobId?: string;
}

export interface ManagementRow {
  key: string;
  repoId: string;
  /** The repository's folder (the mirror's list shows paths under it shortly). */
  repoPath: string;
  isPattern: boolean;
  canMirror: boolean;
  unitPath: string;
  patternProfile: string;
  active: boolean;
  /** The row that shows the repository's mirror and clangd database cells. */
  representative: boolean;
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
  mirror: MirrorSummary | null;
  clangd: ClangdDatabaseSummary | null;
  unassigned?: UnassignedSummary;
  checkRef: { repoId: string; unitPath?: string; patternProfile?: string };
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
            if (pattern.policy === "target" && patternCompleteness(pattern).mark === "bad") gapRows += 1;
          }
        }
        if (repo.unassigned !== null && repo.unassigned !== undefined && unassignedCompleteness(repo.unassigned).mark === "bad") gapRows += 1;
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
        gapCount: gapRows,
        notes: [...(workspace.notes ?? [])],
        error: workspace.error ?? null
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

export function isActiveJob(job: Job): boolean {
  return job.state === "queued" || job.state === "running";
}

export function jobKindName(kind: JobKind, rebuild = false): string {
  return kind === "db" ? "DB" : kind === "build" ? "ビルド" : kind === "mirror" ? "写し" : rebuild ? "索引（全部）" : "索引";
}

export function jobCell(job: Job, now = Date.now()): Cell {
  return {
    text: `… ${jobProgress(job, now)}`,
    mark: "progress",
    title: job.progress?.message ?? undefined,
    jobId: job.id
  } as Cell;
}

export interface JobBandRow {
  id: string;
  repoId: string;
  repoName: string;
  unit: string;
  /** The unit's file name (the full path is `unit`). */
  unitName: string;
  profile: string;
  /** The management row of the job's pattern (none for a repository's mirror job). */
  rowKey: string | null;
  /** 0–100 when the job reports it. */
  percentage: number | null;
  /** The running job's latest progress line (clangd's or lazymsbuild's). */
  message: string;
  /** A log to follow: the job's own, or the one its lazymsbuild is writing. */
  hasLog: boolean;
  kind: JobKind;
  kindName: string;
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
    const percentage = job.progress?.percentage;
    return {
      id: job.id,
      repoId: job.repo,
      repoName: repos.get(job.repo) ?? job.repo,
      unit: job.unit,
      unitName: job.unit ? basename(job.unit) : "",
      profile: job.profile,
      rowKey: job.kind === "mirror" || !job.unit || !job.profile ? null : patternKey(job.repo, job.unit, job.profile),
      percentage: typeof percentage === "number" ? Math.max(0, Math.min(100, Math.round(percentage))) : null,
      message: isActiveJob(job) ? job.progress?.message ?? "" : "",
      hasLog: Boolean(job.live_log || job.log),
      kind: job.kind,
      kindName: jobKindName(job.kind, job.rebuild),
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

export const CHECK_LAYERS = ["mirror", "db", "files", "index", "read", "clangd"] as const;
const LAYER_NAMES: Record<string, string> = {
  mirror: "写し",
  db: "DB",
  files: "ファイル",
  index: "索引",
  read: "読み",
  clangd: "clangd の DB"
};

interface GapKindDefinition {
  kind: string;
  layer: string;
  name: string;
  action: string;
}

const GAP_KINDS: GapKindDefinition[] = [
  { kind: "mirror_missing", layer: "mirror", name: "写していない", action: "写し直す。保留は上書き表で読み方を決める・失敗は理由を見る" },
  { kind: "mirror_stale", layer: "mirror", name: "写しが古い", action: "写し直す" },
  { kind: "reading_estimated", layer: "mirror", name: "読み方が推定", action: "2 つの読み方を見比べて上書き表で決める" },
  { kind: "build_reading_mismatch", layer: "mirror", name: "ビルドと読み方が違う", action: "ソースは変えない。理由を書いてファイルごとに外せる" },
  { kind: "db_missing", layer: "db", name: "DB が無い", action: "DB を作る" },
  { kind: "db_stale", layer: "db", name: "DB が古い", action: "DB を作り直す" },
  { kind: "coverage_short", layer: "db", name: "網羅が欠ける", action: "DB を作り直す（直らなければプロジェクトを見る）" },
  { kind: "unbuildable_project", layer: "db", name: "DB を作れないプロジェクト", action: "Makefile 型。MSBuild から引数を取れない" },
  { kind: "missing_generated", layer: "db", name: "まだ無い生成物", action: "ビルドすると作られる（自動ではビルドしない）" },
  { kind: "db_build_drift", layer: "db", name: "DB とビルドのずれ", action: "ビルドし直す（DB の項目をビルドの引数で書き直す）" },
  { kind: "outside_workspace", layer: "files", name: "ワークスペースの外", action: "ワークスペースに足すか、中を確かめる" },
  { kind: "index_stale", layer: "index", name: "索引が古い", action: "索引を更新" },
  { kind: "unindexed", layer: "index", name: "未索引", action: "索引を更新" },
  { kind: "index_unsavable", layer: "index", name: "索引を保存できない", action: "名前が長すぎる（答えは正しい）" },
  { kind: "index_old_database", layer: "index", name: "索引の後に DB が変わった", action: "索引を更新" },
  { kind: "index_old_clangd", layer: "index", name: "索引を作った clangd が古い", action: "索引を作り直す" },
  { kind: "index_unreadable", layer: "index", name: "索引が読めない", action: "索引を作り直す" },
  { kind: "clangd_path_missing", layer: "clangd", name: "clangd が無い", action: "prepare で存在しない clangd.path を消し、vscode-clangd の既定を使う" },
  { kind: "entry_missing", layer: "clangd", name: "clangd の入口が無い", action: "repoprobe install --only bin で安定の置き場を直す" },
  { kind: "clangd_wrong_database", layer: "clangd", name: "clangd の DB が違う", action: "prepare で窓とユーザーの clangd の設定を直す（`--compile-commands-dir` を上書き・UTF-8 でないリポは mixenc の入口）" },
  { kind: "include_not_found", layer: "read", name: "include が見つからない", action: "生成物ならビルド・ほかはパスを確かめる" },
  { kind: "clang_unreadable", layer: "read", name: "clang が読めない書き方", action: "clang では読めない（C++/CLI・#import）" },
  { kind: "parse_errors", layer: "read", name: "そのほかの解析のエラー", action: "深い確かめで見る" }
];
const GAP_KIND_BY_ID = new Map(GAP_KINDS.map((item) => [item.kind, item]));

export function gapKindDefinitions(): GapKindDefinition[] {
  return GAP_KINDS.map((item) => ({ ...item }));
}

export function gapKindName(kind: string): string {
  return GAP_KIND_BY_ID.get(kind)?.name ?? kind;
}

export function gapReasonName(kind: string, reason: string): string {
  const names: Record<string, Record<string, string>> = {
    mirror_missing: {
      no_mirror: "まだ写していない",
      undecided: "保留（読み方が決まらない）",
      failed: "失敗",
      skipped: "外した（上書き表）",
      not_listed: "写す物に無い（git が無視する生成物・リポの外）"
    },
    mirror_stale: { source_newer: "原本が写しより新しい", not_in_sync: "原本が写しより新しい" },
    include_not_found: { not_found: "ファイルが無い", unreadable: "読めない", not_utf8: "パスが UTF-8 でない（写しで直る）" },
    missing_generated: { include: "include", import: "#import", translation_unit: "翻訳単位" },
    clang_unreadable: { clr: "C++/CLI（/clr）", import: "#import" },
    index_stale: { changed: "中身が変わった", missing: "消えた", unreadable: "読めない" }
  };
  return names[kind]?.[reason] ?? reason;
}

function orderedGapKinds(kinds: Record<string, number>): string[] {
  const known = GAP_KINDS.map((item) => item.kind).filter((kind) => kind in kinds);
  const unknown = Object.keys(kinds).filter((kind) => !GAP_KIND_BY_ID.has(kind)).sort();
  return [...known, ...unknown];
}

/** Non-zero gap kinds in a stable order, named for people (unknown kinds keep their id). */
export function gapKindText(gaps: GapSummary): string {
  return orderedGapKinds(gaps.kinds)
    .filter((kind) => (gaps.kinds[kind] ?? 0) > 0)
    .map((kind) => `${gapKindName(kind)} ${formatNumber(gaps.kinds[kind]!)}`)
    .join("・");
}

function gapTotal(gaps: GapSummary): number {
  return gaps.total ?? Object.values(gaps.kinds).reduce((sum, value) => sum + value, 0);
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
  return CHECK_LAYERS.every((layer) => pattern.gaps?.checked.includes(layer));
}

function matchRateText(pattern: PatternStatus): string | null {
  const rate = matchRate(pattern);
  if (rate === null) return null;
  return `${pattern.index?.digest_mode === "mtime" ? "≈" : ""}${(rate * 100).toFixed(1)}%`;
}

export function uncheckedText(gaps: GapSummary): string {
  return [
    ...CHECK_LAYERS.filter((layer) => !gaps.checked.includes(layer)).map((layer) => LAYER_NAMES[layer]),
    ...(gaps.unchecked_kinds ?? []).map(gapKindName)
  ].join("・");
}

export function patternCompleteness(pattern: PatternStatus): Cell {
  const gaps = pattern.gaps;
  if (gaps === null || pattern.policy !== "target") return { text: "", mark: "none" };
  const total = gapTotal(gaps);
  if ((gaps.kinds.db_missing ?? 0) > 0) {
    return { text: "✕ 漏れ 1", mark: "bad", title: "DB が無い" };
  }
  if (!gaps.checked.includes("index")) {
    const short = total > 0 ? `\n短い確かめで見つけたもの: ${gapKindText(gaps)}` : "";
    return { text: "-", mark: "none", title: `索引が無い（使う時に作る）${short}` };
  }
  const unchecked = uncheckedText(gaps);
  if (total > 0) {
    return {
      text: `✕ 漏れ ${formatNumber(total)}`,
      mark: "bad",
      title: `${gapKindText(gaps)}${unchecked ? `\n確かめていない: ${unchecked}` : ""}`
    };
  }
  if (fullyChecked(pattern) && (gaps.unchecked_kinds?.length ?? 0) === 0) {
    return { text: "✓ 万全", mark: "good" };
  }
  return {
    text: "- 一部だけ",
    mark: "none",
    title: `確かめた層は漏れ 0。確かめていない: ${unchecked}`
  };
}

function completenessDescription(pattern: PatternStatus): string {
  const complete = patternCompleteness(pattern);
  return complete.mark === "bad" ? ` ${complete.text}` : "";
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
      const description = job ? `… ${jobKindName(job.kind, job.rebuild)} ${jobProgress(job)}`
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
  const repoJobs = jobs.filter((item) => item.repo === repoId && isActiveJob(item));
  // The running job first: its pattern is the one being worked on.
  const job = repoJobs.find((item) => item.state === "running") ?? repoJobs[0];
  const name = repositoryName ?? basename(repo.path);
  if (job) {
    const more = repoJobs.length > 1 ? `  +${repoJobs.length - 1}` : "";
    return `$(sync~spin) ${name}  ${jobKindName(job.kind, job.rebuild)}${job.profile ? ` ${job.profile}` : ""} ${jobProgress(job)}${more}`;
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

function mirrorCell(repo: RepoStatus, representative: boolean): Cell {
  if (!representative) return { text: "", mark: "none" };
  const mirror = repo.mirror;
  if (!mirror) return { text: "? 未確認", mark: "warning", title: "status に写しの結果がありません" };
  if (!mirror.needed) {
    return { text: "要らない", mark: "none", title: "UTF-8 だけのリポ" };
  }
  if (!mirror.synced_at) {
    return {
      text: "✕ 写していない",
      mark: "bad",
      title: `写した ${formatNumber(mirror.mirrored)}/${formatNumber(mirror.files)}・バイナリ ${formatNumber(mirror.binary)}・外した ${formatNumber(mirror.skipped)}`
    };
  }
  const problems: string[] = [];
  if (mirror.failed > 0) problems.push(`失敗 ${formatNumber(mirror.failed)}`);
  if (mirror.undecided > 0) problems.push(`保留 ${formatNumber(mirror.undecided)}`);
  if (mirror.estimated > 0) problems.push(`推定 ${formatNumber(mirror.estimated)}`);
  if (mirror.stale > 0) problems.push(`古い ${formatNumber(mirror.stale)}`);
  if (mirror.not_listed > 0) problems.push(`写す物に無い ${formatNumber(mirror.not_listed)}`);
  if (problems.length > 0) {
    return {
      text: `${mirror.failed > 0 ? "✕" : "!"} ${problems.join("・! ")}`,
      mark: mirror.failed > 0 ? "bad" : "warning",
      title: `写した ${formatNumber(mirror.mirrored)}/${formatNumber(mirror.files)}・バイナリ ${formatNumber(mirror.binary)}・外した ${formatNumber(mirror.skipped)}`
    };
  }
  return {
    text: `✓ ${formatTime(mirror.synced_at)}`,
    mark: "good",
    title: `写した ${formatNumber(mirror.mirrored)}/${formatNumber(mirror.files)}・バイナリ ${formatNumber(mirror.binary)}・外した ${formatNumber(mirror.skipped)}`
  };
}

function clangdDatabaseCell(repo: RepoStatus, representative: boolean): Cell {
  if (!representative) return { text: "", mark: "none" };
  const clangd = repo.clangd;
  if (!clangd) return { text: "? 未確認", mark: "warning", title: "status に clangd の DB 結果がありません" };
  const title = [
    clangd.reason,
    clangd.expected ? `期待: ${clangd.expected}` : null,
    clangd.loaded ? `読込: ${clangd.loaded}` : null,
    clangd.checked_at ? formatTime(clangd.checked_at) : null
  ].filter((value): value is string => Boolean(value)).join("・");
  switch (clangd.state) {
    case "correct":
      return { text: "✓ 正しい・0", mark: "good", title: title || "clangd の DB の問題 0 件" };
    case "entry":
      return { text: "✓ 入口・0", mark: "good", title: title || "mixenc の写し DB・問題 0 件" };
    case "wrong":
      return {
        text: clangd.reason === "clangd_path_missing" ? "✕ clangd が無い" :
          clangd.reason === "entry_missing" ? "✕ 入口なし" :
          clangd.reason === "not_entry" ? "✕ 入口でない" :
          clangd.reason === "no_database" ? "✕ DB なし" :
          clangd.reason === "other_database" ? "✕ 別の DB" :
          clangd.reason === "no_mirror" ? "✕ 写しなし" : "✕ 違う",
        mark: "bad",
        title
      };
    case "unknown":
      return { text: "? 不明", mark: "warning", title: title || "clangd の判定に失敗しました" };
    case "none":
      return { text: "", mark: "none" };
  }
}

function patternCells(repo: RepoStatus, pattern: PatternStatus, unit: UnitStatus, representative: boolean, previous?: { unit: UnitStatus; pattern: PatternStatus }): Cell[] {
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
      : pattern.db.entries === 0
        ? { text: `✕ 空 ${formatTime(pattern.db.at)}`, mark: "bad", title: "項目が 0（DB を作り直す）" }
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
  const complete = patternCompleteness(pattern);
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
    mirrorCell(repo, representative),
    clangdDatabaseCell(repo, representative),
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
  let text = repo.error !== null
    ? `${name}: ${repo.error}`
    : isDocuments
      ? `${name}  ファイル ${formatNumber(repo.files.all)}（テキスト ${formatNumber(repo.files.cpp + repo.files.other_text)}・バイナリ ${formatNumber(repo.files.binary)}）`
      : `${name}  ファイル ${formatNumber(repo.files.all)}（C/C++ ${formatNumber(repo.files.cpp)}・ほかのテキスト ${formatNumber(repo.files.other_text)}・バイナリ ${formatNumber(repo.files.binary)}）・解析する翻訳単位 ${formatNumber(repo.analysed_translation_units)}・DB に無い C/C++ のソース ${formatNumber(repo.cpp_sources_not_in_any_target_database)}・リポの外のフォルダ ${outsideTextPart}`;
  if (repo.unassigned && repo.error === null && !isDocuments) {
    text += `・どこにも無い ${formatNumber(repo.unassigned.total)}${repo.unassigned.complete ? "" : "（一部）"}`;
  }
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
    const visiblePatterns = repo.units.flatMap((unit) =>
      [...unit.patterns].sort((left, right) =>
        left.configuration.localeCompare(right.configuration, "en", { sensitivity: "base" }) ||
        left.platform.localeCompare(right.platform, "en", { sensitivity: "base" })
      )
        .filter((pattern) => !(
          (filters.targetOnly && pattern.policy !== "target") ||
          (pattern.policy === "hidden" && !filters.showHidden)
        ))
        .map((pattern) => ({ unit, pattern }))
    );
    const representative = visiblePatterns.find(({ pattern }) => pattern.active) ?? visiblePatterns[0];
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
        const isRepresentative = representative?.unit === unit && representative.pattern === pattern;
        const cells = patternCells(repo, pattern, unit, isRepresentative, previous);
        cells[0] = { text: previous === undefined ? folder.name || basename(folder.path) : "", mark: "none" };
        rows.push({
          key: patternKey(repo.id, unit.path, pattern.profile),
          repoId: repo.id,
          repoPath: repo.path,
          isPattern: true,
          canMirror: repo.mirror?.needed === true,
          unitPath: unit.path,
          patternProfile: pattern.profile,
          active: pattern.active,
          representative: isRepresentative,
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
            mirror: repo.mirror ?? null,
            clangd: repo.clangd ?? null,
            checkRef: {
              repoId: repo.id,
              unitPath: unit.path,
              patternProfile: pattern.profile
            }
          }
        });
        if (effectiveTarget) filteredTargetCount += 1;
        if (effectiveTarget && patternCompleteness(pattern).mark === "bad") gapCountTotal += 1;
        previous = { unit, pattern };
      }
    }
    if (repo.unassigned && (repo.unassigned.total > 0 || !repo.unassigned.complete)) {
      const complete = unassignedCompleteness(repo.unassigned);
      const cells = Array.from({ length: 15 }, (): Cell => ({ text: "", mark: "none" }));
      cells[0] = { text: previous === undefined ? folder.name || basename(folder.path) : "", mark: "none" };
      cells[1] = { text: "（どこにも無い）", mark: "none" };
      cells[14] = complete;
      rows.push({
        key: `${repo.id}\0unassigned`,
        repoId: repo.id,
        repoPath: repo.path,
        isPattern: false,
        canMirror: repo.mirror?.needed === true,
        unitPath: "",
        patternProfile: "",
        active: false,
        representative: false,
        policy: "target",
        new: false,
        cells,
        detail: {
          unit: "（どこにも無い）",
          profile: "",
          unassigned: repo.unassigned,
          databasePath: null,
          entries: null,
          coverage: null,
          staleProjects: null,
          outsideFolders: [],
          index: null,
          build: null,
          mirror: repo.mirror ?? null,
          clangd: repo.clangd ?? null,
          checkRef: { repoId: repo.id }
        }
      });
      if (complete.mark === "bad") gapCountTotal += 1;
    }
  }
  for (const [key, entry] of Object.entries(jobOverlay(rows, jobs))) {
    const row = rows.find((item) => item.key === key)!;
    for (const [column, cell] of Object.entries(entry.cells)) row.cells[Number(column)] = cell;
  }
  return { workspace, headings, rows, targetCount, patternCount, hiddenCount, filteredTargetCount, gapCount: gapCountTotal };
}

export function patternKey(repoId: string, unit: string, profile: string): string {
  return `${repoId}\0${unit}\0${profile}`;
}

/** What running jobs change in a management row: cells by column, and which kinds run on it. */
export interface JobOverlayEntry {
  cells: Record<number, Cell>;
  kinds: JobKind[];
  /** A job of the row is running (not only queued). */
  running: boolean;
}

export type JobOverlay = Record<string, JobOverlayEntry>;

const JOB_COLUMNS: Record<Exclude<JobKind, "mirror">, number> = { build: 5, db: 6, index: 9 };
const MIRROR_COLUMN = 12;

/**
 * The cells the queued and running jobs show over a management model, by row key: build, database
 * and index on the job's pattern row, the mirror on the repository's representative row. The screen
 * keeps the model and applies this on every jobs poll, so a poll redraws only these cells.
 */
export function jobOverlay(rows: ManagementRow[], jobs: Job[], now = Date.now()): JobOverlay {
  const overlay: JobOverlay = {};
  const active = jobs.filter(isActiveJob);
  if (active.length === 0) return overlay;
  const byPattern = new Map<string, Job[]>();
  const mirrorByRepo = new Map<string, Job>();
  for (const job of active) {
    if (job.kind === "mirror") {
      if (!mirrorByRepo.has(job.repo)) mirrorByRepo.set(job.repo, job);
      continue;
    }
    const key = patternKey(job.repo, job.unit, job.profile);
    const list = byPattern.get(key);
    if (list) list.push(job);
    else byPattern.set(key, [job]);
  }
  for (const row of rows) {
    if (!row.isPattern) continue;
    const entry: JobOverlayEntry = { cells: {}, kinds: [], running: false };
    for (const job of byPattern.get(row.key) ?? []) {
      const column = JOB_COLUMNS[job.kind as Exclude<JobKind, "mirror">];
      if (entry.cells[column] === undefined) entry.cells[column] = jobCell(job, now);
      entry.kinds.push(job.kind);
      entry.running ||= job.state === "running";
    }
    const mirrorJob = row.representative ? mirrorByRepo.get(row.repoId) : undefined;
    if (mirrorJob) {
      entry.cells[MIRROR_COLUMN] = {
        text: mirrorJob.state === "queued" ? "… 待ち" : "… 写し中",
        mark: "progress",
        title: mirrorJob.progress?.message ?? undefined,
        jobId: mirrorJob.id
      };
      entry.kinds.push("mirror");
      entry.running ||= mirrorJob.state === "running";
    }
    if (entry.kinds.length > 0) overlay[row.key] = entry;
  }
  return overlay;
}

/**
 * Marks `unit`'s `profile` as the repository's active pattern (▶) in `status`, as a switch does:
 * the screen shows a switch at once instead of after the next status (which may take long).
 */
export function setActivePattern(status: Status, repoId: string, unit: string, profile: string): boolean {
  const repo = status.repos.find((item) => item.id === repoId);
  if (!repo) return false;
  let found = false;
  for (const candidate of repo.units) {
    for (const pattern of candidate.patterns) {
      pattern.active = candidate.path === unit && pattern.profile === profile;
      found ||= pattern.active;
    }
  }
  return found;
}

export function unassignedCompleteness(unassigned: UnassignedSummary): Cell {
  if (unassigned.total > 0) {
    const suffix = unassigned.complete ? "" : "・一部";
    const partial = unassigned.complete ? "" : "\n読めなかったビルドの単位がある";
    return {
      text: `✕ 漏れ ${formatNumber(unassigned.total)}${suffix}`,
      mark: "bad",
      title: `どのプロジェクトにも無い ${formatNumber(unassigned.not_in_any_project)}・全部の構成でビルドから外した ${formatNumber(unassigned.excluded_everywhere)}${partial}`
    };
  }
  return { text: "! 一部", mark: "warning", title: "読めなかったビルドの単位がある" };
}

export function displayCheckName(name: string, reason?: string): string {
  if (reason !== "not_utf8") return name;
  const bytes: number[] = [];
  let cursor = 0;
  const expression = /\\x([0-9a-fA-F]{2})/g;
  for (const match of name.matchAll(expression)) {
    if (match.index !== cursor) return name;
    bytes.push(Number.parseInt(match[1]!, 16));
    cursor += match[0].length;
  }
  if (bytes.length === 0 || cursor !== name.length) return name;
  try {
    return `${new TextDecoder("shift_jis", { fatal: true }).decode(Uint8Array.from(bytes))}（パスが UTF-8 でない・CP932 として読んだ・写しで直る）`;
  } catch {
    return name;
  }
}
