use portable_pty::{Child, CommandBuilder, MasterPty, PtySize, native_pty_system};
use std::{
    collections::VecDeque,
    io::{Read, Write},
    os::windows::ffi::{OsStrExt, OsStringExt},
    path::{Component, Path, PathBuf, Prefix},
    sync::{Arc, Mutex, atomic::{AtomicBool, Ordering}, mpsc::{self, SyncSender}},
    thread,
    time::{Duration, Instant, SystemTime},
};
use uuid::Uuid;

use crate::{providers::ProviderId, sessions::{SessionScanPaths, SessionSummary}};
use super::runner::{self, Job};

const REPLAY_BYTES: usize = 256 * 1024;
const IDLE: Duration = Duration::from_secs(30 * 60);
const TICK: Duration = Duration::from_millis(25);
const FINISHED_REPLAY: Duration = Duration::from_secs(60);
pub(super) const INPUT_FULL: &str = "Terminal input buffer is full";

fn args(tool: ProviderId, resume_id: Option<&str>) -> Result<Vec<&str>, &'static str> {
    let Some(id) = resume_id else { return Ok(Vec::new()); };
    runner::validate_id(id)?;
    let flag = match tool {
        ProviderId::Claude => "--resume",
        ProviderId::Codex => "resume",
        ProviderId::Agy => "--conversation",
    };
    Ok(vec![flag, id])
}

pub(super) fn system_cmd() -> PathBuf {
    PathBuf::from(std::env::var_os("SystemRoot").unwrap_or_else(|| r"C:\Windows".into()))
        .join("System32").join("cmd.exe")
}

pub(crate) fn shell_cwd(cwd: &Path) -> Result<PathBuf, &'static str> {
    // cmd.exe mistakes even a local \\?\ drive path for UNC and silently uses %WINDIR%.
    match cwd.components().next() {
        Some(Component::Prefix(prefix)) if matches!(prefix.kind(), Prefix::VerbatimDisk(_)) => {
            let wide: Vec<_> = cwd.as_os_str().encode_wide().collect();
            Ok(std::ffi::OsString::from_wide(&wide[4..]).into())
        }
        Some(Component::Prefix(prefix)) if matches!(prefix.kind(), Prefix::Disk(_)) => Ok(cwd.into()),
        _ => Err("Command shims need a local drive letter for the working directory"),
    }
}

#[derive(Clone, Debug, serde::Serialize)]
pub(super) struct Info {
    tool: ProviderId,
    cwd: PathBuf,
    resume_id: Option<String>,
    instance: Option<Uuid>,
}

pub struct Terminal {
    pub id: Uuid,
    pub(super) info: Info,
    key: Option<String>,
    started: SystemTime,
    closing: AtomicBool,
    output: Mutex<Output>,
    input: SyncSender<Vec<u8>>,
    resize: Mutex<Option<PtySize>>,
}

struct Output {
    bytes: VecDeque<u8>,
    end: u64,
    last_output: Instant,
    clients: usize,
    finished: Option<Instant>,
}

impl Terminal {
    pub(super) fn launch(tool: ProviderId, cwd: PathBuf, session: Option<&SessionSummary>, paths: &SessionScanPaths) -> Result<Arc<Self>, String> {
        let exe = runner::resolve_cli(tool).ok_or("CLI executable not found")?;
        let resume_id = session.map(|s| s.id.clone());
        let instance = session.and_then(|s| s.instance);
        let key = resume_id.as_deref().map(|id| runner::session_key(tool, instance, id));
        let shim = runner::is_shim(&exe);
        let mut cmd = if shim {
            if !runner::safe_shim(&exe) { return Err("unsafe command shim".into()); }
            // CALL keeps the quoted shim path intact after cmd.exe consumes /c.
            let mut cmd = CommandBuilder::new(system_cmd());
            cmd.args(["/d", "/v:off", "/c", "call"]);
            cmd.arg(exe);
            cmd
        } else {
            CommandBuilder::new(exe)
        };
        cmd.args(args(tool, resume_id.as_deref())?);
        if shim { cmd.cwd(shell_cwd(&cwd)?); } else { cmd.cwd(&cwd); }
        if let Some((key, path)) = runner::scoped_config(tool, paths, instance)? {
            for key in runner::SCOPED_ENV_REMOVE { cmd.env_remove(key); }
            cmd.env(key, path);
        }
        Self::spawn(cmd, Info { tool, cwd, resume_id, instance }, key).map_err(|e| format!("ConPTY: {e}"))
    }

    fn spawn(cmd: CommandBuilder, info: Info, key: Option<String>) -> anyhow::Result<Arc<Self>> {
        let pair = native_pty_system().openpty(PtySize { cols: 120, rows: 32, ..PtySize::default() })?;
        let mut reader = pair.master.try_clone_reader()?;
        let mut writer = pair.master.take_writer()?;
        let job = Job::new()?;
        let started = SystemTime::now();
        let mut child = pair.slave.spawn_command(cmd)?;
        let assigned = child.as_raw_handle().ok_or_else(|| anyhow::anyhow!("missing child handle"))
            .and_then(|handle| job.assign(handle).map_err(Into::into));
        if let Err(error) = assigned {
            let _ = child.kill();
            let _ = child.wait();
            return Err(error);
        }
        drop(pair.slave);
        let (input, queued) = mpsc::sync_channel::<Vec<u8>>(16);
        let terminal = Arc::new(Self {
            id: Uuid::new_v4(), info, key, started, closing: AtomicBool::new(false),
            output: Mutex::new(Output { bytes: VecDeque::new(), end: 0, last_output: Instant::now(), clients: 0, finished: None }),
            input, resize: Mutex::new(None),
        });
        let output = terminal.clone();
        let reader = thread::spawn(move || {
            let mut chunk = [0; 8192];
            while let Ok(n) = reader.read(&mut chunk) {
                if n == 0 { break; }
                let mut out = output.output.lock().unwrap();
                let excess = (out.bytes.len() + n).saturating_sub(REPLAY_BYTES);
                out.bytes.drain(..excess);
                out.bytes.extend(&chunk[..n]);
                out.end += n as u64;
                out.last_output = Instant::now();
            }
        });
        let input_terminal = Arc::downgrade(&terminal);
        thread::spawn(move || loop {
            if input_terminal.upgrade().is_none_or(|pty| pty.is_closing()) { break; }
            match queued.recv_timeout(TICK) {
                Ok(bytes) => if writer.write_all(&bytes).is_err() { break; },
                Err(mpsc::RecvTimeoutError::Timeout) => {},
                Err(mpsc::RecvTimeoutError::Disconnected) => break,
            }
        });
        let running = terminal.clone();
        thread::spawn(move || {
            running.monitor(&job, child.as_mut(), pair.master.as_ref());
            drop(pair.master); // Close the pseudo console while the output reader is still draining.
            let _ = reader.join();
            running.output.lock().unwrap().finished = Some(Instant::now());
        });
        Ok(terminal)
    }

    fn monitor(&self, job: &Job, child: &mut (dyn Child + Send + Sync), master: &dyn MasterPty) {
        loop {
            let idle = {
                let out = self.output.lock().unwrap();
                out.clients == 0 && out.last_output.elapsed() >= IDLE
            };
            if idle || self.is_closing() || !matches!(child.try_wait(), Ok(None)) { break; }
            let size = self.resize.lock().unwrap().take();
            if let Some(size) = size { let _ = master.resize(size); }
            thread::sleep(TICK);
        }
        self.kill();
        job.kill();
        let _ = child.wait();
    }

    pub(super) fn holds(&self, summary: &SessionSummary, key: &str) -> bool {
        if summary.origin.is_some() { return false; }
        if !self.is_live() { return false; }
        if let Some(resumed) = &self.key { return resumed == key; }
        // A new session has no CLI id until its transcript exists.
        self.info.tool == summary.tool && self.info.instance == summary.instance
            && summary.project_dir.as_deref().is_some_and(|dir| Path::new(dir).canonicalize().is_ok_and(|dir| dir == self.info.cwd))
            && (summary.started.is_some_and(|t| SystemTime::from(t) >= self.started)
                || summary.log_path.as_ref().and_then(|p| std::fs::metadata(p).ok())
                    .and_then(|m| m.created().ok()).is_some_and(|t| t >= self.started))
    }

    pub(super) fn is_live(&self) -> bool { self.output.lock().unwrap().finished.is_none() }
    pub(super) fn expired(&self) -> bool {
        self.output.lock().unwrap().finished.is_some_and(|end| end.elapsed() >= FINISHED_REPLAY)
    }
    pub(super) fn is_closing(&self) -> bool { self.closing.load(Ordering::Relaxed) }
    pub(super) fn kill(&self) { self.closing.store(true, Ordering::Relaxed); }

    pub(super) fn input(&self, bytes: &[u8]) -> Result<(), &'static str> {
        if self.is_closing() { return Err("Terminal is closed"); }
        self.input.try_send(bytes.to_vec()).map_err(|e| match e {
            mpsc::TrySendError::Full(_) => INPUT_FULL,
            mpsc::TrySendError::Disconnected(_) => "Terminal is closed",
        })
    }

    pub(super) fn resize(&self, cols: u16, rows: u16) {
        *self.resize.lock().unwrap() = Some(PtySize { cols, rows, ..PtySize::default() });
    }

    pub(super) fn attach(self: &Arc<Self>, offset: Option<u64>) -> Replay {
        let mut out = self.output.lock().unwrap();
        out.clients += 1;
        Replay { terminal: self.clone(), offset }
    }

    #[cfg(test)]
    pub(super) fn test_cmd(session: &SessionSummary) -> Arc<Self> {
        let mut cmd = CommandBuilder::new(system_cmd());
        cmd.args(["/d", "/q"]);
        let cwd = Path::new(session.project_dir.as_deref().unwrap()).canonicalize().unwrap();
        cmd.cwd(shell_cwd(&cwd).unwrap());
        Self::spawn(cmd, Info {
            tool: session.tool, cwd, resume_id: Some(session.id.clone()), instance: None,
        }, Some(runner::session_key(session.tool, None, &session.id))).unwrap()
    }
}

pub(super) struct Replay {
    terminal: Arc<Terminal>,
    offset: Option<u64>,
}

impl Replay {
    pub(super) fn read(&mut self) -> (Vec<u8>, u64, bool) {
        let out = self.terminal.output.lock().unwrap();
        let start = out.end - out.bytes.len() as u64;
        let offset = self.offset.unwrap_or(start).clamp(start, out.end);
        let bytes = out.bytes.iter().skip((offset - start) as usize).take(8192).copied().collect::<Vec<_>>();
        let next = offset + bytes.len() as u64;
        self.offset = Some(next);
        (bytes, next, out.finished.is_some() && next == out.end)
    }
}

impl Drop for Replay {
    fn drop(&mut self) {
        let mut out = self.terminal.output.lock().unwrap();
        out.clients -= 1;
        if out.clients == 0 { out.last_output = Instant::now(); }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn interactive_argv() {
        for (tool, flag) in [(ProviderId::Claude, "--resume"), (ProviderId::Codex, "resume"), (ProviderId::Agy, "--conversation")] {
            assert!(args(tool, None).unwrap().is_empty());
            assert_eq!(args(tool, Some("abc-123")).unwrap(), [flag, "abc-123"]);
            for bad in ["--help", "a & b", "abc\n", " abc", ""] {
                assert!(args(tool, Some(bad)).is_err());
            }
        }
    }

}
