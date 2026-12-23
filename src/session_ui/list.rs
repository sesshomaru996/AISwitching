use super::*;
use egui::{Key as Arrow, Ui};

impl App {
    pub(super) fn list_controls(
        &mut self,
        ui: &mut Ui,
        all: &[SessionSummary],
        private: bool,
        counts: SessionCounts,
        summary: &str,
    ) -> bool {
        let ws = &mut self.session_workspace;
        let f = &mut ws.filters;
        ui.horizontal(|ui| {
            ui.label(ds::semibold(t("sx.title")).size(ds::PAGE))
                .on_hover_text(summary);
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if !private && ds::button(ui, t("desktop.new")).clicked() {
                    ws.new_open = true;
                    ws.new_tool = None;
                }
            });
        });
        ui.add_space(ds::XS);
        let choices = [
            (SessionTab::Working, t("sx.working"), counts.working),
            (SessionTab::Waiting, t("sx.needs_you"), counts.waiting),
            (SessionTab::Open, t("sx.open"), counts.open),
            (SessionTab::Done, t("sx.done"), counts.done),
            (SessionTab::All, t("sx.all"), counts.all),
        ];
        let labels = choices.map(|(_, name, n)| format!("{name} {}", crate::numbers::integer(n)));
        let mut current = choices
            .iter()
            .position(|(tab, _, _)| f.view == View::Tab(*tab))
            .unwrap_or(choices.len());
        ui.scope(|ui| {
            ui.spacing_mut().button_padding.x = 7.;
            ui.spacing_mut().item_spacing = Vec2::splat(2.);
            if ds::tabs(ui, &mut current, &labels.each_ref().map(String::as_str)) {
                f.view = View::Tab(choices[current].0);
            }
        });
        let mut clear = false;
        ui.horizontal(|ui| {
            if !private {
                ui.add(
                    ds::input(ui, &mut self.session_query)
                        .desired_width(ui.available_width() - 146.)
                        .hint_text(t("seven.search")),
                )
                .on_hover_text(t("ui.search_sessions"));
            }
            ui.menu_button(ds::semibold(t("seven.filter")), |ui| {
                ui.set_width(215.);
                ui.spacing_mut().interact_size.y = 32.;
                ui.spacing_mut().item_spacing.y = ds::XS;
                ui.menu_button(t("ui.all_tools"), |ui| {
                    ui.selectable_value(&mut self.session_tool_filter, None, t("ui.all_tools"));
                    for p in ALL_PROVIDERS {
                        ui.selectable_value(
                            &mut self.session_tool_filter,
                            Some(p),
                            p.display_name(),
                        );
                    }
                });
                let statuses = &mut self.session_status_filter;
                ui.menu_button(t("ui.all_statuses"), |ui| {
                    if ui
                        .selectable_label(statuses.is_empty(), t("ui.all_statuses"))
                        .clicked()
                    {
                        statuses.clear();
                    }
                    for st in [
                        SessionFilter::Running,
                        SessionFilter::Uncertain,
                        SessionFilter::Waiting,
                        SessionFilter::Completed,
                        SessionFilter::Idle,
                        SessionFilter::Error,
                        SessionFilter::Finished,
                    ] {
                        let mut checked = statuses.contains(&st);
                        if crate::ui_theme::check(ui, &mut checked, st.label()).changed() {
                            if checked {
                                statuses.push(st);
                            } else {
                                statuses.retain(|item| *item != st);
                            }
                        }
                    }
                });
                if !private {
                    ui.menu_button(t("stats.profile"), |ui| {
                        ui.set_max_width(300.);
                        egui::ScrollArea::vertical()
                            .max_height(300.)
                            .show(ui, |ui| {
                                ui.selectable_value(&mut f.profile, None, t("stats.profile"));
                                let profiles: BTreeMap<_, _> = all
                                    .iter()
                                    .filter_map(|s| {
                                        Some((s.profile_id?, s.account_label.as_deref()?))
                                    })
                                    .collect();
                                for (id, name) in profiles {
                                    ui.selectable_value(
                                        &mut f.profile,
                                        Some(id),
                                        format!("{} · {}", name, &id.to_string()[..8]),
                                    );
                                }
                            });
                    });
                    ui.menu_button(t("stats.model"), |ui| {
                        ui.set_max_width(300.);
                        egui::ScrollArea::vertical()
                            .max_height(300.)
                            .show(ui, |ui| {
                                ui.selectable_value(&mut f.model, None, t("stats.model"));
                                for model in all
                                    .iter()
                                    .filter_map(|s| s.model.as_ref())
                                    .collect::<std::collections::BTreeSet<_>>()
                                {
                                    ui.selectable_value(&mut f.model, Some(model.clone()), model);
                                }
                            });
                    });
                }
                {
                    let names = group_labels();
                    ui.menu_button(t("stats.period"), |ui| {
                        for (idx, name) in names.iter().enumerate() {
                            ui.selectable_value(&mut f.period, idx, *name);
                        }
                    });
                }

                crate::ui_theme::check(ui, &mut f.newest, t("sx.newest"));
                for (view, label) in [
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
                        self.session_status_filter.clear();
                    }
                }

                if crate::ui_theme::button(ui, t("ui.clear_filters")).clicked() {
                    clear = true;
                    ui.close_menu();
                }
                if ds::button(ui, t("seven.search")).clicked() {
                    self.desk.palette = true;
                    self.desk.query.clear();
                    ui.close_menu();
                }
                if !self.desk.back.is_empty() && ds::button(ui, t("desk.back")).clicked() {
                    self.page = self.desk.back.pop().unwrap();
                    ui.close_menu();
                }
            });
            if ds::icon_button(ui, ds::Icon::Refresh, t("ui.refresh_now"))
                .on_hover_text(summary)
                .clicked()
            {
                let _ = self.sessions_tx.send(SessionWorkerCmd::RefreshNow);
            }
        });
        let active = self.session_tool_filter.is_some()
            || !self.session_status_filter.is_empty()
            || f.newest
            || f.period != 0
            || f.paths.is_some()
            || f.model.is_some()
            || f.profile.is_some()
            || f.project.is_some()
            || !matches!(f.view, View::Tab(_))
            || !ws.checked.is_empty();
        if active {
            egui::ScrollArea::vertical()
                .id_salt("chips")
                .max_height(105.)
                .show(ui, |ui| {
                    ui.horizontal_wrapped(|ui| {
                        ui.spacing_mut().interact_size.y = 32.;
                        ui.spacing_mut().button_padding.x = 6.;
                        let chip = |ui: &mut Ui, label: &str| {
                            ui.add(crate::ui_theme::button_widget(format!("{label} ×")).truncate())
                                .on_hover_text(label)
                                .clicked()
                        };
                        if !ws.checked.is_empty()
                            && crate::ui_theme::button(
                                ui,
                                format!("{} ({})", t("sx.preview"), crate::numbers::integer(ws.checked.len())),
                            )
                            .clicked()
                        {
                            ws.preview = Some(
                                all.iter()
                                    .filter(|s| ws.checked.contains(&s.key()))
                                    .cloned()
                                    .collect(),
                            );
                        }
                        if let Some(p) = self.session_tool_filter
                            && chip(ui, p.display_name())
                        {
                            self.session_tool_filter = None;
                        }
                        self.session_status_filter
                            .retain(|st| !chip(ui, st.label()));
                        if let Some(paths) = &f.paths {
                            if all
                                .iter()
                                .filter(|s| s.log_path.as_ref().is_some_and(|p| paths.contains(p)))
                                .count()
                                < paths.len()
                            {
                                ui.small(t("sx.missing"));
                            }
                            if chip(ui, t("sx.from_stats")) {
                                f.paths = None;
                            }
                        }
                        if !private {
                            if let Some(id) = f.profile
                                && chip(
                                    ui,
                                    all.iter()
                                        .find(|s| s.profile_id == Some(id))
                                        .and_then(|s| s.account_label.as_deref())
                                        .unwrap_or(t("stats.profile")),
                                )
                            {
                                f.profile = None;
                            }
                            if let Some(model) = &f.model
                                && chip(ui, model)
                            {
                                f.model = None;
                            }
                            if let Some(project) = &f.project
                                && chip(
                                    ui,
                                    if project.is_empty() {
                                        t("ui.unknown_folder")
                                    } else {
                                        project
                                    },
                                )
                            {
                                f.project = None;
                            }
                        }
                        if f.newest && chip(ui, t("sx.newest")) {
                            f.newest = false;
                        }
                        if f.period != 0 && chip(ui, group_labels()[f.period]) {
                            f.period = 0;
                        }
                        let view = match f.view {
                            View::Projects => "sx.projects",
                            View::History => "sx.history",
                            View::Favorites => "sx.favorites",
                            View::Archive => "sx.archive",
                            _ => "",
                        };
                        if !view.is_empty() && chip(ui, t(view)) {
                            f.view = View::default();
                            f.project = None;
                        }
                        clear |= ds::quiet_button(ui, t("ui.clear_filters")).clicked();
                    });
                });
        }
        clear
    }
}

impl Workspace {
    pub(super) fn projects(&mut self, ui: &mut Ui, filtered: &[&SessionSummary]) {
        let mut projects: BTreeMap<&str, (usize, usize, u64)> = BTreeMap::new();
        for s in filtered {
            let group = projects
                .entry(s.project_dir.as_deref().unwrap_or(""))
                .or_default();
            group.0 += 1;
            group.1 += usize::from(s.in_tab(SessionTab::Working));
            group.2 = group.2.saturating_add(s.tokens.effective_total());
        }
        let projects: Vec<_> = projects.into_iter().collect();
        egui::ScrollArea::vertical().id_salt("projects").show_rows(
            ui,
            56.,
            projects.len(),
            |ui, range| {
                for i in range {
                    let (p, (count, running, tokens)) = projects[i];
                    if project_row(ui, p, count, running, tokens).clicked() {
                        self.filters.project = Some(p.into());
                    }
                }
            },
        );
    }

    pub(super) fn rows(
        &mut self,
        ui: &mut Ui,
        filtered: &[&SessionSummary],
        private: bool,
        selected: Option<&Key>,
        keyboard: bool,
    ) -> Option<Key> {
        let today = Local::now().date_naive();
        let now = Utc::now();
        let mut entries = Vec::with_capacity(filtered.len());
        let mut previous = 0;
        for s in filtered {
            if self.filters.view == View::History {
                let bucket = age_bucket(s, today);
                if previous != bucket {
                    entries.push((bucket, None));
                    previous = bucket;
                }
            }
            entries.push((0, Some(*s)));
        }
        let mut select = None;
        if keyboard && selected.is_some() && ui.input(|i| i.key_pressed(Arrow::Enter)) {
            self.detail_open = true;
        }
        if keyboard
            && let Some(down) = ui.input(|i| {
                if i.key_pressed(Arrow::ArrowDown) {
                    Some(true)
                } else if i.key_pressed(Arrow::ArrowUp) {
                    Some(false)
                } else {
                    None
                }
            })
        {
            let index = selected
                .and_then(|k| filtered.iter().position(|s| is_key(s, k)))
                .map_or(0, |i| {
                    if down {
                        (i + 1).min(filtered.len() - 1)
                    } else {
                        i.saturating_sub(1)
                    }
                });
            select = Some(filtered[index].key());
            self.reveal_selected = select.clone();
        }
        ui.spacing_mut().item_spacing.y = 2.;
        let h = ds::row_height(ui);
        let mut scroll = egui::ScrollArea::vertical()
            .id_salt(("sx.list", self.filters.view))
            .auto_shrink([false, false]);
        if let Some(index) = self.reveal_selected.as_ref().and_then(|key| {
            entries
                .iter()
                .position(|(_, s)| s.is_some_and(|s| is_key(s, key)))
        }) {
            scroll = scroll.vertical_scroll_offset(
                (index as f32 * (h + 2.) - (ui.available_height() - h) * 0.5).max(0.),
            );
            self.reveal_selected = None;
        }
        scroll.show_rows(ui, h, entries.len(), |ui, range| {
            for i in range {
                let (bucket, session) = entries[i];
                let Some(s) = session else {
                    ui.allocate_ui_with_layout(
                        Vec2::new(ui.available_width(), h),
                        egui::Layout::left_to_right(egui::Align::Center),
                        |ui| {
                            ui.set_min_height(h);
                            ds::section_label(ui, group_labels()[bucket]);
                        },
                    );
                    continue;
                };
                let key = s.key();
                let note = self.notes.as_ref().and_then(|n| n.get(s));
                let prefix = if note.is_some_and(|n| n.pinned) {
                    "↑ "
                } else if note.is_some_and(|n| n.favorite) {
                    "★ "
                } else {
                    ""
                };
                let title = if private {
                    t("ui.sessions").into()
                } else {
                    format!("{prefix}{}", title(s, note).replace(['\r', '\n'], " "))
                };
                let age = s
                    .last_activity
                    .map(|ts| match (now - ts).num_minutes() {
                        ..=0 => t("sx.now").to_owned(),
                        n @ 1..60 => tr!("sx.min", n = n),
                        n @ 60..1440 => tr!("sx.hour", n = n / 60),
                        _ => ts.with_timezone(&Local).format("%d/%m").to_string(),
                    })
                    .unwrap_or_default();
                let mut second = s.tool.display_name().to_owned();
                if !private {
                    if let Some(origin) = &s.origin {
                        second.push_str(&format!(" · WSL {origin}"));
                    }
                    second.push_str(&format!(", {}", project_text(s)));
                }
                let p = ds::palette(ui);
                let ink = if s.activity.attention() || s.activity == sessions::Activity::Interrupted
                {
                    p.warning
                } else if s.tab() == SessionTab::Working {
                    p.active_dot
                } else {
                    p.text_muted
                };
                let (rect, _) = ui
                    .allocate_exact_size(Vec2::new(ui.available_width(), h), egui::Sense::hover());
                let mut row = ui.new_child(
                    egui::UiBuilder::new()
                        .id_salt(&key)
                        .max_rect(rect)
                        .layout(egui::Layout::left_to_right(egui::Align::Center)),
                );
                let focus = row.id().with("focused");
                let mut checked = self.checked.contains(&key);
                let show = !private
                    && (!self.checked.is_empty()
                        || ui.rect_contains_pointer(rect)
                        || ui.data(|d| d.get_temp::<bool>(focus).unwrap_or_default()));
                let mut focused = false;
                if show {
                    let check = crate::ui_theme::check(&mut row, &mut checked, "")
                        .on_hover_text(t("sx.batch"));
                    check.widget_info(|| {
                        egui::WidgetInfo::selected(
                            egui::WidgetType::Checkbox,
                            true,
                            checked,
                            t("sx.batch"),
                        )
                    });
                    focused = check.has_focus();
                    if check.changed() {
                        if checked {
                            self.checked.insert(key.clone());
                        } else {
                            self.checked.remove(&key);
                        }
                    }
                }
                let state = match s.activity {
                    sessions::Activity::Tool if s.status == SessionStatus::Running => {
                        s.status.label()
                    }
                    _ => s.activity.label(s.status),
                };
                let r = ds::state_row(
                    &mut row,
                    selected == Some(&key),
                    &title,
                    &age,
                    &second,
                    state,
                    ink,
                );
                focused |= r.has_focus();
                ui.data_mut(|d| d.insert_temp(focus, focused));
                if r.clicked() {
                    self.detail_open = true;
                    select = Some(key);
                }
                let mut tip = format!(
                    "{title}\n{second} · {state} · {}",
                    crate::numbers::integer(s.tokens.effective_total())
                );
                if !private && let Some(note) = note {
                    tip.push_str(&format!("\n{}", note.tags));
                }
                if let Some(label) = s.execution_label(private, now) {
                    tip.push_str(&format!("\n{label}"));
                }
                r.on_hover_text(tip);
            }
        });
        select
    }
}
