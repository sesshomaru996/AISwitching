use super::*;
use crate::settings::ClaudeRefreshMode;
use sha2::{Digest, Sha256};
use std::{fs, path::PathBuf};

pub fn inactive_candidate(mode: ClaudeRefreshMode, saved: &Snapshot, now: DateTime<Utc>) -> bool {
    mode == ClaudeRefreshMode::OfficialThenApp && needs_refresh(saved, now)
}

// Inspect the OAuth file even when settings.json currently selects an endpoint.
fn check_home(home: &Claude, saved: &Snapshot, refresh: &str) -> anyhow::Result<()> {
    let Some(bytes) = fsutil::read(&home.config.join(".credentials.json"))? else { return Ok(()) };
    let data = parse(&bytes)?;
    let oauth = &data["claudeAiOauth"];
    anyhow::ensure!(oauth.is_object() && token(&oauth["refreshToken"]) != Some(refresh), "in use");
    anyhow::ensure!(token(&oauth["refreshToken"]).is_some() || token(&oauth["accessToken"]).is_some(), "invalid login");
    if let Some(bytes) = fsutil::read(&home.global()?)? {
        let global = parse(&bytes)?;
        anyhow::ensure!(global.is_object(), "invalid config");
        let Snapshot::Claude { account: Some(account), .. } = saved else { return Ok(()) };
        let other = &global["oauthAccount"];
        for field in ["accountUuid", "emailAddress"] {
            if let Some((a, b)) = token(&account[field]).zip(token(&other[field])) {
                anyhow::ensure!(!a.eq_ignore_ascii_case(b), "in use");
            }
        }
    }
    Ok(())
}

impl LiveStore<'_> {
    pub(super) fn group(&self) -> String {
        format!("{BACKUP_GROUP}/{}", self.id)
    }

    fn check_unused(&self, saved: &Snapshot, refresh: &str) -> anyhow::Result<()> {
        check_home(self.claude, saved, refresh)?;
        let default = self.claude.home.join(".claude");
        if self.claude.config != default {
            check_home(&Claude { config: default, home: self.claude.home.clone() }, saved, refresh)?;
        }
        let instances = self.vault.root().join("instances");
        if instances.try_exists()? {
            for entry in fs::read_dir(instances)? {
                let entry = entry?;
                if entry.path().metadata()?.is_dir() {
                    check_home(&Claude { config: entry.path(), home: entry.path() }, saved, refresh)?;
                }
            }
        }
        for profile in self.vault.profiles() {
            if profile.provider == ProviderId::Claude && profile.id != self.id {
                let other = self.vault.snapshot(profile.id)?;
                if let Snapshot::Claude { credentials, .. } = other {
                    let data = parse(&credentials)?;
                    anyhow::ensure!(token(&data["claudeAiOauth"]["refreshToken"]) != Some(refresh), "in use");
                }
            }
        }
        Ok(())
    }

    fn backup_saved(&self, saved: &Snapshot) -> anyhow::Result<()> {
        let mut tx = Transaction::default();
        tx.original("snapshot", self.id.to_string(), Some(serde_json::to_vec(saved)?));
        self.vault.backup_transaction(&self.group(), &tx)
    }

    pub fn begin_inactive(&self, saved: &Snapshot, now: DateTime<Utc>) -> Result<Request, Failure> {
        let data = credentials(saved).ok_or(Failure::Local)?;
        let oauth = &data["claudeAiOauth"];
        let refresh = token(&oauth["refreshToken"]).filter(|s| !s.trim().is_empty()).ok_or(Failure::Local)?;
        if rejected(self.vault, self.id, saved)? {
            return Err(Failure::SignIn);
        }
        let check = || {
            if self.vault.active(ProviderId::Claude) == Some(self.id)
                || self.vault.snapshot(self.id).as_ref().ok() != Some(saved)
            {
                return Err(Failure::Changed);
            }
            self.check_unused(saved, refresh).map_err(|_| Failure::InUse)
        };
        check()?;
        if self.last_backup().map_err(|_| Failure::Local)?
            .is_some_and(|last| now - last < chrono::Duration::seconds(COOLDOWN.as_secs() as i64))
        {
            return Err(Failure::Cooldown);
        }
        let request = request(oauth, refresh);
        self.backup_saved(saved).map_err(|_| Failure::Local)?;
        check()?;
        Ok(request)
    }

    pub fn finish_inactive(&mut self, saved: &Snapshot, response: Result<Fields, Failure>) -> Result<Snapshot, Failure> {
        if matches!(response, Err(Failure::InvalidGrant)) {
            fsutil::atomic_write(&marker(self.vault, self.id), &fingerprint(saved)?).map_err(|_| Failure::Local)?;
            return Err(Failure::SignIn);
        }
        let next = merge(saved, &response?).ok_or(Failure::Local)?;
        if self.save(saved, &next).is_err() {
            self.log(LogLevel::Warn, "quota.claude_refresh.retry");
            let backup = self.backup_saved(&next);
            if self.save(saved, &next).is_err() {
                backup.map_err(|_| Failure::Local)?;
                return Err(Failure::Recovered);
            }
        }
        Ok(next)
    }
}

fn marker(vault: &Vault, id: Uuid) -> PathBuf {
    vault.backup_root().join(BACKUP_GROUP).join(id.to_string()).join("invalid-grant.sha256")
}

pub fn rejected(vault: &Vault, id: Uuid, saved: &Snapshot) -> Result<bool, Failure> {
    let Some(hash) = fsutil::read(&marker(vault, id)).map_err(|_| Failure::Local)? else { return Ok(false) };
    Ok(hash == fingerprint(saved)?)
}

fn fingerprint(saved: &Snapshot) -> Result<Vec<u8>, Failure> {
    Ok(Sha256::digest(serde_json::to_vec(saved).map_err(|_| Failure::Local)?).to_vec())
}
