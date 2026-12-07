#![cfg(windows)]

use serde_json::Value;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};
use tempfile::tempdir;

fn json(output: Output) -> Value {
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    serde_json::from_slice(&output.stdout).unwrap()
}

struct Fixture {
    _temp: tempfile::TempDir,
    home: PathBuf,
    repo: PathBuf,
    workspace: PathBuf,
    lazy: PathBuf,
    clangd: PathBuf,
    database: PathBuf,
    calls: PathBuf,
}

impl Fixture {
    fn new(mode: &str) -> Self {
        let temp = tempdir().unwrap();
        let home = temp.path().join("home");
        let repo = temp.path().join("repo");
        let profile = temp.path().join("profile");
        fs::create_dir_all(&repo).unwrap();
        fs::create_dir_all(&profile).unwrap();
        let source = repo.join("main.cpp");
        fs::write(repo.join("Demo.sln"), b"").unwrap();
        fs::write(&source, b"int main() { return 0; }\n").unwrap();
        let database = profile.join("compile_commands.json");
        fs::write(
            &database,
            serde_json::to_vec(&serde_json::json!([{
                "directory": repo,
                "file": source,
                "arguments": []
            }]))
            .unwrap(),
        )
        .unwrap();
        let status_file = temp.path().join("lazy-status.json");
        fs::write(
            &status_file,
            serde_json::to_vec(&serde_json::json!({
                "solutions": [{
                    "path": repo.join("Demo.sln"),
                    "profiles": [{
                        "profile": "Debug|x64",
                        "active": true,
                        "database_exists": true,
                        "entries": 1,
                        "coverage": {"covered": 1, "total": 1},
                        "stale": 0,
                        "folder": profile
                    }]
                }]
            }))
            .unwrap(),
        )
        .unwrap();
        let lazy_script = temp.path().join("lazy.ps1");
        fs::write(
            &lazy_script,
            r#"
if ($args -contains '--version') { 'lazymsbuild fake'; exit 0 }
if ($args -contains 'status') { Get-Content -Raw $env:REPOPROBE_FAKE_STATUS; exit 0 }
if ($args -contains 'check') { Write-Output '[{"profile":"Debug|x64","database_exists":true,"coverage":{"covered":1,"total":1,"missing":[]},"stale":[],"unreadable":{},"projects":[]}]'; exit 1 }
if ($args -contains 'path') { ConvertTo-Json -Compress @{solution=$env:REPOPROBE_FAKE_SOLUTION;profile="Debug|x64"}; exit 0 }
throw "unexpected lazy arguments: $args"
"#,
        )
        .unwrap();
        let lazy = cmd_script(temp.path(), "lazy.cmd", &lazy_script);
        let calls = temp.path().join("clangd-calls.txt");
        let clangd_script = temp.path().join("clangd.ps1");
        fs::write(
            &clangd_script,
            r#"
if ($args -contains '--version') { 'clangd version 23.1 fake'; exit 0 }
Add-Content -LiteralPath $env:REPOPROBE_FAKE_CLANGD_CALLS -Value (($args -join ' '))
if ($env:REPOPROBE_FAKE_CLANGD_MODE -eq 'correct') {
  [Console]::Error.WriteLine("I[15:21:35.455] Loaded compilation database from $env:REPOPROBE_FAKE_DATABASE")
  exit 0
}
if ($env:REPOPROBE_FAKE_CLANGD_MODE -eq 'wrong') {
  [Console]::Error.WriteLine("I[15:21:35.455] Loaded compilation database from $env:REPOPROBE_FAKE_OTHER_DATABASE")
  exit 0
}
[Console]::Error.WriteLine("I[15:21:35.455] Failed to find compilation database for C:\repo\main.cpp")
[Console]::Error.WriteLine("I[15:21:35.455] Generic fallback command is: clang-cl C:\repo\main.cpp")
exit 0
"#,
        )
        .unwrap();
        let clangd = cmd_script(temp.path(), "clangd.cmd", &clangd_script);
        let workspace = temp.path().join("editor.code-workspace");
        fs::write(
            &workspace,
            serde_json::to_vec(&serde_json::json!({
                "folders": [{"name": "Repo", "path": repo}],
                "settings": {
                    "clangd.path": clangd,
                    "clangd.arguments": [
                        "--compile-commands-dir=${workspaceFolder}",
                        "${workspaceFolder:Repo}",
                        "${userHome}"
                    ]
                }
            }))
            .unwrap(),
        )
        .unwrap();
        let fixture = Self {
            _temp: temp,
            home,
            repo,
            workspace,
            lazy,
            clangd,
            database: database.clone(),
            calls,
        };
        fs::write(fixture._temp.path().join("mode"), mode).unwrap();
        fixture
            .base_command()
            .arg("workspace")
            .arg("add")
            .arg(&fixture.workspace)
            .output()
            .unwrap();
        fixture
    }

    fn base_command(&self) -> Command {
        let mut command = Command::new(env!("CARGO_BIN_EXE_repoprobe"));
        command
            .env("REPOPROBE_HOME", &self.home)
            .env("REPOPROBE_LAZYMSBUILD", &self.lazy)
            .env("REPOPROBE_CLANGD", &self.clangd)
            .env(
                "REPOPROBE_FAKE_STATUS",
                self._temp.path().join("lazy-status.json"),
            )
            .env("REPOPROBE_FAKE_SOLUTION", self.repo.join("Demo.sln"))
            .env("REPOPROBE_FAKE_CLANGD_CALLS", &self.calls)
            .env("REPOPROBE_FAKE_DATABASE", &self.database)
            .env(
                "REPOPROBE_FAKE_OTHER_DATABASE",
                self._temp.path().join("other/compile_commands.json"),
            )
            .env(
                "REPOPROBE_FAKE_CLANGD_MODE",
                fs::read_to_string(self._temp.path().join("mode")).unwrap(),
            );
        command
    }

    fn status(&self, refresh: bool) -> Value {
        let mut command = self.base_command();
        command.args(["status", "--json"]);
        if refresh {
            command.arg("--refresh");
        }
        json(command.output().unwrap())
    }
}

fn cmd_script(folder: &Path, name: &str, script: &Path) -> PathBuf {
    let command = folder.join(name);
    fs::write(
        &command,
        format!(
            "@powershell.exe -NoProfile -ExecutionPolicy Bypass -File \"{}\" %*\r\n",
            script.display()
        ),
    )
    .unwrap();
    command
}

#[test]
fn fake_clangd_reports_correct_wrong_and_no_database_and_is_cached() {
    for (mode, expected_state, expected_reason) in [
        ("correct", "correct", Value::Null),
        (
            "wrong",
            "wrong",
            Value::String("other_database".to_string()),
        ),
        (
            "no_database",
            "wrong",
            Value::String("no_database".to_string()),
        ),
    ] {
        let fixture = Fixture::new(mode);
        let first = fixture.status(false);
        let clangd = &first["repos"][0]["clangd"];
        assert_eq!(clangd["state"], expected_state, "{mode}");
        assert_eq!(clangd["reason"], expected_reason, "{mode}");
        assert_eq!(
            clangd["expected"],
            fixture.database.to_string_lossy().as_ref()
        );
        let checked = first["repos"][0]["units"][0]["patterns"][0]["gaps"]["checked"]
            .as_array()
            .unwrap();
        assert!(checked.iter().any(|layer| layer == "clangd"));
        assert_eq!(
            first["repos"][0]["units"][0]["patterns"][0]["gaps"]["kinds"]["clangd_wrong_database"]
                .as_u64()
                .unwrap_or(0),
            u64::from(expected_state == "wrong")
        );
        let second = fixture.status(true);
        assert_eq!(first["repos"][0]["clangd"], second["repos"][0]["clangd"]);
        let calls = fs::read_to_string(&fixture.calls).unwrap();
        assert_eq!(calls.lines().count(), 1, "cache missed for {mode}");
        assert!(calls.contains("--check-locations=false"));
    }
    let fixture = Fixture::new("correct");
    let status = fixture.status(false);
    let arguments = status["repos"][0]["clangd"]["arguments"]
        .as_array()
        .unwrap();
    assert!(arguments.iter().any(|arg| {
        arg.as_str()
            .is_some_and(|arg| arg.starts_with("--compile-commands-dir=") && arg.contains("repo"))
    }));
    assert!(arguments.iter().any(|arg| {
        arg.as_str()
            .unwrap()
            .contains(&fixture.repo.to_string_lossy().to_string())
    }));
}

#[test]
fn status_distinguishes_missing_clangd_path_and_missing_entry() {
    let fixture = Fixture::new("correct");
    let write_settings = |path: &str, arguments: Value| {
        fs::write(
            &fixture.workspace,
            serde_json::to_vec(&serde_json::json!({
                "folders": [{"name": "Repo", "path": fixture.repo}],
                "settings": {
                    "clangd.path": path,
                    "clangd.arguments": arguments
                }
            }))
            .unwrap(),
        )
        .unwrap();
    };
    write_settings("C:\\missing\\clangd.exe", serde_json::json!([]));
    let status = fixture.status(false);
    assert_eq!(
        status["repos"][0]["clangd"]["reason"],
        "clangd_path_missing"
    );
    write_settings("C:\\missing\\mixenc.exe", serde_json::json!(["clangd"]));
    let status = fixture.status(false);
    assert_eq!(status["repos"][0]["clangd"]["reason"], "entry_missing");
}

#[test]
fn real_clangd_detects_a_workspace_database_for_the_other_repository() {
    let Some(real_clangd) = std::env::var_os("REPOPROBE_CLANGD").map(PathBuf::from) else {
        eprintln!("skipped: REPOPROBE_CLANGD is not set");
        return;
    };
    let temp = tempdir().unwrap();
    let home = temp.path().join("home");
    let one = temp.path().join("one");
    let two = temp.path().join("two");
    let one_db = temp.path().join("one-db");
    let two_db = temp.path().join("two-db");
    for repo in [&one, &two] {
        fs::create_dir_all(repo).unwrap();
        fs::write(repo.join("Demo.sln"), b"").unwrap();
        fs::write(repo.join("main.cpp"), b"int main() { return 0; }\n").unwrap();
    }
    for (database, repo) in [(&one_db, &one), (&two_db, &two)] {
        fs::create_dir_all(database).unwrap();
        fs::write(
            database.join("compile_commands.json"),
            serde_json::to_vec(&serde_json::json!([{
                "directory": repo,
                "file": repo.join("main.cpp"),
                "command": "clang-cl /nologo /c main.cpp"
            }]))
            .unwrap(),
        )
        .unwrap();
    }
    let lazy_script = temp.path().join("real-lazy.ps1");
    fs::write(
        &lazy_script,
        r#"
if ($args -contains '--version') { 'lazymsbuild fake'; exit 0 }
$at = [Array]::IndexOf($args, '-C')
$repo = $args[$at + 1]
$db = if ($repo -like '*\one') { $env:REPOPROBE_REAL_ONE_DB } else { $env:REPOPROBE_REAL_TWO_DB }
if ($args -contains 'status') {
  ConvertTo-Json -Depth 8 -Compress @{
    solutions=@(@{
      path=(Join-Path $repo 'Demo.sln')
      profiles=@(@{
        profile='Debug|x64'; active=$true; database_exists=$true; entries=1
        coverage=@{covered=1;total=1}; stale=0; folder=$db
      })
    })
  }
  exit 0
}
if ($args -contains 'path') {
  ConvertTo-Json -Compress @{solution=(Join-Path $repo 'Demo.sln');profile='Debug|x64'}
  exit 0
}
if ($args -contains 'check') {
  ConvertTo-Json -Compress @(
    @{profile='Debug|x64';database_exists=$true;coverage=@{covered=1;total=1;missing=@()};stale=@();unreadable=@{};projects=@()}
  )
  exit 1
}
throw "unexpected lazy arguments: $args"
"#,
    )
    .unwrap();
    let lazy = cmd_script(temp.path(), "real-lazy.cmd", &lazy_script);
    let workspace = temp.path().join("real.code-workspace");
    fs::write(
        &workspace,
        serde_json::to_vec(&serde_json::json!({
            "folders": [{"path": one}, {"path": two}],
            "settings": {
                "clangd.path": real_clangd,
                "clangd.arguments": [
                    format!("--compile-commands-dir={}", one_db.display())
                ]
            }
        }))
        .unwrap(),
    )
    .unwrap();
    let configure = || {
        let mut command = Command::new(env!("CARGO_BIN_EXE_repoprobe"));
        command
            .env("REPOPROBE_HOME", &home)
            .env("REPOPROBE_LAZYMSBUILD", &lazy)
            .env("REPOPROBE_CLANGD", &real_clangd)
            .env("REPOPROBE_REAL_ONE_DB", &one_db)
            .env("REPOPROBE_REAL_TWO_DB", &two_db);
        command
    };
    let added = configure()
        .args(["workspace", "add"])
        .arg(&workspace)
        .output()
        .unwrap();
    assert!(
        added.status.success(),
        "{}",
        String::from_utf8_lossy(&added.stderr)
    );
    let status = json(configure().args(["status", "--json"]).output().unwrap());
    let repo = |path: &Path| {
        status["repos"]
            .as_array()
            .unwrap()
            .iter()
            .find(|repo| Path::new(repo["path"].as_str().unwrap()) == path)
            .unwrap()
    };
    assert_eq!(repo(&one)["clangd"]["state"], "correct");
    assert_eq!(repo(&two)["clangd"]["state"], "wrong");
    assert_eq!(repo(&two)["clangd"]["reason"], "other_database");
}
