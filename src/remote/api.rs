use std::{net::SocketAddr, sync::{Arc, Mutex, atomic::{AtomicBool, Ordering}}, thread::{self, JoinHandle}, time::{Duration, Instant}};
use tiny_http::{Header, Method, Request, Response, Server};
use crate::sessions::SessionSummary;
use serde_json::{Value, json};
use uuid::Uuid;

use super::SessionControl;

pub struct RemoteServer {
    stop: Arc<AtomicBool>,
    threads: Vec<JoinHandle<()>>,
    pub address: SocketAddr,
    terminal_link: Arc<Mutex<Option<TerminalLink>>>,
}

struct TerminalLink {
    id: Uuid,
    created: Instant,
    session: SessionSummary,
    draft: String,
}

impl RemoteServer {
    pub fn start(address: &str, token: String, control: Arc<SessionControl>) -> Result<Self, String> {
        if token.is_empty() { return Err("empty remote token".into()); }
        let server = Arc::new(Server::http(address).map_err(|e| e.to_string())?);
        let address = server.server_addr().to_ip().ok_or("not an IP socket")?;
        let stop = Arc::new(AtomicBool::new(false));
        let failures = Arc::new(Mutex::new(super::auth::Failures::default()));
        let terminal_link = Arc::new(Mutex::new(None));
        let mut threads = Vec::new();
        for _ in 0..4 {
            let (server, stop, control, failures, token) = (server.clone(), stop.clone(), control.clone(), failures.clone(), token.clone());
            let link = terminal_link.clone();
            threads.push(thread::spawn(move || {
                while !stop.load(Ordering::Relaxed) {
                    if let Ok(Some(request)) = server.recv_timeout(Duration::from_millis(200)) {
                        handle(request, &token, &control, &failures, stop.clone(), &link);
                    }
                }
            }));
        }
        Ok(Self { stop, threads, address, terminal_link })
    }

    pub fn terminal_url(&self, token: &str, session: &SessionSummary, draft: &str) -> String {
        let id = Uuid::new_v4();
        *self.terminal_link.lock().unwrap() = Some(TerminalLink {
            id, created: Instant::now(), session: session.clone(), draft: draft.into(),
        });
        let mut addr = self.address;
        if addr.ip().is_unspecified() {
            addr.set_ip(if addr.is_ipv4() { std::net::Ipv4Addr::LOCALHOST.into() } else { std::net::Ipv6Addr::LOCALHOST.into() });
        }
        format!("http://{addr}/terminal?token={token}#ticket={id}")
    }
}
impl Drop for RemoteServer {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        for thread in self.threads.drain(..) { let _ = thread.join(); }
    }
}

fn decode(input: &str) -> Option<String> {
    let mut out = Vec::new();
    let mut bytes = input.bytes();
    while let Some(byte) = bytes.next() {
        match byte {
            b'%' => {
                let hex = [bytes.next()?, bytes.next()?];
                out.push(u8::from_str_radix(std::str::from_utf8(&hex).ok()?, 16).ok()?);
            }
            b'+' => out.push(b' '),
            _ => out.push(byte),
        }
    }
    String::from_utf8(out).ok()
}
fn param<'a>(query: &'a str, key: &str) -> Option<&'a str> {
    query.split('&').filter_map(|p| p.split_once('=')).find_map(|(k, v)| (k == key).then_some(v))
}
fn header(request: &Request, name: &'static str) -> Option<String> {
    request.headers().iter().find(|h| h.field.equiv(name)).map(|h| h.value.as_str().to_owned())
}
fn respond(request: Request, status: u16, content_type: &str, body: String, extra: &[(&str, &str)]) {
    let mut response = Response::from_string(body).with_status_code(status)
        .with_header(Header::from_bytes("Content-Type", content_type).unwrap())
        .with_header(Header::from_bytes("Cache-Control", "no-store").unwrap());
    for (name, value) in extra { response.add_header(Header::from_bytes(*name, *value).unwrap()); }
    let _ = request.respond(response);
}
fn handle(mut request: Request, token: &str, control: &SessionControl, failures: &Mutex<super::auth::Failures>, stop: Arc<AtomicBool>, terminal_link: &Mutex<Option<TerminalLink>>) {
    let url = request.url().to_owned();
    let (path, query) = url.split_once('?').unwrap_or((&url, ""));
    let method = request.method().clone();
    let login_token = if method == Method::Post && path == "/login" {
        let mut body = String::new();
        let _ = std::io::Read::read_to_string(&mut std::io::Read::take(request.as_reader(), 4096), &mut body);
        param(&body, "token").and_then(decode)
    } else if method == Method::Get && matches!(path, "/" | "/terminal") {
        param(query, "token").and_then(decode)
    } else { None };
    if let Some(candidate) = login_token {
        if super::auth::constant_time_eq(&candidate, token) {
            let cookie = format!("aisw_token={token}; HttpOnly; SameSite=Strict; Max-Age=2592000; Path=/");
            let target = if path == "/terminal" { path } else { "/" };
            respond(request, 303, "text/plain", String::new(), &[("Set-Cookie", &cookie), ("Location", target), ("Referrer-Policy", "no-referrer")]);
            return;
        }
        reject(request, failures);
        return;
    }
    if method == Method::Get && path == "/login" {
        respond(request, 200, "text/html; charset=utf-8", "<form method=post><input name=token type=password required><button>Login</button></form>".into(), &[]);
        return;
    }
    if path.starts_with("/api/") {
        let authorization = header(&request, "Authorization");
        let cookie = header(&request, "Cookie");
        let candidate = super::auth::token_from_headers(authorization.as_deref(), cookie.as_deref());
        if !candidate.is_some_and(|candidate| super::auth::constant_time_eq(candidate, token)) {
            reject(request, failures);
            return;
        }
        control.last_request.store(std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap_or_default().as_secs(), Ordering::Relaxed);
        if path == "/api/pty" || path.starts_with("/api/pty/") {
            pty_api(request, path, control, stop, terminal_link);
            return;
        }
        if method == Method::Get && path.ends_with("/stream") {
            let session = path.strip_prefix("/api/sessions/").and_then(|p| p.strip_suffix("/stream")).and_then(|key| find_session(control, key));
            let run = path.strip_prefix("/api/runs/").and_then(|p| p.strip_suffix("/stream")).and_then(|id| uuid::Uuid::parse_str(id).ok()).filter(|id| control.get_run(*id).is_some());
            if session.is_some() || run.is_some() {
                let stream = EventStream { control: control.clone(), stop, session, run, previous: String::new(), pending: std::io::Cursor::new(Vec::new()) };
                stream.control.clients.fetch_add(1, Ordering::Relaxed);
                thread::spawn(move || { let _ = stream.serve(request); });
                return;
            }
        }
        if method == Method::Get && ["/api/overview", "/api/profiles", "/api/settings", "/api/stats"].contains(&path) {
            let snapshot = control.desktop.snapshot.read().unwrap();
            let key = path.trim_start_matches("/api/");
            if let Some(value) = snapshot.get(key) { json(request, 200, value.clone()); }
            else { json(request, 503, serde_json::json!({"error":"desktop state unavailable"})); }
            return;
        }
        let command = if method == Method::Post && path == "/api/quota/check" {
            Some(super::desktop::Command::Quota(read_json(&mut request)))
        } else if method == Method::Put && path == "/api/settings" {
            Some(super::desktop::Command::Settings(read_json(&mut request)))
        } else if method == Method::Post && path.starts_with("/api/profiles/") && path.ends_with("/switch") {
            let id = path.trim_start_matches("/api/profiles/").trim_end_matches("/switch");
            match uuid::Uuid::parse_str(id) {
                Ok(id) => Some(super::desktop::Command::Switch(id, read_json(&mut request))),
                Err(_) => { json(request, 400, serde_json::json!({"error":"invalid profile id"})); return; }
            }
        } else { None };
        if let Some(command) = command {
            let (tx, rx) = std::sync::mpsc::channel();
            control.desktop.commands.lock().unwrap().push((command, tx));
            match rx.recv_timeout(Duration::from_secs(5)) {
                Ok((status, body)) => json(request, status, body),
                Err(_) => json(request, 503, serde_json::json!({"error":"desktop unavailable"})),
            }
            return;
        }
        if method == Method::Get && path == "/api/status" {
            let search = crate::login::CliSearchEnv::from_system();
            let providers = serde_json::json!({"claude": crate::login::find_claude_cli(&search).is_some(), "codex": crate::login::find_codex_cli(&search).is_some(), "agy": search.path_dirs.iter().any(|p| p.join("agy.exe").is_file())});
            use crate::i18n::t;
            let terminal = json!({
                "open": t("terminal.open"), "slash": t("desktop.slash"), "in_use": t("terminal.in_use"),
                "close": t("terminal.close"), "ended": t("terminal.ended"), "disconnected": t("terminal.disconnected"),
                "cdn_error": t("terminal.cdn_error"), "missing": t("terminal.missing"), "list": t("terminal.list"),
                "title": t("terminal.title"), "type": t("terminal.type"), "connecting": t("terminal.connecting"),
            });
            json(request, 200, json!({"version": env!("CARGO_PKG_VERSION"), "providers": providers, "active_profiles": *control.status.read().unwrap(), "terminal": terminal}));
            return;
        }
        if method == Method::Post && path == "/api/sessions/new" {
            let body = read_json(&mut request);
            let tool = body.get("tool").and_then(|v| v.as_str()).and_then(parse_tool);
            let cwd = body.get("cwd").and_then(|v| v.as_str());
            let prompt = body.get("text").and_then(|v| v.as_str());
            if let (Some(tool), Some(cwd), Some(prompt)) = (tool, cwd, prompt) {
                match control.submit_new(tool, None, std::path::Path::new(cwd), prompt, &control.settings.read().unwrap()) {
                    Ok(id) => json(request, 200, serde_json::json!({"run_id": id})),
                    Err(error) if error == super::runner::PTY_COMMAND => json(request, 409, json!({"code":"terminal_required", "error":crate::i18n::t("desktop.slash")})),
                    Err(error) => json(request, 409, serde_json::json!({"error": error})),
                }
            } else { json(request, 400, serde_json::json!({"error":"invalid request"})); }
            return;
        }
        if path.starts_with("/api/runs/") {
            let suffix = path.trim_start_matches("/api/runs/");
            let (id, action) = suffix.split_once('/').unwrap_or((suffix, ""));
            if let Ok(id) = uuid::Uuid::parse_str(id) {
                if method == Method::Get && action.is_empty() {
                    if let Some(run) = control.get_run(id) { json(request, 200, run_json(&run)); return; }
                } else if method == Method::Post && action == "cancel" {
                    let status = if control.cancel(id) { 200 } else { 409 };
                    json(request, status, serde_json::json!({"cancelled": status == 200})); return;
                }
            }
        }
        if method == Method::Post && path.starts_with("/api/sessions/") && path.ends_with("/prompt") {
            let key = path.trim_start_matches("/api/sessions/").trim_end_matches("/prompt");
            let summary = find_session(control, key);
            let body = read_json(&mut request);
            if let (Some(summary), Some(prompt)) = (summary, body.get("text").and_then(|v| v.as_str())) {
                let force = body.get("force").and_then(|v| v.as_bool()).unwrap_or(false);
                match control.submit(&summary, prompt, force, &control.settings.read().unwrap()) {
                    Ok(id) => json(request, 200, serde_json::json!({"run_id": id})),
                    Err(error) if error == super::runner::PTY_COMMAND => json(request, 409, json!({"code":"terminal_required", "reason":crate::i18n::t("desktop.slash")})),
                    Err(error) if error == super::runner::PTY_SESSION => json(request, 409, json!({"code":"terminal_active", "reason":crate::i18n::t("terminal.in_use")})),
                    Err(error) => json(request, 409, json!({"reason": error, "force_allowed":error == super::runner::EXTERNAL_SESSION})),
                }
            } else { json(request, 404, serde_json::json!({"error":"session not found or invalid prompt"})); }
            return;
        }
        if method == Method::Get && path == "/api/folders" {
            let settings = control.settings.read().unwrap();
            let requested = param(query, "path").and_then(decode).unwrap_or_default();
            let recent: Vec<_> = control.sessions.read().unwrap().iter().filter_map(|s| s.project_dir.clone()).filter(|p| super::runner::validate_cwd(std::path::Path::new(p), &settings.allowed_roots).is_ok()).take(10).collect();
            let requested = if requested.is_empty() { settings.allowed_roots.first().cloned().or_else(|| recent.first().cloned()).unwrap_or_default() } else { requested };
            if requested.is_empty() { json(request, 200, serde_json::json!({"current":"", "folders":[], "recent":recent, "allowed_roots":settings.allowed_roots})); return; }
            match super::runner::validate_cwd(std::path::Path::new(&requested), &settings.allowed_roots) {
                Ok(path) => {
                    let folders: Vec<_> = std::fs::read_dir(&path).into_iter().flatten().flatten().filter(|e| e.path().is_dir() && super::runner::validate_cwd(&e.path(), &settings.allowed_roots).is_ok()).filter_map(|e| e.file_name().into_string().ok()).collect();
                    let parent = path.parent().filter(|p| super::runner::validate_cwd(p, &settings.allowed_roots).is_ok()).map(|p| p.to_string_lossy().into_owned());
                    json(request, 200, serde_json::json!({"current":path.to_string_lossy(), "parent":parent, "folders":folders, "recent":recent, "allowed_roots":settings.allowed_roots}));
                }
                Err(_) => json(request, 403, serde_json::json!({"error":"directory unavailable"})),
            }
            return;
        }
        if method == Method::Get && path.starts_with("/api/sessions/") && path.ends_with("/transcript") {
            let key = path.trim_start_matches("/api/sessions/").trim_end_matches("/transcript");
            if let Some((tool, encoded_id)) = key.split_once('/') {
                let id = decode(encoded_id);
                let summary = control.sessions.read().unwrap().iter().find(|s| {
                    s.tool.slug() == tool && id.as_deref() == Some(s.scoped_id().as_ref())
                }).cloned();
                if let Some(summary) = summary {
                    match crate::sessions::load_session_events(&summary) {
                        Ok((events, truncated)) => {
                            use sha2::{Digest, Sha256};
                            let blocks = super::transcript::blocks(&events);
                            let bytes = serde_json::to_vec(&blocks).unwrap();
                            let etag = format!("\"{:x}\"", Sha256::digest(&bytes));
                            if header(&request, "If-None-Match").as_deref() == Some(&etag) {
                                respond(request, 304, "application/json", String::new(), &[("ETag", &etag)]);
                            } else {
                                let body = serde_json::json!({"blocks": blocks, "truncated": truncated, "etag": etag}).to_string();
                                respond(request, 200, "application/json", body, &[("ETag", &etag)]);
                            }
                            return;
                        }
                        Err(_) => {
                            respond(request, 500, "text/plain", "Transcript unavailable".into(), &[]);
                            return;
                        }
                    }
                }
            }
        }
        if method == Method::Get && path == "/api/sessions" {
            let sessions = control.sessions.read().unwrap();
            let runs = control.list_runs();
            let terminals = control.terminals();
            let processes = crate::sessions::process::scan_processes();
            let filter = |name| param(query, name).and_then(decode).unwrap_or_default().to_lowercase();
            let tool = filter("tool"); let status = filter("status"); let q = filter("q");
            let limit = param(query, "limit").and_then(|v| v.parse::<usize>().ok()).unwrap_or(200).min(200);
            let data: Vec<_> = sessions.iter().filter(|s| (tool.is_empty() || s.tool.slug() == tool) && (status.is_empty() || status == "recent" || format!("{:?}", s.status).to_lowercase() == status) && (q.is_empty() || format!("{} {}", s.title, s.project_dir.as_deref().unwrap_or("")).to_lowercase().contains(&q))).take(limit).map(|s| {
                let owned = runs.iter().find(|r| r.tool == s.tool && r.instance == s.instance && r.session_id.as_deref() == Some(s.id.as_str()) && matches!(r.status, super::runner::RunStatus::Running | super::runner::RunStatus::Queued));
                let pty = terminals.iter().find(|pty| pty.holds(s, &super::runner::session_key(s.tool, s.instance, &s.id)));
                let external = owned.is_none() && pty.is_none() && (s.status == crate::sessions::SessionStatus::Running || (s.status == crate::sessions::SessionStatus::Idle && s.pid.map_or_else(|| processes.has_tool(s.tool), |pid| processes.processes.iter().any(|p| p.pid == pid))));
                let missing_dir = !s.project_dir.as_ref().is_some_and(|p| std::path::Path::new(p).is_dir());
                serde_json::json!({
                "tool": s.tool, "id": s.id, "scoped_id": s.scoped_id(), "title": s.title,
                "project_dir": s.project_dir, "status": s.status, "last_activity": s.last_activity,
                "model": s.model, "account_label": s.account_label, "tokens": {"total": s.tokens.effective_total()},
                "owned_run": owned.map(run_json),
                "pty_id": pty.map(|pty| pty.id),
                "can_send": pty.is_none() && !external && !missing_dir, "send_block_reason": if pty.is_some() { Some(crate::i18n::t("terminal.in_use")) } else if external { Some("Session is running in another terminal") } else if missing_dir { Some("Session directory is unavailable") } else { None }
            }) }).collect();
            respond(request, 200, "application/json", serde_json::to_string(&data).unwrap(), &[]);
            return;
        }
    }
    if method == Method::Get {
        let asset = match path {
            "/" => Some(("text/html; charset=utf-8", include_str!("web/index.html"))),
            "/app.js" => Some(("text/javascript; charset=utf-8", include_str!("web/app.js"))),
            "/app.css" => Some(("text/css; charset=utf-8", include_str!("web/app.css"))),
            "/terminal" => Some(("text/html; charset=utf-8", include_str!("web/terminal.html"))),
            "/terminal.js" => Some(("text/javascript; charset=utf-8", include_str!("web/terminal.js"))),
            _ => None,
        };
        if let Some((mime, body)) = asset { respond(request, 200, mime, body.into(), &[("Referrer-Policy", "no-referrer")]); return; }
    }
    respond(request, 404, "text/plain", "Not found".into(), &[]);
}
fn pty_api(mut request: Request, path: &str, control: &SessionControl, stop: Arc<AtomicBool>, terminal_link: &Mutex<Option<TerminalLink>>) {
    let method = request.method().clone();
    if path == "/api/pty" {
        if method == Method::Get {
            let terminals: Vec<_> = control.terminals().iter().map(|pty| json!({"pty_id":pty.id, "session":pty.info})).collect();
            json(request, 200, json!(terminals));
            return;
        }
        if method == Method::Post {
            let body = read_json(&mut request);
            let result = start_pty(control, &body, terminal_link);
            match result {
                Ok((id, draft)) => json(request, 200, json!({"pty_id":id, "draft":draft})),
                Err((status, error)) => json(request, status, json!({"error":error})),
            }
            return;
        }
    }
    let suffix = path.strip_prefix("/api/pty/").unwrap_or_default();
    let (id, action) = suffix.split_once('/').unwrap_or((suffix, ""));
    let Some(pty) = Uuid::parse_str(id).ok().and_then(|id| control.terminal(id)) else {
        json(request, 404, json!({"error":crate::i18n::t("terminal.missing")}));
        return;
    };
    match (method, action) {
        (Method::Delete, "") => { pty.kill(); json(request, 200, json!({"closed":true})); }
        (Method::Post, "input") => {
            match read_json(&mut request).get("data").and_then(Value::as_str).filter(|s| s.len() <= 64 * 1024) {
                Some(data) => match pty.input(data.as_bytes()) {
                    Ok(()) => json(request, 200, json!({"accepted":true})),
                    Err(super::pty::INPUT_FULL) => json(request, 429, json!({"error":super::pty::INPUT_FULL})),
                    Err(error) => json(request, 409, json!({"error":error})),
                },
                None => json(request, 400, json!({"error":"invalid terminal input"})),
            }
        }
        (Method::Post, "resize") => {
            let body = read_json(&mut request);
            let dimension = |key| body.get(key).and_then(Value::as_u64).filter(|n| (1..=1000).contains(n)).map(|n| n as u16);
            if let (Some(cols), Some(rows)) = (dimension("cols"), dimension("rows")) {
                pty.resize(cols, rows);
                json(request, 200, json!({"accepted":true}));
            } else {
                json(request, 400, json!({"error":"invalid terminal size"}));
            }
        }
        (Method::Get, "stream") => {
            if request.http_version() < &tiny_http::HTTPVersion(1, 1) {
                json(request, 505, json!({"error":"terminal streaming requires HTTP/1.1"}));
                return;
            }
            let offset = header(&request, "Last-Event-ID").and_then(|id| id.parse().ok());
            let stream = PtyStream {
                replay: pty.attach(offset), stop, clients: control.clients.clone(),
            };
            stream.clients.fetch_add(1, Ordering::Relaxed);
            thread::spawn(move || { let _ = stream.serve(request); });
        }
        _ => json(request, 404, json!({"error":"terminal route not found"})),
    }
}

fn start_pty(control: &SessionControl, body: &Value, terminal_link: &Mutex<Option<TerminalLink>>) -> Result<(Uuid, Option<String>), (u16, String)> {
    if let Some(ticket) = body.get("ticket") {
        let id = ticket.as_str().and_then(|id| Uuid::parse_str(id).ok()).ok_or((400, "invalid terminal link".into()))?;
        let link = {
            let mut link = terminal_link.lock().unwrap();
            if !link.as_ref().is_some_and(|link| link.id == id && link.created.elapsed() < Duration::from_secs(120)) {
                return Err((404, "terminal link expired; reopen it from the desktop app".into()));
            }
            link.take().unwrap()
        };
        let session = &link.session;
        let cwd = session.project_dir.as_deref().ok_or((409, "session has no project directory".into()))?;
        return control.open_terminal(session.tool, std::path::Path::new(cwd), Some(session))
            .map(|id| (id, Some(link.draft))).map_err(|error| (409, error));
    }
    let tool = body.get("tool").and_then(Value::as_str).and_then(parse_tool).ok_or((400, "invalid terminal provider".into()))?;
    let session = match body.get("resume_id") {
        Some(id) => {
            let id = id.as_str().ok_or((400, "invalid resume id".into()))?;
            let session = control.sessions.read().unwrap().iter()
                .find(|s| s.tool == tool && s.scoped_id() == id).cloned()
                .ok_or((404, "session not found".into()))?;
            Some(session)
        }
        None => None,
    };
    let cwd = match &session {
        Some(session) => session.project_dir.as_deref().ok_or((409, "session has no project directory".into()))?,
        None => body.get("cwd").and_then(Value::as_str).filter(|cwd| !cwd.is_empty()).ok_or((400, "missing terminal directory".into()))?,
    };
    control.open_terminal(tool, std::path::Path::new(cwd), session.as_ref())
        .map(|id| (id, None)).map_err(|error| (409, error))
}

struct PtyStream {
    replay: super::pty::Replay,
    stop: Arc<AtomicBool>,
    clients: Arc<std::sync::atomic::AtomicUsize>,
}

impl Drop for PtyStream {
    fn drop(&mut self) { self.clients.fetch_sub(1, Ordering::Relaxed); }
}

impl PtyStream {
    fn serve(mut self, request: Request) -> std::io::Result<()> {
        let mut writer = request.into_writer();
        // tiny_http's normal encoder buffers small writes; keystroke echoes must flush immediately.
        writer.write_all(b"HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nCache-Control: no-store\r\nTransfer-Encoding: chunked\r\n\r\n")?;
        writer.flush()?;
        let mut heartbeat = Instant::now();
        while !self.stop.load(Ordering::Relaxed) {
            let (bytes, offset, ended) = self.replay.read();
            let event = if !bytes.is_empty() {
                format!("id: {offset}\ndata: {}\n\n", terminal_base64(&bytes)?)
            } else if ended {
                "event: end\ndata: {}\n\n".into()
            } else if heartbeat.elapsed() >= Duration::from_secs(2) {
                ": keepalive\n\n".into()
            } else {
                thread::sleep(Duration::from_millis(25));
                continue;
            };
            write!(writer, "{:x}\r\n{event}\r\n", event.len())?;
            writer.flush()?;
            if ended && bytes.is_empty() { break; }
            heartbeat = Instant::now();
        }
        writer.write_all(b"0\r\n\r\n")?;
        writer.flush()
    }
}

fn terminal_base64(bytes: &[u8]) -> std::io::Result<String> {
    use windows_sys::Win32::Security::Cryptography::{CRYPT_STRING_BASE64, CRYPT_STRING_NOCRLF, CryptBinaryToStringA};
    let mut len = (bytes.len().div_ceil(3) * 4 + 1) as u32;
    let mut out = vec![0; len as usize];
    if unsafe { CryptBinaryToStringA(bytes.as_ptr(), bytes.len() as u32, CRYPT_STRING_BASE64 | CRYPT_STRING_NOCRLF, out.as_mut_ptr(), &mut len) } == 0 {
        return Err(std::io::Error::last_os_error());
    }
    out.truncate(len as usize);
    String::from_utf8(out).map_err(std::io::Error::other)
}

struct EventStream {
    control: SessionControl,
    stop: Arc<AtomicBool>,
    session: Option<SessionSummary>,
    run: Option<uuid::Uuid>,
    previous: String,
    pending: std::io::Cursor<Vec<u8>>,
}
impl EventStream {
    // tiny_http buffers small chunked writes, so write and flush each event ourselves.
    fn serve(mut self, request: Request) -> std::io::Result<()> {
        use std::io::{Read, Write};
        let mut writer = request.into_writer();
        writer.write_all(b"HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nCache-Control: no-store\r\nTransfer-Encoding: chunked\r\n\r\n")?;
        writer.flush()?;
        let mut buffer = vec![0; 64 * 1024];
        loop {
            let n = self.read(&mut buffer)?;
            if n == 0 { break; }
            write!(writer, "{n:x}\r\n")?;
            writer.write_all(&buffer[..n])?;
            writer.write_all(b"\r\n")?;
            writer.flush()?;
        }
        writer.write_all(b"0\r\n\r\n")?;
        writer.flush()
    }
}
impl Drop for EventStream { fn drop(&mut self) { self.control.clients.fetch_sub(1, Ordering::Relaxed); } }
impl std::io::Read for EventStream {
    fn read(&mut self, output: &mut [u8]) -> std::io::Result<usize> {
        loop {
            let n = std::io::Read::read(&mut self.pending, output)?;
            if n > 0 { return Ok(n); }
            if self.stop.load(Ordering::Relaxed) { return Ok(0); }
            let mut event = String::new();
            if let Some(id) = self.run {
                if let Some(run) = self.control.get_run(id) { event = format!("data: {}\n\n", run_json(&run)); }
            } else if let Some(session) = &self.session {
                if let Ok((events, _)) = crate::sessions::load_session_events(session) {
                    use sha2::{Digest, Sha256};
                    let blocks = super::transcript::blocks(&events);
                    let tag = format!("\"{:x}\"", Sha256::digest(serde_json::to_vec(&blocks).unwrap()));
                    event.push_str(&format!("event: transcript\ndata: {}\n\n", serde_json::json!({"etag":tag})));
                }
                if let Some(run) = self.control.list_runs().iter().find(|r| r.tool == session.tool && r.instance == session.instance && r.session_id.as_deref() == Some(session.id.as_str())) {
                    event.push_str(&format!("event: run\ndata: {}\n\n", run_json(run)));
                }
            }
            if event == self.previous { event = ": keepalive\n\n".into(); } else { self.previous = event.clone(); }
            if event.is_empty() { event = ": keepalive\n\n".into(); }
            self.pending = std::io::Cursor::new(event.into_bytes());
            thread::sleep(Duration::from_secs(1));
        }
    }
}
fn json(request: Request, status: u16, value: serde_json::Value) { respond(request, status, "application/json", value.to_string(), &[]); }
fn read_json(request: &mut Request) -> serde_json::Value {
    serde_json::from_reader(std::io::Read::take(request.as_reader(), 1024 * 1024)).unwrap_or_default()
}
fn parse_tool(tool: &str) -> Option<crate::providers::ProviderId> {
    match tool { "claude" => Some(crate::providers::ProviderId::Claude), "codex" => Some(crate::providers::ProviderId::Codex), "agy" => Some(crate::providers::ProviderId::Agy), _ => None }
}
fn find_session(control: &SessionControl, key: &str) -> Option<SessionSummary> {
    let (tool, id) = key.split_once('/')?; let id = decode(id)?;
    control.sessions.read().ok()?.iter().find(|s| s.tool.slug() == tool && s.scoped_id() == id).cloned()
}
fn run_json(run: &super::runner::Run) -> serde_json::Value {
    let state = match run.status { super::runner::RunStatus::Queued => "queued", super::runner::RunStatus::Running => "running", super::runner::RunStatus::Completed => "done", super::runner::RunStatus::Failed => "failed", super::runner::RunStatus::Cancelled => "cancelled" };
    let scoped_id = run.session_id.as_ref().map(|id| match run.instance { Some(instance) => format!("@{instance}:{id}"), None => id.clone() });
    serde_json::json!({"run_id":run.id, "tool":run.tool, "session_id":run.session_id, "scoped_id":scoped_id, "state":state, "error":run.reason, "output":run.output, "exit_code":run.exit_code})
}
fn reject(request: Request, failures: &Mutex<super::auth::Failures>) {
    if let Some(ip) = request.remote_addr().map(|addr| addr.ip()) {
        let delay = failures.lock().unwrap().record(ip, Instant::now());
        if delay { thread::sleep(Duration::from_secs(1)); }
    }
    respond(request, 401, "text/plain", "Unauthorized".into(), &[]);
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{Read, Write};
    fn request(address: SocketAddr, data: &str) -> String {
        let mut socket = std::net::TcpStream::connect(address).unwrap();
        socket.set_read_timeout(Some(Duration::from_secs(3))).unwrap();
        socket.write_all(data.as_bytes()).unwrap();
        let mut result = String::new();
        socket.read_to_string(&mut result).unwrap();
        result
    }

    #[test]
    fn conpty_cmd_streams_output_before_exit_and_blocks_forced_send() {
        use std::io::{BufRead, BufReader};
        let temp = std::env::temp_dir();
        let control = Arc::new(SessionControl::new(crate::sessions::SessionScanPaths {
            vault_root: temp.clone(), codex_home: temp.clone(), claude_config: temp.clone(), gemini_dir: temp.clone(),
        }));
        let session: SessionSummary = serde_json::from_value(json!({
            "tool":"codex", "id":"pty-fixture", "project_dir":temp,
            "status":"Finished", "title":"fixture", "file_size":0, "tokens":{
                "input_tokens":0,"output_tokens":0,"cache_read_tokens":0,"cache_write_tokens":0,"total_tokens":0
            }, "partial_only":false
        })).unwrap();
        *control.sessions.write().unwrap() = Arc::new(vec![session.clone()]);
        let server = RemoteServer::start("127.0.0.1:0", "fixture-token".into(), control.clone()).unwrap();
        let terminal = control.test_terminal(&session);
        let base = format!("/api/pty/{}", terminal.id);
        let auth = "Authorization: Bearer fixture-token\r\n";
        let post = |path: &str, body: Value| {
            let body = body.to_string();
            request(server.address, &format!("POST {path} HTTP/1.0\r\n{auth}Content-Type: application/json\r\nContent-Length: {}\r\n\r\n{body}", body.len()))
        };
        let result = post("/api/sessions/codex/pty-fixture/prompt", json!({"text":"fixture", "force":true}));
        assert!(result.starts_with("HTTP/1.0 409") && result.contains("terminal_active"), "{result}");
        let result = post("/api/pty", json!({"tool":"codex", "resume_id":"pty-fixture"}));
        assert!(result.starts_with("HTTP/1.0 200") && result.contains(&terminal.id.to_string()), "{result}");
        let link = server.terminal_url("fixture-token", &session, "/model");
        let ticket = link.split_once("#ticket=").unwrap().1;
        let login = request(server.address, "GET /terminal?token=fixture-token HTTP/1.0\r\n\r\n");
        assert!(login.starts_with("HTTP/1.0 303") && login.contains("Location: /terminal\r\n"), "{login}");
        let opened = post("/api/pty", json!({"ticket":ticket}));
        assert!(opened.starts_with("HTTP/1.0 200") && opened.contains(&terminal.id.to_string()) && opened.contains("/model"), "{opened}");
        assert!(post("/api/pty", json!({"ticket":ticket})).starts_with("HTTP/1.0 404"));
        let result = request(server.address, "GET /api/pty HTTP/1.0\r\n\r\n");
        assert!(result.starts_with("HTTP/1.0 401"), "{result}");
        assert!(post(&format!("{base}/resize"), json!({"cols":100,"rows":24})).starts_with("HTTP/1.0 200"));

        let mut socket = std::net::TcpStream::connect(server.address).unwrap();
        socket.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
        socket.write_all(format!("GET {base}/stream HTTP/1.1\r\nHost: localhost\r\n{auth}\r\n").as_bytes()).unwrap();
        let mut stream = BufReader::new(socket);
        let mut line = String::new();
        stream.read_line(&mut line).unwrap();
        assert!(line.starts_with("HTTP/1.1 200"), "{line}");
        assert!(post(&format!("{base}/input"), json!({"data":"echo conpty-%OS% %CD%\r"})).starts_with("HTTP/1.0 200"));
        let mut bytes = Vec::new();
        let cwd = temp.to_string_lossy().trim_end_matches('\\').to_owned();
        let expected = format!("conpty-Windows_NT {cwd}");
        let deadline = Instant::now() + Duration::from_secs(8);
        while !String::from_utf8_lossy(&bytes).contains(&expected) && Instant::now() < deadline {
            line.clear();
            assert_ne!(stream.read_line(&mut line).unwrap(), 0);
            if let Some(data) = line.strip_prefix("data: ") {
                bytes.extend(crate::providers::decode_base64(data.trim(), false).unwrap());
            }
        }
        assert!(terminal.is_live());
        let result = request(server.address, &format!("DELETE {base} HTTP/1.0\r\n{auth}\r\n"));
        assert!(result.starts_with("HTTP/1.0 200"), "{result}");
        loop {
            line.clear();
            assert_ne!(stream.read_line(&mut line).unwrap(), 0);
            if line == "event: end\n" { break; }
        }
        assert!(!control.has_terminal(&session));
        assert!(String::from_utf8_lossy(&bytes).contains(&expected), "expected {expected:?}, got {:?}", String::from_utf8_lossy(&bytes));
    }
    #[test]
    fn desktop_endpoints_use_fake_bridge_and_never_expose_secrets() {
        use super::super::desktop::Command;
        let temp = std::env::temp_dir();
        let control = Arc::new(SessionControl::new(crate::sessions::SessionScanPaths { vault_root: temp.clone(), codex_home: temp.clone(), claude_config: temp.clone(), gemini_dir: temp }));
        *control.desktop.snapshot.write().unwrap() = serde_json::json!({"overview":{"running":1},"profiles":{"codex":[{"id":"00000000-0000-0000-0000-000000000001","label":"fake"}]},"stats":{"today_tokens":3},"settings":{"theme":"Dark"}});
        let server = RemoteServer::start("127.0.0.1:0", "fixture-secret-token".into(), control.clone()).unwrap();
        for path in ["overview", "profiles", "stats", "settings"] {
            let response = request(server.address, &format!("GET /api/{path} HTTP/1.0\r\nAuthorization: Bearer fixture-secret-token\r\n\r\n"));
            assert!(response.starts_with("HTTP/1.0 200"), "{response}");
            let body=response.split("\r\n\r\n").last().unwrap();
            assert!(!body.contains("fixture-secret-token") && !body.contains("credential") && !body.contains("snapshot"));
        }
        for (method,path,body) in [("POST","/api/quota/check",r#"{"provider":"codex"}"#), ("POST","/api/profiles/00000000-0000-0000-0000-000000000001/switch",r#"{"force":true}"#), ("PUT","/api/settings",r#"{"theme":"Dark"}"#)] {
            let bridge=control.desktop.clone();
            let worker=std::thread::spawn(move || loop {
                let commands=std::mem::take(&mut *bridge.commands.lock().unwrap());
                if let Some((command,reply))=commands.into_iter().next() {
                    let status=match command {Command::Quota(v) => {assert_eq!(v["provider"],"codex");202}, Command::Switch(_,v) => {assert_eq!(v["force"],true);409}, Command::Settings(v) => {assert_eq!(v["theme"],"Dark");200}};
                    reply.send((status,serde_json::json!({"ok":true}))).unwrap(); break;
                }
                std::thread::sleep(Duration::from_millis(5));
            });
            let response=request(server.address,&format!("{method} {path} HTTP/1.0\r\nAuthorization: Bearer fixture-secret-token\r\nContent-Length: {}\r\n\r\n{body}",body.len()));
            assert!(response.contains("{\"ok\":true}"),"{response}");
            worker.join().unwrap();
        }
    }
    #[test]
    fn server_requires_auth_and_accepts_login_cookie() {
        let temp = std::env::temp_dir();
        let control = Arc::new(SessionControl::new(crate::sessions::SessionScanPaths { vault_root: temp.clone(), codex_home: temp.clone(), claude_config: temp.clone(), gemini_dir: temp }));
        let fixture: SessionSummary = serde_json::from_value(serde_json::json!({
            "tool":"claude", "id":"fixture-session", "project_dir":std::env::temp_dir().to_string_lossy(), "started":null,
            "last_activity":null, "status":"Running", "account_label":null, "title":"fixture",
            "model":null, "log_path":null, "file_size":0, "tokens":{"input_tokens":0,"output_tokens":0,"cache_read_tokens":0,"cache_write_tokens":0,"total_tokens":0}, "partial_only":false, "note":null
        })).unwrap();
        *control.sessions.write().unwrap() = Arc::new(vec![fixture]);
        let server = RemoteServer::start("127.0.0.1:0", "fixture-token".into(), control).unwrap();
        let unauthorized = request(server.address, "GET /api/sessions HTTP/1.0\r\n\r\n");
        assert!(unauthorized.starts_with("HTTP/1.0 401"), "{unauthorized}");
        let body = "token=fixture-token";
        let login = request(server.address, &format!("POST /login HTTP/1.0\r\nContent-Length: {}\r\n\r\n{body}", body.len()));
        assert!(login.starts_with("HTTP/1.0 303"), "{login}");
        assert!(login.contains("aisw_token=fixture-token; HttpOnly; SameSite=Strict"));
        let sessions = request(server.address, "GET /api/sessions HTTP/1.0\r\nCookie: aisw_token=fixture-token\r\n\r\n");
        assert!(sessions.starts_with("HTTP/1.0 200"), "{sessions}");
        assert!(sessions.contains("fixture-session"));
        assert!(!sessions.split("\r\n\r\n").last().unwrap().contains("fixture-token"));
        let status = request(server.address, "GET /api/status HTTP/1.0\r\nAuthorization: Bearer fixture-token\r\n\r\n");
        let body = status.split("\r\n\r\n").last().unwrap();
        assert!(!body.contains("fixture-token") && !body.contains("credential") && !body.contains("snapshot"));
        let bearer = request(server.address, "GET /api/sessions HTTP/1.0\r\nAuthorization: Bearer fixture-token\r\n\r\n");
        assert!(bearer.starts_with("HTTP/1.0 200"));
        let static_page = request(server.address, "GET / HTTP/1.0\r\n\r\n");
        assert!(static_page.starts_with("HTTP/1.0 200") && static_page.contains("AISwitching"));
        let transcript = request(server.address, "GET /api/sessions/claude/fixture-session/transcript HTTP/1.0\r\nAuthorization: Bearer fixture-token\r\n\r\n");
        assert!(transcript.starts_with("HTTP/1.0 200"), "{transcript}");
        let etag = transcript.lines().find_map(|line| line.strip_prefix("ETag: ").or_else(|| line.strip_prefix("Etag: "))).unwrap().trim();
        let cached = request(server.address, &format!("GET /api/sessions/claude/fixture-session/transcript HTTP/1.0\r\nAuthorization: Bearer fixture-token\r\nIf-None-Match: {etag}\r\n\r\n"));
        assert!(cached.starts_with("HTTP/1.0 304"), "{cached}");
        let prompt = r#"{"text":"fixture"}"#;
        let blocked = request(server.address, &format!("POST /api/sessions/claude/fixture-session/prompt HTTP/1.0\r\nAuthorization: Bearer fixture-token\r\nContent-Length: {}\r\n\r\n{prompt}", prompt.len()));
        assert!(blocked.starts_with("HTTP/1.0 409"), "{blocked}");
    }
}



