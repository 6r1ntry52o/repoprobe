"""Independent acceptance of mixenc stage 7 through repoprobe (stage 3e) on the full messy fixture.

python -X utf8 -I tests/accept/stage3e.py --repoprobe <exe> --fixture <dir> --sandbox <dir>
    --lazymsbuild <exe> --mixenc <exe built from mixenc stage 7> --clangd <clangd.exe>

The oracle is the answer table (each file's category) and the bytes, decoded here with Python's
codecs, never mixenc's or repoprobe's code:
- every file that reads both as CP932 and as EUC-JP (no 0x81-0x9F byte) is mirrored by an estimate:
  EUC-JP prose (eucjp-ambiguous) as EUC-JP, half-width katakana (cp932-hankaku) as CP932, and its
  mirror is the text decoded so; repoprobe counts them as estimated and none as undecided;
- an override that does not fit (utf8 on a CP932 file whose line ends in a 0x5C trail byte) is not
  mirrored, says which readings fit, and leaves no U+FFFD before a backslash in the mirror;
- a file held open is tried again and its holder (this script, by process ID) is named in the
  reason repoprobe shows.
Run it on a freshly generated fixture. Never touches the real tool state.
"""
import argparse
import ctypes
import hashlib
import json
import os
import pathlib
import shutil
import subprocess
import sys

MARK = ".accept-3e"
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


def decodes(data, codec):
    try:
        data.decode(codec)
        return True
    except UnicodeDecodeError:
        return False


def ambiguous(data):
    """Not UTF-8; reads both as CP932 and as EUC-JP, with no CP932 kana byte (0x81-0x9F) and no NUL."""
    return (not data.isascii() and b"\x00" not in data and not decodes(data, "utf-8")
            and not any(0x81 <= b <= 0x9F for b in data)
            and decodes(data, "cp932") and decodes(data, "euc_jp"))


def trap_line(data):
    """A line ending in a CP932 character whose second byte is 0x5C."""
    for line in data.replace(b"\r\n", b"\n").split(b"\n"):
        if line.endswith(b"\\") and decodes(line, "cp932") and not line.decode("cp932").endswith("\\"):
            return True
    return False


def main():
    ap = argparse.ArgumentParser()
    for name in ("--repoprobe", "--fixture", "--sandbox", "--lazymsbuild", "--mixenc", "--clangd"):
        ap.add_argument(name, required=True)
    a = ap.parse_args()
    fixture = pathlib.Path(a.fixture).resolve()
    sb = pathlib.Path(a.sandbox).resolve()
    if sb.exists():
        if not (sb / MARK).exists():
            sys.exit(f"refusing to delete {sb}: no {MARK} marker")
        # mixenc writes its mirror files read-only.
        shutil.rmtree(sb, onexc=lambda remove, path, _: (os.chmod(path, 0o666), remove(path)))
    sb.mkdir(parents=True)
    (sb / MARK).write_text("created by stage3e.py\n", encoding="utf-8")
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

    def run(*args, timeout=3600):
        return subprocess.run([a.repoprobe, *args], capture_output=True, encoding="utf-8", errors="replace", env=env, timeout=timeout)

    def run_json(*args, timeout=3600):
        r = run(*args, timeout=timeout)
        try:
            return r, json.loads(r.stdout)
        except json.JSONDecodeError:
            return r, None

    def mixenc(*args):
        r = subprocess.run([a.mixenc, "--config", str(settings), *args], capture_output=True, encoding="utf-8",
                           errors="replace", env=env, timeout=600)
        return r

    def files_by_path():
        r = mixenc("--json", "files", "--all")
        return {f["path"].lower(): f for f in json.loads(r.stdout)["files"]} if r.returncode == 0 else {}

    def mirror_gaps():
        _, detail = run_json("check", repo_b["id"], UNIT, PROFILE, "--json")
        return {item["path"].lower(): item for item in ((detail or {}).get("files", {}).get("mirror_missing") or [])}

    expected = json.loads((fixture / "expected.json").read_text(encoding="utf-8"))
    exp_b = next(r for r in expected["repos"] if r["path"] == "src/リポB")
    restore_override = None
    held = None
    touched = None
    try:
        r = run("workspace", "add", str(fixture / "ws" / "〇〇開発.code-workspace"))
        check("register the workspace", r.returncode == 0, r.stderr.strip())
        _, status = run_json("status", "--json")
        repo_b = next(x for x in status["repos"] if pathlib.Path(x["path"]).name == "リポB")
        root_b = pathlib.Path(repo_b["path"])
        r, _ = run_json("db", repo_b["id"], UNIT, PROFILE, "--wait", "--json")
        check("repository B: database job", r.returncode == 0, r.stderr.strip()[:300])
        r, _ = run_json("switch", repo_b["id"], UNIT, PROFILE, "--json")
        check("repository B: switch to the pattern", r.returncode == 0, r.stderr.strip()[:300])
        r, job = run_json("mirror", repo_b["id"], "--wait", "--json")
        check("mirror job succeeds", r.returncode == 0 and (job or {}).get("state") == "succeeded", (r.stderr or r.stdout).strip()[:400])
        settings = sb / "repoprobe-home" / "settings" / f"{repo_b['id']}.mixenc.json"
        side = json.loads(settings.read_text(encoding="utf-8"))
        mirror_repo = pathlib.Path(side["mirror"]) / root_b.name

        # 1. The files that read both ways: mirrored by the right estimate.
        listed = files_by_path()
        wanted = {"eucjp-ambiguous": ("euc-jp", "euc_jp"), "cp932-hankaku": ("cp932", "cp932")}
        cases = [(f, root_b / f["path"]) for f in exp_b["files"] if f["category"] in wanted and f.get("tracked", True)]
        cases = [(f, p) for f, p in cases if p.is_file() and ambiguous(p.read_bytes())]
        by_category = {c: [x for x in cases if x[0]["category"] == c] for c in wanted}
        check("the answer table has ambiguous EUC-JP prose and half-width katakana files",
              all(by_category.values()), json.dumps({c: len(v) for c, v in by_category.items()}))
        wrong = []
        for f, path in cases:
            guess, codec = wanted[f["category"]]
            item = listed.get(str(path).lower()) or {}
            mirror_file = mirror_repo / f["path"]
            text = path.read_bytes().decode(codec)
            got = mirror_file.read_bytes().decode("utf-8") if mirror_file.is_file() else None
            if not (item.get("judged") == "ambiguous-cp932-euc-jp" and item.get("mirrored") and item.get("guess") == guess and got == text):
                wrong.append(f"{f['path']}: {item.get('judged')} {item.get('guess')} mirrored={item.get('mirrored')} same={got == text}")
        check(f"every ambiguous file is mirrored by the right estimate ({len(cases) - len(wrong)}/{len(cases)})", not wrong, "; ".join(wrong[:3]))
        _, status = run_json("status", "--json")
        mb = next(x for x in status["repos"] if x["id"] == repo_b["id"]).get("mirror") or {}
        b_files = [root_b / f["path"] for f in exp_b["files"] if f.get("tracked", True)]
        oracle_ambiguous = [p for p in b_files if p.is_file() and ambiguous(p.read_bytes())]
        utf8_cp932 = [f for f in exp_b["files"] if f["category"] == "ambiguous-utf8-cp932"]
        check("repo.mirror: nothing waits for a person (undecided 0)", mb.get("undecided") == 0, json.dumps(mb))
        check("repo.mirror: estimated = the UTF-8-or-CP932 files + the CP932-or-EUC-JP files",
              mb.get("estimated") == len(utf8_cp932) + len(oracle_ambiguous), f"{mb.get('estimated')} vs {len(utf8_cp932)} + {len(oracle_ambiguous)}")
        gaps = mirror_gaps()
        check("check: no file is left out as undecided", not any(g["reason"] == "undecided" for g in gaps.values()),
              json.dumps([g for g in gaps.values() if g["reason"] == "undecided"][:2], ensure_ascii=False))
        _, detail = run_json("check", repo_b["id"], UNIT, PROFILE, "--json")
        estimated = {item["path"].lower(): item for item in (detail or {}).get("files", {}).get("reading_estimated") or []}
        in_pattern = [p for p in oracle_ambiguous if str(p).lower() in estimated]
        check("check: the estimated files of the pattern say the reading they were mirrored with",
              all(estimated[str(p).lower()].get("clangd") in ("cp932", "euc-jp") for p in in_pattern),
              json.dumps([estimated[str(p).lower()] for p in in_pattern][:2], ensure_ascii=False))

        # 2. An override that does not fit.
        traps = [root_b / f["path"] for f in exp_b["files"] if f["category"] == "cp932-5c" and f.get("tracked", True)]
        trap = next((p for p in traps if p.suffix in (".cpp", ".h") and p.is_file() and trap_line(p.read_bytes())), None)
        check("the answer table has a CP932 file with a 0x5C trail byte at a line end", trap is not None, "")
        r = mixenc("override", str(trap), "utf8")
        restore_override = trap
        check("mixenc override utf8 on it", r.returncode == 0, (r.stderr or r.stdout)[-300:])
        item = files_by_path().get(str(trap).lower()) or {}
        problem = item.get("problem") or {}
        check("the wrong override is not mirrored", item.get("mirrored") is False and problem.get("kind") == "override-mismatch", json.dumps(item, ensure_ascii=False))
        check("and says which readings fit (cp932)", "cp932" in (problem.get("detail") or ""), json.dumps(problem, ensure_ascii=False))
        trap_mirror = mirror_repo / trap.relative_to(root_b)
        check("no mirror of it, so no U+FFFD before a backslash", not trap_mirror.exists()
              or "�\\" not in trap_mirror.read_bytes().decode("utf-8", errors="replace"), str(trap_mirror))
        gap = mirror_gaps().get(str(trap).lower())
        if gap is not None:
            check("repoprobe check shows the reason and the readings that fit", gap["reason"] == "override-mismatch" and "cp932" in (gap.get("detail") or ""),
                  json.dumps(gap, ensure_ascii=False))
        r = mixenc("override", str(trap), "--remove")
        restore_override = None
        item = files_by_path().get(str(trap).lower()) or {}
        check("without the override it is mirrored again, read as CP932",
              item.get("mirrored") and trap_mirror.read_bytes().decode("utf-8") == trap.read_bytes().decode("cp932"), json.dumps(item, ensure_ascii=False))

        # 3. A file held open: tried again, and the holder named.
        target = next(p for p in traps if p.suffix == ".cpp" and p != trap and p.is_file())
        st = target.stat()
        touched = (target, st.st_atime_ns, st.st_mtime_ns)
        os.utime(target, ns=(st.st_atime_ns, st.st_mtime_ns + 10_000_000_000))
        kernel32 = ctypes.WinDLL("kernel32", use_last_error=True)
        kernel32.CreateFileW.restype = ctypes.c_void_p
        kernel32.CreateFileW.argtypes = [ctypes.c_wchar_p, ctypes.c_uint32, ctypes.c_uint32, ctypes.c_void_p, ctypes.c_uint32, ctypes.c_uint32, ctypes.c_void_p]
        handle = kernel32.CreateFileW(str(target), 0x80000000, 0, None, 3, 0x80, None)
        check("hold a file open (no sharing)", handle not in (None, ctypes.c_void_p(-1).value), str(ctypes.get_last_error()))
        held = handle
        r, job = run_json("mirror", repo_b["id"], "--wait", "--json")
        item = files_by_path().get(str(target).lower()) or {}
        problem = item.get("problem") or {}
        detail_text = problem.get("detail") or ""
        check("the held file is not mirrored: in use", problem.get("kind") == "unreadable" and detail_text.startswith("in use"), json.dumps(problem, ensure_ascii=False))
        check("the holder is named (this script's process ID)", f"({os.getpid()})" in detail_text, detail_text)
        gap = mirror_gaps().get(str(target).lower())
        if gap is not None:
            check("repoprobe check shows who holds it", f"({os.getpid()})" in (gap.get("detail") or ""), json.dumps(gap, ensure_ascii=False))
        kernel32.CloseHandle(ctypes.c_void_p(held))
        held = None
        r, job = run_json("mirror", repo_b["id"], "--wait", "--json")
        item = files_by_path().get(str(target).lower()) or {}
        check("released: mirrored at the next sync", item.get("mirrored") is True and not item.get("problem"), json.dumps(item, ensure_ascii=False))
    finally:
        if held is not None:
            ctypes.WinDLL("kernel32").CloseHandle(ctypes.c_void_p(held))
        if restore_override is not None:
            mixenc("override", str(restore_override), "--remove")
        if touched is not None:
            path, atime, mtime = touched
            os.utime(path, ns=(atime, mtime))
        after = (sha(real / "clangd" / "config.yaml"), top_level(real / "lazymsbuild"),
                 top_level(real / "repoprobe" / "repos"), top_level(real / "mixenc"))
        check("the real tool state is untouched", after == before, f"{after} vs {before}")

    failed = [name for name, ok, _ in results if not ok]
    print(f"\n{len(results) - len(failed)}/{len(results)} passed")
    sys.exit(1 if failed else 0)


if __name__ == "__main__":
    main()
