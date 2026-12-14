mod agy;
mod claude;
mod codex;

pub use agy::Agy;
pub use claude::Claude;
pub use codex::Codex;

use crate::fsutil::Transaction;
use anyhow::{Context, Result, ensure};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use sha2::{Digest, Sha256};
use std::{env, path::PathBuf};

#[derive(Clone, Copy, Debug, Deserialize, Serialize, PartialEq, Eq, PartialOrd, Ord, Hash)]
#[serde(rename_all = "lowercase")]
pub enum ProviderId { Codex, Claude, Agy }

impl ProviderId {
    pub fn slug(self) -> &'static str {
        match self { Self::Codex => "codex", Self::Claude => "claude", Self::Agy => "agy" }
    }
}

#[derive(Clone, Serialize, Deserialize, PartialEq, Debug)]
pub enum Snapshot {
    Codex(Vec<u8>),
    Claude { credentials: Vec<u8>, account: Option<Value> },
    Agy { primary: Vec<u8>, unified: Option<Vec<u8>> },
}

#[derive(Default)]
pub struct Identity {
    pub label: Option<String>,
    pub plan: Option<String>,
    /// Internal comparison only; never stored as public profile metadata.
    pub key: Option<String>,
}

pub struct Status {
    pub installed: bool,
    pub logged_in: bool,
    pub label: Option<String>,
    pub warning: Option<String>,
}

pub trait Provider {
    fn id(&self) -> ProviderId;
    fn display_name(&self) -> &'static str;
    fn capture_optional(&self) -> Result<Option<Snapshot>>;
    fn apply<'a>(&'a self, snapshot: &Snapshot, tx: &mut Transaction<'a>) -> Result<()>;
    fn identity(&self, snapshot: &Snapshot) -> Identity;

    fn capture(&self) -> Result<Snapshot> {
        self.capture_optional()?.context("Chưa có dữ liệu đăng nhập")
    }

    fn detect(&self) -> Status {
        let installed = executable(self.id().slug()).is_some();
        match self.capture_optional() {
            Ok(snapshot) => Status {
                installed, logged_in: snapshot.is_some(),
                label: snapshot.as_ref().and_then(|value| self.identity(value).label),
                warning: None,
            },
            Err(error) => Status {
                installed, logged_in: false, label: None, warning: Some(format!("{error:#}")),
            },
        }
    }
}

pub fn executable(name: &str) -> Option<PathBuf> {
    env::var_os("PATH").into_iter().flat_map(|p| env::split_paths(&p).collect::<Vec<_>>())
        .filter(|dir| dir.is_absolute())
        .flat_map(|dir| ["exe", "cmd", "bat"].map(|ext| dir.join(format!("{name}.{ext}"))))
        .find(|path| path.is_file())
}

pub(crate) fn parse(bytes: &[u8]) -> Result<Value> {
    serde_json::from_slice(bytes).map_err(|_| anyhow::anyhow!("Dữ liệu JSON không hợp lệ"))
}

pub(crate) fn token(value: &Value) -> Option<&str> {
    value.as_str().filter(|s| !s.is_empty())
}

pub(crate) fn fingerprint(prefix: &str, secret: &str) -> String {
    format!("{prefix}:{:x}", Sha256::digest(secret.as_bytes()))
}

pub(crate) fn jwt(token: &str) -> Option<Value> {
    let payload = token.split('.').nth(1)?;
    parse(&decode_base64(payload, true).ok()?).ok()
}

pub(crate) fn decode_base64(input: &str, url: bool) -> Result<Vec<u8>> {
    let data = input.trim_end_matches('=');
    let padding = input.len() - data.len();
    ensure!(padding <= 2 && (padding == 0 || input.len() % 4 == 0) && data.len() % 4 != 1,
        "Mã base64 không hợp lệ");
    let mut output = Vec::with_capacity(data.len() / 4 * 3 + 2);
    let mut carry = 0u16;
    let mut bits = 0;
    for byte in data.bytes() {
        let value = match byte {
            b'A'..=b'Z' => byte - b'A',
            b'a'..=b'z' => byte - b'a' + 26,
            b'0'..=b'9' => byte - b'0' + 52,
            b'-' if url => 62,
            b'_' if url => 63,
            b'+' if !url => 62,
            b'/' if !url => 63,
            _ => anyhow::bail!("Mã base64 không hợp lệ"),
        };
        carry = (carry << 6) | u16::from(value);
        bits += 6;
        if bits >= 8 {
            bits -= 8;
            output.push((carry >> bits) as u8);
            carry &= (1 << bits) - 1;
        }
    }
    ensure!(carry == 0, "Mã base64 không hợp lệ");
    Ok(output)
}

#[cfg(test)]
mod tests {
    #[test]
    fn decodes_jwt_email() {
        let token = "e30.eyJlbWFpbCI6InRlc3RAZXhhbXBsZS5jb20ifQ.signature";
        assert_eq!(super::jwt(token).unwrap()["email"], "test@example.com");
        assert!(super::jwt("bad.token").is_none());
    }
}

