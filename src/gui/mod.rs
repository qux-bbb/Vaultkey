//! Vaultkey desktop UI, built with GPUI Kit (`gpui-kit`).
//!
//! The window is a thin, fully graphical client over the local admin API. It
//! automatically launches `vaultkey serve` on first use; closing the window
//! leaves the proxy running so API clients keep working.

mod client;
mod forms;
mod prefs;

use std::sync::Arc;

use gpui_kit::assets::IconName;
use gpui_kit::base::{Disableable as _, h_flex, v_flex};
use gpui_kit::component::scroll::ScrollableElement as _;
use gpui_kit::component::{
    ActiveTheme as _, Icon, Sizable as _, Theme, WindowExt as _,
    button::{Button, ButtonVariants as _},
    chart::BarChart,
    empty::{
        Empty, EmptyContent, EmptyDescription, EmptyHeader, EmptyMedia, EmptyMediaVariant,
        EmptyTitle,
    },
    input::{Input, InputState},
    label::Label,
    notification::{Notification, NotificationType},
    sidebar::{Sidebar, SidebarFooter, SidebarGroup, SidebarHeader, SidebarMenu, SidebarMenuItem},
    switch::Switch,
};
use gpui_kit::prelude::*;
use gpui_kit::{
    App, Bounds, ClipboardItem, FontWeight, Hsla, Window, WindowBounds, WindowOptions, application,
    div, init, open_window, px, size,
};

use vaultkey::config::AppConfig;
use vaultkey::models::{DailyOverview, KeyView, Overview, ProviderView, TestResult};
use vaultkey::util::{format_local, thousands};

use client::{Snapshot, api_client, load_snapshot};
use forms::{KeyForm, ProviderForm};
use prefs::UiPrefs;

const WINDOW_WIDTH: f32 = 1320.;
const WINDOW_HEIGHT: f32 = 840.;

const COL_NAME: f32 = 190.;
const COL_PROVIDER: f32 = 108.;
const COL_STATUS: f32 = 78.;
const COL_EXPIRY: f32 = 168.;
const COL_ACTIONS: f32 = 214.;

// ---------------------------------------------------------------------------
// Entry point
// ---------------------------------------------------------------------------

pub fn run_gui(config: AppConfig) -> Result<(), String> {
    let startup_prefs = UiPrefs::load(&config.data_dir);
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
                            .label("复制密钥")
                            .on_click(move |_, _, cx| {
                                cx.write_to_clipboard(ClipboardItem::new_string(secret.clone()));
                            }),
                    )
                    .child(
                        Button::new("secret-dialog-close")
                            .label("完成")
                            .on_click(|_, window, cx| window.close_dialog(cx)),
                    )
            })
    });
}

fn status_style(status: &str, p: Palette) -> (&'static str, Hsla) {
    match status {
        "active" => ("运行中", p.success),
        "exhausted" => ("预算用尽", p.warning),
        "expired" => ("已过期", p.muted_fg),
        "revoked" => ("已吊销", p.danger),
        _ => ("未知", p.muted_fg),
    }
}

fn status_pill(p: Palette, status: &str) -> impl IntoElement {
    let (label, color) = status_style(status, p);
    div()
        .px(px(9.))
        .py(px(3.))
        .rounded_full()
        .bg(p.muted)
        .text_color(color)
        .text_size(px(11.))
        .font_weight(FontWeight::MEDIUM)
        .child(label)
}

fn tag(p: Palette, text: impl Into<String>, color: Hsla) -> impl IntoElement {
    div()
        .px(px(8.))
        .py(px(2.))
        .rounded_full()
        .bg(p.muted)
        .text_color(color)
        .text_size(px(11.))
        .child(text.into())
}

fn stat_card(
    p: Palette,
    label: &'static str,
    value: String,
    hint: &'static str,
) -> impl IntoElement {
    v_flex()
        .id(format!("stat-card-{label}"))
        .flex_1()
        .min_w(px(170.))
        .gap_1()
        .p_4()
        .rounded_lg()
        .border_1()
        .border_color(p.border)
        .child(Label::new(label).text_size(px(12.)).text_color(p.muted_fg))
        .child(
            Label::new(value)
                .text_size(px(24.))
                .font_weight(FontWeight::BOLD),
        )
        .child(Label::new(hint).text_size(px(11.)).text_color(p.muted_fg))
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
    Keys,
    Providers,
    Guide,
}

// ---------------------------------------------------------------------------
// Root view state
// ---------------------------------------------------------------------------

pub(crate) struct AppRoot {
    pub(crate) config: AppConfig,
    page: Page,
    loading: bool,
    connected: bool,
    error: Option<String>,
    overview: Option<Overview>,
    providers: Vec<ProviderView>,
    keys: Vec<KeyView>,
    daily: Vec<DailyOverview>,
    busy_provider: Option<String>,
    test_result: Option<(String, TestResult)>,
    prefs: UiPrefs,
    /// Full value of the key created during this GUI session, shown in a
    /// dismissible card until the user hides it or creates another one.
    recent_secret: Option<RecentSecret>,
}

#[derive(Clone)]
struct RecentSecret {
    name: String,
    secret: String,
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
                this.apply_snapshot(result);
                cx.notify();
            });
        })
        .detach();
        Self {
            config,
            page: Page::Keys,
            loading: true,
            connected: false,
            error: None,
            overview: None,
            providers: Vec::new(),
            keys: Vec::new(),
            daily: Vec::new(),
            busy_provider: None,
            test_result: None,
            prefs,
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

    pub(crate) fn set_recent_secret(&mut self, name: String, secret: String) {
        self.recent_secret = Some(RecentSecret { name, secret });
    }

    fn apply_snapshot(&mut self, result: Result<Snapshot, String>) {
        self.loading = false;
        match result {
            Ok(snapshot) => {
                self.connected = true;
                self.error = None;
                self.overview = Some(snapshot.overview);
                self.providers = snapshot.providers;
                self.keys = snapshot.keys;
                self.daily = snapshot.daily;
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
                this.apply_snapshot(result);
                cx.notify();
            });
        })
        .detach();
    }

    // ----- Dialog openers --------------------------------------------------

    fn open_create_key_dialog(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.providers.is_empty() {
            self.page = Page::Providers;
            cx.notify();
            toast(
                window,
                NotificationType::Warning,
                "请先添加一个上游服务，再创建虚拟密钥",
                cx,
            );
            return;
        }
        let root = cx.entity();
        let providers = self.providers.clone();
        let form = cx.new(|cx| KeyForm::new(window, cx, root, providers));
        window.open_dialog(cx, move |dialog, _, _| {
            dialog.title("新建虚拟密钥").w(px(560.)).child(form.clone())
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
            "编辑上游服务"
        } else {
            "添加上游服务"
        };
        let form = cx.new(|cx| ProviderForm::new(window, cx, root, config, existing));
        window.open_dialog(cx, move |dialog, _, _| {
            dialog.title(title).w(px(620.)).child(form.clone())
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
                        format!("已复制「{name}」到剪贴板"),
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
                        format!("虚拟密钥 · {name}"),
                        "这是保存在本机的完整密钥。点击下方按钮复制，或关闭后随时在列表里再次复制。"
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
                        .label("吊销")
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
                        .label("取消")
                        .on_click(|_, window, cx| window.close_dialog(cx)),
                );
            dialog
                .title("吊销虚拟密钥？")
                .child(
                    Label::new(format!(
                        "「{name_for_confirm}」将立即失效，使用它的客户端会收到 401。此操作不可撤销。"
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
                        format!("已吊销「{name}」"),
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
                        format!(
                            "已{}上游服务「{}」",
                            if enabled { "启用" } else { "停用" },
                            updated.name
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
                                format!("「{name}」连接成功 · {} ms", test.latency_ms),
                            )
                        } else {
                            (
                                NotificationType::Error,
                                format!(
                                    "「{name}」连接失败 · {}",
                                    test.detail.clone().unwrap_or_else(|| "未知错误".into())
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
                        format!("上游 API key · {name}"),
                        "这是该上游保存的真实 API key。请勿分享；Vaultkey 转发时会自动使用它。"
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
                        .label("删除")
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
                        .label("取消")
                        .on_click(|_, window, cx| window.close_dialog(cx)),
                );
            dialog
                .title("删除上游服务？")
                .child(
                    Label::new(format!(
                        "将删除「{name_for_confirm}」及其保存的 API key。仍有虚拟密钥绑定时无法删除。"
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
                        format!("已删除上游服务「{name}」"),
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
                        .label("停止后台代理")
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
                        .label("取消")
                        .on_click(|_, window, cx| window.close_dialog(cx)),
                );
            dialog
                .title("停止后台代理？")
                .child(
                    Label::new(
                        "停止后本机代理立即下线，正在使用虚拟密钥的客户端将无法请求。关闭窗口本身不会停止代理。",
                    )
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
                    toast(
                        window,
                        NotificationType::Success,
                        "后台代理已停止；转发端口已关闭",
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

        let nav = SidebarGroup::new("工作台").child(
            SidebarMenu::new()
                .child(
                    SidebarMenuItem::new("密钥")
                        .icon(IconName::KeyRound)
                        .active(page == Page::Keys)
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.page = Page::Keys;
                            cx.notify();
                        })),
                )
                .child(
                    SidebarMenuItem::new("上游服务")
                        .icon(IconName::Server)
                        .active(page == Page::Providers)
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.page = Page::Providers;
                            cx.notify();
                        })),
                )
                .child(
                    SidebarMenuItem::new("接入与状态")
                        .icon(IconName::PlugZap)
                        .active(page == Page::Guide)
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.page = Page::Guide;
                            cx.notify();
                        })),
                ),
        );

        let header = SidebarHeader::new().child(
            h_flex()
                .gap_2()
                .items_center()
                .w_full()
                .child(
                    Icon::new(IconName::ShieldCheck)
                        .text_color(p.primary)
                        .size(px(24.)),
                )
                .child(
                    v_flex()
                        .gap(px(1.))
                        .child(
                            Label::new("Vaultkey")
                                .text_size(px(17.))
                                .font_weight(FontWeight::BOLD),
                        )
                        .child(
                            Label::new("本地 AI 密钥保险库")
                                .text_size(px(11.))
                                .text_color(p.muted_fg),
                        ),
                ),
        );

        let (icon, color, status_text) = if self.connected {
            (IconName::CircleCheck, p.success, "后台代理运行中")
        } else if self.loading {
            (IconName::LoaderCircle, p.warning, "正在启动后台代理…")
        } else {
            (IconName::CircleAlert, p.danger, "后台代理未连接")
        };

        let theme_label = if self.prefs.theme.is_dark() {
            "切换到浅色主题"
        } else {
            "切换到深色主题"
        };
        let theme_switch = Button::new("sidebar-theme-toggle")
            .small()
            .outline()
            .icon(if self.prefs.theme.is_dark() {
                IconName::Sun
            } else {
                IconName::Moon
            })
            .label(if self.prefs.theme.is_dark() {
                "浅色"
            } else {
                "深色"
            })
            .tooltip(theme_label)
            .on_click(cx.listener(|this, _, window, cx| this.toggle_theme(window, cx)));

        let footer = SidebarFooter::new().child(
            v_flex()
                .gap_2()
                .w_full()
                .child(theme_switch)
                .child(
                    h_flex()
                        .gap_2()
                        .items_center()
                        .child(Icon::new(icon).text_color(color).size(px(14.)))
                        .child(
                            Label::new(status_text)
                                .text_size(px(12.))
                                .text_color(p.foreground),
                        ),
                )
                .child(
                    Label::new(format!(
                        "转发 :{}  ·  管理 :{}",
                        self.config.proxy_port, self.config.admin_port
                    ))
                    .text_size(px(10.))
                    .text_color(p.muted_fg),
                ),
        );

        Sidebar::new("vaultkey-sidebar")
            .w(px(232.))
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
            "正在启动后台代理…"
        } else {
            "后台代理未连接"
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
                Label::new("桌面界面通过本机回环地址连接后台代理（vaultkey serve）。")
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
                Button::new("retry-daemon")
                    .primary()
                    .icon(IconName::RefreshCw)
                    .label(if self.loading {
                        "正在启动…"
                    } else {
                        "启动后台代理"
                    })
                    .loading(self.loading)
                    .disabled(self.loading)
                    .on_click(cx.listener(|this, _, _, cx| this.refresh(cx))),
            )
    }

    // ----- Keys page -------------------------------------------------------

    fn render_keys(&self, cx: &mut Context<Self>) -> gpui_kit::AnyElement {
        let p = palette(cx);
        let overview = self.overview.clone();
        let header = h_flex()
            .justify_between()
            .items_start()
            .gap_4()
            .child(
                v_flex()
                    .gap_1()
                    .child(
                        Label::new("虚拟密钥")
                            .text_size(px(26.))
                            .font_weight(FontWeight::BOLD),
                    )
                    .child(
                        Label::new(
                            "为不同用途签发独立 key：随时可复制、可设有效期与预算，也可一键吊销。",
                        )
                        .text_size(px(13.))
                        .text_color(p.muted_fg),
                    ),
            )
            .child(
                h_flex()
                    .gap_2()
                    .child(
                        Button::new("keys-refresh")
                            .ghost()
                            .icon(IconName::RefreshCw)
                            .label("刷新")
                            .loading(self.loading)
                            .disabled(self.loading)
                            .on_click(cx.listener(|this, _, _, cx| this.refresh(cx))),
                    )
                    .child(
                        Button::new("keys-new")
                            .primary()
                            .icon(IconName::Plus)
                            .label("新建密钥")
                            .on_click(cx.listener(|this, _, window, cx| {
                                this.open_create_key_dialog(window, cx)
                            })),
                    ),
            );

        let recent_card: Option<gpui_kit::AnyElement> = self.recent_secret.as_ref().map(|recent| {
            let secret_copy = recent.secret.clone();
            let name = recent.name.clone();
            v_flex()
                .gap_2()
                .w_full()
                .p_4()
                .rounded_lg()
                .border_1()
                .border_color(p.primary)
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
                                    Label::new(format!("刚刚创建 · {name}"))
                                        .id("recent-secret-title")
                                        .text_size(px(13.))
                                        .font_weight(FontWeight::SEMIBOLD),
                                )
                                .child(
                                    Label::new("完整密钥在本次运行期间保留在这里")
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
                                        .label("复制完整密钥")
                                        .on_click(cx.listener(move |_this, _, window, cx| {
                                            cx.write_to_clipboard(ClipboardItem::new_string(
                                                secret_copy.clone(),
                                            ));
                                            toast(
                                                window,
                                                NotificationType::Success,
                                                "已复制完整虚拟密钥",
                                                cx,
                                            );
                                        })),
                                )
                                .child(
                                    Button::new("recent-secret-hide")
                                        .small()
                                        .ghost()
                                        .icon(IconName::X)
                                        .label("隐藏")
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
                        .bg(p.muted)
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

        let stats = h_flex().gap_3().items_stretch().children([
            stat_card(
                p,
                "活跃密钥",
                format!("{active_count} / {key_count}"),
                "活跃 / 全部",
            )
            .into_any_element(),
            stat_card(p, "累计请求", thousands(requests), "经过本机代理的请求").into_any_element(),
            stat_card(
                p,
                "累计 Token",
                thousands(tokens),
                "按上游返回的 usage 累计",
            )
            .into_any_element(),
            stat_card(p, "上游服务", provider_count.to_string(), "已配置的上游").into_any_element(),
        ]);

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
                .h(px(150.))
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
                .h(px(150.))
                .w_full()
                .items_center()
                .justify_center()
                .child(
                    Label::new(
                        "暂无用量：让客户端通过本机代理发起请求后，这里会显示每日 token 趋势。",
                    )
                    .text_size(px(12.))
                    .text_color(p.muted_fg),
                )
                .into_any_element()
        };
        let chart_card = v_flex()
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
                        Label::new("近 14 天 Token 用量")
                            .text_size(px(13.))
                            .font_weight(FontWeight::SEMIBOLD),
                    )
                    .child(
                        Label::new(format!("合计 {} tokens", thousands(total_14d)))
                            .text_size(px(11.))
                            .text_color(p.muted_fg),
                    ),
            )
            .child(chart_body);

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
                                        .child(Icon::new(IconName::KeyRound)),
                                )
                                .title(EmptyTitle::new().child("还没有虚拟密钥"))
                                .description(EmptyDescription::new().child(
                                    "创建一个虚拟 key，用它替代上游 API key 发起请求；随时可以再复制。",
                                )),
                        )
                        .content(
                            EmptyContent::new()
                                .flex_row()
                                .justify_center()
                                .gap_2()
                                .child(
                                    Button::new("empty-new-key")
                                        .primary()
                                        .icon(IconName::Plus)
                                        .label("新建密钥")
                                        .on_click(cx.listener(|this, _, window, cx| {
                                            this.open_create_key_dialog(window, cx)
                                        })),
                                ),
                        ),
                )
                .into_any_element()
        } else {
            let header_row = h_flex()
                .gap_3()
                .items_center()
                .px(px(16.))
                .py(px(10.))
                .bg(p.muted)
                .text_size(px(11.))
                .text_color(p.muted_fg)
                .child(div().w(px(COL_NAME)).child("名称 / 前缀"))
                .child(div().w(px(COL_PROVIDER)).child("上游"))
                .child(div().w(px(COL_STATUS)).child("状态"))
                .child(div().w(px(COL_EXPIRY)).child("有效期 / 上限"))
                .child(div().flex_1().min_w(px(0.)).child("用量"))
                .child(div().w(px(COL_ACTIONS)).child("操作"));

            let rows = self.keys.iter().map(|key| {
                let id_copy = key.id.clone();
                let name_copy = key.name.clone();
                let id_view = key.id.clone();
                let name_view = key.name.clone();
                let id_revoke = key.id.clone();
                let name_revoke = key.name.clone();

                let expiry = match key.expires_at {
                    Some(ts) => format!("到期 {}", format_local(ts, "%m-%d %H:%M")),
                    None => "永久有效".to_string(),
                };
                let mut limit_bits: Vec<String> = Vec::new();
                if let Some(max) = key.limits.max_tokens_total {
                    limit_bits.push(format!("≤ {} tokens", thousands(max)));
                }
                if let Some(rpm) = key.limits.max_requests_per_min {
                    limit_bits.push(format!("≤ {rpm} 次/分"));
                }
                let limit_text = if limit_bits.is_empty() {
                    "无预算上限".to_string()
                } else {
                    limit_bits.join(" · ")
                };

                let usage_sub = format!(
                    "入 {} · 出 {} · {} 次请求",
                    thousands(key.usage.input_tokens),
                    thousands(key.usage.output_tokens),
                    thousands(key.usage.requests)
                );
                let missing_text = if key.usage.missing_usage_requests > 0 {
                    format!(
                        "{} 次请求没有 usage 数据（未计入 token）",
                        key.usage.missing_usage_requests
                    )
                } else {
                    String::new()
                };

                let copy_button = Button::new(format!("key-copy-{}", key.id))
                    .xsmall()
                    .outline()
                    .icon(IconName::Copy)
                    .label("复制")
                    .tooltip("复制完整虚拟密钥")
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.copy_key_async(id_copy.clone(), name_copy.clone(), cx);
                    }));
                let view_button = Button::new(format!("key-view-{}", key.id))
                    .xsmall()
                    .ghost()
                    .icon(IconName::Eye)
                    .label("查看")
                    .tooltip("查看完整虚拟密钥")
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.view_key_async(id_view.clone(), name_view.clone(), cx);
                    }));
                let revoke_button = Button::new(format!("key-revoke-{}", key.id))
                    .xsmall()
                    .danger()
                    .outline()
                    .label("吊销")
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
                        element.child(tag(p, "临时", p.warning))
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
                            Label::new(key.provider_name.clone())
                                .text_size(px(12.))
                                .text_color(p.foreground),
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
                .child(header_row)
                .children(rows)
                .into_any_element()
        };

        v_flex()
            .w_full()
            .p_6()
            .gap_5()
            .child(header)
            .when_some(
                self.error.clone().filter(|_| !self.connected),
                |element, message: String| element.child(inline_error(p, message)),
            )
            .when_some(recent_card, |element, card| element.child(card))
            .child(stats)
            .child(chart_card)
            .child(keys_body)
            .child(
                Label::new(
                    "只统计经过 Vaultkey 本机代理的流量。上游未返回 usage 的请求会标注为缺少用量，不按 0 混淆。",
                )
                .text_size(px(11.))
                .text_color(p.muted_fg),
            )
            .into_any_element()
    }

    // ----- Providers page --------------------------------------------------

    fn render_providers(&self, cx: &mut Context<Self>) -> gpui_kit::AnyElement {
        let p = palette(cx);
        let header = h_flex()
            .justify_between()
            .items_start()
            .gap_4()
            .child(
                v_flex()
                    .gap_1()
                    .child(
                        Label::new("上游服务")
                            .text_size(px(26.))
                            .font_weight(FontWeight::BOLD),
                    )
                    .child(
                        Label::new("保存各家模型的真实 API key，并用测试连接确认它当前可用。")
                            .text_size(px(13.))
                            .text_color(p.muted_fg),
                    ),
            )
            .child(
                h_flex()
                    .gap_2()
                    .child(
                        Button::new("providers-refresh")
                            .ghost()
                            .icon(IconName::RefreshCw)
                            .label("刷新")
                            .loading(self.loading)
                            .disabled(self.loading)
                            .on_click(cx.listener(|this, _, _, cx| this.refresh(cx))),
                    )
                    .child(
                        Button::new("providers-new")
                            .primary()
                            .icon(IconName::Plus)
                            .label("添加上游服务")
                            .on_click(cx.listener(|this, _, window, cx| {
                                this.open_provider_dialog(None, window, cx)
                            })),
                    ),
            );

        let test_panel = self.test_result.clone().map(|(name, test)| {
            let color = if test.ok { p.success } else { p.danger };
            let heading = if test.ok {
                format!("「{name}」连接成功 · {} ms", test.latency_ms)
            } else {
                format!(
                    "「{name}」连接失败 · {}",
                    test.category.clone().unwrap_or_else(|| "error".into())
                )
            };
            let raw = test.raw.clone().filter(|r| !r.trim().is_empty());
            let detail = test.detail.clone().unwrap_or_default();
            v_flex()
                .gap_2()
                .p_4()
                .rounded_lg()
                .border_1()
                .border_color(color)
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
                                        .text_size(px(13.))
                                        .font_weight(FontWeight::SEMIBOLD),
                                ),
                        )
                        .child(
                            Button::new("test-result-close")
                                .ghost()
                                .xsmall()
                                .icon(IconName::X)
                                .tooltip("关闭测试结果")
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
                            .bg(p.muted)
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
                                .title(EmptyTitle::new().child("还没有上游服务"))
                                .description(EmptyDescription::new().child(
                                    "先添加一个 DeepSeek 或 OpenAI 兼容的上游，Vaultkey 会加密保存真实 API key。",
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
                                        .label("添加上游服务")
                                        .on_click(cx.listener(|this, _, window, cx| {
                                            this.open_provider_dialog(None, window, cx)
                                        })),
                                ),
                        ),
                )
                .into_any_element()
        } else {
            let cards = self.providers.iter().map(|provider| {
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
                        "已启用"
                    } else {
                        "已停用"
                    })
                    .on_change(cx.listener(move |this, checked, _, cx| {
                        this.set_provider_enabled(id_switch.clone(), *checked, cx);
                    }));

                let mut facts: Vec<gpui_kit::AnyElement> = vec![
                    Label::new(format!("API key：{}", provider.key_hint))
                        .text_size(px(11.))
                        .text_color(p.muted_fg)
                        .into_any_element(),
                    Label::new(match provider.default_model.as_deref() {
                        Some(model) => format!("默认模型：{model}"),
                        None => "默认模型：未设置".to_string(),
                    })
                    .text_size(px(11.))
                    .text_color(p.muted_fg)
                    .into_any_element(),
                ];
                if !provider.extra_headers.is_empty() {
                    facts.push(
                        Label::new(format!(
                            "附加请求头：{}",
                            provider
                                .extra_headers
                                .keys()
                                .cloned()
                                .collect::<Vec<_>>()
                                .join("、")
                        ))
                        .text_size(px(11.))
                        .text_color(p.muted_fg)
                        .into_any_element(),
                    );
                }
                if !provider.inject_stream_usage {
                    facts.push(tag(p, "流式不注入 usage", p.warning).into_any_element());
                }

                v_flex()
                    .id(format!("provider-card-{}", provider.id))
                    .gap_2()
                    .p_4()
                    .rounded_lg()
                    .border_1()
                    .border_color(p.border)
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
                                    .flex_wrap()
                                    .flex_1()
                                    .min_w(px(0.))
                                    .child(
                                        Label::new(provider.name.clone())
                                            .text_size(px(15.))
                                            .font_weight(FontWeight::SEMIBOLD),
                                    )
                                    .child(tag(
                                        p,
                                        vaultkey::models::provider_kind_label(&provider.kind),
                                        p.primary,
                                    ))
                                    .when(!provider.enabled, |element| {
                                        element.child(tag(p, "已停用", p.muted_fg))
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
                                    .label("查看密钥")
                                    .tooltip("查看保存的上游 API key")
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
                                        "测试中…"
                                    } else {
                                        "测试连接"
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
                                    .label("编辑")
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
                                    .outline()
                                    .icon(IconName::Trash)
                                    .label("删除")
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

            v_flex().gap_3().w_full().children(cards).into_any_element()
        };

        v_flex()
            .w_full()
            .p_6()
            .gap_5()
            .child(header)
            .child(
                h_flex()
                    .gap_2()
                    .items_center()
                    .p_3()
                    .rounded_lg()
                    .bg(p.muted)
                    .child(Icon::new(IconName::ShieldCheck).text_color(p.success).size(px(15.)))
                    .child(
                        Label::new(
                            "上游 API key 以 ChaCha20-Poly1305 加密保存，主密钥由系统凭据保护；列表只显示尾号，需要时可点「查看密钥」查看并复制。",
                        )
                        .text_size(px(12.))
                        .text_color(p.foreground),
                    ),
            )
            .when_some(
                self.error.clone().filter(|_| !self.connected),
                |element, message: String| element.child(inline_error(p, message)),
            )
            .when_some(test_panel, |element, panel| element.child(panel))
            .child(providers_body)
            .child(
                Label::new(
                    "Base URL 请填写到版本前缀（例如 https://api.deepseek.com/v1）。测试会优先请求 /models，失败时以默认模型发一条 max_tokens=1 的最小 Chat 请求。",
                )
                .text_size(px(11.))
                .text_color(p.muted_fg),
            )
            .into_any_element()
    }

    // ----- Guide / status page --------------------------------------------

    fn render_guide(&self, cx: &mut Context<Self>) -> gpui_kit::AnyElement {
        let p = palette(cx);
        let overview = self.overview.clone();
        let proxy_base = format!("{}/v1", self.config.proxy_url());
        let curl_example = format!(
            "curl {proxy_base}/chat/completions \\\n  -H \"Authorization: Bearer vk_…\" \\\n  -H \"Content-Type: application/json\" \\\n  -d '{{\"model\":\"deepseek-chat\",\"messages\":[{{\"role\":\"user\",\"content\":\"你好\"}}]}}'"
        );

        let header = v_flex()
            .gap_1()
            .child(
                Label::new("接入与状态")
                    .text_size(px(26.))
                    .font_weight(FontWeight::BOLD),
            )
            .child(
                Label::new(
                    "把任何 OpenAI 兼容客户端的 Base URL 指向本机，用虚拟密钥替代真实 API key。",
                )
                .text_size(px(13.))
                .text_color(p.muted_fg),
            );

        let copy_base = proxy_base.clone();
        let copy_curl = curl_example.clone();

        let connect_card = v_flex()
            .gap_3()
            .p_4()
            .rounded_lg()
            .border_1()
            .border_color(p.border)
            .w_full()
            .child(
                Label::new("1 · 代理地址")
                    .text_size(px(12.))
                    .text_color(p.muted_fg),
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
                            .py(px(9.))
                            .rounded_md()
                            .bg(p.muted)
                            .child(
                                Label::new(proxy_base.clone())
                                    .text_size(px(13.))
                                    .font_family("Consolas"),
                            ),
                    )
                    .child(
                        Button::new("copy-base-url")
                            .outline()
                            .icon(IconName::Copy)
                            .label("复制 Base URL")
                            .on_click(cx.listener(move |_this, _, window, cx| {
                                cx.write_to_clipboard(ClipboardItem::new_string(
                                    copy_base.clone(),
                                ));
                                toast(
                                    window,
                                    NotificationType::Success,
                                    "Base URL 已复制到剪贴板",
                                    cx,
                                );
                            })),
                    ),
            )
            .child(
                Label::new("API Key 一栏填写在「密钥」页创建的虚拟密钥（vk_ 开头）。真实上游 key 只保存在 Vaultkey 里，客户端永远看不到。")
                    .text_size(px(12.))
                    .text_color(p.muted_fg),
            )
            .child(
                Label::new("2 · 调用示例")
                    .text_size(px(12.))
                    .text_color(p.muted_fg),
            )
            .child(
                h_flex()
                    .items_start()
                    .gap_2()
                    .child(
                        div()
                            .flex_1()
                            .min_w(px(0.))
                            .id("curl-example")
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
                        Button::new("copy-curl")
                            .ghost()
                            .small()
                            .icon(IconName::Copy)
                            .label("复制")
                            .on_click(cx.listener(move |_this, _, window, cx| {
                                cx.write_to_clipboard(ClipboardItem::new_string(
                                    copy_curl.clone(),
                                ));
                                toast(
                                    window,
                                    NotificationType::Success,
                                    "调用示例已复制到剪贴板",
                                    cx,
                                );
                            })),
                    ),
            )
            .child(
                Label::new("当前版本支持 POST /v1/chat/completions（流式与非流式）以及 GET /v1/models 透传；Anthropic / Gemini 原生协议暂不在此范围。")
                    .text_size(px(11.))
                    .text_color(p.muted_fg),
            );

        let protection_label = overview
            .as_ref()
            .map(|o| match o.key_protection.as_str() {
                "windows-dpapi" => "Windows DPAPI（绑定当前用户）".to_string(),
                "file-0600" => "本地主密钥文件（0600，降级模式）".to_string(),
                "memory" => "仅内存（测试）".to_string(),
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
                .justify_between()
                .gap_4()
                .items_start()
                .child(Label::new(label).text_size(px(12.)).text_color(p.muted_fg))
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
            .gap_3()
            .p_4()
            .rounded_lg()
            .border_1()
            .border_color(p.border)
            .w_full()
            .child(
                Label::new("3 · 后台状态")
                    .text_size(px(12.))
                    .text_color(p.muted_fg),
            )
            .child(status_row(
                "运行状态",
                if self.connected {
                    "运行中".to_string()
                } else {
                    "未连接".to_string()
                },
            ))
            .child(status_row("转发端口", self.config.proxy_url()))
            .child(status_row("管理 API", self.config.admin_api_url()))
            .child(status_row("主密钥保护", protection_label))
            .child(status_row("后台启动时间", started))
            .child(status_row("数据目录", data_dir))
            .child(status_row("版本", version))
            .child(
                Label::new(
                    "关闭本窗口后后台代理继续运行，已接入的客户端不会中断。如需停止转发，请点击下方按钮。",
                )
                .text_size(px(12.))
                .text_color(p.muted_fg),
            )
            .child(
                h_flex()
                    .justify_end()
                    .gap_2()
                    .child(
                        Button::new("stop-daemon")
                            .danger()
                            .outline()
                            .icon(IconName::Power)
                            .label("停止后台代理")
                            .on_click(cx.listener(|this, _, window, cx| {
                                this.confirm_stop_daemon(window, cx)
                            })),
                    ),
            );

        v_flex()
            .w_full()
            .p_6()
            .gap_5()
            .child(header)
            .child(connect_card)
            .child(status_card)
            .into_any_element()
    }
}
