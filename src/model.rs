use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::path::PathBuf;

pub const FORMAT_VERSION: u32 = 1;

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct RootFile {
    pub format_version: u32,
    pub root: String,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct GlobalSettings {
    pub format_version: u32,
    pub sdk_roots: Vec<String>,
    pub toolchain_roots: Vec<String>,
    #[serde(default)]
    pub clangd: Option<String>,
}

impl Default for GlobalSettings {
    fn default() -> Self {
        Self {
            format_version: FORMAT_VERSION,
            sdk_roots: Vec::new(),
            toolchain_roots: Vec::new(),
            clangd: None,
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct WorkspaceList {
    pub format_version: u32,
    pub workspaces: Vec<RegisteredWorkspace>,
}

impl Default for WorkspaceList {
    fn default() -> Self {
        Self {
            format_version: FORMAT_VERSION,
            workspaces: Vec::new(),
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct RegisteredWorkspace {
    pub file: String,
    pub added_at: String,
    #[serde(default)]
    pub fingerprint: String,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq, Default)]
#[serde(rename_all = "lowercase")]
pub enum Policy {
    #[default]
    Target,
    Excluded,
    Hidden,
}

#[derive(Clone, Debug, Serialize, Deserialize, Default)]
pub struct PolicySetting {
    pub policy: Policy,
    pub reason: Option<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct RepoSettings {
    pub format_version: u32,
    pub id: String,
    pub path: String,
    #[serde(default)]
    pub skip_folders: Vec<String>,
    #[serde(default)]
    pub units: BTreeMap<String, PolicySetting>,
    #[serde(default)]
    pub patterns: BTreeMap<String, PolicySetting>,
    #[serde(default)]
    pub seen: Vec<String>,
    /// `false` when the git hooks were taken out of this repository (`repoprobe install` then
    /// leaves it alone); `true` when they were put in by name.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub hooks: Option<bool>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct RepoFile {
    pub format_version: u32,
    pub id: String,
    pub path: String,
}

#[derive(Clone, Debug, Serialize, Deserialize, Default)]
pub struct WorkspaceFolder {
    pub name: String,
    pub path: String,
    pub repo: Option<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize, Default)]
pub struct WorkspaceStatus {
    pub file: String,
    pub name: String,
    pub notes: Vec<String>,
    pub folders: Vec<WorkspaceFolder>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<WorkspaceError>,
}

#[derive(Clone, Debug, Serialize, Deserialize, Default, PartialEq, Eq)]
pub struct WorkspaceError {
    pub message: String,
    pub line: usize,
    pub column: usize,
    pub text: String,
}

#[derive(Clone, Debug, Serialize, Deserialize, Default)]
pub struct FileCounts {
    pub all: usize,
    pub cpp: usize,
    pub other_text: usize,
    pub binary: usize,
    pub ignored: usize,
    pub in_skipped_folders: usize,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct DatabaseSummary {
    pub at: String,
    pub entries: usize,
    pub coverage: [usize; 2],
    pub stale_projects: usize,
    pub path: String,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct OutsideCount {
    pub translation_units: usize,
    pub include_folders: usize,
    pub folders: Vec<String>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub repo_ids: BTreeMap<String, String>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct PatternFiles {
    pub translation_units: usize,
    pub outside_repo: BTreeMap<String, OutsideCount>,
    pub read: Option<usize>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct IndexSummary {
    pub state: String,
    pub files: usize,
    pub at: String,
    pub by_repoprobe: bool,
    #[serde(default)]
    pub analysed: usize,
    #[serde(default)]
    pub inside: usize,
    #[serde(default)]
    pub registered: usize,
    #[serde(default)]
    pub other: usize,
    #[serde(default)]
    pub translation_units: usize,
    #[serde(default)]
    pub headers: usize,
    #[serde(default)]
    pub matched: usize,
    #[serde(default)]
    pub stale: usize,
    #[serde(default)]
    pub unindexed: usize,
    #[serde(default)]
    pub too_long: usize,
    #[serde(default)]
    pub had_errors: usize,
    #[serde(default)]
    pub digest_mode: String,
    #[serde(default)]
    pub version: Option<u32>,
    #[serde(default)]
    pub unreadable_shards: usize,
    /// Why the shards could not be analysed (the pattern then has an index_unreadable gap).
    #[serde(default)]
    pub error: Option<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct IndexMarker {
    pub format_version: u32,
    pub database_modified_ns: u128,
    /// For an index of the mirror's database: the time of the database it was made from (the
    /// pattern's database in lazymsbuild). A newer one makes the index stale.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source_database_modified_ns: Option<u128>,
    pub finished_at: String,
    pub files: usize,
    pub clangd: IndexMarkerClangd,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct IndexMarkerClangd {
    pub path: String,
    pub version: String,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct BuildSummary {
    pub state: String,
    pub at: String,
    pub errors: u64,
    pub warnings: u64,
    pub error: Option<String>,
    pub log: String,
    pub job_log: String,
    pub job: String,
    pub binlog: Option<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize, Default)]
pub struct BuildsFile {
    pub format_version: u32,
    #[serde(default)]
    pub builds: BTreeMap<String, BuildSummary>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct PatternStatus {
    pub configuration: String,
    pub platform: String,
    pub profile: String,
    pub policy: Policy,
    pub reason: Option<String>,
    pub new: bool,
    pub active: bool,
    pub db: Option<DatabaseSummary>,
    pub build: Option<BuildSummary>,
    pub files: Option<PatternFiles>,
    pub index: Option<IndexSummary>,
    pub mirror: Option<serde_json::Value>,
    pub gaps: Option<serde_json::Value>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct UnitStatus {
    pub path: String,
    pub kind: String,
    pub policy: Policy,
    pub reason: Option<String>,
    pub new: bool,
    pub patterns: Vec<PatternStatus>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct SkippedUnit {
    pub path: String,
    pub reason: String,
}

#[derive(Clone, Debug, Serialize, Deserialize, Default)]
pub struct UnassignedSummary {
    pub total: usize,
    pub not_in_any_project: usize,
    pub excluded_everywhere: usize,
    pub complete: bool,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct RepoStatus {
    pub id: String,
    pub path: String,
    pub kind: String,
    pub error: Option<String>,
    pub files: FileCounts,
    pub analysed_translation_units: usize,
    pub cpp_sources_not_in_any_target_database: usize,
    #[serde(default)]
    pub analysed_files: usize,
    #[serde(default)]
    pub hidden_or_excluded_only: usize,
    #[serde(default)]
    pub unassigned: UnassignedSummary,
    pub skipped_units: Vec<SkippedUnit>,
    pub units: Vec<UnitStatus>,
    #[serde(default)]
    pub mirror: Option<crate::mirror::MirrorSummary>,
    #[serde(default)]
    pub clangd: Option<ClangdDatabaseStatus>,
    #[serde(default, skip_serializing, skip_deserializing)]
    pub(crate) mirror_root: Option<PathBuf>,
    /// When this repository was read (the time of the result a `previous` status shows).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub read_at: Option<String>,
    /// Set when the status shows the previous result instead of reading the repository again.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub previous: Option<PreviousResult>,
}

/// Why a status shows a repository's previous result: `job` (a job of the repository is queued or
/// running: its files change until it ends) or `reading` (reading it again took longer than the
/// status waits; repoprobe goes on reading it in the background and the next status has it).
/// `read_at` is absent when the repository was never read (the entry has no units yet).
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct PreviousResult {
    pub reason: String,
    pub read_at: Option<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct ClangdDatabaseStatus {
    pub state: String,
    pub reason: Option<String>,
    pub workspace: Option<String>,
    pub file: Option<String>,
    pub expected: Option<String>,
    pub loaded: Option<String>,
    pub clangd: Option<String>,
    pub arguments: Vec<String>,
    pub config_errors: Vec<ClangdConfigError>,
    pub checked_at: Option<String>,
}

impl Default for ClangdDatabaseStatus {
    fn default() -> Self {
        Self {
            state: "none".to_string(),
            reason: None,
            workspace: None,
            file: None,
            expected: None,
            loaded: None,
            clangd: None,
            arguments: Vec::new(),
            config_errors: Vec::new(),
            checked_at: None,
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct ClangdConfigError {
    pub file: String,
    pub line: u64,
    pub column: u64,
    pub message: String,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Parts {
    pub lazymsbuild: LazymsbuildPart,
    pub clangd: Option<ClangdPart>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct LazymsbuildPart {
    pub path: String,
    pub version: String,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct ClangdPart {
    pub path: String,
    pub version: String,
    pub found_by: String,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Orphan {
    pub id: String,
    pub path: Option<String>,
    pub reason: String,
    pub size: u64,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Status {
    pub format_version: u32,
    pub root: String,
    pub generated_at: String,
    pub parts: Parts,
    pub workspaces: Vec<WorkspaceStatus>,
    pub repos: Vec<RepoStatus>,
    pub orphans: Vec<Orphan>,
    #[serde(default)]
    pub jobs: Vec<Job>,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum JobKind {
    Db,
    Build,
    Index,
    Mirror,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum JobState {
    Queued,
    Running,
    Succeeded,
    Failed,
    Cancelled,
}

#[derive(Clone, Debug, Serialize, Deserialize, Default)]
pub struct JobProgress {
    pub percentage: Option<u64>,
    pub done: Option<u64>,
    pub total: Option<u64>,
    pub message: String,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Job {
    pub format_version: u32,
    pub id: String,
    pub kind: JobKind,
    pub repo: String,
    pub repo_path: String,
    pub unit: String,
    pub profile: String,
    pub rebuild: bool,
    pub state: JobState,
    pub created_at: String,
    pub started_at: Option<String>,
    pub finished_at: Option<String>,
    pub worker_pid: Option<u32>,
    pub progress: JobProgress,
    pub result: Option<serde_json::Value>,
    pub error: Option<String>,
    pub log: String,
    /// The log a running database or build job's lazymsbuild writes as it goes (the job's own
    /// `log` gets lazymsbuild's output only when it ends); the screen follows it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub live_log: Option<String>,
    /// Run `repoprobe fix` for the pattern when the job succeeds (a database or build that a
    /// person or the screen asked for; prepare and fix run their own next steps).
    #[serde(default)]
    pub follow_up: bool,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct SwitchResult {
    pub repo: String,
    pub unit: String,
    pub profile: String,
    pub database: bool,
    pub published: bool,
    pub clangd_config: Option<String>,
    pub restart_clangd: bool,
    pub jobs: Vec<Job>,
    pub message: String,
    #[serde(skip)]
    pub exit_code: i32,
}

#[derive(Clone, Debug, Serialize, Deserialize, Default)]
pub struct FileClassCache {
    pub format_version: u32,
    #[serde(default)]
    pub files: BTreeMap<String, CachedFileClass>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct CachedFileClass {
    pub size: u64,
    pub modified_ns: u128,
    pub class: String,
}

#[derive(Clone, Debug, Serialize, Deserialize, Default)]
pub struct DatabaseCache {
    pub format_version: u32,
    #[serde(default)]
    pub files: BTreeMap<String, CachedDatabase>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct CachedDatabase {
    pub size: u64,
    pub modified_ns: u128,
    #[serde(default)]
    pub context_key: String,
    #[serde(default)]
    pub analysis_version: u32,
    #[serde(default)]
    pub repository_files: Vec<String>,
    pub files: PatternFiles,
}
