use crate::{
    AppPaths,
    i18n::t,
    logs::mask_secrets,
    providers::{Agy, Claude, Codex, Provider, Snapshot, agy, profile_info},
    wincred::{Credentials, WindowsCredentials},
};
use std::{fs, io::{self, Write}, path::Path};

pub(crate) fn attach_console() {
    // Release builds use the Windows GUI subsystem. Preserve redirected stdout.
    use std::os::windows::io::AsRawHandle;
    if io::stdout().as_raw_handle().is_null() {
        #[link(name = "kernel32")]
        unsafe extern "system" {
            fn AttachConsole(process_id: u32) -> i32;
        }
        unsafe { AttachConsole(u32::MAX); }
    }
}

pub fn run(paths: &AppPaths) {
    attach_console();
    let _ = report_with(paths, &WindowsCredentials, &mut io::stdout().lock());
}

pub fn redact_email(email: &str) -> String {
    let Some((local, domain)) = email.split_once('@') else {
        return "***".into();
    };
    let first = local.chars().next().map(|c| c.to_string()).unwrap_or_default();
    format!("{first}***@{domain}")
}

fn metadata(path: &Path) -> String {
    match fs::symlink_metadata(path) {
        Ok(m) if m.is_file() => {
            let modified = m.modified().map(|time| chrono::DateTime::<chrono::Utc>::from(time).to_rfc3339())
                .unwrap_or_else(|_| "?".into());
            format!("{} B, mtime={modified}", crate::numbers::integer(m.len()))
        }
        Ok(_) => t("diagnose.not_file").into(),
        Err(e) if e.kind() == io::ErrorKind::NotFound => t("diagnose.missing").into(),
        Err(e) if e.kind() == io::ErrorKind::PermissionDenied => t("diagnose.denied").into(),
        Err(_) => t("diagnose.error").into(),
    }
}

fn cred_metadata(creds: &impl Credentials, target: &str) -> String {
    match creds.read(target) {
        Ok(Some(bytes)) => format!("{} B", crate::numbers::integer(bytes.len())),
        Ok(None) => t("diagnose.missing").into(),
        Err(err) => tr!("diagnose.cred_error", error = mask_secrets(&format!("{err:#}"))),
    }
}

fn snapshot_source(snap: &Snapshot) -> String {
    match snap {
        Snapshot::Agy { source, possibly_stale, .. } => {
            if *possibly_stale {
                tr!("diagnose.stale_source", source = source.as_str())
            } else {
                source.as_str().into()
            }
        }
        _ => profile_info(snap).auth_kind,
    }
}

fn write_provider_status(provider: &dyn Provider, out: &mut impl Write) -> io::Result<()> {
    match provider.capture_optional() {
        Ok(Some(snap)) => {
            let source = snapshot_source(&snap);
            let info = profile_info(&snap);
            let id = provider.identity(&snap);
            let email = info
                .email
                .as_deref()
                .and_then(agy::email_in)
                .or_else(|| id.label.as_deref().and_then(agy::email_in))
                .map(redact_email)
                .unwrap_or_else(|| t("diagnose.none").into());
            writeln!(out, "  {}", tr!("diagnose.source", value = source))?;
            writeln!(out, "  {}", tr!("diagnose.parse", value = t("diagnose.ok")))?;
            writeln!(out, "  {}", tr!("diagnose.email", value = email))?;
        }
        Ok(None) => {
            writeln!(out, "  {}", tr!("diagnose.source", value = t("diagnose.none")))?;
            writeln!(out, "  {}", tr!("diagnose.parse", value = t("diagnose.missing")))?;
            writeln!(out, "  {}", tr!("diagnose.email", value = t("diagnose.none")))?;
        }
        Err(err) => {
            let reason = mask_secrets(&format!("{err:#}"));
            writeln!(out, "  {}", tr!("diagnose.source", value = t("diagnose.none")))?;
            writeln!(out, "  {}", tr!("diagnose.parse", value = tr!("diagnose.parse_error", reason = reason)))?;
            writeln!(out, "  {}", tr!("diagnose.email", value = t("diagnose.none")))?;
        }
    }
    Ok(())
}

pub fn report_with(paths: &AppPaths, creds: &impl Credentials, out: &mut impl Write) -> io::Result<()> {
    writeln!(out, "{}", t("diagnose.scope"))?;
    let codex = Codex(paths.codex_home.clone());
    let claude = Claude {
        config: paths.claude_config.clone(),
        home: paths.user_home.clone(),
    };
    let agy = Agy {
        gemini: paths.gemini_dir.clone(),
        credentials: creds,
    };
    let providers: [(&str, &Path, &[&str], &dyn Provider); 3] = [
        ("Codex", &paths.codex_home, &["auth.json", "config.toml"], &codex),
        ("Claude", &paths.claude_config, &[".credentials.json", "settings.json"], &claude),
        ("Antigravity", &paths.gemini_dir, &["antigravity-unified-session", "jetski-standalone-oauth-token", "antigravity-cli/antigravity-oauth-token"], &agy),
    ];

    for (tool, base, files, provider) in providers {
        writeln!(out, "{tool}:")?;
        for file in files {
            writeln!(out, "  {file}: {}", metadata(&base.join(file)))?;
        }
        if tool == "Antigravity" {
            for target in [agy::UNIFIED.0, agy::PRIMARY.0] {
                writeln!(out, "  credential {target}: {}", cred_metadata(creds, target))?;
            }
        }
        write_provider_status(provider, out)?;
    }
    writeln!(out, "{}", t("diagnose.marker"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{fsutil::TestDir, wincred::FakeCredentials};

    #[test]
    fn unified_marker_does_not_expose_fallback_contents() {
        let dir = TestDir::new();
        let paths = AppPaths {
            gemini_dir: dir.0.clone(), codex_home: dir.0.clone(), claude_config: dir.0.clone(),
            user_home: dir.0.clone(), vault_root: dir.0.clone(),
        };
        fs::write(dir.0.join("antigravity-unified-session"), []).unwrap();
        fs::write(dir.0.join("jetski-standalone-oauth-token"), "private@example.test").unwrap();
        let mut bytes = vec![];
        report_with(&paths, &FakeCredentials::default(), &mut bytes).unwrap();
        let text = String::from_utf8(bytes).unwrap();
        assert!(text.contains("antigravity-unified-session: 0 B, mtime="));
        assert!(text.contains("jetski-standalone-oauth-token: 20 B"));
        assert!(!text.contains("private") && !text.contains('@'));
        assert!(!text.contains(&dir.0.to_string_lossy().to_string()));
    }

    #[test]
    fn missing_marker_is_not_an_empty_marker() {
        let dir = TestDir::new();
        assert_eq!(metadata(&dir.0.join("antigravity-unified-session")), t("diagnose.missing"));
        assert_eq!(metadata(&dir.0), t("diagnose.not_file"));
    }

    #[test]
    fn diagnose_reports_unified_source_and_redacted_email_without_tokens() {
        let dir = TestDir::new();
        let paths = AppPaths {
            gemini_dir: dir.0.clone(), codex_home: dir.0.clone(), claude_config: dir.0.clone(),
            user_home: dir.0.clone(), vault_root: dir.0.clone(),
        };
        fs::write(dir.0.join("antigravity-unified-session"), []).unwrap();
        let creds = FakeCredentials::default();
        let payload = br#"{"token":{"access_token":"secret_access_tok","refresh_token":"secret_refresh_tok","token_type":"Bearer","expiry":"2027-01-01T00:00:00Z"},"id_token_email":"alice@gmail.com","auth_method":"consumer"}"#;
        creds.write(agy::UNIFIED.0, agy::UNIFIED.1, payload).unwrap();

        let mut bytes = vec![];
        report_with(&paths, &creds, &mut bytes).unwrap();
        let text = String::from_utf8(bytes).unwrap();
        assert!(text.contains("unified"), "{text}");
        assert!(text.contains("a***@gmail.com"), "{text}");
        assert!(!text.contains("alice@gmail.com"), "{text}");
        assert!(!text.contains("secret_access_tok"), "{text}");
        assert!(!text.contains("secret_refresh_tok"), "{text}");
    }
}
