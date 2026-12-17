use super::*;
use native::safe_text;

pub(super) struct Request {
    id: Value,
    method: String,
    params: Value,
    view: Value,
}

fn option(params: &Value, kind: &str) -> Option<String> {
    params["options"].as_array()?.iter().find(|x| x["kind"] == kind)?["optionId"]
        .as_str()
        .map(str::to_owned)
}

impl Entry {
    pub(super) fn request(&mut self, msg: &Value) -> Result<(), String> {
        let claude = msg["type"] == "control_request";
        let (id, method, p) = if claude {
            (
                &msg["request_id"],
                msg["request"]["subtype"].as_str().unwrap_or(""),
                &msg["request"],
            )
        } else {
            (&msg["id"], msg["method"].as_str().unwrap_or(""), &msg["params"])
        };
        if !(id.is_string() || id.is_number())
            || self.requests.len() >= 16
            || self.requests.iter().any(|q| q.id == *id)
        {
            return Err("Invalid or excessive provider requests".into());
        }
        let mut allow_session = false;
        let mut questions = Vec::new();
        let (title, detail) = match method {
            "item/commandExecution/requestApproval" => {
                allow_session = true;
                (
                    "Run command",
                    format!(
                        "{}\n{}\n{}",
                        p["cwd"].as_str().unwrap_or(""),
                        p["command"].as_str().unwrap_or(""),
                        p["reason"].as_str().unwrap_or("")
                    ),
                )
            }
            "item/fileChange/requestApproval" => {
                allow_session = true;
                (
                    "Apply changes",
                    format!(
                        "{}\n{}",
                        p["grantRoot"].as_str().unwrap_or(""),
                        p["reason"].as_str().unwrap_or("")
                    ),
                )
            }
            "item/permissions/requestApproval" => {
                allow_session = true;
                (
                    "Additional permissions",
                    format!("{}\n{}", p["reason"].as_str().unwrap_or(""), p["permissions"]),
                )
            }
            "item/tool/requestUserInput" | "can_use_tool"
                if method == "item/tool/requestUserInput" || p["tool_name"] == "AskUserQuestion" =>
            {
                let raw = if claude {
                    &p["input"]["questions"]
                } else {
                    &p["questions"]
                };
                for q in raw.as_array().ok_or("Missing questions")? {
                    let text = q["question"].as_str().ok_or("Invalid question")?;
                    let key = q["id"].as_str().unwrap_or(text);
                    if q["isSecret"] == true {
                        return Err("Secret input requires the local terminal".into());
                    }
                    let choices: Vec<_> = q["options"]
                        .as_array()
                        .into_iter()
                        .flatten()
                        .filter_map(|v| v["label"].as_str())
                        .map(safe_text)
                        .collect();
                    questions.push(json!({"id":key,"question":safe_text(text),"options":choices}));
                }
                ("Question", String::new())
            }
            "can_use_tool" if claude => (p["tool_name"].as_str().unwrap_or("Claude tool"), p["input"].to_string()),
            "session/request_permission" => (
                p["toolCall"]["title"].as_str().unwrap_or("Antigravity tool"),
                p["toolCall"]["rawInput"].to_string(),
            ),
            _ => {
                let deny = if claude {
                    json!({"type":"control_response","response":{"subtype":"error","request_id":id,"error":"Unsupported host request"}})
                } else {
                    json!({"jsonrpc":"2.0","id":id,"error":{"code":-32601,"message":"Unsupported host request"}})
                };
                self.outbox.push_back(deny);
                return Ok(());
            }
        };
        let view = json!({"request_id":Uuid::new_v4(),"kind":if questions.is_empty() {"approval"} else {"question"},
            "title":safe_text(title),"detail":safe_text(&detail),"questions":questions,"allow_session":allow_session});
        if self.requests.is_empty() {
            self.run.approval = Some(view.clone())
        }
        self.requests.push_back(Request {
            id: id.clone(),
            method: method.to_owned(),
            params: p.clone(),
            view,
        });
        Ok(())
    }

    pub(super) fn forget_request(&mut self, id: &Value) {
        self.requests.retain(|q| q.id != *id);
        self.run.approval = self.requests.front().map(|q| q.view.clone());
    }

    pub(super) fn answer(&mut self, body: &Value) -> Result<(), String> {
        let q = self.requests.front().ok_or("No pending question")?;
        if q.view["request_id"] != body["request_id"] || self.cancel || self.outbox.len() >= 8 {
            return Err("Stale approval".into());
        }
        let decision = body["decision"].as_str().ok_or("Decision required")?;
        let allowed = match decision {
            "allow" => true,
            "deny" => false,
            "session" if q.view["allow_session"] == true => true,
            _ => return Err("Invalid decision".into()),
        };
        let mut answers = json!({});
        if allowed {
            for item in q.view["questions"].as_array().into_iter().flatten() {
                let key = item["id"].as_str().ok_or("Missing question ID")?;
                let text = body["answers"][key]
                    .as_str()
                    .filter(|s| !s.trim().is_empty() && s.len() <= 8192 && !s.contains('\0'))
                    .ok_or("Missing or invalid answer")?;
                answers[key] = if q.method == "can_use_tool" {
                    json!(text)
                } else {
                    json!({"answers":[text]})
                };
            }
        }
        let p = &q.params;
        let result = match q.method.as_str() {
            "item/commandExecution/requestApproval" | "item/fileChange/requestApproval" => {
                json!({"decision":match decision {"allow"=>"accept","session"=>"acceptForSession",_=>"decline"}})
            }
            "item/permissions/requestApproval" => {
                let mut permissions = json!({});
                if allowed {
                    for k in ["network", "fileSystem"] {
                        if !p["permissions"][k].is_null() {
                            permissions[k] = p["permissions"][k].clone();
                        }
                    }
                }
                json!({"permissions":permissions,"scope":if decision=="session"{"session"}else{"turn"}})
            }
            "item/tool/requestUserInput" => json!({"answers":answers}),
            "can_use_tool" if allowed => {
                let mut input = p["input"].clone();
                if p["tool_name"] == "AskUserQuestion" {
                    input["answers"] = answers
                }
                json!({"behavior":"allow","updatedInput":input})
            }
            "can_use_tool" => json!({"behavior":"deny","message":"Declined by user"}),
            "session/request_permission" => {
                let chosen = option(p, if allowed { "allow_once" } else { "reject_once" });
                if let Some(option_id) = chosen {
                    json!({"outcome":{"outcome":"selected","optionId":option_id}})
                } else if allowed {
                    return Err("Provider does not offer one-time approval".into());
                } else {
                    json!({"outcome":{"outcome":"cancelled"}})
                }
            }
            _ => return Err("Unknown request".into()),
        };
        self.outbox.push_back(if q.method == "can_use_tool" {
            json!({"type":"control_response","response":{"subtype":"success","request_id":q.id,"response":result}})
        } else {
            json!({"jsonrpc":"2.0","id":q.id,"result":result})
        });
        self.requests.pop_front();
        self.run.approval = self.requests.front().map(|q| q.view.clone());
        Ok(())
    }
}

impl SessionControl {
    pub fn respond(&self, id: Uuid, body: &Value) -> Result<(), String> {
        self.state
            .lock()
            .unwrap()
            .entries
            .get_mut(&id)
            .ok_or("Run unavailable")?
            .answer(body)
    }
}
