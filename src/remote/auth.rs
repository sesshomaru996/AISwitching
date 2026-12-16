use rand::RngCore;
use std::{collections::HashMap, net::IpAddr, time::{Duration, Instant}};

pub fn generate_token() -> String {
    let mut bytes = [0u8; 32];
    rand::rngs::OsRng.fill_bytes(&mut bytes);
    bytes.iter().map(|byte| format!("{byte:02x}")).collect()
}

pub fn constant_time_eq(left: &str, right: &str) -> bool {
    let left = left.as_bytes();
    let right = right.as_bytes();
    let mut diff = left.len() ^ right.len();
    for i in 0..left.len().max(right.len()) {
        diff |= usize::from(left.get(i).copied().unwrap_or(0) ^ right.get(i).copied().unwrap_or(0));
    }
    diff == 0 && !left.is_empty()
}

pub fn token_from_headers<'a>(authorization: Option<&'a str>, cookie: Option<&'a str>) -> Option<&'a str> {
    authorization.and_then(|value| value.strip_prefix("Bearer "))
        .or_else(|| cookie.and_then(|value| value.split(';').find_map(|part| {
            let (name, value) = part.trim().split_once('=')?;
            (name == "aisw_token").then_some(value)
        })))
}

#[derive(Default)]
pub struct Failures(HashMap<IpAddr, Vec<Instant>>);

impl Failures {
    pub fn record(&mut self, ip: IpAddr, now: Instant) -> bool {
        self.0.retain(|_, failures| {
            failures.retain(|time| now.saturating_duration_since(*time) < Duration::from_secs(60));
            !failures.is_empty()
        });
        let failures = self.0.entry(ip).or_default();
        failures.push(now);
        failures.len() > 5
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tokens_headers_and_throttle() {
        let token = generate_token();
        assert_eq!(token.len(), 64);
        assert!(constant_time_eq(&token, &token));
        assert!(!constant_time_eq(&token, "wrong"));
        assert!(!constant_time_eq("", ""));
        assert_eq!(token_from_headers(Some("Bearer abc"), None), Some("abc"));
        assert_eq!(token_from_headers(None, Some("other=x; aisw_token=abc")), Some("abc"));
        assert_eq!(token_from_headers(None, Some("not_aisw_token=abc")), None);
        let mut failures = Failures::default();
        let now = Instant::now();
        let ip = "127.0.0.1".parse().unwrap();
        for _ in 0..5 { assert!(!failures.record(ip, now)); }
        assert!(failures.record(ip, now));
        assert!(!failures.record(ip, now + Duration::from_secs(60)));
    }
}
