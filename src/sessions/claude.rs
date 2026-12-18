use crate::i18n::t;
use super::{
    EventKind, ParsedSession, SessionEvent, SessionSummary, TokenUsage, determine_status,
    file_mtime_utc, json_str, open_shared_readonly, parse_rfc3339, Activity,
    truncate_text, update_time_bounds,
};
use crate::providers::ProviderId;
use chrono::{DateTime, Utc};
use serde_json::Value;
use std::{
    collections::{HashMap, HashSet},
    fs,
    io::Read,
    path::{Path, PathBuf},
};

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ClaudePidSession {
    pub pid: u32,
    pub session_id: String,
    pub cwd: Option<String>,
    pub started_at: Option<DateTime<Utc>>,
    pub updated_at: Option<DateTime<Utc>>,
    pub status: Option<String>,
    pub proc_start_ft: Option<u64>,
    pub name: Option<String>,
}

pub fn parse_session_registry_bytes(bytes: &[u8]) -> Option<ClaudePidSession> {
    let v: Value = serde_json::from_slice(bytes).ok()?;
    let pid = v["pid"].as_u64().and_then(|p| u32::try_from(p).ok())?;
    let session_id = json_str(&v["sessionId"])?;
    let cwd = json_str(&v["cwd"]);
    let started_at = v["startedAt"].as_i64().and_then(DateTime::from_timestamp_millis);
    let updated_at = v["updatedAt"].as_i64().and_then(DateTime::from_timestamp_millis);
    let status = json_str(&v["status"]);
    let proc_start_ft = v["procStartFt"]
        .as_str()
        .and_then(|s| s.trim().parse::<u64>().ok());
    let name = json_str(&v["name"]);
    Some(ClaudePidSession {
        pid,
        session_id,
        cwd,
        started_at,
        updated_at,
        status,
        proc_start_ft,
        name,
    })
}

pub fn is_pid_session_alive(
    entry: &ClaudePidSession,
    pid_map: &HashMap<u32, Option<u64>>,
) -> bool {
    let Some(actual_ft) = pid_map.get(&entry.pid) else {
        return false;
    };
    match (entry.proc_start_ft, *actual_ft) {
        (Some(expected), Some(actual)) => expected.abs_diff(actual) <= 10_000_000,
        _ => true,
    }
}

pub fn parse_bytes(bytes: &[u8]) -> ParsedSession {
    let mut parsed = ParsedSession::default();
    let mut summed_tokens = TokenUsage::default();
    let mut cost_state_tokens = TokenUsage::default();
    let mut seen_msg_ids: HashSet<String> = HashSet::new();

    for raw_line in bytes.split(|&b| b == b'\n') {
        let line = trim_line(raw_line);
        if line.is_empty() || !should_parse_claude_line(line) {
            continue;
        }
        let Ok(v) = serde_json::from_slice::<Value>(line) else {
            continue;
        };

        if parsed.id.is_none() {
            parsed.id = json_str(&v["sessionId"]);
        }
        if let Some(cwd) = json_str(&v["cwd"]) {
            parsed.project_dir = Some(cwd);
        }

        let ts = v["timestamp"].as_str().and_then(parse_rfc3339);
        update_time_bounds(&mut parsed.started, &mut parsed.last_activity, ts);

        let kind = v["type"].as_str().unwrap_or("");
        match kind {
            "user" => {
                parsed.activity = Activity::default();
                parsed.turn_active = true;
                let content = &v["message"]["content"];
                if let Some(text) = content.as_str() {
                    let trimmed = text.trim();
                    if !trimmed.is_empty() {
                        if parsed.title.is_none() {
                            parsed.title = super::presentation::title(trimmed);
                        }
                        parsed.events.push(SessionEvent {
                            time: ts,
                            kind: EventKind::User,
                            text: trimmed.to_owned(),
                            tool_name: None,
                            meta: Default::default(),
                        });
                    }
                } else if let Some(arr) = content.as_array() {
                    for block in arr {
                        match block["type"].as_str().unwrap_or("") {
                            "text" => {
                                if let Some(text) = json_str(&block["text"]) {
                                    if parsed.title.is_none() {
                                        parsed.title = super::presentation::title(&text);
                                    }
                                    parsed.events.push(SessionEvent {
                                        time: ts,
                                        kind: EventKind::User,
                                        text,
                                        tool_name: None,
                                        meta: Default::default(),
                                    });
                                }
                            }
                            "tool_result" => {
                                let is_err = block["is_error"].as_bool().unwrap_or(false);
                                let raw_text = extract_tool_result_text(&block["content"]);
                                let text = if is_err {
                                    tr!("sessions.error", message = raw_text)
                                } else {
                                    raw_text
                                };
                                parsed.events.push(SessionEvent {
                                    time: ts,
                                    kind: EventKind::ToolResult,
                                    text,
                                    tool_name: None,
                                    meta: super::ToolMeta {
                                        call_id: json_str(&block["tool_use_id"]),
                                        is_error: is_err,
                                        ..Default::default()
                                    },
                                });
                            }
                            _ => {}
                        }
                    }
                }
            }
            "assistant" => {
                parsed.turn_active = !matches!(
                    v["message"]["stop_reason"].as_str(),
                    Some("end_turn" | "stop_sequence" | "max_tokens" | "refusal")
                );
                parsed.activity = if v["isApiErrorMessage"] == true {
                    Activity::Error
                } else if parsed.turn_active { Activity::default() } else { Activity::Completed };
                let msg = &v["message"];
                if let Some(model) = json_str(&msg["model"]).or_else(|| json_str(&v["requestedModel"]))
                {
                    parsed.model = Some(model);
                }
                let msg_id = json_str(&msg["id"]);
                let count_usage = match &msg_id {
                    Some(id) => seen_msg_ids.insert(id.clone()),
                    None => true,
                };
                if count_usage {
                    if let Some(usage) = parse_claude_usage(&msg["usage"]) {
                        summed_tokens.add_assign(usage);
                    }
                }

                if let Some(arr) = msg["content"].as_array() {
                    for block in arr {
                        match block["type"].as_str().unwrap_or("") {
                            "thinking" => {
                                if let Some(thinking) = json_str(&block["thinking"]) {
                                    parsed.events.push(SessionEvent {
                                        time: ts,
                                        kind: EventKind::Thinking,
                                        text: thinking,
                                        tool_name: None,
                                        meta: Default::default(),
                                    });
                                }
                            }
                            "tool_use" => {
                                let name =
                                    json_str(&block["name"]).unwrap_or_else(|| t("sessions.tool").into());
                                parsed.activity = if name == "AskUserQuestion" { Activity::Input } else { Activity::Tool };
                                let input_text = if block["input"].is_null() {
                                    String::new()
                                } else {
                                    serde_json::to_string_pretty(&block["input"])
                                        .unwrap_or_else(|_| block["input"].to_string())
                                };
                                parsed.events.push(SessionEvent {
                                    time: ts,
                                    kind: EventKind::ToolCall,
                                    text: input_text,
                                    tool_name: Some(name),
                                    meta: super::ToolMeta {
                                        call_id: json_str(&block["id"]),
                                        parent_id: json_str(&v["parent_tool_use_id"]).or_else(|| json_str(&block["parent_tool_use_id"])),
                                        ..Default::default()
                                    },
                                });
                            }
                            "text" => {
                                if let Some(text) = json_str(&block["text"]) {
                                    parsed.events.push(SessionEvent {
                                        time: ts,
                                        kind: EventKind::Assistant,
                                        text,
                                        tool_name: None,
                                        meta: super::ToolMeta {
                                            is_error: v["isApiErrorMessage"] == true,
                                            ..Default::default()
                                        },
                                    });
                                }
                            }
                            _ => {}
                        }
                    }
                }
            }
            "system" => {
                let subtype = json_str(&v["subtype"]).unwrap_or_else(|| t("sessions.system").into());
                let content = json_str(&v["content"])
                    .or_else(|| json_str(&v["stopReason"]).map(|r| format!("{subtype}: {r}")))
                    .unwrap_or(subtype);
                parsed.events.push(SessionEvent {
                    time: ts,
                    kind: EventKind::System,
                    text: content,
                    tool_name: None,
                    meta: Default::default(),
                });
            }
            "summary" => {
                if let Some(summary) = json_str(&v["summary"]) {
                    if parsed.title.is_none() {
                        parsed.title = Some(truncate_text(&summary, 90));
                    }
                    parsed.events.push(SessionEvent {
                        time: ts,
                        kind: EventKind::System,
                        text: tr!("sessions.summary", summary = summary),
                        tool_name: None,
                        meta: Default::default(),
                    });
                }
            }
            "cost-state" => {
                if let Some(usage) = parse_cost_state_usage(&v["modelUsage"]) {
                    cost_state_tokens = usage;
                }
            }
            "last-prompt" => {
                if parsed.title.is_none() {
                    if let Some(prompt) = json_str(&v["lastPrompt"]) {
                        parsed.title = super::presentation::title(&prompt);
                    }
                }
            }
            _ => {}
        }
    }

    if parsed.turn_active {
        for event in parsed.events.iter_mut().rev() {
            match event.kind {
                EventKind::ToolCall => event.meta.pending = event.meta.call_id.is_some(),
                EventKind::ToolResult => {}
                _ => break,
            }
        }
    }
    parsed.tokens = if summed_tokens.effective_total() >= cost_state_tokens.effective_total() {
        summed_tokens
    } else {
        cost_state_tokens
    };
    parsed
}

pub fn scan_sessions(
    cache: &mut super::SummaryCache,
    claude_dir: &Path,
    pid_map: &HashMap<u32, Option<u64>>,
    claude_proc_running: bool,
    now: DateTime<Utc>,
) -> Vec<SessionSummary> {
    if !claude_dir.is_dir() {
        return Vec::new();
    }

    let live_registry = read_live_registry(claude_dir, pid_map);
    let jsonl_files = collect_project_jsonl_files(claude_dir);

    let mut summaries = Vec::with_capacity(jsonl_files.len());
    for path in jsonl_files {
        let Ok((parsed, file_size)) = cache.read(&path, parse_bytes) else { continue; };

        let file_stem = path
            .file_stem()
            .unwrap_or_default()
            .to_string_lossy()
            .into_owned();
        let id = parsed.id.clone().unwrap_or(file_stem);

        let reg = live_registry.get(&id);
        let mtime = file_mtime_utc(&path);
        let last_activity = [parsed.last_activity, mtime, reg.and_then(|r| r.updated_at)]
            .into_iter()
            .flatten()
            .max();
        let started = [parsed.started, reg.and_then(|r| r.started_at), last_activity]
            .into_iter()
            .flatten()
            .min();

        let idle = reg.and_then(|r| r.status.as_deref()) == Some("idle");
        let status = determine_status(
            parsed.turn_active && !idle,
            reg.is_some() || claude_proc_running,
            mtime,
            now,
        );

        let project_dir = parsed
            .project_dir
            .or_else(|| reg.and_then(|r| r.cwd.clone()));
        let title = reg
            .and_then(|r| r.name.clone())
            .or(parsed.title)
            .unwrap_or_else(|| tr!("sessions.fallback", tool = "Claude", id = truncate_text(&id, 12)));

        summaries.push(SessionSummary {
            pid: reg.map(|r| r.pid),
            tool: ProviderId::Claude,
            id,
            project_dir,
            started,
            last_activity,
            status,
            instance: None,
            profile_id: None,
            agents: Vec::new(),
            execution: parsed.execution,
            activity: match reg.and_then(|r| r.status.as_deref()) {
                Some("waiting_for_approval" | "permission_request") => Activity::Approval,
                Some("waiting_for_input") => Activity::Input,
                _ if idle && parsed.activity.live_only() => Activity::default(),
                _ => parsed.activity,
            },
            account_label: None,
            title,
            model: parsed.model,
            log_path: Some(path),
            file_size,
            tokens: parsed.tokens,
            partial_only: false,
            note: None,
        });
    }

    summaries
}

fn read_live_registry(
    claude_dir: &Path,
    pid_map: &HashMap<u32, Option<u64>>,
) -> HashMap<String, ClaudePidSession> {
    let sessions_dir = claude_dir.join("sessions");
    let Ok(entries) = fs::read_dir(&sessions_dir) else {
        return HashMap::new();
    };
    let mut map = HashMap::new();
    for entry in entries.flatten() {
        let path = entry.path();
        if path.extension().and_then(|e| e.to_str()) != Some("json") {
            continue;
        }
        let Ok(mut file) = open_shared_readonly(&path) else {
            continue;
        };
        let mut bytes = Vec::new();
        if file.read_to_end(&mut bytes).is_err() {
            continue;
        }
        if let Some(reg) = parse_session_registry_bytes(&bytes) {
            if is_pid_session_alive(&reg, pid_map) {
                map.insert(reg.session_id.clone(), reg);
            }
        }
    }
    map
}

fn collect_project_jsonl_files(claude_dir: &Path) -> Vec<PathBuf> {
    let projects_dir = claude_dir.join("projects");
    let Ok(project_dirs) = fs::read_dir(&projects_dir) else {
        return Vec::new();
    };
    let mut files = Vec::new();
    for proj in project_dirs.flatten() {
        let proj_path = proj.path();
        if !proj_path.is_dir() {
            continue;
        }
        let Ok(entries) = fs::read_dir(&proj_path) else {
            continue;
        };
        for entry in entries.flatten() {
            let path = entry.path();
            if path.is_file() && path.extension().and_then(|e| e.to_str()) == Some("jsonl") {
                files.push(path);
            }
        }
    }
    files
}

fn should_parse_claude_line(line: &[u8]) -> bool {
    const ALLOWED_TYPES: [&[u8]; 6] = [
        b"\"type\":\"user\"",
        b"\"type\":\"assistant\"",
        b"\"type\":\"system\"",
        b"\"type\":\"summary\"",
        b"\"type\":\"cost-state\"",
        b"\"type\":\"last-prompt\"",
    ];
    const ALLOWED_TYPES_SPACED: [&[u8]; 6] = [
        b"\"type\": \"user\"",
        b"\"type\": \"assistant\"",
        b"\"type\": \"system\"",
        b"\"type\": \"summary\"",
        b"\"type\": \"cost-state\"",
        b"\"type\": \"last-prompt\"",
    ];
    ALLOWED_TYPES
        .iter()
        .chain(ALLOWED_TYPES_SPACED.iter())
        .any(|pat| contains_bytes(line, pat))
}

fn contains_bytes(haystack: &[u8], needle: &[u8]) -> bool {
    haystack.windows(needle.len()).any(|w| w == needle)
}

fn trim_line(line: &[u8]) -> &[u8] {
    let mut s = line;
    while let Some(&b) = s.first() {
        if b.is_ascii_whitespace() {
            s = &s[1..];
        } else {
            break;
        }
    }
    while let Some(&b) = s.last() {
        if b.is_ascii_whitespace() {
            s = &s[..s.len() - 1];
        } else {
            break;
        }
    }
    s
}

fn extract_tool_result_text(v: &Value) -> String {
    if let Some(s) = v.as_str() {
        return s.to_owned();
    }
    if let Some(arr) = v.as_array() {
        return arr
            .iter()
            .filter_map(|item| json_str(&item["text"]).or_else(|| json_str(item)))
            .collect::<Vec<_>>()
            .join("\n");
    }
    String::new()
}

fn parse_claude_usage(v: &Value) -> Option<TokenUsage> {
    let obj = v.as_object()?;
    let input_tokens = obj.get("input_tokens").and_then(Value::as_u64).unwrap_or(0);
    let output_tokens = obj.get("output_tokens").and_then(Value::as_u64).unwrap_or(0);
    let cache_read_tokens = obj
        .get("cache_read_input_tokens")
        .and_then(Value::as_u64)
        .unwrap_or(0);
    let cache_write_tokens = obj
        .get("cache_creation_input_tokens")
        .and_then(Value::as_u64)
        .unwrap_or(0);
    let total_tokens = input_tokens.saturating_add(output_tokens);
    Some(TokenUsage {
        input_tokens,
        output_tokens,
        cache_read_tokens,
        cache_write_tokens,
        total_tokens,
    })
}

fn parse_cost_state_usage(v: &Value) -> Option<TokenUsage> {
    let obj = v.as_object()?;
    let mut total = TokenUsage::default();
    for model_val in obj.values() {
        let inp = model_val["inputTokens"].as_u64().unwrap_or(0);
        let out = model_val["outputTokens"].as_u64().unwrap_or(0);
        total.add_assign(TokenUsage {
            input_tokens: inp,
            output_tokens: out,
            cache_read_tokens: 0,
            cache_write_tokens: 0,
            total_tokens: inp.saturating_add(out),
        });
    }
    (total.effective_total() > 0).then_some(total)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{fsutil::TestDir, sessions::SessionStatus};

    #[test]
    fn parses_claude_fixture_skips_noise_and_tolerates_corrupt_lines() {
        let fixture_dir = Path::new("tests/fixtures/sessions/claude");
        let log_path = fixture_dir
            .join("projects/C--Projects-demo-app/11111111-1111-4111-8111-111111111111.jsonl");
        let mut bytes = std::fs::read(&log_path).unwrap();
        bytes.extend_from_slice(
            b"\n{broken json line\n{\"type\":\"api-request-blob\",\"payload\":\"HUGE_NOISE_SHOULD_SKIP\"}\n{\"type\":\"assistant\",",
        );

        let parsed = parse_bytes(&bytes);
        assert_eq!(
            parsed.id.as_deref(),
            Some("11111111-1111-4111-8111-111111111111")
        );
        assert_eq!(parsed.project_dir.as_deref(), Some("C:\\Projects\\demo-app"));
        assert_eq!(parsed.model.as_deref(), Some("claude-sonnet-5-5"));
        assert_eq!(parsed.tokens.input_tokens, 1770);
        assert_eq!(parsed.tokens.output_tokens, 137);
        assert_eq!(parsed.tokens.effective_total(), 1907);

        assert!(parsed.events.iter().any(|e| e.kind == EventKind::User));
        assert!(parsed.events.iter().any(|e| e.kind == EventKind::Thinking));
        assert!(parsed.events.iter().any(|e| e.kind == EventKind::ToolCall && e.tool_name.as_deref() == Some("Read")));
        assert!(parsed.events.iter().any(|e| e.kind == EventKind::ToolResult));
        assert!(parsed.events.iter().any(|e| e.kind == EventKind::Assistant));
        assert!(parsed.events.iter().any(|e| e.kind == EventKind::System));
        assert!(!parsed.events.iter().any(|e| e.text.contains("HUGE_NOISE")));

        // Verify PID session registry + scan_sessions
        let reg_bytes = std::fs::read(fixture_dir.join("sessions/12345.json")).unwrap();
        let reg = parse_session_registry_bytes(&reg_bytes).unwrap();
        assert_eq!(reg.pid, 12345);
        assert_eq!(reg.proc_start_ft, Some(134000000000000000));

        let mut pid_map = HashMap::new();
        pid_map.insert(12345, Some(134000000000000000));
        assert!(is_pid_session_alive(&reg, &pid_map));

        let tmp = TestDir::new();
        std::fs::create_dir_all(tmp.0.join("sessions")).unwrap();
        std::fs::create_dir_all(tmp.0.join("projects/C--Projects-demo-app")).unwrap();
        std::fs::copy(
            fixture_dir.join("sessions/12345.json"),
            tmp.0.join("sessions/12345.json"),
        )
        .unwrap();
        std::fs::copy(
            &log_path,
            tmp.0.join("projects/C--Projects-demo-app/11111111-1111-4111-8111-111111111111.jsonl"),
        )
        .unwrap();

        let now = DateTime::from_timestamp(1_900_000_000, 0).unwrap();
        let scanned = scan_sessions(&mut Default::default(), &tmp.0, &pid_map, true, now);
        assert_eq!(scanned.len(), 1);
        assert_eq!(scanned[0].status, SessionStatus::Finished);
        let recent = file_mtime_utc(scanned[0].log_path.as_ref().unwrap()).unwrap();
        assert_eq!(scan_sessions(&mut Default::default(), &tmp.0, &pid_map, true, recent)[0].status, SessionStatus::Idle);
        assert_eq!(scanned[0].title, "demo-app-inspection");
        assert_eq!(scanned[0].project_dir.as_deref(), Some("C:\\Projects\\demo-app"));
    }
}
