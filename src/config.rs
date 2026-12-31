//! Application configuration, data directory layout and the local admin token.

use std::fs::{self, OpenOptions};
use std::io::{self, Read, Write};
use std::net::{IpAddr, Ipv4Addr};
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
    /// True when the port came explicitly from the CLI/environment, in which
    /// case a saved desktop preference must not override it.
    #[serde(skip)]
    pub proxy_port_explicit: bool,
    #[serde(skip)]
    pub admin_port_explicit: bool,
    /// Address the forwarding proxy listens on. Defaults to `127.0.0.1`
    /// (this machine only); `0.0.0.0` listens on all IPv4 interfaces, while a
    /// specific local non-loopback IP exposes only that adapter address.
    pub proxy_bind: IpAddr,
    /// True when the bind address came explicitly from the CLI/environment,
    /// in which case the desktop preference must not override it.
    #[serde(skip)]
    pub proxy_bind_explicit: bool,
}

impl AppConfig {
    /// Resolve from CLI overrides, then environment, then defaults.
    pub fn resolve(
        data_dir: Option<PathBuf>,
        proxy_port: Option<u16>,
        admin_port: Option<u16>,
        proxy_bind: Option<IpAddr>,
    ) -> Self {
        let data_dir = data_dir
            .or_else(|| std::env::var_os("VAULTKEY_DATA_DIR").map(PathBuf::from))
            .unwrap_or_else(default_data_dir);
        let env_proxy_port = env_port("VAULTKEY_PROXY_PORT");
        let proxy_port_explicit = proxy_port.is_some() || env_proxy_port.is_some();
        let proxy_port = proxy_port.or(env_proxy_port).unwrap_or(DEFAULT_PROXY_PORT);
        let env_admin_port = env_port("VAULTKEY_ADMIN_PORT");
        let admin_port_explicit = admin_port.is_some() || env_admin_port.is_some();
        let admin_port = admin_port.or(env_admin_port).unwrap_or(DEFAULT_ADMIN_PORT);
        let env_bind = env_ip("VAULTKEY_PROXY_BIND");
        let proxy_bind_explicit = proxy_bind.is_some() || env_bind.is_some();
        let proxy_bind = proxy_bind
            .or(env_bind)
            .unwrap_or(IpAddr::V4(Ipv4Addr::LOCALHOST));
        Self {
            data_dir,
            proxy_port,
            admin_port,
            proxy_port_explicit,
            admin_port_explicit,
            proxy_bind,
            proxy_bind_explicit,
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
        // A wildcard bind is reachable through loopback locally; a specific
        // bind address is what local clients must use instead.
        let host = if self.proxy_bind.is_unspecified() {
            IpAddr::V4(Ipv4Addr::LOCALHOST)
        } else {
            self.proxy_bind
        };
        format_http(host, self.proxy_port)
    }

    /// URL shown in logs/status for the address the proxy is actually bound to.
    pub fn proxy_listen_url(&self) -> String {
        format_http(self.proxy_bind, self.proxy_port)
    }

    /// True when the proxy is deliberately reachable from the local network.
    pub fn lan_enabled(&self) -> bool {
        !self.proxy_bind.is_loopback()
    }
}

fn format_http(ip: IpAddr, port: u16) -> String {
    match ip {
        IpAddr::V4(v4) => format!("http://{v4}:{port}"),
        IpAddr::V6(v6) => format!("http://[{v6}]:{port}"),
    }
}

fn env_port(name: &str) -> Option<u16> {
    std::env::var(name).ok()?.trim().parse().ok()
}

fn env_ip(name: &str) -> Option<IpAddr> {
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

#[cfg(test)]
mod tests {
    use super::*;

    fn config_with_bind(bind: &str) -> AppConfig {
        AppConfig {
            data_dir: PathBuf::from("test-data"),
            proxy_port: 8787,
            admin_port: 8788,
            proxy_port_explicit: false,
            admin_port_explicit: false,
            proxy_bind: bind.parse().unwrap(),
            proxy_bind_explicit: true,
        }
    }

    #[test]
    fn proxy_urls_respect_loopback_and_wildcard_bindings() {
        let loopback = config_with_bind("127.0.0.1");
        assert_eq!(loopback.proxy_url(), "http://127.0.0.1:8787");
        assert!(!loopback.lan_enabled());

        let wildcard = config_with_bind("0.0.0.0");
        assert!(wildcard.lan_enabled());
        assert_eq!(wildcard.proxy_listen_url(), "http://0.0.0.0:8787");
        // Local clients still use loopback even when the daemon binds all interfaces.
        assert_eq!(wildcard.proxy_url(), "http://127.0.0.1:8787");

        let specific = config_with_bind("192.168.1.25");
        assert!(specific.lan_enabled());
        assert_eq!(specific.proxy_url(), "http://192.168.1.25:8787");

        let ipv6 = config_with_bind("fd12:3456::1");
        assert_eq!(ipv6.proxy_url(), "http://[fd12:3456::1]:8787");
    }
}
