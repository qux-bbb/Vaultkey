//! Core storage/encryption tests and an end-to-end proxy test against a mock
//! OpenAI-compatible upstream.

use std::collections::BTreeMap;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use axum::body::Body;
use axum::extract::State;
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum::{Json, Router};
use bytes::Bytes;
use serde_json::{Value, json};
use tempfile::tempdir;
use tokio::net::TcpListener;

use vaultkey::config::{AppConfig, AppPaths};
use vaultkey::crypto::MasterKey;
use vaultkey::models::*;
use vaultkey::state::AppState;
use vaultkey::store::{Store, key_status};
use vaultkey::util::now_secs;

fn contains(haystack: &[u8], needle: &[u8]) -> bool {
    haystack
        .windows(needle.len())
        .any(|window| window == needle)
}

#[test]
fn crypto_store_and_key_lifecycle() {
    let dir = tempdir().unwrap();
    let paths = AppPaths::new(dir.path().to_path_buf());
    let master = MasterKey::load_or_create(&paths).unwrap();
    #[cfg(windows)]
    assert_eq!(master.protection(), "windows-dpapi");
    #[cfg(not(windows))]
    assert_eq!(master.protection(), "file-0600");

    // Authenticated encryption: wrong AAD fails, fresh nonce each time.
    let sealed = master.encrypt(b"sk-secret-value", b"aad-one").unwrap();
    assert_eq!(
        master.decrypt(&sealed, b"aad-one").unwrap(),
        b"sk-secret-value"
    );
    assert!(master.decrypt(&sealed, b"aad-two").is_err());
    assert_ne!(
        sealed,
        master.encrypt(b"sk-secret-value", b"aad-one").unwrap()
    );

    // Reloading the persisted key decrypts the same blob.
    drop(master);
    let master = MasterKey::load_or_create(&paths).unwrap();
    assert_eq!(
        master.decrypt(&sealed, b"aad-one").unwrap(),
        b"sk-secret-value"
    );

    let store = Store::open(&paths.db_path).unwrap();
    let upstream_key = "sk-upstream-secret-plaintext-9876";
    let provider = store
        .create_provider(
            &master,
            CreateProviderRequest {
                name: " DeepSeek 主账号 ".into(),
                kind: "deepseek".into(),
                base_url: " https://api.deepseek.com/v1/ ".into(),
                api_key: upstream_key.into(),
                allowed_models: vec![
                    "deepseek-v4-pro".into(),
                    "deepseek-flash".into(),
                    "deepseek-flash".into(),
                ],
                extra_headers: BTreeMap::new(),
                enabled: None,
                inject_stream_usage: None,
            },
        )
        .unwrap();
    assert_eq!(provider.name, "DeepSeek 主账号");
    assert_eq!(provider.base_url, "https://api.deepseek.com/v1");
    assert_eq!(provider.key_hint, "••••9876");
    assert_eq!(
        provider.allowed_models,
        ["deepseek-flash", "deepseek-v4-pro"]
    );
    assert!(
        !serde_json::to_string(&provider)
            .unwrap()
            .contains(upstream_key)
    );

    let secret = store.get_provider_secret(&master, &provider.id).unwrap();
    assert_eq!(secret.api_key, upstream_key);
    // Explicit user-initiated reveal returns the same plaintext and is audited.
    assert_eq!(
        store.reveal_provider_key(&master, &provider.id).unwrap(),
        upstream_key
    );
    assert!(store.reveal_provider_key(&master, "prv_missing").is_err());

    let (key, key_secret) = store
        .create_virtual_key(
            &master,
            CreateKeyRequest {
                name: "预算临时 key".into(),
                provider_id: provider.id.clone(),
                expires_at: None,
                activation_window_seconds: None,
                max_tokens_total: Some(30),
                max_requests_per_min: Some(5),
                allowed_models: vec!["deepseek-flash".into()],
                temporary: true,
            },
        )
        .unwrap();
    assert!(key_secret.starts_with("vk_"));
    assert!(key_secret.contains(&key.id));
    assert_ne!(key.key_prefix, key_secret);
    assert_eq!(key.status, "active");
    assert!(key.temporary);
    assert_eq!(key.limits.activation_window_seconds, Some(3600));
    assert_eq!(key.allowed_models, ["deepseek-flash"]);
    let now = now_secs();
    let expires = key.expires_at.unwrap();
    assert!(expires > now + 23 * 3600 && expires <= now + 24 * 3600 + 5);

    // Plaintext secrets must not appear in the database or WAL.
    for candidate in [
        paths.db_path.clone(),
        paths.db_path.with_extension("db-wal"),
    ] {
        if let Ok(raw) = std::fs::read(&candidate) {
            assert!(
                !contains(&raw, upstream_key.as_bytes()),
                "upstream key leaked in {candidate:?}"
            );
            assert!(
                !contains(&raw, key_secret.as_bytes()),
                "virtual key leaked in {candidate:?}"
            );
        }
    }

    assert_eq!(store.reveal_key(&master, &key.id).unwrap(), key_secret);
    let audit = store.list_audit(Some(&key.id), 20).unwrap();
    assert!(audit.iter().any(|entry| entry.action == "create"));
    assert!(audit.iter().any(|entry| entry.action == "reveal"));

    // Provider in use cannot be deleted.
    assert!(store.delete_provider(&provider.id).is_err());

    // Usage accounting and derived "exhausted" state.
    store
        .record_usage(UsageRecordInput {
            key_id: key.id.clone(),
            provider_id: provider.id.clone(),
            request_id: "req-test-1".into(),
            model: "deepseek-flash".into(),
            usage: Some(TokenUsage {
                input_tokens: 20,
                output_tokens: 15,
                total_tokens: 35,
                cached_input_tokens: 3,
            }),
            status_code: 200,
            latency_ms: 123,
            source: "upstream",
            created_at: now_secs(),
        })
        .unwrap();
    let view = store.get_key_view(&key.id).unwrap();
    assert_eq!(view.status, "exhausted");
    assert_eq!(view.usage.total_tokens, 35);
    assert_eq!(view.usage.requests, 1);
    assert_eq!(view.usage.cached_input_tokens, 3);
    assert_eq!(view.usage.missing_usage_requests, 0);

    let usage = store.key_usage(&key.id, 7).unwrap();
    assert_eq!(usage.days.len(), 7);
    assert_eq!(usage.days.last().unwrap().total_tokens, 35);
    assert_eq!(usage.days.iter().map(|d| d.total_tokens).sum::<i64>(), 35);

    let revoked = store.revoke_key(&key.id).unwrap();
    assert_eq!(revoked.status, "revoked");
    assert!(revoked.revoked_at.is_some());
    assert!(store.rotate_key(&master, &key.id).is_err());
    assert!(
        store
            .update_key(
                &key.id,
                UpdateKeyRequest {
                    name: "不能编辑".into(),
                    expires_at: None,
                    max_tokens_total: None,
                    max_requests_per_min: None,
                    allowed_models: None,
                }
            )
            .is_err()
    );

    // Rotating an active key invalidates the old token immediately.
    let (key2, secret2) = store
        .create_virtual_key(
            &master,
            CreateKeyRequest {
                name: "rotate-me".into(),
                provider_id: provider.id.clone(),
                expires_at: Some(now + 3600),
                activation_window_seconds: Some(3600),
                max_tokens_total: None,
                max_requests_per_min: None,
                allowed_models: vec!["deepseek-flash".into(), "deepseek-v4-pro".into()],
                temporary: false,
            },
        )
        .unwrap();
    assert_eq!(key2.limits.activation_window_seconds, Some(3600));
    assert_eq!(key2.expires_at, Some(now + 3600));
    let (rotated, secret2_new) = store.rotate_key(&master, &key2.id).unwrap();
    assert_ne!(secret2_new, secret2);
    assert_eq!(store.reveal_key(&master, &key2.id).unwrap(), secret2_new);
    assert_eq!(rotated.id, key2.id);
    assert_eq!(rotated.status, "active");

    // Editing metadata/limits keeps the secret and usage intact; clearing the
    // expiry makes the key permanent and removes the first-use window.
    let edited = store
        .update_key(
            &key2.id,
            UpdateKeyRequest {
                name: " 改名后的 key ".into(),
                expires_at: Some(now + 7200),
                max_tokens_total: Some(500),
                max_requests_per_min: Some(9),
                allowed_models: None,
            },
        )
        .unwrap();
    assert_eq!(edited.name, "改名后的 key");
    assert_eq!(edited.expires_at, Some(now + 7200));
    assert!(edited.temporary);
    assert_eq!(edited.limits.activation_window_seconds, None);
    assert_eq!(edited.limits.max_tokens_total, Some(500));
    assert_eq!(edited.limits.max_requests_per_min, Some(9));
    assert_eq!(
        store.reveal_key(&master, &key2.id).unwrap(),
        secret2_new,
        "editing must not rotate the secret"
    );
    let cleared = store
        .update_key(
            &key2.id,
            UpdateKeyRequest {
                name: "永久 key".into(),
                expires_at: None,
                max_tokens_total: None,
                max_requests_per_min: Some(3),
                allowed_models: None,
            },
        )
        .unwrap();
    assert_eq!(cleared.expires_at, None);
    assert!(!cleared.temporary);
    assert_eq!(cleared.limits.max_tokens_total, None);
    assert_eq!(cleared.limits.max_requests_per_min, Some(3));
    for invalid in [
        UpdateKeyRequest {
            name: "bad".into(),
            expires_at: None,
            max_tokens_total: Some(0),
            max_requests_per_min: None,
            allowed_models: None,
        },
        UpdateKeyRequest {
            name: "bad".into(),
            expires_at: Some(now - 1),
            max_tokens_total: None,
            max_requests_per_min: None,
            allowed_models: None,
        },
        UpdateKeyRequest {
            name: "   ".into(),
            expires_at: None,
            max_tokens_total: None,
            max_requests_per_min: None,
            allowed_models: None,
        },
    ] {
        assert!(store.update_key(&key2.id, invalid).is_err());
    }

    // Pure lifecycle derivation.
    assert_eq!(
        key_status(100, None, Some(100), 0, None, None, None, 0),
        "expired"
    );
    assert_eq!(
        key_status(100, None, None, 50, None, Some(30), None, 0),
        "expired"
    );
    assert_eq!(
        key_status(100, None, None, 90, None, Some(30), None, 0),
        "active"
    );
    assert_eq!(
        key_status(100, None, None, 90, Some(95), Some(30), Some(10), 10),
        "exhausted"
    );
    assert_eq!(
        key_status(100, Some(1), None, 0, None, None, None, 0),
        "revoked"
    );

    // Provider update: rotate the upstream key and clear its default model.
    let spare = store
        .create_provider(
            &master,
            CreateProviderRequest {
                name: "临时上游".into(),
                kind: "openai_compat".into(),
                base_url: "https://example.com/v1".into(),
                api_key: "sk-old-1111".into(),
                allowed_models: vec!["old-model".into(), "new-model".into()],
                extra_headers: BTreeMap::new(),
                enabled: Some(true),
                inject_stream_usage: Some(true),
            },
        )
        .unwrap();
    let updated = store
        .update_provider(
            &master,
            &spare.id,
            UpdateProviderRequest {
                name: Some("改名后的上游".into()),
                kind: Some("opencode_go".into()),
                base_url: Some("https://example.com/v1/".into()),
                api_key: Some("sk-new-9999".into()),
                allowed_models: Some(vec!["kept-model".into(), "kept-model".into()]),
                extra_headers: Some(BTreeMap::from([(
                    "x-opencode-session".to_string(),
                    "session-demo".to_string(),
                )])),
                enabled: Some(false),
                inject_stream_usage: Some(false),
            },
        )
        .unwrap();
    assert_eq!(updated.name, "改名后的上游");
    assert_eq!(updated.kind, "opencode_go");
    assert_eq!(updated.key_hint, "••••9999");
    assert_eq!(updated.allowed_models, ["kept-model"]);
    assert!(!updated.enabled);
    assert!(!updated.inject_stream_usage);
    assert_eq!(updated.extra_headers["x-opencode-session"], "session-demo");
    assert_eq!(
        store
            .get_provider_secret(&master, &spare.id)
            .unwrap()
            .api_key,
        "sk-new-9999"
    );
    store.delete_provider(&spare.id).unwrap();
    assert!(
        store
            .list_providers()
            .unwrap()
            .iter()
            .all(|p| p.id != spare.id)
    );
}

// ---------------------------------------------------------------------------
// Mock upstream + HTTP helpers
// ---------------------------------------------------------------------------

#[derive(Clone, Default)]
struct Mock {
    requests: Arc<Mutex<Vec<Value>>>,
}

impl Mock {
    fn record(&self, endpoint: &str, headers: &HeaderMap, body: &Value) {
        let entry = json!({
            "endpoint": endpoint,
            "authorization": headers.get("authorization").and_then(|v| v.to_str().ok()),
            "x_test_header": headers.get("x-test-header").and_then(|v| v.to_str().ok()),
            "x_opencode_session": headers.get("x-opencode-session").and_then(|v| v.to_str().ok()),
            "body": body,
        });
        self.requests.lock().unwrap().push(entry);
    }

    fn count(&self, endpoint: &str) -> usize {
        self.requests
            .lock()
            .unwrap()
            .iter()
            .filter(|entry| entry["endpoint"] == endpoint)
            .count()
    }

    fn last(&self, endpoint: &str) -> Value {
        self.requests
            .lock()
            .unwrap()
            .iter()
            .rev()
            .find(|entry| entry["endpoint"] == endpoint)
            .cloned()
            .expect("mock received a request")
    }
}

async fn mock_models(State(mock): State<Mock>, headers: HeaderMap) -> Json<Value> {
    mock.record("models", &headers, &Value::Null);
    Json(json!({
        "object": "list",
        "data": [{"id": "mock-model", "object": "model", "owned_by": "mock"}]
    }))
}

async fn mock_chat(
    State(mock): State<Mock>,
    headers: HeaderMap,
    Json(body): Json<Value>,
) -> Response {
    mock.record("chat", &headers, &body);
    let model = body["model"].as_str().unwrap_or("");

    if model == "bad-model" {
        return (
            StatusCode::BAD_REQUEST,
            Json(json!({
                "error": {
                    "message": "model `bad-model` does not exist",
                    "type": "invalid_request_error",
                    "code": "model_not_found"
                }
            })),
        )
            .into_response();
    }

    if body["stream"].as_bool().unwrap_or(false) {
        let include_usage = model != "no-usage-stream";
        let frames = if include_usage {
            vec![
                "data: {\"id\":\"cmpl-1\",\"object\":\"chat.completion.chunk\",\"choices\":[{\"index\":0,\"delta\":{\"role\":\"assistant\",\"content\":\"Hel\"}}],\"usage\":null}\n\n".to_string(),
                "data: {\"id\":\"cmpl-1\",\"object\":\"chat.completion.chunk\",\"choices\":[{\"index\":0,\"delta\":{\"content\":\"lo\"}}],\"usage\":null}\n\n".to_string(),
                "data: {\"id\":\"cmpl-1\",\"object\":\"chat.completion.chunk\",\"choices\":[],\"usage\":{\"prompt_tokens\":20,\"completion_tokens\":4,\"total_tokens\":24,\"prompt_tokens_details\":{\"cached_tokens\":1}}}\n\n".to_string(),
                "data: [DONE]\n\n".to_string(),
            ]
        } else {
            vec![
                "data: {\"id\":\"cmpl-2\",\"choices\":[{\"index\":0,\"delta\":{\"content\":\"streamed\"}}]}\n\n".to_string(),
                "data: [DONE]\n\n".to_string(),
            ]
        };
        let stream = async_stream::stream! {
            for frame in frames {
                yield Ok::<Bytes, std::io::Error>(Bytes::from(frame));
            }
        };
        return Response::builder()
            .status(200)
            .header("content-type", "text/event-stream")
            .body(Body::from_stream(stream))
            .unwrap();
    }

    // Deliberately vary byte chunking with usage attached to a single chunk.
    if model == "no-usage" {
        return Json(json!({
            "id": "cmpl-no-usage",
            "object": "chat.completion",
            "choices": [{"index": 0, "message": {"role": "assistant", "content": "hi"}, "finish_reason": "stop"}]
        }))
        .into_response();
    }

    Json(json!({
        "id": "cmpl-3",
        "object": "chat.completion",
        "model": "mock-model",
        "choices": [{"index": 0, "message": {"role": "assistant", "content": "hi from mock"}, "finish_reason": "stop"}],
        "usage": {
            "prompt_tokens": 10,
            "completion_tokens": 5,
            "total_tokens": 15,
            "prompt_tokens_details": {"cached_tokens": 2}
        }
    }))
    .into_response()
}

async fn admin_get(
    client: &reqwest::Client,
    admin: &str,
    token: &str,
    path: &str,
) -> reqwest::Response {
    client
        .get(format!("{admin}{path}"))
        .header("x-vaultkey-admin-token", token)
        .send()
        .await
        .unwrap()
}

async fn admin_post(
    client: &reqwest::Client,
    admin: &str,
    token: &str,
    path: &str,
    body: &Value,
) -> reqwest::Response {
    client
        .post(format!("{admin}{path}"))
        .header("x-vaultkey-admin-token", token)
        .json(body)
        .send()
        .await
        .unwrap()
}

async fn admin_post_empty(
    client: &reqwest::Client,
    admin: &str,
    token: &str,
    path: &str,
) -> reqwest::Response {
    client
        .post(format!("{admin}{path}"))
        .header("x-vaultkey-admin-token", token)
        .send()
        .await
        .unwrap()
}

async fn admin_patch(
    client: &reqwest::Client,
    admin: &str,
    token: &str,
    path: &str,
    body: &Value,
) -> reqwest::Response {
    client
        .patch(format!("{admin}{path}"))
        .header("x-vaultkey-admin-token", token)
        .json(body)
        .send()
        .await
        .unwrap()
}

async fn proxy_post(
    client: &reqwest::Client,
    proxy: &str,
    secret: &str,
    body: &Value,
) -> reqwest::Response {
    client
        .post(format!("{proxy}/chat/completions"))
        .header("authorization", format!("Bearer {secret}"))
        .json(body)
        .send()
        .await
        .unwrap()
}

async fn error_code(response: reqwest::Response) -> String {
    let body: Value = response.json().await.unwrap();
    body["error"]["code"].as_str().unwrap_or("").to_string()
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn proxy_end_to_end_with_mock_upstream() {
    // --- mock upstream ---
    let mock_listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let mock_addr = mock_listener.local_addr().unwrap();
    let mock_state = Mock::default();
    let mock_app = Router::new()
        .route("/v1/models", get(mock_models))
        .route("/v1/chat/completions", post(mock_chat))
        .with_state(mock_state.clone());
    let mock_task = tokio::spawn(async move {
        axum::serve(mock_listener, mock_app).await.unwrap();
    });

    // --- Vaultkey servers ---
    let proxy_listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let admin_listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let proxy_port = proxy_listener.local_addr().unwrap().port();
    let admin_port = admin_listener.local_addr().unwrap().port();
    let dir = tempdir().unwrap();
    let config = AppConfig {
        data_dir: dir.path().to_path_buf(),
        proxy_port,
        admin_port,
        proxy_port_explicit: false,
        admin_port_explicit: false,
        proxy_bind: "127.0.0.1".parse().unwrap(),
        proxy_bind_explicit: false,
    };
    let state = AppState::open(config.clone()).unwrap();
    let token = state.admin_token.clone();
    let admin_task = tokio::spawn({
        let state = state.clone();
        async move { vaultkey::admin::serve(admin_listener, state).await.unwrap() }
    });
    let proxy_task = tokio::spawn({
        let state = state.clone();
        async move { vaultkey::proxy::serve(proxy_listener, state).await.unwrap() }
    });

    let admin = format!("http://127.0.0.1:{admin_port}/admin");
    let admin_root = format!("http://127.0.0.1:{admin_port}");
    let proxy = format!("http://127.0.0.1:{proxy_port}/v1");
    let client = reqwest::Client::new();

    // --- admin guard ---
    let no_token = client
        .get(format!("{admin}/providers"))
        .send()
        .await
        .unwrap();
    assert_eq!(no_token.status(), 401);
    let bad_host = client
        .get(format!("{admin}/providers"))
        .header("x-vaultkey-admin-token", &token)
        .header("host", "evil.example")
        .send()
        .await
        .unwrap();
    assert_eq!(bad_host.status(), 403);
    let health: Value = client
        .get(format!("{admin_root}/health"))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(health["ok"], true);
    assert_eq!(health["app"], "Vaultkey");

    // --- provider + connection test ---
    let response = admin_post(
        &client,
        &admin,
        &token,
        "/providers",
        &json!({
            "name": "Mock Upstream",
            "kind": "openai_compat",
            "base_url": format!("http://{mock_addr}/v1"),
            "api_key": "up_secret_1234",
            "allowed_models": ["mock-model", "bad-model", "no-usage", "no-usage-stream"],
            "extra_headers": {"x-test-header": "abc"}
        }),
    )
    .await;
    assert_eq!(response.status(), 201);
    let provider: ProviderView = response.json().await.unwrap();
    assert_eq!(provider.key_hint, "••••1234");
    assert_eq!(
        provider.allowed_models,
        ["bad-model", "mock-model", "no-usage", "no-usage-stream"]
    );
    assert!(
        !serde_json::to_string(&provider)
            .unwrap()
            .contains("up_secret_1234")
    );

    let test: TestResult = admin_post_empty(
        &client,
        &admin,
        &token,
        &format!("/providers/{}/test", provider.id),
    )
    .await
    .json()
    .await
    .unwrap();
    assert!(test.ok, "connection test should pass: {test:?}");
    assert_eq!(test.models, Some(1));
    let models_call = mock_state.last("models");
    assert_eq!(models_call["authorization"], "Bearer up_secret_1234");
    assert_eq!(models_call["x_test_header"], "abc");

    // The configured upstream key can be viewed again through an audited endpoint.
    let revealed_provider: SecretResponse = admin_post_empty(
        &client,
        &admin,
        &token,
        &format!("/providers/{}/reveal", provider.id),
    )
    .await
    .json()
    .await
    .unwrap();
    assert_eq!(revealed_provider.secret, "up_secret_1234");

    // The provider editor can ask Vaultkey to fetch /models either with the
    // stored key of an existing provider or with an unsaved form's key.
    let fetched_saved: ProviderModelsResponse = admin_post(
        &client,
        &admin,
        &token,
        "/providers/models",
        &json!({
            "provider_id": provider.id,
            "base_url": format!("http://{mock_addr}/v1"),
            "extra_headers": {"x-test-header": "abc"}
        }),
    )
    .await
    .json()
    .await
    .unwrap();
    assert_eq!(fetched_saved.models, ["mock-model"]);
    let models_call = mock_state.last("models");
    assert_eq!(models_call["authorization"], "Bearer up_secret_1234");
    assert_eq!(models_call["x_test_header"], "abc");

    let fetched_unsaved: ProviderModelsResponse = admin_post(
        &client,
        &admin,
        &token,
        "/providers/models",
        &json!({
            "base_url": format!("http://{mock_addr}/v1"),
            "api_key": "up_secret_1234",
            "extra_headers": {"x-test-header": "abc"}
        }),
    )
    .await
    .json()
    .await
    .unwrap();
    assert_eq!(fetched_unsaved.models, ["mock-model"]);

    let missing_key = admin_post(
        &client,
        &admin,
        &token,
        "/providers/models",
        &json!({"base_url": format!("http://{mock_addr}/v1")}),
    )
    .await;
    assert_eq!(missing_key.status(), 400);

    // --- key A: temporary, soft budget 30 tokens, 5 rpm ---
    let response = admin_post(
        &client,
        &admin,
        &token,
        "/keys",
        &json!({
            "name": "预算临时 key",
            "provider_id": provider.id,
            "temporary": true,
            "max_tokens_total": 30,
            "max_requests_per_min": 5,
            "allowed_models": ["mock-model"]
        }),
    )
    .await;
    assert_eq!(response.status(), 201);
    let created_a: CreateKeyResponse = response.json().await.unwrap();
    let secret_a = created_a.secret.clone();
    let key_a = created_a.key.clone();
    assert!(secret_a.starts_with("vk_"));
    assert_eq!(key_a.status, "active");
    assert!(key_a.temporary);
    assert_eq!(key_a.limits.max_tokens_total, Some(30));
    assert_eq!(key_a.allowed_models, ["mock-model"]);
    assert_eq!(key_a.limits.activation_window_seconds, Some(3600));

    let invalid_key = admin_post(
        &client,
        &admin,
        &token,
        "/keys",
        &json!({
            "name": "本地模型不在上游允许列表",
            "provider_id": provider.id,
            "allowed_models": ["model-not-in-upstream"]
        }),
    )
    .await;
    assert_eq!(invalid_key.status(), 400);

    let revealed: SecretResponse = admin_post_empty(
        &client,
        &admin,
        &token,
        &format!("/keys/{}/reveal", key_a.id),
    )
    .await
    .json()
    .await
    .unwrap();
    assert_eq!(revealed.secret, secret_a);

    // The key only permits mock-model; another upstream-allowed model is
    // rejected locally without reaching the upstream or creating usage.
    let chats_before = mock_state.count("chat");
    let denied = proxy_post(
        &client,
        &proxy,
        &secret_a,
        &json!({"model": "no-usage", "messages": [{"role": "user", "content": "x"}]}),
    )
    .await;
    assert_eq!(denied.status(), 403);
    assert_eq!(error_code(denied).await, "model_not_allowed");
    assert_eq!(mock_state.count("chat"), chats_before);

    // --- proxy auth failures ---
    let no_auth = client
        .post(format!("{proxy}/chat/completions"))
        .json(&json!({"model": "mock-model", "messages": []}))
        .send()
        .await
        .unwrap();
    assert_eq!(no_auth.status(), 401);
    assert_eq!(error_code(no_auth).await, "missing_api_key");

    let wrong_key = proxy_post(
        &client,
        &proxy,
        "vk_00000000000000_this-is-not-a-real-secret-value",
        &json!({"model": "mock-model", "messages": []}),
    )
    .await;
    assert_eq!(wrong_key.status(), 401);
    assert_eq!(error_code(wrong_key).await, "invalid_api_key");

    // --- non-stream request ---
    let response = proxy_post(
        &client,
        &proxy,
        &secret_a,
        &json!({"model": "mock-model", "messages": [{"role": "user", "content": "hi"}]}),
    )
    .await;
    assert_eq!(response.status(), 200);
    assert!(response.headers().contains_key("x-vaultkey-request-id"));
    let body: Value = response.json().await.unwrap();
    assert_eq!(body["choices"][0]["message"]["content"], "hi from mock");
    assert_eq!(body["usage"]["total_tokens"], 15);
    let call = mock_state.last("chat");
    assert_eq!(call["authorization"], "Bearer up_secret_1234");
    assert_eq!(call["x_test_header"], "abc");
    assert_eq!(call["body"]["stream_options"], Value::Null);

    let view: KeyView = admin_get(&client, &admin, &token, &format!("/keys/{}", key_a.id))
        .await
        .json()
        .await
        .unwrap();
    assert_eq!(view.usage.requests, 1);
    assert_eq!(view.usage.input_tokens, 10);
    assert_eq!(view.usage.output_tokens, 5);
    assert_eq!(view.usage.total_tokens, 15);
    assert_eq!(view.usage.cached_input_tokens, 2);
    assert_eq!(view.usage.missing_usage_requests, 0);
    assert!(view.activated_at.is_some());
    assert!(view.last_used_at.is_some());

    // --- streaming request: gateway injects include_usage and parses SSE usage ---
    let response = proxy_post(
        &client,
        &proxy,
        &secret_a,
        &json!({"model": "mock-model", "stream": true, "messages": [{"role": "user", "content": "hi"}]}),
    )
    .await;
    assert_eq!(response.status(), 200);
    let content_type = response
        .headers()
        .get("content-type")
        .and_then(|v| v.to_str().ok())
        .unwrap_or("")
        .to_string();
    assert!(
        content_type.contains("text/event-stream"),
        "content-type: {content_type}"
    );
    let text = response.text().await.unwrap();
    assert!(
        text.contains("\"content\":\"Hel\""),
        "stream must be relayed as-is: {text}"
    );
    assert!(text.contains("\"content\":\"lo\""));
    assert!(text.contains("data: [DONE]"));
    assert!(text.contains("\"total_tokens\":24"));
    let call = mock_state.last("chat");
    assert_eq!(call["body"]["stream_options"]["include_usage"], true);
    assert_eq!(call["body"]["stream"], true);

    let view: KeyView = admin_get(&client, &admin, &token, &format!("/keys/{}", key_a.id))
        .await
        .json()
        .await
        .unwrap();
    assert_eq!(view.usage.requests, 2);
    assert_eq!(view.usage.input_tokens, 30);
    assert_eq!(view.usage.output_tokens, 9);
    assert_eq!(view.usage.total_tokens, 39);
    assert_eq!(view.usage.cached_input_tokens, 3);

    // --- soft budget exhausted -> next request rejected before hitting upstream ---
    let chats_before = mock_state.count("chat");
    let response = proxy_post(
        &client,
        &proxy,
        &secret_a,
        &json!({"model": "mock-model", "messages": [{"role": "user", "content": "again"}]}),
    )
    .await;
    assert_eq!(response.status(), 429);
    assert_eq!(error_code(response).await, "budget_exhausted");
    assert_eq!(mock_state.count("chat"), chats_before);
    let list: Vec<KeyView> = admin_get(&client, &admin, &token, "/keys")
        .await
        .json()
        .await
        .unwrap();
    assert_eq!(list[0].status, "exhausted");

    // --- key edit: raising the budget revives the key without changing its secret ---
    let edited: KeyView = admin_patch(
        &client,
        &admin,
        &token,
        &format!("/keys/{}", key_a.id),
        &json!({
            "name": " 已编辑的预算 key ",
            "expires_at": null,
            "max_tokens_total": 1000,
            "max_requests_per_min": 9
        }),
    )
    .await
    .json()
    .await
    .unwrap();
    assert_eq!(edited.name, "已编辑的预算 key");
    assert_eq!(edited.status, "active");
    assert_eq!(edited.expires_at, None);
    assert!(!edited.temporary);
    assert_eq!(edited.usage.total_tokens, 39);
    assert_eq!(edited.limits.max_tokens_total, Some(1000));
    assert_eq!(edited.limits.max_requests_per_min, Some(9));
    assert_eq!(edited.limits.activation_window_seconds, None);
    let response = proxy_post(
        &client,
        &proxy,
        &secret_a,
        &json!({"model": "mock-model", "messages": [{"role": "user", "content": "after edit"}]}),
    )
    .await;
    assert_eq!(response.status(), 200, "the existing secret keeps working");
    let edited: KeyView = admin_get(&client, &admin, &token, &format!("/keys/{}", key_a.id))
        .await
        .json()
        .await
        .unwrap();
    assert_eq!(edited.usage.total_tokens, 54);
    for body in [
        json!({"name": "bad", "max_tokens_total": 0}),
        json!({"name": "bad", "max_requests_per_min": 0}),
        json!({"name": "bad", "expires_at": now_secs() - 1}),
        json!({"name": "   "}),
    ] {
        let response = admin_patch(
            &client,
            &admin,
            &token,
            &format!("/keys/{}", key_a.id),
            &body,
        )
        .await;
        assert_eq!(response.status(), 400, "invalid edit: {body}");
    }

    // --- admin rotate: returns the new secret, invalidates the old one, keeps usage ---
    let rotated: RotateKeyResponse = admin_post_empty(
        &client,
        &admin,
        &token,
        &format!("/keys/{}/rotate", key_a.id),
    )
    .await
    .json()
    .await
    .unwrap();
    assert_ne!(rotated.secret, secret_a);
    assert_eq!(rotated.key.id, key_a.id);
    assert_eq!(rotated.key.name, "已编辑的预算 key");
    assert_eq!(rotated.key.usage.total_tokens, 54);
    let old = proxy_post(
        &client,
        &proxy,
        &secret_a,
        &json!({"model": "mock-model", "messages": []}),
    )
    .await;
    assert_eq!(old.status(), 401);
    assert_eq!(error_code(old).await, "invalid_api_key");
    let new = client
        .get(format!("{proxy}/models"))
        .header("authorization", format!("Bearer {}", rotated.secret))
        .send()
        .await
        .unwrap();
    assert_eq!(new.status(), 200);
    let filtered_models: Value = new.json().await.unwrap();
    assert_eq!(
        filtered_models["data"]
            .as_array()
            .unwrap()
            .iter()
            .map(|item| item["id"].as_str().unwrap())
            .collect::<Vec<_>>(),
        ["mock-model"]
    );
    let edited_audit: Vec<AuditEntry> = admin_get(
        &client,
        &admin,
        &token,
        &format!("/audit?key_id={}", key_a.id),
    )
    .await
    .json()
    .await
    .unwrap();
    assert!(edited_audit.iter().any(|entry| entry.action == "update"));
    assert!(edited_audit.iter().any(|entry| entry.action == "rotate"));

    // --- key B: no limits; models passthrough, upstream errors, missing usage ---
    let created_b: CreateKeyResponse = admin_post(
        &client,
        &admin,
        &token,
        "/keys",
        &json!({
            "name": "无限额 key",
            "provider_id": provider.id,
            "allowed_models": ["mock-model", "bad-model", "no-usage", "no-usage-stream"]
        }),
    )
    .await
    .json()
    .await
    .unwrap();
    let secret_b = created_b.secret.clone();
    assert!(!created_b.key.temporary);
    assert_eq!(created_b.key.expires_at, None);
    assert_eq!(
        created_b.key.allowed_models,
        ["bad-model", "mock-model", "no-usage", "no-usage-stream"]
    );

    let response = client
        .get(format!("{proxy}/models"))
        .header("authorization", format!("Bearer {secret_b}"))
        .send()
        .await
        .unwrap();
    assert_eq!(response.status(), 200);
    let models: Value = response.json().await.unwrap();
    assert_eq!(
        models["data"]
            .as_array()
            .unwrap()
            .iter()
            .map(|item| item["id"].as_str().unwrap())
            .collect::<Vec<_>>(),
        ["bad-model", "mock-model", "no-usage", "no-usage-stream"]
    );

    // Missing model is rejected locally.
    let chats_before = mock_state.count("chat");
    let missing_model = proxy_post(
        &client,
        &proxy,
        &secret_b,
        &json!({"messages": [{"role": "user", "content": "x"}]}),
    )
    .await;
    assert_eq!(missing_model.status(), 400);
    assert_eq!(error_code(missing_model).await, "invalid_request");
    assert_eq!(mock_state.count("chat"), chats_before);

    // Narrowing the upstream allowlist immediately narrows the key's effective
    // models without editing the key. Restore it for the later upstream tests.
    let restricted_provider = admin_patch(
        &client,
        &admin,
        &token,
        &format!("/providers/{}", provider.id),
        &json!({"allowed_models": ["mock-model", "bad-model"]}),
    )
    .await;
    assert_eq!(restricted_provider.status(), 200);
    let restricted_models: Value = client
        .get(format!("{proxy}/models"))
        .header("authorization", format!("Bearer {secret_b}"))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(
        restricted_models["data"]
            .as_array()
            .unwrap()
            .iter()
            .map(|item| item["id"].as_str().unwrap())
            .collect::<Vec<_>>(),
        ["bad-model", "mock-model"]
    );
    let chats_before = mock_state.count("chat");
    let denied = proxy_post(
        &client,
        &proxy,
        &secret_b,
        &json!({"model": "no-usage", "messages": [{"role": "user", "content": "x"}]}),
    )
    .await;
    assert_eq!(denied.status(), 403);
    assert_eq!(error_code(denied).await, "model_not_allowed");
    assert_eq!(mock_state.count("chat"), chats_before);
    let restored_provider = admin_patch(
        &client,
        &admin,
        &token,
        &format!("/providers/{}", provider.id),
        &json!({"allowed_models": ["mock-model", "bad-model", "no-usage", "no-usage-stream"]}),
    )
    .await;
    assert_eq!(restored_provider.status(), 200);

    // Upstream 4xx is relayed verbatim and counted as a request with missing usage.
    let response = proxy_post(
        &client,
        &proxy,
        &secret_b,
        &json!({"model": "bad-model", "messages": [{"role": "user", "content": "x"}]}),
    )
    .await;
    assert_eq!(response.status(), 400);
    let error_body: Value = response.json().await.unwrap();
    assert_eq!(error_body["error"]["code"], "model_not_found");

    // 200 response without a usage field must be flagged as missing, not as zero-use success.
    let response = proxy_post(
        &client,
        &proxy,
        &secret_b,
        &json!({"model": "no-usage", "messages": [{"role": "user", "content": "x"}]}),
    )
    .await;
    assert_eq!(response.status(), 200);
    let body: Value = response.json().await.unwrap();
    assert_eq!(body["id"], "cmpl-no-usage");

    // Stream that ends without usage is relayed and flagged as missing.
    let response = proxy_post(
        &client,
        &proxy,
        &secret_b,
        &json!({"model": "no-usage-stream", "stream": true, "messages": [{"role": "user", "content": "x"}]}),
    )
    .await;
    assert_eq!(response.status(), 200);
    let text = response.text().await.unwrap();
    assert!(text.contains("streamed"));
    assert!(text.contains("[DONE]"));

    let view: KeyView = admin_get(
        &client,
        &admin,
        &token,
        &format!("/keys/{}", created_b.key.id),
    )
    .await
    .json()
    .await
    .unwrap();
    assert_eq!(view.usage.requests, 3, "error + no-usage + no-usage-stream");
    assert_eq!(view.usage.missing_usage_requests, 3);
    assert_eq!(view.usage.total_tokens, 0);
    assert_eq!(view.status, "active");

    // Clearing a key's own allowlist makes it unusable until models are
    // checked again, even though its upstream still allows them.
    let emptied = admin_patch(
        &client,
        &admin,
        &token,
        &format!("/keys/{}", created_b.key.id),
        &json!({"name": "无限额 key", "allowed_models": []}),
    )
    .await;
    assert_eq!(emptied.status(), 200);
    let emptied: KeyView = emptied.json().await.unwrap();
    assert!(emptied.allowed_models.is_empty());
    let empty_models: Value = client
        .get(format!("{proxy}/models"))
        .header("authorization", format!("Bearer {secret_b}"))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(empty_models["data"].as_array().unwrap().len(), 0);
    let chats_before = mock_state.count("chat");
    let denied = proxy_post(
        &client,
        &proxy,
        &secret_b,
        &json!({"model": "mock-model", "messages": []}),
    )
    .await;
    assert_eq!(denied.status(), 403);
    assert_eq!(error_code(denied).await, "model_not_allowed");
    assert_eq!(mock_state.count("chat"), chats_before);

    // --- key C: per-minute request limit ---
    let created_c: CreateKeyResponse = admin_post(
        &client,
        &admin,
        &token,
        "/keys",
        &json!({
            "name": "限速 key",
            "provider_id": provider.id,
            "max_requests_per_min": 2,
            "allowed_models": ["mock-model"]
        }),
    )
    .await
    .json()
    .await
    .unwrap();
    for _ in 0..2 {
        let response = proxy_post(
            &client,
            &proxy,
            &created_c.secret,
            &json!({"model": "mock-model", "messages": [{"role": "user", "content": "hi"}]}),
        )
        .await;
        assert_eq!(response.status(), 200);
    }
    let limited = proxy_post(
        &client,
        &proxy,
        &created_c.secret,
        &json!({"model": "mock-model", "messages": [{"role": "user", "content": "hi"}]}),
    )
    .await;
    assert_eq!(limited.status(), 429);
    assert_eq!(
        limited
            .headers()
            .get("retry-after")
            .and_then(|v| v.to_str().ok()),
        Some("60")
    );
    assert_eq!(error_code(limited).await, "rate_limited");

    // --- revoke makes the key unusable immediately ---
    let revoked: KeyView = admin_post_empty(
        &client,
        &admin,
        &token,
        &format!("/keys/{}/revoke", created_b.key.id),
    )
    .await
    .json()
    .await
    .unwrap();
    assert_eq!(revoked.status, "revoked");
    let edit_revoked = admin_patch(
        &client,
        &admin,
        &token,
        &format!("/keys/{}", created_b.key.id),
        &json!({"name": "已吊销的 key", "expires_at": null}),
    )
    .await;
    assert_eq!(edit_revoked.status(), 409);
    let response = proxy_post(
        &client,
        &proxy,
        &secret_b,
        &json!({"model": "mock-model", "messages": []}),
    )
    .await;
    assert_eq!(response.status(), 401);
    assert_eq!(error_code(response).await, "key_revoked");

    // --- usage report + audit ---
    let usage: KeyUsageResponse = admin_get(
        &client,
        &admin,
        &token,
        &format!("/keys/{}/usage?days=7", created_b.key.id),
    )
    .await
    .json()
    .await
    .unwrap();
    assert_eq!(usage.days.len(), 7);
    assert_eq!(usage.totals.missing_usage_requests, 3);
    let audit: Vec<AuditEntry> = admin_get(
        &client,
        &admin,
        &token,
        &format!("/audit?key_id={}", created_b.key.id),
    )
    .await
    .json()
    .await
    .unwrap();
    assert!(audit.iter().any(|entry| entry.action == "create"));
    assert!(audit.iter().any(|entry| entry.action == "revoke"));
    let audit_a: Vec<AuditEntry> = admin_get(
        &client,
        &admin,
        &token,
        &format!("/audit?key_id={}", key_a.id),
    )
    .await
    .json()
    .await
    .unwrap();
    assert!(audit_a.iter().any(|entry| entry.action == "reveal"));

    // --- OpenCode Go: session header on tests, model fetch and proxying ---
    let response = admin_patch(
        &client,
        &admin,
        &token,
        &format!("/providers/{}", provider.id),
        &json!({"kind": "opencode_go"}),
    )
    .await;
    assert_eq!(response.status(), 200);

    let test: TestResult = admin_post_empty(
        &client,
        &admin,
        &token,
        &format!("/providers/{}/test", provider.id),
    )
    .await
    .json()
    .await
    .unwrap();
    assert!(test.ok, "OpenCode Go connection test should pass: {test:?}");
    assert_eq!(
        mock_state.last("models")["x_opencode_session"],
        format!("vaultkey-{}", provider.id)
    );

    let fetched: ProviderModelsResponse = admin_post(
        &client,
        &admin,
        &token,
        "/providers/models",
        &json!({
            "provider_id": provider.id,
            "base_url": format!("http://{mock_addr}/v1"),
            "extra_headers": {"x-test-header": "abc"}
        }),
    )
    .await
    .json()
    .await
    .unwrap();
    assert_eq!(fetched.models, ["mock-model"]);
    let models_session = mock_state.last("models")["x_opencode_session"]
        .as_str()
        .unwrap()
        .to_string();
    assert!(
        models_session.starts_with("vaultkey-"),
        "OpenCode Go model fetch should carry a session header: {models_session}"
    );

    let response = client
        .post(format!("{proxy}/chat/completions"))
        .header("authorization", format!("Bearer {}", rotated.secret))
        .header("x-opencode-session", "client-session-42")
        .json(&json!({"model": "mock-model", "messages": [{"role": "user", "content": "session"}]}))
        .send()
        .await
        .unwrap();
    assert_eq!(response.status(), 200);
    assert_eq!(
        mock_state.last("chat")["x_opencode_session"],
        "client-session-42",
        "a downstream per-conversation session should be forwarded"
    );

    let response = proxy_post(
        &client,
        &proxy,
        &rotated.secret,
        &json!({"model": "mock-model", "messages": [{"role": "user", "content": "fallback"}]}),
    )
    .await;
    assert_eq!(response.status(), 200);
    let fallback_session = format!("vaultkey-{}", key_a.id);
    assert_eq!(
        mock_state.last("chat")["x_opencode_session"],
        fallback_session,
        "clients without a session header get a stable id for this virtual key"
    );
    let response = proxy_post(
        &client,
        &proxy,
        &rotated.secret,
        &json!({"model": "mock-model", "messages": [{"role": "user", "content": "fallback again"}]}),
    )
    .await;
    assert_eq!(response.status(), 200);
    assert_eq!(
        mock_state.last("chat")["x_opencode_session"],
        fallback_session,
        "the generated session id stays stable across requests"
    );

    // --- overview aggregates ---
    let overview: Overview = admin_get(&client, &admin, &token, "/overview")
        .await
        .json()
        .await
        .unwrap();
    assert_eq!(overview.provider_count, 1);
    assert_eq!(overview.key_count, 3);
    assert!(overview.total_requests >= 5);
    assert!(overview.successful_requests >= 1);
    assert!(overview.successful_requests <= overview.total_requests);
    assert!(overview.total_tokens >= 39 + 30);
    assert!(overview.key_protection == "windows-dpapi" || overview.key_protection == "file-0600");

    // Give in-flight tasks a moment, then stop everything.
    tokio::time::sleep(Duration::from_millis(50)).await;
    mock_task.abort();
    admin_task.abort();
    proxy_task.abort();
}
