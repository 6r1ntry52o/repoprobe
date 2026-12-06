//! Lightweight C and C++ include-graph scanning.

use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::fs;
use std::path::{Component, Path, PathBuf};
use std::sync::Arc;
use std::time::UNIX_EPOCH;

const CACHE_FORMAT_VERSION: u32 = 1;
pub const MAX_INCLUDE_DEPTH: usize = 16;
const MAX_UNRESOLVED_SOURCES: usize = 20;

#[derive(Clone, Copy, Debug, Eq, Ord, PartialEq, PartialOrd, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DirectiveKind {
    Include,
    Import,
}

#[derive(Clone, Copy, Debug, Eq, Ord, PartialEq, PartialOrd, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum IncludeForm {
    Quoted,
    Angled,
    Macro,
    Malformed,
}

#[derive(Clone, Copy, Debug, Eq, Ord, PartialEq, PartialOrd, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum UnresolvedReason {
    Missing,
    MissingGenerated,
    Macro,
    NotUtf8,
    Malformed,
    UnsupportedImport,
    Unreadable,
    DepthLimit,
}

/// One recognized `#include` or `#import` directive.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct IncludeDirective {
    pub kind: DirectiveKind,
    pub form: IncludeForm,
    pub line: usize,
    pub name: Option<String>,
    pub raw_name: Vec<u8>,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum GeneratedClassification {
    Ordinary,
    Generated,
}

/// Arguments extracted from a compiler invocation.
#[derive(Clone, Debug, Default, Eq, PartialEq, Serialize, Deserialize)]
pub struct ParsedCompileArgs {
    pub include_directories: Vec<PathBuf>,
    pub is_clr: bool,
}

/// Input corresponding to one compile database entry.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct TranslationUnit {
    pub file: PathBuf,
    pub directory: PathBuf,
    pub arguments: Vec<String>,
    #[serde(default)]
    pub include_directories: Vec<PathBuf>,
    #[serde(default)]
    pub skip_directive_descent: Vec<PathBuf>,
}

impl TranslationUnit {
    pub fn new(
        file: impl Into<PathBuf>,
        directory: impl Into<PathBuf>,
        arguments: Vec<String>,
    ) -> Self {
        Self {
            file: file.into(),
            directory: directory.into(),
            arguments,
            include_directories: Vec::new(),
            skip_directive_descent: Vec::new(),
        }
    }

    pub fn with_include_directories(mut self, paths: impl IntoIterator<Item = PathBuf>) -> Self {
        self.include_directories.extend(paths);
        self
    }

    pub fn with_skip_directive_descent(mut self, paths: impl IntoIterator<Item = PathBuf>) -> Self {
        self.skip_directive_descent.extend(paths);
        self
    }
}

#[derive(Clone, Debug, Default, Eq, PartialEq, Serialize, Deserialize)]
pub struct IncludeScanRequest {
    pub roots: Vec<PathBuf>,
    pub translation_units: Vec<TranslationUnit>,
    pub cache_dir: PathBuf,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct UnresolvedSource {
    pub from: PathBuf,
    pub line: usize,
    pub translation_unit: PathBuf,
    pub kind: DirectiveKind,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct UnresolvedInclude {
    pub name: String,
    pub reason: UnresolvedReason,
    pub occurrences: usize,
    pub sources: Vec<UnresolvedSource>,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct TranslationUnitScan {
    pub translation_unit: PathBuf,
    pub include_directories: Vec<PathBuf>,
    pub is_clr: bool,
    pub files: Vec<PathBuf>,
    pub unresolved: Vec<UnresolvedInclude>,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct UnreadableFile {
    pub path: PathBuf,
    pub error: String,
}

#[derive(Clone, Debug, Default, Eq, PartialEq, Serialize, Deserialize)]
pub struct IncludeScan {
    pub roots: Vec<PathBuf>,
    pub analysed_files: Vec<PathBuf>,
    pub translation_units: Vec<TranslationUnitScan>,
    pub unresolved: Vec<UnresolvedInclude>,
    pub import_containing_files: Vec<PathBuf>,
    pub macro_count: usize,
    pub unreadable_files: Vec<UnreadableFile>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
struct DirectiveCache {
    format_version: u32,
    files: BTreeMap<String, CachedDirectives>,
}

impl Default for DirectiveCache {
    fn default() -> Self {
        Self {
            format_version: CACHE_FORMAT_VERSION,
            files: BTreeMap::new(),
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
struct CachedDirectives {
    path: PathBuf,
    length: u64,
    modified_ns: u128,
    directives: Vec<IncludeDirective>,
}

/// Extract include and import directives without requiring the rest of the file to be UTF-8.
///
/// Block comments can span lines. For preprocessing purposes a `/*` inside a string is treated
/// as a comment delimiter, as is permitted by the scanner's deliberately simple line parser.
pub fn parse_directives(bytes: &[u8]) -> Vec<IncludeDirective> {
    let mut directives = Vec::new();
    let mut in_block_comment = false;
    for (index, line) in bytes.split(|byte| *byte == b'\n').enumerate() {
        let line = strip_block_comments(line, &mut in_block_comment);
        let mut cursor = 0;
        skip_horizontal_space(&line, &mut cursor);
        if line.get(cursor) != Some(&b'#') {
            continue;
        }
        cursor += 1;
        skip_horizontal_space(&line, &mut cursor);
        let keyword_start = cursor;
        while line
            .get(cursor)
            .is_some_and(|byte| byte.is_ascii_alphanumeric() || *byte == b'_')
        {
            cursor += 1;
        }
        if cursor == keyword_start {
            continue;
        }
        let keyword = &line[keyword_start..cursor];
        if eq_ascii_case(keyword, b"include_next") {
            continue;
        }
        let kind = if eq_ascii_case(keyword, b"include") {
            DirectiveKind::Include
        } else if eq_ascii_case(keyword, b"import") {
            DirectiveKind::Import
        } else {
            continue;
        };
        skip_horizontal_space(&line, &mut cursor);
        let remainder = &line[cursor..];
        let (form, raw_name) = if let Some((delimiter, opposite)) =
            remainder.first().and_then(|first| match first {
                b'"' => Some((b'"', b'"')),
                b'<' => Some((b'<', b'>')),
                _ => None,
            }) {
            debug_assert!(delimiter == b'"' || delimiter == b'<');
            match remainder[1..].iter().position(|byte| *byte == opposite) {
                Some(end) => (
                    if delimiter == b'"' {
                        IncludeForm::Quoted
                    } else {
                        IncludeForm::Angled
                    },
                    remainder[1..end + 1].to_vec(),
                ),
                None => (IncludeForm::Malformed, remainder[1..].to_vec()),
            }
        } else {
            let end = remainder
                .iter()
                .position(|byte| byte.is_ascii_whitespace())
                .unwrap_or(remainder.len());
            if end == 0 {
                (IncludeForm::Malformed, Vec::new())
            } else {
                (IncludeForm::Macro, remainder[..end].to_vec())
            }
        };
        directives.push(IncludeDirective {
            kind,
            form,
            line: index + 1,
            name: std::str::from_utf8(&raw_name).ok().map(str::to_owned),
            raw_name,
        });
    }
    directives
}

/// Classify generated names whose status does not depend on repository IDL stems.
pub fn classify_generated_name(name: &str) -> GeneratedClassification {
    let lower = name.replace('\\', "/").to_ascii_lowercase();
    let basename = lower.rsplit('/').next().unwrap_or(&lower);
    if basename.ends_with(".tlh") || basename.ends_with(".tli") || basename == "dlldata.c" {
        GeneratedClassification::Generated
    } else {
        GeneratedClassification::Ordinary
    }
}

pub fn is_generated_name(name: &str) -> bool {
    classify_generated_name(name) == GeneratedClassification::Generated
}

/// Parse MSVC/GNU/clang include options and relative paths against the compile entry directory.
pub fn parse_compile_args(directory: &Path, arguments: &[String]) -> ParsedCompileArgs {
    let mut parsed = ParsedCompileArgs::default();
    let mut index = 0;
    while index < arguments.len() {
        let argument = arguments[index].trim_matches('"');
        let lower = argument.to_ascii_lowercase();
        if lower == "/clr" || lower.starts_with("/clr:") {
            parsed.is_clr = true;
        }
        let (value, consumed) = include_argument_value(arguments, index);
        if let Some(value) = value {
            let value = value.trim_matches('"');
            if !value.is_empty() {
                parsed
                    .include_directories
                    .push(resolve_relative(directory, value));
            }
            index += consumed;
        }
        index += 1;
    }
    deduplicate_paths(&mut parsed.include_directories);
    parsed
}

/// Scan all translation-unit include closures.
pub fn scan_include_closure(
    roots: &[PathBuf],
    translation_units: &[TranslationUnit],
    cache_dir: &Path,
) -> Result<IncludeScan> {
    Ok(
        scan_include_closure_groups(roots, &[translation_units.to_vec()], cache_dir)?
            .pop()
            .expect("single scan group"),
    )
}

/// Scan groups of translation units while sharing caches across the entire run.
pub fn scan_include_closure_groups(
    roots: &[PathBuf],
    translation_unit_groups: &[Vec<TranslationUnit>],
    cache_dir: &Path,
) -> Result<Vec<IncludeScan>> {
    fs::create_dir_all(cache_dir)
        .with_context(|| format!("cannot create include cache {}", cache_dir.display()))?;
    let cache_path = cache_dir.join("include-directives.json");
    let mut cache: DirectiveCache = fs::read(&cache_path)
        .ok()
        .and_then(|bytes| serde_json::from_slice(&bytes).ok())
        .filter(|cache: &DirectiveCache| cache.format_version == CACHE_FORMAT_VERSION)
        .unwrap_or_default();
    let mut cache_dirty = false;
    let mut run_cache = ScanRunCache::default();
    let mut closure_cache = BTreeMap::new();
    let mut scans = Vec::with_capacity(translation_unit_groups.len());

    for translation_units in translation_unit_groups {
        let mut result = IncludeScan {
            roots: roots.iter().map(|path| normalize_path(path)).collect(),
            ..IncludeScan::default()
        };
        let mut all_files = BTreeMap::new();
        let mut all_imports = BTreeMap::new();
        let mut all_unreadable = BTreeMap::new();
        let mut aggregate = BTreeMap::new();
        let mut global_macros = 0;

        for unit in translation_units {
            let directory = if unit.directory.is_absolute() {
                normalize_path(&unit.directory)
            } else {
                resolve_path(Path::new("."), &unit.directory)
            };
            let arguments = unit
                .arguments
                .iter()
                .map(String::as_str)
                .collect::<Vec<_>>();
            let mut parsed_args = parse_compile_args(
                &directory,
                &arguments
                    .iter()
                    .map(|argument| argument.to_string())
                    .collect::<Vec<_>>(),
            );
            parsed_args.include_directories.extend(
                unit.include_directories
                    .iter()
                    .map(|path| resolve_relative(&directory, path)),
            );
            deduplicate_paths(&mut parsed_args.include_directories);
            let mut skip_directive_descent = unit
                .skip_directive_descent
                .iter()
                .map(|path| resolve_relative(&directory, path))
                .collect::<Vec<_>>();
            deduplicate_paths(&mut skip_directive_descent);
            let source = resolve_relative(&directory, &unit.file);
            let closure_key = ClosureKey {
                source: path_key(&source),
                include_directories: parsed_args
                    .include_directories
                    .iter()
                    .map(|path| path_key(path))
                    .collect(),
                skip_directive_descent: skip_directive_descent
                    .iter()
                    .map(|path| path_key(path))
                    .collect(),
            };
            let closure = if let Some(cached) = closure_cache.get(&closure_key) {
                Arc::clone(cached)
            } else {
                let closure = Arc::new(scan_one_closure(
                    &source,
                    &parsed_args.include_directories,
                    &skip_directive_descent,
                    &mut cache,
                    &mut cache_dirty,
                    &mut run_cache,
                ));
                closure_cache.insert(closure_key, Arc::clone(&closure));
                closure
            };
            for file in &closure.files {
                all_files.insert(path_key(file), file.clone());
            }
            for file in &closure.import_containing_files {
                all_imports.insert(path_key(file), file.clone());
            }
            for unreadable in &closure.unreadable_files {
                add_unreadable(
                    &mut all_unreadable,
                    unreadable.path.clone(),
                    unreadable.error.clone(),
                );
            }

            let mut unit_unresolved = UnresolvedAccumulator::default();
            for issue in &closure.unresolved {
                unit_unresolved.add(
                    issue.name.clone(),
                    issue.reason,
                    &issue.from,
                    issue.line,
                    &source,
                    issue.kind,
                );
                aggregate_unresolved(
                    &mut aggregate,
                    issue.name.clone(),
                    issue.reason,
                    &issue.from,
                    issue.line,
                    &source,
                    issue.kind,
                );
            }
            global_macros += closure.macro_count;
            result.translation_units.push(TranslationUnitScan {
                translation_unit: source,
                include_directories: parsed_args.include_directories,
                is_clr: parsed_args.is_clr,
                files: closure.files.clone(),
                unresolved: unit_unresolved.finish(),
            });
        }

        result.analysed_files = all_files.into_values().collect();
        result.import_containing_files = all_imports.into_values().collect();
        result.unreadable_files = all_unreadable.into_values().collect();
        result.unresolved = aggregate
            .into_iter()
            .map(|((name, reason), value)| UnresolvedInclude {
                name,
                reason,
                occurrences: value.occurrences,
                sources: value.sources,
            })
            .collect();
        result.macro_count = global_macros;
        scans.push(result);
    }

    if cache_dirty {
        crate::storage::write_json_atomic_if_changed(&cache_path, &cache)?;
    }
    Ok(scans)
}

#[derive(Default)]
struct ScanRunCache {
    metadata: BTreeMap<String, std::result::Result<fs::Metadata, String>>,
    directives: BTreeMap<String, std::result::Result<Arc<Vec<IncludeDirective>>, String>>,
    resolutions: BTreeMap<String, Option<PathBuf>>,
}

#[derive(Clone, Debug, Eq, Ord, PartialEq, PartialOrd)]
struct ClosureKey {
    source: String,
    include_directories: Vec<String>,
    skip_directive_descent: Vec<String>,
}

#[derive(Default)]
struct ClosureScan {
    files: Vec<PathBuf>,
    unresolved: Vec<ClosureIssue>,
    import_containing_files: Vec<PathBuf>,
    unreadable_files: Vec<UnreadableFile>,
    macro_count: usize,
}

struct ClosureIssue {
    name: String,
    reason: UnresolvedReason,
    from: PathBuf,
    line: usize,
    kind: DirectiveKind,
}

fn scan_one_closure(
    source: &Path,
    include_directories: &[PathBuf],
    skip_directive_descent: &[PathBuf],
    cache: &mut DirectiveCache,
    cache_dirty: &mut bool,
    run_cache: &mut ScanRunCache,
) -> ClosureScan {
    let mut closure = ClosureScan::default();
    let mut queue = VecDeque::from([(normalize_path(source), 0)]);
    let mut visited = BTreeSet::new();
    let mut files = BTreeMap::new();
    let mut imports = BTreeMap::new();
    let mut unreadable = BTreeMap::new();

    while let Some((path, depth)) = queue.pop_front() {
        let key = path_key(&path);
        if !visited.insert(key.clone()) {
            continue;
        }
        let metadata = match cached_metadata(&path, run_cache) {
            Ok(metadata) => metadata,
            Err(error) => {
                add_unreadable(&mut unreadable, path, error);
                continue;
            }
        };
        if !metadata.is_file() {
            add_unreadable(
                &mut unreadable,
                path,
                "path is not a regular file".to_owned(),
            );
            continue;
        }
        files.insert(key.clone(), path.clone());
        if should_skip_directive_descent(&path, skip_directive_descent) {
            continue;
        }
        let directives = match cached_directives(&path, &metadata, cache, cache_dirty, run_cache) {
            Ok(directives) => directives,
            Err(error) => {
                add_unreadable(&mut unreadable, path.clone(), error);
                continue;
            }
        };
        for directive in directives.iter() {
            if directive.kind == DirectiveKind::Import {
                imports.insert(key.clone(), path.clone());
            }
            if directive.kind == DirectiveKind::Import && is_unsupported_import(&directive.raw_name)
            {
                closure.unresolved.push(ClosureIssue {
                    name: printable_name(&directive.raw_name),
                    reason: UnresolvedReason::UnsupportedImport,
                    from: path.clone(),
                    line: directive.line,
                    kind: DirectiveKind::Import,
                });
                continue;
            }
            let unresolved = match directive.form {
                IncludeForm::Macro => {
                    closure.macro_count += 1;
                    Some((printable_name(&directive.raw_name), UnresolvedReason::Macro))
                }
                IncludeForm::Malformed => Some((
                    printable_name(&directive.raw_name),
                    UnresolvedReason::Malformed,
                )),
                IncludeForm::Quoted | IncludeForm::Angled => {
                    if directive.name.is_none() {
                        Some((
                            printable_name(&directive.raw_name),
                            UnresolvedReason::NotUtf8,
                        ))
                    } else {
                        let name = directive.name.as_deref().expect("UTF-8 checked above");
                        if depth >= MAX_INCLUDE_DEPTH {
                            Some((name.to_owned(), UnresolvedReason::DepthLimit))
                        } else if let Some(found) = cached_resolve_include(
                            name,
                            directive.form,
                            &path,
                            include_directories,
                            run_cache,
                        ) {
                            queue.push_back((found, depth + 1));
                            None
                        } else {
                            let reason = if directive.kind == DirectiveKind::Import
                                || is_generated_name(name)
                            {
                                UnresolvedReason::MissingGenerated
                            } else {
                                UnresolvedReason::Missing
                            };
                            Some((name.to_owned(), reason))
                        }
                    }
                }
            };
            if let Some((name, reason)) = unresolved {
                closure.unresolved.push(ClosureIssue {
                    name,
                    reason,
                    from: path.clone(),
                    line: directive.line,
                    kind: directive.kind,
                });
            }
        }
    }
    closure.files = files.into_values().collect();
    closure.import_containing_files = imports.into_values().collect();
    closure.unreadable_files = unreadable.into_values().collect();
    closure
}

pub fn scan_includes(request: &IncludeScanRequest) -> Result<IncludeScan> {
    scan_include_closure(
        &request.roots,
        &request.translation_units,
        &request.cache_dir,
    )
}

fn strip_block_comments(line: &[u8], in_block: &mut bool) -> Vec<u8> {
    let mut output = Vec::with_capacity(line.len());
    let mut cursor = 0;
    while cursor < line.len() {
        if *in_block {
            if line.get(cursor..cursor + 2) == Some(b"*/") {
                *in_block = false;
                cursor += 2;
            } else {
                cursor += 1;
            }
        } else if line.get(cursor..cursor + 2) == Some(b"/*") {
            *in_block = true;
            cursor += 2;
        } else if line.get(cursor..cursor + 2) == Some(b"//") {
            break;
        } else {
            output.push(line[cursor]);
            cursor += 1;
        }
    }
    output
}

fn skip_horizontal_space(bytes: &[u8], cursor: &mut usize) {
    while bytes
        .get(*cursor)
        .is_some_and(|byte| matches!(byte, b' ' | b'\t' | b'\r'))
    {
        *cursor += 1;
    }
}

fn eq_ascii_case(value: &[u8], expected: &[u8]) -> bool {
    value.eq_ignore_ascii_case(expected)
}

fn is_unsupported_import(raw: &[u8]) -> bool {
    let text = String::from_utf8_lossy(raw);
    let lower = text.to_ascii_lowercase();
    lower.starts_with("progid:")
        || lower.starts_with("libid:")
        || lower.starts_with("progid(")
        || lower.starts_with("libid(")
}

fn include_argument_value(arguments: &[String], index: usize) -> (Option<String>, usize) {
    let current = arguments[index].trim_matches('"');
    let lower = current.to_ascii_lowercase();
    if ["/interface", "/internalpartition", "/ifcoutput"]
        .iter()
        .any(|option| lower.starts_with(option))
    {
        return (None, 0);
    }
    let attached_case_insensitive_msvc = ["/external:i", "/imsvc"]
        .iter()
        .find(|prefix| lower.starts_with(**prefix) && lower.len() > prefix.len());
    let attached_uppercase_msvc = (current.starts_with("/I") && current.len() > 2).then_some("/I");
    let attached_gnu = ["-isystem", "-imsvc", "-I"]
        .iter()
        .find(|prefix| current.starts_with(**prefix) && current.len() > prefix.len());
    if let Some(prefix) = attached_case_insensitive_msvc
        .or(attached_uppercase_msvc.as_ref())
        .or(attached_gnu)
    {
        let mut value = &current[prefix.len()..];
        if value.starts_with('=') {
            value = &value[1..];
        }
        return (Some(value.to_owned()), 0);
    }
    if current == "/I"
        || matches!(lower.as_str(), "/external:i" | "/imsvc")
        || matches!(current, "-I" | "-isystem" | "-imsvc")
    {
        return (
            arguments
                .get(index + 1)
                .map(|next| next.trim_matches('"').to_owned()),
            usize::from(index + 1 < arguments.len()),
        );
    }
    (None, 0)
}

fn resolve_relative(directory: &Path, value: impl AsRef<Path>) -> PathBuf {
    let value = value.as_ref();
    if value.is_absolute() {
        normalize_path(value)
    } else {
        normalize_path(&directory.join(value))
    }
}

fn normalize_path(path: &Path) -> PathBuf {
    let mut result = PathBuf::new();
    for component in path.components() {
        match component {
            Component::CurDir => {}
            Component::ParentDir => {
                result.pop();
            }
            other => result.push(other.as_os_str()),
        }
    }
    result
}

fn resolve_path(directory: &Path, value: impl AsRef<Path>) -> PathBuf {
    resolve_relative(directory, value)
}

fn path_with_include_separators(base: &Path, name: &str) -> PathBuf {
    let value = name.replace('\\', std::path::MAIN_SEPARATOR_STR);
    base.join(value)
}

fn deduplicate_paths(paths: &mut Vec<PathBuf>) {
    let mut seen = BTreeSet::new();
    paths.retain(|path| seen.insert(path_key(path)));
}

fn cached_metadata(
    path: &Path,
    run_cache: &mut ScanRunCache,
) -> std::result::Result<fs::Metadata, String> {
    let key = path_key(path);
    run_cache
        .metadata
        .entry(key)
        .or_insert_with(|| {
            fs::metadata(path)
                .map_err(|error| format!("cannot inspect {}: {error}", path.display()))
        })
        .clone()
}

fn cached_directives(
    path: &Path,
    metadata: &fs::Metadata,
    cache: &mut DirectiveCache,
    dirty: &mut bool,
    run_cache: &mut ScanRunCache,
) -> std::result::Result<Arc<Vec<IncludeDirective>>, String> {
    let key = path_key(path);
    if let Some(cached) = run_cache.directives.get(&key) {
        return cached.clone();
    }
    let result = load_directives(path, metadata, cache, dirty)
        .map(Arc::new)
        .map_err(|error| error.to_string());
    run_cache.directives.insert(key, result.clone());
    result
}

fn cached_resolve_include(
    name: &str,
    form: IncludeForm,
    from: &Path,
    include_directories: &[PathBuf],
    run_cache: &mut ScanRunCache,
) -> Option<PathBuf> {
    let mut key_parts = vec![path_key(from), format!("{form:?}"), name.replace('\\', "/")];
    key_parts.extend(
        include_directories
            .iter()
            .map(|directory| path_key(directory)),
    );
    let key = key_parts.join("\0");
    if let Some(found) = run_cache.resolutions.get(&key) {
        return found.clone();
    }

    let mut candidates = Vec::new();
    if form == IncludeForm::Quoted
        && let Some(parent) = from.parent()
    {
        candidates.push(path_with_include_separators(parent, name));
    }
    candidates.extend(
        include_directories
            .iter()
            .map(|directory| path_with_include_separators(directory, name)),
    );
    let found = candidates.into_iter().find_map(|candidate| {
        let is_file =
            cached_metadata(&candidate, run_cache).is_ok_and(|metadata| metadata.is_file());
        is_file.then(|| normalize_path(&candidate))
    });
    run_cache.resolutions.insert(key, found.clone());
    found
}

fn should_skip_directive_descent(path: &Path, configured_roots: &[PathBuf]) -> bool {
    let file_key = path_key(path);
    if configured_roots
        .iter()
        .any(|root| path_is_under(&file_key, root))
    {
        return true;
    }
    let components = path
        .components()
        .map(|component| component.as_os_str().to_string_lossy().to_ascii_lowercase())
        .collect::<Vec<_>>();
    if components
        .iter()
        .any(|component| component == "windows kits")
    {
        return true;
    }
    if components
        .iter()
        .any(|component| component.starts_with("microsoft visual studio"))
    {
        return true;
    }
    components.windows(4).any(|window| {
        window[0] == "lib"
            && window[1] == "clang"
            && window[2]
                .chars()
                .next()
                .is_some_and(|character| character.is_ascii_digit())
            && window[3] == "include"
    })
}

fn path_is_under(file_key: &str, root: &Path) -> bool {
    let root_key = path_key(root);
    file_key == root_key
        || file_key
            .strip_prefix(&root_key)
            .is_some_and(|suffix| root_key.ends_with('/') || suffix.starts_with('/'))
}

fn load_directives(
    path: &Path,
    metadata: &fs::Metadata,
    cache: &mut DirectiveCache,
    dirty: &mut bool,
) -> Result<Vec<IncludeDirective>> {
    let key = path_key(path);
    let modified_ns = modified_ns(metadata);
    if let Some(cached) = cache.files.get(&key)
        && cached.length == metadata.len()
        && cached.modified_ns == modified_ns
    {
        return Ok(cached.directives.clone());
    }
    #[cfg(test)]
    DIRECTIVE_FILE_READ_COUNT.with(|count| count.set(count.get() + 1));
    let bytes = fs::read(path).with_context(|| format!("cannot read {}", path.display()))?;
    let directives = parse_directives(&bytes);
    cache.files.insert(
        key,
        CachedDirectives {
            path: path.to_owned(),
            length: metadata.len(),
            modified_ns,
            directives: directives.clone(),
        },
    );
    *dirty = true;
    Ok(directives)
}

#[cfg(test)]
thread_local! {
    static DIRECTIVE_FILE_READ_COUNT: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

fn modified_ns(metadata: &fs::Metadata) -> u128 {
    metadata
        .modified()
        .ok()
        .and_then(|time| time.duration_since(UNIX_EPOCH).ok())
        .map_or(0, |duration| duration.as_nanos())
}

fn path_key(path: &Path) -> String {
    path.to_string_lossy()
        .replace('\\', "/")
        .to_ascii_lowercase()
}

fn printable_name(raw: &[u8]) -> String {
    if let Ok(name) = std::str::from_utf8(raw) {
        return name.to_owned();
    }
    raw.iter().map(|byte| format!("\\x{byte:02x}")).collect()
}

fn add_unreadable(files: &mut BTreeMap<String, UnreadableFile>, path: PathBuf, error: String) {
    files
        .entry(path_key(&path))
        .or_insert(UnreadableFile { path, error });
}

#[derive(Default)]
struct UnresolvedAccumulator {
    values: BTreeMap<(String, UnresolvedReason), AccumulatedUnresolved>,
}

#[derive(Default)]
struct AccumulatedUnresolved {
    occurrences: usize,
    sources: Vec<UnresolvedSource>,
    source_keys: BTreeSet<(String, String, usize)>,
}

impl UnresolvedAccumulator {
    fn add(
        &mut self,
        name: String,
        reason: UnresolvedReason,
        from: &Path,
        line: usize,
        translation_unit: &Path,
        kind: DirectiveKind,
    ) {
        let entry = self.values.entry((name, reason)).or_default();
        entry.occurrences += 1;
        let source_key = (path_key(from), path_key(translation_unit), line);
        if entry.source_keys.insert(source_key) && entry.sources.len() < MAX_UNRESOLVED_SOURCES {
            entry.sources.push(UnresolvedSource {
                from: from.to_owned(),
                line,
                translation_unit: translation_unit.to_owned(),
                kind,
            });
        }
    }

    fn finish(self) -> Vec<UnresolvedInclude> {
        self.values
            .into_iter()
            .map(|((name, reason), value)| UnresolvedInclude {
                name,
                reason,
                occurrences: value.occurrences,
                sources: value.sources,
            })
            .collect()
    }
}

fn aggregate_unresolved(
    aggregate: &mut BTreeMap<(String, UnresolvedReason), AccumulatedUnresolved>,
    name: String,
    reason: UnresolvedReason,
    from: &Path,
    line: usize,
    translation_unit: &Path,
    kind: DirectiveKind,
) {
    let entry = aggregate.entry((name, reason)).or_default();
    entry.occurrences += 1;
    let source_key = (path_key(from), path_key(translation_unit), line);
    if entry.source_keys.insert(source_key) && entry.sources.len() < MAX_UNRESOLVED_SOURCES {
        entry.sources.push(UnresolvedSource {
            from: from.to_owned(),
            line,
            translation_unit: translation_unit.to_owned(),
            kind,
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn extracts_directives_and_ignores_comments_and_include_next() {
        let bytes = br#"
/* #include "comment.h"
   continued */
  # include "quote.h"
#include <angled.h>
# import "import.h"
#include_next <next.h>
#include HEADER_NAME
"#;
        let directives = parse_directives(bytes);
        assert_eq!(directives.len(), 4);
        assert_eq!(directives[0].name.as_deref(), Some("quote.h"));
        assert_eq!(directives[0].form, IncludeForm::Quoted);
        assert_eq!(directives[1].name.as_deref(), Some("angled.h"));
        assert_eq!(directives[1].form, IncludeForm::Angled);
        assert_eq!(directives[2].kind, DirectiveKind::Import);
        assert_eq!(directives[3].form, IncludeForm::Macro);
    }

    #[test]
    fn invalid_utf8_only_affects_delimited_name() {
        let bytes = b"\xff in unrelated bytes\n#include <bad\xffname.h>\n#include \"valid.h\"\n";
        let directives = parse_directives(bytes);
        assert_eq!(directives.len(), 2);
        assert_eq!(directives[0].name, None);
        assert_eq!(directives[0].raw_name, b"bad\xffname.h");
        assert_eq!(directives[1].name.as_deref(), Some("valid.h"));
    }

    #[test]
    fn line_comment_does_not_open_block_comment_state() {
        let directives = parse_directives(b"// see http://example.test/*\n#include \"after.h\"\n");
        assert_eq!(directives.len(), 1);
        assert_eq!(directives[0].name.as_deref(), Some("after.h"));
    }

    #[test]
    fn extracts_import_file_and_type_library_forms() {
        let directives =
            parse_directives(b"#import \"quoted.tlb\"\n#import <angled.tlb>\n#import libid:0123\n");
        assert_eq!(directives.len(), 3);
        assert_eq!(directives[0].form, IncludeForm::Quoted);
        assert_eq!(directives[1].form, IncludeForm::Angled);
        assert_eq!(directives[2].form, IncludeForm::Macro);
        assert!(
            directives
                .iter()
                .all(|directive| directive.kind == DirectiveKind::Import)
        );
    }

    #[test]
    fn invalid_utf8_name_is_unresolved_without_decoding_file_encoding() {
        let temp = tempfile::tempdir().unwrap();
        let source = temp.path().join("unit.cpp");
        fs::write(
            &source,
            b"\xff\xfe unrelated\n#include <missing\xffname.h>\n",
        )
        .unwrap();
        let scan = scan_include_closure(
            &[temp.path().to_owned()],
            &[TranslationUnit::new(source, temp.path(), Vec::new())],
            &temp.path().join("cache"),
        )
        .unwrap();
        assert_eq!(scan.unresolved.len(), 1);
        assert_eq!(scan.unresolved[0].reason, UnresolvedReason::NotUtf8);
        assert!(scan.unresolved[0].name.contains(r"\xff"));
    }

    #[test]
    fn unsupported_imports_are_skipped_without_marking_file_unreadable() {
        let temp = tempfile::tempdir().unwrap();
        let source = temp.path().join("unit.cpp");
        fs::write(
            &source,
            b"#import \"progid:Example.Library.1\"\n#import \"ordinary.h\"\n",
        )
        .unwrap();
        let scan = scan_include_closure(
            &[temp.path().to_owned()],
            &[TranslationUnit::new(
                source.clone(),
                temp.path(),
                Vec::new(),
            )],
            &temp.path().join("cache"),
        )
        .unwrap();
        assert_eq!(scan.unresolved.len(), 2);
        assert!(
            scan.unresolved
                .iter()
                .any(|item| item.reason == UnresolvedReason::UnsupportedImport)
        );
        assert!(
            scan.unresolved
                .iter()
                .any(|item| item.reason == UnresolvedReason::MissingGenerated)
        );
        assert_eq!(scan.import_containing_files.len(), 1);
        assert!(scan.unreadable_files.is_empty());
    }

    #[test]
    fn resolves_quote_first_and_accepts_both_separators() {
        let temp = tempfile::tempdir().unwrap();
        let source_dir = temp.path().join("src");
        let include_dir = temp.path().join("include");
        fs::create_dir_all(source_dir.join("sub")).unwrap();
        fs::create_dir_all(include_dir.join("sub")).unwrap();
        fs::write(source_dir.join("sub").join("choice.h"), "// quote").unwrap();
        fs::write(include_dir.join("sub").join("choice.h"), "// include").unwrap();
        let source = source_dir.join("unit.cpp");
        fs::write(
            &source,
            b"#include \"sub\\\\choice.h\"\n#include <sub/choice.h>\n",
        )
        .unwrap();
        let unit = TranslationUnit::new(
            source.clone(),
            source_dir.clone(),
            vec![format!("-I{}", include_dir.display())],
        );
        let scan = scan_include_closure(
            &[temp.path().to_owned()],
            &[unit],
            &temp.path().join("cache"),
        )
        .unwrap();
        assert_eq!(scan.translation_units[0].files.len(), 3);
        assert!(
            scan.translation_units[0]
                .files
                .iter()
                .any(|path| { path.ends_with(Path::new("src").join("sub").join("choice.h")) })
        );
        assert!(
            scan.translation_units[0]
                .files
                .iter()
                .any(|path| { path.ends_with(Path::new("include").join("sub").join("choice.h")) })
        );
    }

    #[test]
    fn classifies_generated_include_names() {
        assert_eq!(
            classify_generated_name(r"generated\config.tlh"),
            GeneratedClassification::Generated
        );
        assert!(is_generated_name("dlldata.c"));
        assert!(is_generated_name(r"out\thing.tli"));
        assert_eq!(
            classify_generated_name(r"generated\config.h"),
            GeneratedClassification::Ordinary
        );
    }

    #[test]
    fn parses_supported_include_and_clr_arguments() {
        let root = Path::new(r"C:\work");
        let parsed = parse_compile_args(
            root,
            &[
                "/external:Iexternal".into(),
                "-I".into(),
                "include".into(),
                "-isystemsystem".into(),
                "/imsvc".into(),
                "msvc".into(),
                "/IMSVCattached".into(),
                "-Ianother".into(),
                "/clr:netcore".into(),
            ],
        );
        assert_eq!(parsed.include_directories.len(), 6);
        assert!(parsed.is_clr);
        assert_eq!(
            parsed.include_directories[0],
            Path::new(r"C:\work\external")
        );
    }

    #[test]
    fn msvc_include_attached_and_separate_forms_are_case_sensitive() {
        let root = Path::new(r"C:\work");
        let parsed = parse_compile_args(
            root,
            &[
                "/Iupper".into(),
                "/I".into(),
                "separate".into(),
                "/iwrong".into(),
                "/i".into(),
                "also-wrong".into(),
                "/interface".into(),
                "/Interfaceoption".into(),
                "/internalPartition".into(),
                "/InternalPartition:value".into(),
                "/ifcOutput".into(),
                "/IFCOutputfile".into(),
                "/EXTERNAL:Iexternal".into(),
                "/IMSVCmsvc-attached".into(),
            ],
        );
        assert_eq!(
            parsed.include_directories,
            [
                Path::new(r"C:\work\upper"),
                Path::new(r"C:\work\separate"),
                Path::new(r"C:\work\external"),
                Path::new(r"C:\work\msvc-attached"),
            ]
        );
    }

    #[test]
    fn recognized_toolchain_headers_are_counted_but_not_descended() {
        let temp = tempfile::tempdir().unwrap();
        let source = temp.path().join("unit.cpp");
        let sdk = temp
            .path()
            .join("Program Files")
            .join("Windows Kits")
            .join("10")
            .join("Include")
            .join("sdk.h");
        fs::create_dir_all(sdk.parent().unwrap()).unwrap();
        fs::write(&source, b"#include \"sdk.h\"\n").unwrap();
        fs::write(&sdk, b"#include \"not-visited.h\"\n").unwrap();
        let unit = TranslationUnit::new(source, temp.path(), Vec::new())
            .with_include_directories([sdk.parent().unwrap().to_owned()]);
        let scan = scan_include_closure(
            &[temp.path().to_owned()],
            &[unit],
            &temp.path().join("cache"),
        )
        .unwrap();
        assert_eq!(scan.translation_units[0].files.len(), 2);
        assert!(scan.unresolved.is_empty());
    }

    #[test]
    fn configured_skip_root_is_counted_but_not_descended() {
        let temp = tempfile::tempdir().unwrap();
        let source = temp.path().join("unit.cpp");
        let configured_root = temp.path().join("SDK").join("Headers");
        let header = configured_root.join("sdk.h");
        fs::create_dir_all(&configured_root).unwrap();
        fs::write(&source, b"#include \"sdk.h\"\n").unwrap();
        fs::write(&header, b"#include \"not-visited.h\"\n").unwrap();
        let unit = TranslationUnit::new(source, temp.path(), Vec::new())
            .with_include_directories([configured_root.clone()])
            .with_skip_directive_descent([configured_root]);
        let scan = scan_include_closure(
            &[temp.path().to_owned()],
            &[unit],
            &temp.path().join("cache"),
        )
        .unwrap();
        assert_eq!(scan.translation_units[0].files.len(), 2);
        assert!(scan.translation_units[0].files.contains(&header));
        assert!(scan.unresolved.is_empty());
    }

    #[test]
    fn grouped_scans_share_directive_file_reads_across_groups() {
        let temp = tempfile::tempdir().unwrap();
        let source = temp.path().join("unit.cpp");
        fs::write(&source, b"#include \"missing.h\"\n").unwrap();
        let unit = TranslationUnit::new(source, temp.path(), Vec::new());
        DIRECTIVE_FILE_READ_COUNT.with(|count| count.set(0));

        let scans = scan_include_closure_groups(
            &[temp.path().to_owned()],
            &[vec![unit.clone()], vec![unit.clone()]],
            &temp.path().join("cache"),
        )
        .unwrap();

        assert_eq!(
            DIRECTIVE_FILE_READ_COUNT.with(std::cell::Cell::get),
            1,
            "the shared directive cache must read the source only once"
        );
        assert_eq!(scans.len(), 2);
        assert_eq!(scans[0], scans[1]);
        assert_eq!(scans[0].translation_units.len(), 1);
        assert_eq!(scans[0].analysed_files.len(), 1);
        assert_eq!(scans[0].unresolved.len(), 1);
        assert_eq!(scans[0].unresolved[0].occurrences, 1);
    }
}
