---
name: repoprobe
description: Analyse C and C++ in Visual Studio solutions (.sln/.slnx) with clangd through repoprobe — every repository and build pattern (configuration|platform) of a VS Code workspace, with a line that says whether the answer is complete. Use it before trusting clangd's answers (references, definitions, call hierarchy) in such a repository, when asked to make a workspace analysable, or when repoprobe reports gaps.
---

# repoprobe

repoprobe keeps, for every repository of a VS Code workspace, a compilation database and a
clangd index per build pattern, a UTF-8 mirror where files are not UTF-8 (mixenc), and the
clangd settings that read them. It tells you what the answer may miss ("gaps").

## Rules

- Name the repository (a path or folder name) and, when it matters, the pattern
  (`UNIT` and `CONFIGURATION|PLATFORM`). Never assume the current folder is the repository.
- Do not change the editor's pattern (`switch`) unless the person asked for it.
- Say "none" or "not found" only when the gap line says 0 gaps and the text search also finds
  nothing. Otherwise say what was not checked.
- Settings files are written only by `prepare`, which keeps a copy of each file it changes.

## Steps

1. State: `repoprobe status --json` (or the `status` tool). A pattern is complete when its
   `gaps.total` is 0 and every layer is checked.
2. Not analysable yet (no database, no index, clangd reads the wrong database):
   `repoprobe prepare --workspace FILE.code-workspace --json`. It builds only when generated
   files are missing; report `next` and the settings it changed.
3. Gaps: `repoprobe fix REPO --json` runs every automatic remedy (database, mirror, index) and
   returns what is left, each with `who` and `how`:
   - `who: ai` — do it: build (`repoprobe build REPO UNIT PROFILE --wait`), `prepare`, or decide
     a file's reading (compare the two readings, record one with a reason).
   - `who: human` — tell the person, one line each, with the `how`.
4. Details of one pattern: `repoprobe check REPO UNIT PROFILE --json` (files per kind).

Git hooks, the editors and finished builds run `fix` in the background, so usually only the
`human` items are left.
