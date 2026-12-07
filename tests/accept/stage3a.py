"""Independent acceptance of repoprobe stage 3a (the index layer) on the full messy fixture.

python -X utf8 -I tests/accept/stage3a.py --repoprobe <exe> --fixture <dir> --sandbox <dir>
    --lazymsbuild <exe with --keep-active> --clangd <clangd.exe>

Reads clangd's shards with its own parser (not repoprobe's) and the database directly. The oracle
for the content comparison is clangd itself: right after indexing every file must match; after
this script changes one header exactly that header is stale; touching a file without changing it
keeps it matched (a content hash, not a time); a removed shard makes its file unindexed. Fixture
files that the script changes are restored byte for byte. Never touches the real tool state.
"""
import argparse
import collections
import hashlib
import json
import os
import pathlib
import shutil
import struct
import subprocess
import sys
import time
import zlib
from urllib.parse import unquote, urlparse

MARK = ".accept-3a"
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


def key(p):
    return os.path.normcase(os.path.abspath(str(p))).rstrip("\\/")


# --- clangd shards, read independently -------------------------------------------------------

def varint(b, i):
    r = 0
    shift = 0
    while True:
        c = b[i]
        i += 1
        r |= (c & 0x7F) << shift
        if c < 0x80:
            return r, i
        shift += 7


def read_shard(path):
    b = pathlib.Path(path).read_bytes()
    assert b[:4] == b"RIFF" and b[8:12] == b"CdIx", path
    off, ch = 12, {}
    while off + 8 <= len(b):
        cid, size = b[off:off + 4], struct.unpack("<I", b[off + 4:off + 8])[0]
        ch[cid] = b[off + 8:off + 8 + size]
        off += 8 + size + (size & 1)
    version = struct.unpack("<I", ch[b"meta"][:4])[0]
    stri = ch[b"stri"]
    raw = struct.unpack("<I", stri[:4])[0]
    data = zlib.decompress(stri[4:]) if raw else stri[4:]
    strings = data.split(b"\0")
    srcs, i, nodes = ch.get(b"srcs", b""), 0, []
    while i < len(srcs):
        flags = srcs[i]
        i += 1
        uri, i = varint(srcs, i)
        digest = srcs[i:i + 8]
        i += 8
        n, i = varint(srcs, i)
        incs = []
        for _ in range(n):
            k, i = varint(srcs, i)
            incs.append(strings[k].decode("utf-8"))
        nodes.append((strings[uri].decode("utf-8"), flags, digest, incs))
    return version, nodes


def uri_path(uri):
    path = unquote(urlparse(uri).path)
    return path[1:].replace("/", "\\") if len(path) > 2 and path[0] == "/" and path[2] == ":" else path


CLANG_RESOURCE = []  # <clangd install>\lib\clang: clang's own headers (stdarg.h ...) are toolchain


def location(path, repo, registered):
    low = key(path).lower()
    if key(path).startswith(key(repo) + "\\"):
        return "inside"
    if any(key(path).startswith(key(r) + "\\") for r in registered):
        return "registered"
    if "\\windows kits\\" in low or "\\microsoft visual studio\\" in low:
        return "toolchain"
    if any(key(path).startswith(key(r) + "\\") for r in CLANG_RESOURCE):
        return "toolchain"
    for env in ("ProgramFiles", "ProgramFiles(x86)", "ProgramData"):
        root = os.environ.get(env)
        if root and key(path).startswith(key(root) + "\\"):
            return "sdk"
    return "other"


def index_place(home, repo, unit, profile, db_path):
    """Where clangd's index of the pattern is (12-07): for a repository with a mirror, beside the
    mirror's database of the pattern (mixenc's .mixenc/db/<solution stem>-<hash>/<profile>), whose
    shards name mirror paths (the pairs map them to the originals); else beside the database."""
    config = pathlib.Path(home) / "settings" / f"{repo['id']}.mixenc.json"
    if config.is_file():
        mirror = pathlib.Path(json.loads(config.read_text(encoding="utf-8"))["mirror"]) / pathlib.Path(repo["path"]).name
        stem = "".join(c for c in pathlib.Path(unit).stem if c.isalnum() or c in "-_.")[:12]
        found = sorted(mirror.glob(f".mixenc/db/{stem}-*/{profile.replace('|', '_')}/compile_commands.json"),
                       key=lambda p: p.stat().st_mtime)
        if found:
            roots = json.loads((mirror / ".mixenc" / "repo.json").read_text(encoding="utf-8"))["roots"]
            pairs = sorted(((r["mirror"], r["source"]) for r in roots), key=lambda pair: -len(pair[0]))
            return found[-1], pairs
    return pathlib.Path(db_path), []


def to_original(path, pairs):
    for mirror, source in pairs:
        if key(path) == key(mirror) or key(path).startswith(key(mirror) + "\\"):
            return source + key(path)[len(key(mirror)):]
    return path


def independent_view(db_path, index_dir, repo, registered, pairs=()):
    entries = json.loads(pathlib.Path(db_path).read_text(encoding="utf-8"))
    tus = {}
    for e in entries:
        directory = pathlib.Path(e.get("directory") or repo)
        f = pathlib.Path(e["file"])
        f = f if f.is_absolute() else directory / f
        f = to_original(str(f), pairs)
        tus[key(f)] = str(f)
    selfs, edges, errors = {}, collections.defaultdict(set), 0
    for shard in pathlib.Path(index_dir).glob("*.idx"):
        _, nodes = read_shard(shard)
        for uri, flags, digest, incs in nodes:
            p = key(to_original(uri_path(uri), pairs))
            for inc in incs:
                edges[p].add(key(to_original(uri_path(inc), pairs)))
            if digest != b"\0" * 8:
                selfs[p] = (flags, shard)
                if flags & 1 and flags & 2:
                    errors += 1
    reach, todo = set(), [t for t in tus]
    while todo:
        p = todo.pop()
        if p in reach:
            continue
        reach.add(p)
        todo.extend(edges.get(p, ()))
    s = {p for p in reach if location(p, repo, registered) not in ("toolchain", "sdk")}
    loc = collections.Counter(location(p, repo, registered) for p in s)
    tu_in_s = {p for p in s if p in tus}
    too_long = {p for p in s if p not in selfs and len(pathlib.Path(p).name.encode("utf-16-le")) // 2 >= 235}
    unindexed = {p for p in s if p not in selfs} - too_long
    return {
        "analysed": len(s), "translation_units": len(tu_in_s), "headers": len(s - tu_in_s),
        "inside": loc["inside"], "registered": loc["registered"], "other": loc["other"],
        "too_long": len(too_long), "unindexed": len(unindexed), "had_errors": errors,
        "s": s, "selfs": selfs, "too_long_paths": too_long,
    }


# Stage 3a owns the index layer; stages 3b and 3c added layers and the unchecked kinds since.
INDEX_KINDS = ("index_stale", "unindexed", "index_unsavable", "index_old_database")


def db_missing_only(gaps):
    """A pattern without a database: one gap, db_missing, and only the db layer checked."""
    return gaps.get("checked") == ["db"] and gaps.get("total") == 1 and gaps.get("kinds") == {"db_missing": 1}


def main():
    ap = argparse.ArgumentParser()
    for name in ("--repoprobe", "--fixture", "--sandbox", "--lazymsbuild", "--clangd"):
        ap.add_argument(name, required=True)
    a = ap.parse_args()
    CLANG_RESOURCE.append(str(pathlib.Path(a.clangd).resolve().parent.parent / "lib" / "clang"))
    fixture = pathlib.Path(a.fixture).resolve()
    sb = pathlib.Path(a.sandbox).resolve()
    if sb.exists():
        if not (sb / MARK).exists():
            sys.exit(f"refusing to delete {sb}: no {MARK} marker")
        shutil.rmtree(sb)
    sb.mkdir(parents=True)
    (sb / MARK).write_text("created by stage3a.py\n", encoding="utf-8")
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

    def run(*args, timeout=900):
        return subprocess.run([a.repoprobe, *args], capture_output=True, encoding="utf-8", errors="replace", env=env, timeout=timeout)

    def run_json(*args, timeout=900):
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
        registered = [x["path"] for x in status["repos"] if x["id"] != repo_b["id"] and x["kind"] != "missing"]

        def pattern(status_value, repo_id=repo_b["id"], unit=UNIT, profile=PROFILE):
            for repo in status_value["repos"]:
                if repo["id"] == repo_id:
                    for u in repo["units"]:
                        if u["path"] == unit:
                            for p in u["patterns"]:
                                if p["profile"] == profile:
                                    return p
            return None

        p = pattern(status)
        check("before: a target pattern without a database is db_missing",
              db_missing_only(p["gaps"]), json.dumps(p["gaps"]))
        r, job = run_json("db", repo_b["id"], UNIT, PROFILE, "--wait", "--json", timeout=1800)
        check("database job", r.returncode == 0, r.stderr.strip()[:300])
        _, status = run_json("status", "--json")
        p = pattern(status)
        check("database without an index: db checked, index not, no index-layer gap, Complete stays '-'",
              "db" in p["gaps"]["checked"] and "index" not in p["gaps"]["checked"]
              and not any(k in p["gaps"]["kinds"] for k in INDEX_KINDS) and p["index"] is None, json.dumps(p["gaps"]))
        started = time.time()
        r, job = run_json("index", repo_b["id"], UNIT, PROFILE, "--wait", "--json", timeout=1800)
        check("index job", r.returncode == 0, r.stderr.strip()[:300])
        print(f"   index {time.time() - started:.1f} s", flush=True)

        t0 = time.time()
        _, status = run_json("status", "--json")
        first = time.time() - t0
        t0 = time.time()
        _, status = run_json("status", "--json")
        warm = time.time() - t0
        p = pattern(status)
        index_db, pairs = index_place(env["REPOPROBE_HOME"], repo_b, UNIT, PROFILE, p["db"]["path"])
        index_dir = index_db.parent / ".cache" / "clangd" / "index"
        check("the index of a repository that needs the mirror is the mirror's (12-07)",
              not (next(r for r in status["repos"] if r["id"] == repo_b["id"]).get("mirror") or {}).get("needed")
              or bool(pairs), f"{index_db}")
        view = independent_view(index_db, index_dir, repo_b["path"], registered, pairs)

        def follow(changed):
            """A repository with a mirror: clangd reads the mirror, which follows a change when
            mirrored again (the mirror layer counts it until then)."""
            if pairs:
                r = run("mirror", repo_b["id"], "--wait", "--json", timeout=1800)
                check(f"mirror again after {changed}", r.returncode == 0, r.stderr.strip()[:300])
        ix = p["index"]
        for field in ("analysed", "translation_units", "headers", "inside", "registered", "other", "too_long", "had_errors"):
            check(f"index.{field} equals the independent count ({view[field]})", ix.get(field) == view[field], f"repoprobe {ix.get(field)}")
        check("right after indexing every indexable file matches (clangd's own hashes)",
              ix.get("matched") == view["analysed"] - view["too_long"] and ix.get("stale") == 0 and ix.get("unindexed") == 0,
              f"matched {ix.get('matched')} stale {ix.get('stale')} unindexed {ix.get('unindexed')}")
        check("digest mode is the content hash on clangd 23", ix.get("digest_mode") == "xxh3" and ix.get("version") == 20, json.dumps(ix)[:300])
        check("files.read is the header count", p["files"]["read"] == view["headers"], str(p["files"]["read"]))
        check("the 235-character file is the one unsavable file", view["too_long"] == 1 and p["gaps"]["kinds"].get("index_unsavable") == 1,
              json.dumps(p["gaps"]))
        check("gaps after indexing: db and index checked, the index layer has only the unsavable file",
              {"db", "index"} <= set(p["gaps"]["checked"])
              and {k: p["gaps"]["kinds"].get(k) for k in INDEX_KINDS} == {"index_stale": 0, "unindexed": 0, "index_unsavable": 1, "index_old_database": 0},
              json.dumps(p["gaps"]))
        check("warm status within 2 s", warm <= 2.0, f"first {first:.2f} s, warm {warm:.2f} s")
        print(f"   status: first {first:.2f} s, warm {warm:.2f} s", flush=True)

        # A header many translation units read: change its bytes.
        header = next(x for x in sorted(view["s"]) if x.lower().endswith(".h") and location(x, repo_b["path"], registered) == "inside" and x in view["selfs"])
        original = pathlib.Path(header).read_bytes()
        restore[header] = original
        pathlib.Path(header).write_bytes(original + b"// changed by stage3a.py\r\n")
        follow("changing a header")
        _, status = run_json("status", "--json")
        ix = pattern(status)["index"]
        check("one changed header makes exactly one stale file", ix["stale"] == 1 and ix["matched"] == view["analysed"] - view["too_long"] - 1,
              f"stale {ix['stale']} matched {ix['matched']}")
        r, detail = run_json("check", repo_b["id"], UNIT, PROFILE, "--json")
        stale = (detail or {}).get("files", {}).get("index_stale", [])
        check("check --json names that header as changed",
              len(stale) == 1 and key(stale[0]["path"]) == key(header) and stale[0]["reason"] == "changed", json.dumps(stale)[:300])
        # Same bytes again, newer time: a content comparison says matched.
        pathlib.Path(header).write_bytes(original)
        os.utime(header, None)
        follow("restoring it")
        _, status = run_json("status", "--json")
        ix = pattern(status)["index"]
        check("restoring the bytes (newer time) matches again: a content hash, not a time", ix["stale"] == 0, f"stale {ix['stale']}")
        del restore[header]

        # A removed shard: its file becomes unindexed.
        tu = next(x for x in sorted(view["s"]) if x.lower().endswith(".cpp") and x in view["selfs"])
        shard = view["selfs"][tu][1]
        shard_bytes = shard.read_bytes()
        shard.unlink()
        _, status = run_json("status", "--json")
        ix = pattern(status)["index"]
        check("a removed shard makes its file unindexed", ix["unindexed"] == 1, f"unindexed {ix['unindexed']}")
        r, detail = run_json("check", repo_b["id"], UNIT, PROFILE, "--json")
        un = (detail or {}).get("files", {}).get("unindexed", [])
        check("check --json names it as unindexed", [key(x) for x in un] == [key(tu)], json.dumps(un)[:300])
        shard.write_bytes(shard_bytes)

        # A missing file in the analysed set: stale with reason missing.
        victim = next(x for x in sorted(view["s"]) if location(x, repo_b["path"], registered) == "inside" and x in view["selfs"] and x not in (header, tu))
        restore[victim] = pathlib.Path(victim).read_bytes()
        pathlib.Path(victim).unlink()
        r, detail = run_json("check", repo_b["id"], UNIT, PROFILE, "--json")
        stale = (detail or {}).get("files", {}).get("index_stale", [])
        check("a deleted file is stale with reason missing",
              any(key(x["path"]) == key(victim) and x["reason"] == "missing" for x in stale), json.dumps(stale)[:300])
        pathlib.Path(victim).write_bytes(restore.pop(victim))

        # Rewriting the database after the index: index_old_database.
        r, job = run_json("db", repo_b["id"], UNIT, PROFILE, "--wait", "--json", timeout=1800)
        _, status = run_json("status", "--json")
        g = pattern(status)["gaps"]
        check("a database rewritten after the index counts index_old_database 1", g["kinds"].get("index_old_database") == 1, json.dumps(g))
        r, job = run_json("index", repo_b["id"], UNIT, PROFILE, "--wait", "--json", timeout=1800)
        _, status = run_json("status", "--json")
        g = pattern(status)["gaps"]
        check("reindexing clears it", g["kinds"].get("index_old_database") == 0 and g["kinds"].get("index_stale") == 0, json.dumps(g))
        other = pattern(status, profile="Release|x64")
        check("another target pattern without a database is db_missing (no index-layer gaps)",
              db_missing_only(other["gaps"]), json.dumps(other["gaps"]))

        # A second indexed pattern of the same repository: caches must not evict each other.
        first_index = pattern(status)["index"]
        run_json("db", repo_b["id"], UNIT, "Debug|x86", "--wait", "--json", timeout=1800)
        run_json("index", repo_b["id"], UNIT, "Debug|x86", "--wait", "--json", timeout=1800)
        run_json("status", "--json")
        timings = []
        for _ in range(2):
            t0 = time.time()
            _, status = run_json("status", "--json")
            timings.append(time.time() - t0)
        second = pattern(status, profile="Debug|x86")
        check("the second pattern is analysed too", (second["index"] or {}).get("matched", 0) > 0, json.dumps(second["index"])[:300])
        check("the first pattern's numbers are unchanged", {k: v for k, v in pattern(status)["index"].items() if k not in ("at",)}
              == {k: v for k, v in first_index.items() if k not in ("at",)}, json.dumps(pattern(status)["index"])[:300])
        check("warm status with two indexed patterns within 2 s (no cache thrash)", max(timings) <= 2.0,
              ", ".join(f"{t:.2f}" for t in timings))
        print("   status with two indexes: " + ", ".join(f"{t:.2f} s" for t in timings), flush=True)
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
