// Renders the management screen with the detail open and the extension's own checkResult message
// (collectCheckGroups / collectUnassigned from the compiled extension, vscode stubbed), for a screenshot.
// node tests/accept/stage3b2-render.cjs <editors/vscode> <status.json> <check-pattern.json> <check-repo.json> <manage.html from test/render-webview.cjs> <out dir>
const fs = require("node:fs");
const path = require("node:path");
const Module = require("node:module");

const [extDir, statusFile, checkPatternFile, checkRepoFile, manageHtml, outDir] = process.argv.slice(2);
const stub = new Proxy(function () {}, {
  get: (_t, key) => (key === "__esModule" ? true : stub),
  apply: () => stub,
  construct: () => stub
});
const originalLoad = Module._load;
Module._load = function (request, parent, isMain) {
  if (request === "vscode") return stub;
  return originalLoad.call(this, request, parent, isMain);
};
const source = fs.readFileSync(path.join(extDir, "out", "src", "extension.js"), "utf8") +
  "\nmodule.exports.__test = { collectCheckGroups, collectUnassigned };\n";
const m = new Module(path.join(extDir, "out", "src", "extension-under-test.js"));
m.filename = path.join(extDir, "out", "src", "extension-under-test.js");
m.paths = Module._nodeModulePaths(path.dirname(m.filename));
m._compile(source, m.filename);
const { collectCheckGroups, collectUnassigned } = m.exports.__test;

const status = JSON.parse(fs.readFileSync(statusFile, "utf8"));
const repoB = status.repos.find((r) => r.path.endsWith("リポB"));
const pattern = collectCheckGroups(JSON.parse(fs.readFileSync(checkPatternFile, "utf8")), repoB.path);
const repo = collectUnassigned(JSON.parse(fs.readFileSync(checkRepoFile, "utf8")), repoB.path);
fs.mkdirSync(outDir, { recursive: true });
fs.writeFileSync(path.join(outDir, "check-messages.json"), JSON.stringify({ pattern, repo }, null, 2), "utf8");

const html = fs.readFileSync(manageHtml, "utf8");
function page(name, rowKey, message) {
  const script = `<script>setTimeout(() => {
  const rows = [...document.querySelectorAll(".repository-table tbody tr")];
  const target = rows.find((tr) => tr.textContent.includes(${JSON.stringify(rowKey.unit)}) && tr.textContent.includes(${JSON.stringify(rowKey.text)}));
  target?.dispatchEvent(new KeyboardEvent("keydown", { key: "Enter", bubbles: true }));
  window.postMessage(${JSON.stringify(message)}, "*");

}, 200);</script></body>`;
  fs.writeFileSync(path.join(outDir, name), html.replace("</body>", script), "utf8");
}
// Pattern row: B本体.sln Debug|x64 (the first row of B本体.sln shows the unit name and ✕ 漏れ 13).
page("check-pattern.html", { unit: "x64", text: "✕ 漏れ 13" },
  { type: "checkResult", repoId: repoB.id, unitPath: "B本体.sln", patternProfile: "Debug|x64", ...pattern });
page("check-nowhere.html", { unit: "（どこにも無い）", text: "✕ 漏れ 47" },
  { type: "checkResult", repoId: repoB.id, ...repo });
console.log("groups", pattern.groups.map((g) => `${g.name} ${g.count} items ${g.items.length}`).join(" | "));
console.log("unchecked", pattern.unchecked, "| checked", pattern.checked);
console.log("nowhere", repo.unassignedGroups.map((g) => `${g.name} ${g.count} folders ${g.folders.map((f) => `${f.name}${f.count}`).join(",")}`).join(" | "));
