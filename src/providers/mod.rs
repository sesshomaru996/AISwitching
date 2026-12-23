pub(crate) mod agy;
mod claude;
mod codex;

pub use agy::{Agy, AgySource};
pub use claude::Claude;
pub use codex::Codex;

use crate::fsutil::Transaction;
use anyhow::{Context, Result, ensure};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use sha2::{Digest, Sha256};
use std::{env, path::PathBuf};

#[derive(Clone, Copy, Debug, Deserialize, Serialize, PartialEq, Eq, PartialOrd, Ord, Hash)]
#[serde(rename_all = "lowercase")]
pub enum ProviderId { Codex, Claude, Agy }

pub const ALL_PROVIDERS: [ProviderId; 3] = [ProviderId::Codex, ProviderId::Claude, ProviderId::Agy];

impl ProviderId {
    pub fn slug(self) -> &'static str {
        match self { Self::Codex => "codex", Self::Claude => "claude", Self::Agy => "agy" }
    }

    pub fn display_name(self) -> &'static str {
        match self { Self::Codex => "Codex", Self::Claude => "Claude Code", Self::Agy => "Antigravity" }
    }
}

#[derive(Clone, Serialize, Deserialize, PartialEq, Debug)]
pub enum Snapshot {
    Codex(Vec<u8>),
    Endpoint { provider: ProviderId, auth: Option<Vec<u8>>, config: String },
    Claude { credentials: Vec<u8>, account: Option<Value> },
    Agy {
        primary: Vec<u8>,
        unified: Option<Vec<u8>>,
        #[serde(default)]
        source: AgySource,
        #[serde(default)]
        possibly_stale: bool,
    },
}

#[derive(Default)]
pub struct Identity {
    pub label: Option<String>,
    pub plan: Option<String>,
    /// Internal comparison only; never stored as public profile metadata.
    pub key: Option<String>,
}

pub struct Status {
    pub installed: bool,
    pub logged_in: bool,
    pub label: Option<String>,
    pub warning: Option<String>,
}

pub trait Provider {
    fn id(&self) -> ProviderId;
    fn display_name(&self) -> &'static str;
    fn capture_optional(&self) -> Result<Option<Snapshot>>;
    fn apply<'a>(&'a self, snapshot: &Snapshot, tx: &mut Transaction<'a>) -> Result<()>;
    fn identity(&self, snapshot: &Snapshot) -> Identity;

    fn capture(&self) -> Result<Snapshot> {
        self.capture_optional()?.context(crate::i18n::t("providers.mod.missing"))
    }

    fn detect(&self) -> (Status, Option<Snapshot>) {
        let installed = executable(self.id().slug()).is_some();
        match self.capture_optional() {
            Ok(snapshot) => (Status {
                installed, logged_in: snapshot.is_some(),
                label: snapshot.as_ref().and_then(|value| self.identity(value).label),
                warning: None,
            }, snapshot),
            Err(error) => (Status {
                installed, logged_in: false, label: None, warning: Some(format!("{error:#}")),
            }, None),
        }
    }
}

pub fn executable(name: &str) -> Option<PathBuf> {
    env::var_os("PATH").into_iter().flat_map(|p| env::split_paths(&p).collect::<Vec<_>>())
        .filter(|dir| dir.is_absolute())
        .flat_map(|dir| ["exe", "cmd", "bat"].map(|ext| dir.join(format!("{name}.{ext}"))))
        .find(|path| path.is_file())
}

pub(crate) fn parse(bytes: &[u8]) -> Result<Value> {
    serde_json::from_slice(bytes).map_err(|_| anyhow::anyhow!(crate::i18n::t("providers.mod.json")))
}

pub(crate) fn token(value: &Value) -> Option<&str> {
    value.as_str().filter(|s| !s.is_empty())
}

pub(crate) fn fingerprint(prefix: &str, secret: &str) -> String {
    format!("{prefix}:{:x}", Sha256::digest(secret.as_bytes()))
}

pub(crate) fn jwt(token: &str) -> Option<Value> {
    let payload = token.split('.').nth(1)?;
    parse(&decode_base64(payload, true).ok()?).ok()
}

pub(crate) fn decode_base64(input: &str, url: bool) -> Result<Vec<u8>> {
    let data = input.trim_end_matches('=');
    let padding = input.len() - data.len();
    ensure!(padding <= 2 && (padding == 0 || input.len().is_multiple_of(4)) && data.len() % 4 != 1,
        crate::i18n::t("providers.mod.base64"));
    let mut output = Vec::with_capacity(data.len() / 4 * 3 + 2);
    let mut carry = 0u16;
    let mut bits = 0;
    for byte in data.bytes() {
        let value = match byte {
            b'A'..=b'Z' => byte - b'A',
            b'a'..=b'z' => byte - b'a' + 26,
            b'0'..=b'9' => byte - b'0' + 52,
            b'-' if url => 62,
            b'_' if url => 63,
            b'+' if !url => 62,
            b'/' if !url => 63,
            _ => anyhow::bail!(crate::i18n::t("providers.mod.base64")),
        };
        carry = (carry << 6) | u16::from(value);
        bits += 6;
        if bits >= 8 {
            bits -= 8;
            output.push((carry >> bits) as u8);
            carry &= (1 << bits) - 1;
        }
    }
    ensure!(carry == 0, crate::i18n::t("providers.mod.base64"));
    Ok(output)
}

#[derive(Clone, Default, Serialize, Deserialize)]
pub struct ProfileInfo {
    #[serde(default)] pub origin: Option<String>,
    pub email: Option<String>,
    pub display_name: Option<String>,
    pub organization: Option<String>,
    pub account_id: Option<String>,
    pub auth_kind: String,
    pub expires_at: Option<String>,
    #[serde(default)] pub base_url: Option<String>,
    #[serde(default)] pub model: Option<String>,
}

pub(crate) fn codex_endpoint_base(doc: &toml_edit::DocumentMut) -> Option<&str> {
    let id = doc.get("model_provider").map_or(Some("openai"), |v| v.as_str())?;
    if id == "openai" {
        doc.get("openai_base_url").map_or(Some("https://api.openai.com/v1"), |v| v.as_str())
    } else {
        doc.get("model_providers")?.get(id)?.get("base_url")?.as_str()
    }
}

pub fn profile_info(snapshot: &Snapshot) -> ProfileInfo {
    let string = |value: &Value| token(value).map(str::to_owned);
    match snapshot {
        Snapshot::Endpoint { provider, config, .. } => {
            let (url, model) = match provider {
                ProviderId::Claude => { let v: Value = serde_json::from_str(config).unwrap_or_default(); (string(&v["ANTHROPIC_BASE_URL"]), string(&v["ANTHROPIC_MODEL"])) }
                ProviderId::Codex => { let doc = config.parse::<toml_edit::DocumentMut>().unwrap_or_default();
                    (codex_endpoint_base(&doc).map(str::to_owned), doc.get("model").and_then(|v| v.as_str()).map(str::to_owned)) }
                _ => (None, None),
            };
            ProfileInfo { auth_kind: "endpoint".into(), base_url: url.filter(|s| !s.contains('@') && !s.contains('?') && !s.contains('#')), model, ..Default::default() }
        },
        Snapshot::Codex(bytes) => {
            let auth = parse(bytes).unwrap_or_default();
            let claims = token(&auth["tokens"]["id_token"]).and_then(jwt).unwrap_or_default();
            let extra = &claims["https://api.openai.com/auth"];
            ProfileInfo {
                email: string(&claims["email"]).or_else(|| string(&claims["https://api.openai.com/profile"]["email"])),
                display_name: string(&claims["name"]),
                account_id: string(&auth["tokens"]["account_id"]).or_else(|| string(&extra["chatgpt_account_id"])),
                auth_kind: if token(&auth["OPENAI_API_KEY"]).is_some() && auth["auth_mode"] != "chatgpt" { "apikey" } else { "oauth" }.into(),
                expires_at: claims["exp"].as_i64().map(|v| v.to_string()),
                ..Default::default()
            }
        }
        Snapshot::Claude { credentials, account } => {
            let creds = parse(credentials).unwrap_or_default();
            let account = account.as_ref().unwrap_or(&Value::Null);
            ProfileInfo {
                email: string(&account["emailAddress"]), display_name: string(&account["displayName"]),
                organization: string(&account["organizationName"]), account_id: string(&account["accountUuid"]),
                auth_kind: "oauth".into(),
                expires_at: creds["claudeAiOauth"]["expiresAt"].as_i64().map(|v| v.to_string()), ..Default::default()
            }
        }
        Snapshot::Agy { primary, .. } => {
            let auth = parse(primary).unwrap_or_default();
            let claims = agy::claims(&auth);
            ProfileInfo {
                email: agy::resolve_email(&auth, token(&auth["email"]), None), display_name: string(&claims["name"]),
                account_id: string(&claims["sub"]), auth_kind: "oauth".into(),
                expires_at: string(&auth["token"]["expiry"]), ..Default::default()
            }
        }
    }
}

pub(crate) fn endpoint_identity(config: &str, key: Option<&str>) -> Identity {
    let tail = key.map(|s| if s.chars().count() > 4 { s.chars().rev().take(4).collect::<String>().chars().rev().collect::<String>() } else { String::new() }).unwrap_or_default();
    Identity { label: Some(tr!("providers.key", tail = tail)), plan: None,
        key: Some(fingerprint("endpoint", &format!("{config}\0{}", key.unwrap_or_default()))) }
}

struct NoopCredentials;
impl crate::wincred::Credentials for NoopCredentials {
    fn read(&self, _target: &str) -> Result<Option<Vec<u8>>> { Ok(None) }
    fn write(&self, _target: &str, _user: &str, _bytes: &[u8]) -> Result<()> { Ok(()) }
    fn delete(&self, _target: &str) -> Result<()> { Ok(()) }
}

pub fn snapshot_matches_provider(provider: ProviderId, snapshot: &Snapshot) -> bool {
    match (provider, snapshot) {
        (ProviderId::Codex, Snapshot::Codex(_))
        | (ProviderId::Claude, Snapshot::Claude { .. })
        | (ProviderId::Agy, Snapshot::Agy { .. }) => true,
        (p, Snapshot::Endpoint { provider: sp, .. }) => p == *sp,
        _ => false,
    }
}

pub fn snapshot_identity(provider: ProviderId, snapshot: &Snapshot) -> Identity {
    match provider {
        ProviderId::Codex => Codex(PathBuf::new()).identity(snapshot),
        ProviderId::Claude => Claude { config: PathBuf::new(), home: PathBuf::new() }.identity(snapshot),
        ProviderId::Agy => Agy { gemini: PathBuf::new(), credentials: NoopCredentials }.identity(snapshot),
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn extracts_profile_info_without_tokens() {
        let snapshot = super::Snapshot::Claude {
            credentials: br#"{"claudeAiOauth":{"accessToken":"secret","expiresAt":123}}"#.to_vec(),
            account: Some(serde_json::json!({"emailAddress":"dev@example.com","displayName":"Dev","organizationName":"Org","accountUuid":"id"})),
        };
        let info = super::profile_info(&snapshot);
        assert_eq!(info.email.as_deref(), Some("dev@example.com"));
        assert_eq!(info.display_name.as_deref(), Some("Dev"));
        assert_eq!(info.organization.as_deref(), Some("Org"));
        assert_eq!(info.expires_at.as_deref(), Some("123"));
        assert!(!serde_json::to_string(&info).unwrap().contains("secret"));
    }

    #[test]
    fn decodes_jwt_email() {
        let token = "e30.eyJlbWFpbCI6InRlc3RAZXhhbXBsZS5jb20ifQ.signature";
        assert_eq!(super::jwt(token).unwrap()["email"], "test@example.com");
        assert!(super::jwt("bad.token").is_none());
    }
}

