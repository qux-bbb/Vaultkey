//! Small, non-secret desktop preferences persisted next to the vault data.
//!
//! These control local presentation (theme, language), the optional LAN-access
//! toggle and listening IP, and the proxy/admin ports chosen in the desktop
//! app; they contain no credentials and never reach the proxy or admin API.

use std::net::IpAddr;
use std::path::Path;

use gpui_kit::component::ThemeMode;
use serde::{Deserialize, Serialize};

use super::i18n::{Language, tr_string};

const PREFS_FILE: &str = "ui-settings.json";

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum ThemePref {
    Dark,
    #[default]
    Light,
}

impl ThemePref {
    pub(crate) fn mode(self) -> ThemeMode {
        match self {
            ThemePref::Dark => ThemeMode::Dark,
            ThemePref::Light => ThemeMode::Light,
        }
    }

    pub(crate) fn toggled(self) -> Self {
        match self {
            ThemePref::Dark => ThemePref::Light,
            ThemePref::Light => ThemePref::Dark,
        }
    }

    pub(crate) fn is_dark(self) -> bool {
        matches!(self, ThemePref::Dark)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(default)]
pub(crate) struct UiPrefs {
    pub(crate) theme: ThemePref,
    pub(crate) language: Language,
    /// Whether the desktop app should accept LAN access. Defaults to off.
    pub(crate) lan_access: bool,
    /// Optional specific LAN listening IP remembered by the desktop app.
    /// `None` listens on all interfaces (`0.0.0.0`) while `lan_access` is on.
    /// Kept while LAN access is off so re-enabling restores the choice.
    pub(crate) lan_ip: Option<IpAddr>,
    /// True after the user confirms the guided setup on the Connect step.
    /// Incomplete setups are derived from live upstream/key/usage state, so
    /// older preference files without this field still load cleanly.
    pub(crate) setup_complete: bool,
    /// Ports chosen in the desktop app. `None` keeps the resolved defaults
    /// (useful for older preference files and CLI/environment overrides).
    pub(crate) proxy_port: Option<u16>,
    pub(crate) admin_port: Option<u16>,
}

impl UiPrefs {
    /// Read `<data_dir>/ui-settings.json`. A missing or unreadable file falls
    /// back to the defaults so a bad preference file can never block startup.
    pub(crate) fn load(data_dir: &Path) -> Self {
        let path = data_dir.join(PREFS_FILE);
        std::fs::read_to_string(path)
            .ok()
            .and_then(|text| serde_json::from_str(&text).ok())
            .unwrap_or_default()
    }

    pub(crate) fn save(&self, data_dir: &Path) -> Result<(), String> {
        std::fs::create_dir_all(data_dir).map_err(|e| {
            tr_string(
                format!("无法创建数据目录：{e}"),
                format!("Could not create data directory: {e}"),
            )
        })?;
        let json = serde_json::to_string_pretty(self).map_err(|e| {
            tr_string(
                format!("无法序列化界面设置：{e}"),
                format!("Could not serialize interface settings: {e}"),
            )
        })?;
        std::fs::write(data_dir.join(PREFS_FILE), json).map_err(|e| {
            tr_string(
                format!("无法保存界面设置：{e}"),
                format!("Could not save interface settings: {e}"),
            )
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn theme_preference_roundtrips_and_bad_files_fall_back() {
        let dir = tempfile::tempdir().unwrap();
        assert_eq!(UiPrefs::load(dir.path()).theme, ThemePref::Light);
        assert!(!dir.path().join(PREFS_FILE).exists());

        let prefs = UiPrefs {
            theme: ThemePref::Light,
            language: Language::En,
            lan_access: true,
            lan_ip: Some("192.168.1.20".parse().unwrap()),
            setup_complete: true,
            proxy_port: Some(18787),
            admin_port: Some(18788),
        };
        prefs.save(dir.path()).unwrap();
        assert_eq!(UiPrefs::load(dir.path()), prefs);
        assert_eq!(prefs.theme.toggled(), ThemePref::Dark);
        assert_eq!(ThemePref::Dark.toggled().mode(), ThemeMode::Light);
        assert_eq!(prefs.language.toggled(), Language::Zh);
        assert!(prefs.lan_access);
        assert_eq!(prefs.lan_ip, Some("192.168.1.20".parse().unwrap()));
        assert!(prefs.setup_complete);
        assert_eq!(prefs.proxy_port, Some(18787));
        assert_eq!(prefs.admin_port, Some(18788));

        // Older files without the optional port fields keep loading cleanly.
        std::fs::write(
            dir.path().join(PREFS_FILE),
            r#"{"theme":"light","language":"zh","lan_access":true}"#,
        )
        .unwrap();
        let legacy = UiPrefs::load(dir.path());
        assert_eq!(legacy.theme, ThemePref::Light);
        assert_eq!(legacy.proxy_port, None);
        assert_eq!(legacy.admin_port, None);
        assert_eq!(legacy.lan_ip, None);
        assert!(!legacy.setup_complete);

        std::fs::write(dir.path().join(PREFS_FILE), "not json").unwrap();
        assert_eq!(UiPrefs::load(dir.path()).theme, ThemePref::Light);
    }
}
