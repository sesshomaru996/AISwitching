use std::sync::{Mutex, mpsc};
use serde_json::{Value, json};
use crate::*;

#[derive(Default)]
pub struct Bridge {
    pub affinity: std::sync::RwLock<HashMap<String, Uuid>>,
    pub snapshot: std::sync::RwLock<Value>,
    pub commands: Mutex<Vec<Queued>>,
}
/// A command waiting for the desktop, with where to send its answer.
pub type Queued = (Command, mpsc::Sender<(u16, Value)>);
pub enum Command { Quota(Value), Switch(Uuid, Value), Settings(Value), Report(Value), Budget(Option<Value>) }

fn activity_snapshot(sessions: &[sessions::SessionSummary], private: bool) -> Value {
    let counts = sessions::SessionCounts::of(sessions);
    let cutoff = Utc::now() - chrono::Duration::hours(1);
    let sessions: Vec<_> = sessions.iter().filter(|s| {
        !s.in_tab(sessions::SessionTab::Done) || s.last_activity.is_some_and(|at| at >= cutoff)
    }).take(200).map(|s| {
        json!({"tool":s.tool.slug(), "id":s.scoped_id(), "status":s.status, "tab":s.tab(), "activity":s.activity,
            "title":if private { String::new() } else { logs::mask_secrets(&s.title) },
            "execution":s.execution_label(private, Utc::now()), "at":s.last_activity})
    }).collect();
    json!({"sessions":sessions,"counts":counts,"updated_at":Utc::now(),"privacy":private})
}

fn quota_issue(state: &QuotaState) -> Option<&'static str> {
    match state {
        QuotaState::RateLimited(_) => Some("rate_limited"),
        QuotaState::Message(m) if i18n::matches("quota.mod.expired", m) => Some("expired"),
        QuotaState::Message(m) if i18n::matches("quota.mod.inactive", m) => Some("inactive"),
        QuotaState::Error(_) | QuotaState::Warning(_) => Some("failed"),
        _ => None,
    }
}

fn public_settings(s: &settings::AppSettings) -> Value {
    json!({"language":s.language,"theme":s.theme,"privacy":s.privacy,"compact":s.compact,
        "auto_check_quota":s.auto_check_quota,"quota_interval_minutes":s.quota_interval_minutes,
        "quota_check_scope":s.quota_check_scope,"low_quota_alert_enabled":s.low_quota_alert_enabled,
        "weekly_reminder":s.weekly_reminder,"weekly_remaining_percent":s.weekly_remaining_percent,"weekly_hours":s.weekly_hours,
        "low_quota_threshold_percent":s.low_quota_threshold_percent,"session_notifications_enabled":s.session_notifications_enabled,
        "session_alerts":s.session_alerts,"switch_policy":s.switch_policy,"quota_strategy":s.quota_policy.strategy,
        "remote":{"claude_permission_mode":s.remote.claude_permission_mode,"codex_sandbox":s.remote.codex_sandbox,"agy_mode":s.remote.agy_mode}})
}
fn settings_patch(s: &settings::AppSettings, patch: Value) -> Result<settings::AppSettings, &'static str> {
    let mut full = serde_json::to_value(s).map_err(|_| "invalid settings")?;
    let allowed = public_settings(s);
    let obj = patch.as_object().ok_or("expected object")?;
    for (key, value) in obj {
        if key == "quota_strategy" {
            full["quota_policy"]["strategy"] = value.clone();
        } else if key == "remote" {
            let remote = value.as_object().ok_or("invalid remote settings")?;
            for (k, v) in remote {
                if allowed["remote"].get(k).is_none() { return Err("unknown field"); }
                full["remote"][k] = v.clone();
            }
        } else {
            if allowed.get(key).is_none() { return Err("unknown field"); }
            if key == "session_alerts" {
                let alerts = value.as_object().ok_or("invalid session alerts")?;
                for (name, setting) in alerts {
                    if allowed["session_alerts"].get(name).is_none() { return Err("unknown field"); }
                    full["session_alerts"][name] = setting.clone();
                }
            } else { full[key] = value.clone(); }
        }
    }
    let next: settings::AppSettings = serde_json::from_value(full).map_err(|_| "invalid settings value")?;
    if !settings::ALLOWED_INTERVALS.contains(&next.quota_interval_minutes) || !(1..=95).contains(&next.low_quota_threshold_percent)
        || !(10..=90).contains(&next.weekly_remaining_percent) || !(6..=72).contains(&next.weekly_hours)
        || !["default", "acceptEdits", "plan", "bypassPermissions"].contains(&next.remote.claude_permission_mode.as_str())
        || !["read-only", "workspace-write", "danger-full-access"].contains(&next.remote.codex_sandbox.as_str())
        || !["accept-edits", "auto", "plan"].contains(&next.remote.agy_mode.as_str()) { return Err("invalid settings value"); }
    Ok(next)
}
impl App {
    pub(crate) fn remote_desktop_tick(&mut self, ctx: &egui::Context) {
        if self.remote_server.is_none() { return; }
        ctx.request_repaint_after(Duration::from_millis(200));
        let commands = std::mem::take(&mut *self.session_control.desktop.commands.lock().unwrap());
        for (command, reply) in commands {
            let result = match command {
                Command::Budget(input) => {
                    match self.stats.budget_editor(&self.core.lock().unwrap(), input) {
                        Ok(data) => (200, data),
                        Err(error) => (400, json!({"error":error})),
                    }
                }
                Command::Report(query) => {
                    let (rates, privacy) = {
                        let core = self.core.lock().unwrap();
                        (core.settings.prices.clone(), core.settings.privacy)
                    };
                    match self.stats.web_report(&rates, privacy, query) {
                        Ok(data) => (200, data),
                        Err(error) => (400, json!({"error":error})),
                    }
                }
                Command::Settings(value) => {
                    let mut core = self.core.lock().unwrap();
                    match settings_patch(&core.settings, value) {
                        Err(e) => (400, json!({"error":e})),
                        Ok(next) => if settings::save_settings(&core.vault_root, &next).is_err() { (500,json!({"error":"could not save settings"})) } else {
                            let language_changed = next.language != core.settings.language;
                            core.settings = next;
                            if language_changed { i18n::activate(core.settings.language); core.refresh_all_statuses(); }
                            let out = public_settings(&core.settings); drop(core);
                            if language_changed { self.stats.language_changed(); let _ = self.sessions_tx.send(SessionWorkerCmd::RefreshNow); ctx.send_viewport_cmd(egui::ViewportCommand::Title(t("main.title").into())); }
                            self.sync_tray(); (200,out)
                        }
                    }
                }
                Command::Quota(value) => {
                    let provider = value.get("provider").and_then(Value::as_str);
                    let id = value.get("profile_id").and_then(Value::as_str);
                    let parsed = id.and_then(|v| Uuid::parse_str(v).ok());
                    if !value.is_object() || (value.get("provider").is_some() && !matches!(provider,Some("codex"|"claude"|"agy"))) || (value.get("profile_id").is_some() && parsed.is_none()) {
                        (400,json!({"error":"invalid quota request"}))
                    } else if provider.is_none() && parsed.is_none() {
                        quota_worker::trigger_all_quota_check(&self.core, &self.tray, ctx);
                        (202,json!({"accepted":"eligible profiles"}))
                    } else {
                        let targets: Vec<_> = { let c = self.core.lock().unwrap(); c.vault.profiles().iter().filter(|p| provider.is_none_or(|v| p.provider.slug()==v) && parsed.is_none_or(|id|p.id==id) && p.info.auth_kind=="oauth" && !c.settings.archived.contains(&p.id)).cloned().collect() };
                        if parsed.is_some() && targets.is_empty() { (404,json!({"error":"profile unavailable"})) } else {
                            let count=targets.len(); for p in targets { quota_worker::spawn_quota_fetch(self.core.clone(),self.tray.clone(),ctx.clone(),p,false); }
                            (202,json!({"accepted":count}))
                        }
                    }
                }
                Command::Switch(id, value) => {
                    let force = value.get("force").and_then(Value::as_bool).unwrap_or(false);
                    let found = { let c=self.core.lock().unwrap(); c.vault.profiles().iter().find(|p|p.id==id && !c.settings.archived.contains(&id)).map(|p|p.provider) };
                    if !value.is_object() || value.get("force").is_some_and(|v| !v.is_boolean()) { (400,json!({"error":"invalid switch request"})) }
                    else if let Some(pid)=found {
                        if self.pre_switch_rx.is_some() || self.modal.is_some() || self.desk.busy() { (409,json!({"reason":"desktop is busy"})) } else {
                            let policy = self.core.lock().unwrap().settings.switch_policy;
                            let stage = if policy == Policy::Now {
                                Stage::Switch
                            } else {
                                let scan = process::targets(pid);
                                let active = scan.is_err() || scan.as_ref().is_ok_and(|p| !p.is_empty())
                                    || self.sessions_state.lock().unwrap().sessions.iter().any(|s| s.tool == pid && s.status.busy());
                                process::start(policy, active, scan.as_ref().is_ok_and(|p| p.iter().any(|p| p.checked)))
                            };
                            if stage==Stage::Confirm { (409,json!({"reason":"desktop policy requires closing processes on the desktop"})) }
                            else if stage==Stage::Ask && !force { (409,json!({"reason":"running processes require confirmation","force_allowed":true})) }
                            else {
                                if self.perform_switch_profile(pid, id, ctx, SwitchIntent::Manual) {
                                    (200,json!({"switched":true}))
                                } else if matches!(self.modal, Some(Modal::Unsaved { .. })) {
                                    (409,json!({"reason":t("switch.unsaved")}))
                                } else {
                                    (409,json!({"reason":"switch failed or could not be verified"}))
                                }
                            }
                        }
                    } else { (404,json!({"error":"profile not found"})) }
                }
            };
            let _=reply.send(result);
        }
        let core=self.core.lock().unwrap();
        let mut providers=serde_json::Map::new();
        for pid in ALL_PROVIDERS {
            let blocked = core.scheduler.blocked_until(pid, &core.quotas, Utc::now());
            let rows:Vec<_>=core.vault.profiles().iter().filter(|p|p.provider==pid && !core.settings.archived.contains(&p.id)).map(|p| {
                let entry=core.quotas.get(pid,p.id);
                let windows: Vec<_> = entry.and_then(|e|match &e.report.state {
                    QuotaState::Ok { windows, .. } => Some(windows.iter().map(|w| {
                        let mut window = json!(w);
                        window["kind"] = json!(w.kind());
                        window["counted"] = json!(e.report.state.counts(w));
                        window["history"] = json!(e.history.recent(w));
                        window
                    }).collect()),
                    _=>None
                }).unwrap_or_default();
                let error=entry.and_then(|e|quota_issue(&e.error.as_ref().unwrap_or(&e.report).state));
                json!({"id":p.id,"label":if core.settings.privacy {cockpit::alias(p.id)} else {logs::mask_secrets(p.display_name())},
                    "active":core.displayed_active_id(pid)==Some(p.id),"plan":logs::mask_secrets(cockpit::plan_label(p,entry)),
                    "health":self.health(&core, p), "quota_buckets":windows,"checked_at":entry.map(|e|e.report.fetched_at),
                    "stale":entry.is_none_or(|e|quota::cache::stale(&e.report,Utc::now())),"error":error,
                    "threshold":core.settings.threshold(p.id),
                    "checking":core.quota_loading.contains(&p.id),"eligible":p.info.auth_kind=="oauth","blocked_until":blocked})
            }).collect(); providers.insert(pid.slug().into(),json!(rows));
        }
        let profiles=Value::Object(providers);
        let pools:serde_json::Map<_,_>=ALL_PROVIDERS.into_iter().filter_map(|pid|
            scheduler::pool(&core,pid).map(|pool|(pid.slug().to_string(),json!(pool)))).collect();
        let stats=self.stats.remote_snapshot(&core.settings.prices, core.settings.privacy);
        let mut snapshot = json!({"overview":{"providers":profiles,"pools":pools,"running":core.running_count,"attention":core.attention_count,
            "low_quota_threshold":core.settings.low_quota_threshold_percent},"profiles":profiles,"settings":public_settings(&core.settings),"stats":stats});
        let private = core.settings.privacy;
        if !private { snapshot["overview"]["inventory"] = self.inventory.summary(); }
        self.session_control.desktop.affinity.write().unwrap().clone_from(&core.settings.project_profiles);
        drop(core);
        let sessions = self.session_control.sessions.read().unwrap().clone();
        snapshot["activity"] = activity_snapshot(&sessions, private);
        *self.session_control.desktop.snapshot.write().unwrap()=snapshot;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn settings_allowlist_never_changes_secrets() {
        let mut original = settings::AppSettings::default();
        original.remote.token = "secret-fixture".into();
        assert!(!public_settings(&original).to_string().contains("secret-fixture"));
        assert!(settings_patch(&original, json!({"remote":{"token":"replacement"}})).is_err());
        assert!(settings_patch(&original, json!({"quota_interval_minutes":1})).is_err());
        assert!(settings_patch(&original, json!({"weekly_hours":73})).is_err());
        assert!(settings_patch(&original, json!({"weekly_remaining_percent":9})).is_err());
        let reminder = json!({"weekly_reminder":false, "weekly_hours":6, "weekly_remaining_percent":90});
        let updated = public_settings(&settings_patch(&original, reminder.clone()).unwrap());
        for (key, value) in reminder.as_object().unwrap() { assert_eq!(&updated[key], value); }
        assert!(settings_patch(&original, json!({"quota_policy":{"mode":"automatic"}})).is_err());
        assert!(settings_patch(&original, json!({"quota_strategy":"bogus"})).is_err());
        let routed = settings_patch(&original, json!({"quota_strategy":"pace"})).unwrap();
        assert_eq!(public_settings(&routed)["quota_strategy"], "pace");
        assert_eq!(routed.quota_policy.mode, original.quota_policy.mode);
        assert!(settings_patch(&original, json!({"session_alerts":{"unknown":true}})).is_err());
        let changed = settings_patch(&original, json!({"theme":"Light"})).unwrap();
        assert_eq!(changed.remote.token, "secret-fixture");
        let changed = settings_patch(&original, json!({"quota_check_scope":"all_o_auth","switch_policy":"ask"})).unwrap();
        assert_eq!(changed.quota_check_scope, settings::QuotaCheckScope::AllOAuth);
    }

    #[test]
    fn activity_excludes_paths_and_hides_titles_in_private_mode() {
        let mut session: sessions::SessionSummary = serde_json::from_value(json!({
            "tool":"codex","id":"sample","title":"private title","project_dir":"private path",
            "status":"Running","activity":"Approval","file_size":0,"partial_only":false,
            "tokens":{"input_tokens":0,"output_tokens":0,"cache_read_tokens":0,"cache_write_tokens":0,"total_tokens":0}
        })).unwrap();
        let activity = activity_snapshot(std::slice::from_ref(&session), true);
        assert_eq!(activity["sessions"][0]["activity"], "Approval");
        assert!(!activity.to_string().contains("private"));
        session.status = SessionStatus::Finished;
        assert_eq!(activity_snapshot(&[session], false)["sessions"], json!([]));
        assert_eq!(quota_issue(&QuotaState::Error("sensitive".into())), Some("failed"));
    }
}
