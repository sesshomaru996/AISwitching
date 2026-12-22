//! Guarded fallback for Claude Code OAuth profiles, used only by quota checks.
use crate::{
    fsutil::{self, Transaction},
    i18n::t,
    logs::{LogBuffer, LogLevel},
    providers::{Claude, Provider, ProviderId, Snapshot, parse, token},
    store::Vault,
};
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::time::{Duration, Instant};
use uuid::Uuid;

pub const MUTEX_NAME: &str = r"Local\AISwitching_ClaudeRefresh_v1";
const COOLDOWN: Duration = Duration::from_secs(600);
const BACKUP_GROUP: &str = "claude-refresh";
const URL: &str = "https://platform.claude.com/v1/oauth/token";
const CLIENT_ID: &str = "9d1c250a-e61b-44d9-88ed-5944d1962f5e";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Failure {
    SignIn,
    InUse,
    Recovered,
    InvalidGrant,
    Exchange,
    Local,
    Changed,
    Cooldown,
    Busy,
}

impl Failure {
    pub fn key(self) -> &'static str {
        match self {
            Self::SignIn => "quota.claude_refresh.sign_in",
            Self::InUse => "quota.claude_refresh.in_use",
            Self::Recovered => "quota.claude_refresh.recovered",
            Self::InvalidGrant => "quota.claude_refresh.invalid_grant",
            Self::Exchange => "quota.claude_refresh.exchange_failed",
            Self::Local => "quota.claude_refresh.local_failed",
            Self::Changed => "quota.claude_refresh.changed",
            Self::Cooldown => "quota.claude_refresh.cooldown",
            Self::Busy => "quota.claude_refresh.busy",
        }
    }
}

#[derive(Serialize)]
pub struct Request {
    grant_type: &'static str,
    client_id: &'static str,
    refresh_token: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    scope: Option<String>,
}

#[derive(Clone)]
pub struct Fields {
    access: String,
    refresh: String,
    expires_at: i64,
    scopes: Option<Vec<String>>,
}

pub struct Pending {
    saved: Snapshot,
    live: Snapshot,
    request: Request,
}

pub trait Exchange {
    fn refresh(&self, request: &Request) -> Result<Fields, Failure>;
}

pub trait Store {
    fn read_active(&self) -> anyhow::Result<Option<Snapshot>>;
    fn last_backup(&self) -> anyhow::Result<Option<DateTime<Utc>>>;
    fn backup(&mut self, live: &Snapshot) -> anyhow::Result<()>;
    fn save(&mut self, expected: &Snapshot, next: &Snapshot) -> anyhow::Result<()>;
    fn compare_write(&mut self, expected: &Snapshot, next: &Snapshot) -> anyhow::Result<bool>;
    fn log(&mut self, level: LogLevel, key: &'static str);
}

pub fn begin(
    store: &mut impl Store,
    saved: Snapshot,
    now: DateTime<Utc>,
    attempt_at: Instant,
    last_attempt: &mut Option<Instant>,
) -> Result<Option<Pending>, Failure> {
    let Some(live) = store.read_active().map_err(|_| Failure::Local)? else { return Ok(None) };
    if !same_account(&saved, &live) {
        return Ok(None);
    }
    let Some(data) = credentials(&live) else { return Ok(None) };
    let oauth = &data["claudeAiOauth"];
    let Some(refresh) = token(&oauth["refreshToken"]).filter(|s| !s.trim().is_empty()) else { return Ok(None) };
    if !expires_soon(&data, now) {
        return Ok(None);
    }
    if live_is_older(&saved, &live) {
        return if needs_refresh(&saved, now) { Err(Failure::Local) } else { Ok(None) };
    }

    store.log(LogLevel::Info, "quota.claude_refresh.checked");
    if last_attempt.is_some_and(|last| attempt_at.saturating_duration_since(last) < COOLDOWN)
        || store.last_backup().map_err(|_| Failure::Local)?
            .is_some_and(|last| now.signed_duration_since(last).num_seconds() < COOLDOWN.as_secs() as i64)
    {
        return Err(Failure::Cooldown);
    }
    let request = request(oauth, refresh);
    store.backup(&live).map_err(|_| Failure::Local)?;
    store.log(LogLevel::Info, "quota.claude_refresh.backed_up");
    if store.read_active().map_err(|_| Failure::Local)?.as_ref() != Some(&live) {
        return Err(Failure::Changed);
    }
    *last_attempt = Some(attempt_at);
    Ok(Some(Pending { saved, live, request }))
}

fn request(oauth: &Value, refresh: &str) -> Request {
    let scope = oauth["scopes"].as_array()
        .map(|items| items.iter().filter_map(Value::as_str).collect::<Vec<_>>().join(" "))
        .or_else(|| oauth["scopes"].as_str().or_else(|| oauth["scope"].as_str()).map(str::to_owned))
        .filter(|s| !s.trim().is_empty());
    Request { grant_type: "refresh_token", client_id: CLIENT_ID, refresh_token: refresh.into(), scope }
}

pub fn send(exchange: &impl Exchange, pending: &Pending) -> Result<Fields, Failure> {
    exchange.refresh(&pending.request)
}

pub fn finish(store: &mut impl Store, pending: Pending, fields: Fields) -> Result<Snapshot, Failure> {
    let updated = merge(&pending.live, &fields).ok_or(Failure::Local)?;
    store.log(LogLevel::Info, "quota.claude_refresh.received");
    store.save(&pending.saved, &updated).map_err(|_| Failure::Local)?;
    store.log(LogLevel::Info, "quota.claude_refresh.vault_saved");

    let write = (|| -> anyhow::Result<Option<Snapshot>> {
        let Some(current) = store.read_active()? else { return Ok(None) };
        let refresh = refresh_token(&current);
        if !(same_account(&pending.live, &current) || same_account(&updated, &current))
            || ![pending.request.refresh_token.as_str(), fields.refresh.as_str()].contains(&refresh.as_deref().unwrap_or(""))
        {
            return Ok(None);
        }
        let next = merge(&current, &fields).ok_or_else(|| anyhow::anyhow!(t(Failure::Local.key())))?;
        Ok(store.compare_write(&current, &next)?.then_some(next))
    })();

    match write {
        Ok(Some(next)) => {
            let latest = store.read_active().map_err(|_| Failure::Local)?;
            if latest.as_ref() != Some(&next) {
                return reconcile(store, &pending, &updated, latest);
            }
            if next != updated {
                store.save(&updated, &next).map_err(|_| Failure::Local)?;
            }
            store.log(LogLevel::Success, "quota.claude_refresh.verified");
            Ok(next)
        }
        Ok(None) => {
            let latest = store.read_active().map_err(|_| Failure::Local)?;
            reconcile(store, &pending, &updated, latest)
        }
        Err(_) => {
            store.save(&updated, &pending.saved).map_err(|_| Failure::Local)?;
            store.log(LogLevel::Warn, "quota.claude_refresh.rolled_back");
            Err(Failure::Local)
        }
    }
}

fn reconcile(
    store: &mut impl Store,
    pending: &Pending,
    updated: &Snapshot,
    latest: Option<Snapshot>,
) -> Result<Snapshot, Failure> {
    // An external sign-in is never copied into the old account's profile.
    if let Some(latest) = latest.filter(|s| {
        let token = refresh_token(s);
        let still_old = token.as_deref() == Some(&pending.request.refresh_token)
            && token != refresh_token(updated);
        token.is_some() && !still_old && (same_account(&pending.live, s) || same_account(updated, s))
    }) {
        store.save(updated, &latest).map_err(|_| Failure::Local)?;
    }
    Err(Failure::Changed)
}

fn credentials(snapshot: &Snapshot) -> Option<Value> {
    let Snapshot::Claude { credentials, .. } = snapshot else { return None };
    parse(credentials).ok()
}

pub fn needs_refresh(snapshot: &Snapshot, now: DateTime<Utc>) -> bool {
    credentials(snapshot).is_some_and(|data| expires_soon(&data, now))
}

fn live_is_older(saved: &Snapshot, live: &Snapshot) -> bool {
    let expiry = |s| credentials(s).and_then(|data| expiry_millis(&data));
    matches!((expiry(saved), expiry(live)), (Some(saved), Some(live)) if saved > live)
        && same_account(saved, live)
        && refresh_token(saved) != refresh_token(live)
}

fn expires_soon(data: &Value, now: DateTime<Utc>) -> bool {
    expiry_millis(data).is_some_and(|expiry| expiry < now.timestamp_millis() + 120_000)
}

fn expiry_millis(data: &Value) -> Option<i64> {
    let raw = data["claudeAiOauth"]["expiresAt"].as_i64()?;
    Some(if raw > 10_000_000_000 { raw } else { raw.saturating_mul(1000) })
}

fn refresh_token(snapshot: &Snapshot) -> Option<String> {
    token(&credentials(snapshot)?["claudeAiOauth"]["refreshToken"]).map(str::to_owned)
}

pub(crate) fn same_account(a: &Snapshot, b: &Snapshot) -> bool {
    let (Snapshot::Claude { account: a_account, .. }, Snapshot::Claude { account: b_account, .. }) = (a, b) else { return false };
    match (Claude::oauth_account_key(a_account.as_ref()), Claude::oauth_account_key(b_account.as_ref())) {
        (Some(a), Some(b)) => a == b,
        (None, None) => a_account == b_account && refresh_token(a).is_some_and(|r| Some(r) == refresh_token(b)),
        _ => false,
    }
}

fn merge(snapshot: &Snapshot, fields: &Fields) -> Option<Snapshot> {
    let Snapshot::Claude { account, .. } = snapshot else { return None };
    let mut data = credentials(snapshot)?;
    let oauth = data.get_mut("claudeAiOauth")?.as_object_mut()?;
    oauth.insert("accessToken".into(), json!(fields.access));
    oauth.insert("refreshToken".into(), json!(fields.refresh));
    oauth.insert("expiresAt".into(), json!(fields.expires_at));
    if let Some(scopes) = &fields.scopes {
        oauth.insert("scopes".into(), json!(scopes));
    }
    Some(Snapshot::Claude { credentials: serde_json::to_vec_pretty(&data).ok()?, account: account.clone() })
}

pub struct Http;

impl Exchange for Http {
    fn refresh(&self, request: &Request) -> Result<Fields, Failure> {
        let config = super::http_config()
            .https_only(true)
            .proxy(None)
            .max_redirects(0)
            .timeout_global(Some(Duration::from_secs(20)))
            .user_agent("AISwitching")
            .build();
        let agent = ureq::Agent::new_with_config(config);
        let body = serde_json::to_vec(request).map_err(|_| Failure::Exchange)?;
        let mut response = agent.post(URL)
            .header("Content-Type", "application/json")
            .header("Accept", "application/json")
            .send(body.as_slice()).map_err(|_| Failure::Exchange)?;
        let status = response.status().as_u16();
        let body = response.body_mut().with_config().limit(64 * 1024)
            .read_to_string().map_err(|_| Failure::Exchange)?;
        parse_response(status, &body, &request.refresh_token, Utc::now())
    }
}

fn parse_response(status: u16, body: &str, old_refresh: &str, now: DateTime<Utc>) -> Result<Fields, Failure> {
    #[derive(Deserialize)]
    struct TokenResponse {
        access_token: String,
        refresh_token: Option<String>,
        expires_in: i64,
        scope: Option<String>,
    }

    if !(200..300).contains(&status) {
        let value = serde_json::from_str::<Value>(body).unwrap_or_default();
        return Err(if value["error"].as_str() == Some("invalid_grant") {
            Failure::InvalidGrant
        } else {
            Failure::Exchange
        });
    }
    let response: TokenResponse = serde_json::from_str(body).map_err(|_| Failure::Exchange)?;
    let refresh = response.refresh_token.unwrap_or_else(|| old_refresh.into());
    if response.access_token.trim().is_empty() || refresh.trim().is_empty() || response.expires_in <= 0 {
        return Err(Failure::Exchange);
    }
    let expires_at = response.expires_in.checked_mul(1000)
        .and_then(|lifetime| now.timestamp_millis().checked_add(lifetime))
        .ok_or(Failure::Exchange)?;
    Ok(Fields {
        access: response.access_token,
        refresh,
        expires_at,
        scopes: response.scope.map(|scope| scope.split_whitespace().map(str::to_owned).collect()),
    })
}

pub struct LiveStore<'a> {
    pub vault: &'a mut Vault,
    pub claude: &'a Claude,
    pub logs: &'a mut LogBuffer,
    pub id: Uuid,
}

impl Store for LiveStore<'_> {
    fn read_active(&self) -> anyhow::Result<Option<Snapshot>> {
        if self.vault.active(ProviderId::Claude) != Some(self.id) {
            return Ok(None);
        }
        self.claude.capture_optional()
    }

    fn last_backup(&self) -> anyhow::Result<Option<DateTime<Utc>>> {
        let path = self.vault.backup_root().join(self.group());
        let entries = match std::fs::read_dir(path) {
            Ok(entries) => entries,
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => return Ok(None),
            Err(err) => return Err(err.into()),
        };
        let mut latest = None;
        for entry in entries {
            let entry = entry?;
            if !entry.file_type()?.is_dir() { continue; }
            match std::fs::metadata(entry.path().join("backup.dpapi")) {
                Ok(file) => latest = latest.max(Some(DateTime::from(file.modified()?))),
                Err(err) if err.kind() == std::io::ErrorKind::NotFound => {}
                Err(err) => return Err(err.into()),
            }
        }
        Ok(latest)
    }

    fn backup(&mut self, live: &Snapshot) -> anyhow::Result<()> {
        let Snapshot::Claude { credentials, account } = live else { anyhow::bail!(t(Failure::Local.key())) };
        let mut tx = Transaction::default();
        tx.original("file", self.claude.config.join(".credentials.json").to_string_lossy().into_owned(), Some(credentials.clone()));
        tx.original("json-field", format!("{}#oauthAccount", self.claude.global()?.display()), account.as_ref().map(serde_json::to_vec).transpose()?);
        self.vault.backup_transaction(&self.group(), &tx)
    }

    fn save(&mut self, expected: &Snapshot, next: &Snapshot) -> anyhow::Result<()> {
        self.vault.replace_claude_snapshot(self.id, expected, next)
    }

    fn compare_write(&mut self, expected: &Snapshot, next: &Snapshot) -> anyhow::Result<bool> {
        let (Snapshot::Claude { credentials: before, .. }, Snapshot::Claude { credentials: after, .. }) = (expected, next)
            else { anyhow::bail!(t(Failure::Local.key())) };
        if self.read_active()?.as_ref() != Some(expected) {
            return Ok(false);
        }
        let path = self.claude.config.join(".credentials.json");
        // shortcut: Claude does not share our mutex; compare again just before atomic replacement.
        fsutil::compare_write(&path, before, after)
    }

    fn log(&mut self, level: LogLevel, key: &'static str) {
        self.logs.push(level, t(key));
    }
}

mod inactive;
pub use inactive::{inactive_candidate, rejected};

#[cfg(test)]
mod tests;
