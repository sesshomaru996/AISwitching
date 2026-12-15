use super::{Identity, Provider, ProviderId, Snapshot, parse, token};
use crate::fsutil::{self, Transaction};
use anyhow::{Context, Result, bail, ensure};
use serde_json::{Value, json};
use std::path::PathBuf;

pub struct Claude {
    pub config: PathBuf,
    pub home: PathBuf,
}

impl Claude {
    pub(crate) fn global(&self) -> Result<PathBuf> {
        let local = self.config.join(".config.json");
        if local.try_exists()? {
            Ok(local)
        } else if self.config != self.home.join(".claude") {
            Ok(self.config.join(".claude.json"))
        } else {
            Ok(self.home.join(".claude.json"))
        }
    }

    pub(crate) fn oauth_account_key(account: Option<&Value>) -> Option<String> {
        let account = account?;
        let key = token(&account["accountUuid"]).or_else(|| token(&account["emailAddress"]))?;
        let org = token(&account["organizationUuid"]).or_else(|| token(&account["organizationName"])).unwrap_or_default();
        Some(format!("{}:{}", key.to_lowercase(), org.to_lowercase()))
    }
}

impl Provider for Claude {
    fn id(&self) -> ProviderId { ProviderId::Claude }
    fn display_name(&self) -> &'static str { "Claude Code" }

    fn capture_optional(&self) -> Result<Option<Snapshot>> {
        let settings = fsutil::read(&self.config.join("settings.json"))?.map(|b| parse(&b)).transpose()?.unwrap_or_else(|| json!({}));
        let env = settings.get("env").and_then(Value::as_object);
        let selected: serde_json::Map<String, Value> = env.into_iter().flat_map(|e| e.iter()).filter(|(k, _)| endpoint_key(k)).map(|(k,v)| (k.clone(),v.clone())).collect();
        if ["ANTHROPIC_BASE_URL", "ANTHROPIC_AUTH_TOKEN", "ANTHROPIC_API_KEY"].iter().any(|k| selected.get(*k).and_then(Value::as_str).is_some_and(|v| !v.is_empty())) {
            return Ok(Some(Snapshot::Endpoint { provider: ProviderId::Claude, auth: None, config: serde_json::to_string(&selected)? }));
        }
        let Some(credentials) = fsutil::read(&self.config.join(".credentials.json"))? else { return Ok(None) };
        if token(&parse(&credentials)?["claudeAiOauth"]["accessToken"]).is_none() {
            return Ok(None);
        }
        let global = fsutil::read(&self.global()?)?.map(|bytes| parse(&bytes)).transpose()?;
        let account = global.as_ref().and_then(|config| config.get("oauthAccount")).cloned();
        Ok(Some(Snapshot::Claude { credentials, account }))
    }

    fn apply(&self, snapshot: &Snapshot, tx: &mut Transaction<'_>) -> Result<()> {
        let settings_path = self.config.join("settings.json");
        let old_settings = fsutil::read(&settings_path)?;
        let mut settings = old_settings.as_deref().map(parse).transpose()?.unwrap_or_else(|| json!({}));
        let root = settings.as_object_mut().context(crate::i18n::t("providers.claude.settings"))?;
        let env = root.entry("env").or_insert_with(|| json!({})).as_object_mut().context(crate::i18n::t("providers.claude.env"))?;
        env.retain(|k, _| !endpoint_key(k));
        let path = self.global()?;
        let old = fsutil::read(&path)?;
        let account = match snapshot {
            Snapshot::Endpoint { provider: ProviderId::Claude, config, .. } => {
                let selected: Value = serde_json::from_str(config)?;
                for (key, value) in selected.as_object().context(crate::i18n::t("providers.claude.object"))? {
                    ensure!(endpoint_key(key), crate::i18n::t("providers.claude.key"));
                    env.insert(key.clone(), value.clone());
                }
                tx.file(&self.config.join(".credentials.json"), None)?;
                None
            }
            Snapshot::Claude { credentials, account } => {
                ensure!(token(&parse(credentials)?["claudeAiOauth"]["accessToken"]).is_some(), crate::i18n::t("providers.claude.access"));
                tx.file(&self.config.join(".credentials.json"), Some(credentials.clone()))?;
                account.clone()
            }
            _ => bail!(crate::i18n::t("providers.claude.mismatch")),
        };
        let merged = merge(old.as_deref(), account)?;
        tx.file_from(&path, old, Some(merged));
        if old_settings.is_some() || matches!(snapshot, Snapshot::Endpoint { .. }) {
            tx.file_from(&settings_path, old_settings, Some(serde_json::to_vec_pretty(&settings)?));
        }
        Ok(())
    }

    fn identity(&self, snapshot: &Snapshot) -> Identity {
        if let Snapshot::Endpoint { provider: ProviderId::Claude, config, .. } = snapshot {
            let env: Value = serde_json::from_str(config).unwrap_or_default();
            return super::endpoint_identity(config, token(&env["ANTHROPIC_AUTH_TOKEN"]).or_else(|| token(&env["ANTHROPIC_API_KEY"])));
        }
        let Snapshot::Claude { credentials, account } = snapshot else { return Identity::default() };
        let account = account.as_ref().unwrap_or(&Value::Null);
        let email = token(&account["emailAddress"]);
        let organization = token(&account["organizationName"]);
        let label = match (email, organization) {
            (Some(email), Some(org)) => format!("{email} · {org}"),
            (Some(email), None) => email.to_owned(),
            (None, Some(org)) => org.to_owned(),
            _ => crate::i18n::t("providers.claude.unknown").into(),
        };
        let credentials = parse(credentials).unwrap_or_default();
        let plan = token(&credentials["claudeAiOauth"]["subscriptionType"]).map(str::to_owned);
        Identity { label: Some(label), plan, key: Self::oauth_account_key(Some(account)) }
    }
}

fn endpoint_key(key: &str) -> bool {
    matches!(key, "ANTHROPIC_BASE_URL" | "ANTHROPIC_AUTH_TOKEN" | "ANTHROPIC_API_KEY" | "ANTHROPIC_MODEL" | "API_TIMEOUT_MS") || (key.starts_with("ANTHROPIC_DEFAULT_") && key.ends_with("_MODEL"))
}

fn merge(old: Option<&[u8]>, account: Option<Value>) -> Result<Vec<u8>> {
    let mut config = old.map(parse).transpose()?.unwrap_or_else(|| json!({}));
    let keys = config.as_object_mut().context(crate::i18n::t("providers.claude.config"))?;
    if let Some(account) = account {
        keys.insert("oauthAccount".into(), account);
    } else {
        keys.shift_remove("oauthAccount");
    }
    keys.insert("hasCompletedOnboarding".into(), Value::Bool(true));
    Ok(serde_json::to_vec_pretty(&config)?)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fsutil::TestDir;

    #[test]
    fn endpoint_capture_merge_and_oauth_cleanup() {
        let root = TestDir::new(); let config = root.0.join("custom"); std::fs::create_dir(&config).unwrap();
        let claude = Claude { config: config.clone(), home: root.0.clone() };
        std::fs::write(config.join("settings.json"), br#"{"env":{"ANTHROPIC_BASE_URL":"https://example.test","ANTHROPIC_AUTH_TOKEN":"secret-1234","ANTHROPIC_DEFAULT_SONNET_MODEL":"x","KEEP":"yes"},"other":true}"#).unwrap();
        let endpoint = claude.capture().unwrap();
        assert_eq!(super::super::profile_info(&endpoint).base_url.as_deref(), Some("https://example.test"));
        assert!(!claude.identity(&endpoint).label.unwrap().contains("secret"));
        let oauth = Snapshot::Claude { credentials: br#"{"claudeAiOauth":{"accessToken":"fixture"}}"#.to_vec(), account: None };
        let mut tx = Transaction::default(); claude.apply(&oauth, &mut tx).unwrap(); tx.commit().unwrap();
        let settings = parse(&std::fs::read(config.join("settings.json")).unwrap()).unwrap();
        assert_eq!(settings["env"]["KEEP"], "yes"); assert!(settings["env"].get("ANTHROPIC_AUTH_TOKEN").is_none());
        let mut tx = Transaction::default(); claude.apply(&endpoint, &mut tx).unwrap(); tx.commit().unwrap();
        assert!(!config.join(".credentials.json").exists()); assert_eq!(claude.capture().unwrap(), endpoint);
    }

    #[test]
    fn switches_oauth_account_without_replacing_other_config() {
        let root = TestDir::new();
        let config = root.0.join("custom");
        std::fs::create_dir(&config).unwrap();
        let path = config.join(".config.json");
        std::fs::write(&path, br#"{"projects":{"p":1},"oauthAccount":{"old":true},"mcpServers":{"m":2}}"#).unwrap();
        let claude = Claude { config, home: root.0.clone() };
        let snapshot = Snapshot::Claude {
            credentials: br#"{"claudeAiOauth":{"accessToken":"fixture"}}"#.to_vec(),
            account: Some(json!({"emailAddress":"new@example.com"})),
        };
        let mut tx = Transaction::default();
        claude.apply(&snapshot, &mut tx).unwrap();
        tx.commit().unwrap();
        let value = parse(&std::fs::read(path).unwrap()).unwrap();
        assert_eq!(value, json!({
            "projects":{"p":1}, "oauthAccount":{"emailAddress":"new@example.com"},
            "mcpServers":{"m":2}, "hasCompletedOnboarding":true
        }));
        assert_eq!(value.as_object().unwrap().keys().map(String::as_str).collect::<Vec<_>>(),
            ["projects", "oauthAccount", "mcpServers", "hasCompletedOnboarding"]);
    }
}

