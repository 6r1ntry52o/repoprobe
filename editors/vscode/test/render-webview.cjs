// Renders the repoprobe webview outside VS Code for a screenshot.
// node test/render-webview.cjs <extension dir> <status.json> <out dir> <workspace file>
// Then: msedge --headless=new --screenshot=<png> --window-size=1800,1300 file:///<out dir>/manage.html
// Writes list.html and manage.html: the extension's own CSS and JS, a stub acquireVsCodeApi, the
// VS Code Dark Modern colours, and the state message the extension would post.
const fs = require("node:fs");
const path = require("node:path");

const [extDir, statusFile, outDir, workspaceFile] = process.argv.slice(2);
const logic = require(path.resolve(extDir, "out", "src", "logic.js"));
const status = logic.parseStatus(fs.readFileSync(statusFile, "utf8"));

// strings(): the extension maps keys to vscode.l10n.t("English"); read that mapping from its source.
const source = fs.readFileSync(path.join(extDir, "src", "extension.ts"), "utf8");
const bundle = JSON.parse(fs.readFileSync(path.join(extDir, "l10n", "bundle.l10n.ja.json"), "utf8"));
const strings = {};
for (const match of source.matchAll(/(\w+): vscode\.l10n\.t\("([^"]+)"\)/g)) {
  strings[match[1]] = bundle[match[2]] ?? match[2];
}

const theme = `
:root {
  --vscode-font-family: "Segoe UI", "Yu Gothic UI", sans-serif; --vscode-font-size: 13px;
  --vscode-editor-font-family: Consolas, "MS Gothic", monospace;
  --vscode-foreground: #cccccc; --vscode-editor-background: #1f1f1f; --vscode-descriptionForeground: #9d9d9d;
  --vscode-button-background: #0078d4; --vscode-button-foreground: #ffffff; --vscode-button-border: #ffffff12;
  --vscode-button-hoverBackground: #026ec1; --vscode-button-secondaryBackground: #313131;
  --vscode-button-secondaryForeground: #cccccc; --vscode-button-secondaryHoverBackground: #3c3c3c;
  --vscode-badge-background: #616161; --vscode-badge-foreground: #f8f8f8; --vscode-charts-purple: #b180d7;
  --vscode-editorWarning-foreground: #cca700; --vscode-errorForeground: #f85149; --vscode-focusBorder: #0078d4;
  --vscode-input-background: #313131; --vscode-input-border: #3c3c3c; --vscode-input-foreground: #cccccc;
  --vscode-inputValidation-errorBackground: #5a1d1d; --vscode-inputValidation-errorBorder: #be1100;
  --vscode-list-activeSelectionBackground: #04395e; --vscode-list-activeSelectionForeground: #ffffff;
  --vscode-list-hoverBackground: #2a2d2e; --vscode-panel-border: #2b2b2b; --vscode-progressBar-background: #0078d4;
  --vscode-sideBar-background: #181818; --vscode-sideBar-foreground: #cccccc; --vscode-testing-iconPassed: #73c991;
  --vscode-textBlockQuote-background: #2b2b2b; --vscode-textLink-activeForeground: #4daafc;
  --vscode-textLink-foreground: #4daafc;
}
body { background: #1f1f1f; }`;

const css = fs.readFileSync(path.join(extDir, "media", "webview.css"), "utf8");
const js = fs.readFileSync(path.join(extDir, "media", "webview.js"), "utf8");

function page(name, message, afterRender) {
  const html = `<!doctype html><html><head><meta charset="utf-8"><style>${theme}\n${css}</style></head>
<body><div id="app"></div>
<script>window.acquireVsCodeApi = () => ({ postMessage: () => {} });</script>
<script>${js}</script>
<script>window.postMessage(${JSON.stringify(message)}, "*");
setTimeout(() => { ${afterRender || ""} }, 50);</script>
</body></html>`;
  fs.writeFileSync(path.join(outDir, name), html, "utf8");
}

fs.mkdirSync(outDir, { recursive: true });
const orphans = status.orphans.map((orphan) => ({ ...orphan, sizeText: logic.formatSize(orphan.size) }));
const orphanTotal = logic.formatSize(status.orphans.reduce((total, orphan) => total + orphan.size, 0));
const jobs = status.jobs ?? [];
// The extension's state message: the model without jobs, and the jobs laid over it (jobOverlay).
const common = { type: "state", revision: "1", strings, error: undefined, notice: undefined, loading: false };
page("list.html", {
  ...common, screen: "list", jobs: [], overlay: {},
  data: { workspaceRows: logic.workspaceList(status, workspaceFile), orphans, orphanTotal, model: undefined }
}, `document.querySelector(".orphan-summary button")?.click();`);
for (const [name, filters] of [["manage.html", { targetOnly: false, showHidden: false }], ["manage-hidden.html", { targetOnly: false, showHidden: true }]]) {
  const model = logic.managementModel(status, workspaceFile, filters, []);
  page(name, {
    ...common, screen: "management",
    jobs: logic.jobBandRows(status, jobs),
    overlay: logic.jobOverlay(model.rows, jobs),
    data: { workspaceRows: [], orphans, orphanTotal, model }
  });
}
console.log("strings", Object.keys(strings).length, "->", outDir);
