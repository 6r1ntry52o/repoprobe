"""Stage 4 with real agents: Claude Code and Copilot CLI, started in one repository's folder, ask
about another repository's other pattern through the repoprobe MCP server.

python -X utf8 -I tests/accept/stage4_agents.py --repoprobe <exe> --fixture <dir> --sandbox <dir>
    --lazymsbuild <exe> --mixenc <exe> --clangd <clangd.exe> [--only claude|copilot]

Run it after tests/accept/stage4.py with the same sandbox (its state has リポA's XX.sln
Release|x64 database and index). The servers are given to each agent for this run only
(Claude Code: --mcp-config --strict-mcp-config; Copilot CLI: --additional-mcp-config), so the
agents' own settings are not changed. The oracle is the answer table: the call through the base
class is Engine.cpp:11.
"""
import argparse
import json
import os
import pathlib
import subprocess
import sys
import time

QUESTION = ("Use only the repoprobe MCP tools. In the repository リポA ({repo}), build unit XX.sln, "
            "profile Release|x64 (not the editor's pattern), list every line that calls Engine::Init, "
            "including calls through its base class. Answer with one file:line per line and nothing else.")


def main():
    ap = argparse.ArgumentParser()
    for name in ("--repoprobe", "--fixture", "--sandbox", "--lazymsbuild", "--mixenc", "--clangd"):
        ap.add_argument(name, required=True)
    ap.add_argument("--only")
    a = ap.parse_args()
    fixture = pathlib.Path(a.fixture).resolve()
    sb = pathlib.Path(a.sandbox).resolve()
    if not (sb / ".accept-4").exists():
        sys.exit("run tests/accept/stage4.py with this sandbox first")
    repo_a = fixture / "src" / "リポA"
    start_in = fixture / "src" / "共通ライブラリ"
    server_env = {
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
    }
    question = QUESTION.format(repo=repo_a)
    results = []
    if a.only in (None, "claude"):
        config = sb / "claude-mcp.json"
        config.write_text(json.dumps({"mcpServers": {"repoprobe": {
            "type": "stdio", "command": a.repoprobe, "args": ["mcp"], "env": server_env}}}), encoding="utf-8")
        started = time.time()
        r = subprocess.run(["claude.cmd", "-p", question, "--mcp-config", str(config), "--strict-mcp-config",
                            "--dangerously-skip-permissions", "--model", "sonnet", "--output-format", "text"],
                           cwd=start_in, capture_output=True, encoding="utf-8", errors="replace", timeout=900)
        answer = r.stdout.strip()
        (sb / "claude-answer.txt").write_text(answer + "\n--- stderr\n" + r.stderr, encoding="utf-8")
        ok = "Engine.cpp:11" in answer.replace("\\", "/")
        results.append(("Claude Code from 共通ライブラリ answers リポA Release|x64 with the call through the base", ok, answer[:600]))
        print(f"   claude: {time.time() - started:.0f} s", flush=True)
    if a.only in (None, "copilot"):
        config = sb / "copilot-mcp.json"
        config.write_text(json.dumps({"mcpServers": {"repoprobe": {
            "type": "local", "command": a.repoprobe, "args": ["mcp"], "tools": ["*"], "env": server_env}}}), encoding="utf-8")
        started = time.time()
        r = subprocess.run(["copilot", "-p", question, "--additional-mcp-config", "@" + str(config),
                            "--allow-all-tools", "--disable-builtin-mcps"],
                           cwd=start_in, capture_output=True, encoding="utf-8", errors="replace", timeout=900)
        answer = r.stdout.strip()
        (sb / "copilot-answer.txt").write_text(answer + "\n--- stderr\n" + r.stderr, encoding="utf-8")
        ok = "Engine.cpp:11" in answer.replace("\\", "/")
        results.append(("Copilot CLI from 共通ライブラリ answers リポA Release|x64 with the call through the base", ok, answer[-600:]))
        print(f"   copilot: {time.time() - started:.0f} s", flush=True)
    for name, ok, detail in results:
        print(("PASS " if ok else "FAIL ") + name + ("" if ok else f"  [{detail}]"), flush=True)
    failed = [r for r in results if not r[1]]
    print(f"\n{len(results) - len(failed)}/{len(results)} passed")
    sys.exit(1 if failed else 0)


if __name__ == "__main__":
    main()
