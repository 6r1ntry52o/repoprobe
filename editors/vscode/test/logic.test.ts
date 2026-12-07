import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import { join } from "node:path";
import test from "node:test";
import {
  currentRepoRows,
  displayCheckName,
  gapKindDefinitions,
  gapKindText,
  jobBandRows,
  jobCell,
  jobOverlay,
  japaneseOrphanReason,
  gapReasonName,
  formatSize,
  formatTime,
  managementModel,
  patternQuickPickItems,
  parseStatus,
  previousRepos,
  patternKey,
  repositoryForPath,
  setActivePattern,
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
  assert.deepEqual(rows[0]?.notes, []);
});

test("workspace status keeps structured read errors and remains backward compatible", () => {
  const copy = structuredClone(status);
  copy.workspaces[0]!.error = {
    message: "invalid JSON",
    line: 7,
    column: 12,
    text: "余分なカンマ"
  };
  const parsed = parseStatus(JSON.stringify(copy));
  assert.deepEqual(parsed.workspaces[0]?.error, copy.workspaces[0]?.error);
  assert.deepEqual(workspaceList(parsed)[0]?.error, copy.workspaces[0]?.error);
  assert.equal(parseStatus(JSON.stringify(status)).workspaces[0]?.error, undefined);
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

test("database cells mark empty databases as bad", () => {
  const empty = structuredClone(status);
  const database = empty.repos[0]?.units[0]?.patterns[0]?.db;
  assert.ok(database);
  database.entries = 0;
  const cell = managementModel(empty, "C:\\src\\ws\\一番.code-workspace").rows[0]?.cells[6];
  assert.equal(cell?.text, "✕ 空 12/04 13:27");
  assert.equal(cell?.mark, "bad");
  assert.equal(cell?.title, "項目が 0（DB を作り直す）");
});

test("mirror and clangd database cells visualize repository-level results", () => {
  const copy = structuredClone(status);
  const repo = copy.repos[0]!;
  repo.mirror = {
    needed: false,
    config: null,
    synced_at: null,
    files: 0,
    mirrored: 0,
    binary: 0,
    undecided: 0,
    skipped: 0,
    failed: 0,
    estimated: 0,
    stale: 0,
    not_listed: 0,
    non_utf8: 0
  };
  repo.clangd = {
    state: "correct",
    reason: null,
    workspace: "C:\\src\\ws\\一番.code-workspace",
    file: "C:\\src\\共有\\main.cpp",
    expected: "C:\\state\\Debug_x64\\compile_commands.json",
    loaded: "C:\\state\\Debug_x64\\compile_commands.json",
    clangd: "clangd.exe",
    arguments: [],
    config_errors: [],
    checked_at: "2026-12-06T18:00:00.000+09:00"
  };
  let rows = managementModel(copy, copy.workspaces[0]!.file).rows;
  assert.equal(rows[0]?.cells[12]?.text, "要らない");
  assert.equal(rows[0]?.cells[12]?.mark, "none");
  assert.equal(rows[0]?.cells[12]?.title, "UTF-8 だけのリポ");
  assert.equal(rows[0]?.cells[13]?.text, "✓ 正しい・0");
  assert.equal(rows[0]?.cells[13]?.mark, "good");
  assert.equal(rows[1]?.cells[12]?.text, "");
  assert.equal(rows[1]?.cells[13]?.text, "");
  assert.equal(rows.every((row) => row.canMirror === false), true);

  repo.mirror = {
    ...repo.mirror,
    needed: true,
    config: "C:\\state\\repo.mixenc.json",
    synced_at: "2026-12-06T18:00:00.000+09:00",
    files: 4,
    mirrored: 2,
    failed: 1,
    undecided: 1,
    estimated: 1,
    stale: 1,
    not_listed: 1
  };
  repo.clangd = {
    ...repo.clangd,
    state: "wrong",
    reason: "not_entry",
    loaded: null
  };
  rows = managementModel(copy, copy.workspaces[0]!.file).rows;
  assert.equal(rows[0]?.cells[12]?.text, "✕ 失敗 1・! 保留 1・! 推定 1・! 古い 1・! 写す物に無い 1");
  assert.equal(rows[0]?.cells[12]?.mark, "bad");
  assert.equal(rows[0]?.cells[12]?.title, "写した 2/4・バイナリ 0・外した 0");
  assert.equal(rows[0]?.cells[13]?.text, "✕ 入口でない");
  assert.equal(rows[0]?.cells[13]?.mark, "bad");
  assert.equal(rows.every((row) => row.canMirror), true);

  repo.clangd.state = "none";
  rows = managementModel(copy, copy.workspaces[0]!.file).rows;
  assert.equal(rows[0]?.cells[13]?.text, "");

  repo.clangd = { ...repo.clangd, state: "wrong", reason: "clangd_path_missing" };
  assert.equal(managementModel(copy, copy.workspaces[0]!.file).rows[0]?.cells[13]?.text, "✕ clangd が無い");
  repo.clangd.reason = "entry_missing";
  assert.equal(managementModel(copy, copy.workspaces[0]!.file).rows[0]?.cells[13]?.text, "✕ 入口なし");

  for (const unit of repo.units) for (const pattern of unit.patterns) pattern.active = false;
  rows = managementModel(copy, copy.workspaces[0]!.file).rows;
  assert.notEqual(rows[0]?.cells[12]?.text, "");
  assert.equal(rows.slice(1).every((row) => row.cells[12]?.text === ""), true);
});

test("mirror missing shows an explicit bad cell and respects mirror jobs", () => {
  const copy = structuredClone(status);
  const repo = copy.repos[0]!;
  repo.mirror = {
    needed: true, config: null, synced_at: null, files: 3, mirrored: 0, binary: 0,
    undecided: 0, skipped: 0, failed: 0, estimated: 0, stale: 0, not_listed: 0, non_utf8: 3
  };
  let row = managementModel(copy, copy.workspaces[0]!.file).rows[0]!;
  assert.equal(row.cells[12]?.text, "✕ 写していない");
  assert.equal(row.cells[12]?.mark, "bad");

  const base = {
    format_version: 1, id: "mirror-job", kind: "mirror" as const, repo: "repo-a",
    unit: "", profile: "", created_at: "2026-12-05T22:19:00+09:00",
    started_at: null, finished_at: null, progress: null, result: null, error: null, log: null
  };
  row = managementModel(copy, copy.workspaces[0]!.file, undefined, [
    { ...base, state: "queued" }
  ]).rows[0]!;
  assert.equal(row.cells[12]?.text, "… 待ち");
  row = managementModel(copy, copy.workspaces[0]!.file, undefined, [
    { ...base, state: "running", started_at: base.created_at }
  ]).rows[0]!;
  assert.equal(row.cells[12]?.text, "… 写し中");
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
  assert.equal(rows[0]?.kindName, "索引");
  assert.equal(rows[1]?.result, "✓ 書けませんでした");
  assert.equal(rows[1]?.detail, "書けませんでした");
  assert.equal(jobBandRows(status, [{ ...running, kind: "mirror", unit: "", profile: "" }], now)[0]?.kindName, "写し");
  assert.equal(jobBandRows(status, [{ ...running, rebuild: true }], now)[0]?.kindName, "索引（全部）");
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
  assert.equal(statusBarText(status, "repo-a", [running]), "$(sync~spin) 共有  索引 Debug|x64 37%");
  assert.equal(statusBarText(status, "repo-a", [{ ...running, rebuild: true }]), "$(sync~spin) 共有  索引（全部） Debug|x64 37%");
  // The running job's pattern, and how many more wait.
  assert.equal(
    statusBarText(status, "repo-a", [{ ...running, id: "a", state: "queued", profile: "Debug|x86" }, { ...running, id: "b" }]),
    "$(sync~spin) 共有  索引 Debug|x64 37%  +1"
  );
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

test("orders all 3c gap kinds in layer order and keeps unknown ids last", () => {
  const definitions = gapKindDefinitions();
  assert.deepEqual(definitions.map((item) => item.kind), [
    "mirror_missing", "mirror_stale", "reading_estimated", "build_reading_mismatch",
    "db_missing", "db_stale", "coverage_short", "unbuildable_project", "missing_generated",
    "db_build_drift", "outside_workspace", "index_stale", "unindexed", "index_unsavable",
    "index_old_database", "index_old_clangd", "index_unreadable", "clangd_path_missing", "entry_missing",
    "clangd_wrong_database", "include_not_found",
    "clang_unreadable", "parse_errors"
  ]);
  assert.deepEqual(definitions.slice(0, 4).map((item) => item.layer), ["mirror", "mirror", "mirror", "mirror"]);
  assert.equal(definitions.find((item) => item.kind === "coverage_short")?.name, "網羅が欠ける");
  assert.equal(definitions.find((item) => item.kind === "db_build_drift")?.action, "ビルドし直す（DB の項目をビルドの引数で書き直す）");
  assert.equal(definitions.find((item) => item.kind === "clangd_wrong_database")?.name, "clangd の DB が違う");
  assert.equal(definitions.find((item) => item.kind === "index_stale")?.action, "索引を更新");
  assert.equal(definitions.find((item) => item.kind === "index_old_database")?.action, "索引を更新");
  assert.equal(definitions.find((item) => item.kind === "unindexed")?.action, "索引を更新");
  assert.equal(definitions.find((item) => item.kind === "index_unreadable")?.action, "索引を作り直す");
  assert.equal(definitions.find((item) => item.kind === "index_old_clangd")?.action, "索引を作り直す");
  assert.match(definitions.find((item) => item.kind === "clangd_wrong_database")?.action ?? "", /窓とユーザー/);
  assert.equal(gapReasonName("mirror_missing", "no_mirror"), "まだ写していない");
  assert.equal(gapReasonName("mirror_missing", "undecided"), "保留（読み方が決まらない）");
  assert.equal(gapReasonName("mirror_missing", "failed"), "失敗");
  assert.equal(gapReasonName("mirror_missing", "skipped"), "外した（上書き表）");
  assert.equal(gapReasonName("mirror_missing", "not_listed"), "写す物に無い（git が無視する生成物・リポの外）");
  assert.equal(gapReasonName("mirror_stale", "source_newer"), "原本が写しより新しい");
  assert.equal(gapReasonName("mirror_stale", "not_in_sync"), "原本が写しより新しい");
  assert.equal(
    gapKindText({ checked: [], total: 4, kinds: { future_gap: 1, db_stale: 2, outside_workspace: 1 } }),
    "DB が古い 2・ワークスペースの外 1・future_gap 1"
  );
});

test("short-check gaps without an index are not gap rows", () => {
  const copy = structuredClone(status);
  const pattern = copy.repos[0]!.units[0]!.patterns[0]!;
  pattern.index = null;
  pattern.gaps = {
    checked: ["db", "files", "read"],
    total: 12,
    kinds: { outside_workspace: 4, db_stale: 3, include_not_found: 5 },
    unchecked_kinds: ["db_build_drift"]
  };
  const model = managementModel(copy, copy.workspaces[0]!.file);
  const complete = model.rows[0]!.cells[14]!;
  assert.equal(complete.text, "-");
  assert.equal(complete.title, "索引が無い（使う時に作る）\n短い確かめで見つけたもの: DB が古い 3・ワークスペースの外 4・include が見つからない 5");
  assert.equal(model.gapCount, 0);
  assert.equal(workspaceList(copy)[0]?.gapCount, 0);
  assert.equal(patternQuickPickItems(copy, "repo-a")[0]?.description.includes("✕ 漏れ"), false);
  assert.equal(statusBarText(copy, "repo-a").includes("✕ 漏れ"), false);
});

test("indexed 3b gaps use layer order and include every unchecked item", () => {
  const copy = structuredClone(status);
  const pattern = copy.repos[0]!.units[0]!.patterns[0]!;
  pattern.gaps = {
    checked: ["db", "files", "index", "read"],
    total: 13,
    kinds: { clang_unreadable: 3, include_not_found: 2, index_unsavable: 1, outside_workspace: 4, unbuildable_project: 1, missing_generated: 2 },
    unchecked_kinds: ["db_build_drift"]
  };
  const complete = managementModel(copy, copy.workspaces[0]!.file).rows[0]!.cells[14]!;
  assert.equal(complete.text, "✕ 漏れ 13");
  assert.equal(
    complete.title,
    "DB を作れないプロジェクト 1・まだ無い生成物 2・ワークスペースの外 4・索引を保存できない 1・include が見つからない 2・clang が読めない書き方 3\n確かめていない: 写し・clangd の DB・DB とビルドのずれ"
  );
});

test("zero gaps with unchecked kinds stay partial", () => {
  const copy = structuredClone(status);
  const pattern = copy.repos[0]!.units[0]!.patterns[0]!;
  pattern.gaps = {
    checked: ["mirror", "db", "files", "index", "read", "clangd"],
    total: 0,
    kinds: {},
    unchecked_kinds: ["db_build_drift"]
  };
  const cell = managementModel(copy, copy.workspaces[0]!.file).rows[0]!.cells[14]!;
  assert.equal(cell.text, "- 一部だけ");
  assert.match(cell.title ?? "", /DB とビルドのずれ/);
});

test("unassigned is a final non-pattern gap row and never changes pattern counts", () => {
  const copy = structuredClone(status);
  copy.repos[0]!.unassigned = { total: 47, not_in_any_project: 42, excluded_everywhere: 5, complete: true };
  const model = managementModel(copy, copy.workspaces[0]!.file);
  const row = model.rows.at(-1)!;
  assert.equal(model.rows.filter((item) => item.repoId === "repo-a").at(-1), row);
  assert.equal(row.isPattern, false);
  assert.equal(row.cells[1]?.text, "（どこにも無い）");
  assert.equal(row.cells[14]?.text, "✕ 漏れ 47");
  assert.equal(row.cells[14]?.title, "どのプロジェクトにも無い 42・全部の構成でビルドから外した 5");
  assert.equal(model.targetCount, 3);
  assert.equal(model.patternCount, 4);
  assert.equal(model.gapCount, 1);
  assert.equal(workspaceList(copy)[0]?.gapCount, 1);
  assert.match(model.headings[0]?.text ?? "", /・どこにも無い 47$/);
  for (const filters of [{ targetOnly: true, showHidden: false }, { targetOnly: false, showHidden: true }]) {
    assert.equal(managementModel(copy, copy.workspaces[0]!.file, filters).rows.at(-1)?.isPattern, false);
  }
});

test("incomplete unassignment is marked partial", () => {
  const copy = structuredClone(status);
  copy.repos[0]!.unassigned = { total: 47, not_in_any_project: 42, excluded_everywhere: 5, complete: false };
  let row = managementModel(copy, copy.workspaces[0]!.file).rows.at(-1)!;
  assert.equal(row.cells[14]?.text, "✕ 漏れ 47・一部");
  assert.match(row.cells[14]?.title ?? "", /読めなかったビルドの単位がある/);
  assert.match(modelHeading(copy), /どこにも無い 47（一部）/);
  copy.repos[0]!.unassigned = { total: 0, not_in_any_project: 0, excluded_everywhere: 0, complete: false };
  row = managementModel(copy, copy.workspaces[0]!.file).rows.at(-1)!;
  assert.equal(row.cells[14]?.text, "! 一部");
  assert.equal(row.cells[14]?.mark, "warning");
});

test("decodes not_utf8 names as CP932 and leaves unreadable names alone", () => {
  const escaped = String.raw`\x8b\xa4\x92\xca\x83\x43\x83\x93\x83\x4e`;
  assert.equal(displayCheckName(escaped, "not_utf8"), "共通インク（パスが UTF-8 でない・CP932 として読んだ・写しで直る）");
  assert.equal(displayCheckName(String.raw`\x81`, "not_utf8"), String.raw`\x81`);
  assert.equal(displayCheckName("ordinary.h", "not_found"), "ordinary.h");
});

function modelHeading(value: typeof status): string {
  return managementModel(value, value.workspaces[0]!.file).headings[0]?.text ?? "";
}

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
      const patterns = repo?.units.reduce((count, unit) => count + unit.patterns.length, 0) ?? 0;
      const unassigned = repo?.unassigned && (repo.unassigned.total > 0 || !repo.unassigned.complete) ? 1 : 0;
      return total + patterns + unassigned;
    }, 0);
    assert.equal(model.rows.length, expectedPatterns);
  }
});

test("previousRepos names the repositories a status shows from their previous result, by reason", () => {
  const copy = structuredClone(status);
  assert.deepEqual(previousRepos(copy), { job: [], reading: [] });
  const [first, second] = copy.repos;
  assert.ok(first && second);
  first.previous = { reason: "job", read_at: "2026-12-07T13:00:00+09:00" };
  second.previous = { reason: "reading", read_at: null };
  const name = (path: string): string => path.split(/[\\/]/).filter(Boolean).pop() ?? "";
  assert.deepEqual(previousRepos(copy), { job: [name(first.path)], reading: [name(second.path)] });
});

const runningIndex = {
  format_version: 1, id: "job-1", kind: "index" as const, repo: "repo-a",
  unit: "XX.sln", profile: "Debug|x86", state: "running" as const,
  created_at: "2026-12-05T22:19:00+09:00", started_at: "2026-12-05T22:19:18+09:00",
  finished_at: null, progress: { percentage: 45, message: "indexing 12/30" }, result: null, error: null, log: "C:\\job-1.log"
};

test("the job overlay names the cells a running job changes and leaves the model without jobs alone", () => {
  const base = managementModel(status, "C:\\src\\ws\\一番.code-workspace", undefined, []);
  const key = patternKey("repo-a", "XX.sln", "Debug|x86");
  const row = base.rows.find((item) => item.key === key)!;
  const indexCell = row.cells[9];
  const overlay = jobOverlay(base.rows, [runningIndex], Date.parse("2026-12-05T22:20:00+09:00"));
  assert.deepEqual(Object.keys(overlay), [key]);
  assert.equal(overlay[key]?.cells[9]?.text, "… 45%");
  assert.equal(overlay[key]?.cells[9]?.jobId, "job-1");
  assert.deepEqual(overlay[key]?.kinds, ["index"]);
  assert.equal(overlay[key]?.running, true);
  assert.deepEqual(row.cells[9], indexCell, "the base model keeps its cells");
  // managementModel with the jobs still lays them over its cells (the status bar, older callers).
  const withJobs = managementModel(status, "C:\\src\\ws\\一番.code-workspace", undefined, [runningIndex]);
  assert.equal(withJobs.rows.find((item) => item.key === key)?.cells[9]?.text.startsWith("… "), true);
  // A queued job is not running; a mirror job goes on the representative row.
  const mirror = { ...runningIndex, id: "job-2", kind: "mirror" as const, unit: "", profile: "", state: "queued" as const };
  const both = jobOverlay(base.rows, [mirror]);
  const representative = base.rows.find((item) => item.repoId === "repo-a" && item.representative)!;
  assert.equal(both[representative.key]?.cells[12]?.text, "… 待ち");
  assert.equal(both[representative.key]?.running, false);
  assert.deepEqual(jobOverlay(base.rows, [{ ...runningIndex, state: "succeeded" as const }]), {});
});

test("job band rows say which repository, unit and pattern a job works on", () => {
  const rows = jobBandRows(status, [{ ...runningIndex, unit: "src/sub/XX.sln" }], Date.parse("2026-12-05T22:20:00+09:00"));
  assert.equal(rows[0]?.repoName, "共有");
  assert.equal(rows[0]?.unitName, "XX.sln");
  assert.equal(rows[0]?.profile, "Debug|x86");
  assert.equal(rows[0]?.rowKey, patternKey("repo-a", "src/sub/XX.sln", "Debug|x86"));
  assert.equal(rows[0]?.percentage, 45);
  assert.equal(rows[0]?.message, "indexing 12/30");
  assert.equal(rows[0]?.hasLog, true);
  const done = jobBandRows(status, [{ ...runningIndex, state: "succeeded" as const, finished_at: "2026-12-05T22:19:50+09:00", log: null }]);
  assert.equal(done[0]?.message, "");
  assert.equal(done[0]?.hasLog, false);
  assert.equal(jobBandRows(status, [{ ...runningIndex, kind: "mirror" as const, unit: "", profile: "" }])[0]?.rowKey, null);
  // A build names the log its lazymsbuild writes.
  assert.equal(jobBandRows(status, [{ ...runningIndex, kind: "build" as const, log: null, live_log: "C:\\lazy\\run.log" }])[0]?.hasLog, true);
});

test("setActivePattern moves the ▶ within the repository at once", () => {
  const copy = structuredClone(status);
  assert.equal(setActivePattern(copy, "repo-a", "XX.sln", "Debug|x86"), true);
  const actives = copy.repos[0]!.units.flatMap((unit) => unit.patterns.filter((pattern) => pattern.active).map((pattern) => `${unit.path} ${pattern.profile}`));
  assert.deepEqual(actives, ["XX.sln Debug|x86"]);
  const model = managementModel(copy, "C:\\src\\ws\\一番.code-workspace");
  assert.equal(model.rows.find((row) => row.active)?.key, patternKey("repo-a", "XX.sln", "Debug|x86"));
  assert.equal(setActivePattern(copy, "repo-a", "XX.sln", "Nope|x64"), false);
  assert.equal(setActivePattern(copy, "no-such-repo", "XX.sln", "Debug|x64"), false);
});

test("previousRepos names the job a repository waits for", () => {
  const copy = structuredClone(status);
  copy.repos[0]!.previous = { reason: "job", read_at: null };
  assert.deepEqual(previousRepos(copy, [runningIndex]).job, ["共有（索引 Debug|x86）"]);
  assert.deepEqual(previousRepos(copy, []).job, ["共有"]);
});
