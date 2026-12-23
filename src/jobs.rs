use crate::{
    AppPaths, dpapi, fsutil, logs::mask_secrets, providers::ProviderId, remote::runner,
    sessions::process, settings,
};
use anyhow::{Context, Result, ensure};
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use serde_json::json;
use std::{
    env,
    fs::{self, File},
    io::{Read, Write},
    os::windows::{ffi::OsStrExt, io::AsRawHandle, process::CommandExt},
    path::{Component, Path, PathBuf, Prefix},
    process::{Command, Stdio},
    sync::atomic::{AtomicBool, Ordering},
    thread,
    time::{Duration, Instant},
};
use uuid::Uuid;
use windows_sys::Win32::{
    Foundation::{CloseHandle, INVALID_HANDLE_VALUE},
    Storage::FileSystem::*,
    System::Threading::*,
};

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Settings {
    pub enabled: bool,
    pub folders: Vec<String>,
    pub limit: usize,
}
impl Default for Settings {
    fn default() -> Self {
        Self {
            enabled: false,
            folders: vec![],
            limit: 2,
        }
    }
}

#[derive(Deserialize)]
pub struct Request {
    agent: ProviderId,
    folder: PathBuf,
    task: String,
    mode: Option<String>,
    timeout_minutes: Option<u64>,
    label: Option<String>,
}
#[derive(Serialize, Deserialize)]
struct Identity {
    pid: u32,
    time: u64,
    image: String,
}
impl Identity {
    fn read(pid: u32) -> Option<Self> {
        unsafe {
            let h = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid);
            if h.is_null() {
                return None;
            }
            let mut code = 0;
            let info = if GetExitCodeProcess(h, &mut code) != 0 && code == 259 {
                process::creation_time(h).zip(process::image_path(h))
            } else {
                None
            };
            CloseHandle(h);
            info.map(|(time, image)| Self { pid, time, image })
        }
    }
    fn alive(&self) -> bool {
        Self::read(self.pid).is_some_and(|p| p.time == self.time && p.image == self.image)
    }
}
#[derive(Serialize, Deserialize)]
pub struct Record {
    pub id: Uuid,
    pub agent: ProviderId,
    pub label: String,
    pub folder: PathBuf,
    tree: PathBuf,
    write: bool,
    timeout: u64,
    supervisor: Identity,
    pub state: String,
    started: DateTime<Utc>,
    activity: DateTime<Utc>,
    ended: Option<DateTime<Utc>>,
    reason: String,
    answer: String,
    files: Vec<String>,
    count: usize,
    until: Option<DateTime<Utc>>,
}
fn root(home: &Path) -> PathBuf {
    home.join(".ai-center/jobs")
}
fn dir(home: &Path, id: Uuid) -> PathBuf {
    root(home).join(id.to_string())
}
fn lock(path: &Path) -> Result<File> {
    fs::create_dir_all(path)?;
    let file = File::options()
        .create(true)
        .truncate(false)
        .write(true)
        .open(path.join(".lock"))?;
    file.lock()?;
    Ok(file)
}
impl Record {
    pub fn active(&self) -> bool {
        matches!(self.state.as_str(), "running" | "queued")
    }
    pub fn elapsed(&self) -> i64 {
        (self.ended.unwrap_or_else(Utc::now) - self.started)
            .num_seconds()
            .max(0)
    }
    fn save(&self, home: &Path) -> Result<()> {
        fsutil::atomic_write(
            &dir(home, self.id).join("state.json"),
            &serde_json::to_vec(self)?,
        )
    }
    fn finish(&mut self, state: &str, reason: &str) {
        self.state = state.into();
        self.reason = reason.into();
        self.ended = Some(Utc::now());
    }
    fn view(&self, private: bool, full: bool) -> serde_json::Value {
        let mut v = json!({"id":self.id,"agent":self.agent,"state":self.state,"elapsed_seconds":self.elapsed(),"last_activity":self.activity});
        if !private {
            v["label"] = json!(self.label)
        }
        if full && !self.active() {
            v["reason"] = json!(self.reason);
            if let Some(until) = self.until {
                v["cooldown_until"] = json!(until)
            }
            v["changed_count"] = json!(self.count);
            // The client that asked for the work needs its answer, even in privacy mode.
            v["result"] = json!(mask_secrets(&self.answer));
            v["files"] = json!(self.files)
        }
        v
    }
    pub fn result(&self) -> &str {
        if self.answer.is_empty() {
            &self.reason
        } else {
            &self.answer
        }
    }
}
fn load(home: &Path, id: Uuid) -> Option<Record> {
    let path = dir(home, id).join("state.json");
    let mut r: Record = serde_json::from_slice(&fs::read(&path).ok()?).ok()?;
    if r.id != id {
        return None;
    }
    if r.active() && !r.supervisor.alive() {
        // The final write can precede process exit by a single scheduling slice.
        r = serde_json::from_slice(&fs::read(path).ok()?).ok()?;
        if r.active() {
            r.finish("lost", "Supervisor exited");
            r.ended = Some(r.activity);
        }
    }
    Some(r)
}
pub fn recent(home: &Path) -> Vec<Record> {
    let mut list: Vec<_> = fs::read_dir(root(home))
        .into_iter()
        .flatten()
        .flatten()
        .filter_map(|d| load(home, d.file_name().to_str()?.parse().ok()?))
        .collect();
    list.sort_by_key(|r| std::cmp::Reverse(r.started));
    list
}
pub fn cleanup(home: &Path) {
    if !root(home).is_dir() {
        return;
    }
    let Ok(_lock) = lock(&root(home)) else { return };
    for (i, r) in recent(home).iter().enumerate() {
        if r.active() {
            continue;
        }
        if i >= 100 || Utc::now() - r.started > chrono::Duration::days(14) {
            let _ = fs::remove_dir_all(dir(home, r.id));
        } else if r.state == "lost" {
            let _ = r.save(home);
        }
    }
}
pub fn cooldown(list: &[Record], agent: ProviderId) -> Option<DateTime<Utc>> {
    list.iter()
        .filter(|r| r.agent == agent)
        .filter_map(|r| r.until)
        .filter(|t| *t > Utc::now())
        .max()
}

pub fn query(
    paths: &AppPaths,
    id: Option<Uuid>,
    wait: u64,
    cancel: &AtomicBool,
    private: bool,
) -> Result<String, &'static str> {
    let home = &paths.user_home;
    let Some(id) = id else {
        let jobs: Vec<_> = recent(home)
            .iter()
            .take(10)
            .map(|r| r.view(private, false))
            .collect();
        return Ok(json!({"jobs":jobs}).to_string());
    };
    let start = Instant::now();
    let mut r = load(home, id).ok_or("Unknown job")?;
    let state = r.state.clone();
    while r.active()
        && state == r.state
        && start.elapsed() < Duration::from_secs(wait)
        && !cancel.load(Ordering::Relaxed)
    {
        thread::sleep(Duration::from_millis(150));
        r = load(home, id).ok_or("Unknown job")?;
    }
    let private = private
        || (wait > 0 && settings::read_settings(&paths.vault_root).map_or(true, |s| s.privacy));
    Ok(r.view(private, true).to_string())
}
pub fn stop(home: &Path, id: Uuid) -> Result<String, &'static str> {
    let r = load(home, id).ok_or("Unknown job")?;
    if !r.active() {
        return Ok(r.state);
    }
    File::create(dir(home, id).join("stop")).map_err(|_| "Stop failed")?;
    Ok("Stop requested".into())
}

fn local(p: &Path) -> bool {
    p.is_absolute()
        && matches!(p.components().next(),Some(Component::Prefix(prefix)) if matches!(prefix.kind(),Prefix::Disk(_)|Prefix::VerbatimDisk(_)))
}
fn key(p: &Path) -> PathBuf {
    PathBuf::from(p.to_string_lossy().to_lowercase())
}
/// Whether `p` is `parent` or lies in it. Both must come from [`folder`].
pub fn within(p: &Path, parent: &Path) -> bool {
    key(p).starts_with(key(parent))
}
pub fn folder(paths: &AppPaths, p: &Path) -> Result<PathBuf> {
    ensure!(local(p), "local drive required");
    let p = p.canonicalize()?;
    ensure!(
        local(&p) && p.parent().is_some() && p.is_dir(),
        "invalid directory"
    );
    let k = key(&p);
    ensure!(
        !k.iter().any(|part| matches!(
            part.to_str(),
            Some(".codex" | ".claude" | ".gemini" | ".ssh" | ".ai-center" | ".git")
        )),
        "private directory"
    );
    let home = key(&paths.user_home.canonicalize()?);
    if let Ok(exe) = env::current_exe()
        && let Some(parent) = exe.parent()
        && let Ok(bin) = parent.canonicalize()
    {
        ensure!(!k.starts_with(key(&bin)), "application directory");
    }
    ensure!(!home.starts_with(&k), "home directory");
    for blocked in [
        &paths.vault_root,
        &paths.codex_home,
        &paths.claude_config,
        &paths.gemini_dir,
        &paths.user_home.join(".ai-center"),
    ] {
        if let Ok(b) = blocked.canonicalize() {
            ensure!(!k.starts_with(key(&b)), "private directory")
        }
    }
    Ok(p)
}
fn git(path: &Path, args: &[&str]) -> Result<Vec<u8>> {
    let exe = crate::login::CliSearchEnv::from_system()
        .path_dirs
        .iter()
        .filter(|p| p.is_absolute())
        .map(|p| p.join("git.exe"))
        .find(|p| p.is_file())
        .context("git")?;
    let mut cmd = Command::new(exe);
    for (k, _) in env::vars_os() {
        if k.to_string_lossy().to_ascii_uppercase().starts_with("GIT_") {
            cmd.env_remove(k);
        }
    }
    cmd.current_dir(path)
        .args(["--no-optional-locks", "-c", "core.fsmonitor=false"])
        .args(args);
    process::hidden_output(&mut cmd)
}
fn validate(paths: &AppPaths, s: &Settings, p: &Path) -> Result<(PathBuf, PathBuf)> {
    ensure!(s.enabled, "disabled");
    let p = folder(paths, p)?;
    ensure!(
        s.folders
            .iter()
            .any(|a| folder(paths, Path::new(a)).is_ok_and(|a| within(&p, &a))),
        "not allowed"
    );
    let tree = String::from_utf8(git(&p, &["rev-parse", "--show-toplevel"])?)?;
    let tree = folder(paths, Path::new(tree.trim_end()))?;
    ensure!(key(&p).starts_with(key(&tree)), "not a worktree");
    Ok((p, tree))
}
pub fn delegate(
    paths: &AppPaths,
    req: Request,
    s: &Settings,
    cancel: &AtomicBool,
) -> Result<String, &'static str> {
    let home = &paths.user_home;
    if !s.enabled || s.folders.is_empty() {
        return Err(
            "In Settings > MCP turn on Let AI tools hand over work and add an allowed Git folder.",
        );
    }
    if req.task.trim().is_empty() || req.task.len() > 32768 || req.task.contains('\0') {
        return Err("Task must be 1-32768 bytes");
    }
    if env::var_os("AI_CENTER_SUPERVISED").is_some() {
        return Err("Recursive delegation denied");
    }
    let (folder, tree) =
        validate(paths, s, &req.folder).map_err(|_| "Choose an allowed local Git folder")?;
    let _lock = lock(&root(home)).map_err(|_| "Jobs unavailable")?;
    let ancestors = process::ancestor_ids().map_err(|_| "Cannot verify ancestry")?;
    let list = recent(home);
    if list
        .iter()
        .any(|r| ancestors.contains(&r.supervisor.pid) && r.supervisor.alive())
    {
        return Err("Recursive delegation denied");
    }
    let write = req.mode.as_deref() == Some("write");
    if list.iter().filter(|r| r.active()).count() >= s.limit.clamp(1, 4) {
        return Err("Concurrent job limit reached");
    }
    if write
        && list
            .iter()
            .any(|r| r.active() && r.write && key(&r.tree) == key(&tree))
    {
        return Err("Worktree already has a writer");
    }
    if cancel.load(Ordering::Relaxed) {
        return Err("Cancelled");
    }
    let id = Uuid::new_v4();
    let d = dir(home, id);
    let start = || -> Result<()> {
        fs::create_dir(&d)?;
        fsutil::atomic_write(&d.join("task.dpapi"), &dpapi::seal(req.task.as_bytes())?)?;
        let child = Command::new(env::current_exe()?)
            .args(["mcp-job", &id.to_string()])
            .creation_flags(DETACHED_PROCESS | CREATE_NEW_PROCESS_GROUP)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()?;
        let now = Utc::now();
        Record {
            id,
            agent: req.agent,
            label: mask_secrets(&req.label.unwrap_or_default())
                .chars()
                .take(60)
                .collect(),
            folder,
            tree,
            write,
            timeout: req.timeout_minutes.unwrap_or(40),
            supervisor: Identity::read(child.id()).context("supervisor")?,
            state: "queued".into(),
            started: now,
            activity: now,
            ended: None,
            reason: String::new(),
            answer: String::new(),
            files: vec![],
            count: 0,
            until: None,
        }
        .save(home)
    };
    if start().is_err() {
        let _ = fs::remove_dir_all(&d);
        return Err("Could not start supervisor");
    }
    Ok(json!({"id":id}).to_string())
}

fn command(r: &Record, d: &Path, task: String) -> Result<(Command, String)> {
    let exe = runner::resolve_cli(r.agent).context("missing CLI")?;
    let mut cmd = Command::new(&exe);
    let cwd = crate::remote::pty::shell_cwd(&r.folder).map_err(anyhow::Error::msg)?;
    cmd.current_dir(&cwd).env("AI_CENTER_SUPERVISED", "1");
    match r.agent {
        ProviderId::Codex => {
            let result = d.join("final.txt");
            if runner::is_shim(&exe) {
                ensure!(
                    [exe.as_path(), &r.folder, &result]
                        .iter()
                        .all(|p| runner::safe_shim(p)),
                    "unsafe shim"
                );
            }
            cmd.args([
                "exec",
                "--json",
                "-s",
                if r.write {
                    "workspace-write"
                } else {
                    "read-only"
                },
                "-C",
            ])
            .arg(&cwd)
            .arg("-o")
            .arg(result)
            // A complete entry: Codex rejects a bare `enabled` when none is registered.
            .args([
                "-c",
                "mcp_servers.ai-center={command='ai-center',enabled=false}",
                "-",
            ]);
            Ok((cmd, task))
        }
        ProviderId::Agy => {
            // `--print` takes the next argument as its prompt, so keep its value attached.
            // Without `--no-server` the work could run in a shared process outside our job.
            cmd.args([
                "--print=",
                "--no-server",
                "--disable-slash-commands",
                "--mode",
                if r.write { "accept-edits" } else { "plan" },
                "--sandbox",
                "--input-format",
                "stream-json",
                "--output-format",
                "stream-json",
            ]);
            Ok((
                cmd,
                format!(
                    "{}\n",
                    json!({"event":"user","message":{"content":task}})
                ),
            ))
        }
        _ => anyhow::bail!("invalid agent"),
    }
}
fn classify(text: &str) -> &'static str {
    let s = text.to_ascii_lowercase();
    let has = |patterns: &[&str]| patterns.iter().any(|p| s.contains(p));
    let status = |code: &str| {
        s.match_indices(code).any(|(i, _)| {
            let digit = |c: Option<char>| c.is_some_and(|c| c.is_ascii_alphanumeric());
            !digit(s[..i].chars().next_back()) && !digit(s[i + code.len()..].chars().next())
        })
    };
    if status("401") || has(&[
        "unauthenticated",
        "unauthorized",
        "login required",
        "not logged in",
        "sign in",
        "authentication failed",
        "please log in",
        "run agy login",
    ]) {
        "login_needed"
    } else if status("429") || has(&[
        "quota",
        "rate_limit",
        "rate limit",
        "rate-limit",
        "usage limit",
        "too many requests",
        "resource_exhausted",
    ]) {
        "no_quota"
    } else if has(&["trust", "approval", "permission denied"]) {
        "approval or trust required"
    } else {
        "CLI failed"
    }
}
fn reset(text: &str) -> DateTime<Utc> {
    let now = Utc::now();
    let s = text.to_ascii_lowercase();
    for key in [
        "reset",
        "retry after",
        "retry-after",
        "retry in",
        "try again in",
        "try again at",
    ] {
        if let Some((_, tail)) = s.rsplit_once(key) {
            let tail = tail.trim_start_matches(|c: char| !c.is_ascii_digit());
            let token = tail
                .split([' ', '"', ',', '\n', '}'])
                .next()
                .unwrap_or_default();
            if let Ok(t) = DateTime::parse_from_rfc3339(token) {
                return t.to_utc();
            }
            if let Some((h, m)) = token.split_once(':')
                && let (Ok(h), Ok(m)) = (h.parse::<u32>(), m.parse::<u32>())
            {
                use chrono::Timelike;
                let local = chrono::Local::now();
                let hour = if tail.contains("pm") {
                    h % 12 + 12
                } else if tail.contains("am") {
                    h % 12
                } else {
                    h
                };
                if let Some(at) = local
                    .with_hour(hour)
                    .and_then(|v| v.with_minute(m))
                    .and_then(|v| v.with_second(0))
                {
                    return (if at <= local {
                        at + chrono::Duration::days(1)
                    } else {
                        at
                    })
                    .to_utc();
                }
            }
            let digits = tail.bytes().take_while(u8::is_ascii_digit).count();
            if let Ok(n) = tail[..digits].parse::<i64>() {
                if n >= 1_000_000_000
                    && let Some(t) = DateTime::from_timestamp(n, 0)
                {
                    return t;
                }
                let unit = tail[digits..].trim_start().chars().next();
                let factor = match unit {
                    Some('h') => 3600,
                    Some('m') => 60,
                    Some('d') => 86400,
                    _ => 1,
                };
                return now + chrono::Duration::seconds(n.clamp(1, 604800) * factor);
            }
        }
    }
    now + chrono::Duration::minutes(30)
}

const MAX_LOG: usize = 5 * 1024 * 1024;
fn stream(
    mut reader: impl Read + Send + 'static,
    tx: std::sync::mpsc::SyncSender<(bool, Vec<u8>)>,
    stdout: bool,
) {
    thread::spawn(move || {
        let mut buf = [0; 8192];
        while let Ok(n) = reader.read(&mut buf) {
            if n == 0 || tx.send((stdout, buf[..n].to_vec())).is_err() {
                break;
            }
        }
    });
}
struct Watch(windows_sys::Win32::Foundation::HANDLE);
impl Watch {
    fn new(folder: &Path) -> Self {
        let path: Vec<_> = folder.as_os_str().encode_wide().chain([0]).collect();
        Self(unsafe {
            FindFirstChangeNotificationW(
                path.as_ptr(),
                1,
                FILE_NOTIFY_CHANGE_LAST_WRITE
                    | FILE_NOTIFY_CHANGE_FILE_NAME
                    | FILE_NOTIFY_CHANGE_DIR_NAME,
            )
        })
    }
    fn changed(&self) -> bool {
        unsafe {
            self.0 != INVALID_HANDLE_VALUE
                && WaitForSingleObject(self.0, 0) == 0
                && FindNextChangeNotification(self.0) != 0
        }
    }
}
impl Drop for Watch {
    fn drop(&mut self) {
        if self.0 != INVALID_HANDLE_VALUE {
            unsafe {
                FindCloseChangeNotification(self.0);
            }
        }
    }
}
fn bounded(buf: &mut Vec<u8>, data: &[u8]) {
    if buf.len() + data.len() > MAX_LOG {
        buf.drain(..MAX_LOG / 4);
    }
    buf.extend(data)
}
fn final_text(s: &str) -> String {
    let masked = mask_secrets(s.trim());
    let mut text: String = masked.chars().take(4000).collect();
    if text.len() < masked.len() {
        text.push_str("\n[truncated]")
    }
    text
}
fn agy_text(out: &str) -> String {
    out.lines()
        .filter_map(|line| serde_json::from_str::<serde_json::Value>(line).ok())
        .filter(|v| v["event"] == "result")
        .filter_map(|v| v["result"]["response"].as_str().map(str::to_owned))
        .next_back()
        .unwrap_or_default()
}

fn run(paths: &AppPaths, r: &mut Record) -> Result<()> {
    let home = &paths.user_home;
    let d = dir(home, r.id);
    let task = String::from_utf8(dpapi::open(&fs::read(d.join("task.dpapi"))?)?)?;
    ensure!(
        task.len() <= 32768 && (1..=240).contains(&r.timeout),
        "invalid job"
    );
    let (mut cmd, input) = command(r, &d, task)?;
    let s = settings::read_settings(&paths.vault_root)?.handoff;
    let (folder, tree) = validate(paths, &s, &r.folder)?;
    ensure!(folder == r.folder && tree == r.tree, "directory changed");
    let stop = d.join("stop");
    if stop.exists() {
        r.finish("stopped", "Stopped before launch");
        return Ok(());
    }
    // No PID-based fallback: closing the last, non-inheritable handle kills the entire tree,
    // including when the supervisor crashes.
    let job = runner::Job::new()?;
    let watch = Watch::new(&folder);
    let mut child = cmd
        .creation_flags(CREATE_NO_WINDOW | CREATE_SUSPENDED)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()?;
    #[link(name = "ntdll")]
    unsafe extern "system" {
        fn NtResumeProcess(handle: std::os::windows::io::RawHandle) -> i32;
    }
    let h = child.as_raw_handle();
    if job.assign(h).is_err() || unsafe { NtResumeProcess(h) } < 0 {
        let _ = child.kill();
        let _ = child.wait();
        anyhow::bail!("job assignment failed")
    }
    let mut stdin = child.stdin.take().unwrap();
    thread::spawn(move || {
        let _ = stdin.write_all(input.as_bytes());
    });
    let (tx, rx) = std::sync::mpsc::sync_channel(64);
    stream(child.stdout.take().unwrap(), tx.clone(), true);
    stream(child.stderr.take().unwrap(), tx, false);
    r.state = "running".into();
    r.activity = Utc::now();
    r.save(home)?;
    let start = Instant::now();
    let mut last = start;
    let mut saved = start;
    let mut out = vec![];
    let mut log = vec![];
    let mut ended = None;
    let mut status = None;
    let (timeout, stall) = durations(r.timeout);
    loop {
        if stop.exists() {
            r.finish("stopped", "Stopped by user");
            break;
        }
        if start.elapsed() >= timeout {
            r.finish("timed_out", "Time limit");
            break;
        }
        let data = rx.recv_timeout(Duration::from_millis(150));
        if watch.changed()
            || data
                .as_ref()
                .is_ok_and(|(_, b)| !b.starts_with(b"Reconnecting..."))
        {
            last = Instant::now();
            r.activity = Utc::now();
            if saved.elapsed() >= Duration::from_secs(2) {
                r.save(home)?;
                saved = last;
            }
        }
        if last.elapsed() >= stall {
            r.finish("stalled", "No output or file changes");
            break;
        }
        let closed = matches!(data, Err(std::sync::mpsc::RecvTimeoutError::Disconnected));
        if let Ok((stdout, bytes)) = data {
            if stdout {
                bounded(&mut out, &bytes)
            } else {
                bounded(&mut log, &bytes)
            }
        }
        if status.is_none() {
            status = child.try_wait()?
        }
        if status.is_some() {
            if closed || ended.get_or_insert_with(Instant::now).elapsed() > Duration::from_secs(1) {
                break;
            }
        } else if closed {
            thread::sleep(Duration::from_millis(100))
        }
    }
    job.kill();
    let _ = child.wait();
    let mut diagnostic = String::from_utf8_lossy(&log).into_owned();
    let mut cli_error = false;
    for line in String::from_utf8_lossy(&out).lines() {
        if let Ok(event) = serde_json::from_str::<serde_json::Value>(line) {
            let end = &event["result"];
            if event["event"] == "result"
                && (end["status"] == "ERROR" || end["error"].as_str().is_some_and(|e| !e.is_empty()))
            {
                cli_error = true;
                diagnostic.push_str(end["error"].as_str().unwrap_or_default());
            } else if event["is_error"] == true
                || matches!(event["type"].as_str(), Some("turn.failed" | "error"))
            {
                cli_error |= event["type"] != "error" || event["is_error"] == true;
                diagnostic.push_str(line);
            }
        } else if status.is_some_and(|s| !s.success()) {
            diagnostic.push_str(line)
        }
    }
    let result_file = d.join("final.txt");
    let mut answer = String::new();
    if r.agent == ProviderId::Agy {
        answer = agy_text(&String::from_utf8_lossy(&out))
    } else if let Ok(f) = File::open(&result_file) {
        let _ = f.take(MAX_LOG as u64).read_to_string(&mut answer);
        let _ = fs::remove_file(result_file);
    }
    if r.active() {
        let reason = classify(&diagnostic);
        if !cli_error
            && status.is_some_and(|s| s.success())
            && !answer.trim().is_empty()
        {
            r.finish("done", "Completed");
            r.answer = final_text(&answer);
        } else {
            if reason == "CLI failed" {
                r.answer = final_text(&answer)
            }
            if matches!(reason, "no_quota" | "login_needed") {
                r.until = Some(reset(&diagnostic));
                let other = if r.agent == ProviderId::Agy {
                    ProviderId::Codex
                } else {
                    ProviderId::Agy
                };
                let availability = if runner::resolve_cli(other).is_none() {
                    "not installed"
                } else if cooldown(&recent(home), other).is_some() {
                    "cooldown"
                } else {
                    "available (not probed)"
                };
                r.finish(
                    reason,
                    &format!("{reason}; {} {availability}", other.display_name()),
                );
            } else {
                r.finish("failed", reason)
            }
        }
    }
    // Never persist raw CLI streams: even JSON events can contain commands and environment values.
    let summary = format!(
        "{} started\n{} {}: {}\n{}",
        r.started,
        r.ended.unwrap_or_else(Utc::now),
        r.state,
        r.reason,
        r.answer
    );
    fsutil::atomic_write(&d.join("log.txt"), mask_secrets(&summary).as_bytes())?;
    if r.state == "stopped" {
        r.save(home)?;
    }
    if let Ok(files) = git(&tree, &["status", "--porcelain=v1", "-z", "--no-renames"]) {
        for f in files.split(|b| *b == 0).filter(|f| f.len() > 3) {
            r.count += 1;
            if r.count <= 20 {
                r.files
                    .push(mask_secrets(&String::from_utf8_lossy(&f[3..])))
            }
        }
    }
    Ok(())
}
fn durations(minutes: u64) -> (Duration, Duration) {
    #[cfg(debug_assertions)]
    match env::var("AI_CENTER_TEST_DEADLINE").as_deref() {
        Ok("stall") => return (Duration::from_secs(15), Duration::from_secs(1)),
        Ok("timeout") => return (Duration::from_secs(1), Duration::from_secs(15)),
        _ => {}
    }
    (Duration::from_secs(minutes * 60), Duration::from_secs(600))
}

pub fn supervise(id: Uuid) {
    let paths = AppPaths::from_env();
    let home = &paths.user_home;
    let mut r = {
        let Ok(_lock) = lock(&root(home)) else { return };
        let Some(r) = load(home, id) else { return };
        if r.state != "queued" || r.supervisor.pid != std::process::id() {
            return;
        }
        r
    };
    if run(&paths, &mut r).is_err() {
        r.finish(
            "failed",
            "Check allowed folder, CLI installation and sandbox",
        )
    }
    let _ = r.save(home);
}

#[cfg(test)]
pub fn samples() -> Vec<Record> {
    [
        ("running", ProviderId::Codex, "API"),
        ("done", ProviderId::Agy, "UI"),
    ]
    .into_iter()
    .map(|(state, agent, label)| {
        let now = Utc::now();
        Record {
            id: Uuid::new_v4(),
            agent,
            label: label.into(),
            folder: PathBuf::from(r"C:\Projects\Atlas"),
            tree: PathBuf::new(),
            write: false,
            timeout: 40,
            supervisor: Identity::read(std::process::id()).unwrap(),
            state: state.into(),
            started: now - chrono::Duration::seconds(42),
            activity: now,
            ended: (state == "done").then_some(now),
            reason: String::new(),
            answer: String::new(),
            files: vec![],
            count: 0,
            until: None,
        }
    })
    .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn cleanup_only_removes_finished_jobs() {
        let temp = fsutil::TestDir::new();
        let mut records = samples();
        for r in &mut records {
            r.started = Utc::now() - chrono::Duration::days(15);
            r.save(&temp.0).unwrap();
        }
        cleanup(&temp.0);
        let remaining = recent(&temp.0);
        assert_eq!(remaining.len(), 1);
        assert!(remaining[0].active());
    }
    #[test]
    fn errors_and_resets() {
        assert_eq!(classify("401: quota lookup failed"), "login_needed");
        assert_eq!(classify("approval needed"), "approval or trust required");
        assert_eq!(classify("429 rate limit"), "no_quota");
        assert_eq!(
            reset("reset_at: 2030-11-13T01:20:00Z").to_rfc3339(),
            "2030-11-13T01:20:00+00:00"
        );
        assert!((7198..=7200).contains(&(reset("retry in 2h") - Utc::now()).num_seconds()));
    }
}
