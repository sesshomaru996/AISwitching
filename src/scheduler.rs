use crate::{
    i18n::t,
    providers::ProviderId,
    quota::{
        QuotaReport, QuotaState,
        cache::{self, QuotaCache},
    },
    settings::{AppSettings, QuotaCheckScope},
    store::Profile,
};
use chrono::{DateTime, Duration, Local, Utc};
use serde::{Deserialize, Serialize};
use std::collections::{HashMap, HashSet, VecDeque};
use uuid::Uuid;

mod routing;
pub use routing::{account_rules, pool, settings_ui};

pub const RATE_LIMIT_PAUSE_SECS: i64 = 30 * 60;
pub const MAX_BACKOFF_SECS: i64 = 120 * 60;

#[derive(Clone, Copy, Debug, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum SwitchMode {
    Manual,
    #[default]
    Suggest,
    Confirm,
    Automatic,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Policy {
    pub adaptive: bool,
    pub mode: SwitchMode,
    pub allowed: HashSet<Uuid>,
    same_group: bool,
    pub strategy: routing::Strategy,
    rules: HashMap<String, routing::GroupRule>,
    pub priorities: HashMap<Uuid, u8>,
    pub manual_only: HashSet<Uuid>,
}

impl Default for Policy {
    fn default() -> Self {
        Self {
            adaptive: true, mode: SwitchMode::Suggest, allowed: HashSet::new(), same_group: true,
            strategy: Default::default(), rules: HashMap::new(), priorities: HashMap::new(),
            manual_only: HashSet::new(),
        }
    }
}

#[derive(Clone, Debug, Default)]
pub struct ProviderScheduleState {
    pub last_attempt_at: Option<DateTime<Utc>>,
    pub next_allowed_at: Option<DateTime<Utc>>,
    pub rate_limited_until: Option<DateTime<Utc>>,
    pub consecutive_errors: u32,
}

#[derive(Clone, Debug, PartialEq)]
pub struct LowQuotaAlert {
    pub provider: ProviderId,
    pub profile_id: Uuid,
    pub profile_name: String,
    pub window_label: String,
    pub remaining_percent: f32,
    pub reset_at: Option<DateTime<Utc>>,
}

#[derive(Clone, Copy, Debug)]
pub struct Suggestion {
    pub from: Uuid,
    pub to: Uuid,
    pub remaining: f32,
    pub minimum: f32,
}

fn usable_windows(
    entry: &cache::Entry,
    now: DateTime<Utc>,
) -> Option<(Vec<&crate::quota::QuotaWindow>, bool)> {
    if entry.error.is_some() || entry.report.fetched_at > now || cache::stale(&entry.report, now) {
        return None;
    }
    let QuotaState::Ok { limit_reached, .. } = &entry.report.state else { return None };
    let windows: Vec<_> = entry.report.state.counted_windows().collect();
    if windows.is_empty()
        || windows.iter().any(|w| !(0.0..=100.0).contains(&w.remaining_percent))
    {
        return None;
    }
    Some((windows, *limit_reached))
}

pub fn recommend(
    profiles: &[Profile],
    quotas: &QuotaCache,
    active: Uuid,
    settings: &AppSettings,
    now: DateTime<Utc>,
) -> Option<Suggestion> {
    routing::evaluate(profiles, quotas, active, settings, now).suggestion
}

#[derive(Clone, Debug, Default)]
pub struct SchedulerState {
    decisions: VecDeque<routing::Record>,
    pub providers: HashMap<ProviderId, ProviderScheduleState>,
    pub alerted_low_windows: HashMap<(Uuid, Option<String>, String), Option<DateTime<Utc>>>,
    profiles: HashMap<Uuid, ProviderScheduleState>,
    queues: HashMap<ProviderId, VecDeque<(Uuid, bool)>>,
    pub pending: HashMap<ProviderId, (Uuid, SwitchMode)>,
    pub last_action: HashMap<ProviderId, DateTime<Utc>>,
}

impl SchedulerState {
    // A present queue owns a worker even while that worker has popped its last job.
    pub fn enqueue(&mut self, pid: ProviderId, id: Uuid, scheduled: bool, priority: bool) -> bool {
        let start = !self.queues.contains_key(&pid);
        let queue = self.queues.entry(pid).or_default();
        if priority {
            queue.push_front((id, scheduled));
        } else {
            queue.push_back((id, scheduled));
        }
        start
    }

    pub fn next_job(&mut self, pid: ProviderId) -> Option<(Uuid, bool)> {
        let job = self.queues.get_mut(&pid)?.pop_front();
        if job.is_none() {
            self.queues.remove(&pid);
        }
        job
    }

    pub fn busy(&self, pid: ProviderId) -> bool {
        self.queues.contains_key(&pid)
    }

    pub fn blocked_until(
        &self,
        pid: ProviderId,
        cache: &QuotaCache,
        now: DateTime<Utc>,
    ) -> Option<DateTime<Utc>> {
        self.providers
            .get(&pid)
            .and_then(|st| st.rate_limited_until)
            .max(cache.pause_until(pid))
            .filter(|until| *until > now)
    }

    pub fn due(
        &self,
        profile: &Profile,
        entry: Option<&cache::Entry>,
        settings: &AppSettings,
        active: bool,
        running: bool,
        now: DateTime<Utc>,
    ) -> bool {
        if !settings.auto_check_quota || settings.archived.contains(&profile.id) {
            return false;
        }
        let state = self.profiles.get(&profile.id);
        if state.and_then(|st| st.next_allowed_at).is_some_and(|until| until > now) {
            return false;
        }
        let Some(entry) = entry else { return true };
        let latest = entry.error.as_ref().unwrap_or(&entry.report);
        let last = latest.fetched_at;
        if last > now {
            return true;
        }
        if matches!(&latest.state, QuotaState::Message(s) if crate::i18n::matches("quota.mod.expired", s))
            && !(profile.provider == ProviderId::Claude && !active
                && settings.claude_refresh_mode == crate::settings::ClaudeRefreshMode::OfficialThenApp)
            && !(profile.provider == ProviderId::Agy && crate::quota::agy::inactive_enabled())
        {
            return profile.updated_at > last;
        }
        let mut minutes = i64::from(settings.quota_interval_minutes);
        if settings.quota_policy.adaptive {
            if let QuotaState::Ok { .. } = &latest.state {
                if latest.state.counted_windows().any(|w| w.reset_at.is_some_and(|at| at > last && at <= now)) {
                    return true;
                }
                let low = latest.state.counted_windows().any(|w| w.remaining_percent < settings.threshold(profile.id));
                minutes = if !active {
                    minutes.max(60)
                } else if !running {
                    minutes.max(30)
                } else if low {
                    5
                } else {
                    minutes
                };
            }
        }
        now - last >= Duration::minutes(minutes)
    }

    pub fn record_outcome(&mut self, profile: &Profile, report: &QuotaReport, settings: &AppSettings) {
        let now = report.fetched_at;
        let provider = self.providers.entry(profile.provider).or_default();
        provider.last_attempt_at = Some(now);
        let entry = self.profiles.entry(profile.id).or_default();
        entry.last_attempt_at = Some(now);
        if let QuotaState::RateLimited(_) = &report.state {
            provider.rate_limited_until = provider.rate_limited_until.max(Some(report.pause_until()));
        }
        if matches!(report.state, QuotaState::Error(_) | QuotaState::Warning(_)) {
            entry.consecutive_errors = entry.consecutive_errors.saturating_add(1);
            let base_secs = i64::from(settings.quota_interval_minutes) * 60;
            let backoff = (base_secs * (1_i64 << entry.consecutive_errors.min(4))).min(MAX_BACKOFF_SECS);
            entry.next_allowed_at = Some(now + Duration::seconds(backoff));
        } else {
            entry.consecutive_errors = 0;
            entry.next_allowed_at = None;
        }
        // Provider summary is informational only. Per-account backoff never pauses siblings.
        provider.next_allowed_at = entry.next_allowed_at;
        provider.consecutive_errors = entry.consecutive_errors;
    }

    pub fn evaluate_low_quota_alerts(
        &mut self,
        profile: &Profile,
        report: &QuotaReport,
        settings: &AppSettings,
    ) -> Vec<LowQuotaAlert> {
        if !settings.low_quota_alert_enabled || settings.muted(profile.id) {
            return Vec::new();
        }
        let threshold = settings.threshold(profile.id);
        let mut alerts = Vec::new();
        for window in report.state.counted_windows() {
            let key = (profile.id, window.group.clone(), window.label.clone());
            if window.remaining_percent < threshold {
                let already_alerted = self
                    .alerted_low_windows
                    .get(&key)
                    .is_some_and(|prev_reset| *prev_reset == window.reset_at);
                if !already_alerted {
                    self.alerted_low_windows.insert(key, window.reset_at);
                    alerts.push(LowQuotaAlert {
                        provider: profile.provider,
                        profile_id: profile.id,
                        profile_name: if settings.privacy {
                            profile.provider.display_name().into()
                        } else {
                            profile.name.clone()
                        },
                        window_label: window.label.clone(),
                        remaining_percent: window.remaining_percent,
                        reset_at: window.reset_at,
                    });
                }
            } else {
                self.alerted_low_windows.remove(&key);
            }
        }

        alerts
    }
}

pub fn select_profiles_for_scheduled_check(
    profiles: &[Profile],
    active: &HashMap<ProviderId, Uuid>,
    provider: ProviderId,
    scope: QuotaCheckScope,
    live_agy_id: Option<Uuid>,
) -> Vec<Uuid> {
    let is_eligible_oauth = |p: &Profile| {
        p.provider == provider
            && p.info.auth_kind == "oauth"
            && (provider != ProviderId::Agy || live_agy_id == Some(p.id) || crate::quota::agy::inactive_enabled())
    };

    match scope {
        QuotaCheckScope::ActiveOnly => active
            .get(&provider)
            .copied()
            .filter(|id| profiles.iter().any(|p| p.id == *id && is_eligible_oauth(p)))
            .into_iter()
            .collect(),
        QuotaCheckScope::AllOAuth => {
            profiles.iter().filter(|p| is_eligible_oauth(p)).map(|p| p.id).collect()
        }
    }
}

pub fn format_low_quota_alert(alert: &LowQuotaAlert) -> (String, String) {
    let title = tr!("scheduler.alert", tool = alert.provider.display_name());
    let reset_part = alert
        .reset_at
        .map(|dt| tr!("scheduler.reset", time = dt.with_timezone(&Local).format("%H:%M")))
        .unwrap_or_default();
    let body = tr!(
        "scheduler.remaining",
        name = &alert.profile_name,
        window = crate::i18n::relocalize(&alert.window_label),
        percent = format!("{:.0}", alert.remaining_percent),
        reset = reset_part
    );
    (title, body)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{providers::ProfileInfo, quota::QuotaWindow};

    fn make_profile(provider: ProviderId, name: &str, auth_kind: &str) -> Profile {
        let now = Utc::now();
        Profile {
            id: Uuid::new_v4(),
            provider,
            name: name.to_owned(),
            label: Some(name.to_owned()),
            plan: None,
            info: ProfileInfo { auth_kind: auth_kind.to_owned(), ..Default::default() },
            note: None,
            color_tag: crate::store::ColorTag::None,
            created_at: now,
            updated_at: now,
            last_used: None,
        }
    }

    fn report(at: DateTime<Utc>, values: &[f32]) -> QuotaReport {
        QuotaReport {
            fetched_at: at,
            ..QuotaReport::now(QuotaState::Ok {
                plan: None,
                windows: values
                    .iter()
                    .enumerate()
                    .map(|(i, &remaining_percent)| QuotaWindow {
                        group: None, description: None, kind: None,
                        label: i.to_string(),
                        remaining_percent,
                        reset_at: Some(at + Duration::hours(5)),
                        disabled: false,
                    })
                    .collect(),
                limit_reached: false,
            })
        }
    }

    #[test]
    fn agy_only_first_nonempty_group_drives_alerts_and_routing() {
        let profiles = ["A", "B"].map(|n| make_profile(ProviderId::Agy, n, "oauth"));
        let a = &profiles[0];
        let settings = AppSettings {
            low_quota_alert_enabled: true, low_quota_threshold_percent: 15, ..Default::default()
        };
        let mut scheduler = SchedulerState::default();
        let mut cache = QuotaCache::default();
        let now = Utc::now();
        let sample = |weekly: f32, name: &str| QuotaReport {
            fetched_at: now,
            ..QuotaReport::now(crate::quota::agy::parse_usage(&serde_json::json!({
                "command":{"data":{"groups":[{"buckets":[]},
                    {"name":name,"buckets":[
                        {"id":"gemini-weekly","name":"Weekly","remaining_fraction":weekly},
                        {"window":"5h","name":"Rolling","remaining_fraction":0.9},
                        {"disabled":true,"remaining_fraction":0}]},
                    {"name":"Claude and GPT models","buckets":[
                        {"window":"weekly","name":"Weekly","remaining_fraction":0},
                        {"window":"5h","disabled":true}]}]}}
            }).to_string()))
        };
        for (weekly, low) in [(0.11, true), (0.5, false)] {
            let r = sample(weekly, "Gemini Models");
            assert!(matches!(r.state, QuotaState::Ok { limit_reached: false, .. }));
            assert_eq!(r.state.needs_attention(15.), low);
            let alerts = scheduler.evaluate_low_quota_alerts(a, &r, &settings);
            assert_eq!(alerts.len(), usize::from(low));
            if low { assert_eq!(alerts[0].remaining_percent, 11.); }
            cache.record(a.provider, a.id, r);
            for group in ["Different", "Gemini Models"] {
                cache.record(a.provider, profiles[1].id, sample(0.7, group));
                assert_eq!(recommend(&profiles, &cache, a.id, &settings, now).is_some(), low && group == "Gemini Models");
            }
        }
        assert!(matches!(sample(0., "Gemini Models").state, QuotaState::Ok { limit_reached: true, .. }));
    }

    #[test]
    fn respects_toggle_interval_and_adaptive_context() {
        let profile = make_profile(ProviderId::Codex, "A", "oauth");
        let sched = SchedulerState::default();
        let mut settings = AppSettings::default();
        let now = Utc::now();
        assert!(!sched.due(&profile, None, &settings, true, true, now));
        settings.auto_check_quota = true;
        let mut cache = QuotaCache::default();
        cache.record(profile.provider, profile.id, report(now, &[8.]));
        let entry = cache.get(profile.provider, profile.id);
        assert!(!sched.due(&profile, entry, &settings, true, true, now + Duration::minutes(4)));
        assert!(sched.due(&profile, entry, &settings, true, true, now + Duration::minutes(5)));
        assert!(!sched.due(&profile, entry, &settings, true, false, now + Duration::minutes(15)));
        assert!(!sched.due(&profile, entry, &settings, false, true, now + Duration::minutes(30)));
        settings.quota_policy.adaptive = false;
        assert!(!sched.due(&profile, entry, &settings, true, true, now + Duration::minutes(14)));
        assert!(sched.due(&profile, entry, &settings, true, true, now + Duration::minutes(15)));
    }

    #[test]
    fn reset_expiry_archive_and_profile_updates_override_adaptive_interval() {
        let mut profile = make_profile(ProviderId::Codex, "A", "oauth");
        let sched = SchedulerState::default();
        let mut settings = AppSettings { auto_check_quota: true, ..Default::default() };
        let now = Utc::now();
        let mut cache = QuotaCache::default();
        let mut sample = report(now, &[5.]);
        if let QuotaState::Ok { windows, .. } = &mut sample.state {
            windows[0].reset_at = Some(now + Duration::minutes(2));
        }
        cache.record(profile.provider, profile.id, sample);
        let entry = cache.get(profile.provider, profile.id);
        let later = now + Duration::minutes(3);
        assert!(sched.due(&profile, entry, &settings, false, false, later));
        settings.archived.insert(profile.id);
        assert!(!sched.due(&profile, entry, &settings, false, false, later));
        settings.archived.clear();
        cache.record(
            profile.provider,
            profile.id,
            QuotaReport::now(QuotaState::Message(crate::quota::expired_message().into())),
        );
        let entry = cache.get(profile.provider, profile.id);
        assert!(!sched.due(&profile, entry, &settings, true, true, now + Duration::days(1)));
        profile.updated_at = now + Duration::minutes(1);
        assert!(sched.due(&profile, entry, &settings, true, true, later));
    }

    #[test]
    fn independent_backoff_and_shared_pause_even_after_restart() {
        let mut sched = SchedulerState::default();
        let settings =
            AppSettings { auto_check_quota: true, quota_interval_minutes: 5, ..Default::default() };
        let pid = ProviderId::Claude;
        let a = make_profile(pid, "A", "oauth");
        let b = make_profile(pid, "B", "oauth");
        let now = Utc::now();
        let mut error = QuotaReport::now(QuotaState::Error("net".into()));
        error.fetched_at = now;
        sched.record_outcome(&a, &error, &settings);
        sched.record_outcome(&b, &report(now, &[80.]), &settings);
        assert!(!sched.due(&a, None, &settings, true, true, now + Duration::minutes(9)));
        assert!(sched.due(&a, None, &settings, true, true, now + Duration::minutes(10)));
        assert!(sched.due(&b, None, &settings, true, true, now));
        let mut cache = QuotaCache::default();
        error.state = QuotaState::RateLimited("429".into());
        sched.record_outcome(&a, &error, &settings);
        assert_eq!(sched.blocked_until(pid, &cache, now), Some(now + Duration::minutes(30)));
        error.retry_after = Some(now + Duration::hours(2));
        sched.record_outcome(&a, &error, &settings);
        sched.record_outcome(&b, &report(now, &[70.]), &settings);
        assert_eq!(sched.blocked_until(pid, &cache, now), error.retry_after);
        cache.record(pid, a.id, error);
        let sched = SchedulerState::default();
        assert_eq!(sched.blocked_until(pid, &cache, now), Some(now + Duration::hours(2)));
        assert_eq!(sched.blocked_until(pid, &cache, now + Duration::hours(2)), None);
        assert_eq!(sched.blocked_until(ProviderId::Codex, &cache, now), None);
    }

    #[test]
    fn provider_workers_prioritize_active_and_drain_once() {
        let mut sched = SchedulerState::default();
        let pid = ProviderId::Codex;
        let (a, b) = (Uuid::new_v4(), Uuid::new_v4());
        assert!(sched.enqueue(pid, a, true, false));
        assert!(!sched.enqueue(pid, b, false, true));
        assert_eq!(sched.next_job(pid), Some((b, false)));
        assert_eq!(sched.next_job(pid), Some((a, true)));
        assert!(sched.busy(pid));
        assert_eq!(sched.next_job(pid), None);
        assert!(!sched.busy(pid));
    }

    #[test]
    fn strategies_rank_only_eligible_accounts_and_respect_group_overrides() {
        use routing::Strategy::*;
        let pid = ProviderId::Codex;
        let profiles = ["A", "B", "C", "D"].map(|name| make_profile(pid, name, "oauth"));
        let [a,b,c,d] = profiles.each_ref().map(|p| p.id);
        let mut settings = AppSettings::default();
        settings.quota_policy.priorities.insert(d, 1);
        let mut cache = QuotaCache::default();
        let now = Utc::now();
        for (id, percent, hours) in [(a, 10., 20), (b, 80., 24), (c, 55., 2), (d, 40., 48)] {
            let mut data = report(now, &[percent, 99.]);
            if let QuotaState::Ok { windows, .. } = &mut data.state {
                windows[0].label = "seven_day".into();
                windows[0].reset_at = Some(now + Duration::hours(hours));
                windows[1].label = "5h".into();
                windows[1].reset_at = Some(now + Duration::minutes(if id == b { 5 } else { 240 }));
            }
            cache.record(pid, id, data);
        }
        let select = |s: &AppSettings| recommend(&profiles, &cache, a, s, now).map(|item| item.to);
        for (strategy, expected) in [(Balanced,b), (SmartReset,c), (Pace,c), (Priority,d),
                                     (LeastUsed,b), (RoundRobin,b)] {
            settings.quota_policy.strategy = strategy;
            assert_eq!(select(&settings), Some(expected));
            settings.quota_policy.manual_only.insert(expected);
            assert_ne!(select(&settings), Some(expected));
            settings.quota_policy.manual_only.clear();
        }
        settings.groups.extend([a,b,c].map(|id| (id, "team".to_owned())));
        settings.quota_policy.rules.insert("team".into(), serde_json::from_str(
            r#"{"mode":"automatic","strategy":"pace","threshold":30,"muted":true}"#
        ).unwrap());
        assert_eq!(select(&settings), None);
        assert_eq!(settings.threshold(a), 30.);
        assert!(SchedulerState::default().evaluate_low_quota_alerts(
            &profiles[0], &report(now, &[10.]), &settings
        ).is_empty());
        settings.quota_policy.allowed.extend([a,c]);
        assert_eq!(select(&settings), Some(c));
        settings.quota_policy.manual_only.insert(a);
        assert_eq!(select(&settings), None);
    }

    #[test]
    fn ranking_uses_weakest_window_freshness_groups_and_auto_allowlist() {
        let pid = ProviderId::Codex;
        let profiles = ["A", "B", "C", "D"].map(|name| make_profile(pid, name, "oauth"));
        let mut settings = AppSettings::default();
        let mut cache = QuotaCache::default();
        let now = Utc::now();
        for (profile, values) in profiles.iter().zip([&[8., 82.][..], &[95., 4.], &[74., 68.], &[99.]]) {
            cache.record(pid, profile.id, report(now, values));
        }
        let a = profiles[0].id;
        let c = profiles[2].id;
        assert_eq!(recommend(&profiles, &cache, a, &settings, now).unwrap().to, c);
        let mut expired = profiles.clone();
        expired[2].info.expires_at = Some(now.timestamp().to_string());
        assert!(recommend(&expired, &cache, a, &settings, now).is_none());
        assert!(recommend(&profiles, &cache, a, &settings, now + Duration::hours(2)).is_none());
        settings.groups.insert(a, "team".into());
        assert!(recommend(&profiles, &cache, a, &settings, now).is_none());
        settings.groups.insert(c, "team".into());
        settings.quota_policy.mode = SwitchMode::Automatic;
        settings.quota_policy.allowed.insert(c);
        assert!(recommend(&profiles, &cache, a, &settings, now).is_none());
        settings.quota_policy.allowed.insert(a);
        assert_eq!(recommend(&profiles, &cache, a, &settings, now).unwrap().to, c);
        cache.record(pid, c, QuotaReport::now(QuotaState::Error("offline".into())));
        assert!(recommend(&profiles, &cache, a, &settings, now).is_none());
    }

    #[test]
    fn selects_active_only_vs_all_oauth_and_skips_endpoints() {
        let codex_oauth_1 = make_profile(ProviderId::Codex, "c1", "oauth");
        let codex_oauth_2 = make_profile(ProviderId::Codex, "c2", "oauth");
        let codex_endpoint = make_profile(ProviderId::Codex, "ep", "endpoint");
        let codex_apikey = make_profile(ProviderId::Codex, "ak", "apikey");
        let agy_1 = make_profile(ProviderId::Agy, "a1", "oauth");
        let agy_2 = make_profile(ProviderId::Agy, "a2", "oauth");
        let claude = make_profile(ProviderId::Claude, "inactive", "oauth");

        let profiles = vec![
            codex_oauth_1.clone(),
            codex_oauth_2.clone(),
            codex_endpoint,
            codex_apikey,
            agy_1.clone(),
            agy_2.clone(),
            claude.clone(),
        ];
        let mut active = HashMap::new();
        active.insert(ProviderId::Codex, codex_oauth_1.id);
        active.insert(ProviderId::Agy, agy_1.id);
        assert_eq!(
            select_profiles_for_scheduled_check(&profiles, &active, ProviderId::Claude, QuotaCheckScope::AllOAuth, None),
            vec![claude.id]
        );

        assert_eq!(
            select_profiles_for_scheduled_check(
                &profiles,
                &active,
                ProviderId::Codex,
                QuotaCheckScope::ActiveOnly,
                None
            ),
            vec![codex_oauth_1.id]
        );
        assert_eq!(
            select_profiles_for_scheduled_check(
                &profiles,
                &active,
                ProviderId::Codex,
                QuotaCheckScope::AllOAuth,
                None
            ),
            vec![codex_oauth_1.id, codex_oauth_2.id]
        );
        assert_eq!(
            select_profiles_for_scheduled_check(
                &profiles,
                &active,
                ProviderId::Agy,
                QuotaCheckScope::AllOAuth,
                Some(agy_1.id)
            ),
            vec![agy_1.id, agy_2.id]
        );
    }

    #[test]
    fn evaluates_low_quota_alerts_with_dedup_and_recovery() {
        let mut sched = SchedulerState::default();
        let settings = AppSettings {
            low_quota_alert_enabled: true,
            low_quota_threshold_percent: 15,
            ..AppSettings::default()
        };
        let profile = make_profile(ProviderId::Codex, "dev@example.com", "oauth");
        let reset_1 = DateTime::from_timestamp(1_700_010_000, 0).unwrap();

        let low_report = QuotaReport::now(QuotaState::Ok {
            plan: Some("plus".into()),
            windows: vec![QuotaWindow {
                group: None, description: None, kind: None,
                label: "5h".into(),
                remaining_percent: 12.0,
                reset_at: Some(reset_1),
                disabled: false,
            }],
            limit_reached: false,
        });

        let first = sched.evaluate_low_quota_alerts(&profile, &low_report, &settings);
        assert_eq!(first.len(), 1);
        assert_eq!(first[0].remaining_percent, 12.0);
        let (title, body) = format_low_quota_alert(&first[0]);
        assert!(title.contains("Codex"));
        assert!(body.contains("12%"));

        // Same window & reset_at does not repeat alert
        let second = sched.evaluate_low_quota_alerts(&profile, &low_report, &settings);
        assert!(second.is_empty());

        // Recovery above threshold clears dedup state
        let ok_report = QuotaReport::now(QuotaState::Ok {
            plan: Some("plus".into()),
            windows: vec![QuotaWindow {
                group: None, description: None, kind: None,
                label: "5h".into(),
                remaining_percent: 80.0,
                reset_at: Some(reset_1),
                disabled: false,
            }],
            limit_reached: false,
        });
        assert!(sched.evaluate_low_quota_alerts(&profile, &ok_report, &settings).is_empty());

        // Dropping again fires a new alert
        let third = sched.evaluate_low_quota_alerts(&profile, &low_report, &settings);
        assert_eq!(third.len(), 1);
    }
}
