use std::{net::SocketAddr, sync::{Arc, Mutex, RwLock, atomic::{AtomicBool, Ordering}}, thread::{self, JoinHandle}, time::{Duration, Instant}};
use tiny_http::{Header, Method, Request, Response, Server};
use crate::sessions::SessionSummary;

#[derive(Default)]
pub struct SessionControl {
    pub sessions: RwLock<Arc<Vec<SessionSummary>>>,
}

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
                        handle(request, &token, &control, &failures);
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
fn handle(mut request: Request, token: &str, control: &SessionControl, failures: &Mutex<super::auth::Failures>) {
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
            let data: Vec<_> = sessions.iter().map(|s| serde_json::json!({
                "tool": s.tool, "id": s.id, "scoped_id": s.scoped_id(), "title": s.title,
                "project_dir": s.project_dir, "status": s.status, "last_activity": s.last_activity,
                "model": s.model, "account_label": s.account_label, "tokens": {"total": s.tokens.effective_total()}
            })).collect();
            respond(request, 200, "application/json", serde_json::to_string(&data).unwrap(), &[]);
            return;
        }
    }
    respond(request, 404, "text/plain", "Not found".into(), &[]);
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
    fn server_requires_auth_and_accepts_login_cookie() {
        let control = Arc::new(SessionControl::default());
        let fixture: SessionSummary = serde_json::from_value(serde_json::json!({
            "tool":"claude", "id":"fixture-session", "project_dir":null, "started":null,
            "last_activity":null, "status":"Finished", "account_label":null, "title":"fixture",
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
        let bearer = request(server.address, "GET /api/sessions HTTP/1.0\r\nAuthorization: Bearer fixture-token\r\n\r\n");
        assert!(bearer.starts_with("HTTP/1.0 200"));
    }
}



