# AI agents and repoprobe

## Short answer

Install the VS Code extension and ask the agent to make the workspace analysable. In VS Code's
agent mode the agent calls the extension's tool `repoprobe_prepare`; any agent with a terminal
runs `repoprobe prepare --workspace FILE.code-workspace --json`. One call registers the
workspace and, for every repository with a `.sln` or `.slnx`, makes the compile database,
builds when generated files are missing, mirrors files that are not UTF-8, switches clangd to
the pattern, builds clangd's index, puts the clangd settings right and checks the result. The
agent then analyses with clangd through the editor's language features or Copilot CLI's LSP.

For the analysis itself every agent (Claude Code, Copilot CLI, VS Code's Copilot) can use the
MCP server `repoprobe mcp`, which `repoprobe install` registers at the user level. It answers
about any repository and any pattern with its own clangd, without changing the editor's pattern.

## What the extension gives an agent

| Piece | What it is |
|---|---|
| `repoprobe_prepare` | Language model tool: `prepare` for the window's `.code-workspace` (or `workspaceFile`, `repository`, `allPatterns`, `build`). VS Code asks the user to confirm before it runs. |
| `repoprobe_status` | Language model tool: the same report with `--dry-run` (nothing runs). |
| `repoprobe_check` | Language model tool: one pattern's gaps (or a repository's sources in no pattern), at most 20 files per kind. |
| `repoprobe` on `PATH` | VS Code terminals opened after the extension starts find `repoprobe`, `lazymsbuild` and `mixenc`. |
| `%LOCALAPPDATA%\repoprobe\bin` | A junction to the bundled tools that stays when the extension is updated (made by the extension and by `prepare`). |

The extension carries `repoprobe.exe`, `lazymsbuild.exe`, `LazyMsBuild.Logger.dll` and
`mixenc.exe`. These come from the machine:

| Prerequisite | Why it is needed |
|---|---|
| Windows x64 | The VSIX and its executables are Windows x64 builds |
| Git | Repository and file discovery |
| Visual Studio 2022 Build Tools or later (MSBuild) | Compile databases and builds |
| `clangd.exe` | The index and the clangd database check. repoprobe finds it from `REPOPROBE_CLANGD`, the settings, `PATH`, Mason, the VS Code clangd extension (its "Download language server") and Visual Studio |

## `prepare`

```console
repoprobe prepare [REPO] [--workspace FILE.code-workspace] [--unit UNIT --profile PROFILE]
                  [--all-patterns] [--build auto|always|never] [--no-settings] [--dry-run] [--json]
```

For each repository of the workspace (or only `REPO`):

1. **Pattern**: the one given, else the one the editor already reads (▶), else the shallowest
   `.sln`/`.slnx` with `Debug|x64` (then `Debug|Win32`, other `Debug`, `x64`). Hidden and
   excluded units and patterns are never chosen. Repositories without a solution (documents)
   are skipped.
2. **Database**: a `db` job when the pattern has no database, an empty one, or stale projects
   (`--build always` builds instead).
3. **Switch**: lazymsbuild writes the repository's section of clangd's user configuration, so
   clangd chooses the database by file path (every folder of a multi-root workspace gets its
   own).
4. **Build when needed**: with `--build auto` (the default), a build when the check finds
   generated files the database's sources include that are not there yet. A build that does
   not leave database entries is followed by a `db` job.
5. **Mirror**: when files of the pattern are not UTF-8, a `mirror` job (mixenc).
6. **Index**: an `index` job when the index is missing or older than the database.
7. **Other patterns** (`--all-patterns`): the databases of every other target pattern.
8. **Settings** (not with `--no-settings`):
   - each `.code-workspace` holding a prepared repository loses `--compile-commands-dir` from
     `clangd.arguments` (one database cannot serve every folder);
   - when a repository needs the mirror, its workspace gets `clangd.path` = the mixenc entry
     (`${env:LOCALAPPDATA}\repoprobe\bin\mixenc.exe`) and `clangd.arguments` starting with
     `clangd`;
   - when `~/.copilot` (or `COPILOT_HOME`) exists, `lsp-config.json` gets a clangd server when
     it has none (the mixenc entry when a repository needs the mirror). Another clangd there
     is kept unless the mirror needs the entry.

   Comments and every other setting stay. Each changed file is copied first to
   `<root>\backups\<time>\`, and the report lists the file, the copy and the changes.
9. **Check**: `status` again (the clangd database check included) and the pattern's gaps.

Jobs go through the same queue as the screen's, so a job already queued for the same pattern is
reused. Progress lines go to stderr (`prepare: ...` and the jobs' progress). The exit code is 0
when every prepared repository is ready, 3 when one is not (the report is still printed), and
1 on an error.

A repository is **ready** when its pattern has database entries, is the active pattern, has a
current index (`ready` with files), and clangd reads that database (`clangd` is `correct`, or
`entry` through the mixenc entry). It is **complete** when it is ready and the check found no
gap. The JSON form is described in [`formats.md`](formats.md#prepare---json).

## `fix`

`repoprobe fix --repo REPO --json` (or `--workspace FILE`) checks the pattern each repository's
editor reads, runs what needs no decision (the database again, the mirror, the index), checks
again and returns `fixed`, `remaining`, and per pattern `left`: each kind with `count`, `who`
(`ai`: build, prepare, or decide a file's reading; `human`: tell the person) and `how`. It never
builds and never writes settings. A remedy that already ran against the same check is not
repeated, so calling it again is cheap. The git hooks, the editors and finished database jobs
already run it in the background, so usually only the `human` items are left.

## Agent workflow

1. Install the extension when it is missing (see the README's "For AI agents").
2. Call `repoprobe_prepare` (VS Code) or `repoprobe prepare --workspace FILE --json`.
3. Report: `ready`, each repository's pattern and state, `settings` (changed files and their
   copies), and the `next` items. When `restart_clangd` is true, clangd must restart
   ("clangd: Restart language server" or reload the window; the extension does it after its
   own command and tool).
4. Analyse with clangd. Before trusting "no references" in a repository, check that it is
   ready and look at its gaps (`repoprobe_check` or `repoprobe check REPO UNIT PROFILE --json`).

## Limits a person decides

Some gaps need project changes or human decisions; an agent reports them instead of changing
anything:

- Makefile and other projects lazymsbuild cannot extract (`unbuildable_project`).
- Generated files a failed build did not make (`missing_generated`), includes not found.
- C++/CLI `/clr`, `#import` and code clang cannot read (`clang_unreadable`).
- Files whose encoding mixenc could not decide or only estimated (`mirror.undecided`,
  `mirror.estimated`): a person compares the readings (`mixenc read`) and records one
  (`mixenc override`).
- Policies: hidden or excluded units and patterns, skipped folders.
- Build failures from the environment or the source.

A correct database does not prove that every diagnostic is resolved; it proves that clangd
reads the checked translation unit with the expected database. Build/database drift is checked
only while lazymsbuild keeps the matching build events.

## The MCP server

`repoprobe mcp` speaks MCP over stdin and stdout; each agent session starts its own, so sessions
never wait for each other. `repoprobe install` registers it for Claude Code
(`claude mcp add --scope user`), Copilot CLI (`~/.copilot/mcp-config.json`) and VS Code (the
user's `mcp.json`), keeping a copy of each file it changes; `install --remove` takes it out.

| Tool | What it does |
|---|---|
| `status` | Workspaces, repositories and patterns: database, index, gaps, mirror, the editor's clangd |
| `check` | A pattern's gaps by kind, with who resolves each (`ai`/`human`) and how |
| `fix` | Every automatic remedy; what is left, with who and how |
| `prepare` | Makes a workspace analysable (long: "still running" until done; call again) |
| `switch` | Changes the person's editor pattern; only when asked (`settings/agent.json` `switch`: `ask` (default), `never`, `follow`) |
| `build` | Builds the pattern and returns its errors briefly |
| `mirror_readings`, `set_reading` | Files whose encoding is estimated or open; two readings side by side; record one with a reason (`settings/readings.log`) |
| `find_symbol`, `definition`, `references`, `call_hierarchy`, `type_hierarchy`, `outline`, `diagnose` | clangd's answers for the pattern asked |
| `read_lines`, `search` | The files' text, read in their own encoding (the mirror's text where there is one) |

Every tool takes `repository` (a path, folder name or ID, or a file's path), `unit` and
`profile`; without them it uses the pattern the editor reads, and it never uses the current
folder. Every answer about a pattern starts with its gap line (`gaps 0 (complete) · ...` or the
kinds that may be missing). The server starts a clangd per pattern on the pattern's database (the
mirror's database of that pattern for a repository that needs the mirror) with the index saved
beside it, keeps the three it used last, stops the oldest when free memory is below 1.5 GB, and
lists them in `run/ai-clangd/`. A question the index answers waits for the index (60 s, or
`wait_seconds`) and otherwise answers `incomplete` with how far it is (`partial: true` answers
anyway, marked). `references` adds the text search's other matches, each with a reason, and for
a virtual function the calls through its bases. When a session starts, the server runs `fix` in
the background.

For a repository that needs the mirror, the server's clangd reads the mirror's database of the
pattern asked about; for a pattern the editor does not read, mixenc writes that database first
(`mixenc profile-db`), beside the others, without changing what the editor reads.
