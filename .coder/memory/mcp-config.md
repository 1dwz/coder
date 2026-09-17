# MCP 内部机制与已装载 server

路径、优先级、生效方式与字段闭集见 system 段的「工程事实」章节（源：`crates/app/src/hard_facts.rs`）和 `.coder/rules/mcp配置字段.md`；
此处只记**内部实现细节**与**本机实际装载了哪些 server**。

## 合并与热重载实现

- 合并规则在 `mcp/mod.rs::build_servers`：先读全局、再读项目，同名时项目条目**替换**全局条目（连同 `source`）。
- `McpManager::reload_if_changed()` 由 `main.rs::spawn_mcp_watch` 每 5 秒轮询调用（`MCP_WATCH_INTERVAL_SECS`）。
- 指纹 = 两个文件的（存在性 + mtime + 大小），存于 `McpManager.fingerprints: Mutex<Fingerprints>`（固定 2 槽，不随运行时间增长——符合 7x24 有界要求）。
- 变化即 `reload()`：重读两文件 → `reconcile()` 差量对账（added / changed / removed / 未变保留连接）。
- 只有 `enabled && lifecycle != lazy` 的条目在对账后才立即连接（与启动口径一致）；lazy 留给 `ensure_all_connected`（每轮任务开始会重试未连接者）。

## 写回语义

- `persist_config` 按条目 `source` 分组：全局条目写全局文件、项目条目写项目文件。
- 仅在「该来源有条目」或「该文件原本存在」时才写回，避免凭空创建空 `mcp.json`。
- 因此设置页对项目条目的启停不会把项目条目「拉平」到全局文件。

## 健康自省

- `McpManager::health_stats()` 返回 `(total, connected, idle, failed)`；`health::snapshot` 以 `mcp` 字段暴露。

## 本机已配置的 server（全局 mcp.json，共 5 个）

`%APPDATA%\coder\mcp.json`：`ida-pro-mcp`（IDA 反编译，eager）、`browser`（浏览器自动化，eager）、
`github`（远程 HTTP，eager）、`ahk`（AutoHotkey v2，lazy）、`web`（Tavily 网络搜索，eager，见下）。

### web — Tavily 网络搜索

- 位置：`D:\MyFiles\workspace\mcp-server\web-tool`（**独立仓库，非本工作区**）。
- 启动：用其自带 venv 的 python，不要用系统 python（依赖 `mcp>=1.0,<2.0` / `httpx`）。
  `command` = `...\web-tool\.venv\Scripts\python.exe`，`args` = `...\web-tool\server.py`。
- 工具均带 `mcp__web__` 前缀；**具体清单以 `GET /api/mcp/servers` 为准**，不要据本文写死。
- API 密钥：`TAVILY_API_KEYS` 环境变量（逗号分隔）优先；否则用 `server.py::get_api_keys` 里的内置兜底密钥。
  客户端做**密钥轮换**：401/403 永久标 DEAD，429/5xx 换下一个；单密钥连续 3 次失败即 DEAD。
