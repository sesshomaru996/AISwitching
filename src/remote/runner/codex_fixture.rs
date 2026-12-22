use super::*;
use tiny_http::{Header, Response, Server};

#[test]
#[ignore = "Requires codex CLI; uses a local synthetic Responses endpoint and isolated CODEX_HOME"]
fn codex_real_cli_create_and_resume() {
    let root = crate::fsutil::TestDir::new();
    let cwd = root.0.join("work");
    std::fs::create_dir(&cwd).unwrap();
    let instance = Uuid::new_v4();
    let c = process_tests::control(&root.0);
    let home = root.0.join("instances").join(instance.to_string());
    std::fs::create_dir_all(&home).unwrap();
    let server = Server::http("127.0.0.1:0").unwrap();
    std::fs::write(
        home.join("config.toml"),
        format!(
            r#"
model = "gpt-5"
model_provider = "fixture"
[model_providers.fixture]
name = "fixture"
base_url = "http://{}/v1"
wire_api = "responses"
request_max_retries = 0
stream_max_retries = 0

[analytics]
enabled = false
"#,
            server.server_addr()
        ),
    )
    .unwrap();
    let worker = thread::spawn(move || {
        let start = Instant::now();
        let mut replies = 0;
        while replies < 2 && start.elapsed() < Duration::from_secs(30) {
            let Some(mut req) = server.recv_timeout(Duration::from_millis(500)).unwrap() else {
                continue;
            };
            if !req.url().ends_with("/responses") {
                let _ = req.respond(Response::empty(404));
                continue;
            }
            let mut buf = Vec::new();
            req.as_reader().read_to_end(&mut buf).unwrap();
            replies += 1;
            let request: Value = serde_json::from_slice(&buf).expect("local Responses JSON");
            let input = request["input"].as_array().unwrap();
            let last_user = input.iter().rev().find(|item| item["role"] == "user").unwrap();
            let expected = if replies == 1 { "fixture prompt" } else { "fixture followup" };
            assert_eq!(last_user["content"][0]["text"], expected);
            assert_eq!(last_user["content"].as_array().unwrap().len(), 1);
            if replies == 2 {
                for previous in ["fixture prompt", "answer-1"] {
                    assert_eq!(input.iter().filter(|item| item["content"][0]["text"] == previous).count(), 1);
                }
            }
            let text = format!("answer-{replies}");
            let item = json!({"type":"message","role":"assistant","id":"msg_1","status":"completed","content":[{"type":"output_text","text":text,"annotations":[]}]});
            let events = [
                json!({"type":"response.created","response":{"id":"resp_1","status":"in_progress"}}),
                json!({"type":"response.output_item.added","output_index":0,"item":{"type":"message","role":"assistant","id":"msg_1","status":"in_progress","content":[]}}),
                json!({"type":"response.output_text.delta","delta":text,"output_index":0,"content_index":0,"item_id":"msg_1"}),
                json!({"type":"response.output_item.done","output_index":0,"item":item}),
                json!({"type":"response.completed","response":{"id":"resp_1","status":"completed","output":[item],"usage":{"input_tokens":5,"output_tokens":1,"total_tokens":6}}}),
            ];
            let sse: String = events.iter().map(|event| format!("data: {event}\n\n")).collect();
            req.respond(
                Response::from_string(sse)
                    .with_header(Header::from_bytes("Content-Type", "text/event-stream").unwrap()),
            )
            .unwrap();
        }
        replies
    });
    let settings = RemoteSettings {
        codex_sandbox: "read-only".into(),
        turn_timeout_minutes: 1,
        ..Default::default()
    };
    let first = c
        .submit_new(ProviderId::Codex, Some(instance), &cwd, "fixture prompt", &settings)
        .unwrap();
    let run = process_tests::wait(&c, first);
    assert_eq!(run.status, RunStatus::Completed, "{run:?}");
    assert_eq!(run.output.trim(), "answer-1");
    let sid = run.session_id.unwrap();
    let mut sessions = sessions::codex::scan_sessions(&mut Default::default(), &home, &Default::default(), chrono::Utc::now());
    assert_eq!(sessions.len(), 1);
    let mut session = sessions.pop().unwrap();
    assert_eq!(session.id, sid);
    session.instance = Some(instance);
    // Recover before indexing, then resume from the web endpoint using the scoped thread.
    drop(c);
    let c = Arc::new(process_tests::control(&root.0));
    *c.settings.write().unwrap() = settings;
    let token = Uuid::new_v4().to_string();
    let web = crate::remote::api::RemoteServer::start("127.0.0.1:0", token.clone(), c.clone()).unwrap();
    let fetch = |path: &str, body: &str| {
        let method = if body.is_empty() { "GET" } else { "POST" };
        let response = crate::remote::api::tests::request(
            web.address,
            &format!(
                "{method} /api/{path} HTTP/1.0\r\nAuthorization: Bearer {token}\r\nContent-Length: {}\r\n\r\n{body}",
                body.len()
            ),
        );
        assert!(response.starts_with("HTTP/1.0 200"), "{response}");
        serde_json::from_str::<Value>(response.split_once("\r\n\r\n").unwrap().1).unwrap()
    };
    let base = format!("sessions/codex/%40{instance}%3A{sid}");
    let restored = fetch(&format!("runs/{first}"), "");
    assert_eq!(restored["scoped_id"], session.scoped_id().as_ref());
    assert_eq!(fetch(&format!("{base}/transcript"), "")["syncing"], true);
    *c.sessions.write().unwrap() = Arc::new(vec![session]);
    let original = fetch(&format!("{base}/transcript"), "");
    assert_eq!(original["syncing"], false);
    assert!(original.to_string().contains("answer-1"));
    let result = fetch(
        &format!("{base}/prompt"),
        r#"{"text":"fixture followup","force":true,"permission":"read-only"}"#,
    );
    let next = Uuid::parse_str(result["run_id"].as_str().unwrap()).unwrap();
    let resumed = process_tests::wait(&c, next);
    assert_eq!(resumed.status, RunStatus::Completed, "{resumed:?}");
    assert_eq!(resumed.output.trim(), "answer-2");
    assert_eq!(resumed.session_id, Some(sid));
    let transcript = fetch(&format!("{base}/transcript"), "").to_string();
    assert!(transcript.contains("answer-1") && transcript.contains("answer-2"));
    assert_eq!(worker.join().unwrap(), 2);
}
