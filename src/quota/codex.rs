use super::{expired_message, QuotaState, QuotaWindow, http_agent};
use crate::providers::{jwt, parse, token};
use chrono::{DateTime, Duration, Utc};
use serde_json::Value;

const USAGE_URL: &str = "https://chatgpt.com/backend-api/wham/usage";
const USER_AGENT: &str = "codex_cli_rs/0.0 (Windows)";

pub fn fetch(auth_bytes: &[u8], retry_after: &mut Option<DateTime<Utc>>) -> QuotaState {
    let Ok(auth) = parse(auth_bytes) else {
        return QuotaState::Error(crate::i18n::t("quota.codex.invalid").into());
    };

    if auth["auth_mode"].as_str() == Some("apikey")
        || (token(&auth["OPENAI_API_KEY"]).is_some()
            && token(&auth["tokens"]["access_token"]).is_none())
    {
        return QuotaState::Message(crate::i18n::t("quota.codex.key").into());
    }

    let Some(access_token) = token(&auth["tokens"]["access_token"]) else {
        return QuotaState::Error(crate::i18n::t("providers.codex.access").into());
    };

    if is_jwt_expired(access_token, Utc::now()) {
        return QuotaState::Message(expired_message().into());
    }

    let account_id_owned = token(&auth["tokens"]["account_id"])
        .map(str::to_owned)
        .or_else(|| {
            token(&auth["tokens"]["id_token"])
                .and_then(jwt)
                .and_then(|c| {
                    c["https://api.openai.com/auth"]["chatgpt_account_id"]
                        .as_str()
                        .filter(|s| !s.is_empty())
                        .map(str::to_owned)
                })
        });

    let agent = http_agent();
    let mut req = agent
        .get(USAGE_URL)
        .header("Authorization", &format!("Bearer {access_token}"))
        .header("User-Agent", USER_AGENT)
        .header("Accept", "application/json");
    if let Some(acc) = account_id_owned.as_deref() {
        req = req.header("ChatGPT-Account-Id", acc);
    }

    let mut resp = match req.call() {
        Ok(r) => r,
        Err(_) => return QuotaState::Error(crate::i18n::t("quota.codex.connect").into()),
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
        Err(_) => return QuotaState::Error(crate::i18n::t("quota.codex.response").into()),
    };

    parse_usage(&body, Utc::now())
}

pub(crate) fn classify_http_error(status: u16) -> Option<QuotaState> {
    match status {
        401 | 403 => Some(QuotaState::Message(expired_message().into())),
        429 => Some(QuotaState::RateLimited(
            crate::i18n::t("quota.codex.limited").into(),
        )),
        s if !(200..300).contains(&s) => {
            Some(QuotaState::Error(tr!("quota.codex.http", s = s)))
        }
        _ => None,
    }
}

pub(crate) fn is_auth_expired(auth_bytes: &[u8], now: DateTime<Utc>) -> bool {
    let Ok(auth) = parse(auth_bytes) else {
        return true;
    };
    if auth["auth_mode"].as_str() == Some("apikey")
        || (token(&auth["OPENAI_API_KEY"]).is_some()
            && token(&auth["tokens"]["access_token"]).is_none())
    {
        return false;
    }
    let Some(access_token) = token(&auth["tokens"]["access_token"]) else {
        return true;
    };
    is_jwt_expired(access_token, now)
}

fn is_jwt_expired(access_token: &str, now: DateTime<Utc>) -> bool {
    let Some(claims) = jwt(access_token) else {
        return false;
    };
    let Some(exp) = claims["exp"].as_i64() else {
        return false;
    };
    exp <= now.timestamp()
}

pub fn parse_usage(raw: &str, now: DateTime<Utc>) -> QuotaState {
    let Ok(value) = serde_json::from_str::<Value>(raw) else {
        return QuotaState::Error(crate::i18n::t("quota.codex.read").into());
    };
    let Some(obj) = value.as_object() else {
        return QuotaState::Error(crate::i18n::t("quota.codex.read").into());
    };

    let plan = obj
        .get("plan_type")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
        .map(str::to_owned);

    let Some(rate_limit) = obj.get("rate_limit").and_then(Value::as_object) else {
        return QuotaState::Error(crate::i18n::t("quota.codex.read").into());
    };

    let limit_reached = rate_limit
        .get("limit_reached")
        .and_then(Value::as_bool)
        .unwrap_or(false);

    let mut windows = Vec::new();
    if let Some(primary) = rate_limit.get("primary_window").and_then(Value::as_object) {
        if let Some(w) = parse_window(primary, crate::i18n::t("quota.claude.five_hours"), now) {
            windows.push(w);
        }
    }
    if let Some(secondary) = rate_limit.get("secondary_window").and_then(Value::as_object) {
        if let Some(w) = parse_window(secondary, crate::i18n::t("quota.codex.week"), now) {
            windows.push(w);
        }
    }

    if windows.is_empty() {
        return QuotaState::Error(crate::i18n::t("quota.codex.read").into());
    }

    QuotaState::Ok {
        plan,
        windows,
        limit_reached,
    }
}

fn parse_window(
    obj: &serde_json::Map<String, Value>,
    fallback_label: &str,
    now: DateTime<Utc>,
) -> Option<QuotaWindow> {
    let used = obj.get("used_percent")?.as_f64()?;
    let remaining_percent = (100.0 - used).clamp(0.0, 100.0) as f32;

    let label = obj
        .get("limit_window_seconds")
        .and_then(Value::as_i64)
        .map(format_window_seconds)
        .unwrap_or_else(|| fallback_label.to_owned());

    let reset_at = obj
        .get("reset_at")
        .and_then(Value::as_i64)
        .and_then(|ts| DateTime::from_timestamp(ts, 0))
        .or_else(|| {
            obj.get("reset_after_seconds")
                .and_then(Value::as_i64)
                .and_then(|secs| now.checked_add_signed(Duration::try_seconds(secs)?))
        });

    Some(QuotaWindow {
        group: None,
        description: None,
        kind: match obj.get("limit_window_seconds").and_then(Value::as_i64) {
            Some(18000) => Some(super::WindowKind::FiveHour),
            Some(604800) => Some(super::WindowKind::Weekly),
            _ => None,
        },
        label,
        remaining_percent,
        reset_at,
        disabled: false,
    })
}

fn format_window_seconds(secs: i64) -> String {
    if secs <= 0 {
        return crate::i18n::t("quota.codex.window").to_owned();
    }
    match secs {
        86400 => return crate::i18n::t("quota.codex.one_day").to_owned(),
        3600 => return crate::i18n::t("quota.codex.one_hour").to_owned(),
        60..=119 => return crate::i18n::t("quota.codex.one_minute").to_owned(),
        _ => {}
    }
    if secs % 86400 == 0 {
        let days = secs / 86400;
        if days == 7 {
            crate::i18n::t("quota.codex.weekly").to_owned()
        } else {
            tr!("quota.codex.days", days = days)
        }
    } else if secs % 3600 == 0 {
        tr!("quota.codex.hours", hours = secs / 3600)
    } else {
        tr!("quota.codex.minutes", minutes = secs / 60)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_codex_usage_fixture() {
        let fixture = r#"{
            "plan_type": "plus",
            "rate_limit": {
                "allowed": true,
                "limit_reached": false,
                "primary_window": {
                    "used_percent": 22.5,
                    "limit_window_seconds": 18000,
                    "reset_after_seconds": 3600,
                    "reset_at": 1790000000
                },
                "secondary_window": {
                    "used_percent": 65,
                    "limit_window_seconds": 604800,
                    "reset_after_seconds": 86400
                }
            }
        }"#;
        let now = DateTime::from_timestamp(1789996400, 0).unwrap();
        let state = parse_usage(fixture, now);
        match state {
            QuotaState::Ok { plan, windows, limit_reached } => {
                assert_eq!(plan.as_deref(), Some("plus"));
                assert!(!limit_reached);
                assert_eq!(windows.len(), 2);
                assert_eq!(windows[0].label, crate::i18n::t("quota.claude.five_hours"));
                assert!((windows[0].remaining_percent - 77.5).abs() < 0.01);
                assert_eq!(windows[0].reset_at, DateTime::from_timestamp(1790000000, 0));
                assert_eq!(windows[1].label, crate::i18n::t("quota.codex.weekly"));
                assert!((windows[1].remaining_percent - 35.0).abs() < 0.01);
                assert_eq!(windows[1].reset_at, Some(now + Duration::seconds(86400)));
            }
            other => panic!("unexpected state: {other:?}"),
        }
    }

    #[test]
    fn handles_apikey_and_unknown_shape() {
        let apikey = br#"{"auth_mode":"apikey","OPENAI_API_KEY":"sk-test1234"}"#;
        assert!(matches!(fetch(apikey, &mut None), QuotaState::Message(msg) if msg.contains("API key")));
        assert!(matches!(parse_usage("{}", Utc::now()), QuotaState::Error(_)));
    }

    #[test]
    fn classifies_http_429_as_rate_limited() {
        assert!(matches!(classify_http_error(429), Some(QuotaState::RateLimited(_))));
        assert!(matches!(classify_http_error(401), Some(QuotaState::Message(_))));
        assert!(matches!(classify_http_error(500), Some(QuotaState::Error(_))));
        assert!(classify_http_error(200).is_none());
    }
}
