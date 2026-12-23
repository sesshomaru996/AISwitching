use super::*;
use settings::Theme;

#[derive(Default, Clone, Copy, PartialEq, Eq)]
pub(super) enum SettingsZone {
    #[default]
    General,
    Accounts,
    Quota,
    Notifications,
    Mcp,
    Skills,
    Data,
}

#[derive(Default)]
pub(super) struct Desk {
    pub schedule: quota_page::Schedule,
    expanded: bool,
    first_seen: HashMap<String, Instant>,
    pub auto: Option<Uuid>,
    imports: HashMap<ProviderId, (Instant, discovery::Import)>,
    pub new_accounts: Vec<Uuid>,
    pub(super) review: Option<Vec<(ProviderId, String, String, bool)>>,

    pub(super) back: Vec<ActivePage>,
    pub detail: Option<Uuid>,
    pub archived: bool,
    pub group: String,
    pub routing: bool,
    pub root_draft: String,
    pub cursor: usize,
    pub settings_zone: SettingsZone,
    pub skills: skills::Page,
    pub mcp: mcp::Page,
    pub(super) palette: bool,
    pub(super) query: String,
    theme: Option<(Theme, bool)>,
    pub(super) prompt: Option<(ProviderId, Uuid, Uuid)>,
    pub project: HashMap<String, Uuid>,
}

impl Desk {
    pub(super) fn busy(&self) -> bool {
        self.review.is_some() || self.prompt.is_some() || self.palette || self.mcp.confirming() || self.skills.confirming()
    }
}

pub fn alias(id: Uuid) -> String {
    format!("#{}", &id.to_string()[..6])
}
pub fn name(p: &Profile, private: bool) -> String {
    if private {
        alias(p.id)
    } else {
        i18n::profile_label(p.display_name())
    }
}

pub(super) fn positive(ui: &egui::Ui) -> Color32 {
    ui_theme::palette(ui).tone(ui_theme::Tone::Success).2
}

pub(super) fn plan_label<'a>(
    profile: &'a Profile,
    entry: Option<&'a quota::cache::Entry>,
) -> &'a str {
    if matches!(profile.info.auth_kind.as_str(), "endpoint" | "apikey") {
        return "API";
    }
    entry
        .and_then(|e| match &e.report.state {
            QuotaState::Ok { plan, .. } => plan.as_deref(),
            _ => None,
        })
        .filter(|p| !p.trim().is_empty())
        .or(profile.plan.as_deref().filter(|p| !p.trim().is_empty()))
        .unwrap_or_else(|| t("ep.no_tier"))
}

impl App {
    pub(super) fn go(&mut self, page: ActivePage) {
        if self.page != page {
            if self.desk.back.len() >= 32 {
                self.desk.back.remove(0);
            }
            self.desk.back.push(self.page);
            self.desk.schedule.overlay = false;
            self.page = page;
        }
    }
    pub(super) fn open_profile(&mut self, pid: ProviderId, id: Uuid) {
        self.go(ActivePage::Quota);
        let c = self.core.lock().unwrap();
        self.desk.detail = c
            .vault
            .profiles()
            .iter()
            .find(|p| p.id == id && p.provider == pid)
            .map(|p| p.id)
            .or_else(|| c.displayed_active_id(pid));
        self.desk.schedule.overlay = self.desk.detail.is_some();
        self.filter = ProfileFilter::default();
        self.desk.group.clear();
        self.desk.archived = self
            .desk
            .detail
            .is_some_and(|id| c.settings.archived.contains(&id));
    }
    pub(super) fn edit_preferences(&self, edit: impl FnOnce(&mut AppSettings)) {
        {
            let mut c = self.core.lock().unwrap();
            let mut next = c.settings.clone();
            edit(&mut next);
            if settings::save_settings(&c.vault_root, &next).is_err() {
                c.set_notice(NoticeKind::Error, t("desk.save_error"));
                return;
            }
            c.settings = next;
        }
        self.sync_tray();
    }
    pub(super) fn desktop_tick(&mut self, ctx: &egui::Context) {
        let (theme, compact, privacy) = {
            let c = self.core.lock().unwrap();
            (c.settings.theme, c.settings.compact, c.settings.privacy)
        };
        if self.desk.theme != Some((theme, compact)) {
            self.desk.theme = Some((theme, compact));
            ctx.set_theme(match theme {
                Theme::Dark => egui::ThemePreference::Dark,
                Theme::Light => egui::ThemePreference::Light,
                Theme::System => egui::ThemePreference::System,
            });
            ui_theme::apply_style(ctx, compact);
        }
        if privacy && !self.stats.privacy {
            self.show_log_panel = false;
            self.filter = Default::default();
            self.desk.group.clear();
            self.desk.query.clear();
        }
        self.stats.privacy = privacy;
        if privacy {
            self.desk.review = None;
        }
        if self.modal.is_none() && !self.desk.mcp.confirming() && !self.desk.skills.confirming()
            && ctx.input_mut(|i| i.consume_key(egui::Modifiers::CTRL, egui::Key::K))
        {
            self.desk.schedule.overlay = false;
            self.desk.palette = !self.desk.palette;
            self.desk.query.clear();
        }
    }
    pub(super) fn import_one(&mut self, pid: ProviderId, anyway: bool, ctx: &egui::Context) {
        let (outcome, profile) = {
            let mut c = self.core.lock().unwrap();
            let outcome = c.import_current(pid, anyway);
            let profile = outcome
                .id()
                .and_then(|id| c.vault.profiles().iter().find(|p| p.id == id))
                .cloned();
            (outcome, profile)
        };
        self.desk.imports.insert(pid, (Instant::now(), outcome));
        if let Some(profile) = profile {
            self.sync_tray();
            self.start_quota_check(&profile, ctx);
        }
    }

    fn suggestion(&self, pid: ProviderId) -> Option<(Uuid, String)> {
        Self::suggestion_for(&self.core.lock().unwrap(), pid)
    }
    fn suggestion_for(c: &AppCore, pid: ProviderId) -> Option<(Uuid, String)> {
        let suggestion = quota_worker::recommendation(c, pid)?;
        let profile = c.vault.profiles().iter().find(|p| p.id == suggestion.to)?;
        let text = tr!(
            "desk.suggestion",
            low = format!("{:.0}", suggestion.remaining),
            high = format!("{:.0}", suggestion.minimum),
            target = name(profile, c.settings.privacy)
        );
        Some((suggestion.to, text))
    }
}
impl AppCore {
    pub(super) fn local_status(&self, pid: ProviderId) -> &'static str {
        if self.displayed_active_id(pid).is_some() {
            t("desk.in_use")
        } else if self.statuses.get(&pid).is_some_and(|s| s.warning.is_some()) {
            t("desk.unverified")
        } else if self.statuses.get(&pid).is_some_and(|s| s.logged_in) {
            t("desk.external")
        } else {
            t("ui.signed_out")
        }
    }
}
impl App {
    pub(super) fn desktop_actions(&mut self, ctx: &egui::Context) {
        for id in std::mem::take(&mut self.desk.new_accounts) {
            let p = {
                let c = self.core.lock().unwrap();
                c.vault
                    .profiles()
                    .iter()
                    .find(|p| {
                        p.id == id
                            && p.info.auth_kind == "oauth"
                            && !c.settings.archived.contains(&id)
                    })
                    .cloned()
            };
            if let Some(p) = p {
                self.start_quota_check(&p, ctx);
            }
        }
        if let Some(paths) = self.stats.open_sessions.take() {
            self.open_session_paths(paths);
        }
        if let Some(id) = self.stats.open_account.take() {
            let pid = self
                .core
                .lock()
                .unwrap()
                .vault
                .profiles()
                .iter()
                .find(|p| p.id == id)
                .map(|p| p.provider);
            if let Some(pid) = pid {
                self.open_profile(pid, id);
            }
        }
        if self.modal.is_some() || self.pre_switch_rx.is_some() {
            return;
        }
        if let Some(rows) = &mut self.desk.review {
            let mut selected = false;
            let mut cancelled = false;
            let enabled = rows.iter().any(|r| r.3);
            let response = ui_theme::dialog(
                ctx,
                "review".into(),
                t("desk.check"),
                |ui| {
                    for (pid, label, _, checked) in rows.iter_mut() {
                        crate::ui_theme::check(
                            ui,
                            checked,
                            format!("{} · {label}", pid.display_name()),
                        );
                    }
                    if rows.is_empty() {
                        ui.weak(t("desk.missing"));
                    }
                },
                |ui| {
                    selected =
                        ui_theme::enabled_primary(ui, enabled, t("desk.selected_local")).clicked();
                    cancelled = crate::ui_theme::button(ui, t("ui.cancel")).clicked();
                },
            );
            if selected && !response.cancelled {
                for (pid, _, sig, checked) in self.desk.review.take().unwrap() {
                    if !checked {
                        continue;
                    }
                    let current = {
                        let mut c = self.core.lock().unwrap();
                        c.refresh_provider_status(pid);
                        let same = c.discovery.fingerprints.get(&pid) == Some(&sig)
                            && c.displayed_active_id(pid).is_none();
                        if !same {
                            c.set_notice(NoticeKind::Warning, t("fsutil.changed"));
                        }
                        same
                    };
                    if current {
                        self.action_begin_save_current(pid);
                        if self.modal.is_some() {
                            break;
                        }
                    }
                }
            } else if cancelled || response.cancelled {
                self.desk.review = None;
            }
            return;
        }
        if self.desk.palette {
            enum Action {
                Page(ActivePage),
                Zone(SettingsZone),
                Switch(ProviderId, Uuid),
                Session(ProviderId, String),
                Refresh,
                Activity,
                Backup,
                Privacy,
                Provider(ProviderId),
            }
            let mut actions: Vec<_> = PAGES
                .iter()
                .map(|&(page, _, key)| (t(key).to_owned(), Action::Page(page)))
                .collect();
            actions.extend([
                (t("settings.zone.mcp").into(), Action::Zone(SettingsZone::Mcp)),
                (t("settings.zone.skills").into(), Action::Zone(SettingsZone::Skills)),
                (t("seven.check_all").into(), Action::Refresh),
                (t("main.backup").into(), Action::Backup),
                (t("desk.privacy").into(), Action::Privacy),
            ]);
            if !self.stats.privacy {
                actions.push((t("desk.activity").into(), Action::Activity));
            }
            {
                let c = self.core.lock().unwrap();
                for pid in ALL_PROVIDERS {
                    actions.push((pid.display_name().into(), Action::Provider(pid)));
                }
                for p in c
                    .vault
                    .profiles()
                    .iter()
                    .filter(|p| !c.settings.archived.contains(&p.id))
                {
                    actions.push((
                        format!(
                            "{} · {} · {}",
                            t("ui.switch"),
                            p.provider.display_name(),
                            name(p, c.settings.privacy)
                        ),
                        Action::Switch(p.provider, p.id),
                    ));
                }
            }
            let mut chosen = None;
            let response = ui_theme::dialog(
                ctx,
                "palette".into(),
                t("desk.search_action"),
                |ui| {
                    let field = ui_theme::search_input(ui, &mut self.desk.query, t("desk.search"));
                    field.request_focus();
                    let q = self.desk.query.trim().to_lowercase();
                    if !self.stats.privacy {
                        actions.extend(
                            self.sessions_state
                                .lock()
                                .unwrap()
                                .sessions
                                .iter()
                                .filter(|s| s.title.to_lowercase().contains(&q))
                                .take(10)
                                .map(|s| {
                                    (
                                        format!("{} · {}", s.tool.display_name(), s.title),
                                        Action::Session(s.tool, s.key().1),
                                    )
                                }),
                        );
                    }
                    let group = |a: &Action| match a {
                        Action::Switch(..) => 2,
                        Action::Session(..) => 3,
                        Action::Page(_) => 0,
                        _ => 1,
                    };
                    actions.retain(|(label, _)| label.to_lowercase().contains(&q));
                    actions.sort_by_key(|(_, a)| group(a));
                    let cursor = &mut self.desk.cursor;
                    let (up, down, enter) = ui.input(|i| {
                        (
                            i.key_pressed(egui::Key::ArrowUp),
                            i.key_pressed(egui::Key::ArrowDown),
                            i.key_pressed(egui::Key::Enter),
                        )
                    });
                    if field.changed() {
                        *cursor = 0;
                    }
                    let len = actions.len().max(1);
                    *cursor = (*cursor + len + usize::from(down) - usize::from(up)) % len;
                    egui::ScrollArea::vertical()
                        .max_height((ctx.screen_rect().height() - 224.).clamp(100., 540.))
                        .show(ui, |ui| {
                            let mut previous = None;
                            for (i, (label, a)) in actions.into_iter().enumerate() {
                                let g = group(&a);
                                if previous != Some(g) {
                                    ui_theme::section_label(
                                        ui,
                                        t([
                                            "palette.pages",
                                            "palette.actions",
                                            "settings.zone.accounts",
                                            "stats.sessions",
                                        ][g]),
                                    );
                                    previous = Some(g);
                                }
                                let row = ui.selectable_label(i == *cursor, label);
                                if i == *cursor && (up || down || field.changed()) {
                                    row.scroll_to_me(None);
                                }
                                if row.clicked() || (i == *cursor && enter) {
                                    chosen = Some(a);
                                }
                            }
                        });
                },
                |_| {},
            );
            if response.cancelled || chosen.is_some() {
                self.desk.palette = false;
                self.desk.cursor = 0;
            }
            match chosen {
                Some(Action::Refresh) => {
                    let _ = self.cmd_tx.send(ControllerCmd::CheckQuotaNow);
                }
                Some(Action::Activity) => self.show_log_panel = true,
                Some(Action::Backup) => self.open_backup_folder(),
                Some(Action::Privacy) => self.edit_preferences(|s| s.privacy = !s.privacy),
                Some(Action::Provider(pid)) => {
                    let id = self.core.lock().unwrap().displayed_active_id(pid);
                    if let Some(id) = id {
                        self.open_profile(pid, id);
                    } else {
                        self.go(ActivePage::Quota);
                    }
                }
                Some(Action::Zone(zone)) => {
                    self.go(ActivePage::Settings);
                    self.desk.settings_zone = zone;
                    self.desk.routing = false;
                }
                Some(Action::Page(page)) => self.go(page),
                Some(Action::Switch(pid, id)) => self.action_request_switch(pid, id, ctx),
                Some(Action::Session(pid, id)) => self.open_session((pid, id)),
                None => {}
            }
            return;
        }
        if self.desk.prompt.is_none() {
            let action = quota_worker::take_action(&mut self.core.lock().unwrap());
            if let Some((pid, s, automatic)) = action {
                if automatic {
                    self.desk.auto = Some(s.from);
                    self.action_request_switch(pid, s.to, ctx);
                    if self.pre_switch_rx.is_none() {
                        self.desk.auto = None;
                    }
                    return;
                }
                self.desk.prompt = Some((pid, s.from, s.to));
            }
        }
        if let Some((pid, from, to)) = self.desk.prompt {
            let Some((target, text)) = self.suggestion(pid).filter(|(target, _)| *target == to)
            else {
                self.desk.prompt = None;
                return;
            };
            let mut switch = false;
            let mut ignore = false;
            let response = ui_theme::dialog(
                ctx,
                "confirm_quota".into(),
                pid.display_name(),
                |ui| {
                    ui_theme::key_value(ui, t("seven.routing"), &text);
                },
                |ui| {
                    switch = ui.add(ui_theme::primary_button(t("ui.switch"))).clicked();
                    ignore = crate::ui_theme::button(ui, t("desk.ignore")).clicked();
                },
            );
            if !response.cancelled && switch {
                self.action_request_switch(pid, target, ctx);
            } else if !response.cancelled && ignore {
                self.core
                    .lock()
                    .unwrap()
                    .record_decision(pid, Some(to), "route.dismissed");
                self.desk.prompt = None;
            }
            if response.cancelled
                || self.pre_switch_rx.is_some()
                || !quota_worker::recommendation(&self.core.lock().unwrap(), pid)
                    .is_some_and(|s| s.from == from && s.to == to)
            {
                self.desk.prompt = None;
            }
        }
    }

    pub(super) fn account_history(
        &mut self,
        ui: &mut egui::Ui,
        p: &Profile,
        entry: Option<&quota::cache::Entry>,
        settings: &AppSettings,
    ) {
        let id = p.id;
        if !settings.privacy {
            for v in [
                &p.info.email,
                &p.info.display_name,
                &p.info.organization,
                &p.info.account_id,
            ]
            .into_iter()
            .flatten()
            {
                ui_theme::key_value(ui, t("seven.identity"), v);
            }
        }
        ui_theme::key_value(ui, t("desk.created"), &p.created_at.with_timezone(&Local).format("%d/%m/%Y").to_string());
        let kind = match p.info.auth_kind.as_str() {
            "oauth" => t("seven.oauth"),
            "endpoint" | "apikey" => t("ui.api_key"),
            _ => t("desk.unverified"),
        };
        ui_theme::key_value(ui, t("seven.auth"), kind);
        if let Some(origin) = p.info.origin.as_deref() {
            let source = match origin {
                "local" => t("desk.local"),
                "login" => t("desk.login"),
                "endpoint" => t("ui.add_endpoint"),
                "backup" => t("ui.import_action"),
                _ => t("desk.unverified"),
            };
            ui_theme::key_value(ui, t("desk.source"), source);
        }
        let links = self
            .sessions_state
            .lock()
            .unwrap()
            .sessions
            .iter()
            .filter(|s| s.profile_id == Some(id))
            .count();
        ui_theme::key_value(ui, t("desk.sessions"), &crate::numbers::integer(links));
        if let Some(dt) = discovery::expiry(&p.info) {
            ui_theme::key_value(ui, t("desk.expiry"), &format!(
                "{} · {}",
                format_local_dt(dt),
                if dt <= Utc::now() {
                    t("desk.expired").into()
                } else {
                    quota::history::countdown(dt)
                }
            ));
        }
        if let Some(n) = self.stats.profile_tokens(id) {
            ui_theme::key_value(ui, t("desk.usage"), &format!(
                "{} / {} / {}",
                crate::numbers::integer(n[0]),
                crate::numbers::integer(n[1]),
                crate::numbers::integer(n[2])
            ));
        }
        let history: Vec<_> = self
            .core
            .lock()
            .unwrap()
            .vault
            .switch_history()
            .iter()
            .rev()
            .filter(|h| h.profile_id == id)
            .take(5)
            .map(|h| format_local_dt(h.from))
            .collect();
        if !history.is_empty() {
            ui_theme::key_value(ui, t("desk.switches"), &history.join(" · "));
        }
        if let Some(e) = entry {
            quota::history::show(ui, e);
        }
    }
}

use ui_theme::{Icon, RailItem, Tone};
const PAGES: [(ActivePage, Icon, &str); 5] = [
    (ActivePage::Quota, Icon::Quota, "seven.quota"),
    (ActivePage::Sessions, Icon::Sessions, "seven.sessions"),
    (ActivePage::Stats, Icon::Stats, "main.stats"),
    (ActivePage::Remote, Icon::Remote, "remote.title"),
    (ActivePage::Settings, Icon::Settings, "ui.settings"),
];

impl App {
    pub(super) fn shell(&mut self, root: &mut egui::Ui) {
        let ctx = root.ctx().clone();
        let count = self
            .sessions_state
            .lock()
            .unwrap()
            .sessions
            .iter()
            .filter(|s| s.activity.attention() && s.status != SessionStatus::Finished)
            .count();
        let items = PAGES.map(|(page, icon, key)| RailItem {
            icon,
            label: t(key),
            badge: (page == ActivePage::Sessions && count > 0).then_some(count as u32),
        });
        let mut index = PAGES.iter().position(|p| p.0 == self.page).unwrap();
        ui_theme::rail(root, &items, &mut index);
        self.go(PAGES[index].0);
        if self.page == ActivePage::Quota {
            self.quota_page(root);
            return;
        }
        egui::CentralPanel::default()
            .frame(egui::Frame::NONE.inner_margin(ui_theme::LG as i8))
            .show_inside(root, |ui| {
                if self.page == ActivePage::Sessions {
                    self.notices(ui);
                    self.render_sessions_panel(ui, &ctx);
                    return;
                }
                if self.page == ActivePage::Settings {
                    self.render_settings_panel(ui);
                    return;
                }
                let title = if self.page == ActivePage::Stats {
                    self.stats.title()
                } else {
                    t(PAGES[index].2).into()
                };
                if self.shell_header(ui, &title) {
                    return;
                }
                match self.page {
                    ActivePage::Sessions | ActivePage::Quota => unreachable!(),
                    ActivePage::Stats => self.stats.show(ui, &self.core),
                    ActivePage::Remote => {
                        egui::ScrollArea::vertical()
                            .id_salt("remote")
                            .auto_shrink([false, false])
                            .show(ui, |ui| self.render_remote(ui));
                    }
                    ActivePage::Settings => unreachable!(),
                }
            });
    }
    pub(super) fn shell_header(&mut self, ui: &mut egui::Ui, title: &str) -> bool {
        let narrow = ui.available_width() < 800.;
        let mut back = self.modal.is_none()
            && !self.desk.busy()
            && ui.input_mut(|i| i.consume_key(egui::Modifiers::ALT, egui::Key::ArrowLeft));
        ui_theme::page_header(ui, title, |ui| {
            if self.page == ActivePage::Stats && self.stats.inline_toolbar(ui) {
                let width = 558. + self.stats.history_width();
                ui.allocate_ui_with_layout(
                    egui::vec2(width, 44.),
                    egui::Layout::left_to_right(egui::Align::Center),
                    |ui| self.stats.toolbar(ui, &self.core),
                );
            }
            if self.page == ActivePage::Quota {
                self.quota_actions(ui);
            }
            let search = if narrow {
                ui_theme::icon_button(ui, Icon::Search, t("seven.search"))
            } else {
                ui_theme::button(ui, &format!("{}  Ctrl+K", t("seven.search")))
            };
            if search.clicked() {
                self.desk.palette = true;
                self.desk.query.clear();
            }
            if !self.desk.back.is_empty()
                && ui_theme::icon_button(ui, Icon::Back, t("desk.back")).clicked()
            {
                back = true;
            }
        });
        if back && let Some(page) = self.desk.back.pop() {
            self.page = page;
            ui.ctx().request_repaint();
            return true;
        }
        self.notices(ui);
        false
    }

    pub(super) fn import_menu(&mut self, ui: &mut egui::Ui) {
        ui.menu_button(ui_theme::semibold(t("import.pc")), |ui| {
            if ui_theme::button(ui, t("import.pc")).clicked() {
                self.desk.imports.clear();
                for pid in ALL_PROVIDERS {
                    self.import_one(pid, false, ui.ctx());
                }
                ui.close_menu();
            }
            if !self.stats.privacy && ui_theme::button(ui, t("desk.check")).clicked() {
                let mut c = self.core.lock().unwrap();
                c.refresh_all_statuses();
                ui.close_menu();
                self.desk.review = Some(
                    ALL_PROVIDERS
                        .into_iter()
                        .filter(|&pid| c.displayed_active_id(pid).is_none())
                        .filter_map(|pid| {
                            let status = c.statuses.get(&pid)?;
                            if status.warning.is_some() {
                                return None;
                            }
                            Some((
                                pid,
                                status.label.clone().unwrap_or_default(),
                                c.discovery.fingerprints.get(&pid)?.clone(),
                                true,
                            ))
                        })
                        .collect(),
                );
                drop(c);
                self.sync_tray();
            }
        });
    }
}

enum Banner {
    Core(Notice),
    Import(ProviderId, discovery::Import),
    Switch(ProviderId),
    Migration,
    Auto,
    Login(ProviderId, String),
    Suggest(ProviderId, Uuid, String),
    Storage(String),
}
impl App {
    fn notices(&mut self, ui: &mut egui::Ui) {
        let mut list = Vec::new();
        let mut live = HashSet::new();
        let mut dynamic = |key: String, item| {
            let seen = *self
                .desk
                .first_seen
                .entry(key.clone())
                .or_insert_with(Instant::now);
            live.insert(key);
            (seen, item)
        };
        {
            let mut c = self.core.lock().unwrap();
            c.switches
                .retain(|_, n| n.started.elapsed() < switching::UNDO_WINDOW);
            for (&pid, n) in &c.switches {
                list.push((n.started, Banner::Switch(pid)));
            }
            for (at, n) in &c.notices {
                if !i18n::matches("main.ready", &n.text) {
                    list.push((*at, Banner::Core(n.clone())));
                }
            }
            if c.settings.show_switch_migration {
                list.push(dynamic("migration".into(), Banner::Migration));
            }
            if !c.settings.auto_suggestion_dismissed
                && c.settings.detection != settings::Detection::Auto
            {
                list.push(dynamic("auto".into(), Banner::Auto));
            }
            if let Some(mode @ ("keyring" | "auto")) = c.codex_mode.as_deref() {
                list.push(dynamic(mode.into(), Banner::Storage(mode.into())));
            }
            for pid in ALL_PROVIDERS {
                if !c.settings.privacy && c.pending_local(pid) {
                    let label = c
                        .statuses
                        .get(&pid)
                        .and_then(|s| s.label.clone())
                        .unwrap_or_else(|| t("ui.unknown_identity").into());
                    list.push(dynamic(
                        format!("{}:{label}", pid.slug()),
                        Banner::Login(pid, label),
                    ));
                }
                if let Some((to, text)) = Self::suggestion_for(&c, pid) {
                    list.push(dynamic(to.to_string(), Banner::Suggest(pid, to, text)));
                }
            }
        }
        self.desk.first_seen.retain(|key, _| live.contains(key));
        for (&pid, &(at, outcome)) in &self.desk.imports {
            list.push((at, Banner::Import(pid, outcome)));
        }
        if list.len() <= 3 {
            self.desk.expanded = false;
        }
        if list.is_empty() {
            return;
        }
        list.sort_by_key(|n| std::cmp::Reverse(n.0));
        let count = list.len();
        let limit = if self.desk.expanded { count } else { 3 };
        egui::ScrollArea::vertical()
            .id_salt("notice_area")
            .max_height((ui.available_height() * 0.42).min(200.))
            .show(ui, |ui| {
                for (at, item) in list.into_iter().take(limit) {
                    ui.push_id(at, |ui| match item {
                        Banner::Core(n) => {
                            let tone = match n.kind {
                                NoticeKind::Info => Tone::Info,
                                NoticeKind::Success => Tone::Success,
                                NoticeKind::Error => Tone::Danger,
                                NoticeKind::Warning => Tone::Warning,
                            };
                            if ui_theme::notice(
                                ui,
                                tone,
                                if self.stats.privacy {
                                    t("desk.privacy")
                                } else {
                                    &n.text
                                },
                                None,
                            )
                            .1
                            {
                                self.core.lock().unwrap().notices.retain(|v| v.0 != at);
                            }
                        }
                        Banner::Switch(pid) => self.switch_notice(ui, pid),
                        Banner::Import(pid, outcome) => {
                            use discovery::Import::*;
                            let label = t(match outcome {
                                Added(_) => "import.added",
                                Updated(_) => "import.updated",
                                Unchanged(_) => "import.unchanged",
                                NotSignedIn => "import.absent",
                                NotRecognised(key) | Failed(key) => key,
                                Skipped => "import.skipped",
                            });
                            let archived = outcome.id().is_some_and(|id| {
                                self.core.lock().unwrap().settings.archived.contains(&id)
                            });
                            let text = format!(
                                "{} · {label} {}",
                                pid.display_name(),
                                if archived { t("import.archived") } else { "" }
                            );
                            let (retry, close) = ui_theme::notice(
                                ui,
                                Tone::Info,
                                &text,
                                (outcome == Skipped).then_some(t("import.anyway")),
                            );
                            if retry {
                                self.import_one(pid, true, ui.ctx());
                            }
                            if close {
                                self.desk.imports.remove(&pid);
                            }
                        }
                        Banner::Auto => {
                            let (enable, close) = ui_theme::notice(
                                ui,
                                Tone::Info,
                                t("import.suggest"),
                                Some(t("desk.auto")),
                            );
                            if enable || close {
                                self.edit_preferences(|s| {
                                    s.auto_suggestion_dismissed = true;
                                    if enable {
                                        s.detection = settings::Detection::Auto;
                                    }
                                });
                            }
                        }
                        Banner::Migration => {
                            if ui_theme::notice(ui, Tone::Info, t("switch.migration"), None).1 {
                                self.core.lock().unwrap().settings.show_switch_migration = false;
                            }
                        }
                        Banner::Storage(mode) => {
                            if ui_theme::notice_actions(
                                ui,
                                Tone::Warning,
                                &tr!("ui.storage_warning", mode = mode),
                                Some(t("ui.use_file")),
                                None,
                            )
                            .0
                            {
                                self.action_switch_codex_to_file_mode();
                            }
                        }
                        Banner::Login(pid, label) => {
                            let (save, ignore) = ui_theme::notice_actions(
                                ui,
                                Tone::Info,
                                &format!(
                                    "{} · {}: {label}",
                                    pid.display_name(),
                                    t("desk.external")
                                ),
                                Some(t("ui.save_current")),
                                Some(t("desk.ignore")),
                            );
                            if save {
                                self.action_begin_save_current(pid);
                            }
                            if ignore {
                                self.core.lock().unwrap().ignore_current(pid);
                            }
                        }
                        Banner::Suggest(pid, id, text) => {
                            if ui_theme::notice_actions(
                                ui,
                                Tone::Warning,
                                &text,
                                Some(t("ui.switch")),
                                None,
                            )
                            .0
                            {
                                self.action_request_switch(pid, id, ui.ctx());
                            }
                        }
                    });
                }
            });
        if count > 3
            && ui_theme::quiet_button(
                ui,
                if self.desk.expanded {
                    t("seven.less")
                } else {
                    t("seven.notices")
                },
            )
            .clicked()
        {
            self.desk.expanded = !self.desk.expanded;
        }
    }
}
