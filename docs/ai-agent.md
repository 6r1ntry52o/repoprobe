# AI agents and repoprobe

## Short answer

An AI coding agent with terminal access can use the bundled `repoprobe.exe` through
its CLI and machine-readable JSON output to inspect, prepare, and verify a C/C++
workspace.

This is **not currently an MCP integration**. Installing the VS Code extension does
not register an MCP server or VS Code language-model tools. The agent must be able
to run commands and locate the bundled executable.

Installing the VSIX is enough to obtain:

- `repoprobe.exe`
- `lazymsbuild.exe`
- `LazyMsBuild.Logger.dll`
- `mixenc.exe`

It is not enough to provide these external prerequisites:

| Prerequisite | Why it is needed |
|---|---|
| Windows x64 | The published VSIX and bundled executables are Windows x64 builds |
| Git | Repository/file discovery and workspace checks |
| Visual Studio Build Tools / MSBuild | Solution and project command discovery, builds, and database generation |
| A real `clangd.exe` | Index generation and the clangd database check |
| A VS Code workspace with `clangd.path` and `clangd.arguments` when auto-discovery is insufficient | repoprobe checks the same launch configuration the editor uses |
| Agent terminal permission | repoprobe currently has no MCP or language-model-tool entry point |

`repoprobe` auto-discovers clangd from the configured path, environment, Mason, the
VS Code clangd extension, and Visual Studio. `REPOPROBE_CLANGD` is the explicit
override. `clangd` is intentionally not bundled because its installation and version
are part of the user's editor/toolchain environment.

## Agent workflow

1. Locate the VSIX bundled `repoprobe.exe`.
2. Register the `.code-workspace`:

   ```console
   repoprobe workspace add FILE.code-workspace
   ```

3. Read the complete ledger:

   ```console
   repoprobe status --workspace FILE.code-workspace --json --refresh
   ```

4. For each target pattern, apply only the missing actions:

   ```console
   repoprobe switch REPO UNIT PROFILE --prepare --json
   repoprobe db REPO UNIT PROFILE --wait --json
   repoprobe index REPO UNIT PROFILE --wait --json
   ```

   Run a mirror job first when `mirror.needed` is true:

   ```console
   repoprobe mirror REPO --wait --json
   ```

5. Check gaps and wait for queued jobs:

   ```console
   repoprobe check REPO UNIT PROFILE --json
   repoprobe jobs --all --json
   ```

6. Run `status --json` again and verify:

   - `db.entries > 0`
   - the active pattern has the expected database
   - `index.files > 0`
   - the checked layers include `clangd`
   - `repo.clangd.state` is `correct` or `entry`
   - `gaps.total == 0` for target patterns expected to be complete

`status --json` is the public integration contract; use it instead of parsing the
screen or private cache files.

## Why this is not yet "install and ask AI"

The bundled executable is added to the VS Code extension process's environment,
but it is not automatically installed on the agent terminal's `PATH`. An agent must
know the extension installation path or the user must configure a stable
`repoprobe.path`/`PATH` entry.

The extension currently contributes UI commands only. It does not contribute:

- an MCP server
- MCP resources or tools
- VS Code language-model tools
- a single workspace preparation command
- an agent prompt or skill defining the safe setup sequence
- prerequisite installation or upgrade workflows
- tracking or management of AI-owned clangd sessions
- a `fix`/`対策する` implementation that safely executes every remediating action

`--prepare` starts missing database/index work for the selected pattern, but there is
no repository- or workspace-wide `doctor`/`fix` command that chooses every target
pattern, handles every mirror, and waits for all jobs.

## Limits that prevent a universal "perfect" result

Some gaps require project changes or human decisions:

- Makefile projects can be reported as unbuildable by the MSBuild-based database
  extraction path.
- Missing generated files may require a project build.
- C++/CLI `/clr`, `#import`, unsupported paths, and unreadable encodings may not be
  fully analysable by clangd.
- CP932/EUC-JP ambiguity and some encoding overrides require a deliberate reading
  choice.
- Excluded/hidden patterns and skip globs are policy decisions, not facts the agent
  should always change.
- Builds can fail for environmental or source-code reasons.
- A correct database does not prove that every diagnostic is resolved; it proves that
  the checked translation unit used the expected database.
- Build/DB drift can only be checked while lazymsbuild retains the matching build
  logger events; after retention or a missing logger, it remains explicitly unchecked.

The agent should report unresolved gaps and reasons rather than silently changing
policies, source files, or toolchain settings.

## Missing pieces for a one-install MCP experience

The following work would make the intended experience explicit:

1. Add an MCP server entry point bundled with the extension, or contribute native
   VS Code language-model tools with equivalent schemas.
2. Expose bounded tools for `workspace`, `status`, `check`, `switch`, `db`, `build`,
   `index`, `mirror`, `jobs`, and `cancel`.
3. Add a `doctor --json` command that reports all prerequisites, versions, executable
   paths, and one remediation item per failure.
4. Add a read/write `prepare-workspace` operation with dry-run, progress, cancellation,
   and a final verification result.
5. Publish the exact VSIX-bundled executable path to agents without requiring users
   to discover the random extension installation directory.
6. Add a no-human-input initialization path for supported repositories, while keeping
   confirmation for policy, encoding, source-file, and build-setting changes.
7. Test the extension package as an MCP/tool consumer, not only the CLI and webview.

Until those pieces exist, the supportable claim is:

> A terminal-enabled AI agent can use repoprobe to configure and verify a workspace,
> provided the external toolchain prerequisites are present and the agent is allowed
> to run the bundled CLI.
