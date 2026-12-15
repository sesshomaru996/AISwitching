use super::{Identity, Provider, ProviderId, Snapshot, decode_base64, jwt, parse, token};
use crate::{fsutil::Transaction, wincred::{Credentials, MAX_BLOB}};
use anyhow::{Context, Result, bail, ensure};
use serde_json::Value;
use chrono::{DateTime, Datelike, Local, NaiveDateTime};
use std::{path::PathBuf, io::{Read, Seek, SeekFrom}};

pub fn unknown_label() -> &'static str {
    crate::i18n::t("providers.agy.unknown")
}

pub fn email_in(text: &str) -> Option<&str> {
    let mut emails = text.split(|c: char| !c.is_ascii_alphanumeric() && !".+-_@%".contains(c))
        .filter(|word| word.split_once('@').is_some_and(|(user, domain)| {
            !user.is_empty() && !domain.contains('@') && domain.contains('.')
                && domain.split('.').all(|part| !part.is_empty())
        }));
    let email = emails.next()?;
    emails.next().is_none().then_some(email)
}

pub fn claims(value: &Value) -> Value {
    [&value["id_token"], &value["token"]["id_token"]].into_iter()
        .filter_map(|v| token(v).and_then(jwt))
        .max_by_key(|c| token(&c["email"]).and_then(email_in).is_some()).unwrap_or_default()
}

pub fn resolve_email(value: &Value, local: Option<&str>, known: Option<&str>) -> Option<String> {
    [token(&claims(value)["email"]), token(&value["id_token_email"]), local, known].into_iter().flatten()
        .find_map(email_in).map(str::to_owned)
}

// Only a structured OAuth success, never arbitrary email addresses from prompts.
// File mtime alone is unsafe: an old session can keep appending after a switch.
fn log_email(log: &str, since: DateTime<Local>, until: DateTime<Local>) -> Option<&str> {
    let line = log.lines().rev().find(|l| l.contains(" server_oauth.go:") && l.contains("] OAuth: authenticated successfully as "))?;
    let (prefix, email) = line.split_once("] OAuth: authenticated successfully as ")?;
    let mut fields = prefix.split_whitespace();
    let day = fields.next()?.strip_prefix('I')?;
    let time = fields.next()?;
    fields.next()?.parse::<u32>().ok()?;
    fields.next()?.strip_prefix("server_oauth.go:")?.parse::<u32>().ok()?;
    if fields.next().is_some() || email_in(email)? != email { return None; }
    let stamp = NaiveDateTime::parse_from_str(&format!("{}{day} {time}", until.year()), "%Y%m%d %H:%M:%S%.f").ok()?.and_local_timezone(Local).single()?;
    (since <= stamp && stamp <= until).then_some(email)
}


const PRIMARY: (&str, &str) = ("gemini:antigravity", "antigravity");
const UNIFIED: (&str, &str) = ("gemini:antigravity-unified", "antigravity-unified");
const TOKEN_KEYS: [&str; 4] = ["access_token", "refresh_token", "token_type", "expiry"];

pub struct Agy<C> {
    pub gemini: PathBuf,
    pub credentials: C,
}

impl<C: Credentials> Agy<C> {
    fn local_email(&self, value: &Value) -> Option<String> {
        if self.gemini.as_os_str().is_empty() { return None; }
        let dir = self.gemini.join("antigravity-cli");
        let mut mirror = std::fs::File::open(dir.join("antigravity-oauth-token")).ok()?;
        let since = mirror.metadata().ok()?.modified().ok()?;
        let mut bytes = Vec::new();
        mirror.read_to_end(&mut bytes).ok()?;
        let cached = parse(&bytes).ok()?;
        if token(&value["token"]["refresh_token"])? != token(&cached["token"]["refresh_token"])? { return None; }
        if let Some(email) = resolve_email(&cached, token(&cached["email"]), None) { return Some(email); }
        let mut log = std::fs::File::open(dir.join("cli.log")).ok()?;
        let meta = log.metadata().ok()?;
        log.seek(SeekFrom::Start(meta.len().saturating_sub(512 * 1024))).ok()?;
        bytes.clear();
        log.take(512 * 1024).read_to_end(&mut bytes).ok()?;
        log_email(&String::from_utf8_lossy(&bytes), since.into(), meta.modified().ok()?.into()).map(str::to_owned)
    }

    fn unified_enabled(&self) -> Result<bool> {
        Ok(self.gemini.join("antigravity-unified-session").try_exists()?)
    }

    fn stage_credential<'a>(
        &'a self, tx: &mut Transaction<'a>, (target, user): (&'static str, &'static str),
        old: Option<Vec<u8>>, new: Vec<u8>,
    ) -> Result<()> {
        ensure!(new.len() <= MAX_BLOB, crate::i18n::t("providers.agy.size"));
        tx.original("credential", target.into(), old.clone());
        if old.as_deref() == Some(&new) {
            return Ok(());
        }
        let before = old.clone();
        tx.step(
            move || {
                ensure!(self.credentials.read(target)? == before, crate::i18n::t("providers.agy.changed"));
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
        let Snapshot::Agy { primary, unified } = snapshot else { bail!(crate::i18n::t("providers.agy.mismatch")) };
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
                let target = data["token"].as_object_mut().context(crate::i18n::t("providers.agy.token"))?;
                for key in TOKEN_KEYS {
                    target.insert(key.into(), source["token"][key].clone());
                }
                let data = data.as_object_mut().context(crate::i18n::t("providers.agy.invalid"))?;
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
        let claims = claims(&value);
        // Display hints must never authorize deduplication or token write-back.
        let key = token(&claims["sub"]).or_else(|| token(&claims["email"])).map(str::to_lowercase);
        let email = resolve_email(&value, token(&value["email"]), None)
            .or_else(|| self.local_email(&value));
        Identity { label: Some(email.unwrap_or_else(|| unknown_label().into())), key, plan: None }
    }
}

fn payload(bytes: &[u8]) -> Result<Vec<u8>> {
    let bytes = if let Some(encoded) = bytes.strip_prefix(b"go-keyring-base64:") {
        decode_base64(std::str::from_utf8(encoded).context(crate::i18n::t("providers.agy.encoding"))?, false)?
    } else {
        bytes.to_vec()
    };
    ensure!(parse(&bytes)?.is_object(), crate::i18n::t("providers.agy.object"));
    Ok(bytes)
}

fn validate(value: &Value) -> Result<()> {
    ensure!(TOKEN_KEYS.iter().all(|key| token(&value["token"][key]).is_some()), crate::i18n::t("providers.agy.fields"));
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
        assert_eq!(id.label.as_deref(), Some(crate::i18n::t("providers.agy.unknown")));
    }

    #[test]
    fn binds_oauth_log_to_matching_mirror() {
        use std::fs;
        let root = TestDir::new();
        let cli = root.0.join("antigravity-cli");
        fs::create_dir(&cli).unwrap();
        let agy = Agy { gemini: root.0.clone(), credentials: FakeCredentials::default() };
        let snap = Snapshot::Agy { primary: FIXTURE.to_vec(), unified: None };
        let now = chrono::Local::now();
        let line = format!("I{}       1 server_oauth.go:327] OAuth: authenticated successfully as dev@example.org\n", now.format("%m%d %H:%M:%S%.6f"));
        let mirror = cli.join("antigravity-oauth-token");
        let log = cli.join("cli.log");
        fs::write(&log, line).unwrap();
        fs::File::options().write(true).open(&log).unwrap()
            .set_modified((now + chrono::Duration::seconds(2)).into()).unwrap();
        for (refresh, expected) in [("other", unknown_label()), ("r", "dev@example.org")] {
            fs::write(&mirror, serde_json::json!({"token":{"refresh_token":refresh}}).to_string()).unwrap();
            fs::File::options().write(true).open(&mirror).unwrap()
                .set_modified((now - chrono::Duration::seconds(2)).into()).unwrap();
            let identity = agy.identity(&snap);
            assert_eq!(identity.label.as_deref(), Some(expected));
            assert!(identity.key.is_none());
        }
    }

    #[test]
    fn id_token_email_is_display_only() {
        let dir = TestDir::new();
        let agy = Agy { gemini: dir.0.clone(), credentials: FakeCredentials::default() };
        let snapshot = Snapshot::Agy {
            primary: br#"{"id_token_email":"hint@example.org","email":"old@example.org"}"#.to_vec(),
            unified: None,
        };
        let identity = agy.identity(&snapshot);
        assert_eq!(identity.label.as_deref(), Some("hint@example.org"));
        assert!(identity.key.is_none());
        let bad = serde_json::json!({"id_token_email":"a@example.org b@example.org"});
        assert_eq!(resolve_email(&bad, None, None), None);
    }

    #[test]
    fn agy_email_priority_and_stale_log() {
        let value = serde_json::json!({"id_token":"e30.eyJlbWFpbCI6InRlc3RAZXhhbXBsZS5jb20ifQ.signature"});
        assert_eq!(resolve_email(&value, Some("local@example.org"), Some("old@example.org")).as_deref(), Some("test@example.com"));
        assert_eq!(resolve_email(&Value::Null, Some("local@example.org"), Some("old@example.org")).as_deref(), Some("local@example.org"));
        assert_eq!(resolve_email(&Value::Null, None, Some("old@example.org")).as_deref(), Some("old@example.org"));
        let now = chrono::Local::now();
        let line = format!("I{} 1 server_oauth.go:327] OAuth: authenticated successfully as local@example.org", now.format("%m%d %H:%M:%S%.6f"));
        assert_eq!(log_email(&line, now - chrono::Duration::seconds(1), now), Some("local@example.org"));
        assert_eq!(log_email(&line, now + chrono::Duration::seconds(1), now), None);
        assert_eq!(log_email("prompt: local@example.org", now, now), None);
    }
}
