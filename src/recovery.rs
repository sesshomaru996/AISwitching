use crate::{dpapi, fsutil, quota::cache::QuotaCache, settings::AppSettings, store};
use anyhow::{Result, ensure};
use serde::{Serialize, de::DeserializeOwned};
use std::path::Path;

pub fn save<T: DeserializeOwned>(path: &Path, bytes: &[u8]) -> Result<()> {
    let _: T = serde_json::from_slice(bytes)?;
    let original = fsutil::read(path)?;
    if let Some(old) = &original {
        // Never let a fallback default overwrite a damaged primary or its backup.
        let _: T = serde_json::from_slice(old)?;
    }
    let sealed = dpapi::seal(bytes)?;
    let mut tx = fsutil::Transaction::default();
    tx.file(&path.with_extension("json.bak"), Some(sealed))?;
    tx.file_from(path, original, Some(bytes.to_vec()));
    tx.commit()
}

fn recover<T: DeserializeOwned + Serialize>(
    path: &Path,
    validate: impl FnOnce(T) -> Result<T>,
) -> Result<bool> {
    let Some(bytes) = fsutil::read(path)? else {
        return Ok(false);
    };
    let backup = path.with_extension("json.bak");
    if serde_json::from_slice::<T>(&bytes).is_ok() {
        if !backup.try_exists()? {
            fsutil::atomic_write(&backup, &dpapi::seal(&bytes)?)?;
        }
        return Ok(false);
    }
    let sealed = std::fs::read(backup)?;
    let restored = validate(serde_json::from_slice(&dpapi::open(&sealed)?)?)?;
    let bad = path.with_extension(format!("json.bad-{}.dpapi", uuid::Uuid::new_v4()));
    fsutil::atomic_write(&bad, &dpapi::seal(&bytes)?)?;
    ensure!(
        fsutil::compare_write(path, &bytes, &serde_json::to_vec_pretty(&restored)?)?,
        "state changed"
    );
    Ok(true)
}

pub fn startup(root: &Path) -> Vec<(&'static str, &'static str)> {
    let files = [
        (
            "settings.json",
            recover::<AppSettings>(&root.join("settings.json"), |mut s| {
                // A previous generation must not revive access or start unattended switches.
                s.remote = Default::default();
                s.quota_policy = Default::default();
                s.auto_check_quota = false;
                s.detection = crate::settings::Detection::Off;
                Ok(s)
            }),
        ),
        (
            "profiles.json",
            recover(&root.join("profiles.json"), |idx| {
                store::Vault::validate_index(root, idx)
            }),
        ),
        (
            "quota_cache.json",
            recover::<QuotaCache>(&root.join("quota_cache.json"), Ok),
        ),
    ];
    files
        .into_iter()
        .filter_map(|(name, result)| match result {
            Ok(false) => None,
            Ok(true) => Some((name, "recovery.restored")),
            Err(_) => Some((name, "recovery.failed")),
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn damaged_state_does_not_revive_remote_or_overwrite_unrecoverable_files() {
        let dir = fsutil::TestDir::new();
        let path = dir.0.join("settings.json");
        let mut s = AppSettings::default();
        s.remote.enabled = true;
        s.remote.token = "fixture".into();
        s.compact = true;
        crate::settings::save_settings(&dir.0, &s).unwrap();
        std::fs::write(&path, [0; 10]).unwrap();
        assert_eq!(startup(&dir.0), [("settings.json", "recovery.restored")]);
        let loaded = crate::settings::load_settings(&dir.0).unwrap();
        assert_eq!(loaded.detection, crate::settings::Detection::Off);
        assert!(loaded.compact && !loaded.remote.enabled && loaded.remote.token.is_empty());
        assert!(startup(&dir.0).is_empty());
        std::fs::write(&path, b"broken").unwrap();
        std::fs::write(path.with_extension("json.bak"), b"broken").unwrap();
        assert_eq!(startup(&dir.0), [("settings.json", "recovery.failed")]);
        assert!(crate::settings::save_settings(&dir.0, &s).is_err());
        assert_eq!(std::fs::read(path).unwrap(), b"broken");
    }
}
