# MCP 内部机制与已装载 server

路径、优先级、生效方式与字段闭集见 system 段的「工程事实」章节（源：`system_instruction.rs` 的 `FACTS` 常量）和 `.coder/rules/mcp配置字段.md`；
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

## 合并与热重载实现

- 合并规则在 `mcp/mod.rs::build_servers`：先读全局、再读项目，同名时项目条目**替换**全局条目（连同 `source`）。
- `McpManager::reload_if_changed()` 由 `main.rs::spawn_mcp_watch` 每 5 秒轮询调用（`MCP_WATCH_INTERVAL_SECS`）。
- 指纹 = 两个文件的（存在性 + mtime + 大小），存于 `McpManager.fingerprints: Mutex<Fingerprints>`（固定 2 槽，不随运行时间增长——符合 7x24 有界要求）。
- 变化即 `reload()`：重读两文件 → `reconcile()` 差量对账（added / changed / removed / 未变保留连接）。
- 只有 `enabled && lifecycle != lazy` 的条目在对账后才立即连接（与启动口径一致）；lazy 留给 `ensure_all_connected`（每轮任务开始会重试未连接者）。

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
- 该 server 的存在是 `system_instruction.rs` 的 `FACTS` 的历史依据（旧版曾有一条「桌面装有 IDA 9.x、MCP 已配置 ida-pro-mcp」的事实框定，**已随系统指令重写删除**，现行 FACTS 里搜不到 IDA）。
  不要按旧记忆去 FACTS 里找这条文本框定；路径错了仍会让 `GET /api/mcp/servers` / `/api/health` 变红。

### web — Tavily 网络搜索

- 位置：`D:\MyFiles\workspace\mcp-server\web-tool`（**独立仓库，非本工作区**）。
- 启动：用其自带 venv 的 python，不要用系统 python（依赖 `mcp>=1.0,<2.0` / `httpx`）。
  `command` = `...\web-tool\.venv\Scripts\python.exe`，`args` = `...\web-tool\server.py`。
- 工具均带 `mcp__web__` 前缀；**具体清单以 `GET /api/mcp/servers` 为准**，不要据本文写死。
- API 密钥：`TAVILY_API_KEYS` 环境变量（逗号分隔）优先；否则用 `server.py::get_api_keys` 里的内置兜底密钥。
  客户端做**密钥轮换**：401/403 永久标 DEAD，429/5xx 换下一个；单密钥连续 3 次失败即 DEAD。

## 提示词里注入的是「运行状态」，不是配置

- 注入点：`agent/mod.rs::build_system_prompt`（**函数体很长，勿记行号**；定位用 `push_context_section_priority("MCP 连接状态"`），段名 `## MCP 连接状态`，`Priority::Low`。
  它进的是 **context 段**（首轮 user 消息，落库 `kind='context'`），**不是 system 段**——system 段里没有任何 MCP 状态。
- **只在存在未连接 server 时整段注入**（判据 `any_down`）。一旦注入，列出的是**全部** server（含已连接的）：
  所以段首文案「以下外部 MCP server 未连接」底下出现 `- xxx（eager）：已连接，N 个工具` 是**正常形态**，不是 bug。
- 每行只取 `name / lifecycle / status / 工具数量 / error` 五项：connected 写「已连接，N 个工具」，
  failed 写「连接失败——{error}」（error 去换行后截断至 `MAX_MCP_ERROR_CHARS = 200`）。
  最多列 `MAX_MCP_STATUS_ROWS = 20` 行，超出在段尾声明省略数。
- **`mcp.json` 的配置内容（command / args / env / headers / url、API key）绝不进提示词**：
  实测对线上 `data.db` 的 `kind='context'` 消息做子串比对，配置值零命中。
  工具名也不进文字段，只经请求的 `tools` 字段下发。
- system 段里与 MCP 有关的只有「工程事实」段——正文在 `crates/app/src/system_instruction.rs` 的 `FACTS` 常量里的**静态**条目（路径、顶层键 `mcpServers`、热重载语义、
  命名空间前缀、`GET /api/mcp/servers` 端点）——逐字节稳定，不含任何动态状态。**不存在** `system-instruction.md` 这个文件（旧载体已删）。
