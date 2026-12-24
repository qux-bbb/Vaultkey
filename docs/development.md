# Vaultkey 开发与验证

[返回 README](../README.md)

## 开发与验证

```powershell
cargo fmt --check
cargo clippy --all-targets -- -D warnings
cargo test --workspace
cargo build
```

当前测试（12 项）覆盖：

- `crypto_store_and_key_lifecycle`：DPAPI 主密钥持久化、ChaCha20-Poly1305 加解密与 AAD、数据库 / WAL 中不出现明文、虚拟 key 创建 / reveal / rotate / revoke / 编辑（保留密钥与用量、清除首次使用期限、非法输入与已吊销拒绝）、自定义 `expires_at`、上游 key reveal、用量聚合与 exhausted 状态、上游更新 / 删除。
- `proxy_end_to_end_with_mock_upstream`：真实 HTTP 回环服务器 + 模拟上游，覆盖管理令牌与 Host 校验、测试连接、上游 key reveal 接口、非流式、SSE 流式 usage 解析与 `include_usage` 注入、预算耗尽、密钥编辑后提高预算恢复及旧密钥继续可用、轮换后旧密钥立即 401、上游 4xx 透传、缺失 usage 标记、每分钟限流、吊销、用量报表与审计。
- 两个 SSE 解析单元测试（跨 chunk 边界、DeepSeek 缓存字段）。
- `custom_expiry_accepts_documented_formats_and_rejects_garbage`：自定义过期时间的日期 / 日期时间解析与非法输入校验。
- `theme_preference_roundtrips_and_bad_files_fall_back`：主题 / 语言偏好的保存与读取、默认值以及损坏配置文件降级。
- `language_toggles_symmetrically`：中英文切换状态。
- `deepseek_uses_current_model_lineup`：DeepSeek 默认模型为 `deepseek-flash`，快捷模型列表为 `deepseek-flash`、`deepseek-v4-pro`。
- `proxy_urls_respect_loopback_and_wildcard_bindings`：代理监听地址为 `127.0.0.1`、`0.0.0.0`、指定 IP 或 IPv6 时的 URL 与 LAN 状态计算。
- `peer_policy_allows_only_local_and_private_addresses`：代理来源白名单（回环、RFC1918、链路本地、Tailscale 共享段、IPv6 ULA / 链路本地、IPv4-mapped）与公网地址拒绝。
- `firewall_script_is_narrowly_scoped_and_escapes_quotes`：Windows 防火墙脚本限定程序 / 端口 / 专用网络 / LocalSubnet，且正确转义带单引号的路径。
- `provider_kind_order_matches_the_ui`：上游服务类型按钮顺序为 DeepSeek、OpenCode Go、OpenAI 兼容。

## 界面截图

| 添加上游并测试连接 | 新建密钥（自定义过期时间） |
|---|---|
| ![上游测试](screenshots/providers-test.png) | ![自定义过期时间](screenshots/custom-expiry.png) |

| DeepSeek 模型快捷选择（默认 `deepseek-flash`） |
|---|
| ![DeepSeek 模型](screenshots/deepseek-models.png) |

| 浅色主题 |
|---|
| ![浅色主题](screenshots/theme-light.png) |

| 英文界面（浅色主题） |
|---|
| ![英文界面](screenshots/language-en.png) |

| 局域网访问（已开启） |
|---|
| ![局域网访问](screenshots/lan-access.png) |

| 编辑密钥（名称、有效期、上限） | 轮换密钥确认 |
|---|---|
| ![编辑密钥](screenshots/key-edit.png) | ![轮换确认](screenshots/key-rotate-confirm.png) |

| 吊销确认 | 接入与状态 |
|---|---|
| ![吊销确认](screenshots/revoke-confirm.png) | ![接入与状态](screenshots/guide.png) |

## 代码结构

```
src/
  main.rs         CLI：默认 gui，可选 gui / serve
  lib.rs          核心库导出
  config.rs       配置、数据目录、管理令牌
  crypto.rs       DPAPI 主密钥 + ChaCha20-Poly1305
  models.rs       API 数据结构、usage 解析
  store.rs        SQLite schema 与所有持久化操作
  service.rs      上游连通性测试
  state.rs        共享 AppState 与内存 RPM 限流
  admin.rs        回环管理 API
  proxy.rs        OpenAI 兼容转发代理（流式 SSE / usage 统计）
  daemon.rs       serve 进程入口
  gui/
    mod.rs        GPUI Kit 应用根视图、侧边栏、密钥 / 上游 / 接入页
    forms.rs      新建 / 编辑密钥与上游表单对话框
    client.rs     阻塞管理 API 客户端、自动拉起守护进程
    lan.rs        局域网 IP 探测与 Windows 防火墙放行助手
    i18n.rs       中英文文案选择（tr / tr_string）与当前界面语言
    prefs.rs      界面偏好（主题、语言、局域网开关）的本地读写，不含任何密钥
tests/
  core_and_proxy.rs
build.rs          把 assets/vaultkey.ico 嵌入 Windows 可执行文件
assets/
  vaultkey.ico    exe / 任务栏图标
  vaultkey.png    窗口图标（运行时解码）
```

桌面界面全部通过 **GPUI Kit**（`gpui-kit = 1.1.0`，`use gpui_kit::*` 与 `gpui_kit::component::*`）实现，包括 Sidebar、Button、Input、Switch、Label、Empty、Dialog、Notification、Chart 等组件；应用注册 `gpui_kit::assets::AllAssets` 以提供完整 Lucide 图标集。没有直接依赖或使用原始 `gpui` crate。

开发注意：GPUI 调试构建在无障碍树启用时会因重复的 `a11y` 节点 id 直接 panic。GPUI Kit 的 `Label` 默认用调用点生成 id，所以本仓库里被多次调用的 `labeled()` / `hint()` / `stat_card()` / `status_row()` 都显式加了唯一的父元素或 Label id；在循环或共享 helper 里新增 `Label` 时要保持这一点。

## 相关文档

- [使用指南](guide.md)
- [安全模型与边界](security.md)
- [接口参考](api.md)
