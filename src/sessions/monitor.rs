use super::*;

#[derive(Clone, Copy, Default, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Activity {
    #[default]
    Inferred,
    Tool,
    Approval,
    Input,
    Completed,
    Error,
    Unknown,
}

impl Activity {
    pub fn label(self, status: SessionStatus) -> &'static str {
        match self {
            Self::Inferred => status.label(),
            Self::Tool => t("sx.tool"),
            Self::Approval => t("sx.approval"),
            Self::Input => t("sx.input"),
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

#[derive(Default)]
pub struct SessionMonitor {
    pub cache: SummaryCache,
    initialized: bool,
    previous: HashMap<(ProviderId, String), (SessionStatus, Activity, bool)>,
}

impl SessionMonitor {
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
                .last_activity
                .map(|last| (now - last).num_seconds())
                .unwrap_or(0);
            // Inactivity alone is not proof of a blocked task.
            let stale = age >= STALLED_WINDOW_SECS
                && (s.status == SessionStatus::Running || s.activity == Activity::Tool);
            next.insert(key, (s.status, s.activity, stale));
            if !self.initialized {
                continue;
            }
            let changed = previous.is_none_or(|(_, activity, _)| activity != s.activity);
            if s.activity.attention() && changed && age <= IDLE_WINDOW_SECS {
                alerts.push(SessionAlert::Attention { session });
            } else if (s.activity == Activity::Completed && changed && age <= RUNNING_WINDOW_SECS)
                || (s.status == SessionStatus::Finished
                    && s.activity == Activity::Inferred
                    && previous.is_some_and(|(status, _, _)| status == SessionStatus::Running)
                    && age < RUNNING_WINDOW_SECS)
            {
                alerts.push(SessionAlert::Finished { session });
            } else if stale && previous.is_some_and(|(_, _, old)| !old) {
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
