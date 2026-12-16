use crate::{
    fsutil, providers::ProviderId,
    sessions::{self, SessionScanPaths, parse_rfc3339},
    store::SwitchHistoryEntry,
};
use chrono::{DateTime, Datelike, Duration, Local, Timelike, Utc};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::{
    collections::{BTreeMap, HashSet, HashMap},
    fs, io::{BufRead, BufReader, Read, Seek, SeekFrom},
    path::{Path, PathBuf},
};
use uuid::Uuid;
mod ui;
mod pricing;
pub use ui::Dashboard;
#[cfg(test)]
mod tests;

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Rate {
    prefix: String,
    usd: [f64; 4],
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    manual: bool,
    // Catalog copies match one model, and absent prices are not free.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    catalog_missing: Option<[bool; 4]>,
}

const DEFAULT_RATES: [(&str, [f64; 4]); 12] = [
    ("gpt-4o", [2.5, 10., 1.25, 0.]),
    ("gpt-4o-mini", [0.15, 0.6, 0.075, 0.]),
    ("gpt-4.1", [2., 8., 0.5, 0.]),
    ("gpt-4.1-mini", [0.4, 1.6, 0.1, 0.]),
    ("gpt-4.1-nano", [0.1, 0.4, 0.025, 0.]),
    ("gpt-5-codex", [1.25, 10., 0.125, 0.]),
    ("gpt-5-mini", [0.25, 2., 0.025, 0.]),
    ("gpt-5.2-codex", [1.75, 14., 0.175, 0.]),
    ("claude-sonnet-4", [3., 15., 0.3, 3.75]),
    ("claude-opus-4-5", [5., 25., 0.5, 6.25]),
    ("claude-haiku-4-5", [1., 5., 0.1, 1.25]),
    ("claude-3-5-haiku", [0.8, 4., 0.08, 1.]),
];

pub fn defaults() -> Vec<Rate> {
    DEFAULT_RATES.into_iter().map(|(prefix, usd)| Rate { prefix: prefix.into(), usd, manual: false, catalog_missing: None }).collect()
}

impl Rate {
    fn is_manual(&self) -> bool {
        // Pre-catalog settings stored the bundled rates alongside any user edits.
        self.manual || !DEFAULT_RATES.contains(&(self.prefix.as_str(), self.usd))
    }
}

#[derive(Default, Clone, Copy, Serialize, Deserialize, PartialEq)]
struct Counts {
    turns: u64,
    tools: u64,
    input: u64,
    output: u64,
    read: u64,
    write: u64,
    reason: u64,
    seconds: u64,
}

impl Counts {
    fn add(&mut self, b: Self) {
        self.turns += b.turns;
        self.tools += b.tools;
        self.seconds += b.seconds;
        self.input += b.input;
        self.output += b.output;
        self.read += b.read;
        self.write += b.write;
        self.reason += b.reason;
    }
    fn tokens(self) -> u64 {
        self.input + self.output + self.read + self.write
    }
    fn usage(v: &Value) -> Self {
        let get = |k: &str| v[k].as_u64().unwrap_or(0);
        Self {
            input: get("input_tokens"),
            output: get("output_tokens"),
            read: get("cached_input_tokens").max(get("cache_read_input_tokens")).max(get("cache_read_tokens")),
            write: get("cache_creation_input_tokens").max(get("cache_write_input_tokens")).max(get("cache_write_tokens")),
            reason: get("reasoning_output_tokens").max(v["output_tokens_details"]["thinking_tokens"].as_u64().unwrap_or(0)),
                ..Default::default()
        }
    }
    fn delta(self, old: Self) -> Self {
        Self {
            input: self.input.saturating_sub(old.input),
            output: self.output.saturating_sub(old.output),
            read: self.read.saturating_sub(old.read),
            write: self.write.saturating_sub(old.write),
            reason: self.reason.saturating_sub(old.reason),
                ..Default::default()
        }
    }
}

// Keep numeric deltas for switches and quota boundaries inside an hour.
#[derive(Default, Serialize, Deserialize)]
struct Bucket {
    hour: i64,
    model: String,
    project: String,
    total: Counts,
    points: Vec<(i64, Counts)>,
}

impl Bucket {
    fn push(&mut self, t: i64, n: Counts) {
        self.total.add(n);
        if let Some((last, previous)) = self.points.last_mut() {
            if *last == t {
                previous.add(n);
                return;
            }
        }
        if n != Counts::default() || self.points.is_empty() {
            self.points.push((t, n));
        }
    }
}

#[derive(Default, Serialize, Deserialize)]
struct Entry {
    size: u64,
    mtime: u128,
    offset: u64,
    #[serde(default)]
    checkpoint: Option<u64>,
    tool: Option<ProviderId>,
    model: String,
    project: String,
    last: Option<i64>,
    seen: HashSet<u64>,
    buckets: Vec<Bucket>,
    pending: Option<Bucket>,
    baseline: Counts,
    cumulative: Option<Counts>,
    turn: String,
    user_seen: bool,
    response_seen: bool,
    workspaces: BTreeMap<String, String>,
}

fn fingerprint(s: &str) -> u64 {
    digest(s.as_bytes())
}

fn digest(bytes: &[u8]) -> u64 {
    use sha2::{Digest, Sha256};
    u64::from_le_bytes(Sha256::digest(bytes)[..8].try_into().unwrap())
}

// Detect a log replaced or truncated and regrown between scans, without caching its text.
fn checkpoint(file: &mut fs::File, offset: u64) -> std::io::Result<u64> {
    let mut buf = [0; 512];
    let n = offset.min(buf.len() as u64);
    file.seek(SeekFrom::Start(offset - n))?;
    file.read_exact(&mut buf[..n as usize])?;
    Ok(digest(&buf[..n as usize]))
}

impl Entry {
    fn rows(&self) -> impl Iterator<Item = &Bucket> {
        self.buckets.iter().chain(self.pending.iter())
    }
    fn bucket(&self, t: i64) -> Bucket {
        Bucket {
            hour: t.div_euclid(3600),
            model: self.model.clone(),
            project: self.project.clone(),
                ..Default::default()
        }
    }
    fn record(&mut self, t: i64, n: Counts) {
        let hour = t.div_euclid(3600);
        if let Some(b) =
            self.buckets.iter_mut().rev().take(8).find(|b|
            b.hour == hour && b.model == self.model &&
            b.project == self.project) {
            b.push(t, n);
        } else {
            let mut b = self.bucket(t);
            b.push(t, n);
            self.buckets.push(b);
        }
    }
    // Keep the open turn replaceable across index refreshes. Only the last
    // sample contributes, even if the same cumulative total occurs repeatedly.
    fn finish(&mut self) {
        if let Some(b) = self.pending.take() {
            for (t, n) in b.points { self.record(t, n); }
        }
        if let Some(c) = self.cumulative.take() { self.baseline = c; }
        self.user_seen = false;
        self.response_seen = false;
    }
    fn codex(&mut self, v: &Value, t: i64, n: &mut Counts) {
        let p = &v["payload"];
        let kind = v["type"].as_str().unwrap_or("");
        let sub = p["type"].as_str().unwrap_or("");
        let id = p["turn_id"].as_str().unwrap_or("");
        if kind == "turn_context" || sub == "task_started" {
            if !id.is_empty() && id != self.turn {
                if !self.turn.is_empty() || self.pending.is_some() {
                    self.finish();
                }
                self.turn = id.into();
            }
        }
        if matches!(kind,"turn_context"|"session_meta"|"token_usage_record") {
            if let Some(s) = p["cwd"].as_str() { self.project = s.into(); }
            if let Some(s) = p["model"].as_str() {
                if self.model.is_empty() {
                    for b in &mut self.buckets { b.model = s.into(); }
                }
                self.model = s.into();
                if kind == "token_usage_record" {
                    if let Some(b) = &mut self.pending { b.model = s.into(); }
                }
            }
        }
        match (kind, sub) {
            ("event_msg", "user_message") => {
                if self.user_seen { self.finish(); }
                if !self.response_seen { n.turns = 1; }
                self.user_seen = true;
            }
            ("response_item", "message") if p["role"] == "user" => {
                if self.response_seen && self.turn.is_empty() &&
                    self.pending.is_some() {
                    self.finish();
                }
                if !self.user_seen && !self.response_seen { n.turns = 1; }
                self.response_seen = true;
            }
            ("event_msg", "task_complete" | "turn_aborted") => {
                self.finish();
                self.turn.clear();
            }
            ("response_item",
            "function_call" | "custom_tool_call" | "web_search_call" |
                "local_shell_call" | "mcp_tool_call") => n.tools = 1,
            ("event_msg", "token_count") => {
                let info = &p["info"];
                let mut usage =
                    if info["total_token_usage"].is_object() {
                    let c = Counts::usage(&info["total_token_usage"]);
                    self.cumulative = Some(c);
                    if c.input < self.baseline.input ||
                        c.output < self.baseline.output {
                        c
                    } else { c.delta(self.baseline) }
                } else if info["last_token_usage"].is_object() {
                    Counts::usage(&info["last_token_usage"])
                } else { return };
                usage.input = usage.input.saturating_sub(usage.read);
                let mut b = self.bucket(t);
                b.push(t, usage);
                self.pending = Some(b);
            }
            _ => {}
        }
    }
    fn line(&mut self, tool: ProviderId, v: &Value, history: bool) {
        if history {
            if let (Some(id), Some(w)) =
                (v["conversationId"].as_str(), v["workspace"].as_str()) {
                self.workspaces.insert(id.into(),
                sessions::agy::decode_workspace_uri(w).unwrap_or_else(||
                    w.into()));
            }
            return;
        }
        let Some(ts) =
            v["timestamp"].as_str().or_else(||
            v["created_at"].as_str()).and_then(parse_rfc3339) else {
            return
        };
        let t = ts.timestamp();
        let mut n = Counts::default();
        let kind = v["type"].as_str().unwrap_or("");
        match tool {
            ProviderId::Codex => self.codex(v, t, &mut n),
            ProviderId::Claude => {
                let m = &v["message"];
                if let Some(s) = v["cwd"].as_str() {
                    self.project = s.into();
                }
                if let Some(s) =
                    m["model"].as_str().filter(|s| *s != "<synthetic>") {
                    if self.model.is_empty() {
                        for b in &mut self.buckets { b.model = s.into(); }
                    }
                    self.model = s.into();
                }
                let blocks =
                    m["content"].as_array().map(Vec::as_slice).unwrap_or_default();
                if kind == "assistant" {
                    let fresh = m["id"].as_str().is_none_or(|id|
                        self.seen.insert(fingerprint(id)));
                    // Streaming fragments can carry the ID before any usage.
                    if m["usage"].is_object() && m["id"].as_str().is_none_or(|id|
                        self.seen.insert(fingerprint(&format!("usage:{id}")))) {
                        n = Counts::usage(&m["usage"]);
                    }
                    for b in
                        blocks.iter().filter(|b|
                        b["type"] == "tool_use" || b["type"] == "server_tool_use") {
                        if b["id"].as_str().map_or(fresh,
                        |id| self.seen.insert(fingerprint(id))) {
                            n.tools += 1;
                        }
                    }
                } else if kind == "user" && v["isMeta"] != true &&
                    !blocks.iter().any(|b| b["type"] == "tool_result") &&
                    v["uuid"].as_str().is_none_or(|id|
                    self.seen.insert(fingerprint(id))) {
                    n.turns = 1;
                }
            }
            ProviderId::Agy => {
                if let Some(s) = v["model"].as_str() {
                    if self.model.is_empty() {
                        for b in &mut self.buckets { b.model = s.into(); }
                    }
                    self.model = s.into();
                }
                if let Some(s) = v["cwd"].as_str() {
                    self.project = s.into();
                }
                n = Counts::usage(v);
                n.turns = u64::from(kind == "USER_INPUT");
                n.tools =
                    v["tool_calls"].as_array().map_or(0, |a| a.len() as u64);
            }
        }
        if let Some(mut prev) = self.last.filter(|&p| p < t && t - p <= 600) {
            while prev < t {
                let end = t.min((prev.div_euclid(3600) + 1) * 3600);
                self.record(prev,
                Counts {
                    seconds: (end - prev) as u64,
                        ..Default::default()
                });
                prev = end;
            }
        }
        self.last = Some(t);
        self.record(t, n);
    }
}

fn read_file(path: &Path, tool: ProviderId, mut e: Entry) -> std::io::Result<Entry> {
    let mut file = sessions::open_shared_readonly(path)?;
    let meta = file.metadata()?;
    let size = meta.len();
    let mtime = meta.modified()?.duration_since(std::time::UNIX_EPOCH).unwrap_or_default().as_nanos();
    if e.tool != Some(tool) || e.offset > e.size {
        e = Entry::default();
    }
    if e.size == size && e.mtime == mtime && e.offset <= size {
        return Ok(e);
    }
    if size <= e.size
        || mtime < e.mtime
        || (e.offset > 0 && Some(checkpoint(&mut file, e.offset)?) != e.checkpoint)
    {
        e = Entry::default();
    }
    file.seek(SeekFrom::Start(e.offset))?;
    let mut reader = BufReader::new((&mut file).take(size - e.offset));
    let history = path.ends_with("history.jsonl");
    let mut buf = Vec::new();
    loop {
        buf.clear();
        let len = reader.read_until(b'\n', &mut buf)?;
        if len == 0 {
            break;
        }
        match serde_json::from_slice::<Value>(&buf) {
            Ok(v) => e.line(tool, &v, history),
            Err(_) if !buf.ends_with(b"\n") => break,
            Err(_) => {}
        }
        e.offset += len as u64;
    }
    e.checkpoint = Some(checkpoint(&mut file, e.offset)?);
    e.size = size;
    e.mtime = mtime;
    e.tool = Some(tool);
    Ok(e)
}

type Index = BTreeMap<PathBuf, Entry>;
fn index(
    cache: &Path,
    files: Vec<(PathBuf, ProviderId)>,
    mut progress: impl FnMut(usize, usize),
) -> anyhow::Result<Index> {
    let mut old: Index =
        fs::read(cache).ok().and_then(|s| serde_json::from_slice(&s).ok()).unwrap_or_default();
    let mut changed = old.len() != files.len();
    let mut next = Index::new();
    let count = files.len();
    progress(0, count);
    for (i, (path, tool)) in files.into_iter().enumerate() {
        let previous = old.remove(&path).unwrap_or_default();
        let stamp = (previous.size, previous.mtime, previous.tool);
        if let Ok(e) = read_file(&path, tool, previous) {
            changed |= stamp != (e.size, e.mtime, e.tool);
            next.insert(path, e);
        } else {
            changed = true;
        }
        if (i + 1) % 32 == 0 || i + 1 == count {
            progress(i + 1, count);
        }
    }
    if changed || !cache.exists() {
        fsutil::atomic_write(cache, &serde_json::to_vec(&next)?)?;
    }
    Ok(next)
}

fn local_meta(path: &Path) -> Option<fs::Metadata> {
    use std::os::windows::fs::MetadataExt;
    let meta = fs::symlink_metadata(path).ok()?;
    (meta.file_attributes() & windows_sys::Win32::Storage::FileSystem::FILE_ATTRIBUTE_REPARSE_POINT == 0)
        .then_some(meta)
}

pub fn instances(root: &Path) -> Vec<(PathBuf, ProviderId, Uuid)> {
    #[derive(Deserialize)]
    struct Marker {
        profile_id: Uuid,
        provider: ProviderId,
    }
    let dir = root.join("instances");
    if !local_meta(&dir).is_some_and(|m| m.is_dir()) {
        return vec![];
    }
    let Ok(entries) = fs::read_dir(dir) else { return vec![] };
    entries
        .flatten()
        .filter_map(|entry| {
            Uuid::parse_str(entry.file_name().to_str()?).ok()?;
            let home = entry.path();
            if !local_meta(&home)?.is_dir() {
                return None;
            }
            let marker = home.join("aiswitching.json");
            let meta = local_meta(&marker)?;
            if !meta.is_file() || meta.len() > 4096 {
                return None;
            }
            let Marker { provider, profile_id } = serde_json::from_slice(&fs::read(marker).ok()?).ok()?;
            if provider == ProviderId::Agy {
                return None;
            }
            let subdirs = if provider == ProviderId::Codex {
                &["sessions", "archived_sessions"][..]
            } else {
                &["projects"][..]
            };
            for sub in subdirs {
                let path = home.join(sub);
                if path.exists() && !local_meta(&path)?.is_dir() {
                    return None;
                }
            }
            Some((home, provider, profile_id))
        })
        .collect()
}

fn discover(paths: &SessionScanPaths) -> (Vec<(PathBuf, ProviderId)>, HashMap<PathBuf, Uuid>) {
    fn walk(dir: &Path, depth: u8, tool: ProviderId, out: &mut Vec<(PathBuf, ProviderId)>) {
        if depth == 0 || !local_meta(dir).is_some_and(|m| m.is_dir()) {
            return;
        }
        let Ok(entries) = fs::read_dir(dir) else { return };
        for entry in entries.flatten() {
            use std::os::windows::fs::MetadataExt;
            let Ok(ft) = entry.metadata() else { continue };
            if ft.file_attributes() & windows_sys::Win32::Storage::FileSystem::FILE_ATTRIBUTE_REPARSE_POINT
                != 0
            {
                continue;
            }
            let path = entry.path();
            if ft.is_dir() {
                walk(&path, depth - 1, tool, out);
            } else if ft.is_file()
                && path.extension().is_some_and(|x| x == "jsonl")
                && match tool {
                    ProviderId::Claude => true,
                    ProviderId::Codex => entry.file_name().to_string_lossy().starts_with("rollout-"),
                    ProviderId::Agy => entry.file_name().to_string_lossy().starts_with("transcript"),
                }
            {
                out.push((path, tool));
            }
        }
    }
    fn cli(home: &Path, tool: ProviderId, files: &mut Vec<(PathBuf, ProviderId)>) {
        if tool == ProviderId::Codex {
            if home.join("sessions").is_dir() || home.join("archived_sessions").is_dir() {
                for sub in ["sessions", "archived_sessions"] {
                    walk(&home.join(sub), 5, tool, files);
                }
            } else {
                walk(home, 2, tool, files);
            }
        } else {
            walk(&home.join("projects"), 6, tool, files);
        }
    }
    let mut files = Vec::new();
    cli(&paths.codex_home, ProviderId::Codex, &mut files);
    cli(&paths.claude_config, ProviderId::Claude, &mut files);
    for sub in ["antigravity-cli", "antigravity"] {
        let root = paths.gemini_dir.join(sub);
        let h = root.join("history.jsonl");
        if h.is_file() {
            files.push((h, ProviderId::Agy));
        }
        walk(&root.join("brain"), 5, ProviderId::Agy, &mut files);
    }
    let mut isolated = HashMap::new();
    for (home, tool, id) in instances(&paths.vault_root) {
        let offset = files.len();
        cli(&home, tool, &mut files);
        isolated.extend(files[offset..].iter().map(|(p, _)| (p.clone(), id)));
    }
    (files, isolated)
}

fn period<T: chrono::TimeZone>(t: DateTime<T>, i: usize) -> String
where
    T::Offset: std::fmt::Display,
{
    local_period(t.naive_local(), i)
}

fn local_period(t: chrono::NaiveDateTime, i: usize) -> String {
    if i == 2 {
        return (t.date() - Duration::days(t.weekday().num_days_from_monday() as i64)).to_string();
    }
    t.format(["%Y-%m-%d %H", "%Y-%m-%d", "", "%Y-%m", "%Y"][i]).to_string()
}

fn quote(s: &str) -> String {
    let prefix = if s.starts_with(['=', '+', '-', '@', '\t', '\r']) { "'" } else { "" };
    format!("\"{prefix}{}\"", s.replace('"', "\"\""))
}
