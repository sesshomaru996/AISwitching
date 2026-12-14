use super::{EXPIRED_MSG, QuotaState, QuotaWindow, http_agent};
use crate::providers::{parse, token};
use chrono::{DateTime, Utc};
use serde_json::Value;

const USAGE_URL: &str = "https://api.anthropic.com/api/oauth/usage";
const BETA_HEADER: &str = "oauth-2025-04-20";

const KNOWN_WINDOWS: [(&str, &str); 5] = [
    ("five_hour", "5 giờ"),
    ("seven_day", "7 ngày"),
    ("seven_day_sonnet", "Sonnet 7 ngày"),
    ("seven_day_opus", "Opus 7 ngày"),
    ("seven_day_oauth_apps", "OAuth 7 ngày"),
];

pub fn fetch(credentials_bytes: &[u8]) -> QuotaState {
    let Ok(creds) = parse(credentials_bytes) else {
        return QuotaState::Error("Dữ liệu đăng nhập Claude không hợp lệ".into());
    };
    let oauth = &creds["claudeAiOauth"];
    let Some(access_token) = token(&oauth["accessToken"]) else {
        return QuotaState::Error("Thiếu access token Claude".into());
    };

    if is_expired(&oauth["expiresAt"], Utc::now()) {
        return QuotaState::Message(EXPIRED_MSG.into());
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
        Err(_) => return QuotaState::Error("Không kết nối được tới máy chủ Claude (timeout/mạng)".into()),
    };

    let status = resp.status().as_u16();
    if let Some(err_state) = classify_http_error(status) {
        return err_state;
    }

    let body = match resp.body_mut().read_to_string() {
        Ok(text) => text,
        Err(_) => return QuotaState::Error("Không đọc được phản hồi quota Claude".into()),
    };

    parse_usage(&body)
}

pub(crate) fn classify_http_error(status: u16) -> Option<QuotaState> {
    match status {
        401 | 403 => Some(QuotaState::Message(EXPIRED_MSG.into())),
        429 => Some(QuotaState::RateLimited(
            "Máy chủ Claude giới hạn tần suất (HTTP 429) — tạm dừng tự kiểm tra 30 phút".into(),
        )),
        s if !(200..300).contains(&s) => {
            Some(QuotaState::Error(format!("Máy chủ Claude trả về lỗi HTTP {s}")))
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
        return QuotaState::Error("không đọc được quota".into());
    };
    let Some(obj) = value.as_object() else {
        return QuotaState::Error("không đọc được quota".into());
    };

    let mut windows = Vec::new();
    for (key, label) in KNOWN_WINDOWS {
        if let Some(entry) = obj.get(key).and_then(Value::as_object) {
            if let Some(utilization) = entry.get("utilization").and_then(Value::as_f64) {
                let remaining_percent = (100.0 - utilization).clamp(0.0, 100.0) as f32;
                let reset_at = entry
                    .get("resets_at")
                    .and_then(Value::as_str)
                    .and_then(|s| DateTime::parse_from_rfc3339(s).ok())
                    .map(|dt| dt.with_timezone(&Utc));
                windows.push(QuotaWindow {
                    label: label.to_owned(),
                    remaining_percent,
                    reset_at,
                    disabled: false,
                });
            }
        }
    }

    if windows.is_empty() {
        return QuotaState::Error("không đọc được quota".into());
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
                assert_eq!(windows[0].label, "5 giờ");
                assert!((windows[0].remaining_percent - 82.0).abs() < 0.01);
                assert!(windows[0].reset_at.is_some());
                assert_eq!(windows[1].label, "7 ngày");
                assert!((windows[1].remaining_percent - 47.5).abs() < 0.01);
                assert_eq!(windows[2].label, "Sonnet 7 ngày");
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
            QuotaState::Error("không đọc được quota".into())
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
        assert!(matches!(classify_http_error(403), Some(QuotaState::Message(_))));
        assert!(matches!(classify_http_error(502), Some(QuotaState::Error(_))));
        assert!(classify_http_error(200).is_none());
    }
}
