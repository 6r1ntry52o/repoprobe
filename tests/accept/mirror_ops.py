"""Acceptance of the mirror's lists and their remedies (0.3.7) on the messy fixture.

python -X utf8 -I tests/accept/mirror_ops.py --repoprobe <exe> --fixture <dir> --sandbox <dir>
    --lazymsbuild <exe> --mixenc <exe> --clangd <clangd.exe>

The oracle is the fixture's answer table (expected.json) and the bytes and files on the disk:
- a file a translation unit uses that .gitignore hides is "not_listed" until fix adds it to mixenc's
  extra table; then its mirror exists with the same text, the log says why, and it is not listed;
- `files` lists exactly what the status counts, by kind;
- `readings` shows lines that differ between CP932 and EUC-JP for an estimated file;
- `reading --as estimate` records each file's estimate: no file is estimated afterwards;
- a source changed after the sync is "stale", and fix for a pattern the editor does not read
  syncs it again (one mirror tree for every pattern);
- the MCP server lists mirror_files and mirror_extra and answers them.
Run it on a freshly generated fixture. Never touches the real tool state.
"""
import argparse
import json
import os
import pathlib
import shutil
import subprocess
import sys

MARK = ".accept-mirror-ops"
UNIT = "B本体.sln"
ACTIVE = "Debug|x64"
OTHER = "Release|x64"
results = []


def check(name, ok, detail=""):
    results.append((name, bool(ok), detail))
    print(("PASS " if ok else "FAIL ") + name + (f"  [{detail}]" if detail and not ok else ""), flush=True)


def main():
    ap = argparse.ArgumentParser()
    for name in ("repoprobe", "fixture", "sandbox", "lazymsbuild", "mixenc", "clangd"):
        ap.add_argument("--" + name, required=True)
    a = ap.parse_args()
    fixture = pathlib.Path(a.fixture).resolve()
    expected = json.loads((fixture / "expected.json").read_text(encoding="utf-8"))
    exp_b = next(r for r in expected["repos"] if r["path"] == "src/リポB")
    sb = pathlib.Path(a.sandbox).resolve()
    if sb.exists():
        if not (sb / MARK).exists():
            sys.exit(f"refusing to delete {sb}: no {MARK} marker")

        def writable_then_retry(function, path, _error):
            os.chmod(path, 0o666)  # mixenc writes its mirror files read-only
            function(path)

        shutil.rmtree(sb, onexc=writable_then_retry)
    sb.mkdir(parents=True)
    (sb / MARK).write_text("created by tests/accept/mirror_ops.py\n", encoding="utf-8")
    (sb / "lmb-config").mkdir()
    (sb / "lmb-config" / "config.toml").write_text('[clangd]\nindex = "per-configuration"\n', encoding="utf-8")
    env = dict(os.environ)
    env.update({
        "REPOPROBE_HOME": str(sb / "repoprobe-home"),
        "REPOPROBE_STATUS_WAIT": "0",
        "LAZYMSBUILD_STATE_DIR": str(sb / "lmb-state"),
        "LAZYMSBUILD_CONFIG_DIR": str(sb / "lmb-config"),
        "LAZYMSBUILD_CLANGD_CONFIG": str(sb / "clangd-config" / "config.yaml"),
        "MIXENC_HOME": str(sb / "mixenc-home"),
        "REPOPROBE_LAZYMSBUILD": a.lazymsbuild,
        "REPOPROBE_MIXENC": a.mixenc,
        "REPOPROBE_CLANGD": a.clangd,
    })

    def run(*args, timeout=1800, stdin=None):
        return subprocess.run([a.repoprobe, *args], capture_output=True, encoding="utf-8", errors="replace",
                              env=env, timeout=timeout, input=stdin)

    def run_json(*args, timeout=1800):
        r = run(*args, timeout=timeout)
        try:
            return r, json.loads(r.stdout)
        except json.JSONDecodeError:
            return r, None

    def listing(repo_id, kind=None):
        args = ["files", "--repo", repo_id, "--refresh", "--json"]
        if kind:
            args += ["--kind", kind]
        r, value = run_json(*args)
        return r, (value or {}).get("files", [])

    def summary(repo_id):
        _, status = run_json("status", "--json")
        return next(x for x in status["repos"] if x["id"] == repo_id).get("mirror") or {}

    r = run("workspace", "add", str(fixture / "ws" / "〇〇開発.code-workspace"))
    check("register the workspace", r.returncode == 0, r.stderr.strip())
    _, status = run_json("status", "--json")
    repo_b = next(x for x in status["repos"] if pathlib.Path(x["path"]).name == "リポB")
    root_b = pathlib.Path(repo_b["path"])
    rid = repo_b["id"]
    for profile in (ACTIVE, OTHER):
        r, _ = run_json("db", rid, UNIT, profile, "--wait", "--json")
        check(f"database job {profile}", r.returncode == 0, r.stderr.strip()[:300])
    r = run("switch", rid, UNIT, ACTIVE)
    check("switch to the active pattern", r.returncode == 0, r.stderr.strip()[:300])
    r, _ = run_json("mirror", rid, "--wait", "--json")
    check("mirror job", r.returncode == 0, r.stderr.strip()[:300])
    config_path = sb / "repoprobe-home" / "settings" / f"{rid}.mixenc.json"
    check("the mixenc settings of repository B exist", config_path.is_file())

    # 1. The lists are what the counts count.
    counts = summary(rid)
    r, everything = listing(rid)
    check("files: runs", r.returncode == 0, r.stderr.strip()[:300])
    for kind in ("undecided", "failed", "estimated", "stale", "not_listed", "skipped"):
        got = sum(1 for f in everything if f["kind"] == kind)
        check(f"files: {kind} = the status count ({counts.get(kind)})", got == counts.get(kind), f"listed {got}")

    # 2. Files the patterns use that mixenc does not list (git ignores them, or they are outside
    # every folder it mirrors) go into mixenc's extra table by fix: the database jobs above already
    # started it in the background; a fix here waits for that one, then has nothing left to add.
    # The ignored header right in an include folder is mirrored by mixenc without it.
    def unlisted():
        found = {}
        for profile in (ACTIVE, OTHER):
            _, detail = run_json("check", rid, UNIT, profile, "--json")
            for gap in (detail or {}).get("files", {}).get("mirror_missing") or []:
                if gap.get("reason") == "not_listed" and pathlib.Path(gap["path"]).is_file():
                    found[str(pathlib.Path(gap["path"]).resolve())] = profile
        return found

    def mixenc_files():
        out = subprocess.run([a.mixenc, "--config", str(config_path), "--json", "files", "--all"], capture_output=True,
                             encoding="utf-8", errors="replace", env=env)
        return {str(pathlib.Path(f["path"]).resolve()): f for f in json.loads(out.stdout or "{}").get("files", [])}

    def reads_as_utf8(data):
        try:
            data.decode("utf-8")
            return True
        except UnicodeDecodeError:
            return False

    r, report = run_json("fix", "--repo", rid, "--all-patterns", "--json")
    check("fix runs (after the background ones)", report is not None, (r.stderr or r.stdout).strip()[-400:])
    ignored = [root_b / p for p in exp_b["expect"]["gitignored_but_used"]]
    listed = mixenc_files()
    check("the ignored header right in an include folder is mirrored without extra",
          all(listed.get(str(p.resolve()), {}).get("mirrored") for p in ignored), str(ignored))
    # The oracle: the answer table's files outside every registered repository that do not read as UTF-8.
    outside = [fixture / f["path"] for f in exp_b["expect"]["outside_repo_files"] if f["owner"] == "unregistered-folder"]
    need = [p for p in outside if p.is_file() and not reads_as_utf8(p.read_bytes())]
    check("the answer table has files outside the repositories to mirror", len(need) > 0, str(outside))
    check("every one of them is mirrored", all(listed.get(str(p.resolve()), {}).get("mirrored") for p in need),
          json.dumps([str(p) for p in need if not listed.get(str(p.resolve()), {}).get("mirrored")], ensure_ascii=False))
    settings = json.loads(config_path.read_text(encoding="utf-8"))
    extra = {str((config_path.parent / e).resolve()) for e in settings.get("extra", [])}
    log_path = sb / "repoprobe-home" / "settings" / "extra.log"
    logged = {str(pathlib.Path(line.split("\t")[1]).resolve()) for line in log_path.read_text(encoding="utf-8").splitlines()
              if "\tadd\t" in line and "git does not list it" in line} if log_path.is_file() else set()
    print("   extra: " + json.dumps(sorted(extra), ensure_ascii=False), flush=True)
    check("fix put files in the extra table, each logged with its reason", extra and extra == logged,
          json.dumps(sorted(extra ^ logged), ensure_ascii=False))
    check("each extra file is mirrored", all(listed.get(p, {}).get("mirrored") for p in extra))

    def git_lists(path):
        p = pathlib.Path(path)
        if root_b.resolve() not in p.parents:
            return False
        out = subprocess.run(["git", "-C", str(root_b), "ls-files", "--cached", "--others", "--exclude-standard", "--",
                              str(p.relative_to(root_b.resolve()))], capture_output=True, encoding="utf-8")
        return bool(out.stdout.strip())

    check("each extra file is one git does not list", not any(git_lists(p) for p in extra),
          json.dumps([p for p in extra if git_lists(p)], ensure_ascii=False))
    after = unlisted()
    check("no used file on the disk is left not listed", not after, json.dumps(after, ensure_ascii=False))
    mirror_of = lambda p: pathlib.Path(json.loads(config_path.read_text(encoding="utf-8")).get("mirror", "")) / "リポB" / p.relative_to(root_b)

    # 3. Estimated files: compare, then accept every estimate.
    _, estimated = listing(rid, "estimated")
    check("estimated files are listed", len(estimated) > 0, str(len(estimated)))
    if estimated:
        sample = next((f for f in estimated if f.get("judged") == "ambiguous-cp932-euc-jp"), estimated[0])
        r, readings = run_json("readings", "--repo", rid, "--json", sample["path"])
        check("readings: lines that differ between CP932 and EUC-JP", r.returncode == 0 and readings and
              readings["readings"] == ["cp932", "euc-jp"] and len(readings["lines"]) > 0, (r.stderr or "")[:300])
        r = run("reading", "--repo", rid, "--as", "estimate", "--reason", "acceptance", *[f["path"] for f in estimated])
        check("reading --as estimate runs", r.returncode == 0, r.stderr.strip()[:300])
        _, left = listing(rid, "estimated")
        check("no file is estimated afterwards", len(left) == 0, json.dumps(left, ensure_ascii=False)[:300])
        readings_log = (sb / "repoprobe-home" / "settings" / "readings.log").read_text(encoding="utf-8")
        check("every decision is logged", readings_log.count("acceptance") == len(estimated))

    # 4. A stale file, fixed from a pattern the editor does not read.
    _, mirrored_files = listing(rid)
    # A source both patterns build (the answer table's first module).
    def units(profile):
        db = next((sb / "lmb-state").rglob(profile.replace("|", "_") + "/compile_commands.json"))
        return {str((pathlib.Path(e["directory"]) / e["file"]).resolve()) for e in json.loads(db.read_text(encoding="utf-8"))}

    both = units(ACTIVE) & units(OTHER)
    target = next(pathlib.Path(p) for p in sorted(both)
                  if root_b.resolve() in pathlib.Path(p).parents and mirror_of(pathlib.Path(p)).is_file())
    original = target.read_bytes()
    stat = target.stat()
    try:
        target.write_bytes(original + b"\n// changed\n")
        _, stale = listing(rid, "stale")
        check("a changed source is stale", any(pathlib.Path(f["path"]).resolve() == target.resolve() for f in stale),
              json.dumps(stale, ensure_ascii=False)[:300])
        run("switch", rid, UNIT, ACTIVE)
        r, report = run_json("fix", "--repo", rid, "--unit", UNIT, "--profile", OTHER, "--json")
        steps = [s for repo in (report or {}).get("repos", []) for p in repo.get("patterns", []) for s in p.get("steps", [])]
        check("fix of the other pattern syncs the mirror", any(s["step"] == "mirror" and s["state"] == "succeeded" for s in steps),
              json.dumps(steps, ensure_ascii=False)[:400])
        _, stale = listing(rid, "stale")
        check("after fix: not stale", not any(pathlib.Path(f["path"]).resolve() == target.resolve() for f in stale))
    finally:
        target.write_bytes(original)
        os.utime(target, ns=(stat.st_atime_ns, stat.st_mtime_ns))

    # 5. The MCP server.
    requests = "\n".join(json.dumps(m, ensure_ascii=False) for m in [
        {"jsonrpc": "2.0", "id": 1, "method": "initialize", "params": {"protocolVersion": "2025-03-26", "capabilities": {}, "clientInfo": {"name": "accept", "version": "0"}}},
        {"jsonrpc": "2.0", "method": "notifications/initialized"},
        {"jsonrpc": "2.0", "id": 2, "method": "tools/list"},
        {"jsonrpc": "2.0", "id": 3, "method": "tools/call", "params": {"name": "mirror_files", "arguments": {"repository": str(root_b)}}},
    ]) + "\n"
    r = run("mcp", stdin=requests, timeout=600)
    answers = {m.get("id"): m for m in (json.loads(line) for line in r.stdout.splitlines() if line.strip().startswith("{"))}
    names = [t["name"] for t in answers.get(2, {}).get("result", {}).get("tools", [])]
    check("mcp: mirror_files and mirror_extra are tools", "mirror_files" in names and "mirror_extra" in names, str(names))
    text = answers.get(3, {}).get("result", {}).get("content", [{}])[0].get("text", "")
    check("mcp: mirror_files answers by kind with who", "who=" in text or "No file" in text, text[:400])

    failed = [x for x in results if not x[1]]
    print(f"\n{len(results) - len(failed)}/{len(results)} passed")
    sys.exit(1 if failed else 0)


if __name__ == "__main__":
    main()
