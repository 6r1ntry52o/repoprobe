"""Independent acceptance of build jobs and the last-build record on the full messy fixture (v3).

python -X utf8 -I tests/accept/build_jobs.py --repoprobe <exe> --fixture <dir> --sandbox <dir>
    --lazymsbuild <exe with --keep-active>

Builds 共通.slnx Debug|x64 (expected to succeed), リポA XX.sln Debug|x86 (expected to fail: the
fixture's deliberate errors), then starts B本体.sln Debug|x64 and cancels it. Checks the job
states, repos/<ID>/builds.json, the `build` field of `status --json`, and that cancelling leaves
no MSBuild or compiler behind. Never touches the real repoprobe, lazymsbuild, mixenc or clangd
state: everything goes to --sandbox, deleted only when it carries this script's marker file.
The builds write their outputs (Debug folders, .tlog, MIDL headers) into the fixture itself:
regenerate it (gen.py --force) before a stage that compares the fixture with expected.json.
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

MARK = ".accept-build"
TOOLS = {"msbuild.exe", "cl.exe", "link.exe", "lib.exe", "lazymsbuild.exe", "vctip.exe", "tracker.exe"}
results = []


def check(name, ok, detail=""):
    results.append((name, bool(ok), detail))
    print(("PASS " if ok else "FAIL ") + name + (f"  [{detail}]" if detail and not ok else ""), flush=True)


def sha(path):
    try:
        return hashlib.sha256(pathlib.Path(path).read_bytes()).hexdigest()
    except OSError:
        return None


def tool_pids():
    out = subprocess.run(["tasklist", "/FO", "CSV", "/NH"], capture_output=True, encoding="oem", errors="replace").stdout
    pids = set()
    for line in out.splitlines():
        parts = [x.strip('"') for x in line.split('","')]
        if len(parts) > 1 and parts[0].lower() in TOOLS:
            pids.add((parts[0].lower(), int(parts[1])))
    return pids


def top_level(folder):
    """Top-level names only: the person may be using the real tools meanwhile (new logs, caches)."""
    folder = pathlib.Path(folder)
    return sorted(p.name for p in folder.iterdir()) if folder.exists() else None


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("--repoprobe", required=True)
    ap.add_argument("--fixture", required=True)
    ap.add_argument("--sandbox", required=True)
    ap.add_argument("--lazymsbuild", required=True)
    a = ap.parse_args()
    fixture = pathlib.Path(a.fixture).resolve()
    sb = pathlib.Path(a.sandbox).resolve()
    if sb.exists():
        if not (sb / MARK).exists():
            sys.exit(f"refusing to delete {sb}: no {MARK} marker")
        shutil.rmtree(sb)
    sb.mkdir(parents=True)
    (sb / MARK).write_text("created by tests/accept/build_jobs.py\n", encoding="utf-8")
    (sb / "lmb-config").mkdir()
    (sb / "lmb-config" / "config.toml").write_text('[clangd]\nindex = "per-configuration"\n', encoding="utf-8")
    clangd_config = sb / "clangd-config" / "config.yaml"
    env = dict(os.environ)
    env.update({
        "REPOPROBE_HOME": str(sb / "repoprobe-home"),
        # The oracle compares the state now: a status waits for every repository (0.3.3).
        "REPOPROBE_STATUS_WAIT": "0",
        "LAZYMSBUILD_STATE_DIR": str(sb / "lmb-state"),
        "LAZYMSBUILD_CONFIG_DIR": str(sb / "lmb-config"),
        "LAZYMSBUILD_CLANGD_CONFIG": str(clangd_config),
        "MIXENC_HOME": str(sb / "mixenc-home"),
        "REPOPROBE_LAZYMSBUILD": a.lazymsbuild,
    })
    real_clangd_config = pathlib.Path(os.environ["LOCALAPPDATA"]) / "clangd" / "config.yaml"
    real_lmb = pathlib.Path(os.environ["LOCALAPPDATA"]) / "lazymsbuild"
    real_home = pathlib.Path(os.environ["LOCALAPPDATA"]) / "repoprobe"
    before = (sha(real_clangd_config), top_level(real_lmb), top_level(real_home / "repos"))

    def run(*args, timeout=900):
        return subprocess.run([a.repoprobe, *args], capture_output=True, encoding="utf-8", errors="replace", env=env, timeout=timeout)

    def run_json(*args, timeout=900):
        r = run(*args, timeout=timeout)
        try:
            return r, json.loads(r.stdout)
        except json.JSONDecodeError:
            return r, None

    workspace = fixture / "ws" / "〇〇開発.code-workspace"
    r = run("workspace", "add", str(workspace))
    check("register the workspace", r.returncode == 0, r.stderr.strip())
    r, status = run_json("status", "--json")
    check("status before any build", r.returncode == 0 and status is not None, r.stderr.strip())
    repos = {pathlib.Path(repo["path"]).name + ("@other" if "other" in pathlib.Path(repo["path"]).parts else ""): repo for repo in status["repos"]}
    common, repo_a, repo_b = repos["共通ライブラリ"], repos["リポA"], repos["リポB"]
    root = pathlib.Path(status["root"])

    def builds(repo):
        path = root / "repos" / repo["id"] / "builds.json"
        return json.loads(path.read_text(encoding="utf-8")) if path.exists() else None

    def pattern_build(repo_id, unit, profile):
        r, value = run_json("status", "--json")
        for repo in value["repos"]:
            if repo["id"] != repo_id:
                continue
            for u in repo["units"]:
                if u["path"] != unit:
                    continue
                for p in u["patterns"]:
                    if p["profile"] == profile:
                        return p["build"], p["db"]
        return None, None

    # 1. A build that succeeds.
    started = time.time()
    r, job = run_json("build", common["id"], "共通.slnx", "Debug|x64", "--wait", "--json")
    seconds = time.time() - started
    ok_job = job is not None and job.get("state") == "succeeded"
    check("共通.slnx Debug|x64 build succeeds", r.returncode == 0 and ok_job, f"exit {r.returncode} {r.stderr.strip()[:300]}")
    record = (builds(common) or {}).get("builds", {}).get("共通.slnx|Debug|x64")
    check("builds.json records the success", record is not None and record["state"] == "succeeded"
          and record["errors"] == 0 and record["error"] is None and record["job"] == (job or {}).get("id")
          and record["at"] == (job or {}).get("finished_at"), json.dumps(record, ensure_ascii=False))
    check("the success log exists", record is not None and pathlib.Path(record["log"]).is_file(), (record or {}).get("log", ""))
    build, db = pattern_build(common["id"], "共通.slnx", "Debug|x64")
    check("status shows the success on the pattern", build == record, json.dumps(build, ensure_ascii=False))
    check("the build also made the database", db is not None and db["entries"] > 0, json.dumps(db, ensure_ascii=False))
    print(f"   build 共通.slnx Debug|x64: {seconds:.1f} s", flush=True)

    # 2. A build that fails on the fixture's deliberate errors.
    started = time.time()
    r, job = run_json("build", repo_a["id"], "XX.sln", "Debug|x86", "--wait", "--json")
    seconds = time.time() - started
    check("XX.sln Debug|x86 build fails", r.returncode == 1 and job is not None and job.get("state") == "failed",
          f"exit {r.returncode} {(job or {}).get('state')}")
    record = (builds(repo_a) or {}).get("builds", {}).get("XX.sln|Debug|x86")
    first_line = ((job or {}).get("error") or "").splitlines()[0:1]
    check("builds.json records the failure with its first line", record is not None and record["state"] == "failed"
          and record["errors"] > 0 and [record["error"]] == first_line, json.dumps(record, ensure_ascii=False))
    build, _ = pattern_build(repo_a["id"], "XX.sln", "Debug|x86")
    check("status shows the failure on the pattern", build == record, json.dumps(build, ensure_ascii=False))
    print(f"   build XX.sln Debug|x86: {seconds:.1f} s, error: {(record or {}).get('error')}", flush=True)

    # 3. A cancelled build keeps the previous record (none here) and leaves nothing running.
    tools_before = tool_pids()
    r, job = run_json("build", repo_b["id"], "B本体.sln", "Debug|x64", "--json")
    job_id = (job or {}).get("id")
    check("B本体.sln Debug|x64 build is queued", r.returncode == 0 and job_id, r.stderr.strip())
    deadline = time.time() + 120
    state = None
    while time.time() < deadline:
        _, jobs = run_json("jobs", "--all", "--json")
        state = next((j["state"] for j in jobs or [] if j["id"] == job_id), None)
        if state == "running" and tool_pids() - tools_before:
            break
        time.sleep(0.5)
    check("the build reaches MSBuild", state == "running" and bool(tool_pids() - tools_before), f"state {state}")
    time.sleep(3)
    started = time.time()
    r = run("cancel", job_id, "--json")
    check("cancel is accepted", r.returncode == 0, r.stderr.strip())
    final = None
    while time.time() - started < 30:
        _, jobs = run_json("jobs", "--all", "--json")
        final = next((j for j in jobs or [] if j["id"] == job_id), None)
        if final and final["state"] in ("cancelled", "failed", "succeeded"):
            break
        time.sleep(0.25)
    stopped = time.time() - started
    leftover = set()
    while time.time() - started < 30:
        leftover = tool_pids() - tools_before
        if not leftover:
            break
        time.sleep(0.25)
    check("the job ends cancelled within 5 s", final is not None and final["state"] == "cancelled" and stopped <= 5,
          f"{(final or {}).get('state')} after {stopped:.1f} s")
    check("no MSBuild or compiler is left", not leftover, str(sorted(leftover)))
    record = (builds(repo_b) or {}).get("builds", {}).get("B本体.sln|Debug|x64")
    check("a cancelled build writes no record", record is None, json.dumps(record, ensure_ascii=False))

    after = (sha(real_clangd_config), top_level(real_lmb), top_level(real_home / "repos"))
    check("no new real lazymsbuild state or repoprobe repository, clangd config unchanged", before == after,
          f"{before} -> {after}")
    failed = [name for name, ok, _ in results if not ok]
    print(f"{len(results) - len(failed)}/{len(results)} passed", flush=True)
    sys.exit(1 if failed else 0)


if __name__ == "__main__":
    main()
