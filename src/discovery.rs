use super::*;
use settings::Detection;

#[derive(Default)]
pub(super) struct State {
    pub live: HashMap<ProviderId, Uuid>,
    pub ignored: HashMap<ProviderId, String>,
    pub fingerprints: HashMap<ProviderId, String>,
    pub stable: HashSet<ProviderId>,
}

pub(super) fn stable_identity(provider: &dyn Provider, snapshot: &Snapshot) -> bool {
    if !quota::is_snapshot_oauth(snapshot) || provider.identity(snapshot).key.is_none() {
        return false;
    }
    match snapshot {
        Snapshot::Claude { account, .. } => account.as_ref().is_some_and(|a| {
            providers::token(&a["accountUuid"]).is_some()
                && providers::token(&a["organizationUuid"]).is_some()
        }),
        Snapshot::Codex(bytes) => {
            let Ok(auth) = providers::parse(bytes) else { return false };
            let Some(claims) = providers::token(&auth["tokens"]["id_token"]).and_then(providers::jwt)
            else {
                return false;
            };
            let extra = &claims["https://api.openai.com/auth"];
            providers::profile_info(snapshot).account_id.is_some()
                && (providers::token(&extra["chatgpt_user_id"]).is_some()
                    || providers::token(&claims["sub"]).is_some())
        }
        Snapshot::Agy { possibly_stale: false, .. } => {
            providers::profile_info(snapshot).account_id.is_some()
        }
        _ => false,
    }
}

impl AppCore {
    pub(super) fn observe(&mut self, pid: ProviderId, snapshot: Option<&Snapshot>) {
        self.discovery.live.remove(&pid);
        self.discovery.stable.remove(&pid);
        let Some(snapshot) = snapshot else {
            self.discovery.fingerprints.remove(&pid);
            return;
        };
        let signature =
            providers::fingerprint("local", &serde_json::to_string(snapshot).unwrap_or_default());
        if self.discovery.fingerprints.insert(pid, signature.clone()).as_ref() == Some(&signature) {
            self.discovery.stable.insert(pid);
        }
        if matches!(snapshot, Snapshot::Agy { possibly_stale: true, .. }) {
            return;
        }
        let Ok(duplicate) = self.vault.duplicate(self.provider(pid), snapshot) else { return };
        let id = duplicate.or_else(|| {
            self.vault.active(pid).filter(|&id| {
                self.vault.snapshot(id).is_ok_and(|saved| {
                    &saved == snapshot || providers::agy::same_refresh_credential(snapshot, &saved)
                })
            })
        });
        let id = id.or_else(|| {
            let login = Codex::endpoint_login(snapshot)?;
            let mut matches = self.vault.profiles().iter().filter(|p| p.provider == pid)
                .filter_map(|p| {
                    let saved = self.vault.snapshot(p.id).ok()?;
                    (Codex::endpoint_login(&saved)? == login).then_some(p.id)
                });
            let first = matches.next()?;
            let active = self.vault.active(pid);
            match matches.next() {
                None => Some(first),
                Some(second) => active.filter(|&id| id == first || id == second || matches.any(|m| m == id)),
            }
        });
        if let Some(id) = id {
            self.discovery.live.insert(pid, id);
        }
    }

    pub(super) fn pending_local(&self, pid: ProviderId) -> bool {
        self.settings.detection != Detection::Off
            && self.displayed_active_id(pid).is_none()
            && self
                .discovery
                .fingerprints
                .get(&pid)
                .is_some_and(|f| self.discovery.ignored.get(&pid) != Some(f))
    }

    pub(super) fn reconcile(&mut self, pid: ProviderId) -> anyhow::Result<()> {
        if !self.discovery.stable.contains(&pid) || self.settings.detection == Detection::Off {
            return Ok(());
        }
        let id = self.displayed_active_id(pid);
        if let Some(id) = id {
            if self.settings.archived.contains(&id) || self.quota_loading.contains(&id) {
                return Ok(());
            }
        } else if self.settings.detection != Detection::Auto || !self.pending_local(pid) {
            return Ok(());
        }
        let provider = self.provider(pid);
        let live = provider.capture()?;
        if !stable_identity(provider, &live)
            || quota::is_snapshot_token_expired(&live, Utc::now())
            || self.discovery.fingerprints.get(&pid)
                != Some(&providers::fingerprint("local", &serde_json::to_string(&live)?))
            || self.vault.duplicate(provider, &live)? != id
        {
            return Ok(());
        }
        if let Some(id) = id {
            let saved = self.vault.snapshot(id)?;
            if saved == live && self.vault.active(pid) == Some(id) {
                return Ok(());
            }
            if !stable_identity(provider, &saved) {
                return Ok(());
            }
            // Do not revert a newer vault renewal to an older local token.
            if let (Some(a), Some(b)) =
                (expiry(&providers::profile_info(&saved)), expiry(&providers::profile_info(&live)))
            {
                if a > b {
                    return Ok(());
                }
            } else if saved != live {
                return Ok(());
            }
        }
        let name = self
            .vault
            .profiles()
            .iter()
            .find(|p| Some(p.id) == id)
            .map(|p| p.name.clone())
            .unwrap_or_else(|| suggested_profile_name(provider, &live));
        let provider: &dyn Provider = match pid {
            ProviderId::Claude => &self.claude,
            ProviderId::Codex => &self.codex,
            ProviderId::Agy => &self.agy,
        };
        let saved = self.vault.save(provider, id, &name, live)?;
        self.discovery.live.insert(pid, saved);
        self.log(LogLevel::Success, t("desk.synced"));
        Ok(())
    }
}

pub fn expiry(info: &providers::ProfileInfo) -> Option<DateTime<Utc>> {
    let value = info.expires_at.as_deref()?;
    if let Ok(n) = value.parse::<i64>() {
        DateTime::from_timestamp(if n > 100_000_000_000 { n / 1000 } else { n }, 0)
    } else {
        DateTime::parse_from_rfc3339(value).ok().map(|v| v.with_timezone(&Utc))
    }
}

pub(super) fn poll(core: &Arc<Mutex<AppCore>>, tray: &Mutex<Option<TrayHandle>>, ctx: &egui::Context) {
    let model = {
        let mut c = core.lock().unwrap();
        if c.settings.detection == Detection::Off {
            return;
        }
        for pid in ALL_PROVIDERS {
            // A stable login needs no vault scan until the CLI or profile list changes.
            if c.discovery.stable.contains(&pid) && c.displayed_active_id(pid).is_some() {
                if let Ok(Some(live)) = c.provider(pid).capture_optional() {
                    let sig =
                        providers::fingerprint("local", &serde_json::to_string(&live).unwrap_or_default());
                    if c.discovery.fingerprints.get(&pid) == Some(&sig) {
                        continue;
                    }
                }
            }
            c.refresh_provider_status(pid);
            if c.reconcile(pid).is_err() {
                c.discovery.stable.remove(&pid);
                c.log(LogLevel::Warn, t("desk.sync_failed"));
            } else if c
                .displayed_active_id(pid)
                .is_some_and(|id| c.quota_loading.contains(&id) || c.settings.archived.contains(&id))
            {
                c.discovery.stable.remove(&pid);
            }
        }
        c.tray_model()
    };
    sync_tray_model(tray, model);
    ctx.request_repaint();
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn seconds_and_millis_match() {
        let mut info =
            providers::ProfileInfo { expires_at: Some("1800000000".into()), ..Default::default() };
        let first = expiry(&info).unwrap();
        info.expires_at = Some("1800000000000".into());
        assert_eq!(Some(first), expiry(&info));
    }
}
