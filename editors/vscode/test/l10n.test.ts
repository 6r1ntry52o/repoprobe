import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import { join } from "node:path";
import test from "node:test";

const root = process.cwd();
const packageJson = JSON.parse(readFileSync(join(root, "package.json"), "utf8"));
const extension = readFileSync(join(root, "src", "extension.ts"), "utf8");
const japanese = JSON.parse(readFileSync(join(root, "l10n", "bundle.l10n.ja.json"), "utf8"));

test("extension localizations cover exactly the webview strings", () => {
  assert.equal(packageJson.l10n, "./l10n");
  const extensionKeys = new Set(
    [...extension.matchAll(/vscode\.l10n\.t\("([^"]+)"/g)].map((match) => match[1]!)
  );
  const bundleKeys = new Set(Object.keys(japanese));
  assert.deepEqual(
    [...extensionKeys].filter((key) => !bundleKeys.has(key)),
    []
  );
  assert.deepEqual(
    [...bundleKeys].filter((key) => !extensionKeys.has(key)),
    []
  );
});
