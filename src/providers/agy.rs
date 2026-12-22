use super::{Identity, Provider, ProviderId, Snapshot, decode_base64, jwt, parse, token};
use crate::{fsutil::{self, Transaction}, wincred::{Credentials, MAX_BLOB}};
use anyhow::{Context, Result, bail, ensure};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use chrono::{DateTime, Datelike, Local, NaiveDateTime};
use std::{path::PathBuf, io::{Read, Seek, SeekFrom}};

#[derive(Clone, Copy, Debug, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum AgySource {
    #[default]
    Legacy,
    Unified,
    File,
}

impl AgySource {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Unified => "unified",
            Self::Legacy => "legacy",
            Self::File => "file",
        }
    }

    pub(crate) fn plan_context(self, auth: &Value) -> &Value {
        // Unified payloads retain unbound metadata across account switches; file mirrors can be stale.
        match self {
            Self::Legacy => auth,
            Self::Unified | Self::File => &Value::Null,
        }
    }
}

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

// Legacy and unified snapshots can wrap the same credential in different metadata.
pub(crate) fn same_refresh_credential(live: &Snapshot, saved: &Snapshot) -> bool {
    let (
        Snapshot::Agy { primary: live, possibly_stale: false, .. },
        Snapshot::Agy { primary: saved, .. },
    ) = (live, saved) else { return false };
    let (Ok(live), Ok(saved)) = (parse(live), parse(saved)) else { return false };
    let Some(refresh) = token(&live["token"]["refresh_token"]) else { return false };
    let (live_claims, saved_claims) = (claims(&live), claims(&saved));
    let subjects_conflict = token(&live_claims["sub"]).zip(token(&saved_claims["sub"]))
        .is_some_and(|(live, saved)| live != saved);
    !subjects_conflict && token(&saved["token"]["refresh_token"]) == Some(refresh)
}

pub fn resolve_email(value: &Value, local: Option<&str>, known: Option<&str>) -> Option<String> {
    [
        token(&claims(value)["email"]),
        token(&value["id_token_email"]),
        token(&value["token"]["id_token_email"]),
        token(&value["user_email"]),
        token(&value["account_email"]),
        token(&value["user"]["email"]),
        token(&value["account"]["email"]),
        local,
        known,
    ]
    .into_iter()
    .flatten()
    .find_map(email_in)
    .map(str::to_owned)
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


pub(crate) const PRIMARY: (&str, &str) = ("gemini:antigravity", "antigravity");
pub(crate) const UNIFIED: (&str, &str) = ("gemini:antigravity-unified", "antigravity-unified");
const TOKEN_KEYS: [&str; 4] = ["access_token", "refresh_token", "token_type", "expiry"];
pub(crate) const FALLBACK_FILES: [&str; 2] = [
    "jetski-standalone-oauth-token",
    "antigravity-cli/antigravity-oauth-token",
];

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

    pub(crate) fn unified_enabled(&self) -> Result<bool> {
        if self.gemini.as_os_str().is_empty() {
            return Ok(false);
        }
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
        let expected = new.clone();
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
        tx.step(
            move || {
                let readback = self.credentials.read(target)?;
                ensure!(
                    readback.as_deref() == Some(expected.as_slice()),
                    crate::i18n::t("providers.agy.verify")
                );
                Ok(())
            },
            || Ok(()),
        );
        Ok(())
    }
}

impl<C: Credentials> Provider for Agy<C> {
    fn id(&self) -> ProviderId { ProviderId::Agy }
    fn display_name(&self) -> &'static str { ProviderId::Agy.display_name() }

    fn capture_optional(&self) -> Result<Option<Snapshot>> {
        let mut cred_present = false;
        let mut unified_err = None;
        if self.unified_enabled()? {
            match self.credentials.read(UNIFIED.0) {
                Ok(Some(bytes)) => {
                    cred_present = true;
                    match decode_and_validate(&bytes) {
                        Ok(decoded) => {
                            return Ok(Some(Snapshot::Agy {
                                primary: decoded.clone(),
                                unified: Some(decoded),
                                source: AgySource::Unified,
                                possibly_stale: false,
                            }));
                        }
                        Err(err) => unified_err = Some(err),
                    }
                }
                Ok(None) => {}
                Err(err) => {
                    cred_present = true;
                    unified_err = Some(err);
                }
            }
        }

        let mut legacy_err = None;
        match self.credentials.read(PRIMARY.0) {
            Ok(Some(bytes)) => {
                cred_present = true;
                match decode_and_validate(&bytes) {
                    Ok(decoded) => {
                        return Ok(Some(Snapshot::Agy {
                            primary: decoded,
                            unified: None,
                            source: AgySource::Legacy,
                            possibly_stale: false,
                        }));
                    }
                    Err(err) => legacy_err = Some(err),
                }
            }
            Ok(None) => {}
            Err(err) => {
                cred_present = true;
                legacy_err = Some(err);
            }
        }

        if cred_present || unified_err.is_some() || legacy_err.is_some() {
            return Err(unified_err.or(legacy_err).unwrap());
        }

        if !self.gemini.as_os_str().is_empty() {
            let mut file_err = None;
            for relative in FALLBACK_FILES {
                if let Some(bytes) = fsutil::read(&self.gemini.join(relative))? {
                    match decode_and_validate(&bytes) {
                        Ok(decoded) => {
                            return Ok(Some(Snapshot::Agy {
                                primary: decoded,
                                unified: None,
                                source: AgySource::File,
                                possibly_stale: true,
                            }));
                        }
                        Err(err) => {
                            if file_err.is_none() {
                                file_err = Some(err);
                            }
                        }
                    }
                }
            }
            if let Some(err) = file_err {
                return Err(err);
            }
        }

        Ok(None)
    }

    fn apply<'a>(&'a self, snapshot: &Snapshot, tx: &mut Transaction<'a>) -> Result<()> {
        let Snapshot::Agy { primary, unified, source, .. } = snapshot else {
            bail!(crate::i18n::t("providers.agy.mismatch"))
        };
        match source {
            AgySource::Unified => {
                let raw = payload(unified.as_deref().unwrap_or(primary))?;
                let source_val = parse(&raw)?;
                validate(&source_val)?;
                let old = self.credentials.read(UNIFIED.0)?;
                let new_unified = match &old {
                    Some(old_bytes) => merge_unified_payload(&parse(&payload(old_bytes)?)?, &source_val)?,
                    None => raw,
                };
                self.stage_credential(tx, UNIFIED, old, new_unified.clone())?;
                if !self.gemini.as_os_str().is_empty() {
                    let marker = self.gemini.join("antigravity-unified-session");
                    if !marker.try_exists()? {
                        tx.file(&marker, Some(Vec::new()))?;
                    }
                    for relative in FALLBACK_FILES {
                        let path = self.gemini.join(relative);
                        if path.try_exists()? {
                            tx.file(&path, Some(new_unified.clone()))?;
                        }
                    }
                }
                Ok(())
            }
            AgySource::Legacy => {
                let raw = payload(primary)?;
                let main = parse(&raw)?;
                validate(&main)?;
                if !self.gemini.as_os_str().is_empty() {
                    for relative in FALLBACK_FILES {
                        let path = self.gemini.join(relative);
                        if path.parent().is_some_and(|parent| parent.is_dir()) || path.try_exists()? {
                            tx.file(&path, Some(raw.clone()))?;
                        }
                    }
                }
                if self.unified_enabled()? {
                    if let Some(old) = self.credentials.read(UNIFIED.0)? {
                        let data = parse(&payload(&old)?)?;
                        let source_val = unified.as_ref().map(|bytes| parse(bytes)).transpose()?;
                        let source_val = source_val.as_ref()
                            .filter(|value| validate(value).is_ok())
                            .unwrap_or(&main);
                        let new = merge_unified_payload(&data, source_val)?;
                        self.stage_credential(tx, UNIFIED, Some(old), new)?;
                    }
                }
                let old = self.credentials.read(PRIMARY.0)?;
                self.stage_credential(tx, PRIMARY, old, raw)
            }
            AgySource::File => {
                let raw = payload(primary)?;
                validate(&parse(&raw)?)?;
                if !self.gemini.as_os_str().is_empty() {
                    let mut wrote_any = false;
                    for relative in FALLBACK_FILES {
                        let path = self.gemini.join(relative);
                        if path.try_exists()? {
                            tx.file(&path, Some(raw.clone()))?;
                            wrote_any = true;
                        }
                    }
                    if !wrote_any && self.gemini.is_dir() {
                        tx.file(&self.gemini.join(FALLBACK_FILES[0]), Some(raw))?;
                    }
                }
                Ok(())
            }
        }
    }

    fn identity(&self, snapshot: &Snapshot) -> Identity {
        let Snapshot::Agy { primary, source, possibly_stale, .. } = snapshot else { return Identity::default() };
        let value = parse(primary).unwrap_or_default();
        let claims = claims(&value);
        // Display hints must never authorize deduplication or token write-back.
        let key = token(&claims["sub"]).or_else(|| token(&claims["email"])).map(str::to_lowercase);
        let email = resolve_email(&value, token(&value["email"]), None)
            .or_else(|| self.local_email(&value));
        let plan = if *possibly_stale { None } else { crate::quota::agy::tier(source.plan_context(&value)) };
        Identity { label: Some(email.unwrap_or_else(|| unknown_label().into())), key, plan }
    }
}

fn merge_unified_payload(existing: &Value, source: &Value) -> Result<Vec<u8>> {
    let mut data = existing.clone();
    let target = data["token"].as_object_mut().context(crate::i18n::t("providers.agy.token"))?;
    for key in TOKEN_KEYS {
        target.insert(key.into(), source["token"][key].clone());
    }
    let obj = data.as_object_mut().context(crate::i18n::t("providers.agy.invalid"))?;
    for field in ["id_token", "id_token_email"] {
        if let Some(val) = source.get(field).filter(|value| token(value).is_some()) {
            obj.insert(field.into(), val.clone());
        } else {
            obj.shift_remove(field);
        }
    }
    Ok(serde_json::to_vec(obj)?)
}

pub(crate) fn decode_and_validate(bytes: &[u8]) -> Result<Vec<u8>> {
    let decoded = payload(bytes)?;
    validate(&parse(&decoded)?)?;
    Ok(decoded)
}

fn payload(bytes: &[u8]) -> Result<Vec<u8>> {
    let utf8_bytes;
    let mut slice = bytes;
    if slice.len() >= 4 && slice.len() % 2 == 0 && slice[1] == 0 && (slice[0] == b'{' || slice[0] == b'g') {
        let units: Vec<u16> = slice
            .chunks_exact(2)
            .map(|c| u16::from_le_bytes([c[0], c[1]]))
            .collect();
        utf8_bytes = String::from_utf16(&units)
            .context(crate::i18n::t("providers.agy.encoding"))?
            .into_bytes();
        slice = &utf8_bytes;
    }
    while let Some(rest) = slice.strip_suffix(b"\0") {
        slice = rest;
    }
    let decoded = if let Some(encoded) = slice.strip_prefix(b"go-keyring-base64:") {
        let text = std::str::from_utf8(encoded)
            .context(crate::i18n::t("providers.agy.encoding"))?
            .trim_matches(|c: char| c.is_ascii_whitespace() || c == '\0');
        decode_base64(text, false)?
    } else {
        slice.to_vec()
    };
    ensure!(parse(&decoded)?.is_object(), crate::i18n::t("providers.agy.object"));
    Ok(decoded)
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
    fn only_unmerged_current_metadata_can_supply_a_local_plan() {
        let agy = Agy { gemini: PathBuf::new(), credentials: FakeCredentials::default() };
        for (source, possibly_stale, expected) in [
            (AgySource::Legacy, false, Some("PRO")),
            (AgySource::Legacy, true, None),
            (AgySource::Unified, false, None),
            (AgySource::File, true, None),
        ] {
            let snapshot = Snapshot::Agy {
                primary: br#"{"paidTier":{"id":"g1-pro-tier"},"id_token_email":"example@example.test"}"#.to_vec(),
                unified: None,
                source,
                possibly_stale,
            };
            assert_eq!(agy.identity(&snapshot).plan.as_deref(), expected);
        }
    }

    #[test]
    fn restores_files_if_fake_credential_write_fails() {
        let dir = TestDir::new();
        let path = dir.0.join("jetski-standalone-oauth-token");
        std::fs::write(&path, b"original").unwrap();
        let agy = Agy { gemini: dir.0.clone(), credentials: FakeCredentials::default() };
        let mut tx = Transaction::default();
        agy.apply(&Snapshot::Agy { primary: FIXTURE.to_vec(), unified: None, source: AgySource::Legacy, possibly_stale: false }, &mut tx).unwrap();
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
        agy.apply(&Snapshot::Agy { primary: FIXTURE.to_vec(), unified: None, source: AgySource::Legacy, possibly_stale: false }, &mut tx).unwrap();
        tx.commit().unwrap();

        let updated = parse(&agy.credentials.read(UNIFIED.0).unwrap().unwrap()).unwrap();
        assert_eq!(updated["extra_keep"], "yes");
        assert_eq!(updated["token"]["access_token"], "a");
        assert_eq!(updated["token"]["refresh_token"], "r");

        let id = agy.identity(&Snapshot::Agy { primary: FIXTURE.to_vec(), unified: None, source: AgySource::Legacy, possibly_stale: false });
        assert_eq!(id.label.as_deref(), Some(crate::i18n::t("providers.agy.unknown")));
    }

    #[test]
    fn binds_oauth_log_to_matching_mirror() {
        use std::fs;
        let root = TestDir::new();
        let cli = root.0.join("antigravity-cli");
        fs::create_dir(&cli).unwrap();
        let agy = Agy { gemini: root.0.clone(), credentials: FakeCredentials::default() };
        let snap = Snapshot::Agy { primary: FIXTURE.to_vec(), unified: None, source: AgySource::Legacy, possibly_stale: false };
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
            source: AgySource::Legacy,
            possibly_stale: false,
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

    fn b64_encode(bytes: &[u8]) -> String {
        const TABLE: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
        let mut out = String::with_capacity(bytes.len().div_ceil(3) * 4);
        for chunk in bytes.chunks(3) {
            let b0 = u32::from(chunk[0]);
            let b1 = u32::from(*chunk.get(1).unwrap_or(&0));
            let b2 = u32::from(*chunk.get(2).unwrap_or(&0));
            let n = (b0 << 16) | (b1 << 8) | b2;
            out.push(TABLE[((n >> 18) & 0x3F) as usize] as char);
            out.push(TABLE[((n >> 12) & 0x3F) as usize] as char);
            out.push(if chunk.len() > 1 { TABLE[((n >> 6) & 0x3F) as usize] as char } else { '=' });
            out.push(if chunk.len() > 2 { TABLE[(n & 0x3F) as usize] as char } else { '=' });
        }
        out
    }

    #[test]
    fn captures_unified_with_marker_and_remembers_source() {
        let dir = TestDir::new();
        std::fs::write(dir.0.join("antigravity-unified-session"), []).unwrap();
        let agy = Agy { gemini: dir.0.clone(), credentials: FakeCredentials::default() };
        let unified_payload = br#"{"token":{"access_token":"ua","refresh_token":"ur","token_type":"Bearer","expiry":"2027-01-01T00:00:00Z"},"id_token_email":"uni@example.com","extra":"keep"}"#;
        agy.credentials.write(UNIFIED.0, UNIFIED.1, unified_payload).unwrap();

        let snap = agy.capture_optional().unwrap().unwrap();
        match &snap {
            Snapshot::Agy { primary, unified, source, possibly_stale } => {
                assert_eq!(*source, AgySource::Unified);
                assert!(!*possibly_stale);
                assert_eq!(primary, unified_payload);
                assert_eq!(unified.as_deref(), Some(unified_payload.as_slice()));
            }
            other => panic!("unexpected snapshot: {other:?}"),
        }
        assert_eq!(agy.identity(&snap).label.as_deref(), Some("uni@example.com"));
    }

    #[test]
    fn captures_legacy_without_marker_and_remembers_source() {
        let dir = TestDir::new();
        let agy = Agy { gemini: dir.0.clone(), credentials: FakeCredentials::default() };
        let unified_payload = br#"{"token":{"access_token":"ua","refresh_token":"ur","token_type":"Bearer","expiry":"2027-01-01T00:00:00Z"}}"#;
        agy.credentials.write(UNIFIED.0, UNIFIED.1, unified_payload).unwrap();
        agy.credentials.write(PRIMARY.0, PRIMARY.1, FIXTURE).unwrap();

        let snap = agy.capture_optional().unwrap().unwrap();
        match snap {
            Snapshot::Agy { primary, unified, source, possibly_stale } => {
                assert_eq!(source, AgySource::Legacy);
                assert!(!possibly_stale);
                assert!(unified.is_none());
                assert_eq!(primary, FIXTURE);
            }
            other => panic!("unexpected snapshot: {other:?}"),
        }
    }

    #[test]
    fn unified_wins_over_legacy_when_both_present_with_marker() {
        let dir = TestDir::new();
        std::fs::write(dir.0.join("antigravity-unified-session"), []).unwrap();
        let agy = Agy { gemini: dir.0.clone(), credentials: FakeCredentials::default() };
        let unified_payload = br#"{"token":{"access_token":"ua","refresh_token":"ur","token_type":"Bearer","expiry":"2027-01-01T00:00:00Z"},"id_token_email":"uni@example.com"}"#;
        agy.credentials.write(UNIFIED.0, UNIFIED.1, unified_payload).unwrap();
        agy.credentials.write(PRIMARY.0, PRIMARY.1, FIXTURE).unwrap();

        let snap = agy.capture_optional().unwrap().unwrap();
        match &snap {
            Snapshot::Agy { source, .. } => assert_eq!(*source, AgySource::Unified),
            other => panic!("unexpected snapshot: {other:?}"),
        }
        assert_eq!(agy.identity(&snap).label.as_deref(), Some("uni@example.com"));

        // Falls back to legacy if unified credential is unreadable/corrupt
        agy.credentials.write(UNIFIED.0, UNIFIED.1, b"not-json").unwrap();
        let fallback_snap = agy.capture_optional().unwrap().unwrap();
        match fallback_snap {
            Snapshot::Agy { primary, source, possibly_stale, .. } => {
                assert_eq!(source, AgySource::Legacy);
                assert!(!possibly_stale);
                assert_eq!(primary, FIXTURE);
            }
            other => panic!("unexpected snapshot: {other:?}"),
        }
    }

    #[test]
    fn stale_token_file_never_beats_credential_stores_and_marks_fallback_stale() {
        let dir = TestDir::new();
        std::fs::write(dir.0.join("antigravity-unified-session"), []).unwrap();
        let stale_file = br#"{"token":{"access_token":"fa","refresh_token":"fr","token_type":"Bearer","expiry":"2026-01-01T00:00:00Z"},"id_token_email":"stale@example.com"}"#;
        std::fs::write(dir.0.join("jetski-standalone-oauth-token"), stale_file).unwrap();

        let agy = Agy { gemini: dir.0.clone(), credentials: FakeCredentials::default() };
        let unified_payload = br#"{"token":{"access_token":"ua","refresh_token":"ur","token_type":"Bearer","expiry":"2027-01-01T00:00:00Z"},"id_token_email":"fresh@example.com"}"#;
        agy.credentials.write(UNIFIED.0, UNIFIED.1, unified_payload).unwrap();

        let snap = agy.capture_optional().unwrap().unwrap();
        assert_eq!(agy.identity(&snap).label.as_deref(), Some("fresh@example.com"));
        assert!(matches!(snap, Snapshot::Agy { source: AgySource::Unified, possibly_stale: false, .. }));

        // Corrupt unified (and no legacy) must NOT silently fall back to stale file
        agy.credentials.write(UNIFIED.0, UNIFIED.1, b"{broken").unwrap();
        assert!(agy.capture_optional().is_err());

        // Legacy beats stale file
        agy.credentials.delete(UNIFIED.0).unwrap();
        agy.credentials.write(PRIMARY.0, PRIMARY.1, FIXTURE).unwrap();
        let legacy_snap = agy.capture_optional().unwrap().unwrap();
        assert!(matches!(legacy_snap, Snapshot::Agy { source: AgySource::Legacy, possibly_stale: false, .. }));

        // File fallback is used only when both credential stores are absent, with possibly_stale = true
        agy.credentials.delete(PRIMARY.0).unwrap();
        let file_snap = agy.capture_optional().unwrap().unwrap();
        assert!(matches!(file_snap, Snapshot::Agy { source: AgySource::File, possibly_stale: true, .. }));
        assert_eq!(agy.identity(&file_snap).label.as_deref(), Some("stale@example.com"));
    }

    #[test]
    fn captures_go_keyring_base64_unified_payload() {
        let dir = TestDir::new();
        std::fs::write(dir.0.join("antigravity-unified-session"), []).unwrap();
        let agy = Agy { gemini: dir.0.clone(), credentials: FakeCredentials::default() };
        let json = br#"{"token":{"access_token":"b64a","refresh_token":"b64r","token_type":"Bearer","expiry":"2027-01-01T00:00:00Z"},"id_token_email":"b64@example.com"}"#;
        let encoded = format!("go-keyring-base64:{}\0", b64_encode(json));
        agy.credentials.write(UNIFIED.0, UNIFIED.1, encoded.as_bytes()).unwrap();

        let snap = agy.capture_optional().unwrap().unwrap();
        assert!(matches!(snap, Snapshot::Agy { source: AgySource::Unified, possibly_stale: false, .. }));
        assert_eq!(agy.identity(&snap).label.as_deref(), Some("b64@example.com"));
    }

    #[test]
    fn captures_unified_without_id_token_using_id_token_email_and_equivalent_fields() {
        let dir = TestDir::new();
        std::fs::write(dir.0.join("antigravity-unified-session"), []).unwrap();
        let agy = Agy { gemini: dir.0.clone(), credentials: FakeCredentials::default() };

        for raw in [
            br#"{"token":{"access_token":"a","refresh_token":"r","token_type":"Bearer","expiry":"2027-01-01T00:00:00Z"},"id_token_email":"one@example.com"}"#.to_vec(),
            br#"{"token":{"access_token":"a","refresh_token":"r","token_type":"Bearer","expiry":"2027-01-01T00:00:00Z","id_token_email":"two@example.com"}}"#.to_vec(),
            br#"{"token":{"access_token":"a","refresh_token":"r","token_type":"Bearer","expiry":"2027-01-01T00:00:00Z"},"user_email":"three@example.com"}"#.to_vec(),
        ] {
            agy.credentials.write(UNIFIED.0, UNIFIED.1, &raw).unwrap();
            let snap = agy.capture_optional().unwrap().unwrap();
            let id = agy.identity(&snap);
            assert!(id.key.is_none());
            assert!(id.label.as_deref().and_then(email_in).is_some());
        }
    }

    #[test]
    fn apply_unified_replaces_tokens_and_id_fields_preserving_other_fields_and_updates_existing_backup_files() {
        let dir = TestDir::new();
        let cli_dir = dir.0.join("antigravity-cli");
        std::fs::create_dir(&cli_dir).unwrap();
        let existing_backup = dir.0.join("jetski-standalone-oauth-token");
        let missing_backup = cli_dir.join("antigravity-oauth-token");
        std::fs::write(&existing_backup, b"old-backup").unwrap();

        let agy = Agy { gemini: dir.0.clone(), credentials: FakeCredentials::default() };
        let live_unified = br#"{"token":{"access_token":"old_a","refresh_token":"old_r","token_type":"Bearer","expiry":"2026-01-01T00:00:00Z","extra_tok":"keep_tok"},"id_token":"old.jwt.sig","id_token_email":"old@example.com","auth_method":"enterprise","extra_root":{"nested":42}}"#;
        agy.credentials.write(UNIFIED.0, UNIFIED.1, live_unified).unwrap();

        let profile_b = br#"{"token":{"access_token":"new_a","refresh_token":"new_r","token_type":"Bearer","expiry":"2028-01-01T00:00:00Z"},"id_token_email":"new@example.com","auth_method":"consumer"}"#;
        let snap_b = Snapshot::Agy {
            primary: profile_b.to_vec(),
            unified: Some(profile_b.to_vec()),
            source: AgySource::Unified,
            possibly_stale: false,
        };
        let mut tx = Transaction::default();
        agy.apply(&snap_b, &mut tx).unwrap();
        tx.commit().unwrap();

        let written = agy.credentials.read(UNIFIED.0).unwrap().unwrap();
        let val = parse(&written).unwrap();
        assert_eq!(val["token"]["access_token"], "new_a");
        assert_eq!(val["token"]["refresh_token"], "new_r");
        assert_eq!(val["token"]["expiry"], "2028-01-01T00:00:00Z");
        assert_eq!(val["token"]["extra_tok"], "keep_tok");
        assert_eq!(val["auth_method"], "enterprise");
        assert_eq!(val["extra_root"]["nested"], 42);
        assert!(val.get("id_token").is_none());
        assert_eq!(val["id_token_email"], "new@example.com");
        assert!(agy.credentials.read(PRIMARY.0).unwrap().is_none());
        assert!(dir.0.join("antigravity-unified-session").is_file());
        assert_eq!(std::fs::read(&existing_backup).unwrap(), written);
        assert!(!missing_backup.exists());
    }

    #[test]
    fn apply_unified_rolls_back_on_write_or_verify_failure() {
        let dir = TestDir::new();
        std::fs::write(dir.0.join("antigravity-unified-session"), []).unwrap();
        let backup_path = dir.0.join("jetski-standalone-oauth-token");
        std::fs::write(&backup_path, b"original-backup").unwrap();

        let agy = Agy { gemini: dir.0.clone(), credentials: FakeCredentials::default() };
        let initial = br#"{"token":{"access_token":"orig_a","refresh_token":"orig_r","token_type":"Bearer","expiry":"2027-01-01T00:00:00Z"},"id_token_email":"a@example.com","extra":"keep"}"#;
        agy.credentials.write(UNIFIED.0, UNIFIED.1, initial).unwrap();

        let next_payload = br#"{"token":{"access_token":"next_a","refresh_token":"next_r","token_type":"Bearer","expiry":"2028-01-01T00:00:00Z"},"id_token_email":"b@example.com"}"#;
        let snap = Snapshot::Agy {
            primary: next_payload.to_vec(),
            unified: Some(next_payload.to_vec()),
            source: AgySource::Unified,
            possibly_stale: false,
        };

        // Case 1: write failure
        let mut tx = Transaction::default();
        agy.apply(&snap, &mut tx).unwrap();
        agy.credentials.fail_write.set(true);
        assert!(tx.commit().is_err());
        assert_eq!(agy.credentials.read(UNIFIED.0).unwrap().as_deref(), Some(initial.as_slice()));
        assert_eq!(std::fs::read(&backup_path).unwrap(), b"original-backup");

        // Case 2: read-back verification mismatch triggers rollback
        agy.credentials.fail_write.set(false);
        agy.credentials.corrupt_verify_once.set(true);
        let mut tx2 = Transaction::default();
        agy.apply(&snap, &mut tx2).unwrap();
        assert!(tx2.commit().is_err());
        assert_eq!(agy.credentials.read(UNIFIED.0).unwrap().as_deref(), Some(initial.as_slice()));
        assert_eq!(std::fs::read(&backup_path).unwrap(), b"original-backup");
    }

    #[test]
    fn deserializes_legacy_agy_snapshot_without_source_field() {
        let old_json = serde_json::json!({
            "Agy": {
                "primary": FIXTURE.to_vec(),
                "unified": null
            }
        });
        let snap: Snapshot = serde_json::from_value(old_json).unwrap();
        assert!(matches!(
            snap,
            Snapshot::Agy { source: AgySource::Legacy, possibly_stale: false, .. }
        ));
    }
}
