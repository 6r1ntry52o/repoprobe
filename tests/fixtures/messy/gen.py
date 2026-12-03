#!/usr/bin/env python3
"""Create a deterministic, deliberately messy multi-repository workspace."""

from __future__ import annotations

import argparse
import json
import math
import os
from pathlib import Path
import random
import shutil
import stat
import subprocess
import sys
import uuid


VERSION = 2
MARKER = ".repoprobe-fixture"
OLD_MARKER = ".repoindex-fixture"
MARKER_TEXT = b"repoprobe messy fixture v2\n"
NAMESPACE = uuid.UUID("c0a7b1da-50e4-42e0-a21e-69adcf1d5d90")
GIT_ENV = {
    "GIT_AUTHOR_NAME": "fixture",
    "GIT_AUTHOR_EMAIL": "fixture@example.invalid",
    "GIT_AUTHOR_DATE": "2026-01-01T00:00:00+09:00",
    "GIT_COMMITTER_NAME": "fixture",
    "GIT_COMMITTER_EMAIL": "fixture@example.invalid",
    "GIT_COMMITTER_DATE": "2026-01-01T00:00:00+09:00",
}
WORDS = (
    "初期化", "通信", "設定", "読み込み", "書き込み", "送信", "受信", "装置", "制御",
    "監視", "異常", "復帰", "停止", "開始", "終了", "計測", "補正", "記録", "履歴",
    "画面", "操作", "状態", "待機", "接続", "切断", "再試行", "タイマ", "割り込み",
    "バッファ", "キュー", "パラメータ", "レシピ", "搬送", "位置決め", "センサ",
    "モータ", "エラー", "ログ", "バージョン", "一時的に", "必ず", "まだ", "すでに",
    "ここで", "あとで",
)
ENDINGS = ("する", "した", "しない", "のため", "を確認")
SPECIAL_COUNTS_FULL = {
    "cp932-5c": 300,
    "utf8-nobom-no-utf8-flag": 500,
    "utf8-nobom": 800,
    "utf8-bom": 300,
    "cp932-in-utf8-project": 50,
    "ambiguous-utf8-cp932": 20,
    "eucjp-ambiguous": 20,
    "eucjp-certain": 10,
    "cp932-hankaku": 10,
    "mixed": 15,
    "broken": 5,
    "utf16le-nobom": 2,
    "iso2022jp": 3,
    "iso2022jp-broken": 1,
    "binary": 40,
    "binary-cpp-ext": 1,
}
CPP_PROJECT_GUID = "{8BC9CEB8-8B4A-11D0-8D11-00A0C91BC942}"


def guid(name: str) -> str:
    return str(uuid.uuid5(NAMESPACE, name)).upper()


def sentence(rng: random.Random) -> str:
    count = rng.randint(2, 4)
    return "".join(rng.choice(WORDS) for _ in range(count)) + rng.choice(ENDINGS)


def encodable(text: str, codec: str) -> bool:
    try:
        text.encode(codec, errors="strict")
        return True
    except UnicodeError:
        return False


def bytes_decodable(data: bytes, codec: str) -> bool:
    try:
        data.decode(codec, errors="strict")
        return True
    except UnicodeError:
        return False


def sentence_for(rng: random.Random, codec: str, predicate) -> str:
    for _ in range(10000):
        value = sentence(rng)
        if encodable(value, codec) and predicate(value, value.encode(codec)):
            return value
    raise RuntimeError(f"could not construct {codec} sentence")


def path_write(path: Path, data: bytes) -> None:
    path.parent.mkdir(parents=True, exist_ok=True)
    target: str | Path = path
    if os.name == "nt" and len(str(path.absolute())) >= 260:
        absolute = str(path.absolute())
        target = absolute if absolute.startswith("\\\\?\\") else "\\\\?\\" + absolute
    with open(target, "wb") as stream:
        stream.write(data)


def btext(text: str, codec: str = "utf-8", newline: str = "crlf") -> bytes:
    if newline == "crlf":
        text = text.replace("\r\n", "\n").replace("\r", "\n").replace("\n", "\r\n")
    elif newline == "lf":
        text = text.replace("\r\n", "\n").replace("\r", "\n")
    return text.encode(codec, errors="strict")


def decode_result(data: bytes) -> dict[str, bool]:
    result: dict[str, bool] = {}
    for codec in ("utf8", "cp932", "euc_jp", "iso2022_jp", "utf-16-le"):
        name = "utf-8" if codec == "utf8" else codec
        try:
            data.decode(name, errors="strict")
            result[codec] = True
        except (UnicodeDecodeError, UnicodeError):
            result[codec] = False
    return result


def newline_kind(data: bytes) -> str:
    bare_lf = any(byte == 10 and (index == 0 or data[index - 1] != 13)
                  for index, byte in enumerate(data))
    crlf = b"\r\n" in data
    if crlf and bare_lf:
        return "mixed"
    if crlf:
        return "crlf"
    if bare_lf:
        return "lf"
    return "none"


class Fixture:
    def __init__(self, output: Path, scale: str, seed: int) -> None:
        self.output = output
        self.scale = scale
        self.seed = seed
        self.rng = random.Random(seed)
        self.repos: list[dict] = []
        self.file_notes: dict[str, dict] = {}
        self.tracked_after_commit: dict[str, set[str]] = {}
        self.pending_after_commit: dict[str, set[str]] = {}
        self.counts = ({
            category: max(1, value // 10)
            for category, value in SPECIAL_COUNTS_FULL.items()
        } if scale == "small" else dict(SPECIAL_COUNTS_FULL))
        self.module_count = 6 if scale == "small" else 117
        self.source_per_module = (20, 15) if scale == "small" else (55, 40)
        self.cp932_ordinal = 0
        self.build_reading_mismatch: dict[str, set[str]] = {}
        self.utf8_modules = set()

    def record(self, repo: str, relative: str, category: str, data: bytes, *,
               projects: list[str] | None = None, symbols: list[str] | None = None,
               tracked: bool = True) -> None:
        key = f"{repo}/{relative}"
        self.file_notes[key] = {
            "repo": repo,
            "relative": relative,
            "category": category,
            "data": data,
            "projects": projects or [],
            "symbols": symbols or [],
            "tracked": tracked,
        }
        path_write(self.output / Path(repo) / Path(relative), data)

    def generic(self, repo: str, relative: str, text: str, *,
                codec: str = "utf-8", category: str = "utf8-nobom",
                newline: str = "crlf", projects: list[str] | None = None,
                tracked: bool = True) -> None:
        data = btext(text, codec, newline)
        if category == "utf8-bom":
            data = b"\xef\xbb\xbf" + data
        self.record(repo, relative, category, data,
                    projects=projects, tracked=tracked)

    def prepare_repos(self) -> None:
        for path in (
            "src/リポA", "src/リポB", "src/共通ライブラリ", "other/リポA",
            "wiki/ノウハウWiki",
        ):
            (self.output / path).mkdir(parents=True)
        path_write(self.output / MARKER, MARKER_TEXT)

    def gitignore(self, repo: str) -> None:
        text = "gen/\n*.user\nDebug/\nRelease/\nx64/\n.vs/\n"
        self.generic(repo, ".gitignore", text, newline="lf", category="special")

    def source_bytes(self, category: str, index: int) -> bytes:
        rng = self.rng
        if category == "cp932":
            text = sentence_for(
                rng, "cp932",
                lambda _s, raw: any(0x81 <= byte <= 0x9f for byte in raw)
                and not any(line.endswith(b"\\") for line in raw.splitlines()),
            )
            body = f"// {text}\nint cp932_value_{index} = {index};\n"
            self.cp932_ordinal += 1
            lf_count = 100 if self.scale == "full" else 10
            mixed_count = 10 if self.scale == "full" else 1
            newline = (
                "lf" if self.cp932_ordinal <= lf_count else
                "mixed" if self.cp932_ordinal <= lf_count + mixed_count else
                "crlf"
            )
            data = btext(body, "cp932", newline if newline != "mixed" else "lf")
            if newline == "mixed":
                data = data.replace(b"\n", b"\r\n", 1)
            return data
        if category == "cp932-5c":
            chars = ("表", "ソ", "能", "十", "申", "予", "構", "貼", "暴")
            value = sentence(rng)
            while not any(value.endswith(ch) for ch in chars):
                value += self.rng.choice(chars)
            raw = value.encode("cp932")
            body = b"// " + raw + b"\r\n"
            return body + f"int trap5c_{index} = {index};\r\n".encode()
        if category in {"utf8-nobom", "utf8-nobom-no-utf8-flag",
                        "utf8-bom", "cp932-in-utf8-project", "mixed"}:
            text = sentence_for(rng, "cp932", lambda _s, raw:
                                any(0x81 <= x <= 0x9f for x in raw))
            if category == "mixed":
                line1 = b"// " + sentence(rng).encode("cp932") + b"\r\n"
                line2 = ("// " + sentence(rng) + "\r\n").encode()
                line3 = b"// " + sentence(rng).encode("cp932") + b"\r\n"
                return line1 + line2 + line3 + f"int mixed_{index} = {index};\r\n".encode()
            body = f"// {text}\nint encoded_{index} = {index};\n"
            if category == "cp932-in-utf8-project":
                return btext(body, "cp932")
            data = btext(body, "utf-8")
            return (b"\xef\xbb\xbf" + data) if category == "utf8-bom" else data
        if category == "ambiguous-utf8-cp932":
            chars = ("©", "é", "±", "°", "µ", "×", "÷")
            while True:
                value = "".join(rng.choice(chars) for _ in range(12))
                data = btext(f"// {value}\nint ambiguous_{index} = {index};\n")
                if bytes_decodable(data, "cp932"):
                    return data
        if category == "eucjp-ambiguous":
            text = sentence_for(
                rng, "euc_jp",
                lambda _s, raw: not any(0x81 <= byte <= 0x9f for byte in raw)
                and bytes_decodable(raw, "cp932"),
            )
            return btext(f"// {text}\nint euc_amb_{index} = {index};\n", "euc_jp")
        if category == "eucjp-certain":
            text = sentence_for(
                rng, "euc_jp",
                lambda _s, raw: not bytes_decodable(raw, "cp932"),
            )
            return btext(f"// {text}\nint euc_certain_{index} = {index};\n", "euc_jp")
        if category == "cp932-hankaku":
            words = ("ｼｮｷｶ", "ﾂｳｼﾝ", "ｾｯﾃｲ", "ﾃｲｼ", "ｶｲｼ")
            text = "".join(rng.choice(words) for _ in range(3))
            return btext(f"// {text}\nint hankaku_{index} = {index};\n", "cp932")
        if category == "broken":
            return b"// broken \xfd\xfe\r\n// trailing \x82"
        raise AssertionError(category)

    def category_assignments(self, count: int) -> list[str]:
        per_module = sum(self.source_per_module)
        utf8_required = [
            category
            for category, amount in (
                ("utf8-nobom", self.counts["utf8-nobom"]),
                ("cp932-in-utf8-project",
                 self.counts["cp932-in-utf8-project"]),
            )
            for _ in range(amount)
        ]
        utf8_module_count = math.ceil(len(utf8_required) / per_module)
        self.utf8_modules = {
            2 * (index + 1) for index in range(utf8_module_count)
        }
        if max(self.utf8_modules) > self.module_count:
            raise RuntimeError("not enough even modules for UTF-8 files")

        utf8_bom = ["utf8-bom"] * self.counts["utf8-bom"]
        utf8_capacity = len(self.utf8_modules) * per_module
        utf8_used_bom = min(
            utf8_capacity - len(utf8_required), len(utf8_bom)
        )
        utf8_pool = list(utf8_required) + utf8_bom[:utf8_used_bom]
        while len(utf8_pool) < utf8_capacity:
            utf8_pool.append("utf8-nobom")
            self.counts["utf8-nobom"] += 1

        other_counts = {
            category: amount
            for category, amount in self.counts.items()
            if category not in {
                "utf8-nobom", "utf8-bom", "cp932-in-utf8-project",
            }
        }
        other_counts["utf8-bom"] = max(
            0, self.counts["utf8-bom"] - utf8_used_bom
        )
        values = [
            category
            for category in (
                "cp932-5c", "utf8-nobom-no-utf8-flag", "ambiguous-utf8-cp932",
                "eucjp-ambiguous", "eucjp-certain", "cp932-hankaku", "mixed",
                "broken", "utf8-bom",
            )
            for _ in range(other_counts.get(category, 0))
        ]
        other_capacity = count - utf8_capacity
        if len(values) > other_capacity:
            raise RuntimeError("too many non-UTF-8 categories")
        values.extend(["cp932"] * (other_capacity - len(values)))

        result: list[str] = []
        utf8_cursor = 0
        other_cursor = 0
        for module in range(1, self.module_count + 1):
            if module in self.utf8_modules:
                result.extend(utf8_pool[utf8_cursor:utf8_cursor + per_module])
                utf8_cursor += per_module
            else:
                result.extend(values[other_cursor:other_cursor + per_module])
                other_cursor += per_module
        if utf8_cursor != len(utf8_pool) or other_cursor != len(values):
            raise RuntimeError("category allocation failed")
        return result

    def project_xml(self, root: Path, project_name: str, project_type: str,
                    files: list[tuple[str, str]], *, utf8: bool = False,
                    arm64: bool = False, extra: str = "",
                    include_shared_sources: bool = False) -> bytes:
        compile = []
        include = []
        for path, disposition in files:
            win = path.replace("/", "\\")
            if disposition == "compile":
                compile.append(f"    <ClCompile Include=\"{win}\" />")
            elif disposition == "compile-all-excluded":
                compile.append(
                    f"    <ClCompile Include=\"{win}\"><ExcludedFromBuild>true</ExcludedFromBuild></ClCompile>"
                )
            elif disposition == "compile-release":
                compile.append(
                    f"    <ClCompile Include=\"{win}\">"
                    "<ExcludedFromBuild Condition=\"'$(Configuration)'=='Release'\">true</ExcludedFromBuild>"
                    "</ClCompile>"
                )
            elif disposition == "include":
                include.append(f"    <ClInclude Include=\"{win}\" />")
        compile_xml = "\n".join(compile)
        include_xml = "\n".join(include)
        clr = "<CLRSupport>true</CLRSupport>" if project_type == "CLR" else ""
        config_type = "StaticLibrary" if project_type == "StaticLibrary" else project_type
        refs = ""
        options = ("<AdditionalOptions>/utf-8 %(AdditionalOptions)</AdditionalOptions>"
                   if utf8 else "")
        arm64_config = (
            "    <ProjectConfiguration Include=\"Debug|ARM64\">"
            "<Configuration>Debug</Configuration><Platform>ARM64</Platform>"
            "</ProjectConfiguration>\n" if arm64 else ""
        )
        nmake = ("<NMakeBuildCommandLine>cmake --build build</NMakeBuildCommandLine>"
                 if project_type == "Makefile" else "")
        shared_include = (
            "..\\..\\..\\共有ソース;" if include_shared_sources else ""
        )
        text = f"""<?xml version="1.0" encoding="utf-8"?>
<Project DefaultTargets="Build" xmlns="http://schemas.microsoft.com/developer/msbuild/2003">
  <ItemGroup Label="ProjectConfigurations">
    <ProjectConfiguration Include="Debug|Win32"><Configuration>Debug</Configuration><Platform>Win32</Platform></ProjectConfiguration>
    <ProjectConfiguration Include="Release|Win32"><Configuration>Release</Configuration><Platform>Win32</Platform></ProjectConfiguration>
    <ProjectConfiguration Include="Debug|x64"><Configuration>Debug</Configuration><Platform>x64</Platform></ProjectConfiguration>
    <ProjectConfiguration Include="Release|x64"><Configuration>Release</Configuration><Platform>x64</Platform></ProjectConfiguration>
{arm64_config}\
  </ItemGroup>
  <PropertyGroup Label="Globals">
    <ProjectGuid>{{{guid(f"project/{project_name}")}}}</ProjectGuid>
    <WindowsTargetPlatformVersion>10.0</WindowsTargetPlatformVersion>
    <PlatformToolset>$(DefaultPlatformToolset)</PlatformToolset>
  </PropertyGroup>
  <Import Project="$(VCTargetsPath)\\Microsoft.Cpp.Default.props" />
  <PropertyGroup><ConfigurationType>{config_type}</ConfigurationType>{clr}{nmake}</PropertyGroup>
  <Import Project="$(VCTargetsPath)\\Microsoft.Cpp.props" />
  <ItemDefinitionGroup Condition="'$(Configuration)'=='Debug'">
    <ClCompile><PreprocessorDefinitions>FEATURE_NET;%(PreprocessorDefinitions)</PreprocessorDefinitions></ClCompile>
  </ItemDefinitionGroup>
  <ItemDefinitionGroup>
    <ClCompile>
      <AdditionalIncludeDirectories>$(SolutionDir)include;$(SolutionDir)gen;..\\..\\..\\共通ライブラリ\\include;$(VendorSdkDir)include;{shared_include}%(AdditionalIncludeDirectories)</AdditionalIncludeDirectories>
      {options}
    </ClCompile>
  </ItemDefinitionGroup>
  <ItemGroup>{compile_xml}\n{include_xml}</ItemGroup>
  {refs}{extra}
  <Import Project="$(VCTargetsPath)\\Microsoft.Cpp.targets" />
</Project>
"""
        return btext(text)

    def write_solution(self, repo: str, name: str,
                       projects: list[tuple[str, str]],
                       configurations: list[str] | None = None,
                       arm64: bool = False) -> None:
        configs = configurations or [
            "Debug|x64", "Release|x64", "Debug|x86", "Release|x86"
        ]
        solution_parent = Path(name).parent
        lines = [
            "Microsoft Visual Studio Solution File, Format Version 12.00",
            "# Visual Studio Version 17",
            "VisualStudioVersion = 17.0.31903.59",
        ]
        project_guids: list[tuple[str, str]] = []
        for path, project_type in projects:
            project_guid = guid(f"project/{Path(path).stem}")
            project_guids.append((path, project_guid))
            kind = CPP_PROJECT_GUID
            display = Path(path).stem
            solution_path = os.path.relpath(
                path, start=str(solution_parent)
            )
            lines.append(
                f'Project("{kind}") = "{display}", "{solution_path}", "{{{project_guid}}}"'
            )
            lines.append("EndProject")
        lines += ["Global", "\tGlobalSection(SolutionConfigurationPlatforms) = preSolution"]
        for config in configs:
            lines.append(f"\t\t{config} = {config}")
        if arm64:
            lines.append("\t\tDebug|ARM64 = Debug|ARM64")
        lines += ["\tEndGlobalSection",
                  "\tGlobalSection(ProjectConfigurationPlatforms) = postSolution"]
        for path, project_guid in project_guids:
            for config in configs:
                active = config.replace("x86", "Win32")
                lines.append(f"\t\t{{{project_guid}}}.{config}.ActiveCfg = {active}")
                lines.append(f"\t\t{{{project_guid}}}.{config}.Build.0 = {active}")
            if arm64:
                value = "Debug|ARM64" if path == "src/本体/本体.vcxproj" else "Debug|x64"
                lines.append(f"\t\t{{{project_guid}}}.Debug|ARM64.ActiveCfg = {value}")
                if path == "src/本体/本体.vcxproj":
                    lines.append(f"\t\t{{{project_guid}}}.Debug|ARM64.Build.0 = {value}")
        lines += ["\tEndGlobalSection", "EndGlobal"]
        self.generic(repo, name, "\n".join(lines) + "\n", category="solution",
                     newline="crlf")

    @staticmethod
    def solution_builds(
        projects: list[tuple[str, str]], arm64_project: str | None = None
    ) -> dict[str, list[str]]:
        paths = [path for path, _ in projects]
        result = {
            f"{build_type}|{platform}": sorted(paths)
            for build_type in ("Debug", "Release")
            for platform in ("x64", "x86")
        }
        if arm64_project is not None:
            result["Debug|ARM64"] = [arm64_project]
        return result

    def note_build_reading_mismatch(self, repo: str, relative: str,
                                    category: str, utf8: bool) -> None:
        if (
            utf8 and category not in {"utf8-nobom", "utf8-bom"}
            or not utf8 and category in {
                "utf8-nobom-no-utf8-flag", "eucjp-ambiguous",
                "eucjp-certain", "mixed",
            }
        ):
            self.build_reading_mismatch.setdefault(repo, set()).add(relative)

    def create_small_projects(self, repo: str, base: str, prefix: str,
                              project_count: int, cpp_count: int,
                              header_count: int, category: str, *,
                              utf8: bool = False) -> list[tuple[str, str]]:
        projects = []
        for index in range(1, project_count + 1):
            name = f"{prefix}{index:02d}"
            folder = f"{base}/{name}"
            items = []
            for source_index in range(cpp_count):
                relative = f"{folder}/source_{source_index:03d}.cpp"
                if category == "cp932":
                    data = self.source_bytes("cp932", source_index + index * 100)
                else:
                    data = btext(
                        f"// {sentence(self.rng)}\n"
                        f"int {prefix.lower()}_{index}_{source_index} = {source_index};\n"
                    )
                self.record(
                    repo, relative, category, data,
                    projects=[f"{folder}/{name}.vcxproj"],
                )
                items.append((Path(relative).name, "compile"))
                if category == "utf8-nobom":
                    self.note_build_reading_mismatch(
                        repo, relative, category, utf8
                    )
            for header_index in range(header_count):
                relative = f"{folder}/header_{header_index:03d}.h"
                if category == "cp932":
                    data = self.source_bytes("cp932", header_index + index * 1000)
                else:
                    data = b"#pragma once\n// fixed sample header\n"
                self.record(
                    repo, relative, category, data,
                    projects=[f"{folder}/{name}.vcxproj"],
                )
                items.append((Path(relative).name, "include"))
            project = f"{folder}/{name}.vcxproj"
            self.record(
                repo, project, "vcxproj",
                self.project_xml(
                    self.output / repo / folder, name, "StaticLibrary", items,
                    utf8=utf8,
                ),
            )
            projects.append((project, "StaticLibrary"))
        return projects

    def create_repo_b(self) -> None:
        repo = "src/リポB"
        self.gitignore(repo)
        self.generic(repo, "Directory.Build.props",
                     '<Project><PropertyGroup><RepoRoot>$(MSBuildThisFileDirectory)</RepoRoot>'
                     '<VendorSdkDir Condition="\'$(VendorSdkDir)\'==\'\'">'
                     '$(MSBuildThisFileDirectory)..\\外部SDK\\</VendorSdkDir>'
                     '</PropertyGroup></Project>\n',
                     category="msbuild")
        total_sources = self.module_count * sum(self.source_per_module)
        assignments = self.category_assignments(total_sources)
        cursor = 0
        all_projects: list[tuple[str, str]] = []
        excluded: list[str] = []
        excluded_release: list[str] = []
        unassigned: list[str] = []
        outside_headers: list[str] = []
        category_paths: dict[str, list[str]] = {key: [] for key in assignments}
        module_projects: list[dict] = []
        for number in range(1, self.module_count + 1):
            module = f"モジュール{number:03d}"
            project = f"src/{module}/{module}.vcxproj"
            all_projects.append((project, "StaticLibrary"))
            items: list[tuple[str, str]] = []
            module_dir = f"src/{module}"
            utf8 = number in self.utf8_modules
            for index in range(self.source_per_module[0]):
                category = assignments[cursor]
                cursor += 1
                disposition = "compile"
                relative = f"{module_dir}/source_{index:03d}.cpp"
                cpp_ordinal = (number - 1) * self.source_per_module[0] + index + 1
                if cpp_ordinal % 100 == 0:
                    relative = f"{module_dir}/通信処理_{index:03d}.cpp"
                if number in (1, 2, 3) and index == 3:
                    relative = f"{module_dir}/設定 (旧)_{number:03d}.cpp"
                if number == 1 and index == 7:
                    relative = f"{module_dir}/" + ("a" * 231) + ".cpp"
                if number <= 5 and index == 0:
                    category = "cp932"
                data = self.source_bytes(category, cursor)
                if number <= 5 and index == 0:
                    data += (
                        '#include "../../../共通ライブラリ/include/common/common.h"\n'
                    ).encode("cp932")
                if number == 1 and index == 0:
                    data += (
                        '#include "does_not_exist.h"\n#include "common/common.h"\n'
                        '#include "vendor/vendor_001.h"\n#include "version_gen.h"\n'
                        "#ifdef FEATURE_NET\nint feature_net_b() { return 1; }\n#endif\n"
                        "#ifdef FEATURE_LEGACY_UI\nint legacy_b() { return 1; }\n#endif\n"
                        "#if 0\nint disabled_b() { return 1; }\n#endif\n"
                    ).encode("ascii")
                if number == 2 and index == 0:
                    data += b'#import "gen\\\\Legacy.tlb" no_namespace\nint imported_tlb() { return 1; }\n'
                if number == self.module_count and index == 0:
                    data += b'#include "Legacy_h.h"\nint idl_consumer() { return 1; }\n'
                if number == 1 and index in range(1, 6):
                    disposition = "compile-all-excluded"
                    excluded.append(relative)
                elif number == 2 and index in range(1, 6):
                    disposition = "compile-release"
                    excluded_release.append(relative)
                items.append((relative.removeprefix(f"{module_dir}/"), disposition))
                symbols = [f"trap5c_{cursor}"] if category == "cp932-5c" else []
                self.record(repo, relative, category, data,
                            projects=[project], symbols=symbols)
                if disposition != "compile-all-excluded":
                    self.note_build_reading_mismatch(
                        repo, relative, category, utf8
                    )
                category_paths.setdefault(category, []).append(relative)
            if number == 1:
                items.append(("新規_未登録.cpp", "compile"))
            if number == 3:
                items.extend([
                    ("..\\..\\..\\共有ソース\\shared_util.cpp", "compile"),
                    ("..\\..\\..\\共有ソース\\共有_設定.cpp", "compile"),
                ])
            for index in range(self.source_per_module[1]):
                category = assignments[cursor]
                cursor += 1
                relative = f"{module_dir}/header_{index:03d}.h"
                data = self.source_bytes(category, cursor)
                self.record(repo, relative, category, data, projects=[project])
                self.note_build_reading_mismatch(
                    repo, relative, category, utf8
                )
                category_paths.setdefault(category, []).append(relative)
                items.append((relative.removeprefix(f"{module_dir}/"), "include"))
            rc = f"{module_dir}/resources.rc"
            rc_data = b"\xff\xfe" + btext(
                f'STRINGTABLE LANGUAGE 0x11, 0x01 {{ 1 "{sentence(self.rng)}" }}\n',
                "utf-8", "crlf"
            ).decode().encode("utf-16-le")
            self.record(repo, rc, "utf16le-bom", rc_data, projects=[project])
            if number == 1:
                unused = f"{module_dir}/unused_header.h"
                self.generic(repo, unused, "#pragma once\n", category="unassigned")
                unassigned.append(unused)
            project_data = self.project_xml(
                self.output / repo / module_dir, module, "StaticLibrary", items,
                utf8=utf8,
                extra='<ItemGroup><ResourceCompile Include="resources.rc" /></ItemGroup>',
                include_shared_sources=number == 3,
            )
            self.record(repo, project, "vcxproj", project_data)
            module_projects.append({
                "path": project, "type": "StaticLibrary",
                "utf8_flag": utf8,
            })
        shared_repo = "src/共有ソース"
        (self.output / shared_repo).mkdir(parents=True)
        self.generic(
            shared_repo, "shared_util.h",
            "#pragma once\nint shared_util();\n",
            category="utf8-nobom",
        )
        self.generic(
            shared_repo, "shared_util.cpp",
            '#include "shared_util.h"\nint shared_util() { return 1; }\n',
            category="utf8-nobom",
            projects=["src/モジュール003/モジュール003.vcxproj"],
        )
        self.record(
            shared_repo, "共有_設定.cpp", "cp932-5c",
            self.source_bytes("cp932-5c", 999999),
            projects=["src/モジュール003/モジュール003.vcxproj"],
            symbols=["trap5c_999999"],
        )
        self.note_build_reading_mismatch(
            repo, "src/共有ソース/shared_util.cpp", "utf8-nobom", False
        )
        # Special top-level projects.
        main_file = "src/本体/main.cpp"
        self.generic(repo, main_file, "int main() { return 0; }\n",
                     projects=["src/本体/本体.vcxproj"], category="special")
        self.record(repo, "src/本体/本体.vcxproj", "vcxproj",
                    self.project_xml(self.output / repo / "src/本体", "本体",
                                     "Application", [("main.cpp", "compile")],
                                     utf8=False, arm64=True,
                                     extra="<ItemGroup>" + "".join(
                                         f'<ProjectReference Include="..\\{project.removeprefix("src/").replace("/", chr(92))}" />'
                                         for project, _ in all_projects
                                     ) + "</ItemGroup>"))
        self.generic(repo, "src/拡張DLL/dll.cpp", "void Exported() {}\n",
                     projects=["src/拡張DLL/拡張DLL.vcxproj"], category="special")
        self.generic(repo, "src/拡張DLL/拡張DLL.def", "EXPORTS\n    Exported\n",
                     category="special")
        self.record(repo, "src/拡張DLL/拡張DLL.vcxproj", "vcxproj",
                    self.project_xml(self.output / repo / "src/拡張DLL", "拡張DLL",
                                     "DynamicLibrary", [("dll.cpp", "compile")]))
        self.record(repo, "src/外部ビルド/外部ビルド.vcxproj", "vcxproj",
                    self.project_xml(self.output / repo / "src/外部ビルド",
                                     "外部ビルド", "Makefile", []))
        self.generic(repo, "src/CLIブリッジ/bridge.cpp",
                     "public ref class Bridge { public: static void Run() {} };\n",
                     category="special", projects=["src/CLIブリッジ/CLIブリッジ.vcxproj"])
        self.record(repo, "src/CLIブリッジ/CLIブリッジ.vcxproj", "vcxproj",
                    self.project_xml(self.output / repo / "src/CLIブリッジ",
                                     "CLIブリッジ", "CLR", [("bridge.cpp", "compile")]))
        self.generic(repo, "src/IDL/Legacy.idl", "interface Legacy { }; \n",
                     category="special", projects=["src/IDL/IDL.vcxproj"])
        self.record(repo, "src/IDL/IDL.vcxproj", "vcxproj",
                    self.project_xml(self.output / repo / "src/IDL", "IDL",
                                     "StaticLibrary", [],
                                     extra='<ItemGroup><Midl Include="Legacy.idl" /></ItemGroup>'))
        old_count = 40 if self.scale == "full" else 4
        for index in range(old_count):
            ext = ".cpp" if index % 2 == 0 else ".h"
            relative = f"old/old_{index:03d}{ext}"
            self.generic(repo, relative, f"int old_{index} = {index};\n",
                         category="unassigned")
            unassigned.append(relative)
        self.generic(repo, "include/common_bridge.h", "#pragma once\n",
                     category="special")
        self.generic(repo, "gen/version_gen.h",
                     "#pragma once\n#define VERSION_GENERATED 1\n",
                     category="generated", tracked=False)
        for index in range(self.counts["utf16le-nobom"]):
            self.record(repo, f"src/モジュール{index + 1:03d}/nobom_{index}.rc",
                        "utf16le-nobom",
                        btext(f"STRINGTABLE {{ 1 \"{sentence(self.rng)}\" }}\n")
                        .decode().encode("utf-16-le"))
        for index in range(self.counts["iso2022jp"]):
            self.generic(repo, f"docs/jis_{index:02d}.txt", sentence(self.rng) + "\n",
                         codec="iso2022_jp", category="iso2022jp")
        self.record(repo, "docs/jis_broken.txt", "iso2022jp-broken",
                    b"\x1b$B0{;z\r\nplain line\r\n")
        self.generic(repo, "docs/README.md", "# Synthetic documentation\n",
                     category="special")
        for index in range(self.counts["binary"]):
            ext = "bmp" if index % 2 == 0 else "ico"
            payload = bytes([index % 256]) + self.rng.randbytes(31) + b"\x00"
            self.record(repo, f"res/image_{index:03d}.{ext}", "binary", payload)
        self.record(repo, "res/hidden.h", "binary-cpp-ext",
                    b"\x00\x01synthetic-binary\xff\x00")
        projects = all_projects + [
            ("src/本体/本体.vcxproj", "Application"),
            ("src/拡張DLL/拡張DLL.vcxproj", "DynamicLibrary"),
            ("src/外部ビルド/外部ビルド.vcxproj", "Makefile"),
            ("src/CLIブリッジ/CLIブリッジ.vcxproj", "CLR"),
            ("src/IDL/IDL.vcxproj", "StaticLibrary"),
        ]
        self.write_solution(repo, "B本体.sln", projects, arm64=True)
        tool_projects = self.create_small_projects(
            repo, "tools", "Tool", 3, 5, 3, "cp932"
        )
        self.write_solution(repo, "tools/Tools.sln", tool_projects)
        demo_projects = self.create_small_projects(
            repo, "samples", "Demo", 2, 10, 5, "cp932"
        )
        self.write_solution(repo, "samples/Demo.sln", demo_projects)
        zlib_folder = "third_party/zlibish"
        zlib_items = []
        for index in range(20):
            relative = f"{zlib_folder}/source_{index:03d}.c"
            self.generic(
                repo, relative,
                f"/* ASCII C source */\nint z_{index} = {index};\n",
                category="special",
                projects=[f"{zlib_folder}/zlibish.vcxproj"],
            )
            zlib_items.append((Path(relative).name, "compile"))
        for index in range(10):
            relative = f"{zlib_folder}/header_{index:03d}.h"
            self.generic(repo, relative, "#pragma once\n",
                         category="special",
                         projects=[f"{zlib_folder}/zlibish.vcxproj"])
            zlib_items.append((Path(relative).name, "include"))
        zlib_project = f"{zlib_folder}/zlibish.vcxproj"
        self.record(
            repo, zlib_project, "vcxproj",
            self.project_xml(
                self.output / repo / zlib_folder, "zlibish",
                "StaticLibrary", zlib_items,
            ),
        )
        zlib_projects = [(zlib_project, "StaticLibrary")]
        self.write_solution(
            repo, f"{zlib_folder}/zlibish.sln", zlib_projects
        )
        pending = "src/モジュール001/新規_未登録.cpp"
        self.pending_after_commit.setdefault(repo, set()).add(pending)
        expect = {
            "unassigned": sorted(unassigned),
            "excluded_everywhere": sorted(excluded),
            "excluded_release_only": sorted(excluded_release),
            "build_reading_mismatch": sorted(
                self.build_reading_mismatch.get(repo, set())
            ),
            "unbuildable_projects": ["src/外部ビルド/外部ビルド.vcxproj"],
            "missing_generated": ["gen/Legacy_h.h", "gen/Legacy.tlb"],
            "missing_includes": ["does_not_exist.h"],
            "outside_workspace_includes": ["src/外部SDK/include/vendor/vendor_001.h"],
            "outside_repo_files": [
                {"path": "src/共通ライブラリ/include/common/common.h",
                 "via": "include-dir", "owner": "registered-repo"},
                {"path": "src/共通ライブラリ/include/common/common.h",
                 "via": "relative-include", "owner": "registered-repo"},
                {"path": "src/共有ソース/shared_util.cpp",
                 "via": "compile-item", "owner": "unregistered-folder"},
                {"path": "src/共有ソース/共有_設定.cpp",
                 "via": "compile-item", "owner": "unregistered-folder"},
                {"path": "src/共有ソース/shared_util.h",
                 "via": "relative-include", "owner": "unregistered-folder"},
                {"path": "src/外部SDK/include/vendor/vendor_001.h",
                 "via": "env-property", "owner": "unregistered-folder"},
            ],
            "outside_translation_units": [
                "src/共有ソース/shared_util.cpp",
                "src/共有ソース/共有_設定.cpp",
            ],
            "clang_unreadable": sorted(
                [
                    "src/CLIブリッジ/bridge.cpp",
                    "src/モジュール002/source_000.cpp",
                ]
            ),
            "long_names": sorted(
                note["relative"] for note in self.file_notes.values()
                if note["repo"] == repo
                and len(Path(note["relative"]).name) == 235
            ),
            "untracked": [pending],
            "gitignored_but_used": ["gen/version_gen.h"],
            "hide_candidates": ["samples/Demo.sln"],
            "skip_folder_candidates": ["third_party/**"],
            "override_tests": [
                {"path": category_paths["cp932-5c"][0], "set": "utf8",
                 "expect": "write refused: the override cannot read it"},
                {"path": f"src/モジュール001/source_000.cpp", "set": "skip",
                 "expect": "counted as not mirrored"},
            ],
        }
        self.repos.append({
            "path": repo,
            "git": True,
            "registered_in": [
                "ws/〇〇開発.code-workspace", "ws/✕✕開発.code-workspace"
            ],
            "units": [{
                "path": "B本体.sln", "kind": "sln",
                "configurations": [
                    "Debug|ARM64", "Debug|x86", "Debug|x64",
                    "Release|x86", "Release|x64",
                ],
                "projects": [
                    {"path": path, "type": kind,
                     "utf8_flag": next(
                         (item["utf8_flag"] for item in module_projects if item["path"] == path),
                         False)}
                    for path, kind in projects
                ],
                "builds": self.solution_builds(
                    projects, arm64_project="src/本体/本体.vcxproj"
                ),
                "build_fails_here": ["Debug|ARM64"],
            }, {
                "path": "tools/Tools.sln", "kind": "sln",
                "configurations": [
                    "Debug|x86", "Debug|x64", "Release|x86", "Release|x64"
                ],
                "projects": [{"path": path, "type": kind, "utf8_flag": False}
                             for path, kind in tool_projects],
                "builds": self.solution_builds(tool_projects),
                "build_fails_here": [],
            }, {
                "path": "samples/Demo.sln", "kind": "sln",
                "configurations": [
                    "Debug|x86", "Debug|x64", "Release|x86", "Release|x64"
                ],
                "projects": [{"path": path, "type": kind, "utf8_flag": False}
                             for path, kind in demo_projects],
                "builds": self.solution_builds(demo_projects),
                "build_fails_here": [],
            }, {
                "path": "third_party/zlibish/zlibish.sln", "kind": "sln",
                "configurations": [
                    "Debug|x86", "Debug|x64", "Release|x86", "Release|x64"
                ],
                "projects": [{"path": path, "type": kind, "utf8_flag": False}
                             for path, kind in zlib_projects],
                "builds": self.solution_builds(zlib_projects),
                "build_fails_here": [],
            }],
            "categories": self.repo_categories(repo),
            "files": [],
            "expect": expect,
            "answer_limits": {},
        })
        self.repos.append({
            "path": shared_repo, "git": False, "registered_in": [],
            "units": [], "categories": self.repo_categories(shared_repo),
            "files": [], "expect": {}, "answer_limits": {},
        })

    def create_repo_a(self, other: bool = False) -> None:
        repo = "other/リポA" if other else "src/リポA"
        self.gitignore(repo)
        self.generic(repo, "Directory.Build.props",
                     "<Project><PropertyGroup><RepoMarker>A</RepoMarker></PropertyGroup></Project>\n",
                     category="msbuild")
        project_count = 2 if other else (3 if self.scale == "small" else 12)
        projects: list[tuple[str, str]] = []
        for project_index in range(project_count):
            number = project_index + 1
            name = "Engine" if project_index == 0 else f"App{number:02d}"
            folder = f"src/{name}"
            items: list[tuple[str, str]] = []
            source_count = (
                2 if other else 20 if project_index == 1 else 40
            )
            for source_index in range(source_count):
                relative = f"{folder}/source_{source_index:03d}.cpp"
                text = (
                    f"// {sentence(self.rng)}\n"
                    f"int a_{number}_{source_index} = {source_index};\n"
                )
                self.generic(repo, relative, text, newline="lf",
                             projects=[f"{folder}/{name}.vcxproj"],
                             category=("utf8-nobom-no-utf8-flag"
                                       if not other and project_index == 1 and source_index < 20
                                       else "utf8-nobom"))
                category = (
                    "utf8-nobom-no-utf8-flag"
                    if not other and project_index == 1 and source_index < 20
                    else "utf8-nobom"
                )
                items.append((Path(relative).name, "compile"))
                self.note_build_reading_mismatch(
                    repo, relative, category, other or project_index != 1
                )
            header_count = 0 if project_index == 1 and not other else (
                1 if other else 30
            )
            for header_index in range(header_count):
                relative = f"{folder}/header_{header_index:03d}.h"
                self.generic(repo, relative,
                             f"#pragma once\n// {sentence(self.rng)}\n",
                             projects=[f"{folder}/{name}.vcxproj"],
                             category="utf8-nobom")
                items.append((Path(relative).name, "include"))
                self.note_build_reading_mismatch(
                    repo, relative, "utf8-nobom", other or project_index != 1
                )
            if not other and project_index == 0:
                self.write_engine(repo, folder, items)
            project_path = f"{folder}/{name}.vcxproj"
            self.record(repo, project_path, "vcxproj",
                        self.project_xml(self.output / repo / folder, name,
                                         "DynamicLibrary",
                                         items, utf8=other or project_index != 1))
            projects.append((project_path, "DynamicLibrary"))
        self.write_solution(repo, "XX.sln", projects[:],
                            ["Debug|x64", "Release|x64", "Debug|x86", "Release|x86"])
        if not other:
            self.write_solution(repo, "YY.sln", projects[:],
                                ["Debug|x64", "Release|x64", "Debug|x86", "Release|x86"])
            demo_projects = self.create_small_projects(
                repo, "samples", "Demo", 2, 10, 5, "utf8-nobom", utf8=True
            )
            self.write_solution(repo, "samples/Demo.sln", demo_projects)
        else:
            demo_projects = []
        all_units = [{
            "path": "XX.sln", "kind": "sln",
            "configurations": [
                "Debug|x86", "Debug|x64", "Release|x86", "Release|x64"
            ],
            "projects": [{"path": p, "type": t,
                          "utf8_flag": other or i != 1}
                         for i, (p, t) in enumerate(projects)],
            "builds": self.solution_builds(projects),
            "build_fails_here": [],
        }]
        if not other:
            all_units += [{
                "path": "YY.sln", "kind": "sln",
                "configurations": [
                    "Debug|x86", "Debug|x64", "Release|x86", "Release|x64"
                ],
                "projects": [{"path": p, "type": t,
                              "utf8_flag": other or i != 1}
                             for i, (p, t) in enumerate(projects)],
                "builds": self.solution_builds(projects),
                "build_fails_here": [],
            }, {
                "path": "samples/Demo.sln", "kind": "sln",
                "configurations": [
                    "Debug|x86", "Debug|x64", "Release|x86", "Release|x64"
                ],
                "projects": [{"path": p, "type": t, "utf8_flag": True}
                             for p, t in demo_projects],
                "builds": self.solution_builds(demo_projects),
                "build_fails_here": [],
            }]
        entry = {
            "path": repo, "git": True,
            "registered_in": (
                ["ws/〇〇開発.code-workspace"] if not other
                else ["ws/✕✕開発.code-workspace"]
            ),
            "units": all_units,
            "categories": self.repo_categories(repo),
            "files": [],
            "expect": {
                "build_reading_mismatch": sorted(
                    self.build_reading_mismatch.get(repo, set())
                ),
                "hide_candidates": [] if other else ["samples/Demo.sln"],
                "untracked": [],
            },
            "answer_limits": self.repo_a_answers(repo) if not other else {},
        }
        self.repos.append(entry)

    def write_engine(self, repo: str, folder: str, items: list[tuple[str, str]]) -> None:
        header = f"""#pragma once
class IEngine {{ public: virtual void Init() = 0; }};
class Engine : public IEngine {{ public: void Init() override; }};
"""
        body = """#include "IEngine.h"
#include "common/common.h"
#define INIT_CALL() value->Init()
void Engine::Init() {}
void OnTick() {}
int Engine_Create();
template<class T> void Resolve(T value) { value.Depends(); }
void (*cb)() = &OnTick;
void Example() {
  IEngine* value = new Engine();
  value->Init();
  void (*pointer)() = &OnTick;
  cb();
  INIT_CALL();
#ifdef FEATURE_X
  value->Init();
#endif
#if 0
  value->Init();
#endif
  Common_Log("fixture");
  auto proc = (void(*)())0;
}
"""
        self.generic(repo, f"{folder}/IEngine.h", header, category="utf8-nobom")
        self.generic(repo, f"{folder}/Engine.cpp", body, category="utf8-nobom")
        self.generic(repo, f"{folder}/Engine.def", "EXPORTS\n    Engine_Create\n",
                     category="special")
        self.generic(repo, f"{folder}/loader.cpp",
                     '#include <windows.h>\nvoid Load(HMODULE h) { GetProcAddress(h, "Engine_Create"); }\n',
                     category="utf8-nobom")
        items.extend([("IEngine.h", "include"), ("Engine.cpp", "compile"),
                      ("loader.cpp", "compile")])

    def repo_a_answers(self, repo: str) -> dict:
        engine = self.file_line(f"{repo}/src/Engine/Engine.cpp")
        return {
            "virtual": {"symbol": "Engine::Init",
                        "via_base": [f"src/Engine/Engine.cpp:{engine('value->Init();')[0]}"]},
            "function_pointer": {
                "symbol": "OnTick",
                "callers": [f"src/Engine/Engine.cpp:{engine('cb();')[0]}"],
            },
            "never_compiled": [
                f"src/Engine/Engine.cpp:{engine('#ifdef FEATURE_X')[0] + 1}",
                f"src/Engine/Engine.cpp:{engine('#if 0')[0] + 1}",
            ],
            "macro": {
                "symbol": "Engine::Init",
                "via_macro": [
                    f"src/Engine/Engine.cpp:{engine('INIT_CALL();')[0]}"
                ],
            },
            "outside_cpp": [f"src/Engine/loader.cpp:2"],
            "cross_repo": {"symbol": "Common_Log",
                           "callers": [f"src/Engine/Engine.cpp:{engine('Common_Log')[0]}"]},
        }

    def file_line(self, key: str):
        data = self.file_notes[key]["data"].decode("utf-8")
        lines = data.splitlines()
        return lambda text: [index for index, line in enumerate(lines, 1) if text in line]

    def create_common(self) -> None:
        repo = "src/共通ライブラリ"
        self.gitignore(repo)
        self.generic(repo, "Directory.Build.props", "<Project />\n", category="msbuild")
        self.generic(repo, "include/common/common.h",
                     "#pragma once\nvoid Common_Log(const char* message);\n",
                     category="utf8-bom")
        projects = []
        for index in range(4):
            folder = f"src/Common{index + 1}"
            source = f"{folder}/common_{index + 1}.cpp"
            self.generic(repo, source,
                         '#include "common/common.h"\nvoid Common_Log(const char* m) {}\n',
                         category="utf8-bom")
            project = f"{folder}/Common{index + 1}.vcxproj"
            self.record(repo, project, "vcxproj",
                        self.project_xml(self.output / repo / folder,
                                         f"Common{index + 1}", "StaticLibrary",
                                         [(Path(source).name, "compile")], utf8=True))
            projects.append((project, "StaticLibrary"))
        self.write_slnx(repo, "共通.slnx", projects)
        self.repos.append({
            "path": repo, "git": True,
            "registered_in": ["ws/〇〇開発.code-workspace"],
            "units": [{
                "path": "共通.slnx", "kind": "slnx",
                "configurations": ["Debug|x86", "Debug|x64",
                                   "Release|x86", "Release|x64"],
                "projects": [{"path": p, "type": t, "utf8_flag": True}
                             for p, t in projects],
                "builds": {},
                "build_fails_here": [],
            }],
            "categories": self.repo_categories(repo), "files": [],
            "expect": {}, "answer_limits": {},
        })

    def write_slnx(self, repo: str, name: str,
                   projects: list[tuple[str, str]]) -> None:
        items = "\n".join(
            f'  <Project Path="{path}" />' for path, _ in projects
        )
        self.generic(repo, name,
                     '<?xml version="1.0" encoding="utf-8"?>\n'
                     '<Solution>\n'
                     '  <Configurations>\n'
                     '    <BuildType Name="Debug" />\n'
                     '    <BuildType Name="Release" />\n'
                     '    <Platform Name="x64" />\n'
                     '    <Platform Name="x86" />\n'
                     '  </Configurations>\n'
                     f'{items}\n</Solution>\n',
                     category="solution")

    def create_sdk(self) -> None:
        repo = "src/外部SDK"
        for index in range(60 if self.scale == "full" else 6):
            relative = f"include/vendor/vendor_{index + 1:03d}.h"
            category = "cp932-5c" if index < (10 if self.scale == "full" else 1) else "cp932"
            if category == "cp932-5c":
                chars = ("表", "ソ", "能", "十", "申", "予", "構", "貼", "暴")
                value = self.rng.choice(chars)
                data = b"// " + value.encode("cp932") + b"\r\n" + \
                    f"int sdk_trap5c_{index + 1} = {index + 1};\r\n".encode()
            else:
                data = self.source_bytes("cp932", index + 1)
            self.record(repo, relative, category, data,
                        symbols=[f"sdk_trap5c_{index + 1}"] if category == "cp932-5c" else [])
        self.repos.append({
            "path": repo, "git": False, "registered_in": [], "units": [],
            "categories": self.repo_categories(repo), "files": [],
            "expect": {}, "answer_limits": {},
        })

    def create_wiki(self) -> None:
        repo = "wiki/ノウハウWiki"
        self.gitignore(repo)
        for index in range(30 if self.scale == "full" else 3):
            self.generic(repo, f"notes/note_{index + 1:02d}.md",
                         f"# Note {index + 1}\n\n{sentence(self.rng)}\n",
                         category="utf8-nobom")
        for index in range(10 if self.scale == "full" else 1):
            text = f"{sentence(self.rng)}\n"
            self.generic(repo, f"notes/legacy_{index + 1:02d}.txt",
                         text, codec="cp932", category="cp932")
        for index in range(10 if self.scale == "full" else 1):
            self.record(repo, f"img/image_{index + 1:02d}.png", "binary",
                        b"\x89PNG\r\n\x1a\n\x00" + self.rng.randbytes(24))
        self.repos.append({
            "path": repo, "git": True, "registered_in": ["ws/〇〇開発.code-workspace"],
            "units": [], "categories": self.repo_categories(repo), "files": [],
            "expect": {}, "answer_limits": {},
        })

    def create_workspaces(self) -> None:
        workspace = self.output / "ws"
        wiki_path = (self.output / "wiki/ノウハウWiki").resolve().as_posix()
        text = f"""{{
  // Synthetic multi-root workspace.
  "folders": [
    {{ "name": "リポA", "path": "../src/リポA" }},
    {{ "path": "../src/リポB" }},
    {{ "name": "共通", "path": "../src/共通ライブラリ" }},
    /* Documentation is intentionally absolute. */
    {{ "name": "ノウハウWiki", "path": "{wiki_path}" }},
  ],
  "settings": {{
    "clangd.arguments": ["--compile-commands-dir=${{workspaceFolder:リポA}}"],
    "files.autoGuessEncoding": true,
    "[cpp]": {{ "files.encoding": "shiftjis" }},
  }},
}}
"""
        path_write(workspace / "〇〇開発.code-workspace", btext(text))
        other = """{
  "folders": [
    { "name": "もう一つのリポA", "path": "../other/リポA" },
    { "path": "../src/リポB" },
  ],
}
"""
        path_write(workspace / "✕✕開発.code-workspace", btext(other))

    def commit_repos(self) -> None:
        for path in ("src/リポA", "src/リポB", "src/共通ライブラリ",
                     "other/リポA", "wiki/ノウハウWiki"):
            repo = self.output / path
            env = os.environ.copy()
            env.update(GIT_ENV)
            self.git(repo, ["init", "-b", "main"], env)
            self.git(repo, ["config", "core.autocrlf", "false"], env)
            self.git(repo, ["config", "core.longpaths", "true"], env)
            self.git(repo, ["add", "-A"], env)
            self.git(repo, ["status", "--ignored", "--porcelain"], env)
            self.git(repo, ["commit", "-m", "Synthetic fixture"], env)
            tracked = set(filter(None, self.git(
                repo, ["ls-files"], env, text=True).splitlines()))
            self.tracked_after_commit[path] = tracked
            for relative in self.file_notes:
                prefix = path + "/"
                if relative.startswith(prefix):
                    rel = relative[len(prefix):]
                    self.file_notes[relative]["tracked"] = rel in tracked
        pending = self.pending_after_commit.get("src/リポB", set())
        for relative in pending:
            key = f"src/リポB/{relative}"
            data = b"// newly added\nint newly_added() { return 1; }\n"
            self.file_notes[key] = {
                "repo": "src/リポB", "relative": relative,
                "category": "special", "data": data,
                "projects": ["src/モジュール001/モジュール001.vcxproj"],
                "symbols": [], "tracked": False,
            }
            path_write(self.output / key, data)

    @staticmethod
    def git(repo: Path, args: list[str], env: dict[str, str],
            *, text: bool = False):
        result = subprocess.run(
            ["git", *args], cwd=repo, env=env, check=True,
            stdout=subprocess.PIPE, stderr=subprocess.PIPE,
            encoding="utf-8" if text else None,
        )
        if text:
            return result.stdout
        return result.stdout.decode("utf-8", "replace")

    def repo_categories(self, repo: str) -> dict[str, int]:
        counts: dict[str, int] = {}
        for note in self.file_notes.values():
            if note["repo"] == repo:
                counts[note["category"]] = counts.get(note["category"], 0) + 1
        return dict(sorted(counts.items()))

    def manifest_file(self, repo: str, relative: str, note: dict) -> dict:
        data = note["data"]
        key = f"{repo}/{relative}"
        value = {
            "path": relative,
            "category": note["category"],
            "tracked": note["tracked"],
            "projects": note["projects"],
            "symbols": note["symbols"],
            "decodes": decode_result(data),
            "has_81_9f": any(0x81 <= byte <= 0x9f for byte in data),
            "newline": newline_kind(data),
        }
        return value

    def write_manifest(self) -> None:
        for repo_info in self.repos:
            repo = repo_info["path"]
            repo_info["categories"] = self.repo_categories(repo)
            bulk = {"cp932", "utf8-nobom", "utf8-bom",
                    "utf8-nobom-no-utf8-flag"}
            files = []
            for note in self.file_notes.values():
                if note["repo"] != repo:
                    continue
                category = note["category"]
                relative = note["relative"]
                special = (
                    category not in bulk
                    or Path(relative).name in {"新規_未登録.cpp", "unused_header.h"}
                    or category == "generated"
                    or relative.startswith("old/")
                    or len(Path(relative).name) == 235
                )
                if special or relative.startswith("src/モジュール001/source_00"):
                    files.append(self.manifest_file(repo, relative, note))
            repo_info["files"] = sorted(files, key=lambda item: item["path"])
        by_repo = {}
        for repo in self.repos:
            path = repo["path"]
            count = sum(1 for p in (self.output / path).rglob("*")
                        if p.is_file() and ".git" not in p.parts)
            by_repo[path] = count
        all_files = sum(1 for p in self.output.rglob("*")
                        if p.is_file() and ".git" not in p.parts
                        and p.name != "expected.json")
        workspaces = [
            {
                "file": "ws/〇〇開発.code-workspace",
                "folders": [
                    {"name": "リポA", "path": "src/リポA", "kind": "repo"},
                    {"name": "", "path": "src/リポB", "kind": "repo"},
                    {"name": "共通", "path": "src/共通ライブラリ", "kind": "repo"},
                    {"name": "ノウハウWiki", "path": "wiki/ノウハウWiki",
                     "kind": "repo"},
                ],
                "traps": ["clangd.arguments --compile-commands-dir"],
            },
            {
                "file": "ws/✕✕開発.code-workspace",
                "folders": [
                    {"name": "もう一つのリポA", "path": "other/リポA",
                     "kind": "repo"},
                    {"name": "", "path": "src/リポB", "kind": "repo"},
                ],
                "traps": [],
            },
        ]
        manifest = {
            "fixture_version": VERSION,
            "scale": self.scale,
            "seed": self.seed,
            "totals": {"files": all_files, "by_repo": by_repo},
            "workspaces": workspaces,
            "repos": self.repos,
        }
        path_write(self.output / "expected.json",
                   (json.dumps(manifest, ensure_ascii=False, indent=2) + "\n")
                   .encode("utf-8"))

    def generate(self) -> None:
        self.prepare_repos()
        self.create_repo_b()
        self.create_repo_a()
        self.create_repo_a(other=True)
        self.create_common()
        self.create_sdk()
        self.create_wiki()
        self.create_workspaces()
        self.commit_repos()
        self.write_manifest()


def _remove_tree(path: Path) -> None:
    def onerror(function, target, _error) -> None:
        if not os.path.exists(target):
            return
        os.chmod(target, stat.S_IWRITE)
        function(target)
    shutil.rmtree(path, onerror=onerror)


def prepare_output(output: Path, force: bool) -> None:
    output = output.absolute()
    if output.exists():
        if not output.is_dir():
            raise SystemExit("output exists and is not a directory")
        has_marker = (output / MARKER).is_file() or (output / OLD_MARKER).is_file()
        if any(output.iterdir()):
            if not has_marker or not force:
                print("output is non-empty; refusing without fixture marker and --force",
                      file=sys.stderr)
                raise SystemExit(2)
            _remove_tree(output)
        elif has_marker:
            _remove_tree(output)
    output.mkdir(parents=True, exist_ok=True)


def main(argv: list[str] | None = None) -> int:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--out", required=True, type=Path)
    parser.add_argument("--scale", choices=("full", "small"), default="small")
    parser.add_argument("--seed", type=int, default=1)
    parser.add_argument("--force", action="store_true")
    args = parser.parse_args(argv)
    try:
        prepare_output(args.out, args.force)
        Fixture(args.out, args.scale, args.seed).generate()
    except (OSError, subprocess.CalledProcessError, RuntimeError) as error:
        print(f"generation failed: {error}", file=sys.stderr)
        return 1
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
