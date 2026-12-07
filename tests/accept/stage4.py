"""Independent acceptance of repoprobe stage 4 (the MCP server) on the messy fixture.

python -X utf8 -I tests/accept/stage4.py --repoprobe <exe> --fixture <dir> --sandbox <dir>
    --lazymsbuild <exe> --mixenc <exe> --clangd <clangd.exe>

The server is started from a folder outside every repository (the sandbox) and spoken to over
JSON-RPC. The oracle is the fixture's answer table (answer_limits of repository A) and its files:
- another repository's other pattern: Engine::Init of リポA in XX.sln Release|x64 is found;
- references of Engine::Init include the call through its base (Engine.cpp:11) and the text
  search lists the lines no pattern compiles (16 in #ifdef, 19 in #if 0) with a reason;
- callers of Common_Log (a function of the shared library) in リポA include Engine.cpp:21;
- a pattern whose index is still being made answers "incomplete" and no references;
- two servers (two sessions) asked about two repositories at the same time both answer right;
- every answer about a pattern starts with its gap line.
State lives in the sandbox; the repositories are not changed.
"""
import argparse
import hashlib
import json
import os
import pathlib
import shutil
import subprocess
import sys
import threading
import time

MARK = ".accept-4"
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


class Server:
    """One `repoprobe mcp`: one agent session."""

    def __init__(self, exe, env, cwd):
        self.p = subprocess.Popen([exe, "mcp"], stdin=subprocess.PIPE, stdout=subprocess.PIPE,
                                  stderr=subprocess.DEVNULL, env=env, cwd=cwd, encoding="utf-8")
        self.next = 0
        self.ask("initialize", {"protocolVersion": "2025-06-18", "capabilities": {}, "clientInfo": {"name": "accept", "version": "1"}})
        self.p.stdin.write(json.dumps({"jsonrpc": "2.0", "method": "notifications/initialized"}) + "\n")
        self.p.stdin.flush()

    def ask(self, method, params):
        self.next += 1
        self.p.stdin.write(json.dumps({"jsonrpc": "2.0", "id": self.next, "method": method, "params": params}) + "\n")
        self.p.stdin.flush()
        while True:
            line = self.p.stdout.readline()
            if not line:
                raise RuntimeError("the server ended")
            message = json.loads(line)
            if message.get("id") == self.next:
                return message

    def tool(self, name, **arguments):
        reply = self.ask("tools/call", {"name": name, "arguments": arguments})
        result = reply.get("result") or {}
        text = "".join(c.get("text", "") for c in result.get("content", []))
        return text, bool(result.get("isError"))

    def close(self):
        try:
            self.p.stdin.close()
            self.p.wait(timeout=30)
        except Exception:
            self.p.kill()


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
        shutil.rmtree(sb, onexc=lambda remove, path, _: (os.chmod(path, 0o666), remove(path)))
    sb.mkdir(parents=True)
    (sb / MARK).write_text("created by stage4.py\n", encoding="utf-8")
    (sb / "lmb-config").mkdir()
    (sb / "lmb-config" / "config.toml").write_text('[clangd]\nindex = "per-configuration"\n', encoding="utf-8")
    elsewhere = sb / "elsewhere"
    elsewhere.mkdir()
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
        "REPOPROBE_MCP_NO_FIX": "1",
    })
    real = pathlib.Path(os.environ["LOCALAPPDATA"])
    before = (sha(real / "clangd" / "config.yaml"), top_level(real / "lazymsbuild"), top_level(real / "repoprobe" / "repos"))
    expected = json.loads((fixture / "expected.json").read_text(encoding="utf-8"))
    limits = next(r for r in expected["repos"] if r["path"] == "src/リポA")["answer_limits"]
    repo_a = fixture / "src" / "リポA"
    common = fixture / "src" / "共通ライブラリ"

    def run(*args, timeout=3600):
        return subprocess.run([a.repoprobe, *args], capture_output=True, encoding="utf-8", errors="replace", env=env, timeout=timeout)

    servers = []
    try:
        r = run("workspace", "add", str(fixture / "ws" / "〇〇開発.code-workspace"))
        check("register the workspace", r.returncode == 0, r.stderr.strip())
        for repo, unit, profile in ((repo_a, "XX.sln", "Debug|x64"), (common, "共通.slnx", "Debug|x64")):
            r = run("prepare", str(repo), "--unit", unit, "--profile", profile, "--no-settings", "--build", "never", "--json")
            check(f"prepare {repo.name} {unit} {profile}", r.returncode in (0, 3) and '"index"' in r.stdout, (r.stdout or r.stderr)[-300:])
        # Another pattern of repository A, with its own database and index (the editor stays on Debug|x64).
        for kind in ("db", "index"):
            r = run(kind, str(repo_a), "XX.sln", "Release|x64", "--wait", "--json")
            check(f"{kind} of XX.sln Release|x64", r.returncode == 0, (r.stdout or r.stderr)[-300:])
        # A pattern with a database only: the server's clangd has to make its index.
        r = run("db", str(repo_a), "XX.sln", "Release|x86", "--wait", "--json")
        check("db of XX.sln Release|x86 (no index)", r.returncode == 0, (r.stdout or r.stderr)[-300:])

        s1 = Server(a.repoprobe, env, elsewhere)
        servers.append(s1)
        text, error = s1.tool("status")
        check("status lists the repositories and the editor's pattern", not error and "リポA" in text and "▶" in text, text[:400])

        text, error = s1.tool("check", repository="リポA")
        check("check starts with the gap line", not error and text.startswith("gaps "), text[:200])

        # Another repository's other pattern, from a folder outside them.
        text, error = s1.tool("find_symbol", repository=str(repo_a), unit="XX.sln", profile="Release|x64", symbol="Engine::Init")
        check("find_symbol in リポA XX.sln Release|x64 (the editor reads Debug|x64)",
              not error and text.startswith("gaps ") and "Release|x64" in text.splitlines()[0] and "src/Engine/" in text, text[:500])

        text, error = s1.tool("references", repository="リポA", unit="XX.sln", profile="Debug|x64", symbol="Engine::Init",
                              path=str(repo_a / "src" / "Engine" / "Engine.cpp"), line=4)
        via_base = [line for line in text.splitlines() if "src/Engine/Engine.cpp:11:" in line]
        check("references of Engine::Init include the call through its base (answer table: Engine.cpp:11)",
              not error and via_base, text[:900])
        never = limits["never_compiled"]
        listed = all(f"{p}:" in text.replace("src/Engine/Engine.cpp:", "src/Engine/Engine.cpp:") for p in never)
        check("the text search lists the lines the pattern does not compile (16, 19) with a reason",
              listed and "text search:" in text, text[-900:])

        text, error = s1.tool("call_hierarchy", repository="リポA", symbol="Common_Log", direction="incoming",
                              path=str(repo_a / "src" / "Engine" / "Engine.cpp"), line=21)
        check("callers of Common_Log (the shared library's) in リポA include Engine.cpp:21",
              not error and "src/Engine/Engine.cpp:21" in text, text[:600])

        text, error = s1.tool("outline", repository="リポA", path=str(repo_a / "src" / "Engine" / "Engine.cpp"))
        check("outline of Engine.cpp", not error and "Example" in text and "OnTick" in text, text[:400])

        text, error = s1.tool("read_lines", repository="リポA", path=str(repo_a / "src" / "Engine" / "Engine.cpp"), start=10, end=11)
        check("read_lines", not error and "value->Init();" in text, text[:300])

        text, error = s1.tool("search", repository="リポA", pattern="Common_Log")
        check("search the repository's text", not error and "src/Engine/Engine.cpp:21" in text, text[:300])

        # A pattern whose index is still being made: no answer, "incomplete".
        s2 = Server(a.repoprobe, env, elsewhere)
        servers.append(s2)
        text, error = s2.tool("references", repository="リポA", unit="XX.sln", profile="Release|x86", symbol="Engine::Init",
                              path=str(repo_a / "src" / "Engine" / "Engine.cpp"), line=4, wait_seconds=1)
        check("while the index is made: incomplete, and no references", not error and "incomplete" in text and "Engine.cpp:11" not in text, text[:400])

        # Two sessions, two repositories, at the same time.
        s3 = Server(a.repoprobe, env, elsewhere)
        servers.append(s3)
        answers = {}

        def ask(server, key, **arguments):
            answers[key] = server.tool("find_symbol", **arguments)

        t1 = threading.Thread(target=ask, args=(s1, "A"), kwargs={"repository": "リポA", "symbol": "OnTick"})
        t2 = threading.Thread(target=ask, args=(s3, "C"), kwargs={"repository": str(common), "symbol": "Common_Log"})
        started = time.time()
        t1.start(); t2.start(); t1.join(); t2.join()
        took = time.time() - started
        check("two sessions at once: リポA's OnTick", "src/Engine/Engine.cpp" in answers.get("A", ("", True))[0], str(answers.get("A"))[:300])
        check("two sessions at once: 共通ライブラリ's Common_Log", "common" in answers.get("C", ("", True))[0].lower(), str(answers.get("C"))[:300])
        print(f"   two sessions answered in {took:.1f} s", flush=True)

        # Two sessions, the same pattern, while both their clangds make its index in one folder.
        same = {}

        def refs(server, key):
            same[key] = server.tool("references", repository="リポA", unit="XX.sln", profile="Release|x86", symbol="Engine::Init",
                                    path=str(repo_a / "src" / "Engine" / "Engine.cpp"), line=4, wait_seconds=600)

        t1 = threading.Thread(target=refs, args=(s2, "2"))
        t2 = threading.Thread(target=refs, args=(s3, "3"))
        t1.start(); t2.start(); t1.join(); t2.join()
        check("two sessions on the same pattern while its index is made: both answer (Engine.cpp:11)",
              all("src/Engine/Engine.cpp:11:" in same.get(k, ("", True))[0] for k in ("2", "3")),
              str({k: v[0][:200] for k, v in same.items()}))
        r = run("status", "--json")
        index = None
        for repo in json.loads(r.stdout)["repos"]:
            for u in repo["units"]:
                for p in u["patterns"]:
                    if repo["path"].endswith("リポA") and u["path"] == "XX.sln" and p["profile"] == "Release|x86":
                        index = p["index"]
        check("and the index they made together reads whole (no unreadable shard)",
              index is not None and index.get("unreadable_shards", 0) == 0 and index.get("files", 0) > 0, json.dumps(index)[:300])

        # A repository that needs the mirror (CP932 with the 0x5C trap): clangd reads the mirror,
        # and the answers name the originals. Raw, line 1's trailing 0x5C would splice line 2
        # (`int trap5c_2 = 2;`) into the comment.
        repo_b = fixture / "src" / "リポB"
        r = run("prepare", str(repo_b), "--unit", "B本体.sln", "--profile", "Debug|x64", "--no-settings", "--build", "never", "--json")
        check("prepare リポB B本体.sln Debug|x64 (mirrored)", r.returncode in (0, 3) and '"mirror"' in r.stdout, (r.stdout or r.stderr)[-300:])
        trap = repo_b / "src" / "モジュール001" / "source_001.cpp"
        text, error = s1.tool("read_lines", repository="リポB", path=str(trap), start=1, end=2)
        check("read_lines of a CP932 file reads it right", not error and trap.read_bytes().decode("cp932").splitlines()[0] in text, text[:300])
        text, error = s1.tool("outline", repository="リポB", path=str(trap))
        check("outline through the mirror sees the symbol after the 0x5C line, with the original's path",
              not error and "trap5c_2" in text and "src/モジュール001/source_001.cpp" in text and "mirror" not in text.lower(), text[:400])
        text, error = s1.tool("definition", repository="リポB", path=str(trap), line=2, symbol="trap5c_2")
        check("definition answers with the original's path", not error and "src/モジュール001/source_001.cpp:2" in text and "mirror" not in text.lower(), text[:400])
        started = time.time()
        text, error = s1.tool("find_symbol", repository="リポB", symbol="trap5c_2", wait_seconds=900)
        print(f"   リポB index through the mirror (first time, by the session's clangd): {time.time() - started:.0f} s", flush=True)
        check("find_symbol in the mirrored repository (after its index)", not error and "src/モジュール001/source_001.cpp:2" in text, text[:400])

        # A pattern of the mirrored repository the editor does not read: its mirror database is made
        # for the agent, and the editor's is left as it was.
        r = run("db", str(repo_b), "B本体.sln", "Release|x64", "--wait", "--json")
        check("db of B本体.sln Release|x64", r.returncode == 0, (r.stdout or r.stderr)[-300:])
        settings = json.loads((sb / "repoprobe-home" / "settings" / f"{next(x['id'] for x in json.loads(run('status', '--json').stdout)['repos'] if x['path'].endswith('リポB'))}.mixenc.json").read_text(encoding="utf-8"))
        editors_db = pathlib.Path(settings["mirror"]) / "リポB" / "compile_commands.json"
        before_db = sha(editors_db)
        text, error = s3.tool("definition", repository="リポB", unit="B本体.sln", profile="Release|x64", path=str(trap), line=2, symbol="trap5c_2")
        check("a pattern the editor does not read, through its own mirror database", not error and "src/モジュール001/source_001.cpp:2" in text
              and "Release|x64" in text.splitlines()[0], text[:400])
        made = list((pathlib.Path(settings["mirror"]) / "リポB" / ".mixenc" / "db").glob("*/Release_x64/compile_commands.json"))
        check("its mirror database sits beside the others", len(made) == 1, str(made))
        check("the editor's mirror database is as it was", sha(editors_db) == before_db, str(editors_db))

        running = sorted((sb / "repoprobe-home" / "run" / "ai-clangd").glob("*.json"))
        check("the sessions' clangds are listed under run/ai-clangd", len(running) >= 2, str([p.name for p in running]))
        for server in servers:
            server.close()
        servers.clear()
        time.sleep(1)
        left = sorted((sb / "repoprobe-home" / "run" / "ai-clangd").glob("*.json"))
        check("a session that ends stops its clangds", not left, str([p.name for p in left]))
    finally:
        for server in servers:
            server.close()
        after = (sha(real / "clangd" / "config.yaml"), top_level(real / "lazymsbuild"), top_level(real / "repoprobe" / "repos"))
        check("the real tool state is untouched", after == before, f"{after} vs {before}")

    failed = [name for name, ok, _ in results if not ok]
    print(f"\n{len(results) - len(failed)}/{len(results)} passed")
    sys.exit(1 if failed else 0)


if __name__ == "__main__":
    main()
