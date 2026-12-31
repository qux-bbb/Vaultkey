//! Serializable API models shared by the daemon, the proxy and the GPUI client.

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};
use serde_json::Value;

pub const PROVIDER_KINDS: [&str; 3] = ["deepseek", "opencode_go", "openai_compat"];

pub fn provider_kind_label(kind: &str) -> &'static str {
    match kind {
        "deepseek" => "DeepSeek",
        "opencode_go" => "OpenCode Go",
        _ => "OpenAI 兼容",
    }
}

pub fn is_valid_provider_kind(kind: &str) -> bool {
    PROVIDER_KINDS.contains(&kind)
}

// ---------------------------------------------------------------------------
// Providers
// ---------------------------------------------------------------------------

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct ProviderView {
    pub id: String,
    pub name: String,
    pub kind: String,
    pub base_url: String,
    /// Model IDs this upstream is allowed to forward. Empty denies all models.
    #[serde(default)]
    pub allowed_models: Vec<String>,
    pub extra_headers: BTreeMap<String, String>,
    pub enabled: bool,
    pub key_hint: String,
    pub inject_stream_usage: bool,
    pub created_at: i64,
    pub updated_at: i64,
}

/// Provider plus its decrypted upstream API key. Never serializable.
#[derive(Clone)]
pub struct ProviderSecret {
    pub view: ProviderView,
    pub api_key: String,
}

#[derive(Debug, Serialize, Deserialize)]
pub struct CreateProviderRequest {
    pub name: String,
    pub kind: String,
    pub base_url: String,
    pub api_key: String,
    /// Model IDs clients may use through this upstream. Empty denies all.
    #[serde(default)]
    pub allowed_models: Vec<String>,
    #[serde(default)]
    pub extra_headers: BTreeMap<String, String>,
    #[serde(default)]
    pub enabled: Option<bool>,
    #[serde(default)]
    pub inject_stream_usage: Option<bool>,
}

#[derive(Debug, Serialize, Deserialize)]
pub struct UpdateProviderRequest {
    pub name: Option<String>,
    pub kind: Option<String>,
    pub base_url: Option<String>,
    pub api_key: Option<String>,
    #[serde(default)]
    pub allowed_models: Option<Vec<String>>,
    pub extra_headers: Option<BTreeMap<String, String>>,
    pub enabled: Option<bool>,
    pub inject_stream_usage: Option<bool>,
}

#[derive(Debug, Serialize, Deserialize)]
pub struct ProviderModelsRequest {
    /// Optional saved provider. When `api_key` is empty, its stored key is
    /// used; Base URL and extra headers come from the form being edited.
    #[serde(default)]
    pub provider_id: Option<String>,
    /// Provider kind currently selected in the editor. Used to attach
    /// kind-specific required headers (for example OpenCode Go's session).
    #[serde(default)]
    pub kind: String,
    pub base_url: String,
    #[serde(default)]
    pub api_key: Option<String>,
    #[serde(default)]
    pub extra_headers: BTreeMap<String, String>,
}

#[derive(Debug, Serialize, Deserialize)]
pub struct ProviderModelsResponse {
    pub models: Vec<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize, Default)]
pub struct TestResult {
    pub ok: bool,
    pub latency_ms: u64,
    pub detail: Option<String>,
    pub category: Option<String>,
    pub http_status: Option<u16>,
    pub raw: Option<String>,
    pub models: Option<usize>,
}

// ---------------------------------------------------------------------------
// Virtual keys
// ---------------------------------------------------------------------------

#[derive(Clone, Debug, Serialize, Deserialize, Default)]
pub struct UsageTotals {
    pub requests: i64,
    pub input_tokens: i64,
    pub output_tokens: i64,
    pub total_tokens: i64,
    pub cached_input_tokens: i64,
    pub missing_usage_requests: i64,
}

#[derive(Clone, Debug, Serialize, Deserialize, Default)]
pub struct KeyLimits {
    pub max_tokens_total: Option<i64>,
    pub max_requests_per_min: Option<i64>,
    pub activation_window_seconds: Option<i64>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct KeyView {
    pub id: String,
    pub name: String,
    pub key_prefix: String,
    pub provider_id: String,
    pub provider_name: String,
    /// active | exhausted | expired | revoked
    pub status: String,
    /// Model IDs this key may use. Empty denies all models; must be a subset
    /// of its upstream's allowed list when saved.
    #[serde(default)]
    pub allowed_models: Vec<String>,
    pub temporary: bool,
    pub created_at: i64,
    pub expires_at: Option<i64>,
    pub activated_at: Option<i64>,
    pub revoked_at: Option<i64>,
    pub last_used_at: Option<i64>,
    pub limits: KeyLimits,
    pub usage: UsageTotals,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct CreateKeyRequest {
    pub name: String,
    pub provider_id: String,
    #[serde(default)]
    pub expires_at: Option<i64>,
    #[serde(default)]
    pub activation_window_seconds: Option<i64>,
    #[serde(default)]
    pub max_tokens_total: Option<i64>,
    #[serde(default)]
    pub max_requests_per_min: Option<i64>,
    #[serde(default)]
    pub allowed_models: Vec<String>,
    #[serde(default)]
    pub temporary: bool,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct UpdateKeyRequest {
    pub name: String,
    /// `None` removes the expiry and clears any first-use activation deadline.
    #[serde(default)]
    pub expires_at: Option<i64>,
    #[serde(default)]
    pub max_tokens_total: Option<i64>,
    #[serde(default)]
    pub max_requests_per_min: Option<i64>,
    #[serde(default)]
    pub allowed_models: Option<Vec<String>>,
}

/// Effective model allowlist for a virtual key: the intersection of its
/// upstream's allowed models and the key's own allowed models. An empty list
/// on either side denies every model.
pub fn effective_allowed_models(provider_models: &[String], key_models: &[String]) -> Vec<String> {
    let mut out: Vec<String> = key_models
        .iter()
        .filter(|model| provider_models.contains(model))
        .cloned()
        .collect();
    out.sort();
    out.dedup();
    out
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct CreateKeyResponse {
    pub key: KeyView,
    /// The full virtual key. Also retrievable later via `reveal`.
    pub secret: String,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct SecretResponse {
    pub secret: String,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct RotateKeyResponse {
    pub key: KeyView,
    pub secret: String,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct UsageDaily {
    pub day: String,
    pub requests: i64,
    pub input_tokens: i64,
    pub output_tokens: i64,
    pub total_tokens: i64,
    pub cached_input_tokens: i64,
    pub missing_usage: i64,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct KeyUsageResponse {
    pub key_id: String,
    pub days: Vec<UsageDaily>,
    pub totals: UsageTotals,
}

#[derive(Clone, Debug, Serialize, Deserialize, Default)]
pub struct DailyOverview {
    pub day: String,
    pub requests: i64,
    pub input_tokens: i64,
    pub output_tokens: i64,
    pub total_tokens: i64,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Overview {
    pub app: String,
    pub version: String,
    pub proxy_url: String,
    /// Address the forwarding proxy is bound to (`127.0.0.1` or a LAN bind).
    pub proxy_bind: String,
    pub admin_url: String,
    pub data_dir: String,
    pub key_protection: String,
    pub provider_count: i64,
    pub key_count: i64,
    pub active_key_count: i64,
    pub total_requests: i64,
    /// Forwarded requests whose upstream returned a 2xx status.
    pub successful_requests: i64,
    pub total_tokens: i64,
    pub started_at: i64,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct AuditEntry {
    pub id: i64,
    pub key_id: String,
    pub action: String,
    pub source: String,
    pub at: i64,
}

// ---------------------------------------------------------------------------
// Errors
// ---------------------------------------------------------------------------

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct ErrorBody {
    pub code: String,
    pub message: String,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct ErrorEnvelope {
    pub error: ErrorBody,
}

impl ErrorEnvelope {
    pub fn new(code: impl Into<String>, message: impl Into<String>) -> Self {
        Self {
            error: ErrorBody {
                code: code.into(),
                message: message.into(),
            },
        }
    }
}

// ---------------------------------------------------------------------------
// Token usage parsed from upstream responses
// ---------------------------------------------------------------------------

#[derive(Clone, Copy, Debug, Default, Serialize, Deserialize)]
pub struct TokenUsage {
    pub input_tokens: i64,
    pub output_tokens: i64,
    pub total_tokens: i64,
    pub cached_input_tokens: i64,
}

impl TokenUsage {
    /// Parse the OpenAI-compatible `usage` object inside a response body or an
    /// SSE chunk. Returns `None` for null / absent / malformed usage.
    pub fn from_response(value: &Value) -> Option<Self> {
        let usage = value.get("usage")?;
        if usage.is_null() {
            return None;
        }
        let prompt = usage
            .get("prompt_tokens")
            .and_then(Value::as_i64)
            .or_else(|| usage.get("input_tokens").and_then(Value::as_i64));
        let completion = usage
            .get("completion_tokens")
            .and_then(Value::as_i64)
            .or_else(|| usage.get("output_tokens").and_then(Value::as_i64));
        if prompt.is_none() && completion.is_none() && usage.get("total_tokens").is_none() {
            return None;
        }
        let input = prompt.unwrap_or(0).max(0);
        let output = completion.unwrap_or(0).max(0);
        let total = usage
            .get("total_tokens")
            .and_then(Value::as_i64)
            .unwrap_or(input + output)
            .max(0);
        let cached = usage
            .pointer("/prompt_tokens_details/cached_tokens")
            .and_then(Value::as_i64)
            .or_else(|| usage.get("prompt_cache_hit_tokens").and_then(Value::as_i64))
            .unwrap_or(0)
            .max(0);
        Some(Self {
            input_tokens: input,
            output_tokens: output,
            total_tokens: total,
            cached_input_tokens: cached.min(input.max(0)),
        })
    }
}

/// Input to `Store::record_usage`.
pub struct UsageRecordInput {
    pub key_id: String,
    pub provider_id: String,
    pub request_id: String,
    pub model: String,
    pub usage: Option<TokenUsage>,
    pub status_code: u16,
    pub latency_ms: i64,
    pub source: &'static str,
    pub created_at: i64,
}

#[cfg(test)]
mod tests {
    use super::{PROVIDER_KINDS, effective_allowed_models};

    #[test]
    fn provider_kind_order_matches_the_ui() {
        assert_eq!(PROVIDER_KINDS, ["deepseek", "opencode_go", "openai_compat"]);
    }

    #[test]
    fn effective_models_intersect_and_empty_denies() {
        let provider = vec!["model-a".to_string(), "model-b".to_string()];
        assert_eq!(
            effective_allowed_models(
                &provider,
                &["model-b".to_string(), "not-allowed".to_string()]
            ),
            ["model-b"]
        );
        assert!(effective_allowed_models(&provider, &[]).is_empty());
        assert!(effective_allowed_models(&[], &provider).is_empty());
    }
}
