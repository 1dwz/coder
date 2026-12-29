---
description: 扩展能力：MCP 与插件的内部机制、配置字段、热重载不变量与本机已装载 server
summary: lazy 的真实语义是「连接后才下发工具」；热重载指纹必须与配置内容同刻取下
---

# 扩展能力：MCP 与插件

配置字段与生效方式的**速查表**在 `.coder/rules/mcp配置字段.md`（每轮注入）；本文件记机制与坑。

## MCP：超时三分支

`requestTimeoutMs` 未配置 → 回落默认（30s/60s）；正数 → 用它；**`0` → 不限时**。
实现 `mcp::run_with_timeout`，握手 / `tools/list` / `call_tool` 三处共用。改前 `0` 被当成 0 毫秒。

## lazy 的真实语义（勿回退）

**不自动连接**：启动不连、任务开始也不连，其工具**不预先下发**。模型从系统提示 `<capabilities>`
段的清单得知有哪些
可按需加载的 server，调 `mcp_reconnect(server=名)` 连上后，其工具从**下一个工具轮**起可用
（`enabled=false` 的条目即使显式重连也跳过连接、工具永不下发；插件同口径）。
MCP server 名不能为空、含 `__` 或空白/控制字符（工具全名按 `mcp__<server>__<tool>` 首个分隔符解析，否则歧义）。
（`McpManager::revision` → `CapabilitySnapshot`）。`tool_defs()` **只取 Connected**。
每轮任务开始的 `ensure_eager_connected` **只重试 eager**（lazy 是按需的，不自动重试）。

> 排查「模型说没有某个 MCP 工具」时先看它是否 lazy 且未连接——按需语义下这是**预期**。
> 若它连不上，错误信息里会列出已配置的 server 名。

## 热重载：三个必守不变量

`watch.rs::spawn_mcp_watch` 每 5 秒比对指纹（**存在性 + mtime + 大小**，指纹须**定长**）做差量对账。

0. **「读不出来」不是「空配置」**（2026-12 对抗审查，可逆问题里最严重的一条）。
   `read_config_file` / `parse_plugins_file` 返回 `Result`：`NotFound` 才是空，I/O 错误与解析失败是 `Err`。
   三态合并的连锁：内存里那一层被当「文件里删了」对账掉（连接 drop）→ 写回拿**空快照整份覆盖**盘上那份
   → 用户修一个引号就能找回的配置变成一条不剩，而写回成功、界面全绿。现实触发：把
   `"enabled": false` 写成 `"enabled": "false"`（整份解析失败），然后在设置页点一次开关。
   两条护栏：① `Err` 时**证据都不动**（不对账、不推指纹）；② `read_failed` 标记住
   `persist_config`，命中即拒写并说「先修好文件」。
1. **指纹必须与配置内容同刻取下**（对账之后再读会漏掉两次读之间的改动）；
2. **连接结果写回必须校验「代次」**（在飞连接不得复活已断开或禁用的条目）；
3. **对账轮不得等连接**：指纹巡检只发现变化，真正的重载（含握手，默认 30s、`requestTimeoutMs: 0`
   时无上界）放后台跑。判停摆阈值是 `interval × 3`（5 秒轮 → 15 秒），一次慢握手就能触发
   → `/api/health` 降级 → 外部看门狗重启进程 → **正在跑的任务被打断**。实现 `watch::detach_round`
   （`Arc<AtomicBool>` 防重入 + `BusyGuard` 在 `Drop` 里清标志，panic 也清）。
   插件侧（`spawn_plugin_watch`）同一口径。

## 配置变更判据分两档：连接参数 vs 纯展示字段

`McpServerConfig::connect_eq` 只比**连接参数**（命令 / 参数 / 环境 / url / 请求头 / 启停 /
生命周期 / 超时），`when_use` 登记在 `mcp::DISPLAY_ONLY_FIELDS`（**serde 键名** `whenUse`，
不是 Rust 字段名）。判据不同的后果：以前改一句「什么时候该连它」的提示会销毁连接重建——
在跑的任务丢掉该 server 的工具，设置页那次 reload 还挂在旧连接上。

- **未变分支仍要替换 config**（新提示、新展示字段要生效），但保留 `status` 与 `generation`。
- 实现用「序列化比较 + 排除清单」而不是手写逐字段比较：新增字段默认参与比较（最多多一次重连，
  **不会**静默不重连）。键名拼错只会静默变成「改了还是重连」，护栏
  `mcp::tests::展示字段清单里的键必须真的存在于配置里` 把住它。
- 反向方向也有护栏（`连接参数变化必须重连`）：只测「改提示不重连」会把「永不重连」放过去。
- `includeTools` / `excludeTools`（2026-12-28，借鉴 qwen-code）是**连接参数**（不在
  `DISPLAY_ONLY_FIELDS`）：改了要重连。可见性判据唯一实现 `McpServerConfig::tool_visible`
  （裸名精确匹配；exclude 优先于 include），`tool_defs` 与 `call_by_full_name` 共用——
  被过滤的全名连直接调用也要拒（返回说明被过滤的结构化错误）。

## 写回是整份覆盖，所以要替用户守住他不认识的键

`persist_config` 不是「改一行」，是「以内存快照覆盖盘上那份」。两个必然后果：

- 内存快照不真（读失败）→ 抹平整份配置（见上面第 0 条）；
- 快照只装认识的字段 → 用户手写的 `$schema`、别的客户端的扩展键、**拼错的键**（`lifecircle`）
  在点一次开关后就静默消失。所以 `McpConfigFile` 与 `McpServerConfig` 都有
  `#[serde(flatten)] extra`，写回前**重读原文件**把未知键合回去（含「只改一个条目时不得冲掉别人的」）。
  未知键**参与** `connect_eq`（里面可能藏着影响连接的东西），所以不列进 `DISPLAY_ONLY_FIELDS`。
  文档里必须出现字面量 `extra`：`pluginManifestContract.test.mjs` 拿 `McpServerConfig` 的
  serde 线上名去比 `CONFIGURATION.md` 的「字段闭集」段，而它只扫**第一个分段冒号之后**那段
  （把名字写在冒号前面 = 白写，门禁照红）。

## 工具集合代次：改变集合的路径全都要递增

`plugins::PluginManager::revision` 与 `mcp::McpManager::revision` 进 `CapabilitySnapshot`，
不递增 = 当前 run 不重建 schemas = 模型继续被递着已不存在（或新出现却没下发）的工具，
**一下手就失败**，且这种失效**不会报错**。已收的路径：断开 / 禁用 / 对账 / 连接完成 /
**删除** / **upsert**（含禁用态保存——它不连接，但清单变了）。新增任何改插件或 server 集合的
入口时，同一临界区里补 `bump_revision()`；重复递增无害，漏一处是静默故障。

## 根注册表与按会话 cwd 解析

项目级 `.coder/mcp.json` 按**会话 cwd** 解析（与规则 / 记忆同口径），不是宿主启动目录。
`McpManager::ensure_root(cwd)` 登记根，`tool_defs(cwd)` / `call_by_full_name(cwd, ..)` 等读路径都带 cwd。
`CODER_PROJECT_DIR` **已移除**（「对所有会话固定同一个根」正是本条要防的缺陷）。

## 命名空间与冲突

MCP `mcp__<server>__<tool>`，插件 `ex__<plugin>__<tool>`，`TOOL_SEPARATOR = "__"`。
**同名会被上游 400 拒收**（`the tool name is invalid or duplicated`）——插件与内置工具撞名、两个 server
暴露同名工具都算。写文档或前端时必须用**完整名**。

## 握手

`Auto` 失败要回流 `Initialize`；状态机不变量：连接失败只标 `failed` 记原因、不阻塞其它条目；
真实状态与工具清单以 `GET /api/mcp/servers` 为准（提示词里**不注入任何 MCP 运行状态**）。

## 插件（HTTP 插件）

- 协议：插件实现 `GET /manifest`（工具清单）+ `POST /tools/<tool>/invoke`（执行）；影子（shadow）检测靠重复注册同一工具名。
- 状态机与容错与 MCP 同构；`plugins.json` 有热重载（`spawn_plugin_watch`，5 秒，指纹 `fingerprint_of`）。
- **插件只有全局层**（没有项目级）。
- 取消：插件调用不接收 `ToolContext` 的带外取消通道，只能靠超时与 abort。
- 热重载让「AI 给自己设计插件」成为可行路径——加插件不需要重启。

## 本机已配置的 server（全局 mcp.json）

2026-12-28：此前 `%APPDATA%\coder\mcp.json` **不存在**（`/api/mcp/servers` 为空，一个 MCP 工具都没有）。
现从 pi 的用户级配置 `C:\Users\Administrator\.pi\agent\mcp.json` 复制而来。转换口径：pi 的 `timeout`
是**秒** → coder 的 `requestTimeoutMs`（毫秒），`timeout: 60` 写成 `requestTimeoutMs: 60000`；
`idleTimeout` coder 不认、已丢；`lifecycle` 是 coder 字段会生效（pi schema 里没有它，但 pi 保留未知字段）。
pi 现行配置里**没有** `web` / `github`。Tavily 已于 2026-12 移植为 **coder 内置工具**（8 个，
见 `Tavily内置工具.md`）——不是 MCP server；旧的 Python MCP 实现 `D:\MyFiles\workspace\mcp-server\web-tool` 仍未接入（不需再接）。

- **`zword`**（eager，22 工具）：`--store C:\Users\Administrator\zword\store --import-root C:\Users\Administrator\zword\samples --tools compact`。
- **`browser`**（lazy，111 工具，CloakBrowser）：与用户浏览器**共用 profile 会启动失败**（`exitCode=21`，
  Chrome profile 独占）。**不要** `taskkill /IM chrome.exe` 清场（会杀掉用户自己的浏览器）——
  给它独立 `user_data_dir` 并 headless 启动；工具报 `Transport closed` 后要先 `mcp_reconnect`。
  **`browser_evaluate` 会跑到别的标签页**：结果可疑时先 `browser_list_pages` 确认 index 再 switch。
- **`computer-use`**（lazy，10 工具）：Windows 桌面操作（screenshot / ocr / locate_text / click /
  drag / key / type / clipboard_* / list_windows），坐标是虚拟屏幕物理像素。
- **`ida-pro-mcp`**（lazy，66 工具）：路径**和** `--stdio` 两个都不能错（都踩过）。配置指向不存在的可执行文件时
  它只是 `mcp.failed` / `failed_detail` 里的永久失败（`kind: permanent`），
  **不再**让 `/api/health` 永远 503（2026-12 起 MCP 失败不参与 `status` 判定）。

用前先 `mcp_reconnect(server="名字")`，用完不必手关。三条 lazy 都是重资源，**别为「可能会用」提前拉起**。
2026-12-28 实测三条 lazy 都能连（browser 111 / computer-use 10 / ida-pro-mcp 66 个工具），连上后 stop 回 idle。

**lazy 条目失败的三个事实**（2026-12 实测）：① 它的失败**没有自动重试路径**
（`ensure_eager_connected` 只重试 eager），除重启进程或手动 `mcp_reconnect` 外会一直挂在
`GET /api/mcp/servers` 的 `status: failed` 上；② 因此它**不**参与健康降级判定——
否则一次握手失败就能让界面永久挂着「后端降级」（本机实测 `win-mcp` 挂了 95 分钟）；
③ 判断「外部能力到底行不行」只看 `mcp.failed` / `failed_detail`，**不要**看 HTTP 状态码。

**隔离不变量（一个坏不牵连别的）**：连接是按 `EntryKey`（根 + 名字）逐条写回的，只改本次目标条目的状态；
一个 server 连不上不会把别的拨成 `connecting` / `failed`，也不会把它们从
`loadable_servers` / `configured_names` 里隐去。护栏 `mcp::tests::单个server失效不牵连其他server`
（反向对照：把写回条件改成「遍历所有条目」即红）。
路径不存在的错误在**中文 locale** 下没有 `ENOENT` 字样（是 `(os error 3)`），
分类器靠「`启动子进程` 前缀 + os error 2/3」才认得出它是永久失败——只认英文字面量会误报成瞬态。

## 测试设计（写这类时序测试前先读）

- 进程级单例上**不要做精确断言**（并发用例会互相踩）。
- 窄窗口竞态守不住，必须用**结构判据**（断言调用顺序 / 源码形态），不是靠加压撞窗口。
- 任何「等槽」都要有上界；`Db = Arc<Mutex<Connection>>` 意味着 DB 操作串行，不要指望并发读数。

## 连接收尾兜底的判据与写回同源

`fail_stuck_connecting`（MCP 与插件两处）必须**复用 `accepts_connect_result`**（状态 + 代次），
不能只看状态。只看状态的后果不是「读数不准」而是**把自己人的连接打死**：

连点两次重连 → 第二次 `connect_many` 递增代次并重新置 `Connecting` → 第一次的结果先回、
因代次不匹配被丢弃 → 紧接着它的收尾看到条目仍是 `Connecting`（那是第二次在飞）标成
`Failed` → 第二次真的连上时 `accepts_connect_result` 因「状态已不是 Connecting」拒收 →
连接被 drop（stdio 子进程随之被杀）。两次握手都成功，界面与 `/api/health` 却是 failed。

所以 `fail_stuck_connecting` 收 `&[(EntryKey, u64)]`（带代次），不是 `&[EntryKey]`。
护栏：`mcp::tests::收尾兜底不得动另一轮在飞的连接`（反向对照：把条件改回只看 `Connecting` 即红）。
