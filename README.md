# repoprobe

`repoprobe` is a local ledger for every repository and build pattern in VS Code
`.code-workspace` files. It records the C/C++ compile databases and clangd indexes that
exist for each solution configuration without building or modifying the repositories.

Windows is the primary platform; the CLI also compiles and runs on Linux. Configuration and
caches are local. `REPOPROBE_HOME` selects the local state home, and `REPOPROBE_LAZYMSBUILD`
selects the `lazymsbuild` executable.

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

## Development

```console
cargo fmt --check
cargo clippy --all-targets -- -D warnings
cargo test
```

`tests/fixtures/messy/gen.py` generates the synthetic multi-repository fixture used by the
integration tests.

