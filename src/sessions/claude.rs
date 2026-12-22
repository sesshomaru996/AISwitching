use crate::i18n::t;
use super::{
    EventKind, ParsedSession, SessionEvent, SessionSummary, TokenUsage, resolve_state, Liveness,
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
    let proc_start_ft = ["procStart", "procStartFt"].iter().find_map(|key| {
        let value = &v[*key];
        value.as_u64().or_else(|| value.as_str()?.trim().parse().ok())
    });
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

fn pid_liveness(entry: &ClaudePidSession, processes: Option<&super::process::ProcessSnapshot>) -> Liveness {
    let Some(snapshot) = processes else { return Liveness::Unknown };
    match (entry.proc_start_ft, snapshot.claude_pids.get(&entry.pid)) {
        (_, None) => Liveness::Dead,
        (Some(expected), Some(Some(actual))) if expected == *actual => Liveness::Alive,
        (Some(_), Some(Some(_))) => Liveness::Dead,
        _ => Liveness::Unknown,
    }
}

pub fn parse_bytes(bytes: &[u8]) -> ParsedSession {
    let mut parsed = ParsedSession::default();
    let mut pending_calls = Vec::new();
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

        let main = v["isSidechain"] != true && v["isMeta"] != true;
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
                let content = &v["message"]["content"];
                let texts = content.as_str().into_iter().chain(content.as_array().into_iter()
                    .flatten().filter_map(|block| block["text"].as_str())).map(str::trim);
                let interrupt = texts.clone().any(|text| matches!(text,
                    "[Request interrupted by user]" | "[Request interrupted by user for tool use]"));
                let command = texts.clone().any(|text| ["<command-name>", "<command-message>", "<local-command-stdout>", "<local-command-caveat>"]
                    .iter().any(|tag| text.starts_with(tag)));
                let prompt = main && !command && !interrupt;
                if main && interrupt {
                    parsed.set_turn(false);
                    parsed.activity = Activity::default();
                } else if prompt {
                    if !parsed.turn_active || content.is_string() || texts.clone().any(|text| !text.is_empty()) {
                        pending_calls.clear();
                    }
                    parsed.activity = Activity::default();
                    parsed.set_turn(true);
                }
                if let Some(text) = content.as_str() {
                    let trimmed = text.trim();
                    if !trimmed.is_empty() {
                        if prompt && parsed.title.is_none() {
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
                                    if prompt && parsed.title.is_none() {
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
                if main {
                    if !parsed.turn_active {
                        pending_calls.clear();
                    }
                    parsed.set_turn(!matches!(
                        v["message"]["stop_reason"].as_str(),
                        Some("end_turn" | "stop_sequence" | "max_tokens" | "refusal")
                    ));
                    parsed.activity = if v["isApiErrorMessage"] == true {
                        Activity::Error
                    } else if parsed.turn_active { Activity::default() } else { Activity::Completed };
                }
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
                                if main {
                                    pending_calls.push(parsed.events.len());
                                    parsed.activity = if name == "AskUserQuestion" { Activity::Input } else { Activity::Tool };
                                }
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
                    if main && parsed.title.is_none() {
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
                if main && parsed.title.is_none() {
                    if let Some(prompt) = json_str(&v["lastPrompt"]) {
                        parsed.title = super::presentation::title(&prompt);
                    }
                }
            }
            _ => {}
        }
    }

    if parsed.turn_active {
        for index in pending_calls {
            parsed.events[index].meta.pending = true;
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
    inputs: &super::ScanInputs<'_>,
    now: DateTime<Utc>,
) -> Vec<SessionSummary> {
    if !claude_dir.is_dir() {
        return Vec::new();
    }

    let registry = if inputs.wsl { None } else { read_registry(claude_dir, inputs.processes) };
    let jsonl_files = collect_project_jsonl_files(claude_dir);

    let mut summaries = Vec::with_capacity(jsonl_files.len());
    for path in jsonl_files {
        let Ok((parsed, file_size)) = cache.read(&path, now, parse_bytes) else { continue; };

        let file_stem = path
            .file_stem()
            .unwrap_or_default()
            .to_string_lossy()
            .into_owned();
        let id = parsed.id.clone().unwrap_or(file_stem);

        let mtime = file_mtime_utc(&path);
        let entry = registry.as_ref().and_then(|entries| entries.get(&id));
        let own = match entry {
            Some(r) => pid_liveness(r, inputs.processes),
            None if registry.is_some() && !parsed.turn_active && super::quiet_log(mtime, now) => Liveness::Dead,
            None => Liveness::Unknown,
        };
        let liveness = inputs.liveness(ProviderId::Claude, &id, || own);
        let reg = entry.filter(|_| own != Liveness::Dead);
        let last_activity = [parsed.last_activity, mtime, reg.and_then(|r| r.updated_at)]
            .into_iter()
            .flatten()
            .max();
        let started = [parsed.started, reg.and_then(|r| r.started_at), last_activity]
            .into_iter()
            .flatten()
            .min();

        let (active, activity) = match reg.and_then(|r| r.status.as_deref()) {
            Some("waiting_for_approval" | "permission_request") => (true, Activity::Approval),
            Some("waiting_for_input" | "waiting") => (true, Activity::Input),
            Some("idle") if parsed.activity.live_only() => (false, Activity::default()),
            Some("idle") => (false, parsed.activity),
            Some("busy") if matches!(parsed.activity, Activity::Completed | Activity::Unknown) => (true, Activity::default()),
            Some("busy") => (true, parsed.activity),
            _ => (parsed.turn_active, parsed.activity),
        };
        let (status, activity) = resolve_state(active, activity, liveness, mtime, now);

        let project_dir = parsed
            .project_dir
            .or_else(|| reg.and_then(|r| r.cwd.clone()));
        let title = reg
            .and_then(|r| r.name.clone())
            .or(parsed.title)
            .unwrap_or_else(|| tr!("sessions.fallback", tool = "Claude", id = truncate_text(&id, 12)));

        summaries.push(SessionSummary {
            origin: None, snapshot: None,
            pid: reg.filter(|_| own == Liveness::Alive).map(|r| r.pid),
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
            activity,
            log_mtime: mtime,
            liveness,
            tool_present: false,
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

fn read_registry(
    claude_dir: &Path,
    processes: Option<&super::process::ProcessSnapshot>,
) -> Option<HashMap<String, ClaudePidSession>> {
    let sessions_dir = claude_dir.join("sessions");
    let entries = fs::read_dir(&sessions_dir).ok()?;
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
            if map.get(&reg.session_id).is_none_or(|old| {
                pid_liveness(old, processes) != Liveness::Alive && pid_liveness(&reg, processes) != Liveness::Dead
            }) {
                map.insert(reg.session_id.clone(), reg);
            }
        }
    }
    Some(map)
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
    fn interrupts_and_noise_preserve_main_turn() {
        let main = r#"{"type":"assistant","message":{"content":[{"type":"tool_use","id":"main","name":"Bash"}]}}"#;
        let child = r#"{"type":"assistant","isSidechain":true,"message":{"usage":{"input_tokens":17},"content":[{"type":"tool_use","id":"child","name":"Bash"}]}}"#;
        let only = parse_bytes(child.as_bytes());
        assert_eq!(only.events.len(), 1);
        assert_eq!(only.tokens.input_tokens, 17);
        assert!(!only.state_seen && !only.events[0].meta.pending);
        let noise = r#"{"type":"user","isMeta":true,"message":{"content":"meta"}}
{"type":"user","isSidechain":true,"message":{"content":"child"}}
{"type":"assistant","isSidechain":true,"message":{"stop_reason":"end_turn","content":[{"type":"tool_use","name":"AskUserQuestion"}]}}
{"type":"user","message":{"content":"<command-name>/test</command-name>"}}
{"type":"user","message":{"content":[{"type":"text","text":"<command-message>test"}]}}
{"type":"user","message":{"content":"<local-command-stdout>ok"}}
{"type":"user","message":{"content":"<local-command-caveat>ignore"}}"#;
        assert!(!parse_bytes(noise.as_bytes()).turn_active);
        let parsed = parse_bytes(format!("{main}\n{child}\n{noise}").as_bytes());
        assert!(parsed.turn_active && parsed.title.is_none());
        assert_eq!(parsed.activity, Activity::Tool);
        assert_eq!(parsed.events.len(), 9);
        assert_eq!(parsed.tokens.input_tokens, 17);
        assert!(parsed.events[1..].iter().all(|e| !e.meta.pending));
        assert!(parsed.events[0].meta.pending);
        for content in [serde_json::json!("[Request interrupted by user]"),
            serde_json::json!([{"type":"text","text":"[Request interrupted by user for tool use]"}])] {
            let interrupt = serde_json::json!({"type":"user","message":{"content":content}});
            let parsed = parse_bytes(format!("{main}\n{interrupt}\n{noise}").as_bytes());
            assert!(parsed.events[1].text.starts_with("[Request interrupted by user"));
            assert!(!parsed.turn_active && !parsed.events[0].meta.pending);
            assert_eq!(parsed.activity, Activity::Inferred);
        }
    }

    #[test]
    fn registry_filetime_and_pid_reuse() {
        use super::super::{ScanInputs, SessionStatus, process::ProcessSnapshot};
        let dir = TestDir::new();
        let home = &dir.0;
        fs::create_dir_all(home.join("projects/demo")).unwrap();
        fs::create_dir(home.join("sessions")).unwrap();
        let log = home.join("projects/demo/s.jsonl");
        fs::write(&log, r#"{"type":"assistant","message":{"stop_reason":"end_turn"}}"#).unwrap();
        let scan = |status, ft| {
            let value = serde_json::json!({"pid":7,"sessionId":"s","procStart":"1234","status":status});
            fs::write(home.join("sessions/7.json"), value.to_string()).unwrap();
            let mut p = ProcessSnapshot::default();
            p.claude_pids.insert(7, ft);
            let inputs = ScanInputs { processes: Some(&p), ..Default::default() };
            scan_sessions(&mut Default::default(), home, &inputs, Utc::now()).remove(0)
        };
        let busy = scan("busy", Some(1234));
        assert_eq!((busy.liveness, busy.status, busy.activity), (Liveness::Alive, SessionStatus::Running, Activity::Inferred));
        assert_eq!(scan("waiting", Some(1234)).activity, Activity::Input);
        assert_eq!(scan("busy", None).liveness, Liveness::Unknown);
        fs::write(&log, r#"{"type":"user","message":{"content":"hello"}}"#).unwrap();
        assert_eq!(scan("idle", Some(1234)).status, SessionStatus::Idle);
        let reused = scan("busy", Some(1235));
        assert_eq!((reused.liveness, reused.activity), (Liveness::Dead, Activity::Interrupted));
        for key in ["procStart", "procStartFt"] {
            let value = serde_json::json!({"pid":7,"sessionId":"s",key:1234});
            assert_eq!(parse_session_registry_bytes(value.to_string().as_bytes()).unwrap().proc_start_ft, Some(1234));
        }
    }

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

        let mut snapshot = super::super::process::ProcessSnapshot::default();
        snapshot.claude_pids.insert(12345, Some(134000000000000000));
        let inputs = super::super::ScanInputs { processes: Some(&snapshot), ..Default::default() };
        assert_eq!(pid_liveness(&reg, inputs.processes), Liveness::Alive);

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
        let scanned = scan_sessions(&mut Default::default(), &tmp.0, &inputs, now);
        assert_eq!(scanned.len(), 1);
        assert_eq!(scanned[0].status, SessionStatus::Idle);
        let recent = file_mtime_utc(scanned[0].log_path.as_ref().unwrap()).unwrap();
        assert_eq!(scan_sessions(&mut Default::default(), &tmp.0, &inputs, recent)[0].status, SessionStatus::Idle);
        assert_eq!(scanned[0].title, "demo-app-inspection");
        assert_eq!(scanned[0].project_dir.as_deref(), Some("C:\\Projects\\demo-app"));
    }
}
