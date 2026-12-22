use super::*;
use ProviderId::{Agy, Claude, Codex};

fn choices(tool: ProviderId) -> (&'static [&'static str], &'static [&'static str]) {
    match tool {
        Codex => (
            &["low", "medium", "high", "xhigh"],
            &["read-only", "workspace-write", "danger-full-access"],
        ),
        Claude => (
            &["low", "medium", "high", "xhigh", "max"],
            &["default", "acceptEdits", "plan", "bypassPermissions"],
        ),
        Agy => (&["low", "medium", "high", "xhigh"], &["accept-edits", "auto", "plan"]),
    }
}

impl SessionControl {
    pub fn capabilities(&self) -> Value {
        let state = self.state.lock().unwrap();
        let mut result = json!({});
        for tool in [Codex, Claude, Agy] {
            let (effort, permissions) = choices(tool);
            let names = state.commands.get(&tool).cloned().unwrap_or_else(|| match tool {
                Codex => ["compact", "status", "review", "diff", "resume", "fork"]
                    .map(str::to_owned)
                    .to_vec(),
                Claude => ["compact", "status", "help", "resume"].map(str::to_owned).to_vec(),
                Agy => vec!["help".to_owned()],
            });
            result[tool.slug()] = json!({"model":true, "effort":effort,"permissions":permissions,
                "steer": tool == Codex, "plan":true,"attachments":true,"commands":names});
        }
        result
    }

    pub fn steer(&self, id: Uuid, text: &str) -> Result<(), String> {
        if text.trim().is_empty() || text.len() > 65536 || text.contains('\0') {
            return Err("Invalid steer input".into());
        }
        let mut state = self.state.lock().unwrap();
        let entry = state.entries.get_mut(&id).ok_or("Unknown run")?;
        if !entry.run.can_steer || entry.cancel || entry.run.approval.is_some() || entry.outbox.len() >= 8 {
            return Err("Turn is not accepting additional input".into());
        }
        entry.outbox.push_back(rpc(
            10,
            "turn/steer",
            json!({"threadId":entry.run.session_id,"expectedTurnId":entry.turn,
            "input":[{"type":"text","text":text,"text_elements":[]}]}),
        ));
        entry.run.can_steer = false;
        Ok(())
    }
}

pub(super) struct Invocation {
    pub args: Vec<String>,
    pub adapter: &'static str,
    pub model: Option<String>,
    pub resume: Option<String>,
    pub text: String,
    tool: ProviderId,
    permission: String,
    plan: bool,
    effort: Option<String>,
    input: Vec<Value>,
    claude_id: Option<String>,
    agy_options: VecDeque<(&'static str, String)>,
    prompted: bool,
    partial: bool,
}

fn option_str(body: &Value, key: &str) -> Result<Option<String>, String> {
    match &body[key] {
        Value::Null => Ok(None),
        Value::String(s) if s.trim().is_empty() => Ok(None),
        Value::String(s) => Ok(Some(s.trim().to_owned())),
        _ => Err(format!("Invalid {key}")),
    }
}

fn rpc(id: u32, method: &str, params: Value) -> Value {
    json!({"jsonrpc":"2.0","id":id,"method":method,"params":params})
}

fn input(tool: ProviderId, text: &str, attachments: &Value) -> Result<Vec<Value>, String> {
    let content = |s: &str| {
        if tool == Codex {
            json!({"type":"text","text":s,"text_elements":[]})
        } else {
            json!({"type":"text","text":s})
        }
    };
    let mut input = Vec::new();
    if !text.trim().is_empty() {
        input.push(content(text))
    }
    let mut bytes = 0;
    if !attachments.is_null() {
        let files = attachments.as_array().ok_or("Invalid attachments")?;
        if files.len() > 4 {
            return Err("At most 4 attachments".into());
        }
        for f in files {
            let name = f["name"]
                .as_str()
                .filter(|s| !s.is_empty() && s.len() <= 512 && !s.chars().any(char::is_control))
                .ok_or("Invalid filename")?;
            let data = f["data"].as_str().ok_or("Missing attachment")?;
            let mime = f["mime"].as_str().unwrap_or("");
            let raw = crate::providers::decode_base64(data, false).map_err(|_| "Invalid base64 attachment")?;
            bytes += raw.len();
            if bytes > 8 * 1024 * 1024 {
                return Err("Attachments exceed 8 MiB".into());
            }
            if mime.starts_with("image/") {
                let valid = match mime {
                    "image/png" => raw.starts_with(b"\x89PNG\r\n\x1a\n"),
                    "image/jpeg" => raw.starts_with(&[255, 216, 255]),
                    "image/webp" => raw.starts_with(b"RIFF") && raw.get(8..12) == Some(b"WEBP"),
                    "image/gif" => raw.starts_with(b"GIF87a") || raw.starts_with(b"GIF89a"),
                    _ => false,
                };
                if !valid {
                    return Err("Invalid or unsupported image".into());
                }
                input.push(match tool {
                    Codex => json!({"type":"image","url":format!("data:{mime};base64,{data}")}),
                    Claude => json!({"type":"image","source":{"type":"base64","media_type":mime,"data":data}}),
                    Agy => json!({"type":"image","mimeType":mime,"data":data}),
                });
            } else {
                let text = std::str::from_utf8(&raw).map_err(|_| "Only text and image files are supported")?;
                if text.contains('\0') {
                    return Err("Invalid text attachment".into());
                }
                input.push(content(&format!("Attached file: {name}\n{text}")));
            }
        }
    }
    if input.is_empty() {
        return Err("Missing message".into());
    }
    Ok(input)
}

impl Invocation {
    pub fn new(
        tool: ProviderId,
        id: Option<&str>,
        text: &str,
        settings: &RemoteSettings,
        body: &Value,
    ) -> Result<Self, String> {
        if text.contains('\0') || text.len() > 1024 * 1024 {
            return Err("Invalid prompt".into());
        }
        if let Some(id) = id {
            validate_id(id)?;
        }
        let model = option_str(body, "model")?;
        if model.as_ref().is_some_and(|s| {
            s.len() > 160
                || s.starts_with('-')
                || !s.bytes().all(|c| c.is_ascii_alphanumeric() || b"._:/-".contains(&c))
        }) {
            return Err("Invalid model ID".into());
        }
        let effort = option_str(body, "effort")?;
        let mut permission = option_str(body, "permission")?.unwrap_or_else(|| match tool {
            Claude => settings.claude_permission_mode.clone(),
            Codex => settings.codex_sandbox.clone(),
            Agy => settings.agy_mode.clone(),
        });
        let (efforts, modes) = choices(tool);
        if effort.as_deref().is_some_and(|s| !efforts.contains(&s)) || !modes.contains(&permission.as_str()) {
            return Err("Unsupported effort or permission".into());
        }
        let plan = match body.get("plan") {
            None | Some(Value::Null) => false,
            Some(Value::Bool(p)) => *p,
            _ => return Err("Invalid plan flag".into()),
        };
        if plan {
            permission = if tool == Codex { "read-only" } else { "plan" }.into();
        }
        let mut agy_options = VecDeque::new();
        let mut claude_id = None;
        let (adapter, args) = match tool {
            Codex => (
                "codex-app-server",
                vec!["app-server".into(), "--listen".into(), "stdio://".into()],
            ),
            Claude => {
                let mut args: Vec<String> = [
                    "-p",
                    "--verbose",
                    "--input-format",
                    "stream-json",
                    "--output-format",
                    "stream-json",
                    "--permission-prompt-tool",
                    "stdio",
                    "--include-partial-messages",
                ]
                .into_iter()
                .map(String::from)
                .collect();
                let sid = id.map(str::to_owned).unwrap_or_else(|| Uuid::new_v4().to_string());
                args.push(if id.is_some() { "--resume" } else { "--session-id" }.into());
                args.push(sid.clone());
                claude_id = Some(sid);
                if permission != "default" {
                    args.extend(["--permission-mode".into(), permission.clone()]);
                }
                if let Some(model) = &model {
                    args.extend(["--model".into(), model.clone()]);
                }
                if let Some(effort) = &effort {
                    args.extend(["--effort".into(), effort.clone()]);
                }
                ("claude-stream-json", args)
            }
            Agy => {
                if let Some(model) = &model {
                    agy_options.push_back(("model", model.clone()));
                }
                if let Some(effort) = &effort {
                    agy_options.push_back(("thought_level", effort.clone()));
                }
                agy_options.push_back(("mode", permission.clone()));
                ("agy-acp", vec!["acp".into(), "--disable-telemetry".into()])
            }
        };
        Ok(Self {
            args,
            adapter,
            model,
            resume: id.map(str::to_owned),
            text: text.to_owned(),
            tool,
            permission,
            plan,
            effort,
            input: input(tool, text, &body["attachments"])?,
            claude_id,
            agy_options,
            prompted: false,
            partial: false,
        })
    }

    pub fn commands(&self, msg: &Value) -> Option<Vec<String>> {
        let items = match self.tool {
            Claude if msg["type"] == "control_response" => &msg["response"]["response"]["commands"],
            Claude if msg["subtype"] == "init" => &msg["slash_commands"],
            Agy if msg["method"] == "session/update" => &msg["params"]["update"]["availableCommands"],
            _ => return None,
        };
        let mut names: Vec<_> = items
            .as_array()?
            .iter()
            .filter_map(|c| c.as_str().or(c["name"].as_str()))
            .map(|name| name.trim_start_matches('/'))
            .filter(|name| {
                !name.is_empty()
                    && name.len() <= 120
                    && name.bytes().all(|b| b.is_ascii_alphanumeric() || b"-_:".contains(&b))
            })
            .take(160)
            .map(str::to_owned)
            .collect();
        names.sort_unstable();
        names.dedup();
        (!names.is_empty()).then_some(names)
    }
    pub fn init(&self) -> Value {
        match self.tool {
            Codex => rpc(
                1,
                "initialize",
                json!({"clientInfo":{"name":"aiswitching","version":env!("CARGO_PKG_VERSION")},"capabilities":{"experimentalApi":true}}),
            ),
            Claude => json!({"type":"control_request","request_id":"init","request":{"subtype":"initialize"}}),
            Agy => rpc(1, "initialize", json!({"protocolVersion":1,"clientCapabilities":{}})),
        }
    }
    pub fn interrupt(&self, e: &Entry) -> Option<Value> {
        match self.tool {
            Codex if e.turn.is_some() => Some(rpc(
                11,
                "turn/interrupt",
                json!({"threadId":e.run.session_id,"turnId":e.turn}),
            )),
            Claude => Some(json!({"type":"control_request","request_id":"stop","request":{"subtype":"interrupt"}})),
            Agy if self.prompted => {
                Some(json!({"jsonrpc":"2.0","method":"session/cancel","params":{"sessionId":e.run.session_id}}))
            }
            _ => None,
        }
    }

    fn bind(&self, e: &mut Entry, id: Option<&str>) -> Result<(), String> {
        let id = id.ok_or("Provider did not return a session ID")?;
        validate_id(id)?;
        if e.run.session_id.as_deref().is_some_and(|old| old != id)
            || self.claude_id.as_deref().is_some_and(|expected| expected != id)
        {
            return Err("Provider returned a different session; refusing to switch threads".into());
        }
        e.run.session_id = Some(id.to_owned());
        Ok(())
    }
    pub fn event(&mut self, e: &mut Entry, msg: &Value) -> Result<bool, String> {
        if self.tool == Claude {
            return self.claude(e, msg);
        }
        if let Some(error) = msg.get("error").filter(|v| !v.is_null()) {
            let detail = safe_text(error["message"].as_str().unwrap_or("Provider RPC error"));
            if msg["id"] == 10 {
                e.run.can_steer = true;
                e.append(&format!("\nSteer rejected: {detail}\n"));
                return Ok(false);
            }
            return Err(detail);
        }
        if msg.get("method").is_some() && msg.get("id").is_some() {
            e.request(msg)?;
            return Ok(false);
        }
        match self.tool {
            Codex => self.codex(e, msg),
            Agy => self.agy(e, msg),
            _ => unreachable!(),
        }
    }

    fn codex(&mut self, e: &mut Entry, msg: &Value) -> Result<bool, String> {
        let r = &msg["result"];
        let p = &msg["params"];
        match msg["id"].as_u64() {
            Some(1) => {
                e.outbox.push_back(json!({"method":"initialized"}));
                let mut params = json!({"cwd":super::super::pty::shell_cwd(&e.run.cwd).unwrap_or_else(|_|e.run.cwd.clone()),"sandbox":self.permission,"approvalPolicy":"on-request","approvalsReviewer":"user"});
                if let Some(model) = &self.model {
                    params["model"] = json!(model)
                }
                let method = if let Some(id) = &self.resume {
                    params["threadId"] = json!(id);
                    params["excludeTurns"] = json!(true);
                    "thread/resume"
                } else {
                    params["ephemeral"] = json!(false);
                    "thread/start"
                };
                e.outbox.push_back(rpc(2, method, params));
            }
            Some(2) => {
                self.bind(e, r["thread"]["id"].as_str())?;
                if let Some(model) = r["model"].as_str() {
                    e.run.model = Some(model.into())
                }
                let mut params = json!({"threadId":e.run.session_id,"input":std::mem::take(&mut self.input)});
                if let Some(effort) = &self.effort {
                    params["effort"] = json!(effort)
                }
                if self.plan {
                    let model = e.run.model.as_ref().ok_or("No model for plan mode")?;
                    params["collaborationMode"] = json!({"mode":"plan","settings":{"model":model,"reasoning_effort":self.effort,"developer_instructions":null}});
                }
                e.outbox.push_back(rpc(3, "turn/start", params));
                self.prompted = true;
            }
            Some(3) => {
                e.turn = Some(r["turn"]["id"].as_str().ok_or("Missing turn ID")?.into());
                e.run.can_steer = true;
            }
            Some(10) => e.run.can_steer = true,
            _ => {
                if !self.prompted
                    || p.get("threadId")
                        .is_some_and(|t| t.as_str() != e.run.session_id.as_deref())
                {
                    return Ok(false);
                }
                if e.turn
                    .as_deref()
                    .zip(p["turnId"].as_str().or(p["turn"]["id"].as_str()))
                    .is_some_and(|(a, b)| a != b)
                {
                    return Ok(false);
                }
                match msg["method"].as_str().unwrap_or("") {
                    "item/agentMessage/delta" | "item/plan/delta" => {
                        if let Some(s) = p["delta"].as_str() {
                            e.append(s);
                            self.partial = true;
                        }
                    }
                    "item/completed" if matches!(p["item"]["type"].as_str(), Some("agentMessage" | "plan")) => {
                        if !self.partial {
                            if let Some(s) = p["item"]["text"].as_str() {
                                e.append(s)
                            }
                        }
                        self.partial = false;
                        e.append("\n");
                    }
                    "thread/tokenUsage/updated" => {
                        let u = &p["tokenUsage"];
                        let totals = &u["total"];
                        e.run.usage = Some(
                            json!({"input":totals["inputTokens"],"output":totals["outputTokens"],"total":totals["totalTokens"],
                            "context":u["modelContextWindow"],"used":u["last"]["totalTokens"]}),
                        );
                    }
                    "serverRequest/resolved" => e.forget_request(&p["requestId"]),
                    "turn/completed" => match p["turn"]["status"].as_str() {
                        Some("completed") => return Ok(true),
                        _ => {
                            return Err(safe_text(
                                p["turn"]["error"]["message"].as_str().unwrap_or("Turn interrupted"),
                            ));
                        }
                    },
                    "error" if p["willRetry"] == false => {
                        return Err(safe_text(p["error"]["message"].as_str().unwrap_or("Codex error")));
                    }
                    _ => {}
                }
            }
        }
        Ok(false)
    }

    fn agy(&mut self, e: &mut Entry, msg: &Value) -> Result<bool, String> {
        let r = &msg["result"];
        match msg["id"].as_u64() {
            Some(1) => {
                let mut params = json!({"cwd":super::super::pty::shell_cwd(&e.run.cwd).unwrap_or_else(|_|e.run.cwd.clone()),"mcpServers":[]});
                let method = if let Some(id) = &self.resume {
                    params["sessionId"] = json!(id);
                    if r["agentCapabilities"]["sessionCapabilities"].get("resume").is_some() {
                        "session/resume"
                    } else {
                        "session/load"
                    }
                } else {
                    "session/new"
                };
                e.outbox.push_back(rpc(2, method, params));
            }
            Some(2 | 3) => {
                if msg["id"] == 2 {
                    self.bind(e, r["sessionId"].as_str().or(self.resume.as_deref()))?
                }
                if let Some(model) = r["configOptions"]
                    .as_array()
                    .and_then(|list| list.iter().find(|x| x["id"] == "model"))
                    .and_then(|x| x["currentValue"].as_str())
                    .or(r["models"]["currentModelId"].as_str())
                {
                    e.run.model = Some(model.into());
                }
                if let Some((key, val)) = self.agy_options.pop_front() {
                    e.outbox.push_back(rpc(
                        3,
                        "session/set_config_option",
                        json!({"sessionId":e.run.session_id,"configId":key,"value":val}),
                    ));
                } else {
                    self.prompted = true;
                    e.outbox.push_back(rpc(
                        4,
                        "session/prompt",
                        json!({"sessionId":e.run.session_id,"prompt":std::mem::take(&mut self.input)}),
                    ));
                }
            }
            Some(4) => {
                let usage = &r["usage"];
                if usage.is_object() {
                    e.run.usage = Some(
                        json!({"input":usage["inputTokens"],"output":usage["outputTokens"],"total":usage["totalTokens"],"context":e.run.usage.as_ref().and_then(|x|x["context"].as_u64())}),
                    );
                }
                return match r["stopReason"].as_str() {
                    Some("end_turn") => Ok(true),
                    Some(reason) => Err(format!("Antigravity: {}", safe_text(reason))),
                    None => Err("Missing ACP stop reason".into()),
                };
            }
            _ if self.prompted
                && msg["method"] == "session/update"
                && msg["params"]["sessionId"].as_str() == e.run.session_id.as_deref() =>
            {
                let u = &msg["params"]["update"];
                match u["sessionUpdate"].as_str() {
                    Some("agent_message_chunk") => {
                        if let Some(s) = u["content"]["text"].as_str() {
                            e.append(s)
                        }
                    }
                    Some("usage_update") => e.run.usage = Some(json!({"used":u["used"],"context":u["size"]})),
                    _ => {}
                }
            }
            _ => {}
        }
        Ok(false)
    }
    fn claude(&mut self, e: &mut Entry, msg: &Value) -> Result<bool, String> {
        match msg["type"].as_str() {
            Some("control_response") if msg["response"]["request_id"] == "init" => {
                if msg["response"]["subtype"] != "success" {
                    return Err("Claude initialization failed".into());
                }
                self.bind(e, self.claude_id.as_deref())?;
                e.outbox.push_back(
                    json!({"type":"user","session_id":self.claude_id,"parent_tool_use_id":null,
                    "message":{"role":"user","content":std::mem::take(&mut self.input)}}),
                );
                self.prompted = true;
            }
            Some("control_request") => e.request(msg)?,
            Some("control_cancel_request") => e.forget_request(&msg["request_id"]),
            Some("system") if msg["subtype"] == "init" => {
                self.bind(e, msg["session_id"].as_str())?;
                if let Some(model) = msg["model"].as_str() {
                    e.run.model = Some(model.to_owned())
                }
            }
            Some("stream_event")
                if msg["parent_tool_use_id"].is_null() && msg["event"]["delta"]["type"] == "text_delta" =>
            {
                if let Some(text) = msg["event"]["delta"]["text"].as_str() {
                    e.append(text);
                    self.partial = true;
                }
            }
            Some("assistant") if msg["parent_tool_use_id"].is_null() => {
                if !self.partial {
                    for block in msg["message"]["content"].as_array().into_iter().flatten() {
                        if block["type"] == "text" {
                            if let Some(text) = block["text"].as_str() {
                                e.append(text)
                            }
                        }
                    }
                }
                self.partial = false;
            }
            Some("result") => {
                if let Some(id) = msg["session_id"].as_str() {
                    self.bind(e, Some(id))?
                }
                let u = &msg["usage"];
                let input = ["input_tokens", "cache_creation_input_tokens", "cache_read_input_tokens"]
                    .iter()
                    .fold(0u64, |sum, k| sum.saturating_add(u[*k].as_u64().unwrap_or(0)));
                let output = u["output_tokens"].as_u64().unwrap_or(0);
                let context = msg["modelUsage"]
                    .as_object()
                    .and_then(|m| m.values().next())
                    .and_then(|m| m["contextWindow"].as_u64());
                e.run.usage = Some(
                    json!({"input":input,"output":output,"total":input.saturating_add(output),"context":context}),
                );
                if msg["is_error"] == true || msg["subtype"] != "success" {
                    return Err(safe_text(
                        msg["result"]
                            .as_str()
                            .or(msg["errors"][0].as_str())
                            .unwrap_or("Claude failed"),
                    ));
                }
                if e.buffer.is_empty() {
                    if let Some(s) = msg["result"].as_str() {
                        e.append(s)
                    }
                }
                return Ok(true);
            }
            _ => {}
        }
        Ok(false)
    }
}

pub(super) fn safe_text(text: &str) -> String {
    sessions::redact(&text.chars().take(4096).collect::<String>())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fixture(tool: ProviderId, opts: Value) -> (Invocation, Entry) {
        let inv = Invocation::new(tool, None, "hello", &RemoteSettings::default(), &opts).unwrap();
        let entry = Entry {
            run: Run {
                id: Uuid::new_v4(),
                tool,
                session_id: None,
                instance: None,
                status: RunStatus::Running,
                reason: None,
                output: String::new(),
                exit_code: None,
                cwd: std::env::temp_dir(),
                model: None,
                adapter: inv.adapter.to_owned(),
                approval: None,
                can_steer: false,
                usage: None,
            },
            buffer: VecDeque::new(),
            remote: false, cancel: false,
            started: Instant::now(),
            requests: VecDeque::new(),
            outbox: VecDeque::new(),
            turn: None,
        };
        (inv, entry)
    }

    #[test]
    fn runner_reports_exact_live_session() {
        let root = crate::fsutil::TestDir::new();
        let control = process_tests::control(&root.0);
        let (_, mut entry) = fixture(Codex, Value::Null);
        let instance = Uuid::new_v4();
        entry.run.instance = Some(instance);
        entry.run.session_id = Some("one".into());
        entry.run.cwd = root.0.clone();
        let id = entry.run.id;
        control.registry.begin(&entry.run, "test");
        control.registry.record(&entry.run);
        control.state.lock().unwrap().entries.insert(id, entry);
        assert_eq!(control.running_sessions(), [(Codex, Some(instance), "one".into())].into());
        let mut rows = Vec::new();
        control.apply_running_sessions(&mut rows);
        assert_eq!(sessions::SessionCounts::of(&rows).working, 1);
        control.state.lock().unwrap().entries.get_mut(&id).unwrap().run.approval = Some(json!({"kind":"question"}));
        control.apply_running_sessions(&mut rows);
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].tab(), sessions::SessionTab::Waiting);
        control.state.lock().unwrap().entries.get_mut(&id).unwrap().run.status = RunStatus::Completed;
        assert!(control.running_sessions().is_empty());
    }

    #[test]
    fn restricted_chat_preserves_prompt_and_forces_plan_without_escalation() {
        use crate::remote::devices::Role;
        let prompt = "A **real** prompt\n  context: <example>  ";
        for role in [Role::Chat, Role::Operator] {
            for tool in [Claude, Codex, Agy] {
                let mut body = json!({"permission":"danger-full-access","force":true,"plan":false});
                role.constrain(&mut body);
                assert_eq!(body["force"], false);
                let inv = Invocation::new(tool, Some("existing"), prompt, &RemoteSettings::default(), &body).unwrap();
                assert_eq!(inv.input.len(), 1);
                assert_eq!(inv.input[0]["text"], prompt);
                assert_eq!(inv.resume.as_deref(), Some("existing"));
                assert_eq!(inv.permission, if tool == Codex { "read-only" } else { "plan" });
                assert!(!role.allows(&tiny_http::Method::Post, "/api/runs/id/approve"));
                assert_eq!(role.allows(&tiny_http::Method::Post, "/api/profiles/id/switch"), role == Role::Operator);
            }
        }
    }

    #[test]
    fn codex_persistent_thread_turn_stream_approval_and_steer() {
        let (mut inv, mut entry) = fixture(
            Codex,
            json!({"plan":true,"effort":"high","model":"test/model",
            "attachments":[{"name":"a.txt","mime":"text/plain","data":"aGk="},{"name":"a.png","mime":"image/png","data":"iVBORw0KGgo="}]}),
        );
        assert_eq!(inv.init()["method"], "initialize");
        inv.event(&mut entry, &json!({"id":1,"result":{}})).unwrap();
        let request = entry.outbox.pop_back().unwrap();
        assert_eq!(request["method"], "thread/start");
        assert_eq!(request["params"]["ephemeral"], false);
        assert_eq!(request["params"]["sandbox"], "read-only");
        inv.event(
            &mut entry,
            &json!({"id":2,"result":{"thread":{"id":"provider-id"},"model":"test/model"}}),
        )
        .unwrap();
        let turn = entry.outbox.pop_back().unwrap();
        assert_eq!(turn["params"]["input"][1]["text"], "Attached file: a.txt\nhi");
        assert_eq!(turn["params"]["input"][2]["type"], "image");
        assert_eq!(turn["params"]["collaborationMode"]["mode"], "plan");
        assert_eq!(turn["params"]["threadId"], "provider-id");
        inv.event(&mut entry, &json!({"id":3,"result":{"turn":{"id":"turn-1"}}}))
            .unwrap();
        inv.event(
            &mut entry,
            &json!({"method":"item/agentMessage/delta","params":{"threadId":"other","delta":"leak"}}),
        )
        .unwrap();
        inv.event(
            &mut entry,
            &json!({"method":"item/agentMessage/delta","params":{"threadId":"provider-id","delta":"hello"}}),
        )
        .unwrap();
        inv.event(
            &mut entry,
            &json!({"method":"item/completed","params":{"item":{"type":"agentMessage","text":"hello"}}}),
        )
        .unwrap();
        assert_eq!(SessionControl::snapshot(&entry).output, "hello\n");
        inv.event(&mut entry,&json!({"method":"item/commandExecution/requestApproval","id":3,"params":{"command":"cargo test","threadId":"provider-id","turnId":"turn-1"}})).unwrap();
        let key = entry.run.approval.as_ref().unwrap()["request_id"].clone();
        let id = entry.run.id;
        let root = crate::fsutil::TestDir::new();
        let c = super::super::process_tests::control(&root.0);
        c.state.lock().unwrap().entries.insert(id, entry);
        assert!(c.steer(id, "not yet").is_err());
        assert!(
            c.respond(id, &json!({"decision":"allow","request_id":"stale"}))
                .is_err()
        );
        let reply = json!({"decision":"allow","request_id":key});
        c.respond(id, &reply).unwrap();
        assert!(c.respond(id, &reply).is_err());
        c.steer(id, "instead").unwrap();
        let mut entry = c.state.lock().unwrap().entries.remove(&id).unwrap();
        let steer = entry.outbox.pop_back().unwrap();
        assert_eq!(steer["method"], "turn/steer");
        assert_eq!(steer["params"]["expectedTurnId"], "turn-1");
        let approval = entry.outbox.pop_back().unwrap();
        assert_eq!(approval["result"]["decision"], "accept");
        assert_eq!(approval["id"], 3);
        assert_eq!(inv.interrupt(&entry).unwrap()["method"], "turn/interrupt");
        assert!(
            inv.event(
                &mut entry,
                &json!({"method":"turn/completed","params":{"turn":{"status":"completed"}}})
            )
            .unwrap()
        );
    }

    #[test]
    fn claude_allocates_id_and_uses_stdio_for_questions() {
        let (mut inv, mut e) = fixture(Claude, json!({"model":"sonnet","plan":true}));
        let id = inv.claude_id.clone().unwrap();
        assert!(Uuid::parse_str(&id).is_ok());
        assert!(inv.args.iter().any(|x| x == "--session-id"));
        inv.event(
            &mut e,
            &json!({"type":"control_response","response":{"request_id":"init","subtype":"success"}}),
        )
        .unwrap();
        assert_eq!(e.run.session_id.as_ref(), Some(&id));
        assert_eq!(e.outbox.pop_back().unwrap()["message"]["content"][0]["text"], "hello");
        inv.event(&mut e,&json!({"type":"control_request","request_id":"question","request":{"subtype":"can_use_tool",
            "tool_name":"AskUserQuestion","input":{"questions":[{"question":"Which?","options":[{"label":"A"}]}]}}})).unwrap();
        let key = e.run.approval.as_ref().unwrap()["request_id"].clone();
        e.answer(&json!({"request_id":key,"decision":"allow","answers":{"Which?":"A"}}))
            .unwrap();
        let answer = e.outbox.pop_back().unwrap();
        assert_eq!(answer["response"]["response"]["updatedInput"]["answers"]["Which?"], "A");
        inv.event(
            &mut e,
            &json!({"type":"stream_event","event":{"delta":{"type":"text_delta","text":"hello"}}}),
        )
        .unwrap();
        inv.event(
            &mut e,
            &json!({"type":"assistant","message":{"content":[{"type":"text","text":"hello"}]}}),
        )
        .unwrap();
        assert!(inv.event(&mut e,&json!({"type":"result","subtype":"success","result":"hello","usage":{"input_tokens":5,"output_tokens":1}})).unwrap());
        assert_eq!(SessionControl::snapshot(&e).output, "hello");
        assert_eq!(e.run.usage.unwrap()["total"], 6);
    }

    #[test]
    fn agy_acp_persists_session_and_restricts_approval_to_once() {
        let (mut inv, mut e) = fixture(Agy, json!({"model":"m","effort":"high","plan":true}));
        inv.event(&mut e, &json!({"id":1,"result":{}})).unwrap();
        assert_eq!(e.outbox.pop_back().unwrap()["method"], "session/new");
        inv.event(&mut e, &json!({"id":2,"result":{"sessionId":"native"}}))
            .unwrap();
        for key in ["model", "thought_level", "mode"] {
            assert_eq!(e.outbox.pop_back().unwrap()["params"]["configId"], key);
            inv.event(&mut e, &json!({"id":3,"result":{}})).unwrap();
        }
        let prompt = e.outbox.pop_back().unwrap();
        assert_eq!(prompt["params"]["sessionId"], "native");
        inv.event(&mut e,&json!({"method":"session/request_permission","id":"ask","params":{"sessionId":"native","toolCall":{"title":"test"},
            "options":[{"optionId":"never","kind":"allow_always"},{"optionId":"ok","kind":"allow_once"}]}})).unwrap();
        let key = e.run.approval.as_ref().unwrap()["request_id"].clone();
        assert!(e.answer(&json!({"request_id":key,"decision":"session"})).is_err());
        e.answer(&json!({"request_id":key,"decision":"allow"})).unwrap();
        assert_eq!(e.outbox.pop_back().unwrap()["result"]["outcome"]["optionId"], "ok");
        inv.event(&mut e,&json!({"method":"session/update","params":{"sessionId":"native","update":{"sessionUpdate":"agent_message_chunk","content":{"text":"answer"}}}})).unwrap();
        assert_eq!(SessionControl::snapshot(&e).output, "answer");
        assert_eq!(inv.interrupt(&e).unwrap()["method"], "session/cancel");
        assert!(
            inv.event(&mut e, &json!({"id":4,"result":{"stopReason":"end_turn"}}))
                .unwrap()
        );
    }

    #[test]
    fn no_replay_or_cross_thread_on_resume_mismatch() {
        let (mut inv, mut e) = fixture(Codex, json!({}));
        inv.resume = Some("existing".into());
        e.run.session_id = inv.resume.clone();
        inv.event(&mut e, &json!({"id":1,"result":{}})).unwrap();
        assert_eq!(e.outbox.pop_back().unwrap()["method"], "thread/resume");
        assert!(
            inv.event(&mut e, &json!({"id":2,"result":{"thread":{"id":"wrong"}}}))
                .is_err()
        );
        assert_eq!(e.run.session_id.as_deref(), Some("existing"));
        assert!(!inv.prompted);
        for opts in [
            json!({"model":"cmd & unsafe"}),
            json!({"effort":"unsupported"}),
            json!({"permission":"yes"}),
            json!({"attachments":[{"name":"a.png","data":"AAAA","mime":"image/png"}]}),
            json!({"attachments":[{"name":"a.txt","data":"!"}]}),
        ] {
            assert!(Invocation::new(Codex, None, "hello", &RemoteSettings::default(), &opts).is_err())
        }
    }
}
