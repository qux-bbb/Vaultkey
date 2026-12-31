//! Loopback-only admin API (`127.0.0.1:8788` by default).
//!
//! Protected by a random per-install admin token (`admin.token`) and a Host
//! check. No CORS headers are sent: browser pages cannot read responses.

use std::sync::Arc;
use std::time::Duration;

use axum::extract::{DefaultBodyLimit, Path, Query, Request, State};
use axum::http::{StatusCode, header};
use axum::middleware::{self, Next};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, patch, post};
use axum::{Json, Router};
use serde::Deserialize;
use serde_json::{Value, json};
use subtle::ConstantTimeEq;

use crate::models::*;
use crate::service::{fetch_models, test_provider};
use crate::state::AppState;
use crate::store::StoreError;
use crate::util::{normalize_base_url, validate_base_url};

const ADMIN_BODY_LIMIT: usize = 2 * 1024 * 1024;

pub fn router(state: Arc<AppState>) -> Router {
    let protected = Router::new()
        .route("/admin/overview", get(overview))
        .route(
            "/admin/providers",
            get(list_providers).post(create_provider),
        )
        .route("/admin/providers/models", post(fetch_provider_models))
        .route(
            "/admin/providers/{id}",
            patch(update_provider).delete(delete_provider),
        )
        .route("/admin/providers/{id}/test", post(test_provider_endpoint))
        .route("/admin/providers/{id}/reveal", post(reveal_provider_key))
        .route("/admin/keys", get(list_keys).post(create_key))
        .route("/admin/keys/{id}", get(get_key).patch(update_key))
        .route("/admin/keys/{id}/reveal", post(reveal_key))
        .route("/admin/keys/{id}/rotate", post(rotate_key))
        .route("/admin/keys/{id}/revoke", post(revoke_key))
        .route("/admin/keys/{id}/usage", get(key_usage))
        .route("/admin/usage/daily", get(daily_overview))
        .route("/admin/audit", get(list_audit))
        .route("/admin/shutdown", post(shutdown))
        .route_layer(middleware::from_fn_with_state(state.clone(), require_admin));

    Router::new()
        .route("/health", get(health))
        .merge(protected)
        .with_state(state)
        .layer(DefaultBodyLimit::max(ADMIN_BODY_LIMIT))
}

async fn health() -> Json<Value> {
    Json(json!({
        "ok": true,
        "app": "Vaultkey",
        "version": env!("CARGO_PKG_VERSION"),
    }))
}

/// Host + admin-token guard for every `/admin/*` route.
async fn require_admin(
    State(state): State<Arc<AppState>>,
    request: Request,
    next: Next,
) -> Response {
    let host_ok = request
        .headers()
        .get(header::HOST)
        .and_then(|value| value.to_str().ok())
        .map(|host| {
            let name = host.split(':').next().unwrap_or(host);
            name.eq_ignore_ascii_case("localhost") || name == "127.0.0.1" || name == "[::1]"
        })
        .unwrap_or(false);
    if !host_ok {
        return error_response(
            StatusCode::FORBIDDEN,
            "forbidden_host",
            "管理 API 只接受本机回环地址访问",
        );
    }
    let supplied = request
        .headers()
        .get("x-vaultkey-admin-token")
        .and_then(|value| value.to_str().ok())
        .unwrap_or("");
    let expected = state.admin_token.as_bytes();
    let valid: bool =
        supplied.len() == expected.len() && bool::from(supplied.as_bytes().ct_eq(expected));
    if !valid {
        return error_response(
            StatusCode::UNAUTHORIZED,
            "unauthorized",
            "缺少或错误的管理令牌",
        );
    }
    next.run(request).await
}

fn error_response(status: StatusCode, code: &str, message: impl Into<String>) -> Response {
    (status, Json(ErrorEnvelope::new(code, message))).into_response()
}

fn store_error(error: StoreError) -> Response {
    let status =
        StatusCode::from_u16(error.http_status()).unwrap_or(StatusCode::INTERNAL_SERVER_ERROR);
    let message = error.to_string();
    // Internal errors can include database details; still log them server-side.
    if status.is_server_error() {
        tracing::error!(error = %message, "管理 API 内部错误");
    }
    (
        status,
        Json(ErrorEnvelope::new(error.error_code(), message)),
    )
        .into_response()
}

// ---------------------------------------------------------------------------
// Overview
// ---------------------------------------------------------------------------

async fn overview(State(state): State<Arc<AppState>>) -> Response {
    match state.store.overview(
        &state.config,
        state.master_key.protection(),
        state.started_at,
    ) {
        Ok(overview) => Json(overview).into_response(),
        Err(e) => store_error(e),
    }
}

// ---------------------------------------------------------------------------
// Providers
// ---------------------------------------------------------------------------

async fn list_providers(State(state): State<Arc<AppState>>) -> Response {
    match state.store.list_providers() {
        Ok(list) => Json(list).into_response(),
        Err(e) => store_error(e),
    }
}

async fn create_provider(
    State(state): State<Arc<AppState>>,
    Json(req): Json<CreateProviderRequest>,
) -> Response {
    match state.store.create_provider(&state.master_key, req) {
        Ok(provider) => (StatusCode::CREATED, Json(provider)).into_response(),
        Err(e) => store_error(e),
    }
}

async fn update_provider(
    State(state): State<Arc<AppState>>,
    Path(id): Path<String>,
    Json(req): Json<UpdateProviderRequest>,
) -> Response {
    match state.store.update_provider(&state.master_key, &id, req) {
        Ok(provider) => Json(provider).into_response(),
        Err(e) => store_error(e),
    }
}

async fn delete_provider(State(state): State<Arc<AppState>>, Path(id): Path<String>) -> Response {
    match state.store.delete_provider(&id) {
        Ok(()) => Json(json!({"ok": true})).into_response(),
        Err(e) => store_error(e),
    }
}

async fn test_provider_endpoint(
    State(state): State<Arc<AppState>>,
    Path(id): Path<String>,
) -> Response {
    let secret = match state.store.get_provider_secret(&state.master_key, &id) {
        Ok(secret) => secret,
        Err(e) => return store_error(e),
    };
    let result = test_provider(&state.http, &secret).await;
    Json(result).into_response()
}

/// Fetch model IDs from an upstream `/models` endpoint for the provider
/// editor. Uses the submitted (possibly unsaved) Base URL and headers, plus
/// the submitted API key or the stored key of `provider_id` when it is empty.
async fn fetch_provider_models(
    State(state): State<Arc<AppState>>,
    Json(req): Json<ProviderModelsRequest>,
) -> Response {
    if let Err(message) = validate_base_url(&req.base_url) {
        return error_response(StatusCode::BAD_REQUEST, "validation_error", message);
    }
    let base_url = normalize_base_url(&req.base_url);
    let kind = if req.kind.trim().is_empty() {
        req.provider_id
            .as_deref()
            .and_then(|id| state.store.get_provider_view(id).ok())
            .map(|provider| provider.kind)
            .unwrap_or_default()
    } else {
        req.kind.trim().to_string()
    };
    let api_key = match req
        .api_key
        .as_deref()
        .map(str::trim)
        .filter(|key| !key.is_empty())
    {
        Some(key) => key.to_string(),
        None => match req.provider_id.as_deref() {
            Some(id) => match state.store.get_provider_secret(&state.master_key, id) {
                Ok(secret) => secret.api_key,
                Err(error) => return store_error(error),
            },
            None => {
                return error_response(
                    StatusCode::BAD_REQUEST,
                    "validation_error",
                    "请先填写 API key，或指定已保存的上游服务",
                );
            }
        },
    };
    match fetch_models(&state.http, &kind, &base_url, &api_key, &req.extra_headers).await {
        Ok(models) => Json(ProviderModelsResponse { models }).into_response(),
        Err(message) => error_response(StatusCode::BAD_GATEWAY, "models_fetch_failed", message),
    }
}

/// Explicitly reveal the saved upstream API key (audited in provider_access_log).
async fn reveal_provider_key(
    State(state): State<Arc<AppState>>,
    Path(id): Path<String>,
) -> Response {
    match state.store.reveal_provider_key(&state.master_key, &id) {
        Ok(secret) => Json(SecretResponse { secret }).into_response(),
        Err(e) => store_error(e),
    }
}

// ---------------------------------------------------------------------------
// Virtual keys
// ---------------------------------------------------------------------------

async fn list_keys(State(state): State<Arc<AppState>>) -> Response {
    match state.store.list_keys() {
        Ok(keys) => Json(keys).into_response(),
        Err(e) => store_error(e),
    }
}

async fn create_key(
    State(state): State<Arc<AppState>>,
    Json(req): Json<CreateKeyRequest>,
) -> Response {
    match state.store.create_virtual_key(&state.master_key, req) {
        Ok((key, secret)) => {
            (StatusCode::CREATED, Json(CreateKeyResponse { key, secret })).into_response()
        }
        Err(e) => store_error(e),
    }
}

async fn get_key(State(state): State<Arc<AppState>>, Path(id): Path<String>) -> Response {
    match state.store.get_key_view(&id) {
        Ok(key) => Json(key).into_response(),
        Err(e) => store_error(e),
    }
}

async fn update_key(
    State(state): State<Arc<AppState>>,
    Path(id): Path<String>,
    Json(req): Json<UpdateKeyRequest>,
) -> Response {
    match state.store.update_key(&id, req) {
        Ok(key) => Json(key).into_response(),
        Err(e) => store_error(e),
    }
}

async fn reveal_key(State(state): State<Arc<AppState>>, Path(id): Path<String>) -> Response {
    match state.store.reveal_key(&state.master_key, &id) {
        Ok(secret) => Json(SecretResponse { secret }).into_response(),
        Err(e) => store_error(e),
    }
}

async fn rotate_key(State(state): State<Arc<AppState>>, Path(id): Path<String>) -> Response {
    match state.store.rotate_key(&state.master_key, &id) {
        Ok((key, secret)) => Json(RotateKeyResponse { key, secret }).into_response(),
        Err(e) => store_error(e),
    }
}

async fn revoke_key(State(state): State<Arc<AppState>>, Path(id): Path<String>) -> Response {
    match state.store.revoke_key(&id) {
        Ok(key) => Json(key).into_response(),
        Err(e) => store_error(e),
    }
}

#[derive(Deserialize)]
struct UsageQuery {
    #[serde(default = "default_usage_days")]
    days: i64,
}

fn default_usage_days() -> i64 {
    30
}

async fn key_usage(
    State(state): State<Arc<AppState>>,
    Path(id): Path<String>,
    Query(query): Query<UsageQuery>,
) -> Response {
    match state.store.key_usage(&id, query.days) {
        Ok(usage) => Json(usage).into_response(),
        Err(e) => store_error(e),
    }
}

async fn daily_overview(
    State(state): State<Arc<AppState>>,
    Query(query): Query<UsageQuery>,
) -> Response {
    match state.store.daily_overview(query.days) {
        Ok(days) => Json(days).into_response(),
        Err(e) => store_error(e),
    }
}

#[derive(Deserialize)]
struct AuditQuery {
    key_id: Option<String>,
    #[serde(default = "default_audit_limit")]
    limit: i64,
}

fn default_audit_limit() -> i64 {
    100
}

async fn list_audit(
    State(state): State<Arc<AppState>>,
    Query(query): Query<AuditQuery>,
) -> Response {
    match state.store.list_audit(query.key_id.as_deref(), query.limit) {
        Ok(entries) => Json(entries).into_response(),
        Err(e) => store_error(e),
    }
}

async fn shutdown(State(state): State<Arc<AppState>>) -> Response {
    let notify = state.shutdown.clone();
    // Give the HTTP response a moment to flush before the daemon exits.
    tokio::spawn(async move {
        tokio::time::sleep(Duration::from_millis(250)).await;
        notify.notify_waiters();
    });
    Json(json!({"ok": true})).into_response()
}

/// Serve the admin API on an already-bound listener.
pub async fn serve(
    listener: tokio::net::TcpListener,
    state: Arc<AppState>,
) -> Result<(), std::io::Error> {
    axum::serve(listener, router(state)).await
}
