# Vaultkey 开发与验证

[返回 README](../README.md)

## 开发与验证

```powershell
cargo fmt --check
cargo clippy --all-targets -- -D warnings
cargo test --workspace
cargo build
```

当前测试（22 项）覆盖：

- `crypto_store_and_key_lifecycle`：DPAPI 主密钥持久化、ChaCha20-Poly1305 加解密与 AAD、数据库 / WAL 中不出现明文、虚拟 key 创建 / reveal / rotate / revoke / 编辑（保留密钥与用量、清除首次使用期限、非法输入与已吊销拒绝）、自定义 `expires_at`、上游 key reveal、用量聚合与 exhausted 状态、上游更新 / 删除、模型允许列表规范化 / 去重与 key 子集校验。
- `proxy_end_to_end_with_mock_upstream`：真实 HTTP 回环服务器 + 模拟上游，覆盖管理令牌与 Host 校验、测试连接、上游 key reveal 接口、非流式、SSE 流式 usage 解析与 `include_usage` 注入、预算耗尽、密钥编辑后提高预算恢复及旧密钥继续可用、轮换后旧密钥立即 401、上游 4xx 透传、缺失 usage 标记、每分钟限流、吊销、用量报表与审计；以及 `/v1/models` 按 key 过滤、上游与 key 模型白名单交集、未允许模型本地 403（不请求上游、不记用量）、缺失模型 400、空 key 列表拒绝调用；管理员模型拉取接口对已保存 provider（复用已存 key）与未保存表单（直接传 key）都正确带认证和附加请求头请求上游 `/models`，缺 key 返回 400；OpenCode Go 上游的连接测试、模型拉取与代理转发自动带 `x-opencode-session`，下游客户端同名 header 会透传，未提供时复用按虚拟密钥稳定的回退 ID。
- 两个 SSE 解析单元测试（跨 chunk 边界、DeepSeek 缓存字段）。
- `custom_expiry_accepts_documented_formats_and_rejects_garbage`：自定义过期时间的日期 / 日期时间解析与非法输入校验。
- `theme_preference_roundtrips_and_bad_files_fall_back`：主题 / 语言 / 端口 / 监听 IP / 接入引导手动确认偏好的保存与读取、旧版配置缺少新增字段时的兼容、损坏配置文件降级。
- `language_toggles_symmetrically`：中英文切换状态。
- `key_status_filter_hides_only_revoked_by_default`：默认只隐藏已吊销状态，未知状态保持可见；全选时包含已吊销。
- `key_sorting_uses_column_direction_and_newest_first_ties`：名称升序 / 降序、用量降序、状态顺序、到期时间升序（永不过期排最后）。
- `effective_models_intersect_and_empty_denies`：上游与 key 模型列表取交集，任一侧为空则不返回模型。
- `custom_model_id_is_trimmed_and_rejects_blank_or_whitespace`：手动添加模型时去除首尾空白，拒绝空值、空白字符和换行。
- `upstream_model_ids_are_parsed_deduplicated_and_sorted`：解析上游 `/models` 的 `data[].id`，忽略空 ID、去重排序，并拒绝非 JSON、缺少 data 或空列表。
- `opencode_go_session_header_is_added_without_overriding_explicit_values`：OpenCode Go 自动附带 `x-opencode-session`，禁用时不影响其他类型；显式配置的同名 header（大小写不敏感）优先；非法/空会话值会回退为生成的 `vaultkey-…` ID。
- `proxy_urls_respect_loopback_and_wildcard_bindings`：代理监听地址为 `127.0.0.1`、`0.0.0.0`、指定 IP 或 IPv6 时的 URL 与 LAN 状态计算。
- `peer_policy_allows_only_local_and_private_addresses`：代理来源白名单（回环、RFC1918、链路本地、Tailscale 共享段、IPv6 ULA / 链路本地、IPv4-mapped）与公网地址拒绝。
- `firewall_script_is_narrowly_scoped_and_escapes_quotes`：Windows 防火墙脚本限定程序 / 端口 / 专用网络 / LocalSubnet，且正确转义带单引号的路径。
- `lan_bind_restores_only_an_ip_that_is_still_present`：关闭 LAN 回到回环但仍记住具体 IP；重新开启仅在该 IP 仍属于本机网卡时恢复，缺失或过期时回退 `0.0.0.0` 并清除旧选择。
- `interfaces_exclude_loopback_unspecified_and_duplicates`：网卡枚举结果过滤回环、未指定、广播、组播和 IPv6，按地址去重并按名称排序。
- `interface_label_falls_back_to_the_address`：平台未提供网卡名时选择器标签回退为 IP 地址。
- `setup_stage_advances_with_usable_upstream_key_and_request`：接入引导按“已启用且配置允许模型的上游 → 有可用交集模型的活动密钥 → 收到成功代理请求或手动确认”推进；失败上游、未配置模型、禁用上游与不匹配的密钥不会误判完成。
- `setup_step_visuals_show_done_current_and_pending`：引导步骤的已完成 / 当前 / 待完成展示状态与进度一致。
- `provider_kind_order_matches_the_ui`：上游服务类型按钮顺序为 DeepSeek、OpenCode Go、OpenAI 兼容。

## 打包与发布

需要 Rust Release 工具链与 NSIS 3.x（`makensis.exe`；脚本会自动查找 PATH、`Program Files (x86)\NSIS` 和 `Program Files`，也可用 `-NsisPath` 指定）。在仓库根目录运行：

```powershell
powershell -NoProfile -ExecutionPolicy Bypass -File scripts\package.ps1
```

脚本会执行 `cargo build --release --locked`，并生成到 `dist\`（已加入 `.gitignore`）：

| 产物 | 说明 |
|---|---|
| `Vaultkey-Setup-<version>.exe` | NSIS 每用户安装器（当前版本 0.1.0）：无需管理员权限，默认安装到 `%LOCALAPPDATA%\Programs\Vaultkey`，安装向导支持简体中文 / English |
| `Vaultkey-<version>-portable.zip` | 便携版：根目录 `vaultkey.exe`、`README.md` 与 `docs\` |
| `SHA256SUMS.txt` | 上面产物的 SHA-256 校验清单 |

可用 `-SkipBuild` 复用已有的 `target\release\vaultkey.exe`，`-SkipZip` / `-SkipInstaller` 跳过对应产物。版本号取自 `Cargo.toml`，安装器脚本位于 `installer\vaultkey.nsi`。

安装器会创建开始菜单快捷方式、可选桌面快捷方式、「应用和功能」卸载注册表项和 `uninstall.exe`；卸载程序会保留 `%APPDATA%\Vaultkey` 中的用户数据。静默安装 / 卸载：

```powershell
.\dist\Vaultkey-Setup-0.1.0.exe /S /D=D:\apps\Vaultkey
D:\apps\Vaultkey\uninstall.exe /S
```

`/D=` 必须是安装器的最后一个参数。卸载前需要关闭 Vaultkey 窗口并停止后台代理，否则安装器会保留快捷方式和卸载项以便重试。安装器与可执行文件目前未签名，正式分发前应配置代码签名。

## 界面截图

| 上游服务 | 新建密钥（自定义过期时间） |
|---|---|
| ![上游服务](screenshots/providers-test.png) | ![自定义过期时间](screenshots/custom-expiry.png) |

| 表头状态筛选（默认隐藏已吊销） | 状态筛选面板 |
|---|---|
| ![表头状态筛选](screenshots/key-filter-default.png) | ![状态筛选面板](screenshots/key-filter-popover.png) |

| 上游模型列表（从 `/models` 获取，可逐条移除） | 选择模型（搜索 / 全选 / 更新列表） |
|---|---|
| ![上游模型列表](screenshots/provider-models.png) | ![选择模型](screenshots/model-select.png) |

| OpenCode Go：默认 Base URL 与自动会话头提示 |
|---|
| ![OpenCode Go 上游](screenshots/upstream-opencode-go.png) |

| 新建密钥：勾选该 key 允许的模型 |
|---|
| ![新建密钥允许模型](screenshots/new-key-dialog.png) |

| 开始使用：三步接入引导 | 第 3 步：连接客户端 |
|---|---|
| ![开始使用](screenshots/getting-started.png) | ![连接客户端](screenshots/setup-connect.png) |

| 接入完成 |
|---|
| ![接入完成](screenshots/setup-complete.png) |

| 浅色主题 |
|---|
| ![浅色主题](screenshots/theme-light.png) |

| 英文界面（浅色主题） |
|---|
| ![英文界面](screenshots/language-en.png) |

| 侧边栏按钮悬停（浅色） | 侧边栏按钮悬停（深色） |
|---|---|
| ![浅色悬停](screenshots/sidebar-hover-light.png) | ![深色悬停](screenshots/sidebar-hover-dark.png) |

| 局域网访问：选择具体监听 IP（已开启） | 选择监听 IP 对话框 |
|---|---|
| ![局域网访问](screenshots/lan-access.png) | ![选择监听 IP](screenshots/lan-ip-select.png) |

| 配置端口 |
|---|
| ![配置端口](screenshots/port-settings.png) |

| 编辑密钥（名称、允许模型、有效期、上限） | 轮换密钥确认 |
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
    forms.rs      新建 / 编辑密钥、端口设置与上游表单对话框
    client.rs     阻塞管理 API 客户端、自动拉起守护进程
    lan.rs        局域网 IP 探测、Windows 网卡枚举与防火墙放行助手
    i18n.rs       中英文文案选择（tr / tr_string）与当前界面语言
    prefs.rs      界面偏好（主题、语言、端口、局域网开关与监听 IP、接入引导确认）的本地读写，不含任何密钥
tests/
  core_and_proxy.rs
scripts/
  package.ps1    Release 构建、便携 ZIP、NSIS 安装器与 SHA-256 清单
installer/
  vaultkey.nsi   NSIS 每用户安装器脚本（简体中文 / English）
build.rs          把 assets/vaultkey.ico 嵌入 Windows 可执行文件
assets/
  vaultkey.ico    exe / 任务栏图标
  vaultkey.png    窗口图标（运行时解码）
```

桌面界面全部通过 **GPUI Kit**（`gpui-kit = 1.1.0`，`use gpui_kit::*` 与 `gpui_kit::component::*`）实现，包括 Sidebar、Button、Input、Switch、Label、Empty、Dialog、Notification、Chart 等组件；应用注册 `gpui_kit::assets::AllAssets` 以提供完整 Lucide 图标集。没有直接依赖或使用原始 `gpui` crate。

开发注意：GPUI 调试构建在无障碍树启用时会因重复的 `a11y` 节点 id 直接 panic。GPUI Kit 的 `Label` 默认用调用点生成 id，所以本仓库里被多次调用的 `labeled()` / `hint()` / `stat_card()` / `status_row()` 都显式加了唯一的父元素或 Label id；在循环或共享 helper 里新增 `Label` 时要保持这一点。

## 相关文档

- [使用指南](guide.md)
- [常见问题（FAQ）](faq.md)
- [安全模型与边界](security.md)
- [接口参考](api.md)
