# Vaultkey 接口参考

[返回 README](../README.md)

## 管理 API

所有 `/admin/*` 需要 `X-Vaultkey-Admin-Token`，仅回环访问。

| 方法 | 路径 | 说明 |
|---|---|---|
| GET | `/health` | 无令牌健康检查（GUI 用来探测后台） |
| GET | `/admin/overview` | 计数（`total_requests` 与 `successful_requests` 等）、端口、保护模式、启动时间 |
| GET / POST | `/admin/providers` | 列表 / 创建（`api_key` 只在写入时提交，不返回）；`allowed_models` 为允许模型数组，空数组表示禁止转发 |
| POST | `/admin/providers/models` | 用当前 `kind`、`base_url`、`extra_headers` 和 `api_key`（或 `provider_id` 对应的已保存 API key）请求上游 `/models`，返回 `{ "models": ["id", …] }`；`kind` 可省略，指定已保存 `provider_id` 时回退为已保存的类型。`kind=opencode_go` 会自动附带 `x-opencode-session`。上游失败或无法解析返回 502 `models_fetch_failed` |
| PATCH / DELETE | `/admin/providers/{id}` | 更新 / 删除（仍被虚拟 key 引用时 409）；PATCH 可用 `allowed_models` 数组替换允许模型 |
| POST | `/admin/providers/{id}/test` | 测试连接，返回 `TestResult` |
| POST | `/admin/providers/{id}/reveal` | 解密返回上游真实 API key，并写入 `provider_access_log` |
| GET / POST | `/admin/keys` | 列表（不含明文）/ 创建（响应含 `secret`）；`allowed_models` 必须是所属上游允许模型的子集，空数组表示禁止调用 |
| GET | `/admin/keys/{id}` | 详情（不含明文） |
| PATCH | `/admin/keys/{id}` | 编辑名称、有效期、Token 上限、每分钟上限、`allowed_models`（全量字段；已吊销拒绝；保存有效期会清除创建时的首次使用期限） |
| POST | `/admin/keys/{id}/reveal` | 解密返回完整 key，写 `reveal` 审计（界面的复制与查看都走它） |
| POST | `/admin/keys/{id}/rotate` | 轮换密钥并立即作废旧 key |
| POST | `/admin/keys/{id}/revoke` | 吊销 |
| GET | `/admin/keys/{id}/usage?days=30` | 该 key 的每日用量与累计 |
| GET | `/admin/usage/daily?days=14` | 全局每日用量（首页图表） |
| GET | `/admin/audit?key_id=&limit=` | 审计记录 |
| POST | `/admin/shutdown` | 停止后台守护进程 |

## 代理端点

代理端口默认 `http://127.0.0.1:8787`：

- `POST /v1/chat/completions`（也接受 `/chat/completions`）：`model` 必填，必须属于「上游允许模型 ∩ 当前 key 允许模型」；缺失返回 `400 invalid_request`，不允许返回 `403 model_not_allowed`，允许时模型名原样转发上游。
- `GET /v1/models`（也接受 `/models`）：返回当前虚拟 key 的有效允许模型（OpenAI `list` 格式），不是上游原始 `/models` 的透传；无可用模型时返回空 `data`。
- `GET /health`

认证头为 `Authorization: Bearer vk_…`。

上游请求会按类型附加必要请求头：OpenCode Go 使用 `x-opencode-session`（显式附加请求头优先，其次透传下游同名 header，否则按虚拟密钥生成稳定回退值）；连接测试和模型拉取同样遵守这一规则。

## 相关文档

- [使用指南](guide.md)
- [常见问题（FAQ）](faq.md)
- [安全模型与边界](security.md)
- [开发与验证](development.md)
