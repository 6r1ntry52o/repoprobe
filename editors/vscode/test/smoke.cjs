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
      "    if args.get(1).map(String::as_str) == Some(\"jobs\") {",
      "        print!(\"{}\", env::var(\"REPOPROBE_STUB_JOBS\").unwrap_or_else(|_| \"[]\".to_string()));",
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
    // A running build whose lazymsbuild writes a log: the extension follows it in a terminal.
    const liveLog = resolve(temporary, "build.log");
    writeFileSync(liveLog, "1>Build started\n", "utf8");
    const jobs = JSON.stringify([{
      format_version: 1, id: "smoke-build", kind: "build", repo: "App-1a2b3c", unit: "App.sln", profile: "Debug|x64",
      state: "running", created_at: "2026-12-07T10:00:00+09:00", started_at: "2026-12-07T10:00:01+09:00",
      finished_at: null, progress: { percentage: null, message: "1>Build started" }, result: null, error: null,
      log: resolve(temporary, "job.log"), live_log: liveLog
    }]);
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
        REPOPROBE_STUB_PREPARE: prepare,
        REPOPROBE_STUB_JOBS: jobs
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
