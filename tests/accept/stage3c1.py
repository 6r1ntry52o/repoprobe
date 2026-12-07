"""Independent acceptance of repoprobe stage 3c-1 (the mirror layer) on the full messy fixture.

python -X utf8 -I tests/accept/stage3c1.py --repoprobe <exe> --fixture <dir> --sandbox <dir>
    --lazymsbuild <exe> --mixenc <exe built from mixenc's committed HEAD> --clangd <clangd.exe>

The oracle is the fixture's answer table (expected.json, written by gen.py from what it wrote) and
the bytes of the files themselves, never repoprobe's or mixenc's code:
- a repository needs a mirror when one of its C/C++ files does not read as UTF-8 (or is UTF-16);
- "cannot decide CP932 or EUC-JP" = the bytes decode as both and hold no 0x81-0x9F byte;
- the estimated readings are the answer table's ambiguous-utf8-cp932 files;
- build/reading mismatches are the answer table's build_reading_mismatch list, less the files the
  mirror has not written (undecided), which have no clangd reading yet;
- a mirror is stale when its original changed after the last sync (a touch with the same bytes,
  synced, is not: mixenc keeps such a mirror file as it was).
Run it on a freshly generated fixture. Never touches the real tool state.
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

MARK = ".accept-3c1"
UNIT = "B本体.sln"
PROFILE = "Debug|x64"
CPP = {".c", ".cc", ".cpp", ".cxx", ".c++", ".h", ".hh", ".hpp", ".hxx", ".inl", ".ipp", ".tlh", ".tli"}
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
    p = os.path.abspath(path)
    r = os.path.abspath(root).rstrip("\\") + "\\"
    return p[len(r):].replace("\\", "/") if os.path.normcase(p).startswith(os.path.normcase(r)) else p.replace("\\", "/")


def lower_set(values):
    return {v.lower() for v in values}


def reads_as_utf8(data):
    if data.startswith(b"\xff\xfe") or data.startswith(b"\xfe\xff"):
        return False
    if data.startswith(b"\xef\xbb\xbf"):
        data = data[3:]
    try:
        data.decode("utf-8")
        return True
    except UnicodeDecodeError:
        return False


def undecided(data):
    """CP932 or EUC-JP cannot be decided: both decode, not UTF-8, no CP932-only lead byte."""
    if reads_as_utf8(data) or all(b < 0x80 for b in data):
        return False
    try:
        data.decode("cp932")
        data.decode("euc_jp")
    except UnicodeDecodeError:
        return False
    return not any(0x81 <= b <= 0x9F for b in data)


def paths_of(items):
    out = []
    for item in items or []:
        out.append(item["path"] if isinstance(item, dict) else item)
    return out


def main():
    ap = argparse.ArgumentParser()
    for name in ("--repoprobe", "--fixture", "--sandbox", "--lazymsbuild", "--mixenc", "--clangd"):
        ap.add_argument(name, required=True)
    a = ap.parse_args()
    fixture = pathlib.Path(a.fixture).resolve()
    expected = json.loads((fixture / "expected.json").read_text(encoding="utf-8"))
    by_path = {r["path"]: r for r in expected["repos"]}
    exp_b, exp_a = by_path["src/リポB"], by_path["src/リポA"]
    sb = pathlib.Path(a.sandbox).resolve()
    if sb.exists():
        if not (sb / MARK).exists():
            sys.exit(f"refusing to delete {sb}: no {MARK} marker")

        def writable_then_retry(function, path, _error):
            os.chmod(path, 0o666)  # mixenc writes its mirror files read-only
            function(path)

        shutil.rmtree(sb, onexc=writable_then_retry)
    sb.mkdir(parents=True)
    (sb / MARK).write_text("created by tests/accept/stage3c1.py\n", encoding="utf-8")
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
        "REPOPROBE_MIXENC": a.mixenc,
        "REPOPROBE_CLANGD": a.clangd,
    })
    real = pathlib.Path(os.environ["LOCALAPPDATA"])
    before = (sha(real / "clangd" / "config.yaml"), top_level(real / "lazymsbuild"),
              top_level(real / "repoprobe" / "repos"), top_level(real / "mixenc"))
    restore = {}

    def run(*args, timeout=1800):
        return subprocess.run([a.repoprobe, *args], capture_output=True, encoding="utf-8", errors="replace", env=env, timeout=timeout)

    def run_json(*args, timeout=1800):
        r = run(*args, timeout=timeout)
        try:
            return r, json.loads(r.stdout)
        except json.JSONDecodeError:
            return r, None

    def pattern(status_value, repo_id, unit, profile):
        for repo in status_value["repos"]:
            if repo["id"] == repo_id:
                for u in repo["units"]:
                    if u["path"] == unit:
                        for p in u["patterns"]:
                            if p["profile"] == profile:
                                return p
        return None

    def repo_of(status_value, repo_id):
        return next(x for x in status_value["repos"] if x["id"] == repo_id)

    try:
        r = run("workspace", "add", str(fixture / "ws" / "〇〇開発.code-workspace"))
        check("register the workspace", r.returncode == 0, r.stderr.strip())
        _, status = run_json("status", "--json")
        repos = {pathlib.Path(x["path"]).name: x for x in status["repos"]}
        repo_b, repo_a = repos["リポB"], repos["リポA"]
        root_b, root_a = pathlib.Path(repo_b["path"]), pathlib.Path(repo_a["path"])

        # Which repositories need a mirror: decided from the bytes of their C/C++ files.
        for name, repo in repos.items():
            files = [pathlib.Path(repo["path"]) / f["path"] for f in by_path.get(rel(repo["path"], fixture), {}).get("files", [])]
            want = any(p.suffix.lower() in CPP and p.is_file() and not reads_as_utf8(p.read_bytes()) for p in files)
            got = (repo.get("mirror") or {}).get("needed")
            check(f"{name}: mirror needed = {want}", got is want, json.dumps(repo.get("mirror"), ensure_ascii=False))

        # Repository A (UTF-8 only): the App02 sources without /utf-8 are the only mismatches.
        r, _ = run_json("db", repo_a["id"], "XX.sln", PROFILE, "--wait", "--json")
        check("repository A: database job", r.returncode == 0, r.stderr.strip()[:300])
        _, status = run_json("status", "--json")
        ga = pattern(status, repo_a["id"], "XX.sln", PROFILE)["gaps"]
        r, detail_a = run_json("check", repo_a["id"], "XX.sln", PROFILE, "--json")
        mis_a = lower_set(rel(p, root_a) for p in paths_of((detail_a or {}).get("files", {}).get("build_reading_mismatch")))
        check("repository A: the mirror layer is checked", "mirror" in ga["checked"], json.dumps(ga["checked"]))
        check("repository A: mismatches = the 20 App02 sources", mis_a == lower_set(exp_a["expect"]["build_reading_mismatch"]),
              f"missing {sorted(lower_set(exp_a['expect']['build_reading_mismatch']) - mis_a)[:3]} extra {sorted(mis_a - lower_set(exp_a['expect']['build_reading_mismatch']))[:3]}")
        check("repository A: no mirror gaps", all(ga["kinds"].get(k, 0) == 0 for k in ("mirror_missing", "mirror_stale", "reading_estimated")), json.dumps(ga["kinds"]))

        # Repository B before any mirror: every analysed file that is not UTF-8 is "not mirrored".
        r, _ = run_json("db", repo_b["id"], UNIT, PROFILE, "--wait", "--json")
        check("repository B: database job", r.returncode == 0, r.stderr.strip()[:300])
        _, status = run_json("status", "--json")
        gb = pattern(status, repo_b["id"], UNIT, PROFILE)["gaps"]
        r, detail = run_json("check", repo_b["id"], UNIT, PROFILE, "--json")
        files = (detail or {}).get("files", {})
        missing = paths_of(files.get("mirror_missing"))
        check("before the mirror: the mirror layer is checked", "mirror" in gb["checked"], json.dumps(gb["checked"]))
        check("before the mirror: files not mirrored are counted", gb["kinds"].get("mirror_missing", 0) == len(missing) > 1000,
              json.dumps(gb["kinds"]))
        not_utf8 = [p for p in missing if not reads_as_utf8(pathlib.Path(p).read_bytes())]
        check("before the mirror: every one of them is not UTF-8", len(not_utf8) == len(missing), f"{len(missing) - len(not_utf8)} read as UTF-8")
        mis_before = set(paths_of(files.get("build_reading_mismatch")))
        check("before the mirror: an unmirrored file is not also a mismatch", not (mis_before & set(missing)),
              f"{len(mis_before & set(missing))} counted twice")
        print("   before the mirror: " + json.dumps(gb["kinds"], ensure_ascii=False), flush=True)

        # The mirror follows the editor's pattern (lazymsbuild's active one): switch to it first.
        r, _ = run_json("switch", repo_b["id"], UNIT, PROFILE, "--json")
        check("repository B: switch to the pattern", r.returncode == 0, r.stderr.strip()[:300])

        # The mirror job: settings written, registered, synced.
        t0 = time.time()
        r, job = run_json("mirror", repo_b["id"], "--wait", "--json", timeout=3600)
        took = time.time() - t0
        check("mirror job succeeds", r.returncode == 0 and (job or {}).get("state") == "succeeded", (r.stderr or r.stdout).strip()[:400])
        print(f"   mirror job {took:.1f} s: " + json.dumps((job or {}).get("result"), ensure_ascii=False)[:400], flush=True)
        settings = sb / "repoprobe-home" / "settings" / f"{repo_b['id']}.mixenc.json"
        if not settings.exists():
            root_json = sb / "repoprobe-home" / "root.json"
            if root_json.exists():
                settings = pathlib.Path(json.loads(root_json.read_text(encoding="utf-8"))["root"]) / "settings" / f"{repo_b['id']}.mixenc.json"
        check("the mirror settings file is written", settings.exists(), str(settings))
        side = json.loads(settings.read_text(encoding="utf-8")) if settings.exists() else {}
        mirror_dir = pathlib.Path(side.get("mirror", "/nonexistent"))
        check("the mirror sits under the root's repos/<ID>/mirror",
              mirror_dir.parts[-3:] == ("repos", repo_b["id"], "mirror") and mirror_dir.is_dir(), str(mirror_dir))
        registered = sb / "mixenc-home" / "workspaces.json"
        check("the settings file is registered with mixenc (in the sandbox)",
              registered.exists() and settings.name in registered.read_text(encoding="utf-8"), str(registered))
        before_side = settings.read_bytes() if settings.exists() else b""
        r, _ = run_json("mirror", repo_b["id"], "--wait", "--json", timeout=3600)
        check("a second mirror job leaves the settings file as it was", settings.exists() and settings.read_bytes() == before_side, "")

        # The repository summary after the mirror.
        _, status = run_json("status", "--json")
        mb = repo_of(status, repo_b["id"]).get("mirror") or {}
        print("   repo.mirror: " + json.dumps(mb, ensure_ascii=False), flush=True)
        b_files = [root_b / f["path"] for f in exp_b["files"] if f.get("tracked", True)]
        oracle_undecided = {str(p).lower() for p in b_files if p.is_file() and undecided(p.read_bytes())}
        check("repo.mirror: synced, and the time is set", mb.get("needed") is True and mb.get("synced_at"), json.dumps(mb))
        # mixenc stage 7 mirrors those files by an estimate instead of leaving them undecided.
        stage7 = mb.get("undecided") == 0 and len(oracle_undecided) > 0
        check("repo.mirror: undecided = files reading as CP932 and EUC-JP alike (bytes; binaries apart), or 0 from mixenc stage 7",
              mb.get("undecided") == (0 if stage7 else len(oracle_undecided)),
              f"{mb.get('undecided')} vs {len(oracle_undecided)}")
        oracle_binary = [f for f in exp_b["files"] if f["category"] in ("binary", "binary-cpp-ext") and f.get("tracked", True)]
        check("repo.mirror: binaries counted apart (the answer table's binary files)", mb.get("binary") == len(oracle_binary) > 0,
              f"{mb.get('binary')} vs {len(oracle_binary)}")
        ambiguous = lower_set(str(root_b / f["path"]) for f in exp_b["files"] if f["category"] == "ambiguous-utf8-cp932")
        check("repo.mirror: estimated = the 20 UTF-8-or-CP932 files (+ the CP932-or-EUC-JP files from mixenc stage 7)",
              mb.get("estimated") == len(ambiguous) + (len(oracle_undecided) if stage7 else 0), f"{mb.get('estimated')}")
        check("repo.mirror: nothing stale right after the sync", mb.get("stale") == 0, json.dumps(mb))

        # The pattern's mirror layer.
        gb = pattern(status, repo_b["id"], UNIT, PROFILE)["gaps"]
        r, detail = run_json("check", repo_b["id"], UNIT, PROFILE, "--json")
        files = (detail or {}).get("files", {})
        print("   after the mirror: " + json.dumps(gb["kinds"], ensure_ascii=False), flush=True)
        missing = lower_set(paths_of(files.get("mirror_missing")))
        ignored_used = lower_set(str(root_b / p) for p in exp_b["expect"]["gitignored_but_used"])
        outside_not_utf8 = {p for p in missing if not p.startswith(str(root_b).lower() + "\\")
                            and not reads_as_utf8(pathlib.Path(p).read_bytes())}
        allowed_missing = oracle_undecided | ignored_used | outside_not_utf8
        check("not mirrored: undecided files, ignored generated files, outside files not UTF-8", missing and missing <= allowed_missing,
              f"{sorted(missing - allowed_missing)[:3]}")
        reasons = {item["path"].lower(): item["reason"] for item in files.get("mirror_missing") or []}
        # With the pattern switched, mixenc takes the DB's files too: a generated header git ignores
        # is mirrored. Were it not, it would be "not listed" (never "stale").
        mirror_repo = mirror_dir / root_b.name
        stale_after = lower_set(paths_of(files.get("mirror_stale")))
        check("a generated file git ignores and the DB reads: mirrored, or not listed (never stale)",
              all(((mirror_repo / rel(p, root_b)).is_file() and p not in missing) or reasons.get(p) == "not_listed" for p in ignored_used)
              and not (ignored_used & stale_after),
              json.dumps({p: reasons.get(p) for p in ignored_used}, ensure_ascii=False))
        est = lower_set(paths_of(files.get("reading_estimated")))
        check("estimated: only the UTF-8-or-CP932 files", est <= ambiguous, f"{sorted(est - ambiguous)[:3]}")
        check("stale: none right after the sync", gb["kinds"].get("mirror_stale", 1) == 0, json.dumps(gb["kinds"]))
        mis_items = files.get("build_reading_mismatch") or []
        mis = lower_set(rel(p, root_b) for p in paths_of(mis_items))
        undecided_rel = {rel(p, root_b).lower() for p in oracle_undecided}
        want_mis = lower_set(exp_b["expect"]["build_reading_mismatch"]) - undecided_rel
        # The answer table lists repository B's own files. A file outside it that B's translation units
        # read is a mismatch when its bytes are UTF-8 (not ASCII, no BOM) and the unit has no /utf-8:
        # MSVC reads it as CP932, clangd (no mirror of it) as UTF-8. Decided here from the bytes and the DB.
        db_path = pathlib.Path(gb_db_path) if (gb_db_path := (pattern(status, repo_b["id"], UNIT, PROFILE).get("db") or {}).get("path")) else None
        db_entries = json.loads(db_path.read_text(encoding="utf-8")) if db_path and db_path.is_file() else []
        args_by_file = {os.path.normcase(os.path.join(e["directory"], e["file"])): " ".join(e.get("arguments") or [e.get("command", "")]).lower() for e in db_entries}

        def outside_mismatch(item):
            p = pathlib.Path(item["path"])
            data = p.read_bytes()
            if str(p).lower().startswith(str(root_b).lower() + "\\") or data.startswith(b"\xef\xbb\xbf"):
                return False
            if all(b < 0x80 for b in data) or not reads_as_utf8(data):
                return False
            args = args_by_file.get(os.path.normcase(item.get("translation_unit") or ""), None)
            return args is not None and not any(f in args for f in ("/utf-8", "-utf-8", "/source-charset:utf-8", "/source-charset:.65001"))

        outside_ok = {rel(i["path"], root_b).lower() for i in mis_items if outside_mismatch(i)}
        check("mismatches: none outside the answer table (outside files judged from their bytes and the DB)",
              mis <= want_mis | outside_ok, f"extra {sorted(mis - want_mis - outside_ok)[:5]}")
        print(f"   outside mismatches confirmed from bytes and DB: {sorted(outside_ok)}", flush=True)
        want_tu = {p for p in want_mis if p.endswith(".cpp")} - lower_set(exp_b["expect"]["excluded_everywhere"])
        check("mismatches: every translation unit of the answer table is found", want_tu <= mis, f"missing {sorted(want_tu - mis)[:5]}")
        print(f"   mismatches {len(mis)} of {len(want_mis)} in the answer table (headers no source includes are not analysed)", flush=True)
        check("total is the sum of the kinds", gb["total"] == sum(gb["kinds"].values()), json.dumps(gb))

        # One changed source: stale within 5 s; back to the old bytes and time: not stale.
        victim = root_b / "src" / "モジュール010" / "source_001.cpp"
        st = victim.stat()
        restore[victim] = (victim.read_bytes(), st.st_atime_ns, st.st_mtime_ns)
        time.sleep(1.1)
        victim.write_bytes(restore[victim][0] + b"\r\n// touched by stage3c1\r\n")
        t0 = time.time()
        _, status = run_json("status", "--json")
        changed = time.time() - t0
        r, detail = run_json("check", repo_b["id"], UNIT, PROFILE, "--json")
        stale = lower_set(paths_of((detail or {}).get("files", {}).get("mirror_stale")))
        check("a changed source is stale", str(victim).lower() in stale, json.dumps(sorted(stale)[:3], ensure_ascii=False))
        check("the short check after one change within 5 s", changed <= 5.0, f"{changed:.2f} s")
        print(f"   status after one change {changed:.2f} s", flush=True)

        def stale_now():
            _, s = run_json("status", "--json")
            _, d = run_json("check", repo_b["id"], UNIT, PROFILE, "--json")
            return (pattern(s, repo_b["id"], UNIT, PROFILE)["gaps"]["kinds"].get("mirror_stale"),
                    lower_set(paths_of((d or {}).get("files", {}).get("mirror_stale"))))

        r, _ = run_json("mirror", repo_b["id"], "--wait", "--json", timeout=3600)
        count, stale = stale_now()
        check("synced again: the changed source is not stale", r.returncode == 0 and count == 0, f"{count} {sorted(stale)[:3]}")
        # The old bytes come back with a new time (as a checkout does): the mirror holds the change.
        time.sleep(1.1)
        victim.write_bytes(restore[victim][0])
        count, stale = stale_now()
        check("the old bytes with a new time are stale", str(victim).lower() in stale, f"{count}")
        r, _ = run_json("mirror", repo_b["id"], "--wait", "--json", timeout=3600)
        count, stale = stale_now()
        check("synced again: nothing stale", r.returncode == 0 and count == 0, f"{count} {sorted(stale)[:3]}")
        # Touched only (same bytes, new time) after a sync: mixenc keeps the mirror, and it is not stale.
        time.sleep(1.1)
        os.utime(victim)
        r, _ = run_json("mirror", repo_b["id"], "--wait", "--json", timeout=3600)
        count, stale = stale_now()
        check("touched and synced: not stale (the mirror file keeps its old time)", r.returncode == 0 and count == 0, f"{count}")
    finally:
        for path, value in restore.items():
            data, atime, mtime = value
            pathlib.Path(path).write_bytes(data)
            os.utime(path, ns=(atime, mtime))
    after = (sha(real / "clangd" / "config.yaml"), top_level(real / "lazymsbuild"),
             top_level(real / "repoprobe" / "repos"), top_level(real / "mixenc"))
    check("no new real lazymsbuild, repoprobe or mixenc state; clangd config unchanged", before == after, f"{before} -> {after}")
    failed = [name for name, ok, _ in results if not ok]
    print(f"{len(results) - len(failed)}/{len(results)} passed", flush=True)
    sys.exit(1 if failed else 0)


if __name__ == "__main__":
    main()
