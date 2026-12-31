//! OpenAI-compatible forwarding proxy (`127.0.0.1:8787` by default; an
//! explicit LAN bind is possible, but remote peers are restricted to private
//! address ranges).
//!
//! Responsibilities: virtual-key authentication, lifecycle / budget / rate
//! checks, swapping in the real upstream key, transparent streaming, and
//! extracting `usage` from JSON or SSE responses without buffering the stream.

use std::net::{IpAddr, Ipv4Addr, SocketAddr};
use std::sync::Arc;
use std::time::{Duration, Instant};

use axum::body::Body;
use axum::extract::{ConnectInfo, DefaultBodyLimit, State};
use axum::http::header::{ACCEPT, AUTHORIZATION, CACHE_CONTROL, CONTENT_TYPE};
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum::{Json, Router};
use bytes::Bytes;
use futures_util::StreamExt;
use serde_json::{Value, json};
use subtle::ConstantTimeEq;

use crate::config::AppConfig;
use crate::models::{
    ErrorEnvelope, ProviderSecret, TokenUsage, UsageRecordInput, effective_allowed_models,
};
use crate::service::{OPENCODE_SESSION_HEADER, auth_builder, upstream_headers, with_extra_headers};
use crate::state::AppState;
use crate::store::{StoreError, hash_token, key_status, parse_virtual_token};
use crate::util::{now_secs, random_hex};

pub const MAX_BODY_BYTES: usize = 32 * 1024 * 1024;
const UPSTREAM_HEADER_TIMEOUT: Duration = Duration::from_secs(120);
const UPSTREAM_BODY_TIMEOUT: Duration = Duration::from_secs(600);

pub fn router(state: Arc<AppState>) -> Router {
    Router::new()
        .route("/health", get(health))
        .route("/v1/chat/completions", post(chat_completions))
        .route("/chat/completions", post(chat_completions))
        .route("/v1/models", get(models))
        .route("/models", get(models))
        .with_state(state)
        .layer(DefaultBodyLimit::max(MAX_BODY_BYTES))
}

fn is_shared_ipv4(ip: Ipv4Addr) -> bool {
    // Shared address space (RFC 6598, 100.64.0.0/10), used by Tailscale and
    // some carrier-grade NAT setups. It is not reachable from the public
    // internet without an explicit tunnel.
    let octets = ip.octets();
    octets[0] == 100 && (64..=127).contains(&octets[1])
}

fn ipv4_peer_allowed(ip: Ipv4Addr) -> bool {
    ip.is_loopback() || ip.is_private() || ip.is_link_local() || is_shared_ipv4(ip)
}

/// LAN mode is deliberately restricted to local/private address ranges even
/// when the listener is bound to all interfaces. Public internet peers are
/// rejected; use a private tunnel or a reverse proxy with TLS for remote use.
pub(crate) fn peer_allowed(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(v4) => ipv4_peer_allowed(v4),
        IpAddr::V6(v6) => {
            v6.is_loopback()
                || v6.is_unique_local()
                || v6.is_unicast_link_local()
                || v6.to_ipv4_mapped().is_some_and(ipv4_peer_allowed)
        }
    }
}

/// Reject remote peers outside loopback/private ranges with a JSON error.
fn deny_untrusted_peer(peer: SocketAddr) -> Option<Response> {
    if peer_allowed(peer.ip()) {
        return None;
    }
    tracing::warn!(peer = %peer.ip(), "拒绝来自非私有网络的代理请求");
    Some(proxy_error(
        StatusCode::FORBIDDEN,
        "peer_not_allowed",
        "仅允许来自本机或私有网络的连接；如需跨公网访问，请使用 HTTPS 隧道或反向代理",
    ))
}

async fn health(ConnectInfo(peer): ConnectInfo<SocketAddr>) -> Response {
    if let Some(response) = deny_untrusted_peer(peer) {
        return response;
    }
    Json(json!({"ok": true, "service": "vaultkey-proxy"})).into_response()
}

fn proxy_error(status: StatusCode, code: &str, message: impl Into<String>) -> Response {
    (status, Json(ErrorEnvelope::new(code, message))).into_response()
}

fn rate_limited(retry_after: u64) -> Response {
    let mut response = proxy_error(
        StatusCode::TOO_MANY_REQUESTS,
        "rate_limited",
        "已达每分钟请求上限，请稍后再试",
    );
    response.headers_mut().insert(
        "retry-after",
        retry_after
            .to_string()
            .parse()
            .unwrap_or_else(|_| "60".parse().unwrap()),
    );
    response
}

struct Authed {
    key_id: String,
    provider: ProviderSecret,
    allowed_models: Vec<String>,
}

/// Validate the bearer virtual key and return the upstream binding.
fn authenticate(state: &AppState, headers: &HeaderMap) -> Result<Authed, Response> {
    let unauthorized =
        |code: &str, message: &str| proxy_error(StatusCode::UNAUTHORIZED, code, message);
    let raw = headers
        .get(AUTHORIZATION)
        .and_then(|value| value.to_str().ok())
        .ok_or_else(|| {
            unauthorized(
                "missing_api_key",
                "缺少 Authorization: Bearer vk_... 请求头",
            )
        })?;
    let token = raw
        .strip_prefix("Bearer ")
        .or_else(|| raw.strip_prefix("bearer "))
        .map(str::trim)
        .filter(|t| !t.is_empty())
        .ok_or_else(|| unauthorized("invalid_api_key", "Authorization 必须是 Bearer 虚拟密钥"))?;
    let Some((id, _secret)) = parse_virtual_token(token) else {
        return Err(unauthorized("invalid_api_key", "无效的虚拟密钥"));
    };
    let row = state
        .store
        .get_auth_key(id)
        .map_err(|e| {
            proxy_error(
                StatusCode::INTERNAL_SERVER_ERROR,
                "internal_error",
                e.to_string(),
            )
        })?
        .ok_or_else(|| unauthorized("invalid_api_key", "无效的虚拟密钥"))?;

    let candidate = hash_token(token);
    let matches: bool = candidate.as_slice().ct_eq(row.key_hash.as_slice()).into();
    if !matches {
        return Err(unauthorized("invalid_api_key", "无效的虚拟密钥"));
    }

    let now = now_secs();
    match key_status(
        now,
        row.revoked_at,
        row.expires_at,
        row.created_at,
        row.activated_at,
        row.activation_window_seconds,
        row.max_tokens_total,
        row.total_tokens,
    ) {
        "revoked" => return Err(unauthorized("key_revoked", "该虚拟密钥已被吊销")),
        "expired" => {
            return Err(unauthorized(
                "key_expired",
                "该虚拟密钥已过期或超过激活期限",
            ));
        }
        "exhausted" => {
            return Err(proxy_error(
                StatusCode::TOO_MANY_REQUESTS,
                "budget_exhausted",
                "该虚拟密钥的 token 预算已用尽",
            ));
        }
        _ => {}
    }

    if !state.check_rate_limit(&row.id, row.max_requests_per_min) {
        return Err(rate_limited(60));
    }

    let provider = match state
        .store
        .get_provider_secret(&state.master_key, &row.provider_id)
    {
        Ok(provider) => provider,
        Err(StoreError::NotFound(_)) => {
            return Err(proxy_error(
                StatusCode::SERVICE_UNAVAILABLE,
                "provider_missing",
                "该虚拟密钥绑定的上游服务不存在",
            ));
        }
        Err(e) => {
            tracing::error!(error = %e, "无法读取上游凭据");
            return Err(proxy_error(
                StatusCode::INTERNAL_SERVER_ERROR,
                "internal_error",
                "无法读取上游凭据",
            ));
        }
    };
    if !provider.view.enabled {
        return Err(proxy_error(
            StatusCode::SERVICE_UNAVAILABLE,
            "provider_disabled",
            "该虚拟密钥绑定的上游服务已停用",
        ));
    }

    // First successful authenticated request starts the activation clock.
    if row.activated_at.is_none()
        && let Err(e) = state.store.mark_activated(&row.id, now)
    {
        tracing::warn!(error = %e, "无法记录激活时间");
    }

    Ok(Authed {
        key_id: row.id,
        allowed_models: effective_allowed_models(
            &provider.view.allowed_models,
            &row.allowed_models,
        ),
        provider,
    })
}

async fn models(
    ConnectInfo(peer): ConnectInfo<SocketAddr>,
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
) -> Response {
    if let Some(response) = deny_untrusted_peer(peer) {
        return response;
    }
    let auth = match authenticate(&state, &headers) {
        Ok(auth) => auth,
        Err(response) => return response,
    };
    let data: Vec<Value> = auth
        .allowed_models
        .iter()
        .map(|model| {
            json!({
                "id": model,
                "object": "model",
                "created": 0,
                "owned_by": "vaultkey",
            })
        })
        .collect();
    Json(json!({"object": "list", "data": data})).into_response()
}

/// Main Chat Completions handler: non-stream and SSE passthrough.
async fn chat_completions(
    ConnectInfo(peer): ConnectInfo<SocketAddr>,
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    if let Some(response) = deny_untrusted_peer(peer) {
        return response;
    }
    let auth = match authenticate(&state, &headers) {
        Ok(auth) => auth,
        Err(response) => return response,
    };
    let (key_id, provider, allowed_models) = (auth.key_id, auth.provider, auth.allowed_models);

    let mut json_body: Value = match serde_json::from_slice(&body) {
        Ok(value) => value,
        Err(_) => {
            return proxy_error(
                StatusCode::BAD_REQUEST,
                "invalid_request",
                "请求体必须是合法的 JSON",
            );
        }
    };
    if !json_body.is_object() {
        return proxy_error(
            StatusCode::BAD_REQUEST,
            "invalid_request",
            "请求体必须是 JSON 对象",
        );
    }
    let model = json_body.get("model").and_then(Value::as_str).unwrap_or("");
    if model.trim().is_empty() {
        return proxy_error(
            StatusCode::BAD_REQUEST,
            "invalid_request",
            "请求体必须包含非空的 model",
        );
    }
    if allowed_models.is_empty() {
        return proxy_error(
            StatusCode::FORBIDDEN,
            "model_not_allowed",
            "该虚拟密钥当前没有可用模型；请先在上游和该密钥的允许模型中配置",
        );
    }
    if !allowed_models.iter().any(|allowed| allowed == model) {
        return proxy_error(
            StatusCode::FORBIDDEN,
            "model_not_allowed",
            format!(
                "模型「{model}」不在当前密钥的允许列表中；可用模型：{}",
                allowed_models.join("、")
            ),
        );
    }
    let model = model.to_string();
    let wants_stream = json_body
        .get("stream")
        .and_then(Value::as_bool)
        .unwrap_or(false);

    if wants_stream
        && provider.view.inject_stream_usage
        && let Some(object) = json_body.as_object_mut()
    {
        let options = object.entry("stream_options").or_insert_with(|| json!({}));
        if !options.is_object() {
            *options = json!({});
        }
        if let Some(options) = options.as_object_mut() {
            options.insert("include_usage".into(), Value::Bool(true));
        }
    }

    let upstream_body = match serde_json::to_vec(&json_body) {
        Ok(bytes) => bytes,
        Err(e) => {
            return proxy_error(
                StatusCode::INTERNAL_SERVER_ERROR,
                "internal_error",
                format!("无法序列化请求：{e}"),
            );
        }
    };

    let request_id = format!(
        "req_{}",
        random_hex(8).unwrap_or_else(|_| format!("{:x}", now_secs()))
    );
    // OpenCode Go requires x-opencode-session on inference requests. An
    // explicit header in the provider settings wins; otherwise preserve the
    // client's conversation id, falling back to a stable id for this key.
    let fallback_session = format!("vaultkey-{key_id}");
    let incoming_session = headers
        .get(OPENCODE_SESSION_HEADER)
        .and_then(|value| value.to_str().ok());
    let headers_for_upstream = upstream_headers(
        &provider.view.kind,
        &provider.view.extra_headers,
        Some(incoming_session.unwrap_or(&fallback_session)),
    );
    let started = Instant::now();
    let url = format!(
        "{}/chat/completions",
        provider.view.base_url.trim_end_matches('/')
    );
    let accept = if wants_stream {
        "text/event-stream"
    } else {
        "application/json"
    };
    let request = with_extra_headers(
        auth_builder(state.http.post(&url), &provider.api_key)
            .header(CONTENT_TYPE, "application/json")
            .header(ACCEPT, accept)
            .body(upstream_body),
        &headers_for_upstream,
    );

    let response = match tokio::time::timeout(UPSTREAM_HEADER_TIMEOUT, request.send()).await {
        Ok(Ok(response)) => response,
        Ok(Err(e)) => {
            let (status, code, message) = if e.is_timeout() {
                (
                    StatusCode::GATEWAY_TIMEOUT,
                    "upstream_timeout",
                    "等待上游响应超时",
                )
            } else {
                (
                    StatusCode::BAD_GATEWAY,
                    "upstream_unreachable",
                    "无法连接上游服务",
                )
            };
            record_usage(
                &state,
                UsageRecordInput {
                    key_id: key_id.clone(),
                    provider_id: provider.view.id.clone(),
                    request_id: request_id.clone(),
                    model: model.clone(),
                    usage: None,
                    status_code: status.as_u16(),
                    latency_ms: started.elapsed().as_millis() as i64,
                    source: "upstream_error",
                    created_at: now_secs(),
                },
            );
            return proxy_error(status, code, format!("{message}：{}", short_error(&e)));
        }
        Err(_) => {
            record_usage(
                &state,
                UsageRecordInput {
                    key_id: key_id.clone(),
                    provider_id: provider.view.id.clone(),
                    request_id: request_id.clone(),
                    model: model.clone(),
                    usage: None,
                    status_code: StatusCode::GATEWAY_TIMEOUT.as_u16(),
                    latency_ms: started.elapsed().as_millis() as i64,
                    source: "upstream_error",
                    created_at: now_secs(),
                },
            );
            return proxy_error(
                StatusCode::GATEWAY_TIMEOUT,
                "upstream_timeout",
                "等待上游响应超时",
            );
        }
    };

    let upstream_status = response.status();
    let status = StatusCode::from_u16(upstream_status.as_u16()).unwrap_or(StatusCode::BAD_GATEWAY);
    let content_type = response
        .headers()
        .get(CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
        .unwrap_or("")
        .to_string();

    // Errors are relayed verbatim (status + body), and counted as a request with
    // no token usage so the user can see failed attempts separately.
    if !upstream_status.is_success() {
        let bytes = response.bytes().await.unwrap_or_default();
        record_usage(
            &state,
            UsageRecordInput {
                key_id: key_id.clone(),
                provider_id: provider.view.id.clone(),
                request_id: request_id.clone(),
                model: model.clone(),
                usage: None,
                status_code: upstream_status.as_u16(),
                latency_ms: started.elapsed().as_millis() as i64,
                source: "upstream_error",
                created_at: now_secs(),
            },
        );
        let content_type = if content_type.is_empty() {
            "application/json".to_string()
        } else {
            content_type
        };
        return Response::builder()
            .status(status)
            .header(CONTENT_TYPE, content_type)
            .header("x-vaultkey-request-id", request_id)
            .body(Body::from(bytes))
            .unwrap_or_else(|_| {
                proxy_error(StatusCode::BAD_GATEWAY, "upstream_error", "上游响应无效")
            });
    }

    // Streaming SSE response: pass bytes through untouched while parsing a copy
    // of each chunk for the final usage object.
    if wants_stream && content_type.contains("text/event-stream") {
        let guard_state = state.clone();
        let guard_request_id = request_id.clone();
        let guard_key_id = key_id.clone();
        let guard_provider_id = provider.view.id.clone();
        let guard_model = model.clone();
        let upstream_stream = response.bytes_stream();
        let stream = async_stream::stream! {
            let mut guard = StreamGuard {
                state: guard_state,
                request_id: guard_request_id,
                key_id: guard_key_id,
                provider_id: guard_provider_id,
                model: guard_model,
                status_code: upstream_status.as_u16(),
                started,
                usage: None,
                source: "missing",
                finished: false,
            };
            let mut parser = SseUsageParser::new();
            let mut upstream_stream = upstream_stream;
            while let Some(item) = upstream_stream.next().await {
                match item {
                    Ok(chunk) => {
                        parser.feed(&chunk);
                        guard.set_usage(parser.usage());
                        yield Ok::<Bytes, std::io::Error>(chunk);
                    }
                    Err(e) => {
                        parser.finish();
                        guard.set_usage(parser.usage());
                        guard.mark_stream_error();
                        tracing::warn!(request_id = %guard.request_id, error = %e, "上游流式响应中断");
                        yield Err(std::io::Error::other(format!("上游流式响应中断：{e}")));
                        break;
                    }
                }
            }
            parser.finish();
            guard.set_usage(parser.usage());
            guard.finish();
        };

        let content_type = if content_type.is_empty() {
            "text/event-stream".to_string()
        } else {
            content_type
        };
        return Response::builder()
            .status(status)
            .header(CONTENT_TYPE, content_type)
            .header(CACHE_CONTROL, "no-cache")
            .header("x-vaultkey-request-id", request_id)
            .body(Body::from_stream(stream))
            .unwrap_or_else(|_| {
                proxy_error(
                    StatusCode::BAD_GATEWAY,
                    "upstream_error",
                    "无法构造流式响应",
                )
            });
    }

    // Non-stream: wait for the complete JSON body, read `usage`, then relay it.
    let bytes = match tokio::time::timeout(UPSTREAM_BODY_TIMEOUT, response.bytes()).await {
        Ok(Ok(bytes)) => bytes,
        Ok(Err(e)) => {
            record_usage(
                &state,
                UsageRecordInput {
                    key_id: key_id.clone(),
                    provider_id: provider.view.id.clone(),
                    request_id: request_id.clone(),
                    model: model.clone(),
                    usage: None,
                    status_code: StatusCode::BAD_GATEWAY.as_u16(),
                    latency_ms: started.elapsed().as_millis() as i64,
                    source: "upstream_error",
                    created_at: now_secs(),
                },
            );
            return proxy_error(
                StatusCode::BAD_GATEWAY,
                "upstream_read_error",
                format!("读取上游响应失败：{}", short_error(&e)),
            );
        }
        Err(_) => {
            record_usage(
                &state,
                UsageRecordInput {
                    key_id: key_id.clone(),
                    provider_id: provider.view.id.clone(),
                    request_id: request_id.clone(),
                    model: model.clone(),
                    usage: None,
                    status_code: StatusCode::GATEWAY_TIMEOUT.as_u16(),
                    latency_ms: started.elapsed().as_millis() as i64,
                    source: "upstream_error",
                    created_at: now_secs(),
                },
            );
            return proxy_error(
                StatusCode::GATEWAY_TIMEOUT,
                "upstream_timeout",
                "等待上游响应超时",
            );
        }
    };
    let usage = serde_json::from_slice::<Value>(&bytes)
        .ok()
        .and_then(|value| TokenUsage::from_response(&value));
    record_usage(
        &state,
        UsageRecordInput {
            key_id,
            provider_id: provider.view.id.clone(),
            request_id: request_id.clone(),
            model,
            usage,
            status_code: upstream_status.as_u16(),
            latency_ms: started.elapsed().as_millis() as i64,
            source: if usage.is_some() {
                "upstream"
            } else {
                "missing"
            },
            created_at: now_secs(),
        },
    );
    let content_type = if content_type.is_empty() {
        "application/json".to_string()
    } else {
        content_type
    };
    Response::builder()
        .status(status)
        .header(CONTENT_TYPE, content_type)
        .header("x-vaultkey-request-id", request_id)
        .body(Body::from(bytes))
        .unwrap_or_else(|_| proxy_error(StatusCode::BAD_GATEWAY, "upstream_error", "上游响应无效"))
}

fn short_error(error: &reqwest::Error) -> String {
    if error.is_timeout() {
        "连接超时".to_string()
    } else if error.is_connect() {
        "连接失败".to_string()
    } else {
        "请求失败".to_string()
    }
}

fn record_usage(state: &AppState, input: UsageRecordInput) {
    if let Err(e) = state.store.record_usage(input) {
        tracing::error!(error = %e, "写入用量记录失败");
    }
}

/// Incremental SSE parser: only `data:` JSON lines that carry a non-null
/// `usage` object matter. Chunk boundaries are arbitrary; lines are buffered.
struct SseUsageParser {
    buffer: Vec<u8>,
    usage: Option<TokenUsage>,
}

impl SseUsageParser {
    fn new() -> Self {
        Self {
            buffer: Vec::new(),
            usage: None,
        }
    }

    fn feed(&mut self, chunk: &[u8]) {
        self.buffer.extend_from_slice(chunk);
        while let Some(pos) = self.buffer.iter().position(|b| *b == b'\n') {
            let line: Vec<u8> = self.buffer.drain(..=pos).collect();
            self.parse_line(&line);
        }
        // A malformed upstream could send an unbounded line without newlines;
        // usage metadata is small, so do not retain garbage forever.
        if self.buffer.len() > 4 * 1024 * 1024 {
            self.buffer.clear();
        }
    }

    fn finish(&mut self) {
        if !self.buffer.is_empty() {
            let line = std::mem::take(&mut self.buffer);
            self.parse_line(&line);
        }
    }

    fn parse_line(&mut self, line: &[u8]) {
        let text = String::from_utf8_lossy(line);
        let Some(data) = text.trim().strip_prefix("data:") else {
            return;
        };
        let data = data.trim();
        if data.is_empty() || data == "[DONE]" {
            return;
        }
        if let Ok(value) = serde_json::from_str::<Value>(data)
            && let Some(usage) = TokenUsage::from_response(&value)
        {
            self.usage = Some(usage);
        }
    }

    fn usage(&self) -> Option<TokenUsage> {
        self.usage
    }
}

/// Persists usage even if the client disconnects mid-stream (Drop runs on
/// cancellation of the response body).
struct StreamGuard {
    state: Arc<AppState>,
    request_id: String,
    key_id: String,
    provider_id: String,
    model: String,
    status_code: u16,
    started: Instant,
    usage: Option<TokenUsage>,
    source: &'static str,
    finished: bool,
}

impl StreamGuard {
    fn set_usage(&mut self, usage: Option<TokenUsage>) {
        if let Some(u) = usage {
            self.usage = Some(u);
            self.source = "upstream";
        }
    }

    fn mark_stream_error(&mut self) {
        if self.usage.is_none() {
            self.source = "stream_error";
        }
    }

    fn finish(&mut self) {
        if self.finished {
            return;
        }
        self.finished = true;
        record_usage(
            &self.state,
            UsageRecordInput {
                key_id: self.key_id.clone(),
                provider_id: self.provider_id.clone(),
                request_id: self.request_id.clone(),
                model: self.model.clone(),
                usage: self.usage,
                status_code: self.status_code,
                latency_ms: self.started.elapsed().as_millis() as i64,
                source: self.source,
                created_at: now_secs(),
            },
        );
    }
}

impl Drop for StreamGuard {
    fn drop(&mut self) {
        self.finish();
    }
}

/// Build a standalone proxy server (used by tests and the daemon).
pub async fn serve(
    listener: tokio::net::TcpListener,
    state: Arc<AppState>,
) -> Result<(), std::io::Error> {
    axum::serve(
        listener,
        router(state).into_make_service_with_connect_info::<SocketAddr>(),
    )
    .await
}

/// Convenience URL for a config's proxy.
pub fn base_url(config: &AppConfig) -> String {
    format!("{}/v1", config.proxy_url())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn peer_policy_allows_only_local_and_private_addresses() {
        for ip in [
            "127.0.0.1",
            "::1",
            "10.1.2.3",
            "172.16.0.5",
            "172.31.255.254",
            "192.168.1.20",
            "169.254.1.2",
            "100.64.0.1",
            "100.127.255.254",
            "fc00::1",
            "fd12:3456::1",
            "fe80::1",
            "::ffff:192.168.1.5",
        ] {
            assert!(peer_allowed(ip.parse().unwrap()), "{ip} should be allowed");
        }
        for ip in [
            "8.8.8.8",
            "1.1.1.1",
            "172.32.0.1",
            "100.128.0.1",
            "203.0.113.7",
            "2001:4860:4860::8888",
            "::ffff:8.8.8.8",
        ] {
            assert!(!peer_allowed(ip.parse().unwrap()), "{ip} should be denied");
        }
    }

    #[test]
    fn sse_parser_handles_split_chunks_and_ignores_null_usage() {
        let mut parser = SseUsageParser::new();
        parser.feed(b"data: {\"choices\":[{\"delta\":{\"content\":\"hi\"}}],\"usage\":null}\n\n");
        assert!(parser.usage().is_none());
        parser
            .feed(b"data: {\"choices\":[],\"usage\":{\"prompt_tokens\":12,\"completion_tokens\":");
        parser.feed(b"5,\"total_tokens\":17,\"prompt_tokens_details\":{\"cached_tokens\":3}}}\n\ndata: [DONE]\n\n");
        let usage = parser.usage().expect("usage parsed across chunk boundary");
        assert_eq!(usage.input_tokens, 12);
        assert_eq!(usage.output_tokens, 5);
        assert_eq!(usage.total_tokens, 17);
        assert_eq!(usage.cached_input_tokens, 3);
    }

    #[test]
    fn sse_parser_reads_deepseek_cache_fields_and_done_line() {
        let mut parser = SseUsageParser::new();
        parser.feed(b"data: {\"usage\":{\"prompt_tokens\":100,\"completion_tokens\":20,\"total_tokens\":120,\"prompt_cache_hit_tokens\":40}}");
        parser.finish();
        let usage = parser.usage().unwrap();
        assert_eq!(usage.cached_input_tokens, 40);
        assert_eq!(usage.total_tokens, 120);
    }
}
