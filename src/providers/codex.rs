use super::{Identity, Provider, ProviderId, Snapshot, fingerprint, jwt, parse, token};
use crate::fsutil::{self, Transaction};
use anyhow::{Context, Result, bail, ensure};
use std::path::PathBuf;
use toml_edit::{DocumentMut, value};

pub struct Codex(pub PathBuf);

impl Codex {
    fn config(&self) -> Result<(Option<Vec<u8>>, DocumentMut)> {
        let raw = fsutil::read(&self.0.join("config.toml"))?;
        let text = std::str::from_utf8(raw.as_deref().unwrap_or_default())
            .context("config.toml không phải UTF-8")?;
        let doc = text.parse().map_err(|_| anyhow::anyhow!("config.toml không hợp lệ"))?;
        Ok((raw, doc))
    }

    pub fn mode(&self) -> Result<String> {
        Ok(match self.config()?.1.get("cli_auth_credentials_store") {
            None => "file".to_owned(),
            Some(item) => item.as_str().context("Chế độ lưu Codex không hợp lệ")?.to_owned(),
        })
    }

    fn require_file(&self) -> Result<()> {
        ensure!(self.mode()? == "file", "Codex không lưu thông tin đăng nhập ở chế độ file");
        Ok(())
    }

    pub fn stage_file_mode(&self, tx: &mut Transaction<'_>) -> Result<()> {
        let (raw, mut doc) = self.config()?;
        let item = doc.get_mut("cli_auth_credentials_store").context("Không tìm thấy chế độ lưu Codex")?;
        ensure!(matches!(item.as_str(), Some("auto" | "keyring")), "Chế độ Codex vừa thay đổi");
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
        let Some(bytes) = fsutil::read(&self.0.join("auth.json"))? else { return Ok(None) };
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
        let Snapshot::Codex(bytes) = snapshot else { bail!("Snapshot không phải của Codex") };
        validate(&parse(bytes)?)?;
        tx.file(&self.0.join("auth.json"), Some(bytes.clone()))
    }

    fn identity(&self, snapshot: &Snapshot) -> Identity {
        let Snapshot::Codex(bytes) = snapshot else { return Identity::default() };
        let Ok(auth) = parse(bytes) else { return Identity::default() };
        if let Some(key) = token(&auth["OPENAI_API_KEY"]).filter(|_| auth["auth_mode"] != "chatgpt") {
            let tail: String = key.chars().skip(key.chars().count().saturating_sub(4)).collect();
            return Identity {
                label: Some(if key.chars().count() > 4 { format!("API key ••••{tail}") } else { "API key ••••".into() }),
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
            label: Some(email.unwrap_or("ChatGPT (chưa rõ email)").to_owned()),
            plan: token(&extra["chatgpt_plan_type"]).map(str::to_owned), key,
        }
    }
}

fn validate(auth: &serde_json::Value) -> Result<()> {
    match auth["auth_mode"].as_str() {
        Some("apikey") => ensure!(token(&auth["OPENAI_API_KEY"]).is_some(), "Thiếu API key Codex"),
        Some("chatgpt") => ensure!(token(&auth["tokens"]["access_token"]).is_some(), "Thiếu access token Codex"),
        None => ensure!(
            token(&auth["OPENAI_API_KEY"]).is_some() || token(&auth["tokens"]["access_token"]).is_some(),
            "Thiếu dữ liệu đăng nhập Codex"
        ),
        _ => bail!("Kiểu đăng nhập Codex không được hỗ trợ"),
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fsutil::TestDir;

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

