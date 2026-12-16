use crate::{providers::ProviderId, sessions, settings::RemoteSettings};
use std::path::{Path, PathBuf};

#[derive(Debug, PartialEq, Eq)]
pub struct Invocation {
    pub args: Vec<String>,
    pub stdin: Option<String>,
}

pub fn build_args(tool: ProviderId, id: Option<&str>, text: &str, settings: &RemoteSettings) -> Result<Invocation, &'static str> {
    if text.contains('\0') { return Err("prompt contains NUL"); }
    if let Some(id) = id {
        // All three providers use the existing shared session ID character rules.
        if sessions::resume_command(ProviderId::Claude, id).is_none() || id != id.trim() {
            return Err("invalid session id");
        }
    }
    let mut args: Vec<String> = Vec::new();
    let stdin = match tool {
        ProviderId::Claude => {
            if !["default", "acceptEdits", "plan", "bypassPermissions"].contains(&settings.claude_permission_mode.as_str()) {
                return Err("invalid Claude permission mode");
            }
            args.push("-p".into());
            if let Some(id) = id { args.extend(["--resume".into(), id.into()]); }
            // The installed CLI has no `default` mode; omitting the flag uses its default.
            if settings.claude_permission_mode != "default" {
                args.extend(["--permission-mode".into(), settings.claude_permission_mode.clone()]);
            }
            Some(text.into())
        }
        ProviderId::Codex => {
            if !["read-only", "workspace-write", "danger-full-access"].contains(&settings.codex_sandbox.as_str()) {
                return Err("invalid Codex sandbox");
            }
            args.extend(["exec".into(), "-s".into(), settings.codex_sandbox.clone()]);
            if let Some(id) = id { args.extend(["resume".into(), id.into()]); }
            args.extend(["--skip-git-repo-check".into(), "-".into()]);
            Some(text.into())
        }
        ProviderId::Agy => {
            if !["accept-edits", "auto", "plan"].contains(&settings.agy_mode.as_str()) {
                return Err("invalid agy mode");
            }
            args.push("-p".into());
            if let Some(id) = id { args.extend(["--conversation".into(), id.into()]); }
            args.extend(["--mode".into(), settings.agy_mode.clone(), text.into()]);
            None
        }
    };
    Ok(Invocation { args, stdin })
}

pub fn validate_cwd(path: &Path, allowed_roots: &[String]) -> std::io::Result<PathBuf> {
    let path = path.canonicalize()?;
    if !path.is_dir() { return Err(std::io::Error::new(std::io::ErrorKind::InvalidInput, "not a directory")); }
    if !allowed_roots.is_empty() && !allowed_roots.iter().any(|root| {
        Path::new(root).canonicalize().is_ok_and(|root| path.starts_with(root))
    }) {
        return Err(std::io::Error::new(std::io::ErrorKind::PermissionDenied, "directory outside allowed roots"));
    }
    Ok(path)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn builds_new_and_resume_arguments_without_shell_interpolation() {
        let mut settings = RemoteSettings::default();
        for tool in [ProviderId::Claude, ProviderId::Codex, ProviderId::Agy] {
            for id in [None, Some("abc-123")] {
                let cmd = build_args(tool, id, "hello & echo x", &settings).unwrap();
                if tool != ProviderId::Agy {
                    assert!(!cmd.args.iter().any(|arg| arg.contains("hello")));
                    assert_eq!(cmd.stdin.as_deref(), Some("hello & echo x"));
                }
                assert_eq!(cmd.args.iter().any(|arg| arg == "abc-123"), id.is_some());
            }
            assert!(build_args(tool, Some("-bad"), "x", &settings).is_err());
            assert!(build_args(tool, None, "x\0y", &settings).is_err());
        }
        settings.claude_permission_mode = "default".into();
        assert!(!build_args(ProviderId::Claude, None, "x", &settings).unwrap().args.contains(&"--permission-mode".into()));
        settings.codex_sandbox = "bad".into();
        assert!(build_args(ProviderId::Codex, None, "x", &settings).is_err());
    }

    #[test]
    fn validates_canonical_directory_and_roots() {
        let dir = crate::fsutil::TestDir::new();
        let path = dir.0.as_path();
        assert!(validate_cwd(path, &[]).is_ok());
        assert!(validate_cwd(path, &[path.to_string_lossy().into_owned()]).is_ok());
        assert!(validate_cwd(path, &[path.join("nonexistent").to_string_lossy().into_owned()]).is_err());
    }
}
