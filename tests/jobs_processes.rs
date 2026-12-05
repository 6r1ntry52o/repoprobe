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
    lazy: PathBuf,
    pid_file: PathBuf,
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
        fs::write(
            &ps1,
            format!(
                r#"
$Arguments = @($args)
if ($Arguments -contains '--version') {{ Write-Output 'fake lazymsbuild 1'; exit 0 }}
if ($Arguments -contains 'status') {{ Write-Output '{status}'; exit 0 }}
if ($Arguments -contains 'path') {{
  Write-Output '{{"solution":{solution},"profile":"Debug|x64","state":"{{}}"}}'
  exit 0
}}
if ($Arguments -contains 'switch') {{
  if ($env:REPOPROBE_FAKE_SWITCH_REFUSE -eq '1') {{
    Write-Output '{{"solution":{solution},"profile":"Debug|x64","database":"C:\\state\\compile_commands.json","database_exists":true,"published":null,"clangd_config":null,"clangd_config_error":"config warning","index":null,"restart_clangd":false}}'
    exit 1
  }}
  Write-Output '{{"solution":{solution},"profile":"Debug|x64","database":"C:\\state\\compile_commands.json","database_exists":true,"published":"C:\\repo\\compile_commands.json","clangd_config":"C:\\state\\clangd.json","clangd_config_error":null,"index":null,"restart_clangd":true}}'
  exit 0
}}
if (-not ($Arguments -contains 'sync') -and -not ($Arguments -contains 'build')) {{ Write-Error 'unexpected fake lazymsbuild command'; exit 1 }}
if ($env:REPOPROBE_FAKE_OLD -eq '1') {{ Write-Error 'unknown argument --keep-active'; exit 2 }}
$PID | Out-File -Encoding ascii $env:REPOPROBE_FAKE_PID
Start-Sleep -Milliseconds 5000
if ($env:REPOPROBE_FAKE_FAIL -eq '1') {{ Write-Error 'fake failure'; exit 1 }}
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
            lazy,
            pid_file,
        }
    }

    fn command(&self) -> Command {
        let mut command = Command::new(env!("CARGO_BIN_EXE_repoprobe"));
        command
            .env("REPOPROBE_HOME", &self.home)
            .env("REPOPROBE_LAZYMSBUILD", &self.lazy)
            .env("REPOPROBE_FAKE_PID", &self.pid_file);
        command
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

#[test]
fn detached_worker_finishes_after_queueing_parent_exits() {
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
    let fixture = Fixture::new();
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
