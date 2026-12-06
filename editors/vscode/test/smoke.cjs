const { execFileSync } = require("node:child_process");
const { mkdirSync, readFileSync, rmSync, writeFileSync } = require("node:fs");
const { resolve } = require("node:path");
const { downloadAndUnzipVSCode, runTests } = require("@vscode/test-electron");

async function main() {
  const extensionRoot = resolve(__dirname, "..");
  const temporary = resolve(extensionRoot, ".tmp-smoke");
  mkdirSync(temporary, { recursive: true });
  const source = resolve(temporary, "stub.rs");
  const executable = resolve(temporary, process.platform === "win32" ? "repoprobe-stub.exe" : "repoprobe-stub");
  try {
    writeFileSync(source, [
      "use std::env;",
      "fn main() {",
      "    let args: Vec<String> = env::args().collect();",
      "    if args.get(1).map(String::as_str) == Some(\"status\") && args.get(2).map(String::as_str) == Some(\"--json\") {",
      "        print!(\"{}\", env::var(\"REPOPROBE_STUB_JSON\").expect(\"REPOPROBE_STUB_JSON\"));",
      "        return;",
      "    }",
      "    if args.get(1).map(String::as_str) == Some(\"prepare\") && args.iter().any(|arg| arg == \"--json\") {",
      "        eprintln!(\"prepare: checking\");",
      "        print!(\"{}\", env::var(\"REPOPROBE_STUB_PREPARE\").expect(\"REPOPROBE_STUB_PREPARE\"));",
      "        return;",
      "    }",
      "    eprintln!(\"unexpected arguments\");",
      "    std::process::exit(1);",
      "}"
    ].join("\n"), "utf8");
    execFileSync("rustc", [source, "-o", executable], { cwd: temporary, stdio: "inherit" });
    const json = readFileSync(resolve(__dirname, "fixtures", "status.json"), "utf8");
    const prepare = readFileSync(resolve(__dirname, "fixtures", "prepare.json"), "utf8");
    const vscodeExecutablePath = await downloadAndUnzipVSCode("1.100.0");
    await runTests({
      vscodeExecutablePath,
      extensionDevelopmentPath: extensionRoot,
      extensionTestsPath: resolve(__dirname, "smoke-suite.cjs"),
      launchArgs: ["--disable-workspace-trust", "--disable-gpu"],
      extensionTestsEnv: {
        ...process.env,
        REPOPROBE_STUB: executable,
        REPOPROBE_STUB_JSON: json,
        REPOPROBE_STUB_PREPARE: prepare
      }
    });
  } finally {
    rmSync(temporary, { recursive: true, force: true });
  }
}

main().catch((error) => {
  console.error(error);
  process.exitCode = 1;
});
