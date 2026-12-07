"""Independent acceptance of repoprobe stage 3c-3 (does the editor's clangd read the pattern's DB).

python -X utf8 -I tests/accept/stage3c3.py --repoprobe <exe> --fixture <dir> --sandbox <dir>
    --lazymsbuild <exe> --mixenc <exe built from mixenc's committed HEAD> --clangd <clangd.exe>

The oracle is the fixture's workspace files and answer table (the trap "clangd.arguments
--compile-commands-dir" in 〇〇開発), the databases on disk and what a real clangd is told, never
repoprobe's code:
- 〇〇開発 points every repository at リポA's folder, which holds no compile_commands.json: no
  repository reads its pattern's DB there (リポB needs the mirror and the editor is not the entry);
- a workspace whose clangd.arguments name the pattern's DB folder reads it ("correct");
- a workspace whose clangd is mixenc's entry reads the mirror's DB for リポB ("entry");
- an unchanged second status does not run clangd again.
clangd's own user config (%LOCALAPPDATA%\\clangd\\config.yaml) cannot be moved to the sandbox; it is
only read, and the script checks it is left as it was. Never touches the real repoprobe,
lazymsbuild or mixenc state.
"""
import argparse
import hashlib
import json
import os
import pathlib
import shutil
import subprocess
import sys
import time

MARK = ".accept-3c3"
PROFILE = "Debug|x64"
results = []


def check(name, ok, detail=""):
    results.append((name, bool(ok), detail))
    print(("PASS " if ok else "FAIL ") + name + (f"  [{detail}]" if detail and not ok else ""), flush=True)


def sha(path):
    try:
        return hashlib.sha256(pathlib.Path(path).read_bytes()).hexdigest()
    except OSError:
        return None


def top_level(folder):
    folder = pathlib.Path(folder)
    return sorted(p.name for p in folder.iterdir()) if folder.exists() else None


def same_file(a, b):
    try:
        return os.path.samefile(a, b)
    except OSError:
        return False


def main():
    ap = argparse.ArgumentParser()
    for name in ("--repoprobe", "--fixture", "--sandbox", "--lazymsbuild", "--mixenc", "--clangd"):
        ap.add_argument(name, required=True)
    a = ap.parse_args()
    fixture = pathlib.Path(a.fixture).resolve()
    expected = json.loads((fixture / "expected.json").read_text(encoding="utf-8"))
    trap_ws = next(w for w in expected["workspaces"] if "clangd.arguments --compile-commands-dir" in w.get("traps", []))
    sb = pathlib.Path(a.sandbox).resolve()
    if sb.exists():
        if not (sb / MARK).exists():
            sys.exit(f"refusing to delete {sb}: no {MARK} marker")

        def writable_then_retry(function, path, _error):
            os.chmod(path, 0o666)  # mixenc writes its mirror files read-only
            function(path)

        shutil.rmtree(sb, onexc=writable_then_retry)
    sb.mkdir(parents=True)
    (sb / MARK).write_text("created by tests/accept/stage3c3.py\n", encoding="utf-8")
    (sb / "lmb-config").mkdir()
    (sb / "lmb-config" / "config.toml").write_text('[clangd]\nindex = "per-configuration"\n', encoding="utf-8")
    vscode_settings = sb / "vscode-user-settings.json"
    vscode_settings.write_text(json.dumps({"clangd.path": a.clangd}), encoding="utf-8")
    env = dict(os.environ)
    env.update({
        "REPOPROBE_HOME": str(sb / "repoprobe-home"),
        # The oracle compares the state now: a status waits for every repository (0.3.3).
        "REPOPROBE_STATUS_WAIT": "0",
        "LAZYMSBUILD_STATE_DIR": str(sb / "lmb-state"),
        "LAZYMSBUILD_CONFIG_DIR": str(sb / "lmb-config"),
        "LAZYMSBUILD_CLANGD_CONFIG": str(sb / "clangd-config" / "config.yaml"),
        "MIXENC_HOME": str(sb / "mixenc-home"),
        "REPOPROBE_LAZYMSBUILD": a.lazymsbuild,
        "REPOPROBE_MIXENC": a.mixenc,
        "REPOPROBE_CLANGD": a.clangd,
        "REPOPROBE_VSCODE_SETTINGS": str(vscode_settings),
    })
    real = pathlib.Path(os.environ["LOCALAPPDATA"])
    before = (sha(real / "clangd" / "config.yaml"), top_level(real / "lazymsbuild"),
              top_level(real / "repoprobe" / "repos"), top_level(real / "mixenc"))

    def run(*args, timeout=1800):
        return subprocess.run([a.repoprobe, *args], capture_output=True, encoding="utf-8", errors="replace", env=env, timeout=timeout)

    def run_json(*args, timeout=1800):
        r = run(*args, timeout=timeout)
        try:
            return r, json.loads(r.stdout)
        except json.JSONDecodeError:
            return r, None

    def status_for(workspace):
        r, value = run_json("status", "--workspace", str(workspace), "--json")
        if value is None:
            print("   status failed: " + (r.stderr or r.stdout)[:400], flush=True)
        return value

    def repo_named(value, name):
        return next(x for x in value["repos"] if pathlib.Path(x["path"]).name == name)

    def active_pattern(repo):
        for unit in repo["units"]:
            for p in unit["patterns"]:
                if p["active"]:
                    return unit["path"], p
        return None, None

    trap = fixture / "ws" / "〇〇開発.code-workspace"
    check("the answer table marks 〇〇開発 with the clangd trap", trap_ws["file"].endswith("〇〇開発.code-workspace"), trap_ws["file"])
    r = run("workspace", "add", str(trap))
    check("register 〇〇開発", r.returncode == 0, r.stderr.strip())
    status = status_for(trap)
    repo_a, repo_b, common = repo_named(status, "リポA"), repo_named(status, "リポB"), repo_named(status, "共通ライブラリ")
    root_a, root_b, root_common = (pathlib.Path(x["path"]) for x in (repo_a, repo_b, common))

    # A database for each repository's pattern, made the active one (the editor's pattern).
    for repo, unit in ((repo_a, "XX.sln"), (repo_b, "B本体.sln"), (common, "共通.slnx")):
        r, _ = run_json("db", repo["id"], unit, PROFILE, "--wait", "--json")
        r2, _ = run_json("switch", repo["id"], unit, PROFILE, "--json")
        check(f"{pathlib.Path(repo['path']).name}: make the DB of {unit} {PROFILE} and switch to it", r.returncode == 0 and r2.returncode == 0,
              (r.stderr or r2.stderr).strip()[:300])
    (root_a / "compile_commands.json").unlink(missing_ok=True)
    status = status_for(trap)

    # 1. The trap: --compile-commands-dir=<リポA> sends every repository to a folder with no DB.
    check("there is no compile_commands.json in リポA's folder (the trap's target)", not (root_a / "compile_commands.json").exists())
    for name in ("リポA", "共通ライブラリ"):
        c = repo_named(status, name).get("clangd") or {}
        check(f"〇〇開発 / {name}: clangd reads no DB of the pattern (wrong)", c.get("state") == "wrong" and c.get("reason") in ("no_database", "other_database"),
              json.dumps(c, ensure_ascii=False)[:400])
        check(f"〇〇開発 / {name}: the trap's argument was given to clangd",
              any(arg.startswith("--compile-commands-dir=") and same_file(arg.split("=", 1)[1], root_a) for arg in c.get("arguments", [])),
              json.dumps(c.get("arguments"), ensure_ascii=False))
    cb = repo_named(status, "リポB").get("clangd") or {}
    check("〇〇開発 / リポB: needs the mirror and the editor's clangd is not the entry (wrong, not_entry)",
          cb.get("state") == "wrong" and cb.get("reason") == "not_entry", json.dumps(cb, ensure_ascii=False)[:300])
    unit_a, pattern_a = active_pattern(repo_named(status, "リポA"))
    gaps = (pattern_a or {}).get("gaps") or {}
    check("the editor's pattern counts one clangd gap and the layer is checked",
          gaps.get("kinds", {}).get("clangd_wrong_database") == 1 and "clangd" in gaps.get("checked", []), json.dumps(gaps, ensure_ascii=False)[:300])
    r, detail = run_json("check", repo_a["id"], unit_a, pattern_a["profile"], "--json")
    check("check --json shows the same clangd gap", (detail or {}).get("gaps", {}).get("kinds", {}).get("clangd_wrong_database") == 1,
          json.dumps((detail or {}).get("gaps"), ensure_ascii=False)[:300])
    others = [p for u in repo_named(status, "リポA")["units"] for p in u["patterns"]
              if not p["active"] and p["policy"] == "target" and p.get("gaps") and "db_missing" not in p["gaps"]["kinds"]]
    check("other target patterns with a DB: clangd layer checked, no clangd gap",
          all("clangd" in p["gaps"]["checked"] and p["gaps"]["kinds"].get("clangd_wrong_database", 0) == 0 for p in others), f"{len(others)} patterns")

    # 2. A workspace whose clangd is told the pattern's DB folder: correct.
    db_a = pathlib.Path(pattern_a["db"]["path"])
    good = sb / "good.code-workspace"
    good.write_text(json.dumps({"folders": [{"path": str(root_a)}],
                                "settings": {"clangd.arguments": [f"--compile-commands-dir={db_a.parent}"]}}, ensure_ascii=False), encoding="utf-8")
    r = run("workspace", "add", str(good))
    check("register a workspace that names the pattern's DB", r.returncode == 0, r.stderr.strip())
    status = status_for(good)
    ca = repo_named(status, "リポA").get("clangd") or {}
    check("good workspace / リポA: clangd reads the pattern's DB (correct)",
          ca.get("state") == "correct" and same_file(ca.get("loaded") or "", db_a) or (ca.get("state") == "correct" and same_file(pathlib.Path(ca.get("loaded") or "") / "compile_commands.json", db_a)),
          json.dumps(ca, ensure_ascii=False)[:400])
    gaps = active_pattern(repo_named(status, "リポA"))[1]["gaps"]
    check("good workspace: no clangd gap", gaps["kinds"].get("clangd_wrong_database", 0) == 0 and "clangd" in gaps["checked"], json.dumps(gaps)[:300])
    t0 = time.time()
    again = status_for(good)
    took = time.time() - t0
    check("unchanged: the second status reuses the result (same checked_at)",
          (repo_named(again, "リポA").get("clangd") or {}).get("checked_at") == ca.get("checked_at"), f"{took:.2f} s")
    print(f"   second status {took:.2f} s", flush=True)
    errors = ca.get("config_errors") or []
    print(f"   clangd config errors seen (from the real user config): {json.dumps(errors, ensure_ascii=False)[:300]}", flush=True)
    check("config errors point at real lines of a real file",
          all(pathlib.Path(e["file"]).is_file() and 0 < e["line"] <= len(pathlib.Path(e["file"]).read_text(encoding="utf-8", errors="replace").splitlines()) + 1 for e in errors),
          json.dumps(errors, ensure_ascii=False)[:300])

    # 3. The entry: mixenc as the editor's clangd for リポB, after a mirror.
    r, _ = run_json("mirror", repo_b["id"], "--wait", "--json", timeout=3600)
    check("リポB: mirror job", r.returncode == 0, (r.stderr or r.stdout).strip()[:300])
    settings_dir = sb / "repoprobe-home" / "settings"
    mixenc_cfg = settings_dir / f"{repo_b['id']}.mixenc.json"
    entry_ws = sb / "entry.code-workspace"
    entry_ws.write_text(json.dumps({"folders": [{"path": str(root_b)}],
                                    "settings": {"clangd.path": a.mixenc,
                                                 "clangd.arguments": ["clangd", "--mixenc-config", str(mixenc_cfg),
                                                                      f"--compile-commands-dir={root_a}"]}}, ensure_ascii=False), encoding="utf-8")
    r = run("workspace", "add", str(entry_ws))
    check("register a workspace whose clangd is mixenc's entry", r.returncode == 0, r.stderr.strip())
    status = status_for(entry_ws)
    ce = repo_named(status, "リポB").get("clangd") or {}
    mirror_dir = pathlib.Path(json.loads(mixenc_cfg.read_text(encoding="utf-8"))["mirror"]) / root_b.name
    repo_state = json.loads((mirror_dir / ".mixenc" / "repo.json").read_text(encoding="utf-8"))
    mirror_db_dir = repo_state.get("profile_db_dir") or (repo_state.get("db") or {}).get("config_dir")
    check("the mirror has a DB folder for the pattern (mixenc's state)", bool(mirror_db_dir) and (pathlib.Path(mirror_db_dir) / "compile_commands.json").is_file(),
          json.dumps(repo_state.get("db"), ensure_ascii=False)[:300])
    check("entry workspace / リポB: clangd reads the mirror's DB (entry)",
          ce.get("state") == "entry" and mirror_db_dir and (same_file(ce.get("loaded") or "", pathlib.Path(mirror_db_dir) / "compile_commands.json")
                                                          or same_file(pathlib.Path(ce.get("loaded") or "") / "compile_commands.json", pathlib.Path(mirror_db_dir) / "compile_commands.json")),
          json.dumps(ce, ensure_ascii=False)[:500])
    check("entry: the file clangd read is in the mirror", str(ce.get("file", "")).lower().startswith(str(mirror_dir).lower()), ce.get("file"))
    check("entry: mixenc's own options are not passed to clangd",
          not any(x.startswith(("--compile-commands-dir", "--mixenc-config", "--path-mappings")) or x == "clangd" for x in ce.get("arguments", [])[:-2]),
          json.dumps(ce.get("arguments"), ensure_ascii=False))

    after = (sha(real / "clangd" / "config.yaml"), top_level(real / "lazymsbuild"),
             top_level(real / "repoprobe" / "repos"), top_level(real / "mixenc"))
    check("no new real lazymsbuild, repoprobe or mixenc state; clangd config unchanged", before == after, f"{before} -> {after}")
    for repo in (root_a, root_b, root_common):
        (repo / "compile_commands.json").unlink(missing_ok=True)
    failed = [name for name, ok, _ in results if not ok]
    print(f"{len(results) - len(failed)}/{len(results)} passed", flush=True)
    sys.exit(1 if failed else 0)


if __name__ == "__main__":
    main()
