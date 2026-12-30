//! Blocking admin-API client and daemon bootstrap for the desktop UI.

use std::io::Read;
use std::path::Path;
use std::process::{Command, Stdio};
use std::time::Duration;

use serde::Serialize;
use serde::de::DeserializeOwned;
use serde_json::{Value, json};
use vaultkey::config::{AppConfig, ensure_admin_token};
use vaultkey::models::{
    CreateKeyRequest, CreateKeyResponse, CreateProviderRequest, DailyOverview, KeyView, Overview,
    ProviderModelsRequest, ProviderModelsResponse, ProviderView, RotateKeyResponse, SecretResponse,
    TestResult, UpdateKeyRequest, UpdateProviderRequest,
};

use super::i18n::{tr, tr_string};

#[derive(Clone, Debug)]
pub struct Snapshot {
    pub overview: Overview,
    pub providers: Vec<ProviderView>,
    pub keys: Vec<KeyView>,
    pub daily: Vec<DailyOverview>,
}

#[derive(Clone)]
pub struct AdminClient {
    base: String,
    token: String,
}

impl AdminClient {
    pub fn new(config: &AppConfig, token: String) -> Self {
        Self {
            base: config.admin_api_url(),
            token,
        }
    }

    fn agent(&self) -> ureq::Agent {
        // Generous enough for provider connection tests (server-side 20 s cap).
        ureq::AgentBuilder::new()
            .timeout_connect(Duration::from_secs(2))
            .timeout(Duration::from_secs(35))
            .build()
    }

    fn url(&self, path: &str) -> String {
        format!("{}{}", self.base, path)
    }

    fn parse_response<T: DeserializeOwned>(
        result: Result<ureq::Response, ureq::Error>,
        context: &str,
    ) -> Result<T, String> {
        match result {
            Ok(response) => response.into_json::<T>().map_err(|e| {
                tr_string(
                    format!("{context}：响应解析失败（{e}）"),
                    format!("{context}: failed to parse the response ({e})"),
                )
            }),
            Err(ureq::Error::Status(code, response)) => {
                let text = response.into_string().unwrap_or_default();
                let message = serde_json::from_str::<Value>(&text)
                    .ok()
                    .and_then(|value| {
                        value
                            .pointer("/error/message")
                            .and_then(Value::as_str)
                            .map(str::to_string)
                    })
                    .unwrap_or_else(|| format!("HTTP {code}"));
                Err(tr_string(
                    format!("{context}：{message}"),
                    format!("{context}: {message}"),
                ))
            }
            Err(error) => Err(tr_string(
                format!("{context}：{error}"),
                format!("{context}: {error}"),
            )),
        }
    }

    pub fn get<T: DeserializeOwned>(&self, path: &str, context: &str) -> Result<T, String> {
        let result = self
            .agent()
            .get(&self.url(path))
            .set("X-Vaultkey-Admin-Token", &self.token)
            .call();
        Self::parse_response(result, context)
    }

    pub fn post<T: DeserializeOwned, B: Serialize + ?Sized>(
        &self,
        path: &str,
        body: &B,
        context: &str,
    ) -> Result<T, String> {
        let result = self
            .agent()
            .post(&self.url(path))
            .set("X-Vaultkey-Admin-Token", &self.token)
            .send_json(body);
        Self::parse_response(result, context)
    }

    pub fn post_empty<T: DeserializeOwned>(&self, path: &str, context: &str) -> Result<T, String> {
        let result = self
            .agent()
            .post(&self.url(path))
            .set("X-Vaultkey-Admin-Token", &self.token)
            .send_string("");
        Self::parse_response(result, context)
    }

    pub fn patch<T: DeserializeOwned, B: Serialize + ?Sized>(
        &self,
        path: &str,
        body: &B,
        context: &str,
    ) -> Result<T, String> {
        let result = self
            .agent()
            .patch(&self.url(path))
            .set("X-Vaultkey-Admin-Token", &self.token)
            .send_json(body);
        Self::parse_response(result, context)
    }

    pub fn delete<T: DeserializeOwned>(&self, path: &str, context: &str) -> Result<T, String> {
        let result = self
            .agent()
            .delete(&self.url(path))
            .set("X-Vaultkey-Admin-Token", &self.token)
            .call();
        Self::parse_response(result, context)
    }

    // ----- Typed convenience wrappers -------------------------------------

    pub fn create_provider(&self, request: &CreateProviderRequest) -> Result<ProviderView, String> {
        self.post(
            "/providers",
            request,
            tr("添加上游服务", "Add upstream service"),
        )
    }

    pub fn update_provider(
        &self,
        id: &str,
        request: &UpdateProviderRequest,
    ) -> Result<ProviderView, String> {
        self.patch(
            &format!("/providers/{id}"),
            request,
            tr("保存上游服务", "Save upstream service"),
        )
    }

    pub fn delete_provider(&self, id: &str) -> Result<Value, String> {
        self.delete(
            &format!("/providers/{id}"),
            tr("删除上游服务", "Delete upstream service"),
        )
    }

    pub fn set_provider_enabled(&self, id: &str, enabled: bool) -> Result<ProviderView, String> {
        self.patch(
            &format!("/providers/{id}"),
            &json!({ "enabled": enabled }),
            tr("更新上游服务状态", "Update upstream service state"),
        )
    }

    pub fn test_provider(&self, id: &str) -> Result<TestResult, String> {
        self.post_empty(
            &format!("/providers/{id}/test"),
            tr("测试连接", "Test connection"),
        )
    }

    pub fn reveal_provider_key(&self, id: &str) -> Result<SecretResponse, String> {
        self.post_empty(
            &format!("/providers/{id}/reveal"),
            tr("查看上游 API key", "View upstream API key"),
        )
    }

    pub fn fetch_provider_models(
        &self,
        request: &ProviderModelsRequest,
    ) -> Result<ProviderModelsResponse, String> {
        self.post(
            "/providers/models",
            request,
            tr("获取上游模型列表", "Fetch upstream models"),
        )
    }

    pub fn create_key(&self, request: &CreateKeyRequest) -> Result<CreateKeyResponse, String> {
        self.post("/keys", request, tr("创建虚拟密钥", "Create virtual key"))
    }

    pub fn reveal_key(&self, id: &str) -> Result<SecretResponse, String> {
        self.post_empty(
            &format!("/keys/{id}/reveal"),
            tr("读取虚拟密钥", "Read virtual key"),
        )
    }

    pub fn update_key(&self, id: &str, request: &UpdateKeyRequest) -> Result<KeyView, String> {
        self.patch(
            &format!("/keys/{id}"),
            request,
            tr("保存虚拟密钥", "Save virtual key"),
        )
    }

    pub fn rotate_key(&self, id: &str) -> Result<RotateKeyResponse, String> {
        self.post_empty(
            &format!("/keys/{id}/rotate"),
            tr("轮换虚拟密钥", "Rotate virtual key"),
        )
    }

    pub fn revoke_key(&self, id: &str) -> Result<KeyView, String> {
        self.post_empty(
            &format!("/keys/{id}/revoke"),
            tr("吊销虚拟密钥", "Revoke virtual key"),
        )
    }

    pub fn shutdown(&self) -> Result<Value, String> {
        self.post_empty("/shutdown", tr("停止后台代理", "Stop background proxy"))
    }
}

/// Read (or create) the admin token for the given config.
pub fn load_admin_token(config: &AppConfig) -> Result<String, String> {
    let paths = config.paths();
    paths.ensure_dir().map_err(|e| {
        tr_string(
            format!("无法创建数据目录：{e}"),
            format!("Could not create data directory: {e}"),
        )
    })?;
    ensure_admin_token(&paths).map_err(|e| {
        tr_string(
            format!("无法准备管理令牌：{e}"),
            format!("Could not prepare the admin token: {e}"),
        )
    })
}

fn health_ok(config: &AppConfig) -> bool {
    let agent = ureq::AgentBuilder::new()
        .timeout(Duration::from_millis(800))
        .build();
    match agent.get(&format!("{}/health", config.admin_url())).call() {
        Ok(response) => response
            .into_json::<Value>()
            .map(|value| {
                value.get("ok").and_then(Value::as_bool) == Some(true)
                    && value.get("app").and_then(Value::as_str) == Some("Vaultkey")
            })
            .unwrap_or(false),
        Err(_) => false,
    }
}

/// Non-blocking health probe used while switching the proxy bind address.
pub fn daemon_healthy(config: &AppConfig) -> bool {
    health_ok(config)
}

/// Make sure `vaultkey serve` is running; spawn it as a hidden child if not.
/// The daemon outlives the GUI window so forwarding keeps working after close.
pub fn ensure_daemon(config: &AppConfig) -> Result<(), String> {
    if health_ok(config) {
        return Ok(());
    }
    let paths = config.paths();
    paths.ensure_dir().map_err(|e| {
        tr_string(
            format!("无法创建数据目录：{e}"),
            format!("Could not create data directory: {e}"),
        )
    })?;
    let _ = ensure_admin_token(&paths).map_err(|e| {
        tr_string(
            format!("无法准备管理令牌：{e}"),
            format!("Could not prepare the admin token: {e}"),
        )
    })?;

    let exe = std::env::current_exe().map_err(|e| {
        tr_string(
            format!("无法定位 Vaultkey 可执行文件：{e}"),
            format!("Could not locate the Vaultkey executable: {e}"),
        )
    })?;
    let log = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(&paths.daemon_log_path)
        .map_err(|e| {
            tr_string(
                format!("无法打开后台日志：{e}"),
                format!("Could not open the background log: {e}"),
            )
        })?;
    let log_err = log.try_clone().map_err(|e| {
        tr_string(
            format!("无法打开后台日志：{e}"),
            format!("Could not open the background log: {e}"),
        )
    })?;

    let mut command = Command::new(&exe);
    command
        .arg("serve")
        .arg("--data-dir")
        .arg(&config.data_dir)
        .arg("--proxy-port")
        .arg(config.proxy_port.to_string())
        .arg("--admin-port")
        .arg(config.admin_port.to_string())
        .arg("--proxy-bind")
        .arg(config.proxy_bind.to_string())
        .stdin(Stdio::null())
        .stdout(Stdio::from(log))
        .stderr(Stdio::from(log_err));
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        // CREATE_NO_WINDOW: the daemon must not flash a console window.
        command.creation_flags(0x0800_0000);
    }
    let mut child = command.spawn().map_err(|e| {
        tr_string(
            format!("无法启动后台代理（{}）：{e}", exe.display()),
            format!(
                "Could not start the background proxy ({}): {e}",
                exe.display()
            ),
        )
    })?;

    for _ in 0..100 {
        std::thread::sleep(Duration::from_millis(100));
        // A child that exits immediately (for example because a port is
        // already occupied) will never become healthy. Stop waiting instead
        // of polling a hung third-party listener on the requested port.
        if matches!(child.try_wait(), Ok(Some(_))) {
            if health_ok(config) {
                return Ok(());
            }
            break;
        }
        if health_ok(config) {
            return Ok(());
        }
    }
    Err(tr_string(
        format!(
            "后台代理未能就绪。\n最近日志：\n{}",
            tail_of_log(&paths.daemon_log_path)
        ),
        format!(
            "The background proxy did not become ready.\nRecent log:\n{}",
            tail_of_log(&paths.daemon_log_path)
        ),
    ))
}

fn tail_of_log(path: &Path) -> String {
    let mut text = String::new();
    if let Ok(mut file) = std::fs::File::open(path) {
        let _ = file.read_to_string(&mut text);
    }
    let text = text.trim();
    if text.is_empty() {
        return tr("（日志为空）", "(log is empty)").to_string();
    }
    let count = text.chars().count();
    if count <= 1200 {
        return text.to_string();
    }
    text.chars().skip(count - 1200).collect()
}

pub fn fetch_snapshot(config: &AppConfig, token: &str) -> Result<Snapshot, String> {
    let client = AdminClient::new(config, token.to_string());
    let overview: Overview = client.get("/overview", tr("读取概览", "Load overview"))?;
    let providers: Vec<ProviderView> =
        client.get("/providers", tr("读取上游服务", "Load upstream services"))?;
    let keys: Vec<KeyView> = client.get("/keys", tr("读取虚拟密钥", "Load virtual keys"))?;
    let daily: Vec<DailyOverview> = client.get(
        "/usage/daily?days=14",
        tr("读取用量趋势", "Load usage trend"),
    )?;
    Ok(Snapshot {
        overview,
        providers,
        keys,
        daily,
    })
}

/// Ensure daemon + fetch everything. Blocking; call from a background thread.
pub fn load_snapshot(config: &AppConfig) -> Result<Snapshot, String> {
    ensure_daemon(config)?;
    let token = load_admin_token(config)?;
    fetch_snapshot(config, &token)
}

pub fn api_client(config: &AppConfig) -> Result<AdminClient, String> {
    Ok(AdminClient::new(config, load_admin_token(config)?))
}
