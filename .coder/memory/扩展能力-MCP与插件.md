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

**不自动连接**：启动不连、任务开始也不连，其工具**不预先下发**。模型从首轮上下文的清单得知有哪些
可按需加载的 server，调 `mcp_reconnect(server=名)` 连上后，其工具从**下一个工具轮**起可用
（`McpManager::revision` → `CapabilitySnapshot`）。`tool_defs()` **只取 Connected**。
每轮任务开始的 `ensure_eager_connected` **只重试 eager**（lazy 是按需的，不自动重试）。

> 排查「模型说没有某个 MCP 工具」时先看它是否 lazy 且未连接——按需语义下这是**预期**。
> 若它连不上，错误信息里会列出已配置的 server 名。

## 热重载：两个必守不变量

`watch.rs::spawn_mcp_watch` 每 5 秒比对指纹（**存在性 + mtime + 大小**，指纹须**定长**）做差量对账。

1. **指纹必须与配置内容同刻取下**（对账之后再读会漏掉两次读之间的改动）；
2. **连接结果写回必须校验「代次」**（在飞连接不得复活已断开或禁用的条目）。

写这类时序测试连踩三个假护栏才做对，坑记在下面「测试设计」段。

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

- 协议：插件实现 `GET /describe`（工具清单）+ `POST /call`（执行）；影子（shadow）检测靠重复注册同一工具名。
- 状态机与容错与 MCP 同构；`plugins.json` 有热重载（`spawn_plugin_watch`，5 秒，指纹 `fingerprint_of`）。
- **插件只有全局层**（没有项目级）。
- 取消：插件调用不接收 `ToolContext` 的带外取消通道，只能靠超时与 abort。
- 热重载让「AI 给自己设计插件」成为可行路径——加插件不需要重启。

## 本机已配置的 server（全局 mcp.json）

- **`web`**（eager，Tavily）：`tavily_search` / `tavily_extract` / `web_fetch` / `tavily_health`，
  不需要先 `mcp_reconnect`。
- **`browser`**（lazy，CloakBrowser）：与用户浏览器**共用 profile 会启动失败**（`exitCode=21`，
  Chrome profile 独占）。**不要** `taskkill /IM chrome.exe` 清场（会杀掉用户自己的浏览器）——
  给它独立 `user_data_dir` 并 headless 启动；工具报 `Transport closed` 后要先 `mcp_reconnect`。
  **`browser_evaluate` 会跑到别的标签页**：结果可疑时先 `browser_list_pages` 确认 index 再 switch。
- **`ida-pro-mcp`**（lazy）：路径**和** `--stdio` 两个都不能错（都踩过）。配置指向不存在的可执行文件时
  它只是 `mcp.failed` / `failed_detail` 里的永久失败（`kind: permanent`），
  **不再**让 `/api/health` 永远 503（2026-12 起 MCP 失败不参与 `status` 判定）。

用前先 `mcp_reconnect(server="名字")`，用完不必手关。三者都是重资源，**别为「可能会用」提前拉起**。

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
