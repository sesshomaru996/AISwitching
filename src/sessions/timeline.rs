use super::{EventKind, SessionEvent, truncate_text};
use serde::Serialize;
use serde_json::Value;
use std::collections::HashMap;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Category {
    Message,
    Thinking,
    System,
    Read,
    Edit,
    Command,
    Verify,
    Web,
    Plan,
    Agent,
    Wait,
    Other,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Status {
    Running,
    Completed,
    Failed,
    Unknown,
}

/// All indices refer to the same unfiltered source events, even after grouping.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Row {
    pub event: usize,
    pub result: Option<usize>,
    pub category: Category,
    pub status: Status,
    pub title: String,
    pub duration_ms: Option<i64>,
    pub parent: Option<usize>,
    pub group: usize,
}

pub fn rows(events: &[SessionEvent], live: bool) -> Vec<Row> {
    let mut rows: Vec<Row> = Vec::with_capacity(events.len());
    let mut calls = HashMap::<&str, usize>::new();
    let mut anonymous = Vec::new();
    let mut ambiguous = false;
    for (i, event) in events.iter().enumerate() {
        let id = event.meta.call_id.as_deref();
        if event.kind == EventKind::User {
            anonymous.clear();
            ambiguous = false;
        }
        if event.kind == EventKind::ToolResult {
            // With multiple anonymous calls there is no reliable completion order.
            let target = match id {
                Some(id) => calls.get(id).copied().filter(|&n| rows[n].result.is_none()),
                None if ambiguous => {
                    anonymous.pop();
                    ambiguous = !anonymous.is_empty();
                    None
                }
                None => anonymous.pop(),
            };
            if let Some(n) = target {
                let row = &mut rows[n];
                row.result = Some(i);
                row.status = if event.meta.is_error || row.status == Status::Failed {
                    Status::Failed
                } else {
                    Status::Completed
                };
                row.duration_ms = events[row.event]
                    .time
                    .zip(event.time)
                    .filter(|(start, end)| end >= start)
                    .map(|(start, end)| (end - start).num_milliseconds());
                if row.category == Category::Verify {
                    if let Some(summary) = event
                        .text
                        .lines()
                        .find(|line| line.starts_with("test result: "))
                    {
                        row.title.push_str(" · ");
                        row.title.push_str(&truncate_text(summary, 72));
                    }
                }
                continue;
            }
        }
        let (category, title) = describe(event);
        let parent = event
            .meta
            .parent_id
            .as_deref()
            .and_then(|id| calls.get(id))
            .map(|&n| rows[n].event);
        let mut group = i;
        if event.kind == EventKind::ToolCall {
            if let Some(id) = id {
                calls.insert(id, rows.len());
            } else if !event.meta.completed && !event.meta.is_error {
                ambiguous = !anonymous.is_empty();
                anonymous.push(rows.len());
            }
            if let Some(prev) = rows.last().filter(|r| {
                r.category == category
                    && r.parent == parent
                    && events[r.event].kind == EventKind::ToolCall
                    && (category != Category::Other || event.tool_name == events[r.event].tool_name)
            }) {
                group = prev.group;
            }
        }
        let status = if event.meta.is_error {
            Status::Failed
        } else if event.kind != EventKind::ToolCall || event.meta.completed {
            Status::Completed
        } else if live && event.meta.pending && category != Category::Wait {
            Status::Running
        } else {
            Status::Unknown
        };
        rows.push(Row {
            event: i,
            result: None,
            category,
            title,
            status,
            duration_ms: None,
            parent,
            group,
        });
    }
    rows
}

fn describe(event: &SessionEvent) -> (Category, String) {
    use Category::*;
    let text = event.text.trim();
    if event.kind != EventKind::ToolCall {
        let category = match event.kind {
            EventKind::Thinking => Thinking,
            EventKind::System => System,
            EventKind::ToolResult => Other,
            _ => Message,
        };
        return (category, truncate_text(text, 120));
    }
    let name = event.tool_name.as_deref().unwrap_or("Tool");
    let args = serde_json::from_str::<Value>(text).unwrap_or_default();
    let field = |keys: &[&str]| {
        keys.iter()
            .find_map(|&key| args[key].as_str())
            .filter(|s| !s.is_empty())
    };
    let command = field(&["cmd", "command", "CommandLine", "command_line"]).unwrap_or(text);
    let path = field(&[
        "file_path",
        "path",
        "Path",
        "AbsolutePath",
        "TargetFile",
        "DirectoryPath",
        "SearchPath",
        "file",
    ]);
    let search = field(&["pattern", "query", "Query", "query_string"]);
    let tool = name
        .strip_prefix("functions.")
        .or_else(|| name.strip_prefix("collaboration."))
        .unwrap_or(name);
    let (category, target) = match tool.to_ascii_lowercase().as_str() {
        "exec" | "wait" => (Command, field(&["title", "description", "code"])),
        "read" | "read_file" | "view_file" | "read_image" | "view_image" | "list_dir"
        | "list_files" | "ls" | "view_file_outline" => (Read, path),
        "glob" | "grep" | "grep_search" | "find_by_name" | "search" | "search_files" => {
            (Read, search.or(path))
        }
        "write"
        | "edit"
        | "multiedit"
        | "write_to_file"
        | "write_file"
        | "edit_file"
        | "replace_file_content"
        | "multi_replace_file_content"
        | "notebookedit" => (Edit, path),
        "apply_patch" => {
            return (
                Edit,
                patch_title(field(&["patch", "input"]).unwrap_or(text)),
            );
        }
        "bash" | "shell" | "powershell" | "exec_command" | "run_command" | "shell_command"
        | "run_terminal_cmd" => return (command_kind(command), truncate_text(command, 120)),
        "write_stdin" | "command_status" | "send_command_input" => (Command, field(&["CommandId"])),
        "websearch" | "webfetch" | "search_web" | "web_search" | "read_url_content"
        | "browser_subagent" => (Web, search.or(field(&["url", "Url"]))),
        "todowrite" | "update_plan" | "exitplanmode" | "enterplanmode" | "task_boundary" => {
            (Plan, field(&["TaskName", "explanation"]))
        }
        "task" | "agent" | "spawn_agent" | "wait_agent" | "send_message" | "followup_task"
        | "list_agents" | "close_agent" | "resume_agent" => (
            Agent,
            field(&[
                "task_name",
                "description",
                "target",
                "agent_type",
                "subagent_type",
                "id",
            ]),
        ),
        "askuserquestion" | "request_user_input" | "request_user_input_async" | "notify_user" => (
            Wait,
            args["questions"][0]["question"]
                .as_str()
                .or(args["questions"][0]["title"].as_str()),
        ),
        _ => (Other, field(&["title", "description"]).or(path)),
    };
    let target = target
        .or_else(|| (!args.is_object()).then_some(text))
        .unwrap_or("");
    let label = if target.is_empty() {
        name.to_owned()
    } else {
        format!("{name} · {}", truncate_text(target, 100))
    };
    (category, truncate_text(&label, 120))
}

fn command_kind(command: &str) -> Category {
    use Category::*;
    if command.contains([';', '|', '&', '\n']) {
        return Command;
    }
    let mut words = command.split_whitespace();
    let mut cmd = words.next().unwrap_or("");
    if cmd == "rtk" {
        cmd = words.next().unwrap_or("");
    }
    match (
        cmd.to_ascii_lowercase().as_str(),
        words.next(),
        words.next(),
    ) {
        (
            "rg" | "grep" | "cat" | "ls" | "get-content" | "get-childitem" | "select-string"
            | "findstr",
            _,
            _,
        ) => Read,
        ("cargo", Some("test" | "check" | "build" | "clippy"), _)
        | (
            "npm" | "pnpm" | "yarn" | "go" | "dotnet",
            Some("test" | "check" | "build" | "lint"),
            _,
        )
        | ("npm" | "pnpm" | "yarn", Some("run"), Some("test" | "check" | "build" | "lint"))
        | ("python" | "python3", Some("-m"), Some("pytest" | "unittest"))
        | ("pytest" | "vitest" | "jest", _, _) => Verify,
        _ => Command,
    }
}

fn patch_title(patch: &str) -> String {
    let mut paths = patch.lines().filter_map(|line| {
        line.strip_prefix("*** Update File: ")
            .or_else(|| line.strip_prefix("*** Add File: "))
            .or_else(|| line.strip_prefix("*** Delete File: "))
    });
    let Some(first) = paths.next() else {
        return "apply_patch".into();
    };
    let mut title = format!("apply_patch · {}", truncate_text(first, 90));
    let extra = paths.count();
    if extra > 0 {
        title.push_str(&format!(" (+{})", crate::numbers::integer(extra)));
    }
    let added = patch.lines().filter(|s| s.starts_with('+')).count();
    let removed = patch.lines().filter(|s| s.starts_with('-')).count();
    if added + removed > 0 {
        title.push_str(&format!(" · +{} −{}", crate::numbers::integer(added), crate::numbers::integer(removed)));
    }
    title
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::sessions::{agy, claude, codex};

    #[test]
    fn codex_pairs_out_of_order_and_keeps_incomplete_calls_honest() {
        let parsed = codex::parse_bytes(br#"
{"timestamp":"2026-01-02T03:04:05Z","type":"response_item","payload":{"type":"function_call","name":"exec_command","call_id":"a","arguments":"{\"cmd\":\"cargo test\"}"}}
{"timestamp":"2026-01-02T03:04:07Z","type":"response_item","payload":{"type":"function_call","name":"exec_command","call_id":"b","arguments":"{\"cmd\":\"npm run lint\"}"}}
{"timestamp":"2026-01-02T03:04:06Z","type":"response_item","payload":{"type":"function_call_output","call_id":"b","output":"Chunk ID: c33\nWall time: 2 seconds\nProcess exited with code 101\nOutput:\nignored"}}
{"type":"response_item","payload":{"type":"message","role":"assistant","content":[{"type":"output_text","text":"Progress"}]}}
{"timestamp":"2026-01-02T03:04:10Z","type":"response_item","payload":{"type":"function_call_output","call_id":"a","output":"Exit code: 0\nOutput:\nExit code: 7\ntest result: ok. 24 passed; 0 failed"}}
{"type":"response_item","payload":{"type":"function_call","call_id":"c","name":"collaboration.spawn_agent","arguments":"{\"task_name\":\"review\"}"}}
{"type":"response_item","payload":{"type":"function_call","call_id":"d","name":"read_file","parent_call_id":"c","arguments":"{\"path\":\"src/lib.rs\"}"}}
"#);
        let r = rows(&parsed.events, true);
        assert_eq!(r.len(), 5);
        assert_eq!(r[0].category, Category::Verify);
        assert_eq!(r[0].group, r[1].group);
        assert_eq!(r[0].result, Some(4));
        assert_eq!(r[0].duration_ms, Some(5000));
        assert!(r[0].title.contains("24 passed"));
        assert_eq!(r[0].status, Status::Completed);
        assert_eq!(r[1].duration_ms, None);
        assert_eq!(r[1].status, Status::Failed);
        assert_eq!(r[2].category, Category::Message);
        assert_eq!(r[3].category, Category::Agent);
        assert!(r[3].title.contains("review"));
        assert_eq!(r[4].parent, Some(r[3].event));
        assert_eq!(r[4].status, Status::Running);
        assert_eq!(rows(&parsed.events, false)[4].status, Status::Unknown);
    }

    #[test]
    fn claude_empty_result_and_nested_tools_keep_identity() {
        let parsed = claude::parse_bytes(br#"
{"type":"assistant","message":{"content":[{"type":"tool_use","id":"p","name":"Task","input":{"description":"inspect"}},{"type":"tool_use","id":"x","parent_tool_use_id":"p","name":"Read","input":{"file_path":"foo.rs"}}]}}
{"type":"user","message":{"content":[{"type":"tool_result","tool_use_id":"x","is_error":true,"content":""},{"type":"tool_result","tool_use_id":"p","content":"ok"}]}}
"#);
        let r = rows(&parsed.events, true);
        assert_eq!(r.len(), 2);
        assert_eq!(r[0].status, Status::Completed);
        assert_eq!(r[1].parent, Some(0));
        assert_eq!(r[1].category, Category::Read);
        assert_eq!(r[1].status, Status::Failed);
        assert!(r[1].title.contains("foo.rs"));
    }

    #[test]
    fn agy_never_guesses_parallel_anonymous_results() {
        let parsed = agy::parse_transcript_bytes(br#"
{"type":"PLANNER_RESPONSE","tool_calls":[{"name":"read_file","args":{"Path":"foo.rs"}},{"name":"read_file","args":{"Path":"bar.rs"}}]}
{"type":"GENERIC","content":"unknown order"}
{"type":"PLANNER_RESPONSE","tool_calls":[{"name":"read_file","args":{"Path":"third.rs"}}]}
{"type":"GENERIC","content":"another"}
{"type":"GENERIC","content":"third"}
{"type":"PLANNER_RESPONSE","tool_calls":[{"name":"run_command","args":{"CommandLine":"cargo check"}}]}
{"type":"GENERIC","status":"DONE","exit_code":1}
"#);
        let r = rows(&parsed.events, true);
        assert_eq!(r.len(), 7);
        assert_eq!(r[0].status, Status::Unknown);
        assert_eq!(r[1].status, Status::Unknown);
        assert_eq!(r[2].event, 2);
        assert_eq!(r[3].event, 3);
        assert_eq!(r[3].result, None);
        assert_eq!(r[6].category, Category::Verify);
        assert_eq!(r[6].status, Status::Failed);
        assert_eq!(r[6].result, Some(7));
    }

    #[test]
    fn classification_keeps_ambiguous_shell_commands_generic() {
        let events = codex::parse_bytes(br#"{"type":"response_item","payload":{"type":"custom_tool_call","name":"functions.exec","input":"text(42)"}}"#);
        assert_eq!(rows(&events.events, true)[0].category, Category::Command);
        assert_eq!(command_kind("rtk cargo check"), Category::Verify);
        assert_eq!(command_kind("rg foo"), Category::Read);
        assert_eq!(command_kind("Get-Content a; cargo test"), Category::Command);
        assert!(patch_title("*** Update File: file.rs\n-old\n+new").contains("+1 −1"));
    }
}
