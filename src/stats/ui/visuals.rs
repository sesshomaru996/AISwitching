use super::*;
use crate::ui_theme::{self, segment};

enum Action {
    Sessions(HashSet<u64>),
    Account(Uuid),
    Filter(usize, String),
}

impl Dashboard {
    pub fn title(&self) -> String {
        match self.filter.span {
            1 => translate("p4.days7").into(),
            2 => translate("p4.days30").into(),
            3 => translate("p4.days90").into(),
            i => format!("{} · {}", translate("main.stats"), period_names()[i]),
        }
    }
    pub fn history_width(&self) -> f32 {
        if self.back.is_empty() { 0. } else { 120. }
    }
    pub fn inline_toolbar(&self, ui: &Ui) -> bool {
        ui.ctx().screen_rect().width() >= 1180. + self.history_width()
    }
    pub fn toolbar(&mut self, ui: &mut Ui, core: &Arc<Mutex<AppCore>>) {
        let mut f = self.filter.clone();

        ui.horizontal_wrapped(|ui| {
            if !self.back.is_empty() && ui_theme::button(ui, translate("stats.back")).clicked() {
                (f, self.page) = self.back.pop().unwrap();
                self.filter = f.clone();
            }
            let names = period_names();
            ui_theme::combo("period")
                .selected_text(names[f.span])
                .show_ui(ui, |ui| {
                    for i in [0, 1, 2, 6, 3, 4, 5] {
                        if ui.selectable_value(&mut f.span, i, names[i]).clicked() {
                            f.by = usize::from(i != 0);
                        }
                    }
                });
            dimension(ui, &mut f, &self.data, self.privacy, 0);
            if ui_theme::button(ui, translate("stats.budgets")).clicked() {
                self.page = 7;
            }
            if !self.privacy && self.page != 7 {
                if ui_theme::button(ui, &tr!("stats.export", ext = "CSV")).clicked() {
                    self.export = Some("CSV");
                }
                ui.menu_button("▾", |ui| {
                    if ui_theme::button(ui, &tr!("stats.export", ext = "JSON")).clicked() {
                        self.export = Some("JSON");
                        ui.close_menu();
                    }
                });
            }
            ui.menu_button(translate("seven.filter"), |ui| {
                ui.set_width(310.);
                filter_bar(ui, &mut f, &self.data, self.privacy);
                ui.separator();
                ui.horizontal_wrapped(|ui| {
                    if ui
                        .add_enabled(
                            self.rx.is_none(),
                            ui_theme::button_widget(translate("stats.refresh")),
                        )
                        .clicked()
                    {
                        self.start(core);
                    }
                    if ui_theme::button(ui, translate("desk.pricing")).clicked() {
                        self.prices_open = true;
                        ui.close_menu();
                    }
                });
            });
        });
        self.navigate(f);
    }
    pub fn show(&mut self, ui: &mut Ui, core: &Arc<Mutex<AppCore>>) {
        egui::ScrollArea::vertical()
            .id_salt(("analytics", self.page))
            .auto_shrink([false, false])
            .show(ui, |ui| self.content(ui, core));
    }
    fn content(&mut self, ui: &mut Ui, core: &Arc<Mutex<AppCore>>) {
        if !self.inline_toolbar(ui) {
            self.toolbar(ui, core);
        }
        let f = &mut self.filter;
        if f.span == 5 {
            ui.horizontal_wrapped(|ui| {
                for s in &mut f.dates {
                    ui.add(
                        ui_theme::input(ui, s)
                            .desired_width(116.)
                            .hint_text(translate("stats.date_hint")),
                    );
                }
            });
        }
        if self.rx.is_some() {
            ui_theme::loading_state(ui);
        }
        if !self.privacy && !self.status.is_empty() {
            ui.small(&self.status);
        }
        ui_theme::tabs(
            ui,
            &mut self.page,
            &[
                translate("stats.overview"),
                translate("stats.model"),
                translate("stats.project"),
                translate("stats.profile"),
                translate("stats.tool"),
                translate("stats.activity"),
                translate("stats.sessions"),
                translate("stats.budgets"),
                translate("stats.detail"),
            ],
        );
        let export = self.export.take();
        if self.page == 7 {
            panel(ui, translate("stats.budgets"), |ui| {
                self.budgets.show(ui, &self.data, self.privacy)
            });
            return;
        }
        let today = Local::now().date_naive();
        let Some(range) = self.filter.range(today) else {
            ui.colored_label(ui.visuals().error_fg_color, translate("stats.date_error"));
            return;
        };
        let key = (
            self.filter.clone(),
            today,
            core.lock().unwrap().settings.prices.clone(),
        );
        if self.cached.as_ref() != Some(&key) {
            self.report = Report::build(
                &self.data,
                &self.filter,
                |model, n| self.pricing.price(&key.2, model, n),
                range,
            );
            self.cached = Some(key);
        }
        let r = &self.report;
        let mut action = None;
        if self.privacy {
            ui.small(translate("stats.private"));
        } else if let Some(ext) = export {
            let path = self.root.join(format!(
                "stats-{}.{}",
                Local::now().format("%Y%m%d-%H%M%S-%f"),
                ext.to_lowercase()
            ));
            self.status = match r
                .bytes(ext == "JSON")
                .and_then(|b| fsutil::atomic_write(&path, &b))
            {
                Ok(()) => tr!("stats.saved", path = path.display()),
                Err(e) => tr!("stats.export_error", error = e),
            };
        }
        if r.total.sessions.is_empty() {
            ui.label(if self.rx.is_some() {
                translate("stats.search")
            } else {
                translate("stats.empty")
            });
            return;
        }
        let mut metric = self.metric;
        let mut by = self.filter.by;
        let mut desc = self.desc;
        if self.page == 0 {
            kpis(ui, r, &mut metric);
            if by == 1 {
                daily(ui, r, metric, range, &mut action);
            } else {
                trend_card(ui, r, metric, self.privacy, &mut action);
            }
            ui.add_space(16.);
            if ui.available_width() >= 800. {
                ui.spacing_mut().item_spacing.x = 40.;
                ui.columns(2, |cols| {
                    ranks(&mut cols[0], r, 0, self.privacy, &mut action);
                    ranks(&mut cols[1], r, 3, self.privacy, &mut action);
                });
                ui.spacing_mut().item_spacing.x = ui_theme::SM;
            } else {
                for dim in [0, 3] {
                    ranks(ui, r, dim, self.privacy, &mut action);
                }
            }
            ui.small(translate("stats.not_bill"));
        }
        ui.label(ui_theme::mono(tr!("stats.range", start = range.0, end = range.1)).small());
        totals(ui, r, &mut action);
        ui.horizontal_wrapped(|ui| {
            select(ui, translate("stats.chart"), &mut metric, &metrics());
            select(
                ui,
                translate("stats.group"),
                &mut by,
                &[
                    translate("stats.hour"),
                    translate("stats.day"),
                    translate("stats.week"),
                    translate("stats.month"),
                    translate("stats.year"),
                ],
            );
            if self.page != 5 {
                segment(ui, &mut desc, true, translate("stats.desc"));
                segment(ui, &mut desc, false, translate("stats.asc"));
            }
        });
        match self.page {
            0 => {}
            8 => {
                trend_card(ui, r, metric, self.privacy, &mut action);
                if ui.available_width() >= 770. {
                    ui.columns(2, |cols| {
                        panel(&mut cols[0], translate("stats.composition"), |ui| {
                            composition(ui, &r.total.n)
                        });
                        panel(&mut cols[1], translate("stats.insights"), |ui| {
                            insights(ui, r, self.privacy, &mut action)
                        });
                    });
                } else {
                    panel(ui, translate("stats.composition"), |ui| {
                        composition(ui, &r.total.n)
                    });
                    panel(ui, translate("stats.insights"), |ui| {
                        insights(ui, r, self.privacy, &mut action)
                    });
                }
                let count = if ui.available_width() >= 1020. { 3 } else { 1 };
                for group in [2, 3, 0].chunks(count) {
                    ui.columns(group.len(), |cols| {
                        for (col, dim) in cols.iter_mut().zip(group) {
                            self.ranking(col, *dim, core, &mut action);
                        }
                    });
                }
            }
            5 => panel(ui, translate("stats.activity"), |ui| {
                activity(ui, r, self.metric, range, &mut action)
            }),
            6 => panel(ui, translate("stats.sessions"), |ui| {
                self.session_list(ui, &mut action)
            }),
            _ => {
                self.ranking(ui, [2, 3, 1, 0][self.page - 1], core, &mut action);
                trend_card(ui, r, metric, self.privacy, &mut action);
            }
        }
        if !self.privacy {
            crate::ui_theme::section(ui, "marks", &tr!("stats.marks", count = integer(r.marks.len())), "", false, |ui| {
                for (_, s) in &r.marks {
                    ui.label(s);
                }
            });
        }
        crate::ui_theme::section(ui, translate("stats.notes"), translate("stats.notes"), "", false, |ui| {
            ui.label(
                crate::ui_theme::mono(tr!(
                    "stats.avg",
                    seconds = integer(r.total.n.seconds / r.total.sessions.len().max(1) as u64)
                ))
                .small(),
            );
            ui.small(translate("stats.agy_note"));
            ui.small(translate("stats.estimate"));
        });
        self.metric = metric;
        self.filter.by = by;
        self.desc = desc;
        match action {
            Some(Action::Sessions(ids)) => {
                self.open_sessions = Some(
                    ids.iter()
                        .filter_map(|id| self.data.paths.get(id).cloned())
                        .collect(),
                );
            }
            Some(Action::Account(id)) => self.open_account = Some(id),
            Some(Action::Filter(i, name)) => {
                let mut f = self.filter.clone();
                f.selected[i] = name;
                if i == 1 {
                    f.profile = None;
                }
                self.navigate(f);
                self.page = 0;
            }
            None => {}
        }
    }

    fn ranking(&self, ui: &mut Ui, dim: usize, core: &Arc<Mutex<AppCore>>, action: &mut Option<Action>) {
        let r = &self.report;
        let m = self.metric;
        let mut rows: Vec<_> = r.details[dim].iter().collect();
        sort(&mut rows, m, self.desc);
        if self.page == 0 {
            rows.truncate(5);
        }
        let title = format!("{}  ·  {}", dimensions()[dim], metrics()[m]);
        panel(ui, &title, |ui| {
            let max = rows.iter().filter_map(|(_, s)| s.value(m)).fold(0., f64::max);
            let count = rows.len();
            for (name, s) in &rows[paginate(ui, ("rank", dim), count, 15)] {
                let label = display(name, self.privacy && dim != 0);
                ui.push_id((dim, *name), |ui| {
                    ui.horizontal_wrapped(|ui| {
                        if ui.add(egui::Label::new(egui::RichText::new(&label).color(ui.visuals().hyperlink_color)).truncate().sense(egui::Sense::click())).on_hover_text(&label).clicked() {
                            *action = Some(Action::Filter(dim, (*name).clone()));
                        }
                        sessions_link(ui, s, action);
                        if dim == 1 {
                            if let Some(&id) = self.data.ids.get(*name) {
                                ui.small(translate("stats.estimated"));
                                ui.label(crate::ui_theme::mono(r.last[*name].format("%d/%m %H:%M").to_string()).small());
                                let c = core.lock().unwrap();
                                if let Some(p) = c.vault.profiles().iter().find(|p| p.id == id) {
                                    if let Some(entry) = c.quotas.get(p.provider, id)
                                        && let Some(w) = entry.window()
                                    {
                                        ui.label(crate::ui_theme::mono(format!(
                                            "{} {:.0}% · {}",
                                            crate::i18n::relocalize(&w.label),
                                            w.remaining_percent,
                                            entry.age(Utc::now())
                                        )).small());
                                    }
                                    if crate::ui_theme::button(ui, translate("stats.open_account")).clicked() {
                                        *action = Some(Action::Account(id));
                                    }
                                }
                            }
                        }
                    });
                    let share = match (s.value(m), r.total.value(m)) {
                        (Some(n), Some(t)) if t > 0. => format!("  ·  {:.1}%", n / t * 100.),
                        _ => String::new(),
                    };
                    let fraction = s.value(m).unwrap_or(0.) / max.max(f64::EPSILON);
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        ui.label(crate::ui_theme::mono(s.label(m)));
                        ui.label(crate::ui_theme::mono(share).small());
                    });
                    ui.add(egui::ProgressBar::new(fraction as f32).desired_height(6.).fill(chart_color(ui)));
                    if self.page != 0 {
                        crate::ui_theme::section(ui, translate("stats.detail"), translate("stats.detail"), "", false, |ui| details(ui, s));
                    }
                    ui.add_space(5.);
                });
            }
        });
    }

    fn session_list(&self, ui: &mut Ui, action: &mut Option<Action>) {
        let mut rows: Vec<_> = self.report.sessions.iter().collect();
        sort(&mut rows, self.metric, self.desc);
        for (id, sum) in &rows[paginate(ui, "session_rows", rows.len(), 15)] {
            let Some(path) = self.data.paths.get(*id) else { continue };
            let project =
                self.data.rows_by_session.get(*id).and_then(|rows| self.data.rows[rows.clone()].last());
            let name = if self.privacy {
                format!("#{:06x}", **id & 0xffffff)
            } else {
                let stem = path.file_stem().unwrap_or_default().to_string_lossy();
                format!("{} · {}", project.map_or("—", |row| row.key[3].as_str()), stem)
            };
            ui.separator();
            ui.horizontal_wrapped(|ui| {
                if ui.link(name).clicked() {
                    *action = Some(Action::Sessions(sum.sessions.clone()));
                }
                if self.report.mixed.contains(*id) {
                    ui.small(translate("stats.mixed"));
                } else if let Some(row) = project {
                    if self.data.ids.contains_key(&row.key[1]) {
                        ui.label(crate::ui_theme::mono(format!(
                            "{} · {}",
                            display(&row.key[1], self.privacy),
                            translate("stats.estimated")
                        )).small());
                    } else {
                        ui.small(translate("stats.unknown"));
                    }
                }
            });
            ui_theme::key_value(ui, metrics()[self.metric], &sum.label(self.metric));
            ui.push_id(id, |ui| crate::ui_theme::section(ui, translate("stats.detail"), translate("stats.detail"), "", false, |ui| details(ui, sum)));
        }
    }
}

fn sort<K: Ord>(rows: &mut [(&K, &Sum)], metric: usize, desc: bool) {
    rows.sort_by(|(a, x), (b, y)| match (x.value(metric), y.value(metric)) {
        (Some(m), Some(n)) => {
            if desc {
                n.total_cmp(&m)
            } else {
                m.total_cmp(&n)
            }
        }
        (Some(_), None) => std::cmp::Ordering::Less,
        (None, Some(_)) => std::cmp::Ordering::Greater,
        (None, None) => a.cmp(b),
    });
}

fn display(name: &str, masked: bool) -> String {
    if masked { format!("#{:06x}", fingerprint(name) & 0xffffff) } else { name.to_owned() }
}

fn paginate(ui: &mut Ui, id: impl std::hash::Hash, count: usize, size: usize) -> std::ops::Range<usize> {
    if count <= size {
        return 0..count;
    }
    let id = ui.id().with(id);
    let pages = count.div_ceil(size);
    let mut page = ui.data(|d| d.get_temp::<usize>(id)).unwrap_or(0).min(pages - 1);
    ui.horizontal(|ui| {
        if ui.add_enabled(page > 0, crate::ui_theme::button_widget("←")).clicked() {
            page -= 1;
        }
        ui.label(crate::ui_theme::mono(format!("{} / {}", integer(page + 1), integer(pages))));
        if ui.add_enabled(page + 1 < pages, crate::ui_theme::button_widget("→")).clicked() {
            page += 1;
        }
    });
    ui.data_mut(|d| d.insert_temp(id, page));
    page * size..((page + 1) * size).min(count)
}

fn period_names() -> [&'static str; 7] {
    [
        "stats.today",
        "stats.days7",
        "stats.days30",
        "stats.days90",
        "stats.this_year",
        "stats.custom",
        "stats.this_month",
    ]
    .map(translate)
}
fn dimension(ui: &mut Ui, f: &mut Filter, d: &Data, privacy: bool, i: usize) {
    let s = &mut f.selected[i];
    let profile = f.profile.filter(|_| i == 1);
    let selected = profile
        .and_then(|id| {
            d.ids
                .iter()
                .find(|(_, v)| **v == id)
                .map(|(k, _)| k.as_str())
        })
        .unwrap_or(s);
    let text = if selected.is_empty() {
        if i == 0 {
            translate("stats.all_tools").into()
        } else {
            dimensions()[i].to_string()
        }
    } else {
        display(selected, privacy && i != 0)
    };
    crate::ui_theme::combo(("filters", i))
        .selected_text(text)
        .width(126.)
        .truncate()
        .show_ui(ui, |ui| {
            if ui
                .selectable_label(
                    s.is_empty() && profile.is_none(),
                    tr!("stats.all", dimension = dimensions()[i]),
                )
                .clicked()
            {
                s.clear();
                if i == 1 {
                    f.profile = None;
                }
            }
            for v in &d.choices[i] {
                if ui
                    .selectable_label(
                        s == v || profile.is_some_and(|id| d.ids.get(v) == Some(&id)),
                        display(v, privacy && i != 0),
                    )
                    .clicked()
                {
                    s.clone_from(v);
                    if i == 1 {
                        f.profile = None;
                    }
                }
            }
        });
}
fn filter_bar(ui: &mut Ui, f: &mut Filter, d: &Data, privacy: bool) {
    ui.horizontal_wrapped(|ui| {
        for i in 1..4 {
            dimension(ui, f, d, privacy, i);
        }
        if f.session.is_some()
            && crate::ui_theme::button(ui, translate("stats.one_session")).clicked()
        {
            f.session = None;
        }
        if crate::ui_theme::button(ui, translate("ui.clear_filters")).clicked() {
            *f = default_filter();
        }
    });
}

fn sessions_link(ui: &mut Ui, sum: &Sum, action: &mut Option<Action>) {
    if crate::ui_theme::button(ui, format!("{} {} ↗", integer(sum.sessions.len()), translate("stats.sessions"))).clicked() {
        *action = Some(Action::Sessions(sum.sessions.clone()));
    }
}

fn details(ui: &mut Ui, sum: &Sum) {
    for (i, label) in metrics().iter().enumerate() {
        ui_theme::key_value(ui, label, &sum.label(i));
    }
}

#[cfg(test)]
#[test]
fn shots_statistics_details() {
    let ctx = ui_theme::test_context();
    let mut sum = Sum::default();
    sum.n.read = 56_721_668;
    sum.n.output = 219_901;
    sum.n.input = 1_148_959;
    sum.cost = 10.7432;
    for width in [1400., 820., 820. / 1.5] {
        let out = ctx.run(egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(width, 720.))),
            ..Default::default()
        }, |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| details(ui, &sum));
        });
        for value in ["219,901", "56,721,668", "58,090,528", "10.7432 USD"] {
            assert!(out.shapes.iter().any(|shape| matches!(&shape.shape,
                egui::Shape::Text(text) if text.galley.text() == value
                    && !text.galley.elided && text.galley.rect.right() + text.pos.x <= width + 0.5)), "{value} at {width}");
        }
    }
}

fn delta(current: Option<f64>, previous: Option<f64>) -> String {
    match (current, previous) {
        (Some(a), Some(b)) if b > 0. => format!("{:+.1}%", (a / b - 1.) * 100.),
        _ => "—".into(),
    }
}

fn panel(ui: &mut Ui, title: &str, content: impl FnOnce(&mut Ui)) {
    ui_theme::section_label(ui, title);
    ui.scope(|ui| {
        ui.spacing_mut().item_spacing.y = 5.;
        content(ui);
    });
}

fn chart_color(ui: &Ui) -> Color32 {
    let p = ui_theme::palette(ui);
    p.bar_active
}

fn kpis(ui: &mut Ui, r: &Report, metric: &mut usize) {
    let columns = if ui.available_width() < 520. { 1 } else { 3 };
    for row in [TOKENS, 0, COST].chunks(columns) {
        ui.columns(columns, |cols| {
            for (col, &i) in cols.iter_mut().zip(row) {
                let selected = *metric == i;
                let p = ui_theme::palette(col);
                let accent = if p.dark { p.text_strong } else { p.accent };
                let frame = egui::Frame::NONE
                    .corner_radius(ui_theme::RADIUS)
                    .inner_margin(egui::Margin::symmetric(16,14))
                    .fill(if selected {
                        p.row_selected
                    } else {
                        egui::Color32::TRANSPARENT
                    });
                let rect = frame
                    .show(col, |ui| {
                        ui.set_width(ui.available_width());
                        ui.spacing_mut().item_spacing.y = 4.;
                        ui.add(
                            egui::Label::new(egui::RichText::new(metrics()[i]).color(p.text))
                                .truncate(),
                        );
                        // Exact while it fits; the compact form is the fallback.
                        let fits = |ui: &egui::Ui, text: String| {
                            let text: egui::WidgetText = ui_theme::semibold(text).size(34.).into();
                            text.into_galley(ui, Some(egui::TextWrapMode::Extend), f32::INFINITY, egui::TextStyle::Body)
                                .size().x <= ui.available_width()
                        };
                        let exact = i == TOKENS && fits(ui, r.total.label(i));
                        let show = |sum: &Sum| if exact { sum.label(i) } else { sum.short(i) };
                        let text = ui_theme::semibold(show(&r.total)).size(34.);
                        ui.add(
                            egui::Label::new(if selected { text.color(accent) } else { text })
                                .truncate(),
                        );
                        let comparison = if r.total.value(i).is_none() {
                            translate("stats.missing_rates").to_owned()
                        } else if r.prior.value(i).is_none() {
                            translate("stats.no_prior").to_owned()
                        } else {
                            format!(
                                "{}   ·   {}",
                                tr!("p4.period", value = show(&r.prior)),
                                delta(r.total.value(i), r.prior.value(i))
                            )
                        };
                        ui.add(
                            egui::Label::new(
                                egui::RichText::new(comparison)
                                    .size(14.)
                                    .color(p.text_muted),
                            )
                            .truncate(),
                        );
                    })
                    .response
                    .rect;
                let response = col
                    .interact(rect, col.id().with(("metric", i)), egui::Sense::click())
                    .on_hover_cursor(egui::CursorIcon::PointingHand)
                    .on_hover_text(format!(
                        "{}: {}\n{}: {}\n{}",
                        metrics()[i],
                        r.total.label(i),
                        translate("stats.previous"),
                        r.prior.label(i),
                        translate("stats.card_hint")
                    ));
                response.widget_info(|| {
                    egui::WidgetInfo::selected(
                        egui::WidgetType::Button,
                        true,
                        selected,
                        format!("{}: {} · {}: {}", metrics()[i], r.total.label(i),
                            translate("stats.previous"), r.prior.label(i)),
                    )
                });
                if response.clicked() {
                    *metric = i;
                }
            }
        });
    }
}

fn totals(ui: &mut Ui, r: &Report, action: &mut Option<Action>) {
    ui.horizontal_wrapped(|ui| {
        sessions_link(ui, &r.total, action);
        ui.small(translate("stats.comparison"));
        if r.total.n.tokens() > 0 {
            ui.label(
                crate::ui_theme::mono(tr!(
                    "stats.coverage",
                    value = format!(
                        "{:.1}",
                        r.total.priced as f64 / r.total.n.tokens() as f64 * 100.
                    )
                ))
                .small(),
            );
        }
    });
    crate::ui_theme::section(ui, translate("stats.detail"), translate("stats.detail"), "", false, |ui| details(ui, &r.total));
}

fn daily(
    ui: &mut Ui,
    r: &Report,
    m: usize,
    range: (NaiveDate, NaiveDate),
    action: &mut Option<Action>,
) {
    let p = ui_theme::palette(ui);
    let days = (range.1 - range.0).num_days() as usize + 1;

    let height = if ui.ctx().screen_rect().height() < 620. {
        196.
    } else {
        246.
    };
    let (rect, response) = ui.allocate_exact_size(
        egui::vec2(ui.available_width(), height),
        egui::Sense::click(),
    );
    let cols = days.min((rect.width() / 3.).max(1.) as usize);
    let step = rect.width() / cols as f32;
    let skip = (76. / step).ceil() as usize;
    let bottom = rect.bottom() - 26.;
    ui.painter().hline(rect.x_range(), bottom, (1., p.divider));
    // Keep one day per column until columns would be narrower than three pixels.
    let mut sums: Vec<Sum> = (0..cols).map(|_| Sum::default()).collect();
    for (date, sum) in &r.days {
        let dst = &mut sums[(*date - range.0).num_days() as usize * cols / days];
        dst.sessions.extend(&sum.sessions);
        dst.n.add(sum.n);
        dst.cost += sum.cost;
        dst.unknown |= sum.unknown;
    }
    let max = sums.iter().filter_map(|v| v.value(m)).fold(0., f64::max);
    let selected = ui
        .data(|d| d.get_temp::<NaiveDate>(response.id))
        .filter(|d| (range.0..=range.1).contains(d))
        .unwrap_or(range.1);
    for (i, sum) in sums.iter().enumerate() {
        let date = range.0 + Duration::days((i * days).div_ceil(cols) as i64);
        let x = rect.left() + (i as f32 + 0.5) * step;
        let hover = response
            .hover_pos()
            .is_some_and(|pos| (pos.x - x).abs() < step / 2.);
        let highlighted = if let Some(pos) = response.hover_pos() {
            ((pos.x - rect.left()) / step) as usize == i
        } else {
            i == (selected - range.0).num_days() as usize * cols / days
        };
        let color = if highlighted { p.accent } else { p.bar_active };
        let h = (height - 66.) * (sum.value(m).unwrap_or_default() / max.max(f64::EPSILON)) as f32;
        let w = (step * 0.7).min(44.);
        ui.painter().rect_filled(
            egui::Rect::from_min_size(egui::pos2(x - w / 2., bottom - h), egui::vec2(w, h)),
            4.,
            color,
        );
        if i % skip == 0 {
            let x = x.clamp(rect.left() + 28., rect.right() - 28.);
            for (y, text) in [
                (bottom + 15., date.format("%d/%m").to_string()),
                (bottom - h - 13., sum.short(m)),
            ] {
                ui.painter().text(
                    egui::pos2(x, y),
                    egui::Align2::CENTER_CENTER,
                    text,
                    egui::FontId::new(13., ui_theme::named("mono-medium")),
                    if highlighted { p.text } else { p.text_muted },
                );
            }
        }
        if highlighted || hover {
            let end = range.0 + Duration::days((((i + 1) * days).div_ceil(cols) - 1) as i64);
            let period = if date == end {
                date.to_string()
            } else {
                format!("{date} – {end}")
            };
            let exact = format!("{period} · {}", sum.label(m));
            response.widget_info(|| egui::WidgetInfo::labeled(egui::WidgetType::Button, true, &exact));
            response.clone().on_hover_text(exact);
            if response.clicked() {
                ui.data_mut(|d| d.insert_temp(response.id, date));
                if !sum.sessions.is_empty() {
                    *action = Some(Action::Sessions(sum.sessions.clone()));
                }
            }
        }
    }
}

fn ranks(ui: &mut Ui, r: &Report, dim: usize, private: bool, action: &mut Option<Action>) {
    let p = ui_theme::palette(ui);
    ui_theme::section_label(
        ui,
        translate(if dim == 0 { "p4.tool" } else { "p4.project" }),
    );
    let mut rows: Vec<_> = r.details[dim].iter().collect();
    sort(&mut rows, TOKENS, true);
    let total = r.total.n.tokens().max(1);
    for (name, sum) in rows.into_iter().take(5) {
        let (rect, response) =
            ui.allocate_exact_size(egui::vec2(ui.available_width(), 38.), egui::Sense::click());
        ui.painter()
            .hline(rect.x_range(), rect.top() - 4., (1., p.border));
        let mut label = rect;
        let exact = sum.label(TOKENS);
        let font = egui::FontId::monospace(14.);
        let width = ui.painter().layout_no_wrap(exact.clone(), font.clone(), p.text).size().x;
        let value = if width + 120. <= rect.width() { exact.clone() } else { sum.short(TOKENS) };
        let right = rect.right() - width.min((rect.width() - 120.).max(72.)) - 14.;
        let bar_width = (right - rect.left() - 94.).clamp(0., 120.);
        label.set_right(right - bar_width - 14.);
        let tip = format!("{} · {exact}", display(name, private && dim != 0));
        response.widget_info(|| egui::WidgetInfo::labeled(egui::WidgetType::Button, true, &tip));
        let response = response.on_hover_text(tip);
        ui_theme::cell(
            ui,
            label,
            &display(name, private && dim != 0),
            egui::FontId::proportional(14.),
            p.text,
            egui::Align2::LEFT_CENTER,
        );
        let mut bar = egui::Rect::from_min_size(
            egui::pos2(label.right() + 14., rect.center().y - 4.),
            egui::vec2(bar_width, 8.),
        );
        ui.painter().rect_filled(bar, 4., p.border);
        bar.set_width(bar_width * sum.n.tokens() as f32 / total as f32);
        ui.painter().rect_filled(bar, 4., p.bar_active);
        ui.painter().text(
            rect.right_center(),
            egui::Align2::RIGHT_CENTER,
            value,
            font,
            p.text,
        );
        if response.clicked() {
            *action = Some(Action::Filter(dim, name.clone()));
        }
    }
}
fn composition(ui: &mut Ui, n: &Counts) {
    if n.tokens() == 0 {
        ui.small(translate("stats.no_tokens"));
        return;
    }
    let (bar, _) = ui.allocate_exact_size(egui::vec2(ui.available_width(), 16.), egui::Sense::hover());
    let mut x = bar.left();
    for (m, value, color) in [
        (3, n.input, chart_color(ui)),
        (4, n.output, ui_theme::palette(ui).chart(0)),
        (5, n.read, ui_theme::palette(ui).chart(1)),
        (6, n.write, ui_theme::palette(ui).chart(2)),
    ] {
        let share = value as f32 / n.tokens() as f32;
        let width = bar.width() * share;
        if width > 0. {
            ui.painter().rect_filled(egui::Rect::from_min_size(egui::pos2(x, bar.top()),
                egui::vec2(width, bar.height())), 2., color);
        }
        x += width;
        ui.horizontal(|ui| {
            ui.colored_label(color, "●");
            ui.label(metrics()[m]);
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                ui.label(crate::ui_theme::mono(format!("{:.1}%", share * 100.)));
                ui.label(crate::ui_theme::mono(integer(value)).small());
            });
        });
    }
}

fn efficiency(ui: &mut Ui, r: &Report) {
    let n = r.total.n;
    let input = n.input + n.read + n.write;
    let sessions = r.total.sessions.len() as f64;
    ui.horizontal_wrapped(|ui| {
        if input > 0 {
            ui.label(crate::ui_theme::mono(tr!("stats.cache_hit", rate = format!("{:.1}", 100. * n.read as f64 / input as f64))));
            if let Some(delta) = r.cache_savings() {
                ui.label(crate::ui_theme::mono(tr!("stats.cache_delta", amount = decimal(delta, 4))));
            }
        }
        ui.label(crate::ui_theme::mono(tr!("stats.per_session", tokens = integer(n.tokens() / sessions as u64),
            cost = r.total.value(COST).map_or_else(|| "—".into(), |usd| format!("${}", decimal(usd / sessions, 4))))));
    });
}

fn insights(ui: &mut Ui, r: &Report, privacy: bool, action: &mut Option<Action>) {
    efficiency(ui, r);
    ui.separator();
    if let Some((h, _)) =
        r.active_hours.iter().enumerate().max_by_key(|(_, n)| **n).filter(|(_, n)| **n > 0)
    {
        ui.label(crate::ui_theme::mono(tr!("stats.active_hour", hour = format!("{h:02}"))));
    }
    let total = r.total.n.tokens();
    if total == 0 {
        ui.small(translate("stats.no_tokens"));
        return;
    }
    if !r.prior.sessions.is_empty() && total > r.prior.n.tokens() {
        if let Some((name, change)) = r.details[3]
            .iter()
            .map(|(k, v)| (k, v.n.tokens().saturating_sub(*r.previous_projects.get(k).unwrap_or(&0))))
            .max_by_key(|(_, change)| *change)
            .filter(|(_, change)| *change > 0)
        {
            if ui
                .link(tr!("stats.growth", name = display(name, privacy), tokens = integer(change)))
                .clicked()
            {
                *action = Some(Action::Filter(3, name.clone()));
            }
        }
    }
    if let Some(sum) = r.sessions.values().max_by_key(|s| s.n.tokens()) {
        ui.horizontal_wrapped(|ui| {
            ui.label(crate::ui_theme::mono(tr!(
                "stats.largest",
                share = format!("{:.1}", sum.n.tokens() as f64 * 100. / total as f64)
            )));
            sessions_link(ui, sum, action);
        });
    }
    if let Some(unknown) = r.details[1].get(translate("stats.unknown")) {
        ui.horizontal_wrapped(|ui| {
            ui.label(crate::ui_theme::mono(tr!(
                "stats.unassigned",
                share = format!("{:.1}", unknown.n.tokens() as f64 * 100. / total as f64)
            )));
            sessions_link(ui, unknown, action);
        });
    }
    if !r.mixed.is_empty() && ui.link(tr!("stats.mixed_count", count = integer(r.mixed.len()))).clicked() {
        *action = Some(Action::Sessions(r.mixed.clone()));
    }
    if r.prior.n.tokens() > 0 {
        ui.label(crate::ui_theme::mono(tr!(
            "stats.cache_ratio",
            now = format!("{:.1}", 100. * r.total.n.read as f64 / total as f64),
            previous = format!("{:.1}", 100. * r.prior.n.read as f64 / r.prior.n.tokens() as f64)
        )).small());
    }
}

fn trend_card(ui: &mut Ui, r: &Report, m: usize, privacy: bool, action: &mut Option<Action>) {
    let title = format!("{}  ·  {}", translate("stats.trend"), metrics()[m]);
    panel(ui, &title, |ui| trend(ui, r, m, privacy, action));
}

fn trend(ui: &mut Ui, r: &Report, m: usize, privacy: bool, action: &mut Option<Action>) {
    let p = ui_theme::palette(ui);
    let current = chart_color(ui);
    let keys: BTreeSet<_> = r.series.keys().chain(r.prior_series.keys()).collect();
    let keys: Vec<_> = keys.into_iter().collect();
    let limit = (ui.available_width() / 14.).clamp(10., 60.) as usize;
    ui.horizontal_wrapped(|ui| {
        for (color, label) in [(p.text_muted, "stats.previous"), (current, "stats.current")] {
            let (swatch, _) = ui.allocate_exact_size(egui::vec2(10., 10.), egui::Sense::hover());
            ui.painter().rect_filled(swatch, 2., color);
            ui.label(translate(label));
        }
        ui.label(egui::RichText::new(translate("stats.trend_help")).size(12.).color(p.text_muted));
    });
    let window = paginate(ui, "periods", keys.len(), limit);
    // Page one shows the most recent periods.
    let keys = &keys[keys.len() - window.end..keys.len() - window.start];
    let max = keys
        .iter()
        .flat_map(|key| [r.series.get(*key), r.prior_series.get(*key)])
        .flatten()
        .filter_map(|s| s.value(m))
        .fold(0., f64::max);
    if max <= 0. {
        ui.small(translate("stats.no_metric"));
        return;
    }
    ui.label(crate::ui_theme::mono(tr!(
        "stats.peak",
        peak = if m == COST {
            format!("USD {}", decimal(max, 3))
        } else if m == 8 {
            format!("{}s", integer(max as u64))
        } else {
            integer(max as u64)
        }
    )).small());
    let (area, resp) = ui.allocate_exact_size(egui::vec2(ui.available_width(), 190.), egui::Sense::click());
    resp.widget_info(|| egui::WidgetInfo::labeled(egui::WidgetType::Button, true, translate("stats.trend")));
    let rect = area.shrink2(egui::vec2(0., 12.));
    for tick in 0..=4 {
        ui.painter().hline(rect.x_range(), rect.bottom() - rect.height() * tick as f32 / 4.,
            (1., p.border));
    }
    let step = rect.width() / keys.len() as f32;
    for (j, &key) in keys.iter().enumerate() {
        let x = rect.left() + step * (j as f32 + 0.5);
        let hover = resp.hover_pos().is_some_and(|pos| (pos.x - x).abs() <= step / 2.);
        let now = r.series.get(key);
        let prior = r.prior_series.get(key);
        if hover {
            let band = egui::Rect::from_center_size(egui::pos2(x, rect.center().y),
                egui::vec2(step, rect.height()));
            ui.painter().rect_filled(band, 4., p.border);
        }
        let width = (step * 0.40).min(32.);
        for (value, left, color) in
            [(prior, x - width - 1., p.text_muted), (now, x + 1., current)]
        {
            if let Some(n) = value.and_then(|s| s.value(m)) {
                let h = rect.height() * (n / max) as f32;
                ui.painter().rect_filled(
                    egui::Rect::from_min_size(egui::pos2(left, rect.bottom() - h), egui::vec2(width, h)),
                    2.,
                    color,
                );
            }
        }
        if hover {
            let label = |s: Option<&Sum>| s.map_or("—".into(), |s| s.label(m));
            resp.clone().on_hover_ui(|ui| {
                ui.label(crate::ui_theme::semibold(format!("{key} · {}", metrics()[m])));
                ui_theme::key_value(ui, translate("stats.previous"), &label(prior));
                ui_theme::key_value(ui, translate("stats.current"), &label(now));
                if !privacy {
                    let count = r.marks.iter().filter(|(period, _)| period == key).count();
                    if count > 0 { ui.label(crate::ui_theme::mono(tr!("stats.marks", count = integer(count)))); }
                }
            });
            if resp.clicked()
                && let Some(s) = if resp.hover_pos().is_some_and(|pos| pos.x < x) { prior } else { now }
            {
                *action = Some(Action::Sessions(s.sessions.clone()));
            }
        }
    }
    let ticks = keys.len().min((rect.width() / 112.) as usize).max(1);
    for i in 0..ticks {
        let j = i * (keys.len() - 1) / (ticks - 1).max(1);
        let key = keys[j];
        let pad = 50_f32.min(rect.width() / 2.);
        let x = (rect.left() + step * (j as f32 + 0.5)).clamp(rect.left() + pad, rect.right() - pad);
        ui.painter().text(egui::pos2(x, area.bottom()), egui::Align2::CENTER_CENTER,
            key, egui::FontId::monospace(12.), p.text_muted);
    }
    ui.add_space(6.);
    crate::ui_theme::section(ui, translate("stats.period_table"), translate("stats.period_table"), "", false, |ui| {
        for &key in keys {
            for (label, sum) in [(key.as_str(), r.series.get(key)),
                (translate("stats.previous"), r.prior_series.get(key))] {
                if let Some(s) = sum {
                    ui_theme::key_value(ui, label, &s.label(m));
                    sessions_link(ui, s, action);
                }
            }
        }
    });
}

fn cell(
    ui: &mut Ui,
    rect: egui::Rect,
    tag: String,
    s: Option<&Sum>,
    m: usize,
    max: f64,
    action: &mut Option<Action>,
) {
    let fraction = s.and_then(|s| s.value(m)).unwrap_or(0.) / max.max(f64::EPSILON);
    ui.painter().rect_filled(rect.shrink(1.), 2., ui.visuals().faint_bg_color);
    ui.painter().rect_filled(
        rect.shrink(1.),
        2.,
        chart_color(ui).gamma_multiply(0.10 + 0.90 * (fraction as f32).sqrt()),
    );
    if let Some(s) = s {
        let resp = ui.interact(rect, ui.id().with(&tag), egui::Sense::click()).on_hover_text(format!(
            "{tag} · {}: {}",
            metrics()[m],
            s.label(m)
        ));
        resp.widget_info(|| egui::WidgetInfo::labeled(egui::WidgetType::Button, true, &tag));
        if resp.hovered() || resp.has_focus() {
            ui.painter().rect_stroke(rect, 2., (1., ui.visuals().text_color()), egui::StrokeKind::Inside);
        }
        if resp.clicked() {
            *action = Some(Action::Sessions(s.sessions.clone()));
        }
    }
}

fn activity(ui: &mut Ui, r: &Report, m: usize, range: (NaiveDate, NaiveDate), action: &mut Option<Action>) {
    let days = [
        translate("stats.mon"),
        translate("stats.tue"),
        translate("stats.wed"),
        translate("stats.thu"),
        translate("stats.fri"),
        translate("stats.sat"),
        translate("stats.sun"),
    ];
    ui.label(crate::ui_theme::semibold(translate("stats.by_hour")));
    ui.small(translate("stats.heat_help"));
    let max = r.heat.values().filter_map(|s| s.value(m)).fold(0., f64::max);
    let width = ((ui.available_width() - 48.) / 24.).clamp(4., 42.);
    for (weekday, day) in days.iter().enumerate() {
        ui.horizontal(|ui| {
            ui.add_sized([36., 20.], egui::Label::new(*day));
            let (rect, _) = ui.allocate_exact_size(egui::vec2(width * 24., 20.), egui::Sense::hover());
            for h in 0..24 {
                let pos = rect.left_top() + egui::vec2(width * h as f32, 0.);
                cell(
                    ui,
                    egui::Rect::from_min_size(pos, egui::vec2(width, 20.)),
                    format!("{day} {h:02}:00"),
                    r.heat.get(&(weekday, h)),
                    m,
                    max,
                    action,
                );
            }
        });
    }
    ui.separator();
    ui.label(crate::ui_theme::semibold(translate("stats.calendar")));
    let span = (range.1 - range.0).num_days() as usize + 1;
    let page = paginate(ui, "calendar", span, 366);
    let start = range.1 - Duration::days((page.end - 1) as i64);
    let end = range.1 - Duration::days(page.start as i64);
    ui.label(crate::ui_theme::mono(tr!("stats.range", start = start, end = end)).small());
    let offset = start.weekday().num_days_from_monday() as usize;
    let cols = (offset + page.len()).div_ceil(7);
    let max = r.days.range(start..=end).filter_map(|(_, s)| s.value(m)).fold(0., f64::max);
    let width = ((ui.available_width() - 48.) / cols as f32).clamp(4., 34.);
    for (i, day) in days.iter().enumerate() {
        ui.horizontal(|ui| {
            ui.add_sized([36., 18.], egui::Label::new(*day));
            let (rect, _) =
                ui.allocate_exact_size(egui::vec2(width * cols as f32, 18.), egui::Sense::hover());
            for j in 0..cols {
                let Some(n) = (j * 7 + i).checked_sub(offset).filter(|&n| n < page.len()) else { continue };
                let date = start + Duration::days(n as i64);
                let pos = rect.left_top() + egui::vec2(width * j as f32, 0.);
                cell(
                    ui,
                    egui::Rect::from_min_size(pos, egui::vec2(width, 18.)),
                    date.to_string(),
                    r.days.get(&date),
                    m,
                    max,
                    action,
                );
            }
        });
    }
    crate::ui_theme::section(ui, translate("stats.period_table"), translate("stats.period_table"), "", false, |ui| {
        for (date, s) in r.days.range(start..=end) {
            ui.horizontal_wrapped(|ui| {
                ui.label(crate::ui_theme::mono(format!("{date} · {}", s.label(m))));
                sessions_link(ui, s, action);
            });
        }
    });
}

#[cfg(test)]
#[test]
fn metric_cards_align_and_switch_the_chart() {
    let ctx = crate::ui_theme::test_context();
    let mut r = Report::default();
    r.total.sessions.insert(1);
    r.total.n.input = 802_840_000;
    r.total.n.seconds = 118345;
    r.total.unknown = true;
    let mut metric = TOKENS;
    for width in [600., 1260.] {
        let mut input = egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(width, 650.))),
            ..Default::default()
        };
        for phase in 0..2 {
            let out = ctx.run(input.clone(), |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| kpis(ui, &r, &mut metric));
            });
            let find = |label: &str| out.shapes.iter().find_map(|s| match &s.shape {
                egui::Shape::Text(t) if t.galley.text() == label => Some(t.visual_bounding_rect()),
                _ => None
            }).unwrap();
            let first = find(metrics()[TOKENS]);
            let second = find(metrics()[0]);
            assert!((first.top() - second.top()).abs() < 3.);
            assert!((find(metrics()[COST]).top()-first.top()).abs()<3.);
            assert!(metrics().contains(&translate("stats.duration")));
            assert!(find(metrics()[COST]).right() < width);
            if phase == 0 {
                let pos = second.center();
                input.events.push(egui::Event::PointerMoved(pos));
                for pressed in [true, false] {
                    input.events.push(egui::Event::PointerButton {
                        pos, button: egui::PointerButton::Primary, pressed, modifiers: Default::default()
                    });
                }
            }
        }
        assert_eq!(metric, 0);
        metric = TOKENS;
    }
}

#[cfg(test)]
#[test]
fn trend_compares_periods_without_switch_lines() {
    let mut report = Report::default();
    let key = "2026-12-15";
    for (series, id) in [(&mut report.prior_series, 1), (&mut report.series, 2)] {
        series.entry(key.into()).or_default().sessions.insert(id);
    }
    report.marks.push((key.into(), "private account".into()));
    for (dark, width) in [(true, 600.), (false, 1260.)] {
        let ctx = crate::ui_theme::test_context();
        ctx.set_visuals(if dark { egui::Visuals::dark() } else { egui::Visuals::light() });
        let input = egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(width, 520.))),
            ..Default::default()
        };
        let out = ctx.run(input, |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| trend_card(ui, &report, 0, false, &mut None));
        });
        let bars: Vec<_> = out.shapes.iter().filter_map(|shape| match &shape.shape {
            egui::Shape::Rect(r) if r.rect.height() > 150. && r.rect.width() <= 32. => Some(r),
            egui::Shape::LineSegment { stroke, .. } => {
                assert_ne!(stroke.color, ui_theme::Palette::from_dark(dark).warning);
                None
            }
            _ => None,
        }).collect();
        assert_eq!(bars.len(), 2);
        assert!(bars[0].rect.right() < bars[1].rect.left());
        assert_ne!(bars[0].fill, bars[1].fill);
    }
}

#[cfg(test)]
#[test]
fn heatmap_click_carries_the_exact_session_set() {
    use egui::{Event, Modifiers, PointerButton};
    let ctx = crate::ui_theme::test_context();
    let rect = egui::Rect::from_min_size(egui::pos2(50., 50.), egui::vec2(20., 20.));
    let sum = Sum { sessions: HashSet::from([1, 7]), ..Default::default() };
    let mut action = None;
    for phase in [None, Some(true), Some(false)] {
        let mut input = egui::RawInput::default();
        input.events.push(Event::PointerMoved(rect.center()));
        if let Some(pressed) = phase {
            input.events.push(Event::PointerButton {
                pos: rect.center(),
                button: PointerButton::Primary,
                pressed,
                modifiers: Modifiers::NONE,
            });
        }
        let _ = ctx.run(input, |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                cell(ui, rect, "Mon 13:00".into(), Some(&sum), 0, 2., &mut action);
            });
        });
    }
    assert!(matches!(action,Some(Action::Sessions(ids)) if ids==sum.sessions));
    assert!(!display("private/path", true).contains("private"));
    assert_eq!(delta(Some(3.), Some(2.)), "+50.0%");
    assert_eq!(delta(Some(3.), Some(0.)), "—");
}

#[cfg(test)]
#[test]
fn daily_chart_keeps_empty_dates_and_thins_long_periods() {
    let ctx = ui_theme::test_context();
    let start = Local::now().date_naive();
    for days in [7, 30, 90, 365] {
        let mut report = Report::default();
        for i in 1..days {
            let sum = report.days.entry(start + Duration::days(i)).or_default();
            sum.n.input = (i as u64) * 100;
            sum.sessions.insert(i as u64);
        }
        let range = (start, start + Duration::days(days - 1));
        let input = egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(
                egui::Pos2::ZERO,
                egui::vec2(730., 480.),
            )),
            ..Default::default()
        };
        let out = ctx.run(input, |ctx| {
            egui::CentralPanel::default()
                .show(ctx, |ui| daily(ui, &report, TOKENS, range, &mut None));
        });
        let labels = out
            .shapes
            .iter()
            .filter(|s| matches!(&s.shape,egui::Shape::Text(t) if t.galley.text().contains('/')))
            .count();
        if days == 7 {
            assert_eq!(labels, 7);
        } else {
            assert!(labels > 1 && labels < days as usize);
        }
        let palette = ui_theme::Palette::from_dark(ctx.style().visuals.dark_mode);
        let bars = out
            .shapes
            .iter()
            .filter_map(|s| match &s.shape {
                egui::Shape::Rect(b)
                    if b.fill == palette.bar_active || b.fill == palette.accent =>
                {
                    Some(b)
                }
                _ => None,
            })
            .collect::<Vec<_>>();
        assert_eq!(bars.iter().filter(|b| b.fill == palette.accent).count(), 1);
        assert!(bars.iter().all(|b| b.rect.width() <= 44.1));
        assert!(bars.last().unwrap().rect.height() > bars[0].rect.height());
    }
}
