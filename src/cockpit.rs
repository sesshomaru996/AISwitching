use super::*;
use settings::Theme;

#[derive(Default, Clone, Copy, PartialEq, Eq)]
pub(super) enum SettingsZone {
    #[default]
    All,
    General,
    Accounts,
    Quota,
    Notifications,
    Data,
}

#[derive(Default)]
pub(super) struct Desk {
    pub auto: Option<Uuid>,
    pub imports: Vec<(ProviderId, discovery::Import)>,
    pub new_accounts: Vec<Uuid>,
    review: Option<Vec<(ProviderId, String, String, bool)>>,

    back: Vec<ActivePage>,
    pub detail: Option<Uuid>,
    pub archived: bool,
    pub group: String,
    pub settings_zone: SettingsZone,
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
    let p = ui_theme::palette(ui);
    let mut button = egui::Button::new(title)
        .min_size(egui::vec2(ui.available_width(), ui.spacing().interact_size.y + 6.))
        .corner_radius(7)
        .selected(selected)
        .truncate();
    if !suffix.is_empty() {
        button = button.shortcut_text(RichText::new(suffix).size(11.5).color(p.text_muted));
    }
    let response = ui.add(button);
    if selected {
        let r = response.rect;
        let bar = egui::Rect::from_min_max(
            egui::pos2(r.min.x + 2.0, r.min.y + 5.0),
            egui::pos2(r.min.x + 5.0, r.max.y - 5.0),
        );
        ui.painter().rect_filled(bar, 1.5, p.primary);
    }
    response.clicked()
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
        if self.modal.is_none() && ctx.input_mut(|i| i.consume_key(egui::Modifiers::CTRL, egui::Key::K)) {
            self.desk.palette = !self.desk.palette;
            self.desk.query.clear();
        }
    }
    pub(super) fn sidebar(&mut self, ctx: &egui::Context) {
        let p = ui_theme::Palette::from_dark(ctx.style().visuals.dark_mode);
        egui::SidePanel::left("navigation")
            .exact_width(212.)
            .resizable(false)
            .frame(
                egui::Frame::NONE
                    .fill(p.surface)
                    .stroke(Stroke::new(1.0_f32, p.border))
                    .inner_margin(10),
            )
            .show(ctx, |ui| {
                if ui.available_height() < 640. {
                    ui.spacing_mut().item_spacing.y = 4.;
                    ui.spacing_mut().interact_size.y = 24.;
                }
                egui::ScrollArea::vertical().show(ui, |ui| {
                    ui.add_space(4.);
                    ui.horizontal(|ui| {
                        ui.image((self.logo.id(), egui::vec2(28., 28.)));
                        ui.heading("AI Center");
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
                    ui.add_space(4.);
                    ui.separator();
                    let nav = |ui: &mut egui::Ui, app: &mut App, page, icon, label: &str, suffix: &str| {
                        if nav_button(ui, icon, label, suffix, app.page == page) {
                            app.go(page);
                        }
                    };
                    ui_theme::section_eyebrow(ui, t("nav.workspace"));
                    nav(ui, self, ActivePage::Overview, '\u{E80F}', t("desk.overview"), "");
                    ui_theme::section_eyebrow(ui, t("desk.accounts"));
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
                    ui_theme::section_eyebrow(ui, t("nav.tools"));
                    let n = {
                        let st = self.sessions_state.lock().unwrap();
                        format!("{}/{}", st.stats.counts.working, st.stats.counts.all)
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
                    ui.add_space(6.);
                    ui.separator();
                    ui.add_space(4.);
                    let mut private = self.stats.privacy;
                    if ui_theme::toggle_row(ui, &mut private, t("desk.privacy"), None).changed() {
                        self.edit_preferences(|s| s.privacy = private);
                    }
                    ui.add_space(2.);
                    if nav_button(ui, '\u{E72C}', t("main.refresh"), "", false) {
                        self.core.lock().unwrap().refresh_all_statuses();
                        self.sync_tray();
                        let _ = self.sessions_tx.send(SessionWorkerCmd::RefreshNow);
                    }
                    ui.label(RichText::new(t("desk.stale")).size(11.0).color(p.text_muted));
                    let count = self.core.lock().unwrap().terminals.len();
                    if count > 0 {
                        ui.add_space(2.);
                        ui_theme::status_pill(ui, ui_theme::Tone::Info, &format!("{}: {count}", t("desk.active_terminals")));
                    }
                });
            });
    }
    pub(super) fn import_button(&mut self, ui: &mut egui::Ui) {
        if ui.button(t("import.pc")).clicked() {
            self.desk.imports.clear();
            for pid in ALL_PROVIDERS {
                self.import_one(pid, false, ui.ctx());
            }
        }
    }

    pub(super) fn import_one(&mut self, pid: ProviderId, anyway: bool, ctx: &egui::Context) {
        let (outcome, profile) = {
            let mut c = self.core.lock().unwrap();
            let outcome = c.import_current(pid, anyway);
            let profile = outcome.id().and_then(|id| c.vault.profiles().iter().find(|p| p.id == id)).cloned();
            (outcome, profile)
        };
        if let Some(row) = self.desk.imports.iter_mut().find(|r| r.0 == pid) {
            row.1 = outcome;
        } else {
            self.desk.imports.push((pid, outcome));
        }
        if let Some(profile) = profile {
            self.sync_tray();
            self.start_quota_check(&profile, ctx);
        }
    }

    pub(super) fn import_results(&mut self, ui: &mut egui::Ui) {
        use discovery::Import::*;
        let mut retry = None;
        let mut close = false;
        for &(pid, outcome) in &self.desk.imports {
            ui.horizontal_wrapped(|ui| {
                ui.strong(pid.display_name());
                ui.label(t(match outcome {
                    Added(_) => "import.added",
                    Updated(_) => "import.updated",
                    Unchanged(_) => "import.unchanged",
                    NotSignedIn => "import.absent",
                    NotRecognised(key) | Failed(key) => key,
                    Skipped => "import.skipped",
                }));
                if outcome.id().is_some_and(|id| self.core.lock().unwrap().settings.archived.contains(&id)) {
                    ui.weak(t("import.archived"));
                }
                if outcome == Skipped && ui.push_id(pid, |ui| ui.button(t("import.anyway"))).inner.clicked() {
                    retry = Some(pid);
                }
                if pid == ALL_PROVIDERS[0] && ui.small_button(t("ui.close")).clicked() {
                    close = true;
                }
            });
        }
        if close {
            self.desk.imports.clear();
        } else if let Some(pid) = retry {
            self.import_one(pid, true, ui.ctx());
        }
    }

    pub(super) fn overview(&mut self, ui: &mut egui::Ui, ctx: &egui::Context) {
        egui::ScrollArea::vertical().id_salt("home").show(ui, |ui| self.overview_body(ui, ctx));
    }
    fn overview_body(&mut self, ui: &mut egui::Ui, ctx: &egui::Context) {
        let p = ui_theme::palette(ui);
        ui.horizontal(|ui| {
            ui.heading(t("desk.overview"));
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if ui.add(ui_theme::primary_button(t("ui.check_now"))).clicked() {
                    let _ = self.cmd_tx.send(ControllerCmd::CheckQuotaNow);
                }
                self.import_button(ui);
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
            });
        });
        let suggest = {
            let c = self.core.lock().unwrap();
            !c.settings.auto_suggestion_dismissed && c.settings.detection != settings::Detection::Auto
        };
        if suggest {
            ui.horizontal_wrapped(|ui| {
                ui.label(t("import.suggest"));
                let enable = ui.button(t("desk.auto")).clicked();
                if enable || ui.button(t("ui.close")).clicked() {
                    self.edit_preferences(|s| {
                        s.auto_suggestion_dismissed = true;
                        if enable { s.detection = settings::Detection::Auto; }
                    });
                }
            });
        }
        ui.add_space(8.);
        let sessions = self.sessions_state.lock().unwrap().sessions.clone();
        let mut running: Vec<_> = sessions
            .iter()
            .filter(|s| {
                s.in_tab(sessions::SessionTab::Working)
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
                    sessions::SessionCounts::of(running.iter().copied()).working.to_string(),
                ),
                (t("desk.today"), tokens),
                (t("desk.low"), low.to_string()),
                (t("desk.attention"), issues.to_string()),
            ]) {
                let cp = ui_theme::palette(col);
                let resp = egui::Frame::NONE
                    .inner_margin(egui::Margin::symmetric(10, 12))
                    .corner_radius(10)
                    .fill(cp.surface)
                    .stroke(Stroke::new(1.0_f32, cp.border))
                    .show(col, |ui| {
                        ui.set_min_width(ui.available_width());
                        ui.vertical_centered(|ui| {
                            ui.add(egui::Label::new(RichText::new(label).size(11.5).color(cp.text_muted)).truncate())
                                .on_hover_text(label);
                            ui.add_space(2.);
                            ui.label(RichText::new(value).size(24.).strong().color(accent));
                        });
                    })
                    .response;
                let r = resp.rect;
                let bar = egui::Rect::from_min_max(r.min, egui::pos2(r.max.x, r.min.y + 3.0));
                col.painter().rect_filled(bar, egui::CornerRadius { nw: 10, ne: 10, sw: 0, se: 0 }, accent);
            }
        });
        ui.add_space(10.);
        ui_theme::section_eyebrow(ui, &format!("{}  ·  {total}", t("desk.accounts")));
        ui.add_space(4.);
        for pid in ALL_PROVIDERS {
            ui.push_id(pid, |ui| {
                let accent = provider_color(ui, pid);
                let resp = egui::Frame::NONE
                    .corner_radius(10)
                    .inner_margin(egui::Margin::same(13))
                    .fill(p.surface)
                    .stroke(Stroke::new(1.0_f32, p.border))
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
                            ui.add_space(4.);
                            if ui
                                .add_sized(
                                    [104., ui.spacing().interact_size.y],
                                    egui::Button::new(RichText::new(pid.display_name()).color(accent).strong())
                                        .fill(p.surface_subtle)
                                        .stroke(Stroke::new(1.0_f32, accent.gamma_multiply(0.45))),
                                )
                                .clicked()
                            {
                                if let Some(id) = id {
                                    self.open_profile(pid, id)
                                } else {
                                    self.go(ActivePage::Provider(pid))
                                }
                            }
                            ui.label(RichText::new(label).strong().color(p.text_strong));
                            if let Some(plan) = plan {
                                ui_theme::status_pill(ui, ui_theme::Tone::Info, &plan);
                            }
                            if let Some(e) = &entry {
                                ui.label(e.summary(pid));
                                ui.label(RichText::new(e.age(Utc::now())).size(11.5).color(p.text_muted));
                                render_cached_error(ui, e, pid, true);
                            } else if id.is_none()
                                && !self.stats.privacy
                                && ui.add(ui_theme::primary_button(t("ui.add_account"))).clicked()
                            {
                                self.modal = Some(Modal::AddAccount { provider: pid });
                            }
                        });
                        if let Some(p) = endpoint {
                            ui.add_space(4.);
                            self.endpoint_overview(ui, &p);
                        }
                        if let Some(w) = entry.as_ref().and_then(|e| e.window()).filter(|w| !w.disabled) {
                            ui.add_space(5.);
                            let c = if w.remaining_percent < 20. {
                                ui.visuals().warn_fg_color
                            } else {
                                Color32::from_rgb(54, 168, 143)
                            };
                            ui.add(
                                egui::ProgressBar::new(w.remaining_percent / 100.)
                                    .desired_height(6.)
                                    .corner_radius(3.)
                                    .fill(c),
                            );
                        }
                        self.local_banner(ui, pid);
                        self.suggest(ui, pid, ctx);
                        if let Some(pool) = scheduler::pool(&self.core.lock().unwrap(), pid) {
                            ui.add_space(4.);
                            pool.show(ui);
                        }
                    })
                    .response;
                let r = resp.rect;
                let stripe = egui::Rect::from_min_max(r.min, egui::pos2(r.min.x + 3.5, r.max.y));
                ui.painter().rect_filled(stripe, egui::CornerRadius { nw: 10, sw: 10, ne: 0, se: 0 }, accent);
            });
            ui.add_space(6.);
        }
        if !attention.is_empty() {
            ui_theme::inset_box(ui, |ui| {
                ui.horizontal_wrapped(|ui| {
                    for (pid, id, label, reason) in attention {
                        if ui.link(format!("{} · {label} · {reason}", pid.display_name())).clicked() {
                            self.open_profile(pid, id);
                        }
                    }
                });
            });
            ui.add_space(6.);
        }
        ui_theme::inset_box(ui, |ui| {
            self.health_ui(ui);
        });
        if let Some(week) = self.stats.week().filter(|v| v.iter().any(|&n| n > 0)) {
            ui.add_space(10.);
            let mut clicked_day = None;
            let mut go_stats = false;
            ui_theme::section_card(
                ui,
                Some('\u{E9D2}'),
                t("desk.trend"),
                None,
                |ui| {
                    if ui.link(t("main.stats")).clicked() {
                        go_stats = true;
                    }
                },
                |ui| {
                    let peak = (*week.iter().max().unwrap()).max(1) as f32;
                    ui.columns(7, |cols| {
                        for (i, col) in cols.iter_mut().enumerate() {
                            let day = Local::now().date_naive() - chrono::Duration::days(6 - i as i64);
                            let n = week[i];
                            let cp = ui_theme::palette(col);
                            col.vertical_centered(|ui| {
                                ui.label(RichText::new(sessions::format_token_count(n)).size(11.0).color(cp.text_muted));
                                let max_h = 56.0;
                                let bar_h = if n == 0 { 4.0 } else { (max_h * n as f32 / peak).max(6.0) };
                                let (slot, response) = ui.allocate_exact_size(
                                    egui::vec2((ui.available_width() - 6.0).max(14.0), max_h),
                                    egui::Sense::click(),
                                );
                                let bar_rect = egui::Rect::from_min_max(
                                    egui::pos2(slot.min.x, slot.max.y - bar_h),
                                    slot.max,
                                );
                                let fill = if response.hovered() {
                                    cp.primary
                                } else if n == 0 {
                                    cp.surface_subtle
                                } else {
                                    ui.visuals().selection.bg_fill
                                };
                                ui.painter().rect_filled(
                                    bar_rect,
                                    egui::CornerRadius { nw: 5, ne: 5, sw: 2, se: 2 },
                                    fill,
                                );
                                let response = response
                                    .on_hover_cursor(egui::CursorIcon::PointingHand)
                                    .on_hover_text(format!("{day} · {n}"));
                                if response.clicked() {
                                    clicked_day = Some(day);
                                }
                                ui.label(RichText::new(day.format("%d/%m").to_string()).size(11.0).color(cp.text_muted));
                            });
                        }
                    });
                },
            );
            if let Some(day) = clicked_day {
                self.stats.filter_day(day);
                self.go(ActivePage::Stats);
            } else if go_stats {
                self.go(ActivePage::Stats);
            }
        }
        ui.add_space(10.);
        let mut open_key = None;
        let mut open_stats = false;
        let privacy = self.stats.privacy;
        ui_theme::section_card(
            ui,
            Some('\u{E8B7}'),
            t("desk.live"),
            None,
            |ui| {
                if ui.link(t("main.stats")).clicked() {
                    open_stats = true;
                }
            },
            |ui| {
                if running.is_empty() {
                    ui.label(RichText::new(t("desk.no_running")).color(p.text_muted));
                }
                for s in running.iter().take(10) {
                    let title = if privacy { "•••" } else { &s.title };
                    let resp = ui.add(
                        egui::Button::new(format!(
                            "{}   ·   {}   ·   {title}",
                            s.tool.display_name(),
                            s.activity.label(s.status)
                        ))
                        .min_size(egui::vec2(ui.available_width(), 28.0))
                        .fill(p.surface_subtle)
                        .truncate(),
                    );
                    if resp.clicked() {
                        open_key = Some(s.key());
                    }
                }
            },
        );
        if let Some(key) = open_key {
            self.open_session(key);
        } else if open_stats {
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
                c.ignore_current(pid);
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
