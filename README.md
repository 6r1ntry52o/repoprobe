# repoprobe

One place for people and AI agents to see, build and analyse every configuration of every
repository in a VS Code workspace, and to know whether clangd can analyse them without gaps.

Stage 1a implements the local ledger and `status --json`: it discovers registered
repositories and solution profiles, records policies, and reports lazymsbuild databases,
outside-repository inputs, clangd indexes, skipped units, and file counts. It does not yet
build, mirror, or repair missing inputs.

Windows is the primary platform; the CLI also compiles and runs on Linux. Configuration and
caches are local. `REPOPROBE_HOME` selects the local state home, and
`REPOPROBE_LAZYMSBUILD` selects the `lazymsbuild` executable; without it, a `lazymsbuild.exe` next to
`repoprobe.exe` is used before the one on `PATH` (a folder holding repoprobe with the parts it was tested with).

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
repoprobe orphans [--delete ID]
```

`REPO` may be a stored ID, an exact repository path, or an unambiguous folder name.
`repoprobe root --set` only changes the root pointer; it does not move existing data.
Workspace removal and orphan cleanup never delete repository settings.

`status --json` is the public machine-readable contract used by integrations. See
[`docs/formats.md`](docs/formats.md).

## VS Code extension

`editors/vscode` contains the read-only repoprobe ledger extension. It shows registered
workspaces, this window's repositories and the active lazymsbuild pattern, and the per-pattern
database/index state without starting builds, indexing, or gap repair. Set `repoprobe.path` only
when the CLI is not available on `PATH`.

```console
cd editors/vscode
npm install
npm run compile
npm test
npm run package
```

## Development

```console
cargo fmt --check
cargo clippy --all-targets -- -D warnings
cargo test
```

`tests/fixtures/messy/gen.py` generates the synthetic multi-repository fixture used by the
integration tests.
