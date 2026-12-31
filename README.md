# Vaultkey

本地 AI API key 保险库与网关：用 **Rust + GPUI Kit** 把上游模型的真实 API key 加密保存在本机，签发可随时复制的虚拟 key，并通过本地 OpenAI 兼容代理按 key 统计 token 用量。

![Vaultkey 密钥页：按 key 的用量与近 14 天 Token 图表](docs/screenshots/keys-usage.png)

> 当前为 v0.1.0 第一版，Windows 优先；Linux / macOS 可以编译，但 GUI 未实测。

## 主要功能

- **上游管理**：支持 DeepSeek、OpenCode Go 与通用 OpenAI 兼容上游；新建时分别默认填入 `https://api.deepseek.com/v1`、`https://opencode.ai/zen/go/v1` 与示例网关地址 `https://gateway.example/v1`。可从上游 `/models` 实际获取模型列表、勾选允许使用的模型，测试连接并再次查看已保存的 API key。
- **OpenCode Go 会话头**：自动附带必需的 `x-opencode-session`。优先使用「附加请求头」中显式配置的同名 header，其次透传下游客户端请求里的同名 header，没有时使用按虚拟密钥稳定的会话 ID；连接测试、从上游获取模型与转发都会带上。
- **虚拟密钥**：创建、再次复制 / 查看、编辑名称 / 有效期 / Token 上限 / 每分钟请求上限、选择允许使用的模型、轮换与吊销；表头支持点击排序与状态多选筛选（默认隐藏已吊销密钥）。
- **代理与统计**：本地 OpenAI 兼容代理（`/v1/chat/completions`、`/v1/models`）；请求的 `model` 必须在该上游与该 key 允许模型的交集内，`/v1/models` 只返回这个交集；按 key 统计请求数与输入 / 输出 / 总 Token，并标记缺少 usage 的请求。
- **局域网访问与多网卡选择**：默认关闭；开启后默认监听所有网卡（`0.0.0.0`），也可在「监听 IP」中选择某个已启用网卡的 IPv4 地址，只开放该地址上的代理端口；选择会记住并在下次启动恢复，切换失败自动回滚。管理 API 始终只监听回环地址；Windows 提供防火墙放行助手。
- **首次接入引导**：尚未完成接入时默认进入「开始使用」三步引导（上游服务 → 虚拟密钥 → 连接客户端）；当前步骤展开并突出主操作，后续步骤置灰并说明前置条件。保存上游、创建密钥后会提示下一步；收到第一条成功的代理请求或手动确认后引导收起，下次启动直接进入密钥页。
- **桌面体验**：深色 / 浅色主题、简体中文 / English 界面切换、Windows 应用图标；可在「接入与状态」页配置转发端口与管理 API 端口（自动重启并持久化）。

## 下载与安装

从 [GitHub Releases](https://github.com/qux-bbb/Vaultkey/releases/tag/v0.1.0) 下载 Windows 0.1.0：

| 文件 | 说明 |
|---|---|
| [Vaultkey-Setup-0.1.0.exe](https://github.com/qux-bbb/Vaultkey/releases/download/v0.1.0/Vaultkey-Setup-0.1.0.exe) | 安装版，推荐大多数用户使用 |
| [Vaultkey-0.1.0-portable.zip](https://github.com/qux-bbb/Vaultkey/releases/download/v0.1.0/Vaultkey-0.1.0-portable.zip) | 便携版，解压即用 |
| [SHA256SUMS.txt](https://github.com/qux-bbb/Vaultkey/releases/download/v0.1.0/SHA256SUMS.txt) | 安装版与便携版的 SHA-256 校验值 |

**安装版**：下载后双击运行，按向导完成安装（简体中文 / English），无需管理员权限。默认安装到 `%LOCALAPPDATA%\Programs\Vaultkey`，会创建开始菜单快捷方式和卸载程序，桌面快捷方式可选。

**便携版**：下载后解压 zip，直接运行其中的 `vaultkey.exe`，无需安装。

安装包与可执行文件尚未签名，Windows 可能弹出 SmartScreen 提示。卸载不会删除 `%APPDATA%\Vaultkey` 中的密钥与用量数据。下载后可用 `Get-FileHash .\Vaultkey-Setup-0.1.0.exe -Algorithm SHA256` 对照 `SHA256SUMS.txt` 校验。开发构建与重新打包步骤见 [开发与验证](docs/development.md#打包与发布)。

## 第一次接入

1. 在「上游服务」添加上游，填写 Base URL 与 API key，并用「测试连接」确认可用。
2. 在「密钥」创建虚拟 key，复制 `vk_…`。
3. 在「接入与状态」复制 Base URL 与调用示例，把客户端的 API key 换成虚拟 key。

更细的首次接入步骤、`curl` 示例、CLI 参数与各功能行为见 [详细使用指南](docs/guide.md)。

## 安全摘要

- 真实上游 key 与虚拟 key 使用 ChaCha20-Poly1305 加密存入本机 SQLite；Windows 上主密钥由当前用户的 DPAPI 保护。
- 管理 API 只绑定 `127.0.0.1`，需要本地 `admin.token` 并校验 `Host`。
- 只统计经过 Vaultkey 代理的流量；Token 上限是软上限，并发请求可能让实际用量略微超出。
- 数据目录默认 `%APPDATA%\Vaultkey`；完整数据文件与备份提示见 [安全模型与边界](docs/security.md)。

## 更多文档

- [使用指南](docs/guide.md)：功能清单、从源码运行、首次接入、CLI / 环境变量、局域网与界面设置
- [常见问题（FAQ）](docs/faq.md)：管理端口为什么存在等常见疑问
- [安全模型与边界](docs/security.md)：加密与鉴权、LAN 限制、数据文件、当前范围
- [开发与验证](docs/development.md)：构建检查、安装包打包、测试清单、界面截图、代码结构
- [接口参考](docs/api.md)：管理 API 与代理端点
