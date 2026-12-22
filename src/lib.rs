//! Vaultkey core library: encrypted key vault + local OpenAI-compatible proxy.

pub mod admin;
pub mod config;
pub mod crypto;
pub mod daemon;
pub mod models;
pub mod proxy;
pub mod service;
pub mod state;
pub mod store;
pub mod util;

pub fn version() -> &'static str {
    env!("CARGO_PKG_VERSION")
}
