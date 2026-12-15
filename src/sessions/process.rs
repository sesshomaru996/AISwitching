use crate::providers::ProviderId;
use std::{
    collections::HashMap,
    ffi::OsString,
    io::Read,
    os::windows::{ffi::OsStringExt, process::CommandExt},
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
        Threading::{GetProcessTimes, OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION},
    },
};

const CREATE_NO_WINDOW: u32 = 0x0800_0000;

#[derive(Clone, Debug)]
pub struct RunningProcess {
    pub pid: u32,
    session_candidate: bool,
    pub tool: ProviderId,
    pub name: String,
    pub creation_filetime: Option<u64>,
}

#[derive(Clone, Debug, Default)]
pub struct ProcessSnapshot {
    pub processes: Vec<RunningProcess>,
}

impl ProcessSnapshot {
    pub fn has_tool(&self, tool: ProviderId) -> bool {
        self.processes.iter().any(|p| p.tool == tool && p.session_candidate)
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

    pub fn pid_creation_map(&self) -> HashMap<u32, Option<u64>> {
        self.processes
            .iter()
            .map(|p| (p.pid, p.creation_filetime))
            .collect()
    }
}

pub fn classify_process(exe_name: &str, cmdline: Option<&str>) -> Option<ProviderId> {
    let lower_name = exe_name.to_ascii_lowercase();
    if matches!(
        lower_name.as_str(),
        "codex-windows-sandbox-service.exe"
            | "codex-computer-use-swift.exe"
            | "codex-code-mode-host.exe"
            | "node_repl.exe"
    ) {
        return None;
    }

    if let Some(cmd) = cmdline {
        let lower_cmd = cmd.to_ascii_lowercase();
        if lower_cmd.split_ascii_whitespace().any(|arg| {
            matches!(arg.trim_matches('"'), "app-server" | "daemon")
        }) || lower_cmd.contains("--type=renderer")
            || lower_cmd.contains("--type=gpu-process")
            || lower_cmd.contains("--type=crashpad-handler")
            || lower_cmd.contains("--type=utility")
            || lower_cmd.contains("pid-update-loop")
        {
            return None;
        }
    }

    match lower_name.as_str() {
        "codex.exe" => Some(ProviderId::Codex),
        "claude.exe" => Some(ProviderId::Claude),
        "agy.exe" => Some(ProviderId::Agy),
        "node.exe" => {
            let cmd = cmdline?;
            if crate::process::matches_node_claude_cmdline(cmd) {
                Some(ProviderId::Claude)
            } else {
                let lower_cmd = cmd.to_ascii_lowercase();
                if lower_cmd.contains("@openai/codex")
                    || lower_cmd.contains("@openai\\codex")
                    || lower_cmd.contains("\\codex\\")
                    || lower_cmd.contains("/codex/")
                    || lower_cmd.contains("codex.js")
                {
                    Some(ProviderId::Codex)
                } else if lower_cmd.contains("antigravity")
                    || lower_cmd.contains("\\agy\\")
                    || lower_cmd.contains("/agy/")
                {
                    Some(ProviderId::Agy)
                } else {
                    None
                }
            }
        }
        _ => None,
    }
}

pub fn parse_powershell_pid_cmdlines(output: &str) -> HashMap<u32, String> {
    let mut map = HashMap::new();
    for line in output.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        if let Some((pid_str, cmd)) = trimmed.split_once('|') {
            if let Ok(pid) = pid_str.trim().parse::<u32>() {
                map.insert(pid, cmd.trim().to_owned());
            }
        }
    }
    map
}

pub fn scan_processes() -> ProcessSnapshot {
    let raw = snapshot_candidate_processes();
    let cmdlines = if !raw.is_empty() {
        query_cmdlines_hidden()
    } else {
        HashMap::new()
    };

    let mut processes = Vec::new();
    for item in raw {
        let cmdline = cmdlines.get(&item.pid).map(String::as_str).filter(|s| !s.is_empty());
        let candidate = cmdline.and_then(|cmd| classify_process(&item.name, Some(cmd)));
        // Keep native processes visible to the account-switch warning even when
        // they are background services or their command line is inaccessible.
        if let Some(tool) = candidate.or_else(|| classify_process(&item.name, None)) {
            processes.push(RunningProcess {
                pid: item.pid,
                session_candidate: candidate.is_some(),
                tool,
                name: item.name,
                creation_filetime: item.creation_filetime,
            });
        }
    }

    ProcessSnapshot { processes }
}

struct RawCandidate {
    pid: u32,
    name: String,
    creation_filetime: Option<u64>,
}

fn is_candidate_exe(name: &str) -> bool {
    name.eq_ignore_ascii_case("codex.exe")
        || name.eq_ignore_ascii_case("claude.exe")
        || name.eq_ignore_ascii_case("agy.exe")
        || name.eq_ignore_ascii_case("node.exe")
}

fn snapshot_candidate_processes() -> Vec<RawCandidate> {
    let snapshot = unsafe { CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0) };
    if snapshot == INVALID_HANDLE_VALUE {
        return Vec::new();
    }

    let mut list = Vec::new();
    let mut entry: PROCESSENTRY32W = unsafe { std::mem::zeroed() };
    entry.dwSize = std::mem::size_of::<PROCESSENTRY32W>() as u32;

    if unsafe { Process32FirstW(snapshot, &mut entry) } != 0 {
        loop {
            let len = entry
                .szExeFile
                .iter()
                .position(|&c| c == 0)
                .unwrap_or(entry.szExeFile.len());
            let name = OsString::from_wide(&entry.szExeFile[..len])
                .to_string_lossy()
                .into_owned();
            if is_candidate_exe(&name) {
                let creation_filetime = query_process_creation_time(entry.th32ProcessID);
                list.push(RawCandidate {
                    pid: entry.th32ProcessID,
                    name,
                    creation_filetime,
                });
            }
            if unsafe { Process32NextW(snapshot, &mut entry) } == 0 {
                break;
            }
        }
    }
    unsafe { CloseHandle(snapshot) };
    list
}

fn query_process_creation_time(pid: u32) -> Option<u64> {
    let handle: HANDLE = unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid) };
    if handle.is_null() {
        return None;
    }

    let mut creation: FILETIME = unsafe { std::mem::zeroed() };
    let mut exit: FILETIME = unsafe { std::mem::zeroed() };
    let mut kernel: FILETIME = unsafe { std::mem::zeroed() };
    let mut user: FILETIME = unsafe { std::mem::zeroed() };
    let creation_ft = if unsafe {
        GetProcessTimes(handle, &mut creation, &mut exit, &mut kernel, &mut user)
    } != 0
    {
        Some((u64::from(creation.dwHighDateTime) << 32) | u64::from(creation.dwLowDateTime))
    } else {
        None
    };

    unsafe { CloseHandle(handle) };
    creation_ft
}

fn query_cmdlines_hidden() -> HashMap<u32, String> {
    let Ok(mut child) = Command::new("powershell.exe")
        .args([
            "-NoProfile",
            "-NonInteractive",
            "-Command",
            "Get-CimInstance Win32_Process -Filter \"Name='node.exe' OR Name='codex.exe' OR Name='claude.exe' OR Name='agy.exe'\" | ForEach-Object { \"$($_.ProcessId)|$($_.CommandLine)\" }",
        ])
        .creation_flags(CREATE_NO_WINDOW)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
    else {
        return HashMap::new();
    };

    let Some(mut stdout) = child.stdout.take() else {
        let _ = child.kill();
        let _ = child.wait();
        return HashMap::new();
    };

    let reader = std::thread::spawn(move || {
        let mut buf = String::new();
        let _ = stdout.read_to_string(&mut buf);
        buf
    });

    let deadline = Instant::now() + Duration::from_secs(2);
    loop {
        match child.try_wait() {
            Ok(Some(_)) => break,
            Ok(None) if Instant::now() < deadline => {
                std::thread::sleep(Duration::from_millis(25));
            }
            _ => {
                let _ = child.kill();
                let _ = child.wait();
                return HashMap::new();
            }
        }
    }

    let output = reader.join().unwrap_or_default();
    parse_powershell_pid_cmdlines(&output)
}

#[cfg(test)]
mod tests {
    use super::*;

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

        let parsed = parse_powershell_pid_cmdlines("1234|node.exe claude-code\nbadline\n5678|node.exe app.js\n");
        assert_eq!(parsed.get(&1234).map(String::as_str), Some("node.exe claude-code"));
        assert_eq!(parsed.get(&5678).map(String::as_str), Some("node.exe app.js"));
        assert_eq!(parsed.len(), 2);
    }
}
