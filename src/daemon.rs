//! The `vaultkey serve` daemon: admin API always on loopback, forwarding
//! proxy on loopback by default or on the configured LAN bind address.

use std::net::SocketAddr;
use tokio::net::TcpListener;

use crate::config::AppConfig;
use crate::state::AppState;

fn init_logging() {
    use tracing_subscriber::EnvFilter;
    let filter =
        EnvFilter::try_from_default_env().unwrap_or_else(|_| EnvFilter::new("vaultkey=info"));
    let _ = tracing_subscriber::fmt()
        .with_env_filter(filter)
        .with_target(false)
        .with_ansi(false)
        .try_init();
}

pub async fn run_serve(config: AppConfig) -> Result<(), String> {
    init_logging();
    let state = AppState::open(config.clone())?;
    let admin_listener = TcpListener::bind(("127.0.0.1", config.admin_port))
        .await
        .map_err(|e| format!("无法监听管理端口 127.0.0.1:{}：{e}", config.admin_port))?;
    let proxy_addr = SocketAddr::new(config.proxy_bind, config.proxy_port);
    let proxy_listener = TcpListener::bind(proxy_addr)
        .await
        .map_err(|e| format!("无法监听代理地址 {}：{e}", config.proxy_listen_url()))?;

    tracing::info!(
        admin = %state.config.admin_url(),
        proxy = %state.config.proxy_listen_url(),
        local_proxy = %state.config.proxy_url(),
        lan_access = state.config.lan_enabled(),
        data_dir = %state.config.data_dir.display(),
        protection = state.master_key.protection(),
        "Vaultkey 后台代理已启动"
    );

    let shutdown = state.shutdown.clone();
    let admin_state = state.clone();
    let proxy_state = state;
    let result = tokio::select! {
        r = crate::admin::serve(admin_listener, admin_state) => r.map_err(|e| format!("管理 API 退出：{e}")),
        r = crate::proxy::serve(proxy_listener, proxy_state) => r.map_err(|e| format!("代理退出：{e}")),
        _ = shutdown.notified() => {
            tracing::info!("收到停止请求，后台代理退出");
            Ok(())
        }
        _ = tokio::signal::ctrl_c() => {
            tracing::info!("收到 Ctrl+C，后台代理退出");
            Ok(())
        }
    };
    result
}
