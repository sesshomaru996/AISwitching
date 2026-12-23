use super::{QuotaReport, QuotaState, QuotaWindow, cache};
use crate::i18n::{relocalize, t};
use chrono::{DateTime, Duration, Local, Utc};
use eframe::egui;
use serde::{Deserialize, Serialize};
use std::sync::Arc;

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
struct Sample {
    at: DateTime<Utc>,
    windows: Vec<QuotaWindow>,
}

impl Sample {
    fn find(&self, window: &QuotaWindow, label: &str) -> Option<&QuotaWindow> {
        self.windows
            .iter()
            .find(|w| w.group == window.group && w.label == window.label)
            .or_else(|| self.windows.iter().find(|w| w.group == window.group && relocalize(&w.label) == label))
    }
}

// Entry is cloned for every card and tray refresh. Share immutable history, not copies of every label.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct History(Arc<Vec<Sample>>);

impl Serialize for History {
    fn serialize<S: serde::Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        self.0.as_ref().serialize(s)
    }
}
impl<'de> Deserialize<'de> for History {
    fn deserialize<D: serde::Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        let mut samples = Vec::deserialize(d)?;
        samples.drain(..samples.len().saturating_sub(512));
        Ok(Self(Arc::new(samples)))
    }
}

impl History {
    /// Real observations only, bounded so polling account cards stays cheap.
    pub(crate) fn recent(&self, window: &QuotaWindow) -> Vec<(i64, f32)> {
        let label = relocalize(&window.label);
        let mut points: Vec<_> = self.0.iter().rev().take(24).filter_map(|sample| {
            let w = sample.find(window, &label).filter(|w| !w.disabled)?;
            Some((sample.at.timestamp(), w.remaining_percent))
        }).collect();
        points.reverse();
        points
    }

    pub(super) fn record(&mut self, report: &QuotaReport) {
        let QuotaState::Ok { windows, .. } = &report.state else { return };
        let at = report.fetched_at;
        let samples = Arc::make_mut(&mut self.0);
        samples.retain(|s| at - s.at < Duration::days(30) && at - s.at >= Duration::minutes(1));
        samples.drain(..samples.len().saturating_sub(511));
        samples.push(Sample { at, windows: windows.clone() });
    }

    fn series(&self, window: &QuotaWindow) -> Vec<(DateTime<Utc>, f32)> {
        let label = relocalize(&window.label);
        self.0
            .iter()
            .filter_map(|s| {
                let w = s.find(window, &label).filter(|w| !w.disabled)?;
                Some((s.at, w.remaining_percent))
            })
            .collect()
    }

    // Never mix cycles or interpolate across a refill. Require real observations, not token estimates.
    fn forecast(&self, window: &QuotaWindow, now: DateTime<Utc>) -> Option<(f32, i64, i64)> {
        let reset = window.reset_at?;
        let latest = self.0.last()?.at;
        if reset <= now || latest > now || now - latest > Duration::hours(1) {
            return None;
        }
        let label = relocalize(&window.label);
        let mut count = 0;
        let mut start = latest;
        let mut previous = window.remaining_percent;
        for sample in self.0.iter().rev() {
            if latest - sample.at > Duration::hours(4) {
                break;
            }
            let Some(w) = sample.find(window, &label) else { break };
            // Relative reset_after_seconds is rounded by some providers.
            if w.disabled
                || !w.reset_at.is_some_and(|at| (at - reset).num_seconds().abs() <= 5)
                || w.remaining_percent < previous
            {
                break;
            }
            start = sample.at;
            previous = w.remaining_percent;
            count += 1;
        }
        let seconds = (latest - start).num_seconds();
        if count < 3 || seconds < 600 || previous <= window.remaining_percent {
            return None;
        }
        let rate = (previous - window.remaining_percent) * 3600.0 / seconds as f32;
        let left = window.remaining_percent * 60.0 / rate - (now - latest).num_seconds() as f32 / 60.0;
        Some((rate, left.max(0.0).round() as i64, (reset - now).num_minutes()))
    }

    pub(crate) fn depletion(&self, window: &QuotaWindow, now: DateTime<Utc>) -> Option<DateTime<Utc>> {
        let (_, left, _) = self.forecast(window, now)?;
        now.checked_add_signed(Duration::try_minutes(left)?)
    }

    pub(crate) fn estimate(&self, window: &QuotaWindow, now: DateTime<Utc>) -> Option<String> {
        let (rate, left, reset) = self.forecast(window, now)?;
        let risk = if left < reset {
            t("quota.forecast.risk")
        } else if left < reset + reset / 4 {
            t("quota.forecast.watch")
        } else {
            t("quota.forecast.safe")
        };
        Some(tr!("quota.forecast.rate", rate = format!("{rate:.1}"), minutes = crate::numbers::integer(left), risk = risk))
    }
}

pub fn countdown(reset: DateTime<Utc>) -> String {
    let seconds = (reset - Utc::now()).num_seconds();
    if seconds <= 0 {
        return t("quota.forecast.due").into();
    }
    let minutes = (seconds + 59) / 60;
    tr!("quota.forecast.countdown", h = crate::numbers::integer(minutes / 60), m = minutes % 60)
}

pub fn show(ui: &mut egui::Ui, entry: &cache::Entry) {
    let now = Utc::now();
    let QuotaState::Ok { windows, .. } = &entry.report.state else { return };
    for window in windows.chunk_by(|a, b| a.group == b.group)
        .flat_map(QuotaWindow::display_order).filter(|w| !w.disabled) {
        let points = entry.history.series(window);
        let label = relocalize(&window.label);
        if let Some(group) = &window.group {
            crate::ui_theme::key_value(ui, group, &label);
        } else {
            ui.label(crate::ui_theme::semibold(label));
        }
        if let (Some(&(first, _)), Some(&(last, _))) = (points.first(), points.last()) {
            if first < last {
                let start = first.with_timezone(&Local);
                let end = last.with_timezone(&Local);
                let span = if start.date_naive() == end.date_naive() {
                    format!("{} – {}", start.format("%H:%M"), end.format("%H:%M"))
                } else {
                    format!("{} – {}", start.format("%d/%m %H:%M"), end.format("%d/%m %H:%M"))
                };
                let palette = crate::ui_theme::palette(ui);
                let mut line = egui::text::LayoutJob::default();
                line.append(
                    &format!("{:.0}% → {:.0}%", points[0].1, window.remaining_percent),
                    0.,
                    egui::TextFormat::simple(egui::FontId::monospace(crate::ui_theme::BODY), palette.text_strong),
                );
                line.append(
                    &span,
                    crate::ui_theme::SM,
                    egui::TextFormat::simple(egui::FontId::monospace(crate::ui_theme::SECONDARY), palette.text_muted),
                );
                ui.label(line);
                let (rect, response) =
                    ui.allocate_exact_size(egui::vec2(ui.available_width(), 40.0), egui::Sense::hover());
                let painter = ui.painter_at(rect);
                painter.rect_filled(rect, 4.0, ui.visuals().faint_bg_color);
                let duration = (last - first).num_seconds().max(1) as f32;
                let x = |at: DateTime<Utc>| {
                    rect.left() + rect.width() * (at - first).num_seconds() as f32 / duration
                };
                let line = points
                    .iter()
                    .map(|&(at, value)| {
                        egui::pos2(x(at), rect.bottom() - rect.height() * value.clamp(0., 100.) / 100.)
                    })
                    .collect();
                painter
                    .add(egui::Shape::line(line, egui::Stroke::new(2.0_f32, ui.visuals().hyperlink_color)));
                if let Some(pos) = response.hover_pos() {
                    if let Some((at, value)) = points
                        .iter()
                        .min_by(|a, b| (x(a.0) - pos.x).abs().total_cmp(&(x(b.0) - pos.x).abs()))
                    {
                        response.on_hover_text(crate::ui_theme::mono(format!(
                            "{}  ·  {value:.1}%",
                            at.with_timezone(&Local).format("%d/%m %H:%M")
                        )));
                    }
                }
            }
        }
        if !entry.report.state.counts(window) { continue; }
        if entry.error.is_none() && !cache::stale(&entry.report, now) {
            if let Some(estimate) = entry.history.estimate(window, now) {
                ui.label(estimate);
                continue;
            }
        }
        ui.label(t("quota.forecast.insufficient"));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn same_label_different_groups_and_legacy_samples_stay_separate() {
        let mut history = History::default();
        let state = crate::quota::agy::parse_usage(r#"{"data":{"groups":[
            {"name":"Gemini","buckets":[{"window":"weekly","name":"Weekly","remaining_fraction":0.11}]},
            {"name":"Claude","buckets":[{"window":"weekly","name":"Weekly","remaining_fraction":0}]}
        ]}}"#);
        history.record(&QuotaReport::now(state));
        let windows = &history.0[0].windows;
        assert_eq!(history.series(&windows[0])[0].1, 11.);
        assert_eq!(history.series(&windows[1])[0].1, 0.);
        let mut legacy = windows[0].clone();
        legacy.group = None;
        assert!(history.series(&legacy).is_empty());
    }

    #[test]
    fn coalesces_duplicate_checks_bounds_age_and_skips_errors() {
        let now = Utc::now();
        let mut history = History::default();
        let mut report =
            QuotaReport::now(QuotaState::Ok { plan: None, windows: vec![], limit_reached: false });
        for days in [31, 2, 1, 0, 0] {
            report.fetched_at = now - Duration::days(days);
            history.record(&report);
        }
        history.record(&QuotaReport::now(QuotaState::Error("network".into())));
        assert_eq!(history.0.len(), 3);
        for i in 1..=520 {
            report.fetched_at = now + Duration::minutes(i);
            history.record(&report);
        }
        assert_eq!(history.0.len(), 512);
    }

    #[test]
    fn prediction_requires_three_successful_checks_in_one_cycle() {
        let now = Utc::now();
        let mut history = History::default();
        let mut window = QuotaWindow {
            group: None, description: None, kind: None,
            label: "5h".into(),
            reset_at: Some(now + Duration::hours(1)),
            remaining_percent: 0.,
            disabled: false,
        };
        for (minutes, pct) in [(20, 60.), (10, 50.), (0, 40.)] {
            window.remaining_percent = pct;
            assert!(history.forecast(&window, now).is_none());
            history.record(&QuotaReport {
                fetched_at: now - Duration::minutes(minutes),
                ..QuotaReport::now(QuotaState::Ok {
                    plan: None,
                    windows: vec![window.clone()],
                    limit_reached: false,
                })
            });
        }
        assert_eq!(history.depletion(&window, now), Some(now + Duration::minutes(40)));
        assert_eq!(history.forecast(&window, now), Some((60., 40, 60)));
        assert_eq!(history.recent(&window).iter().map(|point| point.1).collect::<Vec<_>>(), [60., 50., 40.]);
        window.reset_at = Some(now + Duration::hours(5));
        assert_eq!(history.depletion(&window, now), None);
        assert_eq!(history.forecast(&window, now), None);
        assert_eq!(history, serde_json::from_slice(&serde_json::to_vec(&history).unwrap()).unwrap());
    }
}
