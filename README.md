# Vaultkey

本地 AI API key 保险库与网关：用 **Rust + GPUI Kit** 写的桌面应用，把上游模型的真实 API key 加密保存在本机，签发可随时复制的虚拟 key，并通过本地 OpenAI 兼容代理按 key 统计 token 用量。

![Vaultkey 密钥页：按 key 的用量与近 14 天 Token 图表](docs/screenshots/keys-usage.png)

> 当前为 v0.1.0 第一版，Windows 优先；Linux / macOS 可以编译，但远程/无头使用不在这一版的验证范围内。

## 这一版能做什么

- **图形化管理上游服务**：添加 / 编辑 / 删除 / 启停 DeepSeek、OpenCode Go 以及通用 OpenAI 兼容上游类型；上游 API key 只显示尾号。
- **DeepSeek 当前模型快捷选择**：DeepSeek 类型默认填入 `deepseek-flash`，并在默认模型输入框下方提供 `deepseek-flash` / `deepseek-v4-pro` 两个快捷按钮（仍可手动填写其他兼容模型）。
- **测试连接**：优先 `GET {base_url}/models`，不可用时用默认模型发一条 `max_tokens=1` 的最小 Chat 请求；成功与失败结果（状态、耗时、原始错误体）直接显示在界面里。
- **查看上游密钥**：配置后可随时点服务卡片上的「查看密钥」再次查看并复制真实 API key；每次查看都会记入 `provider_access_log`。
- **虚拟 key**：创建、随时**再次复制**、查看完整值、编辑名称 / 有效期 / Token 上限 / 每分钟请求上限、轮换密钥、一键吊销；有效期支持 `24 小时 / 7 天 / 30 天 / 自定义本地日期时间 / 永不过期`。编辑不会更换密钥；轮换会立即作废旧密钥并展示新密钥，名称、有效期、上限和已统计用量保留。
- **新密钥始终可见**：创建或轮换后的完整密钥除了弹出确认框，还会保留在密钥页顶部的「刚刚创建 / 刚刚轮换」卡片里（可再次复制，或点「隐藏」关闭；本次运行期间有效），列表里也有带文字的「复制 / 查看 / 编辑 / 吊销」按钮。
- **应用图标**：`assets/vaultkey.ico` 同时嵌入 Windows 可执行文件资源，并作为窗口 / 任务栏图标显示。
- **临时密钥预设**：24 小时有效 + 创建后 1 小时内必须首次使用；界面有“临时”标签。
- **OpenAI 兼容本地代理**：`POST /v1/chat/completions`（流式 / 非流式）与 `GET /v1/models` 透传；用虚拟 key 换掉真实上游 key。
- **用量统计**：按 key 统计请求数、输入 / 输出 / 总 token、缓存命中 token；流式请求自动注入 `stream_options.include_usage=true` 并增量解析 SSE 中的 usage，不缓冲整条响应。
- **用量可视化**：密钥页展示近 14 天 Token 柱状图与每个 key 的累计用量。
- **自定义请求头**：在“附加请求头”里填 JSON，例如 OpenCode Go 的会话头 `{"x-opencode-session":"…"}`；测试连接与转发都会带上。
- **桌面优先的进程模型**：GUI 自动拉起后台 `vaultkey serve`，关闭窗口后代理继续工作；在“接入与状态”页可手动停止后台；离线时可一键重新启动。
- **局域网访问（默认关闭）**：「接入与状态」页一键开启，自动重启后台代理并把转发端口绑定到 `0.0.0.0`；页面会显示可复制的局域网 Base URL 与更新后的调用示例，重启后保留开关状态。管理 API 始终只监听 `127.0.0.1`；代理只接受本机 / 私网 / 链路本地 / 共享地址来源。Windows 下提供「在 Windows 防火墙中放行」按钮（管理员授权，仅专用网络、本地子网、当前程序与端口）。
- **界面主题切换**：侧边栏底部一键在深色 / 浅色主题之间切换，所有 GPUI Kit 控件同步变色；选择保存在数据目录的 `ui-settings.json`，重启后保留（首次默认深色）。
- **界面语言切换**：侧边栏底部一键切换简体中文 / English，覆盖主界面、表单、弹框、通知提示与客户端连接错误；选择与主题一起保存在 `ui-settings.json`，重启后保留（首次默认中文）。上游返回的原始错误体、服务端校验 / 连接测试详情等透传信息仍保留服务端原文（当前为中文）。
- **审计**：虚拟 key 的 create / reveal（复制与查看）/ rotate / revoke 写入 `key_access_log`；上游 key 的 reveal 写入 `provider_access_log`。

## 快速开始

需要 Windows 10+、MSVC Rust 工具链（`cargo` / `rustc` 1.90+）以及 Visual Studio C++ Build Tools。

```powershell
cargo build
.\target\debug\vaultkey.exe
# 或者
cargo run
```

不带参数默认启动桌面界面（`gui` 子命令仍可显式使用）。首次启动时 GUI 会自动拉起后台守护进程 `vaultkey serve`。默认端口：

| 用途 | 地址 |
|---|---|
| 转发入口（给客户端用） | `http://127.0.0.1:8787/v1` |
| 管理 API（仅回环，需令牌） | `http://127.0.0.1:8788/admin` |

转发入口默认只监听本机；需要让手机或局域网电脑访问时，可在「接入与状态」页开启局域网访问，或在启动时加 `--proxy-bind 0.0.0.0`。管理 API 始终只监听 `127.0.0.1`。

默认数据目录是 `%APPDATA%\Vaultkey`。开发或隔离测试时可以覆盖：

```powershell
.\target\debug\vaultkey.exe --data-dir D:\temp\vaultkey-data --proxy-port 18787 --admin-port 18788
.\target\debug\vaultkey.exe serve --data-dir D:\temp\vaultkey-data --proxy-port 18787 --admin-port 18788
```

选项也可以写在子命令后面（如 `vaultkey gui --data-dir …`）；也可用环境变量 `VAULTKEY_DATA_DIR`、`VAULTKEY_PROXY_PORT`、`VAULTKEY_ADMIN_PORT`、`VAULTKEY_PROXY_BIND`（如 `0.0.0.0` 或某个本机局域网 IP）。

### 在界面里完成第一次接入

1. 打开「上游服务」→「添加上游服务」，填写名称、类型、Base URL、API key；Base URL 要带到版本前缀，例如 DeepSeek：`https://api.deepseek.com/v1`。DeepSeek 当前可选模型为 `deepseek-flash`、`deepseek-v4-pro`：默认模型会自动填入 `deepseek-flash`，也可以点下方的快捷模型按钮切换，或手动输入其他兼容模型名。
2. 需要透传自定义请求头时，在「附加请求头」填入 JSON 对象，然后保存。
3. 在服务卡片上点「测试连接」，看到绿色结果即表示 key 与网络可用。
4. 打开「密钥」→「新建密钥」：选择上游、有效期和可选上限，点「创建并复制」。完整 key 已放入剪贴板，同时会弹出一次完整值；之后随时可以点列表里的「复制」或眼睛图标再次查看。
5. 在「接入与状态」页复制 Base URL 和调用示例；把客户端的 Base URL 指向 `http://127.0.0.1:8787/v1`，API key 换成 `vk_…` 虚拟密钥。
6. 需要让同一局域网的手机或电脑使用时，在「接入与状态」页开启「允许局域网访问」，Windows 下按提示点「在 Windows 防火墙中放行」并同意管理员授权，然后把 Base URL 换成页面显示的局域网地址。跨公网访问请自行配置 HTTPS 隧道或反向代理，不要直接做端口映射。

最小调用示例：

```powershell
curl.exe http://127.0.0.1:8787/v1/chat/completions `
  -H "Authorization: Bearer vk_…" `
  -H "Content-Type: application/json" `
  -d '{"model":"deepseek-flash","messages":[{"role":"user","content":"你好"}]}'
```

## 安全模型与边界

- **主密钥**：首次启动生成 32 字节随机主密钥；Windows 上用 DPAPI（当前用户）包裹后写入 `<data>\master.key`。非 Windows 平台退化为 0600 文件，仅适合开发。
- **加密**：上游 key 与虚拟 key 使用 ChaCha20-Poly1305 加密后存入 SQLite；每条密文使用独立随机 nonce，AAD 绑定到 `provider:<id>` / `virtual_key:<id>` 的具体字段，密文不能搬到另一行使用。
- **转发鉴权**：虚拟 key 形如 `vk_<id>_<secret>`；数据库只保存带域分离的 SHA-256 哈希与展示前缀。代理按 id 查行、常量时间比较哈希，转发路径不解密。只有虚拟 key 的「复制 / 查看」与上游的「查看密钥」才解密，且都会记录审计；创建 / 轮换 / 编辑 / 吊销也会写入审计。
- **管理 API**：只绑定 `127.0.0.1`，要求 `X-Vaultkey-Admin-Token`（文件 `admin.token`，随机生成）并校验 `Host` 为本机；不发送 CORS 头。
- **局域网访问（默认关闭）**：代理默认只监听 `127.0.0.1`。通过界面开关或 `--proxy-bind 0.0.0.0` 开启后，同一局域网的设备可使用 `http://<本机局域网 IP>:8787/v1` 与虚拟密钥；代理只接受来自本机、私有网段、链路本地和共享地址段（含 Tailscale 的 `100.64.0.0/10`）的连接，其他公网来源返回 403。管理 API 不会随局域网模式对外开放。Windows 防火墙需要放行专用网络的入站（界面提供放行助手，规则限定程序、端口与 LocalSubnet）。LAN 模式是明文 HTTP，虚拟密钥会明文经过局域网，仅建议在可信的专用网络使用；跨公网请用 HTTPS 隧道或反向代理，不要把 8787 / 8788 直接映射到公网。
- **审计不是防篡改账本**：本机同用户进程可以直接改 SQLite；它用于追溯操作，不用于对抗本机管理员。
- **平台边界**：DPAPI / keychain 类保护防的是离线读取和其他用户；同一 Windows 账户下运行的恶意程序、远控或调试器仍可能在程序解密时拿到密钥。剪贴板内容也可能被剪贴板历史、云同步或其他程序读取。
- **只统计经过代理的流量**：任何直连上游、不经 Vaultkey 本机（或已开启的局域网）代理的客户端都不会被计入用量。
- **Token 预算是软上限**：转发前检查 `已用量 < 上限`，完成后按上游返回的 usage 累加；多个并发请求、单次很大的 `max_tokens` 可能让实际用量略微超过上限，下一次请求才会被 429 拒绝。上游缺失 usage 的请求会记入 `missing_usage_requests` 并在界面标注，不当作 0 成功样本。
- 不要把这些回环端口直接暴露到公网。

数据文件（全部在数据目录）：

| 文件 | 说明 |
|---|---|
| `vaultkey.db`（及 WAL） | SQLite：provider、virtual_key、usage_record、usage_daily、key_access_log |
| `master.key` | Windows 上为 DPAPI 包裹后的主密钥 |
| `admin.token` | 本地管理 API 令牌 |
| `daemon.log` | GUI 拉起的后台代理日志 |
| `ui-settings.json` | 界面主题、语言与局域网访问开关（非敏感；缺失或损坏时使用默认值） |

备份提示：只复制数据库到另一台机器并不能恢复上游 / 虚拟 key（主密钥不随数据库迁移）；丢失 Windows 账户或主密钥后上游 key 需要重新录入。

## 当前范围（v0.1.0 有意不做 / 未做）

- 仅 OpenAI 兼容的 Chat Completions（流式与非流式）和 `/models`；OpenAI Responses API、Anthropic Messages、Gemini 原生协议、Embeddings / 图片 / 音频不在这一版。
- 一个虚拟 key 绑定一个上游；暂不支持多上游 fallback / 模型别名路由。
- 不计算费用；不提供按模型拆分的历史报表。
- 暂未内置 HTTPS / TLS 与设备绑定 / mTLS；LAN 模式是明文 HTTP，只适合可信的专用网络，跨公网请用 HTTPS 隧道或反向代理。
- 已创建的密钥不能在界面更换绑定的上游服务；吊销不可撤销，已吊销的密钥不能编辑或轮换。
- 未做托盘图标、开机自启、安装包与自动更新。关闭窗口不会停止后台代理；需要停止时用「接入与状态」页的按钮（或管理 API `/admin/shutdown`）。
- GUI 只在 Windows 上实际跑过；Linux / macOS 的无头守护进程路径可编译但未实测。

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

### 界面截图

| 添加上游并测试连接 | 新建密钥（自定义过期时间） |
|---|---|
| ![上游测试](docs/screenshots/providers-test.png) | ![自定义过期时间](docs/screenshots/custom-expiry.png) |

| DeepSeek 模型快捷选择（默认 `deepseek-flash`） |
|---|
| ![DeepSeek 模型](docs/screenshots/deepseek-models.png) |

| 浅色主题 |
|---|
| ![浅色主题](docs/screenshots/theme-light.png) |

| 英文界面（浅色主题） |
|---|
| ![英文界面](docs/screenshots/language-en.png) |

| 局域网访问（已开启） |
|---|
| ![局域网访问](docs/screenshots/lan-access.png) |

| 编辑密钥（名称、有效期、上限） | 轮换密钥确认 |
|---|---|
| ![编辑密钥](docs/screenshots/key-edit.png) | ![轮换确认](docs/screenshots/key-rotate-confirm.png) |

| 吊销确认 | 接入与状态 |
|---|---|
| ![吊销确认](docs/screenshots/revoke-confirm.png) | ![接入与状态](docs/screenshots/guide.png) |

### 代码结构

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
    forms.rs      新建密钥与上游表单对话框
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

## 管理 API 一览

所有 `/admin/*` 需要 `X-Vaultkey-Admin-Token`，仅回环。

| 方法 | 路径 | 说明 |
|---|---|---|
| GET | `/health` | 无令牌健康检查（GUI 用来探测后台） |
| GET | `/admin/overview` | 计数、端口、保护模式、启动时间 |
| GET / POST | `/admin/providers` | 列表 / 创建（`api_key` 只在写入时提交，不返回） |
| PATCH / DELETE | `/admin/providers/{id}` | 更新 / 删除（仍被虚拟 key 引用时 409） |
| POST | `/admin/providers/{id}/test` | 测试连接，返回 `TestResult` |
| POST | `/admin/providers/{id}/reveal` | 解密返回上游真实 API key，并写入 `provider_access_log` |
| GET / POST | `/admin/keys` | 列表（不含明文）/ 创建（响应含 `secret`） |
| GET | `/admin/keys/{id}` | 详情（不含明文） |
| PATCH | `/admin/keys/{id}` | 编辑名称、有效期、Token 上限、每分钟上限（全量字段；已吊销拒绝；保存有效期会清除创建时的首次使用期限） |
| POST | `/admin/keys/{id}/reveal` | 解密返回完整 key，写 `reveal` 审计（界面的复制与查看都走它） |
| POST | `/admin/keys/{id}/rotate` | 轮换密钥并立即作废旧 key |
| POST | `/admin/keys/{id}/revoke` | 吊销 |
| GET | `/admin/keys/{id}/usage?days=30` | 该 key 的每日用量与累计 |
| GET | `/admin/usage/daily?days=14` | 全局每日用量（首页图表） |
| GET | `/admin/audit?key_id=&limit=` | 审计记录 |
| POST | `/admin/shutdown` | 停止后台守护进程 |

代理端口：`POST /v1/chat/completions`（也接受 `/chat/completions`）、`GET /v1/models`（也接受 `/models`）、`GET /health`。认证头为 `Authorization: Bearer vk_…`。
