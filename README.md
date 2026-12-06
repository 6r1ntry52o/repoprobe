# repoprobe

One place for people and AI agents to see, build and analyse every configuration of every
repository in a VS Code workspace, and to know whether clangd can analyse them without gaps.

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
repoprobe jobs [--all] [--json]
repoprobe cancel [JOB_ID] [--all] [--json]
repoprobe orphans [--delete ID]
```

`REPO` may be a stored ID, an exact repository path, or an unambiguous folder name.
`repoprobe root --set` only changes the root pointer; it does not move existing data.
Workspace removal and orphan cleanup never delete repository settings.

`status --json` is the public machine-readable contract used by integrations. See
[`docs/formats.md`](docs/formats.md).
日本語の導入手順は [`docs/setup-ja.md`](docs/setup-ja.md) を参照してください。
The current AI-agent integration model is terminal/JSON-based, not an MCP server. See
[`docs/ai-agent.md`](docs/ai-agent.md) for prerequisites, an agent workflow, limitations,
and the missing pieces required for a one-install MCP experience.

## VS Code extension

`editors/vscode` contains the repoprobe ledger extension. It shows registered
workspaces, this window's repositories and the active lazymsbuild pattern, and the per-pattern
database/index state, and can start builds and checks. The packaged Windows extension is
self-contained: it bundles `repoprobe.exe`, `lazymsbuild.exe`, its logger, and `mixenc.exe`.
The sibling executables are available to the repoprobe process through its `PATH`; set
`repoprobe.path` only to override the bundled CLI.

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
