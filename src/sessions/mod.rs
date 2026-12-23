use crate::i18n::t;
pub mod agy;
pub mod claude;
pub mod codex;
pub mod process;
pub mod timeline;
pub mod presentation;
mod monitor;
mod wsl;
pub use monitor::{Activity, AlertPreferences, SessionMonitor, format_session_alert};
#[cfg(test)]
use monitor::SessionAlert;
#[cfg(test)]
pub(crate) use monitor::AgentSummary;

use crate::{
    logs::mask_secrets,
    providers::{ALL_PROVIDERS, ProviderId},
    store::{self, Profile, SwitchHistoryEntry},
};
use anyhow::{Context, Result};
use chrono::{DateTime, Local, Utc};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::{
    cmp::Reverse,
    collections::{BTreeMap, HashMap, HashSet},
    fs::{self, File, OpenOptions},
    io::{self, Read, Seek, SeekFrom},
    os::windows::fs::OpenOptionsExt,
    path::{Path, PathBuf},
};
use windows_sys::Win32::{
    Foundation::HWND,
    UI::Controls::Dialogs::{
        GetSaveFileNameW, OFN_NOCHANGEDIR, OFN_OVERWRITEPROMPT, OFN_PATHMUSTEXIST, OPENFILENAMEW,
    },
};

pub const DEFAULT_TAIL_BYTES: u64 = 2 * 1024 * 1024;
pub const SUMMARY_HEAD_BYTES: usize = 32 * 1024;
const MAX_TAIL_BYTES: u64 = 16 * 1024 * 1024;
pub const SUMMARY_TAIL_BYTES: u64 = 128 * 1024;
pub const RUNNING_WINDOW_SECS: i64 = 2 * 60;
pub const IDLE_WINDOW_SECS: i64 = 30 * 60;
pub const STALLED_WINDOW_SECS: i64 = 10 * 60;

const FILE_SHARE_READ: u32 = 0x0000_0001;
const FILE_SHARE_WRITE: u32 = 0x0000_0002;
const FILE_SHARE_DELETE: u32 = 0x0000_0004;
const ERROR_SHARING_VIOLATION: i32 = 32;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum EventKind {
    User,
    Assistant,
    Thinking,
    ToolCall,
    ToolResult,
    System,
}

impl EventKind {
    pub fn label(self) -> &'static str {
        match self {
            Self::User => t("sessions.user"),
            Self::Assistant => t("sessions.assistant"),
            Self::Thinking => t("sessions.thinking"),
            Self::ToolCall => t("sessions.call"),
            Self::ToolResult => t("sessions.result"),
            Self::System => t("sessions.system"),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct SessionEvent {
    pub time: Option<DateTime<Utc>>,
    pub kind: EventKind,
    pub text: String,
    pub tool_name: Option<String>,
    #[serde(default)]
    pub meta: ToolMeta,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ToolMeta {
    pub call_id: Option<String>,
    pub parent_id: Option<String>,
    pub is_error: bool,
    pub pending: bool,
    pub completed: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum SessionStatus {
    Running,
    Uncertain,
    Idle,
    Finished,
}

impl SessionStatus {
    pub fn busy(self) -> bool {
        matches!(self, Self::Running | Self::Uncertain)
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Running => t("sessions.running"),
            Self::Uncertain => t("sessions.uncertain"),
            Self::Idle => t("sessions.idle"),
            Self::Finished => t("sessions.finished"),
        }
    }

    pub fn sort_rank(self) -> u8 {
        match self {
            Self::Running => 0,
            Self::Uncertain => 1,
            Self::Idle => 2,
            Self::Finished => 3,
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct TokenUsage {
    pub input_tokens: u64,
    pub output_tokens: u64,
    pub cache_read_tokens: u64,
    pub cache_write_tokens: u64,
    pub total_tokens: u64,
}

impl TokenUsage {
    pub fn effective_total(&self) -> u64 {
        if self.total_tokens > 0 {
            self.total_tokens
        } else {
            self.input_tokens.saturating_add(self.output_tokens)
        }
    }

    pub fn add_assign(&mut self, other: TokenUsage) {
        let self_total = self.effective_total();
        let other_total = other.effective_total();
        self.input_tokens = self.input_tokens.saturating_add(other.input_tokens);
        self.output_tokens = self.output_tokens.saturating_add(other.output_tokens);
        self.cache_read_tokens = self.cache_read_tokens.saturating_add(other.cache_read_tokens);
        self.cache_write_tokens = self.cache_write_tokens.saturating_add(other.cache_write_tokens);
        self.total_tokens = self_total.saturating_add(other_total);
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct SessionSummary {
    #[serde(default)]
    pub origin: Option<String>,
    #[serde(skip)]
    pub(crate) snapshot: Option<TranscriptSnapshot>,
    #[serde(default)]
    pub pid: Option<u32>,
    pub tool: ProviderId,
    pub id: String,
    pub project_dir: Option<String>,
    pub started: Option<DateTime<Utc>>,
    pub last_activity: Option<DateTime<Utc>>,
    pub status: SessionStatus,
    #[serde(skip)]
    pub liveness: Liveness,
    #[serde(skip)]
    pub log_mtime: Option<DateTime<Utc>>,
    #[serde(skip)]
    pub tool_present: bool,
    #[serde(default)]
    pub activity: Activity,
    #[serde(skip)]
    pub execution: Option<monitor::Execution>,
    #[serde(skip)]
    pub agents: Vec<monitor::AgentSummary>,
    #[serde(default)]
    pub instance: Option<uuid::Uuid>,
    #[serde(default)]
    pub profile_id: Option<uuid::Uuid>,
    pub account_label: Option<String>,
    pub title: String,
    pub model: Option<String>,
    pub log_path: Option<PathBuf>,
    pub file_size: u64,
    pub tokens: TokenUsage,
    pub partial_only: bool,
    pub note: Option<String>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum SessionFilter {
    Running,
    Uncertain,
    Waiting,
    Completed,
    Idle,
    Error,
    Finished,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug, Default, Hash, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum SessionTab {
    #[default]
    Working,
    Waiting,
    Open,
    Done,
    All,
}

#[derive(Default, Clone, Debug, Serialize)]
pub struct SessionCounts {
    pub working: usize,
    pub waiting: usize,
    pub open: usize,
    pub done: usize,
    pub all: usize,
}

impl SessionCounts {
    pub fn open_for_switch(sessions: &[SessionSummary], tool: ProviderId) -> usize {
        let counts = Self::of(sessions.iter().filter(|s|
            s.tool == tool && s.instance.is_none() && s.origin.is_none()));
        counts.all - counts.done
    }

    pub fn of<'a>(sessions: impl IntoIterator<Item = &'a SessionSummary>) -> Self {
        let mut counts = Self::default();
        for s in sessions {
            counts.all += 1;
            match s.tab() {
                SessionTab::Working => counts.working += 1,
                SessionTab::Waiting => counts.waiting += 1,
                SessionTab::Open => counts.open += 1,
                SessionTab::Done => counts.done += 1,
                SessionTab::All => unreachable!(),
            }
        }
        counts
    }
}

impl SessionSummary {
    pub fn tab(&self) -> SessionTab {
        if self.status == SessionStatus::Finished {
            SessionTab::Done
        } else if matches!(self.activity, Activity::Approval | Activity::Input) {
            SessionTab::Waiting
        } else if self.status.busy() {
            SessionTab::Working
        } else {
            SessionTab::Open
        }
    }

    pub fn in_tab(&self, tab: SessionTab) -> bool {
        tab == SessionTab::All || self.tab() == tab
    }

    pub fn external(&self) -> bool {
        self.status.busy() || self.liveness == Liveness::Alive || self.can_override_external()
    }

    pub fn can_override_external(&self) -> bool {
        self.status == SessionStatus::Idle && self.liveness == Liveness::Unknown && self.tool_present
    }

    pub fn filter_status(&self) -> SessionFilter {
        match (self.status, self.activity) {
            // Failures remain actionable even after the process exits.
            (_, Activity::Error) => SessionFilter::Error,
            (SessionStatus::Finished, _) => SessionFilter::Finished,
            (_, Activity::Approval | Activity::Input) => SessionFilter::Waiting,
            (_, Activity::Completed) => SessionFilter::Completed,
            (SessionStatus::Uncertain, _) => SessionFilter::Uncertain,
            (SessionStatus::Running, _) => SessionFilter::Running,
            (SessionStatus::Idle, _) => SessionFilter::Idle,
        }
    }

    pub fn resume_command(&self) -> Option<String> {
        if self.origin.is_some() || self.instance.is_some() { return None; }
        resume_command(self.tool, &self.id)
    }

    pub fn scoped_id(&self) -> std::borrow::Cow<'_, str> {
        if let Some(origin) = &self.origin {
            return format!("@wsl:{origin}:{}", self.id).into();
        }
        match self.instance {
            Some(id) => format!("@{id}:{}", self.id).into(),
            None => self.id.as_str().into(),
        }
    }

    pub fn key(&self) -> (ProviderId, String) {
        (self.tool, self.scoped_id().into_owned())
    }
}

impl ParsedSession {
    fn set_turn(&mut self, active: bool) {
        self.state_seen = true;
        self.turn_active = active;
    }
}

#[derive(Clone, Debug, Default)]
pub struct ParsedSession {
    pub turn_active: bool,
    state_seen: bool,
    execution: Option<monitor::Execution>,
    parent_thread: Option<(String, String)>,
    pub activity: Activity,
    pub events: Vec<SessionEvent>,
    pub id: Option<String>,
    pub project_dir: Option<String>,
    pub started: Option<DateTime<Utc>>,
    pub last_activity: Option<DateTime<Utc>>,
    pub model: Option<String>,
    pub title: Option<String>,
    pub tokens: TokenUsage,
}

#[derive(Clone, Debug)]
pub struct SessionScanPaths {
    pub vault_root: PathBuf,
    pub codex_home: PathBuf,
    pub claude_config: PathBuf,
    pub gemini_dir: PathBuf,
}

#[derive(Clone, Debug, Default)]
pub struct SessionStats {
    pub counts: SessionCounts,
    pub total_tokens: TokenUsage,
    pub tokens_by_tool: BTreeMap<ProviderId, TokenUsage>,
    pub tokens_by_account: BTreeMap<String, TokenUsage>,
}

/// Redacts tokens, API keys, Bearer headers, `sk-...` strings, and JWTs before display or export.
pub fn redact(input: &str) -> String {
    let masked = mask_secrets(input);
    mask_basic_auth(&masked)
}

fn mask_basic_auth(input: &str) -> String {
    let bytes = input.as_bytes();
    let mut out = String::with_capacity(input.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes.len() - i >= 6
            && bytes[i..i + 5].eq_ignore_ascii_case(b"basic")
            && bytes[i + 5].is_ascii_whitespace()
            && (i == 0 || !bytes[i - 1].is_ascii_alphanumeric())
        {
            let mut j = i + 5;
            while j < bytes.len() && bytes[j].is_ascii_whitespace() {
                j += 1;
            }
            let tok_start = j;
            while j < bytes.len()
                && (bytes[j].is_ascii_alphanumeric() || matches!(bytes[j], b'+' | b'/' | b'='))
            {
                j += 1;
            }
            if j - tok_start >= 12 {
                out.push_str(&input[i..tok_start]);
                out.push_str("[MASKED]");
                i = j;
                continue;
            }
        }
        let ch = input[i..].chars().next().unwrap();
        out.push(ch);
        i += ch.len_utf8();
    }
    out
}

pub fn open_shared_readonly(path: &Path) -> io::Result<File> {
    OpenOptions::new()
        .read(true)
        .share_mode(FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE)
        .open(path)
}

/// Grow the initial window up to 16 MiB if it contains only a partial leading record.
/// When truncated, advances past the first newline so no partial leading line is returned.
pub fn read_tail_bytes(path: &Path, max_bytes: u64) -> io::Result<(Vec<u8>, u64, bool)> {
    let mut file = open_shared_readonly(path)?;
    let len = file.metadata()?.len();
    let mut window = max_bytes.clamp(1, MAX_TAIL_BYTES);
    loop {
        let start = len.saturating_sub(window);
        file.seek(SeekFrom::Start(start))?;
        let mut buf = Vec::with_capacity((len - start) as usize);
        (&mut file).take(len - start).read_to_end(&mut buf)?;
        if start == 0 {
            return Ok((buf, len, false));
        }
        if let Some(pos) = buf.iter().position(|&b| b == b'\n') {
            buf.drain(..=pos);
            if !buf.iter().all(u8::is_ascii_whitespace) {
                return Ok((buf, len, true));
            }
        }
        if window == MAX_TAIL_BYTES {
            return Ok((Vec::new(), len, true));
        }
        window = (window * 2).min(MAX_TAIL_BYTES);
    }
}

pub fn file_mtime_utc(path: &Path) -> Option<DateTime<Utc>> {
    let meta = fs::metadata(path).ok()?;
    let modified = meta.modified().ok()?;
    Some(DateTime::<Utc>::from(modified))
}

#[derive(Clone, Copy, Default, Debug, PartialEq, Eq)]
pub enum Liveness {
    Alive,
    Dead,
    #[default]
    Unknown,
}

fn quiet_log(mtime: Option<DateTime<Utc>>, now: DateTime<Utc>) -> bool {
    mtime.is_some_and(|at| now - at > chrono::Duration::seconds(RUNNING_WINDOW_SECS))
}

fn lock_liveness(path: &Path, missing_is_dead: bool) -> Liveness {
    match OpenOptions::new().read(true).share_mode(0).open(path) {
        Ok(_) => Liveness::Dead,
        Err(err) if missing_is_dead && err.kind() == io::ErrorKind::NotFound => Liveness::Dead,
        Err(err) if err.raw_os_error() == Some(ERROR_SHARING_VIOLATION) => Liveness::Alive,
        Err(_) => Liveness::Unknown,
    }
}

pub fn determine_status(
    turn_active: bool,
    liveness: Liveness,
    log_mtime: Option<DateTime<Utc>>,
    now: DateTime<Utc>,
) -> SessionStatus {
    use SessionStatus::*;
    match liveness {
        Liveness::Alive => if turn_active { Running } else { Idle },
        Liveness::Dead => Finished,
        Liveness::Unknown => {
            let Some(age) = log_mtime.map(|at| now - at) else { return Finished };
            if age > chrono::Duration::seconds(IDLE_WINDOW_SECS) {
                Finished
            } else if !turn_active {
                Idle
            } else if age <= chrono::Duration::seconds(RUNNING_WINDOW_SECS) {
                Running
            } else {
                Uncertain
            }
        }
    }
}

pub type RunningSessions = HashSet<(ProviderId, Option<uuid::Uuid>, String)>;

#[derive(Default)]
pub struct ScanInputs<'a> {
    pub wsl: bool,
    pub processes: Option<&'a process::ProcessSnapshot>,
    pub running: RunningSessions,
    pub history: &'a [SwitchHistoryEntry],
    pub profiles: &'a [Profile],
    pub instance: Option<uuid::Uuid>,
}

impl ScanInputs<'_> {
    fn liveness(&self, tool: ProviderId, id: &str, evidence: impl FnOnce() -> Liveness) -> Liveness {
        if self.wsl { return Liveness::Unknown; }
        let own = evidence();
        if own == Liveness::Alive || (!self.running.is_empty() && self.running.contains(&(tool, self.instance, id.to_owned()))) {
            Liveness::Alive
        } else if own == Liveness::Dead || self.processes.is_some_and(|p| !p.has_tool(tool)) {
            Liveness::Dead
        } else {
            Liveness::Unknown
        }
    }
}

fn resolve_state(active: bool, activity: Activity, live: Liveness, mtime: Option<DateTime<Utc>>, now: DateTime<Utc>) -> (SessionStatus, Activity) {
    let status = determine_status(active, live, mtime, now);
    let activity = if active && live == Liveness::Dead {
        Activity::Interrupted
    } else if status == SessionStatus::Finished && activity.live_only() {
        Activity::default()
    } else {
        activity
    };
    (status, activity)
}

pub fn resume_command(tool: ProviderId, id: &str) -> Option<String> {
    let clean_id = id.trim();
    if clean_id.is_empty() || clean_id.starts_with('-') || clean_id.len() > 128
        || !clean_id.bytes().all(|c| c.is_ascii_alphanumeric() || matches!(c, b'-' | b'_')) {
        return None;
    }
    match tool {
        ProviderId::Codex => Some(format!("codex resume {clean_id}")),
        ProviderId::Claude => Some(format!("claude --resume {clean_id}")),
        ProviderId::Agy => None,
    }
}

pub fn compute_stats(sessions: &[SessionSummary]) -> SessionStats {
    let mut stats = SessionStats {
        counts: SessionCounts::of(sessions),
        ..Default::default()
    };
    for pid in ALL_PROVIDERS {
        stats.tokens_by_tool.insert(pid, TokenUsage::default());
    }

    for s in sessions {
        stats.total_tokens.add_assign(s.tokens);
        stats
            .tokens_by_tool
            .entry(s.tool)
            .or_default()
            .add_assign(s.tokens);
        if s.tokens.effective_total() > 0 {
            let label = s
                .account_label
                .as_deref()
                .filter(|v| !v.is_empty())
                .unwrap_or(t("sessions.unassigned"))
                .to_owned();
            stats
                .tokens_by_account
                .entry(label)
                .or_default()
                .add_assign(s.tokens);
        }
    }

    stats
}

pub fn format_token_count(n: u64) -> String {
    if n >= 1_000_000 {
        format!("{:.2}M", n as f64 / 1_000_000.0)
    } else if n >= 1_000 {
        format!("{:.1}K", n as f64 / 1_000.0)
    } else {
        n.to_string()
    }
}

pub fn export_session_markdown(summary: &SessionSummary, events: &[SessionEvent]) -> String {
    let mut out = String::new();
    let title = redact(&summary.title);
    out.push_str(&format!("# {title}\n\n"));
    out.push_str(&format!("- **{}:** {}\n", t("sessions.tool"), summary.tool.display_name()));
    out.push_str(&format!("- **{}:** `{}`\n", t("sessions.id"), redact(&summary.id)));
    out.push_str(&format!("- **{}:** {}\n", t("sessions.status"), summary.status.label()));
    if let Some(dir) = summary.project_dir.as_deref() {
        out.push_str(&format!("- **{}:** `{}`\n", t("sessions.project"), redact(dir)));
    }
    if let Some(account) = summary.account_label.as_deref() {
        let attribution = if summary.instance.is_some(){ t("sx.launch_profile") } else { t("sx.estimated") };
        out.push_str(&format!("- **{}:** {} ({attribution})\n", t("sessions.profile"), redact(account)));
    }
    if let Some(model) = summary.model.as_deref() {
        out.push_str(&format!("- **{}:** `{}`\n", t("sessions.model"), redact(model)));
    }
    if let Some(started) = summary.started {
        out.push_str(&format!(
            "- **{}:** {}\n", t("sessions.start"),
            started.with_timezone(&Local).format("%H:%M:%S %d/%m/%Y")
        ));
    }
    if let Some(last) = summary.last_activity {
        out.push_str(&format!(
            "- **{}:** {}\n", t("sessions.last"),
            last.with_timezone(&Local).format("%H:%M:%S %d/%m/%Y")
        ));
    }
    if summary.tokens.effective_total() > 0 {
        out.push_str(&format!(
            "- **{}:** {} ({}: {}, {}: {}, {}: {})\n",
            t("sessions.tokens"),
            summary.tokens.effective_total(),
            t("sessions.input"), summary.tokens.input_tokens,
            t("sessions.output"), summary.tokens.output_tokens,
            t("sessions.cache"), summary.tokens.cache_read_tokens
        ));
    }
    if let Some(note) = summary.note.as_deref() {
        out.push_str(&format!("- **{}:** {}\n", t("sessions.note"), redact(note)));
    }

    out.push_str("\n---\n\n");

    for ev in events {
        let ts = ev
            .time
            .map(|t| t.with_timezone(&Local).format("%H:%M:%S").to_string())
            .unwrap_or_else(|| "--:--:--".to_owned());
        let tool_part = ev
            .tool_name
            .as_deref()
            .map(|n| format!(" (`{}`)", redact(n)))
            .unwrap_or_default();
        out.push_str(&format!("### [{ts}] {}{tool_part}\n\n", ev.kind.label()));
        let body = redact(&ev.text);
        if matches!(ev.kind, EventKind::ToolCall | EventKind::ToolResult) {
            out.push_str("```text\n");
            out.push_str(&body);
            if !body.ends_with('\n') {
                out.push('\n');
            }
            out.push_str("```\n\n");
        } else {
            out.push_str(&body);
            out.push_str("\n\n");
        }
    }

    out
}

type TranscriptSnapshot = std::sync::Arc<(Vec<SessionEvent>, bool)>;

#[derive(Default)]
pub struct SummaryCache {
    entries: HashMap<PathBuf, CachedSummary>,
    wsl: Option<std::sync::Weak<()>>,
}

struct CachedSummary {
    seen: bool,
    modified: Option<std::time::SystemTime>,
    bytes: u64,
    parsed: ParsedSession,
    snapshot: Option<TranscriptSnapshot>,
}

impl SummaryCache {
    // Windows keeps metadata only; WSL must serve transcripts without reopening the share.
    fn read(&mut self, path: &Path, now: DateTime<Utc>, parse: fn(&[u8]) -> ParsedSession) -> io::Result<(ParsedSession, u64)> {
        if self.wsl.as_ref().is_some_and(|active| active.strong_count() == 0) {
            return Err(io::ErrorKind::Interrupted.into());
        }
        let meta = path.metadata()?;
        let modified = meta.modified().ok();
        if let Some(entry) = self.entries.get_mut(path) {
            if modified.is_some() && entry.modified == modified && entry.bytes == meta.len() {
                entry.seen = true;
                return Ok((entry.parsed.clone(), entry.bytes));
            }
        }
        let (mut head, tail, bytes) = read_head_and_tail(path)?;
        let sampled = bytes > head.len() as u64;
        if sampled {
            head.push(b'\n');
            head.extend_from_slice(&tail);
        }
        let mut parsed = parse(&head);
        if sampled {
            // Keep combined metadata and token accounting, never state across the gap.
            let recent = parse(&tail);
            parsed.state_seen = recent.state_seen;
            parsed.turn_active = recent.turn_active;
            parsed.activity = if !recent.state_seen && recent.activity == Activity::Inferred {
                Activity::Unknown
            } else {
                recent.activity
            };
            parsed.events = recent.events;
        }
        let recent = modified.is_some_and(|at| now - DateTime::<Utc>::from(at) < chrono::Duration::seconds(IDLE_WINDOW_SECS));
        if parsed.activity != Activity::Completed && (parsed.turn_active || recent) {
            parsed.execution = monitor::Execution::latest(&parsed.events);
        }
        let events = std::mem::take(&mut parsed.events);
        let snapshot = self.wsl.is_some().then(|| std::sync::Arc::new(redacted_events(events, sampled)));
        self.entries.insert(path.to_owned(), CachedSummary { seen: true, modified, bytes, parsed: parsed.clone(), snapshot });
        Ok((parsed, bytes))
    }
}

pub fn scan_all_sessions(
    cache: &mut SummaryCache,
    paths: &SessionScanPaths,
    mut inputs: ScanInputs<'_>,
    now: DateTime<Utc>,
) -> Vec<SessionSummary> {
    let mut all = Vec::new();
    inputs.instance = None;
    let profiles = inputs.profiles;
    let history = inputs.history;
    all.extend(codex::scan_sessions(cache, &paths.codex_home, &inputs, now));
    all.extend(claude::scan_sessions(cache, &paths.claude_config, &inputs, now));
    all.extend(agy::scan_sessions(cache, &paths.gemini_dir, &inputs, now));

    for (home, tool, profile_id) in crate::stats::instances(&paths.vault_root) {
        let Some(instance) = home.file_name().and_then(|s| s.to_str()).
            and_then(|s| uuid::Uuid::parse_str(s).ok()) else {continue;};
        inputs.instance = Some(instance);
        let mut scoped = match tool {
            ProviderId::Codex => codex::scan_sessions(cache, &home, &inputs, now),
            ProviderId::Claude => claude::scan_sessions(cache, &home, &inputs, now),
            ProviderId::Agy => continue,
        };
        for s in &mut scoped {
            s.instance = Some(instance);
            s.profile_id = Some(profile_id);
            s.account_label = profiles.iter().find(|p| p.provider == tool && p.id == profile_id).map(|p| p.name.clone());
        }
        all.append(&mut scoped);
    }
    cache.entries.retain(|_, entry| std::mem::take(&mut entry.seen));
    for s in &mut all {
        if s.instance.is_none() {
            let ref_time = s.started.or(s.last_activity);
            s.profile_id = store::resolve_entry_for_time(s.tool, ref_time, history).map(|entry| entry.profile_id);
            s.account_label = store::resolve_account_for_time(s.tool, ref_time, history, profiles);
        }
        s.tool_present = inputs.processes.is_some_and(|p| p.has_tool(s.tool));
        s.title = redact(&s.title);
        s.model = s.model.as_deref().map(redact);
    }

    monitor::link_agents(&mut all, cache, now);
    sort_sessions(&mut all);
    all
}

fn sort_sessions(all: &mut [SessionSummary]) {
    all.sort_by(|a, b| {
        a.status
            .sort_rank()
            .cmp(&b.status.sort_rank())
            .then_with(|| Reverse(a.last_activity).cmp(&Reverse(b.last_activity)))
            .then_with(|| a.id.cmp(&b.id))
    });
}

pub fn load_session_events(summary: &SessionSummary) -> Result<(Vec<SessionEvent>, bool)> {
    let Some(path) = summary.log_path.as_ref() else {
        let mut fallback = Vec::new();
        if let Some(note) = summary.note.as_deref() {
            fallback.push(SessionEvent {
                time: summary.last_activity,
                kind: EventKind::System,
                text: redact(note),
                tool_name: None,
                meta: Default::default(),
            });
        }
        fallback.push(SessionEvent {
            time: summary.last_activity,
            kind: EventKind::System,
            text: format!(
                "{}: {}\n{}: {}{}", t("sessions.title"),
                redact(&summary.title),
                t("sessions.status"), summary.status.label(),
                summary
                    .project_dir
                    .as_deref()
                    .map(|d| format!("\n{}: {}", t("sessions.project"), redact(d)))
                    .unwrap_or_default()
            ),
            tool_name: None,
            meta: Default::default(),
        });
        return Ok((fallback, false));
    };

    // Never reopen a WSL share on selection, Remote access or export.
    if summary.origin.is_some() {
        return summary.snapshot.as_deref().cloned().context(t("sx.wsl_readonly"));
    }
    let (bytes, _size, truncated) =
        read_tail_bytes(path, DEFAULT_TAIL_BYTES).with_context(|| {
            tr!("sessions.read_log", path = path.display())
        })?;

    let parsed = match summary.tool {
        ProviderId::Codex => codex::parse_bytes(&bytes),
        ProviderId::Claude => claude::parse_bytes(&bytes),
        ProviderId::Agy => agy::parse_transcript_bytes(&bytes),
    };

    Ok(redacted_events(parsed.events, truncated))
}

fn redacted_events(mut events: Vec<SessionEvent>, truncated: bool) -> (Vec<SessionEvent>, bool) {
    for ev in &mut events {
        ev.text = redact(&ev.text);
        if let Some(name) = &mut ev.tool_name {
            *name = redact(name);
        }
    }

    (events, truncated)
}

pub fn filter_sessions<'a>(
    sessions: &'a [SessionSummary],
    query: &str,
    tool: Option<ProviderId>,
    statuses: &[SessionFilter],
    extra_match: impl Fn(&SessionSummary, &str) -> bool,
) -> Vec<&'a SessionSummary> {
    let q = query.trim().to_lowercase();
    sessions
        .iter()
        .filter(|s| {
            if let Some(t) = tool {
                if s.tool != t {
                    return false;
                }
            }
            if !statuses.is_empty() && !statuses.contains(&s.filter_status()) {
                return false;
            }
            if q.is_empty() || extra_match(s, &q) {
                return true;
            }
            let haystacks = [
                Some(s.title.as_str()),
                Some(s.id.as_str()),
                s.project_dir.as_deref(),
                s.account_label.as_deref(),
                s.model.as_deref(),
                Some(s.tool.display_name()),
            ];
            haystacks
                .into_iter()
                .flatten()
                .any(|f| f.to_lowercase().contains(&q))
        })
        .collect()
}

pub fn pick_markdown_export_path(owner_hwnd: isize, default_filename: &str) -> Option<PathBuf> {
    let mut filter: Vec<u16> = format!("Markdown (*.md)\0*.md\0{} (*.*)\0*.*\0\0", t("sessions.all_files"))
        .encode_utf16()
        .collect();
    let mut def_ext: Vec<u16> = "md".encode_utf16().collect();
    def_ext.push(0);
    let mut title: Vec<u16> = t("sessions.save_title").encode_utf16().collect();
    title.push(0);

    let mut file_buf = vec![0u16; 1024];
    let default_w: Vec<u16> = default_filename.encode_utf16().collect();
    let copy_len = default_w.len().min(file_buf.len() - 1);
    file_buf[..copy_len].copy_from_slice(&default_w[..copy_len]);

    let mut ofn: OPENFILENAMEW = unsafe { std::mem::zeroed() };
    ofn.lStructSize = std::mem::size_of::<OPENFILENAMEW>() as u32;
    ofn.hwndOwner = owner_hwnd as HWND;
    ofn.lpstrFilter = filter.as_mut_ptr();
    ofn.lpstrFile = file_buf.as_mut_ptr();
    ofn.nMaxFile = file_buf.len() as u32;
    ofn.lpstrTitle = title.as_ptr();
    ofn.lpstrDefExt = def_ext.as_ptr();
    ofn.Flags = OFN_OVERWRITEPROMPT | OFN_PATHMUSTEXIST | OFN_NOCHANGEDIR;

    let ok = unsafe { GetSaveFileNameW(&mut ofn) };
    if ok == 0 {
        return None;
    }
    let end = file_buf.iter().position(|&c| c == 0).unwrap_or(file_buf.len());
    if end == 0 {
        return None;
    }
    Some(PathBuf::from(String::from_utf16_lossy(&file_buf[..end])))
}

pub(crate) fn parse_rfc3339(value: &str) -> Option<DateTime<Utc>> {
    DateTime::parse_from_rfc3339(value)
        .ok()
        .map(|dt| dt.with_timezone(&Utc))
}

pub(crate) fn json_str(v: &Value) -> Option<String> {
    v.as_str().map(str::trim).filter(|s| !s.is_empty()).map(str::to_owned)
}

pub(crate) fn update_time_bounds(
    started: &mut Option<DateTime<Utc>>,
    last_activity: &mut Option<DateTime<Utc>>,
    ts: Option<DateTime<Utc>>,
) {
    let Some(ts) = ts else {
        return;
    };
    if started.is_none_or(|cur| ts < cur) {
        *started = Some(ts);
    }
    if last_activity.is_none_or(|cur| ts > cur) {
        *last_activity = Some(ts);
    }
}

pub(crate) fn truncate_text(text: &str, max_chars: usize) -> String {
    let single_line = text.lines().next().unwrap_or("").trim();
    let count = single_line.chars().count();
    if count <= max_chars {
        single_line.to_owned()
    } else {
        let mut out: String = single_line.chars().take(max_chars).collect();
        out.push('…');
        out
    }
}

pub(crate) fn read_head_and_tail(path: &Path) -> io::Result<(Vec<u8>, Vec<u8>, u64)> {
    let mut file = open_shared_readonly(path)?;
    let len = file.metadata()?.len();
    if len <= SUMMARY_HEAD_BYTES as u64 + SUMMARY_TAIL_BYTES {
        let mut all = Vec::with_capacity(len as usize);
        file.take(len).read_to_end(&mut all)?;
        return Ok((all, Vec::new(), len));
    }
    let mut head = vec![0u8; SUMMARY_HEAD_BYTES];
    let n = file.read(&mut head)?;
    head.truncate(n);
    if let Some(last_nl) = head.iter().rposition(|&b| b == b'\n') {
        head.truncate(last_nl);
    } else {
        head.clear();
    }

    let (tail, _, truncated) = read_tail_bytes(path, SUMMARY_TAIL_BYTES)?;
    if !truncated {
        return Ok((tail, Vec::new(), len));
    }
    if !head.is_empty() && tail.len() + head.len() + 1 >= len as usize {
        file.seek(SeekFrom::Start(0))?;
        head.clear();
        file.take(len).read_to_end(&mut head)?;
        return Ok((head, Vec::new(), len));
    }
    Ok((head, tail, len))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fsutil::TestDir;



    #[test]
    fn isolated_home_uses_launch_assignment_not_global_history() {
        let temp=TestDir::new();
        let instance=uuid::Uuid::new_v4();
        let profile=uuid::Uuid::new_v4();
        let paths=SessionScanPaths{vault_root:temp.0.clone(),codex_home:temp.0.join("global"),
            claude_config:temp.0.join("claude"),gemini_dir:temp.0.join("agy")};
        let home=temp.0.join("instances").join(instance.to_string());
        for dir in [home.join("sessions"),paths.codex_home.join("sessions")] {
            fs::create_dir_all(&dir).unwrap();
            fs::write(dir.join("rollout-2026-12-14T10-00-00-00000000-0000-7000-8000-000000000001.jsonl"),
                br#"{"type":"session_meta","payload":{"id":"same"}}"#).unwrap();
        }
        fs::write(home.join("aiswitching.json"),serde_json::json!({"provider":"codex","profile_id":profile}).to_string()).unwrap();
        let scanned=scan_all_sessions(&mut Default::default(),&paths,Default::default(),Utc::now());
        assert_eq!(scanned.len(),2);
        let scoped = scanned.iter().find(|s|s.instance==Some(instance)).unwrap();
        assert_eq!(scoped.profile_id,Some(profile));
        assert_ne!(scanned[0].key(),scanned[1].key());
        assert_eq!(scanned[0].id,scanned[1].id);
    }

    #[test]
    fn active_signals_are_explicit_and_completion_clears_requests() {
        let request = br#"{"type":"event_msg","payload":{"type":"exec_approval_request"}}"#;
        assert_eq!(codex::parse_bytes(request).activity, Activity::Approval);
        let end = br#"{"type":"event_msg","payload":{"type":"task_complete"}}"#;
        let log = [request.as_slice(), end.as_slice()].join(&b'\n');
        assert_eq!(codex::parse_bytes(&log).activity, Activity::Completed);
        let question = br#"{"type":"assistant","message":{"content":[{"type":"tool_use","name":"AskUserQuestion"}]}}"#;
        assert_eq!(claude::parse_bytes(question).activity, Activity::Input);
        let transcript = br#"{"source":"MODEL","type":"ERROR_MESSAGE","status":"ERROR"}"#;
        assert_eq!(agy::parse_transcript_bytes(transcript).activity, Activity::Error);
        for id in ["", "-h", "../test", "x & echo hi", "abc\ndef", "echo.exe"] {
            assert!(resume_command(ProviderId::Codex, id).is_none());
        }
    }

    #[test]
    fn execution_monitor_follows_parallel_tools_and_links_only_same_instance_agents() {
        let dir = TestDir::new();
        let now = Utc::now();
        let mut cache = SummaryCache::default();
        let log = dir.0.join("rollout-worker.jsonl");
        fs::write(dir.0.join("rollout-parent.jsonl"),
            r#"{"type":"session_meta","payload":{"id":"parent"}}"#).unwrap();
        let call = |id: &str, cmd: &str| serde_json::json!({
            "timestamp": now, "type":"response_item", "payload":{
                "type":"function_call","call_id":id,"name":"exec_command",
                "arguments":serde_json::json!({"cmd":cmd}).to_string()
            }
        });
        let meta = r#"{"type":"session_meta","payload":{"id":"worker","source":{"subagent":{"thread_spawn":{"parent_thread_id":"parent","agent_nickname":"Ada"}}}}}"#;
        let lines = format!("{meta}\n{}\n{}\n", call("a","cargo test"), call("b","cargo check"));
        fs::write(&log, &lines).unwrap();
        let mut all = codex::scan_sessions(&mut cache, &dir.0, &Default::default(), now);
        let mut other = all.iter().find(|s| s.id == "parent").unwrap().clone();
        other.instance = Some(uuid::Uuid::new_v4());
        all.push(other);
        monitor::link_agents(&mut all, &cache, now);
        assert!(all.last().unwrap().agents.is_empty());
        let agent = &all.iter().find(|s| s.id == "parent").unwrap().agents[0];
        assert_eq!(agent.scoped_id, "worker");
        assert!(agent.label.contains("Ada") && agent.label.contains("cargo test") && agent.label.contains("cargo check"));
        let worker = all.iter().find(|s| s.id == "worker").unwrap();
        assert!(worker.execution_label(true, now).is_none());
        assert!(!serde_json::to_string(worker).unwrap().contains("cargo test"));
        fs::write(&log, lines + r#"{"type":"response_item","payload":{"type":"function_call_output","call_id":"b","output":"ok"}}"#).unwrap();
        let refreshed = codex::scan_sessions(&mut cache, &dir.0, &Default::default(), now);
        let worker = refreshed.iter().find(|s| s.id == "worker").unwrap();
        let label = worker.execution_label(false, now + chrono::Duration::seconds(5)).unwrap();
        assert!(label.contains("0:05") && label.contains("cargo test") && !label.contains("cargo check"), "{label}");
    }

    #[test]
    fn summary_cache_skips_unchanged_logs_and_does_not_retain_chat_events() {
        let dir = TestDir::new();
        let log = dir.0.join("summary.jsonl");
        let mut cache = SummaryCache::default();
        fs::write(&log, br#"{"type":"event_msg","payload":{"type":"task_complete"}}"#).unwrap();
        let (summary, _) = cache.read(&log, Utc::now(), codex::parse_bytes).unwrap();
        assert!(summary.events.is_empty());
        assert_eq!(summary.activity, Activity::Completed);
        cache.read(&log, Utc::now(), |_| panic!("unchanged log parsed twice")).unwrap();
        fs::write(&log, br#"{"type":"event_msg","payload":{"type":"error"}}"#).unwrap();
        assert_eq!(cache.read(&log, Utc::now(), codex::parse_bytes).unwrap().0.activity, Activity::Error);
    }

    #[test]
    fn redacts_secrets_tokens_bearer_sk_and_jwts() {
        let jwt = "eyJhbGciOiJSUzI1NiJ9.eyJzdWIiOiIxMjM0NSIsImVtYWlsIjoiZGV2QGV4YW1wbGUuY29tIn0.sigXYZ123";
        let sample = format!(
            "Authorization: Bearer secret_bearer_9988\nAuthorization: Basic dXNlcjpzZWNyZXRwYXNz\nsk-ant-api03-abcdef1234567890\nsk-proj-1234567890abcdef\nsk-1234567890ab\njwt={jwt}\n{{\"api_key\":\"my_secret_key\",\"csrfToken\":\"csrf-xyz-123456\",\"access_token\":\"at_secret_99\"}}\nghp_1234567890abcdefghij\nAIzaSyDummyGoogleKey123456"
        );
        let cleaned = redact(&sample);
        assert!(!cleaned.contains("secret_bearer_9988"), "{cleaned}");
        assert!(!cleaned.contains("dXNlcjpzZWNyZXRwYXNz"), "{cleaned}");
        assert!(!cleaned.contains("sk-ant-api03-abcdef1234567890"), "{cleaned}");
        assert!(!cleaned.contains("sk-proj-1234567890abcdef"), "{cleaned}");
        assert!(!cleaned.contains("sk-1234567890ab"), "{cleaned}");
        assert!(!cleaned.contains("eyJhbGciOiJSUzI1NiJ9"), "{cleaned}");
        assert!(!cleaned.contains("my_secret_key"), "{cleaned}");
        assert!(!cleaned.contains("csrf-xyz-123456"), "{cleaned}");
        assert!(!cleaned.contains("at_secret_99"), "{cleaned}");
        assert!(!cleaned.contains("ghp_1234567890abcdefghij"), "{cleaned}");
        assert!(!cleaned.contains("AIzaSyDummyGoogleKey123456"), "{cleaned}");
        assert!(cleaned.contains("[JWT_MASKED]"), "{cleaned}");
        assert!(cleaned.contains("[MASKED]"), "{cleaned}");

        let normal = "Successfully ran `cargo test` in C:\\Projects\\demo-app.";
        assert_eq!(redact(normal), normal);
    }

    #[test]
    fn reads_tail_of_large_file_without_partial_leading_line() {
        let dir = TestDir::new();
        let path = dir.0.join("large.jsonl");
        let mut content = String::new();
        for i in 0..200 {
            content.push_str(&format!(
                "{{\"step_index\":{i},\"source\":\"MODEL\",\"type\":\"PLANNER_RESPONSE\",\"status\":\"DONE\",\"created_at\":\"2026-12-14T10:00:{:02}.000Z\",\"content\":\"Line number {i} payload padding text\"}}\n",
                i % 60
            ));
        }
        std::fs::write(&path, content.as_bytes()).unwrap();

        let (tail, size, truncated) = read_tail_bytes(&path, 1500).unwrap();
        assert_eq!(size, content.len() as u64);
        assert!(truncated);
        let tail_str = std::str::from_utf8(&tail).unwrap();
        assert!(tail_str.starts_with('{'), "tail must start on clean JSON line: {tail_str}");
        let parsed = agy::parse_transcript_bytes(&tail);
        assert!(!parsed.events.is_empty());
        assert!(parsed.events.last().unwrap().text.contains("Line number 199"));
    }

    #[test]
    fn status_matrix() {
        use Liveness::*;
        use SessionStatus::*;
        let now = Utc::now();
        for (live, active, expected) in [
            (Alive, true, [Running; 6]),
            (Alive, false, [Idle; 6]),
            (Dead, true, [Finished; 6]),
            (Dead, false, [Finished; 6]),
            (Unknown, true, [Running, Running, Uncertain, Uncertain, Finished, Finished]),
            (Unknown, false, [Idle, Idle, Idle, Idle, Finished, Finished]),
        ] {
            for (age, status) in [Some(0), Some(120), Some(121), Some(1800), Some(1801), None].into_iter().zip(expected) {
                let time = age.map(|s| now - chrono::Duration::seconds(s));
                assert_eq!(determine_status(active, live, time, now), status, "{live:?} {active} {age:?}");
            }
        }
    }

    fn make_summary(id: &str, status: SessionStatus, last: DateTime<Utc>) -> SessionSummary {
        SessionSummary {
            origin: None, snapshot: None,
            pid: None,
            tool: ProviderId::Codex,
            id: id.into(),
            project_dir: Some("C:\\Projects\\demo".into()),
            started: Some(DateTime::from_timestamp(1_700_000_000, 0).unwrap() - chrono::Duration::minutes(20)),
            last_activity: Some(last),
            log_mtime: Some(last),
            liveness: Liveness::Alive,
            tool_present: false,
            status,
            agents: Vec::new(),
            execution: None,
            activity: Activity::default(),
            instance: None,
            profile_id: None,
            account_label: None,
            title: format!("Task {id}"),
            model: None,
            log_path: None,
            file_size: 100,
            tokens: TokenUsage::default(),
            partial_only: false,
            note: None,
        }
    }

    #[test]
    fn switch_counts_include_idle_but_exclude_instances_and_other_tools() {
        use SessionStatus::*;
        let mut rows = [Running, Uncertain, Idle, Finished, Running, Idle]
            .map(|status| make_summary("fixture", status, Utc::now()));
        rows[4].instance = Some(uuid::Uuid::new_v4());
        rows[5].tool = ProviderId::Claude;
        assert_eq!(SessionCounts::open_for_switch(&rows, ProviderId::Codex), 3);
        let request = crate::SwitchRequest {
            provider: ProviderId::Codex, profile_id: uuid::Uuid::new_v4(), profile_name: String::new(),
            processes: vec![], sessions: vec![rows[0].clone()], scan_failed: false,
        };
        assert!(request.blocks_automatic());
        assert!(crate::SwitchRequest { sessions: vec![], scan_failed: true, ..request }.blocks_automatic());
    }

    #[test]
    fn exclusive_tabs_and_external_guard() {
        use SessionStatus::*;
        use SessionTab::*;
        let mut rows = Vec::new();
        for status in [Running, Uncertain, Idle, Finished] {
            for activity in [Activity::Inferred, Activity::Input, Activity::Approval, Activity::Error] {
                let mut s = make_summary("s", status, Utc::now());
                s.activity = activity;
                assert!(s.in_tab(All));
                assert_eq!([Working, Waiting, Open, Done].into_iter().filter(|&t| s.in_tab(t)).count(), 1);
                assert!(s.external());
                s.liveness = Liveness::Unknown;
                assert_eq!(s.external(), matches!(status, Running | Uncertain));
                s.tool_present = true;
                assert_eq!(s.external(), status != Finished);
                rows.push(s);
            }
        }
        let counts = SessionCounts::of(&rows);
        assert_eq!((counts.working, counts.waiting, counts.open, counts.done, counts.all), (4, 6, 2, 4, 16));
    }

    #[test]
    fn one_process_does_not_own_other_threads() {
        let dir = TestDir::new();
        let paths = SessionScanPaths {
            vault_root: dir.0.clone(), codex_home: dir.0.join("global"),
            claude_config: dir.0.join("claude"), gemini_dir: dir.0.join("agy"),
        };
        fs::create_dir(&paths.codex_home).unwrap();
        fs::write(paths.codex_home.join("rollout-demo.jsonl"),
            include_bytes!("../../tests/fixtures/sessions/codex/turn.jsonl")).unwrap();
        fs::write(paths.codex_home.join("rollout-other.jsonl"),
            r#"{"type":"session_meta","payload":{"id":"other"}}"#).unwrap();
        let mut snapshot = process::ProcessSnapshot::default();
        snapshot.processes.push(process::RunningProcess {
            tool: ProviderId::Codex, name: "codex.exe".into(), pid: 1,
            creation_filetime: Some(1), session_candidate: true, kind: process::Kind::Unverified("ui.unverified"), checked:false, path:None,
        });
        let now = Utc::now() + chrono::Duration::minutes(3);
        let inputs = ScanInputs { processes: Some(&snapshot), ..Default::default() };
        let rows = scan_all_sessions(&mut Default::default(), &paths, inputs, now);
        assert_eq!(rows.len(), 2);
        assert!(rows.iter().all(|s| s.liveness == Liveness::Unknown && s.external()));
        assert_eq!(rows[0].status, SessionStatus::Uncertain);
        assert_eq!(rows[1].status, SessionStatus::Idle);
        assert!(!rows[0].can_override_external() && rows[1].can_override_external());
    }

    #[test]
    fn missing_session_markers_after_two_minutes() {
        use Liveness::*;
        let dir = TestDir::new();
        let home = &dir.0;
        let log = home.join("rollout-demo.jsonl");
        fs::write(&log, include_bytes!("../../tests/fixtures/sessions/codex/turn.jsonl")).unwrap();
        let at = file_mtime_utc(&log).unwrap();
        let codex = |age, inputs: &ScanInputs<'_>| {
            codex::scan_sessions(&mut Default::default(), home, inputs, at + chrono::Duration::seconds(age)).remove(0)
        };
        let inputs = ScanInputs::default();
        assert_eq!(codex(121, &inputs).liveness, Unknown);
        fs::create_dir(home.join("thread-writer-locks")).unwrap();
        assert_eq!(codex(120, &inputs).liveness, Unknown);
        let closed = codex(121, &inputs);
        assert_eq!((closed.liveness, closed.activity), (Dead, Activity::Interrupted));
        let remote = ScanInputs { running: [(ProviderId::Codex, None, "demo".into())].into(), ..Default::default() };
        assert_eq!(codex(121, &remote).liveness, Alive);

        fs::create_dir_all(home.join("projects/demo")).unwrap();
        let log = home.join("projects/demo/s.jsonl");
        let claude = |age| {
            let now = file_mtime_utc(&log).unwrap() + chrono::Duration::seconds(age);
            claude::scan_sessions(&mut Default::default(), home, &inputs, now)[0].liveness
        };
        fs::write(&log, r#"{"type":"assistant","message":{"stop_reason":"end_turn"}}"#).unwrap();
        assert_eq!(claude(121), Unknown);
        fs::create_dir(home.join("sessions")).unwrap();
        assert_eq!(claude(120), Unknown);
        assert_eq!(claude(121), Dead);
        fs::write(&log, r#"{"type":"user","message":{"content":"hello"}}"#).unwrap();
        assert_eq!(claude(121), Unknown);
    }

    #[test]
    fn cold_cache_skips_old_inactive_execution() {
        let dir = TestDir::new();
        let log = dir.0.join("rollout-demo.jsonl");
        fs::write(&log, r#"{"type":"response_item","payload":{"type":"function_call","call_id":"a","name":"exec_command"}}
{"type":"event_msg","payload":{"type":"turn_aborted"}}"#).unwrap();
        let at = file_mtime_utc(&log).unwrap();
        let read = |age| SummaryCache::default().read(&log, at + chrono::Duration::seconds(age), codex::parse_bytes).unwrap().0;
        assert!(read(1799).execution.is_some());
        assert!(read(1800).execution.is_none());
    }

    #[test]
    fn lock_exit_interrupts_without_completion() {
        let dir = TestDir::new();
        let log = dir.0.join("rollout-demo.jsonl");
        fs::write(&log, include_bytes!("../../tests/fixtures/sessions/codex/turn.jsonl")).unwrap();
        let locks = dir.0.join("thread-writer-locks");
        fs::create_dir(&locks).unwrap();
        let lock = File::create(locks.join("demo.lock")).unwrap();
        let now = Utc::now();
        let mut monitor = SessionMonitor::default();
        let scan = |cache: &mut SummaryCache| codex::scan_sessions(cache, &dir.0, &Default::default(), now);
        let rows = scan(&mut monitor.cache);
        assert_eq!((rows[0].liveness, rows[0].status), (Liveness::Alive, SessionStatus::Running));
        monitor.update(&rows, now);
        drop(lock);
        let rows = scan(&mut monitor.cache);
        assert_eq!((rows[0].liveness, rows[0].status, rows[0].activity),
            (Liveness::Dead, SessionStatus::Finished, Activity::Interrupted));
        assert!(monitor.update(&rows, now).is_empty());
        fs::write(&log, r#"{"type":"event_msg","payload":{"type":"turn_aborted"}}"#).unwrap();
        assert_ne!(scan(&mut monitor.cache)[0].activity, Activity::Interrupted);
    }

    #[test]
    fn late_requests_alert_once() {
        let now = Utc::now();
        let old = now - chrono::Duration::hours(2);
        for activity in [Activity::Input, Activity::Approval] {
            let mut monitor = SessionMonitor::default();
            let mut row = make_summary("late", SessionStatus::Finished, old);
            (row.status, row.activity) = resolve_state(true, activity, Liveness::Unknown, Some(old), now);
            assert_eq!(row.tab(), SessionTab::Done);
            monitor.update(std::slice::from_ref(&row), now);
            (row.status, row.activity) = resolve_state(true, activity, Liveness::Alive, Some(old), now);
            assert_eq!(row.tab(), SessionTab::Waiting);
            let rows = [row];
            assert!(matches!(monitor.update(&rows, now).as_slice(), [SessionAlert::Attention { .. }]));
            assert!(monitor.update(&rows, now).is_empty());
        }
    }

    #[test]
    fn quiet_periods_skip_cached_tools() {
        let dir = TestDir::new();
        let log = dir.0.join("rollout-demo.jsonl");
        let now = Utc::now();
        let old = now - chrono::Duration::hours(2);
        fs::write(&log, r#"{"type":"session_meta","payload":{"id":"demo"}}
{"type":"response_item","payload":{"type":"function_call","call_id":"a","name":"exec_command"}}"#).unwrap();
        File::options().write(true).open(&log).unwrap().set_modified(old.into()).unwrap();
        let mut monitor = SessionMonitor::default();
        let scan = |cache: &mut SummaryCache| codex::scan_sessions(cache, &dir.0, &Default::default(), now);
        let rows = scan(&mut monitor.cache);
        assert_eq!(rows[0].status, SessionStatus::Finished);
        monitor.update(&rows, now);
        fs::create_dir(dir.0.join("thread-writer-locks")).unwrap();
        let _lock = File::create(dir.0.join("thread-writer-locks/demo.lock")).unwrap();
        let mut rows = scan(&mut monitor.cache);
        assert_eq!(rows[0].status, SessionStatus::Running);
        assert!(rows[0].execution_label(false, now).is_some());
        assert!(monitor.update(&rows, now).is_empty());
        rows[0].execution = None;
        rows[0].activity = Activity::Inferred;
        for start in [now, now + chrono::Duration::hours(1)] {
            rows[0].log_mtime = Some(start);
            assert!(monitor.update(&rows, start).is_empty());
            let later = start + chrono::Duration::minutes(10);
            assert!(matches!(monitor.update(&rows, later).as_slice(), [SessionAlert::Stalled { .. }]));
            assert!(monitor.update(&rows, later).is_empty());
            rows[0].liveness = Liveness::Unknown;
            rows[0].status = SessionStatus::Uncertain;
            assert!(monitor.update(&rows, later).is_empty());
            rows[0].liveness = Liveness::Alive;
            rows[0].status = SessionStatus::Running;
            assert!(monitor.update(&rows, later).is_empty());
        }
    }

    #[test]
    fn tail_never_inherits_head_state() {
        let dir = TestDir::new();
        let path = dir.0.join("large.jsonl");
        let head = r#"{"type":"event_msg","payload":{"type":"exec_approval_request"}}"#;
        let mut cache = SummaryCache::default();
        for (kind, size, expected) in [
            ("task_complete", 300_000, Activity::Completed),
            ("token_count", 300_000, Activity::Unknown),
            ("task_complete", MAX_TAIL_BYTES as usize + 1, Activity::Unknown),
        ] {
            let tail = serde_json::json!({"type":"event_msg","payload":{"type":kind,"padding":"x".repeat(size)}});
            fs::write(&path, format!("{head}\n{}\n{tail}\n", " ".repeat(350_000))).unwrap();
            let parsed = cache.read(&path, Utc::now(), codex::parse_bytes).unwrap().0;
            assert_eq!(parsed.activity, expected);
            assert!(!parsed.turn_active && parsed.execution.is_none());
        }
    }

    #[test]
    fn isolated_registry_uses_process_scan() {
        let dir = TestDir::new();
        let paths = SessionScanPaths {
            vault_root: dir.0.clone(), codex_home: dir.0.join("global"),
            claude_config: dir.0.join("claude"), gemini_dir: dir.0.join("agy"),
        };
        let instance = uuid::Uuid::new_v4();
        let home = dir.0.join("instances").join(instance.to_string());
        fs::create_dir_all(home.join("projects/demo")).unwrap();
        fs::create_dir(home.join("sessions")).unwrap();
        fs::write(home.join("aiswitching.json"), serde_json::json!({"provider":"claude","profile_id":uuid::Uuid::new_v4()}).to_string()).unwrap();
        fs::write(home.join("sessions/7.json"), r#"{"pid":7,"sessionId":"s","procStart":"123","status":"busy"}"#).unwrap();
        fs::write(home.join("projects/demo/s.jsonl"), r#"{"type":"assistant","message":{"stop_reason":"end_turn"}}"#).unwrap();
        let mut snapshot = process::ProcessSnapshot::default();
        snapshot.claude_pids.insert(7, Some(123));
        let inputs = ScanInputs { processes: Some(&snapshot), ..Default::default() };
        let rows = scan_all_sessions(&mut Default::default(), &paths, inputs, Utc::now() + chrono::Duration::hours(1));
        assert_eq!(rows.len(), 1);
        assert_eq!((rows[0].instance, rows[0].status, rows[0].pid), (Some(instance), SessionStatus::Running, Some(7)));
    }

    #[test]
    fn scoped_lock_and_runner_match_exactly() {
        let dir = TestDir::new();
        let instance = uuid::Uuid::new_v4();
        let paths = SessionScanPaths {
            vault_root: dir.0.clone(), codex_home: dir.0.join("global"),
            claude_config: dir.0.join("claude"), gemini_dir: dir.0.join("agy"),
        };
        let home = dir.0.join("instances").join(instance.to_string());
        for root in [&home, &paths.codex_home] {
            fs::create_dir_all(root.join("sessions")).unwrap();
            fs::write(root.join("sessions/rollout-demo.jsonl"), include_bytes!("../../tests/fixtures/sessions/codex/turn.jsonl")).unwrap();
        }
        fs::write(home.join("aiswitching.json"), serde_json::json!({"provider":"codex","profile_id":uuid::Uuid::new_v4()}).to_string()).unwrap();
        fs::create_dir(home.join("thread-writer-locks")).unwrap();
        let lock = File::create(home.join("thread-writer-locks/demo.lock")).unwrap();
        let empty = process::ProcessSnapshot::default();
        let scan = |running| scan_all_sessions(&mut Default::default(), &paths, ScanInputs {
            processes: Some(&empty), running, ..Default::default()
        }, Utc::now() + chrono::Duration::hours(1));
        let rows = scan(Default::default());
        assert_eq!(rows.len(), 2);
        assert_eq!((rows[0].instance, rows[0].status), (Some(instance), SessionStatus::Running));
        assert_eq!(rows[1].liveness, Liveness::Dead);
        drop(lock);
        let rows = scan([(ProviderId::Codex, Some(instance), "demo".into()),
            (ProviderId::Claude, None, "demo".into())].into());
        assert_eq!((rows[0].instance, rows[0].liveness), (Some(instance), Liveness::Alive));
        assert_eq!(rows[1].status, SessionStatus::Finished);
    }

    #[test]
    fn waiting_only_matches_open_sessions_needing_input_or_approval() {
        use SessionStatus::*;
        for (status, activity, expected) in [
            (Running, Activity::Tool, SessionFilter::Running),
            (Running, Activity::Approval, SessionFilter::Waiting),
            (Idle, Activity::Input, SessionFilter::Waiting),
            (Idle, Activity::Completed, SessionFilter::Completed),
            (Idle, Activity::Inferred, SessionFilter::Idle),
            (Finished, Activity::Error, SessionFilter::Error),
            (Finished, Activity::Input, SessionFilter::Finished),
            (Finished, Activity::Completed, SessionFilter::Finished),
        ] {
            let mut row = make_summary("s", status, Utc::now());
            row.activity = activity;
            assert_eq!(row.filter_status(), expected);
            let rows = [row];
            let waiting = filter_sessions(&rows, "", None, &[SessionFilter::Waiting], |_, _| false);
            assert_eq!(!waiting.is_empty(), expected == SessionFilter::Waiting);
            let selected = [SessionFilter::Waiting, SessionFilter::Error];
            let matches = filter_sessions(&rows, "", None, &selected, |_, _| false);
            assert_eq!(!matches.is_empty(), selected.contains(&expected));
            assert_eq!(filter_sessions(&rows, "", None, &[], |_, _| false).len(), 1);
        }
    }

    #[test]
    fn monitors_session_finished_and_stalled_alerts() {
        let t0 = DateTime::from_timestamp(1_700_000_000, 0).unwrap();
        let mut monitor = SessionMonitor::default();
        // Initial baseline emits no alerts
        assert!(monitor
            .update(&[make_summary("s1", SessionStatus::Running, t0)], t0)
            .is_empty());

        // 5 minutes later, still Running -> not stalled yet
        let t1 = t0 + chrono::Duration::minutes(5);
        assert!(monitor
            .update(&[make_summary("s1", SessionStatus::Running, t0)], t1)
            .is_empty());

        // 11 minutes later with unchanged log -> Stalled alert once
        let t2 = t0 + chrono::Duration::minutes(11);
        let current = [make_summary("s1", SessionStatus::Running, t0)];
        let alerts = monitor.update(&current, t2);
        assert_eq!(alerts.len(), 1);
        assert!(matches!(alerts[0], SessionAlert::Stalled { stale_minutes: 11, .. }));

        // Repeated poll with same unchanged timestamp does not spam
        assert!(monitor
            .update(&[make_summary("s1", SessionStatus::Running, t0)], t2 + chrono::Duration::seconds(3))
            .is_empty());

        // Transition Running -> Finished emits Finished alert
        let finished = [make_summary("s1", SessionStatus::Finished, t2)];
        let alerts_done = monitor.update(&finished, t2 + chrono::Duration::seconds(6));
        assert_eq!(alerts_done.len(), 1);
        assert!(matches!(alerts_done[0], SessionAlert::Finished { .. }));
        let mut waiting = make_summary("s1", SessionStatus::Running, t2);
        waiting.activity = Activity::Approval;
        let current = [waiting];
        let alerts = monitor.update(&current, t2);
        assert!(matches!(alerts.as_slice(), [SessionAlert::Attention { .. }]));
        assert!(monitor.update(&current, t2).is_empty());
        let (_, text, warn) = format_session_alert(&alerts[0], true);
        assert!(warn && !text.contains("Task s1"));
        let p = AlertPreferences { quiet_start: 22, quiet_end: 6, background_only: true, ..Default::default() };
        assert!(!p.allows(&alerts[0], false, 23));
        assert!(!p.allows(&alerts[0], false, 5));
        assert!(p.allows(&alerts[0], false, 6));
        assert!(!p.allows(&alerts[0], true, 12));
        let mut error = make_summary("s1", SessionStatus::Finished, t2);
        error.activity = Activity::Error;
        assert!(matches!(monitor.update(&[error], t2).as_slice(), [SessionAlert::Attention { .. }]));
        let mut done = make_summary("s1", SessionStatus::Idle, t2);
        done.activity = Activity::Completed;
        assert!(matches!(monitor.update(&[done], t2).as_slice(), [SessionAlert::Finished { .. }]));

    }

    #[test]
    fn exports_redacted_markdown_and_computes_stats_and_resume_cmd() {
        assert_eq!(
            resume_command(ProviderId::Codex, "abc-123").as_deref(),
            Some("codex resume abc-123")
        );
        assert_eq!(
            resume_command(ProviderId::Claude, "def-456").as_deref(),
            Some("claude --resume def-456")
        );
        assert_eq!(resume_command(ProviderId::Agy, "ghi-789"), None);

        let now = DateTime::from_timestamp(1_700_000_000, 0).unwrap();
        let s1 = SessionSummary {
            origin: None, snapshot: None,
            log_mtime: None, liveness: Liveness::Unknown, tool_present: false,
            pid: None,
            tool: ProviderId::Codex,
            id: "s-1".into(),
            project_dir: Some("C:\\Projects\\app".into()),
            started: Some(now),
            last_activity: Some(now),
            status: SessionStatus::Running,
            agents: Vec::new(),
            execution: None,
            activity: Activity::default(),
            instance: None,
            profile_id: None,
            account_label: Some("Demo profile".into()),
            title: "Check key sk-1234567890abcdef".into(),
            model: Some("gpt-6.2".into()),
            log_path: None,
            file_size: 512,
            tokens: TokenUsage {
                input_tokens: 1000,
                output_tokens: 200,
                cache_read_tokens: 500,
                cache_write_tokens: 0,
                total_tokens: 1200,
            },
            partial_only: false,
            note: None,
        };
        let s2 = SessionSummary {
            origin: None, snapshot: None,
            log_mtime: None, liveness: Liveness::Unknown, tool_present: false,
            pid: None,
            tool: ProviderId::Claude,
            id: "s-2".into(),
            project_dir: Some("C:\\Projects\\app2".into()),
            started: Some(now),
            last_activity: Some(now),
            status: SessionStatus::Finished,
            agents: Vec::new(),
            execution: None,
            activity: Activity::default(),
            instance: None,
            profile_id: None,
            account_label: None,
            title: "Normal task".into(),
            model: None,
            log_path: None,
            file_size: 128,
            tokens: TokenUsage {
                input_tokens: 300,
                output_tokens: 100,
                cache_read_tokens: 0,
                cache_write_tokens: 0,
                total_tokens: 400,
            },
            partial_only: false,
            note: None,
        };

        let stats = compute_stats(&[s1.clone(), s2]);
        assert_eq!(stats.counts.all, 2);
        assert_eq!(stats.counts.working, 1);
        assert_eq!(stats.counts.done, 1);
        assert_eq!(stats.total_tokens.effective_total(), 1600);
        assert_eq!(stats.tokens_by_tool[&ProviderId::Codex].effective_total(), 1200);
        assert_eq!(stats.tokens_by_account["Demo profile"].effective_total(), 1200);
        assert_eq!(stats.tokens_by_account[t("sessions.unassigned")].effective_total(), 400);

        let events = vec![
            SessionEvent {
                time: Some(now),
                kind: EventKind::User,
                text: "Use Bearer super_secret_token_999".into(),
                tool_name: None,
                meta: Default::default(),
            },
            SessionEvent {
                time: Some(now),
                kind: EventKind::ToolCall,
                text: r#"{"api_key":"secret-abc"}"#.into(),
                tool_name: Some("curl".into()),
                meta: Default::default(),
            },
        ];
        let md = export_session_markdown(&s1, &events);
        assert!(!md.contains("sk-1234567890abcdef"), "{md}");
        assert!(!md.contains("super_secret_token_999"), "{md}");
        assert!(!md.contains("secret-abc"), "{md}");
        assert!(md.contains("Bearer [MASKED]"), "{md}");
        assert!(md.contains("`curl`"), "{md}");
    }
}
