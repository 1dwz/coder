---
description: MCP 配置字段与热重载口径
inject: full
---
# MCP 配置字段

位置/生效见内置规则「工程事实」（`crates/app/resources/rules/engineering-facts.md`，
经 `{{project_context}}` 全量注入）

字段(多写忽略; `mcp/mod.rs::McpServerConfig`):
- `command`:stdio 子进程 / `url`:streamable HTTP,二选一
- `args`:string[],仅 stdio
- `env`:map,仅 stdio,追加进环境
- `headers`:map,仅 HTTP
- `enabled`:bool,缺省 true;false 不连接不暴露工具
- `lifecycle`:eager(缺省,启动即连)/lazy(首任务前连);!= Some("lazy") 即 eager
- `requestTimeoutMs`:ms,连接与调用共用;缺省 30s/60s;**0 = 不限时**(有耗时的 MCP 工具必配它,见下)
- `idleTimeout`:容错字段,不生效(#[allow(dead_code)])
- 顶层键 mcpServers(兼容 pi/Claude Desktop)

约束:
- `requestTimeoutMs` 三分支语义(不可合并):未配置 -> 回落默认;正数 -> 用它;**`0` -> 不限时**(`None`)。实现 `mcp::run_with_timeout`,三处调用点(握手/`tools/list`/`call_tool`)共用。改前 `0` 被当成 0 毫秒,无「不限时」这一档
- 编码:统一经 encoding::decode_file_bytes 读取(UTF-8 无 BOM/UTF-8 BOM/带 BOM 的 UTF-16、UTF-32 都正确解码);旧的「BOM/UTF-16 使解析失败、整份静默丢弃」是 read_to_string 时代的缺陷,已修。但保存一律 UTF-8 无 BOM——**无 BOM 的 UTF-16** 会被当成含 NUL 的 UTF-8,JSON 解析失败后整份配置静默作废
- 命名空间:MCP mcp__<server>__<tool>(TOOL_PREFIX="mcp__"、TOOL_SEPARATOR="__"),插件 ex__<plugin>__<tool>;同名即撞名,400 the tool name is invalid or duplicated 拒收(deepseek)
- 单 server 连接失败只标 failed 记原因,不阻塞;每轮任务开始 ensure_all_connected 重试
- 写回只写来源文件(项目/全局),仅当该来源有条目或文件已存在

端点:GET /api/mcp/servers(真实状态/工具清单)、POST /api/mcp/reload(强制重载)、POST /api/mcp/servers/:name/reconnect|stop|enabled

排查:
1. GET /api/mcp/servers 看 status/error
2. 未生效:查实际端口、指纹周期任务或 /api/mcp/reload
3. 项目级:.coder/mcp.json 存在,工作目录/CODER_PROJECT_DIR 指向工作区根
4. 全消失:疑 JSON 坏或**无 BOM 的 UTF-16**保存(见「约束」编码条);UTF-8 BOM 与带 BOM 的 UTF-16 不再是成因
