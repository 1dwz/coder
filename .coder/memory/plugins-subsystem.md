---
description: 插件子系统（HTTP 插件）内部机制
---
# 插件子系统（HTTP 插件）内部机制

> 与 MCP 的分工见「工程事实」段（正文 = `crates/app/src/prompt_builtin.rs::ENGINEERING_FACTS`，作为 system 模板的 `engineering_facts` 变量注入）。此处只记**内部实现细节与易错点**。

## 与 MCP 的关键差异

| 维度 | 插件 | MCP |
|---|---|---|
| 协议 | **纯 REST 三端点**（无 JSON-RPC/SSE） | JSON-RPC 双工（rmcp） |
| 工具全名 | `ex__<plugin>__<tool>` | `mcp__<server>__<tool>` |
| 配置热重载 | **有**（`main.rs::spawn_plugin_watch` 每 5 秒指纹比对；`POST /api/plugins/reload` 立即生效） | 有（每 5 秒指纹比对） |
| 配置层级 | **只有全局**（`<数据目录>/plugins.json`） | 全局 + 项目级 |
| 指令注入 | manifest 的 `instructions` → system prompt「工具插件」段 | 无 |

## 协议（插件必须实现）

- `GET <url>/manifest` → `{ name, version, instructions, vars[], tools[] }`
- `POST <url>/tools/<tool>/invoke` → body 为业务参数 **+ coder 注入的 `_coder` 信封**；
  `200` + 响应体（纯文本，或 `{"content":"..."}`）为结果；非 2xx 的正文作为错误回给模型。

coder 每次请求主动发送：body 的 `_coder: {session_id, cwd, vars}`，
以及请求头 `X-Coder-Session-Id` / `X-Coder-Cwd`（兼容旧插件）。
**vars 同时合并到业务参数顶层**（模型可直接用 `token` 等），但与业务参数同名时**以配置 vars 为准**（防模型覆盖认证配置）。
`vars` 绝不进日志、绝不进 `/api/plugins/servers` 响应（只回 `vars_keys`）。

## 工具名重复会让上游 400 拒收（勿回退）

上游（实测 deepseek）对下发的 `tools` 里**重复的 name** 直接 400
`the tool name is invalid or duplicated`，拒收**整个请求**——即一个插件注册了撞名工具，
就会让**全部对话**失败，且报错指向模型侧、极难归因。

两道防线：

1. **命名空间隔离**：插件 `ex__` / MCP `mcp__` 前缀不同，同名插件与 server 不会撞。
2. **`tool_catalog` 按 name 去重**（排序后 `dedup_by`，保留首个）：既覆盖 `defs` 内部重复
   （内置 + MCP + 插件三方合并），也覆盖三处**追加项**（`use_skill` / `spawn_subagent` /
   `mcp_reconnect`）与已有定义撞名的情况。**三处追加项必须走去重，不得无条件追加。**

注意追加项的真实名字：子代理工具是 **`spawn_subagent`**（`subagent::TOOL_NAME`），
不是 `subagent`——写错常量名会让去重失效。

## 影子（shadow）检测

插件工具名若与**内置**工具同名（`read_file` / `run_command` / …），因内置名不带命名空间，
去重会丢弃插件那份 → 模型看到内置定义，却可能按插件文档去调它。`plugins::connect_plugin`
对此**打 warning 但不阻断连接**（影子是配置问题，不该让插件整体不可用）。
判据来自 `tools::BuiltinTools::builtin_tool_names()`。

## 状态机与容错

- 状态：`Idle` / `Connecting` / `Connected{manifest, tools}` / `Failed{error}`。
- 连接失败**不阻塞启动**，只标记 `Failed`；每次任务开始 `ensure_all_connected()` 会重试未连接者。
- 连接任务 panic/取消时必须收敛到终态：`connect_many` 有两个兜底
  （`join_next` 的 `Err` 分支 + 收尾 `fail_stuck_connecting`），否则插件永久停在 `Connecting`。
- `health_stats()` 口径：`total` 含 disabled 条目；`connected`/`idle`/`failed` **只统计启用条目**
  （禁用不得混入 `idle`，否则「全被禁用」会被误读为「全部未连接」）。

## 已知限制

- 编码：用 `decode_file_bytes` 解码，UTF-16LE / UTF-8+BOM 均可（旧实现用
  `read_to_string` 会让**整份配置被静默丢弃**）。
- 写回用 `text::write_atomic`：半截 JSON 会让下次 load 回退为空配置。
- 只支持 HTTP 插件（不跑子进程）；MCP 才有 stdio。

## 取消与插件调用

插件工具的调用在 agent 循环里是**裸 await 包在 `select!` 中**的：取消会 **drop 整个调用 future**
（连接可能被中断，插件侧只看到请求被断开）。插件**拿不到**取消信号本身——
`ToolContext.cancel` 是带外通道，从不发给外部工具。若插件提供了长时间操作，
它无法自行响应停止；只能靠被 drop。详见 `agent-run-lifecycle.md`「取消（停止按钮）语义」。

## 热重载与「AI 给自己设计插件」

实现：`PluginManager::reload_if_changed()`（指纹比对）+ `reload()`（无条件重读）
+ `reconcile()`（差量对账）。启动时记录指纹，`main.rs::spawn_plugin_watch` 每 5 秒轮询。

对账语义：**按插件名**比对——新增即加入并连接、删除即移除、配置（url/vars/enabled）
变化即置 `Idle` 并重连以拉新 manifest、未变则**保留现有连接不做多余重连**。
重载后**必须刷新指纹**，否则同一份文件会被每轮重复重载。

自举闭环（无需人工介入、无需重启）：
1. AI 用 `write_file` 起一个本地 HTTP 插件服务器（实现 `GET /manifest` + `POST /tools/<t>/invoke`）；
2. 用 `write_file` 写 `<数据目录>/plugins.json` 指向它；
3. ≤5 秒（或 `POST /api/plugins/reload` 立即）获得 `ex__<名>__<工具>` 工具；
4. 调用它调试；改插件代码或改 url/vars 后同样自动生效。

崩坏语义：解析失败（JSON 坏 / 编码坏）视作空列表 → 该轮 `removed` 全部条目。
这是既有的「配置损坏不阻塞服务」语义，**不是**热重载引入的新问题。
