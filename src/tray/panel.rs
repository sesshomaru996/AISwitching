//! Native tray-thread popup. Geometry is in 96-DPI units unless marked physical.
use super::*;
use crate::{
    i18n::t,
    quota::WindowKind,
    settings::{AppSettings, Theme},
    ui_theme::{ON_PRIMARY, Palette},
};
use eframe::egui::Color32;
use windows_sys::Win32::{
    Foundation::{HANDLE, RECT},
    Graphics::{Dwm::*, Gdi::*},
    System::Registry::*,
    UI::{
        HiDpi::*,
        Input::KeyboardAndMouse::*,
        Shell::{NIN_SELECT, NOTIFYICONIDENTIFIER, Shell_NotifyIconGetRect},
        WindowsAndMessaging::*,
    },
};

pub(super) const MENU: u32 = WM_USER + 3;
pub(super) const KEY_SELECT: u32 = NIN_SELECT | 1; // NIN_KEYSELECT is a macro in shellapi.h.
const WIDTH: i32 = 380;
const HEADER: i32 = 62;
const FOOT: i32 = 58;
const GROUP: i32 = 32;

#[derive(Clone)]
pub(super) struct Meters {
    values: [Option<f32>; 2],
    threshold: f32,
    expires: DateTime<Utc>,
}

impl TrayModel {
    pub fn configure(&mut self, profiles: &[Profile], cache: &QuotaCache, settings: &AppSettings) {
        self.theme = settings.theme;
        for tool in &mut self.tools {
            tool.profiles.sort_by_key(|(id, _)| Some(*id) != tool.active);
        }
        for p in profiles.iter().filter(|p| p.info.auth_kind == "oauth") {
            let Some(e) = cache.get(p.provider, p.id) else {
                continue;
            };
            let mut expires = if e.error.is_some() {
                DateTime::UNIX_EPOCH
            } else {
                e.report.fetched_at + chrono::Duration::hours(1)
            };
            let mut values: [Option<f32>; 2] = [None; 2];
            for w in e.report.state.counted_windows() {
                if let Some(reset) = w.reset_at {
                    expires = expires.min(reset);
                }
                let slot = match w.kind() {
                    WindowKind::FiveHour => 0,
                    WindowKind::Weekly => 1,
                    WindowKind::Other => continue,
                };
                values[slot] = Some(values[slot].unwrap_or(100.).min(w.remaining_percent).max(0.));
            }
            self.meters.insert(p.id, Meters { values, threshold: settings.threshold(p.id), expires });
        }
    }
}

#[derive(Clone, Copy, Default, Debug)]
struct Area {
    x: i32,
    y: i32,
    w: i32,
    h: i32,
}
impl Area {
    fn rect(self) -> RECT {
        RECT { left: self.x, top: self.y, right: self.x + self.w, bottom: self.y + self.h }
    }
    fn contains(self, x: i32, y: i32) -> bool {
        (self.x..self.x + self.w).contains(&x) && (self.y..self.y + self.h).contains(&y)
    }
}

fn place(work: Area, icon: Area, height: i32, dpi: i32) -> Area {
    let w = (WIDTH * dpi / 96).min(work.w);
    let h = (height * dpi / 96).min(work.h * 7 / 10);
    let gap = 6 * dpi / 96;
    let x = if icon.x < work.x {
        work.x + gap
    } else if icon.x >= work.x + work.w {
        work.x + work.w - w - gap
    } else {
        icon.x + icon.w / 2 - w / 2
    };
    let y = if icon.y - h - gap >= work.y { icon.y - h - gap } else { icon.y + icon.h + gap };
    Area { x: x.clamp(work.x, work.x + work.w - w), y: y.clamp(work.y, work.y + work.h - h), w, h }
}

struct Button {
    area: Area,
    action: TrayAction,
    label: &'static str,
}
struct Layout {
    rows: Vec<(i32, ProviderId, Option<Uuid>)>,
    buttons: Vec<Button>,
    height: i32,
    scroll: i32,
    limit: i32,
}
fn row_height(m: &TrayModel, id: Uuid) -> i32 {
    if m.meters.get(&id).is_some_and(|v| v.values.iter().any(Option::is_some)) { 62 } else { 44 }
}

impl Layout {
    fn new(m: &TrayModel, max_height: i32, offset: i32) -> Self {
        let mut rows = Vec::new();
        let mut buttons = Vec::new();
        let mut y = HEADER;
        for tool in &m.tools {
            rows.push((y, tool.pid, None));
            y += GROUP;
            for (id, _) in &tool.profiles {
                rows.push((y, tool.pid, Some(*id)));
                let h = row_height(m, *id);
                if Some(*id) != tool.active {
                    buttons.push(Button {
                        area: Area { x: 282, y: y + (h - 34) / 2, w: 82, h: 34 },
                        action: TrayAction::SwitchProfile { provider: tool.pid, profile_id: *id },
                        label: t("ui.switch"),
                    });
                }
                y += h;
            }
        }
        let height = (y + FOOT).min(max_height);
        let limit = y + FOOT - height;
        let scroll = offset.clamp(0, limit);
        for b in &mut buttons {
            b.area.y -= scroll;
        }
        for (x, w, action, label) in [
            (12, 116, TrayAction::CheckQuotaNow, t("ui.check_now")),
            (136, 150, TrayAction::OpenWindow, t("panel.open")),
            (294, 74, TrayAction::Quit, t("tray.quit")),
        ] {
            buttons.push(Button { area: Area { x, y: height - FOOT + 10, w, h: 38 }, action, label });
        }
        Self { rows, buttons, height, scroll, limit }
    }
    fn visible_focus(&self, preferred: usize) -> usize {
        let visible = |b: &Button| {
            !matches!(b.action, TrayAction::SwitchProfile { .. })
                || (b.area.y >= HEADER && b.area.y + b.area.h <= self.height - FOOT)
        };
        if self.buttons.get(preferred).is_some_and(visible) {
            preferred
        } else {
            self.buttons.iter().position(visible).unwrap_or(0)
        }
    }

    fn hit(&self, x: i32, y: i32) -> Option<usize> {
        self.buttons.iter().position(|b| {
            b.area.contains(x, y)
                && (!matches!(b.action, TrayAction::SwitchProfile { .. })
                    || (HEADER..self.height - FOOT).contains(&y))
        })
    }
}

fn dark(theme: Theme) -> bool {
    match theme {
        Theme::Dark => true,
        Theme::Light => false,
        Theme::System => unsafe {
            let mut light = 1u32;
            RegGetValueW(
                HKEY_CURRENT_USER,
                wide(r"Software\Microsoft\Windows\CurrentVersion\Themes\Personalize").as_ptr(),
                wide("AppsUseLightTheme").as_ptr(),
                RRF_RT_REG_DWORD,
                ptr::null_mut(),
                (&mut light as *mut u32).cast(),
                &mut 4,
            );
            light == 0
        },
    }
}

fn rgb(c: Color32) -> u32 {
    u32::from_le_bytes([c.r(), c.g(), c.b(), 0])
}

struct Fonts(Vec<HANDLE>);
impl Fonts {
    fn load() -> Self {
        let bytes: [&[u8]; 3] = [
            include_bytes!("../../assets/fonts/IBMPlexSans-Regular.ttf"),
            include_bytes!("../../assets/fonts/IBMPlexSans-SemiBold.ttf"),
            include_bytes!("../../assets/fonts/IBMPlexMono-Regular.ttf"),
        ];
        Self(
            bytes
                .iter()
                .map(|b| unsafe {
                    let mut count = 0; // Windows writes the number of fonts here.
                    AddFontMemResourceEx(b.as_ptr().cast(), b.len() as u32, ptr::null(), &raw mut count)
                })
                .collect(),
        )
    }
}
impl Drop for Fonts {
    fn drop(&mut self) {
        for h in &self.0 {
            unsafe {
                RemoveFontMemResourceEx(*h);
            }
        }
    }
}

struct Canvas(HDC);
impl Canvas {
    fn fill(&self, r: Area, c: Color32, radius: i32) {
        if r.w <= 0 || r.h <= 0 {
            return;
        }
        unsafe {
            let brush = CreateSolidBrush(rgb(c));
            let prev = SelectObject(self.0, brush);
            RoundRect(self.0, r.x, r.y, r.x + r.w, r.y + r.h, radius, radius);
            SelectObject(self.0, prev);
            DeleteObject(brush);
        }
    }
    fn text(&self, r: Area, s: &str, size: i32, color: Color32, style: u32) {
        unsafe {
            let mono = style == 2;
            let font = CreateFontW(
                -size,
                0,
                0,
                0,
                if style == 1 { 600 } else { 400 },
                0,
                0,
                0,
                DEFAULT_CHARSET as u32,
                0,
                0,
                CLEARTYPE_QUALITY as u32,
                0,
                wide(if mono { "IBM Plex Mono" } else { "IBM Plex Sans" }).as_ptr(),
            );
            let prev = SelectObject(self.0, font);
            SetTextColor(self.0, rgb(color));
            DrawTextW(
                self.0,
                wide(s).as_ptr(),
                -1,
                &mut r.rect(),
                DT_SINGLELINE
                    | DT_VCENTER
                    | DT_NOPREFIX
                    | DT_END_ELLIPSIS
                    | match style {
                        2 => DT_RIGHT,
                        3 => DT_CENTER,
                        _ => 0,
                    },
            );
            SelectObject(self.0, prev);
            DeleteObject(font);
        }
    }
    fn draw(&self, m: &TrayModel, l: &Layout, focus: usize) {
        let p = Palette::from_dark(dark(m.theme));
        let h = l.height;
        let now = Utc::now();
        unsafe {
            SelectObject(self.0, GetStockObject(NULL_PEN));
            SetBkMode(self.0, TRANSPARENT as i32);
        }
        self.fill(Area { x: 0, y: 0, w: WIDTH, h }, p.canvas, 0);
        unsafe {
            SaveDC(self.0);
            IntersectClipRect(self.0, 0, HEADER, WIDTH, h - FOOT);
        }
        for &(top, pid, id) in &l.rows {
            let y = top - l.scroll;
            if y + 62 <= HEADER || y >= h - FOOT {
                continue;
            }
            let Some(id) = id else {
                self.fill(Area { x: 0, y, w: WIDTH, h: GROUP }, p.panel, 0);
                self.text(Area { x: 16, y, w: 340, h: GROUP }, pid.display_name(), 15, p.text_strong, 1);
                continue;
            };
            let tool = m.tools.iter().find(|v| v.pid == pid).unwrap();
            let name = &tool.profiles.iter().find(|(i, _)| *i == id).unwrap().1;
            let active = Some(id) == tool.active;
            let height = row_height(m, id);
            let middle = y + if height == 44 { 22 } else { 17 };
            if active {
                self.fill(Area { x: 16, y: middle - 4, w: 9, h: 9 }, p.active_dot, 9);
            }
            let meter = m.meters.get(&id);
            let old = meter.is_some_and(|v| now >= v.expires);
            let end = if active { 364 } else { 272 };
            let x = if active { 32 } else { 16 };
            self.text(
                Area { x, y: middle - 12, w: end - x - if old { 80 } else { 0 }, h: 24 },
                name,
                14,
                p.text,
                if active { 1 } else { 0 },
            );
            if old {
                self.text(
                    Area { x: end - 75, y: middle - 12, w: 75, h: 24 },
                    t("panel.old"),
                    12,
                    p.text_muted,
                    0,
                );
            }
            if let Some(v) = meter {
                for (i, label) in [t("seven.short"), t("seven.weekly")].into_iter().enumerate() {
                    let Some(value) = v.values[i] else { continue };
                    let x = 16 + i as i32 * 131;
                    let low = value < v.threshold;
                    let color = if old {
                        p.text_muted
                    } else if low {
                        p.warning
                    } else {
                        p.accent
                    };
                    self.text(Area { x, y: y + 27, w: 68, h: 21 }, label, 12, p.text_muted, 0);
                    self.text(
                        Area { x: x + 74, y: y + 27, w: 46, h: 21 },
                        &format!("{value:.0}%"),
                        13,
                        if low || old { color } else { p.text_strong },
                        2,
                    );
                    self.fill(Area { x, y: y + 49, w: 120, h: 5 }, p.border, 5);
                    self.fill(Area { x, y: y + 49, w: (1.2 * value).round() as i32, h: 5 }, color, 5);
                }
            }
            self.fill(Area { x: 16, y: y + height - 1, w: 348, h: 1 }, p.divider, 0);
        }
        for (i, b) in l.buttons.iter().enumerate() {
            if i == l.buttons.len() - 3 {
                unsafe {
                    RestoreDC(self.0, -1);
                }
                self.fill(Area { x: 0, y: h - FOOT, w: WIDTH, h: FOOT }, p.panel, 0);
            }
            let r = b.area;
            if r.y + r.h <= HEADER || r.y >= h {
                continue;
            }
            let primary = b.action == TrayAction::OpenWindow;
            // RoundRect takes the corner diameter.
            let round = 2 * crate::ui_theme::RADIUS as i32;
            self.fill(r, if focus == i { p.accent } else { p.control_border }, round);
            let pad = if focus == i { 3 } else { 1 };
            self.fill(Area { x: r.x + pad, y: r.y + pad, w: r.w - 2 * pad, h: r.h - 2 * pad }, p.canvas, round - pad);
            if primary {
                self.fill(
                    Area { x: r.x + pad + 1, y: r.y + pad + 1, w: r.w - 2 * pad - 2, h: r.h - 2 * pad - 2 },
                    p.primary,
                    round - pad,
                );
            }
            self.text(r, b.label, 13, if primary { ON_PRIMARY } else { p.text_strong }, 3);
        }
        unsafe {
            let icon = sized_icon(32, false);
            if !icon.is_null() {
                DrawIconEx(self.0, 16, 11, icon, 21, 21, 0, ptr::null_mut(), DI_NORMAL);
                DestroyIcon(icon);
            }
        }
        self.text(Area { x: 46, y: 7, w: 300, h: 29 }, "AI Center", 18, p.text_strong, 1);
        self.text(
            Area { x: 16, y: 32, w: 350, h: 25 },
            &tr!("panel.status", running = crate::numbers::integer(m.running), attention = crate::numbers::integer(m.attention)),
            13,
            if m.attention > 0 { p.warning } else { p.text_muted },
            0,
        );
        if l.limit > 0 {
            let view = h - HEADER - FOOT;
            let bar = (view * view / (view + l.limit)).max(14);
            self.fill(
                Area { x: 374, y: HEADER + (view - bar) * l.scroll / l.limit, w: 4, h: bar },
                p.text_muted,
                4,
            );
        }
    }
}

fn render(m: &TrayModel, l: &Layout, focus: usize, w: i32, h: i32, output: Option<HDC>) -> Vec<u8> {
    unsafe {
        let dc = CreateCompatibleDC(ptr::null_mut());
        let mut info: BITMAPINFO = std::mem::zeroed();
        info.bmiHeader.biSize = std::mem::size_of::<BITMAPINFOHEADER>() as u32;
        info.bmiHeader.biWidth = w;
        info.bmiHeader.biHeight = -h;
        info.bmiHeader.biPlanes = 1;
        info.bmiHeader.biBitCount = 32;
        let mut data = ptr::null_mut();
        let bmp = CreateDIBSection(dc, &info, DIB_RGB_COLORS, &mut data, ptr::null_mut(), 0);
        if bmp.is_null() {
            DeleteDC(dc);
            return Vec::new();
        }
        let prev = SelectObject(dc, bmp);
        SaveDC(dc);
        SetMapMode(dc, MM_ANISOTROPIC);
        SetWindowExtEx(dc, WIDTH, l.height, ptr::null_mut());
        SetViewportExtEx(dc, w, h, ptr::null_mut());
        Canvas(dc).draw(m, l, focus);
        RestoreDC(dc, -1);
        let mut bytes = Vec::new();
        if let Some(dest) = output {
            BitBlt(dest, 0, 0, w, h, dc, 0, 0, SRCCOPY);
        } else {
            GdiFlush();
            let size = (w * h * 4) as usize;
            bytes.extend_from_slice(b"BM");
            for n in [54 + size as i32, 0, 54, 40, w, -h, 0x200001, 0, size as i32, 0, 0, 0, 0] {
                bytes.extend_from_slice(&n.to_le_bytes());
            }
            bytes.extend_from_slice(std::slice::from_raw_parts(data.cast::<u8>(), size));
        }
        SelectObject(dc, prev);
        DeleteObject(bmp);
        DeleteDC(dc);
        bytes
    }
}

struct Popup {
    host: HWND,
    tx: Sender<TrayAction>,
    _fonts: Fonts,
    model: TrayModel,
    layout: Layout,
    bounds: Area,
    focus: usize,
    dismissed: Option<std::time::Instant>,
}

pub(super) unsafe fn init_dpi() {
    unsafe {
        SetThreadDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
    }
}

pub(super) unsafe fn create(host: HWND, tx: Sender<TrayAction>) -> HWND {
    unsafe {
        let name = wide("AICenterQuotaPopup");
        let instance = GetModuleHandleW(ptr::null());
        RegisterClassW(&WNDCLASSW {
            lpfnWndProc: Some(proc),
            hInstance: instance,
            lpszClassName: name.as_ptr(),
            hCursor: LoadCursorW(ptr::null_mut(), IDC_ARROW),
            ..std::mem::zeroed()
        });
        let hwnd = CreateWindowExW(
            WS_EX_TOOLWINDOW | WS_EX_TOPMOST,
            name.as_ptr(),
            wide("AI Center").as_ptr(),
            WS_POPUP,
            0,
            0,
            0,
            0,
            host,
            ptr::null_mut(),
            instance,
            ptr::null(),
        );
        if hwnd.is_null() {
            return hwnd;
        }
        let model = build_tray_model(&[], &HashMap::new(), &QuotaCache::default());
        let popup = Box::new(Popup {
            host,
            tx,
            _fonts: Fonts::load(),
            layout: Layout::new(&model, 600, 0),
            model,
            bounds: Area::default(),
            focus: 0,
            dismissed: None,
        });
        SetWindowLongPtrW(hwnd, GWLP_USERDATA, Box::into_raw(popup) as isize);
        DwmSetWindowAttribute(
            hwnd,
            DWMWA_WINDOW_CORNER_PREFERENCE as u32,
            (&DWMWCP_ROUND as *const i32).cast(),
            4,
        );
        hwnd
    }
}

pub(super) unsafe fn destroy(hwnd: HWND) {
    if hwnd.is_null() {
        return;
    }
    unsafe {
        let state = SetWindowLongPtrW(hwnd, GWLP_USERDATA, 0) as *mut Popup;
        DestroyWindow(hwnd);
        if !state.is_null() {
            drop(Box::from_raw(state));
        }
    }
}

pub(super) unsafe fn hide(hwnd: HWND) {
    if !hwnd.is_null() {
        unsafe {
            ShowWindow(hwnd, SW_HIDE);
        }
    }
}
pub(super) unsafe fn shift_down() -> bool {
    unsafe { GetKeyState(VK_SHIFT as i32) < 0 }
}

pub(super) unsafe fn icon_point(host: HWND) -> POINT {
    let r = unsafe { anchor(host) };
    POINT { x: r.x + r.w / 2, y: r.y + r.h / 2 }
}

unsafe fn anchor(host: HWND) -> Area {
    unsafe {
        let ident = NOTIFYICONIDENTIFIER {
            cbSize: std::mem::size_of::<NOTIFYICONIDENTIFIER>() as u32,
            hWnd: host,
            uID: TRAY_ICON_ID,
            ..std::mem::zeroed()
        };
        let mut r = Area::default().rect();
        if Shell_NotifyIconGetRect(&ident, &mut r) == 0 {
            Area { x: r.left, y: r.top, w: r.right - r.left, h: r.bottom - r.top }
        } else {
            let mut pt = POINT { x: 0, y: 0 };
            GetCursorPos(&mut pt);
            Area { x: pt.x, y: pt.y, ..Default::default() }
        }
    }
}

unsafe fn position(hwnd: HWND, p: &mut Popup) {
    unsafe {
        let icon = anchor(p.host);
        let monitor = MonitorFromRect(&icon.rect(), MONITOR_DEFAULTTONEAREST);
        let mut info: MONITORINFO = std::mem::zeroed();
        info.cbSize = std::mem::size_of::<MONITORINFO>() as u32;
        if GetMonitorInfoW(monitor, &mut info) == 0 {
            return;
        }
        let r = info.rcWork;
        let work = Area { x: r.left, y: r.top, w: r.right - r.left, h: r.bottom - r.top };
        let mut dpi = 96;
        GetDpiForMonitor(monitor, MDT_EFFECTIVE_DPI, &mut dpi, &mut 96);
        let dpi = (dpi as i32).max(96);
        let height = work.h * 7 / 10 * 96 / dpi;
        let selected = p.layout.buttons.get(p.focus).map(|b| &b.action);
        let layout = Layout::new(&p.model, height, p.layout.scroll);
        p.focus = selected.and_then(|a| layout.buttons.iter().position(|b| b.action == *a)).unwrap_or(0);
        p.focus = layout.visible_focus(p.focus);
        p.layout = layout;
        p.bounds = place(work, icon, p.layout.height, dpi);
        let b = p.bounds;
        SetWindowPos(hwnd, HWND_TOPMOST, b.x, b.y, b.w, b.h, SWP_NOACTIVATE);
        InvalidateRect(hwnd, ptr::null(), 0);
    }
}

pub(super) unsafe fn refresh(hwnd: HWND, m: &TrayModel) {
    unsafe {
        if !hwnd.is_null() && IsWindowVisible(hwnd) != 0 {
            let p = &mut *(GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *mut Popup);
            p.model = m.clone();
            position(hwnd, p);
        }
    }
}

pub(super) unsafe fn toggle(host: HWND, state: &TrayWindowState) {
    unsafe {
        let hwnd = state.popup;
        if hwnd.is_null() {
            show_context_menu(host, state, false);
            return;
        }
        if IsWindowVisible(hwnd) != 0 {
            hide(hwnd);
            return;
        }
        let p = &mut *(GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *mut Popup);
        if p.dismissed.take().is_some_and(|t| t.elapsed().as_millis() < GetDoubleClickTime() as u128 + 300) {
            return;
        }
        p.model = state.model.clone();
        p.layout = Layout::new(&p.model, 600, 0);
        p.focus = 0;
        position(hwnd, p);
        ShowWindow(hwnd, SW_SHOW);
        SetForegroundWindow(hwnd);
        SetFocus(hwnd);
    }
}

impl Popup {
    fn scroll(&mut self, delta: i32) {
        self.layout = Layout::new(&self.model, self.layout.height, self.layout.scroll + delta);
        self.focus = self.layout.visible_focus(self.focus);
    }
    fn step(&mut self, back: bool) {
        let n = self.layout.buttons.len();
        self.focus = (self.focus + if back { n - 1 } else { 1 }) % n;
        let b = &self.layout.buttons[self.focus];
        if matches!(b.action, TrayAction::SwitchProfile { .. }) {
            let r = b.area;
            self.scroll((r.y - HEADER - 8).min(0) + (r.y + r.h + 8 - self.layout.height + FOOT).max(0));
        }
    }
}

unsafe extern "system" fn proc(hwnd: HWND, msg: u32, w: WPARAM, l: LPARAM) -> LRESULT {
    unsafe {
        let raw = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *mut Popup;
        if raw.is_null() {
            return DefWindowProcW(hwnd, msg, w, l);
        }
        match msg {
            WM_ERASEBKGND => return 1,
            WM_PAINT => {
                let mut ps = std::mem::zeroed();
                let dc = BeginPaint(hwnd, &mut ps);
                let p = &*raw;
                render(&p.model, &p.layout, p.focus, p.bounds.w, p.bounds.h, Some(dc));
                EndPaint(hwnd, &ps);
            }
            WM_KILLFOCUS => {
                if IsWindowVisible(hwnd) != 0 {
                    let r = anchor((*raw).host);
                    let mut pt = POINT { x: 0, y: 0 };
                    GetCursorPos(&mut pt);
                    if r.contains(pt.x, pt.y) {
                        (*raw).dismissed = Some(std::time::Instant::now());
                    }
                    hide(hwnd);
                }
            }
            WM_CLOSE => hide(hwnd),
            WM_DPICHANGED | WM_DISPLAYCHANGE | WM_SETTINGCHANGE => {
                if IsWindowVisible(hwnd) != 0 {
                    PostMessageW(hwnd, WM_USER + 9, 0, 0);
                }
            }
            v if v == WM_USER + 9 => position(hwnd, &mut *raw),
            WM_MOUSEWHEEL => {
                let delta = (w >> 16) as i16 as i32;
                (*raw).scroll(-delta * 52 / 120);
                InvalidateRect(hwnd, ptr::null(), 0);
            }
            WM_KEYDOWN | WM_SYSKEYDOWN | WM_LBUTTONUP => {
                let p = &mut *raw;
                let key = w as u16;
                let target = if msg == WM_LBUTTONUP {
                    let x = l as i16 as i32 * WIDTH / p.bounds.w.max(1);
                    let y = (l >> 16) as i16 as i32 * p.layout.height / p.bounds.h.max(1);
                    p.layout.hit(x, y)
                } else {
                    match key {
                        VK_ESCAPE => {
                            hide(hwnd);
                            return 0;
                        }
                        VK_F10 if shift_down() => {
                            let host = p.host;
                            hide(hwnd);
                            PostMessageW(host, MENU, 0, 0);
                            return 0;
                        }
                        VK_RETURN => Some(p.focus),
                        VK_TAB | VK_UP | VK_DOWN => {
                            p.step(key == VK_UP || key == VK_TAB && shift_down());
                            None
                        }
                        VK_NEXT | VK_PRIOR => {
                            p.scroll(
                                (p.layout.height - HEADER - FOOT).max(1)
                                    * if key == VK_NEXT { 1 } else { -1 },
                            );
                            None
                        }
                        _ => return DefWindowProcW(hwnd, msg, w, l),
                    }
                };
                if let Some(i) = target {
                    let _ = p.tx.send(p.layout.buttons[i].action.clone());
                    hide(hwnd);
                } else {
                    InvalidateRect(hwnd, ptr::null(), 0);
                }
            }
            _ => return DefWindowProcW(hwnd, msg, w, l),
        }
        0
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::quota::{QuotaReport, QuotaState, QuotaWindow};

    fn fixture(count: usize) -> TrayModel {
        let mut cache = QuotaCache::default();
        let mut active = HashMap::new();
        let mut profiles = Vec::new();
        for i in 0..count {
            let pid = ALL_PROVIDERS[i % 3];
            let mut p = super::super::tests::make_profile(
                pid,
                if i == 0 { "Long-account-name-".repeat(15) } else { format!("Studio {}", i + 1) }.as_str(),
            );
            if i == 4 {
                p.info.auth_kind = "api_key".into();
            }
            active.insert(pid, p.id);
            let mut report = QuotaReport::now(QuotaState::Ok {
                plan: None,
                limit_reached: false,
                windows: [WindowKind::FiveHour, WindowKind::Weekly]
                    .into_iter()
                    .enumerate()
                    .map(|(j, kind)| QuotaWindow {
                        group: None,
                        description: None,
                        kind: Some(kind),
                        label: String::new(),
                        reset_at: None,
                        remaining_percent: ((12 + i * 17 + j * 35) % 100) as f32,
                        disabled: false,
                    })
                    .collect(),
            });
            if i == 2 {
                report.fetched_at -= chrono::Duration::hours(2);
            }
            cache.record(pid, p.id, report);
            profiles.push(p);
        }
        let mut model = build_tray_model(&profiles, &active, &cache);
        model.configure(&profiles, &cache, &AppSettings::default());
        model.running = 3;
        model.attention = 1;
        model
    }

    #[test]
    fn layout_and_hits_at_all_edges() {
        let work = Area { x: -1920, y: -80, w: 1920, h: 1000 };
        for vi in [false, true] {
            crate::i18n::TEST_VI.set(vi);
            for count in [0, 1, 30] {
                let model = fixture(count);
                for dpi in [96, 144, 192] {
                    let l = Layout::new(&model, 700 * 96 / dpi, i32::MAX);
                    assert_eq!(l.scroll > 0, count == 30);
                    let focus = l.visible_focus(0);
                    let r = l.buttons[focus].area;
                    assert_eq!(l.hit(r.x + 5, r.y + 5), Some(focus));
                    assert_eq!(l.buttons.len(), count.saturating_sub(3) + 3);
                    for (i, b) in l.buttons.iter().enumerate() {
                        let r = b.area;
                        if r.y >= HEADER && r.y + r.h <= l.height {
                            assert_eq!(l.hit(r.x + 1, r.y + 1), Some(i));
                        }
                    }
                    assert_eq!(l.hit(285, 5), None);
                    for (x, y) in [(-1944, 360), (0, 350), (-600, -104), (-1200, 920)] {
                        let b = place(work, Area { x, y, w: 24, h: 24 }, l.height, dpi);
                        assert!(work.contains(b.x, b.y) && work.contains(b.x + b.w - 1, b.y + b.h - 1));
                        assert!(b.h <= 700);
                        assert_eq!(b.w, WIDTH * dpi / 96);
                    }
                }
                if count > 0 {
                    assert!(
                        model
                            .tools
                            .iter()
                            .filter(|t| !t.profiles.is_empty())
                            .all(|t| Some(t.profiles[0].0) == t.active)
                    );
                    assert!(model.tools.iter().flat_map(|t| &t.profiles).any(|(_, s)| s.len() > 200));
                    assert_eq!(model.meters.len(), count - usize::from(count > 4));
                }
            }
        }
        crate::i18n::TEST_VI.set(false);
    }

    #[test]
    #[ignore = "writes BMP fixtures to AI_CENTER_SHOTS"]
    fn panel_shots() {
        let dir = std::path::PathBuf::from(std::env::var_os("AI_CENTER_SHOTS").unwrap());
        std::fs::create_dir_all(&dir).unwrap();
        let fonts = Fonts::load();
        assert!(fonts.0.iter().all(|h| !h.is_null()));
        let mut m = fixture(6);
        for (name, theme, dpi) in
            [("dark", Theme::Dark, 96), ("light", Theme::Light, 96), ("150", Theme::Dark, 144)]
        {
            crate::i18n::TEST_VI.set(dpi == 144);
            m.theme = theme;
            let l = Layout::new(&m, 700, 0);
            let bytes = render(&m, &l, 0, WIDTH * dpi / 96, l.height * dpi / 96, None);
            assert!(bytes.len() > 54);
            std::fs::write(dir.join(format!("tray-{name}.bmp")), bytes).unwrap();
        }
        crate::i18n::TEST_VI.set(false);
    }
}
