"""Independent acceptance of repoprobe stage 2a on the full messy fixture: jobs, index, switch.

python -X utf8 -I tests/accept/stage2a.py --repoprobe <exe> --fixture <dir> --sandbox <dir>
    --lazymsbuild <exe with --keep-active> --clangd <clangd.exe>

The "editor's clangd" is simulated the way clangd resolves it: the folder in lazymsbuild's managed
block of the (sandboxed) clangd user config. Never touches the real repoprobe, lazymsbuild, mixenc or
clangd state: everything goes to --sandbox, deleted only when it carries this script's marker file.
"""
import argparse
import ctypes
import hashlib
import json
import os
import pathlib
import re
import shutil
import subprocess
import sys
import threading
import time
from ctypes import wintypes
from urllib.parse import unquote, urlparse

MARK = ".accept-2a"
UNIT = "B本体.sln"
X64 = "Debug|x64"
ARM64 = "Debug|ARM64"
TOOLS = {"msbuild.exe", "cl.exe", "lazymsbuild.exe", "clangd.exe", "vctip.exe", "tracker.exe"}
results = []


def check(name, ok, detail=""):
    results.append((name, bool(ok), detail))
    print(("PASS " if ok else "FAIL ") + name + (f"  [{detail}]" if detail and not ok else ""), flush=True)


def key(p):
    return os.path.normcase(os.path.abspath(str(p))).rstrip("\\/")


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


def uri_path(uri):
    path = unquote(urlparse(uri).path)
    return path[1:] if re.match(r"^/[A-Za-z]:", path) else path


def alive(pid):
    if not pid:
        return False
    out = subprocess.run(["tasklist", "/FI", f"PID eq {pid}", "/FO", "CSV", "/NH"], capture_output=True, encoding="oem", errors="replace").stdout
    return f'"{pid}"' in out


class Lsp:
    """A minimal LSP client: enough to open a file, follow the index progress and ask workspace/symbol."""

    def __init__(self, exe, cdb, root, log):
        self.p = subprocess.Popen(
            [exe, "--background-index", f"--compile-commands-dir={cdb}", "--log=info"],
            stdin=subprocess.PIPE, stdout=subprocess.PIPE, stderr=open(log, "wb"), cwd=root,
        )
        self.next_id = 0
        self.replies = {}
        self.progress = []  # (time, kind, value)
        self.cv = threading.Condition()
        threading.Thread(target=self._read, daemon=True).start()
        self.request("initialize", {
            "processId": os.getpid(), "rootUri": pathlib.Path(root).as_uri(),
            "capabilities": {"window": {"workDoneProgress": True}},
        }, timeout=60)
        self.notify("initialized", {})

    def _send(self, msg):
        body = json.dumps(msg).encode("utf-8")
        self.p.stdin.write(b"Content-Length: %d\r\n\r\n" % len(body) + body)
        self.p.stdin.flush()

    def _read(self):
        out = self.p.stdout
        while True:
            length = None
            while True:
                line = out.readline()
                if not line:
                    return
                line = line.strip()
                if not line:
                    break
                if line.lower().startswith(b"content-length:"):
                    length = int(line.split(b":")[1])
            msg = json.loads(out.read(length))
            if "id" in msg and "method" in msg:  # a request from clangd
                self._send({"jsonrpc": "2.0", "id": msg["id"], "result": None})
            elif "id" in msg:
                with self.cv:
                    self.replies[msg["id"]] = msg
                    self.cv.notify_all()
            elif msg.get("method") == "$/progress" and msg["params"].get("token") == "backgroundIndexProgress":
                with self.cv:
                    self.progress.append((time.monotonic(), msg["params"]["value"].get("kind")))
                    self.cv.notify_all()

    def notify(self, method, params):
        self._send({"jsonrpc": "2.0", "method": method, "params": params})

    def request(self, method, params, timeout=120):
        self.next_id += 1
        rid = self.next_id
        self._send({"jsonrpc": "2.0", "id": rid, "method": method, "params": params})
        with self.cv:
            if not self.cv.wait_for(lambda: rid in self.replies, timeout):
                raise TimeoutError(method)
            return self.replies.pop(rid).get("result")

    def open(self, path):
        text = pathlib.Path(path).read_bytes().decode("utf-8", "replace")
        self.notify("textDocument/didOpen", {"textDocument": {
            "uri": pathlib.Path(path).as_uri(), "languageId": "cpp", "version": 1, "text": text}})

    def wait_index(self, timeout, quiet=3.0):
        """Waits for an `end` with no new `begin` for `quiet` seconds. Returns False on timeout."""
        deadline = time.monotonic() + timeout
        with self.cv:
            while time.monotonic() < deadline:
                ends = [t for t, k in self.progress if k == "end"]
                begins = [t for t, k in self.progress if k == "begin"]
                if ends and ends[-1] >= (begins[-1] if begins else 0) and time.monotonic() - ends[-1] >= quiet:
                    return True
                self.cv.wait(0.5)
        return False

    def close(self):
        try:
            self.request("shutdown", None, timeout=10)
            self.notify("exit", None)
            self.p.wait(10)
        except Exception:
            self.p.kill()


def job_object_with_breakaway():
    """A kill-on-close job like the one Node (libuv) puts its children in: breakaway allowed."""
    k32 = ctypes.WinDLL("kernel32", use_last_error=True)

    class BASIC(ctypes.Structure):
        _fields_ = [("PerProcessUserTimeLimit", ctypes.c_int64), ("PerJobUserTimeLimit", ctypes.c_int64),
                    ("LimitFlags", wintypes.DWORD), ("MinimumWorkingSetSize", ctypes.c_size_t),
                    ("MaximumWorkingSetSize", ctypes.c_size_t), ("ActiveProcessLimit", wintypes.DWORD),
                    ("Affinity", ctypes.c_size_t), ("PriorityClass", wintypes.DWORD),
                    ("SchedulingClass", wintypes.DWORD)]

    class IO(ctypes.Structure):
        _fields_ = [(n, ctypes.c_uint64) for n in ("r", "w", "o", "rb", "wb", "ob")]

    class EXTENDED(ctypes.Structure):
        _fields_ = [("BasicLimitInformation", BASIC), ("IoInfo", IO), ("ProcessMemoryLimit", ctypes.c_size_t),
                    ("JobMemoryLimit", ctypes.c_size_t), ("PeakProcessMemoryUsed", ctypes.c_size_t),
                    ("PeakJobMemoryUsed", ctypes.c_size_t)]

    k32.CreateJobObjectW.restype = wintypes.HANDLE
    job = k32.CreateJobObjectW(None, None)
    info = EXTENDED()
    info.BasicLimitInformation.LimitFlags = 0x2000 | 0x800  # KILL_ON_JOB_CLOSE | BREAKAWAY_OK
    assert k32.SetInformationJobObject(wintypes.HANDLE(job), 9, ctypes.byref(info), ctypes.sizeof(info))
    return k32, job


def main():
    ap = argparse.ArgumentParser()
    for name in ("repoprobe", "fixture", "sandbox", "lazymsbuild", "clangd"):
        ap.add_argument(f"--{name}", required=True)
    ap.add_argument("--index-timeout", type=int, default=3600)
    opt = ap.parse_args()
    fx = pathlib.Path(opt.fixture).resolve()
    sb = pathlib.Path(opt.sandbox).resolve()
    assert (fx / ".repoprobe-fixture").exists(), "not a fixture"
    if sb.exists():
        assert (sb / MARK).exists(), f"{sb} exists without {MARK}; refusing to delete"

        def _force(func, path, _exc):
            os.chmod(path, 0o666)
            func(path)
        shutil.rmtree(sb, onexc=_force)
    sb.mkdir(parents=True)
    (sb / MARK).write_text("accept_2a sandbox\n", encoding="utf-8")
    (sb / "lmb-config").mkdir()
    (sb / "lmb-config" / "config.toml").write_text('[clangd]\nindex = "per-configuration"\n', encoding="utf-8")
    clangd_config = sb / "clangd" / "config.yaml"
    env = dict(os.environ)
    env.update({
        "REPOPROBE_HOME": str(sb / "repoprobe-home"),
        # The oracle compares the state now: a status waits for every repository (0.3.3).
        "REPOPROBE_STATUS_WAIT": "0",
        "LAZYMSBUILD_STATE_DIR": str(sb / "lmb-state"),
        "LAZYMSBUILD_CONFIG_DIR": str(sb / "lmb-config"),
        "LAZYMSBUILD_CLANGD_CONFIG": str(clangd_config),
        "MIXENC_HOME": str(sb / "mixenc-home"),
        "REPOPROBE_LAZYMSBUILD": opt.lazymsbuild,
        "REPOPROBE_CLANGD": opt.clangd,
    })
    real_clangd_config = pathlib.Path(os.environ["LOCALAPPDATA"]) / "clangd" / "config.yaml"
    real_before = sha(real_clangd_config)
    real_lmb = pathlib.Path(os.environ["LOCALAPPDATA"]) / "lazymsbuild"
    real_lmb_before = set(os.listdir(real_lmb)) if real_lmb.exists() else set()
    exp = json.loads((fx / "expected.json").read_text(encoding="utf-8"))
    repo_b = next(fx / r["path"] for r in exp["repos"] if r["path"].endswith("リポB"))

    def rp(*args, timeout=600):
        r = subprocess.run([opt.repoprobe, *args], capture_output=True, env=env, timeout=timeout)
        if r.returncode != 0:
            print("repoprobe", args, "exit", r.returncode, r.stderr.decode("utf-8", "replace")[:1500], flush=True)
        return r

    def rpj(*args):
        r = rp(*args, "--json")
        return r, (json.loads(r.stdout.decode("utf-8")) if r.stdout.strip() else None)

    def lazy_path():
        r = subprocess.run([opt.lazymsbuild, "-C", str(repo_b), "--json", "path"], capture_output=True, env=env)
        return json.loads(r.stdout.decode("utf-8")) if r.returncode == 0 else {}

    def status():
        return json.loads(rp("status", "--json").stdout.decode("utf-8"))

    def pattern(s, profile):
        repo = next(r for r in s["repos"] if key(r["path"]) == key(repo_b))
        unit = next(u for u in repo["units"] if u["path"] == UNIT)
        return repo, next(p for p in unit["patterns"] if p["profile"] == profile)

    def folder_of(p):
        path = pathlib.Path(p["db"]["path"])
        return path.parent if path.name.lower() == "compile_commands.json" else path

    def wait_job(job_id, timeout):
        deadline = time.monotonic() + timeout
        while time.monotonic() < deadline:
            _, jobs = rpj("jobs", "--all")
            job = next((j for j in jobs if j["id"] == job_id), None) if jobs else None
            if job and job["state"] in ("succeeded", "failed", "cancelled"):
                return job
            time.sleep(1)
        return job

    def managed_folders():
        text = clangd_config.read_text(encoding="utf-8") if clangd_config.exists() else ""
        return [line.split(":", 1)[1].strip() for line in text.splitlines()
                if line.strip().startswith("CompilationDatabase:")]

    def shards(folder):
        index = folder / ".cache" / "clangd" / "index"
        return {p.name: p.stat().st_mtime_ns for p in index.glob("*.idx")} if index.exists() else {}

    for ws in exp["workspaces"]:
        check(f"workspace add {ws['file']}", rp("workspace", "add", str(fx / ws["file"])).returncode == 0)
    s = status()
    repo, _ = pattern(s, X64)
    rid = repo["id"]
    check("parts.clangd is the given clangd", key((s.get("parts", {}).get("clangd") or {}).get("path", "")) == key(opt.clangd),
          json.dumps(s.get("parts", {}).get("clangd"), ensure_ascii=False))
    check("status has a jobs array", isinstance(s.get("jobs"), list))

    # 1. A first switch gives the repository an active pattern and a managed block in the sandbox.
    r, sw = rpj("switch", rid, UNIT, X64)
    check("switch Debug|x64 (no database yet) exits 0", r.returncode == 0)
    check("switch says restart clangd", bool(sw and sw.get("restart_clangd")))
    check("lazymsbuild's active pattern is Debug|x64", lazy_path().get("profile") == X64, json.dumps(lazy_path(), ensure_ascii=False)[:300])
    check("the managed block is in the sandboxed clangd config", len(managed_folders()) == 1, str(managed_folders()))
    block_before = sha(clangd_config)
    published = repo_b / "compile_commands.json"
    published_before = sha(published)

    # 2. A database for another pattern does not move the active pattern.
    r, job = rpj("db", rid, UNIT, ARM64)
    check("db Debug|ARM64 returns a queued or running job at once", r.returncode == 0 and job and job["state"] in ("queued", "running"))
    done = wait_job(job["id"], 600)
    check("db Debug|ARM64 succeeded", done and done["state"] == "succeeded", json.dumps(done, ensure_ascii=False)[:600])
    check("…and the active pattern stayed Debug|x64", lazy_path().get("profile") == X64)
    check("…and the clangd config is byte-identical", sha(clangd_config) == block_before)
    check("…and the published database is byte-identical", sha(published) == published_before)
    _, p_arm = pattern(status(), ARM64)
    check("status shows the Debug|ARM64 database", p_arm.get("db") is not None)

    # 3. Index of the small pattern.
    r, job = rpj("index", rid, UNIT, ARM64)
    done = wait_job(job["id"], 600)
    arm_folder = folder_of(p_arm)
    check("index Debug|ARM64 succeeded", done and done["state"] == "succeeded", json.dumps(done, ensure_ascii=False)[:600])
    check("…shards next to its database", len(shards(arm_folder)) > 0, str(arm_folder))
    _, p_arm = pattern(status(), ARM64)
    check("…status says the index is ready", (p_arm.get("index") or {}).get("state") == "ready", json.dumps(p_arm.get("index")))
    check("…made by repoprobe (marker)", (p_arm.get("index") or {}).get("by_repoprobe") is True)

    # 4. Database then index of the big pattern, queued back to back; identical job reused.
    _, db_job = rpj("db", rid, UNIT, X64)
    _, ix_job = rpj("index", rid, UNIT, X64)
    _, ix_again = rpj("index", rid, UNIT, X64)
    check("the second identical index request returns the queued job", ix_again and ix_job and ix_again["id"] == ix_job["id"])
    _, jobs = rpj("jobs")
    by_id = {j["id"]: j for j in jobs or []}
    check("index waits while the database job of the same repository runs",
          by_id.get(ix_job["id"], {}).get("state") == "queued", json.dumps(by_id.get(ix_job["id"]), ensure_ascii=False)[:300])
    db_done = wait_job(db_job["id"], 900)
    check("db Debug|x64 succeeded", db_done and db_done["state"] == "succeeded", json.dumps(db_done, ensure_ascii=False)[:600])
    t0 = time.monotonic()
    ix_done = wait_job(ix_job["id"], opt.index_timeout)
    check("index Debug|x64 succeeded", ix_done and ix_done["state"] == "succeeded", json.dumps(ix_done, ensure_ascii=False)[:600])
    if ix_done and ix_done.get("started_at") and db_done and db_done.get("finished_at"):
        check("…and started after the database job finished", ix_done["started_at"] >= db_done["finished_at"])
    print(f"index Debug|x64: {json.dumps((ix_done or {}).get('result'), ensure_ascii=False)} (waited {time.monotonic() - t0:.0f}s)")
    _, p_x64 = pattern(status(), X64)
    x64_folder = folder_of(p_x64)
    check("status says the Debug|x64 index is ready", (p_x64.get("index") or {}).get("state") == "ready")
    check("active pattern still Debug|x64 after both jobs", lazy_path().get("profile") == X64)

    # 5. The editor's clangd answers per pattern from the prepared index (no re-indexing).
    # A global defined once, in a module TU that is valid UTF-8 and not behind a 0x5C line continuation
    # (the fixture hides declarations that way on purpose: clangd must not see those).
    cdb = json.loads((x64_folder / "compile_commands.json").read_text(encoding="utf-8"))
    counts, where = {}, {}
    for entry in cdb:
        f = pathlib.Path(entry["file"] if os.path.isabs(entry["file"]) else os.path.join(entry["directory"], entry["file"]))
        if "モジュール" not in str(f) or not f.exists():
            continue
        data = f.read_bytes()
        try:
            data.decode("utf-8")
            clean = True
        except UnicodeDecodeError:
            clean = False
        for m in re.finditer(rb"^int ([A-Za-z_]\w*) = ", data, re.M):
            name = m.group(1).decode()
            counts[name] = counts.get(name, 0) + 1
            if clean and not data[:m.start()].rstrip(b"\r\n").endswith(b"\\"):
                where.setdefault(name, f)
    symbol = next((name for name, f in where.items() if counts[name] == 1), None)
    symbol_file = where.get(symbol)
    check("found a symbol defined only in a module", symbol is not None, f"{len(counts)} names")
    main_cpp = repo_b / "src" / "本体" / "main.cpp"

    def ask(profile):
        r, sw = rpj("switch", rid, UNIT, profile)
        if profile == ARM64:
            # The fixture's repository root holds a compile_commands.json from earlier runs (another
            # state folder): lazymsbuild refuses to publish over it; with per-configuration indexes
            # clangd does not read it, so the switch still succeeds.
            check("switch with a foreign compile_commands.json in the root: exit 0, not published, --force hint",
                  r.returncode == 0 and bool(sw) and sw.get("published") is False and "--force" in (sw.get("message") or ""),
                  json.dumps(sw, ensure_ascii=False)[:400])
        folders = managed_folders()
        ok = r.returncode == 0 and len(folders) == 1
        before = shards(pathlib.Path(folders[0])) if ok else {}
        lsp = Lsp(opt.clangd, folders[0], str(repo_b), sb / f"editor-{profile.replace('|', '_')}.log")
        t0 = time.monotonic()
        lsp.open(main_cpp)
        ready = lsp.wait_index(600)
        hits = lsp.request("workspace/symbol", {"query": symbol}) or []
        mains = lsp.request("workspace/symbol", {"query": "main"}) or []
        took = time.monotonic() - t0
        lsp.close()
        after = shards(pathlib.Path(folders[0]))
        exact = [h for h in hits if h.get("name") == symbol]
        return ok, folders, ready, exact, mains, took, before, after

    ok, folders, ready, exact, mains, took, before, after = ask(ARM64)
    check("switch to Debug|ARM64 points the block at its folder", ok and key(folders[0]) == key(arm_folder), str(folders))
    check("Debug|ARM64: the editor's clangd finds main", ready and any(h.get("name") == "main" for h in mains))
    check("Debug|ARM64: the module symbol is not there", ready and not exact, f"{symbol}: {exact[:1]}")
    ok, folders, ready, exact, mains, took, before, after = ask(X64)
    check("switch to Debug|x64 points the block at its folder", ok and key(folders[0]) == key(x64_folder), str(folders))
    check("Debug|x64: the editor's clangd finds the module symbol in its file",
          ready and any(key(uri_path(h["location"]["uri"])) == key(symbol_file) for h in exact),
          f"{symbol} {symbol_file} {[h['location']['uri'] for h in exact[:2]]}")
    print(f"Debug|x64 editor clangd: index ready and answered in {took:.1f}s")
    check("…without re-indexing (shards unchanged)", before == after and len(after) > 0,
          f"{len(before)} → {len(after)}, changed {sum(1 for k in after if before.get(k) != after[k])}")

    # 6. A job outlives a kill-on-close job of its launcher (the VS Code window closing), and cancel ends
    # its tree. A full re-index (about 20 s) is the long job: the fixture's B本体.sln cannot be built
    # (MSB5013: the generator writes .sln files without a BOM).
    shutil.rmtree(x64_folder / ".cache" / "clangd")  # sandbox state only
    pids_before = tool_pids()
    k32, jobobj = job_object_with_breakaway()
    launcher = subprocess.Popen(
        [sys.executable, "-I", "-c",
         "import subprocess, sys, time; time.sleep(1.5); sys.exit(subprocess.run(sys.argv[1:]).returncode)",
         opt.repoprobe, "index", rid, UNIT, X64, "--json"],
        env=env, stdout=subprocess.PIPE, stderr=subprocess.PIPE)
    k32.OpenProcess.restype = wintypes.HANDLE
    handle = k32.OpenProcess(0x1F0FFF, False, launcher.pid)
    check("launcher assigned to a kill-on-close job", bool(k32.AssignProcessToJobObject(wintypes.HANDLE(jobobj), wintypes.HANDLE(handle))))
    t0 = time.monotonic()
    out, _ = launcher.communicate(timeout=60)
    check("the launcher returns at once (does not wait for the worker)", time.monotonic() - t0 < 5, f"{time.monotonic() - t0:.1f}s")
    long_job = json.loads(out.decode("utf-8")) if out.strip() else None
    k32.CloseHandle(wintypes.HANDLE(jobobj))  # kills whatever stayed in the job
    time.sleep(4)
    _, jobs = rpj("jobs")
    running = next((j for j in jobs or [] if long_job and j["id"] == long_job["id"]), None)
    check("the index job still runs after the launcher's job was closed",
          running and running["state"] == "running" and alive(running.get("worker_pid")), json.dumps(running, ensure_ascii=False)[:400])
    print(f"progress while running: {json.dumps((running or {}).get('progress'), ensure_ascii=False)}")
    t0 = time.monotonic()
    rp("cancel", long_job["id"]) if long_job else None
    done = wait_job(long_job["id"], 30) if long_job else None
    took = time.monotonic() - t0
    check("cancel ends the job within 5 s", done and done["state"] == "cancelled" and took <= 5.0, f"{took:.1f}s {done and done['state']}")
    time.sleep(3)
    left = tool_pids() - pids_before
    check("no clangd or build tools left running after cancel", not left and not alive((done or {}).get("worker_pid")), str(sorted(left)))
    _, p_x64 = pattern(status(), X64)
    check("a cancelled index reads as stale", (p_x64.get("index") or {}).get("state") == "stale", json.dumps(p_x64.get("index")))
    r, job = rpj("index", rid, UNIT, X64)
    done = wait_job(job["id"], opt.index_timeout) if job else None
    check("index Debug|x64 again after the cancel", done and done["state"] == "succeeded", json.dumps(done, ensure_ascii=False)[:400])
    r, job = rpj("db", rid, UNIT, ARM64)
    done = wait_job(job["id"], 600) if job else None
    check("lazymsbuild works after the cancel (db Debug|ARM64)", done and done["state"] == "succeeded", json.dumps(done, ensure_ascii=False)[:400])

    # 7. Freshness: a fresh index queues nothing; a new database makes it stale and --prepare queues only the index.
    r, sw = rpj("switch", rid, UNIT, X64, "--prepare")
    check("switch --prepare on a fresh pattern queues nothing", r.returncode == 0 and sw and sw.get("jobs") == [], json.dumps(sw and sw.get("jobs"), ensure_ascii=False)[:300])
    _, p_arm = pattern(status(), ARM64)
    check("a new database makes the index stale", (p_arm.get("index") or {}).get("state") == "stale", json.dumps(p_arm.get("index")))
    r, sw = rpj("switch", rid, UNIT, ARM64, "--prepare")
    kinds = [j["kind"] for j in (sw or {}).get("jobs", [])]
    check("switch --prepare on a stale pattern queues only the index", kinds == ["index"], str(kinds))
    t0 = time.monotonic()
    done = wait_job(sw["jobs"][0]["id"], 600) if kinds == ["index"] else None
    check("…which succeeds and the index is ready again", done and done["state"] == "succeeded" and (pattern(status(), ARM64)[1].get("index") or {}).get("state") == "ready")
    print(f"re-index of an unchanged pattern: {time.monotonic() - t0:.1f}s")

    # 8. Speed of the hot paths with 6,440 shards on disk.
    status()
    times = []
    for _ in range(3):
        t0 = time.perf_counter()
        status()
        times.append(time.perf_counter() - t0)
    print(f"status --json warm with indexes: {', '.join(f'{t:.2f}s' for t in times)}")
    check("warm status within 2 s with the indexes on disk", min(times) <= 2.0, f"{min(times):.2f}s")
    t0 = time.perf_counter()
    r, job = rpj("index", rid, UNIT, ARM64)
    took = time.perf_counter() - t0
    check("queueing an index returns within 1 s", r.returncode == 0 and took <= 1.0, f"{took:.2f}s")
    if job:
        wait_job(job["id"], 600)

    # 9. Nothing real was touched.
    check("the real clangd user config is unchanged", sha(real_clangd_config) == real_before)
    now = set(os.listdir(real_lmb)) if real_lmb.exists() else set()
    check("no new folder in the real lazymsbuild state", now == real_lmb_before, str(sorted(now - real_lmb_before)))

    failed = [r for r in results if not r[1]]
    print(f"\n{len(results) - len(failed)}/{len(results)} passed")
    sys.exit(1 if failed else 0)


if __name__ == "__main__":
    main()
