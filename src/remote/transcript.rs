use crate::sessions::{EventKind, SessionEvent};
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
        #[serde(skip_serializing_if = "Option::is_none")]
        citations: Option<serde_json::Value>,
    },
    Thinking { text: String, time: Option<DateTime<Utc>> },
    System { text: String, time: Option<DateTime<Utc>> },
    Tools { items: Vec<ToolItem>, time: Option<DateTime<Utc>> },
}

impl Block {
    pub(super) fn assistant(text: &str, time: Option<DateTime<Utc>>) -> Self {
        Self::Assistant {
            text: text.into(), time,
            citations: crate::sessions::presentation::citations(text).map(|view| serde_json::json!(view)),
        }
    }
}

#[derive(Debug, PartialEq, Eq, Serialize)]
pub struct ToolItem {
    pub name: String,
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

fn truncate_result(text: &str) -> (String, bool) {
    const LIMIT: usize = 20 * 1024;
    if text.len() <= LIMIT { return (text.into(), false); }
    let mut end = LIMIT;
    while !text.is_char_boundary(end) { end -= 1; }
    (text[..end].into(), true)
}

pub fn blocks(events: &[SessionEvent]) -> Vec<Block> {
    let mut blocks = Vec::new();
    for event in events {
        match event.kind {
            EventKind::ToolCall | EventKind::ToolResult => {
                if !matches!(blocks.last(), Some(Block::Tools { .. })) {
                    blocks.push(Block::Tools { items: Vec::new(), time: event.time });
                }
                let Some(Block::Tools { items, .. }) = blocks.last_mut() else { unreachable!() };
                if event.kind == EventKind::ToolCall {
                    items.push(ToolItem {
                        name: event.tool_name.clone().unwrap_or_default(),
                        input_preview: preview(&event.text), input: event.text.clone(),
                        result: None, result_preview: String::new(), is_error: false, truncated: false,
                    });
                } else {
                    let (result, truncated) = truncate_result(&event.text);
                    let result_preview = preview(&result);
                    if let Some(item) = items.iter_mut().find(|item| item.result.is_none()) {
                        item.result = Some(result);
                        item.result_preview = result_preview;
                        item.truncated = truncated;
                    } else {
                        items.push(ToolItem { name: event.tool_name.clone().unwrap_or_default(),
                            input_preview: String::new(), input: String::new(), result: Some(result),
                            result_preview, is_error: false, truncated });
                    }
                }
            }
            EventKind::User => blocks.push(Block::User {
                text: event.text.clone(),
                time: event.time,
                presentation: crate::sessions::presentation::classify(&event.text)
                    .map(|view| serde_json::json!(view)),
            }),
            EventKind::Assistant => blocks.push(Block::assistant(&event.text, event.time)),
            EventKind::Thinking => blocks.push(Block::Thinking { text: event.text.clone(), time: event.time }),
            EventKind::System => blocks.push(Block::System { text: event.text.clone(), time: event.time }),
        }
    }
    blocks
}

#[cfg(test)]
mod tests {
    use super::*;

    fn event(kind: EventKind, text: &str) -> SessionEvent {
        SessionEvent { time: None, kind, text: text.into(), tool_name: None }
    }

    #[test]
    fn groups_pairs_and_previews_stably() {
        let events = vec![event(EventKind::User, "hello"), event(EventKind::ToolCall, &format!("{}\nnext", "a".repeat(130))),
            event(EventKind::ToolCall, "second"), event(EventKind::ToolResult, "one\nrest"),
            event(EventKind::ToolResult, "two"), event(EventKind::Assistant, "done")];
        let result = blocks(&events);
        assert_eq!(result.len(), 3);
        let Block::Tools { items, .. } = &result[1] else { panic!() };
        assert_eq!(items.len(), 2);
        assert_eq!(items[0].input_preview.len(), 120);
        assert_eq!(items[0].result.as_deref(), Some("one\nrest"));
        assert_eq!(items[0].result_preview, "one");
        assert_eq!(items[1].result.as_deref(), Some("two"));
        assert_eq!(serde_json::to_string(&result).unwrap(), serde_json::to_string(&blocks(&events)).unwrap());
    }

    #[test]
    fn truncates_results_at_utf8_boundary() {
        let result = blocks(&[event(EventKind::ToolResult, &"\u{1ec7}".repeat(10000))]);
        let Block::Tools { items, .. } = &result[0] else { panic!() };
        assert!(items[0].truncated);
        assert!(items[0].result.as_ref().unwrap().len() <= 20 * 1024);
    }
}
