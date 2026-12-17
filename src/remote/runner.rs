use crate::{providers::ProviderId, sessions, settings::RemoteSettings};
use std::path::{Path, PathBuf};

#[derive(Debug, PartialEq, Eq)]
pub struct Invocation {
    pub args: Vec<String>,
    pub stdin: Option<String>,
}

pub fn build_args(tool: ProviderId, id: Option<&str>, text: &str, settings: &RemoteSettings) -> Result<Invocation, &'static str> {
    if text.contains('\0') { return Err("prompt contains NUL"); }
    if let Some(id) = id { validate_id(id)?; }
    let mut args: Vec<String> = Vec::new();
    let stdin = match tool {
        ProviderId::Claude => {
            if !["default", "acceptEdits", "plan", "bypassPermissions"].contains(&settings.claude_permission_mode.as_str()) {
                return Err("invalid Claude permission mode");
            }
            args.push("-p".into());
            if let Some(id) = id { args.extend(["--resume".into(), id.into()]); }
            // The installed CLI has no `default` mode; omitting the flag uses its default.
            if settings.claude_permission_mode != "default" {
                args.extend(["--permission-mode".into(), settings.claude_permission_mode.clone()]);
            }
            Some(text.into())
        }
        ProviderId::Codex => {
            if !["read-only", "workspace-write", "danger-full-access"].contains(&settings.codex_sandbox.as_str()) {
                return Err("invalid Codex sandbox");
            }
            args.extend(["exec".into(), "-s".into(), settings.codex_sandbox.clone()]);
            if let Some(id) = id { args.extend(["resume".into(), id.into()]); }
            args.extend(["--skip-git-repo-check".into(), "-".into()]);
            Some(text.into())
        }
        ProviderId::Agy => {
            if !["accept-edits", "auto", "plan"].contains(&settings.agy_mode.as_str()) {
                return Err("invalid agy mode");
            }
            args.push("-p".into());
            if let Some(id) = id { args.extend(["--conversation".into(), id.into()]); }
            args.extend(["--mode".into(), settings.agy_mode.clone(), text.into()]);
            None
        }
    };
    Ok(Invocation { args, stdin })
}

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
                let cmd = build_args(tool, id, "hello & echo x", &settings).unwrap();
                if tool != ProviderId::Agy {
                    assert!(!cmd.args.iter().any(|arg| arg.contains("hello")));
                    assert_eq!(cmd.stdin.as_deref(), Some("hello & echo x"));
                }
                assert_eq!(cmd.args.iter().any(|arg| arg == "abc-123"), id.is_some());
            }
            assert!(build_args(tool, Some("-bad"), "x", &settings).is_err());
            assert!(build_args(tool, None, "x\0y", &settings).is_err());
        }
        settings.claude_permission_mode = "default".into();
        assert!(!build_args(ProviderId::Claude, None, "x", &settings).unwrap().args.contains(&"--permission-mode".into()));
        settings.codex_sandbox = "bad".into();
        assert!(build_args(ProviderId::Codex, None, "x", &settings).is_err());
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
use std::{collections::{HashMap, HashSet, VecDeque}, io::{Read, Write}, os::windows::{io::{AsRawHandle, FromRawHandle, OwnedHandle, RawHandle}, process::CommandExt}, process::{Command, Stdio}, sync::{Arc, Mutex, RwLock, atomic::{AtomicUsize, AtomicU64}}, thread, time::{Duration, Instant, SystemTime}};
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
pub(super) struct Job(OwnedHandle);
impl Job {
    pub(super) fn new() -> std::io::Result<Self> {
        let handle = unsafe { CreateJobObjectW(std::ptr::null(), std::ptr::null()) };
        if handle.is_null() { return Err(std::io::Error::last_os_error()); }
        let job = Self(unsafe { OwnedHandle::from_raw_handle(handle) });
        let mut limits = ExtendedLimits::default();
        limits.basic.flags = 0x2000;
        if unsafe { SetInformationJobObject(handle, 9, &limits as *const _ as _, std::mem::size_of_val(&limits) as u32) } == 0 { return Err(std::io::Error::last_os_error()); }
        Ok(job)
    }
    pub(super) fn assign(&self, child: RawHandle) -> std::io::Result<()> {
        if unsafe { AssignProcessToJobObject(self.0.as_raw_handle(), child) } == 0 { Err(std::io::Error::last_os_error()) } else { Ok(()) }
    }
    pub(super) fn kill(&self) { unsafe { TerminateJobObject(self.0.as_raw_handle(), 1); } }
}

pub(super) fn resolve_cli(tool: ProviderId) -> Option<PathBuf> {
    let search = crate::login::CliSearchEnv::from_system();
    match tool {
        ProviderId::Codex => crate::login::find_codex_cli(&search),
        ProviderId::Claude => crate::login::find_claude_cli(&search),
        ProviderId::Agy => search.path_dirs.iter().map(|d| d.join("agy.exe")).find(|p| p.is_absolute() && p.is_file()),
    }
}

pub(super) fn is_shim(exe: &Path) -> bool {
    exe.extension().and_then(|x| x.to_str()).is_some_and(|x| x.eq_ignore_ascii_case("cmd") || x.eq_ignore_ascii_case("bat"))
}

pub(super) fn safe_shim(exe: &Path) -> bool {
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
}
struct Entry { run: Run, buffer: VecDeque<u8>, cancel: bool }
struct Pending { id: Uuid, key: String, tool: ProviderId, instance: Option<Uuid>, cwd: PathBuf, invocation: Invocation, timeout: Duration, is_new: bool, #[cfg(test)] command: Option<(PathBuf, Vec<String>)> }
#[derive(Default)]
struct State { entries: HashMap<Uuid, Entry>, pending: VecDeque<Pending>, active: HashSet<String>, running: usize, terminals: Vec<Arc<super::pty::Terminal>> }

pub(super) fn session_key(tool: ProviderId, instance: Option<Uuid>, id: &str) -> String {
    match instance { Some(instance) => format!("{}:@{instance}:{id}", tool.slug()), None => format!("{}:{id}", tool.slug()) }
}

pub const EXTERNAL_SESSION: &str = "\u{111}ang ch\u{1ea1}y \u{1edf} terminal kh\u{e1}c";
pub const PTY_SESSION: &str = "Session is open in a live terminal";
pub const PTY_COMMAND: &str = "Slash command requires the terminal";

fn external_session(session: &sessions::SessionSummary) -> bool {
    session.status == sessions::SessionStatus::Running || (session.status == sessions::SessionStatus::Idle && {
        let processes = sessions::process::scan_processes();
        session.pid.map_or_else(|| processes.has_tool(session.tool), |pid| processes.processes.iter().any(|p| p.pid == pid))
    })
}

/// Shared process manager. Construct one instance and share it between callers.
#[derive(Clone)]
pub struct SessionControl { pub desktop: Arc<super::desktop::Bridge>, state: Arc<Mutex<State>>, paths: sessions::SessionScanPaths, pub sessions: Arc<RwLock<Arc<Vec<sessions::SessionSummary>>>>, pub settings: Arc<RwLock<RemoteSettings>>, pub status: Arc<RwLock<serde_json::Value>>, pub clients: Arc<AtomicUsize>, pub last_request: Arc<AtomicU64> }
impl SessionControl {
    pub fn new(paths: sessions::SessionScanPaths) -> Self { Self { desktop: Default::default(), state: Arc::new(Mutex::new(State::default())), paths, sessions: Default::default(), settings: Default::default(), status: Default::default(), clients: Default::default(), last_request: Default::default() } }
    pub fn submit(&self, session: &sessions::SessionSummary, text: &str, force: bool, settings: &RemoteSettings) -> Result<Uuid, String> {
        let cwd = session.project_dir.as_deref().ok_or("session has no project directory")?;
        let cwd = validate_cwd(Path::new(cwd), &[]).map_err(|e| format!("invalid session directory: {e}"))?;
        if session.instance.is_some() && session.tool == ProviderId::Agy { return Err("agy does not support scoped instances".into()); }
        if self.requires_terminal(session.tool, session.instance, Some(&cwd), text) { return Err(PTY_COMMAND.into()); }
        let invocation = build_args(session.tool, Some(&session.id), text, settings).map_err(str::to_owned)?;
        let key = session_key(session.tool, session.instance, &session.id);
        let mut state = self.state.lock().unwrap();
        if state.terminals.iter().any(|pty| pty.holds(session, &key)) { return Err(PTY_SESSION.into()); }
        let owned = state.active.contains(&key) || state.pending.iter().any(|p| p.key == key);
        if !force && !owned && external_session(session) {
            return Err(EXTERNAL_SESSION.into());
        }
        self.enqueue(&mut state, Pending { id: Uuid::new_v4(), key, tool: session.tool, instance: session.instance, cwd, invocation, timeout: Duration::from_secs(u64::from(settings.turn_timeout_minutes) * 60), is_new: false, #[cfg(test)] command: None }, Some(session.id.clone()))
    }
    pub fn open_terminal(&self, tool: ProviderId, cwd: &Path, session: Option<&sessions::SessionSummary>) -> Result<Uuid, String> {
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
            if external_session(session) { return Err(EXTERNAL_SESSION.into()); }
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
        let cwd = validate_cwd(cwd, &settings.allowed_roots).map_err(|e| format!("invalid directory: {e}"))?;
        if instance.is_some() && tool == ProviderId::Agy { return Err("agy does not support scoped instances".into()); }
        if self.requires_terminal(tool, instance, Some(&cwd), text) { return Err(PTY_COMMAND.into()); }
        let invocation = build_args(tool, None, text, settings).map_err(str::to_owned)?;
        let id = Uuid::new_v4();
        let mut state = self.state.lock().unwrap();
        let key = format!("new:{}:{instance:?}:{}", tool.slug(), cwd.display());
        self.enqueue(&mut state, Pending { id, key, tool, instance, cwd, invocation, timeout: Duration::from_secs(u64::from(settings.turn_timeout_minutes) * 60), is_new: true, #[cfg(test)] command: None }, None)
    }
    fn enqueue(&self, state: &mut State, pending: Pending, session_id: Option<String>) -> Result<Uuid, String> {
        if state.pending.iter().filter(|p| p.key == pending.key).count() >= MAX_QUEUED { return Err("session queue full".into()); }
        let id = pending.id;
        state.entries.insert(id, Entry { run: Run { id, tool: pending.tool, session_id, instance: pending.instance, status: RunStatus::Queued, reason: None, output: String::new(), exit_code: None }, buffer: VecDeque::new(), cancel: false });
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
            state.entries.get_mut(&pending.id).unwrap().run.status = RunStatus::Running;
            let control = self.clone();
            thread::spawn(move || { control.execute(pending); });
        }
    }
    pub fn cancel(&self, id: Uuid) -> bool {
        let mut state = self.state.lock().unwrap();
        let Some(entry) = state.entries.get_mut(&id) else { return false };
        if !matches!(entry.run.status, RunStatus::Queued | RunStatus::Running) { return false; }
        entry.cancel = true;
        if entry.run.status == RunStatus::Queued {
            entry.run.status = RunStatus::Cancelled;
            state.pending.retain(|p| p.id != id);
            self.schedule(&mut state);
        }
        true
    }
    pub fn get_run(&self, id: Uuid) -> Option<Run> { self.state.lock().unwrap().entries.get(&id).map(Self::snapshot) }
    pub fn list_runs(&self) -> Vec<Run> { self.state.lock().unwrap().entries.values().map(Self::snapshot).collect() }
    fn snapshot(entry: &Entry) -> Run {
        let mut run = entry.run.clone();
        let bytes: Vec<u8> = entry.buffer.iter().skip(entry.buffer.len().saturating_sub(OUTPUT_SIZE)).copied().collect();
        run.output = sessions::redact(&String::from_utf8_lossy(&bytes));
        run
    }
    fn execute(&self, pending: Pending) {
        let result = self.run_process(&pending);
        let mut state = self.state.lock().unwrap();
        let entry = state.entries.get_mut(&pending.id).unwrap();
        match result { Ok(status) => entry.run.status = status, Err(error) => { entry.run.status = RunStatus::Failed; entry.run.reason = Some(error); } }
        let discovered = if pending.is_new { entry.run.session_id.clone() } else { None };
        state.running -= 1;
        state.active.remove(&pending.key);
        if let Some(id) = discovered { state.active.remove(&session_key(pending.tool, pending.instance, &id)); }
        self.schedule(&mut state);
    }
    fn run_process(&self, p: &Pending) -> Result<RunStatus, String> {
        let before = if p.is_new { self.scan_ids(p) } else { HashSet::new() };
        let started = SystemTime::now();
        #[cfg(test)]
        let fake = p.command.clone();
        #[cfg(not(test))]
        let fake: Option<(PathBuf, Vec<String>)> = None;
        let (exe, args) = if let Some(fake) = fake { fake } else {
            let exe = resolve_cli(p.tool).ok_or("CLI executable not found")?;
            (exe, p.invocation.args.clone())
        };
        let mut cmd = if is_shim(&exe) {
            if p.invocation.stdin.is_none() || !safe_shim(&exe) { return Err("unsafe command shim".into()); }
            let mut cmd = Command::new("cmd.exe"); cmd.args(["/d", "/c"]).arg(&exe); cmd
        } else { Command::new(&exe) };
        cmd.args(args).current_dir(&p.cwd).creation_flags(0x08000000).stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::piped());
        if let Some((key, path)) = scoped_config(p.tool, &self.paths, p.instance)? {
            for key in SCOPED_ENV_REMOVE { cmd.env_remove(key); }
            cmd.env(key, path);
        }
        let job = Job::new().map_err(|e| format!("job creation: {e}"))?;
        let mut child = cmd.spawn().map_err(|e| format!("spawn: {e}"))?;
        if let Err(e) = job.assign(child.as_raw_handle()) { let _ = child.kill(); let _ = child.wait(); return Err(format!("job assignment: {e}")); }
        let mut readers = Vec::new();
        for mut pipe in [child.stdout.take().map(|p| Box::new(p) as Box<dyn Read + Send>), child.stderr.take().map(|p| Box::new(p) as Box<dyn Read + Send>)].into_iter().flatten() {
            let state = self.state.clone(); let id = p.id;
            readers.push(thread::spawn(move || { let mut bytes = [0; 8192]; while let Ok(n) = pipe.read(&mut bytes) { if n == 0 { break; } let mut s = state.lock().unwrap(); let b = &mut s.entries.get_mut(&id).unwrap().buffer; b.extend(&bytes[..n]); if b.len() > BUFFER_SIZE { b.drain(..b.len() - BUFFER_SIZE); } } }));
        }
        if let Some(mut input) = child.stdin.take() { if let Some(text) = &p.invocation.stdin { let text = text.clone(); thread::spawn(move || { let _ = input.write_all(text.as_bytes()); }); } }
        let clock = Instant::now();
        let mut last_scan = Instant::now() - Duration::from_secs(2);
        let result = loop {
            if p.is_new && last_scan.elapsed() >= Duration::from_secs(1) { self.detect(p, &before, started); last_scan = Instant::now(); }
            if self.state.lock().unwrap().entries[&p.id].cancel { job.kill(); let _ = child.wait(); break Ok(RunStatus::Cancelled); }
            if !p.timeout.is_zero() && clock.elapsed() >= p.timeout { job.kill(); let _ = child.wait(); break Err("timeout".into()); }
            match child.try_wait() { Ok(Some(status)) => { self.state.lock().unwrap().entries.get_mut(&p.id).unwrap().run.exit_code = status.code(); if p.is_new { self.detect(p, &before, started); } break if status.success() { Ok(RunStatus::Completed) } else { Err(format!("process exited: {status}")) }; }, Ok(None) => {}, Err(e) => { job.kill(); let _ = child.wait(); break Err(format!("process wait: {e}")); } }
            thread::sleep(Duration::from_millis(50));
        };
        drop(job);
        for reader in readers { let _ = reader.join(); }
        result
    }
    fn scan(&self, p: &Pending) -> Vec<sessions::SessionSummary> {
        let mut cache = sessions::SummaryCache::default();
        let home = p.instance.map(|id| self.paths.vault_root.join("instances").join(id.to_string()));
        match p.tool {
            ProviderId::Codex => sessions::codex::scan_sessions(&mut cache, home.as_deref().unwrap_or(&self.paths.codex_home), false, chrono::Utc::now()),
            ProviderId::Claude => sessions::claude::scan_sessions(&mut cache, home.as_deref().unwrap_or(&self.paths.claude_config), &HashMap::new(), false, chrono::Utc::now()),
            ProviderId::Agy => sessions::agy::scan_sessions(&mut cache, &self.paths.gemini_dir, false, chrono::Utc::now()),
        }
    }
    fn scan_ids(&self, p: &Pending) -> HashSet<String> { self.scan(p).into_iter().map(|s| s.id).collect() }
    fn detect(&self, p: &Pending, before: &HashSet<String>, started: SystemTime) {
        if self.state.lock().unwrap().entries[&p.id].run.session_id.is_some() { return; }
        let found = self.scan(p).into_iter().filter(|s| !before.contains(&s.id) && s.project_dir.as_ref().is_some_and(|d| Path::new(d).canonicalize().is_ok_and(|d| d == p.cwd)) && (s.log_path.as_ref().and_then(|f| std::fs::metadata(f).ok()).and_then(|m| m.created().ok()).is_some_and(|t| t >= started) || (p.tool == ProviderId::Agy && s.started.is_some_and(|t| SystemTime::from(t) >= started)))).max_by_key(|s| s.started.or(s.last_activity));
        if let Some(s) = found {
            let mut state = self.state.lock().unwrap();
            state.active.insert(session_key(p.tool, p.instance, &s.id));
            state.entries.get_mut(&p.id).unwrap().run.session_id = Some(s.id);
        }
    }
}

#[cfg(test)]
mod process_tests {
    use super::*;
    fn control() -> SessionControl {
        let temp = std::env::temp_dir();
        SessionControl::new(sessions::SessionScanPaths { vault_root: temp.clone(), codex_home: temp.clone(), claude_config: temp.clone(), gemini_dir: temp })
    }
    fn fake(control: &SessionControl, key: &str, script: &str) -> Result<Uuid, String> {
        let mut state = control.state.lock().unwrap();
        control.enqueue(&mut state, Pending { id: Uuid::new_v4(), key: key.into(), tool: ProviderId::Codex, instance: None, cwd: std::env::temp_dir(), invocation: Invocation { args: vec![], stdin: None }, timeout: Duration::from_secs(10), is_new: false, command: Some((PathBuf::from("cmd.exe"), vec!["/d".into(), "/c".into(), script.into()])) }, Some(key.into()))
    }
    fn wait(control: &SessionControl, id: Uuid) -> Run {
        let start = Instant::now();
        loop { let run = control.get_run(id).unwrap(); if !matches!(run.status, RunStatus::Running | RunStatus::Queued) { return run; } assert!(start.elapsed() < Duration::from_secs(15)); thread::sleep(Duration::from_millis(25)); }
    }
    #[test]
    fn queue_limit_fifo_and_cancel() {
        let c = control();
        let first = fake(&c, "same", "ping -n 3 127.0.0.1 >nul").unwrap();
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
        let c = control();
        let ids: Vec<_> = (0..5).map(|i| fake(&c, &format!("{i}"), "ping -n 4 127.0.0.1 >nul").unwrap()).collect();
        assert_eq!(ids.iter().filter(|id| c.get_run(**id).unwrap().status == RunStatus::Running).count(), 4);
        assert_eq!(c.get_run(ids[4]).unwrap().status, RunStatus::Queued);
        assert!(c.cancel(ids[0]));
        assert_eq!(wait(&c, ids[0]).status, RunStatus::Cancelled);
        for id in &ids[1..] { assert!(c.cancel(*id)); }
        for id in &ids[1..] { assert_eq!(wait(&c, *id).status, RunStatus::Cancelled); }
    }
    #[test]
    fn captures_output_and_reports_timeout() {
        let c = control();
        let id = fake(&c, "output", "echo hello && echo problem 1>&2").unwrap();
        let run = wait(&c, id);
        assert_eq!(run.status, RunStatus::Completed);
        assert!(run.output.contains("hello") && run.output.contains("problem"));
        let mut state = c.state.lock().unwrap();
        let id = c.enqueue(&mut state, Pending { id: Uuid::new_v4(), key: "timeout".into(), tool: ProviderId::Codex, instance: None, cwd: std::env::temp_dir(), invocation: Invocation { args: vec![], stdin: None }, timeout: Duration::from_millis(1), is_new: false, command: Some((PathBuf::from("cmd.exe"), vec!["/d".into(), "/c".into(), "ping -n 3 127.0.0.1 >nul".into()])) }, None).unwrap();
        drop(state);
        let run = wait(&c, id);
        assert_eq!(run.status, RunStatus::Failed);
        assert_eq!(run.reason.as_deref(), Some("timeout"));
    }

}
