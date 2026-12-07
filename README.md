# repoprobe

One place for people and AI agents to see, build and analyse every configuration of every
repository in a VS Code workspace, and to know whether clangd can analyse them without gaps.

## Quick start (Windows x64, VS Code)

1. Install the VS Code extension: download `repoprobe-win32-x64-*.vsix` from the
   [latest release](https://github.com/6r1ntry52o/repoprobe/releases/latest) and run
   `code --install-extension repoprobe-win32-x64-<version>.vsix` (or Extensions view → `...` →
   **Install from VSIX...**), then reload the window. The extension carries repoprobe,
   lazymsbuild and mixenc; Git, Visual Studio Build Tools (MSBuild) and clangd come from the
   machine (the VS Code clangd extension can download clangd).
2. Open the repositories as a `.code-workspace`.
3. Run **repoprobe: Make This Workspace Analysable** from the command palette, or ask the
   agent (below). One `repoprobe prepare` registers the workspace and, for every repository,
   makes the compile database (building when generated files are missing), mirrors files that
   are not UTF-8, switches clangd to the pattern, builds clangd's index, puts the clangd
   settings right (keeping a copy of every changed file) and checks the result.

Japanese: [`docs/setup-ja.md`](docs/setup-ja.md).

## For AI agents

When a user asks to install repoprobe and make their repositories analysable:

1. If `code --list-extensions` does not list `6r1ntry52o.repoprobe`, download the VSIX of the
   [latest release](https://github.com/6r1ntry52o/repoprobe/releases/latest) and install it:

   ```powershell
   $vsix = Join-Path $env:TEMP "repoprobe.vsix"
   $asset = (Invoke-RestMethod https://api.github.com/repos/6r1ntry52o/repoprobe/releases/latest).assets |
     Where-Object name -like "repoprobe-win32-x64-*.vsix" | Select-Object -First 1
   Invoke-WebRequest $asset.browser_download_url -OutFile $vsix
   # or: gh release download --repo 6r1ntry52o/repoprobe --pattern "repoprobe-win32-x64-*.vsix" --output $vsix --clobber
   code --install-extension $vsix --force
   ```

   Then, once, run `repoprobe install` (the CLI below, or the command **repoprobe: Install for
   Agents and Git**): it registers the MCP server `repoprobe mcp` for Claude Code, Copilot CLI and
   VS Code, puts the agent skill in `~/.claude/skills` and `~/.copilot/skills`, and the git hooks
   in the registered repositories. A new agent session then has the repoprobe tools.

2. In VS Code's agent mode, call the tool `repoprobe_prepare` (the extension contributes it,
   with `repoprobe_status` and `repoprobe_check`). Without the tools (the window has not been
   reloaded since the install, or another agent), run the CLI:

   ```powershell
   $rp = "$env:LOCALAPPDATA\repoprobe\bin\repoprobe.exe"   # after the first prepare or extension start
   if (-not (Test-Path $rp)) {
     $extensions = if ($env:VSCODE_EXTENSIONS) { $env:VSCODE_EXTENSIONS } else { "$env:USERPROFILE\.vscode\extensions" }
     $rp = (Get-ChildItem "$extensions\6r1ntry52o.repoprobe-*\bin\repoprobe.exe" | Sort-Object FullName | Select-Object -Last 1).FullName
   }
   & $rp prepare --workspace C:\path\to\project.code-workspace --json
   ```

   VS Code terminals opened after the extension starts have `repoprobe` on `PATH`.
   `prepare` waits for builds and indexing (minutes on a large repository) and prints progress
   to stderr.
3. Read the JSON: `ready`, and per repository `steps`, `db_entries`, `index_files`, `mirror`,
   `clangd` (`correct`, or `entry` through the mixenc entry), `gaps` and `next`. Report
   `settings` (each changed file and the copy of its old content) and `next` to the user.
   `restart_clangd: true` means clangd must restart ("clangd: Restart language server", or reload
   the window); the extension's command and tool restart it themselves.
4. Then analyse through the repoprobe MCP tools (`find_symbol`, `definition`, `references`,
   `call_hierarchy`, `type_hierarchy`, `outline`, `search`; any repository and pattern, each answer
   with its gap line; see [`docs/ai-agent.md`](docs/ai-agent.md)), or with clangd: VS Code's
   language features (references, definitions, call hierarchy) or Copilot CLI's LSP (`~/.copilot/lsp-config.json`, which `prepare` sets up when
   `~/.copilot` exists). Each repository's database is chosen by file path, so every folder of a
   multi-root workspace gets its own.
5. Do not change build settings, source encodings or repoprobe policies (hidden/excluded,
   skip) on your own: report the gaps and `next` items that need a person.

`repoprobe prepare --dry-run --json` reports the same picture without running anything.

Stage 1a implements the local ledger and `status --json`: it discovers registered
repositories and solution profiles, records policies, and reports lazymsbuild databases,
outside-repository inputs, mirror/read gaps, clangd indexes, skipped units, and file counts.

Windows is the primary platform; the CLI also compiles and runs on Linux. Configuration and
caches are local. `REPOPROBE_HOME` selects the local state home, and
`REPOPROBE_LAZYMSBUILD` selects the `lazymsbuild` executable; without it, a `lazymsbuild.exe` next to
`repoprobe.exe` is used before the one on `PATH` (a folder holding repoprobe with the parts it was tested with).
`REPOPROBE_MIXENC` similarly selects `mixenc`.

## Commands

```console
repoprobe root [--set DIR]
repoprobe workspace add FILE.code-workspace
repoprobe workspace list
repoprobe workspace remove FILE.code-workspace
repoprobe set REPO UNIT [CONFIGURATION|PLATFORM] --policy target|excluded|hidden [--reason TEXT]
repoprobe skip REPO GLOB [--remove]
repoprobe ack REPO
repoprobe repo move ID NEW_PATH
repoprobe status [--workspace FILE.code-workspace] [--json] [--refresh]
repoprobe check REPO [UNIT CONFIGURATION|PLATFORM] [--json]
repoprobe switch REPO UNIT CONFIGURATION|PLATFORM [--prepare] [--json]
repoprobe db|build|index REPO UNIT CONFIGURATION|PLATFORM [--wait] [--json]
repoprobe mirror REPO [--rebuild] [--wait] [--json]
repoprobe prepare [REPO] [--workspace FILE.code-workspace] [--unit UNIT --profile PROFILE]
                  [--all-patterns] [--build auto|always|never] [--no-settings] [--dry-run] [--json]
repoprobe repair [--workspace FILE.code-workspace] [--dry-run] [--json]
repoprobe fix [--repo REPO | --workspace FILE.code-workspace] [--unit UNIT --profile PROFILE]
              [--all-patterns] [--detach] [--trigger NAME] [--dry-run] [--json]
repoprobe files --repo REPO [--kind undecided|estimated|failed|stale|not_listed|skipped] [--refresh] [--json]
repoprobe readings --repo REPO FILE [--as cp932,euc-jp] [--json]
repoprobe reading --repo REPO FILE... --as ENCODING|skip|estimate --reason TEXT [--json]
repoprobe extra --repo REPO FILE... [--remove] [--reason TEXT] [--json]
repoprobe hooks install|uninstall|status [REPO...] [--json]
repoprobe install [--vsix FILE] [--only bin,vscode,hooks,skill,mcp,nvim] [--remove] [--dry-run] [--json]
repoprobe mcp
repoprobe jobs [--all] [--json]
repoprobe cancel [JOB_ID] [--all] [--json]
repoprobe orphans [--delete ID]
```

`REPO` may be a stored ID, an exact repository path, or an unambiguous folder name.
`repoprobe root --set` only changes the root pointer; it does not move existing data.
Workspace removal and orphan cleanup never delete repository settings.

`repair` fixes only the local entry points and settings: the stable binary junction, the one
repairable JSONC line in a workspace's `settings` object, and a missing or obsolete
`clangd.path`. It does not build, update databases or run the index; `prepare` performs the same
repairs first and then prepares the repositories.

`fix` runs the automatic remedies for the pattern each repository's editor reads: the
database again when lazymsbuild reports it stale or a translation unit is gone, the mirror when
files are unmirrored or stale (whichever pattern found them: the mirror is one tree), and the
index when files changed. A file a pattern uses that git does not list (a generated header
`.gitignore` hides) goes into mixenc's `extra` table, logged with its reason in the root's
`settings\extra.log`. It never builds and writes no other settings; what is left comes back with `who` (`ai` or `human`) and one line of `how`. The git
hooks (`post-checkout`, `post-merge`, `post-rewrite`), the editors when a registered workspace
opens, and a database or build job that a person asked for all run it in the background.

`files` lists the files behind the mirror's counts in `status` (the screen opens the same list
from each count). `readings` puts the lines that read differently side by side; `reading` records
a reading in mixenc's overrides (`estimate` accepts each file's estimate) with its reason in
`settings\readings.log`; `extra` mirrors files git does not list. Each change starts `fix` in
the background, so the mirror and the index follow.
`install` puts in the hooks of every registered repository, the agent skill
(`skills/repoprobe/SKILL.md` into `~/.claude/skills` and `~/.copilot/skills`) and the Neovim
plugin files; `hooks uninstall REPO` takes one repository's hooks out for good.

`status --json` is the public machine-readable contract used by integrations. See
[`docs/formats.md`](docs/formats.md). It answers within `--wait-seconds` (default 20): a
repository with a job, or not read again in time, shows its previous result (`previous`) and is
read again in the background.

For a repository that needs the mirror, the index job indexes the mirror's database of the
pattern from the mirror's folder (where the editor's clangd through mixenc and the agents' clangd
read), and the index layer reads that index, naming the originals.
日本語の導入手順は [`docs/setup-ja.md`](docs/setup-ja.md) を参照してください。
AI agents use the MCP server `repoprobe mcp` (registered by `repoprobe install` for Claude
Code, Copilot CLI and VS Code), the extension's language model tools in VS Code, or the CLI and
its JSON anywhere else. See [`docs/ai-agent.md`](docs/ai-agent.md).

## VS Code extension

`editors/vscode` contains the repoprobe ledger extension. It shows registered
workspaces, this window's repositories and the active lazymsbuild pattern, and the per-pattern
database/index state, and can start builds and checks. The screen draws the status in hand at
once and reads a new one in the background (when it is older than 30 seconds, after a switch,
when jobs end, or on **Refresh**); its header row and left columns stay in sight. The jobs band
names each job's repository, unit and pattern with its progress; **Follow log** (or the command
**Follow Job Log**) shows a job's log in a terminal as it is written — for a build, the log
lazymsbuild writes. **Make This Workspace Analysable**
runs `repoprobe prepare` for the window's `.code-workspace`. For AI agents it contributes the
language model tools `repoprobe_prepare`, `repoprobe_repair`, `repoprobe_status` and `repoprobe_check`, and puts the
bundled tools on the `PATH` of VS Code's terminals. The packaged Windows extension is
self-contained: it bundles `repoprobe.exe`, `lazymsbuild.exe`, its logger, and `mixenc.exe`.
The sibling executables are available to the repoprobe process through its `PATH`; set
`repoprobe.path` only to override the bundled CLI. On Windows the extension and `prepare` keep
`%LOCALAPPDATA%\repoprobe\bin` a junction to the bundled `bin` folder, so that settings and
agents can name the tools by a path that stays when the extension is updated.

```console
cd editors/vscode
npm install
npm run package
```

Packaging takes release executables from this repository, `../lazymsbuild`, and `../mixenc`.
`REPOPROBE_EXE`, `LAZYMSBUILD_EXE`, `LAZYMSBUILD_LOGGER`, and `MIXENC_EXE` can name different
inputs. `cargo-about` must be installed. `npm run package` verifies the three executables,
generates each binary's third-party license notices, creates the `bin` staging directory, runs
the extension tests, and produces the Windows x64 VSIX. Generated `bin` and `.vsix` files are
ignored; the packaged VSIX contains them.

## Development

```console
cargo fmt --check
cargo clippy --all-targets -- -D warnings
cargo test
```

`tests/fixtures/messy/gen.py` generates the synthetic multi-repository fixture used by the
integration tests.
