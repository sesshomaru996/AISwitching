use super::*;

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct AgentSummary {
    pub scoped_id: String,
    pub label: String,
}

pub(super) fn link_agents(all: &mut [SessionSummary], cache: &SummaryCache, now: DateTime<Utc>) {
    let mut children = HashMap::new();
    for child in all.iter().filter(|s| s.tool == ProviderId::Codex) {
        let Some((parent, name)) = child.log_path.as_ref().and_then(|p| cache.entries.get(p))
            .and_then(|entry| entry.parsed.parent_thread.as_ref()) else { continue };
        if parent == &child.id { continue; }
        let name = if name.is_empty() { truncate_text(&child.id, 12) } else { truncate_text(&redact(name), 32) };
        let status = child.execution_label(false, now)
            .unwrap_or_else(|| child.activity.label(child.status).into());
        children.entry((child.instance, parent.as_str())).or_insert_with(Vec::new)
            .push(AgentSummary { scoped_id: child.scoped_id().into_owned(), label: format!("{name} · {status}") });
    }
    if children.is_empty() { return; }
    for session in all.iter_mut().filter(|s| s.tool == ProviderId::Codex) {
        if let Some(agents) = children.remove(&(session.instance, session.id.as_str())) {
            session.agents = agents;
        }
    }
}

// Keep a bounded preview in the scan cache, never the tool input/output or transcript.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Execution {
    titles: Vec<String>,
    active: usize,
    pending: bool,
    since: Option<DateTime<Utc>>,
}

impl Execution {
    pub(super) fn latest(events: &[SessionEvent]) -> Option<Self> {
        let rows = timeline::rows(events, true);
        let mut calls = rows.iter().rev().filter(|r| events[r.event].kind == EventKind::ToolCall);
        let mut running = calls.clone().filter(|r| r.status == timeline::Status::Running);
        let active = running.clone().count();
        let first = running.next().or_else(|| calls.next())?;
        let titles = std::iter::once(first).chain(running).take(4)
            .map(|r| truncate_text(&redact(&r.title), 80)).collect();
        let pending = rows.iter().any(|r| events[r.event].meta.pending && r.status == timeline::Status::Unknown);
        Some(Self { titles, active, pending, since: events[first.event].time })
    }
}

impl SessionSummary {
    pub fn timeline_live(&self) -> bool {
        self.status == SessionStatus::Running && !self.partial_only
            && !matches!(self.activity, Activity::Completed | Activity::Unknown | Activity::Error)
    }

    pub fn execution_label(&self, private: bool, now: DateTime<Utc>) -> Option<String> {
        if private || self.status == SessionStatus::Finished || self.activity == Activity::Completed {
            return None;
        }
        if self.activity.attention() {
            return Some(self.activity.label(self.status).into());
        }
        let execution = self.execution.as_ref()?;
        let live = self.timeline_live() && execution.active > 0;
        let mut label = if live {
            let elapsed = execution.since.map(|at| (now - at).num_seconds())
                .filter(|&s| s >= 0).map(|s| format!(" · {}:{:02}", s / 60, s % 60)).unwrap_or_default();
            format!("{}{} · {}", t("sx.monitor.live"), elapsed, execution.titles.join(" / "))
        } else {
            format!("{} · {}", t("sx.monitor.last"), execution.titles[0])
        };
        if live && execution.active > execution.titles.len() {
            label.push_str(&format!(" +{}", crate::numbers::integer(execution.active - execution.titles.len())));
        }
        Some(label)
    }
}

#[derive(Clone, Copy, Default, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Activity {
    #[default]
    Inferred,
    Tool,
    Approval,
    Input,
    Completed,
    Interrupted,
    Error,
    Unknown,
}

impl Activity {
    pub fn label(self, status: SessionStatus) -> &'static str {
        match self {
            Self::Tool if status == SessionStatus::Uncertain => status.label(),
            Self::Inferred => status.label(),
            Self::Tool => t("sx.tool"),
            Self::Approval => t("sx.approval"),
            Self::Input => t("sx.input"),
            Self::Interrupted => t("sessions.interrupted"),
            Self::Completed => t("sessions.complete"),
            Self::Error => t("sx.error"),
            Self::Unknown => t("stats.unknown"),
        }
    }

    pub fn live_only(self) -> bool {
        matches!(self, Self::Tool | Self::Approval | Self::Input)
    }

    pub fn attention(self) -> bool {
        matches!(self, Self::Approval | Self::Input | Self::Error)
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct AlertPreferences {
    pub background_only: bool,
    pub hide_titles: bool,
    pub completed: bool,
    pub stalled: bool,
    pub errors: bool,
    pub waiting: bool,
    pub min_minutes: u16,
    pub quiet_start: u8,
    pub quiet_end: u8,
}

impl Default for AlertPreferences {
    fn default() -> Self {
        Self {
            background_only: false,
            hide_titles: true,
            completed: true,
            stalled: true,
            errors: true,
            waiting: true,
            min_minutes: 0,
            quiet_start: 0,
            quiet_end: 0,
        }
    }
}

impl AlertPreferences {
    pub fn allows(&self, alert: &SessionAlert<'_>, focused: bool, hour: u8) -> bool {
        if focused && self.background_only {
            return false;
        }
        let (start, end) = (self.quiet_start, self.quiet_end);
        if (start < end && (start..end).contains(&hour)) || (start > end && (hour >= start || hour < end)) {
            return false;
        }
        match alert {
            SessionAlert::Finished { session } => {
                self.completed
                    && (self.min_minutes == 0
                        || session
                            .started
                            .zip(session.last_activity)
                            .is_some_and(|(a, b)| (b - a).num_minutes() >= i64::from(self.min_minutes)))
            }
            SessionAlert::Stalled { .. } => self.stalled,
            SessionAlert::Attention { session } if session.activity == Activity::Error => self.errors,
            SessionAlert::Attention { .. } => self.waiting,
        }
    }
}

pub enum SessionAlert<'a> {
    Finished {
        session: &'a SessionSummary,
    },
    Stalled {
        session: &'a SessionSummary,
        stale_minutes: i64,
    },
    Attention {
        session: &'a SessionSummary,
    },
}

type Seen = (SessionStatus, Activity, Option<DateTime<Utc>>);

#[derive(Default)]
pub struct SessionMonitor {
    pub cache: SummaryCache,
    pub(crate) wsl: wsl::Worker,
    pub processes: Option<process::ProcessSnapshot>,
    initialized: bool,
    previous: HashMap<(ProviderId, String), Seen>,
}

impl SessionMonitor {
    pub fn record_scan(&mut self, result: Result<process::ProcessSnapshot>) {
        if let Ok(snapshot) = result {
            self.processes = Some(snapshot);
        }
    }

    pub fn update<'a>(
        &mut self,
        sessions: &'a [SessionSummary],
        now: DateTime<Utc>,
    ) -> Vec<SessionAlert<'a>> {
        let mut alerts = Vec::new();
        let mut next = HashMap::with_capacity(sessions.len());
        for session in sessions {
            let s = session;
            let key = s.key();
            let previous = self.previous.get(&key).copied();
            let age = s
                .log_mtime
                .map(|last| (now - last).num_seconds())
                .unwrap_or(0);
            // Inactivity alone is not proof of a blocked task.
            let stale = age >= STALLED_WINDOW_SECS
                && s.status == SessionStatus::Running && s.liveness == Liveness::Alive
                && !s.activity.attention()
                && !s.execution.as_ref().is_some_and(|e| e.active > 0 || e.pending);
            let alerted = previous.and_then(|(_, _, at)| at).filter(|&at| Some(at) == s.log_mtime);
            next.insert(key, (s.status, s.activity, if stale { s.log_mtime } else { alerted }));
            if !self.initialized {
                continue;
            }
            let changed = previous.is_none_or(|(_, activity, _)| activity != s.activity);
            if changed && (s.tab() == SessionTab::Waiting
                || (s.activity == Activity::Error && age <= IDLE_WINDOW_SECS)) {
                alerts.push(SessionAlert::Attention { session });
            } else if (s.activity == Activity::Completed && changed && age <= RUNNING_WINDOW_SECS)
                || (s.status == SessionStatus::Finished
                    && s.activity == Activity::Inferred
                    && previous.is_some_and(|(status, _, _)| status == SessionStatus::Running)
                    && age < RUNNING_WINDOW_SECS)
            {
                alerts.push(SessionAlert::Finished { session });
            } else if stale && alerted.is_none() {
                alerts.push(SessionAlert::Stalled {
                    session,
                    stale_minutes: age / 60,
                });
            }
        }
        self.previous = next;
        self.initialized = true;
        alerts
    }
}

pub fn format_session_alert(alert: &SessionAlert<'_>, private: bool) -> (String, String, bool) {
    let title = |s: &SessionSummary| {
        if private {
            t("ui.sessions").to_owned()
        } else {
            truncate_text(&s.title, 70)
        }
    };
    match alert {
        SessionAlert::Finished { session: s } if s.activity == Activity::Completed => (
            format!("{} · {}", s.tool.display_name(), t("sessions.complete")),
            title(s),
            false,
        ),
        SessionAlert::Finished { session: s } => (
            tr!("sessions.ended", tool = s.tool.display_name()),
            tr!("sessions.ended_body", title = title(s)),
            false,
        ),
        SessionAlert::Stalled {
            session: s,
            stale_minutes,
        } => (
            tr!("sessions.stalled", tool = s.tool.display_name()),
            tr!("sessions.stalled_body", title = title(s), minutes = stale_minutes),
            true,
        ),
        SessionAlert::Attention { session: s } => (
            format!("{} · {}", s.tool.display_name(), s.activity.label(s.status)),
            title(s),
            true,
        ),
    }
}
