use anyhow::Result;
use reqwest::Client;
use std::sync::OnceLock;
use std::time::Duration;

pub const USER_AGENT: &str = concat!("GitShelf/", env!("CARGO_PKG_VERSION"));

/// Shared HTTP client for JSON/REST API calls with connection pooling and HTTP/2.
pub fn api_client() -> Result<Client> {
    static CLIENT: OnceLock<Client> = OnceLock::new();
    if let Some(client) = CLIENT.get() {
        return Ok(client.clone());
    }
    let client = Client::builder()
        .user_agent(USER_AGENT)
        .connect_timeout(Duration::from_secs(10))
        .timeout(Duration::from_secs(20))
        .pool_idle_timeout(Duration::from_secs(90))
        .tcp_keepalive(Duration::from_secs(30))
        .build()?;
    Ok(CLIENT.get_or_init(|| client).clone())
}

/// Shared HTTP client for streaming large release downloads.
/// Uses connect + read idle timeouts instead of a total request cap so large
/// AppImage/archive downloads do not abort on slower connections.
/// Redirects are disabled here so the downloader can enforce per-origin
/// authorization boundaries on every hop.
pub fn download_client() -> Result<Client> {
    static CLIENT: OnceLock<Client> = OnceLock::new();
    if let Some(client) = CLIENT.get() {
        return Ok(client.clone());
    }
    let client = Client::builder()
        .user_agent(USER_AGENT)
        .connect_timeout(Duration::from_secs(15))
        .read_timeout(Duration::from_secs(60))
        .pool_idle_timeout(Duration::from_secs(90))
        .tcp_keepalive(Duration::from_secs(30))
        .redirect(reqwest::redirect::Policy::none())
        .build()?;
    Ok(CLIENT.get_or_init(|| client).clone())
}

/// Shared HTTP client for avatar and README image downloads.
pub fn image_client() -> Result<Client> {
    static CLIENT: OnceLock<Client> = OnceLock::new();
    if let Some(client) = CLIENT.get() {
        return Ok(client.clone());
    }
    let client = Client::builder()
        .user_agent(USER_AGENT)
        .connect_timeout(Duration::from_secs(8))
        .timeout(Duration::from_secs(15))
        .pool_idle_timeout(Duration::from_secs(90))
        .tcp_keepalive(Duration::from_secs(30))
        .build()?;
    Ok(CLIENT.get_or_init(|| client).clone())
}

/// Parses an HTTP `Retry-After` header (delta-seconds or RFC2822 date) into a Unix timestamp.
pub fn parse_retry_after(value: Option<&str>, now: i64) -> i64 {
    let Some(value) = value else {
        return now + 300;
    };
    if let Ok(seconds) = value.trim().parse::<u32>() {
        return now + i64::from(seconds.max(1));
    }
    chrono::DateTime::parse_from_rfc2822(value)
        .map(|date| date.timestamp().max(now + 1))
        .unwrap_or(now + 300)
}

/// Stable 128-bit FNV-1a hash encoded as 32 lowercase hex characters.
/// Unlike `std::collections::hash_map::DefaultHasher`, this produces identical
/// digests across Rust releases and process runs.
pub fn stable_hash_hex(parts: &[&str]) -> String {
    const FNV_OFFSET: u128 = 0x6c62272e07bb014262b821756295c58d;
    const FNV_PRIME: u128 = 0x0000000001000000000000000000013b;
    let mut hash = FNV_OFFSET;
    for (idx, part) in parts.iter().enumerate() {
        if idx > 0 {
            hash ^= 0xff;
            hash = hash.wrapping_mul(FNV_PRIME);
        }
        for byte in part.as_bytes() {
            hash ^= u128::from(*byte);
            hash = hash.wrapping_mul(FNV_PRIME);
        }
    }
    format!("{hash:032x}")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn retry_after_parses_seconds_dates_and_fallback() {
        assert_eq!(parse_retry_after(Some("120"), 100), 220);
        assert_eq!(parse_retry_after(Some("0"), 100), 101);
        assert_eq!(
            parse_retry_after(Some("Wed, 21 Oct 2015 07:28:00 GMT"), 100),
            1445412480
        );
        assert_eq!(parse_retry_after(None, 100), 400);
        assert_eq!(parse_retry_after(Some("garbage"), 100), 400);
    }

    #[test]
    fn stable_hash_is_deterministic_and_sensitive_to_boundaries() {
        let a = stable_hash_hex(&["ab", "c"]);
        let b = stable_hash_hex(&["a", "bc"]);
        assert_eq!(a.len(), 32);
        assert_ne!(a, b);
        assert_eq!(a, stable_hash_hex(&["ab", "c"]));
    }
}
