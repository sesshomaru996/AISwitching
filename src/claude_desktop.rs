//! Read-only facts Claude Desktop leaves on disk. Its sign-in tokens are encrypted for its own use and never touched.
use crate::{fsutil, login::CliSearchEnv, providers::{parse, token}};
use chrono::{DateTime, Utc};
use serde_json::Value;
use std::{fs, path::{Path, PathBuf}};

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Info {
    pub account: Option<String>,
    pub usage: Option<Usage>,
}

/// Percent used, as last recorded by Claude Desktop.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Usage {
    pub at: DateTime<Utc>,
    pub five_hour: f64,
    pub weekly: f64,
}

/// `None` when Claude Desktop is not installed. `global` is Claude Code's account file, which Desktop also fills in.
pub fn detect(env: &CliSearchEnv, global: &Path) -> Option<Info> {
    let data = data_dir(env)?;
    let read = |path: &Path| fsutil::read(path).ok().flatten().and_then(|bytes| parse(&bytes).ok()).unwrap_or_default();
    let config = read(&data.join("config.json"));
    let account = read(global)["oauthAccount"].clone();
    // The account file may belong to a separate Claude Code login.
    if token(&account["accountUuid"]).is_none() || account["accountUuid"] != config["lastKnownAccountUuid"] {
        return Some(Info::default());
    }
    let label: Vec<_> = ["emailAddress", "organizationName"].iter().filter_map(|key| token(&account[*key])).collect();
    Some(Info {
        account: (!label.is_empty()).then(|| label.join(" · ")),
        usage: usage(&read(&data.join("plan-usage-history.json")), &account["organizationUuid"]),
    })
}

fn data_dir(env: &CliSearchEnv) -> Option<PathBuf> {
    let local = env.local_appdata.as_ref()?;
    // The Store package keeps its AppData in a private folder that other programs only see here.
    let package = fs::read_dir(local.join("Packages")).into_iter().flatten().flatten()
        .filter(|entry| {
            let name = entry.file_name().to_string_lossy().to_ascii_lowercase();
            name.starts_with("claude_") || name.starts_with("anthropicpbc.claude_")
        })
        .map(|entry| entry.path().join("LocalCache").join("Roaming").join("Claude"))
        .find(|path| path.is_dir());
    package.or_else(|| {
        local.join("AnthropicClaude").join("claude.exe").is_file()
            .then(|| env.appdata.as_ref().map(|dir| dir.join("Claude")))?
    })
}

fn usage(history: &Value, org: &Value) -> Option<Usage> {
    token(org)?;
    let last = history["samples"].as_array()?.iter()
        .filter(|sample| sample["org"] == *org)
        .max_by_key(|sample| sample["t"].as_i64())?;
    Some(Usage {
        at: DateTime::from_timestamp_millis(last["t"].as_i64()?)?,
        five_hour: last["u"]["fh"].as_f64()?,
        weekly: last["u"]["sd"].as_f64()?,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fsutil::TestDir;

    #[test]
    fn reads_store_desktop_account_and_latest_usage() {
        let root = TestDir::new();
        let env = CliSearchEnv {
            local_appdata: Some(root.0.join("local")), appdata: Some(root.0.join("roaming")), ..Default::default()
        };
        let global = root.0.join(".claude.json");
        assert_eq!(detect(&env, &global), None);

        let data = root.0.join("local/Packages/AnthropicPBC.Claude_test/LocalCache/Roaming/Claude");
        fs::create_dir_all(&data).unwrap();
        assert_eq!(detect(&env, &global), Some(Info::default()));

        fs::write(data.join("config.json"), br#"{"lastKnownAccountUuid":"a","oauth:tokenCache":"sealed"}"#).unwrap();
        fs::write(&global, br#"{"oauthAccount":{"accountUuid":"a","organizationUuid":"o","emailAddress":"dev@example.com","organizationName":"Org"}}"#).unwrap();
        fs::write(data.join("plan-usage-history.json"), br#"{"version":2,"samples":[
            {"t":1000,"org":"o","u":{"fh":1,"sd":2}},{"t":3000,"org":"o","u":{"fh":10,"sd":27}},{"t":9000,"org":"x","u":{"fh":99,"sd":99}}]}"#).unwrap();
        let info = detect(&env, &global).unwrap();
        assert_eq!(info.account.as_deref(), Some("dev@example.com · Org"));
        assert_eq!(info.usage, Some(Usage { at: DateTime::from_timestamp(3, 0).unwrap(), five_hour: 10., weekly: 27. }));

        // A different Claude Code login is not reported as Desktop's account.
        fs::write(data.join("config.json"), br#"{"lastKnownAccountUuid":"b"}"#).unwrap();
        assert_eq!(detect(&env, &global), Some(Info::default()));
    }

    #[test]
    fn finds_classic_installer() {
        let root = TestDir::new();
        let env = CliSearchEnv {
            local_appdata: Some(root.0.join("local")), appdata: Some(root.0.join("roaming")), ..Default::default()
        };
        fs::create_dir_all(root.0.join("local/AnthropicClaude")).unwrap();
        assert_eq!(data_dir(&env), None);
        fs::write(root.0.join("local/AnthropicClaude/claude.exe"), b"").unwrap();
        assert_eq!(data_dir(&env), Some(root.0.join("roaming/Claude")));
    }
}
