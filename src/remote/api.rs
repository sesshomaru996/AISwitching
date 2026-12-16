use std::{net::SocketAddr, sync::{Arc, Mutex, atomic::{AtomicBool, Ordering}}, thread::{self, JoinHandle}, time::{Duration, Instant}};
use tiny_http::{Header, Method, Request, Response, Server};
use crate::sessions::SessionSummary;

use super::SessionControl;

pub struct RemoteServer {
    stop: Arc<AtomicBool>,
    threads: Vec<JoinHandle<()>>,
    pub address: SocketAddr,
}

impl RemoteServer {
    pub fn start(address: &str, token: String, control: Arc<SessionControl>) -> Result<Self, String> {
        if token.is_empty() { return Err("empty remote token".into()); }
        let server = Arc::new(Server::http(address).map_err(|e| e.to_string())?);
        let address = server.server_addr().to_ip().ok_or("not an IP socket")?;
        let stop = Arc::new(AtomicBool::new(false));
        let failures = Arc::new(Mutex::new(super::auth::Failures::default()));
        let mut threads = Vec::new();
        for _ in 0..4 {
            let (server, stop, control, failures, token) = (server.clone(), stop.clone(), control.clone(), failures.clone(), token.clone());
            threads.push(thread::spawn(move || {
                while !stop.load(Ordering::Relaxed) {
                    if let Ok(Some(request)) = server.recv_timeout(Duration::from_millis(200)) {
                        handle(request, &token, &control, &failures, stop.clone());
                    }
                }
            }));
        }
        Ok(Self { stop, threads, address })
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
fn handle(mut request: Request, token: &str, control: &SessionControl, failures: &Mutex<super::auth::Failures>, stop: Arc<AtomicBool>) {
    let url = request.url().to_owned();
    let (path, query) = url.split_once('?').unwrap_or((&url, ""));
    let method = request.method().clone();
    let login_token = if method == Method::Post && path == "/login" {
        let mut body = String::new();
        let _ = std::io::Read::read_to_string(&mut std::io::Read::take(request.as_reader(), 4096), &mut body);
        param(&body, "token").and_then(decode)
    } else if method == Method::Get && path == "/" {
        param(query, "token").and_then(decode)
    } else { None };
    if let Some(candidate) = login_token {
        if super::auth::constant_time_eq(&candidate, token) {
            let cookie = format!("aisw_token={token}; HttpOnly; SameSite=Strict; Max-Age=2592000; Path=/");
            respond(request, 303, "text/plain", String::new(), &[("Set-Cookie", &cookie), ("Location", "/")]);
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
        if method == Method::Get && path.ends_with("/stream") {
            let session = path.strip_prefix("/api/sessions/").and_then(|p| p.strip_suffix("/stream")).and_then(|key| find_session(control, key));
            let run = path.strip_prefix("/api/runs/").and_then(|p| p.strip_suffix("/stream")).and_then(|id| uuid::Uuid::parse_str(id).ok()).filter(|id| control.get_run(*id).is_some());
            if session.is_some() || run.is_some() {
                let stream = EventStream { control: control.clone(), stop, session, run, previous: String::new(), pending: std::io::Cursor::new(Vec::new()) };
                stream.control.clients.fetch_add(1, Ordering::Relaxed);
                thread::spawn(move || {
                    let response = Response::new(200.into(), vec![Header::from_bytes("Content-Type", "text/event-stream").unwrap(), Header::from_bytes("Cache-Control", "no-cache").unwrap()], stream, None, None);
                    let _ = request.respond(response);
                });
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
            respond(request, 200, "application/json", serde_json::json!({"version": env!("CARGO_PKG_VERSION"), "providers": providers, "active_profiles": *control.status.read().unwrap()}).to_string(), &[]);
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
                    Err(error) => json(request, 409, serde_json::json!({"reason": error})),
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
            let processes = crate::sessions::process::scan_processes();
            let filter = |name| param(query, name).and_then(decode).unwrap_or_default().to_lowercase();
            let tool = filter("tool"); let status = filter("status"); let q = filter("q");
            let limit = param(query, "limit").and_then(|v| v.parse::<usize>().ok()).unwrap_or(200).min(200);
            let data: Vec<_> = sessions.iter().filter(|s| (tool.is_empty() || s.tool.slug() == tool) && (status.is_empty() || status == "recent" || format!("{:?}", s.status).to_lowercase() == status) && (q.is_empty() || format!("{} {}", s.title, s.project_dir.as_deref().unwrap_or("")).to_lowercase().contains(&q))).take(limit).map(|s| {
                let owned = runs.iter().find(|r| r.tool == s.tool && r.instance == s.instance && r.session_id.as_deref() == Some(s.id.as_str()) && matches!(r.status, super::runner::RunStatus::Running | super::runner::RunStatus::Queued));
                let external = owned.is_none() && (s.status == crate::sessions::SessionStatus::Running || (s.status == crate::sessions::SessionStatus::Idle && s.pid.map_or_else(|| processes.has_tool(s.tool), |pid| processes.processes.iter().any(|p| p.pid == pid))));
                let missing_dir = !s.project_dir.as_ref().is_some_and(|p| std::path::Path::new(p).is_dir());
                serde_json::json!({
                "tool": s.tool, "id": s.id, "scoped_id": s.scoped_id(), "title": s.title,
                "project_dir": s.project_dir, "status": s.status, "last_activity": s.last_activity,
                "model": s.model, "account_label": s.account_label, "tokens": {"total": s.tokens.effective_total()},
                "owned_run": owned.map(run_json),
                "can_send": !external && !missing_dir, "send_block_reason": if external { Some("Session is running in another terminal") } else if missing_dir { Some("Session directory is unavailable") } else { None }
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
            _ => None,
        };
        if let Some((mime, body)) = asset { respond(request, 200, mime, body.into(), &[]); return; }
    }
    respond(request, 404, "text/plain", "Not found".into(), &[]);
}
struct EventStream {
    control: SessionControl,
    stop: Arc<AtomicBool>,
    session: Option<SessionSummary>,
    run: Option<uuid::Uuid>,
    previous: String,
    pending: std::io::Cursor<Vec<u8>>,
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



