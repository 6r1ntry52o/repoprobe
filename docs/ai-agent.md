# AI agents and repoprobe

## Short answer

Install the VS Code extension and ask the agent to make the workspace analysable. In VS Code's
agent mode the agent calls the extension's tool `repoprobe_prepare`; any agent with a terminal
runs `repoprobe prepare --workspace FILE.code-workspace --json`. One call registers the
workspace and, for every repository with a `.sln` or `.slnx`, makes the compile database,
builds when generated files are missing, mirrors files that are not UTF-8, switches clangd to
the pattern, builds clangd's index, puts the clangd settings right and checks the result. The
agent then analyses with clangd through the editor's language features or Copilot CLI's LSP.

There is no MCP server yet: the tools are VS Code language model tools, and the CLI's JSON is
the contract for every other agent.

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

## Not yet

- An MCP server (for Copilot CLI and other MCP clients) with the analysis tools of the
  specification (find symbol, references, call hierarchy with the gap line).
- Tracking the agents' own clangd processes and their memory.
