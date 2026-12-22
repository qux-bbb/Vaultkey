//! Application configuration, data directory layout and the local admin token.

use std::fs::{self, OpenOptions};
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

pub const DEFAULT_PROXY_PORT: u16 = 8787;
pub const DEFAULT_ADMIN_PORT: u16 = 8788;
pub const APP_NAME: &str = "Vaultkey";

/// Runtime configuration shared by the GUI and the daemon.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct AppConfig {
    pub data_dir: PathBuf,
    pub proxy_port: u16,
    pub admin_port: u16,
}

impl AppConfig {
    /// Resolve from CLI overrides, then environment, then defaults.
    pub fn resolve(
        data_dir: Option<PathBuf>,
        proxy_port: Option<u16>,
        admin_port: Option<u16>,
    ) -> Self {
        let data_dir = data_dir
            .or_else(|| std::env::var_os("VAULTKEY_DATA_DIR").map(PathBuf::from))
            .unwrap_or_else(default_data_dir);
        let proxy_port = proxy_port
            .or_else(|| env_port("VAULTKEY_PROXY_PORT"))
            .unwrap_or(DEFAULT_PROXY_PORT);
        let admin_port = admin_port
            .or_else(|| env_port("VAULTKEY_ADMIN_PORT"))
            .unwrap_or(DEFAULT_ADMIN_PORT);
        Self {
            data_dir,
            proxy_port,
            admin_port,
        }
    }

    pub fn paths(&self) -> AppPaths {
        AppPaths::new(self.data_dir.clone())
    }

    pub fn admin_url(&self) -> String {
        format!("http://127.0.0.1:{}", self.admin_port)
    }

    pub fn admin_api_url(&self) -> String {
        format!("http://127.0.0.1:{}/admin", self.admin_port)
    }

    pub fn proxy_url(&self) -> String {
        format!("http://127.0.0.1:{}", self.proxy_port)
    }
}

fn env_port(name: &str) -> Option<u16> {
    std::env::var(name).ok()?.trim().parse().ok()
}

/// Per-user data directory. `VAULTKEY_DATA_DIR` / CLI can override it.
pub fn default_data_dir() -> PathBuf {
    if cfg!(windows) {
        if let Some(appdata) = std::env::var_os("APPDATA") {
            return PathBuf::from(appdata).join(APP_NAME);
        }
        if let Some(profile) = std::env::var_os("USERPROFILE") {
            return PathBuf::from(profile)
                .join("AppData")
                .join("Roaming")
                .join(APP_NAME);
        }
    } else if let Some(xdg) = std::env::var_os("XDG_DATA_HOME") {
        return PathBuf::from(xdg).join("vaultkey");
    } else if let Some(home) = std::env::var_os("HOME") {
        return PathBuf::from(home)
            .join(".local")
            .join("share")
            .join("vaultkey");
    }
    std::env::current_dir()
        .unwrap_or_else(|_| PathBuf::from("."))
        .join(".vaultkey")
}

#[derive(Clone, Debug)]
pub struct AppPaths {
    pub data_dir: PathBuf,
    pub db_path: PathBuf,
    pub master_key_path: PathBuf,
    pub admin_token_path: PathBuf,
    pub daemon_log_path: PathBuf,
}

impl AppPaths {
    pub fn new(data_dir: PathBuf) -> Self {
        Self {
            db_path: data_dir.join("vaultkey.db"),
            master_key_path: data_dir.join("master.key"),
            admin_token_path: data_dir.join("admin.token"),
            daemon_log_path: data_dir.join("daemon.log"),
            data_dir,
        }
    }

    pub fn ensure_dir(&self) -> io::Result<()> {
        fs::create_dir_all(&self.data_dir)
    }
}

/// Read the admin token, generating it on first use. Idempotent and race-safe.
pub fn ensure_admin_token(paths: &AppPaths) -> io::Result<String> {
    paths.ensure_dir()?;
    if let Some(token) = read_admin_token(paths)? {
        return Ok(token);
    }
    let token = crate::util::random_hex(32).map_err(io::Error::other)?;
    match write_private_new(&paths.admin_token_path, token.as_bytes()) {
        Ok(()) => Ok(token),
        Err(e) if e.kind() == io::ErrorKind::AlreadyExists => {
            read_admin_token(paths)?.ok_or_else(|| io::Error::other("admin.token 为空"))
        }
        Err(e) => Err(e),
    }
}

pub fn read_admin_token(paths: &AppPaths) -> io::Result<Option<String>> {
    if !paths.admin_token_path.exists() {
        return Ok(None);
    }
    let mut token = String::new();
    fs::File::open(&paths.admin_token_path)?.read_to_string(&mut token)?;
    let token = token.trim().to_string();
    if token.is_empty() {
        return Ok(None);
    }
    Ok(Some(token))
}

fn write_private_new(path: &Path, bytes: &[u8]) -> io::Result<()> {
    let mut options = OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    let mut file = options.open(path)?;
    file.write_all(bytes)?;
    file.sync_all()?;
    Ok(())
}
