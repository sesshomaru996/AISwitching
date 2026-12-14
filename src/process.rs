use crate::providers::ProviderId;
use std::{
    ffi::OsString,
    io::Read,
    os::windows::{ffi::OsStringExt, process::CommandExt},
    process::{Command, Stdio},
    time::{Duration, Instant},
};
use windows_sys::Win32::{
    Foundation::{CloseHandle, INVALID_HANDLE_VALUE},
    System::Diagnostics::ToolHelp::{
        CreateToolhelp32Snapshot, PROCESSENTRY32W, Process32FirstW, Process32NextW,
        TH32CS_SNAPPROCESS,
    },
};

const CREATE_NO_WINDOW: u32 = 0x0800_0000;

/// Returns a list of detected running process labels for the given provider.
/// Non-blocking fallback: if inspection fails, returns whatever was detected.
pub fn running_for(provider: ProviderId) -> Vec<String> {
    let names = snapshot_process_names();
    detect_from_names(provider, &names, || node_has_claude_process())
}

fn detect_from_names<F>(provider: ProviderId, names: &[String], check_node_claude: F) -> Vec<String>
where
    F: FnOnce() -> bool,
{
    let mut found = Vec::new();
    match provider {
        ProviderId::Codex => {
            if has_name(names, "codex.exe") {
                found.push("codex.exe".to_owned());
            }
        }
        ProviderId::Claude => {
            if has_name(names, "claude.exe") {
                found.push("claude.exe".to_owned());
            }
            if has_name(names, "node.exe") && check_node_claude() {
                found.push("node.exe (claude)".to_owned());
            }
        }
        ProviderId::Agy => {
            if has_name(names, "agy.exe") {
                found.push("agy.exe".to_owned());
            }
        }
    }
    found
}

fn has_name(names: &[String], target: &str) -> bool {
    names.iter().any(|n| n.eq_ignore_ascii_case(target))
}

fn snapshot_process_names() -> Vec<String> {
    let snapshot = unsafe { CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0) };
    if snapshot == INVALID_HANDLE_VALUE {
        return Vec::new();
    }
    let mut names = Vec::new();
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
            names.push(name);
            if unsafe { Process32NextW(snapshot, &mut entry) } == 0 {
                break;
            }
        }
    }
    unsafe { CloseHandle(snapshot) };
    names
}

fn node_has_claude_process() -> bool {
    let Ok(mut child) = Command::new("powershell.exe")
        .args([
            "-NoProfile",
            "-NonInteractive",
            "-Command",
            "Get-CimInstance Win32_Process -Filter \"Name='node.exe'\" | ForEach-Object { $_.CommandLine }",
        ])
        .creation_flags(CREATE_NO_WINDOW)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
    else {
        return false;
    };

    let Some(mut stdout) = child.stdout.take() else {
        let _ = child.kill();
        let _ = child.wait();
        return false;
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
                std::thread::sleep(Duration::from_millis(30));
            }
            _ => {
                let _ = child.kill();
                let _ = child.wait();
                return false;
            }
        }
    }

    let output = reader.join().unwrap_or_default();
    output.lines().any(matches_node_claude_cmdline)
}

pub fn should_warn_before_switch(running: &[String]) -> bool {
    !running.is_empty()
}

pub fn should_warn_before_switch_with_sessions(
    running_procs: &[String],
    running_sessions: &[String],
) -> bool {
    should_warn_before_switch(running_procs) || !running_sessions.is_empty()
}

pub fn format_running_warning(provider: ProviderId, running: &[String]) -> String {
    format!(
        "{} đang chạy ({}). Chuyển tài khoản lúc này có thể cần khởi động lại phiên đang chạy; tiếp tục chuyển?",
        provider.display_name(),
        running.join(", ")
    )
}

pub fn format_running_warning_with_sessions(
    provider: ProviderId,
    running_procs: &[String],
    running_sessions: &[String],
) -> String {
    match (running_procs.is_empty(), running_sessions.is_empty()) {
        (true, true) => String::new(),
        (false, true) => format_running_warning(provider, running_procs),
        (true, false) => format!(
            "{} có {} phiên đang hoạt động ({}). Chuyển tài khoản lúc này có thể làm gián đoạn hoặc cần khởi động lại phiên; tiếp tục chuyển?",
            provider.display_name(),
            running_sessions.len(),
            running_sessions.join(", ")
        ),
        (false, false) => format!(
            "{} đang chạy tiến trình ({}) và có {} phiên đang hoạt động ({}). Chuyển tài khoản lúc này có thể cần khởi động lại phiên đang chạy; tiếp tục chuyển?",
            provider.display_name(),
            running_procs.join(", "),
            running_sessions.len(),
            running_sessions.join(", ")
        ),
    }
}

pub(crate) fn matches_node_claude_cmdline(cmdline: &str) -> bool {
    let lower = cmdline.to_ascii_lowercase();
    lower.contains("claude-code")
        || lower.contains("@anthropic-ai/claude")
        || lower.contains("@anthropic-ai\\claude")
        || lower.contains("\\claude\\")
        || lower.contains("/claude/")
        || lower.contains("\\claude.js")
        || lower.contains("/claude.js")
        || lower.contains("claude.mjs")
        || lower.contains("claude.cjs")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn detects_provider_processes_from_snapshot() {
        let list = vec!["Explorer.EXE".into(), "CODEX.EXE".into(), "node.exe".into()];
        assert_eq!(detect_from_names(ProviderId::Codex, &list, || false), vec!["codex.exe"]);
        assert_eq!(
            detect_from_names(ProviderId::Claude, &list, || true),
            vec!["node.exe (claude)"]
        );
        assert!(detect_from_names(ProviderId::Claude, &list, || false).is_empty());
        assert!(detect_from_names(ProviderId::Agy, &list, || false).is_empty());
    }

    #[test]
    fn matches_claude_node_command_lines() {
        assert!(matches_node_claude_cmdline(
            r#"node.exe "C:\Users\u\AppData\Roaming\npm\node_modules\@anthropic-ai\claude-code\cli.js""#
        ));
        assert!(!matches_node_claude_cmdline(r#"node.exe server.js"#));
    }

    #[test]
    fn warns_when_processes_running_before_switch() {
        assert!(!should_warn_before_switch(&[]));
        let procs = vec!["codex.exe".to_owned()];
        assert!(should_warn_before_switch(&procs));
        let msg = format_running_warning(ProviderId::Codex, &procs);
        assert!(msg.contains("Codex"));
        assert!(msg.contains("codex.exe"));
    }

    #[test]
    fn warns_when_running_sessions_exist_before_switch() {
        assert!(!should_warn_before_switch_with_sessions(&[], &[]));
        let sessions = vec!["Refactor parser".to_owned()];
        assert!(should_warn_before_switch_with_sessions(&[], &sessions));
        let msg_only_sessions =
            format_running_warning_with_sessions(ProviderId::Claude, &[], &sessions);
        assert!(msg_only_sessions.contains("Claude Code"));
        assert!(msg_only_sessions.contains("1 phiên đang hoạt động"));
        assert!(msg_only_sessions.contains("Refactor parser"));

        let procs = vec!["claude.exe".to_owned()];
        let msg_both = format_running_warning_with_sessions(ProviderId::Claude, &procs, &sessions);
        assert!(msg_both.contains("claude.exe"));
        assert!(msg_both.contains("Refactor parser"));
    }
}
