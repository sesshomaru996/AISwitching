use crate::i18n::t;
use super::{
    EventKind, ParsedSession, SessionEvent, SessionSummary, TokenUsage, resolve_state,
    file_mtime_utc, lock_liveness, json_str, open_shared_readonly, parse_rfc3339,
    Activity, truncate_text, update_time_bounds,
};
use crate::providers::ProviderId;
use chrono::{DateTime, Utc};
use serde_json::Value;
use std::{
    collections::HashMap,
    fs,
    io::Read,
    path::{Path, PathBuf},
};

#[derive(Clone, Debug)]
pub struct CodexIndexEntry {
    pub thread_name: Option<String>,
    pub updated_at: Option<DateTime<Utc>>,
}

pub fn parse_index_bytes(bytes: &[u8]) -> HashMap<String, CodexIndexEntry> {
    let mut map = HashMap::new();
    for line in bytes.split(|&b| b == b'\n') {
        let trimmed = trim_line(line);
        if trimmed.is_empty() {
            continue;
        }
        let Ok(v) = serde_json::from_slice::<Value>(trimmed) else {
            continue;
        };
        let Some(id) = json_str(&v["id"]) else {
            continue;
        };
        let thread_name = json_str(&v["thread_name"]);
        let updated_at = v["updated_at"].as_str().and_then(parse_rfc3339);
        map.insert(
            id,
            CodexIndexEntry {
                thread_name,
                updated_at,
            },
        );
    }
    map
}

pub fn parse_bytes(bytes: &[u8]) -> ParsedSession {
    let mut parsed = ParsedSession::default();
    let mut pending = std::collections::HashSet::new();
    let mut cumulative_tokens: Option<TokenUsage> = None;
    let mut summed_tokens = TokenUsage::default();

    for raw_line in bytes.split(|&b| b == b'\n') {
        let line = trim_line(raw_line);
        if line.is_empty() || is_codex_noise_line(line) {
            continue;
        }
        let Ok(v) = serde_json::from_slice::<Value>(line) else {
            continue;
        };

        let ts = v["timestamp"].as_str().and_then(parse_rfc3339);
        update_time_bounds(&mut parsed.started, &mut parsed.last_activity, ts);

        let Some(kind) = v["type"].as_str() else {
            continue;
        };
        let payload = &v["payload"];

        parsed.activity = match (kind, payload["type"].as_str().unwrap_or("")) {
            ("event_msg", "task_complete") if !payload["error"].is_null() => Activity::Error,
            ("event_msg", "error") => Activity::Error,
            ("event_msg", "task_complete") => Activity::Completed,
            ("event_msg", "exec_approval_request" | "apply_patch_approval_request") => Activity::Approval,
            ("event_msg", "request_user_input") => Activity::Input,
            ("response_item", "function_call" | "custom_tool_call") if payload["name"] == "request_user_input" => Activity::Input,
            ("response_item", "function_call" | "custom_tool_call") => Activity::Tool,
            ("event_msg", "task_started" | "user_message" | "turn_aborted" | "shutdown" | "shutdown_complete") |
            ("response_item", "function_call_output" | "custom_tool_call_output") => Activity::default(),
            ("response_item", "message") if payload["role"] == "user" => Activity::default(),
            _ => parsed.activity,
        };
        // Token accounting and other metadata must not reopen a completed turn.
        match (kind, payload["type"].as_str().unwrap_or("")) {
            ("event_msg", "task_complete" | "turn_aborted" | "shutdown" | "shutdown_complete") => {
                pending.clear();
                parsed.set_turn(false);
            }
            ("event_msg", "exec_approval_request" | "apply_patch_approval_request" | "request_user_input") => parsed.set_turn(true),
            ("event_msg", "task_started" | "user_message") => {
                pending.clear();
                parsed.set_turn(true);
            }
            ("response_item", "function_call" | "custom_tool_call") => {
                pending.insert(payload["call_id"].as_str().unwrap_or("").to_owned());
                parsed.set_turn(true);
            }
            ("response_item", "function_call_output" | "custom_tool_call_output") => {
                pending.remove(payload["call_id"].as_str().unwrap_or(""));
                parsed.set_turn(true);
            }
            ("event_msg", "agent_message") | ("response_item", "message")
                if kind == "event_msg" || payload["role"] == "assistant" =>
            {
                parsed.set_turn(!pending.is_empty() || payload["phase"] == "commentary");
            }
            ("response_item", "message") if payload["role"] == "user" => {
                parsed.set_turn(true);
            }
            ("response_item", "reasoning" | "web_search_call") => parsed.set_turn(true),
            _ => {}
        }

        match kind {
            "session_meta" => {
                let spawn = &payload["source"]["subagent"]["thread_spawn"];
                if let Some(parent) = json_str(&spawn["parent_thread_id"]) {
                    let name = json_str(&spawn["agent_nickname"]).or_else(|| json_str(&spawn["agent_role"])).unwrap_or_default();
                    parsed.parent_thread = Some((parent, name));
                }
                if parsed.id.is_none() {
                    parsed.id = json_str(&payload["id"]).or_else(|| json_str(&payload["session_id"]));
                }
                if parsed.project_dir.is_none() {
                    parsed.project_dir = json_str(&payload["cwd"]);
                }
                let meta_ts = payload["timestamp"].as_str().and_then(parse_rfc3339);
                update_time_bounds(&mut parsed.started, &mut parsed.last_activity, meta_ts);
            }
            "turn_context" => {
                if let Some(cwd) = json_str(&payload["cwd"]) {
                    parsed.project_dir = Some(cwd);
                }
                if let Some(model) = json_str(&payload["model"]) {
                    parsed.model = Some(model);
                }
            }
            "response_item" => {
                let ptype = payload["type"].as_str().unwrap_or("");
                match ptype {
                    "message" => {
                        let role = payload["role"].as_str().unwrap_or("");
                        let text = extract_message_content(&payload["content"]);
                        if text.is_empty() {
                            continue;
                        }
                        let event_kind = match role {
                            "user" => {
                                if parsed.title.is_none() {
                                    parsed.title = super::presentation::title(&text);
                                }
                                EventKind::User
                            }
                            "assistant" => EventKind::Assistant,
                            "developer" | "system" => EventKind::System,
                            _ => EventKind::System,
                        };
                        parsed.events.push(SessionEvent {
                            time: ts,
                            kind: event_kind,
                            text,
                            tool_name: None,
                            meta: Default::default(),
                        });
                    }
                    "reasoning" => {
                        let summary_text = extract_reasoning_summary(&payload["summary"]);
                        let text = if !summary_text.is_empty() {
                            summary_text
                        } else if payload["encrypted_content"].as_str().is_some() {
                            t("sessions.encrypted").to_owned()
                        } else {
                            continue;
                        };
                        parsed.events.push(SessionEvent {
                            time: ts,
                            kind: EventKind::Thinking,
                            text,
                            tool_name: None,
                            meta: Default::default(),
                        });
                    }
                    "function_call" => {
                        let name = json_str(&payload["name"]).unwrap_or_else(|| t("sessions.function").into());
                        let text = value_to_text(&payload["arguments"]);
                        parsed.events.push(SessionEvent {
                            time: ts,
                            kind: EventKind::ToolCall,
                            text,
                            tool_name: Some(name),
                            meta: super::ToolMeta {
                                call_id: json_str(&payload["call_id"]),
                                parent_id: json_str(&payload["parent_call_id"]),
                                is_error: payload["status"] == "failed",
                                ..Default::default()
                            },
                        });
                    }
                    "custom_tool_call" => {
                        let name = json_str(&payload["name"]).unwrap_or_else(|| t("sessions.tool").into());
                        let text = value_to_text(&payload["input"]);
                        parsed.events.push(SessionEvent {
                            time: ts,
                            kind: EventKind::ToolCall,
                            text,
                            tool_name: Some(name),
                            meta: super::ToolMeta {
                                call_id: json_str(&payload["call_id"]),
                                parent_id: json_str(&payload["parent_call_id"]),
                                is_error: payload["status"] == "failed",
                                ..Default::default()
                            },
                        });
                    }
                    "function_call_output" | "custom_tool_call_output" => {
                        let text = value_to_text(&payload["output"]);
                        parsed.events.push(SessionEvent {
                            time: ts,
                            kind: EventKind::ToolResult,
                            tool_name: None,
                            meta: super::ToolMeta {
                                call_id: json_str(&payload["call_id"]),
                                is_error: output_failed(payload, &text),
                                ..Default::default()
                            },
                            text,
                        });
                    }
                    "web_search_call" => {
                        let text = value_to_text(&payload["action"]);
                        parsed.events.push(SessionEvent {
                            time: ts,
                            kind: EventKind::ToolCall,
                            text,
                            tool_name: Some("web_search".into()),
                            meta: super::ToolMeta {
                                call_id: json_str(&payload["call_id"]),
                                completed: payload["status"] == "completed",
                                is_error: payload["status"] == "failed",
                                ..Default::default()
                            },
                        });
                    }
                    _ => {}
                }
            }
            "event_msg" => {
                let ptype = payload["type"].as_str().unwrap_or("");
                match ptype {
                    "token_count" => {
                        if let Some(usage) = parse_codex_usage(&payload["info"]["total_token_usage"])
                        {
                            cumulative_tokens = Some(usage);
                        }
                    }
                    "task_complete" => {
                        if let Some(err) = json_str(&payload["error"]) {
                            parsed.events.push(SessionEvent {
                                time: ts,
                                kind: EventKind::System,
                                text: tr!("sessions.error", message = err),
                                tool_name: None,
                                meta: super::ToolMeta {
                                    is_error: true,
                                    ..Default::default()
                                },
                            });
                        } else {
                            parsed.events.push(SessionEvent {
                                time: ts,
                                kind: EventKind::System,
                                text: t("sessions.complete").to_owned(),
                                tool_name: None,
                                meta: Default::default(),
                            });
                        }
                    }
                    "error" => {
                        parsed.events.push(SessionEvent {
                            time: ts, kind: EventKind::System,
                            text: tr!("sessions.error", message = json_str(&payload["message"]).unwrap_or_else(|| t("sessions.unknown_error").into())),
                            tool_name: None,
                            meta: super::ToolMeta {
                                is_error: true,
                                ..Default::default()
                            },
                        });
                    }
                    "turn_aborted" => {
                        let reason = json_str(&payload["reason"]).unwrap_or_else(|| t("sessions.cancelled").into());
                        parsed.events.push(SessionEvent {
                            time: ts,
                            kind: EventKind::System,
                            text: tr!("sessions.aborted", reason = reason),
                            tool_name: None,
                            meta: Default::default(),
                        });
                    }
                    _ => {}
                }
            }
            "token_usage_record" => {
                if let Some(model) = json_str(&payload["model"]) {
                    parsed.model = Some(model);
                }
                if let Some(thread_usage) = parse_codex_usage(&payload["thread_token_usage"]) {
                    cumulative_tokens = Some(thread_usage);
                } else if let Some(u) = parse_codex_usage(&payload["usage"]) {
                    summed_tokens.add_assign(u);
                }
            }
            _ => {}
        }
    }

    if parsed.turn_active && !pending.is_empty() {
        for event in parsed.events.iter_mut().rev() {
            if event.kind == EventKind::ToolCall && pending.remove(event.meta.call_id.as_deref().unwrap_or("")) {
                event.meta.pending = true;
            }
            if pending.is_empty() { break; }
        }
    }
    parsed.tokens = cumulative_tokens.unwrap_or(summed_tokens);
    parsed
}

pub fn scan_sessions(
    cache: &mut super::SummaryCache,
    codex_home: &Path,
    inputs: &super::ScanInputs<'_>,
    now: DateTime<Utc>,
) -> Vec<SessionSummary> {
    if !codex_home.is_dir() {
        return Vec::new();
    }

    let locks = codex_home.join("thread-writer-locks");
    let tracks_writers = !inputs.wsl && locks.is_dir();
    let index = read_index(codex_home);
    let mut rollout_files = Vec::new();
    let sessions_root = codex_home.join("sessions");
    if sessions_root.is_dir() {
        collect_rollout_files(&sessions_root, 5, &mut rollout_files);
        collect_rollout_files(&codex_home.join("archived_sessions"), 5, &mut rollout_files);
    } else {
        collect_rollout_files(codex_home, 2, &mut rollout_files);
    }

    let mut summaries = Vec::with_capacity(rollout_files.len());
    for path in rollout_files {
        let Ok((parsed, file_size)) = cache.read(&path, now, parse_bytes) else { continue; };

        let id = parsed
            .id
            .clone()
            .or_else(|| extract_id_from_rollout_filename(&path))
            .unwrap_or_else(|| path.file_stem().unwrap_or_default().to_string_lossy().into_owned());

        let idx_entry = index.get(&id);
        let mtime = file_mtime_utc(&path);
        let last_activity = [
            parsed.last_activity,
            mtime,
            idx_entry.and_then(|e| e.updated_at),
        ]
        .into_iter()
        .flatten()
        .max();

        let lock_path = locks.join(format!("{id}.lock"));
        let liveness = inputs.liveness(ProviderId::Codex, &id, || {
            lock_liveness(&lock_path, tracks_writers && super::quiet_log(mtime, now))
        });
        let (status, activity) = resolve_state(parsed.turn_active, parsed.activity, liveness, mtime, now);

        let title = idx_entry
            .and_then(|e| e.thread_name.clone())
            .or(parsed.title)
            .unwrap_or_else(|| tr!("sessions.fallback", tool = "Codex", id = truncate_text(&id, 12)));

        summaries.push(SessionSummary {
            origin: None, snapshot: None,
            pid: None,
            tool: ProviderId::Codex,
            id,
            project_dir: parsed.project_dir,
            started: parsed.started.or(last_activity),
            last_activity,
            status, liveness, tool_present: false, log_mtime: mtime,
            instance: None,
            profile_id: None,
            agents: Vec::new(),
            execution: parsed.execution,
            activity,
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

fn read_index(codex_home: &Path) -> HashMap<String, CodexIndexEntry> {
    let path = codex_home.join("session_index.jsonl");
    let Ok(mut file) = open_shared_readonly(&path) else {
        return HashMap::new();
    };
    let mut bytes = Vec::new();
    if file.read_to_end(&mut bytes).is_err() {
        return HashMap::new();
    }
    parse_index_bytes(&bytes)
}

pub(crate) fn collect_rollout_files(dir: &Path, depth: usize, out: &mut Vec<PathBuf>) {
    if depth == 0 {
        return;
    }
    let Ok(entries) = fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        let Ok(ft) = entry.file_type() else {
            continue;
        };
        if ft.is_dir() {
            collect_rollout_files(&path, depth - 1, out);
        } else if ft.is_file() {
            if let Some(name) = path.file_name().and_then(|n| n.to_str()) {
                if name.starts_with("rollout-") && name.ends_with(".jsonl") {
                    out.push(path);
                }
            }
        }
    }
}

fn extract_id_from_rollout_filename(path: &Path) -> Option<String> {
    let stem = path.file_stem()?.to_str()?;
    // rollout-YYYY-MM-DDTHH-MM-SS-<uuid>
    if stem.len() > 36 {
        let tail = &stem[stem.len() - 36..];
        if tail.chars().filter(|&c| c == '-').count() == 4 {
            return Some(tail.to_owned());
        }
    }
    None
}

fn is_codex_noise_line(line: &[u8]) -> bool {
    contains_bytes(line, b"\"type\":\"world_state\"")
        || contains_bytes(line, b"\"type\": \"world_state\"")
        || contains_bytes(line, b"\"type\":\"additional_tools\"")
        || contains_bytes(line, b"\"type\": \"additional_tools\"")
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

fn extract_message_content(content: &Value) -> String {
    if let Some(s) = content.as_str() {
        return s.trim().to_owned();
    }
    let Some(arr) = content.as_array() else {
        return String::new();
    };
    let mut parts = Vec::new();
    for item in arr {
        if let Some(text) = json_str(&item["text"]) {
            parts.push(text);
        }
    }
    parts.join("\n")
}

fn extract_reasoning_summary(summary: &Value) -> String {
    let Some(arr) = summary.as_array() else {
        return String::new();
    };
    let mut parts = Vec::new();
    for item in arr {
        if let Some(text) = json_str(&item["text"]) {
            parts.push(text);
        }
    }
    parts.join("\n")
}

fn output_failed(payload: &Value, text: &str) -> bool {
    let output = &payload["output"];
    if payload["is_error"] == true || payload["status"] == "failed" || output["is_error"] == true
        || text.starts_with("apply_patch verification failed:")
        || [payload, output, &output["metadata"]].iter().any(|v| v["exit_code"].as_i64().is_some_and(|c| c != 0))
    {
        return true;
    }
    // Only inspect the execution envelope, never arbitrary command stdout.
    for line in text.lines().take(5) {
        if let Some(code) = line.strip_prefix("Process exited with code ").or_else(|| line.strip_prefix("Exit code: ")) {
            return code.trim().parse::<i32>().is_ok_and(|n| n != 0);
        }
        if !line.starts_with("Chunk ID:") && !line.starts_with("Wall time:") {
            break;
        }
    }
    false
}

fn value_to_text(v: &Value) -> String {
    match v {
        Value::Null => String::new(),
        Value::String(s) => s.clone(),
        Value::Array(arr) => arr
            .iter()
            .filter_map(|item| {
                json_str(&item["text"]).or_else(|| json_str(item))
            })
            .collect::<Vec<_>>()
            .join("\n"),
        other => serde_json::to_string_pretty(other).unwrap_or_else(|_| other.to_string()),
    }
}

fn parse_codex_usage(v: &Value) -> Option<TokenUsage> {
    let obj = v.as_object()?;
    let input_tokens = obj.get("input_tokens").and_then(Value::as_u64).unwrap_or(0);
    let output_tokens = obj.get("output_tokens").and_then(Value::as_u64).unwrap_or(0);
    let cache_read_tokens = obj
        .get("cached_input_tokens")
        .and_then(Value::as_u64)
        .unwrap_or(0);
    let cache_write_tokens = obj
        .get("cache_write_input_tokens")
        .and_then(Value::as_u64)
        .unwrap_or(0);
    let total_tokens = obj
        .get("total_tokens")
        .and_then(Value::as_u64)
        .unwrap_or_else(|| input_tokens.saturating_add(output_tokens));
    Some(TokenUsage {
        input_tokens,
        output_tokens,
        cache_read_tokens,
        cache_write_tokens,
        total_tokens,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{fsutil::TestDir, sessions::SessionStatus};

    #[test]
    fn codex_final_message_respects_pending_tools_and_abort() {
        let mut log = String::from(r#"{"type":"event_msg","payload":{"type":"agent_message"}}"#);
        assert!(!parse_bytes(log.as_bytes()).turn_active);
        log.push_str(r#"
{"type":"response_item","payload":{"type":"function_call","call_id":"b"}}
{"type":"event_msg","payload":{"type":"agent_message"}}"#);
        assert!(parse_bytes(log.as_bytes()).turn_active);
        log.push_str(r#"
{"type":"event_msg","payload":{"type":"turn_aborted"}}"#);
        assert!(!parse_bytes(log.as_bytes()).turn_active);
    }

    #[test]
    fn rollout_status_follows_turn_and_writer_lock() {
        let tmp = TestDir::new();
        let path = tmp.0.join("rollout-demo.jsonl");
        let mut log = include_str!("../../tests/fixtures/sessions/codex/turn.jsonl").to_owned();
        std::fs::write(&path, &log).unwrap();
        let now = file_mtime_utc(&path).unwrap();
        let status = |time| scan_sessions(&mut Default::default(), &tmp.0, &Default::default(), time)[0].status;
        assert_eq!(status(now), SessionStatus::Running);

        let locks = tmp.0.join("thread-writer-locks");
        std::fs::create_dir(&locks).unwrap();
        let lock = std::fs::File::create(locks.join("demo.lock")).unwrap();
        assert_eq!(lock_liveness(&locks.join("demo.lock"), false), super::super::Liveness::Alive);
        assert_eq!(status(now + chrono::Duration::minutes(31)), SessionStatus::Running);

        log.push_str(include_str!("../../tests/fixtures/sessions/codex/complete.jsonl"));
        std::fs::write(&path, log).unwrap();
        let now = file_mtime_utc(&path).unwrap();
        assert_eq!(status(now), SessionStatus::Idle);
        drop(lock);
        assert_eq!(status(now), SessionStatus::Finished);
    }

    #[test]
    fn parses_codex_fixture_and_tolerates_corrupt_lines() {
        let fixture_dir = Path::new("tests/fixtures/sessions/codex");
        let rollout_path = fixture_dir
            .join("rollout-2026-12-14T10-00-00-00000000-0000-7000-8000-000000000001.jsonl");
        let mut bytes = std::fs::read(&rollout_path).unwrap();
        // Append corrupt JSON, incomplete trailing JSON, and noise lines
        bytes.extend_from_slice(
            b"\n{bad json line\n{\"timestamp\":\"2026-12-14T10:00:03Z\",\"type\":\"world_state\",\"payload\":{\"huge\":true}}\n{\"truncated\":",
        );

        let parsed = parse_bytes(&bytes);
        assert_eq!(
            parsed.id.as_deref(),
            Some("00000000-0000-7000-8000-000000000001")
        );
        assert_eq!(parsed.project_dir.as_deref(), Some("C:\\Projects\\demo-app"));
        assert_eq!(parsed.model.as_deref(), Some("gpt-6.2-sol"));
        assert_eq!(parsed.tokens.effective_total(), 1350);
        assert_eq!(parsed.tokens.input_tokens, 1200);
        assert_eq!(parsed.tokens.output_tokens, 150);

        assert!(parsed.events.iter().any(|e| e.kind == EventKind::User));
        assert!(parsed.events.iter().any(|e| e.kind == EventKind::Thinking));
        assert!(parsed.events.iter().any(|e| e.kind == EventKind::ToolCall && e.tool_name.as_deref() == Some("read_file")));
        assert!(parsed.events.iter().any(|e| e.kind == EventKind::ToolResult));
        assert!(parsed.events.iter().any(|e| e.kind == EventKind::Assistant));
        assert!(parsed.events.iter().any(|e| e.kind == EventKind::System));

        // Verify scan_sessions reads session_index.jsonl title cleanly
        let tmp = TestDir::new();
        std::fs::copy(
            fixture_dir.join("session_index.jsonl"),
            tmp.0.join("session_index.jsonl"),
        )
        .unwrap();
        let day_dir = tmp.0.join("sessions").join("2026").join("12").join("14");
        std::fs::create_dir_all(&day_dir).unwrap();
        std::fs::copy(
            &rollout_path,
            day_dir.join("rollout-2026-12-14T10-00-00-00000000-0000-7000-8000-000000000001.jsonl"),
        )
        .unwrap();

        let now = DateTime::from_timestamp(1_900_000_000, 0).unwrap();
        let scanned = scan_sessions(&mut Default::default(), &tmp.0, &Default::default(), now);
        assert_eq!(scanned.len(), 1);
        assert_eq!(scanned[0].title, "Inspect workspace crates");
        assert_eq!(scanned[0].status, SessionStatus::Finished);
    }
}
