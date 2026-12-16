pub mod cache;
pub mod history;
pub mod agy;
pub mod claude;
pub mod claude_refresh;
pub mod codex;

use crate::providers::{Snapshot, parse, token};
use chrono::{DateTime, Utc};
use std::time::Duration;

pub fn expired_message() -> &'static str {
    crate::i18n::t("quota.mod.expired")
}

pub const TIMEOUT_SECS: u64 = 15;

#[derive(Clone, Debug, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct QuotaWindow {
    pub label: String,
    pub remaining_percent: f32,
    pub reset_at: Option<DateTime<Utc>>,
    pub disabled: bool,
}

#[derive(Clone, Debug, PartialEq, serde::Serialize, serde::Deserialize)]
pub enum QuotaState {
    Ok {
        plan: Option<String>,
        windows: Vec<QuotaWindow>,
        limit_reached: bool,
    },
    Message(String),
    Warning(String),
    RateLimited(String),
    Error(String),
}

#[derive(Clone, Debug, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct QuotaReport {
    pub state: QuotaState,
    pub fetched_at: DateTime<Utc>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub retry_after: Option<DateTime<Utc>>,
}

impl QuotaReport {
    pub fn pause_until(&self) -> DateTime<Utc> {
        let fallback = self.fetched_at.checked_add_signed(
            chrono::Duration::seconds(crate::scheduler::RATE_LIMIT_PAUSE_SECS)
        ).unwrap_or(DateTime::<Utc>::MAX_UTC);
        self.retry_after.map_or(fallback, |at| at.max(fallback))
    }

    pub fn now(state: QuotaState) -> Self {
        Self {
            state,
            fetched_at: Utc::now(),
            retry_after: None,
        }
    }
}

fn retry_after(header: &str, now: DateTime<Utc>) -> Option<DateTime<Utc>> {
    if let Ok(seconds) = header.trim().parse::<u64>() {
        return now.checked_add_signed(chrono::Duration::try_seconds(seconds.try_into().ok()?)?);
    }
    DateTime::parse_from_rfc2822(header.trim()).ok().map(|at| at.with_timezone(&Utc))
}

pub(crate) fn http_config() -> ureq::config::ConfigBuilder<ureq::typestate::AgentScope> {
    static INIT: std::sync::Once = std::sync::Once::new();
    INIT.call_once(|| {
        let _ = rustls::crypto::CryptoProvider::install_default(rustls_rustcrypto::provider());
    });
    ureq::Agent::config_builder()
        .timeout_global(Some(Duration::from_secs(TIMEOUT_SECS)))
        .http_status_as_error(false)
}

pub(crate) fn http_agent() -> ureq::Agent {
    ureq::Agent::new_with_config(http_config().build())
}

pub fn fetch_for_snapshot(snapshot: &Snapshot, is_live_agy: bool, usage: impl FnOnce() -> QuotaState) -> QuotaReport {
    let mut retry_after = None;
    let state = match snapshot {
        Snapshot::Endpoint { .. } => QuotaState::Message(crate::i18n::t("quota.mod.na").into()),
        Snapshot::Codex(bytes) => codex::fetch(bytes, &mut retry_after),
        Snapshot::Claude { credentials, .. } => claude::fetch(credentials, &mut retry_after),
        Snapshot::Agy { .. } => {
            if is_live_agy {
                usage()
            } else {
                QuotaState::Message(crate::i18n::t("quota.mod.inactive").into())
            }
        }
    };
    QuotaReport { retry_after, ..QuotaReport::now(state) }
}

pub fn is_snapshot_oauth(snapshot: &Snapshot) -> bool {
    match snapshot {
        Snapshot::Endpoint { .. } => false,
        Snapshot::Codex(bytes) => match parse(bytes) {
            Ok(auth) => {
                !(auth["auth_mode"].as_str() == Some("apikey")
                    || (token(&auth["OPENAI_API_KEY"]).is_some()
                        && token(&auth["tokens"]["access_token"]).is_none()))
            }
            Err(_) => true,
        },
        Snapshot::Claude { .. } | Snapshot::Agy { .. } => true,
    }
}

pub fn is_snapshot_token_expired(snapshot: &Snapshot, now: DateTime<Utc>) -> bool {
    match snapshot {
        Snapshot::Endpoint { .. } => false,
        Snapshot::Codex(bytes) => codex::is_auth_expired(bytes, now),
        Snapshot::Claude { credentials, .. } => claude::is_credentials_expired(credentials, now),
        Snapshot::Agy { primary, .. } => agy::is_primary_expired(primary, now),
    }
}

pub fn select_five_hour_window(windows: &[QuotaWindow]) -> Option<&QuotaWindow> {
    windows
        .iter()
        .find(|w| !w.disabled && is_five_hour_label(&w.label))
        .or_else(|| windows.iter().find(|w| !w.disabled))
        .or_else(|| windows.first())
}

pub fn is_seven_day_label(label: &str) -> bool {
    crate::i18n::matches("quota.claude.seven_days", label)
        || crate::i18n::matches("quota.codex.weekly", label)
        || crate::i18n::matches("quota.codex.week", label)
        || label == "seven_day"
}

pub fn is_five_hour_label(label: &str) -> bool {
    let lower = label.to_ascii_lowercase();
    crate::i18n::matches("quota.claude.five_hours", &lower)
        || lower.contains("5h")
        || lower.contains("5 hour")
        || lower.contains("five_hour")
}

#[cfg(test)]
mod endpoint_tests {
    use super::*;
    #[test]
    fn endpoint_quota_never_uses_network() {
        let snapshot = Snapshot::Endpoint { provider: crate::providers::ProviderId::Claude, auth: None, config: "{}".into() };
        assert!(matches!(fetch_for_snapshot(&snapshot, false, || unreachable!()).state, QuotaState::Message(s) if s == crate::i18n::t("quota.mod.na")));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::providers::ProviderId;

    #[test]
    fn retry_header_supports_seconds_http_dates_and_invalid_values() {
        let now = DateTime::from_timestamp(0, 0).unwrap();
        assert_eq!(retry_after("3600", now), Some(now + chrono::Duration::hours(1)));
        assert_eq!(retry_after("Thu, 01 Jan 1970 01:00:00 GMT", now), retry_after("3600", now));
        assert_eq!(retry_after("18446744073709551615", now), None);
        assert_eq!(retry_after("-1", now), None);
    }

    #[test]
    fn recognizes_cached_windows_in_either_language() {
        for raw in [
            include_str!("../../assets/i18n/en.json"),
            include_str!("../../assets/i18n/vi.json"),
        ] {
            let catalog: std::collections::HashMap<String, String> = serde_json::from_str(raw).unwrap();
            assert!(is_five_hour_label(&catalog["quota.claude.five_hours"]));
            assert!(is_seven_day_label(&catalog["quota.claude.seven_days"]));
            assert!(is_seven_day_label(&catalog["quota.codex.weekly"]));
            assert!(!is_seven_day_label(&catalog["quota.claude.sonnet"]));
            assert!(!is_seven_day_label(&catalog["quota.claude.opus"]));
        }
    }

    #[test]
    fn detects_oauth_and_expired_snapshots_without_network() {
        let now = DateTime::from_timestamp(1_700_000_000, 0).unwrap();

        let endpoint = Snapshot::Endpoint {
            provider: ProviderId::Codex,
            auth: None,
            config: String::new(),
        };
        assert!(!is_snapshot_oauth(&endpoint));
        assert!(!is_snapshot_token_expired(&endpoint, now));

        let codex_apikey = Snapshot::Codex(
            br#"{"auth_mode":"apikey","OPENAI_API_KEY":"sk-1234"}"#.to_vec(),
        );
        assert!(!is_snapshot_oauth(&codex_apikey));

        // {"exp":1699999000} -> eyJleHAiOjE2OTk5OTkwMDB9
        let codex_expired = Snapshot::Codex(
            br#"{"auth_mode":"chatgpt","tokens":{"access_token":"e30.eyJleHAiOjE2OTk5OTkwMDB9.sig"}}"#.to_vec(),
        );
        assert!(is_snapshot_oauth(&codex_expired));
        assert!(is_snapshot_token_expired(&codex_expired, now));

        // {"exp":1700001000} -> eyJleHAiOjE3MDAwMDEwMDB9
        let codex_valid = Snapshot::Codex(
            br#"{"auth_mode":"chatgpt","tokens":{"access_token":"e30.eyJleHAiOjE3MDAwMDEwMDB9.sig"}}"#.to_vec(),
        );
        assert!(!is_snapshot_token_expired(&codex_valid, now));

        let claude_expired = Snapshot::Claude {
            credentials: br#"{"claudeAiOauth":{"accessToken":"tok","expiresAt":1699999000000}}"#.to_vec(),
            account: None,
        };
        assert!(is_snapshot_oauth(&claude_expired));
        assert!(is_snapshot_token_expired(&claude_expired, now));

        let claude_valid = Snapshot::Claude {
            credentials: br#"{"claudeAiOauth":{"accessToken":"tok","expiresAt":1700001000000}}"#.to_vec(),
            account: None,
        };
        assert!(!is_snapshot_token_expired(&claude_valid, now));

        let agy_expired = Snapshot::Agy {
            primary: br#"{"token":{"access_token":"a","refresh_token":"r","token_type":"Bearer","expiry":"2020-01-01T00:00:00Z"}}"#.to_vec(),
            unified: None,
            source: crate::providers::AgySource::Legacy,
            possibly_stale: false,
        };
        assert!(is_snapshot_oauth(&agy_expired));
        assert!(is_snapshot_token_expired(&agy_expired, now));

        let agy_valid = Snapshot::Agy {
            primary: br#"{"token":{"access_token":"a","refresh_token":"r","token_type":"Bearer","expiry":"2030-01-01T00:00:00Z"}}"#.to_vec(),
            unified: None,
            source: crate::providers::AgySource::Legacy,
            possibly_stale: false,
        };
        assert!(!is_snapshot_token_expired(&agy_valid, now));
    }

    #[test]
    fn selects_five_hour_window_with_fallback() {
        let windows = vec![
            QuotaWindow {
                label: crate::i18n::t("quota.codex.weekly").into(),
                remaining_percent: 40.0,
                reset_at: None,
                disabled: false,
            },
            QuotaWindow {
                label: crate::i18n::t("quota.claude.five_hours").into(),
                remaining_percent: 72.0,
                reset_at: None,
                disabled: false,
            },
        ];
        assert_eq!(select_five_hour_window(&windows).unwrap().label, crate::i18n::t("quota.claude.five_hours"));

        let agy_windows = vec![
            QuotaWindow {
                label: "Disabled (5h)".into(),
                remaining_percent: 0.0,
                reset_at: None,
                disabled: true,
            },
            QuotaWindow {
                label: "Gemini Pro (5h)".into(),
                remaining_percent: 85.0,
                reset_at: None,
                disabled: false,
            },
        ];
        assert_eq!(
            select_five_hour_window(&agy_windows).unwrap().label,
            "Gemini Pro (5h)"
        );

        let fallback_windows = vec![QuotaWindow {
            label: crate::i18n::t("quota.claude.seven_days").into(),
            remaining_percent: 60.0,
            reset_at: None,
            disabled: false,
        }];
        assert_eq!(
            select_five_hour_window(&fallback_windows).unwrap().label,
            crate::i18n::t("quota.claude.seven_days")
        );
    }
}
