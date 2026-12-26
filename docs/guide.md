# Vaultkey 使用指南

[返回 README](../README.md)

## 功能详情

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
- **端口可配置**：在「接入与状态」→「配置端口」中修改转发端口与管理 API 端口。应用后后台代理自动重启并校验新端口，失败会回退旧设置；选择保存到 `ui-settings.json`，下次启动沿用。
- **局域网访问（默认关闭）**：「接入与状态」页一键开启，自动重启后台代理并把转发端口绑定到 `0.0.0.0`；页面会显示可复制的局域网 Base URL 与更新后的调用示例，重启后保留开关状态。管理 API 始终只监听 `127.0.0.1`；代理只接受本机 / 私网 / 链路本地 / 共享地址来源。Windows 下提供「在 Windows 防火墙中放行」按钮（管理员授权，仅专用网络、本地子网、当前程序与端口）。
- **界面主题切换**：侧边栏底部一键在深色 / 浅色主题之间切换，所有 GPUI Kit 控件同步变色；选择保存在数据目录的 `ui-settings.json`，重启后保留（首次默认深色）。
- **界面语言切换**：侧边栏底部一键切换简体中文 / English，覆盖主界面、表单、弹框、通知提示与客户端连接错误；选择与主题一起保存在 `ui-settings.json`，重启后保留（首次默认中文）。上游返回的原始错误体、服务端校验 / 连接测试详情等透传信息仍保留服务端原文（当前为中文）。
- **审计**：虚拟 key 的 create / reveal（复制与查看）/ update / rotate / revoke 写入 `key_access_log`；上游 key 的 reveal 写入 `provider_access_log`。

## 安装版

0.1.0 的 Windows 安装包位于 `dist\Vaultkey-Setup-0.1.0.exe`，便携版为 `dist\Vaultkey-0.1.0-portable.zip`，同目录的 `SHA256SUMS.txt` 提供 SHA-256 校验值。

- 安装器按当前用户安装，不需要管理员权限；默认目录为 `%LOCALAPPDATA%\Programs\Vaultkey`。静默安装可用 `Vaultkey-Setup-0.1.0.exe /S /D=D:\apps\Vaultkey`（`/D=` 必须是最后一个参数）。
- 安装向导支持简体中文 / English；会创建开始菜单快捷方式、卸载程序和「应用和功能」条目；组件页可选创建桌面快捷方式；完成页可勾选运行 Vaultkey。
- 卸载请使用开始菜单中的 `Uninstall Vaultkey` 或「设置 → 应用 → 已安装的应用」。卸载前请先关闭 Vaultkey 窗口并停止后台代理；卸载会删除安装目录、快捷方式和卸载注册表项，但保留 `%APPDATA%\Vaultkey` 数据。
- 便携版解压后直接运行 `vaultkey.exe` 即可，无需安装。
- 安装器和可执行文件目前没有代码签名，Windows 可能显示 SmartScreen 提示。安装器脚本与重新打包方式见 [开发与验证](development.md#打包与发布)。

## 从源码运行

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

这两个默认端口可在界面里修改，见下文「配置端口」。

默认数据目录是 `%APPDATA%\Vaultkey`。开发或隔离测试时可以覆盖：

```powershell
.\target\debug\vaultkey.exe --data-dir D:\temp\vaultkey-data --proxy-port 18787 --admin-port 18788
.\target\debug\vaultkey.exe serve --data-dir D:\temp\vaultkey-data --proxy-port 18787 --admin-port 18788
```

选项也可以写在子命令后面（如 `vaultkey gui --data-dir …`）；也可用环境变量 `VAULTKEY_DATA_DIR`、`VAULTKEY_PROXY_PORT`、`VAULTKEY_ADMIN_PORT`、`VAULTKEY_PROXY_BIND`（如 `0.0.0.0` 或某个本机局域网 IP）。

命令行也可用 `--proxy-bind 0.0.0.0` 开启局域网监听；默认仍是 `127.0.0.1`。

## 在界面里完成第一次接入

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

## 密钥编辑与轮换

- 密钥列表每行有「复制 / 查看 / 编辑 / 吊销」按钮。已吊销的密钥不能再编辑或轮换，吊销本身不可撤销。
- 编辑对话框可修改名称、有效期（本地时间 `YYYY-MM-DD HH:MM`，留空表示永不过期）、Token 上限、每分钟请求上限；并且**不会更换密钥**，已统计的用量、上游绑定与创建时间保留。
- 保存有效期会清除创建时附带的「首次使用期限」。把 Token 上限调到当前已用量以下，密钥会立即进入预算用尽状态；提高上限或延长有效期后，只要未吊销且未过期就会恢复可用。
- 编辑对话框底部的「轮换密钥…」需要二次确认：确认后旧密钥立即失效（客户端会收到 401），新密钥自动复制到剪贴板、弹窗展示，并保留在顶部「刚刚轮换」卡片中；名称、有效期、上限和已统计用量保留。轮换不会保存上方尚未点击「保存」的修改。
- 一个密钥的上游绑定不可在界面更换。

## 配置端口

打开「接入与状态」→ 在「3 · 后台状态」右上角点「配置端口」→ 填写两个端口 → 点「应用并重启」：

- **转发端口**（默认 `8787`）：给 OpenAI 兼容客户端使用的代理端口；使用它的 Base URL 示例为 `http://127.0.0.1:<端口>/v1`（开启局域网时为页面显示的局域网地址）。
- **管理 API 端口**（默认 `8788`）：仅本机回环的 Vaultkey 管理接口端口，始终只监听 `127.0.0.1`。
- 两个端口范围均为 `1–65535`，且不能相同；保存后会自动重启后台代理，现有连接会短暂中断。
- 成功后，页面的 Base URL、curl 示例、局域网地址、状态区地址和侧边栏端口提示都会切换到新端口；`ui-settings.json` 保存端口，重启 GUI 后继续沿用。
- 如果新端口被其他程序占用或后台代理启动失败，应用会自动恢复旧端口与旧偏好，并提示错误；已停止后台代理时也可以从「后台代理未连接」页面点「配置端口」修复。
- 通过 CLI（`--proxy-port` / `--admin-port`）或环境变量（`VAULTKEY_PROXY_PORT` / `VAULTKEY_ADMIN_PORT`）显式指定的端口优先于已保存的界面偏好；要在下次正常启动继续沿用，请通过界面应用端口或设置环境变量。

## 局域网访问

在「接入与状态」页开启「允许局域网访问」后，后台代理会重启并绑定到 `0.0.0.0`；页面显示检测到的局域网 Base URL（如 `http://<本机局域网 IP>:8787/v1`），关闭开关会恢复只监听 `127.0.0.1`。管理 API 始终只监听 `127.0.0.1`。

Windows 防火墙需要放行专用网络的入站：界面提供「在 Windows 防火墙中放行」按钮，会请求管理员授权，规则仅限 `vaultkey.exe`、当前 TCP 端口、Private 配置与 LocalSubnet。若当前网络配置文件是「公用」，请改为「专用」或自行配置防火墙。

如果修改了转发端口，原防火墙规则仍对应旧端口；开启局域网访问后请重新点一次「在 Windows 防火墙中放行」。

LAN 模式是明文 HTTP，虚拟密钥会明文经过局域网，仅建议在可信专用网络使用；跨公网请使用 HTTPS 隧道或反向代理。代理只接受来自本机、私有网段、链路本地和共享地址段（含 Tailscale 的 `100.64.0.0/10`）的连接，其他公网来源返回 403。

## 相关文档

- [安全模型与边界](security.md)
- [开发与验证](development.md)
- [接口参考](api.md)
