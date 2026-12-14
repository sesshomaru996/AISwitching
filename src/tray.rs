use crate::{
    instance::WM_APP_ACTIVATE,
    providers::{ALL_PROVIDERS, ProviderId},
    quota::{QuotaReport, QuotaState, select_five_hour_window},
    store::Profile,
};
use chrono::{DateTime, Local, Utc};
use std::{
    collections::{HashMap, VecDeque},
    ptr,
    sync::{Arc, Mutex, mpsc::Sender},
    thread::{self, JoinHandle},
};
use uuid::Uuid;
use windows_sys::Win32::{
    Foundation::{BOOL, HWND, LPARAM, LRESULT, POINT, WPARAM},
    System::{
        LibraryLoader::GetModuleHandleW,
        Threading::GetCurrentThreadId,
    },
    UI::{
        Shell::{
            NIF_ICON, NIF_INFO, NIF_MESSAGE, NIF_TIP, NIIF_INFO, NIIF_WARNING, NIM_ADD,
            NIM_DELETE, NIM_MODIFY, NOTIFYICONDATAW, NOTIFYICONDATAW_0, Shell_NotifyIconW,
        },
        WindowsAndMessaging::{
            AppendMenuW, CreateIcon, CreatePopupMenu, CreateWindowExW, DefWindowProcW,
            DestroyIcon, DestroyMenu, DispatchMessageW, EnumThreadWindows, GW_OWNER, GetCursorPos,
            GetMessageW, GetWindow, GWLP_USERDATA, HICON, HMENU, IDI_APPLICATION, IsIconic,
            IsWindowVisible, LoadIconW, MF_CHECKED, MF_GRAYED, MF_POPUP, MF_SEPARATOR, MF_STRING,
            MSG, PostMessageW, PostQuitMessage, RegisterClassW, RegisterWindowMessageW, SW_RESTORE,
            SW_SHOW, SW_SHOWNA, SetForegroundWindow, SetWindowLongPtrW, ShowWindow, TPM_NONOTIFY,
            TPM_RETURNCMD, TPM_RIGHTBUTTON, TrackPopupMenu, TranslateMessage, WM_CLOSE,
            WM_CONTEXTMENU, WM_DESTROY, WM_LBUTTONDBLCLK, WM_NULL, WM_RBUTTONUP, WM_USER,
            WNDCLASSW, GetWindowLongPtrW,
        },
    },
};

pub const TRAY_WINDOW_CLASS: &str = "AISwitchingTrayHostWindow";

const WM_APP_TRAY_ICON: u32 = WM_USER + 1;
const WM_APP_TRAY_UPDATE: u32 = WM_USER + 2;
const TRAY_ICON_ID: u32 = 1;

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum TrayAction {
    SwitchProfile {
        provider: ProviderId,
        profile_id: Uuid,
    },
    RefreshProviderQuota(ProviderId),
    OpenWindow,
    CheckQuotaNow,
    Quit,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TraySubmenuItem {
    pub label: String,
    pub checked: bool,
    pub enabled: bool,
    pub action: Option<TrayAction>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum TrayMenuEntry {
    Header(String),
    Separator,
    Submenu {
        title: String,
        items: Vec<TraySubmenuItem>,
    },
    Action {
        label: String,
        action: TrayAction,
        enabled: bool,
    },
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TrayModel {
    pub tooltip: String,
    pub entries: Vec<TrayMenuEntry>,
}

pub fn build_tray_model(
    profiles: &[Profile],
    active: &HashMap<ProviderId, Uuid>,
    quotas: &HashMap<Uuid, QuotaReport>,
) -> TrayModel {
    build_tray_model_with_fmt(profiles, active, quotas, |dt| {
        dt.with_timezone(&Local).format("%H:%M").to_string()
    })
}

pub fn build_tray_model_with_fmt<F>(
    profiles: &[Profile],
    active: &HashMap<ProviderId, Uuid>,
    quotas: &HashMap<Uuid, QuotaReport>,
    format_hm: F,
) -> TrayModel
where
    F: Fn(DateTime<Utc>) -> String,
{
    let mut entries = Vec::new();
    entries.push(TrayMenuEntry::Header("AISwitching".to_owned()));
    entries.push(TrayMenuEntry::Separator);

    let mut tooltip_lines = vec!["AISwitching".to_owned()];

    for pid in ALL_PROVIDERS {
        let provider_profiles: Vec<&Profile> = profiles
            .iter()
            .filter(|p| p.provider == pid)
            .collect();
        let active_id = active.get(&pid).copied();
        let active_profile = active_id.and_then(|id| {
            provider_profiles.iter().copied().find(|p| p.id == id)
        });

        let active_label = active_profile
            .map(|p| p.name.as_str())
            .unwrap_or("Chưa chọn");
        tooltip_lines.push(format!("{}: {}", pid.display_name(), active_label));

        let items = if provider_profiles.is_empty() {
            vec![TraySubmenuItem {
                label: "(Chưa có hồ sơ)".to_owned(),
                checked: false,
                enabled: false,
                action: None,
            }]
        } else {
            provider_profiles
                .iter()
                .map(|profile| TraySubmenuItem {
                    label: profile.name.clone(),
                    checked: active_id == Some(profile.id),
                    enabled: true,
                    action: Some(TrayAction::SwitchProfile {
                        provider: pid,
                        profile_id: profile.id,
                    }),
                })
                .collect()
        };

        entries.push(TrayMenuEntry::Submenu {
            title: format!("{}: {}", pid.display_name(), active_label),
            items,
        });

        let quota_label = format_quick_quota_line(
            active_profile.and_then(|p| quotas.get(&p.id)),
            &format_hm,
        );
        entries.push(TrayMenuEntry::Action {
            label: quota_label,
            action: TrayAction::RefreshProviderQuota(pid),
            enabled: active_profile.is_some(),
        });
    }

    entries.push(TrayMenuEntry::Separator);
    entries.push(TrayMenuEntry::Action {
        label: "Mở cửa sổ".to_owned(),
        action: TrayAction::OpenWindow,
        enabled: true,
    });
    entries.push(TrayMenuEntry::Action {
        label: "Kiểm tra quota ngay".to_owned(),
        action: TrayAction::CheckQuotaNow,
        enabled: true,
    });
    entries.push(TrayMenuEntry::Separator);
    entries.push(TrayMenuEntry::Action {
        label: "Thoát".to_owned(),
        action: TrayAction::Quit,
        enabled: true,
    });

    let tooltip = truncate_utf16_str(&tooltip_lines.join("\n"), 127);

    TrayModel { tooltip, entries }
}

fn format_quick_quota_line<F>(report: Option<&QuotaReport>, format_hm: &F) -> String
where
    F: Fn(DateTime<Utc>) -> String,
{
    let Some(report) = report else {
        return "  Quota: chưa kiểm tra (bấm để kiểm tra)".to_owned();
    };
    let checked_hm = format_hm(report.fetched_at);
    match &report.state {
        QuotaState::Ok { windows, .. } => {
            if let Some(win) = select_five_hour_window(windows) {
                let pct = win.remaining_percent.clamp(0.0, 100.0);
                match win.reset_at {
                    Some(reset) => format!(
                        "  5h: {:.0}% còn · reset {} (đã kiểm tra {})",
                        pct,
                        format_hm(reset),
                        checked_hm
                    ),
                    None => format!("  5h: {:.0}% còn (đã kiểm tra {})", pct, checked_hm),
                }
            } else {
                format!("  Quota: không có dữ liệu (đã kiểm tra {checked_hm})")
            }
        }
        QuotaState::Message(msg)
        | QuotaState::RateLimited(msg)
        | QuotaState::Error(msg) => {
            let short = truncate_chars(msg, 48);
            format!("  Quota: {short} (đã kiểm tra {checked_hm})")
        }
    }
}

fn truncate_chars(text: &str, max_chars: usize) -> String {
    let mut out: String = text.chars().take(max_chars).collect();
    if text.chars().count() > max_chars {
        out.push('…');
    }
    out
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
    Balloon {
        title: String,
        body: String,
        is_warning: bool,
    },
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
        Some(Self {
            hwnd,
            queue,
            thread: Some(thread),
        })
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
    owns_icon: bool,
    taskbar_created_msg: u32,
}

fn run_tray_thread(
    initial_model: TrayModel,
    action_tx: Sender<TrayAction>,
    queue: Arc<Mutex<VecDeque<TrayUpdate>>>,
    ready_tx: Sender<Option<isize>>,
) {
    unsafe {
        let hinstance = GetModuleHandleW(ptr::null());
        let class_name = wide(TRAY_WINDOW_CLASS);
        let title = wide("AISwitching Tray");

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

        let (hicon, owns_icon) = create_tray_icon(hinstance);
        let taskbar_msg_name = wide("TaskbarCreated");
        let taskbar_created_msg = RegisterWindowMessageW(taskbar_msg_name.as_ptr());

        let state = Box::new(TrayWindowState {
            model: initial_model.clone(),
            action_tx,
            queue,
            hicon,
            owns_icon,
            taskbar_created_msg,
        });
        let state_ptr = Box::into_raw(state);
        SetWindowLongPtrW(hwnd, GWLP_USERDATA, state_ptr as isize);

        add_tray_icon(hwnd, hicon, &initial_model.tooltip);

        let _ = ready_tx.send(Some(hwnd as isize));

        let mut msg: MSG = std::mem::zeroed();
        while GetMessageW(&mut msg, ptr::null_mut(), 0, 0) > 0 {
            TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }

        remove_tray_icon(hwnd);
        let state_box = Box::from_raw(state_ptr);
        if state_box.owns_icon && !state_box.hicon.is_null() {
            DestroyIcon(state_box.hicon);
        }
    }
}

unsafe extern "system" fn tray_wnd_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    let state_ptr = unsafe { GetWindowLongPtrW(hwnd, GWLP_USERDATA) } as *mut TrayWindowState;

    if !state_ptr.is_null() {
        let state = unsafe { &mut *state_ptr };

        if state.taskbar_created_msg != 0 && msg == state.taskbar_created_msg {
            unsafe { add_tray_icon(hwnd, state.hicon, &state.model.tooltip) };
            return 0;
        }

        match msg {
            WM_APP_TRAY_ICON => {
                let mouse_msg = (lparam as u32) & 0xFFFF;
                if mouse_msg == WM_RBUTTONUP || mouse_msg == WM_CONTEXTMENU {
                    unsafe { show_context_menu(hwnd, state) };
                } else if mouse_msg == WM_LBUTTONDBLCLK {
                    let _ = state.action_tx.send(TrayAction::OpenWindow);
                }
                return 0;
            }
            WM_APP_TRAY_UPDATE => {
                let pending: Vec<TrayUpdate> = state
                    .queue
                    .lock()
                    .map(|mut q| q.drain(..).collect())
                    .unwrap_or_default();
                for update in pending {
                    match update {
                        TrayUpdate::Model(model) => {
                            state.model = model;
                            unsafe { update_tray_tooltip(hwnd, state.hicon, &state.model.tooltip) };
                        }
                        TrayUpdate::Balloon {
                            title,
                            body,
                            is_warning,
                        } => {
                            unsafe { show_tray_balloon(hwnd, &title, &body, is_warning) };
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

unsafe fn show_context_menu(hwnd: HWND, state: &TrayWindowState) {
    let root_menu = unsafe { CreatePopupMenu() };
    if root_menu.is_null() {
        return;
    }

    let mut actions: Vec<TrayAction> = Vec::new();
    let mut submenus: Vec<HMENU> = Vec::new();

    for entry in &state.model.entries {
        match entry {
            TrayMenuEntry::Header(text) => {
                let w = wide(text);
                unsafe { AppendMenuW(root_menu, MF_STRING | MF_GRAYED, 0, w.as_ptr()) };
            }
            TrayMenuEntry::Separator => {
                unsafe { AppendMenuW(root_menu, MF_SEPARATOR, 0, ptr::null()) };
            }
            TrayMenuEntry::Submenu { title, items } => {
                let sub = unsafe { CreatePopupMenu() };
                if !sub.is_null() {
                    submenus.push(sub);
                    for item in items {
                        let mut flags = MF_STRING;
                        if item.checked {
                            flags |= MF_CHECKED;
                        }
                        if !item.enabled {
                            flags |= MF_GRAYED;
                        }
                        let cmd_id = if let Some(action) = &item.action {
                            actions.push(action.clone());
                            actions.len()
                        } else {
                            0
                        };
                        let w = wide(&item.label);
                        unsafe { AppendMenuW(sub, flags, cmd_id, w.as_ptr()) };
                    }
                    let w_title = wide(title);
                    unsafe { AppendMenuW(root_menu, MF_POPUP, sub as usize, w_title.as_ptr()) };
                }
            }
            TrayMenuEntry::Action {
                label,
                action,
                enabled,
            } => {
                actions.push(action.clone());
                let cmd_id = actions.len();
                let mut flags = MF_STRING;
                if !enabled {
                    flags |= MF_GRAYED;
                }
                let w = wide(label);
                unsafe { AppendMenuW(root_menu, flags, cmd_id, w.as_ptr()) };
            }
        }
    }

    let mut pt = POINT { x: 0, y: 0 };
    unsafe { GetCursorPos(&mut pt) };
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
            let _ = state.action_tx.send(action.clone());
        }
    }

    for sub in submenus {
        unsafe { DestroyMenu(sub) };
    }
    unsafe { DestroyMenu(root_menu) };
}

unsafe fn base_nid(hwnd: HWND) -> NOTIFYICONDATAW {
    let mut nid: NOTIFYICONDATAW = unsafe { std::mem::zeroed() };
    nid.cbSize = std::mem::size_of::<NOTIFYICONDATAW>() as u32;
    nid.hWnd = hwnd;
    nid.uID = TRAY_ICON_ID;
    nid
}

unsafe fn add_tray_icon(hwnd: HWND, hicon: HICON, tooltip: &str) {
    let mut nid = unsafe { base_nid(hwnd) };
    nid.uFlags = NIF_MESSAGE | NIF_ICON | NIF_TIP;
    nid.uCallbackMessage = WM_APP_TRAY_ICON;
    nid.hIcon = hicon;
    copy_wide_into(&mut nid.szTip, tooltip);
    unsafe { Shell_NotifyIconW(NIM_ADD, &nid) };
}

unsafe fn update_tray_tooltip(hwnd: HWND, hicon: HICON, tooltip: &str) {
    let mut nid = unsafe { base_nid(hwnd) };
    nid.uFlags = NIF_ICON | NIF_TIP;
    nid.hIcon = hicon;
    copy_wide_into(&mut nid.szTip, tooltip);
    unsafe { Shell_NotifyIconW(NIM_MODIFY, &nid) };
}

unsafe fn show_tray_balloon(hwnd: HWND, title: &str, body: &str, is_warning: bool) {
    let mut nid = unsafe { base_nid(hwnd) };
    nid.uFlags = NIF_INFO;
    copy_wide_into(&mut nid.szInfoTitle, title);
    copy_wide_into(&mut nid.szInfo, body);
    nid.dwInfoFlags = if is_warning { NIIF_WARNING } else { NIIF_INFO };
    nid.Anonymous = NOTIFYICONDATAW_0 { uTimeout: 5000 };
    unsafe { Shell_NotifyIconW(NIM_MODIFY, &nid) };
}

unsafe fn remove_tray_icon(hwnd: HWND) {
    let nid = unsafe { base_nid(hwnd) };
    unsafe { Shell_NotifyIconW(NIM_DELETE, &nid) };
}

unsafe fn create_tray_icon(hinstance: windows_sys::Win32::Foundation::HINSTANCE) -> (HICON, bool) {
    // 16x16 32bpp BGRA rounded badge icon (blue accent with white "A" mark)
    let mut xor = [0u8; 16 * 16 * 4];
    let mut and_mask = [0u8; 16 * 2];

    for y in 0..16usize {
        for x in 0..16usize {
            let corner = (x == 0 || x == 15) && (y == 0 || y == 15);
            if corner {
                let byte_idx = y * 2 + (x / 8);
                let bit = 7 - (x % 8);
                and_mask[byte_idx] |= 1 << bit;
                continue;
            }
            let is_glyph = matches!(
                (x, y),
                (7..=8, 3)
                    | (6, 4..=5)
                    | (9, 4..=5)
                    | (5, 6..=12)
                    | (10, 6..=12)
                    | (6..=9, 8)
            );
            let idx = (y * 16 + x) * 4;
            if is_glyph {
                xor[idx] = 255;
                xor[idx + 1] = 255;
                xor[idx + 2] = 255;
                xor[idx + 3] = 255;
            } else {
                // BGRA for #2E6CD6 (46, 108, 214)
                xor[idx] = 214;
                xor[idx + 1] = 108;
                xor[idx + 2] = 46;
                xor[idx + 3] = 255;
            }
        }
    }

    let icon = unsafe {
        CreateIcon(
            hinstance,
            16,
            16,
            1,
            32,
            and_mask.as_ptr(),
            xor.as_ptr(),
        )
    };
    if !icon.is_null() {
        return (icon, true);
    }
    let fallback = unsafe { LoadIconW(ptr::null_mut(), IDI_APPLICATION) };
    (fallback, false)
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
    use crate::{providers::ProfileInfo, quota::QuotaWindow};

    fn make_profile(provider: ProviderId, name: &str) -> Profile {
        let now = Utc::now();
        Profile {
            id: Uuid::new_v4(),
            provider,
            name: name.to_owned(),
            label: Some(name.to_owned()),
            plan: None,
            info: ProfileInfo {
                auth_kind: "oauth".into(),
                ..Default::default()
            },
            note: None,
            color_tag: crate::store::ColorTag::None,
            created_at: now,
            updated_at: now,
            last_used: None,
        }
    }

    #[test]
    fn builds_tray_menu_with_submenus_checkmarks_and_5h_quota() {
        let p_codex_1 = make_profile(ProviderId::Codex, "work@example.com");
        let p_codex_2 = make_profile(ProviderId::Codex, "personal@example.com");
        let p_claude = make_profile(ProviderId::Claude, "claude@example.com");
        let profiles = vec![p_codex_1.clone(), p_codex_2.clone(), p_claude.clone()];

        let mut active = HashMap::new();
        active.insert(ProviderId::Codex, p_codex_1.id);
        active.insert(ProviderId::Claude, p_claude.id);

        let reset = DateTime::from_timestamp(1_700_050_200, 0).unwrap();
        let fetched = DateTime::from_timestamp(1_700_040_000, 0).unwrap();
        let mut quotas = HashMap::new();
        quotas.insert(
            p_codex_1.id,
            QuotaReport {
                state: QuotaState::Ok {
                    plan: Some("plus".into()),
                    windows: vec![QuotaWindow {
                        label: "5 giờ".into(),
                        remaining_percent: 72.0,
                        reset_at: Some(reset),
                        disabled: false,
                    }],
                    limit_reached: false,
                },
                fetched_at: fetched,
            },
        );

        let model = build_tray_model_with_fmt(&profiles, &active, &quotas, |dt| {
            dt.format("%H:%M").to_string()
        });

        assert!(matches!(&model.entries[0], TrayMenuEntry::Header(h) if h == "AISwitching"));

        // Codex submenu
        match &model.entries[2] {
            TrayMenuEntry::Submenu { title, items } => {
                assert_eq!(title, "Codex: work@example.com");
                assert_eq!(items.len(), 2);
                assert!(items[0].checked);
                assert!(!items[1].checked);
                assert_eq!(
                    items[1].action,
                    Some(TrayAction::SwitchProfile {
                        provider: ProviderId::Codex,
                        profile_id: p_codex_2.id,
                    })
                );
            }
            other => panic!("expected Codex submenu, got {other:?}"),
        }

        // Codex quick 5h quota line
        match &model.entries[3] {
            TrayMenuEntry::Action { label, action, enabled } => {
                assert!(*enabled);
                assert_eq!(*action, TrayAction::RefreshProviderQuota(ProviderId::Codex));
                assert!(label.contains("5h: 72% còn"));
                assert!(label.contains("reset"));
                assert!(label.contains("đã kiểm tra"));
            }
            other => panic!("expected Codex quota line, got {other:?}"),
        }

        assert!(model.tooltip.contains("Codex: work@example.com"));
        assert!(model.tooltip.contains("Claude Code: claude@example.com"));
        assert!(model.tooltip.contains("agy: Chưa chọn"));
    }

    #[test]
    fn builds_tray_menu_for_empty_and_missing_quota_states() {
        let model = build_tray_model_with_fmt(&[], &HashMap::new(), &HashMap::new(), |_| {
            "00:00".into()
        });
        let submenus: Vec<_> = model
            .entries
            .iter()
            .filter_map(|e| match e {
                TrayMenuEntry::Submenu { title, items } => Some((title, items)),
                _ => None,
            })
            .collect();
        assert_eq!(submenus.len(), 3);
        for (title, items) in submenus {
            assert!(title.ends_with("Chưa chọn"));
            assert_eq!(items.len(), 1);
            assert!(!items[0].enabled);
        }
        assert!(model.entries.iter().any(|e| matches!(
            e,
            TrayMenuEntry::Action {
                action: TrayAction::OpenWindow,
                ..
            }
        )));
        assert!(model.entries.iter().any(|e| matches!(
            e,
            TrayMenuEntry::Action {
                action: TrayAction::Quit,
                ..
            }
        )));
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

        let model = build_tray_model(&[p1, p2, p3], &active, &HashMap::new());
        assert!(model.tooltip.encode_utf16().count() <= 127);
    }
}
