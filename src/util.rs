//! Small shared helpers: time, randomness, hashing and formatting.

use std::time::{SystemTime, UNIX_EPOCH};

use chrono::{Local, TimeZone};
use sha2::{Digest, Sha256};

/// Current Unix time in seconds.
pub fn now_secs() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0)
}

/// Cryptographically secure random bytes.
pub fn random_bytes(len: usize) -> Result<Vec<u8>, String> {
    let mut buf = vec![0u8; len];
    getrandom::getrandom(&mut buf).map_err(|e| format!("无法获取系统随机数：{e}"))?;
    Ok(buf)
}

/// Lower-case hex random identifier with `bytes` bytes of entropy.
pub fn random_hex(bytes: usize) -> Result<String, String> {
    Ok(hex::encode(random_bytes(bytes)?))
}

/// SHA-256 digest.
pub fn sha256(data: &[u8]) -> [u8; 32] {
    let digest = Sha256::digest(data);
    let mut out = [0u8; 32];
    out.copy_from_slice(&digest);
    out
}

/// Format a Unix timestamp in local time for the UI.
pub fn format_local(ts: i64, fmt: &str) -> String {
    Local
        .timestamp_opt(ts, 0)
        .single()
        .map(|dt| dt.format(fmt).to_string())
        .unwrap_or_else(|| "-".to_string())
}

/// Local calendar day (YYYY-MM-DD) for usage bucketing.
pub fn local_day(ts: i64) -> String {
    Local
        .timestamp_opt(ts, 0)
        .single()
        .map(|dt| dt.format("%Y-%m-%d").to_string())
        .unwrap_or_else(|| "1970-01-01".to_string())
}

/// Format an integer with thousands separators: 1234567 -> "1,234,567".
pub fn thousands(n: i64) -> String {
    let negative = n < 0;
    let digits = n.unsigned_abs().to_string();
    let mut out = String::with_capacity(digits.len() + digits.len() / 3);
    for (i, ch) in digits.chars().enumerate() {
        if i > 0 && (digits.len() - i).is_multiple_of(3) {
            out.push(',');
        }
        out.push(ch);
    }
    if negative { format!("-{out}") } else { out }
}

/// Truncate a string to at most `max` characters (appending an ellipsis).
pub fn truncate_chars(s: &str, max: usize) -> String {
    if s.chars().count() <= max {
        return s.to_string();
    }
    let mut out: String = s.chars().take(max).collect();
    out.push('…');
    out
}

/// Normalise a provider base URL: trim whitespace and trailing slashes.
pub fn normalize_base_url(s: &str) -> String {
    s.trim().trim_end_matches('/').to_string()
}

/// Validate that a base URL is a plain HTTP(S) URL without embedded credentials.
pub fn validate_base_url(s: &str) -> Result<(), String> {
    let trimmed = s.trim();
    let rest = trimmed
        .strip_prefix("https://")
        .or_else(|| trimmed.strip_prefix("http://"))
        .ok_or_else(|| "Base URL 需要以 http:// 或 https:// 开头".to_string())?;
    if rest.is_empty() || rest.starts_with('/') {
        return Err("Base URL 缺少主机名".to_string());
    }
    if rest.contains(char::is_whitespace) {
        return Err("Base URL 不能包含空白字符".to_string());
    }
    if trimmed.contains('@') {
        return Err("Base URL 不能包含用户名或密码".to_string());
    }
    Ok(())
}
