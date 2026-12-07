#![cfg(windows)]

use repoprobe::model::{FORMAT_VERSION, RepoSettings};
use serde_json::Value;
use std::collections::BTreeMap;
use std::fs;
use std::path::PathBuf;
use std::process::{Command, Output};
use std::thread;
use std::time::{Duration, Instant};
use tempfile::tempdir;

struct Fixture {
    _temp: tempfile::TempDir,
    home: PathBuf,
    repo: PathBuf,
    lazy: PathBuf,
    pid_file: PathBuf,
    calls_file: PathBuf,
}

impl Fixture {
    fn new() -> Self {
        let temp = tempdir().unwrap();
        let home = temp.path().join("home");
        let repo = temp.path().join("repository");
        fs::create_dir_all(home.join("settings")).unwrap();
        fs::create_dir_all(home.join("repos/repo/cache")).unwrap();
        fs::create_dir_all(home.join("run/jobs")).unwrap();
        fs::create_dir_all(&repo).unwrap();
        fs::write(repo.join("Demo.sln"), "").unwrap();
        fs::write(repo.join("Demo.cpp"), "int main() { return 0; }\n").unwrap();
        let settings = RepoSettings {
            format_version: FORMAT_VERSION,
            id: "repo".to_string(),
            path: repo.to_string_lossy().replace('/', "\\"),
            skip_folders: Vec::new(),
            units: BTreeMap::new(),
            patterns: BTreeMap::new(),
            seen: vec!["Demo.sln|Debug|x64".to_string()],
            hooks: None,
        };
        fs::write(
            home.join("settings/repo.json"),
            serde_json::to_vec_pretty(&settings).unwrap(),
        )
        .unwrap();
        let status = serde_json::json!({
            "solutions": [{
                "path": repo.join("Demo.sln"),
                "profiles": [{
                    "profile": "Debug|x64",
                    "active": false,
                    "database_exists": false,
                    "entries": 0,
                    "coverage": {"covered": 0, "total": 0},
                    "folder": temp.path().join("profiles/Debug-x64")
                }]
            }]
        })
        .to_string();
        let ps1 = temp.path().join("fake-lazymsbuild.ps1");
        let pid_file = temp.path().join("fake-child.pid");
        let calls_file = temp.path().join("fake-calls.log");
        fs::write(
            &ps1,
            format!(
                r#"
$Arguments = @($args)
($Arguments -join ' ') | Add-Content -Encoding utf8 $env:REPOPROBE_FAKE_CALLS
if ($Arguments -contains '--version') {{ Write-Output 'fake lazymsbuild 1'; exit 0 }}
if ($Arguments -contains 'status') {{ Write-Output '{status}'; exit 0 }}
if ($Arguments -contains 'path') {{
  if ($env:REPOPROBE_FAKE_STATE) {{
    @{{solution={solution}; profile='Debug|x64'; state=$env:REPOPROBE_FAKE_STATE}} | ConvertTo-Json -Compress
    exit 0
  }}
  Write-Output '{{"solution":{solution},"profile":"Debug|x64","state":"{{}}"}}'
  exit 0
}}
if ($Arguments -contains 'switch') {{
  if ($env:REPOPROBE_FAKE_SWITCH_REFUSE -eq '1') {{
    if ($env:REPOPROBE_FAKE_SWITCH_PER_CONFIGURATION -eq '1') {{
      Write-Output '{{"solution":{solution},"profile":"Debug|x64","database":"C:\\state\\compile_commands.json","database_exists":true,"published":null,"clangd_config":"C:\\state\\clangd.json","clangd_config_error":null,"index":"per-configuration","restart_clangd":true}}'
      exit 1
    }}
    Write-Output '{{"solution":{solution},"profile":"Debug|x64","database":"C:\\state\\compile_commands.json","database_exists":true,"published":null,"clangd_config":null,"clangd_config_error":"config warning","index":"shared","restart_clangd":false}}'
    exit 1
  }}
  Write-Output '{{"solution":{solution},"profile":"Debug|x64","database":"C:\\state\\compile_commands.json","database_exists":true,"published":"C:\\repo\\compile_commands.json","clangd_config":"C:\\state\\clangd.json","clangd_config_error":null,"index":null,"restart_clangd":true}}'
  exit 0
}}
if (-not ($Arguments -contains 'sync') -and -not ($Arguments -contains 'build')) {{ Write-Error 'unexpected fake lazymsbuild command'; exit 1 }}
if ($env:REPOPROBE_FAKE_OLD -eq '1') {{ Write-Error 'unknown argument --keep-active'; exit 2 }}
$PID | Out-File -Encoding ascii $env:REPOPROBE_FAKE_PID
if ($env:REPOPROBE_FAKE_STATE) {{
  $parent = (Get-CimInstance Win32_Process -Filter "ProcessId=$PID").ParentProcessId
  $log = Join-Path $env:REPOPROBE_FAKE_STATE 'run.log'
  [IO.File]::WriteAllText($log, "building step 1`r`n")
  [IO.File]::WriteAllText((Join-Path $env:REPOPROBE_FAKE_STATE 'status.json'), (@{{pid=[int]$parent; log=$log}} | ConvertTo-Json -Compress))
}}
if ($env:REPOPROBE_FAKE_FAST -eq '1') {{ Start-Sleep -Milliseconds 100 }} else {{ Start-Sleep -Milliseconds 5000 }}
if ($env:REPOPROBE_FAKE_FAIL -eq '1') {{ Write-Error 'fake failure'; exit 1 }}
if ($env:REPOPROBE_FAKE_PUBLISH_REFUSAL -eq '1') {{
  Write-Output '{{"state":"succeeded","exit_code":1,"errors":0,"warnings":0,"entries":4,"published":false,"publish_error":"foreign database","notes":[],"log":null}}'
  exit 1
}}
if ($env:REPOPROBE_FAKE_JSON_FAILED -eq '1') {{
  Write-Output '{{"state":"failed","exit_code":0,"errors":1,"warnings":0,"entries":null,"published":null,"publish_error":null,"notes":[],"log":null}}'
  exit 0
}}
Write-Output '{{"state":"succeeded","exit_code":0,"errors":0,"warnings":2,"entries":4,"notes":["done"],"log":null}}'
"#,
                status = status.replace('\'', "''"),
                solution = serde_json::to_string(&repo.join("Demo.sln")).unwrap(),
            ),
        )
        .unwrap();
        let lazy = temp.path().join("fake-lazymsbuild.cmd");
        fs::write(
            &lazy,
            format!(
                "@powershell.exe -NoProfile -ExecutionPolicy Bypass -File \"{}\" %*\r\n",
                ps1.display()
            ),
        )
        .unwrap();
        Self {
            _temp: temp,
            home,
            repo,
            lazy,
            pid_file,
            calls_file,
        }
    }

    fn command(&self) -> Command {
        let mut command = Command::new(env!("CARGO_BIN_EXE_repoprobe"));
        command
            .env("REPOPROBE_HOME", &self.home)
            .env("REPOPROBE_LAZYMSBUILD", &self.lazy)
            .env("REPOPROBE_FAKE_PID", &self.pid_file)
            .env("REPOPROBE_FAKE_CALLS", &self.calls_file);
        command
    }

    fn warm_lazy_cache(&self) {
        let folder = self._temp.path().join("profiles/Debug-x64");
        let cache = serde_json::json!({
            "key": "warm",
            "database_key": "warm",
            "status": {
                "solutions": [{
                    "path": self.repo.join("Demo.sln"),
                    "profiles": [{
                        "profile": "Debug|x64",
                        "active": false,
                        "database_exists": false,
                        "entries": 0,
                        "coverage": {"covered": 0, "total": 0},
                        "folder": folder
                    }]
                }]
            },
            "path": null
        });
        fs::write(
            self.home.join("repos/repo/cache/lazymsbuild.json"),
            serde_json::to_vec_pretty(&cache).unwrap(),
        )
        .unwrap();
    }

    fn output(&self, args: &[&str]) -> Output {
        self.command().args(args).output().unwrap()
    }

    fn queue_output(&self, args: &[&str]) -> Output {
        let stdout_path = self.home.join("parent.stdout");
        let stderr_path = self.home.join("parent.stderr");
        let stdout = fs::File::create(&stdout_path).unwrap();
        let stderr = fs::File::create(&stderr_path).unwrap();
        let mut child = self
            .command()
            .args(args)
            .stdout(stdout)
            .stderr(stderr)
            .spawn()
            .unwrap();
        let deadline = Instant::now() + Duration::from_secs(2);
        let status = loop {
            if let Some(status) = child.try_wait().unwrap() {
                break status;
            }
            assert!(Instant::now() < deadline, "queueing parent did not exit");
            thread::sleep(Duration::from_millis(20));
        };
        Output {
            status,
            stdout: fs::read(stdout_path).unwrap(),
            stderr: fs::read(stderr_path).unwrap(),
        }
    }
}

fn successful(output: Output) -> Value {
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    serde_json::from_slice(&output.stdout).unwrap()
}

fn wait_for_job(fixture: &Fixture, id: &str, state: &str) -> Value {
    let deadline = Instant::now() + Duration::from_secs(15);
    loop {
        let jobs = successful(fixture.output(&["jobs", "--all", "--json"]))
            .as_array()
            .unwrap()
            .clone();
        if let Some(job) = jobs.into_iter().find(|job| job["id"] == id)
            && job["state"] == state
        {
            return job;
        }
        if Instant::now() >= deadline {
            let latest = successful(fixture.output(&["jobs", "--all", "--json"]));
            panic!("job {id} did not reach {state}: {latest}");
        }
        thread::sleep(Duration::from_millis(100));
    }
}

fn process_alive(pid: u32) -> bool {
    #[link(name = "Kernel32")]
    unsafe extern "system" {
        fn OpenProcess(access: u32, inherit: i32, pid: u32) -> *mut std::ffi::c_void;
        fn CloseHandle(handle: *mut std::ffi::c_void) -> i32;
    }
    let handle = unsafe { OpenProcess(0x1000, 0, pid) };
    if handle.is_null() {
        return false;
    }
    unsafe { CloseHandle(handle) };
    true
}

/// The tests whose fake looks up its parent process (WMI, slow to start) run alone (`write`); the
/// tests with a time bound (a queueing parent within 2 seconds, a child within 5) share the rest
/// (`read`): WMI starting in parallel can hold them past their bounds.
static TIMING: std::sync::RwLock<()> = std::sync::RwLock::new(());

#[test]
fn detached_worker_finishes_after_queueing_parent_exits() {
    let _timing = TIMING.read().unwrap_or_else(|error| error.into_inner());
    let fixture = Fixture::new();
    let started = Instant::now();
    let queued =
        successful(fixture.queue_output(&["db", "repo", "Demo.sln", "Debug|x64", "--json"]));
    let queued_in = started.elapsed();
    assert!(
        queued_in < Duration::from_secs(2),
        "queue took {queued_in:?}"
    );
    let id = queued["id"].as_str().unwrap();
    let finished = wait_for_job(&fixture, id, "succeeded");
    assert_eq!(finished["result"]["entries"], 4);
    assert_eq!(finished["result"]["warnings"], 2);
    assert!(started.elapsed() >= Duration::from_secs(4));
}

#[test]
fn cancel_kills_a_running_fake_child_tree() {
    let _timing = TIMING.read().unwrap_or_else(|error| error.into_inner());
    let fixture = Fixture::new();
    let builds_path = fixture.home.join("repos/repo/builds.json");
    let original_builds = br#"{"format_version":1,"builds":{"old":{"state":"failed","at":"earlier","errors":1,"warnings":0,"error":"old","log":"old.log","job_log":"old-job.log","job":"old-job","binlog":null}}}"#.as_slice();
    fs::write(&builds_path, original_builds).unwrap();
    let queued =
        successful(fixture.queue_output(&["build", "repo", "Demo.sln", "Debug|x64", "--json"]));
    let id = queued["id"].as_str().unwrap();
    let deadline = Instant::now() + Duration::from_secs(5);
    while (!fixture.pid_file.exists()
        || fs::read_to_string(&fixture.pid_file)
            .map(|value| value.trim().is_empty())
            .unwrap_or(true))
        && Instant::now() < deadline
    {
        thread::sleep(Duration::from_millis(50));
    }
    assert!(
        fixture.pid_file.is_file()
            && !fs::read_to_string(&fixture.pid_file)
                .unwrap()
                .trim()
                .is_empty(),
        "fake child did not start"
    );
    let pid: u32 = fs::read_to_string(&fixture.pid_file)
        .unwrap()
        .trim()
        .parse()
        .unwrap();
    successful(fixture.output(&["cancel", id, "--json"]));
    wait_for_job(&fixture, id, "cancelled");
    let gone_deadline = Instant::now() + Duration::from_secs(3);
    while process_alive(pid) && Instant::now() < gone_deadline {
        thread::sleep(Duration::from_millis(50));
    }
    assert!(
        !process_alive(pid),
        "cancelled child PID {pid} is still alive"
    );
    assert_eq!(fs::read(&builds_path).unwrap(), original_builds);
}

#[test]
fn completed_builds_are_persisted_and_exposed_by_status() {
    let fixture = Fixture::new();
    let succeeded = fixture
        .command()
        .env("REPOPROBE_FAKE_FAST", "1")
        .args(["build", "repo", "Demo.sln", "Debug|x64", "--wait", "--json"])
        .output()
        .unwrap();
    assert!(succeeded.status.success());
    let succeeded_job: Value = serde_json::from_slice(&succeeded.stdout).unwrap();
    let builds_path = fixture.home.join("repos/repo/builds.json");
    let builds: Value = serde_json::from_slice(&fs::read(&builds_path).unwrap()).unwrap();
    let summary = &builds["builds"]["Demo.sln|Debug|x64"];
    assert_eq!(summary["state"], "succeeded");
    assert_eq!(summary["at"], succeeded_job["finished_at"]);
    assert_eq!(summary["errors"], 0);
    assert_eq!(summary["warnings"], 2);
    assert_eq!(summary["error"], Value::Null);
    assert_eq!(summary["log"], succeeded_job["log"]);
    assert_eq!(summary["job_log"], succeeded_job["log"]);
    assert_eq!(summary["job"], succeeded_job["id"]);

    let workspace = fixture._temp.path().join("workspace.code-workspace");
    fs::write(
        &workspace,
        serde_json::to_vec_pretty(&serde_json::json!({
            "folders": [{"path": fixture.repo}]
        }))
        .unwrap(),
    )
    .unwrap();
    fs::write(
        fixture.home.join("settings/workspaces.json"),
        serde_json::to_vec_pretty(&serde_json::json!({
            "format_version": FORMAT_VERSION,
            "workspaces": [{
                "file": workspace,
                "added_at": "2026-12-04T00:00:00+09:00"
            }]
        }))
        .unwrap(),
    )
    .unwrap();
    let status = successful(fixture.output(&["status", "--json"]));
    assert_eq!(
        status["repos"][0]["units"][0]["patterns"][0]["build"]["state"], "succeeded",
        "{status}"
    );

    let failed = fixture
        .command()
        .env("REPOPROBE_FAKE_FAST", "1")
        .env("REPOPROBE_FAKE_JSON_FAILED", "1")
        .args(["build", "repo", "Demo.sln", "Debug|x64", "--wait", "--json"])
        .output()
        .unwrap();
    assert_eq!(failed.status.code(), Some(1));
    let failed_job: Value = serde_json::from_slice(&failed.stdout).unwrap();
    let builds: Value = serde_json::from_slice(&fs::read(&builds_path).unwrap()).unwrap();
    let summary = &builds["builds"]["Demo.sln|Debug|x64"];
    assert_eq!(summary["state"], "failed");
    assert_eq!(summary["errors"], 1);
    assert_eq!(
        summary["error"],
        failed_job["error"]
            .as_str()
            .unwrap()
            .lines()
            .next()
            .unwrap()
    );
}

#[test]
fn rejects_lazymsbuild_without_keep_active_without_switching() {
    let fixture = Fixture::new();
    let output = fixture
        .command()
        .env("REPOPROBE_FAKE_OLD", "1")
        .args(["db", "repo", "Demo.sln", "Debug|x64", "--wait", "--json"])
        .output()
        .unwrap();
    assert_eq!(output.status.code(), Some(1));
    let job: Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(job["state"], "failed");
    assert!(
        job["error"]
            .as_str()
            .unwrap()
            .contains("needs the version after 6398eb9")
    );
}

#[test]
fn failed_lazy_run_keeps_its_result() {
    let fixture = Fixture::new();
    let output = fixture
        .command()
        .env("REPOPROBE_FAKE_FAIL", "1")
        .args(["build", "repo", "Demo.sln", "Debug|x64", "--wait", "--json"])
        .output()
        .unwrap();
    assert_eq!(output.status.code(), Some(1));
    let job: Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(job["state"], "failed");
    assert!(job["result"].is_object());
    assert_eq!(job["result"]["exit_code"], 1);
    assert!(String::from_utf8_lossy(&output.stderr).contains("progress\t"));
}

#[test]
fn switch_refusal_still_prints_documented_result() {
    let fixture = Fixture::new();
    let output = fixture
        .command()
        .env("REPOPROBE_FAKE_SWITCH_REFUSE", "1")
        .args(["switch", "repo", "Demo.sln", "Debug|x64", "--json"])
        .output()
        .unwrap();
    assert_eq!(output.status.code(), Some(1));
    let result: Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(result["database"], true);
    assert_eq!(result["published"], false);
    assert_eq!(result["restart_clangd"], false);
    assert!(
        result["message"]
            .as_str()
            .unwrap()
            .contains("lazymsbuild switch --force")
    );
    assert!(
        result["message"]
            .as_str()
            .unwrap()
            .contains("config warning")
    );
}

#[test]
fn per_configuration_switch_tolerates_foreign_published_database() {
    let fixture = Fixture::new();
    let output = fixture
        .command()
        .env("REPOPROBE_FAKE_SWITCH_REFUSE", "1")
        .env("REPOPROBE_FAKE_SWITCH_PER_CONFIGURATION", "1")
        .args(["switch", "repo", "Demo.sln", "Debug|x64", "--json"])
        .output()
        .unwrap();
    assert!(output.status.success());
    let result: Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(result["published"], false);
    let message = result["message"].as_str().unwrap();
    assert!(message.contains("not copied to the repository root"));
    assert!(message.contains("clangd is not affected"));
    assert!(message.contains("switch --force overwrites"));
}

#[test]
fn per_configuration_prepare_queues_when_publish_is_refused() {
    let fixture = Fixture::new();
    let output = fixture
        .command()
        .env("REPOPROBE_FAKE_SWITCH_REFUSE", "1")
        .env("REPOPROBE_FAKE_SWITCH_PER_CONFIGURATION", "1")
        .args([
            "switch",
            "repo",
            "Demo.sln",
            "Debug|x64",
            "--prepare",
            "--json",
        ])
        .output()
        .unwrap();
    assert!(output.status.success());
    let result: Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(result["jobs"].as_array().unwrap().len(), 2);
    successful(fixture.output(&["cancel", "--all", "--json"]));
}

#[test]
fn queue_uses_warm_lazymsbuild_cache_without_status() {
    let _timing = TIMING.read().unwrap_or_else(|error| error.into_inner());
    let fixture = Fixture::new();
    fixture.warm_lazy_cache();
    let queued =
        successful(fixture.queue_output(&["db", "repo", "Demo.sln", "Debug|x64", "--json"]));
    let deadline = Instant::now() + Duration::from_secs(2);
    while !fixture.calls_file.exists() && Instant::now() < deadline {
        thread::sleep(Duration::from_millis(20));
    }
    let calls = fs::read_to_string(&fixture.calls_file).unwrap();
    assert!(!calls.lines().any(|line| line.contains("status")));
    successful(fixture.output(&["cancel", queued["id"].as_str().unwrap(), "--json"]));
}

#[test]
fn successful_json_state_overrides_nonzero_job_exit() {
    let fixture = Fixture::new();
    let output = fixture
        .command()
        .env("REPOPROBE_FAKE_FAST", "1")
        .env("REPOPROBE_FAKE_PUBLISH_REFUSAL", "1")
        .args(["db", "repo", "Demo.sln", "Debug|x64", "--wait", "--json"])
        .output()
        .unwrap();
    assert!(output.status.success());
    let job: Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(job["state"], "succeeded");
    assert_eq!(job["result"]["exit_code"], 1);
    assert_eq!(job["result"]["published"], false);
    assert_eq!(job["result"]["publish_error"], "foreign database");
}

#[test]
fn failed_json_state_overrides_zero_job_exit() {
    let fixture = Fixture::new();
    let output = fixture
        .command()
        .env("REPOPROBE_FAKE_FAST", "1")
        .env("REPOPROBE_FAKE_JSON_FAILED", "1")
        .args(["build", "repo", "Demo.sln", "Debug|x64", "--wait", "--json"])
        .output()
        .unwrap();
    assert_eq!(output.status.code(), Some(1));
    let job: Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(job["state"], "failed");
    assert_eq!(job["result"]["state"], "failed");
    assert_eq!(job["result"]["exit_code"], 0);
}

#[test]
fn mirror_job_registers_and_accepts_sync_exit_one() {
    let fixture = Fixture::new();
    let calls = fixture._temp.path().join("mixenc-calls.log");
    let script = fixture._temp.path().join("fake-mixenc.ps1");
    fs::write(
        &script,
        r#"
($args -join ' ') | Add-Content -Encoding utf8 $env:REPOPROBE_FAKE_MIXENC_CALLS
("lazy=" + $env:MIXENC_LAZYMSBUILD) | Add-Content -Encoding utf8 $env:REPOPROBE_FAKE_MIXENC_CALLS
if ($args -contains 'register') { exit 0 }
if ($args -contains 'sync') {
  Write-Output '{"repos":[{"name":"repo","roots":[{"files":2,"written":1,"removed":0,"repaired":0,"not_mirrored":[{"path":"x.cpp","problem":{"kind":"undecided"}}]}]}]}'
  exit 1
}
throw "unexpected mixenc command"
"#,
    )
    .unwrap();
    let mixenc = fixture._temp.path().join("fake-mixenc.cmd");
    fs::write(
        &mixenc,
        format!(
            "@powershell.exe -NoProfile -ExecutionPolicy Bypass -File \"{}\" %*\r\n",
            script.display()
        ),
    )
    .unwrap();
    let output = fixture
        .command()
        .env("REPOPROBE_MIXENC", &mixenc)
        .env("REPOPROBE_FAKE_MIXENC_CALLS", &calls)
        .args(["mirror", "repo", "--rebuild", "--wait", "--json"])
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let job: Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(job["state"], "succeeded");
    assert_eq!(job["kind"], "mirror");
    assert_eq!(job["unit"], "");
    assert_eq!(job["profile"], "");
    assert_eq!(job["result"]["exit_code"], 1);
    assert_eq!(job["result"]["written"], 1);
    assert_eq!(job["result"]["undecided"], 1);
    let calls = fs::read_to_string(calls).unwrap();
    assert!(calls.lines().any(|line| line.contains("register")));
    assert!(
        calls
            .lines()
            .any(|line| line.contains("sync") && line.contains("--rebuild"))
    );
    assert!(calls.lines().any(|line| {
        line.strip_prefix("lazy=")
            .is_some_and(|path| path == fixture.lazy.to_string_lossy())
    }));
    let config = fixture.home.join("settings/repo.mixenc.json");
    let config: Value = serde_json::from_slice(&fs::read(config).unwrap()).unwrap();
    assert_eq!(config["format_version"], 1);
    assert_eq!(
        config["repos"][0]["path"].as_str().unwrap(),
        fixture.repo.to_string_lossy()
    );
    assert!(
        config["mirror"]
            .as_str()
            .unwrap()
            .ends_with(r"repos\repo\mirror")
    );
}

#[test]
fn a_running_build_names_the_log_lazymsbuild_is_writing() {
    let _alone = TIMING.write().unwrap_or_else(|error| error.into_inner());
    let fixture = Fixture::new();
    let state = fixture.home.join("lazy-state");
    fs::create_dir_all(&state).unwrap();
    let queued = successful(
        fixture
            .command()
            .env("REPOPROBE_FAKE_STATE", &state)
            .args(["build", "repo", "Demo.sln", "Debug|x64", "--json"])
            .output()
            .unwrap(),
    );
    let id = queued["id"].as_str().unwrap();
    assert!(
        queued.get("live_log").is_none(),
        "a queued job has no live log yet"
    );
    let deadline = Instant::now() + Duration::from_secs(12);
    let running = loop {
        let jobs = successful(fixture.output(&["jobs", "--all", "--json"]));
        let job = jobs
            .as_array()
            .unwrap()
            .iter()
            .find(|job| job["id"] == id)
            .cloned()
            .unwrap();
        if job["live_log"].is_string() && job["progress"]["message"] == "building step 1" {
            break job;
        }
        assert!(Instant::now() < deadline, "no live log: {job}");
        thread::sleep(Duration::from_millis(100));
    };
    assert_eq!(running["state"], "running");
    assert_eq!(
        running["live_log"].as_str().unwrap().to_lowercase(),
        state.join("run.log").display().to_string().to_lowercase()
    );
    successful(fixture.output(&["cancel", id, "--json"]));
    wait_for_job(&fixture, id, "cancelled");
}

#[test]
fn an_ended_build_keeps_the_log_lazymsbuild_wrote() {
    let _alone = TIMING.write().unwrap_or_else(|error| error.into_inner());
    let fixture = Fixture::new();
    let state = fixture.home.join("lazy-state");
    fs::create_dir_all(&state).unwrap();
    let queued = successful(
        fixture
            .command()
            .env("REPOPROBE_FAKE_STATE", &state)
            .env("REPOPROBE_FAKE_JSON_FAILED", "1")
            .args(["build", "repo", "Demo.sln", "Debug|x64", "--json"])
            .output()
            .unwrap(),
    );
    let failed = wait_for_job(&fixture, queued["id"].as_str().unwrap(), "failed");
    assert_eq!(
        failed["live_log"]
            .as_str()
            .unwrap_or_default()
            .to_lowercase(),
        state.join("run.log").display().to_string().to_lowercase(),
        "{failed}"
    );
}
