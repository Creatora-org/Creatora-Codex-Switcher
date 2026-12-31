//! Read-only Codex account usage; never refresh or write authentication tokens.
use crate::Result;
use base64::{engine::general_purpose::URL_SAFE_NO_PAD, Engine};
use serde::Deserialize;
use serde_json::Value;
use std::{io::Read, time::{Duration, SystemTime, UNIX_EPOCH}};
use zeroize::Zeroizing;

const ENDPOINT: &str = "https://chatgpt.com/backend-api/wham/usage";
const RESPONSE_LIMIT: u64 = 512 * 1024;

pub struct Credentials {
    token: Zeroizing<String>,
    account_id: String,
}

#[derive(Deserialize)]
struct Auth<'a> {
    #[serde(borrow)]
    tokens: Tokens<'a>,
}
#[derive(Deserialize)]
struct Tokens<'a> {
    access_token: &'a str,
    account_id: Option<&'a str>,
    id_token: Option<&'a str>,
}

impl Credentials {
    pub(crate) fn from_auth(raw: &[u8]) -> Result<Self> {
        let auth: Auth<'_> = serde_json::from_slice(raw).map_err(|_| "Invalid saved login.")?;
        let token = auth.tokens.access_token;
        // Reject values with whitespace/control characters before constructing HTTP headers.
        if token.is_empty() || !token.bytes().all(|b| b.is_ascii_graphic()) {
            return Err("Invalid access token.".into());
        }
        let account_id = auth.tokens.account_id.filter(|s| !s.is_empty()).map(str::to_owned)
            .or_else(|| {
                let payload = auth.tokens.id_token?.split('.').nth(1)?;
                let raw = Zeroizing::new(URL_SAFE_NO_PAD.decode(payload).ok()?);
                let claims: Value = serde_json::from_slice(&raw).ok()?;
                claims.get("https://api.openai.com/auth")?.get("chatgpt_account_id")?.as_str().map(str::to_owned)
            })
            .filter(|s| !s.is_empty() && s.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_'))
            .ok_or("Missing or invalid account ID.")?;
        Ok(Self { token: Zeroizing::new(token.to_owned()), account_id })
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct Window {
    pub remaining: f32,
    pub reset_at: Option<u64>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Snapshot {
    pub five_hour: Option<Window>,
    pub weekly: Option<Window>,
}

fn unix_now() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).unwrap_or_default().as_secs()
}

impl Window {
    pub fn reset_hint(&self) -> String {
        match self.reset_at {
            Some(at) => {
                let minutes = at.saturating_sub(unix_now()).div_ceil(60);
                if minutes == 0 { "Reset due now; refresh usage.".into() }
                else if minutes >= 1440 { format!("Resets in {}d {}h", minutes / 1440, (minutes % 1440) / 60) }
                else { format!("Resets in {}h {}m", minutes / 60, minutes % 60) }
            }
            None => "Reset time not reported.".into(),
        }
    }
}

fn parse_usage(raw: &[u8], now: u64, expected_account: Option<&str>) -> Result<Snapshot> {
    let root: Value = serde_json::from_slice(raw).map_err(|_| "Unexpected Codex usage response.")?;
    if let (Some(expected), Some(actual)) = (expected_account, root.get("account_id").and_then(Value::as_str)) {
        if actual != expected { return Err("Usage response belongs to a different account.".into()); }
    }
    let scope = root.get("rate_limit").or_else(|| root.get("rateLimit")).or_else(|| root.get("rateLimits"))
        .ok_or("Codex did not report main rate limits.")?;
    let mut snapshot = Snapshot { five_hour: None, weekly: None };
    if scope.is_null() { return Ok(snapshot); }
    if !scope.is_object() { return Err("Unexpected Codex rate-limit format.".into()); }
    // Read only the main windows, not code-review or per-model quotas. The actual
    // duration determines the label: some plans report only a weekly window.
    for name in ["primary_window", "secondary_window", "primaryWindow", "secondaryWindow", "primary", "secondary", "five_hour", "weekly"] {
        let Some(window) = scope.get(name).filter(|v| v.is_object()) else { continue; };
        let duration = window.get("limit_window_seconds").or_else(|| window.get("limitWindowSeconds"))
            .and_then(Value::as_u64)
            .or_else(|| window.get("window_minutes").or_else(|| window.get("windowMinutes")).and_then(Value::as_u64).and_then(|v| v.checked_mul(60)))
            .or(match name { "five_hour" => Some(18_000), "weekly" => Some(604_800), _ => None });
        let destination = match duration {
            Some(18_000) => &mut snapshot.five_hour,
            Some(604_800) => &mut snapshot.weekly,
            _ => continue,
        };
        let remaining = window.get("remaining_percent").or_else(|| window.get("remainingPercent"))
            .or_else(|| window.get("percent_left")).and_then(Value::as_f64)
            .or_else(|| window.get("used_percent").or_else(|| window.get("usedPercent")).and_then(Value::as_f64).map(|p| 100.0 - p));
        let Some(remaining) = remaining.filter(|v| v.is_finite()) else { continue; };
        let reset_at = window.get("reset_at").or_else(|| window.get("resetAt")).and_then(Value::as_u64)
            .or_else(|| window.get("reset_after_seconds").or_else(|| window.get("resetAfterSeconds")).and_then(Value::as_u64).and_then(|v| now.checked_add(v)));
        if destination.is_none() {
            *destination = Some(Window { remaining: remaining.clamp(0.0, 100.0) as f32, reset_at });
        }
    }
    Ok(snapshot)
}

pub fn fetch(credentials: Credentials) -> Result<Snapshot> {
    let authorization = Zeroizing::new(format!("Bearer {}", credentials.token.as_str()));
    // A fixed HTTPS destination and no redirects: credentials cannot be
    // forwarded to a URL supplied by a response or by configuration.
    let agent = ureq::AgentBuilder::new().timeout(Duration::from_secs(12)).redirects(0).build();
    let response = match agent.get(ENDPOINT)
        .set("Authorization", authorization.as_str())
        .set("ChatGPT-Account-Id", &credentials.account_id)
        .set("Accept", "application/json")
        .set("User-Agent", concat!("Creatora-Codex-Switch/", env!("CARGO_PKG_VERSION")))
        .call() {
            Ok(response) if (200..300).contains(&response.status()) => response,
            Err(ureq::Error::Status(401 | 403, _)) => return Err("Login required; reopen Codex with this account or sign in again.".into()),
            Err(ureq::Error::Status(429, _)) => return Err("Too many usage requests. Try again later.".into()),
            Err(ureq::Error::Status(code, _)) => return Err(format!("Usage unavailable (HTTP {code}).")),
            Ok(_) => return Err("Unexpected usage redirect.".into()),
            Err(_) => return Err("Could not reach Codex usage service.".into()),
        };
    let mut bytes = Vec::new();
    response.into_reader().take(RESPONSE_LIMIT + 1).read_to_end(&mut bytes)
        .map_err(|_| "Could not read Codex usage response.")?;
    if bytes.len() as u64 > RESPONSE_LIMIT { return Err("Codex usage response is too large.".into()); }
    parse_usage(&bytes, unix_now(), Some(&credentials.account_id))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn actual_duration_not_window_order_determines_quota() {
        let raw = br#"{"rate_limit":{"primary_window":{"used_percent":70,"limit_window_seconds":604800,"reset_at":3000},"secondary_window":{"used_percent":12,"limit_window_seconds":18000,"reset_after_seconds":120}},"additional_rate_limits":[{"primary_window":{"used_percent":99,"limit_window_seconds":18000}}]}"#;
        let result = parse_usage(raw, 1000, None).unwrap();
        assert_eq!(result.five_hour.unwrap(), Window { remaining: 88.0, reset_at: Some(1120) });
        assert_eq!(result.weekly.unwrap().remaining, 30.0);
    }
    #[test]
    fn weekly_only_and_missing_windows_are_not_invented() {
        let result = parse_usage(br#"{"rate_limit":{"primary_window":{"used_percent":100,"limit_window_seconds":604800},"secondary_window":null}}"#, 1000, None).unwrap();
        assert!(result.five_hour.is_none());
        assert_eq!(result.weekly.unwrap().remaining, 0.0);
        assert!(parse_usage(br#"{"rate_limit":null}"#, 0, None).unwrap().weekly.is_none());
        assert!(parse_usage(br#"{"additional_rate_limits":[]}"#, 0, None).is_err());
    }
    #[test]
    fn refuses_mismatched_response_account() {
        assert!(parse_usage(br#"{"account_id":"other-account","rate_limit":null}"#, 0, Some("expected-account")).is_err());
    }
    #[test]
    fn rejects_invalid_headers() {
        assert!(Credentials::from_auth(br#"{"tokens":{"access_token":"fake","account_id":"hello-world"}}"#).is_ok());
        assert!(Credentials::from_auth(br#"{"tokens":{"access_token":"bad token","account_id":"hello-world"}}"#).is_err());
        assert!(Credentials::from_auth(br#"{"tokens":{"access_token":"fake","account_id":"bad account"}}"#).is_err());
    }
}
