use super::*;
impl App {
    pub(super) fn render_main_panel(&mut self, ui: &mut egui::Ui, ctx: &egui::Context, pid: ProviderId) {
        let (
            display_name,
            profiles,
            active_id,
            codex_mode,
            status_warning,
            quota_loading,
            quotas,
            entries,
        ) = {
            let core = self.core.lock().unwrap();
            let display_name = core.provider(pid).display_name();
            let profiles: Vec<Profile> =
                core.vault.profiles().iter().filter(|p| p.provider == pid).cloned().collect();
            let active_id = core.displayed_active_id(pid);
            let codex_mode = core.codex_mode.clone();
            let running_procs = core.running_procs.get(&pid).cloned().unwrap_or_default();
            let status_warning = core.statuses.get(&pid).and_then(|s| {
                if pid == ProviderId::Agy && !s.logged_in {
                    Some(agy_read_message(s.warning.as_deref(), !running_procs.is_empty()))
                } else {
                    s.warning.clone()
                }
            });
            let quota_loading = core.quota_loading.clone();
            let mut quotas = HashMap::new();
            let mut entries = HashMap::new();
            for p in &profiles {
                if let Some(entry) = core.quotas.get(pid, p.id) {
                    quotas.insert(
                        p.id,
                        if self.filter.sort == ProfileSort::Health {
                            entry.error.as_ref().unwrap_or(&entry.report)
                        } else {
                            &entry.report
                        }
                        .clone(),
                    );
                    entries.insert(p.id, entry.clone());
                }
            }
            (
                display_name,
                profiles,
                active_id,
                codex_mode,
                status_warning,
                quota_loading,
                quotas,
                entries,
            )
        };

        let (settings, selected, local, installed) = {
            let c = self.core.lock().unwrap();
            (
                c.settings.clone(),
                c.vault.active(pid),
                c.local_status(pid),
                c.statuses.get(&pid).is_some_and(|s| s.installed),
            )
        };
        let private = settings.privacy;
        let p = ui_theme::palette(ui);
        ui.horizontal(|ui| {
            ui.vertical(|ui| {
                ui.heading(display_name);
                ui.horizontal_wrapped(|ui| {
                    ui_theme::status_pill(
                        ui,
                        if installed { ui_theme::Tone::Success } else { ui_theme::Tone::Warning },
                        if installed { t("ui.installed") } else { t("ui.missing") },
                    );
                    ui.label(RichText::new(local).size(12.0).color(p.text_muted));
                });
            });
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if ui.add_enabled(!private, ui_theme::primary_button(t("ui.add_account"))).clicked() {
                    self.login_session = None;
                    self.login_handled = false;
                    self.modal = Some(Modal::AddAccount { provider: pid });
                }
                if !profiles.is_empty() && ui.button(t("ui.check_all")).clicked() {
                    for profile in profiles
                        .iter()
                        .filter(|p| !settings.archived.contains(&p.id) && p.info.auth_kind == "oauth")
                    {
                        self.start_quota_check(profile, ctx);
                    }
                }
            });
        });
        ui.add_space(6.0);
        self.local_banner(ui, pid);
        self.suggest(ui, pid, ctx);

        // Codex keyring/auto warning banner
        if pid == ProviderId::Codex {
            if let Some(mode @ ("keyring" | "auto")) = codex_mode.as_deref() {
                ui.add_space(8.0);
                let mut switch_to_file = false;
                ui_theme::banner(
                    ui,
                    ui_theme::Tone::Warning,
                    &tr!("ui.storage_warning", mode = mode),
                    |ui| {
                        if ui.button(t("ui.use_file")).clicked() {
                            switch_to_file = true;
                        }
                    },
                );
                if switch_to_file {
                    self.action_switch_codex_to_file_mode();
                }
            }
        }

        // Provider detect warning (if not already explained by Codex mode banner)
        if let Some(warning) = status_warning {
            let skip_dup =
                pid == ProviderId::Codex && matches!(codex_mode.as_deref(), Some("keyring" | "auto"));
            if !skip_dup && !private {
                ui.add_space(8.0);
                ui_theme::banner(ui, ui_theme::Tone::Danger, &format!("⚠ {warning}"), |_| {});
            }
        }

        ui.add_space(10.0);

        ui_theme::inset_box(ui, |ui| {
            ui.horizontal_wrapped(|ui| {
                if !profiles.is_empty() || !self.filter.query.is_empty() || self.filter.color_tag.is_some() {
                    ui.add(
                        egui::TextEdit::singleline(&mut self.filter.query)
                            .desired_width(195.0)
                            .hint_text(t("ui.search_profiles")),
                    );
                    if !self.filter.query.is_empty() && ui.button("×").clicked() {
                        self.filter.query.clear();
                    }

                    let tag_label = self.filter.color_tag.map(|t| t.label()).unwrap_or(t("ui.all_tags"));
                    egui::ComboBox::from_id_salt("filter_color_tag").selected_text(tag_label).show_ui(
                        ui,
                        |ui| {
                            ui.selectable_value(&mut self.filter.color_tag, None, t("ui.all_tags"));
                            for tag in ALL_COLOR_TAGS {
                                if tag == ColorTag::None {
                                    continue;
                                }
                                ui.selectable_value(&mut self.filter.color_tag, Some(tag), tag.label());
                            }
                        },
                    );

                    egui::ComboBox::from_id_salt("sort_profiles")
                        .selected_text(tr!("ui.sort", sort = self.filter.sort.label()))
                        .show_ui(ui, |ui| {
                            for sort in ProfileSort::ALL {
                                ui.selectable_value(&mut self.filter.sort, sort, sort.label());
                            }
                        });
                }
                if ui.selectable_label(settings.compact, t("desk.compact")).clicked() {
                    self.edit_preferences(|s| s.compact = !s.compact);
                }
                ui.toggle_value(&mut self.desk.archived, t("desk.archived"));
                if !private {
                    let groups: std::collections::BTreeSet<_> =
                        profiles.iter().filter_map(|p| settings.groups.get(&p.id)).collect();
                    if !groups.is_empty() || !self.desk.group.is_empty() {
                        egui::ComboBox::from_id_salt("account_groups")
                            .selected_text(if self.desk.group.is_empty() {
                                t("desk.group")
                            } else {
                                &self.desk.group
                            })
                            .show_ui(ui, |ui| {
                                ui.selectable_value(&mut self.desk.group, String::new(), t("desk.all"));
                                for group in groups {
                                    ui.selectable_value(&mut self.desk.group, group.clone(), group);
                                }
                            });
                    }
                }
            });
        });
        ui.add_space(10.0);

        let mut filtered_profiles: Vec<Profile> =
            store::filter_and_sort_profiles(&profiles, &self.filter, &quotas)
                .into_iter()
                .cloned()
                .collect();

        filtered_profiles.retain(|p| {
            settings.archived.contains(&p.id) == self.desk.archived
                && (self.desk.group.is_empty() || settings.groups.get(&p.id) == Some(&self.desk.group))
        });
        filtered_profiles
            .sort_by_key(|p| (self.desk.detail != Some(p.id), !settings.favorites.contains(&p.id)));
        // Profile list
        let mut pending_switch: Option<Uuid> = None;
        let mut pending_update: Option<(Uuid, String)> = None;
        let mut pending_edit: Option<(Uuid, String, String, ColorTag)> = None;
        let mut pending_delete: Option<(Uuid, String)> = None;
        let mut pending_quota: Option<Profile> = None;

        if profiles.is_empty() {
            egui::Frame::NONE
                .fill(ui.visuals().faint_bg_color)
                .stroke(ui.visuals().widgets.noninteractive.bg_stroke)
                .corner_radius(8.0)
                .inner_margin(egui::Margin::same(24))
                .show(ui, |ui| {
                    ui.set_min_width(ui.available_width());
                    ui.vertical_centered(|ui| {
                        ui.label(
                            RichText::new(tr!("ui.no_profiles", display_name = display_name))
                                .size(15.0)
                                .color(ui.visuals().text_color()),
                        );
                        self.import_button(ui);
                        ui.add_space(4.0);
                        ui.label(
                            RichText::new(t("ui.add_hint"))
                                .size(12.5)
                                .color(ui.visuals().weak_text_color()),
                        );
                    });
                });
            return;
        }

        if filtered_profiles.is_empty() {
            egui::Frame::NONE
                .fill(ui.visuals().faint_bg_color)
                .stroke(ui.visuals().widgets.noninteractive.bg_stroke)
                .corner_radius(8.0)
                .inner_margin(egui::Margin::same(20))
                .show(ui, |ui| {
                    ui.set_min_width(ui.available_width());
                    ui.vertical_centered(|ui| {
                        ui.label(
                            RichText::new(t("ui.no_matches"))
                                .size(14.0)
                                .color(ui.visuals().text_color()),
                        );
                        ui.add_space(6.0);
                        if ui.button(t("ui.clear_filters")).clicked() {
                            self.filter.query.clear();
                            self.filter.color_tag = None;
                            self.desk.group.clear();
                            self.desk.archived = false;
                        }
                    });
                });
            return;
        }

        for profile in &filtered_profiles {
            let is_active = active_id == Some(profile.id);
            let is_loading_quota = quota_loading.contains(&profile.id);
            let quota_entry = entries.get(&profile.id);

            let plan = cockpit::plan_label(profile, quota_entry);
            let expanded = self.desk.detail == Some(profile.id);
            let display = cockpit::name(profile, private);
            if settings.compact && !expanded {
                ui.push_id(profile.id, |ui| {
                    ui.horizontal_wrapped(|ui| {
                        if ui.add_sized([164., 26.], egui::Button::new(&display).truncate()).clicked() {
                            self.desk.detail = Some(profile.id);
                        }
                        if is_active {
                            ui.strong(t("desk.in_use"));
                        } else if !self.desk.archived && ui.button(t("ui.switch")).clicked() {
                            pending_switch = Some(profile.id);
                        }
                        ui.small(plan);
                        if let Some(e) = quota_entry {
                            if let QuotaState::Ok { windows, .. } = &e.report.state {
                                for w in windows.iter().filter(|w| !w.disabled) {
                                    ui.label(format!(
                                        "{} {:.0}%",
                                        i18n::relocalize(&w.label),
                                        w.remaining_percent
                                    ));
                                }
                            } else {
                                ui.label(e.summary(pid));
                            }
                            ui.small(e.age(Utc::now()));
                            render_cached_error(ui, e, pid, is_active);
                        }
                        self.endpoint_panel(ui, profile, true);
                        if profile.info.auth_kind == "oauth"
                            && ui
                                .add_enabled(!is_loading_quota, egui::Button::new(t("ui.check_quota")))
                                .clicked()
                        {
                            pending_quota = Some(profile.clone());
                        }
                    });
                    ui.separator();
                });
                continue;
            }
            let (_, active_border, active_fg) = p.tone(ui_theme::Tone::Success);
            let border = if is_active {
                Stroke::new(1.25_f32, active_border)
            } else {
                Stroke::new(1.0_f32, p.border)
            };

            let card_resp = egui::Frame::NONE
                .fill(p.surface)
                .stroke(border)
                .corner_radius(10.0)
                .inner_margin(egui::Margin::same(13))
                .show(ui, |ui| {
                    ui.set_min_width(ui.available_width());

                    // Keep the name and badges separate from the action row.
                    ui.horizontal_wrapped(|ui| {
                        if is_active {
                            ui.add_space(4.0);
                        }
                        if let Some((r, g, b)) = profile.color_tag.rgb() {
                            ui.colored_label(Color32::from_rgb(r, g, b), "●");
                        }
                        ui.label(RichText::new(&display).strong().color(p.text_strong));
                        if settings.favorites.contains(&profile.id) {
                            ui_theme::status_pill(ui, ui_theme::Tone::Warning, t("desk.pinned"));
                        }
                        if !private && let Some(group) = settings.groups.get(&profile.id) {
                            ui_theme::status_pill(ui, ui_theme::Tone::Neutral, group);
                        }
                        if !is_active && selected == Some(profile.id) {
                            ui_theme::status_pill(ui, ui_theme::Tone::Neutral, t("desk.selected"));
                        }
                        if let Some((r, g, b)) = profile.color_tag.rgb() {
                            let tag_fg = Color32::from_rgb(r, g, b);
                            let tag_bg = if p.dark {
                                Color32::from_rgb(r / 4, g / 4, b / 4)
                            } else {
                                p.surface_subtle
                            };
                            badge(ui, profile.color_tag.label(), tag_bg, tag_fg);
                        }
                        if is_active {
                            ui_theme::status_pill(ui, ui_theme::Tone::Success, t("desk.in_use"));
                        }
                        ui_theme::status_pill(ui, ui_theme::Tone::Info, plan);
                    });
                    ui.add_space(6.0);
                    ui.horizontal_wrapped(|ui| {
                        let switch_btn = ui_theme::primary_button(t("ui.switch"));
                        if ui.add_enabled(!self.desk.archived, switch_btn).clicked() {
                            pending_switch = Some(profile.id);
                        }
                        let quota_label =
                            if is_loading_quota { t("ui.checking") } else { t("ui.check_quota") };
                        if profile.info.auth_kind == "oauth"
                            && ui.add_enabled(!is_loading_quota, egui::Button::new(quota_label)).clicked()
                        {
                            pending_quota = Some(profile.clone());
                        }
                        if ui.selectable_label(expanded, t("desk.details")).clicked() {
                            self.desk.detail = if expanded { None } else { Some(profile.id) };
                        }
                        if !expanded || private {
                            return;
                        }
                        if ui.add_enabled(is_active, egui::Button::new(t("ui.update_current"))).clicked() {
                            pending_update = Some((profile.id, profile.name.clone()));
                        }
                        if ui.button(t("ui.edit")).clicked() {
                            pending_edit = Some((
                                profile.id,
                                profile.name.clone(),
                                profile.note.clone().unwrap_or_default(),
                                profile.color_tag,
                            ));
                        }
                        if ui.add(ui_theme::danger_button(ui, t("ui.delete"))).clicked() {
                            pending_delete = Some((profile.id, profile.name.clone()));
                        }
                    });

                    if !private {
                        // Metadata row: email/label & last_used
                        ui.add_space(4.0);
                        ui.horizontal_wrapped(|ui| {
                            let label = if pid == ProviderId::Agy
                                && profile.name != profile.display_name()
                                && !i18n::matches("providers.agy.unknown", &profile.name)
                                && providers::agy::email_in(&profile.name).is_none()
                            {
                                &profile.name
                            } else {
                                profile.label.as_deref().unwrap_or(t("ui.unknown_identity"))
                            };
                            ui.label(RichText::new(i18n::profile_label(label)).size(12.5));
                            ui.label(RichText::new("·").color(Color32::from_rgb(100, 108, 122)));
                            let used_str = match profile.last_used {
                                Some(dt) => tr!("ui.last_used", time = format_local_dt(dt)),
                                None => t("ui.never_used").to_owned(),
                            };
                            ui.label(RichText::new(used_str).size(12.0));
                        });

                        if let Some(note) = profile.note.as_deref() {
                            ui.label(RichText::new(tr!("ui.note", note = note)).size(12.0));
                        }

                        if profile.info.auth_kind == "endpoint" {
                            ui.label(tr!(
                                "ui.endpoint_info",
                                url = profile.info.base_url.as_deref().unwrap_or("?"),
                                model = profile.info.model.as_deref().unwrap_or("?")
                            ));
                        }
                    }
                    if profile.info.auth_kind == "oauth"
                        && discovery::expiry(&profile.info).is_some_and(|d| d <= Utc::now())
                    {
                        ui.horizontal_wrapped(|ui| {
                            ui.colored_label(ui.visuals().warn_fg_color, t("desk.expired"));
                            if !private && ui.button(t("desk.login")).clicked() {
                                self.modal = Some(Modal::AddAccount { provider: pid });
                            }
                        });
                    }
                    self.endpoint_panel(ui, profile, false);
                    // Quota section
                    if let Some(entry) = quota_entry {
                        ui.add_space(8.0);
                        render_quota_report(ui, entry, pid, is_active);
                        if expanded {
                            self.stats.quota(ui, profile.id, &entry.report);
                        }
                        render_cached_error(ui, entry, pid, is_active);
                    }
                    if expanded {
                        ui.push_id(profile.id, |ui| self.details(ui, profile, quota_entry, &settings));
                    }
                })
                .response;
            if is_active {
                let r = card_resp.rect;
                let stripe = egui::Rect::from_min_max(r.min, egui::pos2(r.min.x + 3.5, r.max.y));
                ui.painter().rect_filled(stripe, egui::CornerRadius { nw: 10, sw: 10, ne: 0, se: 0 }, active_fg);
            }
            ui.add_space(8.0);
        }

        if let Some(id) = pending_switch {
            self.action_request_switch(pid, id, ctx);
        }
        if let Some((id, name)) = pending_update {
            self.action_update_from_current(pid, id, &name);
        }
        if let Some((id, name, note, color_tag)) = pending_edit {
            self.modal = Some(Modal::EditProfile { id, name, note, color_tag });
        }
        if let Some((id, name)) = pending_delete {
            self.modal = Some(Modal::ConfirmDelete { id, name });
        }
        if let Some(profile) = pending_quota {
            self.start_quota_check(&profile, ctx);
        }
    }
}
