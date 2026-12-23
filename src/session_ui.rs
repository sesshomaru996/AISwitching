use super::*;
use crate::sessions::{SessionCounts, SessionTab};
use serde::{Deserialize, Serialize};
use std::{collections::BTreeMap, ffi::c_void, os::windows::process::CommandExt};

use ui_theme as ds;
mod list;
mod markdown;
mod timeline;

/// The chosen folders; none is a cancelled dialog, `Err` one that could not open.
pub(super) type Picked = Result<Vec<String>, ()>;

pub(super) fn pick_folder(ctx: egui::Context, owner: isize, many: bool) -> Receiver<Picked> {
    let (tx, rx) = mpsc::channel();
    std::thread::spawn(move || {
        let _ = tx.send(folder_dialog(owner, many));
        ctx.request_repaint();
    });
    rx
}

/// The answer once the picker has one; `picker` is cleared with it.
pub(super) fn picked(picker: &mut Option<Receiver<Picked>>) -> Option<Picked> {
    let answer = match picker.as_ref()?.try_recv() {
        Err(mpsc::TryRecvError::Empty) => return None,
        answer => answer.unwrap_or(Err(())),
    };
    *picker = None;
    Some(answer)
}

/// Address of method `index` in a COM object's vtable; windows-sys has no COM interfaces.
///
/// # Safety
/// `object` must be a live COM object whose interface has more than `index` methods.
unsafe fn method(object: *mut c_void, index: usize) -> *const c_void {
    unsafe { *(*(object as *const *const *const c_void)).add(index) }
}

/// # Safety
/// `object` must be a live COM object; it must not be used afterwards.
unsafe fn release(object: *mut c_void) {
    type Release = unsafe extern "system" fn(*mut c_void) -> u32;
    unsafe { std::mem::transmute::<*const c_void, Release>(method(object, 2))(object) };
}

/// The file system path of every item in an `IShellItemArray`.
///
/// # Safety
/// `items` must be a live `IShellItemArray`; the caller still releases it.
unsafe fn paths_of(items: *mut c_void) -> Picked {
    use std::{mem::transmute, ptr::null_mut};
    type GetCount = unsafe extern "system" fn(*mut c_void, *mut u32) -> i32;
    type GetItemAt = unsafe extern "system" fn(*mut c_void, u32, *mut *mut c_void) -> i32;
    type GetName = unsafe extern "system" fn(*mut c_void, i32, *mut *mut u16) -> i32;
    const FILE_SYSTEM_PATH: i32 = 0x80058000_u32 as i32;
    unsafe {
        let mut count = 0;
        if transmute::<*const c_void, GetCount>(method(items, 7))(items, &mut count) < 0 {
            return Err(());
        }
        let path = |i| {
            let mut item = null_mut();
            if transmute::<*const c_void, GetItemAt>(method(items, 8))(items, i, &mut item) < 0 {
                return Err(());
            }
            let mut name: *mut u16 = null_mut();
            let result = transmute::<*const c_void, GetName>(method(item, 5))(
                item,
                FILE_SYSTEM_PATH,
                &mut name,
            );
            release(item);
            if result < 0 {
                return Err(());
            }
            let length = (0..).take_while(|&i| *name.add(i) != 0).count();
            let path = String::from_utf16(std::slice::from_raw_parts(name, length));
            windows_sys::Win32::System::Com::CoTaskMemFree(name.cast());
            path.map_err(|_| ())
        };
        (0..count).map(path).collect()
    }
}

/// The Windows folder picker, owned by the main window so it opens in front of it.
fn folder_dialog(owner: isize, many: bool) -> Picked {
    use std::mem::transmute;
    use windows_sys::{Win32::System::Com::*, core::GUID};
    type Show = unsafe extern "system" fn(*mut c_void, *mut c_void) -> i32;
    type SetOptions = unsafe extern "system" fn(*mut c_void, u32) -> i32;
    type GetOptions = unsafe extern "system" fn(*mut c_void, *mut u32) -> i32;
    type GetResults = unsafe extern "system" fn(*mut c_void, *mut *mut c_void) -> i32;
    const CLSID_FILE_OPEN_DIALOG: GUID = GUID::from_u128(0xDC1C5A9C_E88A_4DDE_A5A1_60F82A20AEF7);
    const IID_FILE_OPEN_DIALOG: GUID = GUID::from_u128(0xD57C7288_D4AD_4768_BE02_9D969532D960);
    // FOS_PICKFOLDERS | FOS_FORCEFILESYSTEM | FOS_NOCHANGEDIR
    const OPTIONS: u32 = 0x20 | 0x40 | 0x8;
    const ALLOW_MULTISELECT: u32 = 0x200;
    const CANCELLED: i32 = 0x800704C7_u32 as i32;
    unsafe {
        if CoInitializeEx(std::ptr::null(), COINIT_APARTMENTTHREADED as u32) < 0 {
            return Err(());
        }
        let mut dialog = std::ptr::null_mut();
        let created = CoCreateInstance(
            &CLSID_FILE_OPEN_DIALOG,
            std::ptr::null_mut(),
            CLSCTX_INPROC_SERVER,
            &IID_FILE_OPEN_DIALOG,
            &mut dialog,
        );
        let mut answer = Err(());
        let wanted = OPTIONS | if many { ALLOW_MULTISELECT } else { 0 };
        if created >= 0 {
            let mut options = 0;
            if transmute::<*const c_void, GetOptions>(method(dialog, 10))(dialog, &mut options) >= 0
                && transmute::<*const c_void, SetOptions>(method(dialog, 9))(
                    dialog,
                    options | wanted,
                ) >= 0
            {
                answer = match transmute::<*const c_void, Show>(method(dialog, 3))(
                    dialog,
                    owner as *mut c_void,
                ) {
                    CANCELLED => Ok(vec![]),
                    shown if shown < 0 => Err(()),
                    _ => {
                        let mut items = std::ptr::null_mut();
                        if transmute::<*const c_void, GetResults>(method(dialog, 27))(
                            dialog, &mut items,
                        ) < 0
                        {
                            Err(())
                        } else {
                            let paths = paths_of(items);
                            release(items);
                            paths
                        }
                    }
                };
            }
            release(dialog);
        }
        CoUninitialize();
        answer
    }
}

#[cfg(test)]
#[test]
#[ignore = "opens the real Windows folder picker"]
fn real_folder_dialog() {
    for many in [false, true] {
        let picked = folder_dialog(0, many);
        assert!(picked.is_ok(), "{picked:?}");
    }
}

#[cfg(test)]
#[test]
fn reads_every_path_of_a_shell_item_array() {
    use std::{os::windows::ffi::OsStrExt, ptr::null_mut};
    use windows_sys::Win32::System::Com::*;
    #[link(name = "shell32")]
    unsafe extern "system" {
        fn ILCreateFromPathW(path: *const u16) -> *mut c_void;
        fn ILFree(id: *mut c_void);
        fn SHCreateShellItemArrayFromIDLists(
            count: u32,
            ids: *const *mut c_void,
            items: *mut *mut c_void,
        ) -> i32;
    }
    let dir = fsutil::TestDir::new();
    let folders = ["one", "two words", "three"].map(|name| dir.0.join(name));
    unsafe {
        assert!(CoInitializeEx(std::ptr::null(), COINIT_APARTMENTTHREADED as u32) >= 0);
        let ids = folders.each_ref().map(|folder| {
            std::fs::create_dir(folder).unwrap();
            let name: Vec<u16> = folder.as_os_str().encode_wide().chain([0]).collect();
            let id = ILCreateFromPathW(name.as_ptr());
            assert!(!id.is_null());
            id
        });
        let mut items = null_mut();
        let result = SHCreateShellItemArrayFromIDLists(
            ids.len() as u32,
            ids.as_ptr(),
            &mut items,
        );
        assert!(result >= 0);
        let paths = paths_of(items);
        release(items);
        for id in ids {
            ILFree(id);
        }
        CoUninitialize();
        assert_eq!(paths.unwrap(), folders.map(|f| f.to_string_lossy().into_owned()));
    }
}

type Key = (ProviderId, String);

#[derive(Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
struct Note {
    pinned: bool,
    favorite: bool,
    archived: bool,
    alias: String,
    tags: String,
}

#[derive(Default, Serialize, Deserialize)]
#[serde(transparent)]
struct Notes(HashMap<ProviderId, HashMap<String, Note>>);

impl Notes {
    fn get(&self, s: &SessionSummary) -> Option<&Note> {
        self.0.get(&s.tool)?.get(s.scoped_id().as_ref())
    }
    fn load(path: &Path) -> anyhow::Result<Self> {
        Ok(match fsutil::read(path)? {
            Some(bytes) => serde_json::from_slice(&bytes)?,
            None => Self::default(),
        })
    }
    fn save(&mut self, path: &Path, s: &SessionSummary, note: Note) -> anyhow::Result<()> {
        let notes = self.0.entry(s.tool).or_default();
        let old = notes.remove(s.scoped_id().as_ref());
        if note != Note::default() {
            notes.insert(s.scoped_id().into_owned(), note);
        }
        let result = serde_json::to_vec(self)
            .map_err(anyhow::Error::from)
            .and_then(|bytes| fsutil::atomic_write(path, &bytes));
        if result.is_err() {
            let notes = self.0.entry(s.tool).or_default();
            notes.remove(s.scoped_id().as_ref());
            if let Some(old) = old {
                notes.insert(s.scoped_id().into_owned(), old);
            }
        }
        result
    }
}

#[derive(PartialEq, Copy, Clone, Hash)]
enum View {
    Tab(SessionTab),
    Projects,
    History,
    Favorites,
    Archive,
}

impl Default for View {
    fn default() -> Self {
        Self::Tab(SessionTab::Working)
    }
}

impl SessionFilter {
    fn label(self) -> &'static str {
        match self {
            Self::Running => SessionStatus::Running.label(),
            Self::Uncertain => SessionStatus::Uncertain.label(),
            Self::Waiting => t("sx.activity.wait"),
            Self::Completed => t("sx.activity.done"),
            Self::Idle => SessionStatus::Idle.label(),
            Self::Error => t("remote.error"),
            Self::Finished => SessionStatus::Finished.label(),
        }
    }
}

#[derive(Default)]
struct Filters {
    view: View,
    project: Option<String>,
    profile: Option<Uuid>,
    model: Option<String>,
    period: usize,
    newest: bool,
    paths: Option<HashSet<PathBuf>>,
}

#[derive(Default)]
pub(super) struct Workspace {
    notes: Option<Notes>,
    filters: Filters,
    draft: Option<(Key, Note)>,
    checked: HashSet<Key>,
    pub(super) preview: Option<Vec<SessionSummary>>,
    pub(super) resume: Option<Key>,
    pub(super) tab: usize,
    pub(super) detail_open: bool,
    timeline: timeline::Timeline,
    previous: Option<Key>,
    reveal_selected: Option<Key>,
    pub(super) composer: String,
    pub(super) composer_key: Option<Key>,
    pub(super) send_confirm: bool,
    run_error: Option<String>,
    #[cfg(test)]
    pub(super) sample_runs: Vec<remote::runner::Run>,
    run_states: HashMap<Uuid, remote::runner::RunStatus>,
    answers: HashMap<String, HashMap<String, String>>,
    approval_error: Option<String>,
    pub(super) new_open: bool,
    new_tool: Option<ProviderId>,
    new_dir: String,
    new_prompt: String,
    folder_rx: Option<Receiver<Picked>>,
}

fn is_key(s: &SessionSummary, key: &Key) -> bool {
    s.tool == key.0 && s.scoped_id() == key.1
}

fn age_bucket(s: &SessionSummary, today: chrono::NaiveDate) -> usize {
    match s
        .last_activity
        .map(|ts| (today - ts.with_timezone(&Local).date_naive()).num_days())
    {
        Some(..=0) => 1,
        Some(1) => 2,
        Some(2..=6) => 3,
        Some(7..=29) => 4,
        _ => 5,
    }
}

fn group_labels() -> [&'static str; 6] {
    [
        t("sx.history"),
        t("stats.today"),
        t("sx.yesterday"),
        t("sx.week"),
        t("sx.month"),
        t("sx.older"),
    ]
}

fn project_row(
    ui: &mut egui::Ui,
    p: &str,
    count: usize,
    running: usize,
    tokens: u64,
) -> egui::Response {
    let path = if p.is_empty() {
        t("ui.unknown_folder")
    } else {
        p
    };
    let name = Path::new(p)
        .file_name()
        .and_then(|v| v.to_str())
        .unwrap_or(path);
    let (rect, response) =
        ui.allocate_exact_size(egui::vec2(ui.available_width(), 56.), egui::Sense::click());
    let style = ui.style().interact(&response);
    ui.painter()
        .rect_filled(rect, ui_theme::RADIUS, style.weak_bg_fill);
    ui.painter().rect_stroke(
        rect,
        ui_theme::RADIUS,
        style.bg_stroke,
        egui::StrokeKind::Inside,
    );
    let area = rect.shrink2(egui::vec2(12., 7.));
    let col = (area.width() * 0.21).min(128.);
    let mut title = ui.new_child(
        egui::UiBuilder::new()
            .max_rect(egui::Rect::from_min_max(
                area.min,
                area.max - egui::vec2(3. * col + ds::SM, 0.),
            ))
            .layout(egui::Layout::top_down(egui::Align::LEFT)),
    );
    title.spacing_mut().item_spacing.y = 2.;
    title.add(egui::Label::new(crate::ui_theme::semibold(name).size(15.)).truncate());
    if name != path {
        title.add(egui::Label::new(RichText::new(path).small()).truncate());
    }
    let ink = ds::palette(ui).text_strong;
    let exact = crate::numbers::integer(tokens);
    let font = egui::FontId::monospace(ds::BODY);
    let fits = ui.painter().layout_no_wrap(exact.clone(), font.clone(), ink).size().x <= col - ds::SM;
    for (i, (label, value, color)) in [
        (t("stats.sessions"), crate::numbers::integer(count), ink),
        (
            t("desk.running"),
            crate::numbers::integer(running),
            if running > 0 {
                ds::palette(ui).active_dot
            } else {
                ink
            },
        ),
        (t("stats.tokens"), if fits { exact.clone() } else { crate::numbers::compact(tokens) }, ink),
    ]
    .into_iter()
    .enumerate()
    {
        let center = area.center() + egui::vec2(area.width() / 2. - (2.5 - i as f32) * col, 0.);
        let bounds = |dy| {
            egui::Rect::from_center_size(center + egui::vec2(0., dy), egui::vec2(col - ds::SM, 18.))
        };
        ds::cell(
            ui,
            bounds(-10.),
            label,
            egui::FontId::proportional(ds::SECONDARY),
            ds::palette(ui).text_muted,
            egui::Align2::CENTER_CENTER,
        );
        ds::cell(
            ui,
            bounds(10.),
            &value,
            font.clone(),
            color,
            egui::Align2::RIGHT_CENTER,
        );
    }
    let tip = format!("{path} · {}", tr!("ui.tokens_total", count = exact));
    response.widget_info(|| egui::WidgetInfo::labeled(egui::WidgetType::Button, true, &tip));
    response
        .on_hover_text(tip)
        .on_hover_cursor(egui::CursorIcon::PointingHand)
}

pub(super) fn project_text(s: &SessionSummary) -> &str {
    s.project_dir
        .as_deref()
        .and_then(|dir| Path::new(dir).file_name()?.to_str())
        .or(s.project_dir.as_deref())
        .unwrap_or(t("ui.unknown_folder"))
}

fn title<'a>(s: &'a SessionSummary, note: Option<&'a Note>) -> &'a str {
    note.map(|n| n.alias.trim())
        .filter(|alias| !alias.is_empty())
        .unwrap_or(&s.title)
}

impl App {
    fn reset_sessions(&mut self) {
        self.session_workspace.detail_open = false;
        self.session_workspace.filters = Filters::default();
        self.session_workspace.reveal_selected = None;
        self.session_workspace.checked.clear();
        self.session_workspace.preview = None;
        self.session_workspace.resume = None;
        self.session_query.clear();
        self.session_tool_filter = None;
        self.session_status_filter.clear();
    }

    pub(super) fn open_sessions(
        &mut self,
        tool: Option<ProviderId>,
        profile: Option<Uuid>,
        project: Option<String>,
    ) {
        self.reset_sessions();
        // Explicit history links may target finished sessions.
        self.session_workspace.filters.view = View::Tab(SessionTab::All);
        self.session_tool_filter = tool;
        self.session_workspace.filters.profile = profile;
        self.session_workspace.filters.project = project;
        self.go(ActivePage::Sessions);
    }

    pub(super) fn open_session(&mut self, key: Key) {
        self.open_sessions(None, None, None);
        self.session_workspace.detail_open = true;
        self.session_workspace.reveal_selected = Some(key.clone());
        if self.session_workspace.notes.is_none() {
            let path = self
                .core
                .lock()
                .unwrap()
                .vault_root
                .join("session_workspace.json");
            self.session_workspace.notes = Notes::load(&path).ok();
        }
        if self
            .session_workspace
            .notes
            .as_ref()
            .and_then(|notes| notes.0.get(&key.0)?.get(&key.1))
            .is_some_and(|n| n.archived)
        {
            self.session_workspace.filters.view = View::Archive;
        }
        let _ = self.sessions_tx.send(SessionWorkerCmd::Select(Some(key)));
    }

    pub(super) fn open_session_paths(&mut self, paths: HashSet<PathBuf>) {
        self.open_sessions(None, None, None);
        let selected = {
            let state = self.sessions_state.lock().unwrap();
            state
                .sessions
                .iter()
                .find(|s| s.log_path.as_ref().is_some_and(|p| paths.contains(p)))
                .map(SessionSummary::key)
        };
        self.session_workspace.filters.paths = Some(paths);
        if let Some(key) = selected {
            self.session_workspace.detail_open = true;
            self.session_workspace.reveal_selected = Some(key.clone());
            let _ = self.sessions_tx.send(SessionWorkerCmd::Select(Some(key)));
        }
    }

    pub(super) fn render_notification_options(
        &self,
        ui: &mut egui::Ui,
        settings: &mut AppSettings,
    ) {
        let prefs = &mut settings.session_alerts;
        ui.add_enabled_ui(settings.session_notifications_enabled, |ui| {
            ds::section_label(ui, t("sx.notify"));
            for (value, key) in [
                (&mut prefs.waiting, "sx.waiting"),
                (&mut prefs.errors, "sx.error"),
                (&mut prefs.stalled, "sx.inactive"),
                (&mut prefs.completed, "sessions.complete"),
            ] {
                ds::toggle_row(ui, value, t(key), None);
            }
            ui.add_space(4.0);
            crate::ui_theme::toggle_row(ui, &mut prefs.background_only, t("sx.background"), None);
            crate::ui_theme::toggle_row(ui, &mut prefs.hide_titles, t("sx.hide"), None);
            ui.add_space(4.0);
            ds::setting_row(ui, t("sx.minutes"), None, |ui| {
                ui.add(egui::DragValue::new(&mut prefs.min_minutes).range(0..=1440));
            });
            ds::setting_row(ui, t("sx.quiet"), None, |ui| {
                ui.add(
                    egui::DragValue::new(&mut prefs.quiet_end)
                        .range(0..=23)
                        .suffix(":00"),
                );
                ui.label("–");
                ui.add(
                    egui::DragValue::new(&mut prefs.quiet_start)
                        .range(0..=23)
                        .suffix(":00"),
                );
            });
        });
    }

    pub(super) fn render_sessions_panel(&mut self, ui: &mut egui::Ui, ctx: &egui::Context) {
        let (all, selected, events, truncated, last, error, totals, total, loading) = {
            let st = self.sessions_state.lock().unwrap();
            (
                st.sessions.clone(),
                st.selected_key.clone(),
                st.selected_events.clone(),
                st.selected_truncated,
                st.last_refreshed,
                st.event_error.clone(),
                st.stats.counts.clone(),
                st.stats.total_tokens.effective_total(),
                st.selected_loaded_sig.is_none()
                    && st.selected_events.is_empty()
                    && st.event_error.is_none(),
            )
        };
        let (private, path) = {
            let core = self.core.lock().unwrap();
            (
                core.settings.privacy,
                core.vault_root.join("session_workspace.json"),
            )
        };
        let runs = if private {
            vec![]
        } else {
            self.session_runs(ctx)
        };
        let wide = ctx.screen_rect().width() >= 1100.;
        let back = self.modal.is_none()
            && !self.desk.busy()
            && ctx.input_mut(|i| i.consume_key(egui::Modifiers::ALT, egui::Key::ArrowLeft));
        if back {
            if !wide && self.session_workspace.detail_open {
                self.session_workspace.detail_open = false;
            } else if let Some(page) = self.desk.back.pop() {
                self.page = page;
                ctx.request_repaint();
                return;
            }
        }
        let ws = &mut self.session_workspace;
        if ws.notes.is_none() {
            ws.notes = Notes::load(&path).ok();
        }
        let empty = Notes::default();
        if ws.notes.is_none() {
            ui.colored_label(ui.visuals().error_fg_color, t("sx.notes_error"));
        }
        let notes = ws.notes.as_ref().unwrap_or(&empty);
        if private {
            self.session_query.clear();
            ws.preview = None;
            ws.resume = None;
            ws.draft = None;
            ws.checked.clear();
            ws.timeline = Default::default();
            if ws.filters.view == View::Projects {
                ws.filters.view = View::Tab(SessionTab::All);
            }
        }
        let today = Local::now().date_naive();
        let f = &mut ws.filters;
        let mut filtered = sessions::filter_sessions(
            &all,
            &self.session_query,
            self.session_tool_filter,
            &self.session_status_filter,
            |s, q| {
                notes.get(s).is_some_and(|n| {
                    n.alias.to_lowercase().contains(q) || n.tags.to_lowercase().contains(q)
                })
            },
        );
        filtered.retain(|s| {
            (f.profile.is_none() || f.profile == s.profile_id)
                && (f.model.is_none() || f.model == s.model)
                && (f.period == 0 || f.period == age_bucket(s, today))
                && f.paths
                    .as_ref()
                    .is_none_or(|paths| s.log_path.as_ref().is_some_and(|p| paths.contains(p)))
        });
        let counts = SessionCounts::of(filtered.iter().copied().filter(|s| {
            (f.paths.is_some() || !notes.get(s).is_some_and(|n| n.archived))
                && f.project
                    .as_ref()
                    .is_none_or(|p| s.project_dir.as_deref().unwrap_or("") == p)
        }));
        let mut select = None;
        filtered.retain(|s| {
            let note = notes.get(s);
            match f.view {
                View::Tab(tab) => {
                    s.in_tab(tab) && (f.paths.is_some() || !note.is_some_and(|n| n.archived))
                }
                View::Archive => note.is_some_and(|n| n.archived),
                View::Favorites => note.is_some_and(|n| n.favorite && !n.archived),
                _ => !note.is_some_and(|n| n.archived),
            }
        });
        if let Some(project) = &f.project {
            filtered.retain(|s| s.project_dir.as_deref().unwrap_or("") == project);
        }
        if f.view == View::History || f.newest {
            filtered.sort_by_key(|s| std::cmp::Reverse(s.last_activity));
        } else {
            filtered.sort_by_key(|s| {
                (
                    !notes.get(s).is_some_and(|n| n.pinned),
                    !s.activity.attention(),
                )
            });
        }
        if selected != ws.previous {
            ws.previous = selected.clone();
            ws.timeline = Default::default();
            ws.draft = None;
            ws.resume = None;
        }
        let detail = selected
            .as_ref()
            .and_then(|key| filtered.iter().copied().find(|s| is_key(s, key)));
        let projects = f.view == View::Projects && f.project.is_none();
        let detail = detail.filter(|_| !projects);
        let show_detail = wide || (ws.detail_open && detail.is_some());
        let mut area = ui.available_rect_before_wrap();
        let mut clear = false;
        if wide || !show_detail {
            let mut rect = area;
            if wide {
                rect.set_width((area.width() * 0.31).clamp(320., 344.) - 16.);
                area.set_left(rect.right() + 48.);
                area.set_right(area.right() - 16.);
                ui.painter().vline(
                    rect.right() + 16.,
                    rect.y_range(),
                    Stroke::new(1_f32, ds::palette(ui).border),
                );
            }
            let mut list = ui.new_child(
                egui::UiBuilder::new()
                    .id_salt("session-list")
                    .max_rect(rect),
            );
            list.set_clip_rect(rect);
            let summary = format!(
                "{} · {} · {} · {}\n{}\n{}",
                tr!("ui.running_sessions", count = crate::numbers::integer(totals.working)),
                tr!("ui.idle_sessions", count = crate::numbers::integer(totals.open)),
                tr!("ui.total_sessions", count = crate::numbers::integer(all.len())),
                tr!("ui.tokens_total", count = crate::numbers::integer(total)),
                last.map(format_local_short)
                    .unwrap_or_else(|| t("ui.scanning").into()),
                t("sx.sampled")
            );
            clear = self.list_controls(&mut list, &all, private, counts, &summary);
            if !wide && !runs.is_empty() {
                list.menu_button(format!("{} ({})", t("desktop.runs"), crate::numbers::integer(runs.len())), |ui| {
                    ui.set_width(460.);
                    egui::ScrollArea::vertical()
                        .max_height(300.)
                        .show(ui, |ui| {
                            self.approvals(ui, runs.iter());
                            self.run_list(ui, &runs);
                        });
                });
            }
            if filtered.is_empty() {
                if last.is_none() && all.is_empty() {
                    ds::loading_state(&mut list);
                } else if all.is_empty() {
                    ds::empty_state(&mut list, t("ui.no_sessions"), "", |_| {});
                } else {
                    ds::empty_state(&mut list, t("ui.no_matches"), "", |ui| {
                        clear |= ds::button(ui, t("ui.clear_filters")).clicked();
                    });
                }
            } else if projects {
                self.session_workspace.projects(&mut list, &filtered);
            } else {
                select = self.session_workspace.rows(
                    &mut list,
                    &filtered,
                    private,
                    selected.as_ref(),
                    self.modal.is_none() && !self.desk.busy() && !ctx.wants_keyboard_input(),
                );
            }
        }

        if show_detail {
            let mut pane = ui.new_child(
                egui::UiBuilder::new()
                    .id_salt("session-detail")
                    .max_rect(area),
            );
            pane.set_clip_rect(area);
            let ui = &mut pane;
            if !wide && private && ds::icon_button(ui, ds::Icon::Back, t("desk.back")).clicked() {
                self.session_workspace.detail_open = false;
            }
            if let Some(s) = detail {
                if private {
                    ui.label(t("sx.private"));
                    egui::ScrollArea::vertical()
                        .id_salt("sx.private")
                        .show(ui, |ui| self.session_usage(ui, s, &events));
                } else {
                    let relevant = runs.iter().filter(|run| {
                        run.tool == s.tool
                            && run.instance == s.instance
                            && run.session_id.as_deref() == Some(&s.id)
                            && s.origin.is_none()
                    });
                    self.resume_dialog(ctx, s);
                    select = self.session_header(ui, s).or(select);
                    let ws = &mut self.session_workspace;
                    if ws.timeline.strip(ui, s, &events) {
                        ws.tab = 1;
                        self.session_auto_scroll = false;
                    }
                    let pending = runs.iter().filter(|run| run.approval.is_some()).count();
                    let run_tab = if pending == 0 {
                        t("desktop.runs").to_owned()
                    } else {
                        format!("{} ({})", t("desktop.runs"), crate::numbers::integer(pending))
                    };
                    ds::tabs(
                        ui,
                        &mut ws.tab,
                        &[
                            t("sx.conversation"),
                            t("sx.timeline"),
                            t("sx.usage"),
                            t("sx.details"),
                            &run_tab,
                        ],
                    );
                    if ws.tab < 2 {
                        egui::TopBottomPanel::bottom(ui.id().with("composer"))
                            .frame(egui::Frame::NONE)
                            .show_separator_line(false)
                            .show_inside(ui, |ui| self.session_composer(ui, s));
                        ui.set_clip_rect(ui.available_rect_before_wrap());
                        if s.partial_only {
                            ui.add(egui::Label::new(t("ui.agy_transcript")).truncate())
                                .on_hover_text(t("ui.agy_transcript"));
                        }
                        if truncated {
                            ui.small(t("ui.large_log"));
                        }
                        if let Some(err) = error {
                            let message = tr!("ui.log_error", err = err);
                            ui.add(
                                egui::Label::new(
                                    RichText::new(&message).color(ds::palette(ui).warning),
                                )
                                .truncate(),
                            )
                            .on_hover_text(message);
                        }
                        let mut timeline = std::mem::take(&mut self.session_workspace.timeline);
                        let mut follow = self.session_auto_scroll;
                        if loading {
                            ds::loading_state(ui);
                            egui::ScrollArea::vertical()
                                .show(ui, |ui| self.approvals(ui, relevant.clone()));
                        } else {
                            let chart = self.session_workspace.tab == 1;
                            let mut body = |ui: &mut egui::Ui| {
                                timeline.show(ui, s, &events, chart, &mut follow, |ui| {
                                    self.approvals(ui, relevant.clone())
                                });
                            };
                            if chart && ui.available_height() < 480. {
                                egui::ScrollArea::vertical().id_salt("short-activity").show(
                                    ui,
                                    |ui| {
                                        ui.set_height(480.);
                                        body(ui);
                                    },
                                );
                            } else {
                                body(ui);
                            }
                        }
                        self.session_auto_scroll = follow;
                        self.session_workspace.timeline = timeline;
                    } else {
                        egui::ScrollArea::vertical()
                            .id_salt(("sx.info", s.key(), ws.tab))
                            .auto_shrink([false, false])
                            .show(ui, |ui| match self.session_workspace.tab {
                                2 => self.session_usage(ui, s, &events),
                                3 => self.session_details(ui, s, &path),
                                _ => {
                                    self.approvals(ui, runs.iter());
                                    self.run_list(ui, &runs);
                                }
                            });
                    }
                }
            } else {
                ds::empty_state(ui, t("ui.select_session"), t("sx.inferred"), |_| {});
                if !private && !runs.is_empty() {
                    egui::ScrollArea::vertical().show(ui, |ui| {
                        self.approvals(ui, runs.iter());
                        self.run_list(ui, &runs);
                    });
                }
            }
        }
        if clear {
            self.reset_sessions();
        }
        if let Some(key) = select {
            let _ = self.sessions_tx.send(SessionWorkerCmd::Select(Some(key)));
        }
        if !private {
            self.export_preview(ctx);
            self.new_session_dialog(ctx, &all);
        }
    }

    fn session_header(&mut self, ui: &mut egui::Ui, s: &SessionSummary) -> Option<Key> {
        let mut select = None;
        let ws = &mut self.session_workspace;
        if ws.composer_key.as_ref() != Some(&s.key()) {
            ws.composer_key = Some(s.key());
            ws.composer.clear();
            ws.send_confirm = false;
            ws.run_error = None;
        }
        let p = ds::palette(ui);
        let name = title(s, ws.notes.as_ref().and_then(|n| n.get(s))).replace(['\r', '\n'], " ");
        let account = s.account_label.as_deref().unwrap_or(t("ui.unlinked"));
        let meta = tr!(
            "sx.meta",
            tool = s.tool.display_name(),
            account = account,
            n = crate::numbers::integer(s.tokens.effective_total())
        );
        ui.horizontal_top(|ui| {
            if ui.ctx().screen_rect().width() < 1100.
                && ds::icon_button(ui, ds::Icon::Back, t("desk.back")).clicked()
            {
                self.session_workspace.detail_open = false;
            }
            let width = ui.available_width() - if s.origin.is_some() { 190. } else { 348. };
            ui.allocate_ui_with_layout(
                Vec2::new(width, 48.),
                egui::Layout::top_down(egui::Align::LEFT),
                |ui| {
                    ui.set_width(width);
                    ui.spacing_mut().item_spacing.y = 4.;
                    ui.add(egui::Label::new(ds::semibold(&name).size(20.)).truncate())
                        .on_hover_text(name);
                    ui.add(egui::Label::new(RichText::new(&meta).color(p.text_muted)).truncate())
                        .on_hover_text(meta);
                },
            );
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Min), |ui| {
                ds::menu(ui, t("seven.more"), |ui| {
                    ui.set_width(245.);
                    ui.spacing_mut().interact_size.y = 32.;
                    ui.spacing_mut().item_spacing.y = ds::XS;

                    if ui
                        .toggle_value(&mut self.session_workspace.timeline.find, t("sx.find"))
                        .clicked()
                    {
                        self.session_workspace.tab = 0;
                        ui.close_menu();
                    }
                    if !s.agents.is_empty() {
                        ui.menu_button(
                            format!("{} ({})", t("sx.activity.agent"), crate::numbers::integer(s.agents.len())),
                            |ui| {
                                ui.set_max_width(320.);
                                egui::ScrollArea::vertical()
                                    .max_height(280.)
                                    .show(ui, |ui| {
                                        for agent in &s.agents {
                                            if crate::ui_theme::button(ui, &agent.label).clicked() {
                                                select = Some((s.tool, agent.scoped_id.clone()));
                                                ui.close_menu();
                                            }
                                        }
                                    });
                            },
                        );
                    }
                    if s.origin.is_none()
                        && let Some(path) = &s.log_path
                        && crate::ui_theme::button(ui, t("main.stats")).clicked()
                    {
                        self.stats.filter_session(path);
                        self.go(ActivePage::Stats);
                        ui.close_menu();
                    }
                    if crate::ui_theme::button(ui, t("ui.export_markdown")).clicked() {
                        self.session_workspace.preview = Some(vec![s.clone()]);
                        ui.close_menu();
                    }
                    if crate::ui_theme::button(ui, t("sx.copy_id")).clicked() {
                        ui.ctx().copy_text(s.id.clone());
                        ui.close_menu();
                    }
                    let resumable = s.resume_command();
                    if s.origin.is_some() {
                        ui.small(t("sx.wsl_readonly"));
                    } else if s.instance.is_some() {
                        ui.small(t("sx.isolated"));
                    }
                    if let Some(cmd) = &resumable {
                        if crate::ui_theme::button(ui, t("ui.copy_resume")).clicked() {
                            ui.ctx().copy_text(cmd.clone());
                            ui.close_menu();
                        }
                    } else if s.origin.is_none() && s.tool == ProviderId::Agy {
                        ui.small(t("ui.no_resume"));
                    }
                    if let Some(dir) = s.project_dir.as_deref() {
                        let local = local_project(s, dir);
                        if crate::ui_theme::button(ui, t("sx.copy_path")).clicked() {
                            ui.ctx().copy_text(dir.to_owned());
                            ui.close_menu();
                        }
                        if ui
                            .add_enabled(local, crate::ui_theme::button_widget(t("ui.open_folder")))
                            .clicked()
                        {
                            if let Err(err) = open_project(dir) {
                                self.core.lock().unwrap().set_notice(
                                    NoticeKind::Error,
                                    tr!("ui.open_failed", err = err),
                                );
                            }
                        }
                        if local
                            && resumable.is_some()
                            && crate::ui_theme::button(ui, t("sx.resume")).clicked()
                        {
                            self.session_workspace.resume = Some(s.key());
                            ui.close_menu();
                        }
                    }
                });
                if s.origin.is_none() {
                    let ws = &mut self.session_workspace;
                    let draft = ws.composer.trim();
                    let prefill = !draft.is_empty()
                        && draft != "/new"
                        && (self.session_control.has_terminal(s)
                            || self.session_control.requires_terminal(
                                s.tool,
                                s.instance,
                                s.project_dir.as_deref().map(Path::new),
                                draft,
                            ));
                    if ds::button(
                        ui,
                        t(if prefill {
                            "terminal.type"
                        } else {
                            "terminal.live"
                        }),
                    )
                    .clicked()
                    {
                        if let Some(server) = &self.remote_server {
                            ui.ctx().open_url(egui::OpenUrl::new_tab(
                                server.terminal_url(s, if prefill { draft } else { "" }),
                            ));
                            ws.run_error = None;
                        } else {
                            ws.run_error = Some(t("terminal.enable_remote").into());
                        }
                    }
                }
                if ds::button(ui, t("sx.details")).clicked() {
                    self.session_workspace.tab = 3;
                }
            });
        });
        if let Some(error) = &self.session_workspace.run_error {
            ui.add(egui::Label::new(RichText::new(error).color(p.warning)).truncate())
                .on_hover_text(error);
        }
        ui.add_space(ds::SM);
        select
    }

    fn resume_dialog(&mut self, ctx: &egui::Context, s: &SessionSummary) {
        if self.session_workspace.resume.as_ref() != Some(&s.key()) {
            return;
        }
        let Some(dir) = s
            .project_dir
            .as_deref()
            .filter(|dir| local_project(s, dir) && s.resume_command().is_some())
        else {
            return;
        };
        let mut start = false;
        let mut cancel = false;
        let response = ds::dialog(
            ctx,
            "resume".into(),
            t("sx.resume"),
            |ui| {
                ui.label(t("sx.confirm_resume"));
                ds::key_value(ui, t("sx.folder"), dir);
                self.affinity_ui(ui, s);
            },
            |ui| {
                start = ds::enabled_primary(ui, true, t("sx.resume_now")).clicked();
                cancel = ds::button(ui, t("ui.cancel")).clicked();
            },
        );
        if response.cancelled || cancel || start {
            self.session_workspace.resume = None;
        }
        if start
            && !response.cancelled
            && let Err(e) = resume(s, dir)
        {
            self.core
                .lock()
                .unwrap()
                .set_notice(NoticeKind::Error, format!("{}: {e}", t("sx.resume")));
        }
    }

    fn session_usage(&self, ui: &mut egui::Ui, s: &SessionSummary, events: &[SessionEvent]) {
        let tokens = s.tokens;
        let total = tokens.effective_total();
        ui.heading(ui_theme::mono(format!(
            "{} · {}",
            t("sessions.tokens"),
            if total == 0 {
                t("stats.unknown").into()
            } else {
                crate::numbers::integer(total)
            }
        )));
        if s.file_size > sessions::SUMMARY_HEAD_BYTES as u64 + sessions::SUMMARY_TAIL_BYTES {
            ui.small(t("sx.sampled"));
        }
        let counts = [
            (t("stats.input"), tokens.input_tokens),
            (t("stats.output"), tokens.output_tokens),
            (t("stats.cache_read"), tokens.cache_read_tokens),
            (t("stats.cache_write"), tokens.cache_write_tokens),
        ];
        let max = counts.iter().map(|(_, n)| *n).max().unwrap_or(0).max(1);
        for (name, n) in counts {
            ui_theme::key_value(ui, name, &crate::numbers::integer(n));
            ui.add(egui::ProgressBar::new(n as f32 / max as f32).desired_height(7.));
        }
        ui.small(t("sx.overlap"));
        if let (Some(start), Some(end)) = (s.started, s.last_activity) {
            let seconds = (end - start).num_seconds().max(0);
            ui_theme::key_value(ui, t("sx.elapsed"), &format!(
                "{}:{:02}:{:02}",
                crate::numbers::integer(seconds / 3600),
                (seconds / 60) % 60,
                seconds % 60
            ));
        }
        let cost = s.log_path.as_ref().and_then(|p| {
            self.stats
                .session_cost(p, &self.core.lock().unwrap().settings.prices)
        });
        ui.label(crate::ui_theme::mono(format!(
            "{} · {}",
            t("sx.cost"),
            cost.map(|c| format!("USD {}", crate::numbers::decimal(c, 4)))
                .unwrap_or_else(|| t("stats.unknown").into())
        )))
        .on_hover_text(t("stats.estimate"));
        ui.separator();
        ui.label(t("sx.visible"));
        for (kind, label) in [
            (EventKind::User, t("stats.turns")),
            (EventKind::ToolCall, t("stats.calls")),
        ] {
            ui_theme::key_value(ui, label, &crate::numbers::integer(events.iter().filter(|ev| ev.kind == kind).count()));
        }
        let mut times = events
            .iter()
            .filter_map(|ev| ev.time.map(|ts| ts.timestamp()));
        if let Some(first) = times.next() {
            let (min, max) = times.fold((first, first), |(a, b), v| (a.min(v), b.max(v)));
            let mut buckets = [0_u32; 16];
            for ts in events
                .iter()
                .filter_map(|ev| ev.time.map(|ts| ts.timestamp()))
            {
                buckets[((ts - min) * 16 / (max - min + 1)) as usize] += 1;
            }
            let peak = *buckets.iter().max().unwrap() as f32;
            let (rect, _) =
                ui.allocate_exact_size(Vec2::new(ui.available_width(), 56.), egui::Sense::hover());
            let dx = rect.width() / 16.;
            for (idx, n) in buckets.into_iter().enumerate() {
                let x = rect.left() + idx as f32 * dx;
                let bar = egui::Rect::from_min_size(
                    egui::pos2(x, rect.bottom() - n as f32 * 55. / peak),
                    Vec2::new((dx - 2.).max(1.), n as f32 * 55. / peak),
                );
                ui.painter()
                    .rect_filled(bar, 2., ui.visuals().hyperlink_color);
                let time = DateTime::from_timestamp(min + (max - min) * idx as i64 / 16, 0)
                    .map(format_local_short)
                    .unwrap_or_default();
                ui.interact(
                    egui::Rect::from_min_size(
                        egui::pos2(x, rect.top()),
                        Vec2::new(dx, rect.height()),
                    ),
                    ui.id().with(idx),
                    egui::Sense::hover(),
                )
                .on_hover_text(format!("{time} · {}", crate::numbers::integer(n)));
            }
            ui.small(t("sx.events"));
        }
    }

    fn session_details(&mut self, ui: &mut egui::Ui, s: &SessionSummary, path: &Path) {
        if s.origin.is_none() {
            self.affinity_ui(ui, s);
        }
        ui.scope(|ui| {
            if let Some(id) = s.profile_id {
                let exists = self
                    .core
                    .lock()
                    .unwrap()
                    .vault
                    .profiles()
                    .iter()
                    .any(|p| p.id == id && p.provider == s.tool);
                let meta = t(if s.instance.is_some() { "sx.launch_profile" } else { "sx.estimated" });
                if ui.add_enabled_ui(exists, |ui| {
                    ui_theme::list_item(ui, s.account_label.as_deref().unwrap_or(t("ui.unlinked")), meta, s.tool.display_name())
                }).inner.clicked() {
                    self.open_profile(s.tool, id);
                }
            } else {
                ui.small(t("ui.unlinked"));
            }
        });
        ui.small(t("sx.inferred"));
        for (name, value) in [
            (t("sessions.start"), s.started),
            (t("sessions.last"), s.last_activity),
        ] {
            if let Some(ts) = value {
                ui_theme::key_value(ui, name, &format_local_dt(ts));
            }
        }
        ui_theme::key_value(ui, t("sx.id"), &s.id);
        if let Some(model) = &s.model {
            ui_theme::key_value(ui, t("sx.model_name"), model);
        }
        if let Some(dir) = s.project_dir.as_deref() {
            ui_theme::key_value(ui, t("sx.folder"), dir);
            let local = local_project(s, dir);
            if local {
                self.launch_project(ui, s.tool, dir);
            }
        }
        ui.separator();
        let ws = &mut self.session_workspace;
        let Some(notes) = ws.notes.as_mut() else {
            return;
        };
        let (_, note) = ws
            .draft
            .get_or_insert_with(|| (s.key(), notes.get(s).cloned().unwrap_or_default()));
        ui.horizontal_wrapped(|ui| {
            crate::ui_theme::check(ui, &mut note.pinned, t("sx.pin"));
            crate::ui_theme::check(ui, &mut note.favorite, t("sx.favorite"));
            crate::ui_theme::check(ui, &mut note.archived, t("sx.archive"));
        });
        ui.label(t("sx.alias"));
        ui.add(
            crate::ui_theme::input(ui, &mut note.alias)
                .char_limit(140)
                .desired_width(ui.available_width()),
        );
        ui.label(t("sx.tags"));
        ui.add(
            crate::ui_theme::input(ui, &mut note.tags)
                .char_limit(160)
                .desired_width(ui.available_width()),
        );
        ui.small(t("sx.local"));
        ui.horizontal_wrapped(|ui| {
            if crate::ui_theme::button(ui, t("ui.save")).clicked() {
                note.alias = sessions::redact(note.alias.trim());
                note.tags = sessions::redact(note.tags.trim());
                match notes.save(path, s, note.clone()) {
                    Ok(()) => self
                        .core
                        .lock()
                        .unwrap()
                        .set_notice(NoticeKind::Success, t("sx.saved")),
                    Err(_) => self
                        .core
                        .lock()
                        .unwrap()
                        .set_notice(NoticeKind::Error, t("sx.write_error")),
                }
            }
            if crate::ui_theme::button(ui, t("ui.cancel")).clicked() {
                *note = notes.get(s).cloned().unwrap_or_default();
            }
        });
    }

    fn session_runs(&mut self, ctx: &egui::Context) -> Vec<remote::runner::Run> {
        use remote::runner::RunStatus;
        let runs = self.session_control.list_runs();
        #[cfg(test)]
        let runs = if self.session_workspace.sample_runs.is_empty() {
            runs
        } else {
            self.session_workspace.sample_runs.clone()
        };
        let ws = &mut self.session_workspace;
        let mut changed = false;
        ws.run_states
            .retain(|id, _| runs.iter().any(|r| r.id == *id));
        ws.answers.retain(|id, _| {
            runs.iter().any(|r| {
                r.approval
                    .as_ref()
                    .is_some_and(|a| a["request_id"] == id.as_str())
            })
        });
        for run in &runs {
            if ws.run_states.insert(run.id, run.status) != Some(run.status) {
                changed = true;
            }
        }
        if changed {
            let _ = self.sessions_tx.send(SessionWorkerCmd::RefreshNow);
        }
        if runs
            .iter()
            .any(|r| matches!(r.status, RunStatus::Running | RunStatus::Queued))
        {
            ctx.request_repaint_after(Duration::from_millis(500));
        }
        runs
    }

    fn approvals<'a>(
        &mut self,
        ui: &mut egui::Ui,
        runs: impl Iterator<Item = &'a remote::runner::Run>,
    ) {
        let mut runs = runs.filter(|r| r.approval.is_some()).peekable();
        let ws = &mut self.session_workspace;
        if runs.peek().is_some() {
            ui.add_space(ds::SM);
            ui.vertical(|ui| {
                for run in runs {
                    let Some(request) = &run.approval else { continue };
                    let Some(id) = request["request_id"].as_str() else { continue };
                    let answers = ws.answers.entry(id.to_owned()).or_default();
                    let card = egui::Frame::NONE.stroke(Stroke::new(1_f32, ds::palette(ui).hatch))
                        .inner_margin(16).corner_radius(ds::RADIUS);
                    ui.push_id(id, |ui| {
                        card.show(ui, |ui| {
                        ui.set_min_width(ui.available_width());
                        ui.label(ds::semibold(format!("{} · {} · {}", run.tool.display_name(), run.cwd.display(), request["title"].as_str().unwrap_or(""))).color(ds::palette(ui).warning));
                        if let Some(detail) = request["detail"].as_str().filter(|s| !s.is_empty()) { ui.label(ds::mono(detail)); }
                        for question in request["questions"].as_array().into_iter().flatten() {
                            let Some(key) = question["id"].as_str() else { continue };
                            let answer = answers.entry(key.to_string()).or_default();
                            ui.label(question["question"].as_str().unwrap_or(""));
                            ui.horizontal_wrapped(|ui| {
                                for option in question["options"].as_array().into_iter().flatten().filter_map(|s| s.as_str()) {
                                    ui.selectable_value(answer, option.to_owned(), option);
                                }
                            });
                            ui.add(crate::ui_theme::input(ui, answer));
                        }
                        ui.spacing_mut().interact_size.y = ds::PRIMARY_HEIGHT;
                        ui.horizontal_wrapped(|ui| {
                            let ready = answers.values().all(|s| !s.trim().is_empty());
                            let label = if answers.is_empty() { t("desktop.approve") } else { t("desktop.send") };
                            let decision = if ds::enabled_primary(ui, ready, label).clicked() { "allow" }
                                else if request["allow_session"] == true && crate::ui_theme::button(ui, t("desktop.approve_session")).clicked() { "session" }
                                else if ds::button(ui, t("desktop.deny")).clicked() { "deny" }
                                else { return };
                            let body = serde_json::json!({"request_id":id,"decision":decision,"answers":answers});
                            ws.approval_error = self.session_control.respond(run.id, &body).err();
                        });
                    });
                    });
                }
                if let Some(message) = &ws.approval_error { ui.colored_label(ui.visuals().error_fg_color, message); }
            });
        } else {
            ws.approval_error = None;
        }
    }

    fn run_list(&self, ui: &mut egui::Ui, runs: &[remote::runner::Run]) {
        use remote::runner::RunStatus;
        if runs.is_empty() {
            ds::empty_state(ui, t("sx.no_runs"), "", |_| {});
        } else {
            for run in runs {
                ui.horizontal_wrapped(|ui| {
                    let state = match run.status {
                        RunStatus::Queued => "desktop.queued",
                        RunStatus::Running => "desktop.running",
                        RunStatus::Completed => "desktop.completed",
                        RunStatus::Failed => "desktop.failed",
                        RunStatus::Cancelled => "desktop.cancelled",
                    };
                    ui.label(format!(
                        "{} · {} · {}",
                        run.tool.display_name(),
                        run.session_id.as_deref().unwrap_or(t("desktop.new")),
                        t(state)
                    ));
                    if matches!(run.status, RunStatus::Running | RunStatus::Queued)
                        && ui
                            .add(crate::ui_theme::danger_button(ui, t("desktop.stop")))
                            .clicked()
                    {
                        self.session_control.cancel(run.id);
                    }
                });
                if run.status == RunStatus::Failed {
                    ui.colored_label(
                        ui.visuals().error_fg_color,
                        format!(
                            "{}\n{}",
                            run.reason.as_deref().unwrap_or(""),
                            run.output
                                .lines()
                                .rev()
                                .take(5)
                                .collect::<Vec<_>>()
                                .into_iter()
                                .rev()
                                .collect::<Vec<_>>()
                                .join("\n")
                        ),
                    );
                }
            }
        }
    }

    fn session_composer(&mut self, ui: &mut egui::Ui, s: &SessionSummary) {
        let terminal_active = s.origin.is_none() && self.session_control.has_terminal(s);
        let p = ds::palette(ui);
        ui.add_space(ds::SM);
        // The runner cannot start agy with a separate login.
        let scoped_agy = s.instance.is_some() && s.tool == ProviderId::Agy;
        if s.origin.is_some() || scoped_agy {
            let reason = if scoped_agy {
                "sx.isolated"
            } else {
                "sx.wsl_readonly"
            };
            ui.colored_label(p.text_muted, t(reason));
            return;
        }
        let account = if s.instance.is_some() {
            // An isolated session keeps its own login, whatever account is in use.
            s.account_label
                .clone()
                .unwrap_or_else(|| t("ui.unlinked").into())
        } else {
            let c = self.core.lock().unwrap();
            let current = c.displayed_active_id(s.tool);
            c.vault
                .profiles()
                .iter()
                .find(|a| Some(a.id) == current && a.provider == s.tool)
                .map(|a| a.display_name().to_owned())
                .unwrap_or_else(|| t("ui.unlinked").into())
        };
        let ws = &mut self.session_workspace;
        let caption = tr!("sx.continue", account = account);
        ui.add(
            egui::Label::new(
                RichText::new(&caption)
                    .size(ds::SECONDARY)
                    .color(p.text_muted),
            )
            .truncate(),
        )
        .on_hover_text(caption);
        let mut slash_terminal = false;
        ui.horizontal_top(|ui| {
            let w = ui.available_width() - 82. - ui.spacing().item_spacing.x;
            let line = ui.text_style_height(&egui::TextStyle::Body);
            ui.allocate_ui_with_layout(
                egui::vec2(w, 5. * line + 16.),
                egui::Layout::top_down(egui::Align::Min),
                |ui| {
                    ui.set_width(w);
                    egui::ScrollArea::vertical()
                        .id_salt("prompt")
                        .min_scrolled_height(44.)
                        .max_height(5. * line + 16.)
                        .auto_shrink([false, true])
                        .show(ui, |ui| {
                            if ui
                                .add(
                                    ds::multiline(ui, &mut ws.composer)
                                        .desired_rows(1)
                                        .min_size(egui::vec2(0., 44.))
                                        .vertical_align(egui::Align::Center)
                                        .hint_text(t("desktop.prompt")),
                                )
                                .changed()
                            {
                                ws.send_confirm = false;
                            }
                        });
                },
            );
            let text = ws.composer.trim();
            let new = text == "/new";
            slash_terminal = !new
                && self.session_control.requires_terminal(
                    s.tool,
                    s.instance,
                    s.project_dir.as_deref().map(Path::new),
                    text,
                );
            if ui
                .add_enabled(
                    !text.is_empty() && (new || !(terminal_active || slash_terminal)),
                    |ui: &mut egui::Ui| {
                        ui.add_sized([82., 44.], ds::primary_widget(t("desktop.send")))
                    },
                )
                .clicked()
            {
                if new {
                    ws.new_open = true;
                    ws.new_tool = Some(s.tool);
                    ws.new_dir = s.project_dir.clone().unwrap_or_default();
                    ws.new_prompt.clear();
                    ws.composer.clear();
                } else {
                    let settings = self.core.lock().unwrap().settings.remote.clone();
                    match self
                        .session_control
                        .submit(s, &ws.composer, false, &settings)
                    {
                        Ok(_) => {
                            ws.composer.clear();
                            ws.run_error = None;
                            ws.send_confirm = false;
                        }
                        Err(e) if e == remote::runner::EXTERNAL_SESSION => {
                            ws.send_confirm = s.can_override_external();
                            ws.run_error = (!ws.send_confirm).then(|| t("desktop.external").into());
                        }
                        Err(e) => ws.run_error = Some(e),
                    }
                }
            }
        });
        if terminal_active || slash_terminal {
            let reason = if terminal_active {
                "terminal.in_use"
            } else {
                "desktop.slash"
            };
            ui.colored_label(p.text_muted, t(reason));
        }
        if ws.send_confirm && s.can_override_external() && !terminal_active && !slash_terminal {
            let mut send = false;
            let mut cancel = false;
            let dialog = ds::dialog(
                ui.ctx(),
                "send-anyway".into(),
                t("desktop.send_anyway"),
                |ui| {
                    ui.label(t("desktop.external"));
                },
                |ui| {
                    send = ds::enabled_primary(ui, true, t("desktop.send_anyway")).clicked();
                    cancel = ds::button(ui, t("ui.cancel")).clicked();
                },
            );
            if dialog.cancelled || cancel {
                ws.send_confirm = false;
            } else if send {
                let settings = self.core.lock().unwrap().settings.remote.clone();
                match self
                    .session_control
                    .submit(s, &ws.composer, true, &settings)
                {
                    Ok(_) => {
                        ws.composer.clear();
                        ws.run_error = None;
                        ws.send_confirm = false;
                    }
                    Err(e) => ws.run_error = Some(e),
                }
            }
        }
    }

    fn new_session_dialog(&mut self, ctx: &egui::Context, all: &[SessionSummary]) {
        let owner = self.main_hwnd.load(Ordering::SeqCst);
        let ws = &mut self.session_workspace;
        match picked(&mut ws.folder_rx) {
            Some(Ok(paths)) => {
                if let Some(path) = paths.into_iter().next() {
                    ws.new_dir = path;
                }
            }
            Some(Err(())) => ws.run_error = Some(t("desktop.folder_error").into()),
            None => (),
        }
        if !ws.new_open {
            return;
        }
        let ready = !ws.new_prompt.trim().is_empty() && !ws.new_dir.trim().is_empty();
        let mut start = false;
        let response = ui_theme::dialog(
            ctx,
            "new_session".into(),
            t("desktop.new"),
            |ui| {
                let tool = ws.new_tool.get_or_insert(ProviderId::Codex);
                crate::ui_theme::combo("desktop.new.tool")
                    .selected_text(tool.display_name())
                    .show_ui(ui, |ui| {
                        for p in ALL_PROVIDERS {
                            ui.selectable_value(tool, p, p.display_name());
                        }
                    });
                let mut dirs = Vec::new();
                for session in all {
                    if session.origin.is_none()
                        && let Some(dir) = &session.project_dir
                    {
                        if !dirs.contains(dir) {
                            dirs.push(dir.clone());
                        }
                    }
                }
                crate::ui_theme::combo("desktop.new.dir")
                    .width(ui.available_width())
                    .truncate()
                    .selected_text(if ws.new_dir.is_empty() {
                        t("desktop.folder")
                    } else {
                        &ws.new_dir
                    })
                    .show_ui(ui, |ui| {
                        for dir in dirs {
                            ui.selectable_value(&mut ws.new_dir, dir.clone(), dir);
                        }
                    });
                ui.add(ds::input(ui, &mut ws.new_dir).hint_text(t("desktop.folder")));
                ui.horizontal(|ui| {
                if ui.add_enabled(ws.folder_rx.is_none(), crate::ui_theme::button_widget(t("desktop.browse"))).clicked() {
                    ws.folder_rx = Some(pick_folder(ctx.clone(), owner, false));
                }
            });
                ui.add(
                    crate::ui_theme::multiline(ui, &mut ws.new_prompt)
                        .desired_rows(4)
                        .desired_width(f32::INFINITY)
                        .hint_text(t("desktop.prompt")),
                );
                if let Some(error) = &ws.run_error {
                    ui.colored_label(ui.visuals().error_fg_color, error);
                }
                *tool
            },
            |ui| {
                start = ui_theme::enabled_primary(ui, ready, t("desktop.start")).clicked();
            },
        );
        if start
            && !response.cancelled
            && !ws.new_prompt.trim().is_empty()
            && !ws.new_dir.trim().is_empty()
        {
            let settings = self.core.lock().unwrap().settings.remote.clone();
            match self.session_control.submit_new(
                response.inner,
                None,
                Path::new(&ws.new_dir),
                &ws.new_prompt,
                &settings,
            ) {
                Ok(_) => {
                    ws.new_open = false;
                    ws.new_prompt.clear();
                    ws.run_error = None;
                    let _ = self.sessions_tx.send(SessionWorkerCmd::RefreshNow);
                }
                Err(e) if e == remote::runner::PTY_COMMAND => {
                    ws.run_error = Some(t("desktop.slash").into())
                }
                Err(e) => ws.run_error = Some(e),
            }
        }
        ws.new_open &= !response.cancelled;
    }

    fn export_preview(&mut self, ctx: &egui::Context) {
        let Some(list) = self.session_workspace.preview.as_mut() else {
            return;
        };
        let mut save = false;
        let count = list.len();
        let response = ui_theme::dialog(
            ctx,
            "preview".into(),
            t("sx.preview"),
            |ui| {
                ui.label(t("sx.export_info"));
                egui::ScrollArea::vertical()
                    .max_height(220.)
                    .show(ui, |ui| {
                        list.retain(|s| {
                            let mut yes = true;
                            crate::ui_theme::check(
                                ui,
                                &mut yes,
                                format!("{} · {}", s.tool.display_name(), s.title),
                            );
                            yes
                        });
                    });
            },
            |ui| {
                save = ui_theme::enabled_primary(
                    ui,
                    count > 0,
                    &format!("{} ({})", t("ui.export_markdown"), crate::numbers::integer(count)),
                )
                .clicked();
            },
        );
        if save && !response.cancelled && !list.is_empty() {
            let owner = self.main_hwnd.load(Ordering::SeqCst);
            if let Some(path) = sessions::pick_markdown_export_path(owner, "sessions.md") {
                let sessions = std::mem::take(list);
                let core = self.core.clone();
                let ctx = ctx.clone();
                std::thread::spawn(move || {
                    let outcome = write_export(&path, &sessions);
                    let mut core = core.lock().unwrap();
                    if core.settings.privacy {
                        core.set_notice(
                            if outcome.is_ok() {
                                NoticeKind::Success
                            } else {
                                NoticeKind::Error
                            },
                            t("sx.private"),
                        );
                    } else {
                        match outcome {
                            Ok(()) => core.set_notice(
                                NoticeKind::Success,
                                tr!("ui.exported_markdown", path = path.display()),
                            ),
                            Err(err) => core.set_notice(
                                NoticeKind::Error,
                                tr!("ui.export_failed", err = format!("{err:#}")),
                            ),
                        }
                    }
                    drop(core);
                    ctx.request_repaint();
                });
                self.session_workspace.checked.clear();
                self.session_workspace.preview = None;
            }
        }
        if response.cancelled {
            self.session_workspace.preview = None;
        }
    }
}

fn local_project(s: &SessionSummary, dir: &str) -> bool {
    s.origin.is_none()
        && matches!(Path::new(dir).components().next(), Some(std::path::Component::Prefix(prefix)) if matches!(prefix.kind(),std::path::Prefix::Disk(_) | std::path::Prefix::VerbatimDisk(_)))
        && Path::new(dir).is_absolute()
}

fn is_error(ev: &SessionEvent) -> bool {
    ev.meta.is_error
        || matches!(ev.kind, EventKind::System | EventKind::ToolResult)
            && ev.text.starts_with(&tr!("sessions.error", message = ""))
}

fn render_event(ui: &mut egui::Ui, ev: &SessionEvent) {
    use sessions::presentation::{Presentation::*, classify};
    let display = if ev.kind == EventKind::User {
        classify(&ev.text)
    } else {
        None
    };
    let (label, body, status) = match &display {
        Some(Context) => (t("sx.context"), ev.text.as_str(), ""),
        Some(Task { status, summary }) => (t("sx.task"), *summary, *status),
        Some(Wake { message }) => (t("sx.mention"), *message, ""),
        Some(Prompt { message }) => (ev.kind.label(), *message, ""),
        None => (ev.kind.label(), ev.text.as_str(), ""),
    };
    let citations = if ev.kind == EventKind::Assistant {
        sessions::presentation::citations(body)
    } else {
        None
    };
    let body = citations.as_ref().map_or(body, |c| c.body);
    let stamp = ev
        .time
        .map(|ts| ts.with_timezone(&Local).format("%H:%M:%S").to_string())
        .unwrap_or_default();
    let context = matches!(display, Some(Context))
        || (ev.kind == EventKind::System
            && !is_error(ev)
            && (body.len() > 240 || body.contains('\n')));
    let p = ds::palette(ui);
    let accent = if is_error(ev) || status == "failed" {
        p.warning
    } else {
        p.text_muted
    };
    if context || ev.kind == EventKind::Thinking {
        let title = if context { t("sx.context") } else { label };
        ui_theme::section(ui, ui.next_auto_id(), title, &stamp, false, |ui| original_input(ui, body));
        return;
    }
    let prompt = ev.kind == EventKind::User && !matches!(display, Some(Task { .. }));
    let width = ui.available_width().min(720.);
    let frame = if prompt {
        egui::Frame::NONE
            .fill(p.row_selected)
            .corner_radius(10)
            .inner_margin(egui::Margin::symmetric(14, 10))
    } else {
        egui::Frame::NONE
    };
    let layout = egui::Layout::top_down(if prompt {
        egui::Align::Max
    } else {
        egui::Align::Min
    });
    let response = ui.allocate_ui_with_layout(Vec2::new(width, 0.), layout, |ui| {
        if prompt {
            ui.set_max_width(width * 0.8);
        }
        frame.show(ui, |ui| {
            ui.with_layout(egui::Layout::top_down(egui::Align::LEFT), |ui| {
                if !status.is_empty() || !matches!(ev.kind, EventKind::User | EventKind::Assistant)
                {
                    ui.colored_label(accent, format!("{label} {status}"));
                }
                let render = |ui: &mut egui::Ui| {
                    if matches!(ev.kind, EventKind::User | EventKind::Assistant) {
                        markdown::show(ui, body);
                    } else {
                        ui.add(egui::Label::new(body).wrap());
                    }
                };
                if (prompt && body.chars().nth(1500).is_some()) || body.len() > 64 * 1024 {
                    let preview: String = body.chars().take(280).collect();
                    ui.add(egui::Label::new(format!("{preview}…")).wrap());
                    ui_theme::section(ui, ui.next_auto_id(), t("sx.full"), "", false, render);
                } else {
                    render(ui);
                }
                if display.is_some() {
                    ui_theme::section(ui, ui.next_auto_id(), t("sx.original"), "", false, |ui| original_input(ui, &ev.text));
                }
                if let Some(citations) = citations {
                    ui_theme::section(ui, ui.next_auto_id(), t("sx.sources"), &crate::numbers::integer(citations.entries.len()), false, |ui| {
                        for entry in citations.entries {
                            ui.add(
                                egui::Label::new(RichText::new(entry.source).monospace()).wrap(),
                            );
                            if !entry.note.is_empty() {
                                ui.label(entry.note);
                            }
                        }
                        for id in citations.rollout_ids {
                            ui.small(id);
                        }
                    });
                }
            });
        });
    });
    let r = response
        .response
        .interact(egui::Sense::click())
        .on_hover_text(format!("{label} {stamp}"));
    r.context_menu(|ui| {
        if crate::ui_theme::button(ui, t("ui.copy")).clicked() {
            ui.ctx().copy_text(body.to_owned());
            ui.close_menu();
        }
    });
}

fn original_input(ui: &mut egui::Ui, body: &str) {
    if crate::ui_theme::button(ui, t("ui.copy")).clicked() {
        ui.ctx().copy_text(body.to_owned());
    }
    ui.add(egui::Label::new(body).wrap());
}

fn write_export(path: &Path, sessions: &[SessionSummary]) -> anyhow::Result<()> {
    anyhow::ensure!(
        path.extension()
            .is_some_and(|ext| ext.eq_ignore_ascii_case("md")),
        t("sx.extension")
    );
    let mut md = String::new();
    for summary in sessions {
        let (events, truncated) = sessions::load_session_events(summary)?;
        if !md.is_empty() {
            md.push_str("\n\n---\n\n");
        }
        if truncated {
            md.push_str(t("ui.large_log"));
            md.push_str("\n\n");
        }
        md.push_str(&sessions::export_session_markdown(summary, &events));
        anyhow::ensure!(md.len() <= 64 * 1024 * 1024, t("sx.export_limit"));
    }
    fsutil::atomic_write(path, md.as_bytes())
}

fn open_project(dir: &str) -> anyhow::Result<()> {
    anyhow::ensure!(Path::new(dir).is_dir(), t("ui.unknown_folder"));
    let system =
        env::var_os("SystemRoot").ok_or_else(|| anyhow::anyhow!(t("ui.unknown_folder")))?;
    Command::new(PathBuf::from(system).join("explorer.exe"))
        .arg(dir)
        .spawn()?;
    Ok(())
}

fn resume(s: &SessionSummary, dir: &str) -> anyhow::Result<()> {
    anyhow::ensure!(
        s.resume_command().is_some() && Path::new(dir).is_dir(),
        t("sx.resume_unavailable")
    );
    let env = login::CliSearchEnv::from_system();
    let (cli, option) = match s.tool {
        ProviderId::Codex => (login::find_codex_cli(&env), "resume"),
        ProviderId::Claude => (login::find_claude_cli(&env), "--resume"),
        ProviderId::Agy => anyhow::bail!(t("ui.no_resume")),
    };
    let cli = cli
        .filter(|path| path.is_absolute())
        .ok_or_else(|| anyhow::anyhow!(t("sx.resume_unavailable")))?;
    Command::new(cli)
        .args([option, s.id.trim()])
        .current_dir(dir)
        .creation_flags(windows_sys::Win32::System::Threading::CREATE_NEW_CONSOLE)
        .spawn()?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn session_actions_and_read_only_reasons() {
        use crate::shots::{approval, fixture, line, seed};
        let dir = fsutil::TestDir::new();
        let (paths, profiles) = fixture(&dir);
        let ctx = egui::Context::default();
        let mut app = App::new(
            &eframe::CreationContext::_new_kittest(ctx.clone()),
            paths,
            MIN_WINDOW_SIZE,
            Ok(AppSettings {
                auto_suggestion_dismissed: true,
                ..Default::default()
            }),
        );
        seed(&app, &profiles);
        app.open_sessions(None, None, None);
        let render = |app: &mut App, events| {
            let out = ctx.run(
                egui::RawInput {
                    screen_rect: Some(egui::Rect::from_min_size(
                        egui::Pos2::ZERO,
                        egui::vec2(1400., 1060.),
                    )),
                    events,
                    ..Default::default()
                },
                |ctx| {
                    egui::CentralPanel::default()
                        .frame(egui::Frame::NONE)
                        .show(ctx, |ui| app.shell(ui));
                },
            );
            out.shapes
                .into_iter()
                .filter_map(|s| match s.shape {
                    egui::Shape::Text(text) => Some((
                        text.galley.text().to_owned(),
                        text.visual_bounding_rect().center(),
                    )),
                    _ => None,
                })
                .collect::<Vec<_>>()
        };
        let frame = |app: &mut App| {
            render(app, vec![]);
            render(app, vec![])
        };
        let click_pos = |app: &mut App, pos| {
            render(app, vec![egui::Event::PointerMoved(pos)]);
            for pressed in [true, false] {
                render(
                    app,
                    vec![
                        egui::Event::PointerMoved(pos),
                        egui::Event::PointerButton {
                            pos,
                            button: egui::PointerButton::Primary,
                            pressed,
                            modifiers: Default::default(),
                        },
                    ],
                );
            }
        };
        let click = |app: &mut App, key| {
            let labels = frame(app);
            let pos = labels
                .iter()
                .rev()
                .find(|(text, _)| text == t(key))
                .unwrap_or_else(|| panic!("{key}: {labels:?}"))
                .1;
            click_pos(app, pos);
        };
        let check = |app: &mut App, keys: &[&'static str]| {
            let labels = frame(app);
            for &key in keys {
                assert!(
                    labels.iter().any(|(s, _)| s.contains(t(key))),
                    "{key}: {labels:?}"
                );
            }
        };
        check(
            &mut app,
            &[
                "desktop.new",
                "seven.filter",
                "terminal.live",
                "desktop.send",
            ],
        );
        let (tx, rx) = std::sync::mpsc::channel();
        app.sessions_tx = tx;
        for (key, expected) in [(egui::Key::ArrowUp, 1), (egui::Key::ArrowDown, 2)] {
            render(
                &mut app,
                vec![egui::Event::Key {
                    key,
                    physical_key: None,
                    pressed: true,
                    modifiers: Default::default(),
                    repeat: false,
                }],
            );
            let SessionWorkerCmd::Select(Some(key)) = rx.try_recv().unwrap() else {
                panic!("selection expected")
            };
            assert_eq!(
                key,
                app.sessions_state.lock().unwrap().sessions[expected].key()
            );
        }
        let list = frame(&mut app);
        let title = list.iter().find(|(text, _)| text == line(1)).unwrap().1;
        click_pos(&mut app, egui::pos2(91., title.y + 11.));
        assert_eq!(app.session_workspace.checked.len(), 1);
        check(&mut app, &["sx.preview"]);
        app.session_workspace.checked.clear();
        let strip = list
            .iter()
            .find(|(text, _)| text == t("sx.strip"))
            .unwrap()
            .1;
        click_pos(&mut app, strip - egui::vec2(10., 26.));
        assert_eq!(app.session_workspace.tab, 1);
        assert!(!app.session_auto_scroll);
        check(&mut app, &["sx.activity.raw", "sx.activity.next"]);
        click(&mut app, "sx.conversation");
        click(&mut app, "desktop.new");
        check(
            &mut app,
            &["desktop.folder", "desktop.browse", "desktop.start"],
        );
        app.session_workspace.new_open = false;
        click(&mut app, "seven.filter");
        check(
            &mut app,
            &[
                "ui.all_tools",
                "ui.all_statuses",
                "stats.profile",
                "stats.model",
                "sx.history",
                "sx.newest",
            ],
        );
        click(&mut app, "ui.all_statuses");
        click(&mut app, "sessions.running");
        assert_eq!(app.session_status_filter, [SessionFilter::Running]);
        click(&mut app, "sessions.idle");
        assert_eq!(app.session_status_filter.len(), 2);
        app.session_status_filter.clear();
        render(
            &mut app,
            vec![egui::Event::Key {
                key: egui::Key::Escape,
                physical_key: None,
                pressed: true,
                repeat: false,
                modifiers: Default::default(),
            }],
        );
        click(&mut app, "sx.details");
        check(
            &mut app,
            &[
                "sx.pin",
                "sx.favorite",
                "sx.archive",
                "sx.alias",
                "sx.tags",
                "ui.save",
                "desk.launch",
            ],
        );
        click(&mut app, "desk.launch");
        check(
            &mut app,
            &["desk.default", "aff.forget", "aff.protect", "desk.terminal"],
        );
        click(&mut app, "sx.conversation");
        let y = |app: &mut App| {
            frame(app)
                .iter()
                .find(|(s, _)| s.contains(&profiles[0].name) && !s.contains("Claude"))
                .unwrap()
                .1
                .y
        };
        let one = y(&mut app);
        app.session_workspace.composer = (0..5).map(line).collect::<Vec<_>>().join("\n");
        let five = y(&mut app);
        assert!(one - five > 54., "{one} {five}");
        app.session_workspace.composer.push_str(&"\n".repeat(5));
        assert!((five - y(&mut app)).abs() < 1.);
        app.session_workspace.composer.clear();
        {
            let mut state = app.sessions_state.lock().unwrap();
            let s = &mut Arc::make_mut(&mut state.sessions)[0];
            s.log_path = Some(dir.0.join("sample.jsonl"));
            s.agents.push(sessions::AgentSummary {
                scoped_id: "demo-1".into(),
                label: line(1).into(),
            });
        }
        click(&mut app, "seven.more");
        check(
            &mut app,
            &[
                "sx.find",
                "sx.activity.agent",
                "main.stats",
                "ui.export_markdown",
                "sx.copy_id",
                "ui.copy_resume",
                "sx.copy_path",
                "ui.open_folder",
                "sx.resume",
            ],
        );
        click(&mut app, "sx.resume");
        assert!(app.session_workspace.resume.is_some());
        check(&mut app, &["sx.confirm_resume", "sx.resume_now"]);
        app.session_workspace.resume = None;
        frame(&mut app);
        click(&mut app, "seven.more");
        click(&mut app, "ui.export_markdown");
        check(&mut app, &["sx.preview", "ui.export_markdown"]);
        app.session_workspace.preview = None;
        frame(&mut app);
        for (origin, instance, tool, reason, can_send) in [
            (
                Some("demo".into()),
                None,
                ProviderId::Codex,
                "sx.wsl_readonly",
                false,
            ),
            (
                None,
                Some(Uuid::nil()),
                ProviderId::Agy,
                "sx.isolated",
                false,
            ),
            (
                None,
                Some(Uuid::nil()),
                ProviderId::Codex,
                "desktop.send",
                true,
            ),
        ] {
            {
                let mut state = app.sessions_state.lock().unwrap();
                let s = &mut Arc::make_mut(&mut state.sessions)[0];
                s.origin = origin;
                s.instance = instance;
                s.tool = tool;
                state.selected_key = Some(s.key());
            }
            check(&mut app, &[reason]);
            assert_eq!(
                frame(&mut app).iter().any(|(s, _)| s == t("desktop.send")),
                can_send
            );
        }
        {
            let mut state = app.sessions_state.lock().unwrap();
            state.selected_key = Some(state.sessions[3].key());
        }
        check(&mut app, &["terminal.live", "desktop.send"]);
        {
            let mut state = app.sessions_state.lock().unwrap();
            state.selected_key = Some(state.sessions[2].key());
        }
        frame(&mut app);
        app.session_workspace.composer = line(5).into();
        app.session_workspace.send_confirm = true;
        check(&mut app, &["desktop.send_anyway", "desktop.external"]);
        approval(&mut app);
        check(
            &mut app,
            &["desktop.approve", "desktop.approve_session", "desktop.deny"],
        );
        let runs = frame(&mut app)
            .into_iter()
            .find(|(s, _)| s.starts_with(t("desktop.runs")))
            .unwrap()
            .1;
        click_pos(&mut app, runs);
        check(&mut app, &["desktop.stop", "desktop.running"]);
        app.session_workspace.sample_runs[0]
            .approval
            .as_mut()
            .unwrap()["questions"] =
            serde_json::json!([{"id":"q","question":line(5),"options":[line(1),line(2)]}]);
        check(&mut app, &["desktop.send", "desktop.deny"]);
        assert!(frame(&mut app).iter().any(|(s, _)| s == line(2)));
    }

    #[test]
    fn working_is_default_and_never_includes_finished() {
        let view = Filters::default().view;
        assert!(view == View::Tab(SessionTab::Working));
    }

    #[test]
    fn context_is_collapsed_but_prompt_and_task_are_visible() {
        let ctx = crate::ui_theme::test_context();
        let out = ctx.run(Default::default(), |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                for (kind, text) in [
                    (EventKind::System, "System\ninternal rules"),
                    (EventKind::User, "# AGENTS.md instructions\n<INSTRUCTIONS>hidden</INSTRUCTIONS>"),
                    (EventKind::User, "# Files mentioned by the user:\nfile.txt\n## My request:\n**Hello**"),
                    (EventKind::User, "<task-notification><status>completed</status><summary>Done</summary></task-notification>"),
                ] {
                    render_event(ui, &SessionEvent { kind, text: text.into(), time: None, tool_name: None, meta: Default::default() });
                }
            });
        });
        let labels: Vec<_> = out
            .shapes
            .iter()
            .filter_map(|shape| match &shape.shape {
                egui::Shape::Text(text) => Some(text.galley.text()),
                _ => None,
            })
            .collect();
        assert!(labels.contains(&"Hello") && labels.contains(&"Done"));
        assert!(!labels.iter().any(|s| {
            ["internal rules", "hidden", "file.txt", "<summary>"]
                .iter()
                .any(|hidden| s.contains(hidden))
        }));
    }

    #[test]
    fn project_rows_keep_metrics_clear_of_long_paths() {
        let ctx = crate::ui_theme::test_context();
        for width in [320., 520., 1280.] {
            let input = egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(
                    egui::Pos2::ZERO,
                    egui::vec2(width, 200.),
                )),
                ..Default::default()
            };
            let path = format!(r"D:\{}\Example", "workspace".repeat(30));
            let output = ctx.run(input, |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| {
                    project_row(ui, &path, 42, 3, 1_500_000);
                });
            });
            let texts: Vec<_> = output
                .shapes
                .iter()
                .filter_map(|s| match &s.shape {
                    egui::Shape::Text(t) => Some(t),
                    _ => None,
                })
                .collect();
            assert!(texts.iter().any(|t| t.galley.text() == "Example"));
            assert!(texts.iter().any(|t| t.galley.text() == "42"));
            for (i, text) in texts.iter().enumerate() {
                let rect = text.visual_bounding_rect();
                assert!(rect.right() <= width);
                assert!(
                    texts[..i]
                        .iter()
                        .all(|other| !rect.intersects(other.visual_bounding_rect()))
                );
            }
        }
    }

    #[test]
    fn activity_markers_are_distinct_in_both_themes() {
        use sessions::timeline::Category::*;
        let ctx = ds::test_context();
        for dark in [false, true] {
            ctx.set_theme(if dark {
                egui::Theme::Dark
            } else {
                egui::Theme::Light
            });
            let _ = ctx.run(Default::default(), |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| {
                    let p = ds::palette(ui);
                    let mut markers = HashSet::new();
                    for category in [
                        Message, Thinking, System, Read, Edit, Command, Verify, Web, Plan, Agent,
                        Wait, Other,
                    ] {
                        let marker = p.marker(category);
                        assert!(markers.insert(marker));
                        assert!(ui.fonts(|f| {
                            f.has_glyphs(&egui::FontId::proportional(ds::BODY), marker)
                        }));
                        assert_ne!(p.category(category), p.canvas);
                    }
                });
            });
        }
    }

    #[test]
    fn metadata_and_exports_never_change_the_original_transcript() {
        let temp = fsutil::TestDir::new();
        let log = temp
            .0
            .join("rollout-2026-12-14T10-00-00-00000000-0000-7000-8000-000000000001.jsonl");
        let fixture = include_bytes!(
            "../tests/fixtures/sessions/codex/rollout-2026-12-14T10-00-00-00000000-0000-7000-8000-000000000001.jsonl"
        );
        std::fs::write(&log, fixture).unwrap();
        let mut records = sessions::codex::scan_sessions(
            &mut Default::default(),
            &temp.0,
            &Default::default(),
            Utc::now(),
        );
        let s = records.pop().unwrap();
        let path = temp.0.join("notes.json");
        let mut notes = Notes::load(&path).unwrap();
        let note = Note {
            archived: true,
            pinned: true,
            favorite: true,
            alias: "Local only".into(),
            tags: "x,y".into(),
        };
        notes.save(&path, &s, note.clone()).unwrap();
        assert!(Notes::load(&path).unwrap().get(&s) == Some(&note));
        assert!(notes.save(&temp.0, &s, Note::default()).is_err());
        assert!(notes.get(&s) == Some(&note));
        let selected = [s.clone(), s.clone()];
        assert!(write_export(&log, &selected).is_err());
        let export = temp.0.join("sessions.md");
        write_export(&export, &selected).unwrap();
        assert_eq!(
            std::fs::read_to_string(export)
                .unwrap()
                .matches(&format!("# {}", s.title))
                .count(),
            2
        );
        assert_eq!(std::fs::read(log).unwrap(), fixture);
    }
}
