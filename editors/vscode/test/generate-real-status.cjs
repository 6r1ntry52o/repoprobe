const { execFileSync } = require("node:child_process");
const { existsSync, mkdirSync, readdirSync, rmSync, writeFileSync } = require("node:fs");
const { resolve } = require("node:path");

const extensionRoot = resolve(__dirname, "..");
const repoRoot = resolve(extensionRoot, "..", "..");
const output = resolve(process.argv[2] || resolve(extensionRoot, ".tmp-real-status"));
const markerName = ".repoprobe-real-status";
if (output === repoRoot || output === extensionRoot) throw new Error("unsafe output path");
if (existsSync(output)) {
  const entries = readdirSync(output);
  if (entries.length > 0 && !entries.includes(markerName)) {
    throw new Error(`refusing to delete unmarked non-empty output folder: ${output}`);
  }
}
rmSync(output, { recursive: true, force: true });
mkdirSync(output, { recursive: true });
writeFileSync(resolve(output, markerName), "created by test/generate-real-status.cjs\n", "utf8");
const repoprobe = process.env.REPOPROBE_BINARY || resolve(repoRoot, "target", "debug", process.platform === "win32" ? "repoprobe.exe" : "repoprobe");
const lazymsbuild = process.env.REPOPROBE_LAZYMSBUILD;
if (!lazymsbuild) throw new Error("REPOPROBE_LAZYMSBUILD is required");

const fixture = resolve(output, "messy");
const home = resolve(output, "home");
const lazyState = resolve(output, "lazy-state");
const lazyConfig = resolve(output, "lazy-config");
const mixencHome = resolve(output, "mixenc");
mkdirSync(lazyConfig, { recursive: true });
writeFileSync(resolve(lazyConfig, "config.toml"), '[clangd]\nindex = "shared"\n', "utf8");

const env = {
  ...process.env,
  REPOPROBE_HOME: home,
  REPOPROBE_LAZYMSBUILD: lazymsbuild,
  LAZYMSBUILD_STATE_DIR: lazyState,
  LAZYMSBUILD_CONFIG_DIR: lazyConfig,
  MIXENC_HOME: mixencHome
};
execFileSync("python", ["-I", resolve(repoRoot, "tests", "fixtures", "messy", "gen.py"), "--out", fixture, "--scale", "small"], { cwd: repoRoot, env, stdio: "inherit" });
for (const workspace of ["〇〇開発.code-workspace", "✕✕開発.code-workspace"]) {
  execFileSync(repoprobe, ["workspace", "add", resolve(fixture, "ws", workspace)], { cwd: repoRoot, env, stdio: "inherit" });
}
const json = execFileSync(repoprobe, ["status", "--json"], { cwd: repoRoot, env, encoding: "utf8" });
const destination = resolve(output, "status.json");
writeFileSync(destination, json, "utf8");
process.stdout.write(`${destination}\n`);
