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
    fn global(&self) -> Result<PathBuf> {
        let local = self.config.join(".config.json");
        if local.try_exists()? {
            Ok(local)
        } else if self.config != self.home.join(".claude") {
            Ok(self.config.join(".claude.json"))
        } else {
            Ok(self.home.join(".claude.json"))
        }
    }
}

impl Provider for Claude {
    fn id(&self) -> ProviderId { ProviderId::Claude }
    fn display_name(&self) -> &'static str { "Claude Code" }

    fn capture_optional(&self) -> Result<Option<Snapshot>> {
        let Some(credentials) = fsutil::read(&self.config.join(".credentials.json"))? else { return Ok(None) };
        if token(&parse(&credentials)?["claudeAiOauth"]["accessToken"]).is_none() {
            return Ok(None);
        }
        let global = fsutil::read(&self.global()?)?.map(|bytes| parse(&bytes)).transpose()?;
        let account = global.as_ref().and_then(|config| config.get("oauthAccount")).cloned();
        Ok(Some(Snapshot::Claude { credentials, account }))
    }

    fn apply(&self, snapshot: &Snapshot, tx: &mut Transaction<'_>) -> Result<()> {
        let Snapshot::Claude { credentials, account } = snapshot else { bail!("Snapshot không phải của Claude") };
        ensure!(token(&parse(credentials)?["claudeAiOauth"]["accessToken"]).is_some(), "Thiếu access token Claude");
        let path = self.global()?;
        let old = fsutil::read(&path)?;
        let merged = merge(old.as_deref(), account.clone())?;
        tx.file(&self.config.join(".credentials.json"), Some(credentials.clone()))?;
        tx.file_from(&path, old, Some(merged));
        Ok(())
    }

    fn identity(&self, snapshot: &Snapshot) -> Identity {
        let Snapshot::Claude { credentials, account } = snapshot else { return Identity::default() };
        let account = account.as_ref().unwrap_or(&Value::Null);
        let email = token(&account["emailAddress"]);
        let organization = token(&account["organizationName"]);
        let label = match (email, organization) {
            (Some(email), Some(org)) => format!("{email} · {org}"),
            (Some(email), None) => email.to_owned(),
            (None, Some(org)) => org.to_owned(),
            _ => "Claude (chưa rõ email)".into(),
        };
        let credentials = parse(credentials).unwrap_or_default();
        let plan = token(&credentials["claudeAiOauth"]["subscriptionType"]).map(str::to_owned);
        let key = token(&account["accountUuid"]).or(email).map(str::to_lowercase);
        let org = token(&account["organizationUuid"]).or(organization).unwrap_or_default();
        Identity { label: Some(label), plan, key: key.map(|key| format!("{key}:{}", org.to_lowercase())) }
    }
}

fn merge(old: Option<&[u8]>, account: Option<Value>) -> Result<Vec<u8>> {
    let mut config = old.map(parse).transpose()?.unwrap_or_else(|| json!({}));
    let keys = config.as_object_mut().context("Cấu hình Claude phải là JSON object")?;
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

