"""Independent acceptance of repoprobe stage 1a on the full messy fixture.

python -X utf8 -I tests/accept/stage1a.py --repoprobe <exe> --fixture <dir> --sandbox <dir> --lazymsbuild <exe>

Never touches the real repoprobe/lazymsbuild/mixenc/clangd state: everything goes to --sandbox.
The sandbox is deleted only when it carries this script's marker file.
"""
import argparse
import json
import os
import pathlib
import re
import shutil
import subprocess
import sys
import time

CPP = {".c", ".cc", ".cpp", ".cxx", ".c++", ".h", ".hh", ".hpp", ".hxx", ".inl", ".ipp", ".tlh", ".tli"}
MARK = ".accept-1a"
results = []


def check(name, ok, detail=""):
    results.append((name, bool(ok), detail))
    print(("PASS " if ok else "FAIL ") + name + (f"  [{detail}]" if detail and not ok else ""))


def key(p):
    return os.path.normcase(os.path.abspath(str(p))).rstrip("\\/")


def classify(path):
    try:
        with open(path, "rb") as f:
            chunk = f.read(8192)
    except OSError:
        return "unreadable"
    text = True
    if chunk[:2] in (b"\xff\xfe", b"\xfe\xff"):
        text = True
    elif b"\0" in chunk:
        odd = sum(1 for i in range(1, len(chunk), 2) if chunk[i] == 0)
        even = sum(1 for i in range(0, len(chunk), 2) if chunk[i] == 0)
        half = len(chunk) // 2
        # UTF-16 without BOM: NULs only on one side and on most of it (ASCII-heavy text)
        text = (odd == 0 or even == 0) and max(odd, even) >= half * 0.5
    if not text:
        return "binary"
    return "cpp" if pathlib.Path(path).suffix.lower() in CPP else "other_text"


def git_files(repo, *args):
    out = subprocess.run(["git", "-C", str(repo), "ls-files", "-z", *args], capture_output=True, check=True).stdout
    return [x.decode("utf-8") for x in out.split(b"\0") if x]


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("--repoprobe", required=True)
    ap.add_argument("--fixture", required=True)
    ap.add_argument("--sandbox", required=True)
    ap.add_argument("--lazymsbuild", required=True)
    ap.add_argument("--skip-sync", action="store_true")
    opt = ap.parse_args()
    fx = pathlib.Path(opt.fixture).resolve()
    sb = pathlib.Path(opt.sandbox).resolve()
    assert (fx / ".repoprobe-fixture").exists(), "not a fixture"
    if sb.exists():
        assert (sb / MARK).exists(), f"{sb} exists without {MARK}; refusing to delete"
        def _force(func, path, _exc):
            os.chmod(path, 0o666)  # git objects are read-only on Windows
            func(path)
        shutil.rmtree(sb, onexc=_force)
    sb.mkdir(parents=True)
    (sb / MARK).write_text("accept_1a sandbox\n", encoding="utf-8")
    (sb / "lmb-config").mkdir()
    (sb / "lmb-config" / "config.toml").write_text('[clangd]\nindex = "shared"\n', encoding="utf-8")
    env = dict(os.environ)
    env.update({
        "REPOPROBE_HOME": str(sb / "repoprobe-home"),
        # The oracle compares the state now: a status waits for every repository (0.3.3).
        "REPOPROBE_STATUS_WAIT": "0",
        "LAZYMSBUILD_STATE_DIR": str(sb / "lmb-state"),
        "LAZYMSBUILD_CONFIG_DIR": str(sb / "lmb-config"),
        "MIXENC_HOME": str(sb / "mixenc-home"),
        "REPOPROBE_LAZYMSBUILD": opt.lazymsbuild,
    })
    exp = json.loads((fx / "expected.json").read_text(encoding="utf-8"))

    def rp(*args, timed=False):
        t0 = time.perf_counter()
        r = subprocess.run([opt.repoprobe, *args], capture_output=True, env=env)
        dt = time.perf_counter() - t0
        if r.returncode != 0:
            print("repoprobe", args, "exit", r.returncode, r.stderr.decode("utf-8", "replace")[:2000])
        return (r, dt) if timed else r

    def status():
        r, dt = rp("status", "--json", timed=True)
        return json.loads(r.stdout.decode("utf-8")), dt

    for ws in exp["workspaces"]:
        r = rp("workspace", "add", str(fx / ws["file"]))
        check(f"workspace add {ws['file']}", r.returncode == 0)

    s, cold = status()
    s2, warm = status()
    s3, warm2 = status()
    print(f"status --json (no database): cold {cold:.2f}s, warm {warm:.2f}s / {warm2:.2f}s")
    check("warm status within 2 s (no database)", min(warm, warm2) <= 2.0, f"{warm:.2f}/{warm2:.2f}")

    def strip(x):
        x = dict(x)
        x.pop("generated_at", None)
        return x
    check("same JSON when nothing changed", strip(s2) == strip(s3))

    # workspaces and folders
    check("two workspaces", len(s["workspaces"]) == 2, str(len(s["workspaces"])))
    repos = {key(r["path"]): r for r in s["repos"]}
    for ws in exp["workspaces"]:
        got = next((w for w in s["workspaces"] if key(w["file"]) == key(fx / ws["file"])), None)
        check(f"workspace listed {ws['file']}", got is not None)
        if not got:
            continue
        want = sorted(key(fx / f["path"]) for f in ws["folders"])
        have = sorted(key(f["path"]) for f in got["folders"])
        check(f"folders of {ws['file']}", want == have, f"{have}")
    want_repos = {key(fx / r["path"]) for r in exp["repos"] if r["registered_in"]}
    check("repositories (each once)", set(repos) == want_repos and len(s["repos"]) == len(want_repos),
          f"{sorted(repos)}")
    ids = {r["id"] for r in s["repos"]}
    check("IDs distinct", len(ids) == len(s["repos"]))
    check("ID format", all(re.fullmatch(r".{1,12}-[0-9a-f]{6}", i) for i in ids), str(ids))
    a1, a2 = repos.get(key(fx / "src/リポA")), repos.get(key(fx / "other/リポA"))
    check("same-name repositories differ", a1 and a2 and a1["id"] != a2["id"])

    # units and configurations
    for er in exp["repos"]:
        if not er["registered_in"]:
            continue
        rr = repos.get(key(fx / er["path"]))
        if not rr:
            continue
        want = {u["path"].replace("\\", "/"): set(u["configurations"]) for u in er["units"]}
        have = {u["path"].replace("\\", "/"): {p["profile"] for p in u["patterns"]} for u in rr["units"]}
        check(f"units and configurations of {er['path']}", want == have,
              f"want {sorted(want)} have {sorted(have)}" + "".join(
                  f"; {k}: want {sorted(want[k])} have {sorted(have.get(k, []))}" for k in want if want[k] != have.get(k)))
        check(f"no pattern is new at first registration ({er['path']})",
              not any(p.get("new") for u in rr["units"] for p in u["patterns"]))

    # file counts, computed here independently
    for er in exp["repos"]:
        if not er["registered_in"]:
            continue
        repo = fx / er["path"]
        rr = repos.get(key(repo))
        if not rr:
            continue
        files = git_files(repo, "--cached", "--others", "--exclude-standard")
        ignored = git_files(repo, "--others", "--ignored", "--exclude-standard")
        counts = {"cpp": 0, "other_text": 0, "binary": 0}
        for f in files:
            c = classify(repo / f)
            counts[c] = counts.get(c, 0) + 1
        got = rr["files"]
        check(f"file count of {er['path']}", got.get("all") == len(files), f"{got.get('all')} vs {len(files)}")
        check(f"ignored count of {er['path']}", got.get("ignored") == len(ignored), f"{got.get('ignored')} vs {len(ignored)}")
        for k in ("cpp", "other_text", "binary"):
            check(f"{k} count of {er['path']}", got.get(k) == counts[k], f"{got.get(k)} vs {counts[k]}")

    ws_o = next((w for w in s["workspaces"] if "〇〇" in w["file"]), {})
    check("note on clangd.arguments --compile-commands-dir",
          any("compile-commands-dir" in n for n in ws_o.get("notes", [])), str(ws_o.get("notes")))

    # policies
    rb = repos[key(fx / "src/リポB")]["id"]
    ra = repos[key(fx / "src/リポA")]["id"]
    rp("skip", rb, "third_party/**")
    rp("set", ra, "samples/Demo.sln", "--policy", "hidden", "--reason", "rarely used")
    rp("set", ra, "YY.sln", "--policy", "excluded", "--reason", "x86 only")
    rp("set", ra, "YY.sln", "Debug|x86", "--policy", "target")
    s, _ = status()
    repos = {key(r["path"]): r for r in s["repos"]}
    b = repos[key(fx / "src/リポB")]
    check("skipped unit leaves units", all("third_party" not in u["path"] for u in b["units"]))
    check("skipped unit is reported", any("zlibish" in str(x) for x in b.get("skipped_units", [])), str(b.get("skipped_units")))
    a = repos[key(fx / "src/リポA")]
    demo = next(u for u in a["units"] if u["path"].replace("\\", "/") == "samples/Demo.sln")
    check("hidden unit", demo["policy"] == "hidden" and all(p["policy"] == "hidden" for p in demo["patterns"]))
    yy = next(u for u in a["units"] if u["path"] == "YY.sln")
    pol = {p["profile"]: p["policy"] for p in yy["patterns"]}
    check("pattern policy wins over its unit's", pol.get("Debug|x86") == "target" and pol.get("Release|x64") == "excluded", str(pol))

    if not opt.skip_sync:
        repo_b = fx / "src/リポB"
        t0 = time.perf_counter()
        r = subprocess.run([opt.lazymsbuild, "-C", str(repo_b), "--solution", str(repo_b / "B本体.sln"), "sync",
                            "--profile", "Debug|x64", "--force"], capture_output=True, env=env)
        print(f"lazymsbuild sync: exit {r.returncode}, {time.perf_counter() - t0:.1f}s")
        s, cold = status()
        _, warm = status()
        _, warm2 = status()
        print(f"status --json (one database): cold {cold:.2f}s, warm {warm:.2f}s / {warm2:.2f}s")
        check("warm status within 2 s (one database)", min(warm, warm2) <= 2.0, f"{warm:.2f}/{warm2:.2f}")
        repos = {key(r["path"]): r for r in s["repos"]}
        b = repos[key(fx / "src/リポB")]
        unit = next(u for u in b["units"] if u["path"] == "B本体.sln")
        p = next(p for p in unit["patterns"] if p["profile"] == "Debug|x64")
        print(json.dumps({k: p.get(k) for k in ("db", "files", "index", "active")}, ensure_ascii=False, indent=1)[:3000])
        check("database entries 6437", p["db"] and p["db"]["entries"] == 6437, str(p["db"]))
        f = p.get("files") or {}
        check("translation units inside the repository 6435", f.get("translation_units") == 6435, str(f.get("translation_units")))
        out = f.get("outside_repo") or {}
        flat = json.dumps(out, ensure_ascii=False)
        check("two outside translation units (共有ソース)", (out.get("other") or {}).get("translation_units") == 2, flat[:300])
        check("共通ライブラリ include is registered", "共通ライブラリ" in json.dumps(out.get("registered"), ensure_ascii=False), flat[:300])
        check("外部SDK include is other", "外部SDK" in json.dumps(out.get("other"), ensure_ascii=False), flat[:300])
        check("active pattern marked", p.get("active") is True)

    # orphans, on a copy so the fixture itself is not renamed
    src = sb / "orphan-src" / "リポA"
    shutil.copytree(fx / "other/リポA", src)
    wsf = sb / "orphan-src" / "orphan.code-workspace"
    wsf.write_text(json.dumps({"folders": [{"path": "リポA"}]}, ensure_ascii=False), encoding="utf-8")
    rp("workspace", "add", str(wsf))
    s, _ = status()
    oid = next(r["id"] for r in s["repos"] if key(r["path"]) == key(src))
    check("no orphan before the move", not any(o.get("id") == oid for o in s.get("orphans", [])))
    moved = sb / "orphan-src" / "リポA-moved"
    src.rename(moved)
    s, _ = status()
    o = next((o for o in s.get("orphans", []) if o.get("id") == oid), None)
    check("moved repository becomes an orphan with reason and size", o is not None and o.get("reason") and isinstance(o.get("size"), int), str(o))
    rp("repo", "move", oid, str(moved))
    s, _ = status()
    check("repo move clears the orphan", not any(o.get("id") == oid for o in s.get("orphans", [])))
    check("repo move keeps the ID", any(r["id"] == oid and key(r["path"]) == key(moved) for r in s["repos"]))

    bad = [r for r in results if not r[1]]
    print(f"\n{len(results) - len(bad)}/{len(results)} passed")
    return 1 if bad else 0


if __name__ == "__main__":
    sys.exit(main())
