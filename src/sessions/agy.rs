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
    collections::{HashMap, HashSet},
    fs,
    io::Read,
    path::{Path, PathBuf},
};


#[derive(Clone, Debug)]
pub struct AgyHistoryEntry {
    pub display: Option<String>,
    pub timestamp: Option<DateTime<Utc>>,
    pub workspace: Option<String>,
}

pub fn decode_workspace_uri(uri: &str) -> Option<String> {
    let trimmed = uri.trim();
    let rest = trimmed.strip_prefix("file:///")?;
    let decoded = percent_decode(rest);
    let normalized = decoded.replace('/', "\\");
    let mut chars = normalized.chars();
    if let (Some(drive), Some(':')) = (chars.next(), chars.next()) {
        if drive.is_ascii_alphabetic() {
            return Some(format!("{}:{}", drive.to_ascii_uppercase(), &normalized[2..]));
        }
    }
    Some(normalized)
}

fn percent_decode(input: &str) -> String {
    let bytes = input.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' && i + 2 < bytes.len() {
            if let (Some(h), Some(l)) = (hex_val(bytes[i + 1]), hex_val(bytes[i + 2])) {
                out.push((h << 4) | l);
                i += 3;
                continue;
            }
        }
        out.push(bytes[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

fn hex_val(b: u8) -> Option<u8> {
    match b {
        b'0'..=b'9' => Some(b - b'0'),
        b'a'..=b'f' => Some(b - b'a' + 10),
        b'A'..=b'F' => Some(b - b'A' + 10),
        _ => None,
    }
}

pub fn parse_history_bytes(bytes: &[u8]) -> HashMap<String, AgyHistoryEntry> {
    let mut map = HashMap::new();
    for raw_line in bytes.split(|&b| b == b'\n') {
        let line = trim_line(raw_line);
        if line.is_empty() {
            continue;
        }
        let Ok(v) = serde_json::from_slice::<Value>(line) else {
            continue;
        };
        let Some(id) = json_str(&v["conversationId"]) else {
            continue;
        };
        let display = json_str(&v["display"]);
        let timestamp = v["timestamp"].as_i64().and_then(DateTime::from_timestamp_millis);
        let workspace = json_str(&v["workspace"]).and_then(|w| {
            if w.starts_with("file:///") {
                decode_workspace_uri(&w)
            } else {
                Some(w)
            }
        });
        map.insert(
            id,
            AgyHistoryEntry {
                display,
                timestamp,
                workspace,
            },
        );
    }
    map
}

pub fn parse_transcript_bytes(bytes: &[u8]) -> ParsedSession {
    let mut parsed = ParsedSession::default();

    for raw_line in bytes.split(|&b| b == b'\n') {
        let line = trim_line(raw_line);
        if line.is_empty() {
            continue;
        }
        let Ok(v) = serde_json::from_slice::<Value>(line) else {
            continue;
        };

        let ts = v["created_at"].as_str().and_then(parse_rfc3339);
        update_time_bounds(&mut parsed.started, &mut parsed.last_activity, ts);

        if let Some(model) = json_str(&v["model"]) {
            parsed.model = Some(model);
        }

        let inp = v["input_tokens"].as_u64().unwrap_or(0);
        let cache = v["cache_read_tokens"].as_u64().unwrap_or(0);
        let out = v["output_tokens"].as_u64().unwrap_or(0);
        if inp > 0 || out > 0 || cache > 0 {
            parsed.tokens.add_assign(TokenUsage {
                input_tokens: inp,
                output_tokens: out,
                cache_read_tokens: cache,
                cache_write_tokens: 0,
                total_tokens: inp.saturating_add(out),
            });
        }

        let step_type = v["type"].as_str().unwrap_or("");
        let source = v["source"].as_str().unwrap_or("");

        parsed.activity = match (step_type, v["status"].as_str().unwrap_or("")) {
            (_, "ERROR" | "INVALID") | ("ERROR_MESSAGE", _) => Activity::Error,
            (_, "WAITING_FOR_APPROVAL") => Activity::Approval,
            (_, "WAITING_FOR_INPUT") => Activity::Input,
            ("PLANNER_RESPONSE", "DONE") if v["tool_calls"].as_array().is_some_and(|a| !a.is_empty()) => Activity::Tool,
            ("PLANNER_RESPONSE", "DONE") => Activity::Completed,
            (_, "RUNNING") | ("USER_INPUT" | "GENERIC", _) => Activity::default(),
            _ => parsed.activity,
        };
        match (step_type, v["status"].as_str().unwrap_or("")) {
            (_, "ERROR" | "INVALID") | ("ERROR_MESSAGE", _) => parsed.set_turn(false),
            ("PLANNER_RESPONSE", "DONE") => {
                parsed.set_turn(v["tool_calls"].as_array().is_some_and(|calls| !calls.is_empty()));
            }
            (_, "RUNNING" | "WAITING_FOR_INPUT" | "WAITING_FOR_APPROVAL") | ("USER_INPUT" | "GENERIC", _) => parsed.set_turn(true),
            _ => {}
        }

        match step_type {
            "USER_INPUT" => {
                if let Some(content) = json_str(&v["content"]) {
                    if parsed.title.is_none() {
                        parsed.title = super::presentation::title(&content);
                    }
                    parsed.events.push(SessionEvent {
                        time: ts,
                        kind: EventKind::User,
                        text: content,
                        tool_name: None,
                        meta: Default::default(),
                    });
                }
            }
            "PLANNER_RESPONSE" => {
                if let Some(thinking) = json_str(&v["thinking"]) {
                    parsed.events.push(SessionEvent {
                        time: ts,
                        kind: EventKind::Thinking,
                        text: thinking,
                        tool_name: None,
                        meta: Default::default(),
                    });
                }
                if let Some(calls) = v["tool_calls"].as_array() {
                    for call in calls {
                        let name = json_str(&call["name"]).unwrap_or_else(|| t("sessions.tool").into());
                        let args_text = if call["args"].is_null() {
                            String::new()
                        } else {
                            serde_json::to_string_pretty(&call["args"])
                                .unwrap_or_else(|_| call["args"].to_string())
                        };
                        parsed.events.push(SessionEvent {
                            time: ts,
                            kind: EventKind::ToolCall,
                            text: args_text,
                            tool_name: Some(name),
                            meta: super::ToolMeta {
                                call_id: json_str(&call["tool_call_id"]).or_else(|| json_str(&call["call_id"])).or_else(|| json_str(&call["id"])),
                                parent_id: json_str(&call["parent_call_id"]),
                                pending: call["status"] == "RUNNING",
                                ..Default::default()
                            },
                        });
                    }
                }
                if let Some(content) = json_str(&v["content"]) {
                    parsed.events.push(SessionEvent {
                        time: ts,
                        kind: EventKind::Assistant,
                        text: content,
                        tool_name: None,
                        meta: Default::default(),
                    });
                }
            }
            "GENERIC" => {
                let mut text = json_str(&v["content"]).unwrap_or_default();
                if let Some(code) = v["exit_code"].as_i64().filter(|&c| c != 0) {
                    text.push_str(&format!("\n[exit_code={code}]"));
                }
                if v["truncated_fields"]
                    .as_array()
                    .is_some_and(|arr| !arr.is_empty())
                {
                    text.push_str(t("sessions.shortened"));
                }
                if !text.is_empty() || matches!(v["status"].as_str(), Some("DONE" | "ERROR" | "INVALID")) {
                    parsed.events.push(SessionEvent {
                        time: ts,
                        kind: match v["status"].as_str() {
                            Some("RUNNING" | "WAITING_FOR_APPROVAL" | "WAITING_FOR_INPUT") => EventKind::System,
                            _ => EventKind::ToolResult,
                        },
                        text,
                        tool_name: None,
                        meta: super::ToolMeta {
                            call_id: json_str(&v["tool_call_id"]).or_else(|| json_str(&v["call_id"])),
                            is_error: v["exit_code"].as_i64().is_some_and(|code| code != 0)
                                || matches!(v["status"].as_str(), Some("ERROR" | "INVALID")),
                            ..Default::default()
                        },
                    });
                }
            }
            "SYSTEM_MESSAGE" | "CHECKPOINT" => {
                if let Some(content) = json_str(&v["content"]) {
                    parsed.events.push(SessionEvent {
                        time: ts,
                        kind: EventKind::System,
                        text: content,
                        tool_name: None,
                        meta: Default::default(),
                    });
                }
            }
            "ERROR_MESSAGE" => {
                let msg = json_str(&v["error"])
                    .or_else(|| json_str(&v["content"]))
                    .unwrap_or_else(|| t("sessions.unknown_error").into());
                parsed.events.push(SessionEvent {
                    time: ts,
                    kind: EventKind::System,
                    text: tr!("sessions.error", message = msg),
                    tool_name: None,
                    meta: super::ToolMeta {
                        is_error: true,
                        ..Default::default()
                    },
                });
            }
            _ => {
                if source == "USER_EXPLICIT" {
                    if let Some(content) = json_str(&v["content"]) {
                        if parsed.title.is_none() {
                            parsed.title = Some(truncate_text(&content, 90));
                        }
                        parsed.events.push(SessionEvent {
                            time: ts,
                            kind: EventKind::User,
                            text: content,
                            tool_name: None,
                            meta: Default::default(),
                        });
                    }
                }
            }
        }
    }

    parsed
}

pub fn scan_sessions(
    cache: &mut super::SummaryCache,
    gemini_dir: &Path,
    inputs: &super::ScanInputs<'_>,
    now: DateTime<Utc>,
) -> Vec<SessionSummary> {
    if !gemini_dir.is_dir() {
        return Vec::new();
    }

    let mut roots: Vec<PathBuf> = Vec::new();
    for sub in ["antigravity-cli", "antigravity"] {
        let p = gemini_dir.join(sub);
        if p.is_dir() {
            roots.push(p);
        }
    }
    if roots.is_empty() {
        roots.push(gemini_dir.to_path_buf());
    }

    let mut summaries = Vec::new();
    let mut seen_ids = HashSet::new();

    for root in roots {
        let history = read_history(&root);
        let brain_dir = root.join("brain");
        if let Ok(entries) = fs::read_dir(&brain_dir) {
            for entry in entries.flatten() {
                let dir_path = entry.path();
                if !dir_path.is_dir() {
                    continue;
                }
                let Some(id) = dir_path.file_name().and_then(|n| n.to_str()).map(str::to_owned)
                else {
                    continue;
                };
                let transcript_path = dir_path
                    .join(".system_generated")
                    .join("logs")
                    .join("transcript.jsonl");
                if !transcript_path.is_file() {
                    continue;
                }
                if !seen_ids.insert(id.clone()) {
                    continue;
                }

                let Ok((parsed, file_size)) = cache.read(&transcript_path, now, parse_transcript_bytes) else { continue; };

                let hist = history.get(&id);
                let mtime = file_mtime_utc(&transcript_path);
                let last_activity = [parsed.last_activity, mtime, hist.and_then(|h| h.timestamp)]
                    .into_iter()
                    .flatten()
                    .max();
                let started = [parsed.started, hist.and_then(|h| h.timestamp), last_activity]
                    .into_iter()
                    .flatten()
                    .min();

                let lock_path = root.join("presence").join(format!("{id}.lock"));
                let liveness = inputs.liveness(ProviderId::Agy, &id, || lock_liveness(&lock_path, false));
                let (status, activity) = resolve_state(parsed.turn_active, parsed.activity, liveness, mtime, now);

                let title = hist
                    .and_then(|h| h.display.clone())
                    .or(parsed.title)
                    .unwrap_or_else(|| tr!("sessions.fallback", tool = crate::providers::ProviderId::Agy.display_name(), id = truncate_text(&id, 12)));
                let project_dir = hist.and_then(|h| h.workspace.clone());

                summaries.push(SessionSummary {
                    origin: None, snapshot: None,
                    pid: None,
                    tool: ProviderId::Agy,
                    id,
                    project_dir,
                    started,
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
                    log_path: Some(transcript_path),
                    file_size,
                    tokens: parsed.tokens,
                    partial_only: false,
                    note: None,
                });
            }
        }

        // Partial fallback sessions: conversations/*.db or history.jsonl entries without transcript.jsonl
        // (mirrors SESSION_FORMATS.md: Protobuf BLOB without .proto -> partial metadata/status only)
        let mut partial_ids: Vec<(String, Option<PathBuf>)> = Vec::new();
        let conv_dir = root.join("conversations");
        if let Ok(entries) = fs::read_dir(&conv_dir) {
            for entry in entries.flatten() {
                let path = entry.path();
                if path.is_file() && path.extension().and_then(|e| e.to_str()) == Some("db") {
                    if let Some(id) = path.file_stem().and_then(|s| s.to_str()) {
                        if !seen_ids.contains(id) {
                            partial_ids.push((id.to_owned(), Some(path)));
                        }
                    }
                }
            }
        }
        for id in history.keys() {
            if !seen_ids.contains(id) && !partial_ids.iter().any(|(pid, _)| pid == id) {
                partial_ids.push((id.clone(), None));
            }
        }

        for (id, db_path) in partial_ids {
            if !seen_ids.insert(id.clone()) {
                continue;
            }
            let hist = history.get(&id);
            let db_mtime = db_path.as_deref().and_then(file_mtime_utc);
            let file_size = db_path
                .as_deref()
                .and_then(|p| fs::metadata(p).ok())
                .map(|m| m.len())
                .unwrap_or(0);
            let last_activity = [hist.and_then(|h| h.timestamp), db_mtime]
                .into_iter()
                .flatten()
                .max();
            let lock_path = root.join("presence").join(format!("{id}.lock"));
            let liveness = inputs.liveness(ProviderId::Agy, &id, || lock_liveness(&lock_path, false));
            let (status, activity) = resolve_state(false, Activity::Unknown, liveness, db_mtime, now);
            let title = hist
                .and_then(|h| h.display.clone())
                .unwrap_or_else(|| tr!("sessions.fallback", tool = crate::providers::ProviderId::Agy.display_name(), id = truncate_text(&id, 12)));

            summaries.push(SessionSummary {
                origin: None, snapshot: None,
                pid: None,
                tool: ProviderId::Agy,
                id,
                project_dir: hist.and_then(|h| h.workspace.clone()),
                started: hist.and_then(|h| h.timestamp).or(last_activity),
                last_activity,
                status, liveness, tool_present: false, log_mtime: db_mtime,
                instance: None,
                profile_id: None,
                agents: Vec::new(),
                execution: None,
                activity,
                account_label: None,
                title,
                model: None,
                log_path: None,
                file_size,
                tokens: TokenUsage::default(),
                partial_only: true,
                note: Some(t("sessions.partial").to_owned()),
            });
        }
    }

    summaries
}

fn read_history(root: &Path) -> HashMap<String, AgyHistoryEntry> {
    let path = root.join("history.jsonl");
    let Ok(mut file) = open_shared_readonly(&path) else {
        return HashMap::new();
    };
    let mut bytes = Vec::new();
    if file.read_to_end(&mut bytes).is_err() {
        return HashMap::new();
    }
    parse_history_bytes(&bytes)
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fsutil::TestDir;

    #[test]
    fn parses_agy_fixture_and_handles_partial_sessions() {
        assert_eq!(
            decode_workspace_uri("file:///c%3A/Projects/demo-app").as_deref(),
            Some("C:\\Projects\\demo-app")
        );

        let fixture_dir = Path::new("tests/fixtures/sessions/agy");
        let transcript_path =
            fixture_dir.join("brain/22222222-2222-4222-8222-222222222222/.system_generated/logs/transcript.jsonl");
        let mut bytes = std::fs::read(&transcript_path).unwrap();
        bytes.extend_from_slice(b"\n{broken line\n{\"step_index\":6,");

        let parsed = parse_transcript_bytes(&bytes);
        assert_eq!(parsed.model.as_deref(), Some("gemini-4-neon-high"));
        assert_eq!(parsed.tokens.input_tokens, 3050);
        assert_eq!(parsed.tokens.output_tokens, 195);
        assert_eq!(parsed.tokens.cache_read_tokens, 1800);
        assert_eq!(parsed.tokens.effective_total(), 3245);
        assert!(parsed.events.iter().any(|e| e.kind == EventKind::User));
        assert!(parsed.events.iter().any(|e| e.kind == EventKind::Thinking));
        assert!(parsed.events.iter().any(|e| e.kind == EventKind::ToolCall && e.tool_name.as_deref() == Some("read_file")));
        assert!(parsed.events.iter().any(|e| e.kind == EventKind::ToolResult));
        assert!(parsed.events.iter().any(|e| e.kind == EventKind::Assistant));
        assert!(parsed.events.iter().any(|e| e.kind == EventKind::System && e.text.starts_with(tr!("sessions.error", message = "").as_str())));

        // Verify scan_sessions handles both full transcript (22222222) and partial history/db-only session (33333333)
        let tmp = TestDir::new();
        let cli_dir = tmp.0.join("antigravity-cli");
        let logs_dir = cli_dir
            .join("brain/22222222-2222-4222-8222-222222222222/.system_generated/logs");
        std::fs::create_dir_all(&logs_dir).unwrap();
        std::fs::copy(&transcript_path, logs_dir.join("transcript.jsonl")).unwrap();
        std::fs::copy(fixture_dir.join("history.jsonl"), cli_dir.join("history.jsonl")).unwrap();

        let now = DateTime::from_timestamp(1_900_000_000, 0).unwrap();
        let scanned = scan_sessions(&mut Default::default(), &tmp.0, &Default::default(), now);
        assert_eq!(scanned.len(), 2);

        let full = scanned
            .iter()
            .find(|s| s.id == "22222222-2222-4222-8222-222222222222")
            .unwrap();
        assert!(!full.partial_only);
        let recent = file_mtime_utc(full.log_path.as_ref().unwrap()).unwrap();
        assert!(scan_sessions(&mut Default::default(), &tmp.0, &Default::default(), recent)
            .iter()
            .all(|s| s.status != super::super::SessionStatus::Running));
        assert_eq!(full.note, None);
        assert_eq!(full.project_dir.as_deref(), Some("C:\\Projects\\demo-app"));

        let partial = scanned
            .iter()
            .find(|s| s.id == "33333333-3333-4333-8333-333333333333")
            .unwrap();
        assert!(partial.partial_only);
        assert_eq!(partial.note.as_deref(), Some(t("sessions.partial")));
        assert!(partial.log_path.is_none());

        let (partial_events, truncated) = super::super::load_session_events(partial).unwrap();
        assert!(!truncated);
        assert!(partial_events
            .iter()
            .any(|e| e.text.contains(t("sessions.partial"))));
    }
}
