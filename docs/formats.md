# repoprobe file formats

All files are UTF-8 without a BOM and are written as pretty JSON followed by a newline.
Updates use a temporary file in the destination directory followed by atomic replacement.
Paths are absolute except where a field explicitly says otherwise. On Windows, path fields
use backslashes. Timestamps are RFC 3339 and retain the local offset.

Every persisted and public format has `format_version: 1`. Readers must reject an
unsupported version rather than guessing. New optional fields may be added to version 1;
unknown fields must be ignored. Existing field meanings and JSON types change only in a new
format version.

## Root and layout

`REPOPROBE_HOME` is the home directory, or `%LOCALAPPDATA%\repoprobe` on Windows. If
`REPOPROBE_HOME/root.json` exists, it contains:

```json
{"format_version":1,"root":"D:\\repoprobe"}
```

The configured root contains:

```text
settings/
  settings.json
  workspaces.json
  <ID>.json
  <ID>.mixenc.json
run/
repos/
  <ID>/
    repo.json
    manifest.json
    cache/
```

`settings.json` is
`{ "format_version": 1, "sdk_roots": [], "toolchain_roots": [], "clangd": null }`.
`clangd` is optional; when present it is the first clangd lookup candidate.
The root lists are absolute paths used for outside-file classification.

`workspaces.json` is:

```json
{
  "format_version": 1,
  "workspaces": [
    {"file":"C:\\src\\app.code-workspace","added_at":"2026-12-04T12:00:00.000+09:00"}
  ]
}
```

`repo.json` contains `format_version`, `id`, and absolute source `path`.

Repository IDs are the first 12 Unicode characters of the source folder name, with
Windows-invalid filename characters replaced by `_`, followed by `-` and six lowercase
hexadecimal SHA-256 digits. The hash input is the absolute path with backslashes, no
trailing separator, no `\\?\` prefix, and lower case on Windows.

`settings/<ID>.json` is:

```json
{
  "format_version": 1,
  "id": "リポA-3f9c2a",
  "path": "C:\\src\\リポA",
  "skip_folders": ["third_party/**"],
  "units": {"samples/Demo.sln":{"policy":"hidden","reason":"rarely used"}},
  "patterns": {"YY.sln|Release|x64":{"policy":"excluded","reason":"x86 only"}},
  "seen": ["XX.sln|Debug|x64"]
}
```

`policy` is `target`, `excluded`, or `hidden`. A pattern entry overrides its unit entry.
Skip globs are repository-relative and use forward slashes. `seen` contains
`<unit>|<profile>` keys; first registration records every discovered key.

## `status --json`

The top-level value is:

```json
{
  "format_version": 1,
  "root": "D:\\repoprobe",
  "generated_at": "2026-12-04T12:00:00.000+09:00",
  "parts": {
    "lazymsbuild": {"path":"C:\\tools\\lazymsbuild.exe","version":"lazymsbuild 1.0"},
    "clangd": {"path":"C:\\tools\\clangd.exe","version":"clangd version 23.1","found_by":"environment"}
  },
  "workspaces": [],
  "repos": [],
  "orphans": [],
  "jobs": []
}
```

A workspace has `file`, basename-derived `name`, `notes`, and `folders`. Each folder has
`name`, absolute `path`, and `repo` (the repository ID, or `null`). Notes currently report
`clangd.arguments` values containing `--compile-commands-dir`, which would incorrectly
give every folder in a multi-root window one database.

A repository appears once, even if referenced by several workspaces:

| Field | Meaning |
| --- | --- |
| `id`, `path` | Stored repository identity and absolute source path |
| `kind` | `repo`, `folder`, or `missing` |
| `error` | `null`, or a path/discovery problem as data |
| `files` | `all`, `cpp`, `other_text`, `binary`, `ignored`, and `in_skipped_folders` counts |
| `analysed_translation_units` | Union of translation units in target-pattern databases |
| `cpp_sources_not_in_any_target_database` | C/C++ source files outside skip globs absent from that union |
| `analysed_files` | Unique files in target-pattern index/include closures that are inside this repository |
| `hidden_or_excluded_only` | Files present only through hidden or excluded pattern project membership |
| `unassigned` | `{total, not_in_any_project, excluded_everywhere, complete}` for C/C++ repository files outside skip globs |
| `skipped_units` | Unit `{path, reason}` pairs omitted by skip globs |
| `units` | Non-skipped `.sln` and `.slnx` ledgers |
| `clangd` | Result of checking one existing translation unit with the editor's clangd launch configuration |
| `read_at` | When the repository was read (the time of the result shown) |
| `previous` | Absent when the repository was read for this status; otherwise `{reason, read_at}`: the status shows the previous result. `reason` is `job` (a job of the repository is queued or running: its files change until it ends; the editor's pattern is still current) or `reading` (it was not read within the wait and is read again in the background; `read_at` is `null` and `units` empty when it was never read) |

A status waits at most `--wait-seconds` (default 20, or `REPOPROBE_STATUS_WAIT`; `0` = as long as
it takes, which `--refresh` also implies) for repositories that must be read again, each in its
own thread; the next status after the background read has the new result. While a repository is
read, `repos\<ID>\cache\refresh.lock` keeps a second reader out. `REPOPROBE_TRACE=1` writes how
long each step took to stderr.

`files.all` counts Git-tracked and untracked non-ignored files. Git-ignored files are
reported separately by `files.ignored` and are excluded from the class counts, unit
discovery, and missing-target-source count.

Each unit has repository-relative `path`, `kind` (`sln` or `slnx`), effective `policy`,
optional `reason`, `new`, and `patterns`.

Each pattern has:

- `configuration`, `platform`, and combined `profile` (`Configuration|Platform`).
- Effective `policy`, optional `reason`, `new`, and editor/current `active`.
- `db`: `null`, or `{at, entries, coverage:[covered,total], stale_projects, path}`.
- `files`: `null` without a database, otherwise `{translation_units, outside_repo, read}`.
  `read` is the number of reachable headers while an index is present, and `null`
  otherwise. `outside_repo` contains `registered`, `toolchain`, `sdk`,
  and `other`, each with `translation_units`, `include_folders`, up to 20 distinct `folders`,
  and `repo_ids` for registered-folder paths when applicable.
- `index`: `null` without shards, otherwise
  `{state, files, at, by_repoprobe, analysed, inside, registered, other,
  translation_units, headers, matched, stale, unindexed, too_long, had_errors,
  digest_mode, version, unreadable_shards, error}`. `state`
  is `ready` only when the repoprobe marker describes the current database modification
  time; it is `stale` when that time differs. Without a marker, clangd's newest shard
  time is compared with the database time for compatibility with editor-built indexes.
  `by_repoprobe` is true when the marker is present. `files` and `at` describe the
  shards. `analysed` is the reachable translation units and headers, split by
  `inside`, `registered`, and `other` locations; toolchain and SDK headers are
  excluded. `translation_units` and `headers` split the reachable set. `matched`,
  `stale`, `unindexed`, and `too_long` classify each reachable path. `too_long`
  means the original filename alone is at least 235 UTF-16 code units, which makes
  a clangd shard filename unsavable. `had_errors` counts translation-unit source
  records carrying the `HadErrors` flag. `digest_mode` is `xxh3` for trusted format
  version 20 and `mtime` otherwise. `version` is the most common shard version.
  Toolchain includes clang's own resource headers (`<install>\lib\clang\<version>\include`),
  which clangd adds wherever it is installed. A shard that cannot be read is skipped and
  counted in `unreadable_shards` (its file is then unindexed); a file that cannot be read
  now is stale with reason `unreadable`. `error` is set, and the index fields stay zero,
  when the shards could not be analysed at all.
- `build`: the last completed build for this unit/profile, or `null`. Its shape is
  `{state, at, errors, warnings, error, log, job_log, job, binlog}`. `state` is
  `succeeded` or `failed`; the other fields identify the completion time, diagnostics,
  result and worker logs, job ID, and optional `.binlog` path. A cancelled build does not
  replace the previous record.
- `gaps` is `null` for excluded and hidden patterns. Target patterns with no
  database or with a database containing zero entries use
  `{"checked":["db"],"total":1,"kinds":{"db_missing":1}}`; the zero-entry database
  is still reported in `db` with its timestamp and `entries:0`. Patterns with
  database entries include `mirror` in `checked`, including repositories where a
  mirror is not needed. A database without an index otherwise uses
  `checked:["db","files","read"]`; with an index, `index` is added. `total` is the
  sum of `kinds`.
  `unchecked_kinds` contains `db_build_drift` until a repoprobe build has retained
  lazymsbuild's logger events and profile metadata for comparison, plus `parse_errors`
  when no index exists.
  Every count is a number of items in that kind, not a percentage or byte count.
  When shards exist but cannot be analysed, `kinds` is `{"index_unreadable":1}`.
  The layers are `mirror`, `db`, `files`, `index`, `read`, and `clangd`; a pattern is
  complete only when every layer is in `checked`, no kind remains unchecked, and
  `total` is 0.

The short-check gap kinds are:

| Kind | Layer / unit | Meaning and action |
| --- | --- | --- |
| `mirror_missing` | mirror / file | the mirror is absent/unmirrored or mixenc does not list a file it should mirror (`not_listed`); synchronize it or resolve the listed problem |
| `mirror_stale` | mirror / file | the file was added since sync (`not_in_sync`), or its mirror is missing/older than the source |
| `reading_estimated` | mirror / file | mixenc has a mirrored `ambiguous-*` judgement and `read_as` is null or unchanged from `judged` |
| `build_reading_mismatch` | mirror / file | MSVC and clangd would read the source as different encodings |
| `db_build_drift` | DB / file | a C/C++ source seen in lazymsbuild's latest retained build event was not recorded in the profile DB as a build entry; repeat the build with its logger |
| `db_stale` | DB / project | lazymsbuild reports a stale project; refresh the database or project |
| `coverage_short` | DB / file | lazymsbuild lists a file missing from DB coverage; include it in a build |
| `unbuildable_project` | DB / project | a `builds:true` project has `Makefile` configuration type; provide compilable commands |
| `missing_generated` | DB / unique name | a missing DB translation unit or generated include/import; run its generation step |
| `index_stale` | index / file | an indexed file differs from disk (`changed`), cannot be read (`unreadable`), or is gone (`missing`, also a database translation unit the index held); reindex it, or remake the database when a translation unit is gone |
| `unindexed` | index / file | a reachable existing file has no shard; index it |
| `index_unsavable` | index / file | clangd cannot save the long shard filename; shorten or rename it |
| `index_old_database` | index / pattern | the index predates the current database; reindex |
| `outside_workspace` | files / file | analysed `other` file is outside repos/toolchain/SDK; register or inspect it |
| `include_not_found` | read / unique name+reason | a non-generated include is absent (`not_found`), unreadable (`unreadable`), or not UTF-8 (`not_utf8`); add/fix access or encoding |
| `clang_unreadable` | read / file | `/clr` syntax or an `#import` file cannot be completely read by clang; use a compatible translation unit |
| `parse_errors` | read / translation unit | indexed `HadErrors` remains after subtracting missing files, unresolved includes, and clang-unreadable closures |
| `clangd_wrong_database` | clangd / pattern | the editor clangd loaded another database, no database, or did not use the mixenc entry for a mirrored repository |

`repo.unassigned` counts non-ignored Git-tracked and untracked files outside skip globs
that are absent from all project `sources`/`headers`/`excluded`, all database translation
units, and all scanned/indexed analysed files. `not_in_any_project` is completely absent;
`excluded_everywhere` appears only in `excluded`. `complete` is false when any build
unit's `check --all-profiles --json` could not be read.
`repo.mirror` has the following shape:

```json
{"needed":true,"config":"D:\\state\\settings\\sample.mixenc.json","synced_at":"2026-12-06T10:00:00.000+09:00","files":12,"mirrored":10,"binary":0,"undecided":1,"skipped":0,"failed":1,"estimated":1,"stale":2,"not_listed":1,"non_utf8":3}
```

`repo.clangd` has `state` (`correct`, `entry`, `wrong`, `unknown`, or `none`),
optional `reason`, the selected `workspace`, checked `file`, `expected` and `loaded`
database paths, the `clangd` executable and effective `arguments`, parsed
`config_errors` (`file`, `line`, `column`, `message`), and `checked_at`. `entry`
means mixenc's editor entry launched clangd against a mirrored file; `correct`
means a normal repository file loaded the active pattern's database. `wrong` has
`other_database`, `no_database`, `not_entry`, or `no_mirror` as its reason.
`none` is used when no active target pattern has an existing in-repository
translation unit. Launch, discovery, and timeout failures are `unknown` with a
reason.

`needed` is true when a non-ignored repository C/C++ file or a target pattern's
analysed file (including outside files, excluding Visual Studio and Windows Kits)
is UTF-16 or otherwise not readable as UTF-8. File counts describe the complete
mixenc `files --all` result, not only the current pattern. `non_utf8` is the number
of source files that made the mirror necessary. `binary` counts files whose
`judged` is `binary`; these files are excluded from `undecided`, `skipped`, and
`failed`. A repository with `needed:false` reports zero mirror counts.

`synced_at` is the modification time of the repository mirror's
`.mixenc/index.json`. An ambiguous mirrored judgement is `estimated` while
`read_as` is null or equal to `judged`; a different human decision is not
estimated.

Before any synchronization (no mirror settings, or mixenc lists no file yet), only
the required files that are UTF-16 or `other` are `mirror_missing`, with
`no_mirror`; such a file is not also a build/reading mismatch.

After a synchronization, for a required file absent from mixenc's `files` list,
containment uses the repository path and every mixenc `roots` entry, with
path-component boundaries:

- Inside the repository or a root: a modification time newer than `index.json`
  is `mirror_stale` with `not_in_sync`; otherwise it is `mirror_missing` with
  `not_listed`.
- Outside all roots: UTF-16 or `other` is `mirror_missing` with `not_listed`.
  ASCII and UTF-8 do not require a mirror.

Summary `stale` contains stale listed mirrors plus in-repository C/C++ files
that are not listed and are newer than the index. `not_listed` counts
in-repository C/C++ files absent from the list that are not newer than the
index. Build/reading comparison remains active for a file that has no mirror
gap; in that case clangd reads the original file as UTF-8.

For clangd comparison, the effective mixenc name is `read_as` when present,
otherwise `judged`. Reading names `ascii`, `utf8`, and `utf8-bom` normalize to
`utf8`; names beginning with `utf16` (`utf16le`, `utf16le-nobom`, and UTF-16 BE
variants) normalize to `utf16`. Other names are unchanged. `mixed`, `euc-jp` and
`iso-2022-jp` always report a reading mismatch (MSVC cannot read them so); files
judged `broken` and estimated readings are not compared.

An orphan has `id`, optional `path`, `reason`, and recursive `size` in bytes. Orphans are
`repos/<ID>` directories with no settings, a missing settings source path, or no containing
registered workspace. `settings/<ID>.json` is never deleted by orphan cleanup.

`repos/<ID>/manifest.json` is exactly that repository's object from the `repos` array.
`repos/<ID>/builds.json` stores the latest succeeded or failed build for each
`<unit>|<profile>`:

```json
{"format_version":1,"builds":{"<unit>|<profile>":{"state":"succeeded","at":"<RFC3339>","errors":0,"warnings":0,"error":null,"log":"<result log or job log>","job_log":"<job log>","job":"<job ID>","binlog":null}}}
```

Files under `repos/<ID>/cache/` are private caches and have no cross-version compatibility
guarantee. Stage 3a uses `index-shards-<hash of the index folder>.json` (one per
index folder, since the patterns of a repository share `cache/`), keyed by shard path,
size, and modification time, and `index-digests.json`, keyed by source path, size, and
modification time. Cached shard reads retain the own source path, flags, digest,
direct includes, format version, and shard time. Cached digest reads retain the
XXH3-64 value; unchanged data is not read again. Stage 3b adds
`lazymsbuild-check.json`, keyed by project/DB metadata, and
`include-directives.json`, keyed by each file's path, length, and modification time.
Stage 3c-1 adds `encodings.json`, keyed by the complete file's path, size, and
modification time, and `mixenc-files.json`, keyed by the mixenc config and the
size/modification time of files under the mirror's `.mixenc` state directory.
`clangd-database.json` stores the last `repo.clangd` result. Its key includes the
clangd executable and editor arguments; workspace and VS Code user settings
timestamps; clangd user/`LAZYMSBUILD_CLANGD_CONFIG` files; original and mirror
`.clangd` files; expected database and checked source file metadata; and mirror
state `repo.json`. An unchanged key reuses the result without launching clangd.
The include cache performs only `stat` calls for unchanged files. Recursive include
scanning is limited to depth 16 and reuses resolution and closure results across
translation units and patterns. `short-check.json` stores the repository-level
short-check result and detailed per-pattern results. Its private key includes the
lazymsbuild check key, database and index summaries, repository file metadata, and
the metadata of include folders and previously scanned outside files. Writes use
temporary-file replacement. Because lazymsbuild currently remembers an explicitly
selected solution even for read-only commands, repoprobe records the editor's
solution before `status` checks each solution and restores it afterwards.

## `check --json`

`repoprobe check <repo> <unit> <profile> [--json]` uses the same target resolution
as build and switch operations. JSON has:

```json
{
  "repo":"sample-1a2b3c",
  "unit":"Demo.sln",
  "profile":"Debug|x64",
  "gaps":{
    "checked":["db","index"],
    "total":23,
    "kinds":{
      "index_stale":15,
      "unindexed":7,
      "index_unsavable":1,
      "index_old_database":0
    }
  },
  "files":{
    "index_stale":[{"path":"C:\\src\\header.h","reason":"changed"}],
    "unindexed":[],
    "index_unsavable":[],
    "db_stale":[{"name":"A","path":"C:\\src\\A.vcxproj","reason":"changed"}],
    "coverage_short":[],
    "unbuildable_project":[],
    "missing_generated":[{"name":"proxy_h.h","reason":"include","from":["C:\\src\\main.cpp"]}],
    "include_not_found":[{"name":"missing.h","reason":"not_found","from":["C:\\src\\main.cpp"]}],
    "outside_workspace":[],
    "clang_unreadable":[{"path":"C:\\src\\main.cpp","reason":"import"}],
    "parse_errors":[]
    ,"mirror_missing":[{"path":"C:\\src\\legacy.cpp","reason":"no_mirror"}]
    ,"mirror_stale":[{"path":"C:\\src\\new.cpp","reason":"not_in_sync"}]
    ,"reading_estimated":[{"path":"C:\\src\\unknown.cpp","reason":"ambiguous-utf8-cp932"}]
    ,"build_reading_mismatch":[{"path":"C:\\src\\utf8.cpp","reason":"reading_mismatch","msvc":"cp932","clangd":"utf8","translation_unit":"C:\\src\\utf8.cpp"}]
  }
}
```

`index_stale` reason is `changed`, `missing`, or `unreadable`. Paths are sorted. The command
works when the index is absent, returning that pattern's database-only gaps and
empty `files`. Text output prints each gap kind and count, followed by at most 20
paths for kinds that have file details.

`repoprobe check <repo> [--json]` returns repository unassignment with
`not_in_any_project:[path]`, `excluded_everywhere:[path]`, `total`, and `complete`,
plus each pattern's `unit`, `profile`, and gap `total`. This form performs the same
cached short checks and does not run clangd.

## `prepare --json`

`repoprobe prepare` (see [`ai-agent.md`](ai-agent.md)) prints one object:

```json
{
  "ready": true,
  "dry_run": false,
  "workspace": "C:\src\ws\app.code-workspace",
  "tools": {
    "repoprobe": "C:\Users\me\.vscode\extensions\6r1ntry52o.repoprobe-0.2.0\bin\repoprobe.exe",
    "lazymsbuild": "lazymsbuild 0.1.2 (C:\...\bin\lazymsbuild.exe)",
    "mixenc": "mixenc 0.1.0 (C:\...\bin\mixenc.exe)",
    "clangd": {"path": "C:\...\clangd.exe", "version": "clangd version 23.1.0", "found_by": "environment"}
  },
  "repos": [
    {
      "id": "リポB-f970c9",
      "name": "リポB",
      "path": "C:\src\リポB",
      "unit": "B本体.sln",
      "profile": "Debug|x64",
      "chosen": "default",
      "other_patterns": ["B本体.sln Release|x64"],
      "steps": [
        {"step": "database", "state": "succeeded", "seconds": 8.9, "detail": "entries 6437, errors 0"},
        {"step": "switch", "state": "succeeded", "seconds": 0.2, "detail": "switched B本体.sln to Debug|x64"},
        {"step": "mirror", "state": "succeeded", "seconds": 7.2, "detail": "files 11613, mirrored 11549, failed 0, undecided 64"},
        {"step": "index", "state": "succeeded", "seconds": 23.4, "detail": "files 6440"}
      ],
      "db_entries": 6437,
      "coverage": [6436, 6436],
      "index": "ready",
      "index_files": 6440,
      "mirror": {"needed": true, "synced_at": "2026-12-06T20:11:04.258+09:00", "files": 11613, "mirrored": 11549, "failed": 0, "undecided": 23, "estimated": 20, "stale": 0},
      "clangd": "entry",
      "clangd_reason": null,
      "gaps_total": 2,
      "gaps": {"include_not_found": 2},
      "unchecked": [],
      "ready": true,
      "complete": false,
      "next": ["include_not_found 2: includes not found: an SDK or generated header may be missing"]
    }
  ],
  "skipped": [{"name": "ノウハウWiki", "path": "C:\src\wiki", "reason": "no .sln or .slnx (nothing to build or analyse with clangd)"}],
  "settings": [
    {
      "file": "C:\src\ws\app.code-workspace",
      "backup": "C:\Users\me\AppData\Local\repoprobe\backups\20261206-201140\app.code-workspace",
      "changes": ["removed \"--compile-commands-dir=${workspaceFolder:リポA}\" from clangd.arguments"]
    }
  ],
  "restart_clangd": true,
  "next": ["restart clangd so it reads the new settings (VS Code: \"clangd: Restart language server\" or reload the window)"]
}
```

`chosen` is `argument` (`--unit`/`--profile`), `active` (the pattern the editor reads), or
`default`. `steps` lists only what ran, in order; `state` is a job state, or `skipped` with a
`detail`. Step names are `database`, `build`, `switch`, `mirror`, `index`, and, for
`--all-patterns`, `database <unit> <profile>`; `prepare` is a repository that failed before its
first step. `coverage`, `index`, `index_files`, `mirror`, `clangd` and `clangd_reason` are those
of `status --json` after the run (`null` when absent). `gaps` holds the pattern's non-zero gap
kinds from `check --json`, and `unchecked` its `unchecked_kinds`. `ready` and `complete` are
defined in [`ai-agent.md`](ai-agent.md#prepare). `next` items are sentences for a person or an
agent. `settings` lists only files that changed; `backup` is `null` for a file that did not
exist. With `--dry-run`, `steps` and `settings` are empty and nothing is registered or run.

## `fix --json`

```json
{"trigger":"manual","at":"2026-12-07T07:27:05.416+09:00","dry_run":false,
 "fixed":1,"remaining":1,"ai":1,"human":0,
 "repos":[{"id":"common-30bf6e","path":"D:\\src\\common",
   "patterns":[{"unit":"common.slnx","profile":"Debug|x64","active":true,
     "before":{"index_stale":1,"clangd_wrong_database":1},"after":{"clangd_wrong_database":1},
     "steps":[{"step":"index","state":"succeeded","seconds":4.1,"detail":"files 9"}],
     "fixed":1,
     "left":[{"kind":"clangd_wrong_database","count":1,"who":"ai","how":"run repoprobe prepare: ..."}],
     "unchecked":["db_build_drift"]}]}],
 "next":[]}
```

`before` and `after` hold the kinds with gaps (none: left out). A step's `state` is a job state,
`planned` (`--dry-run`) or `skipped` (the same remedy already ran against the same check result,
kept per pattern in `repos/<id>/cache/last-fix.json`). A repository that cannot be fixed has
`skipped` with the reason and no patterns. `--detach` returns at once and writes the report as
text to `logs/fix-<id>.log` (`fix-all.log` without `--repo`). Exit code 3 when something is left
(manual runs only).

## Operations and jobs

`switch`, `db`, `build`, `index`, and `mirror` resolve the repository as `set` does
(ID, absolute path, or unambiguous source-folder name). Unit paths are
repository-relative and accept backslashes; profiles are `Configuration|Platform`.

`repoprobe mirror <repo> [--rebuild] [--wait] [--json]` creates
`settings/<ID>.mixenc.json` only when it is absent, then queues one repository-wide
worker whose `unit` and `profile` are empty strings. The config preserves mixenc's
native shape and is never overwritten:

```json
{"format_version":1,"mirror":"D:\\state\\repos\\sample\\mirror","repos":[{"path":"C:\\src\\sample"}]}
```

The worker runs `mixenc register <config>`, then
`mixenc --config <config> --json sync` (optionally with `--rebuild`) with
`MIXENC_LAZYMSBUILD` set to repoprobe's selected lazymsbuild executable. Sync exit
0 and 1 are successful jobs; 2 or startup errors fail. The result includes
`exit_code`, `files`, `mirrored`, `failed`, `undecided`, `skipped`, `written`,
`removed`, and `repaired`; raw output is appended to the job log.

`repoprobe switch <repo> <unit> <profile> [--prepare] [--json]` returns:

```json
{
  "repo":"sample-1a2b3c",
  "unit":"Demo.sln",
  "profile":"Debug|x64",
  "database":true,
  "published":true,
  "clangd_config":"C:\\repoprobe\\clangd.json",
  "restart_clangd":true,
  "jobs":[],
  "message":"switched Demo.sln to Debug|x64"
}
```

The database/publication/config fields and message are normalized from lazymsbuild's
switch JSON. `database` and `published` indicate the selected profile's database state.
If lazymsbuild exits 1 after switching because a foreign `compile_commands.json` prevents
publication, repoprobe prints this result (including with `--json`) with `published: false`.
For a `per-configuration` index, a non-null `clangd_config`, and no `clangd_config_error`,
the switch is successful because clangd reads the profile-folder database; repoprobe exits
0, explains that clangd is unaffected and that `lazymsbuild switch --force` overwrites the
foreign file, and still processes `--prepare`. Shared-index refusal or any
`clangd_config_error` exits 1. A `clangd_config_error` is appended to `message`.
`--prepare` queues a database job first when needed, then an index job when the index is
missing or stale. Queuing does not delay the switch result.

Warm `db`, `build`, `index`, and `switch` operations resolve units and profiles from the
cached lazymsbuild status. They check `compile_commands.json` directly in the cached
profile `folder`; only a cache miss refreshes `status --all-solutions`.

`repoprobe db|build|index <repo> <unit> <profile> [--rebuild] [--wait] [--json]`
queues one job. `--rebuild` applies only to `build`. Without `--wait`, the JSON form is a
queued job and the text form is its ID; the worker has already been detached before the
command returns. An identical queued job is returned without creating a second file.
An index can also be queued while a database job for the same repository, unit, and
profile is queued or running. The worker fails when the database is still absent at
execution time. `--wait` prints progress changes (message or percentage) to stderr at no
more than twice per second and uses exit 0 on success, 1 on failure, and 130 on
cancellation.

Jobs are stored in `run/jobs/<id>.json`, with `run/jobs/<id>.log` for child and worker
output. The id begins with local `YYYYMMDD-HHMMSS-` and is ordered chronologically. Updates
are atomic. A job has this public shape:

```json
{
  "format_version":1,
  "id":"20261205-221530-a1b2",
  "kind":"build",
  "repo":"sample-1a2b3c",
  "repo_path":"C:\\src\\sample",
  "unit":"Demo.sln",
  "profile":"Release|x64",
  "rebuild":false,
  "state":"running",
  "created_at":"2026-12-05T22:15:30.000+09:00",
  "started_at":"2026-12-05T22:15:30.100+09:00",
  "finished_at":null,
  "worker_pid":1234,
  "progress":{"percentage":null,"done":null,"total":null,"message":"building"},
  "result":null,
  "error":null,
  "log":"D:\\repoprobe\\run\\jobs\\20261205-221530-a1b2.log",
  "live_log":"C:\\Users\\me\\AppData\\Local\\lazymsbuild\\sample-1a2b3c4d\\logs\\20261205-221530.log"
}
```

`live_log` (0.3.4) is the log a database or build job's lazymsbuild writes as the run goes
(the job's own `log` gets lazymsbuild's output only when it ends). It is absent until the run
has started writing (repoprobe looks for it four times a second until then), and for index and
mirror jobs (an index job's own `log` gets clangd's lines as they come). The VS Code screen
follows it, or the job's own `log`, in a terminal.

Terminal states are `succeeded`, `failed`, and `cancelled`. Database/build results contain
`state`, `exit_code`, `errors`, `warnings`, optional `entries`, up to five `notes`,
lazymsbuild's `log`, and `published`/`publish_error` when supplied by lazymsbuild. Index
results contain `files`, `seconds`, and `clangd` (`path` and `version`). Private `.lock`,
`.worker`, and `.cancel` files coordinate process hand-over and cancellation and are not
part of the public job JSON. For database/build jobs, the lazymsbuild JSON `state` decides
success: `succeeded` remains a successful job even with a non-zero process exit, while a
publish error is only a result warning. A non-success state fails even when the process
exits zero. Missing or unreadable JSON with a non-zero exit also fails. Failed jobs retain
their `result`; `error` is the one-line failure summary.

A successful repoprobe index also writes
`<database folder>\.cache\clangd\repoprobe-index.json`:

```json
{
  "format_version":1,
  "database_modified_ns":1770000000000000000,
  "finished_at":"2026-12-05T22:15:30.000+09:00",
  "files":12,
  "clangd":{"path":"C:\\tools\\clangd.exe","version":"clangd version 23.1"}
}
```

`database_modified_ns` is the modification time of `compile_commands.json` when the
index job starts. The marker is intentionally next to the shared clangd index because
clangd may retain unchanged shards across a database sync.
An unsupported marker format is ignored with a warning on stderr; it does not prevent
`status` from reporting the rest of the repository. `repos/<ID>/cache/indexes.json`
caches shard count and newest-shard data by the index-folder, marker, and database
modification times, so unchanged status calls do not rescan every shard.

`repoprobe jobs [--all] [--json]` reads only `run/jobs`. It returns queued/running jobs and
jobs finished in the last 10 minutes. `--all` returns every retained job. The text form is
one tab-separated line per job. `status --json` includes the default jobs-array result.
`repoprobe cancel <id>|--all [--json]` cancels queued/running work; cancellation of a
terminal job is a successful no-op.

Workers impose FIFO within each repository and may run for different repositories in
parallel. Finished jobs and their logs are retained for seven days. A running job whose
recorded worker PID and process start time no longer match a live process is changed to
failed with `the worker stopped` during listing or by another worker waiting for that
repository. The same check applies after a queued worker has written its marker. A queued
job with no worker marker for 30 seconds is failed with `the worker did not start`.
