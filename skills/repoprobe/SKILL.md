---
name: repoprobe
description: Analyse C and C++ in Visual Studio solutions (.sln/.slnx) with clangd through repoprobe — any repository and build pattern (configuration|platform) of the registered VS Code workspaces, with a line that says what an answer may miss. Use it for definitions, references, callers, class hierarchies and searches in such code, to make a workspace analysable, and when repoprobe reports gaps.
---

# repoprobe

The repoprobe MCP server (tools `status`, `check`, `fix`, `prepare`, `find_symbol`,
`definition`, `references`, `call_hierarchy`, `type_hierarchy`, `outline`, `read_lines`,
`search`, `diagnose`, `build`, `mirror_files`, `mirror_readings`, `set_reading`, `mirror_extra`,
`switch`) answers with its own
clangd per pattern. Without the server, the same work is `repoprobe <command> --json`.

## Rules

- Always name the repository (path or folder name, or a file's path) and, when it matters, the
  `unit` (.sln) and `profile` (e.g. `Debug|x64`). The current folder means nothing to it.
- Every answer starts with a gap line. Say "none" / "not found" only after `gaps 0` and an empty
  `search`. Otherwise say what may be missing.
- `incomplete` means the index is still being made: ask again with a larger `wait_seconds`, or
  pass `partial: true` and say the answer is partial.
- `references` already adds the text search's other matches with a reason, and calls through base
  classes for a virtual function. Report those lines too.
- Never call `switch` unless the person asked to change their editor's pattern.
- Files may be CP932/EUC-JP: read them with `read_lines` or `search`, not other file tools.

## Steps

1. `status`. Not analysable (no database or index, clangd reads another database) → `prepare`
   with the `.code-workspace` (it may say "still running": call it again). A repository marked
   "previous result" is shown as it was (a job of it runs, or it is read again in the
   background): call `status` again later before trusting its numbers.
2. Gaps → `fix`. For what it leaves: `who: ai` is yours (`build`, `prepare`, or for a file's
   encoding: `mirror_readings` to compare, then `set_reading` with a reason — `reading: estimate`
   accepts estimates that read right); `who: human` goes to the person, one line each with its
   `how`. `mirror_files` lists the mirror's files by kind with who resolves each; `fix` already
   adds a used file git does not list to mixenc's extra table (`mirror_extra` does it by hand).
3. Then ask: `find_symbol` / `definition` / `references` / `call_hierarchy` / `type_hierarchy`
   with `symbol` (and `path` + `line` where the name is written, to pick one).
