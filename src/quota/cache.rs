use super::{QuotaReport, QuotaState, QuotaWindow, select_five_hour_window};
use crate::{fsutil, logs::mask_secrets, providers::ProviderId};
use chrono::{DateTime, Duration, Local, Utc};
use serde::{Deserialize, Serialize};
use std::{collections::HashMap, path::Path};
use uuid::Uuid;

const FILE: &str = "quota_cache.json";

#[derive(Default, Debug, PartialEq, Serialize, Deserialize)]
pub struct QuotaCache(HashMap<ProviderId, HashMap<Uuid, Entry>>);

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Entry {
    pub report: QuotaReport,
    pub error: Option<QuotaReport>,
    #[serde(default)]
    pub history: super::history::History,
    #[serde(default, skip_serializing_if = "HashMap::is_empty")]
    pub weekly_resets: HashMap<String, DateTime<Utc>>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    cli_plan: bool,
}

// A permission error is not evidence of an expired login.
// An inactive agy profile also cannot be refreshed until it is selected.
fn failed(state: &QuotaState) -> bool {
    match state {
        QuotaState::Error(_) | QuotaState::RateLimited(_) | QuotaState::Warning(_) => true,
        QuotaState::Message(s) => crate::i18n::matches("quota.mod.expired", s)
            || crate::i18n::matches("quota.mod.inactive", s),
        QuotaState::Ok { .. } => false,
    }
}

#[derive(Debug, PartialEq, Eq)]
pub enum Severity { Reminder, Warning, Error }

pub fn severity(state: &QuotaState, active: bool) -> Severity {
    match state {
        QuotaState::Error(_) | QuotaState::RateLimited(_) => Severity::Error,
        QuotaState::Warning(_) => Severity::Warning,
        QuotaState::Message(_) if active && failed(state) => Severity::Warning,
        _ => Severity::Reminder,
    }
}

pub fn message(state: &QuotaState, pid: ProviderId, active: bool) -> String {
    match state {
        QuotaState::Message(_) if failed(state) => crate::i18n::t(match (active, pid) {
            (false, _) => "quota.switch",
            (true, ProviderId::Claude) => "quota.open_claude",
            (true, ProviderId::Agy) => "quota.open_agy",
            _ => "quota.mod.expired",
        }).into(),
        QuotaState::Message(s) | QuotaState::Warning(s) | QuotaState::Error(s) | QuotaState::RateLimited(s) => crate::i18n::relocalize(s),
        QuotaState::Ok { .. } => crate::i18n::t("quota.cache.empty").into(),
    }
}

impl QuotaCache {
    pub fn load(root: &Path) -> anyhow::Result<Self> {
        match fsutil::read(&root.join(FILE))? {
            Some(bytes) => {
                let mut cache: Self = serde_json::from_slice(&bytes)?;
                for entry in cache.0.get_mut(&ProviderId::Agy).into_iter().flat_map(|m| m.values_mut()) {
                    if let QuotaState::Ok { plan, windows, limit_reached } = &mut entry.report.state {
                        if !entry.cli_plan { *plan = None; }
                        // Legacy agy reports flattened all groups. Keep history but don't act on them.
                        if windows.iter().any(|w| w.group.is_none()) {
                            windows.clear();
                            *limit_reached = false;
                        }
                    }
                }
                Ok(cache)
            }
            None => Ok(Self::default()),
        }
    }

    pub fn save(&self, root: &Path) -> anyhow::Result<()> {
        crate::recovery::save::<Self>(&root.join(FILE), &serde_json::to_vec(self)?)
    }

    pub fn get(&self, pid: ProviderId, id: Uuid) -> Option<&Entry> {
        self.0.get(&pid)?.get(&id)
    }

    pub fn get_mut(&mut self, pid: ProviderId, id: Uuid) -> Option<&mut Entry> {
        self.0.get_mut(&pid)?.get_mut(&id)
    }

    pub fn remove(&mut self, pid: ProviderId, id: Uuid) {
        if let Some(rows) = self.0.get_mut(&pid) {
            rows.remove(&id);
        }
    }

    pub fn pause_until(&self, pid: ProviderId) -> Option<DateTime<Utc>> {
        self.0.get(&pid)?.values().filter_map(|entry| {
            let latest = entry.error.as_ref().unwrap_or(&entry.report);
            matches!(latest.state, QuotaState::RateLimited(_)).then(|| latest.pause_until())
        }).max()
    }

    pub fn record(&mut self, pid: ProviderId, id: Uuid, mut report: QuotaReport) {
        // Only quota fields, never snapshots, HTTP bodies or command output.
        match &mut report.state {
            QuotaState::Ok { plan, windows, .. } => {
                if let Some(p) = plan {
                    *p = mask_secrets(p);
                }
                for w in windows {
                    w.label = mask_secrets(&w.label);
                    w.group = w.group.as_deref().map(mask_secrets);
                    w.description = w.description.as_deref().map(mask_secrets);
                }
            }
            QuotaState::Message(s) | QuotaState::Warning(s) | QuotaState::Error(s) | QuotaState::RateLimited(s) => {
                *s = mask_secrets(s);
            }
        }
        let rows = self.0.entry(pid).or_default();
        if failed(&report.state) {
            if let Some(previous) = rows.get_mut(&id).filter(|e| !failed(&e.report.state)) {
                previous.error = Some(report);
                return;
            }
        }
        let (mut history, mut weekly_resets) = rows.remove(&id)
            .map(|e| (e.history, e.weekly_resets)).unwrap_or_default();
        weekly_resets.retain(|_, reset| *reset >= report.fetched_at - Duration::hours(1));
        history.record(&report);
        rows.insert(id, Entry { report, error: None, history, weekly_resets, cli_plan: pid == ProviderId::Agy });
    }
}

pub fn stale(report: &QuotaReport, now: DateTime<Utc>) -> bool {
    now - report.fetched_at > Duration::hours(1)
        || report.state.counted_windows().any(|w| w.reset_at.is_some_and(|reset| reset <= now))
}

fn age(report: &QuotaReport, now: DateTime<Utc>) -> String {
    let checked = report.fetched_at.with_timezone(&Local);
    let today = now.with_timezone(&Local).date_naive();
    let when = if checked.date_naive() == today {
        checked.format("%H:%M").to_string()
    } else if Some(checked.date_naive()) == today.pred_opt() {
        tr!("quota.cache.yesterday", time = checked.format("%H:%M"))
    } else {
        checked.format("%d/%m %H:%M").to_string()
    };
    let tag = if stale(report, now) { crate::i18n::t("quota.cache.stale") } else { "" };
    tr!("quota.cache.checked", when = when, tag = tag)
}

impl Entry {
    pub fn window(&self) -> Option<&QuotaWindow> {
        select_five_hour_window(self.report.state.primary_windows())
    }

    pub fn age(&self, now: DateTime<Utc>) -> String {
        let mut text = age(&self.report, now);
        if self.error.is_some() && !stale(&self.report, now) {
            text.push_str(crate::i18n::t("quota.cache.stale"));
        }
        text
    }

    pub fn summary(&self, pid: ProviderId) -> String {
        if let Some(w) = self.window() {
            let label = if w.kind() == crate::quota::WindowKind::FiveHour { crate::i18n::t("quota.cache.short").to_owned() } else { crate::i18n::relocalize(&w.label) };
            let mut text = format!("{}: {:.0}%", label, w.remaining_percent);
            if let Some(reset) = w.reset_at {
                text.push_str(&tr!("quota.cache.reset", time = reset.with_timezone(&Local).format("%H:%M")));
            }
            return text;
        }
        message(&self.report.state, pid, true)
    }

    pub fn error_label(&self, pid: ProviderId, active: bool) -> Option<String> {
        let error = self.error.as_ref()?;
        let msg = message(&error.state, pid, active);
        if severity(&error.state, active) != Severity::Error {
            return Some(msg);
        }
        let time = error.fetched_at.with_timezone(&Local).format("%d/%m %H:%M");
        Some(tr!("quota.cache.error", time = time, msg = msg))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::quota::expired_message;
    use crate::providers::ProviderId::{Claude, Codex};

    fn sample() -> QuotaReport {
        QuotaReport::now(QuotaState::Ok {
            plan: None,
            limit_reached: false,
            windows: vec![QuotaWindow {
                group: None, description: None, kind: None,
                label: crate::i18n::t("quota.claude.five_hours").into(),
                remaining_percent: 90.,
                reset_at: Some(Utc::now() + Duration::minutes(15)),
                disabled: false,
            }],
        })
    }

    #[test]
    fn migration_keeps_verified_plans_and_ignores_ungrouped_antigravity_limits() {
        let dir = fsutil::TestDir::new();
        let mut cache = QuotaCache::default();
        let id = Uuid::new_v4();
        let mut report = sample();
        if let QuotaState::Ok { plan, windows, limit_reached } = &mut report.state {
            *plan = Some("FREE".into());
            windows[0].remaining_percent = 0.;
            *limit_reached = true;
        }
        for verified in [false, true] {
            cache.record(ProviderId::Agy, id, report.clone());
            cache.0.get_mut(&ProviderId::Agy).unwrap().get_mut(&id).unwrap().cli_plan = verified;
            cache.save(&dir.0).unwrap();
            let loaded = QuotaCache::load(&dir.0).unwrap();
            let QuotaState::Ok { plan, windows, .. } = &loaded.get(ProviderId::Agy, id).unwrap().report.state
                else { panic!() };
            assert_eq!(plan.is_some(), verified);
            assert!(windows.is_empty());
            let entry = loaded.get(ProviderId::Agy, id).unwrap();
            assert!(!entry.report.state.needs_attention(15.));
            assert!(entry.window().is_none());
        }
    }

    #[test]
    fn cache_round_trip_and_delete() {
        let mut cache = QuotaCache::default();
        let id = Uuid::new_v4();
        let other = Uuid::new_v4();
        cache.record(Codex, id, sample());
        cache.record(Codex, other, QuotaReport::now(QuotaState::Message(expired_message().into())));
        cache.record(Claude, id, QuotaReport::now(QuotaState::Message(crate::i18n::t("quota.mod.na").into())));
        let bytes = serde_json::to_vec(&cache).unwrap();
        let mut loaded: QuotaCache = serde_json::from_slice(&bytes).unwrap();
        assert_eq!(cache, loaded);
        loaded.remove(Codex, id);
        assert!(loaded.get(Codex, id).is_none());
        assert!(loaded.get(Claude, id).is_some());
        assert_eq!(loaded.get(Codex, other).unwrap().summary(Codex), expired_message());
    }

    #[test]
    fn previous_cache_without_history_or_retry_fields_still_loads() {
        let mut cache = QuotaCache::default();
        let id = Uuid::new_v4();
        cache.record(Codex, id, sample());
        let mut value = serde_json::to_value(&cache).unwrap();
        value["codex"][id.to_string()].as_object_mut().unwrap().remove("history");
        let loaded: QuotaCache = serde_json::from_value(value).unwrap();
        let old = loaded.get(Codex, id).unwrap();
        assert_eq!(old.history, super::super::history::History::default());
        assert!(old.report.retry_after.is_none());
    }

    #[test]
    fn quota_severity() {
        let expired = QuotaState::Message(expired_message().into());
        assert_eq!(severity(&expired, false), Severity::Reminder);
        assert_eq!(severity(&expired, true), Severity::Warning);
        assert_eq!(severity(&QuotaState::RateLimited("429".into()), true), Severity::Error);
        assert_eq!(severity(&QuotaState::Error("network".into()), false), Severity::Error);
        let mut cache = QuotaCache::default();
        let id = Uuid::new_v4();
        cache.record(Claude, id, sample());
        cache.record(Claude, id, QuotaReport::now(expired));
        let entry = cache.get(Claude, id).unwrap();
        assert!(entry.age(Utc::now()).contains(crate::i18n::t("quota.cache.stale")));
        assert_eq!(entry.error_label(Claude, false).unwrap(), crate::i18n::t("quota.switch"));
        assert_eq!(entry.error_label(Claude, true).unwrap(), crate::i18n::t("quota.open_claude"));
    }

    #[test]
    fn errors_keep_good_quota() {
        let mut cache = QuotaCache::default();
        let id = Uuid::new_v4();
        let good = sample();
        cache.record(Codex, id, good.clone());
        for state in [
            QuotaState::Error("Bearer abcdefghijklmnopqrstuvwxyz".into()),
            super::super::codex::classify_http_error(401).unwrap(),
            QuotaState::RateLimited("429".into()),
        ] {
            let err = QuotaReport::now(state);
            cache.record(Codex, id, err.clone());
            let entry = cache.get(Codex, id).unwrap();
            assert_eq!(entry.report, good);
            assert_eq!(entry.error.as_ref().unwrap().fetched_at, err.fetched_at);
            assert!(!serde_json::to_string(&cache).unwrap().contains("abcdefghijklmnopqrstuvwxyz"));
        }
        cache.record(Codex, id, sample());
        assert!(cache.get(Codex, id).unwrap().error.is_none());
    }

    #[test]
    fn age_marks_reset_and_old_checks() {
        let mut r = sample();
        let now = r.fetched_at;
        assert!(!age(&r, now).contains(crate::i18n::t("quota.cache.stale")));
        assert!(age(&r, now + Duration::minutes(16)).contains(crate::i18n::t("quota.cache.stale")));
        r.state = QuotaState::Message(expired_message().into());
        assert!(!age(&r, now + Duration::minutes(60)).contains(crate::i18n::t("quota.cache.stale")));
        assert!(age(&r, now + Duration::minutes(61)).contains(crate::i18n::t("quota.cache.stale")));
        assert!(age(&r, now + Duration::days(1)).contains(&tr!("quota.cache.yesterday", time = "")));
    }
}
