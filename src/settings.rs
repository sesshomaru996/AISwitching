use crate::fsutil;
use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};

pub const ALLOWED_INTERVALS: [u32; 4] = [5, 15, 30, 60];

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum QuotaCheckScope {
    ActiveOnly,
    AllOAuth,
}

impl Default for QuotaCheckScope {
    fn default() -> Self {
        Self::ActiveOnly
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ClaudeRefreshMode {
    OfficialOnly,
    #[default]
    OfficialThenApp,
    Off,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct AppSettings {
    pub handoff: crate::jobs::Settings,
    pub remote: RemoteSettings,
    pub privacy: bool,
    pub tray_alert_icon: bool,
    pub compact: bool,
    pub theme: Theme,
    #[serde(default)]
    pub detection: Detection,
    #[serde(default)]
    pub auto_suggestion_dismissed: bool,
    pub ignored: std::collections::HashMap<crate::providers::ProviderId, std::collections::HashSet<String>>,
    #[serde(default)]
    pub switch_policy_migrated: bool,
    #[serde(skip)]
    pub show_switch_migration: bool,
    pub archived: std::collections::HashSet<uuid::Uuid>,
    pub favorites: std::collections::HashSet<uuid::Uuid>,
    pub groups: std::collections::HashMap<uuid::Uuid, String>,
    pub protected_projects: std::collections::HashSet<String>,
    pub project_profiles: std::collections::HashMap<String, uuid::Uuid>,
    pub language: crate::i18n::Language,
    pub auto_refresh_prices: bool,
    pub prices: Vec<crate::stats::Rate>,
    #[serde(default = "legacy_policy")]
    pub switch_policy: crate::process::Policy,
    pub auto_check_quota: bool,
    pub quota_policy: crate::scheduler::Policy,
    pub quota_interval_minutes: u32,
    pub claude_refresh_mode: ClaudeRefreshMode,
    pub quota_check_scope: QuotaCheckScope,
    pub weekly_reminder: bool,
    pub weekly_remaining_percent: u8,
    pub weekly_hours: u8,
    pub low_quota_alert_enabled: bool,
    pub low_quota_threshold_percent: u8,
    pub minimize_to_tray_on_close: bool,
    pub start_minimized_to_tray: bool,
    pub launch_on_startup: bool,
    pub session_notifications_enabled: bool,
    pub wsl_sessions: bool,
    pub session_alerts: crate::sessions::AlertPreferences,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct RemoteSettings {
    pub enabled: bool,
    pub bind: String,
    pub port: u16,
    pub token: String,
    pub claude_permission_mode: String,
    pub codex_sandbox: String,
    pub agy_mode: String,
    pub allowed_roots: Vec<String>,
    pub turn_timeout_minutes: u32,
}

impl Default for RemoteSettings {
    fn default() -> Self {
        Self {
            enabled: false,
            bind: "0.0.0.0".into(),
            port: 8787,
            token: String::new(),
            claude_permission_mode: "acceptEdits".into(),
            codex_sandbox: "workspace-write".into(),
            agy_mode: "accept-edits".into(),
            allowed_roots: Vec::new(),
            turn_timeout_minutes: 60,
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Serialize, Deserialize)]
pub enum Theme {
    System,
    Light,
    #[default]
    Dark,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Serialize, Deserialize)]
pub enum Detection {
    Off,
    #[default]
    Ask,
    Auto,
}

fn legacy_policy() -> crate::process::Policy {
    crate::process::Policy::Ask
}

impl Default for AppSettings {
    fn default() -> Self {
        Self {
            handoff: Default::default(),
            remote: RemoteSettings::default(),
            privacy: false,
            tray_alert_icon: false,
            compact: false,
            theme: Theme::default(),
            detection: Detection::Auto,
            auto_suggestion_dismissed: true,
            ignored: Default::default(),
            switch_policy_migrated: true,
            show_switch_migration: false,
            archived: Default::default(),
            favorites: Default::default(),
            groups: Default::default(),
            protected_projects: Default::default(),
            project_profiles: Default::default(),
            language: Default::default(),
            switch_policy: Default::default(),
            auto_check_quota: false,
            quota_policy: Default::default(),
            quota_interval_minutes: 15,
            claude_refresh_mode: ClaudeRefreshMode::default(),
            quota_check_scope: QuotaCheckScope::ActiveOnly,
            weekly_reminder: true,
            weekly_remaining_percent: 40,
            weekly_hours: 24,
            low_quota_alert_enabled: true,
            low_quota_threshold_percent: 15,
            minimize_to_tray_on_close: true,
            start_minimized_to_tray: false,
            launch_on_startup: false,
            session_notifications_enabled: true,
            wsl_sessions: false,
            session_alerts: Default::default(),
            auto_refresh_prices: false,
            prices: crate::stats::defaults(),
        }
    }
}

impl AppSettings {
    pub fn sanitize(&mut self) {
        self.handoff.limit = self.handoff.limit.clamp(1, 4);
        if !ALLOWED_INTERVALS.contains(&self.quota_interval_minutes) {
            self.quota_interval_minutes = 15;
        }
        self.weekly_remaining_percent = self.weekly_remaining_percent.clamp(10, 90);
        self.weekly_hours = self.weekly_hours.clamp(6, 72);
        self.low_quota_threshold_percent = self.low_quota_threshold_percent.clamp(1, 95);
    }
}

pub fn settings_path(vault_root: &Path) -> PathBuf {
    vault_root.join("settings.json")
}

pub fn read_settings(vault_root: &Path) -> Result<AppSettings> {
    let mut settings = fsutil::read(&settings_path(vault_root))?
        .map(|bytes| {
            serde_json::from_slice::<AppSettings>(&bytes).context(crate::i18n::t("settings.invalid"))
        })
        .transpose()?
        .unwrap_or_default();
    settings.sanitize();
    Ok(settings)
}

pub fn load_settings(vault_root: &Path) -> Result<AppSettings> {
    let mut settings = read_settings(vault_root)?;
    if !settings.switch_policy_migrated {
        settings.switch_policy_migrated = true;
        if settings.switch_policy == crate::process::Policy::Ask {
            settings.show_switch_migration = true;
            settings.switch_policy = crate::process::Policy::Now;
        }
        save_settings(vault_root, &settings)?;
    }
    Ok(settings)
}

pub fn save_settings(vault_root: &Path, settings: &AppSettings) -> Result<()> {
    let mut clean = settings.clone();
    clean.sanitize();
    let bytes = serde_json::to_vec_pretty(&clean)?;
    crate::recovery::save::<AppSettings>(&settings_path(vault_root), &bytes)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fsutil::TestDir;

    #[test]
    fn claude_refresh_modes() {
        let old: AppSettings = serde_json::from_str("{}").unwrap();
        assert_eq!(old.claude_refresh_mode, ClaudeRefreshMode::OfficialThenApp);
        for mode in ["official_only", "official_then_app", "off"] {
            let settings: AppSettings =
                serde_json::from_value(serde_json::json!({"claude_refresh_mode":mode})).unwrap();
            assert_eq!(serde_json::to_value(settings).unwrap()["claude_refresh_mode"], mode);
        }
    }

    #[test]
    fn settings_defaults_match_spec() {
        let s = AppSettings::default();
        assert_eq!(s.switch_policy, crate::process::Policy::Now);
        assert_eq!(s.detection, Detection::Auto);
        assert!(!s.auto_check_quota);
        assert_eq!(s.quota_interval_minutes, 15);
        assert_eq!(s.quota_check_scope, QuotaCheckScope::ActiveOnly);
        assert!(s.low_quota_alert_enabled);
        assert_eq!(s.low_quota_threshold_percent, 15);
        assert!(s.minimize_to_tray_on_close);
        assert!(!s.start_minimized_to_tray);
        assert!(!s.launch_on_startup);
        assert!(s.session_notifications_enabled);
    }

    #[test]
    fn old_settings_default_remote_to_disabled() {
        let settings: AppSettings = serde_json::from_str("{}").unwrap();
        assert!(!settings.wsl_sessions);
        assert_eq!(settings.remote, RemoteSettings::default());
    }

    #[test]
    fn settings_roundtrip_and_sanitize() {
        let dir = TestDir::new();
        let raw = AppSettings {
            language: crate::i18n::Language::Vi,
            switch_policy: crate::process::Policy::Close,
            auto_refresh_prices: true,
            auto_check_quota: true,
            quota_interval_minutes: 99,
            claude_refresh_mode: ClaudeRefreshMode::OfficialThenApp,
            quota_check_scope: QuotaCheckScope::AllOAuth,
            low_quota_alert_enabled: false,
            low_quota_threshold_percent: 120,
            minimize_to_tray_on_close: false,
            start_minimized_to_tray: true,
            launch_on_startup: true,
            session_notifications_enabled: false,
            wsl_sessions: true,
            session_alerts: Default::default(),
            prices: crate::stats::defaults(),
            ..Default::default()
        };
        save_settings(&dir.0, &raw).unwrap();
        let loaded = load_settings(&dir.0).unwrap();
        assert_eq!(loaded.claude_refresh_mode, raw.claude_refresh_mode);
        assert_eq!(loaded.language, raw.language);
        assert_eq!(loaded.switch_policy, crate::process::Policy::Close);
        assert!(loaded.auto_refresh_prices);
        assert!(loaded.auto_check_quota);
        assert_eq!(loaded.quota_interval_minutes, 15);
        assert_eq!(loaded.quota_check_scope, QuotaCheckScope::AllOAuth);
        assert!(!loaded.low_quota_alert_enabled);
        assert_eq!(loaded.low_quota_threshold_percent, 95);
        assert!(!loaded.minimize_to_tray_on_close);
        assert!(loaded.start_minimized_to_tray);
        assert!(loaded.launch_on_startup);
        assert!(!loaded.session_notifications_enabled);
        assert!(loaded.wsl_sessions);
    }

    #[test]
    fn existing_files_keep_detection_and_migrate_policy_once() {
        use crate::process::Policy;
        for (json, policy, notice) in [
            ("{}", Policy::Now, true),
            (r#"{"switch_policy":"ask"}"#, Policy::Now, true),
            (r#"{"switch_policy":"close"}"#, Policy::Close, false),
            (r#"{"switch_policy":"now"}"#, Policy::Now, false),
        ] {
            let dir = TestDir::new();
            std::fs::write(settings_path(&dir.0), json).unwrap();
            let mut old = load_settings(&dir.0).unwrap();
            assert_eq!(old.detection, Detection::Ask);
            assert!(!old.auto_suggestion_dismissed);
            assert_eq!(old.switch_policy, policy);
            assert_eq!(old.show_switch_migration, notice);
            assert!(!load_settings(&dir.0).unwrap().show_switch_migration);
            old.switch_policy = Policy::Ask;
            old.auto_suggestion_dismissed = true;
            save_settings(&dir.0, &old).unwrap();
            let next = load_settings(&dir.0).unwrap();
            assert_eq!(next.switch_policy, Policy::Ask);
            assert!(next.auto_suggestion_dismissed);
        }
    }

    #[test]
    fn settings_missing_file_returns_defaults() {
        let dir = TestDir::new();
        assert_eq!(load_settings(&dir.0).unwrap(), AppSettings::default());
    }
}
