//! Vaultkey desktop UI, built with GPUI Kit (`gpui-kit`).
//!
//! The window is a thin, fully graphical client over the local admin API. It
//! automatically launches `vaultkey serve` on first use; closing the window
//! leaves the proxy running so API clients keep working.

mod client;
mod forms;
mod i18n;
mod lan;
mod prefs;

use std::cmp::Ordering;
use std::net::{IpAddr, Ipv4Addr};
use std::sync::Arc;

use gpui_kit::assets::IconName;
use gpui_kit::base::{Disableable as _, h_flex, v_flex};
use gpui_kit::component::scroll::ScrollableElement as _;
use gpui_kit::component::{
    ActiveTheme as _, Icon, Sizable as _, Theme, WindowExt as _,
    button::{Button, ButtonCustomVariant, ButtonVariants as _},
    chart::BarChart,
    checkbox::Checkbox,
    empty::{
        Empty, EmptyContent, EmptyDescription, EmptyHeader, EmptyMedia, EmptyMediaVariant,
        EmptyTitle,
    },
    input::{Input, InputState},
    label::Label,
    notification::{Notification, NotificationType},
    popover::Popover,
    radio::Radio,
    sidebar::{Sidebar, SidebarFooter, SidebarGroup, SidebarHeader, SidebarMenu, SidebarMenuItem},
    switch::Switch,
};
use gpui_kit::prelude::*;
use gpui_kit::{
    App, Bounds, ClipboardItem, FontWeight, Hsla, SharedString, Window, WindowBounds,
    WindowOptions, application, div, init, open_window, px, size,
};

use vaultkey::config::AppConfig;
use vaultkey::models::{
    DailyOverview, KeyView, Overview, ProviderView, TestResult, effective_allowed_models,
};
use vaultkey::util::{format_local, thousands};

use client::{Snapshot, api_client, load_snapshot};
use forms::{KeyEditForm, KeyForm, PortForm, ProviderForm};
use i18n::{set_language, tr, tr_string};
use prefs::UiPrefs;

const WINDOW_WIDTH: f32 = 1320.;
const WINDOW_HEIGHT: f32 = 840.;

const COL_NAME: f32 = 160.;
const COL_PROVIDER: f32 = 96.;
const COL_STATUS: f32 = 100.;
const COL_EXPIRY: f32 = 156.;
const COL_ACTIONS: f32 = 260.;

// ---------------------------------------------------------------------------
// Entry point
// ---------------------------------------------------------------------------

/// Resolve the bind address from the LAN toggle and an optional specific IP.
/// With LAN off the proxy always returns to loopback; with LAN on a selected
/// IP binds only that adapter address, otherwise all IPv4 interfaces.
fn lan_bind_for_selection(enabled: bool, selected_ip: Option<IpAddr>) -> IpAddr {
    if enabled {
        selected_ip.unwrap_or(IpAddr::V4(Ipv4Addr::UNSPECIFIED))
    } else {
        IpAddr::V4(Ipv4Addr::LOCALHOST)
    }
}

/// Pick the startup/toggle bind address from a saved preference. A specific
/// IP is only restored while it still belongs to an active local adapter;
/// otherwise fall back to all interfaces and clear the stale selection.
fn resolve_lan_bind(
    enabled: bool,
    saved_ip: Option<IpAddr>,
    interfaces: &[lan::LanInterface],
) -> (IpAddr, Option<IpAddr>) {
    if !enabled {
        return (lan_bind_for_selection(false, None), saved_ip);
    }
    let selected_ip = saved_ip.filter(|ip| interfaces.iter().any(|interface| interface.ip == *ip));
    (lan_bind_for_selection(true, selected_ip), selected_ip)
}

/// Gracefully stop the daemon for `old_config`, start it with `new_config`
/// (possibly different bind address and/or ports), and verify that the new
/// admin API reports the expected addresses. On failure, best-effort restart
/// the previous configuration and return its config for the UI to restore.
fn restart_daemon_for_config(
    old_config: AppConfig,
    new_config: AppConfig,
) -> Result<(AppConfig, Snapshot), (String, AppConfig)> {
    if let Ok(client) = api_client(&old_config) {
        let _ = client.shutdown();
    }
    for _ in 0..50 {
        if !client::daemon_healthy(&old_config) {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(100));
    }
    if client::daemon_healthy(&old_config) {
        return Err((
            tr(
                "旧后台代理未能及时停止，网络设置未生效，请重试。",
                "The old background proxy did not stop in time; network settings were not changed. Please retry.",
            )
            .to_string(),
            old_config,
        ));
    }
    match load_snapshot(&new_config) {
        Ok(snapshot) => {
            let applied = snapshot.overview.proxy_bind == new_config.proxy_bind.to_string()
                && snapshot.overview.proxy_url == new_config.proxy_url()
                && snapshot.overview.admin_url == new_config.admin_api_url();
            if !applied {
                if let Ok(client) = api_client(&new_config) {
                    let _ = client.shutdown();
                }
                for _ in 0..30 {
                    if !client::daemon_healthy(&new_config) {
                        break;
                    }
                    std::thread::sleep(std::time::Duration::from_millis(100));
                }
                let _ = load_snapshot(&old_config);
                return Err((
                    tr(
                        "后台代理没有使用新的网络设置，已恢复原设置。",
                        "The background proxy did not apply the new network settings; the previous settings were restored.",
                    )
                    .to_string(),
                    old_config,
                ));
            }
            Ok((new_config, snapshot))
        }
        Err(message) => {
            // Best effort: bring the daemon back on its previous settings so
            // the desktop app stays usable after a port conflict.
            let _ = load_snapshot(&old_config);
            Err((message, old_config))
        }
    }
}

pub fn run_gui(mut config: AppConfig) -> Result<(), String> {
    let mut startup_prefs = UiPrefs::load(&config.data_dir);
    set_language(startup_prefs.language);
    if config.proxy_bind_explicit {
        startup_prefs.lan_access = !config.proxy_bind.is_loopback();
    } else {
        let interfaces = lan::lan_interfaces();
        let (bind, selected_ip) =
            resolve_lan_bind(startup_prefs.lan_access, startup_prefs.lan_ip, &interfaces);
        config.proxy_bind = bind;
        startup_prefs.lan_ip = selected_ip;
    }
    // CLI/environment ports win; otherwise restore the ports last applied in
    // the desktop app. Ignore zero or colliding saved values so a damaged
    // preference file cannot block startup.
    if !config.proxy_port_explicit
        && let Some(port) = startup_prefs
            .proxy_port
            .filter(|port| *port > 0 && *port != config.admin_port)
    {
        config.proxy_port = port;
    }
    if !config.admin_port_explicit
        && let Some(port) = startup_prefs
            .admin_port
            .filter(|port| *port > 0 && *port != config.proxy_port)
    {
        config.admin_port = port;
    }
    application()
        // `AllAssets` registers the full Lucide catalog; the smaller default
        // bundle leaves most of the icons used on our pages blank.
        .with_assets(gpui_kit::assets::AllAssets)
        .run(move |cx| {
            init(cx);
            // The component library follows theme tokens for every control
            // (buttons, inputs, dialogs, charts...), so the whole window
            // switches between the built-in dark and light themes together.
            Theme::change(startup_prefs.theme.mode(), None, cx);
            let bounds = Bounds::centered(None, size(px(WINDOW_WIDTH), px(WINDOW_HEIGHT)), cx);
            let options = WindowOptions {
                window_bounds: Some(WindowBounds::Windowed(bounds)),
                icon: app_icon(),
                app_id: Some("Vaultkey".to_string()),
                ..Default::default()
            };
            let view_config = config.clone();
            open_window(options, cx, move |_window, cx| {
                let config = view_config.clone();
                cx.new(move |cx| AppRoot::new(config, startup_prefs, cx))
            })
            .detach_and_log_err(cx);
            cx.activate(true);
        });
    Ok(())
}

/// Decode the bundled PNG into the RGBA bitmap GPUI uses for the taskbar /
/// title-bar window icon. The same artwork is embedded in the .exe via build.rs.
fn app_icon() -> Option<Arc<image::RgbaImage>> {
    image::load_from_memory(include_bytes!("../../assets/vaultkey.png"))
        .ok()
        .map(|image| Arc::new(image.to_rgba8()))
}

// ---------------------------------------------------------------------------
// Shared theme snapshot and small helpers
// ---------------------------------------------------------------------------

#[derive(Clone, Copy)]
pub(crate) struct Palette {
    pub background: Hsla,
    pub foreground: Hsla,
    pub muted: Hsla,
    pub muted_fg: Hsla,
    pub border: Hsla,
    pub primary: Hsla,
    pub success: Hsla,
    pub danger: Hsla,
    pub warning: Hsla,
}

pub(crate) fn palette(cx: &App) -> Palette {
    let theme = cx.theme();
    Palette {
        background: theme.background,
        foreground: theme.foreground,
        muted: theme.muted,
        muted_fg: theme.muted_foreground,
        border: theme.border,
        primary: theme.primary,
        success: theme.success,
        danger: theme.danger,
        warning: theme.warning,
    }
}

pub(crate) fn toast(
    window: &mut Window,
    kind: NotificationType,
    message: impl Into<gpui_kit::SharedString>,
    cx: &mut App,
) {
    window.push_notification(Notification::new().message(message).with_type(kind), cx);
}

/// Show a full secret in a read-only input with a copy button.
pub(crate) fn open_secret_dialog(
    window: &mut Window,
    cx: &mut App,
    secret: String,
    title: String,
    note: String,
) {
    let input = cx.new(|cx| {
        InputState::new(window, cx)
            .default_value(secret.clone())
            .masked(false)
    });
    let muted_color = palette(cx).muted_fg;
    let copy_source = secret.clone();
    window.open_dialog(cx, move |dialog, _, _| {
        let copy_for_button = copy_source.clone();
        dialog
            .title(title.clone())
            .w(px(600.))
            .child(
                v_flex()
                    .gap_3()
                    .w_full()
                    .child(
                        Label::new(note.clone())
                            .text_size(px(12.))
                            .text_color(muted_color),
                    )
                    .child(Input::new(&input).readonly(true)),
            )
            .footer({
                let secret = copy_for_button.clone();
                h_flex()
                    .justify_end()
                    .gap_2()
                    .child(
                        Button::new("secret-dialog-copy")
                            .primary()
                            .icon(IconName::Copy)
                            .label(tr("复制密钥", "Copy key"))
                            .on_click(move |_, _, cx| {
                                cx.write_to_clipboard(ClipboardItem::new_string(secret.clone()));
                            }),
                    )
                    .child(
                        Button::new("secret-dialog-close")
                            .label(tr("完成", "Done"))
                            .on_click(|_, window, cx| window.close_dialog(cx)),
                    )
            })
    });
}

fn status_style(status: &str, p: Palette) -> (&'static str, Hsla) {
    match status {
        "active" => (tr("运行中", "Active"), p.success),
        "exhausted" => (tr("预算用尽", "Budget exhausted"), p.warning),
        "expired" => (tr("已过期", "Expired"), p.muted_fg),
        "revoked" => (tr("已吊销", "Revoked"), p.danger),
        _ => (tr("未知", "Unknown"), p.muted_fg),
    }
}

fn status_pill(p: Palette, status: &str) -> impl IntoElement {
    let (label, color) = status_style(status, p);
    div()
        .px(px(10.))
        .py(px(4.))
        .rounded_full()
        .bg(color.opacity(0.12))
        .text_color(color)
        .text_size(px(11.))
        .font_weight(FontWeight::SEMIBOLD)
        .child(label)
}

fn tag(p: Palette, text: impl Into<String>, color: Hsla) -> impl IntoElement {
    let _ = p;
    div()
        .px(px(8.))
        .py(px(3.))
        .rounded_full()
        .bg(color.opacity(0.10))
        .text_color(color)
        .text_size(px(11.))
        .child(text.into())
}

pub(crate) fn provider_kind_display(kind: &str) -> &'static str {
    match kind {
        "deepseek" => "DeepSeek",
        "opencode_go" => "OpenCode Go",
        _ => tr("OpenAI 兼容", "OpenAI-compatible"),
    }
}

fn icon_tile(p: Palette, icon: IconName, color: Hsla, size: f32) -> impl IntoElement {
    let _ = p;
    h_flex()
        .items_center()
        .justify_center()
        .flex_none()
        .size(px(size))
        .rounded_lg()
        .bg(color.opacity(0.12))
        .child(Icon::new(icon).size(px(size * 0.48)).text_color(color))
}

fn page_header(
    p: Palette,
    title: &'static str,
    subtitle: &'static str,
    actions: impl IntoElement,
) -> impl IntoElement {
    h_flex()
        .justify_between()
        .items_end()
        .gap_4()
        .w_full()
        .child(
            v_flex()
                .gap(px(3.))
                .flex_1()
                .min_w(px(0.))
                .child(
                    Label::new(title)
                        .text_size(px(24.))
                        .font_weight(FontWeight::BOLD),
                )
                .child(
                    Label::new(subtitle)
                        .text_size(px(12.))
                        .text_color(p.muted_fg),
                ),
        )
        .child(h_flex().gap_2().flex_none().child(actions))
}

fn metric_tile(p: Palette, label: &'static str, value: String) -> impl IntoElement {
    v_flex()
        .id(format!("metric-tile-{label}"))
        .flex_1()
        .min_w(px(0.))
        .gap(px(2.))
        .child(
            Label::new(label)
                .id(format!("metric-label-{label}"))
                .text_size(px(11.))
                .text_color(p.muted_fg),
        )
        .child(
            Label::new(value.clone())
                .id(format!("metric-value-{label}"))
                .text_size(px(22.))
                .font_weight(FontWeight::SEMIBOLD),
        )
}

fn inline_error(p: Palette, message: String) -> impl IntoElement {
    h_flex()
        .items_start()
        .gap_2()
        .p_4()
        .rounded_lg()
        .border_1()
        .border_color(p.danger)
        .child(
            Icon::new(IconName::CircleAlert)
                .text_color(p.danger)
                .size(px(16.)),
        )
        .child(
            div()
                .flex_1()
                .child(Label::new(message).text_size(px(12.)).text_color(p.danger)),
        )
}

#[derive(Clone)]
struct ChartDatum {
    label: String,
    tokens: f64,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Page {
    Setup,
    Keys,
    Providers,
    Guide,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum SetupStage {
    Upstream,
    Key,
    Connect,
    Done,
}

impl SetupStage {
    fn completed_steps(self) -> usize {
        match self {
            Self::Upstream => 0,
            Self::Key => 1,
            Self::Connect => 2,
            Self::Done => 3,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum SetupStepVisual {
    Done,
    Current,
    Pending,
}

/// An upstream can actually serve a client once it is enabled and has at
/// least one allowed model.
fn provider_ready(provider: &ProviderView) -> bool {
    provider.enabled && !provider.allowed_models.is_empty()
}

/// A virtual key is usable for setup once it is active on a ready upstream
/// and the upstream/key allowlist intersection is non-empty.
fn key_ready(key: &KeyView, providers: &[ProviderView]) -> bool {
    key.status == "active"
        && providers.iter().any(|provider| {
            provider.id == key.provider_id
                && provider_ready(provider)
                && !effective_allowed_models(&provider.allowed_models, &key.allowed_models)
                    .is_empty()
        })
}

/// Guided setup is derived from live data rather than a sticky "started"
/// flag, so deleting an upstream or losing the last usable key brings the
/// relevant step back. A first successful proxied response (or an explicit
/// confirmation on the Connect step) completes the guide; failed upstream
/// calls stay on Connect so the user can fix the upstream first.
fn setup_stage(
    providers: &[ProviderView],
    keys: &[KeyView],
    successful_requests: i64,
    setup_confirmed: bool,
) -> SetupStage {
    if !providers.iter().any(provider_ready) {
        SetupStage::Upstream
    } else if !keys.iter().any(|key| key_ready(key, providers)) {
        SetupStage::Key
    } else if setup_confirmed || successful_requests > 0 {
        SetupStage::Done
    } else {
        SetupStage::Connect
    }
}

fn setup_step_visual(stage: SetupStage, step: usize) -> SetupStepVisual {
    let completed = stage.completed_steps();
    if stage == SetupStage::Done || step < completed {
        SetupStepVisual::Done
    } else if step == completed {
        SetupStepVisual::Current
    } else {
        SetupStepVisual::Pending
    }
}

/// Which virtual-key statuses are shown in the Keys list. Revoked keys are
/// hidden by default so the working set stays easy to scan; they are never
/// deleted and can be revealed by ticking the status. Unknown future statuses
/// stay visible instead of silently disappearing from the list.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct KeyStatusFilter {
    active: bool,
    exhausted: bool,
    expired: bool,
    revoked: bool,
}

impl Default for KeyStatusFilter {
    fn default() -> Self {
        Self {
            active: true,
            exhausted: true,
            expired: true,
            revoked: false,
        }
    }
}

impl KeyStatusFilter {
    fn all() -> Self {
        Self {
            active: true,
            exhausted: true,
            expired: true,
            revoked: true,
        }
    }

    fn matches(self, status: &str) -> bool {
        match status {
            "active" => self.active,
            "exhausted" => self.exhausted,
            "expired" => self.expired,
            "revoked" => self.revoked,
            _ => true,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum KeySortColumn {
    Name,
    Upstream,
    Status,
    Expiry,
    Usage,
}

impl KeySortColumn {
    fn key(self) -> &'static str {
        match self {
            Self::Name => "name",
            Self::Upstream => "upstream",
            Self::Status => "status",
            Self::Expiry => "expiry",
            Self::Usage => "usage",
        }
    }

    fn initial_direction(self) -> SortDirection {
        if self == Self::Usage {
            SortDirection::Descending
        } else {
            SortDirection::Ascending
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum SortDirection {
    Ascending,
    Descending,
}

impl SortDirection {
    fn toggled(self) -> Self {
        match self {
            Self::Ascending => Self::Descending,
            Self::Descending => Self::Ascending,
        }
    }
}

fn key_status_rank(status: &str) -> u8 {
    match status {
        "active" => 0,
        "exhausted" => 1,
        "expired" => 2,
        "revoked" => 3,
        _ => 4,
    }
}

/// Stable table ordering. The requested column/direction decides the primary
/// order; ties keep the server's default newest-first order.
fn compare_keys(
    a: &KeyView,
    b: &KeyView,
    column: KeySortColumn,
    direction: SortDirection,
) -> Ordering {
    let primary = match column {
        KeySortColumn::Name => a
            .name
            .to_lowercase()
            .cmp(&b.name.to_lowercase())
            .then_with(|| a.name.cmp(&b.name)),
        KeySortColumn::Upstream => a
            .provider_name
            .to_lowercase()
            .cmp(&b.provider_name.to_lowercase())
            .then_with(|| a.provider_name.cmp(&b.provider_name)),
        KeySortColumn::Status => key_status_rank(&a.status).cmp(&key_status_rank(&b.status)),
        KeySortColumn::Expiry => a
            .expires_at
            .unwrap_or(i64::MAX)
            .cmp(&b.expires_at.unwrap_or(i64::MAX)),
        KeySortColumn::Usage => a
            .usage
            .total_tokens
            .cmp(&b.usage.total_tokens)
            .then_with(|| a.usage.requests.cmp(&b.usage.requests)),
    };
    let ordered = if direction == SortDirection::Descending {
        primary.reverse()
    } else {
        primary
    };
    ordered
        .then_with(|| b.created_at.cmp(&a.created_at))
        .then_with(|| b.id.cmp(&a.id))
}

// ---------------------------------------------------------------------------
// Root view state
// ---------------------------------------------------------------------------

pub(crate) struct AppRoot {
    pub(crate) config: AppConfig,
    page: Page,
    /// The first successful snapshot chooses the default landing page once;
    /// later refreshes must not move the user away from the page they chose.
    landing_initialized: bool,
    loading: bool,
    connected: bool,
    error: Option<String>,
    overview: Option<Overview>,
    providers: Vec<ProviderView>,
    keys: Vec<KeyView>,
    key_filter: KeyStatusFilter,
    key_sort: Option<(KeySortColumn, SortDirection)>,
    /// Model used in the Connect page's copyable curl example. This only
    /// chooses an example/snippet; downstream clients still pick their own
    /// request `model` from the key's effective allowlist.
    guide_model: Option<String>,
    daily: Vec<DailyOverview>,
    busy_provider: Option<String>,
    test_result: Option<(String, TestResult)>,
    prefs: UiPrefs,
    lan_busy: bool,
    /// Active adapter IPv4 addresses offered in the listening-IP picker.
    lan_interfaces: Vec<lan::LanInterface>,
    ports_busy: bool,
    firewall_busy: bool,
    /// A background first-request watcher is active for the Connect step.
    setup_watch_active: bool,
    /// Full value of the key created during this GUI session, shown in a
    /// dismissible card until the user hides it or creates another one.
    recent_secret: Option<RecentSecret>,
}

#[derive(Clone)]
struct RecentSecret {
    name: String,
    secret: String,
    /// True when this value came from rotating an existing key rather than
    /// creating a new one.
    rotated: bool,
}

impl AppRoot {
    fn new(config: AppConfig, prefs: UiPrefs, cx: &mut Context<Self>) -> Self {
        let task_config = config.clone();
        let task = cx
            .background_executor()
            .spawn(async move { load_snapshot(&task_config) });
        cx.spawn(async move |weak, cx| {
            let result = task.await;
            let _ = weak.update_in(cx, |this, _window, cx| {
                this.apply_snapshot(result, cx);
                cx.notify();
            });
        })
        .detach();
        Self {
            config,
            page: Page::Setup,
            landing_initialized: false,
            loading: true,
            connected: false,
            error: None,
            overview: None,
            providers: Vec::new(),
            keys: Vec::new(),
            key_filter: KeyStatusFilter::default(),
            key_sort: None,
            guide_model: None,
            daily: Vec::new(),
            busy_provider: None,
            test_result: None,
            prefs,
            lan_busy: false,
            lan_interfaces: lan::lan_interfaces(),
            ports_busy: false,
            firewall_busy: false,
            setup_watch_active: false,
            recent_secret: None,
        }
    }

    /// Switch between the built-in dark and light GPUI Kit themes and persist
    /// the choice in `<data_dir>/ui-settings.json` for the next launch.
    fn toggle_theme(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.prefs.theme = self.prefs.theme.toggled();
        Theme::change(self.prefs.theme.mode(), Some(window), cx);
        if let Err(message) = self.prefs.save(&self.config.data_dir) {
            toast(window, NotificationType::Error, message, cx);
        }
        cx.notify();
    }

    /// Switch the whole interface between Simplified Chinese and English and
    /// persist the choice alongside the theme preference.
    fn toggle_language(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.prefs.language = self.prefs.language.toggled();
        set_language(self.prefs.language);
        if let Err(message) = self.prefs.save(&self.config.data_dir) {
            toast(window, NotificationType::Error, message, cx);
        }
        toast(
            window,
            NotificationType::Success,
            tr(
                "界面语言已切换为中文",
                "Interface language switched to English",
            ),
            cx,
        );
        cx.notify();
    }

    fn lan_enabled(&self) -> bool {
        !self.config.proxy_bind.is_loopback()
    }

    fn has_ready_upstream(&self) -> bool {
        self.providers.iter().any(provider_ready)
    }

    fn has_ready_key(&self) -> bool {
        self.keys.iter().any(|key| key_ready(key, &self.providers))
    }

    /// Newest usable key, used by the guided Connect step to copy the key
    /// that is most likely the one the user just created.
    fn ready_key(&self) -> Option<&KeyView> {
        self.keys
            .iter()
            .filter(|key| key_ready(key, &self.providers))
            .max_by_key(|key| key.created_at)
    }

    fn setup_stage(&self) -> SetupStage {
        setup_stage(
            &self.providers,
            &self.keys,
            self.overview
                .as_ref()
                .map_or(0, |overview| overview.successful_requests),
            self.prefs.setup_complete,
        )
    }

    fn setup_complete(&self) -> bool {
        self.prefs.setup_complete || self.setup_stage() == SetupStage::Done
    }

    /// URL clients should use right now. LAN mode prefers the advertised LAN
    /// address (or the specific bound IP) and falls back to loopback when no
    /// LAN address can be found.
    fn advertised_lan_base(&self) -> Option<String> {
        if !self.lan_enabled() {
            return None;
        }
        if self.config.proxy_bind.is_unspecified() {
            let fallback_lan_ip = self
                .lan_interfaces
                .iter()
                .map(|interface| interface.ip)
                .find(|ip| matches!(ip, IpAddr::V4(v4) if v4.is_private()))
                .or_else(|| self.lan_interfaces.first().map(|interface| interface.ip));
            lan::detect_lan_ipv4()
                .map(IpAddr::V4)
                .or(fallback_lan_ip)
                .map(|ip| format!("http://{ip}:{}/v1", self.config.proxy_port))
        } else {
            Some(format!("{}/v1", self.config.proxy_listen_url()))
        }
    }

    fn advertised_client_base(&self) -> String {
        self.advertised_lan_base()
            .unwrap_or_else(|| format!("{}/v1", self.config.proxy_url()))
    }

    /// Watch for the first successful proxied request while the guide is at its Connect
    /// step. The watcher is independent of the visible page so leaving the
    /// guide for the Connect/Keys pages still produces completion feedback.
    fn ensure_setup_watch(&mut self, cx: &mut Context<Self>) {
        if self.setup_watch_active
            || self.prefs.setup_complete
            || self.setup_stage() != SetupStage::Connect
        {
            return;
        }
        self.setup_watch_active = true;
        cx.spawn(async move |weak, cx| {
            loop {
                cx.background_executor()
                    .timer(std::time::Duration::from_secs(3))
                    .await;
                let keep_going = weak
                    .update_in(cx, |this, window, cx| {
                        let stage = this.setup_stage();
                        if this.prefs.setup_complete || stage != SetupStage::Connect {
                            this.setup_watch_active = false;
                            if !this.prefs.setup_complete && stage == SetupStage::Done {
                                toast(
                                    window,
                                    NotificationType::Success,
                                    tr(
                                        "已收到第一条成功的代理请求，接入完成",
                                        "First successful proxied request received — setup complete",
                                    ),
                                    cx,
                                );
                            }
                            return false;
                        }
                        if this.connected && !this.loading {
                            this.refresh(cx);
                        }
                        true
                    })
                    .unwrap_or(false);
                if !keep_going {
                    break;
                }
            }
        })
        .detach();
    }

    fn complete_setup(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.setup_stage() != SetupStage::Connect {
            return;
        }
        self.prefs.setup_complete = true;
        self.page = Page::Keys;
        if let Err(message) = self.prefs.save(&self.config.data_dir) {
            toast(window, NotificationType::Error, message, cx);
        } else {
            toast(
                window,
                NotificationType::Success,
                tr(
                    "接入引导已完成，开始使用 Vaultkey 吧",
                    "Setup complete — you're ready to use Vaultkey",
                ),
                cx,
            );
        }
        cx.notify();
    }

    /// Stop the current daemon, bind the proxy to all interfaces, a remembered
    /// specific IP, or back to loopback only, then restart it and persist the
    /// choice. The admin API always stays on 127.0.0.1; only the forwarding
    /// proxy is changed.
    fn set_lan_access_async(&mut self, enabled: bool, cx: &mut Context<Self>) {
        if self.lan_busy || self.ports_busy || enabled == self.lan_enabled() {
            return;
        }
        let interfaces = lan::lan_interfaces();
        let previous_lan_ip = self.prefs.lan_ip;
        let (bind, selected_ip) = resolve_lan_bind(enabled, previous_lan_ip, &interfaces);
        let fell_back = enabled && previous_lan_ip.is_some() && selected_ip.is_none();
        self.lan_busy = true;
        self.lan_interfaces = interfaces;
        cx.notify();
        let old_config = self.config.clone();
        let mut new_config = old_config.clone();
        new_config.proxy_bind = bind;
        let task = cx
            .background_executor()
            .spawn(async move { restart_daemon_for_config(old_config, new_config) });
        cx.spawn(async move |weak, cx| {
            let result = task.await;
            let _ = weak.update_in(cx, |this, window, cx| {
                this.lan_busy = false;
                match result {
                    Ok((config, snapshot)) => {
                        this.config = config;
                        this.prefs.lan_access = enabled;
                        if enabled {
                            this.prefs.lan_ip = selected_ip;
                        }
                        if let Err(message) = this.prefs.save(&this.config.data_dir) {
                            toast(window, NotificationType::Error, message, cx);
                        }
                        this.lan_interfaces = lan::lan_interfaces();
                        this.apply_snapshot(Ok(snapshot), cx);
                        toast(
                            window,
                            NotificationType::Success,
                            if enabled {
                                if let Some(ip) = selected_ip {
                                    tr_string(
                                        format!("局域网访问已开启：仅监听 {ip}"),
                                        format!("LAN access enabled: listening only on {ip}"),
                                    )
                                } else if fell_back {
                                    tr(
                                        "上次选择的 IP 当前不可用，已改为监听所有网卡（0.0.0.0）",
                                        "The previously selected IP is unavailable; now listening on all adapters (0.0.0.0)",
                                    )
                                    .to_string()
                                } else {
                                    tr(
                                        "局域网访问已开启：正在监听所有网卡（0.0.0.0）",
                                        "LAN access enabled: listening on all adapters (0.0.0.0)",
                                    )
                                    .to_string()
                                }
                            } else {
                                tr(
                                    "局域网访问已关闭；代理现在只监听本机",
                                    "LAN access disabled; the proxy now listens on localhost only",
                                )
                                .to_string()
                            },
                            cx,
                        );
                    }
                    Err((message, old_config)) => {
                        this.config = old_config;
                        this.lan_interfaces = lan::lan_interfaces();
                        toast(window, NotificationType::Error, message, cx);
                        this.refresh(cx);
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    /// Re-enumerate active adapters without touching the running daemon.
    fn refresh_lan_interfaces(&mut self, cx: &mut Context<Self>) {
        if self.lan_busy || self.ports_busy {
            return;
        }
        self.lan_interfaces = lan::lan_interfaces();
        cx.notify();
    }

    /// Switch the LAN listener to one specific adapter IP (`Some`) or back to
    /// all interfaces (`None`). The new address is verified through a daemon
    /// restart; failures restore the old config and leave prefs untouched.
    fn set_lan_bind_async(&mut self, selected_ip: Option<IpAddr>, cx: &mut Context<Self>) {
        if self.lan_busy || self.ports_busy || !self.lan_enabled() {
            return;
        }
        if let Some(ip) = selected_ip
            && !self
                .lan_interfaces
                .iter()
                .any(|interface| interface.ip == ip)
        {
            return;
        }
        let new_bind = lan_bind_for_selection(true, selected_ip);
        if new_bind == self.config.proxy_bind {
            return;
        }
        self.lan_busy = true;
        cx.notify();
        let old_config = self.config.clone();
        let mut new_config = old_config.clone();
        new_config.proxy_bind = new_bind;
        let task = cx
            .background_executor()
            .spawn(async move { restart_daemon_for_config(old_config, new_config) });
        cx.spawn(async move |weak, cx| {
            let result = task.await;
            let _ = weak.update_in(cx, |this, window, cx| {
                this.lan_busy = false;
                match result {
                    Ok((config, snapshot)) => {
                        this.config = config;
                        this.prefs.lan_access = true;
                        this.prefs.lan_ip = selected_ip;
                        if let Err(message) = this.prefs.save(&this.config.data_dir) {
                            toast(window, NotificationType::Error, message, cx);
                        }
                        this.lan_interfaces = lan::lan_interfaces();
                        this.apply_snapshot(Ok(snapshot), cx);
                        toast(
                            window,
                            NotificationType::Success,
                            if let Some(ip) = selected_ip {
                                tr_string(
                                    format!("监听地址已切换为 {ip}，仅该网卡的代理端口开放"),
                                    format!(
                                        "Listening address switched to {ip}; only that adapter accepts proxy connections"
                                    ),
                                )
                            } else {
                                tr(
                                    "监听地址已切换为所有网卡（0.0.0.0）",
                                    "Listening address switched to all adapters (0.0.0.0)",
                                )
                                .to_string()
                            },
                            cx,
                        );
                    }
                    Err((message, old_config)) => {
                        this.config = old_config;
                        this.lan_interfaces = lan::lan_interfaces();
                        toast(window, NotificationType::Error, message, cx);
                        this.refresh(cx);
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn open_lan_bind_dialog(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.lan_busy || self.ports_busy || !self.lan_enabled() {
            return;
        }
        self.lan_interfaces = lan::lan_interfaces();
        let interfaces = self.lan_interfaces.clone();
        let current_bind = self.config.proxy_bind;
        let root = cx.entity();
        window.open_dialog(cx, move |dialog, _, cx| {
            let p = palette(cx);
            let all_root = root.clone();
            let all_option = bind_option_row(
                "lan-bind-option-all",
                current_bind.is_unspecified(),
                tr("所有网卡（0.0.0.0）", "All adapters (0.0.0.0)"),
                tr(
                    "同时监听本机每个 IPv4 地址，可从各网段访问",
                    "Listen on every local IPv4 address, reachable from each subnet",
                ),
                p,
                false,
                move |window, cx| {
                    window.close_dialog(cx);
                    all_root.update(cx, |this, cx| this.set_lan_bind_async(None, cx));
                },
            );
            let unknown_current = (!current_bind.is_unspecified()
                && !current_bind.is_loopback()
                && !interfaces.iter().any(|interface| interface.ip == current_bind))
            .then(|| {
                bind_option_row(
                    "lan-bind-option-current",
                    true,
                    format!("{}", current_bind),
                    tr(
                        "当前绑定地址（不在本机网卡列表中）",
                        "Current bind address (not in the local adapter list)",
                    ),
                    p,
                    true,
                    |_, _| {},
                )
            });
            let interface_options: Vec<gpui_kit::AnyElement> = interfaces
                .iter()
                .map(|interface| {
                    let ip = interface.ip;
                    let option_root = root.clone();
                    bind_option_row(
                        format!("lan-bind-option-{ip}"),
                        current_bind == ip,
                        if interface.name.is_empty() {
                            ip.to_string()
                        } else {
                            interface.name.clone()
                        },
                        format!("IPv4 · {ip}"),
                        p,
                        false,
                        move |window, cx| {
                            window.close_dialog(cx);
                            option_root.update(cx, |this, cx| {
                                this.set_lan_bind_async(Some(ip), cx)
                            });
                        },
                    )
                })
                .collect();
            dialog
                .title(tr("选择监听 IP", "Select listening IP"))
                .w(px(520.))
                .child(
                    v_flex()
                        .gap_3()
                        .w_full()
                        .child(
                            Label::new(tr(
                                "选择后立即重启后台代理并切换监听地址。指定 IP 时，只有该网卡的代理端口会开放；管理 API 始终只在本机监听。",
                                "Selecting an option restarts the background proxy and switches its listening address. A specific IP exposes the proxy only on that adapter; the admin API always stays local.",
                            ))
                            .text_size(px(12.))
                            .text_color(p.muted_fg),
                        )
                        .child(
                            div()
                                .id("lan-bind-options")
                                .w_full()
                                .max_h(px(360.))
                                .overflow_y_scrollbar()
                                .child(
                                    v_flex()
                                        .gap_2()
                                        .w_full()
                                        .when_some(unknown_current, |element, row| {
                                            element.child(row)
                                        })
                                        .child(all_option)
                                        .when(interfaces.is_empty(), |element| {
                                            element.child(
                                                Label::new(tr(
                                                    "未检测到其他可用的网卡 IPv4 地址，仍可选择监听所有网卡。",
                                                    "No other active adapter IPv4 addresses were detected; listening on all adapters is still available.",
                                                ))
                                                .text_size(px(11.))
                                                .text_color(p.muted_fg),
                                            )
                                        })
                                        .children(interface_options),
                                ),
                        )
                        .child(
                            h_flex()
                                .justify_end()
                                .gap_2()
                                .child(
                                    Button::new("lan-bind-cancel")
                                        .label(tr("取消", "Cancel"))
                                        .on_click(|_, window, cx| window.close_dialog(cx)),
                                ),
                        ),
                )
        });
    }

    /// Change the forwarding and admin ports. The daemon is restarted only
    /// after a successful verification on the new admin port; failures roll
    /// back to the previous configuration and leave the saved prefs untouched.
    fn set_ports_async(&mut self, proxy_port: u16, admin_port: u16, cx: &mut Context<Self>) {
        if self.lan_busy || self.ports_busy {
            return;
        }
        if proxy_port == 0 || admin_port == 0 || proxy_port == admin_port {
            return;
        }
        if proxy_port == self.config.proxy_port && admin_port == self.config.admin_port {
            return;
        }
        self.ports_busy = true;
        cx.notify();
        let old_config = self.config.clone();
        let mut new_config = old_config.clone();
        new_config.proxy_port = proxy_port;
        new_config.admin_port = admin_port;
        let task = cx
            .background_executor()
            .spawn(async move { restart_daemon_for_config(old_config, new_config) });
        cx.spawn(async move |weak, cx| {
            let result = task.await;
            let _ = weak.update_in(cx, |this, window, cx| {
                this.ports_busy = false;
                match result {
                    Ok((config, snapshot)) => {
                        this.config = config;
                        this.prefs.proxy_port = Some(this.config.proxy_port);
                        this.prefs.admin_port = Some(this.config.admin_port);
                        if let Err(message) = this.prefs.save(&this.config.data_dir) {
                            toast(window, NotificationType::Error, message, cx);
                        }
                        this.apply_snapshot(Ok(snapshot), cx);
                        toast(
                            window,
                            NotificationType::Success,
                            tr_string(
                                format!(
                                    "端口已更新：转发 {} · 管理 {}",
                                    this.config.proxy_port, this.config.admin_port
                                ),
                                format!(
                                    "Ports updated: proxy {} · admin {}",
                                    this.config.proxy_port, this.config.admin_port
                                ),
                            ),
                            cx,
                        );
                    }
                    Err((message, old_config)) => {
                        this.config = old_config;
                        toast(window, NotificationType::Error, message, cx);
                        this.refresh(cx);
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn open_port_dialog(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.lan_busy || self.ports_busy {
            return;
        }
        let root = cx.entity();
        let proxy_port = self.config.proxy_port;
        let admin_port = self.config.admin_port;
        let form = cx.new(|cx| PortForm::new(window, cx, root, proxy_port, admin_port));
        window.open_dialog(cx, move |dialog, _, _| {
            dialog
                .title(tr("配置端口", "Configure ports"))
                .w(px(540.))
                .child(form.clone())
        });
    }

    #[cfg(windows)]
    fn allow_firewall_async(&mut self, cx: &mut Context<Self>) {
        if self.firewall_busy {
            return;
        }
        self.firewall_busy = true;
        cx.notify();
        let port = self.config.proxy_port;
        let task = cx
            .background_executor()
            .spawn(async move { lan::allow_windows_firewall(port) });
        cx.spawn(async move |weak, cx| {
            let result = task.await;
            let _ = weak.update_in(cx, |this, window, cx| {
                this.firewall_busy = false;
                match result {
                    Ok(()) => toast(
                        window,
                        NotificationType::Success,
                        tr(
                            "已在 Windows 防火墙中放行 Vaultkey（仅专用网络、本地子网）",
                            "Vaultkey is now allowed through Windows Firewall (private networks, local subnet only)",
                        ),
                        cx,
                    ),
                    Err(message) => toast(window, NotificationType::Error, message, cx),
                }
                cx.notify();
            });
        })
        .detach();
    }

    pub(crate) fn set_recent_secret(&mut self, name: String, secret: String) {
        // A key the user just created must never be hidden by a filter chosen
        // for the previous list state.
        self.key_filter.active = true;
        self.recent_secret = Some(RecentSecret {
            name,
            secret,
            rotated: false,
        });
    }

    pub(crate) fn set_recent_rotated_secret(&mut self, name: String, secret: String) {
        self.key_filter.active = true;
        self.recent_secret = Some(RecentSecret {
            name,
            secret,
            rotated: true,
        });
    }

    /// First click on a new column uses its natural direction (A→Z, soonest
    /// expiry first, highest usage first); clicking the active column flips it.
    fn toggle_key_sort(&mut self, column: KeySortColumn, cx: &mut Context<Self>) {
        self.key_sort = Some(match self.key_sort {
            Some((current, direction)) if current == column => (column, direction.toggled()),
            _ => (column, column.initial_direction()),
        });
        cx.notify();
    }

    fn key_sort_button(
        &self,
        column: KeySortColumn,
        label: &'static str,
        cx: &mut Context<Self>,
    ) -> Button {
        let p = palette(cx);
        let (icon, active) = match self.key_sort {
            Some((current, direction)) if current == column => (
                match direction {
                    SortDirection::Ascending => IconName::ArrowUp,
                    SortDirection::Descending => IconName::ArrowDown,
                },
                true,
            ),
            _ => (IconName::ChevronsUpDown, false),
        };
        let color = if active { p.foreground } else { p.muted_fg };
        Button::new(format!("key-sort-{}", column.key()))
            .xsmall()
            .ghost()
            .px(px(0.))
            .h(px(20.))
            .child(Label::new(label).text_size(px(11.)).text_color(color))
            .child(Icon::new(icon).size(px(11.)).text_color(color))
            .accessibility_label(label)
            .tooltip(tr("点击切换排序方向", "Click to toggle sort direction"))
            .on_click(cx.listener(move |this, _, _, cx| this.toggle_key_sort(column, cx)))
    }

    fn apply_snapshot(&mut self, result: Result<Snapshot, String>, cx: &mut Context<Self>) {
        self.loading = false;
        match result {
            Ok(snapshot) => {
                self.connected = true;
                self.error = None;
                self.overview = Some(snapshot.overview);
                self.providers = snapshot.providers;
                self.keys = snapshot.keys;
                self.daily = snapshot.daily;
                if !self.landing_initialized {
                    self.landing_initialized = true;
                    if self.page == Page::Setup && self.setup_complete() {
                        self.page = Page::Keys;
                    }
                }
                self.ensure_setup_watch(cx);
            }
            Err(message) => {
                self.connected = false;
                self.error = Some(message);
            }
        }
    }

    fn refresh(&mut self, cx: &mut Context<Self>) {
        self.loading = true;
        self.error = None;
        cx.notify();
        let config = self.config.clone();
        let task = cx
            .background_executor()
            .spawn(async move { load_snapshot(&config) });
        cx.spawn(async move |weak, cx| {
            let result = task.await;
            let _ = weak.update_in(cx, |this, _window, cx| {
                this.apply_snapshot(result, cx);
                cx.notify();
            });
        })
        .detach();
    }

    // ----- Dialog openers --------------------------------------------------

    fn open_create_key_dialog(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !self.has_ready_upstream() {
            self.page = Page::Providers;
            cx.notify();
            toast(
                window,
                NotificationType::Warning,
                tr(
                    "请先启用上游服务并配置至少一个允许模型，再创建虚拟密钥",
                    "Enable an upstream and add at least one allowed model before creating a virtual key",
                ),
                cx,
            );
            return;
        }
        let root = cx.entity();
        let providers = self.providers.clone();
        let form = cx.new(|cx| KeyForm::new(window, cx, root, providers));
        window.open_dialog(cx, move |dialog, _, _| {
            dialog
                .title(tr("新建虚拟密钥", "New virtual key"))
                .w(px(560.))
                .child(form.clone())
        });
    }

    fn open_provider_dialog(
        &mut self,
        existing: Option<ProviderView>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let root = cx.entity();
        let config = self.config.clone();
        let title = if existing.is_some() {
            tr("编辑上游服务", "Edit upstream service")
        } else {
            tr("添加上游服务", "Add upstream service")
        };
        let form = cx.new(|cx| ProviderForm::new(window, cx, root, config, existing));
        window.open_dialog(cx, move |dialog, _, _| {
            dialog.title(title).w(px(620.)).child(form.clone())
        });
    }

    fn open_edit_key_dialog(&mut self, key: KeyView, window: &mut Window, cx: &mut Context<Self>) {
        if key.status == "revoked" {
            return;
        }
        let root = cx.entity();
        let provider_allowed_models = self
            .providers
            .iter()
            .find(|provider| provider.id == key.provider_id)
            .map(|provider| provider.allowed_models.clone())
            .unwrap_or_default();
        let form = cx.new(|cx| KeyEditForm::new(window, cx, root, key, provider_allowed_models));
        window.open_dialog(cx, move |dialog, _, _| {
            dialog
                .title(tr("编辑虚拟密钥", "Edit virtual key"))
                .w(px(600.))
                .child(form.clone())
        });
    }

    // ----- Key actions -----------------------------------------------------

    fn copy_key_async(&mut self, id: String, name: String, cx: &mut Context<Self>) {
        let config = self.config.clone();
        let task = cx.background_executor().spawn(async move {
            let client = api_client(&config)?;
            client.reveal_key(&id)
        });
        cx.spawn(async move |weak, cx| {
            let result = task.await;
            let _ = weak.update_in(cx, |_this, window, cx| match result {
                Ok(response) => {
                    cx.write_to_clipboard(ClipboardItem::new_string(response.secret));
                    toast(
                        window,
                        NotificationType::Success,
                        tr_string(
                            format!("已复制「{name}」到剪贴板"),
                            format!("Copied “{name}” to clipboard"),
                        ),
                        cx,
                    );
                }
                Err(message) => {
                    toast(window, NotificationType::Error, message, cx);
                }
            });
        })
        .detach();
    }

    fn view_key_async(&mut self, id: String, name: String, cx: &mut Context<Self>) {
        let config = self.config.clone();
        let task = cx.background_executor().spawn(async move {
            let client = api_client(&config)?;
            client.reveal_key(&id)
        });
        cx.spawn(async move |weak, cx| {
            let result = task.await;
            let _ = weak.update_in(cx, |_this, window, cx| match result {
                Ok(response) => {
                    open_secret_dialog(
                        window,
                        cx,
                        response.secret,
                        tr_string(format!("虚拟密钥 · {name}"), format!("Virtual key · {name}")),
                        tr(
                            "这是保存在本机的完整密钥。点击下方按钮复制，或关闭后随时在列表里再次复制。",
                            "This full key is stored on this machine. Copy it below, or close this dialog and copy it again from the list at any time.",
                        )
                        .to_string(),
                    );
                }
                Err(message) => {
                    toast(window, NotificationType::Error, message, cx);
                }
            });
        })
        .detach();
    }

    fn confirm_revoke(
        &mut self,
        id: String,
        name: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let root = cx.entity();
        window.open_dialog(cx, move |dialog, _, _| {
            let root_confirm = root.clone();
            let id_for_confirm = id.clone();
            let name_for_confirm = name.clone();
            let id_for_button = id_for_confirm.clone();
            let name_for_button = name_for_confirm.clone();
            let footer = h_flex()
                .justify_end()
                .gap_2()
                .child(
                    Button::new("revoke-confirm")
                        .danger()
                        .label(tr("吊销", "Revoke"))
                        .on_click(move |_, window, cx| {
                            window.close_dialog(cx);
                            let root = root_confirm.clone();
                            let id = id_for_button.clone();
                            let name = name_for_button.clone();
                            root.update(cx, |this, cx| {
                                this.revoke_key_async(id, name, cx);
                            });
                        }),
                )
                .child(
                    Button::new("revoke-cancel")
                        .label(tr("取消", "Cancel"))
                        .on_click(|_, window, cx| window.close_dialog(cx)),
                );
            dialog
                .title(tr("吊销虚拟密钥？", "Revoke virtual key?"))
                .child(
                    Label::new(tr_string(
                        format!(
                            "「{name_for_confirm}」将立即失效，使用它的客户端会收到 401。此操作不可撤销。"
                        ),
                        format!(
                            "“{name_for_confirm}” will stop working immediately; clients using it will receive 401. This cannot be undone."
                        ),
                    ))
                    .text_size(px(13.)),
                )
                .footer(footer)
        });
    }

    fn revoke_key_async(&mut self, id: String, name: String, cx: &mut Context<Self>) {
        let config = self.config.clone();
        let task = cx.background_executor().spawn(async move {
            let client = api_client(&config)?;
            client.revoke_key(&id)
        });
        cx.spawn(async move |weak, cx| {
            let result = task.await;
            let _ = weak.update_in(cx, |this, window, cx| match result {
                Ok(_) => {
                    toast(
                        window,
                        NotificationType::Success,
                        tr_string(format!("已吊销「{name}」"), format!("Revoked “{name}”")),
                        cx,
                    );
                    this.refresh(cx);
                }
                Err(message) => {
                    toast(window, NotificationType::Error, message, cx);
                }
            });
        })
        .detach();
    }

    // ----- Provider actions ------------------------------------------------

    fn set_provider_enabled(&mut self, id: String, enabled: bool, cx: &mut Context<Self>) {
        let config = self.config.clone();
        let task = cx.background_executor().spawn(async move {
            let client = api_client(&config)?;
            client.set_provider_enabled(&id, enabled)
        });
        cx.spawn(async move |weak, cx| {
            let result = task.await;
            let _ = weak.update_in(cx, |this, window, cx| match result {
                Ok(updated) => {
                    if let Some(provider) = this.providers.iter_mut().find(|p| p.id == updated.id) {
                        *provider = updated.clone();
                    }
                    toast(
                        window,
                        NotificationType::Success,
                        tr_string(
                            format!(
                                "已{}上游服务「{}」",
                                if enabled { "启用" } else { "停用" },
                                updated.name
                            ),
                            format!(
                                "{} upstream service “{}”",
                                if enabled { "Enabled" } else { "Disabled" },
                                updated.name
                            ),
                        ),
                        cx,
                    );
                    cx.notify();
                }
                Err(message) => {
                    toast(window, NotificationType::Error, message, cx);
                    this.refresh(cx);
                }
            });
        })
        .detach();
    }

    fn test_provider_async(&mut self, id: String, name: String, cx: &mut Context<Self>) {
        self.busy_provider = Some(id.clone());
        self.test_result = None;
        cx.notify();
        let config = self.config.clone();
        let task = cx.background_executor().spawn(async move {
            let client = api_client(&config)?;
            client.test_provider(&id)
        });
        cx.spawn(async move |weak, cx| {
            let result = task.await;
            let _ = weak.update_in(cx, |this, window, cx| {
                this.busy_provider = None;
                match result {
                    Ok(test) => {
                        let (kind, message) = if test.ok {
                            (
                                NotificationType::Success,
                                tr_string(
                                    format!("「{name}」连接成功 · {} ms", test.latency_ms),
                                    format!(
                                        "“{name}” connection succeeded · {} ms",
                                        test.latency_ms
                                    ),
                                ),
                            )
                        } else {
                            let detail = test
                                .detail
                                .clone()
                                .unwrap_or_else(|| tr("未知错误", "Unknown error").to_string());
                            (
                                NotificationType::Error,
                                tr_string(
                                    format!("「{name}」连接失败 · {detail}"),
                                    format!("“{name}” connection failed · {detail}"),
                                ),
                            )
                        };
                        toast(window, kind, message, cx);
                        this.test_result = Some((name, test));
                    }
                    Err(message) => {
                        toast(window, NotificationType::Error, message, cx);
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn view_provider_key_async(&mut self, id: String, name: String, cx: &mut Context<Self>) {
        let config = self.config.clone();
        let task = cx.background_executor().spawn(async move {
            let client = api_client(&config)?;
            client.reveal_provider_key(&id)
        });
        cx.spawn(async move |weak, cx| {
            let result = task.await;
            let _ = weak.update_in(cx, |_this, window, cx| match result {
                Ok(response) => {
                    open_secret_dialog(
                        window,
                        cx,
                        response.secret,
                        tr_string(
                            format!("上游 API key · {name}"),
                            format!("Upstream API key · {name}"),
                        ),
                        tr(
                            "这是该上游保存的真实 API key。请勿分享；Vaultkey 转发时会自动使用它。",
                            "This is the real API key saved for this upstream. Do not share it; Vaultkey applies it automatically when forwarding.",
                        )
                        .to_string(),
                    );
                }
                Err(message) => {
                    toast(window, NotificationType::Error, message, cx);
                }
            });
        })
        .detach();
    }

    fn confirm_delete_provider(
        &mut self,
        id: String,
        name: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let root = cx.entity();
        window.open_dialog(cx, move |dialog, _, _| {
            let root_confirm = root.clone();
            let id_for_confirm = id.clone();
            let name_for_confirm = name.clone();
            let id_for_button = id_for_confirm.clone();
            let name_for_button = name_for_confirm.clone();
            let footer = h_flex()
                .justify_end()
                .gap_2()
                .child(
                    Button::new("delete-provider-confirm")
                        .danger()
                        .label(tr("删除", "Delete"))
                        .on_click(move |_, window, cx| {
                            window.close_dialog(cx);
                            let root = root_confirm.clone();
                            let id = id_for_button.clone();
                            let name = name_for_button.clone();
                            root.update(cx, |this, cx| {
                                this.delete_provider_async(id, name, cx);
                            });
                        }),
                )
                .child(
                    Button::new("delete-provider-cancel")
                        .label(tr("取消", "Cancel"))
                        .on_click(|_, window, cx| window.close_dialog(cx)),
                );
            dialog
                .title(tr("删除上游服务？", "Delete upstream service?"))
                .child(
                    Label::new(tr_string(
                        format!(
                            "将删除「{name_for_confirm}」及其保存的 API key。仍有虚拟密钥绑定时无法删除。"
                        ),
                        format!(
                            "This deletes “{name_for_confirm}” and its saved API key. It cannot be deleted while any virtual key is still bound to it."
                        ),
                    ))
                    .text_size(px(13.)),
                )
                .footer(footer)
        });
    }

    fn delete_provider_async(&mut self, id: String, name: String, cx: &mut Context<Self>) {
        let config = self.config.clone();
        let task = cx.background_executor().spawn(async move {
            let client = api_client(&config)?;
            client.delete_provider(&id)
        });
        cx.spawn(async move |weak, cx| {
            let result = task.await;
            let _ = weak.update_in(cx, |this, window, cx| match result {
                Ok(_) => {
                    this.test_result = None;
                    toast(
                        window,
                        NotificationType::Success,
                        tr_string(
                            format!("已删除上游服务「{name}」"),
                            format!("Deleted upstream service “{name}”"),
                        ),
                        cx,
                    );
                    this.refresh(cx);
                }
                Err(message) => {
                    toast(window, NotificationType::Error, message, cx);
                }
            });
        })
        .detach();
    }

    fn confirm_stop_daemon(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let root = cx.entity();
        window.open_dialog(cx, move |dialog, _, _| {
            let root_confirm = root.clone();
            let footer = h_flex()
                .justify_end()
                .gap_2()
                .child(
                    Button::new("stop-daemon-confirm")
                        .danger()
                        .label(tr("停止后台代理", "Stop background proxy"))
                        .on_click(move |_, window, cx| {
                            window.close_dialog(cx);
                            let root = root_confirm.clone();
                            root.update(cx, |this, cx| {
                                this.shutdown_daemon_async(cx);
                            });
                        }),
                )
                .child(
                    Button::new("stop-daemon-cancel")
                        .label(tr("取消", "Cancel"))
                        .on_click(|_, window, cx| window.close_dialog(cx)),
                );
            dialog
                .title(tr("停止后台代理？", "Stop background proxy?"))
                .child(
                    Label::new(tr(
                        "停止后本机代理立即下线，正在使用虚拟密钥的客户端将无法请求。关闭窗口本身不会停止代理。",
                        "The local proxy goes offline immediately and clients using virtual keys can no longer send requests. Closing the window alone does not stop it.",
                    ))
                    .text_size(px(13.)),
                )
                .footer(footer)
        });
    }

    fn shutdown_daemon_async(&mut self, cx: &mut Context<Self>) {
        let config = self.config.clone();
        let task = cx.background_executor().spawn(async move {
            let client = api_client(&config)?;
            client.shutdown()
        });
        cx.spawn(async move |weak, cx| {
            let result = task.await;
            let _ = weak.update_in(cx, |this, window, cx| match result {
                Ok(_) => {
                    this.connected = false;
                    this.loading = false;
                    this.error = None;
                    this.overview = None;
                    this.providers.clear();
                    this.keys.clear();
                    this.daily.clear();
                    this.busy_provider = None;
                    this.test_result = None;
                    this.recent_secret = None;
                    this.lan_busy = false;
                    this.ports_busy = false;
                    this.firewall_busy = false;
                    toast(
                        window,
                        NotificationType::Success,
                        tr(
                            "后台代理已停止；转发端口已关闭",
                            "Background proxy stopped; forwarding ports are closed",
                        ),
                        cx,
                    );
                    cx.notify();
                }
                Err(message) => {
                    toast(window, NotificationType::Error, message, cx);
                }
            });
        })
        .detach();
    }
}

// ---------------------------------------------------------------------------
// Rendering
// ---------------------------------------------------------------------------

impl Render for AppRoot {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let p = palette(cx);
        let sidebar = self.render_sidebar(cx);
        let content = self.render_content(cx);
        h_flex()
            .size_full()
            .bg(p.background)
            .text_color(p.foreground)
            .child(sidebar)
            .child(
                div()
                    .flex_1()
                    .min_w(px(0.))
                    .h_full()
                    .bg(p.background)
                    .child(content),
            )
    }
}

impl AppRoot {
    fn render_sidebar(&self, cx: &mut Context<Self>) -> gpui_kit::AnyElement {
        let p = palette(cx);
        let page = self.page;

        let mut menu = SidebarMenu::new();
        if !self.setup_complete() {
            menu = menu.child(
                SidebarMenuItem::new(tr("开始使用", "Get started"))
                    .icon(IconName::ListChecks)
                    .active(page == Page::Setup)
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.page = Page::Setup;
                        this.ensure_setup_watch(cx);
                        cx.notify();
                    })),
            );
        }
        menu = menu
            .child(
                SidebarMenuItem::new(tr("上游服务", "Upstreams"))
                    .icon(IconName::Server)
                    .active(page == Page::Providers)
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.page = Page::Providers;
                        cx.notify();
                    })),
            )
            .child(
                SidebarMenuItem::new(tr("密钥", "Keys"))
                    .icon(IconName::KeyRound)
                    .active(page == Page::Keys)
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.page = Page::Keys;
                        cx.notify();
                    })),
            )
            .child(
                SidebarMenuItem::new(tr("接入与状态", "Connect & status"))
                    .icon(IconName::PlugZap)
                    .active(page == Page::Guide)
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.page = Page::Guide;
                        cx.notify();
                    })),
            );
        let nav = SidebarGroup::new(tr("工作台", "Workspace")).child(menu);

        let header = SidebarHeader::new().child(
            h_flex()
                .gap_3()
                .items_center()
                .w_full()
                .child(icon_tile(p, IconName::ShieldCheck, p.primary, 36.))
                .child(
                    v_flex()
                        .gap(px(1.))
                        .child(
                            Label::new("Vaultkey")
                                .text_size(px(16.))
                                .font_weight(FontWeight::SEMIBOLD),
                        )
                        .child(
                            Label::new(tr("本地 AI 密钥保险库", "Local AI key vault"))
                                .text_size(px(11.))
                                .text_color(p.muted_fg),
                        ),
                ),
        );

        let (icon, color, status_text) = if self.connected {
            (
                IconName::CircleCheck,
                p.success,
                tr("后台代理运行中", "Background proxy running"),
            )
        } else if self.loading {
            (
                IconName::LoaderCircle,
                p.warning,
                tr("正在启动后台代理…", "Starting background proxy…"),
            )
        } else {
            (
                IconName::CircleAlert,
                p.danger,
                tr("后台代理未连接", "Background proxy not connected"),
            )
        };

        let theme_label = if self.prefs.theme.is_dark() {
            tr("切换到浅色主题", "Switch to light theme")
        } else {
            tr("切换到深色主题", "Switch to dark theme")
        };
        // The default outline button uses `input_background()` at rest and a
        // half-transparent `input` while hovered. The sidebar footer itself
        // already switches to `sidebar_accent` when the pointer enters it, so
        // hovering a button must use the window background to stay distinct
        // from the footer surface (white on light, near-black on dark).
        let sidebar_toggle_style = ButtonCustomVariant::new(cx)
            .color(cx.theme().sidebar_accent)
            .foreground(cx.theme().sidebar_accent_foreground)
            .hover(cx.theme().background)
            .hover_foreground(cx.theme().foreground)
            .active(cx.theme().secondary_active);
        let theme_switch = Button::new("sidebar-theme-toggle")
            .small()
            .custom(sidebar_toggle_style)
            .icon(if self.prefs.theme.is_dark() {
                IconName::Sun
            } else {
                IconName::Moon
            })
            .label(if self.prefs.theme.is_dark() {
                tr("浅色", "Light")
            } else {
                tr("深色", "Dark")
            })
            .tooltip(theme_label)
            .on_click(cx.listener(|this, _, window, cx| this.toggle_theme(window, cx)));
        let language_switch = Button::new("sidebar-language-toggle")
            .small()
            .custom(sidebar_toggle_style)
            .icon(IconName::Languages)
            .label(tr("English", "中文"))
            .tooltip(tr("切换到英文界面", "Switch to Chinese interface"))
            .on_click(cx.listener(|this, _, window, cx| this.toggle_language(window, cx)));

        let footer = SidebarFooter::new().child(
            v_flex()
                .gap_3()
                .w_full()
                .child(
                    v_flex()
                        .gap(px(3.))
                        .w_full()
                        .child(
                            h_flex()
                                .gap_2()
                                .items_center()
                                .w_full()
                                .child(Icon::new(icon).text_color(color).size(px(14.)))
                                .child(
                                    Label::new(status_text)
                                        .text_size(px(12.))
                                        .font_weight(FontWeight::SEMIBOLD),
                                ),
                        )
                        .child(
                            Label::new(tr_string(
                                format!(
                                    "转发 :{}  ·  管理 :{}",
                                    self.config.proxy_port, self.config.admin_port
                                ),
                                format!(
                                    "Proxy :{}  ·  Admin :{}",
                                    self.config.proxy_port, self.config.admin_port
                                ),
                            ))
                            .text_size(px(11.))
                            .text_color(p.muted_fg),
                        ),
                )
                .child(div().h(px(1.)).w_full().bg(p.border))
                .child(h_flex().gap_2().w_full().children([
                    theme_switch.into_any_element(),
                    language_switch.into_any_element(),
                ])),
        );

        Sidebar::new("vaultkey-sidebar")
            .w(px(236.))
            .collapsible(false)
            .header(header)
            .footer(footer)
            .child(nav)
            .into_any_element()
    }

    fn render_content(&self, cx: &mut Context<Self>) -> gpui_kit::AnyElement {
        if self.overview.is_none() {
            return self.render_offline(cx).into_any_element();
        }
        let page = match self.page {
            Page::Setup => self.render_setup(cx),
            Page::Keys => self.render_keys(cx),
            Page::Providers => self.render_providers(cx),
            Page::Guide => self.render_guide(cx),
        };
        v_flex()
            .id("vaultkey-main-scroll")
            .size_full()
            .overflow_y_scrollbar()
            .child(page)
            .into_any_element()
    }

    fn render_offline(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let p = palette(cx);
        let title = if self.loading {
            tr("正在启动后台代理…", "Starting background proxy…")
        } else {
            tr("后台代理未连接", "Background proxy not connected")
        };
        v_flex()
            .size_full()
            .items_center()
            .justify_center()
            .gap_4()
            .p_6()
            .child(
                Icon::new(if self.loading {
                    IconName::LoaderCircle
                } else {
                    IconName::CircleAlert
                })
                .size(px(46.))
                .text_color(if self.loading { p.primary } else { p.danger }),
            )
            .child(
                Label::new(title)
                    .text_size(px(22.))
                    .font_weight(FontWeight::SEMIBOLD),
            )
            .child(
                Label::new(tr(
                    "桌面界面通过本机回环地址连接后台代理（vaultkey serve）。",
                    "The desktop interface connects to the background proxy (vaultkey serve) over the local loopback address.",
                ))
                    .text_size(px(13.))
                    .text_color(p.muted_fg),
            )
            .when_some(self.error.clone(), |element, message| {
                element.child(
                    div()
                        .max_w(px(760.))
                        .p_4()
                        .rounded_lg()
                        .border_1()
                        .border_color(p.border)
                        .child(
                            Label::new(message)
                                .text_size(px(12.))
                                .text_color(p.muted_fg),
                        ),
                )
            })
            .child(
                h_flex()
                    .gap_2()
                    .items_center()
                    .child(
                        Button::new("retry-daemon")
                            .primary()
                            .icon(IconName::RefreshCw)
                            .label(if self.loading {
                                tr("正在启动…", "Starting…")
                            } else {
                                tr("启动后台代理", "Start background proxy")
                            })
                            .loading(self.loading)
                            .disabled(self.loading)
                            .on_click(cx.listener(|this, _, _, cx| this.refresh(cx))),
                    )
                    .when(!self.loading, |element| {
                        element.child(
                            Button::new("offline-configure-ports")
                                .outline()
                                .icon(IconName::SquarePen)
                                .label(tr("配置端口", "Configure ports"))
                                .disabled(self.lan_busy || self.ports_busy)
                                .on_click(cx.listener(|this, _, window, cx| {
                                    this.open_port_dialog(window, cx)
                                })),
                        )
                    }),
            )
    }

    // ----- Guided setup page -----------------------------------------------

    fn render_setup(&self, cx: &mut Context<Self>) -> gpui_kit::AnyElement {
        let p = palette(cx);
        let primary_foreground = cx.theme().primary_foreground;
        let stage = self.setup_stage();
        let completed = stage.completed_steps();
        let has_providers = !self.providers.is_empty();
        let ready_upstreams: Vec<&ProviderView> = self
            .providers
            .iter()
            .filter(|provider| provider_ready(provider))
            .collect();
        let ready_keys: Vec<&KeyView> = self
            .keys
            .iter()
            .filter(|key| key_ready(key, &self.providers))
            .collect();
        let successful_request_seen = self
            .overview
            .as_ref()
            .is_some_and(|overview| overview.successful_requests > 0);

        let subtitle = if stage == SetupStage::Done {
            tr(
                "接入已完成，可以继续管理密钥和上游。",
                "Setup is complete — manage keys and upstreams as usual.",
            )
        } else {
            tr(
                "按顺序完成三步，即可用虚拟密钥调用模型。",
                "Complete three steps in order to call models with a virtual key.",
            )
        };
        let header = page_header(
            p,
            tr("开始使用", "Get started"),
            subtitle,
            h_flex().child(
                Button::new("setup-refresh")
                    .ghost()
                    .icon(IconName::RefreshCw)
                    .label(tr("刷新状态", "Refresh status"))
                    .loading(self.loading)
                    .disabled(self.loading)
                    .on_click(cx.listener(|this, _, _, cx| this.refresh(cx))),
            ),
        );

        let progress_hint = match stage {
            SetupStage::Upstream => tr("下一步：添加上游服务", "Next: add an upstream"),
            SetupStage::Key => tr("下一步：创建虚拟密钥", "Next: create a virtual key"),
            SetupStage::Connect => tr("下一步：连接客户端", "Next: connect a client"),
            SetupStage::Done => tr("三步都已完成", "All three steps are complete"),
        };
        let segments: Vec<gpui_kit::AnyElement> = (0..3)
            .map(|index| {
                div()
                    .h(px(5.))
                    .flex_1()
                    .rounded_full()
                    .bg(if index < completed {
                        p.primary
                    } else {
                        p.border
                    })
                    .into_any_element()
            })
            .collect();
        let progress = v_flex()
            .gap_2()
            .w_full()
            .child(
                h_flex()
                    .justify_between()
                    .items_center()
                    .gap_3()
                    .w_full()
                    .child(
                        Label::new(tr_string(
                            format!("接入进度 {completed} / 3"),
                            format!("Setup progress {completed} / 3"),
                        ))
                        .text_size(px(13.))
                        .font_weight(FontWeight::SEMIBOLD),
                    )
                    .child(
                        Label::new(progress_hint)
                            .text_size(px(12.))
                            .text_color(p.muted_fg),
                    ),
            )
            .child(h_flex().gap_2().w_full().children(segments));

        let step1_visual = setup_step_visual(stage, 0);
        let step1_title = if step1_visual == SetupStepVisual::Current && has_providers {
            tr("完善上游服务", "Finish upstream setup")
        } else {
            tr("添加上游服务", "Add an upstream")
        };
        let step1_summary = if step1_visual == SetupStepVisual::Done {
            ready_upstreams.first().map(|provider| {
                if ready_upstreams.len() == 1 {
                    tr_string(
                        format!("已完成：可用上游「{}」", provider.name),
                        format!("Done: “{}” is ready", provider.name),
                    )
                } else {
                    tr_string(
                        format!(
                            "已完成：{} 个可用上游（如「{}」）",
                            ready_upstreams.len(),
                            provider.name
                        ),
                        format!(
                            "Done: {} usable upstreams (such as “{}”)",
                            ready_upstreams.len(),
                            provider.name
                        ),
                    )
                }
            })
        } else {
            None
        };
        let step1_body = if step1_visual == SetupStepVisual::Current {
            if self.providers.is_empty() {
                Some(
                    v_flex()
                        .gap_2()
                        .w_full()
                        .child(
                            Button::new("setup-add-provider")
                                .primary()
                                .icon(IconName::Plus)
                                .label(tr("添加上游服务", "Add upstream"))
                                .on_click(cx.listener(|this, _, window, cx| {
                                    this.open_provider_dialog(None, window, cx)
                                })),
                        )
                        .into_any_element(),
                )
            } else {
                Some(
                    v_flex()
                        .gap_2()
                        .w_full()
                        .child(
                            Label::new(tr_string(
                                format!(
                                    "已添加 {} 个上游，但还没有可用的：请启用上游并至少配置一个允许模型。",
                                    self.providers.len()
                                ),
                                format!(
                                    "{} upstream(s) added, but none are usable yet: enable one and configure at least one allowed model.",
                                    self.providers.len()
                                ),
                            ))
                            .id("setup-upstream-not-ready")
                            .text_size(px(12.))
                            .text_color(p.warning),
                        )
                        .child(
                            Button::new("setup-fix-provider")
                                .primary()
                                .icon(IconName::SquarePen)
                                .label(tr("去完善上游服务", "Finish upstream setup"))
                                .on_click(cx.listener(|this, _, _, cx| {
                                    this.page = Page::Providers;
                                    cx.notify();
                                })),
                        )
                        .into_any_element(),
                )
            }
        } else {
            None
        };
        let step1 = setup_step_card(
            "setup-step-upstream",
            p,
            primary_foreground,
            "1",
            step1_visual,
            step1_title,
            tr(
                "填写真实 API Key、Base URL 和至少一个允许模型；保存后建议测试连接。",
                "Add the real API key, Base URL and at least one allowed model; test the connection after saving.",
            ),
            step1_summary,
            step1_body,
        );

        let step2_visual = setup_step_visual(stage, 1);
        let step2_summary = if step2_visual == SetupStepVisual::Done {
            ready_keys
                .iter()
                .max_by_key(|key| key.created_at)
                .map(|key| {
                    if ready_keys.len() == 1 {
                        tr_string(
                            format!("已完成：可用密钥「{}」", key.name),
                            format!("Done: key “{}” is ready", key.name),
                        )
                    } else {
                        tr_string(
                            format!(
                                "已完成：{} 个可用密钥（最新「{}」）",
                                ready_keys.len(),
                                key.name
                            ),
                            format!(
                                "Done: {} usable keys (newest: “{}”)",
                                ready_keys.len(),
                                key.name
                            ),
                        )
                    }
                })
        } else {
            None
        };
        let step2_body = match step2_visual {
            SetupStepVisual::Current => Some(
                v_flex()
                    .gap_2()
                    .w_full()
                    .when(!self.keys.is_empty(), |element| {
                        element.child(
                            Label::new(tr(
                                "当前没有可用密钥（可能已过期、预算用尽或被吊销）；请创建一个新密钥。",
                                "There is no usable key right now (it may be expired, exhausted or revoked); create a new one.",
                            ))
                            .id("setup-key-none-usable")
                            .text_size(px(12.))
                            .text_color(p.warning),
                        )
                    })
                    .child(
                        Button::new("setup-new-key")
                            .primary()
                            .icon(IconName::Plus)
                            .label(tr("新建虚拟密钥", "New virtual key"))
                            .on_click(cx.listener(|this, _, window, cx| {
                                this.open_create_key_dialog(window, cx)
                            })),
                    )
                    .into_any_element(),
            ),
            SetupStepVisual::Pending => Some(
                v_flex()
                    .gap_2()
                    .w_full()
                    .child(
                        Button::new("setup-new-key-locked")
                            .outline()
                            .icon(IconName::Plus)
                            .label(tr("新建虚拟密钥", "New virtual key"))
                            .disabled(true),
                    )
                    .child(
                        Label::new(tr(
                            "完成第 1 步后可创建密钥。",
                            "Finish step 1 to create a virtual key.",
                        ))
                        .id("setup-key-locked-note")
                        .text_size(px(12.))
                        .text_color(p.muted_fg),
                    )
                    .into_any_element(),
            ),
            SetupStepVisual::Done => None,
        };
        let step2 = setup_step_card(
            "setup-step-key",
            p,
            primary_foreground,
            "2",
            step2_visual,
            tr("创建虚拟密钥", "Create a virtual key"),
            tr(
                "为客户端生成一个 vk_… 密钥，选择上游和允许使用的模型；创建后会自动复制完整密钥。",
                "Create a vk_… key for your client, choosing an upstream and allowed models; the full key is copied automatically.",
            ),
            step2_summary,
            step2_body,
        );

        let step3_visual = setup_step_visual(stage, 2);
        let step3_summary = if step3_visual == SetupStepVisual::Done {
            if successful_request_seen {
                let count = self
                    .overview
                    .as_ref()
                    .map_or(0, |overview| overview.successful_requests);
                Some(tr_string(
                    format!("已收到成功代理请求（累计 {count} 次），接入完成"),
                    format!("Successful proxy requests received ({count} total) — setup complete"),
                ))
            } else {
                Some(tr("已确认接入完成", "Setup confirmed").to_string())
            }
        } else {
            None
        };
        let step3_body = match step3_visual {
            SetupStepVisual::Current => self.ready_key().map(|key| {
                let base_url = self.advertised_client_base();
                let copy_base_url = base_url.clone();
                let key_id = key.id.clone();
                let key_name_for_copy = key.name.clone();
                let key_name_for_label = key.name.clone();
                v_flex()
                    .gap_3()
                    .w_full()
                    .child(
                        v_flex()
                            .gap_1()
                            .w_full()
                            .child(
                                Label::new(tr("客户端 Base URL", "Client Base URL"))
                                    .id("setup-base-url-label")
                                    .text_size(px(11.))
                                    .text_color(p.muted_fg),
                            )
                            .child(
                                h_flex()
                                    .gap_2()
                                    .items_center()
                                    .w_full()
                                    .child(
                                        div()
                                            .flex_1()
                                            .min_w(px(0.))
                                            .px(px(12.))
                                            .py(px(9.))
                                            .rounded_md()
                                            .bg(p.muted)
                                            .child(
                                                Label::new(base_url)
                                                    .id("setup-base-url-value")
                                                    .text_size(px(13.))
                                                    .font_family("Consolas"),
                                            ),
                                    )
                                    .child(
                                        Button::new("setup-copy-base-url")
                                            .primary()
                                            .small()
                                            .icon(IconName::Copy)
                                            .label(tr("复制 Base URL", "Copy Base URL"))
                                            .on_click(cx.listener(move |_this, _, window, cx| {
                                                cx.write_to_clipboard(ClipboardItem::new_string(
                                                    copy_base_url.clone(),
                                                ));
                                                toast(
                                                    window,
                                                    NotificationType::Success,
                                                    tr(
                                                        "Base URL 已复制到剪贴板",
                                                        "Base URL copied to clipboard",
                                                    ),
                                                    cx,
                                                );
                                            })),
                                    ),
                            ),
                    )
                    .child(
                        h_flex()
                            .gap_2()
                            .items_center()
                            .flex_wrap()
                            .w_full()
                            .child(
                                Button::new("setup-copy-key")
                                    .outline()
                                    .small()
                                    .icon(IconName::KeyRound)
                                    .label(tr("复制虚拟密钥", "Copy virtual key"))
                                    .on_click(cx.listener(move |this, _, _, cx| {
                                        this.copy_key_async(
                                            key_id.clone(),
                                            key_name_for_copy.clone(),
                                            cx,
                                        );
                                    })),
                            )
                            .child(
                                Label::new(tr_string(
                                    format!("将复制可用密钥「{key_name_for_label}」"),
                                    format!("Copies the usable key “{key_name_for_label}”"),
                                ))
                                .id("setup-copy-key-note")
                                .text_size(px(11.))
                                .text_color(p.muted_fg),
                            ),
                    )
                    .child(
                        Label::new(tr(
                            "在客户端中填入 Base URL 和虚拟密钥，发送任意一条消息。收到第一条成功的代理请求后会自动标记完成；如果上游报错会停留在这一步，方便先排查。也可以手动标记。",
                            "Fill the Base URL and virtual key into your client and send any message. The first successful proxied response completes this step automatically; upstream errors keep you here so you can troubleshoot first. You can also mark it manually.",
                        ))
                        .id("setup-connect-note")
                        .text_size(px(12.))
                        .text_color(p.muted_fg),
                    )
                    .child(
                        h_flex()
                            .gap_2()
                            .items_center()
                            .flex_wrap()
                            .w_full()
                            .child(
                                Button::new("setup-view-guide")
                                    .outline()
                                    .small()
                                    .icon(IconName::PlugZap)
                                    .label(tr("查看调用示例", "View request example"))
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        this.page = Page::Guide;
                                        cx.notify();
                                    })),
                            )
                            .child(
                                Button::new("setup-mark-done")
                                    .ghost()
                                    .small()
                                    .label(tr("我已完成接入", "I've connected a client"))
                                    .on_click(cx.listener(|this, _, window, cx| {
                                        this.complete_setup(window, cx);
                                    })),
                            ),
                    )
                    .into_any_element()
            }),
            SetupStepVisual::Pending => Some(
                v_flex()
                    .gap_2()
                    .w_full()
                    .child(
                        h_flex()
                            .gap_2()
                            .items_center()
                            .flex_wrap()
                            .child(
                                Button::new("setup-copy-base-url-locked")
                                    .outline()
                                    .small()
                                    .icon(IconName::Copy)
                                    .label(tr("复制 Base URL", "Copy Base URL"))
                                    .disabled(true),
                            )
                            .child(
                                Button::new("setup-copy-key-locked")
                                    .outline()
                                    .small()
                                    .icon(IconName::KeyRound)
                                    .label(tr("复制虚拟密钥", "Copy virtual key"))
                                    .disabled(true),
                            ),
                    )
                    .child(
                        Label::new(tr(
                            "先完成第 2 步，创建可用密钥后即可复制接入信息。",
                            "Finish step 2 to create a usable key before copying connection details.",
                        ))
                        .id("setup-connect-locked-note")
                        .text_size(px(12.))
                        .text_color(p.muted_fg),
                    )
                    .into_any_element(),
            ),
            SetupStepVisual::Done => None,
        };
        let step3 = setup_step_card(
            "setup-step-connect",
            p,
            primary_foreground,
            "3",
            step3_visual,
            tr("连接客户端", "Connect a client"),
            tr(
                "复制 Base URL 和虚拟密钥，填入客户端后发送任意一条消息。",
                "Copy the Base URL and virtual key into your client, then send any message.",
            ),
            step3_summary,
            step3_body,
        );

        let completion = (stage == SetupStage::Done).then(|| {
            h_flex()
                .id("setup-complete")
                .justify_between()
                .items_center()
                .gap_3()
                .w_full()
                .p_4()
                .rounded_lg()
                .border_1()
                .border_color(p.success.opacity(0.35))
                .bg(p.success.opacity(0.06))
                .child(
                    h_flex()
                        .gap_3()
                        .items_center()
                        .flex_1()
                        .min_w(px(0.))
                        .child(icon_tile(p, IconName::CircleCheck, p.success, 36.))
                        .child(
                            v_flex()
                                .gap(px(2.))
                                .child(
                                    Label::new(tr("接入完成", "Setup complete"))
                                        .id("setup-complete-title")
                                        .text_size(px(14.))
                                        .font_weight(FontWeight::SEMIBOLD),
                                )
                                .child(
                                    Label::new(tr(
                                        "现在可以用虚拟密钥调用模型了。",
                                        "You can now call models with Vaultkey virtual keys.",
                                    ))
                                    .id("setup-complete-note")
                                    .text_size(px(12.))
                                    .text_color(p.muted_fg),
                                ),
                        ),
                )
                .child(
                    h_flex()
                        .gap_2()
                        .child(
                            Button::new("setup-open-guide")
                                .outline()
                                .small()
                                .label(tr("查看接入信息", "View connection info"))
                                .on_click(cx.listener(|this, _, _, cx| {
                                    this.page = Page::Guide;
                                    cx.notify();
                                })),
                        )
                        .child(
                            Button::new("setup-enter-keys")
                                .primary()
                                .small()
                                .icon(IconName::ArrowRight)
                                .label(tr("进入密钥页", "Go to Keys"))
                                .on_click(cx.listener(|this, _, _, cx| {
                                    this.page = Page::Keys;
                                    cx.notify();
                                })),
                        ),
                )
                .into_any_element()
        });

        v_flex()
            .w_full()
            .px(px(28.))
            .py(px(24.))
            .gap_4()
            .child(header)
            .child(
                v_flex()
                    .w_full()
                    .max_w(px(960.))
                    .gap_4()
                    .child(progress)
                    .children([step1, step2, step3])
                    .when_some(completion, |element, card| element.child(card))
                    .child(
                        Label::new(tr(
                            "完成后引导会自动收起，下次启动直接进入密钥页；需要时可从「接入与状态」右上角重新打开。",
                            "After completion this guide collapses and the next launch opens Keys directly; reopen it from the top-right of Connect & status when needed.",
                        ))
                        .text_size(px(11.))
                        .text_color(p.muted_fg),
                    ),
            )
            .into_any_element()
    }

    // ----- Keys page -------------------------------------------------------

    fn render_keys(&self, cx: &mut Context<Self>) -> gpui_kit::AnyElement {
        let p = palette(cx);
        let overview = self.overview.clone();
        let upstream_ready = self.has_ready_upstream();
        let has_providers = !self.providers.is_empty();
        let primary_action = if upstream_ready {
            Button::new("keys-new")
                .primary()
                .icon(IconName::Plus)
                .label(tr("新建密钥", "New key"))
                .on_click(
                    cx.listener(|this, _, window, cx| this.open_create_key_dialog(window, cx)),
                )
        } else if has_providers {
            Button::new("keys-fix-upstream")
                .primary()
                .icon(IconName::Server)
                .label(tr("完善上游服务", "Finish upstream setup"))
                .on_click(cx.listener(|this, _, _, cx| {
                    this.page = Page::Providers;
                    cx.notify();
                }))
        } else {
            Button::new("keys-add-upstream")
                .primary()
                .icon(IconName::Plus)
                .label(tr("添加上游服务", "Add upstream"))
                .on_click(
                    cx.listener(|this, _, window, cx| this.open_provider_dialog(None, window, cx)),
                )
        };
        let header = page_header(
            p,
            tr("虚拟密钥", "Virtual keys"),
            tr(
                "为不同用途签发独立密钥，管理有效期、额度和用量。",
                "Issue a key for each use and manage its expiry, limits and usage.",
            ),
            h_flex()
                .gap_2()
                .child(
                    Button::new("keys-refresh")
                        .ghost()
                        .icon(IconName::RefreshCw)
                        .label(tr("刷新", "Refresh"))
                        .loading(self.loading)
                        .disabled(self.loading)
                        .on_click(cx.listener(|this, _, _, cx| this.refresh(cx))),
                )
                .child(primary_action),
        );

        let recent_card: Option<gpui_kit::AnyElement> = self.recent_secret.as_ref().map(|recent| {
            let secret_copy = recent.secret.clone();
            let name = recent.name.clone();
            let recent_title = if recent.rotated {
                tr_string(
                    format!("刚刚轮换 · {name}"),
                    format!("Just rotated · {name}"),
                )
            } else {
                tr_string(
                    format!("刚刚创建 · {name}"),
                    format!("Just created · {name}"),
                )
            };
            let recent_note = if recent.rotated {
                tr(
                    "完整新密钥在本次运行期间保留在这里",
                    "The full new key stays here for this session",
                )
            } else {
                tr(
                    "完整密钥在本次运行期间保留在这里",
                    "The full key stays here for this session",
                )
            };
            v_flex()
                .gap_3()
                .w_full()
                .p_4()
                .rounded_lg()
                .border_1()
                .border_color(p.primary.opacity(0.35))
                .bg(p.primary.opacity(0.06))
                .child(
                    h_flex()
                        .justify_between()
                        .items_center()
                        .gap_3()
                        .child(
                            h_flex()
                                .gap_2()
                                .items_center()
                                .flex_wrap()
                                .flex_1()
                                .min_w(px(0.))
                                .child(
                                    Icon::new(IconName::KeyRound)
                                        .text_color(p.primary)
                                        .size(px(16.)),
                                )
                                .child(
                                    Label::new(recent_title)
                                        .id("recent-secret-title")
                                        .text_size(px(13.))
                                        .font_weight(FontWeight::SEMIBOLD),
                                )
                                .child(
                                    Label::new(recent_note)
                                        .id("recent-secret-note")
                                        .text_size(px(11.))
                                        .text_color(p.muted_fg),
                                ),
                        )
                        .child(
                            h_flex()
                                .gap_2()
                                .child(
                                    Button::new("recent-secret-copy")
                                        .small()
                                        .primary()
                                        .icon(IconName::Copy)
                                        .label(tr("复制完整密钥", "Copy full key"))
                                        .on_click(cx.listener(move |_this, _, window, cx| {
                                            cx.write_to_clipboard(ClipboardItem::new_string(
                                                secret_copy.clone(),
                                            ));
                                            toast(
                                                window,
                                                NotificationType::Success,
                                                tr(
                                                    "已复制完整虚拟密钥",
                                                    "Copied the full virtual key",
                                                ),
                                                cx,
                                            );
                                        })),
                                )
                                .child(
                                    Button::new("recent-secret-hide")
                                        .small()
                                        .ghost()
                                        .icon(IconName::X)
                                        .label(tr("隐藏", "Hide"))
                                        .on_click(cx.listener(|this, _, _, cx| {
                                            this.recent_secret = None;
                                            cx.notify();
                                        })),
                                ),
                        ),
                )
                .child(
                    div()
                        .w_full()
                        .px(px(12.))
                        .py(px(9.))
                        .rounded_md()
                        .border_1()
                        .border_color(p.border)
                        .bg(p.background)
                        .child(
                            Label::new(recent.secret.clone())
                                .id("recent-secret-value")
                                .selectable(true)
                                .text_size(px(12.))
                                .font_family("Consolas")
                                .text_color(p.foreground),
                        ),
                )
                .into_any_element()
        });

        let (key_count, active_count, requests, tokens, provider_count) = overview
            .as_ref()
            .map(|o| {
                (
                    o.key_count,
                    o.active_key_count,
                    o.total_requests,
                    o.total_tokens,
                    o.provider_count,
                )
            })
            .unwrap_or((0, 0, 0, 0, 0));

        let overview_card = v_flex()
            .gap_5()
            .p_4()
            .rounded_lg()
            .border_1()
            .border_color(p.border)
            .w(px(340.))
            .flex_none()
            .child(
                h_flex().justify_between().items_center().child(
                    Label::new(tr("概览", "Overview"))
                        .text_size(px(13.))
                        .font_weight(FontWeight::SEMIBOLD),
                ),
            )
            .child(
                h_flex()
                    .gap_4()
                    .items_start()
                    .child(metric_tile(
                        p,
                        tr("活跃密钥", "Active keys"),
                        format!("{active_count} / {key_count}"),
                    ))
                    .child(metric_tile(
                        p,
                        tr("累计请求", "Total requests"),
                        thousands(requests),
                    )),
            )
            .child(
                h_flex()
                    .gap_4()
                    .items_start()
                    .child(metric_tile(
                        p,
                        tr("累计 Token", "Total tokens"),
                        thousands(tokens),
                    ))
                    .child(metric_tile(
                        p,
                        tr("上游服务", "Upstreams"),
                        provider_count.to_string(),
                    )),
            );

        let total_14d: i64 = self.daily.iter().map(|d| d.total_tokens).sum();
        let has_usage = self.daily.iter().any(|d| d.total_tokens > 0);
        let chart_data: Vec<ChartDatum> = self
            .daily
            .iter()
            .map(|d| ChartDatum {
                label: d.day.chars().skip(5).collect(),
                tokens: d.total_tokens as f64,
            })
            .collect();
        let chart_body: gpui_kit::AnyElement = if has_usage {
            div()
                .h(px(116.))
                .w_full()
                .child(
                    BarChart::new(chart_data)
                        .id("usage-daily-bars")
                        .band(|d| d.label.clone())
                        .value(|d| d.tokens)
                        .tick_margin(2)
                        .value_axis(true)
                        .value_tick_count(4)
                        .value_tick_format(|value| {
                            if value >= 1000.0 {
                                format!("{:.1}k", value / 1000.0)
                            } else {
                                format!("{value:.0}")
                            }
                        })
                        .max_band_width(px(44.)),
                )
                .into_any_element()
        } else {
            v_flex()
                .h(px(116.))
                .w_full()
                .items_center()
                .justify_center()
                .child(
                    Label::new(tr(
                        "暂无用量：通过代理发起请求后，这里会显示每日趋势。",
                        "No usage yet: daily trends appear after requests go through the proxy.",
                    ))
                    .text_size(px(12.))
                    .text_color(p.muted_fg),
                )
                .into_any_element()
        };
        let chart_card = v_flex()
            .flex_1()
            .min_w(px(420.))
            .gap_3()
            .p_4()
            .rounded_lg()
            .border_1()
            .border_color(p.border)
            .child(
                h_flex()
                    .justify_between()
                    .items_center()
                    .child(
                        Label::new(tr("近 14 天用量", "Usage · last 14 days"))
                            .text_size(px(13.))
                            .font_weight(FontWeight::SEMIBOLD),
                    )
                    .child(
                        Label::new(tr_string(
                            format!("合计 {} tokens", thousands(total_14d)),
                            format!("{} tokens total", thousands(total_14d)),
                        ))
                        .text_size(px(11.))
                        .text_color(p.muted_fg),
                    ),
            )
            .child(chart_body);
        let insights = h_flex()
            .w_full()
            .gap_4()
            .items_start()
            .flex_wrap()
            .child(overview_card)
            .child(chart_card);

        let total_key_count = self.keys.len();
        let mut visible_keys: Vec<&KeyView> = self
            .keys
            .iter()
            .filter(|key| self.key_filter.matches(&key.status))
            .collect();
        if let Some((column, direction)) = self.key_sort {
            visible_keys.sort_by(|a, b| compare_keys(a, b, column, direction));
        }
        let visible_key_count = visible_keys.len();
        let key_count_label = if visible_key_count == total_key_count {
            tr_string(
                format!("{total_key_count} 个密钥"),
                format!(
                    "{total_key_count} {}",
                    if total_key_count == 1 { "key" } else { "keys" }
                ),
            )
        } else {
            tr_string(
                format!("显示 {visible_key_count} / {total_key_count}"),
                format!("Showing {visible_key_count} of {total_key_count}"),
            )
        };
        let empty_icon = if upstream_ready {
            IconName::KeyRound
        } else {
            IconName::Server
        };
        let empty_title = if upstream_ready {
            tr("还没有虚拟密钥", "No virtual keys yet")
        } else if has_providers {
            tr("还没有可用的上游服务", "No usable upstream yet")
        } else {
            tr("先添加上游服务", "Add an upstream first")
        };
        let empty_description = if upstream_ready {
            tr(
                "创建一个虚拟 key，用它替代上游 API key 发起请求；随时可以再复制。",
                "Create a virtual key to use in place of an upstream API key; you can copy it again at any time.",
            )
        } else if has_providers {
            tr(
                "已添加的上游还没有启用或没有允许模型。启用上游并至少配置一个允许模型后，就可以创建虚拟密钥。",
                "The added upstream is disabled or has no allowed models. Enable it and add at least one allowed model before creating a virtual key.",
            )
        } else {
            tr(
                "虚拟密钥需要绑定一个上游。先填写真实 API key 并配置允许模型，再回来创建密钥。",
                "A virtual key must belong to an upstream. Add its real API key and allowed models first, then come back to create a key.",
            )
        };
        let empty_action = if upstream_ready {
            Button::new("empty-new-key")
                .primary()
                .icon(IconName::Plus)
                .label(tr("新建密钥", "New key"))
                .on_click(
                    cx.listener(|this, _, window, cx| this.open_create_key_dialog(window, cx)),
                )
        } else if has_providers {
            Button::new("empty-fix-upstream")
                .primary()
                .icon(IconName::Server)
                .label(tr("去完善上游服务", "Finish upstream setup"))
                .on_click(cx.listener(|this, _, _, cx| {
                    this.page = Page::Providers;
                    cx.notify();
                }))
        } else {
            Button::new("empty-add-upstream")
                .primary()
                .icon(IconName::Plus)
                .label(tr("添加上游服务", "Add upstream"))
                .on_click(
                    cx.listener(|this, _, window, cx| this.open_provider_dialog(None, window, cx)),
                )
        };
        let keys_body: gpui_kit::AnyElement = if self.keys.is_empty() {
            div()
                .rounded_lg()
                .border_1()
                .border_color(p.border)
                .bg(p.background)
                .py(px(36.))
                .w_full()
                .child(
                    Empty::new()
                        .header(
                            EmptyHeader::new()
                                .media(
                                    EmptyMedia::new()
                                        .with_variant(EmptyMediaVariant::Icon)
                                        .child(Icon::new(empty_icon)),
                                )
                                .title(EmptyTitle::new().child(empty_title))
                                .description(EmptyDescription::new().child(empty_description)),
                        )
                        .content(
                            EmptyContent::new()
                                .flex_row()
                                .justify_center()
                                .gap_2()
                                .child(empty_action),
                        ),
                )
                .into_any_element()
        } else {
            let status_filter_root = cx.entity();
            let filter_snapshot = self.key_filter;
            let status_filter_popover = Popover::new("key-status-filter-popover")
                .trigger(
                    Button::new("key-status-filter-trigger")
                        .xsmall()
                        .ghost()
                        .icon(IconName::Funnel)
                        .accessibility_label(tr("按状态筛选", "Filter by status"))
                        .tooltip(tr("按状态筛选", "Filter by status")),
                )
                .content(move |_state, _window, _cx| {
                    let active_root = status_filter_root.clone();
                    let exhausted_root = status_filter_root.clone();
                    let expired_root = status_filter_root.clone();
                    let revoked_root = status_filter_root.clone();
                    let show_all_root = status_filter_root.clone();
                    v_flex()
                        .id("key-status-filter-panel")
                        .gap_2()
                        .w(px(220.))
                        .child(
                            Label::new(tr("按状态筛选", "Filter by status"))
                                .text_size(px(12.))
                                .font_weight(FontWeight::SEMIBOLD),
                        )
                        .child(
                            Checkbox::new("status-filter-active")
                                .small()
                                .checked(filter_snapshot.active)
                                .label(tr("运行中", "Active"))
                                .on_change(move |checked, _, cx| {
                                    let checked = *checked;
                                    active_root.update(cx, |root, cx| {
                                        root.key_filter.active = checked;
                                        cx.notify();
                                    });
                                }),
                        )
                        .child(
                            Checkbox::new("status-filter-exhausted")
                                .small()
                                .checked(filter_snapshot.exhausted)
                                .label(tr("预算用尽", "Budget exhausted"))
                                .on_change(move |checked, _, cx| {
                                    let checked = *checked;
                                    exhausted_root.update(cx, |root, cx| {
                                        root.key_filter.exhausted = checked;
                                        cx.notify();
                                    });
                                }),
                        )
                        .child(
                            Checkbox::new("status-filter-expired")
                                .small()
                                .checked(filter_snapshot.expired)
                                .label(tr("已过期", "Expired"))
                                .on_change(move |checked, _, cx| {
                                    let checked = *checked;
                                    expired_root.update(cx, |root, cx| {
                                        root.key_filter.expired = checked;
                                        cx.notify();
                                    });
                                }),
                        )
                        .child(
                            Checkbox::new("status-filter-revoked")
                                .small()
                                .checked(filter_snapshot.revoked)
                                .label(tr("已吊销", "Revoked"))
                                .on_change(move |checked, _, cx| {
                                    let checked = *checked;
                                    revoked_root.update(cx, |root, cx| {
                                        root.key_filter.revoked = checked;
                                        cx.notify();
                                    });
                                }),
                        )
                        .child(
                            Button::new("status-filter-show-all")
                                .small()
                                .ghost()
                                .label(tr("显示全部", "Show all"))
                                .on_click(move |_, _, cx| {
                                    show_all_root.update(cx, |root, cx| {
                                        root.key_filter = KeyStatusFilter::all();
                                        cx.notify();
                                    });
                                }),
                        )
                        .into_any_element()
                });
            let header_row = h_flex()
                .gap_3()
                .items_center()
                .px(px(16.))
                .py(px(6.))
                .bg(p.muted)
                .text_size(px(11.))
                .text_color(p.muted_fg)
                .child(
                    h_flex()
                        .w(px(COL_NAME))
                        .items_center()
                        .child(self.key_sort_button(
                            KeySortColumn::Name,
                            tr("名称 / 前缀", "Name / prefix"),
                            cx,
                        )),
                )
                .child(
                    h_flex()
                        .w(px(COL_PROVIDER))
                        .items_center()
                        .child(self.key_sort_button(
                            KeySortColumn::Upstream,
                            tr("上游", "Upstream"),
                            cx,
                        )),
                )
                .child(
                    h_flex()
                        .w(px(COL_STATUS))
                        .gap_1()
                        .items_center()
                        .child(self.key_sort_button(
                            KeySortColumn::Status,
                            tr("状态", "Status"),
                            cx,
                        ))
                        .child(status_filter_popover),
                )
                .child(
                    h_flex()
                        .w(px(COL_EXPIRY))
                        .items_center()
                        .child(self.key_sort_button(
                            KeySortColumn::Expiry,
                            tr("有效期 / 上限", "Expiry / limits"),
                            cx,
                        )),
                )
                .child(
                    h_flex()
                        .flex_1()
                        .min_w(px(0.))
                        .items_center()
                        .child(self.key_sort_button(KeySortColumn::Usage, tr("用量", "Usage"), cx)),
                )
                .child(div().w(px(COL_ACTIONS)).child(tr("操作", "Actions")));

            let rows = visible_keys.iter().copied().map(|key| {
                let id_copy = key.id.clone();
                let name_copy = key.name.clone();
                let id_view = key.id.clone();
                let name_view = key.name.clone();
                let key_edit = key.clone();
                let id_revoke = key.id.clone();
                let name_revoke = key.name.clone();
                let key_models = self
                    .providers
                    .iter()
                    .find(|provider| provider.id == key.provider_id)
                    .map(|provider| {
                        effective_allowed_models(&provider.allowed_models, &key.allowed_models)
                    })
                    .unwrap_or_default();
                let key_models_label = if key_models.is_empty() {
                    tr("无可用模型", "No models").to_string()
                } else if key_models.len() == 1 {
                    key_models[0].clone()
                } else {
                    tr_string(
                        format!("{} 个模型", key_models.len()),
                        format!("{} models", key_models.len()),
                    )
                };
                let key_models_color = if key_models.is_empty() {
                    p.warning
                } else {
                    p.muted_fg
                };

                let expiry = match key.expires_at {
                    Some(ts) => tr_string(
                        format!("到期 {}", format_local(ts, "%m-%d %H:%M")),
                        format!("Expires {}", format_local(ts, "%m-%d %H:%M")),
                    ),
                    None => tr("永久有效", "Never expires").to_string(),
                };
                let mut limit_bits: Vec<String> = Vec::new();
                if let Some(max) = key.limits.max_tokens_total {
                    limit_bits.push(format!("≤ {} tokens", thousands(max)));
                }
                if let Some(rpm) = key.limits.max_requests_per_min {
                    limit_bits.push(tr_string(
                        format!("≤ {rpm} 次/分"),
                        format!("≤ {rpm} req/min"),
                    ));
                }
                let limit_text = if limit_bits.is_empty() {
                    tr("无预算上限", "No limits").to_string()
                } else {
                    limit_bits.join(" · ")
                };

                let usage_sub = tr_string(
                    format!(
                        "入 {} · 出 {} · {} 次请求",
                        thousands(key.usage.input_tokens),
                        thousands(key.usage.output_tokens),
                        thousands(key.usage.requests)
                    ),
                    format!(
                        "In {} · Out {} · {} req",
                        thousands(key.usage.input_tokens),
                        thousands(key.usage.output_tokens),
                        thousands(key.usage.requests)
                    ),
                );
                let missing_text = if key.usage.missing_usage_requests > 0 {
                    tr_string(
                        format!(
                            "{} 次请求没有 usage 数据（未计入 token）",
                            key.usage.missing_usage_requests
                        ),
                        format!(
                            "{} requests had no usage data (not counted as tokens)",
                            key.usage.missing_usage_requests
                        ),
                    )
                } else {
                    String::new()
                };

                let copy_button = Button::new(format!("key-copy-{}", key.id))
                    .xsmall()
                    .outline()
                    .icon(IconName::Copy)
                    .label(tr("复制", "Copy"))
                    .tooltip(tr("复制完整虚拟密钥", "Copy the full virtual key"))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.copy_key_async(id_copy.clone(), name_copy.clone(), cx);
                    }));
                let view_button = Button::new(format!("key-view-{}", key.id))
                    .xsmall()
                    .ghost()
                    .icon(IconName::Eye)
                    .label(tr("查看", "View"))
                    .tooltip(tr("查看完整虚拟密钥", "View the full virtual key"))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.view_key_async(id_view.clone(), name_view.clone(), cx);
                    }));
                let edit_button = Button::new(format!("key-edit-{}", key.id))
                    .xsmall()
                    .ghost()
                    .icon(IconName::SquarePen)
                    .label(tr("编辑", "Edit"))
                    .tooltip(tr(
                        "编辑名称、有效期与上限，或轮换密钥",
                        "Edit the name, expiry and limits, or rotate the key",
                    ))
                    .disabled(key.status == "revoked")
                    .on_click(cx.listener(move |this, _, window, cx| {
                        this.open_edit_key_dialog(key_edit.clone(), window, cx);
                    }));
                let revoke_button = Button::new(format!("key-revoke-{}", key.id))
                    .xsmall()
                    .danger()
                    .outline()
                    .label(tr("吊销", "Revoke"))
                    .disabled(key.status == "revoked")
                    .on_click(cx.listener(move |this, _, window, cx| {
                        this.confirm_revoke(id_revoke.clone(), name_revoke.clone(), window, cx);
                    }));

                let name_line = h_flex()
                    .gap_1()
                    .items_center()
                    .flex_wrap()
                    .child(
                        Label::new(key.name.clone())
                            .text_size(px(13.))
                            .font_weight(FontWeight::SEMIBOLD),
                    )
                    .when(key.temporary, |element| {
                        element.child(tag(p, tr("临时", "Temp"), p.warning))
                    });

                h_flex()
                    .id(format!("key-row-{}", key.id))
                    .gap_3()
                    .items_center()
                    .px(px(16.))
                    .py(px(12.))
                    .border_t_1()
                    .border_color(p.border)
                    .child(
                        v_flex()
                            .w(px(COL_NAME))
                            .flex_none()
                            .gap(px(2.))
                            .child(name_line)
                            .child(
                                Label::new(key.key_prefix.clone())
                                    .text_size(px(11.))
                                    .text_color(p.muted_fg)
                                    .font_family("Consolas"),
                            ),
                    )
                    .child(
                        div().w(px(COL_PROVIDER)).flex_none().child(
                            v_flex()
                                .gap(px(2.))
                                .child(
                                    Label::new(key.provider_name.clone())
                                        .text_size(px(12.))
                                        .text_color(p.foreground),
                                )
                                .child(
                                    Label::new(key_models_label)
                                        .text_size(px(10.))
                                        .text_color(key_models_color),
                                ),
                        ),
                    )
                    .child(
                        div()
                            .w(px(COL_STATUS))
                            .flex_none()
                            .child(status_pill(p, &key.status)),
                    )
                    .child(
                        v_flex()
                            .w(px(COL_EXPIRY))
                            .flex_none()
                            .gap(px(1.))
                            .child(
                                Label::new(expiry)
                                    .text_size(px(11.))
                                    .text_color(p.foreground),
                            )
                            .child(
                                Label::new(limit_text)
                                    .text_size(px(10.))
                                    .text_color(p.muted_fg),
                            ),
                    )
                    .child(
                        v_flex()
                            .flex_1()
                            .min_w(px(0.))
                            .gap(px(1.))
                            .child(
                                Label::new(format!("{} tokens", thousands(key.usage.total_tokens)))
                                    .text_size(px(13.))
                                    .font_weight(FontWeight::MEDIUM),
                            )
                            .child(
                                Label::new(usage_sub)
                                    .text_size(px(10.))
                                    .text_color(p.muted_fg),
                            )
                            .when(!missing_text.is_empty(), |element| {
                                element.child(
                                    Label::new(missing_text)
                                        .text_size(px(10.))
                                        .text_color(p.warning),
                                )
                            }),
                    )
                    .child(
                        h_flex()
                            .w(px(COL_ACTIONS))
                            .flex_none()
                            .gap_2()
                            .items_center()
                            .child(copy_button)
                            .child(view_button)
                            .child(edit_button)
                            .child(revoke_button),
                    )
                    .into_any_element()
            });

            v_flex()
                .rounded_lg()
                .border_1()
                .border_color(p.border)
                .w_full()
                .overflow_hidden()
                .child(
                    h_flex()
                        .justify_between()
                        .items_center()
                        .gap_3()
                        .px(px(16.))
                        .py(px(12.))
                        .child(
                            h_flex()
                                .gap_2()
                                .items_center()
                                .child(
                                    Label::new(tr("密钥列表", "Key list"))
                                        .text_size(px(13.))
                                        .font_weight(FontWeight::SEMIBOLD),
                                )
                                .child(
                                    Label::new(key_count_label)
                                        .text_size(px(11.))
                                        .text_color(p.muted_fg),
                                ),
                        ),
                )
                .child(if visible_keys.is_empty() {
                    v_flex()
                        .w_full()
                        .items_center()
                        .justify_center()
                        .gap_2()
                        .px(px(16.))
                        .py(px(32.))
                        .child(
                            Icon::new(IconName::ListFilter)
                                .size(px(24.))
                                .text_color(p.muted_fg),
                        )
                        .child(
                            Label::new(tr(
                                "没有符合当前筛选的密钥",
                                "No keys match the current filter",
                            ))
                            .text_size(px(13.))
                            .font_weight(FontWeight::SEMIBOLD),
                        )
                        .child(
                            Label::new(tr_string(
                                format!(
                                    "当前筛选隐藏了 {total_key_count} 个密钥。勾选其他状态，或显示全部。"
                                ),
                                format!(
                                    "{total_key_count} hidden by the current filter. Tick another status or show all."
                                ),
                            ))
                            .text_size(px(11.))
                            .text_color(p.muted_fg),
                        )
                        .child(
                            Button::new("key-filter-show-all")
                                .small()
                                .outline()
                                .icon(IconName::Eye)
                                .label(tr("显示全部", "Show all"))
                                .on_click(cx.listener(|this, _, _, cx| {
                                    this.key_filter = KeyStatusFilter::all();
                                    cx.notify();
                                })),
                        )
                        .into_any_element()
                } else {
                    v_flex()
                        .w_full()
                        .child(header_row)
                        .children(rows)
                        .into_any_element()
                })
                .into_any_element()
        };

        v_flex()
            .w_full()
            .px(px(28.))
            .py(px(24.))
            .gap_4()
            .child(header)
            .when_some(
                self.error.clone().filter(|_| !self.connected),
                |element, message: String| element.child(inline_error(p, message)),
            )
            .when_some(recent_card, |element, card| element.child(card))
            .when(self.setup_stage() == SetupStage::Connect, |element| {
                element.child(
                    h_flex()
                        .id("keys-setup-next")
                        .justify_between()
                        .items_center()
                        .gap_3()
                        .w_full()
                        .p_4()
                        .rounded_lg()
                        .border_1()
                        .border_color(p.primary.opacity(0.35))
                        .bg(p.primary.opacity(0.06))
                        .child(
                            h_flex()
                                .gap_2()
                                .items_center()
                                .flex_1()
                                .min_w(px(0.))
                                .child(
                                    Icon::new(IconName::ArrowRight)
                                        .size(px(16.))
                                        .text_color(p.primary),
                                )
                                .child(
                                    Label::new(tr(
                                        "密钥已准备好。下一步：复制 Base URL，把虚拟密钥接入客户端。",
                                        "Your key is ready. Next: copy the Base URL and connect a client with the virtual key.",
                                    ))
                                    .text_size(px(12.))
                                    .font_weight(FontWeight::MEDIUM),
                                ),
                        )
                        .child(
                            Button::new("keys-continue-setup")
                                .primary()
                                .small()
                                .icon(IconName::ArrowRight)
                                .label(tr("继续接入引导", "Continue setup"))
                                .on_click(cx.listener(|this, _, _, cx| {
                                    this.page = Page::Setup;
                                    this.ensure_setup_watch(cx);
                                    cx.notify();
                                })),
                        ),
                )
            })
            .child(insights)
            .child(keys_body)
            .child(
                Label::new(tr(
                    "只统计经过 Vaultkey 本机代理的流量；上游未返回 usage 的请求会单独标注。",
                    "Only traffic through the Vaultkey local proxy is counted; requests without upstream usage are flagged separately.",
                ))
                .text_size(px(11.))
                .text_color(p.muted_fg),
            )
            .into_any_element()
    }

    // ----- Providers page --------------------------------------------------

    fn render_providers(&self, cx: &mut Context<Self>) -> gpui_kit::AnyElement {
        let p = palette(cx);
        let header = page_header(
            p,
            tr("上游服务", "Upstreams"),
            tr(
                "管理真实上游地址、密钥与可用性。",
                "Manage real upstream endpoints, credentials and availability.",
            ),
            h_flex()
                .gap_2()
                .child(
                    Button::new("providers-refresh")
                        .ghost()
                        .icon(IconName::RefreshCw)
                        .label(tr("刷新", "Refresh"))
                        .loading(self.loading)
                        .disabled(self.loading)
                        .on_click(cx.listener(|this, _, _, cx| this.refresh(cx))),
                )
                .child(
                    Button::new("providers-new")
                        .primary()
                        .icon(IconName::Plus)
                        .label(tr("添加上游服务", "Add upstream"))
                        .on_click(cx.listener(|this, _, window, cx| {
                            this.open_provider_dialog(None, window, cx)
                        })),
                ),
        );

        let test_panel = self.test_result.clone().map(|(name, test)| {
            let color = if test.ok { p.success } else { p.danger };
            let heading = if test.ok {
                tr_string(
                    format!("「{name}」连接成功 · {} ms", test.latency_ms),
                    format!("“{name}” connection succeeded · {} ms", test.latency_ms),
                )
            } else {
                tr_string(
                    format!(
                        "「{name}」连接失败 · {}",
                        test.category.clone().unwrap_or_else(|| "error".into())
                    ),
                    format!(
                        "“{name}” connection failed · {}",
                        test.category.clone().unwrap_or_else(|| "error".into())
                    ),
                )
            };
            let raw = test.raw.clone().filter(|r| !r.trim().is_empty());
            let detail = test.detail.clone().unwrap_or_default();
            v_flex()
                .gap_2()
                .p_4()
                .rounded_lg()
                .border_1()
                .border_color(color.opacity(0.45))
                .bg(color.opacity(0.06))
                .w_full()
                .child(
                    h_flex()
                        .justify_between()
                        .items_center()
                        .gap_3()
                        .child(
                            h_flex()
                                .gap_2()
                                .items_center()
                                .flex_1()
                                .child(
                                    Icon::new(if test.ok {
                                        IconName::CircleCheck
                                    } else {
                                        IconName::CircleAlert
                                    })
                                    .text_color(color)
                                    .size(px(16.)),
                                )
                                .child(
                                    Label::new(heading)
                                        .text_size(px(12.))
                                        .font_weight(FontWeight::SEMIBOLD),
                                ),
                        )
                        .child(
                            Button::new("test-result-close")
                                .ghost()
                                .xsmall()
                                .icon(IconName::X)
                                .tooltip(tr("关闭测试结果", "Close test result"))
                                .on_click(cx.listener(|this, _, _, cx| {
                                    this.test_result = None;
                                    cx.notify();
                                })),
                        ),
                )
                .when(!detail.is_empty(), |element| {
                    element.child(Label::new(detail).text_size(px(12.)).text_color(p.muted_fg))
                })
                .when_some(raw, |element, raw| {
                    element.child(
                        div()
                            .id("test-result-raw")
                            .max_h(px(150.))
                            .w_full()
                            .overflow_y_scrollbar()
                            .p_3()
                            .rounded_md()
                            .border_1()
                            .border_color(p.border)
                            .bg(p.background)
                            .child(
                                Label::new(raw)
                                    .text_size(px(11.))
                                    .font_family("Consolas")
                                    .text_color(p.foreground),
                            ),
                    )
                })
                .into_any_element()
        });

        let providers_body: gpui_kit::AnyElement = if self.providers.is_empty() {
            div()
                .rounded_lg()
                .border_1()
                .border_color(p.border)
                .py(px(40.))
                .w_full()
                .child(
                    Empty::new()
                        .header(
                            EmptyHeader::new()
                                .media(
                                    EmptyMedia::new()
                                        .with_variant(EmptyMediaVariant::Icon)
                                        .child(Icon::new(IconName::Server)),
                                )
                                .title(EmptyTitle::new().child(tr(
                                    "还没有上游服务",
                                    "No upstream services yet",
                                )))
                                .description(EmptyDescription::new().child(
                                    tr(
                                        "先添加一个 DeepSeek 或 OpenAI 兼容的上游，Vaultkey 会加密保存真实 API key。",
                                        "Add a DeepSeek or OpenAI-compatible upstream first; Vaultkey stores the real API key encrypted.",
                                    ),
                                )),
                        )
                        .content(
                            EmptyContent::new()
                                .flex_row()
                                .justify_center()
                                .gap_2()
                                .child(
                                    Button::new("empty-add-provider")
                                        .primary()
                                        .icon(IconName::Plus)
                                        .label(tr("添加上游服务", "Add upstream"))
                                        .on_click(cx.listener(|this, _, window, cx| {
                                            this.open_provider_dialog(None, window, cx)
                                        })),
                                ),
                        ),
                )
                .into_any_element()
        } else {
            let cards = self.providers.iter().enumerate().map(|(index, provider)| {
                let id_switch = provider.id.clone();
                let id_test = provider.id.clone();
                let name_test = provider.name.clone();
                let id_view = provider.id.clone();
                let name_view = provider.name.clone();
                let id_delete = provider.id.clone();
                let name_delete = provider.name.clone();
                let testing = self.busy_provider.as_deref() == Some(provider.id.as_str());
                let existing_edit = provider.clone();

                let enabled_switch = Switch::new(format!("provider-toggle-{}", provider.id))
                    .checked(provider.enabled)
                    .label(if provider.enabled {
                        tr("已启用", "Enabled")
                    } else {
                        tr("已停用", "Disabled")
                    })
                    .on_change(cx.listener(move |this, checked, _, cx| {
                        this.set_provider_enabled(id_switch.clone(), *checked, cx);
                    }));

                let mut facts: Vec<gpui_kit::AnyElement> = vec![
                    Label::new(tr_string(
                        format!("API key：{}", provider.key_hint),
                        format!("API key: {}", provider.key_hint),
                    ))
                    .text_size(px(11.))
                    .text_color(p.muted_fg)
                    .into_any_element(),
                ];
                let allowed_label = if provider.allowed_models.is_empty() {
                    tr(
                        "允许模型：未配置（不可转发）",
                        "Allowed models: not configured (forwarding disabled)",
                    )
                    .to_string()
                } else {
                    tr_string(
                        format!("允许模型：{}", provider.allowed_models.join("、")),
                        format!("Allowed models: {}", provider.allowed_models.join(", ")),
                    )
                };
                facts.push(
                    Label::new(allowed_label)
                        .text_size(px(11.))
                        .text_color(if provider.allowed_models.is_empty() {
                            p.warning
                        } else {
                            p.muted_fg
                        })
                        .into_any_element(),
                );
                if !provider.extra_headers.is_empty() {
                    facts.push(
                        Label::new(tr_string(
                            format!(
                                "附加请求头：{}",
                                provider
                                    .extra_headers
                                    .keys()
                                    .cloned()
                                    .collect::<Vec<_>>()
                                    .join("、")
                            ),
                            format!(
                                "Extra headers: {}",
                                provider
                                    .extra_headers
                                    .keys()
                                    .cloned()
                                    .collect::<Vec<_>>()
                                    .join(", ")
                            ),
                        ))
                        .text_size(px(11.))
                        .text_color(p.muted_fg)
                        .into_any_element(),
                    );
                }
                if !provider.inject_stream_usage {
                    facts.push(
                        tag(
                            p,
                            tr("流式不注入 usage", "No usage injection on streams"),
                            p.warning,
                        )
                        .into_any_element(),
                    );
                }

                v_flex()
                    .id(format!("provider-card-{}", provider.id))
                    .gap_3()
                    .p_4()
                    .w_full()
                    .when(index > 0, |element| {
                        element.border_t_1().border_color(p.border)
                    })
                    .child(
                        h_flex()
                            .justify_between()
                            .items_center()
                            .gap_3()
                            .child(
                                h_flex()
                                    .gap_2()
                                    .items_center()
                                    .flex_wrap()
                                    .flex_1()
                                    .min_w(px(0.))
                                    .child(icon_tile(p, IconName::Server, p.primary, 32.))
                                    .child(
                                        Label::new(provider.name.clone())
                                            .text_size(px(14.))
                                            .font_weight(FontWeight::SEMIBOLD),
                                    )
                                    .when(
                                        provider_kind_display(&provider.kind)
                                            != provider.name.as_str(),
                                        |element| {
                                            element.child(tag(
                                                p,
                                                provider_kind_display(&provider.kind),
                                                p.primary,
                                            ))
                                        },
                                    )
                                    .when(!provider.enabled, |element| {
                                        element.child(tag(p, tr("已停用", "Disabled"), p.muted_fg))
                                    }),
                            )
                            .child(enabled_switch),
                    )
                    .child(
                        Label::new(provider.base_url.clone())
                            .text_size(px(12.))
                            .font_family("Consolas")
                            .text_color(p.muted_fg),
                    )
                    .child(h_flex().gap_4().flex_wrap().items_center().children(facts))
                    .child(
                        h_flex()
                            .justify_end()
                            .gap_2()
                            .child(
                                Button::new(format!("provider-view-{}", provider.id))
                                    .small()
                                    .ghost()
                                    .icon(IconName::Eye)
                                    .label(tr("查看密钥", "View key"))
                                    .tooltip(tr(
                                        "查看保存的上游 API key",
                                        "View the stored upstream API key",
                                    ))
                                    .on_click(cx.listener(move |this, _, _, cx| {
                                        this.view_provider_key_async(
                                            id_view.clone(),
                                            name_view.clone(),
                                            cx,
                                        );
                                    })),
                            )
                            .child(
                                Button::new(format!("provider-test-{}", provider.id))
                                    .small()
                                    .outline()
                                    .icon(IconName::PlugZap)
                                    .label(if testing {
                                        tr("测试中…", "Testing…")
                                    } else {
                                        tr("测试连接", "Test connection")
                                    })
                                    .loading(testing)
                                    .disabled(testing)
                                    .on_click(cx.listener(move |this, _, _, cx| {
                                        this.test_provider_async(
                                            id_test.clone(),
                                            name_test.clone(),
                                            cx,
                                        );
                                    })),
                            )
                            .child(
                                Button::new(format!("provider-edit-{}", provider.id))
                                    .small()
                                    .ghost()
                                    .icon(IconName::SquarePen)
                                    .label(tr("编辑", "Edit"))
                                    .on_click(cx.listener(move |this, _, window, cx| {
                                        this.open_provider_dialog(
                                            Some(existing_edit.clone()),
                                            window,
                                            cx,
                                        );
                                    })),
                            )
                            .child(
                                Button::new(format!("provider-delete-{}", provider.id))
                                    .small()
                                    .danger()
                                    .ghost()
                                    .icon(IconName::Trash)
                                    .label(tr("删除", "Delete"))
                                    .on_click(cx.listener(move |this, _, window, cx| {
                                        this.confirm_delete_provider(
                                            id_delete.clone(),
                                            name_delete.clone(),
                                            window,
                                            cx,
                                        );
                                    })),
                            ),
                    )
                    .into_any_element()
            });

            v_flex()
                .w_full()
                .rounded_lg()
                .border_1()
                .border_color(p.border)
                .overflow_hidden()
                .children(cards)
                .into_any_element()
        };

        v_flex()
            .w_full()
            .px(px(28.))
            .py(px(24.))
            .gap_4()
            .child(header)
            .child(
                h_flex()
                    .gap_2()
                    .items_center()
                    .py(px(2.))
                    .child(Icon::new(IconName::ShieldCheck).text_color(p.success).size(px(14.)))
                    .child(
                        Label::new(tr(
                            "上游 API key 以 ChaCha20-Poly1305 加密保存，主密钥由系统凭据保护；列表只显示尾号。",
                            "Upstream API keys are encrypted with ChaCha20-Poly1305 and protected by system credentials; only tails are shown.",
                        ))
                        .text_size(px(11.))
                        .text_color(p.muted_fg),
                    ),
            )
            .when_some(
                self.error.clone().filter(|_| !self.connected),
                |element, message: String| element.child(inline_error(p, message)),
            )
            .when(self.has_ready_upstream() && !self.has_ready_key(), |element| {
                element.child(
                    h_flex()
                        .id("providers-next-step")
                        .justify_between()
                        .items_center()
                        .gap_3()
                        .w_full()
                        .p_4()
                        .rounded_lg()
                        .border_1()
                        .border_color(p.primary.opacity(0.35))
                        .bg(p.primary.opacity(0.06))
                        .child(
                            h_flex()
                                .gap_2()
                                .items_center()
                                .flex_1()
                                .min_w(px(0.))
                                .child(
                                    Icon::new(IconName::CircleCheck)
                                        .size(px(16.))
                                        .text_color(p.success),
                                )
                                .child(
                                    Label::new(tr(
                                        "上游已准备好。下一步：创建虚拟密钥并连接客户端。",
                                        "The upstream is ready. Next: create a virtual key and connect a client.",
                                    ))
                                    .text_size(px(12.))
                                    .font_weight(FontWeight::MEDIUM),
                                ),
                        )
                        .child(
                            Button::new("providers-next-step-key")
                                .primary()
                                .small()
                                .icon(IconName::Plus)
                                .label(tr("新建虚拟密钥", "New virtual key"))
                                .on_click(cx.listener(|this, _, window, cx| {
                                    this.open_create_key_dialog(window, cx)
                                })),
                        ),
                )
            })
            .when_some(test_panel, |element, panel| element.child(panel))
            .child(providers_body)
            .child(
                Label::new(tr(
                    "Base URL 请填写到版本前缀（例如 https://api.deepseek.com/v1）。允许模型由「从上游获取模型」填入，也可手动填写；测试会优先请求 /models，不可用时用允许模型中的第一个发一条 max_tokens=1 的最小 Chat 请求。",
                    "Use a Base URL including the version prefix (for example https://api.deepseek.com/v1). Fill allowed models with Fetch from upstream or manually; tests try /models first, then fall back to a minimal Chat request (max_tokens=1) with the first allowed model.",
                ))
                .text_size(px(11.))
                .text_color(p.muted_fg),
            )
            .into_any_element()
    }

    // ----- Guide / status page --------------------------------------------

    fn render_guide(&self, cx: &mut Context<Self>) -> gpui_kit::AnyElement {
        let p = palette(cx);
        let overview = self.overview.clone();
        let lan_enabled = self.lan_enabled();
        let local_proxy_base = format!("{}/v1", self.config.proxy_url());
        let lan_base = self.advertised_lan_base();
        let proxy_base = lan_base.clone().unwrap_or_else(|| local_proxy_base.clone());
        let active_model_lists: Vec<(String, String, Vec<String>)> = self
            .keys
            .iter()
            .filter(|key| key.status == "active")
            .filter_map(|key| {
                let provider = self
                    .providers
                    .iter()
                    .find(|provider| provider.id == key.provider_id)?;
                let models =
                    effective_allowed_models(&provider.allowed_models, &key.allowed_models);
                (!models.is_empty()).then(|| (key.id.clone(), key.name.clone(), models))
            })
            .collect();
        let selected_guide_model = self
            .guide_model
            .as_ref()
            .filter(|model| {
                active_model_lists
                    .iter()
                    .any(|(_, _, models)| models.contains(model))
            })
            .cloned()
            .or_else(|| {
                active_model_lists
                    .first()
                    .and_then(|(_, _, models)| models.first().cloned())
            });
        let model_json = selected_guide_model
            .as_deref()
            .and_then(|model| serde_json::to_string(model).ok())
            .unwrap_or_else(|| "\"<MODEL_ID>\"".to_string());
        let curl_example = tr_string(
            format!(
                "curl {proxy_base}/chat/completions \\\n  -H \"Authorization: Bearer vk_…\" \\\n  -H \"Content-Type: application/json\" \\\n  -d '{{\"model\":{model_json},\"messages\":[{{\"role\":\"user\",\"content\":\"你好\"}}]}}'"
            ),
            format!(
                "curl {proxy_base}/chat/completions \\\n  -H \"Authorization: Bearer vk_…\" \\\n  -H \"Content-Type: application/json\" \\\n  -d '{{\"model\":{model_json},\"messages\":[{{\"role\":\"user\",\"content\":\"Hello\"}}]}}'"
            ),
        );
        let header = page_header(
            p,
            tr("接入与状态", "Connect & status"),
            tr(
                "接入地址、局域网访问与后台网关。",
                "Connection details, LAN access and the background gateway.",
            ),
            h_flex()
                .gap_2()
                .items_center()
                .child(
                    Button::new("guide-view-setup")
                        .small()
                        .ghost()
                        .icon(IconName::ListChecks)
                        .label(tr("查看接入引导", "View setup guide"))
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.page = Page::Setup;
                            this.ensure_setup_watch(cx);
                            cx.notify();
                        })),
                )
                .child(
                    h_flex()
                        .gap_2()
                        .items_center()
                        .px(px(10.))
                        .py(px(5.))
                        .rounded_full()
                        .bg(p.success.opacity(0.12))
                        .child(div().size(px(7.)).rounded_full().bg(p.success))
                        .child(
                            Label::new(tr("后台代理运行中", "Proxy running"))
                                .text_size(px(11.))
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(p.success),
                        ),
                ),
        );

        let copy_base = proxy_base.clone();
        let copy_curl = curl_example.clone();
        let scope_note = if lan_enabled {
            tr_string(
                format!("本机地址：{local_proxy_base}"),
                format!("Local address: {local_proxy_base}"),
            )
        } else {
            tr(
                "仅本机可访问；需要其他设备使用时，请开启局域网访问。",
                "Loopback only. Enable LAN access for other devices.",
            )
            .to_string()
        };

        let copy_model = selected_guide_model.clone();
        let model_rows: Vec<gpui_kit::AnyElement> = active_model_lists
            .iter()
            .map(|(key_id, key_name, models)| {
                let buttons: Vec<_> = models
                    .iter()
                    .map(|model| {
                        let is_selected = selected_guide_model.as_deref() == Some(model.as_str());
                        let model_id = model.clone();
                        let button = Button::new(format!("guide-model-{key_id}-{model}"))
                            .small()
                            .label(model.clone());
                        let button = if is_selected {
                            button.primary()
                        } else {
                            button.outline()
                        };
                        button.on_click(cx.listener(move |this, _, _, cx| {
                            this.guide_model = Some(model_id.clone());
                            cx.notify();
                        }))
                    })
                    .collect();
                h_flex()
                    .gap_2()
                    .items_center()
                    .flex_wrap()
                    .child(
                        Label::new(format!("{key_name}："))
                            .text_size(px(11.))
                            .text_color(p.muted_fg),
                    )
                    .children(buttons)
                    .into_any_element()
            })
            .collect();
        let models_section = v_flex()
            .gap_2()
            .w_full()
            .child(
                h_flex()
                    .justify_between()
                    .items_center()
                    .gap_2()
                    .child(
                        Label::new(tr("下游可用的模型", "Models available to clients"))
                            .text_size(px(12.))
                            .text_color(p.muted_fg),
                    )
                    .when_some(copy_model, |element, model| {
                        element.child(
                            Button::new("copy-model-name")
                                .ghost()
                                .small()
                                .icon(IconName::Copy)
                                .label(tr("复制模型名", "Copy model name"))
                                .on_click(cx.listener(move |_this, _, window, cx| {
                                    cx.write_to_clipboard(ClipboardItem::new_string(
                                        model.clone(),
                                    ));
                                    toast(
                                        window,
                                        NotificationType::Success,
                                        tr("模型名已复制到剪贴板", "Model name copied to clipboard"),
                                        cx,
                                    );
                                })),
                        )
                    }),
            )
            .when(model_rows.is_empty(), |element| {
                element.child(
                    Label::new(tr(
                        "没有运行中的密钥配置了可用模型；请先在「上游服务」填写允许模型，并在「密钥」中勾选该 key 可用的模型。",
                        "No active key has allowed models yet. Add allowed models under Upstreams, then select the models this key may use under Keys.",
                    ))
                    .text_size(px(11.))
                    .text_color(p.warning),
                )
            })
            .when(!model_rows.is_empty(), |element| {
                element.child(v_flex().gap_2().w_full().children(model_rows))
            })
            .child(
                Label::new(tr(
                    "下游客户端切换模型：只需把请求的 model 改成上面任一模型名；可用范围由上游允许列表与该密钥允许列表的交集决定。",
                    "To switch models, set the request's model to any name shown above. Availability is the intersection of the upstream allowlist and the key's allowlist.",
                ))
                .text_size(px(11.))
                .text_color(p.muted_fg),
            );

        let connect_card = v_flex()
            .gap_4()
            .p_4()
            .rounded_lg()
            .border_1()
            .border_color(p.border)
            .w_full()
            .child(
                h_flex()
                    .gap_3()
                    .items_center()
                    .child(icon_tile(p, IconName::PlugZap, p.primary, 36.))
                    .child(
                        v_flex()
                            .gap(px(2.))
                            .flex_1()
                            .min_w(px(0.))
                            .child(
                                Label::new(tr("接入地址", "Base URL"))
                                    .text_size(px(14.))
                                    .font_weight(FontWeight::SEMIBOLD),
                            )
                            .child(
                                Label::new(tr(
                                    "OpenAI 兼容客户端连接这个地址",
                                    "Point your OpenAI-compatible client here",
                                ))
                                .text_size(px(11.))
                                .text_color(p.muted_fg),
                            ),
                    )
                    .when(lan_enabled, |element| {
                        element.child(tag(p, tr("局域网", "LAN"), p.primary))
                    }),
            )
            .child(
                h_flex()
                    .gap_2()
                    .items_center()
                    .child(
                        div()
                            .flex_1()
                            .min_w(px(0.))
                            .px(px(12.))
                            .py(px(11.))
                            .rounded_md()
                            .bg(p.muted)
                            .child(
                                Label::new(proxy_base.clone())
                                    .text_size(px(14.))
                                    .font_family("Consolas"),
                            ),
                    )
                    .child(
                        Button::new("copy-base-url")
                            .outline()
                            .icon(IconName::Copy)
                            .label(tr("复制 Base URL", "Copy Base URL"))
                            .on_click(cx.listener(move |_this, _, window, cx| {
                                cx.write_to_clipboard(ClipboardItem::new_string(
                                    copy_base.clone(),
                                ));
                                toast(
                                    window,
                                    NotificationType::Success,
                                    tr("Base URL 已复制到剪贴板", "Base URL copied to clipboard"),
                                    cx,
                                );
                            })),
                    ),
            )
            .child(
                Label::new(scope_note)
                    .text_size(px(11.))
                    .text_color(p.muted_fg),
            )
            .child(
                Label::new(tr(
                    "API Key 填「密钥」页创建的虚拟密钥（vk_ 开头）；真实上游 key 不会发给客户端。",
                    "Use a virtual key created on the Keys page (starts with vk_) as the API Key; the real upstream key is never sent to clients.",
                ))
                .text_size(px(12.))
                .text_color(p.muted_fg),
            )
            .child(models_section)
            .child(div().h(px(1.)).w_full().bg(p.border))
            .child(
                h_flex()
                    .justify_between()
                    .items_center()
                    .gap_3()
                    .child(
                        Label::new(tr("调用示例", "Example request"))
                            .text_size(px(12.))
                            .text_color(p.muted_fg),
                    )
                    .child(
                        Button::new("copy-curl")
                            .ghost()
                            .small()
                            .icon(IconName::Copy)
                            .label(tr("复制示例", "Copy example"))
                            .on_click(cx.listener(move |_this, _, window, cx| {
                                cx.write_to_clipboard(ClipboardItem::new_string(
                                    copy_curl.clone(),
                                ));
                                toast(
                                    window,
                                    NotificationType::Success,
                                    tr(
                                        "调用示例已复制到剪贴板",
                                        "Example copied to clipboard",
                                    ),
                                    cx,
                                );
                            })),
                    ),
            )
            .child(
                div()
                    .id("curl-example")
                    .w_full()
                    .p_3()
                    .rounded_md()
                    .bg(p.muted)
                    .child(
                        Label::new(curl_example.clone())
                            .text_size(px(11.))
                            .font_family("Consolas")
                            .text_color(p.foreground),
                    ),
            )
            .child(
                Label::new(tr(
                    "支持 POST /v1/chat/completions（流式与非流式）与 GET /v1/models；Anthropic / Gemini 原生协议暂不支持。",
                    "Supports POST /v1/chat/completions (streaming and non-streaming) and GET /v1/models; native Anthropic / Gemini protocols are not supported yet.",
                ))
                .text_size(px(11.))
                .text_color(p.muted_fg),
            );

        let lan_switch = Switch::new("lan-access-switch")
            .checked(lan_enabled)
            .disabled(self.lan_busy || self.ports_busy)
            .label(tr("允许局域网访问", "Allow LAN access"))
            .on_change(cx.listener(|this, checked, _, cx| {
                this.set_lan_access_async(*checked, cx);
            }));
        let bind_trigger_label = if self.config.proxy_bind.is_unspecified() {
            tr("所有网卡（0.0.0.0）", "All adapters (0.0.0.0)").to_string()
        } else if let Some(interface) = self
            .lan_interfaces
            .iter()
            .find(|interface| interface.ip == self.config.proxy_bind)
        {
            interface.label()
        } else {
            tr_string(
                format!("{}（当前绑定）", self.config.proxy_bind),
                format!("{} (current bind)", self.config.proxy_bind),
            )
        };
        let bind_selector = v_flex()
            .gap_2()
            .w_full()
            .child(
                h_flex()
                    .justify_between()
                    .items_center()
                    .gap_2()
                    .w_full()
                    .child(
                        Label::new(tr("监听 IP", "Listening IP"))
                            .text_size(px(12.))
                            .font_weight(FontWeight::SEMIBOLD),
                    )
                    .child(
                        Button::new("lan-refresh-interfaces")
                            .xsmall()
                            .ghost()
                            .icon(IconName::RefreshCw)
                            .label(tr("刷新网卡", "Refresh adapters"))
                            .disabled(self.lan_busy || self.ports_busy)
                            .tooltip(tr(
                                "重新枚举当前启用的网卡 IPv4 地址",
                                "Re-enumerate active adapter IPv4 addresses",
                            ))
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.refresh_lan_interfaces(cx)
                            })),
                    ),
            )
            .child(
                Button::new("lan-bind-trigger")
                    .small()
                    .outline()
                    .w_full()
                    .min_h(px(36.))
                    .label(bind_trigger_label)
                    .dropdown_caret(true)
                    .disabled(self.lan_busy || self.ports_busy)
                    .tooltip(tr("选择监听 IP", "Select listening IP"))
                    .on_click(cx.listener(|this, _, window, cx| {
                        this.open_lan_bind_dialog(window, cx)
                    })),
            )
            .child(
                Label::new(if self.config.proxy_bind.is_unspecified() {
                    tr(
                        "同时监听本机每个 IPv4 地址；下方 Base URL 优先显示主出口地址，其他网卡地址也可访问。",
                        "Listens on every local IPv4 address; the Base URL below shows the primary outbound address, and other adapter addresses work too.",
                    )
                } else {
                    tr(
                        "仅监听所选网卡的 IPv4 地址；其他网卡与 127.0.0.1 上的代理端口不会开放。",
                        "Listens only on the selected adapter's IPv4 address; the proxy port is not open on other adapters or 127.0.0.1.",
                    )
                })
                .text_size(px(11.))
                .text_color(p.muted_fg),
            );
        let mut lan_card = v_flex()
            .flex_1()
            .min_w(px(420.))
            .gap_3()
            .p_4()
            .rounded_lg()
            .border_1()
            .border_color(p.border)
            .child(
                h_flex()
                    .justify_between()
                    .items_center()
                    .gap_3()
                    .w_full()
                    .child(
                        h_flex()
                            .gap_3()
                            .items_center()
                            .flex_1()
                            .min_w(px(0.))
                            .child(icon_tile(p, IconName::Wifi, p.primary, 36.))
                            .child(
                                v_flex()
                                    .gap(px(2.))
                                    .flex_1()
                                    .min_w(px(0.))
                                    .child(
                                        Label::new(tr("局域网访问", "LAN access"))
                                            .text_size(px(14.))
                                            .font_weight(FontWeight::SEMIBOLD),
                                    )
                                    .child(
                                        Label::new(tr(
                                            "让同一局域网的设备使用代理；管理 API 始终仅本机。",
                                            "Let devices on the same LAN use the proxy; the admin API stays local.",
                                        ))
                                        .text_size(px(11.))
                                        .text_color(p.muted_fg),
                                    ),
                            ),
                    )
                    .child(lan_switch),
            )
            .child(
                Label::new(tr(
                    "安全限制：仅接受本机、私有网段、链路本地与共享地址段（含 Tailscale）；LAN 为明文 HTTP，仅建议在可信专用网络使用，跨公网请走 HTTPS 隧道或反向代理。",
                    "Security: only loopback, private, link-local and shared ranges (including Tailscale) are accepted. LAN uses plain HTTP for trusted private networks only; use an HTTPS tunnel or reverse proxy across the internet.",
                ))
                .text_size(px(11.))
                .text_color(p.muted_fg),
            );
        if self.lan_busy {
            lan_card = lan_card.child(
                Label::new(tr(
                    "正在重启后台代理以应用设置…",
                    "Restarting the background proxy to apply changes…",
                ))
                .text_size(px(11.))
                .text_color(p.warning),
            );
        }
        if lan_enabled {
            lan_card = lan_card.child(bind_selector);
            if lan_base.is_none() {
                lan_card = lan_card.child(
                    Label::new(tr_string(
                        format!(
                            "未能自动检测局域网 IP。请运行 ipconfig 查找本机 IPv4 地址；其他设备使用 http://<该 IP>:{}/v1。",
                            self.config.proxy_port
                        ),
                        format!(
                            "Could not detect a LAN IP automatically. Run ipconfig to find this machine's IPv4 address; other devices should use http://<that IP>:{}/v1.",
                            self.config.proxy_port
                        ),
                    ))
                    .text_size(px(11.))
                    .text_color(p.warning),
                );
            }
            #[cfg(windows)]
            {
                let firewall_busy = self.firewall_busy;
                lan_card = lan_card.child(
                    h_flex()
                        .gap_2()
                        .items_center()
                        .flex_wrap()
                        .child(
                            Button::new("lan-firewall-allow")
                                .small()
                                .outline()
                                .icon(IconName::ShieldCheck)
                                .label(if firewall_busy {
                                    tr(
                                        "正在请求管理员授权…",
                                        "Waiting for administrator approval…",
                                    )
                                } else {
                                    tr(
                                        "在 Windows 防火墙中放行",
                                        "Allow through Windows Firewall",
                                    )
                                })
                                .loading(firewall_busy)
                                .disabled(firewall_busy)
                                .on_click(cx.listener(|this, _, _, cx| {
                                    this.allow_firewall_async(cx)
                                })),
                        )
                        .child(
                            Label::new(tr(
                                "仅专用网络、本地子网、当前程序与端口；会弹出管理员授权。",
                                "Private networks, local subnet, this app and port only; an administrator prompt will appear.",
                            ))
                            .text_size(px(11.))
                            .text_color(p.muted_fg),
                        ),
                );
            }
        }

        let protection_label = overview
            .as_ref()
            .map(|o| match o.key_protection.as_str() {
                "windows-dpapi" => tr(
                    "Windows DPAPI（绑定当前用户）",
                    "Windows DPAPI (current user)",
                )
                .to_string(),
                "file-0600" => tr(
                    "本地主密钥文件（0600，降级模式）",
                    "Local master-key file (0600, fallback)",
                )
                .to_string(),
                "memory" => tr("仅内存（测试）", "Memory only (tests)").to_string(),
                other => other.to_string(),
            })
            .unwrap_or_else(|| "-".to_string());
        let started = overview
            .as_ref()
            .map(|o| format_local(o.started_at, "%Y-%m-%d %H:%M:%S"))
            .unwrap_or_else(|| "-".to_string());
        let version = overview
            .as_ref()
            .map(|o| o.version.clone())
            .unwrap_or_else(|| env!("CARGO_PKG_VERSION").to_string());
        let data_dir = overview
            .as_ref()
            .map(|o| o.data_dir.clone())
            .unwrap_or_else(|| self.config.data_dir.display().to_string());

        let status_row = |label: &'static str, value: String| -> gpui_kit::AnyElement {
            h_flex()
                .id(format!("status-row-{label}"))
                .gap_3()
                .items_start()
                .w_full()
                .child(
                    div()
                        .w(px(96.))
                        .flex_none()
                        .child(Label::new(label).text_size(px(11.)).text_color(p.muted_fg)),
                )
                .child(
                    div().flex_1().min_w(px(0.)).child(
                        Label::new(value)
                            .text_size(px(12.))
                            .text_color(p.foreground),
                    ),
                )
                .into_any_element()
        };

        let status_card = v_flex()
            .flex_1()
            .min_w(px(420.))
            .gap_3()
            .p_4()
            .rounded_lg()
            .border_1()
            .border_color(p.border)
            .child(
                h_flex()
                    .gap_3()
                    .items_center()
                    .child(icon_tile(p, IconName::Server, p.primary, 36.))
                    .child(
                        v_flex()
                            .gap(px(2.))
                            .flex_1()
                            .min_w(px(0.))
                            .child(
                                Label::new(tr("后台代理", "Background proxy"))
                                    .text_size(px(14.))
                                    .font_weight(FontWeight::SEMIBOLD),
                            )
                            .child(
                                Label::new(tr(
                                    "关闭窗口后仍持续转发",
                                    "Keeps forwarding after the window closes",
                                ))
                                .text_size(px(11.))
                                .text_color(p.muted_fg),
                            ),
                    ),
            )
            .child(
                v_flex()
                    .gap(px(7.))
                    .w_full()
                    .child(status_row(
                        tr("监听地址", "Listen address"),
                        self.config.proxy_listen_url(),
                    ))
                    .child(status_row(
                        tr("管理 API", "Admin API"),
                        self.config.admin_api_url(),
                    )),
            )
            .child(div().h(px(1.)).w_full().bg(p.border))
            .child(
                v_flex()
                    .gap(px(5.))
                    .w_full()
                    .child(
                        Label::new(tr_string(
                            format!("v{version} · 启动于 {started}"),
                            format!("v{version} · started {started}"),
                        ))
                        .text_size(px(11.))
                        .text_color(p.muted_fg),
                    )
                    .child(
                        Label::new(tr_string(
                            format!("主密钥保护：{protection_label}"),
                            format!("Master key: {protection_label}"),
                        ))
                        .text_size(px(11.))
                        .text_color(p.muted_fg),
                    )
                    .child(
                        h_flex()
                            .gap_2()
                            .items_start()
                            .child(
                                Label::new(tr("数据目录：", "Data directory:"))
                                    .text_size(px(11.))
                                    .text_color(p.muted_fg),
                            )
                            .child(
                                div().flex_1().min_w(px(0.)).child(
                                    Label::new(data_dir)
                                        .text_size(px(11.))
                                        .font_family("Consolas")
                                        .text_color(p.muted_fg),
                                ),
                            ),
                    ),
            )
            .when(self.ports_busy, |element| {
                element.child(
                    Label::new(tr(
                        "正在重启后台代理以应用端口设置…",
                        "Restarting the background proxy to apply the new ports…",
                    ))
                    .text_size(px(11.))
                    .text_color(p.warning),
                )
            })
            .child(
                Label::new(tr(
                    "关闭窗口不会停止转发。需要停止或更换端口，请使用下方按钮。",
                    "Closing the window does not stop forwarding. Use the buttons below to stop the proxy or change ports.",
                ))
                .text_size(px(11.))
                .text_color(p.muted_fg),
            )
            .child(
                h_flex()
                    .justify_between()
                    .items_center()
                    .gap_2()
                    .w_full()
                    .child(
                        Button::new("configure-ports")
                            .small()
                            .outline()
                            .icon(IconName::SquarePen)
                            .label(tr("配置端口", "Configure ports"))
                            .loading(self.ports_busy)
                            .disabled(self.lan_busy || self.ports_busy)
                            .on_click(cx.listener(|this, _, window, cx| {
                                this.open_port_dialog(window, cx)
                            })),
                    )
                    .child(
                        Button::new("stop-daemon")
                            .small()
                            .danger()
                            .outline()
                            .icon(IconName::Power)
                            .label(tr("停止后台代理", "Stop background proxy"))
                            .disabled(self.lan_busy || self.ports_busy)
                            .on_click(cx.listener(|this, _, window, cx| {
                                this.confirm_stop_daemon(window, cx)
                            })),
                    ),
            );

        let details = h_flex()
            .w_full()
            .gap_4()
            .items_start()
            .flex_wrap()
            .child(status_card)
            .child(lan_card);

        v_flex()
            .w_full()
            .px(px(28.))
            .py(px(24.))
            .gap_4()
            .child(header)
            .child(connect_card)
            .child(details)
            .into_any_element()
    }
}

fn bind_option_row(
    id: impl Into<String>,
    checked: bool,
    title: impl Into<SharedString>,
    description: impl Into<SharedString>,
    p: Palette,
    disabled: bool,
    on_select: impl Fn(&mut Window, &mut App) + 'static,
) -> gpui_kit::AnyElement {
    let id = id.into();
    let title = title.into();
    let description = description.into();
    let accessibility_text = format!("{title} · {description}");
    div()
        .id(id.clone())
        .w_full()
        .px(px(10.))
        .py(px(8.))
        .rounded_md()
        .when(checked, |element| element.bg(p.muted))
        .child(
            Radio::new(format!("{id}-radio"))
                .w_full()
                .checked(checked)
                .disabled(disabled)
                .accessibility_label(accessibility_text)
                .on_click(move |_, window, cx| on_select(window, cx))
                .child(
                    v_flex()
                        .gap(px(2.))
                        .flex_1()
                        .min_w(px(0.))
                        .child(
                            Label::new(title)
                                .id(format!("{id}-title"))
                                .text_size(px(13.))
                                .font_weight(FontWeight::MEDIUM),
                        )
                        .child(
                            Label::new(description)
                                .id(format!("{id}-description"))
                                .text_size(px(11.))
                                .text_color(p.muted_fg),
                        ),
                ),
        )
        .into_any_element()
}

#[allow(clippy::too_many_arguments)]
fn setup_step_card(
    id: &str,
    p: Palette,
    primary_foreground: Hsla,
    number: &'static str,
    visual: SetupStepVisual,
    title: impl Into<SharedString>,
    description: impl Into<SharedString>,
    summary: Option<String>,
    body: Option<gpui_kit::AnyElement>,
) -> gpui_kit::AnyElement {
    let title = title.into();
    let description = description.into();
    let badge = match visual {
        SetupStepVisual::Done => h_flex()
            .size(px(28.))
            .flex_none()
            .justify_center()
            .items_center()
            .rounded_full()
            .bg(p.success.opacity(0.14))
            .child(
                Icon::new(IconName::Check)
                    .size(px(15.))
                    .text_color(p.success),
            )
            .into_any_element(),
        SetupStepVisual::Current => h_flex()
            .size(px(28.))
            .flex_none()
            .justify_center()
            .items_center()
            .rounded_full()
            .bg(p.primary)
            .child(
                Label::new(number)
                    .text_size(px(12.))
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(primary_foreground),
            )
            .into_any_element(),
        SetupStepVisual::Pending => h_flex()
            .size(px(28.))
            .flex_none()
            .justify_center()
            .items_center()
            .rounded_full()
            .border_1()
            .border_color(p.border)
            .child(Label::new(number).text_size(px(12.)).text_color(p.muted_fg))
            .into_any_element(),
    };
    let mut content = v_flex()
        .gap_1()
        .flex_1()
        .min_w(px(0.))
        .child(
            h_flex()
                .gap_2()
                .items_center()
                .flex_wrap()
                .child(
                    Label::new(title)
                        .id(format!("{id}-title"))
                        .text_size(px(14.))
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(if visual == SetupStepVisual::Pending {
                            p.muted_fg
                        } else {
                            p.foreground
                        }),
                )
                .when(visual == SetupStepVisual::Current, |element| {
                    element.child(tag(p, tr("当前步骤", "Current step"), p.primary))
                })
                .when(visual == SetupStepVisual::Done, |element| {
                    element.child(tag(p, tr("已完成", "Done"), p.success))
                }),
        )
        .child(
            Label::new(description)
                .id(format!("{id}-description"))
                .text_size(px(12.))
                .text_color(p.muted_fg),
        );
    if let Some(summary) = summary {
        content = content.child(
            Label::new(summary)
                .id(format!("{id}-summary"))
                .text_size(px(12.))
                .text_color(p.success),
        );
    }
    if let Some(body) = body {
        content = content.child(div().mt_2().w_full().child(body));
    }
    v_flex()
        .id(id.to_string())
        .gap_3()
        .w_full()
        .p_4()
        .rounded_lg()
        .border_1()
        .border_color(if visual == SetupStepVisual::Current {
            p.primary.opacity(0.4)
        } else {
            p.border
        })
        .bg(if visual == SetupStepVisual::Current {
            p.primary.opacity(0.04)
        } else {
            p.background
        })
        .child(
            h_flex()
                .gap_3()
                .items_start()
                .w_full()
                .child(badge)
                .child(content),
        )
        .into_any_element()
}

#[cfg(test)]
mod tests {
    use std::net::{IpAddr, Ipv4Addr};

    use super::{
        KeySortColumn, KeyStatusFilter, SetupStage, SetupStepVisual, SortDirection, compare_keys,
        lan, resolve_lan_bind, setup_stage, setup_step_visual,
    };
    use vaultkey::models::{KeyView, ProviderView, UsageTotals};

    #[test]
    fn key_status_filter_hides_only_revoked_by_default() {
        let default = KeyStatusFilter::default();
        assert!(default.matches("active"));
        assert!(default.matches("exhausted"));
        assert!(default.matches("expired"));
        assert!(!default.matches("revoked"));
        // Unknown/future statuses stay visible instead of silently vanishing.
        assert!(default.matches("future-status"));

        let all = KeyStatusFilter::all();
        assert!(all.matches("active"));
        assert!(all.matches("exhausted"));
        assert!(all.matches("expired"));
        assert!(all.matches("revoked"));
    }

    #[test]
    fn lan_bind_restores_only_an_ip_that_is_still_present() {
        let saved: IpAddr = "192.168.1.20".parse().unwrap();
        let stale: IpAddr = "192.168.1.99".parse().unwrap();
        let interfaces = vec![lan::LanInterface {
            name: "Wi-Fi".to_string(),
            ip: saved,
        }];
        let loopback = IpAddr::V4(Ipv4Addr::LOCALHOST);
        let all = IpAddr::V4(Ipv4Addr::UNSPECIFIED);

        assert_eq!(
            resolve_lan_bind(false, Some(saved), &interfaces),
            (loopback, Some(saved)),
            "turning LAN off returns to loopback but remembers the choice"
        );
        assert_eq!(
            resolve_lan_bind(true, Some(saved), &interfaces),
            (saved, Some(saved)),
            "enabling LAN restores a still-present adapter address"
        );
        assert_eq!(
            resolve_lan_bind(true, None, &interfaces),
            (all, None),
            "no saved address falls back to all adapters"
        );
        assert_eq!(
            resolve_lan_bind(true, Some(stale), &interfaces),
            (all, None),
            "an address that disappeared falls back to all adapters and clears the stale choice"
        );
    }

    fn test_provider(id: &str, enabled: bool, allowed_models: &[&str]) -> ProviderView {
        ProviderView {
            id: id.to_string(),
            name: id.to_string(),
            kind: "openai_compat".to_string(),
            base_url: "http://127.0.0.1:9/v1".to_string(),
            allowed_models: allowed_models
                .iter()
                .map(|model| model.to_string())
                .collect(),
            extra_headers: Default::default(),
            enabled,
            key_hint: "…test".to_string(),
            inject_stream_usage: true,
            created_at: 1,
            updated_at: 1,
        }
    }

    #[test]
    fn setup_stage_advances_with_usable_upstream_key_and_request() {
        let ready = test_provider("p1", true, &["mock-model"]);
        let key = test_key("k1", "p1", "active", None, 0, 1);

        assert_eq!(
            setup_stage(
                &[test_provider("p1", false, &["mock-model"])],
                &[],
                0,
                false
            ),
            SetupStage::Upstream,
            "disabled upstreams do not satisfy the first step"
        );
        assert_eq!(
            setup_stage(&[test_provider("p1", true, &[])], &[], 0, false),
            SetupStage::Upstream,
            "an upstream without allowed models is not usable"
        );
        assert_eq!(
            setup_stage(std::slice::from_ref(&ready), &[], 0, false),
            SetupStage::Key
        );
        let mut disjoint_key = key.clone();
        disjoint_key.allowed_models = vec!["other-model".to_string()];
        assert_eq!(
            setup_stage(std::slice::from_ref(&ready), &[disjoint_key], 0, false),
            SetupStage::Key,
            "a key with no model in common with its upstream is not usable"
        );
        assert_eq!(
            setup_stage(
                std::slice::from_ref(&ready),
                std::slice::from_ref(&key),
                0,
                false
            ),
            SetupStage::Connect
        );
        assert_eq!(
            setup_stage(
                std::slice::from_ref(&ready),
                std::slice::from_ref(&key),
                1,
                false
            ),
            SetupStage::Done,
            "the first successful proxied request completes the guide"
        );
        assert_eq!(
            setup_stage(
                std::slice::from_ref(&ready),
                std::slice::from_ref(&key),
                0,
                true
            ),
            SetupStage::Done,
            "manual confirmation completes the guide before any request"
        );
        let disabled = test_provider("p1", false, &["mock-model"]);
        assert_eq!(
            setup_stage(&[disabled], &[key], 1, true),
            SetupStage::Upstream,
            "losing the last usable upstream brings the prerequisite back"
        );
    }

    #[test]
    fn setup_step_visuals_show_done_current_and_pending() {
        assert_eq!(
            setup_step_visual(SetupStage::Upstream, 0),
            SetupStepVisual::Current
        );
        assert_eq!(
            setup_step_visual(SetupStage::Upstream, 1),
            SetupStepVisual::Pending
        );
        assert_eq!(setup_step_visual(SetupStage::Key, 0), SetupStepVisual::Done);
        assert_eq!(
            setup_step_visual(SetupStage::Key, 1),
            SetupStepVisual::Current
        );
        assert_eq!(
            setup_step_visual(SetupStage::Connect, 1),
            SetupStepVisual::Done
        );
        assert_eq!(
            setup_step_visual(SetupStage::Connect, 2),
            SetupStepVisual::Current
        );
        assert_eq!(
            setup_step_visual(SetupStage::Done, 2),
            SetupStepVisual::Done
        );
    }

    fn test_key(
        name: &str,
        provider: &str,
        status: &str,
        expires_at: Option<i64>,
        total_tokens: i64,
        created_at: i64,
    ) -> KeyView {
        KeyView {
            id: name.to_string(),
            name: name.to_string(),
            key_prefix: format!("vk_{name}_"),
            provider_id: provider.to_string(),
            provider_name: provider.to_string(),
            status: status.to_string(),
            allowed_models: vec!["mock-model".to_string()],
            temporary: false,
            created_at,
            expires_at,
            activated_at: None,
            revoked_at: None,
            last_used_at: None,
            limits: Default::default(),
            usage: UsageTotals {
                total_tokens,
                ..Default::default()
            },
        }
    }

    #[test]
    fn key_sorting_uses_column_direction_and_newest_first_ties() {
        let mut keys = vec![
            test_key("beta", "Zed", "active", Some(200), 10, 1),
            test_key("alpha", "Acme", "revoked", None, 50, 2),
            test_key("gamma", "Acme", "expired", Some(100), 30, 3),
        ];
        let names =
            |keys: &[KeyView]| -> Vec<String> { keys.iter().map(|key| key.name.clone()).collect() };

        keys.sort_by(|a, b| compare_keys(a, b, KeySortColumn::Name, SortDirection::Ascending));
        assert_eq!(names(&keys), ["alpha", "beta", "gamma"]);

        keys.sort_by(|a, b| compare_keys(a, b, KeySortColumn::Usage, SortDirection::Descending));
        assert_eq!(names(&keys), ["alpha", "gamma", "beta"]);

        keys.sort_by(|a, b| compare_keys(a, b, KeySortColumn::Status, SortDirection::Ascending));
        assert_eq!(names(&keys), ["beta", "gamma", "alpha"]);

        // Soonest expiry first; keys without an expiry stay at the end.
        keys.sort_by(|a, b| compare_keys(a, b, KeySortColumn::Expiry, SortDirection::Ascending));
        assert_eq!(names(&keys), ["gamma", "beta", "alpha"]);

        keys.sort_by(|a, b| compare_keys(a, b, KeySortColumn::Name, SortDirection::Descending));
        assert_eq!(names(&keys), ["gamma", "beta", "alpha"]);
    }
}
