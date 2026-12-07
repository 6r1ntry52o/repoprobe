"""Independent acceptance of repoprobe stage 3b-1 (the short check) on the full messy fixture.

python -X utf8 -I tests/accept/stage3b.py --repoprobe <exe> --fixture <dir> --sandbox <dir>
    --lazymsbuild <exe with check --all-profiles> --clangd <clangd.exe>

The oracle is the fixture's answer table (expected.json, written by gen.py from what it wrote):
files in no project and sources excluded in every configuration are "nowhere"; the missing
header, the MIDL outputs and the #import target are missing; the C++/CLI source and the #import
user cannot be read by clang; the Makefile project has no database; the unregistered shared
sources and the vendor SDK header are outside the workspace. Run it on a freshly generated
fixture (builds leave outputs behind). Never touches the real tool state.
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

MARK = ".accept-3b"
UNIT = "B本体.sln"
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


def rel(path, root):
    """Root-relative with forward slashes, keeping the path's own case (Windows compares without it)."""
    p = os.path.abspath(path)
    r = os.path.abspath(root).rstrip("\\") + "\\"
    return p[len(r):].replace("\\", "/") if os.path.normcase(p).startswith(os.path.normcase(r)) else p.replace("\\", "/")


def lower_set(values):
    return {v.lower() for v in values}


def main():
    ap = argparse.ArgumentParser()
    for name in ("--repoprobe", "--fixture", "--sandbox", "--lazymsbuild", "--clangd"):
        ap.add_argument(name, required=True)
    a = ap.parse_args()
    fixture = pathlib.Path(a.fixture).resolve()
    expected = json.loads((fixture / "expected.json").read_text(encoding="utf-8"))
    exp_b = next(r for r in expected["repos"] if r["path"] == "src/リポB")["expect"]
    sb = pathlib.Path(a.sandbox).resolve()
    if sb.exists():
        if not (sb / MARK).exists():
            sys.exit(f"refusing to delete {sb}: no {MARK} marker")
        shutil.rmtree(sb)
    sb.mkdir(parents=True)
    (sb / MARK).write_text("created by tests/accept/stage3b.py\n", encoding="utf-8")
    (sb / "lmb-config").mkdir()
    (sb / "lmb-config" / "config.toml").write_text('[clangd]\nindex = "per-configuration"\n', encoding="utf-8")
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
    })
    real = pathlib.Path(os.environ["LOCALAPPDATA"])
    before = (sha(real / "clangd" / "config.yaml"), top_level(real / "lazymsbuild"), top_level(real / "repoprobe" / "repos"))
    restore = {}

    def run(*args, timeout=1800):
        return subprocess.run([a.repoprobe, *args], capture_output=True, encoding="utf-8", errors="replace", env=env, timeout=timeout)

    def run_json(*args, timeout=1800):
        r = run(*args, timeout=timeout)
        try:
            return r, json.loads(r.stdout)
        except json.JSONDecodeError:
            return r, None

    try:
        r = run("workspace", "add", str(fixture / "ws" / "〇〇開発.code-workspace"))
        check("register the workspace", r.returncode == 0, r.stderr.strip())
        _, status = run_json("status", "--json")
        repos = {pathlib.Path(x["path"]).name: x for x in status["repos"]}
        repo_b = repos["リポB"]
        root_b = repo_b["path"]

        def pattern(status_value, repo_id=repo_b["id"], unit=UNIT, profile=PROFILE):
            for repo in status_value["repos"]:
                if repo["id"] == repo_id:
                    for u in repo["units"]:
                        if u["path"] == unit:
                            for p in u["patterns"]:
                                if p["profile"] == profile:
                                    return p
            return None

        # "Nowhere" needs no database: project items come from lazymsbuild for every pattern.
        r, nowhere = run_json("check", repo_b["id"], "--json")
        un = (nowhere or {}).get("unassigned", {})
        expected_free = lower_set(set(exp_b["unassigned"]) | {"include/common_bridge.h"})
        got_free = lower_set(rel(p, root_b) for p in un.get("not_in_any_project", []))
        check("nowhere: not in any project = the answer table's 41 + include/common_bridge.h",
              got_free == expected_free, f"missing {sorted(expected_free - got_free)[:5]} extra {sorted(got_free - expected_free)[:5]}")
        got_excl = lower_set(rel(p, root_b) for p in un.get("excluded_everywhere", []))
        check("nowhere: excluded in every configuration = the answer table's 5",
              got_excl == lower_set(exp_b["excluded_everywhere"]), f"got {sorted(got_excl)}")
        check("nowhere is complete and totals 47", un.get("complete") is True and un.get("total") == 47, json.dumps({k: v for k, v in un.items() if not isinstance(v, list)}))
        check("excluded only in Release is not nowhere",
              not (lower_set(exp_b["excluded_release_only"]) & (got_free | got_excl)), "")

        r, _ = run_json("db", repo_b["id"], UNIT, PROFILE, "--wait", "--json")
        check("database job", r.returncode == 0, r.stderr.strip()[:300])
        r, _ = run_json("index", repo_b["id"], UNIT, PROFILE, "--wait", "--json")
        check("index job", r.returncode == 0, r.stderr.strip()[:300])
        run_json("status", "--json")
        t0 = time.time()
        _, status = run_json("status", "--json")
        warm = time.time() - t0
        p = pattern(status)
        g = p["gaps"]
        r, detail = run_json("check", repo_b["id"], UNIT, PROFILE, "--json")
        files = (detail or {}).get("files", {})
        print("   kinds: " + json.dumps(g["kinds"], ensure_ascii=False), flush=True)

        # Stage 3c added the mirror and clangd layers; this stage owns db, files, index and read.
        check("checked layers include db, files, index, read", {"db", "files", "index", "read"} <= set(g["checked"]), json.dumps(g["checked"]))
        check("db_build_drift is listed as unchecked", "db_build_drift" in g.get("unchecked_kinds", []), json.dumps(g.get("unchecked_kinds")))
        check("a fresh database: no stale project, no missing coverage",
              g["kinds"].get("db_stale") == 0 and g["kinds"].get("coverage_short") == 0, json.dumps(g["kinds"]))
        unb = lower_set(rel(x["path"], root_b) for x in files.get("unbuildable_project", []))
        check("the Makefile project cannot make a database", unb == lower_set(exp_b["unbuildable_projects"]), json.dumps(sorted(unb), ensure_ascii=False))
        # MSBuild writes the C++/CLI attributes source while extracting the database (design time), so
        # after a database job it exists (clang cannot read it: /clr); without it, it is a missing
        # generated translation unit.
        attributes = pathlib.Path(root_b) / "src" / "CLIブリッジ" / "x64" / "Debug" / ".NETFramework,Version=v4.7.2.AssemblyAttributes.cpp"
        gen = {(pathlib.PureWindowsPath(x["name"]).name.lower(), x["reason"]) for x in files.get("missing_generated", [])}
        want_gen = {("legacy_h.h", "include"), ("legacy.tlb", "import")}
        if not attributes.exists():
            want_gen.add((attributes.name.lower(), "translation_unit"))
        check("missing generated files: the MIDL header and the #import type library (and the C++/CLI attributes source when absent)",
              gen == want_gen, json.dumps(sorted(gen), ensure_ascii=False))
        nf = {(x["name"], x["reason"]) for x in files.get("include_not_found", [])}
        check("include not found: does_not_exist.h", ("does_not_exist.h", "not_found") in nf, json.dumps(sorted(nf), ensure_ascii=False))
        not_utf8 = [x for x in files.get("include_not_found", []) if x["reason"] == "not_utf8"]
        from_utf8 = sorted(lower_set(rel(f, root_b) for x in not_utf8 for f in x["from"]))
        want_utf8 = sorted(lower_set(f"src/モジュール00{n}/source_000.cpp" for n in range(1, 6)))
        check("include not found (not UTF-8): the CP932 relative path in modules 1-5", from_utf8 == want_utf8, json.dumps(from_utf8, ensure_ascii=False))
        check("no other include is reported missing", len(nf) == 2, json.dumps(sorted(nf), ensure_ascii=False))
        cu = {(rel(x["path"], root_b).lower(), x["reason"]) for x in files.get("clang_unreadable", [])}
        want_cu = {("src/cliブリッジ/bridge.cpp", "clr"), ("src/モジュール002/source_000.cpp", "import")}
        if attributes.exists():
            want_cu.add((rel(attributes, root_b).lower(), "clr"))
        check("clang cannot read: the C++/CLI sources and the #import user", cu == want_cu, json.dumps(sorted(cu), ensure_ascii=False))
        out = lower_set(rel(x, fixture) for x in files.get("outside_workspace", []))
        want_out = lower_set(["src/共有ソース/shared_util.cpp", "src/共有ソース/共有_設定.cpp", "src/共有ソース/shared_util.h", "src/外部SDK/include/vendor/vendor_001.h"])
        check("outside the workspace: the unregistered shared sources and the vendor SDK header", out == want_out, json.dumps(sorted(out), ensure_ascii=False))
        check("every clang error is explained: parse_errors 0", g["kinds"].get("parse_errors") == 0, json.dumps(files.get("parse_errors"), ensure_ascii=False))
        check("the index layer no longer counts the missing generated source",
              g["kinds"].get("index_stale") == 0 and g["kinds"].get("unindexed") == 0, json.dumps(g["kinds"]))
        check("total is the sum of the kinds", g["total"] == sum(g["kinds"].values()), json.dumps(g))
        check("warm status within 2 s", warm <= 2.0, f"{warm:.2f} s")
        print(f"   warm status {warm:.2f} s", flush=True)

        # One changed source: the short check sees a new missing include within 5 s.
        victim = pathlib.Path(root_b) / "src" / "モジュール010" / "source_001.cpp"
        restore[victim] = victim.read_bytes()
        victim.write_bytes(restore[victim] + b'\r\n#include "added_by_stage3b.h"\r\n')
        t0 = time.time()
        _, status = run_json("status", "--json")
        changed = time.time() - t0
        r, detail = run_json("check", repo_b["id"], UNIT, PROFILE, "--json")
        nf2 = {(x["name"], x["reason"]) for x in (detail or {}).get("files", {}).get("include_not_found", [])}
        check("a newly added missing include is found", ("added_by_stage3b.h", "not_found") in nf2, json.dumps(sorted(nf2), ensure_ascii=False))
        check("the short check after one change within 5 s", changed <= 5.0, f"{changed:.2f} s")
        print(f"   status after one change {changed:.2f} s", flush=True)
        victim.write_bytes(restore.pop(victim))

        # A pattern with a database but no index: db/files/read are counted, parse_errors is unchecked.
        r, _ = run_json("db", repo_b["id"], UNIT, "Release|x64", "--wait", "--json")
        _, status = run_json("status", "--json")
        g2 = pattern(status, profile="Release|x64")["gaps"]
        check("database without index: index not checked, parse_errors unchecked",
              "index" not in g2["checked"] and "parse_errors" in g2.get("unchecked_kinds", []), json.dumps(g2))
        check("database without index: the short-check kinds are still counted",
              g2["kinds"].get("unbuildable_project") == 1 and g2["kinds"].get("clang_unreadable", 0) >= 2
              and g2["kinds"].get("include_not_found") == 2, json.dumps(g2["kinds"]))
        print("   Release|x64 kinds: " + json.dumps(g2["kinds"], ensure_ascii=False), flush=True)

        # Four databases in the repository: the short check must stay cheap.
        for profile in ("Debug|x86", "Release|x86"):
            run_json("db", repo_b["id"], UNIT, profile, "--wait", "--json")
        run_json("status", "--json")
        timings = []
        for _ in range(2):
            t0 = time.time()
            run_json("status", "--json")
            timings.append(time.time() - t0)
        check("four databases: warm status within 1 s", max(timings) <= 1.0, ", ".join(f"{t:.2f}" for t in timings))
        victim = pathlib.Path(root_b) / "src" / "モジュール011" / "source_002.cpp"
        restore[victim] = victim.read_bytes()
        victim.write_bytes(restore[victim] + b"\r\n// touched by stage3b\r\n")
        t0 = time.time()
        run_json("status", "--json")
        changed4 = time.time() - t0
        victim.write_bytes(restore.pop(victim))
        check("four databases: status after one change within 5 s", changed4 <= 5.0, f"{changed4:.2f} s")
        print(f"   four databases: warm {max(timings):.2f} s, after one change {changed4:.2f} s", flush=True)
        a_repo = repos["リポA"]
        _, status = run_json("status", "--json")
        ua = next(x for x in status["repos"] if x["id"] == a_repo["id"]).get("unassigned")
        print("   リポA unassigned: " + json.dumps(ua, ensure_ascii=False), flush=True)
    finally:
        for path, data in restore.items():
            pathlib.Path(path).write_bytes(data)
    after = (sha(real / "clangd" / "config.yaml"), top_level(real / "lazymsbuild"), top_level(real / "repoprobe" / "repos"))
    check("no new real lazymsbuild state or repoprobe repository, clangd config unchanged", before == after, f"{before} -> {after}")
    failed = [name for name, ok, _ in results if not ok]
    print(f"{len(results) - len(failed)}/{len(results)} passed", flush=True)
    sys.exit(1 if failed else 0)


if __name__ == "__main__":
    main()
