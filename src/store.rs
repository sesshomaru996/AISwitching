use crate::{dpapi, fsutil::{self, Transaction}, providers::{Provider, ProviderId, Snapshot, ProfileInfo, profile_info}};
use anyhow::{Context, Result, anyhow, ensure};
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use std::{collections::BTreeMap, fs, io, path::{Path, PathBuf}};
use uuid::Uuid;

#[derive(Clone, Serialize, Deserialize)]
pub struct Profile {
    pub id: Uuid,
    pub provider: ProviderId,
    pub name: String,
    pub label: Option<String>,
    pub plan: Option<String>,
    #[serde(default)]
    pub info: ProfileInfo,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
    pub last_used: Option<DateTime<Utc>>,
}

#[derive(Clone, Default, Serialize, Deserialize)]
struct Index {
    profiles: Vec<Profile>,
    active: BTreeMap<ProviderId, Uuid>,
}

pub struct Vault {
    root: PathBuf,
    index: Index,
}

impl Vault {
    pub fn load(root: PathBuf) -> Result<Self> {
        let index = fsutil::read(&root.join("profiles.json"))?
            .map(|bytes| serde_json::from_slice(&bytes).context("profiles.json không hợp lệ"))
            .transpose()?.unwrap_or_default();
        Ok(Self { root, index })
    }

    pub fn empty(root: PathBuf) -> Self {
        Self { root, index: Index::default() }
    }

    pub fn profiles(&self) -> &[Profile] {
        &self.index.profiles
    }

    pub fn active(&self, provider: ProviderId) -> Option<Uuid> {
        self.index.active.get(&provider).copied()
    }

    pub fn backup_root(&self) -> PathBuf {
        self.root.join("backups")
    }

    fn profile(&self, id: Uuid) -> Result<&Profile> {
        self.profiles().iter().find(|profile| profile.id == id).context("Không tìm thấy hồ sơ")
    }

    fn snapshot_path(&self, id: Uuid) -> PathBuf {
        self.root.join("profiles").join(id.to_string()).join("snapshot.dpapi")
    }

    pub fn snapshot(&self, id: Uuid) -> Result<Snapshot> {
        let sealed = fs::read(self.snapshot_path(id)).context("Không đọc được snapshot")?;
        serde_json::from_slice(&dpapi::open(&sealed)?).context("Snapshot không hợp lệ")
    }

    pub fn duplicate(&self, provider: &dyn Provider, live: &Snapshot) -> Result<Option<Uuid>> {
        let Some(key) = provider.identity(live).key else { return Ok(None) };
        for profile in self.profiles().iter().filter(|p| p.provider == provider.id()) {
            if provider.identity(&self.snapshot(profile.id)?).key.as_deref() == Some(&key) {
                return Ok(Some(profile.id));
            }
        }
        Ok(None)
    }

    pub fn save(
        &mut self, provider: &dyn Provider, id: Option<Uuid>, name: &str, live: Snapshot,
    ) -> Result<Uuid> {
        self.save_with_active(provider, id, name, live, true)
    }

    pub fn save_with_active(&mut self, provider: &dyn Provider, id: Option<Uuid>, name: &str, live: Snapshot, id_was_live: bool) -> Result<Uuid> {
        let name = clean_name(name)?;
        let identity = provider.identity(&live);
        let info = profile_info(&live);
        let mut next = self.index.clone();
        let now = Utc::now();
        let id = if let Some(id) = id {
            let profile = next.profiles.iter_mut().find(|p| p.id == id && p.provider == provider.id())
                .context("Không tìm thấy hồ sơ của công cụ này")?;
            profile.name = name;
            profile.updated_at = now;
            profile.label = identity.label;
            profile.plan = identity.plan;
            profile.info = info;
            id
        } else {
            let id = Uuid::new_v4();
            next.profiles.push(Profile {
                id, provider: provider.id(), name, label: identity.label, plan: identity.plan, info,
                created_at: now, updated_at: now, last_used: None,
            });
            id
        };
        if id_was_live { next.active.insert(provider.id(), id); }
        let mut tx = Transaction::default();
        self.stage_snapshot(&mut tx, id, &live)?;
        self.finish(provider.id(), next, tx)?;
        Ok(id)
    }

    pub fn update(&mut self, provider: &dyn Provider, id: Uuid, live: Snapshot) -> Result<()> {
        let saved = self.snapshot(id)?;
        let saved_identity = provider.identity(&saved);
        let live_identity = provider.identity(&live);
        if let (Some(saved), Some(live)) = (saved_identity.key, live_identity.key) {
            ensure!(saved == live, "Tài khoản hiện tại khác hồ sơ đã chọn");
        }
        let name = self.profile(id)?.name.clone();
        self.save(provider, Some(id), &name, live)?;
        Ok(())
    }

    pub fn rename(&mut self, id: Uuid, name: &str) -> Result<()> {
        let mut next = self.index.clone();
        let profile = next.profiles.iter_mut().find(|p| p.id == id).context("Không tìm thấy hồ sơ")?;
        profile.name = clean_name(name)?;
        profile.updated_at = Utc::now();
        let provider = profile.provider;
        self.finish(provider, next, Transaction::default())
    }

    pub fn delete(&mut self, id: Uuid) -> Result<()> {
        let provider = self.profile(id)?.provider;
        let mut next = self.index.clone();
        next.profiles.retain(|p| p.id != id);
        next.active.retain(|_, active| *active != id);
        let mut tx = Transaction::default();
        tx.file(&self.snapshot_path(id), None)?;
        self.finish(provider, next, tx)?;
        let _ = fs::remove_dir(self.root.join("profiles").join(id.to_string()));
        Ok(())
    }

    pub fn switch(&mut self, provider: &dyn Provider, id: Uuid) -> Result<()> {
        ensure!(self.profile(id)?.provider == provider.id(), "Hồ sơ không thuộc công cụ này");
        let mut next = self.index.clone();
        let mut tx = Transaction::default();
        let mut destination = self.snapshot(id)?;
        if let Some(active) = self.active(provider.id()).filter(|&a| self.profile(a).is_ok()) {
            let saved = self.snapshot(active)?;
            let identity = provider.identity(&saved);
            if let Some(live) = provider.capture_optional()? {
                let live_identity = provider.identity(&live);
                if identity.key.is_some() && identity.key == live_identity.key {
                    self.stage_snapshot(&mut tx, active, &live)?;
                    let current = next.profiles.iter_mut().find(|p| p.id == active)
                        .context("Hồ sơ đang dùng không tồn tại")?;
                    current.updated_at = Utc::now();
                    current.label = live_identity.label;
                    current.plan = live_identity.plan;
                    current.info = profile_info(&live);
                    if active == id {
                        destination = live;
                    }
                } else if active == id && saved == live {
                    // With no stable identity, identical raw snapshots require no write-back.
                    destination = live;
                }
            }
        }
        provider.apply(&destination, &mut tx)?;
        next.profiles.iter_mut().find(|p| p.id == id)
            .ok_or_else(|| anyhow!("Không tìm thấy hồ sơ đích"))?.last_used = Some(Utc::now());
        next.active.insert(provider.id(), id);
        self.finish(provider.id(), next, tx)
    }

    fn stage_snapshot(&self, tx: &mut Transaction<'_>, id: Uuid, snapshot: &Snapshot) -> Result<()> {
        tx.file(&self.snapshot_path(id), Some(dpapi::seal(&serde_json::to_vec(snapshot)?)?))
    }

    pub fn commit_with_backup(&self, provider: ProviderId, tx: Transaction<'_>) -> Result<()> {
        let root = self.backup_root().join(provider.slug());
        let timestamp = format!("{}-{}", Utc::now().format("%Y%m%dT%H%M%S%.9fZ"), Uuid::new_v4());
        fsutil::atomic_write(&root.join(timestamp).join("backup.dpapi"), &dpapi::seal(&tx.backup_bytes()?)?)?;
        let result = tx.commit();
        prune(&root)?;
        result
    }

    fn finish(&mut self, provider: ProviderId, next: Index, mut tx: Transaction<'_>) -> Result<()> {
        tx.file(&self.root.join("profiles.json"), Some(serde_json::to_vec_pretty(&next)?))?;
        let result = self.commit_with_backup(provider, tx);
        if result.is_ok() {
            self.index = next;
        }
        result
    }
}

pub fn read_window_size(root: &Path) -> Option<[f32; 2]> {
    let bytes = fsutil::read(&root.join("window.json")).ok()??;
    let size: [f32; 2] = serde_json::from_slice(&bytes).ok()?;
    size.iter().all(|value| value.is_finite() && (320.0..=8192.0).contains(value)).then_some(size)
}

pub fn write_window_size(root: &Path, size: [f32; 2]) -> Result<()> {
    if !size.iter().all(|value| value.is_finite() && (320.0..=8192.0).contains(value)) {
        return Ok(());
    }
    fsutil::atomic_write(&root.join("window.json"), &serde_json::to_vec(&size)?)
}

fn clean_name(name: &str) -> Result<String> {
    let name = name.trim();
    ensure!(!name.is_empty(), "Tên hồ sơ không được để trống");
    Ok(name.to_owned())
}

fn prune(root: &Path) -> io::Result<()> {
    let mut backups = Vec::new();
    for entry in fs::read_dir(root)? {
        let entry = entry?;
        if entry.file_type()?.is_dir() && entry.path().join("backup.dpapi").is_file() {
            backups.push(entry.path());
        }
    }
    backups.sort_unstable();
    let excess = backups.len().saturating_sub(10);
    for path in backups.into_iter().take(excess) {
        fs::remove_file(path.join("backup.dpapi"))?;
        let _ = fs::remove_dir(path);
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        fsutil::TestDir,
        providers::{Agy, Codex},
        wincred::FakeCredentials,
    };

    fn codex_chatgpt_json(email_b64_payload: &str, refresh: &str, account_id: &str) -> Vec<u8> {
        format!(
            r#"{{"auth_mode":"chatgpt","tokens":{{"id_token":"e30.{email_b64_payload}.sig","access_token":"acc","refresh_token":"{refresh}","account_id":"{account_id}"}}}}"#
        )
        .into_bytes()
    }

    #[test]
    fn manual_endpoint_save_stays_inactive_and_detects_duplicate() {
        let root = TestDir::new(); let home = TestDir::new();
        let codex = Codex(home.0.clone()); let mut vault = Vault::empty(root.0.clone());
        let snap = Snapshot::Endpoint { provider: ProviderId::Codex, auth: Some(br#"{"OPENAI_API_KEY":"fixture-1234"}"#.to_vec()), config: "openai_base_url = 'https://example.test'\nmodel = 'm'\n".into() };
        let id = vault.save_with_active(&codex, None, "Example", snap.clone(), false).unwrap();
        assert_eq!(vault.active(ProviderId::Codex), None);
        assert_eq!(vault.duplicate(&codex, &snap).unwrap(), Some(id));
        assert_eq!(vault.profiles()[0].info.auth_kind, "endpoint");
        assert!(!std::fs::read_to_string(root.0.join("profiles.json")).unwrap().contains("fixture-1234"));
    }

    #[test]
    fn switch_writes_back_rotated_token_and_prunes_backups() {
        let vault_dir = TestDir::new();
        let codex_dir = TestDir::new();
        let codex = Codex(codex_dir.0.clone());

        // Account A: user-a@example.com
        // {"email":"user-a@example.com"} -> eyJlbWFpbCI6InVzZXItYUBleGFtcGxlLmNvbSJ9
        let auth_a_v1 = codex_chatgpt_json("eyJlbWFpbCI6InVzZXItYUBleGFtcGxlLmNvbSJ9", "ref-a-1", "acc-a");
        let auth_a_v2 = codex_chatgpt_json("eyJlbWFpbCI6InVzZXItYUBleGFtcGxlLmNvbSJ9", "ref-a-rotated", "acc-a");
        // Account B: user-b@example.com
        // {"email":"user-b@example.com"} -> eyJlbWFpbCI6InVzZXItYkBleGFtcGxlLmNvbSJ9
        let auth_b = codex_chatgpt_json("eyJlbWFpbCI6InVzZXItYkBleGFtcGxlLmNvbSJ9", "ref-b-1", "acc-b");

        let mut vault = Vault::load(vault_dir.0.clone()).unwrap();

        // Save A and B
        std::fs::write(codex_dir.0.join("auth.json"), &auth_a_v1).unwrap();
        let live_a = codex.capture().unwrap();
        let id_a = vault.save(&codex, None, "Tài khoản A", live_a).unwrap();

        std::fs::write(codex_dir.0.join("auth.json"), &auth_b).unwrap();
        let live_b = codex.capture().unwrap();
        let id_b = vault.save(&codex, None, "Tài khoản B", live_b).unwrap();

        // Duplicate detection finds B
        let dup = vault.duplicate(&codex, &codex.capture().unwrap()).unwrap();
        assert_eq!(dup, Some(id_b));

        // Switch back to A
        vault.switch(&codex, id_a).unwrap();
        assert_eq!(std::fs::read(codex_dir.0.join("auth.json")).unwrap(), auth_a_v1);
        assert_eq!(vault.active(ProviderId::Codex), Some(id_a));

        // Simulate Codex rotating refresh_token while A is active
        std::fs::write(codex_dir.0.join("auth.json"), &auth_a_v2).unwrap();

        // Now switch to B -> A must be re-captured (write-back) before applying B
        vault.switch(&codex, id_b).unwrap();
        assert_eq!(std::fs::read(codex_dir.0.join("auth.json")).unwrap(), auth_b);
        assert_eq!(vault.snapshot(id_a).unwrap(), Snapshot::Codex(auth_a_v2));

        // Perform 12 renames to ensure backups are pruned to at most 10
        for i in 0..12 {
            vault.rename(id_b, &format!("Hồ sơ B {i}")).unwrap();
        }
        let backup_entries = fs::read_dir(vault.backup_root().join("codex"))
            .unwrap()
            .filter_map(Result::ok)
            .count();
        assert!(backup_entries <= 10 && backup_entries > 0);

        // Delete profile A
        vault.delete(id_a).unwrap();
        assert_eq!(vault.profiles().len(), 1);

        // Window size roundtrip
        write_window_size(&vault_dir.0, [960.0, 640.0]).unwrap();
        assert_eq!(read_window_size(&vault_dir.0), Some([960.0, 640.0]));
    }

    #[test]
    fn failed_switch_rolls_back_agy_and_keeps_active_profile() {
        let vault_dir = TestDir::new();
        let gemini_dir = TestDir::new();
        let agy = Agy {
            gemini: gemini_dir.0.clone(),
            credentials: FakeCredentials::default(),
        };
        let mut vault = Vault::load(vault_dir.0.clone()).unwrap();

        let cred_a = br#"{"token":{"access_token":"a1","refresh_token":"r1","token_type":"Bearer","expiry":"2027-01-01T00:00:00Z"},"auth_method":"consumer"}"#;
        let cred_b = br#"{"token":{"access_token":"a2","refresh_token":"r2","token_type":"Bearer","expiry":"2027-01-01T00:00:00Z"},"auth_method":"consumer"}"#;

        let id_a = vault
            .save(&agy, None, "Agy A", Snapshot::Agy { primary: cred_a.to_vec(), unified: None })
            .unwrap();
        let id_b = vault
            .save(&agy, None, "Agy B", Snapshot::Agy { primary: cred_b.to_vec(), unified: None })
            .unwrap();

        vault.switch(&agy, id_a).unwrap();
        assert_eq!(vault.active(ProviderId::Agy), Some(id_a));

        // Inject credential write failure when switching to B
        agy.credentials.fail_write.set(true);
        assert!(vault.switch(&agy, id_b).is_err());
        assert_eq!(vault.active(ProviderId::Agy), Some(id_a));
        assert_eq!(
            std::fs::read(gemini_dir.0.join("jetski-standalone-oauth-token")).unwrap(),
            cred_a
        );
    }
}

