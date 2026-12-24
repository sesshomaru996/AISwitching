use super::*;
use chrono::{Datelike, NaiveDate, NaiveDateTime, Timelike};
use egui::{Align2, FontId, Rect, Ui, pos2, vec2};
use ui_theme::{self as ds, cell};

fn position(today: NaiveDate, at: NaiveDateTime) -> f32 {
    ((at.date() - today).num_days() as f32 + at.time().num_seconds_from_midnight() as f32 / 86400.)
        / 7.
}
fn label_left(tick: f32, width: f32, end: f32) -> f32 {
    if tick + ds::SM + width <= end {
        tick + ds::SM
    } else {
        tick - ds::SM - width
    }
}
fn day(d: NaiveDate) -> &'static str {
    t([
        "seven.mon",
        "seven.tue",
        "seven.wed",
        "seven.thu",
        "seven.fri",
        "seven.sat",
        "seven.sun",
    ][d.weekday().num_days_from_monday() as usize])
}
use quota::WindowKind;

fn limit(windows: &[QuotaWindow], kind: WindowKind) -> Option<&QuotaWindow> {
    windows.iter().filter(|w| w.kind() == kind).min_by(|a, b| {
        a.disabled
            .cmp(&b.disabled)
            .then_with(|| a.remaining_percent.total_cmp(&b.remaining_percent))
    })
}

fn percent(window: Option<&QuotaWindow>) -> String {
    match window {
        Some(w) if w.disabled => t("seven.disabled").into(),
        Some(w) => format!("{:.0}%", w.remaining_percent),
        None => "–".into(),
    }
}

fn reason(
    pid: ProviderId,
    active: bool,
    checking: bool,
    expired: bool,
    paused: Option<DateTime<Utc>>,
    state: Option<&QuotaState>,
) -> String {
    if checking {
        return t("ui.checking").into();
    }
    if expired
        || matches!(state,Some(QuotaState::Message(m)) if i18n::matches("quota.mod.expired",m))
    {
        return t("seven.sign_in").into();
    }
    if let Some(at) = paused {
        return tr!("ui.paused", time = at.with_timezone(&Local).format("%H:%M"));
    }
    state.map_or_else(|| t("seven.unchecked").into(), |s| message(s, pid, active))
}

struct Row {
    profile: Profile,
    active: bool,
    attention: bool,
    checking: bool,
    threshold: f32,
    reached: bool,
    name: String,
    weekly: Option<QuotaWindow>,
    short: Option<QuotaWindow>,
    reset: Option<DateTime<Utc>>,
    depletion: Option<DateTime<Utc>>,
    forecast: String,
    reason: String,
    stale: Option<String>,
}
impl Row {
    fn endpoint(&self) -> bool {
        matches!(self.profile.info.auth_kind.as_str(), "endpoint" | "apikey")
    }
    fn risk(&self) -> bool {
        matches!((self.depletion,self.reset),(Some(a),Some(b)) if a<b)
    }
    fn new(c: &AppCore, p: &Profile, now: DateTime<Utc>, paused: Option<DateTime<Utc>>) -> Self {
        let pid = p.provider;
        let active = c.displayed_active_id(pid) == Some(p.id);
        let checking = c.quota_loading.contains(&p.id);
        let expired = discovery::expiry(&p.info).is_some_and(|d| d <= now);
        let threshold = c.settings.threshold(p.id);
        let entry = c
            .quotas
            .get(pid, p.id)
            .filter(|_| p.info.auth_kind == "oauth");
        let state = entry.map(|e| &e.report.state);
        let stale = entry.filter(|e| e.error.is_some() || quota::cache::stale(&e.report, now));
        let mut attention = expired || stale.is_some();
        attention |= state
            .is_some_and(|s| !matches!(s, QuotaState::Ok { .. }) || s.needs_attention(threshold));
        let windows = state.map_or(&[][..], QuotaState::primary_windows);
        let weekly = limit(windows, WindowKind::Weekly);
        let short = limit(windows, WindowKind::FiveHour);
        let window = weekly.filter(|w| !w.disabled);
        let reset = window.and_then(|w| w.reset_at);
        let depletion = entry
            .zip(window)
            .filter(|_| stale.is_none())
            .and_then(|(e, w)| e.history.depletion(w, now));
        let forecast = match depletion.zip(reset) {
            Some((at, r)) if at < r => tr!(
                "seven.risk",
                when = format_local_short(at),
                reset = format_local_short(r)
            ),
            Some(_) => t("seven.safe").into(),
            None => t("seven.unknown").into(),
        };
        let reason = if weekly.is_some_and(|w| w.disabled) {
            t("seven.disabled").into()
        } else if window.is_some() && reset.is_none() {
            t("seven.no_reset").into()
        } else {
            reason(
                pid,
                active,
                checking,
                expired,
                paused,
                entry
                    .and_then(|e| e.error.as_ref())
                    .map(|r| &r.state)
                    .or(state),
            )
        };
        Self {
            profile: p.clone(),
            active,
            attention,
            checking,
            reached: matches!(
                state,
                Some(QuotaState::Ok {
                    limit_reached: true,
                    ..
                })
            ),
            threshold,
            name: cockpit::name(p, c.settings.privacy),
            weekly: weekly.cloned(),
            short: short.cloned(),
            reset,
            depletion,
            forecast,
            reason,
            stale: stale.map(|e| {
                tr!(
                    "seven.stale",
                    minutes = (now - e.report.fetched_at).num_minutes().max(0)
                )
            }),
        }
    }
}
// Short-lived values; boxing the large variant buys nothing.
#[allow(clippy::large_enum_variant)]
enum Line {
    Tool(ProviderId),
    Account(Row),
}
#[derive(PartialEq)]
struct Stamp(
    Uuid,
    DateTime<Utc>,
    Option<DateTime<Utc>>,
    Option<DateTime<Utc>>,
    Option<DateTime<Utc>>,
    bool,
);
fn stamp(c: &AppCore, p: &Profile) -> Stamp {
    let e = c.quotas.get(p.provider, p.id);
    Stamp(
        p.id,
        p.updated_at,
        p.last_used,
        e.map(|e| e.report.fetched_at),
        e.and_then(|e| e.error.as_ref().map(|r| r.fetched_at)),
        c.quota_loading.contains(&p.id),
    )
}
#[derive(Default)]
pub(super) struct Schedule {
    pub overlay: bool,
    #[cfg(test)]
    pub expand_sections: bool,
    lines: Arc<Vec<Line>>,
    stamps: Vec<Stamp>,
    settings: Option<AppSettings>,
    filter: ProfileFilter,
    group: String,
    archived: bool,
    active: HashMap<ProviderId, Uuid>,
    minute: i64,
    lang: &'static str,
    paused: [Option<DateTime<Utc>>; 3],
}
impl Schedule {
    fn rows(
        &mut self,
        c: &AppCore,
        filter: &ProfileFilter,
        group: &str,
        archived: bool,
        now: DateTime<Utc>,
    ) -> Arc<Vec<Line>> {
        let profiles = c.vault.profiles();
        let minute = now.timestamp() / 60;
        let active = c.active_map();
        let paused = ALL_PROVIDERS.map(|pid| c.scheduler.blocked_until(pid, &c.quotas, now));
        if self.settings.as_ref() == Some(&c.settings)
            && self.minute == minute
            && self.active == active
            && self.paused == paused
            && self.lang == t("seven.title")
            && self.filter == *filter
            && self.group == group
            && self.archived == archived
            && self.stamps.len() == profiles.len()
            && self
                .stamps
                .iter()
                .zip(profiles)
                .all(|(s, p)| *s == stamp(c, p))
        {
            return self.lines.clone();
        }
        self.stamps = profiles.iter().map(|p| stamp(c, p)).collect();
        self.settings = Some(c.settings.clone());
        self.minute = minute;
        self.active = active;
        self.paused = paused;
        self.lang = t("seven.title");
        self.filter = filter.clone();
        self.group = group.into();
        self.archived = archived;
        let reports = profiles
            .iter()
            .filter_map(|p| {
                let e = c.quotas.get(p.provider, p.id)?;
                Some((
                    p.id,
                    if filter.sort == ProfileSort::Health {
                        e.error.as_ref().unwrap_or(&e.report)
                    } else {
                        &e.report
                    }
                    .clone(),
                ))
            })
            .collect();
        let mut sorted = store::filter_and_sort_profiles(profiles, filter, &reports);
        sorted.retain(|p| {
            c.settings.archived.contains(&p.id) == archived
                && (group.is_empty() || c.settings.groups.get(&p.id).is_some_and(|g| g == group))
        });
        sorted.sort_by_key(|p| {
            (
                self.active.get(&p.provider) != Some(&p.id),
                filter.sort == ProfileSort::Default && !c.settings.favorites.contains(&p.id),
            )
        });
        let mut lines = vec![];
        for (pid, pause) in ALL_PROVIDERS.into_iter().zip(paused) {
            let mut accounts = sorted.iter().filter(|p| p.provider == pid).peekable();
            if accounts.peek().is_none() {
                continue;
            }
            lines.push(Line::Tool(pid));
            lines.extend(accounts.map(|p| Line::Account(Row::new(c, p, now, pause))));
        }
        self.lines = Arc::new(lines);
        self.lines.clone()
    }
}

struct Columns {
    account: Rect,
    short: Rect,
    weekly: Rect,
    axis: Rect,
}
impl Columns {
    fn new(r: Rect) -> Self {
        let col = |a, b| Rect::from_x_y_ranges(r.left() + a..=r.left() + b, r.y_range());
        let account = (r.width() - 530.).clamp(136., 210.);
        Self {
            account: col(0., account),
            short: col(account + 8., account + 92.),
            weekly: col(account + 104., account + 172.),
            axis: col(account + 184., r.width()),
        }
    }
}
fn small() -> FontId {
    FontId::proportional(ds::SECONDARY)
}
fn axis_header(ui: &mut Ui, today: NaiveDate) {
    let (r, _) = ui.allocate_exact_size(vec2(ui.available_width(), 32.), egui::Sense::hover());
    let cols = Columns::new(r);
    let p = ds::palette(ui);
    cell(
        ui,
        cols.account,
        t("seven.account"),
        small(),
        p.text_muted,
        Align2::LEFT_CENTER,
    );
    for (rect, key) in [(cols.short, "seven.short"), (cols.weekly, "seven.weekly")] {
        cell(
            ui,
            rect,
            t(key),
            small(),
            p.text_muted,
            Align2::RIGHT_CENTER,
        );
    }
    let w = cols.axis.width() / 7.;
    for i in 0..7 {
        let d = today + chrono::Duration::days(i);
        let a = cols.axis.left() + w * i as f32;
        let rect = Rect::from_x_y_ranges(a..=a + w, r.y_range());
        cell(
            ui,
            rect,
            &if w < 53. {
                d.day().to_string()
            } else {
                format!("{} {}", day(d), d.day())
            },
            small(),
            p.text_muted,
            Align2::CENTER_CENTER,
        );
    }
}
fn grid(ui: &Ui, axis: Rect, now: f32) {
    let p = ds::palette(ui);
    for i in 0..7 {
        ui.painter().vline(
            axis.left() + axis.width() * i as f32 / 7.,
            axis.y_range(),
            Stroke::new(1_f32, p.divider),
        );
    }
    ui.painter().vline(
        axis.left() + axis.width() * now,
        axis.y_range(),
        Stroke::new(1_f32, p.accent),
    );
}
fn paint_row(
    ui: &Ui,
    r: Rect,
    row: &Row,
    selected: bool,
    hover: bool,
    now: DateTime<Utc>,
    endpoint: Option<&(String, String)>,
) -> String {
    let cols = Columns::new(r);
    let p = ds::palette(ui);
    let bg = if hover {
        p.border
    } else if selected {
        p.row_selected
    } else {
        p.canvas
    };
    let paint = ui.painter_at(r);
    paint.rect_filled(r, ds::RADIUS, bg);
    if row.active {
        paint.circle_filled(pos2(r.left() + 9., r.center().y), 4., p.active_dot);
    }
    let mut name = cols.account;
    name.min.x += 20.;
    if let Some(age) = &row.stale {
        let mut bottom = name;
        bottom.min.y = r.center().y;
        name.max.y = r.center().y;
        cell(ui, bottom, age, small(), p.text_muted, Align2::LEFT_CENTER);
    }
    cell(
        ui,
        name,
        &row.name,
        FontId::proportional(ds::BODY),
        p.text,
        Align2::LEFT_CENTER,
    );
    if let Some((_, balance)) = endpoint {
        cell(
            ui,
            cols.short.union(cols.weekly),
            balance,
            FontId::monospace(ds::BODY),
            p.text_strong,
            Align2::RIGHT_CENTER,
        );
    }
    let axis = cols.axis;
    let today = now.with_timezone(&Local).date_naive();
    for (rect, window, short) in [
        (cols.short, row.short.as_ref(), true),
        (cols.weekly, row.weekly.as_ref(), false),
    ] {
        if endpoint.is_some() {
            break;
        }
        let enabled = window.filter(|w| !w.disabled);
        let low = enabled.is_some_and(|w| w.remaining_percent < row.threshold);
        let mut value = rect;
        value.max.y = rect.center().y - 2.;
        cell(
            ui,
            value,
            &percent(window),
            if enabled.is_some() {
                FontId::monospace(ds::BODY)
            } else {
                small()
            },
            if low {
                p.warning
            } else if enabled.is_none() {
                p.text_muted
            } else {
                p.text_strong
            },
            Align2::RIGHT_CENTER,
        );
        if let Some(w) = enabled {
            let track = Rect::from_min_size(
                pos2(rect.right() - 56., rect.center().y - 1.),
                vec2(56., 3.),
            );
            ds::meter(
                ui,
                track,
                w.remaining_percent,
                if low { p.warning } else { p.bar_active },
            );
            if short && let Some(at) = w.reset_at {
                let dt = at.with_timezone(&Local);
                let stamp = dt.format(if dt.date_naive() == today {
                    "%H:%M"
                } else {
                    "%d/%m %H:%M"
                });
                let mut bottom = rect;
                bottom.min.y = track.bottom();
                cell(
                    ui,
                    bottom,
                    &stamp.to_string(),
                    small(),
                    p.text_muted,
                    Align2::RIGHT_CENTER,
                );
            }
        }
    }
    let fraction = |dt: DateTime<Utc>| position(today, dt.with_timezone(&Local).naive_local());
    let current = fraction(now);
    grid(ui, axis, current);
    let start = axis.left() + axis.width() * current;
    let Some(reset) = row.reset.filter(|_| endpoint.is_none()) else {
        let text = endpoint.map_or_else(|| row.reason.clone(), |e| e.0.clone());
        let area = Rect::from_x_y_ranges(start + ds::SM..=axis.right(), axis.y_range());
        cell(ui, area, &text, small(), p.text_muted, Align2::LEFT_CENTER);
        return text;
    };
    let x = |dt| axis.left() + axis.width() * fraction(dt).clamp(current, 1.);
    let tick = x(reset).min(axis.right() - 1.);
    let y = axis.center().y;
    let dt = reset.with_timezone(&Local);
    let label = if fraction(reset) >= 1. || reset <= now {
        dt.format("%d/%m %H:%M").to_string()
    } else {
        format!("{} {}", day(dt.date_naive()), dt.format("%H:%M"))
    };
    let g = paint.layout_no_wrap(label.clone(), FontId::monospace(ds::SECONDARY), p.text);
    let left = label_left(tick, g.size().x, axis.right()).max(axis.left());
    // Keep a late reset label above the bar so it cannot hide a short hatch.
    let before = left < tick;
    let bar = |a, b| {
        Rect::from_x_y_ranges(
            a..=b,
            if before {
                y + 1.0..=y + 15.
            } else {
                y - 9.0..=y + 9.
            },
        )
    };
    let end = row
        .depletion
        .filter(|_| row.risk())
        .map(x)
        .unwrap_or(tick)
        .min(tick);
    let color = if row.active {
        p.bar_active
    } else {
        p.bar_other
    };
    if end > start {
        paint.rect_filled(
            bar(start, end),
            ds::RADIUS,
            if row.stale.is_some() {
                color.gamma_multiply(0.5)
            } else {
                color
            },
        );
    }
    if row.risk() {
        ds::hatch(&paint, bar(end, tick), p.hatch);
    }
    paint.vline(tick, y - 14.0..=y + 14., Stroke::new(2_f32, p.text_strong));
    let top = if before {
        y - g.size().y - 1.
    } else {
        y - g.size().y / 2.
    };
    let rect = Rect::from_min_size(pos2(left, top), g.size());
    paint.rect_filled(rect.expand(1.), 2., bg);
    paint.galley(rect.min, g, p.text);
    label
}

impl App {
    fn add_account(&mut self, ui: &mut Ui) {
        if ds::enabled_primary(ui, !self.stats.privacy, t("ui.add_account")).clicked() {
            self.login_session = None;
            self.login_handled = false;
            self.modal = Some(Modal::AddAccount {
                provider: ProviderId::Codex,
            });
        }
    }
    fn clear_filters(&mut self) {
        self.filter = Default::default();
        self.desk.archived = false;
        self.desk.group.clear();
    }
    pub(super) fn quota_actions(&mut self, ui: &mut Ui) {
        self.add_account(ui);
        self.import_menu(ui);
        let busy = {
            let c = self.core.lock().unwrap();
            !c.quota_loading.is_empty() || ALL_PROVIDERS.iter().any(|&pid| c.scheduler.busy(pid))
        };
        if ui
            .add_enabled_ui(!busy, |ui| {
                ds::button(
                    ui,
                    t(if busy {
                        "ui.checking"
                    } else {
                        "seven.check_all"
                    }),
                )
            })
            .inner
            .clicked()
        {
            let _ = self.cmd_tx.send(ControllerCmd::CheckQuotaNow);
        }
        ds::menu(ui, t("seven.filter"), |ui| {
            ui.set_width(300.);
            ds::search_input(ui, &mut self.filter.query, t("ui.search_profiles"));
            let mut tags = vec![(None, t("ui.all_tags"))];
            tags.extend(
                ALL_COLOR_TAGS
                    .into_iter()
                    .filter(|tag| *tag != ColorTag::None)
                    .map(|tag| (Some(tag), tag.label())),
            );
            ds::select(ui, t("ui.color_tag"), &mut self.filter.color_tag, &tags);
            ds::select(
                ui,
                t("seven.sort"),
                &mut self.filter.sort,
                &ProfileSort::ALL.map(|s| (s, s.label())),
            );
            if !self.stats.privacy {
                let c = self.core.lock().unwrap();
                let mut choices = vec![(String::new(), t("desk.all"))];
                choices.extend(
                    c.settings
                        .groups
                        .values()
                        .collect::<std::collections::BTreeSet<_>>()
                        .into_iter()
                        .map(|g| (g.clone(), g.as_str())),
                );
                ds::select(ui, t("desk.group"), &mut self.desk.group, &choices);
            }
            ds::toggle_row(ui, &mut self.desk.archived, t("desk.archived"), None);
            if ds::quiet_button(ui, t("ui.clear_filters")).clicked() {
                self.clear_filters();
            }
        });
    }
    fn chips(&mut self, ui: &mut Ui) {
        if self.filter == ProfileFilter::default()
            && !self.desk.archived
            && self.desk.group.is_empty()
        {
            return;
        }
        ui.horizontal_wrapped(|ui| {
            let mut remove = |s: &str| ds::quiet_button(ui, &format!("{s} ×")).clicked();
            if !self.filter.query.is_empty() && remove(&self.filter.query) {
                self.filter.query.clear();
            }
            if let Some(tag) = self.filter.color_tag
                && remove(tag.label())
            {
                self.filter.color_tag = None;
            }
            if self.filter.sort != ProfileSort::Default && remove(self.filter.sort.label()) {
                self.filter.sort = ProfileSort::Default;
            }
            if !self.desk.group.is_empty() && remove(&self.desk.group) {
                self.desk.group.clear();
            }
            if self.desk.archived && remove(t("desk.archived")) {
                self.desk.archived = false;
            }
        });
    }
    fn tool_line(&self, ui: &Ui, r: Rect, pid: ProviderId) {
        let c = self.core.lock().unwrap();
        let mut labels = vec![c.local_status(pid).to_string()];
        if let Some(s) = c.statuses.get(&pid) {
            labels.push(
                t(if s.installed {
                    "ui.installed"
                } else if pid == ProviderId::Claude && c.claude_desktop.is_some() {
                    "ui.desktop_only"
                } else {
                    "ui.missing"
                })
                .into(),
            );
            if !c.settings.privacy {
                if pid == ProviderId::Agy && !s.logged_in {
                    labels.push(agy_read_message(
                        s.warning.as_deref(),
                        c.running_procs.get(&pid).is_some_and(|p| !p.is_empty()),
                    ));
                } else if let Some(w) = &s.warning {
                    labels.push(w.clone());
                }
            }
        }
        if pid == ProviderId::Codex
            && let Some(mode) = &c.codex_mode
        {
            labels.push(mode.clone());
        }
        // With a Claude Code login the account rows already show this.
        if pid == ProviderId::Claude
            && c.statuses.get(&pid).is_some_and(|s| !s.logged_in)
            && let Some(desktop) = &c.claude_desktop
        {
            if !c.settings.privacy
                && let Some(account) = &desktop.account
            {
                labels.push(account.clone());
            }
            if let Some(usage) = &desktop.usage {
                labels.push(tr!(
                    "ui.desktop_usage",
                    five = format!("{:.0}", usage.five_hour),
                    week = format!("{:.0}", usage.weekly),
                    time = usage.at.with_timezone(&Local).format("%d/%m %H:%M")
                ));
            }
        }
        if let Some(at) = c.scheduler.blocked_until(pid, &c.quotas, Utc::now()) {
            labels.insert(
                0,
                tr!("ui.paused", time = at.with_timezone(&Local).format("%H:%M")),
            );
        }
        let p = ds::palette(ui);
        let mut top = r;
        top.max.y = r.center().y + 1.;
        cell(
            ui,
            top,
            pid.display_name(),
            FontId::new(ds::SECTION, ds::named("semibold")),
            p.text_strong,
            Align2::LEFT_CENTER,
        );
        let mut bottom = r;
        bottom.min.y = top.max.y;
        cell(
            ui,
            bottom,
            &labels.join(" · "),
            small(),
            p.text_muted,
            Align2::LEFT_CENTER,
        );
    }
    pub(super) fn quota_page(&mut self, ui: &mut Ui) {
        let now = Utc::now();
        let (lines, empty, compact) = {
            let c = self.core.lock().unwrap();
            (
                self.desk.schedule.rows(
                    &c,
                    &self.filter,
                    &self.desk.group,
                    self.desk.archived,
                    now,
                ),
                c.vault.profiles().is_empty(),
                c.settings.compact,
            )
        };
        let accounts = || {
            lines.iter().enumerate().filter_map(|(i, l)| match l {
                Line::Account(row) => Some((i, row)),
                _ => None,
            })
        };
        let Some(first) = accounts().min_by_key(|(_, r)| (!r.attention, !r.active && !r.attention))
        else {
            self.desk.schedule.overlay = false;
            self.schedule_canvas(ui, |this, ui| {
                if empty {
                    ds::empty_state(ui, t("seven.empty"), t("seven.hint"), |ui| {
                        this.import_menu(ui);
                        this.add_account(ui);
                    });
                } else {
                    ds::empty_state(ui, t("ui.no_matches"), "", |ui| {
                        if ds::button(ui, t("ui.clear_filters")).clicked() {
                            this.clear_filters();
                        }
                    });
                }
            });
            return;
        };
        let mut selected = accounts()
            .find(|(_, r)| Some(r.profile.id) == self.desk.detail)
            .unwrap_or(first);
        let wide = ui.ctx().screen_rect().width() >= 1100.;
        let mut moved = false;
        if !ui.ctx().wants_keyboard_input()
            && !self.desk.busy()
            && self.modal.is_none()
            && (wide || !self.desk.schedule.overlay)
        {
            if ui.input(|i| i.key_pressed(egui::Key::ArrowDown))
                && let Some(next) = accounts().find(|(i, _)| *i > selected.0)
            {
                selected = next;
                moved = true;
            }
            if ui.input(|i| i.key_pressed(egui::Key::ArrowUp))
                && let Some(prev) = accounts().take_while(|(i, _)| *i < selected.0).last()
            {
                selected = prev;
                moved = true;
            }
        }
        if !wide
            && !self.desk.schedule.overlay
            && !self.desk.busy()
            && self.modal.is_none()
            && !ui.ctx().wants_keyboard_input()
            && ui.input(|i| i.key_pressed(egui::Key::Enter))
        {
            self.desk.schedule.overlay = true;
        }
        self.desk.detail = Some(selected.1.profile.id);
        let mut open = wide || self.desk.schedule.overlay;
        ds::detail_panel(ui, &mut open, |ui| {
            let mut body = |ui: &mut Ui| {
                ui.push_id(selected.1.profile.id, |ui| {
                    self.account_panel(ui, selected.1)
                });
            };
            if wide {
                egui::ScrollArea::vertical()
                    .id_salt("account_detail")
                    .auto_shrink([false, false])
                    .show(ui, body);
            } else {
                body(ui);
            }
        });
        self.desk.schedule.overlay = !wide
            && open
            && self.page == ActivePage::Quota
            && self.modal.is_none()
            && self.pre_switch_rx.is_none();
        self.schedule_canvas(ui, |this, ui| {
            let h = if compact { 44. } else { 48. };
            axis_header(ui, now.with_timezone(&Local).date_naive());
            let max = (ui.available_height() - 110.).max(h);
            ui.scope(|ui| {
                ui.spacing_mut().item_spacing.y = 0.;
                let mut scroll = egui::ScrollArea::vertical()
                    .id_salt("seven_days")
                    .max_height(max)
                    .auto_shrink([false, false]);
                if moved {
                    scroll = scroll
                        .vertical_scroll_offset((selected.0 as f32 * h - (max - h) * 0.5).max(0.));
                }
                scroll.show_rows(ui, h, lines.len(), |ui, range| {
                    for i in range {
                        match &lines[i] {
                            Line::Tool(pid) => {
                                let (rect, _) = ui.allocate_exact_size(
                                    vec2(ui.available_width(), h),
                                    egui::Sense::hover(),
                                );
                                this.tool_line(ui, rect, *pid);
                            }
                            Line::Account(row) => {
                                let (rect, response) = ui.allocate_exact_size(
                                    vec2(ui.available_width(), h),
                                    egui::Sense::click(),
                                );
                                let chosen = i == selected.0;
                                let endpoint = row
                                    .endpoint()
                                    .then(|| this.live_status(&row.profile, ui.ctx(), false));
                                let reset = paint_row(
                                    ui,
                                    rect,
                                    row,
                                    chosen,
                                    response.hovered(),
                                    now,
                                    endpoint.as_ref(),
                                );
                                let label = if row.endpoint() {
                                    format!(
                                        "{} · {} · {reset}",
                                        row.name,
                                        endpoint.as_ref().map_or("–", |e| &e.1)
                                    )
                                } else {
                                    let short = row.short.as_ref();
                                    let at = short
                                        .filter(|w| !w.disabled)
                                        .and_then(|w| w.reset_at)
                                        .map(format_local_short)
                                        .unwrap_or_default();
                                    format!(
                                        "{} · {} {} {at} · {} {} · {reset} · {}",
                                        row.name,
                                        t("seven.short"),
                                        percent(short),
                                        t("seven.weekly"),
                                        percent(row.weekly.as_ref()),
                                        row.forecast
                                    )
                                };
                                response.widget_info(|| {
                                    egui::WidgetInfo::selected(
                                        egui::WidgetType::SelectableLabel,
                                        true,
                                        chosen,
                                        &label,
                                    )
                                });
                                if response.clicked() {
                                    this.desk.detail = Some(row.profile.id);
                                    this.desk.schedule.overlay = !wide;
                                    response.surrender_focus();
                                    ui.ctx().request_repaint();
                                }
                                response.on_hover_text(label);
                            }
                        }
                    }
                });
            });
            this.legend(ui);
        });
    }
    fn schedule_canvas(&mut self, ui: &mut Ui, body: impl FnOnce(&mut Self, &mut Ui)) {
        egui::CentralPanel::default()
            .frame(egui::Frame::NONE.inner_margin(ds::LG as i8))
            .show_inside(ui, |ui| {
                if !self.shell_header(ui, t("seven.title")) {
                    self.chips(ui);
                    body(self, ui);
                }
            });
    }
    fn legend(&mut self, ui: &mut Ui) {
        let p = ds::palette(ui);
        ui.horizontal_wrapped(|ui| {
            ui.spacing_mut().interact_size.y = 20.;
            for (i, key) in ["desk.in_use", "seven.dry", "seven.reset"]
                .into_iter()
                .enumerate()
            {
                let (r, _) = ui.allocate_exact_size(
                    vec2(if i == 2 { 2. } else { 22. }, 12.),
                    egui::Sense::hover(),
                );
                match i {
                    0 => {
                        ui.painter().rect_filled(r, 3., p.bar_active);
                    }
                    1 => ds::hatch(ui.painter(), r, p.hatch),
                    _ => {
                        ui.painter().rect_filled(r, 0., p.text_strong);
                    }
                }
                ui.add(
                    egui::Label::new(
                        RichText::new(t(key))
                            .size(ds::SECONDARY)
                            .color(p.text_muted),
                    )
                    .extend(),
                );
            }
            ui.add(
                egui::Label::new(
                    RichText::new(t("seven.legend"))
                        .size(ds::SECONDARY)
                        .color(p.text_muted),
                )
                .extend(),
            );
        });
        ui.horizontal_wrapped(|ui| {
            let count = self
                .sessions_state
                .lock()
                .unwrap()
                .sessions
                .iter()
                .filter(|s| {
                    s.in_tab(sessions::SessionTab::Working)
                        || s.activity.attention() && s.status != SessionStatus::Finished
                })
                .count();
            let terminals = self.core.lock().unwrap().terminals.len();
            if ds::quiet_button(ui, &format!("{} · {}", t("seven.open"), crate::numbers::integer(count))).clicked() {
                self.open_sessions(None, None, None);
            }
            if let Some(n) = self.stats.today_tokens() {
                ui.separator();
                if ds::quiet_button(
                    ui,
                    &format!("{} · {}", t("desk.today"), crate::numbers::integer(n)),
                )
                .clicked()
                {
                    self.stats.filter_day(Local::now().date_naive());
                    self.go(ActivePage::Stats);
                }
            }
            if terminals > 0 {
                ui.separator();
                ui.add(
                    egui::Label::new(format!("{}: {}", t("desk.active_terminals"), crate::numbers::integer(terminals)))
                        .extend(),
                );
            }
            if let Some(week) = self.stats.week() {
                ds::menu(ui, t("desk.trend"), |ui| {
                    let peak = week.iter().copied().max().unwrap_or(0).max(1) as f32;
                    for (i, n) in week.into_iter().enumerate() {
                        let (track, _) =
                            ui.allocate_exact_size(vec2(180., ds::SM), egui::Sense::hover());
                        let fill = Rect::from_min_size(
                            track.min,
                            vec2(track.width() * n as f32 / peak, track.height()),
                        );
                        ui.painter().rect_filled(track, ds::RADIUS, p.divider);
                        ui.painter().rect_filled(fill, ds::RADIUS, p.bar_active);
                        let date = Local::now().date_naive() - chrono::Duration::days(6 - i as i64);
                        if ds::quiet_button(
                            ui,
                            &format!("{date} · {}", crate::numbers::integer(n)),
                        )
                        .clicked()
                        {
                            self.stats.filter_day(date);
                            self.go(ActivePage::Stats);
                            ui.close_menu();
                        }
                    }
                });
            }
        });
    }
}

fn menu_entries(
    active: bool,
    archived: bool,
    oauth: bool,
    pinned: bool,
    private: bool,
) -> Vec<&'static str> {
    let mut keys = vec![
        "desk.sessions",
        "main.stats",
        if pinned { "desk.unpin" } else { "desk.pin" },
    ];
    if archived {
        keys.push("desk.restore");
    } else if !active {
        keys.push("desk.archive");
    }
    if !private {
        if active {
            keys.push("ui.update_current");
        }
        if oauth {
            keys.push("seven.login");
        }
        keys.extend(["ui.edit", "desk.group", "ui.delete"]);
    }
    keys
}
impl App {
    fn more(&mut self, ui: &mut Ui, row: &Row, s: &AppSettings) {
        let p = &row.profile;
        let id = p.id;
        let archived = s.archived.contains(&id);
        let pinned = s.favorites.contains(&id);
        ds::full_menu(ui, t("seven.more"), |ui| {
            for key in menu_entries(
                row.active,
                archived,
                p.info.auth_kind == "oauth",
                pinned,
                s.privacy,
            ) {
                if key == "desk.group" {
                    let mut group = s.groups.get(&id).cloned().unwrap_or_default();
                    if ds::text_input(ui, t(key), &mut group, None).changed() {
                        group = group.chars().take(48).collect();
                        self.edit_preferences(|s| {
                            if group.is_empty() {
                                s.groups.remove(&id);
                            } else {
                                s.groups.insert(id, group);
                            }
                        });
                    }
                    continue;
                }
                let response = if key == "ui.delete" {
                    ui.add(ds::danger_button(ui, t(key)))
                } else {
                    ds::button(ui, t(key))
                };
                if !response.clicked() {
                    continue;
                }
                ui.close_menu();
                match key {
                    "desk.sessions" => self.open_sessions(Some(p.provider), Some(id), None),
                    "main.stats" => {
                        self.stats.filter_profile(id);
                        self.go(ActivePage::Stats);
                    }
                    "desk.pin" | "desk.unpin" => self.edit_preferences(|s| {
                        if pinned {
                            s.favorites.remove(&id);
                        } else {
                            s.favorites.insert(id);
                        }
                    }),
                    "desk.archive" | "desk.restore" => {
                        self.edit_preferences(|s| {
                            if archived {
                                s.archived.remove(&id);
                            } else {
                                s.archived.insert(id);
                            }
                        });
                        self.desk.archived = !archived;
                    }
                    "ui.update_current" => self.action_update_from_current(p.provider, id, &p.name),
                    "seven.login" => {
                        self.modal = Some(Modal::AddAccount {
                            provider: p.provider,
                        })
                    }
                    "ui.edit" => {
                        self.modal = Some(Modal::EditProfile {
                            id,
                            name: p.name.clone(),
                            note: p.note.clone().unwrap_or_default(),
                            color_tag: p.color_tag,
                        })
                    }
                    "ui.delete" => {
                        self.modal = Some(Modal::ConfirmDelete {
                            id,
                            name: p.name.clone(),
                        })
                    }
                    _ => unreachable!(),
                }
            }
        });
    }
    fn account_panel(&mut self, ui: &mut Ui, row: &Row) {
        let p = &row.profile;
        let id = p.id;
        let pid = p.provider;
        let palette = ds::palette(ui);
        let (s, entry) = {
            let c = self.core.lock().unwrap();
            (c.settings.clone(), c.quotas.get(pid, id).cloned())
        };
        let e = entry.as_ref();
        ui.colored_label(
            palette.text_muted,
            format!("{} · {}", pid.display_name(), cockpit::plan_label(p, e)),
        );
        ui.horizontal_wrapped(|ui| {
            ui.add(egui::Label::new(ds::semibold(&row.name).size(ds::PANEL)).wrap());
            if row.reached {
                ds::status_pill(ui, ds::Tone::Warning, t("main.limit"));
            } else if row.attention {
                ds::status_pill(ui, ds::Tone::Warning, t("seven.attention"));
            }
            if row.active {
                ds::status_pill(ui, ds::Tone::Neutral, t("desk.in_use"));
            }
        });
        if row.endpoint() {
            if !s.privacy {
                self.endpoint_panel(ui, p);
            }
        } else {
            if e.is_none_or(|e| e.report.state.primary_windows().is_empty()) {
                ui.label(&row.reason);
            } else if discovery::expiry(&p.info).is_some_and(|at| at <= Utc::now()) {
                ui.label(t("seven.sign_in"));
            }
            if let Some(e) = e {
                if let QuotaState::Ok { windows, .. } = &e.report.state {
                    for (i, group) in windows.chunk_by(|a, b| a.group == b.group).enumerate() {
                        let first = &group[0];
                        if let Some(name) = &first.group {
                            if i > 0 {
                                ui.add_space(16. - ui.spacing().item_spacing.y);
                                ui.separator();
                            }
                            ui.label(ds::semibold(name));
                            if let Some(models) = &first.description {
                                let mut job = egui::text::LayoutJob::simple(
                                    models.clone(),
                                    small(),
                                    palette.text_muted,
                                    ui.available_width(),
                                );
                                job.wrap.max_rows = 2;
                                ui.add(egui::Label::new(job)).on_hover_text(models);
                            }
                            if i > 0 {
                                ui.colored_label(palette.text_muted, t("seven.shown"));
                            }
                        }
                        for (index, w) in QuotaWindow::display_order(group).into_iter().enumerate() {
                            if index > 0 {
                                ui.add_space(ds::MD - ui.spacing().item_spacing.y);
                            }
                            let label = match w.kind() {
                                WindowKind::FiveHour => t("seven.short").into(),
                                WindowKind::Weekly => t("seven.weekly").into(),
                                WindowKind::Other => i18n::relocalize(&w.label),
                            };
                            let reset = if w.disabled {
                                String::new()
                            } else {
                                w.reset_at
                                    .map(|at| {
                                        format!("{} · {}", t("seven.reset"), format_local_short(at))
                                    })
                                    .unwrap_or_else(|| t("seven.no_reset").into())
                            };
                            ds::meter_row(
                                ui,
                                &label,
                                (!w.disabled).then_some(w.remaining_percent),
                                &reset,
                                e.report.state.counts(w).then_some(row.threshold),
                            );
                            if e.report.state.counts(w) && row.weekly.as_ref() == Some(w) {
                                ui.colored_label(
                                    if row.risk() {
                                        palette.warning
                                    } else {
                                        palette.text_muted
                                    },
                                    RichText::new(&row.forecast).size(ds::BODY),
                                );
                            }
                        }
                    }
                }
                let age = e.age(Utc::now());
                let time = e
                    .report
                    .fetched_at
                    .with_timezone(&Local)
                    .format("%H:%M")
                    .to_string();
                let mut job = egui::text::LayoutJob::default();
                for part in age.split_inclusive(&time) {
                    let words = part.strip_suffix(&time).unwrap_or(part);
                    job.append(
                        words,
                        0.,
                        egui::TextFormat::simple(
                            egui::FontId::proportional(ds::SECONDARY),
                            palette.text_muted,
                        ),
                    );
                    if words != part {
                        job.append(
                            &time,
                            0.,
                            egui::TextFormat::simple(
                                egui::FontId::monospace(ds::SECONDARY),
                                palette.text_muted,
                            ),
                        );
                    }
                }
                ui.label(job);
                render_cached_error(ui, e, pid, row.active);
            }
        }
        ui.separator();
        // A centred layout also centres the text of a full-width button.
        if !row.active
            && ui
                .vertical_centered(|ui| {
                    ui.add_enabled(
                        !s.archived.contains(&id),
                        ds::primary_widget(t("seven.switch"))
                            .min_size(vec2(ui.available_width(), ds::PRIMARY_HEIGHT)),
                    )
                })
                .inner
                .clicked()
        {
            self.action_request_switch(pid, id, ui.ctx());
        }
        ui.columns(2, |cols| {
            let ui = &mut cols[0];
            let label = t(if row.checking { "ui.checking" } else { "seven.check" });
            let button = ds::button_widget(ds::semibold(label))
                .min_size(vec2(ui.available_width(), ui.spacing().interact_size.y));
            let enabled = !row.checking && !(row.endpoint() && s.privacy);
            let check = ui
                .vertical_centered(|ui| ui.add_enabled(enabled, button))
                .inner;
            if row.endpoint() {
                if check.on_hover_text(t("ep.probe")).clicked() {
                    self.live_status(p, ui.ctx(), true);
                }
            } else if check.clicked() {
                self.start_quota_check(p, ui.ctx());
            }
            self.more(&mut cols[1], row, &s);
        });
        let sessions: Vec<_> = self
            .sessions_state
            .lock()
            .unwrap()
            .sessions
            .iter()
            .filter(|v| {
                v.tool == pid && v.profile_id == Some(id) && v.status != SessionStatus::Finished
            })
            .map(|v| {
                (
                    v.key(),
                    if s.privacy {
                        "•••".into()
                    } else {
                        v.title.clone()
                    },
                    if s.privacy || v.project_dir.is_none() {
                        v.activity.label(v.status).to_owned()
                    } else {
                        format!(
                            "{} · {}",
                            v.activity.label(v.status),
                            session_ui::project_text(v)
                        )
                    },
                )
            })
            .collect();
        #[cfg(test)]
        let expand = self.desk.schedule.expand_sections;
        #[cfg(not(test))]
        let expand = false;
        ds::section(
            ui,
            ("sessions", expand),
            t("seven.open"),
            &crate::numbers::integer(sessions.len()),
            expand,
            |ui| {
                for (key, title, status) in sessions {
                    if ds::list_item(ui, &title, &status, "").clicked() {
                        self.open_session(key);
                    }
                }
                if ds::quiet_button(ui, t("seven.view_all")).clicked() {
                    self.open_sessions(Some(pid), Some(id), None);
                }
            },
        );
        let pool = scheduler::pool(&self.core.lock().unwrap(), pid);
        ds::section(
            ui,
            ("routing", expand),
            t("seven.routing"),
            pool.as_ref().map_or("", |p| p.ready.as_str()),
            expand,
            |ui| {
                if let Some(pool) = &pool {
                    pool.show(ui);
                } else {
                    ds::key_value(ui, pid.display_name(), t("seven.no_route"));
                }
            },
        );
        let usage = self
            .stats
            .profile_tokens(id)
            .map(|n| crate::numbers::integer(n[0]))
            .unwrap_or_default();
        ds::section(
            ui,
            ("history", expand),
            t("seven.history"),
            &usage,
            expand,
            |ui| {
                if !s.privacy {
                    ds::key_value(
                        ui,
                        t("seven.last"),
                        &p.last_used
                            .map(format_local_dt)
                            .unwrap_or_else(|| t("ui.never_used").into()),
                    );
                    if p.name != p.display_name() {
                        ds::key_value(ui, t("seven.account"), &i18n::profile_label(&p.name));
                    }
                    if let Some(note) = &p.note {
                        ds::key_value(ui, t("seven.note"), note);
                    }
                    if let Some(group) = s.groups.get(&id) {
                        ds::key_value(ui, t("desk.group"), group);
                    }
                    if s.favorites.contains(&id) {
                        ds::status_pill(ui, ds::Tone::Neutral, t("desk.pinned"));
                    }
                    if p.color_tag != ColorTag::None {
                        ds::status_pill(ui, ds::Tone::Neutral, p.color_tag.label());
                    }
                }
                self.account_history(ui, p, e, &s);
                if let Some(e) = e {
                    self.stats.quota(ui, id, &e.report);
                }
                for (event, at) in Self::check_events(&self.core.lock().unwrap(), p) {
                    ds::key_value(ui, event, &format_local_short(at));
                }
            },
        );
        if !s.privacy && p.info.auth_kind == "oauth" {
            ds::section(
                ui,
                ("rules", expand),
                t("seven.rules"),
                &format!("{:.0}%", row.threshold),
                expand,
                |ui| {
                    let mut next = s.clone();
                    scheduler::account_rules(ui, &mut next, p);
                    if s.quota_policy != next.quota_policy {
                        self.edit_preferences(|s| s.quota_policy = next.quota_policy);
                    }
                },
            );
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn wall_clock_days_and_label_bounds() {
        let today = NaiveDate::from_ymd_opt(2026, 3, 8).unwrap();
        for offset in 0..=7 {
            let date = today + chrono::Duration::days(offset);
            assert_eq!(
                position(today, date.and_hms_opt(0, 0, 0).unwrap()),
                offset as f32 / 7.
            );
            assert_eq!(
                position(today, date.and_hms_opt(12, 0, 0).unwrap()),
                (offset as f32 + 0.5) / 7.
            );
        }
        for tick in [0., 100., 256., 320., 359.] {
            let x = label_left(tick, 92., 360.);
            assert!(x >= 0. && x + 92. <= 360.);
            assert!(x >= tick + 8. || x + 92. <= tick - 8.);
        }
    }
    #[test]
    fn windows_and_reasons() {
        let now = Utc::now();
        let window = |label: &str, pct, h| QuotaWindow {
            group: None,
            description: None,
            kind: None,
            label: label.into(),
            remaining_percent: pct,
            reset_at: Some(now + chrono::Duration::hours(h)),
            disabled: false,
        };
        let mut windows = [
            window("5h", 1., 5),
            window("seven_day", 50., 2),
            window("Model (weekly)", 10., 3),
        ];
        assert_eq!(limit(&windows, WindowKind::FiveHour), Some(&windows[0]));
        assert_eq!(limit(&windows, WindowKind::Weekly), Some(&windows[2]));
        windows[2].disabled = true;
        assert_eq!(limit(&windows, WindowKind::Weekly), Some(&windows[1]));
        assert!(limit(&windows[..1], WindowKind::Weekly).is_none());
        assert_eq!(percent(Some(&windows[2])), t("seven.disabled"));
        let why = |busy, expired, pause, state| {
            reason(ProviderId::Claude, true, busy, expired, pause, state)
        };
        assert_eq!(why(false, false, None, None), t("seven.unchecked"));
        assert_eq!(why(true, false, None, None), t("ui.checking"));
        assert_eq!(why(false, true, None, None), t("seven.sign_in"));
        assert!(
            why(false, false, Some(now), None)
                .contains(&now.with_timezone(&Local).format("%H:%M").to_string())
        );
        assert_eq!(
            why(
                false,
                false,
                None,
                Some(&QuotaState::Error("fixture".into()))
            ),
            "fixture"
        );
    }
    #[test]
    fn inventory_for_account_states() {
        for (pid, active, archived, oauth) in [
            (ProviderId::Codex, true, false, true),
            (ProviderId::Claude, false, false, true),
            (ProviderId::Claude, false, true, true),
            (ProviderId::Codex, false, false, false),
            (ProviderId::Agy, false, false, true),
        ] {
            let keys = menu_entries(active, archived, oauth, archived, false);
            assert_eq!(keys.last(), Some(&"ui.delete"), "{pid:?}");
            for key in [
                "desk.sessions",
                "main.stats",
                "ui.edit",
                "desk.group",
                if archived { "desk.unpin" } else { "desk.pin" },
            ] {
                assert!(keys.contains(&key));
            }
            assert_eq!(keys.contains(&"desk.archive"), !active && !archived);
            assert_eq!(keys.contains(&"desk.restore"), archived);
            assert_eq!(keys.contains(&"seven.login"), oauth);
            assert_eq!(keys.contains(&"ui.update_current"), active);
            assert!(!menu_entries(active, archived, oauth, false, true).contains(&"ui.delete"));
        }
    }
}
