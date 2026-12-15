use chrono::{DateTime, Local, Utc};
use std::collections::VecDeque;

pub const MAX_LOG_LINES: usize = 200;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LogLevel {
    Info,
    Success,
    Warn,
    Error,
}

impl LogLevel {
    pub fn tag(self) -> &'static str {
        match self {
            Self::Info => crate::i18n::t("log.info"),
            Self::Success => crate::i18n::t("log.ok"),
            Self::Warn => crate::i18n::t("log.warn"),
            Self::Error => crate::i18n::t("log.err"),
        }
    }
}

#[derive(Clone, Debug)]
pub struct LogEntry {
    pub timestamp: DateTime<Utc>,
    pub level: LogLevel,
    pub message: String,
}

#[derive(Clone, Debug)]
pub struct LogBuffer {
    entries: VecDeque<LogEntry>,
    max_lines: usize,
}

impl Default for LogBuffer {
    fn default() -> Self {
        Self::with_capacity(MAX_LOG_LINES)
    }
}

impl LogBuffer {
    pub fn with_capacity(max_lines: usize) -> Self {
        Self {
            entries: VecDeque::with_capacity(max_lines),
            max_lines: max_lines.max(1),
        }
    }

    pub fn push(&mut self, level: LogLevel, message: &str) {
        let now = Utc::now();
        for raw_line in message.lines() {
            let trimmed = raw_line.trim_end();
            if trimmed.is_empty() {
                continue;
            }
            if self.entries.len() >= self.max_lines {
                self.entries.pop_front();
            }
            self.entries.push_back(LogEntry {
                timestamp: now,
                level,
                message: mask_secrets(trimmed),
            });
        }
    }

    pub fn entries(&self) -> &VecDeque<LogEntry> {
        &self.entries
    }

    pub fn len(&self) -> usize {
        self.entries.len()
    }

    pub fn clear(&mut self) {
        self.entries.clear();
    }

    pub fn format_all_local(&self) -> String {
        let mut out = String::new();
        for entry in &self.entries {
            let ts = entry.timestamp.with_timezone(&Local).format("%H:%M:%S");
            out.push_str(&format!("[{ts}] [{}] {}\n", entry.level.tag(), entry.message));
        }
        out
    }
}

const SENSITIVE_KEYS: [&str; 24] = [
    "access_token",
    "refresh_token",
    "id_token",
    "accesstoken",
    "refreshtoken",
    "openai_api_key",
    "anthropic_auth_token",
    "anthropic_api_key",
    "api_key",
    "auth_token",
    "passphrase",
    "password",
    "client_secret",
    "csrf_token",
    "csrftoken",
    "secret_key",
    "private_key",
    "apikey",
    "api-key",
    "x-api-key",
    "session_token",
    "bearer_token",
    "access-token",
    "refresh-token",
];

const SECRET_PREFIXES: [&str; 17] = [
    "sk-ant-",
    "sk-proj-",
    "sk_live_",
    "sk_test_",
    "sk-",
    "ya29.",
    "1//",
    "github_pat_",
    "ghp_",
    "gho_",
    "ghu_",
    "ghs_",
    "xoxb-",
    "xoxp-",
    "AIza",
    "AKIA",
    "glpat-",
];

/// Masks tokens, JWTs, Bearer secrets, API keys, and sensitive key/value pairs.
pub fn mask_secrets(input: &str) -> String {
    let step1 = mask_sensitive_kv(input);
    let step2 = mask_bearer(&step1);
    let step3 = mask_jwts(&step2);
    mask_prefixed_tokens(&step3)
}

fn is_b64url_char(b: u8) -> bool {
    b.is_ascii_alphanumeric() || b == b'-' || b == b'_'
}

fn is_token_char(b: u8) -> bool {
    !b.is_ascii_whitespace()
        && !matches!(b, b'"' | b'\'' | b',' | b'}' | b']' | b')' | b';' | b'<')
}

fn mask_jwts(input: &str) -> String {
    let bytes = input.as_bytes();
    let mut out = String::with_capacity(input.len());
    let mut i = 0;
    while i < bytes.len() {
        if input[i..].starts_with("eyJ")
            && (i == 0 || !is_b64url_char(bytes[i - 1]))
        {
            if let Some((end, ok)) = parse_jwt_span(&input[i..]) {
                if ok {
                    out.push_str("[JWT_MASKED]");
                    i += end;
                    continue;
                }
            }
        }
        let ch = input[i..].chars().next().unwrap();
        out.push(ch);
        i += ch.len_utf8();
    }
    out
}

fn parse_jwt_span(s: &str) -> Option<(usize, bool)> {
    let bytes = s.as_bytes();
    let mut dots = [0usize; 2];
    let mut dot_count = 0usize;
    let mut end = 0usize;
    while end < bytes.len() {
        let b = bytes[end];
        if b == b'.' {
            if dot_count < 2 {
                dots[dot_count] = end;
            }
            dot_count += 1;
            if dot_count > 2 {
                break;
            }
            end += 1;
        } else if is_b64url_char(b) {
            end += 1;
        } else {
            break;
        }
    }
    if dot_count != 2 {
        return None;
    }
    let header_len = dots[0];
    let payload_len = dots[1].saturating_sub(dots[0] + 1);
    let sig_len = end.saturating_sub(dots[1] + 1);
    let valid = header_len >= 4 && payload_len >= 8 && sig_len >= 1;
    Some((end, valid))
}

fn mask_bearer(input: &str) -> String {
    let bytes = input.as_bytes();
    let mut out = String::with_capacity(input.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes.len() - i >= 7
            && bytes[i..i + 6].eq_ignore_ascii_case(b"bearer")
            && bytes[i + 6].is_ascii_whitespace()
            && (i == 0 || !bytes[i - 1].is_ascii_alphanumeric())
        {
            out.push_str(&input[i..i + 6]);
            let mut j = i + 6;
            while j < bytes.len() && bytes[j].is_ascii_whitespace() {
                out.push(bytes[j] as char);
                j += 1;
            }
            let tok_start = j;
            while j < bytes.len() && is_token_char(bytes[j]) {
                j += 1;
            }
            if j > tok_start {
                out.push_str("[MASKED]");
                i = j;
                continue;
            }
        }
        let ch = input[i..].chars().next().unwrap();
        out.push(ch);
        i += ch.len_utf8();
    }
    out
}

fn mask_prefixed_tokens(input: &str) -> String {
    let bytes = input.as_bytes();
    let mut out = String::with_capacity(input.len());
    let mut i = 0;
    while i < bytes.len() {
        let mut matched = false;
        let boundary_ok = i == 0
            || !bytes[i - 1].is_ascii_alphanumeric() && bytes[i - 1] != b'_' && bytes[i - 1] != b'-';
        if boundary_ok {
            for prefix in SECRET_PREFIXES {
                if input[i..].starts_with(prefix) {
                    let mut j = i + prefix.len();
                    while j < bytes.len() && is_token_char(bytes[j]) {
                        j += 1;
                    }
                    let min_len = if prefix.starts_with("sk-") { 10 } else { 14 };
                    if j - i >= min_len {
                        out.push_str("[MASKED]");
                        i = j;
                        matched = true;
                        break;
                    }
                }
            }
        }
        if matched {
            continue;
        }
        let ch = input[i..].chars().next().unwrap();
        out.push(ch);
        i += ch.len_utf8();
    }
    out
}

fn mask_sensitive_kv(input: &str) -> String {
    let bytes = input.as_bytes();
    let mut out = String::with_capacity(input.len());
    let mut i = 0;

    while i < bytes.len() {
        if let Some((after_sep, is_quoted, quote_char)) = match_sensitive_key_at(input, i) {
            if is_quoted {
                // Copy key + sep + opening quote
                out.push_str(&input[i..after_sep]);
                out.push(quote_char);
                let mut j = after_sep + 1;
                let mut escaped = false;
                while j < bytes.len() {
                    let b = bytes[j];
                    if escaped {
                        escaped = false;
                        j += 1;
                        continue;
                    }
                    if b == b'\\' {
                        escaped = true;
                        j += 1;
                        continue;
                    }
                    if b == quote_char as u8 {
                        break;
                    }
                    j += 1;
                }
                if j > after_sep + 1 {
                    out.push_str("[MASKED]");
                }
                if j < bytes.len() && bytes[j] == quote_char as u8 {
                    out.push(quote_char);
                    i = j + 1;
                } else {
                    i = j;
                }
                continue;
            } else {
                out.push_str(&input[i..after_sep]);
                let mut j = after_sep;
                while j < bytes.len() && is_token_char(bytes[j]) {
                    j += 1;
                }
                if j > after_sep {
                    out.push_str("[MASKED]");
                }
                i = j;
                continue;
            }
        }

        let ch = input[i..].chars().next().unwrap();
        out.push(ch);
        i += ch.len_utf8();
    }

    out
}

fn match_sensitive_key_at(input: &str, pos: usize) -> Option<(usize, bool, char)> {
    let bytes = input.as_bytes();
    let mut k_start = pos;
    let mut key_quoted = false;
    let mut key_quote = b'"';
    if bytes[pos] == b'"' || bytes[pos] == b'\'' {
        key_quoted = true;
        key_quote = bytes[pos];
        k_start += 1;
    } else if pos > 0 && (bytes[pos - 1].is_ascii_alphanumeric() || bytes[pos - 1] == b'_') {
        return None;
    }

    let rest = &input[k_start..];
    let matched_key = SENSITIVE_KEYS.iter().find(|key| {
        rest.len() >= key.len() && rest.as_bytes()[..key.len()].eq_ignore_ascii_case(key.as_bytes())
    })?;

    let mut idx = k_start + matched_key.len();
    if key_quoted {
        if idx >= bytes.len() || bytes[idx] != key_quote {
            return None;
        }
        idx += 1;
    } else if idx < bytes.len() && (bytes[idx].is_ascii_alphanumeric() || bytes[idx] == b'_') {
        return None;
    }

    while idx < bytes.len() && bytes[idx] == b' ' {
        idx += 1;
    }
    if idx >= bytes.len() || (bytes[idx] != b':' && bytes[idx] != b'=') {
        return None;
    }
    idx += 1;
    while idx < bytes.len() && bytes[idx] == b' ' {
        idx += 1;
    }
    if idx >= bytes.len() {
        return None;
    }
    if bytes[idx] == b'"' || bytes[idx] == b'\'' {
        Some((idx, true, bytes[idx] as char))
    } else if is_token_char(bytes[idx]) {
        Some((idx, false, '"'))
    } else {
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn masks_jwts_bearer_api_keys_and_json_tokens() {
        let jwt_sample = "eyJhbGciOiJSUzI1NiJ9.eyJlbWFpbCI6ImRldkBleGFtcGxlLmNvbSJ9.signature123";
        let raw = format!(
            "Authorization: Bearer tok-secret-999 jwt={jwt_sample} key=sk-proj-abcdefghijklmnop {{\"refresh_token\":\"rt_very_secret\",\"OPENAI_API_KEY\":\"sk-1234567890abcdef\"}}"
        );
        let masked = mask_secrets(&raw);
        assert!(!masked.contains("tok-secret-999"), "{masked}");
        assert!(!masked.contains("eyJhbGciOiJSUzI1NiJ9"), "{masked}");
        assert!(!masked.contains("sk-proj-abcdefghijklmnop"), "{masked}");
        assert!(!masked.contains("rt_very_secret"), "{masked}");
        assert!(!masked.contains("sk-1234567890abcdef"), "{masked}");
        assert!(masked.contains("Bearer [MASKED]"), "{masked}");
        assert!(masked.contains("[JWT_MASKED]"), "{masked}");
        assert!(masked.contains("[MASKED]"), "{masked}");
    }

    #[test]
    fn preserves_normal_messages_and_device_codes() {
        let msg = "Switched Codex to \"dev@example.com\". Device code: ABCD-1234 at https://auth.openai.com/codex/device";
        assert_eq!(mask_secrets(msg), msg);
    }

    #[test]
    fn ring_buffer_caps_at_200_lines_and_masks_entries() {
        let mut buf = LogBuffer::default();
        for i in 0..250 {
            buf.push(
                LogLevel::Info,
                &format!("Line {i} Bearer secret-token-{i}"),
            );
        }
        assert_eq!(buf.len(), MAX_LOG_LINES);
        assert!(buf.entries().front().unwrap().message.contains("Line 50"));
        assert!(buf.entries().back().unwrap().message.contains("Line 249"));
        let rendered = buf.format_all_local();
        assert!(!rendered.contains("secret-token"));
        assert!(rendered.contains("[MASKED]"));
    }
}
