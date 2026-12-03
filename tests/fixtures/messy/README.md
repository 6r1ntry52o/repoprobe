# Messy synthetic workspace

This fixture stresses repository indexing, Git discovery, mixed encodings, multi-root
VS Code workspaces, and Visual Studio/MSBuild projects. Everything is synthetic. The
`full` profile produces more than 10,000 files in `src/リポB` and more than 12,000
files overall.

Python 3.10 or newer and Git are required. The scripts use only the standard library.

## Generate

```console
python -I tests/fixtures/messy/gen.py --out C:\temp\messy-s --scale small --seed 1
python -I tests/fixtures/messy/gen.py --out C:\temp\messy-f --scale full --seed 1
```

Generation is deterministic for a given seed and scale. It uses
`random.Random(seed)`, `uuid.uuid5`, explicit byte encodings, and fixed Git commit
identity and dates. CRLF is the default; selected traps use LF, mixed line endings,
UTF-16, ISO-2022-JP, or binary bytes.

A non-empty output is refused with exit code 2. To recreate an existing fixture,
pass `--force`; this is allowed only when `.repoindex-fixture` contains the
`repoindex messy fixture v1` marker:

```console
python -I tests/fixtures/messy/gen.py --out C:\temp\messy-s --scale small --force
```

## What the categories exercise

| Category | Purpose |
| --- | --- |
| `cp932` | Normal Japanese Shift-JIS/CP932 input, including LF and mixed-newline variants. |
| `cp932-5c` | A CP932 second byte equal to `0x5c` at the end of a comment line. |
| `utf8-nobom-no-utf8-flag` | BOM-less UTF-8 in a project read by MSVC without `/utf-8`. |
| `utf8-nobom` | BOM-less UTF-8 in a project with `/utf-8`. |
| `utf8-bom` | UTF-8 with BOM. |
| `cp932-in-utf8-project` | CP932 placed in a project forced to read UTF-8. |
| `ambiguous-utf8-cp932` | Bytes strictly readable as both UTF-8 and CP932, using low Unicode. |
| `eucjp-ambiguous` | EUC-JP bytes that are also strictly readable as CP932. |
| `eucjp-certain` | EUC-JP bytes rejected by CP932. |
| `cp932-hankaku` | Single-byte half-width kana. |
| `mixed` | CP932 and UTF-8 alternating by line. |
| `broken` | Bytes invalid in both UTF-8 and CP932. |
| `utf16le-bom` | Visual Studio resource files with BOM. |
| `utf16le-nobom` | UTF-16LE resource files without BOM. |
| `iso2022jp` | Valid ISO-2022-JP documentation. |
| `iso2022jp-broken` | An ISO-2022-JP stream with an invalid/unclosed sequence. |
| `binary`, `binary-cpp-ext` | NUL-containing data, including a C++ header extension. |

The workspace also includes tracked, ignored, and untracked files; missing generated
and imported files; disabled preprocessor branches; excluded build items; missing
external includes; a Makefile project; CLR; IDL; solution configuration traps; long
paths/names; duplicate repository names; and JSONC comments and trailing commas.

## Verify

```console
python -I tests/fixtures/messy/check.py C:\temp\messy-s
python -I tests/fixtures/messy/check.py C:\temp\messy-s --same-as C:\temp\messy-s2
```

The first form independently checks strict decoding, BOMs, newline forms, encoding
trap structure, counts, Git tracking, JSONC workspaces, and MSBuild items. Errors are
reported one per line and return exit code 1. The second compares every file outside
`.git` byte-for-byte; the single absolute wiki workspace path is normalized because
it necessarily names the output root.

`expected.json` is UTF-8 JSON containing `fixture_version`, scale/seed, file totals,
workspace descriptions, and one record per repository. Each repository record
contains its units/configurations, derived category counts, notable `files`, `expect`
cases, and `answer_limits`. Paths inside the manifest are relative to the repository
and use `/`. Bulk `cp932`, `utf8-nobom`, `utf8-bom`, and
`utf8-nobom-no-utf8-flag` entries are represented by category counts rather than
duplicated per-file records.
