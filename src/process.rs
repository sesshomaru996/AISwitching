use crate::{providers::ProviderId, sessions::process::{scan, classify_process, creation_time, RunningProcess}};
use anyhow::{ensure, Result};
use std::{os::windows::io::{FromRawHandle, OwnedHandle, AsRawHandle}, time::{Duration,Instant}};
use windows_sys::Win32::{
    Foundation::{HWND, LPARAM, WAIT_OBJECT_0, WAIT_TIMEOUT},
    System::Threading::{OpenProcess, TerminateProcess, WaitForSingleObject, PROCESS_QUERY_LIMITED_INFORMATION, PROCESS_SYNCHRONIZE, PROCESS_TERMINATE},
    UI::WindowsAndMessaging::{EnumWindows, GetWindowThreadProcessId, IsWindowVisible, PostMessageW, WM_CLOSE},
};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all="snake_case")]
pub enum Policy { #[default] Ask, Close, Now }

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Choice { #[default] Cancel, Close, Now }

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Stage { Ask, Confirm, Stop, Switch, Cancel }

pub fn start(policy: Policy, active: bool, can_close: bool) -> Stage {
    match policy {
        _ if !active => Stage::Switch,
        Policy::Now => Stage::Switch,
        Policy::Close if can_close => Stage::Confirm,
        _ => Stage::Ask,
    }
}

pub fn choose(stage: Stage, choice: Choice) -> Stage {
    match (stage,choice) {
        (Stage::Ask,Choice::Close) => Stage::Confirm,
        (Stage::Ask,Choice::Now) => Stage::Switch,
        (Stage::Confirm,Choice::Close) => Stage::Stop,
        _ => Stage::Cancel,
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


// A path mentioned in an argument or prompt is not proof that node runs this CLI.
pub(crate) fn eligible(tool: ProviderId, pid: u32, own: u32, exe: &str, cmd: &str) -> bool {
    if pid == own || pid == 0 || cmd.trim().is_empty() || classify_process(exe, Some(cmd)) != Some(tool) {
        return false;
    }
    if !exe.eq_ignore_ascii_case("node.exe") {
        return true;
    }
    fn arg(s: &str) -> Option<(&str, &str)> {
        let s = s.trim_start();
        if let Some(s) = s.strip_prefix('"') {
            s.split_once('"')
        } else {
            Some(s.split_once(char::is_whitespace).unwrap_or((s, "")))
        }
    }
    let Some((script, _)) = arg(cmd).and_then(|(_, rest)| arg(rest)) else { return false };
    let script = script.to_ascii_lowercase().replace('\\', "/");
    let expected = match tool {
        ProviderId::Claude => "/@anthropic-ai/claude-code/cli.js",
        ProviderId::Codex => "/@openai/codex/bin/codex.js",
        ProviderId::Agy => return false,
    };
    script.ends_with(expected)
}

pub fn targets(tool: ProviderId) -> Result<Vec<RunningProcess>> {
    Ok(scan(true)?.processes.into_iter()
        .filter(|p| p.tool == tool && p.pid != std::process::id())
        .collect())
}

trait Control {
    fn close(&mut self);
    fn wait(&mut self) -> bool;
    fn force(&mut self) -> Result<()>;
    fn clear(&mut self) -> Result<bool>;
}

fn stop(c: &mut impl Control) -> Result<()> {
    c.close();
    if !c.wait() {
        c.force()?;
    }
    ensure!(c.clear()?, "Vẫn còn tiến trình hoặc có phiên mới. Chưa chuyển tài khoản.");
    Ok(())
}

struct WindowsControl {
    tool: ProviderId,
    handles: Vec<(u32, OwnedHandle)>,
}

impl WindowsControl {
    fn exited(&self, timeout: Duration) -> bool {
        let deadline = Instant::now() + timeout;
        self.handles.iter().all(|(_, h)| {
            let ms = deadline.saturating_duration_since(Instant::now()).as_millis() as u32;
            unsafe { WaitForSingleObject(h.as_raw_handle(), ms) == WAIT_OBJECT_0 }
        })
    }
}

unsafe extern "system" fn close_window(hwnd: HWND, param: LPARAM) -> i32 {
    let mut pid = 0;
    // EnumWindows is synchronous; the owner keeps control alive for the whole call.
    unsafe {
        GetWindowThreadProcessId(hwnd, &mut pid);
        let control = &*(param as *const WindowsControl);
        if IsWindowVisible(hwnd) != 0 && control.handles.iter().any(|(id, h)| {
            *id == pid && WaitForSingleObject(h.as_raw_handle(), 0) == WAIT_TIMEOUT
        }) {
            PostMessageW(hwnd, WM_CLOSE, 0, 0);
        }
    }
    1
}

impl Control for WindowsControl {
    fn close(&mut self) {
        unsafe { EnumWindows(Some(close_window), self as *const _ as LPARAM); }
    }

    fn wait(&mut self) -> bool {
        self.exited(Duration::from_secs(4))
    }

    fn force(&mut self) -> Result<()> {
        for (_, h) in &self.handles {
            let raw = h.as_raw_handle();
            unsafe {
                if WaitForSingleObject(raw, 0) == WAIT_TIMEOUT && TerminateProcess(raw, 1) == 0 {
                    let err = std::io::Error::last_os_error();
                    if WaitForSingleObject(raw, 0) != WAIT_OBJECT_0 {
                        return Err(err.into());
                    }
                }
            }
        }
        ensure!(self.exited(Duration::from_secs(2)), "Chưa đóng hết tiến trình");
        Ok(())
    }

    fn clear(&mut self) -> Result<bool> {
        Ok(targets(self.tool)?.is_empty())
    }
}

fn approved_target(p: &RunningProcess, approved: &[RunningProcess]) -> bool {
    p.stoppable && p.creation_filetime.is_some() && approved.iter().any(|a| {
        a.stoppable && a.tool == p.tool && a.pid == p.pid
            && a.creation_filetime == p.creation_filetime && a.name == p.name
    })
}

pub fn stop_confirmed(tool: ProviderId, approved: &[RunningProcess]) -> Result<()> {
    let mut control = WindowsControl { tool, handles: vec![] };
    // Validate the entire set before posting any messages. Pin handles across the
    // grace period so PID reuse cannot redirect forced termination.
    for p in targets(tool)? {
        ensure!(approved_target(&p, approved), "Danh sách tiến trình thay đổi. Hãy kiểm tra lại.");
        let access = PROCESS_QUERY_LIMITED_INFORMATION | PROCESS_SYNCHRONIZE | PROCESS_TERMINATE;
        let raw = unsafe { OpenProcess(access, 0, p.pid) };
        if raw.is_null() {
            return Err(std::io::Error::last_os_error().into());
        }
        let handle = unsafe { OwnedHandle::from_raw_handle(raw) };
        ensure!(creation_time(raw) == p.creation_filetime, "PID đã thay đổi");
        control.handles.push((p.pid, handle));
    }
    stop(&mut control)
}

#[cfg(test)]
mod switch_tests {
    use super::*;
    use ProviderId::*;
    #[test]
    fn switch_choices_default_cancel() {
        assert_eq!(Choice::default(), Choice::Cancel);
        assert_eq!(start(Policy::Ask,true,true), Stage::Ask);
        assert_eq!(start(Policy::Close,true,true), Stage::Confirm);
        assert_eq!(start(Policy::Close,true,false), Stage::Ask);
        assert_eq!(start(Policy::Now,true,true), Stage::Switch);
        assert_eq!(start(Policy::Ask,false,false), Stage::Switch);
        assert_eq!(choose(Stage::Ask,Choice::Close),Stage::Confirm);
        assert_eq!(choose(Stage::Confirm,Choice::Close),Stage::Stop);
        assert_eq!(choose(Stage::Confirm,Choice::Cancel),Stage::Cancel);
        assert_eq!(choose(Stage::Ask,Choice::Now),Stage::Switch);
    }
    #[test]
    fn selects_only_verified_tool_processes() {
        assert!(!eligible(Codex,1,1,"codex.exe","codex.exe exec"));
        assert!(!eligible(Codex,2,1,"codex.exe","codex.exe app-server"));
        assert!(!eligible(Codex,2,1,"claude.exe","claude.exe"));
        assert!(!eligible(Claude,2,1,"node.exe","node.exe other.js @anthropic-ai/claude-code/cli.js"));
        assert!(eligible(Claude,2,1,"node.exe","node.exe /npm/@anthropic-ai/claude-code/cli.js"));
        assert!(eligible(Agy,2,1,"agy.exe","agy.exe"));
        assert!(!eligible(Agy,2,1,"aiswitching.exe","agy.exe"));
    }
    #[test]
    fn rejects_reused_or_unapproved_pid() {
        let mut p = RunningProcess {
            pid: 42, name: "agy.exe".into(), tool: Agy, creation_filetime: Some(100),
            stoppable: true, session_candidate: true,
        };
        let approved = [p.clone()];
        assert!(approved_target(&p, &approved));
        p.creation_filetime = Some(101);
        assert!(!approved_target(&p, &approved));
        p.creation_filetime = Some(100);
        p.pid = 43;
        assert!(!approved_target(&p, &approved));
        p.pid = 42;
        p.stoppable = false;
        assert!(!approved_target(&p, &approved));
    }

    #[derive(Default)]
    struct Fake { events: Vec<&'static str>, alive: bool, remaining: bool }
    impl Control for Fake {
        fn close(&mut self) { self.events.push("close"); }
        fn wait(&mut self) -> bool { self.events.push("wait"); !self.alive }
        fn force(&mut self) -> anyhow::Result<()> { self.events.push("force"); Ok(()) }
        fn clear(&mut self) -> anyhow::Result<bool> { self.events.push("check"); Ok(!self.remaining) }
    }
    #[test]
    fn graceful_then_force_and_recheck() {
        let mut fake = Fake::default();
        stop(&mut fake).unwrap();
        assert_eq!(fake.events, ["close","wait","check"]);
        let mut fake = Fake { alive:true, remaining:true, ..Default::default() };
        assert!(stop(&mut fake).is_err());
        assert_eq!(fake.events, ["close","wait","force","check"]);
    }
}
