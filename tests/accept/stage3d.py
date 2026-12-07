"""Independent acceptance of repoprobe stage 3d (the automatic upkeep) on the messy fixture.

python -X utf8 -I tests/accept/stage3d.py --repoprobe <exe> --fixture <dir> --sandbox <dir>
    --lazymsbuild <exe> --clangd <clangd.exe>

With the fixture's shared library (src/共通ライブラリ, 共通.slnx Debug|x64):
- a changed source shows as index drift, and `repoprobe fix` brings the drift back to 0; a
  second fix with nothing changed runs nothing;
- git hooks: switching to a branch that adds a source to a project returns at once and, without
  anything else, leaves the pattern with no automatic gap (the database names the new source and
  the index holds it); switching back does the same the other way;
- a database job that a person asks for runs fix after it (the index follows the change).
The oracle is the files and git, never repoprobe's code: the database is read as JSON, the
automatic kinds must be 0, and the new source must be in the database. State lives in the
sandbox; the repository gets its branch, files and hooks back at the end.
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

MARK = ".accept-3d"
UNIT = "共通.slnx"
PROFILE = "Debug|x64"
BRANCH = "accept-3d"
AUTO = ("db_stale", "index_stale", "unindexed", "index_old_database", "mirror_stale")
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


def main():
    ap = argparse.ArgumentParser()
    for name in ("--repoprobe", "--fixture", "--sandbox", "--lazymsbuild", "--clangd"):
        ap.add_argument(name, required=True)
    a = ap.parse_args()
    fixture = pathlib.Path(a.fixture).resolve()
    repo = fixture / "src" / "共通ライブラリ"
    sb = pathlib.Path(a.sandbox).resolve()
    if sb.exists():
        if not (sb / MARK).exists():
            sys.exit(f"refusing to delete {sb}: no {MARK} marker")
        shutil.rmtree(sb)
    sb.mkdir(parents=True)
    (sb / MARK).write_text("created by stage3d.py\n", encoding="utf-8")
    (sb / "lmb-config").mkdir()
    (sb / "lmb-config" / "config.toml").write_text('[clangd]\nindex = "per-configuration"\n', encoding="utf-8")
    (sb / "tmp").mkdir()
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
        "REPOPROBE_CLANGD": a.clangd,
        "TEMP": str(sb / "tmp"),
        "TMP": str(sb / "tmp"),
        "GIT_AUTHOR_NAME": "accept", "GIT_AUTHOR_EMAIL": "accept@example.com",
        "GIT_COMMITTER_NAME": "accept", "GIT_COMMITTER_EMAIL": "accept@example.com",
    })
    home = sb / "repoprobe-home"
    real = pathlib.Path(os.environ["LOCALAPPDATA"])
    before = (sha(real / "clangd" / "config.yaml"), top_level(real / "lazymsbuild"), top_level(real / "repoprobe" / "repos"))

    def run(*args, timeout=900):
        return subprocess.run([a.repoprobe, *args], capture_output=True, encoding="utf-8", errors="replace", env=env, timeout=timeout)

    def run_json(*args, timeout=900):
        r = run(*args, timeout=timeout)
        try:
            return r, json.loads(r.stdout)
        except json.JSONDecodeError:
            return r, None

    def git(*args):
        return subprocess.run(["git", *args], cwd=repo, capture_output=True, encoding="utf-8", errors="replace", env=env, timeout=300)

    status_text = git("status", "--porcelain").stdout
    head = git("rev-parse", "HEAD").stdout.strip()
    branch = git("rev-parse", "--abbrev-ref", "HEAD").stdout.strip()
    if status_text.strip() or git("rev-parse", "--verify", "--quiet", BRANCH).returncode == 0:
        sys.exit(f"{repo} must be clean and have no {BRANCH} branch: regenerate the fixture (gen.py --force)")
    hooks_dir = repo / ".git" / "hooks"
    hooks_before = top_level(hooks_dir)
    root_db_before = (repo / "compile_commands.json").exists()
    changed = {}

    def edit(rel, extra):
        path = repo / rel
        changed.setdefault(path, path.read_bytes())
        path.write_bytes(changed[path] + extra.encode("utf-8"))

    def gaps(repo_id):
        r, value = run_json("check", repo_id, UNIT, PROFILE, "--json")
        return (value or {}).get("gaps", {}).get("kinds", {}), (value or {})

    def auto(kinds):
        return {k: v for k, v in kinds.items() if k in AUTO and v}

    def database_files(db_path):
        entries = json.loads(pathlib.Path(db_path).read_text(encoding="utf-8"))
        out = set()
        for e in entries:
            f = pathlib.Path(e["file"])
            f = f if f.is_absolute() else pathlib.Path(e.get("directory") or repo) / f
            out.add(os.path.normcase(os.path.abspath(f)))
        return out

    def wait_fix(log, since, limit=900):
        started = time.time()
        while time.time() - started < limit:
            if log.exists() and log.stat().st_mtime >= since:
                text = log.read_text(encoding="utf-8", errors="replace")
                if any(line.startswith("fixed ") for line in text.splitlines()):
                    return text, time.time() - started
            time.sleep(0.5)
        return (log.read_text(encoding="utf-8", errors="replace") if log.exists() else ""), None

    try:
        r = run("workspace", "add", str(fixture / "ws" / "〇〇開発.code-workspace"))
        check("register the workspace", r.returncode == 0, r.stderr.strip())
        _, status = run_json("status", "--json")
        repo_id = next(x["id"] for x in status["repos"] if pathlib.Path(x["path"]).name == "共通ライブラリ")
        log = home / "logs" / f"fix-{repo_id}.log"
        r, report = run_json("prepare", repo_id, "--unit", UNIT, "--profile", PROFILE, "--no-settings", "--build", "never", "--json", timeout=1800)
        check("prepare makes the database and the index", report is not None and any(s["step"] == "index" and s["state"] == "succeeded" for s in report["repos"][0]["steps"]),
              (r.stdout or r.stderr)[-400:])
        kinds, value = gaps(repo_id)
        check("prepared: no automatic gap", not auto(kinds), json.dumps(kinds))

        # 1. A changed source drifts from the index; fix brings it back.
        edit("src/Common1/common_1.cpp", "\n// accept-3d: a changed line\nint accept_3d_changed() { return 3; }\n")
        kinds, _ = gaps(repo_id)
        check("a changed source is index drift", kinds.get("index_stale", 0) >= 1, json.dumps(kinds))
        r, fixed = run_json("fix", "--repo", repo_id, "--json")
        pattern = fixed["repos"][0]["patterns"][0] if fixed and fixed["repos"] and fixed["repos"][0]["patterns"] else {}
        check("fix runs the index again", any(s["step"] == "index" and s["state"] == "succeeded" for s in pattern.get("steps", [])), json.dumps(pattern)[:400])
        check("fix reports what it fixed", pattern.get("fixed", 0) >= 1 and "index_stale" not in pattern.get("after", {}), json.dumps(pattern)[:400])
        kinds, _ = gaps(repo_id)
        check("after fix: the drift is 0", not auto(kinds), json.dumps(kinds))
        t = time.time()
        r, again = run_json("fix", "--repo", repo_id, "--json")
        took = time.time() - t
        steps = again["repos"][0]["patterns"][0]["steps"] if again else None
        check("a second fix with nothing changed runs nothing", steps == [], json.dumps(steps))
        check("and returns within 5 s", took < 5, f"{took:.1f}s")

        # Put the source back (and the index with it) before git sees the tree.
        for path, data in changed.items():
            path.write_bytes(data)
        changed.clear()
        run_json("fix", "--repo", repo_id, "--json")

        # 2. A branch that adds a source to a project, made before the hooks are in.
        git("checkout", "-q", "-b", BRANCH)
        (repo / "src" / "Common1" / "accept3d_new.cpp").write_text("int accept_3d_new() { return 4; }\n", encoding="utf-8")
        project = repo / "src" / "Common1" / "Common1.vcxproj"
        data = project.read_bytes()
        marker = b'<ClCompile Include="common_1.cpp" />'
        check("the project names its source", marker in data, data[:300])
        newline = b"\r\n" if b"\r\n" in data else b"\n"
        project.write_bytes(data.replace(marker, marker + newline + b'    <ClCompile Include="accept3d_new.cpp" />', 1))
        # Only these two: lazymsbuild keeps the active database at the repository's root, untracked.
        git("add", "src/Common1/accept3d_new.cpp", "src/Common1/Common1.vcxproj")
        r = git("commit", "-q", "-m", "accept-3d: a new source")
        check("commit the branch", r.returncode == 0, r.stderr)
        git("checkout", "-q", branch)
        run_json("fix", "--repo", repo_id, "--json")
        kinds, _ = gaps(repo_id)
        check("back on the first branch, settled: no automatic gap", not auto(kinds), json.dumps(kinds))

        r, states = run_json("hooks", "install", repo_id, "--json")
        check("hooks install", states and states[0]["state"] == "installed", (r.stdout or r.stderr)[-300:])

        new_source = os.path.normcase(str(repo / "src" / "Common1" / "accept3d_new.cpp"))
        db_path = None
        _, status = run_json("status", "--json")
        for x in status["repos"]:
            if x["id"] == repo_id:
                for u in x["units"]:
                    for p in u["patterns"]:
                        if u["path"] == UNIT and p["profile"] == PROFILE:
                            db_path = p["db"]["path"]
        for target, present in ((BRANCH, True), (branch, False)):
            since = time.time()
            t = time.time()
            r = git("checkout", "-q", target)
            took = time.time() - t
            check(f"checkout {target} returns at once", r.returncode == 0 and took < 5, f"{took:.1f}s {r.stderr}")
            text, waited = wait_fix(log, since)
            check(f"checkout {target}: the hook ran fix in the background", waited is not None, text[-400:])
            kinds, value = gaps(repo_id)
            check(f"checkout {target}: no automatic gap left", not auto(kinds), json.dumps(kinds))
            in_db = new_source in database_files(db_path)
            check(f"checkout {target}: the database {'names' if present else 'no longer names'} the new source", in_db == present, str(in_db))
            left = [line for line in text.splitlines() if line.startswith("  ai") or line.startswith("  human")]
            check(f"checkout {target}: what is left is only for a person or an agent", all(k not in line for line in left for k in AUTO), "\n".join(left))

        # 3. A database job a person asks for runs fix after it.
        edit("src/Common2/common_2.cpp", "\n// accept-3d: follow-up\n")
        kinds, _ = gaps(repo_id)
        check("a changed source is index drift again", kinds.get("index_stale", 0) >= 1, json.dumps(kinds))
        since = time.time()
        r, job = run_json("db", repo_id, UNIT, PROFILE, "--wait", "--json", timeout=1800)
        check("the database job succeeds", job is not None and job.get("state") == "succeeded", (r.stdout or r.stderr)[-300:])
        text, waited = wait_fix(log, since)
        check("the database job ran fix after it", waited is not None, text[-400:])
        kinds, _ = gaps(repo_id)
        check("after the follow-up: no automatic gap", not auto(kinds), json.dumps(kinds))
    finally:
        for path, data in changed.items():
            path.write_bytes(data)
        run("hooks", "uninstall", "--json")
        git("checkout", "-q", branch)
        git("branch", "-D", BRANCH)
        new_file = repo / "src" / "Common1" / "accept3d_new.cpp"
        if new_file.exists() and git("ls-files", "--error-unmatch", str(new_file)).returncode != 0:
            new_file.unlink()
        root_db = repo / "compile_commands.json"
        if not root_db_before and root_db.exists() and git("ls-files", "--error-unmatch", "compile_commands.json").returncode != 0:
            root_db.unlink()
        check("the repository is back: same branch, HEAD and a clean tree",
              git("rev-parse", "HEAD").stdout.strip() == head and git("rev-parse", "--abbrev-ref", "HEAD").stdout.strip() == branch
              and not git("status", "--porcelain").stdout.strip(), git("status", "--porcelain").stdout)
        check("the hooks folder is as it was", top_level(hooks_dir) == hooks_before, f"{top_level(hooks_dir)} vs {hooks_before}")
        after = (sha(real / "clangd" / "config.yaml"), top_level(real / "lazymsbuild"), top_level(real / "repoprobe" / "repos"))
        check("the real tool state is untouched", after == before, f"{after} vs {before}")

    failed = [name for name, ok, _ in results if not ok]
    print(f"\n{len(results) - len(failed)}/{len(results)} passed")
    sys.exit(1 if failed else 0)


if __name__ == "__main__":
    main()
