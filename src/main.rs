// Desktop-first: never flash a console window when the default GUI starts.
// The daemon is spawned with CREATE_NO_WINDOW and writes its log to daemon.log.
#![cfg_attr(windows, windows_subsystem = "windows")]

//! Vaultkey — desktop vault and local AI gateway. UI built with GPUI Kit.

mod gui;

use std::net::IpAddr;
use std::path::PathBuf;

use clap::{Parser, Subcommand};
use vaultkey::config::AppConfig;

#[derive(Parser)]
#[command(
    name = "vaultkey",
    version,
    about = "Vaultkey — 本地 AI API key 保险库与网关"
)]
struct Cli {
    /// 不带子命令时默认启动桌面界面；也可以显式写 `gui` 或 `serve`
    #[command(subcommand)]
    command: Option<Commands>,
    /// 数据目录（默认 %APPDATA%\Vaultkey）
    #[arg(long, global = true)]
    data_dir: Option<PathBuf>,
    /// 转发端口（默认 8787）
    #[arg(long, global = true)]
    proxy_port: Option<u16>,
    /// 管理 API 端口（默认 8788）
    #[arg(long, global = true)]
    admin_port: Option<u16>,
    /// 转发代理监听地址（默认 127.0.0.1；0.0.0.0 表示接受局域网访问）
    #[arg(long, global = true)]
    proxy_bind: Option<IpAddr>,
}

#[derive(Subcommand)]
enum Commands {
    /// 启动桌面界面（会自动拉起后台代理；不带子命令时的默认行为）
    Gui,
    /// 只启动后台代理（管理 API + 转发端口，供 GUI 或手动运行）
    Serve,
}

fn main() {
    let cli = Cli::parse();
    let config = AppConfig::resolve(cli.data_dir, cli.proxy_port, cli.admin_port, cli.proxy_bind);
    // No subcommand means the normal desktop experience. `gui` is still
    // accepted for scripts and backwards compatibility; `serve` stays headless.
    match cli.command.unwrap_or(Commands::Gui) {
        Commands::Gui => {
            if let Err(error) = gui::run_gui(config) {
                eprintln!("Vaultkey 启动失败：{error}");
                std::process::exit(1);
            }
        }
        Commands::Serve => {
            let runtime = match tokio::runtime::Builder::new_multi_thread()
                .enable_all()
                .build()
            {
                Ok(runtime) => runtime,
                Err(error) => {
                    eprintln!("无法创建 Tokio 运行时：{error}");
                    std::process::exit(1);
                }
            };
            if let Err(error) = runtime.block_on(vaultkey::daemon::run_serve(config)) {
                eprintln!("vaultkey serve 启动失败：{error}");
                std::process::exit(1);
            }
        }
    }
}
