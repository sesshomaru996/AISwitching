use crate::sessions::{EventKind, SessionEvent, timeline::{self, Category, Status}};
use chrono::{DateTime, Utc};
use serde::Serialize;

#[derive(Debug, PartialEq, Eq, Serialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum Block {
    User {
        text: String,
        time: Option<DateTime<Utc>>,
        #[serde(skip_serializing_if = "Option::is_none")]
        presentation: Option<serde_json::Value>,
    },
    Assistant {
        text: String,
        time: Option<DateTime<Utc>>,
        is_error: bool,
        #[serde(skip_serializing_if = "Option::is_none")]
        citations: Option<serde_json::Value>,
    },
    Thinking { text: String, time: Option<DateTime<Utc>> },
    System { text: String, time: Option<DateTime<Utc>>, is_error: bool },
    Tools { items: Vec<ToolItem>, time: Option<DateTime<Utc>> },
}

impl Block {
    pub(super) fn assistant(text: &str, time: Option<DateTime<Utc>>, is_error: bool) -> Self {
        Self::Assistant {
            text: text.into(), time, is_error,
            citations: crate::sessions::presentation::citations(text).map(|view| serde_json::json!(view)),
        }
    }
}

#[derive(Debug, PartialEq, Eq, Serialize)]
pub struct ToolItem {
    pub name: String,
    pub label: String,
    pub category: Category,
    pub status: Status,
    pub call_id: Option<String>,
    pub parent_id: Option<String>,
    pub time: Option<DateTime<Utc>>,
    pub duration_ms: Option<i64>,
    pub input_preview: String,
    pub input: String,
    pub result: Option<String>,
    pub result_preview: String,
    pub is_error: bool,
    pub truncated: bool,
}

fn preview(text: &str) -> String {
    text.lines().next().unwrap_or("").chars().take(120).collect()
}

fn visible_id(event: &SessionEvent) -> Option<String> {
    let id = event.meta.call_id.as_deref()?;
    let safe = crate::sessions::redact(id);
    (safe == id).then_some(safe)
}

fn truncate_result(text: &str) -> (String, bool) {
    const LIMIT: usize = 20 * 1024;
    if text.len() <= LIMIT { return (text.into(), false); }
    let mut end = LIMIT;
    while !text.is_char_boundary(end) { end -= 1; }
    (text[..end].into(), true)
}

pub fn blocks(events: &[SessionEvent], live: bool) -> Vec<Block> {
    let mut blocks = Vec::new();
    let mut last_group = None;
    for row in timeline::rows(events, live) {
        let event = &events[row.event];
        match event.kind {
            EventKind::ToolCall | EventKind::ToolResult => {
                if last_group != Some(row.group) || !matches!(blocks.last(), Some(Block::Tools { .. })) {
                    blocks.push(Block::Tools { items: Vec::new(), time: event.time });
                    last_group = Some(row.group);
                }
                let Some(Block::Tools { items, .. }) = blocks.last_mut() else { unreachable!() };
                let (input, output) = if event.kind == EventKind::ToolCall {
                    (event.text.as_str(), row.result.map(|index| &events[index]))
                } else {
                    ("", Some(event))
                };
                let (result, truncated) = output.map_or((None, false), |output| {
                    let (text, truncated) = truncate_result(&output.text);
                    (Some(text), truncated)
                });
                items.push(ToolItem {
                    name: event.tool_name.clone().unwrap_or_default(),
                    label: row.title,
                    category: row.category,
                    status: row.status,
                    call_id: visible_id(event),
                    parent_id: row.parent.and_then(|index| visible_id(&events[index])),
                    time: event.time,
                    duration_ms: row.duration_ms,
                    input_preview: preview(input),
                    input: input.into(),
                    result_preview: result.as_deref().map(preview).unwrap_or_default(),
                    result,
                    is_error: row.status == Status::Failed,
                    truncated,
                });
            }
            EventKind::User => blocks.push(Block::User {
                text: event.text.clone(),
                time: event.time,
                presentation: crate::sessions::presentation::classify(&event.text)
                    .map(|view| serde_json::json!(view)),
            }),
            EventKind::Assistant => blocks.push(Block::assistant(&event.text, event.time, row.status == Status::Failed)),
            EventKind::Thinking => blocks.push(Block::Thinking { text: event.text.clone(), time: event.time }),
            EventKind::System => blocks.push(Block::System {
                text: event.text.clone(), time: event.time, is_error: row.status == Status::Failed,
            }),
        }
    }
    blocks
}

#[cfg(test)]
mod tests {
    use super::*;

    fn event(kind: EventKind, text: &str) -> SessionEvent {
        SessionEvent { time: None, kind, text: text.into(), tool_name: None, meta: Default::default() }
    }

    #[test]
    fn groups_pairs_and_previews_stably() {
        let mut events = vec![event(EventKind::User, "hello"), event(EventKind::ToolCall, &format!("{}\nnext", "a".repeat(130))),
            event(EventKind::ToolCall, "second"), event(EventKind::ToolResult, "two"),
            event(EventKind::ToolResult, "one\nrest"), event(EventKind::Assistant, "done")];
        for (index, id) in [(1, "a"), (2, "b"), (3, "b"), (4, "a")] {
            events[index].meta.call_id = Some(id.into());
            events[index].time = DateTime::from_timestamp(index as i64, 0);
        }
        events[1].tool_name = Some("Read".into());
        events[2].tool_name = Some("Read".into());
        events[3].meta.is_error = true;
        let result = blocks(&events, false);
        assert_eq!(result.len(), 3);
        let Block::Tools { items, .. } = &result[1] else { panic!() };
        assert_eq!(items.len(), 2);
        assert_eq!(items[0].input_preview.len(), 120);
        assert_eq!(items[0].result.as_deref(), Some("one\nrest"));
        assert_eq!(items[0].result_preview, "one");
        assert_eq!(items[1].result.as_deref(), Some("two"));
        assert!(!items[0].is_error);
        assert!(items[1].is_error);
        let json = serde_json::to_value(&result).unwrap();
        assert_eq!(json[1]["items"][0]["category"], "read");
        assert_eq!(json[1]["items"][0]["duration_ms"], 3000);
        assert_eq!(json[1]["items"][1]["status"], "failed");
        assert_eq!(json[1]["items"][1]["call_id"], "b");
        assert_eq!(json, serde_json::to_value(blocks(&events, false)).unwrap());
    }

    #[test]
    fn claude_live_tool_becomes_timed_result() {
        let call = r#"{"type":"assistant","timestamp":"2026-12-14T10:00:01.800Z","message":{"stop_reason":"tool_use","content":[{"type":"tool_use","id":"t1","name":"Read","input":{"file_path":"src/main.rs"}}]}}"#;
        let result = r#"{"type":"user","timestamp":"2026-12-14T10:00:02.100Z","message":{"content":[{"type":"tool_result","tool_use_id":"t1","content":"fn main() {}"}]}}"#;
        let snapshot = |log: &str, live| {
            let parsed = crate::sessions::claude::parse_bytes(log.as_bytes());
            serde_json::to_value(blocks(&parsed.events, live)).unwrap()
        };
        let running = snapshot(call, true);
        assert_eq!(running[0]["items"][0]["status"], "running");
        assert!(running[0]["items"][0]["duration_ms"].is_null());
        assert_eq!(snapshot(call, false)[0]["items"][0]["status"], "unknown");
        let finished = snapshot(&format!("{call}\n{result}"), true);
        let item = &finished[0]["items"][0];
        assert_eq!(item["status"], "completed");
        assert_eq!(item["duration_ms"], 300);
        assert_eq!(item["result"], "fn main() {}");
    }

    #[test]
    fn preserves_errors_and_relationships_without_exposing_sensitive_ids() {
        let mut parent = event(EventKind::ToolCall, "{}");
        parent.tool_name = Some("Task".into());
        parent.meta.call_id = Some("parent".into());
        let mut child = event(EventKind::ToolCall, "{}");
        child.tool_name = Some("Read".into());
        child.meta.parent_id = parent.meta.call_id.clone();
        child.meta.call_id = Some("sk-proj-1234567890abcdef".into());
        let mut failure = event(EventKind::Assistant, "Service unavailable");
        failure.meta.is_error = true;
        let json = serde_json::to_value(blocks(&[parent, child, failure], false)).unwrap();
        assert_eq!(json[1]["items"][0]["parent_id"], "parent");
        assert!(json[1]["items"][0]["call_id"].is_null());
        assert_eq!(json[2]["is_error"], true);
    }

    #[test]
    fn truncates_results_at_utf8_boundary() {
        let result = blocks(&[event(EventKind::ToolResult, &"\u{1ec7}".repeat(10000))], false);
        let Block::Tools { items, .. } = &result[0] else { panic!() };
        assert!(items[0].truncated);
        assert!(items[0].result.as_ref().unwrap().len() <= 20 * 1024);
    }
}
