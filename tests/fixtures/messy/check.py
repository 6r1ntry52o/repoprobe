#!/usr/bin/env python3
"""Independently check a generated repoprobe messy fixture."""

from __future__ import annotations

import argparse
import json
from pathlib import Path
import re
import subprocess
import sys
from typing import Any
import xml.etree.ElementTree as ET


MARKER = ".repoprobe-fixture"
CPP_PROJECT_GUID = "{8BC9CEB8-8B4A-11D0-8D11-00A0C91BC942}"


def error(errors: list[str], message: str) -> None:
    errors.append(message)


def outside_git_files(root: Path) -> dict[str, Path]:
    return {
        path.relative_to(root).as_posix(): path
        for path in root.rglob("*")
        if path.is_file() and ".git" not in path.parts
    }


def can_decode(data: bytes, codec: str) -> bool:
    try:
        data.decode(codec, errors="strict")
        return True
    except (UnicodeDecodeError, UnicodeError):
        return False


def decoding_facts(data: bytes) -> dict[str, bool]:
    result = {}
    for key, codec in (
        ("utf8", "utf-8"),
        ("cp932", "cp932"),
        ("euc_jp", "euc_jp"),
        ("iso2022_jp", "iso2022_jp"),
        ("utf-16-le", "utf-16-le"),
    ):
        result[key] = can_decode(data, codec)
    return result


def newline_kind(data: bytes) -> str:
    crlf = b"\r\n" in data
    lf = any(byte == 10 and (index == 0 or data[index - 1] != 13)
             for index, byte in enumerate(data))
    if crlf and lf:
        return "mixed"
    if crlf:
        return "crlf"
    if lf:
        return "lf"
    return "none"


def jsonc(text: str) -> Any:
    output: list[str] = []
    in_string = False
    escaped = False
    index = 0
    while index < len(text):
        char = text[index]
        if in_string:
            output.append(char)
            if escaped:
                escaped = False
            elif char == "\\":
                escaped = True
            elif char == '"':
                in_string = False
            index += 1
        elif char == '"':
            in_string = True
            output.append(char)
            index += 1
        elif text.startswith("//", index):
            end = text.find("\n", index + 2)
            index = len(text) if end < 0 else end
        elif text.startswith("/*", index):
            end = text.find("*/", index + 2)
            if end < 0:
                raise ValueError("unterminated block comment")
            index = end + 2
        else:
            output.append(char)
            index += 1
    cleaned = "".join(output)
    return json.loads(re.sub(r",\s*([}\]])", r"\1", cleaned))


def git(repo: Path, args: list[str], errors: list[str]) -> str:
    result = subprocess.run(
        ["git", *args], cwd=repo, stdout=subprocess.PIPE,
        stderr=subprocess.PIPE, encoding="utf-8", errors="replace",
    )
    if result.returncode:
        error(errors, f"{repo.name}: git {' '.join(args)} failed: "
              f"{result.stderr.strip()}")
        return ""
    return result.stdout


def check_category(path: str, item: dict[str, Any], data: bytes,
                   errors: list[str]) -> None:
    category = item["category"]
    facts = decoding_facts(data)
    if facts != item.get("decodes"):
        error(errors, f"{path}: strict decode table differs")
    has_81_9f = any(0x81 <= value <= 0x9f for value in data)
    if has_81_9f != bool(item.get("has_81_9f")):
        error(errors, f"{path}: 0x81-0x9f metadata differs")
    if newline_kind(data) != item.get("newline"):
        error(errors, f"{path}: newline metadata differs")
    prefix = {
        "utf8-bom": data.startswith(b"\xef\xbb\xbf"),
        "utf16le-bom": data.startswith(b"\xff\xfe"),
    }
    if category in prefix and not prefix[category]:
        error(errors, f"{path}: {category} BOM is missing")
    if category.startswith("utf8-nobom") and data.startswith(b"\xef\xbb\xbf"):
        error(errors, f"{path}: UTF-8 BOM is forbidden")
    if category == "ambiguous-utf8-cp932":
        if not facts["utf8"] or not facts["cp932"]:
            error(errors, f"{path}: ambiguous UTF-8/CP932 file is not dual-decodable")
        decoded = data.decode("utf-8")
        if any(ord(char) >= 0x800 for char in decoded if ord(char) >= 128):
            error(errors, f"{path}: ambiguous file contains U+0800 or higher")
    if category == "eucjp-ambiguous":
        if has_81_9f or not facts["euc_jp"] or not facts["cp932"]:
            error(errors, f"{path}: invalid EUC-JP ambiguous bytes")
    if category == "eucjp-certain" and (not facts["euc_jp"] or facts["cp932"]):
        error(errors, f"{path}: EUC-JP certain file is not distinguishable")
    if category in {"cp932", "cp932-5c", "cp932-in-utf8-project"}:
        if not facts["cp932"]:
            error(errors, f"{path}: CP932 strict decode failed")
        if not has_81_9f:
            error(errors, f"{path}: Japanese CP932 bytes missing")
    if category == "cp932":
        if any(line.endswith(b"\\") for line in data.splitlines()):
            error(errors, f"{path}: ordinary CP932 file has a backslash line ending")
    if category == "cp932-5c":
        lines = data.splitlines()
        matches = [
            index for index, line in enumerate(lines)
            if line.endswith(b"\x5c")
        ]
        if not matches:
            error(errors, f"{path}: cp932-5c trap line missing")
        for index in matches:
            if index + 1 >= len(lines) or b"trap5c_" not in lines[index + 1]:
                error(errors, f"{path}: cp932-5c line is not followed by a trap symbol")
            line = lines[index]
            if len(line) < 2 or not 0x81 <= line[-2] <= 0x9f:
                error(errors, f"{path}: line-final 0x5c is not a CP932 trail byte")
    if category == "broken" and (facts["utf8"] or facts["cp932"] or b"\x00" not in data):
        if b"\x00" not in data and not (b"\xfd\xfe" in data and b"\x82" in data):
            error(errors, f"{path}: broken byte sequence is missing")
    if category == "binary" and b"\x00" not in data:
        error(errors, f"{path}: binary file has no NUL")
    if category == "binary-cpp-ext" and (Path(path).suffix != ".h" or b"\x00" not in data):
        error(errors, f"{path}: binary C++-extension trap is invalid")
    if category == "mixed":
        lines = [line for line in data.splitlines() if line.startswith(b"//")]
        if len(lines) < 2:
            error(errors, f"{path}: mixed file has too few comment lines")
        else:
            kinds = [(can_decode(line, "utf-8"), can_decode(line, "cp932"))
                     for line in lines]
            if all(same for same in (kinds[0] == kind for kind in kinds[1:])):
                error(errors, f"{path}: mixed lines do not alternate encodings")
    if category == "cp932-hankaku":
        if not all(byte <= 0x7f or 0xa1 <= byte <= 0xdf for byte in data):
            error(errors, f"{path}: half-width CP932 file has unexpected multibyte data")
    if category in {"iso2022jp", "iso2022jp-broken"}:
        expected = category == "iso2022jp"
        if facts["iso2022_jp"] != expected:
            error(errors, f"{path}: ISO-2022-JP validity differs")


def check_manifest(root: Path, manifest: dict[str, Any],
                   errors: list[str]) -> None:
    if manifest.get("fixture_version") != 2:
        error(errors, "unsupported fixture_version")
    actual = outside_git_files(root)
    expected_total = manifest.get("totals", {}).get("files")
    if expected_total != len(actual) - (1 if "expected.json" in actual else 0):
        error(errors, f"total files differ: expected {expected_total}, actual "
              f"{len(actual) - (1 if 'expected.json' in actual else 0)}")
    by_repo = {}
    repo_by_path = {item["path"]: item for item in manifest.get("repos", [])}
    for repo_path, repo in repo_by_path.items():
        physical = sum(
            1 for path in (root / repo_path).rglob("*")
            if path.is_file() and ".git" not in path.parts
        )
        by_repo[repo_path] = physical
        if sum(repo.get("categories", {}).values()) != physical:
            error(errors, f"{repo_path}: category count differs from physical files")
        for item in repo.get("files", []):
            full = root / repo_path / item["path"]
            display = f"{repo_path}/{item['path']}"
            if not full.is_file():
                error(errors, f"{display}: missing")
                continue
            check_category(display, item, full.read_bytes(), errors)
    expected_by_repo = manifest.get("totals", {}).get("by_repo", {})
    if expected_by_repo != by_repo:
        error(errors, "totals.by_repo differs from physical repository counts")
    if manifest.get("scale") == "full":
        b_count = by_repo.get("src/リポB", 0)
        if b_count < 10000:
            error(errors, f"full src/リポB has only {b_count} files")
        if (expected_total or 0) < 12000:
            error(errors, f"full fixture has only {expected_total} files")


def check_git(root: Path, manifest: dict[str, Any], errors: list[str]) -> None:
    for repo_data in manifest.get("repos", []):
        repo_root = root / repo_data["path"]
        has_git = (repo_root / ".git").is_dir()
        if has_git != bool(repo_data["git"]):
            error(errors, f"{repo_data['path']}: Git presence differs")
            continue
        if not has_git:
            continue
        if git(repo_root, ["branch", "--show-current"], errors).strip() != "main":
            error(errors, f"{repo_data['path']}: branch is not main")
        author = git(repo_root, ["show", "-s", "--format=%an|%ae", "HEAD"], errors).strip()
        if author != "fixture|fixture@example.invalid":
            error(errors, f"{repo_data['path']}: fixed author missing")
        dates = git(repo_root, ["show", "-s", "--format=%aI|%cI", "HEAD"],
                    errors).strip().split("|")
        if dates != ["2026-01-01T00:00:00+09:00"] * 2:
            error(errors, f"{repo_data['path']}: fixed dates missing")
        tracked = set(filter(None, git(repo_root, ["ls-files"], errors).splitlines()))
        for item in repo_data.get("files", []):
            if bool(item["tracked"]) != (item["path"] in tracked):
                error(errors, f"{repo_data['path']}/{item['path']}: tracked state differs")
        for relative in repo_data.get("expect", {}).get("untracked", []):
            if relative in tracked or not (repo_root / relative).is_file():
                error(errors, f"{repo_data['path']}/{relative}: expected untracked file missing")
        status = git(repo_root, ["status", "--short", "--ignored"], errors)
        for relative in repo_data.get("expect", {}).get("untracked", []):
            if f"?? {relative}" not in status:
                error(errors, f"{repo_data['path']}/{relative}: not reported untracked")
        for relative in repo_data.get("expect", {}).get("gitignored_but_used", []):
            if relative not in git(repo_root, ["check-ignore", "-v", relative], errors):
                error(errors, f"{repo_data['path']}/{relative}: expected gitignored file")
            if not (repo_root / relative).is_file():
                error(errors, f"{repo_data['path']}/{relative}: gitignored file missing")


def project_items(project: Path, errors: list[str], manifest: dict[str, Any],
                  repo_root: Path) -> None:
    try:
        tree = ET.parse(project)
    except (ET.ParseError, OSError) as exc:
        error(errors, f"{project}: invalid project XML: {exc}")
        return
    expected_missing = set()
    for repo in manifest.get("repos", []):
        if (repo_root == project.parents[2] if len(project.parents) > 2 else False):
            expected_missing.update(repo.get("expect", {}).get("missing_generated", []))
    for element in tree.iter():
        tag = element.tag.rsplit("}", 1)[-1]
        include = element.attrib.get("Include")
        if tag in {"ClCompile", "ClInclude", "ResourceCompile", "Midl"} and include:
            target = project.parent / Path(include.replace("\\", "/"))
            if not target.is_file() and not (
                "Legacy_h.h" in include or "Legacy.tlb" in include or "gen/" in include
            ):
                error(errors, f"{project}: missing item {include}")
        if tag == "ProjectReference" and include:
            target = project.parent / Path(include.replace("\\", "/"))
            if not target.is_file():
                error(errors, f"{project}: missing project reference {include}")


def local_tag(element: ET.Element) -> str:
    return element.tag.rsplit("}", 1)[-1]


def condition_matches(condition: str | None, configuration: str) -> bool:
    if not condition:
        return True
    config, platform = configuration.split("|", 1)
    return (
        f"'$(Configuration)'=='{config}'" in condition
        or f"'$(Platform)'=='{platform}'" in condition
    ) if "==" in condition else True


def parse_project(project: Path, repo_root: Path, fixture_root: Path,
                  errors: list[str]) -> dict[str, Any] | None:
    try:
        tree = ET.parse(project)
    except (ET.ParseError, OSError) as exc:
        error(errors, f"{project}: invalid project XML: {exc}")
        return None
    configurations = {
        element.attrib["Include"]
        for element in tree.iter()
        if local_tag(element) == "ProjectConfiguration"
        and "Include" in element.attrib
    }
    groups = [
        element for element in tree.iter()
        if local_tag(element) == "ItemDefinitionGroup"
    ]
    unconditional_utf8 = False
    for group in groups:
        if "Condition" in group.attrib:
            continue
        for element in group.iter():
            if (
                local_tag(element) == "AdditionalOptions"
                and "/utf-8" in (element.text or "")
            ):
                unconditional_utf8 = True
    effective_utf8 = {}
    for configuration in configurations:
        enabled = False
        for group in groups:
            if not condition_matches(
                group.attrib.get("Condition"), configuration
            ):
                continue
            for element in group.iter():
                if (
                    local_tag(element) == "AdditionalOptions"
                    and "/utf-8" in (element.text or "")
                ):
                    enabled = True
        effective_utf8[configuration] = enabled
    if effective_utf8 and len(set(effective_utf8.values())) != 1:
        error(errors, f"{project}: /utf-8 differs by configuration")

    items = []
    for element in tree.iter():
        tag = local_tag(element)
        if tag not in {"ClCompile", "ClInclude"} or "Include" not in element.attrib:
            continue
        target = project.parent / Path(
            element.attrib["Include"].replace("\\", "/")
        )
        try:
            relative = target.resolve().relative_to(repo_root.resolve()).as_posix()
        except ValueError:
            try:
                relative = target.resolve().relative_to(
                    fixture_root.resolve()
                ).as_posix()
            except ValueError:
                error(errors, f"{project}: item leaves fixture root: {include}")
                continue
        built = tag == "ClInclude"
        if tag == "ClCompile":
            built = any(
                not any(
                    local_tag(child) == "ExcludedFromBuild"
                    and (child.text or "").strip().lower() == "true"
                    and condition_matches(
                        child.attrib.get("Condition"), configuration
                    )
                    for child in element
                )
                for configuration in configurations
            )
        items.append({
            "path": relative,
            "target": target,
            "kind": tag,
            "built": built,
        })
    return {
        "path": project.resolve().relative_to(repo_root.resolve()).as_posix(),
        "configurations": configurations,
        "utf8": unconditional_utf8,
        "items": items,
    }


def line_mixed_encoding(data: bytes) -> bool:
    kinds = set()
    for line in data.splitlines():
        if not line.startswith(b"//") or line in {b"//", b"// "}:
            continue
        if can_decode(line, "utf-8"):
            text = line.decode("utf-8")
            if any(ord(char) >= 0x800 for char in text):
                kinds.add("utf8")
                continue
        if can_decode(line, "cp932"):
            kinds.add("cp932")
    return kinds == {"utf8", "cp932"}


def reading_mismatch(data: bytes, utf8_project: bool) -> bool:
    facts = decoding_facts(data)
    has_bom = data.startswith(b"\xef\xbb\xbf")
    mixed = line_mixed_encoding(data)
    has_non_ascii = any(byte >= 0x80 for byte in data)
    ambiguous = False
    if facts["utf8"] and facts["cp932"]:
        text = data.decode("utf-8")
        non_ascii = [char for char in text if ord(char) >= 0x80]
        ambiguous = bool(non_ascii) and all(ord(char) < 0x800 for char in non_ascii)
    euc_jp_kana = False
    if facts["euc_jp"]:
        euc_jp_kana = any(
            0x3040 <= ord(char) <= 0x30FF
            for char in data.decode("euc_jp")
        )
    if utf8_project:
        clean_utf8 = facts["utf8"] and not (not has_bom and ambiguous)
        return not clean_utf8
    utf8_without_flag = (
        facts["utf8"] and not has_bom and has_non_ascii and not ambiguous
    )
    euc_jp = (
        facts["euc_jp"] and not facts["utf8"]
        and euc_jp_kana
        and (
            not facts["cp932"]
            or not any(0x81 <= byte <= 0x9f for byte in data)
        )
    )
    return utf8_without_flag or euc_jp or mixed


def trap5c(data: bytes) -> bool:
    lines = data.splitlines()
    return any(
        len(line) >= 2
        and line[-1] == 0x5C
        and (0x81 <= line[-2] <= 0x9F or 0xE0 <= line[-2] <= 0xFC)
        and index + 1 < len(lines)
        for index, line in enumerate(lines)
    )


def check_msbuild(root: Path, manifest: dict[str, Any], errors: list[str]) -> None:
    for repo in manifest.get("repos", []):
        repo_root = root / repo["path"]
        parsed_projects = {}
        for project in repo_root.rglob("*.vcxproj"):
            project_items(project, errors, manifest, repo_root)
            parsed = parse_project(project, repo_root, root, errors)
            if parsed is not None:
                parsed_projects[parsed["path"]] = parsed
        expected_solutions = {
            unit["path"] for unit in repo.get("units", [])
            if unit.get("kind") == "sln"
        }
        actual_solutions = {
            path.relative_to(repo_root).as_posix()
            for path in repo_root.rglob("*.sln")
        }
        if expected_solutions != actual_solutions:
            error(errors, f"{repo_root}: solution units differ from files")
        units = {unit["path"]: unit for unit in repo.get("units", [])}
        for unit in units.values():
            for expected_project in unit.get("projects", []):
                parsed = parsed_projects.get(expected_project["path"])
                if parsed is None:
                    error(
                        errors,
                        f"{repo['path']}/{unit['path']}: missing expected project "
                        f"{expected_project['path']}",
                    )
                elif parsed["utf8"] != expected_project.get("utf8_flag", False):
                    error(
                        errors,
                        f"{repo['path']}/{expected_project['path']}: utf8_flag differs",
                    )

        actual_mismatch = set()
        built_items: dict[str, set[str]] = {}
        for project_path, parsed in parsed_projects.items():
            built_items[project_path] = set()
            for item in parsed["items"]:
                if item["built"]:
                    built_items[project_path].add(item["path"])
                    if item["target"].is_file() and reading_mismatch(
                        item["target"].read_bytes(), parsed["utf8"]
                    ):
                        actual_mismatch.add(item["path"])
        expected_mismatch = set(repo.get("expect", {}).get(
            "build_reading_mismatch", []
        ))
        if actual_mismatch != expected_mismatch:
            for path in sorted(actual_mismatch - expected_mismatch):
                error(errors, f"{repo['path']}/{path}: unexpected build/reading mismatch")
            for path in sorted(expected_mismatch - actual_mismatch):
                error(errors, f"{repo['path']}/{path}: missing build/reading mismatch")

        expected_5c = {
            item["path"] for item in repo.get("files", [])
            if item.get("category") == "cp932-5c"
        }
        actual_5c = {
            path.relative_to(repo_root).as_posix()
            for pattern in ("*.cpp", "*.h")
            for path in repo_root.rglob(pattern)
            if ".git" not in path.parts and trap5c(path.read_bytes())
        }
        if repo["path"] in {"src/リポB", "src/外部SDK", "src/共有ソース"} and actual_5c != expected_5c:
            error(errors, f"{repo['path']}: cp932-5c file set differs")

        for relative in repo.get("expect", {}).get("long_names", []):
            path = repo_root / relative
            if (
                not path.is_file()
                or len(path.name) != 235
                or not any(relative in items for items in built_items.values())
            ):
                error(errors, f"{repo['path']}/{relative}: invalid long-name build item")

        for solution in list(repo_root.rglob("*.sln")):
            try:
                text = solution.read_text(encoding="utf-8-sig")
            except UnicodeError as exc:
                error(errors, f"{solution}: solution is not UTF-8: {exc}")
                continue
            refs = re.findall(
                r'^Project\("([^"]+)"\) = "[^"]+", "([^"]+)", "\{([^}]+)\}"',
                text, re.MULTILINE,
            )
            project_guids = {}
            solution_projects = set()
            for kind, reference, project_guid in refs:
                if kind != CPP_PROJECT_GUID:
                    error(errors, f"{solution}: non-C++ project type GUID")
                relative = reference.replace("\\", "/")
                target = (solution.parent / relative).resolve()
                project_guids[project_guid] = target
                if not target.is_file():
                    error(errors, f"{solution}: missing project {reference}")
                else:
                    solution_projects.add(
                        target.relative_to(repo_root.resolve()).as_posix()
                    )
            unit = units.get(solution.relative_to(repo_root).as_posix())
            if unit is not None:
                expected_projects = {
                    project["path"] for project in unit.get("projects", [])
                }
                if solution_projects != expected_projects:
                    error(errors, f"{solution}: unit project list differs")
                solution_configs = set(re.findall(
                        r"^\t\t([^=\r\n]+) = \1$", text, re.MULTILINE
                    ))
                if solution_configs and solution_configs != set(
                    unit.get("configurations", [])
                ):
                    error(errors, f"{solution}: unit configurations differ")
                builds: dict[str, set[str]] = {}
                for guid_value, config, value in re.findall(
                    r'\t+\{([^}]+)\}\.([^ .]+(?:\|[^ .]+)?)[.]Build[.]0 = ([^\r\n]+)',
                    text,
                ):
                    project = project_guids.get(guid_value)
                    if project is not None and project.is_file():
                        builds.setdefault(config, set()).add(
                            project.resolve().relative_to(
                                repo_root.resolve()
                            ).as_posix()
                        )
                if builds != {
                    config: set(paths)
                    for config, paths in unit.get("builds", {}).items()
                }:
                    error(errors, f"{solution}: Build.0 lists differ")
            for project_guid, _, active in re.findall(
                r'\t+\{([^}]+)\}\.([^ .]+(?:\|[^ .]+)?)[.]ActiveCfg = ([^\r\n]+)',
                text,
            ):
                project = project_guids.get(project_guid)
                if project is None:
                    error(errors, f"{solution}: unknown project GUID {project_guid}")
                    continue
                parsed = parsed_projects.get(
                    project.relative_to(repo_root.resolve()).as_posix()
                ) if project.is_file() else None
                if parsed is not None and active.strip() not in parsed["configurations"]:
                    error(
                        errors,
                        f"{solution}: configuration {active.strip()} missing in {project}",
                    )
            if not all(
                line.startswith("\t") for line in text.splitlines()
                if "GlobalSection(" in line or "EndGlobalSection" in line
            ):
                error(errors, f"{solution}: Global sections are not tab-indented")
        for solution in repo_root.rglob("*.slnx"):
            try:
                tree = ET.parse(solution)
            except (ET.ParseError, OSError) as exc:
                error(errors, f"{solution}: invalid slnx: {exc}")
                continue
            solution_projects = set()
            for project in tree.iter():
                relative = project.attrib.get("Path")
                if relative:
                    target = solution.parent / relative
                    if not target.is_file():
                        error(errors, f"{solution}: missing project {relative}")
                    else:
                        solution_projects.add(
                            target.resolve().relative_to(
                                repo_root.resolve()
                            ).as_posix()
                        )
            configurations = tree.getroot().find(
                "{*}Configurations"
            )
            unit = units.get(solution.relative_to(repo_root).as_posix())
            if unit is not None:
                expected_projects = {
                    project["path"] for project in unit.get("projects", [])
                }
                if solution_projects != expected_projects:
                    error(errors, f"{solution}: unit project list differs")
                if configurations is not None:
                    build_types = [
                        element.attrib["Name"]
                        for element in configurations
                        if local_tag(element) == "BuildType"
                    ]
                    platforms = [
                        element.attrib["Name"]
                        for element in configurations
                        if local_tag(element) == "Platform"
                    ]
                    actual_configs = {
                        f"{build_type}|{platform}"
                        for build_type in build_types for platform in platforms
                    }
                    if actual_configs != set(unit.get("configurations", [])):
                        error(errors, f"{solution}: unit configurations differ")


def check_outside_references(root: Path, manifest: dict[str, Any],
                             errors: list[str]) -> None:
    repo_b = next(
        (repo for repo in manifest.get("repos", []) if repo["path"] == "src/リポB"),
        None,
    )
    if repo_b is None:
        error(errors, "src/リポB: missing manifest entry")
        return
    repo_b_root = root / repo_b["path"]
    outside_items = repo_b.get("expect", {}).get("outside_repo_files", [])
    expected_shapes = {
        ("src/共通ライブラリ/include/common/common.h", "include-dir",
         "registered-repo"),
        ("src/共通ライブラリ/include/common/common.h", "relative-include",
         "registered-repo"),
        ("src/共有ソース/shared_util.cpp", "compile-item",
         "unregistered-folder"),
        ("src/共有ソース/共有_設定.cpp", "compile-item",
         "unregistered-folder"),
        ("src/共有ソース/shared_util.h", "relative-include",
         "unregistered-folder"),
        ("src/外部SDK/include/vendor/vendor_001.h", "env-property",
         "unregistered-folder"),
    }
    actual_shapes = {
        (item.get("path"), item.get("via"), item.get("owner"))
        for item in outside_items
    }
    if actual_shapes != expected_shapes:
        error(errors, "src/リポB: outside_repo_files differs")
    for item in outside_items:
        relative = item.get("path")
        if not isinstance(relative, str):
            continue
        target = root / relative
        if not target.is_file():
            error(errors, f"{relative}: outside_repo_files target missing")
        try:
            target.resolve().relative_to(repo_b_root.resolve())
            error(errors, f"{relative}: outside_repo_files target is inside リポB")
        except ValueError:
            pass

    project = repo_b_root / "src/モジュール003/モジュール003.vcxproj"
    try:
        project_tree = ET.parse(project)
    except (ET.ParseError, OSError) as exc:
        error(errors, f"{project}: cannot inspect external ClCompile items: {exc}")
        return
    compile_targets = {
        (project.parent / include.replace("\\", "/")).resolve()
        for element in project_tree.iter()
        if local_tag(element) == "ClCompile"
        for include in [element.attrib.get("Include")]
        if include
    }
    for relative in repo_b.get("expect", {}).get("outside_translation_units", []):
        target = (root / relative).resolve()
        if target not in compile_targets or not target.is_file():
            error(errors, f"{relative}: external ClCompile item missing")

    include_line = (
        '#include "../../../共通ライブラリ/include/common/common.h"\n'
    ).encode("cp932")
    for number in range(1, 6):
        source = (
            repo_b_root / f"src/モジュール{number:03d}/source_000.cpp"
        )
        if not source.is_file() or include_line not in source.read_bytes():
            error(errors, f"{source}: direct outside relative include missing")
            continue
        target = (
            source.parent
            / "../../../共通ライブラリ/include/common/common.h"
        ).resolve()
        if not target.is_file():
            error(errors, f"{source}: direct outside relative include does not resolve")

    props = repo_b_root / "Directory.Build.props"
    try:
        props_text = props.read_text(encoding="utf-8")
        props_tree = ET.fromstring(props_text)
    except (OSError, UnicodeError, ET.ParseError) as exc:
        error(errors, f"{props}: invalid VendorSdkDir props: {exc}")
        return
    vendor = next(
        (
            element for element in props_tree.iter()
            if local_tag(element) == "VendorSdkDir"
        ),
        None,
    )
    if vendor is None or "'$(VendorSdkDir)'==''" not in vendor.attrib.get(
        "Condition", ""
    ) or (vendor.text or "") != "$(MSBuildThisFileDirectory)..\\外部SDK\\":
        error(errors, f"{props}: VendorSdkDir default differs")
    default_include = (repo_b_root / "../外部SDK/include").resolve()
    if not default_include.is_dir():
        error(errors, f"{props}: default VendorSdkDir include is missing")
    for project_path in repo_b_root.rglob("*.vcxproj"):
        text = project_path.read_text(encoding="utf-8")
        if "..\\..\\..\\外部SDK\\include" in text:
            error(errors, f"{project_path}: hard-coded external SDK path remains")
    module3_text = project.read_text(encoding="utf-8")
    if "$(VendorSdkDir)include" not in module3_text:
        error(errors, f"{project}: environment VendorSdkDir include missing")

    module1_project = repo_b_root / "src/モジュール001/モジュール001.vcxproj"
    module1_source = module1_project.parent / "source_000.cpp"
    module1_text = module1_project.read_text(encoding="utf-8")
    module1_data = module1_source.read_bytes()
    common_dir = (
        module1_project.parent / "../../../共通ライブラリ/include"
    ).resolve()
    sdk_dir = (repo_b_root / "../外部SDK/include").resolve()
    if (
        "..\\..\\..\\共通ライブラリ\\include"
        not in module1_text
        or b'#include "common/common.h"' not in module1_data
        or not (common_dir / "common/common.h").is_file()
    ):
        error(errors, f"{module1_project}: include-dir external file is not readable")
    if (
        b'#include "vendor/vendor_001.h"' not in module1_data
        or not (sdk_dir / "vendor/vendor_001.h").is_file()
    ):
        error(errors, f"{module1_project}: env-property external file is not readable")


def check_workspaces(root: Path, manifest: dict[str, Any],
                     errors: list[str]) -> None:
    for expected in manifest.get("workspaces", []):
        file = root / expected["file"]
        try:
            parsed = jsonc(file.read_text(encoding="utf-8"))
        except (OSError, UnicodeError, ValueError, json.JSONDecodeError) as exc:
            error(errors, f"{file}: invalid JSONC: {exc}")
            continue
        actual_paths = []
        for folder in parsed.get("folders", []):
            raw = folder.get("path", "")
            path = Path(raw)
            target = path if path.is_absolute() else (file.parent / path).resolve()
            actual_paths.append(target)
            if not target.is_dir():
                error(errors, f"{file}: workspace folder missing: {raw}")
        expected_count = len(expected.get("folders", []))
        if len(actual_paths) != expected_count:
            error(errors, f"{file}: workspace folder count differs")
        if "〇〇" in file.name:
            settings = parsed.get("settings", {})
            if "--compile-commands-dir=${workspaceFolder:リポA}" not in \
                    settings.get("clangd.arguments", []):
                error(errors, f"{file}: clangd trap missing")


def compare_same(left: Path, right: Path) -> list[str]:
    errors: list[str] = []
    left_files = outside_git_files(left)
    right_files = outside_git_files(right)
    if set(left_files) != set(right_files):
        for path in sorted(set(left_files) - set(right_files)):
            error(errors, f"only in first: {path}")
        for path in sorted(set(right_files) - set(left_files)):
            error(errors, f"only in second: {path}")
        return errors
    left_text = left.resolve().as_posix()
    right_text = right.resolve().as_posix()
    for relative in sorted(left_files):
        first = left_files[relative].read_bytes()
        second = right_files[relative].read_bytes()
        # Absolute workspace targets are the only output-location-dependent bytes.
        if relative.endswith(".code-workspace"):
            first = first.replace(left_text.encode(), b"<ROOT>")
            second = second.replace(right_text.encode(), b"<ROOT>")
        if first != second:
            error(errors, f"different bytes: {relative}")
    return errors


def check(root: Path) -> tuple[list[str], dict[str, Any] | None]:
    errors: list[str] = []
    if not root.is_dir() or not (root / MARKER).is_file():
        return [f"not a generated fixture: {root}"], None
    if (root / MARKER).read_bytes() != b"repoprobe messy fixture v2\n":
        error(errors, "fixture marker has unexpected bytes")
    try:
        manifest = json.loads((root / "expected.json").read_text(encoding="utf-8"))
    except (OSError, UnicodeError, json.JSONDecodeError) as exc:
        return [f"cannot read expected.json: {exc}"], None
    check_manifest(root, manifest, errors)
    check_git(root, manifest, errors)
    check_msbuild(root, manifest, errors)
    check_outside_references(root, manifest, errors)
    check_workspaces(root, manifest, errors)
    return errors, manifest


def print_report(manifest: dict[str, Any]) -> None:
    print("repository files  categories")
    for repo in manifest.get("repos", []):
        count = sum(repo.get("categories", {}).values())
        categories = ", ".join(
            f"{name}={value}" for name, value in repo.get("categories", {}).items()
        )
        print(f"{repo['path']}\t{count}\t{categories}")


def main(argv: list[str] | None = None) -> int:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("dir", type=Path)
    parser.add_argument("--same-as", type=Path)
    args = parser.parse_args(argv)
    if args.same_as is not None:
        errors = compare_same(args.dir, args.same_as)
        if errors:
            for item in errors:
                print(item)
            return 1
        print("same fixture bytes")
        return 0
    errors, manifest = check(args.dir.resolve())
    if errors:
        for item in errors:
            print(item)
        return 1
    assert manifest is not None
    print_report(manifest)
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
