use crate::{providers::ProviderId, sessions, settings::RemoteSettings};
use std::path::{Path, PathBuf};

use serde_json::{Value, json};
mod native;
mod approvals;
mod transport;
use native::Invocation;

pub(super) fn validate_id(id: &str) -> Result<(), &'static str> {
    // All three providers use the existing shared session ID character rules.
    if sessions::resume_command(ProviderId::Claude, id).is_none() || id != id.trim() {
        return Err("invalid session id");
    }
    Ok(())
}

pub fn validate_cwd(path: &Path, allowed_roots: &[String]) -> std::io::Result<PathBuf> {
    let path = path.canonicalize()?;
    if !path.is_dir() { return Err(std::io::Error::new(std::io::ErrorKind::InvalidInput, "not a directory")); }
    if !allowed_roots.is_empty() && !allowed_roots.iter().any(|root| {
        Path::new(root).canonicalize().is_ok_and(|root| path.starts_with(root))
    }) {
        return Err(std::io::Error::new(std::io::ErrorKind::PermissionDenied, "directory outside allowed roots"));
    }
    Ok(path)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn builds_new_and_resume_arguments_without_shell_interpolation() {
        let mut settings = RemoteSettings::default();
        for tool in [ProviderId::Claude, ProviderId::Codex, ProviderId::Agy] {
            for id in [None, Some("abc-123")] {
                let cmd = Invocation::new(tool, id, "hello & echo x", &settings, &Value::Null).unwrap();
                assert!(!cmd.args.iter().any(|arg| arg.contains("hello")));
                assert_eq!(cmd.text, "hello & echo x");
                assert_eq!(cmd.resume.as_deref(), id);
            }
            assert!(Invocation::new(tool, Some("-bad"), "x", &settings, &Value::Null).is_err());
            assert!(Invocation::new(tool, None, "x\0y", &settings, &Value::Null).is_err());
        }
        settings.claude_permission_mode = "default".into();
        assert!(!Invocation::new(ProviderId::Claude, None, "x", &settings, &Value::Null).unwrap().args.contains(&"--permission-mode".into()));
        settings.codex_sandbox = "bad".into();
        assert!(Invocation::new(ProviderId::Codex, None, "x", &settings, &Value::Null).is_err());
    }

    #[test]
    fn validates_canonical_directory_and_roots() {
        let dir = crate::fsutil::TestDir::new();
        let path = dir.0.as_path();
        assert!(validate_cwd(path, &[]).is_ok());
        assert!(validate_cwd(path, &[path.to_string_lossy().into_owned()]).is_ok());
        assert!(validate_cwd(path, &[path.join("nonexistent").to_string_lossy().into_owned()]).is_err());
    }
}
use std::{collections::{HashMap, HashSet, VecDeque}, io::{Read, Write}, os::windows::{io::{AsRawHandle, FromRawHandle, OwnedHandle, RawHandle}, process::CommandExt}, process::{Command, Stdio}, sync::{Arc, Mutex, RwLock, atomic::{AtomicUsize, AtomicU64}}, thread, time::{Duration, Instant}};
use serde::Serialize;
use uuid::Uuid;

const BUFFER_SIZE: usize = 1024 * 1024;
const OUTPUT_SIZE: usize = 64 * 1024;
const MAX_RUNNING: usize = 4;
const MAX_QUEUED: usize = 5;

// The Job Object APIs are declared here to keep the existing windows-sys feature set unchanged.
#[repr(C)]
#[derive(Default)]
struct BasicLimits { process_time: i64, job_time: i64, flags: u32, min_working: usize, max_working: usize, active_processes: u32, affinity: usize, priority: u32, scheduling: u32 }
#[repr(C)]
#[derive(Default)]
struct IoCounters { read_ops: u64, write_ops: u64, other_ops: u64, read_bytes: u64, write_bytes: u64, other_bytes: u64 }
#[repr(C)]
#[derive(Default)]
struct ExtendedLimits { basic: BasicLimits, io: IoCounters, process_memory: usize, job_memory: usize, peak_process: usize, peak_job: usize }
#[link(name = "kernel32")]
unsafe extern "system" {
    fn CreateJobObjectW(attributes: *const std::ffi::c_void, name: *const u16) -> *mut std::ffi::c_void;
    fn SetInformationJobObject(job: *mut std::ffi::c_void, class: i32, info: *const std::ffi::c_void, size: u32) -> i32;
    fn AssignProcessToJobObject(job: *mut std::ffi::c_void, process: *mut std::ffi::c_void) -> i32;
    fn TerminateJobObject(job: *mut std::ffi::c_void, code: u32) -> i32;
}
pub(crate) struct Job(OwnedHandle);
impl Job {
    pub(crate) fn new() -> std::io::Result<Self> {
        let handle = unsafe { CreateJobObjectW(std::ptr::null(), std::ptr::null()) };
        if handle.is_null() { return Err(std::io::Error::last_os_error()); }
        let job = Self(unsafe { OwnedHandle::from_raw_handle(handle) });
        let mut limits = ExtendedLimits::default();
        limits.basic.flags = 0x2000;
        if unsafe { SetInformationJobObject(handle, 9, &limits as *const _ as _, std::mem::size_of_val(&limits) as u32) } == 0 { return Err(std::io::Error::last_os_error()); }
        Ok(job)
    }
    pub(crate) fn assign(&self, child: RawHandle) -> std::io::Result<()> {
        if unsafe { AssignProcessToJobObject(self.0.as_raw_handle(), child) } == 0 { Err(std::io::Error::last_os_error()) } else { Ok(()) }
    }
    pub(crate) fn kill(&self) { unsafe { TerminateJobObject(self.0.as_raw_handle(), 1); } }
}

pub(crate) fn resolve_cli(tool: ProviderId) -> Option<PathBuf> {
    let search = crate::login::CliSearchEnv::from_system();
    match tool {
        ProviderId::Codex => crate::login::find_codex_cli(&search),
        ProviderId::Claude => crate::login::find_claude_cli(&search),
        ProviderId::Agy => search.path_dirs.iter().map(|d| d.join("agy.exe")).find(|p| p.is_absolute() && p.is_file()),
    }
}

pub(crate) fn is_shim(exe: &Path) -> bool {
    exe.extension().and_then(|x| x.to_str()).is_some_and(|x| x.eq_ignore_ascii_case("cmd") || x.eq_ignore_ascii_case("bat"))
}

pub(crate) fn safe_shim(exe: &Path) -> bool {
    exe.is_absolute() && !exe.to_string_lossy().contains(['&', '|', '<', '>', '^', '%', '!', '"', '(', ')', '\r', '\n'])
}

pub(super) const SCOPED_ENV_REMOVE: &[&str] = &[
    "OPENAI_API_KEY", "OPENAI_BASE_URL", "CODEX_API_KEY", "ANTHROPIC_API_KEY",
    "ANTHROPIC_AUTH_TOKEN", "ANTHROPIC_BASE_URL", "CLAUDE_CODE_OAUTH_TOKEN",
    "CLAUDE_CODE_USE_BEDROCK", "CLAUDE_CODE_USE_VERTEX", "CLAUDE_CODE_USE_FOUNDRY",
];

pub(super) fn scoped_config(tool: ProviderId, paths: &sessions::SessionScanPaths, instance: Option<Uuid>) -> Result<Option<(&'static str, PathBuf)>, &'static str> {
    let Some(instance) = instance else { return Ok(None) };
    let key = match tool {
        ProviderId::Codex => "CODEX_HOME",
        ProviderId::Claude => "CLAUDE_CONFIG_DIR",
        ProviderId::Agy => return Err("agy does not support scoped instances"),
    };
    Ok(Some((key, paths.vault_root.join("instances").join(instance.to_string()))))
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum RunStatus { Queued, Running, Completed, Failed, Cancelled }
#[derive(Clone, Debug, Serialize)]
pub struct Run {
    pub id: Uuid,
    pub tool: ProviderId,
    pub session_id: Option<String>,
    pub instance: Option<Uuid>,
    pub status: RunStatus,
    pub reason: Option<String>,
    pub output: String,
    pub exit_code: Option<i32>,
    pub cwd: PathBuf,
    pub model: Option<String>,
    pub adapter: String,
    pub approval: Option<Value>,
    pub can_steer: bool,
    pub usage: Option<Value>,
}
struct Entry {
    remote: bool,
    run: Run, buffer: VecDeque<u8>, cancel: bool, started: Instant,
    requests: VecDeque<approvals::Request>, outbox: VecDeque<Value>, turn: Option<String>,
}
impl Entry {
    fn append(&mut self, text: &str) {
        self.buffer.extend(text.as_bytes());
        if self.buffer.len() > BUFFER_SIZE { self.buffer.drain(..self.buffer.len() - BUFFER_SIZE); }
    }
}
struct Pending { id: Uuid, key: String, tool: ProviderId, instance: Option<Uuid>, cwd: PathBuf, invocation: Invocation, timeout: Duration, is_new: bool, #[cfg(test)] command: Option<(PathBuf, Vec<String>)> }
#[derive(Default)]
struct State { commands: HashMap<ProviderId, Vec<String>>, entries: HashMap<Uuid, Entry>, pending: VecDeque<Pending>, active: HashSet<String>, running: usize, terminals: Vec<Arc<super::pty::Terminal>> }

pub(super) fn session_key(tool: ProviderId, instance: Option<Uuid>, id: &str) -> String {
    match instance { Some(instance) => format!("{}:@{instance}:{id}", tool.slug()), None => format!("{}:{id}", tool.slug()) }
}

pub const EXTERNAL_SESSION: &str = "\u{111}ang ch\u{1ea1}y \u{1edf} terminal kh\u{e1}c";
pub const PTY_SESSION: &str = "Session is open in a live terminal";
pub const PTY_COMMAND: &str = "Slash command requires the terminal";

/// Shared process manager. Construct one instance and share it between callers.
#[derive(Clone)]
pub struct SessionControl { remote: bool, pub(super) registry: Arc<super::registry::Registry>, pub desktop: Arc<super::desktop::Bridge>, state: Arc<Mutex<State>>, paths: sessions::SessionScanPaths, pub sessions: Arc<RwLock<Arc<Vec<sessions::SessionSummary>>>>, pub settings: Arc<RwLock<RemoteSettings>>, pub status: Arc<RwLock<serde_json::Value>>, pub clients: Arc<AtomicUsize>, pub last_request: Arc<AtomicU64> }
impl SessionControl {
    pub(super) fn device_store(&self) -> anyhow::Result<super::devices::Devices> {
        super::devices::Devices::load(&self.paths.vault_root)
    }
    pub fn new(paths: sessions::SessionScanPaths) -> Self { Self { remote: false, registry: Arc::new(super::registry::Registry::new(&paths.vault_root)), desktop: Default::default(), state: Arc::new(Mutex::new(State::default())), paths, sessions: Default::default(), settings: Default::default(), status: Default::default(), clients: Default::default(), last_request: Default::default() } }
    pub fn submit(&self, session: &sessions::SessionSummary, text: &str, force: bool, settings: &RemoteSettings) -> Result<Uuid, String> {
        self.submit_with_options(session, text, force, settings, &Value::Null)
    }
    pub fn submit_with_options(&self, session: &sessions::SessionSummary, text: &str, force: bool, settings: &RemoteSettings, options: &Value) -> Result<Uuid, String> {
        if session.origin.is_some() { return Err(crate::i18n::t("sx.wsl_readonly").into()); }
        let cwd = session.project_dir.as_deref().ok_or("session has no project directory")?;
        let cwd = validate_cwd(Path::new(cwd), &[]).map_err(|e| format!("invalid session directory: {e}"))?;
        if session.instance.is_some() && session.tool == ProviderId::Agy { return Err("agy does not support scoped instances".into()); }
        if self.requires_terminal(session.tool, session.instance, Some(&cwd), text) { return Err(PTY_COMMAND.into()); }
        let invocation = Invocation::new(session.tool, Some(&session.id), text, settings, options)?;
        let key = session_key(session.tool, session.instance, &session.id);
        let mut state = self.state.lock().unwrap();
        if state.terminals.iter().any(|pty| pty.holds(session, &key)) { return Err(PTY_SESSION.into()); }
        let owned = state.active.contains(&key) || state.pending.iter().any(|p| p.key == key);
        if !owned && session.external() && !(force && session.can_override_external()) {
            return Err(EXTERNAL_SESSION.into());
        }
        self.enqueue(&mut state, Pending { id: Uuid::new_v4(), key, tool: session.tool, instance: session.instance, cwd, invocation, timeout: Duration::from_secs(u64::from(settings.turn_timeout_minutes) * 60), is_new: false, #[cfg(test)] command: None }, Some(session.id.clone()))
    }
    pub fn open_terminal(&self, tool: ProviderId, cwd: &Path, session: Option<&sessions::SessionSummary>) -> Result<Uuid, String> {
        if session.is_some_and(|s| s.origin.is_some()) { return Err(crate::i18n::t("sx.wsl_readonly").into()); }
        let roots = if session.is_some() { Vec::new() } else { self.settings.read().unwrap().allowed_roots.clone() };
        let mut state = self.state.lock().unwrap();
        if let Some(session) = session {
            let key = session_key(tool, session.instance, &session.id);
            if let Some(pty) = state.terminals.iter().find(|pty| pty.holds(session, &key)) {
                return if pty.is_closing() { Err("Terminal is closing".into()) } else { Ok(pty.id) };
            }
            if state.active.contains(&key) || state.pending.iter().any(|p| p.key == key) {
                return Err("Session has a running or queued headless turn".into());
            }
            if session.external() { return Err(EXTERNAL_SESSION.into()); }
        }
        state.terminals.retain(|pty| !pty.expired());
        if state.terminals.iter().filter(|pty| pty.is_live()).count() >= MAX_RUNNING {
            return Err("Too many live terminals".into());
        }
        let cwd = validate_cwd(cwd, &roots).map_err(|e| format!("invalid terminal directory: {e}"))?;
        let terminal = super::pty::Terminal::launch(tool, cwd, session, &self.paths)?;
        let id = terminal.id;
        state.terminals.push(terminal);
        Ok(id)
    }

    pub fn terminals(&self) -> Vec<Arc<super::pty::Terminal>> {
        self.state.lock().unwrap().terminals.iter().filter(|pty| pty.is_live()).cloned().collect()
    }

    pub fn has_terminal(&self, session: &sessions::SessionSummary) -> bool {
        let key = session_key(session.tool, session.instance, &session.id);
        self.state.lock().unwrap().terminals.iter().any(|pty| pty.holds(session, &key))
    }

    pub fn terminal(&self, id: Uuid) -> Option<Arc<super::pty::Terminal>> {
        self.state.lock().unwrap().terminals.iter().find(|pty| pty.id == id && !pty.expired()).cloned()
    }

    #[cfg(test)]
    pub(super) fn test_terminal(&self, session: &sessions::SessionSummary) -> Arc<super::pty::Terminal> {
        let terminal = super::pty::Terminal::test_cmd(session);
        self.state.lock().unwrap().terminals.push(terminal.clone());
        terminal
    }

    pub fn requires_terminal(&self, tool: ProviderId, instance: Option<Uuid>, cwd: Option<&Path>, text: &str) -> bool {
        let Some(slash) = text.trim_start().strip_prefix('/') else { return false; };
        let Some(name) = slash.split_whitespace().next() else { return true; };
        if tool != ProviderId::Claude || name == "new" || name.split(':').any(|part| {
            part.is_empty() || !part.bytes().all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_'))
        }) { return true; }
        let command = name.replace(':', "/") + ".md";
        let home = scoped_config(tool, &self.paths, instance).ok().flatten()
            .map(|(_, path)| path).unwrap_or_else(|| self.paths.claude_config.clone());
        let project = cwd.map(|dir| dir.join(".claude"));
        !std::iter::once(home).chain(project).any(|root| {
            root.join("commands").join(&command).is_file() || root.join("skills").join(name).join("SKILL.md").is_file()
        })
    }
    pub fn submit_new(&self, tool: ProviderId, instance: Option<Uuid>, cwd: &Path, text: &str, settings: &RemoteSettings) -> Result<Uuid, String> {
        self.submit_new_with_options(tool, instance, cwd, text, settings, &Value::Null)
    }
    pub fn submit_new_with_options(&self, tool: ProviderId, instance: Option<Uuid>, cwd: &Path, text: &str, settings: &RemoteSettings, options: &Value) -> Result<Uuid, String> {
        let cwd = validate_cwd(cwd, &settings.allowed_roots).map_err(|e| format!("invalid directory: {e}"))?;
        if instance.is_some() && tool == ProviderId::Agy { return Err("agy does not support scoped instances".into()); }
        if self.requires_terminal(tool, instance, Some(&cwd), text) { return Err(PTY_COMMAND.into()); }
        let invocation = Invocation::new(tool, None, text, settings, options)?;
        let id = Uuid::new_v4();
        let mut state = self.state.lock().unwrap();
        let key = format!("new:{}:{instance:?}:{}", tool.slug(), cwd.display());
        self.enqueue(&mut state, Pending { id, key, tool, instance, cwd, invocation, timeout: Duration::from_secs(u64::from(settings.turn_timeout_minutes) * 60), is_new: true, #[cfg(test)] command: None }, None)
    }
    fn enqueue(&self, state: &mut State, pending: Pending, session_id: Option<String>) -> Result<Uuid, String> {
        if state.pending.len() >= 16 { return Err("run queue full".into()); }
        if state.pending.iter().filter(|p| p.key == pending.key).count() >= MAX_QUEUED { return Err("session queue full".into()); }
        let id = pending.id;
        let run = Run {
            id, tool: pending.tool, session_id, instance: pending.instance, status: RunStatus::Queued,
            reason: None, output: String::new(), exit_code: None, cwd: pending.cwd.clone(),
            model: pending.invocation.model.clone(), adapter: pending.invocation.adapter.into(),
            approval: None, can_steer: false, usage: None,
        };
        self.registry.begin(&run, &pending.invocation.text);
        state.entries.insert(id, Entry {
            remote: self.remote, run, buffer: VecDeque::new(), cancel: false, started: Instant::now(),
            requests: VecDeque::new(), outbox: VecDeque::new(), turn: None,
        });
        state.pending.push_back(pending);
        self.schedule(state);
        Ok(id)
    }
    fn schedule(&self, state: &mut State) {
        while state.running < MAX_RUNNING {
            let Some(index) = state.pending.iter().position(|p| !state.active.contains(&p.key)) else { break };
            let pending = state.pending.remove(index).unwrap();
            state.active.insert(pending.key.clone());
            state.running += 1;
            let entry = state.entries.get_mut(&pending.id).unwrap();
            entry.run.status = RunStatus::Running;
            self.registry.record(&entry.run);
            let control = self.clone();
            thread::spawn(move || { control.execute(pending); });
        }
    }
    pub(super) fn for_remote(&self) -> Self {
        Self { remote: true, ..self.clone() }
    }

    // Called after the HTTP workers exit, so no new remote work can enter the queue.
    pub fn stop_remote_work(&self) {
        self.desktop.commands.lock().unwrap().clear();
        let mut state = self.state.lock().unwrap();
        for terminal in state.terminals.drain(..) { terminal.kill(); }
        let State { entries, pending, .. } = &mut *state;
        pending.retain(|p| !entries[&p.id].remote);
        for entry in entries.values_mut().filter(|e| e.remote) {
            match entry.run.status {
                RunStatus::Running => entry.cancel = true,
                RunStatus::Queued => {
                    entry.run.status = RunStatus::Cancelled;
                    self.registry.record(&entry.run);
                }
                _ => {}
            }
        }
        self.schedule(&mut state);
    }

    pub fn cancel(&self, id: Uuid) -> bool {
        let mut state = self.state.lock().unwrap();
        let Some(entry) = state.entries.get_mut(&id) else { return false };
        if !matches!(entry.run.status, RunStatus::Queued | RunStatus::Running) { return false; }
        entry.cancel = true;
        if entry.run.status == RunStatus::Queued {
            entry.run.status = RunStatus::Cancelled;
            self.registry.record(&entry.run);
            state.pending.retain(|p| p.id != id);
            self.schedule(&mut state);
        }
        true
    }
    pub(super) fn approvals(&self) -> HashSet<Uuid> {
        self.state.lock().unwrap().entries.values().filter(|e| e.run.approval.is_some()).map(|e| e.run.id).collect()
    }
    pub fn get_run(&self, id: Uuid) -> Option<Run> { self.state.lock().unwrap().entries.get(&id).map(Self::snapshot) }
    pub(super) fn session_run(&self, session: &sessions::SessionSummary) -> Option<Run> {
        if session.origin.is_some() { return None; }
        self.state.lock().unwrap().entries.values().filter(|e| e.run.tool == session.tool
            && e.run.instance == session.instance && e.run.session_id.as_deref() == Some(session.id.as_str()))
            .min_by_key(|e| Self::priority(e)).map(Self::snapshot)
    }
    fn priority(entry: &Entry) -> (u8, std::cmp::Reverse<Instant>) {
        let rank = match entry.run.status { RunStatus::Running => 0, RunStatus::Queued => 1, _ => 2 };
        (rank, std::cmp::Reverse(entry.started))
    }
    pub fn running_sessions(&self) -> sessions::RunningSessions {
        self.state.lock().unwrap().entries.values().filter_map(|entry| {
            let run = &entry.run;
            if run.status != RunStatus::Running { return None; }
            Some((run.tool, run.instance, run.session_id.clone()?))
        }).collect()
    }

    pub fn apply_running_sessions(&self, sessions: &mut Vec<sessions::SessionSummary>) {
        let state = self.state.lock().unwrap();
        for entry in state.entries.values().filter(|e| e.run.status == RunStatus::Running) {
            let run = &entry.run;
            let Some(id) = &run.session_id else { continue };
            let row = sessions.iter_mut().find(|s| s.origin.is_none() && s.tool == run.tool && s.instance == run.instance && s.id == *id);
            let session = if let Some(row) = row {
                row
            } else {
                let scoped = run.instance.map_or_else(|| id.clone(), |instance| format!("@{instance}:{id}"));
                let Some(row) = self.registry.summary(run.tool, &scoped) else { continue };
                sessions.push(row);
                sessions.last_mut().unwrap()
            };
            session.liveness = sessions::Liveness::Alive;
            session.status = sessions::SessionStatus::Running;
            if let Some(request) = &run.approval {
                session.activity = if request["kind"] == "question" {
                    sessions::Activity::Input
                } else {
                    sessions::Activity::Approval
                };
            } else if matches!(session.activity, sessions::Activity::Completed | sessions::Activity::Interrupted | sessions::Activity::Unknown) {
                session.activity = sessions::Activity::Inferred;
            }
        }
    }

    pub fn list_runs(&self) -> Vec<Run> {
        let state = self.state.lock().unwrap();
        let mut entries: Vec<_> = state.entries.values().collect();
        entries.sort_by_key(|entry| Self::priority(entry));
        entries.into_iter().map(Self::snapshot).collect()
    }
    fn snapshot(entry: &Entry) -> Run {
        let mut run = entry.run.clone();
        if entry.buffer.is_empty() { return run; }
        let bytes: Vec<u8> = entry.buffer.iter().skip(entry.buffer.len().saturating_sub(OUTPUT_SIZE)).copied().collect();
        run.output = sessions::redact(&String::from_utf8_lossy(&bytes));
        run
    }
    fn execute(&self, mut pending: Pending) {
        let result = self.run_process(&mut pending);
        let mut state = self.state.lock().unwrap();
        let entry = state.entries.get_mut(&pending.id).unwrap();
        match result { Ok(status) => entry.run.status = status, Err(error) => { entry.run.status = RunStatus::Failed; entry.run.reason = Some(error); } }
        entry.run.approval = None;
        entry.run.can_steer = false;
        entry.requests.clear();
        entry.outbox.clear();
        entry.run.output = Self::snapshot(entry).output;
        entry.buffer = VecDeque::new();
        self.registry.record(&entry.run);
        let discovered = if pending.is_new { entry.run.session_id.clone() } else { None };
        state.running -= 1;
        state.active.remove(&pending.key);
        if let Some(id) = discovered { state.active.remove(&session_key(pending.tool, pending.instance, &id)); }
        let mut finished: Vec<_> = state.entries.values()
            .filter(|e| !matches!(e.run.status, RunStatus::Running | RunStatus::Queued))
            .map(|e| (e.started, e.run.id)).collect();
        finished.sort_unstable_by_key(|e| std::cmp::Reverse(e.0));
        for (_, id) in finished.into_iter().skip(64) { state.entries.remove(&id); }
        self.schedule(&mut state);
    }

}

#[cfg(test)]
mod process_tests {
    use super::*;
    pub(super) fn control(root: &Path) -> SessionControl {
        let temp = root.to_owned();
        SessionControl::new(sessions::SessionScanPaths { vault_root: temp.clone(), codex_home: temp.clone(), claude_config: temp.clone(), gemini_dir: temp })
    }
    fn fake(control: &SessionControl, key: &str, script: &str) -> Result<Uuid, String> {
        let mut state = control.state.lock().unwrap();
        control.enqueue(&mut state, Pending { id: Uuid::new_v4(), key: key.into(), tool: ProviderId::Codex, instance: None, cwd: std::env::temp_dir(), invocation: Invocation::new(ProviderId::Codex, None, "fixture", &RemoteSettings::default(), &Value::Null).unwrap(), timeout: Duration::from_secs(10), is_new: false, command: Some((PathBuf::from("cmd.exe"), vec!["/d".into(), "/c".into(), script.into()])) }, Some(key.into()))
    }
    pub(super) fn wait(control: &SessionControl, id: Uuid) -> Run {
        let start = Instant::now();
        loop { let run = control.get_run(id).unwrap(); if !matches!(run.status, RunStatus::Running | RunStatus::Queued) { return run; } assert!(start.elapsed() < Duration::from_secs(15)); thread::sleep(Duration::from_millis(25)); }
    }
    #[test]
    fn stopping_remote_cancels_only_web_work() {
        let root = crate::fsutil::TestDir::new();
        let desktop = control(&root.0);
        let web = desktop.for_remote();
        let running = fake(&web, "same", r"%SystemRoot%\System32\ping.exe -n 9 127.0.0.1 >nul").unwrap();
        let queued = fake(&web, "same", "echo remote").unwrap();
        let local = fake(&desktop, "same", "echo local").unwrap();
        desktop.stop_remote_work();
        assert_eq!(wait(&desktop, queued).status, RunStatus::Cancelled);
        assert_eq!(wait(&desktop, running).status, RunStatus::Cancelled);
        assert_eq!(wait(&desktop, local).status, RunStatus::Completed);
    }
    #[test]
    fn queue_limit_fifo_and_cancel() {
        let root = crate::fsutil::TestDir::new();
        let c = control(&root.0);
        let first = fake(&c, "same", r"%SystemRoot%\System32\ping.exe -n 3 127.0.0.1 >nul").unwrap();
        let queued: Vec<_> = (0..5).map(|i| fake(&c, "same", &format!("echo {i}")).unwrap()).collect();
        assert!(fake(&c, "same", "echo overflow").is_err());
        assert!(queued.iter().all(|id| c.get_run(*id).unwrap().status == RunStatus::Queued));
        assert_eq!(c.state.lock().unwrap().pending.iter().map(|p| p.id).collect::<Vec<_>>(), queued);
        assert!(c.cancel(queued[2]));
        assert_eq!(wait(&c, queued[2]).status, RunStatus::Cancelled);
        assert_eq!(wait(&c, first).status, RunStatus::Completed);
        for id in [queued[0], queued[1], queued[3], queued[4]] { assert_eq!(wait(&c, id).status, RunStatus::Completed); }
    }
    #[test]
    fn global_limit_and_running_cancel() {
        let root = crate::fsutil::TestDir::new();
        let c = control(&root.0);
        let ids: Vec<_> = (0..5).map(|i| fake(&c, &format!("{i}"), r"%SystemRoot%\System32\ping.exe -n 4 127.0.0.1 >nul").unwrap()).collect();
        assert_eq!(ids.iter().filter(|id| c.get_run(**id).unwrap().status == RunStatus::Running).count(), 4);
        assert_eq!(c.get_run(ids[4]).unwrap().status, RunStatus::Queued);
        assert!(c.cancel(ids[0]));
        assert_eq!(wait(&c, ids[0]).status, RunStatus::Cancelled);
        for id in &ids[1..] { assert!(c.cancel(*id)); }
        for id in &ids[1..] { assert_eq!(wait(&c, *id).status, RunStatus::Cancelled); }
    }
    #[test]
    fn captures_output_and_reports_timeout() {
        let root = crate::fsutil::TestDir::new();
        let c = control(&root.0);
        let id = fake(&c, "output", "echo hello && echo problem 1>&2").unwrap();
        let run = wait(&c, id);
        assert_eq!(run.status, RunStatus::Completed);
        assert!(run.output.contains("hello") && run.output.contains("problem"));
        let mut state = c.state.lock().unwrap();
        let id = c.enqueue(&mut state, Pending { id: Uuid::new_v4(), key: "timeout".into(), tool: ProviderId::Codex, instance: None, cwd: std::env::temp_dir(), invocation: Invocation::new(ProviderId::Codex, None, "fixture", &RemoteSettings::default(), &Value::Null).unwrap(), timeout: Duration::from_millis(1), is_new: false, command: Some((PathBuf::from("cmd.exe"), vec!["/d".into(), "/c".into(), r"%SystemRoot%\System32\ping.exe -n 3 127.0.0.1 >nul".into()])) }, None).unwrap();
        drop(state);
        let run = wait(&c, id);
        assert_eq!(run.status, RunStatus::Failed);
        assert_eq!(run.reason.as_deref(), Some("timeout"));
    }

}

#[cfg(test)]
mod codex_fixture;
