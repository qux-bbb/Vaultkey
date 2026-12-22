//! Shared application state for the admin API and the forwarding proxy.

use std::collections::{HashMap, VecDeque};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use crate::config::{AppConfig, AppPaths, ensure_admin_token};
use crate::crypto::MasterKey;
use crate::service::build_http_client;
use crate::store::Store;

pub struct AppState {
    pub config: AppConfig,
    pub paths: AppPaths,
    pub store: Store,
    pub master_key: MasterKey,
    pub admin_token: String,
    pub http: reqwest::Client,
    pub rate_limits: Mutex<HashMap<String, VecDeque<Instant>>>,
    pub shutdown: Arc<tokio::sync::Notify>,
    pub started_at: i64,
}

impl AppState {
    /// Open (or initialise) all persistent pieces from the data directory.
    pub fn open(config: AppConfig) -> Result<Arc<Self>, String> {
        let paths = config.paths();
        paths
            .ensure_dir()
            .map_err(|e| format!("无法创建数据目录 {}：{e}", paths.data_dir.display()))?;
        let master_key =
            MasterKey::load_or_create(&paths).map_err(|e| format!("无法加载主密钥：{e}"))?;
        let admin_token =
            ensure_admin_token(&paths).map_err(|e| format!("无法读取管理令牌：{e}"))?;
        let store = Store::open(&paths.db_path)
            .map_err(|e| format!("无法打开数据库 {}：{e}", paths.db_path.display()))?;
        let http = build_http_client()?;
        Ok(Arc::new(Self {
            started_at: crate::util::now_secs(),
            config,
            paths,
            store,
            master_key,
            admin_token,
            http,
            rate_limits: Mutex::new(HashMap::new()),
            shutdown: Arc::new(tokio::sync::Notify::new()),
        }))
    }

    /// Sliding one-minute window rate limiter. Returns `true` when the request
    /// may proceed (and records it).
    pub fn check_rate_limit(&self, key_id: &str, limit: Option<i64>) -> bool {
        let Some(limit) = limit else {
            return true;
        };
        if limit <= 0 {
            return false;
        }
        let now = Instant::now();
        let window = Duration::from_secs(60);
        let mut map = self.rate_limits.lock().unwrap_or_else(|p| p.into_inner());
        let entry = map.entry(key_id.to_string()).or_default();
        while let Some(front) = entry.front() {
            if now.duration_since(*front) >= window {
                entry.pop_front();
            } else {
                break;
            }
        }
        if entry.len() >= limit as usize {
            return false;
        }
        entry.push_back(now);
        true
    }

    pub fn shutdown(&self) {
        self.shutdown.notify_waiters();
    }
}
