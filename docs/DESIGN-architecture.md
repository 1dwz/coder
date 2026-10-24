# 架构总览

**时效定位**：**现状描述**（不是历史记录）。写的是本仓代码此刻的骨架与运行时机制。
会随改动漂移的具体值（端点键名、常量数值、测试用例数、界面入口）一律**不在本文写死**，
以代码与 `.coder/memory/` 为准；本文只解释「为什么这么切、横向怎么连」。

读者：准备改本仓、或要判断「这个需求该落在哪一层」的人。只想配置或使用请看
[`CONFIGURATION.md`](./CONFIGURATION.md)。

---

## 1. 一句话骨架

Windows 上的**单进程服务器**：Rust（axum + SQLite）后端，React 前端经 `rust-embed`
编译进同一个 `coder.exe`。任务在**服务端**执行并全程落库，浏览器只是观察者与输入源。
因此「刷新页面 / 切会话 / 断网 / 进程重启」都不改变任务本身的状态机。

```
浏览器 ──HTTP/SSE──▶ axum 路由 ──┬─▶ 创建 run（落库，pending）──▶ 立即返回 202
                                  │
                                  └─▶ agent::spawn_run（后台）
                                          └─ run_exec 轮次循环
                                               ├─ LLM 流式调用（llm/）
                                               ├─ 工具轮（tools/ + mcp/ + plugins/）
                                               └─ 每步事件 → run_events 表 + 内存广播
                                                                          │
浏览器 ◀──SSE（先重放 DB，再切实时广播）───────────────────────────────────┘
```

关键取舍：**任务生命周期与 SSE 连接解耦**。事件先落 `run_events` 再广播，所以连接断了
只影响订阅者，不影响任务；重连后按 `Last-Event-ID` 从库里补齐。这条不变式贯穿
`runs/`、`routes/runs.rs` 与前端 `api.js`，改动这三处时都要维持它。

---

## 2. 代码分层（改代码时先定位层次）

本仓按**关心点**分层，不按技术类型分层。新增功能请先判断它属于哪一层：

| 层 | 目录/文件 | 职责 | 不该做的事 |
| --- | --- | --- | --- |
| 进程装配 | `main.rs`、`state.rs`、`paths.rs` | 启动顺序、常驻任务、共享状态、路径解析 | 不含业务判定 |
| HTTP 面 | `routes/`（按关心点分：`runs`、`files`、`mcp_plugins`、`prompt`、`tool_registry`、`tasks`、`respond`） | 解析请求、状态码分流、组装 DTO | 不写 agent 逻辑、不直接操作别的模块内部 |
| 任务生命周期 | `runs/`、`agent/` | 活跃注册表、事件出口、轮次循环、压缩 | 不解析 HTTP |
| 领域能力 | `tools/`、`mcp/`、`plugins/`、`skills.rs`、`agents.rs` | 能做什么 | 不管权限（权限在 `pipeline`） |
| 跨模块收尾 | `background_inject.rs` | 后台任务终态 → 结果回注所属会话（任务层不可能持 `AppState`，故走回调登记，见 §6） | 不自己起进程、不自己做工具权限判定 |
| 能力门禁 | `tools/pipeline.rs`、`agents.rs` | **能不能做**（工作区只读回退 + 子代理类型白名单） | 不实现工具本身 |
| 持久化 | `db/`（含 `admin` `snapshots`） | SQL、事务、回收 | 不含业务规则 |
| 提示词 | `identity.rs`、`system_prompt.rs`、`prompt_render.rs`、`prompt_builtin.rs`、`rules/` | 模型看到什么 | 主 agent 只有一条装配路径：`prompt_builtin::SYSTEM_TEMPLATE` 把身份 / 行为契约 / 工程事实 / 规则 / 记忆 / 环境编排成 system，其中只有 `role` 可被 `.coder/system.md`（优先）/ `.pi/system.md` 替换，`.coder/append_system.md` 追加在末尾；子代理同模板换 `role` |
| 可观测性 | `health/`、`resident.rs`、`clock.rs` | 真实读数 | 不硬编码、不参与业务判定 |
| 外部数据 | `model_catalog.rs` | 上游模型参数（models.dev 缓存与查询） | 不做界面判定；拉取失败保留旧快照 |
| 外部配置 | `hot_reload.rs`、`settings.rs`、`auth.rs` | 配置指纹、模型配置、访问口令 | — |

**判据**：如果一段逻辑同时需要 HTTP 类型和 agent 类型，那它多半放错了——本仓
用 DTO 与事件契约把两侧隔开（`chat_event.rs` 是唯一的事件契约来源）。

---

## 3. 一次任务的完整链路

### 3.1 提交（同步、极短）

`POST /api/chat` → `validate_input`（正文/图片上限）→ 校验会话存在 →（残留的 `mode`
字段**400**，不静默降级）→ `RunManager::create_with_images` → `db::create_run_if_idle`
（**单事务**内「检查活跃 + 插入」，外加部分唯一索引 `idx_runs_one_active` 兜底并发）
→ `agent::spawn_run` → 返回 **202**。

**工作区目录不存在 ⇒ 只读**不再落库：执行期 `run_exec` 每轮用 `CapabilitySnapshot`
（两次 `metadata`，不读盘）确认目录存在性，工具门禁 [`crate::tools::pipeline::Pipeline`]
按同一份 `dir_exists` 拒绝写类工具；因此队列出队、重启恢复、子代理都读到同一份实时事实，
不存在「创建时冻结的能力快照」。

### 3.2 后台执行（`agent::spawn_run` → `run_dispatch` → `run_exec`）

- **必须走 `spawn_run`，不得裸 `tokio::spawn(run_chat)`**：`spawn_run` 用
  `catch_unwind` 包住整个 run，panic 时补一次终态收尾（emit error → 写 `runs.error`
  → 释放活跃 entry）。裸 spawn 下一次 panic 会让 `runs.status` 永久停在 `running`，
  并被 `idx_runs_one_active` **永久**锁死该会话。全部派发点（`routes::chat`、
  `main::recover_runs`、`promote_queued_run`、子代理 runner、autopilot）都遵守这条。
- **`run_dispatch`** 负责入场：注册活跃 entry（`ensure_active`，幂等）→ 幂等插入 user
  消息 → 恢复「重启前未消费的补入输入」→ 调 `run_exec` → `finalize_run` 收尾。
- **`run_exec`** 是轮次循环。每轮大致：自动压缩检查 → 取消检查 → 在**轮边界**注入运行中
  补入的输入（绝不插进工具轮中间，那会插进 assistant(tool_calls) 与 tool 结果之间、破坏
  配对）→ 用 `CapabilitySnapshot` 重确认能力边界（工作区变了就重建下发集合，
  见 §3.1）→ 调 LLM 流式 → 有工具调用则 `execute_tool_round`，否则走「空轮/正文收尾」判定。
- **收尾边界也是轮边界**（`inject_before_finish!`）：模型在某一轮声明收尾
  （`finish_task` / `finish_goal` / 追问后按正文收尾）时，若 inbox 里还有**尚未注入**的补入
  输入，必须先注入再继续本轮，不得直接结束任务。「运行中插入」的语义是「加入本次任务」
  （要另开任务用排队），而模型恰恰会在这一轮声明收尾——只认循环顶那个注入点，那批输入就
  落在「从未进过模型上下文、也不再有轮边界」的夹缝里：前端已按「已插入」呈现，模型却从
  未看到它。不会因此死循环：每条输入只被消费一次，条数另有上限（`Db::MAX_INPUTS_PER_RUN`）。

**结束条件是显式的**：只有成功调用 `finish_task` 才算 done；无工具调用但只吐正文时
先追问一次，第二次仍以正文收尾才按 done 结束（否则模型说句开场白就停了，任务会以
`status=done` 静默结束）。完整判定表与全部「限一次」标记见
`.coder/memory/agent-run-lifecycle.md`——那段是排查任务异常的第一入口。

### 3.3 工具轮（`execute_tool_round`）三阶段

1. **广播**：为每条调用发 `ToolStart` + `BlockStart`（块里带 `run_id`，前端提问卡片
   靠它回投答案）。
2. **执行**：`spawn_subagent` 走 `JoinSet` **并发**；其余工具**保持顺序**。每条执行都与
   `sink.cancelled_changed()` 用 `select! { biased }` 竞速——这是「停止按钮真的能停下」
   的所在（取消即 drop 工具 future，`run_command` 的 `kill_on_drop` 随之杀子进程）。
3. **落库**：`persist_tool_results` **先写 `messages` 再广播**。顺序不可颠倒：反过来的话
   广播失败会让该轮结果永不入库，而 assistant 的 `tool_calls` 已落库 → DB 留下永久
   「有调用无结果」缺口。

**门禁只有一处判据**：`tools/pipeline.rs::Pipeline::check`，装配期（决定下发哪些工具）
与执行期（决定放不放行）**共用**它。历史事故是两处各写一份，留下「不下发但照样执行」
的旁路且不报错。判据只有两层：工作区只读回退（目录不存在时拒绝写类）与子代理类型白名单。

**本函数不含任何工具特例**。与 goal 相关的那几个名字（`finish_goal` / `get_goal_status` /
`submit_goal_draft`）不在白名单的管辖范围内：它们不进 `catalog_names()`，也就不可能出现在
子代理类型的 `tools` 里；装配时由 `tool_catalog::inject_goal_defs` 在**过滤之后**按
`goal::GoalRound` 直接放进集合。历史：2026-10-19 之前这里有一个
`self.goal_active && is_goal_tool(canonical)` 的早退例外，那等于给白名单开了一个隐式后门，
且把「追加先于过滤」这一顺序变成了没写下来的契约（追加的名字被 roster 静默裁掉，只能靠
那个例外保命）。改法见 §3.5。

### 3.4 收尾（`finalize_run`）顺序是强制的

```
db.finish_run_or_log(...) → runs.finish(run_id) → goal::supervise(...) → promote_queued_run(...)
```

`runs.finish` 必须早于队列推进：后者第一道守卫读的是**内存 entry**（«本会话已有活跃
run 就让位»），提前推进会让新任务被静默跳过，表现是「队列永不动、侧栏标记常亮」。

`goal::supervise` 必须早于 `promote_queued_run`：长期目标活跃期间它**拥有**会话的活跃位
（`advance` 先建下一轮 run）。顺序反了排队任务会抢占活跃位，目标续跑永远建不出来。
`supervise` 只处理「活跃 goal 且 `current_run_id` 正是刚结束的 run」，其余一律不动。

`finalize_run` 同时用 `sink.last_error()` 落 `runs.error`，所以**任何**终止路径都必须
先 emit 一条带原因的 error 事件，否则用户看到的是「任务莫名中断、没有原因」。

### 3.5 长期目标（`goal`）：一个 goal 轮 = 一个普通 run

见 `docs/DESIGN-goal.md`。要点：目标状态落 `goals` 表（每会话至多一个**占活跃位**的目标，
`drafting` 与 `active` 两种，由部分唯一索引 `idx_goals_one_active` 兜底）；`/goal` 之后先走一个
**草稿轮**（`drafting`）——模型探索后**把目标写成 `.coder/goal.md`（十节骨架）**再调
`submit_goal_draft` 阻塞等人批准（180s 超时自动批准），批准后该文档**全文**成为目标并记下 sha256
（`goals.doc_hash`，用于漂移检测），`supervise → start_execution` 才开第 1 个执行轮；
`finish_goal` 是**整个目标**的完成出口（`finish_task` 只结束本轮，supervise 会再开下一轮）。
终态集合含 **`paused`**（可恢复：停止当前轮或配额耗尽；恢复是原地续跑，不重算轮次与用量），
与 `cancelled`（显式放弃）区分——两者都取消当前轮 run，但 `cancel` 先落终态再发取消信号，
`supervise` 只认 `status='active'` 的目标，因此不会把放弃误写成暂停。目标工具由
`tool_catalog::inject_goal_defs(defs, round)` 在**白名单过滤之后**注入，`Pipeline` 里没有任何
goal 特例——完成出口是协议动作而不是「能力」，开启目标时也能正常收尾，
但不需要给白名单开后门。提问超时按上下文分流（`goal::ask_timeout_secs`）。

---

## 4. 事件流（前后端契约）

- **唯一契约来源**：`agent/chat_event.rs::ChatEvent`（`#[serde(tag = "type")]`）。
  agent、`runs`（落库）、`routes`（SSE 重放）三方共用它，改事件形状只改这一处。
- **顺序**：`RunSink::emit` = 写 `run_events`（拿 seq）→ 更新 `runs.phase` → 回写带 seq 的
  payload → 内存广播。写库失败**必须同时记 `last_error`**，否则终态 `runs.error` 为 NULL
  （第二类「无原因中断」的成因）。
- **订阅端**：`GET /api/runs/:id/events` 先重放 DB（`since` 游标），再切广播增量；广播
  `Lagged` 时回 DB 补齐；无活跃 entry 时退化为 DB 轮询。
- **终态收敛**：`finish_run` 在**同一事务**里删掉该 run 的重型事件、只留一条紧凑
  `outcome` 摘要（带 `terminal: true`，使重放本身就能收尾）。前端对终态 run 一律改从
  `messages` 加载——所以终态正文**必须**也落进 `messages`（`persist_finish_summary`
  就是为「模型只把结论写进 `finish_task.summary`」补的那条）。
- **结论只显示一次**：`finish_task.summary` 是唯一交付结论，渲染成结论卡
  （`toolCards.jsx::FinishCard`）；同一轮的正文折叠成一行「过程叙述」（`messages.jsx::ProcessNote`）。
  折叠对**两条渲染路径**都做（本轮实时 UI blocks / 刷新后 `messages`），只做一条会重演
  「实时看到的与刷新后不一致」。`summary` 的内容格式是 **HTML**（含内联 style + 主题变量 +
  预定义类名），前端在渲染后做**样式收口**（`finishCard.js::stripUnsafeStyleProps`，
  剥掉 `position` 系以免盖住整页）。用户文档见 `CONFIGURATION.md` §6.4，
  判据与实测见 `.coder/memory/agent-run-lifecycle.md`。

---

## 5. 共享状态与生命周期

`AppState`（`state.rs`）经 `Arc` 共享，字段都是**进程级单例**：
`db`、`runs`（RunManager）、`tools`、`mcp`、`plugins`、`http`、`tool_schema_cache`、
`residents`、`data_dir`。

反向的约定同样重要——**每请求/每任务**创建、不进 `AppState` 的东西：
`RunSink`（每 run 一个事件出口）、`ToolContext`（每工具调用的带外上下文）、
`messages`/`msg_ids`（每 run 的上下文序列）、`CapabilitySnapshot`（每工具轮重新确认
工作区存在性与 MCP 代次，变更立即生效）。

`RunManager` 与三个取 sink 的函数语义不同，**不要混用**：

| 入口 | 语义 |
| --- | --- |
| `ensure_active` | 注册活跃 entry（幂等）；entry 已存在则返回 `None`。执行入口用 |
| `sink_for_session` | 按会话取**已存在** entry 的旁路出口，携带**真实** cancel 接收端 |
| `sink_for_run` | 按 run_id 精确取；用于异常收尾，**不新建** entry |

取消是**协作式**的：`request_cancel` 只置 `watch` 标志，不 abort future。所以「能不能停」
取决于代码在哪些 await 点读它——三级检查点（循环边界 → 每条工具执行前 → 工具执行中
`select!`）缺一不可，`ToolContext::cancel` 是把它带进工具层的**带外通道**
（外部 MCP/插件工具拿不到，只能靠 `select!` 被 drop）。

---

## 6. 启动与常驻任务

### 6.1 启动顺序（`main` → `bootstrap`）

`bootstrap()` 依次：打开 DB → 记录进程起始时刻 → 清历史命令输出落盘 → 建共享 HTTP
client → 建内置工具集 → 加载并连 MCP → 加载并连插件 → 装配 `AppState` → 读盘载入模型目录缓存
（不联网）→ **登记后台任务终态回调**（`background_inject::deliver`，见 §6.4）→ 注册 autopilot
runner 并恢复遗留任务 → 注册 subagent runner 并恢复遗留记录 →
拉起四个常驻任务（维护 / MCP watch / 插件 watch /
**长期目标轮级重试到期扫描**）。

回到 `main` 后：`recover_runs`（续跑重启前未完成的任务）→ `--unattended` 则跑完即退
→ 否则绑监听 → `ensure_token`（口令）→ 合并路由并挂鉴权门 → `spawn_lan_supervisor`
（第五个常驻任务）→ `serve_swappable` 进入 accept 循环。

**顺序里有依赖**：`recover_runs` 必须在 runner 注册（`set_runner`）之后，否则恢复出来
的任务派发子代理时找不到 runner。

### 6.2 非典型的 HTTP 服务：`serve_swappable`

不用 `axum::serve`，而是自己跑 accept 循环，因为**「局域网开关立即生效」要求运行期整体
替换监听地址**，而 `axum::serve` 只接受固定 `TcpListener`。做法：

- 监听器放在进程级 `LanListener = Arc<Mutex<Option<TcpListener>>>`，supervisor 替换它；
- accept 循环每轮在**锁内只非阻塞地取一次连接**（`accept().now_or_never()`），
  随即释放锁再把连接交给 hyper 的 auto builder（复用 axum 的 HTTP/1+HTTP/2 栈）；
- 绝不能在锁内 `accept().await`——那会让 supervisor 永远拿不到锁，开关等于没生效；
- 切换时**先绑定新地址成功再替换**，失败保留旧监听重试（严禁先解绑）；
- 对端地址由这里手工注入 `ConnectInfo`，鉴权门靠它区分本机与同网段设备（漏注入会让
  本机也 401，是响亮的失败而非静默放行）。

### 6.3 五个常驻任务（都经 `resident::drive`）

| 任务 | 职责 | 间隔 |
| --- | --- | --- |
| maintenance | 回收过期落盘文件（命令输出、粘贴）、autopilot 终态、孤儿活跃 entry、DB 空间与 WAL、孤儿快照目录；按 `REFRESH_SECS` / `RETRY_SECS` 判据刷新 models.dev 模型目录缓存 | 分钟级 |
| mcp_watch | `mcp.json` 指纹热重载（差量对账） | 秒级 |
| plugin_watch | `plugins.json` 指纹热重载 | 秒级 |
| lan_supervisor | 读 `lan_enabled` 并就地切换监听器 | 秒级 |
| goal_retry | 扫 `goals.next_retry_at` 已到期的活跃目标，就地开重试轮（`goal::fire_due_retries`）；逐条独立成败，单条建 run 失败只保留排期不判死 | 2 秒（阶梯最短一档是 3s，更慢会把 3s 拉成一整拍） |

**心跳与周期可以不同**：心跳只回答「到期了没」，到期才真发请求。
心跳必须明显小于周期——否则退避算出的「更短时间内重试」要等到下一个周期才被执行。

**一律经 `resident::drive`，不得再写裸 `tokio::spawn(loop {…})`**：`drive` 把每轮循环体
包进 `catch_unwind`，单轮 panic 只记数、下一轮照常执行；心跳取「**成功完成**」（按「开始
执行」记的话，一个每轮都 panic 的循环会永远显示健康）；停摆判据是
「连续 3 倍间隔没有成功完成」，任一停摆即 `/api/health` 降级为 `resident_stalled`。
注册表挂 `AppState.residents` 而非进程级 static（同 `Db` 完整性读数的理由：测试会并发
装配多个 `SharedState`，进程级读数会互相覆盖）。

本仓是 7x24 长跑服务，**有界性与自愈是硬要求**：新增任何长期存活结构、落盘文件或
常驻任务，都要接入对应的回收/观测路径。清单与判据见 `.coder/rules/7x24服务器标准.md`。

### 6.4 后台任务的归属与回注（`background_inject.rs`）

后台任务（`run_background`）此前是**一条断头路**：模型启动它、拿到 task_id，而任务结束的
那一刻**没有任何人知道结果该送到哪**——用户只能过一会儿自己回来问。现在：

- **归属**：`ToolContext.session_id` → `Task.session_id`（由 `run_background` 写入）。
  `ToolContext` 是带外上下文（与 `cwd` / `vision` 同理），**不进工具参数**——
  进了会被外部 MCP / 插件工具原样收到（server 的 `zod.strict()` 拒未知键）。
- **终态收敛点**：`TaskManager::finish(task, status, exit_code)` 是**唯一**的终态写入点
  （原先三处各写一遍：结束回收 / 看门狗超时 / `kill()`）。新增「终态时注入」后，
  三处各写一遍必然漂移——症状是「某种终态不注入」，不报错。`finish` 自带幂等闸
  （非 running → `None`），返回的快照供回调使用。
- **依赖倒置**：`TaskManager` ⊂ `BuiltinTools` ⊂ `AppState`，它**不可能**反过来持 `AppState`
  （循环依赖）。因此 `TaskManager` 只暴露 `set_finish_hook`，由 `bootstrap` 在 `AppState`
  建好后把 `background_inject::deliver` 登记进去。未登记时终态不注入（单测 / 未接入路径）。
- **投递两条路**（判据唯一：当前有没有活跃 run）：有 → `RunManager::request_input`，
  并入当前轮上下文；无 → **先落 `kind='background_task'` 的消息**，再 `create_with_images`
  + `spawn_run` 开新一轮（工作区缺失时执行期仍强制只读）。
  先落消息是刻意的：建 run 可能失败，先建 run 会让那些失败路径上的结果**永久消失**。
  落消息后用 `set_run_user_message` 回填，`run_exec` 据此**幂等跳过**再插一遍。
- **kind 必须跟随输入**（不得硬编码 `input`）：`run_inputs.kind` 与 `PendingInput.kind`
  一路带到 `inject_pending_inputs`。写死 `input` 会让前台把「系统回注的任务结果」
  陈述成「用户中途插入」——界面说一件不实的事。
- **kind 有三个出口，共用同一回落判据** `db::resolve_message_kind`：轮边界注入
  （`inject_pending_inputs`）、终态收尾补写（`Db::finish_run`）、以及「已提交未生效」的
  历史回读（`routes::pending_run_inputs_json`）。少一个出口就少一种形态：实测回读那条
  写死 `input` 时，同一条结果在待生效档是气泡、在已落库档是卡片。
- **`input_inserted` 事件必须带 `kind`**：它是前端实时视图唯一的身份来源。事件不带 kind 时
  前端只能无条件写 `kind:'input'`，于是实时渲染成插入气泡、F5 后由 DB 重建才变回卡片——
  同一个事实两种形态，违反「流式期渲染必须与 F5 后一致」铁律。
  护栏：`agent::tests::后台任务回注的kind贯通到落库与事件`。
- **前端三档统一为卡片**（`messages.jsx` 的 `fromBgTask` 不再看 `pending`）：待生效档头部
  标「等待生效」。`turnCut.js::isMidTurnMessage` 把 `background_task` 与 `input` 同等对待——
  两者共用同一个轮边界注入点，不跳过它会让 F5 后历史切点前移、切点之前的工具行被
  blocks 再渲染一遍（实测旧判据切点 4、新判据 1）。
- **删会话级联**：`delete_session` 在取消 run **之前**调
  `kill_background_tasks_of_session`（按 `session_id` 精确匹配，不误杀别的会话）。
  顺序理由：先杀库会在 `kill` 触发的注入里查一个已不存在的会话，与「本来就没会话」
  不可区分，排障时看不出真相。

### 6.5 鉴权门
`auth::gate` 挂在**合并后的整体路由**上、`with_state` 之前（挂在单个子路由会留下
「另一个子路由忘了挂」的缺口）。判据：回环永远放行；其余来源必须出示口令
（`Authorization: Bearer` 或会话 Cookie）。`/api/auth` 是唯一放行的 `/api` 路径
（否则无从登录），非 `/api/` 的静态资源不鉴权（前端要先能渲染出口令输入框）。
取不到对端地址时 **fail-closed**。

---

## 7. 数据与配置的落点

**数据目录**（默认 `%APPDATA%\coder`，`CODER_DATA_DIR` 覆盖）：
`data.db`（SQLite，含 `-wal`/`-shm`）、`mcp.json`、`plugins.json`、`skills/`、`agents/`、
`snapshots/`（任务级文件镜像）、`autopilot/`（无人值守产物）、
`model_catalog.json`（models.dev 模型目录缓存，整体覆盖写）。

**项目级配置**（`<工作区根>/.coder/`，优先级高于全局同名）：`mcp.json`、`rules/`、
`memory/`、`agents/`、`commands/`。项目级 system 定制只走 `.coder/system.md`（只换身份）+
`.coder/append_system.md`（追加在末尾）；其余要求走 `AGENTS.md` 或 `rules/`。

**按会话 cwd 解析**是一条纪律：规则/记忆/子代理/MCP 都以**当前会话的
cwd** 为工作区根。判断方法——一个「按项目」的配置若在 `main.rs` 启动时加载成单例，
它实际上就是全局级，换目录开会话时会被完全忽略。`CODER_PROJECT_DIR` 是显式覆盖，
存在时上述解析对所有会话固定同一根（这是它的语义，不是 bug）。

---

## 8. 参考面：扩展点在哪

| 想做的事 | 落点 | 别忘了 |
| --- | --- | --- |
| 加一个内置工具 | `tools/<模块>` 的 `defs()` + 分发分支 | 同步 `tools/pipeline.rs::MUTATING_TOOLS` 分类（有测试守着）、前端 `TOOL_META`；**写类工具还要接 `tools/sandbox.rs::check_write_target`**（可选的写路径约束，唯一判定点，缺了它该工具就绕过 `write_sandbox`） |
| 改主 agent 的系统提示词 | 身份：`.coder/system.md`（优先）/ `.pi/system.md`；追加：`.coder/append_system.md`；随版本发布的内置正文：`prompt_builtin.rs` 的常量 | 系统覆盖**只换 `role` 变量**，行为契约 / 工程事实 / 规则 / 记忆 / 环境照常注入；加新段 = 加变量 + 改 `SYSTEM_TEMPLATE` 位置（不在 Rust 里拼） |
| 加一种子代理类型 | 工作区 `.coder/agents/*.yaml` | 面向用户的做法见 [`USAGE-agents.md`](./USAGE-agents.md) |
| 加一个 HTTP 端点 | `routes/` 下按关心点分子模块 | 状态码分流用 `respond.rs`；未知 `/api/*` 必须 404 JSON（不落 SPA 回退） |
| 加一个 MCP server / 插件 | 配置文件，热重载自动接管 | 两条轴各自独立解析，写错一条不影响另一条 |
| 加一个事件类型 | `chat_event.rs` + 前端 `subscribeRun` | 终态必须是 `type=done/cancelled` **或** `terminal:true`，否则前端不收尾 |
| 加一个落盘文件 | 接入 `main.rs::spawn_maintenance` | 只挂 `bootstrap` 等于没有回收（不重启的进程永不清理） |

---

## 9. 前端

`frontend/` 是 React（JS/JSX，**没有编译期标识符检查**）。产物经 `rust-embed` 的
`#[folder = "../../frontend/dist"]` 编进 exe，所以**改前端必须重跑 `build.ps1`（不带
`-SkipFrontend`）**，否则服务端仍伺服旧 bundle。

`App.jsx` 是主界面的**编排**组件：会话打开/切换、事件流订阅与打字机、队列推进、撤销、
设置页的状态与副作用都在它里面。**视图按区域拆到同级模块**（搬家时只搬原文、不改行为）：

| 模块 | 承担 |
| --- | --- |
| `composer.jsx` | 输入区：待发送附件、@/斜杠命令补全弹层（含 `/goal`）、Goal 输入模式、输入框、底部按钮行（压缩/模型/插入/排队/停止/发送） |
| `threadPane.jsx` | 消息流（历史 + 本轮实时 blocks 的接续）、只读/工作区缺失标记、撤销条、目标条、压缩说明、待执行队列 |
| `dialogs.jsx` | 新建任务与内置文件夹选择器两个对话框（纯展示层） |
| `goalCard.jsx` | 目标条（编辑/停止/删除/展开）/ 修改目标模态 / 目标报告，以及 `goalCard.jsx::GoalSection` 这个唯一装配处 |
| `goalDraft.js` | 目标草稿审批卡的数据层（纯函数：解析 `instruction` / 审批交互态 / 提交载荷 / 倒计时文案 / 与后端常量的同源值），同名 `goalDraft.test.mjs` |
| `sound.js` | 提示音（任务完成 / 需要作答）：Web Audio 合成 + 开关 + 节流；纯逻辑（该不该响、放哪个音）与副作用（音频上下文的创建与播放）分层 |

配套状态机抽成 hook（与视图同层）：`useGoal.js`（目标拉取/开启/停止/修改/删除/复位）、
`useDirPicker.js`（目录浏览与书签）、`useTheme.js`（主题偏好与 DOM 同步）、
`useModes.js` / `useAgents.js`（设置页两个分区的编辑态）、
`useMcpPlugins.js`（MCP / 插件两个分区的操作）、
`useSoundNotify.js`（声音 / 桌面通知两个开关）、
`useTurnView.js`（**回合视图**：见下）。

**判断「该不该抽成 hook」的判据不是行数，而是一簇状态与它的写点是否同住**：
状态数少但写点散在多条生命周期路径上（如撤销簇： 3 个 state、20+ 写点）就不抽——
抽了要把那些路径全改成 hook 回调，耦合反而变大。反之两个分区形态同构时**放同一个 hook**
（`useMcpPlugins` / `useSoundNotify`），因为把它们共同的纪律写在一处才不会漂。

纯逻辑一律抽成
同级模块并有同名 `*.test.mjs`（零依赖、`node` 直接跑）。**拆分后要注意**：静态守卫
（`undoScope` / `queueScope` / `compactContext` / `uiCopy` / `composerHint` 里读源码的那几条）
是按文件路径写的，搬视图时必须**同步把守卫指向新文件**，否则门禁会以「找不到渲染处」变红
——这是有意为之，它把「文案/判据搬到哪」变成一次显式决定。

### 9.1 会话级读数必须带归属（`useTurnView.js`）

「当前回合长什么样」的四项读数——`busy` / `phase` / `retry` / `plan` ——**是一个东西**：
都由「这一条 run 现在到哪一步」决定，且都只允许出现在它自己的会话里。它们各自曾是
独立 state，归属靠四套判据分别维持（会话代际 `sessionEpochRef`、回合代际 `turnNoRef`、
`turnSessionIdRef` 反查、以及「`busy` 变 false 时顺手清」这条副作用）。**漏一处的后果
一律是「上一个会话的读数被画到当前会话上」**：撤销条、只读标记、待执行队列、工作区级
展示状态都各自漏过一次，每次都是补一道判据了事。

现在它们收进一份带 `sessionId` 的视图，只留两条规则（判据唯一实现
`useTurnView.js::belongsToSession`）：

- **写**必带 `sessionId`；归属不符的写被 `reduceTurnView` **丢弃**（返回同一引用）；
- **读**一律经 `viewFor(view, currentId)`；不归属当前会话就是冻结的空视图。

推论（新增会话级读数时照做）：**不要**再加「切换会话时记得清一下」这一类复位行——那种
约定每多一条切换路径就会漏一次；把读数放进视图即可，`turn.clear()` 是唯一的复位点。

### 9.2 显示「还有多久」只认绝对时刻

同一份事实两处各判一次必然漂移，而**重试等待**这种「相对时长」尤其危险：`runs` 的事件流
会 `since=0` **全量重放**（切会话 / F5 / 断线重连都走它），若前端按「事件到达时刻 +
`delay_ms`」推算到期，一条几分钟前的历史重试事件就会凭空造出一个未来（阶梯末档 300s）
——表现为「切到别的会话还在说正在重试」。所以：契约里给**绝对**到期时刻
（`ChatEvent::Retry.next_at`，与 `goals.next_retry_at` 同口径），前端判据是
`retryStatus.js::retryWaiting`，缺该字段（旧服务/旧事件）时**不 arm** 阶段，交回后端 `phase`。

同一条判据的另一半在恢复路径：`restoreRun` 必须原样保留后端的 `phase='retrying'`
（旧实现只认 tool/subagent，其余落成 thinking → 真在重试时按 F5 反而显示「正在思考」）。
两侧一起修才算修好：一个不许把历史当现在，一个不许把现在当历史。

**`frontend/scripts/` 下的静态检查**（由 `npm test` 串联，以下为现有几道）各自守一类
「构建阶段拦不住、只在浏览器里炸」的缺陷——**新增这类检查时同步本表**：

| 脚本 | 守什么 |
| --- | --- |
| `check-imports.mjs` | 「用了但没导入」的标识符（JS 里只是运行时 ReferenceError）；兼查测试漏登记 |
| `check-unused-imports.mjs` | 「导了但没用」的死导入 |
| `check-undefined.mjs` | 未声明的自由标识符（用 AST，**不得退回正则**） |
| `check-tdz.mjs` | 同一作用域内「先引用后声明的 let/const」——渲染期 TDZ 会整棵 React 树白屏 |

四者共用一个 `stripNoise.mjs` 定义「什么算代码」，它失步会让检查**两个方向同时失守
且无提示**。

**验收口径是 `#root` 非空**，不是「构建通过」。构建绿 + 四道静态检查绿 + 单测绿都不代表
界面能起来——历史事故都记在 `.coder/memory/代码质量基线.md` 的铁律里，改前端前值得读。

---

## 10. 构建、门禁与部署

- `pwsh ./check.ps1` —— 六项门禁（fmt / clippy / Rust 测试 / 前端契约+静态检查 /
  前端 e2e / 前端构建）。**退出码 = 失败步骤数**，0 为全绿。`-Fast` `-Backend`
  `-Frontend` `-E2E` 可缩小范围。只验证，不部署。
- `pwsh ./build.ps1` —— 编译并写出 `dist/coder/coder.exe.new`。**不覆盖正在运行的
  `coder.exe`，也不重启进程**。
- 替换与重启由**仓库外**的 `RoboTask.exe` 看门狗完成。判据：`target/release/coder.exe`
  与 `dist/coder/coder.exe` 哈希相等，且进程启动时间 ≈ 该 exe 的 mtime。
  **不要手工替换或重启**（会与看门狗抢文件）。重启会打断正在跑的任务，而 `recover_runs`
  会把它们接着跑完。

---

## 11. 三条贯穿全局的不变式

改任何模块时，这三条都适用；它们的详细判据分散在 `.coder/rules/` 与 `.coder/memory/`。

1. **失败不得静默**。落库失败、广播失败、回收失败都要留下可读原因。生产路径上
   `let _ = db_xxx(...)` 是禁止的；`/api/health` 的读数不得硬编码，读不到就是 `null`
   而不是 0。判定口径：一个失败若会让「状态/读数」与实际不符，就必须至少记日志，
   能上报就上报（如 `finish_run_or_log` / `Db` 的完整性读数那样）。
2. **终态与回收同处一个事务/临界区**。`finish_run` 同时做：落终态、清重型事件留
   `outcome` 摘要、清 `run_inputs` 副本。任何「先落终态、稍后再清」的写法都会留下
   中间态窗口。
3. **有界**。长期存活的集合要有上限或回收路径，上限是显式常量并注明理由；
   清理必须挂周期任务而非只挂启动期。新增落盘、新增常驻任务、新增注册表时逐条自查。
