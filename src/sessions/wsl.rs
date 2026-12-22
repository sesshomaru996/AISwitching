use super::*;
use std::{
    process::Command,
    sync::{Arc, Weak},
    thread::JoinHandle,
    time::{Duration, Instant},
};

const INTERVAL: Duration = Duration::from_secs(30);

fn parse_list(bytes: &[u8]) -> Vec<String> {
    let units: Vec<_> = bytes
        .chunks_exact(2)
        .map(|pair| u16::from_le_bytes([pair[0], pair[1]]))
        .filter(|&c| c != 0 && c != 0xfeff)
        .collect();
    String::from_utf16_lossy(&units)
        .lines()
        .map(str::trim)
        // Accept only distro identifiers, never localized diagnostics or path components.
        .filter(|name| {
            !name.is_empty()
                && !name.starts_with('.')
                && !name.ends_with('.')
                && name
                    .bytes()
                    .all(|c| c.is_ascii_alphanumeric() || b"-_.".contains(&c))
                && !name.eq_ignore_ascii_case("docker-desktop")
                && !name.eq_ignore_ascii_case("docker-desktop-data")
        })
        .map(str::to_owned)
        .collect()
}

fn running() -> Vec<String> {
    let Some(system) = std::env::var_os("SystemRoot") else {
        return vec![];
    };
    let exe = PathBuf::from(system).join(r"System32\wsl.exe");
    process::hidden_output(Command::new(exe).args(["-l", "--running", "-q"]))
        .map(|bytes| parse_list(&bytes))
        .unwrap_or_default()
}

#[derive(Default)]
pub(crate) struct Worker {
    last: Option<Instant>,
    distros: HashMap<String, Distro>,
}

#[derive(Default)]
struct Distro {
    active: Arc<()>,
    pending: Option<JoinHandle<(SummaryCache, Vec<SessionSummary>)>>,
    cache: SummaryCache,
    rows: Vec<SessionSummary>,
}

impl Worker {
    pub(crate) fn refresh(&mut self, enabled: bool, all: &mut Vec<SessionSummary>) {
        self.poll(enabled, Instant::now(), running, |name| {
            PathBuf::from(r"\\wsl.localhost").join(name)
        });
        if !self.distros.is_empty() {
            for distro in self.distros.values() {
                all.extend_from_slice(&distro.rows);
            }
            sort_sessions(all);
        }
    }

    fn poll(
        &mut self,
        enabled: bool,
        now: Instant,
        list: impl FnOnce() -> Vec<String>,
        root: impl Fn(&str) -> PathBuf,
    ) {
        if !enabled {
            self.distros.clear();
            return;
        }
        for distro in self.distros.values_mut() {
            if distro.pending.as_ref().is_some_and(JoinHandle::is_finished) {
                if let Ok((cache, rows)) = distro.pending.take().unwrap().join() {
                    distro.cache = cache;
                    distro.rows = rows;
                }
            }
        }
        if self
            .last
            .is_some_and(|last| now.duration_since(last) < INTERVAL)
        {
            return;
        }
        self.last = Some(now);
        let names = list();
        self.distros.retain(|name, _| names.contains(name));
        // Only a fresh listing authorizes a scan. Never queue work behind a hung share.
        for name in names {
            let distro = self.distros.entry(name.clone()).or_default();
            if distro.pending.is_some() {
                continue;
            }
            let path = root(&name);
            let active = Arc::downgrade(&distro.active);
            let mut cache = std::mem::take(&mut distro.cache);
            distro.pending = std::thread::Builder::new()
                .name("session-wsl".into())
                .spawn(move || {
                    let rows = scan(&name, &path, &mut cache, active);
                    (cache, rows)
                })
                .ok();
        }
    }
}

fn scan(
    name: &str,
    root: &Path,
    cache: &mut SummaryCache,
    active: Weak<()>,
) -> Vec<SessionSummary> {
    let mut rows = Vec::new();
    if active.strong_count() == 0 {
        return rows;
    }
    let homes = std::fs::read_dir(root.join("home"))
        .into_iter()
        .flatten()
        .flatten()
        .filter(|entry| entry.file_type().is_ok_and(|ty| ty.is_dir()))
        .map(|entry| entry.path());
    let inputs = ScanInputs {
        wsl: true,
        ..Default::default()
    };
    let now = Utc::now();
    cache.wsl = Some(active.clone());
    for home in std::iter::once(root.join("root")).chain(homes) {
        let start = rows.len();
        if active.strong_count() == 0 {
            break;
        }
        rows.extend(codex::scan_sessions(
            cache,
            &home.join(".codex"),
            &inputs,
            now,
        ));
        if active.strong_count() == 0 {
            break;
        }
        rows.extend(claude::scan_sessions(
            cache,
            &home.join(".claude"),
            &inputs,
            now,
        ));
        if active.strong_count() == 0 {
            break;
        }
        rows.extend(agy::scan_sessions(
            cache,
            &home.join(".gemini"),
            &inputs,
            now,
        ));
        for row in &mut rows[start..] {
            row.origin = Some(name.to_owned());
            row.title = redact(&row.title);
            row.model = row.model.as_deref().map(redact);
            row.snapshot = row
                .log_path
                .as_ref()
                .and_then(|path| cache.entries.get(path))
                .and_then(|entry| entry.snapshot.clone());
        }
        monitor::link_agents(&mut rows[start..], cache, now);
    }
    cache
        .entries
        .retain(|_, entry| std::mem::take(&mut entry.seen));
    rows
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fsutil::TestDir;

    #[test]
    fn quiet_list_is_utf16_and_excludes_diagnostics_and_docker() {
        let parse = |s: &str| {
            parse_list(
                &s.encode_utf16()
                    .flat_map(u16::to_le_bytes)
                    .collect::<Vec<_>>(),
            )
        };
        assert_eq!(
            parse("\u{feff}Ubuntu-24.04\0\r\nDocker-Desktop\r\ndocker-desktop-data\nDebian\0"),
            ["Ubuntu-24.04", "Debian"]
        );
        for text in [
            "",
            "There are no running distributions.",
            "Keine Distributionen werden ausgef\u{fc}hrt.",
            "現在実行中のディストリビューションはありません。",
            "..\r\nA\\B\nX:Y\n./root",
        ] {
            assert!(parse(text).is_empty());
        }
    }

    #[test]
    fn only_a_fresh_running_list_can_open_a_share() {
        let dir = TestDir::new();
        let mut worker = Worker::default();
        let now = Instant::now();
        let never = || panic!("unexpected listing");
        let no_root = |_: &str| panic!("unexpected share access");
        worker.poll(false, now, never, no_root);
        worker.poll(
            true,
            now,
            || vec!["Live".into()],
            |name| {
                assert_eq!(name, "Live");
                dir.0.clone()
            },
        );
        let deadline = Instant::now() + Duration::from_secs(5);
        while worker.distros["Live"].pending.is_some() {
            assert!(Instant::now() < deadline);
            worker.poll(true, now + Duration::from_secs(29), never, no_root);
            std::thread::sleep(Duration::from_millis(5));
        }
        worker.poll(true, now + INTERVAL, Vec::new, no_root);
        assert!(worker.distros.is_empty());
        worker.poll(true, now + INTERVAL, never, no_root);
    }

    #[test]
    fn wsl_uses_log_evidence_and_never_reopens_transcripts() {
        let root = TestDir::new();
        let codex = root.0.join("home/alice/.codex");
        fs::create_dir_all(codex.join("sessions")).unwrap();
        fs::create_dir(codex.join("thread-writer-locks")).unwrap();
        let _lock = File::create(codex.join("thread-writer-locks/demo.lock")).unwrap();
        let log = codex.join("sessions/rollout-demo.jsonl");
        fs::write(&log, concat!(
            r#"{"type":"session_meta","payload":{"id":"demo"}}"#, "\n",
            r#"{"type":"response_item","payload":{"type":"message","role":"user","content":[{"type":"input_text","text":"WSL prompt"}]}}"#
        )).unwrap();
        let claude = root.0.join("root/.claude");
        fs::create_dir_all(claude.join("projects/demo")).unwrap();
        fs::create_dir(claude.join("sessions")).unwrap();
        fs::write(
            claude.join("sessions/12345.json"),
            include_bytes!("../../tests/fixtures/sessions/claude/sessions/12345.json"),
        )
        .unwrap();
        fs::write(claude.join("projects/demo/s.jsonl"), include_bytes!("../../tests/fixtures/sessions/claude/projects/C--Projects-demo-app/11111111-1111-4111-8111-111111111111.jsonl")).unwrap();
        let gemini = root
            .0
            .join("home/bob/.gemini/antigravity-cli/brain/b/.system_generated/logs");
        fs::create_dir_all(&gemini).unwrap();
        fs::write(gemini.join("transcript.jsonl"), b"{}\n").unwrap();

        let active = Arc::new(());
        let rows = scan(
            "Live",
            &root.0,
            &mut SummaryCache::default(),
            Arc::downgrade(&active),
        );
        assert_eq!(rows.len(), 3);
        for row in &rows {
            assert_eq!(row.origin.as_deref(), Some("Live"));
            assert_eq!(row.liveness, Liveness::Unknown);
            assert!(row.pid.is_none() && row.profile_id.is_none() && row.account_label.is_none());
            assert_ne!(row.title, "demo-app-inspection");
            assert!(row.resume_command().is_none());
        }
        let row = rows.iter().find(|s| s.tool == ProviderId::Codex).unwrap();
        let mut windows = row.clone();
        windows.origin = None;
        assert!(windows.resume_command().is_some());
        assert_ne!(row.key(), windows.key());
        fs::remove_file(log).unwrap();
        let (events, truncated) = load_session_events(row).unwrap();
        assert!(!truncated);
        assert!(export_session_markdown(row, &events).contains("WSL prompt"));
    }
}
