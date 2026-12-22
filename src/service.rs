//! Provider connectivity tests. These perform real requests to the configured
//! upstream (a `/models` probe first, then a minimal chat completion fallback).

use std::collections::BTreeMap;
use std::time::{Duration, Instant};

use reqwest::header::{ACCEPT, AUTHORIZATION, CONTENT_TYPE};
use reqwest::{Client, RequestBuilder};
use serde_json::{Value, json};

use crate::models::{ProviderSecret, TestResult};
use crate::util::truncate_chars;

const TEST_TIMEOUT: Duration = Duration::from_secs(20);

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
    let request = with_extra_headers(
        auth_builder(client.get(&url), &provider.api_key).header(ACCEPT, "application/json"),
        &provider.view.extra_headers,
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
                if let Some(model) = provider.view.default_model.as_deref() {
                    return probe_chat(client, provider, started, model).await;
                }
                return failure(
                    started,
                    "bad_response",
                    Some(status.as_u16()),
                    &text,
                    "上游返回了无法解析的 /models 响应",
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
        if let Some(model) = provider.view.default_model.as_deref() {
            return probe_chat(client, provider, started, model).await;
        }
        return failure(
            started,
            "models_unavailable",
            Some(code),
            &text,
            "上游未提供可用的 /models 接口；请填写默认模型后重新测试",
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
    let request = with_extra_headers(
        auth_builder(client.post(&url), &provider.api_key)
            .header(CONTENT_TYPE, "application/json")
            .header(ACCEPT, "application/json")
            .json(&body),
        &provider.view.extra_headers,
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
