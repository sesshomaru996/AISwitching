use crate::{
    fsutil, logs,
    providers::{Claude, Codex, Provider, ProviderId, Snapshot},
};
use anyhow::{Context, Result, anyhow};
use eframe::egui;
use std::{
    env,
    ffi::OsString,
    fs,
    io::{BufRead, BufReader},
    os::windows::{ffi::OsStringExt, process::CommandExt},
    path::{Path, PathBuf},
    process::{Child, Command, Stdio},
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering},
    },
    thread,
    time::{Duration, Instant},
};
use uuid::Uuid;

pub const LOGIN_TIMEOUT: Duration = Duration::from_secs(10 * 60);
pub const CREATE_NO_WINDOW: u32 = 0x0800_0000;
pub const CREATE_NEW_CONSOLE: u32 = 0x0000_0010;
const MAX_OUTPUT_LINES: usize = 100;

#[derive(Clone, Debug, Default)]
pub struct CliSearchEnv {
    pub path_dirs: Vec<PathBuf>,
    pub local_appdata: Option<PathBuf>,
    pub appdata: Option<PathBuf>,
    pub userprofile: Option<PathBuf>,
}

impl CliSearchEnv {
    pub fn from_system() -> Self {
        // Windows gives a running program the PATH from when it started. Reading the
        // saved one as well finds tools installed since then without a restart.
        let mut path_dirs: Vec<PathBuf> = Vec::new();
        for value in env::var_os("PATH").into_iter().chain(saved_paths()) {
            for dir in env::split_paths(&value) {
                if !path_dirs.contains(&dir) {
                    path_dirs.push(dir);
                }
            }
        }
        let local_appdata = env::var_os("LOCALAPPDATA")
            .filter(|v| !v.is_empty())
            .map(PathBuf::from);
        let appdata = env::var_os("APPDATA")
            .filter(|v| !v.is_empty())
            .map(PathBuf::from);
        let userprofile = env::var_os("USERPROFILE")
            .filter(|v| !v.is_empty())
            .map(PathBuf::from);
        Self {
            path_dirs,
            local_appdata,
            appdata,
            userprofile,
        }
    }
}

/// The user and machine PATH in the registry, with variables expanded.
fn saved_paths() -> Vec<OsString> {
    use windows_sys::Win32::{
        Foundation::{ERROR_MORE_DATA, ERROR_SUCCESS},
        System::Registry::{HKEY_CURRENT_USER, HKEY_LOCAL_MACHINE, RRF_RT_REG_SZ, RegGetValueW},
    };
    let wide = |s: &str| s.encode_utf16().chain([0]).collect::<Vec<u16>>();
    [
        (HKEY_LOCAL_MACHINE, r"SYSTEM\CurrentControlSet\Control\Session Manager\Environment"),
        (HKEY_CURRENT_USER, "Environment"),
    ]
    .into_iter()
    .filter_map(|(root, key)| {
        let (key, name) = (wide(key), wide("Path"));
        let mut buf = vec![0u16; 4096];
        loop {
            let mut bytes = (buf.len() * 2) as u32;
            let status = unsafe {
                RegGetValueW(
                    root,
                    key.as_ptr(),
                    name.as_ptr(),
                    RRF_RT_REG_SZ,
                    std::ptr::null_mut(),
                    buf.as_mut_ptr().cast(),
                    &mut bytes,
                )
            };
            if status == ERROR_MORE_DATA && buf.len() < 1 << 17 {
                buf.resize(buf.len() * 2, 0);
                continue;
            }
            if status != ERROR_SUCCESS {
                return None;
            }
            let end = buf.iter().position(|c| *c == 0).unwrap_or(buf.len());
            return Some(OsString::from_wide(&buf[..end]));
        }
    })
    .collect()
}

fn find_in_dir(dir: &Path, names: &[&str]) -> Option<PathBuf> {
    if !dir.is_dir() {
        return None;
    }
    for name in names {
        let candidate = dir.join(name);
        if candidate.is_file() {
            return Some(candidate);
        }
    }
    None
}

pub fn find_codex_cli(env: &CliSearchEnv) -> Option<PathBuf> {
    for dir in &env.path_dirs {
        if dir.is_absolute()
            && let Some(found) = find_in_dir(dir, &["codex.exe", "codex.cmd", "codex.bat"]) {
                return Some(found);
            }
    }
    if let Some(local) = &env.local_appdata {
        let bin_root = local.join("OpenAI").join("Codex").join("bin");
        if let Ok(entries) = fs::read_dir(&bin_root) {
            let mut dirs: Vec<PathBuf> = entries
                .filter_map(Result::ok)
                .filter(|e| e.file_type().is_ok_and(|t| t.is_dir()))
                .map(|e| e.path())
                .collect();
            dirs.sort();
            dirs.reverse();
            for dir in dirs {
                let candidate = dir.join("codex.exe");
                if candidate.is_file() {
                    return Some(candidate);
                }
            }
        }
    }
    if let Some(appdata) = &env.appdata {
        let npm_dir = appdata.join("npm");
        if let Some(found) = find_in_dir(&npm_dir, &["codex.cmd", "codex.exe", "codex.bat"]) {
            return Some(found);
        }
    }
    None
}

pub fn find_claude_cli(env: &CliSearchEnv) -> Option<PathBuf> {
    for dir in &env.path_dirs {
        if dir.is_absolute()
            && let Some(found) = find_in_dir(dir, &["claude.exe", "claude.cmd", "claude.bat"]) {
                return Some(found);
            }
    }
    if let Some(profile) = &env.userprofile {
        let local_bin = profile.join(".local").join("bin");
        if let Some(found) = find_in_dir(&local_bin, &["claude.exe", "claude.cmd", "claude.bat"]) {
            return Some(found);
        }
    }
    if let Some(appdata) = &env.appdata {
        let npm_dir = appdata.join("npm");
        if let Some(found) = find_in_dir(&npm_dir, &["claude.cmd", "claude.exe", "claude.bat"]) {
            return Some(found);
        }
    }
    None
}

pub fn find_agy_cli(env: &CliSearchEnv) -> Option<PathBuf> {
    let names = ["agy.exe", "agy.cmd", "agy.bat"];
    env.path_dirs
        .iter()
        .filter(|dir| dir.is_absolute())
        .find_map(|dir| find_in_dir(dir, &names))
        .or_else(|| find_in_dir(&env.local_appdata.as_ref()?.join("agy").join("bin"), &names))
}

pub fn find_cli(provider: ProviderId, env: &CliSearchEnv) -> Option<PathBuf> {
    match provider {
        ProviderId::Codex => find_codex_cli(env),
        ProviderId::Claude => find_claude_cli(env),
        ProviderId::Agy => find_agy_cli(env),
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LoginMode {
    CodexBrowser,
    CodexDeviceAuth,
    ClaudeAuthLogin,
    ClaudeInteractiveFallback,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct IsolatedLoginSpec {
    pub program: PathBuf,
    pub args: Vec<String>,
    pub env_set: Vec<(String, String)>,
    pub env_remove: Vec<String>,
    pub pre_files: Vec<(PathBuf, Vec<u8>)>,
    pub creation_flags: u32,
}

pub fn build_isolated_login_spec(
    mode: LoginMode,
    cli_path: &Path,
    temp_dir: &Path,
) -> IsolatedLoginSpec {
    let raw_args: Vec<String> = match mode {
        LoginMode::CodexBrowser => vec!["login".into()],
        LoginMode::CodexDeviceAuth => vec!["login".into(), "--device-auth".into()],
        LoginMode::ClaudeAuthLogin => vec!["auth".into(), "login".into()],
        LoginMode::ClaudeInteractiveFallback => Vec::new(),
    };

    let is_batch = cli_path
        .extension()
        .and_then(|e| e.to_str())
        .is_some_and(|e| e.eq_ignore_ascii_case("cmd") || e.eq_ignore_ascii_case("bat"));

    let (program, args) = if is_batch {
        let mut cmd_args = vec![
            "/C".to_owned(),
            cli_path.to_string_lossy().into_owned(),
        ];
        cmd_args.extend(raw_args);
        (PathBuf::from("cmd.exe"), cmd_args)
    } else {
        (cli_path.to_path_buf(), raw_args)
    };

    let temp_str = temp_dir.to_string_lossy().into_owned();
    let (env_set, env_remove, pre_files, creation_flags) = match mode {
        LoginMode::CodexBrowser | LoginMode::CodexDeviceAuth => (
            vec![("CODEX_HOME".into(), temp_str)],
            Vec::new(),
            vec![(
                temp_dir.join("config.toml"),
                b"cli_auth_credentials_store = \"file\"\n".to_vec(),
            )],
            CREATE_NO_WINDOW,
        ),
        LoginMode::ClaudeAuthLogin => (
            vec![("CLAUDE_CONFIG_DIR".into(), temp_str)],
            Vec::new(),
            Vec::new(),
            CREATE_NO_WINDOW,
        ),
        LoginMode::ClaudeInteractiveFallback => (
            vec![("CLAUDE_CONFIG_DIR".into(), temp_str)],
            Vec::new(),
            Vec::new(),
            CREATE_NEW_CONSOLE,
        ),
    };

    IsolatedLoginSpec {
        program,
        args,
        env_set,
        env_remove,
        pre_files,
        creation_flags,
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct DeviceAuthInfo {
    pub url: Option<String>,
    pub code: Option<String>,
}

pub fn strip_ansi(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    let mut chars = input.chars().peekable();
    while let Some(ch) = chars.next() {
        if ch == '\x1b' {
            if chars.peek() == Some(&'[') {
                chars.next();
                for c in chars.by_ref() {
                    if ('@'..='~').contains(&c) {
                        break;
                    }
                }
            } else if chars.peek() == Some(&']') {
                chars.next();
                while let Some(c) = chars.next() {
                    if c == '\x07' {
                        break;
                    }
                    if c == '\x1b' && chars.peek() == Some(&'\\') {
                        chars.next();
                        break;
                    }
                }
            }
            continue;
        }
        if ch != '\r' {
            out.push(ch);
        }
    }
    out
}

pub fn extract_device_auth_info(output: &str) -> DeviceAuthInfo {
    let clean = strip_ansi(output);
    let mut info = DeviceAuthInfo::default();

    for token in clean.split_whitespace() {
        let trimmed = token.trim_matches(|c: char| matches!(c, '"' | '\'' | ',' | '.' | ')' | '(' | '<' | '>'));
        if info.url.is_none()
            && (trimmed.starts_with("https://") || trimmed.starts_with("http://"))
        {
            info.url = Some(trimmed.to_owned());
        }
        if info.code.is_none() && is_device_code_token(trimmed) {
            info.code = Some(trimmed.to_owned());
        }
    }

    info
}

fn is_device_code_token(tok: &str) -> bool {
    let parts: Vec<&str> = tok.split('-').collect();
    if parts.len() != 2 {
        return false;
    }
    let (a, b) = (parts[0], parts[1]);
    (3..=6).contains(&a.len())
        && (3..=6).contains(&b.len())
        && a.chars().all(|c| c.is_ascii_uppercase() || c.is_ascii_digit())
        && b.chars().all(|c| c.is_ascii_uppercase() || c.is_ascii_digit())
}

pub fn is_claude_auth_subcommand_unsupported(exit_code: Option<i32>, output: &str) -> bool {
    if exit_code == Some(0) {
        return false;
    }
    let lower = strip_ansi(output).to_ascii_lowercase();
    lower.contains("unknown command")
        || lower.contains("unknown subcommand")
        || lower.contains("unrecognized")
        || lower.contains("too many arguments")
        || lower.contains("unexpected argument")
        || lower.contains("invalid command")
        || lower.contains("did you mean")
        || (lower.contains("error:") && lower.contains("auth"))
}

pub fn capture_from_temp_dir(
    provider: ProviderId,
    temp_dir: &Path,
    process_exited: bool,
) -> Result<Option<Snapshot>> {
    match provider {
        ProviderId::Codex => {
            let codex = Codex(temp_dir.to_path_buf());
            match codex.capture_optional() {
                Ok(snap) => Ok(snap),
                Err(_) if !process_exited => Ok(None),
                Err(err) => Err(err),
            }
        }
        ProviderId::Claude => {
            let claude = Claude {
                config: temp_dir.to_path_buf(),
                home: temp_dir.to_path_buf(),
            };
            match claude.capture_optional() {
                Ok(Some(Snapshot::Claude { credentials, account })) => {
                    if account.is_some() || process_exited {
                        Ok(Some(Snapshot::Claude {
                            credentials,
                            account,
                        }))
                    } else {
                        Ok(None)
                    }
                }
                Ok(other) => Ok(other),
                Err(_) if !process_exited => Ok(None),
                Err(err) => Err(err),
            }
        }
        ProviderId::Agy => Ok(None),
    }
}

struct TempDirGuard(PathBuf);

impl Drop for TempDirGuard {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

#[derive(Clone)]
pub enum LoginState {
    Running {
        phase: String,
        output_lines: Vec<String>,
        device_auth: DeviceAuthInfo,
        started_at: Instant,
        interactive_fallback: bool,
    },
    Succeeded {
        provider: ProviderId,
        snapshot: Snapshot,
    },
    Cancelled,
    Failed(String),
}

pub struct LoginSession {
    state: Arc<Mutex<LoginState>>,
    cancel: Arc<AtomicBool>,
}

impl LoginSession {
    pub fn start(provider: ProviderId, mode: LoginMode, ctx: egui::Context) -> Result<Self> {
        let env = CliSearchEnv::from_system();
        let cli_path = match provider {
            ProviderId::Codex => find_codex_cli(&env).ok_or_else(|| {
                anyhow!(crate::i18n::t("login.codex_missing"))
            })?,
            ProviderId::Claude => find_claude_cli(&env).ok_or_else(|| {
                anyhow!(crate::i18n::t("login.claude_missing"))
            })?,
            ProviderId::Agy => {
                anyhow::bail!(crate::i18n::t("login.agy"));
            }
        };

        let temp_dir = env::temp_dir().join(format!("aiswitching-login-{}", Uuid::new_v4()));
        fs::create_dir_all(&temp_dir).context(crate::i18n::t("login.temp"))?;

        let initial_spec = build_isolated_login_spec(mode, &cli_path, &temp_dir);
        for (path, bytes) in &initial_spec.pre_files {
            fsutil::atomic_write(path, bytes)?;
        }

        let initial_phase = match mode {
            LoginMode::CodexBrowser => {
                crate::i18n::t("login.browser")
            }
            LoginMode::CodexDeviceAuth => {
                crate::i18n::t("login.device")
            }
            LoginMode::ClaudeAuthLogin => {
                crate::i18n::t("login.claude")
            }
            LoginMode::ClaudeInteractiveFallback => {
                crate::i18n::t("login.interactive")
            }
        }
        .to_owned();

        let state = Arc::new(Mutex::new(LoginState::Running {
            phase: initial_phase,
            output_lines: Vec::new(),
            device_auth: DeviceAuthInfo::default(),
            started_at: Instant::now(),
            interactive_fallback: mode == LoginMode::ClaudeInteractiveFallback,
        }));
        let cancel = Arc::new(AtomicBool::new(false));

        let state_bg = Arc::clone(&state);
        let cancel_bg = Arc::clone(&cancel);
        thread::Builder::new()
            .name(format!("aiswitching-login-{}", provider.slug()))
            .spawn(move || {
                run_login_worker(
                    provider,
                    mode,
                    cli_path,
                    TempDirGuard(temp_dir),
                    initial_spec,
                    state_bg,
                    cancel_bg,
                    ctx,
                );
            })
            .context(crate::i18n::t("login.thread"))?;

        Ok(Self { state, cancel })
    }

    pub fn cancel(&self) {
        self.cancel.store(true, Ordering::SeqCst);
    }

    pub fn snapshot_state(&self) -> LoginState {
        self.state.lock().unwrap().clone()
    }
}

#[allow(clippy::too_many_arguments)]
fn run_login_worker(
    provider: ProviderId,
    mut mode: LoginMode,
    cli_path: PathBuf,
    temp_guard: TempDirGuard,
    mut spec: IsolatedLoginSpec,
    state: Arc<Mutex<LoginState>>,
    cancel: Arc<AtomicBool>,
    ctx: egui::Context,
) {
    let temp_dir = temp_guard.0.clone();
    let started_at = Instant::now();

    let mut child = match spawn_spec(&spec) {
        Ok(c) => c,
        Err(err) => {
            *state.lock().unwrap() =
                LoginState::Failed(tr!("login.start", err = format!("{err:#}")));
            ctx.request_repaint();
            return;
        }
    };

    attach_pipe_readers(&mut child, &state, &ctx);

    loop {
        if cancel.load(Ordering::SeqCst) {
            kill_child_tree(&mut child);
            *state.lock().unwrap() = LoginState::Cancelled;
            ctx.request_repaint();
            return;
        }

        if started_at.elapsed() >= LOGIN_TIMEOUT {
            kill_child_tree(&mut child);
            *state.lock().unwrap() =
                LoginState::Failed(crate::i18n::t("login.timeout").into());
            ctx.request_repaint();
            return;
        }

        let exited_status = match child.try_wait() {
            Ok(st) => st,
            Err(err) => {
                kill_child_tree(&mut child);
                *state.lock().unwrap() =
                    LoginState::Failed(tr!("login.monitor", err = err));
                ctx.request_repaint();
                return;
            }
        };
        let exited = exited_status.is_some();

        match capture_from_temp_dir(provider, &temp_dir, exited) {
            Ok(Some(snapshot)) => {
                if !exited {
                    let wait_deadline = Instant::now() + Duration::from_millis(1200);
                    while Instant::now() < wait_deadline {
                        if matches!(child.try_wait(), Ok(Some(_))) {
                            break;
                        }
                        thread::sleep(Duration::from_millis(100));
                    }
                    if !matches!(child.try_wait(), Ok(Some(_))) {
                        kill_child_tree(&mut child);
                    }
                }
                *state.lock().unwrap() = LoginState::Succeeded { provider, snapshot };
                ctx.request_repaint();
                return;
            }
            Ok(None) => {}
            Err(err) if exited => {
                *state.lock().unwrap() = LoginState::Failed(tr!("login.read", err = format!("{err:#}")));
                ctx.request_repaint();
                return;
            }
            Err(_) => {}
        }

        if let Some(status) = exited_status {
            let output_text = {
                let guard = state.lock().unwrap();
                match &*guard {
                    LoginState::Running { output_lines, .. } => output_lines.join("\n"),
                    _ => String::new(),
                }
            };

            if provider == ProviderId::Claude
                && mode == LoginMode::ClaudeAuthLogin
                && is_claude_auth_subcommand_unsupported(status.code(), &output_text)
            {
                mode = LoginMode::ClaudeInteractiveFallback;
                spec = build_isolated_login_spec(mode, &cli_path, &temp_dir);
                match spawn_spec(&spec) {
                    Ok(next_child) => {
                        child = next_child;
                        if let Ok(mut guard) = state.lock()
                            && let LoginState::Running {
                                phase,
                                interactive_fallback,
                                ..
                            } = &mut *guard
                            {
                                *phase = crate::i18n::t("login.fallback").into();
                                *interactive_fallback = true;
                            }
                        ctx.request_repaint();
                        thread::sleep(Duration::from_millis(250));
                        continue;
                    }
                    Err(err) => {
                        *state.lock().unwrap() = LoginState::Failed(tr!("login.fallback_error", err = format!("{err:#}")));
                        ctx.request_repaint();
                        return;
                    }
                }
            }

            let detail = output_text
                .lines()
                .rev()
                .find(|l| !l.trim().is_empty())
                .map(|l| format!(" ({l})"))
                .unwrap_or_default();
            let code_label = status
                .code()
                .map(|c| tr!("login.code", c = c))
                .unwrap_or_else(|| crate::i18n::t("login.unknown_code").into());
            *state.lock().unwrap() = LoginState::Failed(tr!("login.incomplete", code_label = code_label, detail = detail));
            ctx.request_repaint();
            return;
        }

        thread::sleep(Duration::from_millis(250));
    }
}

fn spawn_spec(spec: &IsolatedLoginSpec) -> Result<Child> {
    let mut cmd = Command::new(&spec.program);
    cmd.args(&spec.args);
    for (k, v) in &spec.env_set {
        cmd.env(k, v);
    }
    for k in &spec.env_remove {
        cmd.env_remove(k);
    }
    cmd.creation_flags(spec.creation_flags);

    if spec.creation_flags == CREATE_NEW_CONSOLE {
        cmd.stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null());
    } else {
        cmd.stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
    }

    cmd.spawn()
        .with_context(|| tr!("login.launch", program = spec.program.display()))
}

fn attach_pipe_readers(child: &mut Child, state: &Arc<Mutex<LoginState>>, ctx: &egui::Context) {
    if let Some(stdout) = child.stdout.take() {
        spawn_stream_reader(stdout, Arc::clone(state), ctx.clone());
    }
    if let Some(stderr) = child.stderr.take() {
        spawn_stream_reader(stderr, Arc::clone(state), ctx.clone());
    }
}

fn spawn_stream_reader<R: std::io::Read + Send + 'static>(
    reader: R,
    state: Arc<Mutex<LoginState>>,
    ctx: egui::Context,
) {
    thread::spawn(move || {
        let buf = BufReader::new(reader);
        for line in buf.lines().map_while(Result::ok) {
            let clean = strip_ansi(&line);
            let masked = logs::mask_secrets(&clean);
            let extracted = extract_device_auth_info(&clean);
            if let Ok(mut guard) = state.lock()
                && let LoginState::Running {
                    output_lines,
                    device_auth,
                    ..
                } = &mut *guard
                {
                    if output_lines.len() >= MAX_OUTPUT_LINES {
                        output_lines.remove(0);
                    }
                    if !masked.trim().is_empty() {
                        output_lines.push(masked);
                    }
                    if device_auth.url.is_none() {
                        device_auth.url = extracted.url;
                    }
                    if device_auth.code.is_none() {
                        device_auth.code = extracted.code;
                    }
                }
            ctx.request_repaint();
        }
    });
}

fn kill_child_tree(child: &mut Child) {
    let pid = child.id();
    let _ = Command::new("taskkill")
        .args(["/PID", &pid.to_string(), "/T", "/F"])
        .creation_flags(CREATE_NO_WINDOW)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status();
    let _ = child.kill();
    let _ = child.wait();
}

#[cfg(test)]
impl LoginSession {
    pub fn fixture() -> Self {
        Self {
            cancel: Default::default(),
            state: Arc::new(Mutex::new(LoginState::Running {
                phase: crate::i18n::t("ui.pending").into(),
                output_lines: vec![],
                device_auth: DeviceAuthInfo {
                    url: Some("https://example.test/device".into()),
                    code: Some("ABCD-1234".into()),
                },
                started_at: Instant::now(),
                interactive_fallback: false,
            })),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fsutil::TestDir;

    #[test]
    fn builds_isolated_login_specs_for_codex_and_claude() {
        let temp = PathBuf::from(r"C:\Temp\iso-login-test");

        let codex_browser =
            build_isolated_login_spec(LoginMode::CodexBrowser, Path::new(r"C:\bin\codex.exe"), &temp);
        assert_eq!(codex_browser.program, PathBuf::from(r"C:\bin\codex.exe"));
        assert_eq!(codex_browser.args, vec!["login"]);
        assert_eq!(
            codex_browser.env_set,
            vec![("CODEX_HOME".into(), r"C:\Temp\iso-login-test".into())]
        );
        assert_eq!(codex_browser.creation_flags, CREATE_NO_WINDOW);
        assert_eq!(
            codex_browser.pre_files,
            vec![(
                temp.join("config.toml"),
                b"cli_auth_credentials_store = \"file\"\n".to_vec()
            )]
        );

        let codex_device = build_isolated_login_spec(
            LoginMode::CodexDeviceAuth,
            Path::new(r"C:\npm\codex.cmd"),
            &temp,
        );
        assert_eq!(codex_device.program, PathBuf::from("cmd.exe"));
        assert_eq!(
            codex_device.args,
            vec!["/C", r"C:\npm\codex.cmd", "login", "--device-auth"]
        );
        assert_eq!(codex_device.creation_flags, CREATE_NO_WINDOW);

        let claude_auth = build_isolated_login_spec(
            LoginMode::ClaudeAuthLogin,
            Path::new(r"C:\bin\claude.exe"),
            &temp,
        );
        assert_eq!(claude_auth.program, PathBuf::from(r"C:\bin\claude.exe"));
        assert_eq!(claude_auth.args, vec!["auth", "login"]);
        assert_eq!(
            claude_auth.env_set,
            vec![("CLAUDE_CONFIG_DIR".into(), r"C:\Temp\iso-login-test".into())]
        );
        assert_eq!(claude_auth.creation_flags, CREATE_NO_WINDOW);

        let claude_fallback = build_isolated_login_spec(
            LoginMode::ClaudeInteractiveFallback,
            Path::new(r"C:\npm\claude.cmd"),
            &temp,
        );
        assert_eq!(claude_fallback.program, PathBuf::from("cmd.exe"));
        assert_eq!(claude_fallback.args, vec!["/C", r"C:\npm\claude.cmd"]);
        assert_eq!(claude_fallback.creation_flags, CREATE_NEW_CONSOLE);
    }

    #[test]
    fn finds_codex_and_claude_cli_from_fake_search_env() {
        let root = TestDir::new();
        let local_appdata = root.0.join("local");
        let appdata = root.0.join("roaming");
        let userprofile = root.0.join("home");

        let codex_bin = local_appdata.join("OpenAI").join("Codex").join("bin").join("1.2.3");
        fs::create_dir_all(&codex_bin).unwrap();
        let codex_exe = codex_bin.join("codex.exe");
        fs::write(&codex_exe, b"").unwrap();

        let npm_dir = appdata.join("npm");
        fs::create_dir_all(&npm_dir).unwrap();
        fs::write(npm_dir.join("codex.cmd"), b"").unwrap();
        let claude_cmd = npm_dir.join("claude.cmd");
        fs::write(&claude_cmd, b"").unwrap();

        let env = CliSearchEnv {
            path_dirs: Vec::new(),
            local_appdata: Some(local_appdata.clone()),
            appdata: Some(appdata.clone()),
            userprofile: Some(userprofile.clone()),
        };

        assert_eq!(find_codex_cli(&env), Some(codex_exe));
        assert_eq!(find_claude_cli(&env), Some(claude_cmd));

        let local_bin = userprofile.join(".local").join("bin");
        fs::create_dir_all(&local_bin).unwrap();
        let claude_exe = local_bin.join("claude.exe");
        fs::write(&claude_exe, b"").unwrap();
        assert_eq!(find_claude_cli(&env), Some(claude_exe));
    }

    #[test]
    fn finds_agy_in_path_then_in_its_install_folder() {
        let root = TestDir::new();
        let install = root.0.join("local").join("agy").join("bin");
        let on_path = root.0.join("tools");
        fs::create_dir_all(&install).unwrap();
        fs::create_dir_all(&on_path).unwrap();
        let env = CliSearchEnv {
            path_dirs: vec![on_path.clone()],
            local_appdata: Some(root.0.join("local")),
            ..Default::default()
        };
        assert_eq!(find_agy_cli(&env), None);
        fs::write(install.join("agy.exe"), b"").unwrap();
        assert_eq!(find_agy_cli(&env), Some(install.join("agy.exe")));
        fs::write(on_path.join("agy.exe"), b"").unwrap();
        assert_eq!(find_cli(ProviderId::Agy, &env), Some(on_path.join("agy.exe")));
    }

    #[test]
    fn extracts_device_auth_url_and_code_and_detects_claude_fallback() {
        let output = "\x1b[36mOpen this URL:\x1b[0m https://auth.openai.com/codex/device\nEnter one-time code: \x1b[1mABCD-EF12\x1b[0m\n";
        let info = extract_device_auth_info(output);
        assert_eq!(
            info.url.as_deref(),
            Some("https://auth.openai.com/codex/device")
        );
        assert_eq!(info.code.as_deref(), Some("ABCD-EF12"));

        assert!(is_claude_auth_subcommand_unsupported(
            Some(1),
            "error: unknown command 'auth'"
        ));
        assert!(!is_claude_auth_subcommand_unsupported(
            Some(0),
            "unknown command"
        ));
        assert!(!is_claude_auth_subcommand_unsupported(
            Some(1),
            "network timeout"
        ));
    }

    #[test]
    fn captures_codex_and_claude_snapshots_from_isolated_temp_dir() {
        let codex_tmp = TestDir::new();
        fs::write(
            codex_tmp.0.join("config.toml"),
            "cli_auth_credentials_store = \"file\"\n",
        )
        .unwrap();
        fs::write(
            codex_tmp.0.join("auth.json"),
            br#"{"auth_mode":"chatgpt","tokens":{"id_token":"e30.eyJlbWFpbCI6ImRpc29sYXRlQGV4YW1wbGUuY29tIn0.sig","access_token":"acc-tmp","refresh_token":"ref-tmp"}}"#,
        )
        .unwrap();
        let codex_snap = capture_from_temp_dir(ProviderId::Codex, &codex_tmp.0, false)
            .unwrap()
            .unwrap();
        assert!(matches!(codex_snap, Snapshot::Codex(_)));

        let claude_tmp = TestDir::new();
        fs::write(
            claude_tmp.0.join(".credentials.json"),
            br#"{"claudeAiOauth":{"accessToken":"tok-claude-tmp","subscriptionType":"max"}}"#,
        )
        .unwrap();
        // While process is still running and .claude.json hasn't been written yet, wait
        assert!(
            capture_from_temp_dir(ProviderId::Claude, &claude_tmp.0, false)
                .unwrap()
                .is_none()
        );
        // Once .claude.json is written, capture succeeds immediately
        fs::write(
            claude_tmp.0.join(".claude.json"),
            br#"{"oauthAccount":{"emailAddress":"claude-iso@example.com"}}"#,
        )
        .unwrap();
        let claude_snap = capture_from_temp_dir(ProviderId::Claude, &claude_tmp.0, false)
            .unwrap()
            .unwrap();
        assert!(matches!(
            claude_snap,
            Snapshot::Claude {
                account: Some(_),
                ..
            }
        ));
    }
}
