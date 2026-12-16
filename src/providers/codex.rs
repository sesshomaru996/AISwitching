use super::{Identity, Provider, ProviderId, Snapshot, fingerprint, jwt, parse, token};
use crate::fsutil::{self, Transaction};
use anyhow::{Context, Result, bail, ensure};
use std::path::PathBuf;
use toml_edit::{DocumentMut, value};

pub struct Codex(pub PathBuf);

impl Codex {
    // Local login matching only: saved presets can share credentials but differ in model.
    pub(crate) fn endpoint_login(snapshot: &Snapshot) -> Option<String> {
        let Snapshot::Endpoint { provider: ProviderId::Codex, auth: Some(auth), config } = snapshot else {
            return None;
        };
        let doc = config.parse::<DocumentMut>().ok()?;
        let base = super::codex_endpoint_base(&doc)?.trim().trim_end_matches('/');
        let auth = parse(auth).ok()?;
        let key = token(&auth["OPENAI_API_KEY"])?;
        if base.is_empty() { return None; }
        Some(fingerprint("codex-login", &format!("{base}\0{key}")))
    }

    fn config(&self) -> Result<(Option<Vec<u8>>, DocumentMut)> {
        let raw = fsutil::read(&self.0.join("config.toml"))?;
        let text = std::str::from_utf8(raw.as_deref().unwrap_or_default())
            .context(crate::i18n::t("providers.codex.encoding"))?;
        let doc = text.parse().map_err(|_| anyhow::anyhow!(crate::i18n::t("providers.codex.config")))?;
        Ok((raw, doc))
    }

    pub fn mode(&self) -> Result<String> {
        Ok(match self.config()?.1.get("cli_auth_credentials_store") {
            None => "file".to_owned(),
            Some(item) => item.as_str().context(crate::i18n::t("providers.codex.mode"))?.to_owned(),
        })
    }

    fn require_file(&self) -> Result<()> {
        ensure!(self.mode()? == "file", crate::i18n::t("providers.codex.file"));
        Ok(())
    }

    pub fn stage_file_mode(&self, tx: &mut Transaction<'_>) -> Result<()> {
        let (raw, mut doc) = self.config()?;
        let item = doc.get_mut("cli_auth_credentials_store").context(crate::i18n::t("providers.codex.missing"))?;
        ensure!(matches!(item.as_str(), Some("auto" | "keyring")), crate::i18n::t("providers.codex.changed"));
        let decoration = item.as_value().unwrap().decor().clone();
        *item = value("file");
        *item.as_value_mut().unwrap().decor_mut() = decoration;
        tx.file_from(&self.0.join("config.toml"), raw, Some(doc.to_string().into_bytes()));
        Ok(())
    }
}

impl Provider for Codex {
    fn id(&self) -> ProviderId { ProviderId::Codex }
    fn display_name(&self) -> &'static str { "Codex" }

    fn capture_optional(&self) -> Result<Option<Snapshot>> {
        self.require_file()?;
        let (_, doc) = self.config()?;
        let auth_bytes = fsutil::read(&self.0.join("auth.json"))?;
        let auth_value = auth_bytes.as_deref().map(parse).transpose()?.unwrap_or_default();
        let custom = doc.get("model_provider").and_then(|v| v.as_str()).is_some_and(|v| v != "openai")
            || doc.get("openai_base_url").is_some();
        if custom || token(&auth_value["OPENAI_API_KEY"]).is_some() {
            let mut selected = DocumentMut::new();
            for key in ["model_provider", "model", "openai_base_url", "model_reasoning_effort"] {
                if let Some(item) = doc.get(key) { selected[key] = item.clone(); }
            }
            if let Some(id) = doc.get("model_provider").and_then(|v| v.as_str()) {
                if let Some(item) = doc.get("model_providers").and_then(|v| v.get(id)) {
                    selected["model_providers"] = toml_edit::Item::Table(toml_edit::Table::new());
                    selected["model_providers"].as_table_mut().unwrap().insert(id, item.clone());
                }
            }
            let auth = if token(&auth_value["OPENAI_API_KEY"]).is_some() {
                if auth_value.get("tokens").is_some() || auth_value["auth_mode"] == "chatgpt" {
                    let mut value = auth_value.clone();
                    let object = value.as_object_mut().context(crate::i18n::t("providers.codex.object"))?;
                    object.shift_remove("tokens");
                    object.insert("auth_mode".into(), serde_json::json!("apikey"));
                    Some(serde_json::to_vec(&value)?)
                } else { auth_bytes }
            } else { None };
            return Ok(Some(Snapshot::Endpoint { provider: ProviderId::Codex, auth, config: selected.to_string() }));
        }
        let Some(bytes) = auth_bytes else { return Ok(None) };
        let auth = parse(&bytes)?;
        if auth.is_null() || auth.as_object().is_some_and(|obj| obj.is_empty()) {
            return Ok(None);
        }
        if token(&auth["OPENAI_API_KEY"]).is_none() && token(&auth["tokens"]["access_token"]).is_none()
            && auth["auth_mode"].is_null() {
            return Ok(None);
        }
        validate(&auth)?;
        Ok(Some(Snapshot::Codex(bytes)))
    }

    fn apply(&self, snapshot: &Snapshot, tx: &mut Transaction<'_>) -> Result<()> {
        self.require_file()?;
        let (raw, mut doc) = self.config()?;
        let previous = doc.get("model_provider").and_then(|v| v.as_str()).map(str::to_owned);
        let current_auth = fsutil::read(&self.0.join("auth.json"))?.as_deref().map(parse).transpose()?.unwrap_or_default();
        let clear = matches!(snapshot, Snapshot::Endpoint { .. }) || previous.as_deref().is_some_and(|id| id != "openai") || doc.get("openai_base_url").is_some() || token(&current_auth["OPENAI_API_KEY"]).is_some();
        if clear { for key in ["model_provider", "model", "openai_base_url", "model_reasoning_effort"] { doc.remove(key); } }
        if let Some(id) = previous.filter(|id| id != "openai") {
            if let Some(table) = doc.get_mut("model_providers").and_then(|v| v.as_table_mut()) { table.remove(&id); }
        }
        match snapshot {
            Snapshot::Endpoint { provider: ProviderId::Codex, auth, config } => {
                let selected: DocumentMut = config.parse().context(crate::i18n::t("providers.codex.endpoint"))?;
                for key in ["model_provider", "model", "openai_base_url", "model_reasoning_effort"] {
                    if let Some(item) = selected.get(key) { doc[key] = item.clone(); }
                }
                if let Some(id) = selected.get("model_provider").and_then(|v| v.as_str()) {
                    if let Some(item) = selected.get("model_providers").and_then(|v| v.get(id)) {
                        if doc.get("model_providers").is_none() { doc["model_providers"] = toml_edit::Item::Table(toml_edit::Table::new()); }
                        doc["model_providers"].as_table_mut().context(crate::i18n::t("providers.codex.table"))?.insert(id, item.clone());
                    }
                }
                if let Some(bytes) = auth { parse(bytes)?; }
                tx.file(&self.0.join("auth.json"), auth.clone())?;
            }
            Snapshot::Codex(bytes) => { validate(&parse(bytes)?)?; tx.file(&self.0.join("auth.json"), Some(bytes.clone()))?; }
            _ => bail!(crate::i18n::t("providers.codex.mismatch")),
        }
        tx.file_from(&self.0.join("config.toml"), raw, Some(doc.to_string().into_bytes()));
        Ok(())
    }

    fn identity(&self, snapshot: &Snapshot) -> Identity {
        if let Snapshot::Endpoint { provider: ProviderId::Codex, auth, config } = snapshot {
            let key = auth.as_deref().and_then(|b| parse(b).ok()).and_then(|v| token(&v["OPENAI_API_KEY"]).map(str::to_owned));
            return super::endpoint_identity(config, key.as_deref());
        }
        let Snapshot::Codex(bytes) = snapshot else { return Identity::default() };
        let Ok(auth) = parse(bytes) else { return Identity::default() };
        if let Some(key) = token(&auth["OPENAI_API_KEY"]).filter(|_| auth["auth_mode"] != "chatgpt") {
            let tail: String = key.chars().skip(key.chars().count().saturating_sub(4)).collect();
            return Identity {
                label: Some(if key.chars().count() > 4 { tr!("providers.key", tail = tail) } else { tr!("providers.key", tail = "") }),
                key: Some(fingerprint("api", key)), plan: None,
            };
        }
        let claims = token(&auth["tokens"]["id_token"]).and_then(jwt).unwrap_or_default();
        let extra = &claims["https://api.openai.com/auth"];
        let email = token(&claims["email"]).or_else(|| token(&claims["https://api.openai.com/profile"]["email"]));
        let account = token(&auth["tokens"]["account_id"]).or_else(|| token(&extra["chatgpt_account_id"]));
        let user = token(&extra["chatgpt_user_id"]).or_else(|| token(&claims["sub"]));
        let key = match (account, user.or(email)) {
            (Some(account), Some(user)) => Some(format!("{account}:{}", user.to_lowercase())),
            (None, Some(user)) => Some(user.to_lowercase()),
            _ => token(&auth["tokens"]["refresh_token"]).map(|s| fingerprint("refresh", s)),
        };
        Identity {
            label: Some(email.unwrap_or(crate::i18n::t("providers.codex.unknown")).to_owned()),
            plan: token(&extra["chatgpt_plan_type"]).map(str::to_owned), key,
        }
    }
}

fn validate(auth: &serde_json::Value) -> Result<()> {
    match auth["auth_mode"].as_str() {
        Some("apikey") => ensure!(token(&auth["OPENAI_API_KEY"]).is_some(), crate::i18n::t("providers.codex.key")),
        Some("chatgpt") => ensure!(token(&auth["tokens"]["access_token"]).is_some(), crate::i18n::t("providers.codex.access")),
        None => ensure!(
            token(&auth["OPENAI_API_KEY"]).is_some() || token(&auth["tokens"]["access_token"]).is_some(),
            crate::i18n::t("providers.codex.data")
        ),
        _ => bail!(crate::i18n::t("providers.codex.unsupported")),
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fsutil::TestDir;

    #[test]
    fn endpoint_capture_merge_and_oauth_cleanup() {
        let root = TestDir::new();
        let codex = Codex(root.0.clone());
        std::fs::write(root.0.join("auth.json"), br#"{"OPENAI_API_KEY":"test-secret-1234"}"#).unwrap();
        std::fs::write(root.0.join("config.toml"), "model_provider = 'custom'\nmodel = 'm'\nother = true\n[model_providers.custom]\nbase_url = 'https://example.test/v1'\nwire_api = 'responses'\n[model_providers.keep]\nname = 'keep'\n").unwrap();
        let endpoint = codex.capture().unwrap();
        assert_eq!(super::super::profile_info(&endpoint).base_url.as_deref(), Some("https://example.test/v1"), "{endpoint:?}");
        assert!(!codex.identity(&endpoint).label.unwrap().contains("test-secret"));
        let oauth = Snapshot::Codex(br#"{"auth_mode":"chatgpt","tokens":{"access_token":"fixture"}}"#.to_vec());
        let mut tx = Transaction::default(); codex.apply(&oauth, &mut tx).unwrap(); tx.commit().unwrap();
        let clean = std::fs::read_to_string(root.0.join("config.toml")).unwrap();
        assert!(!clean.contains("custom")); assert!(clean.contains("keep")); assert!(clean.contains("other = true"));
        let mut tx = Transaction::default(); codex.apply(&endpoint, &mut tx).unwrap(); tx.commit().unwrap();
        assert_eq!(codex.capture().unwrap(), endpoint);
    }

    #[test]
    fn detects_file_default_and_edits_only_the_mode() {
        let root = TestDir::new();
        let codex = Codex(root.0.clone());
        assert_eq!(codex.mode().unwrap(), "file");
        let config = root.0.join("config.toml");
        for mode in ["file", "auto", "keyring"] {
            std::fs::write(&config, format!("cli_auth_credentials_store = '{mode}' # keep me\nmodel = 'example'\n")).unwrap();
            assert_eq!(codex.mode().unwrap(), mode);
        }
        let mut tx = Transaction::default();
        codex.stage_file_mode(&mut tx).unwrap();
        tx.commit().unwrap();
        assert_eq!(std::fs::read_to_string(config).unwrap(),
            "cli_auth_credentials_store = \"file\" # keep me\nmodel = 'example'\n");
    }

    #[test]
    fn derives_chatgpt_and_apikey_identities() {
        let codex = Codex(PathBuf::from("unused"));
        // {"email":"dev@example.com","https://api.openai.com/auth":{"chatgpt_plan_type":"pro"}}
        let payload = "eyJlbWFpbCI6ImRldkBleGFtcGxlLmNvbSIsImh0dHBzOi8vYXBpLm9wZW5haS5jb20vYXV0aCI6eyJjaGF0Z3B0X3BsYW5fdHlwZSI6InBybyJ9fQ";
        let chatgpt = Snapshot::Codex(
            format!(r#"{{"auth_mode":"chatgpt","tokens":{{"id_token":"e30.{payload}.sig","access_token":"tok"}}}}"#).into_bytes(),
        );
        let id = codex.identity(&chatgpt);
        assert_eq!(id.label.as_deref(), Some("dev@example.com"));
        assert_eq!(id.plan.as_deref(), Some("pro"));

        let apikey = Snapshot::Codex(br#"{"auth_mode":"apikey","OPENAI_API_KEY":"sk-proj-abc1234"}"#.to_vec());
        let api_id = codex.identity(&apikey);
        assert_eq!(api_id.label.as_deref(), Some("API key ••••1234"));
        assert!(api_id.plan.is_none());
    }
}

