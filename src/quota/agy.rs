use super::{QuotaState, QuotaWindow, expired_message};
use crate::providers::{ProviderId, executable, parse, token};
use chrono::{DateTime, Utc};
use serde_json::Value;
use std::{
    io::{BufRead, BufReader, Read, Write},
    os::windows::process::CommandExt,
    process::{Command, Stdio},
    time::{Duration, Instant},
};

pub mod isolated;

// Proven once with `--verify-agy-isolation` on 2026-12-22: Credential Manager and the live files stayed unchanged.
// That run did not renew a token, so `leaked` keeps watching every later check.
const AGY_INACTIVE_QUOTA_VERIFIED: bool = true;
static LEAKED: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

pub fn inactive_enabled() -> bool {
    AGY_INACTIVE_QUOTA_VERIFIED && !LEAKED.load(std::sync::atomic::Ordering::Relaxed)
}

pub fn disable_inactive() {
    LEAKED.store(true, std::sync::atomic::Ordering::Relaxed);
}

const CREATE_NO_WINDOW: u32 = 0x0800_0000;

fn agy_command() -> Option<Command> {
    Some(base_command(executable(ProviderId::Agy)?))
}

fn base_command(exe: std::path::PathBuf) -> Command {
    let mut command = Command::new(exe);
    command
        .env("AGY_CLI_NONINTERACTIVE_HEADLESS", "1")
        .env("AGY_CLI_DISABLE_AUTO_UPDATE", "true")
        .env_remove("AGY_CLI_FORCE_FILE_TOKEN_STORAGE")
        .env_remove("GEMINI_API_KEY")
        .env_remove("GOOGLE_API_KEY")
        .env_remove("GOOGLE_APPLICATION_CREDENTIALS")
        .env_remove("AGY_ADC_AUTH")
        .env_remove("GOOGLE_GEMINI_BASE_URL")
        .env_remove("CLOUD_CODE_URL")
        .creation_flags(CREATE_NO_WINDOW);
    command
}

pub fn fetch_live() -> QuotaState {
    let Some(mut command) = agy_command() else {
        return QuotaState::Error(crate::i18n::t("quota.agy.missing").into());
    };
    command.args(["usage", "--json"]);
    match run(&mut command, false) {
        Ok((success, stdout, stderr)) => classify_output(success, &stdout, &stderr),
        Err(state) => state,
    }
}

fn run(command: &mut Command, isolated: bool) -> Result<(bool, String, String), QuotaState> {
    use crate::remote::runner::Job;
    use std::os::windows::io::AsRawHandle;

    let failed = || QuotaState::Error(crate::i18n::t("quota.agy.start").into());
    let job = if isolated {
        // Start suspended so even immediate descendants are inside the kill-on-close job.
        command.creation_flags(CREATE_NO_WINDOW | 0x0000_0004);
        Some(Job::new().map_err(|_| failed())?)
    } else { None };
    let Ok(mut child) = command
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
    else {
        return Err(failed());
    };
    if let Some(job) = &job {
        #[link(name = "ntdll")]
        unsafe extern "system" {
            fn NtResumeProcess(process: std::os::windows::io::RawHandle) -> i32;
        }
        let handle = child.as_raw_handle();
        if job.assign(handle).is_err() || unsafe { NtResumeProcess(handle) } < 0 {
            let _ = child.kill();
            let _ = child.wait();
            return Err(failed());
        }
    }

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
                if let Some(job) = &job { job.kill(); }
                let _ = child.kill();
                let _ = child.wait();
                break None;
            }
        }
    };

    let Some(status) = status else {
        return Err(QuotaState::Error(crate::i18n::t("quota.agy.timeout").into()));
    };

    drop(job);
    // Descendants can keep inherited pipes open even after agy exits.
    while stdout_handle.as_ref().is_some_and(|h| !h.is_finished())
        || stderr_handle.as_ref().is_some_and(|h| !h.is_finished())
    {
        if Instant::now() >= deadline {
            return Err(QuotaState::Error(crate::i18n::t("quota.agy.timeout").into()));
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    let stdout = stdout_handle.and_then(|h| h.join().ok()).unwrap_or_default();
    let stderr = stderr_handle.and_then(|h| h.join().ok()).unwrap_or_default();

    Ok((status.success(), stdout, stderr))
}

fn classify_output(success: bool, stdout: &str, stderr: &str) -> QuotaState {
    let result = parse_usage(stdout);
    if !success || !matches!(result, QuotaState::Ok { .. }) {
        let combined_lower = format!("{stdout}\n{stderr}").to_ascii_lowercase();
        if combined_lower.contains("429")
            || combined_lower.contains("too many requests")
            || combined_lower.contains("rate limit")
        {
            return QuotaState::RateLimited(crate::i18n::t("quota.agy.limited").into());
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

fn tier_label(raw: &str) -> Option<String> {
    let raw = raw.trim();
    if raw.is_empty() || raw.len() > 96 || raw.eq_ignore_ascii_case("unknown") || raw.chars().any(char::is_control) {
        return None;
    }
    // Match cockpit-tools' Antigravity badges, including the two distinct G1 Ultra plans.
    let slug = raw
        .split(|c: char| !c.is_ascii_alphanumeric())
        .filter(|s| !s.is_empty())
        .collect::<Vec<_>>()
        .join("-")
        .to_ascii_lowercase();
    let name = slug.strip_suffix("-tier").unwrap_or(&slug);
    let name = ["antigravity-", "google-one-ai-", "google-one-", "google-ai-"]
        .into_iter()
        .find_map(|prefix| name.strip_prefix(prefix))
        .unwrap_or(name);
    let label = match name {
        "g1-ultra" | "ultra-20x" => "ULTRA 20X",
        "g1-ultra-lite" | "ultra-lite" | "ultra-5x" => "ULTRA 5X",
        "gcp-ge-edu-pro" | "gcp-ge-edu-pro-emerging" | "edu-pro" => "EDU PRO",
        "premium" | "gdp-premium" => "PREMIUM",
        "enterprise" | "gcp-enterprise" | "enterprise-agent" => "ENTERPRISE",
        "business" | "ge-business" => "BUSINESS",
        "trial" | "ge-business-trial" => "TRIAL",
        "paygo" | "agy-business-paygo" | "gcp-ge-paygo" => "PAYGO",
        "edu" | "gcp-ge-edu" | "gcp-ge-edu-emerging" => "EDU",
        "gcp-ge-frontline-worker" | "gcp-ge-frontline-starter" => "FRONTLINE",
        "googler" | "googler-dogfood" => "GOOGLER",
        "aida" => "AIDA",
        _ => name.split('-').find_map(|word| match word {
            "ultra" => Some("ULTRA"),
            "pro" => Some("PRO"),
            "plus" => Some("PLUS"),
            "free" | "standard" | "legacy" | "unlicensed" => Some("FREE"),
            _ => None,
        }).unwrap_or(raw),
    };
    Some(label.to_owned())
}

pub(crate) fn tier(value: &Value) -> Option<String> {
    // allowedTiers lists eligibility, not the current subscription.
    [value, &value["userStatus"], &value["user_status"]].into_iter().find_map(|root| {
        [
            &root["paidTier"], &root["paid_tier"],
            &root["currentTier"], &root["current_tier"],
            &root["subscriptionTier"], &root["subscription_tier"],
            &root["userTier"], &root["user_tier"],
            &root["planStatus"]["planInfo"]["planName"],
            &root["plan_status"]["plan_info"]["plan_name"],
            &root["plan"],
        ].into_iter().find_map(|item| {
            [&item["id"], &item["clientExperienceTag"], &item["client_experience_tag"],
             &item["name"], &item["description"], item]
            .into_iter()
            .filter_map(Value::as_str)
            .find_map(tier_label)
        })
    })
}

fn acp_tier(response: &Value) -> Option<String> {
    let tier = response.pointer("/result/_meta/antigravity/tier")?;
    [&tier["id"], &tier["name"]].into_iter().filter_map(Value::as_str).find_map(tier_label)
}

// Cloud Code's health tier can be free even for a paid Antigravity subscription.
pub(crate) fn fetch_tier() -> Option<String> {
    let cwd = std::env::temp_dir();
    let mut child = agy_command()?.args(["acp", "--disable-telemetry"]).current_dir(&cwd)
        .stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::null()).spawn().ok()?;
    let mut input = child.stdin.take()?;
    let output = child.stdout.take()?;
    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let mut lines = BufReader::new(output.take(2 * 1024 * 1024)).lines();
        let mut request = |id: u8, method: &str, params: Value| -> Option<Value> {
            let message = serde_json::json!({"jsonrpc":"2.0", "id":id, "method":method, "params":params});
            writeln!(input, "{message}").ok()?;
            for line in lines.by_ref() {
                let response: Value = serde_json::from_str(&line.ok()?).ok()?;
                if response["id"] == id && response.get("method").is_none() {
                    return Some(response);
                }
            }
            None
        };
        let plan = request(1, "initialize", serde_json::json!({"protocolVersion":1,"clientCapabilities":{}}))
            .filter(|v| v.pointer("/result/agentCapabilities/_meta/antigravity/tier") == Some(&Value::Bool(true)))
            .and_then(|_| request(2, "session/new", serde_json::json!({"cwd":cwd,"mcpServers":[]})))
            .and_then(|v| acp_tier(&v));
        drop(input);
        let _ = tx.send(plan);
    });
    let result = rx.recv_timeout(Duration::from_secs(10));
    if result.is_ok() {
        for _ in 0..20 {
            if matches!(child.try_wait(), Ok(Some(_))) { return result.ok().flatten(); }
            std::thread::sleep(Duration::from_millis(25));
        }
    }
    let _ = child.kill();
    let _ = child.wait();
    result.ok().flatten()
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
    for (index, group) in groups.iter().enumerate() {
        let Some(buckets) = group.get("buckets").and_then(Value::as_array) else {
            continue;
        };
        let group_name = group["name"].as_str().filter(|s| !s.is_empty())
            .map(str::to_owned).unwrap_or_else(|| format!("{} {}", crate::i18n::t("quota.agy.bucket"), index + 1));
        let description = group["description"].as_str().map(str::to_owned);
        let primary = windows.is_empty() && !buckets.is_empty();
        for bucket in buckets {
            let disabled = bucket["disabled"].as_bool().unwrap_or(false);
            let Some(frac) = bucket["remaining_fraction"].as_f64().or(disabled.then_some(0.)) else {
                continue;
            };
            let remaining_percent = (frac * 100.0).clamp(0.0, 100.0) as f32;
            let name = bucket
                .get("name")
                .and_then(Value::as_str)
                .filter(|s| !s.is_empty())
                .or_else(|| bucket.get("id").and_then(Value::as_str).filter(|s| !s.is_empty()))
                .unwrap_or(crate::i18n::t("quota.agy.bucket"));
            let window = bucket.get("window").and_then(Value::as_str).filter(|s| !s.is_empty());
            let label = match window {
                Some(w) if !name.contains(w) => format!("{name} ({w})"),
                _ => name.to_owned(),
            };
            let reset_at = bucket.get("reset_time").and_then(parse_reset_time);
            let kind = window.into_iter().chain(bucket["id"].as_str())
                .map(super::WindowKind::parse).find(|k| *k != super::WindowKind::Other)
                .or_else(|| window.map(|_| super::WindowKind::Other));
            windows.push(QuotaWindow {
                group: Some(group_name.clone()), description: description.clone(), kind,
                label, remaining_percent, reset_at, disabled,
            });
        }
        if primary && windows.is_empty() {
            break;
        }
    }

    if windows.is_empty() {
        return QuotaState::Error(crate::i18n::t("quota.agy.read").into());
    }

    let mut state = QuotaState::Ok {
        plan: value
            .pointer("/command/data")
            .and_then(tier)
            .or_else(|| value.get("data").and_then(tier))
            .or_else(|| tier(&value)),
        windows,
        limit_reached: false,
    };
    let reached = state.counted_windows().any(|w| w.remaining_percent == 0.);
    if let QuotaState::Ok { limit_reached, .. } = &mut state {
        *limit_reached = reached;
    }
    state
}

fn parse_reset_time(val: &Value) -> Option<DateTime<Utc>> {
    if let Some(s) = val.as_str() {
        return DateTime::parse_from_rfc3339(s).ok().map(|dt| dt.with_timezone(&Utc));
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
    use serde_json::json;

    #[test]
    fn acp_reports_antigravity_subscription_not_cloud_code_eligibility() {
        let reply = json!({"result":{"_meta":{"antigravity":{
            "tier":{"name":"Google AI Pro","id":"g1-pro-tier"}
        }},"currentTier":{"id":"free-tier"}}});
        assert_eq!(acp_tier(&reply).as_deref(), Some("PRO"));
        assert_eq!(acp_tier(&json!({"result":{"currentTier":{"id":"free-tier"}}})), None);
    }

    #[test]
    fn tier_only_uses_explicit_subscription() {
        assert_eq!(tier(&json!({"allowedTiers":[{"name":"Pro"}]})), None);
        assert_eq!(tier(&json!({"currentTier":{"id":"free-tier"},"allowedTiers":[{"name":"Pro"}]})).as_deref(), Some("FREE"));
        assert_eq!(
            tier(&json!({"currentTier":{"id":"free"},"paidTier":{"name":"Pro"}})).as_deref(),
            Some("PRO")
        );
        assert_eq!(
            tier(&json!({"paidTier":"unknown","current_tier":{"id":"standard"}})).as_deref(),
            Some("FREE")
        );
        let raw = r#"{"command":{"data":{"plan":"Plus","groups":[{"buckets":[{"remaining_fraction":0.5}]}]}}}"#;
        assert!(matches!(parse_usage(raw), QuotaState::Ok { plan: Some(p), .. } if p == "PLUS"));
    }

    #[test]
    fn tier_resolves_cloud_code_and_composer_status() {
        for (input, expected) in [
            (json!({"paidTier":{"id":"G1_ULTRA_LITE_TIER","name":"Ultra"}}), "ULTRA 5X"),
            (json!({"paidTier":{"clientExperienceTag":"g1-ultra-tier","name":"Ultra"}}), "ULTRA 20X"),
            (json!({"currentTier":{"id":"unknown","description":"Google AI Pro"}}), "PRO"),
            (json!({"userStatus":{"userTier":{"id":"gcp-ge-edu-pro-emerging-tier"}}}), "EDU PRO"),
            (json!({"planStatus":{"planInfo":{"planName":"Google One AI Premium"}}}), "PREMIUM"),
            (json!({"subscription_tier":"  New-Plan  "}), "New-Plan"),
        ] {
            assert_eq!(tier(&input).as_deref(), Some(expected), "{input}");
        }
        assert_eq!(tier(&json!({"plan":"bad\nname"})), None);
    }

    #[test]
    fn agy_failure_kind() {
        assert!(matches!(classify_output(false, "", "not logged in"), QuotaState::Message(_)));
        assert!(matches!(
            classify_output(true, r#"{"error":"unauthenticated"}"#, ""),
            QuotaState::Message(_)
        ));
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
