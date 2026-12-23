use crate::{providers::ProviderId, sessions::process::{scan, Kind, image_path, creation_time, RunningProcess}};
use anyhow::{ensure, Result};
use std::{os::windows::io::{FromRawHandle, OwnedHandle, AsRawHandle}, time::{Duration,Instant}};
use windows_sys::Win32::{
    Foundation::{ERROR_INVALID_PARAMETER, HWND, LPARAM, WAIT_OBJECT_0, WAIT_TIMEOUT},
    System::Threading::{OpenProcess, TerminateProcess, WaitForSingleObject, PROCESS_QUERY_LIMITED_INFORMATION, PROCESS_SYNCHRONIZE, PROCESS_TERMINATE},
    UI::WindowsAndMessaging::{EnumWindows, GetWindowThreadProcessId, IsWindowVisible, PostMessageW, WM_CLOSE},
};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all="snake_case")]
pub enum Policy { Ask, Close, #[default] Now }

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

pub fn targets(tool: ProviderId) -> Result<Vec<RunningProcess>> {
    Ok(scan()?.processes.into_iter()
        .filter(|p| p.tool == tool)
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
    ensure!(c.clear()?, crate::i18n::t("process.running"));
    Ok(())
}

struct WindowsControl {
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
        ensure!(self.exited(Duration::from_secs(2)), crate::i18n::t("process.close"));
        Ok(())
    }

    fn clear(&mut self) -> Result<bool> {
        Ok(self.exited(Duration::ZERO))
    }
}

fn same_process(p: &RunningProcess, a: &RunningProcess) -> bool {
    a.kind == p.kind && a.tool == p.tool && a.pid == p.pid
        && a.creation_filetime == p.creation_filetime && a.path == p.path
}

pub fn stop_confirmed(tool: ProviderId, reviewed: &[RunningProcess]) -> Result<()> {
    stop_reviewed(&targets(tool)?, reviewed)
}

fn stop_reviewed(current: &[RunningProcess], reviewed: &[RunningProcess]) -> Result<()> {
    let mut control = WindowsControl { handles: vec![] };
    // Keep unchecked identities so an existing sibling isn't mistaken for a new one.
    let selected = || reviewed.iter().filter(|a| a.checked);
    for p in current {
        if selected().any(|a| a.kind == p.kind) {
            ensure!(reviewed.iter().any(|a| same_process(p, a)), crate::i18n::t("process.changed"));
        }
    }
    for p in selected() {
        ensure!(!matches!(p.kind, Kind::Unverified(_)) && p.pid != std::process::id()
            && p.creation_filetime.is_some() && p.path.is_some(), crate::i18n::t("process.changed"));
        // An unreadable node script can disappear from the tool list without actually exiting.
        let access = PROCESS_QUERY_LIMITED_INFORMATION | PROCESS_SYNCHRONIZE | PROCESS_TERMINATE;
        let raw = unsafe { OpenProcess(access, 0, p.pid) };
        if raw.is_null() {
            let err = std::io::Error::last_os_error();
            if err.raw_os_error() == Some(ERROR_INVALID_PARAMETER as i32) { continue; } // PID no longer exists.
            return Err(err.into());
        }
        let handle = unsafe { OwnedHandle::from_raw_handle(raw) };
        if unsafe { WaitForSingleObject(raw, 0) } == WAIT_OBJECT_0 { continue; }
        ensure!(current.iter().any(|a| same_process(p, a)), crate::i18n::t("process.changed"));
        ensure!(creation_time(raw) == p.creation_filetime && image_path(raw) == p.path, crate::i18n::t("process.pid"));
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
    fn stops_only_reviewed_children() {
        use std::process::{Command, Stdio};
        use std::os::windows::process::CommandExt;
        let spawn = || Command::new(r"C:\Windows\System32\cmd.exe").args(["/d","/q","/k"])
            .creation_flags(0x08000000).stdin(Stdio::piped()).stdout(Stdio::null()).spawn().unwrap();
        let mut a = spawn();
        let mut b = spawn();
        let row = |child: &std::process::Child, checked| RunningProcess {
            pid: child.id(), name:"cmd.exe".into(), tool:Agy,
            creation_filetime:creation_time(child.as_raw_handle()), path:image_path(child.as_raw_handle()),
            kind:Kind::Cli, checked, session_candidate:true,
        };
        let rows = [row(&a,true),row(&b,false)];
        assert!(stop_reviewed(&rows, &rows[..1]).is_err());
        assert!(a.try_wait().unwrap().is_none());
        let result = stop_reviewed(&rows, &rows);
        let ended = a.try_wait().unwrap().is_some();
        let spared = b.try_wait().unwrap().is_none();
        let _ = a.kill();
        let _ = b.kill();
        a.wait().unwrap();
        b.wait().unwrap();
        result.unwrap();
        assert!(ended && spared);
    }

    #[test]
    fn rejects_reused_or_unapproved_pid() {
        let mut p = RunningProcess {
            pid: 42, name: "agy.exe".into(), tool: Agy, creation_filetime: Some(100),
            kind: Kind::Cli, checked: true, path: Some("C:/agy.exe".into()), session_candidate: true,
        };
        let approved = p.clone();
        assert!(same_process(&p, &approved));
        p.creation_filetime = Some(101);
        assert!(!same_process(&p, &approved));
        p.creation_filetime = Some(100);
        p.pid = 43;
        assert!(!same_process(&p, &approved));
        p.pid = 42;
        p.path = Some("C:/other/agy.exe".into());
        assert!(!same_process(&p, &approved));
        p.path = approved.path.clone();
        p.kind = Kind::Unverified("ui.unverified");
        assert!(!same_process(&p, &approved));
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
