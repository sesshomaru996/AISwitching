use crate::{
    AppPaths, jobs, logs,
    providers::ProviderId,
    quota::{QuotaState, WindowKind, cache},
    settings,
    store::Vault,
};
use serde_json::{Value, json};
use std::{
    io::{self, BufRead, Read, Write},
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering},
    },
};

const LIMIT: u64 = 1024 * 1024;
const VERSIONS: [&str; 4] = ["2024-11-05", "2025-03-26", "2025-06-18", "2025-11-25"];

fn tools() -> Value {
    let id = json!({"type":"string","format":"uuid"});
    let mut list = json!([
        {"name":"quota","description":"Cached remaining quota (* active), resets UTC and cooldown.","inputSchema":{"properties":{"tool":{"enum":["codex","claude","agy"]}}}},
        {"name":"delegate","description":"Start a sandboxed task in an allowed Git folder. Costs quota. Returns job id.","inputSchema":{"required":["agent","folder","task"],"properties":{"agent":{"enum":["codex","agy"]},"folder":{"type":"string"},"task":{"type":"string"},"mode":{"enum":["read","write"],"default":"read"},"timeout_minutes":{"type":"integer","minimum":1,"maximum":240,"default":40},"label":{"type":"string"}}}},
        {"name":"job","description":"Last 10 jobs or status and final answer. Optionally wait for change.","inputSchema":{"properties":{"id":id,"wait_seconds":{"type":"integer","minimum":0,"maximum":50}}}},
        {"name":"stop_job","description":"Stop a delegated job. Edits remain.","inputSchema":{"required":["id"],"properties":{"id":id}}}
    ]);
    for tool in list.as_array_mut().unwrap() {
        let read = matches!(tool["name"].as_str(), Some("quota" | "job"));
        tool["annotations"] = json!({"readOnlyHint":read,"destructiveHint":!read,"openWorldHint":tool["name"]=="delegate"});
        tool["inputSchema"]["type"] = json!("object");
        tool["inputSchema"]["additionalProperties"] = json!(false);
    }
    json!({"tools":list})
}

fn quota(
    paths: &AppPaths,
    filter: Option<ProviderId>,
    config: &settings::AppSettings,
) -> anyhow::Result<String> {
    use ProviderId::*;
    let vault = Vault::metadata(paths.vault_root.clone())?;
    let cache = cache::QuotaCache::load(&paths.vault_root)?;
    let now = chrono::Utc::now();
    let jobs = jobs::recent(&paths.user_home);
    let mut lines = vec!["*active / UTC".to_owned()];
    for pid in [Codex, Claude, Agy] {
        if filter.is_some_and(|p| p != pid) {
            continue;
        }
        let mut header = pid.display_name().to_owned();
        if let Some(time) = jobs::cooldown(&jobs, pid) {
            header.push_str(&format!(" cooldown {}", time.format("%m-%d %H:%M")))
        }
        lines.push(header);
        let mut profiles: Vec<_> = vault
            .profiles()
            .iter()
            .filter(|p| p.provider == pid && !config.archived.contains(&p.id))
            .collect();
        let active = vault.active(pid);
        profiles.sort_by_key(|p| Some(p.id) != active);
        for (i, p) in profiles.iter().enumerate() {
            let name = p.display_name();
            let alias = format!("Account {}", i + 1);
            let name = if config.privacy {
                alias
            } else if name.contains('@') {
                format!(
                    "{}•••@…",
                    name.chars()
                        .next()
                        .filter(|c| c.is_alphanumeric())
                        .unwrap_or('•')
                )
            } else if name.len() > 48
                // Default API names carry the end of the key.
                || name.contains([':', '/', '\\', '•'])
                || name.parse::<uuid::Uuid>().is_ok()
                || logs::mask_secrets(name) != name
                || name.split_whitespace().any(|w| w.len() > 24)
            {
                alias
            } else {
                name.replace(['\n', '\r'], " ")
            };
            let mut line = format!("{}{name}", if active == Some(p.id) { "*" } else { " " });
            if let Some(e) = cache.get(pid, p.id) {
                let r = &e.report;
                for w in r.state.counted_windows() {
                    let k = match w.kind() {
                        WindowKind::FiveHour => "5h",
                        WindowKind::Weekly => "7d",
                        _ => continue,
                    };
                    let reset = w
                        .reset_at
                        .map(|x| x.format("%m-%d %H:%M").to_string())
                        .unwrap_or("?".into());
                    line.push_str(&format!(" {k} {:.0}%@{reset}", w.remaining_percent));
                }
                line.push_str(&format!(" {}m", (now - r.fetched_at).num_minutes().max(0)));
                if cache::stale(r, now)
                    || e.error.is_some()
                    || !matches!(r.state, QuotaState::Ok { .. })
                {
                    line.push_str(" stale")
                }
                line.push_str(match &e.error.as_ref().unwrap_or(r).state {
                    QuotaState::Ok { .. } => "",
                    QuotaState::RateLimited(_) => " rate_limit",
                    QuotaState::Warning(_) => " warning",
                    QuotaState::Message(_) => " unavailable",
                    QuotaState::Error(_) => " error",
                });
            } else {
                line.push_str(" unknown stale")
            }
            lines.push(line)
        }
    }
    Ok(lines.join("\n"))
}

fn result(text: String, error: bool) -> Value {
    let mut v = json!({"content":[{"type":"text","text":text}],"isError":error});
    if !error && text.len() < 750 {
        v["structuredContent"] = serde_json::from_str::<Value>(&text)
            .ok()
            .filter(Value::is_object)
            .unwrap_or_else(|| json!({"text":text}));
    }
    v
}
fn call(params: Value, cancel: &AtomicBool) -> Option<Value> {
    let name = params.get("name")?.as_str()?;
    let args = params.get("arguments").cloned().unwrap_or(json!({}));
    let schema = tools();
    let schema = &schema["tools"]
        .as_array()?
        .iter()
        .find(|t| t["name"] == name)?["inputSchema"];
    for (key, value) in args.as_object()? {
        let rule = schema["properties"].get(key)?;
        if let Some(values) = rule["enum"].as_array() {
            if !values.contains(value) {
                return None;
            }
        } else if rule["type"] == "integer" {
            if !(rule["minimum"].as_u64()?..=rule["maximum"].as_u64()?).contains(&value.as_u64()?) {
                return None;
            }
        } else {
            value.as_str()?;
        }
    }
    let paths = AppPaths::from_env();
    let Ok(config) = settings::read_settings(&paths.vault_root) else {
        return Some(result("Settings unavailable".into(), true));
    };
    let id = match args.get("id") {
        Some(s) => Some(s.as_str()?.parse().ok()?),
        None => None,
    };
    let out = match name {
        "quota" => quota(
            &paths,
            serde_json::from_value(args["tool"].clone()).ok(),
            &config,
        )
        .map_err(|_| "Quota cache unavailable"),
        "delegate" => jobs::delegate(
            &paths,
            serde_json::from_value(args).ok()?,
            &config.handoff,
            cancel,
        ),
        "job" => jobs::query(
            &paths,
            id,
            args["wait_seconds"].as_u64().unwrap_or(0),
            cancel,
            config.privacy,
        ),
        "stop_job" => jobs::stop(&paths.user_home, id?),
        _ => return None,
    };
    Some(match out {
        Ok(s) => result(s, false),
        Err(e) => result(e.into(), true),
    })
}
fn send(id: Value, response: Result<Value, (i32, &str)>) {
    let message = match response {
        Ok(r) => json!({"jsonrpc":"2.0","id":id,"result":r}),
        Err((code, msg)) => json!({"jsonrpc":"2.0","id":id,"error":{"code":code,"message":msg}}),
    };
    let mut out = io::stdout().lock();
    if writeln!(out, "{message}")
        .and_then(|_| out.flush())
        .is_err()
    {
        std::process::exit(0)
    }
}
pub fn serve() {
    let calls = Arc::new(Mutex::new(std::collections::HashMap::<
        String,
        Arc<AtomicBool>,
    >::new()));
    let mut input = io::stdin().lock();
    let mut line = Vec::new();
    let invalid = (-32602, "Invalid params");
    loop {
        line.clear();
        match input.by_ref().take(LIMIT + 1).read_until(b'\n', &mut line) {
            Ok(0) | Err(_) => break,
            _ => {}
        }
        if line.len() > LIMIT as usize && line.last() != Some(&b'\n') {
            send(Value::Null, Err((-32700, "Line too long")));
            if input.skip_until(b'\n').is_err() {
                break;
            }
            continue;
        }
        let Ok(msg) = serde_json::from_slice::<Value>(&line) else {
            send(Value::Null, Err((-32700, "Parse error")));
            continue;
        };
        let id = msg["id"].clone();
        if msg["jsonrpc"] != "2.0"
            || !msg["method"].is_string()
            || !(id.is_number() || id.is_string() || id.is_null())
        {
            send(Value::Null, Err((-32600, "Invalid Request")));
            continue;
        }
        let method = msg["method"].as_str().unwrap();
        let params = msg.get("params").cloned().unwrap_or(json!({}));
        if msg.get("id").is_none() {
            if method == "notifications/cancelled"
                && let Some(c) = calls.lock().unwrap().get(&params["requestId"].to_string())
            {
                c.store(true, Ordering::Relaxed)
            }
            continue;
        }
        if !params.is_object() {
            send(id, Err(invalid));
            continue;
        }
        let response = match method {
            "initialize" => params["protocolVersion"]
                .as_str()
                .map(|requested| {
                    let version = if VERSIONS.contains(&requested) {
                        requested
                    } else {
                        VERSIONS[3]
                    };
                    json!({
                        "protocolVersion":version,
                        "capabilities":{"tools":{}},
                        "serverInfo":{"name":"ai-center","version":env!("CARGO_PKG_VERSION")}
                    })
                })
                .ok_or(invalid),
            "ping" => Ok(json!({})),
            "tools/list" if params.get("cursor").is_some_and(|v| !v.is_string()) => Err(invalid),
            "tools/list" => Ok(tools()),
            "tools/call" => {
                let key = id.to_string();
                let cancel = Arc::new(AtomicBool::new(false));
                let calls = calls.clone();
                {
                    let mut pending = calls.lock().unwrap();
                    if pending.contains_key(&key) {
                        send(id, Err(invalid));
                        continue;
                    }
                    if pending.len() >= 32 {
                        send(id, Ok(result("Busy".into(), true)));
                        continue;
                    }
                    pending.insert(key.clone(), cancel.clone());
                }
                std::thread::spawn(move || {
                    let answer = call(params, &cancel).ok_or(invalid);
                    calls.lock().unwrap().remove(&key);
                    if !cancel.load(Ordering::Relaxed) {
                        send(id, answer)
                    }
                });
                continue;
            }
            _ => Err((-32601, "Method not found")),
        };
        send(id, response)
    }
}
