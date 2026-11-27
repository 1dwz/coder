---
description: MCP 配置字段与热重载口径
alwaysApply: true
---
# MCP 配置字段

位置与生效方式见 `crates/common/build-in-rules/coder-config-facts.md`（宿主规则，
每轮作为 `<capabilities>` 的条目列出，按需 `use_skill` 读取）。

字段（多写忽略；实现 `mcp/config.rs::McpServerConfig`）：

| 字段 | 含义 |
|---|---|
| `command` / `url` | stdio 子进程 / streamable HTTP，二选一 |
| `args` / `env` | 仅 stdio；`env` 追加进环境 |
| `headers` | 仅 HTTP |
| `enabled` | 缺省 true；false 不连接、不暴露工具 |
| `lifecycle` | `eager`（缺省，启动即连）/ `lazy`（**不自动连接**，工具不预先下发；模型调 `mcp_reconnect` 连接后，其工具从**下一个工具轮**起可用） |
| `whenUse` | 一句话「什么时候该连它」；只影响**展示**，不参与连接/超时/生命周期。归一唯一实现 `McpServerConfig::when_use_text`（折叠空白 + 按 `mcp::MAX_WHEN_USE_CHARS` 截断，空串 = 未配置） |
| `requestTimeoutMs` | 连接与调用共用；缺省 30s/60s；**`0` = 不限时**。三分支不可合并，实现 `mcp::run_with_timeout`（握手 / `tools/list` / `call_tool` 三处共用） |
| 顶层键 | `mcpServers`（兼容 pi / Claude Desktop） |

约束：

- 编码统一经 `encoding::decode_file_bytes` 读（UTF-8 BOM / 带 BOM 的 UTF-16、UTF-32 都正确解码）；
  保存一律 UTF-8 无 BOM。**无 BOM 的 UTF-16** 会被当成含 NUL 的 UTF-8，解析失败后整份配置静默作废。
- 命名空间：MCP `mcp__<server>__<tool>`，插件 `ex__<plugin>__<tool>`；同名会被上游 400 拒收。
- 单 server 连接失败只标 failed 记原因，不阻塞；每轮任务开始 `ensure_eager_connected` 只重试 **eager**。
- 写回只写来源文件（项目 / 全局），仅当该来源有条目或文件已存在。
- 项目级 `.coder/mcp.json` 按**会话 cwd** 解析（与规则 / 记忆同口径），不是宿主启动目录。

端点：`GET /api/mcp/servers`（真实状态与工具清单）、`POST /api/mcp/reload`、
`POST /api/mcp/servers/:name/reconnect|stop|enabled`。

排查顺序：① `GET /api/mcp/servers` 看 status/error；② 未生效查实际端口、指纹周期任务或手动 reload；
③ 全消失疑 JSON 坏或**无 BOM 的 UTF-16** 保存；④「模型说没有某 MCP 工具」先看它是否 lazy 且未连接
（按需语义下这是**预期**）；⑤ 上下文段看不到 `whenUse` 先确认键名拼写，既有会话不重写已注入的段。
