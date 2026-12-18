//! Interpret agent envelopes for display only. Never rewrite the original session.
use serde::Serialize;

#[derive(Debug, PartialEq, Serialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Presentation<'a> {
    Context,
    Task { status: &'a str, summary: &'a str },
    Wake { message: &'a str },
    Prompt { message: &'a str },
}

#[derive(Debug, PartialEq, Serialize)]
pub struct Citations<'a> {
    pub body: &'a str,
    pub entries: Vec<Source<'a>>,
    pub rollout_ids: Vec<&'a str>,
}

#[derive(Debug, PartialEq, Serialize)]
pub struct Source<'a> {
    pub source: &'a str,
    pub note: &'a str,
}

pub fn citations(text: &str) -> Option<Citations<'_>> {
    let (body, metadata) = text
        .trim_end()
        .strip_suffix("</oai-mem-citation>")?
        .rsplit_once("<oai-mem-citation>")?;
    let entries = between(metadata, "<citation_entries>", "</citation_entries>")?
        .lines()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(|line| {
            let (source, note) = line.split_once("|note=").unwrap_or((line, ""));
            Source {
                source,
                note: note
                    .strip_prefix('[')
                    .and_then(|s| s.strip_suffix(']'))
                    .unwrap_or(note),
            }
        })
        .collect();
    let rollout_ids = between(metadata, "<rollout_ids>", "</rollout_ids>")
        .unwrap_or_default()
        .lines()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .collect();
    Some(Citations {
        body: body.trim_end(),
        entries,
        rollout_ids,
    })
}

fn between<'a>(text: &'a str, start: &str, end: &str) -> Option<&'a str> {
    let value = text.split_once(start)?.1.split_once(end)?.0.trim();
    (!value.is_empty()).then_some(value)
}

// Codex logs each attached image as two text delimiters around a binary block.
fn without_images(mut text: &str) -> &str {
    while let Some(rest) = text.strip_suffix("</image>") {
        let Some((prompt, marker)) = rest.trim_end().rsplit_once("\n<image name=[Image #") else {
            break;
        };
        if marker.contains('\n') || !marker.ends_with('>') {
            break;
        }
        text = prompt.trim_end();
    }
    text
}

pub fn classify(text: &str) -> Option<Presentation<'_>> {
    use Presentation::*;
    let text = text.trim();
    if text.starts_with("You are Codex, an agent based on")
        && text.contains("# Rules for getting work done")
    {
        return Some(Context);
    }
    if let Some(body) = text
        .strip_prefix("<task-notification>")
        .and_then(|s| s.strip_suffix("</task-notification>"))
    {
        return Some(Task {
            status: between(body, "<status>", "</status>").unwrap_or_default(),
            summary: between(body, "<summary>", "</summary>")?,
        });
    }
    if text.starts_with("<wake ") && text.ends_with("</wake>") {
        let messages = text.split("<message ").skip(1);
        let triggered = messages.clone().find(|m| {
            m.split_once('>')
                .is_some_and(|(attrs, _)| attrs.contains("trigger=\"true\""))
        });
        let message = between(triggered.or_else(|| messages.last())?, ">", "</message>")?;
        return Some(Wake { message });
    }
    if text.starts_with("# AGENTS.md instructions")
        || text.starts_with("# Context from my IDE setup:")
        || text.starts_with("# Files mentioned by the user:")
        || text.starts_with("<environment_context>")
    {
        for header in ["## My request for Codex:", "## My request:"] {
            if let Some((_, message)) = text.split_once(header) {
                let message = without_images(message.trim());
                if !message.is_empty() {
                    return Some(Prompt { message });
                }
            }
        }
        if let Some((_, message)) = text.split_once("</environment_context>") {
            if !message.trim().is_empty() {
                return Some(Prompt {
                    message: message.trim(),
                });
            }
        }
        return Some(Context);
    }
    for (start, end) in [
        ("<system-reminder>", "</system-reminder>"),
        ("<system-note>", "</system-note>"),
        ("<INSTRUCTIONS>", "</INSTRUCTIONS>"),
        ("<turn_aborted>", "</turn_aborted>"),
    ] {
        if let Some(body) = text.strip_prefix(start) {
            let (_, rest) = body.split_once(end)?;
            return Some(if rest.trim().is_empty() {
                Context
            } else {
                Prompt {
                    message: rest.trim(),
                }
            });
        }
    }
    None
}

pub(super) fn title(text: &str) -> Option<String> {
    use Presentation::*;
    let message = match classify(text) {
        Some(Context | Task { .. }) => return None,
        Some(Prompt { message } | Wake { message }) => message,
        None => text,
    };
    Some(super::truncate_text(message, 90))
}

#[cfg(test)]
mod tests {
    use super::{Presentation::*, *};

    #[test]
    fn separates_context_and_preserves_multiline_requests() {
        let context = "# AGENTS.md instructions\n<INSTRUCTIONS>x</INSTRUCTIONS>\n<environment_context>env</environment_context>";
        assert_eq!(classify(context), Some(Context));
        assert_eq!(
            classify("You are Codex, an agent based on GPT-6.\n# Rules for getting work done"),
            Some(Context)
        );
        assert_eq!(title(context), None);
        let mixed = format!(
            "{context}\r\n# Files mentioned by the user:\r\nfile.md\r\n## My request:\r\n**Hello**\nworld"
        );
        assert_eq!(
            classify(&mixed),
            Some(Prompt {
                message: "**Hello**\nworld"
            })
        );
        assert_eq!(title(&mixed).as_deref(), Some("**Hello**"));
        let images = format!(
            "{mixed}\n<image name=[Image #1] path=\"a.png\">\n</image>\n<image name=[Image #2] path=\"b.png\">\n</image>"
        );
        assert_eq!(classify(&mixed), classify(&images));
        assert_eq!(classify("Explain this:\n## My request:\nhello"), None);
    }

    #[test]
    fn only_complete_citation_footers_are_collapsed() {
        let text = "Answer\n<oai-mem-citation>\n<citation_entries>\nMEMORY.md:1-3|note=[prior work]\n</citation_entries>\n<rollout_ids>\n123\n</rollout_ids>\n</oai-mem-citation>";
        let parsed = citations(text).unwrap();
        assert_eq!(parsed.body, "Answer");
        assert_eq!(
            parsed.entries,
            [Source {
                source: "MEMORY.md:1-3",
                note: "prior work"
            }]
        );
        assert_eq!(parsed.rollout_ids, ["123"]);
        assert!(citations(&format!("{text}\nMore text")).is_none());
        assert!(citations("Answer\n<oai-mem-citation>").is_none());
    }

    #[test]
    fn structures_only_complete_envelopes() {
        let task = "<task-notification><task-id>x</task-id><status>completed</status><summary>Done</summary></task-notification>";
        assert_eq!(
            classify(task),
            Some(Task {
                status: "completed",
                summary: "Done"
            })
        );
        assert_eq!(classify(&format!("{task}\nMore text")), None);
        let wake = r#"<wake reason="mention"><message from="me">old</message><message trigger="true" from="human">Hello</message><system-note>internal</system-note></wake>"#;
        assert_eq!(classify(wake), Some(Wake { message: "Hello" }));
        assert_eq!(
            classify("<wake reason=\"mention\"><message trigger=\"true\">broken"),
            None
        );
    }
}
