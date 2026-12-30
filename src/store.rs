//! SQLite persistence: providers, virtual keys, usage and audit records.

use std::collections::{BTreeMap, HashMap};
use std::path::Path;
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::Duration;

use base64::Engine as _;
use chrono::{Days, Local};
use rusqlite::{Connection, OptionalExtension, Row, params};
use thiserror::Error;

use crate::config::AppConfig;
use crate::crypto::{CryptoError, MasterKey, provider_aad, virtual_key_aad};
use crate::models::*;
use crate::util::{
    local_day, normalize_base_url, now_secs, random_bytes, random_hex, sha256, validate_base_url,
};

pub const SCHEMA_VERSION: &str = "2";

const SCHEMA: &str = r#"
CREATE TABLE IF NOT EXISTS meta (
    key TEXT PRIMARY KEY,
    value TEXT NOT NULL
);
INSERT OR IGNORE INTO meta(key, value) VALUES ('schema_version', '2');

CREATE TABLE IF NOT EXISTS provider (
    id                   TEXT PRIMARY KEY,
    name                 TEXT NOT NULL,
    kind                 TEXT NOT NULL,
    base_url             TEXT NOT NULL,
    api_key_cipher       BLOB NOT NULL,
    key_hint             TEXT NOT NULL DEFAULT '',
    default_model        TEXT,
    allowed_models       TEXT NOT NULL DEFAULT '[]',
    extra_headers        TEXT NOT NULL DEFAULT '{}',
    enabled              INTEGER NOT NULL DEFAULT 1,
    inject_stream_usage  INTEGER NOT NULL DEFAULT 1,
    created_at           INTEGER NOT NULL,
    updated_at           INTEGER NOT NULL
);

CREATE TABLE IF NOT EXISTS virtual_key (
    id                          TEXT PRIMARY KEY,
    name                        TEXT NOT NULL,
    key_prefix                  TEXT NOT NULL,
    key_hash                    BLOB NOT NULL UNIQUE,
    key_cipher                  BLOB NOT NULL,
    provider_id                 TEXT NOT NULL REFERENCES provider(id) ON DELETE RESTRICT,
    temporary                   INTEGER NOT NULL DEFAULT 0,
    created_at                  INTEGER NOT NULL,
    expires_at                  INTEGER,
    activated_at                INTEGER,
    activation_window_seconds   INTEGER,
    revoked_at                  INTEGER,
    allowed_models              TEXT NOT NULL DEFAULT '[]',
    last_used_at                INTEGER,
    max_tokens_total            INTEGER,
    max_requests_per_min        INTEGER,
    request_count               INTEGER NOT NULL DEFAULT 0,
    input_tokens                INTEGER NOT NULL DEFAULT 0,
    output_tokens               INTEGER NOT NULL DEFAULT 0,
    total_tokens                INTEGER NOT NULL DEFAULT 0,
    cached_input_tokens         INTEGER NOT NULL DEFAULT 0,
    missing_usage_requests      INTEGER NOT NULL DEFAULT 0
);
CREATE INDEX IF NOT EXISTS idx_virtual_key_provider ON virtual_key(provider_id);

CREATE TABLE IF NOT EXISTS usage_record (
    id                    INTEGER PRIMARY KEY AUTOINCREMENT,
    key_id                TEXT NOT NULL REFERENCES virtual_key(id),
    provider_id           TEXT NOT NULL,
    request_id            TEXT NOT NULL,
    model                 TEXT NOT NULL DEFAULT '',
    input_tokens          INTEGER NOT NULL DEFAULT 0,
    output_tokens         INTEGER NOT NULL DEFAULT 0,
    total_tokens          INTEGER NOT NULL DEFAULT 0,
    cached_input_tokens   INTEGER NOT NULL DEFAULT 0,
    usage_source          TEXT NOT NULL DEFAULT 'missing',
    status_code           INTEGER NOT NULL DEFAULT 0,
    latency_ms            INTEGER NOT NULL DEFAULT 0,
    created_at            INTEGER NOT NULL
);
CREATE INDEX IF NOT EXISTS idx_usage_record_key_time ON usage_record(key_id, created_at);
CREATE INDEX IF NOT EXISTS idx_usage_record_time ON usage_record(created_at);

CREATE TABLE IF NOT EXISTS usage_daily (
    key_id                TEXT NOT NULL REFERENCES virtual_key(id),
    day                   TEXT NOT NULL,
    requests              INTEGER NOT NULL DEFAULT 0,
    input_tokens          INTEGER NOT NULL DEFAULT 0,
    output_tokens         INTEGER NOT NULL DEFAULT 0,
    total_tokens          INTEGER NOT NULL DEFAULT 0,
    cached_input_tokens   INTEGER NOT NULL DEFAULT 0,
    missing_usage         INTEGER NOT NULL DEFAULT 0,
    PRIMARY KEY (key_id, day)
);
CREATE INDEX IF NOT EXISTS idx_usage_daily_day ON usage_daily(day);

CREATE TABLE IF NOT EXISTS key_access_log (
    id       INTEGER PRIMARY KEY AUTOINCREMENT,
    key_id   TEXT NOT NULL REFERENCES virtual_key(id),
    action   TEXT NOT NULL,
    source   TEXT NOT NULL DEFAULT 'gui',
    at       INTEGER NOT NULL
);
CREATE INDEX IF NOT EXISTS idx_access_key_time ON key_access_log(key_id, at);

CREATE TABLE IF NOT EXISTS provider_access_log (
    id          INTEGER PRIMARY KEY AUTOINCREMENT,
    provider_id TEXT NOT NULL,
    action      TEXT NOT NULL,
    at          INTEGER NOT NULL
);
CREATE INDEX IF NOT EXISTS idx_provider_access_time ON provider_access_log(provider_id, at);
"#;

#[derive(Debug, Error)]
pub enum StoreError {
    #[error("数据库错误：{0}")]
    Sqlite(#[from] rusqlite::Error),
    #[error("I/O 错误：{0}")]
    Io(#[from] std::io::Error),
    #[error("{0}")]
    Validation(String),
    #[error("未找到{0}")]
    NotFound(String),
    #[error("{0}")]
    Conflict(String),
    #[error("加密错误：{0}")]
    Crypto(#[from] CryptoError),
    #[error("{0}")]
    Internal(String),
}

impl StoreError {
    pub fn http_status(&self) -> u16 {
        match self {
            StoreError::Validation(_) => 400,
            StoreError::NotFound(_) => 404,
            StoreError::Conflict(_) => 409,
            _ => 500,
        }
    }

    pub fn error_code(&self) -> &'static str {
        match self {
            StoreError::Validation(_) => "validation_error",
            StoreError::NotFound(_) => "not_found",
            StoreError::Conflict(_) => "conflict",
            _ => "internal_error",
        }
    }
}

#[derive(Clone)]
pub struct Store {
    conn: Arc<Mutex<Connection>>,
}

/// Hot-path authentication row: no decrypted secret is involved.
pub struct AuthKeyRow {
    pub id: String,
    pub key_hash: Vec<u8>,
    pub provider_id: String,
    pub allowed_models: Vec<String>,
    pub created_at: i64,
    pub expires_at: Option<i64>,
    pub activated_at: Option<i64>,
    pub activation_window_seconds: Option<i64>,
    pub revoked_at: Option<i64>,
    pub max_tokens_total: Option<i64>,
    pub max_requests_per_min: Option<i64>,
    pub total_tokens: i64,
}

impl Store {
    pub fn open(path: &Path) -> Result<Self, StoreError> {
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent)?;
        }
        let conn = Connection::open(path)?;
        Self::from_connection(conn)
    }

    pub fn open_in_memory() -> Result<Self, StoreError> {
        let conn = Connection::open_in_memory()?;
        Self::from_connection(conn)
    }

    fn from_connection(conn: Connection) -> Result<Self, StoreError> {
        conn.busy_timeout(Duration::from_secs(5))?;
        conn.execute_batch(
            "PRAGMA journal_mode=WAL; PRAGMA foreign_keys=ON; PRAGMA synchronous=NORMAL;",
        )?;
        conn.execute_batch(SCHEMA)?;
        migrate_schema(&conn)?;
        Ok(Self {
            conn: Arc::new(Mutex::new(conn)),
        })
    }

    fn lock(&self) -> MutexGuard<'_, Connection> {
        self.conn
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    // -----------------------------------------------------------------------
    // Providers
    // -----------------------------------------------------------------------

    pub fn list_providers(&self) -> Result<Vec<ProviderView>, StoreError> {
        let conn = self.lock();
        let mut stmt = conn.prepare(
            "SELECT id, name, kind, base_url, default_model, allowed_models, extra_headers, enabled,
                    key_hint, inject_stream_usage, created_at, updated_at
             FROM provider ORDER BY created_at ASC, id ASC",
        )?;
        let rows = stmt.query_map([], map_provider_row)?;
        let mut out = Vec::new();
        for row in rows {
            out.push(row?);
        }
        Ok(out)
    }

    pub fn get_provider_view(&self, id: &str) -> Result<ProviderView, StoreError> {
        let conn = self.lock();
        conn.query_row(
            "SELECT id, name, kind, base_url, default_model, allowed_models, extra_headers, enabled,
                    key_hint, inject_stream_usage, created_at, updated_at
             FROM provider WHERE id = ?1",
            params![id],
            map_provider_row,
        )
        .optional()?
        .ok_or_else(|| StoreError::NotFound("上游服务".into()))
    }

    pub fn get_provider_secret(
        &self,
        master: &MasterKey,
        id: &str,
    ) -> Result<ProviderSecret, StoreError> {
        let conn = self.lock();
        let (view, cipher) = conn
            .query_row(
                "SELECT id, name, kind, base_url, default_model, allowed_models, extra_headers,
                        enabled, key_hint, inject_stream_usage, created_at, updated_at, api_key_cipher
                 FROM provider WHERE id = ?1",
                params![id],
                |row| {
                    let view = map_provider_row(row)?;
                    let cipher: Vec<u8> = row.get("api_key_cipher")?;
                    Ok((view, cipher))
                },
            )
            .optional()?
            .ok_or_else(|| StoreError::NotFound("上游服务".into()))?;
        let plain = master.decrypt(&cipher, &provider_aad(&view.id))?;
        let api_key = String::from_utf8(plain)
            .map_err(|_| StoreError::Internal("上游 key 解密结果不是有效文本".into()))?;
        Ok(ProviderSecret { view, api_key })
    }

    /// Decrypt an upstream API key for an explicit user-initiated reveal.
    /// Every reveal is recorded in `provider_access_log`.
    pub fn reveal_provider_key(&self, master: &MasterKey, id: &str) -> Result<String, StoreError> {
        let conn = self.lock();
        let cipher: Vec<u8> = conn
            .query_row(
                "SELECT api_key_cipher FROM provider WHERE id = ?1",
                params![id],
                |row| row.get(0),
            )
            .optional()?
            .ok_or_else(|| StoreError::NotFound("上游服务".into()))?;
        let plain = master.decrypt(&cipher, &provider_aad(id))?;
        let api_key = String::from_utf8(plain)
            .map_err(|_| StoreError::Internal("上游 key 解密结果不是有效文本".into()))?;
        conn.execute(
            "INSERT INTO provider_access_log (provider_id, action, at) VALUES (?1, 'reveal', ?2)",
            params![id, now_secs()],
        )?;
        Ok(api_key)
    }

    pub fn create_provider(
        &self,
        master: &MasterKey,
        req: CreateProviderRequest,
    ) -> Result<ProviderView, StoreError> {
        let name = clean_name(&req.name, "服务名称")?;
        let kind = validate_kind(&req.kind)?;
        let base_url = clean_base_url(&req.base_url)?;
        let api_key = validate_secret(&req.api_key, "API key")?;
        let default_model = clean_optional(req.default_model.as_deref());
        let allowed_models = clean_model_list(req.allowed_models)?;
        let allowed_json = serde_json::to_string(&allowed_models).unwrap_or_else(|_| "[]".into());
        let extra_headers = validate_headers(&req.extra_headers)?;
        let extra_json = serde_json::to_string(&extra_headers).unwrap_or_else(|_| "{}".into());
        let id = format!("prv_{}", random_hex(6).map_err(StoreError::Internal)?);
        let cipher = master.encrypt(api_key.as_bytes(), &provider_aad(&id))?;
        let now = now_secs();
        let enabled = req.enabled.unwrap_or(true);
        let inject = req.inject_stream_usage.unwrap_or(true);
        let hint = key_hint(&api_key);
        {
            let conn = self.lock();
            conn.execute(
                "INSERT INTO provider (id, name, kind, base_url, api_key_cipher, key_hint,
                                       default_model, allowed_models, extra_headers, enabled,
                                       inject_stream_usage, created_at, updated_at)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?12)",
                params![
                    id,
                    name,
                    kind,
                    base_url,
                    cipher,
                    hint,
                    default_model,
                    allowed_json,
                    extra_json,
                    enabled as i64,
                    inject as i64,
                    now
                ],
            )?;
        }
        self.get_provider_view(&id)
    }

    pub fn update_provider(
        &self,
        master: &MasterKey,
        id: &str,
        req: UpdateProviderRequest,
    ) -> Result<ProviderView, StoreError> {
        let mut current = self.get_provider_secret(master, id)?;
        if let Some(name) = req.name {
            current.view.name = clean_name(&name, "服务名称")?;
        }
        if let Some(kind) = req.kind {
            current.view.kind = validate_kind(&kind)?;
        }
        if let Some(base_url) = req.base_url {
            current.view.base_url = clean_base_url(&base_url)?;
        }
        if let Some(default_model) = req.default_model {
            current.view.default_model = clean_optional(Some(&default_model));
        }
        if let Some(allowed_models) = req.allowed_models {
            current.view.allowed_models = clean_model_list(allowed_models)?;
        }
        if let Some(headers) = req.extra_headers {
            current.view.extra_headers = validate_headers(&headers)?;
        }
        if let Some(enabled) = req.enabled {
            current.view.enabled = enabled;
        }
        if let Some(inject) = req.inject_stream_usage {
            current.view.inject_stream_usage = inject;
        }

        let mut cipher: Option<Vec<u8>> = None;
        if let Some(api_key) = req.api_key {
            let trimmed = api_key.trim();
            if !trimmed.is_empty() {
                let clean = validate_secret(trimmed, "API key")?;
                cipher = Some(master.encrypt(clean.as_bytes(), &provider_aad(id))?);
                current.view.key_hint = key_hint(&clean);
            }
        }
        let extra_json =
            serde_json::to_string(&current.view.extra_headers).unwrap_or_else(|_| "{}".into());
        let allowed_json =
            serde_json::to_string(&current.view.allowed_models).unwrap_or_else(|_| "[]".into());
        let now = now_secs();
        {
            let conn = self.lock();
            let changed = if let Some(cipher) = cipher {
                conn.execute(
                    "UPDATE provider SET name=?2, kind=?3, base_url=?4, api_key_cipher=?5,
                            key_hint=?6, default_model=?7, allowed_models=?8,
                            extra_headers=?9, enabled=?10, inject_stream_usage=?11, updated_at=?12
                     WHERE id=?1",
                    params![
                        id,
                        current.view.name,
                        current.view.kind,
                        current.view.base_url,
                        cipher,
                        current.view.key_hint,
                        current.view.default_model,
                        allowed_json,
                        extra_json,
                        current.view.enabled as i64,
                        current.view.inject_stream_usage as i64,
                        now
                    ],
                )?
            } else {
                conn.execute(
                    "UPDATE provider SET name=?2, kind=?3, base_url=?4, default_model=?5,
                            allowed_models=?6, extra_headers=?7, enabled=?8,
                            inject_stream_usage=?9, updated_at=?10
                     WHERE id=?1",
                    params![
                        id,
                        current.view.name,
                        current.view.kind,
                        current.view.base_url,
                        current.view.default_model,
                        allowed_json,
                        extra_json,
                        current.view.enabled as i64,
                        current.view.inject_stream_usage as i64,
                        now
                    ],
                )?
            };
            if changed == 0 {
                return Err(StoreError::NotFound("上游服务".into()));
            }
        }
        self.get_provider_view(id)
    }

    pub fn delete_provider(&self, id: &str) -> Result<(), StoreError> {
        let conn = self.lock();
        let exists: Option<i64> = conn
            .query_row("SELECT 1 FROM provider WHERE id=?1", params![id], |r| {
                r.get(0)
            })
            .optional()?;
        if exists.is_none() {
            return Err(StoreError::NotFound("上游服务".into()));
        }
        let count: i64 = conn.query_row(
            "SELECT COUNT(*) FROM virtual_key WHERE provider_id=?1",
            params![id],
            |r| r.get(0),
        )?;
        if count > 0 {
            return Err(StoreError::Conflict(format!(
                "仍有 {count} 个虚拟密钥绑定该上游，请先删除它们后再删除上游服务"
            )));
        }
        conn.execute("DELETE FROM provider WHERE id=?1", params![id])?;
        Ok(())
    }

    // -----------------------------------------------------------------------
    // Virtual keys
    // -----------------------------------------------------------------------

    pub fn list_keys(&self) -> Result<Vec<KeyView>, StoreError> {
        let conn = self.lock();
        let now = now_secs();
        let mut stmt = conn.prepare(
            "SELECT k.id, k.name, k.key_prefix, k.provider_id, p.name AS provider_name,
                    k.allowed_models,
                    k.temporary, k.created_at, k.expires_at, k.activated_at,
                    k.activation_window_seconds, k.revoked_at, k.last_used_at,
                    k.max_tokens_total, k.max_requests_per_min, k.request_count,
                    k.input_tokens, k.output_tokens, k.total_tokens, k.cached_input_tokens,
                    k.missing_usage_requests
             FROM virtual_key k JOIN provider p ON p.id = k.provider_id
             ORDER BY k.created_at DESC, k.id DESC",
        )?;
        let rows = stmt.query_map([], |row| map_key_row(row, now))?;
        let mut out = Vec::new();
        for row in rows {
            out.push(row?);
        }
        Ok(out)
    }

    pub fn get_key_view(&self, id: &str) -> Result<KeyView, StoreError> {
        let conn = self.lock();
        let now = now_secs();
        conn.query_row(
            "SELECT k.id, k.name, k.key_prefix, k.provider_id, p.name AS provider_name,
                    k.allowed_models,
                    k.temporary, k.created_at, k.expires_at, k.activated_at,
                    k.activation_window_seconds, k.revoked_at, k.last_used_at,
                    k.max_tokens_total, k.max_requests_per_min, k.request_count,
                    k.input_tokens, k.output_tokens, k.total_tokens, k.cached_input_tokens,
                    k.missing_usage_requests
             FROM virtual_key k JOIN provider p ON p.id = k.provider_id
             WHERE k.id = ?1",
            params![id],
            |row| map_key_row(row, now),
        )
        .optional()?
        .ok_or_else(|| StoreError::NotFound("虚拟密钥".into()))
    }

    /// Non-secret fields needed on the hot proxy authentication path.
    pub fn get_auth_key(&self, id: &str) -> Result<Option<AuthKeyRow>, StoreError> {
        let conn = self.lock();
        let row = conn
            .query_row(
                "SELECT id, key_hash, provider_id, created_at, expires_at, activated_at,
                    activation_window_seconds, revoked_at, max_tokens_total,
                    max_requests_per_min, total_tokens, allowed_models
             FROM virtual_key WHERE id = ?1",
                params![id],
                |row| {
                    Ok(AuthKeyRow {
                        id: row.get(0)?,
                        key_hash: row.get(1)?,
                        provider_id: row.get(2)?,
                        allowed_models: parse_allowed_models(row.get(11)?),
                        created_at: row.get(3)?,
                        expires_at: row.get(4)?,
                        activated_at: row.get(5)?,
                        activation_window_seconds: row.get(6)?,
                        revoked_at: row.get(7)?,
                        max_tokens_total: row.get(8)?,
                        max_requests_per_min: row.get(9)?,
                        total_tokens: row.get(10)?,
                    })
                },
            )
            .optional()?;
        Ok(row)
    }

    pub fn create_virtual_key(
        &self,
        master: &MasterKey,
        req: CreateKeyRequest,
    ) -> Result<(KeyView, String), StoreError> {
        let name = clean_name(&req.name, "密钥名称")?;
        let now = now_secs();
        let mut expires_at = req.expires_at;
        let mut activation_window = req.activation_window_seconds;
        // Callers that only flag a key as "temporary" get a safe 24h default.
        // If they explicitly chose an expiry (the GUI's 7/30-day presets), keep
        // that choice without silently adding a one-hour activation deadline.
        if req.temporary && expires_at.is_none() {
            expires_at = Some(now + 24 * 3600);
            if activation_window.is_none() {
                activation_window = Some(3600);
            }
        }
        for (label, value) in [
            ("Token 上限", req.max_tokens_total),
            ("每分钟请求上限", req.max_requests_per_min),
            ("激活期限", activation_window),
        ] {
            if let Some(v) = value
                && v <= 0
            {
                return Err(StoreError::Validation(format!("{label}必须大于 0")));
            }
        }
        if let Some(exp) = expires_at
            && exp <= now
        {
            return Err(StoreError::Validation("到期时间必须晚于当前时间".into()));
        }

        let provider = self.get_provider_view(&req.provider_id)?;
        let allowed_models = clean_model_list(req.allowed_models)?;
        validate_key_model_list(&allowed_models, &provider)?;
        let allowed_json = serde_json::to_string(&allowed_models).unwrap_or_else(|_| "[]".into());
        let id = random_hex(7).map_err(StoreError::Internal)?;
        let secret = generate_secret()?;
        let token = format!("vk_{id}_{secret}");
        let prefix = key_prefix(&token);
        let hash = hash_token(&token);
        let cipher = master.encrypt(token.as_bytes(), &virtual_key_aad(&id))?;

        {
            let conn = self.lock();
            conn.execute(
                "INSERT INTO virtual_key (id, name, key_prefix, key_hash, key_cipher, provider_id,
                                          allowed_models, temporary, created_at, expires_at,
                                          activation_window_seconds, max_tokens_total,
                                          max_requests_per_min)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13)",
                params![
                    id,
                    name,
                    prefix,
                    hash.as_slice(),
                    cipher,
                    provider.id,
                    allowed_json,
                    req.temporary as i64,
                    now,
                    expires_at,
                    activation_window,
                    req.max_tokens_total,
                    req.max_requests_per_min
                ],
            )?;
            audit_conn(&conn, &id, "create", "gui", now)?;
        }
        Ok((self.get_key_view(&id)?, token))
    }

    /// Update editable metadata and limits while keeping the secret, provider
    /// binding and all usage counters intact. Saving an expiry clears the
    /// first-use activation deadline; leaving it empty makes the key permanent.
    pub fn update_key(&self, id: &str, req: UpdateKeyRequest) -> Result<KeyView, StoreError> {
        let name = clean_name(&req.name, "密钥名称")?;
        let now = now_secs();
        for (label, value) in [
            ("Token 上限", req.max_tokens_total),
            ("每分钟请求上限", req.max_requests_per_min),
        ] {
            if let Some(v) = value
                && v <= 0
            {
                return Err(StoreError::Validation(format!("{label}必须大于 0")));
            }
        }
        if let Some(exp) = req.expires_at
            && exp <= now
        {
            return Err(StoreError::Validation("到期时间必须晚于当前时间".into()));
        }
        let existing = self.get_key_view(id)?;
        if existing.revoked_at.is_some() {
            return Err(StoreError::Conflict("已吊销的密钥不能编辑".into()));
        }
        let allowed_models = match req.allowed_models {
            Some(models) => {
                let models = clean_model_list(models)?;
                let provider = self.get_provider_view(&existing.provider_id)?;
                validate_key_model_list(&models, &provider)?;
                models
            }
            None => existing.allowed_models.clone(),
        };
        let allowed_json = serde_json::to_string(&allowed_models).unwrap_or_else(|_| "[]".into());
        {
            let conn = self.lock();
            let temporary = req.expires_at.is_some();
            conn.execute(
                "UPDATE virtual_key
                 SET name=?2, temporary=?3, expires_at=?4, activation_window_seconds=NULL,
                     allowed_models=?7, max_tokens_total=?5, max_requests_per_min=?6
                 WHERE id=?1",
                params![
                    id,
                    name,
                    temporary as i64,
                    req.expires_at,
                    req.max_tokens_total,
                    req.max_requests_per_min,
                    allowed_json
                ],
            )?;
            audit_conn(&conn, id, "update", "gui", now)?;
        }
        self.get_key_view(id)
    }

    /// Decrypt a virtual key for display/copy and record the access in the audit log.
    pub fn reveal_key(&self, master: &MasterKey, id: &str) -> Result<String, StoreError> {
        let cipher: Vec<u8> = {
            let conn = self.lock();
            conn.query_row(
                "SELECT key_cipher FROM virtual_key WHERE id=?1",
                params![id],
                |row| row.get(0),
            )
            .optional()?
            .ok_or_else(|| StoreError::NotFound("虚拟密钥".into()))?
        };
        let plain = master.decrypt(&cipher, &virtual_key_aad(id))?;
        let token = String::from_utf8(plain)
            .map_err(|_| StoreError::Internal("虚拟密钥解密结果不是有效文本".into()))?;
        {
            let conn = self.lock();
            audit_conn(&conn, id, "reveal", "gui", now_secs())?;
        }
        Ok(token)
    }

    /// Replace the secret of an existing virtual key; the old token stops working immediately.
    pub fn rotate_key(
        &self,
        master: &MasterKey,
        id: &str,
    ) -> Result<(KeyView, String), StoreError> {
        let token = {
            let conn = self.lock();
            let revoked_at: Option<Option<i64>> = conn
                .query_row(
                    "SELECT revoked_at FROM virtual_key WHERE id=?1",
                    params![id],
                    |row| row.get(0),
                )
                .optional()?;
            match revoked_at {
                None => return Err(StoreError::NotFound("虚拟密钥".into())),
                Some(Some(_)) => {
                    return Err(StoreError::Conflict("已吊销的密钥不能轮换".into()));
                }
                Some(None) => {}
            }
            let secret = generate_secret()?;
            let token = format!("vk_{id}_{secret}");
            let hash = hash_token(&token);
            let cipher = master.encrypt(token.as_bytes(), &virtual_key_aad(id))?;
            let prefix = key_prefix(&token);
            let now = now_secs();
            conn.execute(
                "UPDATE virtual_key SET key_hash=?2, key_cipher=?3, key_prefix=?4 WHERE id=?1",
                params![id, hash.as_slice(), cipher, prefix],
            )?;
            audit_conn(&conn, id, "rotate", "gui", now)?;
            token
        };
        Ok((self.get_key_view(id)?, token))
    }

    pub fn revoke_key(&self, id: &str) -> Result<KeyView, StoreError> {
        {
            let conn = self.lock();
            let row: Option<Option<i64>> = conn
                .query_row(
                    "SELECT revoked_at FROM virtual_key WHERE id=?1",
                    params![id],
                    |row| row.get(0),
                )
                .optional()?;
            let Some(revoked_at) = row else {
                return Err(StoreError::NotFound("虚拟密钥".into()));
            };
            if revoked_at.is_none() {
                let now = now_secs();
                conn.execute(
                    "UPDATE virtual_key SET revoked_at=?2 WHERE id=?1",
                    params![id, now],
                )?;
                audit_conn(&conn, id, "revoke", "gui", now)?;
            }
        }
        self.get_key_view(id)
    }

    pub fn key_usage(&self, id: &str, days: i64) -> Result<KeyUsageResponse, StoreError> {
        let key = self.get_key_view(id)?;
        let days = days.clamp(1, 365);
        let conn = self.lock();
        let today = Local::now().date_naive();
        let start = today
            .checked_sub_days(Days::new((days - 1) as u64))
            .unwrap_or(today);
        let start_s = start.format("%Y-%m-%d").to_string();
        let mut stmt = conn.prepare(
            "SELECT day, requests, input_tokens, output_tokens, total_tokens,
                    cached_input_tokens, missing_usage
             FROM usage_daily WHERE key_id=?1 AND day >= ?2 ORDER BY day ASC",
        )?;
        let rows = stmt.query_map(params![id, start_s], |row| {
            Ok(UsageDaily {
                day: row.get(0)?,
                requests: row.get(1)?,
                input_tokens: row.get(2)?,
                output_tokens: row.get(3)?,
                total_tokens: row.get(4)?,
                cached_input_tokens: row.get(5)?,
                missing_usage: row.get(6)?,
            })
        })?;
        let mut by_day: HashMap<String, UsageDaily> = HashMap::new();
        for row in rows {
            let row = row?;
            by_day.insert(row.day.clone(), row);
        }
        let mut out = Vec::with_capacity(days as usize);
        for offset in (0..days).rev() {
            let date = today
                .checked_sub_days(Days::new(offset as u64))
                .unwrap_or(today);
            let day = date.format("%Y-%m-%d").to_string();
            out.push(by_day.remove(&day).unwrap_or(UsageDaily {
                day,
                requests: 0,
                input_tokens: 0,
                output_tokens: 0,
                total_tokens: 0,
                cached_input_tokens: 0,
                missing_usage: 0,
            }));
        }
        Ok(KeyUsageResponse {
            key_id: id.to_string(),
            days: out,
            totals: key.usage,
        })
    }

    pub fn daily_overview(&self, days: i64) -> Result<Vec<DailyOverview>, StoreError> {
        let days = days.clamp(1, 365);
        let conn = self.lock();
        let today = Local::now().date_naive();
        let start = today
            .checked_sub_days(Days::new((days - 1) as u64))
            .unwrap_or(today);
        let start_s = start.format("%Y-%m-%d").to_string();
        let mut stmt = conn.prepare(
            "SELECT day, SUM(requests), SUM(input_tokens), SUM(output_tokens), SUM(total_tokens)
             FROM usage_daily WHERE day >= ?1 GROUP BY day ORDER BY day ASC",
        )?;
        let rows = stmt.query_map(params![start_s], |row| {
            Ok(DailyOverview {
                day: row.get(0)?,
                requests: row.get(1)?,
                input_tokens: row.get(2)?,
                output_tokens: row.get(3)?,
                total_tokens: row.get(4)?,
            })
        })?;
        let mut by_day: HashMap<String, DailyOverview> = HashMap::new();
        for row in rows {
            let row = row?;
            by_day.insert(row.day.clone(), row);
        }
        let mut out = Vec::with_capacity(days as usize);
        for offset in (0..days).rev() {
            let date = today
                .checked_sub_days(Days::new(offset as u64))
                .unwrap_or(today);
            let day = date.format("%Y-%m-%d").to_string();
            out.push(by_day.remove(&day).unwrap_or(DailyOverview {
                day,
                requests: 0,
                input_tokens: 0,
                output_tokens: 0,
                total_tokens: 0,
            }));
        }
        Ok(out)
    }

    /// Record a completed upstream attempt and update all aggregates atomically.
    pub fn record_usage(&self, input: UsageRecordInput) -> Result<(), StoreError> {
        let (input_tokens, output_tokens, total_tokens, cached_tokens, missing) = match input.usage
        {
            Some(u) => (
                u.input_tokens,
                u.output_tokens,
                u.total_tokens,
                u.cached_input_tokens,
                0i64,
            ),
            None => (0, 0, 0, 0, 1i64),
        };
        let day = local_day(input.created_at);
        let mut conn = self.lock();
        let tx = conn.transaction()?;
        tx.execute(
            "INSERT INTO usage_record (key_id, provider_id, request_id, model, input_tokens,
                                       output_tokens, total_tokens, cached_input_tokens,
                                       usage_source, status_code, latency_ms, created_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12)",
            params![
                input.key_id,
                input.provider_id,
                input.request_id,
                input.model,
                input_tokens,
                output_tokens,
                total_tokens,
                cached_tokens,
                input.source,
                input.status_code as i64,
                input.latency_ms,
                input.created_at
            ],
        )?;
        tx.execute(
            "INSERT INTO usage_daily (key_id, day, requests, input_tokens, output_tokens,
                                      total_tokens, cached_input_tokens, missing_usage)
             VALUES (?1, ?2, 1, ?3, ?4, ?5, ?6, ?7)
             ON CONFLICT(key_id, day) DO UPDATE SET
                requests = requests + 1,
                input_tokens = input_tokens + excluded.input_tokens,
                output_tokens = output_tokens + excluded.output_tokens,
                total_tokens = total_tokens + excluded.total_tokens,
                cached_input_tokens = cached_input_tokens + excluded.cached_input_tokens,
                missing_usage = missing_usage + excluded.missing_usage",
            params![
                input.key_id,
                day,
                input_tokens,
                output_tokens,
                total_tokens,
                cached_tokens,
                missing
            ],
        )?;
        tx.execute(
            "UPDATE virtual_key SET
                request_count = request_count + 1,
                input_tokens = input_tokens + ?2,
                output_tokens = output_tokens + ?3,
                total_tokens = total_tokens + ?4,
                cached_input_tokens = cached_input_tokens + ?5,
                missing_usage_requests = missing_usage_requests + ?6,
                last_used_at = ?7
             WHERE id = ?1",
            params![
                input.key_id,
                input_tokens,
                output_tokens,
                total_tokens,
                cached_tokens,
                missing,
                input.created_at
            ],
        )?;
        tx.commit()?;
        Ok(())
    }

    /// First successful authentication: stamp `activated_at` once.
    pub fn mark_activated(&self, id: &str, now: i64) -> Result<(), StoreError> {
        let conn = self.lock();
        conn.execute(
            "UPDATE virtual_key SET activated_at = ?2 WHERE id = ?1 AND activated_at IS NULL",
            params![id, now],
        )?;
        Ok(())
    }

    pub fn overview(
        &self,
        config: &AppConfig,
        protection: &str,
        started_at: i64,
    ) -> Result<Overview, StoreError> {
        let conn = self.lock();
        let now = now_secs();
        let provider_count: i64 =
            conn.query_row("SELECT COUNT(*) FROM provider", [], |r| r.get(0))?;
        let (key_count, total_requests, total_tokens): (i64, i64, i64) = conn.query_row(
            "SELECT COUNT(*), COALESCE(SUM(request_count),0), COALESCE(SUM(total_tokens),0)
             FROM virtual_key",
            [],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
        )?;
        let active_key_count: i64 = conn.query_row(
            "SELECT COUNT(*) FROM virtual_key
             WHERE revoked_at IS NULL
               AND (expires_at IS NULL OR expires_at > ?1)
               AND (activated_at IS NOT NULL OR activation_window_seconds IS NULL
                    OR created_at + activation_window_seconds > ?1)
               AND (max_tokens_total IS NULL OR total_tokens < max_tokens_total)",
            params![now],
            |r| r.get(0),
        )?;
        Ok(Overview {
            app: "Vaultkey".into(),
            version: env!("CARGO_PKG_VERSION").into(),
            proxy_url: config.proxy_url(),
            proxy_bind: config.proxy_bind.to_string(),
            admin_url: config.admin_api_url(),
            data_dir: config.data_dir.display().to_string(),
            key_protection: protection.to_string(),
            provider_count,
            key_count,
            active_key_count,
            total_requests,
            total_tokens,
            started_at,
        })
    }

    pub fn list_audit(
        &self,
        key_id: Option<&str>,
        limit: i64,
    ) -> Result<Vec<AuditEntry>, StoreError> {
        let conn = self.lock();
        let limit = limit.clamp(1, 500);
        let mut out = Vec::new();
        if let Some(key_id) = key_id {
            let mut stmt = conn.prepare(
                "SELECT id, key_id, action, source, at FROM key_access_log
                 WHERE key_id=?1 ORDER BY id DESC LIMIT ?2",
            )?;
            let rows = stmt.query_map(params![key_id, limit], map_audit)?;
            for row in rows {
                out.push(row?);
            }
        } else {
            let mut stmt = conn.prepare(
                "SELECT id, key_id, action, source, at FROM key_access_log
                 ORDER BY id DESC LIMIT ?1",
            )?;
            let rows = stmt.query_map(params![limit], map_audit)?;
            for row in rows {
                out.push(row?);
            }
        }
        Ok(out)
    }
}

/// Additive migrations for databases created by an older schema. Model
/// allowlists deliberately default to empty for existing rows: an empty list
/// denies every model until the user configures one.
fn migrate_schema(conn: &Connection) -> Result<(), StoreError> {
    add_column_if_missing(
        conn,
        "provider",
        "allowed_models",
        "TEXT NOT NULL DEFAULT '[]'",
    )?;
    add_column_if_missing(
        conn,
        "virtual_key",
        "allowed_models",
        "TEXT NOT NULL DEFAULT '[]'",
    )?;
    conn.execute(
        "INSERT INTO meta(key, value) VALUES ('schema_version', ?1)
         ON CONFLICT(key) DO UPDATE SET value=excluded.value",
        params![SCHEMA_VERSION],
    )?;
    Ok(())
}

fn add_column_if_missing(
    conn: &Connection,
    table: &str,
    column: &str,
    definition: &str,
) -> Result<(), StoreError> {
    let exists = {
        let mut stmt = conn.prepare(&format!("PRAGMA table_info({table})"))?;
        let names = stmt.query_map([], |row| row.get::<_, String>(1))?;
        let mut found = false;
        for name in names {
            if name? == column {
                found = true;
                break;
            }
        }
        found
    };
    if !exists {
        conn.execute_batch(&format!(
            "ALTER TABLE {table} ADD COLUMN {column} {definition}"
        ))?;
    }
    Ok(())
}

// ---------------------------------------------------------------------------
// Row mapping and helpers
// ---------------------------------------------------------------------------

fn map_audit(row: &Row<'_>) -> rusqlite::Result<AuditEntry> {
    Ok(AuditEntry {
        id: row.get(0)?,
        key_id: row.get(1)?,
        action: row.get(2)?,
        source: row.get(3)?,
        at: row.get(4)?,
    })
}

fn map_provider_row(row: &Row<'_>) -> rusqlite::Result<ProviderView> {
    let extra_json: String = row.get("extra_headers")?;
    let extra_headers: BTreeMap<String, String> =
        serde_json::from_str(&extra_json).unwrap_or_default();
    Ok(ProviderView {
        id: row.get("id")?,
        name: row.get("name")?,
        kind: row.get("kind")?,
        base_url: row.get("base_url")?,
        default_model: row.get("default_model")?,
        allowed_models: parse_allowed_models(row.get("allowed_models")?),
        extra_headers,
        enabled: row.get::<_, i64>("enabled")? != 0,
        key_hint: row.get("key_hint")?,
        inject_stream_usage: row.get::<_, i64>("inject_stream_usage")? != 0,
        created_at: row.get("created_at")?,
        updated_at: row.get("updated_at")?,
    })
}

fn map_key_row(row: &Row<'_>, now: i64) -> rusqlite::Result<KeyView> {
    let created_at: i64 = row.get("created_at")?;
    let expires_at: Option<i64> = row.get("expires_at")?;
    let activated_at: Option<i64> = row.get("activated_at")?;
    let activation_window: Option<i64> = row.get("activation_window_seconds")?;
    let revoked_at: Option<i64> = row.get("revoked_at")?;
    let max_tokens_total: Option<i64> = row.get("max_tokens_total")?;
    let max_requests_per_min: Option<i64> = row.get("max_requests_per_min")?;
    let total_tokens: i64 = row.get("total_tokens")?;
    let status = key_status(
        now,
        revoked_at,
        expires_at,
        created_at,
        activated_at,
        activation_window,
        max_tokens_total,
        total_tokens,
    );
    Ok(KeyView {
        id: row.get("id")?,
        name: row.get("name")?,
        key_prefix: row.get("key_prefix")?,
        provider_id: row.get("provider_id")?,
        provider_name: row.get("provider_name")?,
        allowed_models: parse_allowed_models(row.get("allowed_models")?),
        status: status.to_string(),
        temporary: row.get::<_, i64>("temporary")? != 0,
        created_at,
        expires_at,
        activated_at,
        revoked_at,
        last_used_at: row.get("last_used_at")?,
        limits: KeyLimits {
            max_tokens_total,
            max_requests_per_min,
            activation_window_seconds: activation_window,
        },
        usage: UsageTotals {
            requests: row.get("request_count")?,
            input_tokens: row.get("input_tokens")?,
            output_tokens: row.get("output_tokens")?,
            total_tokens,
            cached_input_tokens: row.get("cached_input_tokens")?,
            missing_usage_requests: row.get("missing_usage_requests")?,
        },
    })
}

fn parse_allowed_models(raw: String) -> Vec<String> {
    let mut models: Vec<String> = serde_json::from_str(&raw).unwrap_or_default();
    models.sort();
    models.dedup();
    models
}

/// Derived lifecycle state shared by the list API and the proxy authenticator.
#[allow(clippy::too_many_arguments)]
pub fn key_status(
    now: i64,
    revoked_at: Option<i64>,
    expires_at: Option<i64>,
    created_at: i64,
    activated_at: Option<i64>,
    activation_window_seconds: Option<i64>,
    max_tokens_total: Option<i64>,
    total_tokens: i64,
) -> &'static str {
    if revoked_at.is_some() {
        return "revoked";
    }
    if expires_at.is_some_and(|expires| now >= expires) {
        return "expired";
    }
    if activated_at.is_none()
        && activation_window_seconds.is_some_and(|w| now > created_at.saturating_add(w))
    {
        return "expired";
    }
    if max_tokens_total.is_some_and(|max| total_tokens >= max) {
        return "exhausted";
    }
    "active"
}

fn audit_conn(
    conn: &Connection,
    key_id: &str,
    action: &str,
    source: &str,
    at: i64,
) -> rusqlite::Result<()> {
    conn.execute(
        "INSERT INTO key_access_log (key_id, action, source, at) VALUES (?1, ?2, ?3, ?4)",
        params![key_id, action, source, at],
    )?;
    Ok(())
}

fn clean_name(raw: &str, label: &str) -> Result<String, StoreError> {
    let name = raw.trim();
    if name.is_empty() {
        return Err(StoreError::Validation(format!("{label}不能为空")));
    }
    if name.chars().count() > 80 {
        return Err(StoreError::Validation(format!("{label}最多 80 个字符")));
    }
    Ok(name.to_string())
}

fn validate_kind(kind: &str) -> Result<String, StoreError> {
    let kind = kind.trim();
    if !is_valid_provider_kind(kind) {
        return Err(StoreError::Validation(format!(
            "不支持的供应商类型：{kind}"
        )));
    }
    Ok(kind.to_string())
}

fn clean_base_url(raw: &str) -> Result<String, StoreError> {
    validate_base_url(raw).map_err(StoreError::Validation)?;
    Ok(normalize_base_url(raw))
}

fn validate_secret(raw: &str, label: &str) -> Result<String, StoreError> {
    let value = raw.trim();
    if value.is_empty() {
        return Err(StoreError::Validation(format!("{label}不能为空")));
    }
    if value.len() > 8192 || value.contains('\r') || value.contains('\n') {
        return Err(StoreError::Validation(format!("{label}格式无效")));
    }
    Ok(value.to_string())
}

fn clean_optional(raw: Option<&str>) -> Option<String> {
    raw.map(str::trim)
        .filter(|s| !s.is_empty())
        .map(|s| s.to_string())
}

/// Normalize a model allowlist: trim entries, drop blanks, reject line breaks
/// and deduplicate/sort for deterministic storage and comparisons.
fn clean_model_list(models: Vec<String>) -> Result<Vec<String>, StoreError> {
    let mut out: Vec<String> = Vec::new();
    for raw in models {
        let model = raw.trim();
        if model.is_empty() {
            continue;
        }
        if model.chars().count() > 200 || model.contains(['\r', '\n', '\0']) {
            return Err(StoreError::Validation(
                "模型 ID 最多 200 个字符且不能包含换行".into(),
            ));
        }
        if !out.iter().any(|existing| existing == model) {
            out.push(model.to_string());
        }
    }
    if out.len() > 500 {
        return Err(StoreError::Validation("允许模型最多 500 个".into()));
    }
    out.sort();
    Ok(out)
}

fn validate_key_model_list(models: &[String], provider: &ProviderView) -> Result<(), StoreError> {
    if let Some(model) = models.iter().find(|model| {
        !provider
            .allowed_models
            .iter()
            .any(|allowed| allowed == *model)
    }) {
        return Err(StoreError::Validation(format!(
            "模型「{model}」不在上游「{}」的允许模型列表中",
            provider.name
        )));
    }
    Ok(())
}

fn key_hint(api_key: &str) -> String {
    let tail: String = api_key
        .chars()
        .rev()
        .take(4)
        .collect::<Vec<_>>()
        .into_iter()
        .rev()
        .collect();
    format!("••••{tail}")
}

fn validate_headers(
    headers: &BTreeMap<String, String>,
) -> Result<BTreeMap<String, String>, StoreError> {
    if headers.len() > 32 {
        return Err(StoreError::Validation("附加请求头最多 32 项".into()));
    }
    const FORBIDDEN: [&str; 7] = [
        "authorization",
        "host",
        "content-length",
        "transfer-encoding",
        "connection",
        "accept-encoding",
        "cookie",
    ];
    let mut out = BTreeMap::new();
    for (raw_name, raw_value) in headers {
        let name = raw_name.trim().to_ascii_lowercase();
        if name.is_empty()
            || !name
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
        {
            return Err(StoreError::Validation(format!(
                "请求头名称无效：{raw_name}"
            )));
        }
        if FORBIDDEN.contains(&name.as_str()) {
            return Err(StoreError::Validation(format!("附加请求头不能覆盖 {name}")));
        }
        let value = raw_value.trim();
        if value.len() > 4096
            || !value
                .bytes()
                .all(|b| b == b'\t' || (0x20..=0x7e).contains(&b))
        {
            return Err(StoreError::Validation(format!("请求头 {name} 的值无效")));
        }
        out.insert(name, value.to_string());
    }
    Ok(out)
}

fn generate_secret() -> Result<String, StoreError> {
    let bytes = random_bytes(32).map_err(StoreError::Internal)?;
    Ok(base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(bytes))
}

fn key_prefix(token: &str) -> String {
    let prefix: String = token.chars().take(12).collect();
    format!("{prefix}…")
}

pub fn hash_token(token: &str) -> [u8; 32] {
    sha256(format!("vaultkey:v1:key-hash:{token}").as_bytes())
}

/// Split `vk_<id>_<secret>` into its lookup id and secret part.
pub fn parse_virtual_token(token: &str) -> Option<(&str, &str)> {
    let rest = token.strip_prefix("vk_")?;
    let (id, secret) = rest.split_once('_')?;
    if id.len() >= 8 && id.len() <= 32 && secret.len() >= 16 {
        Some((id, secret))
    } else {
        None
    }
}
