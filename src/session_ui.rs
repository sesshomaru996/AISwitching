use super::*;
use crate::sessions::format_token_count;
use serde::{Deserialize, Serialize};
use std::{collections::BTreeMap, os::windows::process::CommandExt};

mod markdown;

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

#[derive(Default, PartialEq, Copy, Clone)]
enum View {
    #[default]
    Working,
    All,
    Projects,
    History,
    Favorites,
    Archive,
}
impl View {
    fn accepts(self, status: SessionStatus) -> bool {
        self != Self::Working || matches!(status, SessionStatus::Running | SessionStatus::Idle)
    }
}
#[derive(Default)]
struct Filters {
    view: View,
    project: Option<String>,
    profile: Option<Uuid>,
    model: Option<String>,
    period: usize,
    paths: Option<HashSet<PathBuf>>,
}

#[derive(Default)]
pub(super) struct Workspace {
    notes: Option<Notes>,
    filters: Filters,
    draft: Option<(Key, Note)>,
    checked: HashSet<Key>,
    preview: Option<Vec<SessionSummary>>,
    resume: Option<Key>,
    tab: usize,
    search: String,
    errors_only: bool,
    page: usize,
    previous: Option<Key>,
    reveal_selected: Option<Key>,
    composer: String,
    composer_key: Option<Key>,
    send_confirm: bool,
    run_error: Option<String>,
    run_states: HashMap<Uuid, remote::runner::RunStatus>,
    answers: HashMap<String, HashMap<String, String>>,
    approval_error: Option<String>,
    new_open: bool,
    new_tool: Option<ProviderId>,
    new_dir: String,
    new_prompt: String,
    folder_rx: Option<std::sync::mpsc::Receiver<Option<String>>>,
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

fn project_row(ui: &mut egui::Ui, p: &str, count: usize, running: usize, tokens: u64) -> egui::Response {
    let path = if p.is_empty() { t("ui.unknown_folder") } else { p };
    let name = Path::new(p).file_name().and_then(|v| v.to_str()).unwrap_or(path);
    let (rect, response) = ui.allocate_exact_size(
        egui::vec2(ui.available_width(), 56.), egui::Sense::click(),
    );
    let style = ui.style().interact(&response);
    ui.painter().rect_filled(rect, 7., style.weak_bg_fill);
    ui.painter().rect_stroke(rect, 7., style.bg_stroke, egui::StrokeKind::Inside);
    let area = rect.shrink2(egui::vec2(12., 7.));
    let col = (area.width() * 0.21).min(128.);
    let mut title = ui.new_child(egui::UiBuilder::new()
        .max_rect(egui::Rect::from_min_max(area.min, area.max - egui::vec2(3. * col, 0.)))
        .layout(egui::Layout::top_down(egui::Align::LEFT)));
    title.spacing_mut().item_spacing.y = 2.;
    title.add(egui::Label::new(RichText::new(name).strong().size(15.)).truncate());
    if name != path {
        title.add(egui::Label::new(RichText::new(path).small()).truncate());
    }
    let ink = ui.visuals().strong_text_color();
    for (i, (label, value, color)) in [
        (t("stats.sessions"), count.to_string(), ink),
        (t("desk.running"), running.to_string(), if running > 0 { cockpit::positive(ui) } else { ink }),
        (t("stats.tokens"), format_token_count(tokens), ui.visuals().hyperlink_color),
    ].into_iter().enumerate() {
        let center = area.center() + egui::vec2(area.width() / 2. - (2.5 - i as f32) * col, 0.);
        ui.painter().text(center - egui::vec2(0., 10.), egui::Align2::CENTER_CENTER,
            label, egui::FontId::proportional(11.), ui.visuals().text_color());
        ui.painter().text(center + egui::vec2(0., 9.), egui::Align2::CENTER_CENTER,
            value, egui::FontId::proportional(15.), color);
    }
    response.widget_info(|| egui::WidgetInfo::labeled(egui::WidgetType::Button, true, path));
    response.on_hover_text(path).on_hover_cursor(egui::CursorIcon::PointingHand)
}

fn project_text(s: &SessionSummary) -> &str {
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

fn status(ui: &mut egui::Ui, s: &SessionSummary) {
    let (bg, fg) = if s.activity.attention() {
        (Color32::from_rgb(77, 40, 26), Color32::from_rgb(255, 194, 150))
    } else {
        match s.status {
            SessionStatus::Running => (Color32::from_rgb(28, 68, 48), Color32::from_rgb(125, 232, 170)),
            SessionStatus::Idle => (Color32::from_rgb(66, 56, 26), Color32::from_rgb(245, 205, 100)),
            SessionStatus::Finished => (Color32::from_rgb(38, 43, 54), Color32::from_rgb(190, 201, 221)),
        }
    };
    badge(ui, s.activity.label(s.status), bg, fg);
}

impl App {
    fn reset_sessions(&mut self) {
        self.session_workspace.filters = Filters::default();
        self.session_workspace.reveal_selected = None;
        self.session_workspace.checked.clear();
        self.session_workspace.preview = None;
        self.session_workspace.resume = None;
        self.session_query.clear();
        self.session_tool_filter = None;
        self.session_status_filter = None;
    }

    pub(super) fn open_sessions(
        &mut self,
        tool: Option<ProviderId>,
        profile: Option<Uuid>,
        project: Option<String>,
    ) {
        self.reset_sessions();
        // Explicit history links may target finished sessions.
        self.session_workspace.filters.view = View::All;
        self.session_tool_filter = tool;
        self.session_workspace.filters.profile = profile;
        self.session_workspace.filters.project = project;
        self.go(ActivePage::Sessions);
    }

    pub(super) fn open_session(&mut self, key: Key) {
        self.open_sessions(None, None, None);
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
            self.session_workspace.reveal_selected = Some(key.clone());
            let _ = self.sessions_tx.send(SessionWorkerCmd::Select(Some(key)));
        }
    }

    pub(super) fn render_notification_options(&self, ui: &mut egui::Ui, settings: &mut AppSettings) {
        let prefs = &mut settings.session_alerts;
        ui.add_enabled_ui(settings.session_notifications_enabled, |ui| {
            ui.collapsing(t("sx.notify"), |ui| {
                ui.horizontal_wrapped(|ui| {
                    ui.checkbox(&mut prefs.completed, t("sessions.complete"));
                    ui.checkbox(&mut prefs.stalled, t("sx.inactive"));
                    ui.checkbox(&mut prefs.errors, t("sx.error"));
                    ui.checkbox(&mut prefs.waiting, t("sx.waiting"));
                });
                ui.checkbox(&mut prefs.background_only, t("sx.background"));
                ui.checkbox(&mut prefs.hide_titles, t("sx.hide"));
                ui.horizontal_wrapped(|ui| {
                    ui.label(t("sx.minutes"));
                    ui.add(egui::DragValue::new(&mut prefs.min_minutes).range(0..=1440));
                });
                ui.horizontal_wrapped(|ui| {
                    ui.label(t("sx.quiet"));
                    ui.add(
                        egui::DragValue::new(&mut prefs.quiet_start)
                            .range(0..=23)
                            .suffix(":00"),
                    );
                    ui.label("–");
                    ui.add(
                        egui::DragValue::new(&mut prefs.quiet_end)
                            .range(0..=23)
                            .suffix(":00"),
                    );
                });
            });
        });
    }

    pub(super) fn render_sessions_panel(&mut self, ui: &mut egui::Ui, ctx: &egui::Context) {
        let (all, selected, events, truncated, last, error, running, idle, total) = {
            let st = self.sessions_state.lock().unwrap();
            (
                st.sessions.clone(),
                st.selected_key.clone(),
                st.selected_events.clone(),
                st.selected_truncated,
                st.last_refreshed,
                st.event_error.clone(),
                st.stats.running_sessions,
                st.stats.idle_sessions,
                st.stats.total_tokens.effective_total(),
            )
        };
        let (private, path) = {
            let core = self.core.lock().unwrap();
            (
                core.settings.privacy,
                core.vault_root.join("session_workspace.json"),
            )
        };
        ui.horizontal_wrapped(|ui| {
            ui.heading(t("ui.session_title"));
            if !private && ui.button(t("desktop.new")).clicked() {
                self.session_workspace.new_open = true;
                self.session_workspace.new_tool = None;
            }
            ui.strong(tr!("ui.running_sessions", count = running));
            ui.label(tr!("ui.idle_sessions", count = idle));
            ui.label(tr!("ui.total_sessions", count = all.len()));
            ui.small(tr!("ui.tokens_total", count = format_token_count(total)))
                .on_hover_text(t("sx.sampled"));
            if ui.button(t("ui.refresh_now")).clicked() {
                let _ = self.sessions_tx.send(SessionWorkerCmd::RefreshNow);
            }
            ui.small(
                last.map(format_local_short)
                    .unwrap_or_else(|| t("ui.scanning").into()),
            )
            .on_hover_text(t("sx.inferred"));
        });
        if !private { self.session_runs(ui, ctx); }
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
            ws.search.clear();
            if ws.filters.view == View::Projects {
                ws.filters.view = View::All;
            }
        }
        let today = Local::now().date_naive();
        let f = &mut ws.filters;
        let mut clear = false;
        ui.horizontal_wrapped(|ui| {
            for (view, label) in [
                (View::Working, t("sx.working")),
                (View::All, t("sx.all")),
                (View::Projects, t("sx.projects")),
                (View::History, t("sx.history")),
                (View::Favorites, t("sx.favorites")),
                (View::Archive, t("sx.archive")),
            ] {
                if private && view == View::Projects {
                    continue;
                }
                if ui.selectable_value(&mut f.view, view, label).changed() {
                    f.project = None;
                    f.period = 0;
                    self.session_status_filter = None;
                }
            }
            if let Some(paths) = &f.paths {
                ui.strong(t("sx.from_stats"));
                if all
                    .iter()
                    .filter(|s| s.log_path.as_ref().is_some_and(|p| paths.contains(p)))
                    .count()
                    < paths.len()
                {
                    ui.small(t("sx.missing"));
                }
            }
            if (f.view != View::Projects || f.project.is_some())
                && !ws.checked.is_empty()
                && ui
                    .button(format!("{} ({})", t("sx.preview"), ws.checked.len()))
                    .clicked()
            {
                ws.preview = Some(
                    all.iter()
                        .filter(|s| ws.checked.contains(&s.key()))
                        .cloned()
                        .collect(),
                );
            }
        });
        ui.horizontal_wrapped(|ui| {
            if !private {
                ui.add(
                    egui::TextEdit::singleline(&mut self.session_query)
                        .desired_width((ui.available_width() - 510.).clamp(150., 310.))
                        .hint_text(t("ui.search_sessions")),
                );
            }
            egui::ComboBox::from_id_salt("sx.tool")
                .width(95.)
                .selected_text(
                    self.session_tool_filter
                        .map(|p| p.display_name())
                        .unwrap_or(t("ui.all_tools")),
                )
                .show_ui(ui, |ui| {
                    ui.selectable_value(&mut self.session_tool_filter, None, t("ui.all_tools"));
                    for p in ALL_PROVIDERS {
                        ui.selectable_value(&mut self.session_tool_filter, Some(p), p.display_name());
                    }
                });
            egui::ComboBox::from_id_salt("sx.status")
                .width(78.)
                .selected_text(
                    self.session_status_filter
                        .map(|st| st.label())
                        .unwrap_or(t("ui.all_statuses")),
                )
                .show_ui(ui, |ui| {
                    ui.selectable_value(&mut self.session_status_filter, None, t("ui.all_statuses"));
                    for st in [
                        SessionStatus::Running,
                        SessionStatus::Idle,
                        SessionStatus::Finished,
                    ] {
                        if f.view.accepts(st) {
                            ui.selectable_value(&mut self.session_status_filter, Some(st), st.label());
                        }
                    }
                });
            if !private {
                let account = f.profile.and_then(|id| {
                    all.iter()
                        .find(|s| s.profile_id == Some(id))?
                        .account_label
                        .as_deref()
                });
                egui::ComboBox::from_id_salt("sx.profile")
                    .width(90.)
                    .selected_text(account.unwrap_or(t("stats.profile")))
                    .show_ui(ui, |ui| {
                        ui.selectable_value(&mut f.profile, None, t("stats.profile"));
                        let profiles: BTreeMap<_, _> = all
                            .iter()
                            .filter_map(|s| Some((s.profile_id?, s.account_label.as_deref()?)))
                            .collect();
                        for (id, name) in profiles {
                            ui.selectable_value(
                                &mut f.profile,
                                Some(id),
                                format!("{} · {}", name, &id.to_string()[..8]),
                            );
                        }
                    });
            }
            if !private {
                egui::ComboBox::from_id_salt("sx.model")
                    .width(90.)
                    .selected_text(f.model.as_deref().unwrap_or(t("stats.model")))
                    .show_ui(ui, |ui| {
                        ui.selectable_value(&mut f.model, None, t("stats.model"));
                        for model in all
                            .iter()
                            .filter_map(|s| s.model.as_ref())
                            .collect::<std::collections::BTreeSet<_>>()
                        {
                            ui.selectable_value(&mut f.model, Some(model.clone()), model);
                        }
                    });
            }
            if f.view == View::History {
                let names = group_labels();
                egui::ComboBox::from_id_salt("sx.period")
                    .selected_text(names[f.period])
                    .show_ui(ui, |ui| {
                        for (idx, name) in names.iter().enumerate() {
                            ui.selectable_value(&mut f.period, idx, *name);
                        }
                    });
            }
            clear = ui.button(t("ui.clear_filters")).clicked();
        });
        if clear {
            self.reset_sessions();
            return;
        }
        let mut filtered = sessions::filter_sessions(
            &all,
            &self.session_query,
            self.session_tool_filter,
            self.session_status_filter,
            |s, q| {
                notes
                    .get(s)
                    .is_some_and(|n| n.alias.to_lowercase().contains(q) || n.tags.to_lowercase().contains(q))
            },
        );
        filtered.retain(|s| {
            let note = notes.get(s);
            (f.paths.is_some() && f.view == View::All
                || note.is_some_and(|n| n.archived) == (f.view == View::Archive))
                && f.view.accepts(s.status)
                && (f.view != View::Favorites || note.is_some_and(|n| n.favorite))
                && (f.profile.is_none() || f.profile == s.profile_id)
                && (f.model.is_none() || f.model == s.model)
                && (f.period == 0 || f.period == age_bucket(s, today))
                && f.paths
                    .as_ref()
                    .is_none_or(|paths| s.log_path.as_ref().is_some_and(|p| paths.contains(p)))
        });
        if f.view == View::Projects && f.project.is_none() {
            let mut projects: BTreeMap<&str, (usize, usize, u64)> = BTreeMap::new();
            for s in &filtered {
                let group = projects
                    .entry(s.project_dir.as_deref().unwrap_or(""))
                    .or_default();
                group.0 += 1;
                group.1 += usize::from(s.status == SessionStatus::Running);
                group.2 = group.2.saturating_add(s.tokens.effective_total());
            }
            if projects.is_empty() {
                ui.label(t("ui.no_sessions"));
            }
            for (p, (count, running, tokens)) in projects {
                if project_row(ui, p, count, running, tokens).clicked() {
                    f.project = Some(p.into());
                }
            }
            return;
        }
        if let Some(project) = &f.project {
            filtered.retain(|s| s.project_dir.as_deref().unwrap_or("") == project);
            if !private
                && ui
                    .button(format!(
                        "{} ×",
                        if project.is_empty() {
                            t("ui.unknown_folder")
                        } else {
                            project
                        }
                    ))
                    .clicked()
            {
                f.project = None;
            }
        }
        if f.view == View::History {
            filtered.sort_by_key(|s| std::cmp::Reverse(s.last_activity));
        } else {
            filtered.sort_by_key(|s| (!notes.get(s).is_some_and(|n| n.pinned), !s.activity.attention()));
        }
        if selected != ws.previous {
            ws.previous = selected.clone();
            ws.search.clear();
            ws.errors_only = false;
            ws.page = 0;
            ws.draft = None;
            ws.resume = None;
        }
        let detail = selected
            .as_ref()
            .and_then(|key| filtered.iter().copied().find(|s| is_key(s, key)));
        let height = ui.available_height().max(280.);
        let left = (ui.available_width() * 0.41).min(355.);
        let mut select = None;
        ui.separator();
        ui.horizontal_top(|ui| {
            ui.allocate_ui_with_layout(
                Vec2::new(left, height),
                egui::Layout::top_down(egui::Align::LEFT),
                |ui| {
                    if filtered.is_empty() {
                        ui.label(t("ui.no_sessions"));
                        return;
                    }
                    let ws = &mut self.session_workspace;
                    let notes = ws.notes.as_ref().unwrap_or(&empty);
                    let mut scroll = egui::ScrollArea::vertical()
                        .id_salt(("sx.list", ws.filters.view as u8))
                        .max_height(height)
                        .auto_shrink([false, false]);
                    if let Some(index) = ws
                        .reveal_selected
                        .as_ref()
                        .and_then(|key| filtered.iter().position(|s| is_key(s, key)))
                    {
                        scroll =
                            scroll.vertical_scroll_offset(index as f32 * (80. + ui.spacing().item_spacing.y));
                        ws.reveal_selected = None;
                    }
                    scroll.show_rows(ui, 80., filtered.len(), |ui, range| {
                        for i in range {
                            let s = filtered[i];
                            let key = s.key();
                            let mut checked = ws.checked.contains(&key);
                            let note = notes.get(s);
                            let active = selected.as_ref() == Some(&key);
                            let label = if private { t("ui.sessions") } else { title(s, note) };
                            let prefix = if note.is_some_and(|n| n.pinned) {
                                "↑ "
                            } else if note.is_some_and(|n| n.favorite) {
                                "★ "
                            } else {
                                ""
                            };
                            let when = if ws.filters.view == View::History {
                                group_labels()[age_bucket(s, today)].into()
                            } else {
                                s.last_activity.map(format_local_short).unwrap_or_default()
                            };
                            let (rect, _) = ui.allocate_exact_size(
                                Vec2::new(ui.available_width(), 80.),
                                egui::Sense::hover(),
                            );
                            let mut row = ui.new_child(egui::UiBuilder::new().max_rect(rect).id_salt(&key));
                            row.set_clip_rect(row.clip_rect().intersect(rect));
                            row.horizontal_centered(|ui| {
                                if !private
                                    && ui
                                        .checkbox(&mut checked, "")
                                        .on_hover_text(t("sx.batch"))
                                        .changed()
                                {
                                    if checked {
                                        ws.checked.insert(key.clone());
                                    } else {
                                        ws.checked.remove(&key);
                                    }
                                }
                                let subtitle = if private {
                                    when
                                } else {
                                    format!(
                                        "{} · {} · {}",
                                        project_text(s),
                                        when,
                                        note.map(|n| n.tags.as_str()).unwrap_or("")
                                    )
                                };
                                let mut info = String::new();
                                if s.tokens.effective_total() > 0 {
                                    info = format!(" · {}", format_token_count(s.tokens.effective_total()));
                                }
                                let heading = format!(
                                    "{} · {}{}",
                                    s.tool.display_name(),
                                    s.activity.label(s.status),
                                    info
                                );
                                let title = format!("{prefix}{}", label.replace(['\r', '\n'], " "));
                                let (card, response) = ui.allocate_exact_size(
                                    egui::vec2(ui.available_width(), 78.),
                                    egui::Sense::click(),
                                );
                                let visuals = ui.style().interact_selectable(&response, active);
                                let accent = cockpit::provider_color(ui, s.tool);
                                ui.painter().rect_filled(card, 7., visuals.weak_bg_fill.blend(accent.gamma_multiply(0.10)));
                                ui.painter().vline(card.left() + 3., card.y_range().shrink(7.), (3., accent));
                                ui.painter().rect_stroke(
                                    card,
                                    7.,
                                    visuals.bg_stroke,
                                    egui::StrokeKind::Inside,
                                );
                                let mut inner = ui.new_child(
                                    egui::UiBuilder::new()
                                        .max_rect(card.shrink2(egui::vec2(9., 10.)))
                                        .layout(egui::Layout::top_down(egui::Align::LEFT)),
                                );
                                inner.spacing_mut().item_spacing.y = 3.;
                                let mut line = RichText::new(&heading).small().color(accent);
                                if s.activity.attention() {
                                    line = line.strong().color(inner.visuals().warn_fg_color);
                                } else if s.status == SessionStatus::Running {
                                    line = line.strong();
                                }
                                for text in [
                                    line,
                                    RichText::new(&title).strong(),
                                    RichText::new(&subtitle).small(),
                                ] {
                                    inner.add(
                                        egui::Label::new(text)
                                            .truncate()
                                            .selectable(false)
                                            .sense(egui::Sense::hover()),
                                    );
                                }
                                if response.clicked() {
                                    select = Some(key);
                                }
                                response.widget_info(|| {
                                    egui::WidgetInfo::selected(
                                        egui::WidgetType::SelectableLabel,
                                        true,
                                        active,
                                        &title,
                                    )
                                });
                                response.on_hover_text(format!("{heading}\n{title}\n{subtitle}"));
                            });
                        }
                    });
                },
            );
            ui.separator();
            ui.allocate_ui_with_layout(
                Vec2::new(ui.available_width(), height),
                egui::Layout::top_down(egui::Align::LEFT),
                |ui| {
                    let Some(s) = detail else {
                        ui.label(t("ui.select_session"));
                        ui.small(t("sx.inferred"));
                        return;
                    };
                    ui.horizontal_wrapped(|ui| {
                        ui.strong(s.tool.display_name());
                        status(ui, s);
                        if !private && let Some(model) = &s.model {
                            ui.small(model);
                        }
                    });
                    if private {
                        ui.label(t("sx.private"));
                        egui::ScrollArea::vertical()
                            .id_salt("sx.private")
                            .show(ui, |ui| self.session_usage(ui, s, &events));
                        return;
                    }
                    let note = self.session_workspace.notes.as_ref().and_then(|n| n.get(s));
                    ui.add(egui::Label::new(RichText::new(title(s, note)).strong()).truncate())
                        .on_hover_text(title(s, note));
                    ui.horizontal_wrapped(|ui| {
                        for (idx, name) in [
                            t("sx.conversation"),
                            t("sx.timeline"),
                            t("sx.usage"),
                            t("sx.details"),
                        ]
                        .into_iter()
                        .enumerate()
                        {
                            ui.selectable_value(&mut self.session_workspace.tab, idx, name);
                        }
                        if let Some(p) = s.log_path.as_deref() {
                            if ui.button(t("main.stats")).clicked() {
                                self.stats.filter_session(p);
                                self.go(ActivePage::Stats);
                            }
                        }
                    });
                    if s.partial_only {
                        ui.small(t("ui.agy_transcript"));
                    }
                    if truncated {
                        ui.small(t("ui.large_log"));
                    }
                    if let Some(err) = error {
                        ui.colored_label(ui.visuals().error_fg_color, tr!("ui.log_error", err = err));
                    }
                    if self.session_workspace.tab < 2 {
                        ui.scope_builder(egui::UiBuilder::new().max_rect(egui::Rect::from_min_size(ui.cursor().min, egui::vec2(ui.available_width(), (ui.available_height() - 174.).max(80.)))), |ui| {
                            self.session_conversation(ui, s, &events);
                        });
                        egui::ScrollArea::vertical().id_salt(("composer", s.key())).auto_shrink([false, true])
                            .show(ui, |ui| self.session_composer(ui, s));
                    } else {
                        egui::ScrollArea::vertical()
                            .id_salt(("sx.info", s.key(), self.session_workspace.tab))
                            .auto_shrink([false, false])
                            .show(ui, |ui| {
                                if self.session_workspace.tab == 2 {
                                    self.session_usage(ui, s, &events);
                                } else {
                                    self.session_details(ui, s, &path);
                                }
                            });
                    }
                },
            );
        });
        if let Some(key) = select {
            let _ = self.sessions_tx.send(SessionWorkerCmd::Select(Some(key)));
        }
        if !private {
            self.export_preview(ctx);
            self.new_session_dialog(ctx, &all);
        }
    }

    fn session_usage(&self, ui: &mut egui::Ui, s: &SessionSummary, events: &[SessionEvent]) {
        let tokens = s.tokens;
        let total = tokens.effective_total();
        ui.heading(format!(
            "{} · {}",
            t("sessions.tokens"),
            if total == 0 {
                t("stats.unknown").into()
            } else {
                format_token_count(total)
            }
        ));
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
            ui.label(format!("{name} · {n}"));
            ui.add(egui::ProgressBar::new(n as f32 / max as f32).desired_height(7.));
        }
        ui.small(t("sx.overlap"));
        if let (Some(start), Some(end)) = (s.started, s.last_activity) {
            let seconds = (end - start).num_seconds().max(0);
            ui.label(format!(
                "{} · {}:{:02}:{:02}",
                t("sx.elapsed"),
                seconds / 3600,
                (seconds / 60) % 60,
                seconds % 60
            ));
        }
        let cost = s.log_path.as_ref().and_then(|p| {
            self.stats
                .session_cost(p, &self.core.lock().unwrap().settings.prices)
        });
        ui.label(format!(
            "{} · {}",
            t("sx.cost"),
            cost.map(|c| format!("USD {c:.4}"))
                .unwrap_or_else(|| t("stats.unknown").into())
        ))
        .on_hover_text(t("stats.estimate"));
        ui.separator();
        ui.label(t("sx.visible"));
        for (kind, label) in [
            (EventKind::User, t("stats.turns")),
            (EventKind::ToolCall, t("stats.calls")),
        ] {
            ui.label(format!(
                "{label} · {}",
                events.iter().filter(|ev| ev.kind == kind).count()
            ));
        }
        let mut times = events.iter().filter_map(|ev| ev.time.map(|ts| ts.timestamp()));
        if let Some(first) = times.next() {
            let (min, max) = times.fold((first, first), |(a, b), v| (a.min(v), b.max(v)));
            let mut buckets = [0_u32; 16];
            for ts in events.iter().filter_map(|ev| ev.time.map(|ts| ts.timestamp())) {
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
                ui.painter().rect_filled(bar, 2., ui.visuals().hyperlink_color);
                let time = DateTime::from_timestamp(min + (max - min) * idx as i64 / 16, 0)
                    .map(format_local_short)
                    .unwrap_or_default();
                ui.interact(
                    egui::Rect::from_min_size(egui::pos2(x, rect.top()), Vec2::new(dx, rect.height())),
                    ui.id().with(idx),
                    egui::Sense::hover(),
                )
                .on_hover_text(format!("{time} · {n}"));
            }
            ui.small(t("sx.events"));
        }
    }

    fn session_details(&mut self, ui: &mut egui::Ui, s: &SessionSummary, path: &Path) {
        let key = s.key();
        ui.horizontal_wrapped(|ui| {
            if let Some(id) = s.profile_id {
                let exists = self
                    .core
                    .lock()
                    .unwrap()
                    .vault
                    .profiles()
                    .iter()
                    .any(|p| p.id == id && p.provider == s.tool);
                if ui
                    .add_enabled(
                        exists,
                        egui::Button::new(format!(
                            "{} · {}",
                            s.account_label.as_deref().unwrap_or(t("ui.unlinked")),
                            if s.instance.is_some() {
                                t("sx.launch_profile")
                            } else {
                                t("sx.estimated")
                            }
                        )),
                    )
                    .clicked()
                {
                    self.open_profile(s.tool, id);
                }
            } else {
                ui.small(t("ui.unlinked"));
            }
            if ui.button(t("ui.export_markdown")).clicked() {
                self.session_workspace.preview = Some(vec![s.clone()]);
            }
        });
        ui.small(t("sx.inferred"));
        for (name, value) in [
            (t("sessions.start"), s.started),
            (t("sessions.last"), s.last_activity),
        ] {
            if let Some(ts) = value {
                ui.label(format!("{} · {}", name, format_local_dt(ts)));
            }
        }
        ui.horizontal_wrapped(|ui| {
            if ui.small_button(t("sx.copy_id")).clicked() {
                ui.ctx().copy_text(s.id.clone());
            }
            ui.label(&s.id);
        });
        let resumable = if s.instance.is_none() {
            sessions::resume_command(s.tool, &s.id)
        } else {
            ui.small(t("sx.isolated"));
            None
        };
        if let Some(cmd) = &resumable {
            if ui.button(t("ui.copy_resume")).clicked() {
                ui.ctx().copy_text(cmd.clone());
            }
        } else if s.tool == ProviderId::Agy {
            ui.small(t("ui.no_resume"));
        }
        if let Some(dir) = s.project_dir.as_deref() {
            ui.add(egui::Label::new(dir).wrap());
            let local = matches!(Path::new(dir).components().next(), Some(std::path::Component::Prefix(prefix)) if matches!(prefix.kind(),std::path::Prefix::Disk(_) | std::path::Prefix::VerbatimDisk(_)))
                && Path::new(dir).is_absolute();
            ui.horizontal_wrapped(|ui| {
                if ui.button(t("sx.copy_path")).clicked() {
                    ui.ctx().copy_text(dir.to_owned());
                }
                if ui
                    .add_enabled(local, egui::Button::new(t("ui.open_folder")))
                    .clicked()
                {
                    if let Err(err) = open_project(dir) {
                        self.core
                            .lock()
                            .unwrap()
                            .set_notice(NoticeKind::Error, tr!("ui.open_failed", err = err));
                    }
                }
                if local && resumable.is_some() && ui.button(t("sx.resume")).clicked() {
                    self.session_workspace.resume = Some(key.clone());
                }
            });
            if self.session_workspace.resume.as_ref() == Some(&key) {
                self.affinity_ui(ui, s);
                ui.label(t("sx.confirm_resume"));
                ui.horizontal_wrapped(|ui| {
                    if ui.button(t("sx.resume_now")).clicked() {
                        self.session_workspace.resume = None;
                        if let Err(e) = resume(s, dir) {
                            self.core
                                .lock()
                                .unwrap()
                                .set_notice(NoticeKind::Error, format!("{}: {e}", t("sx.resume")));
                        }
                    }
                    if ui.button(t("ui.cancel")).clicked() {
                        self.session_workspace.resume = None;
                    }
                });
            }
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
            .get_or_insert_with(|| (key, notes.get(s).cloned().unwrap_or_default()));
        ui.horizontal_wrapped(|ui| {
            ui.checkbox(&mut note.pinned, t("sx.pin"));
            ui.checkbox(&mut note.favorite, t("sx.favorite"));
            ui.checkbox(&mut note.archived, t("sx.archive"));
        });
        ui.label(t("sx.alias"));
        ui.add(
            egui::TextEdit::singleline(&mut note.alias)
                .char_limit(140)
                .desired_width(ui.available_width()),
        );
        ui.label(t("sx.tags"));
        ui.add(
            egui::TextEdit::singleline(&mut note.tags)
                .char_limit(160)
                .desired_width(ui.available_width()),
        );
        ui.small(t("sx.local"));
        ui.horizontal_wrapped(|ui| {
            if ui.button(t("ui.save")).clicked() {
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
            if ui.button(t("ui.cancel")).clicked() {
                *note = notes.get(s).cloned().unwrap_or_default();
            }
        });
    }

    fn session_conversation(&mut self, ui: &mut egui::Ui, s: &SessionSummary, events: &[SessionEvent]) {
        let ws = &mut self.session_workspace;
        let mut jump = false;
        ui.horizontal_wrapped(|ui| {
            if ui
                .add(
                    egui::TextEdit::singleline(&mut ws.search)
                        .desired_width(150.)
                        .hint_text(t("sx.find")),
                )
                .changed()
            {
                ws.page = 0;
                jump = true;
            }
            if ui.selectable_label(ws.errors_only, t("sx.errors")).clicked() {
                ws.errors_only = !ws.errors_only;
                ws.page = 0;
                jump = true;
            }
            if ui.button(t("sx.latest")).clicked() {
                ws.page = 0;
                ws.search.clear();
                ws.errors_only = false;
                jump = true;
            }
            if ui
                .button(if self.session_auto_scroll {
                    t("ui.pause_scroll")
                } else {
                    t("ui.resume_scroll")
                })
                .clicked()
            {
                self.session_auto_scroll = !self.session_auto_scroll;
            }
        });
        let query = ws.search.trim().to_lowercase();
        let matching: Vec<_> = events
            .iter()
            .enumerate()
            .filter(|(_, ev)| {
                (!ws.errors_only || is_error(ev))
                    && (query.is_empty()
                        || ev.text.to_lowercase().contains(&query)
                        || ev
                            .tool_name
                            .as_deref()
                            .is_some_and(|n| n.to_lowercase().contains(&query)))
            })
            .collect();
        let filtered: Vec<_> = matching.iter().map(|(_, event)| (*event).clone()).collect();
        let blocks = remote::transcript::blocks(&filtered);
        const PAGE: usize = 50;
        let last_page = blocks.len().saturating_sub(1) / PAGE;
        ws.page = ws.page.min(last_page);
        if last_page > 0 {
            ui.horizontal_wrapped(|ui| {
                if ui
                    .add_enabled(ws.page < last_page, egui::Button::new(t("sx.previous")))
                    .clicked()
                {
                    ws.page += 1;
                }
                ui.small(format!("{} / {}", last_page + 1 - ws.page, last_page + 1));
                if ui
                    .add_enabled(ws.page > 0, egui::Button::new(t("sx.next")))
                    .clicked()
                {
                    ws.page -= 1;
                }
            });
        }
        let end = blocks.len().saturating_sub(ws.page * PAGE);
        let page = &blocks[end.saturating_sub(PAGE)..end];
        let mut scroll = egui::ScrollArea::vertical()
            .id_salt(("sx.read", s.key(), ws.tab, ws.page))
            .auto_shrink([false, false])
            .stick_to_bottom(self.session_auto_scroll && ws.page == 0 && s.status == SessionStatus::Running);
        if jump {
            scroll = scroll.vertical_scroll_offset(if query.is_empty() && !ws.errors_only {
                1e8
            } else {
                0.
            });
        }
        scroll.show(ui, |ui| {
            if page.is_empty() {
                ui.label(t("ui.no_events"));
                return;
            }
            for (index, block) in page.iter().enumerate() {
                use remote::transcript::Block;
                match block {
                    Block::Tools { items, .. } => {
                        egui::CollapsingHeader::new(format!("{} ({})", t("desktop.tools"), items.len()))
                            .id_salt((s.key(), ws.page, index, "tools"))
                            .show(ui, |ui| for (i, item) in items.iter().enumerate() {
                                let label = if item.name.is_empty() { t("desktop.tool") } else { &item.name };
                                egui::CollapsingHeader::new(format!("{}  {}", label, item.input_preview))
                                    .id_salt((s.key(), ws.page, index, i))
                                    .show(ui, |ui| {
                                        if !item.input.is_empty() { ui.label(&item.input); }
                                        if let Some(result) = &item.result { ui.separator(); ui.label(result); }
                                        if item.truncated { ui.small(t("desktop.truncated")); }
                                    });
                            });
                    }
                    Block::User { text, time, .. } | Block::Assistant { text, time, .. } | Block::Thinking { text, time } | Block::System { text, time } => {
                        let kind = match block { Block::User { .. } => EventKind::User, Block::Assistant { .. } => EventKind::Assistant, Block::Thinking { .. } => EventKind::Thinking, _ => EventKind::System };
                        ui.push_id((s.key(), ws.page, index, time, kind), |ui| {
                            render_event(ui, &SessionEvent { kind, text: text.clone(), time: *time, tool_name: None });
                        });
                    }
                }
            }
        });
    }

    fn session_runs(&mut self, ui: &mut egui::Ui, ctx: &egui::Context) {
        use remote::runner::RunStatus;
        let runs = self.session_control.list_runs();
        let ws = &mut self.session_workspace;
        let mut changed = false;
        ws.run_states.retain(|id, _| runs.iter().any(|r| r.id == *id));
        ws.answers.retain(|id, _| runs.iter().any(|r| r.approval.as_ref().is_some_and(|a| a["request_id"] == id.as_str())));
        for run in &runs {
            if ws.run_states.insert(run.id, run.status) != Some(run.status) { changed = true; }
        }
        if changed { let _ = self.sessions_tx.send(SessionWorkerCmd::RefreshNow); }
        if runs.iter().any(|r| matches!(r.status, RunStatus::Running | RunStatus::Queued)) {
            ctx.request_repaint_after(Duration::from_millis(500));
        }
        if runs.iter().any(|r| r.approval.is_some()) {
            egui::ScrollArea::vertical().id_salt("pending-approvals").max_height(260.0).show(ui, |ui| {
                for run in &runs {
                    let Some(request) = &run.approval else { continue };
                    let Some(id) = request["request_id"].as_str() else { continue };
                    let answers = ws.answers.entry(id.to_owned()).or_default();
                    ui.push_id(id, |ui| ui.group(|ui| {
                        ui.strong(format!("{} · {} · {}", run.tool.display_name(), run.cwd.display(), request["title"].as_str().unwrap_or("")));
                        if let Some(detail) = request["detail"].as_str().filter(|s| !s.is_empty()) { ui.label(detail); }
                        for question in request["questions"].as_array().into_iter().flatten() {
                            let Some(key) = question["id"].as_str() else { continue };
                            let answer = answers.entry(key.to_string()).or_default();
                            ui.label(question["question"].as_str().unwrap_or(""));
                            ui.horizontal_wrapped(|ui| {
                                for option in question["options"].as_array().into_iter().flatten().filter_map(|s| s.as_str()) {
                                    ui.selectable_value(answer, option.to_owned(), option);
                                }
                            });
                            ui.text_edit_singleline(answer);
                        }
                        ui.horizontal_wrapped(|ui| {
                            let ready = answers.values().all(|s| !s.trim().is_empty());
                            let label = if answers.is_empty() { t("desktop.approve") } else { t("desktop.send") };
                            let decision = if ui.button(t("desktop.deny")).clicked() { "deny" }
                                else if ui.add_enabled(ready, egui::Button::new(label)).clicked() { "allow" }
                                else if request["allow_session"] == true && ui.button(t("desktop.approve_session")).clicked() { "session" }
                                else { return };
                            let body = serde_json::json!({"request_id":id,"decision":decision,"answers":answers});
                            ws.approval_error = self.session_control.respond(run.id, &body).err();
                        });
                    }));
                }
                if let Some(message) = &ws.approval_error { ui.colored_label(ui.visuals().error_fg_color, message); }
            });
        } else {
            ws.approval_error = None;
        }
        if !runs.is_empty() {
            egui::CollapsingHeader::new(format!("{} ({})", t("desktop.runs"), runs.len())).show(ui, |ui| {
                for run in &runs {
                    ui.horizontal_wrapped(|ui| {
                        let state = match run.status { RunStatus::Queued => "desktop.queued", RunStatus::Running => "desktop.running", RunStatus::Completed => "desktop.completed", RunStatus::Failed => "desktop.failed", RunStatus::Cancelled => "desktop.cancelled" };
                        ui.label(format!("{} · {} · {}", run.tool.display_name(), run.session_id.as_deref().unwrap_or(t("desktop.new")), t(state)));
                        if matches!(run.status, RunStatus::Running | RunStatus::Queued) && ui.button(t("desktop.stop")).clicked() { self.session_control.cancel(run.id); }
                    });
                    if run.status == RunStatus::Failed {
                        ui.colored_label(ui.visuals().error_fg_color, format!("{}\n{}", run.reason.as_deref().unwrap_or(""), run.output.lines().rev().take(5).collect::<Vec<_>>().into_iter().rev().collect::<Vec<_>>().join("\n")));
                    }
                }
            });
        }
    }

    fn session_composer(&mut self, ui: &mut egui::Ui, s: &SessionSummary) {
        use remote::runner::RunStatus;
        self.affinity_ui(ui, s);
        let ws = &mut self.session_workspace;
        if ws.composer_key.as_ref() != Some(&s.key()) {
            ws.composer_key = Some(s.key()); ws.composer.clear(); ws.send_confirm = false; ws.run_error = None;
        }
        let runs: Vec<_> = self.session_control.list_runs().into_iter().filter(|r|
            r.tool == s.tool && r.instance == s.instance && r.session_id.as_deref() == Some(&s.id)).collect();
        let terminal_active = self.session_control.has_terminal(s);
        let server = self.remote_server.as_ref();
        ui.separator();
        if ui.add(egui::TextEdit::multiline(&mut ws.composer).desired_rows(3).desired_width(f32::INFINITY).hint_text(t("desktop.prompt"))).changed() {
            ws.send_confirm = false;
        }
        let text = ws.composer.trim();
        let has_text = !text.is_empty();
        let new = text == "/new";
        let slash_terminal = !new && self.session_control.requires_terminal(s.tool, s.instance, s.project_dir.as_deref().map(Path::new), text);
        if terminal_active || slash_terminal {
            ui.label(t(if terminal_active { "terminal.in_use" } else { "desktop.slash" }));
        }
        ui.horizontal_wrapped(|ui| {
            let queued = runs.iter().filter(|r| r.status == RunStatus::Queued).count();
            ui.label(format!("{}: {queued}", t("desktop.queued")));
            if runs.iter().any(|r| r.status == RunStatus::Running) { ui.strong(t("desktop.running")); }
            if ui.add_enabled(has_text && (new || (!terminal_active && !slash_terminal)), egui::Button::new(t("desktop.send"))).clicked() {
                if new {
                    ws.new_open = true; ws.new_tool = Some(s.tool); ws.new_dir = s.project_dir.clone().unwrap_or_default(); ws.new_prompt.clear(); ws.composer.clear();
                } else {
                    let settings = self.core.lock().unwrap().settings.remote.clone();
                    match self.session_control.submit(s, &ws.composer, false, &settings) {
                        Ok(_) => { ws.composer.clear(); ws.run_error = None; ws.send_confirm = false; }
                        Err(e) if e == remote::runner::EXTERNAL_SESSION => { ws.send_confirm = true; ws.run_error = None; }
                        Err(e) => ws.run_error = Some(e),
                    }
                }
            }
            let prefill = (slash_terminal || terminal_active) && !new && !ws.composer.trim().is_empty();
            if ui.button(t(if prefill { "terminal.type" } else { "terminal.live" })).clicked() {
                match server {
                    Some(server) => {
                        let draft = if prefill { ws.composer.trim() } else { "" };
                        let url = server.terminal_url(s, draft);
                        ui.ctx().open_url(egui::OpenUrl::new_tab(url));
                        ws.run_error = None;
                    }
                    None => ws.run_error = Some(t("terminal.enable_remote").into()),
                }
            }
            for run in runs.iter().filter(|r| matches!(r.status, RunStatus::Running | RunStatus::Queued)) {
                if ui.button(format!("{} {}", t("desktop.stop"), &run.id.to_string()[..8])).clicked() { self.session_control.cancel(run.id); }
            }
        });
        if ws.send_confirm && !terminal_active && !slash_terminal {
            ui.horizontal_wrapped(|ui| {
                ui.label(t("desktop.external"));
                if ui.button(t("desktop.send_anyway")).clicked() {
                    let settings = self.core.lock().unwrap().settings.remote.clone();
                    match self.session_control.submit(s, &ws.composer, true, &settings) {
                        Ok(_) => { ws.composer.clear(); ws.run_error = None; ws.send_confirm = false; }
                        Err(e) => ws.run_error = Some(e),
                    }
                }
                if ui.button(t("ui.cancel")).clicked() { ws.send_confirm = false; }
            });
        }
        if let Some(error) = &ws.run_error { ui.colored_label(ui.visuals().error_fg_color, error); }
        for run in runs.iter().filter(|r| r.status == RunStatus::Failed) {
            ui.colored_label(ui.visuals().error_fg_color, format!("{}: {}\n{}", t("desktop.failed"), run.reason.as_deref().unwrap_or(""), run.output.lines().rev().take(5).collect::<Vec<_>>().into_iter().rev().collect::<Vec<_>>().join("\n")));
        }
    }

    fn new_session_dialog(&mut self, ctx: &egui::Context, all: &[SessionSummary]) {
        let ws = &mut self.session_workspace;
        if let Some(rx) = &ws.folder_rx {
            if let Ok(path) = rx.try_recv() { if let Some(path) = path { ws.new_dir = path; } ws.folder_rx = None; }
        }
        if !ws.new_open { return; }
        let mut open = true;
        egui::Window::new(t("desktop.new")).open(&mut open).show(ctx, |ui| {
            let tool = ws.new_tool.get_or_insert(ProviderId::Codex);
            egui::ComboBox::from_id_salt("desktop.new.tool").selected_text(tool.display_name()).show_ui(ui, |ui| {
                for p in ALL_PROVIDERS { ui.selectable_value(tool, p, p.display_name()); }
            });
            let mut dirs = Vec::new();
            for session in all { if let Some(dir) = &session.project_dir { if !dirs.contains(dir) { dirs.push(dir.clone()); } } }
            egui::ComboBox::from_id_salt("desktop.new.dir").selected_text(if ws.new_dir.is_empty() { t("desktop.folder") } else { &ws.new_dir }).show_ui(ui, |ui| {
                for dir in dirs { ui.selectable_value(&mut ws.new_dir, dir.clone(), dir); }
            });
            ui.horizontal(|ui| {
                ui.text_edit_singleline(&mut ws.new_dir);
                if ui.add_enabled(ws.folder_rx.is_none(), egui::Button::new(t("desktop.browse"))).clicked() {
                    let (tx, rx) = std::sync::mpsc::channel(); ws.folder_rx = Some(rx);
                    let ctx = ctx.clone();
                    std::thread::spawn(move || {
                        let output = std::process::Command::new("powershell.exe").creation_flags(0x08000000)
                            .args(["-NoProfile", "-STA", "-Command", "Add-Type -AssemblyName System.Windows.Forms; [Console]::OutputEncoding = [System.Text.Encoding]::UTF8; $d = New-Object System.Windows.Forms.FolderBrowserDialog; if ($d.ShowDialog() -eq 'OK') { [Console]::Write($d.SelectedPath) }"]).output();
                        let _ = tx.send(output.ok().filter(|o| o.status.success()).and_then(|o| String::from_utf8(o.stdout).ok()).filter(|s| !s.is_empty())); ctx.request_repaint();
                    });
                }
            });
            ui.add(egui::TextEdit::multiline(&mut ws.new_prompt).desired_rows(4).desired_width(f32::INFINITY).hint_text(t("desktop.prompt")));
            if ui.add_enabled(!ws.new_prompt.trim().is_empty() && !ws.new_dir.trim().is_empty(), egui::Button::new(t("desktop.start"))).clicked() {
                let settings = self.core.lock().unwrap().settings.remote.clone();
                match self.session_control.submit_new(*tool, None, Path::new(&ws.new_dir), &ws.new_prompt, &settings) {
                    Ok(_) => { ws.new_open = false; ws.new_prompt.clear(); ws.run_error = None; let _ = self.sessions_tx.send(SessionWorkerCmd::RefreshNow); }
                    Err(e) if e == remote::runner::PTY_COMMAND => ws.run_error = Some(t("desktop.slash").into()),
                    Err(e) => ws.run_error = Some(e),
                }
            }
            if let Some(error) = &ws.run_error { ui.colored_label(ui.visuals().error_fg_color, error); }
        });
        ws.new_open &= open;
    }

    fn export_preview(&mut self, ctx: &egui::Context) {
        let Some(list) = self.session_workspace.preview.as_mut() else {
            return;
        };
        let mut open = true;
        let mut save = false;
        egui::Window::new(t("sx.preview"))
            .open(&mut open)
            .resizable(true)
            .default_width(450.)
            .show(ctx, |ui| {
                ui.label(t("sx.export_info"));
                egui::ScrollArea::vertical().max_height(220.).show(ui, |ui| {
                    list.retain(|s| {
                        let mut yes = true;
                        ui.checkbox(&mut yes, format!("{} · {}", s.tool.display_name(), s.title));
                        yes
                    });
                });
                save = ui
                    .add_enabled(
                        !list.is_empty(),
                        egui::Button::new(format!("{} ({})", t("ui.export_markdown"), list.len())),
                    )
                    .clicked();
            });
        if save {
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
                open = false;
            }
        }
        if !open {
            self.session_workspace.preview = None;
        }
    }
}

fn is_error(ev: &SessionEvent) -> bool {
    matches!(ev.kind, EventKind::System | EventKind::ToolResult)
        && ev.text.starts_with(&tr!("sessions.error", message = ""))
}

fn render_event(ui: &mut egui::Ui, ev: &SessionEvent) {
    use sessions::presentation::{Presentation::*, classify};
    let display = if ev.kind == EventKind::User { classify(&ev.text) } else { None };
    let (label, body, status) = match &display {
        Some(Context) => (t("sx.context"), ev.text.as_str(), ""),
        Some(Task { status, summary }) => (t("sx.task"), *summary, *status),
        Some(Wake { message }) => (t("sx.mention"), *message, ""),
        Some(Prompt { message }) => (ev.kind.label(), *message, ""),
        None => (ev.kind.label(), ev.text.as_str(), ""),
    };
    let citations = if ev.kind == EventKind::Assistant { sessions::presentation::citations(body) } else { None };
    let body = citations.as_ref().map_or(body, |c| c.body);
    let stamp = ev.time.map(|ts| ts.with_timezone(&Local).format("%H:%M:%S").to_string()).unwrap_or_default();
    let context = matches!(display, Some(Context)) || (ev.kind == EventKind::System
        && !is_error(ev) && (body.len() > 240 || body.contains('\n')));
    let v = ui.visuals();
    let accent = if is_error(ev) {
        v.error_fg_color
    } else if matches!(display, Some(Task { .. })) {
        match status {
            "failed" => v.error_fg_color,
            "completed" => cockpit::positive(ui),
            _ => v.warn_fg_color,
        }
    } else {
        match ev.kind {
            EventKind::User => v.hyperlink_color,
            EventKind::Assistant => cockpit::positive(ui),
            EventKind::Thinking => if v.dark_mode { Color32::from_rgb(202, 167, 255) } else { Color32::from_rgb(113, 55, 164) },
            EventKind::ToolCall => v.warn_fg_color,
            EventKind::ToolResult => if v.dark_mode { Color32::from_rgb(99, 220, 240) } else { Color32::from_rgb(0, 101, 128) },
            EventKind::System => v.text_color(),
        }
    };
    if context || ev.kind == EventKind::Thinking {
        let title = if context { t("sx.context") } else { label };
        egui::CollapsingHeader::new(RichText::new(format!("{title}   {stamp}")).color(accent))
            .id_salt(ui.next_auto_id())
            .show(ui, |ui| original_input(ui, body));
        return;
    }
    let frame = egui::Frame::group(ui.style())
        .fill(v.faint_bg_color.blend(accent.gamma_multiply(0.07)))
        .stroke(Stroke::new(1_f32, accent.gamma_multiply(0.40)));
    let prompt = ev.kind == EventKind::User && !matches!(display, Some(Task { .. }));
    ui.horizontal_top(|ui| {
        if prompt && ui.available_width() >= 440. {
            ui.add_space(ui.available_width() * 0.12);
        }
        ui.vertical(|ui| frame.show(ui, |ui| {
            ui.set_min_width(ui.available_width());
            ui.horizontal_wrapped(|ui| {
                ui.label(RichText::new(label).strong().color(accent));
                if !status.is_empty() { ui.colored_label(accent, status); }
                if let Some(tool) = ev.tool_name.as_deref() {
                    ui.small(tool);
                }
                if !stamp.is_empty() { ui.small(stamp); }
                if ui.small_button(t("ui.copy")).clicked() {
                    ui.ctx().copy_text(body.to_owned());
                }
            });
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
                egui::CollapsingHeader::new(t("sx.full"))
                    .id_salt(ui.next_auto_id())
                    .show(ui, render);
            } else {
                render(ui);
            }
            if display.is_some() {
                egui::CollapsingHeader::new(t("sx.original"))
                    .id_salt(ui.next_auto_id())
                    .show(ui, |ui| original_input(ui, &ev.text));
            }
            if let Some(citations) = citations {
                egui::CollapsingHeader::new(format!("{} ({})", t("sx.sources"), citations.entries.len()))
                    .id_salt(ui.next_auto_id())
                    .show(ui, |ui| {
                        for entry in citations.entries {
                            ui.add(egui::Label::new(RichText::new(entry.source).monospace()).wrap());
                            if !entry.note.is_empty() { ui.label(entry.note); }
                        }
                        for id in citations.rollout_ids { ui.small(id); }
                    });
            }
        }));
    });
}

fn original_input(ui: &mut egui::Ui, body: &str) {
    if ui.small_button(t("ui.copy")).clicked() { ui.ctx().copy_text(body.to_owned()); }
    ui.add(egui::Label::new(body).wrap());
}

fn write_export(path: &Path, sessions: &[SessionSummary]) -> anyhow::Result<()> {
    anyhow::ensure!(
        path.extension().is_some_and(|ext| ext.eq_ignore_ascii_case("md")),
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
    let system = env::var_os("SystemRoot").ok_or_else(|| anyhow::anyhow!(t("ui.unknown_folder")))?;
    Command::new(PathBuf::from(system).join("explorer.exe"))
        .arg(dir)
        .spawn()?;
    Ok(())
}

fn resume(s: &SessionSummary, dir: &str) -> anyhow::Result<()> {
    anyhow::ensure!(
        s.instance.is_none() && sessions::resume_command(s.tool, &s.id).is_some() && Path::new(dir).is_dir(),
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
    fn working_is_default_and_never_includes_finished() {
        let view = Filters::default().view;
        assert!(view.accepts(SessionStatus::Running));
        assert!(view.accepts(SessionStatus::Idle));
        assert!(!view.accepts(SessionStatus::Finished));
        assert!(View::All.accepts(SessionStatus::Finished));
    }

    #[test]
    fn context_is_collapsed_but_prompt_and_task_are_visible() {
        let ctx = egui::Context::default();
        let out = ctx.run(Default::default(), |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                for (kind, text) in [
                    (EventKind::System, "System\ninternal rules"),
                    (EventKind::User, "# AGENTS.md instructions\n<INSTRUCTIONS>hidden</INSTRUCTIONS>"),
                    (EventKind::User, "# Files mentioned by the user:\nfile.txt\n## My request:\n**Hello**"),
                    (EventKind::User, "<task-notification><status>completed</status><summary>Done</summary></task-notification>"),
                ] {
                    render_event(ui, &SessionEvent { kind, text: text.into(), time: None, tool_name: None });
                }
            });
        });
        let labels: Vec<_> = out.shapes.iter().filter_map(|shape| match &shape.shape {
            egui::Shape::Text(text) => Some(text.galley.text()), _ => None,
        }).collect();
        assert!(labels.contains(&"Hello") && labels.contains(&"Done"));
        assert!(!labels.iter().any(|s| ["internal rules", "hidden", "file.txt", "<summary>"].iter().any(|hidden| s.contains(hidden))));
    }

    #[test]
    fn project_rows_keep_metrics_clear_of_long_paths() {
        let ctx = egui::Context::default();
        for width in [520., 1280.] {
            let input = egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(width, 200.))),
                ..Default::default()
            };
            let path = format!(r"D:\{}\Example", "workspace".repeat(30));
            let output = ctx.run(input, |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| {
                    project_row(ui, &path, 42, 3, 1_500_000);
                });
            });
            let texts: Vec<_> = output.shapes.iter().filter_map(|s| match &s.shape {
                egui::Shape::Text(t) => Some(t),
                _ => None,
            }).collect();
            assert!(texts.iter().any(|t| t.galley.text() == "Example"));
            assert!(texts.iter().any(|t| t.galley.text() == "42"));
            for (i, text) in texts.iter().enumerate() {
                let rect = text.visual_bounding_rect();
                assert!(rect.right() <= width);
                assert!(texts[..i].iter().all(|other| !rect.intersects(other.visual_bounding_rect())));
            }
        }
    }

    #[test]
    fn activity_and_provider_colors_are_distinct_in_both_themes() {
        let ctx = egui::Context::default();
        for dark in [false, true] {
            ctx.set_visuals(if dark { egui::Visuals::dark() } else { egui::Visuals::light() });
            let output = ctx.run(Default::default(), |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| {
                    let colors = ALL_PROVIDERS.map(|pid| cockpit::provider_color(ui, pid));
                    assert_eq!(colors.into_iter().collect::<HashSet<_>>().len(), 3);
                    for kind in [EventKind::User, EventKind::Assistant, EventKind::Thinking,
                        EventKind::ToolCall, EventKind::ToolResult, EventKind::System] {
                        render_event(ui, &SessionEvent { time: None, kind, text: "test".into(), tool_name: None });
                    }
                });
            });
            let colors: HashSet<_> = output.shapes.iter().filter_map(|s| match &s.shape {
                egui::Shape::Text(t) if t.galley.text() != "test" && t.galley.text() != crate::i18n::t("ui.copy") =>
                    Some(t.galley.job.sections[0].format.color),
                _ => None,
            }).collect();
            assert_eq!(colors.len(), 6);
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
        let mut records = sessions::codex::scan_sessions(&mut Default::default(), &temp.0, false, Utc::now());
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
