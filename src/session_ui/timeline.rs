use super::*;
use sessions::timeline::{Category, Row, Status, rows};

#[derive(Clone, Copy, Default, PartialEq)]
enum Mode {
    #[default]
    Sequence,
    Duration,
    Actual,
}

#[derive(Default)]
pub(super) struct Timeline {
    source: std::sync::Weak<Vec<SessionEvent>>,
    live: bool,
    rows: Vec<Row>,
    search: String,
    pub(super) find: bool,
    category: Option<Category>,
    errors: bool,
    visible: Vec<usize>,
    page: usize,
    selected: Option<usize>,
    target: Option<usize>,
    mode: Mode,
    spans: Vec<(f32, f32)>,
    missing_time: bool,
    folded: HashSet<usize>,
}

fn category_name(category: Category) -> &'static str {
    use Category::*;
    match category {
        Message => t("sx.activity.message"),
        Thinking => t("sessions.thinking"),
        System => t("sessions.system"),
        Read => t("sx.activity.read"),
        Edit => t("sx.activity.edit"),
        Command => t("sx.activity.command"),
        Verify => t("sx.activity.verify"),
        Web => t("sx.activity.web"),
        Plan => t("sx.activity.plan"),
        Agent => t("sx.activity.agent"),
        Wait => t("sx.activity.wait"),
        Other => t("desktop.tools"),
    }
}

fn accent(ui: &egui::Ui, row: &Row) -> Color32 {
    if row.status == Status::Failed || row.category == Category::Wait {
        ds::palette(ui).warning
    } else {
        crate::ui_theme::palette(ui).category(row.category)
    }
}

fn status_text(status: Status) -> &'static str {
    match status {
        Status::Running => t("sessions.running"),
        Status::Failed => t("sx.activity.failed"),
        Status::Completed => t("sx.activity.done"),
        Status::Unknown => t("stats.unknown"),
    }
}

fn elapsed(ms: i64) -> String {
    if ms < 1000 {
        format!("{ms} ms")
    } else {
        format!("{} s", crate::numbers::decimal(ms as f64 / 1000., 1))
    }
}

fn stamp(ev: &SessionEvent) -> String {
    ev.time
        .map(|ts| ts.with_timezone(&Local).format("%H:%M:%S").to_string())
        .unwrap_or_default()
}

fn tool(ev: &SessionEvent) -> bool {
    matches!(ev.kind, EventKind::ToolCall | EventKind::ToolResult)
}

fn lane(row: &Row) -> usize {
    match row.category {
        Category::Thinking | Category::System => 0,
        Category::Message => 1,
        _ => 2,
    }
}

// Duration removes idle gaps but leaves concurrent calls overlapping.
fn projection(mode: Mode, times: &[(i64, i64)]) -> Vec<(f32, f32)> {
    let count = times.len() as f32;
    if mode == Mode::Sequence {
        return (0..times.len())
            .map(|i| (i as f32 / count, (i + 1) as f32 / count))
            .collect();
    }
    let mut order: Vec<_> = (0..times.len()).collect();
    order.sort_by_key(|&i| times[i].0);
    let mut spans = vec![(0., 0.); times.len()];
    let mut origin = order.first().map_or(0, |&i| times[i].0);
    let mut end = origin;
    for i in order {
        let (start, duration) = times[i];
        if mode == Mode::Duration && start > end {
            origin += start - end;
        }
        end = end.max(start + duration);
        spans[i] = ((start - origin) as f32, (start - origin + duration) as f32);
    }
    let total = (end - origin).max(1) as f32;
    for (start, end) in &mut spans {
        *start /= total;
        *end /= total;
    }
    spans
}

impl Timeline {
    fn update(&mut self, events: &[SessionEvent]) {
        let query = self.search.trim().to_lowercase();
        let mut folded = false;
        self.visible.clear();
        for (i, row) in self.rows.iter().enumerate() {
            let ev = &events[row.event];
            if ev.kind == EventKind::User {
                folded = self.folded.contains(&row.event);
            } else if folded && query.is_empty() && !self.errors && self.category.is_none() {
                continue;
            }
            if self.category.is_some_and(|c| c != row.category)
                || self.errors && row.status != Status::Failed
            {
                continue;
            }
            if query.is_empty()
                || row.title.to_lowercase().contains(&query)
                || ev
                    .tool_name
                    .as_deref()
                    .is_some_and(|s| s.to_lowercase().contains(&query))
                || ev.text.to_lowercase().contains(&query)
                || row
                    .result
                    .is_some_and(|idx| events[idx].text.to_lowercase().contains(&query))
            {
                self.visible.push(i);
            }
        }
        self.selected = self
            .selected
            .filter(|i| self.visible.binary_search(i).is_ok());
        let times: Vec<_> = self
            .visible
            .iter()
            .filter_map(|&i| {
                let row = &self.rows[i];
                Some((
                    events[row.event].time?.timestamp_millis(),
                    row.duration_ms.unwrap_or(0),
                ))
            })
            .collect();
        self.missing_time = times.len() < self.visible.len()
            || (self.mode == Mode::Duration && !times.iter().any(|&(_, duration)| duration > 0));
        if self.missing_time {
            let mut times = times;
            times.resize(self.visible.len(), (0, 0));
            self.spans = projection(Mode::Sequence, &times);
        } else {
            self.spans = projection(self.mode, &times);
        }
    }

    pub(super) fn strip(
        &mut self,
        ui: &mut egui::Ui,
        s: &SessionSummary,
        events: &Arc<Vec<SessionEvent>>,
    ) -> bool {
        let live = s.timeline_live();
        if self.live != live || self.source.as_ptr() != Arc::as_ptr(events) {
            self.rows = rows(events, live);
            self.source = Arc::downgrade(events);
            self.live = live;
            self.update(events);
        }
        if self.rows.is_empty() {
            return false;
        }
        let p = ds::palette(ui);
        let (rect, response) =
            ui.allocate_exact_size(egui::vec2(ui.available_width(), 18.), egui::Sense::click());
        response.widget_info(|| {
            egui::WidgetInfo::labeled(egui::WidgetType::Button, true, t("sx.strip"))
        });
        let response = response.on_hover_cursor(egui::CursorIcon::PointingHand);
        let paint = ui.painter_at(rect);
        let n = self.rows.len();
        let stride = n.div_ceil((rect.width() / 4.).max(1.) as usize);
        let count = n.div_ceil(stride);
        let first = events.iter().find_map(|e| e.time);
        let last = events.iter().rev().find_map(|e| e.time);
        let mut left = rect.left();
        let spare = (rect.width() - 4. * count as f32).max(0.);
        let mut target = None;
        for (i, chunk) in self.rows.chunks(stride).enumerate() {
            let start = i * stride;
            let offset = chunk
                .iter()
                .position(|r| r.status == Status::Failed || r.category == Category::Wait)
                .unwrap_or(0);
            let row = &chunk[offset];
            let wait = i + 1 == count
                && (s.activity.attention() || s.activity == sessions::Activity::Interrupted);
            let color = if wait || row.status == Status::Failed || row.category == Category::Wait {
                p.hatch
            } else {
                match row.category {
                    Category::Message => p.bar_active,
                    Category::Read | Category::System => p.bar_other,
                    Category::Edit | Category::Verify => p.active_dot,
                    _ => p.text_muted,
                }
            };
            let next = self
                .rows
                .get(start + stride)
                .and_then(|r| events[r.event].time);
            let fraction = match (first, next, last) {
                (Some(a), Some(b), Some(c)) if (c - a).num_milliseconds() > 0 => {
                    ((b - a).num_milliseconds() as f32 / (c - a).num_milliseconds() as f32)
                        .clamp(0., 1.)
                }
                _ => (i + 1) as f32 / count as f32,
            };
            let right = (rect.left() + 4. * (i + 1) as f32 + spare * fraction).max(left + 4.);
            let part = egui::Rect::from_min_max(
                egui::pos2(left, rect.top()),
                egui::pos2(right - 1., rect.bottom()),
            );
            left = right;
            paint.rect_filled(part, 2., color);
            if response
                .hover_pos()
                .is_some_and(|pos| part.expand(1.).contains(pos))
            {
                response.clone().on_hover_text(format!(
                    "{} · {} · {}",
                    stamp(&events[row.event]),
                    row_label(row, &events[row.event]),
                    if wait {
                        s.activity.label(s.status)
                    } else {
                        status_text(row.status)
                    }
                ));
                if response.clicked() {
                    target = Some(start + offset);
                }
            }
        }
        let (caption, _) =
            ui.allocate_exact_size(egui::vec2(ui.available_width(), 18.), egui::Sense::hover());
        for (pos, align, text) in [
            (
                caption.left_center(),
                egui::Align2::LEFT_CENTER,
                events.iter().find(|ev| ev.time.is_some()).map(stamp),
            ),
            (
                caption.right_center(),
                egui::Align2::RIGHT_CENTER,
                events.iter().rev().find(|ev| ev.time.is_some()).map(stamp),
            ),
        ] {
            if let Some(text) = text {
                ui.painter().text(
                    pos,
                    align,
                    text,
                    egui::FontId::monospace(ds::SECONDARY),
                    p.text_muted,
                );
            }
        }
        if caption.width() > 510. {
            ui.painter().text(
                caption.center(),
                egui::Align2::CENTER_CENTER,
                t("sx.strip"),
                egui::FontId::proportional(ds::SECONDARY),
                p.text_muted,
            );
        }
        if target.is_some() {
            self.search.clear();
            self.category = None;
            self.errors = false;
            self.folded.clear();
            self.update(events);
            self.target = target;
        }
        target.is_some()
    }

    pub(super) fn show(
        &mut self,
        ui: &mut egui::Ui,
        s: &SessionSummary,
        events: &[SessionEvent],
        chart: bool,
        follow: &mut bool,
        footer: impl FnOnce(&mut egui::Ui),
    ) {
        let mut reset = false;
        let mut jump = false;
        let mut reproject = !chart && !self.folded.is_empty();
        if reproject {
            self.folded.clear();
        }
        let mut next = false;
        let mut controls = |ui: &mut egui::Ui| {
            reset |= ui
                .add(
                    crate::ui_theme::input(ui, &mut self.search)
                        .desired_width(142.)
                        .hint_text(t("sx.find")),
                )
                .changed();
            let name = self.category.map_or(t("sx.activity.all"), category_name);
            crate::ui_theme::combo("activity.category")
                .selected_text(name)
                .width(100.)
                .show_ui(ui, |ui| {
                    use Category::*;
                    reset |= ui
                        .selectable_value(&mut self.category, None, t("sx.activity.all"))
                        .changed();
                    for c in [
                        Message, Thinking, System, Read, Edit, Command, Verify, Web, Plan, Agent,
                        Wait, Other,
                    ] {
                        reset |= ui
                            .selectable_value(&mut self.category, Some(c), category_name(c))
                            .changed();
                    }
                });
            reset |= ui.toggle_value(&mut self.errors, t("sx.errors")).changed();
            if crate::ui_theme::button(ui, t("sx.latest")).clicked() {
                self.search.clear();
                self.category = None;
                self.errors = false;
                self.folded.clear();
                jump = true;
                reset = true;
            }
            if ui.toggle_value(follow, t("sx.activity.follow")).changed() && *follow {
                self.selected = None;
                self.page = 0;
                jump = true;
            }
        };
        if chart || self.find {
            ui.horizontal_wrapped(&mut controls);
        }
        if chart {
            ui.horizontal_wrapped(|ui| {
                for (mode, label) in [
                    (Mode::Sequence, t("sx.activity.sequence")),
                    (Mode::Duration, t("sx.activity.duration")),
                    (Mode::Actual, t("sx.activity.actual")),
                ] {
                    reproject |= ui.selectable_value(&mut self.mode, mode, label).changed();
                }
                next = crate::ui_theme::button(ui, t("sx.activity.next")).clicked();
            });
        }
        if reset {
            self.page = 0;
            self.selected = None;
        }
        if next && !self.folded.is_empty() {
            self.folded.clear();
            reproject = true;
        }
        if reset || reproject {
            self.update(events);
            if reset && !jump {
                self.selected = self.visible.first().copied();
            }
        }
        if self.visible.is_empty() {
            egui::ScrollArea::vertical().show(ui, |ui| {
                footer(ui);
                ds::empty_state(
                    ui,
                    if self.rows.is_empty() {
                        t("ui.no_events")
                    } else {
                        t("ui.no_matches")
                    },
                    "",
                    |_| {},
                );
            });
            return;
        }
        ui.push_id(s.key(), |ui| {
            if chart {
                if jump || (*follow && !reset) {
                    self.selected = self.visible.last().copied();
                }
                let mut target = self.chart(ui, events).or(self.target.take());
                if next {
                    let start = self
                        .selected
                        .and_then(|id| self.visible.binary_search(&id).ok())
                        .map_or(0, |i| i + 1);
                    target = (start..self.visible.len())
                        .chain(0..start)
                        .find(|&i| self.rows[self.visible[i]].status == Status::Failed);
                }
                if let Some(i) = target {
                    self.selected = Some(self.visible[i]);
                    *follow = false;
                }
                self.ledger(ui, events, follow, target, jump, reset);
            } else {
                self.conversation(ui, events, *follow, jump, reset, footer);
            }
        });
    }

    fn chart(&self, ui: &mut egui::Ui, events: &[SessionEvent]) -> Option<usize> {
        let failures = self
            .visible
            .iter()
            .filter(|&&i| self.rows[i].status == Status::Failed)
            .count();
        let missing = self.mode != Mode::Sequence && self.missing_time;
        ui.horizontal_wrapped(|ui| {
            ui.label(
                crate::ui_theme::mono(format!(
                    "{} {}  ·  {} {}",
                    crate::numbers::integer(self.visible.len()),
                    t("sx.steps"),
                    crate::numbers::integer(failures),
                    t("sx.activity.errors")
                ))
                .small(),
            );
            if missing {
                ui.small(t("sx.activity.untimed"));
            } else if self.mode == Mode::Actual {
                let mut stamps = self.visible.iter().filter_map(|&i| {
                    let row = &self.rows[i];
                    let start = events[row.event].time?;
                    Some((
                        start,
                        start + chrono::Duration::milliseconds(row.duration_ms.unwrap_or(0)),
                    ))
                });
                if let Some((a, b)) = stamps.next() {
                    let (a, b) = stamps.fold((a, b), |(a, b), (x, y)| (a.min(x), b.max(y)));
                    ui.label(
                        crate::ui_theme::mono(format!(
                            "{} – {}",
                            a.with_timezone(&Local).format("%H:%M:%S"),
                            b.with_timezone(&Local).format("%H:%M:%S")
                        ))
                        .small(),
                    );
                }
            }
        });
        let (rect, response) =
            ui.allocate_exact_size(egui::vec2(ui.available_width(), 60.), egui::Sense::click());
        response.widget_info(|| {
            egui::WidgetInfo::labeled(egui::WidgetType::Button, true, t("sx.activity.all"))
        });
        let paint = ui.painter_at(rect);
        let graph = egui::Rect::from_min_max(rect.min + egui::vec2(88., 0.), rect.max);
        if graph.width() < 2. {
            return None;
        }
        for (i, label) in [
            t("sessions.thinking"),
            t("sx.activity.message"),
            t("desktop.tools"),
        ]
        .iter()
        .enumerate()
        {
            let y = rect.top() + 10. + 20. * i as f32;
            paint.text(
                egui::pos2(rect.left(), y),
                egui::Align2::LEFT_CENTER,
                *label,
                egui::TextStyle::Small.resolve(ui.style()),
                ui.visuals().text_color(),
            );
            paint.hline(
                graph.x_range(),
                y,
                ui.visuals().widgets.noninteractive.bg_stroke,
            );
        }
        let hover = response.hover_pos();
        let mut hit = None;
        let mut closest = 5.;
        let mut focus = None;
        let mut last = [f32::NEG_INFINITY; 3];
        for (pos, &i) in self.visible.iter().enumerate() {
            let row = &self.rows[i];
            let (start, end) = self.spans[pos];
            let lane = lane(row);
            let y = graph.top() + 10. + 20. * lane as f32;
            let x = (graph.left() + start * graph.width()).min(graph.right() - 2.);
            let x2 = (graph.left() + end * graph.width() - 1.).max(x + 2.);
            let bar = egui::Rect::from_min_max(egui::pos2(x, y - 5.), egui::pos2(x2, y + 5.));
            if let Some(p) = hover {
                let distance = bar.distance_to_pos(p);
                if distance <= closest {
                    hit = Some(pos);
                    closest = distance;
                }
            }
            if Some(i) == self.selected {
                focus = Some(bar);
            }
            if row.status != Status::Failed && (last[lane] - x).abs() < 1. && x2 - x <= 2. {
                continue;
            }
            paint.rect_filled(bar, 2., accent(ui, row));
            last[lane] = x;
        }
        if let Some(bar) = focus {
            paint.rect_stroke(
                bar.expand(2.),
                2.,
                Stroke::new(1.5_f32, ui.visuals().text_color()),
                egui::StrokeKind::Inside,
            );
        }
        if let Some(pos) = hit {
            let row = &self.rows[self.visible[pos]];
            let clicked = response.clicked();
            response
                .on_hover_cursor(egui::CursorIcon::PointingHand)
                .on_hover_text(format!(
                    "{}  {}  {}",
                    stamp(&events[row.event]),
                    row.title,
                    row.duration_ms.map(elapsed).unwrap_or_default()
                ));
            if clicked {
                return Some(pos);
            }
        }
        None
    }

    fn ledger(
        &mut self,
        ui: &mut egui::Ui,
        events: &[SessionEvent],
        follow: &mut bool,
        target: Option<usize>,
        jump: bool,
        reset: bool,
    ) {
        let wide = ui.available_width() >= 680.;
        let height = ui.available_height().max(60.);
        let size = if wide {
            egui::vec2(ui.available_width() * 0.54, height)
        } else {
            egui::vec2(ui.available_width(), height * 0.53)
        };
        let layout = if wide {
            egui::Layout::left_to_right(egui::Align::TOP)
        } else {
            egui::Layout::top_down(egui::Align::LEFT)
        };
        ui.with_layout(layout, |ui| {
            let mut toggle = None;
            ui.allocate_ui_with_layout(size, egui::Layout::top_down(egui::Align::LEFT), |ui| {
                let h = ui.spacing().interact_size.y.max(25.);
                let mut scroll = egui::ScrollArea::vertical()
                    .id_salt("ledger")
                    .auto_shrink([false, false])
                    .stick_to_bottom(*follow);
                if let Some(pos) = target {
                    scroll = scroll.vertical_scroll_offset(
                        ((h + ui.spacing().item_spacing.y) * pos as f32 - size.y * 0.4).max(0.),
                    );
                } else if jump || reset {
                    scroll = scroll.vertical_scroll_offset(if jump { 1e8 } else { 0. });
                }
                scroll.show_rows(ui, h, self.visible.len(), |ui, range| {
                    for pos in range {
                        let i = self.visible[pos];
                        let row = &self.rows[i];
                        let ev = &events[row.event];
                        ui.horizontal(|ui| {
                            ui.set_height(h);
                            if ev.kind == EventKind::User
                                && self.search.trim().is_empty()
                                && !self.errors
                                && self.category.is_none()
                            {
                                let folded = self.folded.contains(&row.event);
                                if crate::ui_theme::button(ui, if folded { "▶" } else { "▼" })
                                    .on_hover_text(t("sx.activity.turn"))
                                    .clicked()
                                {
                                    toggle = Some((row.event, !folded));
                                }
                            }
                            if ui.available_width() > 300. {
                                ui.label(crate::ui_theme::mono(stamp(ev)).small());
                            }
                            let selected = Some(i) == self.selected;
                            let item = crate::ui_theme::button_widget(
                                RichText::new(marked_label(ui, row, ev)).color(accent(ui, row)),
                            )
                            .truncate()
                            .selected(selected)
                            .frame(selected);
                            let response =
                                ui.add(item.min_size(egui::vec2(ui.available_width(), h)));
                            if response.on_hover_text(&row.title).clicked() {
                                self.selected = Some(i);
                                *follow = false;
                            }
                        });
                    }
                });
            });
            if let Some((event, fold)) = toggle {
                if fold {
                    self.folded.insert(event);
                } else {
                    self.folded.remove(&event);
                }
                self.update(events);
            }
            ui.separator();
            let i = self.selected.unwrap_or(self.visible[0]);
            let row = &self.rows[i];
            egui::ScrollArea::vertical()
                .id_salt(("inspector", row.event))
                .auto_shrink([false, false])
                .show(ui, |ui| {
                    ui.vertical(|ui| {
                        ui.colored_label(accent(ui, row), &row.title);
                        inspector(ui, row, events);
                    });
                });
        });
    }

    fn conversation(
        &mut self,
        ui: &mut egui::Ui,
        events: &[SessionEvent],
        follow: bool,
        jump: bool,
        reset: bool,
        footer: impl FnOnce(&mut egui::Ui),
    ) {
        const PAGE: usize = 50;
        let groups: Vec<_> = self
            .visible
            .chunk_by(|&a, &b| {
                tool(&events[self.rows[a].event]) && tool(&events[self.rows[b].event])
            })
            .collect();
        let last = groups.len().saturating_sub(1) / PAGE;
        self.page = self.page.min(last);
        if last > 0 {
            ui.horizontal_wrapped(|ui| {
                if ui
                    .add_enabled(
                        self.page < last,
                        crate::ui_theme::button_widget(t("sx.previous")),
                    )
                    .clicked()
                {
                    self.page += 1;
                }
                ui.label(
                    crate::ui_theme::mono(format!("{} / {}", crate::numbers::integer(last + 1 - self.page), crate::numbers::integer(last + 1)))
                        .small(),
                );
                if ui
                    .add_enabled(self.page > 0, crate::ui_theme::button_widget(t("sx.next")))
                    .clicked()
                {
                    self.page -= 1;
                }
            });
        }
        let end = groups.len() - self.page * PAGE;
        let mut scroll = egui::ScrollArea::vertical()
            .id_salt(("conversation", self.page))
            .auto_shrink([false, false])
            .stick_to_bottom(follow && self.page == 0);
        if jump || reset {
            scroll = scroll.vertical_scroll_offset(if jump { 1e8 } else { 0. });
        }
        scroll.show(ui, |ui| {
            ui.set_max_width(ui.available_width().min(720.));
            ui.visuals_mut().indent_has_left_vline = false;
            for group in &groups[end.saturating_sub(PAGE)..end] {
                let first = &self.rows[group[0]];
                let ev = &events[first.event];
                ui.add_space(ds::SM);
                ui.push_id(first.event, |ui| {
                    if !tool(ev) {
                        render_event(ui, ev);
                        return;
                    }
                    let mut kinds = Vec::new();
                    let mut failed = 0;
                    let mut running = false;
                    for &i in *group {
                        let row = &self.rows[i];
                        if row.status == Status::Failed {
                            failed += 1;
                            continue;
                        }
                        running |= row.status == Status::Running;
                        if let Some((_, n)) = kinds.iter_mut().find(|(c, _)| *c == row.category) {
                            *n += 1;
                        } else {
                            kinds.push((row.category, 1));
                        }
                    }
                    let mut parts: Vec<_> = kinds
                        .into_iter()
                        .map(|(c, n)| match c {
                            Category::Read => tr!("sx.read", n = crate::numbers::integer(n)),
                            Category::Edit => tr!("sx.edit", n = crate::numbers::integer(n)),
                            _ => format!("{}: {}", category_name(c), crate::numbers::integer(n)),
                        })
                        .collect();
                    if failed > 0 {
                        parts.push(tr!("sx.failed", n = crate::numbers::integer(failed)));
                    }
                    if running {
                        parts.push(t("sessions.running").into());
                    }
                    let p = ds::palette(ui);
                    let key = ui.make_persistent_id("tools");
                    let mut open = ui
                        .data(|d| d.get_temp::<bool>(key))
                        .unwrap_or(self.errors || !self.search.is_empty());
                    if ui
                        .add(
                            crate::ui_theme::button_widget(
                                RichText::new(parts.join(", ")).color(p.text_muted),
                            )
                            .fill(p.canvas)
                            .stroke(Stroke::new(1_f32, p.control_border))
                            .wrap(),
                        )
                        .clicked()
                    {
                        open = !open;
                        ui.data_mut(|d| d.insert_temp(key, open));
                    }
                    if open {
                        let key = ui.make_persistent_id("limit");
                        let limit = ui.data(|d| d.get_temp::<usize>(key)).unwrap_or(20);
                        for &i in group.iter().take(limit) {
                            activity(ui, &self.rows[i], events, self.errors);
                        }
                        if group.len() > limit
                            && crate::ui_theme::button(
                                ui,
                                format!("{} (+{})", t("sx.activity.more"), crate::numbers::integer(group.len() - limit)),
                            )
                            .clicked()
                        {
                            ui.data_mut(|d| d.insert_temp(key, limit + 20));
                        }
                    }
                });
            }
            footer(ui);
        });
    }
}

fn row_label(row: &Row, ev: &SessionEvent) -> String {
    if !tool(ev) {
        return format!("{}  ·  {}", ev.kind.label(), row.title);
    }
    let icon = match row.status {
        Status::Completed => "✓",
        Status::Running => "●",
        Status::Failed => "!",
        Status::Unknown => "?",
    };
    let parent = if row.parent.is_some() { "↳ " } else { "" };
    let time = row
        .duration_ms
        .map(|ms| format!("  ·  {}", elapsed(ms)))
        .unwrap_or_default();
    format!(
        "{parent}{icon}  {}  ·  {}{time}",
        category_name(row.category),
        row.title
    )
}

fn marked_label(ui: &egui::Ui, row: &Row, ev: &SessionEvent) -> String {
    format!(
        "{}  {}",
        ds::palette(ui).marker(row.category),
        row_label(row, ev)
    )
}

fn activity(ui: &mut egui::Ui, row: &Row, events: &[SessionEvent], open: bool) {
    let ev = &events[row.event];
    let label = marked_label(ui, row, ev);
    crate::ui_theme::section(ui, row.event, &label, "", open, |ui| inspector(ui, row, events));
}

fn inspector(ui: &mut egui::Ui, row: &Row, events: &[SessionEvent]) {
    let ev = &events[row.event];
    let result = row.result.map(|i| &events[i]);
    ui.horizontal_wrapped(|ui| {
        ui.label(crate::ui_theme::semibold(
            ev.tool_name.as_deref().unwrap_or_else(|| ev.kind.label()),
        ));
        ui.label(crate::ui_theme::mono(stamp(ev)).small());
        if tool(ev) {
            ui.colored_label(accent(ui, row), status_text(row.status));
        }
        if let Some(ms) = row.duration_ms {
            ui.label(crate::ui_theme::mono(elapsed(ms)).small());
        }
        if let Some(parent) = row.parent {
            ui.label(
                crate::ui_theme::mono(format!(
                    "{}: {}",
                    t("sx.activity.parent"),
                    events[parent]
                        .tool_name
                        .as_deref()
                        .unwrap_or(t("desktop.tool"))
                ))
                .small(),
            );
        }
    });
    let output_only = ev.kind == EventKind::ToolResult;
    let key = ui.make_persistent_id(("detail", row.event));
    let mut tab = ui.data(|d| d.get_temp::<usize>(key)).unwrap_or(usize::from(
        output_only || row.status == Status::Failed && result.is_some(),
    ));
    ui.horizontal_wrapped(|ui| {
        if !output_only {
            ui.selectable_value(&mut tab, 0, t("stats.input"));
        }
        if result.is_some() || output_only {
            ui.selectable_value(&mut tab, 1, t("stats.output"));
        }
        ui.selectable_value(&mut tab, 2, t("sx.activity.raw"));
    });
    ui.data_mut(|d| d.insert_temp(key, tab));
    let raw;
    let text = match tab {
        2 => {
            raw = serde_json::to_string_pretty(&(ev, result)).unwrap_or_default();
            raw.as_str()
        }
        1 => result.unwrap_or(ev).text.as_str(),
        _ => ev.text.as_str(),
    };
    original_input(ui, text);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn desktop_activity_has_no_rails_and_supported_markers() {
        let ctx = egui::Context::default();
        crate::configure_fonts_and_theme(&ctx);
        let events = [SessionEvent {
            time: None,
            kind: EventKind::ToolCall,
            text: "cargo test".into(),
            tool_name: Some("bash".into()),
            meta: sessions::ToolMeta {
                completed: true,
                ..Default::default()
            },
        }];
        let mut view = Timeline {
            rows: rows(&events, false),
            ..Default::default()
        };
        view.update(&events);
        let output = ctx.run(Default::default(), |ctx| {
            ctx.fonts(|fonts| assert!(fonts.has_glyphs(&egui::FontId::proportional(14.), "✓●↳")));
            egui::CentralPanel::default().show(ctx, |ui| {
                view.conversation(ui, &events, false, false, false, |_| {});
            });
        });
        let rails = output.shapes.iter().filter(|s| {
            matches!(&s.shape, egui::Shape::LineSegment { points, .. }
                if points[0].x == points[1].x && (points[1].y - points[0].y).abs() > 8.)
        });
        assert_eq!(rails.count(), 0);
        assert!(output.shapes.iter().any(|s| matches!(&s.shape, egui::Shape::Text(t) if t.galley.text().contains(category_name(view.rows[0].category)))));
    }

    #[test]
    fn projection_preserves_parallel_work_and_removes_idle_only_in_duration_mode() {
        let times = [(100, 20), (110, 5), (140, 0)];
        assert_eq!(
            projection(Mode::Actual, &times),
            [(0., 0.5), (0.25, 0.375), (1., 1.)]
        );
        assert_eq!(
            projection(Mode::Duration, &times),
            [(0., 1.), (0.5, 0.75), (1., 1.)]
        );
        assert_eq!(projection(Mode::Sequence, &times)[1], (1. / 3., 2. / 3.));
    }

    #[test]
    fn virtual_ledger_and_inspector_fit_narrow_and_wide_layouts() {
        let events: Vec<_> = (0..1200)
            .map(|i| SessionEvent {
                time: None,
                kind: EventKind::ToolCall,
                text: format!("command-{i}"),
                tool_name: Some("bash".into()),
                meta: Default::default(),
            })
            .collect();
        let mut view = Timeline {
            rows: rows(&events, false),
            selected: Some(1199),
            ..Default::default()
        };
        view.update(&events);
        for width in [360., 840.] {
            let ctx = crate::ui_theme::test_context();
            let input = egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(
                    egui::Pos2::ZERO,
                    egui::vec2(width, 430.),
                )),
                ..Default::default()
            };
            let mut follow = false;
            let out = ctx.run(input, |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| {
                    let size = ui.available_size();
                    view.chart(ui, &events);
                    view.ledger(ui, &events, &mut follow, Some(1199), false, false);
                    assert!(
                        ui.min_size().x <= size.x + 1.,
                        "width {width}: {:?}",
                        ui.min_size()
                    );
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
            assert!(
                labels.len() < 100
                    && labels.contains(&t("sx.activity.raw"))
                    && labels.iter().any(|s| s.contains("command-1199")),
                "{labels:?}"
            );
        }
    }

    #[test]
    fn output_search_and_errors_keep_the_call_and_override_folding() {
        let events: Vec<_> = [
            (EventKind::User, "start"),
            (EventKind::ToolCall, "read"),
            (EventKind::ToolResult, "denied"),
        ]
        .into_iter()
        .map(|(kind, text)| SessionEvent {
            time: None,
            kind,
            text: text.to_string(),
            tool_name: None,
            meta: sessions::ToolMeta {
                is_error: kind == EventKind::ToolResult,
                ..Default::default()
            },
        })
        .collect();
        let mut view = Timeline {
            rows: rows(&events, false),
            ..Default::default()
        };
        view.folded.insert(0);
        view.update(&events);
        assert_eq!(view.visible, [0]);
        view.search = "DENIED".into();
        view.errors = true;
        view.update(&events);
        assert_eq!(view.visible, [1]);
        assert_eq!(view.rows[1].result, Some(2));
    }
}
