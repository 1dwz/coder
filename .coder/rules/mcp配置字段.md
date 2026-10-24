---
description: MCP 配置字段与热重载口径
alwaysApply: true
---
# MCP 配置字段

位置/生效见「工程事实」段（`crates/app/src/prompt_builtin.rs::ENGINEERING_FACTS`，
作为 system 模板的 `engineering_facts` 变量每轮全量注入）

字段(多写忽略; `mcp/mod.rs::McpServerConfig`):
- `command`:stdio 子进程 / `url`:streamable HTTP,二选一
- `args`:string[],仅 stdio
- `env`:map,仅 stdio,追加进环境
- `headers`:map,仅 HTTP
- `enabled`:bool,缺省 true;false 不连接不暴露工具
- `lifecycle`:eager(缺省,启动即连)/**lazy(按需)**;!= Some("lazy") 即 eager
  - lazy(2026-10-11 改语义)=**不自动连接**(启动不连、任务开始也不连),其工具**不预先下发**;
    模型从首轮上下文的「可按需加载的 MCP server」段得知清单,调 `mcp_reconnect(server=名)`
    连接后,其工具从**下一个工具轮**起可用(靠 `McpManager::revision` → `CapabilitySnapshot`)
  - 改前 lazy=「首任务前连」,与 eager 的实际差别只剩晚几秒,而工具一样全量注入
- `whenUse`:string,可选,一句话说明「什么时候该连接这个 server」;只影响**展示**(首轮上下文段渲染成
  `- 名（传输）：提示`、`GET /api/mcp/servers` 的 `whenUse` 字段、设置页 MCP 卡片),
  **不参与**连接/超时/生命周期;进上下文前折叠空白(换行不撑坏列表)+ 按 200 字符截断(`mcp::MAX_WHEN_USE_CHARS`),
  未配置/空串/纯空白 = 未配置(不留空尾巴);归一唯一实现在 `McpServerConfig::when_use_text`
- `requestTimeoutMs`:ms,连接与调用共用;缺省 30s/60s;**0 = 不限时**(有耗时的 MCP 工具必配它,见下)
- `idleTimeout`:容错字段,不生效(#[allow(dead_code)])
- 顶层键 mcpServers(兼容 pi/Claude Desktop)

约束:
- `requestTimeoutMs` 三分支语义(不可合并):未配置 -> 回落默认;正数 -> 用它;**`0` -> 不限时**(`None`)。实现 `mcp::run_with_timeout`,三处调用点(握手/`tools/list`/`call_tool`)共用。改前 `0` 被当成 0 毫秒,无「不限时」这一档
- 编码:统一经 encoding::decode_file_bytes 读取(UTF-8 无 BOM/UTF-8 BOM/带 BOM 的 UTF-16、UTF-32 都正确解码);旧的「BOM/UTF-16 使解析失败、整份静默丢弃」是 read_to_string 时代的缺陷,已修。但保存一律 UTF-8 无 BOM——**无 BOM 的 UTF-16** 会被当成含 NUL 的 UTF-8,JSON 解析失败后整份配置静默作废
- 命名空间:MCP mcp__<server>__<tool>(TOOL_PREFIX="mcp__"、TOOL_SEPARATOR="__"),插件 ex__<plugin>__<tool>;同名即撞名,400 the tool name is invalid or duplicated 拒收(deepseek)
- 单 server 连接失败只标 failed 记原因,不阻塞;每轮任务开始 `ensure_eager_connected` 只重试 **eager**(lazy 是按需的,不自动重试)
- 写回只写来源文件(项目/全局),仅当该来源有条目或文件已存在
- **按需加载**(lazy):工具只在**连接之后**才下发(`tool_defs()` 只取 Connected);连接只由显式请求触发
  (`mcp_reconnect` 工具 / 设置页重连 / 启用开关)。任务开始不再连 lazy,故其工具不进请求

端点:GET /api/mcp/servers(真实状态/工具清单)、POST /api/mcp/reload(强制重载)、POST /api/mcp/servers/:name/reconnect|stop|enabled

排查:
1. GET /api/mcp/servers 看 status/error
2. 未生效:查实际端口、指纹周期任务或 /api/mcp/reload
3. 项目级:.coder/mcp.json 存在,工作目录/CODER_PROJECT_DIR 指向工作区根
4. 全消失:疑 JSON 坏或**无 BOM 的 UTF-16**保存(见「约束」编码条);UTF-8 BOM 与带 BOM 的 UTF-16 不再是成因
5. 「模型说没有某个 MCP 工具」:先看该 server 是否 lazy 且未连接——按需语义下这是**预期**,
   模型应先调 `mcp_reconnect`;若它连不上,错误信息里会列出已配置的 server 名
6. 「设置页/上下文段看不到我写的提示」:字段名必须是 `whenUse`(多写的键**静默忽略**,不报错);
   提示超 200 字符会以 `…` 收尾,既有会话不重写已注入的上下文段(需新建会话)
