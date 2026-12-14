use super::{Identity, Provider, ProviderId, Snapshot, decode_base64, jwt, parse, token};
use crate::{fsutil::Transaction, wincred::{Credentials, MAX_BLOB}};
use anyhow::{Context, Result, bail, ensure};
use serde_json::Value;
use std::path::PathBuf;

const PRIMARY: (&str, &str) = ("gemini:antigravity", "antigravity");
const UNIFIED: (&str, &str) = ("gemini:antigravity-unified", "antigravity-unified");
const TOKEN_KEYS: [&str; 4] = ["access_token", "refresh_token", "token_type", "expiry"];

pub struct Agy<C> {
    pub gemini: PathBuf,
    pub credentials: C,
}

impl<C: Credentials> Agy<C> {
    fn unified_enabled(&self) -> Result<bool> {
        Ok(self.gemini.join("antigravity-unified-session").try_exists()?)
    }

    fn stage_credential<'a>(
        &'a self, tx: &mut Transaction<'a>, (target, user): (&'static str, &'static str),
        old: Option<Vec<u8>>, new: Vec<u8>,
    ) -> Result<()> {
        ensure!(new.len() <= MAX_BLOB, "Credential agy vượt quá 2560 byte");
        tx.original("credential", target.into(), old.clone());
        if old.as_deref() == Some(&new) {
            return Ok(());
        }
        let before = old.clone();
        tx.step(
            move || {
                ensure!(self.credentials.read(target)? == before, "Đăng nhập agy vừa thay đổi; hãy thử lại");
                self.credentials.write(target, user, &new)
            },
            move || match old {
                Some(old) => self.credentials.write(target, user, &old),
                None => self.credentials.delete(target),
            },
        );
        Ok(())
    }
}

impl<C: Credentials> Provider for Agy<C> {
    fn id(&self) -> ProviderId { ProviderId::Agy }
    fn display_name(&self) -> &'static str { "agy" }

    fn capture_optional(&self) -> Result<Option<Snapshot>> {
        let Some(primary) = self.credentials.read(PRIMARY.0)? else { return Ok(None) };
        let primary = payload(&primary)?;
        validate(&parse(&primary)?)?;
        let unified = if self.unified_enabled()? {
            self.credentials.read(UNIFIED.0)?.map(|bytes| payload(&bytes)).transpose()?
        } else { None };
        Ok(Some(Snapshot::Agy { primary, unified }))
    }

    fn apply<'a>(&'a self, snapshot: &Snapshot, tx: &mut Transaction<'a>) -> Result<()> {
        let Snapshot::Agy { primary, unified } = snapshot else { bail!("Snapshot không phải của agy") };
        let raw = payload(primary)?;
        let main = parse(&raw)?;
        validate(&main)?;
        for relative in ["jetski-standalone-oauth-token", "antigravity-cli/antigravity-oauth-token"] {
            let path = self.gemini.join(relative);
            if path.parent().is_some_and(|parent| parent.is_dir()) || path.try_exists()? {
                tx.file(&path, Some(raw.clone()))?;
            }
        }
        if self.unified_enabled()? {
            if let Some(old) = self.credentials.read(UNIFIED.0)? {
                let mut data = parse(&payload(&old)?)?;
                let source = unified.as_ref().map(|bytes| parse(bytes)).transpose()?;
                let source = source.as_ref()
                    .filter(|value| validate(value).is_ok())
                    .unwrap_or(&main);
                let target = data["token"].as_object_mut().context("Thiếu token trong phiên unified agy")?;
                for key in TOKEN_KEYS {
                    target.insert(key.into(), source["token"][key].clone());
                }
                let data = data.as_object_mut().context("Phiên unified agy không hợp lệ")?;
                if let Some(id) = source.get("id_token").filter(|value| token(value).is_some()) {
                    data.insert("id_token".into(), id.clone());
                } else {
                    data.shift_remove("id_token");
                }
                let new = serde_json::to_vec(data)?;
                self.stage_credential(tx, UNIFIED, Some(old), new)?;
            }
        }
        let old = self.credentials.read(PRIMARY.0)?;
        self.stage_credential(tx, PRIMARY, old, raw)
    }

    fn identity(&self, snapshot: &Snapshot) -> Identity {
        let Snapshot::Agy { primary, .. } = snapshot else { return Identity::default() };
        let value = parse(primary).unwrap_or_default();
        let claims = token(&value["id_token"]).and_then(jwt).unwrap_or_default();
        let email = token(&claims["email"]);
        let key = token(&claims["sub"]).or(email).map(str::to_lowercase);
        Identity { label: Some(email.unwrap_or("Google account (chưa rõ email)").to_owned()), key, plan: None }
    }
}

fn payload(bytes: &[u8]) -> Result<Vec<u8>> {
    let bytes = if let Some(encoded) = bytes.strip_prefix(b"go-keyring-base64:") {
        decode_base64(std::str::from_utf8(encoded).context("Credential agy không phải UTF-8")?, false)?
    } else {
        bytes.to_vec()
    };
    ensure!(parse(&bytes)?.is_object(), "Credential agy phải là JSON object");
    Ok(bytes)
}

fn validate(value: &Value) -> Result<()> {
    ensure!(TOKEN_KEYS.iter().all(|key| token(&value["token"][key]).is_some()), "Thiếu trường token trong credential agy");
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{fsutil::TestDir, wincred::FakeCredentials};

    const FIXTURE: &[u8] = br#"{"token":{"access_token":"a","refresh_token":"r","token_type":"Bearer","expiry":"2027-01-01T00:00:00Z"},"auth_method":"consumer"}"#;

    #[test]
    fn reads_prefixed_and_raw_payload() {
        assert_eq!(payload(b"go-keyring-base64:eyJ0b2tlbiI6e319").unwrap(), br#"{"token":{}}"#);
        assert_eq!(payload(FIXTURE).unwrap(), FIXTURE);
        assert!(payload(b"go-keyring-base64:%%%").is_err());
    }

    #[test]
    fn restores_files_if_fake_credential_write_fails() {
        let dir = TestDir::new();
        let path = dir.0.join("jetski-standalone-oauth-token");
        std::fs::write(&path, b"original").unwrap();
        let agy = Agy { gemini: dir.0.clone(), credentials: FakeCredentials::default() };
        let mut tx = Transaction::default();
        agy.apply(&Snapshot::Agy { primary: FIXTURE.to_vec(), unified: None }, &mut tx).unwrap();
        agy.credentials.fail_write.set(true);
        assert!(tx.commit().is_err());
        assert_eq!(std::fs::read(path).unwrap(), b"original");
        assert!(agy.credentials.read(PRIMARY.0).unwrap().is_none());
    }

    #[test]
    fn merges_unified_credential_preserving_other_fields() {
        let dir = TestDir::new();
        std::fs::write(dir.0.join("antigravity-unified-session"), b"1").unwrap();
        let agy = Agy { gemini: dir.0.clone(), credentials: FakeCredentials::default() };
        let existing_unified = br#"{"token":{"access_token":"old","refresh_token":"oldr","token_type":"Bearer","expiry":"2026-01-01T00:00:00Z"},"extra_keep":"yes"}"#;
        agy.credentials.write(UNIFIED.0, UNIFIED.1, existing_unified).unwrap();

        let mut tx = Transaction::default();
        agy.apply(&Snapshot::Agy { primary: FIXTURE.to_vec(), unified: None }, &mut tx).unwrap();
        tx.commit().unwrap();

        let updated = parse(&agy.credentials.read(UNIFIED.0).unwrap().unwrap()).unwrap();
        assert_eq!(updated["extra_keep"], "yes");
        assert_eq!(updated["token"]["access_token"], "a");
        assert_eq!(updated["token"]["refresh_token"], "r");

        let id = agy.identity(&Snapshot::Agy { primary: FIXTURE.to_vec(), unified: None });
        assert_eq!(id.label.as_deref(), Some("Google account (chưa rõ email)"));
    }
}

