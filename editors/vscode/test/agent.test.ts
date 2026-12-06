import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import { join } from "node:path";
import test from "node:test";
import { PrepareReport, checkArgs, checkText, prepareArgs, reportText } from "../src/agent";

const report = JSON.parse(readFileSync(join(process.cwd(), "test", "fixtures", "prepare.json"), "utf8")) as PrepareReport;

test("prepare arguments name the open workspace unless the tool input names one", () => {
  assert.deepEqual(prepareArgs({}, "C:\\w\\a.code-workspace", false), ["prepare", "--workspace", "C:\\w\\a.code-workspace", "--json"]);
  assert.deepEqual(
    prepareArgs({ workspaceFile: "D:\\b.code-workspace", repository: "App", allPatterns: true, build: "never" }, "C:\\w\\a.code-workspace", true),
    ["prepare", "App", "--workspace", "D:\\b.code-workspace", "--all-patterns", "--build", "never", "--dry-run", "--json"]
  );
  assert.throws(() => prepareArgs({}, undefined, false), /No \.code-workspace is open/);
});

test("check arguments keep unit and profile together", () => {
  assert.deepEqual(checkArgs({ repository: "App" }), ["check", "App", "--json"]);
  assert.deepEqual(checkArgs({ repository: "App", unit: "App.sln", profile: "Debug|x64" }), ["check", "App", "App.sln", "Debug|x64", "--json"]);
  assert.throws(() => checkArgs({ repository: "App", unit: "App.sln" }), /together/);
});

test("the report text gives an agent the verdict, each repository and what is left", () => {
  const text = reportText(report);
  assert.match(text, /^repoprobe state \(nothing was run\):/);
  assert.match(text, /\[ready\] App \(App-1a2b3c\) C:\\work\\App/);
  assert.match(text, /pattern: App\.sln Debug\|x64 \(active\); other target patterns: 1/);
  assert.match(text, /clangd reads the right database: correct/);
  assert.match(text, /skipped Docs: no \.sln or \.slnx/);
  const notReady = reportText({
    ...report,
    dry_run: false,
    ready: false,
    tools: { ...report.tools, clangd: null },
    settings: [{ file: "C:\\work\\app.code-workspace", backup: "C:\\b\\app.code-workspace", changes: ["removed x"] }],
    next: ["clangd was not found"]
  });
  assert.match(notReady, /NOT READY/);
  assert.match(notReady, /clangd: NOT FOUND/);
  assert.match(notReady, /settings changed: C:\\work\\app\.code-workspace \(copy of the old file: C:\\b\\app\.code-workspace\)/);
  assert.match(notReady, /next: clangd was not found/);
});

test("check text lists at most the limit of files per kind", () => {
  const text = checkText({
    repo: "App-1a2b3c",
    unit: "App.sln",
    profile: "Debug|x64",
    gaps: { total: 3, kinds: { unindexed: 3, parse_errors: 0 }, checked: ["db", "index"], unchecked_kinds: [] },
    files: { unindexed: ["a.cpp", "b.cpp", "c.cpp"] }
  }, 2);
  assert.match(text, /gaps 3; checked db, index/);
  assert.match(text, /unindexed: 3\n {2}a\.cpp\n {2}b\.cpp\n {2}\.\.\. 1 more/);
  assert.doesNotMatch(text, /parse_errors/);
});
