use crate::{
    instance::WM_APP_ACTIVATE,
    providers::{ALL_PROVIDERS, ProviderId},
    quota::cache::{Entry, QuotaCache, stale},
    store::Profile,
};
use chrono::{DateTime, Utc};
use std::{
    collections::{HashMap, VecDeque},
    ptr,
    sync::{Arc, Mutex, mpsc::Sender},
    thread::{self, JoinHandle},
};
use uuid::Uuid;
use windows_sys::Win32::{
    Foundation::{BOOL, HWND, LPARAM, LRESULT, POINT, WPARAM},
    System::{LibraryLoader::GetModuleHandleW, Threading::GetCurrentThreadId},
    UI::{
        HiDpi::{GetDpiForSystem, GetSystemMetricsForDpi},
        Input::KeyboardAndMouse::GetDoubleClickTime,
        Shell::{
            NIF_ICON, NIF_INFO, NIF_MESSAGE, NIF_TIP, NIIF_USER, NIM_ADD, NIM_DELETE, NIM_MODIFY,
            NOTIFYICONDATAW, NOTIFYICONDATAW_0, Shell_NotifyIconW,
        },
        WindowsAndMessaging::{
            AppendMenuW, CreateIconFromResourceEx, CreatePopupMenu, CreateWindowExW, DefWindowProcW,
            DestroyIcon, DestroyMenu, DispatchMessageW, EnumThreadWindows, GW_OWNER, GWLP_USERDATA,
            GetMessageW, GetWindow, GetWindowLongPtrW, HICON, HMENU, IsIconic,
            IsWindowVisible, KillTimer, MF_GRAYED, MF_POPUP, MF_SEPARATOR, MF_STRING, MSG, PostMessageW,
            PostQuitMessage, RegisterClassW, RegisterWindowMessageW, SM_CXSMICON, SW_RESTORE, SW_SHOW,
            SW_SHOWNA, SetForegroundWindow, SetTimer, SetWindowLongPtrW, ShowWindow, TPM_NONOTIFY,
            TPM_RETURNCMD, TPM_RIGHTBUTTON, TrackPopupMenu, TranslateMessage, WM_CLOSE, WM_CONTEXTMENU,
            WM_DESTROY, WM_DPICHANGED, WM_LBUTTONDBLCLK, WM_LBUTTONUP, WM_NULL, WM_RBUTTONUP, WM_TIMER,
            WM_USER, WNDCLASSW,
        },
    },
};

mod panel;

pub const TRAY_WINDOW_CLASS: &str = "AISwitchingTrayHostWindow";

const WM_APP_TRAY_ICON: u32 = WM_USER + 1;
const WM_APP_TRAY_UPDATE: u32 = WM_USER + 2;
const TRAY_ICON_ID: u32 = 1;

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum TrayAction {
    SwitchProfile { provider: ProviderId, profile_id: Uuid },
    RefreshProviderQuota(ProviderId),
    OpenWindow,
    CheckQuotaNow,
    Quit,
}

const LABEL_LIMIT: usize = 48;

#[derive(Clone)]
struct Tool {
    pid: ProviderId,
    profiles: Vec<(Uuid, String)>,
    active: Option<Uuid>,
    quota: Option<Entry>,
}

#[derive(Clone)]
pub struct TrayModel {
    pub running: usize,
    pub attention: usize,
    pub warning: bool,
    theme: crate::settings::Theme,
    meters: HashMap<Uuid, panel::Meters>,
    summaries: HashMap<Uuid, String>,
    tooltip: String,
    tools: Vec<Tool>,
}

#[derive(Default)]
struct MenuItem {
    label: String,
    enabled: bool,
    action: Option<TrayAction>,
    children: Vec<MenuItem>,
    separator: bool,
}

impl MenuItem {
    fn plain(label: &str, action: Option<TrayAction>) -> Self {
        Self { label: shorten(label, ""), enabled: action.is_some(), action, ..Default::default() }
    }
}

// Reserve room for quota and age even when the account name is long.
fn shorten(label: &str, suffix: &str) -> String {
    let text = label.replace(char::is_control, " ");
    let available = LABEL_LIMIT.saturating_sub(suffix.chars().count());
    let mut out: String = text.trim().chars().take(available).collect();
    if text.trim().chars().count() > available && available > 0 {
        out.pop();
        out.push('…');
    }
    out.push_str(suffix);
    out
}

pub fn build_tray_model(
    profiles: &[Profile],
    active: &HashMap<ProviderId, Uuid>,
    quotas: &QuotaCache,
) -> TrayModel {
    let mut tooltip = String::from("AI Center");
    let mut tools = Vec::new();
    for pid in ALL_PROVIDERS {
        let profiles: Vec<_> = profiles
            .iter()
            .filter(|p| p.provider == pid)
            .map(|p| (p.id, p.display_name().to_owned()))
            .collect();
        let current = profiles.iter().find(|(id, _)| Some(id) == active.get(&pid));
        let name = current.map_or(crate::i18n::t("tray.none"), |(_, name)| name.as_str());
        tooltip.push_str(&format!("\n{}: {name}", pid.display_name()));
        let active = current.map(|(id, _)| *id);
        tools.push(Tool {
            pid,
            profiles,
            active,
            quota: active.and_then(|id| quotas.get(pid, id)).cloned(),
        });
    }
    let summaries = profiles
        .iter()
        .filter_map(|p| {
            quotas.get(p.provider, p.id).map(|e| {
                let text = match &e.report.state {
                    crate::quota::QuotaState::Ok { .. } => e.report.state.counted_windows()
                        .map(|w| format!("{:.0}%", w.remaining_percent))
                        .collect::<Vec<_>>()
                        .join(" / "),
                    _ => "—".into(),
                };
                (
                    p.id,
                    format!(
                        "  {text}{}",
                        if e.error.is_some() || stale(&e.report, Utc::now()) { " *" } else { "" }
                    ),
                )
            })
        })
        .collect();
    TrayModel {
        running: 0,
        attention: 0,
        warning: false,
        theme: Default::default(),
        meters: HashMap::new(),
        summaries,
        tooltip: truncate_utf16_str(&tooltip, 127),
        tools,
    }
}

impl TrayModel {
    // Evaluate age at popup time, even if the main window has been hidden for hours.
    fn dashboard(&self) -> Vec<MenuItem> {
        let mut rows = vec![MenuItem::plain(
            &format!("AI Center · {}: {}", crate::i18n::t("desk.running"), crate::numbers::integer(self.running)),
            Some(TrayAction::OpenWindow),
        )];
        if self.attention > 0 {
            rows.push(MenuItem::plain(
                &format!("{}: {}", crate::i18n::t("desk.pending"), crate::numbers::integer(self.attention)),
                Some(TrayAction::OpenWindow),
            ));
        }
        for tool in &self.tools {
            rows.push(MenuItem::plain(tool.pid.display_name(), None));
            for (id, name) in &tool.profiles {
                let mark = if Some(*id) == tool.active { "●" } else { "○" };
                let text =
                    shorten(&format!("{mark} {name}"), self.summaries.get(id).map_or("", String::as_str));
                let action = if Some(*id) == tool.active {
                    TrayAction::RefreshProviderQuota(tool.pid)
                } else {
                    TrayAction::SwitchProfile { provider: tool.pid, profile_id: *id }
                };
                rows.push(MenuItem::plain(&text, Some(action)));
            }
        }
        rows.push(MenuItem::plain(crate::i18n::t("tray.check"), Some(TrayAction::CheckQuotaNow)));
        rows
    }

    fn menu(&self, now: DateTime<Utc>) -> Vec<MenuItem> {
        let mut rows = vec![MenuItem::plain("AI Center", None)];
        for tool in &self.tools {
            let pid = tool.pid;
            let name = tool
                .profiles
                .iter()
                .find(|(id, _)| Some(*id) == tool.active)
                .map_or(crate::i18n::t("tray.none"), |(_, name)| name.as_str());
            let mut suffix = String::new();
            let mut line = crate::i18n::t("tray.unchecked").to_owned();
            if let Some(entry) = &tool.quota {
                if let Some(w) = entry.window().filter(|w| w.kind() == crate::quota::WindowKind::FiveHour) {
                    suffix = tr!("tray.percent", percent = format!("{:.0}", w.remaining_percent));
                    if entry.error.is_some() || stale(&entry.report, now) {
                        suffix.push_str(crate::i18n::t("tray.stale"));
                    }
                }
                line = shorten(&entry.summary(pid), &format!(" · {}", entry.age(now)));
            }
            let mut children =
                vec![MenuItem::plain(&line, tool.active.map(|_| TrayAction::RefreshProviderQuota(pid)))];
            if let Some(error) = tool.quota.as_ref().and_then(|entry| entry.error_label(pid, true)) {
                children.push(MenuItem::plain(&error, None));
            }
            if tool.profiles.is_empty() {
                children.push(MenuItem::plain(crate::i18n::t("tray.empty"), None));
            }
            for &(id, ref name) in &tool.profiles {
                let mark = if Some(id) == tool.active { "●" } else { "○" };
                children.push(MenuItem::plain(
                    &format!("{mark} {name}"),
                    Some(TrayAction::SwitchProfile { provider: pid, profile_id: id }),
                ));
            }
            rows.push(MenuItem {
                label: shorten(&format!("{}: {name}", pid.display_name()), &suffix),
                enabled: true,
                children,
                ..Default::default()
            });
        }
        rows.push(MenuItem { separator: true, ..Default::default() });
        rows.push(MenuItem::plain(crate::i18n::t("tray.open"), Some(TrayAction::OpenWindow)));
        rows.push(MenuItem::plain(crate::i18n::t("tray.check"), Some(TrayAction::CheckQuotaNow)));
        rows.push(MenuItem::plain(crate::i18n::t("tray.quit"), Some(TrayAction::Quit)));
        rows
    }
}

pub(crate) fn truncate_utf16_str(text: &str, max_units: usize) -> String {
    let mut out = String::new();
    let mut units = 0;
    for ch in text.chars() {
        let ch_units = ch.len_utf16();
        if units + ch_units > max_units {
            break;
        }
        out.push(ch);
        units += ch_units;
    }
    out
}

fn copy_wide_into<const N: usize>(dest: &mut [u16; N], text: &str) {
    dest.fill(0);
    let max_units = N.saturating_sub(1);
    let mut idx = 0;
    for ch in text.chars() {
        let mut buf = [0u16; 2];
        let encoded = ch.encode_utf16(&mut buf);
        if idx + encoded.len() > max_units {
            break;
        }
        for &mut u in encoded {
            dest[idx] = u;
            idx += 1;
        }
    }
}

enum TrayUpdate {
    Model(TrayModel),
    Balloon { title: String, body: String, is_warning: bool },
    Shutdown,
}

pub struct TrayHandle {
    hwnd: isize,
    queue: Arc<Mutex<VecDeque<TrayUpdate>>>,
    thread: Option<JoinHandle<()>>,
}

impl TrayHandle {
    pub fn start(initial_model: TrayModel, action_tx: Sender<TrayAction>) -> Option<Self> {
        let queue = Arc::new(Mutex::new(VecDeque::new()));
        let queue_bg = Arc::clone(&queue);
        let (ready_tx, ready_rx) = std::sync::mpsc::channel::<Option<isize>>();

        let thread = thread::Builder::new()
            .name("aiswitching-tray".to_owned())
            .spawn(move || {
                run_tray_thread(initial_model, action_tx, queue_bg, ready_tx);
            })
            .ok()?;

        let hwnd = ready_rx.recv().ok().flatten()?;
        Some(Self { hwnd, queue, thread: Some(thread) })
    }

    pub fn update_model(&self, model: TrayModel) {
        self.push_update(TrayUpdate::Model(model));
    }

    pub fn show_balloon(&self, title: &str, body: &str, is_warning: bool) {
        self.push_update(TrayUpdate::Balloon {
            title: title.to_owned(),
            body: body.to_owned(),
            is_warning,
        });
    }

    pub fn shutdown(&mut self) {
        self.push_update(TrayUpdate::Shutdown);
        if let Some(handle) = self.thread.take() {
            let _ = handle.join();
        }
    }

    fn push_update(&self, update: TrayUpdate) {
        if let Ok(mut guard) = self.queue.lock() {
            guard.push_back(update);
        }
        unsafe {
            PostMessageW(self.hwnd as HWND, WM_APP_TRAY_UPDATE, 0, 0);
        }
    }
}

impl Drop for TrayHandle {
    fn drop(&mut self) {
        self.shutdown();
    }
}

struct TrayWindowState {
    model: TrayModel,
    action_tx: Sender<TrayAction>,
    queue: Arc<Mutex<VecDeque<TrayUpdate>>>,
    hicon: HICON,
    taskbar_created_msg: u32,
    popup: HWND,
    version4: bool,
    skip_up: bool,
}

fn run_tray_thread(
    initial_model: TrayModel,
    action_tx: Sender<TrayAction>,
    queue: Arc<Mutex<VecDeque<TrayUpdate>>>,
    ready_tx: Sender<Option<isize>>,
) {
    unsafe {
        panel::init_dpi();
        let hinstance = GetModuleHandleW(ptr::null());
        let class_name = wide(TRAY_WINDOW_CLASS);
        let title = wide(crate::i18n::t("tray.host"));

        let wc = WNDCLASSW {
            lpfnWndProc: Some(tray_wnd_proc),
            hInstance: hinstance,
            lpszClassName: class_name.as_ptr(),
            ..std::mem::zeroed()
        };
        RegisterClassW(&wc);

        let hwnd = CreateWindowExW(
            0,
            class_name.as_ptr(),
            title.as_ptr(),
            0,
            0,
            0,
            0,
            0,
            ptr::null_mut(),
            ptr::null_mut(),
            hinstance,
            ptr::null(),
        );
        if hwnd.is_null() {
            let _ = ready_tx.send(None);
            return;
        }

        let hicon = create_tray_icon(initial_model.warning);
        if hicon.is_null() {
            let _ = ready_tx.send(None);
            return;
        }
        let taskbar_msg_name = wide("TaskbarCreated");
        let taskbar_created_msg = RegisterWindowMessageW(taskbar_msg_name.as_ptr());

        let state = Box::new(TrayWindowState {
            version4: add_tray_icon(hwnd, hicon, &initial_model.tooltip),
            popup: panel::create(hwnd, action_tx.clone()),
            model: initial_model.clone(),
            action_tx,
            queue,
            hicon,
            taskbar_created_msg,
            skip_up: false,
        });
        let state_ptr = Box::into_raw(state);
        SetWindowLongPtrW(hwnd, GWLP_USERDATA, state_ptr as isize);

        let _ = ready_tx.send(Some(hwnd as isize));

        let mut msg: MSG = std::mem::zeroed();
        while GetMessageW(&mut msg, ptr::null_mut(), 0, 0) > 0 {
            TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }

        remove_tray_icon(hwnd);
        let state_box = Box::from_raw(state_ptr);
        panel::destroy(state_box.popup);
        DestroyIcon(state_box.hicon);
    }
}

unsafe extern "system" fn tray_wnd_proc(hwnd: HWND, msg: u32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    let state_ptr = unsafe { GetWindowLongPtrW(hwnd, GWLP_USERDATA) } as *mut TrayWindowState;

    if !state_ptr.is_null() {
        let state = unsafe { &mut *state_ptr };

        let recreated = state.taskbar_created_msg != 0 && msg == state.taskbar_created_msg;
        if recreated || msg == WM_DPICHANGED {
            let icon = create_tray_icon(state.model.warning);
            if !icon.is_null() {
                unsafe { DestroyIcon(std::mem::replace(&mut state.hicon, icon)) };
            }
            if recreated {
                state.version4 = unsafe { add_tray_icon(hwnd, state.hicon, &state.model.tooltip) };
            } else {
                unsafe { update_tray_tooltip(hwnd, state.hicon, &state.model.tooltip) };
            }
            return 0;
        }

        match msg {
            WM_TIMER if wparam == 101 => {
                unsafe {
                    KillTimer(hwnd, 101);
                    panel::toggle(hwnd, state);
                }
                return 0;
            }
            panel::MENU => {
                unsafe { show_context_menu(hwnd, state, false) };
                return 0;
            }
            WM_APP_TRAY_ICON => {
                let mouse_msg = (lparam as u32) & 0xFFFF;
                // Version 4 sends WM_CONTEXTMENU in addition to the raw right-button events.
                if matches!(mouse_msg, WM_CONTEXTMENU | panel::KEY_SELECT)
                    || (!state.version4 && mouse_msg == WM_RBUTTONUP)
                {
                    unsafe {
                        KillTimer(hwnd, 101);
                        if panel::shift_down() {
                            panel::hide(state.popup);
                            show_context_menu(hwnd, state, false);
                        } else {
                            panel::toggle(hwnd, state);
                        }
                    }
                } else if mouse_msg == WM_LBUTTONUP {
                    if !std::mem::take(&mut state.skip_up) {
                        unsafe {
                            SetTimer(hwnd, 101, GetDoubleClickTime(), None);
                        }
                    }
                } else if mouse_msg == WM_LBUTTONDBLCLK {
                    state.skip_up = true;
                    unsafe {
                        KillTimer(hwnd, 101);
                        panel::hide(state.popup);
                    }
                    let _ = state.action_tx.send(TrayAction::OpenWindow);
                }
                return 0;
            }
            WM_APP_TRAY_UPDATE => {
                let pending: Vec<TrayUpdate> =
                    state.queue.lock().map(|mut q| q.drain(..).collect()).unwrap_or_default();
                for update in pending {
                    match update {
                        TrayUpdate::Model(model) => {
                            if model.warning != state.model.warning {
                                let icon = create_tray_icon(model.warning);
                                if !icon.is_null() {
                                    unsafe {
                                        DestroyIcon(std::mem::replace(&mut state.hicon, icon));
                                    }
                                }
                            }
                            state.model = model;
                            unsafe { panel::refresh(state.popup, &state.model) };
                            unsafe { update_tray_tooltip(hwnd, state.hicon, &state.model.tooltip) };
                        }
                        TrayUpdate::Balloon { title, body, is_warning } => {
                            unsafe { show_tray_balloon(hwnd, state.hicon, &title, &body, is_warning) };
                        }
                        TrayUpdate::Shutdown => {
                            unsafe {
                                remove_tray_icon(hwnd);
                                PostQuitMessage(0);
                            }
                            return 0;
                        }
                    }
                }
                return 0;
            }
            WM_APP_ACTIVATE => {
                let _ = state.action_tx.send(TrayAction::OpenWindow);
                return 0;
            }
            WM_DESTROY => {
                unsafe { PostQuitMessage(0) };
                return 0;
            }
            _ => {}
        }
    }

    unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) }
}

unsafe fn append_items(menu: HMENU, items: &[MenuItem], actions: &mut Vec<TrayAction>) {
    for item in items {
        if item.separator {
            unsafe { AppendMenuW(menu, MF_SEPARATOR, 0, ptr::null()) };
            continue;
        }
        let mut flags = MF_STRING;
        if !item.enabled {
            flags |= MF_GRAYED;
        }
        let id = if !item.children.is_empty() {
            let sub = unsafe { CreatePopupMenu() };
            if sub.is_null() {
                continue;
            }
            unsafe { append_items(sub, &item.children, actions) };
            flags |= MF_POPUP;
            sub as usize
        } else if let Some(action) = &item.action {
            actions.push(action.clone());
            actions.len()
        } else {
            0
        };
        let label = wide(&item.label.replace('&', "&&"));
        if unsafe { AppendMenuW(menu, flags, id, label.as_ptr()) } == 0 && flags & MF_POPUP != 0 {
            unsafe { DestroyMenu(id as HMENU) };
        }
    }
}

unsafe fn show_context_menu(hwnd: HWND, state: &TrayWindowState, mini: bool) {
    let root_menu = unsafe { CreatePopupMenu() };
    if root_menu.is_null() {
        return;
    }
    let mut actions = Vec::new();
    let rows = if mini { state.model.dashboard() } else { state.model.menu(Utc::now()) };
    let tx = state.action_tx.clone();
    unsafe { append_items(root_menu, &rows, &mut actions) };

    let pt = unsafe { panel::icon_point(hwnd) };
    unsafe { SetForegroundWindow(hwnd) };
    let selected = unsafe {
        TrackPopupMenu(
            root_menu,
            TPM_RIGHTBUTTON | TPM_RETURNCMD | TPM_NONOTIFY,
            pt.x,
            pt.y,
            0,
            hwnd,
            ptr::null(),
        )
    };
    unsafe { PostMessageW(hwnd, WM_NULL, 0, 0) };

    if selected > 0 {
        let idx = (selected as usize).saturating_sub(1);
        if let Some(action) = actions.get(idx) {
            let _ = tx.send(action.clone());
        }
    }

    // DestroyMenu recursively releases attached submenus.
    unsafe { DestroyMenu(root_menu) };
}

unsafe fn base_nid(hwnd: HWND) -> NOTIFYICONDATAW {
    let mut nid: NOTIFYICONDATAW = unsafe { std::mem::zeroed() };
    nid.cbSize = std::mem::size_of::<NOTIFYICONDATAW>() as u32;
    nid.hWnd = hwnd;
    nid.uID = TRAY_ICON_ID;
    nid
}

unsafe fn add_tray_icon(hwnd: HWND, hicon: HICON, tooltip: &str) -> bool {
    let mut nid = unsafe { base_nid(hwnd) };
    nid.uFlags = NIF_MESSAGE | NIF_ICON | NIF_TIP | windows_sys::Win32::UI::Shell::NIF_SHOWTIP;
    nid.uCallbackMessage = WM_APP_TRAY_ICON;
    nid.hIcon = hicon;
    copy_wide_into(&mut nid.szTip, tooltip);
    unsafe {
        use windows_sys::Win32::UI::Shell::{NIM_SETVERSION, NOTIFYICON_VERSION_4};
        Shell_NotifyIconW(NIM_ADD, &nid);
        nid.Anonymous.uVersion = NOTIFYICON_VERSION_4;
        Shell_NotifyIconW(NIM_SETVERSION, &nid) != 0
    }
}

unsafe fn update_tray_tooltip(hwnd: HWND, hicon: HICON, tooltip: &str) {
    let mut nid = unsafe { base_nid(hwnd) };
    nid.uFlags = NIF_ICON | NIF_TIP | windows_sys::Win32::UI::Shell::NIF_SHOWTIP;
    nid.hIcon = hicon;
    copy_wide_into(&mut nid.szTip, tooltip);
    unsafe { Shell_NotifyIconW(NIM_MODIFY, &nid) };
}

unsafe fn show_tray_balloon(hwnd: HWND, icon: HICON, title: &str, body: &str, is_warning: bool) {
    let mut nid = unsafe { base_nid(hwnd) };
    nid.uFlags = NIF_INFO;
    if is_warning {
        copy_wide_into(&mut nid.szInfoTitle, &tr!("tray.warning", title = title));
    } else {
        copy_wide_into(&mut nid.szInfoTitle, title);
    }
    copy_wide_into(&mut nid.szInfo, body);
    nid.dwInfoFlags = NIIF_USER;
    nid.hBalloonIcon = icon;
    nid.Anonymous = NOTIFYICONDATAW_0 { uTimeout: 5000 };
    unsafe { Shell_NotifyIconW(NIM_MODIFY, &nid) };
}

unsafe fn remove_tray_icon(hwnd: HWND) {
    let nid = unsafe { base_nid(hwnd) };
    unsafe { Shell_NotifyIconW(NIM_DELETE, &nid) };
}

fn create_tray_icon(warning: bool) -> HICON {
    unsafe {
        let px = GetSystemMetricsForDpi(SM_CXSMICON, GetDpiForSystem());
        sized_icon(px, warning)
    }
}

fn sized_icon(px: i32, warning: bool) -> HICON {
    unsafe {
        let png = crate::branding::tray_png(px, warning);
        // Windows accepts a PNG directly as an RT_ICON payload.
        CreateIconFromResourceEx(png.as_ptr(), png.len() as u32, 1, 0x30000, px, px, 0)
    }
}

pub fn find_current_thread_main_window() -> isize {
    unsafe extern "system" fn enum_proc(hwnd: HWND, lparam: LPARAM) -> BOOL {
        if unsafe { GetWindow(hwnd, GW_OWNER) }.is_null() {
            let out = unsafe { &mut *(lparam as *mut isize) };
            *out = hwnd as isize;
            return 0;
        }
        1
    }

    let mut found: isize = 0;
    let tid = unsafe { GetCurrentThreadId() };
    unsafe {
        EnumThreadWindows(tid, Some(enum_proc), (&mut found as *mut isize) as LPARAM);
    }
    found
}

pub fn show_window_native(hwnd: isize) {
    if hwnd == 0 {
        return;
    }
    let hwnd = hwnd as HWND;
    unsafe {
        if IsIconic(hwnd) != 0 {
            ShowWindow(hwnd, SW_RESTORE);
        } else {
            ShowWindow(hwnd, SW_SHOW);
        }
        SetForegroundWindow(hwnd);
    }
}

pub fn wake_and_close_window_native(hwnd: isize) {
    if hwnd == 0 {
        return;
    }
    let hwnd = hwnd as HWND;
    unsafe {
        if IsWindowVisible(hwnd) == 0 {
            ShowWindow(hwnd, SW_SHOWNA);
        }
        PostMessageW(hwnd, WM_CLOSE, 0, 0);
    }
}

fn wide(text: &str) -> Vec<u16> {
    text.encode_utf16().chain([0]).collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        providers::ProfileInfo,
        quota::{QuotaReport, QuotaState, QuotaWindow},
    };

    pub(super) fn make_profile(provider: ProviderId, name: &str) -> Profile {
        let now = Utc::now();
        Profile {
            id: Uuid::new_v4(),
            provider,
            name: name.to_owned(),
            label: Some(name.to_owned()),
            plan: None,
            info: ProfileInfo { auth_kind: "oauth".into(), ..Default::default() },
            note: None,
            color_tag: crate::store::ColorTag::None,
            created_at: now,
            updated_at: now,
            last_used: None,
        }
    }

    #[test]
    fn windows_accepts_tray_png() {
        for warning in [false, true] {
            let icon = create_tray_icon(warning);
            assert!(!icon.is_null());
            unsafe { DestroyIcon(icon) };
        }
    }

    #[test]
    fn tray_tree_uses_cached_quota_and_plain_items() {
        let pid = ProviderId::Codex;
        let a = make_profile(pid, &"\u{1f600}".repeat(90));
        let b = make_profile(pid, "second");
        let active = HashMap::from([(pid, a.id)]);
        let mut cache = QuotaCache::default();
        let now = Utc::now();
        cache.record(
            pid,
            a.id,
            QuotaReport {
                fetched_at: now,
                retry_after: None,
                state: QuotaState::Ok {
                    plan: None,
                    limit_reached: false,
                    windows: vec![QuotaWindow {
                        group: None, description: None, kind: None,
                        label: "5h".into(),
                        remaining_percent: 90.,
                        reset_at: Some(now),
                        disabled: false,
                    }],
                },
            },
        );
        let model = build_tray_model(&[a, b], &active, &cache);
        let dashboard = model.dashboard();
        assert!(dashboard.iter().any(|r| r.label.contains("90%") && r.action==Some(TrayAction::RefreshProviderQuota(pid))));
        assert!(
            dashboard.iter().any(|r| r.label.contains("second")
                && matches!(r.action, Some(TrayAction::SwitchProfile { .. })))
        );
        let rows = model.menu(now);
        assert_eq!(rows.len(), 8);
        assert!(rows[4].separator);
        assert!(rows[1..4].iter().all(|r| !r.children.is_empty()));
        assert!(rows[5..].iter().all(|r| r.action.is_some()));
        for row in rows.iter().chain(rows.iter().flat_map(|r| &r.children)) {
            assert!(row.label.chars().count() <= 48);
            assert!(!row.label.starts_with(' '));
        }
        assert!(rows[1].label.contains("5h 90%"));
        let sub = &rows[1].children;
        assert!(sub[0].label.contains("90%"));
        assert!(sub[0].label.contains("checked"));
        assert!(sub[0].label.contains("stale"));
        assert_eq!(sub[0].action, Some(TrayAction::RefreshProviderQuota(pid)));
        assert!(sub[1].label.starts_with("● ") && sub[1].label.ends_with('…'));
        assert!(sub[2].label.starts_with("○ "));
        assert!(!rows[2].children[0].enabled);
    }

    #[test]
    fn tooltip_truncates_safely_within_win32_limit() {
        let long_name = "a".repeat(80);
        let p1 = make_profile(ProviderId::Codex, &long_name);
        let p2 = make_profile(ProviderId::Claude, &long_name);
        let p3 = make_profile(ProviderId::Agy, &long_name);
        let mut active = HashMap::new();
        active.insert(ProviderId::Codex, p1.id);
        active.insert(ProviderId::Claude, p2.id);
        active.insert(ProviderId::Agy, p3.id);

        let model = build_tray_model(&[p1, p2, p3], &active, &QuotaCache::default());
        assert!(model.tooltip.encode_utf16().count() <= 127);
    }
}
