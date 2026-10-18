---
description: MCP 握手与工具命名空间
---
# MCP 握手与工具命名空间

## 工具全名（写文档/写前端时必须用完整名）

- MCP：`mcp__<server>__<tool>`，常量 `mcp/mod.rs::TOOL_PREFIX = "mcp__"` + `TOOL_SEPARATOR = "__"`。
- 插件：`ex__<plugin>__<tool>`，常量 `plugins/mod.rs::TOOL_PREFIX = "ex__"` + 同名分隔符。
- **不要写「名称前缀 `<server>__`」**：省略 `mcp__` 后与插件形式无法区分，属错误描述。
- 拆分规则（`mcp/mod.rs::split_full_name`）：先剥 `mcp__`，再按**首个** `__` 切 server/tool。
  因此 **server 名不可含 `__`**（含则被切短而找不到该 server），tool 名可以含 `__`。
- 两套前缀不可重叠：同名 MCP server 与插件会产出相同工具名，上游以 400
  `the tool name is invalid or duplicated` 拒收（实测 deepseek 渠道）。

## 握手：Auto 失败要回流 Initialize

`mcp/mod.rs::connect_server` 先试 `ClientLifecycleMode::Auto`，失败再试 `ClientLifecycleMode::Initialize`。

- Auto 会先用比 server 更新的协议版本（如 `2025-11-25`）发 `server/discover` 探测。
- **旧版 SDK 会因此直接断连**，且这是 **transport 层错误，Auto 不会回落**，必须靠第二级
  Initialize 兜住（本机 `web` server 即属此类：打印 validation errors 后关闭连接）。
- 结论：改握手逻辑时**不得删掉 Initialize 回退分支**，否则老 server 会整条不可用。

## 状态机不变量

任何 `connect_many` 返回后，目标 server 必须落在终态（`connected` / `failed`），
**绝不残留 `connecting`**。兜底由 `fail_stuck_connecting` 保证；有测试
`connect_many_不残留_connecting` 与 `残留_connecting_被兜底收敛为_failed` 守着。
