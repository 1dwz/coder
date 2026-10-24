---
description: MCP 内部机制与已装载 server
---
# MCP 内部机制与已装载 server

路径、优先级、生效方式与字段闭集见「工程事实」段（源：`crates/app/src/prompt_builtin.rs::ENGINEERING_FACTS`）和 `.coder/rules/mcp配置字段.md`；
此处只记**内部实现细节**与**本机实际装载了哪些 server**。

## 超时：“不限时”这一档（2026-10-11 新增）

适用条件：改动 `mcp/mod.rs` 的 `McpServerConfig::timeout_disabled` / `connect_timeout` /
`call_timeout` / `run_with_timeout`，或解释「MCP 工具跑到一半报超时」时。

**正确值**：`requestTimeoutMs` 三分支，**不得合并**：

| 配置 | 含义 |
|---|---|
| 未写 | 回落默认（连接 30s / 调用 60s） |
| 正数 | 连接与调用都用它 |
| **`0`** | **不限时**（不套 `tokio::time::timeout`） |

- 为何要 `0`：有真实耗时的 MCP 工具（浏览器抓取、IDA 批量分析、跑长测试）。
  配「一个很大的数」只是把问题推后，不表达意图，也会随任务变长再次踩线。
- 改前 `0` 会走 `Duration::from_millis(ms.max(1))` = **1 毫秒**（近乎必失败），
  且**根本没有「不限时」这一档**。
- 三处调用点（握手 `serve_with_timeout` / `list_all_tools` / `call_by_full_name`）
  共用 `mcp::run_with_timeout(budget: Option<Duration>, fut)`：`None` 直接 `fut.await`。
  包装存在的理由：三处各写一遍 `match` 迟早会漏一处，而漏掉那种失效是静默的。
- `McpServerConfig` **没有 `Default`**：写测试时从真实 JSON 解析构造，别攒 `..Default::default()`。

**端到端实测（真 node 子进程 + 真 sleep）**：`mcp::tests::不限时配置下慢工具能跑完`
① `requestTimeoutMs: 0` 时 1.2s 调用拿到 `SLOW_OK` 且 `duration_ms >= 1200`；
② 改成 `200` 时同一调用被如实切断——两半互为对照。
反向对照：把 `timeout_disabled` 改回恒 `false` → 报 `MCP server \`slow\` 未连接或已断开`
（`0` 被当成 0 毫秒，连握手都完不成）。

**写这类用例的坑**：拼 `mcp.json` 的模板**不得留尾逗号**——非法 JSON 会被静默丢弃，
server 凭空消失，症状只能是 `call_by_full_name` 返回 `None`（本用例第一版就踩了）。

## 按需加载：lazy 的真实语义（2026-10-11 改，勿回退）

适用条件：改 `ensure_eager_connected` / `loadable_servers` / `revision` / `CapabilitySnapshot`，
或解释「模型说没有某个 MCP 工具」「新会话 token 突然 20 万」时。

**正确语义**：`lazy` = 不自动连接（启动不连、任务开始也不连），工具不预先下发；只由显式请求触发
（模型 `mcp_reconnect` / 设置页重连 / 启用）。`eager` = 启动连接 + 任务开始对**失败者**重试一次。

- 改前 `lazy` = 「首个任务前连接」（`ensure_all_connected` 不看 lifecycle，凡 `enabled && !connected`
  全连）——与 eager 的实际差别只剩晚几秒，工具一样全量注入。**实测证据**：把 5 个 server 全改 lazy
  后发真实任务，首轮 `current_prompt_tokens = 220,984`，与改前 221,036 无差别。
- 规模实测（本机 5 个 server）：`browser` 108 工具/104KB、`rea` 170 工具/418KB、`ida-pro-mcp`
  66/62KB、`github` 46/47KB、`web` 4/2KB = **394 个工具、约 63 万字节 schema ≈ 21 万 token/请求**。
  转发的是 `name + description + inputSchema`（`outputSchema` 不转发——rea 的 outputSchema 有 1.49MB）。
- 生效链路：连接成功 → `McpManager::revision`（AtomicU64）+1 → `agent::CapabilitySnapshot::of(cwd, rev)`
  在**下一个工具轮**比较出差异 → `build_round_tools` 重建 → 新工具从该轮起可用。断开/禁用同理。
  没有 `revision` 时工具只会在**下一个 run** 出现（模型刚加载完却看不到，对着结果空转）。
- 入口在首轮上下文「可按需加载的 MCP 服务器」段（`ContextBuilder::with_mcp_servers`），
  两门都过才注入：`external` 为真 + `mcp_reconnect` 经 `Pipeline` 判定可用（只读模式拒它）。
- `mcp_reconnect(server="*")` 只重连**已连接**的（刷新），不加载未连接的——否则一次调用重新顶爆上下文。
- 排查：「模型说没有某工具」先看该 server 是否 lazy 未连接（按需语义下是**预期**）；
  连不上时错误信息会列出全部已配置的 server 名（`configured_names`）。

**改这条时最容易漏的三处**：① 忘了 `revision` 递增（症状：本轮看不到刚加载的工具）；
② 忘了给清单加门禁（症状：提示词让模型调一个没下发的工具）；③ 忘了更新 `.coder/rules/mcp配置字段.md`
与 `docs/CONFIGURATION.md` §7.1（用户可见的字段语义）。

## whenUse：lazy 的选型提示（2026-10-13 新增）

适用条件：改 `McpServerConfig::when_use_text` / `loadable_servers` / 上下文段渲染，或解释
「模型为什么不知道该不该加载某个 server」「设置页上看不到我写的提示」时。

**结论**：`whenUse`（camelCase）是**只影响展示**的字段，不进任何连接决策：

- 归一唯一实现在 `when_use_text()`（trim + 空白折叠，空 = 空串）；上下文段与 `/api/mcp/servers`
  共用它，截断另走 `text::truncate_chars(.., mcp::MAX_WHEN_USE_CHARS = 200)`。
- 上下文段条目形如 `- 名称（传输）：提示`；未配置时退回 `- 名称（传输）`（不留空尾巴）。
- 设置页 `McpCard` 多一行 `.mcp-when`（单行省略 + title 悬停）。这是用户**确认字段名没写错**的唯一反馈
  ——多写的键被字段闭集静默忽略，别处都不报错。
- 写回：`persist_config` 序列化整份配置，字段自然保留；`config_eq` 把它算进「变更」——
  改 whenUse 判 changed（eager 会重连一次，与改任何字段同口径，**不为它开特例**）。
- 上下文段按会话一次性注入：改 whenUse 只对**新会话**可见（既有会话不重写已注入的消息）。
- **清单范围与排序不变**：只列 `enabled` 且当前未连接的 server，按名称排序（逐字节稳定）——
  `whenUse` 不参与筛选、不参与排序，也不参与连接/超时/生命周期。
- **写回不得丢字段**：`set_enabled` → `persist_config` 走整份序列化，键名保持 `whenUse`
  （camelCase）；字段闭集之外的键静默忽略（这就是「写错名字看不出来」的根因）。
- 排查「界面看不到提示」：先看字段名拼写，其余走 `.coder/rules/mcp配置字段.md` 的排查段。

## 合并与热重载实现

- 合并规则在 `mcp/mod.rs::build_servers`：先读全局、再读项目，同名时项目条目**替换**全局条目（连同 `source`）。
- `McpManager::reload_if_changed()` 由 `main.rs::spawn_mcp_watch` 每 5 秒轮询调用（`MCP_WATCH_INTERVAL_SECS`）。
- 指纹 = 两个文件的（存在性 + mtime + 大小），存于 `McpManager.fingerprints: Mutex<Fingerprints>`（固定 2 槽，不随运行时间增长——符合 7x24 有界要求）。
- 变化即 `reload()`：重读两文件 → `reconcile()` 差量对账（added / changed / removed / 未变保留连接）。
- 只有 `enabled && lifecycle != lazy` 的条目在对账后才立即连接（与启动口径一致）；lazy 是**按需**的，不自动连接（见下节）。

## 热重载的两个必守不变量（2026-10-06 修复，勿回退）

适用条件：改动 `mcp/mod.rs` 或 `plugins/mod.rs` 的 `reload` / `reconcile` / `connect_many` /
`disconnect` / `set_enabled` 时。

### ① 指纹必须与配置内容同刻取下

`reload` 里 `read_fingerprints` 必须**先于** `reconcile`，不得照直觉写在最后。
`reconcile` 会 await 连接（新增/变更条目的 eager 连接），本机实测该窗口可达分钟级；
若指纹取在它之后，窗口内对文件的改动会被当成「已生效」记进指纹而**永远不会**被下一轮对账
发现——配置删了/改了，内存里还留着旧条目。取在窗口前则：窗口内的新变更让下一轮指纹比对
不相等 → 自动再对账一次（最多多一次，绝不漏）。

### ② 连接结果写回必须校验「代次」

`McpServer` / `Plugin` 都有 `generation: u64`：每次 `connect_many` 标记 Connecting 时递增，
写回时要求「状态仍是 Connecting **且**代次相符」（`accepts_connect_result`）。
不校验的后果：连接慢且异步，用户在连接期间按的「断开/禁用」会被随后完成的连接拨回
`Connected`——界面表现是「点了停止，过一会它自己又连上了」，且禁用态被静默恢复。
`disconnect` / `set_enabled(false)` / `reconcile` 重建条目三处都要递增代次。

### 写这类时序测试的坑（连续写三个假护栏才做对）

要让「指纹取在窗口前 vs 后」真的产生差异，必须同时满足三条，缺一条用例就永远不会红：

1. **窗口要真的开着**：仅「新增或变更（CHANGED）」的条目才会走 `connect_many` 去 await。
   用 `enabled:false` 或与内存一致的配置时，对账在微秒内结束、窗口为零。
   判据用**轮询到 `McpStatus::Connecting` 出现**，不要 `sleep` 一个猜出来的时长
   （实测 sleep(200ms) 就长于整个对账，写文件发生在对账之后）。
2. **`reload` 要完整跑完**：不能 `abort()` —— 那样写指纹那一步根本没执行，
   指纹停在 `load` 时那份，下一轮自然能发现改动（假绿）。
3. **替换后的配置要真的不同**：注意测试辅助函数的条目名是否写死。
   实测踩坑：helper 恒用键 `"a"`，两次调用只得到「名为 a 的两份不同配置」，永远看不到 b。
   换 server 名要手写 JSON。

护栏：`mcp::tests::对账期间的配置变更不被指纹丢掉`（反向对照：指纹改回对账之后 → 红，
已实测 `FAILED 0 passed; 1 failed`）、`mcp::tests::在飞连接不复活已断开或禁用的条目`。

## 写回语义

- `persist_config` 按条目 `source` 分组：全局条目写全局文件、项目条目写项目文件。
- 仅在「该来源有条目」或「该文件原本存在」时才写回，避免凭空创建空 `mcp.json`。
- 因此设置页对项目条目的启停不会把项目条目「拉平」到全局文件。

## 健康自省

- `McpManager::health_stats()` 返回 `(total, connected, idle, failed)`；`health::snapshot` 以 `mcp` 字段暴露。

## 本机已配置的 server（全局 mcp.json，共 5 个）

`%APPDATA%\coder\mcp.json`：`ida-pro-mcp`（IDA 反编译，eager）、`browser`（浏览器自动化，eager）、
`github`（远程 HTTP，eager）、`ahk`（AutoHotkey v2，lazy）、`web`（Tavily 网络搜索，eager，见下）。

### ida-pro-mcp — 正确路径（已踩过，勿再写错）

`command` **必须**是 `C:\Users\Administrator\.local\bin\idalib-mcp.exe`（`uv tool` 安装的位置）。

- 错误值（2026-10-03 修复前）：`C:\Users\Administrator\.idalib-mcp\venv\Scripts\idalib-mcp.exe`。
  该目录**根本不存在**（`.idalib-mcp` 整个目录都没有），会让整个 server 连接失败：
  `启动子进程 … 失败: 系统找不到指定的路径。 (os error 3)`。
- **判据（反直觉）**：`GET /api/health` 会因这一个 server 返回 **503 + `status=degraded`
  `degraded_because=["mcp_failed"]`**。即一个 MCP 连不上会让整个服务健康检查变红，
  排查时不要误以为是数据库或主流程故障。修复后应为 `200 + status=ok + degraded_because=[]`。
- 查正确路径的方法：`Get-Command idalib-mcp`（本机命中的就是真正可用的那个），
  或 `uv tool list` 看安装清单。不要凭猜写旧 venv 路径。
- 修复后已实测：`connected`，注册 **66 个工具**（`decompile` / `disasm` / `patch` /
  `idb_open` / `survey_binary` 等）。曾为 65，随 server 版本增减——**以 `GET /api/mcp/servers` 为准**，不要据本文写死。
- 该 server 的存在曾是系统指令里一条「桌面装有 IDA 9.x、MCP 已配置 ida-pro-mcp」事实框定的历史依据；
  该框定随系统指令重写已删除，现行内置规则 `engineering-facts.md` 里搜不到 IDA。
  路径错了仍会让 `GET /api/mcp/servers` / `/api/health` 变红。

### web — Tavily 网络搜索

- 位置：`D:\MyFiles\workspace\mcp-server\web-tool`（**独立仓库，非本工作区**）。
- 启动：用其自带 venv 的 python，不要用系统 python（依赖 `mcp>=1.0,<2.0` / `httpx`）。
  `command` = `...\web-tool\.venv\Scripts\python.exe`，`args` = `...\web-tool\server.py`。
- 工具均带 `mcp__web__` 前缀；**具体清单以 `GET /api/mcp/servers` 为准**，不要据本文写死。
- API 密钥：`TAVILY_API_KEYS` 环境变量（逗号分隔）优先；否则用 `server.py::get_api_keys` 里的内置兜底密钥。
  客户端做**密钥轮换**：401/403 永久标 DEAD，429/5xx 换下一个；单密钥连续 3 次失败即 DEAD。

## 提示词里不注入任何 MCP 运行状态（2026-10-11 起）

- 旧的 `## MCP 连接状态` 首轮上下文段（未连接 server 清单、`push_context_section("MCP 连接状态")`）
  **已整份删除**（与「子代理协作 / 工具插件 / 工作区记忆」同期移除，见
  `.coder/rules/系统指令构建.md`「已彻底移除的四段」）。现在找 `build_system_prompt`
  里的 MCP 状态注入只会扑空，不要把它加回来。
- 现行口径：`mcp.json` 的配置内容（command / args / env / headers / url、API key）
  与运行状态都**不进任何提示词文字段**；工具经请求的 `tools` 字段下发，工具名前缀
  `mcp__<server>__` 这一条静态事实在内置规则 `engineering-facts.md`。
- MCP 健康状态只走 `/api/health` 的 `degraded`（`failed > 0` 即降级），不进模型上下文。
