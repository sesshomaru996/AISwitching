use crate::{
    instance::WM_APP_ACTIVATE,
    providers::{ALL_PROVIDERS, ProviderId},
    quota::{cache::{Entry, QuotaCache, age, stale}, is_five_hour_label},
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
            IsWindowVisible, LoadIconW, MF_GRAYED, MF_POPUP, MF_SEPARATOR, MF_STRING,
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
        Self {
            label: shorten(label, ""),
            enabled: action.is_some(),
            action,
            ..Default::default()
        }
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
    let mut tooltip = String::from("AISwitching");
    let mut tools = Vec::new();
    for pid in ALL_PROVIDERS {
        let profiles: Vec<_> = profiles.iter().filter(|p| p.provider == pid)
            .map(|p| (p.id, p.name.clone())).collect();
        let current = profiles.iter().find(|(id, _)| Some(id) == active.get(&pid));
        let name = current.map_or("Chưa chọn", |(_, name)| name.as_str());
        tooltip.push_str(&format!("\n{}: {name}", pid.display_name()));
        let active = current.map(|(id, _)| *id);
        tools.push(Tool {
            pid, profiles, active,
            quota: active.and_then(|id| quotas.get(pid, id)).cloned(),
        });
    }
    TrayModel { tooltip: truncate_utf16_str(&tooltip, 127), tools }
}

impl TrayModel {
    // Evaluate age at popup time, even if the main window has been hidden for hours.
    fn menu(&self, now: DateTime<Utc>) -> Vec<MenuItem> {
        let mut rows = vec![MenuItem::plain("AISwitching", None)];
        for tool in &self.tools {
            let pid = tool.pid;
            let name = tool.profiles.iter().find(|(id, _)| Some(*id) == tool.active)
                .map_or("Chưa chọn", |(_, name)| name.as_str());
            let mut suffix = String::new();
            let mut line = "Quota: chưa kiểm tra (bấm để kiểm tra)".to_owned();
            if let Some(entry) = &tool.quota {
                if let Some(w) = entry.window().filter(|w| is_five_hour_label(&w.label)) {
                    suffix = format!(" · 5h {:.0}%", w.remaining_percent);
                    if stale(&entry.report, now) {
                        suffix.push_str(" · cũ");
                    }
                }
                line = shorten(&entry.summary(), &format!(" · {}", age(&entry.report, now)));
            }
            let mut children = vec![MenuItem::plain(&line,
                tool.active.map(|_| TrayAction::RefreshProviderQuota(pid)))];
            if let Some(error) = tool.quota.as_ref().and_then(Entry::error_label) {
                children.push(MenuItem::plain(&error, None));
            }
            if tool.profiles.is_empty() {
                children.push(MenuItem::plain("(Chưa có hồ sơ)", None));
            }
            for &(id, ref name) in &tool.profiles {
                let mark = if Some(id) == tool.active { "●" } else { "○" };
                children.push(MenuItem::plain(&format!("{mark} {name}"),
                    Some(TrayAction::SwitchProfile { provider: pid, profile_id: id })));
            }
            rows.push(MenuItem {
                label: shorten(&format!("{}: {name}", pid.display_name()), &suffix),
                enabled: true, children, ..Default::default()
            });
        }
        rows.push(MenuItem { separator: true, ..Default::default() });
        rows.push(MenuItem::plain("Mở cửa sổ", Some(TrayAction::OpenWindow)));
        rows.push(MenuItem::plain("Kiểm tra quota ngay", Some(TrayAction::CheckQuotaNow)));
        rows.push(MenuItem::plain("Thoát", Some(TrayAction::Quit)));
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

unsafe fn show_context_menu(hwnd: HWND, state: &TrayWindowState) {
    let root_menu = unsafe { CreatePopupMenu() };
    if root_menu.is_null() {
        return;
    }
    let mut actions = Vec::new();
    unsafe { append_items(root_menu, &state.model.menu(Utc::now()), &mut actions) };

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
    use crate::{providers::ProfileInfo, quota::{QuotaWindow,QuotaReport,QuotaState}};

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
    fn tray_tree_uses_cached_quota_and_plain_items() {
        let pid = ProviderId::Codex;
        let a = make_profile(pid, &"ồ".repeat(90));
        let b = make_profile(pid, "second");
        let active = HashMap::from([(pid, a.id)]);
        let mut cache = QuotaCache::default();
        let now = Utc::now();
        cache.record(pid, a.id, QuotaReport {
            fetched_at: now,
            state: QuotaState::Ok {
                plan: None,
                limit_reached: false,
                windows: vec![QuotaWindow {
                    label: "5 giờ".into(),
                    remaining_percent: 90.,
                    reset_at: Some(now),
                    disabled: false,
                }],
            },
        });
        let model = build_tray_model(&[a, b], &active, &cache);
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
        assert!(sub[0].label.contains("đã kiểm tra"));
        assert!(sub[0].label.contains("cũ"));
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
