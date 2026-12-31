//! Dialog forms for creating virtual keys and configuring upstream providers.
//! Built entirely from GPUI Kit controls (Input, Button, Switch, Label, Icon).

use std::collections::BTreeMap;

use chrono::{Local, LocalResult, NaiveDate, NaiveDateTime, TimeZone};
use gpui_kit::assets::IconName;
use gpui_kit::base::{Disableable as _, h_flex, v_flex};
use gpui_kit::component::checkbox::Checkbox;
use gpui_kit::component::input::{Input, InputContentType, InputEvent, InputState};
use gpui_kit::component::label::Label;
use gpui_kit::component::notification::NotificationType;
use gpui_kit::component::scroll::ScrollableElement as _;
use gpui_kit::component::switch::Switch;
use gpui_kit::component::{
    Icon, Sizable as _, WindowExt as _,
    button::{Button, ButtonVariants as _},
};
use gpui_kit::prelude::*;
use gpui_kit::{App, ClipboardItem, Entity, FontWeight, Window, div, px};

use serde_json::Value;
use vaultkey::config::AppConfig;
use vaultkey::models::{
    CreateKeyRequest, CreateProviderRequest, KeyView, ProviderModelsRequest, ProviderView,
    UpdateKeyRequest, UpdateProviderRequest,
};
use vaultkey::util::{format_local, now_secs, thousands};

use super::client::api_client;
use super::i18n::{tr, tr_string};
use super::{AppRoot, Palette, open_secret_dialog, palette, provider_kind_display, toast};

fn labeled(p: Palette, label: &'static str, control: impl IntoElement) -> impl IntoElement {
    v_flex()
        .id(format!("form-field-{label}"))
        .gap_1()
        .w_full()
        .child(Label::new(label).text_size(px(12.)).text_color(p.muted_fg))
        .child(control)
}

fn error_box(p: Palette, message: &str) -> impl IntoElement {
    h_flex()
        .items_start()
        .gap_2()
        .p_3()
        .rounded_md()
        .border_1()
        .border_color(p.danger)
        .child(
            Icon::new(IconName::CircleAlert)
                .text_color(p.danger)
                .size(px(14.)),
        )
        .child(
            div().flex_1().child(
                Label::new(message.to_string())
                    .text_size(px(12.))
                    .text_color(p.danger),
            ),
        )
}

fn hint(p: Palette, text: impl Into<String>) -> impl IntoElement {
    let text = text.into();
    Label::new(text.clone())
        .id(format!("form-hint-{text}"))
        .text_size(px(11.))
        .text_color(p.muted_fg)
}

fn normalize_custom_model(raw: &str) -> Result<String, String> {
    let model = raw.trim();
    if model.is_empty() {
        return Err(tr("请填写模型 ID", "Enter a model ID").into());
    }
    if model.chars().count() > 200 || model.chars().any(|c| c.is_whitespace() || c == '\0') {
        return Err(tr(
            "模型 ID 不能包含空白字符，且最多 200 个字符",
            "A model ID cannot contain whitespace and must be at most 200 characters",
        )
        .into());
    }
    Ok(model.to_string())
}

fn parse_extra_headers(raw: &str) -> Result<BTreeMap<String, String>, String> {
    if raw.trim().is_empty() {
        return Ok(BTreeMap::new());
    }
    match serde_json::from_str::<Value>(raw.trim()) {
        Ok(Value::Object(map)) => {
            let mut out = BTreeMap::new();
            for (key, value) in map {
                match value {
                    Value::String(text) => {
                        out.insert(key, text);
                    }
                    _ => {
                        return Err(tr(
                            "附加请求头必须是 JSON 对象，且每个值都是字符串",
                            "Extra headers must be a JSON object with string values",
                        )
                        .into());
                    }
                }
            }
            Ok(out)
        }
        _ => Err(tr(
            "附加请求头需要是 JSON 对象，例如 {\"x-opencode-session\":\"…\"}",
            "Extra headers must be a JSON object, e.g. {\"x-opencode-session\":\"…\"}",
        )
        .into()),
    }
}

// ---------------------------------------------------------------------------
// Virtual key creation form
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ExpiryPreset {
    Hours24,
    Days7,
    Days30,
    Custom,
    Never,
}

impl ExpiryPreset {
    const ALL: [ExpiryPreset; 5] = [
        ExpiryPreset::Hours24,
        ExpiryPreset::Days7,
        ExpiryPreset::Days30,
        ExpiryPreset::Custom,
        ExpiryPreset::Never,
    ];

    fn label(self) -> &'static str {
        match self {
            ExpiryPreset::Hours24 => tr("24 小时", "24 hours"),
            ExpiryPreset::Days7 => tr("7 天", "7 days"),
            ExpiryPreset::Days30 => tr("30 天", "30 days"),
            ExpiryPreset::Custom => tr("自定义", "Custom"),
            ExpiryPreset::Never => tr("永不过期", "Never"),
        }
    }

    fn duration(self) -> Option<i64> {
        match self {
            ExpiryPreset::Hours24 => Some(24 * 3600),
            ExpiryPreset::Days7 => Some(7 * 24 * 3600),
            ExpiryPreset::Days30 => Some(30 * 24 * 3600),
            ExpiryPreset::Custom | ExpiryPreset::Never => None,
        }
    }

    fn expires_at(self, now: i64) -> Option<i64> {
        self.duration().map(|seconds| now + seconds)
    }

    /// A 24-hour key is the "危险场景" preset: it must be used within an hour.
    fn activation_window(self) -> Option<i64> {
        match self {
            ExpiryPreset::Hours24 => Some(3600),
            _ => None,
        }
    }

    fn temporary(self) -> bool {
        self != ExpiryPreset::Never
    }

    fn hint(self) -> &'static str {
        match self {
            ExpiryPreset::Hours24 => tr(
                "临时密钥：24 小时后自动失效，且需在创建后 1 小时内首次使用。",
                "Temporary key: expires after 24 hours and must be first used within 1 hour of creation.",
            ),
            ExpiryPreset::Days7 => tr("7 天后自动失效。", "Expires automatically after 7 days."),
            ExpiryPreset::Days30 => tr("30 天后自动失效。", "Expires automatically after 30 days."),
            ExpiryPreset::Custom => tr(
                "填写本地时间，例如 2026-12-31 23:59；只填日期时按当天 23:59:59 处理。",
                "Enter a local time, e.g. 2026-12-31 23:59; a date alone means 23:59:59 on that day.",
            ),
            ExpiryPreset::Never => tr(
                "不会自动过期；仍可随时手动吊销。",
                "Does not expire automatically; you can still revoke it at any time.",
            ),
        }
    }
}

/// Parse a user-entered local expiry time into a Unix timestamp.
/// Accepts `YYYY-MM-DD HH:MM[:SS]`, `YYYY/MM/DD HH:MM`, or a bare date
/// (interpreted as 23:59:59 local time on that day).
fn parse_custom_expiry(raw: &str) -> Result<i64, String> {
    let normalized = raw.trim().replace(['/', '.'], "-");
    if normalized.is_empty() {
        return Err(tr(
            "请填写自定义过期时间，例如 2026-12-31 23:59",
            "Enter a custom expiry time, e.g. 2026-12-31 23:59",
        )
        .into());
    }
    let naive = if let Ok(dt) = NaiveDateTime::parse_from_str(&normalized, "%Y-%m-%d %H:%M") {
        dt
    } else if let Ok(dt) = NaiveDateTime::parse_from_str(&normalized, "%Y-%m-%d %H:%M:%S") {
        dt
    } else if let Ok(date) = NaiveDate::parse_from_str(&normalized, "%Y-%m-%d") {
        match date.and_hms_opt(23, 59, 59) {
            Some(dt) => dt,
            None => return Err(tr("自定义过期时间无效", "Invalid custom expiry time").into()),
        }
    } else {
        return Err(tr(
            "自定义过期时间格式应为 YYYY-MM-DD HH:MM，例如 2026-12-31 23:59",
            "Custom expiry must use YYYY-MM-DD HH:MM, e.g. 2026-12-31 23:59",
        )
        .into());
    };
    match Local.from_local_datetime(&naive) {
        LocalResult::Single(dt) => Ok(dt.timestamp()),
        LocalResult::Ambiguous(first, _) => Ok(first.timestamp()),
        LocalResult::None => Err(tr(
            "该本地时间不存在（可能处于夏令时切换），请换一个时间",
            "That local time does not exist (perhaps a daylight-saving transition); pick another time",
        )
        .into()),
    }
}

pub(super) struct KeyForm {
    root: Entity<AppRoot>,
    providers: Vec<ProviderView>,
    selected_provider: Option<String>,
    selected_models: Vec<String>,
    name: Entity<InputState>,
    max_tokens: Entity<InputState>,
    max_rpm: Entity<InputState>,
    expiry_at: Entity<InputState>,
    expiry_preset: ExpiryPreset,
    error: Option<String>,
    submitting: bool,
}

impl KeyForm {
    pub(super) fn new(
        window: &mut Window,
        cx: &mut Context<Self>,
        root: Entity<AppRoot>,
        providers: Vec<ProviderView>,
    ) -> Self {
        let name = cx.new(|cx| {
            InputState::new(window, cx).placeholder(tr(
                "名称，例如：ci-runner / 临时演示",
                "Name, e.g. ci-runner / demo key",
            ))
        });
        let max_tokens = cx.new(|cx| {
            InputState::new(window, cx).placeholder(tr("留空 = 不限", "Empty = no limit"))
        });
        let max_rpm = cx.new(|cx| {
            InputState::new(window, cx).placeholder(tr("留空 = 不限", "Empty = no limit"))
        });
        let default_custom = format_local(now_secs() + 24 * 3600, "%Y-%m-%d %H:%M");
        let expiry_at = cx.new(|cx| {
            InputState::new(window, cx)
                .placeholder(tr("例如 2026-12-31 23:59", "e.g. 2026-12-31 23:59"))
                .default_value(default_custom)
        });
        let selected_provider = providers.first().map(|p| p.id.clone());
        let selected_models = providers
            .first()
            .map(|p| p.allowed_models.clone())
            .unwrap_or_default();
        Self {
            root,
            providers,
            selected_provider,
            selected_models,
            name,
            max_tokens,
            max_rpm,
            expiry_at,
            expiry_preset: ExpiryPreset::Never,
            error: None,
            submitting: false,
        }
    }

    fn submit(&mut self, _window: &mut Window, cx: &mut Context<Self>) {
        if self.submitting {
            return;
        }
        let name = self.name.read(cx).value().trim().to_string();
        let Some(provider_id) = self.selected_provider.clone() else {
            self.error = Some(
                tr(
                    "请选择这个密钥要使用的上游服务",
                    "Choose an upstream service for this key",
                )
                .into(),
            );
            cx.notify();
            return;
        };
        let Some(provider) = self.providers.iter().find(|p| p.id == provider_id) else {
            self.error = Some(
                tr(
                    "所选上游服务已不存在，请关闭后重试",
                    "The selected upstream no longer exists; close and try again",
                )
                .into(),
            );
            cx.notify();
            return;
        };
        if provider.allowed_models.is_empty() {
            self.error = Some(
                tr(
                    "该上游尚未配置允许模型，请先到「上游服务」编辑并填写允许模型",
                    "This upstream has no allowed models yet; edit it under Upstreams and add allowed models first",
                )
                .into(),
            );
            cx.notify();
            return;
        }
        let selected_models: Vec<String> = self
            .selected_models
            .iter()
            .filter(|model| provider.allowed_models.contains(model))
            .cloned()
            .collect();
        if selected_models.is_empty() {
            self.error = Some(
                tr(
                    "请至少勾选一个这个密钥可以使用的模型",
                    "Select at least one model this key may use",
                )
                .into(),
            );
            cx.notify();
            return;
        }
        if name.is_empty() {
            self.error = Some(tr("请填写密钥名称", "Enter a name for the key").into());
            cx.notify();
            return;
        }
        let parse_limit = |raw: String, label: &str| -> Result<Option<i64>, String> {
            let raw = raw.trim();
            if raw.is_empty() {
                return Ok(None);
            }
            match raw.parse::<i64>() {
                Ok(value) if value > 0 => Ok(Some(value)),
                _ => Err(tr_string(
                    format!("{label}需要是正整数，留空表示不限"),
                    format!("{label} must be a positive integer, or leave empty for no limit"),
                )),
            }
        };
        let max_tokens = match parse_limit(
            self.max_tokens.read(cx).value().to_string(),
            tr("Token 上限", "Token limit"),
        ) {
            Ok(value) => value,
            Err(message) => {
                self.error = Some(message);
                cx.notify();
                return;
            }
        };
        let max_rpm = match parse_limit(
            self.max_rpm.read(cx).value().to_string(),
            tr("每分钟请求上限", "Requests-per-minute limit"),
        ) {
            Ok(value) => value,
            Err(message) => {
                self.error = Some(message);
                cx.notify();
                return;
            }
        };

        let now = now_secs();
        let preset = self.expiry_preset;
        let expires_at = if preset == ExpiryPreset::Custom {
            let raw = self.expiry_at.read(cx).value().trim().to_string();
            match parse_custom_expiry(&raw) {
                Ok(timestamp) if timestamp > now => Some(timestamp),
                Ok(_) => {
                    self.error = Some(
                        tr(
                            "自定义过期时间必须晚于当前时间",
                            "The custom expiry time must be in the future",
                        )
                        .into(),
                    );
                    cx.notify();
                    return;
                }
                Err(message) => {
                    self.error = Some(message);
                    cx.notify();
                    return;
                }
            }
        } else {
            preset.expires_at(now)
        };
        let request = CreateKeyRequest {
            name,
            provider_id,
            expires_at,
            activation_window_seconds: preset.activation_window(),
            max_tokens_total: max_tokens,
            max_requests_per_min: max_rpm,
            allowed_models: selected_models,
            temporary: preset.temporary(),
        };

        let config = self.root.read(cx).config.clone();
        self.error = None;
        self.submitting = true;
        cx.notify();

        let task = cx.background_executor().spawn(async move {
            let client = api_client(&config)?;
            client.create_key(&request)
        });
        cx.spawn(async move |weak, cx| {
            let result = task.await;
            let _ = weak.update_in(cx, |this, window, cx| {
                this.submitting = false;
                match result {
                    Ok(response) => {
                        let secret = response.secret.clone();
                        cx.write_to_clipboard(ClipboardItem::new_string(secret.clone()));
                        window.close_dialog(cx);
                        toast(
                            window,
                            NotificationType::Success,
                            tr(
                                "虚拟密钥已创建并复制到剪贴板",
                                "Virtual key created and copied to clipboard",
                            ),
                            cx,
                        );
                        let root = this.root.clone();
                        let key_name = response.key.name.clone();
                        let recent_name = key_name.clone();
                        let recent_secret = secret.clone();
                        root.update(cx, |root, cx| {
                            root.set_recent_secret(recent_name, recent_secret);
                            root.refresh(cx);
                        });
                        open_secret_dialog(
                            window,
                            cx,
                            secret,
                            tr_string(
                                format!("虚拟密钥已创建 · {key_name}"),
                                format!("Virtual key created · {key_name}"),
                            ),
                            tr(
                                "完整密钥已复制到剪贴板。下一步：复制 Base URL，把 Base URL 和虚拟密钥填入客户端；关闭后仍可在「密钥」页再次复制密钥。",
                                "The full key has been copied to your clipboard. Next: copy the Base URL and enter both into your client; after closing, you can copy the key again from the Keys page.",
                            )
                            .to_string(),
                        );
                    }
                    Err(message) => {
                        this.error = Some(message);
                        cx.notify();
                    }
                }
            });
        })
        .detach();
    }
}

impl Render for KeyForm {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let p = palette(cx);
        let selected_provider = self.selected_provider.clone();
        let selected_provider_models = self
            .providers
            .iter()
            .find(|provider| selected_provider.as_deref() == Some(provider.id.as_str()))
            .map(|provider| provider.allowed_models.clone())
            .unwrap_or_default();
        let model_checkboxes: Vec<_> = selected_provider_models
            .iter()
            .map(|model| {
                let model = model.clone();
                let model_for_change = model.clone();
                Checkbox::new(format!("key-model-{model}"))
                    .small()
                    .checked(self.selected_models.contains(&model))
                    .label(model)
                    .on_change(cx.listener(move |this, checked, _, cx| {
                        if *checked {
                            if !this.selected_models.contains(&model_for_change) {
                                this.selected_models.push(model_for_change.clone());
                            }
                        } else {
                            this.selected_models
                                .retain(|item| item != &model_for_change);
                        }
                        this.error = None;
                        cx.notify();
                    }))
            })
            .collect();

        let provider_buttons = self
            .providers
            .iter()
            .map(|provider| {
                let is_selected = selected_provider.as_deref() == Some(provider.id.as_str());
                let id = provider.id.clone();
                let allowed_models = provider.allowed_models.clone();
                let button = Button::new(format!("key-provider-{}", provider.id))
                    .small()
                    .label(provider.name.clone());
                let button = if is_selected {
                    button.primary()
                } else {
                    button.outline()
                };
                button.on_click(cx.listener(move |this, _, _, cx| {
                    this.selected_provider = Some(id.clone());
                    this.selected_models = allowed_models.clone();
                    this.error = None;
                    cx.notify();
                }))
            })
            .collect::<Vec<_>>();

        let expiry_buttons = ExpiryPreset::ALL
            .iter()
            .map(|preset| {
                let preset = *preset;
                let is_selected = self.expiry_preset == preset;
                let button = Button::new(format!("key-expiry-{:?}", preset))
                    .small()
                    .label(preset.label());
                let button = if is_selected {
                    button.primary()
                } else {
                    button.outline()
                };
                button.on_click(cx.listener(move |this, _, _, cx| {
                    this.expiry_preset = preset;
                    cx.notify();
                }))
            })
            .collect::<Vec<_>>();

        v_flex()
            .gap_4()
            .w_full()
            .child(labeled(p, tr("名称", "Name"), Input::new(&self.name)))
            .child(
                v_flex()
                    .gap_2()
                    .w_full()
                    .child(
                        Label::new(tr("上游服务", "Upstream service"))
                            .text_size(px(12.))
                            .text_color(p.muted_fg),
                    )
                    .child(h_flex().gap_2().flex_wrap().children(provider_buttons)),
            )
            .child(
                v_flex()
                    .gap_2()
                    .w_full()
                    .child(
                        Label::new(tr("允许使用的模型", "Allowed models"))
                            .text_size(px(12.))
                            .text_color(p.muted_fg),
                    )
                    .when(selected_provider_models.is_empty(), |element| {
                        element.child(
                            Label::new(tr(
                                "该上游尚未配置允许模型；请先到「上游服务」编辑它并填写允许模型。",
                                "This upstream has no allowed models yet; edit it under Upstreams and add allowed models first.",
                            ))
                            .text_size(px(11.))
                            .text_color(p.warning),
                        )
                    })
                    .when(!selected_provider_models.is_empty(), |element| {
                        element.child(
                            h_flex()
                                .gap_3()
                                .items_center()
                                .flex_wrap()
                                .children(model_checkboxes),
                        )
                    })
                    .child(hint(
                        p,
                        tr(
                            "下游请求的 model 必须同时在上游允许列表和这里勾选的模型里；全部不选时该密钥不能调用任何模型。",
                            "The request model must be in both the upstream allowlist and the models checked here; with none checked this key cannot call any model.",
                        ),
                    )),
            )
            .child(
                v_flex()
                    .gap_2()
                    .w_full()
                    .child(
                        Label::new(tr("有效期", "Expiry"))
                            .text_size(px(12.))
                            .text_color(p.muted_fg),
                    )
                    .child(h_flex().gap_2().flex_wrap().children(expiry_buttons))
                    .when(self.expiry_preset == ExpiryPreset::Custom, |element| {
                        element.child(labeled(
                            p,
                            tr(
                                "自定义过期时间（本地时间）",
                                "Custom expiry (local time)",
                            ),
                            Input::new(&self.expiry_at),
                        ))
                    })
                    .child(hint(p, self.expiry_preset.hint())),
            )
            .child(
                h_flex()
                    .gap_3()
                    .w_full()
                    .items_start()
                    .child(div().flex_1().min_w(px(0.)).child(labeled(
                        p,
                        tr("Token 上限（可选）", "Token limit (optional)"),
                        Input::new(&self.max_tokens),
                    )))
                    .child(div().flex_1().min_w(px(0.)).child(labeled(
                        p,
                        tr(
                            "每分钟请求上限（可选）",
                            "Requests per minute (optional)",
                        ),
                        Input::new(&self.max_rpm),
                    ))),
            )
            .child(hint(
                p,
                tr(
                    "Token 上限按上游返回的 usage 事后累计；多个并发请求可能让实际用量略微超过上限。",
                    "The token limit is enforced from upstream usage after each request; concurrent requests or large generations may push actual usage slightly past the limit.",
                ),
            ))
            .when_some(self.error.clone(), |element, message: String| {
                element.child(error_box(p, message.as_str()))
            })
            .child(
                h_flex()
                    .justify_end()
                    .gap_2()
                    .child(
                        Button::new("key-form-cancel")
                            .label(tr("取消", "Cancel"))
                            .on_click(|_, window, cx| window.close_dialog(cx)),
                    )
                    .child(
                        Button::new("key-form-submit")
                            .primary()
                            .label(if self.submitting {
                                tr("创建中…", "Creating…")
                            } else {
                                tr("创建并复制", "Create & copy")
                            })
                            .loading(self.submitting)
                            .disabled(self.submitting)
                            .on_click(cx.listener(|this, _, window, cx| this.submit(window, cx))),
                    ),
            )
    }
}

// ---------------------------------------------------------------------------
// Virtual key edit form (name, expiry, limits, and rotation)
// ---------------------------------------------------------------------------

pub(super) struct KeyEditForm {
    root: Entity<AppRoot>,
    key_id: String,
    provider_name: String,
    provider_allowed_models: Vec<String>,
    selected_models: Vec<String>,
    used_tokens: i64,
    name: Entity<InputState>,
    max_tokens: Entity<InputState>,
    max_rpm: Entity<InputState>,
    expires_at: Entity<InputState>,
    error: Option<String>,
    submitting: bool,
    rotating: bool,
    confirm_rotate: bool,
}

impl KeyEditForm {
    pub(super) fn new(
        window: &mut Window,
        cx: &mut Context<Self>,
        root: Entity<AppRoot>,
        key: KeyView,
        provider_allowed_models: Vec<String>,
    ) -> Self {
        let selected_models = key
            .allowed_models
            .iter()
            .filter(|model| provider_allowed_models.contains(model))
            .cloned()
            .collect();
        let name_default = key.name.clone();
        let name = cx.new(|cx| InputState::new(window, cx).default_value(name_default));
        let token_default = key
            .limits
            .max_tokens_total
            .map(|value| value.to_string())
            .unwrap_or_default();
        let max_tokens = cx.new(|cx| {
            InputState::new(window, cx)
                .placeholder(tr("留空 = 不限", "Empty = no limit"))
                .default_value(token_default)
        });
        let rpm_default = key
            .limits
            .max_requests_per_min
            .map(|value| value.to_string())
            .unwrap_or_default();
        let max_rpm = cx.new(|cx| {
            InputState::new(window, cx)
                .placeholder(tr("留空 = 不限", "Empty = no limit"))
                .default_value(rpm_default)
        });
        let expiry_default = key
            .expires_at
            .map(|ts| format_local(ts, "%Y-%m-%d %H:%M"))
            .unwrap_or_default();
        let expires_at = cx.new(|cx| {
            InputState::new(window, cx)
                .placeholder(tr("留空 = 永不过期", "Leave empty = never expires"))
                .default_value(expiry_default)
        });
        Self {
            root,
            key_id: key.id,
            provider_name: key.provider_name,
            provider_allowed_models,
            selected_models,
            used_tokens: key.usage.total_tokens,
            name,
            max_tokens,
            max_rpm,
            expires_at,
            error: None,
            submitting: false,
            rotating: false,
            confirm_rotate: false,
        }
    }

    fn submit(&mut self, _window: &mut Window, cx: &mut Context<Self>) {
        if self.submitting || self.rotating {
            return;
        }
        let name = self.name.read(cx).value().trim().to_string();
        if name.is_empty() {
            self.error = Some(tr("请填写密钥名称", "Enter a name for the key").into());
            cx.notify();
            return;
        }
        let parse_limit = |raw: String, label: &str| -> Result<Option<i64>, String> {
            let raw = raw.trim();
            if raw.is_empty() {
                return Ok(None);
            }
            match raw.parse::<i64>() {
                Ok(value) if value > 0 => Ok(Some(value)),
                _ => Err(tr_string(
                    format!("{label}需要是正整数，留空表示不限"),
                    format!("{label} must be a positive integer, or leave empty for no limit"),
                )),
            }
        };
        let max_tokens = match parse_limit(
            self.max_tokens.read(cx).value().to_string(),
            tr("Token 上限", "Token limit"),
        ) {
            Ok(value) => value,
            Err(message) => {
                self.error = Some(message);
                cx.notify();
                return;
            }
        };
        let max_rpm = match parse_limit(
            self.max_rpm.read(cx).value().to_string(),
            tr("每分钟请求上限", "Requests-per-minute limit"),
        ) {
            Ok(value) => value,
            Err(message) => {
                self.error = Some(message);
                cx.notify();
                return;
            }
        };
        let raw_expiry = self.expires_at.read(cx).value().trim().to_string();
        let expires_at = if raw_expiry.is_empty() {
            None
        } else {
            let now = now_secs();
            match parse_custom_expiry(&raw_expiry) {
                Ok(timestamp) if timestamp > now => Some(timestamp),
                Ok(_) => {
                    self.error = Some(
                        tr(
                            "到期时间必须晚于当前时间；不想设置到期时间请留空",
                            "The expiry must be in the future; leave it empty to remove the expiry",
                        )
                        .into(),
                    );
                    cx.notify();
                    return;
                }
                Err(message) => {
                    self.error = Some(message);
                    cx.notify();
                    return;
                }
            }
        };
        let request = UpdateKeyRequest {
            name,
            expires_at,
            max_tokens_total: max_tokens,
            max_requests_per_min: max_rpm,
            allowed_models: Some(self.selected_models.clone()),
        };
        let config = self.root.read(cx).config.clone();
        let id = self.key_id.clone();
        self.error = None;
        self.confirm_rotate = false;
        self.submitting = true;
        cx.notify();
        let task = cx.background_executor().spawn(async move {
            let client = api_client(&config)?;
            client.update_key(&id, &request)
        });
        cx.spawn(async move |weak, cx| {
            let result = task.await;
            let _ = weak.update_in(cx, |this, window, cx| {
                this.submitting = false;
                match result {
                    Ok(key) => {
                        window.close_dialog(cx);
                        toast(
                            window,
                            NotificationType::Success,
                            tr_string(
                                format!("已保存「{}」的设置", key.name),
                                format!("Saved settings for “{}”", key.name),
                            ),
                            cx,
                        );
                        let root = this.root.clone();
                        root.update(cx, |root, cx| root.refresh(cx));
                    }
                    Err(message) => {
                        this.error = Some(message);
                        cx.notify();
                    }
                }
            });
        })
        .detach();
    }

    fn rotate_now(&mut self, cx: &mut Context<Self>) {
        if self.submitting || self.rotating {
            return;
        }
        let config = self.root.read(cx).config.clone();
        let id = self.key_id.clone();
        self.error = None;
        self.confirm_rotate = false;
        self.rotating = true;
        cx.notify();
        let task = cx.background_executor().spawn(async move {
            let client = api_client(&config)?;
            client.rotate_key(&id)
        });
        cx.spawn(async move |weak, cx| {
            let result = task.await;
            let _ = weak.update_in(cx, |this, window, cx| {
                this.rotating = false;
                match result {
                    Ok(response) => {
                        let secret = response.secret.clone();
                        cx.write_to_clipboard(ClipboardItem::new_string(secret.clone()));
                        window.close_dialog(cx);
                        toast(
                            window,
                            NotificationType::Success,
                            tr(
                                "虚拟密钥已轮换；新密钥已复制到剪贴板",
                                "Virtual key rotated; the new key was copied to the clipboard",
                            ),
                            cx,
                        );
                        let root = this.root.clone();
                        let name = response.key.name.clone();
                        let recent_name = name.clone();
                        let recent_secret = secret.clone();
                        root.update(cx, |root, cx| {
                            root.set_recent_rotated_secret(recent_name, recent_secret);
                            root.refresh(cx);
                        });
                        open_secret_dialog(
                            window,
                            cx,
                            secret,
                            tr_string(
                                format!("虚拟密钥已轮换 · {name}"),
                                format!("Virtual key rotated · {name}"),
                            ),
                            tr(
                                "旧密钥已立即失效；新密钥已复制到剪贴板。关闭后仍可在「密钥」页重新复制。",
                                "The old key stopped working immediately; the new key was copied to the clipboard. You can copy it again from the Keys page after closing.",
                            )
                            .to_string(),
                        );
                    }
                    Err(message) => {
                        this.error = Some(message);
                        cx.notify();
                    }
                }
            });
        })
        .detach();
    }
}

impl Render for KeyEditForm {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let p = palette(cx);
        let busy = self.submitting || self.rotating;
        let model_checkboxes: Vec<_> = self
            .provider_allowed_models
            .iter()
            .map(|model| {
                let model = model.clone();
                let model_for_change = model.clone();
                Checkbox::new(format!("key-edit-model-{model}"))
                    .small()
                    .checked(self.selected_models.contains(&model))
                    .label(model)
                    .on_change(cx.listener(move |this, checked, _, cx| {
                        if *checked {
                            if !this.selected_models.contains(&model_for_change) {
                                this.selected_models.push(model_for_change.clone());
                            }
                        } else {
                            this.selected_models
                                .retain(|item| item != &model_for_change);
                        }
                        this.error = None;
                        cx.notify();
                    }))
            })
            .collect();
        v_flex()
            .gap_4()
            .w_full()
            .child(
                h_flex()
                    .gap_4()
                    .items_center()
                    .flex_wrap()
                    .child(
                        Label::new(tr_string(
                            format!("上游：{}", self.provider_name),
                            format!("Upstream: {}", self.provider_name),
                        ))
                        .text_size(px(12.))
                        .text_color(p.foreground),
                    )
                    .child(
                        Label::new(tr_string(
                            format!("已用 {} tokens", thousands(self.used_tokens)),
                            format!("{} tokens used", thousands(self.used_tokens)),
                        ))
                        .text_size(px(12.))
                        .text_color(p.muted_fg),
                    ),
            )
            .child(labeled(p, tr("名称", "Name"), Input::new(&self.name)))
            .child(
                v_flex()
                    .gap_2()
                    .w_full()
                    .child(
                        Label::new(tr("允许使用的模型", "Allowed models"))
                            .text_size(px(12.))
                            .text_color(p.muted_fg),
                    )
                    .when(self.provider_allowed_models.is_empty(), |element| {
                        element.child(
                            Label::new(tr(
                                "该上游尚未配置允许模型；保存后该密钥不能调用任何模型。请先在上游服务中填写允许模型。",
                                "This upstream has no allowed models; after saving this key cannot call any model. Add allowed models under Upstreams first.",
                            ))
                            .text_size(px(11.))
                            .text_color(p.warning),
                        )
                    })
                    .when(!self.provider_allowed_models.is_empty(), |element| {
                        element.child(
                            h_flex()
                                .gap_3()
                                .items_center()
                                .flex_wrap()
                                .children(model_checkboxes),
                        )
                    })
                    .when(self.selected_models.is_empty(), |element| {
                        element.child(
                            Label::new(tr(
                                "未选择任何模型：保存后该密钥不能调用模型。",
                                "No models selected: after saving this key cannot call any model.",
                            ))
                            .text_size(px(11.))
                            .text_color(p.warning),
                        )
                    })
                    .child(hint(
                        p,
                        tr(
                            "请求的 model 必须同时在上游允许列表和这里勾选的模型里。",
                            "The request model must be in both the upstream allowlist and the models checked here.",
                        ),
                    )),
            )
            .child(
                v_flex()
                    .gap_2()
                    .w_full()
                    .child(labeled(
                        p,
                        tr(
                            "有效期（本地时间，留空 = 永不过期）",
                            "Expiry (local time; empty = never expires)",
                        ),
                        Input::new(&self.expires_at),
                    ))
                    .child(hint(
                        p,
                        tr(
                            "格式 YYYY-MM-DD HH:MM，只填日期按当天 23:59:59 处理。保存后会清除创建时的首次使用期限。",
                            "Format YYYY-MM-DD HH:MM; a date alone means 23:59:59 on that day. Saving clears any first-use activation deadline from creation.",
                        ),
                    )),
            )
            .child(
                h_flex()
                    .gap_3()
                    .w_full()
                    .items_start()
                    .child(div().flex_1().min_w(px(0.)).child(labeled(
                        p,
                        tr("Token 上限（可选）", "Token limit (optional)"),
                        Input::new(&self.max_tokens),
                    )))
                    .child(div().flex_1().min_w(px(0.)).child(labeled(
                        p,
                        tr(
                            "每分钟请求上限（可选）",
                            "Requests per minute (optional)",
                        ),
                        Input::new(&self.max_rpm),
                    ))),
            )
            .child(hint(
                p,
                tr(
                    "Token 上限按上游返回的 usage 累计；调低到已用量以下会让密钥立即进入预算用尽状态。留空表示不限。",
                    "The token limit is compared with cumulative upstream usage; lowering it below the amount already used makes the key exhausted immediately. Leave empty for no limit.",
                ),
            ))
            .when_some(self.error.clone(), |element, message: String| {
                element.child(error_box(p, message.as_str()))
            })
            .when(self.confirm_rotate, |element| {
                element.child(
                    v_flex()
                        .gap_2()
                        .p_3()
                        .rounded_md()
                        .border_1()
                        .border_color(p.warning)
                        .w_full()
                        .child(
                            Label::new(tr("确认轮换密钥？", "Rotate this virtual key?"))
                                .text_size(px(12.))
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(p.warning),
                        )
                        .child(
                            Label::new(tr(
                                "旧密钥会立即失效，使用它的客户端将收到 401；将生成并展示新密钥。上方未保存的修改不会随轮换保存。",
                                "The old key stops working immediately and clients using it will receive 401; a new key will be generated and shown. Unsaved edits above are not saved by rotating.",
                            ))
                            .text_size(px(12.))
                            .text_color(p.muted_fg),
                        )
                        .child(
                            h_flex()
                                .justify_end()
                                .gap_2()
                                .child(
                                    Button::new("key-edit-rotate-cancel")
                                        .small()
                                        .label(tr("取消", "Cancel"))
                                        .disabled(busy)
                                        .on_click(cx.listener(|this, _, _, cx| {
                                            this.confirm_rotate = false;
                                            cx.notify();
                                        })),
                                )
                                .child(
                                    Button::new("key-edit-rotate-confirm")
                                        .small()
                                        .danger()
                                        .icon(IconName::RefreshCw)
                                        .label(tr("确认轮换", "Rotate now"))
                                        .loading(self.rotating)
                                        .disabled(busy)
                                        .on_click(cx.listener(|this, _, _, cx| {
                                            this.rotate_now(cx);
                                        })),
                                ),
                        ),
                )
            })
            .child(
                h_flex()
                    .justify_between()
                    .items_center()
                    .gap_2()
                    .w_full()
                    .child(
                        Button::new("key-edit-rotate")
                            .small()
                            .outline()
                            .icon(IconName::RefreshCw)
                            .label(if self.confirm_rotate {
                                tr("返回编辑", "Back to editing")
                            } else {
                                tr("轮换密钥…", "Rotate key…")
                            })
                            .disabled(busy)
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.confirm_rotate = !this.confirm_rotate;
                                cx.notify();
                            })),
                    )
                    .child(
                        h_flex()
                            .gap_2()
                            .child(
                                Button::new("key-edit-cancel")
                                    .label(tr("取消", "Cancel"))
                                    .disabled(busy)
                                    .on_click(|_, window, cx| window.close_dialog(cx)),
                            )
                            .child(
                                Button::new("key-edit-submit")
                                    .primary()
                                    .label(if self.submitting {
                                        tr("保存中…", "Saving…")
                                    } else {
                                        tr("保存", "Save")
                                    })
                                    .loading(self.submitting)
                                    .disabled(busy)
                                    .on_click(cx.listener(|this, _, window, cx| {
                                        this.submit(window, cx)
                                    })),
                            ),
                    ),
            )
    }
}

// ---------------------------------------------------------------------------
// Network port settings form
// ---------------------------------------------------------------------------

pub(super) struct PortForm {
    root: Entity<AppRoot>,
    proxy_port: Entity<InputState>,
    admin_port: Entity<InputState>,
    error: Option<String>,
}

impl PortForm {
    pub(super) fn new(
        window: &mut Window,
        cx: &mut Context<Self>,
        root: Entity<AppRoot>,
        proxy_port: u16,
        admin_port: u16,
    ) -> Self {
        let proxy_port_input =
            cx.new(|cx| InputState::new(window, cx).default_value(proxy_port.to_string()));
        let admin_port_input =
            cx.new(|cx| InputState::new(window, cx).default_value(admin_port.to_string()));
        Self {
            root,
            proxy_port: proxy_port_input,
            admin_port: admin_port_input,
            error: None,
        }
    }

    fn submit(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let parse = |raw: String, label: &str| -> Result<u16, String> {
            let raw = raw.trim();
            match raw.parse::<u16>() {
                Ok(port) if port > 0 => Ok(port),
                _ => Err(tr_string(
                    format!("{label}需要是 1–65535 之间的整数"),
                    format!("{label} must be an integer between 1 and 65535"),
                )),
            }
        };
        let proxy_port = match parse(
            self.proxy_port.read(cx).value().to_string(),
            tr("转发端口", "Proxy port"),
        ) {
            Ok(port) => port,
            Err(message) => {
                self.error = Some(message);
                cx.notify();
                return;
            }
        };
        let admin_port = match parse(
            self.admin_port.read(cx).value().to_string(),
            tr("管理 API 端口", "Admin API port"),
        ) {
            Ok(port) => port,
            Err(message) => {
                self.error = Some(message);
                cx.notify();
                return;
            }
        };
        if proxy_port == admin_port {
            self.error = Some(
                tr(
                    "转发端口和管理 API 端口不能相同",
                    "The proxy port and admin API port must be different",
                )
                .into(),
            );
            cx.notify();
            return;
        }
        let current = self.root.read(cx).config.clone();
        if proxy_port == current.proxy_port && admin_port == current.admin_port {
            self.error = Some(tr("端口没有变化", "The ports are unchanged").into());
            cx.notify();
            return;
        }
        self.error = None;
        window.close_dialog(cx);
        self.root.update(cx, |root, cx| {
            root.set_ports_async(proxy_port, admin_port, cx);
        });
    }
}

impl Render for PortForm {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let p = palette(cx);
        v_flex()
            .gap_4()
            .w_full()
            .child(labeled(
                p,
                tr("转发端口（给客户端用）", "Proxy port (for clients)"),
                Input::new(&self.proxy_port),
            ))
            .child(labeled(
                p,
                tr("管理 API 端口（仅本机）", "Admin API port (loopback only)"),
                Input::new(&self.admin_port),
            ))
            .child(hint(
                p,
                tr(
                    "范围 1–65535，两个端口不能相同；默认 8787 / 8788。",
                    "Range 1–65535; the two ports must differ; defaults are 8787 / 8788.",
                ),
            ))
            .child(
                Label::new(tr(
                    "应用后后台代理会重启，现有连接会短暂中断。Base URL、调用示例、局域网地址和防火墙放行端口都会切换到新端口。",
                    "Applying restarts the background proxy and briefly interrupts existing connections. The Base URL, examples, LAN URL and firewall rule port all switch to the new proxy port.",
                ))
                .text_size(px(12.))
                .text_color(p.warning),
            )
            .when_some(self.error.clone(), |element, message: String| {
                element.child(error_box(p, message.as_str()))
            })
            .child(
                h_flex()
                    .justify_end()
                    .gap_2()
                    .child(
                        Button::new("port-form-cancel")
                            .label(tr("取消", "Cancel"))
                            .on_click(|_, window, cx| window.close_dialog(cx)),
                    )
                    .child(
                        Button::new("port-form-submit")
                            .primary()
                            .label(tr("应用并重启", "Apply & restart"))
                            .on_click(cx.listener(|this, _, window, cx| {
                                this.submit(window, cx);
                            })),
                    ),
            )
    }
}

// ---------------------------------------------------------------------------
// Provider create / edit form
// ---------------------------------------------------------------------------

fn default_base(kind: &str) -> &'static str {
    match kind {
        "deepseek" => "https://api.deepseek.com/v1",
        "opencode_go" => "https://opencode.ai/zen/go/v1",
        "openai_compat" => "https://gateway.example/v1",
        _ => "",
    }
}

fn headers_placeholder(kind: &str) -> &'static str {
    let _ = kind;
    tr(
        "{\"X-Custom-Header\":\"value\"}（JSON，可选）",
        "{\"X-Custom-Header\":\"value\"} (JSON, optional)",
    )
}

enum SaveProvider {
    Create(CreateProviderRequest),
    Update(String, UpdateProviderRequest),
}

pub(super) struct ProviderForm {
    root: Entity<AppRoot>,
    config: AppConfig,
    editing_id: Option<String>,
    name: Entity<InputState>,
    kind: String,
    base_url: Entity<InputState>,
    api_key: Entity<InputState>,
    allowed_models: Vec<String>,
    extra_headers: Entity<InputState>,
    enabled: bool,
    inject_stream_usage: bool,
    show_advanced: bool,
    fetching_models: bool,
    error: Option<String>,
    submitting: bool,
}

impl ProviderForm {
    pub(super) fn new(
        window: &mut Window,
        cx: &mut Context<Self>,
        root: Entity<AppRoot>,
        config: AppConfig,
        existing: Option<ProviderView>,
    ) -> Self {
        let editing_id = existing.as_ref().map(|p| p.id.clone());
        let is_edit = existing.is_some();
        let kind = existing
            .as_ref()
            .map(|p| p.kind.clone())
            .unwrap_or_else(|| "deepseek".to_string());
        let name_value = existing
            .as_ref()
            .map(|p| p.name.clone())
            .unwrap_or_default();
        let base_value = existing
            .as_ref()
            .map(|p| p.base_url.clone())
            .unwrap_or_else(|| default_base(&kind).to_string());
        let allowed_models = existing
            .as_ref()
            .map(|p| p.allowed_models.clone())
            .unwrap_or_default();
        let headers_value = existing
            .as_ref()
            .filter(|p| !p.extra_headers.is_empty())
            .map(|p| serde_json::to_string(&p.extra_headers).unwrap_or_default())
            .unwrap_or_default();
        let enabled = existing.as_ref().map(|p| p.enabled).unwrap_or(true);
        let inject_stream_usage = existing
            .as_ref()
            .map(|p| p.inject_stream_usage)
            .unwrap_or(true);
        let show_advanced = existing
            .as_ref()
            .is_some_and(|p| !p.extra_headers.is_empty() || !p.enabled || !p.inject_stream_usage);

        let name = cx.new(|cx| {
            InputState::new(window, cx)
                .placeholder(tr("例如：DeepSeek 主账号", "e.g. DeepSeek main account"))
                .default_value(name_value)
        });
        let base_url = cx.new(|cx| {
            InputState::new(window, cx)
                .placeholder(default_base(&kind))
                .default_value(base_value)
        });
        let api_key = cx.new(|cx| {
            InputState::new(window, cx)
                .masked(true)
                .placeholder(if is_edit {
                    tr(
                        "留空表示不更换 API key",
                        "Leave empty to keep the current API key",
                    )
                } else {
                    tr(
                        "粘贴上游 API key（sk-…）",
                        "Paste the upstream API key (sk-…)",
                    )
                })
        });
        let extra_headers = cx.new(|cx| {
            InputState::new(window, cx)
                .placeholder(headers_placeholder(&kind))
                .default_value(headers_value)
        });

        Self {
            root,
            config,
            editing_id,
            name,
            kind,
            base_url,
            api_key,
            allowed_models,
            extra_headers,
            enabled,
            inject_stream_usage,
            show_advanced,
            fetching_models: false,
            error: None,
            submitting: false,
        }
    }

    fn select_kind(&mut self, kind: &'static str, window: &mut Window, cx: &mut Context<Self>) {
        if self.kind == kind {
            return;
        }
        if self.editing_id.is_none() {
            let old_base = default_base(&self.kind);
            let current_base = self.base_url.read(cx).value().trim().to_string();
            if current_base.is_empty() || current_base == old_base {
                let next = default_base(kind);
                self.base_url
                    .update(cx, |state, cx| state.set_value(next, window, cx));
            }
            let mut headers = self.extra_headers.read(cx).value().trim().to_string();
            if headers.is_empty() || headers == headers_placeholder(&self.kind) {
                headers = String::new();
                self.extra_headers
                    .update(cx, |state, cx| state.set_value(headers, window, cx));
            }
        }
        self.kind = kind.to_string();
        self.error = None;
        cx.notify();
    }

    fn fetch_models_now(&mut self, cx: &mut Context<Self>) {
        if self.fetching_models || self.submitting {
            return;
        }
        let base_url = self.base_url.read(cx).value().trim().to_string();
        if base_url.is_empty() {
            self.error = Some(tr("请先填写 Base URL", "Enter the Base URL first").into());
            cx.notify();
            return;
        }
        let api_key = self.api_key.read(cx).value().trim().to_string();
        if self.editing_id.is_none() && api_key.is_empty() {
            self.error = Some(tr("请先填写 API key", "Enter the API key first").into());
            cx.notify();
            return;
        }
        let extra_raw = self.extra_headers.read(cx).value().trim().to_string();
        let extra_headers = match parse_extra_headers(&extra_raw) {
            Ok(headers) => headers,
            Err(message) => {
                self.error = Some(message);
                cx.notify();
                return;
            }
        };
        let request = ProviderModelsRequest {
            provider_id: self.editing_id.clone(),
            kind: self.kind.clone(),
            base_url,
            api_key: if api_key.is_empty() {
                None
            } else {
                Some(api_key)
            },
            extra_headers,
        };
        let config = self.config.clone();
        self.error = None;
        self.fetching_models = true;
        cx.notify();
        let task = cx.background_executor().spawn(async move {
            let client = api_client(&config)?;
            client.fetch_provider_models(&request)
        });
        cx.spawn(async move |weak, cx| {
            let result = task.await;
            let _ = weak.update_in(cx, |this, window, cx| {
                this.fetching_models = false;
                match result {
                    Ok(response) if response.models.is_empty() => {
                        this.error = Some(
                            tr(
                                "上游 /models 没有返回可用的模型 ID",
                                "The upstream /models endpoint returned no usable model IDs",
                            )
                            .into(),
                        );
                    }
                    Ok(response) => {
                        let mut available = response.models;
                        for model in &this.allowed_models {
                            if !available.contains(model) {
                                available.push(model.clone());
                            }
                        }
                        available.sort();
                        available.dedup();
                        let selected: Vec<String> = this
                            .allowed_models
                            .iter()
                            .filter(|model| available.contains(model))
                            .cloned()
                            .collect();
                        this.error = None;
                        let provider_form = cx.entity();
                        open_model_picker(window, cx, provider_form, available, selected);
                    }
                    Err(message) => this.error = Some(message),
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn set_allowed_models(&mut self, mut models: Vec<String>, cx: &mut Context<Self>) {
        models.sort();
        models.dedup();
        self.allowed_models = models;
        self.error = None;
        cx.notify();
    }

    fn open_add_model_dialog(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let provider_form = cx.entity();
        let form = cx.new(|cx| AddModelForm::new(window, cx, provider_form));
        window.open_dialog(cx, move |dialog, _, _| {
            dialog
                .title(tr("添加模型", "Add model"))
                .w(px(440.))
                .child(form.clone())
        });
    }

    fn submit(&mut self, _window: &mut Window, cx: &mut Context<Self>) {
        if self.submitting {
            return;
        }
        let name = self.name.read(cx).value().trim().to_string();
        let base_url = self.base_url.read(cx).value().trim().to_string();
        let api_key = self.api_key.read(cx).value().trim().to_string();
        let allowed_models = self.allowed_models.clone();
        let extra_raw = self.extra_headers.read(cx).value().trim().to_string();
        let kind = self.kind.clone();

        if name.is_empty() {
            self.error = Some(tr("请填写服务名称", "Enter a service name").into());
            cx.notify();
            return;
        }
        if base_url.is_empty() {
            self.error = Some(tr("请填写 Base URL", "Enter a Base URL").into());
            cx.notify();
            return;
        }
        if self.editing_id.is_none() && api_key.is_empty() {
            self.error = Some(tr("请粘贴上游 API key", "Paste the upstream API key").into());
            cx.notify();
            return;
        }
        let extra_headers = match parse_extra_headers(&extra_raw) {
            Ok(headers) => headers,
            Err(message) => {
                self.error = Some(message);
                cx.notify();
                return;
            }
        };

        let save = if let Some(id) = self.editing_id.clone() {
            SaveProvider::Update(
                id,
                UpdateProviderRequest {
                    name: Some(name),
                    kind: Some(kind),
                    base_url: Some(base_url),
                    api_key: if api_key.is_empty() {
                        None
                    } else {
                        Some(api_key)
                    },
                    allowed_models: Some(allowed_models.clone()),
                    extra_headers: Some(extra_headers),
                    enabled: Some(self.enabled),
                    inject_stream_usage: Some(self.inject_stream_usage),
                },
            )
        } else {
            SaveProvider::Create(CreateProviderRequest {
                name,
                kind,
                base_url,
                api_key,
                allowed_models,
                extra_headers,
                enabled: Some(self.enabled),
                inject_stream_usage: Some(self.inject_stream_usage),
            })
        };

        let config = self.config.clone();
        self.error = None;
        self.submitting = true;
        cx.notify();

        let task = cx.background_executor().spawn(async move {
            let client = api_client(&config)?;
            match save {
                SaveProvider::Create(request) => client.create_provider(&request),
                SaveProvider::Update(id, request) => client.update_provider(&id, &request),
            }
        });
        cx.spawn(async move |weak, cx| {
            let result = task.await;
            let _ = weak.update_in(cx, |this, window, cx| {
                this.submitting = false;
                match result {
                    Ok(provider) => {
                        window.close_dialog(cx);
                        toast(
                            window,
                            NotificationType::Success,
                            tr_string(
                                format!("已保存上游服务「{}」", provider.name),
                                format!("Saved upstream service “{}”", provider.name),
                            ),
                            cx,
                        );
                        let root = this.root.clone();
                        root.update(cx, |root, cx| root.refresh(cx));
                    }
                    Err(message) => {
                        this.error = Some(message);
                        cx.notify();
                    }
                }
            });
        })
        .detach();
    }
}

impl Render for ProviderForm {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let p = palette(cx);
        let kind_buttons = vaultkey::models::PROVIDER_KINDS
            .iter()
            .map(|kind| {
                let kind: &'static str = kind;
                let selected = self.kind == kind;
                let button = Button::new(format!("provider-kind-{kind}"))
                    .small()
                    .label(provider_kind_display(kind));
                let button = if selected {
                    button.primary()
                } else {
                    button.outline()
                };
                button.on_click(cx.listener(move |this, _, window, cx| {
                    this.select_kind(kind, window, cx);
                }))
            })
            .collect::<Vec<_>>();

        let editing = self.editing_id.is_some();
        let api_key_input = Input::new(&self.api_key)
            .mask_toggle()
            .content_type(InputContentType::Password);
        let model_rows: Vec<gpui_kit::AnyElement> = self
            .allowed_models
            .iter()
            .map(|model| {
                let remove_model = model.clone();
                h_flex()
                    .id(format!("provider-model-row-{model}"))
                    .w_full()
                    .gap_2()
                    .items_center()
                    .px(px(12.))
                    .py(px(9.))
                    .rounded_md()
                    .border_1()
                    .border_color(p.border)
                    .child(
                        Label::new(model.clone())
                            .id(format!("provider-model-name-{model}"))
                            .text_size(px(13.))
                            .font_weight(FontWeight::MEDIUM),
                    )
                    .child(div().flex_1())
                    .child(
                        Button::new(format!("provider-remove-model-{model}"))
                            .xsmall()
                            .ghost()
                            .icon(IconName::Trash)
                            .accessibility_label(tr("移除模型", "Remove model"))
                            .tooltip(tr("移除模型", "Remove model"))
                            .on_click(cx.listener(move |this, _, _, cx| {
                                this.allowed_models.retain(|item| item != &remove_model);
                                this.error = None;
                                cx.notify();
                            })),
                    )
                    .into_any_element()
            })
            .collect();

        v_flex()
            .gap_4()
            .w_full()
            .child(labeled(
                p,
                tr("服务名称", "Service name"),
                Input::new(&self.name),
            ))
            .child(
                v_flex()
                    .gap_2()
                    .w_full()
                    .child(
                        Label::new(tr("类型", "Type"))
                            .text_size(px(12.))
                            .text_color(p.muted_fg),
                    )
                    .child(h_flex().gap_2().flex_wrap().children(kind_buttons)),
            )
            .when(self.kind == "opencode_go", |element| {
                element.child(hint(
                    p,
                    tr(
                        "OpenCode Go 所需的 x-opencode-session 会自动附带：下游请求带有同名 header 时会透传，否则按虚拟密钥生成稳定会话 ID；也可在「高级设置」的附加请求头里填写同名 header 覆盖。",
                        "OpenCode Go's required x-opencode-session is added automatically: a matching downstream header is forwarded, otherwise a stable per-key session ID is used. You can override it with an explicit header under Advanced settings.",
                    ),
                ))
            })
            .child(labeled(p, "Base URL", Input::new(&self.base_url)))
            .when(self.kind == "openai_compat", |element| {
                element.child(hint(
                    p,
                    tr(
                        "https://gateway.example/v1 是示例地址，请替换为你的实际 OpenAI 兼容网关（通常以 /v1 结尾）。",
                        "https://gateway.example/v1 is an example; replace it with your real OpenAI-compatible gateway (usually ending in /v1).",
                    ),
                ))
            })
            .child(labeled(
                p,
                if editing {
                    tr(
                        "API key（可选：留空保持不变）",
                        "API key (optional — leave empty to keep it)",
                    )
                } else {
                    "API key"
                },
                api_key_input,
            ))
            .child(
                v_flex()
                    .id("form-field-allowed-models")
                    .gap_2()
                    .w_full()
                    .child(
                        h_flex()
                            .justify_between()
                            .items_center()
                            .gap_2()
                            .child(
                                h_flex()
                                    .gap_2()
                                    .items_center()
                                    .child(
                                        Label::new(tr("模型", "Models"))
                                            .text_size(px(14.))
                                            .font_weight(FontWeight::SEMIBOLD),
                                    )
                                    .child(
                                        Label::new(if self.allowed_models.is_empty() {
                                            tr(
                                                "未选择（不可转发）",
                                                "None selected (forwarding disabled)",
                                            )
                                            .to_string()
                                        } else {
                                            tr_string(
                                                format!("已选择 {} 个", self.allowed_models.len()),
                                                format!("{} selected", self.allowed_models.len()),
                                            )
                                        })
                                        .text_size(px(11.))
                                        .text_color(if self.allowed_models.is_empty() {
                                            p.warning
                                        } else {
                                            p.muted_fg
                                        }),
                                    ),
                            )
                            .child(
                                Button::new("provider-fetch-models")
                                    .small()
                                    .outline()
                                    .icon(IconName::RefreshCw)
                                    .label(if self.fetching_models {
                                        tr("获取中…", "Fetching…")
                                    } else {
                                        tr("获取可用模型", "Fetch available models")
                                    })
                                    .loading(self.fetching_models)
                                    .disabled(self.fetching_models || self.submitting)
                                    .tooltip(tr(
                                        "请求当前 Base URL 的 /models 并打开模型选择；API key 留空时使用已保存的 key",
                                        "Request /models at the current Base URL and open model selection; uses the stored key when empty",
                                    ))
                                    .on_click(cx.listener(|this, _, _, cx| this.fetch_models_now(cx))),
                            ),
                    )
                    .when(self.allowed_models.is_empty(), |element| {
                        element.child(
                            Label::new(tr(
                                "尚未添加模型；点「获取可用模型」从上游 /models 拉取，或点「添加模型」手动填写。留空会禁止该上游转发。",
                                "No models yet. Fetch available models to load /models from the upstream, or add a model manually. An empty list disables forwarding.",
                            ))
                            .text_size(px(11.))
                            .text_color(p.warning),
                        )
                    })
                    .when(!model_rows.is_empty(), |element| {
                        element.child(v_flex().gap_2().w_full().children(model_rows))
                    })
                    .child(
                        h_flex()
                            .gap_2()
                            .items_center()
                            .child(
                                Button::new("provider-add-model")
                                    .small()
                                    .outline()
                                    .icon(IconName::Plus)
                                    .label(tr("添加模型", "Add model"))
                                    .disabled(self.fetching_models || self.submitting)
                                    .on_click(cx.listener(|this, _, window, cx| {
                                        this.open_add_model_dialog(window, cx)
                                    })),
                            ),
                    )
                    .child(hint(
                        p,
                        tr(
                            "勾选的模型即为该上游允许使用的模型；下游请求的 model 必须同时出现在这里和对应虚拟密钥的允许模型中。",
                            "Checked models become this upstream's allowed list; a request's model must appear both here and in the virtual key's allowed models.",
                        ),
                    )),
            )
            .child(div().h(px(1.)).w_full().bg(p.border))
            .child(
                h_flex().w_full().child(
                    Button::new("provider-advanced-toggle")
                        .ghost()
                        .small()
                        .child(
                            Label::new(tr("高级设置", "Advanced settings"))
                                .text_size(px(12.))
                                .text_color(p.foreground),
                        )
                        .child(
                            Icon::new(if self.show_advanced {
                                IconName::ChevronDown
                            } else {
                                IconName::ChevronRight
                            })
                            .size(px(12.))
                            .text_color(p.muted_fg),
                        )
                        .accessibility_label(tr("高级设置", "Advanced settings"))
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.show_advanced = !this.show_advanced;
                            cx.notify();
                        })),
                ),
            )
            .when(self.show_advanced, |element| {
                element
                    .child(labeled(
                        p,
                        tr("附加请求头", "Extra headers"),
                        Input::new(&self.extra_headers),
                    ))
                    .child(
                        h_flex()
                            .gap_6()
                            .items_center()
                            .child(
                                Switch::new("provider-enabled")
                                    .checked(self.enabled)
                                    .label(tr("启用该上游", "Enable this upstream"))
                                    .on_change(cx.listener(|this, checked, _, cx| {
                                        this.enabled = *checked;
                                        cx.notify();
                                    })),
                            )
                            .child(
                                Switch::new("provider-stream-usage")
                                    .checked(self.inject_stream_usage)
                                    .label(tr(
                                        "流式自动请求 usage",
                                        "Request stream usage automatically",
                                    ))
                                    .on_change(cx.listener(|this, checked, _, cx| {
                                        this.inject_stream_usage = *checked;
                                        cx.notify();
                                    })),
                            ),
                    )
                    .child(hint(
                        p,
                        tr(
                            "流式自动请求 usage 会在 stream=true 的请求中注入 stream_options.include_usage=true；若上游拒绝该字段，可关闭它，缺失的用量会被单独标记。",
                            "Automatic stream usage adds stream_options.include_usage=true to stream=true requests. If the upstream rejects that field, turn this off; missing usage is reported separately.",
                        ),
                    ))
            })
            .when_some(self.error.clone(), |element, message: String| {
                element.child(error_box(p, message.as_str()))
            })
            .child(
                h_flex()
                    .justify_end()
                    .gap_2()
                    .child(
                        Button::new("provider-form-cancel")
                            .label(tr("取消", "Cancel"))
                            .on_click(|_, window, cx| window.close_dialog(cx)),
                    )
                    .child(
                        Button::new("provider-form-submit")
                            .primary()
                            .label(if self.submitting {
                                tr("保存中…", "Saving…")
                            } else {
                                tr("保存", "Save")
                            })
                            .loading(self.submitting)
                            .disabled(self.submitting)
                            .on_click(cx.listener(|this, _, window, cx| this.submit(window, cx))),
                    ),
            )
    }
}

struct ModelSelectForm {
    provider_form: Entity<ProviderForm>,
    available: Vec<String>,
    selected: Vec<String>,
    search: Entity<InputState>,
    _search_subscription: gpui_kit::Subscription,
}

impl ModelSelectForm {
    fn new(
        window: &mut Window,
        cx: &mut Context<Self>,
        provider_form: Entity<ProviderForm>,
        available: Vec<String>,
        selected: Vec<String>,
    ) -> Self {
        let search =
            cx.new(|cx| InputState::new(window, cx).placeholder(tr("搜索模型", "Search models")));
        let subscription = cx.subscribe_in(
            &search,
            window,
            |_this: &mut Self, _, event: &InputEvent, _, cx| {
                if matches!(event, InputEvent::Change) {
                    cx.notify();
                }
            },
        );
        Self {
            provider_form,
            available,
            selected,
            search,
            _search_subscription: subscription,
        }
    }

    fn visible_models(&self, cx: &App) -> Vec<String> {
        let query = self.search.read(cx).value().trim().to_lowercase();
        self.available
            .iter()
            .filter(|model| query.is_empty() || model.to_lowercase().contains(&query))
            .cloned()
            .collect()
    }

    fn toggle_model(&mut self, model: &str, checked: bool, cx: &mut Context<Self>) {
        if checked {
            if !self.selected.iter().any(|item| item == model) {
                self.selected.push(model.to_string());
            }
        } else {
            self.selected.retain(|item| item != model);
        }
        self.selected.sort();
        self.selected.dedup();
        cx.notify();
    }

    fn toggle_all_visible(&mut self, cx: &mut Context<Self>) {
        let visible = self.visible_models(cx);
        let all_selected =
            !visible.is_empty() && visible.iter().all(|model| self.selected.contains(model));
        if all_selected {
            self.selected
                .retain(|model| !visible.iter().any(|visible| visible == model));
        } else {
            for model in visible {
                if !self.selected.contains(&model) {
                    self.selected.push(model);
                }
            }
        }
        self.selected.sort();
        self.selected.dedup();
        cx.notify();
    }

    fn apply(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let mut models = self.selected.clone();
        models.sort();
        models.dedup();
        let provider_form = self.provider_form.clone();
        window.close_dialog(cx);
        provider_form.update(cx, |form, cx| form.set_allowed_models(models, cx));
    }
}

impl Render for ModelSelectForm {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let p = palette(cx);
        let visible = self.visible_models(cx);
        let all_selected =
            !visible.is_empty() && visible.iter().all(|model| self.selected.contains(model));
        let checks: Vec<_> = visible
            .iter()
            .map(|model| {
                let model = model.clone();
                let for_toggle = model.clone();
                Checkbox::new(format!("model-select-{model}"))
                    .small()
                    .checked(self.selected.contains(&model))
                    .label(model)
                    .on_change(cx.listener(move |this, checked, _, cx| {
                        this.toggle_model(&for_toggle, *checked, cx);
                    }))
            })
            .collect();
        v_flex()
            .gap_3()
            .w_full()
            .child(
                Label::new(tr(
                    "以下是上游接口返回的可用模型（包含当前已手动添加的模型），勾选的模型即为允许模型列表。",
                    "These are the models returned by the upstream API (plus any manually added models); checked models become the allowed list.",
                ))
                .text_size(px(12.))
                .text_color(p.muted_fg),
            )
            .child(
                h_flex()
                    .gap_2()
                    .items_center()
                    .w_full()
                    .child(div().flex_1().min_w(px(0.)).child(Input::new(&self.search)))
                    .child(
                        Button::new("model-select-toggle-all")
                            .small()
                            .ghost()
                            .label(if all_selected {
                                tr("取消全选", "Clear all")
                            } else {
                                tr("全选", "Select all")
                            })
                            .on_click(cx.listener(|this, _, _, cx| this.toggle_all_visible(cx))),
                    ),
            )
            .child(
                div()
                    .id("model-select-list")
                    .w_full()
                    .h(px(280.))
                    .overflow_y_scrollbar()
                    .child(
                        v_flex()
                            .gap_1()
                            .w_full()
                            .when(checks.is_empty(), |element| {
                                element.child(
                                    Label::new(tr("没有匹配的模型", "No matching models"))
                                        .text_size(px(11.))
                                        .text_color(p.muted_fg),
                                )
                            })
                            .children(checks),
                    ),
            )
            .child(
                h_flex()
                    .justify_end()
                    .gap_2()
                    .child(
                        Button::new("model-select-cancel")
                            .label(tr("取消", "Cancel"))
                            .on_click(|_, window, cx| window.close_dialog(cx)),
                    )
                    .child(
                        Button::new("model-select-apply")
                            .primary()
                            .label(tr("更新列表", "Update list"))
                            .on_click(cx.listener(|this, _, window, cx| this.apply(window, cx))),
                    ),
            )
    }
}

struct AddModelForm {
    provider_form: Entity<ProviderForm>,
    model: Entity<InputState>,
    error: Option<String>,
}

impl AddModelForm {
    fn new(
        window: &mut Window,
        cx: &mut Context<Self>,
        provider_form: Entity<ProviderForm>,
    ) -> Self {
        let model = cx.new(|cx| {
            InputState::new(window, cx).placeholder(tr(
                "输入上游支持的模型 ID",
                "Enter a model ID supported by the upstream",
            ))
        });
        Self {
            provider_form,
            model,
            error: None,
        }
    }

    fn submit(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let raw = self.model.read(cx).value().trim().to_string();
        let model = match normalize_custom_model(&raw) {
            Ok(model) => model,
            Err(message) => {
                self.error = Some(message);
                cx.notify();
                return;
            }
        };
        let provider_form = self.provider_form.clone();
        if provider_form.read(cx).allowed_models.contains(&model) {
            self.error = Some(tr_string(
                format!("模型「{model}」已在允许列表中"),
                format!("“{model}” is already in the allowed list"),
            ));
            cx.notify();
            return;
        }
        window.close_dialog(cx);
        provider_form.update(cx, |form, cx| {
            let mut models = form.allowed_models.clone();
            models.push(model);
            form.set_allowed_models(models, cx);
        });
    }
}

impl Render for AddModelForm {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let p = palette(cx);
        v_flex()
            .gap_3()
            .w_full()
            .child(
                Label::new(tr(
                    "手动添加一个上游支持的模型 ID。新模型会加入允许列表，保存上游后生效。",
                    "Manually add a model ID supported by the upstream. It joins the allowed list and takes effect when the upstream is saved.",
                ))
                .text_size(px(12.))
                .text_color(p.muted_fg),
            )
            .child(Input::new(&self.model))
            .when_some(self.error.clone(), |element, message| {
                element.child(error_box(p, message.as_str()))
            })
            .child(
                h_flex()
                    .justify_end()
                    .gap_2()
                    .child(
                        Button::new("add-model-cancel")
                            .label(tr("取消", "Cancel"))
                            .on_click(|_, window, cx| window.close_dialog(cx)),
                    )
                    .child(
                        Button::new("add-model-submit")
                            .primary()
                            .label(tr("添加", "Add"))
                            .on_click(cx.listener(|this, _, window, cx| this.submit(window, cx))),
                    ),
            )
    }
}

fn open_model_picker(
    window: &mut Window,
    cx: &mut Context<ProviderForm>,
    provider_form: Entity<ProviderForm>,
    available: Vec<String>,
    selected: Vec<String>,
) {
    let selector =
        cx.new(|cx| ModelSelectForm::new(window, cx, provider_form, available, selected));
    window.open_dialog(cx, move |dialog, _, _| {
        dialog
            .title(tr("选择模型", "Select models"))
            .w(px(520.))
            .child(selector.clone())
    });
}

#[cfg(test)]
mod tests {
    use super::{normalize_custom_model, parse_custom_expiry};

    #[test]
    fn custom_expiry_accepts_documented_formats_and_rejects_garbage() {
        assert!(parse_custom_expiry("2026-12-31 23:59").is_ok());
        assert!(parse_custom_expiry("2026/12/31 23:59").is_ok());
        assert!(parse_custom_expiry("2026-12-31 23:59:59").is_ok());
        assert!(parse_custom_expiry("").is_err());
        assert!(parse_custom_expiry("2026-13-40 25:99").is_err());
        assert!(parse_custom_expiry("明天").is_err());
        // A bare date means the end of that local day.
        assert_eq!(
            parse_custom_expiry("2030-01-02").unwrap(),
            parse_custom_expiry("2030-01-02 23:59:59").unwrap()
        );
    }

    #[test]
    fn custom_model_id_is_trimmed_and_rejects_blank_or_whitespace() {
        assert_eq!(normalize_custom_model("  model-a  ").unwrap(), "model-a");
        assert!(normalize_custom_model("   ").is_err());
        assert!(normalize_custom_model("model a").is_err());
        assert!(normalize_custom_model("model\na").is_err());
    }
}
