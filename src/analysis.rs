//! The analysis tools of `repoprobe mcp`: clangd's answers for any repository and pattern, from the
//! agent's own clangd. Each session (one MCP server) starts a clangd per pattern it is asked about,
//! keeps the three it used last, and never changes the person's editor. clangd reads the pattern's
//! database — for a repository that needs the mirror, the mirror's database of that pattern (UTF-8
//! copies, read right) — and loads the index saved beside it, so starting one takes about a second.
//! Answers name the originals' paths.
//!
//! A question the index answers (a symbol by name, references, callers) waits for the index; when it
//! is not complete in time, the answer says how far it is instead (`partial` answers anyway, marked).
//! References are clangd's and a text search's together: a text match clangd did not count comes
//! with why, and a virtual function brings the calls through its bases.

use crate::lsp::{IndexProgress, read_message, write_message};
use crate::mcp::Target;
use crate::process::command;
use crate::storage::*;
use anyhow::{Context, Result, anyhow, bail};
use serde_json::{Value, json};
use std::collections::{BTreeSet, HashMap};
use std::io::{BufReader, Read};
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, Stdio};
use std::sync::mpsc::{Sender, channel};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

/// clangds kept alive per session.
const KEEP: usize = 3;
const ASK: Duration = Duration::from_secs(60);
const READ_LIMIT: usize = 400;
const LIST_LIMIT: usize = 60;

pub struct Analysis {
    root: PathBuf,
    /// Most recently used last.
    clangds: Vec<Clangd>,
}

impl Analysis {
    pub fn new(root: PathBuf) -> Self {
        Self {
            root,
            clangds: Vec::new(),
        }
    }

    pub fn stop_all(&mut self) {
        for clangd in self.clangds.drain(..) {
            clangd.stop();
        }
    }

    /// The clangds of this session: (repository, unit, profile, pid).
    pub fn running(&self) -> Vec<(String, String, String, u32)> {
        self.clangds
            .iter()
            .map(|c| (c.key.0.clone(), c.key.1.clone(), c.key.2.clone(), c.pid))
            .collect()
    }

    pub fn call(&mut self, name: &str, args: &Value, target: &Target) -> Result<String> {
        match name {
            "read_lines" => return self.read_lines(args, target),
            "search" => return self.search(args, target),
            _ => {}
        }
        let root = self.root.clone();
        let clangd = self.clangd(target)?;
        let wait = Duration::from_secs(
            args.get("wait_seconds")
                .and_then(Value::as_u64)
                .unwrap_or(60)
                .min(600),
        );
        let partial = args
            .get("partial")
            .and_then(Value::as_bool)
            .unwrap_or(false);
        let needs_index = matches!(name, "find_symbol" | "references" | "call_hierarchy")
            || (matches!(name, "definition" | "type_hierarchy") && string(args, "path").is_none());
        let mut notes = Vec::new();
        if needs_index {
            match clangd.wait_index(wait) {
                Ok(()) => {}
                Err(state) if partial => notes.push(format!(
                    "partial: the index is not complete ({state}); this answer may miss things"
                )),
                Err(state) => {
                    return Ok(format!(
                        "incomplete: clangd is still indexing this pattern ({state}). No answer yet — ask again (wait_seconds up to 600), or with partial: true for an answer marked as partial."
                    ));
                }
            }
        }
        let answer = match name {
            "find_symbol" => clangd.find_symbol(args),
            "definition" => clangd.definition(args),
            "references" => {
                let answer = clangd.references(args)?;
                Ok(answer + &text_only(&root, target, clangd, args)?)
            }
            "call_hierarchy" => clangd.call_hierarchy(args),
            "type_hierarchy" => clangd.type_hierarchy(args),
            "outline" => clangd.outline(args),
            "diagnose" => clangd.diagnose(args),
            _ => Err(anyhow!("unknown tool {name}")),
        }?;
        let mut out = answer;
        for note in notes {
            out.push_str(&format!("\n{note}"));
        }
        Ok(out)
    }

    /// The clangd of a pattern: the running one, or a new one (the least recently used goes).
    fn clangd(&mut self, target: &Target) -> Result<&mut Clangd> {
        let key = (
            target.settings.id.clone(),
            target.unit.clone(),
            target.profile.clone(),
        );
        if let Some(index) = self.clangds.iter().position(|c| c.key == key && c.alive()) {
            let clangd = self.clangds.remove(index);
            self.clangds.push(clangd);
        } else {
            self.clangds.retain(|c| {
                let keep = c.key != key;
                if !keep {
                    c.stop_ref();
                }
                keep
            });
            if self.clangds.len() >= KEEP || low_memory() {
                let old = self.clangds.remove(0);
                old.stop();
            }
            let clangd = Clangd::start(&self.root, target, key)?;
            self.clangds.push(clangd);
        }
        Ok(self.clangds.last_mut().expect("just pushed"))
    }

    fn read_lines(&self, args: &Value, target: &Target) -> Result<String> {
        let map = PathMap::of(&self.root, target)?;
        let path = absolute(Path::new(&string(args, "path").context("give path")?))?;
        let text = map.read(&path)?;
        let lines: Vec<&str> = text.lines().collect();
        let start = args
            .get("start")
            .and_then(Value::as_u64)
            .unwrap_or(1)
            .max(1) as usize;
        let end = args
            .get("end")
            .and_then(Value::as_u64)
            .map(|e| e as usize)
            .unwrap_or(start + 99)
            .min(lines.len())
            .min(start + READ_LIMIT - 1);
        let mut out = format!(
            "{} (lines {start}-{end} of {}):\n",
            display_path(&path),
            lines.len()
        );
        for (i, line) in lines.iter().enumerate().take(end).skip(start - 1) {
            out.push_str(&format!("{:>5}  {line}\n", i + 1));
        }
        Ok(out)
    }

    fn search(&self, args: &Value, target: &Target) -> Result<String> {
        let map = PathMap::of(&self.root, target)?;
        let pattern = string(args, "pattern").context("give pattern")?;
        let regex = if args.get("regex").and_then(Value::as_bool).unwrap_or(false) {
            regex::Regex::new(&pattern).context("pattern is not a valid regular expression")?
        } else {
            regex::Regex::new(&regex::escape(&pattern))?
        };
        let glob = string(args, "glob")
            .map(|g| globset::Glob::new(&g).map(|g| g.compile_matcher()))
            .transpose()
            .context("glob")?;
        let limit = args
            .get("limit")
            .and_then(Value::as_u64)
            .unwrap_or(100)
            .min(1000) as usize;
        let hits = search_files(&map, &regex, glob.as_ref(), limit + 1)?;
        let mut out = String::new();
        for hit in hits.iter().take(limit) {
            out.push_str(&format!(
                "{}:{}: {}\n",
                map.show(&hit.0),
                hit.1,
                clip(&hit.2)
            ));
        }
        if hits.is_empty() {
            out.push_str("no match in the repository's text\n");
        } else if hits.len() > limit {
            out.push_str(&format!("… more (limit {limit})\n"));
        }
        Ok(out)
    }
}

fn string(args: &Value, key: &str) -> Option<String> {
    args.get(key)
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string)
}

fn clip(s: &str) -> String {
    let s = s.trim();
    if s.chars().count() > 160 {
        format!("{}…", s.chars().take(160).collect::<String>())
    } else {
        s.to_string()
    }
}

/// Free physical memory below 1.5 GB: the oldest clangd of the session goes first.
fn low_memory() -> bool {
    #[cfg(windows)]
    {
        #[repr(C)]
        struct MemoryStatusEx {
            length: u32,
            load: u32,
            total_phys: u64,
            avail_phys: u64,
            total_page: u64,
            avail_page: u64,
            total_virtual: u64,
            avail_virtual: u64,
            avail_extended: u64,
        }
        #[link(name = "Kernel32")]
        unsafe extern "system" {
            fn GlobalMemoryStatusEx(buffer: *mut MemoryStatusEx) -> i32;
        }
        let mut status = MemoryStatusEx {
            length: std::mem::size_of::<MemoryStatusEx>() as u32,
            load: 0,
            total_phys: 0,
            avail_phys: 0,
            total_page: 0,
            avail_page: 0,
            total_virtual: 0,
            avail_virtual: 0,
            avail_extended: 0,
        };
        // SAFETY: `status` is a valid MEMORYSTATUSEX with its length set.
        if unsafe { GlobalMemoryStatusEx(&mut status) } != 0 {
            return status.avail_phys < 1_500 * 1024 * 1024;
        }
        false
    }
    #[cfg(not(windows))]
    {
        false
    }
}

// ----- where clangd reads: the originals, or their mirror ---------------------------------------

/// The folders clangd reads (mirror) and the originals they stand for (source), longest first.
#[derive(Clone, Debug, Default)]
pub struct PathMap {
    pairs: Vec<(PathBuf, PathBuf)>,
    repo: PathBuf,
}

impl PathMap {
    pub fn of(root: &Path, target: &Target) -> Result<Self> {
        let repo = PathBuf::from(&target.settings.path);
        if !target.mirror_needed {
            return Ok(Self {
                pairs: Vec::new(),
                repo,
            });
        }
        let config = crate::mirror::config_path(root, &target.settings.id);
        let output = command(crate::mirror::mixenc_executable())
            .arg("--config")
            .arg(&config)
            .args(["--json", "files"])
            .output()
            .context("cannot run mixenc")?;
        let value: Value = serde_json::from_slice(&output.stdout).with_context(|| {
            format!(
                "mixenc files: {}",
                String::from_utf8_lossy(&output.stderr).trim()
            )
        })?;
        let mut pairs: Vec<(PathBuf, PathBuf)> = value["mirrors"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|pair| {
                Some((
                    PathBuf::from(pair[1].as_str()?),
                    PathBuf::from(pair[0].as_str()?),
                ))
            })
            .collect();
        if pairs.is_empty() {
            bail!(
                "{} needs the mirror, but mixenc lists no mirror yet: call fix (or prepare) first",
                target.settings.path
            );
        }
        pairs.sort_by_key(|(mirror, _)| std::cmp::Reverse(mirror.as_os_str().len()));
        Ok(Self { pairs, repo })
    }

    fn mirrored(&self) -> bool {
        !self.pairs.is_empty()
    }

    /// The original of a path clangd gave.
    pub fn original(&self, path: &Path) -> PathBuf {
        for (mirror, source) in &self.pairs {
            if crate::workspace::path_under(path, mirror) {
                let rest = path.strip_prefix(mirror).unwrap_or(Path::new(""));
                return source.join(rest);
            }
        }
        path.to_path_buf()
    }

    /// Where clangd reads an original.
    pub fn mirror(&self, path: &Path) -> PathBuf {
        for (mirror, source) in &self.pairs {
            if crate::workspace::path_under(path, source) {
                let rest = path.strip_prefix(source).unwrap_or(Path::new(""));
                return mirror.join(rest);
            }
        }
        path.to_path_buf()
    }

    /// An original's text, read right (its mirror's text where there is one).
    pub fn read(&self, original: &Path) -> Result<String> {
        let at = self.mirror(original);
        let bytes = std::fs::read(&at)
            .with_context(|| format!("cannot read {}", display_path(original)))?;
        Ok(String::from_utf8_lossy(&bytes).into_owned())
    }

    /// A path as an answer shows it: relative to the repository when inside it.
    pub fn show(&self, original: &Path) -> String {
        if crate::workspace::path_under(original, &self.repo) {
            crate::workspace::slash_relative(&self.repo, original)
        } else {
            display_path(original)
        }
    }

    fn search_root(&self) -> PathBuf {
        self.mirror(&self.repo)
    }
}

/// The files of the repository git knows (tracked and untracked, not ignored), by original path.
fn repo_files(repo: &Path) -> Result<Vec<PathBuf>> {
    let output = command("git")
        .args([
            "ls-files",
            "-z",
            "--cached",
            "--others",
            "--exclude-standard",
        ])
        .current_dir(repo)
        .output()
        .context("cannot run git")?;
    if !output.status.success() {
        bail!(
            "git ls-files: {}",
            String::from_utf8_lossy(&output.stderr).trim()
        );
    }
    Ok(output
        .stdout
        .split(|b| *b == 0)
        .filter(|s| !s.is_empty())
        .map(|s| repo.join(String::from_utf8_lossy(s).replace('/', "\\")))
        .collect())
}

/// (original, line, text) of the lines that match.
fn search_files(
    map: &PathMap,
    regex: &regex::Regex,
    glob: Option<&globset::GlobMatcher>,
    limit: usize,
) -> Result<Vec<(PathBuf, usize, String)>> {
    use rayon::prelude::*;
    let files = repo_files(&map.repo)?;
    let files: Vec<PathBuf> = files
        .into_iter()
        .filter(|f| glob.is_none_or(|g| g.is_match(map.show(f))))
        .collect();
    let mut hits: Vec<(PathBuf, usize, String)> = files
        .par_iter()
        .flat_map_iter(|file| {
            let mut found = Vec::new();
            let Ok(bytes) = std::fs::read(map.mirror(file)) else {
                return found;
            };
            if bytes.contains(&0) {
                return found;
            }
            let text = String::from_utf8_lossy(&bytes);
            for (i, line) in text.lines().enumerate() {
                if regex.is_match(line) {
                    found.push((file.clone(), i + 1, line.to_string()));
                }
            }
            found
        })
        .collect();
    hits.sort();
    hits.truncate(limit);
    let _ = map.search_root();
    Ok(hits)
}

// ----- one clangd ---------------------------------------------------------------------------------

type Reply = std::result::Result<Value, Value>;
/// A place clangd knows: (uri, 0-based line, UTF-16 column).
type Place = (String, u64, u64);

#[derive(Default)]
struct Heard {
    progress: IndexProgress,
    ended_at: Option<Instant>,
    diagnostics: HashMap<String, Vec<Value>>,
    alive: bool,
}

struct Clangd {
    key: (String, String, String),
    pid: u32,
    child: Mutex<Child>,
    to_server: Arc<Mutex<ChildStdin>>,
    pending: Arc<Mutex<HashMap<i64, Sender<Reply>>>>,
    next_id: Mutex<i64>,
    heard: Arc<Mutex<Heard>>,
    started: Instant,
    map: PathMap,
    open: Mutex<HashMap<String, i64>>,
    registry: PathBuf,
    /// The references of the last `references` call, to tell the text search's other matches.
    last_refs: Mutex<Vec<(PathBuf, u64)>>,
}

impl Clangd {
    fn start(root: &Path, target: &Target, key: (String, String, String)) -> Result<Self> {
        let map = PathMap::of(root, target)?;
        let database = target
            .database
            .clone()
            .context("the pattern has no compilation database: call prepare first")?;
        let folder = if map.mirrored() {
            mirror_database_dir(root, &map, target, &database)?
        } else {
            database
                .parent()
                .context("database has no folder")?
                .to_path_buf()
        };
        let clangd = crate::jobs::find_clangd(root)?
            .context("clangd was not found; set REPOPROBE_CLANGD or clangd.path")?;
        let mut child = command(&clangd.path)
            .args([
                "--background-index",
                &format!("--compile-commands-dir={}", display_path(&folder)),
                "--limit-references=0",
                "--limit-results=0",
                "--log=error",
                "--header-insertion=never",
                "-j=2",
            ])
            .current_dir(map.search_root())
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .context("cannot start clangd")?;
        let pid = child.id();
        let stdin = child.stdin.take().context("clangd stdin")?;
        let stdout = child.stdout.take().context("clangd stdout")?;
        let to_server = Arc::new(Mutex::new(stdin));
        let pending: Arc<Mutex<HashMap<i64, Sender<Reply>>>> = Arc::default();
        let heard = Arc::new(Mutex::new(Heard {
            alive: true,
            ..Default::default()
        }));
        {
            let to_server = to_server.clone();
            let pending = pending.clone();
            let heard = heard.clone();
            std::thread::spawn(move || read_loop(stdout, to_server, pending, heard));
        }
        let registry = root
            .join("run")
            .join("ai-clangd")
            .join(format!("{}-{pid}.json", std::process::id()));
        let _ = write_json_atomic(
            &registry,
            &json!({
                "session": std::process::id(), "pid": pid, "repo": key.0, "unit": key.1,
                "profile": key.2, "database": display_path(&folder), "started": now_rfc3339(),
            }),
        );
        let clangd = Self {
            key,
            pid,
            child: Mutex::new(child),
            to_server,
            pending,
            next_id: Mutex::new(1),
            heard,
            started: Instant::now(),
            map,
            open: Mutex::new(HashMap::new()),
            registry,
            last_refs: Mutex::new(Vec::new()),
        };
        let root_uri = file_uri(&clangd.map.search_root());
        clangd.request(
            "initialize",
            json!({
                "processId": std::process::id(),
                "rootUri": root_uri,
                "capabilities": {
                    "window": { "workDoneProgress": true },
                    "textDocument": {
                        "callHierarchy": {}, "typeHierarchy": {},
                        "publishDiagnostics": {}, "documentSymbol": { "hierarchicalDocumentSymbolSupport": true }
                    }
                }
            }),
            Duration::from_secs(30),
        )?;
        clangd.notify("initialized", json!({}))?;
        // The background index starts with the first file clangd sees.
        if let Some(first) = first_source(&database) {
            let _ = clangd.open_file(&first);
        }
        Ok(clangd)
    }

    fn alive(&self) -> bool {
        self.heard.lock().expect("heard").alive
    }

    fn stop(self) {
        self.stop_ref();
    }

    fn stop_ref(&self) {
        let _ = self.request("shutdown", Value::Null, Duration::from_secs(3));
        let _ = self.notify("exit", Value::Null);
        if let Ok(mut child) = self.child.lock() {
            let _ = child.kill();
            let _ = child.wait();
        }
        let _ = std::fs::remove_file(&self.registry);
    }

    fn request(&self, method: &str, params: Value, timeout: Duration) -> Result<Value> {
        let id = {
            let mut next = self.next_id.lock().expect("id");
            *next += 1;
            *next
        };
        let (tx, rx) = channel();
        self.pending.lock().expect("pending").insert(id, tx);
        write_message(
            &mut *self.to_server.lock().expect("stdin"),
            &json!({ "jsonrpc": "2.0", "id": id, "method": method, "params": params }),
        )?;
        match rx.recv_timeout(timeout) {
            Ok(Ok(value)) => Ok(value),
            Ok(Err(error)) => bail!(
                "clangd: {}",
                error
                    .get("message")
                    .and_then(Value::as_str)
                    .unwrap_or("error")
            ),
            Err(_) => {
                self.pending.lock().expect("pending").remove(&id);
                bail!(
                    "clangd did not answer {method} within {} s",
                    timeout.as_secs()
                )
            }
        }
    }

    fn notify(&self, method: &str, params: Value) -> Result<()> {
        write_message(
            &mut *self.to_server.lock().expect("stdin"),
            &json!({ "jsonrpc": "2.0", "method": method, "params": params }),
        )
    }

    /// Opens an original (clangd reads its mirror where there is one); returns the URI clangd knows.
    fn open_file(&self, original: &Path) -> Result<String> {
        let at = self.map.mirror(original);
        let uri = file_uri(&at);
        let mut open = self.open.lock().expect("open");
        let text = String::from_utf8_lossy(
            &std::fs::read(&at)
                .with_context(|| format!("cannot read {}", display_path(original)))?,
        )
        .into_owned();
        if let Some(version) = open.get_mut(&uri) {
            *version += 1;
            self.notify(
                "textDocument/didChange",
                json!({ "textDocument": { "uri": uri, "version": *version }, "contentChanges": [{ "text": text }] }),
            )?;
        } else {
            self.notify(
                "textDocument/didOpen",
                json!({ "textDocument": { "uri": uri, "languageId": "cpp", "version": 1, "text": text } }),
            )?;
            open.insert(uri.clone(), 1);
        }
        Ok(uri)
    }

    /// Waits for the background index; `Err` says how far it is.
    fn wait_index(&self, timeout: Duration) -> std::result::Result<(), String> {
        let deadline = Instant::now() + timeout;
        loop {
            let state = {
                let heard = self.heard.lock().expect("heard");
                let since_end = heard.ended_at.map(|t| t.elapsed());
                let action = heard.progress.action(self.started.elapsed(), since_end);
                match action {
                    crate::lsp::ProgressAction::Finished => return Ok(()),
                    // An index that is current says nothing: a quiet start is a finished one.
                    crate::lsp::ProgressAction::Waiting
                        if heard.progress.timed_out()
                            && self.started.elapsed() > Duration::from_secs(8) =>
                    {
                        return Ok(());
                    }
                    _ => describe_progress(&heard.progress, self.started.elapsed()),
                }
            };
            if !self.alive() {
                return Err("clangd stopped".to_string());
            }
            if Instant::now() >= deadline {
                return Err(state);
            }
            std::thread::sleep(Duration::from_millis(200));
        }
    }

    /// The place of a symbol: (uri, line, character) from path+line, else from the index.
    fn place(&self, args: &Value) -> Result<Place> {
        let symbol = string(args, "symbol").context("give symbol")?;
        let name = symbol.rsplit("::").next().unwrap_or(&symbol).to_string();
        if let Some(path) = string(args, "path") {
            let original = absolute(Path::new(&path))?;
            let uri = self.open_file(&original)?;
            let text = self.map.read(&original)?;
            let lines: Vec<&str> = text.lines().collect();
            let line = args
                .get("line")
                .and_then(Value::as_u64)
                .map(|l| l.max(1) as usize);
            let candidates: Vec<usize> = match line {
                Some(l) => vec![l - 1],
                None => (0..lines.len()).collect(),
            };
            for index in candidates {
                if let Some(text) = lines.get(index)
                    && let Some(column) = find_word(text, &name)
                {
                    let character = text[..column].encode_utf16().count() as u64;
                    return Ok((uri, index as u64, character));
                }
            }
            bail!(
                "{name} is not written on {}{}",
                path,
                line.map(|l| format!(":{l}")).unwrap_or_default()
            );
        }
        let found = self.symbols(&symbol)?;
        let first = found
            .first()
            .with_context(|| format!("clangd's index has no symbol {symbol}"))?;
        let uri = first["location"]["uri"]
            .as_str()
            .unwrap_or_default()
            .to_string();
        let original = self.map.original(&uri_path(&uri));
        let uri = self.open_file(&original)?;
        let start = &first["location"]["range"]["start"];
        Ok((
            uri,
            start["line"].as_u64().unwrap_or(0),
            start["character"].as_u64().unwrap_or(0),
        ))
    }

    /// workspace/symbol, filtered by the qualified name when one is given.
    fn symbols(&self, symbol: &str) -> Result<Vec<Value>> {
        let name = symbol.rsplit("::").next().unwrap_or(symbol);
        let container = symbol
            .rsplit_once("::")
            .map(|(c, _)| c.trim_start_matches("::"));
        let found = self.request("workspace/symbol", json!({ "query": name }), ASK)?;
        let mut found: Vec<Value> = found
            .as_array()
            .cloned()
            .unwrap_or_default()
            .into_iter()
            .filter(|s| s["name"].as_str() == Some(name))
            .filter(|s| {
                container.is_none_or(|c| {
                    let have = s["containerName"].as_str().unwrap_or_default();
                    have == c || have.ends_with(&format!("::{c}"))
                })
            })
            .collect();
        // Definitions in the repository first.
        found.sort_by_key(|s| {
            let path = self
                .map
                .original(&uri_path(s["location"]["uri"].as_str().unwrap_or_default()));
            (!crate::workspace::path_under(&path, &self.map.repo), path)
        });
        Ok(found)
    }

    fn location(&self, value: &Value) -> (PathBuf, u64) {
        let uri = value["uri"]
            .as_str()
            .or(value["targetUri"].as_str())
            .unwrap_or_default();
        let range = if value.get("targetSelectionRange").is_some() {
            &value["targetSelectionRange"]
        } else {
            &value["range"]
        };
        (
            self.map.original(&uri_path(uri)),
            range["start"]["line"].as_u64().unwrap_or(0) + 1,
        )
    }

    fn line_text(&self, path: &Path, line: u64) -> String {
        self.map
            .read(path)
            .ok()
            .and_then(|t| t.lines().nth(line.saturating_sub(1) as usize).map(clip))
            .unwrap_or_default()
    }

    fn find_symbol(&self, args: &Value) -> Result<String> {
        let symbol = string(args, "symbol").context("give symbol")?;
        let found = self.symbols(&symbol)?;
        if found.is_empty() {
            return Ok(format!(
                "clangd's index has no symbol {symbol} in this pattern"
            ));
        }
        let mut out = String::new();
        for s in found.iter().take(LIST_LIMIT) {
            let (path, line) = self.location(&s["location"]);
            out.push_str(&format!(
                "{} {}{} — {}:{}\n",
                kind_name(s["kind"].as_u64().unwrap_or(0)),
                s["containerName"]
                    .as_str()
                    .filter(|c| !c.is_empty())
                    .map(|c| format!("{c}::"))
                    .unwrap_or_default(),
                s["name"].as_str().unwrap_or_default(),
                self.map.show(&path),
                line
            ));
        }
        Ok(out)
    }

    fn definition(&self, args: &Value) -> Result<String> {
        let (uri, line, character) = self.place(args)?;
        let found = self.request(
            "textDocument/definition",
            json!({ "textDocument": { "uri": uri }, "position": { "line": line, "character": character } }),
            ASK,
        )?;
        let list = match found {
            Value::Array(list) => list,
            Value::Null => Vec::new(),
            one => vec![one],
        };
        if list.is_empty() {
            return Ok("clangd found no definition".to_string());
        }
        let mut out = String::new();
        for item in list.iter().take(LIST_LIMIT) {
            let (path, line) = self.location(item);
            out.push_str(&format!(
                "{}:{}: {}\n",
                self.map.show(&path),
                line,
                self.line_text(&path, line)
            ));
        }
        Ok(out)
    }

    fn reference_list(&self, uri: &str, line: u64, character: u64) -> Result<Vec<(PathBuf, u64)>> {
        let found = self.request(
            "textDocument/references",
            json!({
                "textDocument": { "uri": uri }, "position": { "line": line, "character": character },
                "context": { "includeDeclaration": true }
            }),
            ASK,
        )?;
        Ok(found
            .as_array()
            .into_iter()
            .flatten()
            .map(|l| self.location(l))
            .collect())
    }

    /// clangd's references, and for a method that overrides, the calls through its bases.
    fn references(&self, args: &Value) -> Result<String> {
        let symbol = string(args, "symbol").context("give symbol")?;
        let (uri, line, character) = self.place(args)?;
        let mut all: BTreeSet<(PathBuf, u64, String)> = self
            .reference_list(&uri, line, character)?
            .into_iter()
            .map(|(p, l)| (p, l, String::new()))
            .collect();
        for (base, (b_uri, b_line, b_char)) in self.bases_of(&uri, line, character, &symbol)? {
            for (p, l) in self.reference_list(&b_uri, b_line, b_char)? {
                if !all.iter().any(|(q, m, _)| q == &p && *m == l) {
                    all.insert((p, l, format!(" (through the base {base})")));
                }
            }
        }
        *self.last_refs.lock().expect("refs") =
            all.iter().map(|(p, l, _)| (p.clone(), *l)).collect();
        let mut out = format!("clangd: {} references\n", all.len());
        for (path, line, via) in all.iter().take(200) {
            out.push_str(&format!(
                "{}:{}: {}{via}\n",
                self.map.show(path),
                line,
                self.line_text(path, *line)
            ));
        }
        if all.len() > 200 {
            out.push_str(&format!("… {} more\n", all.len() - 200));
        }
        Ok(out)
    }

    /// The same method in the bases of its class: (Base::name, its place).
    fn bases_of(
        &self,
        uri: &str,
        line: u64,
        character: u64,
        symbol: &str,
    ) -> Result<Vec<(String, Place)>> {
        let name = symbol.rsplit("::").next().unwrap_or(symbol).to_string();
        // The definition's class: the containerName of the symbol at the place.
        let hierarchy = self.request(
            "textDocument/prepareCallHierarchy",
            json!({ "textDocument": { "uri": uri }, "position": { "line": line, "character": character } }),
            ASK,
        );
        let detail = hierarchy
            .ok()
            .and_then(|h| h.as_array().and_then(|a| a.first().cloned()))
            .and_then(|item| item["detail"].as_str().map(str::to_string))
            .unwrap_or_default();
        let class = detail
            .rsplit_once("::")
            .map(|(c, _)| c.to_string())
            .filter(|c| !c.is_empty());
        let Some(class) = class.or_else(|| symbol.rsplit_once("::").map(|(c, _)| c.to_string()))
        else {
            return Ok(Vec::new());
        };
        let Some(class_symbol) = self.symbols(&class)?.into_iter().next() else {
            return Ok(Vec::new());
        };
        let class_uri = self.open_file(&self.map.original(&uri_path(
            class_symbol["location"]["uri"].as_str().unwrap_or_default(),
        )))?;
        let start = &class_symbol["location"]["range"]["start"];
        let prepared = self.request(
            "textDocument/prepareTypeHierarchy",
            json!({ "textDocument": { "uri": class_uri }, "position": start }),
            ASK,
        )?;
        let mut bases = Vec::new();
        let mut queue: Vec<Value> = prepared.as_array().cloned().unwrap_or_default();
        let mut seen = BTreeSet::new();
        while let Some(item) = queue.pop() {
            let supers = self.request("typeHierarchy/supertypes", json!({ "item": item }), ASK)?;
            for base in supers.as_array().into_iter().flatten() {
                let base_name = base["name"].as_str().unwrap_or_default().to_string();
                if !seen.insert(base_name.clone()) {
                    continue;
                }
                queue.push(base.clone());
                for method in self.symbols(&format!("{base_name}::{name}"))? {
                    let m_uri = self.open_file(&self.map.original(&uri_path(
                        method["location"]["uri"].as_str().unwrap_or_default(),
                    )))?;
                    let s = &method["location"]["range"]["start"];
                    bases.push((
                        format!("{base_name}::{name}"),
                        (
                            m_uri,
                            s["line"].as_u64().unwrap_or(0),
                            s["character"].as_u64().unwrap_or(0),
                        ),
                    ));
                }
            }
        }
        Ok(bases)
    }

    fn call_hierarchy(&self, args: &Value) -> Result<String> {
        let (uri, line, character) = self.place(args)?;
        let outgoing = string(args, "direction").as_deref() == Some("outgoing");
        let depth = args
            .get("depth")
            .and_then(Value::as_u64)
            .unwrap_or(1)
            .clamp(1, 3) as usize;
        let items = self.request(
            "textDocument/prepareCallHierarchy",
            json!({ "textDocument": { "uri": uri }, "position": { "line": line, "character": character } }),
            ASK,
        )?;
        let Some(item) = items.as_array().and_then(|a| a.first().cloned()) else {
            return Ok("clangd has no call hierarchy there (not a function?)".to_string());
        };
        let mut out = format!(
            "{} {}\n",
            if outgoing {
                "calls made by"
            } else {
                "callers of"
            },
            item["name"].as_str().unwrap_or_default()
        );
        let mut count = 0;
        self.calls(&item, outgoing, depth, 1, &mut out, &mut count)?;
        if count == 0 {
            out.push_str(if outgoing {
                "  (calls nothing clangd knows)\n"
            } else {
                "  (no caller in the index)\n"
            });
        }
        Ok(out)
    }

    fn calls(
        &self,
        item: &Value,
        outgoing: bool,
        depth: usize,
        level: usize,
        out: &mut String,
        count: &mut usize,
    ) -> Result<()> {
        let method = if outgoing {
            "callHierarchy/outgoingCalls"
        } else {
            "callHierarchy/incomingCalls"
        };
        let calls = self.request(method, json!({ "item": item }), ASK)?;
        for call in calls.as_array().into_iter().flatten() {
            *count += 1;
            if *count > 200 {
                return Ok(());
            }
            let other = if outgoing { &call["to"] } else { &call["from"] };
            let path = self
                .map
                .original(&uri_path(other["uri"].as_str().unwrap_or_default()));
            let line = other["selectionRange"]["start"]["line"]
                .as_u64()
                .unwrap_or(0)
                + 1;
            let name = other["detail"]
                .as_str()
                .filter(|d| !d.is_empty())
                .or(other["name"].as_str())
                .unwrap_or_default();
            // Where the calls are: in the caller (incoming) or in the function asked about
            // (outgoing); one line per call.
            let site_file = if outgoing {
                self.map
                    .original(&uri_path(item["uri"].as_str().unwrap_or_default()))
            } else {
                path.clone()
            };
            let sites: Vec<u64> = call["fromRanges"]
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(|r| r["start"]["line"].as_u64())
                .map(|l| l + 1)
                .collect();
            if sites.is_empty() {
                out.push_str(&format!(
                    "{}{} {name} — {}:{line}\n",
                    "  ".repeat(level),
                    if outgoing { "→" } else { "←" },
                    self.map.show(&path),
                ));
            }
            for site in sites {
                out.push_str(&format!(
                    "{}{} {name} — {}:{site}: {} ({name} is at {}:{line})\n",
                    "  ".repeat(level),
                    if outgoing { "→" } else { "←" },
                    self.map.show(&site_file),
                    self.line_text(&site_file, site),
                    self.map.show(&path),
                ));
            }
            if level < depth {
                self.calls(other, outgoing, depth, level + 1, out, count)?;
            }
        }
        Ok(())
    }

    fn type_hierarchy(&self, args: &Value) -> Result<String> {
        let (uri, line, character) = self.place(args)?;
        let items = self.request(
            "textDocument/prepareTypeHierarchy",
            json!({ "textDocument": { "uri": uri }, "position": { "line": line, "character": character } }),
            ASK,
        )?;
        let Some(item) = items.as_array().and_then(|a| a.first().cloned()) else {
            return Ok("clangd has no type hierarchy there (not a class?)".to_string());
        };
        let mut out = format!("{}\n", item["name"].as_str().unwrap_or_default());
        for (method, arrow) in [
            ("typeHierarchy/supertypes", "bases"),
            ("typeHierarchy/subtypes", "derived"),
        ] {
            let mut level_items = vec![item.clone()];
            let mut level = 1;
            out.push_str(&format!("{arrow}:\n"));
            let mut any = false;
            while !level_items.is_empty() && level <= 3 {
                let mut next = Vec::new();
                for it in &level_items {
                    let found = self.request(method, json!({ "item": it }), ASK)?;
                    for t in found.as_array().into_iter().flatten() {
                        any = true;
                        let path = self
                            .map
                            .original(&uri_path(t["uri"].as_str().unwrap_or_default()));
                        let l = t["selectionRange"]["start"]["line"].as_u64().unwrap_or(0) + 1;
                        out.push_str(&format!(
                            "{}{} — {}:{}\n",
                            "  ".repeat(level),
                            t["name"].as_str().unwrap_or_default(),
                            self.map.show(&path),
                            l
                        ));
                        next.push(t.clone());
                    }
                }
                level_items = next;
                level += 1;
            }
            if !any {
                out.push_str("  (none)\n");
            }
        }
        Ok(out)
    }

    fn outline(&self, args: &Value) -> Result<String> {
        let path = absolute(Path::new(&string(args, "path").context("give path")?))?;
        let uri = self.open_file(&path)?;
        let symbols = self.request(
            "textDocument/documentSymbol",
            json!({ "textDocument": { "uri": uri } }),
            ASK,
        )?;
        let mut out = format!("{}\n", self.map.show(&path));
        let mut count = 0;
        outline_lines(
            symbols.as_array().map(Vec::as_slice).unwrap_or_default(),
            1,
            &mut count,
            &mut out,
        );
        Ok(out)
    }

    fn diagnose(&self, args: &Value) -> Result<String> {
        let path = absolute(Path::new(&string(args, "path").context("give path")?))?;
        let uri = self.open_file(&path)?;
        let deadline = Instant::now() + Duration::from_secs(60);
        let diagnostics = loop {
            if let Some(found) = self
                .heard
                .lock()
                .expect("heard")
                .diagnostics
                .get(&uri)
                .cloned()
            {
                break found;
            }
            if Instant::now() >= deadline {
                bail!(
                    "clangd gave no diagnostics for {} within 60 s",
                    display_path(&path)
                );
            }
            std::thread::sleep(Duration::from_millis(200));
        };
        if diagnostics.is_empty() {
            return Ok(format!("{}: no diagnostics", self.map.show(&path)));
        }
        let mut out = String::new();
        for d in diagnostics.iter().take(LIST_LIMIT) {
            let severity = match d["severity"].as_u64() {
                Some(1) => "error",
                Some(2) => "warning",
                Some(3) => "info",
                _ => "hint",
            };
            out.push_str(&format!(
                "{}:{}:{}: {severity}: {}\n",
                self.map.show(&path),
                d["range"]["start"]["line"].as_u64().unwrap_or(0) + 1,
                d["range"]["start"]["character"].as_u64().unwrap_or(0) + 1,
                d["message"]
                    .as_str()
                    .unwrap_or_default()
                    .lines()
                    .next()
                    .unwrap_or_default()
            ));
        }
        Ok(out)
    }
}

fn read_loop(
    stdout: impl Read,
    to_server: Arc<Mutex<ChildStdin>>,
    pending: Arc<Mutex<HashMap<i64, Sender<Reply>>>>,
    heard: Arc<Mutex<Heard>>,
) {
    let mut reader = BufReader::new(stdout);
    while let Ok(message) = read_message(&mut reader) {
        let method = message
            .get("method")
            .and_then(Value::as_str)
            .map(str::to_string);
        match (message.get("id").cloned(), method) {
            // A request from clangd (progress tokens, configuration): answer it.
            (Some(id), Some(_)) => {
                let _ = write_message(
                    &mut *to_server.lock().expect("stdin"),
                    &json!({ "jsonrpc": "2.0", "id": id, "result": null }),
                );
            }
            (Some(id), None) => {
                if let Some(tx) = id
                    .as_i64()
                    .and_then(|id| pending.lock().expect("pending").remove(&id))
                {
                    let reply = match message.get("error") {
                        Some(error) => Err(error.clone()),
                        None => Ok(message.get("result").cloned().unwrap_or(Value::Null)),
                    };
                    let _ = tx.send(reply);
                }
            }
            (None, Some(method)) if method == "$/progress" => {
                let mut heard = heard.lock().expect("heard");
                heard.progress.apply(&message);
                if heard.progress.last_kind() == Some("end") {
                    heard.ended_at = Some(Instant::now());
                }
            }
            (None, Some(method)) if method == "textDocument/publishDiagnostics" => {
                if let Some(uri) = message["params"]["uri"].as_str() {
                    let list = message["params"]["diagnostics"]
                        .as_array()
                        .cloned()
                        .unwrap_or_default();
                    heard
                        .lock()
                        .expect("heard")
                        .diagnostics
                        .insert(uri.to_string(), list);
                }
            }
            _ => {}
        }
    }
    heard.lock().expect("heard").alive = false;
}

fn describe_progress(progress: &IndexProgress, elapsed: Duration) -> String {
    match (progress.percentage, progress.done, progress.total) {
        (Some(pct), Some(done), Some(total)) if done > 0 && total > done => {
            let left = elapsed.as_secs() * (total - done) / done.max(1);
            format!(
                "{pct}%, {done}/{total} files, about {} min left",
                left.div_ceil(60).max(1)
            )
        }
        (Some(pct), _, _) => format!("{pct}%"),
        _ => "starting".to_string(),
    }
}

/// Where clangd reads a pattern: its database folder and the folder clangd starts in (for a
/// repository that needs the mirror, the mirror's). The index job indexes the same place.
pub fn reading_place(root: &Path, target: &Target) -> Result<(PathBuf, PathBuf)> {
    let map = PathMap::of(root, target)?;
    let database = target
        .database
        .clone()
        .context("the pattern has no compilation database")?;
    let folder = if map.mirrored() {
        mirror_database_dir(root, &map, target, &database)?
    } else {
        database
            .parent()
            .context("database has no folder")?
            .to_path_buf()
    };
    Ok((folder, map.search_root()))
}

/// The mirror's database of the pattern (mixenc keeps one per lazymsbuild configuration).
fn mirror_database_dir(
    root: &Path,
    map: &PathMap,
    target: &Target,
    database: &Path,
) -> Result<PathBuf> {
    // A pattern the editor does not read: mixenc writes (or brings up to date) its mirror database
    // beside the editor's, without touching what the editor reads.
    if !target.active {
        return profile_db(root, target, database);
    }
    let mirror_repo = map.mirror(&map.repo);
    let profile_dir = target.profile.replace('|', "_");
    let stem: String = Path::new(&target.unit)
        .file_stem()
        .unwrap_or_default()
        .to_string_lossy()
        .chars()
        .filter(|c| c.is_alphanumeric() || matches!(c, '-' | '_' | '.'))
        .take(12)
        .collect();
    let base = mirror_repo.join(".mixenc").join("db");
    let mut found: Vec<PathBuf> = std::fs::read_dir(&base)
        .into_iter()
        .flatten()
        .flatten()
        .map(|e| e.path())
        .filter(|p| {
            p.file_name()
                .map(|n| n.to_string_lossy().starts_with(&format!("{stem}-")))
                .unwrap_or(false)
        })
        .map(|p| p.join(&profile_dir))
        .filter(|p| p.join("compile_commands.json").is_file())
        .collect();
    found.sort_by_key(|p| {
        std::fs::metadata(p.join("compile_commands.json"))
            .and_then(|m| m.modified())
            .ok()
    });
    match found.pop() {
        Some(dir) => Ok(dir),
        None => {
            // Before mixenc kept one per configuration: the mirror's own database, when it is this pattern's.
            let repo_json: Value =
                read_json(&mirror_repo.join(".mixenc/repo.json")).unwrap_or(Value::Null);
            let source = repo_json["db"]["source"].as_str().map(PathBuf::from);
            if source.as_deref().is_some_and(|s| paths_equal(s, database))
                && mirror_repo.join("compile_commands.json").is_file()
            {
                return Ok(mirror_repo);
            }
            profile_db(root, target, database)
        }
    }
}

/// `mixenc profile-db`: the mirror database of one pattern, for the agent's clangd.
fn profile_db(root: &Path, target: &Target, database: &Path) -> Result<PathBuf> {
    let output = command(crate::mirror::mixenc_executable())
        .arg("--config")
        .arg(crate::mirror::config_path(root, &target.settings.id))
        .args(["--json", "profile-db", "--db"])
        .arg(database)
        .arg("--solution")
        .arg(Path::new(&target.settings.path).join(&target.unit))
        .args(["--profile", &target.profile])
        .output()
        .context("cannot run mixenc")?;
    let value: Value = serde_json::from_slice(&output.stdout).with_context(|| {
        format!(
            "mixenc profile-db: {}",
            String::from_utf8_lossy(&output.stderr).trim()
        )
    })?;
    if value["written"].as_bool() != Some(true) {
        bail!(
            "mixenc could not write the mirror database of {} {}: {}",
            target.unit,
            target.profile,
            value["problems"]
        );
    }
    Ok(PathBuf::from(value["dir"].as_str().unwrap_or_default()))
}

fn first_source(database: &Path) -> Option<PathBuf> {
    let entries: Vec<Value> = read_json(database).ok()?;
    entries.iter().find_map(|entry| {
        let file = PathBuf::from(entry["file"].as_str()?);
        let file = if file.is_absolute() {
            file
        } else {
            PathBuf::from(entry["directory"].as_str()?).join(file)
        };
        file.is_file().then_some(file)
    })
}

/// The column (bytes) where `name` is written as a whole word in `line`.
fn find_word(line: &str, name: &str) -> Option<usize> {
    let is_ident = |c: char| c.is_alphanumeric() || c == '_';
    let mut from = 0;
    while let Some(at) = line[from..].find(name) {
        let start = from + at;
        let end = start + name.len();
        let before = line[..start].chars().next_back();
        let after = line[end..].chars().next();
        if !before.is_some_and(is_ident) && !after.is_some_and(is_ident) {
            return Some(start);
        }
        from = end;
    }
    None
}

fn outline_lines(symbols: &[Value], level: usize, count: &mut usize, out: &mut String) {
    for s in symbols {
        *count += 1;
        if *count > 300 {
            return;
        }
        let range = if s.get("selectionRange").is_some() {
            &s["selectionRange"]
        } else {
            &s["location"]["range"]
        };
        out.push_str(&format!(
            "{}{} {} :{}\n",
            "  ".repeat(level),
            kind_name(s["kind"].as_u64().unwrap_or(0)),
            s["name"].as_str().unwrap_or_default(),
            range["start"]["line"].as_u64().unwrap_or(0) + 1
        ));
        if let Some(children) = s["children"].as_array() {
            outline_lines(children, level + 1, count, out);
        }
    }
}

fn kind_name(kind: u64) -> &'static str {
    match kind {
        2 => "module",
        3 => "namespace",
        5 => "class",
        6 => "method",
        8 => "field",
        9 => "constructor",
        10 => "enum",
        11 => "interface",
        12 => "function",
        13 => "variable",
        14 => "constant",
        22 => "enumerator",
        23 => "struct",
        26 => "type parameter",
        _ => "symbol",
    }
}

/// The text matches of a symbol's name that clangd did not count, each with the likely reason.
fn text_only(root: &Path, target: &Target, clangd: &Clangd, args: &Value) -> Result<String> {
    let symbol = string(args, "symbol").context("give symbol")?;
    let name = symbol.rsplit("::").next().unwrap_or(&symbol).to_string();
    let regex = regex::Regex::new(&format!(r"\b{}\b", regex::escape(&name)))?;
    let hits = search_files(&clangd.map, &regex, None, 2000)?;
    let counted: BTreeSet<(String, u64)> = clangd
        .last_refs
        .lock()
        .expect("refs")
        .iter()
        .map(|(p, l)| (path_key(p), *l))
        .collect();
    let analysed = analysed_files(root, target);
    let mut out = String::new();
    let mut rest = 0;
    let mut shown = 0;
    for (path, line, text) in hits {
        if counted.contains(&(path_key(&path), line as u64)) {
            continue;
        }
        rest += 1;
        if shown >= 100 {
            continue;
        }
        shown += 1;
        let reason = text_reason(&path, &text, &name, &analysed);
        out.push_str(&format!(
            "  {}:{}: {} — {reason}\n",
            clangd.map.show(&path),
            line,
            clip(&text)
        ));
    }
    Ok(if rest == 0 {
        "text search: nothing beyond clangd's references\n".to_string()
    } else {
        format!(
            "text search: {rest} more lines name it that clangd did not count{}:\n{out}",
            if rest > shown {
                format!(" ({shown} shown)")
            } else {
                String::new()
            }
        )
    })
}

/// The C/C++ files the pattern's index reaches (keys), when it is known.
fn analysed_files(root: &Path, target: &Target) -> Option<BTreeSet<String>> {
    let manifest: Value = read_json(
        &root
            .join("repos")
            .join(&target.settings.id)
            .join("cache")
            .join("analysed-files.json"),
    )
    .ok()?;
    Some(
        manifest[format!("{}|{}", target.unit, target.profile)]
            .as_array()?
            .iter()
            .filter_map(Value::as_str)
            .map(|p| path_key(Path::new(p)))
            .collect(),
    )
}

fn text_reason(
    path: &Path,
    text: &str,
    name: &str,
    analysed: &Option<BTreeSet<String>>,
) -> &'static str {
    let ext = path
        .extension()
        .and_then(|e| e.to_str())
        .unwrap_or_default()
        .to_ascii_lowercase();
    let cpp = matches!(
        ext.as_str(),
        "c" | "cc"
            | "cpp"
            | "cxx"
            | "c++"
            | "h"
            | "hh"
            | "hpp"
            | "hxx"
            | "inl"
            | "ipp"
            | "tlh"
            | "tli"
    );
    if matches!(ext.as_str(), "md" | "txt" | "rst" | "adoc" | "html" | "htm") {
        return "a document";
    }
    if !cpp {
        return "not C/C++ (another language or a resource)";
    }
    let before = text.find(name).map(|i| &text[..i]).unwrap_or(text);
    if before.contains("//") || before.trim_start().starts_with('*') || before.contains("/*") {
        return "in a comment";
    }
    if before.matches('"').count() % 2 == 1 {
        return "in a string";
    }
    if analysed
        .as_ref()
        .is_some_and(|set| !set.contains(&path_key(path)))
    {
        return "not in this pattern's database (no translation unit reads the file)";
    }
    "clangd did not resolve it to this symbol: another symbol of the same name, or code an #if leaves out in this pattern"
}

fn file_uri(path: &Path) -> String {
    let text = display_path(path).replace('\\', "/");
    let encoded: String = percent_encoding::utf8_percent_encode(&text, &URI).to_string();
    if encoded.starts_with('/') {
        format!("file://{encoded}")
    } else {
        format!("file:///{encoded}")
    }
}

const URI: percent_encoding::AsciiSet = percent_encoding::NON_ALPHANUMERIC
    .remove(b'/')
    .remove(b':')
    .remove(b'-')
    .remove(b'_')
    .remove(b'.')
    .remove(b'~');

fn uri_path(uri: &str) -> PathBuf {
    let rest = uri
        .strip_prefix("file:///")
        .or_else(|| uri.strip_prefix("file://"))
        .unwrap_or(uri);
    let decoded = percent_encoding::percent_decode_str(rest)
        .decode_utf8_lossy()
        .to_string();
    PathBuf::from(if cfg!(windows) {
        decoded.replace('/', "\\")
    } else {
        format!("/{decoded}")
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_word_is_found_whole() {
        assert_eq!(find_word("int Init(); int Initialize();", "Init"), Some(4));
        assert_eq!(find_word("Base::Init()", "Init"), Some(6));
        assert_eq!(find_word("ReInit()", "Init"), None);
    }

    #[test]
    fn uris_round_trip_with_japanese_and_spaces() {
        let path = PathBuf::from(r"C:\src\リポB\a b.cpp");
        let uri = file_uri(&path);
        assert!(uri.starts_with("file:///C:/src/"), "{uri}");
        assert_eq!(uri_path(&uri), path);
    }

    #[test]
    fn the_mirror_map_turns_paths_both_ways() {
        let map = PathMap {
            pairs: vec![(PathBuf::from(r"D:\m\repo"), PathBuf::from(r"C:\src\repo"))],
            repo: PathBuf::from(r"C:\src\repo"),
        };
        assert_eq!(
            map.original(Path::new(r"D:\m\repo\src\a.cpp")),
            PathBuf::from(r"C:\src\repo\src\a.cpp")
        );
        assert_eq!(
            map.mirror(Path::new(r"C:\src\repo\src\a.cpp")),
            PathBuf::from(r"D:\m\repo\src\a.cpp")
        );
        assert_eq!(
            map.original(Path::new(r"C:\Program Files\x.h")),
            PathBuf::from(r"C:\Program Files\x.h")
        );
        assert_eq!(map.show(Path::new(r"C:\src\repo\src\a.cpp")), "src/a.cpp");
    }

    #[test]
    fn a_text_match_says_why_clangd_did_not_count_it() {
        let none = None;
        assert_eq!(
            text_reason(Path::new("a.md"), "Init", "Init", &none),
            "a document"
        );
        assert_eq!(
            text_reason(Path::new("a.cpp"), "// calls Init", "Init", &none),
            "in a comment"
        );
        assert_eq!(
            text_reason(Path::new("a.cpp"), "log(\"Init\")", "Init", &none),
            "in a string"
        );
        assert!(text_reason(Path::new("a.rc"), "Init", "Init", &none).starts_with("not C/C++"));
        assert!(
            text_reason(Path::new("a.cpp"), "x.Init();", "Init", &none)
                .starts_with("clangd did not resolve")
        );
    }
}
