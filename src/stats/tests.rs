use super::*;
use crate::fsutil::TestDir;
use chrono::FixedOffset;
use std::io::Write;
#[test]
fn local_periods() {
    let t =
        parse_rfc3339("2025-12-31T17:15:00Z").unwrap().with_timezone(&FixedOffset::east_opt(7
                            * 3600).unwrap());
    for (i, want) in
        ["2026-01-01 00", "2026-01-01", "2025-12-29", "2026-01",
                        "2026"].iter().enumerate() {
        assert_eq!(period(t,i),*want);
    }
}

fn fixture(tool: ProviderId, s: &str) -> Entry {
    let dir = TestDir::new();
    let path = dir.0.join("test.jsonl");
    fs::write(&path, s).unwrap();
    read_file(&path, tool, Entry::default()).unwrap()
}

fn totals(e: &Entry) -> Counts {
    let mut n = Counts::default();
    for b in e.rows() { n.add(b.total); }
    n
}

#[test]
fn claude_dedupe() {
    let line =
        r#"{"timestamp":"2026-01-01T00:00:00Z","type":"assistant","message":{"id":"m","model":"claude-sonnet-4","content":[{"type":"tool_use","id":"t"}],"usage":{"input_tokens":8,"cache_creation_input_tokens":3}}}"#;
    let n =
        totals(&fixture(ProviderId::Claude, &format!("{line}\n{line}\n")));
    assert_eq!((n.input,n.write,n.tools),(8,3,1));
}

#[test]
fn codex_last() {
    let mut s = String::new();
    for v in [10, 20, 30, 40] {
        if v % 20 == 10 {
            s.push_str("{\"timestamp\":\"2026-01-01T00:00:00Z\",\"type\":\"event_msg\",\"payload\":{\"type\":\"user_message\"}}\n");
        }
        s +=
            &format!("{{\"timestamp\":\"2026-01-01T00:00:10Z\",\"type\":\"event_msg\",\"payload\":{{\"type\":\"token_count\",\"info\":{{\"total_token_usage\":{{\"input_tokens\":{v}}}}}}}}}\n");
    }
    let n = totals(&fixture(ProviderId::Codex, &s));
    assert_eq!((n.input,n.turns),(40,2));
}

#[test]
fn tail_rebuild() {
    let dir = TestDir::new();
    let path = dir.0.join("transcript.jsonl");
    let cache = dir.0.join("stats_index.json");
    let line =
        "{\"created_at\":\"2026-01-01T00:00:00Z\",\"type\":\"USER_INPUT\",\"content\":\"private text\"}\n";
    fs::write(&path, line).unwrap();
    let scan =
        ||
            index(&cache, vec![(path.clone(),ProviderId::Agy)],
                    |_, _| {}).unwrap();
    let mut first = scan();
    assert_eq!(first[&path].offset,line.len() as u64);
    // A full reparse would lose this marker, even if the totals looked right.
    first.get_mut(&path).unwrap().project = "cached".into();
    fs::write(&cache, serde_json::to_vec(&first).unwrap()).unwrap();
    fs::OpenOptions::new().append(true).open(&path).unwrap().write_all(line.as_bytes()).unwrap();
    let second = scan();
    assert_eq!(second[&path].project, "cached");
    assert_eq!(totals(&second[&path]).turns,2);
    assert!(!fs::read_to_string(&cache).unwrap().contains("private text"));
    fs::write(&cache, "{").unwrap();
    assert_eq!(totals(&scan()[&path]).turns,2);
}

#[test]
fn replaced_log_is_not_mistaken_for_an_append() {
    let dir = TestDir::new();
    let path = dir.0.join("transcript.jsonl");
    let line = "{\"created_at\":\"2026-01-01T00:00:00Z\",\"type\":\"USER_INPUT\"}\n";
    fs::write(&path, line).unwrap();
    let before = read_file(&path, ProviderId::Agy, Entry::default()).unwrap();
    fs::write(&path, line.replace("USER_INPUT", "ASSISTANT_RESPONSE")).unwrap();
    let after = read_file(&path, ProviderId::Agy, before).unwrap();
    assert_eq!(totals(&after).turns, 0);
}

#[test]
fn pricing_csv() {
    let n = Counts { input: 1_000_000, ..Default::default() };
    assert_eq!(pricing::price(&defaults(), None, "gpt-4o-mini-2024", n), Some(0.15));
    assert_eq!(pricing::price(&defaults(), None, "unknown", n), None);
    assert_eq!(quote("a,\"b"),"\"a,\"\"b\"");
}

#[test]
fn paired_idle() {
    let e =
        fixture(ProviderId::Codex,
            r#"
{"timestamp":"2026-01-01T00:00:00Z","type":"response_item","payload":{"type":"message","role":"user"}}
{"timestamp":"2026-01-01T00:00:01Z","type":"event_msg","payload":{"type":"user_message"}}
{"timestamp":"2026-01-01T00:00:10Z","type":"event_msg","payload":{"type":"token_count","info":{"last_token_usage":{"input_tokens":80}}}}
{"timestamp":"2026-01-01T00:00:20Z","type":"event_msg","payload":{"type":"token_count","info":{"last_token_usage":{"input_tokens":110,"cached_input_tokens":10}}}}
{"timestamp":"2026-01-01T01:00:00Z","type":"event_msg","payload":{"type":"task_complete"}}
"#);
    let n = totals(&e);
    assert_eq!((n.turns,n.seconds,n.input,n.read),(1,20,100,10));
}
