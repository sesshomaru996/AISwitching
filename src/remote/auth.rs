use hmac::{Hmac, Mac};
use rand::{Rng, RngCore};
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

pub const LOGIN_SECONDS: i64 = 30 * 24 * 3600;

fn signature(token: &str, payload: &str) -> String {
    let mut mac = Hmac::<sha2::Sha256>::new_from_slice(token.as_bytes()).expect("HMAC accepts any key length");
    mac.update(b"aiswitching-remote-cookie-v1:");
    mac.update(payload.as_bytes());
    format!("{:x}", mac.finalize().into_bytes())
}

// A paired browser never receives the reusable desktop token. Rotation invalidates all cookies.
pub fn browser_session(token: &str, now: i64) -> String {
    let payload = format!("{}.{}", now + LOGIN_SECONDS, uuid::Uuid::new_v4());
    format!("{payload}.{}", signature(token, &payload))
}

pub fn device_id(session: &str) -> Option<uuid::Uuid> {
    session.split('.').nth(1)?.parse().ok()
}

pub fn authorized(candidate: &str, token: &str, now: i64) -> bool {
    let Some((payload, mac)) = candidate.rsplit_once('.') else { return false; };
    payload.split_once('.').and_then(|(exp, _)| exp.parse::<i64>().ok()).is_some_and(|exp| exp > now)
        && constant_time_eq(mac, &signature(token, payload))
}

pub struct Pairing {
    pub role: super::devices::Role,
    pub code: String,
    pub url: String,
    pub qr: qrcode::QrCode,
    pub expires: Instant,
    attempts: u8,
}

impl Pairing {
    pub fn new(base_url: &str, now: Instant) -> Self {
        let code = format!("{:08}", rand::rngs::OsRng.gen_range(0..100_000_000u32));
        let url = format!("{base_url}login#pair={code}");
        let qr = qrcode::QrCode::new(url.as_bytes()).expect("IP socket URL fits QR capacity");
        Self { code, url, qr, role: Default::default(), expires: now + Duration::from_secs(300), attempts: 5 }
    }

    // Caller holds the server-wide lock: QR, link and PIN all spend the same single use.
    pub fn redeem(slot: &mut Option<Self>, code: &str, now: Instant) -> bool {
        let Some(active) = slot.as_mut() else { return false; };
        active.attempts -= 1;
        let valid = now < active.expires && constant_time_eq(&active.code, code);
        if valid || active.attempts == 0 || now >= active.expires { *slot = None; }
        valid
    }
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
    fn paired_cookie_is_signed_expires_and_rotates() {
        let token = generate_token();
        let cookie = browser_session(&token, 10);
        assert!(!cookie.contains(&token));
        assert!(authorized(&cookie, &token, 11));
        assert!(!authorized(&cookie, &token, 10 + LOGIN_SECONDS));
        assert!(!authorized(&format!("1{cookie}"), &token, 11));
        assert!(!authorized(&cookie, &generate_token(), 11));
    }

    #[test]
    fn pairing_expires_and_limits_guesses() {
        let now = Instant::now();
        let make = || Pairing::new("http://127.0.0.1:8787/", now);
        let mut slot = Some(make());
        let code = slot.as_ref().unwrap().code.clone();
        assert_eq!(code.len(), 8);
        assert!(!Pairing::redeem(&mut slot, &code, now + Duration::from_secs(300)));
        assert!(slot.is_none());
        slot = Some(make());
        for _ in 0..5 { assert!(!Pairing::redeem(&mut slot, "bad", now)); }
        assert!(slot.is_none());
    }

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
