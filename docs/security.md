# Vaultkey 安全模型与边界

[返回 README](../README.md)

## 安全模型与边界

- **主密钥**：首次启动生成 32 字节随机主密钥；Windows 上用 DPAPI（当前用户）包裹后写入 `<data>\master.key`。非 Windows 平台退化为 0600 文件，仅适合开发。
- **加密**：上游 key 与虚拟 key 使用 ChaCha20-Poly1305 加密后存入 SQLite；每条密文使用独立随机 nonce，AAD 绑定到 `provider:<id>` / `virtual_key:<id>` 的具体字段，密文不能搬到另一行使用。
- **转发鉴权**：虚拟 key 形如 `vk_<id>_<secret>`；数据库只保存带域分离的 SHA-256 哈希与展示前缀。代理按 id 查行、常量时间比较哈希，转发路径不解密。只有虚拟 key 的「复制 / 查看」与上游的「查看密钥」才解密，且都会记录审计；创建 / 轮换 / 编辑 / 吊销也会写入审计。
- **管理 API**：只绑定 `127.0.0.1`（端口默认 8788，可在界面修改），要求 `X-Vaultkey-Admin-Token`（文件 `admin.token`，随机生成）并校验 `Host` 为本机；不发送 CORS 头。
- **局域网访问（默认关闭）**：代理默认只监听 `127.0.0.1`。通过界面开关或 `--proxy-bind 0.0.0.0` 开启后，同一局域网的设备可使用 `http://<本机局域网 IP>:8787/v1` 与虚拟密钥；代理只接受来自本机、私有网段、链路本地和共享地址段（含 Tailscale 的 `100.64.0.0/10`）的连接，其他公网来源返回 403。管理 API 不会随局域网模式对外开放。Windows 防火墙需要放行专用网络的入站（界面提供放行助手，规则限定程序、端口与 LocalSubnet）。LAN 模式是明文 HTTP，虚拟密钥会明文经过局域网，仅建议在可信的专用网络使用；跨公网请用 HTTPS 隧道或反向代理，不要把 8787 / 8788 直接映射到公网。
- **审计不是防篡改账本**：本机同用户进程可以直接改 SQLite；它用于追溯操作，不用于对抗本机管理员。
- **平台边界**：DPAPI / keychain 类保护防的是离线读取和其他用户；同一 Windows 账户下运行的恶意程序、远控或调试器仍可能在程序解密时拿到密钥。剪贴板内容也可能被剪贴板历史、云同步或其他程序读取。
- **只统计经过代理的流量**：任何直连上游、不经 Vaultkey 本机（或已开启的局域网）代理的客户端都不会被计入用量。
- **Token 预算是软上限**：转发前检查 `已用量 < 上限`，完成后按上游返回的 usage 累加；多个并发请求、单次很大的 `max_tokens` 可能让实际用量略微超过上限，下一次请求才会被 429 拒绝。上游缺失 usage 的请求会记入 `missing_usage_requests` 并在界面标注，不当作 0 成功样本。
- 不要把这些回环端口直接暴露到公网。

## 数据文件

全部在数据目录（默认 `%APPDATA%\Vaultkey`）：

| 文件 | 说明 |
|---|---|
| `vaultkey.db`（及 WAL） | SQLite：provider、virtual_key、usage_record、usage_daily、key_access_log |
| `master.key` | Windows 上为 DPAPI 包裹后的主密钥 |
| `admin.token` | 本地管理 API 令牌 |
| `daemon.log` | GUI 拉起的后台代理日志 |
| `ui-settings.json` | 界面主题、语言、端口偏好与局域网访问开关（非敏感；缺失或损坏时使用默认值） |

**备份提示**：只复制数据库到另一台机器并不能恢复上游 / 虚拟 key（主密钥不随数据库迁移）；丢失 Windows 账户或主密钥后上游 key 需要重新录入。

## 当前范围（v0.1.0 有意不做 / 未做）

- 仅 OpenAI 兼容的 Chat Completions（流式与非流式）和 `/models`；OpenAI Responses API、Anthropic Messages、Gemini 原生协议、Embeddings / 图片 / 音频不在这一版。
- 一个虚拟 key 绑定一个上游；上游与 key 各有允许模型白名单，请求的 `model` 必须同时命中两者，空列表默认拒绝。暂不支持多上游 fallback / 模型别名路由。
- 不计算费用；不提供按模型拆分的历史报表。
- 暂未内置 HTTPS / TLS 与设备绑定 / mTLS；LAN 模式是明文 HTTP，只适合可信的专用网络，跨公网请用 HTTPS 隧道或反向代理。
- 已创建的密钥不能在界面更换绑定的上游服务；吊销不可撤销，已吊销的密钥不能编辑或轮换。
- 已提供每用户 NSIS 安装包与便携 ZIP（均未签名）；未做托盘图标、开机自启与自动更新。关闭窗口不会停止后台代理；需要停止时用「接入与状态」页的按钮（或管理 API `/admin/shutdown`）。
- GUI 只在 Windows 上实际跑过；Linux / macOS 的无头守护进程路径可编译但未实测。

## 相关文档

- [使用指南](guide.md)
- [开发与验证](development.md)
- [接口参考](api.md)
