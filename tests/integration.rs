use serde_json::{Value, json};
use std::collections::BTreeSet;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};
use tempfile::tempdir;

fn successful(output: Output) -> String {
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    String::from_utf8(output.stdout).unwrap()
}

fn native(path: &Path) -> String {
    path.to_string_lossy().into_owned()
}

#[test]
fn repair_dry_run_and_prepare_repair_the_supported_workspace_damage() {
    let temp = tempdir().unwrap();
    let home = temp.path().join("home");
    let repo = temp.path().join("repo");
    let workspace = temp.path().join("broken.code-workspace");
    fs::create_dir_all(&repo).unwrap();
    let broken = || {
        format!(
            r#"{{
  "folders": [{{"path": {:?}}}],
  "settings": {{
    "files.autoGuessEncoding": true,
    C:\work\repo
    "clangd.arguments": []
  }}
}}"#,
            repo
        )
    };
    fs::write(&workspace, broken()).unwrap();
    let run = |arguments: &[&str]| {
        Command::new(env!("CARGO_BIN_EXE_repoprobe"))
            .env("REPOPROBE_HOME", &home)
            .args(arguments)
            .output()
            .unwrap()
    };

    let preview = run(&[
        "repair",
        "--workspace",
        &native(&workspace),
        "--dry-run",
        "--json",
    ]);
    assert!(preview.status.success());
    assert!(
        fs::read_to_string(&workspace)
            .unwrap()
            .contains(r"C:\work\repo")
    );

    fs::write(&workspace, broken()).unwrap();
    let _ = run(&[
        "prepare",
        "--workspace",
        &native(&workspace),
        "--build",
        "never",
    ]);
    let repaired = fs::read_to_string(&workspace).unwrap();
    assert!(!repaired.contains(r"C:\work\repo"));
    let value: Value = serde_json::from_str(&repaired).expect("prepare left invalid JSONC");
    assert!(value["folders"].is_array());
}

#[test]
fn messy_fixture_matches_expected_ledger_contract() {
    let lazy = match std::env::var_os("REPOPROBE_LAZYMSBUILD") {
        Some(path) => PathBuf::from(path),
        None => {
            eprintln!("skipped: REPOPROBE_LAZYMSBUILD is not set");
            return;
        }
    };
    if Command::new("python").arg("--version").output().is_err() {
        eprintln!("skipped: Python is not available");
        return;
    }
    let temp = tempdir().unwrap();
    let fixture = temp.path().join("messy");
    let generator = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/messy/gen.py");
    let generation = Command::new("python")
        .args(["-I"])
        .arg(generator)
        .args(["--out"])
        .arg(&fixture)
        .args(["--scale", "small"])
        .output()
        .unwrap();
    assert!(
        generation.status.success(),
        "{}",
        String::from_utf8_lossy(&generation.stderr)
    );

    let home = temp.path().join("repoprobe-home");
    let state = temp.path().join("lmb-state");
    let config = temp.path().join("lmb-config");
    let mixenc = temp.path().join("mixenc-home");
    fs::create_dir_all(&config).unwrap();
    fs::write(config.join("config.toml"), "[clangd]\nindex = \"shared\"\n").unwrap();
    let command_env = |command: &mut Command| {
        command
            .env("LAZYMSBUILD_STATE_DIR", &state)
            .env("LAZYMSBUILD_CONFIG_DIR", &config)
            .env("MIXENC_HOME", &mixenc);
    };
    let run = |arguments: &[&str]| {
        let mut command = Command::new(env!("CARGO_BIN_EXE_repoprobe"));
        command
            .env("REPOPROBE_HOME", &home)
            .env("REPOPROBE_LAZYMSBUILD", &lazy)
            .env("LAZYMSBUILD_STATE_DIR", &state)
            .env("LAZYMSBUILD_CONFIG_DIR", &config)
            .env("MIXENC_HOME", &mixenc)
            .args(arguments);
        command.output().unwrap()
    };

    let workspaces = [
        fixture.join("ws/〇〇開発.code-workspace"),
        fixture.join("ws/✕✕開発.code-workspace"),
    ];
    for workspace in &workspaces {
        successful(run(&["workspace", "add", &native(workspace)]));
    }

    let first: Value = serde_json::from_str(&successful(run(&["status", "--json"]))).unwrap();
    let expected: Value =
        serde_json::from_slice(&fs::read(fixture.join("expected.json")).unwrap()).unwrap();
    assert_eq!(first["workspaces"].as_array().unwrap().len(), 2);
    assert_eq!(first["repos"].as_array().unwrap().len(), 5);
    let repo_b = first["repos"]
        .as_array()
        .unwrap()
        .iter()
        .find(|repo| repo["path"].as_str().unwrap().ends_with(r"\src\リポB"))
        .unwrap();
    let b_id = repo_b["id"].as_str().unwrap();
    let a_ids: BTreeSet<_> = first["repos"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|repo| repo["path"].as_str().unwrap().ends_with("リポA"))
        .map(|repo| repo["id"].as_str().unwrap())
        .collect();
    assert_eq!(a_ids.len(), 2);
    assert!(
        first["workspaces"][0]["notes"][0]
            .as_str()
            .unwrap()
            .contains("--compile-commands-dir")
    );

    for expected_repo in expected["repos"].as_array().unwrap() {
        let expected_path = expected_repo["path"].as_str().unwrap().replace('/', "\\");
        let actual = first["repos"]
            .as_array()
            .unwrap()
            .iter()
            .find(|repo| repo["path"].as_str().unwrap().ends_with(&expected_path));
        let Some(actual) = actual else {
            continue;
        };
        let expected_count = expected["totals"]["by_repo"][expected_repo["path"].as_str().unwrap()]
            .as_u64()
            .unwrap();
        assert_eq!(
            actual["files"]["all"].as_u64().unwrap() + actual["files"]["ignored"].as_u64().unwrap(),
            expected_count,
            "{}",
            expected_path
        );
        if expected_path.ends_with(r"\src\リポB") {
            let categories = &expected_repo["categories"];
            let binary = categories["binary"].as_u64().unwrap()
                + categories["binary-cpp-ext"].as_u64().unwrap();
            assert_eq!(actual["files"]["binary"].as_u64().unwrap(), binary);
        }
        let expected_units: BTreeSet<_> = expected_repo["units"]
            .as_array()
            .unwrap()
            .iter()
            .map(|unit| unit["path"].as_str().unwrap().to_string())
            .collect();
        let actual_units: BTreeSet<_> = actual["units"]
            .as_array()
            .unwrap()
            .iter()
            .map(|unit| unit["path"].as_str().unwrap().to_string())
            .collect();
        assert_eq!(actual_units, expected_units);
        for expected_unit in expected_repo["units"].as_array().unwrap() {
            let actual_unit = actual["units"]
                .as_array()
                .unwrap()
                .iter()
                .find(|unit| unit["path"] == expected_unit["path"])
                .unwrap();
            let expected_profiles: BTreeSet<_> = expected_unit["configurations"]
                .as_array()
                .unwrap()
                .iter()
                .map(|value| value.as_str().unwrap())
                .collect();
            let actual_profiles: BTreeSet<_> = actual_unit["patterns"]
                .as_array()
                .unwrap()
                .iter()
                .map(|value| value["profile"].as_str().unwrap())
                .collect();
            assert_eq!(actual_profiles, expected_profiles);
        }
    }

    successful(run(&["skip", b_id, "third_party/**"]));
    let invalid_unit = run(&["set", b_id, "B本.sln", "--policy", "target"]);
    assert!(!invalid_unit.status.success());
    assert!(
        String::from_utf8_lossy(&invalid_unit.stderr).contains("B本体.sln"),
        "{}",
        String::from_utf8_lossy(&invalid_unit.stderr)
    );
    let invalid_profile = run(&[
        "set",
        b_id,
        "B本体.sln",
        "Debug|arm64",
        "--policy",
        "target",
    ]);
    assert!(!invalid_profile.status.success());
    assert!(
        String::from_utf8_lossy(&invalid_profile.stderr).contains("Debug|x64"),
        "{}",
        String::from_utf8_lossy(&invalid_profile.stderr)
    );
    successful(run(&[
        "set",
        b_id,
        "samples/Demo.sln",
        "--policy",
        "hidden",
        "--reason",
        "rarely used",
    ]));
    successful(run(&[
        "set",
        b_id,
        "samples/Demo.sln",
        "Debug|x64",
        "--policy",
        "target",
    ]));
    let changed: Value = serde_json::from_str(&successful(run(&["status", "--json"]))).unwrap();
    let repo_b = changed["repos"]
        .as_array()
        .unwrap()
        .iter()
        .find(|repo| repo["id"] == b_id)
        .unwrap();
    assert!(
        repo_b["skipped_units"]
            .as_array()
            .unwrap()
            .iter()
            .any(|unit| unit["path"] == "third_party/zlibish/zlibish.sln")
    );
    let demo = repo_b["units"]
        .as_array()
        .unwrap()
        .iter()
        .find(|unit| unit["path"] == "samples/Demo.sln")
        .unwrap();
    assert_eq!(demo["policy"], "hidden");
    assert_eq!(
        demo["patterns"]
            .as_array()
            .unwrap()
            .iter()
            .find(|pattern| pattern["profile"] == "Debug|x64")
            .unwrap()["policy"],
        "target"
    );

    let mut sync = Command::new(&lazy);
    command_env(&mut sync);
    sync.arg("--json")
        .arg("-C")
        .arg(fixture.join("src/リポB"))
        .args(["sync", "--solution", "B本体.sln", "--profile", "Debug|x64"]);
    successful(sync.output().unwrap());
    let synced: Value = serde_json::from_str(&successful(run(&["status", "--json"]))).unwrap();
    let repo_b = synced["repos"]
        .as_array()
        .unwrap()
        .iter()
        .find(|repo| repo["id"] == b_id)
        .unwrap();
    let pattern = repo_b["units"]
        .as_array()
        .unwrap()
        .iter()
        .find(|unit| unit["path"] == "B本体.sln")
        .unwrap()["patterns"]
        .as_array()
        .unwrap()
        .iter()
        .find(|pattern| pattern["profile"] == "Debug|x64")
        .unwrap();
    assert!(pattern["db"].is_object());
    assert_eq!(
        pattern["files"]["outside_repo"]["other"]["translation_units"],
        2
    );
    assert_eq!(
        pattern["files"]["outside_repo"]["registered"]["include_folders"],
        1
    );
    let check: Value = serde_json::from_str(&successful(run(&[
        "check",
        b_id,
        "B本体.sln",
        "Debug|x64",
        "--json",
    ])))
    .unwrap();
    assert_eq!(check["gaps"]["checked"], json!(["db"]));
    assert_eq!(check["gaps"]["total"], 0);
    assert_eq!(check["files"]["index_stale"], json!([]));
    assert_eq!(check["files"]["unindexed"], json!([]));
    assert_eq!(check["files"]["index_unsavable"], json!([]));

    let mut global: Value =
        serde_json::from_slice(&fs::read(home.join("settings/settings.json")).unwrap()).unwrap();
    global["sdk_roots"] = json!([native(&fixture.join("src/外部SDK"))]);
    fs::write(
        home.join("settings/settings.json"),
        serde_json::to_vec_pretty(&global).unwrap(),
    )
    .unwrap();
    let sdk: Value = serde_json::from_str(&successful(run(&["status", "--json"]))).unwrap();
    let repo_b = sdk["repos"]
        .as_array()
        .unwrap()
        .iter()
        .find(|repo| repo["id"] == b_id)
        .unwrap();
    let pattern = repo_b["units"]
        .as_array()
        .unwrap()
        .iter()
        .find(|unit| unit["path"] == "B本体.sln")
        .unwrap()["patterns"]
        .as_array()
        .unwrap()
        .iter()
        .find(|pattern| pattern["profile"] == "Debug|x64")
        .unwrap();
    assert_eq!(
        pattern["files"]["outside_repo"]["sdk"]["include_folders"],
        1
    );

    let mut repeated: Value =
        serde_json::from_str(&successful(run(&["status", "--json"]))).unwrap();
    repeated.as_object_mut().unwrap().remove("generated_at");
    let mut stable = sdk;
    stable.as_object_mut().unwrap().remove("generated_at");
    assert_eq!(stable, repeated);

    let repo_a = first["repos"]
        .as_array()
        .unwrap()
        .iter()
        .find(|repo| repo["path"].as_str().unwrap().ends_with(r"\src\リポA"))
        .unwrap();
    let a_id = repo_a["id"].as_str().unwrap();
    let moved_path = fixture.join("src/リポA-moved");
    fs::rename(fixture.join("src/リポA"), &moved_path).unwrap();
    let missing: Value = serde_json::from_str(&successful(run(&["status", "--json"]))).unwrap();
    assert!(
        missing["orphans"]
            .as_array()
            .unwrap()
            .iter()
            .any(|orphan| orphan["id"] == a_id)
    );
    successful(run(&["repo", "move", a_id, &native(&moved_path)]));
    let moved: Value = serde_json::from_str(&successful(run(&["status", "--json"]))).unwrap();
    assert!(
        !moved["orphans"]
            .as_array()
            .unwrap()
            .iter()
            .any(|orphan| orphan["id"] == a_id)
    );
}

#[test]
fn help_and_version_succeed_while_usage_errors_fail() {
    for argument in ["--help", "--version"] {
        let output = Command::new(env!("CARGO_BIN_EXE_repoprobe"))
            .arg(argument)
            .output()
            .unwrap();
        assert!(output.status.success(), "{argument}");
    }
    let output = Command::new(env!("CARGO_BIN_EXE_repoprobe"))
        .args(["status", "--not-an-option"])
        .output()
        .unwrap();
    assert_eq!(output.status.code(), Some(1));
}
