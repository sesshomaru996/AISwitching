pub mod agy;
pub mod claude;
pub mod codex;

use crate::providers::Snapshot;
use chrono::{DateTime, Utc};
use std::time::Duration;

pub const EXPIRED_MSG: &str =
    "Token hết hạn — mở công cụ đó một lần để làm mới rồi bấm Cập nhật từ hiện tại";
pub const TIMEOUT_SECS: u64 = 15;

#[derive(Clone, Debug, PartialEq)]
pub struct QuotaWindow {
    pub label: String,
    pub remaining_percent: f32,
    pub reset_at: Option<DateTime<Utc>>,
    pub disabled: bool,
}

#[derive(Clone, Debug, PartialEq)]
pub enum QuotaState {
    Ok {
        plan: Option<String>,
        windows: Vec<QuotaWindow>,
        limit_reached: bool,
    },
    Message(String),
    Error(String),
}

#[derive(Clone, Debug)]
pub struct QuotaReport {
    pub state: QuotaState,
    pub fetched_at: DateTime<Utc>,
}

impl QuotaReport {
    pub fn now(state: QuotaState) -> Self {
        Self {
            state,
            fetched_at: Utc::now(),
        }
    }
}

pub(crate) fn http_agent() -> ureq::Agent {
    static INIT: std::sync::Once = std::sync::Once::new();
    INIT.call_once(|| {
        let _ = rustls::crypto::CryptoProvider::install_default(rustls_rustcrypto::provider());
    });
    let config = ureq::Agent::config_builder()
        .timeout_global(Some(Duration::from_secs(TIMEOUT_SECS)))
        .http_status_as_error(false)
        .build();
    ureq::Agent::new_with_config(config)
}

pub fn fetch_for_snapshot(snapshot: &Snapshot, is_live_agy: bool) -> QuotaReport {
    let state = match snapshot {
        Snapshot::Endpoint { .. } => QuotaState::Message("Không áp dụng".into()),
        Snapshot::Codex(bytes) => codex::fetch(bytes),
        Snapshot::Claude { credentials, .. } => claude::fetch(credentials),
        Snapshot::Agy { .. } => {
            if is_live_agy {
                agy::fetch_live()
            } else {
                QuotaState::Message("Chuyển sang rồi kiểm tra".into())
            }
        }
    };
    QuotaReport::now(state)
}

#[cfg(test)]
mod endpoint_tests {
    use super::*;
    #[test]
    fn endpoint_quota_never_uses_network() {
        let snapshot = Snapshot::Endpoint { provider: crate::providers::ProviderId::Claude, auth: None, config: "{}".into() };
        assert!(matches!(fetch_for_snapshot(&snapshot, false).state, QuotaState::Message(s) if s == "Không áp dụng"));
    }
}
