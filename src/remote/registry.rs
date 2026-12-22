use super::runner::{Run, RunStatus};
use crate::{
    dpapi, fsutil,
    providers::ProviderId,
    sessions::{self, SessionStatus, SessionSummary},
};
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{
    path::{Path, PathBuf},
    sync::Mutex,
};
use uuid::Uuid;

// A bounded recovery journal, not a second provider archive. Drop fallback text once indexed.
const MAX_TURNS: usize = 128;
#[derive(Serialize, Deserialize)]
struct Turn {
    id: Uuid,
    tool: ProviderId,
    instance: Option<Uuid>,
    session: Option<String>,
    cwd: PathBuf,
    time: DateTime<Utc>,
    state: String,
    prompt: String,
    output: String,
    indexed: bool,
}

impl Turn {
    fn scoped(&self) -> Option<String> {
        self.session.as_ref().map(|id| match self.instance {
            Some(instance) => format!("@{instance}:{id}"),
            None => id.clone(),
        })
    }

    fn active(&self) -> bool {
        matches!(self.state.as_str(), "running" | "queued")
    }

    fn summary(&self) -> Option<SessionSummary> {
        if self.indexed {
            return None;
        }
        Some(SessionSummary {
            origin: None, snapshot: None,
            tool: self.tool,
            instance: self.instance,
            id: self.session.clone()?,
            title: self
                .prompt
                .lines()
                .next()
                .unwrap_or("Remote")
                .chars()
                .take(90)
                .collect(),
            project_dir: Some(self.cwd.to_string_lossy().into_owned()),
            status: if self.active() {
                SessionStatus::Running
            } else {
                SessionStatus::Finished
            },
            liveness: if self.state == "running" { sessions::Liveness::Alive } else { sessions::Liveness::Unknown },
            log_mtime: None,
            tool_present: false,
            started: Some(self.time),
            last_activity: Some(self.time),
            partial_only: true,
            log_path: None,
            pid: None,
            file_size: 0,
            account_label: None,
            model: None,
            agents: Vec::new(),
            execution: None,
            activity: if self.state == "interrupted" { sessions::Activity::Interrupted } else { Default::default() },
            profile_id: None,
            note: None,
            tokens: Default::default(),
        })
    }
}

#[derive(Default)]
struct Journal {
    turns: Vec<Turn>,
    error: bool,
    unreadable: bool,
}

pub(super) struct Registry {
    path: PathBuf,
    journal: Mutex<Journal>,
}

impl Registry {
    pub(super) fn new(root: &Path) -> Self {
        let path = root.join("remote-runs.dpapi");
        let mut journal = Journal::default();
        match fsutil::read(&path).and_then(|bytes| match bytes {
            Some(bytes) => Ok(serde_json::from_slice::<Vec<Turn>>(&dpapi::open(&bytes)?)?),
            None => Ok(vec![]),
        }) {
            Ok(mut turns) => {
                for turn in &mut turns {
                    if turn.active() {
                        turn.state = "interrupted".into();
                    }
                }
                journal.turns = turns;
            }
            Err(_) => {
                journal.error = true;
                journal.unreadable = true;
            }
        }
        Self {
            path,
            journal: Mutex::new(journal),
        }
    }

    fn save(&self, journal: &mut Journal) {
        if journal.unreadable {
            return;
        }
        journal.error = serde_json::to_vec(&journal.turns)
            .map_err(anyhow::Error::from)
            .and_then(|bytes| dpapi::seal(&bytes))
            .and_then(|bytes| fsutil::atomic_write(&self.path, &bytes))
            .is_err();
    }

    pub(super) fn begin(&self, run: &Run, text: &str) {
        let mut j = self.journal.lock().unwrap();
        if j.turns.len() >= MAX_TURNS {
            if let Some(i) = j.turns.iter().position(|t| !t.active()) {
                j.turns.remove(i);
            }
        }
        j.turns.push(Turn {
            id: run.id,
            tool: run.tool,
            instance: run.instance,
            session: run.session_id.clone(),
            time: Utc::now(),
            cwd: run.cwd.clone(),
            state: "queued".into(),
            prompt: sessions::redact(text).chars().take(65536).collect(),
            output: String::new(),
            indexed: false,
        });
        self.save(&mut j);
    }

    pub(super) fn record(&self, run: &Run) {
        let mut j = self.journal.lock().unwrap();
        let Some(turn) = j.turns.iter_mut().find(|t| t.id == run.id) else {
            return;
        };
        turn.session = run.session_id.clone();
        turn.state = state_name(run.status).into();
        if !turn.active() && !turn.indexed {
            turn.output = run.output.clone();
        }
        self.save(&mut j);
    }

    pub(super) fn synced(&self) -> bool {
        !self.journal.lock().unwrap().error
    }

    pub(super) fn lookup(&self, id: Uuid) -> Option<Value> {
        let j = self.journal.lock().unwrap();
        let t = j.turns.iter().find(|t| t.id == id)?;
        Some(
            json!({"run_id":id, "tool":t.tool, "session_id":t.session, "scoped_id":t.scoped(),
            "state":t.state, "output":t.output, "prompt":t.prompt, "saved":!j.error, "recovered":true}),
        )
    }

    pub(super) fn pending(&self) -> Value {
        let j = self.journal.lock().unwrap();
        let rows: Vec<_> = j
            .turns
            .iter()
            .rev()
            .filter(|t| t.session.is_none())
            .map(|t| json!({"run_id":t.id, "tool":t.tool, "time":t.time, "state":t.state}))
            .collect();
        json!({"runs":rows,"saved":!j.error})
    }

    pub(super) fn summary(&self, tool: ProviderId, scoped: &str) -> Option<SessionSummary> {
        self.journal
            .lock()
            .unwrap()
            .turns
            .iter()
            .rev()
            .find(|t| t.tool == tool && t.scoped().as_deref() == Some(scoped))?
            .summary()
    }

    pub(super) fn overlay_activity(&self, data: &mut Value, approvals: &std::collections::HashSet<Uuid>) {
        let Some(rows) = data["sessions"].as_array_mut() else {
            return;
        };
        let mut seen = std::collections::HashSet::new();
        for turn in self.journal.lock().unwrap().turns.iter().rev() {
            let Some(id) = turn.scoped() else { continue };
            if !seen.insert((turn.tool, id.clone())) {
                continue;
            }
            let row = rows.iter_mut().find(|r| r["tool"] == turn.tool.slug() && r["id"] == id);
            let approval = approvals.contains(&turn.id);
            if !turn.active() && turn.indexed {
                continue;
            }
            let kind = match turn.state.as_str() {
                "running" if approval => "Approval",
                "running" | "queued" => "Running",
                "done" => "Completed",
                "failed" => "Error",
                "interrupted" => "Interrupted",
                _ => continue,
            };
            if let Some(row) = row {
                if turn.active() {
                    if kind == "Running" && (row["activity"] == "Input" || row["activity"] == "Approval") {
                        continue;
                    }
                    row["activity"] = json!(kind);
                    row["tab"] = json!(if approval { sessions::SessionTab::Waiting } else { sessions::SessionTab::Working });
                    row["status"] = json!("Running");
                }
            } else {
                rows.push(json!({"tool":turn.tool,"id":id,"activity":kind,
                    "status":if turn.active() {"Running"} else {"Finished"}, "at":turn.time}));
            }
        }
    }

    pub(super) fn missing(&self, sessions: &[SessionSummary]) -> Vec<SessionSummary> {
        let mut seen: std::collections::HashSet<_> = sessions.iter().map(SessionSummary::key).collect();
        self.journal
            .lock()
            .unwrap()
            .turns
            .iter()
            .rev()
            .filter_map(Turn::summary)
            .filter(|s| seen.insert(s.key()))
            .collect()
    }

    pub(super) fn fallback(&self, session: &SessionSummary) -> Vec<super::transcript::Block> {
        use super::transcript::Block;
        let mut blocks = Vec::new();
        for t in &self.journal.lock().unwrap().turns {
            if !t.indexed
                && t.tool == session.tool
                && t.instance == session.instance
                && t.session.as_deref() == Some(&session.id)
            {
                blocks.push(Block::User {
                    presentation: None,
                    text: t.prompt.clone(),
                    time: Some(t.time),
                });
                if !t.output.is_empty() {
                    blocks.push(Block::assistant(&t.output, Some(t.time), false));
                }
                if matches!(t.state.as_str(), "interrupted" | "cancelled" | "failed") {
                    blocks.push(Block::System {
                        text: format!("Remote: {}", t.state),
                        time: Some(t.time),
                        is_error: t.state == "failed",
                    });
                }
            }
        }
        blocks
    }

    pub(super) fn indexed(&self, session: &SessionSummary, events: &[sessions::SessionEvent]) {
        let mut j = self.journal.lock().unwrap();
        let mut dirty = false;
        for t in &mut j.turns {
            if !t.indexed
                && !t.active()
                && t.tool == session.tool
                && t.instance == session.instance
                && t.session.as_deref() == Some(&session.id)
                && session.last_activity.is_some_and(|time| time >= t.time)
                && events
                    .iter()
                    .any(|e| e.kind == sessions::EventKind::User && e.text.trim() == t.prompt.trim())
                && (t.output.is_empty()
                    || events.iter().any(|e| {
                        e.kind == sessions::EventKind::Assistant
                            && t.output.trim().ends_with(e.text.trim())
                            && !e.text.trim().is_empty()
                    }))
            {
                t.indexed = true;
                t.prompt.clear();
                t.output.clear();
                dirty = true;
            }
        }
        if dirty {
            self.save(&mut j);
        }
    }
}

pub(super) fn state_name(status: RunStatus) -> &'static str {
    match status {
        RunStatus::Queued => "queued",
        RunStatus::Running => "running",
        RunStatus::Completed => "done",
        RunStatus::Failed => "failed",
        RunStatus::Cancelled => "cancelled",
    }
}
