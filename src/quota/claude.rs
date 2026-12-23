use super::{expired_message, QuotaState, QuotaWindow, http_agent};
use crate::providers::{parse, token};
use chrono::{DateTime, Utc};
use serde_json::Value;

const USAGE_URL: &str = "https://api.anthropic.com/api/oauth/usage";
const BETA_HEADER: &str = "oauth-2025-04-20";

fn known_windows() -> [(&'static str, &'static str); 5] {
    [
        ("five_hour", crate::i18n::t("quota.claude.five_hours")),
        ("seven_day", crate::i18n::t("quota.claude.seven_days")),
        ("seven_day_sonnet", crate::i18n::t("quota.claude.sonnet")),
        ("seven_day_opus", crate::i18n::t("quota.claude.opus")),
        ("seven_day_oauth_apps", crate::i18n::t("quota.claude.oauth")),
    ]
}

pub fn fetch(credentials_bytes: &[u8], retry_after: &mut Option<DateTime<Utc>>) -> QuotaState {
    let Ok(creds) = parse(credentials_bytes) else {
        return QuotaState::Error(crate::i18n::t("quota.claude.invalid").into());
    };
    let oauth = &creds["claudeAiOauth"];
    let Some(access_token) = token(&oauth["accessToken"]) else {
        return QuotaState::Error(crate::i18n::t("providers.claude.access").into());
    };

    if is_expired(&oauth["expiresAt"], Utc::now()) {
        return QuotaState::Message(expired_message().into());
    }

    let agent = http_agent();
    let mut resp = match agent
        .get(USAGE_URL)
        .header("Authorization", &format!("Bearer {access_token}"))
        .header("anthropic-beta", BETA_HEADER)
        .header("Accept", "application/json")
        .call()
    {
        Ok(r) => r,
        Err(_) => return QuotaState::Error(crate::i18n::t("quota.claude.connect").into()),
    };

    let status = resp.status().as_u16();
    if let Some(err_state) = classify_http_error(status) {
        if status == 429 {
            *retry_after = resp.headers().get("retry-after")
                .and_then(|v| v.to_str().ok())
                .and_then(|v| super::retry_after(v, Utc::now()));
        }
        return err_state;
    }

    let body = match resp.body_mut().read_to_string() {
        Ok(text) => text,
        Err(_) => return QuotaState::Error(crate::i18n::t("quota.claude.response").into()),
    };

    parse_usage(&body)
}

pub(crate) fn classify_http_error(status: u16) -> Option<QuotaState> {
    match status {
        403 => Some(QuotaState::Warning(crate::i18n::t("quota.claude.forbidden").into())),
        401 => Some(QuotaState::Message(expired_message().into())),
        429 => Some(QuotaState::RateLimited(
            crate::i18n::t("quota.claude.limited").into(),
        )),
        s if !(200..300).contains(&s) => {
            Some(QuotaState::Error(tr!("quota.claude.http", s = s)))
        }
        _ => None,
    }
}

pub(crate) fn is_credentials_expired(credentials_bytes: &[u8], now: DateTime<Utc>) -> bool {
    let Ok(creds) = parse(credentials_bytes) else {
        return true;
    };
    let oauth = &creds["claudeAiOauth"];
    if token(&oauth["accessToken"]).is_none() {
        return true;
    }
    is_expired(&oauth["expiresAt"], now)
}

pub(crate) fn is_expired(expires_at: &Value, now: DateTime<Utc>) -> bool {
    let Some(raw) = expires_at.as_i64() else {
        return false;
    };
    let expiry_secs = if raw > 10_000_000_000 { raw / 1000 } else { raw };
    expiry_secs <= now.timestamp()
}

pub fn parse_usage(raw: &str) -> QuotaState {
    let Ok(value) = serde_json::from_str::<Value>(raw) else {
        return QuotaState::Error(crate::i18n::t("quota.claude.read").into());
    };
    let Some(obj) = value.as_object() else {
        return QuotaState::Error(crate::i18n::t("quota.claude.read").into());
    };

    let mut windows = Vec::new();
    for (key, label) in known_windows() {
        if let Some(entry) = obj.get(key).and_then(Value::as_object) {
            if let Some(utilization) = entry.get("utilization").and_then(Value::as_f64) {
                let remaining_percent = (100.0 - utilization).clamp(0.0, 100.0) as f32;
                let reset_at = entry
                    .get("resets_at")
                    .and_then(Value::as_str)
                    .and_then(|s| DateTime::parse_from_rfc3339(s).ok())
                    .map(|dt| dt.with_timezone(&Utc));
                windows.push(QuotaWindow {
                    group: None,
                    description: None,
                    kind: Some(match key {
                        "five_hour" => super::WindowKind::FiveHour,
                        "seven_day" => super::WindowKind::Weekly,
                        _ => super::WindowKind::Other,
                    }),
                    label: label.to_owned(),
                    remaining_percent,
                    reset_at,
                    disabled: false,
                });
            }
        }
    }

    if windows.is_empty() {
        return QuotaState::Error(crate::i18n::t("quota.claude.read").into());
    }

    let limit_reached = windows.iter().any(|w| w.remaining_percent <= 0.0);
    QuotaState::Ok {
        plan: None,
        windows,
        limit_reached,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn parses_claude_usage_fixture() {
        let fixture = r#"{
            "five_hour": { "utilization": 18.0, "resets_at": "2026-12-14T06:00:00Z" },
            "seven_day": { "utilization": 52.5, "resets_at": "2026-12-20T00:00:00Z" },
            "seven_day_sonnet": { "utilization": 10.0, "resets_at": null },
            "seven_day_opus": null
        }"#;
        match parse_usage(fixture) {
            QuotaState::Ok { windows, limit_reached, .. } => {
                assert!(!limit_reached);
                assert_eq!(windows.len(), 3);
                assert_eq!(windows[0].label, crate::i18n::t("quota.claude.five_hours"));
                assert!((windows[0].remaining_percent - 82.0).abs() < 0.01);
                assert!(windows[0].reset_at.is_some());
                assert_eq!(windows[1].label, crate::i18n::t("quota.claude.seven_days"));
                assert!((windows[1].remaining_percent - 47.5).abs() < 0.01);
                assert_eq!(windows[2].label, crate::i18n::t("quota.claude.sonnet"));
                assert!((windows[2].remaining_percent - 90.0).abs() < 0.01);
                assert!(windows[2].reset_at.is_none());
            }
            other => panic!("unexpected state: {other:?}"),
        }
    }

    #[test]
    fn unknown_shape_returns_unreadable_error() {
        assert_eq!(
            parse_usage(r#"{"unexpected": 123}"#),
            QuotaState::Error(crate::i18n::t("quota.claude.read").into())
        );
    }

    #[test]
    fn detects_expired_timestamp_ms_and_secs() {
        let now = DateTime::from_timestamp(1_700_000_000, 0).unwrap();
        assert!(is_expired(&json!(1_699_999_000_000i64), now));
        assert!(!is_expired(&json!(1_700_001_000_000i64), now));
        assert!(is_expired(&json!(1_699_999_000i64), now));
    }

    #[test]
    fn classifies_http_429_as_rate_limited() {
        assert!(matches!(classify_http_error(429), Some(QuotaState::RateLimited(_))));
        assert!(matches!(classify_http_error(401), Some(QuotaState::Message(_))));
        assert!(matches!(classify_http_error(403), Some(QuotaState::Warning(_))));
        assert!(matches!(classify_http_error(502), Some(QuotaState::Error(_))));
        assert!(classify_http_error(200).is_none());
    }
}
