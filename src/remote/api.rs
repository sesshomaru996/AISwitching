use std::{net::SocketAddr, sync::{Arc, Mutex, atomic::{AtomicBool, Ordering}}, thread::{self, JoinHandle}, time::{Duration, Instant}};
use tiny_http::{Header, Method, Request, Response, Server};
use crate::sessions::SessionSummary;
use serde_json::{Value, json};
use uuid::Uuid;

use super::{auth, SessionControl};
use super::devices::{Devices, Lease, Role};

pub struct RemoteServer {
    stop: Arc<AtomicBool>,
    threads: Vec<JoinHandle<()>>,
    pub address: SocketAddr,
    pub pairing: Arc<Mutex<Option<auth::Pairing>>>,
    pub pair_role: Role,
    pub devices: Arc<Mutex<Devices>>,
    terminal_link: Arc<Mutex<Option<TerminalLink>>>,
}

struct TerminalLink {
    id: Uuid,
    authenticated: bool,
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
        let pairing = Arc::new(Mutex::new(None));
        let devices = Arc::new(Mutex::new(control.device_store().map_err(|e| e.to_string())?));
        let terminal_link = Arc::new(Mutex::new(None));
        let control = control.for_remote();
        let mut threads = Vec::new();
        for _ in 0..4 {
            let (server, stop, control, failures, token) = (server.clone(), stop.clone(), control.clone(), failures.clone(), token.clone());
            let link = terminal_link.clone();
            let pairing = pairing.clone();
            let devices = devices.clone();
            threads.push(thread::spawn(move || {
                while !stop.load(Ordering::Relaxed) {
                    if let Ok(Some(request)) = server.recv_timeout(Duration::from_millis(200)) {
                        if stop.load(Ordering::Relaxed) { break; }
                        handle(request, &token, &control, &failures, stop.clone(), &link, &pairing, &devices);
                    }
                }
            }));
        }
        Ok(Self { stop, threads, address, terminal_link, pairing, devices, pair_role: Role::Viewer })
    }

    pub fn terminal_url(&self, session: &SessionSummary, draft: &str) -> String {
        let id = Uuid::new_v4();
        *self.terminal_link.lock().unwrap() = Some(TerminalLink {
            id, authenticated: false, created: Instant::now(), session: session.clone(), draft: draft.into(),
        });
        let addr = self.local_address();
        format!("http://{addr}/login?terminal#ticket={id}")
    }

    fn local_address(&self) -> SocketAddr {
        let mut addr = self.address;
        if addr.ip().is_unspecified() {
            addr.set_ip(if addr.is_ipv4() { std::net::Ipv4Addr::LOCALHOST.into() } else { std::net::Ipv6Addr::LOCALHOST.into() });
        }
        addr
    }
}
impl Drop for RemoteServer {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        for thread in self.threads.drain(..) { let _ = thread.join(); }
        // Windows rejects tiny_http 0.12's wake-up connection to a wildcard address.
        if cfg!(windows) && self.address.ip().is_unspecified() {
            let _ = std::net::TcpStream::connect_timeout(&self.local_address(), Duration::from_millis(100));
        }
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
    if content_type.starts_with("text/html") {
        response.add_header(Header::from_bytes("Content-Security-Policy",
            "default-src 'self'; script-src 'self'; style-src 'self' 'unsafe-inline'; font-src 'self'; img-src 'self' http: https: data:; object-src 'none'; base-uri 'none'; form-action 'self'; frame-ancestors 'none'").unwrap());
    }
    for (name, value) in extra { response.add_header(Header::from_bytes(*name, *value).unwrap()); }
    let _ = request.respond(response);
}
fn same_origin(request: &Request) -> bool {
    if header(request, "Sec-Fetch-Site").is_some_and(|site| matches!(site.as_str(), "cross-site" | "same-site")) {
        return false;
    }
    // Non-browser API clients may omit Origin.
    let Some(origin) = header(request, "Origin") else { return true; };
    let Some(host) = header(request, "Host") else { return false; };
    origin.strip_prefix("http://").or_else(|| origin.strip_prefix("https://"))
        .is_some_and(|authority| authority.eq_ignore_ascii_case(&host))
}

// One request and the shared server state it may touch.
#[allow(clippy::too_many_arguments)]
fn handle(mut request: Request, token: &str, control: &SessionControl, failures: &Mutex<auth::Failures>, stop: Arc<AtomicBool>, terminal_link: &Mutex<Option<TerminalLink>>, pairing: &Mutex<Option<auth::Pairing>>, devices: &Mutex<Devices>) {
    let url = request.url().to_owned();
    let (path, query) = url.split_once('?').unwrap_or((&url, ""));
    let method = request.method().clone();
    if method != Method::Get && !same_origin(&request) {
        respond(request, 403, "text/plain", "Cross-origin request blocked".into(), &[]);
        return;
    }
    let now = chrono::Utc::now().timestamp();
    let cookie = header(&request, "Cookie");
    let cookie_id = auth::token_from_headers(None, cookie.as_deref())
        .filter(|v| auth::authorized(v, token, now)).and_then(auth::device_id);
    if method == Method::Post && path == "/logout" {
        if let Some(id) = cookie_id && devices.lock().unwrap().revoke(id).is_err() {
            json(request, 500, json!({"error":"Could not revoke device"})); return;
        }
        respond(request, 303, "text/plain", String::new(), &[
            ("Set-Cookie", "aisw_token=; HttpOnly; SameSite=Strict; Max-Age=0; Path=/"),
            ("Location", "/login"),
        ]);
        return;
    }
    let terminal = path == "/terminal" || (path == "/login" && query == "terminal");
    let mut pair_login = false;
    let mut role = Role::Full;
    let mut lease = Lease::default();
    let login = if method == Method::Post && path == "/login" {
        let mut body = String::new();
        if std::io::Read::read_to_string(&mut std::io::Read::take(request.as_reader(), 4097), &mut body)
            .is_err() || body.len() > 4096 {
            respond(request, 400, "text/plain", "Invalid login request".into(), &[]);
            return;
        }
        let field = |name| param(&body, name).and_then(decode);
        if let Some(code) = field("pair") {
            pair_login = true;
            let mut slot = pairing.lock().unwrap();
            role = slot.as_ref().map(|v| v.role).unwrap_or_default();
            Some(auth::Pairing::redeem(&mut slot, code.trim(), Instant::now()))
        } else if let Some(ticket) = field("ticket").and_then(|id| Uuid::parse_str(&id).ok()) {
            Some(terminal && terminal_link.lock().unwrap().as_mut().is_some_and(|link| {
                if link.authenticated || link.id != ticket || link.created.elapsed() >= Duration::from_secs(120) { return false; }
                link.authenticated = true;
                true
            }))
        } else {
            Some(field("token").is_some_and(|candidate| auth::constant_time_eq(candidate.trim(), token)))
        }
    } else if method == Method::Get && matches!(path, "/" | "/terminal") {
        param(query, "token").and_then(decode).map(|candidate| auth::constant_time_eq(candidate.trim(), token))
    } else { None };
    if let Some(valid) = login {
        if valid {
            let session = auth::browser_session(token, now);
            let agent = header(&request, "User-Agent").unwrap_or_default();
            let id = auth::device_id(&session).unwrap();
            if devices.lock().unwrap().register(id, role, &agent, now).is_err() {
                json(request, 500, json!({"error":"Could not register browser"})); return;
            }
            let cookie = format!("aisw_token={session}; HttpOnly; SameSite=Strict; Max-Age={}; Path=/", auth::LOGIN_SECONDS);
            let target = if terminal { "/terminal" } else { "/" };
            respond(request, 303, "text/plain", String::new(), &[("Set-Cookie", &cookie), ("Location", target), ("Referrer-Policy", "no-referrer")]);
            return;
        }
        throttle_failure(&request, failures);
        login_page(request, terminal, true, pair_login);
        return;
    }
    if method == Method::Get && path == "/login" {
        login_page(request, terminal, false, false);
        return;
    }
    if path.starts_with("/api/") || (method == Method::Get && matches!(path, "/" | "/terminal")) {
        let authorization = header(&request, "Authorization");
        let access = if let Some(value) = authorization {
            auth::token_from_headers(Some(&value), None).filter(|v| auth::constant_time_eq(v, token))
                .map(|_| (Role::Full, Lease::default()))
        } else {
            cookie_id.and_then(|id| devices.lock().unwrap().lookup(id, now))
        };
        if let Some(access) = access {
            (role, lease) = access;
            if !role.allows(&method, path) {
                json(request, 403, json!({"error":"Not permitted for this device"})); return;
            }
        } else {
            if path.starts_with("/api/") {
                throttle_failure(&request, failures);
                respond(request, 401, "text/plain", "Unauthorized".into(), &[]);
            } else {
                let target = if terminal { "/login?terminal" } else { "/login" };
                respond(request, 303, "text/plain", String::new(), &[("Location", target)]);
            }
            return;
        }
    }
    if path.starts_with("/api/") {
        control.last_request.store(std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap_or_default().as_secs(), Ordering::Relaxed);
        if path == "/api/pty" || path.starts_with("/api/pty/") {
            pty_api(request, path, control, stop, terminal_link, lease);
            return;
        }
        if path == "/api/devices" && matches!(method, Method::Get | Method::Put | Method::Delete) {
            let change = (method != Method::Get).then(|| read_json(&mut request));
            let mut store = devices.lock().unwrap();
            if let Some(body) = change {
                let Some(id) = body["id"].as_str().and_then(|s| Uuid::parse_str(s).ok()) else {
                    json(request, 400, json!({"error":"Invalid browser ID"})); return;
                };
                if lease.invalid() || Some(id) == cookie_id {
                    json(request, 403, json!({"error":"Cannot change this browser"})); return;
                }
                let result = if method == Method::Delete {
                    store.revoke(id)
                } else if let Ok(next) = serde_json::from_value(body["role"].clone()) {
                    store.set_role(id, next)
                } else {
                    json(request, 400, json!({"error":"Invalid role"})); return;
                };
                if result.is_err() { json(request, 409, json!({"error":"Could not update browser"})); return; }
            }
            let rows = store.list(cookie_id);
            drop(store);
            json(request, 200, rows);
            return;
        }
        if method == Method::Get && path.ends_with("/stream") {
            let session = path.strip_prefix("/api/sessions/").and_then(|p| p.strip_suffix("/stream")).and_then(|key| find_session(control, key));
            let run = path.strip_prefix("/api/runs/").and_then(|p| p.strip_suffix("/stream")).and_then(|id| uuid::Uuid::parse_str(id).ok()).filter(|id| control.get_run(*id).is_some());
            if session.is_some() || run.is_some() {
                let stream = EventStream { control: control.clone(), stop, lease, session, run, previous: String::new(), pending: std::io::Cursor::new(Vec::new()) };
                stream.control.clients.fetch_add(1, Ordering::Relaxed);
                thread::spawn(move || { let _ = stream.serve(request); });
                return;
            }
        }
        if method == Method::Get && ["/api/activity", "/api/overview", "/api/profiles", "/api/settings", "/api/stats"].contains(&path) {
            let key = path.trim_start_matches("/api/");
            let value = control.desktop.snapshot.read().unwrap().get(key).cloned();
            if let Some(mut value) = value {
                if key == "activity" { control.registry.overlay_activity(&mut value, &control.approvals()); }
                json(request, 200, value);
            }
            else { json(request, 503, serde_json::json!({"error":"desktop state unavailable"})); }
            return;
        }
        let command = if method == Method::Post && path == "/api/quota/check" {
            Some(super::desktop::Command::Quota(read_json(&mut request)))
        } else if method == Method::Post && path == "/api/stats/report" {
            Some(super::desktop::Command::Report(read_json(&mut request)))
        } else if path == "/api/stats/budget" && matches!(method, Method::Get | Method::Put) {
            Some(super::desktop::Command::Budget((method == Method::Put).then(|| read_json(&mut request))))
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
            let private = control.desktop.snapshot.read().unwrap()["settings"]["privacy"] == true;
            let profiles = if private { json!({}) } else { control.status.read().unwrap().clone() };
            json(request, 200, json!({"version": env!("CARGO_PKG_VERSION"), "role":role,
                "device":cookie_id.map(|id| id.to_string()[..8].to_owned()),
                "providers": providers, "capabilities": control.capabilities(), "active_profiles": profiles, "terminal": terminal}));
            return;
        }
        if method == Method::Post && path == "/api/sessions/new" {
            let mut body = match prompt_body(&mut request) {
                Ok(body) => body,
                Err(code) => { json(request, code, json!({"error":"invalid or oversized prompt"})); return; }
            };
            role.constrain(&mut body);
            let tool = body.get("tool").and_then(|v| v.as_str()).and_then(parse_tool);
            let cwd = body.get("cwd").and_then(|v| v.as_str());
            let prompt = body.get("text").and_then(|v| v.as_str());
            if let (Some(tool), Some(cwd), Some(prompt)) = (tool, cwd, prompt) {
                match control.submit_new_with_options(tool, None, std::path::Path::new(cwd), prompt, &control.settings.read().unwrap(), &body) {
                    Ok(id) => json(request, 200, serde_json::json!({"run_id": id})),
                    Err(error) if error == super::runner::PTY_COMMAND => json(request, 409, json!({"code":"terminal_required", "error":crate::i18n::t("desktop.slash")})),
                    Err(error) => json(request, 409, serde_json::json!({"error": error})),
                }
            } else { json(request, 400, serde_json::json!({"error":"invalid request"})); }
            return;
        }
        if path == "/api/runs" && method == Method::Get {
            json(request, 200, control.registry.pending());
            return;
        }
        if path.starts_with("/api/runs/") {
            let suffix = path.trim_start_matches("/api/runs/");
            let (id, action) = suffix.split_once('/').unwrap_or((suffix, ""));
            if let Ok(id) = uuid::Uuid::parse_str(id) {
                if method == Method::Get && action.is_empty() {
                    if let Some(run) = control.get_run(id) {
                        let mut data = run_json(&run);
                        if run.session_id.is_none() && let Some(turn) = control.registry.lookup(id) {
                            data["prompt"] = turn["prompt"].clone();
                        }
                        data["saved"] = json!(control.registry.synced());
                        json(request, 200, data);
                    } else if let Some(data) = control.registry.lookup(id) {
                        json(request, 200, data);
                    } else { json(request, 404, json!({"error":"run not found"})); }
                    return;
                } else if method == Method::Post && matches!(action, "approve" | "steer") {
                    let body = read_json(&mut request);
                    let result = if action == "approve" { control.respond(id, &body) }
                        else { control.steer(id, body["text"].as_str().unwrap_or("")) };
                    match result {
                        Ok(()) => json(request, 200, json!({"accepted":true})),
                        Err(error) => json(request, 409, json!({"error":error})),
                    }
                    return;
                } else if method == Method::Post && action == "cancel" {
                    let status = if control.cancel(id) { 200 } else { 409 };
                    json(request, status, serde_json::json!({"cancelled": status == 200})); return;
                }
            }
        }
        if method == Method::Post && path.starts_with("/api/sessions/") && path.ends_with("/prompt") {
            let key = path.trim_start_matches("/api/sessions/").trim_end_matches("/prompt");
            let summary = find_session(control, key);
            let mut body = match prompt_body(&mut request) {
                Ok(body) => body,
                Err(code) => { json(request, code, json!({"error":"invalid or oversized prompt"})); return; }
            };
            role.constrain(&mut body);
            if let (Some(summary), Some(prompt)) = (summary, body.get("text").and_then(|v| v.as_str())) {
                let force = body.get("force").and_then(|v| v.as_bool()).unwrap_or(false);
                match control.submit_with_options(&summary, prompt, force, &control.settings.read().unwrap(), &body) {
                    Ok(id) => json(request, 200, serde_json::json!({"run_id": id})),
                    Err(error) if error == super::runner::PTY_COMMAND => json(request, 409, json!({"code":"terminal_required", "reason":crate::i18n::t("desktop.slash")})),
                    Err(error) if error == super::runner::PTY_SESSION => json(request, 409, json!({"code":"terminal_active", "reason":crate::i18n::t("terminal.in_use")})),
                    Err(error) => json(request, 409, json!({"reason": error, "force_allowed":error == super::runner::EXTERNAL_SESSION && summary.can_override_external()})),
                }
            } else { json(request, 404, serde_json::json!({"error":"session not found or invalid prompt"})); }
            return;
        }
        if method == Method::Get && path == "/api/folders" {
            if control.desktop.snapshot.read().unwrap()["settings"]["privacy"] == true {
                json(request, 200, json!({"privacy":true})); return;
            }
            let settings = control.settings.read().unwrap();
            let requested = param(query, "path").and_then(decode).unwrap_or_default();
            let recent: Vec<_> = control.sessions.read().unwrap().iter().filter(|s| s.origin.is_none()).filter_map(|s| s.project_dir.clone()).filter(|p| super::runner::validate_cwd(std::path::Path::new(p), &settings.allowed_roots).is_ok()).take(10).collect();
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
            if let Some(summary) = find_session(control, key) {
                match transcript(control, &summary) {
                    Ok((blocks, truncated, syncing, etag)) => {
                        if header(&request, "If-None-Match").as_deref() == Some(&etag) {
                            respond(request, 304, "application/json", String::new(), &[("ETag", &etag)]);
                        } else {
                            let body = json!({"blocks":blocks,"truncated":truncated,"syncing":syncing,"etag":etag,"saved":control.registry.synced()});
                            respond(request, 200, "application/json", body.to_string(), &[("ETag", &etag)]);
                        }
                    }
                    Err(_) => json(request, 500, json!({"error":"Transcript unavailable"})),
                }
                return;
            }
        }
        if method == Method::Get && path == "/api/sessions" {
            let sessions = control.sessions.read().unwrap().clone();
            let pending = control.registry.missing(&sessions);
            let private = control.desktop.snapshot.read().unwrap()["settings"]["privacy"] == true;
            let terminals = control.terminals();
            let filter = |name| param(query, name).and_then(decode).unwrap_or_default().to_lowercase();
            let tool = filter("tool"); let status = filter("status"); let q = filter("q");
            let limit = param(query, "limit").and_then(|v| v.parse::<usize>().ok()).unwrap_or(200).min(200);
            let recent = chrono::Utc::now() - chrono::Duration::hours(24);
            let offset = param(query, "offset").and_then(|v| v.parse::<usize>().ok()).unwrap_or(0);
            let project = param(query, "project").and_then(decode).unwrap_or_default();
            let ids = param(query, "ids").and_then(decode).unwrap_or_default();
            let pinned: std::collections::HashSet<_> = ids.split(',').filter(|v| !v.is_empty()).collect();
            let data: Vec<_> = pending.iter().chain(sessions.iter()).filter(|s| {
                (tool.is_empty() || s.tool.slug() == tool)
                    && (project.is_empty() || !private && s.project_dir.as_deref() == Some(&project))
                    && (pinned.is_empty() || pinned.contains(super::runner::session_key(s.tool, None, &s.scoped_id()).as_str()))
                    && (status.is_empty() || status.split(',').any(|key| match key.trim() {
                        "working" => s.in_tab(crate::sessions::SessionTab::Working),
                        "uncertain" => s.status == crate::sessions::SessionStatus::Uncertain,
                        "recent" => s.status.busy()
                            || s.last_activity.is_some_and(|time| time >= recent),
                        value => format!("{:?}", s.filter_status()).eq_ignore_ascii_case(value),
                    }))
                    && (q.is_empty() || format!("{} {} {} {} {} {}", if private { "" } else { &s.title }, if private { "" } else { s.project_dir.as_deref().unwrap_or("") },
                        s.model.as_deref().unwrap_or(""), if private { "" } else { s.account_label.as_deref().unwrap_or("") }, s.id, s.scoped_id())
                        .to_lowercase().contains(q.trim()))
            }).skip(offset).take(limit).map(|s| {
                let owned = control.session_run(s).filter(|r| matches!(r.status, super::runner::RunStatus::Running | super::runner::RunStatus::Queued));
                let pty = terminals.iter().find(|pty| pty.holds(s, &super::runner::session_key(s.tool, s.instance, &s.id)));
                let external = owned.is_none() && pty.is_none() && s.external();
                let affinity = if private || s.origin.is_some() || s.instance.is_some() { Value::Null } else {
                    let preferred = s.project_dir.as_ref().and_then(|dir|
                        control.desktop.affinity.read().unwrap().get(&crate::launch::project_key(s.tool, dir)).copied());
                    let dashboard = control.desktop.snapshot.read().unwrap();
                    let profiles = dashboard["profiles"][s.tool.slug()].as_array();
                    let active = profiles.and_then(|rows| rows.iter().find(|row| row["active"] == true));
                    let project = preferred.and_then(|id| profiles?.iter().find(|row| row["id"] == id.to_string()));
                    let mismatch = [s.profile_id, preferred].into_iter().flatten().any(|id|
                        active.is_none_or(|a| a["id"] != id.to_string()));
                    let options: Vec<_> = profiles.into_iter().flatten().filter(|p| p["active"] != true &&
                        [preferred, s.profile_id].into_iter().flatten().any(|id| p["id"] == id.to_string()))
                        .map(|p| json!({"label":p["label"], "id":p["id"]})).collect();
                    json!({"current":active.map(|a| &a["label"]), "preferred":project.map(|a| &a["label"]), "mismatch":mismatch, "options":options})
                };
                let missing_dir = s.origin.is_some() || !s.project_dir.as_ref().is_some_and(|p| std::path::Path::new(p).is_dir());
                serde_json::json!({
                "tool": s.tool, "id": s.id, "origin": s.origin, "scoped_id": s.scoped_id(), "title": if private { "" } else { &s.title },
                "project_dir": if private { None } else { s.project_dir.as_ref() }, "status": s.status, "activity": s.activity, "tab": s.tab(), "filter_status": s.filter_status(), "last_activity": s.last_activity,
                "model": s.model, "affinity":affinity, "account_label": if private { None } else { s.account_label.as_ref() }, "tokens": {"total": s.tokens.effective_total()},
                "execution": s.execution_label(private, chrono::Utc::now()),
                "agents": if private { &[][..] } else { s.agents.as_slice() },
                "owned_run": owned.as_ref().map(run_json), "syncing":s.log_path.is_none() && s.partial_only,
                "pty_id": pty.map(|pty| pty.id),
                "can_send": pty.is_none() && !external && !missing_dir, "send_block_reason": if s.origin.is_some() { Some(crate::i18n::t("sx.wsl_readonly")) } else if pty.is_some() { Some(crate::i18n::t("terminal.in_use")) } else if external { Some(crate::i18n::t("desktop.external")) } else if missing_dir { Some("Session directory is unavailable") } else { None }
            }) }).collect();
            respond(request, 200, "application/json", serde_json::to_string(&data).unwrap(), &[]);
            return;
        }
    }
    if method == Method::Get {
        if matches!(path, "/icon-192.png" | "/icon-512.png") {
            let icon: &[u8] = if path == "/icon-192.png" { include_bytes!("web/icon-192.png") }
                else { include_bytes!("web/icon-512.png") };
            let _ = request.respond(Response::from_data(icon).with_header(Header::from_bytes("Content-Type", "image/png").unwrap()));
            return;
        }
        if path == "/labels.js" {
            static LABELS: std::sync::LazyLock<String> = std::sync::LazyLock::new(|| {
                let labels = |catalog: &str| {
                    let entries: serde_json::Map<String, Value> = serde_json::from_str(catalog).unwrap();
                    entries.into_iter().filter_map(|(key, value)| {
                        let name = key.strip_prefix("remote.web.").or_else(|| key.strip_prefix("terminal."))?;
                        Some((name.to_owned(), value))
                    }).collect::<serde_json::Map<_, _>>()
                };
                let en = labels(include_str!("../../assets/i18n/en.json"));
                let vi = labels(include_str!("../../assets/i18n/vi.json"));
                format!("window.webLabels = {};", json!({"en":en, "vi":vi}))
            });
            respond(request, 200, "text/javascript; charset=utf-8", LABELS.clone(), &[]);
            return;
        }
        let font: Option<&[u8]> = match path {
            "/v1-IBMPlexSans-Regular.ttf" => Some(include_bytes!("../../assets/fonts/IBMPlexSans-Regular.ttf")),
            "/v1-IBMPlexSans-Medium.ttf" => Some(include_bytes!("../../assets/fonts/IBMPlexSans-Medium.ttf")),
            "/v1-IBMPlexSans-SemiBold.ttf" => Some(include_bytes!("../../assets/fonts/IBMPlexSans-SemiBold.ttf")),
            "/v1-IBMPlexMono-Regular.ttf" => Some(include_bytes!("../../assets/fonts/IBMPlexMono-Regular.ttf")),
            "/v1-IBMPlexMono-Medium.ttf" => Some(include_bytes!("../../assets/fonts/IBMPlexMono-Medium.ttf")),
            _ => None,
        };
        if let Some(bytes) = font {
            let _ = request.respond(Response::from_data(bytes)
                .with_header(Header::from_bytes("Content-Type", "font/ttf").unwrap())
                .with_header(Header::from_bytes("Cache-Control", "public, max-age=31536000, immutable").unwrap())
                .with_header(Header::from_bytes("X-Content-Type-Options", "nosniff").unwrap()));
            return;
        }
        let asset = match path {
            "/tokens.css" => Some(("text/css; charset=utf-8", include_str!("web/tokens.css"))),
            "/login.js" => Some(("text/javascript; charset=utf-8", include_str!("web/login.js"))),
            "/" => Some(("text/html; charset=utf-8", include_str!("web/index.html"))),
            "/markdown-it.js" => Some(("text/javascript; charset=utf-8", include_str!("web/markdown-it.js"))),
            "/markdown-it.LICENSE" => Some(("text/plain; charset=utf-8", include_str!("web/markdown-it.LICENSE"))),
            "/markdown-it-footnote.js" => Some(("text/javascript; charset=utf-8", include_str!("web/markdown-it-footnote.js"))),
            "/markdown-it-footnote.LICENSE" => Some(("text/plain; charset=utf-8", include_str!("web/markdown-it-footnote.LICENSE"))),
            "/app.js" => Some(("text/javascript; charset=utf-8", include_str!("web/app.js"))),
            "/app.css" => Some(("text/css; charset=utf-8", include_str!("web/app.css"))),
            "/chat.css" => Some(("text/css; charset=utf-8", include_str!("web/chat.css"))),
            "/xterm.js" => Some(("text/javascript; charset=utf-8", include_str!("web/xterm.js"))),
            "/xterm.css" => Some(("text/css; charset=utf-8", include_str!("web/xterm.css"))),
            "/xterm.LICENSE" => Some(("text/plain; charset=utf-8", include_str!("web/xterm.LICENSE"))),
            "/dashboard.css" => Some(("text/css; charset=utf-8", include_str!("web/dashboard.css"))),
            "/dashboard.js" => Some(("text/javascript; charset=utf-8", include_str!("web/dashboard.js"))),
            "/sw.js" => Some(("text/javascript; charset=utf-8", include_str!("web/sw.js"))),
            "/manifest.webmanifest" => Some(("application/manifest+json; charset=utf-8", include_str!("web/manifest.webmanifest"))),
            "/icon.svg" => Some(("image/svg+xml; charset=utf-8", include_str!("web/icon.svg"))),
            "/terminal" => Some(("text/html; charset=utf-8", include_str!("web/terminal.html"))),
            "/terminal.js" => Some(("text/javascript; charset=utf-8", include_str!("web/terminal.js"))),
            _ => None,
        };
        if let Some((mime, body)) = asset { respond(request, 200, mime, body.into(), &[("Referrer-Policy", "same-origin"), ("X-Frame-Options", "DENY")]); return; }
    }
    respond(request, 404, "text/plain", "Not found".into(), &[]);
}
fn pty_api(mut request: Request, path: &str, control: &SessionControl, stop: Arc<AtomicBool>, terminal_link: &Mutex<Option<TerminalLink>>, lease: Lease) {
    let method = request.method().clone();
    if path == "/api/pty" {
        if method == Method::Get {
            let private = control.desktop.snapshot.read().unwrap()["settings"]["privacy"] == true;
            let terminals: Vec<_> = control.terminals().iter().map(|pty| {
                let mut row = json!({"pty_id":pty.id, "session":pty.info});
                if private { row["session"]["cwd"] = Value::Null; }
                row
            }).collect();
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
                replay: pty.attach(offset), stop, lease, clients: control.clients.clone(),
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
            let session = lookup_session(control, tool, id)
                .ok_or((404, "session not found".into()))?;
            Some(session)
        }
        None => None,
    };
    if session.as_ref().is_some_and(|s| s.origin.is_some()) { return Err((409, crate::i18n::t("sx.wsl_readonly").into())); }
    let cwd = match &session {
        Some(session) => session.project_dir.as_deref().ok_or((409, "session has no project directory".into()))?,
        None => body.get("cwd").and_then(Value::as_str).filter(|cwd| !cwd.is_empty()).ok_or((400, "missing terminal directory".into()))?,
    };
    control.open_terminal(tool, std::path::Path::new(cwd), session.as_ref())
        .map(|id| (id, None)).map_err(|error| (409, error))
}

struct PtyStream {
    lease: Lease,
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
        while !self.stop.load(Ordering::Relaxed) && !self.lease.invalid() {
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
    lease: Lease,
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
            if self.stop.load(Ordering::Relaxed) || self.lease.invalid() { return Ok(0); }
            if !self.previous.is_empty() { thread::sleep(Duration::from_millis(if self.run.is_some() { 250 } else { 850 })); }
            let mut event = String::new();
            if let Some(id) = self.run {
                let Some(run) = self.control.get_run(id) else { return Ok(0); };
                event = format!("data: {}\n\n", run_json(&run));
            } else if let Some(session) = &self.session {
                let current = lookup_session(&self.control, session.tool, &session.scoped_id());
                if let Ok((_, _, _, tag)) = transcript(&self.control, current.as_ref().unwrap_or(session)) {
                    event.push_str(&format!("event: transcript\ndata: {}\n\n", json!({"etag":tag})));
                }
                if let Some(run) = self.control.session_run(session) {
                    event.push_str(&format!("event: run\ndata: {}\n\n", run_json(&run)));
                }
            }
            if event == self.previous { event = ": keepalive\n\n".into(); } else { self.previous = event.clone(); }
            if event.is_empty() { event = ": keepalive\n\n".into(); }
            self.pending = std::io::Cursor::new(event.into_bytes());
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
    lookup_session(control, parse_tool(tool)?, &id)
}
fn lookup_session(control: &SessionControl, tool: crate::providers::ProviderId, id: &str) -> Option<SessionSummary> {
    control.sessions.read().ok()?.iter().find(|s| s.tool == tool && s.scoped_id() == id).cloned()
        .or_else(|| control.registry.summary(tool, id))
}

fn prompt_body(request: &mut Request) -> Result<Value, u16> {
    use std::io::Read;
    const LIMIT: usize = 12 * 1024 * 1024;
    if request.body_length().is_some_and(|n| n > LIMIT) { return Err(413); }
    let mut bytes = Vec::new();
    request.as_reader().take((LIMIT + 1) as u64).read_to_end(&mut bytes).map_err(|_| 400u16)?;
    if bytes.len() > LIMIT { return Err(413); }
    serde_json::from_slice(&bytes).map_err(|_| 400)
}

fn transcript(control: &SessionControl, session: &SessionSummary) -> anyhow::Result<(Vec<super::transcript::Block>, bool, bool, String)> {
    use sha2::{Digest, Sha256};
    let events = crate::sessions::load_session_events(session);
    let mut blocks = Vec::new();
    let mut truncated = false;
    if session.log_path.is_some() && let Ok((events, partial)) = &events && !events.is_empty() {
        if session.origin.is_none() { control.registry.indexed(session, events); }
        blocks = super::transcript::blocks(events, session.timeline_live());
        truncated = *partial;
    }
    let mut syncing = false;
    if blocks.is_empty() {
        if session.origin.is_none() { blocks = control.registry.fallback(session); }
        syncing = !blocks.is_empty();
        if !syncing {
            let (events, partial) = events?;
            blocks = super::transcript::blocks(&events, session.timeline_live());
            truncated = partial;
        }
    }
    let etag = format!("\"{:x}\"", Sha256::digest(serde_json::to_vec(&(&blocks, truncated, syncing))?));
    Ok((blocks, truncated, syncing, etag))
}

fn run_json(run: &super::runner::Run) -> Value {
    let scoped_id = run.session_id.as_ref().map(|id| match run.instance { Some(instance) => format!("@{instance}:{id}"), None => id.clone() });
    json!({"run_id":run.id, "tool":run.tool, "session_id":run.session_id, "scoped_id":scoped_id,
        "state":super::registry::state_name(run.status), "error":run.reason, "output":run.output, "exit_code":run.exit_code,
        "model":run.model, "adapter":run.adapter, "approval":run.approval, "can_steer":run.can_steer, "usage":run.usage})
}
fn login_page(request: Request, terminal: bool, invalid: bool, pairing: bool) {
    let body = include_str!("web/login.html")
        .replace("{{action}}", if terminal { "/login?terminal" } else { "/login" })
        .replace("{{pairing}}", if pairing { "true" } else { "false" })
        .replace("{{visibility}}", if invalid { "" } else { "hidden" });
    respond(request, if invalid { 401 } else { 200 }, "text/html; charset=utf-8", body,
        &[("Referrer-Policy", "same-origin"), ("X-Frame-Options", "DENY")]);
}
fn throttle_failure(request: &Request, failures: &Mutex<super::auth::Failures>) {
    if let Some(ip) = request.remote_addr().map(|addr| addr.ip()) {
        let delay = failures.lock().unwrap().record(ip, Instant::now());
        if delay { thread::sleep(Duration::from_secs(1)); }
    }
}




#[cfg(test)]
impl RemoteServer {
    pub fn is_fixture(&self) -> bool {
        self.threads.is_empty()
    }
    pub fn fixture(devices: Devices) -> Self {
        Self {
            stop: Default::default(),
            threads: vec![],
            address: "192.0.2.10:8080".parse().unwrap(),
            pairing: Default::default(),
            pair_role: Role::Viewer,
            devices: Arc::new(Mutex::new(devices)),
            terminal_link: Default::default(),
        }
    }
}

#[cfg(test)]
pub(super) mod tests {
    use super::*;
    use std::io::{Read, Write};
    pub(crate) fn request(address: SocketAddr, data: &str) -> String {
        let mut socket = std::net::TcpStream::connect(address).unwrap();
        socket.set_read_timeout(Some(Duration::from_secs(3))).unwrap();
        socket.write_all(data.as_bytes()).unwrap();
        let mut result = Vec::new();
        socket.read_to_end(&mut result).unwrap();
        String::from_utf8_lossy(&result).into_owned()
    }

    #[test]
    fn remote_run_survives_restart_and_resolves_only_exact_native_session() {
        use super::super::runner::{Run, RunStatus};
        let root = crate::fsutil::TestDir::new();
        let create = || Arc::new(SessionControl::new(crate::sessions::SessionScanPaths {
            vault_root: root.0.clone(), codex_home: root.0.clone(), claude_config: root.0.clone(), gemini_dir: root.0.clone(),
        }));
        let old = create();
        let instance = Uuid::new_v4();
        let mut run = Run {
            id: Uuid::new_v4(), tool: crate::providers::ProviderId::Codex, session_id: None, instance: Some(instance),
            status: RunStatus::Running, reason: None, output: String::new(), exit_code: None, cwd: root.0.clone(),
            model: None, adapter: "codex-app-server".into(), approval: None, can_steer: false, usage: None,
        };
        old.registry.begin(&run, "fixture question");
        let interrupted = run.id;
        run.id = Uuid::new_v4();
        old.registry.begin(&run, "second question");
        run.session_id = Some("native-123".into());
        old.registry.record(&run);
        let mut activity = json!({"sessions":[]});
        old.registry.overlay_activity(&mut activity, &[run.id].into_iter().collect());
        assert_eq!(activity["sessions"][0]["activity"],"Approval");
        run.output = "fixture response".into();
        run.status = RunStatus::Completed;
        old.registry.record(&run);
        assert!(old.registry.synced());
        drop(old);
        let encrypted = std::fs::read(root.0.join("remote-runs.dpapi")).unwrap();
        assert!(!String::from_utf8_lossy(&encrypted).contains("fixture"));
        let control = create();
        let server = RemoteServer::start("127.0.0.1:0", "test-local".into(), control.clone()).unwrap();
        let get = |path: &str| {
            let response = request(server.address, &format!("GET /api/{path} HTTP/1.0\r\nAuthorization: Bearer test-local\r\n\r\n"));
            assert!(response.starts_with("HTTP/1.0 200"), "{response}");
            serde_json::from_str::<Value>(response.split_once("\r\n\r\n").unwrap().1).unwrap()
        };
        assert_eq!(get("runs")["runs"][0]["run_id"], interrupted.to_string());
        assert_eq!(get(&format!("runs/{interrupted}"))["state"], "interrupted");
        let scoped = format!("@{instance}:native-123");
        assert_eq!(get(&format!("runs/{}", run.id))["scoped_id"], scoped);
        assert!(find_session(&control, "codex/native-123").is_none());
        let path = format!("sessions/codex/%40{instance}%3Anative-123/transcript");
        let body = get(&path);
        assert_eq!(body["syncing"], true);
        assert_eq!(body["blocks"][0]["text"], "second question");
        assert_eq!(body["blocks"][1]["text"], "fixture response");
        let list = get(&format!("sessions?ids=codex%3A%40{instance}%3Anative-123"));
        assert_eq!(list[0]["scoped_id"], scoped);
        assert_eq!(get("sessions?offset=1"), json!([]));
        let mut native = control.registry.summary(run.tool, &scoped).unwrap();
        native.title = "indexed".into();
        native.partial_only = false;
        native.last_activity = Some(chrono::Utc::now());
        let log = root.0.join("rollout-fixture.jsonl");
        let lines = [
            json!({"type":"response_item","payload":{"type":"message","role":"user","content":[{"type":"input_text","text":"second question"}]}}),
            json!({"type":"response_item","payload":{"type":"message","role":"assistant","content":[{"type":"output_text","text":"fixture response"}]}}),
        ];
        std::fs::write(&log, format!("{}\n{}\n", lines[0], lines[1])).unwrap();
        native.log_path = Some(log);
        *control.sessions.write().unwrap() = Arc::new(vec![native]);
        let indexed = get(&path);
        assert_eq!(indexed["syncing"], false);
        assert_ne!(indexed["etag"], body["etag"]);
        assert_eq!(get("sessions").as_array().unwrap().len(), 1);
        assert_eq!(control.registry.lookup(run.id).unwrap()["output"], "");
    }

    #[test]
    fn pairing_is_single_use_and_issues_a_browser_cookie_not_the_master_token() {
        let dir = crate::fsutil::TestDir::new();
        let temp = dir.0.clone();
        let control = Arc::new(SessionControl::new(crate::sessions::SessionScanPaths {
            vault_root: temp.clone(), codex_home: temp.clone(), claude_config: temp.clone(), gemini_dir: temp,
        }));
        let server = RemoteServer::start("127.0.0.1:0", "fixture-token".into(), control).unwrap();
        let slot = auth::Pairing::new(&format!("http://{}/", server.address), Instant::now());
        let body = format!("pair={}", slot.code);
        *server.pairing.lock().unwrap() = Some(slot);
        let login = |origin: &str| request(server.address, &format!(
            "POST /login HTTP/1.0\r\nHost: {}\r\nOrigin: http://{origin}\r\nContent-Length: {}\r\n\r\n{body}",
            server.address, body.len()));
        assert!(login("other.invalid").starts_with("HTTP/1.0 403"));
        let response = login(&server.address.to_string());
        assert!(response.starts_with("HTTP/1.0 303") && !response.contains("fixture-token"));
        let cookie = response.lines().find_map(|line| line.strip_prefix("Set-Cookie: ")).unwrap().split(';').next().unwrap();
        let page = request(server.address, &format!("GET / HTTP/1.0\r\nCookie: {cookie}\r\n\r\n"));
        assert!(page.starts_with("HTTP/1.0 200"));
        assert!(login(&server.address.to_string()).starts_with("HTTP/1.0 401"));
        for action in ["GET /terminal", "GET /api/pty", "GET /api/devices", "PUT /api/devices", "DELETE /api/devices", "POST /api/sessions/new",
            "POST /api/runs/id/approve", "PUT /api/settings", "POST /api/profiles/id/switch"] {
            let reply = request(server.address, &format!("{action} HTTP/1.0\r\nCookie: {cookie}\r\nContent-Length: 0\r\n\r\n"));
            assert!(reply.starts_with("HTTP/1.0 403"), "{action}: {reply}");
        }
        let id = auth::device_id(cookie.split_once('=').unwrap().1).unwrap();
        let (role, lease) = server.devices.lock().unwrap().lookup(id, chrono::Utc::now().timestamp()).unwrap();
        assert_eq!(role, Role::Viewer);
        assert!(!lease.invalid());
        let body = json!({"id":id,"role":"chat"}).to_string();
        let admin = |method| request(server.address, &format!("{method} /api/devices HTTP/1.0\r\nAuthorization: Bearer fixture-token\r\nContent-Length: {}\r\n\r\n{body}",body.len()));
        let changed = admin("PUT");
        assert!(changed.contains("\"role\":\"chat\"") && !changed.contains("fixture-token"));
        assert!(lease.invalid());
        assert!(admin("DELETE").ends_with("[]"));
        assert!(Devices::load(&dir.0).unwrap().lookup(id, chrono::Utc::now().timestamp()).is_none());
        let page = request(server.address, &format!("GET /api/status HTTP/1.0\r\nCookie: {cookie}\r\n\r\n"));
        assert!(page.starts_with("HTTP/1.0 401"));
    }

    #[test]
    fn conpty_cmd_streams_output_before_exit_and_blocks_forced_send() {
        use std::io::{BufRead, BufReader};
        let dir = crate::fsutil::TestDir::new();
        let temp = dir.0.clone();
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
        let link = server.terminal_url(&session, "/model");
        assert!(!link.contains("token="));
        let ticket = link.split_once("#ticket=").unwrap().1;
        let ticket_login = format!("POST /login?terminal HTTP/1.0\r\nContent-Length: 43\r\n\r\nticket={ticket}");
        let response = request(server.address, &ticket_login);
        assert!(response.starts_with("HTTP/1.0 303") && response.contains("Location: /terminal\r\n"));
        assert!(request(server.address, &ticket_login).starts_with("HTTP/1.0 401"));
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
        for (method,path,body) in [("POST","/api/stats/report",r#"{"span":"7d","group":"day"}"#), ("POST","/api/quota/check",r#"{"provider":"codex"}"#), ("POST","/api/profiles/00000000-0000-0000-0000-000000000001/switch",r#"{"force":true}"#), ("PUT","/api/settings",r#"{"theme":"Dark"}"#), ("PUT","/api/stats/budget",r#"{"amount":25}"#)] {
            let bridge=control.desktop.clone();
            let worker=std::thread::spawn(move || loop {
                let commands=std::mem::take(&mut *bridge.commands.lock().unwrap());
                if let Some((command,reply))=commands.into_iter().next() {
                    let status=match command {Command::Budget(v) => {assert_eq!(v.unwrap()["amount"],25);200}, Command::Report(v) => {assert_eq!(v["span"],"7d");200}, Command::Quota(v) => {assert_eq!(v["provider"],"codex");202}, Command::Switch(_,v) => {assert_eq!(v["force"],true);409}, Command::Settings(v) => {assert_eq!(v["theme"],"Dark");200}};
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
    fn private_session_filters_never_match_hidden_fields() {
        let dir = crate::fsutil::TestDir::new();
        let temp = dir.0.clone();
        let control = Arc::new(SessionControl::new(crate::sessions::SessionScanPaths {
            vault_root: temp.clone(), codex_home: temp.clone(), claude_config: temp.clone(), gemini_dir: temp,
        }));
        control.desktop.snapshot.write().unwrap()["settings"] = json!({"privacy":true});
        let row: SessionSummary = serde_json::from_value(json!({
            "tool":"codex", "id":"session-a", "status":"Idle", "activity":"Completed", "project_dir":"hidden-project",
            "account_label":"hidden-account", "title":"hidden-title", "file_size":0, "partial_only":false,
            "tokens":{"input_tokens":0,"output_tokens":0,"cache_read_tokens":0,"cache_write_tokens":0,"total_tokens":0}
        })).unwrap();
        let mut finished = row.clone();
        finished.id = "session-b".into();
        finished.status = crate::sessions::SessionStatus::Finished;
        *control.sessions.write().unwrap() = Arc::new(vec![row, finished]);
        let web = RemoteServer::start("127.0.0.1:0", "test".into(), control.clone()).unwrap();
        let fetch = |query| request(web.address, &format!("GET /api/sessions?{query} HTTP/1.0\r\nAuthorization: Bearer test\r\n\r\n"));
        assert!(fetch("status=working").ends_with("[]"));
        let data = fetch("status=completed");
        assert!(data.contains("session-a") && !data.contains("session-b") && !data.contains("hidden-"));
        assert!(fetch("status=waiting").ends_with("[]"));
        assert!(fetch("status=idle").ends_with("[]"));
        assert!(fetch("status=completed").contains(r#""filter_status":"completed""#));
        assert!(fetch("status=finished").contains("session-b"));
        let mut unclear = control.sessions.read().unwrap()[0].clone();
        unclear.id = "session-c".into();
        unclear.status = crate::sessions::SessionStatus::Uncertain;
        unclear.activity = crate::sessions::Activity::Inferred;
        Arc::make_mut(&mut *control.sessions.write().unwrap()).push(unclear);
        let working = fetch("status=working");
        assert!(working.contains("session-c") && !working.contains("session-a"));
        assert!(fetch("status=uncertain").contains(r#""tab":"working""#));
        let combined = fetch("status=completed%2Cfinished");
        assert!(combined.contains("session-a") && combined.contains("session-b"));
        let limited = fetch("status=waiting%2Cfinished&limit=1");
        assert!(limited.contains("session-b") && !limited.contains("session-a"));
        assert!(fetch("").contains("session-b"));
        assert!(fetch("q=hidden").ends_with("[]"));
        assert!(fetch("project=hidden-project").ends_with("[]"));
        let preferred = Uuid::new_v4();
        control.desktop.affinity.write().unwrap().insert("codex:hidden-project".into(), preferred);
        *control.desktop.snapshot.write().unwrap() = json!({"settings":{"privacy":false},
            "profiles":{"codex":[{"id":preferred,"label":"Preferred"},{"id":Uuid::new_v4(),"label":"Other","active":true}]}});
        let response = fetch("status=completed");
        let data: Value = serde_json::from_str(response.split_once("\r\n\r\n").unwrap().1).unwrap();
        assert_eq!(data[0]["affinity"]["mismatch"], true);
        assert_eq!(data[0]["affinity"]["options"][0]["id"], preferred.to_string());

        let mut wsl = control.sessions.read().unwrap()[0].clone();
        wsl.origin = Some("Debian".into());
        *control.sessions.write().unwrap() = Arc::new(vec![wsl.clone()]);
        let response = fetch("status=completed");
        let data: Value = serde_json::from_str(response.split_once("\r\n\r\n").unwrap().1).unwrap();
        assert_eq!(data[0]["origin"], "Debian");
        assert_eq!(data[0]["scoped_id"], "@wsl:Debian:session-a");
        assert!(data[0]["affinity"].is_null());
        assert_eq!(data[0]["can_send"], false);
        let reason = crate::i18n::t("sx.wsl_readonly");
        assert_eq!(data[0]["send_block_reason"], reason);
        assert_eq!(control.submit(&wsl, "test", true, &Default::default()).unwrap_err(), reason);
        assert_eq!(control.open_terminal(wsl.tool, &dir.0, Some(&wsl)).unwrap_err(), reason);
    }

    #[test]
    fn server_requires_auth_and_accepts_login_cookie() {
        let dir = crate::fsutil::TestDir::new();
        let temp = dir.0.clone();
        let control = Arc::new(SessionControl::new(crate::sessions::SessionScanPaths { vault_root: temp.clone(), codex_home: temp.clone(), claude_config: temp.clone(), gemini_dir: temp }));
        let fixture: SessionSummary = serde_json::from_value(serde_json::json!({
            "tool":"claude", "id":"fixture-session", "project_dir":std::env::temp_dir().to_string_lossy(), "started":null,
            "last_activity":null, "status":"Running", "account_label":null, "title":"fixture",
            "model":"SampleModel", "log_path":null, "file_size":0, "tokens":{"input_tokens":0,"output_tokens":0,"cache_read_tokens":0,"cache_write_tokens":0,"total_tokens":0}, "partial_only":false, "note":null
        })).unwrap();
        *control.sessions.write().unwrap() = Arc::new(vec![fixture]);
        let server = RemoteServer::start("127.0.0.1:0", "fixture-token".into(), control).unwrap();
        let unauthorized = request(server.address, "GET /api/sessions HTTP/1.0\r\n\r\n");
        assert!(unauthorized.starts_with("HTTP/1.0 401"), "{unauthorized}");
        let body = "token=fixture-token";
        let login = request(server.address, &format!("POST /login HTTP/1.0\r\nContent-Length: {}\r\n\r\n{body}", body.len()));
        assert!(login.starts_with("HTTP/1.0 303"), "{login}");
        assert!(login.contains("aisw_token=") && login.contains("HttpOnly; SameSite=Strict") && !login.contains("fixture-token"));
        let cookie = login.lines().find_map(|line| line.strip_prefix("Set-Cookie: ")).unwrap().split(';').next().unwrap();
        let sessions = request(server.address, &format!("GET /api/sessions?status=working HTTP/1.0\r\nCookie: {cookie}\r\n\r\n"));
        assert!(sessions.starts_with("HTTP/1.0 200"), "{sessions}");
        assert!(sessions.contains("fixture-session"));
        assert!(!sessions.split("\r\n\r\n").last().unwrap().contains("fixture-token"));
        let status = request(server.address, "GET /api/status HTTP/1.0\r\nAuthorization: Bearer fixture-token\r\n\r\n");
        let body = status.split("\r\n\r\n").last().unwrap();
        assert!(!body.contains("fixture-token") && !body.contains("credential") && !body.contains("snapshot"));
        let bearer = request(server.address, "GET /api/sessions HTTP/1.0\r\nAuthorization: Bearer fixture-token\r\n\r\n");
        assert!(bearer.starts_with("HTTP/1.0 200"));
        let search = request(server.address, "GET /api/sessions?q=samplemodel HTTP/1.0\r\nAuthorization: Bearer fixture-token\r\n\r\n");
        assert!(search.contains("fixture-session"));
        let recent = request(server.address, "GET /api/sessions?status=recent HTTP/1.0\r\nAuthorization: Bearer fixture-token\r\n\r\n");
        assert!(recent.contains("fixture-session"));
        let static_page = request(server.address, "GET / HTTP/1.0\r\n\r\n");
        assert!(static_page.starts_with("HTTP/1.0 303") && static_page.contains("Location: /login\r\n"));
        let form = request(server.address, "GET /login HTTP/1.0\r\n\r\n");
        assert!(form.contains("/app.css") && form.contains("type=\"password\"") && form.contains("role=\"alert\" hidden") && !form.contains("{{"));
        for path in ["/login", "/", "/terminal"] {
            let response = request(server.address, &format!("GET {path} HTTP/1.0\r\nCookie: {cookie}\r\n\r\n"));
            assert!(response.starts_with("HTTP/1.0 200") && response.contains("/tokens.css"));
            assert!(response.contains("Content-Security-Policy: default-src 'self'") && response.contains("font-src 'self'"));
            assert!(response.contains("X-Frame-Options: DENY") && response.contains("Cache-Control: no-store"));
        }
        for name in ["labels.js", "login.js", "dashboard.js", "sw.js?v=2"] {
            let script = request(server.address, &format!("GET /{name} HTTP/1.0\r\n\r\n"));
            assert!(script.starts_with("HTTP/1.0 200") && script.contains("Content-Type: text/javascript"));
            if name == "labels.js" {
                assert!(script.contains("window.webLabels = ") && script.contains("\"vi\":") && script.contains("\"en\":"));
                assert!(script.contains("\"shown\":") && !script.contains("quota_strategy"));
            }
        }
        let css = request(server.address, "GET /tokens.css HTTP/1.0\r\n\r\n");
        assert!(css.contains("Content-Type: text/css") && css.matches("font-display: swap").count() == 5);
        assert_eq!(css.matches("src: url(").count(), 5);
        for line in css.lines().filter(|line| line.contains("src: url(")) {
            let path = line.split('"').nth(1).unwrap();
            assert!(path.starts_with("/v1-"));
            let font = request(server.address, &format!("GET {path} HTTP/1.0\r\n\r\n"));
            assert!(font.starts_with("HTTP/1.0 200") && font.contains("Content-Type: font/ttf"));
            assert!(font.contains("max-age=31536000, immutable") && font.contains("\r\n\r\n\0\x01\0\0"));
        }
        assert!(request(server.address, "GET /v1-unknown.ttf HTTP/1.0\r\n\r\n").starts_with("HTTP/1.0 404"));
        let bad = request(server.address, "POST /login HTTP/1.0\r\nContent-Length: 11\r\n\r\ntoken=wrong");
        assert!(bad.starts_with("HTTP/1.0 401") && bad.contains("role=\"alert\" >") && !bad.contains("wrong"));
        let terminal = request(server.address, "GET /terminal HTTP/1.0\r\n\r\n");
        assert!(terminal.contains("Location: /login?terminal"));
        let logout = request(server.address, "POST /logout HTTP/1.0\r\nContent-Length: 0\r\n\r\n");
        assert!(logout.contains("Max-Age=0") && logout.contains("Location: /login"));
        let transcript = request(server.address, "GET /api/sessions/claude/fixture-session/transcript HTTP/1.0\r\nAuthorization: Bearer fixture-token\r\n\r\n");
        assert!(transcript.starts_with("HTTP/1.0 200"), "{transcript}");
        let etag = transcript.lines().find_map(|line| line.strip_prefix("ETag: ").or_else(|| line.strip_prefix("Etag: "))).unwrap().trim();
        let cached = request(server.address, &format!("GET /api/sessions/claude/fixture-session/transcript HTTP/1.0\r\nAuthorization: Bearer fixture-token\r\nIf-None-Match: {etag}\r\n\r\n"));
        assert!(cached.starts_with("HTTP/1.0 304"), "{cached}");
        let prompt = r#"{"text":"fixture"}"#;
        let blocked = request(server.address, &format!("POST /api/sessions/claude/fixture-session/prompt HTTP/1.0\r\nAuthorization: Bearer fixture-token\r\nContent-Length: {}\r\n\r\n{prompt}", prompt.len()));
        assert!(blocked.starts_with("HTTP/1.0 409"), "{blocked}");
    }

    #[test]
    fn web_tokens_match_desktop() {
        use crate::ui_theme::{self as ui, Palette, Tone};
        let css = include_str!("web/tokens.css");
        for (selector, dark) in [(":root {", true), (":root[data-theme=light] {", false)] {
            let block = css.split_once(selector).unwrap().1.split_once('}').unwrap().0;
            let p = Palette::from_dark(dark);
            for (key, color) in [
                ("canvas", p.canvas), ("panel", p.panel), ("border", p.border),
                ("row-selected", p.row_selected), ("control-border", p.control_border),
                ("divider", p.divider), ("text", p.text), ("text-muted", p.text_muted),
                ("text-strong", p.text_strong), ("primary", p.primary), ("bar-active", p.bar_active),
                ("bar-other", p.bar_other), ("accent", p.accent), ("active-dot", p.active_dot),
                ("warning", p.warning), ("hatch", p.hatch), ("success", p.tone(Tone::Success).2),
                ("danger", p.tone(Tone::Danger).2),
            ] {
                let [r,g,b,_] = color.to_array();
                assert!(block.contains(&format!("--{key}: #{r:02X}{g:02X}{b:02X};")), "{selector} {key}");
            }
        }
        for (key, size) in [
            ("xs", ui::XS), ("sm", ui::SM), ("md", ui::MD), ("lg", ui::LG), ("xl", ui::XL),
            ("radius", ui::RADIUS as f32), ("target", ui::PRIMARY_HEIGHT), ("page", ui::PAGE),
            ("heading", ui::PANEL), ("section", ui::SECTION), ("body", ui::BODY), ("secondary", ui::SECONDARY),
        ] {
            assert!(css.contains(&format!("--{key}: {size}px;")), "{key}");
        }
    }

    #[test]
    fn web_session_links_are_styled_without_underline() {
        let css = include_str!("web/app.css");
        assert!(css.contains("#live-terminal-links a"));
        assert!(css.contains("#pending-links a"));
        assert!(css.contains("text-decoration: none;"));
    }
}
