use crate::i18n::t;
use crate::providers::ProviderId;
use std::{
    collections::HashMap,
    io::Read,
    os::windows::process::CommandExt,
    process::{Command, Stdio},
    time::{Duration, Instant},
};
use windows_sys::Win32::{
    Foundation::{CloseHandle, FILETIME, HANDLE, INVALID_HANDLE_VALUE},
    System::{
        Diagnostics::ToolHelp::{
            CreateToolhelp32Snapshot, PROCESSENTRY32W, Process32FirstW, Process32NextW,
            TH32CS_SNAPPROCESS,
        },
        Threading::{QueryFullProcessImageNameW, GetProcessTimes, OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION},
    },
};

const CREATE_NO_WINDOW: u32 = 0x0800_0000;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind { Cli, Helper, Desktop, Unverified(&'static str) }

impl Kind {
    pub fn default_checked(self) -> bool { matches!(self, Self::Cli | Self::Helper) }
}

#[derive(Clone, Debug)]
pub struct RunningProcess {
    pub pid: u32,
    pub(crate) session_candidate: bool,
    pub kind: Kind,
    pub checked: bool,
    pub path: Option<String>,
    pub tool: ProviderId,
    pub name: String,
    pub creation_filetime: Option<u64>,
}

#[derive(Clone, Debug, Default)]
pub struct ProcessSnapshot {
    pub processes: Vec<RunningProcess>,
    pub background: std::collections::HashSet<ProviderId>,
    pub claude_pids: HashMap<u32, Option<u64>>,
}

impl ProcessSnapshot {
    pub fn has_tool(&self, tool: ProviderId) -> bool {
        self.background.contains(&tool)
            || (tool == ProviderId::Claude && !self.claude_pids.is_empty())
            || self.processes.iter().any(|p| p.tool == tool && p.session_candidate)
    }

    pub fn labels_for(&self, tool: ProviderId) -> Vec<String> {
        let mut labels = Vec::new();
        for p in self.processes.iter().filter(|p| p.tool == tool) {
            let label = if p.name.eq_ignore_ascii_case("node.exe") {
                format!("node.exe ({})", tool.slug())
            } else {
                p.name.clone()
            };
            if !labels.contains(&label) {
                labels.push(label);
            }
        }
        labels
    }
}


fn arg(s: &str) -> Option<(&str, &str)> {
    let s = s.trim_start();
    if let Some(s) = s.strip_prefix('"') {
        let (word, rest) = s.split_once('"')?;
        (rest.is_empty() || rest.starts_with(char::is_whitespace)).then_some((word, rest))
    } else {
        Some(s.split_once(char::is_whitespace).unwrap_or((s, "")))
    }
}

fn identity(name: &str, path: Option<&str>, cmd: Option<&str>) -> Option<(ProviderId, Kind, bool)> {
    use ProviderId::*;
    let path = path.unwrap_or_default().to_ascii_lowercase().replace('\\', "/");
    let name = name.to_ascii_lowercase();
    let mut args = cmd.and_then(arg).map(|(_, rest)| rest).unwrap_or_default();
    let tool = match name.as_str() {
        "claude.exe" => Claude,
        "codex.exe" => Codex,
        "agy.exe" => Agy,
        "node.exe" => {
            let (script, rest) = arg(args)?;
            args = rest;
            let script = script.to_ascii_lowercase().replace('\\', "/");
            if script.ends_with("/@anthropic-ai/claude-code/cli.js") { Claude }
            else if script.ends_with("/@openai/codex/bin/codex.js") { Codex }
            else { return None; }
        }
        _ => return None,
    };
    let args = args.to_ascii_lowercase();
    let first = arg(&args).map_or("", |a| a.0);
    let bundled = tool == Claude && path.contains("/claude-code/")
        && (path.contains("/claude-data/") || path.contains("/appdata/roaming/claude/"));
    let helper = matches!(first, "app-server" | "daemon" | "mcp-server" | "--app-server")
        || args.split_ascii_whitespace().any(|a| a.contains("pid-update-loop"));
    let codex_app = path.contains("/windowsapps/openai.codex_");
    if (tool == Claude && !bundled && (path.contains("/windowsapps/anthropicpbc.claude_")
        || path.contains("/anthropicclaude/")))
        || (codex_app && !helper && !path.contains("/resources/"))
        || args.split_ascii_whitespace().any(|a| a.trim_matches('"').starts_with("--type=")) || (tool == Agy && first == "usage") {
        return None;
    }
    let readable = cmd.and_then(arg).is_some_and(|(exe, _)| {
        let file = exe.rsplit(['/', '\\']).next().unwrap_or_default();
        file.eq_ignore_ascii_case(&name) || file.eq_ignore_ascii_case(name.trim_end_matches(".exe"))
    })
        && path.rsplit_once('/').is_some_and(|(_, file)| file == name);
    let kind = if !readable { Kind::Unverified("ui.unverified") }
        else if bundled || codex_app { Kind::Desktop }
        else if helper { Kind::Helper } else { Kind::Cli };
    Some((tool, kind, readable && !helper))
}

#[cfg(test)]
fn classify_process(name: &str, cmd: Option<&str>) -> Option<ProviderId> {
    let (tool, _, candidate) = identity(name, Some(&format!("C:/{name}")), cmd)?;
    (candidate || cmd.is_none()).then_some(tool)
}

#[derive(Default)]
struct RawCandidate {
    pid: u32,
    name: String,
    creation_filetime: Option<u64>,
    path: Option<String>,
    cmd: Option<String>,
}

fn build_snapshot(raw: Vec<RawCandidate>, protected: &std::collections::HashSet<u32>) -> ProcessSnapshot {
    let mut snapshot = ProcessSnapshot::default();
    for item in raw {
        let Some((tool, mut kind, session_candidate)) =
            identity(&item.name, item.path.as_deref(), item.cmd.as_deref()) else { continue };
        if tool == ProviderId::Claude {
            snapshot.claude_pids.insert(item.pid, item.path.as_ref().and(item.creation_filetime));
        }
        if !session_candidate { snapshot.background.insert(tool); }
        if protected.contains(&item.pid) {
            kind = Kind::Unverified("ui.protected_proc");
        } else if item.creation_filetime.is_none() {
            kind = Kind::Unverified("ui.unverified");
        }
        snapshot.processes.push(RunningProcess {
            pid: item.pid, name: item.name, tool, path: item.path, creation_filetime: item.creation_filetime,
            session_candidate, kind, checked: kind.default_checked(),
        });
    }
    snapshot
}

fn ancestors(mut pid: u32, parents: &HashMap<u32,u32>, time: impl Fn(u32) -> Option<u64>) -> std::collections::HashSet<u32> {
    let mut protected = std::collections::HashSet::new();
    let mut child = time(pid);
    while pid != 0 && protected.insert(pid) {
        let Some(&parent) = parents.get(&pid) else { break };
        let created = time(parent);
        if matches!((created, child), (Some(a), Some(b)) if a > b) { break; }
        child = created;
        pid = parent;
    }
    protected
}

pub(crate) fn ancestor_ids() -> anyhow::Result<std::collections::HashSet<u32>> {
    process_list(false).map(|(_, ids)| ids)
}

pub fn scan() -> anyhow::Result<ProcessSnapshot> {
    let (list, protected) = process_list(true)?;
    Ok(build_snapshot(list, &protected))
}

fn process_list(details: bool) -> anyhow::Result<(Vec<RawCandidate>, std::collections::HashSet<u32>)> {
    let snapshot = unsafe { CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0) };
    if snapshot == INVALID_HANDLE_VALUE {
        return Err(std::io::Error::last_os_error().into());
    }

    let mut list = Vec::new();
    let mut parents = HashMap::new();
    let mut entry: PROCESSENTRY32W = unsafe { std::mem::zeroed() };
    entry.dwSize = std::mem::size_of::<PROCESSENTRY32W>() as u32;

    if unsafe { Process32FirstW(snapshot, &mut entry) } != 0 {
        loop {
            let len = entry
                .szExeFile
                .iter()
                .position(|&c| c == 0)
                .unwrap_or(entry.szExeFile.len());
            let name = String::from_utf16_lossy(&entry.szExeFile[..len]);
            let pid = entry.th32ProcessID;
            parents.insert(pid, entry.th32ParentProcessID);
            if details && matches!(name.to_ascii_lowercase().as_str(), "codex.exe" | "claude.exe" | "agy.exe" | "node.exe") {
                let mut item = RawCandidate { pid, name, ..Default::default() };
                let handle = unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid) };
                if !handle.is_null() {
                    item.creation_filetime = creation_time(handle);
                    item.path = image_path(handle);
                    item.cmd = command_line(handle);
                    unsafe { CloseHandle(handle) };
                }
                list.push(item);
            }
            if unsafe { Process32NextW(snapshot, &mut entry) } == 0 {
                break;
            }
        }
    }
    let error = std::io::Error::last_os_error();
    unsafe { CloseHandle(snapshot) };
    if error.raw_os_error() != Some(18) { return Err(error.into()); }
    let protected = ancestors(std::process::id(), &parents, query_process_creation_time);
    Ok((list, protected))
}

fn query_process_creation_time(pid: u32) -> Option<u64> {
    let handle: HANDLE = unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid) };
    if handle.is_null() {
        return None;
    }

    let time = creation_time(handle);
    unsafe { CloseHandle(handle) };
    time
}

pub(crate) fn creation_time(handle: HANDLE) -> Option<u64> {
    let mut creation: FILETIME = unsafe { std::mem::zeroed() };
    let mut exit: FILETIME = unsafe { std::mem::zeroed() };
    let mut kernel: FILETIME = unsafe { std::mem::zeroed() };
    let mut user: FILETIME = unsafe { std::mem::zeroed() };
    if unsafe {
        GetProcessTimes(handle, &mut creation, &mut exit, &mut kernel, &mut user)
    } != 0
    {
        Some((u64::from(creation.dwHighDateTime) << 32) | u64::from(creation.dwLowDateTime))
    } else {
        None
    }
}

pub(crate) fn image_path(handle: HANDLE) -> Option<String> {
    let mut buf = vec![0u16; 32768];
    let mut len = buf.len() as u32;
    if unsafe { QueryFullProcessImageNameW(handle, 0, buf.as_mut_ptr(), &mut len) } == 0 { return None; }
    String::from_utf16(&buf[..len as usize]).ok()
}

#[link(name = "ntdll")]
unsafe extern "system" {
    fn NtQueryInformationProcess(handle: HANDLE, class: u32, buf: *mut std::ffi::c_void, size: u32, returned: *mut u32) -> i32;
}

fn command_line(handle: HANDLE) -> Option<String> {
    use windows_sys::Win32::Foundation::UNICODE_STRING;
    const PROCESS_COMMAND_LINE_INFORMATION: u32 = 60;
    let mut size = 1024u32;
    while size <= 128 * 1024 {
        let mut buf = vec![0u16; size as usize / 2];
        let mut returned = 0;
        let status = unsafe { NtQueryInformationProcess(handle, PROCESS_COMMAND_LINE_INFORMATION, buf.as_mut_ptr().cast(), size, &mut returned) };
        if status < 0 {
            if !matches!(status as u32, 0xc0000004 | 0xc0000023 | 0x80000005) { return None; }
            size = (size * 2).max(returned.saturating_add(returned % 2));
            continue;
        }
        let header = std::mem::size_of::<UNICODE_STRING>();
        if returned > size || (returned as usize) < header { return None; }
        // The OS returns an absolute pointer. Index the allocation only after checking its range.
        let text = unsafe { buf.as_ptr().cast::<UNICODE_STRING>().read_unaligned() };
        let offset = (text.Buffer as usize).checked_sub(buf.as_ptr() as usize)?;
        let end = offset.checked_add(text.Length as usize)?;
        if text.Length > text.MaximumLength || text.Length % 2 != 0 || offset % 2 != 0
            || offset < header || end > returned as usize { return None; }
        return String::from_utf16(&buf[offset/2..end/2]).ok();
    }
    None
}

pub(crate) fn hidden_output(command: &mut Command) -> anyhow::Result<Vec<u8>> {
    let Ok(mut child) = command
        .creation_flags(CREATE_NO_WINDOW)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
    else {
        anyhow::bail!(t("sessions.process_list"));
    };

    let Some(mut stdout) = child.stdout.take() else {
        let _ = child.kill();
        let _ = child.wait();
        anyhow::bail!(t("sessions.process_list"));
    };

    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let mut buf = Vec::new();
        let _ = tx.send(stdout.read_to_end(&mut buf).map(|_| buf));
    });

    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        match child.try_wait() {
            Ok(Some(status)) if status.success() => break,
            Ok(None) if Instant::now() < deadline => {
                std::thread::sleep(Duration::from_millis(25));
            }
            _ => {
                let _ = child.kill();
                let _ = child.wait();
                anyhow::bail!(t("sessions.process_list"));
            }
        }
    }

    let output = rx.recv_timeout(deadline.saturating_duration_since(Instant::now()))
        .map_err(|_| anyhow::anyhow!(t("sessions.command")))??;
    Ok(output)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn missing_command_lines_are_not_switch_targets() {
        let raw = ["codex.exe", "claude.exe", "agy.exe", "node.exe"].into_iter().enumerate()
            .map(|(i, name)| RawCandidate { pid: i as u32 + 1, name: name.into(), creation_filetime: Some(42), path: Some(format!("C:/{name}")), cmd: None })
            .collect();
        let snapshot = build_snapshot(raw, &Default::default());
        assert_eq!(snapshot.background, [ProviderId::Codex, ProviderId::Claude, ProviderId::Agy].into());
        assert_eq!(snapshot.claude_pids, [(2, Some(42))].into());
        assert_eq!(snapshot.processes.len(), 3);
        assert!(snapshot.processes.iter().all(|p| matches!(p.kind, Kind::Unverified(_)) && !p.session_candidate && p.pid != 4));
    }

    #[test]
    fn identity_and_protection() {
        use Kind::*;
        for (path, cmd, expected) in [
            (r"C:\WindowsApps\AnthropicPBC.Claude_1\app\Claude.exe", "Claude", None),
            (r"C:\AnthropicClaude\Claude.exe", "Claude", None),
            (r"C:\Claude-Data\x\claude-code\1\bin\claude.exe", "claude", Some(Desktop)),
            (r"C:\AppData\Roaming\Claude\claude-code\1\claude.exe", "claude", Some(Desktop)),
            (r"C:\WindowsApps\OpenAI.Codex_1\app\resources\codex.exe", "codex app-server", Some(Desktop)),
            (r"C:\bin\claude.exe", "claude", Some(Cli)),
            (r"C:\bin\codex.exe", "codex daemon", Some(Helper)),
            (r"C:\bin\codex.exe", "unrelated.exe", Some(Unverified("ui.unverified"))),
            (r"C:\bin\claude.exe", "claude --pid-update-loop", Some(Helper)),
            (r"C:\bin\node.exe", "node x/@openai/codex/bin/codex.js", Some(Cli)),
            (r"C:\bin\node.exe", "node server.js x/@openai/codex/bin/codex.js", None),
        ] {
            let name = path.rsplit('\\').next().unwrap();
            assert_eq!(identity(name, Some(path), Some(cmd)).map(|i| i.1), expected);
        }
        let protected = ancestors(3, &[(3,2),(2,1)].into(), |pid| Some(if pid == 1 { 9 } else { pid.into() }));
        assert_eq!(protected, [2,3].into());
        let rows = build_snapshot((1..=3).map(|pid| RawCandidate {
            pid, name:"codex.exe".into(), path:Some("C:/codex.exe".into()),
            cmd:Some("codex".into()), creation_filetime: Some(1)
        }).collect(), &protected);
        assert_eq!(rows.processes.iter().map(|p|p.checked).collect::<Vec<_>>(), [true,false,false]);
        assert!(Helper.default_checked() && !Desktop.default_checked() && !Unverified("ui.unverified").default_checked());
    }

    #[test]
    fn native_child_command() {
        use std::os::windows::io::AsRawHandle;
        let mut child = Command::new(r"C:\Windows\System32\cmd.exe")
            .args(["/d", "/q", "/k", "rem", &"x".repeat(3000), "native-marker"])
            .stdin(Stdio::piped()).stdout(Stdio::null()).creation_flags(CREATE_NO_WINDOW).spawn().unwrap();
        let line = command_line(child.as_raw_handle());
        let _ = child.kill();
        child.wait().unwrap();
        assert!(line.is_some_and(|s| s.contains("native-marker")));
    }

    #[test]
    fn failed_scan_keeps_background_evidence() {
        use crate::sessions::{Liveness, ScanInputs, SessionMonitor};
        let raw = || vec![
            RawCandidate { pid: 1, name: "codex.exe".into(), creation_filetime: Some(1), path:Some("C:/codex.exe".into()), cmd:Some("codex app-server".into()) },
            RawCandidate { pid: 2, name: "agy.exe".into(), creation_filetime: Some(2), path:Some("C:/agy.exe".into()), cmd:Some("agy usage --json".into()) },
        ];
        let mut monitor = SessionMonitor::default();
        let evidence = |m: &SessionMonitor, tool| ScanInputs {
            processes: m.processes.as_ref(), ..Default::default()
        }.liveness(tool, "other", || Liveness::Unknown);
        monitor.record_scan(Err(anyhow::anyhow!("snapshot failed")));
        assert_eq!(evidence(&monitor, ProviderId::Agy), Liveness::Unknown);
        monitor.record_scan(Ok(build_snapshot(raw(), &Default::default())));
        assert!(monitor.processes.as_ref().unwrap().processes.iter().all(|p| !p.session_candidate));
        monitor.record_scan(Err(anyhow::anyhow!("snapshot failed")));
        assert_eq!(evidence(&monitor, ProviderId::Codex), Liveness::Unknown);
        assert_eq!(evidence(&monitor, ProviderId::Agy), Liveness::Dead);
        monitor.record_scan(Ok(Default::default()));
        assert_eq!(evidence(&monitor, ProviderId::Codex), Liveness::Dead);
    }

    #[test]
    fn ignores_background_servers_for_sessions() {
        for cmd in ["codex.exe app-server", "codex.exe app-server daemon", "codex.exe daemon"] {
            assert_eq!(classify_process("codex.exe", Some(cmd)), None);
        }
        assert_eq!(classify_process("codex.exe", Some("codex.exe exec")), Some(ProviderId::Codex));
    }

    #[test]
    fn classifies_tool_processes_and_filters_noise() {
        assert_eq!(classify_process("CODEX.EXE", None), Some(ProviderId::Codex));
        assert_eq!(classify_process("claude.exe", None), Some(ProviderId::Claude));
        assert_eq!(classify_process("agy.EXE", None), Some(ProviderId::Agy));

        // Noise exclusions
        assert_eq!(
            classify_process("codex-windows-sandbox-service.exe", None),
            None
        );
        assert_eq!(
            classify_process("codex.exe", Some("codex.exe app-server daemon pid-update-loop")),
            None
        );
        assert_eq!(
            classify_process("claude.exe", Some("claude.exe --type=renderer")),
            None
        );

        // Node.js tool detection
        assert_eq!(
            classify_process(
                "node.exe",
                Some(r#"node.exe "C:\npm\node_modules\@anthropic-ai\claude-code\cli.js""#)
            ),
            Some(ProviderId::Claude)
        );
        assert_eq!(
            classify_process("node.exe", Some(r#"node.exe "C:\npm\node_modules\@openai\codex\bin\codex.js""#)),
            Some(ProviderId::Codex)
        );
        assert_eq!(
            classify_process("node.exe", Some(r#"node.exe server.js"#)),
            None
        );
    }
}
