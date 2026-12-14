use super::{EXPIRED_MSG, QuotaState, QuotaWindow, http_agent};
use crate::providers::{jwt, parse, token};
use chrono::{DateTime, Duration, Utc};
use serde_json::Value;

const USAGE_URL: &str = "https://chatgpt.com/backend-api/wham/usage";
const USER_AGENT: &str = "codex_cli_rs/0.0 (Windows)";

pub fn fetch(auth_bytes: &[u8]) -> QuotaState {
    let Ok(auth) = parse(auth_bytes) else {
        return QuotaState::Error("Dữ liệu auth Codex không hợp lệ".into());
    };

    if auth["auth_mode"].as_str() == Some("apikey")
        || (token(&auth["OPENAI_API_KEY"]).is_some()
            && token(&auth["tokens"]["access_token"]).is_none())
    {
        return QuotaState::Message("Không có quota (chế độ API key)".into());
    }

    let Some(access_token) = token(&auth["tokens"]["access_token"]) else {
        return QuotaState::Error("Thiếu access token Codex".into());
    };

    if is_jwt_expired(access_token, Utc::now()) {
        return QuotaState::Message(EXPIRED_MSG.into());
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
        Err(_) => return QuotaState::Error("Không kết nối được tới máy chủ Codex (timeout/mạng)".into()),
    };

    let status = resp.status().as_u16();
    if let Some(err_state) = classify_http_error(status) {
        return err_state;
    }

    let body = match resp.body_mut().read_to_string() {
        Ok(text) => text,
        Err(_) => return QuotaState::Error("Không đọc được phản hồi quota Codex".into()),
    };

    parse_usage(&body, Utc::now())
}

pub(crate) fn classify_http_error(status: u16) -> Option<QuotaState> {
    match status {
        401 | 403 => Some(QuotaState::Message(EXPIRED_MSG.into())),
        429 => Some(QuotaState::RateLimited(
            "Máy chủ Codex giới hạn tần suất (HTTP 429) — tạm dừng tự kiểm tra 30 phút".into(),
        )),
        s if !(200..300).contains(&s) => {
            Some(QuotaState::Error(format!("Máy chủ Codex trả về lỗi HTTP {s}")))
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
        return QuotaState::Error("Không đọc được quota".into());
    };
    let Some(obj) = value.as_object() else {
        return QuotaState::Error("Không đọc được quota".into());
    };

    let plan = obj
        .get("plan_type")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
        .map(str::to_owned);

    let Some(rate_limit) = obj.get("rate_limit").and_then(Value::as_object) else {
        return QuotaState::Error("Không đọc được quota".into());
    };

    let limit_reached = rate_limit
        .get("limit_reached")
        .and_then(Value::as_bool)
        .unwrap_or(false);

    let mut windows = Vec::new();
    if let Some(primary) = rate_limit.get("primary_window").and_then(Value::as_object) {
        if let Some(w) = parse_window(primary, "5 giờ", now) {
            windows.push(w);
        }
    }
    if let Some(secondary) = rate_limit.get("secondary_window").and_then(Value::as_object) {
        if let Some(w) = parse_window(secondary, "Tuần", now) {
            windows.push(w);
        }
    }

    if windows.is_empty() {
        return QuotaState::Error("Không đọc được quota".into());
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
                .map(|secs| now + Duration::seconds(secs))
        });

    Some(QuotaWindow {
        label,
        remaining_percent,
        reset_at,
        disabled: false,
    })
}

fn format_window_seconds(secs: i64) -> String {
    if secs <= 0 {
        return "Cửa sổ".to_owned();
    }
    if secs % 86400 == 0 {
        let days = secs / 86400;
        if days == 7 {
            "Tuần (7 ngày)".to_owned()
        } else {
            format!("{days} ngày")
        }
    } else if secs % 3600 == 0 {
        format!("{} giờ", secs / 3600)
    } else {
        format!("{} phút", secs / 60)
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
                assert_eq!(windows[0].label, "5 giờ");
                assert!((windows[0].remaining_percent - 77.5).abs() < 0.01);
                assert_eq!(windows[0].reset_at, DateTime::from_timestamp(1790000000, 0));
                assert_eq!(windows[1].label, "Tuần (7 ngày)");
                assert!((windows[1].remaining_percent - 35.0).abs() < 0.01);
                assert_eq!(windows[1].reset_at, Some(now + Duration::seconds(86400)));
            }
            other => panic!("unexpected state: {other:?}"),
        }
    }

    #[test]
    fn handles_apikey_and_unknown_shape() {
        let apikey = br#"{"auth_mode":"apikey","OPENAI_API_KEY":"sk-test1234"}"#;
        assert!(matches!(fetch(apikey), QuotaState::Message(msg) if msg.contains("API key")));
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
