use super::*;
use settings::{Detection, Theme};

#[derive(Default)]
pub(super) struct Desk {
    pub auto: Option<Uuid>,
    pub new_accounts: Vec<Uuid>,
    review: Option<Vec<(ProviderId, String, String, bool)>>,

    back: Vec<ActivePage>,
    pub detail: Option<Uuid>,
    pub archived: bool,
    pub group: String,
    palette: bool,
    query: String,
    theme: Option<(Theme, bool)>,
    prompt: Option<(ProviderId, Uuid, Uuid)>,
    pub project: HashMap<String, Uuid>,
}

impl Desk {
    pub(super) fn busy(&self) -> bool {
        self.review.is_some() || self.prompt.is_some() || self.palette
    }
}

pub fn alias(id: Uuid) -> String {
    format!("#{}", &id.to_string()[..6])
}
pub fn name(p: &Profile, private: bool) -> String {
    if private { alias(p.id) } else { p.display_name().to_owned() }
}

pub(super) fn positive(ui: &egui::Ui) -> Color32 {
    if ui.visuals().dark_mode { Color32::from_rgb(66, 215, 171) } else { Color32::from_rgb(0, 117, 88) }
}

pub(super) fn provider_color(ui: &egui::Ui, pid: ProviderId) -> Color32 {
    match pid {
        ProviderId::Codex => ui.visuals().hyperlink_color,
        ProviderId::Claude => ui.visuals().warn_fg_color,
        ProviderId::Agy => positive(ui),
    }
}

pub(super) fn plan_label<'a>(profile: &'a Profile, entry: Option<&'a quota::cache::Entry>) -> &'a str {
    if matches!(profile.info.auth_kind.as_str(), "endpoint" | "apikey") {
        return "API";
    }
    entry.and_then(|e| match &e.report.state {
        QuotaState::Ok { plan, .. } => plan.as_deref(),
        _ => None,
    }).filter(|p| !p.trim().is_empty())
        .or(profile.plan.as_deref().filter(|p| !p.trim().is_empty()))
        .unwrap_or_else(|| t("ep.no_tier"))
}

fn nav_button(ui: &mut egui::Ui, icon: char, label: &str, suffix: &str, selected: bool) -> bool {
    let font = egui::TextStyle::Button.resolve(ui.style());
    let title = if ui.fonts(|fonts| fonts.has_glyph(&font, icon)) {
        format!("{icon}   {label}")
    } else {
        label.to_owned()
    };
    let mut button = egui::Button::new(title)
        .min_size(egui::vec2(ui.available_width(), ui.spacing().interact_size.y + 6.))
        .corner_radius(7)
        .selected(selected)
        .truncate();
    if !suffix.is_empty() {
        button = button.shortcut_text(RichText::new(suffix).size(12.).color(ui.visuals().text_color()));
    }
    ui.add(button).clicked()
}

impl App {
    pub(super) fn go(&mut self, page: ActivePage) {
        if self.page != page {
            if self.desk.back.len() >= 32 {
                self.desk.back.remove(0);
            }
            self.desk.back.push(self.page);
            self.page = page;
        }
    }
    pub(super) fn open_profile(&mut self, pid: ProviderId, id: Uuid) {
        self.go(ActivePage::Provider(pid));
        self.desk.detail = Some(id);
        self.filter = ProfileFilter::default();
        self.desk.group.clear();
        self.desk.archived = self.core.lock().unwrap().settings.archived.contains(&id);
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
            ctx.all_styles_mut(|style| {
                style.spacing.item_spacing = if compact { egui::vec2(6., 4.) } else { egui::vec2(8., 7.) };
                style.spacing.interact_size.y = if compact { 24. } else { 30. };
                style.spacing.button_padding = if compact { egui::vec2(7., 2.) } else { egui::vec2(10., 4.) };
                style.text_styles.insert(egui::TextStyle::Heading, egui::FontId::proportional(21.));
                style.text_styles.insert(egui::TextStyle::Small, egui::FontId::proportional(12.));
                let v = &mut style.visuals;
                let rgb = Color32::from_rgb;
                let dark = v.dark_mode;
                v.panel_fill = if dark { rgb(15, 20, 32) } else { rgb(243, 246, 252) };
                v.faint_bg_color = if dark { rgb(25, 33, 50) } else { Color32::WHITE };
                v.window_fill = v.faint_bg_color;
                v.extreme_bg_color = if dark { rgb(11, 16, 27) } else { rgb(235, 240, 249) };
                v.selection.bg_fill = if dark { rgb(49, 63, 118) } else { rgb(216, 226, 255) };
                v.selection.stroke.color = if dark { rgb(201, 217, 255) } else { rgb(38, 62, 153) };
                v.hyperlink_color = if dark { rgb(126, 187, 255) } else { rgb(39, 81, 188) };
                v.warn_fg_color = if dark { rgb(255, 195, 100) } else { rgb(155, 82, 0) };
                v.error_fg_color = if dark { rgb(255, 141, 153) } else { rgb(180, 33, 57) };
                let border = Stroke::new(1_f32, if dark { rgb(45, 56, 78) } else { rgb(215, 223, 237) });
                v.window_stroke = border;
                v.widgets.noninteractive.bg_stroke = border;
                let ink = if dark { rgb(215, 225, 241) } else { rgb(35, 48, 73) };
                v.widgets.noninteractive.fg_stroke.color = ink;
                v.widgets.inactive.fg_stroke.color = ink;
                v.widgets.inactive.weak_bg_fill = if dark { rgb(36, 46, 67) } else { rgb(229, 235, 247) };
                v.widgets.hovered.weak_bg_fill = if dark { rgb(54, 70, 101) } else { rgb(211, 224, 249) };
                for w in [
                    &mut v.widgets.inactive,
                    &mut v.widgets.hovered,
                    &mut v.widgets.active,
                    &mut v.widgets.noninteractive,
                ] {
                    w.corner_radius = egui::CornerRadius::same(7);
                    w.expansion = 0.;
                }
            });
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
        if self.modal.is_none() && ctx.input_mut(|i| i.consume_key(egui::Modifiers::CTRL, egui::Key::K)) {
            self.desk.palette = !self.desk.palette;
            self.desk.query.clear();
        }
    }
    pub(super) fn sidebar(&mut self, ctx: &egui::Context) {
        egui::SidePanel::left("navigation")
            .exact_width(212.)
            .resizable(false)
            .frame(egui::Frame::NONE.fill(ctx.style().visuals.faint_bg_color).inner_margin(10))
            .show(ctx, |ui| {
                if ui.available_height() < 640. {
                    ui.spacing_mut().item_spacing.y = 4.;
                    ui.spacing_mut().interact_size.y = 24.;
                }
                egui::ScrollArea::vertical().show(ui, |ui| {
                    ui.add_space(4.);
                    ui.horizontal(|ui| {
                        ui.image((self.logo.id(), egui::vec2(30., 30.)));
                        ui.heading("AISwitching");
                    });
                    ui.add_space(8.);
                    if nav_button(ui, '\u{E721}', t("desk.search_action"), "Ctrl+K", self.desk.palette) {
                        self.desk.palette = true;
                        self.desk.query.clear();
                    }
                    if !self.desk.back.is_empty()
                        && nav_button(ui, '\u{E72B}', t("desk.back").trim_start_matches("← "), "", false)
                    {
                        self.page = self.desk.back.pop().unwrap();
                    }
                    ui.separator();
                    let nav = |ui: &mut egui::Ui, app: &mut App, page, icon, label: &str, suffix: &str| {
                        if nav_button(ui, icon, label, suffix, app.page == page) {
                            app.go(page);
                        }
                    };
                    nav(ui, self, ActivePage::Overview, '\u{E80F}', t("desk.overview"), "");
                    ui.small(t("desk.accounts"));
                    for pid in ALL_PROVIDERS {
                        let suffix = {
                            let c = self.core.lock().unwrap();
                            if c.pending_local(pid) {
                                t("desk.new").into()
                            } else if let Some(entry) =
                                c.displayed_active_id(pid).and_then(|id| c.quotas.get(pid, id))
                            {
                                entry
                                    .window()
                                    .map(|w| {
                                        format!(
                                            "{:.0}%{}",
                                            w.remaining_percent,
                                            if entry.error.is_some()
                                                || quota::cache::stale(&entry.report, Utc::now())
                                            {
                                                " *"
                                            } else {
                                                ""
                                            }
                                        )
                                    })
                                    .unwrap_or_default()
                            } else {
                                String::new()
                            }
                        };
                        let icon = match pid {
                            ProviderId::Codex => '\u{E943}',
                            ProviderId::Claude => '\u{E8A5}',
                            ProviderId::Agy => '\u{E735}',
                        };
                        nav(ui, self, ActivePage::Provider(pid), icon, pid.display_name(), &suffix);
                    }
                    ui.separator();
                    let n = {
                        let st = self.sessions_state.lock().unwrap();
                        format!("{}/{}", st.stats.running_sessions, st.stats.total_sessions)
                    };
                    nav(ui, self, ActivePage::Sessions, '\u{E8B7}', t("desk.sessions"), &n);
                    nav(ui, self, ActivePage::Stats, '\u{E9D2}', t("main.stats"), "");
                    nav(ui, self, ActivePage::Remote, '\u{E774}', t("remote.title"), "");
                    nav(ui, self, ActivePage::Settings, '\u{E713}', t("ui.settings"), "");
                    if !self.stats.privacy
                        && nav_button(ui, '\u{E9D9}', t("desk.activity"), "", self.show_log_panel)
                    {
                        self.show_log_panel = !self.show_log_panel;
                    }
                    ui.separator();
                    let mut private = self.stats.privacy;
                    if ui.checkbox(&mut private, t("desk.privacy")).changed() {
                        self.edit_preferences(|s| s.privacy = private);
                    }
                    if nav_button(ui, '\u{E72C}', t("main.refresh"), "", false) {
                        self.core.lock().unwrap().refresh_all_statuses();
                        self.sync_tray();
                        let _ = self.sessions_tx.send(SessionWorkerCmd::RefreshNow);
                    }
                    ui.small(t("desk.stale"));
                    let count = self.core.lock().unwrap().terminals.len();
                    if count > 0 {
                        ui.small(format!("{}: {count}", t("desk.active_terminals")));
                    }
                });
            });
    }
    pub(super) fn overview(&mut self, ui: &mut egui::Ui, ctx: &egui::Context) {
        egui::ScrollArea::vertical().id_salt("home").show(ui, |ui| self.overview_body(ui, ctx));
    }
    fn overview_body(&mut self, ui: &mut egui::Ui, ctx: &egui::Context) {
        ui.horizontal_wrapped(|ui| {
            ui.heading(t("desk.overview"));
            if !self.stats.privacy && ui.button(t("desk.check")).clicked() {
                let mut c = self.core.lock().unwrap();
                c.refresh_all_statuses();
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
            }
            if ui
                .add(
                    egui::Button::new(RichText::new(t("ui.check_now")).color(Color32::WHITE))
                        .fill(branding::PRIMARY),
                )
                .clicked()
            {
                let _ = self.cmd_tx.send(ControllerCmd::CheckQuotaNow);
            }
        });
        self.health_ui(ui);
        let sessions = self.sessions_state.lock().unwrap().sessions.clone();
        let mut running: Vec<_> = sessions
            .iter()
            .filter(|s| {
                s.status == SessionStatus::Running
                    || s.activity.attention() && s.status != SessionStatus::Finished
            })
            .collect();
        running.sort_by_key(|s| !s.activity.attention());
        let (total, low, issues, attention) = {
            let c = self.core.lock().unwrap();
            let profiles: Vec<_> =
                c.vault.profiles().iter().filter(|p| !c.settings.archived.contains(&p.id)).collect();
            let mut low = 0;
            let mut issues = 0;
            let mut attention = Vec::new();
            for p in &profiles {
                let expired = discovery::expiry(&p.info).is_some_and(|d| d <= Utc::now());
                if expired {
                    issues += 1;
                    attention.push((p.provider, p.id, name(p, c.settings.privacy), t("desk.expired")));
                } else if let Some(entry) = c.quotas.get(p.provider, p.id) {
                    if entry.error.is_some() || !matches!(entry.report.state, QuotaState::Ok { .. }) {
                        issues += 1;
                        attention.push((p.provider, p.id, name(p, c.settings.privacy), t("desk.attention")));
                    } else if !quota::cache::stale(&entry.report, Utc::now())
                        && matches!(&entry.report.state,QuotaState::Ok{limit_reached,windows,..} if *limit_reached || windows.iter().any(|w|!w.disabled && w.remaining_percent<c.settings.threshold(p.id)))
                    {
                        low += 1;
                        attention.push((p.provider, p.id, name(p, c.settings.privacy), t("desk.low")));
                    }
                }
            }
            (profiles.len(), low, issues, attention)
        };
        let tokens =
            self.stats.today_tokens().map(sessions::format_token_count).unwrap_or_else(|| "…".into());
        ui.columns(4, |cols| {
            let colors = [
                positive(&cols[0]),
                cols[0].visuals().hyperlink_color,
                cols[0].visuals().warn_fg_color,
                cols[0].visuals().error_fg_color,
            ];
            for ((col, accent), (label, value)) in cols.iter_mut().zip(colors).zip([
                (
                    t("desk.running"),
                    running.iter().filter(|s| s.status == SessionStatus::Running).count().to_string(),
                ),
                (t("desk.today"), tokens),
                (t("desk.low"), low.to_string()),
                (t("desk.attention"), issues.to_string()),
            ]) {
                egui::Frame::group(col.style())
                    .inner_margin(10)
                    .corner_radius(10)
                    .fill(col.visuals().faint_bg_color.blend(accent.gamma_multiply(0.08)))
                    .stroke(Stroke::new(1_f32, accent.gamma_multiply(0.42)))
                    .show(col, |ui| {
                        ui.set_min_width(ui.available_width());
                        ui.vertical_centered(|ui| {
                            ui.add(egui::Label::new(RichText::new(label).size(12.)).truncate())
                                .on_hover_text(label);
                            ui.label(RichText::new(value).size(23.).strong().color(accent));
                        });
                    });
            }
        });
        ui.add_space(6.);
        ui.strong(format!("{}  ·  {total}", t("desk.accounts")));
        for pid in ALL_PROVIDERS {
            ui.push_id(pid, |ui| {
                let accent = provider_color(ui, pid);
                egui::Frame::group(ui.style())
                    .corner_radius(10)
                    .inner_margin(12)
                    .fill(ui.visuals().faint_bg_color.blend(accent.gamma_multiply(0.08)))
                    .stroke(Stroke::new(1_f32, accent.gamma_multiply(0.45)))
                    .show(ui, |ui| {
                        ui.set_min_width(ui.available_width());
                        let (id, label, entry, endpoint, plan) = {
                            let c = self.core.lock().unwrap();
                            let id = c.displayed_active_id(pid);
                            let profile = id.and_then(|id| c.vault.profiles().iter().find(|p| p.id == id));
                            let label = profile.map(|p| name(p, c.settings.privacy))
                                .unwrap_or_else(|| c.local_status(pid).into());
                            let endpoint = profile.filter(|p| p.info.auth_kind == "endpoint");
                            let entry = id.filter(|_| endpoint.is_none()).and_then(|id| c.quotas.get(pid, id));
                            let plan = profile.map(|p| plan_label(p, entry).to_uppercase());
                            (id, label, entry.cloned(), endpoint.filter(|_| !c.settings.privacy).cloned(), plan)
                        };
                        ui.horizontal_wrapped(|ui| {
                            if ui
                                .add_sized(
                                    [104., ui.spacing().interact_size.y],
                                    egui::Button::new(RichText::new(pid.display_name()).color(accent).strong()),
                                )
                                .clicked()
                            {
                                if let Some(id) = id {
                                    self.open_profile(pid, id)
                                } else {
                                    self.go(ActivePage::Provider(pid))
                                }
                            }
                            ui.strong(label);
                            if let Some(plan) = plan {
                                ui.colored_label(accent, plan);
                            }
                            if let Some(e) = &entry {
                                ui.label(e.summary(pid));
                                ui.small(e.age(Utc::now()));
                                render_cached_error(ui, e, pid, true);
                            } else if id.is_none()
                                && !self.stats.privacy
                                && ui.button(t("ui.add_account")).clicked()
                            {
                                self.modal = Some(Modal::AddAccount { provider: pid });
                            }
                        });
                        if let Some(p) = endpoint {
                            self.endpoint_overview(ui, &p);
                        }
                        if let Some(w) = entry.as_ref().and_then(|e| e.window()).filter(|w| !w.disabled) {
                            let c = if w.remaining_percent < 20. {
                                ui.visuals().warn_fg_color
                            } else {
                                Color32::from_rgb(54, 168, 143)
                            };
                            ui.add(
                                egui::ProgressBar::new(w.remaining_percent / 100.).desired_height(5.).fill(c),
                            );
                        }
                        self.local_banner(ui, pid);
                        self.suggest(ui, pid, ctx);
                        if let Some(pool) = scheduler::pool(&self.core.lock().unwrap(), pid) {
                            pool.show(ui);
                        }
                    });
            });
        }
        if !attention.is_empty() {
            ui.horizontal_wrapped(|ui| {
                for (pid, id, label, reason) in attention {
                    if ui.link(format!("{} · {label} · {reason}", pid.display_name())).clicked() {
                        self.open_profile(pid, id);
                    }
                }
            });
        }
        if let Some(week) = self.stats.week().filter(|v| v.iter().any(|&n| n > 0)) {
            ui.separator();
            ui.strong(t("desk.trend"));
            let peak = *week.iter().max().unwrap() as f32;
            ui.columns(7, |cols| {
                for (i, col) in cols.iter_mut().enumerate() {
                    let day = Local::now().date_naive() - chrono::Duration::days(6 - i as i64);
                    let n = week[i];
                    col.vertical_centered(|ui| {
                        let h = 45. * n as f32 / peak;
                        ui.add_space(45. - h);
                        let response = ui.add_sized(
                            [ui.available_width(), h + 23.],
                            egui::Button::new(sessions::format_token_count(n))
                                .fill(ui.visuals().selection.bg_fill),
                        );
                        if response.on_hover_text(format!("{day} · {n}")).clicked() {
                            self.stats.filter_day(day);
                            self.go(ActivePage::Stats);
                        }
                        ui.small(day.format("%d/%m").to_string());
                    });
                }
            });
        }
        ui.separator();
        ui.strong(t("desk.live"));
        if running.is_empty() {
            ui.weak(t("desk.no_running"));
        }
        for s in running.iter().take(10) {
            let title = if self.stats.privacy { "•••" } else { &s.title };
            if ui
                .add(
                    egui::Button::new(format!(
                        "{}   ·   {}   ·   {title}",
                        s.tool.display_name(),
                        s.activity.label(s.status)
                    ))
                    .truncate(),
                )
                .clicked()
            {
                self.open_session(s.key());
            }
        }
        if ui.link(t("main.stats")).clicked() {
            self.go(ActivePage::Stats);
        }
    }
    pub(super) fn local_banner(&mut self, ui: &mut egui::Ui, pid: ProviderId) {
        let local = {
            let c = self.core.lock().unwrap();
            if !c.pending_local(pid) || c.settings.privacy {
                return;
            }
            c.statuses
                .get(&pid)
                .and_then(|s| s.label.clone())
                .unwrap_or_else(|| t("ui.unknown_identity").into())
        };
        ui.horizontal_wrapped(|ui| {
            ui.label(format!("{}: {local}", t("desk.external")));
            if ui.button(t("ui.save_current")).clicked() {
                self.action_begin_save_current(pid);
            }
            if ui.button(t("desk.ignore")).clicked() {
                let mut c = self.core.lock().unwrap();
                if let Some(sig) = c.discovery.fingerprints.get(&pid).cloned() {
                    c.discovery.ignored.insert(pid, sig);
                }
            }
        });
    }
    pub(super) fn suggest(&mut self, ui: &mut egui::Ui, pid: ProviderId, ctx: &egui::Context) {
        let (suggestion, target) = {
            let c = self.core.lock().unwrap();
            let Some(s) = quota_worker::recommendation(&c, pid) else { return };
            let Some(p) = c.vault.profiles().iter().find(|p| p.id == s.to) else { return };
            (s, name(p, c.settings.privacy))
        };
        ui.horizontal_wrapped(|ui| {
            ui.label(tr!(
                "desk.suggestion",
                low = format!("{:.0}", suggestion.remaining),
                high = format!("{:.0}", suggestion.minimum),
                target = target
            ));
            if ui.button(t("ui.switch")).clicked() {
                self.action_request_switch(pid, suggestion.to, ctx);
            }
        });
    }
    pub(super) fn desktop_settings(&mut self, ui: &mut egui::Ui, s: &mut AppSettings) {
        ui.horizontal_wrapped(|ui| {
            ui.strong(t("desk.theme"));
            for (mode, label) in [
                (Theme::System, t("desk.system")),
                (Theme::Light, t("desk.light")),
                (Theme::Dark, t("desk.dark")),
            ] {
                ui.selectable_value(&mut s.theme, mode, label);
            }
            ui.checkbox(&mut s.compact, t("desk.compact"));
            ui.checkbox(&mut s.privacy, t("desk.privacy"));
            ui.checkbox(&mut s.tray_alert_icon, t("desk.tray_alert"));
        });
        ui.separator();
        ui.horizontal_wrapped(|ui| {
            ui.strong(t("desk.local"));
            for (mode, label) in [
                (Detection::Off, t("desk.off")),
                (Detection::Ask, t("desk.ask")),
                (Detection::Auto, t("desk.auto")),
            ] {
                ui.selectable_value(&mut s.detection, mode, label);
            }
        });
        ui.small(t("desk.local_hint"));
        let profiles: Vec<_> = self
            .core
            .lock()
            .unwrap()
            .vault
            .profiles()
            .iter()
            .filter(|p| !s.archived.contains(&p.id))
            .cloned()
            .collect();
        ui.separator();
        scheduler::settings_ui(ui, s, &profiles);
        self.render_notification_options(ui, s);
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
                    .find(|p| p.id == id && p.info.auth_kind == "oauth" && !c.settings.archived.contains(&id))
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
            let pid =
                self.core.lock().unwrap().vault.profiles().iter().find(|p| p.id == id).map(|p| p.provider);
            if let Some(pid) = pid {
                self.open_profile(pid, id);
            }
        }
        if self.modal.is_some() || self.pre_switch_rx.is_some() {
            return;
        }
        if let Some(rows) = &mut self.desk.review {
            let mut selected = false;
            let response = egui::Modal::new("review".into()).show(ctx, |ui| {
                ui.set_width(400.);
                ui.heading(t("desk.check"));
                for (pid, label, _, checked) in rows.iter_mut() {
                    ui.checkbox(checked, format!("{} · {label}", pid.display_name()));
                }
                if rows.is_empty() {
                    ui.weak(t("desk.missing"));
                }
                selected = ui
                    .add_enabled(rows.iter().any(|r| r.3), egui::Button::new(t("desk.selected_local")))
                    .clicked();
                ui.button(t("ui.cancel")).clicked()
            });
            if selected {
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
            } else if response.inner || response.should_close() {
                self.desk.review = None;
            }
            return;
        }
        if self.desk.palette {
            enum Action {
                Page(ActivePage),
                Switch(ProviderId, Uuid),
                Session(ProviderId, String),
                Refresh,
            }
            let mut actions = vec![
                (t("desk.overview").to_owned(), Action::Page(ActivePage::Overview)),
                (t("desk.sessions").to_owned(), Action::Page(ActivePage::Sessions)),
                (t("main.stats").to_owned(), Action::Page(ActivePage::Stats)),
                (t("remote.title").to_owned(), Action::Page(ActivePage::Remote)),
                (t("ui.settings").to_owned(), Action::Page(ActivePage::Settings)),
                (t("ui.check_now").to_owned(), Action::Refresh),
            ];
            {
                let c = self.core.lock().unwrap();
                for p in c.vault.profiles().iter().filter(|p| !c.settings.archived.contains(&p.id)) {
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
            let response = egui::Modal::new("palette".into()).show(ctx, |ui| {
                ui.set_width(440.);
                let field = ui.add(
                    egui::TextEdit::singleline(&mut self.desk.query)
                        .desired_width(f32::INFINITY)
                        .hint_text(t("desk.search")),
                );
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
                egui::ScrollArea::vertical().max_height(330.).show(ui, |ui| {
                    for (i, (label, a)) in
                        actions.into_iter().filter(|(label, _)| label.to_lowercase().contains(&q)).enumerate()
                    {
                        if ui.selectable_label(i == 0, label).clicked()
                            || (i == 0 && ui.input(|i| i.key_pressed(egui::Key::Enter)))
                        {
                            chosen = Some(a);
                        }
                    }
                });
            });
            if response.should_close() || chosen.is_some() {
                self.desk.palette = false;
            }
            match chosen {
                Some(Action::Refresh) => {
                    let _ = self.cmd_tx.send(ControllerCmd::CheckQuotaNow);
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
            let response = egui::Modal::new("confirm_quota".into()).show(ctx, |ui| {
                ui.set_width(390.);
                ui.heading(pid.display_name());
                self.suggest(ui, pid, ctx);
                if ui.button(t("desk.ignore")).clicked() {
                    self.core.lock().unwrap().record_decision(pid, Some(to), "route.dismissed");
                    self.desk.prompt = None;
                }
            });
            if response.should_close()
                || self.pre_switch_rx.is_some()
                || !quota_worker::recommendation(&self.core.lock().unwrap(), pid)
                    .is_some_and(|s| s.from == from && s.to == to)
            {
                self.desk.prompt = None;
            }
        }
    }

    pub(super) fn details(
        &mut self,
        ui: &mut egui::Ui,
        p: &Profile,
        entry: Option<&quota::cache::Entry>,
        settings: &AppSettings,
    ) {
        let id = p.id;
        ui.separator();
        ui.horizontal_wrapped(|ui| {
            if ui.link(t("desk.sessions")).clicked() {
                self.open_sessions(Some(p.provider), Some(id), None);
            }
            if ui.link(t("main.stats")).clicked() {
                self.stats.filter_profile(id);
                self.go(ActivePage::Stats);
            }
            let fav = settings.favorites.contains(&id);
            if ui.button(if fav { t("desk.unpin") } else { t("desk.pin") }).clicked() {
                self.edit_preferences(|s| {
                    if fav {
                        s.favorites.remove(&id);
                    } else {
                        s.favorites.insert(id);
                    }
                });
            }
            let archived = settings.archived.contains(&id);
            let active = self.core.lock().unwrap().displayed_active_id(p.provider) == Some(id);
            if ui
                .add_enabled(
                    !active || archived,
                    egui::Button::new(if archived { t("desk.restore") } else { t("desk.archive") }),
                )
                .clicked()
            {
                self.edit_preferences(|s| {
                    if archived {
                        s.archived.remove(&id);
                    } else {
                        s.archived.insert(id);
                    }
                });
                self.desk.archived = !archived;
            }
        });
        if !settings.privacy {
            let mut group = settings.groups.get(&id).cloned().unwrap_or_default();
            ui.horizontal(|ui| {
                ui.label(t("desk.group"));
                if ui.add(egui::TextEdit::singleline(&mut group).char_limit(48)).changed() {
                    self.edit_preferences(|s| {
                        if group.is_empty() {
                            s.groups.remove(&id);
                        } else {
                            s.groups.insert(id, group);
                        }
                    });
                }
            });
            for v in [&p.info.email, &p.info.display_name, &p.info.organization, &p.info.account_id]
                .into_iter()
                .flatten()
            {
                ui.label(v);
            }
        }
        ui.small(format!("{} · {} · {}", p.info.auth_kind, t("desk.created"), format_local_dt(p.created_at)));
        if let Some(origin) = p.info.origin.as_deref() {
            let source = match origin {
                "local" => t("desk.local"),
                "login" => t("desk.login"),
                "endpoint" => t("ui.add_endpoint"),
                "backup" => t("ui.import_action"),
                _ => t("desk.unverified"),
            };
            ui.small(format!("{}: {source}", t("desk.source")));
        }
        let links =
            self.sessions_state.lock().unwrap().sessions.iter().filter(|s| s.profile_id == Some(id)).count();
        ui.small(format!("{}: {links}", t("desk.sessions")));
        if let Some(dt) = discovery::expiry(&p.info) {
            ui.label(format!(
                "{}: {} · {}",
                t("desk.expiry"),
                format_local_dt(dt),
                if dt <= Utc::now() { t("desk.expired").into() } else { quota::history::countdown(dt) }
            ));
        }
        if let Some(n) = self.stats.profile_tokens(id) {
            ui.label(format!(
                "{}: {} / {} / {}",
                t("desk.usage"),
                sessions::format_token_count(n[0]),
                sessions::format_token_count(n[1]),
                sessions::format_token_count(n[2])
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
            ui.small(format!("{}: {}", t("desk.switches"), history.join(" · ")));
        }
        if let Some(e) = entry {
            quota::history::show(ui, e);
        }
    }
}
