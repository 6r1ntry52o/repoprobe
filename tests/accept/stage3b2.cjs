// Independent acceptance of repoprobe stage 3b-2 (the screen) against a real status --json.
// node tests/accept/stage3b2.cjs <editors/vscode (compiled)> <status.json>
// status.json: `repoprobe status --json` from the stage3b.py sandbox (full fixture, B本体.sln Debug|x64 indexed,
// three more databases). The oracle is computed here from the raw JSON with the specification's rule, not from logic.js.
const fs = require("node:fs");
const path = require("node:path");

const [extDir, statusFile] = process.argv.slice(2);
const logic = require(path.join(extDir, "out", "src", "logic.js"));
const raw = JSON.parse(fs.readFileSync(statusFile, "utf8"));
const status = logic.parseStatus(fs.readFileSync(statusFile, "utf8"));
const results = [];
function check(name, ok, detail = "") {
  results.push([name, !!ok]);
  console.log(`${ok ? "PASS" : "FAIL"} ${name}${!ok && detail ? `  [${detail}]` : ""}`);
}

const LAYERS = ["mirror", "db", "files", "index", "read", "clangd"];
// The specification's layer order (mirror, database, files, index, read); stage 3c added the mirror layer
// and "clangd database differs" (shown after the index kinds).
const ORDER = ["mirror_missing", "mirror_stale", "reading_estimated", "build_reading_mismatch", "db_missing", "db_stale", "coverage_short", "unbuildable_project", "missing_generated", "db_build_drift",
  "outside_workspace", "index_stale", "unindexed", "index_unsavable", "index_old_database", "index_unreadable",
  "clangd_wrong_database", "include_not_found", "clang_unreadable", "parse_errors"];
const NAMES = {
  mirror_missing: "写していない", mirror_stale: "写しが古い", reading_estimated: "読み方が推定",
  build_reading_mismatch: "ビルドと読み方が違う", clangd_wrong_database: "clangd の DB が違う",
  db_missing: "DB が無い", db_stale: "DB が古い", coverage_short: "網羅が欠ける", unbuildable_project: "DB を作れないプロジェクト",
  missing_generated: "まだ無い生成物", db_build_drift: "DB とビルドのずれ", outside_workspace: "ワークスペースの外",
  index_stale: "索引が古い", unindexed: "未索引", index_unsavable: "索引を保存できない", index_old_database: "索引の後に DB が変わった",
  index_unreadable: "索引が読めない", include_not_found: "include が見つからない", clang_unreadable: "clang が読めない書き方",
  parse_errors: "そのほかの解析のエラー"
};

function expectedComplete(p) {
  const g = p.gaps;
  if (p.policy !== "target" || g === null) return { text: "", bad: false };
  if ((g.kinds.db_missing ?? 0) > 0) return { text: "✕ 漏れ 1", bad: true };
  if (!g.checked.includes("index")) return { text: "-", bad: false };
  if (g.total > 0) return { text: `✕ 漏れ ${g.total.toLocaleString("en-US")}`, bad: true };
  if (LAYERS.every((l) => g.checked.includes(l)) && (g.unchecked_kinds ?? []).length === 0) return { text: "✓ 万全", bad: false };
  return { text: "- 一部だけ", bad: false };
}

function norm(p) { return p.replace(/\//g, "\\").toLowerCase(); }

for (const ws of raw.workspaces) {
  const model = logic.managementModel(status, ws.file);
  const unfiltered = logic.managementModel(status, ws.file, { targetOnly: true, showHidden: false });
  const repos = new Map(raw.repos.map((r) => [r.id, r]));
  let gapRows = 0, targets = 0, patterns = 0;
  const expectedRows = [];
  for (const folder of ws.folders) {
    const repo = folder.repo ? repos.get(folder.repo) : undefined;
    if (!repo) continue;
    for (const unit of repo.units) {
      // The screen lists a unit's patterns by configuration, then platform.
      const sorted = [...unit.patterns].sort((a, b) => a.configuration.localeCompare(b.configuration, "en", { sensitivity: "base" }) || a.platform.localeCompare(b.platform, "en", { sensitivity: "base" }));
      for (const p of sorted) {
        if (p.policy !== "hidden") patterns += 1;
        if (p.policy === "target") targets += 1;
        if (p.policy === "hidden") continue;
        const e = expectedComplete(p);
        if (e.bad) gapRows += 1;
        expectedRows.push({ repo: repo.id, unit: unit.path, profile: p.profile, complete: e.text, gaps: p.gaps });
      }
    }
    const u = repo.unassigned;
    if (u && (u.total > 0 || u.complete === false)) {
      if (u.total > 0) gapRows += 1;
      expectedRows.push({ repo: repo.id, nowhere: true, total: u.total, u });
    }
  }
  const name = path.basename(ws.file);
  check(`${name}: top gap count = rows with ✕ (${gapRows})`, model.gapCount === gapRows, `got ${model.gapCount}`);
  check(`${name}: target ${targets} / patterns ${patterns} exclude the nowhere rows`,
    model.targetCount === targets && model.patternCount === patterns, `got ${model.targetCount}/${model.patternCount}`);
  const list = logic.workspaceList(status).find((w) => norm(w.file ?? w.path ?? "") === norm(ws.file));
  check(`${name}: workspace list gap count = ${gapRows}`, list && list.gapCount === gapRows, JSON.stringify(list));

  // Rows in order: every non-hidden pattern row and the nowhere rows at each repository's end.
  const rowsSeen = model.rows.map((r) => ({ r, nowhere: r.cells[1].text === "（どこにも無い）" }));
  check(`${name}: row count = patterns + nowhere rows (${expectedRows.length})`, rowsSeen.length === expectedRows.length, `got ${rowsSeen.length}`);
  let mismatches = [];
  expectedRows.forEach((e, i) => {
    const got = rowsSeen[i];
    if (!got) { mismatches.push(`missing row ${i}`); return; }
    if (e.nowhere) {
      if (!got.nowhere) mismatches.push(`row ${i}: expected nowhere for ${e.repo}`);
      const want = e.total > 0 ? `✕ 漏れ ${e.total}` : "! 一部";
      if (!got.r.cells[14].text.startsWith(want)) mismatches.push(`row ${i}: nowhere ${got.r.cells[14].text} != ${want}`);
    } else {
      if (got.nowhere || got.r.patternProfile !== e.profile || got.r.unitPath !== e.unit) mismatches.push(`row ${i}: ${got.r.unitPath} ${got.r.patternProfile} != ${e.unit} ${e.profile}`);
      else if (got.r.cells[14].text !== e.complete) mismatches.push(`row ${i} ${e.unit} ${e.profile}: complete '${got.r.cells[14].text}' != '${e.complete}'`);
    }
  });
  check(`${name}: every row's 万全 cell and the nowhere rows' places`, mismatches.length === 0, mismatches.slice(0, 5).join(" | "));
  const nowhereFiltered = unfiltered.rows.filter((r) => r.cells[1].text === "（どこにも無い）").length;
  check(`${name}: "target only" keeps the nowhere rows`, nowhereFiltered === expectedRows.filter((e) => e.nowhere).length, `got ${nowhereFiltered}`);
}

// リポB in detail.
const repoB = raw.repos.find((r) => r.path.endsWith("リポB"));
const ws = raw.workspaces.find((w) => w.file.includes("〇〇開発"));
const model = logic.managementModel(status, ws.file);
const debug = model.rows.find((r) => r.repoId === repoB.id && r.unitPath === "B本体.sln" && r.patternProfile === "Debug|x64");
const debugGaps = repoB.units.find((u) => u.path === "B本体.sln").patterns.find((p) => p.profile === "Debug|x64").gaps;
const wantLine = ORDER.filter((k) => (debugGaps.kinds[k] ?? 0) > 0).map((k) => `${NAMES[k]} ${debugGaps.kinds[k].toLocaleString("en-US")}`).join("・");
const title = debug.cells[14].title ?? "";
check("Debug|x64: kinds in layer order with Japanese names", title.split("\n")[0] === wantLine, `got '${title.split("\n")[0]}' want '${wantLine}'`);
check("Debug|x64: unchecked lists 写し・clangd の DB・DB とビルドのずれ",
  /確かめていない/.test(title) && title.includes("写し") && title.includes("clangd の DB") && title.includes("DB とビルドのずれ"), title);
const release = model.rows.find((r) => r.repoId === repoB.id && r.unitPath === "B本体.sln" && r.patternProfile === "Release|x64");
const rt = release.cells[14].title ?? "";
check("Release|x64 (no index): '-' with the short-check kinds in the title",
  release.cells[14].text === "-" && rt.includes("索引が無い") && rt.includes("短い確かめで見つけたもの") && rt.includes("DB を作れないプロジェクト 1"), `${release.cells[14].text} / ${rt}`);
const nowhereB = model.rows.find((r) => r.repoId === repoB.id && r.cells[1].text === "（どこにも無い）");
check("リポB nowhere: ✕ 漏れ 47 with the two groups in the title",
  nowhereB && nowhereB.cells[14].text === "✕ 漏れ 47" && (nowhereB.cells[14].title ?? "").includes("どのプロジェクトにも無い 42") && (nowhereB.cells[14].title ?? "").includes("全部の構成でビルドから外した 5"),
  nowhereB && `${nowhereB.cells[14].text} / ${nowhereB.cells[14].title}`);
const headingB = model.headings.find((h) => h.repoId === repoB.id);
check("リポB heading: ・どこにも無い 47", headingB && headingB.text.includes("・どこにも無い 47"), headingB && headingB.text);
const picks = logic.patternQuickPickItems(status, repoB.id);
const pickRelease = picks.find((p) => p.unit === "B本体.sln" && p.profile === "Release|x64");
const pickDebug = picks.find((p) => p.unit === "B本体.sln" && p.profile === "Debug|x64");
const debugTotal = debugGaps.total.toLocaleString("en-US");
check(`quick pick: no ✕ for the pattern without index, ✕ 漏れ ${debugTotal} for Debug|x64 (its gaps.total)`,
  pickRelease && !pickRelease.description.includes("漏れ") && pickDebug && pickDebug.description.includes(`✕ 漏れ ${debugTotal}`),
  `${pickRelease?.description} / ${pickDebug?.description}`);
const active = repoB.units.flatMap((u) => u.patterns.map((p) => ({ u, p }))).find(({ p }) => p.active);
if (active) {
  const bar = logic.statusBarText(status, repoB.id);
  const e = expectedComplete(active.p);
  check(`status bar (${active.u.path} ${active.p.profile}) follows the same rule`, e.bad ? bar.includes(e.text) : !bar.includes("漏れ"), bar);
}
const failed = results.filter(([, ok]) => !ok).length;
console.log(`${results.length - failed}/${results.length} passed`);
process.exit(failed ? 1 : 0);
