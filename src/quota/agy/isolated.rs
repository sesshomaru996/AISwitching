use super::{base_command, classify_output, executable, run, Duration, QuotaState};
use crate::{
    AppPaths, fsutil, i18n::t,
    providers::{agy::{FALLBACK_FILES, PRIMARY, UNIFIED, decode_and_validate, same_refresh_credential}, Agy, Provider, ProviderId, Snapshot},
    store::Vault,
    wincred::{Credentials, WindowsCredentials},
};
use sha2::{Digest, Sha256};
use std::{fs, path::{Path, PathBuf}, process::Command};
use uuid::Uuid;

const HOMES: &str = "agy-quota";

struct Home(PathBuf);

impl Drop for Home {
    fn drop(&mut self) {
        for _ in 0..5 {
            if fs::remove_dir_all(&self.0).is_ok() || !self.0.exists() { return; }
            std::thread::sleep(Duration::from_millis(50));
        }
    }
}

pub fn cleanup(root: &Path) {
    let Ok(entries) = fs::read_dir(root.join(HOMES)) else { return };
    for entry in entries.flatten() {
        if Uuid::parse_str(&entry.file_name().to_string_lossy()).is_ok()
            && entry.file_type().is_ok_and(|kind| kind.is_dir())
            && entry.metadata().and_then(|m| m.modified()).ok()
                .and_then(|time| time.elapsed().ok()).is_some_and(|age| age > Duration::from_secs(3600))
        {
            drop(Home(entry.path()));
        }
    }
}

pub struct Check {
    pub state: QuotaState,
    pub renewed: Option<Snapshot>,
    exit_ok: bool,
    removed: bool,
}

fn failed() -> Check {
    Check { state: QuotaState::Error(t("quota.agy.start").into()), renewed: None, exit_ok: false, removed: false }
}

pub fn fetch(root: &Path, saved: &Snapshot) -> Check {
    let Some(exe) = executable("agy") else {
        return Check { state: QuotaState::Error(t("quota.agy.missing").into()), ..failed() };
    };
    check(root, saved, exe, |cmd| run(cmd, true))
}

fn check(
    root: &Path, saved: &Snapshot, exe: PathBuf,
    runner: impl FnOnce(&mut Command) -> Result<(bool, String, String), QuotaState>,
) -> Check {
    let path = root.join(HOMES).join(Uuid::new_v4().to_string());
    let mut result = failed();
    let setup = || -> anyhow::Result<Home> {
        let Snapshot::Agy { primary, .. } = saved else { anyhow::bail!("profile") };
        let bytes = decode_and_validate(primary)?;
        fs::create_dir_all(root.join(HOMES))?;
        fs::create_dir(&path)?;
        let home = Home(path.clone());
        for dir in ["AppData/Roaming", "AppData/Local"] {
            fs::create_dir_all(path.join(dir))?;
        }
        for file in FALLBACK_FILES {
            fsutil::atomic_write(&path.join(".gemini").join(file), &bytes)?;
        }
        Ok(home)
    };
    if let Ok(home) = setup() {
        let mut command = isolated_command(exe, &path);
        command.args(["usage", "--json"]);
        result.state = match runner(&mut command) {
            Ok((ok, stdout, stderr)) => {
                result.exit_ok = ok;
                classify_output(ok, &stdout, &stderr)
            }
            Err(state) => state,
        };
        result.renewed = renewed(&path, saved);
        drop(home);
    }
    result.removed = matches!(path.try_exists(), Ok(false));
    if !result.removed { result.state = QuotaState::Warning(t("quota.agy.cleanup").into()); }
    result
}

fn isolated_command(exe: PathBuf, path: &Path) -> Command {
    let mut command = base_command(exe);
    command.current_dir(path)
        .env("HOME", path).env("USERPROFILE", path)
        .env("APPDATA", path.join("AppData/Roaming"))
        .env("LOCALAPPDATA", path.join("AppData/Local"))
        .env("AGY_CLI_FORCE_FILE_TOKEN_STORAGE", "true");
    command
}

fn renewed(path: &Path, saved: &Snapshot) -> Option<Snapshot> {
    let Snapshot::Agy { primary, unified, source, possibly_stale } = saved else { return None };
    let mut changed = None;
    for file in FALLBACK_FILES {
        let Some(bytes) = fsutil::read(&path.join(".gemini").join(file)).ok()? else { continue };
        let next = decode_and_validate(&bytes).ok()?;
        if next == *primary { continue; }
        if changed.as_ref().is_some_and(|other| *other != next) { return None; }
        changed = Some(next);
    }
    let next = changed?;
    Some(Snapshot::Agy {
        unified: unified.as_ref().map(|_| next.clone()), primary: next,
        source: *source, possibly_stale: *possibly_stale,
    })
}

pub fn save(vault: &mut Vault, provider: &dyn Provider, id: Uuid, saved: &Snapshot, next: Snapshot) -> anyhow::Result<()> {
    let key = provider.identity(saved).key;
    anyhow::ensure!(key.is_some() && key == provider.identity(&next).key, t("store.account"));
    anyhow::ensure!(vault.snapshot(id)? == *saved, t("fsutil.changed"));
    let name = vault.profiles().iter().find(|p| p.id == id).ok_or_else(|| anyhow::anyhow!(t("store.missing")))?.name.clone();
    vault.save_with_active(provider, Some(id), &name, next, false)?;
    Ok(())
}

fn digest(bytes: Option<Vec<u8>>) -> Option<[u8; 32]> {
    bytes.map(|b| Sha256::digest(b).into())
}

type Evidence = [[Option<[u8; 32]>; 2]; 2];

fn evidence(gemini: &Path, credentials: &impl Credentials) -> anyhow::Result<Evidence> {
    Ok([
        [digest(credentials.read(UNIFIED.0)?), digest(credentials.read(PRIMARY.0)?)],
        [digest(fsutil::read(&gemini.join(FALLBACK_FILES[0]))?), digest(fsutil::read(&gemini.join(FALLBACK_FILES[1]))?)],
    ])
}

/// Spare profiles that can be tested, only when the live login can be put back from the vault.
fn spares(vault: &Vault, live: Option<&Snapshot>) -> Option<Vec<Uuid>> {
    let live = live?;
    let same = |id| vault.snapshot(id).is_ok_and(|saved| same_refresh_credential(live, &saved));
    let (used, spare): (Vec<Uuid>, Vec<Uuid>) = vault.profiles().iter()
        .filter(|p| p.provider == ProviderId::Agy).map(|p| p.id).partition(|&id| same(id));
    let active = vault.active(ProviderId::Agy);
    (!used.is_empty()).then(|| spare.into_iter().filter(|&id| Some(id) != active && vault.snapshot(id).is_ok()).collect())
}

/// Without a profile id this only checks the preconditions. The vault is never written, so the app can stay open.
pub fn verify(paths: &AppPaths, id: Option<Uuid>) {
    let evidence = || evidence(&paths.gemini_dir, &WindowsCredentials).ok();
    let yes = |ok| if ok { "yes" } else { "no" };
    let provider = Agy { gemini: paths.gemini_dir.clone(), credentials: WindowsCredentials };
    let ready = Vault::load(paths.vault_root.clone()).ok().and_then(|vault| {
        let live = provider.capture_optional().ok()?;
        Some((spares(&vault, live.as_ref())?, vault))
    });
    println!("live login saved: {}", yes(ready.is_some()));
    let Some((spares, vault)) = ready else { return };
    let Some(id) = id else {
        for id in spares { println!("spare profile: {id}"); }
        return;
    };
    let before = evidence();
    let saved = vault.snapshot(id).ok().filter(|_| spares.contains(&id));
    let (Some(before), Some(saved)) = (before, saved) else {
        println!("not run");
        return;
    };
    let result = fetch(&paths.vault_root, &saved);
    let after = evidence();
    let unchanged = |i: usize| yes(after.is_some_and(|after| before[i] == after[i]));
    let kind = match result.state {
        QuotaState::Ok { .. } => "ok",
        QuotaState::Message(_) => "message",
        QuotaState::Warning(_) => "warning",
        QuotaState::Error(_) => "error",
        QuotaState::RateLimited(_) => "rate_limited",
    };
    println!("credential manager unchanged: {}", unchanged(0));
    println!("live token files unchanged: {}", unchanged(1));
    println!("exit ok: {}", yes(result.exit_ok));
    println!("temp removed: {}", yes(result.removed));
    println!("token renewed in temp: {}", yes(result.renewed.is_some()));
    println!("quota state: {kind}");
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{fsutil::TestDir, providers::AgySource, wincred::FakeCredentials};
    use serde_json::json;

    fn fixture(subject: &str, refresh: &str) -> Vec<u8> {
        serde_json::to_vec(&json!({
            "id_token": format!("x.{subject}.x"),
            "token": {"access_token":"fixture", "refresh_token":refresh, "token_type":"Bearer", "expiry":"2020-01-01T00:00:00Z"}
        })).unwrap()
    }

    #[test]
    fn private_home_and_identity_checked_writeback() {
        let dir = TestDir::new();
        let mut vault = Vault::empty(dir.0.clone());
        let provider = Agy { gemini: dir.0.join("live"), credentials: FakeCredentials::default() };
        let before = evidence(&provider.gemini, &provider.credentials).unwrap();
        let a = "eyJzdWIiOiJhIn0";
        let b = "eyJzdWIiOiJiIn0";
        let saved = Snapshot::Agy {
            primary: fixture(a, "old"), unified: None, source: AgySource::Legacy, possibly_stale: false,
        };
        let id = vault.save_with_active(&provider, None, "fixture", saved.clone(), false).unwrap();
        assert!(!super::super::AGY_INACTIVE_QUOTA_VERIFIED);
        let inactive = crate::quota::fetch_for_snapshot(&saved, false, || unreachable!());
        assert!(matches!(inactive.state, QuotaState::Message(s) if s == t("quota.mod.inactive")));
        for case in ["start", "timeout", "mismatch", "success"] {
            let result = check(&dir.0, &saved, "fixture.exe".into(), |cmd| {
                let env: std::collections::HashMap<_, _> = cmd.get_envs().map(|(k,v)| (k.to_str().unwrap(), v)).collect();
                let home = Path::new(env["HOME"].unwrap());
                assert!(home.starts_with(&dir.0));
                assert_eq!(env["HOME"], env["USERPROFILE"]);
                for key in ["APPDATA", "LOCALAPPDATA"] { assert!(Path::new(env[key].unwrap()).starts_with(home)); }
                for key in ["AGY_CLI_FORCE_FILE_TOKEN_STORAGE", "AGY_CLI_DISABLE_AUTO_UPDATE"] {
                    assert_eq!(env[key].unwrap(), "true");
                }
                assert_eq!(env["AGY_CLI_NONINTERACTIVE_HEADLESS"].unwrap(), "1");
                assert!(env["GEMINI_API_KEY"].is_none());
                assert!(cmd.get_args().eq(["usage", "--json"]));
                let file = home.join(".gemini").join(FALLBACK_FILES[1]);
                assert!(fs::read(&file).unwrap() == fixture(a, "old"));
                if case == "start" { return Err(failed().state); }
                if case == "timeout" { return Err(QuotaState::Error(t("quota.agy.timeout").into())); }
                fs::write(file, fixture(if case == "success" { a } else { b }, "new")).unwrap();
                Ok((true, r#"{"data":{"groups":[{"buckets":[{"name":"model","remaining_fraction":0.5}]}]}}"#.into(), String::new()))
            });
            assert!(result.removed);
            assert_eq!(fs::read_dir(dir.0.join(HOMES)).unwrap().count(), 0);
            if let Some(next) = result.renewed {
                assert!(matches!(result.state, QuotaState::Ok { .. }));
                assert_eq!(save(&mut vault, &provider, id, &saved, next).is_ok(), case == "success");
            }
            assert_eq!(vault.snapshot(id).unwrap() != saved, case == "success");
            assert!(vault.active(ProviderId::Agy).is_none());
        }
        assert!(before == evidence(&provider.gemini, &provider.credentials).unwrap());
        let _ = std::panic::catch_unwind(|| check(&dir.0, &saved, "fixture.exe".into(), |_| panic!("fixture")));
        assert_eq!(fs::read_dir(dir.0.join(HOMES)).unwrap().count(), 0);
    }

    #[test]
    fn proof_compares_raw_bytes() {
        let dir = TestDir::new();
        let creds = FakeCredentials::default();
        let before = evidence(&dir.0, &creds).unwrap();
        creds.write(UNIFIED.0, UNIFIED.1, b"fixture").unwrap();
        let middle = evidence(&dir.0, &creds).unwrap();
        assert!(before[0] != middle[0] && before[1] == middle[1]);
        fsutil::atomic_write(&dir.0.join(FALLBACK_FILES[1]), b"fixture").unwrap();
        let after = evidence(&dir.0, &creds).unwrap();
        assert!(middle[0] == after[0] && middle[1] != after[1]);
    }

    #[test]
    fn proof_needs_a_saved_live_login_and_another_profile() {
        let dir = TestDir::new();
        let mut vault = Vault::empty(dir.0.clone());
        let provider = Agy { gemini: dir.0.join("live"), credentials: FakeCredentials::default() };
        let snap = |sub: &str, refresh: &str| Snapshot::Agy {
            primary: fixture(sub, refresh), unified: None, source: AgySource::Legacy, possibly_stale: false,
        };
        let live = snap("eyJzdWIiOiJhIn0", "a");
        let other = snap("eyJzdWIiOiJiIn0", "b");
        let spare = vault.save_with_active(&provider, None, "b", other, false).unwrap();
        assert!(spares(&vault, None).is_none());
        assert!(spares(&vault, Some(&live)).is_none());
        vault.save_with_active(&provider, None, "a", live.clone(), true).unwrap();
        assert_eq!(spares(&vault, Some(&live)), Some(vec![spare]));
        assert!(spares(&vault, Some(&snap("eyJzdWIiOiJhIn0", "newer"))).is_none());
    }

    #[test]
    fn cleanup_only_old_private_homes() {
        let dir = TestDir::new();
        let root = dir.0.join(HOMES);
        let old = root.join(Uuid::new_v4().to_string());
        let fresh = root.join(Uuid::new_v4().to_string());
        fs::create_dir_all(&old).unwrap();
        fs::create_dir(&fresh).unwrap();
        use std::os::windows::fs::OpenOptionsExt;
        let handle = fs::OpenOptions::new().write(true).custom_flags(0x02000000).open(&old).unwrap();
        handle.set_modified(std::time::SystemTime::now() - Duration::from_secs(3700)).unwrap();
        drop(handle);
        cleanup(&dir.0);
        assert!(!old.exists() && fresh.exists());
    }
}
