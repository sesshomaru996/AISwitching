use crate::{
    providers::ProviderId,
    quota::{QuotaReport, QuotaState},
    settings::{AppSettings, QuotaCheckScope},
    store::Profile,
};
use chrono::{DateTime, Duration, Local, Utc};
use std::collections::HashMap;
use uuid::Uuid;

pub const RATE_LIMIT_PAUSE_SECS: i64 = 30 * 60;
pub const MAX_BACKOFF_SECS: i64 = 120 * 60;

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

#[derive(Clone, Debug, Default)]
pub struct SchedulerState {
    pub providers: HashMap<ProviderId, ProviderScheduleState>,
    pub alerted_low_windows: HashMap<(Uuid, String), Option<DateTime<Utc>>>,
}

impl SchedulerState {
    pub fn is_provider_due(
        &self,
        provider: ProviderId,
        settings: &AppSettings,
        now: DateTime<Utc>,
    ) -> bool {
        if !settings.auto_check_quota {
            return false;
        }
        let Some(state) = self.providers.get(&provider) else {
            return true;
        };
        if state.rate_limited_until.is_some_and(|until| until > now) {
            return false;
        }
        if state.next_allowed_at.is_some_and(|until| until > now) {
            return false;
        }
        match state.last_attempt_at {
            None => true,
            Some(last) => now >= last + Duration::minutes(i64::from(settings.quota_interval_minutes)),
        }
    }

    pub fn mark_skipped_cycle(
        &mut self,
        provider: ProviderId,
        settings: &AppSettings,
        now: DateTime<Utc>,
    ) {
        let entry = self.providers.entry(provider).or_default();
        entry.last_attempt_at = Some(now);
        entry.next_allowed_at =
            Some(now + Duration::minutes(i64::from(settings.quota_interval_minutes)));
    }

    pub fn record_outcome(
        &mut self,
        provider: ProviderId,
        state: &QuotaState,
        settings: &AppSettings,
        now: DateTime<Utc>,
    ) {
        let entry = self.providers.entry(provider).or_default();
        entry.last_attempt_at = Some(now);
        let interval = Duration::minutes(i64::from(settings.quota_interval_minutes));

        match state {
            QuotaState::Ok { .. } | QuotaState::Message(_) => {
                entry.consecutive_errors = 0;
                if entry.rate_limited_until.is_some_and(|until| until <= now) {
                    entry.rate_limited_until = None;
                }
                entry.next_allowed_at = Some(now + interval);
            }
            QuotaState::RateLimited(_) => {
                entry.consecutive_errors = entry.consecutive_errors.saturating_add(1);
                let until = now + Duration::seconds(RATE_LIMIT_PAUSE_SECS);
                entry.rate_limited_until = Some(until);
                entry.next_allowed_at = Some(until);
            }
            QuotaState::Error(_) => {
                entry.consecutive_errors = entry.consecutive_errors.saturating_add(1);
                let base_secs = i64::from(settings.quota_interval_minutes) * 60;
                let shift = entry.consecutive_errors.min(4);
                let backoff_secs = base_secs
                    .saturating_mul(1_i64 << shift)
                    .min(MAX_BACKOFF_SECS);
                entry.next_allowed_at = Some(now + Duration::seconds(backoff_secs));
            }
        }
    }

    pub fn evaluate_low_quota_alerts(
        &mut self,
        profile: &Profile,
        report: &QuotaReport,
        settings: &AppSettings,
    ) -> Vec<LowQuotaAlert> {
        if !settings.low_quota_alert_enabled {
            return Vec::new();
        }
        let QuotaState::Ok { windows, .. } = &report.state else {
            return Vec::new();
        };
        let threshold = f32::from(settings.low_quota_threshold_percent);
        let mut alerts = Vec::new();

        for window in windows {
            if window.disabled {
                continue;
            }
            let key = (profile.id, window.label.clone());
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
                        profile_name: profile.name.clone(),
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
            && (provider != ProviderId::Agy || live_agy_id == Some(p.id))
    };

    match scope {
        QuotaCheckScope::ActiveOnly => active
            .get(&provider)
            .copied()
            .filter(|id| profiles.iter().any(|p| p.id == *id && is_eligible_oauth(p)))
            .into_iter()
            .collect(),
        QuotaCheckScope::AllOAuth => profiles
            .iter()
            .filter(|p| is_eligible_oauth(p))
            .map(|p| p.id)
            .collect(),
    }
}

pub fn format_low_quota_alert(alert: &LowQuotaAlert) -> (String, String) {
    let title = format!(
        "Cảnh báo quota thấp — {}",
        alert.provider.display_name()
    );
    let reset_part = alert
        .reset_at
        .map(|dt| {
            format!(
                " · đặt lại {}",
                dt.with_timezone(&Local).format("%H:%M")
            )
        })
        .unwrap_or_default();
    let body = format!(
        "\"{}\": {} chỉ còn {:.0}%{}",
        alert.profile_name, alert.window_label, alert.remaining_percent, reset_part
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
            info: ProfileInfo {
                auth_kind: auth_kind.to_owned(),
                ..Default::default()
            },
            note: None,
            color_tag: crate::store::ColorTag::None,
            created_at: now,
            updated_at: now,
            last_used: None,
        }
    }

    #[test]
    fn respects_auto_toggle_and_interval() {
        let mut sched = SchedulerState::default();
        let mut settings = AppSettings::default();
        let t0 = DateTime::from_timestamp(1_700_000_000, 0).unwrap();

        assert!(!sched.is_provider_due(ProviderId::Codex, &settings, t0));

        settings.auto_check_quota = true;
        settings.quota_interval_minutes = 15;
        assert!(sched.is_provider_due(ProviderId::Codex, &settings, t0));

        sched.record_outcome(
            ProviderId::Codex,
            &QuotaState::Message("ok".into()),
            &settings,
            t0,
        );
        assert!(!sched.is_provider_due(
            ProviderId::Codex,
            &settings,
            t0 + Duration::minutes(14)
        ));
        assert!(sched.is_provider_due(
            ProviderId::Codex,
            &settings,
            t0 + Duration::minutes(15)
        ));
    }

    #[test]
    fn applies_exponential_backoff_and_30min_pause_on_429() {
        let mut sched = SchedulerState::default();
        let settings = AppSettings {
            auto_check_quota: true,
            quota_interval_minutes: 5,
            ..AppSettings::default()
        };
        let t0 = DateTime::from_timestamp(1_700_000_000, 0).unwrap();

        // First error: 5m * 2^1 = 10m
        sched.record_outcome(
            ProviderId::Claude,
            &QuotaState::Error("net".into()),
            &settings,
            t0,
        );
        assert!(!sched.is_provider_due(
            ProviderId::Claude,
            &settings,
            t0 + Duration::minutes(9)
        ));
        assert!(sched.is_provider_due(
            ProviderId::Claude,
            &settings,
            t0 + Duration::minutes(10)
        ));

        // 429 rate limit: pause 30 minutes for that provider only
        let t1 = t0 + Duration::minutes(10);
        sched.record_outcome(
            ProviderId::Claude,
            &QuotaState::RateLimited("429".into()),
            &settings,
            t1,
        );
        assert!(!sched.is_provider_due(
            ProviderId::Claude,
            &settings,
            t1 + Duration::minutes(29)
        ));
        assert!(sched.is_provider_due(
            ProviderId::Claude,
            &settings,
            t1 + Duration::minutes(30)
        ));
        assert!(sched.is_provider_due(ProviderId::Codex, &settings, t1));
    }

    #[test]
    fn selects_active_only_vs_all_oauth_and_skips_endpoints() {
        let codex_oauth_1 = make_profile(ProviderId::Codex, "c1", "oauth");
        let codex_oauth_2 = make_profile(ProviderId::Codex, "c2", "oauth");
        let codex_endpoint = make_profile(ProviderId::Codex, "ep", "endpoint");
        let codex_apikey = make_profile(ProviderId::Codex, "ak", "apikey");
        let agy_1 = make_profile(ProviderId::Agy, "a1", "oauth");
        let agy_2 = make_profile(ProviderId::Agy, "a2", "oauth");

        let profiles = vec![
            codex_oauth_1.clone(),
            codex_oauth_2.clone(),
            codex_endpoint,
            codex_apikey,
            agy_1.clone(),
            agy_2.clone(),
        ];
        let mut active = HashMap::new();
        active.insert(ProviderId::Codex, codex_oauth_1.id);
        active.insert(ProviderId::Agy, agy_1.id);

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
            vec![agy_1.id]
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
                label: "5 giờ".into(),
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
                label: "5 giờ".into(),
                remaining_percent: 80.0,
                reset_at: Some(reset_1),
                disabled: false,
            }],
            limit_reached: false,
        });
        assert!(sched
            .evaluate_low_quota_alerts(&profile, &ok_report, &settings)
            .is_empty());

        // Dropping again fires a new alert
        let third = sched.evaluate_low_quota_alerts(&profile, &low_report, &settings);
        assert_eq!(third.len(), 1);
    }
}
