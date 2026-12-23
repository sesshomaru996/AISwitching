use super::*;

pub(super) fn recommendation(core: &AppCore, pid: ProviderId) -> Option<scheduler::Suggestion> {
    let active = core.displayed_active_id(pid)?;
    scheduler::recommend(core.vault.profiles(), &core.quotas, active, &core.settings, Utc::now())
}

pub(super) fn take_action(core: &mut AppCore) -> Option<(ProviderId, scheduler::Suggestion, bool)> {
    use scheduler::SwitchMode;
    let now = Utc::now();
    for pid in ALL_PROVIDERS {
        if core.scheduler.busy(pid) {
            continue;
        }
        let Some((source, mode)) = core.scheduler.pending.remove(&pid) else { continue };
        let Some(active) = core.displayed_active_id(pid) else {
            core.record_decision(pid, None, "route.no_active");
            continue;
        };
        if source != active || core.settings.switch_mode(active) != mode {
            core.record_decision(pid, None, "route.changed");
            continue;
        }
        let decision = core.decision(pid, now);
        let Some(suggestion) = decision.suggestion else {
            core.record_decision(pid, None, decision.reason);
            continue;
        };
        let to = Some(suggestion.to);
        let automatic = match mode {
            SwitchMode::Confirm => false,
            SwitchMode::Automatic => true,
            _ => {
                core.record_decision(pid, to, decision.reason);
                continue;
            }
        };
        if core.scheduler.blocked_until(pid, &core.quotas, now).is_some() {
            core.record_decision(pid, to, "route.pause");
            continue;
        }
        if core.scheduler.last_action.get(&pid).is_some_and(|at| now - *at < chrono::Duration::minutes(30)) {
            core.record_decision(pid, to, "route.cooldown");
            continue;
        }
        if !core.vault.snapshot(suggestion.to).is_ok_and(|target| {
            quota::is_snapshot_oauth(&target) && !quota::is_snapshot_token_expired(&target, now)
        }) {
            core.record_decision(pid, to, "route.invalid");
            continue;
        }
        // No unattended replacement of an external login, unverified identity or mismatched snapshot.
        if automatic && !eligible_auto(core, pid, suggestion.from, suggestion.to) {
            let reason = if core.terminals.contains(&suggestion.from) || core.terminals.contains(&suggestion.to) {
                "route.busy"
            } else { "route.identity" };
            core.record_decision(pid, to, reason);
            continue;
        }
        core.record_decision(pid, to, if automatic { "route.scanning" } else { "scheduler.confirm" });
        core.scheduler.last_action.insert(pid, now);
        return Some((pid, suggestion, automatic));
    }
    None
}

pub(super) fn eligible_auto(core: &AppCore, pid: ProviderId, from: Uuid, to: Uuid) -> bool {
    if core.vault.active(pid) != Some(from)
        || core.scheduler.busy(pid)
        || core.scheduler.blocked_until(pid, &core.quotas, Utc::now()).is_some()
        || core.terminals.contains(&from)
        || core.terminals.contains(&to)
    {
        return false;
    }
    let provider = core.provider(pid);
    let (Ok(live), Ok(saved), Ok(target)) =
        (provider.capture(), core.vault.snapshot(from), core.vault.snapshot(to))
    else {
        return false;
    };
    [&saved, &live, &target].iter().all(|snapshot| discovery::stable_identity(provider, snapshot))
        && !quota::is_snapshot_token_expired(&target, Utc::now())
        && provider.identity(&saved).key == provider.identity(&live).key
        && provider.identity(&target).key != provider.identity(&live).key
}

pub(super) fn after_switch(
    core: &Arc<Mutex<AppCore>>,
    tray: &Arc<Mutex<Option<TrayHandle>>>,
    ctx: &egui::Context,
    pid: ProviderId,
    id: Uuid,
) {
    let profile = {
        let guard = core.lock().unwrap();
        if !guard.settings.auto_check_quota || guard.displayed_active_id(pid) != Some(id) {
            return;
        }
        if guard.quotas.get(pid, id).is_some_and(|e| {
            e.error.is_none()
                && matches!(e.report.state, QuotaState::Ok { .. })
                && !quota::cache::stale(&e.report, Utc::now())
        }) {
            return;
        }
        guard
            .vault
            .profiles()
            .iter()
            .find(|p| p.id == id && p.provider == pid && p.info.auth_kind == "oauth")
            .cloned()
    };
    if let Some(profile) = profile.filter(|_| !offline()) {
        spawn_quota_fetch(core.clone(), tray.clone(), ctx.clone(), profile, true);
    }
}

pub(super) fn trigger_all_quota_check(
    core: &Arc<Mutex<AppCore>>,
    tray: &Arc<Mutex<Option<TrayHandle>>>,
    ctx: &egui::Context,
) {
    enqueue_checks(core, tray, ctx, false);
}

pub(super) fn run_scheduled_tick(
    core: &Arc<Mutex<AppCore>>,
    tray: &Arc<Mutex<Option<TrayHandle>>>,
    ctx: &egui::Context,
) {
    // Evaluate together after all provider queues drain, including fresh reports after restart.
    if tray.lock().unwrap().is_some() {
        let mut guard = core.lock().unwrap();
        let AppCore { vault, quotas, settings, quota_loading, .. } = &mut *guard;
        if quota_loading.is_empty()
            && let Some(body) = scheduler::weekly_reminders(vault.profiles(), quotas, settings, Utc::now())
        {
            guard.save_quotas();
            drop(guard);
            show_tray_balloon(tray, t("weekly.title"), &body, false);
        }
    }
    enqueue_checks(core, tray, ctx, true);
}

fn enqueue_checks(
    core: &Arc<Mutex<AppCore>>,
    tray: &Arc<Mutex<Option<TrayHandle>>>,
    ctx: &egui::Context,
    scheduled: bool,
) {
    let targets = {
        let mut guard = core.lock().unwrap();
        if scheduled && !guard.settings.auto_check_quota {
            return;
        }
        let active = guard.active_map();
        let profiles = guard.vault.profiles();
        let now = Utc::now();
        let mut targets = Vec::new();
        for pid in ALL_PROVIDERS {
            if scheduled && guard.scheduler.blocked_until(pid, &guard.quotas, now).is_some() {
                continue;
            }
            let running = guard.running_procs.get(&pid).is_some_and(|v| !v.is_empty());
            let ids = scheduler::select_profiles_for_scheduled_check(
                profiles,
                &active,
                pid,
                if scheduled { guard.settings.quota_check_scope } else { QuotaCheckScope::AllOAuth },
                active.get(&ProviderId::Agy).copied(),
            );
            for id in ids {
                if guard.settings.archived.contains(&id) || guard.quota_loading.contains(&id) {
                    continue;
                }
                let Some(p) = profiles.iter().find(|p| p.id == id) else { continue };
                if scheduled
                    && !guard.scheduler.due(
                        p,
                        guard.quotas.get(pid, id),
                        &guard.settings,
                        active.get(&pid) == Some(&id),
                        running,
                        now,
                    )
                {
                    continue;
                }
                targets.push(p.clone());
            }
        }
        targets.sort_by_key(|p| active.get(&p.provider) != Some(&p.id));
        if !scheduled && targets.is_empty() && guard.quota_loading.is_empty() {
            guard.set_notice(NoticeKind::Info, t("main.no_oauth"));
        }
        targets
    };
    if scheduled && !targets.is_empty() && offline() {
        return;
    }
    for profile in targets {
        spawn_quota_fetch(core.clone(), tray.clone(), ctx.clone(), profile, scheduled);
    }
    if !scheduled {
        ctx.request_repaint();
    }
}

pub(super) fn spawn_quota_fetch(
    core: Arc<Mutex<AppCore>>,
    tray: Arc<Mutex<Option<TrayHandle>>>,
    ctx: egui::Context,
    profile: Profile,
    is_scheduled: bool,
) {
    let pid = profile.provider;
    let start = {
        let mut guard = core.lock().unwrap();
        if let Some(until) = guard.scheduler.blocked_until(pid, &guard.quotas, Utc::now()) {
            if !is_scheduled {
                guard.set_notice(
                    NoticeKind::Warning,
                    tr!("ui.paused", time = until.with_timezone(&Local).format("%d/%m %H:%M")),
                );
                ctx.request_repaint();
            }
            return;
        }
        if !guard.quota_loading.insert(profile.id) {
            return;
        }
        let priority = !is_scheduled || guard.displayed_active_id(pid) == Some(profile.id);
        guard.scheduler.enqueue(pid, profile.id, is_scheduled, priority)
    };
    ctx.request_repaint();
    if !start {
        return;
    }
    std::thread::spawn(move || {
        let mut last = None::<Instant>;
        loop {
            let job = core.lock().unwrap().scheduler.next_job(pid);
            let Some((id, scheduled)) = job else { break };
            if let Some(sent) = last {
                std::thread::sleep(Duration::from_secs(1).saturating_sub(sent.elapsed()));
            }
            if check_one(&core, &tray, pid, id, scheduled) {
                last = Some(Instant::now());
            }
            core.lock().unwrap().quota_loading.remove(&id);
            ctx.request_repaint();
        }
        ctx.request_repaint();
    });
}

fn offline() -> bool {
    // A local hint only. A reported connection does not imply the quota service is reachable.
    use windows_sys::Win32::Networking::WinInet::InternetGetConnectedState;
    unsafe { InternetGetConnectedState(&mut 0, 0) == 0 }
}

fn check_one(
    core: &Mutex<AppCore>,
    tray: &Arc<Mutex<Option<TrayHandle>>>,
    pid: ProviderId,
    id: Uuid,
    scheduled: bool,
) -> bool {
    let (mut profile, snapshot, is_live_agy) = {
        let guard = core.lock().unwrap();
        if guard.scheduler.blocked_until(pid, &guard.quotas, Utc::now()).is_some() {
            return false;
        }
        let Some(profile) = guard.vault.profiles().iter().find(|p| p.id == id && p.provider == pid) else {
            return false;
        };
        if scheduled
            && (!guard.settings.auto_check_quota
                || guard.settings.archived.contains(&id)
                || profile.info.auth_kind != "oauth"
                || (guard.settings.quota_check_scope == QuotaCheckScope::ActiveOnly
                    && guard.displayed_active_id(pid) != Some(id)))
        {
            return false;
        }
        let live = pid == ProviderId::Agy && guard.is_live_agy_profile(id);
        if scheduled && pid == ProviderId::Agy && !live && !quota::agy::inactive_enabled() {
            return false;
        }
        (profile.clone(), guard.vault.snapshot(id), live)
    };
    let mut report = match &snapshot {
        Err(_) => QuotaReport::now(QuotaState::Error(t("main.snapshot").into())),
        Ok(snap) if scheduled && !quota::is_snapshot_oauth(snap) => return false,
        Ok(snap @ Snapshot::Claude { .. }) if scheduled && {
            let guard = core.lock().unwrap();
            guard.vault.active(pid) != Some(id)
                && claude_refresh::rejected(&guard.vault, id, snap) == Ok(true)
        } => return false,
        Ok(snap @ Snapshot::Claude { .. }) => fetch_claude(core, id, snap, &claude_refresh::Http, |current| {
            quota::fetch_for_snapshot(current, false, quota::agy::fetch_live)
        }),
        Ok(snap @ Snapshot::Agy { .. }) if !is_live_agy && quota::agy::inactive_enabled() => {
            let root = core.lock().unwrap().vault_root.clone();
            let mut result = quota::agy::isolated::fetch(&root, snap);
            {
                let mut guard = core.lock().unwrap();
                let live = guard.provider(pid).capture_optional().ok().flatten();
                if leaked(live.as_ref(), snap, guard.vault.active(pid) == Some(id)) {
                    quota::agy::disable_inactive();
                    guard.set_notice(NoticeKind::Error, t("quota.agy.leaked"));
                }
            }
            if let Some(next) = result.renewed {
                let mut guard = core.lock().unwrap();
                let AppCore { vault, agy, .. } = &mut *guard;
                if quota::agy::isolated::save(vault, agy, id, snap, next).is_err() {
                    if matches!(result.state, QuotaState::Ok { .. }) {
                        result.state = QuotaState::Warning(t("quota.sync_failed").into());
                    } else {
                        guard.log(LogLevel::Warn, t("quota.sync_failed"));
                    }
                }
            }
            QuotaReport::now(result.state)
        }
        Ok(snap) => quota::fetch_for_snapshot(snap, is_live_agy, quota::agy::fetch_live),
    };
    let (alerts, model) = {
        let mut guard = core.lock().unwrap();
        let settings = guard.settings.clone();
        guard.scheduler.record_outcome(&profile, &report, &settings);
        // A deletion, replacement or external login may race an in-flight request.
        if !guard.vault.profiles().iter().any(|p| p.id == id && p.provider == pid) {
            return true;
        }
        if let Ok(saved) = snapshot {
            let Ok(current) = guard.vault.snapshot(id) else { return true };
            if current != saved {
                let provider = guard.provider(pid);
                let Some(identity) = provider.identity(&saved).key else { return true };
                if provider.identity(&current).key != Some(identity) {
                    return true;
                }
            }
            if is_live_agy {
                if !guard.is_live_agy_profile(id) {
                    return true;
                }
                let AppCore { vault, agy, .. } = &mut *guard;
                match vault.sync_login(agy, id, &saved) {
                    Err(_) => guard.log(LogLevel::Warn, t("quota.sync_failed")),
                    Ok(live) => {
                        if let QuotaState::Ok { plan: slot @ None, .. } = &mut report.state {
                            if let Some((_, _, cached)) =
                                guard.agy_tier.as_ref().filter(|(account, at, _)| {
                                    *account == id && at.elapsed() < Duration::from_secs(3600)
                                })
                            {
                                *slot = Some(cached.clone());
                            } else {
                                let Ok(expected) = guard.vault.snapshot(id) else { return true };
                                drop(guard);
                                let plan = quota::agy::fetch_tier();
                                guard = core.lock().unwrap();
                                if guard.vault.snapshot(id).ok().as_ref() != Some(&expected)
                                    || guard.agy.capture().ok().as_ref() != Some(&live)
                                {
                                    return true;
                                }
                                guard.agy_tier = plan.clone().map(|tier| (id, Instant::now(), tier));
                                *slot = plan;
                            }
                        }
                    }
                }
            }
        }
        guard.record_quota(pid, id, report.clone());
        if matches!(report.state, QuotaState::Ok { .. })
            && let Some(active) = guard.displayed_active_id(pid)
        {
            guard.scheduler.pending.insert(pid, (active, settings.switch_mode(active)));
        }
        if settings.privacy {
            profile.name = pid.display_name().into();
        }
        let alerts = guard.scheduler.evaluate_low_quota_alerts(&profile, &report, &settings);
        match &report.state {
            QuotaState::Warning(msg) | QuotaState::RateLimited(msg) => guard.log(
                LogLevel::Warn,
                &tr!("main.quota_log", tool = pid.display_name(), name = profile.name, message = msg),
            ),
            QuotaState::Error(err) => guard.log(
                LogLevel::Error,
                &tr!("main.quota_error", tool = pid.display_name(), name = profile.name, error = err),
            ),
            _ => {}
        }
        for alert in &alerts {
            let (_, body) = scheduler::format_low_quota_alert(alert);
            guard.log(LogLevel::Warn, &body);
        }
        (alerts, guard.tray_model())
    };
    sync_tray_model(tray, model);
    for alert in alerts {
        let (title, body) = scheduler::format_low_quota_alert(&alert);
        show_tray_balloon(tray, &title, &body, true);
    }
    true
}

pub(super) fn renewed_claude_login(core: &AppCore, id: Uuid, previous: &Snapshot) -> Option<Snapshot> {
    if core.settings.claude_refresh_mode == ClaudeRefreshMode::Off
        || core.vault.active(ProviderId::Claude) != Some(id) {
        return None;
    }
    let live = core.claude.capture().ok()?;
    let (Snapshot::Claude { credentials: old, .. }, Snapshot::Claude { credentials: new, .. }) =
        (previous, &live) else { return None };
    let old = providers::parse(old).ok()?;
    let new = providers::parse(new).ok()?;
    (new["claudeAiOauth"]["accessToken"] != old["claudeAiOauth"]["accessToken"]
        && claude_refresh::same_account(previous, &live)
        && !quota::is_snapshot_token_expired(&live, Utc::now())).then_some(live)
}

/// The isolated check must never sign the live agy in to the account it was checking.
fn leaked(live: Option<&Snapshot>, checked: &Snapshot, switched: bool) -> bool {
    !switched && live.is_some_and(|live| providers::agy::same_refresh_credential(live, checked))
}

pub(crate) fn fetch_claude(
    core: &Mutex<AppCore>,
    id: Uuid,
    snap: &Snapshot,
    exchange: &impl claude_refresh::Exchange,
    fetch: impl Fn(&Snapshot) -> QuotaReport,
) -> QuotaReport {
    let prepared = claude_for_quota(core, id, snap.clone(), exchange);
    let report = match &prepared {
        Ok(current) => fetch(current),
        Err(reason) => QuotaReport::now(QuotaState::Warning(t(reason.key()).into())),
    };
    // Claude Code may have renewed the login while the quota request was in flight.
    if prepared.is_err() || matches!(&report.state, QuotaState::Message(s) if s == quota::expired_message()) {
        let newer = renewed_claude_login(&core.lock().unwrap(), id, prepared.as_ref().unwrap_or(snap));
        if let Some(newer) = newer {
            fetch(&newer)
        } else { report }
    } else { report }
}

fn claude_for_quota(
    core: &Mutex<AppCore>,
    id: Uuid,
    snapshot: Snapshot,
    exchange: &impl claude_refresh::Exchange,
) -> Result<Snapshot, claude_refresh::Failure> {
    use claude_refresh::{Failure, LiveStore};

    let (_refresh_lock, pending) = {
        let mut guard = core.lock().unwrap();
        let mode = guard.settings.claude_refresh_mode;
        if mode == ClaudeRefreshMode::Off {
            return Ok(snapshot);
        }
        let AppCore { vault, claude, logs, claude_refresh_attempt, .. } = &mut *guard;
        if vault.active(ProviderId::Claude) != Some(id) {
            if !claude_refresh::inactive_candidate(mode, &snapshot, Utc::now()) {
                return Ok(snapshot);
            }
            let store = LiveStore { vault, claude, logs, id };
            let _lock = instance::SingleInstance::acquire(claude_refresh::MUTEX_NAME)
                .map_err(|_| Failure::Local)?
                .ok_or(Failure::Busy)?;
            let request = store.begin_inactive(&snapshot, Utc::now())?;
            drop(guard);
            let response = exchange.refresh(&request);
            let mut guard = core.lock().unwrap();
            let AppCore { vault, claude, logs, .. } = &mut *guard;
            return LiveStore { vault, claude, logs, id }.finish_inactive(&snapshot, response);
        }
        // Claude documents auth status as a query, not a refresh command.
        // Prefer a Claude-renewed login, without writing the vault before an app exchange.
        let snapshot = vault.snapshot(id).map_err(|_| Failure::Local)?;
        let now = Utc::now();
        let live = if mode == ClaudeRefreshMode::OfficialThenApp {
            claude.capture_optional().map_err(|_| Failure::Local)?
        } else {
            None
        };
        if !live.as_ref().is_some_and(|live| claude_refresh::needs_refresh(live, now)) {
            return match vault.sync_login(claude, id, &snapshot) {
                Ok(live) => Ok(live),
                Err(_) => {
                    logs.push(LogLevel::Warn, t("quota.sync_failed"));
                    Ok(snapshot)
                }
            };
        }
        let refresh_lock = instance::SingleInstance::acquire(claude_refresh::MUTEX_NAME)
            .map_err(|_| Failure::Local)?
            .ok_or(Failure::Busy)?;
        let mut store = LiveStore { vault, claude, logs, id };
        let Some(pending) = claude_refresh::begin(
            &mut store,
            snapshot.clone(),
            now,
            Instant::now(),
            claude_refresh_attempt.entry(id).or_default(),
        )?
        else {
            return Ok(snapshot);
        };
        store.logs.push(LogLevel::Info, t("quota.claude_refresh.sending"));
        (refresh_lock, pending)
    };
    let response = claude_refresh::send(exchange, &pending)?;
    let mut guard = core.lock().unwrap();
    let AppCore { vault, claude, logs, .. } = &mut *guard;
    claude_refresh::finish(&mut LiveStore { vault, claude, logs, id }, pending, response)
}

#[cfg(test)]
mod leak_tests {
    use super::*;

    #[test]
    fn only_the_checked_login_appearing_live_counts_as_a_leak() {
        let snap = |refresh: &str| Snapshot::Agy {
            primary: serde_json::to_vec(&serde_json::json!({"token":{"refresh_token":refresh}})).unwrap(),
            unified: None, source: providers::AgySource::Legacy, possibly_stale: false,
        };
        let checked = snap("spare");
        assert!(!leaked(None, &checked, false));
        assert!(!leaked(Some(&snap("live")), &checked, false));
        assert!(leaked(Some(&checked), &checked, false));
        assert!(!leaked(Some(&checked), &checked, true));
    }
}
