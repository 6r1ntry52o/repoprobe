#![cfg(windows)]

use serde_json::Value;
use std::fs;
use std::path::Path;
use std::process::{Command, Output};
use std::time::{Duration, Instant};
use tempfile::tempdir;

fn success(output: Output) -> String {
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    String::from_utf8(output.stdout).unwrap()
}

fn configure<'a>(command: &'a mut Command, fixture: &IndexFixture) -> &'a mut Command {
    command
        .env("REPOPROBE_HOME", &fixture.home)
        .env("REPOPROBE_LAZYMSBUILD", &fixture.lazymsbuild)
        .env("REPOPROBE_CLANGD", &fixture.clangd)
        .env("LAZYMSBUILD_STATE_DIR", &fixture.state)
        .env("LAZYMSBUILD_CONFIG_DIR", &fixture.config)
        .env("LAZYMSBUILD_CLANGD_CONFIG", &fixture.clangd_editor_config)
        .env("MIXENC_HOME", fixture.temp.path().join("mixenc"))
}

struct IndexFixture {
    temp: tempfile::TempDir,
    home: std::path::PathBuf,
    repo: std::path::PathBuf,
    workspace: std::path::PathBuf,
    lazymsbuild: std::path::PathBuf,
    clangd: std::path::PathBuf,
    state: std::path::PathBuf,
    config: std::path::PathBuf,
    clangd_editor_config: std::path::PathBuf,
}

impl IndexFixture {
    fn new() -> Option<Self> {
        let lazymsbuild = std::env::var_os("REPOPROBE_LAZYMSBUILD").map(Into::into)?;
        let clangd = std::env::var_os("REPOPROBE_CLANGD").map(Into::into)?;
        let temp = tempdir().unwrap();
        let home = temp.path().join("home");
        let repo = temp.path().join("repository");
        let state = temp.path().join("lazy-state");
        let config = temp.path().join("lazy-config");
        let workspace = temp.path().join("tiny.code-workspace");
        let clangd_editor_config = temp.path().join("editor-clangd.json");
        fs::create_dir_all(&repo).unwrap();
        fs::create_dir_all(&config).unwrap();
        fs::write(config.join("config.toml"), "[clangd]\nindex = \"shared\"\n").unwrap();
        fs::write(&clangd_editor_config, "{}\n").unwrap();
        fs::write(
            &workspace,
            serde_json::to_vec_pretty(&serde_json::json!({
                "folders": [{"path": repo}],
                "settings": {}
            }))
            .unwrap(),
        )
        .unwrap();
        fs::write(
            repo.join("main.cpp"),
            "#include \"local.h\"\n#include <vector>\nint main() { return std::vector<int>{VALUE}.size() == 1 ? 0 : 1; }\n",
        )
        .unwrap();
        fs::write(repo.join("local.h"), "#define VALUE 1\n").unwrap();
        fs::write(
            repo.join("Tiny.vcxproj"),
            r#"<?xml version="1.0" encoding="utf-8"?>
<Project DefaultTargets="Build" xmlns="http://schemas.microsoft.com/developer/msbuild/2003">
  <ItemGroup Label="ProjectConfigurations">
    <ProjectConfiguration Include="Debug|x64">
      <Configuration>Debug</Configuration><Platform>x64</Platform>
    </ProjectConfiguration>
  </ItemGroup>
  <PropertyGroup Label="Globals"><ProjectGuid>{11111111-1111-1111-1111-111111111111}</ProjectGuid></PropertyGroup>
  <ItemGroup><ClCompile Include="main.cpp" /></ItemGroup>
</Project>
"#,
        )
        .unwrap();
        fs::write(
            repo.join("Tiny.sln"),
            r#"Microsoft Visual Studio Solution File, Format Version 12.00
# Visual Studio Version 17
Project("{BC8A1FFA-BEE3-4634-8014-F334798102B3}") = "Tiny", "Tiny.vcxproj", "{11111111-1111-1111-1111-111111111111}"
EndProject
Global
	GlobalSection(SolutionConfigurationPlatforms) = preSolution
		Debug|x64 = Debug|x64
	EndGlobalSection
	GlobalSection(ProjectConfigurationPlatforms) = postSolution
		{11111111-1111-1111-1111-111111111111}.Debug|x64.ActiveCfg = Debug|x64
		{11111111-1111-1111-1111-111111111111}.Debug|x64.Build.0 = Debug|x64
	EndGlobalSection
EndGlobal
"#,
        )
        .unwrap();
        Some(Self {
            temp,
            home,
            repo,
            workspace,
            lazymsbuild,
            clangd,
            state,
            config,
            clangd_editor_config,
        })
    }

    fn repoprobe(&self) -> Command {
        let mut command = Command::new(env!("CARGO_BIN_EXE_repoprobe"));
        configure(&mut command, self);
        command
    }

    fn lazy_status(&self) -> Value {
        let mut command = Command::new(&self.lazymsbuild);
        configure(&mut command, self)
            .arg("-C")
            .arg(&self.repo)
            .arg("--json")
            .arg("status")
            .arg("--all-solutions");
        serde_json::from_str(&success(command.output().unwrap())).unwrap()
    }
}

#[test]
fn real_clangd_builds_a_ready_index_and_rechecks_quickly() {
    let Some(fixture) = IndexFixture::new() else {
        eprintln!("skipped: REPOPROBE_LAZYMSBUILD or REPOPROBE_CLANGD is not set");
        return;
    };
    let lazy_status = fixture.lazy_status();
    let profile = lazy_status["solutions"]
        .as_array()
        .unwrap()
        .iter()
        .flat_map(|solution| solution["profiles"].as_array().unwrap())
        .find(|profile| profile["profile"] == "Debug|x64")
        .expect("Tiny.sln Debug|x64 profile");
    let database_folder = Path::new(profile["folder"].as_str().unwrap());
    fs::create_dir_all(database_folder).unwrap();
    fs::write(
        database_folder.join("compile_commands.json"),
        serde_json::to_vec_pretty(&serde_json::json!([{
            "directory": fixture.repo,
            "file": fixture.repo.join("main.cpp"),
            "command": "clang-cl /nologo /c main.cpp"
        }]))
        .unwrap(),
    )
    .unwrap();
    success(
        fixture
            .repoprobe()
            .arg("workspace")
            .arg("add")
            .arg(&fixture.workspace)
            .output()
            .unwrap(),
    );
    let status: Value = serde_json::from_str(&success(
        fixture
            .repoprobe()
            .args(["status", "--json", "--refresh"])
            .output()
            .unwrap(),
    ))
    .unwrap();
    let repo_id = status["repos"][0]["id"].as_str().unwrap();
    let run_index = || {
        let started = Instant::now();
        let output = fixture
            .repoprobe()
            .args([
                "index",
                repo_id,
                "Tiny.sln",
                "Debug|x64",
                "--wait",
                "--json",
            ])
            .output()
            .unwrap();
        (started.elapsed(), output)
    };
    let (first_time, first) = run_index();
    let first: Value = serde_json::from_str(&success(first)).unwrap();
    assert_eq!(first["state"], "succeeded");
    assert!(first["result"]["files"].as_u64().unwrap() > 0);
    let shards = database_folder.join(".cache/clangd/index");
    assert!(fs::read_dir(&shards).unwrap().any(|entry| {
        entry
            .unwrap()
            .path()
            .extension()
            .is_some_and(|extension| extension.eq_ignore_ascii_case("idx"))
    }));
    let ready: Value = serde_json::from_str(&success(
        fixture
            .repoprobe()
            .args(["status", "--json", "--refresh"])
            .output()
            .unwrap(),
    ))
    .unwrap();
    assert_eq!(
        ready["repos"][0]["units"][0]["patterns"][0]["index"]["state"],
        "ready"
    );
    let ready_index = &ready["repos"][0]["units"][0]["patterns"][0]["index"];
    assert_eq!(ready_index["matched"], ready_index["analysed"]);
    assert_eq!(ready_index["stale"], 0);
    assert_eq!(ready_index["unindexed"], 0);
    fs::write(fixture.repo.join("local.h"), "#define VALUE 2\n").unwrap();
    let changed: Value = serde_json::from_str(&success(
        fixture
            .repoprobe()
            .args(["status", "--json", "--refresh"])
            .output()
            .unwrap(),
    ))
    .unwrap();
    assert_eq!(
        changed["repos"][0]["units"][0]["patterns"][0]["index"]["stale"],
        1
    );
    let checked: Value = serde_json::from_str(&success(
        fixture
            .repoprobe()
            .args(["check", repo_id, "Tiny.sln", "Debug|x64", "--json"])
            .output()
            .unwrap(),
    ))
    .unwrap();
    assert_eq!(checked["gaps"]["kinds"]["index_stale"], 1);
    assert!(
        checked["files"]["index_stale"][0]["path"]
            .as_str()
            .unwrap()
            .ends_with("local.h")
    );
    let (second_time, second) = run_index();
    assert!(
        second.status.success(),
        "{}",
        String::from_utf8_lossy(&second.stderr)
    );
    let rebuilt: Value = serde_json::from_str(&success(
        fixture
            .repoprobe()
            .args(["status", "--json", "--refresh"])
            .output()
            .unwrap(),
    ))
    .unwrap();
    assert_eq!(
        rebuilt["repos"][0]["units"][0]["patterns"][0]["index"]["stale"],
        0
    );
    assert!(second_time <= first_time + Duration::from_secs(5));
    eprintln!("real clangd index: first {first_time:?}, second {second_time:?}");
}
