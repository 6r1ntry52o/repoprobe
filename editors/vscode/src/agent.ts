import { existsSync, lstatSync, mkdirSync, readlinkSync, realpathSync, rmdirSync, symlinkSync, unlinkSync } from "node:fs";
import { execFileSync } from "node:child_process";
import { dirname, join, resolve } from "node:path";

// What AI agents get from the extension: the inputs of its language model tools, the arguments
// they become, and short texts of repoprobe's JSON (an agent reads a summary, not the ledger).

export interface PrepareInput {
  workspaceFile?: string;
  repository?: string;
  allPatterns?: boolean;
  build?: "auto" | "always" | "never";
}

export interface CheckInput {
  repository: string;
  unit?: string;
  profile?: string;
}

export function repairArgs(workspaceFile: string, dryRun: boolean): string[] {
  const workspace = workspaceFile.trim();
  if (!workspace) throw new Error("workspace is required");
  const args = ["repair", "--workspace", workspace];
  if (dryRun) args.push("--dry-run");
  args.push("--json");
  return args;
}

export function installArgs(parts: string[]): string[] {
  const args = ["install"];
  if (parts.length > 0) args.push("--only", parts.join(","));
  args.push("--json");
  return args;
}

export interface PrepareStep {
  step: string;
  state: string;
  seconds: number;
  detail?: string;
}

export interface PrepareRepo {
  id: string;
  name: string;
  path: string;
  unit: string;
  profile: string;
  chosen: string;
  other_patterns: string[];
  steps: PrepareStep[];
  db_entries: number;
  coverage: [number, number] | null;
  index: string | null;
  index_files: number | null;
  mirror: { needed: boolean; files: number; mirrored: number; failed: number; undecided: number; estimated: number; stale: number } | null;
  clangd: string | null;
  clangd_reason: string | null;
  gaps_total: number;
  gaps: Record<string, number>;
  unchecked: string[];
  ready: boolean;
  complete: boolean;
  next: string[];
}

export interface PrepareReport {
  ready: boolean;
  dry_run: boolean;
  workspace: string | null;
  tools: { repoprobe: string; lazymsbuild: string; mixenc: string; clangd: { path: string; version: string } | null };
  repos: PrepareRepo[];
  skipped: Array<{ name: string; path: string; reason: string }>;
  settings: Array<{ file: string; backup: string | null; changes: string[] }>;
  restart_clangd: boolean;
  next: string[];
}

export function prepareArgs(input: PrepareInput, workspaceFile: string | undefined, dryRun: boolean): string[] {
  const workspace = input.workspaceFile?.trim() || workspaceFile;
  if (!workspace && !input.repository) {
    throw new Error(
      "No .code-workspace is open. Open the repositories as a VS Code workspace (File > Save Workspace As...) and try again, or name a registered repository."
    );
  }
  const args = ["prepare"];
  if (input.repository?.trim()) args.push(input.repository.trim());
  if (workspace) args.push("--workspace", workspace);
  if (input.allPatterns) args.push("--all-patterns");
  if (input.build && input.build !== "auto") args.push("--build", input.build);
  if (dryRun) args.push("--dry-run");
  args.push("--json");
  return args;
}

export function checkArgs(input: CheckInput): string[] {
  if (!input.repository?.trim()) throw new Error("repository is required");
  const args = ["check", input.repository.trim()];
  if (input.unit?.trim() || input.profile?.trim()) {
    if (!input.unit?.trim() || !input.profile?.trim()) throw new Error("unit and profile go together");
    args.push(input.unit.trim(), input.profile.trim());
  }
  args.push("--json");
  return args;
}

/** The report as an agent reads it: one block per repository, then what is left to do. */
export function reportText(report: PrepareReport): string {
  const lines: string[] = [];
  lines.push(report.dry_run
    ? "repoprobe state (nothing was run):"
    : report.ready
      ? "repoprobe prepare: READY - every prepared repository can be analysed with clangd."
      : "repoprobe prepare: NOT READY - see the next actions.");
  if (report.workspace) lines.push(`workspace: ${report.workspace}`);
  lines.push(`clangd: ${report.tools.clangd ? `${report.tools.clangd.version} (${report.tools.clangd.path})` : "NOT FOUND"}`);
  for (const repo of report.repos) {
    lines.push("");
    lines.push(`[${repo.ready ? "ready" : "not ready"}] ${repo.name} (${repo.id}) ${repo.path}`);
    lines.push(`  pattern: ${repo.unit} ${repo.profile} (${repo.chosen})${repo.other_patterns.length ? `; other target patterns: ${repo.other_patterns.length}` : ""}`);
    for (const step of repo.steps) {
      lines.push(`  step ${step.step}: ${step.state} ${step.seconds}s${step.detail ? ` - ${step.detail}` : ""}`);
    }
    const coverage = repo.coverage ? ` (coverage ${repo.coverage[0]}/${repo.coverage[1]})` : "";
    lines.push(`  database: ${repo.db_entries} entries${coverage}; index: ${repo.index ?? "none"}${repo.index_files === null ? "" : `, ${repo.index_files} files`}`);
    if (repo.mirror?.needed) {
      const mirror = repo.mirror;
      lines.push(`  mirror: ${mirror.mirrored}/${mirror.files} mirrored, failed ${mirror.failed}, undecided ${mirror.undecided}, estimated ${mirror.estimated}, stale ${mirror.stale}`);
    }
    lines.push(`  clangd reads the right database: ${repo.clangd ?? "unknown"}${repo.clangd_reason ? ` (${repo.clangd_reason})` : ""}`);
    const gaps = Object.entries(repo.gaps).map(([kind, count]) => `${kind} ${count}`);
    lines.push(`  gaps: ${repo.gaps_total}${gaps.length ? ` - ${gaps.join(", ")}` : ""}${repo.unchecked.length ? `; not checked: ${repo.unchecked.join(", ")}` : ""}`);
    for (const next of repo.next) lines.push(`  next: ${next}`);
  }
  for (const skipped of report.skipped) lines.push(`skipped ${skipped.name}: ${skipped.reason}`);
  for (const change of report.settings) {
    lines.push(`settings changed: ${change.file}${change.backup ? ` (copy of the old file: ${change.backup})` : ""}`);
    for (const line of change.changes) lines.push(`  ${line}`);
  }
  for (const next of report.next) lines.push(`next: ${next}`);
  return lines.join("\n");
}

interface CheckJson {
  repo: string;
  unit?: string;
  profile?: string;
  gaps?: { total: number; kinds?: Record<string, number>; checked?: string[]; unchecked_kinds?: string[] };
  files?: Record<string, unknown>;
  unassigned?: { total: number; not_in_any_project: string[]; excluded_everywhere: string[] };
  patterns?: Array<{ unit: string; profile: string; total: number }>;
}

function fileName(item: unknown): string {
  if (typeof item === "string") return item;
  if (item && typeof item === "object") {
    const value = item as Record<string, unknown>;
    const name = value.path ?? value.name;
    const reason = value.reason;
    if (typeof name === "string") return typeof reason === "string" && reason ? `${name} (${reason})` : name;
  }
  return JSON.stringify(item);
}

/** A check's gaps with at most `limit` files per kind. */
export function checkText(check: CheckJson, limit = 20): string {
  const lines: string[] = [];
  if (check.unassigned) {
    lines.push(`repository ${check.repo}: sources in no pattern ${check.unassigned.total}`);
    for (const pattern of check.patterns ?? []) lines.push(`  ${pattern.unit} ${pattern.profile}: gaps ${pattern.total}`);
    for (const path of check.unassigned.not_in_any_project.slice(0, limit)) lines.push(`  not in any project: ${path}`);
    for (const path of check.unassigned.excluded_everywhere.slice(0, limit)) lines.push(`  excluded everywhere: ${path}`);
    return lines.join("\n");
  }
  lines.push(`${check.repo} ${check.unit ?? ""} ${check.profile ?? ""}: gaps ${check.gaps?.total ?? 0}; checked ${(check.gaps?.checked ?? []).join(", ") || "-"}`);
  if (check.gaps?.unchecked_kinds?.length) lines.push(`not checked: ${check.gaps.unchecked_kinds.join(", ")}`);
  for (const [kind, count] of Object.entries(check.gaps?.kinds ?? {})) {
    if (!count) continue;
    lines.push(`${kind}: ${count}`);
    const files = check.files?.[kind];
    if (Array.isArray(files)) {
      for (const item of files.slice(0, limit)) lines.push(`  ${fileName(item)}`);
      if (files.length > limit) lines.push(`  ... ${files.length - limit} more`);
    }
  }
  return lines.join("\n");
}

/**
 * Keeps `<home>\bin` a junction to the bundled `bin` folder, so that agents, Copilot CLI and
 * clangd settings can name the tools by a path that stays when the extension is updated.
 * A real folder there is never replaced. Returns the folder to use.
 */
export function ensureStableBin(home: string, bundledBin: string): string {
  const link = join(home, "bin");
  try {
    let stat;
    try {
      stat = lstatSync(link);
    } catch {
      stat = undefined;
    }
    if (stat) {
      try {
        if (realpathSync(link).toLowerCase() === realpathSync(bundledBin).toLowerCase()) return link;
      } catch {
        // A broken junction must not prevent replacing it with the current extension's bin.
      }
      if (!stat.isSymbolicLink()) return bundledBin;
      const target = join(link, "repoprobe.exe");
      const targetMixenc = join(link, "mixenc.exe");
      if (existsSync(target) && existsSync(targetMixenc)) {
        const current = executableVersion(join(bundledBin, "repoprobe.exe"));
        const installed = executableVersion(target);
        if (current && installed && compareVersions(current, installed) < 0) return link;
      }
      try {
        unlinkSync(link);
      } catch {
        rmdirSync(link);
      }

      function executableVersion(path: string): number[] | undefined {
        try {
          return String(execFileSync(path, ["--version"], { timeout: 3_000, windowsHide: true }))
            .match(/\d+/g)?.slice(0, 3).map(Number);
        } catch {
          return undefined;
        }
      }

      function compareVersions(left: number[], right: number[]): number {
        for (let index = 0; index < 3; index++) {
          const difference = (left[index] ?? 0) - (right[index] ?? 0);
          if (difference !== 0) return difference;
        }
        return 0;
      }
    }
    mkdirSync(dirname(link), { recursive: true });
    symlinkSync(resolve(bundledBin), link, "junction");
    return resolve(readlinkSync(link)).toLowerCase() === resolve(bundledBin).toLowerCase() || existsSync(join(link, "repoprobe.exe"))
      ? link
      : bundledBin;
  } catch {
    return bundledBin;
  }
}

export function repoprobeHome(environment: NodeJS.ProcessEnv = process.env): string | undefined {
  if (environment.REPOPROBE_HOME) return environment.REPOPROBE_HOME;
  if (environment.LOCALAPPDATA) return join(environment.LOCALAPPDATA, "repoprobe");
  return undefined;
}
