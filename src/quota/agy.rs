use super::{expired_message, QuotaState, QuotaWindow};
use crate::providers::{executable, parse, token};
use chrono::{DateTime, Utc};
use serde_json::Value;
use std::{
    io::Read,
    os::windows::process::CommandExt,
    process::{Command, Stdio},
    time::{Duration, Instant},
};

const CREATE_NO_WINDOW: u32 = 0x0800_0000;

pub fn fetch_live() -> QuotaState {
    let Some(exe) = executable("agy") else {
        return QuotaState::Error(crate::i18n::t("quota.agy.missing").into());
    };

    let Ok(mut child) = Command::new(exe)
        .args(["usage", "--json"])
        .env("AGY_CLI_NONINTERACTIVE_HEADLESS", "1")
        .env("AGY_CLI_DISABLE_AUTO_UPDATE", "true")
        .env_remove("AGY_CLI_FORCE_FILE_TOKEN_STORAGE")
        .env_remove("GEMINI_API_KEY")
        .env_remove("GOOGLE_API_KEY")
        .env_remove("GOOGLE_APPLICATION_CREDENTIALS")
        .env_remove("AGY_ADC_AUTH")
        .env_remove("GOOGLE_GEMINI_BASE_URL")
        .env_remove("CLOUD_CODE_URL")
        .creation_flags(CREATE_NO_WINDOW)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
    else {
        return QuotaState::Error(crate::i18n::t("quota.agy.start").into());
    };

    let stdout_handle = child.stdout.take().map(|mut out| {
        std::thread::spawn(move || {
            let mut buf = String::new();
            let _ = out.read_to_string(&mut buf);
            buf
        })
    });
    let stderr_handle = child.stderr.take().map(|mut err| {
        std::thread::spawn(move || {
            let mut buf = String::new();
            let _ = err.read_to_string(&mut buf);
            buf
        })
    });

    let deadline = Instant::now() + Duration::from_secs(20);
    let status = loop {
        match child.try_wait() {
            Ok(Some(status)) => break Some(status),
            Ok(None) if Instant::now() < deadline => {
                std::thread::sleep(Duration::from_millis(50));
            }
            _ => {
                let _ = child.kill();
                let _ = child.wait();
                break None;
            }
        }
    };

    let Some(status) = status else {
        return QuotaState::Error(crate::i18n::t("quota.agy.timeout").into());
    };

    // Descendants can keep inherited pipes open even after agy exits.
    while stdout_handle.as_ref().is_some_and(|h| !h.is_finished())
        || stderr_handle.as_ref().is_some_and(|h| !h.is_finished())
    {
        if Instant::now() >= deadline {
            return QuotaState::Error(crate::i18n::t("quota.agy.timeout").into());
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    let stdout = stdout_handle
        .and_then(|h| h.join().ok())
        .unwrap_or_default();
    let stderr = stderr_handle
        .and_then(|h| h.join().ok())
        .unwrap_or_default();

    classify_output(status.success(), &stdout, &stderr)
}

fn classify_output(success: bool, stdout: &str, stderr: &str) -> QuotaState {
    let result = parse_usage(stdout);
    if !success || !matches!(result, QuotaState::Ok { .. }) {
        let combined_lower = format!("{stdout}\n{stderr}").to_ascii_lowercase();
        if combined_lower.contains("429")
            || combined_lower.contains("too many requests")
            || combined_lower.contains("rate limit")
        {
            return QuotaState::RateLimited(
                crate::i18n::t("quota.agy.limited").into(),
            );
        }
        if combined_lower.contains("401")
            || combined_lower.contains("403")
            || combined_lower.contains("unauthenticated")
            || combined_lower.contains("expired token")
            || combined_lower.contains("token expired")
            || combined_lower.contains("credentials expired")
            || combined_lower.contains("login required")
            || combined_lower.contains("not signed in")
            || combined_lower.contains("session expired")
            || combined_lower.contains("token_expired")
            || combined_lower.contains("token has expired")
            || combined_lower.contains("invalid_grant")
            || combined_lower.contains("not authenticated")
            || combined_lower.contains("please log in")
            || combined_lower.contains("please sign in")
            || combined_lower.contains("not logged in")
        {
            return QuotaState::Message(expired_message().into());
        }
        if !success {
            return QuotaState::Error(crate::i18n::t("quota.agy.failed").into());
        }
    }

    result
}

pub(crate) fn is_primary_expired(primary_bytes: &[u8], now: DateTime<Utc>) -> bool {
    let Ok(value) = parse(primary_bytes) else {
        return true;
    };
    if token(&value["token"]["access_token"]).is_none() {
        return true;
    }
    match value.pointer("/token/expiry").and_then(parse_reset_time) {
        Some(expiry) => expiry <= now,
        None => false,
    }
}

pub fn parse_usage(raw: &str) -> QuotaState {
    let trimmed = raw.trim();
    let Ok(value) = serde_json::from_str::<Value>(trimmed) else {
        return QuotaState::Error(crate::i18n::t("quota.agy.read").into());
    };

    let groups = value
        .pointer("/command/data/groups")
        .or_else(|| value.pointer("/data/groups"))
        .and_then(Value::as_array);

    let Some(groups) = groups else {
        return QuotaState::Error(crate::i18n::t("quota.agy.read").into());
    };

    let mut windows = Vec::new();
    for group in groups {
        let Some(buckets) = group.get("buckets").and_then(Value::as_array) else {
            continue;
        };
        for bucket in buckets {
            let Some(frac) = bucket.get("remaining_fraction").and_then(Value::as_f64) else {
                continue;
            };
            let remaining_percent = (frac * 100.0).clamp(0.0, 100.0) as f32;
            let name = bucket
                .get("name")
                .and_then(Value::as_str)
                .filter(|s| !s.is_empty())
                .or_else(|| bucket.get("id").and_then(Value::as_str).filter(|s| !s.is_empty()))
                .unwrap_or(crate::i18n::t("quota.agy.bucket"));
            let window = bucket
                .get("window")
                .and_then(Value::as_str)
                .filter(|s| !s.is_empty());
            let label = match window {
                Some(w) if !name.contains(w) => format!("{name} ({w})"),
                _ => name.to_owned(),
            };
            let reset_at = bucket
                .get("reset_time")
                .and_then(parse_reset_time);
            let disabled = bucket
                .get("disabled")
                .and_then(Value::as_bool)
                .unwrap_or(false);
            windows.push(QuotaWindow {
                label,
                remaining_percent,
                reset_at,
                disabled,
            });
        }
    }

    if windows.is_empty() {
        return QuotaState::Error(crate::i18n::t("quota.agy.read").into());
    }

    let limit_reached = windows
        .iter()
        .any(|w| !w.disabled && w.remaining_percent <= 0.0);
    QuotaState::Ok {
        plan: None,
        windows,
        limit_reached,
    }
}

fn parse_reset_time(val: &Value) -> Option<DateTime<Utc>> {
    if let Some(s) = val.as_str() {
        return DateTime::parse_from_rfc3339(s)
            .ok()
            .map(|dt| dt.with_timezone(&Utc));
    }
    if let Some(ts) = val.as_i64() {
        let secs = if ts > 10_000_000_000 { ts / 1000 } else { ts };
        return DateTime::from_timestamp(secs, 0);
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn agy_failure_kind() {
        assert!(matches!(classify_output(false, "", "not logged in"), QuotaState::Message(_)));
        assert!(matches!(classify_output(true, r#"{"error":"unauthenticated"}"#, ""), QuotaState::Message(_)));
        assert!(matches!(classify_output(false, "", "429"), QuotaState::RateLimited(_)));
        assert!(matches!(classify_output(false, "", "certificate expired"), QuotaState::Error(_)));
    }

    #[test]
    fn parses_agy_usage_fixture() {
        let fixture = r#"{
            "command": {
                "data": {
                    "groups": [
                        {
                            "name": "Gemini",
                            "buckets": [
                                {
                                    "id": "pro-5h",
                                    "name": "Gemini Pro",
                                    "window": "5h",
                                    "remaining_fraction": 0.72,
                                    "reset_time": "2026-12-14T08:00:00Z",
                                    "disabled": false
                                },
                                {
                                    "id": "flash-day",
                                    "name": "Gemini Flash",
                                    "window": "24h",
                                    "remaining_fraction": 0.15,
                                    "reset_time": "2026-12-15T00:00:00Z",
                                    "disabled": false
                                },
                                {
                                    "id": "disabled-bucket",
                                    "name": "Experimental",
                                    "window": "5h",
                                    "remaining_fraction": 0.0,
                                    "reset_time": null,
                                    "disabled": true
                                }
                            ]
                        }
                    ]
                }
            }
        }"#;
        match parse_usage(fixture) {
            QuotaState::Ok { windows, limit_reached, .. } => {
                assert!(!limit_reached);
                assert_eq!(windows.len(), 3);
                assert_eq!(windows[0].label, "Gemini Pro (5h)");
                assert!((windows[0].remaining_percent - 72.0).abs() < 0.01);
                assert!(windows[0].reset_at.is_some());
                assert!(!windows[0].disabled);
                assert_eq!(windows[1].label, "Gemini Flash (24h)");
                assert!((windows[1].remaining_percent - 15.0).abs() < 0.01);
                assert!(windows[2].disabled);
            }
            other => panic!("unexpected state: {other:?}"),
        }
    }

    #[test]
    fn invalid_agy_json_returns_error() {
        assert!(matches!(parse_usage("not json"), QuotaState::Error(_)));
        assert!(matches!(parse_usage(r#"{"command":{}}"#), QuotaState::Error(_)));
    }
}
