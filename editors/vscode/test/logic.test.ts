import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import { join } from "node:path";
import test from "node:test";
import {
  currentRepoRows,
  jobBandRows,
  jobCell,
  japaneseOrphanReason,
  formatSize,
  formatTime,
  managementModel,
  patternQuickPickItems,
  parseStatus,
  repositoryForPath,
  statusBarText,
  workspaceList
} from "../src/logic";

const fixturePath = join(process.cwd(), "test", "fixtures", "status.json");
const status = parseStatus(readFileSync(fixturePath, "utf8"));

test("workspace rows aggregate policies and mark the current workspace", () => {
  const rows = workspaceList(status, "C:\\src\\ws\\一番.code-workspace");
  assert.equal(rows.length, 2);
  assert.equal(rows[0]?.current, true);
  assert.equal(rows[0]?.repositoryCount, 4);
  assert.equal(rows[0]?.targetPatterns, 3);
  assert.equal(rows[0]?.allPatterns, 4);
  assert.equal(rows[0]?.hiddenCount, 2);
  assert.equal(rows[0]?.moved, true);
  assert.equal(rows[0]?.lastChecked, "12/04 12:34");
});

test("management model preserves order, blanks repeated left values, and marks cells", () => {
  const model = managementModel(status, "C:\\src\\ws\\一番.code-workspace");
  // Hidden.sln is a hidden unit whose Debug|x64 was set back to target: the pattern's own policy
  // wins (the CLI already applied that), so the row is shown without "show hidden".
  assert.equal(model.rows.length, 4);
  assert.equal(model.rows[3]?.unitPath, "Hidden.sln");
  assert.equal(model.rows[3]?.policy, "target");
  assert.equal(model.rows[0]?.cells[0]?.text, "同名");
  assert.equal(model.rows[1]?.cells[0]?.text, "");
  assert.equal(model.rows[0]?.cells[1]?.text, "XX.sln");
  assert.equal(model.rows[1]?.cells[1]?.text, "");
  assert.equal(model.rows[1]?.cells[2]?.text, "");
  assert.equal(model.rows[0]?.cells[6]?.mark, "warning");
  assert.equal(model.rows[0]?.cells[6]?.text, "! 12/04 13:27");
  assert.equal(model.rows[1]?.cells[4]?.mark, "new");
  assert.equal(model.rows[1]?.cells[6]?.mark, "bad");
  assert.equal(model.rows[2]?.cells[4]?.text, "外す");
  assert.equal(model.headings[1]?.kind, "documents");
  assert.equal(model.headings[2]?.kind, "documents");
  assert.equal(model.headings[3]?.error, "フォルダがありません");
  assert.equal(model.headings[4]?.kind, "error");
});

test("build cells show last result, failure, no record, and running override", () => {
  const model = managementModel(status, "C:\\src\\ws\\一番.code-workspace");
  assert.equal(model.rows[0]?.cells[5]?.text, "✓ 12/04 13:25");
  assert.equal(model.rows[0]?.cells[5]?.mark, "good");
  assert.equal(model.rows[0]?.cells[5]?.title, "成功・エラー 0・警告 2");
  assert.equal(model.rows[0]?.cells[5]?.log, "C:\\build\\Debug-x64.log");
  assert.equal(model.rows[1]?.cells[5]?.text, "✕ 12/04 13:20");
  assert.equal(model.rows[1]?.cells[5]?.mark, "bad");
  assert.equal(model.rows[1]?.cells[5]?.title, "cannot compile Demo.cpp・エラー 3・警告 1");
  assert.equal(model.rows[1]?.cells[5]?.log, "C:\\build\\Debug-x86.log");
  assert.deepEqual(model.rows[2]?.cells[5], { text: "-", mark: "none" });

  const running = {
    format_version: 1, id: "running-build", kind: "build" as const, repo: "repo-a",
    unit: "XX.sln", profile: "Debug|x64", state: "running" as const,
    created_at: new Date(Date.now() - 12_000).toISOString(), started_at: new Date(Date.now() - 12_000).toISOString(),
    finished_at: null, progress: {}, result: null, error: null, log: "C:\\jobs\\running.log"
  };
  const overridden = managementModel(status, "C:\\src\\ws\\一番.code-workspace", undefined, [running]);
  assert.equal(overridden.rows[0]?.cells[5]?.mark, "progress");
  assert.match(overridden.rows[0]?.cells[5]?.text ?? "", /^… \d+:\d{2}$/);
  assert.equal(overridden.rows[0]?.cells[5]?.log, undefined);
});

test("management filters hidden patterns and target-only rows", () => {
  const shown = managementModel(status, "C:\\src\\ws\\一番.code-workspace", {
    targetOnly: false,
    showHidden: true
  });
  assert.equal(shown.rows.length, 5);
  assert.equal(shown.hiddenCount, 2);
  const targeted = managementModel(status, "C:\\src\\ws\\一番.code-workspace", {
    targetOnly: true,
    showHidden: true
  });
  assert.equal(targeted.rows.length, 3);
  assert.ok(targeted.rows.every((row) => row.policy !== "excluded"));
  assert.ok(targeted.rows.some((row) => row.unitPath === "Hidden.sln" && row.policy === "target"));
});

test("detail data contains database and every outside folder kind", () => {
  const detail = managementModel(status, "C:\\src\\ws\\一番.code-workspace").rows[0]?.detail;
  assert.equal(detail?.entries, 350);
  assert.deepEqual(detail?.coverage, [342, 350]);
  assert.equal(detail?.staleProjects, 1);
  assert.deepEqual(new Set(detail?.outsideFolders.map((item) => item.kind)), new Set(["登録したフォルダ", "SDK", "そのほか", "ツールチェーン"]));
  assert.equal(detail?.outsideFolders[0]?.folders, 1);
  assert.equal(detail?.outsideFolders[0]?.translationUnits, 2);
});

test("formats times and byte sizes", () => {
  assert.equal(formatTime("2026-12-04T01:02:03.000-08:00"), "12/04 01:02");
  assert.equal(formatSize(1536), "1.5 KB");
  assert.equal(formatSize(3328599654), "3.1 GB");
});

test("uses pattern policies for management counts, filters, and cells", () => {
  const copy = structuredClone(status);
  const excludedUnit = copy.repos[0]!.units.find((unit) => unit.path === "YY.slnx")!;
  excludedUnit.policy = "excluded";
  const model = managementModel(copy, copy.workspaces[0]!.file, { targetOnly: false, showHidden: true });
  assert.equal(model.targetCount, 3);
  assert.equal(model.rows.find((row) => row.unitPath === "Hidden.sln")?.policy, "target");
  assert.equal(model.rows.find((row) => row.unitPath === "Hidden.sln")?.cells[4]?.text, "✓ 対象");
});

test("orders patterns by configuration and platform", () => {
  const copy = structuredClone(status);
  copy.repos[0]!.units[0]!.patterns = ["Release x86", "Debug x86", "Release x64", "Debug ARM64", "Debug x64"]
    .map((profile) => {
      const [configuration, platform] = profile.split(" ");
      return { ...structuredClone(copy.repos[0]!.units[0]!.patterns[0]!), configuration: configuration!, platform: platform!, profile };
    });
  const rows = managementModel(copy, copy.workspaces[0]!.file).rows;
  assert.deepEqual(rows.slice(0, 5).map((row) => row.patternProfile), [
    "Debug ARM64", "Debug x64", "Debug x86", "Release x64", "Release x86"
  ]);
});

test("does not blank configuration at the first row of a new unit", () => {
  const copy = structuredClone(status);
  const firstUnit = copy.repos[0]!.units[0]!;
  firstUnit.patterns[1]!.configuration = "Release";
  copy.repos[0]!.units[1]!.patterns[0]!.configuration = "Release";
  const rows = managementModel(copy, copy.workspaces[0]!.file).rows;
  assert.equal(rows[2]?.cells[1]?.text, "YY.slnx");
  assert.equal(rows[2]?.cells[2]?.text, "Release");
});

test("keeps an active flag when the repository cell is blank", () => {
  const copy = structuredClone(status);
  copy.repos[0]!.units[0]!.patterns[0]!.active = false;
  copy.repos[0]!.units[0]!.patterns[1]!.active = true;
  const row = managementModel(copy, copy.workspaces[0]!.file).rows[1]!;
  assert.equal(row.cells[0]?.text, "");
  assert.equal(row.active, true);
});

test("recognizes document folders by empty units and skipped state rather than git kind", () => {
  const docs = managementModel(status, status.workspaces[0]!.file).headings;
  assert.equal(docs[1]?.kind, "documents");
  assert.match(docs[2]?.text ?? "", /^文書  ファイル 8（テキスト 8・バイナリ 0）$/);
  const copy = structuredClone(status);
  copy.repos[1]!.skipped_units.push({ path: "ignored/sample.sln", reason: "ignored" });
  assert.equal(managementModel(copy, copy.workspaces[0]!.file).headings[1]?.kind, "repo");
});

test("formats thousands in headings and pattern cells and uses Japanese outside counts", () => {
  const copy = structuredClone(status);
  const repo = copy.repos[0]!;
  repo.files = { ...repo.files, all: 11546, cpp: 11245, other_text: 260, binary: 41 };
  repo.analysed_translation_units = 6435;
  repo.cpp_sources_not_in_any_target_database = 60;
  repo.units[0]!.patterns[0]!.files!.translation_units = 11546;
  repo.units[0]!.patterns[0]!.db!.coverage = [6436, 6436];
  const model = managementModel(copy, copy.workspaces[0]!.file);
  assert.equal(
    model.headings[0]?.text,
    "同名  ファイル 11,546（C/C++ 11,245・ほかのテキスト 260・バイナリ 41）・解析する翻訳単位 6,435・DB に無い C/C++ のソース 60・リポの外のフォルダ 登録したフォルダ 1・SDK 1・そのほか 1"
  );
  assert.equal(model.rows[0]?.cells[7]?.text, "6,436/6,436");
  assert.equal(model.rows[0]?.cells[8]?.text, "11,546");
  assert.match(model.rows[0]?.cells[8]?.title ?? "", /登録したフォルダ（フォルダ 1・翻訳単位 2）/);
  assert.equal(japaneseOrphanReason("repos ID has no settings file"), "設定が無い");
  assert.equal(japaneseOrphanReason("settings path does not exist"), "元のフォルダが無い");
  assert.equal(japaneseOrphanReason("repository is not in any registered workspace"), "どのワークスペースにも無い");
  assert.equal(japaneseOrphanReason("something else"), "something else");
});

test("current repository rows show active pattern and moved repository path", () => {
  const rows = currentRepoRows(status, "C:\\src\\ws\\一番.code-workspace");
  assert.equal(rows[0]?.path, "C:\\src\\共有");
  assert.equal(rows[0]?.pattern, "XX.sln Debug|x64");
  assert.equal(rows[0]?.active, true);
  assert.equal(rows[0]?.moved, true);
});

test("builds job cell and band rows for running and finished jobs", () => {
  const now = Date.parse("2026-12-05T22:20:00+09:00");
  const running = {
    format_version: 1, id: "running", kind: "index" as const, repo: "repo-a",
    unit: "XX.sln", profile: "Debug|x64", state: "running" as const,
    created_at: "2026-12-05T22:19:00+09:00", started_at: "2026-12-05T22:19:18+09:00",
    finished_at: null, progress: { percentage: 37 }, result: null, error: null, log: "C:\\job.log"
  };
  assert.equal(jobCell(running, now).text, "… 37%");
  const finished = {
    ...running, id: "finished", kind: "build" as const, state: "succeeded" as const,
    finished_at: "2026-12-05T22:19:45+09:00",
    result: { publish_error: "書けませんでした" }
  };
  const rows = jobBandRows(status, [running, finished], now);
  assert.equal(rows[0]?.progress, "37%");
  assert.equal(rows[0]?.elapsed, "0:42");
  assert.equal(rows[1]?.result, "✓ 書けませんでした");
  assert.equal(rows[1]?.detail, "書けませんでした");
});

test("status bar and quick picks use active patterns, order, skipped policies, and marks", () => {
  assert.equal(
    statusBarText(status, "repo-a"),
    "$(symbol-structure) 共有  XX Debug|x64  ✓ 索引 済"
  );
  const running = {
    format_version: 1, id: "running", kind: "index" as const, repo: "repo-a",
    unit: "XX.sln", profile: "Debug|x64", state: "running" as const,
    created_at: "2026-12-05T22:19:00+09:00", started_at: "2026-12-05T22:19:18+09:00",
    finished_at: null, progress: { percentage: 37 }, result: null, error: null, log: null
  };
  assert.equal(statusBarText(status, "repo-a", [running]), "$(sync~spin) 共有  索引 37%");
  const items = patternQuickPickItems(status, "repo-a", [running]);
  assert.deepEqual(items.map((item) => item.label), [
    "▶ XX.sln  Debug|x64",
    "  XX.sln  Debug|x86",
    "  Hidden.sln  Debug|x64"
  ]);
  assert.equal(items[0]?.description, "… 索引 37%");
  assert.equal(items[1]?.description, "- DB 無し");
});

test("stage 3a cells distinguish checked and full file gaps", () => {
  const copy = structuredClone(status);
  const pattern = copy.repos[0]!.units[0]!.patterns[0]!;
  pattern.files = {
    ...pattern.files!,
    read: 4
  };
  pattern.index = {
    ...pattern.index!,
    analysed: 346,
    translation_units: 342,
    headers: 4,
    inside: 300,
    registered: 40,
    other: 6,
    matched: 341,
    stale: 1,
    unindexed: 3,
    too_long: 1
  };
  pattern.gaps = {
    checked: ["db", "index"],
    total: 5,
    kinds: {
      index_stale: 1,
      unindexed: 3,
      index_unsavable: 1,
      index_old_database: 0
    }
  };
  const row = managementModel(copy, copy.workspaces[0]!.file).rows[0]!;
  assert.equal(row.cells[8]?.text, "346");
  assert.match(row.cells[8]?.title ?? "", /翻訳単位 342・読まれるヘッダ 4・リポの中 300/);
  assert.equal(row.cells[10]?.text, "98.6%");
  assert.equal(row.cells[11]?.text, "4");
  assert.equal(row.cells[11]?.title, "古い 1・未索引 3");
  assert.equal(row.cells[14]?.text, "✕ 漏れ 5");
  assert.equal(managementModel(copy, copy.workspaces[0]!.file).gapCount, 1);
  assert.equal(workspaceList(copy)[0]?.gapCount, 1);
  assert.equal(statusBarText(copy, "repo-a").endsWith("✕ 漏れ 5"), true);
  assert.match(statusBarText(copy, "repo-a"), /一致 98\.6%/);
  assert.equal(patternQuickPickItems(copy, "repo-a")[0]?.description.endsWith("✕ 漏れ 5"), true);
  assert.match(patternQuickPickItems(copy, "repo-a")[0]?.description ?? "", /一致 98\.6%/);

  pattern.gaps = {
    checked: ["db", "index"],
    total: 0,
    kinds: {
      index_stale: 0,
      unindexed: 0,
      index_unsavable: 0,
      index_old_database: 0
    }
  };
  pattern.index.matched = pattern.index.analysed!;
  const complete = managementModel(copy, copy.workspaces[0]!.file);
  assert.equal(complete.rows[0]?.cells[14]?.text, "- 一部だけ");
  assert.equal(complete.gapCount, 0);
  assert.equal(workspaceList(copy)[0]?.gapCount, 0);

  pattern.index.digest_mode = "mtime";
  const approximate = managementModel(copy, copy.workspaces[0]!.file).rows[0]!;
  assert.equal(approximate.cells[10]?.text, "≈100.0%");
  assert.equal(approximate.cells[10]?.title, "索引の版が古く、中身でなく更新時刻で比べた");
});

test("complete stays partial until every layer is checked", () => {
  const copy = structuredClone(status);
  const pattern = copy.repos[0]!.units[0]!.patterns[0]!;
  pattern.gaps = {
    checked: ["db", "index"],
    total: 0,
    kinds: { index_stale: 0, unindexed: 0, index_unsavable: 0, index_old_database: 0 }
  };
  assert.equal(statusBarText(copy, "repo-a").endsWith("✓ 万全"), false);
  assert.equal(managementModel(copy, copy.workspaces[0]!.file).rows[0]?.cells[14]?.text, "- 一部だけ");
  pattern.gaps.checked = ["mirror", "db", "files", "index", "read", "clangd"];
  assert.equal(managementModel(copy, copy.workspaces[0]!.file).rows[0]?.cells[14]?.text, "✓ 万全");
  pattern.index!.state = "stale";
  assert.equal(statusBarText(copy, "repo-a").endsWith("✓ 万全"), false);
});

test("complete distinguishes missing database, no index, and excluded patterns", () => {
  const copy = structuredClone(status);
  const pattern = copy.repos[0]!.units[0]!.patterns[0]!;
  pattern.index = null;
  pattern.gaps = { checked: ["db"], total: 0, kinds: {} };
  assert.equal(managementModel(copy, copy.workspaces[0]!.file).rows[0]?.cells[10]?.text, "-");
  assert.equal(managementModel(copy, copy.workspaces[0]!.file).rows[0]?.cells[11]?.text, "-");
  assert.equal(managementModel(copy, copy.workspaces[0]!.file).rows[0]?.cells[14]?.text, "-");
  pattern.db = null;
  pattern.gaps = { checked: ["db"], total: 1, kinds: { db_missing: 1 } };
  assert.equal(managementModel(copy, copy.workspaces[0]!.file).rows[0]?.cells[14]?.text, "✕ 漏れ 1");
  pattern.policy = "excluded";
  pattern.gaps = null;
  assert.equal(managementModel(copy, copy.workspaces[0]!.file).rows[0]?.cells[14]?.text, "");
});

test("finds the longest registered repository path for a file on Windows", () => {
  const copy = structuredClone(status);
  copy.workspaces[0]!.folders.push({
    name: "nested", path: "C:\\src\\共有\\nested", repo: "repo-b"
  });
  const match = repositoryForPath(copy, copy.workspaces[0]!.file, "c:\\SRC\\共有\\NESTED\\main.cpp");
  assert.equal(match?.repo.id, "repo-b");
  assert.equal(repositoryForPath(copy, copy.workspaces[0]!.file, "C:\\outside\\file.cpp"), undefined);
});

test("rejects unsupported contract versions", () => {
  assert.throws(() => parseStatus("{\"format_version\":2,\"workspaces\":[],\"repos\":[],\"orphans\":[]}"), /unsupported format_version/);
});

test("accepts a status generated by the real CLI", { skip: !process.env.REAL_STATUS_FILE }, () => {
  const real = parseStatus(readFileSync(process.env.REAL_STATUS_FILE!, "utf8"));
  assert.ok(real.repos.length > 0);
  for (const workspace of real.workspaces) {
    const model = managementModel(real, workspace.file, { targetOnly: false, showHidden: true });
    assert.equal(model.headings.length, workspace.folders.length);
    const expectedPatterns = workspace.folders.reduce((total, folder) => {
      const repo = real.repos.find((candidate) => candidate.id === folder.repo);
      return total + (repo?.units.reduce((count, unit) => count + unit.patterns.length, 0) ?? 0);
    }, 0);
    assert.equal(model.rows.length, expectedPatterns);
  }
});
