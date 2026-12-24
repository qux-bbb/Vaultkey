# Vaultkey 接口参考

[返回 README](../README.md)

## 管理 API

所有 `/admin/*` 需要 `X-Vaultkey-Admin-Token`，仅回环访问。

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

## 代理端点

代理端口默认 `http://127.0.0.1:8787`：

- `POST /v1/chat/completions`（也接受 `/chat/completions`）
- `GET /v1/models`（也接受 `/models`）
- `GET /health`

认证头为 `Authorization: Bearer vk_…`。

## 相关文档

- [使用指南](guide.md)
- [安全模型与边界](security.md)
- [开发与验证](development.md)
