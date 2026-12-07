#[cfg(windows)]
mod windows {
    use serde_json::Value;
    use std::fs;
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

    #[test]
    fn check_and_status_report_layered_gaps_and_cache_check() {
        let temp = tempdir().unwrap();
        let repo = temp.path().join("repo");
        let profile = temp.path().join("profile");
        let outside = temp.path().join("outside");
        fs::create_dir_all(&repo).unwrap();
        fs::create_dir_all(&profile).unwrap();
        fs::create_dir_all(&outside).unwrap();
        let solution = repo.join("Demo.sln");
        let main = repo.join("main.cpp");
        let excluded = repo.join("excluded.cpp");
        let unassigned = repo.join("notes.txt");
        fs::write(&solution, b"").unwrap();
        fs::write(
            &main,
            b"#include \"missing.h\"\n#include \"api_h.h\"\n#import \"ordinary.tlb\"\n#include <outside.h>\n",
        )
        .unwrap();
        fs::write(&excluded, b"int excluded;\n").unwrap();
        fs::write(&unassigned, b"not in a project\n").unwrap();
        fs::write(repo.join("api.idl"), b"interface Api {}\n").unwrap();
        fs::write(outside.join("outside.h"), b"// outside\n").unwrap();
        let database = profile.join("compile_commands.json");
        fs::write(
            &database,
            serde_json::to_vec(&serde_json::json!([
                {
                    "directory": repo.to_string_lossy(),
                    "file": main.to_string_lossy(),
                    "arguments": [format!("/I{}", outside.to_string_lossy()), "/clr"]
                },
                {
                    "directory": repo.to_string_lossy(),
                    "file": repo.join("generated.cpp").to_string_lossy(),
                    "arguments": []
                }
            ]))
            .unwrap(),
        )
        .unwrap();

        let status_file = temp.path().join("status.json");
        fs::write(
            &status_file,
            serde_json::to_vec_pretty(&serde_json::json!({
                "solutions": [{
                    "path": solution.to_string_lossy(),
                    "profiles": [{
                        "profile": "Debug|x64",
                        "active": false,
                        "database_exists": true,
                        "entries": 2,
                        "coverage": {"covered": 1, "total": 2},
                        "stale": 1,
                        "folder": profile.to_string_lossy()
                    }]
                }]
            }))
            .unwrap(),
        )
        .unwrap();
        let report_file = temp.path().join("report.json");
        fs::write(
            &report_file,
            serde_json::to_vec_pretty(&serde_json::json!([{
                "profile": "Debug|x64",
                "database_exists": true,
                "coverage": {
                    "covered": 1,
                    "total": 2,
                    "missing": [main.to_string_lossy()]
                },
                "stale": [{
                    "name": "Demo",
                    "path": repo.join("Demo.vcxproj").to_string_lossy(),
                    "reason": "changed"
                }],
                "unreadable": {},
                "projects": [{
                    "name": "Demo",
                    "path": repo.join("Demo.vcxproj").to_string_lossy(),
                    "builds": true,
                    "configuration_type": "Makefile",
                    "sources": [main.to_string_lossy()],
                    "excluded": [excluded.to_string_lossy()],
                    "headers": []
                }]
            }]))
            .unwrap(),
        )
        .unwrap();

        let script = temp.path().join("fake-lazymsbuild.ps1");
        fs::write(
            &script,
            r#"
$joined = ($args -join ' ')
if ($args -contains '--version') {
  'lazymsbuild fake'
  exit 0
}
if ($args -contains 'check') {
  Add-Content -LiteralPath $env:REPOPROBE_FAKE_CALLS -Value check
  Get-Content -Raw -LiteralPath $env:REPOPROBE_FAKE_REPORT
  exit 1
}
if ($args -contains 'path') {
  'null'
  exit 0
}
if ($args -contains 'status') {
  Get-Content -Raw -LiteralPath $env:REPOPROBE_FAKE_STATUS
  exit 0
}
throw "unexpected arguments: $joined"
"#,
        )
        .unwrap();
        let lazy = temp.path().join("lazymsbuild.cmd");
        fs::write(
            &lazy,
            format!(
                "@powershell.exe -NoProfile -ExecutionPolicy Bypass -File \"{}\" %*\r\n",
                script.display()
            ),
        )
        .unwrap();
        let workspace = temp.path().join("workspace.code-workspace");
        fs::write(
            &workspace,
            serde_json::to_vec(&serde_json::json!({
                "folders": [{"path": "repo"}]
            }))
            .unwrap(),
        )
        .unwrap();
        let home = temp.path().join("home");
        let calls = temp.path().join("calls.log");
        let configured = |command: &mut Command| {
            command
                .env("REPOPROBE_FAKE_STATUS", &status_file)
                .env("REPOPROBE_FAKE_REPORT", &report_file)
                .env("REPOPROBE_FAKE_CALLS", &calls);
        };
        let invoke = |arguments: &[&str]| {
            let mut command = Command::new(env!("CARGO_BIN_EXE_repoprobe"));
            command
                .env("REPOPROBE_HOME", &home)
                .env("REPOPROBE_LAZYMSBUILD", &lazy)
                .args(arguments);
            configured(&mut command);
            command.output().unwrap()
        };
        assert!(
            invoke(&["workspace", "add", workspace.to_str().unwrap()])
                .status
                .success()
        );
        let first = json(invoke(&["status", "--json"]));
        let second = json(invoke(&["status", "--json"]));
        assert_eq!(
            fs::read_to_string(&calls)
                .unwrap()
                .lines()
                .filter(|line| *line == "check")
                .count(),
            1
        );
        let short_cache = home
            .join("repos")
            .join(first["repos"][0]["id"].as_str().unwrap())
            .join("cache")
            .join("short-check.json");
        assert!(short_cache.is_file());
        let directive_cache = short_cache
            .parent()
            .unwrap()
            .join("include-directives.json");
        fs::remove_file(&directive_cache).unwrap();
        let third = json(invoke(&["status", "--json"]));
        // The same result, read at another time.
        let without_time = |mut repo: serde_json::Value| {
            repo.as_object_mut().unwrap().remove("read_at");
            repo
        };
        assert_eq!(
            without_time(first["repos"][0].clone()),
            without_time(third["repos"][0].clone())
        );
        assert!(
            !directive_cache.exists(),
            "an identical short-check must not rescan includes"
        );
        let pattern = &first["repos"][0]["units"][0]["patterns"][0];
        assert_eq!(
            pattern["gaps"]["checked"],
            serde_json::json!(["mirror", "db", "files", "read"])
        );
        assert_eq!(pattern["gaps"]["kinds"]["mirror_missing"], 0);
        assert_eq!(pattern["gaps"]["kinds"]["mirror_stale"], 0);
        assert_eq!(pattern["gaps"]["kinds"]["reading_estimated"], 0);
        assert_eq!(pattern["gaps"]["kinds"]["build_reading_mismatch"], 0);
        assert_eq!(first["repos"][0]["mirror"]["needed"], false);
        assert_eq!(pattern["gaps"]["kinds"]["db_stale"], 1);
        assert_eq!(pattern["gaps"]["kinds"]["coverage_short"], 1);
        assert_eq!(pattern["gaps"]["kinds"]["unbuildable_project"], 1);
        assert_eq!(pattern["gaps"]["kinds"]["missing_generated"], 3);
        assert_eq!(pattern["gaps"]["kinds"]["include_not_found"], 1);
        assert_eq!(pattern["gaps"]["kinds"]["outside_workspace"], 1);
        assert_eq!(pattern["gaps"]["kinds"]["clang_unreadable"], 2);
        assert_eq!(second["repos"][0]["unassigned"]["excluded_everywhere"], 1);

        let repo_id = first["repos"][0]["id"].as_str().unwrap();
        let detail = json(invoke(&[
            "check",
            repo_id,
            "Demo.sln",
            "Debug|x64",
            "--json",
        ]));
        assert_eq!(
            detail["files"]["coverage_short"][0].as_str(),
            Some(main.to_string_lossy().as_ref())
        );
        assert_eq!(
            detail["files"]["missing_generated"]
                .as_array()
                .unwrap()
                .len(),
            3
        );
        let repository = json(invoke(&["check", repo_id, "--json"]));
        assert!(
            repository["unassigned"]["excluded_everywhere"]
                .as_array()
                .unwrap()
                .iter()
                .any(|path| path.as_str().unwrap().ends_with("excluded.cpp"))
        );
        assert!(
            repository["unassigned"]["not_in_any_project"]
                .as_array()
                .unwrap()
                .iter()
                .all(|path| !path.as_str().unwrap().ends_with("notes.txt"))
        );

        fs::write(
            &main,
            b"// changed\n#include \"missing.h\"\n#include \"api_h.h\"\n#import \"ordinary.tlb\"\n#include <outside.h>\n",
        )
        .unwrap();
        let changed = json(invoke(&["status", "--json"]));
        assert_eq!(
            changed["repos"][0]["units"][0]["patterns"][0]["gaps"]["kinds"]["include_not_found"],
            1
        );
        assert!(
            directive_cache.exists(),
            "a changed source must invalidate the short-check"
        );

        fs::write(repo.join("missing.h"), b"// now present\n").unwrap();
        let resolved = json(invoke(&["status", "--json"]));
        assert_eq!(
            resolved["repos"][0]["units"][0]["patterns"][0]["gaps"]["kinds"]["include_not_found"],
            0
        );
    }

    #[test]
    fn status_and_check_report_all_mirror_gap_kinds() {
        let temp = tempdir().unwrap();
        let repo = temp.path().join("repo");
        let profile = temp.path().join("profile");
        let outside = temp.path().join("outside");
        let mirror_root = temp.path().join("mirror/repo");
        for path in [&repo, &profile, &outside, &mirror_root] {
            fs::create_dir_all(path).unwrap();
        }
        let solution = repo.join("Demo.sln");
        let main = repo.join("main.cpp");
        let estimated = repo.join("estimated.h");
        let unicode = repo.join("unicode.h");
        let new_header = repo.join("new.h");
        let outside_header = outside.join("outside.h");
        fs::write(&solution, b"").unwrap();
        fs::write(
            &main,
            b"#include \"estimated.h\"\n#include \"unicode.h\"\n#include \"new.h\"\n#include <outside.h>\n// \x82\xa0\n",
        )
        .unwrap();
        fs::write(&estimated, b"// \x82\xa0\n").unwrap();
        fs::write(&unicode, "// 日本語\n").unwrap();
        fs::write(&outside_header, b"// ascii\n").unwrap();
        fs::write(
            mirror_root.join("estimated.h"),
            fs::read(&estimated).unwrap(),
        )
        .unwrap();
        fs::write(mirror_root.join("unicode.h"), fs::read(&unicode).unwrap()).unwrap();
        fs::create_dir_all(mirror_root.join(".mixenc")).unwrap();
        fs::write(mirror_root.join(".mixenc/index.json"), b"index").unwrap();
        std::thread::sleep(std::time::Duration::from_millis(80));
        fs::write(&new_header, b"// new\n").unwrap();
        let database = profile.join("compile_commands.json");
        fs::write(
            &database,
            serde_json::to_vec(&serde_json::json!([{
                "directory": repo.to_string_lossy(),
                "file": main.to_string_lossy(),
                "arguments": [format!("/I{}", outside.to_string_lossy())]
            }]))
            .unwrap(),
        )
        .unwrap();
        let status_file = temp.path().join("status.json");
        fs::write(
            &status_file,
            serde_json::to_vec_pretty(&serde_json::json!({
                "solutions": [{
                    "path": solution,
                    "profiles": [{
                        "profile": "Debug|x64",
                        "active": false,
                        "database_exists": true,
                        "entries": 1,
                        "coverage": {"covered": 1, "total": 1},
                        "folder": profile
                    }]
                }]
            }))
            .unwrap(),
        )
        .unwrap();
        let report_file = temp.path().join("report.json");
        fs::write(
            &report_file,
            br#"[{"profile":"Debug|x64","database_exists":true,"coverage":{"covered":1,"total":1,"missing":[]},"stale":[],"unreadable":{},"projects":[]}]"#,
        )
        .unwrap();
        let script = temp.path().join("fake-tools.ps1");
        fs::write(
            &script,
            r#"
if ($args -contains '--version') { 'fake'; exit 0 }
if ($args -contains 'status') { Get-Content -Raw $env:REPOPROBE_FAKE_STATUS; exit 0 }
if ($args -contains 'check') { Get-Content -Raw $env:REPOPROBE_FAKE_REPORT; exit 0 }
if ($args -contains 'path') { 'null'; exit 0 }
if ($args -contains 'files') { Get-Content -Raw $env:REPOPROBE_FAKE_FILES; exit 0 }
if ($args -contains 'where') { ConvertTo-Json -Compress @{mirror=$env:REPOPROBE_FAKE_MIRROR}; exit 0 }
throw "unexpected: $args"
"#,
        )
        .unwrap();
        let tool = temp.path().join("fake-tool.cmd");
        fs::write(
            &tool,
            format!(
                "@powershell.exe -NoProfile -ExecutionPolicy Bypass -File \"{}\" %*\r\n",
                script.display()
            ),
        )
        .unwrap();
        let workspace = temp.path().join("workspace.code-workspace");
        fs::write(&workspace, br#"{"folders":[{"path":"repo"}]}"#).unwrap();
        let home = temp.path().join("home");
        let files_json = temp.path().join("files.json");
        let invoke = |args: &[&str]| {
            let mut command = Command::new(env!("CARGO_BIN_EXE_repoprobe"));
            command
                .env("REPOPROBE_HOME", &home)
                .env("REPOPROBE_LAZYMSBUILD", &tool)
                .env("REPOPROBE_MIXENC", &tool)
                .env("REPOPROBE_FAKE_STATUS", &status_file)
                .env("REPOPROBE_FAKE_REPORT", &report_file)
                .env("REPOPROBE_FAKE_FILES", &files_json)
                .env("REPOPROBE_FAKE_MIRROR", &mirror_root)
                .args(args);
            command.output().unwrap()
        };
        assert!(
            invoke(&["workspace", "add", workspace.to_str().unwrap()])
                .status
                .success()
        );
        let initial = json(invoke(&["status", "--json"]));
        let id = initial["repos"][0]["id"].as_str().unwrap();
        fs::create_dir_all(home.join("settings")).unwrap();
        fs::write(
            home.join("settings").join(format!("{id}.mixenc.json")),
            serde_json::to_vec(&serde_json::json!({
                "format_version": 1,
                "mirror": temp.path().join("mirror"),
                "repos": [{"path": repo}]
            }))
            .unwrap(),
        )
        .unwrap();
        fs::write(
            &files_json,
            serde_json::to_vec(&serde_json::json!({
                "files": [
                    {"path": main, "repo": "repo", "external": false, "judged": "broken", "read_as": null, "mirrored": false, "problem": {"kind":"skipped"}, "readonly": false, "major": null},
                    {"path": estimated, "repo": "repo", "external": false, "judged": "ambiguous-utf8-cp932", "read_as": null, "mirrored": true, "problem": null, "readonly": false, "major": "cp932"},
                    {"path": unicode, "repo": "repo", "external": false, "judged": "utf8", "read_as": null, "mirrored": true, "problem": null, "readonly": false, "major": "utf8"}
                ],
                "roots": [repo]
            }))
            .unwrap(),
        )
        .unwrap();
        let status = json(invoke(&["status", "--json", "--refresh"]));
        let pattern = &status["repos"][0]["units"][0]["patterns"][0];
        for kind in [
            "mirror_missing",
            "mirror_stale",
            "reading_estimated",
            "build_reading_mismatch",
        ] {
            assert_eq!(pattern["gaps"]["kinds"][kind], 1, "{kind}");
        }
        assert_eq!(status["repos"][0]["mirror"]["needed"], true);
        assert_eq!(status["repos"][0]["mirror"]["non_utf8"], 2);
        let detail = json(invoke(&["check", id, "Demo.sln", "Debug|x64", "--json"]));
        assert_eq!(detail["files"]["mirror_missing"][0]["reason"], "skipped");
        assert_eq!(
            detail["files"]["mirror_stale"][0]["path"].as_str(),
            Some(new_header.to_string_lossy().as_ref())
        );
        assert_eq!(
            detail["files"]["reading_estimated"][0]["path"].as_str(),
            Some(estimated.to_string_lossy().as_ref())
        );
        let mismatch = &detail["files"]["build_reading_mismatch"][0];
        assert_eq!(
            mismatch["path"].as_str(),
            Some(unicode.to_string_lossy().as_ref())
        );
        assert_eq!(mismatch["msvc"], "cp932");
        assert_eq!(mismatch["clangd"], "utf8");
        assert_eq!(
            mismatch["translation_unit"].as_str(),
            Some(main.to_string_lossy().as_ref())
        );
    }
}
