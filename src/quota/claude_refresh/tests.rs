use super::*;
use std::cell::Cell;

const OLD: &str = "fixture-secret-old";
const NEW: &str = "fixture-secret-new";
const ACCESS: &str = "fixture-secret-access";
const EXTERNAL: &str = "fixture-secret-external";

fn snapshot(account: &str, refresh: &str, expiry: i64) -> Snapshot {
    Snapshot::Claude {
        credentials: serde_json::to_vec(&json!({
            "keep": true,
            "claudeAiOauth": {
                "accessToken": "fixture-access-before",
                "refreshToken": refresh,
                "expiresAt": expiry,
                "scopes": ["user:profile", "user:inference"],
                "subscriptionType": "pro"
            }
        })).unwrap(),
        account: Some(json!({"accountUuid": account})),
    }
}

struct FakeStore {
    active: bool,
    live: Snapshot,
    vault: Snapshot,
    backups: Vec<Snapshot>,
    last_backup: Option<DateTime<Utc>>,
    writes: Vec<&'static str>,
    logs: Vec<&'static str>,
    race: Option<Snapshot>,
    fail_write: bool,
}

impl FakeStore {
    fn new() -> Self {
        let expired = snapshot("account-a", OLD, 1_699_999_000_000);
        Self {
            active: true,
            live: expired.clone(),
            vault: expired,
            backups: Vec::new(),
            last_backup: None,
            writes: Vec::new(),
            logs: Vec::new(),
            race: None,
            fail_write: false,
        }
    }
}

impl Store for FakeStore {
    fn read_active(&self) -> anyhow::Result<Option<Snapshot>> {
        Ok(self.active.then(|| self.live.clone()))
    }

    fn last_backup(&self) -> anyhow::Result<Option<DateTime<Utc>>> {
        Ok(self.last_backup)
    }

    fn backup(&mut self, live: &Snapshot) -> anyhow::Result<()> {
        self.backups.push(live.clone());
        Ok(())
    }

    fn save(&mut self, expected: &Snapshot, next: &Snapshot) -> anyhow::Result<()> {
        assert_eq!(&self.vault, expected);
        self.writes.push("vault");
        self.vault = next.clone();
        Ok(())
    }

    fn compare_write(&mut self, expected: &Snapshot, next: &Snapshot) -> anyhow::Result<bool> {
        assert_eq!(refresh_token(&self.vault).as_deref(), Some(NEW));
        anyhow::ensure!(!self.fail_write, "simulated live write failure");
        if let Some(race) = self.race.take() {
            self.live = race;
        }
        if &self.live != expected {
            return Ok(false);
        }
        self.writes.push("live");
        self.live = next.clone();
        Ok(true)
    }

    fn log(&mut self, _: LogLevel, key: &'static str) {
        self.logs.push(t(key));
    }
}

struct FakeHttp {
    calls: Cell<u32>,
    reply: Result<Fields, Failure>,
}

impl Exchange for FakeHttp {
    fn refresh(&self, request: &Request) -> Result<Fields, Failure> {
        self.calls.set(self.calls.get() + 1);
        assert_eq!(request.refresh_token, OLD);
        assert_eq!(request.scope.as_deref(), Some("user:profile user:inference"));
        self.reply.clone()
    }
}

fn now() -> DateTime<Utc> {
    DateTime::from_timestamp(1_700_000_000, 0).unwrap()
}

fn success() -> FakeHttp {
    FakeHttp {
        calls: Cell::new(0),
        reply: parse_response(200, &json!({
            "access_token": ACCESS, "refresh_token": NEW, "expires_in": 3600, "scope": "user:profile"
        }).to_string(), OLD, now()),
    }
}

fn start(store: &mut FakeStore) -> Pending {
    begin(store, store.vault.clone(), now(), Instant::now(), &mut None)
        .unwrap().unwrap()
}

#[test]
fn rotates_vault_before_live_and_preserves_fields() {
    let mut store = FakeStore::new();
    let original = store.live.clone();
    let pending = start(&mut store);
    assert_eq!(store.backups, [original]);
    let http = success();
    let fields = send(&http, &pending).unwrap();
    assert_eq!(http.calls.get(), 1);
    let final_snapshot = finish(&mut store, pending, fields).unwrap();
    assert_eq!(store.writes, ["vault", "live"]);
    assert_eq!(store.vault, store.live);
    assert_eq!(store.live, final_snapshot);
    let data = credentials(&store.live).unwrap();
    assert_eq!(data, json!({
        "keep": true,
        "claudeAiOauth": {
            "accessToken": ACCESS, "refreshToken": NEW, "expiresAt": 1_700_003_600_000i64,
            "scopes": ["user:profile"], "subscriptionType": "pro"
        }
    }));
}

#[test]
fn cas_conflict_keeps_tool_token_and_syncs_vault() {
    let mut store = FakeStore::new();
    let pending = start(&mut store);
    let external = snapshot("account-a", EXTERNAL, 1_700_003_000_000);
    store.race = Some(external.clone());
    let fields = send(&success(), &pending).unwrap();
    assert_eq!(finish(&mut store, pending, fields), Err(Failure::Changed));
    assert_eq!(store.writes, ["vault", "vault"]);
    assert_eq!(store.live, external);
    assert_eq!(store.vault, external);
}

#[test]
fn cas_conflict_on_unrelated_edit_keeps_rotated_snapshot() {
    let mut store = FakeStore::new();
    let pending = start(&mut store);
    let mut edited = store.live.clone();
    let mut data = credentials(&edited).unwrap();
    data["keep"] = json!("edited by Claude");
    let Snapshot::Claude { credentials, .. } = &mut edited else { unreachable!() };
    *credentials = serde_json::to_vec(&data).unwrap();
    store.race = Some(edited.clone());
    let fields = send(&success(), &pending).unwrap();
    assert_eq!(finish(&mut store, pending, fields), Err(Failure::Changed));
    assert_eq!(store.live, edited);
    assert_eq!(refresh_token(&store.vault).as_deref(), Some(NEW));
    assert!(live_is_older(&store.vault, &store.live));
    assert_eq!(store.writes, ["vault"]);
}

#[test]
fn live_write_error_rolls_back_vault() {
    let mut store = FakeStore::new();
    let old = store.vault.clone();
    let pending = start(&mut store);
    store.fail_write = true;
    let fields = send(&success(), &pending).unwrap();
    assert_eq!(finish(&mut store, pending, fields), Err(Failure::Local));
    assert_eq!(store.writes, ["vault", "vault"]);
    assert_eq!(store.live, old);
    assert_eq!(store.vault, old);
}

#[test]
fn invalid_grant_does_not_write_login() {
    let body = json!({"error":"invalid_grant","error_description":OLD});
    failed_exchange(parse_response(400, &body.to_string(), OLD, now()), Failure::InvalidGrant);
}

#[test]
fn network_error_does_not_write_login() {
    failed_exchange(Err(Failure::Exchange), Failure::Exchange);
}

fn failed_exchange(reply: Result<Fields, Failure>, failure: Failure) {
    let mut store = FakeStore::new();
    let old = store.live.clone();
    let pending = start(&mut store);
    let http = FakeHttp { calls: Cell::new(0), reply };
    assert!(matches!(send(&http, &pending), Err(err) if err == failure));
    assert_eq!(http.calls.get(), 1);
    assert!(store.writes.is_empty());
    assert_eq!(store.live, old);
    assert_eq!(store.vault, old);
}

#[test]
fn skips_inactive_mismatched_and_fresh_logins() {
    let mut store = FakeStore::new();
    let saved = store.vault.clone();
    store.active = false;
    let mut last = None;
    let time = Instant::now();
    assert!(begin(&mut store, saved.clone(), now(), time, &mut last).unwrap().is_none());
    store.active = true;
    store.live = snapshot("account-b", OLD, 1_699_999_000_000);
    assert!(begin(&mut store, saved.clone(), now(), time, &mut last).unwrap().is_none());
    store.live = snapshot("account-a", OLD, 1_700_000_120_000);
    assert!(begin(&mut store, saved.clone(), now(), time, &mut last).unwrap().is_none());
    assert!(store.backups.is_empty());
    assert_eq!(last, None);
    store.live = snapshot("account-a", OLD, 1_700_000_119_999);
    assert!(begin(&mut store, saved, now(), time, &mut last).unwrap().is_some());
}

#[test]
fn cooldown_limits_attempts_for_ten_minutes() {
    let mut store = FakeStore::new();
    let saved = store.vault.clone();
    let time = Instant::now();
    let mut last = None;
    assert!(begin(&mut store, saved.clone(), now(), time, &mut last).unwrap().is_some());
    assert!(matches!(
        begin(&mut store, saved.clone(), now(), time + Duration::from_secs(599), &mut last),
        Err(Failure::Cooldown)
    ));
    assert_eq!(store.backups.len(), 1);
    assert!(begin(&mut store, saved.clone(), now(), time + Duration::from_secs(600), &mut last).unwrap().is_some());
    store.last_backup = Some(now());
    let after_restart = now() + chrono::Duration::seconds(599);
    assert!(matches!(begin(&mut store, saved, after_restart, time, &mut None), Err(Failure::Cooldown)));
}

#[test]
fn refresh_logs_omit_tokens_and_http_bodies() {
    let mut store = FakeStore::new();
    let pending = start(&mut store);
    let fields = send(&success(), &pending).unwrap();
    finish(&mut store, pending, fields).unwrap();
    for failure in [Failure::InvalidGrant, Failure::Exchange, Failure::Changed, Failure::Local, Failure::Cooldown, Failure::Busy] {
        store.log(LogLevel::Warn, failure.key());
    }
    assert!(!store.logs.is_empty());
    for message in store.logs {
        assert!(!message.contains("fixture-"));
        assert!(!message.contains("error_description"));
    }
}

#[test]
fn live_adapter_backs_up_and_verifies_fixture_files() {
    use crate::{dpapi, fsutil::TestDir};
    use std::fs;

    let root = TestDir::new();
    let claude = Claude { config: root.0.clone(), home: root.0.clone() };
    let path = root.0.join(".credentials.json");
    let saved = snapshot("account-a", OLD, 1_699_999_000_000);
    let Snapshot::Claude { credentials, account } = &saved else { unreachable!() };
    fs::write(&path, credentials).unwrap();
    fs::write(claude.global().unwrap(), json!({"oauthAccount":account,"keep":true}).to_string()).unwrap();
    let mut vault = Vault::empty(root.0.join("vault"));
    let id = vault.save(&claude, None, "fixture", saved.clone()).unwrap();
    let mut logs = LogBuffer::default();
    let mut store = LiveStore { vault: &mut vault, claude: &claude, logs: &mut logs, id };
    let pending = begin(&mut store, saved.clone(), now(), Instant::now(), &mut None).unwrap().unwrap();
    assert!(store.last_backup().unwrap().is_some());
    let backup = fs::read_dir(store.vault.backup_root().join(store.group())).unwrap()
        .next().unwrap().unwrap().path().join("backup.dpapi");
    let originals: Value = serde_json::from_slice(&dpapi::open(&fs::read(backup).unwrap()).unwrap()).unwrap();
    assert_eq!(originals[0]["bytes"], json!(credentials));
    assert_eq!(originals[1]["bytes"], json!(serde_json::to_vec(account.as_ref().unwrap()).unwrap()));
    let fields = send(&success(), &pending).unwrap();
    let updated = finish(&mut store, pending, fields).unwrap();
    assert_eq!(store.vault.snapshot(id).unwrap(), updated);
    assert_eq!(store.vault.profiles()[0].info.expires_at, crate::providers::profile_info(&updated).expires_at);
    assert_eq!(claude.capture().unwrap(), updated);
    assert!(!store.compare_write(&saved, &updated).unwrap());
    assert!(fs::read_to_string(claude.global().unwrap()).unwrap().contains("\"keep\":true"));
}

#[test]
fn inactive_refuses_shared_credentials_and_unreadable_instances() {
    use crate::fsutil::TestDir;
    use std::fs;
    for case in ["live token", "live account", "instance token", "instance account", "malformed", "unreadable", "saved"] {
        let dir = TestDir::new();
        let claude = Claude { config: dir.0.join("live"), home: dir.0.clone() };
        let mut vault = Vault::empty(dir.0.join("vault"));
        let saved = snapshot("a", OLD, 1);
        let id = vault.save_with_active(&claude, None, "a", saved.clone(), false).unwrap();
        let other = if case.ends_with("account") { snapshot("a", NEW, 1) } else { snapshot("b", OLD, 1) };
        if case == "saved" {
            vault.save_with_active(&claude, None, "b", other, false).unwrap();
        } else {
            let home = if case.starts_with("live") { claude.config.clone() } else { vault.root().join("instances/test") };
            fs::create_dir_all(&home).unwrap();
            let file = home.join(".credentials.json");
            let Snapshot::Claude { credentials, account } = other else { unreachable!() };
            match case {
                "malformed" => fs::write(file, b"{").unwrap(),
                "unreadable" => fs::create_dir(file).unwrap(),
                _ => {
                    fs::write(file, credentials).unwrap();
                    fs::write(home.join(".claude.json"), json!({"oauthAccount":account}).to_string()).unwrap();
                }
            }
        }
        let mut logs = LogBuffer::default();
        let store = LiveStore { vault: &mut vault, claude: &claude, logs: &mut logs, id };
        let http = success();
        let result = store.begin_inactive(&saved, Utc::now()).and_then(|r| http.refresh(&r));
        assert!(matches!(result, Err(Failure::InUse)), "{case}");
        assert_eq!(http.calls.get(), 0);
        assert!(store.last_backup().unwrap().is_none());
    }
}

#[test]
fn inactive_cooldown_per_profile_and_invalid_grant_survive_restart() {
    use crate::fsutil::TestDir;
    let dir = TestDir::new();
    let claude = Claude { config: dir.0.join("live"), home: dir.0.clone() };
    let root = dir.0.join("vault");
    let mut vault = Vault::empty(root.clone());
    let saved = snapshot("a", OLD, 1);
    let other = snapshot("b", EXTERNAL, 1);
    let id = vault.save_with_active(&claude, None, "a", saved.clone(), false).unwrap();
    let sibling = vault.save_with_active(&claude, None, "b", other.clone(), false).unwrap();
    let mut logs = LogBuffer::default();
    for failure in [Failure::Exchange, Failure::InvalidGrant] {
        let mut store = LiveStore { vault: &mut vault, claude: &claude, logs: &mut logs, id };
        let later = Utc::now() + chrono::Duration::minutes(11);
        let request = store.begin_inactive(&saved, later).unwrap();
        let http = FakeHttp { calls: Cell::new(0), reply: Err(failure) };
        let result = store.finish_inactive(&saved, http.refresh(&request));
        let invalid = failure == Failure::InvalidGrant;
        assert_eq!(result.err(), Some(if invalid { Failure::SignIn } else { failure }));
        vault = Vault::load(root.clone()).unwrap();
        let mut store = LiveStore { vault: &mut vault, claude: &claude, logs: &mut logs, id };
        let retry = store.begin_inactive(&saved, if invalid { later } else { Utc::now() }).and_then(|r| http.refresh(&r));
        assert_eq!(retry.err(), Some(if invalid { Failure::SignIn } else { Failure::Cooldown }));
        assert_eq!(http.calls.get(), 1);
        if invalid {
            let changed = snapshot("a", NEW, 2);
            store.save(&saved, &changed).unwrap();
            assert!(store.begin_inactive(&changed, later).is_ok());
        } else {
            store.id = sibling;
            assert!(store.last_backup().unwrap().is_none());
            assert!(store.begin_inactive(&other, Utc::now()).is_ok());
        }
    }
}

#[test]
fn inactive_cas_failure_seals_rotated_credentials() {
    use crate::{dpapi, fsutil::TestDir};
    use std::fs;
    let dir = TestDir::new();
    let claude = Claude { config: dir.0.join("live"), home: dir.0.clone() };
    let mut vault = Vault::empty(dir.0.join("vault"));
    let saved = snapshot("a", OLD, 1);
    let id = vault.save_with_active(&claude, None, "a", saved.clone(), false).unwrap();
    let mut logs = LogBuffer::default();
    let mut store = LiveStore { vault: &mut vault, claude: &claude, logs: &mut logs, id };
    let request = store.begin_inactive(&saved, Utc::now()).unwrap();
    let response = success().refresh(&request);
    let competing = snapshot("a", EXTERNAL, 2);
    store.save(&saved, &competing).unwrap();
    assert_eq!(store.finish_inactive(&saved, response).err(), Some(Failure::Recovered));
    assert!(store.vault.snapshot(id).unwrap() == competing);
    let mut backups = fs::read_dir(store.vault.backup_root().join(store.group())).unwrap();
    assert!(backups.any(|entry| {
        let sealed = fs::read(entry.unwrap().path().join("backup.dpapi")).unwrap();
        let originals: Value = serde_json::from_slice(&dpapi::open(&sealed).unwrap()).unwrap();
        let raw: Vec<u8> = serde_json::from_value(originals[0]["bytes"].clone()).unwrap();
        let backup = serde_json::from_slice(&raw).unwrap();
        refresh_token(&backup).as_deref() == Some(NEW)
    }));
    assert!(!claude.config.exists());
}

#[test]
fn inactive_worker_obeys_modes_and_saves_before_fetching() {
    use crate::{AppCore, AppPaths, fsutil::TestDir, quota::{QuotaReport, QuotaState}, quota_worker::fetch_claude, settings::ClaudeRefreshMode::*};
    let dir = TestDir::new();
    let paths = AppPaths {
        vault_root: dir.0.join("vault"), user_home: dir.0.clone(),
        claude_config: dir.0.join("live"), gemini_dir: dir.0.join("gemini"), codex_home: dir.0.join("codex"),
    };
    let mut core = AppCore::new(paths, Ok(Default::default()));
    let saved = snapshot("a", OLD, Utc::now().timestamp_millis() + 90_000);
    let id = core.vault.save_with_active(&core.claude, None, "a", saved.clone(), false).unwrap();
    let core = std::sync::Mutex::new(core);
    let http = success();
    for mode in [Off, OfficialOnly, OfficialThenApp] {
        core.lock().unwrap().settings.claude_refresh_mode = mode;
        let expected = if mode == OfficialThenApp { NEW } else { OLD };
        let report = fetch_claude(&core, id, &saved, &http, |snap| {
            let guard = core.lock().unwrap();
            assert!(guard.vault.snapshot(id).unwrap() == *snap);
            assert!(refresh_token(snap).as_deref() == Some(expected));
            assert!(!guard.claude.config.exists());
            QuotaReport::now(QuotaState::Message("checked".into()))
        });
        assert!(matches!(report.state, QuotaState::Message(_)));
        assert_eq!(http.calls.get(), u32::from(mode == OfficialThenApp));
    }
}
