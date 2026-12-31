//! Provider connectivity tests. These perform real requests to the configured
//! upstream (a `/models` probe first, then a minimal chat completion fallback).

use std::collections::BTreeMap;
use std::time::{Duration, Instant};

use reqwest::header::{ACCEPT, AUTHORIZATION, CONTENT_TYPE};
use reqwest::{Client, RequestBuilder};
use serde_json::{Value, json};

use crate::models::{ProviderSecret, TestResult};
use crate::util::{now_secs, random_hex, truncate_chars};

const TEST_TIMEOUT: Duration = Duration::from_secs(20);
pub const OPENCODE_SESSION_HEADER: &str = "x-opencode-session";

pub fn build_http_client() -> Result<Client, String> {
    Client::builder()
        .connect_timeout(Duration::from_secs(15))
        .user_agent(format!("Vaultkey/{}", env!("CARGO_PKG_VERSION")))
        .build()
        .map_err(|e| format!("无法初始化 HTTP 客户端：{e}"))
}

/// Attach configured extra headers, skipping anything the HTTP stack rejects.
pub fn with_extra_headers(
    mut req: RequestBuilder,
    headers: &BTreeMap<String, String>,
) -> RequestBuilder {
    for (name, value) in headers {
        req = req.header(name.as_str(), value.as_str());
    }
    req
}

pub fn auth_builder(req: RequestBuilder, api_key: &str) -> RequestBuilder {
    req.header(AUTHORIZATION, format!("Bearer {api_key}"))
}

/// A usable session header value must be a short, non-empty ASCII token.
pub fn normalize_session_id(value: &str) -> Option<&str> {
    let value = value.trim();
    (!value.is_empty() && value.len() <= 256 && value.bytes().all(|byte| byte.is_ascii_graphic()))
        .then_some(value)
}

/// Headers sent to an upstream. For OpenCode Go, `x-opencode-session` is
/// required: an explicit entry in `extra_headers` wins, then a caller-provided
/// session id (an inbound client session or a stable fallback), and finally a
/// generated id. Other provider kinds receive only their configured headers.
pub fn upstream_headers(
    kind: &str,
    extra_headers: &BTreeMap<String, String>,
    session_id: Option<&str>,
) -> BTreeMap<String, String> {
    let mut headers = extra_headers.clone();
    if kind == "opencode_go"
        && !headers
            .keys()
            .any(|name| name.eq_ignore_ascii_case(OPENCODE_SESSION_HEADER))
    {
        let session = session_id
            .and_then(normalize_session_id)
            .map(str::to_string)
            .unwrap_or_else(|| {
                format!(
                    "vaultkey-{}",
                    random_hex(8).unwrap_or_else(|_| now_secs().to_string())
                )
            });
        headers.insert(OPENCODE_SESSION_HEADER.to_string(), session);
    }
    headers
}

fn provider_headers(provider: &ProviderSecret) -> BTreeMap<String, String> {
    let fallback = format!("vaultkey-{}", provider.view.id);
    upstream_headers(
        &provider.view.kind,
        &provider.view.extra_headers,
        Some(&fallback),
    )
}

/// Fetch model IDs from an upstream `/models` endpoint. Used by the provider
/// editor's "fetch from upstream" button; credentials are sent only in the
/// request header and never logged here.
pub async fn fetch_models(
    client: &Client,
    kind: &str,
    base_url: &str,
    api_key: &str,
    extra_headers: &BTreeMap<String, String>,
) -> Result<Vec<String>, String> {
    let url = format!("{}/models", base_url.trim_end_matches('/'));
    let headers = upstream_headers(kind, extra_headers, None);
    let request = with_extra_headers(
        auth_builder(client.get(&url), api_key).header(ACCEPT, "application/json"),
        &headers,
    );
    let response = tokio::time::timeout(TEST_TIMEOUT, request.send())
        .await
        .map_err(|_| "请求上游 /models 超时（20 秒）".to_string())?
        .map_err(|e| format!("无法连接上游服务：{}", truncate_chars(&e.to_string(), 500)))?;
    let status = response.status();
    let text = response.text().await.unwrap_or_default();
    if !status.is_success() {
        return Err(format!(
            "上游 /models 返回 HTTP {}：{}",
            status.as_u16(),
            truncate_chars(text.trim(), 600)
        ));
    }
    parse_model_ids(&text)
}

fn parse_model_ids(text: &str) -> Result<Vec<String>, String> {
    let json: Value = serde_json::from_str(text)
        .map_err(|_| "上游返回的 /models 响应不是合法 JSON".to_string())?;
    let items = json
        .get("data")
        .and_then(Value::as_array)
        .ok_or_else(|| "上游 /models 响应缺少 data 数组".to_string())?;
    let mut models: Vec<String> = Vec::new();
    for item in items {
        if let Some(id) = item
            .get("id")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|id| !id.is_empty())
            && !models.iter().any(|existing| existing == id)
        {
            models.push(id.to_string());
        }
    }
    if models.is_empty() {
        return Err("上游 /models 没有返回可用的模型 ID".to_string());
    }
    models.sort();
    Ok(models)
}

pub async fn test_provider(client: &Client, provider: &ProviderSecret) -> TestResult {
    let started = Instant::now();
    match tokio::time::timeout(TEST_TIMEOUT, probe(client, provider, started)).await {
        Ok(result) => result,
        Err(_) => TestResult {
            ok: false,
            latency_ms: started.elapsed().as_millis() as u64,
            detail: Some("连接超时（20 秒）".into()),
            category: Some("timeout".into()),
            http_status: None,
            raw: None,
            models: None,
        },
    }
}

async fn probe(client: &Client, provider: &ProviderSecret, started: Instant) -> TestResult {
    let base = provider.view.base_url.trim_end_matches('/');
    let url = format!("{base}/models");
    let headers = provider_headers(provider);
    let request = with_extra_headers(
        auth_builder(client.get(&url), &provider.api_key).header(ACCEPT, "application/json"),
        &headers,
    );
    let response = match request.send().await {
        Ok(r) => r,
        Err(e) => return network_failure(started, &e),
    };
    let status = response.status();
    let text = response.text().await.unwrap_or_default();
    if status.is_success() {
        match serde_json::from_str::<Value>(&text) {
            Ok(json) => {
                let models = json
                    .get("data")
                    .and_then(Value::as_array)
                    .map(|items| items.len());
                let detail = match models {
                    Some(n) => format!("连接成功，发现 {n} 个模型"),
                    None => "连接成功（/models 返回 200）".to_string(),
                };
                return ok_result(started, detail, models, status.as_u16());
            }
            Err(_) => {
                if let Some(model) = provider.view.allowed_models.first().map(String::as_str) {
                    return probe_chat(client, provider, started, model).await;
                }
                return failure(
                    started,
                    "bad_response",
                    Some(status.as_u16()),
                    &text,
                    "上游返回了无法解析的 /models 响应；请用「从上游获取模型」确认列表，或在「允许模型」中至少填写一个模型后重新测试",
                );
            }
        }
    }

    let code = status.as_u16();
    if code == 401 || code == 403 {
        return failure(
            started,
            "auth_failed",
            Some(code),
            &text,
            "认证失败：上游拒绝了该 API key",
        );
    }
    if code == 429 {
        return failure(
            started,
            "rate_limited",
            Some(code),
            &text,
            "上游返回 429（请求过于频繁或额度不足）",
        );
    }
    if matches!(code, 400 | 404 | 405 | 422 | 501) {
        if let Some(model) = provider.view.allowed_models.first().map(String::as_str) {
            return probe_chat(client, provider, started, model).await;
        }
        return failure(
            started,
            "models_unavailable",
            Some(code),
            &text,
            "上游未提供可用的 /models 接口；请先在「允许模型」里至少填写一个模型后重新测试",
        );
    }
    failure(
        started,
        "upstream_error",
        Some(code),
        &text,
        format!("上游返回 HTTP {code}"),
    )
}

async fn probe_chat(
    client: &Client,
    provider: &ProviderSecret,
    started: Instant,
    model: &str,
) -> TestResult {
    let base = provider.view.base_url.trim_end_matches('/');
    let url = format!("{base}/chat/completions");
    let body = json!({
        "model": model,
        "messages": [{"role": "user", "content": "ping"}],
        "max_tokens": 1,
        "stream": false
    });
    let headers = provider_headers(provider);
    let request = with_extra_headers(
        auth_builder(client.post(&url), &provider.api_key)
            .header(CONTENT_TYPE, "application/json")
            .header(ACCEPT, "application/json")
            .json(&body),
        &headers,
    );
    let response = match request.send().await {
        Ok(r) => r,
        Err(e) => return network_failure(started, &e),
    };
    let status = response.status();
    let code = status.as_u16();
    let text = response.text().await.unwrap_or_default();
    if status.is_success() {
        let detail = format!("Chat 补全测试通过（模型：{model}）");
        return ok_result(started, detail, None, code);
    }
    if code == 401 || code == 403 {
        return failure(
            started,
            "auth_failed",
            Some(code),
            &text,
            "认证失败：上游拒绝了该 API key",
        );
    }
    if code == 429 {
        return failure(
            started,
            "rate_limited",
            Some(code),
            &text,
            "上游返回 429（请求过于频繁或额度不足）",
        );
    }
    let lower = text.to_lowercase();
    if code == 404
        || lower.contains("model_not_found")
        || (lower.contains("model") && lower.contains("not"))
    {
        return failure(
            started,
            "model_not_found",
            Some(code),
            &text,
            format!("上游不认识模型「{model}」"),
        );
    }
    failure(
        started,
        "upstream_error",
        Some(code),
        &text,
        format!("最小 Chat 请求失败（HTTP {code}）"),
    )
}

fn ok_result(started: Instant, detail: String, models: Option<usize>, status: u16) -> TestResult {
    TestResult {
        ok: true,
        latency_ms: started.elapsed().as_millis() as u64,
        detail: Some(detail),
        category: None,
        http_status: Some(status),
        raw: None,
        models,
    }
}

fn failure(
    started: Instant,
    category: &str,
    http_status: Option<u16>,
    raw: &str,
    detail: impl Into<String>,
) -> TestResult {
    TestResult {
        ok: false,
        latency_ms: started.elapsed().as_millis() as u64,
        detail: Some(detail.into()),
        category: Some(category.to_string()),
        http_status,
        raw: Some(truncate_chars(raw.trim(), 2000)),
        models: None,
    }
}

fn network_failure(started: Instant, error: &reqwest::Error) -> TestResult {
    let (category, detail) = if error.is_timeout() {
        ("timeout", "连接超时，无法在限定时间内取得响应")
    } else if error.is_connect() {
        (
            "network_unreachable",
            "无法连接到上游服务，请检查 Base URL 与网络",
        )
    } else {
        ("network_unreachable", "请求上游失败")
    };
    TestResult {
        ok: false,
        latency_ms: started.elapsed().as_millis() as u64,
        detail: Some(detail.to_string()),
        category: Some(category.to_string()),
        http_status: None,
        raw: Some(truncate_chars(&error.to_string(), 600)),
        models: None,
    }
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;

    use super::{OPENCODE_SESSION_HEADER, normalize_session_id, parse_model_ids, upstream_headers};

    #[test]
    fn upstream_model_ids_are_parsed_deduplicated_and_sorted() {
        let parsed = parse_model_ids(
            r#"{"object":"list","data":[
                {"id":"model-b","object":"model"},
                {"id":" model-a "},
                {"id":"model-a"},
                {"id":""},
                {"object":"model"}
            ]}"#,
        )
        .unwrap();
        assert_eq!(parsed, ["model-a", "model-b"]);
        assert!(parse_model_ids("not json").is_err());
        assert!(parse_model_ids(r#"{"data":[]}"#).is_err());
        assert!(parse_model_ids(r#"{"models":["x"]}"#).is_err());
    }

    #[test]
    fn opencode_go_session_header_is_added_without_overriding_explicit_values() {
        let empty = BTreeMap::new();
        assert!(upstream_headers("deepseek", &empty, Some("session-1")).is_empty());
        assert!(upstream_headers("openai_compat", &empty, Some("session-1")).is_empty());

        let generated = upstream_headers("opencode_go", &empty, Some("session-1"));
        assert_eq!(generated.get(OPENCODE_SESSION_HEADER).unwrap(), "session-1");

        let generated = upstream_headers("opencode_go", &empty, Some("bad session"));
        let session = generated.get(OPENCODE_SESSION_HEADER).unwrap();
        assert!(session.starts_with("vaultkey-"));
        assert!(normalize_session_id(session).is_some());

        let configured = BTreeMap::from([(
            "X-OpenCode-Session".to_string(),
            "configured-session".to_string(),
        )]);
        let headers = upstream_headers("opencode_go", &configured, Some("client-session"));
        assert_eq!(headers.len(), 1);
        assert_eq!(headers["X-OpenCode-Session"], "configured-session");
    }
}
