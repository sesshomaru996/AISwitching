use crate::{AppPaths, i18n::t};
use std::{fs, io::{self, Write}, path::Path};

pub fn run(paths: &AppPaths) {
    // Release builds use the Windows GUI subsystem. Preserve redirected stdout.
    use std::os::windows::io::AsRawHandle;
    if io::stdout().as_raw_handle().is_null() {
        #[link(name = "kernel32")]
        unsafe extern "system" {
            fn AttachConsole(process_id: u32) -> i32;
        }
        unsafe { AttachConsole(u32::MAX); }
    }
    let _ = report(paths, &mut io::stdout().lock());
}

fn metadata(path: &Path) -> String {
    match fs::symlink_metadata(path) {
        Ok(m) if m.is_file() => {
            let modified = m.modified().map(|time| chrono::DateTime::<chrono::Utc>::from(time).to_rfc3339())
                .unwrap_or_else(|_| "?".into());
            format!("{} B, mtime={modified}", m.len())
        }
        Ok(_) => t("diagnose.not_file").into(),
        Err(e) if e.kind() == io::ErrorKind::NotFound => t("diagnose.missing").into(),
        Err(e) if e.kind() == io::ErrorKind::PermissionDenied => t("diagnose.denied").into(),
        Err(_) => t("diagnose.error").into(),
    }
}

fn report(paths: &AppPaths, out: &mut impl Write) -> io::Result<()> {
    writeln!(out, "{}", t("diagnose.scope"))?;
    for (tool, base, files) in [
        ("Codex", &paths.codex_home, &["auth.json", "config.toml"][..]),
        ("Claude", &paths.claude_config, &[".credentials.json", "settings.json"][..]),
        ("agy", &paths.gemini_dir, &["antigravity-unified-session", "jetski-standalone-oauth-token", "antigravity-cli/antigravity-oauth-token"][..]),
    ] {
        writeln!(out, "{tool}:")?;
        for file in files {
            writeln!(out, "  {file}: {}", metadata(&base.join(file)))?;
        }
    }
    writeln!(out, "{}", t("diagnose.marker"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fsutil::TestDir;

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
        report(&paths, &mut bytes).unwrap();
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
}
